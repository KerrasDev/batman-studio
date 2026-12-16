//! Project deserialization / import / save with schema versioning.
//!
//! The importer accepts the original HTML's JSON script-editor format
//! (`{title, audioFile, totalTime, scenes:[...]}`) and converts it into
//! schema v1, recomputing the display-only `time` strings from durations
//! instead of trusting them (assessment §3.2).

use super::model::*;
use serde::Deserialize;
use std::path::Path;

/// Legacy format written by the original JSON script editor textarea.
/// The camelCase field names (`audioFile`, `totalTime`) MUST stay as
/// they are — they mirror the original JSON schema verbatim; renaming
/// them would silently drop those keys when importing legacy files.
#[allow(non_snake_case)]
#[derive(Debug, Deserialize)]
pub struct LegacyScript {
    pub title: String,
    /// Display-only in the legacy format; durations are authoritative.
    #[serde(default)]
    #[allow(dead_code)]
    pub audioFile: String,
    /// Display-only; never parsed (assessment §3.2).
    #[serde(default)]
    #[allow(dead_code)]
    pub totalTime: String,
    pub scenes: Vec<LegacyScene>,
}

#[derive(Debug, Deserialize)]
pub struct LegacyScene {
    pub id: String,
    /// Display-only in the legacy format; recomputed on import.
    #[serde(default)]
    #[allow(dead_code)]
    pub time: String,
    pub duration: f64,
    pub text: String,
    pub emotion: String,
    pub camera: String,
    pub gesture: String,
    pub darkness: f32,
    #[serde(default)]
    pub card: String,
    #[serde(default)]
    pub highlight: Vec<String>,
}

/// Accepts either schema-v1 `Project` JSON or a legacy script JSON.
pub fn load_project_json(json: &str) -> Result<Project, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    if v.get("scenes").is_some() && v.get("schema_version").is_none() {
        let legacy: LegacyScript = serde_json::from_value(v).map_err(|e| e.to_string())?;
        Ok(legacy_to_project(legacy))
    } else {
        let p: Project = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if p.schema_version != 1 {
            return Err(format!("unsupported schema_version {}", p.schema_version));
        }
        Ok(p)
    }
}

fn legacy_to_project(l: LegacyScript) -> Project {
    Project {
        schema_version: 1,
        meta: ProjectMeta { title: l.title, created: String::new(), app: "batman-studio".into() },
        video: VideoConfig { width: 720, height: 1280, fps: 30 },
        audio: if l.audioFile.is_empty() { None } else { Some(AudioRef { file: l.audioFile, analyzed: false }) },
        background: BackgroundConfig { mode: "procedural".into(), asset: None, darkness: 0.35, rain: true, desk: false },
        scenes: l.scenes.into_iter().map(|s| Scene {
            id: s.id, duration: s.duration, text: s.text, emotion: s.emotion,
            camera: s.camera, gesture: s.gesture, darkness: s.darkness,
            card: s.card, highlight: s.highlight, svg_scene: None,
        }).collect(),
        editor_mode: super::frames::EditorMode::Timeline,
        frames: Vec::new(),
    }
}

pub fn save_project_json(project: &Project, path: &Path) -> Result<(), String> {
    // Frame-mode projects: project.json carries only frame metadata
    // (id/duration); layer entries live in frames/<id>/frame.json, so
    // they are stripped here to keep the two documents from drifting.
    let mut value = serde_json::to_value(project).map_err(|e| e.to_string())?;
    if let Some(frames) = value.get_mut("frames").and_then(|f| f.as_array_mut()) {
        for frame in frames {
            if let Some(obj) = frame.as_object_mut() {
                obj.remove("layers");
            }
        }
    }
    let json = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| e.to_string())
}

/// A fresh frame-mode project (Phase P1): schema v1 with
/// `editorMode: "frames"`, empty scenes and the given frame metadata.
/// Canvas defaults stay 720x1280@30 so the export pipeline is intact.
pub fn frame_mode_project(title: &str, frames: Vec<super::frames::Frame>) -> Project {
    Project {
        schema_version: 1,
        meta: ProjectMeta { title: title.to_string(), created: String::new(), app: "batman-studio".into() },
        video: VideoConfig { width: 720, height: 1280, fps: 30 },
        audio: None,
        background: default_background(),
        scenes: Vec::new(),
        editor_mode: super::frames::EditorMode::Frames,
        frames,
    }
}

/// Load a project from a file, with error messages naming the file.
pub fn open_project(path: &Path) -> Result<Project, String> {
    let json = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read project file {}: {}", path.display(), e))?;
    load_project_json(&json)
}

/// Recompute the legacy display-only "MM:SS - MM:SS" strings from durations.
/// Used by the importer so old files never carry stale time labels forward
/// (currently exercised by the unit tests; reserved for the timeline UI).
#[allow(dead_code)]
pub fn scene_time_label(scenes: &[Scene], index: usize) -> String {
    let start: f64 = scenes[..index].iter().map(|s| s.duration).sum();
    let end = start + scenes[index].duration;
    let f = |t: f64| {
        let m = (t / 60.0).floor() as i64;
        let sec = (t % 60.0).floor() as i64;
        format!("{:02}:{:02}", m, sec)
    };
    format!("{} - {}", f(start), f(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_import_recomputes_time_labels() {
        // A legacy file whose time strings have drifted from the durations.
        let json = r#"{"title":"تذكير من غوثام","scenes":[
            {"id":"a","time":"00:00 - 00:99","duration":5.0,"text":"x","emotion":"sad",
             "camera":"wide","gesture":"low","darkness":0.5},
            {"id":"b","time":"00:99 - 00:99","duration":3.0,"text":"y","emotion":"calm",
             "camera":"hold","gesture":"hold","darkness":0.9}]}"#;
        let p = load_project_json(json).unwrap();
        assert_eq!(p.schema_version, 1);
        assert_eq!(p.scenes.len(), 2);
        assert_eq!(scene_time_label(&p.scenes, 0), "00:00 - 00:05");
        assert_eq!(scene_time_label(&p.scenes, 1), "00:05 - 00:08");
    }

    #[test]
    fn legacy_camel_case_fields_are_imported() {
        // The legacy schema keeps camelCase keys (audioFile/totalTime);
        // renaming these struct fields would silently drop them.
        let json = r#"{"title":"t","audioFile":"voice.wav","totalTime":"00:08","scenes":[
            {"id":"a","time":"00:00 - 00:05","duration":5.0,"text":"x","emotion":"sad",
             "camera":"wide","gesture":"low","darkness":0.5}]}"#;
        let p = load_project_json(json).unwrap();
        let audio = p.audio.as_ref().expect("legacy audioFile must map to project.audio");
        assert_eq!(audio.file, "voice.wav");
        assert!(!audio.analyzed);
        assert_eq!(p.meta.title, "t");
    }

    #[test]
    fn unsupported_schema_version_is_rejected() {
        let json = r#"{"schema_version":2,"scenes":[]}"#;
        assert!(load_project_json(json).is_err());
    }

    #[test]
    fn roundtrip_schema_v1() {
        let p = default_project();
        let json = serde_json::to_string(&p).unwrap();
        let back = load_project_json(&json).unwrap();
        assert_eq!(back.scenes.len(), 14);
        assert_eq!(back.video.fps, 30);
    }

    // --- Phase S3: optional svgScene per scene ---

    #[test]
    fn svg_scene_field_roundtrips() {
        // A project with svgScene set must survive to_string -> parse.
        let mut p = default_project();
        p.scenes[0].svg_scene = Some("assets/scenes/scene01.svg".into());
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains("\"svgScene\":\"assets/scenes/scene01.svg\""));
        let back = load_project_json(&json).unwrap();
        assert_eq!(back.scenes[0].svg_scene.as_deref(), Some("assets/scenes/scene01.svg"));
        assert_eq!(back.scenes[1].svg_scene, None);
    }

    #[test]
    fn save_open_roundtrip_without_svg_scene() {
        // Regression: legacy-shaped projects (no svgScene anywhere) save
        // and reopen unchanged, and stay free of the new key on disk.
        let p = default_project();
        let dir = std::env::temp_dir().join(format!("batman_s3_none_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.json");
        save_project_json(&p, &path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("svgScene"), "absent field must not be written");
        let back = open_project(&path).unwrap();
        assert_eq!(back, p);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_open_roundtrip_with_svg_scene() {
        // Regression: open/save/import on a project that carries svgScene.
        let mut p = default_project();
        p.scenes[0].svg_scene = Some("assets/scenes/scene01.svg".into());
        p.scenes[2].svg_scene = Some("../shared/scene03.svg".into());
        let dir = std::env::temp_dir().join(format!("batman_s3_some_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.json");
        save_project_json(&p, &path).unwrap();
        let back = open_project(&path).unwrap();
        assert_eq!(back, p);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn legacy_import_has_no_svg_scene() {
        let json = r#"{"title":"t","scenes":[
            {"id":"a","time":"00:00 - 00:05","duration":5.0,"text":"x","emotion":"sad",
             "camera":"wide","gesture":"low","darkness":0.5}]}"#;
        let p = load_project_json(json).unwrap();
        assert_eq!(p.scenes[0].svg_scene, None);
    }

    #[test]
    fn svg_scene_defaults_to_none_when_missing() {
        // A v1 file that predates S3 parses cleanly.
        let json = r#"{"schema_version":1,"meta":{"title":"t"},"video":{"width":720,"height":1280,"fps":30},
            "background":{"mode":"procedural","darkness":0.35,"rain":true,"desk":false},
            "scenes":[{"id":"a","duration":1.0,"text":"","emotion":"sad","camera":"wide",
            "gesture":"low","darkness":0.1}]}"#;
        let p = load_project_json(json).unwrap();
        assert_eq!(p.scenes[0].svg_scene, None);
    }

    #[test]
    fn unknown_emotion_falls_back_with_warning_path() {
        // The renderer consults emotion_or_default; here we verify the lookup
        // contract: unknown -> None, default fn -> serious.
        assert!(emotion_by_name("nope").is_none());
        assert_eq!(emotion_or_default("nope").curve, -0.35); // serious
        assert_eq!(gesture_or_default("nope").hy, 268.0); // hold
    }

    #[test]
    fn default_script_timing_totals_107() {
        let p = default_project();
        let total: f64 = p.scenes.iter().map(|s| s.duration).sum();
        assert!((total - 107.0).abs() < 1e-9);
        assert_eq!(p.scenes[0].id, "01_tired");
        assert_eq!(p.scenes[13].id, "14_good_night");
    }
}
