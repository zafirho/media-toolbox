# Media Toolbox

Free video, audio and file tools for Windows 10/11 in a single Rust executable with an
[egui](https://github.com/emilk/egui) interface. English and Italian, light and dark theme,
adjustable text size.

| Module | What it does |
|---|---|
| Convert & compress | H.264/H.265 compression, old AVI/DivX to MP4, optional restoration |
| Merge videos & photos | Drag-to-reorder list, WYSIWYG preview with rotation, gap-free render |
| Brighten video | VLC-equivalent gamma/contrast, scene-adaptive gamma, denoise, 3-way preview |
| Colour check & fix | Detects lost chroma data, tries U/V swap/shift/inversion fixes |
| Colorize (AI) | ECCV16 colorization network via [tract](https://github.com/sonos/tract), resumable |
| Repair broken videos | MP4 structure diagnosis, tolerant remux, H.264/HEVC frame carving |
| Extract sharp frames | Laplacian-variance frame picker |
| Explorer thumbnails | Embeds cover art in MP4 files, clears the Windows thumbnail cache |
| Virtual microphone | Plays audio into VB-Audio CABLE (WASAPI via cpal) |
| Set file dates | Created/modified/accessed dates, also from video metadata |
| HAR extractor | Extracts files from browser HAR archives |

Requires [FFmpeg](https://ffmpeg.org) (the app can install it with winget). Optional: [ExifTool](https://exiftool.org) for the advanced metadata editor.

Support the project: https://ko-fi.com/zafirho

## Build

GitHub Actions (`.github/workflows/build.yml`) builds on every push to `main`; the ready
package (exe + model) is under **Actions → latest run → Artifacts**. A `v*` tag also publishes
a Release.

Locally (Rust from https://rustup.rs, plus Visual Studio Build Tools on Windows):

```
cargo build --release
```

## Layout

```
src/
  main.rs, app.rs     window, sidebar, settings, about
  theme.rs            light/dark palettes, text sizes
  i18n.rs, i18n/it.rs translations (tr! macro); a test fails if a string is not translated
  widgets.rs          file list, pickers, previews, responsive columns
  core/               ffmpeg wrapper, background jobs, dependency detection
  modules/            one file per tool
tools/export_colorization_onnx.py   model export (run by CI)
```

## Adding a module

1. Create `src/modules/my_module.rs` with a struct implementing `Tool`
   (`id`, `name`, `icon`, `category`, `description`, `ui`, optional `footer`, `needs`, `on_drop`, `busy`).
2. Register it in `src/modules/mod.rs` (`pub mod` + `all()`).
3. Wrap every visible string in `tr!("...")` and add the Italian line to `src/i18n/it.rs`
   (`cargo test` lists the missing ones).

Long tasks use `Job` (`job.start(...)`, `job.ui(ui)` in the footer) and `Ff::run(...)` for
ffmpeg with progress and cancellation.
