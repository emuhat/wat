use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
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
            .unwrap_or_else(|| WatColor::from(Color::BLACK));
        self.text_size = parse_helpers::get_f32_prop(props, "text_size").unwrap_or(24.0);
        self.font_index = resources.index_from_font_key(get_string_prop(props, "font"));
        self.navline = parse_helpers::get_bool_prop(props, "navline").unwrap_or(false);
        self.active_color = parse_helpers::get_color_prop(props, "active_color", resources);
        self.navline_color = parse_helpers::get_color_prop(props, "navline_color", resources);
        self.tint_color = parse_helpers::get_color_prop(props, "tint_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::WHITE));
        self.icon_tinted = parse_helpers::get_bool_prop(props, "icon_tinted").unwrap_or(true);
        self.shadow_color = parse_helpers::get_color_prop(props, "shadow_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::from_argb(128, 0, 0, 0)));
        self.active = parse_helpers::get_bool_prop(props, "active").unwrap_or(true);
        self.enabled = parse_helpers::get_bool_prop(props, "enabled").unwrap_or(true);
        self.visible = parse_helpers::get_bool_prop(props, "visible").unwrap_or(true);
        self.shadow_offset_x = parse_helpers::get_f32_prop(props, "shadow_offset_x").unwrap_or(0.0);
        self.shadow_offset_y = parse_helpers::get_f32_prop(props, "shadow_offset_y").unwrap_or(0.0);
        self.shadow_blur_radius =
            parse_helpers::get_f32_prop(props, "shadow_blur_radius").unwrap_or(4.0);
        self.shadow = parse_helpers::get_bool_prop(props, "shadow").unwrap_or(false);
        self.pressed_color = parse_helpers::get_color_prop(props, "pressed_color", resources)
            .unwrap_or_else(|| WatColor::from_name("action_pressed".to_string(), resources));
        self.border_color = parse_helpers::get_color_prop(props, "border_color", resources)
            .or_else(|| parse_helpers::get_color_prop(props, "stroke_color", resources));
        self.active_border_color = parse_helpers::get_color_prop(props, "active_border_color", resources);
        self.border_width = parse_helpers::get_f32_prop(props, "border_width").unwrap_or(2.0);
        self.corner_radius = parse_helpers::get_f32_prop(props, "corner_radius").unwrap_or(20.0);
        self.icon_scale = parse_helpers::get_f32_prop(props, "icon_scale").unwrap_or(ICON_SCALE);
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
        match self.shape {
            // draw_rounded_rect's shadow is hardcoded: offset (4, 4), blur 10.
            ButtonShape::RoundedRect => 4.0 + 10.0 * 3.0,
            ButtonShape::Circle => {
                self.shadow_offset_x.abs().max(self.shadow_offset_y.abs())
                    + self.shadow_blur_radius * 3.0
            }
        }
    }

    fn draw_circle(
        &self,
        rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let center = Point::new(
            rect.left() + rect.width() * 0.5,
            rect.top() + rect.height() * 0.5,
        );

        let radius = rect.width().min(rect.height()) * 0.5;

        // Draw drop shadow
        if self.shadow {
            let mut shadow_paint = Paint::default();
            shadow_paint.set_color(self.shadow_color.resolve(&resources));
            shadow_paint.set_anti_alias(true);

            let blur =
                MaskFilter::blur(skia_safe::BlurStyle::Normal, self.shadow_blur_radius, None);
            shadow_paint.set_mask_filter(blur);

            let shadow_offset = Point::new(
                center.x + self.shadow_offset_x,
                center.y + self.shadow_offset_y,
            );
            canvas.draw_circle(shadow_offset, radius, &shadow_paint);
        }

        let unpressed_color = if self.active {
            self.active_color.as_ref().map(|c| c.resolve(&resources)).unwrap_or(Color::from_argb(0, 0, 0, 0))
        } else {
            Color::from_argb(0, 0, 0, 0)
        };

        let final_pressed_color = self.pressed_color.resolve(&resources);

        let mut rect_paint = Paint::default();
        rect_paint.set_anti_alias(true);
        rect_paint.set_color(unpressed_color);
        canvas.draw_circle(center, radius, &rect_paint);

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

    fn draw_rounded_rect(
        &self,
        rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let rrect = RRect::new_rect_xy(rect, self.corner_radius, self.corner_radius);

        if self.shadow {
            let mut shadow_paint = Paint::default();
            shadow_paint.set_color(Color::from_argb(128, 0, 0, 0));
            shadow_paint.set_anti_alias(true);
            shadow_paint.set_mask_filter(MaskFilter::blur(
                skia_safe::BlurStyle::Normal,
                10.0,
                None,
            ));

            let shadow_offset = Point::new(4.0, 4.0);
            let shadow_rrect = rrect.with_offset(shadow_offset);

            canvas.draw_rrect(shadow_rrect, &shadow_paint);
        }

        let unpressed_color = if self.active {
            self.active_color.as_ref().map(|c| c.resolve(&resources)).unwrap_or(Color::from_argb(0, 0, 0, 0))
        } else {
            Color::from_argb(0, 0, 0, 0)
        };

        let final_pressed_color = self.pressed_color.resolve(&resources);

        let mut rect_paint = Paint::default();
        rect_paint.set_anti_alias(true);
        rect_paint.set_color(unpressed_color);
        canvas.draw_rrect(rrect, &rect_paint);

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

        if let Some(path) = self.icon.as_deref() {
            let tw = (rect.width() * self.icon_scale) as u32;
            let th = (rect.height() * self.icon_scale) as u32;
            if tw > 0 && th > 0 {
                if let Some(svg) = resources.svg_cache.borrow_mut().get(path, tw, th) {
                    let pad_x = ((rect.width() - svg.width) / 2.0).floor();
                    let pad_y = ((rect.height() - svg.height) / 2.0).floor();
                    if self.icon_tinted {
                        let mut paint = Paint::default();
                        paint.set_color_filter(color_filters::blend(
                            self.tint_color.resolve(&resources),
                            BlendMode::SrcIn,
                        ));
                        svg.draw_with_tint(
                            canvas,
                            rect.left() + pad_x,
                            rect.top() + pad_y,
                            Some(&paint),
                        );
                    } else {
                        svg.draw_with_tint(
                            canvas,
                            rect.left() + pad_x,
                            rect.top() + pad_y,
                            None,
                        );
                    }
                }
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
            let x = rect.left() + (rect.width() - shaped.width) / 2.0;
            let y = rect.top() + (rect.height() + shaped.bounds.height()) / 2.0;

            if let Some(blob) = &shaped.blob {
                canvas.save();
                canvas.clip_rect(rect, skia_safe::ClipOp::Intersect, true);
                canvas.draw_text_blob(blob, (x, y), &text_paint);
                canvas.restore();
            }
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
        self.pressable.is_animating()
    }

    /// Returns true if this release constituted a legitimate click — i.e.
    /// the button was still in the pressed state at the moment of ungrab.
    /// Returns false if the user moved off the button before releasing
    /// (in which case `grab_moved_with_rect` had already cleared `pressed`).
    pub fn ungrab(&mut self) -> bool {
        self.pressable.ungrab()
    }

    pub fn find_grab(&mut self, myid: usize) -> Option<usize> {
        if !self.visible || !self.enabled {
            return None;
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

    pub fn grab_moved_with_rect(&mut self, rect: &skia_safe::Rect, pt: skia_safe::Point) {
        self.pressable.grab_moved_with_rect(rect, pt);
    }

    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) {
        self.pressable.grab_moved_with_rect(&nodevec[myid].rect, pt);
    }
}
