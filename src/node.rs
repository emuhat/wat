use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::gizmo::Gizmo;
use crate::parse_helpers;
use anyhow::anyhow;
use skia_safe::Contains;
use skia_safe::Paint;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy)]
pub enum Direction {
    Row,
    Column,
}

/// Flex layout properties for nodes participating in flex layout.
#[derive(Debug, Clone)]
pub struct FlexProps {
    pub flex: f32,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub min_width: Option<f32>,
    pub min_height: Option<f32>,
}

/// Properties for nodes that act as flex containers (row/column).
#[derive(Debug, Clone)]
pub struct FlexContainerProps {
    pub direction: Direction,
    /// Horizontal padding (left and right). Defaults to `padding` prop.
    pub padding_x: f32,
    /// Vertical padding (top and bottom). Defaults to `padding` prop.
    pub padding_y: f32,
    pub gap: f32,
}

pub struct WatNode {
    pub gizmo_node: Gizmo,
    pub parent_index: Option<usize>,
    pub rect: skia_safe::Rect,
    pub has_explicit_rect: bool,
    pub background_color: Option<WatColor>,
    pub id: Option<String>,
    pub child_indices: Vec<usize>,
    /// If this node is a flex container (row/column), its layout properties.
    pub flex_container: Option<FlexContainerProps>,
    /// Flex properties for this node as a child of a flex container.
    pub flex_props: Option<FlexProps>,
    /// Modal id to push onto the modal stack when this node is tapped.
    pub opens: Option<String>,
    /// JSON payload carried with the modal push. Owned by Rust; mirrored
    /// into Lua as `data._modals[*].payload` on subsequent frames.
    pub payload: Option<serde_json::Value>,
    /// External URL (e.g. `geo:lat,lon`, `https://…`) to surface to the host
    /// when this node is tapped. The host is responsible for dispatching it.
    pub url: Option<String>,
    /// If true, tapping this node pops the top of the modal stack.
    pub closes: bool,
    /// If true, this node is absolutely positioned: its parent's flex layout
    /// ignores it entirely (no contribution to fixed_sum, no cursor advance).
    /// Its own rect is preserved as-is; its descendants are still laid out.
    /// Used by the host engine to hoist modal overlays out of the flex flow.
    pub absolute: bool,
    /// If true, this node and its subtree are skipped by flex layout, render,
    /// hit-testing, and update ticks. Set from Lua via `hidden = true`.
    pub hidden: bool,
}

impl WatNode {
    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        gizmo_node: Gizmo,
        parent_index: Option<usize>,
        resources: &Resources,
    ) -> Self {
        let explicit_rect = parse_helpers::get_rect_prop(props);
        let flex = parse_helpers::get_f32_prop(props, "flex");
        let width = parse_helpers::get_f32_prop(props, "width");
        let height = parse_helpers::get_f32_prop(props, "height");
        let min_width = parse_helpers::get_f32_prop(props, "min_width");
        let min_height = parse_helpers::get_f32_prop(props, "min_height");

        let has_flex_props = flex.is_some() || width.is_some() || height.is_some()
            || min_width.is_some() || min_height.is_some();
        let flex_props = if has_flex_props {
            Some(FlexProps {
                flex: flex.unwrap_or(1.0),
                width,
                height,
                min_width,
                min_height,
            })
        } else {
            None
        };

        Self {
            gizmo_node,
            parent_index,
            id: parse_helpers::get_string_prop(props, "id"),
            rect: explicit_rect.unwrap_or(skia_safe::Rect::new_empty()),
            has_explicit_rect: explicit_rect.is_some(),
            background_color: parse_helpers::get_color_prop(props, "background_color", resources),
            child_indices: vec![],
            flex_container: None,
            flex_props,
            opens: parse_helpers::get_string_prop(props, "opens"),
            payload: None,
            url: parse_helpers::get_string_prop(props, "url"),
            closes: parse_helpers::get_bool_prop(props, "closes").unwrap_or(false),
            absolute: parse_helpers::get_bool_prop(props, "absolute").unwrap_or(false),
            hidden: parse_helpers::get_bool_prop(props, "hidden").unwrap_or(false),
        }
    }

    pub fn from_parsed_flex_container(
        props: &HashMap<String, PropType>,
        gizmo_node: Gizmo,
        parent_index: Option<usize>,
        resources: &Resources,
        direction: Direction,
    ) -> Self {
        let mut node = Self::from_parsed(props, gizmo_node, parent_index, resources);
        let padding = parse_helpers::get_f32_prop(props, "padding").unwrap_or(0.0);
        node.flex_container = Some(FlexContainerProps {
            direction,
            padding_x: parse_helpers::get_f32_prop(props, "padding_x").unwrap_or(padding),
            padding_y: parse_helpers::get_f32_prop(props, "padding_y").unwrap_or(padding),
            gap: parse_helpers::get_f32_prop(props, "gap").unwrap_or(0.0),
        });
        node
    }

    pub fn check_and_transform_point(&self, pt: skia_safe::Point) -> Option<skia_safe::Point> {
        let rect = &self.rect;
        if rect.contains(pt) {
            Some(skia_safe::Point::new(pt.x - rect.left(), pt.y - rect.top()))
        } else {
            None
        }
    }

    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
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
