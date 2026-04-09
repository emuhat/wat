use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use std::collections::HashMap;

fn clean_quoted_string(s: &str) -> String {
    let trimmed = s
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(s);
    trimmed.replace(r#"\""#, r#"""#)
}

pub fn get_skia_color_prop(
    props: &HashMap<String, PropType>,
    propname: &str,
) -> Option<skia_safe::Color> {
    let mut rcolor: Option<skia_safe::Color> = None;
    if let Some(value) = props.get(propname) {
        if let PropType::Color(color) = *value {
            rcolor = Some(color);
        }
    }
    rcolor
}

pub fn get_color_prop(
    props: &HashMap<String, PropType>,
    propname: &str,
    resources: &Resources,
) -> Option<WatColor> {
    let mut rcolor: Option<WatColor> = None;
    if let Some(value) = props.get(propname) {
        if let PropType::Color(color) = *value {
            rcolor = Some(WatColor::from(color));
        } else if let Some(PropType::Value(text)) = props.get(propname) {
            // println!("color name {}", text);
            rcolor = Some(WatColor::from_name(text.to_string(), &resources));
        }
    }
    rcolor
}

pub fn get_string_prop(props: &HashMap<String, PropType>, propname: &str) -> Option<String> {
    if let Some(PropType::Value(text)) = props.get(propname) {
        Some(clean_quoted_string(&text))
    } else {
        None
    }
}

pub fn get_bool_prop(props: &HashMap<String, PropType>, propname: &str) -> Option<bool> {
    if let Some(PropType::Value(text)) = props.get(propname) {
        if text == "true" {
            Some(true)
        } else if text == "false" {
            Some(false)
        } else {
            None
        }
    } else {
        None
    }
}

pub fn get_f32_prop(props: &HashMap<String, PropType>, propname: &str) -> Option<f32> {
    if let Some(PropType::Value(text)) = props.get(propname) {
        if let Ok(parsed) = text.parse::<f32>() {
            Some(parsed)
        } else {
            None
        }
    } else {
        None
    }
}

pub fn get_usize_prop(props: &HashMap<String, PropType>, propname: &str) -> Option<usize> {
    if let Some(PropType::Value(text)) = props.get(propname) {
        if let Ok(parsed) = text.parse::<usize>() {
            Some(parsed)
        } else {
            None
        }
    } else {
        None
    }
}

pub fn get_rect_prop(props: &HashMap<String, PropType>) -> Option<skia_safe::Rect> {
    if let Some(value) = props.get("rect") {
        if let PropType::ValueList(vlist) = value {
            if vlist.len() == 4 {
                let x: f32 = vlist[0].parse::<f32>().unwrap_or(0.0);
                let y: f32 = vlist[1].parse::<f32>().unwrap_or(0.0);
                let w: f32 = vlist[2].parse::<f32>().unwrap_or(0.0);
                let h: f32 = vlist[3].parse::<f32>().unwrap_or(0.0);

                return Some(skia_safe::Rect::from_xywh(x, y, w, h));
            }
        }
    }

    None
}

pub fn get_point_prop(
    props: &HashMap<String, PropType>,
    propname: &str,
) -> Option<skia_safe::Point> {
    if let Some(value) = props.get(propname) {
        if let PropType::ValueList(vlist) = value {
            if vlist.len() == 2 {
                let x: f32 = vlist[0].parse::<f32>().unwrap_or(0.0);
                let y: f32 = vlist[1].parse::<f32>().unwrap_or(0.0);
                return Some(skia_safe::Point::new(x, y));
            }
        }
    }

    None
}
