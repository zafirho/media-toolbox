//! Converti e comprimi: unisce comprimi_video.py e converti_video.py (DivX -> MP4 con restauro).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::core::ffmpeg::{VIDEO_EXTS, p, s};
use crate::core::job::{Job, fmt_size};
use crate::theme;
use crate::widgets::{FileList, folder_row};

use super::{Category, Env, Tool};

const PRESETS: [(&str, u32, &str, &str); 4] = [
    (
        "Alta qualità",
        18,
        "Quasi identico all'originale. Ideale per archivio.",
        "~20–40%",
    ),
    (
        "Bilanciata",
        23,
        "Ottimo equilibrio qualità/dimensione.",
        "~50–65%",
    ),
    (
        "Compressione alta",
        28,
        "Qualità buona, file molto più piccoli.",
        "~70–80%",
    ),
    (
        "Massima compressione",
        34,
        "Accettabile per la visione normale.",
        "~85–92%",
    ),
];
const SPEEDS: [&str; 5] = ["veryfast", "faster", "medium", "slow", "slower"];
const HEIGHTS: [(u32, &str); 4] = [
    (0, "Originale"),
    (1080, "max 1080p"),
    (720, "max 720p"),
    (480, "max 480p"),
];

#[derive(Clone, PartialEq)]
enum St {
    Wait,
    Running,
    Done(u64),
    Skipped(String),
    Error(String),
}

#[derive(Clone)]
struct Opts {
    crf: u32,
    hevc: bool,
    speed: usize,
    audio: usize, // 0 copia se possibile, 1 AAC 128k, 2 AAC 192k
    deint: bool,
    denoise: bool,
    sharpen: bool,
    height: usize,
    mkv: bool,
    out_dir: Option<PathBuf>,
    suffix: String,
    skip_existing: bool,
    trash_originals: bool,
}

pub struct Convert {
    list: FileList,
    o: Opts,
    preset: Option<usize>,
    rows: Arc<Mutex<HashMap<PathBuf, St>>>,
    job: Job,
    confirm_trash: bool,
}

impl Convert {
    pub fn new(ctx: &egui::Context) -> Self {
        Convert {
            list: FileList::new(VIDEO_EXTS, "video"),
            o: Opts {
                crf: 23,
                hevc: false,
                speed: 2,
                audio: 0,
                deint: false,
                denoise: false,
                sharpen: false,
                height: 0,
                mkv: false,
                out_dir: None,
                suffix: "_compresso".into(),
                skip_existing: true,
                trash_originals: false,
            },
            preset: Some(1),
            rows: Default::default(),
            job: Job::new(ctx),
            confirm_trash: false,
        }
    }
}

fn filters(o: &Opts) -> Vec<String> {
    let mut f = Vec::new();
    if o.deint {
        f.push("yadif=mode=send_frame:parity=auto".to_string());
    }
    if o.denoise {
        f.push("hqdn3d=1.5:1.5:6:6".into());
    }
    if HEIGHTS[o.height].0 > 0 {
        f.push(format!(
            "scale=w=-2:h='min({},ih)':flags=lanczos",
            HEIGHTS[o.height].0
        ));
    }
    if o.sharpen {
        f.push("unsharp=5:5:0.8:3:3:0.4".into());
    }
    f
}

fn convert_one(
    ff: &crate::core::ffmpeg::Ff,
    job: &Job,
    input: &Path,
    out: &Path,
    o: &Opts,
    base: f32,
    span: f32,
) -> anyhow::Result<()> {
    let info = ff.probe(input)?;
    let mut a = vec![
        s("-i"),
        p(input),
        s("-map"),
        s("0:v:0"),
        s("-map"),
        s("0:a?"),
    ];
    let f = filters(o);
    if !f.is_empty() {
        a.extend([s("-vf"), f.join(",")]);
    }
    if o.hevc {
        a.extend([
            s("-c:v"),
            s("libx265"),
            s("-crf"),
            s((o.crf + 3).min(51)),
            s("-tag:v"),
            s("hvc1"),
        ]);
    } else {
        a.extend([s("-c:v"), s("libx264"), s("-crf"), s(o.crf)]);
    }
    a.extend([
        s("-preset"),
        s(SPEEDS[o.speed]),
        s("-pix_fmt"),
        s("yuv420p"),
    ]);
    let copy_ok =
        o.mkv || ["aac", "mp3", "ac3", "eac3", "alac"].contains(&info.audio_codec.as_str());
    match o.audio {
        0 if copy_ok => a.extend([s("-c:a"), s("copy")]),
        1 => a.extend([s("-c:a"), s("aac"), s("-b:a"), s("128k")]),
        _ => a.extend([s("-c:a"), s("aac"), s("-b:a"), s("192k")]),
    }
    if !o.mkv {
        a.extend([s("-movflags"), s("+faststart")]);
    }
    a.push(p(out));
    let res = ff.run(&a, job, info.duration, base, span);
    if res.is_err() {
        let _ = std::fs::remove_file(out);
    }
    res
}

impl Tool for Convert {
    fn id(&self) -> &'static str {
        "convert"
    }
    fn name(&self) -> &'static str {
        "Converti e comprimi"
    }
    fn icon(&self) -> &'static str {
        "⚙"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        "Riduce il peso dei video (H.264/H.265) e converte vecchi AVI/DivX in MP4, con restauro opzionale (deinterlacciamento, riduzione rumore, nitidezza)."
    }
    fn busy(&self) -> bool {
        self.job.is_running()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        if !self.job.is_running() {
            self.list.add(paths);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        let o = &mut self.o;
        theme::section(ui, "Qualità");
        ui.add_enabled_ui(!running, |ui| {
            ui.columns(2, |cols| {
                for (i, (label, crf, desc, saving)) in PRESETS.iter().enumerate() {
                    theme::card(&mut cols[i % 2], |ui| {
                        if ui
                            .radio(self.preset == Some(i), egui::RichText::new(*label).strong())
                            .clicked()
                        {
                            self.preset = Some(i);
                            o.crf = *crf;
                        }
                        theme::hint(ui, desc);
                        ui.colored_label(theme::SUCCESS, format!("Riduzione stimata: {saving}"));
                    });
                    cols[i % 2].add_space(4.0);
                }
            });
            ui.horizontal(|ui| {
                ui.label("CRF manuale (0 = senza perdita, 51 = pessimo):");
                if ui
                    .add(egui::DragValue::new(&mut o.crf).range(0..=51))
                    .changed()
                {
                    self.preset = PRESETS.iter().position(|p| p.1 == o.crf);
                }
            });
            theme::section(ui, "Opzioni");
            egui::Grid::new("cv_opts")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Codec");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut o.hevc, false, "H.264 (compatibile ovunque)");
                        ui.radio_value(&mut o.hevc, true, "H.265 (più piccolo, più lento)");
                    });
                    ui.end_row();
                    ui.label("Velocità codifica");
                    egui::ComboBox::from_id_salt("cv_speed")
                        .selected_text(SPEEDS[o.speed])
                        .show_ui(ui, |ui| {
                            for (i, sp) in SPEEDS.iter().enumerate() {
                                ui.selectable_value(&mut o.speed, i, *sp);
                            }
                        });
                    ui.end_row();
                    ui.label("Risoluzione");
                    egui::ComboBox::from_id_salt("cv_h")
                        .selected_text(HEIGHTS[o.height].1)
                        .show_ui(ui, |ui| {
                            for (i, (_, l)) in HEIGHTS.iter().enumerate() {
                                ui.selectable_value(&mut o.height, i, *l);
                            }
                        });
                    ui.end_row();
                    ui.label("Audio");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut o.audio, 0, "Copia (se compatibile)");
                        ui.radio_value(&mut o.audio, 1, "AAC 128k");
                        ui.radio_value(&mut o.audio, 2, "AAC 192k");
                    });
                    ui.end_row();
                    ui.label("Contenitore");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut o.mkv, false, "MP4");
                        ui.radio_value(&mut o.mkv, true, "MKV");
                    });
                    ui.end_row();
                    ui.label("Restauro");
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut o.deint, "Deinterlaccia (yadif)");
                        ui.checkbox(&mut o.denoise, "Riduci rumore (hqdn3d)");
                        ui.checkbox(&mut o.sharpen, "Nitidezza (unsharp)");
                        if ui
                            .button("Preset «Vecchi DivX»")
                            .on_hover_text("Le tre correzioni di converti_video.py, CRF 18")
                            .clicked()
                        {
                            o.deint = true;
                            o.denoise = true;
                            o.sharpen = true;
                            o.crf = 18;
                            self.preset = Some(0);
                        }
                    });
                    ui.end_row();
                });
            theme::section(ui, "Destinazione");
            folder_row(
                ui,
                "Cartella:",
                &mut o.out_dir,
                "stessa cartella dell'originale",
            );
            ui.horizontal(|ui| {
                ui.label("Suffisso nome:");
                ui.add(egui::TextEdit::singleline(&mut o.suffix).desired_width(140.0));
                ui.checkbox(&mut o.skip_existing, "Salta se esiste già");
                ui.checkbox(
                    &mut o.trash_originals,
                    "Sposta gli originali nel Cestino dopo il successo",
                );
            });
        });

        theme::section(ui, "File");
        self.list.toolbar(ui, !running);
        let rows = self.rows.lock().unwrap().clone();
        self.list.list(ui, 220.0, |ui, _, path| {
            let before = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            ui.label(egui::RichText::new(fmt_size(before)).color(theme::SUBTEXT));
            match rows.get(path).unwrap_or(&St::Wait) {
                St::Wait => {
                    ui.label(egui::RichText::new("· in attesa").color(theme::SUBTEXT));
                }
                St::Running => {
                    ui.colored_label(theme::WARNING, "⏳ in corso");
                }
                St::Done(after) => {
                    let pct = if before > 0 {
                        100.0 * (1.0 - *after as f64 / before as f64)
                    } else {
                        0.0
                    };
                    ui.colored_label(
                        theme::SUCCESS,
                        format!("✔ {} ({:+.0}%)", fmt_size(*after), -pct),
                    );
                }
                St::Skipped(m) => {
                    ui.label(egui::RichText::new(format!("— {m}")).color(theme::SUBTEXT));
                }
                St::Error(e) => {
                    ui.colored_label(theme::ERROR, "✖ errore").on_hover_text(e);
                }
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let can = !running && !self.list.files.is_empty() && env.deps.ff().is_some();
            if theme::primary(ui, "⚙  Avvia", can) {
                if self.o.trash_originals {
                    self.confirm_trash = true;
                } else {
                    self.start(env);
                }
            }
        });
        if self.confirm_trash {
            egui::Window::new("Conferma").collapsible(false).resizable(false).show(env.ctx, |ui| {
                ui.label("Gli originali convertiti con successo verranno spostati nel Cestino. Continuare?");
                ui.horizontal(|ui| {
                    if ui.button("Sì, procedi").clicked() {
                        self.confirm_trash = false;
                        self.start(env);
                    }
                    if ui.button("Annulla").clicked() {
                        self.confirm_trash = false;
                    }
                });
            });
        }
        self.job.ui(ui);
    }
}

impl Convert {
    fn start(&mut self, env: &Env) {
        let Some(ff) = env.deps.ff() else { return };
        let files = self.list.files.clone();
        let o = self.o.clone();
        let rows = self.rows.clone();
        {
            let mut r = rows.lock().unwrap();
            r.clear();
            for f in &files {
                r.insert(f.clone(), St::Wait);
            }
        }
        self.job.start("Conversione…", move |job| {
            let n = files.len();
            let (mut ok, mut err, mut saved) = (0, 0, 0i64);
            for (i, f) in files.iter().enumerate() {
                job.check()?;
                let ext = if o.mkv { "mkv" } else { "mp4" };
                let dir = o
                    .out_dir
                    .clone()
                    .unwrap_or_else(|| f.parent().map(Path::to_path_buf).unwrap_or_default());
                let stem = f.file_stem().unwrap_or_default().to_string_lossy();
                let target = dir.join(format!("{stem}{}.{ext}", o.suffix));
                if o.skip_existing && target.exists() {
                    rows.lock()
                        .unwrap()
                        .insert(f.clone(), St::Skipped("già esistente".into()));
                    job.log(format!("Saltato (esiste): {}", target.display()));
                    continue;
                }
                let out = crate::core::ffmpeg::sibling(f, &o.suffix, ext, Some(&dir));
                if out == *f {
                    rows.lock()
                        .unwrap()
                        .insert(f.clone(), St::Skipped("stesso nome dell'originale".into()));
                    continue;
                }
                rows.lock().unwrap().insert(f.clone(), St::Running);
                job.status(format!(
                    "[{}/{n}] {}",
                    i + 1,
                    f.file_name().unwrap_or_default().to_string_lossy()
                ));
                match convert_one(&ff, job, f, &out, &o, i as f32 / n as f32, 1.0 / n as f32) {
                    Ok(()) => {
                        let after = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                        let before = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
                        saved += before as i64 - after as i64;
                        rows.lock().unwrap().insert(f.clone(), St::Done(after));
                        job.log(format!(
                            "OK {} -> {} ({} -> {})",
                            f.display(),
                            out.display(),
                            fmt_size(before),
                            fmt_size(after)
                        ));
                        job.add_output(out);
                        ok += 1;
                        if o.trash_originals {
                            if let Err(e) = trash::delete(f) {
                                job.log(format!(
                                    "Impossibile spostare nel Cestino {}: {e}",
                                    f.display()
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        rows.lock()
                            .unwrap()
                            .insert(f.clone(), St::Error(msg.clone()));
                        job.log(format!("ERRORE {}: {msg}", f.display()));
                        if job.cancelled() {
                            return Err(e);
                        }
                        err += 1;
                    }
                }
            }
            let sv = if saved >= 0 {
                format!("risparmiati {}", fmt_size(saved as u64))
            } else {
                format!("aumento di {}", fmt_size((-saved) as u64))
            };
            Ok(format!("{ok} convertiti, {err} errori — {sv}"))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media() -> Option<(crate::core::ffmpeg::Ff, std::path::PathBuf)> {
        let dir = std::path::PathBuf::from(std::env::var("MT_MEDIA").ok()?);
        Some((crate::core::deps::Deps::detect(None).ff()?, dir))
    }

    #[test]
    fn convert_real() {
        let Some((ff, d)) = media() else { return };
        let job = Job::new(&egui::Context::default());
        let o = Opts {
            crf: 30,
            hevc: true,
            speed: 0,
            audio: 0,
            deint: true,
            denoise: true,
            sharpen: true,
            height: 2,
            mkv: false,
            out_dir: None,
            suffix: "_t".into(),
            skip_existing: false,
            trash_originals: false,
        };
        let out = d.join("out_conv.mp4");
        convert_one(&ff, &job, &d.join("clip.mp4"), &out, &o, 0.0, 1.0).unwrap();
        let i = ff.probe(&out).unwrap();
        assert_eq!(i.video_codec, "hevc");
        assert_eq!(i.height, 360);
    }
}
