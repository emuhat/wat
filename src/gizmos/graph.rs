use crate::base::PropType;
use crate::color::WatColor;
use crate::node::WatNode;
use crate::parse_helpers;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use skia_safe::{Canvas, Paint, PaintStyle, Path, Point};

pub struct GraphGizmo {
    pub values: Vec<f32>,
    pub line_color: WatColor,
    pub fill_color: Option<WatColor>,
    pub line_width: f32,
    pub min: Option<f32>,
    pub max: Option<f32>,
    pub min_range: f32,
}

impl GraphGizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &Canvas,
        resources: &crate::base::Resources,
    ) {
        if self.values.len() < 2 {
            return;
        }

        let rect = &nodevec[myid].rect;
        let padding = 5.0;
        let x = rect.left() + padding;
        let y = rect.top() + padding;
        let w = (rect.width() - padding * 2.0).max(0.0);
        let h = (rect.height() - padding * 2.0).max(0.0);

        let mut vmin = self.min.unwrap_or_else(|| self.values.iter().cloned().fold(f32::INFINITY, f32::min));
        let mut vmax = self.max.unwrap_or_else(|| self.values.iter().cloned().fold(f32::NEG_INFINITY, f32::max));

        let diff = vmax - vmin;
        if diff < self.min_range {
            let expand = (self.min_range - diff) * 0.5;
            vmin -= expand;
            vmax += expand;
        }

        let vsize = vmax - vmin;
        if vsize <= 0.0 {
            return;
        }

        let dp_width = w / (self.values.len() - 1) as f32;
        let points: Vec<Point> = self.values
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let norm = (v - vmin) / vsize;
                Point::new(x + i as f32 * dp_width, y + (1.0 - norm) * h)
            })
            .collect();

        let baseline_y = y + h;

        // Fill under curve
        if let Some(fc) = self.fill_color {
            let mut fill_path = Path::new();
            fill_path.move_to(Point::new(points[0].x, baseline_y));
            fill_path.line_to(points[0]);

            for i in 0..points.len() - 1 {
                let p0 = if i == 0 { points[0] } else { points[i - 1] };
                let p1 = points[i];
                let p2 = points[i + 1];
                let p3 = if i + 2 < points.len() { points[i + 2] } else { *points.last().unwrap() };

                let c1 = Point::new(p1.x + (p2.x - p0.x) / 6.0, p1.y + (p2.y - p0.y) / 6.0);
                let c2 = Point::new(p2.x - (p3.x - p1.x) / 6.0, p2.y - (p3.y - p1.y) / 6.0);

                fill_path.cubic_to(c1, c2, p2);
            }

            fill_path.line_to(Point::new(points.last().unwrap().x, baseline_y));
            fill_path.close();

            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_style(PaintStyle::Fill);
            paint.set_color(fc.resolve(resources));
            canvas.draw_path(&fill_path, &paint);
        }

        // Stroke curve
        let mut curve_path = Path::new();
        curve_path.move_to(points[0]);
        for i in 0..points.len() - 1 {
            let p0 = if i == 0 { points[0] } else { points[i - 1] };
            let p1 = points[i];
            let p2 = points[i + 1];
            let p3 = if i + 2 < points.len() { points[i + 2] } else { *points.last().unwrap() };

            let c1 = Point::new(p1.x + (p2.x - p0.x) / 6.0, p1.y + (p2.y - p0.y) / 6.0);
            let c2 = Point::new(p2.x - (p3.x - p1.x) / 6.0, p2.y - (p3.y - p1.y) / 6.0);

            curve_path.cubic_to(c1, c2, p2);
        }

        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_style(PaintStyle::Stroke);
        paint.set_stroke_width(self.line_width);
        paint.set_color(self.line_color.resolve(resources));
        canvas.draw_path(&curve_path, &paint);
    }

    fn new_empty() -> Self {
        Self {
            values: vec![],
            line_color: WatColor::from(skia_safe::Color::WHITE),
            fill_color: None,
            line_width: 2.0,
            min: None,
            max: None,
            min_range: 30.0,
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &crate::base::Resources,
    ) {
        // Values come as a ValueList from Lua
        self.values = if let Some(PropType::ValueList(vlist)) = props.get("values") {
            vlist.iter().filter_map(|s| s.parse::<f32>().ok()).collect()
        } else {
            vec![]
        };
        self.line_color = parse_helpers::get_color_prop(props, "line_color", resources)
            .unwrap_or_else(|| WatColor::from(skia_safe::Color::WHITE));
        self.fill_color = parse_helpers::get_color_prop(props, "fill_color", resources);
        self.line_width = parse_helpers::get_f32_prop(props, "line_width").unwrap_or(2.0);
        self.min = parse_helpers::get_f32_prop(props, "min");
        self.max = parse_helpers::get_f32_prop(props, "max");
        self.min_range = parse_helpers::get_f32_prop(props, "min_range").unwrap_or(30.0);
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
