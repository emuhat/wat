use crate::base::PropType;
use crate::base::Resources;
use crate::color::{roles, WatColor};
use crate::node::WatNode;
use crate::parse_helpers;
use crate::parse_helpers::get_string_prop;
use skia_safe::{Color, Contains, Paint, PaintStyle, Path, Point, RRect, Rect};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// A labelled checkbox. The whole rect is one tappable surface: a press
/// anywhere within it (released while still on the surface) toggles `checked`
/// and fires `on_toggled`. A rounded box is drawn on the left with the label
/// to its right.
pub struct CheckboxGizmo {
    pub checked: bool,
    pub text: Option<String>,
    text_color: WatColor,
    text_size: f32,
    font_index: Option<usize>,
    /// Box outline, and its fill when checked.
    box_color: WatColor,
    /// The checkmark stroke drawn over the filled box.
    check_color: WatColor,
    /// Transient press state (for the tap highlight). Set in `find_grab`,
    /// cleared when the finger drifts off or on release/cancel.
    pressed: bool,
    /// Gate so the Lua `checked = ...` prop seeds the initial state only on
    /// first apply — later user toggles survive hot-reload reconciliation.
    initialized: bool,
    on_toggled: Option<Box<dyn FnMut(bool)>>,
}

impl CheckboxGizmo {
    fn new_empty() -> Self {
        Self {
            checked: false,
            text: None,
            text_color: WatColor::from(Color::BLACK),
            text_size: 24.0,
            font_index: None,
            box_color: WatColor::from(Color::from_argb(255, 90, 90, 90)),
            check_color: WatColor::from(Color::WHITE),
            pressed: false,
            initialized: false,
            on_toggled: None,
        }
    }

    /// Apply immutable prop fields. Preserves runtime state: `checked`,
    /// `pressed`, `on_toggled`. The `checked` prop seeds the initial value
    /// only once (guarded by `initialized`).
    /// The label ink. Exposed for tests and for hosts matching sibling text.
    pub fn text_color(&self) -> WatColor {
        self.text_color
    }

    pub fn apply_props(&mut self, props: &HashMap<String, PropType>, resources: &Resources) {
        if !self.initialized {
            self.checked = parse_helpers::get_bool_prop(props, "checked").unwrap_or(false);
            self.initialized = true;
        }

        self.text = get_string_prop(props, "text");
        self.text_color = parse_helpers::get_color_prop(props, "text_color", resources)
            .unwrap_or_else(|| WatColor::themed(roles::INK, Color::BLACK, resources));
        self.text_size = parse_helpers::get_f32_prop(props, "text_size").unwrap_or(24.0);
        self.font_index = resources.index_from_font_key(get_string_prop(props, "font"));
        // The box is the checked fill and the unchecked stroke, so it takes the
        // accent; the tick sits on top of that fill and so inverts to the
        // surface, the same relationship `pressed_text_color` has on a list.
        self.box_color = parse_helpers::get_color_prop(props, "box_color", resources)
            .unwrap_or_else(|| {
                WatColor::themed(roles::ACCENT, Color::from_argb(255, 90, 90, 90), resources)
            });
        self.check_color = parse_helpers::get_color_prop(props, "check_color", resources)
            .unwrap_or_else(|| WatColor::themed(roles::SURFACE, Color::WHITE, resources));
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<CheckboxGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }

    pub fn set_on_toggled<F>(&mut self, f: F)
    where
        F: FnMut(bool) + 'static,
    {
        self.on_toggled = Some(Box::new(f));
    }

    pub fn set_checked(&mut self, checked: bool) {
        self.checked = checked;
    }

    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        nodevec[myid].render_bg(canvas, &resources);

        let rect = nodevec[myid].rect;

        // The box: a vertically-centered rounded square on the left.
        let pad = 12.0;
        let box_size = (rect.height() * 0.5).clamp(18.0, 34.0);
        let bx = rect.left() + pad;
        let by = rect.top() + (rect.height() - box_size) / 2.0;
        let box_rect = Rect::from_xywh(bx, by, box_size, box_size);
        let box_rrect = RRect::new_rect_xy(box_rect, 5.0, 5.0);
        let box_color = self.box_color.resolve(&resources);

        if self.checked {
            // Filled box with a checkmark on top.
            let mut fill = Paint::default();
            fill.set_anti_alias(true);
            fill.set_color(box_color);
            canvas.draw_rrect(box_rrect, &fill);

            let mut check = Paint::default();
            check.set_anti_alias(true);
            check.set_color(self.check_color.resolve(&resources));
            check.set_style(PaintStyle::Stroke);
            check.set_stroke_width((box_size * 0.14).max(2.0));
            check.set_stroke_cap(skia_safe::PaintCap::Round);
            check.set_stroke_join(skia_safe::PaintJoin::Round);

            let mut path = Path::new();
            path.move_to(Point::new(bx + box_size * 0.22, by + box_size * 0.52));
            path.line_to(Point::new(bx + box_size * 0.42, by + box_size * 0.72));
            path.line_to(Point::new(bx + box_size * 0.78, by + box_size * 0.30));
            canvas.draw_path(&path, &check);
        } else {
            // Empty box: outline only.
            let mut stroke = Paint::default();
            stroke.set_anti_alias(true);
            stroke.set_color(box_color);
            stroke.set_style(PaintStyle::Stroke);
            stroke.set_stroke_width(2.0);
            canvas.draw_rrect(box_rrect, &stroke);
        }

        // Label: left-aligned to the right of the box, vertically centered.
        // Falls back to the cached default typeface if no `font` was declared.
        if let Some(text) = &self.text {
            let owned_font: Option<skia_safe::Font>;
            let font_ref: &skia_safe::Font = if let Some(font_index) = self.font_index {
                resources.get_font_from_index(font_index)
            } else {
                owned_font = Some(crate::base::default_bold_font(self.text_size));
                owned_font.as_ref().unwrap()
            };

            let mut text_paint = Paint::default();
            text_paint.set_anti_alias(true);
            text_paint.set_color(self.text_color.resolve(&resources));

            let shaped = resources.shape_text(font_ref, text);
            let x = bx + box_size + pad;
            let y = rect.top() + (rect.height() + shaped.bounds.height()) / 2.0;

            if let Some(blob) = &shaped.blob {
                canvas.save();
                canvas.clip_rect(rect, skia_safe::ClipOp::Intersect, true);
                canvas.draw_text_blob(blob, (x, y), &text_paint);
                canvas.restore();
            }
        }
    }

    /// The press tint is drawn straight from `pressed` with no transition, so
    /// nothing here animates on its own — state changes come through
    /// find_grab / ungrab, which damage the tree directly.
    pub fn is_animating(&self) -> bool {
        false
    }

    pub fn find_grab(&mut self, myid: usize) -> Option<usize> {
        self.pressed = true;
        Some(myid)
    }

    /// Keep the press alive only while the finger stays within the surface
    /// (plus a 20px slop margin), mirroring `ButtonGizmo`. `pt` is in the
    /// node's local space.
    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) {
        let rect = &nodevec[myid].rect;
        let margin = 20.0;
        let expanded = Rect::from_xywh(
            -margin,
            -margin,
            rect.width() + margin * 2.0,
            rect.height() + margin * 2.0,
        );
        self.pressed = expanded.contains(pt);
    }

    /// Toggle on release, but only if the press was still on the surface.
    /// Returns whether the toggle fired (a legitimate activation).
    pub fn ungrab(&mut self) -> bool {
        let toggled = self.pressed;
        if toggled {
            self.checked = !self.checked;
            if let Some(cb) = &mut self.on_toggled {
                cb(self.checked);
            }
        }
        self.pressed = false;
        toggled
    }

    pub fn cancel_grab(&mut self) {
        self.pressed = false;
    }
}
