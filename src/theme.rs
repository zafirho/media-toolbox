//! Palette e stile comuni (ripresi dagli script originali: viola su fondo scuro).

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Margin, Stroke};

pub const BG: Color32 = Color32::from_rgb(0x0f, 0x0f, 0x13);
pub const PANEL: Color32 = Color32::from_rgb(0x17, 0x17, 0x1f);
pub const CARD: Color32 = Color32::from_rgb(0x1e, 0x1e, 0x2a);
pub const ACCENT: Color32 = Color32::from_rgb(0x7c, 0x5c, 0xfc);
pub const ACCENT2: Color32 = Color32::from_rgb(0xc0, 0x84, 0xfc);
pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xe8, 0xf0);
pub const SUBTEXT: Color32 = Color32::from_rgb(0x8a, 0x8a, 0xb0);
pub const BORDER: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x42);
pub const SUCCESS: Color32 = Color32::from_rgb(0x4a, 0xde, 0x80);
pub const ERROR: Color32 = Color32::from_rgb(0xf8, 0x71, 0x71);
pub const WARNING: Color32 = Color32::from_rgb(0xfb, 0xbf, 0x24);
pub const INFO: Color32 = Color32::from_rgb(0x38, 0xbd, 0xf8);

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = BG;
    v.faint_bg_color = CARD;
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT2;
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.window_stroke = Stroke::new(1.0, BORDER);
    let r = CornerRadius::same(6);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.weak_bg_fill = CARD;
    v.widgets.inactive.bg_fill = Color32::from_rgb(0x2a, 0x2a, 0x3c);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x44, 0x44, 0x60));
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x2a, 0x2a, 0x3c);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.active.weak_bg_fill = ACCENT;
    v.slider_trailing_fill = true;
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.slider_width = 220.0;
    });
}

/// Su Windows usa Segoe UI (piu' leggibile) e Segoe UI Symbol per i simboli.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir =
        std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()))
            .join("Fonts");
    let mut added = Vec::new();
    for (name, file) in [("segoe", "segoeui.ttf"), ("segoe_sym", "seguisym.ttf")] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts
                .font_data
                .insert(name.into(), FontData::from_owned(bytes).into());
            added.push(name);
        }
    }
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    for (i, n) in added.iter().enumerate() {
        if *n == "segoe" {
            prop.insert(0, n.to_string());
        } else {
            prop.insert(i.min(prop.len()), n.to_string());
        }
    }
    if added.contains(&"segoe_sym") {
        let p = fonts.families.entry(FontFamily::Proportional).or_default();
        p.retain(|f| f != "segoe_sym");
        p.push("segoe_sym".into());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("segoe_sym".into());
    }
    ctx.set_fonts(fonts);
}

/// Riquadro "scheda" con bordo.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(
        egui::RichText::new(title.to_uppercase())
            .size(11.5)
            .strong()
            .color(SUBTEXT),
    );
}

pub fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(12.0).color(SUBTEXT));
}

/// Pulsante principale (verde, grande).
pub fn primary(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    let b = egui::Button::new(
        egui::RichText::new(text)
            .size(15.0)
            .strong()
            .color(Color32::from_rgb(10, 10, 10)),
    )
    .fill(SUCCESS)
    .min_size(egui::vec2(170.0, 34.0));
    ui.add_enabled(enabled, b).clicked()
}

pub fn accent_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(egui::RichText::new(text).color(Color32::WHITE)).fill(ACCENT))
}
