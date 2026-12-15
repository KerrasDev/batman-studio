//! Per-layer animation evaluation (Phase S2 of docs/SVG_EDITING_PLAN.md).
//!
//! Each top-level `<g>` of a scene SVG can carry `data-animate`,
//! `data-in` and `data-out`. This module evaluates those against the
//! timeline and produces the two primitives the compositor applies:
//! an opacity and a vertical offset, both in scene canvas units
//! (720x1280 space; the compositor scales them with the fit factor).
//!
//! Design constraints from the plan:
//! - reuse the shared easing (`transitions::smoothstep`) and the legacy
//!   blink constants (`BLINK_PERIOD` / `BLINK_CLOSED_AT`) so SVG effect
//!   layers stay in sync with the character's blink wave and the rest
//!   of the timeline;
//! - `data-in` / `data-out` are absolute seconds from the timeline
//!   start (the same clock `render_frame()` and the export pipeline
//!   use). When absent, the window defaults to the enclosing scene's
//!   span, clamped to it.
//!
//! Outside its window an animated layer is fully hidden (opacity 0);
//! static layers (`data-animate` absent or "none") ignore the window
//! and are always visible.

use super::{AnimKind, LayerSpec};
use crate::timeline::transitions::{smoothstep, BLINK_CLOSED_AT, BLINK_PERIOD};

/// How far a `slide-up` layer starts below its resting position (px).
pub const SLIDE_UP_PX: f32 = 80.0;
/// Fraction of the window a `slide-up` layer takes to settle.
pub const SLIDE_SETTLE: f64 = 0.4;
/// A `flash` layer pops on/off with this smoothstep ramp (seconds).
pub const FLASH_RAMP: f64 = 0.12;
/// `pulse` shares the legacy 4 s cadence (blink wave period).
pub const PULSE_PERIOD: f64 = 4.0;
/// `pulse` opacity oscillates between 1.0 and `1.0 - PULSE_DEPTH`.
pub const PULSE_DEPTH: f32 = 0.15;

/// Compositor state of one layer at time `t`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerAnim {
    /// 0.0 (hidden) .. 1.0 (fully visible).
    pub opacity: f32,
    /// Vertical offset in canvas units (positive = pushed down).
    /// `slide-up` starts at `SLIDE_UP_PX` and settles to 0.
    pub dy: f32,
}

impl LayerAnim {
    pub const HIDDEN: LayerAnim = LayerAnim { opacity: 0.0, dy: 0.0 };
    pub const VISIBLE: LayerAnim = LayerAnim { opacity: 1.0, dy: 0.0 };
}

/// Resolve the active window `[in, out]` for a layer, clamped to the
/// enclosing scene span. Unspecified bounds default to the scene's.
pub fn window(spec: &LayerSpec, scene_start: f64, scene_dur: f64) -> (f64, f64) {
    let scene_end = scene_start + scene_dur;
    let win_in = spec.in_t.unwrap_or(scene_start).max(scene_start);
    let win_out = spec.out_t.unwrap_or(scene_end).min(scene_end);
    (win_in, win_out)
}

/// Evaluate one layer's animation at absolute timeline time `t`.
pub fn eval(spec: &LayerSpec, t: f64, scene_start: f64, scene_dur: f64) -> LayerAnim {
    let kind = match spec.animate {
        // Static layers are always visible and unaffected by windows.
        None | Some(AnimKind::None) => return LayerAnim::VISIBLE,
        Some(k) => k,
    };

    let (win_in, win_out) = window(spec, scene_start, scene_dur);
    if win_out <= win_in || t < win_in || t > win_out {
        return LayerAnim::HIDDEN;
    }
    let len = (win_out - win_in).max(1e-6);
    let local = (t - win_in).clamp(0.0, len);

    match kind {
        AnimKind::None => LayerAnim::VISIBLE,

        // Symmetric smoothstep envelope: 0 at `in`, 1 at the midpoint,
        // 0 at `out` (the plan's acceptance test).
        AnimKind::Fade => {
            let u = envelope(local, len, len / 2.0);
            LayerAnim { opacity: smoothstep(u) as f32, dy: 0.0 }
        }

        // Visible for the whole window; rises SLIDE_UP_PX over the
        // first SLIDE_SETTLE fraction, then rests.
        AnimKind::SlideUp => {
            let u = (local / (len * SLIDE_SETTLE)).clamp(0.0, 1.0);
            let dy = SLIDE_UP_PX * (1.0 - smoothstep(u) as f32);
            LayerAnim { opacity: 1.0, dy }
        }

        // Hard pop: fast smoothstep ramps of FLASH_RAMP on both ends.
        AnimKind::Flash => {
            let up = (local / FLASH_RAMP).clamp(0.0, 1.0);
            let down = ((win_out - t) / FLASH_RAMP).clamp(0.0, 1.0);
            let u = up.min(down);
            LayerAnim { opacity: smoothstep(u) as f32, dy: 0.0 }
        }

        // In sync with the character's blink wave: hidden while the
        // eyes are shut ((t % 4.0) > 3.86), visible otherwise.
        AnimKind::Blink => {
            let opacity = if (t % BLINK_PERIOD) > BLINK_CLOSED_AT { 0.0 } else { 1.0 };
            LayerAnim { opacity, dy: 0.0 }
        }

        // Shares the legacy 4 s cadence; breathes between 1.0 and
        // 1.0 - PULSE_DEPTH, starting at full opacity on `data-in`.
        AnimKind::Pulse => {
            let phase = (local / PULSE_PERIOD) * std::f64::consts::TAU;
            let opacity = 1.0 - PULSE_DEPTH * (0.5 - 0.5 * phase.cos()) as f32;
            LayerAnim { opacity, dy: 0.0 }
        }
    }
}

/// Smoothstep envelope over the first `ramp` and last `ramp` seconds
/// of a window of length `len`; exactly 1.0 in the middle stretch.
fn envelope(local: f64, len: f64, ramp: f64) -> f64 {
    let up = (local / ramp).clamp(0.0, 1.0);
    let down = ((len - local) / ramp).clamp(0.0, 1.0);
    up.min(down)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(animate: AnimKind, in_t: Option<f64>, out_t: Option<f64>) -> LayerSpec {
        LayerSpec {
            slot: super::super::LayerSlot::Fx,
            animate: Some(animate),
            in_t,
            out_t,
        }
    }

    // --- window resolution and span clamping ---

    #[test]
    fn window_defaults_and_clamps_to_scene_span() {
        let s = spec(AnimKind::Fade, None, None);
        assert_eq!(window(&s, 10.0, 4.0), (10.0, 14.0));
        // data-in before the scene start clamps to the scene.
        let s = spec(AnimKind::Fade, Some(2.0), Some(20.0));
        assert_eq!(window(&s, 5.0, 9.0), (5.0, 14.0));
        // data-out beyond the scene end clamps too.
        let s = spec(AnimKind::Fade, Some(6.0), Some(99.0));
        assert_eq!(window(&s, 5.0, 9.0), (6.0, 14.0));
    }

    #[test]
    fn animated_layers_are_hidden_outside_their_window() {
        let s = spec(AnimKind::Fade, Some(2.0), Some(4.0));
        assert_eq!(eval(&s, 1.999, 0.0, 5.0), LayerAnim::HIDDEN);
        assert_eq!(eval(&s, 4.001, 0.0, 5.0), LayerAnim::HIDDEN);
    }

    #[test]
    fn static_layers_ignore_the_window() {
        let s = spec(AnimKind::None, Some(2.0), Some(4.0));
        assert_eq!(eval(&s, 100.0, 0.0, 5.0), LayerAnim::VISIBLE);
        let no_attr = LayerSpec {
            slot: super::super::LayerSlot::Background,
            animate: None,
            in_t: Some(2.0),
            out_t: Some(4.0),
        };
        assert_eq!(eval(&no_attr, 100.0, 0.0, 5.0), LayerAnim::VISIBLE);
    }

    // --- fade: the plan's 0/1/0 acceptance test ---

    #[test]
    fn fade_envelope_is_zero_one_zero() {
        let s = spec(AnimKind::Fade, Some(2.0), Some(4.0));
        assert_eq!(eval(&s, 2.0, 0.0, 5.0).opacity, 0.0);
        assert_eq!(eval(&s, 3.0, 0.0, 5.0).opacity, 1.0);
        assert_eq!(eval(&s, 4.0, 0.0, 5.0).opacity, 0.0);
    }

    #[test]
    fn fade_mid_ramp_matches_smoothstep() {
        let s = spec(AnimKind::Fade, Some(2.0), Some(4.0));
        // t=2.5: up-ramp u=0.5 -> smoothstep(0.5) = 0.5
        assert!((eval(&s, 2.5, 0.0, 5.0).opacity - 0.5).abs() < 1e-6);
    }

    // --- slide-up ---

    #[test]
    fn slide_up_starts_offset_and_settles() {
        let s = spec(AnimKind::SlideUp, Some(0.0), Some(5.0));
        assert_eq!(eval(&s, 0.0, 0.0, 5.0).dy, SLIDE_UP_PX);
        // Halfway through the settle (u=0.5): dy = 80 * (1 - 0.5)
        let half = eval(&s, 1.0, 0.0, 5.0).dy;
        assert!((half - SLIDE_UP_PX * 0.5).abs() < 1e-4, "dy={}", half);
        // Settled for the rest of the window.
        assert_eq!(eval(&s, 3.0, 0.0, 5.0).dy, 0.0);
        // Visible immediately (no fade).
        assert_eq!(eval(&s, 0.0, 0.0, 5.0).opacity, 1.0);
    }

    // --- flash ---

    #[test]
    fn flash_pops_with_short_ramps() {
        let s = spec(AnimKind::Flash, Some(2.0), Some(4.0));
        assert_eq!(eval(&s, 2.0, 0.0, 5.0).opacity, 0.0);
        // Fully on just after the ramp, and until just before `out`.
        assert_eq!(eval(&s, 2.12, 0.0, 5.0).opacity, 1.0);
        assert_eq!(eval(&s, 3.0, 0.0, 5.0).opacity, 1.0);
        assert_eq!(eval(&s, 4.0, 0.0, 5.0).opacity, 0.0);
    }

    // --- blink: legacy wave constants ---

    #[test]
    fn blink_reuses_the_legacy_blink_wave() {
        let s = spec(AnimKind::Blink, Some(0.0), Some(9.0));
        // Eyes shut when (t % 4.0) > 3.86.
        assert_eq!(eval(&s, 3.9, 0.0, 5.0).opacity, 0.0);
        assert_eq!(eval(&s, 7.99, 0.0, 9.0).opacity, 0.0);
        assert_eq!(eval(&s, 5.0, 0.0, 9.0).opacity, 1.0);
        assert_eq!(eval(&s, 1.0, 0.0, 9.0).opacity, 1.0);
    }

    // --- pulse ---

    #[test]
    fn pulse_breathes_between_one_and_one_minus_depth() {
        let s = spec(AnimKind::Pulse, Some(5.0), Some(14.0));
        assert_eq!(eval(&s, 5.0, 5.0, 9.0).opacity, 1.0);
        // Half a period in: cos(pi) = -1 -> the deepest dip.
        let dip = eval(&s, 7.0, 5.0, 9.0).opacity;
        assert!((dip - (1.0 - PULSE_DEPTH)).abs() < 1e-6, "dip={}", dip);
    }

    // --- constants tie into the real timeline (plan acceptance) ---

    #[test]
    fn scene8_window_comes_from_the_timeline() {
        use crate::project::model::default_project;
        use crate::timeline::timing::Timeline;
        let tl = Timeline::from_scenes(&default_project().scenes, None);
        assert_eq!(tl.total_duration, 107.0);
        // Scene 8 ("08_courage") starts at 54.0 (verified port constant).
        let span = tl.spans.iter().find(|s| s.scene.id == "08_courage").unwrap();
        assert_eq!(span.start, 54.0);
        // A no-bounds layer in scene 8 is active exactly on its span
        // (54..62); the flash ramps are 0.12 s, so sample past them.
        let s = spec(AnimKind::Flash, None, None);
        assert_eq!(eval(&s, 53.9, span.start, span.dur), LayerAnim::HIDDEN);
        assert_eq!(eval(&s, 54.2, span.start, span.dur).opacity, 1.0);
        assert_eq!(eval(&s, 61.8, span.start, span.dur).opacity, 1.0);
        assert_eq!(eval(&s, 62.0, span.start, span.dur), LayerAnim::HIDDEN);
    }
}
