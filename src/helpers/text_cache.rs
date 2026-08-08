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
//! The fallback chain is not part of the key because it is fixed for the
//! process; [`set_fallbacks`](TextCache::set_fallbacks) clears the cache if a
//! hot reload ever changes it.
//!
//! `tick()` (once per frame, from the container) ages entries out, so lists
//! that scroll through thousands of distinct strings don't grow the cache
//! without bound.
//!
//! # Fallback
//!
//! The UI font (Figtree) covers Latin and Latin-Ext and nothing else, so a
//! library with a Cyrillic, Greek or CJK artist in it drew a row of tofu
//! boxes: `TextBlob::from_str` maps every uncovered codepoint to glyph 0.
//! [`set_fallbacks`](TextCache::set_fallbacks) installs an ordered chain of
//! typefaces to consult for those codepoints; the string is split into runs by
//! which face can draw it and emitted as a single multi-run `TextBlob`, so a
//! mixed-script label is still one blob and one `draw_text_blob`.
//!
//! This is glyph mapping, not shaping — the same thing `TextBlob::from_str`
//! does, just with more than one face available. Alphabetic and ideographic
//! scripts (Cyrillic, Greek, CJK, Hangul, Kana) come out right. Scripts that
//! need reordering, joining or mark attachment (Arabic, Devanagari, and Thai's
//! mark placement) will render legibly but not correctly; getting those right
//! means a real shaper, which is a much bigger dependency than this.

use skia_safe::{Font, Rect, TextBlob, TextBlobBuilder, Typeface};
use std::collections::HashMap;
use std::ops::Range;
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

/// Which typefaces to consult for codepoints a font can't draw.
///
/// The chain carries no notion of weight or style — it takes the first face
/// that can draw the character — so a bold UI role wants its own chain of bold
/// faces. Hence `per_font`, keyed by the primary typeface's `unique_id`, with
/// `default` covering every font that didn't ask for one.
#[derive(Clone, Default)]
pub struct Fallbacks {
    pub default: Vec<Typeface>,
    pub per_font: HashMap<u32, Vec<Typeface>>,
}

impl Fallbacks {
    fn for_typeface(&self, id: u32) -> &[Typeface] {
        self.per_font.get(&id).unwrap_or(&self.default)
    }

    /// Compared by typeface identity, not by `Vec` equality — `Typeface` has no
    /// `PartialEq`, and identity is exactly what matters: the same file loaded
    /// twice is a different face as far as shaping is concerned.
    fn same_as(&self, other: &Fallbacks) -> bool {
        let ids = |v: &[Typeface]| v.iter().map(|t| t.unique_id()).collect::<Vec<_>>();
        ids(&self.default) == ids(&other.default)
            && self.per_font.len() == other.per_font.len()
            && self
                .per_font
                .iter()
                .all(|(k, v)| other.per_font.get(k).is_some_and(|o| ids(v) == ids(o)))
    }
}

pub struct TextCache {
    /// Nested so the inner lookup can be done with a `&str`, without
    /// allocating a key `String` on every cache hit.
    by_font: HashMap<(u32, u32), HashMap<String, Entry>>,
    frame: u64,
    /// Empty means no fallback — uncovered text draws as tofu, which is what
    /// happened before this existed.
    fallbacks: Fallbacks,
}

impl TextCache {
    pub fn new() -> Self {
        Self {
            by_font: HashMap::new(),
            frame: 0,
            fallbacks: Fallbacks::default(),
        }
    }

    /// Install the fallback chains. Clearing the cache when they actually
    /// change is what makes this safe to call on a hot reload: the cache key
    /// doesn't include the chains, so entries shaped under the old ones would
    /// otherwise survive with the wrong faces baked in.
    pub fn set_fallbacks(&mut self, fallbacks: Fallbacks) {
        if self.fallbacks.same_as(&fallbacks) {
            return;
        }
        self.fallbacks = fallbacks;
        self.by_font.clear();
    }

    /// Measure and shape `text` in `font`, reusing a previous result when the
    /// same string was drawn in the same font before.
    ///
    /// Measurement uses no paint. That matches `measure_str(text, Some(paint))`
    /// for the fill paints every gizmo here draws text with; a paint would only
    /// change the answer if it carried a stroke or path effect.
    pub fn shape(&mut self, font: &Font, text: &str) -> Rc<ShapedText> {
        let typeface_id = font.typeface().unique_id();
        let font_key = (typeface_id, font.size().to_bits());
        let frame = self.frame;
        let fallbacks = self.fallbacks.for_typeface(typeface_id);
        let entries = self.by_font.entry(font_key).or_default();

        if let Some(entry) = entries.get_mut(text) {
            entry.last_used = frame;
            return entry.shaped.clone();
        }

        let shaped = Rc::new(shape_uncached(font, fallbacks, text));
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

/// Measure and shape one string, consulting `fallbacks` for anything `font`
/// can't draw. The caller owns caching; this is the miss path.
fn shape_uncached(font: &Font, fallbacks: &[Typeface], text: &str) -> ShapedText {
    let primary = font.typeface();

    // Overwhelmingly the common case: an all-Latin string the UI font covers
    // outright. Keep it on exactly the path it was on before fallback existed
    // — one `measure_str`, one `from_str`, no run bookkeeping.
    if fallbacks.is_empty() || text.chars().all(|c| covers(&primary, c)) {
        let (width, bounds) = font.measure_str(text, None);
        return ShapedText {
            blob: TextBlob::from_str(text, font),
            width,
            bounds,
        };
    }

    let runs = split_runs(&primary, fallbacks, text);
    let mut builder = TextBlobBuilder::new();
    let mut x = 0.0f32;
    let mut bounds: Option<Rect> = None;

    for (face, range) in &runs {
        let run_text = &text[range.clone()];
        let run_font = run_font(font, fallbacks, *face);

        let glyphs = run_font.str_to_glyphs_vec(run_text);
        if glyphs.is_empty() {
            continue;
        }
        let mut widths = vec![0.0f32; glyphs.len()];
        run_font.get_widths(&glyphs, &mut widths);

        // Every run shares baseline y = 0, which is what keeps a mixed-script
        // line sitting on one baseline despite the faces disagreeing about
        // ascent. `alloc_run_pos_h` is the horizontal-only variant, so the
        // per-glyph position is just the running advance.
        let (out_glyphs, out_pos) = builder.alloc_run_pos_h(&run_font, glyphs.len(), 0.0, None);
        let run_start = x;
        for (i, glyph) in glyphs.iter().enumerate() {
            out_glyphs[i] = *glyph;
            out_pos[i] = x;
            x += widths[i];
        }

        // Bounds come from `measure_str` rather than being derived from the
        // advances: the advance is how far the pen moves, the bounds are where
        // ink actually lands, and for an overhanging glyph those differ.
        let (_, run_bounds) = run_font.measure_str(run_text, None);
        let run_bounds = run_bounds.with_offset((run_start, 0.0));
        bounds = Some(match bounds {
            Some(b) => Rect::join2(b, run_bounds),
            None => run_bounds,
        });
    }

    ShapedText {
        blob: builder.make(),
        width: x,
        bounds: bounds.unwrap_or_default(),
    }
}

/// The `Font` a run draws with: the primary for face 0, otherwise the fallback
/// typeface at the same size and with the primary's rendering settings, so a
/// fallback run doesn't silently pick up different hinting or antialiasing.
fn run_font(font: &Font, fallbacks: &[Typeface], face: usize) -> Font {
    if face == 0 {
        return font.clone();
    }
    let mut f = font.clone();
    f.set_typeface(fallbacks[face - 1].clone());
    f
}

/// Whether `tf` has a real glyph for `c`. Glyph 0 is `.notdef` — the tofu box.
fn covers(tf: &Typeface, c: char) -> bool {
    tf.unichar_to_glyph(c as i32) != 0
}

/// Split `text` into maximal runs one typeface can draw, as `(face, byte
/// range)` where face 0 is the primary font and `1..=n` index `fallbacks`.
///
/// A character the whole chain misses is assigned to the primary, so it draws
/// as tofu rather than vanishing — a visible box is a better bug report than a
/// silently short string.
fn split_runs(
    primary: &Typeface,
    fallbacks: &[Typeface],
    text: &str,
) -> Vec<(usize, Range<usize>)> {
    // Prefer whichever face the run is already using. Spaces, digits and
    // punctuation are covered by every font in the chain, so re-deciding from
    // the top on each character would chop "Аквариум 2" into three runs and
    // hand the space and digit to Figtree mid-word.
    let face_for = |c: char, current: Option<usize>| -> usize {
        if let Some(face) = current {
            if covers(face_tf(primary, fallbacks, face), c) {
                return face;
            }
        }
        if covers(primary, c) {
            return 0;
        }
        fallbacks
            .iter()
            .position(|tf| covers(tf, c))
            .map(|i| i + 1)
            .unwrap_or(0)
    };

    let mut runs: Vec<(usize, Range<usize>)> = Vec::new();
    for (offset, c) in text.char_indices() {
        let current = runs.last().map(|(face, _)| *face);
        let face = face_for(c, current);
        match runs.last_mut() {
            Some((last_face, range)) if *last_face == face => range.end = offset + c.len_utf8(),
            _ => runs.push((face, offset..offset + c.len_utf8())),
        }
    }
    runs
}

fn face_tf<'a>(primary: &'a Typeface, fallbacks: &'a [Typeface], face: usize) -> &'a Typeface {
    if face == 0 {
        primary
    } else {
        &fallbacks[face - 1]
    }
}
