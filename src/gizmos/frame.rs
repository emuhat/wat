use crate::base::PropType;
use crate::base::Resources;
use crate::color::{roles, WatColor};
use crate::helpers::pressable::Pressable;
use crate::node::WatNode;
use crate::parse_helpers;
use skia_safe::{Color, Rect};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

fn f32_to_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Slack added to a computed layer bound, in px. Node rects describe layout,
/// not ink: drop shadows, icon glows and antialiased strokes all paint a
/// little outside the rect that produced them. This is sized to cover the
/// largest of those in the gizmo set (the album-art shadow, sigma 10, which
/// reaches ~3 sigma).
const LAYER_BLEED: f32 = 32.0;

/// Snap a layer bound outward to whole pixels.
///
/// A `save_layer` with fractional bounds gives the offscreen a fractional
/// origin, which shifts the sampling phase of everything drawn into it — icon
/// images and glyph edges come out a shade different from the same content
/// drawn into a clip-sized (pixel-aligned) layer. Rounding out keeps the layer
/// origin on the pixel grid, which is the best we can do from here — the CTM
/// translation it's combined with may still be fractional.
pub(crate) fn whole_pixels(rect: Rect) -> Rect {
    Rect::from_ltrb(
        rect.left().floor(),
        rect.top().floor(),
        rect.right().ceil(),
        rect.bottom().ceil(),
    )
}

/// Union of `idx`'s rect with every visible descendant's, expressed in the
/// coordinate space `idx`'s own rect lives in (i.e. its parent's).
///
/// Children are positioned relative to their parent and are *not* clipped to
/// it, so a child may stick out — the noise-slot icon sits at y = -8, above
/// its frame. Walking the subtree is what makes the layer bound safe.
fn subtree_bounds(nodevec: &Vec<WatNode>, idx: usize) -> Rect {
    let node = &nodevec[idx];
    let mut bounds = node.rect;
    let (dx, dy) = (node.rect.left(), node.rect.top());
    for &cindex in &node.child_indices {
        if nodevec[cindex].hidden.get() {
            continue;
        }
        let child = subtree_bounds(nodevec, cindex);
        bounds.join(Rect::from_ltrb(
            child.left() + dx,
            child.top() + dy,
            child.right() + dx,
            child.bottom() + dy,
        ));
    }
    bounds
}

/// How a frame shows its press feedback.
#[derive(PartialEq)]
enum PressStyle {
    /// Flash the whole area, under the children. The default, and right for a
    /// frame whose content doesn't cover it.
    Fill,
    /// Stroke the outline, over the children. What a frame with an opaque
    /// child needs — a fill there is simply painted over by that child.
    Border,
}

pub struct FrameGizmo {
    pub alpha: Option<f32>,
    pub enabled: bool,
    pressed_color: WatColor,
    corner_radius: f32,
    press_style: PressStyle,
    press_border_width: f32,
    pub pressable: Pressable,
}

impl FrameGizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let me = &nodevec[myid];
        let rect = &me.rect;

        // A fully transparent frame contributes nothing — don't build a layer
        // and don't walk the subtree. (The noise page keeps six slots parked
        // at alpha 0.0, so this is a real saving, not a corner case.)
        if self.alpha.is_some_and(|a| a <= 0.0) {
            return;
        }

        // A layer is only needed to composite the subtree *as a group* at a
        // partial alpha. At alpha 1.0 the group composite is identical to
        // drawing the children straight onto the canvas, so the offscreen is
        // pure cost — and callers do leave frames sitting at Some(1.0)
        // indefinitely (a populated noise slot does exactly that), which
        // otherwise means a full-screen offscreen every frame, forever.
        let needs_layer = self.alpha.is_some_and(|a| a < 1.0);

        // Bound the layer to what this frame can actually paint. `None` asks
        // Skia for a layer the size of the current clip — a full-screen
        // offscreen for every frame that happens to be mid-fade, which the
        // Pi's GPU pays for in both allocation and bandwidth.
        //
        // This clips nothing (see `subtree_bounds`), but it does shift the
        // antialiasing of glyphs and icons inside the layer by up to 30/255 on
        // edge pixels, because Skia rounds the layer's device bounds out and
        // the offscreen no longer shares the clip's subpixel phase. No geometry
        // moves, and it only applies while a fade is actually running.
        if needs_layer {
            let bounds = subtree_bounds(nodevec, myid).with_outset((LAYER_BLEED, LAYER_BLEED));
            canvas.save_layer_alpha(whole_pixels(bounds), f32_to_u8(self.alpha.unwrap()) as u32);
        }
        me.render_bg(canvas, &resources);

        canvas.save();
        canvas.translate((rect.left(), rect.top()));

        // Press-flash overlay sits between the frame's own background
        // (render_bg / background_gradient) and its children, so content
        // (text, icons, images) remains fully visible on top of the flash.
        let shows_press = self.pressable.has_handler() || self.pressable.transition.is_some();
        let local_rect = Rect::from_xywh(0.0, 0.0, rect.width(), rect.height());
        if shows_press && self.press_style == PressStyle::Fill {
            let pressed_color = self.pressed_color.resolve(resources);
            self.pressable.render_overlay(canvas, &local_rect, self.corner_radius, pressed_color);
        }

        for cindex in &me.child_indices {
            nodevec[*cindex]
                .gizmo_node
                .render(&nodevec, *cindex, canvas, resources);
        }

        // The border style has to come after the children: a frame picks it
        // precisely because something opaque inside it would otherwise cover
        // the flash.
        if shows_press && self.press_style == PressStyle::Border {
            let pressed_color = self.pressed_color.resolve(resources);
            self.pressable.render_outline_overlay(
                canvas,
                &local_rect,
                self.corner_radius,
                pressed_color,
                self.press_border_width,
            );
        }

        canvas.restore();

        if needs_layer {
            canvas.restore();
        }
    }

    pub fn is_animating(&self) -> bool {
        self.pressable.is_animating()
    }

    pub fn update(&mut self, nodevec: &Vec<WatNode>, myid: usize) {
        self.pressable.update();

        let me = &nodevec[myid];
        for cindex in &me.child_indices {
            let cnode = &nodevec[*cindex];
            cnode.gizmo_node.update(nodevec, *cindex);
        }
    }

    pub fn find_grab(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        pt: skia_safe::Point,
    ) -> Option<usize> {
        let me = &nodevec[myid];

        // Don't allow grabbing of translucent objects
        if self.alpha.is_some() && self.alpha.unwrap() < 1.0 {
            return None;
        }

        // Iterate children in REVERSE order so the last-rendered (topmost,
        // visually on top) child is tested first.
        for child_node_index in me.child_indices.iter().rev() {
            let child = &nodevec[*child_node_index];

            if let Some(xf_point) = child.check_and_transform_point(pt) {
                let maybe_grabbed =
                    child
                        .gizmo_node
                        .find_grab(nodevec, *child_node_index, xf_point);
                if maybe_grabbed.is_some() {
                    return maybe_grabbed;
                }
            }
        }

        // If this frame has a tap handler and no child claimed the grab,
        // claim it and start the press animation.
        if self.enabled && self.pressable.has_handler() {
            return self.pressable.find_grab(myid);
        }

        None
    }

    pub fn ungrab(&mut self) {
        self.pressable.ungrab();
    }

    pub fn cancel_grab(&mut self) {
        self.pressable.cancel_grab();
    }

    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, pt: skia_safe::Point) {
        self.pressable.grab_moved_with_rect(&nodevec[myid].rect, pt);
    }

    pub fn set_on_pressed<F>(&mut self, f: F)
    where
        F: FnMut() + 'static,
    {
        self.pressable.set_on_pressed(f);
    }

    /// Wire a long-press handler. `secs` is how long the frame must be held
    /// before `f` fires (once per press). Holding past the threshold
    /// suppresses the normal click on release.
    pub fn set_on_long_press<F>(&mut self, secs: f32, f: F)
    where
        F: FnMut() + 'static,
    {
        self.pressable.set_on_long_press(secs, f);
    }

    /// Override the press-flash colour set in Lua. A fully transparent colour
    /// is how a frame takes the grab but paints nothing — the same thing
    /// `pressed_color = "#00000000"` says at the markup level, for the cases
    /// where only the host knows whether the affordance should be there.
    pub fn set_pressed_color(&mut self, color: WatColor) {
        self.pressed_color = color;
    }
}

impl FrameGizmo {
    fn new_empty() -> Self {
        Self {
            alpha: None,
            enabled: true,
            pressed_color: WatColor::from(Color::from_argb(0, 0, 0, 0)),
            corner_radius: 0.0,
            press_style: PressStyle::Fill,
            press_border_width: 3.0,
            pressable: Pressable::new(),
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &crate::base::Resources,
    ) {
        self.alpha = parse_helpers::get_f32_prop(props, "alpha");
        self.pressed_color = parse_helpers::get_color_prop(props, "pressed_color", resources)
            .unwrap_or_else(|| {
                // Optional lookup with a transparent fallback. The loud
                // `from_name` used to be here, which returns colour index 0 for
                // a palette that does not define this name — a real colour,
                // painted as a press tint, plus an error line every parse.
                // Drawing nothing is the correct failure.
                WatColor::themed(
                    roles::ACCENT_PRESSED,
                    Color::from_argb(0, 0, 0, 0),
                    resources,
                )
            });
        self.corner_radius = parse_helpers::get_f32_prop(props, "corner_radius").unwrap_or(0.0);
        self.press_style = match parse_helpers::get_string_prop(props, "press_style").as_deref() {
            Some("border") => PressStyle::Border,
            _ => PressStyle::Fill,
        };
        self.press_border_width =
            parse_helpers::get_f32_prop(props, "press_border_width").unwrap_or(3.0);
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &crate::base::Resources,
    ) -> Rc<RefCell<FrameGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }
}
