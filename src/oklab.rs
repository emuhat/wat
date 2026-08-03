//! sRGB <-> Oklab, for blending colours perceptually.
//!
//! Palette interpolation has to happen in a space where a straight line between
//! two colours looks like a straight line. Lerping sRGB channels dips through
//! muddy, over-dark midpoints; lerping in OKLCh instead has to decide which way
//! round the hue circle to travel and takes odd detours when the two hues are
//! far apart. Oklab is rectangular and perceptually near-uniform, so a plain
//! component-wise lerp is the right primitive and needs no special cases.
//!
//! Alpha is carried alongside rather than through the conversion: it is a
//! coverage fraction, not a colour, and blending it in a colour space would be
//! meaningless.

use skia_safe::Color;

/// An Oklab triple plus straight (non-premultiplied) alpha in 0..1.
#[derive(Copy, Clone, Debug)]
pub struct Oklab {
    pub l: f32,
    pub a: f32,
    pub b: f32,
    pub alpha: f32,
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.max(0.0).powf(1.0 / 2.4) - 0.055
    }
}

impl Oklab {
    pub fn from_color(c: Color) -> Self {
        let r = srgb_to_linear(c.r() as f32 / 255.0);
        let g = srgb_to_linear(c.g() as f32 / 255.0);
        let b = srgb_to_linear(c.b() as f32 / 255.0);

        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();

        Oklab {
            l: 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            a: 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            b: 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
            alpha: c.a() as f32 / 255.0,
        }
    }

    /// Back to sRGB, clamped into gamut.
    ///
    /// A blend of two in-gamut colours can land marginally outside sRGB, so the
    /// clamp is load-bearing rather than defensive. It is a per-channel clip:
    /// a proper gamut mapping would preserve hue better, but the palettes stay
    /// well inside the modest chroma range where the difference is invisible.
    pub fn to_color(self) -> Color {
        let l = (self.l + 0.3963377774 * self.a + 0.2158037573 * self.b).powi(3);
        let m = (self.l - 0.1055613458 * self.a - 0.0638541728 * self.b).powi(3);
        let s = (self.l - 0.0894841775 * self.a - 1.2914855480 * self.b).powi(3);

        let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
        let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
        let b = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;

        let q = |v: f32| (linear_to_srgb(v).clamp(0.0, 1.0) * 255.0).round() as u8;
        Color::from_argb(
            (self.alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            q(r),
            q(g),
            q(b),
        )
    }

    pub fn lerp(self, other: Oklab, t: f32) -> Oklab {
        let t = t.clamp(0.0, 1.0);
        let mix = |x: f32, y: f32| x + (y - x) * t;
        Oklab {
            l: mix(self.l, other.l),
            a: mix(self.a, other.a),
            b: mix(self.b, other.b),
            alpha: mix(self.alpha, other.alpha),
        }
    }
}

/// Blend two colours in Oklab. `t = 0` yields `a`, `t = 1` yields `b`.
pub fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    Oklab::from_color(a).lerp(Oklab::from_color(b), t).to_color()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(c: Color) -> (u8, u8, u8) {
        (c.r(), c.g(), c.b())
    }

    #[test]
    fn round_trips_within_a_step() {
        for c in [
            Color::from_argb(255, 0, 0, 0),
            Color::from_argb(255, 255, 255, 255),
            Color::from_argb(255, 0x34, 0x44, 0x55),
            Color::from_argb(255, 0x9c, 0xc8, 0x6c),
            Color::from_argb(0x99, 0x1e, 0x2f, 0x41),
        ] {
            let back = Oklab::from_color(c).to_color();
            for (x, y) in [(c.r(), back.r()), (c.g(), back.g()), (c.b(), back.b()), (c.a(), back.a())] {
                assert!((x as i32 - y as i32).abs() <= 1, "{c:?} -> {back:?}");
            }
        }
    }

    #[test]
    fn endpoints_are_exact() {
        let a = Color::from_argb(255, 0x8f, 0xb4, 0xf3);
        let b = Color::from_argb(255, 0x14, 0x1a, 0x38);
        assert_eq!(rgb(lerp_color(a, b, 0.0)), rgb(a));
        assert_eq!(rgb(lerp_color(a, b, 1.0)), rgb(b));
    }

    #[test]
    fn midpoint_lightness_lands_between_not_below() {
        // The failure mode of lerping raw sRGB: the midpoint of two mid-tones
        // comes out darker than either. Oklab's should sit between them.
        let a = Color::from_argb(255, 255, 0, 0);
        let b = Color::from_argb(255, 0, 0, 255);
        let mid = Oklab::from_color(lerp_color(a, b, 0.5));
        let (la, lb) = (Oklab::from_color(a).l, Oklab::from_color(b).l);
        assert!(mid.l >= la.min(lb) - 0.01 && mid.l <= la.max(lb) + 0.01,
                "midpoint L {} outside [{}, {}]", mid.l, la.min(lb), la.max(lb));
    }

    #[test]
    fn alpha_blends_independently_of_colour() {
        let a = Color::from_argb(0x00, 0, 0, 0);
        let b = Color::from_argb(0xff, 255, 255, 255);
        assert_eq!(lerp_color(a, b, 0.5).a(), 128);
    }

    #[test]
    fn t_is_clamped() {
        let a = Color::from_argb(255, 10, 20, 30);
        let b = Color::from_argb(255, 200, 210, 220);
        assert_eq!(rgb(lerp_color(a, b, -5.0)), rgb(a));
        assert_eq!(rgb(lerp_color(a, b, 5.0)), rgb(b));
    }
}
