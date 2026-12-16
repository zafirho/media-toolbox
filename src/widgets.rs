//! Reusable components: file list, path pickers, previews, responsive layout.

use std::path::{Path, PathBuf};

use crate::core::ffmpeg::has_ext;
use crate::theme;
use crate::tr;

fn last_dir() -> &'static std::sync::Mutex<Option<PathBuf>> {
    static D: std::sync::OnceLock<std::sync::Mutex<Option<PathBuf>>> = std::sync::OnceLock::new();
    D.get_or_init(Default::default)
}

fn remember(p: &Path) {
    let d = if p.is_dir() {
        Some(p.to_path_buf())
    } else {
        p.parent().map(Path::to_path_buf)
    };
    *last_dir().lock().unwrap() = d;
}

fn dialog(title: &str) -> rfd::FileDialog {
    let mut d = rfd::FileDialog::new().set_title(title);
    if let Some(dir) = last_dir().lock().unwrap().clone() {
        d = d.set_directory(dir);
    }
    d
}

pub fn pick_files(title: &str, filter_name: &str, exts: &[&str]) -> Vec<PathBuf> {
    let mut d = dialog(title);
    if !exts.is_empty() {
        d = d.add_filter(filter_name, exts);
    }
    let v = d
        .add_filter(tr!("All files"), &["*"])
        .pick_files()
        .unwrap_or_default();
    if let Some(p) = v.first() {
        remember(p);
    }
    v
}

pub fn pick_file(title: &str, filter_name: &str, exts: &[&str]) -> Option<PathBuf> {
    let mut d = dialog(title);
    if !exts.is_empty() {
        d = d.add_filter(filter_name, exts);
    }
    let p = d.add_filter(tr!("All files"), &["*"]).pick_file();
    if let Some(p) = &p {
        remember(p);
    }
    p
}

pub fn pick_folder(title: &str) -> Option<PathBuf> {
    let p = dialog(title).pick_folder();
    if let Some(p) = &p {
        remember(p);
    }
    p
}

pub fn save_file(
    title: &str,
    default_name: &str,
    filter_name: &str,
    exts: &[&str],
) -> Option<PathBuf> {
    let p = dialog(title)
        .set_file_name(default_name)
        .add_filter(filter_name, exts)
        .save_file();
    if let Some(p) = &p {
        remember(p);
    }
    p
}

fn path_label(ui: &mut egui::Ui, value: &Option<PathBuf>, placeholder: &str) {
    let text = value
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| placeholder.to_string());
    let col = if value.is_some() {
        theme::text()
    } else {
        theme::subtext()
    };
    let r = ui.add(egui::Label::new(egui::RichText::new(text).color(col)).truncate());
    if let Some(p) = value {
        r.on_hover_text(p.display().to_string());
    }
}

/// "label  [path]  [Browse…]" for a folder.
pub fn folder_row(ui: &mut egui::Ui, label: &str, value: &mut Option<PathBuf>, placeholder: &str) {
    ui.horizontal(|ui| {
        ui.label(label);
        if ui.button(tr!("Browse…")).clicked() {
            if let Some(p) = pick_folder(label) {
                *value = Some(p);
            }
        }
        if value.is_some() && ui.button("✕").on_hover_text(tr!("Reset")).clicked() {
            *value = None;
        }
        path_label(ui, value, placeholder);
    });
}

/// Row for a single file. Returns true if it changed.
pub fn file_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<PathBuf>,
    filter: &str,
    exts: &[&str],
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        if ui.button(tr!("Browse…")).clicked() {
            if let Some(p) = pick_file(label, filter, exts) {
                *value = Some(p);
                changed = true;
            }
        }
        if value.is_some() && ui.button("✕").on_hover_text(tr!("Remove")).clicked() {
            *value = None;
            changed = true;
        }
        path_label(ui, value, tr!("no file"));
    });
    changed
}

/// Height for lists: grows with the window.
pub fn list_height(ui: &egui::Ui, frac: f32, min: f32) -> f32 {
    (ui.ctx().content_rect().height() * frac).max(min)
}

/// Two columns when the window is wide enough, otherwise one below the other.
pub fn two_columns(
    ui: &mut egui::Ui,
    left: impl FnOnce(&mut egui::Ui),
    right: impl FnOnce(&mut egui::Ui),
) {
    if ui.available_width() >= 860.0 {
        ui.columns(2, |c| {
            let (a, b) = c.split_at_mut(1);
            a[0].vertical(|ui| left(ui));
            b[0].vertical(|ui| right(ui));
        });
    } else {
        left(ui);
        ui.add_space(8.0);
        right(ui);
    }
}

/// File list with selection, add by dialog, folder or drag & drop.
pub struct FileList {
    pub files: Vec<PathBuf>,
    pub selected: Option<usize>,
    pub exts: &'static [&'static str],
    pub kind: &'static str,
}

impl FileList {
    /// `kind` is an English plural noun translated with tr!, e.g. "videos".
    pub fn new(exts: &'static [&'static str], kind: &'static str) -> Self {
        FileList {
            files: Vec::new(),
            selected: None,
            exts,
            kind,
        }
    }

    pub fn add(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> usize {
        let mut n = 0;
        for p in paths {
            if p.is_dir() {
                n += self.add(scan_dir(&p, self.exts, false));
            } else if (self.exts.is_empty() || has_ext(&p, self.exts)) && !self.files.contains(&p) {
                self.files.push(p);
                n += 1;
            }
        }
        if self.selected.is_none() && !self.files.is_empty() {
            self.selected = Some(0);
        }
        n
    }

    pub fn current(&self) -> Option<&PathBuf> {
        self.selected
            .and_then(|i| self.files.get(i))
            .or(self.files.first())
    }

    /// Add / Folder / Remove / Clear bar. Returns true if the list changed.
    pub fn toolbar(&mut self, ui: &mut egui::Ui, enabled: bool) -> bool {
        let before = self.files.len();
        let mut changed = false;
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                if theme::accent_button(ui, &format!("＋ {}", tr!("Add files…"))).clicked() {
                    let v = pick_files(tr!("Choose files"), crate::i18n::t(self.kind), self.exts);
                    self.add(v);
                }
                if ui
                    .button(format!("📁 {}", tr!("Add folder…")))
                    .on_hover_text(tr!(
                        "Adds all compatible files in the folder. Hold Shift to include subfolders."
                    ))
                    .clicked()
                {
                    if let Some(d) = pick_folder(tr!("Choose folder")) {
                        let rec = ui.input(|i| i.modifiers.shift);
                        self.add(scan_dir(&d, self.exts, rec));
                    }
                }
                if ui
                    .add_enabled(
                        self.selected.is_some(),
                        egui::Button::new(format!("✕ {}", tr!("Remove"))),
                    )
                    .on_disabled_hover_text(tr!("Select a file first"))
                    .clicked()
                {
                    if let Some(i) = self.selected {
                        if i < self.files.len() {
                            self.files.remove(i);
                        }
                        self.selected = if self.files.is_empty() {
                            None
                        } else {
                            Some(i.min(self.files.len() - 1))
                        };
                        changed = true;
                    }
                }
                if ui
                    .add_enabled(!self.files.is_empty(), egui::Button::new(tr!("Clear")))
                    .clicked()
                {
                    self.files.clear();
                    self.selected = None;
                    changed = true;
                }
            });
        });
        changed || before != self.files.len()
    }

    /// List with an optional extra column. Returns true if the selection changed.
    pub fn list(
        &mut self,
        ui: &mut egui::Ui,
        height: f32,
        mut extra: impl FnMut(&mut egui::Ui, usize, &Path),
    ) -> bool {
        let mut changed = false;
        let p = theme::pal();
        egui::Frame::new()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, p.border))
            .corner_radius(6)
            .inner_margin(6)
            .show(ui, |ui| {
                ui.set_min_height(height);
                ui.set_width(ui.available_width());
                if self.files.is_empty() {
                    empty_hint(
                        ui,
                        height,
                        &tr!("No files yet. Click “Add files…” or drag them onto the window."),
                    );
                    return;
                }
                egui::ScrollArea::vertical()
                    .id_salt(("fl", self.kind))
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for i in 0..self.files.len() {
                            let path = self.files[i].clone();
                            ui.horizontal(|ui| {
                                let name = path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                let sel = self.selected == Some(i);
                                let w = (ui.available_width() * 0.55).clamp(160.0, 520.0);
                                let txt = egui::RichText::new(format!("{:>2}  {name}", i + 1));
                                let txt = if sel {
                                    txt.color(egui::Color32::WHITE)
                                } else {
                                    txt
                                };
                                let r = ui
                                    .add(
                                        egui::Button::selectable(sel, txt)
                                            .truncate()
                                            .right_text("")
                                            .min_size(egui::vec2(w, 28.0)),
                                    )
                                    .on_hover_text(path.display().to_string());
                                if r.clicked() && !sel {
                                    self.selected = Some(i);
                                    changed = true;
                                }
                                extra(ui, i, &path);
                            });
                        }
                    });
            });
        changed
    }
}

pub fn scan_dir(dir: &Path, exts: &[&str], recursive: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        entries.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
        for p in entries {
            if p.is_dir() {
                if recursive {
                    out.extend(scan_dir(&p, exts, true));
                }
            } else if exts.is_empty() || has_ext(&p, exts) {
                out.push(p);
            }
        }
    }
    out
}

pub fn texture(ctx: &egui::Context, name: &str, img: &image::RgbaImage) -> egui::TextureHandle {
    let ci = egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    );
    ctx.load_texture(name, ci, egui::TextureOptions::LINEAR)
}

/// Shows a texture scaled to fit `max_w` x `max_h`.
pub fn show_texture_fit(
    ui: &mut egui::Ui,
    tex: &egui::TextureHandle,
    max_w: f32,
    max_h: f32,
) -> egui::Response {
    let s = tex.resolution_vec2();
    let scale = (max_w / s.x).min(max_h / s.y);
    ui.add(egui::Image::new((tex.id(), s * scale)).sense(egui::Sense::click()))
}

pub fn show_texture(ui: &mut egui::Ui, tex: &egui::TextureHandle, max_w: f32) -> egui::Response {
    show_texture_fit(ui, tex, max_w, f32::MAX)
}

/// Centered message inside a fixed-height box (empty lists).
pub fn empty_hint(ui: &mut egui::Ui, height: f32, text: &str) {
    ui.add_sized(
        [ui.available_width(), height],
        egui::Label::new(egui::RichText::new(text).color(theme::subtext())).wrap(),
    );
}
