//! Shared cache of shaped text runs.
//!
//! Every text-bearing gizmo used to re-measure and re-shape its string on
//! every frame: `Font::measure_str` costs ~2.7us and `TextBlob::from_str` /
//! `Canvas::draw_str` ~4-5us per call (x86 release; several times that on a
//! Pi4). Drawing an *already shaped* blob costs ~0.3us. Since UI strings
//! change orders of magnitude less often than they're drawn, shaping once and
//! reusing the blob removes essentially all of that cost.
//!
//! Entries are keyed by `(typeface id, font size, text)` — everything that
//! affects shaping. Paint color, alpha and position do not, so a single entry
//! serves a label whatever color it's currently tinted or wherever it's drawn.
//!
//! `tick()` (once per frame, from the container) ages entries out, so lists
//! that scroll through thousands of distinct strings don't grow the cache
//! without bound.

use skia_safe::{Font, Rect, TextBlob};
use std::collections::HashMap;
use std::rc::Rc;

/// A measured, shaped string ready to draw.
pub struct ShapedText {
    /// `None` only for text Skia declined to shape (e.g. empty strings).
    pub blob: Option<TextBlob>,
    /// Advance width — `measure_str`'s first return value.
    pub width: f32,
    /// Tight bounds — `measure_str`'s second return value.
    pub bounds: Rect,
}

struct Entry {
    shaped: Rc<ShapedText>,
    last_used: u64,
}

/// Frames an unused entry survives before being dropped. ~9s at 67Hz: long
/// enough that flipping between pages or scrolling back up is still a hit,
/// short enough that a long browse session doesn't accumulate strings.
const MAX_IDLE_FRAMES: u64 = 600;

/// How often (in frames) to sweep for stale entries. The sweep is O(entries),
/// so it's kept well off the per-frame path.
const SWEEP_INTERVAL: u64 = 240;

pub struct TextCache {
    /// Nested so the inner lookup can be done with a `&str`, without
    /// allocating a key `String` on every cache hit.
    by_font: HashMap<(u32, u32), HashMap<String, Entry>>,
    frame: u64,
}

impl TextCache {
    pub fn new() -> Self {
        Self {
            by_font: HashMap::new(),
            frame: 0,
        }
    }

    /// Measure and shape `text` in `font`, reusing a previous result when the
    /// same string was drawn in the same font before.
    ///
    /// Measurement uses no paint. That matches `measure_str(text, Some(paint))`
    /// for the fill paints every gizmo here draws text with; a paint would only
    /// change the answer if it carried a stroke or path effect.
    pub fn shape(&mut self, font: &Font, text: &str) -> Rc<ShapedText> {
        let font_key = (font.typeface().unique_id(), font.size().to_bits());
        let frame = self.frame;
        let entries = self.by_font.entry(font_key).or_default();

        if let Some(entry) = entries.get_mut(text) {
            entry.last_used = frame;
            return entry.shaped.clone();
        }

        let (width, bounds) = font.measure_str(text, None);
        let shaped = Rc::new(ShapedText {
            blob: TextBlob::from_str(text, font),
            width,
            bounds,
        });
        entries.insert(
            text.to_string(),
            Entry {
                shaped: shaped.clone(),
                last_used: frame,
            },
        );
        shaped
    }

    /// Advance the frame counter and periodically drop entries nothing has
    /// asked for in a while. Call once per frame, before rendering.
    pub fn tick(&mut self) {
        self.frame += 1;
        if self.frame % SWEEP_INTERVAL != 0 {
            return;
        }
        let cutoff = self.frame.saturating_sub(MAX_IDLE_FRAMES);
        for entries in self.by_font.values_mut() {
            entries.retain(|_, e| e.last_used >= cutoff);
        }
        self.by_font.retain(|_, entries| !entries.is_empty());
    }
}
