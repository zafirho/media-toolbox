//! HAR extractor: saves the files contained in a HAR archive (network recording made by the browser),
//! with preview, filters by type and choice of single files.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use base64::Engine;

use crate::core::job::{Job, fmt_size};
use crate::theme;
use crate::tr;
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
    ("Images", &["image/"]),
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
    let data = std::fs::read(path)
        .with_context(|| format!("{} {}", tr!("Cannot read"), path.display()))?;
    let v: serde_json::Value =
        serde_json::from_slice(&data).context(tr!("The file is not a valid HAR (JSON)"))?;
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
        self.load_job.start(tr!("Reading the HAR file…"), move |_| {
            let v = parse_har(&p)?;
            let n = v.len();
            *slot.lock().unwrap() = v;
            Ok(tr!("{n} resources with content", n = n))
        });
    }
    fn visible(&self, e: &Entry) -> bool {
        e.size as f64 >= self.min_kb * 1024.0
            && self.kinds.contains(&kind_of(&e.mime))
            && (self.filter.is_empty()
                || e.url.to_lowercase().contains(&self.filter.to_lowercase()))
    }
}

fn kind_name(i: usize) -> &'static str {
    match i {
        0 => tr!("Images"),
        1 => tr!("Video"),
        2 => tr!("Audio"),
        3 => tr!("Scripts"),
        4 => "CSS",
        5 => "HTML",
        6 => "JSON",
        7 => tr!("Fonts"),
        _ => tr!("Other"),
    }
}

impl Tool for Har {
    fn id(&self) -> &'static str {
        "har"
    }
    fn name(&self) -> &'static str {
        tr!("HAR extractor")
    }
    fn icon(&self) -> &'static str {
        "🌐"
    }
    fn category(&self) -> Category {
        Category::File
    }
    fn description(&self) -> &'static str {
        tr!(
            "Extracts images, videos, scripts and other files from a HAR archive saved with the browser developer tools (Network → Save all as HAR)."
        )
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
        theme::group(ui, tr!("HAR file"), |ui| {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!running, egui::Button::new(tr!("Browse…")))
                    .clicked()
                {
                    if let Some(p) = widgets::pick_file(tr!("Choose a HAR file"), "HAR", &["har"]) {
                        self.load(p);
                    }
                }
                let t = self
                    .file
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| {
                        tr!("none — you can also drag it onto the window").to_string()
                    });
                ui.add(egui::Label::new(t).truncate());
            });
            self.load_job.ui(ui);
        });
        ui.add_space(8.0);
        theme::group(ui, tr!("Filters"), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!("Minimum size"));
                ui.add(
                    egui::DragValue::new(&mut self.min_kb)
                        .range(0.0..=100000.0)
                        .speed(1.0)
                        .suffix(" KB"),
                );
                ui.separator();
                for i in 0..=KINDS.len() {
                    let mut on = self.kinds.contains(&i);
                    if ui.checkbox(&mut on, kind_name(i)).changed() {
                        if on {
                            self.kinds.insert(i);
                        } else {
                            self.kinds.remove(&i);
                        }
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(tr!("Address contains:"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .desired_width(320.0)
                        .hint_text("e.g. .jpg, cdn, video"),
                );
            });
        });
        ui.add_space(8.0);
        let (n_vis, n_sel, bytes) = {
            let mut entries = self.entries.lock().unwrap();
            let vis: Vec<usize> = (0..entries.len())
                .filter(|&i| self.visible(&entries[i]))
                .collect();
            theme::card(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button(tr!("Select all")).clicked() {
                        vis.iter().for_each(|&i| entries[i].selected = true);
                    }
                    if ui.button(tr!("Select none")).clicked() {
                        vis.iter().for_each(|&i| entries[i].selected = false);
                    }
                });
                let p = theme::pal();
                let h = widgets::list_height(ui, 0.4, 220.0);
                egui::Frame::new()
                    .fill(p.bg)
                    .stroke(egui::Stroke::new(1.0, p.border))
                    .corner_radius(6)
                    .inner_margin(6)
                    .show(ui, |ui| {
                        ui.set_min_height(h);
                        ui.set_width(ui.available_width());
                        if vis.is_empty() {
                            widgets::empty_hint(
                                ui,
                                h,
                                tr!("No resource to show. Load a HAR file or relax the filters."),
                            );
                            return;
                        }
                        let row_h = 26.0;
                        egui::ScrollArea::vertical()
                            .max_height(h)
                            .auto_shrink([false, false])
                            .show_rows(ui, row_h, vis.len(), |ui, range| {
                                for &i in &vis[range] {
                                    let e = &mut entries[i];
                                    ui.horizontal(|ui| {
                                        ui.checkbox(&mut e.selected, "");
                                        ui.add_sized(
                                            [80.0, row_h],
                                            egui::Label::new(
                                                egui::RichText::new(fmt_size(e.size as u64))
                                                    .color(p.subtext),
                                            ),
                                        );
                                        ui.add_sized(
                                            [170.0, row_h],
                                            egui::Label::new(
                                                egui::RichText::new(&e.mime).color(p.subtext),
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
            })
        };
        theme::hint(
            ui,
            &tr!(
                "{v} shown, {s} selected ({b})",
                v = n_vis,
                s = n_sel,
                b = fmt_size(bytes as u64)
            ),
        );
    }

    fn footer(&mut self, ui: &mut egui::Ui, _env: &Env) {
        let running = self.job.is_running() || self.load_job.is_running();
        let n_sel = {
            let e = self.entries.lock().unwrap();
            e.iter().filter(|x| self.visible(x) && x.selected).count()
        };
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!running, |ui| {
                widgets::folder_row(ui, tr!("Save to:"), &mut self.dest, tr!("choose a folder"));
                ui.checkbox(
                    &mut self.keep_tree,
                    tr!("Recreate the folder structure (site\\path\\file)"),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let reason = if n_sel == 0 {
                    tr!("Select at least one file")
                } else if self.dest.is_none() {
                    tr!("Choose the destination folder")
                } else {
                    ""
                };
                if theme::primary(
                    ui,
                    &format!("⬇  {}", tr!("Extract")),
                    !running && reason.is_empty(),
                    reason,
                ) {
                    let entries = self.entries.lock().unwrap();
                    let chosen: Vec<Entry> = entries
                        .iter()
                        .filter(|e| self.visible(e) && e.selected)
                        .cloned()
                        .collect();
                    drop(entries);
                    let (dest, tree) = (self.dest.clone().unwrap(), self.keep_tree);
                    self.job.start(tr!("Extracting…"), move |job| {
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
                                        .context("invalid base64")?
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
                                        "✔ {} ({})",
                                        path.display(),
                                        fmt_size(e.size as u64)
                                    ));
                                }
                                Err(er) => {
                                    err += 1;
                                    job.log(format!("✖ {}: {er:#}", e.url));
                                }
                            }
                            job.progress((i + 1) as f32 / chosen.len() as f32);
                        }
                        job.add_output(dest.clone());
                        Ok(tr!("Files saved: {ok}, errors: {err}", ok = ok, err = err))
                    });
                }
            });
        });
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
