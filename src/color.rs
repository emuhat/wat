use crate::base::Resources;

/// Conventional palette roles that gizmo colour *defaults* fall back on.
///
/// A host that names these gets unstyled widgets that are legible under any
/// palette, light or dark; a host that names none of them gets the historical
/// black-on-white literals. This is the whole vocabulary a host has to know
/// about — every other colour on a gizmo derives from one of these — so adding
/// to it is a deliberate act, not something a new prop should do casually.
///
/// All lookups go through [`WatColor::themed`], which uses the *optional* name
/// lookup: a role the palette does not define falls through to the caller's
/// literal, never to colour index 0.
pub mod roles {
    /// Main foreground ink: body text, icon tints.
    pub const INK: &str = "primary_text";
    /// Secondary ink: borders, placeholder outlines, dim labels.
    pub const DIM: &str = "primary_dim";
    /// Neutral content surface, and the colour that ink inverts to.
    pub const SURFACE: &str = "neutral_surface_bg";
    /// "This is active/selected".
    pub const ACCENT: &str = "action_primary";
    /// Press feedback on an interactive surface.
    pub const ACCENT_PRESSED: &str = "action_pressed";
    /// Drop shadows.
    pub const SHADOW: &str = "shadow";
    /// Wash composited over cover art. Transparent means "leave it alone";
    /// a dark warm colour at partial alpha dims the artwork and cuts its blue
    /// component, which is what a night mode is actually for.
    pub const COVER_WASH: &str = "cover_wash";
    /// The ring around a draggable knob. Its own role because it has to read
    /// against the knob's *fill* rather than against a page: on a palette
    /// whose accent is light, ink is the wrong side of it.
    pub const KNOB_EDGE: &str = "knob_edge";
}

#[derive(Copy, Clone)]
enum ColorType {
    Inline(skia_safe::Color),
    Indexed(usize),
}

#[derive(Copy, Clone)]
pub struct WatColor {
    color: ColorType,
}

impl WatColor {
    pub fn from(color: skia_safe::Color) -> WatColor {
        WatColor {
            color: ColorType::Inline(color),
        }
    }

    pub fn from_name(name: String, resources: &Resources) -> WatColor {
        WatColor {
            color: ColorType::Indexed(resources.index_from_color_key(name)),
        }
    }

    /// A widget default that prefers the host palette's entry for a
    /// conventional role, falling back to a literal when the palette does not
    /// define that name.
    ///
    /// The result is *indexed* whenever the palette supplied it, so a default
    /// picked this way still follows a runtime palette switch. The fallback
    /// keeps the widget usable under a palette that names nothing.
    pub fn themed(name: &str, fallback: skia_safe::Color, resources: &Resources) -> WatColor {
        match resources.try_index_from_color_key(name) {
            Some(index) => WatColor {
                color: ColorType::Indexed(index),
            },
            None => WatColor::from(fallback),
        }
    }

    pub fn resolve(&self, resources: &Resources) -> skia_safe::Color {
        match self.color {
            ColorType::Inline(color) => color,
            ColorType::Indexed(index) => resources.get_color_from_index(index),
        }
    }
}

/// Row-major colour matrix for the cover/emoji wash, or `None` when the wash is
/// fully transparent and the content should be left alone.
///
/// One matrix does both halves of the treatment: it desaturates toward
/// luminance-preserving grey by the wash's alpha, then blends what is left
/// toward the wash's colour by the same amount. Doing it as a matrix rather
/// than a fill over the top matters for anything that is not a solid
/// rectangle — a matrix touches only the colour channels, so an icon's
/// transparent surround stays transparent instead of picking up a wash-coloured
/// tile.
///
/// The point is that foreign artwork — album covers, emoji — arrives in
/// whatever colours it likes and jars against a restrained dark palette by
/// being both louder and more colourful than anything near it. Content that
/// the app *tints itself* is already wearing a palette colour and must not go
/// through this: washing it would mute the very colour that was chosen for it.
pub fn wash_matrix(wash: skia_safe::Color) -> Option<[f32; 20]> {
    let a = wash.a() as f32 / 255.0;
    if a <= 0.0 {
        return None;
    }
    const LR: f32 = 0.2126;
    const LG: f32 = 0.7152;
    const LB: f32 = 0.0722;
    // Saturation drops to `1 - a`, so a fully opaque wash is fully grey.
    let s = 1.0 - a;
    let (ir, ig, ib) = (LR * a, LG * a, LB * a);
    let k = 1.0 - a; // how much of the desaturated image survives the blend
    let (wr, wg, wb) = (
        wash.r() as f32 / 255.0 * a,
        wash.g() as f32 / 255.0 * a,
        wash.b() as f32 / 255.0 * a,
    );
    Some([
        k * (ir + s), k * ig,       k * ib,       0.0, wr,
        k * ir,       k * (ig + s), k * ib,       0.0, wg,
        k * ir,       k * ig,       k * (ib + s), 0.0, wb,
        0.0,          0.0,          0.0,          1.0, 0.0,
    ])
}

/// The wash paint for an already-resolved wash colour. Gizmos hold the wash as
/// a prop and pass it in; hosts drawing artwork by hand can use
/// [`wash_paint`], which reads the palette role directly.
pub fn wash_paint_for(wash: skia_safe::Color) -> Option<skia_safe::Paint> {
    wash_matrix(wash).map(|m| {
        let mut paint = skia_safe::Paint::default();
        paint.set_anti_alias(true);
        paint.set_color_filter(skia_safe::color_filters::matrix_row_major(&m, None));
        paint
    })
}

/// The wash paint straight from the palette, for a host drawing foreign
/// artwork by hand where there is no gizmo prop to read.
pub fn wash_paint(resources: &Resources) -> Option<skia_safe::Paint> {
    wash_paint_for(
        WatColor::themed(roles::COVER_WASH, skia_safe::Color::TRANSPARENT, resources)
            .resolve(resources),
    )
}
