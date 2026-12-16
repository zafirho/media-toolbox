//! Ready-made metadata forms: the fields that phones and cameras write in
//! photos and videos, with friendly names, so nobody has to know tag names.
//! Each field reads the first tag found among `read` and, when changed, writes
//! every tag in `write` (the places where Windows, Google Photos, Apple Photos
//! and Lightroom look for that information).

use std::path::Path;

use crate::theme;
use crate::tr;

use super::metadata::Row;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Photo,
    Video,
    Other,
}

pub fn kind_of(p: &Path) -> Kind {
    let e = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match e.as_str() {
        "jpg" | "jpeg" | "jpe" | "heic" | "heif" | "hif" | "png" | "tif" | "tiff" | "webp" | "dng" | "cr2"
        | "cr3" | "nef" | "arw" | "raf" | "orf" | "rw2" | "pef" | "srw" | "avif" | "jxl" => Kind::Photo,
        "mp4" | "mov" | "m4v" | "3gp" | "3g2" => Kind::Video,
        _ => Kind::Other,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FKind {
    Text,
    /// list separated by "; "
    List,
    Date,
    /// time-zone offset like +01:00
    Offset,
    /// "lat, lon"
    Gps,
    Altitude,
    Rating,
    Orientation,
}

pub struct FieldDef {
    pub label: &'static str,
    pub hint: &'static str,
    pub kind: FKind,
    pub read: &'static [&'static str],
    pub write: &'static [&'static str],
}

pub struct Section {
    pub title: &'static str,
    pub fields: &'static [FieldDef],
}

macro_rules! f {
    ($l:expr, $h:expr, $k:ident, [$($r:expr),*], [$($w:expr),*]) => {
        FieldDef { label: $l, hint: $h, kind: FKind::$k, read: &[$($r),*], write: &[$($w),*] }
    };
}

const PHOTO: &[Section] = &[
    Section {
        title: "Description",
        fields: &[
            f!("Title", "", Text, ["XMP-dc:Title", "IFD0:XPTitle", "IPTC:ObjectName"], ["XMP-dc:Title", "IFD0:XPTitle"]),
            f!("Description", "", Text,
                ["XMP-dc:Description", "IFD0:ImageDescription", "IPTC:Caption-Abstract"],
                ["XMP-dc:Description", "IFD0:ImageDescription", "IPTC:Caption-Abstract"]),
            f!("Keywords", "separated by “; ”", List,
                ["XMP-dc:Subject", "IPTC:Keywords", "IFD0:XPKeywords"], ["XMP-dc:Subject", "IPTC:Keywords"]),
            f!("Rating", "", Rating, ["XMP-xmp:Rating", "IFD0:Rating"], ["XMP-xmp:Rating", "IFD0:Rating"]),
            f!("Comment", "", Text, ["ExifIFD:UserComment", "IFD0:XPComment"], ["ExifIFD:UserComment", "IFD0:XPComment"]),
        ],
    },
    Section {
        title: "Author",
        fields: &[
            f!("Author", "", Text, ["IFD0:Artist", "XMP-dc:Creator", "IFD0:XPAuthor", "IPTC:By-line"],
                ["IFD0:Artist", "XMP-dc:Creator", "IFD0:XPAuthor"]),
            f!("Copyright", "", Text, ["IFD0:Copyright", "XMP-dc:Rights", "IPTC:CopyrightNotice"],
                ["IFD0:Copyright", "XMP-dc:Rights"]),
        ],
    },
    Section {
        title: "Date and time",
        fields: &[
            f!("Date taken", "YYYY-MM-DD hh:mm:ss", Date,
                ["ExifIFD:DateTimeOriginal", "ExifIFD:CreateDate", "XMP-exif:DateTimeOriginal", "XMP-xmp:CreateDate", "IPTC:DateCreated"],
                ["ExifIFD:DateTimeOriginal", "ExifIFD:CreateDate", "IFD0:ModifyDate"]),
            f!("Time zone", "e.g. +01:00 (winter in Italy), +02:00 (summer)", Offset,
                ["ExifIFD:OffsetTimeOriginal", "ExifIFD:OffsetTime"],
                ["ExifIFD:OffsetTimeOriginal", "ExifIFD:OffsetTimeDigitized", "ExifIFD:OffsetTime"]),
        ],
    },
    Section {
        title: "Camera",
        fields: &[
            f!("Make", "e.g. Apple, samsung, Google", Text, ["IFD0:Make"], ["IFD0:Make"]),
            f!("Model", "e.g. iPhone 15 Pro, Pixel 8", Text, ["IFD0:Model"], ["IFD0:Model"]),
            f!("Lens", "", Text, ["ExifIFD:LensModel"], ["ExifIFD:LensModel"]),
            f!("Software", "", Text, ["IFD0:Software"], ["IFD0:Software"]),
            f!("Orientation", "only the flag: the pixels are not rotated", Orientation, ["IFD0:Orientation"], ["IFD0:Orientation"]),
        ],
    },
    Section {
        title: "Shot",
        fields: &[
            f!("Exposure time", "e.g. 1/120", Text, ["ExifIFD:ExposureTime"], ["ExifIFD:ExposureTime"]),
            f!("Aperture (f/)", "e.g. 1.8", Text, ["ExifIFD:FNumber"], ["ExifIFD:FNumber"]),
            f!("ISO", "", Text, ["ExifIFD:ISO"], ["ExifIFD:ISO"]),
            f!("Focal length", "e.g. 6.9 mm", Text, ["ExifIFD:FocalLength"], ["ExifIFD:FocalLength"]),
            f!("Focal length (35 mm equivalent)", "", Text, ["ExifIFD:FocalLengthIn35mmFormat"], ["ExifIFD:FocalLengthIn35mmFormat"]),
        ],
    },
    Section {
        title: "Location",
        fields: &[
            f!("Position (latitude, longitude)", "e.g. 44.8378, 11.6198 (copy it from Google Maps)", Gps,
                ["Composite:GPSLatitude"], []),
            f!("Altitude (m)", "", Altitude, ["GPS:GPSAltitude", "Composite:GPSAltitude"], []),
            f!("City", "", Text, ["XMP-photoshop:City", "IPTC:City"], ["XMP-photoshop:City", "IPTC:City"]),
            f!("Region / province", "", Text, ["XMP-photoshop:State", "IPTC:Province-State"],
                ["XMP-photoshop:State", "IPTC:Province-State"]),
            f!("Country", "", Text, ["XMP-photoshop:Country", "IPTC:Country-PrimaryLocationName"],
                ["XMP-photoshop:Country", "IPTC:Country-PrimaryLocationName"]),
        ],
    },
];

const VIDEO: &[Section] = &[
    Section {
        title: "Description",
        fields: &[
            f!("Title", "", Text, ["Keys:Title", "ItemList:Title", "UserData:Title", "XMP-dc:Title"],
                ["Keys:Title", "ItemList:Title"]),
            f!("Description", "", Text,
                ["Keys:Description", "ItemList:Description", "UserData:Description", "XMP-dc:Description"],
                ["Keys:Description", "ItemList:Description"]),
            f!("Keywords", "separated by “; ”", List, ["Keys:Keywords", "XMP-dc:Subject"], ["Keys:Keywords", "XMP-dc:Subject"]),
            f!("Comment", "", Text, ["ItemList:Comment", "Keys:Comment", "UserData:Comment"], ["ItemList:Comment", "Keys:Comment"]),
        ],
    },
    Section {
        title: "Author",
        fields: &[
            f!("Author", "", Text, ["Keys:Author", "ItemList:Artist", "UserData:Artist", "UserData:Author", "XMP-dc:Creator"],
                ["Keys:Author", "ItemList:Artist"]),
            f!("Copyright", "", Text, ["Keys:Copyright", "ItemList:Copyright", "UserData:Copyright"],
                ["Keys:Copyright", "ItemList:Copyright"]),
        ],
    },
    Section {
        title: "Date and time",
        fields: &[
            f!("Recording date", "local time; with the time zone, e.g. 2024-07-15 18:30:00+02:00", Date,
                ["Keys:CreationDate", "QuickTime:CreateDate", "ItemList:ContentCreateDate"],
                ["QuickTime:CreateDate", "QuickTime:ModifyDate", "QuickTime:TrackCreateDate", "QuickTime:TrackModifyDate",
                 "QuickTime:MediaCreateDate", "QuickTime:MediaModifyDate", "Keys:CreationDate"]),
        ],
    },
    Section {
        title: "Device",
        fields: &[
            f!("Make", "e.g. Apple, samsung, Google", Text, ["Keys:Make", "UserData:Make"], ["Keys:Make"]),
            f!("Model", "e.g. iPhone 15 Pro, Pixel 8", Text, ["Keys:Model", "UserData:Model"], ["Keys:Model"]),
            f!("Software", "", Text, ["Keys:Software", "UserData:Software", "ItemList:Encoder"], ["Keys:Software"]),
        ],
    },
    Section {
        title: "Location",
        fields: &[
            f!("Position (latitude, longitude)", "e.g. 44.8378, 11.6198 (copy it from Google Maps)", Gps,
                ["Composite:GPSLatitude"], []),
            f!("Altitude (m)", "", Altitude, ["Composite:GPSAltitude"], []),
        ],
    },
];

const OTHER: &[Section] = &[Section {
    title: "Description",
    fields: &[
        f!("Title", "", Text, ["*:Title"], ["Title"]),
        f!("Subject", "", Text, ["*:Subject"], ["Subject"]),
        f!("Author", "", Text, ["*:Author", "*:Artist", "*:Creator"], ["Author"]),
        f!("Keywords", "separated by “; ”", List, ["*:Keywords"], ["Keywords"]),
        f!("Description / comment", "", Text, ["*:Description", "*:Comment"], ["Description"]),
        f!("Copyright", "", Text, ["*:Copyright", "*:Rights"], ["Copyright"]),
    ],
}];

pub fn sections(k: Kind) -> &'static [Section] {
    match k {
        Kind::Photo => PHOTO,
        Kind::Video => VIDEO,
        Kind::Other => OTHER,
    }
}

/// Translated label of a template text.
fn t(s: &'static str) -> &'static str {
    crate::i18n::t(s)
}

pub struct FieldState {
    pub def: &'static FieldDef,
    pub value: String,
    pub orig: String,
}

impl FieldState {
    pub fn changed(&self) -> bool {
        self.value.trim() != self.orig.trim()
    }
}

pub struct Form {
    pub kind: Kind,
    pub fields: Vec<Vec<FieldState>>,
}

fn lookup(rows: &[Row], tag: &str) -> Option<String> {
    let (g, n) = tag.split_once(':').unwrap_or(("*", tag));
    rows.iter()
        .find(|r| (g == "*" || r.group == g) && r.name == n && !r.orig.is_empty())
        .map(|r| r.orig.clone())
}

/// "+44.837800" → 44.8378
fn num(s: &str) -> Option<f64> {
    let t: String = s.trim().chars().take_while(|c| c.is_ascii_digit() || "+-.".contains(*c)).collect();
    t.parse().ok()
}

fn fmt_num(v: f64) -> String {
    let s = format!("{v:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

impl Form {
    pub fn new(kind: Kind, rows: &[Row]) -> Self {
        let fields = sections(kind)
            .iter()
            .map(|sec| {
                sec.fields
                    .iter()
                    .map(|def| {
                        let v = match def.kind {
                            FKind::Gps => {
                                let lat = lookup(rows, "Composite:GPSLatitude").and_then(|s| num(&s));
                                let lon = lookup(rows, "Composite:GPSLongitude").and_then(|s| num(&s));
                                match (lat, lon) {
                                    (Some(a), Some(b)) => format!("{}, {}", fmt_num(a), fmt_num(b)),
                                    _ => String::new(),
                                }
                            }
                            FKind::Altitude => def
                                .read
                                .iter()
                                .find_map(|t| lookup(rows, t))
                                .map(|s| {
                                    let below = s.to_lowercase().contains("below");
                                    num(&s).map(|v| fmt_num(if below { -v } else { v })).unwrap_or(s)
                                })
                                .unwrap_or_default(),
                            // 0000:00:00 / 1904-01-01 = "no date" in MP4 files
                            FKind::Date => def
                                .read
                                .iter()
                                .filter_map(|t| lookup(rows, t))
                                .find(|d| !d.starts_with("0000") && !d.starts_with("1904:01:01") && !d.starts_with("1970:01:01 00:00:00"))
                                .map(|d| pretty_date(&d))
                                .unwrap_or_default(),
                            _ => def.read.iter().find_map(|t| lookup(rows, t)).unwrap_or_default(),
                        };
                        FieldState { def, orig: v.clone(), value: v }
                    })
                    .collect()
            })
            .collect();
        Form { kind, fields }
    }

    pub fn n_changes(&self) -> usize {
        self.fields.iter().flatten().filter(|f| f.changed()).count()
    }

    pub fn reset(&mut self) {
        for f in self.fields.iter_mut().flatten() {
            f.value = f.orig.clone();
        }
    }

    /// First invalid changed field, if any.
    pub fn invalid(&self) -> Option<&'static str> {
        self.fields.iter().flatten().filter(|f| f.changed()).find(|f| !valid(f.def.kind, &f.value)).map(|f| t(f.def.label))
    }

    /// ExifTool arguments for the changed fields.
    pub fn args(&self) -> Vec<String> {
        let mut out = Vec::new();
        for f in self.fields.iter().flatten().filter(|f| f.changed()) {
            out.extend(field_args(self.kind, f.def, f.value.trim(), self));
        }
        out
    }

    fn get(&self, kind: FKind) -> Option<&FieldState> {
        self.fields.iter().flatten().find(|f| f.def.kind == kind)
    }
}

fn valid(k: FKind, v: &str) -> bool {
    let v = v.trim();
    if v.is_empty() {
        return true;
    }
    match k {
        FKind::Date => norm_date(v).is_some(),
        FKind::Offset => norm_offset(v).is_some(),
        FKind::Gps => parse_gps(v).is_some(),
        FKind::Altitude => num(v).is_some(),
        _ => true,
    }
}

/// Arguments to write one field (also used for "date from file name").
pub fn field_args(kind: Kind, def: &FieldDef, v: &str, form: &Form) -> Vec<String> {
    let mut out = Vec::new();
    match def.kind {
        FKind::Gps | FKind::Altitude => {
            // position and altitude are written together
            let pos = if def.kind == FKind::Gps { v.to_string() } else {
                form.get(FKind::Gps).map(|f| f.value.trim().to_string()).unwrap_or_default()
            };
            let alt = if def.kind == FKind::Altitude { v.to_string() } else {
                form.get(FKind::Altitude).map(|f| f.value.trim().to_string()).unwrap_or_default()
            };
            out.extend(gps_args(kind, parse_gps(&pos), num(&alt)));
        }
        FKind::Date => {
            let d = if v.is_empty() { Some(String::new()) } else { norm_date(v) };
            if let Some(d) = d {
                for w in def.write {
                    out.push(format!("-{w}={d}"));
                }
            }
        }
        FKind::Offset => {
            let d = if v.is_empty() { Some(String::new()) } else { norm_offset(v) };
            if let Some(d) = d {
                for w in def.write {
                    out.push(format!("-{w}={d}"));
                }
            }
        }
        _ => {
            let v = v.replace(['\r', '\n'], " ");
            for w in def.write {
                out.push(format!("-{w}={v}"));
            }
        }
    }
    out
}

fn gps_args(kind: Kind, pos: Option<(f64, f64)>, alt: Option<f64>) -> Vec<String> {
    let mut out = Vec::new();
    match (kind, pos) {
        (Kind::Video, None) => {
            out.push("-Keys:GPSCoordinates=".into());
            out.push("-UserData:GPSCoordinates=".into());
            out.push("-ItemList:GPSCoordinates=".into());
        }
        (Kind::Video, Some((la, lo))) => {
            let v = match alt {
                Some(a) => format!("{}, {}, {}", fmt_num(la), fmt_num(lo), fmt_num(a)),
                None => format!("{}, {}", fmt_num(la), fmt_num(lo)),
            };
            out.push(format!("-Keys:GPSCoordinates={v}"));
            out.push(format!("-UserData:GPSCoordinates={v}"));
        }
        (_, None) => {
            out.push("-gps:all=".into());
            out.push("-XMP-exif:GPS*=".into());
        }
        (_, Some((la, lo))) => {
            // a signed number sets the reference too (N/S, E/W)
            for (t, v) in [("GPSLatitude", la), ("GPSLatitudeRef", la), ("GPSLongitude", lo), ("GPSLongitudeRef", lo)] {
                out.push(format!("-GPS:{t}={}", fmt_num(v)));
            }
            match alt {
                Some(a) => {
                    out.push(format!("-GPS:GPSAltitude={}", fmt_num(a.abs())));
                    out.push(format!("-GPS:GPSAltitudeRef={}", if a < 0.0 { 1 } else { 0 }));
                }
                None => {
                    out.push("-GPS:GPSAltitude=".into());
                    out.push("-GPS:GPSAltitudeRef=".into());
                }
            }
        }
    }
    out
}

pub fn parse_gps(s: &str) -> Option<(f64, f64)> {
    let parts: Vec<f64> = s
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<f64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if parts.len() != 2 {
        return None;
    }
    let (la, lo) = (parts[0], parts[1]);
    ((-90.0..=90.0).contains(&la) && (-180.0..=180.0).contains(&lo)).then_some((la, lo))
}

/// ExifTool date (2024:07:15 18:30:00+02:00) → 2024-07-15 18:30:00+02:00
pub fn pretty_date(d: &str) -> String {
    let d = d.trim();
    if d.len() >= 10 && d.as_bytes()[4] == b':' && d.as_bytes()[7] == b':' {
        format!("{}-{}-{}{}", &d[0..4], &d[5..7], &d[8..10], &d[10..])
    } else {
        d.to_string()
    }
}

/// Accepts 2024-07-15 18:30[:00][+02:00], 2024:07:15 …, 15/07/2024 18:30 …,
/// and returns the ExifTool form 2024:07:15 18:30:00[+02:00].
pub fn norm_date(s: &str) -> Option<String> {
    let s = s.trim().replace('T', " ");
    let (date, rest) = s.split_once(' ').map(|(a, b)| (a.to_string(), b.trim().to_string())).unwrap_or((s.clone(), String::new()));
    let p: Vec<&str> = date.split(['-', ':', '/', '.']).collect();
    if p.len() != 3 {
        return None;
    }
    let n: Vec<u32> = p.iter().map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let (y, m, d) = if p[0].len() == 4 { (n[0], n[1], n[2]) } else if p[2].len() == 4 { (n[2], n[1], n[0]) } else { return None };
    if !(1900..=2200).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // time and optional zone
    let (time, zone) = match rest.find(['+', 'Z']).or_else(|| rest.rfind('-').filter(|&i| i > 0)) {
        Some(i) => (rest[..i].trim().to_string(), rest[i..].trim().to_string()),
        None => (rest.clone(), String::new()),
    };
    let tp: Vec<u32> = if time.is_empty() {
        vec![0, 0, 0]
    } else {
        time.split([':', '.']).map(|x| x.parse().ok()).collect::<Option<_>>()?
    };
    let (hh, mm, ss) = match tp.len() {
        2 => (tp[0], tp[1], 0),
        3 => (tp[0], tp[1], tp[2]),
        _ => return None,
    };
    if hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    let zone = if zone.is_empty() { String::new() } else if zone == "Z" { "Z".into() } else { norm_offset(&zone)? };
    Some(format!("{y:04}:{m:02}:{d:02} {hh:02}:{mm:02}:{ss:02}{zone}"))
}

/// +1, +01, +0100, +01:00 → +01:00
pub fn norm_offset(s: &str) -> Option<String> {
    let s = s.trim();
    let (sign, r) = match s.chars().next()? {
        '+' => ('+', &s[1..]),
        '-' => ('-', &s[1..]),
        _ => ('+', s),
    };
    let digits: String = r.chars().filter(|c| c.is_ascii_digit()).collect();
    let (h, m) = match (r.contains(':'), digits.len()) {
        (true, _) => {
            let (a, b) = r.split_once(':')?;
            (a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)
        }
        (false, 1 | 2) => (digits.parse().ok()?, 0),
        (false, 4) => (digits[..2].parse().ok()?, digits[2..].parse().ok()?),
        _ => return None,
    };
    (h <= 14 && m < 60).then(|| format!("{sign}{h:02}:{m:02}"))
}

/// Date written in the file name by phones and apps:
/// IMG_20240715_183012, VID_20240715_183012, PXL_20240715_183012345,
/// IMG-20240715-WA0001 (WhatsApp, date only), Screenshot_2024-07-15-18-30-12,
/// "WhatsApp Image 2024-07-15 at 18.30.12".
pub fn date_from_name(name: &str) -> Option<String> {
    let digits: Vec<u32> = name.chars().filter(|c| c.is_ascii_digit()).map(|c| c.to_digit(10).unwrap()).collect();
    let num = |a: usize, n: usize| -> Option<u32> {
        (a + n <= digits.len()).then(|| digits[a..a + n].iter().fold(0, |v, d| v * 10 + d))
    };
    for i in 0..digits.len().saturating_sub(7) {
        let (y, m, d) = (num(i, 4)?, num(i + 4, 2)?, num(i + 6, 2)?);
        if !(1990..=2100).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
            continue;
        }
        let time = match (num(i + 8, 2), num(i + 10, 2), num(i + 12, 2)) {
            (Some(h), Some(mi), Some(s)) if h < 24 && mi < 60 && s < 60 => (h, mi, s),
            _ => (12, 0, 0),
        };
        return Some(format!("{y:04}:{m:02}:{d:02} {:02}:{:02}:{:02}", time.0, time.1, time.2));
    }
    None
}

/// Date field of a template (for the "date from file name" action).
pub fn date_field(kind: Kind) -> Option<&'static FieldDef> {
    sections(kind).iter().flat_map(|s| s.fields.iter()).find(|f| f.kind == FKind::Date)
}

const ORIENT: [&str; 8] = [
    "Horizontal (normal)",
    "Mirror horizontal",
    "Rotate 180",
    "Mirror vertical",
    "Mirror horizontal and rotate 270 CW",
    "Rotate 90 CW",
    "Mirror horizontal and rotate 90 CW",
    "Rotate 270 CW",
];

fn orient_label(v: &str) -> &'static str {
    match v {
        "Horizontal (normal)" => tr!("Normal"),
        "Rotate 90 CW" => tr!("Rotated 90° clockwise"),
        "Rotate 180" => tr!("Upside down (180°)"),
        "Rotate 270 CW" => tr!("Rotated 90° anticlockwise"),
        "" => tr!("(not set)"),
        _ => tr!("Mirrored"),
    }
}

/// Draws the form. `file_name` is used by the "from file name" button.
pub fn form_ui(ui: &mut egui::Ui, form: &mut Form, file_name: &str, enabled: bool) {
    let accent = theme::accent();
    let kind = form.kind;
    // same columns in every section: labels, then boxes of one width, then
    // room for the buttons (Now / From file name, Map, ✖, ↶)
    let lw = 270.0;
    let vw = (ui.available_width() - lw - 16.0 - 300.0).clamp(200.0, 560.0);
    for (si, sec) in sections(kind).iter().enumerate() {
        theme::section(ui, t(sec.title));
        egui::Grid::new(("meta_form", si)).num_columns(2).spacing([16.0, 8.0]).min_col_width(lw).show(ui, |ui| {
            for fs in form.fields[si].iter_mut() {
                let def = fs.def;
                let mut label = egui::RichText::new(t(def.label));
                if fs.changed() {
                    label = label.color(accent).strong();
                }
                ui.label(label);
                ui.add_enabled_ui(enabled, |ui| {
                    ui.horizontal(|ui| {
                        let ok = valid(def.kind, &fs.value);
                        match def.kind {
                            FKind::Rating => {
                                let cur: u32 = fs.value.trim().parse().unwrap_or(0);
                                for i in 1..=5u32 {
                                    let star = if i <= cur { "★" } else { "☆" };
                                    if ui.add(egui::Button::new(egui::RichText::new(star).size(20.0)).frame(false)).clicked() {
                                        fs.value = if cur == i { String::new() } else { i.to_string() };
                                    }
                                }
                            }
                            FKind::Orientation => {
                                egui::ComboBox::from_id_salt(("orient", si))
                                    .selected_text(orient_label(&fs.value))
                                    .width(260.0)
                                    .show_ui(ui, |ui| {
                                        for o in ORIENT {
                                            ui.selectable_value(&mut fs.value, o.to_string(), orient_label(o));
                                        }
                                    });
                            }
                            _ => {
                                let mut te = egui::TextEdit::singleline(&mut fs.value).desired_width(vw);
                                if !def.hint.is_empty() {
                                    te = te.hint_text(t(def.hint));
                                }
                                if !ok {
                                    te = te.text_color(theme::error());
                                }
                                let r = ui.add(te);
                                if !ok {
                                    r.on_hover_text(tr!("Value not valid"));
                                }
                                match def.kind {
                                    FKind::Date => {
                                        if ui.button(tr!("Now")).clicked() {
                                            fs.value = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
                                        }
                                        let from = date_from_name(file_name);
                                        if ui
                                            .add_enabled(from.is_some(), egui::Button::new(tr!("From file name")))
                                            .on_hover_text(tr!("Reads the date in names like IMG_20240715_183012, VID_…, PXL_…, WhatsApp…"))
                                            .on_disabled_hover_text(tr!("The file name does not contain a date"))
                                            .clicked()
                                        {
                                            fs.value = pretty_date(&from.unwrap());
                                        }
                                    }
                                    FKind::Gps => {
                                        if let Some((la, lo)) = parse_gps(&fs.value) {
                                            ui.hyperlink_to(
                                                format!("🗺 {}", tr!("Map")),
                                                format!("https://www.openstreetmap.org/?mlat={la}&mlon={lo}#map=15/{la}/{lo}"),
                                            );
                                        }
                                    }
                                    _ => {}
                                }
                                if !fs.value.is_empty() && ui.small_button("✖").on_hover_text(tr!("Empty this field")).clicked() {
                                    fs.value.clear();
                                }
                            }
                        }
                        if fs.changed() && ui.small_button("↶").on_hover_text(tr!("Undo the change")).clicked() {
                            fs.value = fs.orig.clone();
                        }
                    });
                });
                ui.end_row();
            }
        });
        ui.add_space(6.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(norm_date("2024-07-15 18:30").as_deref(), Some("2024:07:15 18:30:00"));
        assert_eq!(norm_date("15/07/2024 18:30:05").as_deref(), Some("2024:07:15 18:30:05"));
        assert_eq!(norm_date("2024:07:15 18:30:00+02:00").as_deref(), Some("2024:07:15 18:30:00+02:00"));
        assert_eq!(norm_date("2024-07-15T18:30:00-05:00").as_deref(), Some("2024:07:15 18:30:00-05:00"));
        assert_eq!(norm_date("2024-07-15").as_deref(), Some("2024:07:15 00:00:00"));
        assert!(norm_date("2024-13-15 10:00").is_none());
        assert!(norm_date("hello").is_none());
        assert_eq!(norm_offset("+1").as_deref(), Some("+01:00"));
        assert_eq!(norm_offset("-0530").as_deref(), Some("-05:30"));
        assert_eq!(pretty_date("2024:07:15 18:30:00+02:00"), "2024-07-15 18:30:00+02:00");
    }

    #[test]
    fn names() {
        let d = |n: &str| date_from_name(n);
        assert_eq!(d("IMG_20240715_183012.jpg").as_deref(), Some("2024:07:15 18:30:12"));
        assert_eq!(d("VID_20240715_183012.mp4").as_deref(), Some("2024:07:15 18:30:12"));
        assert_eq!(d("PXL_20240715_183012345.jpg").as_deref(), Some("2024:07:15 18:30:12"));
        assert_eq!(d("IMG-20240715-WA0001.jpg").as_deref(), Some("2024:07:15 12:00:00"));
        assert_eq!(d("Screenshot_2024-07-15-18-30-12.png").as_deref(), Some("2024:07:15 18:30:12"));
        assert_eq!(d("WhatsApp Image 2024-07-15 at 18.30.12.jpeg").as_deref(), Some("2024:07:15 18:30:12"));
        assert_eq!(d("vacanze.jpg"), None);
    }

    #[test]
    fn gps() {
        assert_eq!(parse_gps("44.8378, 11.6198"), Some((44.8378, 11.6198)));
        assert_eq!(parse_gps("-33.9 151.2"), Some((-33.9, 151.2)));
        assert_eq!(parse_gps("95, 10"), None);
        let a = gps_args(Kind::Photo, Some((44.5, -11.25)), Some(-3.0));
        assert!(a.contains(&"-GPS:GPSLatitudeRef=44.5".to_string()));
        assert!(a.contains(&"-GPS:GPSLongitude=-11.25".to_string()));
        assert!(a.contains(&"-GPS:GPSAltitudeRef=1".to_string()));
        let v = gps_args(Kind::Video, Some((44.5, 11.25)), None);
        assert_eq!(v[0], "-Keys:GPSCoordinates=44.5, 11.25");
    }

    /// Template round trip with the real ExifTool on a JPEG and an MP4.
    #[test]
    fn template_roundtrip() {
        use super::super::metadata::{read, write};
        let Some(exe) = crate::core::deps::find_tool("exiftool") else { return };
        let Some(ff) = crate::core::deps::Deps::detect(None).ff() else { return };
        let dir = std::env::temp_dir().join("mt_tpl_test");
        let _ = std::fs::create_dir_all(&dir);
        let jpg = dir.join("IMG_20240715_183012.jpg");
        image::RgbImage::from_pixel(32, 24, image::Rgb([10, 200, 30])).save(&jpg).unwrap();
        let mp4 = dir.join("VID_20230102_101112.mp4");
        let (ok, _, e) = ff
            .exec(&["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10", "-t", "1",
                "-pix_fmt", "yuv420p", mp4.to_str().unwrap()].iter().map(|x| x.to_string()).collect::<Vec<_>>())
            .unwrap();
        assert!(ok, "{e}");
        for (file, kind) in [(&jpg, Kind::Photo), (&mp4, Kind::Video)] {
            let rows = read(&exe, file).unwrap();
            let mut form = Form::new(kind, &rows);
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            for f in form.fields.iter_mut().flatten() {
                match f.def.label {
                    "Title" => f.value = "Mare à Goro".into(),
                    "Author" => f.value = "zafirho".into(),
                    "Keywords" => f.value = "mare; estate".into(),
                    "Position (latitude, longitude)" => f.value = "44.8378, 12.2981".into(),
                    "Date taken" | "Recording date" => f.value = pretty_date(&date_from_name(&name).unwrap()),
                    "Model" => f.value = "Pixel 8".into(),
                    _ => {}
                }
            }
            assert!(form.invalid().is_none());
            write(&exe, &form.args(), std::slice::from_ref(file)).unwrap();
            let back = Form::new(kind, &read(&exe, file).unwrap());
            let get = |l: &str| back.fields.iter().flatten().find(|f| f.def.label == l).unwrap().value.clone();
            assert_eq!(get("Title"), "Mare à Goro", "{kind:?}");
            assert_eq!(get("Author"), "zafirho", "{kind:?}");
            assert_eq!(get("Keywords"), "mare; estate", "{kind:?}");
            assert_eq!(get("Model"), "Pixel 8", "{kind:?}");
            assert_eq!(get("Position (latitude, longitude)"), "44.8378, 12.2981", "{kind:?}");
            let date = if kind == Kind::Photo { get("Date taken") } else { get("Recording date") };
            assert!(date.starts_with(&pretty_date(&date_from_name(&name).unwrap())[..16]), "{kind:?} {date}");
        }
    }
}

#[cfg(test)]
mod i18n_tests {
    use super::*;
    #[test]
    fn template_texts_translated() {
        let table = crate::i18n::italian_table();
        let mut missing = Vec::new();
        for k in [Kind::Photo, Kind::Video, Kind::Other] {
            for s in sections(k) {
                for t in std::iter::once(s.title).chain(s.fields.iter().flat_map(|f| [f.label, f.hint])) {
                    if !t.is_empty() && !table.contains_key(t) && !missing.contains(&t) {
                        missing.push(t);
                    }
                }
            }
        }
        assert!(missing.is_empty(), "missing Italian: {missing:#?}");
    }
}
