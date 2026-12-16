// Nessuna console su Windows in release (in debug resta, utile per i messaggi).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod core;
mod i18n;
mod modules;
mod theme;
mod widgets;

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("{info}\n\n{}", std::backtrace::Backtrace::force_capture());
        let log = core::deps::data_dir().join("crash.log");
        let _ = std::fs::write(&log, &msg);
        // Solo per i crash del thread principale mostriamo una finestra:
        // gli errori nei lavori in background sono gia' gestiti e mostrati nell'interfaccia.
        if std::thread::current().name() == Some("main") {
            let _ = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("Media Toolbox")
                .set_description(format!(
                    "{}\n{}\n\n{}",
                    tr!("An unexpected error occurred. Details saved in:"),
                    log.display(),
                    info
                ))
                .show();
        }
    }));
}

fn main() -> eframe::Result {
    install_panic_hook();
    let icon = image::load_from_memory(include_bytes!("../assets/icon.png"))
        .map(|i| {
            let i = i.to_rgba8();
            egui::IconData {
                width: i.width(),
                height: i.height(),
                rgba: i.into_raw(),
            }
        })
        .ok();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Media Toolbox")
        .with_inner_size([1240.0, 820.0])
        .with_min_inner_size([900.0, 600.0])
        .with_drag_and_drop(true);
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Media Toolbox",
        options,
        Box::new(|cc| Ok(Box::new(app::MediaApp::new(cc)))),
    )
}
