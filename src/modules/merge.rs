//! Unisci video e immagini in ordine (porting di unisci_video.py).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::core::ffmpeg::{Ff, IMAGE_EXTS, MediaInfo, VIDEO_EXTS, has_ext, p, s};
use crate::core::job::Job;
use crate::theme;
use crate::widgets;

use super::{Category, Env, Tool};

const DEFAULT_IMG_DUR: f64 = 3.0;
const ROT: [(i32, &str, &str); 4] = [
    (0, "Nessuna", ""),
    (90, "90° orario", "transpose=1"),
    (180, "180°", "vflip,hflip"),
    (270, "90° antiorario", "transpose=2"),
];

#[derive(Clone)]
struct Item {
    path: PathBuf,
    image: bool,
    rot: usize,
    dur: f64,
    selected: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Orient {
    Auto,
    Land,
    Port,
}
#[derive(Clone, Copy, PartialEq)]
enum Vol {
    Off,
    Clean,
    Strong,
}

pub struct Merge {
    items: Vec<Item>,
    orient: Orient,
    vol: Vol,
    out: Option<PathBuf>,
    job: Job,
    bulk_dur: f64,
}

impl Merge {
    pub fn new(ctx: &egui::Context) -> Self {
        Merge {
            items: vec![],
            orient: Orient::Auto,
            vol: Vol::Off,
            out: None,
            job: Job::new(ctx),
            bulk_dur: DEFAULT_IMG_DUR,
        }
    }
    fn add(&mut self, paths: Vec<PathBuf>) {
        let mut paths: Vec<PathBuf> = paths
            .into_iter()
            .flat_map(|p| {
                if p.is_dir() {
                    widgets::scan_dir(&p, &[], false)
                } else {
                    vec![p]
                }
            })
            .filter(|p| has_ext(p, VIDEO_EXTS) || has_ext(p, IMAGE_EXTS))
            .collect();
        paths.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
        for p in paths {
            if !self.items.iter().any(|i| i.path == p) {
                let image = has_ext(&p, IMAGE_EXTS);
                self.items.push(Item {
                    path: p,
                    image,
                    rot: 0,
                    dur: DEFAULT_IMG_DUR,
                    selected: false,
                });
            }
        }
    }
}

fn file_time(p: &Path) -> std::time::SystemTime {
    std::fs::metadata(p)
        .map(|m| {
            let c = m.created().unwrap_or(std::time::UNIX_EPOCH);
            let mo = m.modified().unwrap_or(std::time::UNIX_EPOCH);
            c.min(mo)
        })
        .unwrap_or(std::time::UNIX_EPOCH)
}

impl Tool for Merge {
    fn id(&self) -> &'static str {
        "merge"
    }
    fn name(&self) -> &'static str {
        "Unisci video e foto"
    }
    fn icon(&self) -> &'static str {
        "🎞"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        "Unisce video e immagini in un unico filmato, nell'ordine scelto, con rotazione, durata delle foto, formato orizzontale/verticale e volume equilibrato."
    }
    fn busy(&self) -> bool {
        self.job.is_running()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        if !self.job.is_running() {
            self.add(paths);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal_wrapped(|ui| {
                if theme::accent_button(ui, "＋ Video").clicked() {
                    let v = widgets::pick_files("Seleziona video", "Video", VIDEO_EXTS);
                    self.add(v);
                }
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("🖼 Immagini").color(egui::Color32::BLACK),
                        )
                        .fill(theme::INFO),
                    )
                    .clicked()
                {
                    let v = widgets::pick_files("Seleziona immagini", "Immagini", IMAGE_EXTS);
                    self.add(v);
                }
                if ui.button("📅 Ordina per data").clicked() {
                    self.items.sort_by_key(|i| file_time(&i.path));
                }
                if ui.button("🔤 Ordina per nome").clicked() {
                    self.items.sort_by_key(|i| {
                        i.path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_lowercase())
                    });
                }
                if ui.button("Svuota").clicked() {
                    self.items.clear();
                }
                theme::hint(ui, "Ctrl+clic sulle caselle per selezionare più elementi");
            });

            // Modifica di gruppo
            let nsel = self.items.iter().filter(|i| i.selected).count();
            if nsel > 0 {
                theme::card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{nsel} selezionati:"));
                        for (k, (_, name, _)) in ROT.iter().enumerate() {
                            if ui.button(format!("↻ {name}")).clicked() {
                                self.items
                                    .iter_mut()
                                    .filter(|i| i.selected)
                                    .for_each(|i| i.rot = k);
                            }
                        }
                        ui.separator();
                        ui.add(
                            egui::DragValue::new(&mut self.bulk_dur)
                                .range(0.5..=600.0)
                                .speed(0.5)
                                .suffix(" s"),
                        );
                        if ui.button("Durata alle foto").clicked() {
                            let d = self.bulk_dur;
                            self.items
                                .iter_mut()
                                .filter(|i| i.selected && i.image)
                                .for_each(|i| i.dur = d);
                        }
                        ui.separator();
                        if ui.button("✕ Rimuovi").clicked() {
                            self.items.retain(|i| !i.selected);
                        }
                        if ui.button("Deseleziona").clicked() {
                            self.items.iter_mut().for_each(|i| i.selected = false);
                        }
                    });
                });
            }

            egui::Frame::new()
                .fill(theme::BG)
                .corner_radius(6)
                .inner_margin(6)
                .show(ui, |ui| {
                    ui.set_min_height(260.0);
                    if self.items.is_empty() {
                        widgets::empty_hint(
                            ui,
                            248.0,
                            "Aggiungi video e immagini, o trascinali qui.",
                        );
                        return;
                    }
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let mut action: Option<(usize, i32)> = None;
                            let n = self.items.len();
                            egui::Grid::new("merge_items")
                                .num_columns(6)
                                .striped(true)
                                .spacing([10.0, 4.0])
                                .show(ui, |ui| {
                                    for (i, it) in self.items.iter_mut().enumerate() {
                                        let name = it
                                            .path
                                            .file_name()
                                            .unwrap_or_default()
                                            .to_string_lossy()
                                            .into_owned();
                                        ui.checkbox(&mut it.selected, format!("{:02}", i + 1));
                                        let col = if it.rot != 0 {
                                            theme::WARNING
                                        } else if it.image {
                                            theme::INFO
                                        } else {
                                            theme::TEXT
                                        };
                                        ui.horizontal(|ui| {
                                            ui.set_width(300.0);
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(format!(
                                                        "{} {name}",
                                                        if it.image { "🖼" } else { "▶" }
                                                    ))
                                                    .color(col),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(it.path.display().to_string());
                                        });
                                        if it.image {
                                            ui.add(
                                                egui::DragValue::new(&mut it.dur)
                                                    .range(0.5..=600.0)
                                                    .speed(0.1)
                                                    .suffix(" s"),
                                            );
                                        } else {
                                            ui.label("—");
                                        }
                                        egui::ComboBox::from_id_salt(("rot", i))
                                            .width(120.0)
                                            .selected_text(ROT[it.rot].1)
                                            .show_ui(ui, |ui| {
                                                for (k, (_, nm, _)) in ROT.iter().enumerate() {
                                                    ui.selectable_value(&mut it.rot, k, *nm);
                                                }
                                            });
                                        let dt: chrono::DateTime<chrono::Local> =
                                            file_time(&it.path).into();
                                        ui.label(
                                            egui::RichText::new(
                                                dt.format("%Y-%m-%d %H:%M").to_string(),
                                            )
                                            .color(theme::SUBTEXT),
                                        );
                                        ui.horizontal(|ui| {
                                            if ui
                                                .add_enabled(i > 0, egui::Button::new("↑").small())
                                                .clicked()
                                            {
                                                action = Some((i, -1));
                                            }
                                            if ui
                                                .add_enabled(
                                                    i + 1 < n,
                                                    egui::Button::new("↓").small(),
                                                )
                                                .clicked()
                                            {
                                                action = Some((i, 1));
                                            }
                                            if ui.small_button("✕").clicked() {
                                                action = Some((i, 0));
                                            }
                                        });
                                        ui.end_row();
                                    }
                                });
                            match action {
                                Some((i, 0)) => {
                                    self.items.remove(i);
                                }
                                Some((i, d)) => {
                                    self.items.swap(i, (i as i32 + d) as usize);
                                }
                                None => {}
                            }
                        });
                });

            theme::section(ui, "Uscita");
            egui::Grid::new("merge_opts")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Formato");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.orient, Orient::Auto, "Automatico");
                        ui.radio_value(&mut self.orient, Orient::Land, "Orizzontale");
                        ui.radio_value(&mut self.orient, Orient::Port, "Verticale");
                        theme::hint(
                            ui,
                            "(auto = orizzontale se c'è almeno un video orizzontale)",
                        );
                    });
                    ui.end_row();
                    ui.label("Volume audio");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.vol, Vol::Off, "Originale (consigliato)");
                        ui.radio_value(&mut self.vol, Vol::Clean, "Equilibra (pulito)");
                        ui.radio_value(&mut self.vol, Vol::Strong, "Forte (compresso)");
                    });
                    ui.end_row();
                    ui.label("File di uscita");
                    ui.horizontal(|ui| {
                        let t = self
                            .out
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "non scelto".into());
                        ui.add(egui::Label::new(t).truncate());
                        if ui.button("Salva come…").clicked() {
                            if let Some(p) = widgets::save_file(
                                "Salva come",
                                "unito.mp4",
                                "Video",
                                &["mp4", "mkv"],
                            ) {
                                self.out = Some(p);
                            }
                        }
                    });
                    ui.end_row();
                });
        });
        ui.add_space(8.0);
        let can =
            !running && self.items.len() >= 2 && self.out.is_some() && env.deps.ff().is_some();
        if theme::primary(ui, "▶  Unisci tutto", can) {
            self.start(env);
        }
        if self.items.len() < 2 {
            theme::hint(ui, "Servono almeno 2 elementi.");
        }
        self.job.ui(ui);
    }
}

// ─── Audio ──────────────────────────────────────────────────────────

struct VolCfg {
    target: f64,
    max_gain: f64,
    compress: bool,
}
const HP: &str = "highpass=f=70";
const COMP: &str = "acompressor=threshold=0.0794:ratio=3:attack=8:release=250";

fn measure_loudness(
    ff: &Ff,
    path: &Path,
    a_idx: usize,
    target: f64,
    pre: &str,
) -> Option<(f64, f64)> {
    let chain = format!("{pre},loudnorm=I={target}:TP=-1.5:LRA=11:print_format=json");
    let args = vec![
        s("-nostats"),
        s("-i"),
        p(path),
        s("-map"),
        format!("0:a:{a_idx}"),
        s("-af"),
        chain,
        s("-vn"),
        s("-f"),
        s("null"),
        s("-"),
    ];
    let (_, _, err) = ff.exec(&args).ok()?;
    let start = err.rfind('{')?;
    let end = err[start..].find('}')? + start + 1;
    let v: serde_json::Value = serde_json::from_str(&err[start..end]).ok()?;
    let i = v["input_i"].as_str()?.parse::<f64>().ok()?;
    let tp = v["input_tp"].as_str()?.parse::<f64>().ok()?;
    if !i.is_finite() || !tp.is_finite() {
        None
    } else {
        Some((i, tp))
    }
}

/// Solo verso l'alto, mai distorsione. Restituisce (filtro, nota).
fn audio_filter(ff: &Ff, path: &Path, a_idx: usize, vol: Vol) -> (Option<String>, String) {
    let cfg = match vol {
        Vol::Off => return (None, "volume originale".into()),
        Vol::Clean => VolCfg {
            target: -20.0,
            max_gain: 9.0,
            compress: false,
        },
        Vol::Strong => VolCfg {
            target: -16.0,
            max_gain: 14.0,
            compress: true,
        },
    };
    let pre = if cfg.compress {
        format!("{HP},{COMP}")
    } else {
        HP.to_string()
    };
    let Some((loud, peak)) = measure_loudness(ff, path, a_idx, cfg.target, &pre) else {
        return (None, "non misurabile (silenzio?): lasciato com'è".into());
    };
    let mut gain = cfg.target - loud;
    if gain <= 0.5 {
        return (None, format!("già abbastanza forte ({loud:.1} LUFS)"));
    }
    gain = gain.min(cfg.max_gain);
    gain = if cfg.compress {
        gain.min(-1.5 - peak + 2.0)
    } else {
        gain.min(-1.5 - peak)
    };
    if gain <= 0.5 {
        return (
            None,
            format!("picchi troppo alti ({peak:.1} dBTP): lasciato com'è"),
        );
    }
    let mut chain = format!("{pre},volume={gain:.2}dB");
    if cfg.compress {
        chain += ",alimiter=limit=0.80:attack=2:release=200:level=0";
    }
    (
        Some(chain),
        format!(
            "{loud:.1} LUFS -> circa {:.1} LUFS (+{gain:.1} dB)",
            loud + gain
        ),
    )
}

/// Se ci sono piu' tracce audio sceglie quella con il volume medio piu' alto.
fn pick_audio_track(ff: &Ff, path: &Path, n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    let mut best = (0, f64::MIN);
    for i in 0..n {
        let args = vec![
            s("-nostats"),
            s("-i"),
            p(path),
            s("-map"),
            format!("0:a:{i}"),
            s("-af"),
            s("volumedetect"),
            s("-vn"),
            s("-f"),
            s("null"),
            s("-"),
        ];
        if let Ok((_, _, err)) = ff.exec(&args) {
            if let Some(pos) = err.find("mean_volume:") {
                let v: String = err[pos + 12..]
                    .trim_start()
                    .chars()
                    .take_while(|c| *c == '-' || *c == '.' || c.is_ascii_digit())
                    .collect();
                if let Ok(v) = v.parse::<f64>() {
                    if v > best.1 {
                        best = (i, v);
                    }
                }
            }
        }
    }
    best.0
}

// ─── Unione ─────────────────────────────────────────────────────────

fn target_resolution(items: &[Item], infos: &[Option<MediaInfo>], orient: Orient) -> (u32, u32) {
    let mut dims = Vec::new();
    for (it, inf) in items.iter().zip(infos) {
        if let (false, Some(i)) = (it.image, inf) {
            let (mut w, mut h) = (i.disp_width, i.disp_height);
            if ROT[it.rot].0 % 180 == 90 {
                std::mem::swap(&mut w, &mut h);
            }
            if w > 0 && h > 0 {
                dims.push((w, h));
            }
        }
    }
    if dims.is_empty() {
        return if orient == Orient::Port {
            (1080, 1920)
        } else {
            (1920, 1080)
        };
    }
    let landscape = match orient {
        Orient::Land => true,
        Orient::Port => false,
        Orient::Auto => dims.iter().any(|(w, h)| w >= h),
    };
    let (l, sh) = dims
        .iter()
        .map(|&(w, h)| (w.max(h), w.min(h)))
        .max_by_key(|(a, b)| a * b)
        .unwrap();
    let (mut tw, mut th) = if landscape { (l, sh) } else { (sh, l) };
    tw += tw % 2;
    th += th % 2;
    (tw, th)
}

impl Merge {
    fn start(&mut self, env: &Env) {
        let Some(ff) = env.deps.ff() else { return };
        let Some(out) = self.out.clone() else { return };
        let items = self.items.clone();
        let (orient, vol) = (self.orient, self.vol);
        self.job.start("Unione in corso…", move |job| {
            run_merge(&ff, job, &items, orient, vol, &out)
        });
    }
}

fn run_merge(
    ff: &Ff,
    job: &Job,
    items: &[Item],
    orient: Orient,
    vol: Vol,
    out: &Path,
) -> Result<String> {
    job.status("Analisi dei file…");
    let infos: Vec<Option<MediaInfo>> = items
        .iter()
        .map(|it| {
            let r = ff.probe(&it.path);
            if let Err(e) = &r {
                job.log(format!("ATTENZIONE {}: {e:#}", it.path.display()));
            }
            r.ok()
        })
        .collect();
    for (it, inf) in items.iter().zip(&infos) {
        if !it.image && inf.as_ref().map(|i| !i.has_video).unwrap_or(true) {
            bail!("{} non contiene un video leggibile", it.path.display());
        }
    }
    let (tw, th) = target_resolution(items, &infos, orient);
    let raw_fps = infos
        .iter()
        .zip(items)
        .filter(|(_, it)| !it.image)
        .filter_map(|(i, _)| i.as_ref().map(|i| i.fps))
        .fold(0.0, f64::max);
    let mut fps = if raw_fps > 0.0 { raw_fps } else { 30.0 };
    for c in [60.0, 50.0, 30.0, 25.0, 24.0] {
        if (fps - c).abs() < 1.0 {
            fps = c;
            break;
        }
    }
    job.log(format!("Formato di uscita: {tw}x{th} @ {fps} fps"));
    let total: f64 = items
        .iter()
        .zip(&infos)
        .map(|(it, i)| {
            if it.image {
                it.dur
            } else {
                i.as_ref().map(|i| i.duration).unwrap_or(0.0)
            }
        })
        .sum();

    let tmp = std::env::temp_dir().join(format!("mediatoolbox_merge_{}", std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    let _cleanup = TempDir(tmp.clone());
    let scale = format!(
        "scale={tw}:{th}:force_original_aspect_ratio=decrease,pad={tw}:{th}:(ow-iw)/2:(oh-ih)/2:black,setsar=1,format=yuv420p"
    );
    let venc = [
        s("-r"),
        format!("{fps}"),
        s("-c:v"),
        s("libx264"),
        s("-crf"),
        s("18"),
        s("-preset"),
        s("fast"),
        s("-pix_fmt"),
        s("yuv420p"),
    ];
    let aenc = [
        s("-c:a"),
        s("aac"),
        s("-ar"),
        s("48000"),
        s("-ac"),
        s("2"),
        s("-b:a"),
        s("192k"),
    ];
    let mut parts = Vec::new();
    let mut done = 0.0;
    for (idx, (it, inf)) in items.iter().zip(&infos).enumerate() {
        job.check()?;
        let name = it
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        job.status(format!("Elaborazione {}/{}: {name}", idx + 1, items.len()));
        let part = tmp.join(format!("part_{idx:03}.mp4"));
        let vf = match ROT[it.rot].2 {
            "" => scale.clone(),
            r => format!("{r},{scale}"),
        };
        let dur;
        let mut a: Vec<String>;
        if it.image {
            dur = it.dur;
            a = vec![
                s("-loop"),
                s("1"),
                s("-t"),
                format!("{dur}"),
                s("-i"),
                p(&it.path),
                s("-f"),
                s("lavfi"),
                s("-t"),
                format!("{dur}"),
                s("-i"),
                s("anullsrc=r=48000:cl=stereo"),
                s("-map"),
                s("0:v:0"),
                s("-map"),
                s("1:a:0"),
                s("-vf"),
                vf,
            ];
            a.extend(venc.clone());
            a.extend(aenc.clone());
            a.extend([s("-shortest"), p(&part)]);
            job.log(format!("{}: immagine {dur} s", idx + 1));
        } else {
            let info = inf.as_ref().unwrap();
            dur = info.duration;
            if info.audio_streams > 0 {
                let ai = pick_audio_track(ff, &it.path, info.audio_streams);
                if vol != Vol::Off {
                    job.status(format!(
                        "Analisi volume {}/{}: {name}",
                        idx + 1,
                        items.len()
                    ));
                }
                let (af, note) = audio_filter(ff, &it.path, ai, vol);
                job.log(format!("{}: {name} — traccia audio {ai}, {note}", idx + 1));
                a = vec![
                    s("-i"),
                    p(&it.path),
                    s("-map"),
                    s("0:v:0"),
                    s("-map"),
                    format!("0:a:{ai}"),
                    s("-vf"),
                    vf,
                ];
                a.extend(venc.clone());
                if let Some(af) = af {
                    a.extend([s("-af"), af]);
                }
                a.extend(aenc.clone());
                a.push(p(&part));
            } else {
                job.log(format!(
                    "{}: {name} — senza audio (aggiungo silenzio)",
                    idx + 1
                ));
                a = vec![
                    s("-i"),
                    p(&it.path),
                    s("-f"),
                    s("lavfi"),
                    s("-i"),
                    s("anullsrc=r=48000:cl=stereo"),
                    s("-map"),
                    s("0:v:0"),
                    s("-map"),
                    s("1:a:0"),
                    s("-vf"),
                    vf,
                ];
                a.extend(venc.clone());
                a.extend(aenc.clone());
                a.extend([s("-shortest"), p(&part)]);
            }
        }
        let base = (0.85 * done / total.max(0.01)) as f32;
        let span = (0.85 * dur / total.max(0.01)) as f32;
        ff.run(&a, job, dur, base, span)
            .with_context(|| format!("Errore su {name}"))?;
        done += dur;
        parts.push(part);
    }

    job.status("Unione finale…");
    let list = tmp.join("lista.txt");
    let body: String = parts
        .iter()
        .map(|p| {
            format!(
                "file '{}'\n",
                p.to_string_lossy()
                    .replace('\\', "/")
                    .replace('\'', "'\\''")
            )
        })
        .collect();
    std::fs::write(&list, body)?;
    // Ricodifica finale: timeline continua anche con parti eterogenee (foto + video)
    let mut a = vec![s("-f"), s("concat"), s("-safe"), s("0"), s("-i"), p(&list)];
    a.extend([
        s("-c:v"),
        s("libx264"),
        s("-crf"),
        s("18"),
        s("-preset"),
        s("fast"),
        s("-pix_fmt"),
        s("yuv420p"),
    ]);
    a.extend(aenc);
    a.extend([s("-movflags"), s("+faststart"), p(out)]);
    ff.run(&a, job, total, 0.85, 0.15)?;
    job.add_output(out.to_path_buf());
    Ok(format!(
        "Salvato {} ({tw}x{th}, {} elementi)",
        out.display(),
        items.len()
    ))
}

/// Cancella la cartella temporanea quando esce dallo scope (anche in caso di errore).
struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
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
    fn merge_real() {
        let Some((ff, d)) = media() else { return };
        let job = Job::new(&egui::Context::default());
        let items = vec![
            Item {
                path: d.join("clip.mp4"),
                image: false,
                rot: 0,
                dur: 0.0,
                selected: false,
            },
            Item {
                path: d.join("photo.png"),
                image: true,
                rot: 1,
                dur: 2.0,
                selected: false,
            },
            Item {
                path: d.join("vert_noaudio.mp4"),
                image: false,
                rot: 0,
                dur: 0.0,
                selected: false,
            },
        ];
        let out = d.join("out_merge.mp4");
        let r = run_merge(&ff, &job, &items, Orient::Auto, Vol::Strong, &out).unwrap();
        println!("{r}");
        let i = ff.probe(&out).unwrap();
        assert_eq!((i.width, i.height), (640, 360));
        assert!((i.duration - 11.0).abs() < 0.3, "durata {}", i.duration);
        assert_eq!(i.audio_streams, 1);
    }
}
