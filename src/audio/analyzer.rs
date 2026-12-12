//! RMS envelope computation — port of computeRmsEnvelope() (lines 335-358).
//!
//! 50 Hz windows over channel 0: per-window RMS, normalize by global max
//! (floor 0.001), floor 0.04, gain 1.4, then asymmetric smoothing with
//! attack 0.55 / decay 0.28 (running value form).

/// Input: mono samples (channel 0) at `sample_rate`. Output envelope at `hz`.
pub fn compute_rms_envelope(samples: &[f32], sample_rate: u32, hz: u32) -> Vec<f32> {
    let step = ((sample_rate / hz) as usize).max(1);
    let n = (samples.len() + step - 1) / step;
    let mut env = vec![0f32; n];
    let mut max_val = 0.001f32;

    for (i, e) in env.iter_mut().enumerate() {
        let start = i * step;
        let end = (start + step).min(samples.len());
        if start >= end { continue; }
        let mut sum = 0f64;
        for &x in &samples[start..end] {
            sum += (x * x) as f64;
        }
        let rms = (sum / (end - start) as f64).sqrt() as f32;
        *e = rms;
        if rms > max_val { max_val = rms; }
    }

    let mut prev = 0f32;
    for e in env.iter_mut() {
        let norm = (((*e / max_val) - 0.04) * 1.4).clamp(0.0, 1.0);
        prev = if norm > prev {
            prev + (norm - prev) * 0.55
        } else {
            prev + (norm - prev) * 0.28
        };
        *e = prev;
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference values computed independently in Python on the same input.
    #[test]
    fn rms_matches_reference() {
        // 1 second of a 220 Hz sine at 44100 Hz, amplitude 0.5
        let sr = 44100u32;
        let samples: Vec<f32> = (0..sr as usize)
            .map(|i| (2.0 * std::f64::consts::PI * 220.0 * i as f64 / sr as f64).sin() as f32 * 0.5)
            .collect();
        let env = compute_rms_envelope(&samples, sr, 50);
        assert_eq!(env.len(), (44100.0f64 / 882.0).ceil() as usize); // 50
        // Window RMS of a 0.5-amplitude sine = 0.5/sqrt(2) = 0.3536
        // After normalization: (1 - 0.04)*1.4 -> 1.0 (clamped); then attack
        // smoothing: first value = 0.55; converges to 1.0.
        assert!((env[0] - 0.55).abs() < 1e-4, "env[0]={}", env[0]);
        assert!((env[49] - 1.0).abs() < 1e-4, "env[49]={}", env[49]);
        for v in &env[1..] { assert!(*v >= 0.0 && *v <= 1.0); }
    }

    #[test]
    fn silence_gives_zero() {
        let env = compute_rms_envelope(&[0f32; 8820], 44100, 50);
        assert!(env.iter().all(|v| *v == 0.0));
    }
}
