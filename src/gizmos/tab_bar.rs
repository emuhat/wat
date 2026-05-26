use crate::base::PropType;
use crate::color::WatColor;
use crate::node::WatNode;
use crate::parse_helpers;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use skia_safe::{Canvas, Paint, RRect, Rect, TextBlob};

pub struct TabBarGizmo {
    pub tabs: Vec<String>,
    pub active: String,
    pub active_color: WatColor,
    pub inactive_color: WatColor,
    pub text_color: WatColor,
    pub corner_radius: f32,
}

impl TabBarGizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &Canvas,
        resources: &crate::base::Resources,
    ) {
        let rect = &nodevec[myid].rect;
        let bar_rect = Rect::from_xywh(rect.left(), rect.top(), rect.width(), rect.height());
        let bar_rrect = RRect::new_rect_xy(bar_rect, self.corner_radius, self.corner_radius);

        // Background
        let mut bg_paint = Paint::default();
        bg_paint.set_anti_alias(true);
        bg_paint.set_color(self.inactive_color.resolve(resources));
        canvas.draw_rrect(bar_rrect, &bg_paint);

        let font_size = (rect.height() * 0.4).min(20.0);
        let font = crate::base::default_bold_font(font_size);

        let tab_count = self.tabs.len().max(1) as f32;
        let tab_width = rect.width() / tab_count;

        for (i, label) in self.tabs.iter().enumerate() {
            let is_active = label == &self.active;
            let tx = rect.left() + i as f32 * tab_width;

            if is_active {
                let inset = 3.0;
                let tab_rect = Rect::from_xywh(
                    tx + inset, rect.top() + inset,
                    tab_width - inset * 2.0, rect.height() - inset * 2.0,
                );
                let cr = self.corner_radius - inset;
                let tab_rrect = RRect::new_rect_xy(tab_rect, cr, cr);
                let mut active_paint = Paint::default();
                active_paint.set_anti_alias(true);
                active_paint.set_color(self.active_color.resolve(resources));
                canvas.draw_rrect(tab_rrect, &active_paint);
            }

            let mut text_paint = Paint::default();
            text_paint.set_anti_alias(true);
            text_paint.set_color(self.text_color.resolve(resources));

            let (text_width, bounds) = font.measure_str(label, Some(&text_paint));
            let x = tx + (tab_width - text_width) / 2.0;
            let text_height = bounds.height();
            let y = rect.top() + (rect.height() + text_height) / 2.0;

            if let Some(blob) = TextBlob::from_str(label, &font) {
                canvas.draw_text_blob(&blob, (x, y), &text_paint);
            }
        }
    }

    /// Returns tab hit rects for tap handling: (tab_label, x, y, w, h)
    pub fn hit_rects(&self, rect: &skia_safe::Rect) -> Vec<(String, f32, f32, f32, f32)> {
        let tab_count = self.tabs.len().max(1) as f32;
        let tab_width = rect.width() / tab_count;
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, label)| {
                (
                    label.clone(),
                    rect.left() + i as f32 * tab_width,
                    rect.top(),
                    tab_width,
                    rect.height(),
                )
            })
            .collect()
    }

    fn new_empty() -> Self {
        Self {
            tabs: vec![],
            active: String::new(),
            active_color: WatColor::from(skia_safe::Color::from_argb(255, 80, 136, 220)),
            inactive_color: WatColor::from(skia_safe::Color::from_argb(255, 230, 230, 235)),
            text_color: WatColor::from(skia_safe::Color::WHITE),
            corner_radius: 16.0,
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &crate::base::Resources,
    ) {
        self.tabs = if let Some(PropType::ValueList(vlist)) = props.get("tabs") {
            vlist.clone()
        } else {
            vec![]
        };
        self.active = parse_helpers::get_string_prop(props, "active").unwrap_or_default();
        self.active_color = parse_helpers::get_color_prop(props, "active_color", resources)
            .unwrap_or_else(|| WatColor::from(skia_safe::Color::from_argb(255, 80, 136, 220)));
        self.inactive_color = parse_helpers::get_color_prop(props, "inactive_color", resources)
            .unwrap_or_else(|| WatColor::from(skia_safe::Color::from_argb(255, 230, 230, 235)));
        self.text_color = parse_helpers::get_color_prop(props, "text_color", resources)
            .unwrap_or_else(|| WatColor::from(skia_safe::Color::WHITE));
        self.corner_radius = parse_helpers::get_f32_prop(props, "corner_radius").unwrap_or(16.0);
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
