use crate::base::PropType;
use crate::color::WatColor;
use crate::node::WatNode;
use crate::parse_helpers;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub struct SimpleTextGizmo {
    pub value: String,
    pub size: f32,
    pub color: WatColor,
    /// Horizontal alignment: 0.0 = left, 0.5 = center, 1.0 = right
    pub align: f32,
}

impl SimpleTextGizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::Canvas,
        resources: &crate::base::Resources,
    ) {
        if self.value.is_empty() {
            return;
        }

        let rect = &nodevec[myid].rect;
        let font = crate::base::default_bold_font(self.size);

        let mut paint = skia_safe::Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(self.color.resolve(resources));

        let (text_width, bounds) = font.measure_str(&self.value, Some(&paint));
        let x = rect.left() + (rect.width() - text_width) * self.align;
        let text_height = bounds.height();
        let y = rect.top() + (rect.height() + text_height) / 2.0;

        if let Some(blob) = skia_safe::TextBlob::from_str(&self.value, &font) {
            canvas.draw_text_blob(&blob, (x, y), &paint);
        }
    }

    fn new_empty() -> Self {
        Self {
            value: String::new(),
            size: 16.0,
            color: WatColor::from(skia_safe::Color::BLACK),
            align: 0.5,
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &crate::base::Resources,
    ) {
        self.value = parse_helpers::get_string_prop(props, "value").unwrap_or_default();
        self.size = parse_helpers::get_f32_prop(props, "size").unwrap_or(16.0);
        self.color = parse_helpers::get_color_prop(props, "color", resources)
            .unwrap_or_else(|| WatColor::from(skia_safe::Color::BLACK));
        self.align = parse_helpers::get_f32_prop(props, "align").unwrap_or(0.5);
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
