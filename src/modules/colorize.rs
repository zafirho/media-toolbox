//! Colorizzazione di video in bianco e nero (porting di colorizza_video.py).
//!
//! Modello: rete di Zhang et al. (ECCV 2016) esportata in ONNX ed eseguita con `tract`
//! (puro Rust, nessuna DLL). Come nell'originale:
//!  - il modello gira su 1 fotogramma ogni N; i colori intermedi sono interpolati;
//!  - i colori sono livellati nel tempo e ripartono ad ogni cambio scena;
//!  - la luminosita' e' sempre quella vera di ogni fotogramma;
//!  - il lavoro e' diviso in blocchi ripristinabili dopo un'interruzione.
//! In piu': i fotogrammi chiave di un gruppo vengono calcolati in parallelo su tutti i core.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use rayon::prelude::*;
use tract_onnx::prelude::*;

use crate::core::ffmpeg::{Ff, VIDEO_EXTS, p, read_exact_or_eof, s};
use crate::core::job::{Job, fmt_secs};
use crate::theme;
use crate::tr;
use crate::widgets;

use super::{Category, Env, Need, Tool};

const IN: usize = 256; // lato dell'ingresso del modello
type Plan = Arc<TypedRunnableModel>;

// ─── Colore ─────────────────────────────────────────────────────────

/// Valore di grigio sRGB (0-255) -> L* (0-100).
fn gray_to_l() -> [f32; 256] {
    let mut t = [0f32; 256];
    for (g, v) in t.iter_mut().enumerate() {
        let c = g as f64 / 255.0;
        let y = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
        *v = if y > 0.008856 {
            116.0 * y.cbrt() - 16.0
        } else {
            903.3 * y
        } as f32;
    }
    t
}

/// Tabella lineare -> sRGB 8 bit.
fn lin_to_srgb() -> Vec<u8> {
    (0..=4096)
        .map(|i| {
            let c = i as f64 / 4096.0;
            let v = if c <= 0.0031308 {
                12.92 * c
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
            (v * 255.0).round().clamp(0.0, 255.0) as u8
        })
        .collect()
}

#[inline]
fn finv(t: f32) -> f32 {
    if t > 0.206_893 {
        t * t * t
    } else {
        (t - 16.0 / 116.0) / 7.787
    }
}

struct ColorLut {
    l: [f32; 256],
    g: Vec<u8>,
}

impl ColorLut {
    fn new() -> Self {
        ColorLut {
            l: gray_to_l(),
            g: lin_to_srgb(),
        }
    }
    #[inline]
    fn enc(&self, v: f32) -> u8 {
        self.g[(v.clamp(0.0, 1.0) * 4096.0) as usize]
    }
    /// L*a*b* (D65) -> sRGB
    #[inline]
    fn lab_to_rgb(&self, l: f32, a: f32, b: f32) -> [u8; 3] {
        let fy = (l + 16.0) / 116.0;
        let x = 0.950_456 * finv(fy + a / 500.0);
        let y = finv(fy);
        let z = 1.088_754 * finv(fy - b / 200.0);
        [
            self.enc(3.240_479 * x - 1.537_150 * y - 0.498_535 * z),
            self.enc(-0.969_256 * x + 1.875_991 * y + 0.041_556 * z),
            self.enc(0.055_648 * x - 0.204_043 * y + 1.057_311 * z),
        ]
    }
}

/// Canali a,b: griglia h x w x 2 (interleaved).
#[derive(Clone)]
struct Ab {
    h: usize,
    w: usize,
    d: Vec<f32>,
}

impl Ab {
    fn mix(&self, other: &Ab, t: f32) -> Ab {
        Ab {
            h: self.h,
            w: self.w,
            d: self
                .d
                .iter()
                .zip(&other.d)
                .map(|(a, b)| (1.0 - t) * a + t * b)
                .collect(),
        }
    }
}

fn resize_gray(gray: &[u8], w: usize, h: usize, nw: usize, nh: usize) -> Vec<u8> {
    let img = image::GrayImage::from_raw(w as u32, h as u32, gray.to_vec()).unwrap();
    image::imageops::resize(
        &img,
        nw as u32,
        nh as u32,
        image::imageops::FilterType::Triangle,
    )
    .into_raw()
}

fn predict_ab(plan: &Plan, lut: &ColorLut, gray: &[u8], w: usize, h: usize) -> Result<Ab> {
    let small = resize_gray(gray, w, h, IN, IN);
    let data: Vec<f32> = small.iter().map(|&g| lut.l[g as usize]).collect();
    let input: Tensor = tract_ndarray::Array4::from_shape_vec((1, 1, IN, IN), data)?.into();
    let out = plan.run(tvec!(input.into()))?;
    let arr = out[0].to_plain_array_view::<f32>()?;
    let sh = arr.shape().to_vec();
    if sh.len() != 4 || sh[1] != 2 {
        bail!("{} {sh:?} [1,2,H,W]", tr!("Unexpected model output"));
    }
    let (oh, ow) = (sh[2], sh[3]);
    let mut d = vec![0f32; oh * ow * 2];
    for y in 0..oh {
        for x in 0..ow {
            d[(y * ow + x) * 2] = arr[[0, 0, y, x]];
            d[(y * ow + x) * 2 + 1] = arr[[0, 1, y, x]];
        }
    }
    Ok(Ab { h: oh, w: ow, d })
}

/// Fotogramma RGB = luminosita' vera + colori (a,b) interpolati bilinearmente.
fn compose(lut: &ColorLut, gray: &[u8], w: usize, h: usize, ab: &Ab, sat: f32, out: &mut [u8]) {
    let sx = ab.w as f32 / w as f32;
    let sy = ab.h as f32 / h as f32;
    // pesi orizzontali precalcolati (stessa convenzione di cv2.resize INTER_LINEAR)
    let xs: Vec<(usize, usize, f32)> = (0..w)
        .map(|x| {
            let fx = ((x as f32 + 0.5) * sx - 0.5).max(0.0);
            let x0 = (fx as usize).min(ab.w - 1);
            (x0, (x0 + 1).min(ab.w - 1), fx - x0 as f32)
        })
        .collect();
    out.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        let fy = ((y as f32 + 0.5) * sy - 0.5).max(0.0);
        let y0 = (fy as usize).min(ab.h - 1);
        let y1 = (y0 + 1).min(ab.h - 1);
        let ty = fy - y0 as f32;
        for (x, &(x0, x1, tx)) in xs.iter().enumerate() {
            let g = |yy: usize, xx: usize, c: usize| ab.d[(yy * ab.w + xx) * 2 + c];
            let mut v = [0f32; 2];
            for (c, vc) in v.iter_mut().enumerate() {
                let top = g(y0, x0, c) * (1.0 - tx) + g(y0, x1, c) * tx;
                let bot = g(y1, x0, c) * (1.0 - tx) + g(y1, x1, c) * tx;
                *vc = (top * (1.0 - ty) + bot * ty) * sat;
            }
            let rgb = lut.lab_to_rgb(
                lut.l[gray[y * w + x] as usize],
                v[0].clamp(-128.0, 127.0),
                v[1].clamp(-128.0, 127.0),
            );
            row[x * 3..x * 3 + 3].copy_from_slice(&rgb);
        }
    });
}

pub fn load_model(path: &Path) -> Result<Plan> {
    let m = tract_onnx::onnx()
        .model_for_path(path)
        .with_context(|| format!("{} {}", tr!("Cannot read the model"), path.display()))?
        .with_input_fact(0, f32::fact([1, 1, IN, IN]).into())?
        .into_optimized()?
        .into_runnable()?;
    Ok(m)
}

// ─── Stato tra i blocchi ────────────────────────────────────────────

#[derive(Default)]
struct State {
    ab: Option<Ab>,
    small: Option<Vec<f32>>,
}

fn save_state(path: &Path, st: &State) -> Result<()> {
    let (Some(ab), Some(sm)) = (&st.ab, &st.small) else {
        return Ok(());
    };
    let mut b = Vec::with_capacity(8 + (ab.d.len() + sm.len()) * 4);
    b.extend((ab.h as u32).to_le_bytes());
    b.extend((ab.w as u32).to_le_bytes());
    for v in ab.d.iter().chain(sm.iter()) {
        b.extend(v.to_le_bytes());
    }
    std::fs::write(path, b)?;
    Ok(())
}

fn load_state(path: &Path) -> Result<State> {
    let b = std::fs::read(path)?;
    let h = u32::from_le_bytes(b[0..4].try_into()?) as usize;
    let w = u32::from_le_bytes(b[4..8].try_into()?) as usize;
    let f: Vec<f32> = b[8..]
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let n = h * w * 2;
    if f.len() != n + 64 * 64 {
        bail!("invalid state file");
    }
    Ok(State {
        ab: Some(Ab {
            h,
            w,
            d: f[..n].to_vec(),
        }),
        small: Some(f[n..].to_vec()),
    })
}

// ─── Parametri e modulo ─────────────────────────────────────────────

#[derive(Clone)]
struct Opts {
    every: usize,
    smooth: f32,
    sat: f32,
    cut: f32,
    from: f64,
    len: f64,
    block_min: f64,
    crf: u32,
    preset: usize,
    keep_work: bool,
}
const PRESETS: [&str; 4] = ["veryfast", "faster", "medium", "slow"];

pub struct Colorize {
    video: Option<PathBuf>,
    o: Opts,
    job: Job,
    cache: Arc<Mutex<Option<(PathBuf, Plan)>>>,
}

impl Colorize {
    pub fn new(ctx: &egui::Context) -> Self {
        Colorize {
            video: None,
            o: Opts {
                every: 6,
                smooth: 0.75,
                sat: 1.0,
                cut: 30.0,
                from: 0.0,
                len: 0.0,
                block_min: 5.0,
                crf: 18,
                preset: 0,
                keep_work: false,
            },
            job: Job::new(ctx),
            cache: Default::default(),
        }
    }
}

impl Tool for Colorize {
    fn id(&self) -> &'static str {
        "colorize"
    }
    fn name(&self) -> &'static str {
        tr!("Colorize (AI)")
    }
    fn icon(&self) -> &'static str {
        "🌈"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        tr!(
            "Colorizes a black and white video with a neural network. Colours are INVENTED by the model and kept stable over time; sharpness stays the original one. The job can be stopped and resumed."
        )
    }
    fn needs(&self) -> &'static [Need] {
        &[Need::Ffmpeg, Need::Model]
    }
    fn busy(&self) -> bool {
        self.job.is_running()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        if let Some(p) = paths
            .into_iter()
            .find(|p| crate::core::ffmpeg::has_ext(p, VIDEO_EXTS))
        {
            self.video = Some(p);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _env: &Env) {
        let running = self.job.is_running();
        let o = &mut self.o;
        ui.add_enabled_ui(!running, |ui| {
            theme::group(ui, tr!("Video"), |ui| {
                widgets::file_row(ui, tr!("Black and white video:"), &mut self.video, tr!("Videos"), VIDEO_EXTS);
            });
            ui.add_space(8.0);
            theme::group(ui, tr!("Which part"), |ui| {
                theme::hint(ui, tr!("Try a short piece first to check colours and speed, then do the whole video."));
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr!("From second"));
                    ui.add(egui::DragValue::new(&mut o.from).range(0.0..=1e6).speed(1.0));
                    ui.label(tr!("length in seconds (0 = to the end)"));
                    ui.add(egui::DragValue::new(&mut o.len).range(0.0..=1e6).speed(1.0));
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr!("30-second test from minute 5")).clicked() {
                        o.from = 300.0;
                        o.len = 30.0;
                    }
                    if ui.button(tr!("Whole video")).clicked() {
                        o.from = 0.0;
                        o.len = 0.0;
                    }
                });
            });
            ui.add_space(8.0);
            theme::group(ui, tr!("Options"), |ui| {
                egui::Grid::new("cz").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label(tr!("Run the model every N frames")).on_hover_text(tr!("Lower = more precise colours on movement, but slower"));
                    widgets::slider(ui, &mut o.every, 1..=12, 1.0, None, "");
                    ui.end_row();
                    ui.label(tr!("Smoothing over time")).on_hover_text(tr!("0 = none; higher = steadier colours"));
                    widgets::slider(ui, &mut o.smooth, 0.0..=0.95, 0.05, Some(2), "");
                    ui.end_row();
                    ui.label(tr!("Colour intensity"));
                    widgets::slider(ui, &mut o.sat, 0.0..=2.0, 0.05, Some(2), "");
                    ui.end_row();
                    ui.label(tr!("Scene change sensitivity")).on_hover_text(tr!("Colours restart from scratch at every scene change"));
                    widgets::slider(ui, &mut o.cut, 5.0..=80.0, 1.0, Some(0), "");
                    ui.end_row();
                    ui.label(tr!("Length of each saved block")).on_hover_text(tr!("If the job stops, it resumes from the last completed block"));
                    widgets::slider(ui, &mut o.block_min, 1.0..=20.0, 1.0, Some(0), " min");
                    ui.end_row();
                    ui.label(tr!("Quality (CRF) / speed"));
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::DragValue::new(&mut o.crf).range(12..=30));
                        for (i, n) in PRESETS.iter().enumerate() {
                            ui.radio_value(&mut o.preset, i, *n);
                        }
                    });
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut o.keep_work, tr!("Keep the work folder at the end"));
                    ui.end_row();
                });
            });
        });
        theme::hint(
            ui,
            tr!(
                "If you stop it (or turn off the PC), start again with the same options: it resumes from the last completed block. It needs about twice the space of the final video."
            ),
        );
    }

    fn footer(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        ui.horizontal(|ui| {
            if env.deps.model.is_none() {
                theme::hint(ui, tr!("The model (colorization_eccv16.onnx) is missing: it is in the release zip, “models” folder."));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let reason = if env.deps.ff().is_none() { tr!("ffmpeg is missing") } else if env.deps.model.is_none() { tr!("The colorization model is missing") } else if self.video.is_none() { tr!("Choose a video first") } else { "" };
                if theme::primary(ui, &format!("🌈  {}", tr!("Colorize")), !running && reason.is_empty(), reason) {
                    let (ff, video, model, o, cache) = (env.deps.ff().unwrap(), self.video.clone().unwrap(), env.deps.model.clone().unwrap(), self.o.clone(), self.cache.clone());
                    self.job.start(tr!("Colorizing…"), move |job| {
                        let plan = {
                            let mut c = cache.lock().unwrap();
                            match &*c {
                                Some((pth, pl)) if *pth == model => pl.clone(),
                                _ => {
                                    job.status(tr!("Loading the model…"));
                                    let pl = load_model(&model)?;
                                    *c = Some((model.clone(), pl.clone()));
                                    pl
                                }
                            }
                        };
                        run(&ff, job, &plan, &video, &o)
                    });
                }
            });
        });
        self.job.ui(ui);
    }
}

fn run(ff: &Ff, job: &Job, plan: &Plan, video: &Path, o: &Opts) -> Result<String> {
    let info = ff.probe(video)?;
    let (w, h, fit) = crate::core::ffmpeg::Ff::raw_size(&info);
    let fps = info.fps;
    let trial = o.len > 0.0;
    let suff = if trial {
        format!("_test_{}s", o.from as u64)
    } else {
        String::new()
    };
    let stem = video
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let dir = video.parent().unwrap_or(Path::new("."));
    let out = dir.join(format!("{stem}_colorized{suff}.mp4"));
    let work = dir.join(format!("{stem}_colorize_work{suff}"));
    std::fs::create_dir_all(&work)?;
    let n = o.every.max(1);
    let ch = ((o.block_min * 60.0 * fps / n as f64).round() as usize).max(1) * n;
    let dur_el = if trial {
        o.len.min(info.duration - o.from)
    } else {
        info.duration - o.from
    };
    let total = (dur_el * fps) as usize;

    let firma = format!(
        "ogni={} liscia={} sat={} soglia={} da={} durata={} blocco={} crf={} preset={}",
        n, o.smooth, o.sat, o.cut, o.from, o.len, ch, o.crf, PRESETS[o.preset]
    );
    let pf = work.join("settings.txt");
    if pf.exists() && std::fs::read_to_string(&pf)? != firma {
        bail!(tr!(
            "The work folder “{d}” was created with different settings.\nDelete it to start again, or use the same options as before.",
            d = work.display()
        ));
    }
    std::fs::write(&pf, &firma)?;
    let free_note = tr!(
        "Video {w}x{h}, {fps} fps, about {n} frames.",
        w = w,
        h = h,
        fps = format!("{fps:.3}"),
        n = total
    );
    job.log(free_note);

    let mut done_blocks = 0;
    while work.join(format!("block_{done_blocks:04}.mp4")).exists()
        && work.join(format!("state_{done_blocks:04}.bin")).exists()
    {
        done_blocks += 1;
    }
    let lut = ColorLut::new();
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(work.join("ffmpeg.log"))?;
    let mut rargs = vec![];
    if o.from > 0.0 {
        rargs.extend([s("-ss"), s(o.from)]);
    }
    rargs.extend([s("-i"), p(video)]);
    if trial {
        rargs.extend([s("-t"), s(o.len)]);
    }
    rargs.extend([
        s("-map"),
        s("0:v:0"),
        s("-vf"),
        format!("{fit},format=gray"),
        s("-f"),
        s("rawvideo"),
        s("-pix_fmt"),
        s("gray"),
        s("-"),
    ]);
    let mut reader = ff.spawn_reader(&rargs)?;
    let mut rd = reader
        .stdout
        .take()
        .ok_or_else(|| anyhow!("ffmpeg: no output"))?;
    struct Kill(std::process::Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _guard = Kill(reader);

    let fsz = w * h;
    let mut buf = vec![0u8; fsz];
    let skip = done_blocks * ch;
    let mut finished = false;
    if skip > 0 {
        job.log(tr!(
            "Resuming: {b} blocks already done, skipping {f} frames…",
            b = done_blocks,
            f = skip
        ));
        job.status(tr!("Resuming the interrupted job…"));
        for _ in 0..skip {
            job.check()?;
            if !read_exact_or_eof(&mut rd, &mut buf)? {
                finished = true;
                break;
            }
        }
    }
    let mut st = if done_blocks > 0 {
        load_state(&work.join(format!("state_{:04}.bin", done_blocks - 1)))?
    } else {
        State::default()
    };
    let threads = rayon::current_num_threads().clamp(1, 8);
    let t_start = std::time::Instant::now();
    let mut processed = 0usize;
    let mut c = done_blocks;
    let mut rgb = vec![0u8; fsz * 3];
    while !finished {
        // ── un blocco ──
        let part = work.join(format!("block_{c:04}.part.mp4"));
        let wargs = vec![
            s("-f"),
            s("rawvideo"),
            s("-pix_fmt"),
            s("rgb24"),
            s("-s"),
            format!("{w}x{h}"),
            s("-framerate"),
            info.fps_str.clone(),
            s("-i"),
            s("-"),
            s("-vf"),
            s("scale=out_color_matrix=bt709:out_range=tv,format=yuv420p"),
            s("-c:v"),
            s("libx264"),
            s("-crf"),
            s(o.crf),
            s("-preset"),
            s(PRESETS[o.preset]),
            s("-colorspace"),
            s("bt709"),
            s("-color_primaries"),
            s("bt709"),
            s("-color_trc"),
            s("bt709"),
            s("-color_range"),
            s("tv"),
            s("-f"),
            s("mp4"),
            p(&part),
        ];
        let mut writer: Option<std::process::Child> = None;
        let mut nb = 0usize; // fotogrammi nel blocco
        let mut pending: Vec<Vec<u8>> = Vec::new();
        while nb < ch && !finished {
            job.check()?;
            // gruppo di fotogrammi: `threads` fotogrammi chiave calcolati in parallelo
            let mut group: Vec<Vec<u8>> = Vec::with_capacity(threads * n);
            while group.len() < threads * n && nb + group.len() < ch {
                if !read_exact_or_eof(&mut rd, &mut buf)? {
                    finished = true;
                    break;
                }
                group.push(buf.clone());
            }
            if group.is_empty() {
                break;
            }
            let keys: Vec<usize> = (0..group.len()).filter(|i| (nb + i) % n == 0).collect();
            let preds: Vec<Result<(Ab, Vec<f32>)>> = keys
                .par_iter()
                .map(|&i| {
                    let g = &group[i];
                    let small = resize_gray(g, w, h, 64, 64)
                        .into_iter()
                        .map(|v| v as f32)
                        .collect();
                    Ok((predict_ab(plan, &lut, g, w, h)?, small))
                })
                .collect();
            let mut preds = preds.into_iter();
            if writer.is_none() {
                writer = Some(ff.spawn_writer(&wargs, Some(log.try_clone()?))?);
            }
            let stdin = writer.as_mut().unwrap().stdin.as_mut().unwrap();
            let mut emit = |gray: &[u8], ab: &Ab, rgb: &mut Vec<u8>| -> Result<()> {
                compose(&lut, gray, w, h, ab, o.sat, rgb);
                stdin.write_all(rgb).context(tr!(
                    "ffmpeg (writer) closed unexpectedly, see ffmpeg.log in the work folder"
                ))
            };
            for (i, g) in group.into_iter().enumerate() {
                if (nb + i) % n == 0 {
                    let (ab_raw, small) = preds.next().unwrap()?;
                    let cut = match &st.small {
                        Some(prev) => {
                            prev.iter()
                                .zip(&small)
                                .map(|(a, b)| (a - b).abs())
                                .sum::<f32>()
                                / small.len() as f32
                                > o.cut
                        }
                        None => false,
                    };
                    let ab_new = match (&st.ab, cut) {
                        (Some(prev), false) => prev.mix(&ab_raw, 1.0 - o.smooth),
                        _ => ab_raw,
                    };
                    if !pending.is_empty() {
                        let a = st.ab.clone().unwrap_or_else(|| ab_new.clone());
                        let b = if cut || st.ab.is_none() {
                            None
                        } else {
                            Some(&ab_new)
                        };
                        for (k, pg) in pending.drain(..).enumerate() {
                            let t = (k + 1) as f32 / n as f32;
                            let ab = match b {
                                Some(b) => a.mix(b, t),
                                None => a.clone(),
                            };
                            emit(&pg, &ab, &mut rgb)?;
                        }
                    }
                    emit(&g, &ab_new, &mut rgb)?;
                    st.ab = Some(ab_new);
                    st.small = Some(small);
                } else {
                    pending.push(g);
                }
                processed += 1;
            }
            nb = processed - (c - done_blocks) * ch; // fotogrammi effettivi in questo blocco
            let el = t_start.elapsed().as_secs_f64();
            let v = processed as f64 / el.max(0.001);
            let tot = total.max(1);
            job.progress(((skip + processed) as f32 / tot as f32).min(0.99));
            job.status(tr!(
                "Block {b}: {v} frames/s, about {t} left",
                b = c + 1,
                v = format!("{v:.1}"),
                t = fmt_secs((tot.saturating_sub(skip + processed)) as f64 / v.max(0.001))
            ));
        }
        if let Some(mut wr) = writer {
            if !pending.is_empty() {
                let a = st.ab.clone().ok_or_else(|| anyhow!("no colour computed"))?;
                let stdin = wr.stdin.as_mut().unwrap();
                for pg in pending.drain(..) {
                    compose(&lut, &pg, w, h, &a, o.sat, &mut rgb);
                    stdin.write_all(&rgb)?;
                }
            }
            drop(wr.stdin.take());
            if !wr.wait()?.success() {
                bail!(
                    "{} {}",
                    tr!("ffmpeg (writer) failed, see ffmpeg.log in"),
                    work.display()
                );
            }
            std::fs::rename(&part, work.join(format!("block_{c:04}.mp4")))?;
            save_state(&work.join(format!("state_{c:04}.bin")), &st)?;
            job.log(tr!("Block {b} completed", b = c + 1));
            c += 1;
        } else {
            break;
        }
        if nb < ch {
            break;
        }
    }
    // assicura che il lettore abbia finito (errori di lettura)
    let mut rest = Vec::new();
    let _ = rd.read_to_end(&mut rest);

    let mut blocks: Vec<PathBuf> = std::fs::read_dir(&work)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            n.starts_with("block_") && n.ends_with(".mp4") && !n.ends_with(".part.mp4")
        })
        .collect();
    blocks.sort();
    if blocks.is_empty() {
        bail!(tr!("No frame processed: check the video and ffmpeg.log"));
    }
    job.status(tr!(
        "Joining {n} blocks and adding the original audio…",
        n = blocks.len()
    ));
    let list: String = blocks
        .iter()
        .map(|b| format!("file '{}'\n", b.file_name().unwrap().to_string_lossy()))
        .collect();
    std::fs::write(work.join("list.txt"), list)?;
    ff.run_in(
        &[
            s("-f"),
            s("concat"),
            s("-safe"),
            s("0"),
            s("-i"),
            s("list.txt"),
            s("-c"),
            s("copy"),
            s("joined.mp4"),
        ],
        job,
        0.0,
        0.99,
        0.0,
        Some(&work),
    )?;
    let mut a = vec![s("-i"), p(&work.join("joined.mp4"))];
    if o.from > 0.0 {
        a.extend([s("-ss"), s(o.from)]);
    }
    if trial {
        a.extend([s("-t"), s(o.len)]);
    }
    a.extend([
        s("-i"),
        p(video),
        s("-map"),
        s("0:v:0"),
        s("-map"),
        s("1:a?"),
        s("-c"),
        s("copy"),
        s("-shortest"),
        s("-movflags"),
        s("+faststart"),
        p(&out),
    ]);
    ff.run(&a, job, 0.0, 0.99, 0.01)?;
    if !o.keep_work {
        let _ = std::fs::remove_dir_all(&work);
    }
    job.add_output(out.clone());
    Ok(tr!("Done: {f}", f = out.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn neutral_color_keeps_gray() {
        let lut = ColorLut::new();
        for g in [0u8, 17, 64, 128, 200, 255] {
            let rgb = lut.lab_to_rgb(lut.l[g as usize], 0.0, 0.0);
            for c in rgb {
                assert!((c as i32 - g as i32).abs() <= 1, "grigio {g} -> {rgb:?}");
            }
        }
        // a positivo = verso il rosso
        let r = lut.lab_to_rgb(50.0, 40.0, 0.0);
        assert!(r[0] > r[1]);
    }

    /// Confronto numerico con onnxruntime (solo se MT_TEST_MODEL e' impostata).
    #[test]
    fn model_matches_reference() {
        let (Ok(m), Ok(o)) = (std::env::var("MT_TEST_MODEL"), std::env::var("MT_TEST_OUT")) else {
            return;
        };
        let plan = load_model(Path::new(&m)).unwrap();
        let data: Vec<f32> = (0..IN * IN)
            .map(|i| (i % IN) as f32 * 100.0 / 255.0)
            .collect();
        let input: Tensor = tract_ndarray::Array4::from_shape_vec((1, 1, IN, IN), data)
            .unwrap()
            .into();
        let out = plan.run(tvec!(input.into())).unwrap();
        let v: Vec<f32> = out[0]
            .to_plain_array_view::<f32>()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        std::fs::write(
            o,
            v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>(),
        )
        .unwrap();
        // percorso completo grigio -> ab, anche in parallelo
        let lut = ColorLut::new();
        let gray: Vec<u8> = (0..640 * 360)
            .map(|i| (i % 640 * 255 / 639) as u8)
            .collect();
        let abs: Vec<Ab> = (0..4)
            .into_par_iter()
            .map(|_| predict_ab(&plan, &lut, &gray, 640, 360).unwrap())
            .collect();
        assert_eq!((abs[0].h, abs[0].w), (64, 64));
        let mut rgb = vec![0u8; 640 * 360 * 3];
        compose(&lut, &gray, 640, 360, &abs[0], 1.0, &mut rgb);
    }

    fn media() -> Option<(crate::core::ffmpeg::Ff, std::path::PathBuf)> {
        let dir = std::path::PathBuf::from(std::env::var("MT_MEDIA").ok()?);
        Some((crate::core::deps::Deps::detect(None).ff()?, dir))
    }

    #[test]
    fn colorize_real() {
        let Some((ff, d)) = media() else { return };
        let plan = load_model(&d.join("dummy.onnx")).unwrap();
        let job = Job::new(&egui::Context::default());
        let o = Opts {
            every: 4,
            smooth: 0.5,
            sat: 30.0,
            cut: 30.0,
            from: 1.0,
            len: 5.0,
            block_min: 0.05,
            crf: 23,
            preset: 0,
            keep_work: false,
        };
        let r = run(&ff, &job, &plan, &d.join("bw_dark.mp4"), &o).unwrap();
        println!("{r}");
        let out = d.join("bw_dark_colorized_test_1s.mp4");
        let i = ff.probe(&out).unwrap();
        println!("durata {}", i.duration);
        assert!((i.duration - 5.0).abs() < 0.2);
        // deve esserci colore: U o V non costanti
        let raw = ff.grab_raw(&out, 2.0, "", "yuv420p").unwrap();
        let (w, h) = (640usize, 360usize);
        let u = &raw[w * h..w * h + w * h / 4];
        let (mn, mx) = (u.iter().min().unwrap(), u.iter().max().unwrap());
        println!("U range {mn}..{mx}");
        assert!(mx - mn > 5);
    }
}
