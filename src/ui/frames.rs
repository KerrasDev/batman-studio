//! Frame-mode editor (Phase P2 part 2 of
//! docs/svg-layer-editor-upgrade-plan.md): the layer manager panel, the
//! frame-mode top bar and the composed-frame stage.
//!
//! One state object — [`FrameEditor`] — owns the frame-mode project, the
//! selection, the undo history (snapshot-based, same policy as the
//! timeline editor's `undo_stack`), the composition cache
//! ([`svgcompose::LayerTreeCache`]) and the thumbnail cache. The layer
//! panel, the stage and the top bar are three views over it (the
//! spec's final architectural principle).
//!
//! Layer operations (spec §4): create, delete, rename, duplicate,
//! drag-and-drop reorder, hide/show, lock/unlock, opacity, select,
//! copy/paste, import SVG, export SVG. Group/ungroup is deferred to the
//! layer-timeline phase (P5) — it needs a `parent` field on
//! `LayerEntry`, which is a model change of its own.
//!
//! Every committed op: snapshot undo (burst-coalesced by tag), model
//! mutation via `project::frames` ops, then an atomic save through
//! `frames_store` (layers stay standalone SVG files on disk — the
//! editable truth never moves into app state).

use crate::project::frames::{
    self, delete_frame, EditorMode, Frame, FrameList, LayerEntry,
};
use crate::project::frames_store;
use crate::project::model::Project;
use crate::svgcompose::thumbs::ThumbCache;
use crate::svgcompose::{sanitize, ComposedFrame, LayerTreeCache};
use egui::{Color32, RichText, Stroke, TextureHandle, Ui};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Undo depth cap (same policy as the timeline editor).
const UNDO_CAP: usize = 100;
/// Burst window for coalescing continuous edits (opacity drags).
const BURST_WINDOW: Duration = Duration::from_millis(500);

pub struct FrameEditor {
    /// Project directory (frames/ + assets/ + project.json live here).
    root: PathBuf,
    /// The frame-mode project (owned copy; `StudioApp.project` stays the
    /// timeline view and is unused while the frame editor is active).
    pub(crate) project: Project,
    /// Current frame index (frame navigation).
    pub(crate) frame_idx: usize,
    /// Selected layer index within the current frame (model order:
    /// 0 = bottom). `None` = nothing selected.
    pub(crate) selected: Option<usize>,
    /// Copy/paste clipboard (independent-copy on paste).
    clipboard: Option<LayerEntry>,
    /// Parsed-tree cache shared by composition and thumbnails.
    cache: LayerTreeCache,
    /// Thumbnail PNG cache.
    thumbs: ThumbCache,
    /// egui textures for row thumbnails, keyed by content hash.
    thumb_tex: HashMap<u64, TextureHandle>,
    /// Cached composition of the current frame at `composed_rev`.
    composed: Option<ComposedFrame>,
    composed_rev: u64,
    /// Bumped on every committed edit; the stage cache keys on it.
    pub(crate) revision: u64,
    /// True when the last save failed (relayed to the status bar).
    dirty: bool,
    /// Undo snapshots of the frame list (oldest last).
    undo_stack: Vec<FrameList>,
    /// Redo snapshots of the frame list (newest last).
    redo_stack: Vec<FrameList>,
    /// Burst coalescing: tag of the last edit + its time.
    last_edit: Option<(String, Instant)>,
    /// Inline rename state: layer index being renamed + buffer.
    pub(crate) renaming: Option<(usize, String)>,
    /// Buffer of the "new layer" name field.
    pub(crate) new_layer_name: String,
    /// Stage texture (composed frame at `composed_rev`).
    pub(crate) tex: Option<TextureHandle>,
}

impl FrameEditor {
    /// Open a frame-mode project from its directory. `project` must
    /// have `editor_mode == Frames` (the caller checks).
    pub fn new(root: PathBuf, project: Project) -> Self {
        let revision = 1;
        let mut ed = FrameEditor {
            root,
            project,
            frame_idx: 0,
            selected: None,
            clipboard: None,
            cache: LayerTreeCache::new(),
            thumbs: ThumbCache::new(),
            thumb_tex: HashMap::new(),
            composed: None,
            composed_rev: 0,
            revision,
            dirty: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_edit: None,
            renaming: None,
            new_layer_name: String::new(),
            tex: None,
        };
        ed.composed();
        ed
    }

    /// The directory the project lives in.
    #[allow(dead_code)] // P5: frame strip + title bar consume this
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn canvas(&self) -> (u32, u32) {
        (self.project.video.width, self.project.video.height)
    }

    /// Current frame (panics only if `frame_idx` is out of range, which
    /// every mutation clamps — see [`Self::clamp_indices`]).
    fn frame(&self) -> &Frame {
        &self.project.frames[self.frame_idx]
    }

    fn frame_idx(&self) -> usize {
        self.frame_idx
    }

    /// Clamp navigation/selection after structural mutations.
    fn clamp_indices(&mut self) {
        if self.project.frames.is_empty() {
            self.frame_idx = 0;
            self.selected = None;
            return;
        }
        self.frame_idx = self.frame_idx.min(self.project.frames.len() - 1);
        let n = self.project.frames[self.frame_idx].layers.len();
        if n == 0 {
            self.selected = None;
        } else if let Some(s) = self.selected {
            self.selected = Some(s.min(n - 1));
        }
    }

    // ---------------- undo / persistence ----------------

    /// Snapshot the frame list for undo. Bursts of the same tag inside
    /// [`BURST_WINDOW`] coalesce into one entry (opacity drags).
    fn push_undo(&mut self, tag: &str) {
        let now = Instant::now();
        let fresh = match &self.last_edit {
            Some((t, when)) => t != tag || now.duration_since(*when) > BURST_WINDOW,
            None => true,
        };
        if fresh {
            self.undo_stack.push(self.project.frames.clone());
            if self.undo_stack.len() > UNDO_CAP {
                self.undo_stack.remove(0);
            }
            self.redo_stack.clear();
        }
        self.last_edit = Some((tag.to_string(), now));
        self.revision += 1;
    }

    /// Persist after a committed op (atomic per file; failures surface
    /// as the dirty flag / status, never a panic).
    fn after_edit(&mut self) {
        self.dirty |= frames_store::save_frame_project(&self.root, &self.project).is_err();
    }

    /// Undo the last op. Returns true when state changed.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.project.frames.clone());
        self.project.frames = prev;
        self.revision += 1;
        self.clamp_indices();
        self.after_edit();
        true
    }

    /// Redo the last undone op. Returns true when state changed.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.project.frames.clone());
        self.project.frames = next;
        self.revision += 1;
        self.clamp_indices();
        self.after_edit();
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    // ---------------- composition ----------------

    /// Compose the current frame (cached by revision). The returned
    /// frame is the **last valid preview**: broken layers are dropped
    /// with diagnostics instead of failing the composition.
    pub fn composed(&mut self) -> &ComposedFrame {
        if self.composed_rev != self.revision || self.composed.is_none() {
            let canvas = self.canvas();
            // An empty frame list (every frame deleted) composites an
            // empty synthetic frame instead of panicking.
            let frame = self
                .project
                .frames
                .get(self.frame_idx)
                .cloned()
                .unwrap_or_else(|| Frame::new("empty"));
            let mut cache = std::mem::take(&mut self.cache);
            let composed = crate::svgcompose::compose_frame(&self.root, &frame, canvas, &mut cache);
            self.cache = cache;
            self.composed = Some(composed);
            self.composed_rev = self.revision;
        }
        self.composed.as_ref().expect("composed() just populated it")
    }

    // ---------------- layer ops (spec §4) ----------------

    /// Slug for a layer id derived from a display name.
    fn slug(name: &str) -> String {
        let s: String = name
            .trim()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let s = s.trim_matches('_').to_string();
        if s.is_empty() { "layer".to_string() } else { s }
    }

    /// First free layer id derived from `name` (`body`, `body_2`, …).
    fn unique_layer_id(&self, name: &str) -> String {
        let base = Self::slug(name);
        let mut candidate = base.clone();
        let mut n = 2;
        while self.frame().layers.iter().any(|l| l.id == candidate) {
            candidate = format!("{base}_{n}");
            n += 1;
        }
        candidate
    }

    /// Create a layer with a starter (empty) document on disk.
    pub fn add_layer(&mut self, name: &str) -> Result<(), String> {
        if name.trim().is_empty() {
            return Err("layer name is empty".into());
        }
        let id = self.unique_layer_id(name);
        let doc = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\">\n  <g/>\n</svg>\n",
            self.project.video.width, self.project.video.height
        );
        let rel = frames_store::write_layer(&self.root, &self.frame().id, &id, &doc, false)?;
        self.push_undo("add-layer");
        let entry = LayerEntry::file_layer(&id, name.trim(), &rel);
        let at = self.frame().layers.len();
        frames::insert_layer(&mut self.project.frames, self.frame_idx, at, entry)?;
        self.selected = Some(at);
        self.after_edit();
        Ok(())
    }

    /// Delete the selected layer (the document stays on disk as an
    /// orphan until frame save prunes — deletion is undoable).
    pub fn delete_layer(&mut self, idx: usize) -> Result<(), String> {
        self.push_undo("delete-layer");
        let removed = frames::delete_layer(&mut self.project.frames, self.frame_idx, idx)?;
        if self.selected == Some(idx) {
            self.selected = None;
        }
        self.after_edit();
        let _ = removed;
        Ok(())
    }

    /// Rename a layer (display name only — the id and its document stay
    /// stable so external editors/git history are preserved).
    pub fn rename_layer(&mut self, idx: usize, name: &str) -> Result<(), String> {
        if name.trim().is_empty() {
            return Err("layer name is empty".into());
        }
        self.push_undo("rename-layer");
        let mut entry = self.frame().layers[idx].clone();
        entry.name = name.trim().to_string();
        frames::set_layer(&mut self.project.frames, self.frame_idx, idx, entry)?;
        self.after_edit();
        Ok(())
    }

    /// Duplicate a layer as an **independent copy** (spec §7): the
    /// document is split into a new file, not a shared reference.
    pub fn duplicate_layer(&mut self, idx: usize) -> Result<(), String> {
        let new_id = {
            let src = &self.frame().layers[idx];
            let base = format!("{}_copy", src.id);
            let mut candidate = base.clone();
            let mut n = 2;
            while self.frame().layers.iter().any(|l| l.id == candidate) {
                candidate = format!("{base}_{n}");
                n += 1;
            }
            candidate
        };
        // Split the document first (no undo snapshot yet: on failure the
        // frame list is untouched).
        let content = {
            let rel = match &self.frame().layers[idx].source {
                frames::LayerSource::File { rel_path } => rel_path.clone(),
                frames::LayerSource::Asset { .. } => {
                    return Err("asset layers cannot be duplicated as files yet (Phase 6)".into())
                }
            };
            frames_store::read_layer(&self.root, &rel)?
        };
        frames_store::write_layer(&self.root, &self.frame().id, &new_id, &content, false)?;
        self.push_undo("duplicate-layer");
        let at = frames::duplicate_layer(&mut self.project.frames, self.frame_idx, idx, &new_id)?;
        // Point the copy at its own fresh document.
        let mut entry = self.frame().layers[at].clone();
        entry.source = frames::LayerSource::File {
            rel_path: format!(
                "{}/{}/{}/{}.svg",
                frames_store::FRAMES_DIR,
                self.frame().id,
                frames_store::LAYERS_DIR,
                new_id
            ),
        };
        frames::set_layer(&mut self.project.frames, self.frame_idx, at, entry)?;
        self.selected = Some(at);
        self.after_edit();
        Ok(())
    }

    /// Drag-and-drop reorder (z-order = Vec order).
    pub fn reorder_layer(&mut self, from: usize, to: usize) -> Result<(), String> {
        self.push_undo("reorder-layer");
        frames::reorder_layer(&mut self.project.frames, self.frame_idx, from, to)?;
        self.after_edit();
        Ok(())
    }

    /// Toggle visibility.
    pub fn toggle_visible(&mut self, idx: usize) {
        self.push_undo("visibility");
        let mut entry = self.frame().layers[idx].clone();
        entry.visible = !entry.visible;
        let _ = frames::set_layer(&mut self.project.frames, self.frame_idx, idx, entry);
        self.after_edit();
    }

    /// Toggle lock (locked layers are read-only in the editor and
    /// unselectable in the stage).
    pub fn toggle_locked(&mut self, idx: usize) {
        self.push_undo("lock");
        let mut entry = self.frame().layers[idx].clone();
        entry.locked = !entry.locked;
        let _ = frames::set_layer(&mut self.project.frames, self.frame_idx, idx, entry);
        self.after_edit();
    }

    /// Set opacity (burst-coalesced under the "opacity" undo tag).
    pub fn set_opacity(&mut self, idx: usize, opacity: f32) {
        self.push_undo("opacity");
        let mut entry = self.frame().layers[idx].clone();
        entry.opacity = frames::clamp_opacity(opacity);
        let _ = frames::set_layer(&mut self.project.frames, self.frame_idx, idx, entry);
        self.after_edit();
    }

    /// Select a layer (no undo entry — selection is view state).
    pub fn select(&mut self, idx: Option<usize>) {
        self.selected = idx;
    }

    /// Copy the selected layer to the internal clipboard.
    pub fn copy_layer(&mut self, idx: usize) {
        self.clipboard = Some(self.frame().layers[idx].clone());
    }

    /// Paste the clipboard as an independent copy above the selection.
    pub fn paste_layer(&mut self) -> Result<(), String> {
        let Some(src) = self.clipboard.clone() else {
            return Err("clipboard is empty".into());
        };
        let id = self.unique_layer_id(&src.name);
        let content = match &src.source {
            frames::LayerSource::File { rel_path } => {
                frames_store::read_layer(&self.root, rel_path)?
            }
            frames::LayerSource::Asset { .. } => {
                return Err("asset layers cannot be pasted as files yet (Phase 6)".into())
            }
        };
        frames_store::write_layer(&self.root, &self.frame().id, &id, &content, false)?;
        self.push_undo("paste-layer");
        let mut entry = src;
        entry.id = id.clone();
        entry.source = frames::LayerSource::File {
            rel_path: format!(
                "{}/{}/{}/{}.svg",
                frames_store::FRAMES_DIR,
                self.frame().id,
                frames_store::LAYERS_DIR,
                id
            ),
        };
        let at = self.selected.map(|s| s + 1).unwrap_or(self.frame().layers.len());
        frames::insert_layer(&mut self.project.frames, self.frame_idx, at, entry)?;
        self.selected = Some(at);
        self.after_edit();
        Ok(())
    }

    /// Import an external SVG file as a new layer. The document is
    /// sanitized first (scripts stripped, unsafe constructs rejected)
    /// and stored as an independent copy in the frame's layers/ dir.
    pub fn import_layer(&mut self, path: &Path) -> Result<(), String> {
        let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let clean = sanitize::sanitize(&raw).map_err(|u| u.to_string())?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("imported");
        let name = stem.to_string();
        let id = self.unique_layer_id(&name);
        let rel = frames_store::write_layer(&self.root, &self.frame().id, &id, &clean, false)?;
        self.push_undo("import-layer");
        let entry = LayerEntry::file_layer(&id, &name, &rel);
        let at = self.frame().layers.len();
        frames::insert_layer(&mut self.project.frames, self.frame_idx, at, entry)?;
        self.selected = Some(at);
        self.after_edit();
        Ok(())
    }

    /// Export one layer's SVG document to `dest` (the file on disk is
    /// the truth; the export is a byte copy).
    pub fn export_layer(&self, idx: usize, dest: &Path) -> Result<(), String> {
        let rel = match &self.frame().layers[idx].source {
            frames::LayerSource::File { rel_path } => rel_path.clone(),
            frames::LayerSource::Asset { .. } => {
                return Err("asset layers export in Phase 6".into())
            }
        };
        let content = frames_store::read_layer(&self.root, &rel)?;
        std::fs::write(dest, content).map_err(|e| e.to_string())
    }

    // ---------------- frame ops ----------------

    /// First free `frame_NNN` id.
    fn next_frame_id(&self) -> String {
        let mut max = 0u32;
        for f in &self.project.frames {
            if let Some(n) = f.id.strip_prefix("frame_").and_then(|s| s.parse::<u32>().ok()) {
                max = max.max(n);
            }
        }
        format!("frame_{:03}", max + 1)
    }

    /// New frame based on the current frame (spec §8): the store
    /// deep-copies the layer entries and splits the documents into the
    /// new frame dir — independent copies, per the reuse policy.
    pub fn add_frame(&mut self) -> Result<(), String> {
        let id = self.next_frame_id();
        self.push_undo("add-frame");
        let at = frames_store::duplicate_frame(&self.root, &mut self.project, self.frame_idx, &id)?;
        self.frame_idx = at;
        self.selected = None;
        self.after_edit();
        Ok(())
    }

    /// Delete the current frame (kept if it is the last one? No — the
    /// last frame may be deleted, leaving an empty frame list).
    pub fn delete_frame(&mut self) -> Result<(), String> {
        self.push_undo("delete-frame");
        let removed = delete_frame(&mut self.project.frames, self.frame_idx)?;
        self.clamp_indices();
        self.after_edit();
        let _ = removed;
        Ok(())
    }

    /// Navigate to a frame by index (clamped).
    pub fn goto_frame(&mut self, idx: usize) {
        self.frame_idx = idx.min(self.project.frames.len().saturating_sub(1));
        self.selected = None;
        self.revision += 1;
    }

    pub fn frame_count(&self) -> usize {
        self.project.frames.len()
    }

    /// Test/perf hook: total usvg parses performed by the cache.
    #[allow(dead_code)] // test hook (compose-caching assertions)
    pub fn cache_parse_count(&self) -> usize {
        self.cache.parse_count
    }
}

/// Construct the frame editor when the opened project is frame-mode.
pub(crate) fn for_project(project: &Project, dir: Option<&PathBuf>) -> Option<FrameEditor> {
    if project.editor_mode != EditorMode::Frames {
        return None;
    }
    let dir = dir?;
    Some(FrameEditor::new(dir.clone(), project.clone()))
}

// ================= thumbnails =================

impl FrameEditor {
    /// egui texture for a layer row thumbnail, cached by content hash.
    pub(crate) fn thumb_texture(&mut self, ctx: &egui::Context, idx: usize) -> Option<TextureHandle> {
        let rel = match &self.project.frames.get(self.frame_idx)?.layers.get(idx)?.source {
            frames::LayerSource::File { rel_path } => rel_path.clone(),
            frames::LayerSource::Asset { .. } => return None,
        };
        let raw = frames_store::read_layer(&self.root, &rel).ok()?;
        let clean = sanitize::sanitize(&raw).ok()?;
        let hash = crate::svgcompose::fnv1a(clean.as_bytes());
        if let Some(tex) = self.thumb_tex.get(&hash) {
            return Some(tex.clone());
        }
        let tree = self.cache.tree(&clean).ok()?;
        let png = self.thumbs.png(&clean, &tree, 48, 32)?;
        let img = image::load_from_memory(&png).ok()?.to_rgba8();
        let size = [img.width() as usize, img.height() as usize];
        let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
        let tex = ctx.load_texture(format!("frame_thumb_{hash}"), color, egui::TextureOptions::default());
        self.thumb_tex.insert(hash, tex.clone());
        Some(tex)
    }
}

// ================= panels (impl StudioApp) =================
use crate::ui::app::{StudioApp, COL_DEEP, COL_LINE, COL_TEXT};

impl StudioApp {
    /// Slim top bar for frame mode: title, frame navigation, undo/redo,
    /// save state and the transient status message.
    pub(crate) fn frames_top_bar(&mut self, ui: &mut Ui) {
        // Snapshot the cheap state first so the borrow ends before the
        // button callbacks re-borrow `self.frames`.
        let (frame_no, count, can_undo, can_redo, dirty) = {
            let ed = self.frames.as_mut().expect("frame mode");
            (ed.frame_idx() + 1, ed.frame_count(), ed.can_undo(), ed.can_redo(), ed.dirty)
        };
        egui::Panel::top("frames_top").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("FRAMES").strong().color(COL_TEXT));
                ui.separator();
                if ui.button("\u{25c0}").clicked() && frame_no > 1 {
                    self.frames.as_mut().unwrap().goto_frame(frame_no - 2);
                }
                ui.label(RichText::new(format!("{}/{}", frame_no, count)).color(COL_TEXT));
                if ui.button("\u{25b6}").clicked() && frame_no < count {
                    self.frames.as_mut().unwrap().goto_frame(frame_no);
                }
                if ui.button("+ frame").clicked() {
                    let r = self.frames.as_mut().unwrap().add_frame();
                    if let Err(e) = r { self.set_status(format!("add frame: {e}")); }
                }
                if ui.button("\u{1f5d1} frame").clicked() {
                    let r = self.frames.as_mut().unwrap().delete_frame();
                    if let Err(e) = r { self.set_status(format!("delete frame: {e}")); }
                }
                ui.separator();
                if ui.add_enabled(can_undo, egui::Button::new("undo")).clicked() {
                    self.frames.as_mut().unwrap().undo();
                }
                if ui.add_enabled(can_redo, egui::Button::new("redo")).clicked() {
                    self.frames.as_mut().unwrap().redo();
                }
                if dirty {
                    ui.label(RichText::new("unsaved").color(Color32::YELLOW).small());
                }
                if let Some((msg, when)) = self.status.clone() {
                    if when.elapsed() < Duration::from_secs(5) {
                        ui.separator();
                        ui.label(RichText::new(msg).weak());
                    }
                }
            });
        });
    }

    /// The layer manager (spec \u00a74) as the right side panel: every
    /// operation acts on the shared [`FrameEditor`] state.
    pub(crate) fn frames_layers_panel(&mut self, ui: &mut Ui) {
        // Layers of the current frame, cloned so the UI loop cannot
        // fight the editor borrow (ops replace the list wholesale).
        let layers: Vec<LayerEntry> = {
            let ed = self.frames.as_ref().expect("frame mode");
            ed.project.frames.get(ed.frame_idx()).map(|f| f.layers.clone()).unwrap_or_default()
        };
        let (sel, renaming, new_layer_name) = {
            let ed = self.frames.as_ref().expect("frame mode");
            (ed.selected, ed.renaming.clone(), ed.new_layer_name.clone())
        };
        let drag_id = egui::Id::unique("frame_layer_drag");
        let dragging = ui.ctx().data(|d| d.get_temp::<usize>(drag_id));

        let mut ops_log: Vec<String> = Vec::new();
        let mut rows: Vec<(usize, egui::Response)> = Vec::new();
        let mut new_name_after = new_layer_name.clone();
        let mut clear_name = false;

        egui::Panel::right("frames_layers")
            .resizable(true)
            .default_size(340.0)
            .show(ui, |ui| {
                ui.label(RichText::new("LAYER MANAGER").weak().small());
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    // Display order: topmost layer first (reverse of the
                    // model order, where 0 = bottom).
                    for m in (0..layers.len()).rev() {
                        let layer = &layers[m];
                        let selected = sel == Some(m);
                        let row = ui.horizontal(|ui| {
                            if let Some(tex) = {
                                let ed = self.frames.as_mut().unwrap();
                                ed.thumb_texture(ui.ctx(), m)
                            } {
                                ui.add(egui::Image::from_texture(&tex)).on_hover_text(layer.id.clone());
                            }
                            if ui.small_button(if layer.visible { "\u{25c9}" } else { "\u{25cb}" }).clicked() {
                                self.frames.as_mut().unwrap().toggle_visible(m);
                            }
                            if ui.small_button(if layer.locked { "L" } else { "u" }).clicked() {
                                self.frames.as_mut().unwrap().toggle_locked(m);
                            }
                            // Drag handle: starts a reorder drag.
                            let handle = ui.allocate_response(egui::vec2(12.0, 20.0), egui::Sense::drag());
                            if handle.drag_started() {
                                ui.ctx().data_mut(|d| d.insert_temp(drag_id, m));
                            }
                            let name_label = if layer.locked {
                                RichText::new(format!("\u{1f512} {}", layer.name))
                            } else {
                                RichText::new(&layer.name)
                            };
                            let name_resp = ui.selectable_label(selected, name_label.color(COL_TEXT));
                            if name_resp.clicked() && !layer.locked {
                                self.frames.as_mut().unwrap().select(Some(m));
                            }
                            if name_resp.double_clicked() && !layer.locked {
                                self.frames.as_mut().unwrap().renaming = Some((m, layer.name.clone()));
                            }
                            if ui.small_button("dup").clicked() {
                                if let Err(e) = self.frames.as_mut().unwrap().duplicate_layer(m) {
                                    ops_log.push(format!("duplicate: {e}"));
                                }
                            }
                            if ui.small_button("\u{2715}").clicked() {
                                if let Err(e) = self.frames.as_mut().unwrap().delete_layer(m) {
                                    ops_log.push(format!("delete: {e}"));
                                }
                            }
                        });
                        rows.push((m, row.response));

                        // Inline rename for the row being renamed.
                        if let Some((rn_idx, rn_buf)) = renaming.clone() {
                            if rn_idx == m {
                                let mut buf = rn_buf;
                                ui.horizontal(|ui| {
                                    let r = ui.add(egui::TextEdit::singleline(&mut buf).desired_width(180.0));
                                    let commit = (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                        || ui.small_button("ok").clicked();
                                    if commit {
                                        if let Err(e) = self.frames.as_mut().unwrap().rename_layer(m, &buf) {
                                            ops_log.push(format!("rename: {e}"));
                                        }
                                        self.frames.as_mut().unwrap().renaming = None;
                                    }
                                });
                            }
                        }

                        // Opacity + copy/paste for the selected layer.
                        if selected {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("opacity").weak().small());
                                let mut pct = (layers[m].opacity * 100.0).round() as i32;
                                let before = pct;
                                ui.add(egui::DragValue::new(&mut pct).range(0..=100).suffix("%"));
                                if pct != before {
                                    self.frames.as_mut().unwrap().set_opacity(m, pct as f32 / 100.0);
                                }
                                if ui.small_button("copy").clicked() {
                                    self.frames.as_mut().unwrap().copy_layer(m);
                                }
                                if ui.small_button("paste").clicked() {
                                    if let Err(e) = self.frames.as_mut().unwrap().paste_layer() {
                                        ops_log.push(format!("paste: {e}"));
                                    }
                                }
                            });
                        }
                    }
                });

                ui.separator();
                ui.horizontal(|ui| {
                    let mut name = new_layer_name.clone();
                    ui.add(egui::TextEdit::singleline(&mut name).hint_text("new layer name\u{2026}").desired_width(150.0));
                    new_name_after = name.clone();
                    if ui.button("\u{ff0b} layer").clicked() {
                        match self.frames.as_mut().unwrap().add_layer(name.trim()) {
                            Ok(()) => clear_name = true,
                            Err(e) => ops_log.push(format!("add: {e}")),
                        }
                    }
                    if ui.button("\u{2191} import").clicked() {
                        if let Some(path) = rfd::FileDialog::new().add_filter("SVG", &["svg"]).pick_file() {
                            match self.frames.as_mut().unwrap().import_layer(&path) {
                                Ok(()) => self.set_status("layer imported".into()),
                                Err(e) => self.set_status(format!("import: {e}")),
                            }
                        }
                    }
                });

                // Drag-and-drop reorder: on release, the row under the
                // pointer is the destination (model indexes).
                if dragging.is_some() && ui.input(|i| i.pointer.any_released()) {
                    let target = rows.iter().find(|(_, r)| r.hovered()).map(|(m, _)| *m);
                    if let (Some(src), Some(tgt)) = (dragging, target) {
                        if src != tgt {
                            if let Err(e) = self.frames.as_mut().unwrap().reorder_layer(src, tgt) {
                                ops_log.push(format!("reorder: {e}"));
                            }
                        }
                    }
                    ui.ctx().data_mut(|d| d.remove::<usize>(drag_id));
                }

                // Export + rename for the selection.
                if let Some(sel) = sel {
                    ui.horizontal(|ui| {
                        if ui.small_button("export svg").clicked() {
                            let dest = rfd::FileDialog::new()
                                .set_file_name(format!("{}.svg", layers[sel].id))
                                .save_file();
                            if let Some(dest) = dest {
                                let r = self.frames.as_ref().unwrap().export_layer(sel, &dest);
                                match r {
                                    Ok(()) => self.set_status(format!("exported {}", dest.display())),
                                    Err(e) => self.set_status(format!("export: {e}")),
                                }
                            }
                        }
                        if ui.small_button("rename").clicked() {
                            self.frames.as_mut().unwrap().renaming = Some((sel, layers[sel].name.clone()));
                        }
                    });
                }

                // Diagnostics of the last composition (file:line when
                // the parser provides one).
                let diagnostics = self.frames.as_mut().expect("frame mode").composed().diagnostics.clone();
                if !diagnostics.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("DIAGNOSTICS").weak().small());
                    for d in diagnostics {
                        ui.label(RichText::new(format!("{d}")).color(Color32::from_rgb(0xe0, 0x6c, 0x75)).small());
                    }
                }
            });

        // Apply buffered panel state changes.
        let ed = self.frames.as_mut().expect("frame mode");
        ed.new_layer_name = new_name_after;
        if clear_name {
            ed.new_layer_name.clear();
        }
        // Flush queued op messages into the status bar (latest wins).
        if let Some(msg) = ops_log.pop() {
            self.set_status(msg);
        }
    }

    /// The SVG stage in frame mode: aspect-fit the composed frame
    /// texture (rebuilt when the editor revision changes).
    pub(crate) fn frame_stage(&mut self, ui: &mut Ui) {
        let (vw, vh) = {
            let ed = self.frames.as_ref().expect("frame mode");
            (ed.project.video.width as f32, ed.project.video.height as f32)
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::default().fill(COL_DEEP))
            .show(ui, |ui| {
                let avail = ui.available_size();
                let (w, h) = if avail.x / avail.y > vw / vh {
                    (avail.y * vw / vh, avail.y)
                } else {
                    (avail.x, avail.x * vh / vw)
                };
                let (rect, _) = ui.allocate_exact_size(egui::vec2(w.max(10.0), h.max(10.0)), egui::Sense::hover());
                let ctx = ui.ctx().clone();
                let ed = self.frames.as_mut().expect("frame mode");
                if ed.tex.is_none() || ed.composed_rev != ed.revision {
                    let composed = ed.composed();
                    let mut rgba = Vec::with_capacity(
                        (composed.pixmap.width() * composed.pixmap.height() * 4) as usize,
                    );
                    for p in composed.pixmap.pixels() {
                        let d = p.demultiply();
                        rgba.extend_from_slice(&[d.red(), d.green(), d.blue(), d.alpha()]);
                    }
                    let img = egui::ColorImage::from_rgba_unmultiplied(
                        [composed.pixmap.width() as usize, composed.pixmap.height() as usize],
                        &rgba,
                    );
                    ed.tex = Some(ctx.load_texture("frame_stage", img, egui::TextureOptions::default()));
                    ed.composed_rev = ed.revision;
                }
                if let Some(tex) = ed.tex.as_ref() {
                    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    ui.painter().image(tex.id(), rect, uv, Color32::WHITE);
                }
                ui.painter().rect_stroke(rect, 2.0, Stroke::new(1.0, COL_LINE), egui::StrokeKind::Inside);
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::frames_store::open_frame_project;

    fn editor(tag: &str) -> (std::path::PathBuf, FrameEditor) {
        let dir = std::env::temp_dir().join(format!("batman-p2gui-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let project = frames_store::create_frame_project(&dir, "test").unwrap();
        (dir.clone(), FrameEditor::new(dir, project))
    }

    /// Create/select/delete/rename/duplicate mutate the model, persist
    /// to disk, and survive a reopen.
    #[test]
    fn layer_ops_persist_across_reopen() {
        let (dir, mut ed) = editor("ops");
        ed.add_layer("Body").unwrap();
        assert_eq!(ed.frame().layers.len(), 2, "background starter + Body");
        assert_eq!(ed.selected, Some(1));

        // Rename (display name only).
        ed.rename_layer(1, "Torso").unwrap();
        assert_eq!(ed.frame().layers[1].name, "Torso");

        // Duplicate: independent document, not a shared reference.
        ed.duplicate_layer(1).unwrap();
        let (a, b) = {
            let layers = &ed.frame().layers;
            (
                match &layers[1].source { frames::LayerSource::File { rel_path } => rel_path.clone(), _ => panic!() },
                match &layers[2].source { frames::LayerSource::File { rel_path } => rel_path.clone(), _ => panic!() },
            )
        };
        assert_ne!(a, b, "the copy must own its own document");
        assert!(ed.root.join(&b).exists(), "copy document written to disk");

        // Delete the original; the copy survives (named "Torso copy").
        ed.delete_layer(1).unwrap();
        assert_eq!(ed.frame().layers.len(), 2);
        assert_eq!(ed.frame().layers[1].name, "Torso copy");

        // Everything persisted: reopen from disk sees the same state.
        let reopened = open_frame_project(&ed.root).unwrap().project;
        let layers = &reopened.frames[0].layers;
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[1].name, "Torso copy");
        assert!(matches!(&layers[1].source, frames::LayerSource::File { rel_path } if rel_path == &b));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Undo/redo round-trips every structural op; the redo stack clears
    /// on a new edit (same policy as the timeline editor).
    #[test]
    fn undo_redo_roundtrips_structural_ops() {
        let (_dir, mut ed) = editor("undo");
        ed.add_layer("Eyes").unwrap();
        let after_add = ed.frame().layers.len();
        ed.toggle_visible(0);
        assert!(!ed.frame().layers[0].visible);
        ed.set_opacity(0, 0.4);
        assert!((ed.frame().layers[0].opacity - 0.4).abs() < 1e-6);

        assert!(ed.undo());
        assert!((ed.frame().layers[0].opacity - 1.0).abs() < 1e-6, "opacity undo");
        assert!(ed.undo());
        assert!(ed.frame().layers[0].visible, "visibility undo");
        assert!(ed.undo());
        assert_eq!(ed.frame().layers.len(), after_add - 1, "add-layer undo");
        assert!(!ed.can_undo());

        assert!(ed.redo());
        assert_eq!(ed.frame().layers.len(), after_add, "add-layer redo");
        // A fresh edit invalidates the redo stack.
        ed.add_layer("Mouth").unwrap();
        assert!(!ed.can_redo());
    }

    /// Import sanitizes: a script-bearing document is stripped, an
    /// event-handler document is rejected with the diagnostic.
    #[test]
    fn import_layer_sanitizes_and_persists() {
        let (dir, mut ed) = editor("import");
        let src_dir = std::env::temp_dir().join(format!("batman-p2gui-src-{}", std::process::id()));
        std::fs::create_dir_all(&src_dir).unwrap();
        let doc = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 720 1280\">\n  <rect width=\"10\" height=\"10\"/>\n  <script>alert(1)</script>\n</svg>\n"
        );
        let src = src_dir.join("deco.svg");
        std::fs::write(&src, &doc).unwrap();
        ed.import_layer(&src).unwrap();
        let rel = match &ed.frame().layers[1].source {
            frames::LayerSource::File { rel_path } => rel_path.clone(),
            _ => panic!(),
        };
        let stored = frames_store::read_layer(&dir, &rel).unwrap();
        assert!(!stored.contains("script"), "scripts must not reach disk");

        let bad = src_dir.join("evil.svg");
        std::fs::write(&bad, "<svg xmlns=\"x\" viewBox=\"0 0 1 1\"><rect onclick=\"x\"/></svg>").unwrap();
        let err = ed.import_layer(&bad).unwrap_err();
        assert!(err.contains("onclick"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&src_dir).ok();
    }

    /// New frame = independent copy of the current frame's documents
    /// (spec §8); frame navigation clamps; delete keeps the list sane.
    #[test]
    fn frames_independent_copy_and_navigation() {
        let (dir, mut ed) = editor("frames");
        ed.add_layer("Body").unwrap();
        ed.add_frame().unwrap();
        assert_eq!(ed.frame_count(), 2);
        assert_eq!(ed.frame_idx(), 1);
        // Same layer count, different documents.
        let bg_new = match &ed.frame().layers[0].source {
            frames::LayerSource::File { rel_path } => rel_path.clone(),
            _ => panic!(),
        };
        assert!(bg_new.contains("frame_002"), "copy lives in the new frame dir: {bg_new}");

        ed.goto_frame(99);
        assert_eq!(ed.frame_idx(), 1, "navigation clamps");
        ed.delete_frame().unwrap();
        assert_eq!(ed.frame_count(), 1);
        assert_eq!(ed.frame_idx(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The composed preview is cached by revision: repeated queries do
    /// not recompose; edits do; diagnostics surface broken layers.
    #[test]
    fn composed_preview_caches_and_reports_diagnostics() {
        let (dir, mut ed) = editor("compose");
        ed.add_layer("Bad").unwrap();
        // Corrupt the new layer's document directly on disk.
        let rel = match &ed.frame().layers[1].source {
            frames::LayerSource::File { rel_path } => rel_path.clone(),
            _ => panic!(),
        };
        std::fs::write(ed.root.join(&rel), "<<< not svg").unwrap();
        ed.goto_frame(0); // bump revision without touching the model

        let first = ed.composed();
        assert_eq!(first.diagnostics.len(), 1, "{:?}", first.diagnostics);
        assert_eq!(first.diagnostics[0].layer_id, "Bad");
        let parses = ed.cache_parse_count();
        let again = ed.composed();
        assert_eq!(again.diagnostics.len(), 1);
        assert_eq!(ed.cache_parse_count(), parses, "cached between revisions");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Copy/paste creates an independent document above the selection.
    #[test]
    fn copy_paste_is_an_independent_copy() {
        let (dir, mut ed) = editor("paste");
        ed.add_layer("Arm").unwrap();
        ed.copy_layer(1);
        ed.paste_layer().unwrap();
        assert_eq!(ed.frame().layers.len(), 3);
        let (orig_rel, pasted_rel) = (
            match &ed.frame().layers[1].source { frames::LayerSource::File { rel_path } => rel_path.clone(), _ => panic!() },
            match &ed.frame().layers[2].source { frames::LayerSource::File { rel_path } => rel_path.clone(), _ => panic!() },
        );
        assert_ne!(orig_rel, pasted_rel, "paste splits the document");
        assert!(ed.root.join(&pasted_rel).exists());
        assert_eq!(ed.frame().layers[2].name, "Arm");
        std::fs::remove_dir_all(&dir).ok();
    }
}
