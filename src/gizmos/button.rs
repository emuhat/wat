use crate::base::PropType;
use crate::base::Resources;
use crate::color::{roles, WatColor};
use crate::helpers::bevel::{
    bevel_edge_colors, bevel_fill_shader, draw_two_tone_edge, BEVEL_EDGE_WIDTH,
};
use crate::helpers::pressable::Pressable;
use crate::node::WatNode;
use crate::parse_helpers;
use crate::parse_helpers::get_string_prop;
use skia_safe::color_filters;
use skia_safe::BlendMode;
use skia_safe::{Color, MaskFilter, Paint, Point, RRect, Rect};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

// Fraction of the rect's smaller dimension the icon SVG occupies. Matches
// the historical `scalar = 0.6` argument once baked into LoadedSvg::from_file.
const ICON_SCALE: f32 = 0.6;

// How far a sunk (pressed) button nudges its content down-right, in px. Kept at
// 1px — the bevel invert does the heavy lifting; the nudge is a supporting cue.
const BEVEL_SINK_NUDGE: f32 = 1.0;

// Space between an icon and the text it labels, when a button carries both.
const ICON_TEXT_GAP: f32 = 10.0;

/// How long one sweep takes, left edge to right edge.
const SHIMMER_SWEEP: f32 = 0.5;
/// How often a sweep happens. The gap is the point: a sheen that never stops
/// reads as a progress spinner rather than as something held.
const SHIMMER_CYCLE: f32 = 4.0;
/// Grace after the sweep during which the button still reports `is_animating`.
/// Without it the host's last frame can land mid-travel and the band stays on
/// screen until something else happens to damage the tree — animation stopping
/// is itself a thing that needs one more frame drawn.
const SHIMMER_TAIL: f32 = 0.1;
/// Width of the travelling band, as a fraction of the button's width. Wide
/// enough that its two soft edges never both sit on the face at once — what
/// crosses the button is a broad gradient, not a stripe with sides to it.
const SHIMMER_BAND_FRAC: f32 = 0.75;
/// Lean of the band off vertical. A band with vertical edges sweeping
/// horizontally reads as a wipe — the eye takes the hard vertical edge as the
/// subject. Tilting it turns the same motion into light crossing a surface.
const SHIMMER_TILT_DEG: f32 = 22.0;

// Drop-shadow offset/blur, collapsed toward the surface when the button is
// sunk. Fractions chosen so the shadow shrinks noticeably without vanishing.
const SINK_SHADOW_OFFSET_SCALE: f32 = 0.35;
const SINK_SHADOW_BLUR_SCALE: f32 = 0.6;

fn shadow_params(off_x: f32, off_y: f32, blur: f32, sunk: bool) -> (f32, f32, f32) {
    if sunk {
        (
            off_x * SINK_SHADOW_OFFSET_SCALE,
            off_y * SINK_SHADOW_OFFSET_SCALE,
            blur * SINK_SHADOW_BLUR_SCALE,
        )
    } else {
        (off_x, off_y, blur)
    }
}

enum ButtonShape {
    RoundedRect,
    Circle,
}

pub struct ButtonGizmo {
    pub text: Option<String>,
    pub text_color: WatColor,
    pub text_size: f32,
    pub font_index: Option<usize>,
    pub active: bool,
    pub enabled: bool,
    pub visible: bool,
    pub shadow: bool,
    pub active_color: Option<WatColor>,
    pub navline_color: Option<WatColor>,
    pub navline: bool,
    tint_color: WatColor,
    icon_tinted: bool,
    /// Applied only when `icon_tinted` is false — see `wat::color::wash_matrix`.
    wash_color: WatColor,
    /// Colour of the sweeping highlight. Transparent (the default) disables it
    /// outright, whatever `shimmer` says.
    shimmer_color: WatColor,
    /// When the current shimmer began, or `None` when it is off. Stored rather
    /// than free-running so each sweep starts at the left edge the moment the
    /// caller turns it on.
    shimmer_since: Option<std::time::Instant>,
    /// Silhouette shadow behind the icon, shaped by the glyph's own alpha.
    /// Distinct from `shadow_color`, which shadows the button's *shape* and
    /// so does nothing for a button with no fill. Transparent = off.
    icon_shadow_color: WatColor,
    icon_shadow_offset: (f32, f32),
    icon_shadow_blur: f32,
    shape: ButtonShape,
    /// Optional SVG icon path. Resolved through `Resources::svg_cache` at
    /// render time — the gizmo never holds the decoded image itself, so
    /// changing the icon (`set_icon`) is just a string swap.
    icon: Option<String>,
    shadow_offset_x: f32,
    shadow_offset_y: f32,
    shadow_blur_radius: f32,
    shadow_color: WatColor,
    pressed_color: WatColor,
    /// Optional rounded-rect border stroke. `None` = no border.
    border_color: Option<WatColor>,
    active_border_color: Option<WatColor>,
    border_width: f32,
    corner_radius: f32,
    icon_scale: f32,
    /// Subtle top-left highlight + bottom-right shadow + vertical fill
    /// gradient, derived from `active_color`. Opt-in; off by default.
    bevel: bool,
    bevel_strength: f32,
    /// `press_style = "sink"`: on press, invert the bevel, collapse the drop
    /// shadow toward the surface, and nudge content down-right — instead of the
    /// default color-darken overlay. Only takes effect on beveled, filled
    /// buttons; others fall back to the color-darken overlay.
    sink: bool,
    pub pressable: Pressable,
}

impl ButtonGizmo {
    fn new_empty() -> Self {
        Self {
            text: None,
            text_color: WatColor::from(Color::BLACK),
            text_size: 24.0,
            font_index: None,
            active: true,
            enabled: true,
            visible: true,
            shadow: false,
            active_color: None,
            navline_color: None,
            navline: false,
            tint_color: WatColor::from(Color::WHITE),
            icon_tinted: true,
            wash_color: WatColor::from(Color::TRANSPARENT),
            shimmer_color: WatColor::from(Color::TRANSPARENT),
            shimmer_since: None,
            icon_shadow_color: WatColor::from(Color::TRANSPARENT),
            icon_shadow_offset: (0.0, 1.0),
            icon_shadow_blur: 2.0,
            shape: ButtonShape::RoundedRect,
            icon: None,
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
            shadow_blur_radius: 4.0,
            shadow_color: WatColor::from(Color::from_argb(128, 0, 0, 0)),
            pressed_color: WatColor::from(Color::from_argb(0, 0, 0, 0)),
            border_color: None,
            active_border_color: None,
            border_width: 2.0,
            corner_radius: 20.0,
            icon_scale: ICON_SCALE,
            bevel: false,
            bevel_strength: 1.0,
            sink: false,
            pressable: Pressable::new(),
        }
    }

    /// Apply immutable prop fields from a fresh props map. Preserved runtime
    /// state: `pressed`, `transition`, `on_pressed`.
    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        self.text = get_string_prop(props, "text");
        self.text_color = parse_helpers::get_color_prop(props, "text_color", resources)
            .unwrap_or_else(|| WatColor::themed(roles::INK, Color::BLACK, resources));
        self.text_size = parse_helpers::get_f32_prop(props, "text_size").unwrap_or(24.0);
        self.font_index = resources.index_from_font_key(get_string_prop(props, "font"));
        self.navline = parse_helpers::get_bool_prop(props, "navline").unwrap_or(false);
        self.active_color = parse_helpers::get_color_prop(props, "active_color", resources);
        self.navline_color = parse_helpers::get_color_prop(props, "navline_color", resources);
        // Ink, not white: an icon tint defaulting to white is invisible on every
        // light palette, which is why hosts ended up overriding it everywhere.
        self.tint_color = parse_helpers::get_color_prop(props, "tint_color", resources)
            .unwrap_or_else(|| WatColor::themed(roles::INK, Color::WHITE, resources));
        self.icon_tinted = parse_helpers::get_bool_prop(props, "icon_tinted").unwrap_or(true);
        self.shimmer_color = parse_helpers::get_color_prop(props, "shimmer_color", resources)
            .unwrap_or(WatColor::from(Color::TRANSPARENT));
        self.wash_color = parse_helpers::get_color_prop(props, "wash_color", resources)
            .unwrap_or_else(|| WatColor::themed(roles::COVER_WASH, Color::TRANSPARENT, resources));
        self.icon_shadow_color = parse_helpers::get_color_prop(props, "icon_shadow_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::TRANSPARENT));
        self.icon_shadow_offset = (
            parse_helpers::get_f32_prop(props, "icon_shadow_offset_x").unwrap_or(0.0),
            parse_helpers::get_f32_prop(props, "icon_shadow_offset_y").unwrap_or(1.0),
        );
        self.icon_shadow_blur = parse_helpers::get_f32_prop(props, "icon_shadow_blur").unwrap_or(2.0);
        self.shadow_color = parse_helpers::get_color_prop(props, "shadow_color", resources)
            .unwrap_or_else(|| {
                WatColor::themed(roles::SHADOW, Color::from_argb(128, 0, 0, 0), resources)
            });
        self.active = parse_helpers::get_bool_prop(props, "active").unwrap_or(true);
        self.enabled = parse_helpers::get_bool_prop(props, "enabled").unwrap_or(true);
        self.visible = parse_helpers::get_bool_prop(props, "visible").unwrap_or(true);
        self.shadow_offset_x = parse_helpers::get_f32_prop(props, "shadow_offset_x").unwrap_or(0.0);
        self.shadow_offset_y = parse_helpers::get_f32_prop(props, "shadow_offset_y").unwrap_or(0.0);
        self.shadow_blur_radius =
            parse_helpers::get_f32_prop(props, "shadow_blur_radius").unwrap_or(4.0);
        self.shadow = parse_helpers::get_bool_prop(props, "shadow").unwrap_or(false);
        self.pressed_color = parse_helpers::get_color_prop(props, "pressed_color", resources)
            .unwrap_or_else(|| {
                // Optional lookup with a transparent fallback. The loud
                // `from_name` used to be here, which returns colour index 0 for
                // a palette that does not define this name — a real colour,
                // painted as a press tint, plus an error line every parse.
                // Drawing nothing is the correct failure.
                WatColor::themed(
                    roles::ACCENT_PRESSED,
                    Color::from_argb(0, 0, 0, 0),
                    resources,
                )
            });
        self.border_color = parse_helpers::get_color_prop(props, "border_color", resources)
            .or_else(|| parse_helpers::get_color_prop(props, "stroke_color", resources));
        self.active_border_color = parse_helpers::get_color_prop(props, "active_border_color", resources);
        self.border_width = parse_helpers::get_f32_prop(props, "border_width").unwrap_or(2.0);
        self.corner_radius = parse_helpers::get_f32_prop(props, "corner_radius").unwrap_or(20.0);
        self.icon_scale = parse_helpers::get_f32_prop(props, "icon_scale").unwrap_or(ICON_SCALE);
        self.bevel = parse_helpers::get_bool_prop(props, "bevel").unwrap_or(false);
        self.bevel_strength =
            parse_helpers::get_f32_prop(props, "bevel_strength").unwrap_or(1.0).clamp(0.0, 1.0);
        self.sink = get_string_prop(props, "press_style").as_deref() == Some("sink");
        self.shape = match get_string_prop(props, "shape").as_deref() {
            Some("circle") => ButtonShape::Circle,
            _ => ButtonShape::RoundedRect,
        };

        self.icon = get_string_prop(props, "icon");
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<ButtonGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }

    /// Variant used by callers (notably `ListGizmo`'s back button) that own
    /// their button's rect externally rather than via a Lua `rect = {...}`
    /// prop. The render path resolves the icon through the SVG cache using
    /// whatever rect is current, so the `opt_rect` argument is no longer
    /// required for sizing — kept for API compatibility.
    pub fn from_parsed_with_rect(
        props: &HashMap<String, PropType>,
        resources: &Resources,
        _opt_rect: Option<skia_safe::Rect>,
    ) -> Rc<RefCell<ButtonGizmo>> {
        Self::from_parsed(props, resources)
    }

    /// How far outside its rect this button can paint, in px. Both shapes draw
    /// a blurred drop shadow when `shadow` is set; a Gaussian mask filter
    /// reaches about 3 sigma past the offset edge.
    fn ink_bleed(&self) -> f32 {
        if !self.shadow {
            return 0.0;
        }
        // Both shapes draw their shadow from the pack's offset/blur props.
        self.shadow_offset_x.abs().max(self.shadow_offset_y.abs()) + self.shadow_blur_radius * 3.0
    }

    /// The button's resting fill color, before any press feedback. Transparent
    /// when inactive or when no `active_color` was set.
    fn unpressed_fill(&self, resources: &Resources) -> Color {
        if self.active {
            self.active_color
                .as_ref()
                .map(|c| c.resolve(resources))
                .unwrap_or(Color::from_argb(0, 0, 0, 0))
        } else {
            Color::from_argb(0, 0, 0, 0)
        }
    }

    /// Whether the sink press style governs this button at all — beveled, filled,
    /// and opted in. When true the color-darken overlay is suppressed in favor of
    /// the geometric press feedback (bevel invert / shadow collapse / nudge).
    fn sink_governs(&self, resources: &Resources) -> bool {
        self.sink && self.bevel && self.unpressed_fill(resources).a() > 0
    }

    /// Whether the button is drawn sunk *right now* — sink-governed and pressed.
    fn is_sunk(&self, resources: &Resources) -> bool {
        self.sink_governs(resources) && self.pressable.pressed
    }

    fn draw_circle(
        &self,
        rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let sunk = self.is_sunk(resources);
        let center = Point::new(
            rect.left() + rect.width() * 0.5,
            rect.top() + rect.height() * 0.5,
        );

        let radius = rect.width().min(rect.height()) * 0.5;

        // Draw drop shadow. When sunk, collapse it toward the surface — smaller
        // offset and blur read as "the button pressed closer to the panel".
        if self.shadow {
            let (soff_x, soff_y, sblur) = shadow_params(
                self.shadow_offset_x,
                self.shadow_offset_y,
                self.shadow_blur_radius,
                sunk,
            );
            let mut shadow_paint = Paint::default();
            shadow_paint.set_color(self.shadow_color.resolve(&resources));
            shadow_paint.set_anti_alias(true);

            let blur = MaskFilter::blur(skia_safe::BlurStyle::Normal, sblur, None);
            shadow_paint.set_mask_filter(blur);

            let shadow_offset = Point::new(center.x + soff_x, center.y + soff_y);
            canvas.draw_circle(shadow_offset, radius, &shadow_paint);
        }

        let unpressed_color = self.unpressed_fill(resources);

        let final_pressed_color = self.pressed_color.resolve(&resources);

        let mut rect_paint = Paint::default();
        rect_paint.set_anti_alias(true);
        let has_fill = unpressed_color.a() > 0;
        if self.bevel && has_fill {
            rect_paint.set_shader(bevel_fill_shader(rect, unpressed_color, self.bevel_strength, sunk));
        }
        rect_paint.set_color(unpressed_color);
        canvas.draw_circle(center, radius, &rect_paint);
        rect_paint.set_shader(None);

        if self.bevel && has_fill {
            let ew = BEVEL_EDGE_WIDTH * self.bevel_strength;
            let inner_r = (radius - ew * 0.5).max(0.0);
            let box_rect = Rect::from_xywh(
                center.x - inner_r,
                center.y - inner_r,
                inner_r * 2.0,
                inner_r * 2.0,
            );
            let (tl, br) = bevel_edge_colors(self.bevel_strength, 1.0, sunk);
            draw_two_tone_edge(canvas, &box_rect, ew, None, tl, br, |c, p| {
                c.draw_circle(center, inner_r, p);
            });
        }

        // Color-darken press overlay — the fallback feedback for buttons the
        // sink style doesn't govern (non-beveled or unfilled).
        if !self.sink_governs(resources) {
            let pressed_alpha = if let Some(transition) = &self.pressable.transition {
                let pc = final_pressed_color;
                ((transition.value() * pc.a() as f32).round() as u8).min(pc.a())
            } else if self.pressable.pressed {
                final_pressed_color.a()
            } else {
                0
            };
            if pressed_alpha > 0 {
                let pc = final_pressed_color;
                rect_paint.set_color(Color::from_argb(pressed_alpha, pc.r(), pc.g(), pc.b()));
                canvas.draw_circle(center, radius, &rect_paint);
            }
        }
    }

    fn draw_rounded_rect(
        &self,
        rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let sunk = self.is_sunk(resources);
        let rrect = RRect::new_rect_xy(rect, self.corner_radius, self.corner_radius);

        if self.shadow {
            let (soff_x, soff_y, sblur) = shadow_params(
                self.shadow_offset_x,
                self.shadow_offset_y,
                self.shadow_blur_radius,
                sunk,
            );
            let mut shadow_paint = Paint::default();
            shadow_paint.set_color(self.shadow_color.resolve(&resources));
            shadow_paint.set_anti_alias(true);
            shadow_paint.set_mask_filter(MaskFilter::blur(
                skia_safe::BlurStyle::Normal,
                sblur,
                None,
            ));

            let shadow_rrect = rrect.with_offset(Point::new(soff_x, soff_y));

            canvas.draw_rrect(shadow_rrect, &shadow_paint);
        }

        let unpressed_color = self.unpressed_fill(resources);

        let final_pressed_color = self.pressed_color.resolve(&resources);

        let mut rect_paint = Paint::default();
        rect_paint.set_anti_alias(true);
        let has_fill = unpressed_color.a() > 0;
        if self.bevel && has_fill {
            rect_paint.set_shader(bevel_fill_shader(rect, unpressed_color, self.bevel_strength, sunk));
        }
        rect_paint.set_color(unpressed_color);
        canvas.draw_rrect(rrect, &rect_paint);
        rect_paint.set_shader(None);

        // Inner bevel edge: highlight along the top+left edges, shadow along the
        // bottom+right, meeting at the two diagonal corners. Inset half the
        // stroke width so it sits fully inside the fill rather than straddling
        // the outline. Inverts when sunk so the shadow runs the whole top+left.
        if self.bevel && has_fill {
            let ew = BEVEL_EDGE_WIDTH * self.bevel_strength;
            let inset = ew * 0.5;
            let inner = rect.with_inset((inset, inset));
            let r = (self.corner_radius - inset).max(0.0);
            let inner_rrect = RRect::new_rect_xy(inner, r, r);
            let (tl, br) = bevel_edge_colors(self.bevel_strength, 1.0, sunk);
            draw_two_tone_edge(canvas, &inner, ew, None, tl, br, |c, p| {
                c.draw_rrect(inner_rrect, p);
            });
        }

        // Color-darken press overlay — the fallback feedback for buttons the
        // sink style doesn't govern (non-beveled or unfilled).
        if !self.sink_governs(resources) {
            let pressed_alpha = if let Some(transition) = &self.pressable.transition {
                let pc = final_pressed_color;
                ((transition.value() * pc.a() as f32).round() as u8).min(pc.a())
            } else if self.pressable.pressed {
                final_pressed_color.a()
            } else {
                0
            };
            if pressed_alpha > 0 {
                let pc = final_pressed_color;
                rect_paint.set_color(Color::from_argb(pressed_alpha, pc.r(), pc.g(), pc.b()));
                canvas.draw_rrect(rrect, &rect_paint);
            }
        }

        let effective_border = if self.active {
            self.active_border_color.as_ref().or(self.border_color.as_ref())
        } else {
            self.border_color.as_ref()
        };
        if let Some(border_color) = effective_border {
            let mut stroke_paint = Paint::default();
            stroke_paint.set_anti_alias(true);
            stroke_paint.set_style(skia_safe::PaintStyle::Stroke);
            stroke_paint.set_stroke_width(self.border_width);
            stroke_paint.set_color(border_color.resolve(&resources));
            canvas.draw_rrect(rrect, &stroke_paint);
        }
    }

    /// Draw the icon, with a silhouette shadow behind it when one is set.
    fn draw_icon(
        &self,
        canvas: &skia_safe::canvas::Canvas,
        svg: &crate::helpers::svg::LoadedSvg,
        x: f32,
        y: f32,
        paint: Option<&Paint>,
        resources: &Resources,
    ) {
        let shadow = self.icon_shadow_color.resolve(resources);
        if shadow.a() > 0 {
            svg.draw_with_shadow(
                canvas, x, y, shadow, self.icon_shadow_offset, self.icon_shadow_blur, paint,
            );
        } else {
            svg.draw_with_tint(canvas, x, y, paint);
        }
    }

    /// Shaped width of this button's label, or `None` when it has no text.
    ///
    /// Owns its font handling rather than sharing the render path's, because
    /// the fallback typeface is a local: returning only the measurement keeps
    /// it from escaping. Shaping goes through the cache, so measuring here and
    /// drawing later does not shape twice.
    fn shaped_text_width(&self, resources: &Resources) -> Option<f32> {
        let text = self.text.as_ref()?;
        let owned_font;
        let font_ref = match self.font_index {
            Some(font_index) => resources.get_font_from_index(font_index),
            None => {
                owned_font = crate::base::default_bold_font(self.text_size);
                &owned_font
            }
        };
        Some(resources.shape_text(font_ref, text).width)
    }

    /// Retint the icon. Takes a `WatColor` rather than a resolved `Color` so
    /// an indexed one keeps following palette switches — a button built by a
    /// parent gizmo (see `ListGizmo`'s header back/home pair) has no props of
    /// its own to carry the binding.
    pub fn set_tint_color(&mut self, color: WatColor) {
        self.tint_color = color;
    }

    pub fn set_on_pressed<F>(&mut self, f: F)
    where
        F: FnMut() + 'static,
    {
        self.pressable.set_on_pressed(f);
    }

    /// Wire a long-press handler. `secs` is how long the button must be held
    /// before `callback` fires (once per press). Holding past the threshold
    /// suppresses the normal click on release.
    pub fn set_on_long_press<F>(&mut self, secs: f32, f: F)
    where
        F: FnMut() + 'static,
    {
        self.pressable.set_on_long_press(secs, f);
    }

    /// Start or stop the sweeping highlight. Idempotent: turning it on while
    /// it is already on does not restart the sweep mid-travel.
    ///
    /// Costs frames for as long as it is on — `is_animating` reports it, which
    /// is what keeps the host rendering — so callers are expected to turn it
    /// off again rather than leave it running as a decoration.
    pub fn set_shimmer(&mut self, on: bool) {
        match (on, self.shimmer_since.is_some()) {
            (true, false) => self.shimmer_since = Some(std::time::Instant::now()),
            (false, true) => self.shimmer_since = None,
            _ => {}
        }
    }

    pub fn shimmering(&self) -> bool {
        self.shimmer_since.is_some()
    }

    /// Where we are in the current cycle, or `None` when shimmer is off.
    fn shimmer_phase(&self) -> Option<f32> {
        let since = self.shimmer_since?;
        Some((since.elapsed().as_secs_f32() / SHIMMER_CYCLE).fract() * SHIMMER_CYCLE)
    }

    /// A band of light crossing the face, clipped to the button's own shape.
    ///
    /// Drawn over the fill and under the icon: passing it across the glyph too
    /// would be the more literal "shimmer", but these buttons carry an inverted
    /// glyph on a saturated chip, and washing over that costs exactly the
    /// contrast the inversion was for.
    fn draw_shimmer(
        &self,
        rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let Some(since) = self.shimmer_since else { return };
        let color = self.shimmer_color.resolve(resources);
        if color.a() == 0 {
            return;
        }

        let _ = since;
        // Only the first `SHIMMER_SWEEP` of each cycle draws anything.
        let Some(phase) = self.shimmer_phase() else { return };
        if phase > SHIMMER_SWEEP {
            return;
        }
        let t = phase / SHIMMER_SWEEP;

        let band = rect.width() * SHIMMER_BAND_FRAC;

        // Travel is measured along the sweep direction rather than along x, so
        // the tilt doesn't shorten it: project the rect's corners onto that
        // direction and run the band from clear of one end to clear of the
        // other. At tilt 0 this reduces to the old left-edge-to-right-edge
        // walk; tilted, it also covers the corners that now lead and trail.
        let (sin_t, cos_t) = SHIMMER_TILT_DEG.to_radians().sin_cos();
        let (dx, dy) = (cos_t, sin_t);
        let corners = [
            (rect.left(), rect.top()),
            (rect.right(), rect.top()),
            (rect.left(), rect.bottom()),
            (rect.right(), rect.bottom()),
        ];
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for (x, y) in corners {
            let s = x * dx + y * dy;
            lo = lo.min(s);
            hi = hi.max(s);
        }
        let start = lo - band + (hi - lo + band) * t;
        // Points on the axis through the origin: a linear gradient only cares
        // about the component along its own direction, so this places the band
        // without needing a rotation on the canvas.
        let p0 = Point::new(dx * start, dy * start);
        let p1 = Point::new(dx * (start + band), dy * (start + band));

        let shader = skia_safe::gradient_shader::linear(
            (p0, p1),
            skia_safe::gradient_shader::GradientShaderColors::Colors(&[
                Color::from_argb(0, color.r(), color.g(), color.b()),
                color,
                Color::from_argb(0, color.r(), color.g(), color.b()),
            ]),
            Some(&[0.0f32, 0.5, 1.0][..]),
            skia_safe::TileMode::Clamp,
            None,
            None,
        );
        let Some(shader) = shader else { return };

        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_shader(shader);

        canvas.save();
        match self.shape {
            ButtonShape::Circle => {
                let center = Point::new(
                    rect.left() + rect.width() * 0.5,
                    rect.top() + rect.height() * 0.5,
                );
                let radius = rect.width().min(rect.height()) * 0.5;
                canvas.clip_path(
                    &skia_safe::Path::circle(center, radius, None),
                    skia_safe::ClipOp::Intersect,
                    true,
                );
            }
            ButtonShape::RoundedRect => {
                canvas.clip_rrect(
                    RRect::new_rect_xy(*rect, self.corner_radius, self.corner_radius),
                    skia_safe::ClipOp::Intersect,
                    true,
                );
            }
        }
        canvas.draw_rect(rect, &paint);
        canvas.restore();
    }

    pub fn render_with_rect(
        &self,
        rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        if !self.visible {
            return;
        }
        if !self.enabled {
            // Bounded to the button plus whatever its shadow reaches. `None`
            // would allocate a layer the size of the whole clip — the screen —
            // just to dim one button, and the EQ page keeps two permanently
            // disabled. Same AA caveat as FrameGizmo's layer bound.
            let bleed = self.ink_bleed();
            let bounds = crate::gizmos::frame::whole_pixels(rect.with_outset((bleed, bleed)));
            canvas.save_layer_alpha(bounds, 102); // ~0.4
        }

        match self.shape {
            ButtonShape::Circle => self.draw_circle(&rect, canvas, &resources),
            ButtonShape::RoundedRect => self.draw_rounded_rect(&rect, canvas, &resources),
        }
        self.draw_shimmer(&rect, canvas, &resources);

        // When sunk, nudge the content (icon/nav-line/text) down-right by 1px.
        // The face and bevel are already drawn; only the content shifts, which
        // is the part of the classic pressed look that reads on a touchscreen.
        let sunk = self.is_sunk(resources);
        if sunk {
            canvas.save();
            canvas.translate((BEVEL_SINK_NUDGE, BEVEL_SINK_NUDGE));
        }

        // Icon and text each centre themselves when they are alone. Together
        // they centre as one group — icon, gap, text — which is why the icon
        // has to resolve before anything is placed: its measured width feeds
        // the group's offset.
        let icon_svg = self.icon.as_deref().and_then(|path| {
            let tw = (rect.width() * self.icon_scale) as u32;
            let th = (rect.height() * self.icon_scale) as u32;
            if tw == 0 || th == 0 {
                return None;
            }
            resources.svg_cache.borrow_mut().get(path, tw, th)
        });
        let text_width = self.shaped_text_width(resources);
        let group_gap = match (&icon_svg, text_width) {
            (Some(_), Some(_)) => ICON_TEXT_GAP,
            _ => 0.0,
        };
        let icon_width = icon_svg.as_ref().map_or(0.0, |s| s.width);
        let group_left = rect.left()
            + ((rect.width() - (icon_width + group_gap + text_width.unwrap_or(0.0))) / 2.0).floor();

        if let Some(svg) = &icon_svg {
            let pad_x = if text_width.is_some() {
                group_left - rect.left()
            } else {
                ((rect.width() - svg.width) / 2.0).floor()
            };
            let pad_y = ((rect.height() - svg.height) / 2.0).floor();
            if self.icon_tinted {
                let mut paint = Paint::default();
                paint.set_color_filter(color_filters::blend(
                    self.tint_color.resolve(&resources),
                    BlendMode::SrcIn,
                ));
                self.draw_icon(canvas, svg, rect.left() + pad_x, rect.top() + pad_y,
                               Some(&paint), &resources);
            } else {
                // Untinted means the SVG paints its own colours — an emoji.
                // Foreign artwork, so it takes the palette's wash like a cover.
                let wash = crate::color::wash_paint_for(self.wash_color.resolve(&resources));
                self.draw_icon(canvas, svg, rect.left() + pad_x, rect.top() + pad_y,
                               wash.as_ref(), &resources);
            }
        }

        if self.active {
            let xmargin = 20.0;
            let ymargin = 5.0;
            let height = 5.0;
            let width = rect.width() - xmargin * 2.0;
            let striperect = Rect::from_xywh(
                rect.left() + xmargin,
                rect.top() + rect.height() - ymargin - height,
                width,
                height,
            );

            if let Some(navline_color) = &self.navline_color {
                let mut rect_paint = Paint::default();
                rect_paint.set_color(navline_color.resolve(resources));
                rect_paint.set_anti_alias(true);

                canvas.draw_rrect(RRect::new_rect_xy(striperect, 4.0, 4.0), &rect_paint);
            }
        }

        // draw the text, centered in the button rect. If no font was declared
        // via the `font` prop, fall back to the cached default typeface.
        if let Some(text) = &self.text {
            let owned_font: Option<skia_safe::Font>;
            let font_ref: &skia_safe::Font = if let Some(font_index) = self.font_index {
                resources.get_font_from_index(font_index)
            } else {
                owned_font = Some(crate::base::default_bold_font(self.text_size));
                owned_font.as_ref().unwrap()
            };

            let mut text_paint = Paint::default();
            text_paint.set_anti_alias(true);
            text_paint.set_color(self.text_color.resolve(&resources));

            let shaped = resources.shape_text(font_ref, text);
            // Sits after the icon when there is one; otherwise centred alone.
            let x = if icon_svg.is_some() {
                group_left + icon_width + group_gap
            } else {
                rect.left() + (rect.width() - shaped.width) / 2.0
            };
            let y = rect.top() + (rect.height() + shaped.bounds.height()) / 2.0;

            if let Some(blob) = &shaped.blob {
                canvas.save();
                canvas.clip_rect(rect, skia_safe::ClipOp::Intersect, true);
                canvas.draw_text_blob(blob, (x, y), &text_paint);
                canvas.restore();
            }
        }

        if sunk {
            canvas.restore();
        }

        if !self.enabled {
            canvas.restore();
        }
    }

    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        nodevec[myid].render_bg(canvas, &resources);

        let rect = nodevec[myid].rect;

        self.render_with_rect(&rect, canvas, &resources);
    }

    pub fn update(&mut self) {
        self.pressable.update();
    }

    pub fn is_animating(&self) -> bool {
        // True only across the sweep, not the gap between sweeps: this is what
        // the host polls to decide whether to draw, so reporting the whole
        // cycle would pin it at full frame rate for a button that is mostly
        // sitting still. The poll loop keeps running either way, so the
        // transition back to `true` is picked up when the next sweep starts.
        let sweeping = self
            .shimmer_phase()
            .is_some_and(|phase| phase <= SHIMMER_SWEEP + SHIMMER_TAIL);
        self.pressable.is_animating() || sweeping
    }

    /// Returns true if this release constituted a legitimate click — i.e.
    /// the button was still in the pressed state at the moment of ungrab.
    /// Returns false if the user moved off the button before releasing
    /// (in which case `grab_moved_with_rect` had already cleared `pressed`).
    pub fn ungrab(&mut self) -> bool {
        self.pressable.ungrab()
    }

    /// Claims the press if the button occupies the point at all.
    ///
    /// Disabled is not invisible. A greyed-out button is still an object on
    /// screen, and returning `None` for it let the press carry on down the
    /// tree to whatever was behind — which on the home card is the card
    /// itself, so tapping a disabled `next` opened Now Playing. Anything
    /// drawn over a tappable surface has that shape of bug available to it;
    /// the transport rows just make it easy to hit, since prev/next are
    /// disabled exactly when there is nowhere to skip to.
    ///
    /// So it takes the grab and does nothing with it. Inert because the claim
    /// skips `Pressable::find_grab`: with no press state there is no flash to
    /// suggest it did something, and `ungrab` fires the callback only when
    /// pressed. `visible` still passes through — a button that isn't drawn is
    /// not an object, and hiding one is how a layout takes it out of the way.
    pub fn find_grab(&mut self, myid: usize) -> Option<usize> {
        if !self.visible {
            return None;
        }
        if !self.enabled {
            return Some(myid);
        }
        self.pressable.find_grab(myid)
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.pressable.pressed = false;
            self.pressable.transition = None;
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if !visible {
            self.pressable.pressed = false;
            self.pressable.transition = None;
        }
    }

    /// Swap the button's icon at runtime. The decoded image comes from the
    /// shared SVG cache on the next render — first frame after the swap may
    /// render without an icon if it's a cache miss.
    pub fn set_icon(&mut self, icon: &str) {
        let new_icon = Some(icon.to_string());
        if self.icon == new_icon {
            return;
        }
        self.icon = new_icon;
    }

    /// Cancel an in-progress grab without firing the click callback. Used
    /// when an ambiguous touch gesture resolves into a scroll instead of a
    /// tap — the press should roll back smoothly rather than snap.
    pub fn cancel_grab(&mut self) {
        self.pressable.cancel_grab();
    }

    /// Tracking a finger already inside the grab. Disabled buttons hold a grab
    /// now (see `find_grab`) and must not press under it: `grab_moved_with_rect`
    /// sets `pressed` from containment alone, so without this guard a tap that
    /// wandered a pixel would arm the very callback the grab exists to
    /// swallow.
    pub fn grab_moved_with_rect(&mut self, rect: &skia_safe::Rect, pt: skia_safe::Point) {
        if !self.enabled {
            return;
        }
        self.pressable.grab_moved_with_rect(rect, pt);
    }

    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) {
        self.grab_moved_with_rect(&nodevec[myid].rect, pt);
    }
}

#[cfg(test)]
mod grab_tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    /// A button that records whether its callback ran.
    fn button_with_flag() -> (ButtonGizmo, Rc<Cell<bool>>) {
        let mut b = ButtonGizmo::new_empty();
        let fired = Rc::new(Cell::new(false));
        let f = fired.clone();
        b.pressable.set_on_pressed(move || f.set(true));
        (b, fired)
    }

    /// The bug this pair exists for: a disabled button used to decline the
    /// grab, and the press then found whatever was underneath it — on the home
    /// card, the card's own tap-to-open. Declining is only correct for a
    /// button that isn't there at all.
    #[test]
    fn a_disabled_button_swallows_the_press_instead_of_passing_it_down() {
        let (mut b, _) = button_with_flag();
        b.set_enabled(false);
        assert_eq!(b.find_grab(7), Some(7));
    }

    #[test]
    fn a_hidden_button_still_lets_the_press_through() {
        let (mut b, _) = button_with_flag();
        b.set_visible(false);
        assert_eq!(b.find_grab(7), None);
    }

    /// Swallowing must not look or behave like pressing: no press state, so no
    /// flash on the way down and no callback on the way up.
    #[test]
    fn the_swallowed_press_is_inert() {
        let (mut b, fired) = button_with_flag();
        b.set_enabled(false);
        b.find_grab(7);
        assert!(!b.pressable.pressed, "no press state, so nothing flashes");
        assert!(!b.ungrab(), "release is not a click");
        assert!(!fired.get(), "and the callback never runs");
    }

    /// `grab_moved_with_rect` presses on containment alone, so the guard has to
    /// be there too — otherwise a tap that wandered inside a disabled button
    /// would arm the callback the grab exists to swallow.
    #[test]
    fn moving_within_a_disabled_button_does_not_arm_it() {
        let (mut b, fired) = button_with_flag();
        b.set_enabled(false);
        b.find_grab(7);
        let rect = skia_safe::Rect::from_wh(60.0, 50.0);
        b.grab_moved_with_rect(&rect, skia_safe::Point::new(30.0, 25.0));
        assert!(!b.pressable.pressed);
        assert!(!b.ungrab());
        assert!(!fired.get());
    }

    /// The enabled path is unchanged: grab presses, release fires.
    #[test]
    fn an_enabled_button_still_presses_and_fires() {
        let (mut b, fired) = button_with_flag();
        assert_eq!(b.find_grab(7), Some(7));
        assert!(b.pressable.pressed);
        assert!(b.ungrab());
        assert!(fired.get());
    }
}

#[cfg(test)]
mod shimmer_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A button whose shimmer started `ago` seconds in the past.
    fn shimmering_since(ago: f32) -> ButtonGizmo {
        let mut b = ButtonGizmo::new_empty();
        b.shimmer_since = Some(Instant::now() - Duration::from_secs_f32(ago));
        b
    }

    #[test]
    fn off_by_default() {
        let b = ButtonGizmo::new_empty();
        assert!(!b.shimmering());
        assert!(!b.is_animating());
    }

    /// The whole design rests on this: the host draws while `is_animating`, so
    /// a shimmer that reported the *cycle* rather than the sweep would pin the
    /// frame rate for a button that is mostly sitting still.
    #[test]
    fn animates_across_the_sweep_and_rests_between_them() {
        assert!(shimmering_since(0.0).is_animating(), "sweep start");
        assert!(
            shimmering_since(SHIMMER_SWEEP * 0.5).is_animating(),
            "mid-sweep"
        );
        assert!(
            shimmering_since(SHIMMER_SWEEP + SHIMMER_TAIL * 0.5).is_animating(),
            "the tail still draws, so the frame that erases the band lands"
        );
        assert!(
            !shimmering_since(SHIMMER_SWEEP + SHIMMER_TAIL + 0.1).is_animating(),
            "just past the tail"
        );
        assert!(
            !shimmering_since(SHIMMER_CYCLE * 0.5).is_animating(),
            "the long gap between sweeps"
        );
    }

    /// The gap ends by itself: nothing re-arms the timer, so the next sweep has
    /// to fall out of the phase wrapping.
    #[test]
    fn the_next_sweep_starts_on_its_own() {
        assert!(
            shimmering_since(SHIMMER_CYCLE + 0.05).is_animating(),
            "one full cycle later, sweeping again"
        );
        assert!(
            shimmering_since(SHIMMER_CYCLE * 5.0 + 0.05).is_animating(),
            "and still, five cycles in"
        );
    }

    #[test]
    fn turning_it_on_twice_does_not_restart_the_sweep() {
        let mut b = shimmering_since(0.3);
        let started = b.shimmer_since;
        b.set_shimmer(true);
        assert_eq!(b.shimmer_since, started);
        b.set_shimmer(false);
        assert!(!b.shimmering());
    }
}
