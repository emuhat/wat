use crate::base::{ColorsConfigItem, ConfigItem, FontConfigItem, PackConfigItem, PropType, Resources};
use crate::bundle::WatBundle;
use crate::gizmo::Gizmo;
use crate::node::WatNode;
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

    // Create the node
    let new_index = nodevec.len();
    let new_node = WatNode::from_parsed(&props_map, gizmo_node, parent_index, resources);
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

/// Parse a Lua file and return a WatBundle.
pub fn parse(path: &str) -> Result<WatBundle, anyhow::Error> {
    let lua = Lua::new();

    // Register builder functions
    let builders = [
        "frame", "button", "slider", "label", "list", "image",
        "linear_gradient", "switcher", "wat",
    ];
    for name in &builders {
        let typ = if *name == "wat" {
            "wat".to_string()
        } else {
            format!("{name}_gizmo")
        };
        let func = lua.create_function(move |_, tbl: LuaTable| {
            tbl.set("_type", typ.clone())?;
            Ok(tbl)
        }).map_err(lua_err)?;
        lua.globals().set(*name, func).map_err(lua_err)?;
    }

    // Set package.path for require()
    if let Some(dir) = std::path::Path::new(path).parent() {
        let pattern = dir.join("?.lua").to_string_lossy().to_string();
        lua.load(format!("package.path = '{pattern};' .. package.path"))
            .exec()
            .map_err(lua_err)?;
    }

    let source = std::fs::read_to_string(path)?;
    let result: LuaValue = lua.load(&source).set_name(path).eval().map_err(lua_err)?;

    let root_tbl = match &result {
        LuaValue::Table(t) => t,
        _ => return Err(anyhow::anyhow!("Lua file must return a table")),
    };

    let typ: String = root_tbl.get("_type")
        .map_err(|_| anyhow::anyhow!("Root table must be a wat {{ }} call"))?;
    if typ != "wat" {
        return Err(anyhow::anyhow!("Root must be wat {{ }}, got {}", typ));
    }

    // Build resources from config sections
    let resources = build_resources(root_tbl)
        .map_err(|e| anyhow::anyhow!("Failed to build resources: {e}"))?;

    // Build the node tree from child gizmos
    let mut nodevec = Vec::new();
    let children = collect_children(root_tbl);

    if children.is_empty() {
        return Err(anyhow::anyhow!("wat root has no child gizmos"));
    }

    // Build the first child as root (matching the DSL behavior)
    let root_child = &children[0];
    build_node(&mut nodevec, root_child, &resources, None)
        .ok_or_else(|| anyhow::anyhow!("Failed to build root gizmo node"))?;

    Ok(WatBundle::new(nodevec, resources))
}
