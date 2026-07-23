use crate::parse_helpers::get_f32_prop;
use crate::parse_helpers::get_string_prop;
use skia_safe::Font;
use std::collections::HashMap;
use std::fs;
use std::sync::OnceLock;

/// Process-wide cache of the default system typeface. `legacy_make_typeface`
/// is expensive on Android (it goes through `FontMgr` which does a system
/// font config lookup per call), and gizmos like `SimpleText`, `TabBar`,
/// and `Button` were previously constructing it inside their `render` methods
/// — once per text per frame. Caching it once shrinks their render cost by
/// multiple orders of magnitude on mobile.
pub fn default_bold_typeface() -> &'static skia_safe::Typeface {
    static TYPEFACE: OnceLock<skia_safe::Typeface> = OnceLock::new();
    TYPEFACE.get_or_init(|| {
        let font_mgr = skia_safe::FontMgr::default();
        font_mgr
            .legacy_make_typeface(None, skia_safe::FontStyle::bold())
            .expect("default typeface must be available")
    })
}

/// Build a `Font` at the given size from the cached default typeface.
/// `Font::from_typeface` is cheap — it just wraps the typeface with a size
/// and other metrics.
pub fn default_bold_font(size: f32) -> skia_safe::Font {
    skia_safe::Font::from_typeface(default_bold_typeface(), size)
}

#[derive(Clone)]
pub enum PropType {
    Empty,
    Value(String), // some random value that we'll call a string for now
    ValueList(Vec<String>),
    Color(skia_safe::Color),
}

pub struct FontConfigItem {
    id: Option<String>,
    font_file: Option<String>,
    font_size: Option<f32>,
}

impl FontConfigItem {
    pub fn from_parsed(props: &HashMap<String, PropType>) -> Self {
        Self {
            id: get_string_prop(props, "id"),
            font_file: get_string_prop(props, "font_file"),
            font_size: get_f32_prop(props, "font_size"),
        }
    }
}

pub struct ColorsConfigItem {
    color_map: HashMap<String, skia_safe::Color>,
}

impl ColorsConfigItem {
    pub fn from_parsed(props: &HashMap<String, PropType>) -> Self {
        let mut map = HashMap::<String, skia_safe::Color>::new();

        // collect all literal hex colors
        for (key, value) in props {
            if let PropType::Color(color) = value {
                map.insert(key.to_string(), *color);
            }
        }

        // resolve name references, following chains
        for (key, value) in props {
            if let PropType::Value(name) = value {
                let mut visited = vec![key.to_string()];
                let mut current = name.clone();
                loop {
                    if let Some(color) = map.get(&current) {
                        map.insert(key.to_string(), *color);
                        break;
                    }
                    if visited.contains(&current) {
                        println!("ERROR: color cycle detected: {}", visited.join(" -> "));
                        break;
                    }
                    visited.push(current.clone());
                    match props.get(&current) {
                        Some(PropType::Value(next)) => current = next.clone(),
                        _ => {
                            println!("ERROR: color '{}' references unknown color '{}'", key, current);
                            break;
                        }
                    }
                }
            }
        }

        Self { color_map: map }
    }
}

pub struct PackConfigItem {
    #[allow(dead_code)]
    id: Option<String>,
    props: HashMap<String, PropType>,
}

impl PackConfigItem {
    pub fn from_parsed(props: &HashMap<String, PropType>) -> Self {
        Self {
            id: get_string_prop(props, "id"),
            props: props.clone(),
        }
    }
}

pub enum ConfigItem {
    Empty,
    Font(FontConfigItem),
    Colors(ColorsConfigItem),
    Pack(PackConfigItem),
}

pub struct Resources {
    font_name_map: HashMap<String, usize>,
    fonts: Vec<skia_safe::Font>,
    color_name_map: HashMap<String, usize>,
    colors: Vec<skia_safe::Color>,
    pub pack_map: HashMap<String, HashMap<String, PropType>>,
    /// Interior-mutable so `&Resources` consumers (render_cell, etc.) can
    /// still drive loads. The `Rc` is cheap to clone into closures; the
    /// cache itself is single-threaded (render is on one thread).
    pub svg_cache: std::rc::Rc<std::cell::RefCell<crate::helpers::svg_cache::SvgCache>>,
    /// Shaped-text cache shared by every text-drawing gizmo. Interior-mutable
    /// for the same reason as `svg_cache`: render sees `&Resources`.
    pub text_cache: std::rc::Rc<std::cell::RefCell<crate::helpers::text_cache::TextCache>>,
}

impl Resources {
    pub fn index_from_font_key(&self, key: Option<String>) -> Option<usize> {
        if !key.is_some() {
            return None;
        }

        let key = key.unwrap();
        if let Some(index) = self.font_name_map.get(&key) {
            Some(*index)
        } else {
            println!("ERROR unknown key {}", key);
            Some(0 as usize)
        }
    }

    pub fn index_from_color_key(&self, key: String) -> usize {
        if let Some(index) = self.color_name_map.get(&key) {
            *index
        } else {
            println!("ERROR unknown key {}", key);
            0 as usize
        }
    }

    pub fn get_color_from_index(&self, index: usize) -> skia_safe::Color {
        self.colors[index]
    }

    pub fn get_font_from_index(&self, index: usize) -> &skia_safe::Font {
        &self.fonts[index]
    }

    /// Measure + shape `text` in `font`, via the shared cache. Prefer this
    /// over calling `measure_str` / `TextBlob::from_str` / `draw_str`
    /// directly on the render path — those re-shape on every frame.
    pub fn shape_text(
        &self,
        font: &skia_safe::Font,
        text: &str,
    ) -> std::rc::Rc<crate::helpers::text_cache::ShapedText> {
        self.text_cache.borrow_mut().shape(font, text)
    }

    fn font_from_parsed(
        font_mgr: &skia_safe::FontMgr,
        config: &FontConfigItem,
    ) -> Option<(String, skia_safe::Font)> {
        // early out -- no font file or ID, no nuthin'
        if !config.font_file.is_some() || !config.id.is_some() {
            return None;
        }

        let font_size = config.font_size.unwrap_or(10.0);

        let font_data =
            fs::read(config.font_file.as_ref().unwrap()).expect("Failed to read font file");

        let typeface = font_mgr
            .new_from_data(&font_data, 0)
            .expect("Failed to create typeface from data");
        let font = Font::from_typeface(&typeface, font_size); // 64 px

        Some((config.id.as_ref().unwrap().to_string(), font))
    }

    pub fn from_parsed(configs: Vec<Box<ConfigItem>>) -> Self {
        // font stuff
        let mut fonts = Vec::<skia_safe::Font>::new();
        let mut font_name_map = HashMap::<String, usize>::new();
        let font_mgr = skia_safe::FontMgr::default();

        // color stuff
        let mut colors = Vec::<skia_safe::Color>::new();
        let mut color_name_map = HashMap::<String, usize>::new();

        // pack stuff
        let mut packs = HashMap::<String, HashMap<String, PropType>>::new();

        for config in configs {
            // handle the font config item
            if let ConfigItem::Font(ref font_config_item) = *config {
                if let Some((id_str, font)) = Self::font_from_parsed(&font_mgr, font_config_item) {
                    let key = fonts.len();
                    let result = font_name_map.insert(id_str.clone(), key);
                    if result.is_some() {
                        panic!("Duplicate font key {}", id_str);
                    }

                    fonts.push(font);
                }
            }

            // handle the color config item
            if let ConfigItem::Colors(ref colors_config_item) = *config {
                for (id_str, color) in &colors_config_item.color_map {
                    let key = colors.len();
                    let result = color_name_map.insert(id_str.clone(), key);
                    if result.is_some() {
                        panic!("Duplicate color key {}", id_str);
                    }
                    colors.push(*color);
                }
            }

            if let ConfigItem::Pack(ref pack_config_item) = *config {
                let id = get_string_prop(&pack_config_item.props, "id");
                if id.is_none() {
                    println!("Pack doesn't have id");
                    continue;
                }

                let mut props = pack_config_item.props.clone();
                props.remove("id");
                packs.insert(id.unwrap(), props);
            }
        }

        Self {
            font_name_map: font_name_map,
            fonts: fonts,
            color_name_map: color_name_map,
            colors: colors,
            pack_map: packs,
            svg_cache: std::rc::Rc::new(std::cell::RefCell::new(
                crate::helpers::svg_cache::SvgCache::new(),
            )),
            text_cache: std::rc::Rc::new(std::cell::RefCell::new(
                crate::helpers::text_cache::TextCache::new(),
            )),
        }
    }
}
