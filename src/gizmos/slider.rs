use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::node::WatNode;
use crate::parse_helpers;
use skia_safe::Color;
use skia_safe::Paint;
use skia_safe::PaintStyle;
use skia_safe::Point;
use skia_safe::RRect;
use skia_safe::Rect;
use skia_safe::{Canvas, MaskFilter};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub struct SliderGizmo {
    pub bar_fill_color: WatColor,
    pub bar_stroke_color: WatColor,
    pub knob_fill_color: WatColor,
    pub knob_stroke_color: WatColor,
    pub slider_pos: f32,
    pub pressed: bool,
    on_value_changed: Option<Box<dyn FnMut(f32)>>,
    on_ungrab: Option<Box<dyn FnMut(f32)>>,
    shadow_offset_x: f32,
    shadow_offset_y: f32,
    shadow_blur_radius: f32,
    shadow_color: WatColor,
}

impl SliderGizmo {
    pub fn find_grab(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        pt: skia_safe::Point,
    ) -> Option<usize> {
        self.update_slider_from_point(nodevec, myid, pt);
        self.pressed = true;
        Some(myid)
    }

    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) {
        self.update_slider_from_point(nodevec, myid, pt);

        // Run the callback
        if let Some(on_value_changed) = &mut self.on_value_changed {
            on_value_changed(self.slider_pos);
        }
    }

    pub fn ungrab(&mut self) {
        self.pressed = false;

        // Run the callback
        if let Some(on_ungrab) = &mut self.on_ungrab {
            on_ungrab(self.slider_pos);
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

        let rect = &nodevec[myid].rect;
        let x = rect.left();
        let h = 6.0;
        let y = rect.top() + rect.height() / 2.0;

        let w = rect.width();
        let rect = Rect::from_xywh(x, y - h / 2.0, w, h);

        // ----- rounded rectangle -----
        let radius = 4.0;
        let rrect = RRect::new_rect_xy(rect, radius, radius);
        let mut paint = Paint::default();
        paint.set_color(self.bar_fill_color.resolve(&resources));
        paint.set_anti_alias(true);
        canvas.draw_rrect(rrect, &paint);

        // Outline (stroke) on top
        let mut stroke_paint = Paint::default();
        stroke_paint.set_color(self.bar_stroke_color.resolve(&resources));
        stroke_paint.set_anti_alias(true);
        stroke_paint.set_style(PaintStyle::Stroke);
        stroke_paint.set_stroke_width(2.0);
        canvas.draw_rrect(rrect, &stroke_paint);

        let xoff = rect.width() * self.slider_pos.clamp(0.0, 1.0);

        self.draw_circle_with_shadow(canvas, &resources, Point::new(x + xoff, y), 15.0);
    }

    fn update_slider_from_point(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        pt: skia_safe::Point,
    ) {
        let rect = &nodevec[myid].rect;
        self.slider_pos = (pt.x / rect.width()).clamp(0.0, 1.0);
    }

    fn draw_circle_with_shadow(
        &self,
        canvas: &Canvas,
        resources: &Resources,
        center: Point,
        radius: f32,
    ) {
        // --- Shadow ---
        let mut shadow_paint = Paint::default();
        shadow_paint.set_color(self.shadow_color.resolve(&resources));
        shadow_paint.set_anti_alias(true);

        // Apply a blur mask to simulate a soft shadow
        let blur = MaskFilter::blur(skia_safe::BlurStyle::Normal, self.shadow_blur_radius, None);
        shadow_paint.set_mask_filter(blur);

        // Offset the shadow a bit (e.g. 4px down, 4px right)
        let shadow_offset = Point::new(
            center.x + self.shadow_offset_x,
            center.y + self.shadow_offset_y,
        );
        canvas.draw_circle(shadow_offset, radius, &shadow_paint);

        // --- Main Circle ---
        let mut circle_paint = Paint::default();
        circle_paint.set_color(if !self.pressed {
            self.knob_fill_color.resolve(&resources)
        } else {
            Color::BLUE
        });
        circle_paint.set_anti_alias(true);
        canvas.draw_circle(center, radius, &circle_paint);

        // Outline (stroke) on top
        let mut stroke_paint = Paint::default();
        stroke_paint.set_color(self.knob_stroke_color.resolve(&resources));
        stroke_paint.set_anti_alias(true);
        stroke_paint.set_style(PaintStyle::Stroke);
        stroke_paint.set_stroke_width(2.0);
        canvas.draw_circle(center, radius, &stroke_paint);
    }

    fn new_empty() -> Self {
        Self {
            bar_fill_color: WatColor::from(Color::GREEN),
            bar_stroke_color: WatColor::from(Color::RED),
            knob_fill_color: WatColor::from(Color::BLUE),
            knob_stroke_color: WatColor::from(Color::BLUE),
            slider_pos: 0.2,
            pressed: false,
            on_value_changed: None,
            on_ungrab: None,
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
            shadow_blur_radius: 4.0,
            shadow_color: WatColor::from(Color::from_argb(128, 0, 0, 0)),
        }
    }

    /// Apply immutable prop fields. Preserves `slider_pos`, `pressed`,
    /// `on_value_changed`, `on_ungrab`. NOTE: `slider_pos` is currently
    /// treated as pure state (not a prop); Step B will add an `initialized`
    /// gate that reads it from props on first apply only.
    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        self.bar_fill_color = parse_helpers::get_color_prop(props, "bar_fill_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::GREEN));
        self.bar_stroke_color = parse_helpers::get_color_prop(props, "bar_stroke_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::RED));
        self.knob_fill_color = parse_helpers::get_color_prop(props, "knob_fill_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::BLUE));
        self.knob_stroke_color =
            parse_helpers::get_color_prop(props, "knob_stroke_color", resources)
                .unwrap_or_else(|| WatColor::from(Color::BLUE));
        self.shadow_offset_x = parse_helpers::get_f32_prop(props, "shadow_offset_x").unwrap_or(0.0);
        self.shadow_offset_y = parse_helpers::get_f32_prop(props, "shadow_offset_y").unwrap_or(0.0);
        self.shadow_blur_radius =
            parse_helpers::get_f32_prop(props, "shadow_blur_radius").unwrap_or(4.0);
        self.shadow_color = parse_helpers::get_color_prop(props, "shadow_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::from_argb(128, 0, 0, 0)));
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<SliderGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }

    pub fn set_on_value_changed<F>(&mut self, f: F)
    where
        F: FnMut(f32) + 'static,
    {
        self.on_value_changed = Some(Box::new(f));
    }

    pub fn set_on_ungrab<F>(&mut self, f: F)
    where
        F: FnMut(f32) + 'static,
    {
        self.on_ungrab = Some(Box::new(f));
    }
}
