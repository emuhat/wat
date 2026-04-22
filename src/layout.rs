use crate::gizmo::Gizmo;
use crate::node::{Direction, WatNode};

/// Run layout on the node tree. Single recursive top-down pass:
/// for each node, compute its children's rects (via flex or propagation), then recurse.
pub fn compute_layout(nodevec: &mut Vec<WatNode>) {
    if nodevec.is_empty() {
        return;
    }
    layout_node(nodevec, 0);

    // Post-layout: let icon-bearing buttons load their SVGs sized to the
    // final laid-out rect. Buttons with a Lua `rect = {...}` prop already
    // loaded during apply_props; this catches the flex case where the rect
    // is only known after layout.
    for node in nodevec.iter() {
        if let Gizmo::Button(rc) = &node.gizmo_node {
            rc.borrow_mut().ensure_icon_loaded(node.rect);
        }
    }
}

fn layout_node(nodevec: &mut Vec<WatNode>, idx: usize) {
    let child_indices: Vec<usize> = nodevec[idx].child_indices.clone();

    if nodevec[idx].flex_container.is_some() {
        // This node is a flex container — compute child rects via flex algorithm
        layout_flex_children(nodevec, idx);
    } else {
        // Not a flex container — children without explicit rects fill parent bounds
        let parent_rect = nodevec[idx].rect;
        for &ci in &child_indices {
            if !nodevec[ci].has_explicit_rect {
                nodevec[ci].rect = skia_safe::Rect::from_xywh(
                    0.0, 0.0, parent_rect.width(), parent_rect.height(),
                );
            }
        }
    }

    // Recurse into children (their rects are now set)
    for &ci in &child_indices {
        layout_node(nodevec, ci);
    }
}

fn layout_flex_children(nodevec: &mut Vec<WatNode>, container_idx: usize) {
    let container = &nodevec[container_idx];
    let flex_props = match &container.flex_container {
        Some(p) => p.clone(),
        None => return,
    };

    let container_rect = container.rect;
    // Absolute and hidden children are skipped entirely by flex: no size
    // contribution, no cursor advance, no rect assignment. Their rects are
    // left as-is.
    let child_indices: Vec<usize> = container
        .child_indices
        .iter()
        .copied()
        .filter(|&ci| !nodevec[ci].absolute && !nodevec[ci].hidden)
        .collect();

    if child_indices.is_empty() {
        return;
    }

    let direction = flex_props.direction;
    let padding_x = flex_props.padding_x;
    let padding_y = flex_props.padding_y;
    let gap = flex_props.gap;

    let inner_w = (container_rect.width() - padding_x * 2.0).max(0.0);
    let inner_h = (container_rect.height() - padding_y * 2.0).max(0.0);

    let main_total = match direction {
        Direction::Row => inner_w,
        Direction::Column => inner_h,
    };

    let gap_space = if child_indices.len() > 1 {
        (child_indices.len() - 1) as f32 * gap
    } else {
        0.0
    };

    let child_info: Vec<ChildInfo> = child_indices
        .iter()
        .map(|&idx| {
            let child = &nodevec[idx];
            if child.has_explicit_rect {
                let fixed = match direction {
                    Direction::Row => child.rect.width(),
                    Direction::Column => child.rect.height(),
                };
                ChildInfo {
                    fixed_main: Some(fixed),
                    cross: None,
                    flex: 0.0,
                    min_main: 0.0,
                }
            } else {
                let (fixed_main, cross, flex, min_main) = match &child.flex_props {
                    Some(fp) => {
                        let fixed = match direction {
                            Direction::Row => fp.width,
                            Direction::Column => fp.height,
                        };
                        let cross = match direction {
                            Direction::Row => fp.height,
                            Direction::Column => fp.width,
                        };
                        let min = match direction {
                            Direction::Row => fp.min_width.unwrap_or(0.0),
                            Direction::Column => fp.min_height.unwrap_or(0.0),
                        };
                        (fixed, cross, fp.flex, min)
                    }
                    None => (None, None, 1.0, 0.0),
                };
                ChildInfo {
                    fixed_main,
                    cross,
                    flex: if fixed_main.is_some() { 0.0 } else { flex },
                    min_main,
                }
            }
        })
        .collect();

    let fixed_sum: f32 = child_info.iter().filter_map(|c| c.fixed_main).sum();
    let leftover = (main_total - gap_space - fixed_sum).max(0.0);
    let flex_sum: f32 = child_info
        .iter()
        .filter(|c| c.fixed_main.is_none())
        .map(|c| c.flex)
        .sum();

    let mut sizes: Vec<f32> = child_info
        .iter()
        .map(|c| {
            c.fixed_main.unwrap_or_else(|| {
                if flex_sum > 0.0 {
                    leftover * (c.flex / flex_sum)
                } else {
                    0.0
                }
            })
        })
        .collect();

    // Min-size redistribution
    let mut clamped = vec![false; sizes.len()];
    for _pass in 0..child_info.len() {
        let mut stolen = 0.0f32;
        for (i, info) in child_info.iter().enumerate() {
            if !clamped[i] && info.fixed_main.is_none() && sizes[i] < info.min_main {
                stolen += info.min_main - sizes[i];
                sizes[i] = info.min_main;
                clamped[i] = true;
            }
        }
        if stolen <= 0.0 {
            break;
        }
        let unclamped_total: f32 = sizes
            .iter()
            .enumerate()
            .filter(|(i, _)| !clamped[*i] && child_info[*i].fixed_main.is_none())
            .map(|(_, s)| *s)
            .sum();
        if unclamped_total > 0.0 {
            for (i, size) in sizes.iter_mut().enumerate() {
                if !clamped[i] && child_info[i].fixed_main.is_none() {
                    let ratio = *size / unclamped_total;
                    *size = (*size - stolen * ratio).max(child_info[i].min_main);
                }
            }
        }
    }

    // Assign rects
    let mut cursor = 0.0f32;
    for (i, &child_idx) in child_indices.iter().enumerate() {
        if nodevec[child_idx].has_explicit_rect {
            cursor += sizes[i] + gap;
            continue;
        }

        let child_main = sizes[i];
        // Cross-axis size: default to filling the available cross inner
        // dimension. If the child specified an explicit cross size (height
        // in a row, width in a column), respect it and center the child
        // on the cross axis within the available space.
        let rect = match direction {
            Direction::Row => {
                let cross = child_info[i].cross.unwrap_or(inner_h);
                let y_off = padding_y + ((inner_h - cross) * 0.5).max(0.0);
                skia_safe::Rect::from_xywh(padding_x + cursor, y_off, child_main, cross)
            }
            Direction::Column => {
                let cross = child_info[i].cross.unwrap_or(inner_w);
                let x_off = padding_x + ((inner_w - cross) * 0.5).max(0.0);
                skia_safe::Rect::from_xywh(x_off, padding_y + cursor, cross, child_main)
            }
        };

        nodevec[child_idx].rect = rect;
        cursor += child_main + gap;
    }
}

struct ChildInfo {
    fixed_main: Option<f32>,
    cross: Option<f32>,
    flex: f32,
    min_main: f32,
}
