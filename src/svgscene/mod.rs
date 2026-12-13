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
//! Scope of S1 (deliberately minimal):
//! - the whole SVG is composited into the `background` slot of
//!   `render_frame()` when a scene has an SVG override;
//! - `data-*` layer metadata is parsed and validated but not yet
//!   animated (S2 evaluates `data-animate` against the timeline);
//! - character, subtitles and vignette stay legacy-rendered.

// The svgscene public API is ahead of its consumers by design: main.rs
// wires it in S4 (CLI `svg check`/`svg render`), S2 evaluates the
// animation metadata, S3 the project field. Same forward-reservation
// policy as the other staged modules.
#![allow(dead_code)]

pub mod template;
pub mod validate;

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
}
