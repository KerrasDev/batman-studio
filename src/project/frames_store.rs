//! Frame-mode storage (Phase P1 of docs/LAYER_EDITOR_UPGRADE_PLAN.md §5.6).
//!
//! On-disk layout of a frame-mode project directory — plain JSON + SVG,
//! no proprietary binary, so layers stay editable in any external editor
//! (acceptance criterion 14 by construction):
//!
//! ```text
//! My-Frame-Animation/
//! ├── project.json            ← schema v1 + "editorMode":"frames" + frames[] metadata
//! ├── assets/                 ← shared standalone SVG documents (Phase 6)
//! ├── frames/
//! │   └── frame_001/
//! │       ├── frame.json      ← authoritative layer entries for this frame
//! │       └── layers/*.svg    ← standalone SVG documents (the editable truth)
//! ├── thumbnails/             ← cached PNGs (Phase 2)
//! └── metadata/               ← autosave journal (Phase 8)
//! ```
//!
//! Reliability rules (spec §12 / S3 loader philosophy):
//! - every file write is **atomic** (temp file + rename) — no partial state;
//! - a referenced layer file that is missing ⇒ **warning**, never an error;
//! - opening never mutates the project.

use super::frames::{valid_id, EditorMode, Frame, FrameList, LayerEntry, LayerSource};
use super::{model::Project, serializer};
use std::path::{Path, PathBuf};

pub const FRAMES_DIR: &str = "frames";
pub const LAYERS_DIR: &str = "layers";
pub const FRAME_DOC: &str = "frame.json";

/// Errors that mean "the store is unusable" (returned), vs. `warnings`
/// that mean "keep going with what is readable" (collected, never fatal).
pub struct OpenResult {
    pub project: Project,
    pub warnings: Vec<String>,
}

// ---------------- atomic write helper ----------------

/// Write `bytes` to `path` atomically: temp file in the same directory,
/// fsync-free rename (rename is atomic on POSIX within one directory).
fn write_atomic(path: &Path, bytes: &str) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into()),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", tmp.display()))
}

// ---------------- paths ----------------

pub fn frame_dir(root: &Path, frame_id: &str) -> PathBuf {
    root.join(FRAMES_DIR).join(frame_id)
}

pub fn frame_doc_path(root: &Path, frame_id: &str) -> PathBuf {
    frame_dir(root, frame_id).join(FRAME_DOC)
}

pub fn layer_path(root: &Path, frame_id: &str, layer_id: &str) -> PathBuf {
    frame_dir(root, frame_id).join(LAYERS_DIR).join(format!("{layer_id}.svg"))
}

/// Absolute path for a project-relative layer path (`frames/…` or `assets/…`).
pub fn resolve_relative(root: &Path, rel_path: &str) -> PathBuf {
    root.join(rel_path)
}

// ---------------- frame.json (per-frame layer entries) ----------------

/// Serialize one frame's layer entries to `frames/<id>/frame.json`.
pub fn save_frame(root: &Path, frame: &Frame) -> Result<(), String> {
    if !valid_id(&frame.id) {
        return Err(format!("invalid frame id \"{}\"", frame.id));
    }
    let json = serde_json::to_string_pretty(frame).map_err(|e| e.to_string())?;
    write_atomic(&frame_doc_path(root, &frame.id), &json)
}

/// Read one frame's layer entries. A missing or unparsable frame.json
/// yields a warning + an empty-layer frame (never a crash).
fn load_frame(root: &Path, frame_meta: &Frame, warnings: &mut Vec<String>) -> Frame {
    let path = frame_doc_path(root, &frame_meta.id);
    let json = match std::fs::read_to_string(&path) {
        Ok(j) => j,
        Err(e) => {
            warnings.push(format!(
                "warning: {}: cannot read frame.json ({e}) — frame kept with no layers",
                frame_meta.id
            ));
            return Frame { layers: Vec::new(), ..frame_meta.clone() };
        }
    };
    match serde_json::from_str::<Frame>(&json) {
        Ok(mut f) => {
            // project.json is authoritative for id/duration metadata.
            f.id = frame_meta.id.clone();
            f.duration = frame_meta.duration;
            f
        }
        Err(e) => {
            warnings.push(format!(
                "warning: {}: frame.json is invalid ({e}) — frame kept with no layers",
                frame_meta.id
            ));
            Frame { layers: Vec::new(), ..frame_meta.clone() }
        }
    }
}

// ---------------- layer SVG documents ----------------

/// Write a layer's standalone SVG document atomically. Returns the
/// project-relative path. Refuses to overwrite a *different* existing
/// document unless `overwrite` is set (editor save paths set it; asset
/// import never does).
pub fn write_layer(
    root: &Path,
    frame_id: &str,
    layer_id: &str,
    svg: &str,
    overwrite: bool,
) -> Result<String, String> {
    if !valid_id(layer_id) {
        return Err(format!("invalid layer id \"{layer_id}\" (use [A-Za-z0-9_-], ≤ 64 chars)"));
    }
    let path = layer_path(root, frame_id, layer_id);
    if path.exists() && !overwrite {
        return Err(format!("refusing to overwrite existing {}", path.display()));
    }
    write_atomic(&path, svg)?;
    Ok(format!("{FRAMES_DIR}/{frame_id}/{LAYERS_DIR}/{layer_id}.svg"))
}

/// Read a layer document by project-relative path.
pub fn read_layer(root: &Path, rel_path: &str) -> Result<String, String> {
    let path = resolve_relative(root, rel_path);
    std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read layer {}: {e}", path.display()))
}

/// A minimal, valid standalone layer document bound to the project
/// canvas — the starter point for a newly created layer.
pub fn starter_svg(layer_id: &str, width: u32, height: u32) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} {height}\">\n  \
         <g id=\"{layer_id}\">\n    <!-- edit freely; this file is the layer's source of truth -->\n  </g>\n</svg>\n"
    )
}

/// Collect the warnings implied by a frame list: missing frame dirs,
/// missing frame.json and missing layer documents referenced by File
/// entries (Asset entries are checked against assets/ in Phase 6).
pub fn check_layers(root: &Path, frames: &FrameList) -> Vec<String> {
    let mut warnings = Vec::new();
    for frame in frames {
        let doc = frame_doc_path(root, &frame.id);
        if !doc.exists() {
            warnings.push(format!("warning: {} missing ({})", frame.id, doc.display()));
        }
        for entry in &frame.layers {
            if let LayerSource::File { rel_path } = &entry.source {
                if !resolve_relative(root, rel_path).exists() {
                    warnings.push(format!(
                        "warning: frame {} layer \"{}\" references missing file {}",
                        frame.id, entry.id, rel_path
                    ));
                }
            }
        }
    }
    warnings
}

// ---------------- whole-project open / save ----------------

/// Save a frame-mode project: project.json (metadata only — the `frames`
/// entries are stripped to id/duration; layers live in frame.json) plus
/// one frame.json per frame.
pub fn save_frame_project(root: &Path, project: &Project) -> Result<(), String> {
    if project.editor_mode != EditorMode::Frames {
        return Err("save_frame_project requires editorMode == frames".into());
    }
    serializer::save_project_json(project, &root.join("project.json"))?;
    for frame in &project.frames {
        save_frame(root, frame)?;
    }
    Ok(())
}

/// Open a frame-mode project directory. Frame layer entries come from
/// each frame's frame.json; anything unreadable degrades to a warning.
pub fn open_frame_project(root: &Path) -> Result<OpenResult, String> {
    let mut project = serializer::open_project(&root.join("project.json"))?;
    if project.editor_mode != EditorMode::Frames {
        return Err("project is not a frame-mode project (editorMode != frames)".into());
    }
    let mut warnings = Vec::new();
    let metas = project.frames.clone();
    project.frames = metas
        .iter()
        .map(|meta| load_frame(root, meta, &mut warnings))
        .collect();
    warnings.extend(check_layers(root, &project.frames));
    Ok(OpenResult { project, warnings })
}

/// Duplicate a frame on disk (Phase 5 will wire this to the timeline's
/// "duplicate frame" action; "new frame from previous", spec §8):
///
/// 1. deep-copies the source frame's layer **entries** into a new frame
///    appended right after it (`frames::frame_from_previous`);
/// 2. copies each referenced File layer **document** into the new
///    frame's `layers/` dir and rewrites the copy's entries to point at
///    the new files — an *independent copy* (spec §7); Asset entries are
///    kept as-is (linked, never copied);
/// 3. saves project.json (the frame index) and the new frame.json.
///
/// Returns the index of the inserted copy.
#[allow(dead_code)] // Phase 5: duplicate-frame timeline action
pub fn duplicate_frame(
    root: &Path,
    project: &mut Project,
    source_index: usize,
    new_id: &str,
) -> Result<usize, String> {
    if project.editor_mode != EditorMode::Frames {
        return Err("duplicate_frame requires editorMode == frames".into());
    }
    let at = crate::project::frames::frame_from_previous(&mut project.frames, source_index, new_id)?;
    let copy_id = project.frames[at].id.clone();
    for entry in &mut project.frames[at].layers {
        if let LayerSource::File { rel_path } = &entry.source {
            let content = read_layer(root, rel_path)?;
            let new_rel = write_layer(root, &copy_id, &entry.id, &content, false)?;
            entry.source = LayerSource::File { rel_path: new_rel };
        }
    }
    save_frame_project(root, project)?;
    Ok(at)
}

/// Create a fresh frame-mode project directory (CLI `frames create`).
/// Refuses non-empty directories like `ProjectManager::create`.
pub fn create_frame_project(dir: &Path, title: &str) -> Result<Project, String> {
    if dir.exists() && std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false) {
        return Err(format!("directory {} is not empty; refusing to overwrite", dir.display()));
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for sub in ["assets", FRAMES_DIR, "thumbnails", "metadata", "exports"] {
        std::fs::create_dir_all(dir.join(sub)).map_err(|e| e.to_string())?;
    }

    // One starter frame with one starter background layer, so a new
    // project opens on a meaningful (if blank) canvas.
    let mut frame = Frame::new("frame_001");
    let svg = starter_svg("background", 720, 1280);
    let rel = write_layer(dir, "frame_001", "background", &svg, false)?;
    frame.layers.push(LayerEntry::file_layer("background", "Background", &rel));

    let project = serializer::frame_mode_project(title, vec![frame]);
    save_frame_project(dir, &project)?;
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::frames::{delete_layer, reorder_frame, EditorMode, FrameOp, BlendMode};
    use crate::project::model::default_project;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "batman-frames-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d); // fresh start
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn frame_layer(id: &str) -> LayerEntry {
        LayerEntry::file_layer(id, id, &format!("frames/frame_001/layers/{id}.svg"))
    }

    /// The plan's Phase-1 acceptance test: a 3-frame / 5-layer fixture
    /// project round-trips through the store with all state intact.
    #[test]
    fn three_frame_five_layer_roundtrip() {
        let dir = tmp("roundtrip");
        let mut project = serializer::frame_mode_project("اختبار", vec![]);
        project.video.fps = 24;

        // frame_001: 3 layers (background, body, fx)
        let mut f1 = Frame::new("frame_001");
        for id in ["background", "body", "fx"] {
            let rel = format!("frames/frame_001/layers/{id}.svg");
            let mut e = LayerEntry::file_layer(id, id, &rel);
            if id == "body" {
                e.opacity = 0.8;
                e.blend = BlendMode::Multiply;
            }
            if id == "fx" {
                e.visible = false;
            }
            f1.layers.push(e);
        }
        // frame_002: different layer collection (2 layers)
        let mut f2 = Frame::new("frame_002");
        f2.duration = 3;
        f2.layers = vec![
            LayerEntry::file_layer("background", "Background", "frames/frame_002/layers/background.svg"),
            LayerEntry::file_layer("eyes", "Eyes", "frames/frame_002/layers/eyes.svg"),
        ];

        insert_frame_into(&mut project.frames, f1);
        insert_frame_into(&mut project.frames, f2);
        frame_from_previous_into(&mut project.frames, 1, "frame_003");

        save_frame_project(&dir, &project).expect("save");

        // Write the layer documents the entries reference.
        for (frame_id, ids) in [
            ("frame_001", vec!["background", "body", "fx"]),
            ("frame_002", vec!["background", "eyes"]),
            ("frame_003", vec!["background", "body", "fx"]),
        ] {
            for id in ids {
                write_layer(
                    &dir,
                    frame_id,
                    id,
                    &starter_svg(id, 720, 1280),
                    true,
                )
                .unwrap();
            }
        }

        let opened = open_frame_project(&dir).expect("open");
        assert!(opened.warnings.is_empty(), "unexpected warnings: {:?}", opened.warnings);
        let back = opened.project;
        assert_eq!(back.editor_mode, EditorMode::Frames);
        assert_eq!(back.frames.len(), 3);
        assert_eq!(back.frames[0].layers.len(), 3);
        assert_eq!(back.frames[1].layers.len(), 2);
        assert_eq!(back.frames[1].duration, 3);
        assert_eq!(back.frames[2].layers.len(), 2); // copied from frame_002
        // metadata survived: opacity/blend/visibility
        assert_eq!(back.frames[0].layers[1].opacity, 0.8);
        assert_eq!(back.frames[0].layers[1].blend, BlendMode::Multiply);
        assert!(!back.frames[0].layers[2].visible);
        // z-order preserved
        assert_eq!(
            back.frames[0].layers.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(),
            ["background", "body", "fx"]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    fn insert_frame_into(frames: &mut FrameList, frame: Frame) {
        crate::project::frames::insert_frame(frames, frames.len(), frame).unwrap();
    }

    fn frame_from_previous_into(frames: &mut FrameList, prev: usize, new_id: &str) {
        crate::project::frames::frame_from_previous(frames, prev, new_id).unwrap();
    }

    #[test]
    fn missing_layer_file_is_warning_not_error() {
        let dir = tmp("missing");
        let mut frame = Frame::new("frame_001");
        frame.layers.push(frame_layer("ghost"));
        let project = serializer::frame_mode_project("t", vec![frame]);
        save_frame_project(&dir, &project).unwrap();

        let opened = open_frame_project(&dir).expect("open must not fail");
        assert_eq!(opened.project.frames[0].layers[0].id, "ghost");
        assert!(
            opened.warnings.iter().any(|w| w.contains("missing file")),
            "expected a missing-file warning, got: {:?}",
            opened.warnings
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unparsable_frame_json_degrades_to_warning() {
        let dir = tmp("corrupt");
        let frame = Frame::new("frame_001");
        let project = serializer::frame_mode_project("t", vec![frame]);
        save_frame_project(&dir, &project).unwrap();
        std::fs::write(frame_doc_path(&dir, "frame_001"), "{ not json").unwrap();

        let opened = open_frame_project(&dir).expect("open must not fail");
        assert!(opened.project.frames[0].layers.is_empty());
        assert!(opened
            .warnings
            .iter()
            .any(|w| w.contains("frame.json is invalid")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn atomic_save_leaves_no_tmp_files() {
        let dir = tmp("atomic");
        let frame = Frame::new("frame_001");
        let project = serializer::frame_mode_project("t", vec![frame]);
        save_frame_project(&dir, &project).unwrap();
        write_layer(&dir, "frame_001", "a", "<svg/>", false).unwrap();

        // No temp leftovers anywhere in the frames tree.
        let leftovers: Vec<PathBuf> = walk_tmp_files(&dir.join(FRAMES_DIR));
        assert!(leftovers.is_empty(), "tmp files left behind: {:?}", leftovers);

        // Overwrite the same layer (editor save path) — allowed, still atomic.
        write_layer(&dir, "frame_001", "a", "<svg id=\"a\"/>", true).unwrap();
        assert_eq!(
            read_layer(&dir, "frames/frame_001/layers/a.svg").unwrap(),
            "<svg id=\"a\"/>"
        );
        // …and without overwrite it refuses.
        assert!(write_layer(&dir, "frame_001", "a", "<svg/>", false).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    fn walk_tmp_files(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    out.extend(walk_tmp_files(&p));
                } else if p.file_name().map(|n| n.to_string_lossy().contains(".tmp-")).unwrap_or(false) {
                    out.push(p);
                }
            }
        }
        out
    }

    #[test]
    fn duplicate_frame_copies_documents_and_rewrites_paths() {
        let dir = tmp("dupfiles");
        let mut frame = Frame::new("frame_001");
        frame.layers.push(frame_layer("body"));
        let mut project = serializer::frame_mode_project("t", vec![frame]);
        save_frame_project(&dir, &project).unwrap();
        write_layer(&dir, "frame_001", "body", &starter_svg("body", 720, 1280), false).unwrap();

        let at = duplicate_frame(&dir, &mut project, 0, "frame_002").unwrap();
        assert_eq!(at, 1);

        // The copy's entry now points at the new frame's own document…
        match &project.frames[1].layers[0].source {
            LayerSource::File { rel_path } => {
                assert_eq!(rel_path, "frames/frame_002/layers/body.svg");
                assert!(resolve_relative(&dir, rel_path).exists());
            }
            other => panic!("expected File source, got {other:?}"),
        }
        // …while the original entry still points at the original file.
        assert_eq!(
            match &project.frames[0].layers[0].source {
                LayerSource::File { rel_path } => rel_path.clone(),
                other => panic!("{other:?}"),
            },
            "frames/frame_001/layers/body.svg"
        );
        // The store round-trips the duplicated frame: both frames are
        // indexed in project.json and both layer files exist.
        let opened = open_frame_project(&dir).unwrap();
        assert_eq!(opened.project.frames.len(), 2);
        assert_eq!(opened.project.frames[1].layers[0].id, "body");
        assert!(opened.warnings.is_empty(), "{:?}", opened.warnings);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn create_frame_project_skeleton_is_valid_and_reopenable() {
        let dir = tmp("create");
        let project = create_frame_project(&dir, "مشروع جديد").expect("create");
        assert_eq!(project.editor_mode, EditorMode::Frames);
        assert_eq!(project.frames.len(), 1);
        assert_eq!(project.frames[0].id, "frame_001");
        for sub in ["assets", "frames", "thumbnails", "metadata", "exports"] {
            assert!(dir.join(sub).is_dir(), "missing subdir {sub}");
        }
        // Refuses to clobber a non-empty directory.
        assert!(create_frame_project(&dir, "again").is_err());

        let opened = open_frame_project(&dir).expect("reopen");
        assert!(opened.warnings.is_empty(), "{:?}", opened.warnings);
        assert_eq!(opened.project.frames[0].layers[0].id, "background");
        // The starter layer document is real, standalone SVG.
        let svg = read_layer(
            &dir,
            "frames/frame_001/layers/background.svg",
        )
        .unwrap();
        assert!(svg.starts_with("<svg xmlns"));
        assert!(svg.contains("viewBox=\"0 0 720 1280\""));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn timeline_mode_projects_are_rejected_by_frame_open() {
        let dir = tmp("timeline-reject");
        let _ = ProjectManagerish::create(&dir);
        assert!(open_frame_project(&dir)
            .err()
            .map(|e| e.contains("editorMode"))
            .unwrap_or(false));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Tiny shim so this test does not depend on manager.rs.
    struct ProjectManagerish;
    impl ProjectManagerish {
        fn create(dir: &Path) -> Result<Project, String> {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            serializer::save_project_json(&default_project(), &dir.join("project.json"))?;
            Ok(default_project())
        }
    }

    #[test]
    fn frame_op_undo_survives_store_roundtrip_shape() {
        // The undo contract belongs to frames.rs; here we verify one
        // store-visible interaction: deleting a layer then undoing it
        // restores the same on-disk frame.json semantics.
        let dir = tmp("undo-store");
        let mut frame = Frame::new("frame_001");
        frame.layers.push(frame_layer("a"));
        frame.layers.push(frame_layer("b"));
        let mut project = serializer::frame_mode_project("t", vec![frame]);
        save_frame_project(&dir, &project).unwrap();
        // The referenced layer documents must exist for a warning-free open.
        for id in ["a", "b"] {
            write_layer(&dir, "frame_001", id, &starter_svg(id, 720, 1280), true).unwrap();
        }

        let entry = project.frames[0].layers[1].clone();
        let inverse = FrameOp::DeleteLayer { frame_index: 0, layer_index: 1, entry }
            .apply(&mut project.frames)
            .unwrap();
        save_frame_project(&dir, &project).unwrap();
        assert_eq!(project.frames[0].layers.len(), 1);

        inverse.apply(&mut project.frames).unwrap();
        save_frame_project(&dir, &project).unwrap();
        let opened = open_frame_project(&dir).unwrap();
        assert_eq!(opened.project.frames[0].layers.len(), 2);
        assert_eq!(opened.project.frames[0].layers[1].id, "b");
        assert!(opened.warnings.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reorder_frame_updates_metadata_only_in_memory() {
        // The store writes frame.json per frame id; reordering frames in
        // the model must not move files (dirs are id-addressed).
        let dir = tmp("reorder");
        let mut project =
            serializer::frame_mode_project("t", vec![Frame::new("frame_001"), Frame::new("frame_002")]);
        save_frame_project(&dir, &project).unwrap();
        reorder_frame(&mut project.frames, 0, 1).unwrap();
        save_frame_project(&dir, &project).unwrap();
        let opened = open_frame_project(&dir).unwrap();
        assert_eq!(opened.project.frames[0].id, "frame_002");
        assert_eq!(opened.project.frames[1].id, "frame_001");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn delete_layer_removes_only_metadata() {
        // Deleting a layer entry must NOT delete the SVG document — the
        // user may want it back (undo) and the store never destroys data.
        let dir = tmp("delete");
        let mut frame = Frame::new("frame_001");
        frame.layers.push(frame_layer("keepme"));
        let mut project = serializer::frame_mode_project("t", vec![frame]);
        save_frame_project(&dir, &project).unwrap();
        write_layer(&dir, "frame_001", "keepme", "<svg/>", false).unwrap();

        delete_layer(&mut project.frames, 0, 0).unwrap();
        save_frame_project(&dir, &project).unwrap();
        assert!(resolve_relative(&dir, "frames/frame_001/layers/keepme.svg").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
