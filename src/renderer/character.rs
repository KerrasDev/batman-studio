//! Procedural character rig — port of drawCharacter() and its helpers
//! (lines 370-616). All geometry constants are the original's; the
//! original Path2D SVG-path strings are parsed with svgtypes and
//! converted to tiny-skia paths.

use crate::project::model::Gesture;
use crate::renderer::subtitles::FontStore;
use crate::timeline::transitions::{EyeState, FrameState};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point,
    RadialGradient, Rect, Shader, SpreadMode, Stroke, Transform,
};

const BODY: &str = "M 105 94 L 93 38 L 136 68 C 155 61 196 61 217 68 L 259 38 L 246 95 C 289 124 306 164 303 206 C 300 264 249 306 175 306 C 92 306 40 256 42 188 C 43 145 68 112 105 94 Z";
const BODY_HI: &str = "M 62 162 C 66 128 92 98 128 84";
const BAT: &str = "M 0 -10 L 3 -6 L 6 -10 L 8 -4 C 15 -5 22 -8 26 -4 C 22 0 20 4 21 8 C 15 5 10 6 7 9 L 0 13 L -7 9 C -10 6 -15 5 -21 8 C -20 4 -22 0 -26 -4 C -22 -8 -15 -5 -8 -4 L -6 -10 L -3 -6 Z";
const TEAR: &str = "M 98 158 C 94 166 92 170 92 173 A 6 6 0 0 0 104 173 C 104 170 102 166 98 158 Z";

/// Parse an SVG path data string into a tiny-skia Path (the original
/// used `new Path2D(d)`). All rig path data uses absolute commands.
fn parse(s: &str) -> Path {
    let mut pb = PathBuilder::new();
    for seg in svgtypes::PathParser::from(s) {
        match seg.expect("static path data must parse") {
            svgtypes::PathSegment::MoveTo { x, y, .. } => pb.move_to(x as f32, y as f32),
            svgtypes::PathSegment::LineTo { x, y, .. } => pb.line_to(x as f32, y as f32),
            svgtypes::PathSegment::Quadratic { x1, y1, x, y, .. } =>
                pb.quad_to(x1 as f32, y1 as f32, x as f32, y as f32),
            svgtypes::PathSegment::CurveTo { x1, y1, x2, y2, x, y, .. } =>
                pb.cubic_to(x1 as f32, y1 as f32, x2 as f32, y2 as f32, x as f32, y as f32),
            svgtypes::PathSegment::ClosePath { .. } => { pb.close(); }
            svgtypes::PathSegment::EllipticalArc { x, y, .. } => {
                // The only arc in the rig (tear) is a tiny 6px arc.
                // Approximate with a line — visually equivalent at this
                // size (documented approximation).
                pb.line_to(x as f32, y as f32);
            }
            _ => unreachable!("unsupported path segment in static data"),
        }
    }
    pb.finish().expect("static path data must build")
}

fn lerp(a: f32, b: f32, t: f32) -> f32 { a + (b - a) * t }
fn clampf(v: f32, a: f32, b: f32) -> f32 { if v < a { a } else if v > b { b } else { v } }

/// Fill then optionally stroke a path under one transform.
fn fill_stroke(
    pixmap: &mut Pixmap,
    path: &Path,
    fill: Shader<'static>,
    stroke: Option<(f32, Color)>,
    transform: Transform,
) {
    let mut paint = Paint::default();
    paint.shader = fill;
    paint.anti_alias = true;
    pixmap.fill_path(path, &paint, FillRule::Winding, transform, None);
    if let Some((w, c)) = stroke {
        let mut spaint = Paint::default();
        spaint.shader = Shader::SolidColor(c);
        spaint.anti_alias = true;
        let stroke = Stroke { width: w, ..Default::default() };
        pixmap.stroke_path(path, &spaint, &stroke, transform, None);
    }
}

/// Port of buildEyePath (lines 380-401).
fn build_eye_path(cx: f32, cy: f32, rx: f32, is_right: bool, p: &EyeState) -> Path {
    let dir = if is_right { -1.0 } else { 1.0 };
    let x_outer = cx - dir * rx;
    let x_inner = cx + dir * rx;
    let tilt = p.brow * 6.0;
    let y_outer = cy - tilt * 0.6;
    let y_inner = cy + tilt * 0.6;
    let lift = p.open * 34.0;
    let arch_offset = (1.0 - p.open) * p.arch * 18.0;
    let inner_lift = lift * clampf(1.0 + p.brow * 0.45, 0.25, 1.15);
    let outer_lift = lift * clampf(1.0 - p.brow * 0.25, 0.4, 1.15);
    let c1x = lerp(x_outer, x_inner, 0.28);
    let c2x = lerp(x_outer, x_inner, 0.72);
    let top_outer_y = y_outer - outer_lift - arch_offset;
    let top_inner_y = y_inner - inner_lift - arch_offset;
    let bot_dip = p.open * 2.0;
    let bot_outer_y = y_outer + bot_dip - arch_offset;
    let bot_inner_y = y_inner + bot_dip - arch_offset;

    let mut pb = PathBuilder::new();
    pb.move_to(x_outer, y_outer);
    pb.cubic_to(c1x, top_outer_y, c2x, top_inner_y, x_inner, y_inner);
    if p.open > 0.04 {
        pb.cubic_to(c2x, bot_inner_y, c1x, bot_outer_y, x_outer, y_outer);
        pb.close();
    }
    pb.finish().unwrap()
}

/// Port of buildMouthGeometry (lines 403-443).
fn build_mouth_geometry(w: f32, open: f32, curve: f32, teeth: f32) -> (Path, Path, Path, f32, f32) {
    let (cx, cy) = (165.0, 186.0);
    let open_px = open * 16.0;
    let smile = curve * 10.0;
    let x_l = cx - w;
    let x_r = cx + w;
    let corner_y = cy - smile * 0.35;
    let upper_ctrl_y = cy - open_px * 0.55 + smile * 0.45;
    let lower_ctrl_y = cy + open_px * 1.15 + smile * 0.95;

    let mut mouth = PathBuilder::new();
    mouth.move_to(x_l, corner_y);
    if open <= 0.05 {
        mouth.quad_to(cx, cy + smile, x_r, corner_y);
    } else {
        mouth.quad_to(cx, upper_ctrl_y, x_r, corner_y);
        mouth.quad_to(cx, lower_ctrl_y, x_l, corner_y);
        mouth.close();
    }

    let jaw_pad_x = ((w - 14.0).max(0.0)) * 0.45;
    let jaw_top_y = 175.0 - open_px * 0.15;
    let jaw_bot_y = 197.0 + open_px * 0.42 + smile.max(0.0) * 0.25;
    let mut jaw = PathBuilder::new();
    jaw.move_to(134.0 - jaw_pad_x, jaw_top_y);
    jaw.quad_to(cx, 167.0 - open_px * 0.12, 196.0 + jaw_pad_x, jaw_top_y);
    jaw.line_to(191.0 + jaw_pad_x, jaw_bot_y);
    jaw.quad_to(cx, jaw_bot_y + 8.0, 139.0 - jaw_pad_x, jaw_bot_y);
    jaw.close();

    let tw = w * 0.72;
    let mut tth = PathBuilder::new();
    tth.move_to(cx - tw, cy - 2.0);
    tth.line_to(cx + tw, cy - 2.0);
    tth.line_to(cx + tw * 0.9, cy + 4.0);
    tth.line_to(cx - tw * 0.9, cy + 4.0);
    tth.close();

    let fill_op = clampf((open - 0.04) / 0.14, 0.0, 1.0);
    let teeth_op = clampf(teeth * ((open - 0.1) / 0.25), 0.0, 1.0);
    (
        mouth.finish().unwrap(),
        jaw.finish().unwrap(),
        tth.finish().unwrap(),
        fill_op,
        teeth_op,
    )
}

/// Port of drawCharacter (lines 445-558), drawn into a 400x360 cell.
/// Transform order preserved: breathing translate, head rotation about
/// (175,230), face translate(lookX, lookY); card and hands follow under
/// the breathing translate only.
pub fn draw_character(cell: &mut Pixmap, s: &FrameState, font: &FontStore) {
    let breath_y = s.breath * 2.2;

    // Head group: translate(175,230) rotate(headTilt) translate(-175,-230)
    let head_transform = Transform::from_translate(175.0, 230.0)
        .post_rotate(s.head_tilt.to_radians())
        .post_translate(-175.0, -230.0);

    let stroke_c = Color::from_rgba8(8, 10, 15, 255);

    // body fill: radial gradient (141,124,182) #354158 -> #1d2433 -> #0d111a
    let body = parse(BODY);
    let body_grad = RadialGradient::new(
        Point::from_xy(141.0, 124.0),
        0.0,
        Point::from_xy(141.0, 124.0),
        182.0,
        vec![
            GradientStop::new(0.0, Color::from_rgba8(53, 65, 88, 255)),
            GradientStop::new(0.58, Color::from_rgba8(29, 36, 51, 255)),
            GradientStop::new(1.0, Color::from_rgba8(13, 17, 26, 255)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ).unwrap_or_else(|| Shader::SolidColor(Color::from_rgba8(29, 36, 51, 255)));
    fill_stroke(cell, &body, body_grad, Some((7.0, stroke_c)), head_transform);

    // rim light #536385 w4 alpha .45 (stroke only)
    let body_hi = parse(BODY_HI);
    let mut rim_paint = Paint::default();
    rim_paint.shader = Shader::SolidColor(Color::from_rgba8(83, 99, 133, 115));
    rim_paint.anti_alias = true;
    let rim_stroke = Stroke { width: 4.0, ..Default::default() };
    cell.stroke_path(&body_hi, &rim_paint, &rim_stroke, head_transform, None);

    // FACE GROUP: translate(lookX, lookY) after the head transform
    let face_transform = Transform::from_translate(s.look_x, s.look_y).post_concat(head_transform);

    // eyes
    let l_eye = build_eye_path(98.0, 144.0, 18.0, false, &s.eye_l);
    let r_eye = build_eye_path(232.0, 146.0, 18.0, true, &s.eye_r);
    let l_op = clampf((s.eye_l.open - 0.04) / 0.12, 0.0, 1.0);
    let r_op = clampf((s.eye_r.open - 0.04) / 0.12, 0.0, 1.0);
    fill_stroke(cell, &l_eye, Shader::SolidColor(Color::from_rgba8(255, 255, 255, (l_op * 255.0) as u8)), Some((5.5, stroke_c)), face_transform);
    fill_stroke(cell, &r_eye, Shader::SolidColor(Color::from_rgba8(255, 255, 255, (r_op * 255.0) as u8)), Some((5.5, stroke_c)), face_transform);

    let (mouth, jaw, tth, fill_op, teeth_op) = build_mouth_geometry(11.0 + s.mouth_open * 5.0, s.mouth_open, s.curve, s.teeth);

    // jaw #efc4a0 stroke w4; mouth rgba(117,29,20,fillOp)
    fill_stroke(cell, &jaw, Shader::SolidColor(Color::from_rgba8(239, 196, 160, 255)), Some((4.0, stroke_c)), face_transform);
    fill_stroke(cell, &mouth, Shader::SolidColor(Color::from_rgba8(117, 29, 20, (fill_op * 255.0) as u8)), Some((5.5, stroke_c)), face_transform);

    // teeth (conditional, alpha)
    if teeth_op > 0.01 {
        fill_stroke(cell, &tth, Shader::SolidColor(Color::from_rgba8(255, 255, 255, (teeth_op * 255.0) as u8)), Some((2.0, stroke_c)), face_transform);
    }

    // tear (conditional)
    if s.tear > 0.01 {
        let tear = parse(TEAR);
        fill_stroke(cell, &tear, Shader::SolidColor(Color::from_rgba8(108, 196, 255, (clampf(s.tear, 0.0, 1.0) * 255.0) as u8)), Some((2.5, stroke_c)), face_transform);
    }

    // BAT SYMBOL (lines 536-547): ellipse 34x18 at (168,218) yellow, then black bat
    let symbol_transform = head_transform.post_translate(168.0, 218.0);
    if let Some(oval) = PathBuilder::from_oval(Rect::from_ltrb(-34.0, -18.0, 34.0, 18.0).unwrap()) {
        fill_stroke(cell, &oval, Shader::SolidColor(Color::from_rgba8(245, 197, 24, 255)), Some((4.0, stroke_c)), symbol_transform);
    }
    let bat = parse(BAT);
    fill_stroke(cell, &bat, Shader::SolidColor(Color::from_rgba8(8, 10, 15, 255)), None, symbol_transform);

    // CARD + HANDS: under the breathing translate only.
    draw_card(cell, s, breath_y, font);
    draw_hands(cell, s.gesture, breath_y);
}

/// Port of drawCard (lines 560-599).
fn draw_card(cell: &mut Pixmap, s: &FrameState, breath_y: f32, font: &FontStore) {
    let g: &Gesture = &s.gesture;
    let (card_w, card_h, card_x) = (150.0, 65.0, 126.0);
    let pivot_y = g.cy + 32.0;
    let stroke_c = Color::from_rgba8(8, 10, 15, 255);

    // rotate about (201, pivotY), under the breathing translate
    let card_transform = Transform::from_translate(0.0, breath_y)
        .post_concat(
            Transform::from_translate(201.0, pivot_y)
                .post_rotate(g.rot.to_radians())
                .post_translate(-201.0, -pivot_y),
        );

    // edge strip: fill + stroke
    if let Some(r) = Rect::from_xywh(card_x, g.cy + 63.0, card_w, 12.0) {
        let edge = PathBuilder::from_rect(r);
        fill_stroke(cell, &edge, Shader::SolidColor(Color::from_rgba8(30, 42, 64, 255)), Some((3.5, stroke_c)), card_transform);
    }

    // paper face: linear gradient, rounded rect r=3
    let paper_grad = LinearGradient::new(
        Point::from_xy(0.0, g.cy),
        Point::from_xy(0.0, g.cy + card_h),
        vec![
            GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, 255)),
            GradientStop::new(0.8, Color::from_rgba8(243, 241, 232, 255)),
            GradientStop::new(1.0, Color::from_rgba8(216, 214, 204, 255)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ).unwrap_or_else(|| Shader::SolidColor(Color::WHITE));
    let round_rect = rounded_rect(card_x, g.cy, card_w, card_h, 3.0);
    fill_stroke(cell, &round_rect, paper_grad, Some((3.5, stroke_c)), card_transform);

    // card text: Arabic, 13px weight 800, centered at (201, g.cy+56)
    font.draw_shaped_centered(
        cell, &s.card, 201.0, g.cy + 56.0, 13.0,
        Color::from_rgba8(28, 34, 46, 255), card_transform,
    );
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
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

/// Port of drawHands (lines 601-616): two radial-gradient circles r=21.
fn draw_hands(cell: &mut Pixmap, g: Gesture, breath_y: f32) {
    let base = Transform::from_translate(0.0, breath_y);
    for cx in [g.lx, g.rx] {
        let cy = g.hy;
        let grad = RadialGradient::new(
            Point::from_xy(cx - 8.8, cy - 11.8),
            0.0,
            Point::from_xy(cx - 8.8, cy - 11.8),
            29.4,
            vec![
                GradientStop::new(0.0, Color::from_rgba8(48, 58, 80, 255)),
                GradientStop::new(1.0, Color::from_rgba8(19, 24, 36, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ).unwrap_or_else(|| Shader::SolidColor(Color::from_rgba8(48, 58, 80, 255)));
        if let Some(circle) = PathBuilder::from_circle(cx, cy, 21.0) {
            fill_stroke(cell, &circle, grad, Some((5.5, Color::from_rgba8(8, 10, 15, 255))), base);
        }
    }
}
