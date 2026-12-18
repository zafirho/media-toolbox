//! Sets the created / modified / accessed dates of files, one or many at once,
//! with a chosen date or the recording date read from the video metadata.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, TimeZone, Timelike};

use crate::core::job::Job;
use crate::theme;
use crate::tr;
use crate::widgets::{self, FileList};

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
            return Err(anyhow!("cannot open the file (code {})", GetLastError()));
        }
        let ok = SetFileTime(h, ptr(&c), ptr(&a), ptr(&m));
        let err = GetLastError();
        CloseHandle(h);
        if ok == 0 {
            return Err(anyhow!("SetFileTime failed (code {err})"));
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

fn date_of(p: &Path) -> Option<[u32; 6]> {
    let m = std::fs::metadata(p).and_then(|m| m.modified()).ok()?;
    let t: chrono::DateTime<Local> = m.into();
    Some([
        t.day(),
        t.month(),
        t.year() as u32,
        t.hour(),
        t.minute(),
        t.second(),
    ])
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Dates,
    Meta,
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
    tab: Tab,
    meta: super::metadata::MetaEditor,
}

impl FileDates {
    pub fn new(ctx: &egui::Context) -> Self {
        let n = Local::now();
        FileDates {
            list: FileList::new(&[], "Files"),
            d: [n.day(), n.month(), n.year() as u32, n.hour(), n.minute(), 0],
            created: true,
            modified: true,
            accessed: true,
            src: Src::Fixed,
            step: 0,
            job: Job::new(ctx),
            tab: if std::env::var("MT_TAB").as_deref() == Ok("meta") { Tab::Meta } else { Tab::Dates },
            meta: super::metadata::MetaEditor::new(ctx),
        }
    }

    fn fixed_ts(&self) -> Result<i64> {
        let d = &self.d;
        let nd = NaiveDate::from_ymd_opt(d[2] as i32, d[1], d[0])
            .ok_or_else(|| anyhow!(tr!("Invalid date")))?;
        let ndt: NaiveDateTime = nd
            .and_hms_opt(d[3], d[4], d[5])
            .ok_or_else(|| anyhow!(tr!("Invalid time")))?;
        Local
            .from_local_datetime(&ndt)
            .earliest()
            .map(|t| t.timestamp())
            .ok_or_else(|| anyhow!(tr!("This time does not exist (daylight saving change)")))
    }

    #[allow(dead_code)]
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
        tr!("File dates & metadata")
    }
    fn icon(&self) -> &'static str {
        "📅"
    }
    fn category(&self) -> Category {
        Category::File
    }
    fn description(&self) -> &'static str {
        tr!(
            "Changes the created, modified and last-accessed dates shown by Windows, on one or many files (a date you choose, or the recording date read from the video), and edits every metadata field of photos, videos and other files."
        )
    }
    fn needs(&self) -> &'static [Need] {
        &[]
    }
    fn busy(&self) -> bool {
        self.job.is_running() || self.meta.busy()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        self.list.add(paths);
    }

    fn ui(&mut self, ui: &mut egui::Ui, env: &Env) {
        ui.horizontal(|ui| {
            for (t, n) in [
                (Tab::Dates, format!("📅 {}", tr!("Windows dates"))),
                (Tab::Meta, format!("🏷 {}", tr!("Metadata (advanced)"))),
            ] {
                let sel = self.tab == t;
                let txt = egui::RichText::new(n).size(16.0);
                let txt = if sel { txt.color(egui::Color32::WHITE).strong() } else { txt };
                if ui
                    .add(egui::Button::selectable(sel, txt).min_size(egui::vec2(160.0, 34.0)))
                    .clicked()
                {
                    self.tab = t;
                }
            }
        });
        ui.add_space(8.0);
        if self.tab == Tab::Meta {
            let busy = self.meta.busy();
            theme::group(ui, tr!("Files"), |ui| {
                self.list.toolbar(ui, !busy);
                self.list.list(ui, widgets::list_height(ui, 0.12, 90.0), |_, _, _| {});
            });
            ui.add_space(8.0);
            let cur = self.list.current().cloned();
            theme::group(ui, tr!("Metadata of the selected file"), |ui| {
                self.meta.ui(ui, env.deps.exiftool.as_deref(), cur.as_deref(), &self.list.files);
            });
            return;
        }
        let running = self.job.is_running();
        let cur = self.list.current().cloned();
        let fixed_err = self.fixed_ts().err().map(|e| e.to_string());
        widgets::two_columns(
            ui,
            |ui| {
                theme::group(ui, tr!("Files"), |ui| {
                    self.list.toolbar(ui, !running);
                    self.list
                        .list(ui, widgets::list_height(ui, 0.4, 200.0), |ui, _, p| {
                            if let Ok(m) = std::fs::metadata(p).and_then(|m| m.modified()) {
                                let t: chrono::DateTime<Local> = m.into();
                                ui.label(
                                    egui::RichText::new(t.format("%d/%m/%Y %H:%M:%S").to_string())
                                        .color(theme::subtext()),
                                )
                                .on_hover_text(tr!("Current modification date"));
                            }
                        });
                });
            },
            |ui| {
                theme::group(ui, tr!("New date"), |ui| {
                    ui.add_enabled_ui(!running, |ui| {
                        ui.radio_value(&mut self.src, Src::Fixed, tr!("A date I choose"));
                        ui.add_enabled_ui(self.src == Src::Fixed, |ui| {
                            ui.indent("fixed", |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let lim =
                                        [(1, 31), (1, 12), (1970, 2099), (0, 23), (0, 59), (0, 59)];
                                    for (i, sep) in
                                        ["/", "/", "   ", ":", ":", ""].iter().enumerate()
                                    {
                                        ui.add(
                                            egui::DragValue::new(&mut self.d[i])
                                                .range(lim[i].0..=lim[i].1)
                                                .custom_formatter(move |v, _| {
                                                    if i == 2 {
                                                        format!("{v:.0}")
                                                    } else {
                                                        format!("{v:02.0}")
                                                    }
                                                }),
                                        );
                                        if !sep.is_empty() {
                                            ui.label(*sep);
                                        }
                                    }
                                });
                                theme::hint(
                                    ui,
                                    tr!("day / month / year   hours : minutes : seconds"),
                                );
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button(tr!("Now")).clicked() {
                                        let n = Local::now();
                                        self.d = [
                                            n.day(),
                                            n.month(),
                                            n.year() as u32,
                                            n.hour(),
                                            n.minute(),
                                            n.second(),
                                        ];
                                    }
                                    if ui
                                        .add_enabled(
                                            cur.is_some(),
                                            egui::Button::new(tr!("Copy from the selected file")),
                                        )
                                        .clicked()
                                    {
                                        if let Some(d) = cur.as_deref().and_then(date_of) {
                                            self.d = d;
                                        }
                                    }
                                });
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(tr!("Add"));
                                    ui.add(
                                        egui::DragValue::new(&mut self.step)
                                            .range(0..=86400)
                                            .suffix(" s"),
                                    );
                                    ui.label(tr!("between one file and the next"));
                                })
                                .response
                                .on_hover_text(tr!(
                                    "Keeps the order of the list when sorting by date"
                                ));
                            });
                        });
                        ui.add_space(6.0);
                        ui.radio_value(
                            &mut self.src,
                            Src::Media,
                            tr!("The recording date stored in each video (MP4, MOV…)"),
                        );
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr!("Change:"));
                            ui.checkbox(&mut self.created, tr!("created"));
                            ui.checkbox(&mut self.modified, tr!("modified"));
                            ui.checkbox(&mut self.accessed, tr!("last accessed"));
                        });
                    });
                    if let (Src::Fixed, Some(e)) = (self.src, &fixed_err) {
                        ui.colored_label(theme::error(), e);
                    }
                });
            },
        );
    }

    fn footer(&mut self, ui: &mut egui::Ui, env: &Env) {
        if self.tab == Tab::Meta {
            let cur = self.list.current().cloned();
            self.meta.footer(ui, env.deps.exiftool.as_deref(), cur.as_deref(), &self.list.files);
            return;
        }
        let running = self.job.is_running();
        let fixed = self.fixed_ts();
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let reason = if self.list.files.is_empty() {
                    tr!("Add at least one file")
                } else if !(self.created || self.modified || self.accessed) {
                    tr!("Tick at least one date to change")
                } else if self.src == Src::Media && env.deps.ff().is_none() {
                    tr!("ffmpeg is missing")
                } else if self.src == Src::Fixed && fixed.is_err() {
                    tr!("The date is not valid")
                } else {
                    ""
                };
                if theme::primary(
                    ui,
                    &format!("✔  {}", tr!("Apply")),
                    !running && reason.is_empty(),
                    reason,
                ) {
                    let (files, src, step, ff) = (
                        self.list.files.clone(),
                        self.src,
                        self.step as i64,
                        env.deps.ff(),
                    );
                    let (c, m, a) = (self.created, self.modified, self.accessed);
                    let base = fixed.unwrap_or(0);
                    self.job.start(tr!("Updating the dates…"), move |job| {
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
                                job.log(format!("— {name}: {}", tr!("no date in the metadata")));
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
                                    // the dates shown in the lists must be read again
                                    crate::core::fileinfo::forget(f);
                                }
                                Err(e) => {
                                    err += 1;
                                    job.log(format!("✖ {name}: {e:#}"));
                                }
                            }
                            job.progress((i + 1) as f32 / files.len() as f32);
                        }
                        if !cfg!(windows) && c {
                            job.log("Note: the creation date can be changed only on Windows.");
                        }
                        Ok(tr!(
                            "{ok} files updated, {err} unchanged",
                            ok = ok,
                            err = err
                        ))
                    });
                }
            });
        });
        self.job.ui(ui);
    }
}
