# Media Toolbox

Raccolta di strumenti video, audio e file per Windows 10/11, in un unico eseguibile Rust
con interfaccia [egui](https://github.com/emilk/egui). Riunisce e sostituisce gli script Python
`comprimi_video`, `converti_video`, `unisci_video`, `schiarisci_video_v3`, `correggi_video_gui`,
`analisi_colore_video`, `fix_colori_video`, `colorizza_video`, `diagnosi_recupero_video`,
`sharp_frame_extractor`, `thumbnail_fix`, `thumbnail_windows`, `virtual_mic_player`,
`imposta_data_file`, `estrattore_har`.

## Compilazione

Automatica con GitHub Actions (`.github/workflows/build.yml`) a ogni push su `main`:
il pacchetto pronto (exe + modello) si scarica da **Actions → ultima esecuzione → Artifacts**.
Con un tag `v*` (es. `v0.1.0`) viene anche pubblicata una Release.

In locale (serve Rust da https://rustup.rs e, su Windows, i Build Tools di Visual Studio):

```
cargo build --release
```

## Struttura

```
src/
  main.rs            avvio, icona, gestione crash
  app.rs             finestra: barra laterale, pagina dipendenze
  theme.rs           colori e stile
  widgets.rs         lista file, selettori, anteprime
  core/
    deps.rs          ricerca ffmpeg / ffprobe / modello
    ffmpeg.rs        probe, esecuzione con avanzamento, fotogrammi grezzi
    job.rs           lavori in background (avanzamento, registro, annulla)
    proc.rs          processi senza finestre di console
  modules/           un file per modulo
tools/export_colorization_onnx.py   esportazione del modello (usata dalla CI)
```

## Aggiungere un modulo

1. Crea `src/modules/mio_modulo.rs` con una struct che implementa il trait `Tool`
   (`id`, `name`, `icon`, `category`, `description`, `ui`; facoltativi `needs`, `on_drop`, `busy`).
2. Aggiungi `pub mod mio_modulo;` e `Box::new(mio_modulo::MioModulo::new(ctx))` in `src/modules/mod.rs`.

Per i lavori lunghi usa `Job` (`job.start(...)`, poi `job.ui(ui)` per barra e registro) e
`Ff::run(...)` per eseguire ffmpeg con avanzamento e annullamento.
