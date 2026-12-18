//! Advanced metadata editor (EXIF, XMP, IPTC, QuickTime…) based on ExifTool.
//! Used as the second tab of "Set file dates".
//!
//! Every call goes through a UTF-8 argument file (`-@ file`) with
//! `-charset filename=utf8`, so names with accents or other alphabets work
//! on Windows too.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};

use super::meta_template::{Form, form_ui, kind_of};
use crate::core::job::Job;
use crate::core::proc;
use crate::theme;
use crate::tr;

pub const WINGET_CMD: &str =
    "winget install -e --id OliverBetz.ExifTool --accept-source-agreements --accept-package-agreements";

/// Separator for list values (keywords, subjects…), used for reading and writing.
const SEP: &str = "; ";

#[derive(Clone, Debug)]
pub struct Row {
    pub group: String,
    pub name: String,
    pub orig: String,
    pub value: String,
    pub delete: bool,
    pub readonly: bool,
    pub added: bool,
}

impl Row {
    fn changed(&self) -> bool {
        self.added || self.delete || self.value != self.orig
    }
    fn tag(&self) -> String {
        if self.group.is_empty() {
            self.name.clone()
        } else {
            format!("{}:{}", self.group, self.name)
        }
    }
}

/// Groups that only describe the file or are computed by ExifTool.
fn is_readonly(group: &str, name: &str, value: &str) -> bool {
    if value.starts_with("(Binary data") {
        return true;
    }
    match group {
        "ExifTool" | "File" | "Composite" => true,
        "System" => !matches!(name, "FileModifyDate" | "FileCreateDate"),
        _ => false,
    }
}

fn json_to_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        serde_json::Value::Array(a) => a.iter().map(json_to_string).collect::<Vec<_>>().join(SEP),
        other => other.to_string(),
    }
}

/// Parses `exiftool -j -G1` output into rows (sorted by group, then name).
pub fn parse_json(text: &str) -> Result<Vec<Row>> {
    let v: serde_json::Value = serde_json::from_str(text)?;
    let obj = v
        .as_array()
        .and_then(|a| a.first())
        .and_then(|o| o.as_object())
        .ok_or_else(|| anyhow!("unexpected ExifTool output"))?;
    let mut rows: Vec<Row> = obj
        .iter()
        .filter(|(k, _)| k.as_str() != "SourceFile")
        .map(|(k, v)| {
            let (group, name) = match k.split_once(':') {
                Some((g, n)) => (g.to_string(), n.to_string()),
                None => (String::new(), k.clone()),
            };
            let value = json_to_string(v);
            Row {
                readonly: is_readonly(&group, &name, &value),
                group,
                name,
                orig: value.clone(),
                value,
                delete: false,
                added: false,
            }
        })
        .collect();
    let rank = |g: &str| match g {
        "System" | "File" | "ExifTool" => 2,
        "Composite" => 3,
        _ => 1,
    };
    rows.sort_by(|a, b| {
        (rank(&a.group), a.group.to_lowercase(), a.name.to_lowercase())
            .cmp(&(rank(&b.group), b.group.to_lowercase(), b.name.to_lowercase()))
    });
    Ok(rows)
}

/// ExifTool arguments for the changed rows.
pub fn change_args(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .filter(|r| r.changed() && !r.readonly)
        .map(|r| {
            if r.delete {
                format!("-{}=", r.tag())
            } else {
                // one argument per line in the args file: no new lines in values
                format!("-{}={}", r.tag(), r.value.replace(['\r', '\n'], " "))
            }
        })
        .collect()
}

/// Runs ExifTool with `args` followed by `files`, through a UTF-8 args file.
pub fn run(exe: &Path, args: &[String], files: &[PathBuf]) -> Result<(bool, String, String)> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let tmp = std::env::temp_dir().join(format!(
        "mediatoolbox_exif_{}_{}.args",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let mut text = String::from("-charset\nfilename=utf8\n-charset\nUTF8\n-sep\n");
    text.push_str(SEP);
    // QuickTimeUTC: video dates are shown and written in local time
    text.push_str("\n-api\nlargefilesupport=1\n-api\nQuickTimeUTC=1\n");
    for a in args {
        text.push_str(a);
        text.push('\n');
    }
    for f in files {
        text.push_str(&f.to_string_lossy());
        text.push('\n');
    }
    std::fs::write(&tmp, text)?;
    let r = proc::run_capture(exe, &["-@".to_string(), tmp.to_string_lossy().into_owned()]);
    let _ = std::fs::remove_file(&tmp);
    let (ok, out, err) = r?;
    Ok((ok, String::from_utf8_lossy(&out).into_owned(), err))
}

/// File types ExifTool can write (upper-case extensions), asked once.
pub fn writable(exe: &Path, file: &Path) -> bool {
    static W: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let list = W.get_or_init(|| {
        proc::run_capture(exe, &["-listwf".to_string()])
            .map(|(_, out, _)| {
                String::from_utf8_lossy(&out)
                    .split_whitespace()
                    .filter(|w| w.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    });
    let ext = file.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
    list.is_empty() || list.contains(&ext)
}

pub fn read(exe: &Path, file: &Path) -> Result<Vec<Row>> {
    let args: Vec<String> = ["-j", "-a", "-G1", "-s", "-c", "%+.6f"].iter().map(|s| s.to_string()).collect();
    let (ok, out, err) = run(exe, &args, &[file.to_path_buf()])?;
    if !ok && out.trim().is_empty() {
        bail!("{}", err.trim());
    }
    parse_json(&out)
}

/// Writes `args` into every file; returns a summary or the ExifTool error.
pub fn write(exe: &Path, args: &[String], files: &[PathBuf]) -> Result<String> {
    let mut all = vec!["-overwrite_original".to_string(), "-P".to_string(), "-m".to_string()];
    all.extend_from_slice(args);
    let (ok, out, err) = run(exe, &all, files)?;
    let msg = format!("{}\n{}", out.trim(), err.trim()).trim().to_string();
    if !ok {
        bail!("{msg}");
    }
    Ok(msg)
}

#[derive(Clone, Copy, PartialEq)]
enum Pending {
    None,
    Location,
    All,
}

type Loaded = (PathBuf, std::result::Result<Vec<Row>, String>);

pub struct MetaEditor {
    rows: Vec<Row>,
    loaded_for: Option<PathBuf>,
    slot: Arc<Mutex<Option<Loaded>>>,
    loading: Option<PathBuf>,
    error: Option<String>,
    filter: String,
    group: String,
    show_readonly: bool,
    new_tag: String,
    new_val: String,
    all_files: bool,
    confirm: Pending,
    pub job: Job,
    reload_after_job: bool,
    form: Option<Form>,
    can_write: bool,
    simple: bool,
    /// ExifTool found after the program started (installed from here)
    found: Option<PathBuf>,
    poll_until: Option<std::time::Instant>,
    last_poll: std::time::Instant,
}

impl MetaEditor {
    pub fn new(ctx: &egui::Context) -> Self {
        MetaEditor {
            rows: Vec::new(),
            loaded_for: None,
            slot: Arc::new(Mutex::new(None)),
            loading: None,
            error: None,
            filter: String::new(),
            group: String::new(),
            show_readonly: false,
            new_tag: String::new(),
            new_val: String::new(),
            all_files: false,
            confirm: Pending::None,
            job: Job::new(ctx),
            reload_after_job: false,
            form: None,
            can_write: true,
            simple: true,
            found: None,
            poll_until: None,
            last_poll: std::time::Instant::now(),
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_running()
    }

    fn n_changes(&self) -> usize {
        self.rows.iter().filter(|r| r.changed() && !r.readonly).count() + self.form.as_ref().map_or(0, Form::n_changes)
    }

    /// ExifTool path: the one found at start-up, or one installed meanwhile.
    fn exe(&mut self, exe: Option<&Path>) -> Option<PathBuf> {
        if let Some(e) = exe {
            return Some(e.to_path_buf());
        }
        if self.found.is_none() {
            // after "Install", look again every 3 s for 15 minutes
            if let Some(until) = self.poll_until {
                if std::time::Instant::now() > until {
                    self.poll_until = None;
                } else if self.last_poll.elapsed().as_secs_f32() > 3.0 {
                    self.last_poll = std::time::Instant::now();
                    self.found = crate::core::deps::find_tool("exiftool");
                }
            }
        }
        self.found.clone()
    }

    fn load(&mut self, ctx: &egui::Context, exe: &Path, file: &Path) {
        self.loading = Some(file.to_path_buf());
        self.error = None;
        let (exe, file, slot, ctx) = (exe.to_path_buf(), file.to_path_buf(), self.slot.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = read(&exe, &file).map_err(|e| format!("{e:#}"));
            *slot.lock().unwrap() = Some((file, r));
            ctx.request_repaint();
        });
    }

    /// Keeps the table in sync with the selected file.
    fn sync(&mut self, ctx: &egui::Context, exe: Option<&Path>, cur: Option<&Path>) {
        if let Some((f, r)) = self.slot.lock().unwrap().take() {
            if self.loading.as_deref() == Some(f.as_path()) {
                self.loading = None;
                match r {
                    Ok(rows) => {
                        self.form = Some(Form::new(kind_of(&f), &rows));
                        self.rows = rows;
                        self.error = None;
                    }
                    Err(e) => {
                        self.rows.clear();
                        self.form = None;
                        self.error = Some(e);
                    }
                }
                self.loaded_for = Some(f);
            }
        }
        if self.reload_after_job && !self.job.is_running() {
            self.reload_after_job = false;
            self.loaded_for = None;
        }
        let (Some(exe), Some(cur)) = (exe, cur) else {
            if cur.is_none() {
                self.rows.clear();
                self.form = None;
                self.loaded_for = None;
            }
            return;
        };
        if self.loaded_for.as_deref() != Some(cur) && self.loading.as_deref() != Some(cur) {
            self.can_write = writable(exe, cur);
            self.load(ctx, exe, cur);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, exe: Option<&Path>, cur: Option<&Path>, files: &[PathBuf]) {
        let exe_buf = self.exe(exe);
        let exe = exe_buf.as_deref();
        self.sync(ui.ctx(), exe, cur);
        if self.poll_until.is_some() && exe.is_none() {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(3));
        }
        if exe.is_none() {
            theme::notice(
                ui,
                theme::warning(),
                tr!("The advanced editor uses ExifTool (free), which reads and writes every kind of metadata: EXIF, XMP, IPTC, GPS, QuickTime/MP4, Matroska, PDF, audio tags…"),
            );
            ui.horizontal_wrapped(|ui| {
                if theme::accent_button(ui, &format!("⬇ {}", tr!("Install ExifTool (winget)")))
                    .on_hover_text(tr!("Opens a console window and runs: winget install OliverBetz.ExifTool"))
                    .clicked()
                {
                    let _ = proc::open_in_console(WINGET_CMD);
                    self.poll_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(900));
                }
                if ui.button(format!("🔄 {}", tr!("Check again"))).clicked() {
                    self.found = crate::core::deps::find_tool("exiftool");
                }
                ui.hyperlink_to(tr!("or download it manually"), "https://exiftool.org");
            });
            if self.poll_until.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!("Waiting for the installation to finish… the editor opens by itself."));
                });
            }
            return;
        }
        let Some(cur) = cur else {
            crate::widgets::empty_hint(ui, 120.0, tr!("Select a file in the list to see all its metadata."));
            return;
        };
        let name = cur.file_name().unwrap_or_default().to_string_lossy().into_owned();
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(&name).strong());
            if self.loading.is_some() {
                ui.spinner();
                ui.label(tr!("Reading the metadata…"));
            } else {
                theme::hint(ui, &tr!("{n} fields", n = self.rows.len()));
            }
        });
        if let Some(e) = &self.error {
            theme::notice(ui, theme::error(), e);
        }
        if !self.can_write {
            theme::notice(ui, theme::warning(), tr!("ExifTool can read this file type but cannot write it: the metadata are shown only."));
        }
        let enabled = !self.job.is_running() && self.can_write;
        ui.horizontal(|ui| {
            for (v, label) in [(true, tr!("Common fields")), (false, tr!("All fields (expert)"))] {
                if ui.add(egui::Button::selectable(self.simple == v, label).min_size(egui::vec2(150.0, 30.0))).clicked() {
                    self.simple = v;
                }
            }
        });
        ui.add_space(6.0);
        if self.simple {
            if let Some(form) = &mut self.form {
                theme::hint(ui, tr!("The usual fields of photos and videos from phones and cameras, ready to fill in. Empty = not present in the file; emptying a field deletes it."));
                ui.add_space(4.0);
                form_ui(ui, form, &name, enabled);
            }
        } else {

        // filters
        let mut groups: Vec<String> = Vec::new();
        for r in &self.rows {
            if (self.show_readonly || !r.readonly) && !groups.contains(&r.group) {
                groups.push(r.group.clone());
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("🔍");
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text(tr!("Search name or value"))
                    .desired_width(240.0),
            );
            ui.label(tr!("Group"));
            let all = tr!("All");
            egui::ComboBox::from_id_salt("meta_group")
                .selected_text(if self.group.is_empty() { all } else { self.group.as_str() })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.group, String::new(), all);
                    for g in &groups {
                        ui.selectable_value(&mut self.group, g.clone(), g.as_str());
                    }
                });
            ui.checkbox(&mut self.show_readonly, tr!("Show read-only information"));
        });

        let f = self.filter.to_lowercase();
        let idx: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                (self.show_readonly || !r.readonly || r.changed())
                    && (self.group.is_empty() || r.group == self.group)
                    && (f.is_empty()
                        || r.name.to_lowercase().contains(&f)
                        || r.value.to_lowercase().contains(&f)
                        || r.group.to_lowercase().contains(&f))
            })
            .map(|(i, _)| i)
            .collect();

        // table
        let row_h = ui.spacing().interact_size.y + 4.0;
        let h = crate::widgets::list_height(ui, 0.6, 300.0);
        let accent = theme::accent();
        theme::card(ui, |ui| {
            let w = ui.available_width();
            let gap = ui.spacing().item_spacing.x;
            let gw = (w * 0.16).clamp(90.0, 170.0);
            let nw = (w * 0.24).clamp(130.0, 260.0);
            let bw = 36.0;
            // value column: what is left, minus the scroll bar
            let vw = (w - gw - nw - bw - 3.0 * gap - 18.0).max(120.0);
            let rh = row_h - 4.0;
            let cell = |ui: &mut egui::Ui, width: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, rh),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_size(egui::vec2(width, rh));
                        ui.set_max_width(width);
                        add(ui);
                    },
                );
            };
            ui.horizontal(|ui| {
                for (t, cw) in [(tr!("Group"), gw), (tr!("Field"), nw), (tr!("Value"), vw)] {
                    cell(ui, cw, &mut |ui| {
                        ui.label(egui::RichText::new(t).color(theme::subtext()).strong());
                    });
                }
            });
            ui.separator();
            if idx.is_empty() && self.loading.is_none() {
                ui.add_space(8.0);
                theme::hint(ui, tr!("No field matches the filters."));
            }
            egui::ScrollArea::vertical()
                .id_salt("meta_rows")
                .max_height(h)
                .auto_shrink([false, true])
                .show_rows(ui, row_h, idx.len(), |ui, range| {
                    for &i in &idx[range] {
                        let r = &mut self.rows[i];
                        ui.horizontal(|ui| {
                            let g = r.group.clone();
                            cell(ui, gw, &mut |ui| {
                                ui.add(egui::Label::new(egui::RichText::new(&g).color(theme::subtext()).size(13.5)).truncate());
                            });
                            let mut nt = egui::RichText::new(&r.name);
                            if r.changed() {
                                nt = nt.color(accent).strong();
                            }
                            if r.delete {
                                nt = nt.strikethrough();
                            }
                            let tag = r.tag();
                            cell(ui, nw, &mut |ui| {
                                ui.add(egui::Label::new(nt.clone()).truncate()).on_hover_text(&tag);
                            });
                            if r.readonly {
                                let v = r.value.clone();
                                cell(ui, vw, &mut |ui| {
                                    ui.add(egui::Label::new(egui::RichText::new(&v).color(theme::subtext())).truncate())
                                        .on_hover_text(&v);
                                });
                            } else {
                                let ch = r.changed();
                                let del = r.delete;
                                let val = &mut r.value;
                                cell(ui, vw, &mut |ui| {
                                    ui.add_enabled_ui(enabled && !del, |ui| {
                                        let mut te = egui::TextEdit::singleline(&mut *val).desired_width(vw);
                                        if ch {
                                            te = te.text_color(accent);
                                        }
                                        ui.add(te);
                                    });
                                });
                                let undo = r.delete || (r.changed() && !r.added);
                                let (icon, tip) = if undo {
                                    ("↶", tr!("Undo the change"))
                                } else {
                                    ("🗑", tr!("Delete this field"))
                                };
                                if ui.add_enabled(enabled, egui::Button::new(icon).min_size(egui::vec2(bw, 0.0))).on_hover_text(tip).clicked() {
                                    if undo {
                                        r.delete = false;
                                        r.value = r.orig.clone();
                                    } else {
                                        r.delete = true;
                                    }
                                }
                            }
                        });
                    }
                });
            // remove added rows whose deletion was requested
            self.rows.retain(|r| !(r.added && r.delete));
        });

        // add a new field
        ui.add_space(6.0);
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!("Add a field:"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_tag)
                        .hint_text(tr!("e.g. XMP:Title, Artist, Keywords"))
                        .desired_width(220.0),
                );
                ui.label("=");
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_val)
                        .hint_text(tr!("value"))
                        .desired_width(240.0),
                );
                let tag = self.new_tag.trim().trim_start_matches('-').to_string();
                if ui.add_enabled(!tag.is_empty(), egui::Button::new(format!("＋ {}", tr!("Add")))).clicked() {
                    let (group, name) = match tag.split_once(':') {
                        Some((g, n)) => (g.trim().to_string(), n.trim().to_string()),
                        None => (String::new(), tag.clone()),
                    };
                    self.rows.insert(
                        0,
                        Row {
                            group,
                            name,
                            orig: String::new(),
                            value: self.new_val.clone(),
                            delete: false,
                            readonly: false,
                            added: true,
                        },
                    );
                    self.new_tag.clear();
                    self.new_val.clear();
                    self.filter.clear();
                    self.group.clear();
                }
            });
            theme::hint(
                ui,
                tr!("Lists (keywords, subjects…) are separated by “; ”. Without a group ExifTool picks the usual one for the file type. Changes are written only when you press “Save”."),
            );
        });
        }
        ui.add_space(6.0);
        let targets: Vec<PathBuf> = if self.all_files { files.to_vec() } else { vec![cur.to_path_buf()] };
        let ready = !self.job.is_running() && self.loading.is_none() && self.can_write;
        let mut action: Option<(Vec<String>, &'static str)> = None;
        let mut from_names = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("Quick actions:"));
            if ui
                .add_enabled(ready, egui::Button::new(format!("📅 {}", tr!("Date from file name"))))
                .on_hover_text(tr!("Sets the date taken / recording date of each file from its name (IMG_20240715_183012, VID_…, PXL_…, WhatsApp…). Files without a date in the name are skipped."))
                .clicked()
            {
                from_names = true;
            }
            let loc = if self.confirm == Pending::Location {
                format!("⚠ {}", tr!("Click again to confirm"))
            } else {
                format!("📍 {}", tr!("Remove location (GPS)"))
            };
            if ui.add_enabled(ready, egui::Button::new(loc)).on_hover_text(tr!("Deletes the GPS position saved by phones and cameras")).clicked() {
                if self.confirm == Pending::Location {
                    self.confirm = Pending::None;
                    action = Some((vec!["-gps:all=".into(), "-gps*=".into()], tr!("Removing the location…")));
                } else {
                    self.confirm = Pending::Location;
                }
            }
            let all = if self.confirm == Pending::All {
                format!("⚠ {}", tr!("Click again to confirm"))
            } else {
                format!("🧹 {}", tr!("Remove all metadata"))
            };
            if ui
                .add_enabled(ready, egui::Button::new(all))
                .on_hover_text(tr!("Deletes every removable field, keeping only the photo orientation and the colour profile"))
                .clicked()
            {
                if self.confirm == Pending::All {
                    self.confirm = Pending::None;
                    action = Some((
                        ["-all=", "-tagsfromfile", "@", "-Orientation", "-ICC_Profile", "-ColorSpaceTags"]
                            .iter()
                            .map(|s| s.to_string())
                            .collect(),
                        tr!("Removing the metadata…"),
                    ));
                } else {
                    self.confirm = Pending::All;
                }
            }
        });
        if let Some((args, title)) = action {
            self.start(exe, targets, title, Box::new(move |_| Some(args.clone())));
        } else if from_names {
            self.start(
                exe,
                targets,
                tr!("Setting the dates from the file names…"),
                Box::new(|f: &Path| {
                    let name = f.file_name()?.to_string_lossy().into_owned();
                    let date = super::meta_template::date_from_name(&name)?;
                    let field = super::meta_template::date_field(kind_of(f))?;
                    Some(field.write.iter().map(|w| format!("-{w}={date}")).collect())
                }),
            );
        }
    }

    pub fn footer(&mut self, ui: &mut egui::Ui, exe: Option<&Path>, cur: Option<&Path>, files: &[PathBuf]) {
        let exe_buf = self.exe(exe);
        let exe = exe_buf.as_deref();
        let running = self.job.is_running();
        let n = self.n_changes();
        let targets: Vec<PathBuf> = if self.all_files {
            files.to_vec()
        } else {
            cur.map(|c| vec![c.to_path_buf()]).unwrap_or_default()
        };
        let ready = exe.is_some() && !targets.is_empty() && !running && self.loading.is_none() && self.can_write;
        let invalid = self.form.as_ref().and_then(Form::invalid);
        let mut save = false;
        let label = if self.all_files && targets.len() > 1 {
            format!("💾  {}", tr!("Save in {n} files", n = targets.len()))
        } else {
            format!("💾  {}", tr!("Save changes"))
        };
        crate::widgets::footer_bar(
            ui,
            260.0,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled(
                        !running && files.len() > 1,
                        egui::Checkbox::new(&mut self.all_files, tr!("Apply to every file in the list")),
                    )
                    .on_hover_text(tr!("The same changes (and the quick actions) are written into every file of the list"));
                    if ui.add_enabled(ready && n > 0, egui::Button::new(format!("↶ {}", tr!("Discard changes")))).clicked() {
                        self.rows.retain(|r| !r.added);
                        for r in &mut self.rows {
                            r.value = r.orig.clone();
                            r.delete = false;
                        }
                        if let Some(f) = &mut self.form {
                            f.reset();
                        }
                    }
                });
            },
            |ui| {
                let reason = if exe.is_none() {
                    tr!("ExifTool is missing")
                } else if targets.is_empty() {
                    tr!("Select a file")
                } else if !self.can_write {
                    tr!("This file type cannot be written")
                } else if n == 0 {
                    tr!("Change at least one field")
                } else if invalid.is_some() {
                    tr!("Correct the fields shown in red")
                } else {
                    ""
                };
                if theme::primary(ui, &label, ready && reason.is_empty(), reason) {
                    save = true;
                }
            },
        );
        if save {
            let mut args = change_args(&self.rows);
            if let Some(f) = &self.form {
                args.extend(f.args());
            }
            self.start(exe, targets, tr!("Writing the metadata…"), Box::new(move |_| Some(args.clone())));
        }
        self.job.ui(ui);
    }

    /// Writes into every file the arguments that `args_for` gives for it
    /// (`None` = skip the file).
    fn start(&mut self, exe: Option<&Path>, files: Vec<PathBuf>, title: &str, args_for: Box<dyn Fn(&Path) -> Option<Vec<String>> + Send>) {
        let Some(exe) = exe.map(Path::to_path_buf) else { return };
        self.reload_after_job = true;
        self.job.start(title, move |job| {
            let total = files.len();
            let (mut ok, mut bad, mut skipped) = (0, 0, 0);
            // one file at a time: progress, cancel and a clear log for each file
            for (i, f) in files.iter().enumerate() {
                job.check()?;
                let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let Some(args) = args_for(f) else {
                    skipped += 1;
                    job.log(format!("– {name}: {}", tr!("skipped")));
                    continue;
                };
                match write(&exe, &args, std::slice::from_ref(f)) {
                    Ok(msg) => {
                        ok += 1;
                        job.log(format!("✔ {name}"));
                        // the dates shown in the lists must be read again
                        crate::core::fileinfo::forget(f);
                        for l in msg.lines().filter(|l| l.contains("Warning")) {
                            job.log(format!("   {l}"));
                        }
                    }
                    Err(e) => {
                        bad += 1;
                        job.log(format!("✖ {name}: {e:#}"));
                    }
                }
                job.progress((i + 1) as f32 / total as f32);
            }
            if ok == 0 && bad + skipped > 0 {
                bail!(tr!("No file was changed: see the details below"));
            }
            Ok(tr!("{ok} files updated, {err} unchanged", ok = ok, err = bad + skipped))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_args() {
        let j = r#"[{"SourceFile":"a.jpg","ExifTool:ExifToolVersion":12.76,"System:FileSize":"10 kB",
            "IFD0:Artist":"Me","XMP-dc:Subject":["a","b"],"IFD0:XResolution":72,
            "ExifIFD:ThumbnailImage":"(Binary data 12 bytes, use -b option to extract)"}]"#;
        let mut rows = parse_json(j).unwrap();
        assert_eq!(rows.len(), 6);
        let subj = rows.iter().find(|r| r.name == "Subject").unwrap();
        assert_eq!(subj.value, "a; b");
        assert!(rows.iter().find(|r| r.name == "FileSize").unwrap().readonly);
        assert!(rows.iter().find(|r| r.name == "ThumbnailImage").unwrap().readonly);
        assert!(!rows.iter().find(|r| r.name == "Artist").unwrap().readonly);
        assert!(change_args(&rows).is_empty());
        for r in &mut rows {
            if r.name == "Artist" {
                r.value = "Zafirho\nX".into();
            }
            if r.name == "XResolution" {
                r.delete = true;
            }
        }
        let a = change_args(&rows);
        assert_eq!(a, vec!["-IFD0:Artist=Zafirho X".to_string(), "-IFD0:XResolution=".to_string()]);
    }

    /// Real round trip with ExifTool (skipped if it is not installed).
    #[test]
    fn exiftool_roundtrip() {
        let Some(exe) = crate::core::deps::find_tool("exiftool") else { return };
        let dir = std::env::temp_dir().join("mt_meta_test");
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("prova àè 测试.jpg");
        let img = image::RgbImage::from_pixel(16, 16, image::Rgb([200, 100, 50]));
        img.save(&f).unwrap();
        let args = vec!["-XMP-dc:Title=Ciao à tutti".to_string(), "-IFD0:Artist=zafirho".to_string(), "-XMP-dc:Subject=uno; due".to_string()];
        write(&exe, &args, &[f.clone()]).unwrap();
        let rows = read(&exe, &f).unwrap();
        let get = |n: &str| rows.iter().find(|r| r.name == n).map(|r| r.value.clone());
        assert_eq!(get("Title").as_deref(), Some("Ciao à tutti"));
        assert_eq!(get("Artist").as_deref(), Some("zafirho"));
        assert_eq!(get("Subject").as_deref(), Some("uno; due"));
        // delete
        write(&exe, &["-IFD0:Artist=".to_string()], &[f.clone()]).unwrap();
        let rows = read(&exe, &f).unwrap();
        assert!(rows.iter().all(|r| r.name != "Artist"));
        let _ = std::fs::remove_file(&f);
    }
}
