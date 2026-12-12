//! Arabic-shaped subtitle rendering — replaces the browser's
//! measureText/fillText pipeline (drawSubtitles, lines 777-842).
//!
//! Pipeline: rustybuzz shapes each word (joining forms, ligatures,
//! mark positioning); shaped glyphs are converted to tiny-skia paths
//! via ab_glyph outlines (y-up, flipped to y-down during baking) and
//! filled. Word-level layout reproduces the original's cursor-advance
//! algorithm: greedy wrap at 540 px, RTL placement by word advance,
//! highlight set (punctuation-stripped) plus the spoken-index progress
//! highlight.

use ab_glyph::{Font, FontArc, GlyphId};
use rustybuzz::{Face, UnicodeBuffer};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Shader, Transform};

pub struct FontStore {
    font: FontArc,
    face: Face<'static>,
    /// Per-size shaped-word cache: (size, word) -> (glyphs, width).
    cache: std::sync::Mutex<std::collections::HashMap<(u32, String), (Vec<(u16, f32)>, f32)>>,
}

impl FontStore {
    pub fn from_file(path: &std::path::Path) -> Result<Self, String> {
        let data = std::fs::read(path)
            .map_err(|e| format!("cannot read font {}: {}", path.display(), e))?;
        let leaked: &'static [u8] = Box::leak(data.into_boxed_slice());
        let face = Face::from_slice(leaked, 0)
            .ok_or_else(|| format!("rustybuzz cannot parse font {}", path.display()))?;
        let font = FontArc::try_from_vec(leaked.to_vec())
            .map_err(|e| format!("ab_glyph cannot load font {}: {:?}", path.display(), e))?;
        Ok(Self { font, face, cache: Default::default() })
    }

    /// Shape a word in isolation (matching the original's per-word
    /// fillText layout). Returns shaped glyph (id, advance) pairs and
    /// total advance, at `px` font size.
    pub fn shape_word(&self, word: &str, px: f32) -> (Vec<(u16, f32)>, f32) {
        let key = (px as u32, word.to_string());
        if let Some(hit) = self.cache.lock().unwrap().get(&key) {
            return (hit.0.clone(), hit.1);
        }
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(word);
        buffer.guess_segment_properties();
        let buffer = rustybuzz::shape(&self.face, &[], buffer);
        let units = self.face.units_per_em() as f32;
        let scale = px / units;

        let mut glyphs = Vec::with_capacity(buffer.glyph_infos().len());
        let mut total = 0f32;
        for (info, pos) in buffer.glyph_infos().iter().zip(buffer.glyph_positions().iter()) {
            let adv = pos.x_advance as f32 * scale;
            glyphs.push((info.glyph_id as u16, adv));
            total += adv;
        }
        self.cache.lock().unwrap().insert(key, (glyphs.clone(), total));
        (glyphs, total)
    }

    pub fn measure_word(&self, word: &str, px: f32) -> f32 {
        self.shape_word(word, px).1
    }

    /// Space width: shaped advance of U+0020 at the given size.
    pub fn space_width(&self, px: f32) -> f32 {
        self.measure_word(" ", px)
    }

    /// Bake shaped glyphs into one tiny-skia Path.
    ///
    /// Font::outline(GlyphId) returns the UNSCALED outline in font
    /// units, y-up, origin at the glyph's left baseline point.
    /// tiny-skia is y-down. We scale each point by px/upem, flip y, and
    /// offset by (cursor, baseline): (x, y) -> (cursor + x*s, baseline - y*s).
    fn glyphs_to_path(
        &self,
        glyphs: &[(u16, f32)],
        x_left: f32,
        baseline: f32,
        px: f32,
    ) -> Option<tiny_skia::Path> {
        let upem = self.font.units_per_em().unwrap_or(1000.0);
        let s = px / upem;
        let mut builder = PathBuilder::new();
        let mut cursor = x_left;
        for (gid, adv) in glyphs {
            if let Some(outline) = self.font.outline(GlyphId(*gid)) {
                // One glyph = several contours. Each contour is a
                // continuous sequence of curves sharing endpoints; start
                // a subpath only at the first curve and chain the rest.
                let mut started = false;
                for curve in &outline.curves {
                    // Map a y-up font-unit point to y-down canvas px.
                    let m = |p: ab_glyph::Point| (cursor + p.x * s, baseline - p.y * s);
                    match *curve {
                        ab_glyph::OutlineCurve::Line(p0, p1) => {
                            if !started {
                                let (x0, y0) = m(p0);
                                builder.move_to(x0, y0);
                                started = true;
                            }
                            let (x1, y1) = m(p1);
                            builder.line_to(x1, y1);
                        }
                        ab_glyph::OutlineCurve::Quad(p0, p1, p2) => {
                            if !started {
                                let (x0, y0) = m(p0);
                                builder.move_to(x0, y0);
                                started = true;
                            }
                            let (x1, y1) = m(p1);
                            let (x2, y2) = m(p2);
                            builder.quad_to(x1, y1, x2, y2);
                        }
                        ab_glyph::OutlineCurve::Cubic(p0, p1, p2, p3) => {
                            if !started {
                                let (x0, y0) = m(p0);
                                builder.move_to(x0, y0);
                                started = true;
                            }
                            let (x1, y1) = m(p1);
                            let (x2, y2) = m(p2);
                            let (x3, y3) = m(p3);
                            builder.cubic_to(x1, y1, x2, y2, x3, y3);
                        }
                    }
                }
                builder.close();
            }
            cursor += *adv;
        }
        builder.finish()
    }

    /// Draw one shaped word at (x_left, baseline).
    pub fn draw_shaped(
        &self,
        pixmap: &mut Pixmap,
        glyphs: &[(u16, f32)],
        x_left: f32,
        baseline: f32,
        px: f32,
        color: Color,
    ) {
        if let Some(path) = self.glyphs_to_path(glyphs, x_left, baseline, px) {
            let mut paint = Paint::default();
            paint.shader = Shader::SolidColor(color);
            paint.anti_alias = true;
            pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    /// Centered shaped text (title, card text). `transform` applies to
    /// the whole baked path.
    pub fn draw_shaped_centered(
        &self,
        pixmap: &mut Pixmap,
        text: &str,
        cx: f32,
        baseline: f32,
        px: f32,
        color: Color,
        transform: Transform,
    ) {
        if text.is_empty() { return; }
        let (glyphs, width) = self.shape_word(text, px);
        let x_left = cx - width / 2.0;
        if let Some(path) = self.glyphs_to_path(&glyphs, x_left, baseline, px) {
            let mut paint = Paint::default();
            paint.shader = Shader::SolidColor(color);
            paint.anti_alias = true;
            pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
        }
    }
}

/// Port of drawSubtitles (lines 777-842).
pub fn draw_subtitles(
    pixmap: &mut Pixmap,
    font: &FontStore,
    text: &str,
    highlights: &[String],
    local_t: f64,
    canvas_w: f32,
) {
    const MAX_W: f32 = 540.0;
    const LINE_HEIGHT: f32 = 48.0;
    const PX: f32 = 32.0;

    let is_arabic = text.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c));
    let words: Vec<&str> = text.trim().split_whitespace().collect();
    if words.is_empty() { return; }

    // Greedy wrap at MAX_W (lines 786-795)
    let space_w = font.space_width(PX);
    let mut lines: Vec<Vec<&str>> = Vec::new();
    let mut line: Vec<&str> = Vec::new();
    let mut line_w = 0f32;
    for w in &words {
        let word_w = font.measure_word(w, PX);
        if line_w + word_w > MAX_W && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            line_w = 0.0;
        }
        line_w += word_w + space_w;
        line.push(w);
    }
    if !line.is_empty() { lines.push(line); }

    let start_y = 930.0 - (lines.len() as f32 * LINE_HEIGHT) / 2.0;

    // caption panel roundRect(56, startY-36, 608, lines*48+28, 18)
    let panel = rounded_rect(56.0, start_y - 36.0, 608.0, lines.len() as f32 * LINE_HEIGHT + 28.0, 18.0);
    let mut paint = Paint::default();
    paint.shader = Shader::SolidColor(Color::from_rgba8(6, 9, 16, 184)); // 0.72*255
    paint.anti_alias = true;
    pixmap.fill_path(&panel, &paint, FillRule::Winding, Transform::identity(), None);

    // Highlight set: strip punctuation, lowercase (lines 805-806)
    let strip_punct = |s: &str| -> String {
        s.chars()
            .filter(|c| !matches!(c, '.' | ',' | '\u{060C}' | '\u{061B}' | ':' | '!' | '?' | '"' | '\u{00AB}' | '\u{00BB}' | '-' | '\u{2026}'))
            .collect::<String>()
            .trim()
            .to_lowercase()
    };
    let hi_set: std::collections::HashSet<String> = highlights.iter().map(|h| strip_punct(h)).collect();
    let spoken_index = (local_t * words.len() as f64).floor() as usize;

    let mut global_idx = 0usize;
    for (li, ln) in lines.iter().enumerate() {
        let y = start_y + li as f32 * LINE_HEIGHT + 10.0;
        let word_widths: Vec<f32> = ln.iter().map(|w| font.measure_word(w, PX)).collect();
        let total_line_w: f32 = word_widths.iter().sum::<f32>() + space_w * (ln.len().saturating_sub(1)) as f32;

        if is_arabic {
            // RTL: first word at the RIGHT edge, cursor decreases (lines 816-826)
            let mut cursor_x = canvas_w / 2.0 + total_line_w / 2.0;
            for (wi, w) in ln.iter().enumerate() {
                let clean = strip_punct(w);
                let is_hi = hi_set.contains(&clean) || global_idx == spoken_index;
                let color = if is_hi { Color::from_rgba8(245, 197, 24, 255) } else { Color::from_rgba8(244, 247, 255, 255) };
                let (glyphs, w_width) = font.shape_word(w, PX);
                // rustybuzz emits glyphs in visual order (leftmost first
                // for RTL), so drawing from x_left = cursor - width is
                // correct without reversing.
                font.draw_shaped(pixmap, &glyphs, cursor_x - w_width, y, PX, color);
                cursor_x -= word_widths[wi] + space_w;
                global_idx += 1;
            }
        } else {
            // LTR branch (lines 827-837)
            let mut cursor_x = canvas_w / 2.0 - total_line_w / 2.0;
            for (wi, w) in ln.iter().enumerate() {
                let clean = strip_punct(w);
                let is_hi = hi_set.contains(&clean) || global_idx == spoken_index;
                let color = if is_hi { Color::from_rgba8(245, 197, 24, 255) } else { Color::from_rgba8(244, 247, 255, 255) };
                let (glyphs, _) = font.shape_word(w, PX);
                font.draw_shaped(pixmap, &glyphs, cursor_x, y, PX, color);
                cursor_x += word_widths[wi] + space_w;
                global_idx += 1;
            }
        }
    }
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> tiny_skia::Path {
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish().unwrap()
}

/// Title text (background.rs calls this): yellow with shadow.
pub fn draw_text_centered(
    pixmap: &mut Pixmap,
    font: &FontStore,
    text: &str,
    cx: f32,
    baseline: f32,
    px: f32,
    color: Color,
    _shadow: Option<Color>,
) {
    // Shadow pass then color pass (canvas shadowBlur=12 approximated
    // with an offset halo pass).
    if let Some(sc) = _shadow {
        let offset = 2.0;
        font.draw_shaped_centered(pixmap, text, cx + offset, baseline + offset, px, sc, Transform::identity());
    }
    font.draw_shaped_centered(pixmap, text, cx, baseline, px, color, Transform::identity());
}
