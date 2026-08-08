use crate::base::{
    ColorsConfigItem, ConfigItem, FontConfigItem, PackConfigItem, PalettesConfigItem, PropType,
    Resources,
};
use crate::bundle::WatBundle;
use crate::gizmo::Gizmo;
use crate::node::{Direction, WatNode};
use mlua::prelude::*;
use std::collections::HashMap;

/// Convert a Lua value to a PropType for the existing gizmo `from_parsed()` system.
fn lua_value_to_prop(value: &LuaValue) -> Option<PropType> {
    match value {
        LuaValue::Number(n) => Some(PropType::Value(n.to_string())),
        LuaValue::Integer(n) => Some(PropType::Value(n.to_string())),
        LuaValue::Boolean(b) => Some(PropType::Value(if *b { "true" } else { "false" }.to_string())),
        LuaValue::String(s) => {
            let s = s.to_str().ok()?;
            if s.starts_with('#') && (s.len() == 7 || s.len() == 9) {
                // Parse hex color
                let hex = &s[1..];
                // Pad to 8 digits (add ff alpha if only 6)
                let hex8 = if hex.len() == 6 {
                    format!("{hex}ff")
                } else {
                    hex.to_string()
                };
                if let Ok(value) = u32::from_str_radix(&hex8, 16) {
                    let r = ((value >> 24) & 0xFF) as u8;
                    let g = ((value >> 16) & 0xFF) as u8;
                    let b = ((value >> 8) & 0xFF) as u8;
                    let a = (value & 0xFF) as u8;
                    Some(PropType::Color(skia_safe::Color::from_argb(a, r, g, b)))
                } else {
                    Some(PropType::Value(s.to_string()))
                }
            } else {
                Some(PropType::Value(s.to_string()))
            }
        }
        LuaValue::Table(tbl) => {
            // Check if it's a plain array of numbers/strings (ValueList)
            let len = tbl.raw_len();
            if len > 0 {
                let mut values = Vec::new();
                for i in 1..=len {
                    if let Ok(val) = tbl.raw_get::<LuaValue>(i) {
                        match &val {
                            LuaValue::Number(n) => values.push(n.to_string()),
                            LuaValue::Integer(n) => values.push(n.to_string()),
                            LuaValue::String(s) => {
                                if let Ok(s) = s.to_str() {
                                    values.push(s.to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some(PropType::ValueList(values))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Extract named properties from a Lua table into a HashMap<String, PropType>.
/// Skips positional (integer) keys and keys starting with '_'.
/// Also skips special keys like "fonts", "colors", "packs" used by the root.
fn extract_props(tbl: &LuaTable) -> HashMap<String, PropType> {
    let mut props = HashMap::new();
    if let Ok(pairs) = tbl.clone().pairs::<LuaValue, LuaValue>().collect::<Result<Vec<_>, _>>() {
        for (key, value) in pairs {
            // Skip integer keys (children) and internal keys
            let key_str = match &key {
                LuaValue::String(s) => {
                    if let Ok(s) = s.to_str() {
                        s.to_string()
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };

            // Skip internal/special keys
            if key_str == "_type" || key_str.starts_with('_') {
                continue;
            }

            // `payload` is extracted separately as JSON in build_node; skip here.
            if key_str == "payload" {
                continue;
            }

            // Skip child tables that are gizmo nodes (have a _type string key)
            if let LuaValue::Table(ref child_tbl) = value {
                if child_tbl.get::<String>("_type").is_ok() {
                    continue;
                }
            }

            if let Some(prop) = lua_value_to_prop(&value) {
                props.insert(key_str, prop);
            }
        }
    }
    props
}

/// Convert a Lua value to a serde_json::Value. Used for the `payload` key on
/// tappable nodes, which is forwarded through Rust (modal stack) and re-injected
/// into Lua on later frames as JSON. Functions, userdata, etc. become Null.
fn lua_value_to_json(value: &LuaValue) -> serde_json::Value {
    match value {
        LuaValue::Nil => serde_json::Value::Null,
        LuaValue::Boolean(b) => serde_json::Value::Bool(*b),
        LuaValue::Integer(n) => serde_json::Value::Number((*n).into()),
        LuaValue::Number(n) => serde_json::Number::from_f64(*n)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        LuaValue::String(s) => s
            .to_str()
            .map(|s| serde_json::Value::String(s.to_string()))
            .unwrap_or(serde_json::Value::Null),
        LuaValue::Table(tbl) => {
            // Array if it has a positive raw_len and no non-integer keys; otherwise object.
            let len = tbl.raw_len();
            let mut has_non_int_keys = false;
            if let Ok(pairs) = tbl.clone().pairs::<LuaValue, LuaValue>().collect::<Result<Vec<_>, _>>() {
                for (k, _) in &pairs {
                    if !matches!(k, LuaValue::Integer(_)) {
                        has_non_int_keys = true;
                        break;
                    }
                }
                if !has_non_int_keys && len > 0 {
                    let mut arr = Vec::with_capacity(len);
                    for i in 1..=len {
                        if let Ok(v) = tbl.raw_get::<LuaValue>(i) {
                            arr.push(lua_value_to_json(&v));
                        }
                    }
                    serde_json::Value::Array(arr)
                } else {
                    let mut map = serde_json::Map::new();
                    for (k, v) in pairs {
                        let key = match k {
                            LuaValue::String(s) => s.to_str().ok().map(|s| s.to_string()),
                            LuaValue::Integer(n) => Some(n.to_string()),
                            _ => None,
                        };
                        if let Some(key) = key {
                            map.insert(key, lua_value_to_json(&v));
                        }
                    }
                    serde_json::Value::Object(map)
                }
            } else {
                serde_json::Value::Null
            }
        }
        _ => serde_json::Value::Null,
    }
}

/// Collect child gizmo nodes from the array portion of a Lua table.
///
/// Contract:
/// - Integer-indexed entries whose value is a table with `_type` set are
///   gizmos and get appended as children.
/// - Integer-indexed entries whose value is a table *without* `_type` are
///   treated as a nested list: their own `_type`-bearing entries are
///   spliced in. Depth-1 only; deeper nesting is ignored.
/// - Anything else (non-table values, tables without either shape) is
///   silently dropped.
///
/// The splice rule lets end-user Lua build a list of gizmos with a `for`
/// loop and drop the whole list into a parent's children position, without
/// needing `table.unpack` (which Lua only honors as the last entry in a
/// table literal). Templates are plain Lua functions that return `_type`-
/// tagged tables — no new DSL concept.
fn collect_children(tbl: &LuaTable) -> Vec<LuaValue> {
    let mut children = Vec::new();
    let len = tbl.raw_len();
    for i in 1..=len {
        let Ok(val) = tbl.raw_get::<LuaValue>(i) else { continue };
        let LuaValue::Table(ref child_tbl) = val else { continue };
        if has_type_tag(child_tbl) {
            children.push(val);
            continue;
        }
        // Nested list: splice its _type'd entries in (depth-1).
        let inner_len = child_tbl.raw_len();
        for j in 1..=inner_len {
            let Ok(inner_val) = child_tbl.raw_get::<LuaValue>(j) else { continue };
            let LuaValue::Table(ref inner_tbl) = inner_val else { continue };
            if has_type_tag(inner_tbl) {
                children.push(inner_val);
            }
        }
    }
    children
}

/// `true` iff the table has a non-nil `_type` string. Missing keys come back
/// as `Ok(Nil)` from mlua's `get`, so an `.ok().is_some()` check is useless
/// — we need to look at the value.
fn has_type_tag(tbl: &LuaTable) -> bool {
    matches!(tbl.get::<LuaValue>("_type"), Ok(LuaValue::String(_)))
}

/// Build a `scoped path → [old node indices]` map from an existing nodevec.
/// Ids are scoped by their nearest id'd ancestor: `root/toolbar/save`, not
/// global. A `Vec<usize>` allows duplicate sibling ids within a scope (they
/// get consumed one at a time during reconciliation via `pop`).
fn build_path_index(nodevec: &[WatNode]) -> HashMap<String, Vec<usize>> {
    let mut index: HashMap<String, Vec<usize>> = HashMap::new();
    if !nodevec.is_empty() {
        let mut path_stack: Vec<String> = Vec::new();
        index_recurse(nodevec, 0, &mut path_stack, &mut index);
    }
    index
}

fn index_recurse(
    nodevec: &[WatNode],
    idx: usize,
    path_stack: &mut Vec<String>,
    index: &mut HashMap<String, Vec<usize>>,
) {
    let node = &nodevec[idx];
    let pushed = if let Some(id) = &node.id {
        let scoped = if path_stack.is_empty() {
            id.clone()
        } else {
            format!("{}/{}", path_stack.join("/"), id)
        };
        index.entry(scoped).or_default().push(idx);
        path_stack.push(id.clone());
        true
    } else {
        false
    };
    // Clone indices since the recursion borrows nodevec again.
    let kids: Vec<usize> = node.child_indices.clone();
    for child in kids {
        index_recurse(nodevec, child, path_stack, index);
    }
    if pushed {
        path_stack.pop();
    }
}

/// Reconcile a Lua tree against an old node pool. For each node with an id,
/// looks up the scoped path in `old_path_index`; on hit with matching gizmo
/// type, `mem::replace`s the old Gizmo out of the old pool and calls
/// `apply_props` — preserving any runtime state the Gizmo holds (button
/// `pressed`, list FSM, image receivers, slider position, etc.). On miss or
/// type mismatch, constructs fresh via `Gizmo::make_gizmo`.
fn reconcile_node(
    value: &LuaValue,
    parent_index: Option<usize>,
    id_path_stack: &mut Vec<String>,
    new_nodevec: &mut Vec<WatNode>,
    old_nodevec: &[WatNode],
    old_path_index: &mut HashMap<String, Vec<usize>>,
    resources: &Resources,
) -> Option<usize> {
    let tbl = match value {
        LuaValue::Table(t) => t,
        _ => return None,
    };

    let typ: String = tbl.get("_type").ok()?;

    // Extract properties and handle usepacks (same as build_node).
    let mut props_map = HashMap::new();
    if let Ok(LuaValue::String(pack_id)) = tbl.get::<LuaValue>("usepack") {
        if let Ok(pack_id_str) = pack_id.to_str() {
            let pack_id_string = pack_id_str.to_string();
            if let Some(pack_props) = resources.pack_map.get(&pack_id_string) {
                props_map.extend(pack_props.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        }
    }
    let explicit_props = extract_props(tbl);
    props_map.extend(explicit_props);

    // Scoped id path for reuse lookup.
    let local_id: Option<String> = crate::parse_helpers::get_string_prop(&props_map, "id");
    let scoped_path: Option<String> = local_id.as_ref().map(|id| {
        if id_path_stack.is_empty() {
            id.clone()
        } else {
            format!("{}/{}", id_path_stack.join("/"), id)
        }
    });

    // Try to reuse an old gizmo by scoped path (type must match). Clone the
    // Gizmo handle (an `Rc` bump — the new node shares the one live cell)
    // rather than stealing it: non-destructive, so a caller that decides the
    // reload was structural can drop the new tree and keep running on the
    // untouched old one. `pop` consumes the match, so duplicate sibling ids
    // are still handed out one at a time.
    let mut matched_old_idx: Option<usize> = None;
    if let Some(path) = &scoped_path {
        if let Some(old_indices) = old_path_index.get_mut(path) {
            while let Some(old_idx) = old_indices.pop() {
                if old_nodevec[old_idx].gizmo_node.type_str() == typ {
                    matched_old_idx = Some(old_idx);
                    break;
                }
            }
        }
    }

    // Decide how much of a reused node to refresh. The WatNode itself (rect,
    // background, flex, `hidden`) is always rebuilt from the new Lua below, so
    // a reposition/resize lands. `apply_props` — which resets the gizmo's own
    // styling *and content* (a label's text, a button's icon) to Lua values —
    // is the destructive part, so we only run it when a *gizmo* prop actually
    // changed. A pure geometry edit (moving a label) leaves the gizmo, and thus
    // its runtime-set text, completely untouched.
    let gizmo_props_changed = matched_old_idx
        .map(|i| gizmo_props_differ(&old_nodevec[i].lua_props, &props_map))
        .unwrap_or(true);

    let gizmo_node = match matched_old_idx {
        Some(old_idx) => {
            let reused = old_nodevec[old_idx].gizmo_node.clone();
            if gizmo_props_changed {
                reused.apply_props(&props_map, resources);
            }
            reused
        }
        None => Gizmo::make_gizmo(&typ, &props_map, resources),
    };

    // Build the WatNode (same as build_node).
    let new_index = new_nodevec.len();
    let mut new_node = match typ.as_str() {
        "row_gizmo" => WatNode::from_parsed_flex_container(
            &props_map,
            gizmo_node,
            parent_index,
            resources,
            Direction::Row,
        ),
        "column_gizmo" => WatNode::from_parsed_flex_container(
            &props_map,
            gizmo_node,
            parent_index,
            resources,
            Direction::Column,
        ),
        _ => WatNode::from_parsed(&props_map, gizmo_node, parent_index, resources),
    };

    // `hidden` is host-driven runtime state (show/hide), not a value the layout
    // re-asserts each frame — so carry the live value over UNLESS the Lua
    // `hidden` was itself edited. Keyed off the `hidden` prop alone so it's
    // independent of geometry/styling edits: moving a shown-at-runtime node
    // doesn't re-hide it.
    if let Some(old_idx) = matched_old_idx {
        if old_nodevec[old_idx].lua_props.get("hidden") == props_map.get("hidden") {
            new_node.hidden.set(old_nodevec[old_idx].hidden.get());
        }
    }

    if let Ok(payload_val) = tbl.get::<LuaValue>("payload") {
        if !matches!(payload_val, LuaValue::Nil) {
            new_node.payload = Some(lua_value_to_json(&payload_val));
        }
    }

    new_nodevec.push(new_node);

    // Recurse into children, pushing/popping id scope.
    let pushed = local_id.is_some();
    if let Some(id) = &local_id {
        id_path_stack.push(id.clone());
    }

    let children = collect_children(tbl);
    let mut child_indices = Vec::new();
    for child in &children {
        if let Some(idx) = reconcile_node(
            child,
            Some(new_index),
            id_path_stack,
            new_nodevec,
            old_nodevec,
            old_path_index,
            resources,
        ) {
            child_indices.push(idx);
        }
    }

    if pushed {
        id_path_stack.pop();
    }

    new_nodevec[new_index].child_indices = child_indices;
    Some(new_index)
}

/// Props that only affect a node's geometry/layout (its `WatNode`), never the
/// gizmo's own styling or content. A reload rebuilds the `WatNode` from scratch
/// regardless, so a change confined to these keys needs no `apply_props` — which
/// is what lets a pure reposition/resize preserve a gizmo's runtime state.
const GEOMETRY_KEYS: &[&str] = &[
    "rect", "width", "height", "min_width", "min_height",
    "flex", "padding", "padding_x", "padding_y", "gap",
];

/// Whether any *gizmo-relevant* prop differs between two builds of a node —
/// i.e. ignoring the geometry keys above. Drives whether a reused gizmo needs
/// its `apply_props` re-run on reload.
fn gizmo_props_differ(
    old: &HashMap<String, PropType>,
    new: &HashMap<String, PropType>,
) -> bool {
    old.keys()
        .chain(new.keys())
        .filter(|k| !GEOMETRY_KEYS.contains(&k.as_str()))
        .any(|k| old.get(k) != new.get(k))
}

/// Recursively build the node tree from a Lua gizmo table.
fn build_node(
    nodevec: &mut Vec<WatNode>,
    value: &LuaValue,
    resources: &Resources,
    parent_index: Option<usize>,
) -> Option<usize> {
    let tbl = match value {
        LuaValue::Table(t) => t,
        _ => return None,
    };

    let typ: String = tbl.get("_type").ok()?;

    // Extract properties and handle usepacks
    let mut props_map = HashMap::new();

    // Check for usepack first
    if let Ok(LuaValue::String(pack_id)) = tbl.get::<LuaValue>("usepack") {
        if let Ok(pack_id_str) = pack_id.to_str() {
            let pack_id_string = pack_id_str.to_string();
            if let Some(pack_props) = resources.pack_map.get(&pack_id_string) {
                props_map.extend(pack_props.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        }
    }

    // Then overlay explicit properties (they override pack values)
    let explicit_props = extract_props(tbl);
    props_map.extend(explicit_props);

    // Create the gizmo
    let gizmo_node = Gizmo::make_gizmo(&typ, &props_map, resources);

    // Create the node (row/column get flex container props)
    let new_index = nodevec.len();
    let mut new_node = match typ.as_str() {
        "row_gizmo" => WatNode::from_parsed_flex_container(
            &props_map, gizmo_node, parent_index, resources, Direction::Row,
        ),
        "column_gizmo" => WatNode::from_parsed_flex_container(
            &props_map, gizmo_node, parent_index, resources, Direction::Column,
        ),
        _ => WatNode::from_parsed(&props_map, gizmo_node, parent_index, resources),
    };

    // Extract payload as JSON directly from the Lua table (bypasses PropType).
    if let Ok(payload_val) = tbl.get::<LuaValue>("payload") {
        if !matches!(payload_val, LuaValue::Nil) {
            new_node.payload = Some(lua_value_to_json(&payload_val));
        }
    }

    nodevec.push(new_node);

    // Recurse into children
    let children = collect_children(tbl);
    let mut child_indices = Vec::new();
    for child in &children {
        if let Some(idx) = build_node(nodevec, child, resources, Some(new_index)) {
            child_indices.push(idx);
        }
    }

    nodevec[new_index].child_indices = child_indices;
    Some(new_index)
}

/// Build Resources from the Lua root table's config sections.
fn build_resources(tbl: &LuaTable) -> Result<Resources, String> {
    let mut configs: Vec<Box<ConfigItem>> = Vec::new();

    // Parse fonts table: { normal_reg = { file = "...", size = 25 }, ... }
    if let Ok(fonts_tbl) = tbl.get::<LuaTable>("fonts") {
        let pairs: Vec<(String, LuaValue)> = fonts_tbl
            .pairs::<String, LuaValue>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Failed to read fonts: {e}"))?;

        for (id, value) in pairs {
            if let LuaValue::Table(font_tbl) = value {
                let mut props = HashMap::new();
                props.insert("id".to_string(), PropType::Value(id));
                if let Ok(file) = font_tbl.get::<String>("file") {
                    props.insert("font_file".to_string(), PropType::Value(file));
                }
                if let Ok(size) = font_tbl.get::<f64>("size") {
                    props.insert("font_size".to_string(), PropType::Value(size.to_string()));
                }
                // Per-font override of the root `font_fallbacks` chain, for
                // roles that want fallback faces matching their weight.
                if let Ok(fb_tbl) = font_tbl.get::<LuaTable>("fallback") {
                    let files: Vec<String> = fb_tbl
                        .sequence_values::<String>()
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| format!("Failed to read font fallback list: {e}"))?;
                    props.insert("fallback".to_string(), PropType::ValueList(files));
                }
                configs.push(Box::new(ConfigItem::Font(FontConfigItem::from_parsed(&props))));
            }
        }
    }

    // Parse font_fallbacks array: { "resources/Noto/NotoSans-Regular.ttf", ... }
    // An ordered chain consulted for codepoints the chosen font has no glyph
    // for. Global rather than per-font because coverage is a property of the
    // script being drawn, not of which UI role is drawing it.
    if let Ok(fallbacks_tbl) = tbl.get::<LuaTable>("font_fallbacks") {
        let files: Vec<String> = fallbacks_tbl
            .sequence_values::<String>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Failed to read font_fallbacks: {e}"))?;
        if !files.is_empty() {
            configs.push(Box::new(ConfigItem::FontFallbacks(files)));
        }
    }

    // Parse colors table: { bg_gradient_top = "#8fb4f3ff", nav_indicator = "action_secondary", ... }
    if let Ok(colors_tbl) = tbl.get::<LuaTable>("colors") {
        let mut props = HashMap::new();
        let pairs: Vec<(String, LuaValue)> = colors_tbl
            .pairs::<String, LuaValue>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Failed to read colors: {e}"))?;

        for (key, value) in pairs {
            if let Some(prop) = lua_value_to_prop(&value) {
                props.insert(key, prop);
            }
        }
        configs.push(Box::new(ConfigItem::Colors(ColorsConfigItem::from_parsed(&props))));
    }

    // Parse palettes: an *array* of { name = "...", colors = { ... } }, so the
    // author's ordering survives (a keyed table would arrive in `pairs()`
    // order, which is exactly what a host cycling through them must not use).
    // Each entry is a complete alternate for the `colors` table above.
    if let Ok(palettes_tbl) = tbl.get::<LuaTable>("palettes") {
        let mut palettes = Vec::new();
        for entry in palettes_tbl.sequence_values::<LuaTable>() {
            let entry = entry.map_err(|e| format!("Failed to read palettes: {e}"))?;
            let name: String = entry
                .get("name")
                .map_err(|e| format!("palette entry is missing `name`: {e}"))?;
            let colors_tbl: LuaTable = entry
                .get("colors")
                .map_err(|e| format!("palette '{name}' is missing `colors`: {e}"))?;

            let mut props = HashMap::new();
            let pairs: Vec<(String, LuaValue)> = colors_tbl
                .pairs::<String, LuaValue>()
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("Failed to read palette '{name}': {e}"))?;
            for (key, value) in pairs {
                if let Some(prop) = lua_value_to_prop(&value) {
                    props.insert(key, prop);
                }
            }
            palettes.push((name, ColorsConfigItem::from_parsed(&props)));
        }
        configs.push(Box::new(ConfigItem::Palettes(PalettesConfigItem { palettes })));
    }

    // Parse packs table: { main_nav_button = { navline = true, ... }, ... }
    if let Ok(packs_tbl) = tbl.get::<LuaTable>("packs") {
        let pairs: Vec<(String, LuaValue)> = packs_tbl
            .pairs::<String, LuaValue>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Failed to read packs: {e}"))?;

        for (id, value) in pairs {
            if let LuaValue::Table(pack_tbl) = value {
                let mut props = extract_props(&pack_tbl);
                props.insert("id".to_string(), PropType::Value(id));
                configs.push(Box::new(ConfigItem::Pack(PackConfigItem::from_parsed(&props))));
            }
        }
    }

    Ok(Resources::from_parsed(configs))
}

fn lua_err(e: mlua::Error) -> anyhow::Error {
    anyhow::anyhow!("{}", e)
}

const BUILDERS: &[(&str, &str)] = &[
    ("frame", "frame_gizmo"),
    ("row", "row_gizmo"),
    ("column", "column_gizmo"),
    ("button", "button_gizmo"),
    ("checkbox", "checkbox_gizmo"),
    ("slider", "slider_gizmo"),
    ("label", "label_gizmo"),
    ("list", "list_gizmo"),
    ("icon", "icon_gizmo"),
    ("image", "image_gizmo"),
    ("linear_gradient", "linear_gradient_gizmo"),
    ("switcher", "switcher_gizmo"),
    ("graph", "graph_gizmo"),
    ("grid", "grid_gizmo"),
    ("rect", "rect_gizmo"),
    ("text", "simple_text_gizmo"),
    ("simple_text", "simple_text_gizmo"),
    ("tab_bar", "tab_bar_gizmo"),
    ("custom", "custom_draw_gizmo"),
    ("wat", "wat"),
];

fn setup_lua(lua: &Lua, path: &str) -> Result<(), anyhow::Error> {
    for (name, typ) in BUILDERS {
        let typ = typ.to_string();
        let func = lua.create_function(move |_, tbl: LuaTable| {
            tbl.set("_type", typ.clone())?;
            Ok(tbl)
        }).map_err(lua_err)?;
        lua.globals().set(*name, func).map_err(lua_err)?;
    }

    // `modal { ... }` — wraps its children in a fullscreen dim backdrop frame
    // tagged with the `_wat_modal_root` sentinel id and `closes = true`, so the
    // engine can size it to viewport and backdrop-taps dismiss. The caller is
    // responsible for positioning/styling the modal content (e.g. a centered
    // column with explicit rect).
    //
    // `register_modal(id, fn)` stores a modal template for later dispatch.
    // `_wat_finalize(tree)` is called by LuaEngine::execute after the user's
    // layout function returns. It consults `data._modals` (maintained by the
    // host engine) and, if a modal is active and its id is registered, calls
    // the template with the payload and appends the returned subtree as a
    // child of the layout root — so author code never has to touch the
    // modal stack plumbing.
    lua.load(r##"
function modal(t)
  local root = {
    id = "_wat_modal_root",
    background_color = "#000000aa",
    closes = true,
  }
  for i = 1, #t do root[i] = t[i] end
  return frame(root)
end

_wat_modal_registry = _wat_modal_registry or {}
function register_modal(id, fn)
  _wat_modal_registry[id] = fn
end

function _wat_finalize(tree)
  if type(tree) ~= "table" then return tree end
  local modals = (data and data._modals) or {}
  local top = modals[#modals]
  if not top then return tree end
  local fn = _wat_modal_registry[top.id]
  if not fn then return tree end
  local ok, subtree = pcall(fn, top.payload)
  if ok and type(subtree) == "table" then
    tree[#tree + 1] = subtree
  end
  return tree
end
"##).exec().map_err(lua_err)?;

    if let Some(dir) = std::path::Path::new(path).parent() {
        let pattern = dir.join("?.lua").to_string_lossy().to_string();
        lua.load(format!("package.path = '{pattern};' .. package.path"))
            .exec()
            .map_err(lua_err)?;
    }
    Ok(())
}

fn bundle_from_lua_result(result: &LuaValue) -> Result<WatBundle, anyhow::Error> {
    let root_tbl = match result {
        LuaValue::Table(t) => t,
        _ => return Err(anyhow::anyhow!("Lua file must return a table")),
    };

    let typ: String = root_tbl.get::<String>("_type").unwrap_or_default();

    let (resources, root_value) = if typ == "wat" {
        // Full wat root with config: wat { fonts = ..., colors = ..., frame { ... } }
        let resources = build_resources(root_tbl)
            .map_err(|e| anyhow::anyhow!("Failed to build resources: {e}"))?;
        let children = collect_children(root_tbl);
        if children.is_empty() {
            return Err(anyhow::anyhow!("wat root has no child gizmos"));
        }
        (resources, children.into_iter().next().unwrap())
    } else {
        // Bare gizmo root (e.g. Glassy's `return column { ... }`)
        let resources = Resources::from_parsed(vec![]);
        (resources, result.clone())
    };

    let mut nodevec = Vec::new();
    build_node(&mut nodevec, &root_value, &resources, None)
        .ok_or_else(|| anyhow::anyhow!("Failed to build root gizmo node"))?;

    crate::layout::compute_layout(&mut nodevec);
    Ok(WatBundle::new(nodevec, resources))
}

/// One-shot parse: creates a Lua VM, executes, builds tree, drops VM.
/// Used by Neptune's retained-tree mode.
pub fn parse(path: &str) -> Result<WatBundle, anyhow::Error> {
    let lua = Lua::new();
    setup_lua(&lua, path)?;

    let source = std::fs::read_to_string(path)?;
    let result: LuaValue = lua.load(&source).set_name(path).eval().map_err(lua_err)?;
    bundle_from_lua_result(&result)
}

/// Outcome of [`reload_in_place`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadOutcome {
    /// The edited tree is structurally identical to the live one, so every
    /// gizmo was reused and only props/rects/colors changed. Node indices are
    /// unchanged and all host-held handles remain valid — nothing to rebuild.
    InPlace,
    /// The tree's *shape* changed (a node was added, removed, retyped, or
    /// reparented), so indices would shift. The live bundle was left
    /// **untouched**; the caller should fall back to a full rebuild.
    StructureChanged,
}

/// Two trees are structurally identical when they have the same node count and,
/// index for index, the same gizmo type, id, parent, and children. That is
/// exactly the condition under which cached node indices — and everything a
/// host keys off them (handles, callbacks, page indices) — stay valid.
fn structural_match(old: &[WatNode], new: &[WatNode]) -> bool {
    old.len() == new.len()
        && old.iter().zip(new).all(|(o, n)| {
            o.gizmo_node.type_str() == n.gizmo_node.type_str()
                && o.id == n.id
                && o.parent_index == n.parent_index
                && o.child_indices == n.child_indices
        })
}

/// Hot-reload for the retained-tree host: re-evaluate `path` and, **iff** the
/// new tree is structurally identical to the one in `bundle`, swap the fresh
/// props / rects / resources into `bundle` *in place* — reusing every gizmo
/// `Rc`, so runtime state (slider positions, the active page, in-flight image
/// loads) and every `Tracked` handle a host already holds keep working.
///
/// Reconciliation here is non-destructive (gizmos are cloned, not stolen), so
/// on any structural difference the live `bundle` is left exactly as it was and
/// [`ReloadOutcome::StructureChanged`] is returned — the caller then does the
/// normal full rebuild. A fresh VM is spun up per call; for a dev-only reload
/// that cost is irrelevant and it keeps this independent of `LuaEngine`.
pub fn reload_in_place(bundle: &WatBundle, path: &str) -> Result<ReloadOutcome, anyhow::Error> {
    let lua = Lua::new();
    setup_lua(&lua, path)?;
    let source = std::fs::read_to_string(path)?;
    let result: LuaValue = lua.load(&source).set_name(path).eval().map_err(lua_err)?;

    let root_tbl = match &result {
        LuaValue::Table(t) => t,
        _ => return Err(anyhow::anyhow!("Lua file must return a table")),
    };
    let typ: String = root_tbl.get::<String>("_type").unwrap_or_default();
    let (mut resources, root_value) = if typ == "wat" {
        let resources = build_resources(root_tbl)
            .map_err(|e| anyhow::anyhow!("Failed to build resources: {e}"))?;
        let children = collect_children(root_tbl);
        if children.is_empty() {
            return Err(anyhow::anyhow!("wat root has no child gizmos"));
        }
        (resources, children.into_iter().next().unwrap())
    } else {
        (Resources::from_parsed(vec![]), result.clone())
    };

    // Build the candidate tree by reconciling against the live one. Cloning
    // (not stealing) gizmos keeps the live tree intact until we commit.
    let new_nodevec = {
        let inner = bundle.read();
        let old = &inner.nodevec;
        let mut old_index = build_path_index(old);
        let mut new_nodevec = Vec::with_capacity(old.len());
        let mut id_path_stack: Vec<String> = Vec::new();
        reconcile_node(
            &root_value,
            None,
            &mut id_path_stack,
            &mut new_nodevec,
            old,
            &mut old_index,
            &resources,
        )
        .ok_or_else(|| anyhow::anyhow!("Failed to build root gizmo node"))?;
        crate::layout::compute_layout(&mut new_nodevec);

        if !structural_match(old, &new_nodevec) {
            return Ok(ReloadOutcome::StructureChanged);
        }
        // Keep decoded SVGs / shaped text hot across the swap.
        resources.adopt_caches(&inner.resources);
        new_nodevec
    };

    bundle.swap_contents(new_nodevec, resources);
    Ok(ReloadOutcome::InPlace)
}

/// Persistent Lua engine for reactive/data-driven mode.
/// Keeps the VM alive so scripts can be re-executed with new data. Holds the
/// current `WatBundle` across re-evaluations; each `execute()` reconciles the
/// freshly-built Lua tree against the previous bundle, preserving gizmo
/// runtime state (button press animations, slider drags, list scroll, image
/// loads, etc.) for any node with a stable scoped id.
pub struct LuaEngine {
    lua: Lua,
    compiled_func: LuaFunction,
    layout_path: String,
    current: Option<WatBundle>,
    /// Root-to-leaf path of node indices identifying the currently-grabbed
    /// leaf, if any. Used by `grab_moved` to transform global cursor points
    /// into the grabbed leaf's local coordinate system.
    grab_path: Vec<usize>,
}

impl LuaEngine {
    pub fn new(path: &str) -> Result<Self, anyhow::Error> {
        let lua = Lua::new();
        setup_lua(&lua, path)?;

        let source = std::fs::read_to_string(path)?;
        let compiled_func = lua.load(&source)
            .set_name(path)
            .into_function()
            .map_err(lua_err)?;

        Ok(Self {
            lua,
            compiled_func,
            layout_path: path.to_string(),
            current: None,
            grab_path: Vec::new(),
        })
    }

    /// Execute the layout script with optional data injected as the `data`
    /// global. On success, the engine's internal `current` bundle is updated
    /// via id-keyed reconciliation: gizmos whose scoped path matched a node
    /// in the previous bundle are reused (their state is preserved); the
    /// rest are built fresh. A shared borrow of the new bundle is returned.
    pub fn execute(
        &mut self,
        data: Option<&serde_json::Value>,
    ) -> Result<&WatBundle, anyhow::Error> {
        if let Some(data) = data {
            let data_table = json_to_lua(&self.lua, data).map_err(lua_err)?;
            self.lua.globals().set("data", data_table).map_err(lua_err)?;
        }

        let result: LuaValue = self.compiled_func.call(()).map_err(lua_err)?;

        // Run the modal finalizer: consults `data._modals` and appends the
        // top-of-stack modal's registered template to the result.
        let finalize: LuaFunction = self.lua.globals().get("_wat_finalize").map_err(lua_err)?;
        let result: LuaValue = finalize.call(result).map_err(lua_err)?;

        self.reconcile_root(&result)?;
        Ok(self.current.as_ref().unwrap())
    }

    /// Split out so tests can drive reconciliation with a crafted Lua value
    /// without going through the full Lua call path.
    fn reconcile_root(&mut self, result: &LuaValue) -> Result<(), anyhow::Error> {
        let root_tbl = match result {
            LuaValue::Table(t) => t,
            _ => return Err(anyhow::anyhow!("Lua must return a table")),
        };

        let typ: String = root_tbl.get::<String>("_type").unwrap_or_default();

        let (resources, root_value) = if typ == "wat" {
            let resources = build_resources(root_tbl)
                .map_err(|e| anyhow::anyhow!("Failed to build resources: {e}"))?;
            let children = collect_children(root_tbl);
            if children.is_empty() {
                return Err(anyhow::anyhow!("wat root has no child gizmos"));
            }
            (resources, children.into_iter().next().unwrap())
        } else {
            // Bare gizmo root (e.g. Glassy's `return column { ... }`)
            let resources = Resources::from_parsed(vec![]);
            (resources, result.clone())
        };

        // Cannibalize the old bundle's nodevec: `reconcile_node` will steal
        // gizmos out of it via `mem::replace` for id-matched reuse. Unused
        // leftovers are dropped when `old_nodevec` falls out of scope.
        let old_nodevec: Vec<WatNode> = self
            .current
            .take()
            .map(|b| b.into_parts().0)
            .unwrap_or_default();
        let mut old_path_index = build_path_index(&old_nodevec);

        let mut new_nodevec = Vec::with_capacity(old_nodevec.len().max(16));
        let mut id_path_stack: Vec<String> = Vec::new();
        reconcile_node(
            &root_value,
            None,
            &mut id_path_stack,
            &mut new_nodevec,
            &old_nodevec,
            &mut old_path_index,
            &resources,
        )
        .ok_or_else(|| anyhow::anyhow!("Failed to build root gizmo node"))?;

        crate::layout::compute_layout(&mut new_nodevec);
        self.current = Some(WatBundle::new(new_nodevec, resources));
        Ok(())
    }

    /// Shared access to the current bundle (read path for rendering, hit
    /// testing, etc.).
    pub fn bundle(&self) -> Option<&WatBundle> {
        self.current.as_ref()
    }

    /// Exclusive access to the current bundle. Hosts use this for
    /// post-execute mutations like forcing the root rect to viewport or
    /// hoisting the modal root. After mutating, the host is responsible for
    /// re-running `wat::layout::compute_layout` if layout-affecting fields
    /// changed.
    pub fn bundle_mut(&mut self) -> Option<&mut WatBundle> {
        self.current.as_mut()
    }

    /// Advance time-based runtime state across the tree: button press
    /// transitions, list FSMs, image receivers, switcher transitions, etc.
    /// Cheap — no Lua calls, no reconciliation. Run this every frame.
    pub fn tick(&self) {
        if let Some(bundle) = &self.current {
            let inner = bundle.read();
            if !inner.nodevec.is_empty() {
                inner.nodevec[0]
                    .gizmo_node
                    .update(&inner.nodevec, 0);
            }
        }
    }

    /// Begin a grab at the given global point. Walks the tree via each
    /// gizmo's `find_grab` implementation (plus a fallback for nodes with
    /// `opens`/`closes` set). Stores the grab path so `grab_moved` can
    /// transform subsequent cursor points into the grabbed leaf's local
    /// coordinate space. Returns true if a grab target was found.
    pub fn start_grab(&mut self, point: skia_safe::Point) -> bool {
        self.grab_path.clear();
        // Compute the full grab path under a bundle borrow, then drop the
        // borrow before touching `self.grab_path` (both live on `self`).
        let path = {
            let bundle = match &self.current {
                Some(b) => b,
                None => return false,
            };
            let inner = bundle.read();
            if inner.nodevec.is_empty() {
                return false;
            }

            // Root's find_grab recurses into children via the enum dispatch.
            let grabbed = match inner.nodevec[0]
                .gizmo_node
                .find_grab(&inner.nodevec, 0, point)
            {
                Some(g) => g,
                None => return false,
            };

            // Walk up to the root, collecting ancestor indices.
            let mut path = vec![grabbed];
            let mut parent = inner.nodevec[grabbed].parent_index;
            while let Some(p) = parent {
                path.push(p);
                parent = inner.nodevec[p].parent_index;
            }
            path.reverse();
            path
        };

        // Only accept the grab if the path reaches the root (guards
        // against dangling/orphaned nodes).
        if !path.is_empty() && path[0] == 0 {
            self.grab_path = path;
            return true;
        }
        false
    }

    /// Update the current grab with a new global cursor point. Transforms
    /// the point down the grab path into the grabbed leaf's local coords and
    /// delegates to the leaf's `grab_moved`. No-op if there is no active grab.
    pub fn grab_moved(&mut self, point: skia_safe::Point) {
        if self.grab_path.is_empty() {
            return;
        }
        let bundle = match &self.current {
            Some(b) => b,
            None => return,
        };
        let inner = bundle.read();
        let mut local_pt = point;
        for &id in &self.grab_path {
            let rect = &inner.nodevec[id].rect;
            local_pt = skia_safe::Point::new(local_pt.x - rect.left(), local_pt.y - rect.top());
        }
        if let Some(&grabbed_id) = self.grab_path.last() {
            inner.nodevec[grabbed_id]
                .gizmo_node
                .grab_moved(&inner.nodevec, grabbed_id, local_pt);
        }
    }

    /// Cancel the current grab without firing any decision. Used when an
    /// ambiguous touch gesture becomes a scroll rather than a tap; the
    /// grabbed gizmo gets its state rolled back (buttons fade out) and the
    /// grab path is cleared. No-op if there is no active grab.
    pub fn cancel_grab(&mut self) {
        if let Some(&id) = self.grab_path.last() {
            if let Some(bundle) = &self.current {
                bundle.read().nodevec[id].gizmo_node.cancel_grab();
            }
        }
        self.grab_path.clear();
    }

    /// End the current grab, firing the grabbed gizmo's `ungrab` (which may
    /// invoke on_pressed callbacks, fade transitions, etc.). Returns
    /// `(released_node_index, fired)` where `fired` indicates whether the
    /// release constituted a legitimate activation — false means the user
    /// moved off the grab target before releasing and the host should
    /// suppress any decision (modal open/close, tab change, etc.).
    pub fn release_grab(&mut self) -> Option<(usize, bool)> {
        let grabbed = self.grab_path.last().copied();
        self.grab_path.clear();
        if let Some(id) = grabbed {
            if let Some(bundle) = &self.current {
                let fired = bundle.read().nodevec[id].gizmo_node.ungrab();
                return Some((id, fired));
            }
        }
        None
    }

    /// Re-read and recompile the Lua file from disk (hot reload). Does not
    /// clear `current`; the next `execute` will reconcile the new tree
    /// against the current one, preserving state for any nodes whose scoped
    /// ids survived the edit.
    pub fn recompile(&mut self) -> Result<(), anyhow::Error> {
        // Clear require cache so modules like common.lua get reloaded
        self.lua.load("for k in pairs(package.loaded) do package.loaded[k] = nil end")
            .exec()
            .map_err(lua_err)?;
        let source = std::fs::read_to_string(&self.layout_path)?;
        self.compiled_func = self.lua.load(&source)
            .set_name(&*self.layout_path)
            .into_function()
            .map_err(lua_err)?;
        Ok(())
    }
}

fn json_to_lua(lua: &Lua, value: &serde_json::Value) -> LuaResult<LuaValue> {
    match value {
        serde_json::Value::Null => Ok(LuaValue::Nil),
        serde_json::Value::Bool(b) => Ok(LuaValue::Boolean(*b)),
        serde_json::Value::Number(n) => Ok(LuaValue::Number(n.as_f64().unwrap_or(0.0))),
        serde_json::Value::String(s) => Ok(LuaValue::String(lua.create_string(s)?)),
        serde_json::Value::Array(arr) => {
            let tbl = lua.create_table()?;
            for (i, v) in arr.iter().enumerate() {
                tbl.raw_set(i + 1, json_to_lua(lua, v)?)?;
            }
            Ok(LuaValue::Table(tbl))
        }
        serde_json::Value::Object(map) => {
            let tbl = lua.create_table()?;
            for (k, v) in map {
                tbl.set(k.as_str(), json_to_lua(lua, v)?)?;
            }
            Ok(LuaValue::Table(tbl))
        }
    }
}

#[cfg(test)]
impl LuaEngine {
    /// Test-only constructor that loads Lua source from a string instead of
    /// a file. The dummy path is used only for `setup_lua`'s package.path
    /// parent-directory logic, which is a no-op when the path has no parent.
    pub(crate) fn from_source_for_test(source: &str) -> Result<Self, anyhow::Error> {
        let lua = Lua::new();
        setup_lua(&lua, "test.lua")?;
        let compiled_func = lua
            .load(source)
            .set_name("test.lua")
            .into_function()
            .map_err(lua_err)?;
        Ok(Self {
            lua,
            compiled_func,
            layout_path: "test.lua".to_string(),
            current: None,
            grab_path: Vec::new(),
        })
    }
}

#[cfg(test)]
mod reconcile_tests {
    use super::*;
    use std::rc::Rc;

    fn button_ptr(engine: &LuaEngine, id: &str) -> usize {
        let bundle = engine.bundle().expect("bundle present");
        let idx = bundle.find_node_by_id(id).expect("id found");
        match &bundle.read().nodevec[idx].gizmo_node {
            Gizmo::Button(rc) => Rc::as_ptr(rc) as usize,
            other => panic!("expected Button, got {}", other.type_str()),
        }
    }

    #[test]
    fn reconciliation_preserves_rc_identity() {
        let source = r##"
return column {
  button { id = "foo" },
  button { id = "bar" },
}
"##;
        let mut engine = LuaEngine::from_source_for_test(source).unwrap();
        engine.execute(None).unwrap();
        let foo1 = button_ptr(&engine, "foo");
        let bar1 = button_ptr(&engine, "bar");
        engine.execute(None).unwrap();
        let foo2 = button_ptr(&engine, "foo");
        let bar2 = button_ptr(&engine, "bar");
        assert_eq!(foo1, foo2, "foo button Rc preserved across reconcile");
        assert_eq!(bar1, bar2, "bar button Rc preserved across reconcile");
    }

    #[test]
    fn reconciliation_scoped_paths_isolate_id_collisions() {
        // Two columns with different ids, each containing a button with the
        // same local id "save". The scoped paths are "a/save" and "b/save",
        // so they don't collide — both should preserve Rc identity.
        let source = r##"
return frame {
  column { id = "a", button { id = "save" } },
  column { id = "b", button { id = "save" } },
}
"##;
        let mut engine = LuaEngine::from_source_for_test(source).unwrap();
        engine.execute(None).unwrap();
        let bundle = engine.bundle().unwrap();
        // Find the two columns and their buttons
        let a_col = bundle.find_node_by_id("a").unwrap();
        let b_col = bundle.find_node_by_id("b").unwrap();
        let a_save = bundle.read().nodevec[a_col].child_indices[0];
        let b_save = bundle.read().nodevec[b_col].child_indices[0];
        let a_ptr_1 = match &bundle.read().nodevec[a_save].gizmo_node {
            Gizmo::Button(rc) => Rc::as_ptr(rc) as usize,
            _ => panic!("expected button"),
        };
        let b_ptr_1 = match &bundle.read().nodevec[b_save].gizmo_node {
            Gizmo::Button(rc) => Rc::as_ptr(rc) as usize,
            _ => panic!("expected button"),
        };
        assert_ne!(a_ptr_1, b_ptr_1, "distinct scopes produce distinct rcs");

        engine.execute(None).unwrap();
        let bundle = engine.bundle().unwrap();
        let a_col = bundle.find_node_by_id("a").unwrap();
        let b_col = bundle.find_node_by_id("b").unwrap();
        let a_save = bundle.read().nodevec[a_col].child_indices[0];
        let b_save = bundle.read().nodevec[b_col].child_indices[0];
        let a_ptr_2 = match &bundle.read().nodevec[a_save].gizmo_node {
            Gizmo::Button(rc) => Rc::as_ptr(rc) as usize,
            _ => panic!("expected button"),
        };
        let b_ptr_2 = match &bundle.read().nodevec[b_save].gizmo_node {
            Gizmo::Button(rc) => Rc::as_ptr(rc) as usize,
            _ => panic!("expected button"),
        };
        assert_eq!(a_ptr_1, a_ptr_2, "a/save rc preserved");
        assert_eq!(b_ptr_1, b_ptr_2, "b/save rc preserved");
    }

    #[test]
    fn duplicate_sibling_ids_do_not_crash() {
        // Two sibling buttons with the same id under the same scope. This
        // is a duplicate scoped path. Reconciliation should consume one
        // match per occurrence without panicking.
        let source = r##"
return column {
  button { id = "dup" },
  button { id = "dup" },
}
"##;
        let mut engine = LuaEngine::from_source_for_test(source).unwrap();
        engine.execute(None).unwrap();
        let n1 = engine.bundle().unwrap().read().nodevec.len();
        assert_eq!(n1, 3, "column + two buttons");
        engine.execute(None).unwrap();
        let n2 = engine.bundle().unwrap().read().nodevec.len();
        assert_eq!(n2, 3, "still column + two buttons after reconcile");
    }

    #[test]
    fn type_change_at_same_id_falls_through_to_fresh_build() {
        // First execute yields a Button at id "x"; second execute's Lua
        // returns a Label at id "x". The scoped path matches but the type
        // differs, so reconciliation should construct a fresh Label.
        //
        // We simulate a type change by toggling a Lua global between runs.
        let source = r##"
if _type_flip then
  return column { label { id = "x" } }
else
  return column { button { id = "x" } }
end
"##;
        let mut engine = LuaEngine::from_source_for_test(source).unwrap();
        engine.execute(None).unwrap();
        let bundle = engine.bundle().unwrap();
        let idx = bundle.find_node_by_id("x").unwrap();
        assert_eq!(bundle.read().nodevec[idx].gizmo_node.type_str(), "button_gizmo");

        // Flip the global and re-execute.
        engine
            .lua
            .globals()
            .set("_type_flip", true)
            .unwrap();
        engine.execute(None).unwrap();
        let bundle = engine.bundle().unwrap();
        let idx = bundle.find_node_by_id("x").unwrap();
        assert_eq!(bundle.read().nodevec[idx].gizmo_node.type_str(), "label_gizmo");
    }

    fn frame_ptr(bundle: &WatBundle, id: &str) -> usize {
        let idx = bundle.find_node_by_id(id).expect("id found");
        let inner = bundle.read();
        match &inner.nodevec[idx].gizmo_node {
            Gizmo::Frame(rc) => Rc::as_ptr(rc) as usize,
            other => panic!("expected Frame, got {}", other.type_str()),
        }
    }

    // End-to-end for the retained-tree hot reload: same structure → gizmos
    // reused in place, host runtime state (the active page) survives, and the
    // Lua `draw_index` does NOT clobber it.
    #[test]
    fn reload_in_place_preserves_active_page_and_identity() {
        let path = std::env::temp_dir().join("wat_reload_match.lua");
        let p = path.to_str().unwrap();
        std::fs::write(&path, r##"return wat {
  switcher { id = "sw", draw_index = 0,
    frame { id = "p0" },
    frame { id = "p1", background_color = "#111111ff" },
  },
}"##).unwrap();

        let bundle = parse(p).unwrap();
        let sw_idx = bundle.find_node_by_id("sw").unwrap();
        // User navigates to page 1 at runtime.
        bundle.at_index(sw_idx).as_switcher().unwrap().borrow_mut().draw_index = 1;
        let p1_before = frame_ptr(&bundle, "p1");

        // Edit only a prop; Lua still declares draw_index = 0.
        std::fs::write(&path, r##"return wat {
  switcher { id = "sw", draw_index = 0,
    frame { id = "p0" },
    frame { id = "p1", background_color = "#222222ff" },
  },
}"##).unwrap();
        let outcome = reload_in_place(&bundle, p).unwrap();

        assert_eq!(outcome, ReloadOutcome::InPlace);
        assert_eq!(
            bundle.at_index(sw_idx).as_switcher().unwrap().borrow().draw_index,
            1,
            "active page survives reload (Lua draw_index must not clobber it)"
        );
        assert_eq!(p1_before, frame_ptr(&bundle, "p1"), "frame reused, not rebuilt");
        let _ = std::fs::remove_file(&path);
    }

    // The regression that motivated per-node diffing: an in-place reload that
    // edits one node must not reset the *runtime* state (live text, hidden) of
    // the nodes it didn't touch.
    #[test]
    fn reload_in_place_keeps_runtime_state_of_unedited_nodes() {
        let path = std::env::temp_dir().join("wat_reload_runtime.lua");
        let p = path.to_str().unwrap();
        std::fs::write(&path, r##"return wat { frame { id = "root",
  label { id = "title", text = "Track" },
  label { id = "sub", text = "Artist", text_color = "#111111ff" },
} }"##).unwrap();

        let bundle = parse(p).unwrap();
        let title_idx = bundle.find_node_by_id("title").unwrap();
        // Host writes live content and hides the node at runtime.
        bundle.at_index(title_idx).as_label().unwrap().borrow_mut().text =
            Some("Real Song".to_string());
        bundle.set_hidden(title_idx, true);

        // Edit ONLY `sub` (title's source is unchanged between the two loads).
        std::fs::write(&path, r##"return wat { frame { id = "root",
  label { id = "title", text = "Track" },
  label { id = "sub", text = "Artist", text_color = "#222222ff" },
} }"##).unwrap();
        assert_eq!(reload_in_place(&bundle, p).unwrap(), ReloadOutcome::InPlace);

        // Untouched node kept its runtime text and runtime `hidden`, rather than
        // snapping back to the Lua default "Track"/visible.
        let title = bundle.at_index(title_idx).as_label().unwrap();
        assert_eq!(title.borrow().text.as_deref(), Some("Real Song"));
        assert!(bundle.read().nodevec[title_idx].hidden.get(), "runtime hidden preserved");
        let _ = std::fs::remove_file(&path);
    }

    // Moving/resizing a node (a geometry-only edit) must reposition it WITHOUT
    // resetting its runtime content — the reported "edit a rect, the label
    // vanishes" bug.
    #[test]
    fn reload_in_place_reposition_preserves_runtime_text() {
        let path = std::env::temp_dir().join("wat_reload_rect.lua");
        let p = path.to_str().unwrap();
        // Label with an empty Lua text — its text only ever comes from the host.
        std::fs::write(&path, r##"return wat { frame { id = "root",
  label { id = "live", rect = {10, 20, 200, 30}, text = "" },
} }"##).unwrap();

        let bundle = parse(p).unwrap();
        let idx = bundle.find_node_by_id("live").unwrap();
        bundle.at_index(idx).as_label().unwrap().borrow_mut().text = Some("Now Playing".to_string());

        // Move the label (geometry-only change).
        std::fs::write(&path, r##"return wat { frame { id = "root",
  label { id = "live", rect = {10, 80, 200, 30}, text = "" },
} }"##).unwrap();
        assert_eq!(reload_in_place(&bundle, p).unwrap(), ReloadOutcome::InPlace);

        // Text survived (would be reset to "" by a blanket apply_props), and the
        // node actually moved.
        assert_eq!(
            bundle.at_index(idx).as_label().unwrap().borrow().text.as_deref(),
            Some("Now Playing"),
        );
        assert_eq!(bundle.read().nodevec[idx].rect.top(), 80.0, "node repositioned");
        let _ = std::fs::remove_file(&path);
    }

    // Structural change → the live tree is left untouched and the caller is
    // told to fall back to a full rebuild.
    #[test]
    fn reload_in_place_bails_on_structural_change() {
        let path = std::env::temp_dir().join("wat_reload_change.lua");
        let p = path.to_str().unwrap();
        std::fs::write(&path, r##"return wat { frame { id = "root", frame { id = "a" } } }"##).unwrap();

        let bundle = parse(p).unwrap();
        let root_ptr = frame_ptr(&bundle, "root");
        let n_before = bundle.read().nodevec.len();

        // Add a sibling → shape changes.
        std::fs::write(&path, r##"return wat { frame { id = "root", frame { id = "a" }, frame { id = "b" } } }"##).unwrap();
        let outcome = reload_in_place(&bundle, p).unwrap();

        assert_eq!(outcome, ReloadOutcome::StructureChanged);
        assert_eq!(bundle.read().nodevec.len(), n_before, "old tree intact after bail");
        assert!(bundle.find_node_by_id("b").is_none(), "new node not installed");
        assert_eq!(root_ptr, frame_ptr(&bundle, "root"), "live gizmos untouched");
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    /// Two palettes over the same three names, plus a `colors` binding that
    /// aliases one of them. `b` deliberately declares the names in a different
    /// order from `a` to exercise the point of the whole exercise: index
    /// assignment must come from the sorted master map, not from `pairs()`.
    const SRC: &str = r##"
        local a = { alpha = "#010203ff", beta = "#040506ff", gamma = "#070809ff" }
        local b = { gamma = "#171819ff", alpha = "#111213ff", beta = "#141516ff" }
        return wat {
            colors = a,
            palettes = {
                { name = "a", colors = a },
                { name = "b", colors = b },
            },
            frame { id = "root", rect = {0, 0, 1, 1} },
        }
    "##;

    fn resources(src: &str) -> Resources {
        let lua = Lua::new();
        setup_lua(&lua, "test.lua").expect("setup");
        let value: LuaValue = lua.load(src).set_name("test.lua").eval().expect("eval");
        let tbl = match &value {
            LuaValue::Table(t) => t.clone(),
            _ => panic!("expected a table"),
        };
        build_resources(&tbl).expect("resources")
    }

    #[test]
    fn palettes_keep_authored_order() {
        let res = resources(SRC);
        assert_eq!(res.palette_names(), ["a", "b"]);
    }

    #[test]
    fn active_palette_is_inferred_from_the_colors_binding() {
        // `colors = a`, so a host cycling "next" should move to b, not to a.
        let res = resources(SRC);
        assert_eq!(res.active_palette(), Some("a"));
    }

    #[test]
    fn switching_preserves_name_to_index_mapping() {
        let mut res = resources(SRC);
        let indices: Vec<usize> = ["alpha", "beta", "gamma"]
            .iter()
            .map(|n| res.index_from_color_key(n.to_string()))
            .collect();

        assert!(res.set_palette("b"));
        assert_eq!(res.active_palette(), Some("b"));

        let after: Vec<usize> = ["alpha", "beta", "gamma"]
            .iter()
            .map(|n| res.index_from_color_key(n.to_string()))
            .collect();
        assert_eq!(indices, after, "indices must survive a palette switch");

        // The colours behind those indices are b's, in the right slots.
        let rgb = |i: usize| {
            let c = res.get_color_from_index(i);
            (c.r(), c.g(), c.b())
        };
        assert_eq!(rgb(indices[0]), (0x11, 0x12, 0x13), "alpha");
        assert_eq!(rgb(indices[1]), (0x14, 0x15, 0x16), "beta");
        assert_eq!(rgb(indices[2]), (0x17, 0x18, 0x19), "gamma");
    }

    #[test]
    fn unknown_palette_is_rejected_without_changing_anything() {
        let mut res = resources(SRC);
        assert!(!res.set_palette("nope"));
        assert_eq!(res.active_palette(), Some("a"));
        let i = res.index_from_color_key("alpha".to_string());
        let c = res.get_color_from_index(i);
        assert_eq!((c.r(), c.g(), c.b()), (0x01, 0x02, 0x03));
    }

    #[test]
    fn a_palette_missing_a_name_falls_back_to_the_default_for_it() {
        let src = r##"
            local a = { alpha = "#010203ff", beta = "#040506ff" }
            local partial = { alpha = "#111213ff" }
            return wat {
                colors = a,
                palettes = { { name = "partial", colors = partial } },
                frame { id = "root", rect = {0, 0, 1, 1} },
            }
        "##;
        let mut res = resources(src);
        assert!(res.set_palette("partial"));
        let alpha = res.index_from_color_key("alpha".to_string());
        let beta = res.index_from_color_key("beta".to_string());
        let rgb = |i: usize| {
            let c = res.get_color_from_index(i);
            (c.r(), c.g(), c.b())
        };
        assert_eq!(rgb(alpha), (0x11, 0x12, 0x13), "declared name switches");
        assert_eq!(
            rgb(beta),
            (0x04, 0x05, 0x06),
            "missing name keeps the default colour rather than sliding to index 0"
        );
    }
}

#[cfg(test)]
mod list_default_tests {
    //! Colour defaults on `ListGizmo` derive from the palette's conventional
    //! roles. The bug these guard against is a list that styles some of its
    //! colours but not all: the unstyled ones used to be hardcoded literals
    //! (black ink, white surface), which read fine on a light palette and were
    //! invisible on a dark one.
    use super::*;
    use crate::gizmos::list::ListGizmo;
    use std::collections::HashMap;

    fn resources_from(colors_lua: &str) -> Resources {
        let lua = Lua::new();
        setup_lua(&lua, "test.lua").expect("setup");
        let src = format!(
            "return wat {{ colors = {}, frame {{ id = \"root\", rect = {{0,0,1,1}} }} }}",
            colors_lua
        );
        let value: LuaValue = lua.load(&src).set_name("test.lua").eval().expect("eval");
        let tbl = match &value {
            LuaValue::Table(t) => t.clone(),
            _ => panic!("expected table"),
        };
        build_resources(&tbl).expect("resources")
    }

    fn rgb(c: skia_safe::Color) -> (u8, u8, u8) {
        (c.r(), c.g(), c.b())
    }

    /// A palette naming the three roles, plus a decoy that sorts first
    /// alphabetically — colour index 0, which is what a bad lookup returns.
    const THEMED: &str = r##"{
        aaa_decoy          = "#ff00ffff",
        primary_text       = "#112233ff",
        neutral_surface_bg = "#445566ff",
        action_primary     = "#778899ff",
    }"##;

    #[test]
    fn unstyled_list_takes_the_palette_roles() {
        let res = resources_from(THEMED);
        let g = ListGizmo::from_parsed(&HashMap::new(), &res);
        let g = g.borrow();
        assert_eq!(rgb(g.text_color.resolve(&res)), (0x11, 0x22, 0x33), "ink");
        assert_eq!(
            rgb(g.header_bg_color().resolve(&res)),
            (0x44, 0x55, 0x66),
            "header bg follows the surface role"
        );
        assert_eq!(
            rgb(g.item_header_text_color().resolve(&res)),
            (0x11, 0x22, 0x33),
            "section-header ink derives from the ink role, not a literal black"
        );
        assert_eq!(
            rgb(g.header_icon_color().resolve(&res)),
            (0x11, 0x22, 0x33),
            "header back/home icons derive too"
        );
    }

    #[test]
    fn a_partially_styled_list_still_derives_the_rest() {
        // The real-world shape of the bug: the app sets the header background
        // but forgets the text on it.
        let mut props = HashMap::new();
        props.insert(
            "header_bg_color".to_string(),
            PropType::Value("action_primary".to_string()),
        );
        let res = resources_from(THEMED);
        let g = ListGizmo::from_parsed(&props, &res);
        let g = g.borrow();
        assert_eq!(rgb(g.header_bg_color().resolve(&res)), (0x77, 0x88, 0x99));
        assert_eq!(
            rgb(g.item_header_text_color().resolve(&res)),
            (0x11, 0x22, 0x33),
            "unset header ink still comes from the palette"
        );
    }

    #[test]
    fn a_palette_naming_no_roles_falls_back_to_literals_not_index_zero() {
        // The trap the previous attempt fell into: an optional name that the
        // palette does not define must reach the literal. Routed through the
        // loud lookup it would return index 0 — here, the magenta decoy.
        let res = resources_from(r##"{ aaa_decoy = "#ff00ffff", something = "#010101ff" }"##);
        let g = ListGizmo::from_parsed(&HashMap::new(), &res);
        let g = g.borrow();
        for (label, got) in [
            ("ink", rgb(g.text_color.resolve(&res))),
            ("header ink", rgb(g.item_header_text_color().resolve(&res))),
        ] {
            assert_ne!(got, (0xff, 0x00, 0xff), "{label} silently took colour index 0");
            assert_eq!(got, (0x00, 0x00, 0x00), "{label} should be the literal black");
        }
        assert_eq!(
            rgb(g.header_bg_color().resolve(&res)),
            (0xff, 0xff, 0xff),
            "surface should be the literal white"
        );
    }

    #[test]
    fn defaults_follow_a_runtime_palette_switch() {
        // A themed default must stay *indexed*, not resolve once at parse.
        let lua = Lua::new();
        setup_lua(&lua, "test.lua").expect("setup");
        let src = r##"
            local light = { primary_text = "#111111ff", neutral_surface_bg = "#eeeeeeff",
                            action_primary = "#00ff00ff" }
            local dark  = { primary_text = "#eeeeeeff", neutral_surface_bg = "#111111ff",
                            action_primary = "#ff0000ff" }
            return wat {
                colors = light,
                palettes = { { name = "light", colors = light }, { name = "dark", colors = dark } },
                frame { id = "root", rect = {0,0,1,1} },
            }
        "##;
        let value: LuaValue = lua.load(src).set_name("test.lua").eval().expect("eval");
        let tbl = match &value {
            LuaValue::Table(t) => t.clone(),
            _ => panic!("expected table"),
        };
        let mut res = build_resources(&tbl).expect("resources");
        let g = ListGizmo::from_parsed(&HashMap::new(), &res);

        assert_eq!(rgb(g.borrow().text_color.resolve(&res)), (0x11, 0x11, 0x11));
        assert!(res.set_palette("dark"));
        assert_eq!(
            rgb(g.borrow().text_color.resolve(&res)),
            (0xee, 0xee, 0xee),
            "a themed default must follow the switch, not bake the palette in"
        );
    }
}

#[cfg(test)]
mod gizmo_default_tests {
    //! The same guarantee as `list_default_tests`, across the other gizmos:
    //! an unstyled widget takes the palette's conventional roles, and a role
    //! the palette does not name falls through to a literal rather than to
    //! colour index 0.
    use super::*;
    use crate::gizmos::{
        button::ButtonGizmo, checkbox::CheckboxGizmo, grid::GridGizmo, image::ImageGizmo,
        label::LabelGizmo,
    };
    use std::collections::HashMap;

    /// `aaa_decoy` sorts first, so it *is* colour index 0 — anything that
    /// resolves to magenta went through the loud lookup by mistake.
    const THEMED: &str = r##"{
        aaa_decoy          = "#ff00ffff",
        primary_text       = "#112233ff",
        primary_dim        = "#445566ff",
        neutral_surface_bg = "#778899ff",
        action_primary     = "#aabbccff",
        action_pressed     = "#ddeeffff",
        shadow             = "#0a0b0cff",
    }"##;

    fn resources_from(colors_lua: &str) -> Resources {
        let lua = Lua::new();
        setup_lua(&lua, "test.lua").expect("setup");
        let src = format!(
            "return wat {{ colors = {}, frame {{ id = \"root\", rect = {{0,0,1,1}} }} }}",
            colors_lua
        );
        let value: LuaValue = lua.load(&src).set_name("test.lua").eval().expect("eval");
        let tbl = match &value {
            LuaValue::Table(t) => t.clone(),
            _ => panic!("expected table"),
        };
        build_resources(&tbl).expect("resources")
    }

    fn rgb(c: skia_safe::Color) -> (u8, u8, u8) {
        (c.r(), c.g(), c.b())
    }

    #[test]
    fn unstyled_gizmos_take_the_palette_roles() {
        let res = resources_from(THEMED);
        let empty = HashMap::new();

        let label = LabelGizmo::from_parsed(&empty, &res);
        assert_eq!(
            rgb(label.borrow().text_color.resolve(&res)),
            (0x11, 0x22, 0x33),
            "label ink"
        );

        let button = ButtonGizmo::from_parsed(&empty, &res);
        assert_eq!(
            rgb(button.borrow().text_color.resolve(&res)),
            (0x11, 0x22, 0x33),
            "button ink"
        );

        let grid = GridGizmo::from_parsed(&empty, &res);
        assert_eq!(
            rgb(grid.borrow().background_color().resolve(&res)),
            (0x77, 0x88, 0x99),
            "grid surface"
        );

        let cb = CheckboxGizmo::from_parsed(&empty, &res);
        assert_eq!(
            rgb(cb.borrow().text_color().resolve(&res)),
            (0x11, 0x22, 0x33),
            "checkbox ink"
        );

        let _ = ImageGizmo::from_parsed(&empty, &res);
    }

    #[test]
    fn a_palette_naming_no_roles_falls_back_to_literals_not_index_zero() {
        let res = resources_from(r##"{ aaa_decoy = "#ff00ffff", other = "#010101ff" }"##);
        let empty = HashMap::new();

        for (what, got) in [
            (
                "label ink",
                rgb(LabelGizmo::from_parsed(&empty, &res)
                    .borrow()
                    .text_color
                    .resolve(&res)),
            ),
            (
                "button ink",
                rgb(ButtonGizmo::from_parsed(&empty, &res)
                    .borrow()
                    .text_color
                    .resolve(&res)),
            ),
            (
                "checkbox ink",
                rgb(CheckboxGizmo::from_parsed(&empty, &res)
                    .borrow()
                    .text_color()
                    .resolve(&res)),
            ),
        ] {
            assert_ne!(got, (0xff, 0x00, 0xff), "{what} silently took colour index 0");
            assert_eq!(got, (0x00, 0x00, 0x00), "{what} should be the literal black");
        }

        assert_eq!(
            rgb(GridGizmo::from_parsed(&empty, &res)
                .borrow()
                .background_color()
                .resolve(&res)),
            (0xff, 0xff, 0xff),
            "grid surface should be the literal white"
        );
    }
}
