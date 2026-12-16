//! GUI shell (P0–P2) — eframe/egui application wrapper.
//!
//! Entry point for the `gui` subcommand. P0 delivered the window,
//! theme and panel layout; P1 the live stage preview; P2 playback via
//! a background preview worker. Inspector editing (P3), audio (P5)
//! and export (P6) arrive in later phases.

pub mod app;
pub mod frames;
pub mod preview;

pub use app::StudioApp;

use crate::project::model::Project;
use crate::renderer::subtitles::FontStore;
use std::path::PathBuf;

/// Open the studio window. Blocks until the user closes it.
pub fn run(
    project: Project,
    project_dir: Option<PathBuf>,
    font: FontStore,
) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Batman Studio")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([1024.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Batman Studio",
        options,
        Box::new(move |cc| {
            StudioApp::apply_theme(&cc.egui_ctx);
            Ok(Box::new(StudioApp::new(project, project_dir, font)))
        }),
    )
    .map_err(|e| format!("eframe error: {e}"))
}
