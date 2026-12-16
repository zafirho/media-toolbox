//! Schiarisci video: porting di schiarisci_video_v3.py, con le opzioni utili di correggi_video_gui.py
//! (normalizzazione automatica dell'esposizione). Nucleo identico al filtro eq usato da VLC.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use anyhow::{Result, bail};
use rayon::prelude::*;

use crate::core::ffmpeg::{Ff, MediaInfo, VIDEO_EXTS, p, s};
use crate::core::job::Job;
use crate::core::proc::{command, drain_stderr};
use crate::theme;
use crate::tr;
use crate::widgets::{self, FileList};

use super::{Category, Env, Tool};

const PW: u32 = 1280;
const PH: u32 = 720;
const CLIP_FRAMES: u32 = 9;
const CLIP_MID: u32 = 4;
const DEFAULT_TARGET: f64 = 0.43;

#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    gamma: f64,
    contrast: f64,
    brightness: f64,
    dynamic: f64,
    sat: f64,
    temp: f64,
    tint: f64,
    denoise: f64,
    cdenoise: f64,
    sharp: f64,
    clarity: f64,
    grain: f64,
    deband: bool,
    strong: bool,
    normalize: bool,
    norm_smooth: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            gamma: 1.0,
            contrast: 1.0,
            brightness: 0.0,
            dynamic: 0.5,
            sat: 1.0,
            temp: 0.0,
            tint: 0.0,
            denoise: 0.0,
            cdenoise: 0.0,
            sharp: 0.0,
            clarity: 0.0,
            grain: 0.0,
            deband: false,
            strong: false,
            normalize: false,
            norm_smooth: 20.0,
        }
    }
}

#[derive(Clone, Debug)]
struct Stats {
    times: Vec<f64>,
    p40: Vec<f64>,
    ok: Vec<bool>,
    refv: f64,
    sigma: f64,
}

#[derive(Clone, Debug)]
struct Sched {
    t: Vec<f64>,
    ratio: Vec<f64>,
}

fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi)
}
fn round_to(v: f64, d: i32) -> f64 {
    let m = 10f64.powi(d);
    (v * m).round() / m
}

// ─── Analisi (codici Y grezzi, stesso dominio del filtro eq) ────────

fn pct_hist(h: &[u64; 256], pc: f64) -> f64 {
    let total: u64 = h.iter().sum();
    let target = total as f64 * pc / 100.0;
    let mut acc = 0u64;
    for (k, &c) in h.iter().enumerate() {
        acc += c;
        if c > 0 && acc as f64 >= target {
            return k as f64 / 255.0;
        }
    }
    1.0
}

/// Rumore residuo in codici (mediana sui blocchi 16x16 delle differenze limitate fra pixel vicini).
fn residual_noise(g: &[u8], cw: usize, ch: usize) -> f64 {
    let mut vals = Vec::new();
    let mut by = 0;
    while by + 15 < ch {
        let mut bx = 0;
        while bx + 16 < cw {
            let mut tot = 0u32;
            for r in 0..16 {
                let o = (by + r) * cw + bx;
                for k in 0..15 {
                    tot += (g[o + k + 1] as i32 - g[o + k] as i32)
                        .unsigned_abs()
                        .min(8);
                }
            }
            vals.push(tot as f64 / 240.0);
            bx += 16;
        }
        by += 16;
    }
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap());
    vals[vals.len() / 2] / 1.128
}

fn analyze(ff: &Ff, path: &Path, info: &MediaInfo, job: Option<&Job>) -> Result<Stats> {
    let dur = info.duration;
    let n = clamp(dur / 4.0, 12.0, 48.0) as usize;
    let (cw, ch) = (info.width.min(256) as usize, info.height.min(256) as usize);
    let done = AtomicUsize::new(0);
    struct Rec {
        t: f64,
        hist: [u64; 256],
        mean: f64,
        p40: f64,
        sigma: Option<f64>,
    }
    let recs: Vec<Rec> = (0..n)
        .into_par_iter()
        .filter_map(|i| {
            if job.map(|j| j.cancelled()).unwrap_or(false) {
                return None;
            }
            let t = (dur * (i as f64 + 0.5) / n as f64).min((dur - 0.2).max(0.0));
            let d = ff
                .grab_raw(
                    path,
                    t,
                    "scale=192:108:flags=area,format=yuv420p,extractplanes=y",
                    "gray",
                )
                .ok()?;
            let k = done.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some(j) = job {
                j.progress(k as f32 / n as f32);
                j.status(tr!("Analysing the video: {k}/{n}", k = k, n = n));
            }
            if d.len() < 192 * 108 {
                return None;
            }
            let d = &d[..192 * 108];
            let mut hist = [0u64; 256];
            let mut sum = 0u64;
            for &v in d {
                hist[v as usize] += 1;
                sum += v as u64;
            }
            let mut sigma = None;
            if i % (n / 8).max(1) == 0 {
                if let Ok(g) = ff.grab_raw(
                    path,
                    t,
                    &format!("crop={cw}:{ch},format=yuv420p,extractplanes=y"),
                    "gray",
                ) {
                    if g.len() >= cw * ch {
                        sigma = Some(residual_noise(&g, cw, ch));
                    }
                }
            }
            Some(Rec {
                t,
                mean: sum as f64 / d.len() as f64,
                p40: pct_hist(&hist, 40.0),
                hist,
                sigma,
            })
        })
        .collect();
    if let Some(j) = job {
        j.check()?;
    }
    if recs.is_empty() {
        bail!(tr!("No readable frame in the video."));
    }
    let any_bright = recs.iter().any(|r| r.mean >= 20.0);
    let valid: Vec<&Rec> = recs
        .iter()
        .filter(|r| r.mean >= 20.0 || !any_bright)
        .collect();
    let mut pooled = [0u64; 256];
    for r in &valid {
        for k in 0..256 {
            pooled[k] += r.hist[k];
        }
    }
    let mut sig: Vec<f64> = valid.iter().filter_map(|r| r.sigma).collect();
    sig.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Ok(Stats {
        times: recs.iter().map(|r| r.t).collect(),
        p40: recs.iter().map(|r| r.p40).collect(),
        ok: recs.iter().map(|r| r.mean >= 20.0 || !any_bright).collect(),
        refv: pct_hist(&pooled, 40.0),
        sigma: sig.get(sig.len() / 2).copied().unwrap_or(0.0),
    })
}

fn gamma_for(refv: f64, target: f64) -> f64 {
    let r = refv.max(0.03);
    let g = if r < target {
        r.ln() / target.ln()
    } else {
        1.0
    };
    clamp(g, 1.0, 5.0)
}

/// Rapporto gamma(t)/gamma_globale, liscio nel tempo (~3 s).
fn make_schedule(st: &Stats, target: f64, g_glob: f64) -> Option<Sched> {
    let ts = &st.times;
    if ts.len() < 3 {
        return None;
    }
    let mut l: Vec<f64> = st.p40.iter().map(|&r| gamma_for(r, target).ln()).collect();
    let good: Vec<usize> = (0..l.len()).filter(|&i| st.ok[i]).collect();
    if good.is_empty() {
        return None;
    }
    for i in 0..l.len() {
        if !st.ok[i] {
            let j = *good
                .iter()
                .min_by_key(|&&j| (j as i64 - i as i64).abs())
                .unwrap();
            l[i] = l[j];
        }
    }
    let med: Vec<f64> = (0..l.len())
        .map(|i| {
            let mut w = l[i.saturating_sub(2)..(i + 3).min(l.len())].to_vec();
            w.sort_by(|a, b| a.partial_cmp(b).unwrap());
            w[w.len() / 2]
        })
        .collect();
    let dt = (ts[1] - ts[0]).max(0.05);
    let sig = (3.0 / dt).max(1.0);
    let rad = (3.0 * sig) as i64;
    let sm: Vec<f64> = (0..med.len() as i64)
        .map(|i| {
            let (mut num, mut den) = (0.0, 0.0);
            for k in -rad..=rad {
                let j = i + k;
                if j >= 0 && (j as usize) < med.len() {
                    let w = (-0.5 * (k as f64 / sig).powi(2)).exp();
                    num += w * med[j as usize];
                    den += w;
                }
            }
            num / den
        })
        .collect();
    Some(Sched {
        t: ts.clone(),
        ratio: sm
            .iter()
            .map(|v| clamp(v.exp() / g_glob, 0.7, 1.5))
            .collect(),
    })
}

fn ratio_at(sched: Option<&Sched>, t: f64) -> f64 {
    let Some(s) = sched else { return 1.0 };
    let (ts, rs) = (&s.t, &s.ratio);
    if t <= ts[0] {
        return rs[0];
    }
    if t >= *ts.last().unwrap() {
        return *rs.last().unwrap();
    }
    let i = ts.partition_point(|&x| x <= t);
    let f = (t - ts[i - 1]) / (ts[i] - ts[i - 1]).max(1e-6);
    rs[i - 1] + f * (rs[i] - rs[i - 1])
}

fn gamma_at(p: &Params, sched: Option<&Sched>, t: f64) -> f64 {
    clamp(p.gamma * ratio_at(sched, t).powf(p.dynamic), 0.5, 6.5)
}

fn compute_params(st: &Stats, target: f64, prev: &Params) -> (Params, Option<Sched>) {
    let g = gamma_for(st.refv, target);
    let den = if st.sigma < 0.15 {
        0.0
    } else {
        clamp(7.0 * st.sigma * (g / 3.0).sqrt(), 0.0, 5.0)
    };
    let den = (den * 2.0).round() / 2.0;
    let p = Params {
        gamma: round_to(g, 2),
        contrast: 1.0,
        brightness: 0.0,
        dynamic: 0.5,
        sat: round_to((1.0 + 0.13 * (g - 1.0)).min(1.5), 2),
        temp: 0.0,
        tint: 0.0,
        denoise: den,
        cdenoise: ((den * 1.25).min(6.0) * 2.0).round() / 2.0,
        sharp: 0.25,
        clarity: 0.0,
        grain: 0.0,
        deband: false,
        strong: prev.strong,
        normalize: prev.normalize,
        norm_smooth: prev.norm_smooth,
    };
    (p, make_schedule(st, target, g))
}

// ─── Catena ffmpeg ──────────────────────────────────────────────────

fn eq_args(p: &Params, g: f64) -> String {
    format!(
        "gamma={g:.3}:contrast={:.3}:brightness={:.3}:saturation={:.3}",
        p.contrast, p.brightness, p.sat
    )
}

/// Solo cio' che fa VLC: gamma, contrasto, luminosita', saturazione.
fn base_vf(p: &Params, g: f64) -> String {
    format!("format=yuv420p,eq={}", eq_args(p, g))
}

fn build_vf(p: &Params, g: f64, cmds_file: Option<&str>, has: &dyn Fn(&str) -> bool) -> String {
    let mut f = vec![s("format=yuv420p")];
    let (d, cd) = (p.denoise, p.cdenoise);
    if d > 0.0 || cd > 0.0 {
        if p.strong && has("nlmeans") {
            f.push(format!("nlmeans=s={:.1}:p=5:r=9", (0.6 * d).max(1.0)));
        }
        f.push(format!(
            "hqdn3d={:.2}:{cd:.2}:{:.2}:{:.2}",
            0.8 * d,
            1.2 * d,
            1.2 * cd
        ));
    }
    if p.normalize && has("normalize") {
        f.push(format!("normalize=smoothing={:.0}", p.norm_smooth));
    }
    if let Some(c) = cmds_file {
        f.push(format!("sendcmd=f={c}"));
    }
    f.push(format!("eq@g={}", eq_args(p, g)));
    if p.temp != 0.0 || p.tint != 0.0 {
        let (t, ti) = (p.temp, p.tint);
        f.push(s("format=gbrp"));
        f.push(format!(
            "colorchannelmixer=rr={:.3}:gg={:.3}:bb={:.3}",
            1.0 + 0.15 * t + 0.05 * ti,
            1.0 - 0.10 * ti,
            1.0 - 0.15 * t + 0.05 * ti
        ));
        f.push(s("format=yuv420p"));
    }
    if p.deband && has("deband") {
        f.push(s("deband=1thr=0.02:2thr=0.02:3thr=0.02:range=16:blur=1"));
    }
    if p.clarity > 0.01 {
        f.push(format!(
            "unsharp=lx=13:ly=13:la={:.2}:cx=3:cy=3:ca=0",
            p.clarity * 0.6
        ));
    }
    if p.sharp > 0.01 {
        f.push(format!(
            "unsharp=lx=5:ly=5:la={:.2}:cx=3:cy=3:ca=0",
            p.sharp
        ));
    }
    if p.grain > 0.01 && has("noise") {
        f.push(format!("noise=alls={:.1}:allf=t+u", p.grain));
    }
    f.join(",")
}

fn write_commands(
    path: &Path,
    p: &Params,
    sched: Option<&Sched>,
    t0: f64,
    seg: f64,
) -> std::io::Result<()> {
    let step = 0.5;
    let n = (seg / step) as usize + 1;
    let mut out = String::new();
    for i in 0..n {
        let t = i as f64 * step;
        out += &format!("{t:.2} eq@g gamma {:.3};\n", gamma_at(p, sched, t0 + t));
    }
    std::fs::write(path, out)
}

// ─── Motore di anteprima (thread dedicato, l'ultima richiesta vince) ───

#[derive(Clone)]
struct PvReq {
    src: PathBuf,
    t: f64,
    crop: bool,
    w: u32,
    h: u32,
    vf_fixed: String,
    vf_base: String,
}

#[derive(Default)]
struct PvOut {
    generation: u64,
    orig: Option<image::RgbaImage>,
    base: Option<image::RgbaImage>,
    fixed: Option<image::RgbaImage>,
    ms: u128,
    err: Option<String>,
}

struct Preview {
    req: Arc<(Mutex<Option<PvReq>>, Condvar)>,
    out: Arc<Mutex<PvOut>>,
    child: Arc<Mutex<Option<std::process::Child>>>,
}

impl Preview {
    fn new(ff_slot: Arc<Mutex<Option<Ff>>>, ctx: egui::Context) -> Self {
        let pv = Preview {
            req: Default::default(),
            out: Default::default(),
            child: Default::default(),
        };
        let (req, out, child) = (pv.req.clone(), pv.out.clone(), pv.child.clone());
        std::thread::spawn(move || {
            let tmp = std::env::temp_dir().join(format!("mediatoolbox_pv_{}", std::process::id()));
            let _ = std::fs::create_dir_all(&tmp);
            let clip = tmp.join("clip.mkv");
            let mut clip_key: Option<(PathBuf, i64)> = None;
            let mut orig_key: Option<(PathBuf, i64, bool)> = None;
            let mut base_key: Option<String> = None;
            loop {
                let r = {
                    let (m, cv) = &*req;
                    let mut g = m.lock().unwrap();
                    while g.is_none() {
                        g = cv.wait(g).unwrap();
                    }
                    g.take().unwrap()
                };
                let Some(ff) = ff_slot.lock().unwrap().clone() else {
                    continue;
                };
                let t0 = std::time::Instant::now();
                let exec = |args: Vec<String>| -> Option<Vec<u8>> {
                    let mut c = command(&ff.ffmpeg)
                        .args(["-hide_banner", "-nostdin", "-y", "-v", "error"])
                        .args(&args)
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()
                        .ok()?;
                    let err = drain_stderr(&mut c);
                    let mut so = c.stdout.take()?;
                    *child.lock().unwrap() = Some(c);
                    let mut buf = Vec::new();
                    let _ = std::io::Read::read_to_end(&mut so, &mut buf);
                    let st = child.lock().unwrap().take().and_then(|mut c| c.wait().ok());
                    let e = err.join().unwrap_or_default();
                    if st.map(|s| s.success()).unwrap_or(false) {
                        Some(buf)
                    } else {
                        if req.0.lock().unwrap().is_none() {
                            out.lock().unwrap().err = Some(crate::core::proc::tail(&e, 2));
                        }
                        None
                    }
                };
                let key = (r.src.clone(), (r.t * 10.0).round() as i64);
                if clip_key.as_ref() != Some(&key) {
                    let ok = exec(vec![
                        s("-ss"),
                        format!("{:.2}", r.t),
                        s("-i"),
                        p(&r.src),
                        s("-an"),
                        s("-sn"),
                        s("-frames:v"),
                        s(CLIP_FRAMES),
                        s("-c:v"),
                        s("ffv1"),
                        p(&clip),
                    ]);
                    if ok.is_none() {
                        continue;
                    }
                    clip_key = Some(key.clone());
                    orig_key = None;
                    base_key = None;
                }
                let pre = if r.crop {
                    format!("crop={}:{}", r.w.min(PW), r.h.min(PH))
                } else {
                    format!("scale={PW}:-2:flags=area")
                };
                let render = |chain: &str| -> Option<image::RgbaImage> {
                    let vf = [
                        pre.as_str(),
                        chain,
                        &format!("trim=start_frame={CLIP_MID}:end_frame={}", CLIP_MID + 1),
                    ]
                    .iter()
                    .filter(|x| !x.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(",");
                    let png = exec(vec![
                        s("-i"),
                        p(&clip),
                        s("-vf"),
                        vf,
                        s("-frames:v"),
                        s("1"),
                        s("-pix_fmt"),
                        s("rgb24"),
                        s("-f"),
                        s("image2pipe"),
                        s("-c:v"),
                        s("png"),
                        s("-"),
                    ])?;
                    image::load_from_memory(&png).ok().map(|i| i.to_rgba8())
                };
                let ok_ = (key.0.clone(), key.1, r.crop);
                if orig_key.as_ref() != Some(&ok_) {
                    let Some(o) = render("") else { continue };
                    let mut g = out.lock().unwrap();
                    g.orig = Some(o);
                    g.generation += 1;
                    orig_key = Some(ok_);
                    base_key = None;
                }
                if req.0.lock().unwrap().is_some() {
                    continue; // c'e' gia' una richiesta piu' recente
                }
                let Some(fx) = render(&r.vf_fixed) else {
                    continue;
                };
                {
                    let mut g = out.lock().unwrap();
                    g.fixed = Some(fx);
                    g.ms = t0.elapsed().as_millis();
                    g.err = None;
                    g.generation += 1;
                }
                ctx.request_repaint();
                let bk = format!("{}{}", r.vf_base, r.crop);
                if base_key.as_ref() != Some(&bk) && req.0.lock().unwrap().is_none() {
                    if let Some(b) = render(&r.vf_base) {
                        let mut g = out.lock().unwrap();
                        g.base = Some(b);
                        g.generation += 1;
                        base_key = Some(bk);
                    }
                }
                ctx.request_repaint();
            }
        });
        pv
    }

    fn submit(&self, r: PvReq) {
        let (m, cv) = &*self.req;
        *m.lock().unwrap() = Some(r);
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
        cv.notify_one();
    }
}

// ─── Module ─────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Light,
    Colour,
    Detail,
    Export,
}

const CAPS: [(&str, Option<f64>); 5] = [
    ("x1.0", Some(1.0)),
    ("x1.3", Some(1.3)),
    ("x1.6", Some(1.6)),
    ("x2.0", Some(2.0)),
    ("∞", None),
];

type AnalysisResult = Result<(PathBuf, MediaInfo, Stats, Params, Option<Sched>), String>;

pub struct Brighten {
    list: FileList,
    p: Params,
    target: f64,
    crf: u32,
    cap: usize,
    hevc: bool,
    preset: usize,
    auto_each: bool,
    tab: Tab,
    crop_view: bool,
    pos: f64,
    vlc: [f64; 4],
    cur: Option<(PathBuf, MediaInfo, Stats)>,
    sched: Option<Sched>,
    analysis: Job,
    analysis_out: Arc<Mutex<Option<AnalysisResult>>>,
    job: Job,
    ff_slot: Arc<Mutex<Option<Ff>>>,
    pv: Preview,
    pv_gen: u64,
    tex: [Option<egui::TextureHandle>; 3],
    last_req: Option<(String, String, i64, bool, PathBuf)>,
    pv_info: String,
    analyzed_for: Option<PathBuf>,
    /// quick ffprobe of the selected video: the preview starts without waiting for the analysis
    media: Option<(PathBuf, MediaInfo)>,
    media_slot: Arc<Mutex<Option<(PathBuf, Result<MediaInfo, String>)>>>,
    probed_for: Option<PathBuf>,
    split_view: bool,
    split: f32,
}

impl Brighten {
    pub fn new(ctx: &egui::Context) -> Self {
        let ff_slot: Arc<Mutex<Option<Ff>>> = Default::default();
        Brighten {
            list: FileList::new(VIDEO_EXTS, "Videos"),
            p: Params::default(),
            target: DEFAULT_TARGET,
            crf: 21,
            cap: 1,
            hevc: false,
            preset: 1,
            auto_each: true,
            tab: Tab::Light,
            crop_view: false,
            pos: 50.0,
            vlc: [2.9, 0.88, 0.94, 1.4],
            cur: None,
            sched: None,
            analysis: Job::new(ctx),
            analysis_out: Default::default(),
            job: Job::new(ctx),
            pv: Preview::new(ff_slot.clone(), ctx.clone()),
            ff_slot,
            pv_gen: 0,
            tex: [None, None, None],
            last_req: None,
            pv_info: String::new(),
            analyzed_for: None,
            media: None,
            media_slot: Default::default(),
            probed_for: None,
            split_view: true,
            split: 0.5,
        }
    }

    fn analyze_current(&mut self, env: &Env) {
        let (Some(ff), Some(f)) = (env.deps.ff(), self.list.current().cloned()) else {
            return;
        };
        if self.analysis.is_running() {
            return;
        }
        let (target, prev, slot) = (self.target, self.p.clone(), self.analysis_out.clone());
        self.analysis.start(tr!("Analysing the video…"), move |job| {
            let res = (|| -> Result<_> {
                let info = ff.probe(&f)?;
                let st = analyze(&ff, &f, &info, Some(job))?;
                let (p, sched) = compute_params(&st, target, &prev);
                Ok((f.clone(), info, st, p, sched))
            })();
            let msg = match &res {
                Ok((_, info, st, p, _)) => tr!("Analysis done: gamma {g}, estimated noise ±{n} levels, original bitrate {b} kb/s",
                    g = format!("{:.2}", p.gamma), n = format!("{:.1}", st.sigma), b = format!("{:.0}", info.kbps)),
                Err(e) => format!("{e:#}"),
            };
            let failed = res.is_err();
            *slot.lock().unwrap() = Some(res.map_err(|e| format!("{e:#}")));
            if failed { bail!(msg) } else { Ok(msg) }
        });
    }

    fn slider(ui: &mut egui::Ui, label: &str, tip: &str, v: &mut f64, lo: f64, hi: f64, step: f64) {
        let r = ui.label(label);
        if !tip.is_empty() {
            r.on_hover_text(tip);
        }
        let dec = if step >= 0.5 {
            1
        } else if step >= 0.05 {
            2
        } else {
            3
        };
        widgets::slider(ui, v, lo..=hi, step, Some(dec), "");
        ui.end_row();
    }

    fn controls(&mut self, ui: &mut egui::Ui, env: &Env) {
        ui.horizontal(|ui| {
            for (t, n) in [
                (Tab::Light, format!("☀ {}", tr!("Light"))),
                (Tab::Colour, format!("🎨 {}", tr!("Colour"))),
                (Tab::Detail, format!("🔍 {}", tr!("Detail"))),
                (Tab::Export, format!("💾 {}", tr!("Export"))),
            ] {
                let sel = self.tab == t;
                let txt = egui::RichText::new(n).size(16.0);
                let txt = if sel {
                    txt.color(egui::Color32::WHITE).strong()
                } else {
                    txt
                };
                if ui
                    .add(egui::Button::selectable(sel, txt).min_size(egui::vec2(120.0, 32.0)))
                    .clicked()
                {
                    self.tab = t;
                }
            }
        });
        ui.separator();
        match self.tab {
            Tab::Light => {
                let p = &mut self.p;
                egui::Grid::new("b_light").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    Self::slider(ui, tr!("Gamma (as in VLC)"), tr!("Brightens the shadows without burning the highlights"), &mut p.gamma, 0.8, 6.0, 0.05);
                    Self::slider(ui, tr!("Contrast (as in VLC)"), "", &mut p.contrast, 0.5, 1.8, 0.01);
                    Self::slider(ui, tr!("Brightness (VLC value − 1)"), "", &mut p.brightness, -0.3, 0.3, 0.005);
                    Self::slider(ui, tr!("Adapt to each scene"), tr!("0 = same gamma for the whole video; 1 = gamma follows how dark each scene is"), &mut p.dynamic, 0.0, 1.0, 0.05);
                    ui.add_enabled(env.deps.has_filter("normalize"), egui::Checkbox::new(&mut p.normalize, tr!("Automatic exposure (smoothness)")))
                        .on_hover_text(tr!("Stretches the brightness range frame by frame (ffmpeg “normalize” filter)"));
                    ui.add_enabled_ui(p.normalize, |ui| {
                        widgets::slider(ui, &mut p.norm_smooth, 0.0..=100.0, 1.0, Some(0), "");
                    });
                    ui.end_row();
                    Self::slider(ui, tr!("Target brightness (auto)"), tr!("Used by the automatic analysis to compute the gamma"), &mut self.target, 0.20, 0.70, 0.01);
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.analysis.is_running() && self.list.current().is_some(),
                            egui::Button::new(format!("⟳ {}", tr!("Recompute automatic values"))),
                        )
                        .clicked()
                    {
                        self.analyze_current(env);
                    }
                });
                ui.add_space(6.0);
                theme::group(ui, tr!("My VLC values"), |ui| {
                    theme::hint(
                        ui,
                        tr!(
                            "Type the values you use in VLC (Tools → Effects and filters → Image adjust) to get the same result."
                        ),
                    );
                    ui.horizontal_wrapped(|ui| {
                        for (i, n) in [
                            tr!("Gamma"),
                            tr!("Contrast"),
                            tr!("Brightness"),
                            tr!("Saturation"),
                        ]
                        .iter()
                        .enumerate()
                        {
                            ui.label(*n);
                            ui.add_sized(
                                [widgets::VALUE_W, ui.spacing().interact_size.y],
                                egui::DragValue::new(&mut self.vlc[i])
                                    .speed(0.01)
                                    .fixed_decimals(2)
                                    .range(0.0..=10.0),
                            );
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr!("Apply to the sliders")).clicked() {
                            let p = &mut self.p;
                            p.gamma = round_to(self.vlc[0], 2);
                            p.contrast = round_to(self.vlc[1], 3);
                            p.brightness = round_to(self.vlc[2] - 1.0, 3);
                            p.sat = round_to(self.vlc[3], 2);
                            p.dynamic = 0.0;
                        }
                        if ui
                            .add_enabled(
                                self.cur.is_some(),
                                egui::Button::new(tr!("Use as reference for the automatic mode")),
                            )
                            .clicked()
                        {
                            if let Some((_, _, st)) = &self.cur {
                                let g = self.vlc[0].max(1.0);
                                self.target = round_to(clamp(st.refv.powf(1.0 / g), 0.20, 0.70), 2);
                                self.analyze_current(env);
                            }
                        }
                    });
                });
            }
            Tab::Colour => {
                let p = &mut self.p;
                egui::Grid::new("b_col")
                    .num_columns(2)
                    .spacing([16.0, 10.0])
                    .show(ui, |ui| {
                        Self::slider(
                            ui,
                            tr!("Saturation (as in VLC)"),
                            "",
                            &mut p.sat,
                            0.5,
                            2.5,
                            0.05,
                        );
                        Self::slider(
                            ui,
                            tr!("Temperature (cool – warm)"),
                            "",
                            &mut p.temp,
                            -1.0,
                            1.0,
                            0.05,
                        );
                        Self::slider(
                            ui,
                            tr!("Tint (green – magenta)"),
                            "",
                            &mut p.tint,
                            -1.0,
                            1.0,
                            0.05,
                        );
                    });
            }
            Tab::Detail => {
                let p = &mut self.p;
                egui::Grid::new("b_det")
                    .num_columns(2)
                    .spacing([16.0, 10.0])
                    .show(ui, |ui| {
                        Self::slider(
                            ui,
                            tr!("Noise: brightness"),
                            tr!("Brightening reveals grain: reduce it here"),
                            &mut p.denoise,
                            0.0,
                            8.0,
                            0.5,
                        );
                        Self::slider(ui, tr!("Noise: colour"), "", &mut p.cdenoise, 0.0, 8.0, 0.5);
                        Self::slider(
                            ui,
                            tr!("Sharpness (fine detail)"),
                            "",
                            &mut p.sharp,
                            0.0,
                            2.0,
                            0.05,
                        );
                        Self::slider(
                            ui,
                            tr!("Clarity (local contrast)"),
                            "",
                            &mut p.clarity,
                            0.0,
                            1.5,
                            0.05,
                        );
                        Self::slider(
                            ui,
                            tr!("Fine grain"),
                            tr!("Adds a little film grain to hide banding"),
                            &mut p.grain,
                            0.0,
                            6.0,
                            0.5,
                        );
                        ui.label(tr!("Noise reduction engine"));
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut p.strong, false, tr!("Standard (fast)"));
                            if ui
                                .add_enabled(
                                    env.deps.has_filter("nlmeans"),
                                    egui::RadioButton::new(p.strong, tr!("Strong (slow)")),
                                )
                                .clicked()
                            {
                                p.strong = true;
                            }
                        });
                        ui.end_row();
                        ui.label("");
                        ui.checkbox(
                            &mut p.deband,
                            tr!("Remove banding (only if you see steps in gradients)"),
                        );
                        ui.end_row();
                    });
            }
            Tab::Export => {
                egui::Grid::new("b_exp")
                    .num_columns(2)
                    .spacing([16.0, 10.0])
                    .show(ui, |ui| {
                        ui.label(tr!("Quality (CRF, lower = better)"));
                        widgets::slider(ui, &mut self.crf, 16..=28, 1.0, None, "");
                        ui.end_row();
                        ui.label(tr!("Maximum size (vs original)"))
                            .on_hover_text(tr!(
                                "Caps the bitrate so the new file does not grow too much"
                            ));
                        egui::ComboBox::from_id_salt("b_cap")
                            .selected_text(CAPS[self.cap].0)
                            .show_ui(ui, |ui| {
                                for (i, (n, _)) in CAPS.iter().enumerate() {
                                    ui.selectable_value(&mut self.cap, i, *n);
                                }
                            });
                        ui.end_row();
                        ui.label(tr!("Video codec"));
                        ui.vertical(|ui| {
                            ui.radio_value(&mut self.hevc, false, tr!("H.264 — plays everywhere"));
                            ui.radio_value(
                                &mut self.hevc,
                                true,
                                tr!("H.265 — smaller, slower to encode"),
                            );
                        });
                        ui.end_row();
                        ui.label(tr!("Encoding speed"));
                        ui.horizontal(|ui| {
                            for (i, n) in ["fast", "medium", "slow"].iter().enumerate() {
                                ui.radio_value(&mut self.preset, i, *n);
                            }
                        });
                        ui.end_row();
                        ui.label("");
                        ui.checkbox(
                            &mut self.auto_each,
                            tr!("Analyse each video separately when converting several"),
                        );
                        ui.end_row();
                    });
            }
        }
    }

    fn draw_timeline(&self, ui: &mut egui::Ui) {
        let p = theme::pal();
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 80.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 6.0, p.bg);
        let Some((_, info)) = &self.media else {
            return;
        };
        let dur = info.duration;
        let vals: Vec<f64> = (0..=200)
            .map(|i| gamma_at(&self.p, self.sched.as_ref(), dur * i as f64 / 200.0))
            .collect();
        let (mut lo, mut hi) = (
            vals.iter().cloned().fold(f64::MAX, f64::min),
            vals.iter().cloned().fold(f64::MIN, f64::max),
        );
        if hi - lo < 0.05 {
            lo -= 0.5;
            hi += 0.5;
        }
        let pts: Vec<egui::Pos2> = vals
            .iter()
            .enumerate()
            .map(|(i, v)| {
                egui::pos2(
                    rect.left() + 40.0 + (rect.width() - 46.0) * i as f32 / 200.0,
                    rect.bottom() - 8.0 - (rect.height() - 16.0) * ((v - lo) / (hi - lo)) as f32,
                )
            })
            .collect();
        painter.add(egui::Shape::line(pts, egui::Stroke::new(2.5, p.info)));
        let x = rect.left() + 40.0 + (rect.width() - 46.0) * (self.pos / 100.0) as f32;
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(2.0, p.warning),
        );
        let font = egui::FontId::proportional(13.0);
        painter.text(
            rect.left_top() + egui::vec2(6.0, 4.0),
            egui::Align2::LEFT_TOP,
            format!("{hi:.2}"),
            font.clone(),
            p.subtext,
        );
        painter.text(
            rect.left_bottom() + egui::vec2(6.0, -4.0),
            egui::Align2::LEFT_BOTTOM,
            format!("{lo:.2}"),
            font,
            p.subtext,
        );
    }

    fn request_preview(&mut self, env: &Env) {
        let Some((f, info)) = &self.media else {
            return;
        };
        let dur = info.duration;
        let t = (dur * self.pos / 100.0).min((dur - 0.6).max(0.0));
        let g = gamma_at(&self.p, self.sched.as_ref(), t);
        let has = |n: &str| env.deps.has_filter(n);
        let vf_fixed = build_vf(&self.p, g, None, &has);
        let vf_base = base_vf(&self.p, g);
        let key = (
            vf_fixed.clone(),
            vf_base.clone(),
            (t * 10.0) as i64,
            self.crop_view,
            f.clone(),
        );
        if self.last_req.as_ref() == Some(&key) {
            return;
        }
        self.last_req = Some(key);
        self.pv_info = tr!(
            "Rendering preview… (gamma at this point: {g})",
            g = format!("{g:.2}")
        );
        self.pv.submit(PvReq {
            src: f.clone(),
            t,
            crop: self.crop_view,
            w: info.disp_width,
            h: info.disp_height,
            vf_fixed,
            vf_base,
        });
    }
}

impl Tool for Brighten {
    fn id(&self) -> &'static str {
        "brighten"
    }
    fn name(&self) -> &'static str {
        tr!("Brighten video")
    }
    fn icon(&self) -> &'static str {
        "☀"
    }
    fn category(&self) -> Category {
        Category::Video
    }
    fn description(&self) -> &'static str {
        tr!(
            "Brightens dark videos with the same values as VLC (gamma, contrast, brightness, saturation), scene-adaptive gamma, noise reduction and a side-by-side preview."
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

    fn ui(&mut self, ui: &mut egui::Ui, env: &Env) {
        *self.ff_slot.lock().unwrap() = env.deps.ff();
        if let Some(Ok((f, info, st, p, sched))) = self.analysis_out.lock().unwrap().take() {
            // keep the values the user may have changed meanwhile only if the analysis is for another file
            self.p = p;
            self.sched = sched;
            self.cur = Some((f, info, st));
            self.last_req = None;
        }
        if let Some((f, r)) = self.media_slot.lock().unwrap().take() {
            match r {
                Ok(info) => self.media = Some((f, info)),
                Err(e) => self.pv_info = tr!("Preview error: {e}", e = e),
            }
            self.last_req = None;
        }
        let sel = self.list.current().cloned();
        if let (Some(f), Some(ff)) = (&sel, env.deps.ff()) {
            if Some(f) != self.probed_for.as_ref() {
                // quick read of the video: the preview appears at once
                self.probed_for = Some(f.clone());
                self.media = None;
                self.tex = [None, None, None];
                let (f, slot, ctx) = (f.clone(), self.media_slot.clone(), env.ctx.clone());
                std::thread::spawn(move || {
                    let r = ff.probe(&f).map_err(|e| format!("{e:#}"));
                    *slot.lock().unwrap() = Some((f, r));
                    ctx.request_repaint();
                });
            }
        }
        if sel.is_some() && sel != self.analyzed_for && !self.analysis.is_running() && env.deps.ff().is_some() {
            self.analyzed_for = sel.clone();
            self.analyze_current(env);
        }

        theme::group(ui, tr!("Videos"), |ui| {
            self.list.toolbar(ui, !self.job.is_running());
            self.list.list(ui, widgets::list_height(ui, 0.12, 90.0), |_, _, _| {});
        });
        self.analysis.ui(ui);

        {
            let g = self.pv.out.lock().unwrap();
            if g.generation != self.pv_gen {
                self.pv_gen = g.generation;
                for (i, im) in [&g.orig, &g.base, &g.fixed].iter().enumerate() {
                    if let Some(im) = im {
                        self.tex[i] = Some(widgets::texture(env.ctx, &format!("pv{i}"), im));
                    }
                }
                self.pv_info = match &g.err {
                    Some(e) => tr!("Preview error: {e}", e = e),
                    None => tr!("Preview updated in {ms} ms", ms = g.ms),
                };
            }
        }
        ui.add_space(8.0);
        if self.media.is_none() {
            theme::card(ui, |ui| {
                widgets::empty_hint(ui, 120.0, if sel.is_some() { tr!("Reading the video…") } else {
                    tr!("Add a video: a preview of the chosen frame shows, live, the effect of every slider.")
                });
            });
        } else {
            self.request_preview(env);
            let dur = self.media.as_ref().map(|m| m.1.duration).unwrap_or(0.0);
            theme::card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(tr!("Preview")).size(17.0).strong().color(theme::accent_text()));
                    ui.separator();
                    ui.radio_value(&mut self.split_view, true, tr!("Before / after (drag the line)"));
                    ui.radio_value(&mut self.split_view, false, tr!("Three side by side"));
                    ui.separator();
                    ui.radio_value(&mut self.crop_view, false, tr!("Whole frame"));
                    ui.radio_value(&mut self.crop_view, true, tr!("100% detail (real pixels)"));
                });
                let max_h = widgets::list_height(ui, 0.5, 260.0);
                if self.split_view {
                    self.split_ui(ui, max_h);
                } else {
                    let w = (ui.available_width() - 24.0) / 3.0;
                    let titles = [tr!("Original"), tr!("Gamma only (VLC style)"), tr!("Corrected")];
                    ui.columns(3, |cols| {
                        for (i, title) in titles.iter().enumerate() {
                            cols[i].vertical_centered(|ui| {
                                ui.label(egui::RichText::new(*title).strong());
                                match &self.tex[i] {
                                    Some(t) => { widgets::show_texture_fit(ui, t, w, max_h); }
                                    None => { ui.add_sized([w, w * 0.56], egui::Spinner::new()); }
                                }
                            });
                        }
                    });
                }
                // frame choice
                ui.horizontal(|ui| {
                    let t = dur * self.pos / 100.0;
                    let mut step = |ui: &mut egui::Ui, label: &str, tip: &str, d: f64| {
                        if ui.button(label).on_hover_text(tip).clicked() && dur > 0.0 {
                            self.pos = ((t + d) / dur * 100.0).clamp(0.0, 100.0);
                        }
                    };
                    step(ui, "⏪", tr!("10 seconds back"), -10.0);
                    step(ui, "◀", tr!("1 second back"), -1.0);
                    step(ui, "▶", tr!("1 second forward"), 1.0);
                    step(ui, "⏩", tr!("10 seconds forward"), 10.0);
                    ui.label(egui::RichText::new(format!("{} / {}", mmss(t), mmss(dur))).monospace());
                    ui.spacing_mut().slider_width = (ui.available_width() - 20.0).max(150.0);
                    ui.add(egui::Slider::new(&mut self.pos, 0.0..=100.0).show_value(false)).on_hover_text(tr!("Choose the frame to preview"));
                });
                theme::hint(ui, &self.pv_info);
                ui.label(egui::RichText::new(tr!("Gamma over time (scene adaptation)")).strong());
                self.draw_timeline(ui);
            });
        }
        ui.add_space(8.0);
        theme::card(ui, |ui| self.controls(ui, env));
    }

    fn footer(&mut self, ui: &mut egui::Ui, env: &Env) {
        let running = self.job.is_running();
        let base = if env.deps.ff().is_none() { tr!("ffmpeg is missing") } else if running { tr!("Please wait…") } else { "" };
        let r1 = if !base.is_empty() { base } else if self.media.is_none() { tr!("Add a video first") } else { "" };
        let r2 = if !base.is_empty() { base } else if self.list.files.is_empty() { tr!("Add at least one video") } else { "" };
        let (mut trial, mut all) = (false, false);
        widgets::footer_bar(
            ui,
            220.0,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    trial = ui
                        .add_enabled(r1.is_empty(), egui::Button::new(egui::RichText::new(format!("▶ {}", tr!("Try 10 seconds"))).size(16.0)).min_size(egui::vec2(150.0, 40.0)))
                        .on_hover_text(tr!("Really converts 10 seconds from the chosen position and opens them in your player"))
                        .on_disabled_hover_text(r1)
                        .clicked();
                    theme::hint(ui, tr!("Saved next to the originals with “_bright” in the name"));
                });
            },
            |ui| all = theme::primary(ui, &format!("☀  {}", tr!("Convert all")), r2.is_empty(), r2),
        );
        if trial {
            self.start(env, true);
        }
        if all {
            self.start(env, false);
        }
        self.job.ui(ui);
    }
}

impl Brighten {
    /// Before/after view: original on the left of the line, corrected on the right.
    fn split_ui(&mut self, ui: &mut egui::Ui, max_h: f32) {
        let p = theme::pal();
        let (Some(orig), Some(fixed)) = (self.tex[0].clone(), self.tex[2].clone()) else {
            let w = ui.available_width();
            let (r, _) = ui.allocate_exact_size(egui::vec2(w, (w * 9.0 / 16.0).min(max_h)), egui::Sense::hover());
            ui.painter().rect_filled(r, 6.0, egui::Color32::BLACK);
            ui.put(r, egui::Spinner::new().size(36.0));
            return;
        };
        let s = orig.resolution_vec2();
        let scale = (ui.available_width() / s.x).min(max_h / s.y);
        let size = s * scale;
        ui.vertical_centered(|ui| {
            let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
            if (resp.dragged() || resp.clicked()) && resp.interact_pointer_pos().is_some() {
                let x = resp.interact_pointer_pos().unwrap().x;
                self.split = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            }
            let painter = ui.painter_at(rect);
            let full = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            painter.image(orig.id(), rect, full, egui::Color32::WHITE);
            let xs = rect.left() + rect.width() * self.split;
            let right = egui::Rect::from_min_max(egui::pos2(xs, rect.top()), rect.max);
            let uv = egui::Rect::from_min_max(egui::pos2(self.split, 0.0), egui::pos2(1.0, 1.0));
            painter.image(fixed.id(), right, uv, egui::Color32::WHITE);
            painter.line_segment([egui::pos2(xs, rect.top()), egui::pos2(xs, rect.bottom())], egui::Stroke::new(3.0, egui::Color32::WHITE));
            let c = egui::pos2(xs, rect.center().y);
            painter.circle_filled(c, 16.0, p.accent);
            painter.circle_stroke(c, 16.0, egui::Stroke::new(2.0, egui::Color32::WHITE));
            painter.text(c, egui::Align2::CENTER_CENTER, "◀▶", egui::FontId::proportional(13.0), egui::Color32::WHITE);
            let tag = |pos: egui::Pos2, align: egui::Align2, text: &str| {
                let galley = painter.layout_no_wrap(text.to_string(), egui::FontId::proportional(15.0), egui::Color32::WHITE);
                let r = align.anchor_size(pos, galley.size()).expand(6.0);
                painter.rect_filled(r, 4.0, egui::Color32::from_black_alpha(170));
                painter.galley(r.min + egui::vec2(6.0, 6.0), galley, egui::Color32::WHITE);
            };
            tag(rect.left_top() + egui::vec2(12.0, 12.0), egui::Align2::LEFT_TOP, tr!("Original"));
            tag(rect.right_top() + egui::vec2(-12.0, 12.0), egui::Align2::RIGHT_TOP, tr!("Corrected"));
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        });
    }
}

fn mmss(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

#[derive(Clone)]
struct Settings {
    crf: u32,
    cap: Option<f64>,
    hevc: bool,
    preset: &'static str,
    target: f64,
    auto: bool,
    p: Params,
    sched: Option<Sched>,
    t0: f64,
}

impl Brighten {
    fn start(&mut self, env: &Env, trial: bool) {
        let Some(ff) = env.deps.ff() else { return };
        let files = if trial {
            self.media.iter().map(|c| c.0.clone()).collect()
        } else {
            self.list.files.clone()
        };
        let dur = self.media.as_ref().map(|c| c.1.duration).unwrap_or(0.0);
        let st = Settings {
            crf: self.crf,
            cap: CAPS[self.cap].1,
            hevc: self.hevc,
            preset: ["fast", "medium", "slow"][self.preset],
            target: self.target,
            auto: self.auto_each,
            p: self.p.clone(),
            sched: self.sched.clone(),
            t0: (dur * self.pos / 100.0).min((dur - 10.0).max(0.0)),
        };
        let filters = env.deps.filters.clone();
        self.job.start(
            if trial {
                tr!("10-second test…")
            } else {
                tr!("Converting…")
            },
            move |job| {
                let has = |n: &str| filters.is_empty() || filters.contains(n);
                convert_worker(&ff, job, &files, &st, trial, &has)
            },
        );
    }
}

fn convert_worker(
    ff: &Ff,
    job: &Job,
    files: &[PathBuf],
    st: &Settings,
    trial: bool,
    has: &dyn Fn(&str) -> bool,
) -> Result<String> {
    let work = std::env::temp_dir().join(format!(
        "mediatoolbox_job_{}_{}",
        std::process::id(),
        chrono::Local::now().timestamp_millis()
    ));
    std::fs::create_dir_all(&work)?;
    struct Clean(PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _c = Clean(work.clone());
    let n = files.len();
    let mut last = None;
    for (idx, f) in files.iter().enumerate() {
        job.check()?;
        let name = f
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let info = ff.probe(f)?;
        let (mut pr, mut sched) = (st.p.clone(), st.sched.clone());
        if st.auto && !trial {
            job.status(tr!(
                "[{i}/{n}] Analysing {name}…",
                i = idx + 1,
                n = n,
                name = name
            ));
            let stt = analyze(ff, f, &info, None)?;
            let (ap, s2) = compute_params(&stt, st.target, &pr);
            pr.gamma = ap.gamma;
            pr.sat = ap.sat;
            pr.denoise = ap.denoise;
            pr.cdenoise = ap.cdenoise;
            pr.sharp = ap.sharp;
            sched = s2;
            job.log(tr!(
                "{name}: gamma {g}, noise ±{s}",
                name = name,
                g = format!("{:.2}", pr.gamma),
                s = format!("{:.1}", stt.sigma)
            ));
        }
        let t0 = if trial { st.t0 } else { 0.0 };
        let seg = if trial {
            10.0f64.min(info.duration - t0)
        } else {
            info.duration
        };
        let mut cmds = None;
        if pr.dynamic > 0.01 && sched.is_some() {
            let c = format!("cmds_{idx}.txt");
            write_commands(&work.join(&c), &pr, sched.as_ref(), t0, seg)?;
            cmds = Some(c);
        }
        let g0 = gamma_at(&pr, sched.as_ref(), t0);
        let vf = build_vf(&pr, g0, cmds.as_deref(), has);
        let out = if trial {
            std::env::temp_dir().join(format!(
                "prova_{}.mp4",
                f.file_stem().unwrap_or_default().to_string_lossy()
            ))
        } else {
            crate::core::ffmpeg::sibling(f, "_bright", "mp4", None)
        };
        let maxrate = st.cap.map(|c| (info.kbps * c).max(300.0) as u64);
        let mut venc = if st.hevc {
            let mut v = vec![
                s("-c:v"),
                s("libx265"),
                s("-preset"),
                s(st.preset),
                s("-crf"),
                s(st.crf + 3),
                s("-tag:v"),
                s("hvc1"),
            ];
            if let Some(m) = maxrate {
                v.extend([
                    s("-x265-params"),
                    format!("vbv-maxrate={m}:vbv-bufsize={m}"),
                ]);
            }
            v
        } else {
            let mut v = vec![
                s("-c:v"),
                s("libx264"),
                s("-preset"),
                s(st.preset),
                s("-crf"),
                s(st.crf),
            ];
            if let Some(m) = maxrate {
                v.extend([
                    s("-maxrate"),
                    format!("{m}k"),
                    s("-bufsize"),
                    format!("{m}k"),
                ]);
            }
            v
        };
        let audio = if ["", "aac", "mp3", "ac3"].contains(&info.audio_codec.as_str()) {
            vec![s("-c:a"), s("copy")]
        } else {
            vec![s("-c:a"), s("aac"), s("-b:a"), s("192k")]
        };
        let mut a = Vec::new();
        if trial {
            a.extend([s("-ss"), format!("{t0:.2}"), s("-t"), format!("{seg:.2}")]);
        }
        a.extend([
            s("-i"),
            p(f),
            s("-map"),
            s("0:v:0"),
            s("-map"),
            s("0:a?"),
            s("-vf"),
            vf,
        ]);
        a.append(&mut venc);
        a.extend([s("-pix_fmt"), s("yuv420p")]);
        a.extend(audio);
        a.extend([s("-movflags"), s("+faststart"), p(&out)]);
        job.status(if trial {
            tr!("[{i}/{n}] Test of {name}…", i = idx + 1, n = n, name = name)
        } else {
            tr!(
                "[{i}/{n}] Converting {name}…",
                i = idx + 1,
                n = n,
                name = name
            )
        });
        if let Err(e) = ff.run_in(
            &a,
            job,
            seg,
            idx as f32 / n as f32,
            1.0 / n as f32,
            Some(&work),
        ) {
            let _ = std::fs::remove_file(&out);
            return Err(e);
        }
        job.add_output(out.clone());
        last = Some((out, info, seg));
    }
    match (trial, last) {
        (true, Some((out, info, seg))) => {
            let new_kb = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0) as f64 / 1024.0;
            let old_kb = info.kbps * seg / 8.0;
            let _ = open::that_detached(&out);
            Ok(tr!(
                "Test ready: {mb} MB for {s} s ({x}× the original). Opening it in your player.",
                mb = format!("{:.1}", new_kb / 1024.0),
                s = format!("{seg:.0}"),
                x = format!("{:.2}", new_kb / old_kb.max(1.0))
            ))
        }
        _ => Ok(tr!(
            "Done: {n} videos saved next to the originals (_bright).",
            n = n
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamma_and_schedule() {
        assert!((gamma_for(0.2, 0.43) - (0.2f64.ln() / 0.43f64.ln())).abs() < 1e-9);
        assert_eq!(gamma_for(0.6, 0.43), 1.0);
        let st = Stats {
            times: (0..20).map(|i| i as f64).collect(),
            p40: (0..20).map(|i| 0.1 + 0.01 * i as f64).collect(),
            ok: vec![true; 20],
            refv: 0.2,
            sigma: 1.0,
        };
        let (p, sch) = compute_params(&st, 0.43, &Params::default());
        let sch = sch.unwrap();
        assert_eq!(sch.ratio.len(), 20);
        let g0 = gamma_at(&p, Some(&sch), 0.0);
        let g1 = gamma_at(&p, Some(&sch), 19.0);
        assert!(g0 > g1, "le scene piu' scure devono avere gamma piu' alto");
        assert_eq!(
            p.denoise,
            4.0f64
                .min(((7.0 * 1.0 * (p.gamma / 3.0).sqrt()).min(5.0) * 2.0).round() / 2.0)
                .max(p.denoise)
        );
    }

    #[test]
    fn noise_flat_is_zero() {
        let g = vec![100u8; 256 * 256];
        assert_eq!(residual_noise(&g, 256, 256), 0.0);
    }

    fn media() -> Option<(crate::core::ffmpeg::Ff, std::path::PathBuf)> {
        let dir = std::path::PathBuf::from(std::env::var("MT_MEDIA").ok()?);
        Some((crate::core::deps::Deps::detect(None).ff()?, dir))
    }

    #[test]
    fn brighten_real() {
        let Some((ff, d)) = media() else { return };
        let f = d.join("bw_dark.mp4");
        let info = ff.probe(&f).unwrap();
        let st = analyze(&ff, &f, &info, None).unwrap();
        let (p, sched) = compute_params(&st, 0.43, &Params::default());
        println!("ref {:.3} sigma {:.2} gamma {}", st.refv, st.sigma, p.gamma);
        assert!(p.gamma > 1.2, "video scuro: gamma {}", p.gamma);
        let set = Settings {
            crf: 23,
            cap: Some(1.3),
            hevc: false,
            preset: "fast",
            target: 0.43,
            auto: true,
            p: Params {
                strong: true,
                normalize: true,
                deband: true,
                temp: 0.3,
                clarity: 0.3,
                grain: 1.0,
                ..p
            },
            sched,
            t0: 0.0,
        };
        let job = Job::new(&egui::Context::default());
        let has = |_: &str| true;
        convert_worker(&ff, &job, std::slice::from_ref(&f), &set, false, &has).unwrap();
        let out = d.join("bw_dark_bright.mp4");
        assert!(ff.probe(&out).unwrap().duration > 7.0);
        let y = ff
            .grab_raw(&out, 4.0, "format=yuv420p,extractplanes=y", "gray")
            .unwrap();
        let y0 = ff
            .grab_raw(&f, 4.0, "format=yuv420p,extractplanes=y", "gray")
            .unwrap();
        let m = |v: &[u8]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
        println!("luminosita' media {:.1} -> {:.1}", m(&y0), m(&y));
        assert!(m(&y) > m(&y0) + 10.0);
    }
}
