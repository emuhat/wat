//! Shared 1-D motion smoother for sparse touch input.
//!
//! The touchscreen reports finger position at only ~42Hz, which staircases
//! against the ~67Hz render. This eases a value toward its latest target every
//! frame (kills the staircase) and, optionally, extrapolates forward by the
//! age of the last sample (kills the latency the easing would otherwise add).
//!
//! Two outputs:
//! - [`Smoother::committed`] — eased toward the raw target, no prediction. Use
//!   this for anything that *commits* a value (e.g. a slider setting volume),
//!   so the value can lag the finger but never overshoot it.
//! - [`Smoother::display`] — eased toward the *predicted* target. Use this for
//!   what's drawn, so the thumb/content tracks the finger snappily.
//!
//! At rest (no velocity) the two converge. Callers that don't commit a value
//! (e.g. scroll) just use `display` and leave `predict_strength` to taste.

use std::time::Instant;

#[derive(Clone, Copy)]
pub struct SmootherConfig {
    /// Exponential-easing time constant (seconds). Lower = snappier but more
    /// visible judder between samples; higher = smoother but laggier.
    pub tau: f32,
    /// How much of the forward prediction to apply, 0..1. 0 = pure easing
    /// (lag, never overshoots); 1 = full extrapolation to the predicted
    /// finger position (snappiest, most overshoot risk).
    pub predict_strength: f32,
    /// Confidence-decay window (seconds). Prediction is scaled by
    /// `exp(-age / predict_window)`, so a stalled sample feed decays the
    /// extrapolation toward zero instead of running away.
    pub predict_window: f32,
    /// Clamp on the estimated velocity (value-units / second). Rejects absurd
    /// spikes from coalesced or duplicated samples.
    pub max_speed: f32,
    /// EMA factor (0..1) for the velocity estimate. Higher = more responsive
    /// but noisier prediction.
    pub vel_smoothing: f32,
}

pub struct Smoother {
    cfg: SmootherConfig,
    /// Latest raw target (last real sample), in value units.
    target: f32,
    /// Eased toward `target` with no prediction — the value safe to commit.
    value_committed: f32,
    /// Eased toward the predicted target — what gets drawn.
    value_display: f32,
    /// Filtered velocity of the target stream (value-units / second).
    velocity: f32,
    /// When `target` was last set, for the prediction age.
    target_time: Instant,
    /// When `tick` last ran, for frame-rate-independent easing.
    last_tick: Instant,
}

impl Smoother {
    pub fn new(cfg: SmootherConfig, initial: f32) -> Self {
        let now = Instant::now();
        Self {
            cfg,
            target: initial,
            value_committed: initial,
            value_display: initial,
            velocity: 0.0,
            target_time: now,
            last_tick: now,
        }
    }

    /// Jump everything to `value` and clear motion. Use on grab-start so a new
    /// interaction doesn't ease from a stale position or inherit old velocity.
    pub fn reset(&mut self, value: f32) {
        let now = Instant::now();
        self.target = value;
        self.value_committed = value;
        self.value_display = value;
        self.velocity = 0.0;
        self.target_time = now;
        self.last_tick = now;
    }

    /// Feed a fresh raw sample. Updates the filtered velocity from the gap
    /// since the previous sample, then records the new target.
    pub fn set_target(&mut self, target: f32) {
        let now = Instant::now();
        let dt = now.duration_since(self.target_time).as_secs_f32();
        if dt > 1e-4 {
            let inst_v = ((target - self.target) / dt).clamp(-self.cfg.max_speed, self.cfg.max_speed);
            self.velocity += (inst_v - self.velocity) * self.cfg.vel_smoothing;
        }
        self.target = target;
        self.target_time = now;
    }

    /// Advance both eased values one frame. Frame-rate independent via the
    /// wall-clock delta since the last tick.
    pub fn tick(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;

        let alpha = if self.cfg.tau <= 0.0 {
            1.0
        } else {
            (1.0 - (-dt / self.cfg.tau).exp()).clamp(0.0, 1.0)
        };

        // Forward prediction: extrapolate to where the finger probably is now
        // (age = time since the last real sample), decayed by confidence so a
        // stalled feed can't run away.
        let age = now.duration_since(self.target_time).as_secs_f32();
        let confidence = (-age / self.cfg.predict_window).exp();
        let pred_offset = self.velocity * age * confidence * self.cfg.predict_strength;
        let predicted_target = self.target + pred_offset;

        self.value_committed += (self.target - self.value_committed) * alpha;
        self.value_display += (predicted_target - self.value_display) * alpha;
    }

    /// Eased value with no prediction — safe to commit downstream.
    pub fn committed(&self) -> f32 {
        self.value_committed
    }

    /// Eased + predicted value — what to draw.
    pub fn display(&self) -> f32 {
        self.value_display
    }

    /// The latest raw target (last real sample).
    pub fn target(&self) -> f32 {
        self.target
    }

    /// Collapse both eased values onto the raw target and clear velocity. Use
    /// on release so display and committed land exactly on the final sample.
    pub fn snap_to_target(&mut self) {
        self.value_committed = self.target;
        self.value_display = self.target;
        self.velocity = 0.0;
    }
}
