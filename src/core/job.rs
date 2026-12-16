//! Background jobs with progress, log and cancellation.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::theme;

#[derive(Default)]
struct State {
    running: bool,
    progress: f32,
    status: String,
    log: Vec<String>,
    result: Option<Result<String, String>>,
    outputs: Vec<PathBuf>,
    started: Option<Instant>,
    speed: String,
}

/// Handle condivisibile tra interfaccia e thread di lavoro.
#[derive(Clone)]
pub struct Job {
    st: Arc<Mutex<State>>,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
}

impl Job {
    pub fn new(ctx: &egui::Context) -> Self {
        Job {
            st: Default::default(),
            cancel: Default::default(),
            ctx: ctx.clone(),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut g)
    }

    /// Avvia `work` in un thread. Il valore Ok(String) e' il messaggio finale.
    pub fn start<F>(&self, title: &str, work: F)
    where
        F: FnOnce(&Job) -> anyhow::Result<String> + Send + 'static,
    {
        if self.is_running() {
            return;
        }
        self.cancel.store(false, Ordering::SeqCst);
        self.with(|s| {
            *s = State {
                running: true,
                status: title.to_string(),
                started: Some(Instant::now()),
                ..Default::default()
            };
        });
        let me = self.clone();
        std::thread::spawn(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&me)));
            let res = match res {
                Ok(Ok(msg)) => Ok(msg),
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(p) => Err(format!(
                    "{}: {}",
                    crate::tr!("Internal error"),
                    p.downcast_ref::<String>()
                        .cloned()
                        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default()
                )),
            };
            let cancelled = me.cancelled();
            me.with(|s| {
                s.running = false;
                s.result = Some(match res {
                    Err(_) if cancelled => Err(crate::tr!("Cancelled.").into()),
                    r => r,
                });
                if matches!(s.result, Some(Ok(_))) {
                    s.progress = 1.0;
                }
            });
            me.ctx.request_repaint();
        });
    }

    pub fn is_running(&self) -> bool {
        self.with(|s| s.running)
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
    /// Errore "Annullato" se l'utente ha premuto Annulla.
    pub fn check(&self) -> anyhow::Result<()> {
        if self.cancelled() {
            anyhow::bail!(crate::tr!("Cancelled."))
        }
        Ok(())
    }
    pub fn progress(&self, p: f32) {
        self.with(|s| s.progress = p.clamp(0.0, 1.0));
        self.ctx.request_repaint();
    }
    pub fn status(&self, msg: impl Into<String>) {
        let m = msg.into();
        self.with(|s| s.status = m);
        self.ctx.request_repaint();
    }
    pub fn log(&self, msg: impl Into<String>) {
        let m = msg.into();
        self.with(|s| {
            s.log.push(m);
            if s.log.len() > 4000 {
                s.log.drain(..1000);
            }
        });
        self.ctx.request_repaint();
    }
    /// Velocita' riportata da ffmpeg (es. "2.3x"), mostrata accanto alla barra.
    pub fn ctx_hint_speed(&self, sp: &str) {
        let sp = sp.to_string();
        self.with(|s| s.speed = sp);
    }
    pub fn add_output(&self, p: PathBuf) {
        self.with(|s| s.outputs.push(p));
    }
    #[allow(dead_code)]
    pub fn last_result(&self) -> Option<Result<String, String>> {
        self.with(|s| s.result.clone())
    }

    /// Progress / result panel (shown in the module's bottom bar).
    pub fn ui(&self, ui: &mut egui::Ui) {
        let (running, progress, status, result, outputs, log_len, elapsed, speed) =
            self.with(|s| {
                (
                    s.running,
                    s.progress,
                    s.status.clone(),
                    s.result.clone(),
                    s.outputs.clone(),
                    s.log.len(),
                    s.started.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0),
                    s.speed.clone(),
                )
            });
        if !running && result.is_none() && log_len == 0 {
            return;
        }
        ui.vertical(|ui| {
            if running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.add(egui::Label::new(egui::RichText::new(&status).strong()).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let b = egui::Button::new(
                            egui::RichText::new(format!("■ {}", crate::tr!("Cancel")))
                                .color(egui::Color32::WHITE),
                        )
                        .fill(theme::error());
                        if ui.add(b).clicked() {
                            self.cancel();
                        }
                    });
                });
                let mut text = format!("{:.1}%", progress * 100.0);
                if progress > 0.01 && elapsed > 3.0 {
                    let rest = elapsed / progress * (1.0 - progress);
                    text += &crate::tr!("  ·  about {t} left", t = fmt_secs(rest as f64));
                }
                if !speed.is_empty() {
                    text += &crate::tr!("  ·  speed {s}", s = speed);
                }
                ui.add(
                    egui::ProgressBar::new(progress)
                        .text(text)
                        .desired_height(22.0),
                );
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
            } else if let Some(r) = &result {
                ui.horizontal_wrapped(|ui| match r {
                    Ok(msg) => {
                        ui.colored_label(
                            theme::success(),
                            egui::RichText::new(format!("✔ {msg}")).strong(),
                        );
                    }
                    Err(msg) => {
                        ui.colored_label(
                            theme::error(),
                            egui::RichText::new(format!("✖ {msg}")).strong(),
                        );
                    }
                });
                if !outputs.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        if let Some(o) = outputs.first() {
                            if o.is_file()
                                && theme::accent_button(ui, &format!("▶ {}", crate::tr!("Open")))
                                    .clicked()
                            {
                                let _ = open::that_detached(o);
                            }
                        }
                        for o in outputs.iter().take(5) {
                            let name = o
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            if ui
                                .button(format!("📂 {name}"))
                                .on_hover_text(crate::tr!("Show in Explorer"))
                                .clicked()
                            {
                                crate::core::proc::reveal(o);
                            }
                        }
                    });
                }
            }
            if log_len > 0 {
                egui::CollapsingHeader::new(crate::tr!("Log ({n} lines)", n = log_len))
                    .id_salt(Arc::as_ptr(&self.st) as usize)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(200.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                let text = self.with(|s| s.log.join("\n"));
                                ui.add(
                                    egui::Label::new(egui::RichText::new(text).monospace()).wrap(),
                                );
                            });
                        if ui.button(crate::tr!("Copy log")).clicked() {
                            let text = self.with(|s| s.log.join("\n"));
                            ui.ctx().copy_text(text);
                        }
                    });
            }
        });
    }
}

pub fn fmt_secs(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

pub fn fmt_size(b: u64) -> String {
    let mut v = b as f64;
    for u in ["B", "KB", "MB", "GB"] {
        if v < 1024.0 {
            return format!("{v:.1} {u}");
        }
        v /= 1024.0;
    }
    format!("{v:.1} TB")
}
