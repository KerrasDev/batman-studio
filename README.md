# batman-studio (Stages 0+2+5 + GUI P0 — headless engine, audio, export, shell)

Native Rust port of the Batman Arabic video generator
(`upload/batman_arabic_frames.html`), per the approved migration
assessment. Stage 0 (engine), Stage 2 (WAV decode + envelope lipsync),
Stage 5 (FFmpeg export) and GUI Phase P0 (egui shell) are complete;
the original HTML file remains untouched as the reference oracle.

## Status

- Clean `cargo build` / 20/20 unit tests passing (including an
  end-to-end export smoke test verified with ffprobe).
- Full frame renderer: background, character rig, card, hands, rain,
  darkness vignette, camera presets, Arabic subtitles with shaping
  and word highlighting.
- **Audio (S2)**: WAV decode (symphonia 0.5) → mono f32 → 50 Hz RMS
  envelope (attack 0.55 / decay 0.28, ported constants) → per-frame
  mouth openness. Timeline rescales to the audio duration exactly as
  the original did.
- **Export (S5)**: `export` command pipes rawvideo frames straight
  into `ffmpeg` (libx264, CRF 18, yuv420p, +faststart) with optional
  AAC audio (192k, `-shortest`), live progress, no temp files.
- **GUI shell (P0–P6)**: eframe/egui 0.38 window with the full panel
  layout from the GUI plan — toolbar, Scenes library, live 9:16 stage
  preview (the same headless renderer, uploaded as an egui texture),
  Inspector, and a Timeline with proportional scene blocks,
  click-to-select and a draggable playhead. **P2 playback**: space-bar
  play/pause (plus ▶/⏸ and ⏮ buttons, ←/→ frame stepping, Home
  rewind), wall-clock playhead advance that stops at the end, and a
  background preview worker thread (request coalescing, bounded frame
  queue) so the UI never blocks during playback. **P3 editing**: the
  Inspector edits duration / emotion / gesture / camera / darkness /
  subtitle / card per scene with the verified preset registries
  (8 emotions, 5 gestures, 6 camera presets); each commit rebuilds
  the timeline, pauses playback and invalidates the preview; full
  undo/redo (Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y and toolbar buttons)
  with burst coalescing for drags and typing. **P4 files**: Open…
  (Ctrl+O), Save (Ctrl+S) and Save As… (Ctrl+Shift+S) through native
  file dialogs (rfd, freedesktop portal backend — no gtk build dep),
  JSON round-trip via the existing serializer, dirty-state tracking
  in the toolbar and window title, and transient status messages.
  **P5 audio**: Audio… dialog loads a WAV — symphonia decode, 50 Hz
  RMS envelope driving RMS-intensity mouth animation in preview and
  playback (the preview worker now renders with the real speech
  source), and the whole timeline rescales to the audio duration
  exactly like the original; the audio config is recorded in
  project.json (relative path) and re-resolved on open, with graceful
  fallback when the file is missing; ✕ clears audio back to
  procedural mouth + scene durations. **P6 export**: the Export MP4
  button (native save dialog, ffmpeg required on PATH) runs the S5
  pipeline on a background thread — the UI stays responsive, an
  inline progress bar tracks frames written, and completion/failure
  lands in the status area; the loaded WAV is muxed as AAC and drives
  the exported lipsync, with the timeline rescaled to the audio
  duration. Dark Gotham theme. Behind the `gui` feature flag so
  headless builds stay lean.
- Verified against the original's algorithms: timeline accumulation
  (107.0 s), audio-rescale behavior, last-20% emotion/gesture
  crossfade (smoothstep), 4 s blink wave, RMS envelope math
  (reference-checked against Python), fallback mouth movement.

## Build & run

```bash
# (install Rust first: curl https://sh.rustup.rs -sSf | sh -s -- -y)
cd batman-studio
cargo build --release

# one frame at time t (seconds):
./target/release/batman-studio frame 2.5 out.png

# n frames evenly spaced over [t0, t1]:
./target/release/batman-studio strip 0 107 14 outdir/

# create a portable project directory:
./target/release/batman-studio project My-Batman-Video

# export full video (silent):
./target/release/batman-studio export out.mp4

# export with voice audio (drives lipsync + timeline rescale):
./target/release/batman-studio export out.mp4 voice.wav

# validate SVG scene files against the authoring contract (CI-ready):
./target/release/batman-studio svg check assets/scenes/*.svg

# deterministic SVG scene snapshot (edit the SVG, re-render, compare):
./target/release/batman-studio svg render assets/scenes/scene01.svg 2.5 -o snap.png

# export full video from a project directory (SVG scenes included):
./target/release/batman-studio export out.mp4 --project My-Batman-Video/

# open the GUI studio shell (P6: editing, playback, open/save, audio, MP4 export):
cargo run --release --features gui -- gui
```

The bundled Arabic font is `assets/fonts/NotoNaskhArabic.ttf`
(downloaded from the Google Fonts repository; Amiri also bundled).
Run from the crate root so the font resolves.

## SVG scenes — background as an editable file

Every scene's background can be a hand-editable SVG (`assets/scenes/`,
see [docs/svg-scenes.md](docs/svg-scenes.md) for the authoring
contract). Set the optional per-scene `svgScene` field in
`project.json`; the GUI live-reloads edits within ~1 s, `svg check`
validates with `file:line` diagnostics, and `svg render` produces a
deterministic snapshot. The `.deb` ships the reference scenes to
`/usr/share/batman-studio/assets/scenes/`; projects without `svgScene`
keep the legacy procedural render untouched.

## Module map

| Module | Ported from |
| --- | --- |
| `project/` | VIDEO_SCRIPT / EMOTIONS / GESTURES, JSON import/export, portable project dirs |
| `timeline/` | getTimelineData, evaluateTimeline (spans, crossfade, blink, breath) |
| `audio/decode.rs` | WAV → mono f32 + sample rate (symphonia 0.5) |
| `audio/analyzer.rs` | computeRmsEnvelope (50 Hz, asymmetric smoothing) |
| `audio/lipsync.rs` | getSpeechOpenness (SpeechSource: None / Envelope) |
| `renderer/` | drawBackground, drawCharacter, drawCard, drawHands, drawSubtitles, renderFrame |
| `export/pipeline.rs` | FFmpeg rawvideo pipe → libx264(+AAC) MP4, progress, error capture |
| `svgscene/` | SVG scene layers: template vars, contract validation, per-frame animation, project loader (Phase S) |
| `src/main.rs` | CLI (frame / strip / project / export / svg check / svg render) |

## Export performance

Full 107 s @ 30 fps (3210 frames, 720×1280): ~79 s wall clock —
render + encode combined, single-threaded render feeding x264.

## Documented intentional differences from the original

1. **Raindrop field**: the original used `Math.random()` per page
   load; Rust uses a fixed-seed xorshift PRNG so renders are
   reproducible and preview/export match. Density/length/speed
   distributions are identical.
2. **Glyph rendering**: canvas `fillText` vs. rustybuzz +
   ab_glyph-outline-to-tiny-skia-path rasterization. Arabic joining
   forms come from rustybuzz shaping; per-word isolation shaping
   matches the original's per-word `fillText` layout.
3. **Arc approximation**: the tear's 6 px SVG arc is drawn as a line
   (visually equivalent at that size).
4. **Fonts**: original used Segoe UI/Tahoma via the browser; Rust uses
   bundled Noto Naskh Arabic (title/subtitle metrics differ slightly
   per font).
5. **drift-down camera**: preserved exactly as the original renders it
   (default 1.48 scale — the original has no dedicated case).
6. **Lipsync model** (inherited from the original, documented per the
   assessment): RMS-intensity mouth animation, not phoneme-accurate
   visemes.

## Not yet implemented (planned stages)

- S1 polish: Arabic golden-frame comparison suite vs. browser output.
- S3: egui shell + playback loop + audio playback.
- S4: asset library (resvg SVG import, images), scene templates.
- S6: background video decode path (draw_cover stub exists).
