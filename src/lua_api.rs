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
fn collect_children(tbl: &LuaTable) -> Vec<LuaValue> {
    let mut children = Vec::new();
    let len = tbl.raw_len();
    for i in 1..=len {
        if let Ok(val) = tbl.raw_get::<LuaValue>(i) {
            if let LuaValue::Table(ref child_tbl) = val {
                // Only collect tables that have _type (are gizmo nodes)
                if child_tbl.get::<LuaValue>("_type").ok().is_some() {
                    children.push(val);
                }
            }
        }
    }
    children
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
    ("slider", "slider_gizmo"),
    ("label", "label_gizmo"),
    ("list", "list_gizmo"),
    ("image", "image_gizmo"),
    ("linear_gradient", "linear_gradient_gizmo"),
    ("switcher", "switcher_gizmo"),
    ("graph", "graph_gizmo"),
    ("rect", "rect_gizmo"),
    ("text", "simple_text_gizmo"),
    ("simple_text", "simple_text_gizmo"),
    ("tab_bar", "tab_bar_gizmo"),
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
/// Keeps the VM alive so scripts can be re-executed with new data.
pub struct LuaEngine {
    lua: Lua,
    compiled_func: LuaFunction,
    layout_path: String,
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
        })
    }

    /// Execute the layout script with optional data injected as the `data` global.
    pub fn execute(&self, data: Option<&serde_json::Value>) -> Result<WatBundle, anyhow::Error> {
        if let Some(data) = data {
            let data_table = json_to_lua(&self.lua, data).map_err(lua_err)?;
            self.lua.globals().set("data", data_table).map_err(lua_err)?;
        }

        let result: LuaValue = self.compiled_func.call(()).map_err(lua_err)?;

        // Run the modal finalizer: consults `data._modals` and appends the
        // top-of-stack modal's registered template to the result.
        let finalize: LuaFunction = self.lua.globals().get("_wat_finalize").map_err(lua_err)?;
        let result: LuaValue = finalize.call(result).map_err(lua_err)?;

        bundle_from_lua_result(&result)
    }

    /// Re-read and recompile the Lua file from disk (hot reload).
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
