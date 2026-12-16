//! Emotion/gesture interpolation — port of evaluateTimeline()
//! (lines 654-692), including the last-20% crossfade with smoothstep,
//! the 4-second blink wave, breathing sine, and unknown-preset
//! fallbacks to serious/hold.

use crate::audio::lipsync::SpeechSource;
use crate::project::model::*;
use crate::timeline::scene::SceneSpan;
use crate::timeline::timing::{clamp, lerpf, Timeline};

#[derive(Debug, Clone, Copy, Default)]
pub struct EyeState {
    pub open: f32,
    pub brow: f32,
    pub arch: f32,
}

#[derive(Debug, Clone)]
pub struct FrameState {
    /// Index of the scene active at t; kept for the timeline UI and
    /// future scene-boundary reporting.
    #[allow(dead_code)]
    pub scene_index: usize,
    pub scene: Scene,
    pub local_t: f64,
    /// Total timeline duration; kept for progress reporting.
    #[allow(dead_code)]
    pub total_duration: f64,
    pub darkness: f32,
    pub card: String,
    pub breath: f32,
    pub head_tilt: f32,
    pub look_x: f32,
    pub look_y: f32,
    pub eye_l: EyeState,
    pub eye_r: EyeState,
    pub mouth_open: f32,
    pub curve: f32,
    pub teeth: f32,
    pub tear: f32,
    pub gesture: Gesture,
}

/// u*u*(3-2u) — the original's smoothstep (line 661).
pub fn smoothstep(u: f64) -> f64 { u * u * (3.0 - 2.0 * u) }

/// Blink cadence from the original (line 668): eyes shut for the last
/// 0.14 s of every 4 s wave. SVG `blink` layers (svgscene Phase S2)
/// reuse these constants so effect layers stay in sync with the
/// character's blink wave.
pub const BLINK_PERIOD: f64 = 4.0;
pub const BLINK_CLOSED_AT: f64 = 3.86;

fn spans_at(tl: &Timeline, t: f64) -> (usize, &SceneSpan, &SceneSpan) {
    let spans = &tl.spans;
    // Original: idx = max(0, findIndex(t in [start,end)); last scene if t >= total
    let mut idx = spans.iter().position(|s| t >= s.start && t < s.end).unwrap_or(0);
    if t >= tl.total_duration { idx = spans.len() - 1; }
    let cur = &spans[idx];
    let next = &spans[(idx + 1).min(spans.len() - 1)];
    (idx, cur, next)
}

pub fn evaluate(t: f64, tl: &Timeline, speech: &SpeechSource) -> FrameState {
    let (idx, cur, next) = spans_at(tl, t);
    let local_t = clamp((t - cur.start) / cur.dur.max(0.01), 0.0, 1.0);

    let u = if idx == tl.spans.len() - 1 { 0.0 } else { clamp((local_t - 0.80) / 0.20, 0.0, 1.0) };
    let e = smoothstep(u) as f32;

    let e0 = emotion_or_default(&cur.scene.emotion);
    let e1 = emotion_or_default(&next.scene.emotion);
    let g0 = gesture_or_default(&cur.scene.gesture);
    let g1 = gesture_or_default(&next.scene.gesture);

    let blink_wave: f32 = if (t % BLINK_PERIOD) > BLINK_CLOSED_AT { 0.03 } else { 1.0 };
    let card = if u < 0.5 { cur.scene.card.clone() } else { next.scene.card.clone() };

    FrameState {
        scene_index: idx,
        scene: cur.scene.clone(),
        local_t,
        total_duration: tl.total_duration,
        darkness: lerpf(cur.scene.darkness, next.scene.darkness, e),
        card,
        breath: (t * 2.0).sin() as f32,
        head_tilt: lerpf(e0.head_tilt, e1.head_tilt, e) + (t * 1.3).sin() as f32 * 1.1,
        look_x: lerpf(e0.look_x, e1.look_x, e),
        look_y: lerpf(e0.look_y, e1.look_y, e),
        eye_l: EyeState {
            open: lerpf(e0.eye_l.open, e1.eye_l.open, e) * blink_wave,
            brow: lerpf(e0.eye_l.brow, e1.eye_l.brow, e),
            arch: lerpf(e0.eye_l.arch, e1.eye_l.arch, e),
        },
        eye_r: EyeState {
            open: lerpf(e0.eye_r.open, e1.eye_r.open, e) * blink_wave,
            brow: lerpf(e0.eye_r.brow, e1.eye_r.brow, e),
            arch: lerpf(e0.eye_r.arch, e1.eye_r.arch, e),
        },
        mouth_open: speech.openness(t, &cur.scene, local_t),
        curve: lerpf(e0.curve, e1.curve, e),
        teeth: lerpf(e0.teeth, e1.teeth, e),
        tear: lerpf(e0.tear, e1.tear, e),
        gesture: Gesture {
            lx: lerpf(g0.lx, g1.lx, e),
            rx: lerpf(g0.rx, g1.rx, e),
            hy: lerpf(g0.hy, g1.hy, e),
            cy: lerpf(g0.cy, g1.cy, e),
            rot: lerpf(g0.rot, g1.rot, e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::model::default_project;

    fn tl() -> Timeline { Timeline::from_scenes(&default_project().scenes, None) }

    #[test]
    fn scene_lookup_boundaries() {
        let tl = tl();
        let s = evaluate(0.0, &tl, &SpeechSource::None);
        assert_eq!(s.scene_index, 0);
        // Python-verified: scene 8 (index 7) starts at 54.0
        let s = evaluate(54.0, &tl, &SpeechSource::None);
        assert_eq!(s.scene_index, 7);
        // t=107 is at/after the end: last scene per the original formula
        let s = evaluate(107.0, &tl, &SpeechSource::None);
        assert_eq!(s.scene_index, 13);
    }

    #[test]
    fn crossfade_last_20_percent() {
        let tl = tl();
        // Mid scene 1 (t=2.5): no crossfade; sad emotion values, darkness 0.65
        let mid = evaluate(2.5, &tl, &SpeechSource::None);
        assert!((mid.darkness - 0.65).abs() < 1e-4);
        assert!((mid.eye_l.open - 0.64).abs() < 1e-4);
        // t=4.75 is local 0.95 => u=0.75 => smoothstep(0.75)=0.84375
        let x = evaluate(4.75, &tl, &SpeechSource::None);
        let expected = 0.65 + (0.35 - 0.65) * 0.84375;
        assert!((x.darkness - expected as f32).abs() < 1e-4);
    }

    #[test]
    fn blink_wave_and_breath() {
        let tl = tl();
        // blink when (t%4)>3.86: t=3.9 -> open forced ~0.03 factor
        let s = evaluate(3.9, &tl, &SpeechSource::None);
        assert!((s.eye_l.open - 0.64 * 0.03).abs() < 1e-3);
        // breath = sin(t*2.0)
        let s2 = evaluate(0.0, &tl, &SpeechSource::None);
        assert!((s2.breath - 0.0).abs() < 1e-6);
    }

    #[test]
    fn procedural_mouth_fallback() {
        let tl = tl();
        // No audio: procedural sinusoid; scene 0 localT=0.1 -> mask=1
        let s = evaluate(0.5, &tl, &SpeechSource::None);
        let t = 0.5f64;
        let expected = (0.15 + 0.75 * (t * 10.5).sin().abs() * (t * 4.3).cos().abs()).clamp(0.0, 1.0);
        assert!((s.mouth_open as f64 - expected).abs() < 1e-4);
        // Pause mask: localT < 0.06 keeps openness tiny
        let s1 = evaluate(0.1, &tl, &SpeechSource::None);
        assert!(s1.mouth_open <= 0.9 * 0.08 + 0.15 + 1e-6);
        let s2 = evaluate(2.0, &tl, &SpeechSource::None);
        let t2 = 2.0f64;
        let expected2 = (0.15 + 0.75 * (t2 * 10.5).sin().abs() * (t2 * 4.3).cos().abs()).clamp(0.0, 1.0);
        assert!((s2.mouth_open as f64 - expected2).abs() < 1e-4);
    }
}
