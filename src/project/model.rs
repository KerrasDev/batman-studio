//! Scene-based video project model.
//!
//! Faithful port of the original `VIDEO_SCRIPT` / `EMOTIONS` / `GESTURES`
//! data from batman_arabic_frames.html. Field names follow the project
//! schema v1 (duration-based authoritative timing; `time` strings are
//! display-only and never parsed — see assessment §3.2).

use serde::{Deserialize, Serialize};

use super::frames::{EditorMode, Frame};

/// Top-level project schema (schema_version 1).
///
/// Frame-mode fields (`editorMode`, `frames`) are additive and optional
/// (Phase P1 of docs/LAYER_EDITOR_UPGRADE_PLAN.md): every pre-existing
/// project file parses unchanged and re-serializes without the new keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub schema_version: u32,
    pub meta: ProjectMeta,
    pub video: VideoConfig,
    #[serde(default)]
    pub audio: Option<AudioRef>,
    #[serde(default = "default_background")]
    pub background: BackgroundConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenes: Vec<Scene>,
    /// `timeline` (default, omitted on disk) or `frames`.
    #[serde(default, rename = "editorMode", skip_serializing_if = "EditorMode::is_timeline")]
    pub editor_mode: EditorMode,
    /// Frame metadata for frame-mode projects. project.json keeps only
    /// id/duration; the layer entries live in `frames/<id>/frame.json`
    /// (written by `frames_store`, stripped here on save).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frames: Vec<Frame>,
}

pub(crate) fn default_background() -> BackgroundConfig {
    BackgroundConfig {
        mode: "procedural".into(),
        asset: None,
        darkness: 0.35,
        rain: true,
        desk: false,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub title: String,
    #[serde(default = "default_created_empty")]
    pub created: String,
    #[serde(default = "default_app_name")]
    pub app: String,
}
fn default_created_empty() -> String { String::new() }
fn default_app_name() -> String { "batman-studio".to_string() }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioRef {
    /// Path relative to the project root, e.g. "audio/voice.wav".
    pub file: String,
    /// True when an RMS envelope has been computed and cached.
    #[serde(default)]
    pub analyzed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackgroundConfig {
    /// "procedural" or "video".
    pub mode: String,
    /// Relative path when mode == "video".
    #[serde(default)]
    pub asset: Option<String>,
    #[serde(default = "default_darkness")]
    pub darkness: f32,
    /// Original UI default: rain checkbox checked (line 196).
    #[serde(default = "default_true")]
    pub rain: bool,
    /// Original UI default: desk checkbox unchecked (line 199).
    #[serde(default)]
    pub desk: bool,
}
fn default_darkness() -> f32 { 0.35 }
fn default_true() -> bool { true }

/// One scene of the script. Mirrors the verified original fields
/// (id, time, duration, text, emotion, camera, gesture, darkness,
/// card, highlight); `time` is regenerated from durations on import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub id: String,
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
    /// Optional SVG scene source (Phase S3 of docs/SVG_EDITING_PLAN.md),
    /// path relative to the project root, e.g. "assets/scenes/scene01.svg".
    /// The JSON key stays camelCase (`svgScene`) like the legacy
    /// `audioFile`; legacy imports never carry it (defaults to None and
    /// is skipped on save, so old project files round-trip unchanged).
    #[serde(default, rename = "svgScene", skip_serializing_if = "Option::is_none")]
    pub svg_scene: Option<String>,
}

/// Per-eye parameters of an emotion preset (identical structure to the
/// original EMOTIONS entries, lines 303-312).
#[derive(Debug, Clone, Copy, Default)]
pub struct EyePreset {
    pub open: f32,
    pub brow: f32,
    pub arch: f32,
}

/// Full emotion preset.
#[derive(Debug, Clone, Copy)]
pub struct Emotion {
    pub eye_l: EyePreset,
    pub eye_r: EyePreset,
    pub curve: f32,
    pub teeth: f32,
    pub look_x: f32,
    pub look_y: f32,
    pub head_tilt: f32,
    pub tear: f32,
}

/// Gesture preset (hand / card positions), lines 314-320.
#[derive(Debug, Clone, Copy)]
pub struct Gesture {
    pub lx: f32,
    pub rx: f32,
    pub hy: f32,
    pub cy: f32,
    pub rot: f32,
}

pub fn emotion_by_name(name: &str) -> Option<Emotion> {
    emotions().iter().find(|(n, _)| *n == name).map(|(_, e)| *e)
}

pub fn gesture_by_name(name: &str) -> Option<Gesture> {
    gestures().iter().find(|(n, _)| *n == name).map(|(_, g)| *g)
}

/// Verified EMOTIONS table. Unknown names fall back to `serious`
/// exactly as the original does (`EMOTIONS[cur.emotion] || EMOTIONS.serious`).
pub fn emotion_or_default(name: &str) -> Emotion {
    emotion_by_name(name).unwrap_or(emotions()[0].1)
}

/// Verified GESTURES table; unknown names fall back to `hold`.
pub fn gesture_or_default(name: &str) -> Gesture {
    gesture_by_name(name).unwrap_or(gestures()[0].1)
}

/// Registry names for the GUI Inspector combo boxes (P3).
pub fn emotion_names() -> Vec<&'static str> {
    emotions().iter().map(|(n, _)| *n).collect()
}

pub fn gesture_names() -> Vec<&'static str> {
    gestures().iter().map(|(n, _)| *n).collect()
}

use std::sync::OnceLock;

static EMOTIONS: OnceLock<Vec<(&'static str, Emotion)>> = OnceLock::new();
static GESTURES: OnceLock<Vec<(&'static str, Gesture)>> = OnceLock::new();

fn emotions() -> &'static Vec<(&'static str, Emotion)> {
    EMOTIONS.get_or_init(|| vec![
        ("serious", Emotion {
            eye_l: EyePreset { open: 0.42, brow: -0.75, arch: 0.0 },
            eye_r: EyePreset { open: 0.42, brow: -0.75, arch: 0.0 },
            curve: -0.35, teeth: 0.0, look_x: 0.0, look_y: 1.0, head_tilt: -2.0, tear: 0.0,
        }),
        ("thoughtful", Emotion {
            eye_l: EyePreset { open: 0.76, brow: 0.38, arch: 0.0 },
            eye_r: EyePreset { open: 0.76, brow: 0.38, arch: 0.0 },
            curve: -0.20, teeth: 0.0, look_x: -3.0, look_y: 0.0, head_tilt: -4.0, tear: 0.0,
        }),
        ("blink", Emotion {
            eye_l: EyePreset { open: 0.02, brow: 0.0, arch: -0.2 },
            eye_r: EyePreset { open: 0.02, brow: 0.0, arch: -0.2 },
            curve: 0.0, teeth: 0.0, look_x: 0.0, look_y: -1.0, head_tilt: 0.0, tear: 0.0,
        }),
        ("determined", Emotion {
            eye_l: EyePreset { open: 0.62, brow: -0.60, arch: 0.0 },
            eye_r: EyePreset { open: 0.62, brow: -0.60, arch: 0.0 },
            curve: -0.15, teeth: 0.25, look_x: 0.0, look_y: -1.0, head_tilt: 2.0, tear: 0.0,
        }),
        ("sad", Emotion {
            eye_l: EyePreset { open: 0.64, brow: 0.70, arch: 0.0 },
            eye_r: EyePreset { open: 0.64, brow: 0.70, arch: 0.0 },
            curve: -0.75, teeth: 0.0, look_x: -2.0, look_y: 3.0, head_tilt: -5.0, tear: 0.75,
        }),
        ("angry", Emotion {
            eye_l: EyePreset { open: 0.44, brow: -0.95, arch: 0.0 },
            eye_r: EyePreset { open: 0.44, brow: -0.95, arch: 0.0 },
            curve: -0.50, teeth: 0.85, look_x: 0.0, look_y: 0.0, head_tilt: 3.0, tear: 0.0,
        }),
        ("encouraging", Emotion {
            eye_l: EyePreset { open: 0.85, brow: 0.05, arch: 0.0 },
            eye_r: EyePreset { open: 0.85, brow: 0.05, arch: 0.0 },
            curve: 0.45, teeth: 0.0, look_x: 1.0, look_y: -2.0, head_tilt: -2.0, tear: 0.0,
        }),
        ("calm", Emotion {
            eye_l: EyePreset { open: 0.52, brow: 0.0, arch: 0.2 },
            eye_r: EyePreset { open: 0.52, brow: 0.0, arch: 0.2 },
            curve: 0.50, teeth: 0.0, look_x: 0.0, look_y: 0.0, head_tilt: 1.0, tear: 0.0,
        }),
    ])
}

fn gestures() -> &'static Vec<(&'static str, Gesture)> {
    GESTURES.get_or_init(|| vec![
        ("hold",  Gesture { lx: 128.0, rx: 274.0, hy: 268.0, cy: 230.0, rot: 0.0 }),
        ("tilt",  Gesture { lx: 128.0, rx: 274.0, hy: 269.0, cy: 231.0, rot: -2.0 }),
        ("low",   Gesture { lx: 128.0, rx: 274.0, hy: 276.0, cy: 238.0, rot: -1.5 }),
        ("raise", Gesture { lx: 125.0, rx: 277.0, hy: 256.0, cy: 218.0, rot: 1.5 }),
        ("high",  Gesture { lx: 124.0, rx: 278.0, hy: 248.0, cy: 210.0, rot: 0.0 }),
    ])
}

/// The verified default script (14 scenes, total 107.0 s). Arabic strings are
/// the original scene data; nothing was invented.
pub fn default_project() -> Project {
    let scenes = vec![
        Scene { id: "01_tired".into(), duration: 5.0, text: "أعلم أنك متعب...".into(), emotion: "sad".into(), camera: "slow-zoom-in".into(), gesture: "low".into(), darkness: 0.65, card: "أعلم...".into(), highlight: vec!["متعب".into()], svg_scene: None },
        Scene { id: "02_world_against".into(), duration: 9.0, text: "أعلم أن هناك أياماً تشعر فيها وكأن العالم كله يقف ضدك، وأن لا أحد يفهم ما تمر به.".into(), emotion: "thoughtful".into(), camera: "close-up".into(), gesture: "tilt".into(), darkness: 0.35, card: "لست وحدك".into(), highlight: vec!["العالم".into(), "ضدك".into(), "يفهم".into()], svg_scene: None },
        Scene { id: "03_listen".into(), duration: 5.0, text: "لكن استمع إليّ جيداً...".into(), emotion: "serious".into(), camera: "close-up".into(), gesture: "hold".into(), darkness: 0.18, card: "استمع جيداً".into(), highlight: vec!["استمع".into(), "جيداً".into()], svg_scene: None },
        Scene { id: "04_true_strength".into(), duration: 7.0, text: "القوة الحقيقية لا تعني أنك لا تسقط أبداً.".into(), emotion: "determined".into(), camera: "push-in".into(), gesture: "hold".into(), darkness: 0.10, card: "القوة الحقيقية".into(), highlight: vec!["القوة".into(), "الحقيقية".into(), "تسقط".into()], svg_scene: None },
        Scene { id: "05_rise_again".into(), duration: 10.0, text: "بل تعني أنك تنهض في كل مرة تسقط فيها، حتى عندما لا يراك أحد، وحتى عندما لا يصفق لك أحد.".into(), emotion: "encouraging".into(), camera: "wide".into(), gesture: "raise".into(), darkness: 0.05, card: "انهض دائماً".into(), highlight: vec!["تنهض".into(), "يراك".into(), "يصفق".into()], svg_scene: None },
        Scene { id: "06_past_and_fear".into(), duration: 8.0, text: "لا تدع ماضيك يحدد مستقبلك. ولا تسمح للخوف بأن يتخذ قراراتك نيابة عنك.".into(), emotion: "angry".into(), camera: "close-up".into(), gesture: "raise".into(), darkness: 0.08, card: "تحدَّ الخوف".into(), highlight: vec!["ماضيك".into(), "مستقبلك".into(), "للخوف".into()], svg_scene: None },
        Scene { id: "07_choose_way".into(), duration: 10.0, text: "قد لا تستطيع تغيير كل ما يحدث حولك، لكنك تستطيع دائماً اختيار الطريقة التي ستواجه بها ما يحدث.".into(), emotion: "serious".into(), camera: "wide".into(), gesture: "hold".into(), darkness: 0.12, card: "اختر طريقك".into(), highlight: vec!["تستطيع".into(), "اختيار".into(), "ستواجه".into()], svg_scene: None },
        Scene { id: "08_courage".into(), duration: 8.0, text: "تذكّر... الشجاعة ليست غياب الخوف، بل أن تفعل ما يجب عليك فعله رغم وجوده.".into(), emotion: "determined".into(), camera: "push-in".into(), gesture: "raise".into(), darkness: 0.08, card: "الشجاعة".into(), highlight: vec!["تذكّر".into(), "الشجاعة".into(), "الخوف".into()], svg_scene: None },
        Scene { id: "09_lonely_nights".into(), duration: 10.0, text: "في بعض الليالي، ستكون وحيداً. ستشك في نفسك، وستتساءل إن كان كل هذا العناء يستحق.".into(), emotion: "sad".into(), camera: "drift-down".into(), gesture: "low".into(), darkness: 0.40, card: "في الظلام".into(), highlight: vec!["وحيداً".into(), "ستشك".into(), "يستحق".into()], svg_scene: None },
        Scene { id: "10_never_stop".into(), duration: 10.0, text: "لكن لا تتوقف. لأن ما يحدد شخصيتك ليس عدد المرات التي انتصرت فيها، بل عدد المرات التي رفضت فيها الاستسلام.".into(), emotion: "angry".into(), camera: "close-up".into(), gesture: "high".into(), darkness: 0.04, card: "لا تستسلم".into(), highlight: vec!["تتوقف".into(), "شخصيتك".into(), "الاستسلام".into()], svg_scene: None },
        Scene { id: "11_protect_dreams".into(), duration: 10.0, text: "انهض. واجه مخاوفك. احمِ أحلامك. ولا تسمح للظلام الذي حولك أن يطفئ النور الذي بداخلك.".into(), emotion: "determined".into(), camera: "push-in".into(), gesture: "high".into(), darkness: 0.02, card: "احمِ أحلامك".into(), highlight: vec!["انهض".into(), "مخاوفك".into(), "أحلامك".into(), "النور".into()], svg_scene: None },
        Scene { id: "12_keep_fighting".into(), duration: 8.0, text: "تذكّر دائماً... حتى في أحلك الليالي، هناك دائماً سبب يجعلك تواصل القتال.".into(), emotion: "encouraging".into(), camera: "slow-zoom-in".into(), gesture: "raise".into(), darkness: 0.16, card: "واصل القتال".into(), highlight: vec!["تذكّر".into(), "سبب".into(), "القتال".into()], svg_scene: None },
        Scene { id: "13_stay_strong".into(), duration: 4.0, text: "كن قوياً... وابقَ يقظاً.".into(), emotion: "calm".into(), camera: "hold".into(), gesture: "hold".into(), darkness: 0.45, card: "ابقَ يقظاً".into(), highlight: vec!["قوياً".into(), "يقظاً".into()], svg_scene: None },
        Scene { id: "14_good_night".into(), duration: 3.0, text: "تصبح على خير.".into(), emotion: "calm".into(), camera: "pull-out".into(), gesture: "low".into(), darkness: 0.86, card: "تصبح على خير".into(), highlight: vec!["على".into(), "خير".into()], svg_scene: None },
    ];
    Project {
        schema_version: 1,
        meta: ProjectMeta {
            title: "تذكير من غوثام".into(),
            created: String::new(),
            app: "batman-studio".into(),
        },
        video: VideoConfig { width: 720, height: 1280, fps: 30 },
        audio: None,
        background: BackgroundConfig {
            mode: "procedural".into(),
            asset: None,
            darkness: 0.35,
            rain: true,
            desk: false,
        },
        scenes,
        editor_mode: EditorMode::Timeline,
        frames: Vec::new(),
    }
}

#[cfg(any(test, feature = "test-util"))]
impl Scene {
    /// Minimal scene for unit tests (not part of the data model).
    pub fn default_for_test() -> Scene {
        Scene {
            id: "test".into(), duration: 1.0, text: String::new(),
            emotion: "serious".into(), camera: "wide".into(), gesture: "hold".into(),
            darkness: 0.0, card: String::new(), highlight: vec![], svg_scene: None,
        }
    }
}
