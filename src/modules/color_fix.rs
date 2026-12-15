//! Diagnosi e correzione dei colori: unisce analisi_colore_video.py e fix_colori_video.py.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use rayon::prelude::*;

use crate::core::ffmpeg::{Ff, MediaInfo, VIDEO_EXTS, p, s};
use crate::core::job::Job;
use crate::theme;
use crate::widgets::{self, FileList};

use super::{Category, Env, Tool};

const POSITIONS: [f64; 7] = [0.05, 0.2, 0.35, 0.5, 0.65, 0.8, 0.95];
const SWAP: &str = "swapuv";
const SHIFT: &str = "lutyuv=u='mod(val+128,256)':v='mod(val+128,256)'";
const INV: &str = "lutyuv=u='255-val':v='255-val'";

const CANDIDATES: [(&str, &[&str]); 8] = [
    ("originale", &[]),
    ("scambio U/V", &[SWAP]),
    ("chroma shift 128", &[SHIFT]),
    ("chroma invertito", &[INV]),
    ("scambio + shift", &[SWAP, SHIFT]),
    ("scambio + invertito", &[SWAP, INV]),
    ("shift + invertito", &[SHIFT, INV]),
    ("bianco e nero", &["format=gray"]),
];

fn chain(i: usize) -> String {
    let mut v = vec!["format=yuv420p"];
    v.extend_from_slice(CANDIDATES[i].1);
    v.push("format=yuv420p");
    v.join(",")
}

#[derive(Clone, Debug)]
struct Row {
    t: f64,
    cuv: f64,
    cyu: f64,
    cyv: f64,
    su: f64,
    sv: f64,
    mu: f64,
    mv: f64,
}

#[derive(Clone, Debug)]
struct Report {
    name: String,
    info: MediaInfo,
    rows: Vec<Row>,
    verdict: (egui::Color32, String),
}

fn stats(a: &[f32]) -> (f64, f64) {
    let n = a.len() as f64;
    let m = a.iter().map(|&x| x as f64).sum::<f64>() / n;
    let v = a.iter().map(|&x| (x as f64 - m).powi(2)).sum::<f64>() / n;
    (m, v.sqrt())
}

fn corr(a: &[f32], b: &[f32]) -> f64 {
    let (ma, sa) = stats(a);
    let (mb, sb) = stats(b);
    if sa < 1e-6 || sb < 1e-6 {
        return f64::NAN;
    }
    let cov = a
        .iter()
        .zip(b)
        .map(|(&x, &y)| (x as f64 - ma) * (y as f64 - mb))
        .sum::<f64>()
        / a.len() as f64;
    cov / (sa * sb)
}

fn frame_yuv(
    ff: &Ff,
    path: &Path,
    t: f64,
    w: usize,
    h: usize,
) -> Option<(Vec<f32>, Vec<f32>, Vec<f32>)> {
    let d = ff.grab_raw(path, t, "", "yuv420p").ok()?;
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let n = w * h + 2 * cw * ch;
    if d.len() < n {
        return None;
    }
    let u: Vec<f32> = d[w * h..w * h + cw * ch]
        .iter()
        .map(|&x| x as f32)
        .collect();
    let v: Vec<f32> = d[w * h + cw * ch..n].iter().map(|&x| x as f32).collect();
    // luminanza ridotta alla dimensione dei canali colore (media 2x2)
    let mut yd = vec![0f32; cw * ch];
    for cy in 0..ch {
        for cx in 0..cw {
            let mut acc = 0.0;
            let mut k = 0.0;
            for dy in 0..2 {
                for dx in 0..2 {
                    let (x, y) = (cx * 2 + dx, cy * 2 + dy);
                    if x < w && y < h {
                        acc += d[y * w + x] as f32;
                        k += 1.0;
                    }
                }
            }
            yd[cy * cw + cx] = acc / k;
        }
    }
    Some((yd, u, v))
}

fn median(mut v: Vec<f64>) -> f64 {
    v.retain(|x| x.is_finite());
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn analyze(ff: &Ff, path: &Path) -> Result<Report> {
    let info = ff.probe(path)?;
    let (w, h) = (info.width as usize, info.height as usize);
    let rows: Vec<Row> = POSITIONS
        .par_iter()
        .filter_map(|&pos| {
            let t = (info.duration * pos).max(0.0);
            let (yd, u, v) = frame_yuv(ff, path, t, w, h)?;
            let (mu, su) = stats(&u);
            let (mv, sv) = stats(&v);
            Some(Row {
                t,
                cuv: corr(&u, &v),
                cyu: corr(&yd, &u),
                cyv: corr(&yd, &v),
                su,
                sv,
                mu,
                mv,
            })
        })
        .collect();
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if rows.is_empty() {
        return Ok(Report {
            name,
            info,
            rows,
            verdict: (
                theme::ERROR,
                "Impossibile leggere fotogrammi da questo file.".into(),
            ),
        });
    }
    let cuv = median(rows.iter().map(|r| r.cuv).collect());
    let su = median(rows.iter().map(|r| r.su).collect());
    let sv = median(rows.iter().map(|r| r.sv).collect());
    let verdict = if cuv.is_nan() || (su < 3.0 && sv < 3.0) {
        (theme::SUBTEXT, "Il video è praticamente senza colore (U e V quasi costanti): è in bianco e nero. Per dargli colore usa «Colorizza».".to_string())
    } else if cuv >= 0.9 {
        (theme::ERROR, "SOSPETTO FORTE: i due canali di colore sono quasi identici tra loro. In un video normale non succede: i dati di colore scritti nel file sono duplicati o errati, quindi i colori originali sono con ogni probabilità PERSI e non recuperabili.".to_string())
    } else if cuv <= -0.9 {
        (theme::WARNING, "I due canali di colore sono uno l'opposto dell'altro: strano, ma potrebbe essere un errore di segno. Prova le correzioni qui sotto.".to_string())
    } else {
        (theme::SUCCESS, "I canali di colore sono indipendenti, come in un video normale. Se i colori appaiono sbagliati è probabilmente correggibile: prova le correzioni qui sotto.".to_string())
    };
    let verdict = (
        verdict.0,
        format!(
            "Mediana: corr U-V = {cuv:.2}, deviazione U = {su:.1}, V = {sv:.1}.\n{}",
            verdict.1
        ),
    );
    Ok(Report {
        name,
        info,
        rows,
        verdict,
    })
}

pub struct ColorFix {
    list: FileList,
    reports: Arc<Mutex<Vec<Report>>>,
    analysis: Job,
    previews: Arc<Mutex<Vec<Option<image::RgbaImage>>>>,
    pv_job: Job,
    tex: Vec<Option<egui::TextureHandle>>,
    tex_for: usize,
    pv_time: f64,
    chosen: Option<usize>,
    job: Job,
}

impl ColorFix {
    pub fn new(ctx: &egui::Context) -> Self {
        ColorFix {
            list: FileList::new(VIDEO_EXTS, "video"),
            reports: Default::default(),
            analysis: Job::new(ctx),
            previews: Default::default(),
            pv_job: Job::new(ctx),
            tex: vec![],
            tex_for: usize::MAX,
            pv_time: 1.0,
            chosen: None,
            job: Job::new(ctx),
        }
    }
}

impl Tool for ColorFix {
    fn id(&self) -> &'static str {
        "color_fix"
    }
    fn name(&self) -> &'static str {
        "Diagnosi e fix colori"
    }
    fn icon(&self) -> &'static str {
        "🎨"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        "Controlla se i dati di colore (canali U/V) sono sani o persi, e prova le correzioni tipiche per video rosa/verdi (scambio, shift, inversione) applicando quella giusta."
    }
    fn busy(&self) -> bool {
        self.job.is_running()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        self.list.add(paths);
    }

    fn ui(&mut self, ui: &mut egui::Ui, env: &Env) {
        let ff = env.deps.ff();
        self.list.toolbar(ui, !self.analysis.is_running());
        let sel_changed = self.list.list(ui, 110.0, |_, _, _| {});
        if sel_changed {
            self.chosen = None;
            self.previews.lock().unwrap().clear();
            self.tex.clear();
        }
        theme::hint(
            ui,
            "Suggerimento: aggiungi anche un video registrato bene con lo stesso dispositivo, per confronto.",
        );

        theme::section(ui, "1. Analisi dei canali colore");
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    ff.is_some() && !self.list.files.is_empty() && !self.analysis.is_running(),
                    egui::Button::new("🔬 Analizza tutti i file"),
                )
                .clicked()
            {
                let (ff, files, out) = (
                    ff.clone().unwrap(),
                    self.list.files.clone(),
                    self.reports.clone(),
                );
                out.lock().unwrap().clear();
                self.analysis.start("Analisi colori…", move |job| {
                    for (i, f) in files.iter().enumerate() {
                        job.check()?;
                        job.status(format!("Analisi {}/{}", i + 1, files.len()));
                        match analyze(&ff, f) {
                            Ok(r) => out.lock().unwrap().push(r),
                            Err(e) => job.log(format!("{}: {e:#}", f.display())),
                        }
                        job.progress((i + 1) as f32 / files.len() as f32);
                    }
                    Ok("Analisi completata.".into())
                });
            }
        });
        self.analysis.ui(ui);
        for r in self.reports.lock().unwrap().iter() {
            theme::card(ui, |ui| {
                ui.label(egui::RichText::new(&r.name).strong());
                theme::hint(
                    ui,
                    &format!(
                        "{}x{}  {}  pix_fmt={}  {}",
                        r.info.width,
                        r.info.height,
                        r.info.video_codec,
                        r.info.pix_fmt,
                        r.info.color_info
                    ),
                );
                egui::Grid::new(("cf", &r.name))
                    .striped(true)
                    .spacing([18.0, 2.0])
                    .show(ui, |ui| {
                        for h in [
                            "tempo", "corr U-V", "corr Y-U", "corr Y-V", "dev. U", "dev. V",
                            "media U", "media V",
                        ] {
                            ui.label(egui::RichText::new(h).color(theme::SUBTEXT));
                        }
                        ui.end_row();
                        for row in &r.rows {
                            ui.monospace(format!("{:.0}s", row.t));
                            for v in [row.cuv, row.cyu, row.cyv] {
                                ui.monospace(if v.is_nan() {
                                    "—".to_string()
                                } else {
                                    format!("{v:.2}")
                                });
                            }
                            ui.monospace(format!("{:.1}", row.su));
                            ui.monospace(format!("{:.1}", row.sv));
                            ui.monospace(format!("{:.0}", row.mu));
                            ui.monospace(format!("{:.0}", row.mv));
                            ui.end_row();
                        }
                    });
                ui.colored_label(r.verdict.0, &r.verdict.1);
            });
        }

        theme::section(ui, "2. Prova le correzioni sul file selezionato");
        let cur = self.list.current().cloned();
        ui.horizontal(|ui| {
            ui.label("Secondo dell'anteprima:");
            ui.add(
                egui::DragValue::new(&mut self.pv_time)
                    .range(0.0..=36000.0)
                    .speed(0.5)
                    .suffix(" s"),
            );
            if ui
                .add_enabled(
                    ff.is_some() && cur.is_some() && !self.pv_job.is_running(),
                    egui::Button::new("🖼 Genera anteprime"),
                )
                .clicked()
            {
                let (ff, f, t, out) = (
                    ff.clone().unwrap(),
                    cur.clone().unwrap(),
                    self.pv_time,
                    self.previews.clone(),
                );
                self.chosen = None;
                self.tex_for = usize::MAX;
                self.pv_job.start("Creo le anteprime…", move |job| {
                    let imgs: Vec<Option<image::RgbaImage>> = (0..CANDIDATES.len())
                        .into_par_iter()
                        .map(|i| {
                            let vf = format!("{},scale=360:-2", chain(i));
                            for sec in [t, 0.0] {
                                if let Ok(im) =
                                    ff.grab_rgba(&[s("-ss"), format!("{sec}"), s("-i"), p(&f)], &vf)
                                {
                                    return Some(im);
                                }
                            }
                            None
                        })
                        .collect();
                    job.check()?;
                    *out.lock().unwrap() = imgs;
                    Ok("Clicca sull'immagine con i colori giusti.".into())
                });
            }
        });
        self.pv_job.ui(ui);
        {
            let pv = self.previews.lock().unwrap();
            if !pv.is_empty() && self.tex_for != pv.len() {
                self.tex = pv
                    .iter()
                    .enumerate()
                    .map(|(i, im)| {
                        im.as_ref()
                            .map(|im| widgets::texture(env.ctx, &format!("cf{i}"), im))
                    })
                    .collect();
                self.tex_for = pv.len();
            }
        }
        if !self.tex.is_empty() {
            let w = (ui.available_width() - 40.0) / 4.0;
            egui::Grid::new("cf_pv").spacing([8.0, 8.0]).show(ui, |ui| {
                for i in 0..self.tex.len() {
                    ui.vertical(|ui| {
                        let sel = self.chosen == Some(i);
                        let title = format!("[{i}] {}", CANDIDATES[i].0);
                        ui.label(
                            egui::RichText::new(title)
                                .color(if sel { theme::ACCENT2 } else { theme::TEXT })
                                .strong(),
                        );
                        let r = match &self.tex[i] {
                            Some(t) => widgets::show_texture(ui, t, w),
                            None => ui.label("non disponibile"),
                        };
                        if sel {
                            ui.painter().rect_stroke(
                                r.rect.expand(2.0),
                                4.0,
                                egui::Stroke::new(3.0, theme::ACCENT2),
                                egui::StrokeKind::Outside,
                            );
                        }
                        if r.clicked() {
                            self.chosen = Some(i);
                        }
                    });
                    if i % 4 == 3 {
                        ui.end_row();
                    }
                }
            });
            theme::hint(
                ui,
                "Se la [0] originale è già corretta il file è a posto: il problema è il lettore (es. VLC con decodifica hardware).",
            );
        }

        ui.add_space(8.0);
        let can = ff.is_some() && cur.is_some() && self.chosen.is_some() && !self.job.is_running();
        if theme::primary(ui, "✔  Applica a tutto il video", can) {
            let (ff, f, n) = (ff.unwrap(), cur.unwrap(), self.chosen.unwrap());
            self.job.start("Correzione colori…", move |job| {
                let info = ff.probe(&f)?;
                let out = crate::core::ffmpeg::sibling(&f, "_corretto", "mp4", None);
                let a = vec![
                    s("-i"),
                    p(&f),
                    s("-map"),
                    s("0:v:0"),
                    s("-map"),
                    s("0:a?"),
                    s("-vf"),
                    chain(n),
                    s("-c:v"),
                    s("libx264"),
                    s("-crf"),
                    s("18"),
                    s("-preset"),
                    s("medium"),
                    s("-pix_fmt"),
                    s("yuv420p"),
                    s("-c:a"),
                    s("aac"),
                    s("-b:a"),
                    s("192k"),
                    s("-movflags"),
                    s("+faststart"),
                    p(&out),
                ];
                ff.run(&a, job, info.duration, 0.0, 1.0)?;
                job.add_output(out.clone());
                Ok(format!("Fatto: {}", out.display()))
            });
        }
        self.job.ui(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn correlation() {
        let a: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let b: Vec<f32> = a.iter().map(|x| 2.0 * x + 1.0).collect();
        let c: Vec<f32> = a.iter().map(|x| -x).collect();
        assert!((corr(&a, &b) - 1.0).abs() < 1e-9);
        assert!((corr(&a, &c) + 1.0).abs() < 1e-9);
        assert!(corr(&a, &vec![3.0; 100]).is_nan());
    }

    fn media() -> Option<(crate::core::ffmpeg::Ff, std::path::PathBuf)> {
        let dir = std::path::PathBuf::from(std::env::var("MT_MEDIA").ok()?);
        Some((crate::core::deps::Deps::detect(None).ff()?, dir))
    }

    #[test]
    fn colors_real() {
        let Some((ff, d)) = media() else { return };
        let r = analyze(&ff, &d.join("clip.mp4")).unwrap();
        println!("{}", r.verdict.1);
        assert_eq!(r.rows.len(), 7);
        let r = analyze(&ff, &d.join("bw_dark.mp4")).unwrap();
        assert!(r.verdict.1.contains("bianco e nero"), "{}", r.verdict.1);
        for i in 0..CANDIDATES.len() {
            ff.grab_rgba(
                &[s("-ss"), s("1"), s("-i"), p(&d.join("clip.mp4"))],
                &format!("{},scale=360:-2", chain(i)),
            )
            .unwrap();
        }
    }
}
