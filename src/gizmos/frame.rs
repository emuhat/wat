use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::helpers::pressable::Pressable;
use crate::node::WatNode;
use crate::parse_helpers;
use skia_safe::{Color, Rect};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

fn f32_to_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub struct FrameGizmo {
    pub alpha: Option<f32>,
    pub enabled: bool,
    pressed_color: WatColor,
    corner_radius: f32,
    pub pressable: Pressable,
}

impl FrameGizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        if let Some(alpha) = self.alpha {
            canvas.save_layer_alpha(None, f32_to_u8(alpha) as u32);
        }

        let me = &nodevec[myid];
        let rect = &me.rect;
        me.render_bg(canvas, &resources);

        canvas.save();
        canvas.translate((rect.left(), rect.top()));

        // Press-flash overlay sits between the frame's own background
        // (render_bg / background_gradient) and its children, so content
        // (text, icons, images) remains fully visible on top of the flash.
        if self.pressable.has_handler() || self.pressable.transition.is_some() {
            let local_rect = Rect::from_xywh(0.0, 0.0, rect.width(), rect.height());
            let pressed_color = self.pressed_color.resolve(resources);
            self.pressable.render_overlay(canvas, &local_rect, self.corner_radius, pressed_color);
        }

        for cindex in &me.child_indices {
            nodevec[*cindex]
                .gizmo_node
                .render(&nodevec, *cindex, canvas, resources);
        }

        canvas.restore();

        if self.alpha.is_some() {
            canvas.restore();
        }
    }

    pub fn update(&mut self, nodevec: &Vec<WatNode>, myid: usize) {
        self.pressable.update();

        let me = &nodevec[myid];
        for cindex in &me.child_indices {
            let cnode = &nodevec[*cindex];
            cnode.gizmo_node.update(nodevec, *cindex);
        }
    }

    pub fn find_grab(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        pt: skia_safe::Point,
    ) -> Option<usize> {
        let me = &nodevec[myid];

        // Don't allow grabbing of translucent objects
        if self.alpha.is_some() && self.alpha.unwrap() < 1.0 {
            return None;
        }

        // Iterate children in REVERSE order so the last-rendered (topmost,
        // visually on top) child is tested first.
        for child_node_index in me.child_indices.iter().rev() {
            let child = &nodevec[*child_node_index];

            if let Some(xf_point) = child.check_and_transform_point(pt) {
                let maybe_grabbed =
                    child
                        .gizmo_node
                        .find_grab(nodevec, *child_node_index, xf_point);
                if maybe_grabbed.is_some() {
                    return maybe_grabbed;
                }
            }
        }

        // If this frame has a tap handler and no child claimed the grab,
        // claim it and start the press animation.
        if self.enabled && self.pressable.has_handler() {
            return self.pressable.find_grab(myid);
        }

        None
    }

    pub fn ungrab(&mut self) {
        self.pressable.ungrab();
    }

    pub fn cancel_grab(&mut self) {
        self.pressable.cancel_grab();
    }

    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) {
        self.pressable.grab_moved_with_rect(&nodevec[myid].rect, pt);
    }

    pub fn set_on_pressed<F>(&mut self, f: F)
    where
        F: FnMut() + 'static,
    {
        self.pressable.set_on_pressed(f);
    }
}

impl FrameGizmo {
    fn new_empty() -> Self {
        Self {
            alpha: None,
            enabled: true,
            pressed_color: WatColor::from(Color::from_argb(0, 0, 0, 0)),
            corner_radius: 0.0,
            pressable: Pressable::new(),
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &crate::base::Resources,
    ) {
        self.alpha = parse_helpers::get_f32_prop(props, "alpha");
        self.pressed_color = parse_helpers::get_color_prop(props, "pressed_color", resources)
            .unwrap_or_else(|| WatColor::from_name("action_pressed".to_string(), resources));
        self.corner_radius = parse_helpers::get_f32_prop(props, "corner_radius").unwrap_or(0.0);
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &crate::base::Resources,
    ) -> Rc<RefCell<FrameGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }
}
