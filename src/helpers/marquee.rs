pub struct MarqueeConfig {
    pub scroll_px_per_sec: f32,
    pub pause_secs: f32,
}

impl Default for MarqueeConfig {
    fn default() -> Self {
        Self {
            scroll_px_per_sec: 30.0,
            pause_secs: 1.5,
        }
    }
}

/// Returns the horizontal x-offset (0 or negative) to apply to text that
/// would otherwise render at x=0 inside an available width of `avail`.
/// Returns 0 when the text fits. Otherwise oscillates:
/// pause at 0 → scroll to -overflow → pause → scroll back → repeat.
pub fn marquee_offset(
    text_width: f32,
    avail: f32,
    elapsed_secs: f32,
    config: &MarqueeConfig,
) -> f32 {
    if text_width <= avail {
        return 0.0;
    }
    let overflow = text_width - avail;
    let scroll = overflow / config.scroll_px_per_sec;
    let cycle = scroll * 2.0 + config.pause_secs * 2.0;
    let t = elapsed_secs.rem_euclid(cycle);

    if t < config.pause_secs {
        0.0
    } else if t < config.pause_secs + scroll {
        let p = (t - config.pause_secs) / scroll;
        -overflow * p
    } else if t < config.pause_secs * 2.0 + scroll {
        -overflow
    } else {
        let p = (t - config.pause_secs * 2.0 - scroll) / scroll;
        -overflow * (1.0 - p)
    }
}
