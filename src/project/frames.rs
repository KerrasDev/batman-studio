//! Frame-mode data model (Phase P1 of docs/LAYER_EDITOR_UPGRADE_PLAN.md).
//!
//! Implements the architecture spec's core hierarchy:
//!
//! > Animation Project → Frames → SVG Layers → SVG Source Code
//!
//! A frame owns an ordered list of layer entries; **the Vec order IS the
//! z-order** (index 0 = bottom). A layer's geometry lives in a standalone,
//! externally-editable SVG document (never flattened into a private
//! format); everything else (visibility, lock, opacity, blend, source
//! reference) is metadata on [`LayerEntry`].
//!
//! The model is added *alongside* the existing time-based model
//! (`editorMode: "timeline" | "frames"`) — old project files round-trip
//! byte-identically because every new `Project` field defaults and is
//! skipped when empty (the same additive policy that made `svgScene`
//! safe in Phase S3).
//!
//! Reuse strategies (spec §7) are enforced by [`LayerSource`], not by
//! convention: a `File` layer is an independent copy, an `Asset` layer
//! is linked, and an `Asset` layer with [`TemplateOverrides`] is an
//! instance-with-overrides (overrides feed `svgscene::template::apply`).

use serde::{Deserialize, Serialize};

/// Which editing model a project uses. Defaults to `timeline` so every
/// pre-existing project file parses and re-serializes unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EditorMode {
    /// Existing scene/time-based model (107 s contract) — the default.
    #[default]
    Timeline,
    /// Frame-by-frame layer editor (this module).
    Frames,
}

impl EditorMode {
    /// Serde skip predicate: timeline projects omit the key on disk so
    /// pre-P1 files round-trip byte-compatibly. Takes the mode by ref so
    /// it can be used directly as `skip_serializing_if`.
    pub fn is_timeline(mode: &EditorMode) -> bool {
        *mode == EditorMode::Timeline
    }
}

/// Compositing blend modes offered for a layer. Restricted to the set
/// resvg/tiny-skia rasterize natively; unsupported modes are rejected at
/// the serde boundary (unknown string ⇒ deserialize error, not silence).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlendMode {
    #[default]
    #[serde(rename = "normal")]
    Normal,
    #[serde(rename = "multiply")]
    Multiply,
    #[serde(rename = "screen")]
    Screen,
}

impl BlendMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "normal" => Ok(BlendMode::Normal),
            "multiply" => Ok(BlendMode::Multiply),
            "screen" => Ok(BlendMode::Screen),
            other => Err(format!(
                "unknown blend mode \"{other}\" (expected normal|multiply|screen)"
            )),
        }
    }
}

/// `{{var}}` values applied to an asset's source before parse. Only
/// meaningful together with [`LayerSource::Asset`] — the asset file
/// itself is never modified.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TemplateOverrides {
    /// Ordered (name, value) pairs, e.g. `[("card", "لست وحدك")]`.
    #[serde(default)]
    pub vars: Vec<(String, String)>,
}

impl TemplateOverrides {
    pub fn is_empty(&self) -> bool {
        self.vars.is_empty()
    }
}

/// Where a layer's SVG document comes from (spec §7 reuse strategies).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum LayerSource {
    /// Full SVG text stored in the frame's `layers/` dir — the normal
    /// case and the result of an *independent copy* from an asset.
    File {
        /// Path relative to the project root,
        /// e.g. `frames/frame_001/layers/body.svg`.
        rel_path: String,
    },
    /// Shared asset referenced from the project's `assets/` store —
    /// linked; asset updates propagate to every entry pointing here.
    Asset {
        /// Path relative to the project root, e.g. `assets/characters/bat.svg`.
        rel_path: String,
        /// Instance-with-overrides: substituted per-entry, asset untouched.
        #[serde(default, skip_serializing_if = "TemplateOverrides::is_empty")]
        overrides: TemplateOverrides,
    },
}

/// One layer of one frame: metadata + a reference to a standalone SVG
/// document. The document holds the geometry; this struct holds the state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerEntry {
    /// Unique per frame, e.g. `layer_body_02`; also the layer file stem.
    pub id: String,
    /// Display name, e.g. `Body`.
    #[serde(default)]
    pub name: String,
    pub source: LayerSource,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub locked: bool,
    /// 0.0–1.0; clamped on every mutation.
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default)]
    pub blend: BlendMode,
}

fn default_true() -> bool {
    true
}
fn default_opacity() -> f32 {
    1.0
}
fn default_duration() -> u32 {
    1
}

impl LayerEntry {
    /// A File-backed entry with defaults; the SVG document is written by
    /// the store (Phase 1 keeps model and files strictly separated).
    pub fn file_layer(id: &str, name: &str, rel_path: &str) -> Self {
        LayerEntry {
            id: id.to_string(),
            name: name.to_string(),
            source: LayerSource::File { rel_path: rel_path.to_string() },
            visible: true,
            locked: false,
            opacity: 1.0,
            blend: BlendMode::Normal,
        }
    }

    pub fn with_opacity(mut self, opacity: f32) -> Self {
        self.opacity = clamp_opacity(opacity);
        self
    }

    pub fn with_blend(mut self, blend: BlendMode) -> Self {
        self.blend = blend;
        self
    }
}

pub fn clamp_opacity(o: f32) -> f32 {
    o.clamp(0.0, 1.0)
}

/// One frame: ordered layers (Vec order == z-order) and a hold duration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    /// Stable id, e.g. `frame_001`; doubles as the on-disk directory name.
    pub id: String,
    /// Playback frames this frame is held for (≥ 1; supports holds).
    #[serde(default = "default_duration")]
    pub duration: u32,
    /// Z-ordered layer list, index 0 = bottom.
    #[serde(default)]
    pub layers: Vec<LayerEntry>,
}

impl Frame {
    pub fn new(id: &str) -> Self {
        Frame { id: id.to_string(), duration: default_duration(), layers: Vec::new() }
    }

    /// Number of playback frames contributed to a play-through.
    #[allow(dead_code)] // Phase 7: playback/holds evaluation
    pub fn play_frames(&self) -> u32 {
        self.duration.max(1)
    }
}

// ---------------- id / path hygiene ----------------

/// Ids become file and directory names, so they are restricted to
/// `[A-Za-z0-9_-]+` (no dots, slashes or whitespace — no path escapes).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

// ---------------- frame-list operations ----------------
//
// Free functions over `Vec<Frame>` so the GUI, the CLI and the undo
// system drive one implementation (the spec's "one state, many views"
// rule). Every op validates invariants: unique frame ids, unique layer
// ids within a frame, bounded indices, clamped opacity.

pub type FrameList = Vec<Frame>;

fn frame_at(frames: &[Frame], index: usize) -> Result<&Frame, String> {
    frames
        .get(index)
        .ok_or_else(|| format!("frame index {index} out of range ({} frames)", frames.len()))
}

fn frame_at_mut(frames: &mut [Frame], index: usize) -> Result<&mut Frame, String> {
    let len = frames.len();
    frames
        .get_mut(index)
        .ok_or_else(|| format!("frame index {index} out of range ({len} frames)"))
}

/// Insert a fully-formed layer entry at `index` (clamped to the end).
/// Rejects duplicate layer ids within the frame.
pub fn insert_layer(
    frames: &mut FrameList,
    frame_index: usize,
    index: usize,
    entry: LayerEntry,
) -> Result<(), String> {
    if !valid_id(&entry.id) {
        return Err(format!("invalid layer id \"{}\" (use [A-Za-z0-9_-], ≤ 64 chars)", entry.id));
    }
    let frame = frame_at_mut(frames, frame_index)?;
    if frame.layers.iter().any(|l| l.id == entry.id) {
        return Err(format!("layer id \"{}\" already exists in frame {}", entry.id, frame.id));
    }
    let index = index.min(frame.layers.len());
    frame.layers.insert(index, entry);
    Ok(())
}

/// Remove a layer, returning it (for undo).
#[allow(dead_code)] // Phase 5: consumed by the layers panel / timeline UI
pub fn delete_layer(
    frames: &mut FrameList,
    frame_index: usize,
    layer_index: usize,
) -> Result<LayerEntry, String> {
    let frame = frame_at_mut(frames, frame_index)?;
    if layer_index >= frame.layers.len() {
        return Err(format!(
            "layer index {layer_index} out of range ({} layers in {})",
            frame.layers.len(),
            frame.id
        ));
    }
    Ok(frame.layers.remove(layer_index))
}

/// Duplicate a layer in place, inserting the copy directly above the
/// original. The copy shares the source reference (a File copy of the
/// entry points at the same document until the store splits it).
#[allow(dead_code)] // Phase 5: layers panel duplicate action
pub fn duplicate_layer(
    frames: &mut FrameList,
    frame_index: usize,
    layer_index: usize,
    new_id: &str,
) -> Result<usize, String> {
    if !valid_id(new_id) {
        return Err(format!("invalid layer id \"{new_id}\""));
    }
    let frame = frame_at_mut(frames, frame_index)?;
    let mut copy = frame
        .layers
        .get(layer_index)
        .ok_or_else(|| format!("layer index {layer_index} out of range"))?
        .clone();
    copy.id = new_id.to_string();
    copy.name = format!("{} copy", copy.name);
    let at = layer_index + 1;
    frame.layers.insert(at, copy);
    Ok(at)
}

/// Reorder a layer within its frame (z-order = Vec order).
#[allow(dead_code)] // Phase 5: drag-and-drop reorder
pub fn reorder_layer(
    frames: &mut FrameList,
    frame_index: usize,
    from: usize,
    to: usize,
) -> Result<(), String> {
    let frame = frame_at_mut(frames, frame_index)?;
    if from >= frame.layers.len() || to >= frame.layers.len() {
        return Err(format!(
            "reorder {from}→{to} out of range ({} layers)",
            frame.layers.len()
        ));
    }
    let entry = frame.layers.remove(from);
    frame.layers.insert(to, entry);
    Ok(())
}

/// Update a layer's state (visibility/lock/opacity/blend/name/source),
/// replacing the entry wholesale so undo is a single snapshot swap.
pub fn set_layer(
    frames: &mut FrameList,
    frame_index: usize,
    layer_index: usize,
    entry: LayerEntry,
) -> Result<LayerEntry, String> {
    let frame = frame_at_mut(frames, frame_index)?;
    if layer_index >= frame.layers.len() {
        return Err(format!("layer index {layer_index} out of range"));
    }
    let old = frame.layers[layer_index].clone();
    // The id is the file identity — renaming is a separate store op.
    let id = old.id.clone();
    let mut entry = entry;
    entry.id = id;
    entry.opacity = clamp_opacity(entry.opacity);
    frame.layers[layer_index] = entry;
    Ok(old)
}

/// Insert a new (empty) frame at `index`, shifting the rest right.
#[allow(dead_code)] // Phase 5: frame timeline insert action
pub fn insert_frame(frames: &mut FrameList, index: usize, frame: Frame) -> Result<(), String> {
    if !valid_id(&frame.id) {
        return Err(format!("invalid frame id \"{}\"", frame.id));
    }
    if frames.iter().any(|f| f.id == frame.id) {
        return Err(format!("frame id \"{}\" already exists", frame.id));
    }
    let index = index.min(frames.len());
    frames.insert(index, frame);
    Ok(())
}

/// Delete a frame, returning it (for undo).
#[allow(dead_code)] // Phase 5: frame timeline delete action
pub fn delete_frame(frames: &mut FrameList, index: usize) -> Result<Frame, String> {
    if index >= frames.len() {
        return Err(format!("frame index {index} out of range"));
    }
    Ok(frames.remove(index))
}

/// "New frame from previous" (spec §8): deep-copies the previous
/// frame's **layer entries** — never the SVG file contents. The store
/// copies files on save/duplicate, which is what makes each copy an
/// independent, separately-editable set of documents.
#[allow(dead_code)] // Phase 5: "new frame from previous" timeline action
pub fn frame_from_previous(
    frames: &mut FrameList,
    prev_index: usize,
    new_id: &str,
) -> Result<usize, String> {
    let previous = frame_at(frames, prev_index)?.clone();
    let mut frame = Frame::new(new_id);
    frame.duration = previous.duration;
    frame.layers = previous.layers.clone(); // deep copy of the metadata
    insert_frame(frames, prev_index + 1, frame)?;
    Ok(prev_index + 1)
}

/// Reorder a frame (also reorders its on-disk directory via the store).
#[allow(dead_code)] // Phase 5: frame strip drag-and-drop
pub fn reorder_frame(frames: &mut FrameList, from: usize, to: usize) -> Result<(), String> {
    if from >= frames.len() || to >= frames.len() {
        return Err(format!("frame reorder {from}→{to} out of range ({} frames)", frames.len()));
    }
    let frame = frames.remove(from);
    frames.insert(to, frame);
    Ok(())
}

// ---------------- undo operations (one document history) ----------------

/// A reversible edit on the frame list. `apply` returns the inverse op,
/// so a GUI/CLI undo stack is just `Vec<FrameOp>` of returned inverses —
/// covering model edits and (in later phases) code edits alike.
#[allow(dead_code)] // Phase 5: the GUI undo stack's op type; driven by tests + store for now
#[derive(Debug, Clone, PartialEq)]
pub enum FrameOp {
    InsertLayer { frame_index: usize, layer_index: usize, entry: LayerEntry },
    DeleteLayer { frame_index: usize, layer_index: usize, entry: LayerEntry },
    MoveLayer { frame_index: usize, from: usize, to: usize },
    SetLayer { frame_index: usize, layer_index: usize, old: LayerEntry, new: LayerEntry },
    InsertFrame { index: usize, frame: Frame },
    DeleteFrame { index: usize, frame: Frame },
    #[allow(dead_code)] // Phase 5: frame strip drag-and-drop
    MoveFrame { from: usize, to: usize },
}

impl FrameOp {
    /// Apply the op, returning its inverse (which applies to the new state).
    #[allow(dead_code)] // Phase 5: consumed by the GUI undo stack
    pub fn apply(self, frames: &mut FrameList) -> Result<FrameOp, String> {
        match self {
            FrameOp::InsertLayer { frame_index, layer_index, entry } => {
                insert_layer(frames, frame_index, layer_index, entry.clone())?;
                Ok(FrameOp::DeleteLayer { frame_index, layer_index, entry })
            }
            FrameOp::DeleteLayer { frame_index, layer_index, entry } => {
                let removed = delete_layer(frames, frame_index, layer_index)?;
                if removed != entry {
                    return Err("undo state drift: deleted layer differs from recorded entry".into());
                }
                Ok(FrameOp::InsertLayer { frame_index, layer_index, entry })
            }
            FrameOp::MoveLayer { frame_index, from, to } => {
                reorder_layer(frames, frame_index, from, to)?;
                Ok(FrameOp::MoveLayer { frame_index, from: to, to: from })
            }
            FrameOp::SetLayer { frame_index, layer_index, old, new } => {
                let replaced = set_layer(frames, frame_index, layer_index, new.clone())?;
                if replaced != old {
                    return Err("undo state drift: replaced layer differs from recorded old".into());
                }
                Ok(FrameOp::SetLayer { frame_index, layer_index, old: new, new: replaced })
            }
            FrameOp::InsertFrame { index, frame } => {
                insert_frame(frames, index, frame.clone())?;
                Ok(FrameOp::DeleteFrame { index, frame })
            }
            FrameOp::DeleteFrame { index, frame } => {
                let removed = delete_frame(frames, index)?;
                if removed != frame {
                    return Err("undo state drift: deleted frame differs from recorded frame".into());
                }
                Ok(FrameOp::InsertFrame { index, frame })
            }
            FrameOp::MoveFrame { from, to } => {
                reorder_frame(frames, from, to)?;
                Ok(FrameOp::MoveFrame { from: to, to: from })
            }
        }
    }
}

// ---------------- tests ----------------

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(id: &str) -> LayerEntry {
        LayerEntry::file_layer(id, id, &format!("frames/frame_001/layers/{id}.svg"))
    }

    fn one_frame() -> FrameList {
        vec![Frame::new("frame_001")]
    }

    #[test]
    fn editor_mode_defaults_to_timeline() {
        // Old files carry no editorMode; they must parse as timeline.
        let json = r#"{"schema_version":1,"meta":{"title":"t"},
            "video":{"width":720,"height":1280,"fps":30},
            "background":{"mode":"procedural","darkness":0.35,"rain":true,"desk":false},
            "scenes":[]}"#;
        let p: crate::project::model::Project = serde_json::from_str(json).unwrap();
        assert_eq!(p.editor_mode, EditorMode::Timeline);
    }

    #[test]
    fn layer_entry_camel_case_roundtrip() {
        let entry = layer("layer_body_01")
            .with_opacity(0.7)
            .with_blend(BlendMode::Multiply);
        let json = serde_json::to_string(&entry).unwrap();
        assert!(json.contains("\"relPath\":\"frames/frame_001/layers/layer_body_01.svg\""), "{json}");
        assert!(json.contains("\"opacity\":0.7"), "{json}");
        assert!(json.contains("\"blend\":\"multiply\""), "{json}");
        let back: LayerEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back, entry);
    }

    #[test]
    fn asset_source_roundtrip_with_overrides() {
        let entry = LayerEntry {
            id: "layer_bat".into(),
            name: "Bat".into(),
            source: LayerSource::Asset {
                rel_path: "assets/characters/bat.svg".into(),
                overrides: TemplateOverrides {
                    vars: vec![("card".to_string(), "لست وحدك".to_string())],
                },
            },
            visible: true,
            locked: false,
            opacity: 1.0,
            blend: BlendMode::Normal,
        };
        let json = serde_json::to_string(&entry).unwrap();
        assert!(json.contains("\"kind\":\"asset\""), "{json}");
        assert!(json.contains("\"relPath\":\"assets/characters/bat.svg\""), "{json}");
        assert!(json.contains("\"vars\""), "{json}");
        let back: LayerEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back, entry);
    }

    #[test]
    fn unknown_blend_mode_is_rejected() {
        let json = r#"{"id":"l","source":{"kind":"file","relPath":"x.svg"},"blend":"burn"}"#;
        assert!(serde_json::from_str::<LayerEntry>(json).is_err());
        assert!(BlendMode::parse("burn").is_err());
    }

    #[test]
    fn layer_ops_preserve_invariants() {
        let mut frames = one_frame();
        insert_layer(&mut frames, 0, 0, layer("a")).unwrap();
        insert_layer(&mut frames, 0, 0, layer("b")).unwrap();
        // duplicate id rejected
        assert!(insert_layer(&mut frames, 0, 0, layer("a")).is_err());
        // invalid id rejected
        assert!(insert_layer(&mut frames, 0, 0, layer("../evil")).is_err());

        // reorder: b,a -> a,b  (top moves to bottom)
        reorder_layer(&mut frames, 0, 1, 0).unwrap();
        assert_eq!(frames[0].layers.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);

        // duplicate inserts directly above
        let at = duplicate_layer(&mut frames, 0, 1, "a_copy").unwrap();
        assert_eq!(at, 2);
        assert_eq!(frames[0].layers[2].id, "a_copy");
        assert_eq!(frames[0].layers[2].source, frames[0].layers[1].source);

        // set replaces state but keeps the id and clamps opacity
        let mut new_state = frames[0].layers[0].clone();
        new_state.visible = false;
        new_state.opacity = 9.0;
        let old = set_layer(&mut frames, 0, 0, new_state).unwrap();
        assert_eq!(old.id, "a");
        assert!(!frames[0].layers[0].visible);
        assert_eq!(frames[0].layers[0].opacity, 1.0); // clamped

        // delete returns the entry
        let removed = delete_layer(&mut frames, 0, 2).unwrap();
        assert_eq!(removed.id, "a_copy");
    }

    #[test]
    fn frame_ops_and_unique_ids() {
        let mut frames = one_frame();
        insert_frame(&mut frames, 1, Frame::new("frame_002")).unwrap();
        assert!(insert_frame(&mut frames, 9, Frame::new("frame_002")).is_err());
        assert_eq!(frames.len(), 2);

        // from previous: deep-copies entries, not shared references
        insert_layer(&mut frames, 0, 0, layer("bg")).unwrap();
        let at = frame_from_previous(&mut frames, 0, "frame_003").unwrap();
        assert_eq!(at, 1);
        assert_eq!(frames[1].layers.len(), 1);
        assert_eq!(frames[1].layers[0].id, "bg");

        // reorder frames: [f1, f3, f2] -> move f2 to front
        reorder_frame(&mut frames, 2, 0).unwrap();
        assert_eq!(frames[0].id, "frame_002");
        assert_eq!(frames[2].id, "frame_003");

        let removed = delete_frame(&mut frames, 2).unwrap();
        assert_eq!(removed.id, "frame_003");
    }

    #[test]
    fn undo_ops_round_trip_the_state() {
        let mut frames = one_frame();
        insert_layer(&mut frames, 0, 0, layer("a")).unwrap();
        insert_layer(&mut frames, 0, 1, layer("b")).unwrap();

        let mut undo: Vec<FrameOp> = Vec::new();
        let original = frames.clone();

        undo.push(FrameOp::DeleteLayer { frame_index: 0, layer_index: 0, entry: frames[0].layers[0].clone() }
            .apply(&mut frames)
            .unwrap());
        assert_eq!(frames[0].layers.len(), 1);

        undo.push(FrameOp::MoveLayer { frame_index: 0, from: 0, to: 0 }.apply(&mut frames).unwrap());

        let mut moved_state = frames[0].layers[0].clone();
        moved_state.opacity = 0.5;
        let new_entry = moved_state.clone();
        undo.push(FrameOp::SetLayer { frame_index: 0, layer_index: 0, old: frames[0].layers[0].clone(), new: new_entry }
            .apply(&mut frames)
            .unwrap());
        assert_eq!(frames[0].layers[0].opacity, 0.5);

        undo.push(FrameOp::InsertFrame { index: 1, frame: Frame::new("frame_002") }
            .apply(&mut frames)
            .unwrap());
        assert_eq!(frames.len(), 2);

        // Undo everything; the state must be exactly the original.
        for op in undo.into_iter().rev() {
            op.apply(&mut frames).unwrap();
        }
        assert_eq!(frames, original);
    }

    #[test]
    fn duration_hold_survives_roundtrip() {
        let mut f = Frame::new("frame_001");
        f.duration = 12;
        let back: Frame = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
        assert_eq!(back.play_frames(), 12);
        // missing duration defaults to 1 (a single playback frame)
        let minimal: Frame = serde_json::from_str(r#"{"id":"frame_001"}"#).unwrap();
        assert_eq!(minimal.play_frames(), 1);
    }
}
