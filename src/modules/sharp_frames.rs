//! Extracts only the sharp frames of a video as JPG (variance of the Laplacian).

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use rayon::prelude::*;

use crate::core::ffmpeg::{VIDEO_EXTS, p, read_exact_or_eof, s};
use crate::core::job::Job;
use crate::theme;
use crate::tr;
use crate::widgets::{self, FileList};

use super::{Category, Env, Tool};

/// Varianza del Laplaciano (kernel 3x3 di cv2.Laplacian) sul grigio: piu' alta = piu' nitido.
pub fn sharpness(rgb: &[u8], w: usize, h: usize) -> f64 {
    let gray: Vec<f32> = rgb
        .chunks_exact(3)
        .map(|c| 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32)
        .collect();
    if w < 3 || h < 3 {
        return 0.0;
    }
    let (s1, s2, n) = (1..h - 1)
        .into_par_iter()
        .map(|y| {
            let (mut a, mut b) = (0f64, 0f64);
            for x in 1..w - 1 {
                let i = y * w + x;
                let l =
                    (gray[i - w] + gray[i + w] + gray[i - 1] + gray[i + 1] - 4.0 * gray[i]) as f64;
                a += l;
                b += l * l;
            }
            (a, b, (w - 2) as f64)
        })
        .reduce(|| (0.0, 0.0, 0.0), |x, y| (x.0 + y.0, x.1 + y.1, x.2 + y.2));
    let m = s1 / n;
    s2 / n - m * m
}

fn save_jpg(path: &Path, rgb: &[u8], w: usize, h: usize) -> Result<()> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(f, 95);
    enc.encode(rgb, w as u32, h as u32, image::ExtendedColorType::Rgb8)?;
    Ok(())
}

pub struct SharpFrames {
    list: FileList,
    out_dir: Option<PathBuf>,
    threshold: f64,
    per_sec: u32,
    best_only: bool,
    window: f64,
    job: Job,
}

impl SharpFrames {
    pub fn new(ctx: &egui::Context) -> Self {
        SharpFrames {
            list: FileList::new(VIDEO_EXTS, "Videos"),
            out_dir: None,
            threshold: 100.0,
            per_sec: 2,
            best_only: false,
            window: 2.0,
            job: Job::new(ctx),
        }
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
            "Saves as JPG only the sharp frames of a video, or the sharpest one every few seconds. Handy to get photos out of a video."
        )
    }
    fn busy(&self) -> bool {
        self.job.is_running()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        self.list.add(paths);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _env: &Env) {
        let running = self.job.is_running();
        widgets::two_columns(
            ui,
            |ui| {
                theme::group(ui, tr!("Videos"), |ui| {
                    self.list.toolbar(ui, !running);
                    self.list
                        .list(ui, widgets::list_height(ui, 0.35, 180.0), |_, _, _| {});
                });
            },
            |ui| {
                theme::group(ui, tr!("Settings"), |ui| {
                    ui.add_enabled_ui(!running, |ui| {
                        egui::Grid::new("sf").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                            ui.label(tr!("Frames checked per second"));
                            widgets::slider(ui, &mut self.per_sec, 1..=30, 1.0, None, "");
                            ui.end_row();
                            ui.label(tr!("Mode"));
                            ui.vertical(|ui| {
                                ui.radio_value(&mut self.best_only, false, tr!("Every frame above the threshold"));
                                ui.horizontal(|ui| {
                                    ui.radio_value(&mut self.best_only, true, tr!("Only the sharpest every"));
                                    ui.add_enabled(self.best_only, egui::DragValue::new(&mut self.window).range(0.5..=60.0).speed(0.5).suffix(" s"));
                                });
                            });
                            ui.end_row();
                            ui.label(tr!("Sharpness threshold")).on_hover_text(tr!("Higher = more selective. Each file name contains its sharpness value, so you can tune it."));
                            widgets::slider(ui, &mut self.threshold, 0.0..=500.0, 5.0, Some(0), "");
                            ui.end_row();
                        });
                    });
                });
            },
        );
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

impl SharpFrames {
    fn start(&mut self, env: &Env) {
        let (ff, files, out_dir) = (
            env.deps.ff().unwrap(),
            self.list.files.clone(),
            self.out_dir.clone(),
        );
        let (thr, per_sec, best, window) =
            (self.threshold, self.per_sec, self.best_only, self.window);
        self.job.start(tr!("Extracting…"), move |job| {
            let mut tot_saved = 0;
            let nf = files.len();
            for (fi, video) in files.iter().enumerate() {
                job.check()?;
                let info = ff.probe(video)?;
                let (w, h, fit) = crate::core::ffmpeg::Ff::raw_size(&info);
                let step = ((info.fps / per_sec as f64) as usize).max(1);
                let stem = video
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let base = out_dir
                    .clone()
                    .unwrap_or_else(|| video.parent().unwrap().to_path_buf());
                let folder = base.join(format!("{stem}_frames"));
                std::fs::create_dir_all(&folder)?;
                let total = ((info.duration * info.fps) as usize / step).max(1);
                let args = vec![
                    s("-i"),
                    p(video),
                    s("-map"),
                    s("0:v:0"),
                    s("-vf"),
                    format!("select='not(mod(n,{step}))',{fit}"),
                    s("-fps_mode"),
                    s("vfr"),
                    s("-f"),
                    s("rawvideo"),
                    s("-pix_fmt"),
                    s("rgb24"),
                    s("-"),
                ];
                let mut child = ff.spawn_reader(&args)?;
                let mut rd = child
                    .stdout
                    .take()
                    .ok_or_else(|| anyhow!("ffmpeg: no output"))?;
                let mut buf = vec![0u8; w * h * 3];
                let (mut k, mut saved) = (0usize, 0i32);
                let mut best_in: Option<(f64, usize, Vec<u8>)> = None;
                let mut win_idx = 0usize;
                let flush = |b: &mut Option<(f64, usize, Vec<u8>)>,
                             saved: &mut i32|
                 -> Result<()> {
                    if let Some((sh, fr, data)) = b.take() {
                        if sh >= thr {
                            let t = fr as f64 / info.fps;
                            save_jpg(
                                &folder.join(format!("frame_{fr:06}_t{t:.2}s_sharp{sh:.1}.jpg")),
                                &data,
                                w,
                                h,
                            )?;
                            *saved += 1;
                        }
                    }
                    Ok(())
                };
                loop {
                    if job.cancelled() {
                        let _ = child.kill();
                        job.check()?;
                    }
                    if !read_exact_or_eof(&mut rd, &mut buf)? {
                        break;
                    }
                    let frame = k * step;
                    let sh = sharpness(&buf, w, h);
                    if best {
                        let wi = (frame as f64 / info.fps / window) as usize;
                        if wi != win_idx {
                            flush(&mut best_in, &mut saved)?;
                            win_idx = wi;
                        }
                        if best_in.as_ref().is_none_or(|b| sh > b.0) {
                            best_in = Some((sh, frame, buf.clone()));
                        }
                    } else if sh >= thr {
                        let t = frame as f64 / info.fps;
                        save_jpg(
                            &folder.join(format!("frame_{frame:06}_t{t:.2}s_sharp{sh:.1}.jpg")),
                            &buf,
                            w,
                            h,
                        )?;
                        saved += 1;
                    }
                    k += 1;
                    if k % 10 == 0 {
                        job.progress((fi as f32 + (k as f32 / total as f32).min(1.0)) / nf as f32);
                        job.status(tr!(
                            "{name}: {k}/{t} checked, {s} saved",
                            name = stem,
                            k = k,
                            t = total,
                            s = saved
                        ));
                    }
                }
                flush(&mut best_in, &mut saved)?;
                let _ = child.wait();
                job.log(tr!(
                    "{name}: {s} sharp frames in {d}",
                    name = stem,
                    s = saved,
                    d = folder.display()
                ));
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
