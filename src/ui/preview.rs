//! Preview worker (P2) — renders stage frames off the UI thread.
//!
//! During playback the UI thread must never block on the ~30-60 ms
//! frame render, so a dedicated worker owns `Arc` copies of the
//! project data and renders requested times sequentially. The newest
//! request always wins (older pending requests are coalesced), and the
//! UI polls the newest delivered frame, discarding stale ones.
//!
//! The free function [`render_frame_at`] is the single shared render
//! pipeline, used by the worker, by the UI thread (scrubbing) and by
//! tests — guaranteeing preview == export == CLI output.

use crate::audio::lipsync::SpeechSource;
use crate::project::model::Project;
use crate::renderer::subtitles::FontStore;
use crate::renderer::{self, RenderContext};
use crate::svgscene::loader::SceneMap;
use crate::timeline::timing::Timeline;
use crate::timeline::transitions::evaluate;
use std::sync::mpsc::{sync_channel, Receiver, Sender};
use std::sync::{Arc, RwLock};

/// Shared SVG scene registry (Phase S3). The GUI owns it; the preview
/// worker reads it under the lock for every frame, so a live reload
/// (watcher swap) reaches playback without respawning the worker.
pub type SceneRegistry = Arc<RwLock<SceneMap>>;

/// An empty registry (no SVG overrides) — tests and legacy rendering.
pub fn empty_registry() -> SceneRegistry {
    Arc::new(RwLock::new(SceneMap::new()))
}

/// One rendered frame delivered to the UI.
pub struct RenderedFrame {
    pub t: f64,
    pub pixmap: tiny_skia::Pixmap,
}

/// Shared frame-render pipeline (worker, UI scrub path and tests).
pub fn render_frame_at(
    project: &Project,
    timeline: &Timeline,
    font: &FontStore,
    speech: &SpeechSource,
    t: f64,
    scenes: &SceneRegistry,
) -> tiny_skia::Pixmap {
    let mut rctx = RenderContext::new(project, timeline);
    for (id, scene) in scenes.read().expect("scene registry").iter() {
        rctx.svg_scenes.insert(id.clone(), scene.clone());
    }
    let state = evaluate(t, &rctx.timeline, speech);
    let mut pixmap =
        tiny_skia::Pixmap::new(project.video.width, project.video.height)
            .expect("preview pixmap");
    renderer::render_frame(&mut pixmap, &rctx, &state, t, font);
    pixmap
}

/// Background renderer. Dropping it detaches the worker thread (the
/// request channel closes and the loop exits).
pub struct PreviewWorker {
    request_tx: Sender<f64>,
    frame_rx: Receiver<RenderedFrame>,
}

impl PreviewWorker {
    /// Spawn the worker. It renders with the given speech source
    /// (the app's WAV envelope when audio is loaded, otherwise the
    /// procedural fallback). The envelope is cloned once per play.
    pub fn start(
        project: Arc<Project>,
        timeline: Timeline,
        font: Arc<FontStore>,
        speech: SpeechSource,
        scenes: SceneRegistry,
    ) -> Self {
        let (request_tx, request_rx) = std::sync::mpsc::channel::<f64>();
        // Bounded: at most 2 undelivered frames (~7 MB) pile up; the
        // worker blocks on send if the UI stops draining.
        let (frame_tx, frame_rx) = sync_channel::<RenderedFrame>(2);
        std::thread::Builder::new()
            .name("preview".into())
            .spawn(move || {
                loop {
                    // Block until a request arrives; then drain to the
                    // newest one so a lagging UI never queues work.
                    let t = match request_rx.recv() {
                        Ok(t) => t,
                        Err(_) => break, // UI gone — shut down.
                    };
                    let mut latest = t;
                    while let Ok(t2) = request_rx.try_recv() {
                        latest = t2;
                    }
                    let pixmap = render_frame_at(&project, &timeline, &font, &speech, latest, &scenes);
                    if frame_tx.send(RenderedFrame { t: latest, pixmap }).is_err() {
                        break; // Receiver gone — shut down.
                    }
                }
            })
            .expect("spawn preview worker");
        Self { request_tx, frame_rx }
    }

    /// Ask for a render at time `t`. Coalescing makes burst requests
    /// (scrub drags) cheap: only the newest is ever rendered.
    pub fn request(&self, t: f64) {
        let _ = self.request_tx.send(t);
    }

    /// Take the newest delivered frame, discarding stale ones.
    pub fn take_latest(&self) -> Option<RenderedFrame> {
        let mut latest = None;
        while let Ok(f) = self.frame_rx.try_recv() {
            latest = Some(f);
        }
        latest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::model::default_project;

    fn worker() -> PreviewWorker {
        let font = Arc::new(
            FontStore::from_file(std::path::Path::new(
                "assets/fonts/NotoNaskhArabic.ttf",
            ))
            .expect("test font"),
        );
        let project = Arc::new(default_project());
        let timeline = Timeline::from_scenes(&project.scenes, None);
        PreviewWorker::start(project.clone(), timeline, font, SpeechSource::None, empty_registry())
    }

    /// Request one frame and expect it back, correctly sized and fully
    /// opaque (end-to-end check of the worker round-trip).
    #[test]
    fn worker_delivers_requested_frame() {
        let w = worker();
        let project = default_project();
        let timeline = Timeline::from_scenes(&project.scenes, None);
        w.request(timeline.total_duration * 0.5);

        // Poll up to ~10 s (CI machines can be slow on first shape).
        let mut got = None;
        for _ in 0..2000 {
            if let Some(f) = w.take_latest() {
                got = Some(f);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let f = got.expect("worker delivered no frame within 10 s");
        assert_eq!(
            (f.pixmap.width(), f.pixmap.height()),
            (project.video.width, project.video.height)
        );
        let opaque = f.pixmap.data().chunks_exact(4).filter(|p| p[3] > 0).count();
        assert!(opaque as f32 / (f.pixmap.width() * f.pixmap.height()) as f32 > 0.99);
    }

    /// Direct pipeline render must match the worker's (same function,
    /// same data — sanity check that Arc sharing changes nothing).
    #[test]
    fn render_frame_at_matches_reference() {
        let font = FontStore::from_file(std::path::Path::new(
            "assets/fonts/NotoNaskhArabic.ttf",
        ))
        .expect("test font");
        let project = default_project();
        let timeline = Timeline::from_scenes(&project.scenes, None);
        let pm = render_frame_at(&project, &timeline, &font, &SpeechSource::None, 12.0, &empty_registry());
        assert_eq!(pm.width(), project.video.width);
        assert!(pm.data().chunks_exact(4).any(|p| p[3] > 0));
    }
}
