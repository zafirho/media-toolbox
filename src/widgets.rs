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
    // essential information about the chosen file (type, date, size)
    if let Some(p) = value.as_ref().filter(|p| !p.as_os_str().is_empty()) {
        if p.is_file() {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                crate::core::fileinfo::info_line(ui, p, 13.0);
            });
        }
    }
    changed
}

/// Height for lists: grows with the window.
pub fn list_height(ui: &egui::Ui, frac: f32, min: f32) -> f32 {
    (ui.ctx().content_rect().height() * frac).max(min)
}

/// Narrowest column `two_columns` accepts before stacking.
pub const MIN_COLUMN_W: f32 = 540.0;

/// Two columns when the window is wide enough, otherwise one below the other.
pub fn two_columns(
    ui: &mut egui::Ui,
    left: impl FnOnce(&mut egui::Ui),
    right: impl FnOnce(&mut egui::Ui),
) {
    // Side by side only when each column has room for its content (labels +
    // sliders + value boxes); otherwise stack them, so nothing goes off-screen.
    if ui.available_width() >= 2.0 * MIN_COLUMN_W + ui.spacing().item_spacing.x {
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
                            let sel = self.selected == Some(i);
                            // two lines: name, then type · date (source) · size
                            let w = ui.available_width();
                            let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 50.0), egui::Sense::click());
                            let fill = if sel {
                                p.accent.gamma_multiply(if p.dark { 0.45 } else { 0.22 })
                            } else if resp.hovered() {
                                p.hover
                            } else {
                                egui::Color32::TRANSPARENT
                            };
                            ui.painter().rect_filled(rect.shrink2(egui::vec2(0.0, 1.0)), 5.0, fill);
                            if sel {
                                ui.painter().rect_stroke(rect.shrink(1.0), 5.0, egui::Stroke::new(1.5, p.accent), egui::StrokeKind::Inside);
                            }
                            let mut cui = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect.shrink2(egui::vec2(8.0, 3.0)))
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                            );
                            // texts must not catch the click meant for the row
                            cui.style_mut().interaction.selectable_labels = false;
                            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let tw = (cui.available_width() * 0.7).max(180.0).min(cui.available_width());
                            cui.allocate_ui_with_layout(egui::vec2(tw, 44.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.set_width(tw);
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.add(egui::Label::new(egui::RichText::new(format!("{}. {name}", i + 1)).strong()).truncate().selectable(false))
                                    .on_hover_text(path.display().to_string());
                                crate::core::fileinfo::info_line(ui, &path, 13.0);
                            });
                            extra(&mut cui, i, &path);
                            if resp.clicked() && !sel {
                                self.selected = Some(i);
                                changed = true;
                            }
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

/// Ko-fi button: steaming coffee cup and beating heart, always animated.
pub fn kofi_button(ui: &mut egui::Ui, width: f32, height: f32) -> egui::Response {
    use egui::{Color32, Pos2, Shape, Stroke, pos2, vec2};
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), egui::Sense::click());
    let t = ui.input(|i| i.time) as f32;
    let hover = resp.hovered();
    let base = Color32::from_rgb(0xff, 0x5e, 0x5b);
    let fill = if hover { Color32::from_rgb(0xff, 0x7a, 0x70) } else { base };
    let p = ui.painter_at(rect.expand(2.0));
    let r = if hover { rect.expand(1.5) } else { rect };
    p.rect_filled(r, 10.0, fill);
    p.rect_stroke(r, 10.0, Stroke::new(1.5, Color32::from_rgb(0xc9, 0x3b, 0x3b)), egui::StrokeKind::Inside);

    // cup
    let s = (height / 46.0).clamp(0.7, 1.6);
    let c = pos2(r.left() + 26.0 * s, r.center().y + 6.0 * s);
    let white = Color32::WHITE;
    let cup = egui::Rect::from_min_max(pos2(c.x - 10.0 * s, c.y - 7.0 * s), pos2(c.x + 8.0 * s, c.y + 8.0 * s));
    p.rect_filled(cup, egui::CornerRadius { nw: 2, ne: 2, sw: 8, se: 8 }, white);
    p.circle_stroke(pos2(cup.right() + 2.5 * s, c.y), 4.0 * s, Stroke::new(2.2 * s, white));
    p.line_segment([pos2(c.x - 14.0 * s, cup.bottom() + 2.5 * s), pos2(c.x + 12.0 * s, cup.bottom() + 2.5 * s)], Stroke::new(2.2 * s, white));
    // small heart on the cup
    heart(&p, pos2(c.x - 1.0 * s, c.y + 0.5 * s), 4.5 * s, base);
    // steam: three wavy lines rising and fading
    for k in 0..3 {
        let x0 = c.x - 6.0 * s + k as f32 * 6.0 * s;
        let phase = (t * 1.4 + k as f32 * 0.33) % 1.0;
        let pts: Vec<Pos2> = (0..10)
            .map(|j| {
                let f = j as f32 / 9.0;
                let y = cup.top() - 2.5 * s - (f * 9.0 + phase * 4.0) * s;
                let x = x0 + (f * 6.0 + t * 4.0 + k as f32).sin() * 2.0 * s;
                pos2(x, y)
            })
            .collect();
        let a = ((1.0 - phase) * 200.0) as u8;
        p.add(Shape::line(pts, Stroke::new(1.8 * s, Color32::from_rgba_unmultiplied(255, 255, 255, a))));
    }

    // text
    let label = crate::tr!("Support me on Ko-fi");
    p.text(pos2(r.left() + 50.0 * s, r.center().y), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(16.5 * s.min(1.2)), white);

    // beating heart on the right (two beats, then a pause)
    let beat = {
        let x = (t * 1.2) % 1.0;
        let b = |c: f32| (-((x - c) / 0.06).powi(2)).exp();
        1.0 + 0.22 * (b(0.15) + 0.7 * b(0.35))
    };
    let hc = pos2(r.right() - 22.0 * s, r.center().y + 1.0 * s);
    heart(&p, hc, 9.0 * s * beat * if hover { 1.1 } else { 1.0 }, white);

    ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Filled heart centred in `c` (size = half width).
fn heart(p: &egui::Painter, c: egui::Pos2, size: f32, color: egui::Color32) {
    let n = 40;
    let mut mesh = egui::Mesh::default();
    let center = egui::pos2(c.x, c.y - size * 0.05);
    mesh.colored_vertex(center, color);
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        let x = 16.0 * a.sin().powi(3);
        let y = 13.0 * a.cos() - 5.0 * (2.0 * a).cos() - 2.0 * (3.0 * a).cos() - (4.0 * a).cos();
        mesh.colored_vertex(egui::pos2(c.x + x / 16.0 * size, c.y - y / 16.0 * size), color);
    }
    for i in 1..=n as u32 {
        mesh.add_triangle(0, i, i + 1);
    }
    p.add(egui::Shape::mesh(mesh));
}

/// Bottom bar: options on the left (wrapping) and main button on the right, never overlapping.
pub fn footer_bar(ui: &mut egui::Ui, right_w: f32, left: impl FnOnce(&mut egui::Ui), right: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        let lw = (ui.available_width() - right_w - 16.0).max(120.0);
        ui.allocate_ui_with_layout(egui::vec2(lw, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_max_width(lw);
            left(ui)
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
    });
}

/// Width of the value box next to every slider: the same everywhere, so all
/// the boxes line up whatever the number of decimals.
pub const VALUE_W: f32 = 96.0;

/// Slider that fills the remaining width of the row, followed by an editable
/// value box of fixed width (`VALUE_W`) aligned to the right edge.
/// `decimals: None` = automatic (integers show no decimals).
pub fn slider<N: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    v: &mut N,
    range: std::ops::RangeInclusive<N>,
    step: f64,
    decimals: Option<usize>,
    suffix: &str,
) -> egui::Response {
    let h = ui.spacing().interact_size.y;
    let w = ui.available_width().max(VALUE_W + 120.0);
    ui.allocate_ui_with_layout(
        egui::vec2(w, h),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            let (lo, hi) = (range.start().to_f64(), range.end().to_f64());
            let mut d = egui::DragValue::new(&mut *v)
                .range(range.clone())
                .suffix(suffix)
                .speed(((hi - lo) / 300.0).max(if N::INTEGRAL { 0.05 } else { 1e-4 }));
            if let Some(n) = decimals {
                d = d.fixed_decimals(n);
            }
            let r2 = ui.add_sized([VALUE_W, h], d);
            ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(80.0);
            let mut s = egui::Slider::new(&mut *v, range).show_value(false).trailing_fill(true);
            if step > 0.0 {
                s = s.step_by(step);
            }
            let r1 = ui.add(s);
            r1.union(r2)
        },
    )
    .inner
}
