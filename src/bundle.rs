use crate::base::Resources;
use crate::gizmo::Gizmo;
use crate::node::WatNode;
use anyhow::anyhow;

pub struct GizmoWithId<'a> {
    pub gizmo: &'a Gizmo,
    pub index: usize,
}

pub struct WatBundle {
    pub nodevec: Vec<WatNode>,
    pub resources: Resources,
}

impl WatBundle {
    pub fn new(nodevec: Vec<WatNode>, resources: Resources) -> Self {
        Self { nodevec, resources }
    }

    pub fn root_node(&self) -> &WatNode {
        &self.nodevec[0]
    }

    pub fn node_at(&self, i: usize) -> &WatNode {
        &self.nodevec[i]
    }

    pub fn at_index(&self, index: usize) -> GizmoWithId {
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

    pub fn set_hidden(&mut self, index: usize, hidden: bool) {
        self.nodevec[index].set_hidden(hidden);
        crate::layout::compute_layout(&mut self.nodevec);
    }

    pub fn child_for_id(
        &self,
        parent_index: usize,
        child_name: &str,
    ) -> std::result::Result<GizmoWithId, anyhow::Error> {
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
