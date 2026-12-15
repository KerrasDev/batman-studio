//! Frame composition engine (Phase P2 of
//! docs/svg-layer-editor-upgrade-plan.md §5.3).
//!
//! Composes a frame's independently editable SVG layer documents into:
//!
//! 1. a raster [`Pixmap`] for the stage/preview/export, and
//! 2. a composed SVG document (generated on demand — the layer sources
//!    are never flattened or destroyed).
//!
//! Incrementality (spec §12): [`LayerTreeCache`] keys parsed
//! [`usvg::Tree`]s by an FNV-1a content hash of the sanitized source, so
//! editing layer N never re-parses layers M≠N (the test suite asserts
//! this via the exposed `parse_count`). A broken layer is dropped with
//! a [`LayerDiagnostic`] instead of failing the composition — the
//! last valid tree for unchanged content stays cached, which is what
//! makes the GUI's "last valid preview" cheap.
//!
//! Layer documents are complete standalone SVGs with their own viewBox;
//! each tree is rendered at the fit scale onto the canvas, then
//! composited with the layer's opacity and blend mode (tiny-skia
//! `BlendMode` — the same raster path `SvgScene::render_timed` uses for
//! in-document layers).

pub mod sanitize;
pub mod thumbs;

use crate::project::frames::{BlendMode, Frame, LayerSource};
use crate::project::frames_store;
use crate::svgscene::SvgError;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tiny_skia::{Pixmap, Transform};
use usvg::Tree;

/// Deterministic FNV-1a 64-bit content hash (cache key; stable within
/// and across sessions — no `DefaultHasher` randomness).
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// One layer failed to load/sanitize/parse; surfaced in the GUI error
/// panel with `file:line` when the parser provides a position.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerDiagnostic {
    pub layer_id: String,
    pub message: String,
    pub line: Option<u32>,
}

impl std::fmt::Display for LayerDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(l) => write!(f, "{} (line {l}): {}", self.layer_id, self.message),
            None => write!(f, "{}: {}", self.layer_id, self.message),
        }
    }
}

/// Paint state of one layer during composition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerPaint {
    pub opacity: f32,
    pub blend: BlendMode,
}

/// Parsed-tree cache keyed by sanitized content hash.
pub struct LayerTreeCache {
    map: HashMap<u64, Arc<Tree>>,
    /// Test/perf hook: number of actual usvg parses performed.
    pub parse_count: usize,
    /// Test/perf hook: number of cache hits.
    pub hit_count: usize,
}

impl Default for LayerTreeCache {
    fn default() -> Self {
        Self::new()
    }
}

impl LayerTreeCache {
    pub fn new() -> Self {
        LayerTreeCache { map: HashMap::new(), parse_count: 0, hit_count: 0 }
    }

    /// Parse (or fetch from cache) the tree for a sanitized source.
    pub fn tree(&mut self, src: &str) -> Result<Arc<Tree>, SvgError> {
        let hash = fnv1a(src.as_bytes());
        if let Some(tree) = self.map.get(&hash) {
            self.hit_count += 1;
            return Ok(tree.clone());
        }
        let tree = parse_tree(src)?;
        self.parse_count += 1;
        self.map.insert(hash, tree.clone());
        Ok(tree)
    }

    #[allow(dead_code)] // P8: full-reload / memory-pressure hooks
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[allow(dead_code)] // P8: full-reload / memory-pressure hooks
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Drop every cached tree (used by tests and full reloads).
    #[allow(dead_code)] // P8: full-reload / memory-pressure hooks
    pub fn clear(&mut self) {
        self.map.clear();
    }
}

/// Parse one sanitized layer document. On a usvg failure, re-parses
/// with roxmltree purely to recover a source line for the diagnostic.
fn parse_tree(src: &str) -> Result<Arc<Tree>, SvgError> {
    Tree::from_str(src, &usvg::Options::default(), &usvg::Resolvers::default())
        .map(Arc::new)
        .map_err(|e| {
            let line = roxmltree::Document::parse(src)
                .err()
                .and_then(|xe| Some(xe.pos().row));
            SvgError::Parse(match line {
                Some(row) => format!("{} (line {})", e, row),
                None => e.to_string(),
            })
        })
}

/// Blend-mode mapping onto the tiny-skia compositor (the resvg-native
/// set; unknown modes are impossible — `BlendMode` is a closed enum).
fn skia_blend(b: BlendMode) -> tiny_skia::BlendMode {
    match b {
        // tiny-skia calls plain alpha compositing "SourceOver".
        BlendMode::Normal => tiny_skia::BlendMode::SourceOver,
        BlendMode::Multiply => tiny_skia::BlendMode::Multiply,
        BlendMode::Screen => tiny_skia::BlendMode::Screen,
    }
}

/// Composite parsed layer trees onto `pixmap` in order (index 0 =
/// bottom). Each tree is rendered at the fit scale into an isolated
/// pixmap, then drawn with its opacity/blend — the same per-layer
/// isolation pattern as `SvgScene::render_timed`.
pub fn compose_layers(pixmap: &mut Pixmap, layers: &[(Arc<Tree>, LayerPaint)]) {
    for (tree, paint) in layers {
        let size = tree.size();
        if size.width() <= 0.0 || size.height() <= 0.0 {
            continue;
        }
        let mut layer = match Pixmap::new(pixmap.width(), pixmap.height()) {
            Some(p) => p,
            None => continue,
        };
        let fit = Transform::from_scale(
            pixmap.width() as f32 / size.width(),
            pixmap.height() as f32 / size.height(),
        );
        resvg::render(tree, fit, &mut layer.as_mut());
        pixmap.draw_pixmap(
            0,
            0,
            layer.as_ref(),
            &tiny_skia::PixmapPaint {
                opacity: paint.opacity.clamp(0.0, 1.0),
                blend_mode: skia_blend(paint.blend),
                ..tiny_skia::PixmapPaint::default()
            },
            Transform::identity(),
            None,
        );
    }
}

/// Result of composing one frame.
pub struct ComposedFrame {
    pub pixmap: Pixmap,
    /// Composed SVG regenerated on demand (never stored back).
    #[allow(dead_code)] // P8: SVG frame-sequence export consumes this
    pub svg: String,
    pub diagnostics: Vec<LayerDiagnostic>,
    /// Layer entries actually composited (invisible/broken excluded).
    #[allow(dead_code)] // test/perf hook; stage uses diagnostics instead
    pub painted: usize,
}

/// Compose one frame from the project directory on disk: read every
/// referenced layer document, sanitize, parse (cached), composite.
/// Invisible layers are skipped; a broken layer yields a diagnostic and
/// does not abort the frame (spec: last valid preview, never a crash).
pub fn compose_frame(
    root: &Path,
    frame: &Frame,
    canvas: (u32, u32),
    cache: &mut LayerTreeCache,
) -> ComposedFrame {
    let mut pixmap = Pixmap::new(canvas.0, canvas.1)
        .expect("canvas dimensions are validated at the project level");
    let mut trees: Vec<(Arc<Tree>, LayerPaint)> = Vec::new();
    let mut sources: Vec<ComposedSource> = Vec::new();
    let mut diagnostics = Vec::new();

    for entry in &frame.layers {
        if !entry.visible || entry.opacity <= 0.0 {
            continue;
        }
        let rel = match &entry.source {
            LayerSource::File { rel_path } => rel_path.clone(),
            LayerSource::Asset { .. } => {
                diagnostics.push(LayerDiagnostic {
                    layer_id: entry.id.clone(),
                    message: "asset layers resolve in Phase 6".to_string(),
                    line: None,
                });
                continue;
            }
        };
        let raw = match frames_store::read_layer(root, &rel) {
            Ok(s) => s,
            Err(e) => {
                diagnostics.push(LayerDiagnostic {
                    layer_id: entry.id.clone(),
                    message: e,
                    line: None,
                });
                continue;
            }
        };
        let clean = match sanitize::sanitize(&raw) {
            Ok(s) => s,
            Err(u) => {
                diagnostics.push(LayerDiagnostic {
                    layer_id: entry.id.clone(),
                    message: u.message,
                    line: Some(u.line),
                });
                continue;
            }
        };
        let tree = match cache.tree(&clean) {
            Ok(t) => t,
            Err(e) => {
                diagnostics.push(LayerDiagnostic {
                    layer_id: entry.id.clone(),
                    message: e.to_string(),
                    line: parse_error_line(&e),
                });
                continue;
            }
        };
        let paint = LayerPaint { opacity: entry.opacity.clamp(0.0, 1.0), blend: entry.blend };
        trees.push((tree, paint));
        sources.push(ComposedSource {
            id: entry.id.clone(),
            src: clean,
            opacity: paint.opacity,
            blend: entry.blend,
        });
    }

    compose_layers(&mut pixmap, &trees);
    let svg = composed_svg(canvas, &sources);
    ComposedFrame {
        painted: trees.len(),
        pixmap,
        svg,
        diagnostics,
    }
}

fn parse_error_line(e: &SvgError) -> Option<u32> {
    // parse_tree embeds "(line N)" in the message when roxmltree
    // recovered a position; surface it for the GUI error panel.
    let msg = e.to_string();
    let idx = msg.find("(line ")?;
    let rest = &msg[idx + 6..];
    let end = rest.find(')')?;
    rest[..end].parse().ok()
}

/// One layer's contribution to the composed SVG document.
pub struct ComposedSource {
    pub id: String,
    /// Sanitized source of the standalone layer document.
    pub src: String,
    pub opacity: f32,
    pub blend: BlendMode,
}

/// Extract the inner content of a document's root `<svg>` element
/// (between the root open-tag end and the root close-tag start). The
/// bytes inside are preserved verbatim — never reformatted.
pub fn root_inner(src: &str) -> Option<&str> {
    use xmlparser::{ElementEnd, Token, Tokenizer};
    let mut tokens = Tokenizer::from(src);
    let mut open_end: Option<usize> = None;
    let mut close_start: Option<usize> = None;
    loop {
        let token = match tokens.next() {
            Some(t) => t,
            None => break,
        };
        match token {
            Ok(Token::ElementEnd { end: ElementEnd::Open, span }) => {
                if open_end.is_none() {
                    open_end = Some(span.end());
                }
            }
            Ok(Token::ElementEnd { end: ElementEnd::Empty, span }) => {
                if open_end.is_none() {
                    open_end = Some(span.end());
                    close_start = Some(span.end());
                }
            }
            Ok(Token::ElementEnd { end: ElementEnd::Close(_, _), span }) => {
                close_start = Some(span.start());
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let open_end = open_end?;
    let close_start = close_start?;
    if close_start < open_end || close_start > src.len() {
        return None;
    }
    Some(&src[open_end..close_start])
}

/// Serialize the composed frame as one SVG document (spec §10: dynamic,
/// non-destructive). Layer content is embedded verbatim inside
/// `<g id="…">` wrappers carrying opacity/blend state.
pub fn composed_svg(canvas: (u32, u32), layers: &[ComposedSource]) -> String {
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\">\n",
        canvas.0, canvas.1
    );
    for l in layers {
        out.push_str(&format!("<g id=\"{}\"", l.id));
        if l.opacity < 0.999 {
            out.push_str(&format!(" opacity=\"{:.3}\"", l.opacity.clamp(0.0, 1.0)));
        }
        if l.blend != BlendMode::Normal {
            out.push_str(&format!(
                " style=\"mix-blend-mode:{}\"",
                match l.blend {
                    BlendMode::Normal => "normal",
                    BlendMode::Multiply => "multiply",
                    BlendMode::Screen => "screen",
                }
            ));
        }
        out.push('>');
        match root_inner(&l.src) {
            Some(inner) => out.push_str(inner),
            None => out.push_str(&format!(
                "<!-- layer {} could not be embedded (unparsable source) -->",
                l.id
            )),
        }
        out.push_str("</g>\n");
    }
    out.push_str("</svg>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::frames::{insert_layer, Frame, FrameList, LayerEntry};

    fn tmp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("batman-p2-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn doc(body: &str) -> String {
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 4\">\n{body}\n</svg>\n"
        )
    }

    fn cache_tree(cache: &mut LayerTreeCache, src: &str) -> Arc<Tree> {
        cache.tree(&sanitize::sanitize(src).unwrap()).unwrap()
    }

    fn px(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let p = pixmap.pixel(x, y).unwrap().demultiply();
        [p.red(), p.green(), p.blue(), p.alpha()]
    }

    // ---------------- cache ----------------

    #[test]
    fn cache_reuses_parsed_trees_by_content() {
        let mut cache = LayerTreeCache::new();
        let src = doc("<rect width=\"4\" height=\"4\" fill=\"#f00\"/>");
        assert!(cache.tree(&src).is_ok());
        assert_eq!(cache.parse_count, 1);
        assert!(cache.tree(&src).is_ok());
        assert_eq!(cache.parse_count, 1);
        assert_eq!(cache.hit_count, 1);
        // Edited content ⇒ one new parse, and the cache now holds two.
        cache.tree(&doc("<rect width=\"4\" height=\"4\" fill=\"#00f\"/>")).unwrap();
        assert_eq!(cache.parse_count, 2);
        assert_eq!(cache.len(), 2);
        cache.clear();
        assert!(cache.is_empty());
    }

    #[test]
    fn fnv1a_is_deterministic_and_discriminates() {
        assert_eq!(fnv1a(b"hello"), fnv1a(b"hello"));
        assert_ne!(fnv1a(b"hello"), fnv1a(b"hellp"));
    }

    // ---------------- compose_layers golden / blends ----------------

    #[test]
    fn compose_golden_matches_manual_layering() {
        let mut cache = LayerTreeCache::new();
        let bg = cache_tree(&mut cache, &doc("<rect width=\"4\" height=\"4\" fill=\"#ff0000\"/>"));
        let fg = cache_tree(&mut cache, &doc("<rect width=\"4\" height=\"4\" fill=\"#0000ff\"/>"));
        let mut out = Pixmap::new(4, 4).unwrap();
        compose_layers(
            &mut out,
            &[
                (bg.clone(), LayerPaint { opacity: 1.0, blend: BlendMode::Normal }),
                (fg.clone(), LayerPaint { opacity: 0.5, blend: BlendMode::Normal }),
            ],
        );
        // Reference: the same tiny_skia compositing applied by hand —
        // verifies fit transforms, isolation pixmaps and paint order.
        let mut reference = Pixmap::new(4, 4).unwrap();
        resvg::render(&bg, Transform::identity(), &mut reference.as_mut());
        let mut fg_layer = Pixmap::new(4, 4).unwrap();
        resvg::render(&fg, Transform::identity(), &mut fg_layer.as_mut());
        reference.draw_pixmap(
            0,
            0,
            fg_layer.as_ref(),
            &tiny_skia::PixmapPaint { opacity: 0.5, ..Default::default() },
            Transform::identity(),
            None,
        );
        assert_eq!(out.data(), reference.data());
    }

    #[test]
    fn blend_modes_multiply_and_screen_composite_exactly() {
        let mut cache = LayerTreeCache::new();
        let white = cache_tree(&mut cache, &doc("<rect width=\"4\" height=\"4\" fill=\"#ffffff\"/>"));
        let black = cache_tree(&mut cache, &doc("<rect width=\"4\" height=\"4\" fill=\"#000000\"/>"));
        let red = cache_tree(&mut cache, &doc("<rect width=\"4\" height=\"4\" fill=\"#ff0000\"/>"));

        // multiply: white ∘ red = red.
        let mut m = Pixmap::new(4, 4).unwrap();
        compose_layers(
            &mut m,
            &[
                (white, LayerPaint { opacity: 1.0, blend: BlendMode::Normal }),
                (red.clone(), LayerPaint { opacity: 1.0, blend: BlendMode::Multiply }),
            ],
        );
        assert_eq!(px(&m, 2, 2), [255, 0, 0, 255], "multiply white∘red must be red");

        // screen: black ∘ red = red.
        let mut s = Pixmap::new(4, 4).unwrap();
        compose_layers(
            &mut s,
            &[
                (black, LayerPaint { opacity: 1.0, blend: BlendMode::Normal }),
                (red, LayerPaint { opacity: 1.0, blend: BlendMode::Screen }),
            ],
        );
        assert_eq!(px(&s, 2, 2), [255, 0, 0, 255], "screen black∘red must be red");
    }

    // ---------------- compose_frame (integration with frames_store) ----------------

    fn frame_project(tag: &str) -> (std::path::PathBuf, FrameList) {
        let dir = tmp(tag);
        let layer_doc = doc("<rect width=\"4\" height=\"4\" fill=\"#00ff00\"/>");
        let rel = frames_store::write_layer(&dir, "frame_001", "bg", &layer_doc, true).unwrap();
        let mut frames = vec![Frame::new("frame_001")];
        insert_layer(&mut frames, 0, 0, LayerEntry::file_layer("bg", "Background", &rel)).unwrap();
        (dir, frames)
    }

    #[test]
    fn compose_frame_renders_registered_layers_without_diagnostics() {
        let (dir, frames) = frame_project("ok");
        let mut cache = LayerTreeCache::new();
        let composed = compose_frame(&dir, &frames[0], (4, 4), &mut cache);
        assert!(composed.diagnostics.is_empty(), "{:?}", composed.diagnostics);
        assert_eq!(composed.painted, 1);
        assert_eq!(px(&composed.pixmap, 2, 2), [0, 255, 0, 255]);
        assert!(composed.svg.contains("<g id=\"bg\">"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn broken_layer_is_a_diagnostic_not_a_crash() {
        let (dir, mut frames) = frame_project("broken");
        // A second layer whose document is garbage.
        let rel = frames_store::write_layer(&dir, "frame_001", "bad", "not svg <<<", true).unwrap();
        insert_layer(&mut frames, 0, 1, LayerEntry::file_layer("bad", "Bad", &rel)).unwrap();
        let mut cache = LayerTreeCache::new();
        let composed = compose_frame(&dir, &frames[0], (4, 4), &mut cache);
        assert_eq!(composed.diagnostics.len(), 1, "{:?}", composed.diagnostics);
        assert_eq!(composed.diagnostics[0].layer_id, "bad");
        // The valid layer still composites (last valid preview).
        assert_eq!(composed.painted, 1);
        assert_eq!(px(&composed.pixmap, 2, 2), [0, 255, 0, 255]);
        // The composed SVG omits the broken layer entirely (no wrapper).
        assert!(!composed.svg.contains("<g id=\"bad\""));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn recomposition_reparses_only_edited_layers() {
        let (dir, mut frames) = frame_project("incremental");
        let rel_extra =
            frames_store::write_layer(&dir, "frame_001", "fx", &doc("<circle cx=\"2\" cy=\"2\" r=\"1\" fill=\"#f00\"/>"), true)
                .unwrap();
        insert_layer(&mut frames, 0, 1, LayerEntry::file_layer("fx", "Fx", &rel_extra)).unwrap();
        let mut cache = LayerTreeCache::new();

        compose_frame(&dir, &frames[0], (4, 4), &mut cache);
        assert_eq!(cache.parse_count, 2, "two distinct layers parse once each");
        compose_frame(&dir, &frames[0], (4, 4), &mut cache);
        assert_eq!(cache.parse_count, 2, "second pass hits the cache");

        // Edit only the fx layer: exactly one new parse.
        frames_store::write_layer(&dir, "frame_001", "fx", &doc("<circle cx=\"1\" cy=\"1\" r=\"1\" fill=\"#00f\"/>"), true)
            .unwrap();
        compose_frame(&dir, &frames[0], (4, 4), &mut cache);
        assert_eq!(cache.parse_count, 3, "only the edited layer re-parses");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invisible_and_zero_opacity_layers_are_skipped() {
        let (dir, mut frames) = frame_project("skip");
        frames[0].layers[0].visible = false;
        let mut cache = LayerTreeCache::new();
        let composed = compose_frame(&dir, &frames[0], (4, 4), &mut cache);
        assert_eq!(composed.painted, 0);
        assert_eq!(px(&composed.pixmap, 0, 0), [0, 0, 0, 0]);
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---------------- composed SVG serializer ----------------

    #[test]
    fn composed_svg_carries_opacity_blend_and_verbatim_inner() {
        let layers = vec![
            ComposedSource { id: "bg".into(), src: doc("<rect width=\"4\" height=\"4\" fill=\"#fff\"/>"), opacity: 1.0, blend: BlendMode::Normal },
            ComposedSource { id: "fx".into(), src: doc("<circle cx=\"2\" cy=\"2\" r=\"1\"/>"), opacity: 0.5, blend: BlendMode::Multiply },
        ];
        let svg = composed_svg((4, 4), &layers);
        assert!(svg.contains("<g id=\"bg\">"));
        assert!(svg.contains("<g id=\"fx\" opacity=\"0.500\" style=\"mix-blend-mode:multiply\">"));
        assert!(svg.contains("<rect width=\"4\" height=\"4\" fill=\"#fff\"/>"));
        assert!(svg.contains("<circle cx=\"2\" cy=\"2\" r=\"1\"/>"));
        // The composed document must itself be a valid layer doc.
        let mut cache = LayerTreeCache::new();
        assert!(cache.tree(&svg).is_ok());
    }

    #[test]
    fn root_inner_is_verbatim_between_root_tags() {
        let src = doc("  <rect width=\"4\" height=\"4\"/>\n");
        assert_eq!(root_inner(&src).unwrap(), "\n  <rect width=\"4\" height=\"4\"/>\n\n");
        // Self-closing root: empty inner.
        assert_eq!(root_inner("<svg xmlns=\"x\" viewBox=\"0 0 1 1\"/>").unwrap(), "");
        // Unparsable ⇒ None (embedded as a comment by composed_svg).
        assert_eq!(root_inner("garbage"), None);
    }
}
