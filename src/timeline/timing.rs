//! Duration-based authoritative timing.
//!
//! Port of getTimelineData() (lines 633-647): spans are built by
//! accumulating durations; when audio is loaded the whole timeline is
//! rescaled so it matches the audio duration exactly. Scene start/end
//! are always derived, never serialized (assessment §3.2).

use crate::project::model::Scene;
use super::scene::SceneSpan;

#[derive(Debug, Clone)]
pub struct Timeline {
    pub spans: Vec<SceneSpan>,
    pub total_duration: f64,
}

impl Timeline {
    /// Build from ordered durations. `audio_duration`, when Some,
    /// reproduces the original's rescale-to-audio behavior.
    pub fn from_scenes(scenes: &[Scene], audio_duration: Option<f64>) -> Timeline {
        let raw_total: f64 = scenes.iter().map(|s| s.duration).sum();
        let target_total = audio_duration.unwrap_or(raw_total);
        let scale = if raw_total > 0.0 { target_total / raw_total } else { 0.0 };

        let mut spans = Vec::with_capacity(scenes.len());
        let mut t = 0.0;
        for sc in scenes {
            let dur = sc.duration * scale;
            spans.push(SceneSpan { scene: sc.clone(), start: t, end: t + dur, dur });
            t += dur;
        }
        Timeline { spans, total_duration: target_total }
    }

    pub fn total_frames(&self, fps: u32) -> u64 {
        ((self.total_duration * fps as f64).round() as u64).max(1)
    }

    /// Port of frameToTime (lines 899-903).
    pub fn frame_to_time(&self, n: u64, fps: u32) -> f64 {
        clamp(n as f64 / fps as f64, 0.0, (self.total_duration - 1e-6).max(0.0))
    }
}

pub fn clamp(v: f64, a: f64, b: f64) -> f64 {
    if v < a { a } else if v > b { b } else { v }
}
/// Port-completeness helper (f32 mirror of clamp); reserved for
/// renderer call sites planned in S4/S6.
#[allow(dead_code)]
pub fn clampf(v: f32, a: f32, b: f32) -> f32 {
    if v < a { a } else if v > b { b } else { v }
}
/// Port-completeness helper (f64 mirror of lerpf).
#[allow(dead_code)]
pub fn lerp(a: f64, b: f64, t: f64) -> f64 { a + (b - a) * t }
pub fn lerpf(a: f32, b: f32, t: f32) -> f32 { a + (b - a) * t }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::model::default_project;

    #[test]
    fn no_audio_totals_and_boundaries() {
        let p = default_project();
        let tl = Timeline::from_scenes(&p.scenes, None);
        assert!((tl.total_duration - 107.0).abs() < 1e-9);
        // Verified accumulation from Python: scene 8 starts at 54.0, scene 14 ends at 107.0
        assert!((tl.spans[7].start - 54.0).abs() < 1e-9);
        assert!((tl.spans[13].end - 107.0).abs() < 1e-9);
    }

    #[test]
    fn audio_rescale_matches_original() {
        let p = default_project();
        let tl = Timeline::from_scenes(&p.scenes, Some(96.3));
        assert!((tl.total_duration - 96.3).abs() < 1e-9);
        let scale = 96.3 / 107.0;
        assert!((tl.spans[0].dur - 5.0 * scale).abs() < 1e-9);
        assert!((tl.spans[1].start - 5.0 * scale).abs() < 1e-9);
    }

    #[test]
    fn total_frames_fps_table() {
        // Verified frame counts: 24->2568, 30->3210, 60->6420
        let p = default_project();
        let tl = Timeline::from_scenes(&p.scenes, None);
        assert_eq!(tl.total_frames(24), 2568);
        assert_eq!(tl.total_frames(30), 3210);
        assert_eq!(tl.total_frames(60), 6420);
    }

    #[test]
    fn frame_to_time_clamped() {
        let p = default_project();
        let tl = Timeline::from_scenes(&p.scenes, None);
        assert_eq!(tl.frame_to_time(30, 30), 1.0);
        assert!(tl.frame_to_time(99999, 30) < 107.0);
        assert!(tl.frame_to_time(99999, 30) >= 106.0);
    }

    #[test]
    fn clamp_and_lerp_helpers() {
        assert_eq!(clamp(2.0, 0.0, 1.0), 1.0);
        assert_eq!(clampf(5.0, 0.0, 1.0), 1.0);
        assert_eq!(clampf(-1.0, 0.0, 1.0), 0.0);
        assert!((lerp(0.0, 10.0, 0.25) - 2.5).abs() < 1e-12);
        assert!((lerpf(1.0, 3.0, 0.5) - 2.0).abs() < 1e-6);
    }
}
