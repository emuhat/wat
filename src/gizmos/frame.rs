use crate::base::PropType;
use crate::base::Resources;
use crate::node::WatNode;
use crate::parse_helpers;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

fn f32_to_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub struct FrameGizmo {
    pub alpha: Option<f32>,
    on_pressed: Option<Box<dyn FnMut()>>,
}

impl FrameGizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        // Push a layer alpha if one was specified
        if let Some(alpha) = self.alpha {
            canvas.save_layer_alpha(None, f32_to_u8(alpha) as u32);
        }

        let me = &nodevec[myid];
        let rect = &me.rect;
        me.render_bg(canvas, &resources);

        // clip and recurse for all children
        canvas.save();
        canvas.translate((rect.left(), rect.top()));
        // canvas.clip_rect(rect.with_offset(root), skia_safe::ClipOp::Intersect, true);

        // let new_root = Point::new(rect.left(), rect.top()).add(root);
        for cindex in &me.child_indices {
            nodevec[*cindex]
                .gizmo_node
                .render(&nodevec, *cindex, canvas, resources);
        }

        canvas.restore();

        // Pop the alpha layer if present
        if self.alpha.is_some() {
            canvas.restore();
        }
    }

    pub fn update(&self, nodevec: &Vec<WatNode>, myid: usize) {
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
        // visually on top) child is tested first. Children are rendered
        // front-to-back in child_indices order, so the last child is
        // rendered on top and should claim overlapping grabs before its
        // older siblings. Without this, an overlay like the hoisted modal
        // root gets bypassed by the main content underneath it.
        for child_node_index in me.child_indices.iter().rev() {
            let child = &nodevec[*child_node_index];

            // Check and see if the point is in this child's rect
            if let Some(xf_point) = child.check_and_transform_point(pt) {
                // If so, recurse and return if we got a hit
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
        // claim it ourselves so `ungrab` can fire the callback.
        if self.on_pressed.is_some() {
            return Some(myid);
        }

        None // nothing grabbed
    }

    pub fn ungrab(&mut self) {
        if let Some(cb) = &mut self.on_pressed {
            cb();
        }
    }

    pub fn set_on_pressed<F>(&mut self, f: F)
    where
        F: FnMut() + 'static,
    {
        self.on_pressed = Some(Box::new(f));
    }
}

impl FrameGizmo {
    fn new_empty() -> Self {
        Self {
            alpha: None,
            on_pressed: None,
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        _resources: &crate::base::Resources,
    ) {
        self.alpha = parse_helpers::get_f32_prop(props, "alpha");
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
