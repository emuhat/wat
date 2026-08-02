//! Shared "raised surface" bevel: a vertical fill gradient plus a two-tone
//! inner edge stroke that reads as a lit-from-above, slightly proud face.
//!
//! Originally private to `ButtonGizmo`; lifted here so `RectGizmo` (cards,
//! panels) can wear the same treatment. Everything is driven by a `strength`
//! in 0..1 — the constants below are tuned for a ~50px button, so a large
//! surface like a card wants a much lower strength or the sheen reads as paint.

use skia_safe::{canvas::Canvas, BlurStyle, Color, MaskFilter, Matrix, Paint, Point, Rect, Shader, TileMode};

// --- bevel/depth tuning -----------------------------------------------------
// How far the fill gradient pulls the base color toward white (top) and black
// (bottom), at full strength. Kept low so the effect reads as sheen, not paint.
const BEVEL_FILL_LIGHTEN: f32 = 0.12;
const BEVEL_FILL_DARKEN: f32 = 0.14;
// Alpha of the inner edge highlight (top-left) and shadow (bottom-right), at
// full strength. The edge stroke fades through transparent in the middle.
const BEVEL_EDGE_HIGHLIGHT_ALPHA: f32 = 95.0;
const BEVEL_EDGE_SHADOW_ALPHA: f32 = 80.0;
// Width of that inner edge stroke, in px, at full strength.
pub const BEVEL_EDGE_WIDTH: f32 = 1.5;
// How far, in px along the edge, the highlight takes to cross over into the
// shadow at a diagonal corner. A *distance* rather than an angle: the seam sits
// at the corner either way, but a sweep gradient's stops are angular, and near
// the corner of an elongated box a small angle covers a long run of the long
// edge. The old fixed 0.07-of-a-sweep blend worked out to ~16px on a 50px
// button and ~132px on a 440px card — i.e. it always ate the last ~30% of the
// top edge, which on the card read as the highlight petering out early.
//
// 16px on a square reproduces exactly what that constant used to give, so
// buttons and circles are unchanged; only elongated shapes move.
const BEVEL_EDGE_BLEND_PX: f32 = 18.0;
// ...but never more than this fraction of the shorter side, so a small control
// doesn't end up with a blend wider than the edge it sits on.
const BEVEL_EDGE_BLEND_MAX_FRAC: f32 = 0.32;

/// Half-width of the corner blend, as a fraction of the full sweep (1.0 = 360°).
///
/// Derived so the ramp spans a fixed distance along the long edge either side of
/// the corner: with the corner at angle `atan(h/w)` from the box's centre, a
/// point `d` short of it along the top edge sits at `atan(h / (w - 2d))`, and
/// the difference is the angular half-width we need.
fn corner_blend(w: f32, h: f32) -> f32 {
    if w <= 0.0 || h <= 0.0 {
        return 0.07;
    }
    let short = w.min(h);
    let d = BEVEL_EDGE_BLEND_PX.min(short * BEVEL_EDGE_BLEND_MAX_FRAC);
    // `d` is capped well under half the shorter side, so both denominators stay
    // positive; the max() is belt-and-braces against a degenerate rect.
    let theta_c = (h / w).atan();
    let theta_1 = (h / (w - 2.0 * d).max(1e-3)).atan();
    ((theta_1 - theta_c).to_degrees() / 360.0).clamp(0.002, 0.24)
}

/// Move a color toward white by `amt` (0..1), preserving alpha.
pub fn lighten(c: Color, amt: f32) -> Color {
    let f = |ch: u8| (ch as f32 + (255.0 - ch as f32) * amt).round().clamp(0.0, 255.0) as u8;
    Color::from_argb(c.a(), f(c.r()), f(c.g()), f(c.b()))
}

/// Move a color toward black by `amt` (0..1), preserving alpha.
pub fn darken(c: Color, amt: f32) -> Color {
    let f = |ch: u8| (ch as f32 * (1.0 - amt)).round().clamp(0.0, 255.0) as u8;
    Color::from_argb(c.a(), f(c.r()), f(c.g()), f(c.b()))
}

pub fn with_alpha(c: Color, a: u8) -> Color {
    Color::from_argb(a, c.r(), c.g(), c.b())
}

/// Vertical top-lighter/bottom-darker fill shader derived from `base`, scaled
/// by `strength`. Alpha of `base` is preserved in both stops. When `invert` is
/// set (button sunk) the gradient flips — top darker — so it reads as recessed.
pub fn bevel_fill_shader(rect: &Rect, base: Color, strength: f32, invert: bool) -> Option<Shader> {
    let light = lighten(base, BEVEL_FILL_LIGHTEN * strength);
    let dark = darken(base, BEVEL_FILL_DARKEN * strength);
    let (top, bottom) = if invert { (dark, light) } else { (light, dark) };
    Shader::linear_gradient(
        (
            Point::new(rect.center_x(), rect.top()),
            Point::new(rect.center_x(), rect.bottom()),
        ),
        &[top, bottom][..],
        None,
        TileMode::Clamp,
        None,
        None,
    )
}

/// The two bevel-edge tones: `(top_left, bottom_right)`. Raised puts the light
/// highlight on the top+left and the dark shadow on the bottom+right; `invert`
/// (button sunk) swaps them so the shadow runs the whole top+left — recessed.
///
/// `shadow_scale` attenuates the dark tone alone (1.0 = the classic two-tone
/// bevel). Pulled toward 0 the edge becomes a rim that stays lit the whole way
/// round, brightest at the top — which is how a large panel with its own drop
/// shadow generally reads, the cast shadow already doing the work the dark
/// inner edge does on a small button face.
pub fn bevel_edge_colors(strength: f32, shadow_scale: f32, invert: bool) -> (Color, Color) {
    let hi = with_alpha(
        Color::WHITE,
        (BEVEL_EDGE_HIGHLIGHT_ALPHA * strength).round().clamp(0.0, 255.0) as u8,
    );
    let lo = with_alpha(
        Color::BLACK,
        (BEVEL_EDGE_SHADOW_ALPHA * strength * shadow_scale).round().clamp(0.0, 255.0) as u8,
    );
    if invert {
        (lo, hi)
    } else {
        (hi, lo)
    }
}

/// Stroke a shape's outline as a two-tone bevel: `tl_color` across the top+left
/// edges, `br_color` across the bottom+right, blended by a sweep (angular)
/// gradient centered on `box_rect`. The two tones sit on flat plateaus and fade
/// through each other over a short ramp at the top-right and bottom-left corners
/// (the diagonal seams) rather than butting at a hard edge. The `draw` closure
/// strokes the actual outline — an rrect or a circle — with the paint we hand
/// it, so the same shader serves both shapes and follows rounded corners.
///
/// The sweep is anchored so its two seams fall on the box's real diagonal
/// corners (top-right and bottom-left), not the geometric 45° direction — on an
/// elongated rect those differ, and a fixed 45° would drift the seam partway
/// along the long edge. We keep the stops fixed (seams at pos 0.25 and 0.75,
/// which are always in range) and instead rotate the whole sweep by the corner
/// angle `atan2(w, h)` about the center: 45° for a square/circle (unchanged),
/// opening up as the box elongates so the plateaus still cover whole edges.
///
/// In the rotated frame pos 0 lands at the midpoint of the bottom+right
/// (shadow) arc — equidistant from both corners — so the wrap at pos 0/1 shares
/// the bottom-right tone and adds no seam of its own.
///
/// `blur_sigma` softens the stroke into a glow that falls off either side of
/// the outline. A caller wanting it to read as an *inner* glow — light spilling
/// in from a lit rim, which is what a large panel wants — has to clip to the
/// shape first; the blur itself is symmetric and will spill outward otherwise.
pub fn draw_two_tone_edge(
    canvas: &Canvas,
    box_rect: &Rect,
    stroke_width: f32,
    blur_sigma: Option<f32>,
    tl_color: Color,
    br_color: Color,
    mut draw: impl FnMut(&Canvas, &Paint),
) {
    let center = Point::new(box_rect.center_x(), box_rect.center_y());
    let corner_deg = box_rect.width().atan2(box_rect.height()).to_degrees();
    let local_matrix = Matrix::rotate_deg_pivot(corner_deg, center);

    let r = corner_blend(box_rect.width(), box_rect.height());
    let pos = [0.0, 0.25 - r, 0.25 + r, 0.75 - r, 0.75 + r, 1.0];
    let colors = [br_color, br_color, tl_color, tl_color, br_color, br_color];
    let shader = Shader::sweep_gradient(
        center,
        &colors[..],
        &pos[..],
        TileMode::Clamp,
        None, // angles: full 360° sweep
        None, // flags
        Some(&local_matrix),
    );

    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_style(skia_safe::PaintStyle::Stroke);
    paint.set_stroke_width(stroke_width);
    paint.set_shader(shader);
    if let Some(sigma) = blur_sigma.filter(|s| *s > 0.0) {
        paint.set_mask_filter(MaskFilter::blur(BlurStyle::Normal, sigma, None));
    }
    draw(canvas, &paint);
}

#[cfg(test)]
mod tests {
    use super::*;
    use skia_safe::{surfaces, Color, RRect};

    /// Where, as a fraction across the top edge, does the highlight hand over
    /// to the shadow? The seam is meant to sit on the box's real diagonal
    /// corner, i.e. 1.0.
    fn seam_frac(w: i32, h: i32) -> f32 {
        let mut surface = surfaces::raster_n32_premul((w, h)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::from_argb(255, 128, 128, 128));
        let rect = Rect::from_xywh(2.0, 2.0, w as f32 - 4.0, h as f32 - 4.0);
        let rrect = RRect::new_rect_xy(rect, 6.0, 6.0);
        // Full-strength, pure tones so the crossover is unambiguous.
        draw_two_tone_edge(
            canvas,
            &rect,
            4.0,
            None,
            Color::from_argb(255, 255, 255, 255),
            Color::from_argb(255, 0, 0, 0),
            |c, p| { c.draw_rrect(rrect, p); },
        );
        let img = surface.image_snapshot();
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
        img.read_pixels(&info, &mut pixels, (w * 4) as usize, (0, 0), skia_safe::image::CachingHint::Allow);
        // Walk the top edge; find the last x that is still light.
        let y = 3usize;
        let mut last_light = 0usize;
        for x in 8..(w as usize - 8) {
            let r = pixels[(y * w as usize + x) * 4 + 2];
            if r > 160 {
                last_light = x;
            }
        }
        last_light as f32 / w as f32
    }

    /// The blend used to be a fixed fraction of the sweep, which is an angle —
    /// and near the corner of an elongated box a small angle covers a long run
    /// of the long edge, so the highlight always petered out around 70% across
    /// no matter the shape. Squares were fine; a 440x240 card was not.
    #[test]
    fn highlight_reaches_the_corner_on_elongated_boxes() {
        for (w, h) in [(440, 240), (240, 440), (110, 53)] {
            let f = seam_frac(w, h);
            println!("{w}x{h}: highlight ends at {:.1}% across the top", f * 100.0);
            assert!(
                f > 0.88,
                "{w}x{h}: highlight gives out at {:.1}% across the top edge; \
                 the seam is supposed to sit on the corner",
                f * 100.0
            );
        }
        // A square is where the old fixed blend was tuned, and it should not
        // have moved: its corner blend is inherently a bigger slice of a short
        // edge, so it crosses over earlier by design.
        let sq = seam_frac(50, 50);
        println!("50x50: highlight ends at {:.1}% across the top", sq * 100.0);
        assert!((0.78..0.86).contains(&sq), "square bevel drifted: {sq}");
    }
}
