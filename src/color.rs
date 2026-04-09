use crate::base::Resources;

#[derive(Copy, Clone)]
enum ColorType {
    Inline(skia_safe::Color),
    Indexed(usize),
}

#[derive(Copy, Clone)]
pub struct WatColor {
    color: ColorType,
}

impl WatColor {
    pub fn from(color: skia_safe::Color) -> WatColor {
        WatColor {
            color: ColorType::Inline(color),
        }
    }

    pub fn from_name(name: String, resources: &Resources) -> WatColor {
        WatColor {
            color: ColorType::Indexed(resources.index_from_color_key(name)),
        }
    }

    pub fn resolve(&self, resources: &Resources) -> skia_safe::Color {
        match self.color {
            ColorType::Inline(color) => color,
            ColorType::Indexed(index) => resources.get_color_from_index(index),
        }
    }
}
