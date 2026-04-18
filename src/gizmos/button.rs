use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::helpers::svg::LoadedSvg;
use crate::helpers::transition::Transition;
use crate::node::WatNode;
use crate::parse_helpers;
use crate::parse_helpers::get_string_prop;
use skia_safe::color_filters;
use skia_safe::BlendMode;
use skia_safe::Contains;
use skia_safe::{Color, MaskFilter, Paint, Point, RRect, Rect};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const PRESSED_ANIMATION_DURATION: f32 = 0.25;

enum ButtonShape {
    RoundedRect,
    Circle,
}

pub struct ButtonGizmo {
    pub text: Option<String>,
    pub text_color: WatColor,
    pub text_size: f32,
    pub font_index: Option<usize>,
    pub pressed: bool,
    pub active: bool,
    pub enabled: bool,
    pub visible: bool,
    pub shadow: bool,
    pub active_color: Option<WatColor>,
    pub navline_color: Option<WatColor>,
    pub navline: bool,
    tint_color: WatColor,
    shape: ButtonShape,
    on_pressed: Option<Box<dyn FnMut()>>,
    svg: Option<LoadedSvg>,
    /// Icon path last used to load `svg`. Used by `apply_props` to skip
    /// SVG reloads when the prop hasn't changed.
    icon: Option<String>,
    /// Rect last used to decode `svg` at its target dimensions. If a
    /// subsequent `apply_props` sees a different rect, the SVG is reloaded.
    last_icon_rect: Option<skia_safe::Rect>,
    transition: Option<Transition>,
    shadow_offset_x: f32,
    shadow_offset_y: f32,
    shadow_blur_radius: f32,
    shadow_color: WatColor,
    pressed_color: WatColor,
}

impl ButtonGizmo {
    fn new_empty() -> Self {
        Self {
            text: None,
            text_color: WatColor::from(Color::BLACK),
            text_size: 24.0,
            font_index: None,
            pressed: false,
            active: false,
            enabled: true,
            visible: true,
            shadow: false,
            active_color: None,
            navline_color: None,
            navline: false,
            tint_color: WatColor::from(Color::WHITE),
            shape: ButtonShape::RoundedRect,
            on_pressed: None,
            svg: None,
            icon: None,
            last_icon_rect: None,
            transition: None,
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
            shadow_blur_radius: 4.0,
            shadow_color: WatColor::from(Color::from_argb(128, 0, 0, 0)),
            pressed_color: WatColor::from(Color::from_argb(0, 0, 0, 0)),
        }
    }

    /// Apply immutable prop fields from a fresh props map. Preserved runtime
    /// state: `pressed`, `transition`, `on_pressed`. SVG is lazily (re)loaded
    /// only when `icon` or the Lua-declared rect changes.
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
        self.shadow_color = parse_helpers::get_color_prop(props, "shadow_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::from_argb(128, 0, 0, 0)));
        self.active = parse_helpers::get_bool_prop(props, "active").unwrap_or(false);
        self.enabled = parse_helpers::get_bool_prop(props, "enabled").unwrap_or(true);
        self.visible = parse_helpers::get_bool_prop(props, "visible").unwrap_or(true);
        self.shadow_offset_x = parse_helpers::get_f32_prop(props, "shadow_offset_x").unwrap_or(0.0);
        self.shadow_offset_y = parse_helpers::get_f32_prop(props, "shadow_offset_y").unwrap_or(0.0);
        self.shadow_blur_radius =
            parse_helpers::get_f32_prop(props, "shadow_blur_radius").unwrap_or(4.0);
        self.shadow = parse_helpers::get_bool_prop(props, "shadow").unwrap_or(false);
        self.pressed_color = parse_helpers::get_color_prop(props, "pressed_color", resources)
            .unwrap_or_else(|| WatColor::from_name("action_pressed".to_string(), resources));
        self.shape = match get_string_prop(props, "shape").as_deref() {
            Some("circle") => ButtonShape::Circle,
            _ => ButtonShape::RoundedRect,
        };

        // SVG icon load — only when icon path or rect changes.
        let new_icon = get_string_prop(props, "icon");
        let new_rect = parse_helpers::get_rect_prop(props);
        if new_icon != self.icon || new_rect != self.last_icon_rect {
            self.icon = new_icon.clone();
            self.last_icon_rect = new_rect;
            self.svg = None;
            if let (Some(rect), Some(svgfile)) = (new_rect, new_icon) {
                let tw = rect.width() as u32;
                let th = rect.height() as u32;
                if let Ok(icon) = LoadedSvg::from_file(&svgfile, tw, th, 0.6) {
                    self.svg = Some(icon);
                }
            }
        }
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<ButtonGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }

    /// Load (or reload) the icon SVG sized to `rect`. Used after layout for
    /// buttons whose rect comes from flex rather than a Lua `rect = {...}` prop.
    pub fn ensure_icon_loaded(&mut self, rect: skia_safe::Rect) {
        let icon = match self.icon.clone() {
            Some(i) => i,
            None => return,
        };
        let tw = rect.width() as u32;
        let th = rect.height() as u32;
        if tw == 0 || th == 0 {
            return;
        }
        if self.svg.is_some() && self.last_icon_rect == Some(rect) {
            return;
        }
        if let Ok(svg) = LoadedSvg::from_file(&icon, tw, th, 0.6) {
            self.svg = Some(svg);
            self.last_icon_rect = Some(rect);
        }
    }

    /// Variant used by callers (notably `ListGizmo`'s back button) that own
    /// their button's rect externally rather than via a Lua `rect = {...}`
    /// prop. After running normal `apply_props`, if the SVG didn't get loaded
    /// via the props-rect path, retry using the explicit `opt_rect`.
    pub fn from_parsed_with_rect(
        props: &HashMap<String, PropType>,
        resources: &Resources,
        opt_rect: Option<skia_safe::Rect>,
    ) -> Rc<RefCell<ButtonGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        if g.svg.is_none() {
            if let (Some(rect), Some(svgfile)) = (opt_rect, get_string_prop(props, "icon")) {
                let tw = rect.width() as u32;
                let th = rect.height() as u32;
                if let Ok(icon) = LoadedSvg::from_file(&svgfile, tw, th, 0.6) {
                    g.svg = Some(icon);
                    g.last_icon_rect = Some(rect);
                }
            }
        }
        Rc::new(RefCell::new(g))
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
            // --- Shadow ---
            let mut shadow_paint = Paint::default();
            shadow_paint.set_color(self.shadow_color.resolve(&resources));
            shadow_paint.set_anti_alias(true);

            // Apply a blur mask to simulate a soft shadow
            let blur =
                MaskFilter::blur(skia_safe::BlurStyle::Normal, self.shadow_blur_radius, None);
            shadow_paint.set_mask_filter(blur);

            // Offset the shadow a bit (e.g. 4px down, 4px right)
            let shadow_offset = Point::new(
                center.x + self.shadow_offset_x,
                center.y + self.shadow_offset_y,
            );
            canvas.draw_circle(shadow_offset, radius, &shadow_paint);
        }

        // Draw the actual rounded rectangle
        let unpressed_color = if let Some(active_color) = &self.active_color {
            active_color.resolve(&resources)
        } else {
            Color::from_argb(0, 0, 0, 0)
        };

        let final_pressed_color = self.pressed_color.resolve(&resources);

        let mut rect_paint = Paint::default();
        if let Some(transition) = &self.transition {
            // First draw the unpressed
            rect_paint.set_anti_alias(true);
            rect_paint.set_color(unpressed_color);
            canvas.draw_circle(center, radius, &rect_paint);

            // Then the alpha-blended pressed on top of it
            let pc = final_pressed_color;
            let color = Color::from_argb(transition.alpha(), pc.r(), pc.g(), pc.b());
            rect_paint.set_color(color);
            canvas.draw_circle(center, radius, &rect_paint);
        } else {
            rect_paint.set_color(if self.pressed {
                final_pressed_color
            } else {
                unpressed_color
            });
            canvas.draw_circle(center, radius, &rect_paint);
        }
    }

    fn draw_rounded_rect(
        &self,
        rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        // Define the rect
        // let rect = Rect::from_xywh(100.0, 100.0, 200.0, 100.0);
        let rrect = RRect::new_rect_xy(rect, 20.0, 20.0); // rounded corners (rx, ry)

        // Draw drop shadow
        if self.shadow {
            let mut shadow_paint = Paint::default();
            shadow_paint.set_color(Color::from_argb(128, 0, 0, 0)); // semi-transparent black
            shadow_paint.set_anti_alias(true);
            shadow_paint.set_mask_filter(MaskFilter::blur(
                skia_safe::BlurStyle::Normal,
                10.0,
                None,
            ));

            // Offset the shadow slightly (e.g., 5px down and to the right)
            let shadow_offset = Point::new(4.0, 4.0);
            let shadow_rrect = rrect.with_offset(shadow_offset);

            canvas.draw_rrect(shadow_rrect, &shadow_paint);
        }

        // Draw the actual rounded rectangle
        let unpressed_color = if let Some(active_color) = &self.active_color {
            active_color.resolve(&resources)
        } else {
            Color::from_argb(0, 0, 0, 0)
        };

        let final_pressed_color = self.pressed_color.resolve(&resources);

        let mut rect_paint = Paint::default();
        if let Some(transition) = &self.transition {
            // First draw the unpressed
            rect_paint.set_anti_alias(true);
            rect_paint.set_color(unpressed_color);
            canvas.draw_rrect(rrect, &rect_paint);

            // Then the alpha-blended pressed on top of it
            let pc = final_pressed_color;
            let color = Color::from_argb(transition.alpha(), pc.r(), pc.g(), pc.b());
            rect_paint.set_color(color);
            canvas.draw_rrect(rrect, &rect_paint);
        } else {
            rect_paint.set_color(if self.pressed {
                final_pressed_color
            } else {
                unpressed_color
            });
            canvas.draw_rrect(rrect, &rect_paint);
        }
    }

    pub fn set_on_pressed<F>(&mut self, f: F)
    where
        F: FnMut() + 'static,
    {
        self.on_pressed = Some(Box::new(f));
    }

    #[allow(dead_code)]
    fn blend_colors(a: Color, b: Color, t: f32) -> Color {
        let lerp = |start: u8, end: u8| {
            let start_f = start as f32;
            let end_f = end as f32;
            (start_f + (end_f - start_f) * t).round() as u8
        };

        Color::from_argb(
            lerp(a.a(), b.a()),
            lerp(a.r(), b.r()),
            lerp(a.g(), b.g()),
            lerp(a.b(), b.b()),
        )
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
            canvas.save_layer_alpha(None, 102); // ~0.4
        }

        match self.shape {
            ButtonShape::Circle => self.draw_circle(&rect, canvas, &resources),
            ButtonShape::RoundedRect => self.draw_rounded_rect(&rect, canvas, &resources),
        }

        if let Some(svg) = &self.svg {
            let mut paint = Paint::default();

            let pad_x = ((rect.width() - svg.width) / 2.0).floor();
            let pad_y = ((rect.height() - svg.height) / 2.0).floor();

            // Apply tint as color filter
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

            // Draw the actual rounded rectangle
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

            let (text_width, bounds) = font_ref.measure_str(text, Some(&text_paint));
            let x = rect.left() + (rect.width() - text_width) / 2.0;
            let y = rect.top() + (rect.height() + bounds.height()) / 2.0;

            if let Some(blob) = skia_safe::TextBlob::from_str(text, font_ref) {
                canvas.save();
                canvas.clip_rect(rect, skia_safe::ClipOp::Intersect, true);
                canvas.draw_text_blob(&blob, (x, y), &text_paint);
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
        let mut done = false;
        if let Some(transition) = &mut self.transition {
            transition.update();
            done = transition.done;
        }

        if done {
            self.transition = None;
        }
    }

    /// Returns true if this release constituted a legitimate click — i.e.
    /// the button was still in the pressed state at the moment of ungrab.
    /// Returns false if the user moved off the button before releasing
    /// (in which case `grab_moved_with_rect` had already cleared `pressed`).
    pub fn ungrab(&mut self) -> bool {
        let was_pressed = self.pressed;
        if self.pressed {
            if let Some(pressed_callback) = &mut self.on_pressed {
                pressed_callback();
            }
        }

        // Transition out, but only if the button was in the pressed state
        self.transition = if self.pressed {
            Some(Transition::new(false, PRESSED_ANIMATION_DURATION))
        } else {
            None
        };

        self.pressed = false;
        was_pressed
    }

    pub fn find_grab(&mut self, myid: usize) -> Option<usize> {
        if !self.visible || !self.enabled {
            return None;
        }
        self.pressed = !self.pressed;
        self.transition = Some(Transition::new(true, PRESSED_ANIMATION_DURATION));
        Some(myid)
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.pressed = false;
            self.transition = None;
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if !visible {
            self.pressed = false;
            self.transition = None;
        }
    }

    /// Swap the button's icon at runtime. Reloads the SVG eagerly using
    /// the rect cached during the last prop apply, so the new icon
    /// appears on the next render.
    pub fn set_icon(&mut self, icon: &str) {
        let new_icon = Some(icon.to_string());
        if self.icon == new_icon {
            return;
        }
        self.icon = new_icon.clone();
        self.svg = None;
        if let (Some(rect), Some(svgfile)) = (self.last_icon_rect, new_icon) {
            let tw = rect.width() as u32;
            let th = rect.height() as u32;
            if tw > 0 && th > 0 {
                if let Ok(svg) = LoadedSvg::from_file(&svgfile, tw, th, 0.6) {
                    self.svg = Some(svg);
                }
            }
        }
    }

    /// Cancel an in-progress grab without firing the click callback. Used
    /// when an ambiguous touch gesture resolves into a scroll instead of a
    /// tap — the press should roll back smoothly rather than snap.
    pub fn cancel_grab(&mut self) {
        if self.pressed {
            self.transition = Some(Transition::new(false, PRESSED_ANIMATION_DURATION));
        } else {
            self.transition = None;
        }
        self.pressed = false;
    }

    pub fn grab_moved_with_rect(&mut self, rect: &skia_safe::Rect, pt: skia_safe::Point) {
        let margin = 20.0;

        // make a rect with expanded borders
        let expanded_rect = skia_safe::Rect::from_xywh(
            -margin,
            -margin,
            rect.width() + margin * 2.0,
            rect.height() + margin * 2.0,
        );

        // keep the button pressed if it's within the expanded rect
        self.pressed = expanded_rect.contains(pt);
    }

    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) {
        self.grab_moved_with_rect(&nodevec[myid].rect, pt);
    }
}
