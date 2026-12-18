//! Merge videos and photos into one video.
//!
//! - list reordered by "select, then Move here", arrows and keyboard, with
//!   multi-selection (Ctrl/Shift), Delete, Ctrl+A;
//! - every thumbnail and the large preview are produced with the SAME ffmpeg chain used for
//!   the final render (rotation + fit to the output frame), so what you see is what you get;
//! - render without timeline gaps: every piece gets exactly the same length for audio and video,
//!   constant frame rate and the same colour range, PCM audio in the intermediate files,
//!   then one stream copy + a single AAC encode (this fixes players such as VLC crashing
//!   at the joins or at the end of the file).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use anyhow::{Context, Result, bail};

use crate::core::ffmpeg::{Ff, IMAGE_EXTS, MediaInfo, VIDEO_EXTS, has_ext, p, s};
use crate::core::job::{Job, fmt_secs};
use crate::theme;
use crate::tr;
use crate::widgets;

use super::{Category, Env, Tool};

const DEFAULT_IMG_DUR: f64 = 3.0;
const ROW_H: f32 = 74.0;
const THUMB_W: u32 = 112;

fn rot_filter(rot: u8) -> &'static str {
    match rot % 4 {
        1 => "transpose=1",
        2 => "vflip,hflip",
        3 => "transpose=2",
        _ => "",
    }
}

#[derive(Clone)]
struct Item {
    id: u64,
    path: PathBuf,
    image: bool,
    rot: u8, // quarter turns clockwise
    dur: f64,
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

// ─── Background workers: probe and previews ─────────────────────────

/// How a picture that does not have the shape of the output frame is placed.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Frame {
    /// whole picture, black bars
    Fit,
    /// whole picture, blurred enlarged copy behind it instead of black bars
    Blur,
    /// fills the whole frame, edges cut off
    Fill,
}

/// Output frame settings.
#[derive(Clone, Copy, PartialEq)]
struct Layout {
    orient: Orient,
    /// index in RESOLUTIONS (0 = automatic)
    res: usize,
    photo: Frame,
    video: Frame,
}

/// Short side of the output frame (0 = automatic).
const RESOLUTIONS: [u32; 5] = [0, 720, 1080, 1440, 2160];

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    path: PathBuf,
    rot: u8,
    frame: Frame,
    tw: u32,
    th: u32,
    w: u32,
}

enum Req {
    Probe(PathBuf),
    Thumb { key: Key, t: f64 },
}
enum Res {
    Probe(PathBuf, Option<MediaInfo>),
    Thumb(Key, Option<image::RgbaImage>),
}

struct Workers {
    queue: Arc<(Mutex<VecDeque<Req>>, Condvar)>,
    out: Arc<Mutex<Vec<Res>>>,
    ff: Arc<Mutex<Option<Ff>>>,
}

impl Workers {
    fn new(ctx: &egui::Context) -> Self {
        let w = Workers {
            queue: Default::default(),
            out: Default::default(),
            ff: Default::default(),
        };
        let n = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(2, 4);
        for _ in 0..n {
            let (q, out, ff, ctx) = (w.queue.clone(), w.out.clone(), w.ff.clone(), ctx.clone());
            std::thread::spawn(move || {
                loop {
                    let req = {
                        let (m, cv) = &*q;
                        let mut g = m.lock().unwrap();
                        while g.is_empty() {
                            g = cv.wait(g).unwrap();
                        }
                        g.pop_front().unwrap()
                    };
                    let Some(ff) = ff.lock().unwrap().clone() else {
                        continue;
                    };
                    let res = match req {
                        Req::Probe(path) => Res::Probe(path.clone(), ff.probe(&path).ok()),
                        Req::Thumb { key, t } => {
                            let vf = format!(
                                "{},scale={}:-2:flags=bicubic",
                                fit_chain(key.rot, key.tw, key.th, key.frame),
                                key.w
                            );
                            let mut args = vec![];
                            if t > 0.0 {
                                args.extend([s("-ss"), format!("{t:.2}")]);
                            }
                            args.extend([s("-i"), p(&key.path)]);
                            let img = ff
                                .grab_rgba(&args, &vf)
                                .or_else(|_| ff.grab_rgba(&[s("-i"), p(&key.path)], &vf))
                                .ok();
                            Res::Thumb(key, img)
                        }
                    };
                    out.lock().unwrap().push(res);
                    ctx.request_repaint();
                }
            });
        }
        w
    }
    fn push(&self, r: Req, front: bool) {
        let (m, cv) = &*self.queue;
        let mut g = m.lock().unwrap();
        if front {
            g.push_front(r)
        } else {
            g.push_back(r)
        }
        cv.notify_one();
    }
}

/// Rotation + placement in the output frame (the same chain is used for previews and render).
fn fit_chain(rot: u8, tw: u32, th: u32, frame: Frame) -> String {
    let fit = match frame {
        Frame::Fit => format!(
            "scale={tw}:{th}:force_original_aspect_ratio=decrease:out_range=tv,pad={tw}:{th}:(ow-iw)/2:(oh-ih)/2:black,setsar=1"
        ),
        Frame::Fill => format!(
            "scale={tw}:{th}:force_original_aspect_ratio=increase:out_range=tv,crop={tw}:{th},setsar=1"
        ),
        Frame::Blur => {
            // background blurred at 1/8 size (fast), then enlarged; picture whole on top
            let bw = ((tw / 8).max(64) / 2) * 2;
            let bh = ((th / 8).max(64) / 2) * 2;
            format!(
                "split[mt_a][mt_b];\
                 [mt_a]scale={bw}:{bh}:force_original_aspect_ratio=increase,crop={bw}:{bh},boxblur=10:2,eq=brightness=-0.07:saturation=0.85,scale={tw}:{th}:out_range=tv[mt_bg];\
                 [mt_b]scale={tw}:{th}:force_original_aspect_ratio=decrease:out_range=tv[mt_fg];\
                 [mt_bg][mt_fg]overlay=(W-w)/2:(H-h)/2,setsar=1"
            )
        }
    };
    match rot_filter(rot) {
        "" => fit,
        r => format!("{r},{fit}"),
    }
}

// ─── Module ─────────────────────────────────────────────────────────

pub struct Merge {
    items: Vec<Item>,
    next_id: u64,
    sel: HashSet<u64>,
    focus: Option<u64>,
    anchor: Option<usize>,
    /// row to bring into view after a move
    scroll_to: Option<u64>,
    /// what the last sort did, shown above the list
    sort_note: Option<String>,
    layout: Layout,
    vol: Vol,
    out: Option<PathBuf>,
    job: Job,
    workers: Workers,
    infos: HashMap<PathBuf, Option<MediaInfo>>,
    probing: HashSet<PathBuf>,
    tex: HashMap<Key, Option<egui::TextureHandle>>,
}

impl Merge {
    pub fn new(ctx: &egui::Context) -> Self {
        Merge {
            items: vec![],
            next_id: 1,
            sel: HashSet::new(),
            focus: None,
            anchor: None,
            scroll_to: None,
            sort_note: None,
            layout: Layout { orient: Orient::Auto, res: 0, photo: Frame::Blur, video: Frame::Fit },
            vol: Vol::Off,
            out: None,
            job: Job::new(ctx),
            workers: Workers::new(ctx),
            infos: HashMap::new(),
            probing: HashSet::new(),
            tex: HashMap::new(),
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
                    id: self.next_id,
                    path: p,
                    image,
                    rot: 0,
                    dur: DEFAULT_IMG_DUR,
                });
                self.next_id += 1;
            }
        }
        if self.focus.is_none() {
            self.focus = self.items.first().map(|i| i.id);
        }
    }

    fn info(&self, it: &Item) -> Option<&MediaInfo> {
        self.infos.get(&it.path).and_then(|o| o.as_ref())
    }

    fn duration(&self, it: &Item) -> f64 {
        if it.image {
            it.dur
        } else {
            self.info(it).map(|i| i.duration).unwrap_or(0.0)
        }
    }

    fn frame_of(&self, it: &Item) -> Frame {
        if it.image { self.layout.photo } else { self.layout.video }
    }

    fn canvas(&self) -> (u32, u32) {
        let dims: Vec<(u32, u32)> = self
            .items
            .iter()
            .filter(|it| !it.image)
            .filter_map(|it| {
                let i = self.info(it)?;
                let (mut w, mut h) = (i.disp_width, i.disp_height);
                if it.rot % 2 == 1 {
                    std::mem::swap(&mut w, &mut h);
                }
                (w > 0 && h > 0).then_some((w, h))
            })
            .collect();
        target_resolution(&dims, &self.layout, self.items.iter().any(|i| i.image))
    }

    /// Picks up worker results, starts missing probes / thumbnails.
    fn pump(&mut self, env: &Env, tw: u32, th: u32, big_w: u32) {
        *self.workers.ff.lock().unwrap() = env.deps.ff();
        let results: Vec<Res> = std::mem::take(&mut *self.workers.out.lock().unwrap());
        for r in results {
            match r {
                Res::Probe(path, info) => {
                    self.probing.remove(&path);
                    self.infos.insert(path, info);
                }
                Res::Thumb(key, img) => {
                    let name = format!(
                        "mg_{}_{}_{}_{}_{}",
                        key.path.display(),
                        key.rot,
                        key.tw,
                        key.th,
                        key.w
                    );
                    let t = img.map(|i| widgets::texture(env.ctx, &name, &i));
                    self.tex.insert(key, t);
                }
            }
        }
        if env.deps.ff().is_none() {
            return;
        }
        for it in &self.items {
            if !it.image
                && !self.infos.contains_key(&it.path)
                && self.probing.insert(it.path.clone())
            {
                self.workers.push(Req::Probe(it.path.clone()), false);
            }
        }
        let focus = self.focus;
        for it in &self.items {
            let ready = it.image || self.infos.contains_key(&it.path);
            if !ready {
                continue;
            }
            let t = if it.image {
                0.0
            } else {
                (self.duration(it) * 0.1).min(5.0)
            };
            let mut want = vec![(THUMB_W, false)];
            if Some(it.id) == focus {
                want.push((big_w, true));
            }
            for (w, front) in want {
                let key = Key {
                    path: it.path.clone(),
                    rot: it.rot,
                    frame: self.frame_of(it),
                    tw,
                    th,
                    w,
                };
                if !self.tex.contains_key(&key) {
                    self.tex.insert(key.clone(), None);
                    self.workers.push(Req::Thumb { key, t }, front);
                }
            }
        }
    }

    fn rotate_selected(&mut self, delta: u8) {
        let ids = self.target_ids();
        for it in self.items.iter_mut().filter(|i| ids.contains(&i.id)) {
            it.rot = (it.rot + delta) % 4;
        }
    }

    /// Selected items, or the focused one.
    fn target_ids(&self) -> HashSet<u64> {
        if self.sel.is_empty() {
            self.focus.into_iter().collect()
        } else {
            self.sel.clone()
        }
    }

    fn click_row(&mut self, idx: usize, ctrl: bool, shift: bool) {
        let id = self.items[idx].id;
        if shift {
            let a = self.anchor.unwrap_or(idx);
            let (lo, hi) = (a.min(idx), a.max(idx));
            if !ctrl {
                self.sel.clear();
            }
            for i in lo..=hi {
                self.sel.insert(self.items[i].id);
            }
        } else if ctrl {
            if !self.sel.insert(id) {
                self.sel.remove(&id);
            }
            self.anchor = Some(idx);
        } else {
            self.sel.clear();
            self.sel.insert(id);
            self.anchor = Some(idx);
        }
        self.focus = Some(id);
    }

    /// Moves the dragged items so they start at position `to` (index in the current list).
    fn move_block(&mut self, ids: &[u64], to: usize) {
        let before = self.items[..to.min(self.items.len())]
            .iter()
            .filter(|i| ids.contains(&i.id))
            .count();
        let (moving, mut rest): (Vec<Item>, Vec<Item>) =
            self.items.drain(..).partition(|i| ids.contains(&i.id));
        let at = (to - before).min(rest.len());
        rest.splice(at..at, moving);
        self.items = rest;
    }

    /// Moves the selected items one step up/down, or to the top/bottom.
    fn nudge(&mut self, how: i32) {
        let ids: Vec<u64> = self.items.iter().filter(|i| self.sel.contains(&i.id)).map(|i| i.id).collect();
        if ids.is_empty() {
            return;
        }
        let first = self.items.iter().position(|i| ids.contains(&i.id)).unwrap();
        let last = self.items.iter().rposition(|i| ids.contains(&i.id)).unwrap();
        let n = self.items.len();
        let to = match how {
            -2 => 0,
            2 => n,
            -1 => first.saturating_sub(1),
            _ => (last + 2).min(n),
        };
        self.move_block(&ids, to);
        self.scroll_to = Some(if how < 0 { ids[0] } else { *ids.last().unwrap() });
    }

    /// The selected items take the place of row `target`.
    fn move_to(&mut self, target: usize) {
        let ids: Vec<u64> = self.items.iter().filter(|i| self.sel.contains(&i.id)).map(|i| i.id).collect();
        let Some(first) = self.items.iter().position(|i| ids.contains(&i.id)) else { return };
        let to = if target > first { target + 1 } else { target };
        self.move_block(&ids, to);
        self.scroll_to = ids.first().copied();
    }

    /// Buttons and hint to move the selected files (above list and preview,
    /// so the two columns start at the same height).
    fn move_bar(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal();
        // bar to move the selection
        let has_sel = !self.sel.is_empty();
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(has_sel, |ui| {
                ui.label(tr!("Move:"));
                if ui.button("⏫").on_hover_text(tr!("To the top (Ctrl+↑)")).clicked() {
                    self.nudge(-2);
                }
                if ui.button("▲").on_hover_text(tr!("Up one place (↑)")).clicked() {
                    self.nudge(-1);
                }
                if ui.button("▼").on_hover_text(tr!("Down one place (↓)")).clicked() {
                    self.nudge(1);
                }
                if ui.button("⏬").on_hover_text(tr!("To the bottom (Ctrl+↓)")).clicked() {
                    self.nudge(2);
                }
            });
            let msg = if has_sel {
                tr!("Now click “Move here” on the row where you want it, or use the arrows. Esc = deselect.")
            } else {
                tr!("Click a file to select it, then click “Move here” on the row where you want to put it.")
            };
            ui.label(egui::RichText::new(msg).color(if has_sel { p.accent } else { p.subtext }));
        });
    }

    fn list_ui(&mut self, ui: &mut egui::Ui, height: f32, tw: u32, th: u32) {
        let p = theme::pal();
        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        let has_sel = !self.sel.is_empty();
        egui::Frame::new().fill(p.bg).stroke(egui::Stroke::new(1.0, p.border)).corner_radius(6).inner_margin(4).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(height);
            if self.items.is_empty() {
                widgets::empty_hint(ui, height, tr!("Add videos and photos, or drag them onto the window."));
                return;
            }
            egui::ScrollArea::vertical().id_salt("merge_list").max_height(height).auto_shrink([false, false]).show(ui, |ui| {
                let mut action: Option<(usize, &'static str)> = None;
                let n = self.items.len();
                let scroll_to = self.scroll_to.take();
                for idx in 0..n {
                    let it = self.items[idx].clone();
                    let w = ui.available_width();
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, ROW_H), egui::Sense::click());
                    if scroll_to == Some(it.id) {
                        ui.scroll_to_rect(rect, None);
                    }
                    let selected = self.sel.contains(&it.id);
                    let fill = if selected {
                        p.accent.gamma_multiply(if p.dark { 0.45 } else { 0.22 })
                    } else if resp.hovered() {
                        p.hover
                    } else if idx % 2 == 0 {
                        p.card
                    } else {
                        p.panel
                    };
                    ui.painter().rect_filled(rect.shrink2(egui::vec2(0.0, 1.0)), 6.0, fill);
                    if selected {
                        ui.painter().rect_stroke(rect.shrink(1.0), 6.0, egui::Stroke::new(2.0, p.accent), egui::StrokeKind::Inside);
                    }
                    // row contents (registered after the background: buttons stay clickable)
                    let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(8.0, 5.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
                    // texts must not catch the click meant for the row
                    cui.style_mut().interaction.selectable_labels = false;
                    cui.label(egui::RichText::new(format!("{:>2}", idx + 1)).size(18.0).strong().color(if selected { p.accent } else { p.subtext }));
                    let key = Key { path: it.path.clone(), rot: it.rot, frame: self.frame_of(&it), tw, th, w: THUMB_W };
                    let th_h = 63.0;
                    let th_w = th_h * tw as f32 / th as f32;
                    match self.tex.get(&key).and_then(|t| t.as_ref()) {
                        Some(t) => { cui.add(egui::Image::new((t.id(), egui::vec2(th_w, th_h)))); }
                        None => {
                            let (r, _) = cui.allocate_exact_size(egui::vec2(th_w, th_h), egui::Sense::hover());
                            cui.painter().rect_filled(r, 4.0, p.bg);
                            cui.put(r, egui::Spinner::new());
                        }
                    }
                    let moving_target = has_sel && !selected;
                    let right_w = if moving_target { 140.0 } else { 130.0 };
                    cui.vertical(|ui| {
                        ui.set_width((ui.available_width() - right_w).max(120.0));
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let name = it.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        ui.add(egui::Label::new(egui::RichText::new(name).strong()).truncate().selectable(false)).on_hover_text(it.path.display().to_string());
                        // type, date (and where it comes from)
                        crate::core::fileinfo::info_line(ui, &it.path, 13.0);
                        ui.horizontal(|ui| {
                            if it.image {
                                let mut d = it.dur;
                                ui.label(egui::RichText::new(tr!("on screen")).size(13.0).color(p.subtext));
                                if ui.add(egui::DragValue::new(&mut d).range(0.5..=600.0).speed(0.1).suffix(" s")).on_hover_text(tr!("How long the photo stays on screen")).changed() {
                                    self.items[idx].dur = d;
                                }
                            } else {
                                match self.info(&it) {
                                    Some(i) => {
                                        let audio = if i.audio_streams > 0 { "" } else { tr!(" · no audio") };
                                        ui.label(egui::RichText::new(format!("▶ {} · {}x{}{audio}", fmt_secs(i.duration), i.disp_width, i.disp_height)).size(13.0).color(p.subtext));
                                    }
                                    None if self.infos.contains_key(&it.path) => { ui.colored_label(p.error, tr!("unreadable file")); }
                                    None => { ui.label(egui::RichText::new(tr!("reading…")).size(13.0).color(p.subtext)); }
                                }
                            }
                            if it.rot != 0 {
                                ui.colored_label(p.warning, format!("↻ {}°", it.rot as u32 * 90));
                            }
                        });
                    });
                    cui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !moving_target {
                            if ui.button("✕").on_hover_text(tr!("Remove from the list")).clicked() { action = Some((idx, "del")); }
                            if ui.button("↻").on_hover_text(tr!("Rotate 90° clockwise")).clicked() { action = Some((idx, "cw")); }
                            if ui.button("↺").on_hover_text(tr!("Rotate 90° counter-clockwise")).clicked() { action = Some((idx, "ccw")); }
                        } else {
                            let b = egui::Button::new(egui::RichText::new(format!("⤵ {}", tr!("Move here"))).color(egui::Color32::WHITE).strong())
                                .fill(p.accent);
                            if ui.add(b).on_hover_text(tr!("The selected files take this place; the others shift")).clicked() {
                                action = Some((idx, "here"));
                            }
                        }
                    });
                    if resp.clicked() {
                        action = Some((idx, if ctrl { "ctrl" } else if shift { "shift" } else { "click" }));
                    }
                }
                match action {
                    Some((i, "del")) => {
                        let id = self.items[i].id;
                        self.items.remove(i);
                        self.sel.remove(&id);
                        if self.focus == Some(id) { self.focus = self.items.get(i.min(self.items.len().saturating_sub(1))).map(|x| x.id); }
                    }
                    Some((i, "cw")) => self.items[i].rot = (self.items[i].rot + 1) % 4,
                    Some((i, "ccw")) => self.items[i].rot = (self.items[i].rot + 3) % 4,
                    Some((i, "here")) => self.move_to(i),
                    Some((i, "click")) if self.sel.len() == 1 && self.sel.contains(&self.items[i].id) => {
                        // second click on the selected row: deselect
                        self.sel.clear();
                    }
                    Some((i, m)) => self.click_row(i, m == "ctrl", m == "shift"),
                    None => {}
                }
            });
        });
    }

    /// `same_height`: as tall as the list next to it (wide window).
    fn preview_ui(&mut self, ui: &mut egui::Ui, tw: u32, th: u32, big_w: u32, height: f32, same_height: bool) {
        let p = theme::pal();
        theme::card(ui, |ui| {
            if same_height {
                // list frame: height + 2×4 margin + 2×1 border; card: 2×14 margin + 2×1 border
                ui.set_min_height(height + 10.0 - 30.0);
            }
            ui.label(
                egui::RichText::new(tr!("Preview of the final video"))
                    .size(17.0)
                    .strong()
                    .color(p.accent_text),
            );
            theme::hint(
                ui,
                &tr!(
                    "Output frame {w}×{h}: this is exactly how the selected item will appear.",
                    w = tw,
                    h = th
                ),
            );
            let Some(idx) = self
                .focus
                .and_then(|f| self.items.iter().position(|i| i.id == f))
            else {
                widgets::empty_hint(
                    ui,
                    height * 0.5,
                    tr!("Select an item in the list to see it here."),
                );
                return;
            };
            let it = self.items[idx].clone();
            let key = Key {
                path: it.path.clone(),
                rot: it.rot,
                frame: self.frame_of(&it),
                tw,
                th,
                w: big_w,
            };
            let max_w = ui.available_width();
            let max_h = (height - 170.0).max(160.0);
            let pw = max_w.min(max_h * tw as f32 / th as f32);
            let ph = pw * th as f32 / tw as f32;
            ui.vertical_centered(|ui| match self.tex.get(&key).and_then(|t| t.as_ref()) {
                Some(t) => {
                    ui.add(egui::Image::new((t.id(), egui::vec2(pw, ph))));
                }
                None => {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(pw, ph), egui::Sense::hover());
                    ui.painter().rect_filled(r, 4.0, egui::Color32::BLACK);
                    ui.put(r, egui::Spinner::new().size(32.0));
                }
            });
            ui.add_space(6.0);
            let name = it
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            ui.add(
                egui::Label::new(egui::RichText::new(format!("{}. {name}", idx + 1)).strong())
                    .truncate(),
            );
            let n_target = self.target_ids().len();
            ui.horizontal_wrapped(|ui| {
                let label = if n_target > 1 {
                    tr!("Rotate {n} selected:", n = n_target)
                } else {
                    tr!("Rotate:").to_string()
                };
                ui.label(label);
                if ui.button(format!("↺ {}", tr!("Left"))).clicked() {
                    self.rotate_selected(3);
                }
                if ui.button(format!("↻ {}", tr!("Right"))).clicked() {
                    self.rotate_selected(1);
                }
                if ui.button(format!("↕ {}", tr!("Upside down"))).clicked() {
                    self.rotate_selected(2);
                }
                if ui
                    .add_enabled(it.rot != 0, egui::Button::new(tr!("Reset")))
                    .clicked()
                {
                    let ids = self.target_ids();
                    self.items
                        .iter_mut()
                        .filter(|i| ids.contains(&i.id))
                        .for_each(|i| i.rot = 0);
                }
            });
            if it.image {
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr!("Photo duration:"));
                    let mut d = it.dur;
                    if ui
                        .add(
                            egui::DragValue::new(&mut d)
                                .range(0.5..=600.0)
                                .speed(0.1)
                                .suffix(" s"),
                        )
                        .changed()
                    {
                        let ids = self.target_ids();
                        self.items
                            .iter_mut()
                            .filter(|i| i.image && ids.contains(&i.id))
                            .for_each(|i| i.dur = d);
                    }
                    if ui.button(tr!("Use for all photos")).clicked() {
                        self.items
                            .iter_mut()
                            .filter(|i| i.image)
                            .for_each(|i| i.dur = d);
                    }
                });
            }
        });
    }
}

fn res_label(i: usize) -> String {
    match RESOLUTIONS[i] {
        0 => tr!("Automatic").to_string(),
        720 => "720p (HD)".into(),
        1080 => "1080p (Full HD)".into(),
        1440 => "1440p (2K)".into(),
        _ => "2160p (4K)".into(),
    }
}

impl Tool for Merge {
    fn id(&self) -> &'static str {
        "merge"
    }
    fn name(&self) -> &'static str {
        tr!("Merge videos & photos")
    }
    fn icon(&self) -> &'static str {
        "🎞"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        tr!(
            "Joins videos and photos into a single video in the order you choose, with rotation, photo duration, landscape/portrait output and optional volume levelling."
        )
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
        let (tw, th) = self.canvas();
        let big_w = 960;
        self.pump(env, tw, th, big_w);
        let running = self.job.is_running();

        // keyboard: Delete, Ctrl+A
        if !running && !ui.ctx().egui_wants_keyboard_input() {
            if ui.input(|i| i.key_pressed(egui::Key::Delete)) {
                let ids = self.target_ids();
                self.items.retain(|i| !ids.contains(&i.id));
                self.sel.clear();
                self.focus = self.items.first().map(|i| i.id);
            }
            if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::A)) {
                self.sel = self.items.iter().map(|i| i.id).collect();
            }
            // arrows move the selected files; Ctrl+arrow = to the top/bottom
            let (up, down, c, esc) = ui.input(|i| {
                (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown), i.modifiers.command, i.key_pressed(egui::Key::Escape))
            });
            if up {
                self.nudge(if c { -2 } else { -1 });
            } else if down {
                self.nudge(if c { 2 } else { 1 });
            }
            if esc {
                self.sel.clear();
            }
        }

        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal_wrapped(|ui| {
                if theme::accent_button(ui, &format!("＋ {}", tr!("Add videos…"))).clicked() {
                    let v = widgets::pick_files(tr!("Choose videos"), tr!("Videos"), VIDEO_EXTS);
                    self.add(v);
                }
                if theme::accent_button(ui, &format!("🖼 {}", tr!("Add photos…"))).clicked() {
                    let v = widgets::pick_files(tr!("Choose photos"), tr!("Photos"), IMAGE_EXTS);
                    self.add(v);
                }
                ui.separator();
                if ui
                    .button(format!("📅 {}", tr!("Sort by date")))
                    .on_hover_text(tr!("Oldest first. For each file the date shown under its name is used: date taken (photos) or recording date (videos) from the metadata; when missing, the date of the file."))
                    .clicked()
                {
                    let infos: std::collections::HashMap<PathBuf, crate::core::fileinfo::Info> =
                        self.items.iter().map(|i| (i.path.clone(), crate::core::fileinfo::get_now(&i.path))).collect();
                    self.items.sort_by(|a, b| {
                        let (x, y) = (&infos[&a.path], &infos[&b.path]);
                        x.date.cmp(&y.date).then_with(|| a.path.file_name().cmp(&b.path.file_name()))
                    });
                    let from_file = infos.values().filter(|i| i.src == crate::core::fileinfo::Src::File).count();
                    let meta = infos.len() - from_file;
                    self.sort_note = Some(if from_file == 0 {
                        tr!("Sorted by date, oldest first: all {n} files have the date taken / recording date in their metadata.", n = meta)
                    } else {
                        tr!("Sorted by date, oldest first: {m} files by the date in their metadata, {f} by the date of the file (no metadata, shown in orange: check them).", m = meta, f = from_file)
                    });
                }
                if ui.button(format!("🔤 {}", tr!("Sort by name"))).clicked() {
                    self.items.sort_by_key(|i| i.path.file_name().map(|n| n.to_string_lossy().to_lowercase()));
                    self.sort_note = Some(tr!("Sorted by file name (A→Z).").to_string());
                }
                if ui.button(format!("⇅ {}", tr!("Reverse"))).clicked() {
                    self.items.reverse();
                    self.sort_note = None;
                }
                if ui.add_enabled(!self.items.is_empty(), egui::Button::new(tr!("Clear list"))).clicked() {
                    self.items.clear();
                    self.sel.clear();
                    self.focus = None;
                }
            });
            let total: f64 = self.items.iter().map(|i| self.duration(i)).sum();
            let nsel = self.sel.len();
            let mut info = tr!("{n} items · total {d} · output {w}×{h}", n = self.items.len(), d = fmt_secs(total), w = tw, h = th);
            if nsel > 1 {
                info += &tr!(" · {n} selected", n = nsel);
            }
            theme::hint(ui, &format!("{info}   ·   {}", tr!("Ctrl/Shift+click to select several · Del removes")));
            if let Some(n) = self.sort_note.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(format!("ℹ {n}")).color(theme::pal().info));
                    if ui.small_button("✕").clicked() {
                        self.sort_note = None;
                    }
                });
            }
            ui.add_space(4.0);

            self.move_bar(ui);
            ui.add_space(2.0);
            let height = widgets::list_height(ui, 0.58, 320.0);
            let wide = ui.available_width() >= 950.0;
            if wide {
                let left_w = ui.available_width() * 0.56;
                ui.horizontal_top(|ui| {
                    let td = egui::Layout::top_down(egui::Align::Min);
                    ui.allocate_ui_with_layout(egui::vec2(left_w, height + 10.0), td, |ui| self.list_ui(ui, height, tw, th));
                    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), height + 10.0), td, |ui| self.preview_ui(ui, tw, th, big_w, height, true));
                });
            } else {
                self.list_ui(ui, height, tw, th);
                ui.add_space(8.0);
                self.preview_ui(ui, tw, th, big_w, height, false);
            }

            ui.add_space(8.0);
            theme::group(ui, tr!("Output"), |ui| {
                egui::Grid::new("merge_opts").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    let l = &mut self.layout;
                    ui.label(tr!("Shape"));
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(&mut l.orient, Orient::Auto, tr!("Automatic")).on_hover_text(tr!("Landscape if at least one video is landscape, otherwise portrait"));
                        ui.radio_value(&mut l.orient, Orient::Land, tr!("Landscape"));
                        ui.radio_value(&mut l.orient, Orient::Port, tr!("Portrait"));
                    });
                    ui.end_row();
                    ui.label(tr!("Resolution"));
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt("mg_res").selected_text(res_label(l.res)).show_ui(ui, |ui| {
                            for i in 0..RESOLUTIONS.len() {
                                ui.selectable_value(&mut l.res, i, res_label(i));
                            }
                        });
                        theme::hint(ui, tr!("Automatic = like the largest video, but at least 1080p when there are photos, so they stay sharp"));
                    });
                    ui.end_row();
                    for (label, v, tip) in [(tr!("Photos"), &mut l.photo, tr!("How photos that do not have the shape of the video are placed")),
                                            (tr!("Videos"), &mut l.video, tr!("How videos with a different shape (e.g. vertical in a landscape video) are placed"))] {
                        ui.label(label).on_hover_text(tip);
                        ui.horizontal_wrapped(|ui| {
                            ui.radio_value(v, Frame::Blur, tr!("Blurred background")).on_hover_text(tr!("Whole picture, as large as possible; a blurred copy fills the empty sides instead of black bars"));
                            ui.radio_value(v, Frame::Fit, tr!("Black bars")).on_hover_text(tr!("Whole picture, as large as possible; empty sides are black"));
                            ui.radio_value(v, Frame::Fill, tr!("Fill the frame")).on_hover_text(tr!("No bars: the picture fills everything and the parts that stick out are cut off"));
                        });
                        ui.end_row();
                    }
                    ui.label(tr!("Audio volume"));
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(&mut self.vol, Vol::Off, tr!("Original (recommended)"));
                        ui.radio_value(&mut self.vol, Vol::Clean, tr!("Level (clean)")).on_hover_text(tr!("Raises quiet clips with plain gain, never distorts"));
                        ui.radio_value(&mut self.vol, Vol::Strong, tr!("Loud (compressed)")).on_hover_text(tr!("Light compression and a soft limiter for very quiet clips"));
                    });
                    ui.end_row();
                });
            });
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        let reason = if self.items.len() < 2 {
            tr!("Add at least 2 items")
        } else if self.out.is_none() {
            tr!("Choose the output file first (Save as…)")
        } else if env.deps.ff().is_none() {
            tr!("ffmpeg is missing")
        } else if self.items.iter().any(|i| !i.image && !self.infos.contains_key(&i.path)) {
            tr!("Still reading the files…")
        } else {
            ""
        };
        let mut clicked = false;
        let out = &mut self.out;
        widgets::footer_bar(
            ui,
            200.0,
            |ui| {
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!running, |ui| {
                        if ui.button(format!("💾 {}", tr!("Save as…"))).clicked() {
                            if let Some(p) = widgets::save_file(tr!("Save as"), "merged.mp4", "MP4", &["mp4"]) {
                                *out = Some(p);
                            }
                        }
                    });
                    let t = out.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| tr!("choose where to save the video").to_string());
                    let col = if out.is_some() { theme::text() } else { theme::subtext() };
                    ui.add(egui::Label::new(egui::RichText::new(t).color(col)).truncate());
                });
            },
            |ui| clicked = theme::primary(ui, &format!("▶  {}", tr!("Merge")), !running && reason.is_empty(), reason),
        );
        if clicked {
            self.start(env);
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

/// Only upwards, never distortion. Returns (filter, note).
fn audio_filter(ff: &Ff, path: &Path, a_idx: usize, vol: Vol) -> (Option<String>, String) {
    let cfg = match vol {
        Vol::Off => return (None, tr!("original volume").into()),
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
        return (
            None,
            tr!("cannot be measured (silence?): left as is").into(),
        );
    };
    let mut gain = cfg.target - loud;
    if gain <= 0.5 {
        return (
            None,
            tr!("already loud enough ({l} LUFS)", l = format!("{loud:.1}")),
        );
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
            tr!(
                "peaks too high ({p} dBTP): left as is",
                p = format!("{peak:.1}")
            ),
        );
    }
    let mut chain = format!("{pre},volume={gain:.2}dB");
    if cfg.compress {
        chain += ",alimiter=limit=0.80:attack=2:release=200:level=0";
    }
    (
        Some(chain),
        format!("{loud:.1} LUFS -> {:.1} LUFS (+{gain:.1} dB)", loud + gain),
    )
}

/// With several audio tracks picks the one with the highest mean volume.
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

// ─── Render ─────────────────────────────────────────────────────────

fn even(v: f64) -> u32 {
    ((v / 2.0).round() as u32).max(1) * 2
}

/// Output frame. Automatic: the largest video; with photos at least 1080 on the short side,
/// so photos are not shrunk to the size of a small video.
fn target_resolution(dims: &[(u32, u32)], layout: &Layout, has_photos: bool) -> (u32, u32) {
    let landscape = match layout.orient {
        Orient::Land => true,
        Orient::Port => false,
        Orient::Auto => dims.is_empty() || dims.iter().any(|(w, h)| w >= h),
    };
    // long and short side of the reference shape
    let (l, sh) = dims
        .iter()
        .map(|&(w, h)| (w.max(h), w.min(h)))
        .max_by_key(|(a, b)| a * b)
        .unwrap_or((1920, 1080));
    let ratio = l as f64 / sh.max(1) as f64;
    let short = match RESOLUTIONS[layout.res.min(RESOLUTIONS.len() - 1)] {
        0 if has_photos || dims.is_empty() => sh.max(1080),
        0 => sh,
        n => n,
    };
    let (long, short) = (even(short as f64 * ratio), even(short as f64));
    if landscape { (long, short) } else { (short, long) }
}

impl Merge {
    fn start(&mut self, env: &Env) {
        let Some(ff) = env.deps.ff() else { return };
        let Some(out) = self.out.clone() else { return };
        let items = self.items.clone();
        let infos = self.infos.clone();
        let (layout, vol) = (self.layout, self.vol);
        self.job.start(tr!("Merging…"), move |job| {
            run_merge(&ff, job, &items, &infos, layout, vol, &out)
        });
    }
}

fn run_merge(
    ff: &Ff,
    job: &Job,
    items: &[Item],
    infos: &HashMap<PathBuf, Option<MediaInfo>>,
    layout: Layout,
    vol: Vol,
    out: &Path,
) -> Result<String> {
    job.status(tr!("Reading the files…"));
    let mut info_of: Vec<Option<MediaInfo>> = Vec::new();
    for it in items {
        if it.image {
            info_of.push(None);
            continue;
        }
        let i = match infos.get(&it.path).cloned().flatten() {
            Some(i) => i,
            None => ff.probe(&it.path)?,
        };
        if !i.has_video {
            bail!(
                "{} {}",
                it.path.display(),
                tr!("does not contain a readable video")
            );
        }
        info_of.push(Some(i));
    }
    let dims: Vec<(u32, u32)> = items
        .iter()
        .zip(&info_of)
        .filter_map(|(it, i)| {
            let i = i.as_ref()?;
            Some(if it.rot % 2 == 1 {
                (i.disp_height, i.disp_width)
            } else {
                (i.disp_width, i.disp_height)
            })
        })
        .collect();
    let (tw, th) = target_resolution(&dims, &layout, items.iter().any(|i| i.image));
    let raw_fps = info_of.iter().flatten().map(|i| i.fps).fold(0.0, f64::max);
    let mut fps = if raw_fps > 0.0 { raw_fps } else { 30.0 };
    for c in [60.0, 50.0, 30.0, 25.0, 24.0] {
        if (fps - c).abs() < 1.0 {
            fps = c;
            break;
        }
    }
    let fps = fps.round().max(1.0);
    job.log(format!("{} {tw}x{th} @ {fps} fps", tr!("Output format:")));

    // exact length of every piece, in whole frames
    let seg_durs: Vec<f64> = items
        .iter()
        .zip(&info_of)
        .map(|(it, i)| {
            let d = if it.image {
                it.dur
            } else {
                i.as_ref().map(|i| i.duration).unwrap_or(0.0)
            };
            (d * fps).round().max(1.0) / fps
        })
        .collect();
    let total: f64 = seg_durs.iter().sum();

    let tmp = std::env::temp_dir().join(format!(
        "mediatoolbox_merge_{}_{}",
        std::process::id(),
        chrono::Local::now().timestamp_millis()
    ));
    std::fs::create_dir_all(&tmp)?;
    let _cleanup = TempDir(tmp.clone());
    let venc = [
        s("-c:v"),
        s("libx264"),
        s("-crf"),
        s("17"),
        s("-preset"),
        s("fast"),
        s("-pix_fmt"),
        s("yuv420p"),
        s("-g"),
        s((fps * 2.0) as u32),
        s("-video_track_timescale"),
        s("90000"),
        s("-color_range"),
        s("tv"),
        s("-colorspace"),
        s("bt709"),
        s("-color_primaries"),
        s("bt709"),
        s("-color_trc"),
        s("bt709"),
    ];
    let aenc = [
        s("-c:a"),
        s("pcm_s16le"),
        s("-ar"),
        s("48000"),
        s("-ac"),
        s("2"),
    ];
    let afix = "aresample=48000,aformat=sample_fmts=s16:channel_layouts=stereo,apad";
    let mut parts = Vec::new();
    let mut done = 0.0;
    for (idx, ((it, inf), dur)) in items.iter().zip(&info_of).zip(&seg_durs).enumerate() {
        job.check()?;
        let dur = *dur;
        let name = it
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        job.status(tr!(
            "Preparing {i}/{n}: {name}",
            i = idx + 1,
            n = items.len(),
            name = name
        ));
        let part = tmp.join(format!("part_{idx:04}.mov"));
        // constant frame rate, same range/colours, last frame held if the video track is short
        let vf = format!(
            "{},fps={fps},tpad=stop_mode=clone:stop_duration=5,format=yuv420p",
            fit_chain(it.rot, tw, th, if it.image { layout.photo } else { layout.video })
        );
        let mut a: Vec<String>;
        if it.image {
            a = vec![
                s("-loop"),
                s("1"),
                s("-framerate"),
                s(fps),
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
                s("-af"),
                s(afix),
            ];
            job.log(tr!(
                "{i}: photo, {d} s",
                i = idx + 1,
                d = format!("{dur:.2}")
            ));
        } else {
            let info = inf.as_ref().unwrap();
            if info.audio_streams > 0 {
                let ai = pick_audio_track(ff, &it.path, info.audio_streams);
                if vol != Vol::Off {
                    job.status(tr!(
                        "Measuring volume {i}/{n}: {name}",
                        i = idx + 1,
                        n = items.len(),
                        name = name
                    ));
                }
                let (af, note) = audio_filter(ff, &it.path, ai, vol);
                job.log(format!(
                    "{}: {name} — {} {ai}, {note}",
                    idx + 1,
                    tr!("audio track")
                ));
                let af = match af {
                    Some(f) => format!("{f},{afix}"),
                    None => afix.to_string(),
                };
                a = vec![
                    s("-i"),
                    p(&it.path),
                    s("-map"),
                    s("0:v:0"),
                    s("-map"),
                    format!("0:a:{ai}"),
                    s("-vf"),
                    vf,
                    s("-af"),
                    af,
                ];
            } else {
                job.log(format!(
                    "{}: {name} — {}",
                    idx + 1,
                    tr!("no audio (silence added)")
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
                    s("-af"),
                    s(afix),
                ];
            }
        }
        a.extend(venc.clone());
        a.extend(aenc.clone());
        // same exact length for audio and video: no gaps between pieces
        a.extend([
            s("-t"),
            format!("{dur:.6}"),
            s("-avoid_negative_ts"),
            s("make_zero"),
            p(&part),
        ]);
        let base = (0.9 * done / total.max(0.01)) as f32;
        let span = (0.9 * dur / total.max(0.01)) as f32;
        ff.run(&a, job, dur, base, span)
            .with_context(|| tr!("Error on {name}", name = name))?;
        done += dur;
        parts.push(part);
    }

    job.status(tr!("Joining the pieces…"));
    let list = tmp.join("list.txt");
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
    let a = vec![
        s("-f"),
        s("concat"),
        s("-safe"),
        s("0"),
        s("-i"),
        p(&list),
        s("-map"),
        s("0:v:0"),
        s("-map"),
        s("0:a:0"),
        s("-c:v"),
        s("copy"),
        s("-c:a"),
        s("aac"),
        s("-b:a"),
        s("192k"),
        s("-movflags"),
        s("+faststart"),
        p(out),
    ];
    ff.run(&a, job, total, 0.9, 0.1)?;
    job.add_output(out.to_path_buf());
    Ok(tr!(
        "Saved {f} ({w}×{h}, {n} items, {d})",
        f = out.display(),
        w = tw,
        h = th,
        n = items.len(),
        d = fmt_secs(total)
    ))
}

/// Deletes the temporary folder when it goes out of scope (errors included).
struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media() -> Option<(Ff, PathBuf)> {
        let dir = PathBuf::from(std::env::var("MT_MEDIA").ok()?);
        Some((crate::core::deps::Deps::detect(None).ff()?, dir))
    }

    #[test]
    fn move_block_keeps_order() {
        let mut m = Merge::new(&egui::Context::default());
        m.add(vec![]);
        for i in 0..5 {
            m.items.push(Item {
                id: i,
                path: PathBuf::from(format!("{i}.jpg")),
                image: true,
                rot: 0,
                dur: 1.0,
            });
        }
        m.move_block(&[1, 3], 5);
        assert_eq!(
            m.items.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![0, 2, 4, 1, 3]
        );
        m.move_block(&[4], 0);
        assert_eq!(
            m.items.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![4, 0, 2, 1, 3]
        );
    }

    #[test]
    fn select_then_move_here() {
        let mut m = Merge::new(&egui::Context::default());
        for i in 0..6 {
            m.items.push(Item { id: i, path: PathBuf::from(format!("{i}.jpg")), image: true, rot: 0, dur: 1.0 });
        }
        let ids = |m: &Merge| m.items.iter().map(|i| i.id).collect::<Vec<_>>();
        // last file takes the place of the first
        m.sel = [5].into_iter().collect();
        m.move_to(0);
        assert_eq!(ids(&m), vec![5, 0, 1, 2, 3, 4]);
        // first file takes the place of the last
        m.sel = [5].into_iter().collect();
        m.move_to(5);
        assert_eq!(ids(&m), vec![0, 1, 2, 3, 4, 5]);
        // moving down: takes the place of row 3
        m.sel = [1].into_iter().collect();
        m.move_to(3);
        assert_eq!(ids(&m), vec![0, 2, 3, 1, 4, 5]);
        // arrows
        m.nudge(-1);
        assert_eq!(ids(&m), vec![0, 2, 1, 3, 4, 5]);
        m.nudge(2);
        assert_eq!(ids(&m), vec![0, 2, 3, 4, 5, 1]);
        m.nudge(-2);
        assert_eq!(ids(&m), vec![1, 0, 2, 3, 4, 5]);
        m.nudge(1);
        assert_eq!(ids(&m), vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn merge_real() {
        let Some((ff, d)) = media() else { return };
        let job = Job::new(&egui::Context::default());
        let items = vec![
            Item {
                id: 1,
                path: d.join("clip.mp4"),
                image: false,
                rot: 0,
                dur: 0.0,
            },
            Item {
                id: 2,
                path: d.join("photo.png"),
                image: true,
                rot: 1,
                dur: 2.0,
            },
            Item {
                id: 3,
                path: d.join("vert_noaudio.mp4"),
                image: false,
                rot: 0,
                dur: 0.0,
            },
            Item {
                id: 4,
                path: d.join("photo.png"),
                image: true,
                rot: 0,
                dur: 1.5,
            },
        ];
        let out = d.join("out_merge.mp4");
        let r = run_merge(
            &ff,
            &job,
            &items,
            &HashMap::new(),
            Layout { orient: Orient::Auto, res: 0, photo: Frame::Blur, video: Frame::Fit },
            Vol::Strong,
            &out,
        )
        .unwrap();
        println!("{r}");
        let i = ff.probe(&out).unwrap();
        // with photos the automatic frame is at least 1080p (same 16:9 shape as the largest video)
        assert_eq!((i.width, i.height), (1920, 1080));
        assert!((i.duration - 12.5).abs() < 0.1, "duration {}", i.duration);
        assert_eq!(i.audio_streams, 1);
        // the joined video has a clean timeline (what "Repair" checks)
        let issues = crate::modules::recover::timeline_issues(&ff, &out);
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn resolution_rules() {
        let l = |res| Layout { orient: Orient::Auto, res, photo: Frame::Blur, video: Frame::Fit };
        assert_eq!(target_resolution(&[(640, 360)], &l(0), false), (640, 360));
        assert_eq!(target_resolution(&[(640, 360)], &l(0), true), (1920, 1080));
        assert_eq!(target_resolution(&[(1080, 1920)], &l(0), true), (1080, 1920));
        assert_eq!(target_resolution(&[], &l(0), true), (1920, 1080));
        assert_eq!(target_resolution(&[(1920, 1080)], &l(1), false), (1280, 720));
        assert_eq!(target_resolution(&[(1920, 1080)], &l(4), false), (3840, 2160));
    }
}
