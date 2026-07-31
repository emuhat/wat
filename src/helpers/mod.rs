pub mod bevel;
pub mod blend;
pub mod marquee;
pub mod pressable;
pub mod scroll;
pub mod smoother;
pub mod svg;
pub mod svg_cache;
pub mod text_cache;
pub mod transition;
pub mod velocity_tracker;
pub mod wrap;

/// Diagnostic toggle for the per-render list/grid timing prints. Off unless the
/// `WAT_SCROLL_DEBUG` env var is set (neptune sets it when run with `--stats`).
/// Read once and cached so it costs nothing on the hot render path.
pub fn render_debug_enabled() -> bool {
    use std::sync::OnceLock;
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("WAT_SCROLL_DEBUG").is_some())
}
