//! Studio shell application — P0 (egui 0.38 API).
//!
//! Layout follows the approved wireframe (GUI plan, Figure 1):
//! top toolbar / left Library panel / central 9:16 stage / right
//! Inspector / bottom Timeline. Dark "Gotham" theme matching the
//! app's on-screen look (bg #10151d, panels #161d29, accent #d4875a).
//!
//! egui 0.38 notes: the App trait exposes `ui(&mut self, &mut Ui,
//! &mut Frame)` (context via `ui.ctx()`), and SidePanel/TopBottomPanel
//! are unified into `Panel` with `default_size`/`min_size`.

use super::preview::{self, PreviewWorker};
use crate::audio::analyzer::compute_rms_envelope;
use crate::audio::decode::decode_wav;
use crate::audio::lipsync::SpeechSource;
use crate::export::pipeline::{export_video, ExportStats};
use crate::project::model::{AudioRef, Project};
use super::frames;
use crate::project::serializer;
use crate::renderer::subtitles::FontStore;
use crate::svgscene::loader;
use crate::svgscene::watch::SceneWatcher;
use crate::timeline::timing::Timeline;
use egui::{
    Align, Align2, Button, Color32, FontId, Frame, ProgressBar, RichText, Sense,
    Stroke, TextureHandle, TextureOptions, Ui,
};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Camera presets accepted by the renderer (`_ => 1.48` covers
/// `wide` and `drift-down`, mirroring the original's default case).
const CAMERA_PRESETS: [&str; 6] = [
    "close-up",
    "push-in",
    "slow-zoom-in",
    "pull-out",
    "wide",
    "drift-down",
];

/// Undo history cap (whole-project snapshots are a few KB each).
const UNDO_LIMIT: usize = 100;
/// Continuous edits (drag, typing) coalesce into one undo entry while
/// the same tag repeats within this window.
const UNDO_BURST: Duration = Duration::from_millis(750);

// Theme tokens (Gotham): bg #10151d is only used by the stage fill;
// panels #161d29, deep #0b0f15, accent #d4875a.
const COL_PANEL: Color32 = Color32::from_rgb(0x16, 0x1d, 0x29);
pub(crate) const COL_DEEP: Color32 = Color32::from_rgb(0x0b, 0x0f, 0x15);
const COL_ACCENT: Color32 = Color32::from_rgb(0xd4, 0x87, 0x5a);
pub(crate) const COL_TEXT: Color32 = Color32::from_rgb(0xcf, 0xd8, 0xe6);
const COL_TEXT_DIM: Color32 = Color32::from_rgb(0x8b, 0x98, 0xab);
pub(crate) const COL_LINE: Color32 = Color32::from_rgb(0x2a, 0x35, 0x47);
const COL_SCENE_BLOCK: Color32 = Color32::from_rgb(0x5b, 0x6b, 0x7d);
const COL_SCENE_BLOCK_HI: Color32 = Color32::from_rgb(0x7f, 0x93, 0xa8);

pub struct StudioApp {
    /// Shared with the preview worker (Arc clones at play start).
    project: Arc<Project>,
    project_dir: Option<PathBuf>,
    /// Shared Arabic font store (also shared with the worker).
    font: Arc<FontStore>,
    /// Timeline rebuilt from the project (rebuilt on scene edits in P3).
    timeline: Timeline,
    /// WAV-driven mouth movement when audio is loaded, procedural
    /// fallback otherwise (P5).
    speech: SpeechSource,
    /// Playhead position in seconds (scrub + playback).
    playhead: f64,
    /// True while the playhead advances with wall-clock time (P2).
    playing: bool,
    /// Background preview renderer, spawned lazily on first play.
    worker: Option<PreviewWorker>,
    /// egui time of the previous frame, for wall-clock playback delta.
    last_ui_time: Option<f64>,
    /// Time the cached preview texture was rendered at.
    preview_time: Option<f64>,
    /// Cached stage texture (full 720x1280 frame at `preview_time`).
    preview_tex: Option<TextureHandle>,
    /// Selection index into project.scenes (drives the Inspector).
    selected_scene: Option<usize>,
    /// True when a project directory is open (Save/Export enabled later).
    has_dir: bool,
    // ---------------- editing state (P3) ----------------
    /// Bumped on every committed edit; the stage cache keys on it.
    revision: u64,
    /// Revision the preview texture was rendered at.
    preview_rev: u64,
    /// Whole-project snapshots for undo (oldest last).
    undo_stack: Vec<Project>,
    /// Whole-project snapshots for redo (newest last).
    redo_stack: Vec<Project>,
    /// Tag of the last continuous edit burst (drag/typing coalescing).
    last_edit_tag: Option<String>,
    /// When the last edit change was committed.
    last_edit_time: Option<Instant>,
    // ---------------- file I/O state (P4) ----------------
    /// True when the project differs from the saved file on disk.
    dirty: bool,
    /// Transient status message (load/save results), shown for 5 s.
    pub(crate) status: Option<(String, Instant)>,
    /// Last window title sent to the viewport (only re-send on change).
    last_title: Option<String>,
    // ---------------- audio state (P5) ----------------
    /// Audio duration when a WAV is loaded (drives timeline rescale).
    audio_duration: Option<f64>,
    /// Path of the loaded WAV (for the toolbar indicator).
    audio_path: Option<PathBuf>,
    // ---------------- export state (P6) ----------------
    /// Running export job (progress channel to the worker thread).
    export: Option<ExportJob>,
    /// Latest progress report (frames_done, total_frames).
    export_progress: (u64, u64),
    // ---------------- SVG scenes (S3) ----------------
    /// Shared SVG scene registry, keyed by Scene.id. The preview worker
    /// reads it under the lock every frame, so a watcher-driven swap
    /// reaches playback without respawning the worker.
    svg_scenes: preview::SceneRegistry,
    /// Load/validation errors of the current registry (one per broken
    /// `svgScene` reference), shown in the bottom error panel.
    svg_errors: Vec<loader::SceneLoadError>,
    /// Polling watcher over the referenced SVG files (S3 live reload).
    watcher: SceneWatcher,
    /// Frame-mode editor (Phase P2): `Some` when the opened project has
    /// `editorMode: "frames"` — the shell then shows the layer manager,
    /// frame top bar and composed-frame stage instead of the timeline
    /// panels (which return in P5 as the dual-mode timeline).
    pub(crate) frames: Option<frames::FrameEditor>,
}

/// One active MP4 export. Dropping the job just abandons the worker
/// thread (the pipeline finishes writing and the channel receiver
/// going away is ignored by the progress closure).
struct ExportJob {
    /// Progress / completion events from the export thread.
    rx: Receiver<ExportEvent>,
    /// Output path being written (for the progress bar label).
    out: PathBuf,
}

/// Messages sent from the export thread to the UI.
enum ExportEvent {
    Progress(u64, u64),
    Done(Result<ExportStats, String>),
}

/// How long a status message stays visible in the toolbar.
const STATUS_TTL: Duration = Duration::from_secs(5);

impl StudioApp {
    pub fn new(project: Project, project_dir: Option<PathBuf>, font: FontStore) -> Self {
        let has_dir = project_dir.is_some();
        let frames = frames::for_project(&project, project_dir.as_ref());
        let timeline = Timeline::from_scenes(&project.scenes, None);
        let mut app = Self {
            project: Arc::new(project),
            project_dir,
            font: Arc::new(font),
            timeline,
            speech: SpeechSource::None,
            playhead: 0.0,
            playing: false,
            worker: None,
            last_ui_time: None,
            preview_time: None,
            preview_tex: None,
            selected_scene: None,
            has_dir,
            revision: 0,
            preview_rev: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_edit_tag: None,
            last_edit_time: None,
            dirty: false,
            status: None,
            last_title: None,
            audio_duration: None,
            audio_path: None,
            export: None,
            export_progress: (0, 0),
            svg_scenes: preview::empty_registry(),
            svg_errors: Vec::new(),
            watcher: SceneWatcher::new(),
            frames,
        };
        // Best-effort: honor the project's saved audio config. A
        // missing/broken file only produces a status message.
        if let Some(dir) = app.project_dir.clone() {
            app.try_load_project_audio(&dir);
        }
        app.reload_svg_scenes();
        app
    }

    /// Dark Gotham theme per the plan's token table (§6). Applied to
    /// all themes (light + dark) so the look is theme-independent.
    pub fn apply_theme(ctx: &egui::Context) {
        ctx.all_styles_mut(|style| {
            let v = &mut style.visuals;
            v.panel_fill = COL_PANEL;
            v.window_fill = COL_PANEL;
            v.extreme_bg_color = COL_DEEP;
            v.faint_bg_color = COL_DEEP;
            v.selection.bg_fill = COL_ACCENT.gamma_multiply(0.35);
            v.selection.stroke = Stroke::new(1.0, COL_ACCENT);
            v.widgets.noninteractive.bg_stroke = Stroke::new(0.5, COL_LINE);
            v.widgets.inactive.bg_stroke = Stroke::new(0.5, COL_LINE);
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, COL_ACCENT);
            v.widgets.active.bg_stroke = Stroke::new(1.0, COL_ACCENT);
            v.override_text_color = Some(COL_TEXT);
            v.window_stroke = Stroke::new(1.0, COL_LINE);
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(10.0, 4.0);
        });
    }

    // ---------------- panels ----------------

    fn top_bar(&mut self, ui: &mut Ui) {
        Frame::default()
            .fill(COL_DEEP)
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("BATMAN STUDIO")
                            .strong()
                            .color(COL_ACCENT)
                            .size(16.0),
                    );
                    ui.separator();
                    let scene_count = self.project.scenes.len();
                    let total = self.total_duration();
                    ui.label(
                        RichText::new(format!(
                            "{} scenes  ·  {:.1}s  ·  {}x{} @ {}fps",
                            scene_count,
                            total,
                            self.project.video.width,
                            self.project.video.height,
                            self.project.video.fps
                        ))
                        .color(COL_TEXT_DIM),
                    );
                    // Audio indicator + load/remove (P5).
                    ui.separator();
                    if ui.small_button("Audio…").clicked() {
                        self.audio_dialog();
                    }
                    match (&self.audio_path, self.audio_duration) {
                        (Some(p), Some(d)) => {
                            ui.label(
                                RichText::new(format!(
                                    "{} · {:.1}s",
                                    p.file_name()
                                        .map(|f| f.to_string_lossy().into_owned())
                                        .unwrap_or_default(),
                                    d
                                ))
                                .color(COL_ACCENT)
                                .small(),
                            );
                            if ui
                                .small_button("✕")
                                .on_hover_text("Remove audio — procedural mouth, scene durations")
                                .clicked()
                            {
                                self.clear_audio();
                            }
                        }
                        _ => {
                            ui.label(
                                RichText::new("no audio — procedural mouth")
                                    .color(COL_TEXT_DIM)
                                    .small(),
                            );
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        // Export (P6) — dialog + background thread +
                        // progress bar; disabled while a job runs.
                        if self.exporting() {
                            let (done, total) = self.export_progress;
                            let frac = if total > 0 {
                                done as f32 / total as f32
                            } else {
                                0.0
                            };
                            ui.add(
                                ProgressBar::new(frac).text(format!("{done}/{total} frames")),
                            );
                        } else if ui
                            .add_enabled(true, Button::new("Export MP4"))
                            .on_hover_text("Render the whole timeline to an MP4 via ffmpeg")
                            .clicked()
                        {
                            self.export_dialog();
                        }
                        ui.separator();
                        if ui.button("Save As…").clicked() {
                            self.save_as_dialog();
                        }
                        let save_label = if self.dirty { "Save •" } else { "Save" };
                        let save_resp = ui
                            .add_enabled(true, Button::new(save_label))
                            .on_hover_text(match &self.project_dir {
                                Some(d) => format!("Ctrl+S — saves to {}", d.join("project.json").display()),
                                None => "Ctrl+S — choose a file (no project directory open)".into(),
                            });
                        if save_resp.clicked() {
                            self.save_current();
                        }
                        if ui.button("Open…").on_hover_text("Ctrl+O — open a project.json").clicked() {
                            self.open_dialog();
                        }
                        ui.separator();
                        // Transient status (open/save results), 5 s.
                        if let Some((msg, when)) = &self.status {
                            if when.elapsed() < STATUS_TTL {
                                ui.label(RichText::new(msg).color(COL_TEXT_DIM).small());
                            }
                        }
                        if self.dirty {
                            ui.label(
                                RichText::new("unsaved changes")
                                    .color(COL_ACCENT)
                                    .small(),
                            );
                        }
                        ui.separator();
                        // Undo/redo (P3) — also on Ctrl+Z / Ctrl+Shift+Z.
                        if ui
                            .add_enabled(!self.redo_stack.is_empty(), Button::new("↷ Redo"))
                            .clicked()
                        {
                            self.redo();
                        }
                        if ui
                            .add_enabled(!self.undo_stack.is_empty(), Button::new("↶ Undo"))
                            .clicked()
                        {
                            self.undo();
                        }
                    });
                });
            });
    }

    fn library_panel(&mut self, ui: &mut Ui) {
        egui::Panel::left("library")
            .resizable(true)
            .default_size(200.0)
            .show(ui, |ui| {
                ui.label(RichText::new("SCENES").weak().small());
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (i, sc) in self.project.scenes.iter().enumerate() {
                        let selected = self.selected_scene == Some(i);
                        let label = format!("{}. {} ({:.1}s)", i + 1, sc.id, sc.duration);
                        if ui
                            .selectable_label(selected, RichText::new(&label).color(COL_TEXT))
                            .clicked()
                        {
                            self.selected_scene = Some(i);
                        }
                    }
                });
            });
    }

    fn inspector_panel(&mut self, ui: &mut Ui) {
        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(260.0)
            .show(ui, |ui| {
                ui.label(RichText::new("INSPECTOR").weak().small());
                ui.separator();
                match self.selected_scene {
                    None => {
                        ui.label(
                            RichText::new("Select a scene to edit it.").color(COL_TEXT_DIM),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "Project: {}\nSchema v{}\nAudio: {}",
                                self.project.meta.title,
                                self.project.schema_version,
                                self.project
                                    .audio
                                    .as_ref()
                                    .map(|a| a.file.as_str())
                                    .unwrap_or("(none)")
                            ))
                            .color(COL_TEXT_DIM)
                            .small(),
                        );
                    }
                    Some(i) => {
                        ui.label(
                            RichText::new(format!(
                                "SCENE {} / {}",
                                i + 1,
                                self.project.scenes.len()
                            ))
                            .weak()
                            .small(),
                        );
                        ui.separator();

                        // Widgets edit local copies; changes are
                        // committed to the model with undo support.
                        let (mut dur, mut dark, mut text, mut card, emo, cam, gest, highlight) = {
                            let s = &self.project.scenes[i];
                            (
                                s.duration,
                                s.darkness,
                                s.text.clone(),
                                s.card.clone(),
                                s.emotion.clone(),
                                s.camera.clone(),
                                s.gesture.clone(),
                                s.highlight.join("، "),
                            )
                        };
                        let mut emo_sel = emo.clone();
                        let mut cam_sel = cam.clone();
                        let mut gest_sel = gest.clone();

                        egui::Grid::new("insp_grid")
                            .num_columns(2)
                            .spacing([8.0, 4.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("ID").weak());
                                ui.label(&self.project.scenes[i].id);
                                ui.end_row();

                                ui.label(RichText::new("Duration").weak());
                                let r = ui.add(
                                    egui::DragValue::new(&mut dur)
                                        .speed(0.1)
                                        .range(0.5..=30.0)
                                        .suffix(" s"),
                                );
                                if r.changed() {
                                    self.push_undo_debounced("duration");
                                    Arc::make_mut(&mut self.project).scenes[i].duration = dur;
                                    self.after_edit();
                                }
                                ui.end_row();

                                ui.label(RichText::new("Emotion").weak());
                                let emo_before = emo_sel.clone();
                                egui::ComboBox::from_id_salt("emo_cb")
                                    .selected_text(&emo_sel)
                                    .width(120.0)
                                    .show_ui(ui, |ui| {
                                        for n in crate::project::model::emotion_names() {
                                            ui.selectable_value(&mut emo_sel, n.to_string(), n);
                                        }
                                    });
                                if emo_sel != emo_before {
                                    self.push_undo_debounced("emotion");
                                    Arc::make_mut(&mut self.project).scenes[i].emotion =
                                        emo_sel.clone();
                                    self.after_edit();
                                }
                                ui.end_row();

                                ui.label(RichText::new("Gesture").weak());
                                let gest_before = gest_sel.clone();
                                egui::ComboBox::from_id_salt("gest_cb")
                                    .selected_text(&gest_sel)
                                    .width(120.0)
                                    .show_ui(ui, |ui| {
                                        for n in crate::project::model::gesture_names() {
                                            ui.selectable_value(&mut gest_sel, n.to_string(), n);
                                        }
                                    });
                                if gest_sel != gest_before {
                                    self.push_undo_debounced("gesture");
                                    Arc::make_mut(&mut self.project).scenes[i].gesture =
                                        gest_sel.clone();
                                    self.after_edit();
                                }
                                ui.end_row();

                                ui.label(RichText::new("Camera").weak());
                                let cam_before = cam_sel.clone();
                                egui::ComboBox::from_id_salt("cam_cb")
                                    .selected_text(&cam_sel)
                                    .width(120.0)
                                    .show_ui(ui, |ui| {
                                        for n in CAMERA_PRESETS {
                                            ui.selectable_value(&mut cam_sel, n.to_string(), n);
                                        }
                                    });
                                if cam_sel != cam_before {
                                    self.push_undo_debounced("camera");
                                    Arc::make_mut(&mut self.project).scenes[i].camera =
                                        cam_sel.clone();
                                    self.after_edit();
                                }
                                ui.end_row();

                                ui.label(RichText::new("Darkness").weak());
                                let r = ui.add(
                                    egui::DragValue::new(&mut dark)
                                        .speed(0.01)
                                        .range(0.0..=1.0),
                                );
                                if r.changed() {
                                    self.push_undo_debounced("darkness");
                                    Arc::make_mut(&mut self.project).scenes[i].darkness = dark;
                                    self.after_edit();
                                }
                                ui.end_row();

                                ui.label(RichText::new("Subtitle").weak());
                                let out = egui::TextEdit::multiline(&mut text)
                                    .desired_width(ui.available_width())
                                    .desired_rows(3)
                                    .font(egui::TextStyle::Small)
                                    .show(ui);
                                if out.response.changed() {
                                    self.push_undo_debounced("subtitle");
                                    Arc::make_mut(&mut self.project).scenes[i].text =
                                        text.clone();
                                    self.after_edit();
                                }
                                ui.end_row();

                                ui.label(RichText::new("Card").weak());
                                let out = egui::TextEdit::singleline(&mut card)
                                    .desired_width(ui.available_width())
                                    .font(egui::TextStyle::Small)
                                    .show(ui);
                                if out.response.changed() {
                                    self.push_undo_debounced("card");
                                    Arc::make_mut(&mut self.project).scenes[i].card =
                                        card.clone();
                                    self.after_edit();
                                }
                                ui.end_row();

                                ui.label(RichText::new("Highlight").weak());
                                ui.label(RichText::new(highlight).color(COL_TEXT_DIM).small());
                                ui.end_row();
                            });
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Edits rebuild the preview immediately · Ctrl+Z undo")
                                .color(COL_TEXT_DIM)
                                .small(),
                        );
                    }
                }
            });
    }

    fn timeline_panel(&mut self, ui: &mut Ui) {
        egui::Panel::bottom("timeline")
            .resizable(true)
            .default_size(150.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("TIMELINE").weak().small());
                    let t =
                        format!("{:.2} / {:.2} s", self.playhead, self.total_duration());
                    ui.label(RichText::new(t).color(COL_TEXT_DIM).small());
                });
                ui.separator();

                let total = self.total_duration().max(0.001);
                let width = ui.available_width();
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(width, 44.0), Sense::click_and_drag());

                // Scene blocks, proportional widths; their rects are
                // kept for click-to-select below.
                let mut blocks: Vec<(usize, egui::Rect, f64)> = Vec::new(); // (idx, rect, start)
                let mut x = rect.left();
                let mut start = 0.0;
                for (i, sc) in self.project.scenes.iter().enumerate() {
                    let w = rect.width() * (sc.duration / total) as f32;
                    let block = egui::Rect::from_min_size(
                        egui::pos2(x, rect.top() + 4.0),
                        egui::vec2((w - 2.0).max(1.0), rect.height() - 8.0),
                    );
                    let selected = self.selected_scene == Some(i);
                    let fill = if selected { COL_SCENE_BLOCK_HI } else { COL_SCENE_BLOCK };
                    ui.painter().rect_filled(block, 3.0, fill);
                    ui.painter().rect_stroke(
                        block,
                        3.0,
                        Stroke::new(1.0, COL_LINE),
                        egui::StrokeKind::Inside,
                    );
                    if block.width() > 40.0 {
                        ui.painter().text(
                            block.center_top() + egui::vec2(0.0, 10.0),
                            Align2::CENTER_TOP,
                            &sc.id,
                            FontId::proportional(11.0),
                            COL_DEEP,
                        );
                    }
                    blocks.push((i, block, start));
                    x += w;
                    start += sc.duration;
                }

                // Interaction: drag = scrub (pauses playback); click on
                // a scene block selects it and jumps to its start.
                if resp.dragged() {
                    self.playing = false;
                    if let Some(p) = resp.interact_pointer_pos() {
                        let f = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                        self.playhead = (f * total as f32) as f64;
                    }
                } else if resp.clicked() {
                    if let Some(p) = resp.interact_pointer_pos() {
                        match blocks.iter().find(|(_, b, _)| b.contains(p)) {
                            Some((i, _, scene_start)) => {
                                self.playing = false;
                                self.selected_scene = Some(*i);
                                self.playhead = *scene_start;
                            }
                            None => {
                                let f = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                                self.playhead = (f * total as f32) as f64;
                            }
                        }
                    }
                }
                let px =
                    rect.left() + rect.width() * (self.playhead / total) as f32;
                ui.painter().line_segment(
                    [egui::pos2(px, rect.top()), egui::pos2(px, rect.bottom())],
                    Stroke::new(2.0, COL_ACCENT),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let ctx = ui.ctx().clone();
                    let label = if self.playing { "⏸" } else { "▶" };
                    if ui.button(RichText::new(label).size(14.0)).clicked() {
                        self.toggle_play(&ctx);
                    }
                    if ui.button(RichText::new("⏮").size(14.0)).clicked() {
                        self.playing = false;
                        self.playhead = 0.0;
                    }
                    ui.label(
                        RichText::new(if self.playing { "playing" } else { "paused" })
                            .color(COL_TEXT_DIM)
                            .small(),
                    );
                    ui.label(
                        RichText::new("Space = play/pause · ←/→ = step frame · Home = rewind")
                            .color(COL_TEXT_DIM)
                            .small(),
                    );
                });
            });
    }

    fn stage(&mut self, ui: &mut Ui) {
        central_panel_fill(ui, COL_DEEP, |ui| {
            // 9:16 stage, aspect-fit inside the panel (live preview).
            let avail = ui.available_size();
            let (w, h) = if avail.x / avail.y > 720.0 / 1280.0 {
                (avail.y * 720.0 / 1280.0, avail.y)
            } else {
                (avail.x, avail.x * 1280.0 / 720.0)
            };
            let (rect, _resp) =
                ui.allocate_exact_size(egui::vec2(w.max(10.0), h.max(10.0)), Sense::hover());
            let ctx = ui.ctx().clone();

            // While playing, adopt the newest worker frame if one is
            // ready (UI never blocks on the render). While paused,
            // render synchronously so scrubbing responds instantly.
            if self.playing {
                if let Some(frame) = self.worker.as_ref().and_then(|w| w.take_latest()) {
                    self.adopt_frame(ctx.clone(), frame);
                }
            } else {
                let stale = match (self.preview_tex.as_ref(), self.preview_time) {
                    (Some(_), Some(t)) => {
                        (self.playhead - t).abs() > 1e-6
                            || self.preview_rev != self.revision
                    }
                    _ => true,
                };
                if stale {
                    self.render_preview(ctx);
                }
            }
            if let Some(tex) = self.preview_tex.as_ref() {
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter()
                    .image(tex.id(), rect, uv, Color32::WHITE);
            }
            ui.painter().rect_stroke(
                rect,
                2.0,
                Stroke::new(1.0, COL_LINE),
                egui::StrokeKind::Inside,
            );
        });
    }

    /// Render the frame at the current playhead into the preview texture.
    ///
    /// Reuses the headless pipeline verbatim (evaluate + render_frame),
    /// so what the stage shows is byte-identical to `frame <t> out.png`.
    fn render_preview(&mut self, ctx: egui::Context) {
        let t = self.playhead.clamp(0.0, self.timeline.total_duration);
        let pixmap = self.render_project_frame(t);
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [pixmap.width() as usize, pixmap.height() as usize],
            pixmap.data(),
        );
        let tex = ctx.load_texture("stage_preview", image, TextureOptions::default());
        self.preview_tex = Some(tex);
        self.preview_time = Some(t);
        self.preview_rev = self.revision;
    }

    /// Upload a worker-delivered frame as the stage texture.
    fn adopt_frame(&mut self, ctx: egui::Context, frame: preview::RenderedFrame) {
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [frame.pixmap.width() as usize, frame.pixmap.height() as usize],
            frame.pixmap.data(),
        );
        let tex = ctx.load_texture("stage_preview", image, TextureOptions::default());
        self.preview_tex = Some(tex);
        self.preview_time = Some(frame.t);
        self.preview_rev = self.revision;
        self.playhead = frame.t;
    }

    /// Headless frame render at time `t` (testable without a display).
    /// Delegates to the shared pipeline used by the preview worker, so
    /// scrub and playback paths render byte-identical frames.
    fn render_project_frame(&self, t: f64) -> tiny_skia::Pixmap {
        preview::render_frame_at(&self.project, &self.timeline, &self.font, &self.speech, t, &self.svg_scenes)
    }

    fn total_duration(&self) -> f64 {
        self.project.scenes.iter().map(|s| s.duration).sum()
    }

    // ---------------- editing (P3) ----------------

    /// Snapshot the project for undo before applying a change. Burst
    /// coalescing: a repeating tag within `UNDO_BURST` (a drag or a
    /// typing session) extends the previous entry instead of adding one.
    fn push_undo_debounced(&mut self, tag: &str) {
        let now = Instant::now();
        let new_burst = self.last_edit_tag.as_deref() != Some(tag)
            || self
                .last_edit_time
                .map_or(true, |t| now.duration_since(t) > UNDO_BURST);
        self.last_edit_tag = Some(tag.to_string());
        self.last_edit_time = Some(now);
        if new_burst {
            self.undo_stack.push(self.project.as_ref().clone());
            if self.undo_stack.len() > UNDO_LIMIT {
                self.undo_stack.remove(0);
            }
            self.redo_stack.clear();
        }
    }

    /// Common post-edit bookkeeping: rebuild the timeline, clamp the
    /// playhead, invalidate the preview cache, drop the stale worker
    /// (it holds Arc copies of the pre-edit data) and pause playback.
    fn after_edit(&mut self) {
        self.rebuild_timeline();
        self.playhead = self.playhead.clamp(0.0, self.timeline.total_duration);
        self.revision += 1;
        self.worker = None;
        self.playing = false;
        self.dirty = true;
    }

    /// Rebuild the timeline, rescaled to the loaded audio duration
    /// when one is present (the original's rescale-to-audio behavior).
    fn rebuild_timeline(&mut self) {
        self.timeline = Timeline::from_scenes(&self.project.scenes, self.audio_duration);
    }

    fn undo(&mut self) {
        if let Some(prev) = self.undo_stack.pop() {
            self.redo_stack.push(self.project.as_ref().clone());
            self.project = Arc::new(prev);
            self.after_edit();
            self.last_edit_tag = None;
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(self.project.as_ref().clone());
            self.project = Arc::new(next);
            self.after_edit();
            self.last_edit_tag = None;
        }
    }

    // ---------------- file I/O (P4) ----------------

    pub(crate) fn set_status(&mut self, msg: String) {
        self.status = Some((msg, Instant::now()));
    }

    /// Push the window title (project name + unsaved marker); only
    /// sends a viewport command when the title actually changed.
    fn update_title(&mut self, ctx: &egui::Context) {
        let title = format!(
            "Batman Studio{} — {}",
            if self.dirty { " •" } else { "" },
            self.project.meta.title
        );
        if self.last_title.as_deref() != Some(title.as_str()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = Some(title);
        }
    }

    /// Swap in a loaded project and reset all session state (playhead,
    /// selection, undo history, preview cache). Shared by Open and tests.
    fn set_project(&mut self, project: Project, dir: Option<PathBuf>) {
        self.project = Arc::new(project);
        self.project_dir = dir;
        self.has_dir = self.project_dir.is_some();
        self.timeline = Timeline::from_scenes(&self.project.scenes, None);
        self.playhead = 0.0;
        self.playing = false;
        self.worker = None;
        self.selected_scene = None;
        self.preview_time = None;
        self.preview_tex = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_edit_tag = None;
        self.revision += 1;
        self.dirty = false;
        // Reset the audio pipeline, then honor the project's config.
        self.speech = SpeechSource::None;
        self.audio_duration = None;
        self.audio_path = None;
        if let Some(d) = self.project_dir.clone() {
            self.try_load_project_audio(&d);
        }
        // Reset + reload the SVG scene registry for the new project.
        self.svg_errors.clear();
        self.reload_svg_scenes();
    }

    /// Load a `project.json` file. Headless-testable (no dialog).
    fn load_project_from(&mut self, path: &Path) -> Result<(), String> {
        let project = serializer::open_project(path)?;
        let dir = path.parent().map(|p| p.to_path_buf());
        self.set_project(project, dir);
        Ok(())
    }

    /// Write the project to `path` (JSON) and remember its directory.
    /// Headless-testable (no dialog).
    fn save_project_to(&mut self, path: &Path) -> Result<(), String> {
        serializer::save_project_json(&self.project, path)?;
        self.project_dir = path.parent().map(|p| p.to_path_buf());
        self.has_dir = self.project_dir.is_some();
        self.dirty = false;
        Ok(())
    }

    /// Save to the open project directory, or fall back to Save As.
    fn save_current(&mut self) {
        let dir = self.project_dir.clone();
        match dir {
            Some(dir) => {
                let path = dir.join("project.json");
                match self.save_project_to(&path) {
                    Ok(()) => self.set_status(format!("Saved {}", path.display())),
                    Err(e) => self.set_status(format!("Save failed: {e}")),
                }
            }
            None => self.save_as_dialog(),
        }
    }

    /// Native Open dialog (freedesktop portal backend).
    fn open_dialog(&mut self) {
        let picked = rfd::FileDialog::new()
            .add_filter("Batman project (*.json)", &["json"])
            .pick_file();
        match picked {
            Some(path) => match self.load_project_from(&path) {
                Ok(()) => self.set_status(format!("Opened {}", path.display())),
                Err(e) => self.set_status(format!("Open failed: {e}")),
            },
            None => self.set_status("Open cancelled".into()),
        }
    }

    /// Native Save As dialog (freedesktop portal backend).
    fn save_as_dialog(&mut self) {
        let picked = rfd::FileDialog::new()
            .add_filter("Batman project (*.json)", &["json"])
            .set_file_name("project.json")
            .save_file();
        match picked {
            Some(path) => match self.save_project_to(&path) {
                Ok(()) => self.set_status(format!("Saved {}", path.display())),
                Err(e) => self.set_status(format!("Save failed: {e}")),
            },
            None => self.set_status("Save cancelled".into()),
        }
    }

    // ---------------- SVG scenes (S3: project integration + live reload) ----------------

    /// (Re)build the SVG scene registry from the project's `svgScene`
    /// fields and re-arm the watcher over the referenced files. Errors
    /// are collected (never panic, never silently drop the project):
    /// they surface in the bottom error panel until fixed or reloaded.
    fn reload_svg_scenes(&mut self) {
        let dir = self.project_dir.as_deref();
        let (map, errors) = loader::load_scene_registry(&self.project, dir);
        *self.svg_scenes.write().expect("scene registry") = map;
        self.svg_errors = errors;
        self.watcher.track(loader::scene_paths(&self.project, dir));
    }

    /// Watcher tick (once per UI frame): reload any changed scene file
    /// and invalidate the preview. Runs headless-safe (no egui work
    /// unless something actually changed).
    fn poll_svg_changes(&mut self, ctx: &egui::Context) {
        let changed = self.watcher.poll();
        if changed.is_empty() {
            return;
        }
        self.reload_svg_scenes();
        self.revision += 1;
        self.preview_time = None; // force a stage re-render
        self.set_status(format!(
            "SVG scene{} reloaded ({})",
            if changed.len() > 1 { "s" } else { "" },
            changed
                .iter()
                .map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        ctx.request_repaint();
    }

    /// Bottom panel listing SVG scene load/validation errors —
    /// `path — line N: message` — only visible while errors exist.
    /// A broken scene file must never panic the app (plan §5 S3).
    fn svg_error_panel(&self, ui: &mut Ui) {
        if self.svg_errors.is_empty() {
            return;
        }
        egui::Panel::bottom("svg_scene_errors")
            .resizable(false)
            .default_size(90.0)
            .frame(Frame::default().fill(COL_DEEP).inner_margin(6.0))
            .show(ui, |ui| {
                ui.label(RichText::new(format!(
                    "SVG scene errors ({}):",
                    self.svg_errors.len()
                )).color(Color32::from_rgb(0xe0, 0x6c, 0x5a)).strong());
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for e in &self.svg_errors {
                        ui.monospace(RichText::new(format!(
                            "[{}] {} — {}",
                            e.scene_id,
                            e.path.display(),
                            e.message
                        )).color(Color32::from_rgb(0xe0, 0x8a, 0x7a)));
                    }
                });
            });
    }

    // ---------------- audio (P5) ----------------

    /// Decode a WAV, compute the 50 Hz RMS envelope and switch the
    /// whole pipeline (lipsync mouth movement + timeline rescale to
    /// the audio duration) onto the audio. Headless-testable.
    fn load_audio_from(&mut self, path: &Path) -> Result<(), String> {
        let decoded = decode_wav(path)?;
        let env = compute_rms_envelope(&decoded.samples, decoded.sample_rate, 50);
        if env.is_empty() {
            return Err(format!("no audio samples in {}", path.display()));
        }
        self.speech = SpeechSource::Envelope { env, sample_rate_hz: 50.0 };
        self.audio_duration = Some(decoded.duration_secs);
        self.audio_path = Some(path.to_path_buf());
        self.rebuild_timeline();
        self.playhead = self.playhead.clamp(0.0, self.timeline.total_duration);
        self.revision += 1;
        self.worker = None;
        self.playing = false;
        self.dirty = true;
        // Record in the project (relative when under the project dir).
        let file = match &self.project_dir {
            Some(dir) => path
                .strip_prefix(dir)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| path.to_string_lossy().into_owned()),
            None => path.to_string_lossy().into_owned(),
        };
        Arc::make_mut(&mut self.project).audio = Some(AudioRef { file, analyzed: true });
        Ok(())
    }

    /// Best-effort load of the project's saved audio config; a missing
    /// or broken file only produces a status message.
    fn try_load_project_audio(&mut self, dir: &Path) {
        let rel = self.project.audio.as_ref().map(|a| a.file.clone());
        let Some(rel) = rel else { return };
        match crate::project::manager::resolve_asset(dir, &rel) {
            Ok(path) => {
                if let Err(e) = self.load_audio_from(&path) {
                    self.set_status(format!("project audio not loaded: {e}"));
                }
            }
            Err(e) => self.set_status(format!("project audio not loaded: {e}")),
        }
    }

    /// Remove the loaded audio: procedural mouth movement returns and
    /// the timeline rescales back to the scene durations.
    fn clear_audio(&mut self) {
        self.speech = SpeechSource::None;
        self.audio_duration = None;
        self.audio_path = None;
        Arc::make_mut(&mut self.project).audio = None;
        self.rebuild_timeline();
        self.playhead = self.playhead.clamp(0.0, self.timeline.total_duration);
        self.revision += 1;
        self.worker = None;
        self.playing = false;
        self.dirty = true;
    }

    /// Native audio-pick dialog (WAV).
    fn audio_dialog(&mut self) {
        let picked = rfd::FileDialog::new()
            .add_filter("WAV audio (*.wav)", &["wav"])
            .pick_file();
        match picked {
            Some(path) => match self.load_audio_from(&path) {
                Ok(()) => {
                    let d = self.audio_duration.unwrap_or(0.0);
                    self.set_status(format!(
                        "Audio loaded: {} ({:.1}s) — timeline rescaled",
                        path.file_name().unwrap_or_default().to_string_lossy(),
                        d
                    ));
                }
                Err(e) => self.set_status(format!("Audio failed: {e}")),
            },
            None => self.set_status("Audio load cancelled".into()),
        }
    }

    // ---------------- export (P6) ----------------

    /// Spawn an MP4 export on a background thread via the S5 pipeline.
    /// Uses the loaded WAV (mux + lipsync) when one is present; the
    /// already-computed envelope is handed over so it is not redone.
    fn start_export(&mut self, out: PathBuf) {
        let (tx, rx) = channel();
        let project = self.project.clone();
        let font = self.font.clone();
        let audio = self.audio_path.clone();
        let project_dir = self.project_dir.clone();
        let envelope = match &self.speech {
            SpeechSource::Envelope { env, sample_rate_hz } => {
                Some((env.clone(), *sample_rate_hz))
            }
            SpeechSource::None => None,
        };
        let progress_tx = tx.clone();
        let out_for_thread = out.clone();
        std::thread::Builder::new()
            .name("export".into())
            .spawn(move || {
                let result = export_video(
                    &project,
                    &font,
                    audio.as_deref(),
                    &out_for_thread,
                    envelope,
                    project_dir.as_deref(),
                    &mut |done, total| {
                        let _ = progress_tx.send(ExportEvent::Progress(done, total));
                    },
                );
                let _ = tx.send(ExportEvent::Done(result));
            })
            .expect("spawn export thread");
        self.export_progress = (0, 0);
        self.export = Some(ExportJob { rx, out });
    }

    /// True while an export is running (drives the toolbar state).
    fn exporting(&self) -> bool {
        self.export.is_some()
    }

    /// Drain the export channel: keep the newest progress report and
    /// surface completion as a status message. Called every frame.
    fn poll_export(&mut self) {
        let Some(job) = &self.export else { return };
        let mut done = None;
        while let Ok(ev) = job.rx.try_recv() {
            match ev {
                ExportEvent::Progress(d, t) => self.export_progress = (d, t),
                ExportEvent::Done(result) => done = Some(result),
            }
        }
        if let Some(result) = done {
            let out = self.export.take().map(|j| j.out);
            match result {
                Ok(stats) => {
                    self.set_status(format!(
                        "Exported {} ({} frames, {:.1}s) — done",
                        stats.output_path, stats.frames_written, stats.duration_secs
                    ));
                }
                Err(e) => {
                    self.set_status(format!(
                        "Export failed{}: {e}",
                        out.map(|p| format!(" to {}", p.display())).unwrap_or_default()
                    ));
                }
            }
        }
    }

    /// Native Save-MP4 dialog and export start.
    fn export_dialog(&mut self) {
        let default_name = format!("{}.mp4", self.project.meta.title);
        let picked = rfd::FileDialog::new()
            .add_filter("MP4 video (*.mp4)", &["mp4"])
            .set_file_name(&default_name)
            .save_file();
        match picked {
            Some(path) => {
                let out = path.display().to_string();
                self.start_export(path);
                self.set_status(format!("Exporting to {out}…"));
            }
            None => self.set_status("Export cancelled".into()),
        }
    }

    // ---------------- playback (P2) ----------------

    /// Toggle play/pause. Starting at (or after) the end restarts
    /// from 0 (loop-off behavior, per plan §5.2).
    fn toggle_play(&mut self, ctx: &egui::Context) {
        self.playing = !self.playing;
        self.last_ui_time = None; // avoid a dt jump across the toggle
        if self.playing {
            if self.playhead >= self.timeline.total_duration - 1e-6 {
                self.playhead = 0.0;
            }
            let worker = self.worker.get_or_insert_with(|| {
                PreviewWorker::start(
                    self.project.clone(),
                    self.timeline.clone(),
                    self.font.clone(),
                    self.speech.clone(),
                    self.svg_scenes.clone(),
                )
            });
            worker.request(self.playhead);
            ctx.request_repaint();
        }
    }

    /// Advance the playhead with wall-clock time while playing and ask
    /// the worker for the next frame. Pauses at the end (loop-off).
    fn advance_playback(&mut self, ctx: &egui::Context, now: f64) {
        let dt = match self.last_ui_time {
            Some(prev) => (now - prev).clamp(0.0, 0.25), // ignore stalls
            None => 0.0,
        };
        self.last_ui_time = Some(now);
        if !self.playing {
            return;
        }
        self.playhead += dt;
        if self.playhead >= self.timeline.total_duration {
            self.playhead = self.timeline.total_duration;
            self.playing = false; // stop at end
        } else if let Some(w) = &self.worker {
            w.request(self.playhead);
        }
        ctx.request_repaint(); // keep the clock running
    }

    /// Keyboard shortcuts: Ctrl+O open, Ctrl+S save, Ctrl+Shift+S save
    /// as, Ctrl+Z undo, Ctrl+Shift+Z / Ctrl+Y redo, Space play/pause,
    /// Home rewind, Left/Right step one frame. Space is skipped while
    /// a widget holds focus (it would double-trigger focused buttons).
    fn handle_keys(&mut self, ctx: &egui::Context) {
        let focus_held = ctx.memory(|m| m.focused().is_some());
        ctx.input(|i| {
            let ctrl = i.modifiers.ctrl;
            if ctrl && i.key_pressed(egui::Key::O) {
                self.open_dialog();
            }
            if ctrl && i.key_pressed(egui::Key::S) {
                if i.modifiers.shift {
                    self.save_as_dialog();
                } else {
                    self.save_current();
                }
            }
            if ctrl && i.key_pressed(egui::Key::Z) {
                if i.modifiers.shift {
                    self.redo();
                } else {
                    self.undo();
                }
            }
            if ctrl && i.key_pressed(egui::Key::Y) {
                self.redo();
            }
            if i.key_pressed(egui::Key::Space) && !focus_held {
                self.toggle_play(ctx);
            }
            if i.key_pressed(egui::Key::Home) {
                self.playhead = 0.0;
                self.playing = false;
            }
            let step = 1.0 / self.project.video.fps as f64;
            if i.key_pressed(egui::Key::ArrowRight) {
                self.playing = false;
                self.playhead = (self.playhead + step).min(self.timeline.total_duration);
            }
            if i.key_pressed(egui::Key::ArrowLeft) {
                self.playing = false;
                self.playhead = (self.playhead - step).max(0.0);
            }
        });
    }
}

/// CentralPanel with a custom fill color (the 0.38 CentralPanel has no
/// `.fill()`; the fill comes from its Frame).
fn central_panel_fill(
    ui: &mut Ui,
    fill: Color32,
    add: impl FnOnce(&mut Ui),
) {
    egui::CentralPanel::default()
        .frame(Frame::default().fill(fill))
        .show(ui, |ui| add(ui));
}

impl eframe::App for StudioApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        Self::apply_theme(&ctx);
        self.handle_keys(&ctx);
        self.advance_playback(&ctx, ui.input(|i| i.time));
        self.poll_export();
        self.poll_svg_changes(&ctx);
        self.update_title(&ctx);
        // Frame mode (Phase P2): the layer manager, frame top bar and
        // composed-frame stage replace the timeline panels.
        if self.frames.is_some() {
            self.frames_top_bar(ui);
            self.frames_layers_panel(ui);
            self.frame_stage(ui);
            return;
        }
        self.top_bar(ui);
        self.svg_error_panel(ui);
        self.library_panel(ui);
        self.inspector_panel(ui);
        self.timeline_panel(ui);
        self.stage(ui);
    }
}

// The tests module lives in its own file (src/ui/app_tests.rs) because
// the shell source grew past the size a single API push_files call can
// carry — see app_tests.rs.
#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
