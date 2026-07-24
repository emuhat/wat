use crate::base::PropType;
use crate::base::Resources;
use crate::helpers::transition::Transition;
use crate::node::WatNode;
use crate::parse_helpers::get_usize_prop;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const SWITCH_DURATION: f32 = 0.15;

struct ActiveSwitch {
    switching_to_index: usize,
    transition: Transition,
}

pub struct SwitcherGizmo {
    pub draw_index: usize,
    active_switch: Option<ActiveSwitch>,
    /// `draw_index` is runtime state the host owns (which page is showing),
    /// not a value the layout re-asserts on every reconcile. We read the Lua
    /// `draw_index` once, at first build; later `apply_props` calls (hot
    /// reload) leave the live index alone so the active page survives an edit.
    initialized: bool,
}

impl SwitcherGizmo {
    pub fn find_grab(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        pt: skia_safe::Point,
    ) -> Option<usize> {
        // If there's a switch going on, nobody gets a grab
        if self.active_switch.is_some() {
            return None;
        }

        let me = &nodevec[myid];

        let child_index = me.child_indices[self.draw_index];
        let child = &nodevec[child_index];

        if let Some(xf_point) = child.check_and_transform_point(pt) {
            return child.gizmo_node.find_grab(nodevec, child_index, xf_point);
        }

        None // nothing grabbed
    }

    pub fn is_animating(&self) -> bool {
        self.active_switch.is_some()
    }

    pub fn update(&mut self, nodevec: &Vec<WatNode>, myid: usize) {
        let me = &nodevec[myid];

        // Update the children
        for cindex in &me.child_indices {
            let cnode = &nodevec[*cindex];
            cnode.gizmo_node.update(nodevec, *cindex);
        }

        // Update the transition if there is one
        let mut switch_to: Option<usize> = None;
        if let Some(active_switch) = &mut self.active_switch {
            active_switch.transition.update();
            if active_switch.transition.done {
                switch_to = Some(active_switch.switching_to_index);
            }
        }

        // Finalize the switch if we're done
        if let Some(switch_to) = switch_to {
            self.draw_index = switch_to;
            self.active_switch = None;
        }
    }

    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        nodevec[myid].render_bg(canvas, &resources);

        let me = &nodevec[myid];
        let rect = &me.rect;

        // clip and recurse for all children
        canvas.save();
        canvas.translate((rect.left(), rect.top()));

        // If we're fading out the current page to switch to a new one, start doing that
        if let Some(active_switch) = &self.active_switch {
            canvas.save_layer_alpha(None, 255 - active_switch.transition.alpha() as u32);
        }

        // render the child we care about
        let cindex = me.child_indices[self.draw_index];
        nodevec[cindex]
            .gizmo_node
            .render(&nodevec, cindex, canvas, resources);

        // If we were fading out, then restore the canvas
        if self.active_switch.is_some() {
            canvas.restore();
        }

        // If we're switching, now render the page we're switching to
        if let Some(active_switch) = &self.active_switch {
            canvas.save_layer_alpha(None, active_switch.transition.alpha() as u32);

            let cindex = me.child_indices[active_switch.switching_to_index];
            nodevec[cindex]
                .gizmo_node
                .render(&nodevec, cindex, canvas, resources);

            canvas.restore();
        }

        canvas.restore();
    }

    fn new_empty() -> Self {
        Self {
            draw_index: 0,
            active_switch: None,
            initialized: false,
        }
    }

    /// `draw_index` is a prop but `active_switch` is runtime state and is
    /// preserved across `apply_props` calls. Note: this simple version does
    /// NOT start a transition when `draw_index` changes — that's a Step B
    /// enhancement. For Step A, we match the current behavior (direct write).
    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        _resources: &crate::base::Resources,
    ) {
        // Only honor the Lua `draw_index` on first build. On reload the host's
        // current page wins — see the `initialized` field.
        if !self.initialized {
            self.draw_index = get_usize_prop(props, "draw_index").unwrap_or(0);
            self.initialized = true;
        }
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &crate::base::Resources,
    ) -> Rc<RefCell<SwitcherGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }

    /// The page index the switcher will settle on. If a switch animation is
    /// in flight, returns the target index so callers can react to the new
    /// page during the cross-fade rather than after it completes.
    pub fn target_index(&self) -> usize {
        self.active_switch
            .as_ref()
            .map(|s| s.switching_to_index)
            .unwrap_or(self.draw_index)
    }

    pub fn switch_to_index(&mut self, index: usize, immediate: bool) {
        // For immediate switching just change the draw index
        if immediate {
            self.draw_index = index;
        }
        // start the switch
        else {
            self.active_switch = Some(ActiveSwitch {
                switching_to_index: index,
                transition: Transition::new(true, SWITCH_DURATION),
            });
        }
    }
}
