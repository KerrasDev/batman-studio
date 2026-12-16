//! WAV decoding via symphonia 0.5 → mono f32 samples + sample rate.

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use std::fs::File;

/// Decoded audio: channel-0 samples (matching the original's
/// computeRmsEnvelope input) plus the sample rate.
pub struct DecodedAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    /// Channel count as reported by the stream. Kept for the planned
    /// stereo handling (S6); the envelope uses channel 0 only, which
    /// is why nothing reads this today.
    #[allow(dead_code)]
    pub channels: usize,
    pub duration_secs: f64,
}

/// Decode a WAV file to mono f32 samples. Only channel 0 is kept for
/// envelope analysis, exactly as the original did
/// (`computeRmsEnvelope(buffer.getChannelData(0)`).
pub fn decode_wav(path: &std::path::Path) -> Result<DecodedAudio, String> {
    let file = File::open(path)
        .map_err(|e| format!("cannot open {}: {}", path.display(), e))?;
    let mss = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| format!("probe failed for {}: {}", path.display(), e))?;
    let mut format = probed.format;

    let track = format.tracks().iter()
        .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
        .ok_or_else(|| format!("no decodable audio track in {}", path.display()))?;
    let track_id = track.id;

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("decoder init failed: {}", e))?;

    let sample_rate = track.codec_params.sample_rate
        .ok_or_else(|| format!("missing sample rate in {}", path.display()))?;
    let channels = track.codec_params.channels
        .map(|c| c.count())
        .unwrap_or(1)
        .max(1);

    let mut samples: Vec<f32> = Vec::new();
    // One buffer sized for the whole stream; WAV gives us total frames.
    let total_frames = track.codec_params.n_frames
        .unwrap_or(0).max(4096) as u64;
    let mut buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(symphonia::core::errors::Error::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(symphonia::core::errors::Error::ResetRequired) => break,
            Err(e) => return Err(format!("decode error: {}", e)),
        };
        if packet.track_id() != track_id { continue; }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                let frames = decoded.frames() as u64;
                let need = frames * spec.channels.count() as u64;
                let have = buf.as_ref().map_or(0, |b| b.capacity() as u64);
                if buf.is_none() || need > have {
                    // symphonia Duration = u64 capacity in samples.
                    // Cover the largest packet seen (+ slack).
                    buf = Some(SampleBuffer::new(
                        (need + 44100).max(total_frames * 2),
                        spec,
                    ));
                }
                if let Some(b) = buf.as_mut() {
                    b.copy_interleaved_ref(decoded);
                    // channel 0 of each interleaved frame
                    for frame in b.samples().chunks(channels) {
                        samples.push(frame[0]);
                    }
                }
            }
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(format!("decode error: {}", e)),
        }
    }

    let duration_secs = samples.len() as f64 / sample_rate as f64;
    Ok(DecodedAudio { samples, sample_rate, channels, duration_secs })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal 16-bit PCM WAV writer for test fixtures.
    fn write_wav(path: &std::path::Path, samples: &[i16], rate: u32) {
        let mut data = Vec::new();
        for s in samples {
            data.extend_from_slice(&s.to_le_bytes());
        }
        let byte_len = data.len() as u32;
        let mut f = Vec::new();
        f.extend_from_slice(b"RIFF");
        f.extend_from_slice(&(36 + byte_len).to_le_bytes());
        f.extend_from_slice(b"WAVEfmt ");
        f.extend_from_slice(&16u32.to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes());  // PCM
        f.extend_from_slice(&1u16.to_le_bytes());  // mono
        f.extend_from_slice(&rate.to_le_bytes());
        f.extend_from_slice(&(rate * 2).to_le_bytes()); // byte rate
        f.extend_from_slice(&2u16.to_le_bytes());  // block align
        f.extend_from_slice(&16u16.to_le_bytes()); // bits
        f.extend_from_slice(b"data");
        f.extend_from_slice(&byte_len.to_le_bytes());
        f.extend_from_slice(&data);
        std::fs::write(path, f).unwrap();
    }

    #[test]
    fn decode_sine_wav() {
        let rate = 44100u32;
        let n = rate as usize / 2; // 0.5 s
        let samples: Vec<i16> = (0..n)
            .map(|i| ((2.0 * std::f64::consts::PI * 220.0 * i as f64 / rate as f64).sin() * 12000.0) as i16)
            .collect();
        let path = std::env::temp_dir().join("batman_test_sine.wav");
        write_wav(&path, &samples, rate);
        let decoded = decode_wav(&path).unwrap();
        assert_eq!(decoded.sample_rate, 44100);
        assert_eq!(decoded.channels, 1);
        assert_eq!(decoded.samples.len(), n);
        assert!((decoded.duration_secs - 0.5).abs() < 1e-6);
        // sample values near the written amplitude: 12000/32768 ~ 0.366
        let peak = decoded.samples.iter().fold(0f32, |a, v| a.max(v.abs()));
        assert!((peak - 0.366).abs() < 0.02, "peak={}", peak);
    }

    #[test]
    fn decode_error_on_garbage() {
        let path = std::env::temp_dir().join("batman_test_garbage.wav");
        std::fs::write(&path, b"not a wav file at all").unwrap();
        assert!(decode_wav(&path).is_err());
    }
}
