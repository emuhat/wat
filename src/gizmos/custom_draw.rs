use crate::base::{PropType, Resources};
use crate::color::WatColor;
use crate::node::WatNode;
use crate::parse_helpers;
use skia_safe::Rect;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub struct CustomDrawGizmo {
    on_draw: Option<Box<dyn Fn(&skia_safe::canvas::Canvas, &Rect, &Resources)>>,
    /// The node's declared props, retained so the Rust owner of a custom node
    /// can read back values it defined in Lua (e.g. an overlay's colors)
    /// instead of hardcoding them. Read once at build time, not per draw.
    props: HashMap<String, PropType>,
}

impl CustomDrawGizmo {
    pub fn set_on_draw<F>(&mut self, f: F)
    where
        F: Fn(&skia_safe::canvas::Canvas, &Rect, &Resources) + 'static,
    {
        self.on_draw = Some(Box::new(f));
    }

    /// Read back a color prop declared on this custom node in Lua, resolving
    /// palette names against `resources`. Returns `None` if the prop is absent
    /// so callers can fall back to a default. Intended for one-time reads at
    /// construction — the result should be captured into the draw closure, not
    /// looked up per frame.
    pub fn color(&self, name: &str, resources: &Resources) -> Option<WatColor> {
        parse_helpers::get_color_prop(&self.props, name, resources)
    }

    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        if let Some(f) = &self.on_draw {
            let rect = &nodevec[myid].rect;
            let local_rect = Rect::from_xywh(0.0, 0.0, rect.width(), rect.height());
            canvas.save();
            canvas.translate((rect.left(), rect.top()));
            f(canvas, &local_rect, resources);
            canvas.restore();
        }
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        _resources: &Resources,
    ) -> Rc<RefCell<CustomDrawGizmo>> {
        Rc::new(RefCell::new(Self {
            on_draw: None,
            props: props.clone(),
        }))
    }

    pub fn apply_props(&mut self, _props: &HashMap<String, PropType>, _resources: &Resources) {}
}
