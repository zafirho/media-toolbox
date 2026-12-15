//! Componenti riusabili: lista file, selettori di percorso, anteprime.

use std::path::{Path, PathBuf};

use crate::core::ffmpeg::has_ext;
use crate::theme;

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
        .add_filter("Tutti i file", &["*"])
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
    let p = d.add_filter("Tutti i file", &["*"]).pick_file();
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

/// Riga "etichetta  [percorso]  [Scegli…]" per una cartella.
pub fn folder_row(ui: &mut egui::Ui, label: &str, value: &mut Option<PathBuf>, placeholder: &str) {
    ui.horizontal(|ui| {
        ui.label(label);
        let text = value
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| placeholder.to_string());
        ui.add(
            egui::Label::new(egui::RichText::new(text).color(if value.is_some() {
                theme::TEXT
            } else {
                theme::SUBTEXT
            }))
            .truncate(),
        );
        if ui.button("Scegli…").clicked() {
            if let Some(p) = pick_folder(label) {
                *value = Some(p);
            }
        }
        if value.is_some() && ui.small_button("✕").on_hover_text("Ripristina").clicked() {
            *value = None;
        }
    });
}

/// Riga per un singolo file.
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
        let text = value
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "nessun file".into());
        ui.add(
            egui::Label::new(egui::RichText::new(text).color(if value.is_some() {
                theme::TEXT
            } else {
                theme::SUBTEXT
            }))
            .truncate(),
        );
        if ui.button("Scegli…").clicked() {
            if let Some(p) = pick_file(label, filter, exts) {
                *value = Some(p);
                changed = true;
            }
        }
        if value.is_some() && ui.small_button("✕").clicked() {
            *value = None;
            changed = true;
        }
    });
    changed
}

/// Lista di file con selezione, aggiunta da finestra, cartella o trascinamento.
pub struct FileList {
    pub files: Vec<PathBuf>,
    pub selected: Option<usize>,
    pub exts: &'static [&'static str],
    pub kind: &'static str,
}

impl FileList {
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

    /// Barra con Aggiungi / Cartella / Rimuovi / Svuota. Restituisce true se la lista cambia.
    pub fn toolbar(&mut self, ui: &mut egui::Ui, enabled: bool) -> bool {
        let before = self.files.len();
        let mut changed = false;
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                if theme::accent_button(ui, &format!("＋ Aggiungi {}", self.kind)).clicked() {
                    let v = pick_files("Scegli i file", self.kind, self.exts);
                    self.add(v);
                }
                if ui
                    .button("📁 Cartella…")
                    .on_hover_text("Aggiunge tutti i file compatibili della cartella")
                    .clicked()
                {
                    if let Some(d) = pick_folder("Scegli la cartella") {
                        let rec = ui.input(|i| i.modifiers.shift);
                        self.add(scan_dir(&d, self.exts, rec));
                    }
                }
                if ui
                    .add_enabled(self.selected.is_some(), egui::Button::new("✕ Rimuovi"))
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
                if ui.button("Svuota").clicked() {
                    self.files.clear();
                    self.selected = None;
                    changed = true;
                }
                theme::hint(
                    ui,
                    &format!("{} file · puoi anche trascinarli qui", self.files.len()),
                );
            });
        });
        changed || before != self.files.len()
    }

    /// Lista con colonna extra opzionale. Restituisce true se cambia la selezione.
    pub fn list(
        &mut self,
        ui: &mut egui::Ui,
        height: f32,
        mut extra: impl FnMut(&mut egui::Ui, usize, &Path),
    ) -> bool {
        let mut changed = false;
        egui::Frame::new()
            .fill(theme::BG)
            .corner_radius(6)
            .inner_margin(6)
            .show(ui, |ui| {
                ui.set_min_height(height);
                if self.files.is_empty() {
                    empty_hint(
                        ui,
                        height,
                        &format!(
                            "Nessun file. Aggiungi {} o trascinali sulla finestra.",
                            self.kind
                        ),
                    );
                    return;
                }
                egui::ScrollArea::vertical()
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
                                let w = ui.available_width().clamp(120.0, 420.0);
                                let r = ui
                                    .add(
                                        egui::Button::selectable(
                                            sel,
                                            format!("{:>2}  {name}", i + 1),
                                        )
                                        .truncate()
                                        .right_text("")
                                        .min_size(egui::vec2(w, 20.0)),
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

/// Converte un'immagine RGBA in texture egui.
pub fn texture(ctx: &egui::Context, name: &str, img: &image::RgbaImage) -> egui::TextureHandle {
    let ci = egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    );
    ctx.load_texture(name, ci, egui::TextureOptions::LINEAR)
}

/// Mostra una texture adattandola alla larghezza indicata.
pub fn show_texture(ui: &mut egui::Ui, tex: &egui::TextureHandle, max_w: f32) -> egui::Response {
    let s = tex.resolution_vec2();
    let scale = (max_w / s.x).min(1.0);
    ui.add(egui::Image::new((tex.id(), s * scale)).sense(egui::Sense::click()))
}

/// Messaggio centrato in un riquadro di altezza fissa (per le liste vuote).
pub fn empty_hint(ui: &mut egui::Ui, height: f32, text: &str) {
    ui.add_sized(
        [ui.available_width(), height],
        egui::Label::new(egui::RichText::new(text).color(theme::SUBTEXT)),
    );
}
