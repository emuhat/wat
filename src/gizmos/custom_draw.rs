use crate::base::{PropType, Resources};
use crate::node::WatNode;
use skia_safe::Rect;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub struct CustomDrawGizmo {
    on_draw: Option<Box<dyn Fn(&skia_safe::canvas::Canvas, &Rect, &Resources)>>,
}

impl CustomDrawGizmo {
    pub fn set_on_draw<F>(&mut self, f: F)
    where
        F: Fn(&skia_safe::canvas::Canvas, &Rect, &Resources) + 'static,
    {
        self.on_draw = Some(Box::new(f));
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
        _props: &HashMap<String, PropType>,
        _resources: &Resources,
    ) -> Rc<RefCell<CustomDrawGizmo>> {
        Rc::new(RefCell::new(Self { on_draw: None }))
    }

    pub fn apply_props(&mut self, _props: &HashMap<String, PropType>, _resources: &Resources) {}
}
