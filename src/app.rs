//! Main window: sidebar with the modules, settings (language, theme, text size),
//! About window, fixed action bar at the bottom of every module.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::deps::{self, Deps};
use crate::core::proc;
use crate::i18n::{self, LangPref};
use crate::modules::{self, Category, Env, Need, Tool};
use crate::theme::{self, ThemePref};
use crate::tr;

pub const KOFI_URL: &str = "https://ko-fi.com/zafirho";
pub const AUTHOR: &str = "zafirho";

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    last_tool: Option<String>,
    model_path: Option<PathBuf>,
    lang: LangPref,
    theme: ThemePref,
    zoom: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            last_tool: None,
            model_path: None,
            lang: LangPref::Auto,
            theme: ThemePref::System,
            zoom: 1.0,
        }
    }
}

pub struct MediaApp {
    tools: Vec<Box<dyn Tool>>,
    current: Option<usize>,
    deps: Deps,
    settings: Settings,
    deps_rx: Option<std::sync::mpsc::Receiver<Deps>>,
    applied_dark: Option<bool>,
    show_settings: bool,
    show_about: bool,
}

impl MediaApp {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();
        i18n::set(settings.lang);
        cc.egui_ctx.set_zoom_factor(settings.zoom.clamp(0.6, 2.5));
        let tools = modules::all(&cc.egui_ctx);
        // MT_TOOL=<id> opens a module directly (tests, shortcuts)
        let wanted = std::env::var("MT_TOOL").ok().or(settings.last_tool.clone());
        let current = wanted.and_then(|id| tools.iter().position(|t| t.id() == id));
        let mut app = MediaApp {
            tools,
            current,
            deps: Deps::default(),
            settings,
            deps_rx: None,
            applied_dark: None,
            show_settings: false,
            show_about: false,
        };
        if let Ok(t) = std::env::var("MT_THEME") {
            app.settings.theme = if t == "light" {
                ThemePref::Light
            } else {
                ThemePref::Dark
            };
        }
        if let (Some(i), Ok(files)) = (app.current, std::env::var("MT_FILES")) {
            app.tools[i].on_drop(
                files
                    .split(';')
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .collect(),
            );
        }
        app.refresh_deps(&cc.egui_ctx);
        app
    }

    fn refresh_deps(&mut self, ctx: &egui::Context) {
        let (tx, rx) = std::sync::mpsc::channel();
        let model = self.settings.model_path.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Deps::detect(model.as_deref()));
            ctx.request_repaint();
        });
        self.deps_rx = Some(rx);
    }

    fn update_theme(&mut self, ctx: &egui::Context) {
        let dark = match self.settings.theme {
            ThemePref::Dark => true,
            ThemePref::Light => false,
            ThemePref::System => ctx
                .system_theme()
                .map(|t| t == egui::Theme::Dark)
                .unwrap_or(true),
        };
        if self.applied_dark != Some(dark) {
            theme::apply(ctx, dark);
            self.applied_dark = Some(dark);
        }
    }

    fn missing(&self, needs: &[Need]) -> Vec<&'static str> {
        let mut m = Vec::new();
        for n in needs {
            match n {
                Need::Ffmpeg if self.deps.ffmpeg.is_none() || self.deps.ffprobe.is_none() => {
                    m.push("ffmpeg")
                }
                Need::Model if self.deps.model.is_none() => m.push(tr!("colorization model")),
                _ => {}
            }
        }
        m
    }

    fn nav_button(ui: &mut egui::Ui, selected: bool, text: String, hover: &str) -> bool {
        let rt = egui::RichText::new(text).size(16.0);
        let rt = if selected {
            rt.color(egui::Color32::WHITE).strong()
        } else {
            rt
        };
        let mut b = egui::Button::new(rt)
            .right_text("")
            .min_size(egui::vec2(ui.available_width(), 34.0));
        b = if selected {
            b.fill(theme::accent())
        } else {
            b.frame_when_inactive(false)
        };
        let r = ui.add(b);
        let r = if hover.is_empty() {
            r
        } else {
            r.on_hover_text(hover)
        };
        r.clicked()
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(14.0);
        ui.label(
            egui::RichText::new("▶ Media Toolbox")
                .size(22.0)
                .strong()
                .color(theme::accent_text()),
        );
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(ui.available_height() - 215.0)
            .show(ui, |ui| {
                if Self::nav_button(
                    ui,
                    self.current.is_none(),
                    format!("🏠  {}", tr!("Home & dependencies")),
                    "",
                ) {
                    self.current = None;
                }
                for cat in [Category::Video, Category::Audio, Category::File] {
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new(cat.label())
                            .size(13.0)
                            .strong()
                            .color(theme::subtext()),
                    );
                    for i in 0..self.tools.len() {
                        if self.tools[i].category() != cat {
                            continue;
                        }
                        let t = &self.tools[i];
                        let mut label = format!("{}  {}", t.icon(), t.name());
                        if t.busy() {
                            label += "  ⏳";
                        }
                        if Self::nav_button(ui, self.current == Some(i), label, t.description()) {
                            self.current = Some(i);
                        }
                    }
                }
            });
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(10.0);
            let ok = self.deps.ffmpeg.is_some() && self.deps.ffprobe.is_some();
            let (c, t) = if self.deps_rx.is_some() {
                (theme::subtext(), tr!("● checking dependencies…"))
            } else if ok {
                (theme::success(), tr!("● ffmpeg ready"))
            } else {
                (theme::error(), tr!("● ffmpeg missing"))
            };
            if ui
                .add(egui::Label::new(egui::RichText::new(t).color(c)).sense(egui::Sense::click()))
                .on_hover_text(tr!("Open Home & dependencies"))
                .clicked()
            {
                self.current = None;
            }
            // same width for every row: zoom row, settings/about row, Ko-fi button
            let w = ui.available_width();
            let gap = ui.spacing().item_spacing.x;
            let h = 32.0;
            if crate::widgets::kofi_button(ui, w, 46.0).on_hover_text(KOFI_URL).clicked() {
                let _ = open::that_detached(KOFI_URL);
            }
            ui.horizontal(|ui| {
                let half = (w - gap) / 2.0;
                if ui.add_sized([half, h], egui::Button::new(format!("⚙ {}", tr!("Settings")))).clicked() {
                    self.show_settings = true;
                }
                if ui.add_sized([half, h], egui::Button::new(format!("ℹ {}", tr!("About")))).clicked() {
                    self.show_about = true;
                }
            });
            ui.horizontal(|ui| {
                let third = (w - 2.0 * gap) / 3.0;
                let z = ui.ctx().zoom_factor();
                if ui.add_sized([third, h], egui::Button::new("A−")).on_hover_text(tr!("Smaller text (Ctrl −)")).clicked() {
                    ui.ctx().set_zoom_factor((z - 0.1).max(0.6));
                }
                ui.add_sized([third, h], egui::Label::new(format!("{:.0}%", z * 100.0))).on_hover_text(tr!("Text size"));
                if ui.add_sized([third, h], egui::Button::new("A+")).on_hover_text(tr!("Larger text (Ctrl +)")).clicked() {
                    ui.ctx().set_zoom_factor((z + 0.1).min(2.5));
                }
            });
        });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        egui::Window::new(tr!("Settings"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("settings")
                    .num_columns(2)
                    .spacing([20.0, 12.0])
                    .show(ui, |ui| {
                        ui.label(tr!("Language"));
                        ui.horizontal(|ui| {
                            let before = self.settings.lang;
                            ui.radio_value(
                                &mut self.settings.lang,
                                LangPref::Auto,
                                tr!("Same as Windows"),
                            );
                            ui.radio_value(&mut self.settings.lang, LangPref::English, "English");
                            ui.radio_value(&mut self.settings.lang, LangPref::Italian, "Italiano");
                            if before != self.settings.lang {
                                i18n::set(self.settings.lang);
                            }
                        });
                        ui.end_row();
                        ui.label(tr!("Theme"));
                        ui.horizontal(|ui| {
                            ui.radio_value(
                                &mut self.settings.theme,
                                ThemePref::System,
                                tr!("Same as Windows"),
                            );
                            ui.radio_value(
                                &mut self.settings.theme,
                                ThemePref::Light,
                                tr!("Light"),
                            );
                            ui.radio_value(&mut self.settings.theme, ThemePref::Dark, tr!("Dark"));
                        });
                        ui.end_row();
                        ui.label(tr!("Text size"));
                        ui.horizontal(|ui| {
                            let mut z = ctx.zoom_factor();
                            if ui
                                .add(
                                    egui::Slider::new(&mut z, 0.6..=2.5)
                                        .step_by(0.05)
                                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                                )
                                .changed()
                            {
                                ctx.set_zoom_factor(z);
                            }
                            if ui.button(tr!("Reset")).clicked() {
                                ctx.set_zoom_factor(1.0);
                            }
                        });
                        ui.end_row();
                    });
                theme::hint(
                    ui,
                    tr!("Tip: Ctrl + and Ctrl − change the text size anywhere, Ctrl 0 resets it."),
                );
            });
        self.show_settings = open;
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_about;
        egui::Window::new(tr!("About")).open(&mut open).collapsible(false).resizable(false).default_width(460.0).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.vertical_centered(|ui| {
                ui.add_space(4.0);
                ui.label(egui::RichText::new("▶ Media Toolbox").size(26.0).strong().color(theme::accent_text()));
                ui.label(format!("{} {}  ·  {} {AUTHOR}", tr!("Version"), env!("CARGO_PKG_VERSION"), tr!("by")));
                ui.add_space(8.0);
                ui.add(egui::Label::new(egui::RichText::new(tr!("Free video, audio and file tools for Windows. If you find it useful, you can support its development with a coffee.")).color(theme::subtext())).wrap().halign(egui::Align::Center));
                ui.add_space(10.0);
                if crate::widgets::kofi_button(ui, 300.0, 50.0).on_hover_text(KOFI_URL).clicked() {
                    let _ = open::that_detached(KOFI_URL);
                }
                ui.hyperlink_to(KOFI_URL, KOFI_URL);
                ui.add_space(10.0);
                ui.add(egui::Label::new(egui::RichText::new(tr!("Uses FFmpeg (ffmpeg.org), installed separately. Colorization model: Zhang, Isola, Efros, “Colorful Image Colorization”, ECCV 2016.")).size(13.5).color(theme::subtext())).wrap().halign(egui::Align::Center));
                ui.add_space(4.0);
            });
        });
        self.show_about = open;
    }

    fn home(&mut self, ui: &mut egui::Ui) {
        ui.heading(tr!("Welcome"));
        theme::hint(
            ui,
            tr!(
                "All the tools in one application. Pick a module on the left; you can drag files straight onto the window."
            ),
        );
        ui.add_space(8.0);
        let mut recheck = false;
        theme::group(ui, tr!("Dependencies"), |ui| {
            egui::Grid::new("deps")
                .num_columns(3)
                .spacing([18.0, 10.0])
                .show(ui, |ui| {
                    let row = |ui: &mut egui::Ui, name: &str, p: &Option<PathBuf>, why: &str| {
                        ui.label(egui::RichText::new(name).strong());
                        match p {
                            Some(p) => {
                                ui.colored_label(theme::success(), format!("✔ {}", p.display()))
                            }
                            None => {
                                ui.colored_label(theme::error(), format!("✖ {}", tr!("not found")))
                            }
                        };
                        theme::hint(ui, why);
                        ui.end_row();
                    };
                    row(
                        ui,
                        "ffmpeg",
                        &self.deps.ffmpeg,
                        tr!("required by almost every module"),
                    );
                    row(
                        ui,
                        "ffprobe",
                        &self.deps.ffprobe,
                        tr!("included with ffmpeg"),
                    );
                    row(
                        ui,
                        tr!("Colorization model"),
                        &self.deps.model,
                        tr!("only for “Colorize”"),
                    );
                    row(
                        ui,
                        "ExifTool",
                        &self.deps.exiftool,
                        tr!("optional: advanced metadata editor in “File dates & metadata”"),
                    );
                });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if self.deps.ffmpeg.is_none() {
                    if theme::accent_button(ui, &format!("⬇ {}", tr!("Install ffmpeg (winget)"))).on_hover_text(tr!("Opens a console window and runs: winget install Gyan.FFmpeg")).clicked() {
                        let _ = proc::open_in_console("winget install -e --id Gyan.FFmpeg --accept-source-agreements --accept-package-agreements");
                    }
                    ui.hyperlink_to(tr!("or download it manually"), "https://www.gyan.dev/ffmpeg/builds/");
                }
                if self.deps.exiftool.is_none() {
                    if ui.button(format!("⬇ {}", tr!("Install ExifTool (winget)"))).on_hover_text(tr!("Opens a console window and runs: winget install OliverBetz.ExifTool")).clicked() {
                        let _ = proc::open_in_console(crate::modules::metadata::WINGET_CMD);
                    }
                }
                if ui.button(format!("📂 {}", tr!("Choose model file (.onnx)…"))).clicked() {
                    if let Some(p) = crate::widgets::pick_file(tr!("Colorization model"), "ONNX", &["onnx"]) {
                        self.settings.model_path = Some(p);
                        recheck = true;
                    }
                }
                if ui.button(format!("⟳ {}", tr!("Check again"))).clicked() {
                    recheck = true;
                }
            });
            theme::hint(
                ui,
                &tr!(
                    "ffmpeg is searched next to the program (also in ffmpeg\\bin), in the PATH and in the winget folders. When the installation finishes press “Check again”. The model is expected in “models\\{m}” next to the program.",
                    m = deps::MODEL_FILE
                ),
            );
        });
        ui.add_space(8.0);
        theme::group(ui, tr!("Modules"), |ui| {
            egui::Grid::new("mods")
                .num_columns(2)
                .spacing([18.0, 10.0])
                .show(ui, |ui| {
                    for i in 0..self.tools.len() {
                        let t = &self.tools[i];
                        if ui
                            .link(
                                egui::RichText::new(format!("{}  {}", t.icon(), t.name())).strong(),
                            )
                            .clicked()
                        {
                            self.current = Some(i);
                        }
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(t.description()).color(theme::subtext()),
                            )
                            .wrap(),
                        );
                        ui.end_row();
                    }
                });
        });
    }
}

impl eframe::App for MediaApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.update_theme(&ctx);
        if let Some(rx) = &self.deps_rx {
            if let Ok(d) = rx.try_recv() {
                self.deps = d;
                self.deps_rx = None;
            }
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if !dropped.is_empty() {
            if let Some(i) = self.current {
                self.tools[i].on_drop(dropped);
            }
        }
        let p = theme::pal();

        egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(260.0)
            .min_size(200.0)
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(12, 0)),
            )
            .show(ui, |ui| self.sidebar(ui));

        match self.current {
            None => {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(p.panel)
                            .inner_margin(egui::Margin::symmetric(26, 18)),
                    )
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.home(ui));
                    });
            }
            Some(i) => {
                let missing = self.missing(self.tools[i].needs());
                let checking = self.deps_rx.is_some();
                let env = Env {
                    deps: &self.deps,
                    ctx: &ctx,
                };
                let t = &mut self.tools[i];
                // fixed action bar: main buttons and progress are always visible
                egui::Panel::bottom(("footer", i))
                    .frame(
                        egui::Frame::new()
                            .fill(p.bg)
                            .inner_margin(egui::Margin::symmetric(26, 12))
                            .stroke(egui::Stroke::new(1.0, p.border)),
                    )
                    .show(ui, |ui| t.footer(ui, &env));
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(p.panel)
                            .inner_margin(egui::Margin::symmetric(26, 16)),
                    )
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(format!("{}  {}", t.icon(), t.name()))
                                .size(26.0)
                                .strong()
                                .color(theme::accent_text()),
                        );
                        theme::hint(ui, t.description());
                        if !missing.is_empty() && !checking {
                            ui.add_space(4.0);
                            theme::notice(
                                ui,
                                theme::warning(),
                                &tr!(
                                    "⚠ Missing: {m}. Open “Home & dependencies” to install it.",
                                    m = missing.join(", ")
                                ),
                            );
                        }
                        ui.add_space(8.0);
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                t.ui(ui, &env);
                                ui.add_space(20.0);
                            });
                    });
            }
        }
        self.settings_window(&ctx);
        self.about_window(&ctx);
        self.settings.last_tool = self.current.map(|i| self.tools[i].id().to_string());
        self.settings.zoom = ctx.zoom_factor();
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}
