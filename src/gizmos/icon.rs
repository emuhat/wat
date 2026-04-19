use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::helpers::svg::LoadedSvg;
use crate::node::WatNode;
use crate::parse_helpers;
use crate::parse_helpers::get_string_prop;
use skia_safe::{color_filters, BlendMode, Color, Paint};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Non-interactive SVG icon. Renders the SVG centered in its rect, tinted
/// with `tint_color`. Unlike Button, it does not participate in hit testing.
pub struct IconGizmo {
    icon: Option<String>,
    last_rect: Option<skia_safe::Rect>,
    svg: Option<LoadedSvg>,
    tint_color: WatColor,
}

impl IconGizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let rect = &nodevec[myid].rect;
        nodevec[myid].render_bg(canvas, resources);

        if let Some(svg) = &self.svg {
            let mut paint = Paint::default();
            let pad_x = ((rect.width() - svg.width) / 2.0).floor();
            let pad_y = ((rect.height() - svg.height) / 2.0).floor();
            paint.set_color_filter(color_filters::blend(
                self.tint_color.resolve(resources),
                BlendMode::SrcIn,
            ));
            svg.draw_with_tint(
                canvas,
                rect.left() + pad_x,
                rect.top() + pad_y,
                Some(&paint),
            );
        }
    }

    fn new_empty() -> Self {
        Self {
            icon: None,
            last_rect: None,
            svg: None,
            tint_color: WatColor::from(Color::WHITE),
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        self.tint_color = parse_helpers::get_color_prop(props, "tint_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::WHITE));

        let new_icon = get_string_prop(props, "icon");
        let new_rect = parse_helpers::get_rect_prop(props);
        if new_icon != self.icon || new_rect != self.last_rect {
            self.icon = new_icon.clone();
            self.last_rect = new_rect;
            self.svg = None;
            if let (Some(rect), Some(svgfile)) = (new_rect, new_icon) {
                let tw = rect.width() as u32;
                let th = rect.height() as u32;
                if tw > 0 && th > 0 {
                    if let Ok(svg) = LoadedSvg::from_file(&svgfile, tw, th, 0.6) {
                        self.svg = Some(svg);
                    }
                }
            }
        }
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<IconGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }
}
