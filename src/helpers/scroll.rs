//! Shared scroll / tap-to-select state machine.
//!
//! Owns the finger-down → preselect → select → postselect progression plus
//! grab-scroll and kinetic-scroll. Intentionally knows nothing about rows,
//! cells, headers, or stacks — callers do their own hit testing and pass in
//! the scroll offset + layout dimensions. Works for flat vertical lists
//! (`ListGizmo`) and will work for grids.

use crate::helpers::smoother::{Smoother, SmootherConfig};
use crate::helpers::transition::Transition;
use crate::helpers::velocity_tracker::VelocityTracker;
use skia_safe::{gradient_shader, ClipOp, Color, Paint, Point, RRect, Rect, TileMode};
use std::time::Instant;

pub const KINETIC_DECAY: f32 = 0.97;
pub const KINETIC_SCROLLING_THRESHOLD: f32 = 50.0;
pub const SELECTION_TRANSITION_TIME: f32 = 0.2;

/// Distance in pixels the finger must travel before a press converts to a
/// grab-scroll instead of a selection.
pub const SCROLL_DRAG_THRESHOLD: f32 = 10.0;

/// Exponential-easing time constant (seconds) for following the drag target.
/// The touchscreen only delivers ~42Hz position samples (measured), which
/// staircases against our ~67Hz render. Rather than snap the offset to each
/// sparse sample, we ease the displayed offset toward the latest target every
/// frame so motion stays smooth between samples. Lower = snappier but more
/// visible judder; higher = smoother but laggier. ~one input interval is a
/// good balance.
const DRAG_SMOOTHING_TAU: f32 = 0.016;

/// Smoothing config for grab-drag. `predict_strength` is 0, so this is pure
/// easing — identical to the original hand-rolled exponential follow. Unlike
/// the slider (short travel, value-committing), grab-scroll already feels fine
/// lagging slightly and an overshoot-on-stop would be visible, so prediction
/// stays off here unless we deliberately tune it up.
const DRAG_SMOOTHING: SmootherConfig = SmootherConfig {
    tau: DRAG_SMOOTHING_TAU,
    predict_strength: 0.0,
    predict_window: 0.04,
    max_speed: 12000.0,
    vel_smoothing: 0.3,
};

const SCROLLBAR_WIDTH: f32 = 4.0;
const SCROLLBAR_MARGIN: f32 = 3.0;
const SCROLLBAR_MIN_HEIGHT: f32 = 24.0;
const SCROLLBAR_HOLD_SECONDS: f32 = 0.4;
const SCROLLBAR_FADE_SECONDS: f32 = 0.35;
const SCROLLBAR_PEAK_ALPHA: f32 = 140.0;

struct GrabData {
    grab_pt: Point,
    initial_scroll_offset: f32,
    velocity_tracker: VelocityTracker,
    /// Eases the displayed offset toward the latest clamped target (set by
    /// `drag` from the sparse touch samples). `update` ticks it each frame.
    smoother: Smoother,
    /// Finger-y of the last processed sample. `drag` integrates the offset from
    /// per-sample *deltas* (rather than mapping absolute finger position) so a
    /// gain that varies mid-drag — the distance-from-rail precision scrub —
    /// re-scales future motion without retroactively jumping the content.
    last_sample_y: f32,
    /// Accumulated content displacement from `initial_scroll_offset`, in content
    /// px (i.e. after gain is applied). Clamped to the scroll range each sample
    /// so overshoot at the ends never becomes dead travel on reversal.
    accum_offset: f32,
    /// Gain applied on the most recent sample. On release the fling velocity is
    /// scaled by it, so a flick from deep in the precision zone throws gently
    /// (content moved slower than the finger) instead of at full finger speed.
    last_gain: f32,
}

struct KineticData {
    time: Instant,
    scroll_velocity: f32,
}

struct PrePostSelectingState {
    transition: Transition,
    index: usize,
}

struct SelectingState {
    index: usize,
}

enum State {
    Idle,
    PreSelecting(PrePostSelectingState),
    Selecting(SelectingState),
    PostSelecting(PrePostSelectingState),
    GrabScrolling,
    KineticScrolling(KineticData),
}

/// A snapshot of the current selection animation, for renderers that want to
/// tint / animate the selected item.
pub enum SelectionVisual {
    None,
    Preselecting { index: usize, alpha: u8 },
    Selecting { index: usize },
    Postselecting { index: usize, alpha: u8 },
}

pub struct ScrollController {
    grab_data: Option<GrabData>,
    state: State,
    last_scroll_activity: Option<Instant>,
}

impl ScrollController {
    pub fn new() -> Self {
        Self {
            grab_data: None,
            state: State::Idle,
            last_scroll_activity: None,
        }
    }

    /// Wipe grab/selection state. Called when the caller swaps out its data
    /// source and any in-flight interaction would be stale.
    pub fn reset(&mut self) {
        self.grab_data = None;
        self.state = State::Idle;
        self.last_scroll_activity = None;
    }

    pub fn selection_visual(&self) -> SelectionVisual {
        match &self.state {
            State::PreSelecting(s) => SelectionVisual::Preselecting {
                index: s.index,
                alpha: s.transition.alpha(),
            },
            State::Selecting(s) => SelectionVisual::Selecting { index: s.index },
            State::PostSelecting(s) => SelectionVisual::Postselecting {
                index: s.index,
                alpha: s.transition.alpha(),
            },
            _ => SelectionVisual::None,
        }
    }

    pub fn last_scroll_activity(&self) -> Option<Instant> {
        self.last_scroll_activity
    }

    /// Still owes frames: a selection animation, an active drag, kinetic
    /// momentum, or the scrollbar still fading out after the last movement.
    pub fn is_animating(&self) -> bool {
        if !matches!(self.state, State::Idle) {
            return true;
        }
        match self.last_scroll_activity {
            Some(t) => {
                t.elapsed().as_secs_f32() < SCROLLBAR_HOLD_SECONDS + SCROLLBAR_FADE_SECONDS
            }
            None => false,
        }
    }

    /// Press / grab-start. `pt` is in content space (same space used by the
    /// caller's hit test). `hit` is the caller's hit-test result: `Some(idx)`
    /// if the tap landed on a selectable item, `None` otherwise. Always
    /// claims the press — whitespace taps enter `GrabScrolling` so a drag
    /// still scrolls the content.
    pub fn press(&mut self, pt: Point, hit: Option<usize>, initial_scroll_offset: f32) -> bool {
        let new_state = match &self.state {
            State::Idle | State::PostSelecting(_) => match hit {
                Some(idx) => State::PreSelecting(PrePostSelectingState {
                    index: idx,
                    transition: Transition::new(true, SELECTION_TRANSITION_TIME),
                }),
                None => State::GrabScrolling,
            },
            State::KineticScrolling(_) => State::GrabScrolling,
            _ => panic!("ScrollController::press called in unexpected state"),
        };

        self.grab_data = Some(GrabData {
            grab_pt: pt,
            velocity_tracker: VelocityTracker::new(),
            initial_scroll_offset,
            smoother: Smoother::new(DRAG_SMOOTHING, initial_scroll_offset),
            last_sample_y: pt.y,
            accum_offset: 0.0,
            last_gain: 1.0,
        });
        self.state = new_state;
        true
    }

    /// Pointer moved during a grab. Updates `*scroll_offset` (clamped) and
    /// transitions select-ish states to `GrabScrolling` once the finger has
    /// traveled past the drag threshold.
    ///
    /// `gain` scales finger motion into content motion for *this* sample: 1.0 is
    /// the ordinary 1:1 drag; below 1.0 is a precision scrub (the content trails
    /// the finger, so each finger-length buys finer positioning). Callers with
    /// no precision behavior pass 1.0 and get exactly the old feel. Because the
    /// offset is integrated from per-sample deltas, `gain` may change every
    /// sample without the content jumping.
    pub fn drag(
        &mut self,
        pt: Point,
        gain: f32,
        view_height: f32,
        content_height: f32,
        scroll_offset: &mut f32,
    ) {
        if self.grab_data.is_none() {
            return;
        }

        let (total_dy, target) = {
            let grab = self.grab_data.as_mut().unwrap();
            grab.velocity_tracker.add_sample(pt);

            // Integrate this sample's delta (gained) rather than mapping the
            // absolute finger position. Re-deriving `accum_offset` from the
            // clamped target keeps the two ends hard — overshoot never turns
            // into dead travel you have to unwind before the list moves back.
            let dy = pt.y - grab.last_sample_y;
            grab.last_sample_y = pt.y;
            grab.last_gain = gain;
            grab.accum_offset += dy * gain;
            let target = Self::clamp_offset(
                grab.initial_scroll_offset + grab.accum_offset,
                view_height,
                content_height,
            );
            grab.accum_offset = target - grab.initial_scroll_offset;

            // Threshold is measured on raw finger travel, not gained motion, so
            // press-vs-scroll disambiguation is unaffected by precision mode.
            (pt.y - grab.grab_pt.y, target)
        };

        // Record where the finger wants the content (clamped), but don't snap
        // the offset here — `update` eases toward this target every frame (and
        // owns the actual `*scroll_offset` write + activity timestamp), so a
        // ~30Hz sample feed renders as smooth ~67Hz motion.
        self.grab_data.as_mut().unwrap().smoother.set_target(target);
        let _ = scroll_offset; // offset is advanced in `update`, not here

        if total_dy.abs() > SCROLL_DRAG_THRESHOLD {
            match &self.state {
                State::PreSelecting(_) | State::Selecting(_) => {
                    self.state = State::GrabScrolling;
                }
                _ => {}
            }
        }
    }

    /// Halt any in-flight motion (kinetic fling or grab) and return to idle,
    /// leaving the scroll offset where it is. Used when another input channel
    /// takes over positioning — e.g. a fast-scroll rail, which writes the
    /// offset directly and must not have a fling fighting it every frame.
    pub fn stop_motion(&mut self) {
        self.state = State::Idle;
        self.grab_data = None;
    }

    /// Cancel the current press without firing any selection callback. Used
    /// when a long-press has been detected and the normal tap should be suppressed.
    pub fn cancel_selection(&mut self) {
        self.stop_motion();
    }

    /// Begin a grab-scroll anchored at `pt` / `initial_scroll_offset`, without
    /// going through press-to-select. Lets a caller hand an in-flight touch over
    /// to content dragging mid-gesture (the rail → body handoff) with no jump:
    /// subsequent `drag` calls move relative to this anchor.
    pub fn begin_grab_scroll(&mut self, pt: Point, initial_scroll_offset: f32) {
        self.grab_data = Some(GrabData {
            grab_pt: pt,
            velocity_tracker: VelocityTracker::new(),
            initial_scroll_offset,
            smoother: Smoother::new(DRAG_SMOOTHING, initial_scroll_offset),
            last_sample_y: pt.y,
            accum_offset: 0.0,
            last_gain: 1.0,
        });
        self.state = State::GrabScrolling;
    }

    /// Pointer released. Returns `Some(index)` if the caller should fire its
    /// selection callback for that index.
    pub fn release(&mut self) -> Option<usize> {
        let next_idx: Option<usize> = match &self.state {
            State::PreSelecting(s) => Some(s.index),
            State::Selecting(s) => Some(s.index),
            State::GrabScrolling => {
                let mut next = State::Idle;
                if let Some(grab) = &self.grab_data {
                    if let Some(v) = grab.velocity_tracker.compute_velocity() {
                        // The tracker measures finger velocity; the content moved
                        // at finger × gain, so the fling inherits the release gain.
                        // Releasing deep in the precision zone throws gently.
                        let vy = v.y * grab.last_gain;
                        if vy.abs() > KINETIC_SCROLLING_THRESHOLD {
                            next = State::KineticScrolling(KineticData {
                                time: Instant::now(),
                                scroll_velocity: vy,
                            });
                        }
                    }
                }
                self.state = next;
                self.grab_data = None;
                return None;
            }
            State::PostSelecting(_) => {
                self.state = State::Idle;
                self.grab_data = None;
                return None;
            }
            _ => {
                self.grab_data = None;
                return None;
            }
        };

        self.grab_data = None;
        let idx = next_idx?;
        self.state = State::PostSelecting(PrePostSelectingState {
            index: idx,
            transition: Transition::new(false, SELECTION_TRANSITION_TIME),
        });
        Some(idx)
    }

    /// Tick the state machine. Progresses preselect/select/postselect timers
    /// and runs kinetic scrolling (mutating `*scroll_offset`).
    pub fn update(
        &mut self,
        view_height: f32,
        content_height: f32,
        scroll_offset: &mut f32,
    ) {
        let mut new_scroll_offset: Option<f32> = None;
        let cur_offset = *scroll_offset;

        // Drag smoothing: ease the displayed offset toward the latest target
        // between (sparse) touch samples. Done before the state match so we
        // never hold a borrow of `self.state` while touching `grab_data`.
        if matches!(self.state, State::GrabScrolling) {
            if let Some(grab) = self.grab_data.as_mut() {
                grab.smoother.tick();
                new_scroll_offset = Some(grab.smoother.display());
            }
        }

        if let Some(new_state) = match &mut self.state {
            State::PreSelecting(s) => {
                s.transition.update();
                if s.transition.grab_time.elapsed().as_secs_f32() > SELECTION_TRANSITION_TIME {
                    Some(State::Selecting(SelectingState { index: s.index }))
                } else {
                    None
                }
            }
            State::PostSelecting(s) => {
                s.transition.update();
                if s.transition.grab_time.elapsed().as_secs_f32() > SELECTION_TRANSITION_TIME {
                    Some(State::Idle)
                } else {
                    None
                }
            }
            State::KineticScrolling(k) => {
                let now = Instant::now();
                let dt = now.duration_since(k.time).as_secs_f32();
                new_scroll_offset = Some(cur_offset + k.scroll_velocity * dt);
                k.scroll_velocity *= KINETIC_DECAY;
                k.time = now;
                if k.scroll_velocity.abs() < KINETIC_SCROLLING_THRESHOLD {
                    Some(State::Idle)
                } else {
                    None
                }
            }
            _ => None,
        } {
            self.state = new_state;
        }

        let at_end = self.apply_scroll_offset(
            new_scroll_offset.unwrap_or(*scroll_offset),
            view_height,
            content_height,
            scroll_offset,
        );

        if matches!(self.state, State::KineticScrolling(_)) && at_end {
            self.state = State::Idle;
        }
    }

    /// Clamp an offset to the valid scroll range for the given dimensions.
    /// Pure helper (no state) shared by `drag`'s target computation and
    /// `apply_scroll_offset`'s write path so they agree on the bounds.
    fn clamp_offset(new_offset: f32, view_height: f32, content_height: f32) -> f32 {
        if content_height <= view_height {
            return 0.0;
        }
        let max_scroll = content_height - view_height;
        new_offset.clamp(-max_scroll, 0.0)
    }

    /// Clamp `*scroll_offset` to the valid range and record activity if it
    /// moved. Returns `true` when pinned at either end (caller may use this
    /// to terminate kinetic scrolling).
    pub fn apply_scroll_offset(
        &mut self,
        new_offset: f32,
        view_height: f32,
        content_height: f32,
        scroll_offset: &mut f32,
    ) -> bool {
        if content_height <= view_height {
            *scroll_offset = 0.0;
            return true;
        }
        let max_scroll = content_height - view_height;
        let clamped = new_offset.clamp(-max_scroll, 0.0);
        if (clamped - *scroll_offset).abs() > 0.01 {
            self.last_scroll_activity = Some(Instant::now());
        }
        *scroll_offset = clamped;
        *scroll_offset >= 0.0 || *scroll_offset <= -max_scroll
    }
}

/// Draw a fading scrollbar along the right edge of `rect`. `content_height`
/// is measured in the same space as `rect.height()` — caller is responsible
/// for passing a consistent pair.
pub fn render_scrollbar(
    canvas: &skia_safe::canvas::Canvas,
    rect: &Rect,
    scroll_offset: f32,
    content_height: f32,
    last_activity: Option<Instant>,
) {
    let alpha = match last_activity {
        None => return,
        Some(t) => {
            let dt = t.elapsed().as_secs_f32();
            if dt < SCROLLBAR_HOLD_SECONDS {
                SCROLLBAR_PEAK_ALPHA
            } else if dt < SCROLLBAR_HOLD_SECONDS + SCROLLBAR_FADE_SECONDS {
                let f = (dt - SCROLLBAR_HOLD_SECONDS) / SCROLLBAR_FADE_SECONDS;
                SCROLLBAR_PEAK_ALPHA * (1.0 - f)
            } else {
                return;
            }
        }
    };

    let list_h = rect.height();
    if content_height <= list_h {
        return;
    }

    let max_scroll = content_height - list_h;
    let frac_pos = ((-scroll_offset) / max_scroll).clamp(0.0, 1.0);
    let frac_visible = (list_h / content_height).clamp(0.0, 1.0);

    let bar_h = (list_h * frac_visible).max(SCROLLBAR_MIN_HEIGHT);
    let bar_y = rect.top() + (list_h - bar_h) * frac_pos;
    let bar_x = rect.right() - SCROLLBAR_MARGIN - SCROLLBAR_WIDTH;

    let bar_rect = Rect::from_xywh(bar_x, bar_y, SCROLLBAR_WIDTH, bar_h);
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(Color::from_argb(alpha.round() as u8, 0, 0, 0));
    let radius = SCROLLBAR_WIDTH * 0.5;
    canvas.draw_rrect(RRect::new_rect_xy(bar_rect, radius, radius), &paint);
}

/// Draw top and/or bottom scroll-edge fade shadows inside a rounded rect.
///
/// `top_offset` shifts where the top shadow begins — pass `header_height`
/// for a list (so the shadow starts below the header), or `0.0` for a grid.
/// `scroll_top` / `scroll_bottom` are the pixel amounts of content hidden
/// above / below the viewport; pass 0.0 to suppress that edge.
pub fn render_scroll_shadows(
    canvas: &skia_safe::Canvas,
    rect: &Rect,
    corner_radius: f32,
    top_offset: f32,
    scroll_top: f32,
    scroll_bottom: f32,
    alpha_scale: f32,
) {
    const SHADOW_H: f32 = 32.0;
    const MAX_ALPHA: u8 = 80;

    if scroll_top <= 0.0 && scroll_bottom <= 0.0 {
        return;
    }

    canvas.save();
    canvas.clip_rrect(
        RRect::new_rect_xy(*rect, corner_radius, corner_radius),
        ClipOp::Intersect,
        true,
    );

    if scroll_top > 0.0 {
        let alpha = ((scroll_top / SHADOW_H).min(1.0) * MAX_ALPHA as f32 * alpha_scale) as u8;
        let y0 = rect.top() + top_offset;
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_shader(gradient_shader::linear(
            (Point::new(0.0, y0), Point::new(0.0, y0 + SHADOW_H)),
            [Color::from_argb(alpha, 0, 0, 0), Color::from_argb(0, 0, 0, 0)].as_ref(),
            None,
            TileMode::Clamp,
            None,
            None,
        ));
        canvas.draw_rect(Rect::from_xywh(rect.left(), y0, rect.width(), SHADOW_H), &paint);
    }

    if scroll_bottom > 0.0 {
        let alpha = ((scroll_bottom / SHADOW_H).min(1.0) * MAX_ALPHA as f32 * alpha_scale) as u8;
        let y1 = rect.bottom();
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_shader(gradient_shader::linear(
            (Point::new(0.0, y1 - SHADOW_H), Point::new(0.0, y1)),
            [Color::from_argb(0, 0, 0, 0), Color::from_argb(alpha, 0, 0, 0)].as_ref(),
            None,
            TileMode::Clamp,
            None,
            None,
        ));
        canvas.draw_rect(
            Rect::from_xywh(rect.left(), y1 - SHADOW_H, rect.width(), SHADOW_H),
            &paint,
        );
    }

    canvas.restore();
}
