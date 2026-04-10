use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::node::WatNode;
use crate::parse_helpers;
use skia_safe::{Color, Paint, Point, Shader, TileMode};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub struct LinearGradientGizmo {
    point0: Option<skia_safe::Point>,
    point1: Option<skia_safe::Point>,
    color0: WatColor,
    color1: WatColor,
}

impl LinearGradientGizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let rect = &nodevec[myid].rect;

        let pt0 = if let Some(pt) = self.point0 {
            pt
        } else {
            Point::new(rect.left() + rect.width() * 0.5, rect.top())
        };

        let pt1 = if let Some(pt) = self.point1 {
            pt
        } else {
            Point::new(rect.left() + rect.width() * 0.5, rect.bottom())
        };

        let color0 = self.color0.resolve(&resources);
        let color1 = self.color1.resolve(&resources);
        let colors: &[Color] = &[color0, color1];
        let shader = Shader::linear_gradient(
            (pt0, pt1),
            colors,
            None, // color positions
            TileMode::Clamp,
            None, // color space
            None, // local matrix
        );

        // Prepare paint with stroke style
        let mut paint = Paint::default();
        // paint.set_anti_alias(true);
        // paint.set_style(skia_safe::paint::Style::Stroke);
        // paint.set_stroke_width(4.0);
        paint.set_shader(shader);

        // Draw the stroked rectangle
        canvas.draw_rect(rect, &paint);
    }

    fn new_empty() -> Self {
        Self {
            point0: None,
            point1: None,
            color0: WatColor::from(Color::from_argb(0, 0, 0, 0)),
            color1: WatColor::from(Color::from_argb(0, 0, 0, 0)),
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        self.point0 = parse_helpers::get_point_prop(props, "point0");
        self.point1 = parse_helpers::get_point_prop(props, "point1");
        self.color0 = parse_helpers::get_color_prop(props, "color0", resources)
            .unwrap_or_else(|| WatColor::from(Color::from_argb(0, 0, 0, 0)));
        self.color1 = parse_helpers::get_color_prop(props, "color1", resources)
            .unwrap_or_else(|| WatColor::from(Color::from_argb(0, 0, 0, 0)));
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<LinearGradientGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }
}
