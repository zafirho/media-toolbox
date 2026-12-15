//! Anteprime in Esplora risorse: unisce thumbnail_fix.py e thumbnail_windows.py.
//!
//! Nota: il vecchio metodo con desktop.ini cambiava solo l'icona della CARTELLA, e i .thumb.bmp
//! non venivano mai letti da Windows. Qui invece:
//!  - per MP4/M4V/MOV la copertina viene incorporata nel file (Esplora la mostra come miniatura);
//!  - per gli altri formati si crea un JPG accanto al video;
//!  - si puo' svuotare la cache delle miniature di Windows.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::core::ffmpeg::{Ff, VIDEO_EXTS, has_ext, p, s};
use crate::core::job::Job;
use crate::theme;
use crate::widgets::FileList;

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
            list: FileList::new(VIDEO_EXTS, "video"),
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
                "estrazione fotogramma fallita: {}",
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
            "{}.originale.{ext}",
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
        return "Cartella della cache non trovata.".into();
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
    format!("Cache: {ok} file eliminati, {busy} in uso (si svuotano riavviando Esplora risorse).")
}

impl Tool for Thumbnails {
    fn id(&self) -> &'static str {
        "thumbnails"
    }
    fn name(&self) -> &'static str {
        "Miniature in Esplora"
    }
    fn icon(&self) -> &'static str {
        "🖼"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        "Fa comparire le anteprime dei video in Esplora risorse: incorpora la copertina negli MP4 (senza ricodificare) o crea un JPG accanto ai video; svuota la cache delle miniature."
    }
    fn busy(&self) -> bool {
        self.job.is_running()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        self.list.add(paths);
    }

    fn ui(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        self.list.toolbar(ui, !running);
        theme::hint(
            ui,
            "Tieni premuto Maiusc mentre scegli una cartella per includere anche le sottocartelle.",
        );
        self.list.list(ui, 150.0, |ui, _, p| {
            if has_ext(p, EMBED_EXTS) {
                ui.colored_label(theme::SUCCESS, "copertina");
            } else {
                ui.label(egui::RichText::new("solo JPG").color(theme::SUBTEXT));
            }
        });
        theme::section(ui, "Metodo");
        ui.add_enabled_ui(!running, |ui| {
            ui.radio_value(&mut self.mode, Mode::Embed, "Incorpora la copertina nei file MP4/M4V/MOV (consigliato); per gli altri formati crea un JPG");
            ui.radio_value(&mut self.mode, Mode::Jpg, "Crea solo un JPG accanto a ogni video (non modifica i video)");
            ui.horizontal(|ui| {
                ui.label("Fotogramma:");
                ui.radio_value(&mut self.at_percent, true, "al");
                ui.add_enabled(self.at_percent, egui::DragValue::new(&mut self.percent).range(0.0..=95.0).suffix(" %"));
                ui.label("della durata, oppure");
                ui.radio_value(&mut self.at_percent, false, "al secondo");
                ui.add_enabled(!self.at_percent, egui::DragValue::new(&mut self.seconds).range(0.0..=36000.0));
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.skip_existing, "Salta i video che hanno già una copertina / un JPG");
                if self.mode == Mode::Embed {
                    ui.checkbox(&mut self.backup, "Conserva una copia dell'originale (.originale.mp4)");
                }
            });
        });
        theme::hint(
            ui,
            "Per AVI/DivX/MKV le miniature native richiedono un'estensione di Esplora come Icaros (gratuita): i file non possono contenere una copertina leggibile da Windows.",
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let can = !running && !self.list.files.is_empty() && env.deps.ff().is_some();
            if theme::primary(ui, "🖼  Crea miniature", can) {
                let (ff, files) = (env.deps.ff().unwrap(), self.list.files.clone());
                let (mode, at_pct, pct, secs, skip, backup) = (self.mode, self.at_percent, self.percent, self.seconds, self.skip_existing, self.backup);
                self.job.start("Miniature…", move |job| {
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
                            Ok(false) => { skipped += 1; job.log(format!("— {name} (già presente)")); }
                            Err(e) => { errors += 1; job.log(format!("✖ {name}: {e:#}")); }
                        }
                    }
                    Ok(format!("{done} create, {skipped} saltate, {errors} errori. Se Esplora mostra ancora le vecchie icone, svuota la cache."))
                });
            }
            if ui.button("🧹 Svuota cache miniature").clicked() {
                self.cache_msg = clear_cache();
            }
            if cfg!(windows) && ui.button("⟳ Riavvia Esplora risorse").on_hover_text("Chiude e riapre explorer.exe (le finestre di Esplora aperte si chiudono)").clicked() {
                let _ = crate::core::proc::command("cmd").args(["/C", "taskkill /f /im explorer.exe & start explorer.exe"]).spawn();
            }
        });
        if !self.cache_msg.is_empty() {
            theme::hint(ui, &self.cache_msg);
        }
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
