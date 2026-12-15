//! Estrattore HAR: salva i file contenuti in un archivio HAR (registrazione di rete del browser).
//! Porting di estrattore_har.py, con anteprima, filtri per tipo e scelta dei singoli file.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use base64::Engine;

use crate::core::job::{Job, fmt_size};
use crate::theme;
use crate::widgets;

use super::{Category, Env, Need, Tool};

#[derive(Clone)]
struct Entry {
    url: String,
    mime: String,
    size: usize,
    base64: bool,
    text: Arc<String>,
    selected: bool,
}

const KINDS: [(&str, &[&str]); 8] = [
    ("Immagini", &["image/"]),
    ("Video", &["video/"]),
    ("Audio", &["audio/"]),
    ("Script", &["javascript", "ecmascript"]),
    ("CSS", &["text/css"]),
    ("HTML", &["text/html"]),
    ("JSON", &["json"]),
    ("Font", &["font", "woff", "otf", "ttf"]),
];

fn kind_of(mime: &str) -> usize {
    KINDS
        .iter()
        .position(|(_, pats)| pats.iter().any(|p| mime.contains(p)))
        .unwrap_or(KINDS.len())
}

fn ext_for(mime: &str) -> &'static str {
    match mime.split(';').next().unwrap_or("").trim() {
        "text/html" => ".html",
        "text/css" => ".css",
        "application/javascript" | "application/x-javascript" | "text/javascript" => ".js",
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/svg+xml" => ".svg",
        "image/avif" => ".avif",
        "application/json" => ".json",
        "video/mp4" => ".mp4",
        "video/webm" => ".webm",
        "audio/mpeg" => ".mp3",
        "audio/mp4" => ".m4a",
        "font/woff2" => ".woff2",
        "font/woff" => ".woff",
        _ => "",
    }
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if r#"\/:*?"<>|"#.contains(c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// Nome file: piatto (come l'originale) oppure dominio\percorso.
fn target_path(dest: &Path, url: &str, mime: &str, keep_tree: bool) -> PathBuf {
    let no_q = url.split(['?', '#']).next().unwrap_or(url);
    let no_proto = no_q.split("://").last().unwrap_or(no_q);
    let mut p = if keep_tree {
        let mut pb = dest.to_path_buf();
        let parts: Vec<&str> = no_proto.split('/').filter(|s| !s.is_empty()).collect();
        for part in &parts {
            pb.push(sanitize(part).chars().take(120).collect::<String>());
        }
        if parts.len() <= 1 {
            pb.push("index");
        }
        pb
    } else {
        let name = sanitize(no_proto);
        let n = name.chars().count();
        dest.join(name.chars().skip(n.saturating_sub(150)).collect::<String>())
    };
    let fname = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let n = fname.chars().count();
    let tail: String = fname.chars().skip(n.saturating_sub(5)).collect();
    if !tail.contains('.') {
        p.set_file_name(format!("{fname}{}", ext_for(mime)));
    }
    // evita sovrascritture
    if p.exists() {
        let stem = p
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let ext = p
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let mut k = 1;
        loop {
            let c = p.with_file_name(format!("{stem}_{k}{ext}"));
            if !c.exists() {
                p = c;
                break;
            }
            k += 1;
        }
    }
    p
}

fn parse_har(path: &Path) -> Result<Vec<Entry>> {
    let data =
        std::fs::read(path).with_context(|| format!("Impossibile leggere {}", path.display()))?;
    let v: serde_json::Value =
        serde_json::from_slice(&data).context("Il file non è un HAR valido (JSON)")?;
    let mut out = Vec::new();
    for e in v["log"]["entries"].as_array().cloned().unwrap_or_default() {
        let c = &e["response"]["content"];
        let text = c["text"].as_str().unwrap_or("");
        if text.is_empty() {
            continue;
        }
        let b64 = c["encoding"].as_str() == Some("base64");
        let size = if b64 { text.len() * 3 / 4 } else { text.len() };
        out.push(Entry {
            url: e["request"]["url"].as_str().unwrap_or("file").to_string(),
            mime: c["mimeType"].as_str().unwrap_or("").to_string(),
            size,
            base64: b64,
            text: Arc::new(text.to_string()),
            selected: true,
        });
    }
    Ok(out)
}

pub struct Har {
    file: Option<PathBuf>,
    entries: Arc<Mutex<Vec<Entry>>>,
    min_kb: f64,
    kinds: HashSet<usize>,
    keep_tree: bool,
    dest: Option<PathBuf>,
    filter: String,
    load_job: Job,
    job: Job,
}

impl Har {
    pub fn new(ctx: &egui::Context) -> Self {
        Har {
            file: None,
            entries: Default::default(),
            min_kb: 5.0,
            kinds: (0..=KINDS.len()).collect(),
            keep_tree: false,
            dest: None,
            filter: String::new(),
            load_job: Job::new(ctx),
            job: Job::new(ctx),
        }
    }
    fn load(&mut self, p: PathBuf) {
        self.file = Some(p.clone());
        let slot = self.entries.clone();
        self.load_job.start("Lettura del file HAR…", move |_| {
            let v = parse_har(&p)?;
            let n = v.len();
            *slot.lock().unwrap() = v;
            Ok(format!("{n} risorse con contenuto"))
        });
    }
    fn visible(&self, e: &Entry) -> bool {
        e.size as f64 >= self.min_kb * 1024.0
            && self.kinds.contains(&kind_of(&e.mime))
            && (self.filter.is_empty()
                || e.url.to_lowercase().contains(&self.filter.to_lowercase()))
    }
}

impl Tool for Har {
    fn id(&self) -> &'static str {
        "har"
    }
    fn name(&self) -> &'static str {
        "Estrattore HAR"
    }
    fn icon(&self) -> &'static str {
        "🌐"
    }
    fn category(&self) -> Category {
        Category::File
    }
    fn description(&self) -> &'static str {
        "Estrae immagini, video, script e altri file da un archivio HAR salvato dagli strumenti per sviluppatori del browser (Rete → Salva tutto come HAR)."
    }
    fn needs(&self) -> &'static [Need] {
        &[]
    }
    fn busy(&self) -> bool {
        self.job.is_running()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        if let Some(p) = paths
            .into_iter()
            .find(|p| crate::core::ffmpeg::has_ext(p, &["har"]))
        {
            self.load(p);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _env: &Env) {
        let running = self.job.is_running() || self.load_job.is_running();
        ui.horizontal(|ui| {
            ui.label("File HAR:");
            ui.add(
                egui::Label::new(
                    self.file
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "nessuno".into()),
                )
                .truncate(),
            );
            if ui
                .add_enabled(!running, egui::Button::new("Scegli…"))
                .clicked()
            {
                if let Some(p) = widgets::pick_file("Seleziona file HAR", "HAR", &["har"]) {
                    self.load(p);
                }
            }
        });
        self.load_job.ui(ui);

        theme::section(ui, "Filtri");
        ui.horizontal_wrapped(|ui| {
            ui.label("Dimensione minima");
            ui.add(
                egui::DragValue::new(&mut self.min_kb)
                    .range(0.0..=100000.0)
                    .speed(1.0)
                    .suffix(" KB"),
            );
            ui.separator();
            for (i, (n, _)) in KINDS.iter().enumerate() {
                let mut on = self.kinds.contains(&i);
                if ui.checkbox(&mut on, *n).changed() {
                    if on {
                        self.kinds.insert(i);
                    } else {
                        self.kinds.remove(&i);
                    }
                }
            }
            let mut on = self.kinds.contains(&KINDS.len());
            if ui.checkbox(&mut on, "Altro").changed() {
                if on {
                    self.kinds.insert(KINDS.len());
                } else {
                    self.kinds.remove(&KINDS.len());
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Cerca nell'indirizzo:");
            ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(260.0));
        });

        let (n_vis, n_sel, bytes) = {
            let mut entries = self.entries.lock().unwrap();
            let vis: Vec<usize> = (0..entries.len())
                .filter(|&i| self.visible(&entries[i]))
                .collect();
            ui.horizontal(|ui| {
                if ui.small_button("Seleziona tutti").clicked() {
                    vis.iter().for_each(|&i| entries[i].selected = true);
                }
                if ui.small_button("Nessuno").clicked() {
                    vis.iter().for_each(|&i| entries[i].selected = false);
                }
            });
            egui::Frame::new()
                .fill(theme::BG)
                .corner_radius(6)
                .inner_margin(6)
                .show(ui, |ui| {
                    ui.set_min_height(200.0);
                    let row_h = 20.0;
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .auto_shrink([false, false])
                        .show_rows(ui, row_h, vis.len(), |ui, range| {
                            for &i in &vis[range] {
                                let e = &mut entries[i];
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut e.selected, "");
                                    ui.add_sized(
                                        [70.0, row_h],
                                        egui::Label::new(
                                            egui::RichText::new(fmt_size(e.size as u64))
                                                .color(theme::SUBTEXT),
                                        ),
                                    );
                                    ui.add_sized(
                                        [150.0, row_h],
                                        egui::Label::new(
                                            egui::RichText::new(&e.mime).color(theme::SUBTEXT),
                                        )
                                        .truncate(),
                                    );
                                    ui.add(egui::Label::new(&e.url).truncate())
                                        .on_hover_text(&e.url);
                                });
                            }
                        });
                });
            let sel: Vec<&Entry> = vis
                .iter()
                .map(|&i| &entries[i])
                .filter(|e| e.selected)
                .collect();
            (
                vis.len(),
                sel.len(),
                sel.iter().map(|e| e.size).sum::<usize>(),
            )
        };
        theme::hint(
            ui,
            &format!(
                "{n_vis} visibili, {n_sel} selezionati ({})",
                fmt_size(bytes as u64)
            ),
        );

        theme::section(ui, "Destinazione");
        widgets::folder_row(ui, "Cartella:", &mut self.dest, "da scegliere");
        ui.checkbox(
            &mut self.keep_tree,
            "Ricrea la struttura delle cartelle (dominio\\percorso\\file)",
        );
        ui.add_space(8.0);
        if theme::primary(
            ui,
            "⬇  Estrai",
            !running && n_sel > 0 && self.dest.is_some(),
        ) {
            let entries = self.entries.lock().unwrap();
            let chosen: Vec<Entry> = entries
                .iter()
                .filter(|e| self.visible(e) && e.selected)
                .cloned()
                .collect();
            drop(entries);
            let (dest, tree) = (self.dest.clone().unwrap(), self.keep_tree);
            self.job.start("Estrazione…", move |job| {
                let (mut ok, mut err) = (0, 0);
                for (i, e) in chosen.iter().enumerate() {
                    job.check()?;
                    let path = target_path(&dest, &e.url, &e.mime, tree);
                    let r = (|| -> Result<()> {
                        if let Some(d) = path.parent() {
                            std::fs::create_dir_all(d)?;
                        }
                        let bytes = if e.base64 {
                            base64::engine::general_purpose::STANDARD
                                .decode(e.text.trim().as_bytes())
                                .context("base64 non valido")?
                        } else {
                            e.text.as_bytes().to_vec()
                        };
                        std::fs::write(&path, bytes)?;
                        Ok(())
                    })();
                    match r {
                        Ok(()) => {
                            ok += 1;
                            job.log(format!(
                                "Estratto: {} ({})",
                                path.display(),
                                fmt_size(e.size as u64)
                            ));
                        }
                        Err(er) => {
                            err += 1;
                            job.log(format!("Errore {}: {er:#}", e.url));
                        }
                    }
                    job.progress((i + 1) as f32 / chosen.len() as f32);
                }
                job.add_output(dest.clone());
                Ok(format!("File salvati: {ok}, errori: {err}"))
            });
        }
        self.job.ui(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        let d = std::env::temp_dir().join("har_test_none");
        let p = target_path(&d, "https://ex.com/a/b/img?x=1", "image/png", false);
        assert_eq!(
            p.file_name().unwrap().to_string_lossy(),
            "ex.com_a_b_img.png"
        );
        let p = target_path(&d, "https://ex.com/a/b/app.js", "text/javascript", true);
        assert!(p.ends_with("ex.com/a/b/app.js") || p.ends_with("ex.com\\a\\b\\app.js"));
    }
}
