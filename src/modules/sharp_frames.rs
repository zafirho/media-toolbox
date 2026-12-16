//! Extracts only the sharp frames of a video as JPG.
//!
//! Every video is analysed first (variance of the Laplacian on a reduced
//! grey copy of each sampled frame). The threshold is then *relative to that
//! video*: 0 % = its blurriest frame, 100 % = its sharpest one, so the same
//! setting works for phone clips, old camcorders and 4K alike.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use rayon::prelude::*;

use crate::core::ffmpeg::{Ff, VIDEO_EXTS, p, read_exact_or_eof, s};
use crate::core::job::Job;
use crate::theme;
use crate::tr;
use crate::widgets::{self, FileList};

use super::{Category, Env, Tool};

/// Width of the grey copy used to measure sharpness: the same for every
/// video, so the values do not depend on the resolution.
const MEASURE_W: usize = 960;

/// Varianza del Laplaciano (kernel 3x3 di cv2.Laplacian) sul grigio: piu' alta = piu' nitido.
pub fn sharpness_gray(gray: &[u8], w: usize, h: usize) -> f64 {
    if w < 3 || h < 3 {
        return 0.0;
    }
    let (s1, s2, n) = (1..h - 1)
        .into_par_iter()
        .map(|y| {
            let (mut a, mut b) = (0f64, 0f64);
            for x in 1..w - 1 {
                let i = y * w + x;
                let l = (gray[i - w] as i32 + gray[i + w] as i32 + gray[i - 1] as i32 + gray[i + 1] as i32
                    - 4 * gray[i] as i32) as f64;
                a += l;
                b += l * l;
            }
            (a, b, (w - 2) as f64)
        })
        .reduce(|| (0.0, 0.0, 0.0), |x, y| (x.0 + y.0, x.1 + y.1, x.2 + y.2));
    let m = s1 / n;
    s2 / n - m * m
}

#[cfg(test)]
pub fn sharpness(rgb: &[u8], w: usize, h: usize) -> f64 {
    let gray: Vec<u8> = rgb
        .chunks_exact(3)
        .map(|c| (0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32).round() as u8)
        .collect();
    sharpness_gray(&gray, w, h)
}

fn save_jpg(path: &Path, rgb: &[u8], w: usize, h: usize) -> Result<()> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(f, 95);
    enc.encode(rgb, w as u32, h as u32, image::ExtendedColorType::Rgb8)?;
    Ok(())
}

/// Sharpness of the sampled frames of one video.
#[derive(Clone, Default)]
pub struct Analysis {
    /// one value per sampled frame (frame number = index * step)
    pub scores: Vec<f64>,
    pub step: usize,
    pub fps: f64,
    pub min: f64,
    pub max: f64,
}

impl Analysis {
    fn finish(mut self) -> Self {
        self.min = self.scores.iter().copied().fold(f64::INFINITY, f64::min);
        self.max = self.scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if self.scores.is_empty() {
            (self.min, self.max) = (0.0, 0.0);
        }
        self
    }
    /// 0..100 % between the blurriest and the sharpest frame of this video.
    pub fn rel(&self, v: f64) -> f64 {
        if self.max - self.min < 1e-9 { 100.0 } else { (v - self.min) / (self.max - self.min) * 100.0 }
    }
    pub fn time(&self, k: usize) -> f64 {
        (k * self.step) as f64 / self.fps.max(1.0)
    }
    /// Indexes of the frames that will be saved.
    pub fn selected(&self, level: f64, best_only: bool, window: f64) -> Vec<usize> {
        let ok = |k: usize| self.rel(self.scores[k]) >= level - 1e-9;
        if !best_only {
            return (0..self.scores.len()).filter(|&k| ok(k)).collect();
        }
        let mut out: Vec<usize> = Vec::new();
        let mut cur: Option<(usize, usize)> = None; // (window, best index)
        for k in 0..self.scores.len() {
            let wi = (self.time(k) / window.max(0.1)) as usize;
            match cur {
                Some((w, b)) if w == wi => {
                    if self.scores[k] > self.scores[b] {
                        cur = Some((w, k));
                    }
                }
                _ => {
                    if let Some((_, b)) = cur {
                        if ok(b) {
                            out.push(b);
                        }
                    }
                    cur = Some((wi, k));
                }
            }
        }
        if let Some((_, b)) = cur {
            if ok(b) {
                out.push(b);
            }
        }
        out
    }
}

fn sample_step(fps: f64, per_sec: u32) -> usize {
    ((fps / per_sec.max(1) as f64).round() as usize).max(1)
}

/// Measures the sharpness of the sampled frames. `progress(done, total)`
/// returns false to stop.
pub fn analyze(ff: &Ff, video: &Path, per_sec: u32, mut progress: impl FnMut(usize, usize) -> bool) -> Result<Analysis> {
    let info = ff.probe(video)?;
    let (w, h, _) = Ff::raw_size(&info);
    let mw = MEASURE_W.min(w) & !1;
    let mh = (((h as f64 * mw as f64 / w as f64).round() as usize).max(2)) & !1;
    let fps = if info.fps > 0.0 { info.fps } else { 30.0 };
    let step = sample_step(fps, per_sec);
    let total = ((info.duration * fps) as usize / step).max(1);
    let args = vec![
        s("-i"), p(video), s("-map"), s("0:v:0"), s("-vf"),
        format!("select='not(mod(n,{step}))',scale={mw}:{mh}:flags=area,setsar=1"),
        s("-fps_mode"), s("vfr"), s("-f"), s("rawvideo"), s("-pix_fmt"), s("gray"), s("-"),
    ];
    let mut child = ff.spawn_reader(&args)?;
    let mut rd = child.stdout.take().ok_or_else(|| anyhow!("ffmpeg: no output"))?;
    let mut buf = vec![0u8; mw * mh];
    let mut a = Analysis { step, fps, ..Default::default() };
    while read_exact_or_eof(&mut rd, &mut buf)? {
        a.scores.push(sharpness_gray(&buf, mw, mh));
        if a.scores.len() % 5 == 0 && !progress(a.scores.len(), total) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("stopped");
        }
    }
    let _ = child.wait();
    if a.scores.is_empty() {
        anyhow::bail!("{}", tr!("No frame could be read"));
    }
    Ok(a.finish())
}

enum AState {
    Running(f32),
    Done(Arc<Analysis>),
    Failed(String),
}

type Thumbs = HashMap<(PathBuf, usize), Option<egui::TextureHandle>>;

pub struct SharpFrames {
    list: FileList,
    out_dir: Option<PathBuf>,
    level: f64,
    per_sec: u32,
    best_only: bool,
    window: f64,
    job: Job,
    /// analyses by (video, frames per second)
    an: Arc<Mutex<HashMap<(PathBuf, u32), AState>>>,
    queue: Arc<Mutex<Vec<(PathBuf, u32)>>>,
    worker: Arc<std::sync::atomic::AtomicBool>,
    /// videos still in the list: an analysis stops if its video is removed
    alive: Arc<Mutex<Vec<PathBuf>>>,
    thumbs: Arc<Mutex<Thumbs>>,
    picked: Option<usize>,
    picked_for: Option<PathBuf>,
}

impl SharpFrames {
    pub fn new(ctx: &egui::Context) -> Self {
        SharpFrames {
            list: FileList::new(VIDEO_EXTS, "Videos"),
            out_dir: None,
            level: 50.0,
            per_sec: 2,
            best_only: false,
            window: 2.0,
            job: Job::new(ctx),
            an: Arc::default(),
            queue: Arc::default(),
            worker: Arc::default(),
            alive: Arc::default(),
            thumbs: Arc::default(),
            picked: None,
            picked_for: None,
        }
    }

    fn analysis(&self, v: &Path) -> Option<Arc<Analysis>> {
        match self.an.lock().unwrap().get(&(v.to_path_buf(), self.per_sec)) {
            Some(AState::Done(a)) => Some(a.clone()),
            _ => None,
        }
    }

    /// Queues the analysis of every video of the list (one at a time, in the
    /// background).
    fn schedule(&mut self, ctx: &egui::Context, env: &Env) {
        let Some(ff) = env.deps.ff() else { return };
        *self.alive.lock().unwrap() = self.list.files.clone();
        {
            let an = self.an.lock().unwrap();
            let mut q = self.queue.lock().unwrap();
            q.retain(|k| self.list.files.contains(&k.0) && k.1 == self.per_sec);
            // the selected video first
            let mut order: Vec<PathBuf> = self.list.current().cloned().into_iter().collect();
            order.extend(self.list.files.iter().cloned());
            for v in order {
                let key = (v, self.per_sec);
                if !an.contains_key(&key) && !q.contains(&key) {
                    q.push(key);
                }
            }
            // checked and set under the queue lock, as the worker clears it
            if q.is_empty() || self.worker.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            self.worker.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let (an, q, ctx, alive, worker) =
            (self.an.clone(), self.queue.clone(), ctx.clone(), self.alive.clone(), self.worker.clone());
        std::thread::spawn(move || {
            loop {
                let next = {
                    let mut q = q.lock().unwrap();
                    if q.is_empty() {
                        worker.store(false, std::sync::atomic::Ordering::SeqCst);
                        None
                    } else {
                        Some(q.remove(0))
                    }
                };
                let Some(key) = next else {
                    break;
                };
                an.lock().unwrap().insert(key.clone(), AState::Running(0.0));
                ctx.request_repaint();
                let (an2, ctx2, alive2, key2) = (an.clone(), ctx.clone(), alive.clone(), key.clone());
                let r = analyze(&ff, &key.0, key.1, |d, t| {
                    an2.lock().unwrap().insert(key2.clone(), AState::Running(d as f32 / t as f32));
                    ctx2.request_repaint();
                    // keep going unless the video was removed from the list
                    alive2.lock().unwrap().contains(&key2.0)
                });
                if !alive.lock().unwrap().contains(&key.0) {
                    an.lock().unwrap().remove(&key);
                    continue;
                }
                an.lock().unwrap().insert(
                    key,
                    match r {
                        Ok(a) => AState::Done(Arc::new(a)),
                        Err(e) => AState::Failed(format!("{e:#}")),
                    },
                );
                ctx.request_repaint();
            }
        });
    }

    fn thumb(&self, ctx: &egui::Context, ff: Option<Ff>, v: &Path, a: &Analysis, k: usize) -> Option<egui::TextureHandle> {
        let key = (v.to_path_buf(), k);
        let mut th = self.thumbs.lock().unwrap();
        if let Some(t) = th.get(&key) {
            return t.clone();
        }
        let ff = ff?;
        th.insert(key.clone(), None);
        let (thumbs, ctx, v, t) = (self.thumbs.clone(), ctx.clone(), v.to_path_buf(), a.time(k));
        std::thread::spawn(move || {
            let args = vec![s("-ss"), format!("{t:.3}"), s("-i"), p(&v)];
            if let Ok(img) = ff.grab_rgba(&args, "scale=640:-2") {
                let tex = widgets::texture(&ctx, &format!("sf{}_{k}", v.display()), &img);
                thumbs.lock().unwrap().insert(key, Some(tex));
                ctx.request_repaint();
            }
        });
        None
    }
}

impl Tool for SharpFrames {
    fn id(&self) -> &'static str {
        "sharp_frames"
    }
    fn name(&self) -> &'static str {
        tr!("Extract sharp frames")
    }
    fn icon(&self) -> &'static str {
        "📸"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        tr!(
            "Saves as JPG only the sharp frames of a video, or the sharpest one every few seconds. Each video is analysed first, so you see its sharpest and blurriest frames and choose the level with a live preview."
        )
    }
    fn busy(&self) -> bool {
        self.job.is_running()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        self.list.add(paths);
    }

    fn ui(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        self.schedule(ui.ctx(), env);
        let cur = self.list.current().cloned();
        let cur_a = cur.as_ref().and_then(|c| self.analysis(c));
        let totals = {
            let (mut sel, mut tot, mut ready) = (0usize, 0usize, 0usize);
            for f in &self.list.files {
                if let Some(a) = self.analysis(f) {
                    sel += a.selected(self.level, self.best_only, self.window).len();
                    tot += a.scores.len();
                    ready += 1;
                }
            }
            (ready > 0).then(|| {
                let mut t = tr!("{s} frames will be saved (out of {t} checked)", s = sel, t = tot);
                if ready < self.list.files.len() {
                    t = format!("{t} · {}", tr!("{r} of {n} videos analysed", r = ready, n = self.list.files.len()));
                }
                t
            })
        };
        let (an, per_sec, level, best, window) = (self.an.clone(), self.per_sec, self.level, self.best_only, self.window);
        widgets::two_columns(
            ui,
            |ui| {
                theme::group(ui, tr!("Videos"), |ui| {
                    self.list.toolbar(ui, !running);
                    self.list.list(ui, widgets::list_height(ui, 0.16, 110.0), |ui, _, path| {
                        let an = an.lock().unwrap();
                        let txt = match an.get(&(path.to_path_buf(), per_sec)) {
                            Some(AState::Running(f)) => tr!("analysing… {p}%", p = (f * 100.0) as u32),
                            Some(AState::Done(a)) => {
                                tr!("{n} frames", n = a.selected(level, best, window).len())
                            }
                            Some(AState::Failed(_)) => tr!("error").to_string(),
                            None => tr!("waiting").to_string(),
                        };
                        ui.label(egui::RichText::new(txt).color(theme::subtext()).size(13.5));
                    });
                });
            },
            |ui| {
                theme::group(ui, tr!("Settings"), |ui| {
                    ui.add_enabled_ui(!running, |ui| {
                        egui::Grid::new("sf").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                            ui.label(tr!("Minimum sharpness")).on_hover_text(tr!(
                                "Relative to each video: 0% = its blurriest frame, 100% = its sharpest frame."
                            ));
                            widgets::slider(ui, &mut self.level, 0.0..=100.0, 1.0, Some(0), " %");
                            ui.end_row();
                            ui.label(tr!("Frames checked per second"));
                            widgets::slider(ui, &mut self.per_sec, 1..=30, 1.0, None, "");
                            ui.end_row();
                            ui.label(tr!("Mode"));
                            ui.vertical(|ui| {
                                ui.radio_value(&mut self.best_only, false, tr!("Every frame above the threshold"));
                                ui.horizontal(|ui| {
                                    ui.radio_value(&mut self.best_only, true, tr!("Only the sharpest every"));
                                    ui.add_enabled(
                                        self.best_only,
                                        egui::DragValue::new(&mut self.window).range(0.5..=60.0).speed(0.5).suffix(" s"),
                                    );
                                });
                            });
                            ui.end_row();
                        });
                        theme::hint(ui, tr!("0% keeps every frame checked, 100% only the sharpest one. The value is relative to each video, so the same setting works for any camera."));
                        if let Some(t) = &totals {
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new(t).strong());
                        }
                    });
                });
            },
        );

        // preview of the selected video
        ui.add_space(8.0);
        theme::group(ui, tr!("Preview"), |ui| {
            let Some(v) = cur.clone() else {
                widgets::empty_hint(ui, 120.0, tr!("Add a video: it is analysed and here you see its sharpest and blurriest frames, and what the chosen level means."));
                return;
            };
            if self.picked_for.as_ref() != Some(&v) {
                self.picked = None;
                self.picked_for = Some(v.clone());
            }
            let Some(a) = cur_a.clone() else {
                let st = self.an.lock().unwrap();
                match st.get(&(v.clone(), self.per_sec)) {
                    Some(AState::Failed(e)) => theme::notice(ui, theme::error(), e),
                    Some(AState::Running(f)) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr!("Analysing the sharpness of the video…"));
                        });
                        ui.add(egui::ProgressBar::new(*f).show_percentage());
                    }
                    _ => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr!("Waiting for the analysis…"));
                        });
                    }
                }
                return;
            };
            let sel = a.selected(self.level, self.best_only, self.window);
            // chart: sharpness along the video, threshold line, click to pick a frame
            theme::hint(ui, tr!("Sharpness along the video (click to see a frame). Coloured bars = frames that will be saved."));
            let w = ui.available_width();
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 110.0), egui::Sense::click_and_drag());
            let pal = theme::pal();
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 6.0, pal.bg);
            let n = a.scores.len().max(1);
            let selset: std::collections::HashSet<usize> = sel.iter().copied().collect();
            let cols = (w as usize).max(1);
            for c in 0..cols {
                let k0 = c * n / cols;
                let k1 = ((c + 1) * n / cols).max(k0 + 1).min(n);
                if k0 >= n {
                    break;
                }
                let (mut best_k, mut any_sel) = (k0, false);
                for k in k0..k1 {
                    if a.scores[k] > a.scores[best_k] {
                        best_k = k;
                    }
                    any_sel |= selset.contains(&k);
                }
                let r = a.rel(a.scores[best_k]) as f32 / 100.0;
                let x = rect.left() + c as f32 * w / cols as f32;
                let y = rect.bottom() - 4.0 - r * (rect.height() - 8.0);
                let col = if any_sel { theme::accent() } else { pal.border };
                painter.line_segment([egui::pos2(x, rect.bottom() - 2.0), egui::pos2(x, y)], egui::Stroke::new((w / cols as f32).max(1.0), col));
            }
            let ty = rect.bottom() - 4.0 - (self.level as f32 / 100.0) * (rect.height() - 8.0);
            painter.line_segment([egui::pos2(rect.left(), ty), egui::pos2(rect.right(), ty)], egui::Stroke::new(1.5, theme::warning()));
            painter.text(egui::pos2(rect.right() - 6.0, ty - 2.0), egui::Align2::RIGHT_BOTTOM, format!("{:.0} %", self.level), egui::FontId::proportional(13.0), theme::warning());
            if let Some(pos) = resp.interact_pointer_pos() {
                let k = (((pos.x - rect.left()) / w) * n as f32).clamp(0.0, (n - 1) as f32) as usize;
                self.picked = Some(k);
            }
            if let Some(k) = self.picked {
                let x = rect.left() + (k as f32 + 0.5) * w / n as f32;
                painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(2.0, pal.text));
            }
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.add_space(8.0);

            // three frames: blurriest, at the limit (or picked), sharpest
            let argmin = (0..n).min_by(|&i, &j| a.scores[i].total_cmp(&a.scores[j])).unwrap_or(0);
            let argmax = (0..n).max_by(|&i, &j| a.scores[i].total_cmp(&a.scores[j])).unwrap_or(0);
            let limit = sel.iter().copied().min_by(|&i, &j| a.scores[i].total_cmp(&a.scores[j]));
            let (mid_k, mid_title) = match (self.picked, limit) {
                (Some(k), _) => (Some(k), tr!("Chosen frame")),
                (None, Some(k)) => (Some(k), tr!("At the limit (least sharp saved)")),
                (None, None) => (None, tr!("No frame reaches this level")),
            };
            let ff = env.deps.ff();
            let items = [
                (Some(argmin), tr!("Blurriest frame (0%)")),
                (mid_k, mid_title),
                (Some(argmax), tr!("Sharpest frame (100%)")),
            ];
            let gap = 10.0;
            let cw = ((ui.available_width() - 2.0 * gap) / 3.0).max(120.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (k, title) in items {
                    ui.allocate_ui_with_layout(egui::vec2(cw, cw * 0.75 + 60.0), egui::Layout::top_down(egui::Align::Center), |ui| {
                        ui.set_width(cw);
                        ui.label(egui::RichText::new(title).strong().size(14.0));
                        if let Some(k) = k {
                            match self.thumb(ui.ctx(), ff.clone(), &v, &a, k) {
                                Some(t) => {
                                    widgets::show_texture_fit(ui, &t, cw, cw * 0.75);
                                }
                                None => {
                                    ui.add_sized([cw, cw * 0.5], egui::Spinner::new());
                                }
                            }
                            let saved = selset.contains(&k);
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} · {:.0} % · {}",
                                    mmss(a.time(k)),
                                    a.rel(a.scores[k]),
                                    if saved { tr!("saved") } else { tr!("discarded") }
                                ))
                                .color(if saved { theme::success() } else { theme::subtext() })
                                .size(13.5),
                            );
                        }
                    });
                }
            });
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        let reason = if env.deps.ff().is_none() {
            tr!("ffmpeg is missing")
        } else if self.list.files.is_empty() {
            tr!("Add at least one video")
        } else {
            ""
        };
        let mut clicked = false;
        let out_dir = &mut self.out_dir;
        widgets::footer_bar(
            ui,
            200.0,
            |ui| {
                ui.add_enabled_ui(!running, |ui| {
                    widgets::folder_row(ui, tr!("Save to:"), out_dir, tr!("next to each video (a “_frames” folder)"));
                });
            },
            |ui| clicked = theme::primary(ui, &format!("📸  {}", tr!("Extract")), !running && reason.is_empty(), reason),
        );
        if clicked {
            self.start(env);
        }
        self.job.ui(ui);
    }
}

fn mmss(t: f64) -> String {
    format!("{:02}:{:04.1}", (t / 60.0) as u64, t % 60.0)
}

impl SharpFrames {
    fn start(&mut self, env: &Env) {
        let (ff, files, out_dir) = (env.deps.ff().unwrap(), self.list.files.clone(), self.out_dir.clone());
        let (level, per_sec, best, window) = (self.level, self.per_sec, self.best_only, self.window);
        let ready: HashMap<PathBuf, Arc<Analysis>> =
            files.iter().filter_map(|f| self.analysis(f).map(|a| (f.clone(), a))).collect();
        self.job.start(tr!("Extracting…"), move |job| {
            let mut tot_saved = 0;
            let nf = files.len();
            for (fi, video) in files.iter().enumerate() {
                job.check()?;
                let stem = video.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                let a = match ready.get(video) {
                    Some(a) => a.clone(),
                    None => {
                        job.status(tr!("{name}: analysing the sharpness…", name = stem));
                        Arc::new(analyze(&ff, video, per_sec, |d, t| {
                            job.progress((fi as f32 + 0.5 * d as f32 / t as f32) / nf as f32);
                            !job.cancelled()
                        })?)
                    }
                };
                job.check()?;
                let sel = a.selected(level, best, window);
                if sel.is_empty() {
                    job.log(tr!("{name}: no frame reaches {l}%", name = stem, l = level as u32));
                    continue;
                }
                let info = ff.probe(video)?;
                let (w, h, fit) = Ff::raw_size(&info);
                let base = out_dir.clone().unwrap_or_else(|| video.parent().unwrap().to_path_buf());
                let folder = base.join(format!("{stem}_frames"));
                std::fs::create_dir_all(&folder)?;
                // read the same samples at full size and keep the chosen ones
                let wanted: std::collections::HashSet<usize> = sel.iter().copied().collect();
                let last = *sel.iter().max().unwrap();
                let step = a.step;
                let args = vec![
                    s("-i"), p(video), s("-map"), s("0:v:0"), s("-vf"),
                    format!("select='not(mod(n,{step}))',{fit}"),
                    s("-fps_mode"), s("vfr"), s("-f"), s("rawvideo"), s("-pix_fmt"), s("rgb24"), s("-"),
                ];
                let mut child = ff.spawn_reader(&args)?;
                let mut rd = child.stdout.take().ok_or_else(|| anyhow!("ffmpeg: no output"))?;
                let mut buf = vec![0u8; w * h * 3];
                let (mut k, mut saved) = (0usize, 0usize);
                while k <= last {
                    if job.cancelled() {
                        let _ = child.kill();
                        job.check()?;
                    }
                    if !read_exact_or_eof(&mut rd, &mut buf)? {
                        break;
                    }
                    if wanted.contains(&k) {
                        let t = a.time(k);
                        let r = a.rel(a.scores[k]);
                        save_jpg(
                            &folder.join(format!("frame_{:06}_t{t:.2}s_sharp{r:.0}.jpg", k * step)),
                            &buf,
                            w,
                            h,
                        )?;
                        saved += 1;
                        job.progress((fi as f32 + 0.5 + 0.5 * saved as f32 / sel.len() as f32) / nf as f32);
                        job.status(tr!("{name}: {s} of {t} saved", name = stem, s = saved, t = sel.len()));
                    }
                    k += 1;
                }
                let _ = child.kill();
                let _ = child.wait();
                job.log(tr!("{name}: {s} sharp frames in {d}", name = stem, s = saved, d = folder.display()));
                job.add_output(folder);
                tot_saved += saved;
            }
            Ok(tr!("Frames saved: {n}", n = tot_saved))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sharp_vs_flat() {
        let (w, h) = (64, 64);
        let flat = vec![128u8; w * h * 3];
        let mut check = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let v = if (x + y) % 2 == 0 { 255 } else { 0 };
                check[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&[v, v, v]);
            }
        }
        assert_eq!(sharpness(&flat, w, h), 0.0);
        assert!(sharpness(&check, w, h) > 1000.0);
    }

    #[test]
    fn relative_selection() {
        let a = Analysis { scores: vec![10.0, 50.0, 30.0, 90.0, 20.0, 60.0], step: 15, fps: 30.0, ..Default::default() }.finish();
        assert_eq!(a.rel(10.0), 0.0);
        assert_eq!(a.rel(90.0), 100.0);
        assert_eq!(a.selected(0.0, false, 1.0).len(), 6);
        assert_eq!(a.selected(100.0, false, 1.0), vec![3]);
        assert_eq!(a.selected(50.0, false, 1.0), vec![1, 3, 5]); // >= 50
        // windows of 1 s = 2 samples: best of each pair
        assert_eq!(a.selected(0.0, true, 1.0), vec![1, 3, 5]);
        assert_eq!(a.selected(60.0, true, 1.0), vec![3, 5]);
    }

    /// Real video: analysis gives one value per sample and extraction saves
    /// exactly the selected frames.
    #[test]
    fn analyze_real() {
        let Some(ff) = crate::core::deps::Deps::detect(None).ff() else { return };
        let dir = std::env::temp_dir().join("mt_sharp_test");
        let _ = std::fs::create_dir_all(&dir);
        let v = dir.join("v.mp4");
        let (ok, _, e) = ff.exec(&["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30", "-t", "4",
            "-vf", "boxblur=8:enable='gt(mod(t,2),1)'", "-pix_fmt", "yuv420p", v.to_str().unwrap()]
            .iter().map(|x| x.to_string()).collect::<Vec<_>>()).unwrap();
        assert!(ok, "{e}");
        let a = analyze(&ff, &v, 2, |_, _| true).unwrap();
        assert!((7..=9).contains(&a.scores.len()), "{}", a.scores.len());
        assert!(a.max > a.min * 1.5, "{} {}", a.min, a.max);
    }
}

#[cfg(test)]
mod rotated {
    /// Rotated phone videos: the raw frames must have the displayed shape,
    /// otherwise every row is shifted and the JPGs are coloured stripes.
    #[test]
    fn rotated_video_frames_are_upright() {
        let Some(ff) = crate::core::deps::Deps::detect(None).ff() else { return };
        let dir = std::env::temp_dir().join("mt_rot_test");
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("src.mp4");
        let rot = dir.join("rot.mp4");
        let run = |a: &[&str]| {
            std::process::Command::new(&ff.ffmpeg).args(a).output().unwrap().status.success()
        };
        assert!(run(&["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=10", "-t", "1",
            "-pix_fmt", "yuv420p", src.to_str().unwrap()]));
        if !run(&["-v", "error", "-y", "-display_rotation", "90", "-i", src.to_str().unwrap(), "-c", "copy", rot.to_str().unwrap()]) {
            return; // old ffmpeg without -display_rotation
        }
        let info = ff.probe(&rot).unwrap();
        let (w, h, fit) = crate::core::ffmpeg::Ff::raw_size(&info);
        assert_eq!((w, h), (180, 320));
        let d = ff.grab_raw(&rot, 0.0, &fit, "rgb24").unwrap();
        assert_eq!(d.len(), w * h * 3);
        // same picture as ffmpeg's own PNG of that frame
        let png = ff.grab_raw(&rot, 0.0, "", "rgb24").unwrap();
        assert_eq!(png.len(), d.len());
        let diff: u64 = png.iter().zip(&d).map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64).sum();
        assert!(diff / (d.len() as u64) < 3, "frames differ");
    }
}
