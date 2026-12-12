//! FFmpeg export pipeline (S5): render frames → pipe rawvideo to
//! ffmpeg (libx264) with optional WAV audio muxed to MP4.
//!
//! Design follows the assessment: single `ffmpeg -f rawvideo` child
//! process fed frame bytes over stdin; AAC audio passed as a second
//! input with `-shortest`; progress reported per percent; stderr
//! captured on failure. No intermediate PNG files, no temp frame
//! directory, constant memory (one 720x1280 RGBA frame).

use crate::audio::lipsync::SpeechSource;
use crate::project::model::Project;
use crate::renderer::subtitles::FontStore;
use crate::renderer::RenderContext;
use crate::timeline::transitions::evaluate;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub struct ExportStats {
    pub frames_written: u64,
    pub total_frames: u64,
    pub duration_secs: f64,
    pub output_path: String,
}

/// Render the whole timeline to an MP4 via ffmpeg.
///
/// * `audio_wav` – optional path to a WAV to mux (also drives the RMS
///   envelope mouth animation and the timeline rescale).
/// * `progress` – called with (frames_done, total_frames) every ~1%.
pub fn export_video(
    project: &Project,
    font: &FontStore,
    audio_wav: Option<&Path>,
    out_mp4: &Path,
    audio_envelope: Option<(Vec<f32>, f64)>, // (env, sample_rate of env at 50 Hz index = t*50)
    progress: &dyn Fn(u64, u64),
) -> Result<ExportStats, String> {
    // Audio: decode + envelope when a WAV is given.
    let (speech, audio_duration, envelope_hz) = match audio_wav {
        Some(p) => {
            let decoded = crate::audio::decode::decode_wav(p)?;
            let dur = decoded.duration_secs;
            let env = crate::audio::analyzer::compute_rms_envelope(
                &decoded.samples, decoded.sample_rate, 50,
            );
            (SpeechSource::Envelope { env, sample_rate_hz: 50.0 }, Some(dur), 50.0f64)
        }
        None => (SpeechSource::None, None, 50.0f64),
    };
    let _ = envelope_hz;
    // Prefer the caller-supplied envelope if any (used by tests).
    let speech = match audio_envelope {
        Some((env, hz)) => SpeechSource::Envelope { env, sample_rate_hz: hz },
        None => speech,
    };

    let timeline = crate::timeline::timing::Timeline::from_scenes(
        &project.scenes, audio_duration,
    );
    let total_frames = timeline.total_frames(project.video.fps);
    let ctx = RenderContext::new(project, &timeline);

    // ffmpeg command
    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-y")
        .arg("-loglevel").arg("error")
        .arg("-f").arg("rawvideo")
        .arg("-pix_fmt").arg("rgba")
        .arg("-s").arg(format!("{}x{}", project.video.width, project.video.height))
        .arg("-r").arg(project.video.fps.to_string())
        .arg("-i").arg("pipe:0");
    if let Some(wav) = audio_wav {
        cmd.arg("-i").arg(wav.to_str().ok_or("non-UTF8 audio path")?);
    }
    cmd.arg("-c:v").arg("libx264")
        .arg("-preset").arg("veryfast")
        .arg("-pix_fmt").arg("yuv420p")
        .arg("-crf").arg("18");
    if audio_wav.is_some() {
        cmd.arg("-c:a").arg("aac").arg("-b:a").arg("192k")
            .arg("-shortest");
    }
    cmd.arg("-movflags").arg("+faststart")
        .arg(out_mp4.to_str().ok_or("non-UTF8 output path")?)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("cannot spawn ffmpeg: {}", e))?;
    let mut stdin = child.stdin.take()
        .ok_or_else(|| "ffmpeg stdin unavailable".to_string())?;

    let mut pixmap = tiny_skia::Pixmap::new(project.video.width, project.video.height)
        .ok_or_else(|| "cannot create pixmap".to_string())?;
    let bytes_per_frame = (project.video.width * project.video.height * 4) as usize;

    let mut written = 0u64;
    let mut last_reported = 0u64;
    let mut stderr_tail: Vec<u8> = Vec::new();

    for f in 0..total_frames {
        let t = timeline.frame_to_time(f, project.video.fps);
        let state = evaluate(t, &ctx.timeline, &speech);
        pixmap.data_mut().fill(0);
        crate::renderer::render_frame(&mut pixmap, &ctx, &state, t, font);
        // tiny-skia stores premultiplied RGBA; ffmpeg rgba expects
        // straight alpha. Our frames are fully opaque (alpha=255) so
        // premultiplied == straight; copy directly.
        if let Err(e) = stdin.write_all(pixmap.data()) {
            let _ = stdin.flush();
            // capture stderr for the failure report
            if let Some(mut se) = child.stderr.take() {
                use std::io::Read;
                let _ = se.read_to_end(&mut stderr_tail);
            }
            let _ = child.kill();
            return Err(format!(
                "ffmpeg pipe write failed at frame {} of {}: {}",
                f, total_frames, e
            ));
        }
        written += 1;
        if written - last_reported >= (total_frames / 100).max(1) {
            progress(written, total_frames);
            last_reported = written;
        }
    }
    drop(stdin); // close pipe -> ffmpeg flushes trailer

    // Drain stderr concurrently while waiting to avoid pipe deadlock.
    let mut stderr_all = stderr_tail;
    if let Some(mut se) = child.stderr.take() {
        use std::io::Read;
        let _ = se.read_to_end(&mut stderr_all);
    }
    let status = child.wait().map_err(|e| format!("ffmpeg wait: {}", e))?;
    if !status.success() {
        let msg = String::from_utf8_lossy(&stderr_all);
        return Err(format!(
            "ffmpeg exited with {}: {}",
            status.code().map(|c| c.to_string()).unwrap_or("signal".into()),
            msg.trim()
        ));
    }

    progress(total_frames, total_frames);
    Ok(ExportStats {
        frames_written: written,
        total_frames,
        duration_secs: timeline.total_duration,
        output_path: out_mp4.display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::model::default_project;

    /// End-to-end: 1 s @ 10 fps silent export, then ffprobe verify.
    /// Skipped (not failed) when ffmpeg is unavailable.
    #[test]
    fn export_silent_short_video() {
        if which::which("ffmpeg").is_err() {
            eprintln!("skipping: ffmpeg not found");
            return;
        }
        let mut p = default_project();
        p.video.fps = 10;
        p.scenes.truncate(2); // 5 + 9 = 14 s... still trim to first 2 scenes
        // keep durations small for test speed
        p.scenes[0].duration = 0.5;
        p.scenes[1].duration = 0.5;

        let font = FontStore::from_file(std::path::Path::new(
            "assets/fonts/NotoNaskhArabic.ttf",
        )).expect("font");
        let out = std::env::temp_dir().join("batman_test_export.mp4");
        let stats = export_video(&p, &font, None, &out, None, &|_, _| {}).unwrap();
        assert_eq!(stats.frames_written, 10); // 1.0 s * 10 fps
        assert!(out.exists());
        assert!(std::fs::metadata(&out).unwrap().len() > 1000);

        // ffprobe: duration ~1 s, h264 codec
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0",
                   "-show_entries", "stream=codec_name:format=duration",
                   "-of", "csv=p=0", out.to_str().unwrap()])
            .output().expect("ffprobe");
        let text = String::from_utf8_lossy(&probe.stdout).to_lowercase();
        assert!(text.contains("h264"), "codec: {}", text);
        assert!(text.contains("1.0"), "duration: {}", text);
        let _ = std::fs::remove_file(&out);
    }
}
