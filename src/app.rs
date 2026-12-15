//! Finestra principale: barra laterale con i moduli, pagina iniziale con le dipendenze.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::deps::{self, Deps};
use crate::core::proc;
use crate::modules::{self, Category, Env, Need, Tool};
use crate::theme;

#[derive(Serialize, Deserialize, Default)]
struct Settings {
    last_tool: Option<String>,
    model_path: Option<PathBuf>,
}

pub struct MediaApp {
    tools: Vec<Box<dyn Tool>>,
    current: Option<usize>,
    deps: Deps,
    settings: Settings,
    deps_rx: Option<std::sync::mpsc::Receiver<Deps>>,
}

impl MediaApp {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        theme::apply(&cc.egui_ctx);
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();
        let tools = modules::all(&cc.egui_ctx);
        // MT_TOOL=<id> apre direttamente un modulo (utile per test e scorciatoie)
        let wanted = std::env::var("MT_TOOL").ok().or(settings.last_tool.clone());
        let current = wanted.and_then(|id| tools.iter().position(|t| t.id() == id));
        let mut app = MediaApp {
            tools,
            current,
            deps: Deps::default(),
            settings,
            deps_rx: None,
        };
        // MT_FILES=a;b;c precarica dei file nel modulo aperto (come un trascinamento)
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

    /// Il rilevamento (ffmpeg -filters) avviene in background per non rallentare l'avvio.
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

    fn missing(&self, needs: &[Need]) -> Vec<&'static str> {
        let mut m = Vec::new();
        for n in needs {
            match n {
                Need::Ffmpeg if self.deps.ffmpeg.is_none() || self.deps.ffprobe.is_none() => {
                    m.push("ffmpeg")
                }
                Need::Model if self.deps.model.is_none() => m.push("modello di colorizzazione"),
                _ => {}
            }
        }
        m
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("▶ Media Toolbox")
                    .size(20.0)
                    .strong()
                    .color(theme::ACCENT2),
            );
        });
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
            if ui
                .add(
                    egui::Button::selectable(self.current.is_none(), "🏠  Home e dipendenze")
                        .min_size(egui::vec2(0.0, 30.0)),
                )
                .clicked()
            {
                self.current = None;
            }
            for cat in [Category::Video, Category::Audio, Category::File] {
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(cat.label())
                        .size(11.0)
                        .strong()
                        .color(theme::SUBTEXT),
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
                    let r = ui.add(
                        egui::Button::selectable(self.current == Some(i), label)
                            .min_size(egui::vec2(0.0, 28.0)),
                    );
                    if r.on_hover_text(t.description()).clicked() {
                        self.current = Some(i);
                    }
                }
            }
        });
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(8.0);
            let ok = self.deps.ffmpeg.is_some() && self.deps.ffprobe.is_some();
            let (c, t) = if self.deps_rx.is_some() {
                (theme::SUBTEXT, "● controllo dipendenze…")
            } else if ok {
                (theme::SUCCESS, "● ffmpeg pronto")
            } else {
                (theme::ERROR, "● ffmpeg mancante")
            };
            if ui
                .add(egui::Label::new(egui::RichText::new(t).color(c)).sense(egui::Sense::click()))
                .clicked()
            {
                self.current = None;
            }
        });
    }

    fn home(&mut self, ui: &mut egui::Ui) {
        ui.heading("Benvenuto");
        theme::hint(
            ui,
            "Tutti gli strumenti in un'unica applicazione. Scegli un modulo a sinistra; i file si possono trascinare direttamente sulla finestra.",
        );
        ui.add_space(8.0);
        theme::section(ui, "Dipendenze");
        let mut recheck = false;
        theme::card(ui, |ui| {
            egui::Grid::new("deps")
                .num_columns(3)
                .spacing([16.0, 10.0])
                .show(ui, |ui| {
                    let row = |ui: &mut egui::Ui, name: &str, p: &Option<PathBuf>, why: &str| {
                        ui.label(egui::RichText::new(name).strong());
                        match p {
                            Some(p) => {
                                ui.colored_label(theme::SUCCESS, format!("✔ {}", p.display()))
                            }
                            None => ui.colored_label(theme::ERROR, "✖ non trovato"),
                        };
                        theme::hint(ui, why);
                        ui.end_row();
                    };
                    row(
                        ui,
                        "ffmpeg",
                        &self.deps.ffmpeg,
                        "necessario per quasi tutti i moduli",
                    );
                    row(ui, "ffprobe", &self.deps.ffprobe, "incluso in ffmpeg");
                    row(
                        ui,
                        "Modello colorizzazione",
                        &self.deps.model,
                        "solo per «Colorizza»",
                    );
                });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if self.deps.ffmpeg.is_none() {
                    if theme::accent_button(ui, "⬇ Installa ffmpeg (winget)").on_hover_text("Apre una console ed esegue: winget install Gyan.FFmpeg").clicked() {
                        let _ = proc::open_in_console("winget install -e --id Gyan.FFmpeg --accept-source-agreements --accept-package-agreements");
                    }
                    ui.hyperlink_to("oppure scaricalo a mano", "https://www.gyan.dev/ffmpeg/builds/");
                    theme::hint(ui, "Finita l'installazione premi «Ricontrolla».");
                }
                if ui.button("📂 Scegli file modello (.onnx)…").clicked() {
                    if let Some(p) = crate::widgets::pick_file("Modello di colorizzazione", "ONNX", &["onnx"]) {
                        self.settings.model_path = Some(p);
                        recheck = true;
                    }
                }
                if ui.button("⟳ Ricontrolla").clicked() {
                    recheck = true;
                }
            });
            theme::hint(
                ui,
                &format!(
                    "ffmpeg viene cercato accanto all'eseguibile (anche in ffmpeg\\bin), nel PATH e nelle cartelle di winget. \
                 Il modello in «models\\{}» accanto all'exe.",
                    deps::MODEL_FILE
                ),
            );
        });
        if recheck {
            self.refresh_deps(ui.ctx());
        }
        theme::section(ui, "Moduli");
        theme::card(ui, |ui| {
            egui::Grid::new("mods")
                .num_columns(2)
                .spacing([16.0, 8.0])
                .show(ui, |ui| {
                    for i in 0..self.tools.len() {
                        let t = &self.tools[i];
                        if ui.link(format!("{}  {}", t.icon(), t.name())).clicked() {
                            self.current = Some(i);
                        }
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(t.description()).color(theme::SUBTEXT),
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
        if let Some(rx) = &self.deps_rx {
            if let Ok(d) = rx.try_recv() {
                self.deps = d;
                self.deps_rx = None;
            }
        }
        // File trascinati sulla finestra -> modulo aperto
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

        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(230.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::symmetric(10, 0)),
            )
            .show(ui, |ui| self.sidebar(ui));

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin::symmetric(22, 16)),
            )
            .show(ui, |ui| match self.current {
                None => {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.home(ui));
                }
                Some(i) => {
                    let missing = self.missing(self.tools[i].needs());
                    let t = &mut self.tools[i];
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("{}  {}", t.icon(), t.name()))
                                .size(22.0)
                                .strong()
                                .color(theme::ACCENT2),
                        );
                    });
                    theme::hint(ui, t.description());
                    if !missing.is_empty() && self.deps_rx.is_none() {
                        ui.add_space(4.0);
                        egui::Frame::new()
                            .fill(theme::WARNING)
                            .corner_radius(6)
                            .inner_margin(8)
                            .show(ui, |ui| {
                                ui.colored_label(
                                    egui::Color32::BLACK,
                                    format!(
                                        "⚠ Manca: {}. Vai su «Home e dipendenze» per installarlo.",
                                        missing.join(", ")
                                    ),
                                );
                            });
                    }
                    ui.add_space(8.0);
                    let env = Env {
                        deps: &self.deps,
                        ctx: &ctx,
                    };
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            t.ui(ui, &env);
                            ui.add_space(30.0);
                        });
                }
            });
        self.settings.last_tool = self.current.map(|i| self.tools[i].id().to_string());
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}
