//! Tiny color-blend helper shared across data sources.
//!
//! Both list and grid data sources use it to fade text (and other
//! two-state visuals) between a base color and a "pressed" color as the
//! selection animation's `alpha` moves 0 → 255 → 0.

use skia_safe::Color;

/// Linear blend between `base` and `pressed` by `alpha` (0 = all base,
/// 255 = all pressed). Output alpha is forced to `base`'s alpha.
pub fn blend_rgb(base: Color, pressed: Color, alpha: u8) -> Color {
    let a = alpha as f32 / 255.0;
    let lerp = |b: u8, t: u8| (b as f32 * (1.0 - a) + t as f32 * a).round() as u8;
    Color::from_argb(
        base.a(),
        lerp(base.r(), pressed.r()),
        lerp(base.g(), pressed.g()),
        lerp(base.b(), pressed.b()),
    )
}
