use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::helpers::marquee::{marquee_offset, MarqueeConfig};
use crate::node::WatNode;
use crate::parse_helpers;
use crate::parse_helpers::get_string_prop;
use skia_safe::Color;
use skia_safe::Paint;
use skia_safe::Point;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

enum HAlign {
    Left,
    Center,
    Right,
}

// #[derive(Debug)]
pub struct LabelGizmo {
    pub text: Option<String>,
    pub text_color: WatColor,
    // pub font_size: f32,
    pub font_index: Option<usize>,
    halign: HAlign,
    marquee: bool,
    marquee_start: Option<Instant>,
    last_text_for_marquee: Option<String>,
}

impl LabelGizmo {
    pub fn render(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        nodevec[myid].render_bg(canvas, &resources);

        // draw the text
        if let Some(text) = &self.text {
            if let Some(font_index) = self.font_index {
                let rect = &nodevec[myid].rect;
                let font = resources.get_font_from_index(font_index);
                let mut paint = Paint::default();

                let metrics = font.metrics().1;

                // Distance from baseline to top (typically negative)
                let ascent = metrics.ascent;

                let baseline_y = rect.top() - ascent; // ascent is negative

                // Get width and bounds
                let (_, bounds): (f32, skia_safe::Rect) = font.measure_str(&text, Some(&paint));

                canvas.save();
                canvas.clip_rect(rect, skia_safe::ClipOp::Intersect, true);

                let overflowing = self.marquee && bounds.width() > rect.width();

                let xoff = if overflowing {
                    if self.last_text_for_marquee.as_deref() != Some(text.as_str()) {
                        self.last_text_for_marquee = Some(text.clone());
                        self.marquee_start = Some(Instant::now());
                    }
                    let start = self.marquee_start.get_or_insert_with(Instant::now);
                    let elapsed = start.elapsed().as_secs_f32();
                    marquee_offset(
                        bounds.width(),
                        rect.width(),
                        elapsed,
                        &MarqueeConfig::default(),
                    )
                } else {
                    match self.halign {
                        HAlign::Left => 0.0,
                        HAlign::Center => (rect.width() - bounds.width()) / 2.0,
                        HAlign::Right => rect.width() - bounds.width() - 1.0, // not sure why we need this
                    }
                };

                paint.set_color(self.text_color.resolve(&resources));
                canvas.draw_str(
                    &text,
                    Point::new(rect.left() + xoff, baseline_y),
                    &font,
                    &paint,
                );

                canvas.restore();
            }
        }
    }

    fn new_empty() -> Self {
        Self {
            text: None,
            text_color: WatColor::from(Color::BLACK),
            font_index: None,
            halign: HAlign::Left,
            marquee: false,
            marquee_start: None,
            last_text_for_marquee: None,
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        self.text = get_string_prop(props, "text");
        self.text_color = parse_helpers::get_color_prop(props, "text_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::BLACK));
        self.font_index = resources.index_from_font_key(get_string_prop(props, "font"));
        self.halign = match get_string_prop(props, "halign").as_deref() {
            Some("center") => HAlign::Center,
            Some("right") => HAlign::Right,
            _ => HAlign::Left,
        };
        self.marquee = parse_helpers::get_bool_prop(props, "marquee").unwrap_or(false);
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<LabelGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }
}
