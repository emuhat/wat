use crate::base::Resources;
use crate::gizmo::Gizmo;
use crate::node::WatNode;
use crate::damage::Damage;
use crate::tracked::Tracked;
use anyhow::anyhow;
use std::rc::Rc;

/// A gizmo located in a bundle. The typed accessors below are the only way
/// out of it, and each returns a [`Tracked`] handle — see `tracked` for why
/// the raw `Rc<RefCell<..>>` is deliberately not reachable from here.
pub struct GizmoWithId<'a> {
    gizmo: &'a Gizmo,
    pub index: usize,
    damage: Rc<Damage>,
}

/// Generates the typed accessors: `as_label()`, `as_button()`, and so on.
macro_rules! typed_accessors {
    ($( $method:ident => $variant:ident ( $ty:ty ) ),* $(,)?) => {
        impl<'a> GizmoWithId<'a> {
            $(
                pub fn $method(&self) -> std::result::Result<Tracked<$ty>, anyhow::Error> {
                    match self.gizmo {
                        Gizmo::$variant(rc) => {
                            Ok(Tracked::new(rc.clone(), self.damage.clone()))
                        }
                        other => Err(anyhow!(
                            "gizmo at index {} is a {}, not a {}",
                            self.index,
                            other.type_str(),
                            stringify!($variant),
                        )),
                    }
                }
            )*
        }
    };
}

typed_accessors! {
    as_button => Button(crate::gizmos::button::ButtonGizmo),
    as_checkbox => Checkbox(crate::gizmos::checkbox::CheckboxGizmo),
    as_custom_draw => CustomDraw(crate::gizmos::custom_draw::CustomDrawGizmo),
    as_grid => Grid(crate::gizmos::grid::GridGizmo),
    as_icon => Icon(crate::gizmos::icon::IconGizmo),
    as_image => Image(crate::gizmos::image::ImageGizmo),
    as_label => Label(crate::gizmos::label::LabelGizmo),
    as_list => List(crate::gizmos::list::ListGizmo),
    as_slider => Slider(crate::gizmos::slider::SliderGizmo),
    as_switcher => Switcher(crate::gizmos::switcher::SwitcherGizmo),
}

impl<'a> GizmoWithId<'a> {
    /// Frames, rows and columns share `FrameGizmo`, so this one can't come
    /// from the macro.
    pub fn as_frame(
        &self,
    ) -> std::result::Result<Tracked<crate::gizmos::frame::FrameGizmo>, anyhow::Error> {
        match self.gizmo {
            Gizmo::Frame(rc) | Gizmo::Row(rc) | Gizmo::Column(rc) => {
                Ok(Tracked::new(rc.clone(), self.damage.clone()))
            }
            other => Err(anyhow!(
                "gizmo at index {} is a {}, not a frame",
                self.index,
                other.type_str(),
            )),
        }
    }
}

pub struct WatBundle {
    pub nodevec: Vec<WatNode>,
    pub resources: Resources,
    /// Set whenever something changes that the next frame should show.
    ///
    /// Hosts skip the whole tick/render/present cycle when neither this nor
    /// an in-flight animation says otherwise (see `WatContainer::needs_redraw`),
    /// so *anything* that mutates gizmo state has to say so. Gizmo state is
    /// public and written directly by host code, so there's no setter to hook
    /// this onto — it's the caller's job. The cost of forgetting is a frame
    /// that doesn't appear until something else asks for one; hosts are
    /// expected to keep a periodic forced redraw as a backstop.
    damage: Rc<Damage>,
}

impl WatBundle {
    pub fn new(nodevec: Vec<WatNode>, resources: Resources) -> Self {
        Self {
            nodevec,
            resources,
            // Nothing has been drawn yet, so the first frame is always owed.
            damage: Rc::new(Damage::default()),
        }
    }

    /// Declare that the next frame would look different from the last one.
    #[track_caller]
    pub fn request_redraw(&self) {
        self.damage.mark();
    }

    /// Whether a redraw has been requested since the last frame was drawn.
    pub fn damage_pending(&self) -> bool {
        self.damage.pending()
    }

    /// Where the pending damage was marked from. See `damage::Damage`.
    pub fn damage_origin(&self) -> Option<&'static std::panic::Location<'static>> {
        self.damage.origin()
    }

    /// Called by the container once a frame has actually been drawn.
    pub(crate) fn clear_damage(&self) {
        self.damage.clear();
    }

    pub fn root_node(&self) -> &WatNode {
        &self.nodevec[0]
    }

    pub fn node_at(&self, i: usize) -> &WatNode {
        &self.nodevec[i]
    }

    pub fn at_index(&self, index: usize) -> GizmoWithId<'_> {
        GizmoWithId {
            gizmo: &self.nodevec[index].gizmo_node,
            index,
            damage: self.damage.clone(),
        }
    }

    /// Find the first node in the bundle whose id matches `target_id`.
    /// Linear scan — cheap for the small trees we build.
    pub fn find_node_by_id(&self, target_id: &str) -> Option<usize> {
        self.nodevec
            .iter()
            .position(|n| n.id.as_deref() == Some(target_id))
    }

    pub fn set_hidden(&self, index: usize, hidden: bool) {
        if self.nodevec[index].hidden.get() != hidden {
            self.request_redraw();
        }
        self.nodevec[index].set_hidden(hidden);
    }

    pub fn child_for_id(
        &self,
        parent_index: usize,
        child_name: &str,
    ) -> std::result::Result<GizmoWithId<'_>, anyhow::Error> {
        let nodevec = &self.nodevec;
        if let Ok(index) = nodevec[parent_index].find_child_by_id(nodevec, child_name) {
            return Ok(GizmoWithId {
                gizmo: &nodevec[index].gizmo_node,
                index,
                damage: self.damage.clone(),
            });
        }
        Err(anyhow!("could not find child ref for {}", child_name))
    }
}
