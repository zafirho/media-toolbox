//! Light and dark themes (high contrast), large text, clear hover states.

use std::sync::RwLock;

use egui::{
    Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Margin,
    Stroke, TextStyle,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub panel: Color32,
    pub card: Color32,
    pub hover: Color32,
    pub control: Color32,
    pub border: Color32,
    pub text: Color32,
    pub subtext: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub success: Color32,
    pub error: Color32,
    pub warning: Color32,
    pub info: Color32,
}

const fn rgb(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

pub const DARK: Palette = Palette {
    dark: true,
    bg: rgb(0x16161a),
    panel: rgb(0x1f1f24),
    card: rgb(0x29292f),
    hover: rgb(0x3a3a45),
    control: rgb(0x34343c),
    border: rgb(0x4a4a56),
    text: rgb(0xf4f4f7),
    subtext: rgb(0xc0c0cc),
    accent: rgb(0x7b5cff),
    accent_text: rgb(0xbfaeff),
    success: rgb(0x5ee08a),
    error: rgb(0xff8080),
    warning: rgb(0xffc54d),
    info: rgb(0x62ccff),
};

pub const LIGHT: Palette = Palette {
    dark: false,
    bg: rgb(0xe9ebf0),
    panel: rgb(0xf6f7f9),
    card: rgb(0xffffff),
    hover: rgb(0xe2e4f0),
    control: rgb(0xeceef3),
    border: rgb(0xc4c8d2),
    text: rgb(0x14151a),
    subtext: rgb(0x4a4f5c),
    accent: rgb(0x5a3ee0),
    accent_text: rgb(0x4a2fcc),
    success: rgb(0x11803c),
    error: rgb(0xc42020),
    warning: rgb(0x8f5a00),
    info: rgb(0x0b67a8),
};

static PAL: RwLock<Palette> = RwLock::new(DARK);

pub fn pal() -> Palette {
    *PAL.read().unwrap()
}
#[allow(dead_code)]
pub fn bg() -> Color32 {
    pal().bg
}
#[allow(dead_code)]
pub fn card_bg() -> Color32 {
    pal().card
}
pub fn border() -> Color32 {
    pal().border
}
pub fn text() -> Color32 {
    pal().text
}
pub fn subtext() -> Color32 {
    pal().subtext
}
pub fn accent() -> Color32 {
    pal().accent
}
pub fn accent_text() -> Color32 {
    pal().accent_text
}
pub fn success() -> Color32 {
    pal().success
}
pub fn error() -> Color32 {
    pal().error
}
pub fn warning() -> Color32 {
    pal().warning
}
#[allow(dead_code)]
pub fn info() -> Color32 {
    pal().info
}

/// Applies palette and text sizes. Call it whenever the theme changes.
pub fn apply(ctx: &egui::Context, dark: bool) {
    let p = if dark { DARK } else { LIGHT };
    *PAL.write().unwrap() = p;
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = p.panel;
    v.window_fill = p.panel;
    v.extreme_bg_color = p.bg;
    v.faint_bg_color = p.card;
    v.override_text_color = Some(p.text);
    v.hyperlink_color = p.accent_text;
    v.selection.bg_fill = p.accent;
    v.selection.stroke = Stroke::new(1.5, Color32::WHITE);
    v.window_stroke = Stroke::new(1.0, p.border);
    v.interact_cursor = Some(CursorIcon::PointingHand);
    v.disabled_alpha = 0.38;
    v.slider_trailing_fill = true;
    let r = CornerRadius::same(6);
    let w = &mut v.widgets;
    for s in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        s.corner_radius = r;
        s.fg_stroke = Stroke::new(1.5, p.text);
    }
    w.noninteractive.bg_fill = p.card;
    w.noninteractive.weak_bg_fill = p.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.inactive.bg_fill = p.control;
    w.inactive.weak_bg_fill = p.control;
    w.inactive.bg_stroke = Stroke::new(1.0, p.border);
    // hover: sfondo piu' chiaro/scuro + bordo colorato, ben distinguibile
    w.hovered.bg_fill = p.hover;
    w.hovered.weak_bg_fill = p.hover;
    w.hovered.bg_stroke = Stroke::new(2.0, p.accent);
    w.hovered.expansion = 1.0;
    w.active.bg_fill = p.accent;
    w.active.weak_bg_fill = p.accent;
    w.active.bg_stroke = Stroke::new(2.0, p.accent_text);
    w.open.weak_bg_fill = p.hover;
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::proportional(24.0)),
            (TextStyle::Body, FontId::proportional(16.0)),
            (TextStyle::Button, FontId::proportional(16.0)),
            (TextStyle::Small, FontId::proportional(13.5)),
            (TextStyle::Monospace, FontId::monospace(14.0)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(10.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size = egui::vec2(40.0, 30.0);
        s.spacing.icon_width = 18.0;
        s.spacing.icon_width_inner = 10.0;
        s.spacing.slider_width = 260.0;
        s.spacing.combo_width = 220.0;
        s.interaction.tooltip_delay = 0.25;
    });
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir =
        std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()))
            .join("Fonts");
    let mut have_segoe = false;
    for (name, file) in [("segoe", "segoeui.ttf"), ("segoe_sym", "seguisym.ttf")] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts
                .font_data
                .insert(name.into(), FontData::from_owned(bytes).into());
            let prop = fonts.families.entry(FontFamily::Proportional).or_default();
            if name == "segoe" {
                prop.insert(0, name.into());
                have_segoe = true;
            } else {
                prop.push(name.into());
                fonts
                    .families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .push(name.into());
            }
        }
    }
    let _ = have_segoe;
    ctx.set_fonts(fonts);
}

/// Card with border.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let p = pal();
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Card with a title.
pub fn group<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    card(ui, |ui| {
        ui.label(
            egui::RichText::new(title)
                .size(17.0)
                .strong()
                .color(accent_text()),
        );
        ui.add_space(4.0);
        add(ui)
    })
}

#[allow(dead_code)]
pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(8.0);
    ui.label(
        egui::RichText::new(title)
            .size(17.0)
            .strong()
            .color(accent_text()),
    );
}

pub fn hint(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).size(14.5).color(subtext())).wrap());
}

/// Coloured message box (warnings, notes).
pub fn notice(ui: &mut egui::Ui, color: Color32, text: &str) {
    let p = pal();
    egui::Frame::new()
        .fill(color.gamma_multiply(if p.dark { 0.18 } else { 0.12 }))
        .stroke(Stroke::new(1.5, color))
        .corner_radius(6)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(egui::RichText::new(text).color(p.text)).wrap());
        });
}

/// Main action button (large, accent colour). `why_disabled` is shown on hover when disabled.
pub fn primary(ui: &mut egui::Ui, text: &str, enabled: bool, why_disabled: &str) -> bool {
    let b = egui::Button::new(
        egui::RichText::new(text)
            .size(17.0)
            .strong()
            .color(Color32::WHITE),
    )
    .fill(accent())
    .min_size(egui::vec2(190.0, 40.0));
    let r = ui.add_enabled(enabled, b);
    let r = if !why_disabled.is_empty() {
        r.on_disabled_hover_text(why_disabled)
    } else {
        r
    };
    r.clicked()
}

pub fn accent_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(text).color(Color32::WHITE).strong()).fill(accent()),
    )
}
