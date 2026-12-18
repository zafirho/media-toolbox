//! Essential information about a file, shown wherever files are listed:
//! type, date (and where the date comes from) and size.
//!
//! The date is the one that matters for putting files in order:
//! - photos: date taken (EXIF DateTimeOriginal);
//! - videos: recording date from the metadata (Apple creation date with its
//!   time zone, otherwise the MP4/MOV creation time converted to local time);
//! - otherwise: the file date (the older of "created" and "modified", since
//!   copying a file resets "created" on Windows).
//!
//! Reading happens on background threads; `get` never blocks the interface.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use chrono::{DateTime, Local, NaiveDateTime};

use crate::core::ffmpeg::{AUDIO_EXTS, IMAGE_EXTS, VIDEO_EXTS};
use crate::tr;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Video,
    Photo,
    Audio,
    Other,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Src {
    /// date taken, from the photo's EXIF
    Taken,
    /// recording date, from the video's metadata
    Recorded,
    /// date of the file on disk
    File,
}

#[derive(Clone, Debug)]
pub struct Info {
    pub kind: Kind,
    pub date: Option<NaiveDateTime>,
    pub src: Src,
    pub size: u64,
}

pub fn kind_of(p: &Path) -> Kind {
    let e = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let has = |l: &[&str]| l.iter().any(|x| x.trim_start_matches('.').eq_ignore_ascii_case(&e));
    if has(VIDEO_EXTS) {
        Kind::Video
    } else if has(IMAGE_EXTS) || matches!(e.as_str(), "heic" | "heif") {
        Kind::Photo
    } else if has(AUDIO_EXTS) {
        Kind::Audio
    } else {
        Kind::Other
    }
}

fn plausible(d: &NaiveDateTime) -> bool {
    use chrono::Datelike;
    (1980..=2100).contains(&d.year())
}

fn file_date(meta: &std::fs::Metadata) -> Option<NaiveDateTime> {
    let t = match (meta.created().ok(), meta.modified().ok()) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b)?,
    };
    Some(DateTime::<Local>::from(t).naive_local())
}

fn photo_date(p: &Path) -> Option<NaiveDateTime> {
    let f = std::fs::File::open(p).ok()?;
    let ex = exif::Reader::new().read_from_container(&mut std::io::BufReader::new(f)).ok()?;
    for tag in [exif::Tag::DateTimeOriginal, exif::Tag::DateTimeDigitized, exif::Tag::DateTime] {
        if let Some(field) = ex.get_field(tag, exif::In::PRIMARY) {
            if let exif::Value::Ascii(v) = &field.value {
                if let Some(s) = v.first() {
                    let s = String::from_utf8_lossy(s);
                    if let Ok(d) = NaiveDateTime::parse_from_str(s.trim(), "%Y:%m:%d %H:%M:%S") {
                        if plausible(&d) {
                            return Some(d);
                        }
                    }
                }
            }
        }
    }
    None
}

fn ffprobe() -> Option<&'static PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| crate::core::deps::find_tool("ffprobe")).as_ref()
}

/// Parses the `creation_time` / Apple `creationdate` tags printed by ffprobe.
pub fn parse_video_tags(text: &str) -> Option<NaiveDateTime> {
    let mut apple = None;
    let mut utc = None;
    for l in text.lines() {
        let Some((k, v)) = l.split_once('=') else { continue };
        let v = v.trim();
        if k.ends_with("com.apple.quicktime.creationdate") {
            // local time of the recording, with its own offset: keep the clock time
            apple = DateTime::parse_from_str(v, "%Y-%m-%dT%H:%M:%S%z")
                .or_else(|_| DateTime::parse_from_rfc3339(v))
                .ok()
                .map(|d| d.naive_local());
        } else if k.ends_with("creation_time") && utc.is_none() {
            utc = DateTime::parse_from_rfc3339(v).ok().map(|d| d.with_timezone(&Local).naive_local());
        }
    }
    apple.or(utc).filter(plausible)
}

fn video_date(p: &Path) -> Option<NaiveDateTime> {
    let exe = ffprobe()?;
    let args: Vec<String> = [
        "-v", "error", "-show_entries",
        "format_tags=creation_time,com.apple.quicktime.creationdate:stream_tags=creation_time",
        "-of", "default=nw=1",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain([p.to_string_lossy().into_owned()])
    .collect();
    let (_, out, _) = crate::core::proc::run_capture(exe, &args).ok()?;
    parse_video_tags(&String::from_utf8_lossy(&out))
}

/// Reads the information (blocking: tens of milliseconds for a video).
pub fn read(p: &Path) -> Info {
    let kind = kind_of(p);
    let meta = std::fs::metadata(p).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let media = match kind {
        Kind::Photo => photo_date(p).map(|d| (d, Src::Taken)),
        Kind::Video => video_date(p).map(|d| (d, Src::Recorded)),
        _ => None,
    };
    let (date, src) = match media {
        Some((d, s)) => (Some(d), s),
        None => (meta.as_ref().and_then(file_date), Src::File),
    };
    Info { kind, date, src, size }
}

struct Cache {
    map: Mutex<HashMap<PathBuf, Option<Info>>>,
    queue: Mutex<Vec<PathBuf>>,
    cv: Condvar,
    ctx: Mutex<Option<egui::Context>>,
}

fn cache() -> &'static Arc<Cache> {
    static C: OnceLock<Arc<Cache>> = OnceLock::new();
    C.get_or_init(|| {
        let c = Arc::new(Cache {
            map: Mutex::default(),
            queue: Mutex::default(),
            cv: Condvar::new(),
            ctx: Mutex::default(),
        });
        for _ in 0..2 {
            let c = c.clone();
            std::thread::spawn(move || loop {
                let p = {
                    let mut q = c.queue.lock().unwrap();
                    while q.is_empty() {
                        q = c.cv.wait(q).unwrap();
                    }
                    q.remove(0)
                };
                let info = read(&p);
                c.map.lock().unwrap().insert(p, Some(info));
                if let Some(ctx) = c.ctx.lock().unwrap().as_ref() {
                    ctx.request_repaint();
                }
            });
        }
        c
    })
}

/// Information if already read; otherwise queues the reading and returns None.
pub fn get(ctx: &egui::Context, p: &Path) -> Option<Info> {
    let c = cache();
    let mut map = c.map.lock().unwrap();
    match map.get(p) {
        Some(Some(i)) => Some(i.clone()),
        Some(None) => None,
        None => {
            map.insert(p.to_path_buf(), None);
            drop(map);
            c.ctx.lock().unwrap().get_or_insert_with(|| ctx.clone());
            c.queue.lock().unwrap().push(p.to_path_buf());
            c.cv.notify_one();
            None
        }
    }
}

/// Information now (reads it if needed): for sorting.
pub fn get_now(p: &Path) -> Info {
    if let Some(Some(i)) = cache().map.lock().unwrap().get(p) {
        return i.clone();
    }
    let i = read(p);
    cache().map.lock().unwrap().insert(p.to_path_buf(), Some(i.clone()));
    i
}

/// Forgets a file (after its metadata or dates were changed).
pub fn forget(p: &Path) {
    cache().map.lock().unwrap().remove(p);
}

pub fn kind_label(k: Kind) -> &'static str {
    match k {
        Kind::Video => tr!("Video"),
        Kind::Photo => tr!("Photo"),
        Kind::Audio => tr!("Audio"),
        Kind::Other => tr!("File"),
    }
}

pub fn kind_icon(k: Kind) -> &'static str {
    match k {
        Kind::Video => "🎬",
        Kind::Photo => "🖼",
        Kind::Audio => "🎵",
        Kind::Other => "📄",
    }
}

pub fn src_label(s: Src) -> &'static str {
    match s {
        Src::Taken => tr!("taken"),
        Src::Recorded => tr!("recorded"),
        Src::File => tr!("file date"),
    }
}

pub fn src_explain(s: Src) -> &'static str {
    match s {
        Src::Taken => tr!("Date taken, read from the photo's EXIF metadata."),
        Src::Recorded => tr!("Recording date, read from the video's metadata."),
        Src::File => tr!("No date in the metadata: this is the date of the file on disk (the older of created and modified), which may be the day it was copied."),
    }
}

pub fn fmt_date(d: &NaiveDateTime) -> String {
    d.format(tr!("%Y-%m-%d %H:%M:%S")).to_string()
}

pub fn fmt_size(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} KB", (b / 1e3).max(1.0))
    }
}

/// One line: "🎬 Video · 2024-07-15 18:30:12 (recorded) · 120.5 MB",
/// with an explanation of where the date comes from on hover.
pub fn info_line(ui: &mut egui::Ui, p: &Path, size: f32) -> egui::Response {
    let col = crate::theme::pal().subtext;
    match get(ui.ctx(), p) {
        Some(i) => {
            let date = i.date.map(|d| fmt_date(&d)).unwrap_or_else(|| tr!("no date").to_string());
            let warn = i.src == Src::File && i.kind != Kind::Other && i.kind != Kind::Audio;
            let txt = format!(
                "{} {} · {} ({}) · {}",
                kind_icon(i.kind),
                kind_label(i.kind),
                date,
                src_label(i.src),
                fmt_size(i.size)
            );
            let mut rt = egui::RichText::new(txt).size(size).color(col);
            if warn {
                rt = rt.color(crate::theme::pal().warning);
            }
            ui.add(egui::Label::new(rt).truncate()).on_hover_text(src_explain(i.src))
        }
        None => ui.label(egui::RichText::new(format!("{} {}", kind_icon(kind_of(p)), tr!("reading…"))).size(size).color(col)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_tags() {
        let apple = "TAG:creation_time=2024-07-15T16:30:12.000000Z\nTAG:com.apple.quicktime.creationdate=2024-07-15T18:30:12+0200\n";
        assert_eq!(parse_video_tags(apple).unwrap().to_string(), "2024-07-15 18:30:12");
        let zero = "TAG:creation_time=1904-01-01T00:00:00.000000Z\n";
        assert!(parse_video_tags(zero).is_none());
        let utc = "TAG:creation_time=2024-07-15T16:30:12.000000Z\n";
        let d = parse_video_tags(utc).unwrap();
        let expect = DateTime::parse_from_rfc3339("2024-07-15T16:30:12Z").unwrap().with_timezone(&Local).naive_local();
        assert_eq!(d, expect);
    }

    #[test]
    fn kinds() {
        assert_eq!(kind_of(Path::new("a.MP4")), Kind::Video);
        assert_eq!(kind_of(Path::new("a.heic")), Kind::Photo);
        assert_eq!(kind_of(Path::new("a.jpg")), Kind::Photo);
        assert_eq!(kind_of(Path::new("a.mp3")), Kind::Audio);
        assert_eq!(kind_of(Path::new("a.pdf")), Kind::Other);
    }

    /// Real files: EXIF date of a photo and creation date of a video.
    #[test]
    fn real_dates() {
        let Some(exiftool) = crate::core::deps::find_tool("exiftool") else { return };
        let Some(ff) = crate::core::deps::Deps::detect(None).ff() else { return };
        let dir = std::env::temp_dir().join("mt_fileinfo");
        let _ = std::fs::create_dir_all(&dir);
        let jpg = dir.join("p.jpg");
        image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3])).save(&jpg).unwrap();
        let ok = std::process::Command::new(&exiftool)
            .args(["-q", "-overwrite_original", "-DateTimeOriginal=2021:03:04 05:06:07"])
            .arg(&jpg)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let i = read(&jpg);
        assert_eq!((i.kind, i.src), (Kind::Photo, Src::Taken));
        assert_eq!(i.date.unwrap().to_string(), "2021-03-04 05:06:07");
        let mp4 = dir.join("v.mp4");
        let a: Vec<String> = ["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=5", "-t", "1",
            "-metadata", "creation_time=2022-08-09T10:11:12Z", mp4.to_str().unwrap()]
            .iter().map(|x| x.to_string()).collect();
        assert!(ff.exec(&a).unwrap().0);
        let v = read(&mp4);
        assert_eq!((v.kind, v.src), (Kind::Video, Src::Recorded));
        // a photo without EXIF falls back to the file date
        let png = dir.join("n.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3])).save(&png).unwrap();
        assert_eq!(read(&png).src, Src::File);
    }
}
