use crate::base::{ColorsConfigItem, ConfigItem, FontConfigItem, PackConfigItem, PropType, Resources};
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
    old_nodevec: &mut [WatNode],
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

    // Try to reuse an old gizmo by scoped path (type must match).
    let reused_gizmo: Option<Gizmo> = scoped_path.as_ref().and_then(|path| {
        let old_indices = old_path_index.get_mut(path)?;
        while let Some(old_idx) = old_indices.pop() {
            if old_nodevec[old_idx].gizmo_node.type_str() == typ {
                // Steal the Gizmo out of the old slot; leave a Dummy behind.
                let stolen = std::mem::replace(
                    &mut old_nodevec[old_idx].gizmo_node,
                    Gizmo::Dummy(std::rc::Rc::new(std::cell::RefCell::new(
                        crate::gizmos::dummy::DummyGizmo {},
                    ))),
                );
                stolen.apply_props(&props_map, resources);
                return Some(stolen);
            }
        }
        None
    });

    let gizmo_node =
        reused_gizmo.unwrap_or_else(|| Gizmo::make_gizmo(&typ, &props_map, resources));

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
                configs.push(Box::new(ConfigItem::Font(FontConfigItem::from_parsed(&props))));
            }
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
        let mut old_nodevec: Vec<WatNode> = self
            .current
            .take()
            .map(|b| b.nodevec)
            .unwrap_or_default();
        let mut old_path_index = build_path_index(&old_nodevec);

        let mut new_nodevec = Vec::with_capacity(old_nodevec.len().max(16));
        let mut id_path_stack: Vec<String> = Vec::new();
        reconcile_node(
            &root_value,
            None,
            &mut id_path_stack,
            &mut new_nodevec,
            &mut old_nodevec,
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
            if !bundle.nodevec.is_empty() {
                bundle.nodevec[0]
                    .gizmo_node
                    .update(&bundle.nodevec, 0);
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
        let bundle = match &self.current {
            Some(b) => b,
            None => return false,
        };
        if bundle.nodevec.is_empty() {
            return false;
        }

        // Root's find_grab recurses into children via the enum dispatch.
        let grabbed_id = bundle.nodevec[0]
            .gizmo_node
            .find_grab(&bundle.nodevec, 0, point);

        if let Some(grabbed) = grabbed_id {
            // Walk up to the root, collecting ancestor indices.
            let mut path = vec![grabbed];
            let mut parent = bundle.nodevec[grabbed].parent_index;
            while let Some(p) = parent {
                path.push(p);
                parent = bundle.nodevec[p].parent_index;
            }
            path.reverse();
            // Only accept the grab if the path reaches the root (guards
            // against dangling/orphaned nodes).
            if !path.is_empty() && path[0] == 0 {
                self.grab_path = path;
                return true;
            }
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
        let mut local_pt = point;
        for &id in &self.grab_path {
            let rect = &bundle.nodevec[id].rect;
            local_pt = skia_safe::Point::new(local_pt.x - rect.left(), local_pt.y - rect.top());
        }
        if let Some(&grabbed_id) = self.grab_path.last() {
            bundle.nodevec[grabbed_id]
                .gizmo_node
                .grab_moved(&bundle.nodevec, grabbed_id, local_pt);
        }
    }

    /// Cancel the current grab without firing any decision. Used when an
    /// ambiguous touch gesture becomes a scroll rather than a tap; the
    /// grabbed gizmo gets its state rolled back (buttons fade out) and the
    /// grab path is cleared. No-op if there is no active grab.
    pub fn cancel_grab(&mut self) {
        if let Some(&id) = self.grab_path.last() {
            if let Some(bundle) = &self.current {
                bundle.nodevec[id].gizmo_node.cancel_grab();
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
                let fired = bundle.nodevec[id].gizmo_node.ungrab();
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
        match &bundle.nodevec[idx].gizmo_node {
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
        let a_save = bundle.nodevec[a_col].child_indices[0];
        let b_save = bundle.nodevec[b_col].child_indices[0];
        let a_ptr_1 = match &bundle.nodevec[a_save].gizmo_node {
            Gizmo::Button(rc) => Rc::as_ptr(rc) as usize,
            _ => panic!("expected button"),
        };
        let b_ptr_1 = match &bundle.nodevec[b_save].gizmo_node {
            Gizmo::Button(rc) => Rc::as_ptr(rc) as usize,
            _ => panic!("expected button"),
        };
        assert_ne!(a_ptr_1, b_ptr_1, "distinct scopes produce distinct rcs");

        engine.execute(None).unwrap();
        let bundle = engine.bundle().unwrap();
        let a_col = bundle.find_node_by_id("a").unwrap();
        let b_col = bundle.find_node_by_id("b").unwrap();
        let a_save = bundle.nodevec[a_col].child_indices[0];
        let b_save = bundle.nodevec[b_col].child_indices[0];
        let a_ptr_2 = match &bundle.nodevec[a_save].gizmo_node {
            Gizmo::Button(rc) => Rc::as_ptr(rc) as usize,
            _ => panic!("expected button"),
        };
        let b_ptr_2 = match &bundle.nodevec[b_save].gizmo_node {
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
        let n1 = engine.bundle().unwrap().nodevec.len();
        assert_eq!(n1, 3, "column + two buttons");
        engine.execute(None).unwrap();
        let n2 = engine.bundle().unwrap().nodevec.len();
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
        assert_eq!(bundle.nodevec[idx].gizmo_node.type_str(), "button_gizmo");

        // Flip the global and re-execute.
        engine
            .lua
            .globals()
            .set("_type_flip", true)
            .unwrap();
        engine.execute(None).unwrap();
        let bundle = engine.bundle().unwrap();
        let idx = bundle.find_node_by_id("x").unwrap();
        assert_eq!(bundle.nodevec[idx].gizmo_node.type_str(), "label_gizmo");
    }
}
