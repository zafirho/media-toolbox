//! Wrapper per ffmpeg / ffprobe: lettura informazioni, esecuzione con avanzamento,
//! estrazione di fotogrammi.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use super::job::Job;
use super::proc::{command, drain_stderr, run_capture, tail};

#[derive(Clone, Debug)]
pub struct Ff {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct MediaInfo {
    pub width: u32,
    pub height: u32,
    /// Dimensioni "come visualizzate" (rotazione dei metadati applicata).
    pub disp_width: u32,
    pub disp_height: u32,
    pub fps: f64,
    pub fps_str: String,
    pub duration: f64,
    pub has_video: bool,
    pub audio_streams: usize,
    pub audio_codec: String,
    pub video_codec: String,
    pub pix_fmt: String,
    pub rotation: i32,
    pub kbps: f64,
    pub color_info: String,
}

fn parse_rate(s: &str) -> f64 {
    let mut it = s.split('/');
    match (
        it.next().and_then(|a| a.parse::<f64>().ok()),
        it.next().and_then(|b| b.parse::<f64>().ok()),
    ) {
        (Some(a), Some(b)) if b != 0.0 => a / b,
        (Some(a), None) => a,
        _ => 0.0,
    }
}

pub fn s<T: ToString>(v: T) -> String {
    v.to_string()
}

/// Converte un percorso in stringa per la riga di comando.
pub fn p(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Ff {
    pub fn probe(&self, path: &Path) -> Result<MediaInfo> {
        let args = vec![
            s("-v"),
            s("error"),
            s("-show_entries"),
            s(
                "format=duration,bit_rate:stream=index,codec_type,codec_name,width,height,r_frame_rate,avg_frame_rate,pix_fmt,color_range,color_space,color_transfer,color_primaries:stream_side_data=rotation:stream_tags=rotate",
            ),
            s("-of"),
            s("json"),
            p(path),
        ];
        let (ok, out, err) = run_capture(&self.ffprobe, &args)?;
        if !ok {
            bail!(
                "{} {}:\n{}",
                crate::tr!("ffprobe cannot read"),
                path.display(),
                tail(&err, 5)
            );
        }
        let v: serde_json::Value =
            serde_json::from_slice(&out).context(crate::tr!("invalid ffprobe output"))?;
        let mut info = MediaInfo::default();
        let streams = v["streams"].as_array().cloned().unwrap_or_default();
        for st in &streams {
            match st["codec_type"].as_str() {
                Some("video") if !info.has_video => {
                    info.has_video = true;
                    info.width = st["width"].as_u64().unwrap_or(0) as u32;
                    info.height = st["height"].as_u64().unwrap_or(0) as u32;
                    info.video_codec = st["codec_name"].as_str().unwrap_or("").to_string();
                    info.pix_fmt = st["pix_fmt"].as_str().unwrap_or("").to_string();
                    for key in ["avg_frame_rate", "r_frame_rate"] {
                        let r = st[key].as_str().unwrap_or("0/0");
                        let f = parse_rate(r);
                        // Alcuni .mov iPhone dichiarano 600/1: lo scartiamo
                        if f > 0.0 && f <= 240.0 {
                            info.fps = f;
                            info.fps_str = r.to_string();
                            break;
                        }
                    }
                    let mut rot = 0.0;
                    if let Some(sd) = st["side_data_list"].as_array() {
                        for d in sd {
                            if let Some(r) = d["rotation"].as_f64() {
                                rot = r;
                            }
                        }
                    }
                    if rot == 0.0 {
                        rot = st["tags"]["rotate"]
                            .as_str()
                            .and_then(|r| r.parse().ok())
                            .unwrap_or(0.0);
                    }
                    info.rotation = rot.round() as i32;
                    info.color_info = [
                        "color_range",
                        "color_space",
                        "color_transfer",
                        "color_primaries",
                    ]
                    .iter()
                    .map(|k| format!("{k}={}", st[*k].as_str().unwrap_or("?")))
                    .collect::<Vec<_>>()
                    .join("  ");
                }
                Some("audio") => {
                    if info.audio_streams == 0 {
                        info.audio_codec = st["codec_name"].as_str().unwrap_or("").to_string();
                    }
                    info.audio_streams += 1;
                }
                _ => {}
            }
        }
        if info.fps <= 0.0 {
            info.fps = 25.0;
            info.fps_str = "25/1".into();
        }
        info.duration = v["format"]["duration"]
            .as_str()
            .and_then(|d| d.parse().ok())
            .unwrap_or(0.0);
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) as f64;
        info.kbps = if info.duration > 0.0 {
            size * 8.0 / info.duration / 1000.0
        } else {
            0.0
        };
        let (mut w, mut h) = (info.width, info.height);
        if info.rotation.abs() % 180 == 90 {
            std::mem::swap(&mut w, &mut h);
        }
        info.disp_width = w;
        info.disp_height = h;
        Ok(info)
    }

    /// Esegue ffmpeg mostrando l'avanzamento nel `job` tra `base` e `base+span`.
    /// `total` = durata attesa dell'uscita in secondi (0 = sconosciuta).
    pub fn run(&self, args: &[String], job: &Job, total: f64, base: f32, span: f32) -> Result<()> {
        self.run_in(args, job, total, base, span, None)
    }

    pub fn run_in(
        &self,
        args: &[String],
        job: &Job,
        total: f64,
        base: f32,
        span: f32,
        cwd: Option<&Path>,
    ) -> Result<()> {
        job.check()?;
        let mut full = vec![
            s("-hide_banner"),
            s("-nostdin"),
            s("-y"),
            s("-progress"),
            s("pipe:1"),
            s("-nostats"),
            s("-loglevel"),
            s("error"),
        ];
        full.extend_from_slice(args);
        let mut cmd = command(&self.ffmpeg);
        cmd.args(&full)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(c) = cwd {
            cmd.current_dir(c);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow!("{}: {e}", crate::tr!("Cannot start ffmpeg")))?;
        let err = drain_stderr(&mut child);
        let out = child.stdout.take().unwrap();
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if job.cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                bail!(crate::tr!("Cancelled."));
            }
            if let Some(v) = line
                .strip_prefix("out_time_us=")
                .or_else(|| line.strip_prefix("out_time_ms="))
            {
                if let (Ok(us), true) = (v.trim().parse::<f64>(), total > 0.0) {
                    job.progress(base + span * ((us / 1e6) / total).clamp(0.0, 1.0) as f32);
                }
            } else if let Some(sp) = line.strip_prefix("speed=") {
                if sp.trim() != "N/A" {
                    job.ctx_hint_speed(sp.trim());
                }
            }
        }
        let status = child.wait()?;
        let err = err.join().unwrap_or_default();
        if job.cancelled() {
            bail!(crate::tr!("Cancelled."));
        }
        if !status.success() {
            bail!(
                "{}\n{}",
                crate::tr!("ffmpeg reported an error:"),
                tail(&err, 12)
            );
        }
        job.progress(base + span);
        Ok(())
    }

    /// Esecuzione semplice, restituisce (ok, stdout, stderr).
    pub fn exec(&self, args: &[String]) -> Result<(bool, Vec<u8>, String)> {
        let mut full = vec![s("-hide_banner"), s("-nostdin")];
        full.extend_from_slice(args);
        run_capture(&self.ffmpeg, &full)
    }

    /// Un fotogramma come immagine RGBA (gli `args` devono produrre un solo fotogramma).
    pub fn grab_rgba(&self, input_args: &[String], vf: &str) -> Result<image::RgbaImage> {
        let mut args = input_args.to_vec();
        args.extend([s("-frames:v"), s("1")]);
        if !vf.is_empty() {
            args.extend([s("-vf"), vf.to_string()]);
        }
        args.extend([s("-f"), s("image2pipe"), s("-c:v"), s("png"), s("-")]);
        let (ok, out, err) = self.exec(&args)?;
        if !ok || out.is_empty() {
            bail!(
                "{}: {}",
                crate::tr!("Frame extraction failed"),
                tail(&err, 4)
            );
        }
        Ok(image::load_from_memory(&out)?.to_rgba8())
    }

    /// Size of the frames ffmpeg decodes (rotation already applied) and a
    /// filter that forces exactly that size, so raw readers never get frames
    /// of a different shape (rotated phone videos, odd streams…).
    pub fn raw_size(info: &MediaInfo) -> (usize, usize, String) {
        let (w, h) = (info.disp_width.max(2) as usize, info.disp_height.max(2) as usize);
        (w, h, format!("scale={w}:{h}:flags=bicubic,setsar=1"))
    }

    /// Fotogramma grezzo in un formato pixel fisso (gray, yuv420p, rgb24...).
    pub fn grab_raw(&self, path: &Path, t: f64, vf: &str, pix_fmt: &str) -> Result<Vec<u8>> {
        let mut args = vec![
            s("-v"),
            s("error"),
            s("-ss"),
            format!("{t:.3}"),
            s("-i"),
            p(path),
            s("-frames:v"),
            s("1"),
        ];
        if !vf.is_empty() {
            args.extend([s("-vf"), vf.to_string()]);
        }
        args.extend([
            s("-f"),
            s("rawvideo"),
            s("-pix_fmt"),
            pix_fmt.to_string(),
            s("-"),
        ]);
        let (_, out, _) = self.exec(&args)?;
        Ok(out)
    }

    /// Avvia ffmpeg con l'uscita grezza su stdout (lettura a flusso).
    pub fn spawn_reader(&self, args: &[String]) -> Result<Child> {
        let mut full = vec![s("-hide_banner"), s("-nostdin"), s("-loglevel"), s("error")];
        full.extend_from_slice(args);
        command(&self.ffmpeg)
            .args(&full)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| anyhow!("{}: {e}", crate::tr!("Cannot start ffmpeg")))
    }

    /// Avvia ffmpeg che legge fotogrammi grezzi da stdin.
    pub fn spawn_writer(&self, args: &[String], log: Option<std::fs::File>) -> Result<Child> {
        let mut full = vec![s("-hide_banner"), s("-y"), s("-loglevel"), s("error")];
        full.extend_from_slice(args);
        let mut c = command(&self.ffmpeg);
        c.args(&full).stdin(Stdio::piped()).stdout(Stdio::null());
        match log {
            Some(f) => {
                c.stderr(f);
            }
            None => {
                c.stderr(Stdio::null());
            }
        }
        c.spawn()
            .map_err(|e| anyhow!("{}: {e}", crate::tr!("Cannot start ffmpeg")))
    }
}

/// Legge esattamente `buf.len()` byte; false se il flusso e' finito.
pub fn read_exact_or_eof(r: &mut impl std::io::Read, buf: &mut [u8]) -> std::io::Result<bool> {
    let mut got = 0;
    while got < buf.len() {
        let n = r.read(&mut buf[got..])?;
        if n == 0 {
            return Ok(false);
        }
        got += n;
    }
    Ok(true)
}

pub const VIDEO_EXTS: &[&str] = &[
    "mp4", "mov", "avi", "mkv", "webm", "m4v", "wmv", "divx", "mpg", "mpeg", "ts", "mts", "m2ts",
    "flv", "3gp",
];
pub const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "jfif", "png", "bmp", "gif", "tiff", "tif", "webp", "heic",
];
pub const AUDIO_EXTS: &[&str] = &[
    "mp3", "wav", "flac", "ogg", "m4a", "aac", "aiff", "aif", "opus", "wma",
];

pub fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .map(|e| exts.contains(&e.to_string_lossy().to_lowercase().as_str()))
        .unwrap_or(false)
}

/// "C:\\cartella\\nome.mp4" + "_suffisso" + "mp4" -> nome libero (non sovrascrive file esistenti).
pub fn sibling(path: &Path, suffix: &str, ext: &str, dir: Option<&Path>) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "video".into());
    let dir = dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.parent().map(Path::to_path_buf).unwrap_or_default());
    let mut out = dir.join(format!("{stem}{suffix}.{ext}"));
    let mut k = 2;
    while out.exists() {
        out = dir.join(format!("{stem}{suffix}_{k}.{ext}"));
        k += 1;
    }
    out
}
