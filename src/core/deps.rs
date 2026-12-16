//! Ricerca delle dipendenze esterne (ffmpeg, ffprobe, modello di colorizzazione).

use std::path::{Path, PathBuf};

pub const MODEL_FILE: &str = "colorization_eccv16.onnx";

#[derive(Clone, Debug, Default)]
pub struct Deps {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub model: Option<PathBuf>,
    /// ExifTool (advanced metadata editor), optional.
    pub exiftool: Option<PathBuf>,
    /// Filtri disponibili nella build di ffmpeg trovata.
    pub filters: std::collections::HashSet<String>,
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Cartella dati dell'utente (%LOCALAPPDATA%\MediaToolbox su Windows).
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join("MediaToolbox");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Cerca un eseguibile: accanto all'exe, in sottocartelle tipiche, nel PATH,
/// e nelle cartelle dove winget installa ffmpeg (cosi' funziona anche senza riavviare).
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let file = exe_name(name);
    let here = exe_dir();
    let mut candidates = vec![
        here.join(&file),
        here.join("ffmpeg").join("bin").join(&file),
        here.join("bin").join(&file),
    ];
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join(&file));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        candidates.push(
            local
                .join("Microsoft")
                .join("WinGet")
                .join("Links")
                .join(&file),
        );
        let pkgs = local.join("Microsoft").join("WinGet").join("Packages");
        if let Ok(rd) = std::fs::read_dir(&pkgs) {
            for e in rd.flatten() {
                let dn = e.file_name().to_string_lossy().to_lowercase();
                let key = name.trim_end_matches("(-k)").to_lowercase();
                if dn.contains(&key) {
                    candidates.push(e.path().join(&file));
                    if let Ok(inner) = std::fs::read_dir(e.path()) {
                        for i in inner.flatten() {
                            candidates.push(i.path().join(&file));
                            candidates.push(i.path().join("bin").join(&file));
                        }
                    }
                }
            }
        }
    }
    for root in ["C:\\ffmpeg\\bin", "C:\\Program Files\\ffmpeg\\bin"] {
        candidates.push(PathBuf::from(root).join(&file));
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn find_model(custom: Option<&Path>) -> Option<PathBuf> {
    if let Some(c) = custom {
        if c.is_file() {
            return Some(c.to_path_buf());
        }
    }
    [
        exe_dir().join("models").join(MODEL_FILE),
        exe_dir().join(MODEL_FILE),
        data_dir().join("models").join(MODEL_FILE),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

fn detect_filters(ffmpeg: &Path) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    if let Ok((_, stdout, _)) =
        super::proc::run_capture(ffmpeg, &["-hide_banner".into(), "-filters".into()])
    {
        for line in String::from_utf8_lossy(&stdout).lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 && parts[2].contains("->") {
                out.insert(parts[1].to_string());
            }
        }
    }
    out
}

impl Deps {
    pub fn detect(custom_model: Option<&Path>) -> Self {
        let ffmpeg = find_tool("ffmpeg");
        let ffprobe = find_tool("ffprobe");
        let filters = ffmpeg.as_deref().map(detect_filters).unwrap_or_default();
        Deps {
            ffmpeg,
            ffprobe,
            model: find_model(custom_model),
            exiftool: find_tool("exiftool").or_else(|| find_tool("exiftool(-k)")).or_else(|| {
                [r"C:\Program Files\ExifTool\ExifTool.exe", r"C:\Program Files (x86)\ExifTool\ExifTool.exe"]
                    .iter().map(PathBuf::from).find(|p| p.is_file())
            }),
            filters,
        }
    }

    pub fn ff(&self) -> Option<super::ffmpeg::Ff> {
        Some(super::ffmpeg::Ff {
            ffmpeg: self.ffmpeg.clone()?,
            ffprobe: self.ffprobe.clone()?,
        })
    }

    /// Se la lista dei filtri e' vuota (rilevamento fallito) li considera tutti presenti.
    pub fn has_filter(&self, name: &str) -> bool {
        self.filters.is_empty() || self.filters.contains(name)
    }
}
