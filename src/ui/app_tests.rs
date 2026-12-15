//! Tests for the studio shell (`src/ui/app.rs`).
//!
//! Loaded via `#[cfg(test)] #[path = "app_tests.rs"] mod tests;` in
//! app.rs — the shell source grew past the API-push size limit, so the
//! test module lives in its own file (the only structural deviation
//! from the original commit; every test is byte-identical).

    use super::*;
    use crate::project::model::default_project;

    fn app_with_font() -> StudioApp {
        let font = FontStore::from_file(std::path::Path::new(
            "assets/fonts/NotoNaskhArabic.ttf",
        ))
        .expect("test font");
        StudioApp::new(default_project(), None, font)
    }

    /// The stage render path must produce real content (not a blank
    /// canvas) at several points across the timeline.
    #[test]
    fn stage_render_produces_content() {
        let app = app_with_font();
        let total = app.timeline.total_duration;
        assert!(total > 0.0);
        for t in [0.5, total * 0.5, total - 0.5] {
            let pixmap = app.render_project_frame(t);
            assert_eq!(
                (pixmap.width(), pixmap.height()),
                (
                    app.project.video.width,
                    app.project.video.height
                )
            );
            let non_transparent =
                pixmap.data().chunks_exact(4).filter(|p| p[3] > 0).count();
            // Fully rendered frame: nearly every pixel is opaque.
            assert!(
                non_transparent as f32
                    / (pixmap.width() * pixmap.height()) as f32
                    > 0.99,
                "frame at t={t} has transparent holes"
            );
        }
    }

    /// Playhead clamping: preview times outside [0, total] must clamp.
    #[test]
    fn preview_time_clamps_to_timeline() {
        let mut app = app_with_font();
        app.playhead = -5.0;
        let t_neg = app.playhead.clamp(0.0, app.timeline.total_duration);
        assert_eq!(t_neg, 0.0);
        app.playhead = app.timeline.total_duration + 42.0;
        let t_over = app.playhead.clamp(0.0, app.timeline.total_duration);
        assert!((t_over - app.timeline.total_duration).abs() < 1e-9);
    }

    /// Playback state machine (P2): toggling advances with wall-clock
    /// time, stops at the end, and restarts from 0 when re-played.
    #[test]
    fn playback_advances_and_stops_at_end() {
        let mut app = app_with_font();
        let ctx = egui::Context::default();
        app.toggle_play(&ctx);
        assert!(app.playing);
        assert_eq!(app.playhead, 0.0);

        let mut now = 0.0;
        for _ in 0..100_000 {
            app.advance_playback(&ctx, now);
            now += 0.1; // 10 Hz simulated repaints
            if !app.playing {
                break;
            }
        }
        assert!(!app.playing, "playback must stop at the end");
        assert!((app.playhead - app.timeline.total_duration).abs() < 1e-9);

        // Replaying from the end restarts at 0.
        app.toggle_play(&ctx);
        assert!(app.playing);
        assert_eq!(app.playhead, 0.0);
    }

    /// Pause then advance: playhead must not move while paused, even
    /// though the UI clock keeps ticking.
    #[test]
    fn paused_playhead_does_not_advance() {
        let mut app = app_with_font();
        let ctx = egui::Context::default();
        app.playhead = 10.0;
        app.advance_playback(&ctx, 5.0);
        app.advance_playback(&ctx, 5.5);
        assert!(!app.playing);
        assert_eq!(app.playhead, 10.0);
    }

    /// Editing pipeline (P3): a duration edit rebuilds the timeline,
    /// bumps the revision, drops the worker and pauses playback; undo
    /// restores the pre-edit state; redo re-applies it.
    #[test]
    fn edit_rebuilds_timeline_and_undo_redo_roundtrip() {
        let mut app = app_with_font();
        let total_before = app.timeline.total_duration;
        let i = 0;
        let old_dur = app.project.scenes[i].duration;

        // Simulate the DragValue commit path from the Inspector.
        app.push_undo_debounced("duration");
        Arc::make_mut(&mut app.project).scenes[i].duration = old_dur + 3.0;
        app.after_edit();

        assert_eq!(app.revision, 1);
        assert!(!app.playing, "editing must pause playback");
        assert!(app.worker.is_none(), "stale worker must be dropped");
        assert!(
            (app.timeline.total_duration - (total_before + 3.0)).abs() < 1e-9,
            "timeline must rebuild after an edit"
        );

        // Undo restores the pre-edit project and timeline.
        app.undo();
        assert!((app.project.scenes[i].duration - old_dur).abs() < 1e-9);
        assert!((app.timeline.total_duration - total_before).abs() < 1e-9);
        assert_eq!(app.revision, 2);

        // Redo re-applies the edit.
        app.redo();
        assert!((app.project.scenes[i].duration - (old_dur + 3.0)).abs() < 1e-9);
        assert_eq!(app.revision, 3);
    }

    /// Continuous edits with the same tag inside the burst window
    /// coalesce into ONE undo entry; a new tag starts a new one.
    #[test]
    fn undo_burst_coalescing() {
        let mut app = app_with_font();
        let i = 1;
        // Simulate 3 quick drag frames of the same edit (same tag).
        for delta in [0.5, 0.5, 0.5] {
            app.push_undo_debounced("duration");
            Arc::make_mut(&mut app.project).scenes[i].duration += delta;
            app.after_edit();
        }
        // Real time between the calls is microseconds — all one burst.
        assert_eq!(app.undo_stack.len(), 1);

        // A different tag starts a fresh undo entry.
        app.push_undo_debounced("emotion");
        assert_eq!(app.undo_stack.len(), 2);

        // One undo returns to the pre-burst project.
        let pre_burst = app.undo_stack.last().unwrap().clone();
        app.undo();
        assert_eq!(*app.project, pre_burst);
        app.undo();
        app.undo();
        assert!(app.undo_stack.is_empty());
    }

    /// Undo/redo stacks are capped so a long editing session cannot
    /// grow memory without bound.
    #[test]
    fn undo_stack_is_capped() {
        let mut app = app_with_font();
        for k in 0..(UNDO_LIMIT + 10) {
            app.push_undo_debounced(&format!("edit-{k}"));
        }
        assert_eq!(app.undo_stack.len(), UNDO_LIMIT);
    }

    // ---------------- file I/O (P4) ----------------

    /// Temp workspace for save/open round-trip tests.
    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("batman-p4-{}-{}", tag, std::process::id()));
        std::fs::create_dir_all(&d).expect("create temp dir");
        d
    }

    /// Save → open round-trip: an Inspector edit must survive the JSON
    /// file, and opening must reset the session state cleanly.
    #[test]
    fn save_open_round_trip() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("project.json");

        let mut app = app_with_font();
        // Edit a scene so the file differs from the default project.
        let i = 2;
        app.push_undo_debounced("duration");
        let new_dur = app.project.scenes[i].duration + 1.5;
        Arc::make_mut(&mut app.project).scenes[i].duration = new_dur;
        app.after_edit();
        app.push_undo_debounced("camera");
        Arc::make_mut(&mut app.project).scenes[i].camera = "pull-out".into();
        app.after_edit();
        assert!(app.dirty);

        app.save_project_to(&path).expect("save");
        assert!(!app.dirty);
        assert!(path.exists());

        let mut reopened = app_with_font();
        reopened.load_project_from(&path).expect("open");
        assert!((reopened.project.scenes[i].duration - new_dur).abs() < 1e-9);
        assert_eq!(reopened.project.scenes[i].camera, "pull-out");
        // Session state must be reset by set_project.
        assert!(reopened.selected_scene.is_none());
        assert!(reopened.undo_stack.is_empty() && reopened.redo_stack.is_empty());
        assert_eq!(reopened.playhead, 0.0);
        assert!(!reopened.playing);
        assert!(!reopened.dirty);
        assert_eq!(
            reopened.project_dir.as_deref(),
            Some(dir.as_path()),
            "opening must remember the project directory"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Save without a project directory must NOT silently write
    /// anywhere; with a directory it writes <dir>/project.json.
    #[test]
    fn save_current_uses_project_dir() {
        let dir = temp_dir("savecurrent");
        let mut app = app_with_font();
        app.project_dir = Some(dir.clone());
        app.has_dir = true;
        app.save_current();
        assert!(dir.join("project.json").exists());
        assert!(!app.dirty);

        // The saved file must load back as a valid project.
        let project = serializer::open_project(&dir.join("project.json")).expect("reopen");
        assert_eq!(project.scenes.len(), app.project.scenes.len());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Opening a missing or invalid file reports an error and leaves
    /// the current project untouched.
    #[test]
    fn open_failure_keeps_current_project() {
        let mut app = app_with_font();
        let before = app.project.clone();
        let res = app.load_project_from(Path::new("/nonexistent/project.json"));
        assert!(res.is_err());
        assert_eq!(*app.project, *before);
        // A corrupt file must fail too.
        let dir = temp_dir("badfile");
        let path = dir.join("project.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(app.load_project_from(&path).is_err());
        assert_eq!(*app.project, *before);
        std::fs::remove_dir_all(&dir).ok();
    }


    /// Write a small mono PCM16 WAV: loud sine for the first half of
    /// the duration, near-silent for the second (non-trivial envelope).
    fn write_test_wav(path: &Path, dur_secs: f32, rate: u32) {
        use std::io::Write;
        let n = (dur_secs * rate as f32) as usize;
        let mut data = Vec::with_capacity(n * 2);
        for i in 0..n {
            let t = i as f32 / rate as f32;
            let amp = if t < dur_secs / 2.0 { 0.9f32 } else { 0.05 };
            let v = amp * (2.0 * std::f32::consts::PI * 220.0 * t).sin();
            let s = (v * 32767.0) as i16;
            data.extend_from_slice(&s.to_le_bytes());
        }
        let mut f = std::fs::File::create(path).expect("create wav");
        f.write_all(b"RIFF").unwrap();
        f.write_all(&(36 + data.len() as u32).to_le_bytes()).unwrap();
        f.write_all(b"WAVEfmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
        f.write_all(&1u16.to_le_bytes()).unwrap(); // mono
        f.write_all(&rate.to_le_bytes()).unwrap();
        f.write_all(&(rate * 2).to_le_bytes()).unwrap();
        f.write_all(&2u16.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        f.write_all(&data).unwrap();
    }

    /// Loading a WAV must drive the RMS envelope into the speech
    /// source, rescale the timeline to the audio duration, mark the
    /// project dirty and record the audio in the project model.
    #[test]
    fn audio_load_rescales_timeline_and_drives_lipsync() {
        let dir = temp_dir("audio");
        let wav = dir.join("voice.wav");
        write_test_wav(&wav, 4.0, 8000);

        let mut app = app_with_font();
        app.project_dir = Some(dir.clone());
        app.load_audio_from(&wav).expect("load audio");

        assert_eq!(app.audio_duration, Some(4.0));
        assert!(
            (app.timeline.total_duration - 4.0).abs() < 1e-6,
            "timeline must rescale to the audio duration"
        );
        assert!(app.dirty);
        assert!(matches!(app.speech, SpeechSource::Envelope { .. }));
        let audio = app.project.audio.as_ref().expect("audio recorded");
        assert_eq!(audio.file, "voice.wav");
        assert!(audio.analyzed);

        // The envelope must actually reach the renderer: same timeline
        // mapping (both apps at 4.0 s total), different mouth pixels.
        let mut control = app_with_font();
        control.audio_duration = Some(4.0);
        control.rebuild_timeline();
        let pm_audio = app.render_project_frame(2.0);
        let pm_none = control.render_project_frame(2.0);
        let diff = pm_audio
            .data()
            .iter()
            .zip(pm_none.data().iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(diff > 0, "envelope must change the rendered mouth");

        // Clearing audio restores the scene-duration timeline.
        app.clear_audio();
        assert!(matches!(app.speech, SpeechSource::None));
        assert!(app.project.audio.is_none());
        assert!(
            (app.timeline.total_duration
                - app.project.scenes.iter().map(|s| s.duration).sum::<f64>())
                .abs()
                < 1e-9
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The saved audio config must survive a project reload: opening
    /// the project re-resolves voice.wav and rebuilds the envelope.
    #[test]
    fn audio_config_survives_project_reload() {
        let dir = temp_dir("audioreload");
        let wav = dir.join("voice.wav");
        write_test_wav(&wav, 3.5, 8000);

        let mut app = app_with_font();
        app.project_dir = Some(dir.clone());
        app.load_audio_from(&wav).expect("load audio");
        let path = dir.join("project.json");
        app.save_project_to(&path).expect("save");

        let mut reopened = app_with_font();
        reopened.load_project_from(&path).expect("open");
        assert!(
            matches!(reopened.speech, SpeechSource::Envelope { .. }),
            "audio config must rebuild the envelope on open"
        );
        assert_eq!(reopened.audio_duration, Some(3.5));
        assert!((reopened.timeline.total_duration - 3.5).abs() < 1e-6);
        assert_eq!(reopened.project.audio.as_ref().unwrap().file, "voice.wav");

        // A project whose audio file is missing must still open.
        std::fs::remove_file(&wav).ok();
        let mut missing = app_with_font();
        missing.load_project_from(&path).expect("open");
        assert!(matches!(missing.speech, SpeechSource::None));
        assert!(missing.audio_duration.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---------------- export (P6) ----------------

    /// End-to-end GUI export: shrink the project to a few frames, load
    /// audio, export through the background-thread path, then verify
    /// the MP4 with ffprobe (video + audio streams, rescaled duration).
    #[test]
    fn gui_export_writes_valid_mp4_with_audio() {
        let dir = temp_dir("export");
        let wav = dir.join("voice.wav");
        write_test_wav(&wav, 1.0, 8000);

        let mut app = app_with_font();
        app.project_dir = Some(dir.clone());
        // Tiny render target: one 0.4 s scene at 240x426 @30fps with a
        // 1.0 s WAV → 30 rescaled frames (a real ffmpeg run; the full
        // 720x1280/107 s project would take minutes here).
        {
            let p = Arc::make_mut(&mut app.project);
            p.video.width = 240;
            p.video.height = 426;
            p.scenes.truncate(1);
            p.scenes[0].duration = 0.4;
            p.meta.title = "P6 Test".into();
        }
        app.load_audio_from(&wav).expect("load audio");

        let out = dir.join("out.mp4");
        app.start_export(out.clone());
        assert!(app.exporting(), "export job must be running");

        // Poll the UI-side state machine until done (~60 s budget).
        let mut saw_progress = false;
        for _ in 0..6000 {
            app.poll_export();
            if app.export_progress.1 > 0 && app.export_progress.0 > 0 {
                saw_progress = true;
            }
            if !app.exporting() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!app.exporting(), "export did not finish within 60 s");
        assert!(saw_progress, "no progress events reached the UI");
        assert!(out.exists(), "no MP4 written");
        assert!(std::fs::metadata(&out).unwrap().len() > 10_000, "MP4 too small");

        // ffprobe: both streams present, duration rescaled to the audio.
        let probe = |args: &[&str]| -> String {
            let o = std::process::Command::new("ffprobe")
                .args(args)
                .arg(&out)
                .output()
                .expect("run ffprobe");
            String::from_utf8_lossy(&o.stdout).into_owned()
        };
        let streams = probe(&["-v", "error", "-show_entries", "stream=codec_type", "-of", "csv=p=0"]);
        assert!(streams.contains("video"), "no video stream: {streams}");
        assert!(streams.contains("audio"), "no audio stream: {streams}");
        let dur_str = probe(&["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"]);
        let dur: f64 = dur_str.trim().parse().expect("format duration");
        assert!(
            (dur - 1.0).abs() < 0.35,
            "duration {dur} not rescaled to the 1.0 s audio"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Exporting without audio works too (silent MP4, scene durations).
    #[test]
    fn gui_export_without_audio_is_silent() {
        let dir = temp_dir("exportsilent");

        let mut app = app_with_font();
        {
            let p = Arc::make_mut(&mut app.project);
            p.video.width = 240;
            p.video.height = 426;
            p.scenes.truncate(1);
            p.scenes[0].duration = 0.2;
        }
        let out = dir.join("silent.mp4");
        app.start_export(out.clone());

        for _ in 0..6000 {
            app.poll_export();
            if !app.exporting() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!app.exporting(), "export did not finish within 60 s");
        assert!(out.exists() && std::fs::metadata(&out).unwrap().len() > 10_000);
        let streams = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "stream=codec_type", "-of", "csv=p=0"])
            .arg(&out)
            .output()
            .expect("run ffprobe");
        let s = String::from_utf8_lossy(&streams.stdout);
        assert!(s.contains("video") && !s.contains("audio"), "streams: {s}");

        std::fs::remove_dir_all(&dir).ok();
    }

    // ---------------- S3: SVG scene integration + live reload ----------------

    /// Build a project dir with project.json + one SVG scene, and open
    /// it through the normal load path.
    fn app_with_svg_project(svg_body: &str, dir_name: &str) -> (StudioApp, PathBuf) {
        let dir = std::env::temp_dir().join(format!("batman_s3_app_{}_{dir_name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("scene01.svg"), format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 720 1280\">\n{svg_body}\n</svg>\n"
        )).unwrap();
        let mut project = default_project();
        project.scenes[0].svg_scene = Some("scene01.svg".into());
        serializer::save_project_json(&project, &dir.join("project.json")).unwrap();
        let mut app = app_with_font();
        app.load_project_from(&dir.join("project.json")).expect("open project");
        (app, dir)
    }

    #[test]
    fn svg_scene_registry_loads_from_project() {
        let (app, dir) = app_with_svg_project(
            "<g data-layer=\"background\"><rect width=\"720\" height=\"1280\" fill=\"#ff00ff\"/></g>",
            "ok");
        let registry = app.svg_scenes.read().unwrap();
        assert!(registry.contains_key("01_tired"), "scene must be registered");
        assert!(app.svg_errors.is_empty(), "no errors expected: {:?}", app.svg_errors);
        drop(registry);

        // The registered SVG must reach the frame: magenta survives the
        // 0.65 vignette (red high, green ~0); the legacy sky is dark.
        let pm = app.render_project_frame(1.0);
        let px = pm.pixel(360, 100).unwrap();
        assert!(px.red() > 50, "svg background must render: {:?}", px);
        assert!(px.green() < 10, "svg background must render: {:?}", px);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn broken_svg_scene_reports_errors_and_keeps_legacy_render() {
        // Contract violations on line 2: wrong viewBox + bad data-layer.
        let (app, dir) = app_with_svg_project(
            "<g data-layer=\"wrong\"><rect width=\"10\" height=\"10\"/></g>",
            "bad");
        assert_eq!(app.svg_errors.len(), 1, "one load error expected");
        assert_eq!(app.svg_errors[0].scene_id, "01_tired");
        assert!(app.svg_errors[0].message.contains("line 2"),
            "panel data must carry file:line: {}", app.svg_errors[0].message);
        // Registry is empty for that scene; rendering falls back to the
        // procedural background without panicking.
        assert!(!app.svg_scenes.read().unwrap().contains_key("01_tired"));
        let pm = app.render_project_frame(1.0);
        let px = pm.pixel(100, 4).unwrap();
        assert_eq!((px.red(), px.green(), px.blue()), (7, 10, 20), "legacy fallback expected");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn watcher_live_reload_updates_the_registry() {
        let (mut app, dir) = app_with_svg_project(
            "<g data-layer=\"background\"><rect width=\"720\" height=\"1280\" fill=\"#ff00ff\"/></g>",
            "live");
        let scene_path = dir.join("scene01.svg");
        let ctx = egui::Context::default();
        let rev_before = app.revision;

        // Save in an "editor": rewrite + bumped mtime (deterministic
        // even on coarse-mtime filesystems).
        std::fs::write(&scene_path, format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 720 1280\">\n<g data-layer=\"background\"><rect width=\"720\" height=\"1280\" fill=\"#00ff00\"/></g>\n</svg>\n"
        )).unwrap();
        std::fs::File::open(&scene_path).unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();

        app.poll_svg_changes(&ctx);
        assert!(app.revision > rev_before, "reload must bump the revision");
        assert!(app.svg_errors.is_empty());
        // The reloaded scene renders lime (green survives, red ~0).
        let pm = app.render_project_frame(1.0);
        let px = pm.pixel(360, 100).unwrap();
        assert!(px.green() > 50, "reloaded scene must render: {:?}", px);
        assert!(px.red() < 10, "reloaded scene must render: {:?}", px);
        // The watcher re-armed: a second poll is a no-op.
        let rev = app.revision;
        app.poll_svg_changes(&ctx);
        assert_eq!(app.revision, rev);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reloaded_project_swaps_the_registry() {
        // Opening another project without svgScene clears the registry.
        let (mut app, dir) = app_with_svg_project(
            "<g data-layer=\"background\"><rect width=\"720\" height=\"1280\" fill=\"#ff00ff\"/></g>",
            "swap");
        assert!(app.svg_scenes.read().unwrap().contains_key("01_tired"));
        let other = std::env::temp_dir().join(format!("batman_s3_app_plain_{}", std::process::id()));
        std::fs::create_dir_all(&other).unwrap();
        serializer::save_project_json(&default_project(), &other.join("project.json")).unwrap();
        app.load_project_from(&other.join("project.json")).unwrap();
        assert!(app.svg_scenes.read().unwrap().is_empty(), "registry must reset on project switch");
        assert!(app.svg_errors.is_empty());
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&other).ok();
    }
