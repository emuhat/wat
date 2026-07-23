use crate::helpers::transition::Transition;
use skia_safe::{Color, Contains, Paint, RRect, Rect};
use std::time::Instant;

pub const PRESSED_ANIMATION_DURATION: f32 = 0.25;

/// Shared press/animation state used by both ButtonGizmo and FrameGizmo.
/// Owns the on_pressed callback, long-press logic, press/transition state,
/// and can render a press-flash overlay over any rect.
pub struct Pressable {
    pub pressed: bool,
    pub transition: Option<Transition>,
    on_pressed: Option<Box<dyn FnMut()>>,
    on_long_press: Option<Box<dyn FnMut()>>,
    long_press_secs: f32,
    pressed_at: Option<Instant>,
    long_press_fired: bool,
}

impl Pressable {
    pub fn new() -> Self {
        Self {
            pressed: false,
            transition: None,
            on_pressed: None,
            on_long_press: None,
            long_press_secs: 0.5,
            pressed_at: None,
            long_press_fired: false,
        }
    }

    pub fn has_handler(&self) -> bool {
        self.on_pressed.is_some()
    }

    pub fn set_on_pressed<F: FnMut() + 'static>(&mut self, f: F) {
        self.on_pressed = Some(Box::new(f));
    }

    pub fn set_on_long_press<F: FnMut() + 'static>(&mut self, secs: f32, f: F) {
        self.long_press_secs = secs;
        self.on_long_press = Some(Box::new(f));
    }

    pub fn find_grab(&mut self, myid: usize) -> Option<usize> {
        self.pressed = !self.pressed;
        self.transition = Some(Transition::new(true, PRESSED_ANIMATION_DURATION));
        if self.pressed {
            self.pressed_at = Some(Instant::now());
            self.long_press_fired = false;
        } else {
            self.pressed_at = None;
        }
        Some(myid)
    }

    /// Returns true when the release constitutes a real click (pressed, no long-press consumed).
    pub fn ungrab(&mut self) -> bool {
        let fire_click = self.pressed && !self.long_press_fired;
        if fire_click {
            if let Some(cb) = &mut self.on_pressed {
                cb();
            }
        }
        self.transition = if self.pressed {
            Some(Transition::new(false, PRESSED_ANIMATION_DURATION))
        } else {
            None
        };
        self.pressed = false;
        self.pressed_at = None;
        self.long_press_fired = false;
        fire_click
    }

    pub fn cancel_grab(&mut self) {
        if self.pressed {
            self.transition = Some(Transition::new(false, PRESSED_ANIMATION_DURATION));
        } else {
            self.transition = None;
        }
        self.pressed = false;
        self.pressed_at = None;
        self.long_press_fired = false;
    }

    /// `rect` is in the same local coordinate space as `pt` (button top-left = origin).
    /// Only rect.width/height are used; left/top are ignored because pt arrives
    /// pre-transformed to the gizmo's own local space.
    pub fn grab_moved_with_rect(&mut self, rect: &Rect, pt: skia_safe::Point) {
        let margin = 20.0;
        let expanded_rect = Rect::from_xywh(
            -margin,
            -margin,
            rect.width() + margin * 2.0,
            rect.height() + margin * 2.0,
        );
        let now_pressed = expanded_rect.contains(pt);
        if now_pressed && !self.pressed {
            self.pressed_at = Some(Instant::now());
            self.long_press_fired = false;
        } else if !now_pressed {
            self.pressed_at = None;
        }
        self.pressed = now_pressed;
    }

    /// Still owes frames: a press flash is animating, or the finger is down
    /// and a long-press timer is waiting to fire.
    pub fn is_animating(&self) -> bool {
        self.transition.is_some() || (self.pressed && self.on_long_press.is_some())
    }

    pub fn update(&mut self) {
        let mut done = false;
        if let Some(transition) = &mut self.transition {
            transition.update();
            done = transition.done;
        }
        if done {
            self.transition = None;
        }

        if self.pressed && !self.long_press_fired && self.on_long_press.is_some() {
            if let Some(at) = self.pressed_at {
                if at.elapsed().as_secs_f32() >= self.long_press_secs {
                    self.long_press_fired = true;
                    if let Some(cb) = self.on_long_press.as_mut() {
                        cb();
                    }
                }
            }
        }
    }

    /// Draw a press-flash overlay at the current transition value.
    /// `rect` is in the canvas's current coordinate space.
    /// `corner_radius` = 0 draws a plain rect; > 0 draws a rounded rect.
    /// `pressed_color` is the pre-resolved ARGB color whose alpha is modulated
    /// by the transition.
    pub fn render_overlay(
        &self,
        canvas: &skia_safe::canvas::Canvas,
        rect: &Rect,
        corner_radius: f32,
        pressed_color: Color,
    ) {
        let base_alpha = pressed_color.a();
        let alpha = if let Some(transition) = &self.transition {
            ((transition.value() * base_alpha as f32).round() as u8).min(base_alpha)
        } else if self.pressed {
            base_alpha
        } else {
            return;
        };
        if alpha == 0 {
            return;
        }
        let color = Color::from_argb(alpha, pressed_color.r(), pressed_color.g(), pressed_color.b());
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(color);
        if corner_radius > 0.0 {
            canvas.draw_rrect(RRect::new_rect_xy(rect, corner_radius, corner_radius), &paint);
        } else {
            canvas.draw_rect(rect, &paint);
        }
    }
}
