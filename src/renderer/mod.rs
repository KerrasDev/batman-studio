pub mod background;
pub mod character;
pub mod subtitles;

use crate::project::model::Project;
use crate::timeline::transitions::FrameState;
use crate::timeline::timing::Timeline;
use tiny_skia::{Color, Pixmap, Rect, Transform};

/// Fixed skyline from the original (line 629).
pub const TOWERS: [(f32, f32, f32, f32); 7] = [
    (0.0, 420.0, 95.0, 400.0),
    (90.0, 350.0, 80.0, 470.0),
    (165.0, 440.0, 105.0, 380.0),
    (265.0, 310.0, 90.0, 510.0),
    (350.0, 390.0, 115.0, 430.0),
    (460.0, 330.0, 95.0, 490.0),
    (550.0, 410.0, 170.0, 410.0),
];

/// Deterministic raindrop field. The original used Math.random() at
/// page-load time; a fixed seed keeps renders reproducible and matches
/// export/preview (documented intentional difference: raindrop phase
/// pattern, not visual density).
pub fn raindrops() -> Vec<(f32, f32, f32, f32)> {
    // xorshift32 seeded PRNG — stable across runs and platforms.
    let mut s: u32 = 0x12345678;
    let mut next = || {
        s ^= s << 13; s ^= s >> 17; s ^= s << 5;
        s as f32 / u32::MAX as f32
    };
    (0..75)
        .map(|_| {
            let x = next() * 720.0;
            let y = next() * 1280.0;
            let len = 14.0 + next() * 24.0;
            let spd = 550.0 + next() * 450.0;
            (x, y, len, spd)
        })
        .collect()
}

pub struct RenderContext<'a> {
    pub project: &'a Project,
    pub timeline: &'a Timeline,
    pub title: String,
    pub raindrops: Vec<(f32, f32, f32, f32)>,
    pub safe_guide: bool,
    /// SVG scene overrides keyed by `Scene.id` (Phase S1 of
    /// docs/SVG_EDITING_PLAN.md). A registered scene renders its SVG
    /// into the background slot instead of the procedural Gotham
    /// background (which also skips the legacy title text — the SVG
    /// owns that layer). Character, subtitles and vignette are
    /// unchanged. Empty map = pure legacy rendering, so existing
    /// projects are unaffected.
    pub svg_scenes: std::collections::HashMap<String, std::sync::Arc<crate::svgscene::SvgScene>>,
}

impl<'a> RenderContext<'a> {
    pub fn new(project: &'a Project, timeline: &'a Timeline) -> Self {
        RenderContext {
            project,
            timeline,
            title: project.meta.title.clone(),
            raindrops: raindrops(),
            safe_guide: false,
            svg_scenes: std::collections::HashMap::new(),
        }
    }
}

/// Port of renderFrame() (lines 846-888) — the full composition.
/// The one intentional deviation: the safe-zone guide flag is a
/// parameter instead of a DOM checkbox.
pub fn render_frame(
    pixmap: &mut Pixmap,
    ctx: &RenderContext,
    state: &FrameState,
    t: f64,
    font: &subtitles::FontStore,
) {
    let w = pixmap.width() as f32;
    let h = pixmap.height() as f32;

    // Background slot: SVG scene override (S1/S2) or procedural Gotham.
    match ctx.svg_scenes.get(&state.scene.id) {
        Some(svg) => {
            // The SVG layer windows (data-in/data-out) are absolute
            // seconds on the timeline clock, so pass the active scene's
            // span. Fallback derives it from the FrameState when the
            // span lookup misses (defensive; spans always contain the
            // evaluated scene in practice).
            let (start, dur) = ctx
                .timeline
                .spans
                .iter()
                .find(|sp| sp.scene.id == state.scene.id)
                .map(|sp| (sp.start, sp.dur))
                .unwrap_or((t - state.local_t * state.scene.duration, state.scene.duration));
            svg.render_timed(pixmap, t, start, dur);
        }
        None => background::draw_background(pixmap, ctx, t, font, w, h),
    }

    // Camera (lines 856-859): drift-down intentionally has no dedicated
    // case in the original — preserved as default scale 1.48.
    let camera = state.scene.camera.as_str();
    let cam_scale = match camera {
        "close-up" => 1.66f32,
        "push-in" | "slow-zoom-in" => 1.45 + state.local_t as f32 * 0.16,
        "pull-out" => 1.60 - state.local_t as f32 * 0.15,
        _ => 1.48,
    };

    // Camera transform: translate(360,595) scale translate(-CHW/2,-CHH/2)
    // (lines 861-866), adapted to the actual pixmap size (720x1280 target).
    let cw = w; // 720
    let chh = 360.0;
    let tx = cw / 2.0;
    let ty = 595.0 * (h / 1280.0);
    let transform = Transform::from_scale(cam_scale, cam_scale)
        .post_translate(tx - cam_scale * 200.0, ty - cam_scale * chh / 2.0);

    // Draw the character into a reusable 400x360 cell, then composite.
    let cell_w = 400u32;
    let cell_h = 360u32;
    let mut cell = match Pixmap::new(cell_w, cell_h) {
        Some(p) => p,
        None => return,
    };
    character::draw_character(&mut cell, state, font);
    pixmap.draw_pixmap(0, 0, cell.as_ref(), &tiny_skia::PixmapPaint::default(), transform, None);

    // Darkness vignette (lines 869-872)
    if state.darkness > 0.01 {
        let a = state.darkness.clamp(0.0, 1.0);
        if let Some(v) = Rect::from_xywh(0.0, 0.0, w, h) {
            let mut paint = tiny_skia::Paint::default();
            paint.shader = tiny_skia::Shader::SolidColor(Color::from_rgba8(4, 6, 12, (a * 255.0) as u8));
            pixmap.fill_rect(v, &paint, Transform::identity(), None);
        }
    }

    // Subtitles (line 875)
    subtitles::draw_subtitles(pixmap, font, &state.scene.text, &state.scene.highlight, state.local_t, w);

    // TikTok safe zone (lines 877-882), param-gated
    if ctx.safe_guide {
        if let Some(r) = Rect::from_xywh(40.0, 140.0, 560.0, 920.0) {
            let path = tiny_skia::PathBuilder::from_rect(r);
            let mut paint = tiny_skia::Paint::default();
            paint.shader = tiny_skia::Shader::SolidColor(Color::from_rgba8(255, 80, 80, 178));
            let stroke = tiny_skia::Stroke { width: 3.0, ..Default::default() };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
}
