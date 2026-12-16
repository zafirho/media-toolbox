//! Diagnosis and recovery of corrupted videos. Originals are never modified:
//! results go into a <name>_recovery folder.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::core::ffmpeg::{Ff, p, s};
use crate::core::job::Job;
use crate::core::proc::tail;
use crate::theme;
use crate::tr;
use crate::widgets::{self, FileList};

use super::{Category, Env, Tool};

const MB: u64 = 1024 * 1024;
const H264_OK: [u8; 6] = [1, 5, 6, 7, 8, 9];
const HEVC_OK: [u8; 9] = [1, 19, 20, 32, 33, 34, 35, 39, 40];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Codec {
    H264,
    Hevc,
}
impl Codec {
    fn name(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
        }
    }
}

#[derive(Clone, Debug)]
struct BoxInfo {
    off: u64,
    size: u64,
    typ: String,
    hdr: u64,
    truncated: bool,
    invalid: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Esito {
    Destroyed,
    Healthy,
    Partial,
    Recoverable,
    Unclear,
    /// Decodes fine, but the timeline is broken (holes, timestamps going
    /// back, audio/video out of step): typical of videos joined by copying
    /// streams. Players such as VLC can freeze or crash on them.
    Timeline,
}

struct Diag {
    esito: Esito,
    mdat: Option<BoxInfo>,
}

fn file_type(head: &[u8]) -> &'static str {
    if head.len() >= 8 && &head[4..8] == b"ftyp" {
        return "MP4/MOV";
    }
    if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return "Matroska/WebM";
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"AVI " {
        return "AVI";
    }
    if head.starts_with(b"FLV") {
        return "FLV";
    }
    if !head.is_empty() && head.iter().all(|&b| b == 0) {
        return "zeroed header";
    }
    "unknown"
}

fn zero_fraction(path: &Path, size: u64) -> Result<f64> {
    if size == 0 {
        return Ok(1.0);
    }
    let n = 48u64;
    let blk = MB.min(size);
    let mut f = File::open(path)?;
    let (mut zeros, mut tot) = (0u64, 0u64);
    let mut buf = vec![0u8; blk as usize];
    for i in 0..n {
        let pos = if n == 1 {
            0
        } else {
            i * (size - blk) / (n - 1)
        };
        f.seek(SeekFrom::Start(pos))?;
        let k = f.read(&mut buf)?;
        zeros += buf[..k].iter().filter(|&&b| b == 0).count() as u64;
        tot += k as u64;
    }
    Ok(if tot > 0 {
        zeros as f64 / tot as f64
    } else {
        1.0
    })
}

fn read_boxes(path: &Path, size: u64) -> Result<Vec<BoxInfo>> {
    let mut f = File::open(path)?;
    let mut out = Vec::new();
    let mut pos = 0u64;
    while pos + 8 <= size {
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 8];
        if f.read(&mut h)? < 8 {
            break;
        }
        let mut sz = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
        let typ = &h[4..8];
        let mut hl = 8;
        if sz == 1 {
            let mut e = [0u8; 8];
            if f.read(&mut e)? < 8 {
                break;
            }
            sz = u64::from_be_bytes(e);
            hl = 16;
        } else if sz == 0 {
            sz = size - pos;
        }
        if !typ.iter().all(|&c| (0x20..=0x7e).contains(&c)) {
            out.push(BoxInfo {
                off: pos,
                size: 0,
                typ: "??".into(),
                hdr: hl,
                truncated: true,
                invalid: true,
            });
            break;
        }
        out.push(BoxInfo {
            off: pos,
            size: sz,
            typ: String::from_utf8_lossy(typ).into_owned(),
            hdr: hl,
            truncated: pos + sz > size,
            invalid: false,
        });
        if sz < hl {
            break;
        }
        pos += sz;
    }
    Ok(out)
}

fn try_decode(ff: &Ff, path: &Path) -> (u64, Vec<String>) {
    let args = vec![
        s("-v"),
        s("error"),
        s("-stats"),
        s("-i"),
        p(path),
        s("-map"),
        s("0:v:0"),
        s("-f"),
        s("null"),
        s("-"),
    ];
    let Ok((_, _, err)) = ff.exec(&args) else {
        return (0, vec![]);
    };
    let text = err.replace('\r', "\n");
    let mut frames = 0;
    let mut errors = Vec::new();
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(rest) = l.strip_prefix("frame=") {
            if let Some(n) = rest.split_whitespace().next().and_then(|x| x.parse().ok()) {
                frames = n;
            }
        } else {
            errors.push(l.to_string());
        }
    }
    (frames, errors)
}

fn esito_name(e: &Esito) -> &'static str {
    match e {
        Esito::Destroyed => tr!("DESTROYED"),
        Esito::Healthy => tr!("HEALTHY"),
        Esito::Partial => tr!("PARTIAL"),
        Esito::Recoverable => tr!("RECOVERABLE"),
        Esito::Unclear => tr!("UNCLEAR"),
        Esito::Timeline => tr!("BROKEN TIMELINE"),
    }
}

fn diagnose(ff: &Ff, job: &Job, path: &Path) -> Result<Diag> {
    job.log("=".repeat(60));
    job.log(format!("FILE: {}", path.display()));
    let size = std::fs::metadata(path)?.len();
    job.log(tr!(
        "Size: {s} MB",
        s = format!("{:.2}", size as f64 / MB as f64)
    ));
    if size == 0 {
        job.log(tr!(
            "RESULT: the file is empty (0 bytes). There is nothing to recover."
        ));
        return Ok(Diag {
            esito: Esito::Destroyed,
            mdat: None,
        });
    }
    let mut head = [0u8; 16];
    let k = File::open(path)?.read(&mut head)?;
    let tipo = file_type(&head[..k]);
    let zeros = zero_fraction(path, size)?;
    job.log(tr!("Type (from the first bytes): {t}", t = tipo));
    job.log(tr!(
        "Zero bytes in the file (sampled): {z}%",
        z = format!("{:.1}", zeros * 100.0)
    ));
    let (mut moov, mut moof, mut mdat) = (false, false, None::<BoxInfo>);
    let _ = moof;
    if tipo == "MP4/MOV" {
        let boxes = read_boxes(path, size)?;
        job.log(tr!("MP4 structure (top-level boxes):"));
        for b in &boxes {
            let note = if b.invalid {
                tr!(" [INVALID: unreadable data from here on]")
            } else if b.truncated {
                tr!(" [TRUNCATED: declares more bytes than there are]")
            } else {
                ""
            };
            job.log(format!(
                "  offset {:>12}  {:<5} {:>10.2} MB{note}",
                b.off,
                b.typ,
                b.size as f64 / MB as f64
            ));
        }
        moov = boxes.iter().any(|b| b.typ == "moov" && !b.truncated);
        moof = boxes.iter().any(|b| b.typ == "moof");
        mdat = boxes.iter().find(|b| b.typ == "mdat").cloned();
        if !moov && !moof {
            job.log(tr!("-> The 'moov' index is missing: typical of a recording that was interrupted (crash or power off)."));
        }
    }
    let probe = ff.probe(path);
    job.log(format!(
        "ffprobe: {}",
        if probe.is_ok() {
            tr!("reads the file")
        } else {
            tr!("CANNOT read the file")
        }
    ));
    let (mut frames, mut errors) = (0, vec![]);
    if let Ok(info) = &probe {
        job.log(format!(
            "   {} {}x{} {:.2} fps, {:.1} s",
            info.video_codec, info.width, info.height, info.fps, info.duration
        ));
        (frames, errors) = try_decode(ff, path);
        job.log(tr!(
            "Test decode: {f} frames, {e} error messages",
            f = frames,
            e = errors.len()
        ));
        for e in errors.iter().take(5) {
            job.log(format!("   - {}", e.chars().take(150).collect::<String>()));
        }
    } else if let Err(e) = &probe {
        job.log(format!("   {}", tail(&format!("{e:#}"), 3)));
    }
    let playable = probe.is_ok() && frames > 0;
    // time-stamp complaints are a timeline problem, not damaged pictures
    let is_ts = |l: &str| {
        l.contains("monotonic") || l.contains("Last message repeated") || l.contains("Non-monotonous")
    };
    let ts_msgs = errors.iter().filter(|l| is_ts(l)).count();
    errors.retain(|l| !is_ts(l));
    let mut issues = Vec::new();
    if playable {
        issues = timeline_issues(ff, path);
        if ts_msgs > 0 {
            issues.push(tr!("{n} warnings about time stamps that do not increase", n = ts_msgs));
        }
        if issues.is_empty() {
            job.log(tr!("Timeline: continuous, audio and video in step"));
        } else {
            job.log(tr!("Timeline problems ({n}):", n = issues.len()));
            for i in &issues {
                job.log(format!("   - {i}"));
            }
        }
    }
    let (esito, msg) = if zeros > 0.97 {
        (
            Esito::Destroyed,
            tr!(
                "the file is almost all zeros: the video data is gone. Recovery is practically impossible."
            ),
        )
    } else if playable && errors.is_empty() && !issues.is_empty() {
        (
            Esito::Timeline,
            tr!(
                "the pictures are intact, but the timeline has holes or jumps (typical of videos joined without re-encoding): players like VLC can freeze, skip or crash. Repairable by rebuilding the timeline."
            ),
        )
    } else if playable && errors.is_empty() {
        (
            Esito::Healthy,
            tr!(
                "it reads and decodes without errors. It is not corrupted (the problem is elsewhere, e.g. the player)."
            ),
        )
    } else if playable {
        (
            Esito::Partial,
            tr!("it reads but with errors: probably partly recoverable."),
        )
    } else if mdat.is_some() && !moov && zeros < 0.9 {
        (
            Esito::Recoverable,
            tr!(
                "the index is missing but the video data is there: recoverable by rebuilding the frames (carving)."
            ),
        )
    } else if tipo == "unknown" || tipo == "zeroed header" {
        (
            Esito::Unclear,
            tr!("unreadable header: trying anyway, but the chances are low."),
        )
    } else {
        (
            Esito::Unclear,
            tr!("not clear: trying the automatic attempts."),
        )
    };
    job.log(format!(
        "\n{}: {} - {msg}",
        tr!("RESULT"),
        esito_name(&esito)
    ));
    Ok(Diag { esito, mdat })
}

// ─── Timeline (holes, timestamps going back, audio/video out of step) ───

struct Pk {
    t: Option<f64>,
    dur: f64,
}

/// Packets of one stream in file order (dts, or pts when dts is missing).
fn packets(ff: &Ff, path: &Path, sel: &str) -> Vec<Pk> {
    let args: Vec<String> = [
        "-v", "error", "-select_streams", sel, "-show_entries",
        "packet=dts_time,pts_time,duration_time", "-of", "csv=p=0",
    ]
    .iter()
    .map(|x| x.to_string())
    .chain([p(path)])
    .collect();
    let Ok((_, out, _)) = crate::core::proc::run_capture(&ff.ffprobe, &args) else {
        return vec![];
    };
    String::from_utf8_lossy(&out)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            // order of the fields in the output: pts, dts, duration
            let f: Vec<Option<f64>> = l.split(',').map(|x| x.trim().parse().ok()).collect();
            let pts = f.first().copied().flatten();
            let dts = f.get(1).copied().flatten();
            Pk { t: dts.or(pts), dur: f.get(2).copied().flatten().unwrap_or(0.0) }
        })
        .collect()
}

/// (first time, end time, problems) of one stream.
fn stream_issues(pk: &[Pk], kind: &str) -> (f64, f64, Vec<String>) {
    let mut out = Vec::new();
    let mut durs: Vec<f64> = pk.iter().map(|x| x.dur).filter(|d| *d > 0.0).collect();
    durs.sort_by(|a, b| a.total_cmp(b));
    let nominal = durs.get(durs.len() / 2).copied().unwrap_or(0.04);
    let hole = (nominal * 4.0).max(0.25);
    let missing = pk.iter().filter(|x| x.t.is_none()).count();
    if missing > 0 {
        out.push(tr!("{kind}: {n} packets without time stamps", kind = kind, n = missing));
    }
    let ts: Vec<(f64, f64)> = pk.iter().filter_map(|x| x.t.map(|t| (t, x.dur))).collect();
    let (mut holes, mut back) = (0usize, 0usize);
    for w in ts.windows(2) {
        let (a, b) = (w[0].0, w[1].0);
        if b < a - 1e-4 {
            back += 1;
            if back <= 3 {
                out.push(tr!("{kind}: time goes back at {t} ({a} → {b} s)", kind = kind,
                    t = mmss(a), a = format!("{a:.3}"), b = format!("{b:.3}")));
            }
        } else if b - a > hole {
            holes += 1;
            if holes <= 5 {
                out.push(tr!("{kind}: hole of {d} s at {t}", kind = kind,
                    d = format!("{:.2}", b - a - w[0].1.max(0.0)), t = mmss(a)));
            }
        }
    }
    if back > 3 {
        out.push(tr!("{kind}: … {n} jumps back in total", kind = kind, n = back));
    }
    if holes > 5 {
        out.push(tr!("{kind}: … {n} holes in total", kind = kind, n = holes));
    }
    let first = ts.iter().map(|x| x.0).fold(f64::INFINITY, f64::min);
    let end = ts.iter().map(|x| x.0 + x.1).fold(f64::NEG_INFINITY, f64::max);
    (first, end, out)
}

fn mmss(t: f64) -> String {
    let t = t.max(0.0);
    format!("{:02}:{:05.2}", (t / 60.0) as u64, t % 60.0)
}

/// Problems in the timeline of the first video and audio streams.
pub(crate) fn timeline_issues(ff: &Ff, path: &Path) -> Vec<String> {
    let v = packets(ff, path, "v:0");
    let a = packets(ff, path, "a:0");
    let mut out = Vec::new();
    if v.len() < 2 {
        return out;
    }
    let (v0, v1, mut iv) = stream_issues(&v, tr!("video"));
    out.append(&mut iv);
    if a.len() >= 2 {
        let (a0, a1, mut ia) = stream_issues(&a, tr!("audio"));
        out.append(&mut ia);
        if (a0 - v0).abs() > 0.3 {
            out.push(tr!("audio and video start {d} s apart", d = format!("{:.2}", (a0 - v0).abs())));
        }
        if (a1 - v1).abs() > 0.5 {
            out.push(tr!("audio ends at {a}, video at {v}", a = mmss(a1), v = mmss(v1)));
        }
    }
    out
}

/// Re-encodes onto a clean timeline: constant frame rate (holes filled by
/// repeating the last frame), audio re-synchronised and padded with silence,
/// one frame size for the whole video.
fn timeline_fix(ff: &Ff, job: &Job, path: &Path, out: &Path, base: f32, span: f32) -> Result<()> {
    let info = ff.probe(path)?;
    let fps = if info.fps > 0.0 && !info.fps_str.is_empty() { info.fps_str.clone() } else { "30".into() };
    let (w, h) = ((info.disp_width.max(2) & !1), (info.disp_height.max(2) & !1));
    let vf = format!(
        "fps={fps},scale={w}:{h}:force_original_aspect_ratio=decrease:out_range=tv,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,format=yuv420p"
    );
    let args = vec![
        s("-y"), s("-fflags"), s("+genpts+discardcorrupt"), s("-i"), p(path),
        s("-map"), s("0:v:0"), s("-map"), s("0:a:0?"), s("-map_metadata"), s("0"),
        s("-vf"), vf, s("-fps_mode"), s("cfr"),
        s("-c:v"), s("libx264"), s("-preset"), s("medium"), s("-crf"), s("18"),
        s("-profile:v"), s("high"), s("-color_range"), s("tv"), s("-colorspace"), s("bt709"),
        s("-color_primaries"), s("bt709"), s("-color_trc"), s("bt709"),
        s("-af"), s("aresample=async=1000:first_pts=0,apad"),
        s("-c:a"), s("aac"), s("-b:a"), s("192k"), s("-ar"), s("48000"),
        s("-shortest"), s("-movflags"), s("+faststart"), p(out),
    ];
    ff.run(&args, job, info.duration, base, span)
}

// ─── Recupero 1: copia tollerante ───────────────────────────────────

fn remux_tolerant(ff: &Ff, path: &Path, dir: &Path) -> Option<PathBuf> {
    let out = dir.join("attempt1_remux.mkv");
    let args = vec![
        s("-y"),
        s("-v"),
        s("error"),
        s("-err_detect"),
        s("ignore_err"),
        s("-fflags"),
        s("+genpts+discardcorrupt+igndts"),
        s("-analyzeduration"),
        s("200M"),
        s("-probesize"),
        s("200M"),
        s("-i"),
        p(path),
        s("-c"),
        s("copy"),
        p(&out),
    ];
    let _ = ff.exec(&args);
    if std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0) < 4096 {
        return None;
    }
    if try_decode(ff, &out).0 > 0 {
        Some(out)
    } else {
        None
    }
}

// ─── Recupero 2: carving dei fotogrammi da 'mdat' ───────────────────

fn nal_valid(m: &[u8], pos: usize, codec: Codec) -> Option<(usize, u8)> {
    let n = m.len();
    if pos + 6 > n {
        return None;
    }
    let l = u32::from_be_bytes(m[pos..pos + 4].try_into().unwrap()) as usize;
    if !(2..=64 * MB as usize).contains(&l) || pos + 4 + l > n {
        return None;
    }
    let b = m[pos + 4];
    if b & 0x80 != 0 {
        return None;
    }
    match codec {
        Codec::H264 => {
            let t = b & 0x1f;
            if !H264_OK.contains(&t) {
                return None;
            }
            Some((l, t))
        }
        Codec::Hevc => {
            let t = (b >> 1) & 0x3f;
            let b2 = m[pos + 5];
            if !HEVC_OK.contains(&t) || (b2 & 7) == 0 || (((b & 1) << 5) | (b2 >> 3)) != 0 {
                return None;
            }
            Some((l, t))
        }
    }
}

/// Controllo severo per ritrovare l'inizio di un fotogramma dopo dati estranei (es. audio).
fn plausible(m: &[u8], j: usize, codec: Codec, lmax: usize) -> bool {
    let Some((l, t)) = nal_valid(m, j, codec) else {
        return false;
    };
    if l > lmax {
        return false;
    }
    let n = m.len();
    match codec {
        Codec::H264 if t == 1 || t == 5 => j + 5 < n && m[j + 5] & 0x80 != 0,
        Codec::Hevc if [1, 19, 20].contains(&t) => j + 6 < n && m[j + 6] & 0x80 != 0,
        _ => l <= 4096,
    }
}

fn extract_nals(
    m: &[u8],
    start: usize,
    end: usize,
    codec: Codec,
    limit: Option<usize>,
    job: Option<&Job>,
) -> Vec<(usize, usize, u8)> {
    let mut pos = start;
    let mut nals = Vec::new();
    let mut lmax_seen = 0;
    let m = &m[..end];
    while pos + 6 <= end {
        if limit.is_some_and(|l| nals.len() >= l) {
            break;
        }
        if let Some((l, t)) = nal_valid(m, pos, codec) {
            nals.push((pos + 4, l, t));
            lmax_seen = lmax_seen.max(l);
            pos += 4 + l;
            if let Some(j) = job {
                if nals.len() % 5000 == 0 {
                    j.progress(0.2 + 0.6 * (pos - start) as f32 / (end - start).max(1) as f32);
                    if j.cancelled() {
                        break;
                    }
                }
            }
            continue;
        }
        let lmax = (64 * 1024).max(4 * lmax_seen);
        let lim = (pos + 8 * MB as usize).min(end.saturating_sub(6));
        match (pos + 1..lim).find(|&j| plausible(m, j, codec, lmax)) {
            Some(j) => pos = j,
            None => break,
        }
    }
    nals
}

fn params_from_reference(ff: &Ff, refp: &Path, codec: Codec) -> Vec<Vec<u8>> {
    let bsf = match codec {
        Codec::H264 => "h264_mp4toannexb",
        Codec::Hevc => "hevc_mp4toannexb",
    };
    let tmp = std::env::temp_dir().join("mediatoolbox_ref_params.bin");
    let args = vec![
        s("-y"),
        s("-v"),
        s("error"),
        s("-i"),
        p(refp),
        s("-map"),
        s("0:v:0"),
        s("-c"),
        s("copy"),
        s("-bsf:v"),
        s(bsf),
        s("-frames:v"),
        s("3"),
        s("-f"),
        s(codec.name()),
        p(&tmp),
    ];
    let _ = ff.exec(&args);
    let Ok(data) = std::fs::read(&tmp) else {
        return vec![];
    };
    let types: &[u8] = match codec {
        Codec::H264 => &[7, 8],
        Codec::Hevc => &[32, 33, 34],
    };
    let mut out = Vec::new();
    let mut seen = Vec::new();
    // separa sui codici di inizio 00 00 01
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    for (k, &st) in starts.iter().enumerate() {
        let en = starts.get(k + 1).map(|&e| e - 3).unwrap_or(data.len());
        let mut x = data[st..en].to_vec();
        while x.last() == Some(&0) {
            x.pop();
        }
        if x.is_empty() {
            continue;
        }
        let t = match codec {
            Codec::H264 => x[0] & 0x1f,
            Codec::Hevc => (x[0] >> 1) & 0x3f,
        };
        if types.contains(&t) && !seen.contains(&t) {
            seen.push(t);
            out.push(x);
        }
    }
    out
}

fn carving(
    ff: &Ff,
    job: &Job,
    path: &Path,
    d: &Diag,
    dir: &Path,
    reference: Option<&Path>,
    fps: f64,
) -> Result<Option<PathBuf>> {
    let Some(mdat) = &d.mdat else {
        job.log(tr!("   carving: no 'mdat' block found, skipping."));
        return Ok(None);
    };
    let f = File::open(path)?;
    // SAFETY: file aperto in sola lettura; l'originale non viene modificato durante la lettura.
    let m = unsafe { memmap2::Mmap::map(&f)? };
    let size = m.len();
    let start = (mdat.off + mdat.hdr) as usize;
    let end = if mdat.size > 0 {
        size.min((mdat.off + mdat.size) as usize)
    } else {
        size
    };
    let probe_end = end.min(start + 50 * MB as usize);
    let a = extract_nals(&m, start, probe_end, Codec::H264, Some(400), None).len();
    let b = extract_nals(&m, start, probe_end, Codec::Hevc, Some(400), None).len();
    let codec = if b > a { Codec::Hevc } else { Codec::H264 };
    job.log(tr!(
        "   carving: most likely codec {c} (NAL units recognised at the start: h264={a}, hevc={b})",
        c = codec.name().to_uppercase(),
        a = a,
        b = b
    ));
    if a.max(b) < 3 {
        job.log(tr!("   carving: no H.264/HEVC frames recognised in the data. Different format or destroyed data."));
        return Ok(None);
    }
    let nals = extract_nals(&m, start, end, codec, None, Some(job));
    job.check()?;
    job.log(tr!(
        "   carving: found {n} video units in the whole file",
        n = nals.len()
    ));
    let param_types: &[u8] = match codec {
        Codec::H264 => &[7, 8],
        Codec::Hevc => &[32, 33, 34],
    };
    let idr: &[u8] = match codec {
        Codec::H264 => &[5],
        Codec::Hevc => &[19, 20],
    };
    let in_band = nals.iter().take(300).any(|n| param_types.contains(&n.2));
    let mut extra = Vec::new();
    if !in_band {
        let Some(r) = reference else {
            job.log(tr!("   carving: the codec parameters are not in the file. A reference video recorded with the same settings is needed."));
            return Ok(None);
        };
        extra = params_from_reference(ff, r, codec);
        if extra.is_empty() {
            job.log(tr!(
                "   carving: cannot read the parameters from the reference file (different codec?)."
            ));
            return Ok(None);
        }
        job.log(tr!(
            "   carving: codec parameters taken from the reference file ({n} blocks)",
            n = extra.len()
        ));
    }
    let raw = dir.join(format!("attempt2_{}.bin", codec.name()));
    let sc = [0u8, 0, 0, 1];
    let mut written = 0;
    let mut started = false;
    {
        let mut o = std::io::BufWriter::new(File::create(&raw)?);
        for e in &extra {
            o.write_all(&sc)?;
            o.write_all(e)?;
        }
        for &(pos, l, t) in &nals {
            if !started {
                if param_types.contains(&t) || idr.contains(&t) {
                    started = true;
                } else {
                    continue;
                }
            }
            o.write_all(&sc)?;
            o.write_all(&m[pos..pos + l])?;
            let is_frame = match codec {
                Codec::H264 => t == 1 || t == 5,
                Codec::Hevc => t < 10 || (19..=21).contains(&t),
            };
            if is_frame {
                written += 1;
            }
        }
    }
    if written == 0 {
        job.log(tr!(
            "   carving: no usable frame (the first key frame is missing)."
        ));
        return Ok(None);
    }
    let out = dir.join("attempt2_recovered.mp4");
    let args = vec![
        s("-y"),
        s("-v"),
        s("error"),
        s("-fflags"),
        s("+genpts"),
        s("-f"),
        s(codec.name()),
        s("-r"),
        s(fps),
        s("-i"),
        p(&raw),
        s("-c:v"),
        s("copy"),
        s("-movflags"),
        s("+faststart"),
        p(&out),
    ];
    let _ = ff.exec(&args);
    if std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0) < 4096 {
        return Ok(None);
    }
    let frames = try_decode(ff, &out).0;
    job.log(tr!(
        "   carving: rebuilt {f} frames at {fps} fps (no audio)",
        f = frames,
        fps = fps
    ));
    Ok(if frames > 0 { Some(out) } else { None })
}

fn repair(
    ff: &Ff,
    job: &Job,
    path: &Path,
    d: &Diag,
    reference: Option<&Path>,
    fps: f64,
) -> Result<Option<PathBuf>> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let dir = path.with_file_name(format!("{stem}_recovery"));
    std::fs::create_dir_all(&dir)?;
    job.log(tr!(
        "\n>>> Recovery attempts (results in: {d})",
        d = dir.display()
    ));
    if d.esito == Esito::Timeline {
        let _ = std::fs::remove_dir(&dir);
        let out = path.with_file_name(format!("{stem}_fixed.mp4"));
        job.log(tr!(" Rebuilding the timeline (re-encoding, high quality)…"));
        timeline_fix(ff, job, path, &out, 0.0, 1.0)?;
        let left = timeline_issues(ff, &out);
        if left.is_empty() {
            job.log(tr!("    SUCCESS: {f}", f = out.display()));
        } else {
            job.log(tr!("    done, but some problems remain: {p}", p = left.join("; ")));
        }
        return Ok(Some(out));
    }
    job.log(tr!(" 1) error-tolerant copy into MKV…"));
    if let Some(o) = remux_tolerant(ff, path, &dir) {
        job.log(tr!("    SUCCESS: {f}", f = o.display()));
        if !timeline_issues(ff, &o).is_empty() {
            let fixed = dir.join(format!("{stem}_fixed.mp4"));
            job.log(tr!(" Rebuilding the timeline (re-encoding, high quality)…"));
            if timeline_fix(ff, job, &o, &fixed, 0.0, 1.0).is_ok() {
                job.log(tr!("    SUCCESS: {f}", f = fixed.display()));
                return Ok(Some(fixed));
            }
        }
        return Ok(Some(o));
    }
    job.log(tr!("    failed."));
    job.log(tr!(
        " 2) rebuilding the frames from the raw data (carving)…"
    ));
    if d.esito == Esito::Destroyed {
        job.log(tr!("    skipped: the file is practically empty."));
        return Ok(None);
    }
    let r = carving(ff, job, path, d, &dir, reference, fps)?;
    match &r {
        Some(o) => job.log(tr!(
            "    SUCCESS: {f}. If the colours look wrong use “Colour check & fix”.",
            f = o.display()
        )),
        None => job.log(tr!("    failed.")),
    }
    Ok(r)
}

pub struct Recover {
    list: FileList,
    reference: Option<PathBuf>,
    fps: f64,
    repair: bool,
    rebuild_all: bool,
    job: Job,
}

impl Recover {
    pub fn new(ctx: &egui::Context) -> Self {
        Recover {
            list: FileList::new(&[], "Files"),
            reference: None,
            fps: 30.0,
            repair: true,
            rebuild_all: false,
            job: Job::new(ctx),
        }
    }
}

impl Tool for Recover {
    fn id(&self) -> &'static str {
        "recover"
    }
    fn name(&self) -> &'static str {
        tr!("Repair broken videos")
    }
    fn icon(&self) -> &'static str {
        "🩹"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        tr!(
            "Finds out whether a broken video can be saved (MP4 structure, zeroed data, test decode, holes and jumps in the timeline) and repairs it: tolerant copy, rebuilt timeline for badly joined videos, or frames rebuilt from the raw data. Originals are never modified."
        )
    }
    fn busy(&self) -> bool {
        self.job.is_running()
    }
    fn on_drop(&mut self, paths: Vec<PathBuf>) {
        self.list.add(paths);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _env: &Env) {
        let running = self.job.is_running();
        widgets::two_columns(
            ui,
            |ui| {
                theme::group(ui, tr!("Broken files"), |ui| {
                    self.list.toolbar(ui, !running);
                    self.list
                        .list(ui, widgets::list_height(ui, 0.35, 180.0), |_, _, _| {});
                });
            },
            |ui| {
                theme::group(ui, tr!("Options"), |ui| {
                    ui.add_enabled_ui(!running, |ui| {
                        ui.checkbox(&mut self.repair, tr!("Also try to recover (otherwise diagnosis only)"));
                        ui.add_enabled(self.repair, egui::Checkbox::new(&mut self.rebuild_all, tr!("Rebuild also the files that look healthy (maximum compatibility)")))
                            .on_hover_text(tr!("Re-encodes into a standard MP4 that every player handles: H.264 at constant frame rate, standard colour range, AAC 48 kHz. Useful when a player still freezes or crashes on a file that seems fine."));
                        ui.add_space(6.0);
                        widgets::file_row(ui, tr!("Reference video:"), &mut self.reference, tr!("Videos"), crate::core::ffmpeg::VIDEO_EXTS);
                        theme::hint(ui, tr!("A video that plays, recorded with the SAME settings (same app/camera, codec, resolution). Needed only when the broken file lacks the codec parameters (typical after a crash)."));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(tr!("Frames per second for rebuilding:"));
                            ui.add(egui::DragValue::new(&mut self.fps).range(1.0..=240.0));
                        });
                    });
                });
            },
        );
        theme::hint(
            ui,
            tr!("The full report appears in the log at the bottom (click “Log” to open it)."),
        );
    }

    fn footer(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let reason = if env.deps.ff().is_none() {
                    tr!("ffmpeg is missing")
                } else if self.list.files.is_empty() {
                    tr!("Add at least one file")
                } else {
                    ""
                };
                let label = if self.repair {
                    format!("🩹  {}", tr!("Diagnose and recover"))
                } else {
                    format!("🔬  {}", tr!("Diagnose only"))
                };
                if theme::primary(ui, &label, !running && reason.is_empty(), reason) {
                    let (ff, files, r, fps, rep, all) = (
                        env.deps.ff().unwrap(),
                        self.list.files.clone(),
                        self.reference.clone(),
                        self.fps,
                        self.repair,
                        self.rebuild_all,
                    );
                    self.job.start(tr!("Diagnosis…"), move |job| {
                        let mut summary = Vec::new();
                        for (i, f) in files.iter().enumerate() {
                            job.check()?;
                            job.status(format!(
                                "[{}/{}] {}",
                                i + 1,
                                files.len(),
                                f.file_name().unwrap_or_default().to_string_lossy()
                            ));
                            job.progress(i as f32 / files.len() as f32);
                            let mut d = diagnose(&ff, job, f)?;
                            let mut rec = None;
                            if rep && all && d.esito == Esito::Healthy {
                                // rebuilt the same way as a broken timeline
                                d.esito = Esito::Timeline;
                            }
                            if rep && d.esito != Esito::Healthy {
                                rec = repair(&ff, job, f, &d, r.as_deref(), fps)?;
                                if let Some(o) = &rec {
                                    job.add_output(o.clone());
                                }
                            }
                            summary.push(format!(
                                "{}: {}{}",
                                f.file_name().unwrap_or_default().to_string_lossy(),
                                esito_name(&d.esito),
                                rec.map(|o| format!(" -> {} {}", tr!("recovered:"), o.display()))
                                    .unwrap_or_default()
                            ));
                        }
                        job.log(format!(
                            "\n{}\n{}\n  {}",
                            "=".repeat(60),
                            tr!("SUMMARY"),
                            summary.join("\n  ")
                        ));
                        Ok(summary.join(" · "))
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
    fn nal_h264() {
        // [len=5][0x65 = IDR][..]
        let m = [0, 0, 0, 5, 0x65, 0x88, 1, 2, 3, 0, 0, 0, 2, 0x41, 0x9a];
        assert_eq!(nal_valid(&m, 0, Codec::H264), Some((5, 5)));
        let v = extract_nals(&m, 0, m.len(), Codec::H264, None, None);
        assert_eq!(v.len(), 2);
        assert_eq!(file_type(b"\0\0\0\x18ftypmp42"), "MP4/MOV");
    }

    fn media() -> Option<(crate::core::ffmpeg::Ff, std::path::PathBuf)> {
        let dir = std::path::PathBuf::from(std::env::var("MT_MEDIA").ok()?);
        Some((crate::core::deps::Deps::detect(None).ff()?, dir))
    }

    #[test]
    fn recover_real() {
        let Some((ff, d)) = media() else { return };
        // simula un crash: MP4 con moov in fondo, troncato (moov perso)
        let src = d.join("rec_src.mp4");
        let (ok, _, e) = ff
            .exec(&[
                s("-y"),
                s("-v"),
                s("error"),
                s("-i"),
                p(&d.join("clip.mp4")),
                s("-c"),
                s("copy"),
                p(&src),
            ])
            .unwrap();
        assert!(ok, "{e}");
        let data = std::fs::read(&src).unwrap();
        let boxes = read_boxes(&src, data.len() as u64).unwrap();
        // tieni solo ftyp + mdat (l'indice moov va perso come in un crash)
        let mut bytes = Vec::new();
        for b in boxes.iter().filter(|b| b.typ == "ftyp" || b.typ == "mdat") {
            bytes.extend_from_slice(&data[b.off as usize..(b.off + b.size) as usize]);
        }
        let broken = d.join("rec_broken.mp4");
        std::fs::write(&broken, &bytes).unwrap();
        let job = Job::new(&egui::Context::default());
        let diag = diagnose(&ff, &job, &broken).unwrap();
        assert_eq!(diag.esito, Esito::Recoverable);
        // senza parametri in banda serve il riferimento
        let out = repair(&ff, &job, &broken, &diag, Some(&d.join("clip.mp4")), 25.0).unwrap();
        let out = out.expect("recupero fallito");
        let (frames, _) = try_decode(&ff, &out);
        println!("{} fotogrammi recuperati", frames);
        assert!(frames >= 140);
    }

    /// Videos joined by copying streams (old Python merge): intact pictures,
    /// broken timeline. They must be detected and repaired.
    #[test]
    fn timeline_detect_and_fix() {
        let Some((ff, d)) = media() else { return };
        let dir = std::env::temp_dir().join("mt_timeline");
        let _ = std::fs::create_dir_all(&dir);
        let run = |a: &[&str]| {
            let a: Vec<String> = a.iter().map(|x| x.to_string()).collect();
            let (ok, _, e) = ff.exec(&a).unwrap();
            assert!(ok, "{e}");
        };
        let j = |n: &str| dir.join(n).to_string_lossy().into_owned();
        run(&["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30", "-f", "lavfi", "-i",
            "sine=f=440:r=48000", "-t", "3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", &j("a.mp4")]);
        run(&["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=25", "-t", "3",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", &j("b.mp4")]);
        std::fs::write(dir.join("l.txt"), "file a.mp4\nfile b.mp4\nfile a.mp4\n").unwrap();
        run(&["-y", "-v", "error", "-f", "concat", "-safe", "0", "-i", &j("l.txt"), "-c", "copy", &j("bad.mp4")]);
        let job = Job::new(&egui::Context::default());
        // a clean video is not flagged
        assert_eq!(diagnose(&ff, &job, &d.join("clip.mp4")).unwrap().esito, Esito::Healthy);
        let bad = dir.join("bad.mp4");
        let diag = diagnose(&ff, &job, &bad).unwrap();
        assert_eq!(diag.esito, Esito::Timeline);
        let out = repair(&ff, &job, &bad, &diag, None, 30.0).unwrap().unwrap();
        assert!(timeline_issues(&ff, &out).is_empty(), "{:?}", timeline_issues(&ff, &out));
        let info = ff.probe(&out).unwrap();
        assert!((info.duration - 9.0).abs() < 0.3, "{}", info.duration);
    }

    /// "Rebuild also healthy files": a full-range 540x960 phone video with
    /// 44.1 kHz audio becomes a standard MP4.
    #[test]
    fn rebuild_for_compatibility() {
        let Some((ff, _)) = media() else { return };
        let dir = std::env::temp_dir().join("mt_compat");
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("phone.mp4");
        let a: Vec<String> = ["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=540x960:rate=30", "-f", "lavfi", "-i",
            "sine=r=44100", "-t", "2", "-c:v", "libx264", "-pix_fmt", "yuvj420p", "-c:a", "aac", "-shortest", src.to_str().unwrap()]
            .iter().map(|x| x.to_string()).collect();
        let (ok, _, e) = ff.exec(&a).unwrap();
        assert!(ok, "{e}");
        let job = Job::new(&egui::Context::default());
        let mut d = diagnose(&ff, &job, &src).unwrap();
        assert_eq!(d.esito, Esito::Healthy);
        d.esito = Esito::Timeline;
        let out = repair(&ff, &job, &src, &d, None, 30.0).unwrap().unwrap();
        let (_, o, _) = crate::core::proc::run_capture(&ff.ffprobe, &["-v", "error", "-show_entries",
            "stream=pix_fmt,color_range,sample_rate,width,height", "-of", "compact", out.to_str().unwrap()]
            .iter().map(|x| x.to_string()).collect::<Vec<_>>()).unwrap();
        let o = String::from_utf8_lossy(&o);
        assert!(o.contains("pix_fmt=yuv420p") && o.contains("color_range=tv"), "{o}");
        assert!(o.contains("width=540") && o.contains("height=960"), "{o}");
        assert!(o.contains("sample_rate=48000"), "{o}");
    }
}
