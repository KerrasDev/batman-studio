//! Layer thumbnails (Phase P2 of docs/svg-layer-editor-upgrade-plan.md
//! §5.3 / spec §4 "preview layer thumbnails").
//!
//! [`ThumbCache`] renders a parsed layer tree into a small PNG and
//! caches the encoded bytes by content hash, so the layer manager never
//! re-renders an untouched layer across frames or UI ticks.

use super::fnv1a;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use usvg::Tree;

/// PNG bytes of one thumbnail, keyed by the layer source hash.
pub struct ThumbCache {
    map: HashMap<u64, Arc<Vec<u8>>>,
    /// Test/perf hook: number of actual renders.
    pub render_count: usize,
}

impl Default for ThumbCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ThumbCache {
    pub fn new() -> Self {
        ThumbCache { map: HashMap::new(), render_count: 0 }
    }

    /// Thumbnail PNG for `tree`, whose source hashed to `hash`.
    /// Returns the cached bytes when the hash is known.
    pub fn png(&mut self, src: &str, tree: &Tree, w: u32, h: u32) -> Option<Arc<Vec<u8>>> {
        let hash = fnv1a(src.as_bytes());
        if let Some(png) = self.map.get(&hash) {
            return Some(png.clone());
        }
        let pixmap = render_thumbnail(tree, w, h)?;
        let bytes = encode_png(&pixmap)?;
        self.render_count += 1;
        let arc = Arc::new(bytes);
        self.map.insert(hash, arc.clone());
        Some(arc)
    }

    #[allow(dead_code)] // P8: memory-pressure hooks
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[allow(dead_code)] // P8: memory-pressure hooks
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    #[allow(dead_code)] // P8: memory-pressure hooks
    pub fn clear(&mut self) {
        self.map.clear();
    }
}

/// Render a parsed tree into a `w × h` thumbnail (fit scale, same
/// transform contract as the full-size composition).
pub fn render_thumbnail(tree: &Tree, w: u32, h: u32) -> Option<tiny_skia::Pixmap> {
    let mut pixmap = tiny_skia::Pixmap::new(w, h)?;
    let size = tree.size();
    if size.width() <= 0.0 || size.height() <= 0.0 {
        return None;
    }
    let fit = tiny_skia::Transform::from_scale(
        w as f32 / size.width(),
        h as f32 / size.height(),
    );
    resvg::render(tree, fit, &mut pixmap.as_mut());
    Some(pixmap)
}

/// Premultiplied tiny-skia pixels → straight-alpha PNG bytes.
fn encode_png(pixmap: &tiny_skia::Pixmap) -> Option<Vec<u8>> {
    let mut rgba = Vec::with_capacity((pixmap.width() * pixmap.height() * 4) as usize);
    for p in pixmap.pixels() {
        let d = p.demultiply();
        rgba.extend_from_slice(&[d.red(), d.green(), d.blue(), d.alpha()]);
    }
    let img = image::RgbaImage::from_raw(pixmap.width(), pixmap.height(), rgba)?;
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).ok()?;
    Some(buf.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::svgcompose::sanitize;

    fn tree_of(src: &str) -> Tree {
        Tree::from_str(&sanitize::sanitize(src).unwrap(), &usvg::Options::default(), &usvg::Resolvers::default())
            .unwrap()
    }

    #[test]
    fn thumbnail_renders_nonblank_and_caches() {
        let src = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 8 8\"><rect width=\"8\" height=\"8\" fill=\"#f00\"/></svg>";
        let tree = tree_of(src);
        let pixmap = render_thumbnail(&tree, 16, 16).unwrap();
        let red = pixmap.pixel(8, 8).unwrap().demultiply();
        assert_eq!([red.red(), red.green(), red.blue(), red.alpha()], [255, 0, 0, 255]);

        let mut cache = ThumbCache::new();
        let png = cache.png(src, &tree, 16, 16).unwrap();
        assert_eq!(cache.render_count, 1);
        // Same source again: cache hit, no re-render.
        let again = cache.png(src, &tree, 16, 16).unwrap();
        assert_eq!(cache.render_count, 1);
        assert!(Arc::ptr_eq(&png, &again));
        // Bytes decode as PNG with the right size and content.
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!((decoded.width(), decoded.height()), (16, 16));
        assert_eq!(decoded.get_pixel(8, 8).0, [255, 0, 0, 255]);
    }

    #[test]
    fn degenerate_viewbox_renders_a_blank_thumbnail() {
        // usvg normalizes an invalid viewBox to its default size, so the
        // thumbnail exists but paints nothing.
        let empty = tree_of("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 0 0\"/>");
        let pixmap = render_thumbnail(&empty, 16, 16).unwrap();
        assert!(pixmap.pixels().iter().all(|p| p.alpha() == 0));
    }
}
