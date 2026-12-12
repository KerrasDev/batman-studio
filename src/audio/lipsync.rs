//! Mouth openness source — port of getSpeechOpenness() (lines 360-368).
//!
//! NOTE (per project requirements): this is RMS-intensity-driven mouth
//! animation, NOT phoneme-accurate lip synchronization.

use crate::project::model::Scene;

/// Either a computed RMS envelope (from audio) or the no-audio
/// procedural fallback.
#[derive(Clone)]
pub enum SpeechSource {
    None,
    Envelope {
        env: Vec<f32>,
        sample_rate_hz: f64,
    },
}

impl SpeechSource {
    pub fn openness(&self, t: f64, scene: &Scene, local_t: f64) -> f32 {
        match self {
            SpeechSource::None => {
                if scene.emotion == "blink" {
                    return 0.04;
                }
                let pause_mask = if local_t < 0.06 || local_t > 0.90 { 0.08 } else { 1.0 };
                let v = (0.15 + 0.75 * (t * 10.5).sin().abs() * (t * 4.3).cos().abs()) * pause_mask;
                v.clamp(0.0, 1.0) as f32
            }
            SpeechSource::Envelope { env, sample_rate_hz } => {
                let idx = (t * sample_rate_hz).floor() as usize;
                let idx = idx.min(env.len().saturating_sub(1));
                env[idx]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_sampling_clamps() {
        let env = vec![0.1f32, 0.5, 0.9];
        let s = SpeechSource::Envelope { env, sample_rate_hz: 50.0 };
        assert!((s.openness(0.0, &Scene::default_for_test(), 0.5) - 0.1).abs() < 1e-6);
        assert!((s.openness(999.0, &Scene::default_for_test(), 0.5) - 0.9).abs() < 1e-6);
    }

    #[test]
    fn procedural_fallback_matches_formula() {
        let s = SpeechSource::None;
        let t: f64 = 2.0;
        let expected: f64 = (0.15 + 0.75 * (t * 10.5).sin().abs() * (t * 4.3).cos().abs()).clamp(0.0, 1.0);
        assert!((s.openness(t, &Scene::default_for_test(), 0.5) - expected as f32).abs() < 1e-6);
    }

    #[test]
    fn pause_mask_bounds_openness() {
        let s = SpeechSource::None;
        // local_t < 0.06: mask 0.08 keeps openness tiny even at sinusoid peak
        let v = s.openness(5.0, &Scene::default_for_test(), 0.01);
        assert!(v <= 0.9 * 0.08 + 0.012 + 1e-6);
    }
}
