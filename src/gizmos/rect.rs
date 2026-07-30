use crate::base::PropType;
use crate::color::WatColor;
use crate::node::{BackgroundGradient, WatNode};
use crate::parse_helpers;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use skia_safe::{canvas::SaveLayerRec, image_filters, Canvas, MaskFilter, Paint, PaintStyle, RRect, Rect, Shader, TileMode};

pub struct RectGizmo {
    pub color: WatColor,
    pub corner_radius: f32,
    pub border_color: Option<WatColor>,
    pub border_width: f32,
    pub shadow_color: Option<WatColor>,
    pub shadow_offset: (f32, f32),
    pub shadow_blur: f32,
    // Frosted-glass: blur whatever's already on the surface within the
    // rounded-rect shape, tint with `color` (use a translucent value),
    // then render children inside the layer. `None` = opaque fill.
    pub backdrop_blur: Option<f32>,
    pub gradient: Option<BackgroundGradient>,
    // Win9x group-box break: omit `(x, width)` of the top edge's stroke so a
    // label can sit in the gap. `x` is relative to the rect's left edge.
    pub border_gap: Option<(f32, f32)>,
    pub active: bool,
    pub active_color: Option<WatColor>,
    pub active_gradient: Option<BackgroundGradient>,
    pub active_border_color: Option<WatColor>,
}

impl RectGizmo {
    /// Stroke the border, optionally omitting a span of the top edge so a
    /// label can sit in the break (Win9x group-box style). The gap is cut out
    /// of the clip rather than overpainted, so it draws *nothing* there and
    /// whatever is behind the rect — a gradient, an image — shows through.
    fn draw_border(&self, canvas: &Canvas, rrect: &RRect, color: skia_safe::Color) {
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_style(PaintStyle::Stroke);
        paint.set_stroke_width(self.border_width);
        paint.set_color(color);

        let Some((gap_x, gap_w)) = self.border_gap else {
            canvas.draw_rrect(rrect, &paint);
            return;
        };

        // The stroke straddles the edge, so the band has to reach a full
        // border_width either side of it to leave no sliver behind.
        let b = rrect.bounds();
        let band = Rect::from_ltrb(
            b.left() + gap_x,
            b.top() - self.border_width,
            b.left() + gap_x + gap_w,
            b.top() + self.border_width,
        );
        canvas.save();
        canvas.clip_rect(band, skia_safe::ClipOp::Difference, true);
        canvas.draw_rrect(rrect, &paint);
        canvas.restore();
    }

    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &Canvas,
        resources: &crate::base::Resources,
    ) {
        let rect = &nodevec[myid].rect;
        let skia_rect = Rect::from_xywh(rect.left(), rect.top(), rect.width(), rect.height());
        let rrect = RRect::new_rect_xy(skia_rect, self.corner_radius, self.corner_radius);

        // Drop shadow
        if let Some(sc) = self.shadow_color {
            let shadow_rect = Rect::from_xywh(
                rect.left() + self.shadow_offset.0,
                rect.top() + self.shadow_offset.1,
                rect.width(),
                rect.height(),
            );
            let shadow_rrect =
                RRect::new_rect_xy(shadow_rect, self.corner_radius, self.corner_radius);
            let mut shadow_paint = Paint::default();
            shadow_paint.set_anti_alias(true);
            shadow_paint.set_style(PaintStyle::Fill);
            shadow_paint.set_color(sc.resolve(resources));
            shadow_paint.set_mask_filter(MaskFilter::blur(
                skia_safe::BlurStyle::Normal,
                self.shadow_blur / 2.0,
                None,
            ));
            canvas.draw_rrect(shadow_rrect, &shadow_paint);
        }

        let me = &nodevec[myid];
        let blur_filter = self.backdrop_blur.and_then(|sigma| {
            image_filters::blur((sigma, sigma), TileMode::Clamp, None, image_filters::CropRect::default())
        });

        if let Some(filter) = blur_filter.as_ref() {
            // AA-clip first so the layer (and its blurred backdrop) is shaped
            // to the rounded rect; the layer captures the parent surface
            // pixels through that clip and runs them through `filter`.
            canvas.save();
            canvas.clip_rrect(rrect, skia_safe::ClipOp::Intersect, true);
            canvas.save_layer(&SaveLayerRec::default().backdrop(filter));

            // Tint over the blurred backdrop. Use a translucent `color` for
            // the frosted-glass look; opaque hides the blur.
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_style(PaintStyle::Fill);
            paint.set_color(self.color.resolve(resources));
            canvas.draw_rect(skia_rect, &paint);

            if !me.child_indices.is_empty() {
                canvas.save();
                canvas.translate((rect.left(), rect.top()));
                for cindex in &me.child_indices {
                    nodevec[*cindex].gizmo_node.render(nodevec, *cindex, canvas, resources);
                }
                canvas.restore();
            }

            canvas.restore(); // save_layer
            canvas.restore(); // clip_rrect

            // Border last, unclipped, so the stroke spans the AA edge cleanly.
            if let Some(bc) = self.border_color {
                self.draw_border(canvas, &rrect, bc.resolve(resources));
            }
        } else {
            let fill_color = if self.active {
                self.active_color.as_ref().unwrap_or(&self.color)
            } else {
                &self.color
            };
            let fill_gradient = if self.active { self.active_gradient.as_ref().or(self.gradient.as_ref()) } else { self.gradient.as_ref() };
            let border = if self.active { self.active_border_color.as_ref().or(self.border_color.as_ref()) } else { self.border_color.as_ref() };

            // Fill
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_style(PaintStyle::Fill);
            paint.set_color(fill_color.resolve(resources));
            canvas.draw_rrect(rrect, &paint);

            // Gradient overlay
            if let Some(grad) = fill_gradient {
                let pt0 = grad.point0.unwrap_or_else(|| skia_safe::Point::new(skia_rect.left(), skia_rect.top()));
                let pt1 = grad.point1.unwrap_or_else(|| skia_safe::Point::new(skia_rect.left(), skia_rect.bottom()));
                let colors = [grad.color0.resolve(resources), grad.color1.resolve(resources)];
                if let Some(shader) = Shader::linear_gradient((pt0, pt1), colors.as_ref(), None, TileMode::Clamp, None, None) {
                    paint.set_color(skia_safe::Color::WHITE);
                    paint.set_shader(shader);
                    canvas.draw_rrect(rrect, &paint);
                    paint.set_shader(None);
                }
            }

            // Clip children to the rounded rect and render
            if !me.child_indices.is_empty() {
                canvas.save();
                canvas.clip_rrect(rrect, skia_safe::ClipOp::Intersect, true);
                canvas.translate((rect.left(), rect.top()));
                for cindex in &me.child_indices {
                    nodevec[*cindex].gizmo_node.render(nodevec, *cindex, canvas, resources);
                }
                canvas.restore();
            }

            // Border last so it renders on top of children and spans the AA edge cleanly.
            if let Some(bc) = border {
                self.draw_border(canvas, &rrect, bc.resolve(resources));
            }
        }
    }

    /// Walk children for time-based state updates, like Frame does. Without
    /// this, rects with interactive descendants (common: a `_wat_modal_root`
    /// backdrop containing a content rect with buttons inside) never get
    /// their children ticked, which freezes button press transitions,
    /// list scroll physics, image polling, etc.
    pub fn update(&self, nodevec: &Vec<WatNode>, myid: usize) {
        let me = &nodevec[myid];
        for cindex in &me.child_indices {
            let cnode = &nodevec[*cindex];
            cnode.gizmo_node.update(nodevec, *cindex);
        }
    }

    /// Walk children for a grab target, like Frame does. Without this, rects
    /// with children (common: an `opens=...` card with a column inside) never
    /// propagate the grab into their content. Iterates in reverse so the
    /// topmost (last-rendered) child wins overlap ties.
    pub fn find_grab(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        pt: skia_safe::Point,
    ) -> Option<usize> {
        let me = &nodevec[myid];
        for child_idx in me.child_indices.iter().rev() {
            let child = &nodevec[*child_idx];
            if let Some(xf_point) = child.check_and_transform_point(pt) {
                if let Some(grabbed) = child.gizmo_node.find_grab(nodevec, *child_idx, xf_point) {
                    return Some(grabbed);
                }
            }
        }
        None
    }

    fn new_empty() -> Self {
        Self {
            color: WatColor::from(skia_safe::Color::from_argb(255, 200, 200, 200)),
            corner_radius: 0.0,
            border_color: None,
            border_width: 2.0,
            shadow_color: None,
            shadow_offset: (0.0, 4.0),
            shadow_blur: 8.0,
            backdrop_blur: None,
            gradient: None,
            border_gap: None,
            active: false,
            active_color: None,
            active_gradient: None,
            active_border_color: None,
        }
    }

    /// Refresh immutable prop fields from a fresh `props` map. Rect has no
    /// mutable runtime state, so this overwrites every field.
    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &crate::base::Resources,
    ) {
        self.color = parse_helpers::get_color_prop(props, "color", resources)
            .unwrap_or_else(|| WatColor::from(skia_safe::Color::from_argb(255, 200, 200, 200)));
        self.corner_radius = parse_helpers::get_f32_prop(props, "corner_radius").unwrap_or(0.0);
        self.border_color = parse_helpers::get_color_prop(props, "border_color", resources);
        self.border_width = parse_helpers::get_f32_prop(props, "border_width").unwrap_or(2.0);
        self.shadow_color = parse_helpers::get_color_prop(props, "shadow_color", resources);
        self.shadow_offset = (
            parse_helpers::get_f32_prop(props, "shadow_x").unwrap_or(0.0),
            parse_helpers::get_f32_prop(props, "shadow_y").unwrap_or(4.0),
        );
        self.shadow_blur = parse_helpers::get_f32_prop(props, "shadow_blur").unwrap_or(8.0);
        self.backdrop_blur = parse_helpers::get_f32_prop(props, "backdrop_blur");
        self.gradient = {
            let c0 = parse_helpers::get_color_prop(props, "gradient_color0", resources);
            let c1 = parse_helpers::get_color_prop(props, "gradient_color1", resources);
            c0.zip(c1).map(|(color0, color1)| BackgroundGradient {
                color0,
                color1,
                point0: parse_helpers::get_point_prop(props, "gradient_point0"),
                point1: parse_helpers::get_point_prop(props, "gradient_point1"),
            })
        };
        // `border_gap = {x, width}` — reuses the 2-tuple point parser.
        self.border_gap =
            parse_helpers::get_point_prop(props, "border_gap").map(|p| (p.x, p.y));
        self.active = parse_helpers::get_bool_prop(props, "active").unwrap_or(false);
        self.active_color = parse_helpers::get_color_prop(props, "active_color", resources);
        self.active_gradient = {
            let c0 = parse_helpers::get_color_prop(props, "active_gradient_color0", resources);
            let c1 = parse_helpers::get_color_prop(props, "active_gradient_color1", resources);
            c0.zip(c1).map(|(color0, color1)| BackgroundGradient {
                color0,
                color1,
                point0: parse_helpers::get_point_prop(props, "active_gradient_point0"),
                point1: parse_helpers::get_point_prop(props, "active_gradient_point1"),
            })
        };
        self.active_border_color = parse_helpers::get_color_prop(props, "active_border_color", resources);
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &crate::base::Resources,
    ) -> Rc<RefCell<Self>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }
}
