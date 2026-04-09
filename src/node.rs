use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::gizmo::Gizmo;
use crate::parse_helpers;
use anyhow::anyhow;
use skia_safe::Contains;
use skia_safe::Paint;
use std::collections::HashMap;

pub struct WatNode {
    pub gizmo_node: Gizmo,
    pub parent_index: Option<usize>,
    pub rect: skia_safe::Rect,
    pub background_color: Option<WatColor>,
    pub id: Option<String>,
    pub child_indices: Vec<usize>,
}

impl WatNode {
    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        gizmo_node: Gizmo,
        parent_index: Option<usize>,
        resources: &Resources,
    ) -> Self {
        Self {
            gizmo_node: gizmo_node,
            parent_index: parent_index,
            id: parse_helpers::get_string_prop(props, "id"),
            rect: parse_helpers::get_rect_prop(props).unwrap_or(skia_safe::Rect::new_empty()),
            background_color: parse_helpers::get_color_prop(props, "background_color", &resources),
            child_indices: vec![], // don't know these yet
        }
    }

    pub fn check_and_transform_point(&self, pt: skia_safe::Point) -> Option<skia_safe::Point> {
        let rect = &self.rect;
        if rect.contains(pt) {
            Some(skia_safe::Point::new(pt.x - rect.left(), pt.y - rect.top()))
        } else {
            None
        }
    }

    pub fn debug_name(&self) -> String {
        self.id.clone().unwrap_or("<dunno>".to_string())
    }

    pub fn render_bg(&self, canvas: &skia_safe::canvas::Canvas, resources: &Resources) {
        if let Some(bgcolor) = &self.background_color {
            let mut debug_paint = Paint::default();
            debug_paint.set_color(bgcolor.resolve(&resources));
            canvas.draw_rect(self.rect, &debug_paint);
        }
    }

    pub fn find_child_by_id(
        &self,
        nodevec: &Vec<WatNode>,
        target_id: &str,
    ) -> std::result::Result<usize, anyhow::Error> {
        // println!("find_child_by_id in {}", self.debug_name());
        for cindex in &self.child_indices {
            let cnode = &nodevec[*cindex];

            if let Some(id) = &cnode.id {
                // println!("comparing {} to {}", target_id, id);
                if target_id == id {
                    // println!(">>>>>> found {}", target_id);
                    return Ok(*cindex);
                }
            }
        }
        Err(anyhow!("Did not find child at id {}", target_id))
    }
}
