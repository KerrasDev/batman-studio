//! SVG-first scene rendering (Phase S1 of docs/SVG_EDITING_PLAN.md).
//!
//! Scenes can now be authored as plain SVG files (`assets/scenes/*.svg`)
//! and rendered into the 720x1280 frame at any scale, replacing the
//! hardcoded procedural background for that scene. This is the
//! batman-studio equivalent of EffectCraft's `svg` crate: a declarative,
//! text-editable scene format that the engine parses, validates and
//! rasterizes — the scene *is* code.
//!
//! Pipeline: template substitution → contract validation → usvg parse
//! → `render()` into any pixmap (resvg rasterizes through tiny-skia,
//! the pixel engine already used by the rest of the renderer).
//!
//! Scope:
//! - S1: whole-SVG compositing into the `background` slot of
//!   `render_frame()` when a scene has an SVG override;
//! - S2: `render_timed` — per-layer `data-animate`/`data-in`/`data-out`
//!   evaluation (see `animate`) composited layer by layer;
//! - S3: project integration — `loader` builds the scene registry from
//!   the project's `svgScene` fields, `watch` polls those files so the
//!   GUI reloads them live; validation errors surface per scene;
//! - character, subtitles and vignette stay legacy-rendered.

// The svgscene public API is ahead of its consumers by design: main.rs
// wires the CLI `svg check`/`svg render` in S4. Same forward-reservation
// policy as the other staged modules.
#![allow(dead_code)]

pub mod animate;
pub mod loader;
pub mod template;
pub mod validate;
pub mod watch;

use std::path::Path;
use tiny_skia::{Pixmap, Transform};

/// Fixed scene canvas (plan §4.1).
pub const SCENE_WIDTH: f32 = 720.0;
pub const SCENE_HEIGHT: f32 = 1280.0;

/// Errors raised while loading an SVG scene.
#[derive(Debug, Clone, PartialEq)]
pub enum SvgError {
    /// The file could not be read.
    Io(String),
    /// The source violates the scene contract (see `validate`).
    Contract(String),
    /// usvg failed on otherwise well-formed XML.
    Parse(String),
}

impl std::fmt::Display for SvgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SvgError::Io(m) => write!(f, "scene svg io error: {}", m),
            SvgError::Contract(m) => write!(f, "scene svg contract violation: {}", m),
            SvgError::Parse(m) => write!(f, "scene svg parse error: {}", m),
        }
    }
}

impl std::error::Error for SvgError {}

/// Compositing slot of a top-level `<g>` (mirrors render_frame stages).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerSlot {
    /// Replaces the procedural background.
    Background,
    /// Above background, below the character (reserved, S2+).
    Mid,
    /// Above everything except subtitles (reserved, S2+).
    Fx,
}

impl LayerSlot {
    pub fn parse(s: &str) -> Option<LayerSlot> {
        match s {
            "background" => Some(LayerSlot::Background),
            "mid" => Some(LayerSlot::Mid),
            "fx" => Some(LayerSlot::Fx),
            _ => None,
        }
    }
}

/// Animation kinds accepted by `data-animate` (parsed in S1,
/// evaluated against the timeline in S2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimKind {
    None,
    Fade,
    SlideUp,
    Flash,
    Blink,
    Pulse,
}

/// Parsed `data-*` metadata of one top-level `<g>`.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerSpec {
    pub slot: LayerSlot,
    pub animate: Option<AnimKind>,
    /// `data-in`, absolute seconds from the timeline start.
    pub in_t: Option<f64>,
    /// `data-out`, absolute seconds from the timeline start.
    pub out_t: Option<f64>,
}

/// A parsed, validated, template-substituted SVG scene.
#[derive(Debug)]
pub struct SvgScene {
    tree: usvg::Tree,
    /// Metadata of the top-level groups, in document order.
    pub layers: Vec<LayerSpec>,
}

impl SvgScene {
    /// Build a scene from a source template plus project parameters.
    ///
    /// Order matters: substitution runs before validation so that a
    /// scene cannot smuggle an unresolved `{{var}}` into the XML, and
    /// validation runs before the usvg parse so contract errors are
    /// reported as such (not as generic parse failures).
    pub fn from_template(src: &str, params: &template::SceneParams) -> Result<SvgScene, SvgError> {
        let substituted = template::apply(src, params);
        validate::validate(&substituted)?;
        Self::build(substituted)
    }

    /// Load and build a scene from an SVG file.
    pub fn from_file(path: &Path, params: &template::SceneParams) -> Result<SvgScene, SvgError> {
        let src = std::fs::read_to_string(path)
            .map_err(|e| SvgError::Io(format!("{}: {}", path.display(), e)))?;
        Self::from_template(&src, params)
    }

    /// Parse an already substituted and validated source.
    fn build(substituted: String) -> Result<SvgScene, SvgError> {
        let layers = validate::layer_specs(&substituted);
        let tree = usvg::Tree::from_str(
            &substituted,
            &usvg::Options::default(),
            &usvg::Resolvers::default(),
        )
        .map_err(|e| SvgError::Parse(e.to_string()))?;
        Ok(SvgScene { tree, layers })
    }

    /// Rasterize the scene onto `pixmap`, scaled to fit (any size —
    /// EffectCraft-style "rasterized at any scale").
    ///
    /// `transform`, when given, is applied as an extra root transform
    /// *after* the fit scale (S2 uses this for animated groups).
    pub fn render(&self, pixmap: &mut Pixmap, transform: Option<Transform>) {
        let size = self.tree.size();
        if size.width() <= 0.0 || size.height() <= 0.0 {
            return;
        }
        let fit = Transform::from_scale(
            pixmap.width() as f32 / size.width(),
            pixmap.height() as f32 / size.height(),
        );
        let t = match transform {
            Some(x) => fit.post_concat(x),
            None => fit,
        };
        resvg::render(&self.tree, t, &mut pixmap.as_mut());
    }

    /// Time-driven render (Phase S2): each top-level `<g>` is evaluated
    /// against the timeline (`animate::eval`) and composited with its
    /// own opacity/offset — the EffectCraft layer-by-layer approach.
    ///
    /// Scenes without any animated layer take the whole-tree fast path
    /// (`render`), which is pixel-identical to the S1 behaviour and
    /// avoids the per-layer pixmap cost.
    pub fn render_timed(&self, pixmap: &mut Pixmap, t: f64, scene_start: f64, scene_dur: f64) {
        let size = self.tree.size();
        if size.width() <= 0.0 || size.height() <= 0.0 {
            return;
        }
        let static_only = self.layers.iter().all(|l| {
            matches!(l.animate, None | Some(AnimKind::None))
        });
        if static_only {
            self.render(pixmap, None);
            return;
        }

        let children = self.tree.root().children();
        if children.len() != self.layers.len() {
            // The layer metadata must map 1:1 onto the usvg tree
            // (validate enforces top-level <g> only). Should never
            // happen; degrade to the static render instead of
            // misaligning opacity onto the wrong group.
            self.render(pixmap, None);
            return;
        }

        let s = pixmap.width() as f32 / size.width();
        for (node, spec) in children.iter().zip(&self.layers) {
            let anim = animate::eval(spec, t, scene_start, scene_dur);
            if anim.opacity <= 0.0 {
                continue;
            }
            // Render the group in isolation at the fit scale (render_node
            // pre-translates the group's bbox to the pixmap origin),
            // then composite it back at its canvas position.
            let mut layer = match Pixmap::new(pixmap.width(), pixmap.height()) {
                Some(p) => p,
                None => continue,
            };
            if resvg::render_node(node, Transform::from_scale(s, s), &mut layer.as_mut()).is_none()
            {
                continue;
            }
            let (bx, by) = node
                .abs_layer_bounding_box()
                .map(|r| (r.x(), r.y()))
                .unwrap_or((0.0, 0.0));
            // The layer pixmap is already rendered at the fit scale, so
            // the composite is a pure translation back to the group's
            // canvas position (plus the animated dy), all in target px.
            let paint = tiny_skia::PixmapPaint {
                opacity: anim.opacity.clamp(0.0, 1.0),
                ..tiny_skia::PixmapPaint::default()
            };
            let ct = Transform::from_translate(bx * s, by * s + anim.dy * s);
            pixmap.draw_pixmap(0, 0, layer.as_ref(), &paint, ct, None);
        }
    }
}

/// Bundled reference scenes (plan §5 Phase S2: scenes 01-03 fully in
/// SVG). Keyed by `Scene.id`; S3 wires them into the project loader.
pub fn reference_scene(id: &str) -> Option<&'static str> {
    match id {
        "01_tired" => Some(include_str!("../../assets/scenes/scene01.svg")),
        "02_world_against" => Some(include_str!("../../assets/scenes/scene02.svg")),
        "03_listen" => Some(include_str!("../../assets/scenes/scene03.svg")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::model::default_project;
    use crate::renderer::RenderContext;
    use crate::timeline::timing::Timeline;
    use crate::timeline::transitions::evaluate;

    /// The bundled reference scene (scene01, see plan §5 Phase S1).
    const SCENE01: &str = include_str!("../../assets/scenes/scene01.svg");

    fn params() -> template::SceneParams {
        template::SceneParams {
            scene_id: "01_tired".into(),
            title: "تذكير من غوثام".into(),
            subtitle: "أعلم أنك متعب...".into(),
            card: "لست وحدك".into(),
            darkness: 0.65,
        }
    }

    #[test]
    fn scene01_parses_and_has_background_layer() {
        let scene = SvgScene::from_template(SCENE01, &params()).expect("scene01 must be valid");
        assert_eq!(scene.layers.len(), 1);
        assert_eq!(scene.layers[0].slot, LayerSlot::Background);
        assert_eq!(scene.layers[0].animate, None);
    }

    #[test]
    fn render_is_nonblank_with_exact_solid_pixels() {
        let scene = SvgScene::from_template(SCENE01, &params()).unwrap();
        let mut pm = Pixmap::new(720, 1280).unwrap();
        scene.render(&mut pm, None);

        // Sky fills the whole canvas -> every pixel is opaque.
        // (premultiplied RGBA: alpha is the last byte of each chunk)
        assert!(pm.data().chunks_exact(4).all(|c| c[3] == 255));

        // Tower interiors use the legacy skyline color #090d16.
        // TOWERS[0] = (0,420,95,400); TOWERS[6] = (550,410,170,410).
        for (x, y) in [(40usize, 600usize), (360, 700), (600, 600)] {
            let px = pm.pixel(x as u32, y as u32).unwrap();
            assert_eq!(
                (px.red(), px.green(), px.blue(), px.alpha()),
                (9, 13, 22, 255),
                "pixel ({},{}) should be tower solid",
                x,
                y
            );
        }
    }

    #[test]
    fn render_is_deterministic() {
        let scene = SvgScene::from_template(SCENE01, &params()).unwrap();
        let mut a = Pixmap::new(720, 1280).unwrap();
        let mut b = Pixmap::new(720, 1280).unwrap();
        scene.render(&mut a, None);
        scene.render(&mut b, None);
        assert_eq!(a.data(), b.data());
    }

    #[test]
    fn render_scales_to_smaller_canvases() {
        let scene = SvgScene::from_template(SCENE01, &params()).unwrap();
        let mut pm = Pixmap::new(360, 640).unwrap();
        scene.render(&mut pm, None);
        let px = pm.pixel(20, 300).unwrap(); // inside scaled-down tower 0
        assert_eq!(
            (px.red(), px.green(), px.blue(), px.alpha()),
            (9, 13, 22, 255)
        );
    }

    #[test]
    fn from_file_roundtrip() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("batman_scene_test_{}.svg", std::process::id()));
        std::fs::write(&path, SCENE01).unwrap();
        let scene = SvgScene::from_file(&path, &params());
        std::fs::remove_file(&path).ok();
        assert!(scene.is_ok());
    }

    #[test]
    fn missing_file_reports_io_error() {
        let e = SvgScene::from_file(Path::new("/nonexistent/scene.svg"), &params());
        assert!(matches!(e, Err(SvgError::Io(_))));
    }

    #[test]
    fn contract_error_lists_all_violations() {
        let src = r##"<svg xmlns="x" viewBox="0 0 100 100">
            <text>hi</text><g data-layer="nope"></g>
        </svg>"##;
        let e = SvgScene::from_template(src, &params()).unwrap_err();
        let msg = e.to_string();
        assert!(matches!(e, SvgError::Contract(_)));
        assert!(msg.contains("viewBox") && msg.contains("<text") && msg.contains("nope"));
    }

    // --- renderer wiring (render_frame uses the SVG instead of the
    // procedural background when the scene id is registered) ---

    #[test]
    fn render_frame_uses_svg_background_when_registered() {
        let project = default_project();
        let timeline = Timeline::from_scenes(&project.scenes, None);
        let font_store = crate::renderer::subtitles::FontStore::from_file(std::path::Path::new(
            &format!("{}/assets/fonts/NotoNaskhArabic.ttf", env!("CARGO_MANIFEST_DIR")),
        ))
        .expect("bundled font must load");

        // Distinctive magenta test scene mapped onto scene id "01_tired".
        let magenta = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 720 1280">
            <g data-layer="background" data-span="scene">
                <rect width="720" height="1280" fill="#ff00ff"/>
            </g>
        </svg>"##;
        let scene = SvgScene::from_template(magenta, &params()).unwrap();

        let mut ctx = RenderContext::new(&project, &timeline);
        assert!(ctx.svg_scenes.is_empty(), "default context is SVG-free");
        ctx.svg_scenes
            .insert("01_tired".to_string(), std::sync::Arc::new(scene));

        let t = 1.0; // inside scene 1 (0..5 s), away from the 20% crossfade
        let state = evaluate(t, &timeline, &crate::audio::lipsync::SpeechSource::None);

        let mut with_svg = Pixmap::new(720, 1280).unwrap();
        crate::renderer::render_frame(&mut with_svg, &ctx, &state, t, &font_store);

        // The magenta sky survives the 0.65 darkness vignette
        // (overlay 4,6,12 @ ~65%): red channel stays high, green stays
        // near zero — legacy sky would give r < 10, g ≈ 11.
        let px = with_svg.pixel(360, 100).unwrap();
        assert!(px.red() > 50, "magenta must survive the vignette, got {:?}", px);
        assert!(px.green() < 10, "magenta must survive the vignette, got {:?}", px);

        let mut legacy_ctx = RenderContext::new(&project, &timeline);
        legacy_ctx.svg_scenes.clear();
        let mut legacy = Pixmap::new(720, 1280).unwrap();
        crate::renderer::render_frame(&mut legacy, &legacy_ctx, &state, t, &font_store);
        assert_ne!(with_svg.data(), legacy.data(), "svg override must change the frame");
    }

    #[test]
    fn scenes_without_registration_keep_legacy_background() {
        let project = default_project();
        let timeline = Timeline::from_scenes(&project.scenes, None);
        let font_store = crate::renderer::subtitles::FontStore::from_file(std::path::Path::new(
            &format!("{}/assets/fonts/NotoNaskhArabic.ttf", env!("CARGO_MANIFEST_DIR")),
        ))
        .expect("bundled font must load");

        let ctx = RenderContext::new(&project, &timeline);
        let t = 1.0;
        let state = evaluate(t, &timeline, &crate::audio::lipsync::SpeechSource::None);
        let mut pm = Pixmap::new(720, 1280).unwrap();
        crate::renderer::render_frame(&mut pm, &ctx, &state, t, &font_store);
        // Legacy sky top-left (outside the bat-signal rect x>=260):
        // gradient stop #0a1020 after the 0.65 vignette. Deterministic
        // because the beam sweep and rain are seeded/derived from t.
        let px = pm.pixel(100, 4).unwrap();
        assert_eq!((px.red(), px.green(), px.blue()), (7, 10, 20));
    }

    // --- Phase S2: time-driven per-layer compositing ---

    const SCENE02: &str = include_str!("../../assets/scenes/scene02.svg");
    const SCENE03: &str = include_str!("../../assets/scenes/scene03.svg");

    #[test]
    fn reference_set_covers_scenes_01_to_03() {
        // Plan §5 Phase S2: scenes 01-03 fully in SVG.
        for id in ["01_tired", "02_world_against", "03_listen"] {
            let src = reference_scene(id).expect("reference scene must exist");
            let scene = SvgScene::from_template(src, &params())
                .unwrap_or_else(|e| panic!("{} must be valid: {}", id, e));
            assert!(!scene.layers.is_empty());
        }
        assert!(reference_scene("04_true_strength").is_none());
    }

    /// Magenta background + lime fx band (y 100..200) fading in 2..4 s
    /// on a 0..5 scene span.
    const FADE_SCENE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 720 1280">
        <g data-layer="background">
            <rect width="720" height="1280" fill="#ff00ff"/>
        </g>
        <g data-layer="fx" data-animate="fade" data-in="2" data-out="4">
            <rect x="0" y="100" width="720" height="100" fill="#00ff00"/>
        </g>
    </svg>"##;

    /// Cyan mid band (y 1000..1100) sliding up over a 0..5 scene.
    const SLIDE_SCENE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 720 1280">
        <g data-layer="background">
            <rect width="720" height="1280" fill="#ff00ff"/>
        </g>
        <g data-layer="mid" data-animate="slide-up" data-in="0" data-out="5">
            <rect x="0" y="1000" width="720" height="100" fill="#00ffff"/>
        </g>
    </svg>"##;

    #[test]
    fn fade_layer_opacities_zero_one_zero_in_pixels() {
        let scene = SvgScene::from_template(FADE_SCENE, &params()).unwrap();
        // (opacity, expect lime band at (360,150)?)
        let band_visible = |t: f64| {
            let mut pm = Pixmap::new(720, 1280).unwrap();
            scene.render_timed(&mut pm, t, 0.0, 5.0);
            let px = pm.pixel(360, 150).unwrap();
            (px.green() > 100, px.red() > 100)
        };
        // t=2.0 (data-in): opacity 0 -> pure magenta.
        assert_eq!(band_visible(2.0), (false, true));
        // t=3.0 (mid): opacity 1 -> pure lime.
        assert_eq!(band_visible(3.0), (true, false));
        // t=4.0 (data-out): opacity 0 -> magenta again.
        assert_eq!(band_visible(4.0), (false, true));
        // t=3.5: 50% blend -> both channels present.
        assert_eq!(band_visible(3.5), (true, true));
    }

    #[test]
    fn slide_up_layer_offsets_in_pixels() {
        let scene = SvgScene::from_template(SLIDE_SCENE, &params()).unwrap();
        let at = |t: f64, y: u32| {
            let mut pm = Pixmap::new(720, 1280).unwrap();
            scene.render_timed(&mut pm, t, 0.0, 5.0);
            let px = pm.pixel(360, y).unwrap();
            px.green() > 100 && px.blue() > 100 && px.red() < 100
        };
        // t=0: dy = SLIDE_UP_PX -> band occupies 1080..1180.
        assert!(!at(0.0, 1000), "band must start 80px lower");
        assert!(at(0.0, 1100), "band content at 1000+80");
        // t=3: settled -> band back at 1000..1100.
        assert!(at(3.0, 1000), "band must rest at its authored position");
        assert!(!at(3.0, 1180));
    }

    #[test]
    fn pulse_layer_modulates_the_composited_opacity() {
        let scene = SvgScene::from_template(SCENE02, &params()).unwrap();
        let glow = |t: f64| {
            let mut pm = Pixmap::new(720, 1280).unwrap();
            scene.render_timed(&mut pm, t, 5.0, 9.0);
            let px = pm.pixel(520, 240).unwrap();
            // Glow adds yellow over the dark sky: track green.
            px.green()
        };
        // t=5.0: phase 0 -> opacity 1.0 (brightest).
        let at_in = glow(5.0);
        // t=7.0: half period -> opacity 0.85 (dimmer).
        let at_dip = glow(7.0);
        assert!(
            at_in > at_dip,
            "pulse must breathe: full={} dip={}",
            at_in,
            at_dip
        );
        // Hidden before/after the fx window (scene02 fx is 5..14).
        let mut pm = Pixmap::new(720, 1280).unwrap();
        scene.render_timed(&mut pm, 4.999, 5.0, 9.0);
        let px = pm.pixel(520, 240).unwrap();
        assert_eq!(px.green(), glow_background_only(&scene, 520, 240));
    }

    /// Background-only pixel value (render with the static fast path by
    /// using a time outside the fx window... simpler: render the same
    /// scene at t far outside and read the sky there — the sky itself
    /// never changes, so compare against a `blink`-hidden sample).
    fn glow_background_only(scene: &SvgScene, x: u32, y: u32) -> u8 {
        let mut pm = Pixmap::new(720, 1280).unwrap();
        // t=2 is inside the scene but before data-in=5 -> fx hidden.
        scene.render_timed(&mut pm, 2.0, 5.0, 9.0);
        pm.pixel(x, y).unwrap().green()
    }

    #[test]
    fn blink_layer_hides_during_the_legacy_blink_wave() {
        // Blink fx band visible at t=5 (5%4=1) and hidden at t=3.9/7.9.
        const BLINK_SCENE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 720 1280">
            <g data-layer="background"><rect width="720" height="1280" fill="#ff00ff"/></g>
            <g data-layer="fx" data-animate="blink" data-in="0" data-out="9">
                <rect x="0" y="100" width="720" height="100" fill="#00ff00"/>
            </g>
        </svg>"##;
        let scene = SvgScene::from_template(BLINK_SCENE, &params()).unwrap();
        let lime = |t: f64| {
            let mut pm = Pixmap::new(720, 1280).unwrap();
            scene.render_timed(&mut pm, t, 0.0, 9.0);
            let px = pm.pixel(360, 150).unwrap();
            px.green() > 100
        };
        assert!(lime(5.0), "visible while eyes are open (5%4=1)");
        assert!(!lime(3.9), "hidden while eyes are shut (3.9%4>3.86)");
        assert!(!lime(7.9), "second wave closure (7.9%4>3.86)");
    }

    #[test]
    fn render_timed_matches_whole_tree_when_all_layers_static() {
        // scene01 has no animation: render_timed must be pixel-identical
        // to the S1 whole-tree render (fast path).
        let scene = SvgScene::from_template(SCENE01, &params()).unwrap();
        let mut a = Pixmap::new(720, 1280).unwrap();
        scene.render(&mut a, None);
        let mut b = Pixmap::new(720, 1280).unwrap();
        scene.render_timed(&mut b, 3.0, 0.0, 5.0);
        assert_eq!(a.data(), b.data());
    }

    #[test]
    fn render_timed_scales_offsets_to_smaller_canvases() {
        let scene = SvgScene::from_template(SLIDE_SCENE, &params()).unwrap();
        // Half scale (360x640): SLIDE_UP_PX becomes 40 px.
        let mut pm = Pixmap::new(360, 640).unwrap();
        scene.render_timed(&mut pm, 0.0, 0.0, 5.0);
        let px = pm.pixel(180, 560).unwrap(); // 1000*0.5 + 40 = 540+20.. check inside shifted band
        let shifted = px.green() > 100 && px.blue() > 100 && px.red() < 100;
        assert!(shifted, "offset must scale with the canvas: {:?}", px);
    }

    #[test]
    fn render_frame_passes_scene_span_to_timed_layers() {
        let project = default_project();
        let timeline = Timeline::from_scenes(&project.scenes, None);
        let font_store = crate::renderer::subtitles::FontStore::from_file(std::path::Path::new(
            &format!("{}/assets/fonts/NotoNaskhArabic.ttf", env!("CARGO_MANIFEST_DIR")),
        ))
        .expect("bundled font must load");

        // Fade band at the very top, inside scene 1's span (0..5).
        let scene = SvgScene::from_template(FADE_SCENE, &params()).unwrap();
        let mut ctx = RenderContext::new(&project, &timeline);
        ctx.svg_scenes
            .insert("01_tired".to_string(), std::sync::Arc::new(scene));

        let band = |t: f64| {
            let state = evaluate(t, &timeline, &crate::audio::lipsync::SpeechSource::None);
            let mut pm = Pixmap::new(720, 1280).unwrap();
            crate::renderer::render_frame(&mut pm, &ctx, &state, t, &font_store);
            // Pixel far from the character cell and subtitles; the
            // 0.65 vignette pulls lime's green down to ~93, so compare
            // against the hidden sample instead of a fixed threshold.
            pm.pixel(30, 150).unwrap().green()
        };
        // t=3.0: inside scene 1, mid-window -> lime visible through the
        // vignette; t=2.0 (data-in) and t=4.5 (past data-out) -> hidden.
        assert!(band(2.0) < 10, "at data-in the band must still be hidden");
        assert!(
            band(3.0) > 60 && band(3.0) > band(2.0) + 30,
            "mid-window the band must be visible: g={}",
            band(3.0)
        );
        assert!(band(4.5) < 10, "beyond data-out the band must be gone");
    }

    /// Manual visual check: `cargo test dump_scene01_png -- --ignored --nocapture`
    /// writes the rendered reference scene to target/scene01.png.
    #[test]
    #[ignore]
    fn dump_scene01_png() {
        let scene = SvgScene::from_template(SCENE01, &params()).unwrap();
        let mut pm = Pixmap::new(720, 1280).unwrap();
        scene.render(&mut pm, None);
        let path = std::path::Path::new(&std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "target".into())).join("scene01.png");
        pm.save_png(&path).expect("save snapshot");
        println!("snapshot written to {}", path.display());
    }

    /// Manual visual check: `cargo test dump_scene02_03_png -- --ignored --nocapture`
    /// writes scene02 (pulse, full vs dip) and scene03 (slide-up, start
    /// vs rest) snapshots to the target dir.
    #[test]
    #[ignore]
    fn dump_scene02_03_png() {
        let dir = std::path::Path::new(&std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "target".into())).to_path_buf();
        let scene02 = SvgScene::from_template(SCENE02, &params()).unwrap();
        for (name, t) in [("scene02_full", 5.0), ("scene02_dip", 7.0)] {
            let mut pm = Pixmap::new(720, 1280).unwrap();
            scene02.render_timed(&mut pm, t, 5.0, 9.0);
            let path = dir.join(format!("{}.png", name));
            pm.save_png(&path).expect("save snapshot");
            println!("snapshot written to {}", path.display());
        }
        let scene03 = SvgScene::from_template(SCENE03, &params()).unwrap();
        for (name, t) in [("scene03_start", 14.0), ("scene03_rest", 17.0)] {
            let mut pm = Pixmap::new(720, 1280).unwrap();
            scene03.render_timed(&mut pm, t, 14.0, 5.0);
            let path = dir.join(format!("{}.png", name));
            pm.save_png(&path).expect("save snapshot");
            println!("snapshot written to {}", path.display());
        }
    }
}
