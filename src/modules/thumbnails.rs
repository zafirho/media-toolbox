//! Explorer thumbnails for videos: embeds a cover picture in MP4/M4V/MOV files (Windows Explorer
//! shows it as the thumbnail), creates a JPG next to other formats, clears the thumbnail cache.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::core::ffmpeg::{Ff, VIDEO_EXTS, has_ext, p, s};
use crate::core::job::Job;
use crate::theme;
use crate::tr;
use crate::widgets::{self, FileList};

use super::{Category, Env, Tool};

const EMBED_EXTS: &[&str] = &["mp4", "m4v", "mov"];

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Embed,
    Jpg,
}

pub struct Thumbnails {
    list: FileList,
    mode: Mode,
    at_percent: bool,
    seconds: f64,
    percent: f64,
    skip_existing: bool,
    backup: bool,
    job: Job,
    cache_msg: String,
}

impl Thumbnails {
    pub fn new(ctx: &egui::Context) -> Self {
        Thumbnails {
            list: FileList::new(VIDEO_EXTS, "Videos"),
            mode: Mode::Embed,
            at_percent: true,
            seconds: 5.0,
            percent: 10.0,
            skip_existing: true,
            backup: false,
            job: Job::new(ctx),
            cache_msg: String::new(),
        }
    }
}

fn grab_jpg(ff: &Ff, video: &Path, t: f64, out: &Path) -> Result<()> {
    let args = vec![
        s("-y"),
        s("-v"),
        s("error"),
        s("-ss"),
        format!("{t:.2}"),
        s("-i"),
        p(video),
        s("-frames:v"),
        s("1"),
        s("-vf"),
        s("scale='min(1280,iw)':-2"),
        s("-q:v"),
        s("3"),
        p(out),
    ];
    let (ok, _, err) = ff.exec(&args)?;
    if !ok || !out.exists() {
        // video piu' corto: primo fotogramma
        let args = vec![
            s("-y"),
            s("-v"),
            s("error"),
            s("-i"),
            p(video),
            s("-frames:v"),
            s("1"),
            s("-vf"),
            s("scale='min(1280,iw)':-2"),
            s("-q:v"),
            s("3"),
            p(out),
        ];
        let (ok2, _, err2) = ff.exec(&args)?;
        if !ok2 {
            anyhow::bail!(
                "{}: {}",
                tr!("Frame extraction failed"),
                crate::core::proc::tail(&format!("{err}\n{err2}"), 3)
            );
        }
    }
    Ok(())
}

fn has_cover(ff: &Ff, video: &Path) -> bool {
    let args = vec![
        s("-v"),
        s("error"),
        s("-select_streams"),
        s("v"),
        s("-show_entries"),
        s("stream_disposition=attached_pic"),
        s("-of"),
        s("csv=p=0"),
        p(video),
    ];
    crate::core::proc::run_capture(&ff.ffprobe, &args)
        .map(|(_, out, _)| {
            String::from_utf8_lossy(&out)
                .lines()
                .any(|l| l.trim() == "1")
        })
        .unwrap_or(false)
}

fn embed(ff: &Ff, job: &Job, video: &Path, t: f64, backup: bool) -> Result<()> {
    let tmpdir = std::env::temp_dir();
    let jpg = tmpdir.join(format!("mediatoolbox_cover_{}.jpg", std::process::id()));
    grab_jpg(ff, video, t, &jpg)?;
    let ext = video
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let tmp_out = video.with_file_name(format!(
        "{}.cover_tmp.{ext}",
        video.file_stem().unwrap_or_default().to_string_lossy()
    ));
    let args = vec![
        s("-i"),
        p(video),
        s("-i"),
        p(&jpg),
        s("-map"),
        s("0:v:0"),
        s("-map"),
        s("0:a?"),
        s("-map"),
        s("0:s?"),
        s("-map"),
        s("1"),
        s("-c"),
        s("copy"),
        s("-disposition:v:1"),
        s("attached_pic"),
        s("-movflags"),
        s("+faststart"),
        p(&tmp_out),
    ];
    let r = ff.run(&args, job, 0.0, 0.0, 0.0);
    let _ = std::fs::remove_file(&jpg);
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp_out);
        return Err(e);
    }
    // conserva le date originali del file
    let meta = std::fs::metadata(video)?;
    if backup {
        let bak = video.with_file_name(format!(
            "{}.original.{ext}",
            video.file_stem().unwrap_or_default().to_string_lossy()
        ));
        std::fs::rename(video, &bak)?;
    } else {
        std::fs::remove_file(video)?;
    }
    std::fs::rename(&tmp_out, video)?;
    let _ = filetime::set_file_times(
        video,
        filetime::FileTime::from_last_access_time(&meta),
        filetime::FileTime::from_last_modification_time(&meta),
    );
    Ok(())
}

/// Elimina thumbcache_*.db (quelle in uso restano: si liberano al riavvio di Esplora).
fn clear_cache() -> String {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else {
        return tr!("Cache folder not found.").into();
    };
    let dir = PathBuf::from(local)
        .join("Microsoft")
        .join("Windows")
        .join("Explorer");
    let (mut ok, mut busy) = (0, 0);
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n.starts_with("thumbcache_") && n.ends_with(".db") {
                if std::fs::remove_file(e.path()).is_ok() {
                    ok += 1
                } else {
                    busy += 1
                }
            }
        }
    }
    tr!(
        "Cache: {ok} files deleted, {busy} in use (they are freed by restarting Explorer).",
        ok = ok,
        busy = busy
    )
}

impl Tool for Thumbnails {
    fn id(&self) -> &'static str {
        "thumbnails"
    }
    fn name(&self) -> &'static str {
        tr!("Explorer thumbnails")
    }
    fn icon(&self) -> &'static str {
        "🖼"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        tr!(
            "Makes video previews appear in Windows Explorer: embeds a cover picture in MP4 files (no re-encoding) or creates a JPG next to the videos; clears the thumbnail cache."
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
                        .list(ui, widgets::list_height(ui, 0.4, 200.0), |ui, _, p| {
                            if has_ext(p, EMBED_EXTS) {
                                ui.colored_label(theme::success(), tr!("cover"));
                            } else {
                                ui.label(
                                    egui::RichText::new(tr!("JPG only")).color(theme::subtext()),
                                );
                            }
                        });
                });
            },
            |ui| {
                theme::group(ui, tr!("Method"), |ui| {
                    ui.add_enabled_ui(!running, |ui| {
                        ui.radio_value(&mut self.mode, Mode::Embed, tr!("Embed the cover in MP4/M4V/MOV files (recommended); create a JPG for other formats"));
                        ui.radio_value(&mut self.mode, Mode::Jpg, tr!("Only create a JPG next to each video (videos are not modified)"));
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr!("Frame taken at"));
                            ui.radio_value(&mut self.at_percent, true, "");
                            ui.add_enabled(self.at_percent, egui::DragValue::new(&mut self.percent).range(0.0..=95.0).suffix(" %"));
                            ui.label(tr!("of the length, or at second"));
                            ui.radio_value(&mut self.at_percent, false, "");
                            ui.add_enabled(!self.at_percent, egui::DragValue::new(&mut self.seconds).range(0.0..=36000.0));
                        });
                        ui.checkbox(&mut self.skip_existing, tr!("Skip videos that already have a cover / a JPG"));
                        if self.mode == Mode::Embed {
                            ui.checkbox(&mut self.backup, tr!("Keep a copy of the original (.original.mp4)"));
                        }
                    });
                });
                ui.add_space(8.0);
                theme::group(ui, tr!("Windows thumbnail cache"), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(format!("🧹 {}", tr!("Clear thumbnail cache"))).clicked() {
                            self.cache_msg = clear_cache();
                        }
                        if cfg!(windows) && ui.button(format!("⟳ {}", tr!("Restart Explorer"))).on_hover_text(tr!("Closes and reopens explorer.exe (open Explorer windows will close)")).clicked() {
                            let _ = crate::core::proc::command("cmd").args(["/C", "taskkill /f /im explorer.exe & start explorer.exe"]).spawn();
                        }
                    });
                    if !self.cache_msg.is_empty() {
                        theme::hint(ui, &self.cache_msg);
                    }
                    theme::hint(
                        ui,
                        tr!(
                            "AVI/DivX/MKV files cannot carry a cover that Windows reads: for native previews of those formats install a free Explorer extension such as Icaros."
                        ),
                    );
                });
            },
        );
    }

    fn footer(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let reason = if env.deps.ff().is_none() { tr!("ffmpeg is missing") } else if self.list.files.is_empty() { tr!("Add at least one video") } else { "" };
                if theme::primary(ui, &format!("🖼  {}", tr!("Create thumbnails")), !running && reason.is_empty(), reason) {
                    let (ff, files) = (env.deps.ff().unwrap(), self.list.files.clone());
                    let (mode, at_pct, pct, secs, skip, backup) = (self.mode, self.at_percent, self.percent, self.seconds, self.skip_existing, self.backup);
                    self.job.start(tr!("Thumbnails…"), move |job| {
                        let (mut done, mut skipped, mut errors) = (0, 0, 0);
                        for (i, v) in files.iter().enumerate() {
                            job.check()?;
                            job.progress(i as f32 / files.len() as f32);
                            let name = v.file_name().unwrap_or_default().to_string_lossy().into_owned();
                            job.status(format!("[{}/{}] {name}", i + 1, files.len()));
                            let res = (|| -> Result<bool> {
                                let dur = ff.probe(v).map(|i| i.duration).unwrap_or(0.0);
                                let t = if at_pct { dur * pct / 100.0 } else { secs.min((dur - 0.5).max(0.0)) };
                                if mode == Mode::Embed && has_ext(v, EMBED_EXTS) {
                                    if skip && has_cover(&ff, v) {
                                        return Ok(false);
                                    }
                                    embed(&ff, job, v, t, backup)?;
                                } else {
                                    let jpg = v.with_extension("jpg");
                                    if skip && jpg.exists() {
                                        return Ok(false);
                                    }
                                    grab_jpg(&ff, v, t, &jpg)?;
                                }
                                Ok(true)
                            })();
                            match res {
                                Ok(true) => { done += 1; job.log(format!("✔ {name}")); }
                                Ok(false) => { skipped += 1; job.log(format!("— {name} ({})", tr!("already there"))); }
                                Err(e) => { errors += 1; job.log(format!("✖ {name}: {e:#}")); }
                            }
                        }
                        Ok(tr!("{d} created, {s} skipped, {e} errors. If Explorer still shows the old icons, clear the cache.", d = done, s = skipped, e = errors))
                    });
                }
            });
        });
        self.job.ui(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media() -> Option<(crate::core::ffmpeg::Ff, std::path::PathBuf)> {
        let dir = std::path::PathBuf::from(std::env::var("MT_MEDIA").ok()?);
        Some((crate::core::deps::Deps::detect(None).ff()?, dir))
    }

    #[test]
    fn thumbs_real() {
        let Some((ff, d)) = media() else { return };
        let v = d.join("thumb_test.mp4");
        std::fs::copy(d.join("clip.mp4"), &v).unwrap();
        let job = Job::new(&egui::Context::default());
        assert!(!has_cover(&ff, &v));
        embed(&ff, &job, &v, 1.0, false).unwrap();
        assert!(has_cover(&ff, &v));
        let i = ff.probe(&v).unwrap();
        assert_eq!((i.width, i.audio_streams), (640, 1));
        grab_jpg(
            &ff,
            &d.join("vert_noaudio.mp4"),
            99.0,
            &d.join("vert_noaudio.jpg"),
        )
        .unwrap();
        assert!(d.join("vert_noaudio.jpg").exists());
    }
}
