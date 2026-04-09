use crate::base::Resources;
use anyhow::anyhow;
use std::cell::RefCell;
use std::rc::Rc;

use crate::base::PropType;
use crate::gizmos::button::ButtonGizmo;
use crate::gizmos::dummy::DummyGizmo;
use crate::gizmos::frame::FrameGizmo;
use crate::gizmos::image::ImageGizmo;
use crate::gizmos::label::LabelGizmo;
use crate::gizmos::linear_gradient::LinearGradientGizmo;
use crate::gizmos::list::ListGizmo;
use crate::gizmos::slider::SliderGizmo;
use crate::gizmos::switcher::SwitcherGizmo;
use crate::node::WatNode;
use std::collections::HashMap;

fn starts_with_underscore(s: &str) -> bool {
    s.chars().next() == Some('_')
}

pub enum Gizmo {
    Button(Rc<RefCell<ButtonGizmo>>),
    Dummy(Rc<RefCell<DummyGizmo>>),
    Frame(Rc<RefCell<FrameGizmo>>),
    Image(Rc<RefCell<ImageGizmo>>),
    Label(Rc<RefCell<LabelGizmo>>),
    LinearGradient(Rc<RefCell<LinearGradientGizmo>>),
    List(Rc<RefCell<ListGizmo>>),
    Slider(Rc<RefCell<SliderGizmo>>),
    Switcher(Rc<RefCell<SwitcherGizmo>>),
}

impl Gizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        match self {
            Gizmo::Button(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Dummy(rc) => {} // noop
            Gizmo::Frame(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Image(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Label(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::LinearGradient(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::List(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Slider(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
            Gizmo::Switcher(rc) => rc.borrow().render(nodevec, myid, canvas, resources),
        }
    }

    pub fn update(&self, nodevec: &Vec<WatNode>, myid: usize) {
        match self {
            Gizmo::Button(rc) => rc.borrow_mut().update(),
            Gizmo::List(rc) => rc.borrow_mut().update(nodevec, myid),
            Gizmo::Switcher(rc) => rc.borrow_mut().update(nodevec, myid),
            Gizmo::Frame(rc) => rc.borrow_mut().update(nodevec, myid),
            Gizmo::Image(rc) => rc.borrow_mut().update(nodevec, myid),
            Gizmo::Label(_) => {}
            Gizmo::Dummy(_) => {}
            Gizmo::LinearGradient(_) => {}
            Gizmo::Slider(_) => {}
        }
    }

    pub fn ungrab(&self) {
        match self {
            Gizmo::Button(rc) => rc.borrow_mut().ungrab(),
            Gizmo::List(rc) => ListGizmo::ungrab(rc.clone()),
            Gizmo::Slider(rc) => rc.borrow_mut().ungrab(),
            Gizmo::Switcher(_) => {}
            Gizmo::Frame(_) => {}
            Gizmo::Image(_) => {}
            Gizmo::Label(_) => {}
            Gizmo::Dummy(_) => {}
            Gizmo::LinearGradient(_) => {}
        }
    }

    pub fn find_grab(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        pt: skia_safe::Point,
    ) -> Option<usize> {
        match self {
            Gizmo::Button(rc) => rc.borrow_mut().find_grab(myid),
            Gizmo::List(rc) => rc.borrow_mut().find_grab(nodevec, myid, pt),
            Gizmo::Slider(rc) => rc.borrow_mut().find_grab(nodevec, myid, pt),
            Gizmo::Switcher(rc) => rc.borrow_mut().find_grab(nodevec, myid, pt),
            Gizmo::Frame(rc) => rc.borrow_mut().find_grab(nodevec, myid, pt),
            Gizmo::Image(_) => None,
            Gizmo::Label(_) => None,
            Gizmo::Dummy(_) => None,
            Gizmo::LinearGradient(_) => None,
        }
    }

    pub fn grab_moved(&self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) {
        match self {
            Gizmo::Button(rc) => rc.borrow_mut().grab_moved(nodevec, myid, pt),
            Gizmo::List(rc) => rc.borrow_mut().grab_moved(nodevec, myid, pt),
            Gizmo::Slider(rc) => rc.borrow_mut().grab_moved(nodevec, myid, pt),
            Gizmo::Switcher(_) => {}
            Gizmo::Frame(_) => {}
            Gizmo::Image(_) => {}
            Gizmo::Label(_) => {}
            Gizmo::Dummy(_) => {}
            Gizmo::LinearGradient(_) => {}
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
                "frame_gizmo" => Gizmo::Frame(FrameGizmo::from_parsed(&props_map)),
                "image_gizmo" => Gizmo::Image(ImageGizmo::from_parsed(&props_map, &resources)),
                "label_gizmo" => Gizmo::Label(LabelGizmo::from_parsed(&props_map, &resources)),
                "list_gizmo" => Gizmo::List(ListGizmo::from_parsed(&props_map, &resources)),
                "slider_gizmo" => Gizmo::Slider(SliderGizmo::from_parsed(&props_map, &resources)),
                "button_gizmo" => Gizmo::Button(ButtonGizmo::from_parsed(&props_map, &resources)),
                "switcher_gizmo" => Gizmo::Switcher(SwitcherGizmo::from_parsed(&props_map)),
                "linear_gradient_gizmo" => {
                    Gizmo::LinearGradient(LinearGradientGizmo::from_parsed(&props_map, &resources))
                }
                _ => panic!("unknown gizmo type: {}", obj_type),
            }
        };

        gizmo_node
    }

    pub fn as_list(&self) -> std::result::Result<Rc<RefCell<ListGizmo>>, anyhow::Error> {
        if let Gizmo::List(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::List!"))
        }
    }

    pub fn as_button(&self) -> std::result::Result<Rc<RefCell<ButtonGizmo>>, anyhow::Error> {
        if let Gizmo::Button(rc) = self {
            Ok(rc.clone())
        } else {
            Err(anyhow!("Not a Gizmo::Button!"))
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
