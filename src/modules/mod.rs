//! Registro dei moduli. Per aggiungerne uno nuovo:
//!  1. crea `src/modules/mio_modulo.rs` con una struct che implementa `Tool`;
//!  2. aggiungi `pub mod mio_modulo;` qui sotto e un'istanza in `all()`.

use std::path::PathBuf;

use crate::core::deps::Deps;

pub mod brighten;
pub mod color_fix;
pub mod colorize;
pub mod convert;
pub mod file_dates;
pub mod har;
pub mod merge;
pub mod recover;
pub mod sharp_frames;
pub mod thumbnails;
pub mod virtual_mic;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    Video,
    Audio,
    File,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Category::Video => "VIDEO",
            Category::Audio => "AUDIO",
            Category::File => "FILE E WEB",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Need {
    Ffmpeg,
    Model,
}

/// Contesto passato a ogni modulo ad ogni fotogramma dell'interfaccia.
pub struct Env<'a> {
    pub deps: &'a Deps,
    pub ctx: &'a egui::Context,
}

pub trait Tool {
    /// Identificatore stabile (usato per ricordare l'ultimo modulo aperto).
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn icon(&self) -> &'static str;
    fn category(&self) -> Category;
    fn description(&self) -> &'static str;
    fn needs(&self) -> &'static [Need] {
        &[Need::Ffmpeg]
    }
    fn ui(&mut self, ui: &mut egui::Ui, env: &Env);
    /// File trascinati sulla finestra mentre il modulo e' aperto.
    fn on_drop(&mut self, _paths: Vec<PathBuf>) {}
    fn busy(&self) -> bool {
        false
    }
}

pub fn all(ctx: &egui::Context) -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(convert::Convert::new(ctx)),
        Box::new(merge::Merge::new(ctx)),
        Box::new(brighten::Brighten::new(ctx)),
        Box::new(color_fix::ColorFix::new(ctx)),
        Box::new(colorize::Colorize::new(ctx)),
        Box::new(recover::Recover::new(ctx)),
        Box::new(sharp_frames::SharpFrames::new(ctx)),
        Box::new(thumbnails::Thumbnails::new(ctx)),
        Box::new(virtual_mic::VirtualMic::new(ctx)),
        Box::new(file_dates::FileDates::new(ctx)),
        Box::new(har::Har::new(ctx)),
    ]
}
