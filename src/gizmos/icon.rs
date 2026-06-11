use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::node::WatNode;
use crate::parse_helpers;
use crate::parse_helpers::{get_f32_prop, get_string_prop};
use skia_safe::{color_filters, BlendMode, Paint};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

// Fraction of the rect's smaller dimension the SVG content occupies. Matches
// the historical `scalar = 0.6` argument once baked into LoadedSvg::from_file.
const ICON_SCALE: f32 = 0.6;

/// Non-interactive SVG icon. Renders the SVG centered in its rect. If
/// `tint_color` is set, a `SrcIn` color filter recolors the whole SVG with
/// that color — good for monochrome glyphs. If omitted, the SVG renders
/// in its native colors (e.g. full-color emojis). Does not participate in
/// hit testing.
const GLOW_SIGMA: f32 = 4.0;

pub struct IconGizmo {
    pub icon: Option<String>,
    tint_color: Option<WatColor>,
    glow_color: Option<WatColor>,
    glow_sigma: f32,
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

        let Some(path) = self.icon.as_deref() else { return };
        let tw = (rect.width() * ICON_SCALE) as u32;
        let th = (rect.height() * ICON_SCALE) as u32;
        if tw == 0 || th == 0 {
            return;
        }
        let svg = resources.svg_cache.borrow_mut().get(path, tw, th);
        let Some(svg) = svg else { return };

        let pad_x = ((rect.width() - svg.width) / 2.0).floor();
        let pad_y = ((rect.height() - svg.height) / 2.0).floor();
        let x = rect.left() + pad_x;
        let y = rect.top() + pad_y;

        let tint_paint = self.tint_color.as_ref().map(|tint| {
            let mut paint = Paint::default();
            paint.set_color_filter(color_filters::blend(
                tint.resolve(resources),
                BlendMode::SrcIn,
            ));
            paint
        });

        match &self.glow_color {
            Some(glow) => {
                svg.draw_with_glow(
                    canvas,
                    x,
                    y,
                    glow.resolve(resources),
                    self.glow_sigma,
                    tint_paint.as_ref(),
                );
            }
            None => {
                svg.draw_with_tint(canvas, x, y, tint_paint.as_ref());
            }
        }
    }

    fn new_empty() -> Self {
        Self {
            icon: None,
            tint_color: None,
            glow_color: None,
            glow_sigma: GLOW_SIGMA,
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        self.tint_color = parse_helpers::get_color_prop(props, "tint_color", resources);
        self.glow_color = parse_helpers::get_color_prop(props, "glow_color", resources);
        self.glow_sigma = get_f32_prop(props, "glow_sigma").unwrap_or(GLOW_SIGMA);
        self.icon = get_string_prop(props, "icon");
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
