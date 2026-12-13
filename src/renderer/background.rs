//! Procedural Gotham background + rain + title — port of drawBackground()
//! (lines 710-774). The video-background branch is S6 scope; the
//! procedural branch is complete here.

use super::{RenderContext, TOWERS};
use crate::renderer::subtitles::{draw_text_centered, FontStore};
use tiny_skia::{
    Color, GradientStop, LinearGradient, Paint, Pixmap, Point, RadialGradient, Rect, Shader,
    SpreadMode, Stroke, Transform,
};

/// Cover-fit background video frame (S6 placeholder; unused until then).
#[allow(unused)]
pub fn draw_cover(
    pixmap: &mut Pixmap,
    frame: &image::DynamicImage,
    x: f32, y: f32, w: f32, h: f32,
) {
    let vw = frame.width() as f32;
    let vh = frame.height() as f32;
    if vw == 0.0 || vh == 0.0 { return; }
    let scale = (w / vw).max(h / vh);
    let dw = vw * scale;
    let dh = vh * scale;
    let dx = x + (w - dw) / 2.0;
    let dy = y + (h - dh) / 2.0;
    let rgba = frame.to_rgba8();
    if let Some(cell) = Pixmap::from_vec(
        rgba.to_vec(),
        tiny_skia::IntSize::from_wh(rgba.width(), rgba.height()).unwrap(),
    ) {
        pixmap.draw_pixmap(
            0, 0,
            cell.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            Transform::from_scale(dw / vw, dh / vh).post_translate(dx, dy),
            None,
        );
    }
}

pub fn draw_background(
    pixmap: &mut Pixmap,
    ctx: &RenderContext,
    t: f64,
    font: &FontStore,
    w: f32,
    h: f32,
) {
    // Procedural Gotham night sky (lines 722-727)
    let sky = LinearGradient::new(
        Point::from_xy(0.0, 0.0),
        Point::from_xy(0.0, h),
        vec![
            GradientStop::new(0.0, Color::from_rgba8(10, 16, 32, 255)),
            GradientStop::new(0.55, Color::from_rgba8(25, 36, 59, 255)),
            GradientStop::new(1.0, Color::from_rgba8(13, 17, 26, 255)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ).unwrap_or_else(|| Shader::SolidColor(Color::from_rgba8(10, 16, 32, 255)));
    let mut paint = Paint::default();
    paint.shader = sky;
    if let Some(r) = Rect::from_xywh(0.0, 0.0, w, h) {
        pixmap.fill_rect(r, &paint, Transform::identity(), None);
    }

    // Bat-signal glow (lines 730-735)
    let beam_x = 520.0 + (t * 0.5).sin() as f32 * 45.0;
    let beam = RadialGradient::new(
        Point::from_xy(beam_x, 240.0),
        0.0,
        Point::from_xy(beam_x, 240.0),
        260.0,
        vec![
            GradientStop::new(0.0, Color::from_rgba8(245, 197, 24, 89)),
            GradientStop::new(1.0, Color::from_rgba8(245, 197, 24, 0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ).unwrap_or_else(|| Shader::SolidColor(Color::TRANSPARENT));
    let mut paint = Paint::default();
    paint.shader = beam;
    if let Some(r) = Rect::from_xywh(0.0, 0.0, w, 620.0) {
        pixmap.fill_rect(r, &paint, Transform::identity(), None);
    }

    // skyline (lines 738-739)
    let mut paint = Paint::default();
    paint.shader = Shader::SolidColor(Color::from_rgba8(9, 13, 22, 255));
    for (x, y, tw, th) in TOWERS {
        if let Some(r) = Rect::from_xywh(x, y, tw, th) {
            pixmap.fill_rect(r, &paint, Transform::identity(), None);
        }
    }

    // desk (lines 742-747), default off
    if ctx.project.background.desk {
        paint.shader = Shader::SolidColor(Color::from_rgba8(201, 158, 82, 255));
        if let Some(r) = Rect::from_xywh(0.0, 790.0, w, 490.0) {
            pixmap.fill_rect(r, &paint, Transform::identity(), None);
        }
        paint.shader = Shader::SolidColor(Color::from_rgba8(0, 0, 0, 56));
        if let Some(r) = Rect::from_xywh(0.0, 790.0, w, 12.0) {
            pixmap.fill_rect(r, &paint, Transform::identity(), None);
        }
    }

    // rain (lines 751-761), default on
    if ctx.project.background.rain {
        let mut path = tiny_skia::PathBuilder::new();
        for (x, y, len, spd) in &ctx.raindrops {
            let ry = (((y + t as f32 * spd) % 1280.0) + 1280.0) % 1280.0;
            path.move_to(*x, ry);
            path.line_to(x - 4.0, ry + len);
        }
        if let Some(p) = path.finish() {
            let mut paint = Paint::default();
            paint.shader = Shader::SolidColor(Color::from_rgba8(170, 200, 255, 56));
            let stroke = Stroke { width: 2.0, ..Default::default() };
            pixmap.stroke_path(&p, &paint, &stroke, Transform::identity(), None);
        }
    }

    // Title (lines 763-773): yellow, centered at (360,118)
    draw_text_centered(
        pixmap, font, &ctx.title,
        w / 2.0, 118.0 * (h / 1280.0),
        32.0, Color::from_rgba8(245, 197, 24, 255),
        Some(Color::from_rgba8(0, 0, 0, 191)),
    );
}
