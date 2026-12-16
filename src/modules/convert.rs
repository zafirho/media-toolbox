//! Convert & compress videos (H.264/H.265), with optional restoration for old DivX/VHS captures.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::core::ffmpeg::{VIDEO_EXTS, p, s};
use crate::core::job::{Job, fmt_size};
use crate::theme;
use crate::tr;
use crate::widgets::{self, FileList, folder_row};

use super::{Category, Env, Tool};

struct Preset {
    crf: u32,
}
const PRESETS: [Preset; 4] = [
    Preset { crf: 18 },
    Preset { crf: 23 },
    Preset { crf: 28 },
    Preset { crf: 34 },
];

fn preset_text(i: usize) -> (&'static str, &'static str) {
    match i {
        0 => (
            tr!("High quality"),
            tr!("Almost identical to the original, ideal for archiving. About 20–40% smaller."),
        ),
        1 => (
            tr!("Balanced"),
            tr!("Good balance between quality and size. About 50–65% smaller."),
        ),
        2 => (
            tr!("Strong compression"),
            tr!("Good quality, much smaller files. About 70–80% smaller."),
        ),
        _ => (
            tr!("Maximum compression"),
            tr!("Fine for casual viewing, smallest files. About 85–92% smaller."),
        ),
    }
}

const SPEEDS: [&str; 5] = ["veryfast", "faster", "medium", "slow", "slower"];
const HEIGHTS: [u32; 4] = [0, 1080, 720, 480];

fn height_label(i: usize) -> String {
    match HEIGHTS[i] {
        0 => tr!("Keep original").to_string(),
        h => tr!("At most {h}p", h = h),
    }
}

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
    audio: usize, // 0 copy if possible, 1 AAC 128k, 2 AAC 192k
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
            list: FileList::new(VIDEO_EXTS, "Videos"),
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
                suffix: "_compressed".into(),
                skip_existing: true,
                trash_originals: false,
            },
            preset: Some(1),
            rows: Default::default(),
            job: Job::new(ctx),
            confirm_trash: false,
        }
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let o = &mut self.o;
        theme::group(ui, tr!("Quality"), |ui| {
            for i in 0..PRESETS.len() {
                let (name, desc) = preset_text(i);
                ui.horizontal(|ui| {
                    if ui
                        .radio(self.preset == Some(i), egui::RichText::new(name).strong())
                        .clicked()
                    {
                        self.preset = Some(i);
                        o.crf = PRESETS[i].crf;
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_space(30.0);
                    theme::hint(ui, desc);
                });
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(tr!("Custom CRF"));
                if ui
                    .add(egui::DragValue::new(&mut o.crf).range(0..=51))
                    .changed()
                {
                    self.preset = PRESETS.iter().position(|p| p.crf == o.crf);
                }
                theme::hint(
                    ui,
                    tr!("0 = lossless · 51 = worst · lower = better and bigger"),
                );
            });
        });
        ui.add_space(8.0);
        theme::group(ui, tr!("Format"), |ui| {
            egui::Grid::new("cv_opts")
                .num_columns(2)
                .spacing([16.0, 10.0])
                .show(ui, |ui| {
                    ui.label(tr!("Video codec"));
                    ui.vertical(|ui| {
                        ui.radio_value(&mut o.hevc, false, tr!("H.264 — plays everywhere"));
                        ui.radio_value(&mut o.hevc, true, tr!("H.265 — smaller, slower to encode"));
                    });
                    ui.end_row();
                    ui.label(tr!("Encoding speed"));
                    egui::ComboBox::from_id_salt("cv_speed")
                        .selected_text(SPEEDS[o.speed])
                        .show_ui(ui, |ui| {
                            for (i, sp) in SPEEDS.iter().enumerate() {
                                ui.selectable_value(&mut o.speed, i, *sp);
                            }
                        })
                        .response
                        .on_hover_text(tr!("Slower = smaller file at the same quality"));
                    ui.end_row();
                    ui.label(tr!("Resolution"));
                    egui::ComboBox::from_id_salt("cv_h")
                        .selected_text(height_label(o.height))
                        .show_ui(ui, |ui| {
                            for i in 0..HEIGHTS.len() {
                                ui.selectable_value(&mut o.height, i, height_label(i));
                            }
                        });
                    ui.end_row();
                    ui.label(tr!("Audio"));
                    ui.vertical(|ui| {
                        ui.radio_value(&mut o.audio, 0, tr!("Copy unchanged (when possible)"));
                        ui.radio_value(&mut o.audio, 1, "AAC 128 kbps");
                        ui.radio_value(&mut o.audio, 2, "AAC 192 kbps");
                    });
                    ui.end_row();
                    ui.label(tr!("Container"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut o.mkv, false, "MP4");
                        ui.radio_value(&mut o.mkv, true, "MKV");
                    });
                    ui.end_row();
                });
        });
        ui.add_space(8.0);
        theme::group(ui, tr!("Restoration (old videos)"), |ui| {
            ui.checkbox(
                &mut o.deint,
                tr!("Deinterlace — removes the “comb” lines of TV/VHS captures"),
            );
            ui.checkbox(
                &mut o.denoise,
                tr!("Reduce noise — softens grain and compression noise"),
            );
            ui.checkbox(&mut o.sharpen, tr!("Sharpen — slightly crisper details"));
            ui.horizontal_wrapped(|ui| {
                let all = o.deint && o.denoise && o.sharpen;
                if ui.button(if all { tr!("Turn all off") } else { tr!("Turn all on (old DivX/VHS)") })
                    .on_hover_text(tr!("Enables or disables the three corrections together; when enabling, quality is set to High"))
                    .clicked()
                {
                    o.deint = !all;
                    o.denoise = !all;
                    o.sharpen = !all;
                    if !all {
                        o.crf = 18;
                        self.preset = Some(0);
                    }
                }
            });
        });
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
    if HEIGHTS[o.height] > 0 {
        f.push(format!(
            "scale=w=-2:h='min({},ih)':flags=lanczos",
            HEIGHTS[o.height]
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
        tr!("Convert & compress")
    }
    fn icon(&self) -> &'static str {
        "⚙"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        tr!(
            "Makes videos smaller (H.264/H.265) and converts old AVI/DivX files to MP4, with optional restoration: deinterlacing, noise reduction, sharpening."
        )
    }
    fn busy(&self) -> bool {
        self.job.is_running()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        if !self.job.is_running() {
            self.list.add(paths);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _env: &Env) {
        let running = self.job.is_running();
        let rows = self.rows.lock().unwrap().clone();
        let list_h = widgets::list_height(ui, 0.5, 260.0);
        let wide = ui.available_width() >= 860.0;
        if wide {
            ui.columns(2, |c| {
                let (a, b) = c.split_at_mut(1);
                a[0].add_enabled_ui(!running, |ui| self.settings_ui(ui));
                Self::files_ui(&mut self.list, &mut b[0], running, &rows, list_h);
            });
        } else {
            ui.add_enabled_ui(!running, |ui| self.settings_ui(ui));
            ui.add_space(8.0);
            Self::files_ui(&mut self.list, ui, running, &rows, list_h);
        }
    }

    fn footer(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!running, |ui| {
                folder_row(
                    ui,
                    tr!("Save to:"),
                    &mut self.o.out_dir,
                    tr!("same folder as each original"),
                );
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!running, |ui| {
                ui.label(tr!("Name suffix:"));
                ui.add(egui::TextEdit::singleline(&mut self.o.suffix).desired_width(140.0));
                ui.checkbox(&mut self.o.skip_existing, tr!("Skip if it already exists"));
                ui.checkbox(
                    &mut self.o.trash_originals,
                    tr!("Move originals to the Recycle Bin when done"),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let reason = if self.list.files.is_empty() {
                    tr!("Add at least one video")
                } else if env.deps.ff().is_none() {
                    tr!("ffmpeg is missing")
                } else {
                    ""
                };
                if theme::primary(
                    ui,
                    &format!("⚙  {}", tr!("Start")),
                    !running && reason.is_empty(),
                    reason,
                ) {
                    if self.o.trash_originals {
                        self.confirm_trash = true;
                    } else {
                        self.start(env);
                    }
                }
            });
        });
        if self.confirm_trash {
            egui::Window::new(tr!("Confirm")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(env.ctx, |ui| {
                ui.label(tr!("The originals converted successfully will be moved to the Recycle Bin. Continue?"));
                ui.horizontal(|ui| {
                    if theme::accent_button(ui, tr!("Yes, continue")).clicked() {
                        self.confirm_trash = false;
                        self.start(env);
                    }
                    if ui.button(tr!("Cancel")).clicked() {
                        self.confirm_trash = false;
                    }
                });
            });
        }
        self.job.ui(ui);
    }
}

impl Convert {
    fn files_ui(
        list: &mut FileList,
        ui: &mut egui::Ui,
        running: bool,
        rows: &HashMap<PathBuf, St>,
        h: f32,
    ) {
        theme::group(ui, tr!("Videos"), |ui| {
            list.toolbar(ui, !running);
            list.list(ui, h, |ui, _, path| {
                let before = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                ui.label(egui::RichText::new(fmt_size(before)).color(theme::subtext()));
                match rows.get(path).unwrap_or(&St::Wait) {
                    St::Wait => {
                        ui.label(egui::RichText::new(tr!("waiting")).color(theme::subtext()));
                    }
                    St::Running => {
                        ui.colored_label(theme::warning(), format!("⏳ {}", tr!("working")));
                    }
                    St::Done(after) => {
                        let pct = if before > 0 {
                            100.0 * (1.0 - *after as f64 / before as f64)
                        } else {
                            0.0
                        };
                        ui.colored_label(
                            theme::success(),
                            format!("✔ {} ({:+.0}%)", fmt_size(*after), -pct),
                        );
                    }
                    St::Skipped(m) => {
                        ui.label(egui::RichText::new(format!("— {m}")).color(theme::subtext()));
                    }
                    St::Error(e) => {
                        ui.colored_label(theme::error(), format!("✖ {}", tr!("error")))
                            .on_hover_text(e);
                    }
                }
            });
        });
    }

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
        self.job.start(tr!("Converting…"), move |job| {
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
                        .insert(f.clone(), St::Skipped(tr!("already exists").into()));
                    job.log(format!("{} {}", tr!("Skipped (exists):"), target.display()));
                    continue;
                }
                let out = crate::core::ffmpeg::sibling(f, &o.suffix, ext, Some(&dir));
                if out == *f {
                    rows.lock().unwrap().insert(
                        f.clone(),
                        St::Skipped(tr!("same name as the original").into()),
                    );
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
                                    "{} {}: {e}",
                                    tr!("Cannot move to the Recycle Bin:"),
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
                        job.log(format!("{} {}: {msg}", tr!("ERROR"), f.display()));
                        if job.cancelled() {
                            return Err(e);
                        }
                        err += 1;
                    }
                }
            }
            let sv = if saved >= 0 {
                tr!("saved {s}", s = fmt_size(saved as u64))
            } else {
                tr!("grew by {s}", s = fmt_size((-saved) as u64))
            };
            Ok(tr!(
                "{ok} converted, {err} errors — {sv}",
                ok = ok,
                err = err,
                sv = sv
            ))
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
