use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::helpers::smoother::{Smoother, SmootherConfig};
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

/// Smoothing config for the slider thumb. Operates in normalized 0..1 travel.
/// Prediction is cranked (slider travel is short and you're aiming at a value,
/// so reversals mid-drag are rare) to keep the thumb snappy against the sparse
/// ~42Hz touch feed. Tune on-device: raise `predict_strength` for more snap,
/// lower `tau` for less judder. The predicted thumb is what's drawn; the value
/// committed to `on_value_changed` is the non-predicted eased value, so volume
/// / seek never overshoots where the finger actually was.
const SLIDER_SMOOTHING: SmootherConfig = SmootherConfig {
    tau: 0.04,
    predict_strength: 0.6,
    predict_window: 0.04,
    max_speed: 12.0,
    vel_smoothing: 0.3,
};

/// Don't refire `on_value_changed` for sub-threshold jitter in the committed
/// value (avoids spamming the audio path at render rate while holding still).
const COMMIT_EPSILON: f32 = 0.0005;

pub struct SliderGizmo {
    pub bar_fill_color: WatColor,
    pub bar_elapsed_color: Option<WatColor>,
    pub bar_stroke_color: WatColor,
    pub knob_fill_color: WatColor,
    pub knob_stroke_color: WatColor,
    pub knob_pressed_fill_color: WatColor,
    pub knob_pressed_stroke_color: WatColor,
    pub knob_radius: f32,
    pub knob_stroke_width: f32,
    pub show_knob: bool,
    pub slider_pos: f32,
    pub pressed: bool,
    on_value_changed: Option<Box<dyn FnMut(f32)>>,
    on_ungrab: Option<Box<dyn FnMut(f32)>>,
    /// Eases/predicts the thumb between sparse touch samples. Only drives
    /// `slider_pos` while `pressed`; when idle, `slider_pos` is owned by the
    /// caller (e.g. the music player writing playback progress).
    smoother: Smoother,
    /// Last value handed to `on_value_changed`, to suppress no-op refires.
    last_committed: f32,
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
        if !self.show_knob {
            return None;
        }
        // Jump to the press location (no easing on the initial grab) and clear
        // any stale motion, so the thumb snaps to the finger and the drag eases
        // from there.
        let target = self.point_to_norm(nodevec, myid, pt);
        self.smoother.reset(target);
        self.slider_pos = target;
        self.pressed = true;
        Some(myid)
    }

    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) {
        // Record the latest raw target; the per-frame `update` eases/predicts
        // the displayed thumb and commits the value, so a sparse ~42Hz feed
        // renders smoothly and never overshoots the committed value.
        let target = self.point_to_norm(nodevec, myid, pt);
        self.smoother.set_target(target);
    }

    /// Per-frame tick. Eases the displayed thumb toward the (predicted) finger
    /// position and commits the non-predicted eased value. No-op while idle so
    /// callers retain ownership of `slider_pos`.
    /// While held, the smoother eases the thumb toward the finger on every
    /// frame, so held == animating even if no new touch sample arrived.
    pub fn is_animating(&self) -> bool {
        self.pressed
    }

    pub fn update(&mut self) {
        if !self.pressed {
            return;
        }
        self.smoother.tick();
        self.slider_pos = self.smoother.display().clamp(0.0, 1.0);

        let committed = self.smoother.committed().clamp(0.0, 1.0);
        if (committed - self.last_committed).abs() > COMMIT_EPSILON {
            self.last_committed = committed;
            if let Some(on_value_changed) = &mut self.on_value_changed {
                on_value_changed(committed);
            }
        }
    }

    pub fn ungrab(&mut self) {
        self.pressed = false;

        // Land exactly on the last real sample (drop any prediction lead) so
        // the committed value is where the finger actually released.
        self.smoother.snap_to_target();
        let final_value = self.smoother.target().clamp(0.0, 1.0);
        self.slider_pos = final_value;
        self.last_committed = final_value;

        if let Some(on_value_changed) = &mut self.on_value_changed {
            on_value_changed(final_value);
        }
        if let Some(on_ungrab) = &mut self.on_ungrab {
            on_ungrab(final_value);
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
        let bar_rect = Rect::from_xywh(x, y - h / 2.0, w, h);

        // ----- bar -----
        let radius = 4.0;
        let r = skia_safe::Vector::new(radius, radius);
        let z = skia_safe::Vector::new(0.0, 0.0);
        let mut paint = Paint::default();
        paint.set_anti_alias(true);

        if let Some(elapsed_color) = self.bar_elapsed_color {
            // Two-tone: left half (elapsed) + right half (remaining).
            // Each half has rounded outer corners and square inner corners so
            // the two segments meet cleanly at the thumb position.
            let pos = self.slider_pos.clamp(0.0, 1.0);
            let split_x = x + w * pos;

            // Left (elapsed) — round TL/BL, square TR/BR
            let left_rect = Rect::from_xywh(x, y - h / 2.0, w * pos, h);
            let left_rrect = RRect::new_rect_radii(left_rect, &[r, z, z, r]);
            paint.set_color(elapsed_color.resolve(&resources));
            canvas.draw_rrect(left_rrect, &paint);

            // Right (remaining) — square TL/BL, round TR/BR
            let right_rect = Rect::from_xywh(split_x, y - h / 2.0, w * (1.0 - pos), h);
            let right_rrect = RRect::new_rect_radii(right_rect, &[z, r, r, z]);
            paint.set_color(self.bar_fill_color.resolve(&resources));
            canvas.draw_rrect(right_rrect, &paint);
        } else {
            let rrect = RRect::new_rect_xy(bar_rect, radius, radius);
            paint.set_color(self.bar_fill_color.resolve(&resources));
            canvas.draw_rrect(rrect, &paint);
        }

        // Outline (stroke) on top of full bar
        let full_rrect = RRect::new_rect_xy(bar_rect, radius, radius);
        let mut stroke_paint = Paint::default();
        stroke_paint.set_color(self.bar_stroke_color.resolve(&resources));
        stroke_paint.set_anti_alias(true);
        stroke_paint.set_style(PaintStyle::Stroke);
        stroke_paint.set_stroke_width(2.0);
        canvas.draw_rrect(full_rrect, &stroke_paint);

        if self.show_knob {
            let xoff = w * self.slider_pos.clamp(0.0, 1.0);
            self.draw_circle_with_shadow(canvas, &resources, Point::new(x + xoff, y), self.knob_radius);
        }
    }

    fn point_to_norm(&self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) -> f32 {
        let rect = &nodevec[myid].rect;
        (pt.x / rect.width()).clamp(0.0, 1.0)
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
        circle_paint.set_color(if self.pressed {
            self.knob_pressed_fill_color.resolve(&resources)
        } else {
            self.knob_fill_color.resolve(&resources)
        });
        circle_paint.set_anti_alias(true);
        canvas.draw_circle(center, radius, &circle_paint);

        // Outline (stroke) on top
        let mut stroke_paint = Paint::default();
        stroke_paint.set_color(if self.pressed {
            self.knob_pressed_stroke_color.resolve(&resources)
        } else {
            self.knob_stroke_color.resolve(&resources)
        });
        stroke_paint.set_anti_alias(true);
        stroke_paint.set_style(PaintStyle::Stroke);
        stroke_paint.set_stroke_width(self.knob_stroke_width);
        canvas.draw_circle(center, radius, &stroke_paint);
    }

    fn new_empty() -> Self {
        Self {
            bar_fill_color: WatColor::from(Color::GREEN),
            bar_elapsed_color: None,
            bar_stroke_color: WatColor::from(Color::RED),
            knob_fill_color: WatColor::from(Color::BLUE),
            knob_stroke_color: WatColor::from(Color::BLUE),
            knob_pressed_fill_color: WatColor::from(Color::BLUE),
            knob_pressed_stroke_color: WatColor::from(Color::BLUE),
            knob_radius: 15.0,
            knob_stroke_width: 2.0,
            show_knob: true,
            slider_pos: 0.2,
            pressed: false,
            on_value_changed: None,
            on_ungrab: None,
            smoother: Smoother::new(SLIDER_SMOOTHING, 0.2),
            last_committed: 0.2,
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
        self.bar_elapsed_color = parse_helpers::get_color_prop(props, "bar_elapsed_color", resources);
        self.bar_stroke_color = parse_helpers::get_color_prop(props, "bar_stroke_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::RED));
        self.show_knob = parse_helpers::get_bool_prop(props, "show_knob").unwrap_or(true);
        self.knob_fill_color = parse_helpers::get_color_prop(props, "knob_fill_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::BLUE));
        self.knob_stroke_color =
            parse_helpers::get_color_prop(props, "knob_stroke_color", resources)
                .unwrap_or_else(|| WatColor::from(Color::BLUE));
        self.knob_pressed_fill_color =
            parse_helpers::get_color_prop(props, "knob_pressed_fill_color", resources)
                .unwrap_or_else(|| WatColor::from(Color::BLUE));
        self.knob_pressed_stroke_color =
            parse_helpers::get_color_prop(props, "knob_pressed_stroke_color", resources)
                .unwrap_or_else(|| WatColor::from(Color::BLUE));
        self.knob_radius = parse_helpers::get_f32_prop(props, "knob_radius").unwrap_or(15.0);
        self.knob_stroke_width =
            parse_helpers::get_f32_prop(props, "knob_stroke_width").unwrap_or(2.0);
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
