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

#[derive(Clone, PartialEq)]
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
    /// This font's own fallback chain, overriding the global `font_fallbacks`.
    /// Worth overriding per font because the chain has no notion of weight: a
    /// bold UI role wants a bold fallback face, and a single global chain would
    /// give every script the weight of whichever face happens to be listed
    /// first.
    fallback_files: Option<Vec<String>>,
}

impl FontConfigItem {
    pub fn from_parsed(props: &HashMap<String, PropType>) -> Self {
        Self {
            id: get_string_prop(props, "id"),
            font_file: get_string_prop(props, "font_file"),
            font_size: get_f32_prop(props, "font_size"),
            fallback_files: match props.get("fallback") {
                Some(PropType::ValueList(files)) => Some(files.clone()),
                _ => None,
            },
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

    pub fn color_map(&self) -> &HashMap<String, skia_safe::Color> {
        &self.color_map
    }
}

/// A set of alternate palettes, each a complete `colors` table under a name.
/// Ordered as authored (Lua array order, not `pairs()`), so a host cycling
/// through them gets the sequence the author chose rather than a random one.
pub struct PalettesConfigItem {
    pub palettes: Vec<(String, ColorsConfigItem)>,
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
    /// Ordered font files consulted for codepoints the chosen font can't draw.
    /// See `helpers::text_cache` for how the chain is applied.
    FontFallbacks(Vec<String>),
    Colors(ColorsConfigItem),
    Palettes(PalettesConfigItem),
    Pack(PackConfigItem),
}

pub struct Resources {
    font_name_map: HashMap<String, usize>,
    fonts: Vec<skia_safe::Font>,
    color_name_map: HashMap<String, usize>,
    colors: Vec<skia_safe::Color>,
    /// Alternate palettes, each pre-flattened into the *same* index order as
    /// `colors` — so switching is a whole-vector assignment and every color
    /// index a gizmo baked at parse time stays correct by construction.
    palettes: HashMap<String, Vec<skia_safe::Color>>,
    /// Palette names in authored order, for cycling.
    palette_names: Vec<String>,
    active_palette: Option<String>,
    pub pack_map: HashMap<String, HashMap<String, PropType>>,
    /// Interior-mutable so `&Resources` consumers (render_cell, etc.) can
    /// still drive loads. The `Rc` is cheap to clone into closures; the
    /// cache itself is single-threaded (render is on one thread).
    pub svg_cache: std::rc::Rc<std::cell::RefCell<crate::helpers::svg_cache::SvgCache>>,
    /// Shaped-text cache shared by every text-drawing gizmo. Interior-mutable
    /// for the same reason as `svg_cache`: render sees `&Resources`.
    pub text_cache: std::rc::Rc<std::cell::RefCell<crate::helpers::text_cache::TextCache>>,
    /// Typefaces the text cache consults, in order, for codepoints the chosen
    /// font can't draw. Held here (not only inside the cache) so a hot reload
    /// can re-install the freshly-parsed chains onto the adopted cache.
    fallbacks: crate::helpers::text_cache::Fallbacks,
}

impl Resources {
    /// Adopt another `Resources`' decoded-asset caches (SVG pictures, shaped
    /// text). A hot reload builds a fresh `Resources` from the edited Lua;
    /// carrying these `Rc<RefCell<..>>` caches over means icons and glyphs
    /// don't cold-start on the first post-reload frame.
    pub fn adopt_caches(&mut self, other: &Resources) {
        self.svg_cache = other.svg_cache.clone();
        self.text_cache = other.text_cache.clone();

        // The adopted cache was populated under the *old* file's fallback
        // chains, which aren't part of the cache key. Re-installing ours drops
        // the shaped entries if and only if the chains actually changed.
        self.text_cache
            .borrow_mut()
            .set_fallbacks(self.fallbacks.clone());

        // Carry the palette selection across too. A reload rebuilds from the
        // file, whose `colors` table is whichever palette the author made the
        // default — so without this, editing the Lua while previewing an
        // alternate palette would silently throw you back to the default one.
        if let Some(name) = other.active_palette() {
            let name = name.to_string();
            if !self.set_palette(&name) {
                println!("palette '{}' no longer exists after reload; using the file default", name);
            }
        }
    }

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

    /// Look up a colour name without complaining when it is absent.
    ///
    /// Use this — never [`index_from_color_key`](Self::index_from_color_key) —
    /// for a name the caller is only *hoping* exists, such as a widget default
    /// probing the host palette for a conventional role. The loud version
    /// returns index 0 for an unknown key, which is a real colour, so an
    /// optional lookup done through it silently paints with whatever sorts
    /// first instead of falling through to the caller's fallback.
    pub fn try_index_from_color_key(&self, key: &str) -> Option<usize> {
        self.color_name_map.get(key).copied()
    }

    pub fn get_color_from_index(&self, index: usize) -> skia_safe::Color {
        self.colors[index]
    }

    /// Alternate palette names, in the order the Lua declared them.
    pub fn palette_names(&self) -> &[String] {
        &self.palette_names
    }

    /// The palette [`set_palette`](Self::set_palette) last switched to, or
    /// `None` if the file's own `colors` table is still in force.
    pub fn active_palette(&self) -> Option<&str> {
        self.active_palette.as_deref()
    }

    /// Swap the whole colour table for the named palette. Returns false (and
    /// changes nothing) if the name is unknown.
    ///
    /// This is a plain vector assignment: every palette was flattened into the
    /// same index order at parse time, so the colour indices gizmos baked when
    /// the tree was built remain valid. Nothing is re-parsed and no gizmo is
    /// touched, which is why runtime state survives a switch untouched — but
    /// it also means the caller owes a redraw.
    pub fn set_palette(&mut self, name: &str) -> bool {
        match self.palettes.get(name) {
            Some(palette) => {
                self.colors = palette.clone();
                self.active_palette = Some(name.to_string());
                true
            }
            None => false,
        }
    }

    /// Blend between two named palettes in Oklab and adopt the result.
    /// Returns false (changing nothing) if either name is unknown.
    ///
    /// Cheap for the same reason [`set_palette`](Self::set_palette) is: every
    /// palette shares one colour-index order, so this is a component-wise walk
    /// over two equal-length vectors and no gizmo is involved. It is fine to
    /// call every frame.
    ///
    /// `active_palette` becomes `None` for any `t` strictly between 0 and 1 —
    /// a blend is not one of the declared palettes, and claiming otherwise
    /// would make a host stepping by name jump from wherever it thinks it is.
    /// The exact endpoints still report their name.
    ///
    /// Blending only makes sense between palettes of the same polarity. Two
    /// that sit on opposite sides of light-and-dark cannot be crossfaded at
    /// all: every foreground/background pair has to swap sides, so the
    /// midpoint is where they meet and the text vanishes. Such a crossing
    /// belongs at a single instant, between a pair authored for it.
    pub fn lerp_palettes(&mut self, from: &str, to: &str, t: f32) -> bool {
        let (Some(a), Some(b)) = (self.palettes.get(from), self.palettes.get(to)) else {
            return false;
        };
        debug_assert_eq!(a.len(), b.len(), "palettes share one index order");

        let t = t.clamp(0.0, 1.0);
        self.colors = a
            .iter()
            .zip(b.iter())
            .map(|(x, y)| crate::oklab::lerp_color(*x, *y, t))
            .collect();
        self.active_palette = if t <= 0.0 {
            Some(from.to_string())
        } else if t >= 1.0 {
            Some(to.to_string())
        } else {
            None
        };
        true
    }

    /// The colour a named palette gives a named key, without switching to it.
    /// `None` if either name is unknown. For tooling that wants to inspect
    /// palettes it is not currently displaying.
    pub fn palette_color(&self, palette: &str, key: &str) -> Option<skia_safe::Color> {
        let index = self.try_index_from_color_key(key)?;
        self.palettes.get(palette).map(|p| p[index])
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

    /// Load an ordered chain of typefaces from font files. A file that can't be
    /// read or parsed costs coverage for one script and is reported, not fatal
    /// — tofu beats refusing to start.
    fn typefaces_from_files(font_mgr: &skia_safe::FontMgr, files: &[String]) -> Vec<skia_safe::Typeface> {
        let mut out = Vec::with_capacity(files.len());
        for file in files {
            match fs::read(file) {
                Ok(data) => match font_mgr.new_from_data(&data, 0) {
                    Some(tf) => out.push(tf),
                    None => println!("ERROR font fallback '{}' is not a font Skia can read", file),
                },
                Err(e) => println!("ERROR font fallback '{}' could not be read: {}", file, e),
            }
        }
        out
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

        // alternate palettes, flattened after the index order is settled
        let mut palette_items = Vec::<(String, ColorsConfigItem)>::new();

        // Collect fonts/colors first, then assign indices in a *deterministic*
        // (name-sorted) order. The configs arrive in Lua `pairs()` order, which
        // is unspecified and varies run to run — so without this sort a given
        // name would land on a different index every parse. That's fatal for
        // hot reload: cached font indices (host-side) and gizmos' baked color
        // indices are only stable across a reload if `name → index` is stable.
        let mut font_pairs: Vec<(String, Font)> = Vec::new();
        let mut color_pairs: Vec<(String, skia_safe::Color)> = Vec::new();
        let mut default_fallbacks = Vec::<skia_safe::Typeface>::new();
        let mut per_font_fallbacks = HashMap::<u32, Vec<skia_safe::Typeface>>::new();

        for config in configs {
            match *config {
                ConfigItem::Font(ref font_config_item) => {
                    if let Some(pair) = Self::font_from_parsed(&font_mgr, font_config_item) {
                        // Keyed by typeface rather than by font name because
                        // that is what the text cache has in hand at shape
                        // time. Two entries naming the same file still get
                        // distinct typefaces — `new_from_data` builds a fresh
                        // one per call — so per-font chains stay independent
                        // even when they share a TTF.
                        if let Some(files) = &font_config_item.fallback_files {
                            per_font_fallbacks.insert(
                                pair.1.typeface().unique_id(),
                                Self::typefaces_from_files(&font_mgr, files),
                            );
                        }
                        font_pairs.push(pair);
                    }
                }

                ConfigItem::Colors(ref colors_config_item) => {
                    for (id_str, color) in &colors_config_item.color_map {
                        color_pairs.push((id_str.clone(), *color));
                    }
                }

                // Taken by value: the palettes are flattened below, once the
                // name → index order is settled, and there is nothing to gain
                // from cloning every colour map to keep the box alive.
                ConfigItem::Palettes(palettes_config_item) => {
                    palette_items.extend(palettes_config_item.palettes);
                }

                ConfigItem::Pack(ref pack_config_item) => {
                    let id = get_string_prop(&pack_config_item.props, "id");
                    if id.is_none() {
                        println!("Pack doesn't have id");
                        continue;
                    }

                    let mut props = pack_config_item.props.clone();
                    props.remove("id");
                    packs.insert(id.unwrap(), props);
                }

                // Kept in declaration order rather than sorted the way fonts
                // and colours are — the chain is a priority list, not a name
                // lookup.
                ConfigItem::FontFallbacks(ref files) => {
                    default_fallbacks = Self::typefaces_from_files(&font_mgr, files);
                }

                ConfigItem::Empty => {}
            }
        }

        font_pairs.sort_by(|a, b| a.0.cmp(&b.0));
        for (id_str, font) in font_pairs {
            if font_name_map.insert(id_str.clone(), fonts.len()).is_some() {
                panic!("Duplicate font key {}", id_str);
            }
            fonts.push(font);
        }

        color_pairs.sort_by(|a, b| a.0.cmp(&b.0));
        for (id_str, color) in color_pairs {
            if color_name_map.insert(id_str.clone(), colors.len()).is_some() {
                panic!("Duplicate color key {}", id_str);
            }
            colors.push(color);
        }

        // Flatten each alternate palette into the index order just fixed
        // above. Starting from a clone of the active palette means a name the
        // alternate forgot degrades to the default colour rather than to
        // index 0 (which is what an unknown *lookup* does) — and the warning
        // names every gap, because a silently wrong colour is the failure mode
        // this whole sort exists to prevent.
        let mut palettes = HashMap::<String, Vec<skia_safe::Color>>::new();
        let mut palette_names = Vec::<String>::new();
        for (name, item) in palette_items {
            let mut palette = colors.clone();
            let mut missing = Vec::<&str>::new();
            for (color_name, index) in &color_name_map {
                match item.color_map().get(color_name) {
                    Some(color) => palette[*index] = *color,
                    None => missing.push(color_name),
                }
            }
            if !missing.is_empty() {
                missing.sort();
                println!(
                    "ERROR palette '{}' is missing {} color(s), falling back to the default for each: {}",
                    name,
                    missing.len(),
                    missing.join(", ")
                );
            }
            let extra: Vec<&str> = item
                .color_map()
                .keys()
                .filter(|k| !color_name_map.contains_key(*k))
                .map(|k| k.as_str())
                .collect();
            if !extra.is_empty() {
                println!(
                    "ERROR palette '{}' defines {} color(s) the default palette does not, so nothing can reference them: {}",
                    name,
                    extra.len(),
                    extra.join(", ")
                );
            }
            if palettes.insert(name.clone(), palette).is_some() {
                panic!("Duplicate palette name {}", name);
            }
            palette_names.push(name);
        }

        // If the `colors` table the file bound is one of the alternates, adopt
        // its name as the active one. Without this the first cycle step starts
        // from the head of the list rather than from what is actually on
        // screen, so pressing "next" could show you the palette you already
        // had. Compared by value because the binding is a Lua reference with
        // no name attached to it.
        let active_palette = palette_names
            .iter()
            .find(|name| palettes.get(*name).is_some_and(|p| *p == colors))
            .cloned();

        let fallbacks = crate::helpers::text_cache::Fallbacks {
            default: default_fallbacks,
            per_font: per_font_fallbacks,
        };

        Self {
            font_name_map: font_name_map,
            fonts: fonts,
            color_name_map: color_name_map,
            colors: colors,
            palettes: palettes,
            palette_names: palette_names,
            active_palette: active_palette,
            pack_map: packs,
            svg_cache: std::rc::Rc::new(std::cell::RefCell::new(
                crate::helpers::svg_cache::SvgCache::new(),
            )),
            text_cache: {
                let cache = crate::helpers::text_cache::TextCache::new();
                let cache = std::rc::Rc::new(std::cell::RefCell::new(cache));
                cache.borrow_mut().set_fallbacks(fallbacks.clone());
                cache
            },
            fallbacks,
        }
    }
}
