use crate::base::Resources;
use crate::gizmo::Gizmo;
use crate::node::WatNode;
use anyhow::anyhow;
use std::cell::Cell;

pub struct GizmoWithId<'a> {
    pub gizmo: &'a Gizmo,
    pub index: usize,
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
    damage: Cell<bool>,
}

impl WatBundle {
    pub fn new(nodevec: Vec<WatNode>, resources: Resources) -> Self {
        Self {
            nodevec,
            resources,
            // Nothing has been drawn yet, so the first frame is always owed.
            damage: Cell::new(true),
        }
    }

    /// Declare that the next frame would look different from the last one.
    pub fn request_redraw(&self) {
        self.damage.set(true);
    }

    /// Whether a redraw has been requested since the last frame was drawn.
    pub fn damage_pending(&self) -> bool {
        self.damage.get()
    }

    /// Called by the container once a frame has actually been drawn.
    pub(crate) fn clear_damage(&self) {
        self.damage.set(false);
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
            index: index,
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
                index: index,
            });
        }
        Err(anyhow!("could not find child ref for {}", child_name))
    }
}
