use crate::base::Resources;
use anyhow::anyhow;
use std::cell::RefCell;
use std::rc::Rc;

use crate::base::PropType;
use crate::gizmos::button::ButtonGizmo;
use crate::gizmos::custom_draw::CustomDrawGizmo;
use crate::gizmos::checkbox::CheckboxGizmo;
use crate::gizmos::dummy::DummyGizmo;
use crate::gizmos::frame::FrameGizmo;
use crate::gizmos::graph::GraphGizmo;
use crate::gizmos::grid::GridGizmo;
use crate::gizmos::icon::IconGizmo;
use crate::gizmos::image::ImageGizmo;
use crate::gizmos::label::LabelGizmo;
use crate::gizmos::linear_gradient::LinearGradientGizmo;
use crate::gizmos::list::ListGizmo;
use crate::gizmos::rect::RectGizmo;
use crate::gizmos::simple_text::SimpleTextGizmo;
use crate::gizmos::slider::SliderGizmo;
use crate::gizmos::switcher::SwitcherGizmo;
use crate::gizmos::tab_bar::TabBarGizmo;
use crate::node::WatNode;
use std::collections::HashMap;

fn starts_with_underscore(s: &str) -> bool {
    s.chars().next() == Some('_')
}

pub enum Gizmo {
    Button(Rc<RefCell<ButtonGizmo>>),
    CustomDraw(Rc<RefCell<CustomDrawGizmo>>),
    Checkbox(Rc<RefCell<CheckboxGizmo>>),
    Dummy(Rc<RefCell<DummyGizmo>>),
    Frame(Rc<RefCell<FrameGizmo>>),
    Graph(Rc<RefCell<GraphGizmo>>),
    Grid(Rc<RefCell<GridGizmo>>),
    Row(Rc<RefCell<FrameGizmo>>),
    Column(Rc<RefCell<FrameGizmo>>),
    Icon(Rc<RefCell<IconGizmo>>),
    Image(Rc<RefCell<ImageGizmo>>),
    Label(Rc<RefCell<LabelGizmo>>),
    LinearGradient(Rc<RefCell<LinearGradientGizmo>>),
    List(Rc<RefCell<ListGizmo>>),
    Rect(Rc<RefCell<RectGizmo>>),
    SimpleText(Rc<RefCell<SimpleTextGizmo>>),
    Slider(Rc<RefCell<SliderGizmo>>),
    Switcher(Rc<RefCell<SwitcherGizmo>>),
    TabBar(Rc<RefCell<TabBarGizmo>>),
}

impl Gizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        if nodevec[myid].hidden.get() {
            return;
        }
        match self {
            Gizmo::Button(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Checkbox(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::CustomDraw(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Dummy(_rc) => {}
            Gizmo::Frame(rc) | Gizmo::Row(rc) | Gizmo::Column(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Graph(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Grid(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Icon(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Image(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Label(rc) => rc.borrow_mut().render(nodevec, myid, canvas, resources),
            Gizmo::LinearGradient(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::List(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Rect(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::SimpleText(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Slider(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Switcher(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::TabBar(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
        }
    }

    pub fn update(&self, nodevec: &Vec<WatNode>, myid: usize) {
        if nodevec[myid].hidden.get() {
            return;
        }
        match self {
            Gizmo::Button(rc) => rc.borrow_mut().update(),
            Gizmo::List(rc) => rc.borrow_mut().update(nodevec, myid),
            Gizmo::Grid(rc) => rc.borrow_mut().update(nodevec, myid),
            Gizmo::Switcher(rc) => rc.borrow_mut().update(nodevec, myid),
            Gizmo::Frame(rc) | Gizmo::Row(rc) | Gizmo::Column(rc) => {
                rc.borrow_mut().update(nodevec, myid)
            }
            Gizmo::Image(rc) => rc.borrow_mut().update(nodevec, myid),
            // Rect renders and hit-tests children, so it must tick them too.
            Gizmo::Rect(rc) => rc.borrow().update(nodevec, myid),
            // Eases/predicts the thumb between sparse touch samples while grabbed.
            Gizmo::Slider(rc) => rc.borrow_mut().update(),
            Gizmo::Label(_) | Gizmo::Dummy(_) | Gizmo::LinearGradient(_) => {}
            Gizmo::Graph(_) | Gizmo::SimpleText(_) | Gizmo::TabBar(_) | Gizmo::Icon(_) => {}
            Gizmo::CustomDraw(_) => {}
            // No per-frame work: state changes only on tap.
            Gizmo::Checkbox(_) => {}
        }
    }

    /// Whether this gizmo (or anything under it) still owes future frames —
    /// a running transition, scroll momentum, a marquee mid-scroll, an async
    /// load that hasn't landed. Drives `WatContainer::needs_redraw`, so a
    /// gizmo that animates without reporting it here will appear frozen when
    /// the host is idle-skipping frames.
    ///
    /// Hidden subtrees are skipped: they aren't drawn, so their animations
    /// can't be visible. Note this deliberately walks *all* children, not just
    /// the ones currently drawn (a switcher's off-screen page may still have
    /// an image load in flight that should be picked up when it's shown).
    pub fn is_animating(&self, nodevec: &Vec<WatNode>, myid: usize) -> bool {
        if nodevec[myid].hidden.get() {
            return false;
        }

        let self_animating = match self {
            Gizmo::Button(rc) => rc.borrow().is_animating(),
            Gizmo::Checkbox(rc) => rc.borrow().is_animating(),
            Gizmo::Frame(rc) | Gizmo::Row(rc) | Gizmo::Column(rc) => rc.borrow().is_animating(),
            Gizmo::Grid(rc) => rc.borrow().is_animating(),
            Gizmo::Image(rc) => rc.borrow().is_animating(),
            Gizmo::Label(rc) => rc.borrow().is_animating(),
            Gizmo::List(rc) => rc.borrow().is_animating(),
            Gizmo::Slider(rc) => rc.borrow().is_animating(),
            Gizmo::Switcher(rc) => rc.borrow().is_animating(),
            // Nothing time-varying of their own; they may still contain
            // children that do, which the walk below covers.
            Gizmo::CustomDraw(_)
            | Gizmo::Dummy(_)
            | Gizmo::Graph(_)
            | Gizmo::Icon(_)
            | Gizmo::LinearGradient(_)
            | Gizmo::Rect(_)
            | Gizmo::SimpleText(_)
            | Gizmo::TabBar(_) => false,
        };
        if self_animating {
            return true;
        }

        nodevec[myid]
            .child_indices
            .iter()
            .any(|ci| nodevec[*ci].gizmo_node.is_animating(nodevec, *ci))
    }

    /// Roll back a grab without firing its click / decision. Distinct from
    /// `ungrab` in that nothing is emitted: no button callback, no list item
    /// selection, no modal open/close. Used by hosts when an ambiguous
    /// touch gesture turns out to be a scroll rather than a tap.
    pub fn cancel_grab(&self) {
        match self {
            Gizmo::Button(rc) => rc.borrow_mut().cancel_grab(),
            Gizmo::Checkbox(rc) => rc.borrow_mut().cancel_grab(),
            Gizmo::Slider(rc) => {
                // Sliders track press state but have no cancel semantics
                // beyond clearing it; their value stays where it is.
                rc.borrow_mut().pressed = false;
            }
            Gizmo::Frame(rc) | Gizmo::Row(rc) | Gizmo::Column(rc) => {
                rc.borrow_mut().cancel_grab()
            }
            _ => {}
        }
    }

    /// Returns true if the released grab constituted a legitimate activation
    /// (e.g. a button that was still in the pressed state at release time).
    /// Returns false if the user moved off the grab target before releasing
    /// and the gizmo should suppress its "clicked" behaviour.
    pub fn ungrab(&self) -> bool {
        match self {
            Gizmo::Button(rc) => rc.borrow_mut().ungrab(),
            Gizmo::Checkbox(rc) => rc.borrow_mut().ungrab(),
            Gizmo::List(rc) => {
                ListGizmo::ungrab(rc.clone());
                true
            }
            Gizmo::Grid(rc) => {
                rc.borrow_mut().ungrab();
                true
            }
            Gizmo::Slider(rc) => {
                rc.borrow_mut().ungrab();
                true
            }
            Gizmo::Frame(rc) | Gizmo::Row(rc) | Gizmo::Column(rc) => {
                rc.borrow_mut().ungrab();
                true
            }
            // Other containers / non-interactive gizmos — a grab that reached
            // them via the opens/closes fallback always "fires" on release.
            _ => true,
        }
    }

    pub fn find_grab(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        pt: skia_safe::Point,
    ) -> Option<usize> {
        if nodevec[myid].hidden.get() || nodevec[myid].passive {
            return None;
        }
        // First, let the gizmo itself try to find a grab target (which may
        // recurse into children).
        let by_gizmo = match self {
            Gizmo::Button(rc) => rc.borrow_mut().find_grab(myid),
            Gizmo::Checkbox(rc) => rc.borrow_mut().find_grab(myid),
            Gizmo::List(rc) => rc.borrow_mut().find_grab(nodevec, myid, pt),
            Gizmo::Grid(rc) => rc.borrow_mut().find_grab(nodevec, myid, pt),
            Gizmo::Slider(rc) => rc.borrow_mut().find_grab(nodevec, myid, pt),
            Gizmo::Switcher(rc) => rc.borrow_mut().find_grab(nodevec, myid, pt),
            Gizmo::Frame(rc) | Gizmo::Row(rc) | Gizmo::Column(rc) => {
                rc.borrow_mut().find_grab(nodevec, myid, pt)
            }
            Gizmo::Rect(rc) => rc.borrow_mut().find_grab(nodevec, myid, pt),
            _ => None,
        };
        if by_gizmo.is_some() {
            return by_gizmo;
        }

        // Fallback: if the gizmo had nothing to grab but this node is marked
        // tappable via `opens`, `closes`, or `url` on the WatNode itself,
        // claim the grab here. This lets non-interactive container gizmos
        // (Rect, Frame) act as modal triggers or url launchers.
        let node = &nodevec[myid];
        if node.opens.is_some() || node.closes || node.url.is_some() {
            return Some(myid);
        }
        None
    }

    pub fn grab_moved(&self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) {
        match self {
            Gizmo::Button(rc) => rc.borrow_mut().grab_moved(nodevec, myid, pt),
            Gizmo::Checkbox(rc) => rc.borrow_mut().grab_moved(nodevec, myid, pt),
            Gizmo::List(rc) => rc.borrow_mut().grab_moved(nodevec, myid, pt),
            Gizmo::Grid(rc) => rc.borrow_mut().grab_moved(nodevec, myid, pt),
            Gizmo::Slider(rc) => rc.borrow_mut().grab_moved(nodevec, myid, pt),
            Gizmo::Frame(rc) | Gizmo::Row(rc) | Gizmo::Column(rc) => {
                rc.borrow_mut().grab_moved(nodevec, myid, pt)
            }
            _ => {}
        }
    }

    /// Short string identifier matching the `_type` tag Lua emits for each
    /// builder (`button_gizmo`, `frame_gizmo`, etc.). Used by reconciliation
    /// to decide whether an old gizmo can be reused for a new node.
    pub fn type_str(&self) -> &'static str {
        match self {
            Gizmo::Button(_) => "button_gizmo",
            Gizmo::Checkbox(_) => "checkbox_gizmo",
            Gizmo::CustomDraw(_) => "custom_draw_gizmo",
            Gizmo::Dummy(_) => "_dummy",
            Gizmo::Frame(_) => "frame_gizmo",
            Gizmo::Row(_) => "row_gizmo",
            Gizmo::Column(_) => "column_gizmo",
            Gizmo::Graph(_) => "graph_gizmo",
            Gizmo::Grid(_) => "grid_gizmo",
            Gizmo::Icon(_) => "icon_gizmo",
            Gizmo::Image(_) => "image_gizmo",
            Gizmo::Label(_) => "label_gizmo",
            Gizmo::LinearGradient(_) => "linear_gradient_gizmo",
            Gizmo::List(_) => "list_gizmo",
            Gizmo::Rect(_) => "rect_gizmo",
            Gizmo::SimpleText(_) => "simple_text_gizmo",
            Gizmo::Slider(_) => "slider_gizmo",
            Gizmo::Switcher(_) => "switcher_gizmo",
            Gizmo::TabBar(_) => "tab_bar_gizmo",
        }
    }

    /// Refresh immutable prop fields on an existing gizmo instance from a
    /// fresh `props` map, preserving runtime state (button pressed, slider
    /// position, list FSM, image receivers, etc.).
    pub fn apply_props(
        &self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        match self {
            Gizmo::Button(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::Checkbox(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::CustomDraw(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::Dummy(_) => {}
            Gizmo::Frame(rc) | Gizmo::Row(rc) | Gizmo::Column(rc) => {
                rc.borrow_mut().apply_props(props, resources)
            }
            Gizmo::Graph(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::Grid(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::Icon(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::Image(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::Label(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::LinearGradient(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::List(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::Rect(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::SimpleText(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::Slider(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::Switcher(rc) => rc.borrow_mut().apply_props(props, resources),
            Gizmo::TabBar(rc) => rc.borrow_mut().apply_props(props, resources),
        }
    }

    pub fn make_gizmo(
        obj_type: &str,
        props_map: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Gizmo {
        // make the current gizmo
        let gizmo_node = if starts_with_underscore(obj_type) {
            Gizmo::Dummy(Rc::new(RefCell::new(DummyGizmo {})))
        } else {
            match obj_type {
                "custom_draw_gizmo" => Gizmo::CustomDraw(CustomDrawGizmo::from_parsed(&props_map, &resources)),
                "frame_gizmo" => Gizmo::Frame(FrameGizmo::from_parsed(&props_map, &resources)),
                "row_gizmo" => Gizmo::Row(FrameGizmo::from_parsed(&props_map, &resources)),
                "column_gizmo" => Gizmo::Column(FrameGizmo::from_parsed(&props_map, &resources)),
                "image_gizmo" => Gizmo::Image(ImageGizmo::from_parsed(&props_map, &resources)),
                "label_gizmo" => Gizmo::Label(LabelGizmo::from_parsed(&props_map, &resources)),
                "list_gizmo" => Gizmo::List(ListGizmo::from_parsed(&props_map, &resources)),
                "slider_gizmo" => Gizmo::Slider(SliderGizmo::from_parsed(&props_map, &resources)),
                "button_gizmo" => Gizmo::Button(ButtonGizmo::from_parsed(&props_map, &resources)),
                "checkbox_gizmo" => {
                    Gizmo::Checkbox(CheckboxGizmo::from_parsed(&props_map, &resources))
                }
                "switcher_gizmo" => Gizmo::Switcher(SwitcherGizmo::from_parsed(&props_map, &resources)),
                "linear_gradient_gizmo" => {
                    Gizmo::LinearGradient(LinearGradientGizmo::from_parsed(&props_map, &resources))
                }
                "graph_gizmo" => Gizmo::Graph(GraphGizmo::from_parsed(&props_map, &resources)),
                "grid_gizmo" => Gizmo::Grid(GridGizmo::from_parsed(&props_map, &resources)),
                "icon_gizmo" => Gizmo::Icon(IconGizmo::from_parsed(&props_map, &resources)),
                "rect_gizmo" => Gizmo::Rect(RectGizmo::from_parsed(&props_map, &resources)),
                "simple_text_gizmo" => Gizmo::SimpleText(SimpleTextGizmo::from_parsed(&props_map, &resources)),
                "tab_bar_gizmo" => Gizmo::TabBar(TabBarGizmo::from_parsed(&props_map, &resources)),
                _ => panic!("unknown gizmo type: {}", obj_type),
            }
        };

        gizmo_node
    }

    pub fn as_custom_draw(&self) -> std::result::Result<Rc<RefCell<CustomDrawGizmo>>, anyhow::Error> {
        if let Gizmo::CustomDraw(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::CustomDraw!"))
        }
    }

    pub fn as_list(&self) -> std::result::Result<Rc<RefCell<ListGizmo>>, anyhow::Error> {
        if let Gizmo::List(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::List!"))
        }
    }

    pub fn as_grid(&self) -> std::result::Result<Rc<RefCell<GridGizmo>>, anyhow::Error> {
        if let Gizmo::Grid(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::Grid!"))
        }
    }

    pub fn as_button(&self) -> std::result::Result<Rc<RefCell<ButtonGizmo>>, anyhow::Error> {
        if let Gizmo::Button(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::Button!"))
        }
    }

    pub fn as_checkbox(&self) -> std::result::Result<Rc<RefCell<CheckboxGizmo>>, anyhow::Error> {
        if let Gizmo::Checkbox(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::Checkbox!"))
        }
    }

    pub fn as_slider(&self) -> std::result::Result<Rc<RefCell<SliderGizmo>>, anyhow::Error> {
        if let Gizmo::Slider(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::Slider!"))
        }
    }

    pub fn as_label(&self) -> std::result::Result<Rc<RefCell<LabelGizmo>>, anyhow::Error> {
        if let Gizmo::Label(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::Label!"))
        }
    }

    pub fn as_icon(&self) -> std::result::Result<Rc<RefCell<IconGizmo>>, anyhow::Error> {
        if let Gizmo::Icon(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::Icon!"))
        }
    }

    pub fn as_image(&self) -> std::result::Result<Rc<RefCell<ImageGizmo>>, anyhow::Error> {
        if let Gizmo::Image(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::Image!"))
        }
    }

    pub fn as_frame(&self) -> std::result::Result<Rc<RefCell<FrameGizmo>>, anyhow::Error> {
        if let Gizmo::Frame(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::Frame!"))
        }
    }

    pub fn as_switcher(&self) -> std::result::Result<Rc<RefCell<SwitcherGizmo>>, anyhow::Error> {
        if let Gizmo::Switcher(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::Switcher!"))
        }
    }
}
