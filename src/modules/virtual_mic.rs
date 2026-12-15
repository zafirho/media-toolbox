//! Microfono virtuale: riproduce un file audio su un dispositivo di uscita (tipicamente
//! «CABLE Input» di VB-Audio), cosi' le app che usano «CABLE Output» come microfono lo sentono.
//! Porting di virtual_mic_player.py con cpal (WASAPI su Windows).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::core::ffmpeg::{AUDIO_EXTS, Ff, VIDEO_EXTS, has_ext, p, s};
use crate::theme;
use crate::widgets;

use super::{Category, Env, Tool};

struct Track {
    data: Vec<f32>,
    channels: usize,
    rate: u32,
}

struct Shared {
    playing: AtomicBool,
    looping: AtomicBool,
    volume: AtomicU32,
    /// posizione in secondi * 1000 (riferimento comune per piu' uscite)
    seek_ms: AtomicUsize,
    seek_req: [AtomicBool; 2],
    ended: AtomicBool,
}

impl Shared {
    fn vol(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }
}

struct Output {
    _stream: cpal::Stream,
    pos: Arc<AtomicUsize>,
    track: Arc<Track>,
}

fn decode(ff: &Ff, path: &std::path::Path, rate: u32, ch: usize) -> Result<Track> {
    let args = vec![
        s("-v"),
        s("error"),
        s("-i"),
        p(path),
        s("-vn"),
        s("-f"),
        s("f32le"),
        s("-ac"),
        s(ch),
        s("-ar"),
        s(rate),
        s("-"),
    ];
    let (ok, out, err) = ff.exec(&args)?;
    if !ok || out.is_empty() {
        bail!(
            "Impossibile decodificare l'audio: {}",
            crate::core::proc::tail(&err, 3)
        );
    }
    let data = out
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    Ok(Track {
        data,
        channels: ch,
        rate,
    })
}

fn output_devices() -> Vec<(String, cpal::Device)> {
    let host = cpal::default_host();
    host.output_devices()
        .map(|it| it.map(|d| (d.to_string(), d)).collect())
        .unwrap_or_default()
}

fn find_device(name: &str) -> Option<cpal::Device> {
    output_devices()
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, d)| d)
}

fn build_stream<T>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    track: Arc<Track>,
    sh: Arc<Shared>,
    pos: Arc<AtomicUsize>,
    main: bool,
    idx: usize,
) -> Result<cpal::Stream>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let ch = cfg.channels as usize;
    let frames = track.data.len() / track.channels;
    let err_fn = |e| eprintln!("[audio] errore stream: {e}");
    let stream = dev.build_output_stream(
        cfg,
        move |out: &mut [T], _| {
            if sh.seek_req[idx].swap(false, Ordering::SeqCst) {
                let ms = sh.seek_ms.load(Ordering::SeqCst);
                pos.store(
                    (ms as u64 * track.rate as u64 / 1000) as usize,
                    Ordering::SeqCst,
                );
            }
            let vol = sh.vol();
            let mut p = pos.load(Ordering::Relaxed);
            for fr in out.chunks_mut(ch) {
                let mut silent = !sh.playing.load(Ordering::Relaxed);
                if !silent && p >= frames {
                    if sh.looping.load(Ordering::Relaxed) {
                        p = 0;
                    } else {
                        if main {
                            sh.playing.store(false, Ordering::Relaxed);
                            sh.ended.store(true, Ordering::Relaxed);
                        }
                        silent = true;
                    }
                }
                for (c, smp) in fr.iter_mut().enumerate() {
                    let v = if silent {
                        0.0
                    } else {
                        track.data[p * track.channels + c.min(track.channels - 1)] * vol
                    };
                    *smp = T::from_sample(v);
                }
                if !silent {
                    p += 1;
                }
            }
            pos.store(p, Ordering::Relaxed);
        },
        err_fn,
        None,
    )?;
    Ok(stream)
}

fn open_output(
    name: &str,
    track: Arc<Track>,
    sh: Arc<Shared>,
    main: bool,
    idx: usize,
) -> Result<Output> {
    let dev = find_device(name).ok_or_else(|| anyhow!("Dispositivo «{name}» non trovato"))?;
    let sup = dev.default_output_config()?;
    let cfg = cpal::StreamConfig {
        channels: track.channels as u16,
        sample_rate: track.rate,
        buffer_size: cpal::BufferSize::Default,
    };
    let pos = Arc::new(AtomicUsize::new(0));
    let st = match sup.sample_format() {
        cpal::SampleFormat::F32 => {
            build_stream::<f32>(&dev, cfg, track.clone(), sh, pos.clone(), main, idx)?
        }
        cpal::SampleFormat::I16 => {
            build_stream::<i16>(&dev, cfg, track.clone(), sh, pos.clone(), main, idx)?
        }
        cpal::SampleFormat::I32 => {
            build_stream::<i32>(&dev, cfg, track.clone(), sh, pos.clone(), main, idx)?
        }
        cpal::SampleFormat::U16 => {
            build_stream::<u16>(&dev, cfg, track.clone(), sh, pos.clone(), main, idx)?
        }
        f => bail!("Formato campioni non supportato: {f:?}"),
    };
    st.play()?;
    Ok(Output {
        _stream: st,
        pos,
        track,
    })
}

/// Configurazione nativa del dispositivo (frequenza, canali).
fn device_format(name: &str) -> Result<(u32, usize)> {
    let dev = find_device(name).ok_or_else(|| anyhow!("Dispositivo «{name}» non trovato"))?;
    let c = dev.default_output_config()?;
    Ok((c.sample_rate(), c.channels() as usize))
}

type Loaded = Result<(Arc<Track>, Option<Arc<Track>>), String>;

pub struct VirtualMic {
    devices: Vec<String>,
    device: String,
    monitor: bool,
    monitor_dev: String,
    file: Option<PathBuf>,
    shared: Arc<Shared>,
    outputs: Vec<Output>,
    loading: Option<Arc<Mutex<Option<Loaded>>>>,
    error: Option<String>,
    volume: f32,
    duration: f64,
    scanned: bool,
}

impl VirtualMic {
    pub fn new(_ctx: &egui::Context) -> Self {
        VirtualMic {
            devices: vec![],
            device: String::new(),
            monitor: false,
            monitor_dev: String::new(),
            file: None,
            shared: Arc::new(Shared {
                playing: AtomicBool::new(false),
                looping: AtomicBool::new(false),
                volume: AtomicU32::new(1.0f32.to_bits()),
                seek_ms: AtomicUsize::new(0),
                seek_req: [AtomicBool::new(false), AtomicBool::new(false)],
                ended: AtomicBool::new(false),
            }),
            outputs: vec![],
            loading: None,
            error: None,
            volume: 1.0,
            duration: 0.0,
            scanned: false,
        }
    }

    fn scan(&mut self) {
        self.devices = output_devices().into_iter().map(|(n, _)| n).collect();
        let default = cpal::default_host()
            .default_output_device()
            .map(|d| d.to_string())
            .unwrap_or_default();
        if !self.devices.contains(&self.device) {
            self.device = self
                .devices
                .iter()
                .find(|n| n.contains("CABLE Input"))
                .cloned()
                .unwrap_or_else(|| default.clone());
        }
        if !self.devices.contains(&self.monitor_dev) {
            self.monitor_dev = self
                .devices
                .iter()
                .find(|n| !n.contains("CABLE"))
                .cloned()
                .unwrap_or(default);
        }
        self.scanned = true;
    }

    fn stop(&mut self) {
        self.shared.playing.store(false, Ordering::SeqCst);
        self.outputs.clear();
    }

    fn start(&mut self, ff: Ff, ctx: &egui::Context) {
        let Some(file) = self.file.clone() else {
            return;
        };
        self.stop();
        self.error = None;
        let slot: Arc<Mutex<Option<Loaded>>> = Default::default();
        self.loading = Some(slot.clone());
        let (dev, mon) = (
            self.device.clone(),
            self.monitor.then(|| self.monitor_dev.clone()),
        );
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = (|| -> Result<_> {
                let (rate, ch) = device_format(&dev)?;
                let main = Arc::new(decode(&ff, &file, rate, ch)?);
                let mon = match mon {
                    Some(m) if m != dev => {
                        let (r2, c2) = device_format(&m)?;
                        Some(if (r2, c2) == (rate, ch) {
                            main.clone()
                        } else {
                            Arc::new(decode(&ff, &file, r2, c2)?)
                        })
                    }
                    _ => None,
                };
                Ok((main, mon))
            })();
            *slot.lock().unwrap() = Some(r.map_err(|e| format!("{e:#}")));
            ctx.request_repaint();
        });
    }

    fn position(&self) -> f64 {
        self.outputs
            .first()
            .map(|o| o.pos.load(Ordering::Relaxed) as f64 / o.track.rate as f64)
            .unwrap_or(0.0)
    }
}

impl Tool for VirtualMic {
    fn id(&self) -> &'static str {
        "virtual_mic"
    }
    fn name(&self) -> &'static str {
        "Microfono virtuale"
    }
    fn icon(&self) -> &'static str {
        "🎙"
    }
    fn category(&self) -> Category {
        Category::Audio
    }
    fn description(&self) -> &'static str {
        "Riproduce un file audio dentro un microfono virtuale (VB-Audio CABLE): nelle app (Discord, Teams, Zoom…) scegli «CABLE Output» come microfono."
    }
    fn busy(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        if let Some(p) = paths
            .into_iter()
            .find(|p| has_ext(p, AUDIO_EXTS) || has_ext(p, VIDEO_EXTS))
        {
            self.file = Some(p);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, env: &Env) {
        if !self.scanned {
            self.scan();
        }
        // caricamento completato -> avvio
        if let Some(slot) = self.loading.clone() {
            let taken = slot.lock().unwrap().take();
            if let Some(r) = taken {
                self.loading = None;
                match r {
                    Ok((main, mon)) => {
                        self.duration =
                            main.data.len() as f64 / main.channels as f64 / main.rate as f64;
                        self.shared.ended.store(false, Ordering::SeqCst);
                        self.shared.playing.store(true, Ordering::SeqCst);
                        let mut outs = Vec::new();
                        match open_output(&self.device, main, self.shared.clone(), true, 0) {
                            Ok(o) => outs.push(o),
                            Err(e) => self.error = Some(format!("{e:#}")),
                        }
                        if let (Some(m), true) = (mon, self.error.is_none()) {
                            match open_output(&self.monitor_dev, m, self.shared.clone(), false, 1) {
                                Ok(o) => outs.push(o),
                                Err(e) => self.error = Some(format!("Ascolto: {e:#}")),
                            }
                        }
                        self.outputs = outs;
                        if self.outputs.is_empty() {
                            self.shared.playing.store(false, Ordering::SeqCst);
                        }
                    }
                    Err(e) => self.error = Some(e),
                }
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        let has_cable = self.devices.iter().any(|d| d.contains("CABLE"));
        if !has_cable {
            egui::Frame::new().fill(theme::WARNING).corner_radius(6).inner_margin(8).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(egui::Color32::BLACK, "⚠ VB-Audio Virtual Cable non trovato. Installalo (gratuito) e riavvia il PC:");
                    ui.hyperlink_to(egui::RichText::new("vb-audio.com/Cable").color(egui::Color32::BLACK).underline(), "https://vb-audio.com/Cable/");
                });
            });
        }
        theme::section(ui, "Dispositivo di uscita");
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("vm_dev")
                .width(420.0)
                .selected_text(&self.device)
                .show_ui(ui, |ui| {
                    for d in &self.devices {
                        ui.selectable_value(&mut self.device, d.clone(), d);
                    }
                });
            if ui.button("⟳ Aggiorna").clicked() {
                self.scan();
            }
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.monitor, "Ascolta anche su");
            ui.add_enabled_ui(self.monitor, |ui| {
                egui::ComboBox::from_id_salt("vm_mon")
                    .width(320.0)
                    .selected_text(&self.monitor_dev)
                    .show_ui(ui, |ui| {
                        for d in &self.devices {
                            ui.selectable_value(&mut self.monitor_dev, d.clone(), d);
                        }
                    });
            });
        });

        theme::section(ui, "File audio");
        let mut f = self.file.clone();
        if widgets::file_row(ui, "File:", &mut f, "Audio", AUDIO_EXTS) {
            self.stop();
        }
        self.file = f;

        ui.add_space(10.0);
        let playing = self.shared.playing.load(Ordering::Relaxed);
        let paused =
            !playing && !self.outputs.is_empty() && !self.shared.ended.load(Ordering::Relaxed);
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                let (c, t) = if self.loading.is_some() {
                    (theme::WARNING, "CARICAMENTO…")
                } else if playing {
                    (theme::SUCCESS, "IN RIPRODUZIONE")
                } else if paused {
                    (theme::WARNING, "IN PAUSA")
                } else {
                    (theme::SUBTEXT, "FERMO")
                };
                ui.label(egui::RichText::new("●").size(20.0).color(c));
                ui.label(egui::RichText::new(t).size(17.0).strong().color(c));
            });
            if !self.outputs.is_empty() && self.duration > 0.0 {
                let mut pos = self.position().min(self.duration);
                let r = ui.add(
                    egui::Slider::new(&mut pos, 0.0..=self.duration)
                        .show_value(false)
                        .trailing_fill(true),
                );
                if r.drag_stopped() || r.clicked() {
                    self.shared
                        .seek_ms
                        .store((pos * 1000.0) as usize, Ordering::SeqCst);
                    for s in &self.shared.seek_req {
                        s.store(true, Ordering::SeqCst);
                    }
                }
                ui.label(format!("{} / {}", mmss(pos), mmss(self.duration)));
                if playing {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(200));
                }
            }
            ui.horizontal(|ui| {
                let can = self.file.is_some()
                    && env.deps.ff().is_some()
                    && self.loading.is_none()
                    && !self.device.is_empty();
                if paused {
                    if theme::primary(ui, "▶  RIPRENDI", true) {
                        self.shared.playing.store(true, Ordering::SeqCst);
                    }
                } else if theme::primary(ui, "▶  PLAY", can && !playing) {
                    self.start(env.deps.ff().unwrap(), env.ctx);
                }
                if ui
                    .add_enabled(
                        playing,
                        egui::Button::new("⏸ PAUSA").min_size(egui::vec2(90.0, 34.0)),
                    )
                    .clicked()
                {
                    self.shared.playing.store(false, Ordering::SeqCst);
                }
                if ui
                    .add_enabled(
                        !self.outputs.is_empty(),
                        egui::Button::new("■ STOP").min_size(egui::vec2(90.0, 34.0)),
                    )
                    .clicked()
                {
                    self.stop();
                }
                if ui
                    .add_enabled(
                        can,
                        egui::Button::new("↺ RIAVVIA").min_size(egui::vec2(90.0, 34.0)),
                    )
                    .clicked()
                {
                    self.start(env.deps.ff().unwrap(), env.ctx);
                }
                let mut lp = self.shared.looping.load(Ordering::Relaxed);
                let label = if lp { "⟳ LOOP ON" } else { "⟳ LOOP OFF" };
                if ui.toggle_value(&mut lp, label).changed() {
                    self.shared.looping.store(lp, Ordering::SeqCst);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Volume");
                if ui
                    .add(
                        egui::Slider::new(&mut self.volume, 0.0..=2.0)
                            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                    )
                    .changed()
                {
                    self.shared
                        .volume
                        .store(self.volume.to_bits(), Ordering::SeqCst);
                }
            });
        });
        if let Some(e) = &self.error {
            ui.colored_label(theme::ERROR, format!("✖ {e}"));
        }
        theme::hint(ui, "Seleziona «CABLE Output» come microfono nelle tue app.");
    }
}

fn mmss(s: f64) -> String {
    format!("{}:{:02}", (s / 60.0) as u64, (s % 60.0) as u64)
}
