//! Imposta le date di creazione / modifica / accesso dei file (porting di imposta_data_file.py),
//! ora anche su piu' file insieme e con la data letta dai metadati dei video.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, TimeZone, Timelike};

use crate::core::job::Job;
use crate::theme;
use crate::widgets::FileList;

use super::{Category, Env, Need, Tool};

#[cfg(windows)]
fn set_times(
    path: &Path,
    created: Option<i64>,
    accessed: Option<i64>,
    modified: Option<i64>,
) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        CloseHandle, FILETIME, GetLastError, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING, SetFileTime,
    };
    // secondi Unix -> FILETIME (intervalli di 100 ns dal 1601-01-01)
    let ft = |secs: i64| {
        let v = (secs as i128 * 10_000_000 + 116_444_736_000_000_000) as u64;
        FILETIME {
            dwLowDateTime: v as u32,
            dwHighDateTime: (v >> 32) as u32,
        }
    };
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let (c, a, m) = (created.map(ft), accessed.map(ft), modified.map(ft));
    let ptr = |o: &Option<FILETIME>| {
        o.as_ref()
            .map(|f| f as *const FILETIME)
            .unwrap_or(std::ptr::null())
    };
    // SAFETY: chiamate Win32 con puntatori validi per la durata della chiamata; l'handle viene sempre chiuso.
    unsafe {
        let h = CreateFileW(
            wide.as_ptr(),
            FILE_WRITE_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(anyhow!(
                "impossibile aprire il file (codice {})",
                GetLastError()
            ));
        }
        let ok = SetFileTime(h, ptr(&c), ptr(&a), ptr(&m));
        let err = GetLastError();
        CloseHandle(h);
        if ok == 0 {
            return Err(anyhow!("SetFileTime fallito (codice {err})"));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn set_times(
    path: &Path,
    _created: Option<i64>,
    accessed: Option<i64>,
    modified: Option<i64>,
) -> Result<()> {
    let meta = std::fs::metadata(path)?;
    let a = accessed
        .map(|s| filetime::FileTime::from_unix_time(s, 0))
        .unwrap_or_else(|| filetime::FileTime::from_last_access_time(&meta));
    let m = modified
        .map(|s| filetime::FileTime::from_unix_time(s, 0))
        .unwrap_or_else(|| filetime::FileTime::from_last_modification_time(&meta));
    filetime::set_file_times(path, a, m)?;
    Ok(())
}

/// Data di ripresa dai metadati (creation_time di MP4/MOV), in secondi Unix.
fn media_date(ff: &crate::core::ffmpeg::Ff, path: &Path) -> Option<i64> {
    let args: Vec<String> = [
        "-v",
        "error",
        "-show_entries",
        "format_tags=creation_time:stream_tags=creation_time",
        "-of",
        "json",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain([path.to_string_lossy().into_owned()])
    .collect();
    let (_, out, _) = crate::core::proc::run_capture(&ff.ffprobe, &args).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out).ok()?;
    let ct = v["format"]["tags"]["creation_time"].as_str().or_else(|| {
        v["streams"]
            .as_array()?
            .iter()
            .find_map(|s| s["tags"]["creation_time"].as_str())
    })?;
    let dt = chrono::DateTime::parse_from_rfc3339(ct).ok()?;
    let ts = dt.timestamp();
    (ts > 86400 * 365).then_some(ts) // scarta 1970/1904 (metadati vuoti)
}

#[derive(Clone, Copy, PartialEq)]
enum Src {
    Fixed,
    Media,
}

pub struct FileDates {
    list: FileList,
    d: [u32; 6], // giorno, mese, anno, ora, minuti, secondi
    created: bool,
    modified: bool,
    accessed: bool,
    src: Src,
    step: u32,
    job: Job,
}

impl FileDates {
    pub fn new(ctx: &egui::Context) -> Self {
        let n = Local::now();
        FileDates {
            list: FileList::new(&[], "file"),
            d: [n.day(), n.month(), n.year() as u32, n.hour(), n.minute(), 0],
            created: true,
            modified: true,
            accessed: true,
            src: Src::Fixed,
            step: 0,
            job: Job::new(ctx),
        }
    }

    fn fixed_ts(&self) -> Result<i64> {
        let d = &self.d;
        let nd = NaiveDate::from_ymd_opt(d[2] as i32, d[1], d[0])
            .ok_or_else(|| anyhow!("Data non valida"))?;
        let ndt: NaiveDateTime = nd
            .and_hms_opt(d[3], d[4], d[5])
            .ok_or_else(|| anyhow!("Ora non valida"))?;
        Local
            .from_local_datetime(&ndt)
            .earliest()
            .map(|t| t.timestamp())
            .ok_or_else(|| anyhow!("Ora inesistente (cambio ora legale)"))
    }

    fn load_from(&mut self, p: &Path) {
        if let Ok(m) = std::fs::metadata(p).and_then(|m| m.modified()) {
            let t: chrono::DateTime<Local> = m.into();
            self.d = [
                t.day(),
                t.month(),
                t.year() as u32,
                t.hour(),
                t.minute(),
                t.second(),
            ];
        }
    }
}

impl Tool for FileDates {
    fn id(&self) -> &'static str {
        "file_dates"
    }
    fn name(&self) -> &'static str {
        "Imposta data file"
    }
    fn icon(&self) -> &'static str {
        "📅"
    }
    fn category(&self) -> Category {
        Category::File
    }
    fn description(&self) -> &'static str {
        "Cambia data di creazione, modifica e ultimo accesso visibili in Windows, su uno o più file: data scelta a mano o data di ripresa letta dai metadati dei video."
    }
    fn needs(&self) -> &'static [Need] {
        &[]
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
        self.list.list(ui, 140.0, |ui, _, p| {
            if let Ok(m) = std::fs::metadata(p).and_then(|m| m.modified()) {
                let t: chrono::DateTime<Local> = m.into();
                ui.label(
                    egui::RichText::new(format!("modificato {}", t.format("%d/%m/%Y %H:%M:%S")))
                        .color(theme::SUBTEXT),
                );
            }
        });
        theme::section(ui, "Nuova data");
        ui.add_enabled_ui(!running, |ui| {
            ui.radio_value(&mut self.src, Src::Fixed, "Data scelta qui sotto");
            ui.add_enabled_ui(self.src == Src::Fixed, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    let lim = [(1, 31), (1, 12), (1970, 2099), (0, 23), (0, 59), (0, 59)];
                    for (i, sep) in ["/", "/", "   ore ", ":", ":", ""].iter().enumerate() {
                        ui.add(egui::DragValue::new(&mut self.d[i]).range(lim[i].0..=lim[i].1).custom_formatter(move |v, _| {
                            if i == 2 { format!("{v:.0}") } else { format!("{v:02.0}") }
                        }));
                        if !sep.is_empty() {
                            ui.label(*sep);
                        }
                    }
                    if ui.button("Adesso").clicked() {
                        let n = Local::now();
                        self.d = [n.day(), n.month(), n.year() as u32, n.hour(), n.minute(), n.second()];
                    }
                    if let Some(p) = self.list.current().cloned() {
                        if ui.button("Copia dal file selezionato").clicked() {
                            self.load_from(&p);
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.label("Aggiungi");
                    ui.add(egui::DragValue::new(&mut self.step).range(0..=86400).suffix(" s"));
                    theme::hint(ui, "tra un file e il successivo (mantiene l'ordine della lista quando si ordina per data)");
                });
            });
            ui.radio_value(&mut self.src, Src::Media, "Data di ripresa dai metadati di ciascun video (MP4, MOV…)");
            ui.horizontal(|ui| {
                ui.label("Cambia:");
                ui.checkbox(&mut self.created, "creazione");
                ui.checkbox(&mut self.modified, "ultima modifica");
                ui.checkbox(&mut self.accessed, "ultimo accesso");
            });
        });
        let fixed = self.fixed_ts();
        if let (Src::Fixed, Err(e)) = (self.src, &fixed) {
            ui.colored_label(theme::ERROR, e.to_string());
        }
        ui.add_space(8.0);
        let can = !running
            && !self.list.files.is_empty()
            && (self.created || self.modified || self.accessed)
            && (self.src == Src::Media && env.deps.ff().is_some()
                || self.src == Src::Fixed && fixed.is_ok());
        if theme::primary(ui, "✔  Applica", can) {
            let (files, src, step, ff) = (
                self.list.files.clone(),
                self.src,
                self.step as i64,
                env.deps.ff(),
            );
            let (c, m, a) = (self.created, self.modified, self.accessed);
            let base = fixed.unwrap_or(0);
            self.job.start("Aggiorno le date…", move |job| {
                let (mut ok, mut err) = (0, 0);
                for (i, f) in files.iter().enumerate() {
                    let ts = match src {
                        Src::Fixed => Some(base + step * i as i64),
                        Src::Media => ff.as_ref().and_then(|ff| media_date(ff, f)),
                    };
                    let name = f
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    let Some(ts) = ts else {
                        job.log(format!("— {name}: nessuna data nei metadati"));
                        err += 1;
                        continue;
                    };
                    match set_times(f, c.then_some(ts), a.then_some(ts), m.then_some(ts)) {
                        Ok(()) => {
                            ok += 1;
                            let t = Local
                                .timestamp_opt(ts, 0)
                                .single()
                                .map(|t| t.format("%d/%m/%Y %H:%M:%S").to_string())
                                .unwrap_or_default();
                            job.log(format!("✔ {name} → {t}"));
                        }
                        Err(e) => {
                            err += 1;
                            job.log(format!("✖ {name}: {e:#}"));
                        }
                    }
                    job.progress((i + 1) as f32 / files.len() as f32);
                }
                if !cfg!(windows) && c {
                    job.log("Nota: la data di creazione si può cambiare solo su Windows.");
                }
                Ok(format!("{ok} file aggiornati, {err} non modificati"))
            });
        }
        self.job.ui(ui);
    }
}
