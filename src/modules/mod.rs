//! Module registry. To add a module:
//!  1. create `src/modules/my_module.rs` with a struct implementing `Tool`;
//!  2. add `pub mod my_module;` below and an instance in `all()`.

use std::path::PathBuf;

use crate::core::deps::Deps;

pub mod brighten;
pub mod color_fix;
pub mod colorize;
pub mod convert;
pub mod file_dates;
pub mod har;
pub mod merge;
pub mod meta_template;
pub mod metadata;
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
            Category::Video => crate::tr!("VIDEO"),
            Category::Audio => crate::tr!("AUDIO"),
            Category::File => crate::tr!("FILES & WEB"),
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
    /// Module body (scrollable).
    fn ui(&mut self, ui: &mut egui::Ui, env: &Env);
    /// Fixed bar at the bottom: main buttons, progress and result. Always visible.
    fn footer(&mut self, _ui: &mut egui::Ui, _env: &Env) {}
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
