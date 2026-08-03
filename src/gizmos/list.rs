use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::gizmos::button::ButtonGizmo;
use crate::helpers::scroll::{self, ScrollController, SelectionVisual};
use crate::helpers::transition::Transition;
use crate::node::WatNode;
use crate::parse_helpers;
use crate::parse_helpers::get_string_prop;
use skia_safe::gradient_shader;
use skia_safe::ClipOp;
use skia_safe::Color;
use skia_safe::Contains;
use skia_safe::Paint;
use skia_safe::PaintStyle;
use skia_safe::Point;
use skia_safe::RRect;
use skia_safe::Rect;
use skia_safe::TileMode;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const LEVEL_TRANSITION_TIME: f32 = 0.25;

/// Width of the right-side tap zone reserved for the disclosure action.
/// Data sources that implement `has_disclosure` should reserve this width
/// when measuring text so labels don't run under the chevron.
pub const DISCLOSURE_ZONE_WIDTH: f32 = 72.0;

/// Width reserved on the right edge for the A–Z fast-scroll rail, when the
/// current level's data source exposes sections. The list body (rows, and the
/// disclosure zone which also lives on the right) is inset by this much, so the
/// rail never overlaps row content or steals chevron taps.
pub const RAIL_WIDTH: f32 = 26.0;

/// Below this many sections a rail isn't worth the screen space (and a
/// one-section list like a book's "Chapters" divider shouldn't sprout one).
const RAIL_MIN_SECTIONS: usize = 3;

/// How far left of the rail the finger must travel before a rail scrub hands
/// off to ordinary content dragging. Wide enough that scrubbing near the rail's
/// inner edge doesn't accidentally drop out of section-jumping.
const RAIL_HANDOFF_SLOP: f32 = 12.0;

/// Cap on the rail's letter size, so a short list with few sections doesn't
/// render absurdly large letters in its tall slots.
const RAIL_LABEL_MAX_PX: f32 = 15.0;

/// Alpha of the rail's idle letters when no `rail_text_color` is configured —
/// muted, because the rail is an affordance rather than content.
const RAIL_LETTER_ALPHA: u8 = 150;

use crate::color::roles;

/// Distance-from-rail precision scrub. Only a gesture that *began* on the rail
/// (`rail_gesture`) and has handed off to content dragging gets this; a plain
/// row drag is always 1:1. The further left of the rail the finger sits, the
/// smaller the gain, so one finger-length of travel buys finer positioning —
/// the rail jumps you to a section, then sliding left lets you nudge within it.
///
/// Gain is `PRECISION_MAX_GAIN` at the handoff boundary and falls linearly to
/// `PRECISION_MIN_GAIN` over `PRECISION_FALLOFF_PX` of leftward travel, then
/// floors there for the rest of the width. The takeover has no *position* jump
/// regardless (deltas are integrated from the anchor); the max just sets how
/// fast the content moves the instant you slide off the rail. Above 1.0 the
/// near-rail drag is amplified — coarse and quick right by the rail, fine as you
/// pull left — which suits jumping to a section then honing in.
const PRECISION_MAX_GAIN: f32 = 2.5;
const PRECISION_MIN_GAIN: f32 = 0.18;
const PRECISION_FALLOFF_PX: f32 = 280.0;

// Diagnostic [list] render timing, gated behind `render_debug_enabled()`
// (WAT_SCROLL_DEBUG / neptune --stats). Rate-limited to ~2/sec so the log stays
// readable while still reflecting live frame costs.
thread_local! {
    static LAST_LIST_LOG: std::cell::Cell<Option<std::time::Instant>> =
        std::cell::Cell::new(None);
}

pub trait ListDataTrait {
    fn len(&self) -> usize;
    /// Render the row at `index` into `rect` (in the canvas' current
    /// translated coord space — caller has already positioned `rect` for
    /// the row, no extra translate needed).
    ///
    /// `selection_alpha` tracks the 0 → 255 → 0 envelope from the shared
    /// `ScrollController` selection FSM (same value `GridDataTrait` sees).
    /// Data sources can blend text / icon colors against it to signal the
    /// press state.
    fn render_item(
        &self,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
        index: usize,
        rect: &skia_safe::Rect,
        // selection_alpha: non-zero during a normal (full-row) tap animation.
        // disclosure_alpha: non-zero during a disclosure (chevron-only) tap animation.
        // The two are mutually exclusive — only one is non-zero at a time.
        selection_alpha: u8,
        disclosure_alpha: u8,
    );
    fn item_height(&self, index: usize) -> f32;
    fn header_text(&self) -> &str {
        "" // empty by default
    }
    fn is_selectable(&self, _index: usize) -> bool {
        true
    }
    /// Section markers for the fast-scroll rail: `(item_index, short_label)`
    /// for each section-header row, in list order.
    ///
    /// This is the rail's **opt-in**: returning a non-empty vec (of at least
    /// `RAIL_MIN_SECTIONS` entries) gives this list an A–Z rail on its right
    /// edge. Data sources without sections return the default and are
    /// completely unaffected.
    fn sections(&self) -> Vec<(usize, String)> {
        Vec::new()
    }
    /// Whether this item has a separate disclosure tap zone on the right side.
    /// When true, tapping the right `DISCLOSURE_ZONE_WIDTH` strip calls
    /// `disclosure_handler` instead of `item_handler`.
    fn has_disclosure(&self, _index: usize) -> bool {
        false
    }
    /// Called by ListGizmo at the top of render with the available width,
    /// giving the data source a chance to (re)measure wrapped text and
    /// populate its internal layout cache. Default impl is a no-op for
    /// uniform-height data sources.
    fn ensure_layout(&self, _resources: &Resources, _width: f32) {}

    /// Cumulative row offsets: `[0, h0, h0+h1, ..., total]`, i.e. `len() + 1`
    /// entries, where entry `i` is the content-space y of row `i`'s top.
    ///
    /// Sources that already keep per-row heights (anything with a layout
    /// cache) can hand the prefix sums over for free, which turns the list's
    /// total-height and hit-test queries from a walk over every row on every
    /// frame into an O(1) lookup or an O(log n) search. Returning `None` — the
    /// default — keeps the walking fallback, so no existing source has to
    /// change. The returned vector must be consistent with `item_height`.
    fn height_index(&self) -> Option<Rc<Vec<f32>>> {
        None
    }

    /// Whether the source draws something time-varying of its own — a loading
    /// spinner, say — and so needs a frame even when nothing else changed.
    fn is_animating(&self) -> bool {
        false
    }
}

pub type ItemHandler = RefCell<Box<dyn FnMut(usize) -> Option<DataSourceAndHandler>>>;
pub struct DataSourceAndHandler {
    pub item_handler: Rc<ItemHandler>,
    /// Called in place of `item_handler` when the tap lands in the right-side
    /// disclosure zone and `data_source.has_disclosure(index)` is true.
    pub disclosure_handler: Option<Rc<ItemHandler>>,
    /// Called when an item is held for longer than the long-press threshold.
    /// Suppresses the normal `item_handler` for that press.
    pub long_press_handler: Option<Rc<ItemHandler>>,
    pub data_source: Rc<dyn ListDataTrait>,
}

impl DataSourceAndHandler {
    pub fn new<F>(data_source: Rc<dyn ListDataTrait>, item_handler: F) -> Self
    where
        F: FnMut(usize) -> Option<DataSourceAndHandler> + 'static,
    {
        DataSourceAndHandler {
            item_handler: Rc::new(RefCell::new(Box::new(item_handler))),
            disclosure_handler: None,
            long_press_handler: None,
            data_source,
        }
    }

    pub fn new_from_rc(data_source: Rc<dyn ListDataTrait>, handler: Rc<ItemHandler>) -> Self {
        DataSourceAndHandler {
            item_handler: handler,
            disclosure_handler: None,
            long_press_handler: None,
            data_source,
        }
    }

    pub fn with_long_press<F>(mut self, handler: F) -> Self
    where
        F: FnMut(usize) -> Option<DataSourceAndHandler> + 'static,
    {
        self.long_press_handler = Some(Rc::new(RefCell::new(Box::new(handler))));
        self
    }
}

pub struct StackEntry {
    scroll_offset: f32,
    dsh: DataSourceAndHandler,
}

pub struct HeaderInfo {
    height: f32,
}

enum LevelTransitionState {
    NotTransitioning,
    TransitioningIn(Transition),
    TransitioningOut(Transition),
}

struct ButtonStuff {
    rect: skia_safe::Rect,
    button: Rc<RefCell<ButtonGizmo>>,
    grabbed: bool,
}

pub struct ListGizmo {
    pub text_color: WatColor,
    /// Target text color when an item is selected. Data sources blend
    /// between `text_color` and this one by the selection alpha (see
    /// `blend::blend_rgb`). Defaults to white.
    pub pressed_text_color: WatColor,
    pub primary_font_index: Option<usize>,
    pub secondary_font_index: Option<usize>,
    header_bg_color: WatColor,
    header_text_color: WatColor,
    background_color: WatColor,
    corner_radius: f32,
    header_gradient_end: Option<WatColor>,
    // Styling for non-selectable "section header" rows drawn inside the list
    // body (as opposed to the top header strip above). Independently
    // configurable via the `item_header_*` props; each falls back to the
    // matching top-header color when unset.
    item_header_bg_color: WatColor,
    item_header_text_color: WatColor,
    item_header_gradient_end: Option<WatColor>,
    /// Tint for the header's own back/home buttons. Defaults to
    /// `header_text_color` so they match the title they sit beside.
    header_icon_color: WatColor,
    /// Fill behind the fast-scroll rail column. `None` = no fill, so the rail
    /// sits directly on the list background.
    rail_bg_color: Option<WatColor>,
    /// Idle rail letters. Defaults to a muted `item_header_text_color`.
    rail_text_color: WatColor,
    /// The rail letter currently under the finger. Defaults to `selected_color`.
    rail_active_text_color: WatColor,
    stroke_color: Option<WatColor>,
    stroke_width: f32,
    /// Row tint drawn behind the selected item during the
    /// preselect → select → postselect animation. The alpha comes from
    /// `SelectionVisual` (0 → 255 → 0 envelope).
    pub selected_color: WatColor,
    scroll: ScrollController,
    header: Option<HeaderInfo>,
    /// True while a touch is scrubbing the fast-scroll rail. A rail grab is a
    /// separate input channel from the normal press/scroll FSM: it positions
    /// the list absolutely and never selects an item.
    rail_grab: bool,
    /// True for the whole lifetime of a touch that *began* on the rail, even
    /// after it hands off to content dragging. Gates the reverse handoff, so
    /// only a gesture that started on the rail may slide back onto it — a plain
    /// row drag that wanders to the right edge must not become a scrub.
    rail_gesture: bool,
    /// Label of the section the rail is currently parked on. Read by the host
    /// (via `active_section_label`) to drive the drag callout.
    rail_label: Option<String>,
    stack: Vec<StackEntry>,
    back_button: Option<ButtonStuff>,
    home_button: Option<ButtonStuff>,
    level_transition: LevelTransitionState,
    /// Set in `find_grab` when the press lands in the disclosure zone of a
    /// `has_disclosure` item. Cleared in `ungrab_internal` after routing.
    disclosure_pressed: bool,
    /// Mirrors `disclosure_pressed` at press time and stays true through the
    /// full selection animation so `render_list` can draw the chevron-only
    /// highlight instead of the full-row highlight.
    disclosure_selection: bool,
    /// Item index of the current press, for long-press detection.
    pressed_item: Option<usize>,
    /// Wall-clock time when the current item press started.
    press_start: Option<std::time::Instant>,
    /// True once a long-press has fired for the current press; suppresses the
    /// normal tap handler on release.
    long_press_fired: bool,
}

impl ListGizmo {
    /// The source's prefix-sum index, but only when it agrees with `len()`.
    /// Anything else falls back to walking — a stale index would put rows in
    /// the wrong place, which is far worse than being slow.
    fn checked_height_index(ds: &dyn ListDataTrait) -> Option<Rc<Vec<f32>>> {
        ds.height_index().filter(|i| i.len() == ds.len() + 1)
    }

    /// Total content height across all items. O(1) when the source provides
    /// a `height_index`; otherwise walks.
    fn content_height(ds: &dyn ListDataTrait) -> f32 {
        if let Some(index) = Self::checked_height_index(ds) {
            return index.last().copied().unwrap_or(0.0);
        }
        (0..ds.len()).map(|i| ds.item_height(i)).sum()
    }

    /// Which item occupies content-space y `target_y` (where y=0 is the top
    /// of item 0). Returns None if `target_y` is negative or past the end.
    /// O(log n) when the source provides a `height_index`; otherwise walks.
    fn item_at_y(ds: &dyn ListDataTrait, target_y: f32) -> Option<usize> {
        if target_y < 0.0 {
            return None;
        }
        if let Some(index) = Self::checked_height_index(ds) {
            return Self::item_at_y_indexed(&index, target_y);
        }
        let mut acc = 0.0;
        for i in 0..ds.len() {
            let h = ds.item_height(i);
            if target_y < acc + h {
                return Some(i);
            }
            acc += h;
        }
        None
    }

    /// Binary-search a prefix-sum index for the row containing `target_y`.
    /// `index` has `len + 1` entries; the last is the total height, so any
    /// `target_y` at or past it is off the end of the list.
    fn item_at_y_indexed(index: &[f32], target_y: f32) -> Option<usize> {
        let n = index.len().checked_sub(1)?;
        if n == 0 || target_y >= index[n] {
            return None;
        }
        // Largest i with index[i] <= target_y.
        let mut lo = 0usize;
        let mut hi = n - 1;
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if index[mid] <= target_y {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        Some(lo)
    }

    /// Returns (first_visible, last_visible_exclusive, y_of_first_visible).
    /// The y is in content-space (relative to item 0's top). `scroll` is the
    /// current scroll offset (<= 0 in this list model). `list_h` is the height
    /// of the visible list rect.
    /// TODO: prefix-sum cache + binary search if lists ever grow beyond ~a few thousand items.
    fn visible_range(
        ds: &dyn ListDataTrait,
        scroll: f32,
        list_h: f32,
    ) -> (usize, usize, f32) {
        let top_visible = -scroll;
        let bottom_visible = top_visible + list_h;
        let n = ds.len();

        // With a prefix-sum index this is two binary searches instead of a
        // walk over every row above the viewport — which, scrolled deep into
        // a large library, was the single most expensive thing the list did
        // per frame.
        if let Some(index) = Self::checked_height_index(ds) {
            let first = match Self::item_at_y_indexed(&index, top_visible.max(0.0)) {
                Some(i) => i,
                None => return (0, 0, 0.0), // scrolled past the end, or empty
            };
            let mut last_plus_one = first;
            while last_plus_one < n && index[last_plus_one] < bottom_visible {
                last_plus_one += 1;
            }
            return (first, last_plus_one, index[first]);
        }

        let mut first: Option<(usize, f32)> = None;
        let mut last_plus_one = n;
        let mut acc = 0.0;
        for i in 0..n {
            let h = ds.item_height(i);
            let item_bottom = acc + h;
            if first.is_none() && item_bottom > top_visible {
                first = Some((i, acc));
            }
            if acc >= bottom_visible {
                last_plus_one = i;
                break;
            }
            acc += h;
        }
        match first {
            Some((i, y)) => (i, last_plus_one, y),
            None => (0, 0, 0.0), // nothing visible
        }
    }

    /// Section markers for the level currently on top of the stack.
    fn cur_sections(&self) -> Vec<(usize, String)> {
        match self.governing_level() {
            Some(i) => self.stack[i].dsh.data_source.sections(),
            None => Vec::new(),
        }
    }

    /// Stack index of the level whose geometry governs right now — i.e. the one
    /// we're settling into. During a pop that's the *incoming* (previous) level,
    /// not the outgoing top of stack, matching how the scroll shadows pick
    /// theirs. Reading `stack.last()` here instead would size the rail from the
    /// level that's leaving, so the rail would pop in and every row would
    /// re-wrap the instant the transition landed.
    fn governing_level(&self) -> Option<usize> {
        if self.stack.is_empty() {
            return None;
        }
        match &self.level_transition {
            LevelTransitionState::TransitioningOut(_) if self.stack.len() >= 2 => {
                Some(self.stack.len() - 2)
            }
            _ => Some(self.stack.len() - 1),
        }
    }

    /// The two levels involved in a running transition, as
    /// `(outgoing, incoming, t)` where `t` runs 0→1 toward the incoming level.
    /// `None` at rest. Lets the rail cross-fade the same way the header strip
    /// does, instead of the outgoing level's rail vanishing the instant the
    /// governing level flips.
    fn transition_levels(&self) -> Option<(usize, usize, f32)> {
        if self.stack.len() < 2 {
            return None;
        }
        let top = self.stack.len() - 1;
        match &self.level_transition {
            LevelTransitionState::NotTransitioning => None,
            LevelTransitionState::TransitioningIn(t) => Some((top - 1, top, t.value())),
            // A pop runs its transition value 1→0 as the previous level slides
            // back in, so flip it to get progress toward the incoming level.
            LevelTransitionState::TransitioningOut(t) => Some((top, top - 1, 1.0 - t.value())),
        }
    }

    /// Rows rect for one specific stack level, inset by *that level's* own rail.
    /// Mid-transition the two levels can disagree about having a rail, and each
    /// must draw at its own width — sharing one rect makes whichever level is
    /// wrong re-wrap every row for the length of the slide.
    fn rows_rect_for_level(&self, body: &skia_safe::Rect, idx: usize) -> skia_safe::Rect {
        let secs = self.stack[idx].dsh.data_source.sections();
        let rail_w = if secs.len() >= RAIL_MIN_SECTIONS {
            RAIL_WIDTH
        } else {
            0.0
        };
        Rect::from_xywh(body.x(), body.y(), body.width() - rail_w, body.height())
    }

    /// Content-space y of the top of item `index` (y=0 is the top of item 0).
    fn content_y_of_index(ds: &dyn ListDataTrait, index: usize) -> f32 {
        (0..index.min(ds.len())).map(|i| ds.item_height(i)).sum()
    }

    /// Precision-scrub gain for a content drag at list-local x `x`, given the
    /// list width. Distance is measured left of the rail handoff boundary, so the
    /// gain is `PRECISION_MAX_GAIN` the instant the rail hands off and eases down
    /// to `PRECISION_MIN_GAIN` as the finger pulls left. Callers only apply this
    /// to a rail-originated gesture; everyone else uses a flat 1.0.
    fn precision_gain(width: f32, x: f32) -> f32 {
        let ref_x = width - RAIL_WIDTH - RAIL_HANDOFF_SLOP;
        let dist = (ref_x - x).max(0.0);
        let t = (dist / PRECISION_FALLOFF_PX).clamp(0.0, 1.0);
        PRECISION_MIN_GAIN + (PRECISION_MAX_GAIN - PRECISION_MIN_GAIN) * (1.0 - t)
    }

    /// Handle a touch at list-local `local_y` on the fast-scroll rail: pick the
    /// section under the finger, snap the list so that section's header sits at
    /// the top of the body, and record its label for the callout.
    ///
    /// Sections are distributed *evenly* along the rail (not proportionally to
    /// how many items each holds) — the same convention the rendered letters
    /// use, so what you touch is what you get.
    fn rail_scrub(&mut self, nodevec: &Vec<WatNode>, myid: usize, local_y: f32) {
        let sections = self.cur_sections();
        if sections.is_empty() || self.stack.is_empty() {
            return;
        }

        let header_height = self.effective_header_height();
        let body_h = (nodevec[myid].rect.height() - header_height).max(1.0);
        let frac = ((local_y - header_height) / body_h).clamp(0.0, 1.0);
        let n = sections.len();
        // `frac == 1.0` would index one past the end — clamp to the last slot.
        let sec = ((frac * n as f32) as usize).min(n - 1);
        let (item_index, label) = &sections[sec];

        let (view_height, content_height) = self.view_and_content_height(nodevec, myid);
        let target = Self::content_y_of_index(
            self.stack.last().unwrap().dsh.data_source.as_ref(),
            *item_index,
        );

        // Copy the offset out, let the controller clamp it, then write it back —
        // `apply_scroll_offset` needs &mut self.scroll and &mut the offset, which
        // would otherwise be two borrows of `self`.
        let mut offset = self.stack.last().unwrap().scroll_offset;
        self.scroll
            .apply_scroll_offset(-target, view_height, content_height, &mut offset);
        self.stack.last_mut().unwrap().scroll_offset = offset;

        self.rail_label = Some(label.clone());
    }

    /// Draw the A–Z rail: section labels evenly spaced down the right edge,
    /// with the one currently under the finger highlighted.
    fn render_rail(
        &self,
        full_rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
        sections: &[(usize, String)],
        alpha_scale: f32,
    ) {
        if sections.len() < RAIL_MIN_SECTIONS || alpha_scale <= 0.0 {
            return;
        }
        let base_font = match self.primary_font_index {
            Some(i) => resources.get_font_from_index(i),
            None => return,
        };

        let header_height = self.effective_header_height();
        let body_top = full_rect.y() + header_height;
        let body_h = full_rect.height() - header_height;
        let n = sections.len();
        let slot = body_h / n as f32;
        let cx = full_rect.right() - RAIL_WIDTH * 0.5;

        let mut paint = Paint::default();
        paint.set_anti_alias(true);

        // Optional rail background, drawn behind the letters over the full
        // column so it reads as a distinct strip rather than floating glyphs.
        if let Some(bg) = &self.rail_bg_color {
            let c = bg.resolve(resources);
            paint.set_color(Color::from_argb(
                (c.a() as f32 * alpha_scale) as u8,
                c.r(),
                c.g(),
                c.b(),
            ));
            canvas.draw_rect(
                Rect::from_xywh(full_rect.right() - RAIL_WIDTH, body_top, RAIL_WIDTH, body_h),
                &paint,
            );
        }

        let size = (slot * 0.72).clamp(7.0, RAIL_LABEL_MAX_PX);
        let font = skia_safe::Font::from_typeface(base_font.typeface(), size);
        let metrics = font.metrics().1;
        let line_h = metrics.descent - metrics.ascent + metrics.leading;

        let idle_color = self.rail_text_color.resolve(resources);
        let active_color = self.rail_active_text_color.resolve(resources);

        for (i, (_, label)) in sections.iter().enumerate() {
            let active =
                self.rail_grab && self.rail_label.as_deref() == Some(label.as_str());
            // Whatever alpha the configured color carries is respected; only the
            // level-transition fade scales it.
            let c = if active { active_color } else { idle_color };
            paint.set_color(Color::from_argb(
                (c.a() as f32 * alpha_scale) as u8,
                c.r(),
                c.g(),
                c.b(),
            ));
            let shaped = resources.shape_text(&font, label);
            let y = body_top + slot * i as f32 + (slot - line_h) * 0.5 - metrics.ascent;
            if let Some(blob) = &shaped.blob {
                canvas.draw_text_blob(blob, (cx - shaped.width * 0.5, y), &paint);
            }
        }
    }

    /// The section label the rail is parked on, while it's being scrubbed.
    /// `None` when the rail isn't in use — the host shows its drag callout
    /// exactly when this is `Some`.
    pub fn active_section_label(&self) -> Option<String> {
        if self.rail_grab {
            self.rail_label.clone()
        } else {
            None
        }
    }

    fn render_list(
        &self,
        stack_index: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
        rect: &skia_safe::Rect,
    ) {
        let t_total = std::time::Instant::now();
        let mut debug_paint = Paint::default();

        let entry = &self.stack[stack_index];
        let data_source = &entry.dsh.data_source;

        // Give the data source a chance to rebuild its layout cache for the
        // current width. Idempotent when up-to-date.
        let t_ensure = std::time::Instant::now();
        data_source.ensure_layout(resources, rect.width());
        let ensure_elapsed = t_ensure.elapsed();

        canvas.save();
        canvas.clip_rect(rect, skia_safe::ClipOp::Intersect, true);
        canvas.translate((rect.left(), rect.top()));

        let cur_scroll_offset = entry.scroll_offset;
        let (first_visible, last_visible, first_y) =
            Self::visible_range(data_source.as_ref(), cur_scroll_offset, rect.height());

        // Translate so the top of the first visible item sits where it should
        // on screen: its content-space y (`first_y`) plus the scroll offset.
        canvas.translate((0.0, cur_scroll_offset + first_y));

        // Walk from first_visible, accumulating y starting at 0 (the
        // pre-translate puts us at the top of the first visible item).
        // For each row: draw the selection tint (if any) behind it, then
        // hand the row off to the data source with its own rect and
        // current selection alpha.
        let selection = self.scroll.selection_visual();
        let sel_base = self.selected_color.resolve(&resources);
        let mut bg_y = 0.0;
        let mut render_item_total = std::time::Duration::ZERO;
        let mut item_count: usize = 0;
        for n in first_visible..last_visible {
            let h = data_source.item_height(n);
            let row_rect = skia_safe::Rect::from_xywh(0.0, bg_y, rect.width(), h);

            let item_alpha = match &selection {
                SelectionVisual::Preselecting { index, alpha } if *index == n => *alpha,
                SelectionVisual::Selecting { index } if *index == n => 255,
                SelectionVisual::Postselecting { index, alpha } if *index == n => *alpha,
                _ => 0,
            };
            if item_alpha > 0 {
                debug_paint.set_color(Color::from_argb(
                    item_alpha,
                    sel_base.r(),
                    sel_base.g(),
                    sel_base.b(),
                ));
                if self.disclosure_selection {
                    // Square for normal-height rows; elongates naturally for taller rows.
                    let side = (DISCLOSURE_ZONE_WIDTH - 4.0).min(row_rect.height() - 4.0);
                    let zone_cx = row_rect.right() - DISCLOSURE_ZONE_WIDTH / 2.0;
                    let chevron_rect = Rect::from_xywh(
                        zone_cx - side / 2.0,
                        row_rect.top() + (row_rect.height() - side) / 2.0,
                        side,
                        side,
                    );
                    canvas.draw_rrect(
                        RRect::new_rect_xy(chevron_rect, 10.0, 10.0),
                        &debug_paint,
                    );
                } else {
                    canvas.draw_rect(row_rect, &debug_paint);
                }
            }

            let t_item = std::time::Instant::now();
            let (sel_alpha, disc_alpha) = if self.disclosure_selection {
                (0, item_alpha)
            } else {
                (item_alpha, 0)
            };
            data_source.render_item(canvas, &resources, n, &row_rect, sel_alpha, disc_alpha);
            render_item_total += t_item.elapsed();
            item_count += 1;

            bg_y += h;
        }

        canvas.restore();

        if crate::helpers::render_debug_enabled() {
            let total = t_total.elapsed();
            let should_log = LAST_LIST_LOG.with(|c| {
                let now = std::time::Instant::now();
                match c.get() {
                    Some(last)
                        if now.duration_since(last) < std::time::Duration::from_millis(500) =>
                    {
                        false
                    }
                    _ => {
                        c.set(Some(now));
                        true
                    }
                }
            });
            if should_log {
                println!(
                    "[list] render: total={:.1}ms ensure_layout={:.1}ms render_item_sum={:.1}ms items={}",
                    total.as_secs_f64() * 1000.0,
                    ensure_elapsed.as_secs_f64() * 1000.0,
                    render_item_total.as_secs_f64() * 1000.0,
                    item_count,
                );
            }
        }
    }

    fn render_header(
        &self,
        stack_index: usize,
        header_rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        if stack_index < self.stack.len() {
            let entry = &self.stack[stack_index];
            let data_source = &entry.dsh.data_source;

            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(self.header_text_color.resolve(&resources));
            let primary_font = &resources.get_font_from_index(self.primary_font_index.unwrap());

            let metrics = primary_font.metrics().1;
            let ascent = metrics.ascent;
            let descent = metrics.descent;

            // Total line height (useful for layout)
            let leading = metrics.leading;
            let line_height = descent - ascent + leading;
            let text_yoff = (header_rect.height() - line_height) * 0.5 - ascent;

            // Margins from the header edges to where the title may extend.
            // Default to a small inset; buttons on the left/right push these out.
            let mut left_margin = 15.0_f32;
            let mut right_margin = 15.0_f32;

            if stack_index > 0 {
                if let Some(back_button) = &self.back_button {
                    back_button.button.borrow().render_with_rect(
                        &back_button.rect,
                        &canvas,
                        &resources,
                    );
                    left_margin = back_button.rect.right() - header_rect.x() + 6.0;
                }

                if let Some(home_button) = &self.home_button {
                    home_button.button.borrow().render_with_rect(
                        &home_button.rect,
                        &canvas,
                        &resources,
                    );
                    right_margin = header_rect.right() - home_button.rect.left() + 6.0;
                }
            }

            let title_left = header_rect.x() + left_margin;
            let title_right = header_rect.right() - right_margin;
            let available = (title_right - title_left).max(0.0);

            // Every measure here goes through the shared shaped-text cache.
            // The truncation search re-tests the same prefixes on every frame,
            // so after the first frame the whole path is cache hits.
            let title = data_source.header_text();
            let text_width = resources.shape_text(primary_font, title).width;

            let draw_title: String = if text_width <= available {
                title.to_string()
            } else {
                let ellipsis = "…";
                let ew = resources.shape_text(primary_font, ellipsis).width;
                let budget = available - ew;
                let chars: Vec<char> = title.chars().collect();
                let mut lo = 0usize;
                let mut hi = chars.len();
                while lo < hi {
                    let mid = (lo + hi + 1) / 2;
                    let s: String = chars[..mid].iter().collect();
                    let w = resources.shape_text(primary_font, &s).width;
                    if w <= budget { lo = mid; } else { hi = mid - 1; }
                }
                format!("{}{}", chars[..lo].iter().collect::<String>(), ellipsis)
            };

            let shaped = resources.shape_text(primary_font, &draw_title);
            let text_x = title_left + (available - shaped.width) * 0.5;

            if let Some(blob) = &shaped.blob {
                canvas.draw_text_blob(
                    blob,
                    (text_x, header_rect.y() + text_yoff),
                    &paint,
                );
            }
        }
    }

    /// The per-level "natural" header height: full height when the list
    /// was configured with a header AND the level's data source returns
    /// non-empty header text; 0 otherwise.
    fn level_header_height(&self, stack_index: usize) -> f32 {
        let base = match &self.header {
            Some(h) => h.height,
            None => return 0.0,
        };
        // When drilled in, always reserve header space so back/home buttons
        // are positioned correctly even before the title text is known.
        if stack_index > 0 {
            return base;
        }
        match self.stack.get(stack_index) {
            Some(entry) if !entry.dsh.data_source.header_text().is_empty() => base,
            _ => 0.0,
        }
    }

    /// The header height currently on screen — the level's natural height
    /// when at rest, or an eased interpolation between the two involved
    /// levels when a drill-in / drill-back transition is playing. This is
    /// the single source of truth used by both the renderer and hit-testing
    /// so they can never disagree about where the header ends.
    fn effective_header_height(&self) -> f32 {
        if self.stack.is_empty() {
            return 0.0;
        }
        match &self.level_transition {
            LevelTransitionState::NotTransitioning => {
                self.level_header_height(self.stack.len() - 1)
            }
            LevelTransitionState::TransitioningIn(t)
            | LevelTransitionState::TransitioningOut(t) => {
                if self.stack.len() < 2 {
                    self.level_header_height(self.stack.len() - 1)
                } else {
                    let top = self.level_header_height(self.stack.len() - 1);
                    let below = self.level_header_height(self.stack.len() - 2);
                    let v = t.value();
                    below * (1.0 - v) + top * v
                }
            }
        }
    }

    /// Split the list rect into `(body, rows)`. `body` is everything under the
    /// header strip and fills edge-to-edge (so the rail sits on the background);
    /// `rows` is `body` inset by the rail, and is what rows actually draw and
    /// lay out into. `sections` is passed in because scanning for it walks every
    /// item — `render` does it once per frame and shares the result.
    fn layout_rects(
        &self,
        full_rect: &skia_safe::Rect,
        sections: &[(usize, String)],
    ) -> (skia_safe::Rect, skia_safe::Rect) {
        let header_height = self.effective_header_height();
        let rail_w = if sections.len() >= RAIL_MIN_SECTIONS {
            RAIL_WIDTH
        } else {
            0.0
        };
        let body = Rect::from_xywh(
            full_rect.x(),
            full_rect.y() + header_height,
            full_rect.width(),
            full_rect.height() - header_height,
        );
        let rows = Rect::from_xywh(body.x(), body.y(), body.width() - rail_w, body.height());
        (body, rows)
    }

    /// Which section header should be pinned to the top of the body, if any:
    /// `(item_index, y_offset_from_body_top, height)`.
    ///
    /// The offset is normally 0 (flush to the top) but goes negative as the next
    /// section's header arrives and pushes the current one out of view, which is
    /// what makes the swap read as a shove rather than a pop.
    fn sticky_header_at(
        &self,
        level: usize,
        sections: &[(usize, String)],
    ) -> Option<(usize, f32, f32)> {
        if sections.is_empty() || level >= self.stack.len() {
            return None;
        }
        // `sections` must be the set belonging to `level` — indices from one
        // level applied to another's data source would pin the wrong row.
        let entry = &self.stack[level];
        let ds = entry.dsh.data_source.as_ref();
        let scroll_top = -entry.scroll_offset;

        // Find the last section header at or above `scroll_top` (the current
        // section) and the y of the next one (the incoming section, if any).
        // With a prefix-sum index each header's y is a lookup, so this visits
        // only the section rows; otherwise it has to accumulate every row.
        let mut cur: Option<usize> = None;
        let mut next_y: Option<f32> = None;
        if let Some(index) = Self::checked_height_index(ds) {
            for (row, _) in sections {
                let y = index[*row];
                if y <= scroll_top {
                    cur = Some(*row);
                } else {
                    next_y = Some(y);
                    break;
                }
            }
        } else {
            let mut si = 0usize;
            let mut acc = 0.0f32;
            for i in 0..ds.len() {
                if si < sections.len() && sections[si].0 == i {
                    if acc <= scroll_top {
                        cur = Some(i);
                        si += 1;
                    } else {
                        next_y = Some(acc);
                        break;
                    }
                }
                acc += ds.item_height(i);
            }
        }

        let item_index = cur?;
        let h = ds.item_height(item_index);
        let mut y = 0.0;
        if let Some(ny) = next_y {
            let next_screen_y = ny - scroll_top;
            if next_screen_y < h {
                y = next_screen_y - h;
            }
        }
        Some((item_index, y, h))
    }

    /// Draw one level's pinned section header at `alpha`, returning the height
    /// it visibly occupies (0 if there is none) so the caller can push the
    /// scroll shadow below it.
    ///
    /// Reuses the data source's own `render_item`, so the anchored header is
    /// pixel-identical to the inline one it stands in for.
    fn render_sticky_header_at(
        &self,
        level: usize,
        sections: &[(usize, String)],
        rows_rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
        alpha: f32,
    ) -> f32 {
        let Some((item_index, y_off, h)) = self.sticky_header_at(level, sections) else {
            return 0.0;
        };
        let a = (alpha.clamp(0.0, 1.0) * 255.0) as u32;
        if a == 0 {
            return 0.0;
        }
        let rect = Rect::from_xywh(
            rows_rect.left(),
            rows_rect.top() + y_off,
            rows_rect.width(),
            h,
        );
        canvas.save();
        canvas.clip_rect(rows_rect, ClipOp::Intersect, true);
        // Only pay for a layer when actually fading (mid-transition); at rest
        // this draws straight to the canvas.
        let layered = a < 255;
        if layered {
            // Bounded to the header row so the layer stays cheap on the Pi.
            canvas.save_layer_alpha(rect, a);
        }
        self.stack[level]
            .dsh
            .data_source
            .render_item(canvas, resources, item_index, &rect, 0, 0);
        if layered {
            canvas.restore();
        }
        canvas.restore();
        (y_off + h).max(0.0)
    }

    fn render_with_data(
        &self,
        full_rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
        sections: &[(usize, String)],
    ) {
        let header_height = self.effective_header_height();
        let current_has_header = header_height > 0.0;

        let (body_rect, list_rect) = self.layout_rects(full_rect, sections);

        // Fill the list's content area with the configured background
        // color (defaults to white — see `apply_props`).
        let mut debug_paint = Paint::default();
        debug_paint.set_color(self.background_color.resolve(&resources));
        canvas.draw_rect(body_rect, &debug_paint);

        let header_rect = Rect::from_xywh(
            full_rect.x(),
            full_rect.y(),
            full_rect.width(),
            header_height,
        );

        // Draw the header background only when we're actually reserving
        // space for a header on the current level.
        if self.header.is_some() && current_has_header {
            let mut header_bg_paint = Paint::default();
            header_bg_paint.set_anti_alias(true);
            if let Some(end_color) = &self.header_gradient_end {
                let shader = gradient_shader::linear(
                    (
                        Point::new(header_rect.left(), header_rect.top()),
                        Point::new(header_rect.left(), header_rect.bottom()),
                    ),
                    [
                        self.header_bg_color.resolve(&resources),
                        end_color.resolve(&resources),
                    ]
                    .as_ref(),
                    None,
                    TileMode::Clamp,
                    None,
                    None,
                );
                header_bg_paint.set_shader(shader);
            } else {
                header_bg_paint.set_color(self.header_bg_color.resolve(&resources));
            }
            canvas.draw_rect(header_rect, &header_bg_paint);
        }

        match &self.level_transition {
            // Not transitioning -- the normal state -- just draw the list at the top of the stack
            LevelTransitionState::NotTransitioning => {
                let top = self.stack.len() - 1;
                self.render_list(top, &canvas, &resources, &list_rect);
                let entry = &self.stack[top];
                scroll::render_scrollbar(
                    canvas,
                    &list_rect,
                    entry.scroll_offset,
                    Self::content_height(entry.dsh.data_source.as_ref()),
                    self.scroll.last_scroll_activity(),
                );

                if self.header.is_some() {
                    self.render_header(top, &header_rect, &canvas, &resources);
                }
            }

            // If we're transitioning we need to draw both the old and new lists
            LevelTransitionState::TransitioningIn(transition)
            | LevelTransitionState::TransitioningOut(transition) => {
                // this better be true if we're transitioning
                if self.stack.len() >= 2 {
                    let value = transition.value();
                    let alpha = transition.alpha();

                    if self.header.is_some() {
                        canvas.save_layer_alpha(None, alpha as u32);
                        self.render_header(self.stack.len() - 1, &header_rect, &canvas, &resources);
                        canvas.restore();

                        canvas.save_layer_alpha(None, (255 - alpha) as u32);
                        self.render_header(self.stack.len() - 2, &header_rect, &canvas, &resources);
                        canvas.restore();
                    }

                    let hshift = full_rect.width() * value;

                    // Each level at its own width, so neither re-wraps mid-slide
                    // and the incoming one is already correct when it lands.
                    let prev_rect = self.rows_rect_for_level(&body_rect, self.stack.len() - 2);
                    let next_rect = self.rows_rect_for_level(&body_rect, self.stack.len() - 1);

                    canvas.save();
                    canvas.translate((-hshift, 0.0));
                    self.render_list(self.stack.len() - 2, &canvas, &resources, &prev_rect);
                    canvas.restore();

                    canvas.save();
                    canvas.translate((full_rect.width() - hshift, 0.0));
                    self.render_list(self.stack.len() - 1, &canvas, &resources, &next_rect);
                    canvas.restore();
                }
            }
        };

        // Rail last so it sits above the rows. Mid-transition both levels' rails
        // are drawn and cross-faded, so the outgoing one dissolves with its list
        // instead of being cut off the moment the governing level flips.
        match self.transition_levels() {
            None => self.render_rail(full_rect, canvas, resources, &sections, 1.0),
            Some((out_idx, in_idx, t)) => {
                let out_secs = self.stack[out_idx].dsh.data_source.sections();
                let in_secs = self.stack[in_idx].dsh.data_source.sections();
                self.render_rail(full_rect, canvas, resources, &out_secs, 1.0 - t);
                self.render_rail(full_rect, canvas, resources, &in_secs, t);
            }
        }
    }

    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let full_rect = &nodevec[myid].rect;
        canvas.save();

        // Apply the clip
        canvas.clip_rrect(
            RRect::new_rect_xy(full_rect, self.corner_radius, self.corner_radius),
            ClipOp::Intersect,
            true,
        );

        // Scanned once per frame and threaded through everything that needs it
        // — `cur_sections` walks every item, so it must not be called per-use.
        let sections = self.cur_sections();

        // no data -- just fill with the configured background and be done
        if self.stack.len() == 0 {
            let mut fill_paint = Paint::default();
            fill_paint.set_color(self.background_color.resolve(&resources));
            canvas.draw_rect(full_rect, &fill_paint);
        }
        // Actual data here -- let that other function do its thing
        else {
            self.render_with_data(full_rect, &canvas, &resources, &sections);
        }

        canvas.restore();

        if !self.stack.is_empty() {
            let header_height = self.effective_header_height();
            let scroll_view_height = full_rect.height() - header_height;

            // During TransitioningOut we show the *incoming* (previous) level's
            // shadows fading in, so they're fully present the moment the
            // transition finishes — no pop. For TransitioningIn and the
            // at-rest state we use the top-of-stack (current/new level).
            let (scroll_offset, content_height, alpha_scale) =
                match &self.level_transition {
                    LevelTransitionState::NotTransitioning => {
                        let entry = self.stack.last().unwrap();
                        (
                            entry.scroll_offset,
                            Self::content_height(entry.dsh.data_source.as_ref()),
                            1.0f32,
                        )
                    }
                    LevelTransitionState::TransitioningIn(t) => {
                        let entry = self.stack.last().unwrap();
                        (
                            entry.scroll_offset,
                            Self::content_height(entry.dsh.data_source.as_ref()),
                            t.value(),
                        )
                    }
                    LevelTransitionState::TransitioningOut(t) => {
                        // Use the incoming (previous) level when available so
                        // its shadows fade in rather than popping after the pop.
                        if self.stack.len() >= 2 {
                            let prev = &self.stack[self.stack.len() - 2];
                            (
                                prev.scroll_offset,
                                Self::content_height(prev.dsh.data_source.as_ref()),
                                1.0 - t.value(),
                            )
                        } else {
                            let entry = self.stack.last().unwrap();
                            (
                                entry.scroll_offset,
                                Self::content_height(entry.dsh.data_source.as_ref()),
                                t.value(),
                            )
                        }
                    }
                };

            let scroll_top = (-scroll_offset).max(0.0);
            let scroll_bottom =
                (content_height + scroll_offset - scroll_view_height).max(0.0);

            // Anchored section header(s). Mid-transition both levels' headers
            // are drawn and cross-faded — each from its own sections, own data
            // source and own rows rect, since rail presence (and so width) can
            // differ. Skipping this during transitions is what made it pop in.
            //
            // `sticky_visible` is the pinned header's bottom edge, which the
            // shadow sits below. It shrinks to 0 as the next section shoves the
            // header out, and is interpolated across a transition, so the shadow
            // slides to its new home instead of jumping.
            let (body_rect, rows_rect) = self.layout_rects(full_rect, &sections);
            let sticky_visible = match self.transition_levels() {
                None => self.render_sticky_header_at(
                    self.stack.len() - 1,
                    &sections,
                    &rows_rect,
                    canvas,
                    resources,
                    1.0,
                ),
                Some((out_idx, in_idx, t)) => {
                    let out_secs = self.stack[out_idx].dsh.data_source.sections();
                    let in_secs = self.stack[in_idx].dsh.data_source.sections();
                    let out_rect = self.rows_rect_for_level(&body_rect, out_idx);
                    let in_rect = self.rows_rect_for_level(&body_rect, in_idx);
                    let out_h = self.render_sticky_header_at(
                        out_idx,
                        &out_secs,
                        &out_rect,
                        canvas,
                        resources,
                        1.0 - t,
                    );
                    let in_h = self.render_sticky_header_at(
                        in_idx, &in_secs, &in_rect, canvas, resources, t,
                    );
                    out_h * (1.0 - t) + in_h * t
                }
            };

            // Shadows go *below* the anchored header (which is opaque and would
            // otherwise hide the top one entirely), and are trimmed to the rows
            // column so they don't run under the rail. The inner rrect clip in
            // `render_scroll_shadows` still uses the true list shape, so the
            // rounded corners stay correct.
            canvas.save();
            canvas.clip_rect(
                Rect::from_xywh(
                    full_rect.x(),
                    full_rect.y(),
                    rows_rect.width(),
                    full_rect.height(),
                ),
                ClipOp::Intersect,
                true,
            );
            scroll::render_scroll_shadows(
                canvas,
                full_rect,
                self.corner_radius,
                header_height + sticky_visible,
                scroll_top,
                scroll_bottom,
                alpha_scale,
            );
            canvas.restore();
        }

        if let Some(stroke_color) = &self.stroke_color {
            let mut stroke_paint = Paint::default();
            stroke_paint.set_anti_alias(true);
            stroke_paint.set_style(PaintStyle::Stroke);
            stroke_paint.set_stroke_width(self.stroke_width);
            stroke_paint.set_color(stroke_color.resolve(&resources));
            canvas.draw_rrect(
                RRect::new_rect_xy(full_rect, self.corner_radius, self.corner_radius),
                &stroke_paint,
            );
        }
    }

    fn new_empty() -> Self {
        Self {
            text_color: WatColor::from(Color::BLACK),
            pressed_text_color: WatColor::from(Color::WHITE),
            primary_font_index: None,
            secondary_font_index: None,
            header_bg_color: WatColor::from(Color::from_argb(255, 200, 200, 200)),
            header_text_color: WatColor::from(Color::BLACK),
            background_color: WatColor::from(Color::WHITE),
            corner_radius: 10.0,
            header_gradient_end: None,
            item_header_bg_color: WatColor::from(Color::from_argb(255, 200, 200, 200)),
            item_header_text_color: WatColor::from(Color::BLACK),
            item_header_gradient_end: None,
            header_icon_color: WatColor::from(Color::BLACK),
            rail_bg_color: None,
            rail_text_color: WatColor::from(Color::BLACK),
            rail_active_text_color: WatColor::from(Color::BLUE),
            stroke_color: None,
            stroke_width: 1.0,
            selected_color: WatColor::from(Color::BLUE),
            scroll: ScrollController::new(),
            stack: Vec::with_capacity(5),
            header: None,
            rail_grab: false,
            rail_gesture: false,
            rail_label: None,
            back_button: None,
            home_button: None,
            level_transition: LevelTransitionState::NotTransitioning,
            disclosure_pressed: false,
            disclosure_selection: false,
            pressed_item: None,
            press_start: None,
            long_press_fired: false,
        }
    }

    /// Apply immutable prop fields. Preserves all runtime state: scroll
    /// stack, grab/kinetic data, FSM state, header, back button,
    /// level_transition. Header/back-button creation is a one-shot that
    /// lives in `from_parsed`.
    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        // --- The three roots ------------------------------------------------
        //
        // Every other colour on this gizmo derives from one of these, so these
        // are the only three that consult the palette by name. Each takes the
        // host's entry for a conventional role when the palette defines it and
        // a literal otherwise, which is what makes an unstyled list legible on
        // a dark palette instead of black-on-black.
        //
        // The lookup goes through `WatColor::themed`, i.e. the *optional*
        // name lookup. An earlier attempt at palette-name defaults used the
        // loud one, which returns index 0 for an unknown key: it asked for an
        // `action_secondary` that no app defines, so every list omitting the
        // prop logged an error and silently painted with whatever colour
        // sorted first. A missing name must reach the literal, not index 0.
        self.text_color = parse_helpers::get_color_prop(props, "text_color", resources)
            .unwrap_or_else(|| WatColor::themed(roles::INK, Color::BLACK, resources));
        self.background_color = parse_helpers::get_color_prop(props, "background_color", resources)
            .unwrap_or_else(|| WatColor::themed(roles::SURFACE, Color::WHITE, resources));
        self.selected_color = parse_helpers::get_color_prop(props, "selected_color", resources)
            .unwrap_or_else(|| WatColor::themed(roles::ACCENT, Color::BLUE, resources));

        // --- Everything else derives -----------------------------------------
        //
        // Text on a selected row sits on `selected_color`, so it inverts to
        // the surface rather than defaulting to white.
        self.pressed_text_color =
            parse_helpers::get_color_prop(props, "pressed_text_color", resources)
                .unwrap_or(self.background_color);
        self.primary_font_index =
            resources.index_from_font_key(get_string_prop(props, "primary_font"));
        self.secondary_font_index =
            resources.index_from_font_key(get_string_prop(props, "secondary_font"));
        // The header strip is the list's own surface and ink until styled.
        // Undecorated, yes — but legible, which the old grey-and-black was not
        // on any dark palette.
        self.header_bg_color = parse_helpers::get_color_prop(props, "header_bg_color", resources)
            .unwrap_or(self.background_color);
        self.header_text_color =
            parse_helpers::get_color_prop(props, "header_text_color", resources)
                .unwrap_or(self.text_color);
        self.corner_radius = parse_helpers::get_f32_prop(props, "corner_radius").unwrap_or(10.0);
        self.header_gradient_end =
            parse_helpers::get_color_prop(props, "header_gradient_end", resources);
        // Section-header rows: default each to the matching top-header color so
        // they look identical until explicitly overridden.
        self.item_header_bg_color =
            parse_helpers::get_color_prop(props, "item_header_bg_color", resources)
                .unwrap_or(self.header_bg_color);
        self.item_header_text_color =
            parse_helpers::get_color_prop(props, "item_header_text_color", resources)
                .unwrap_or(self.header_text_color);
        self.item_header_gradient_end =
            parse_helpers::get_color_prop(props, "item_header_gradient_end", resources)
                .or(self.header_gradient_end);
        // The header's back/home buttons match the title beside them unless
        // told otherwise. Pushed into the buttons here as well as at
        // construction because a hot reload re-runs only `apply_props` — the
        // buttons themselves are built once and reused.
        self.header_icon_color = parse_helpers::get_color_prop(props, "header_icon_color", resources)
            .unwrap_or(self.header_text_color);
        for bs in [&self.back_button, &self.home_button].into_iter().flatten() {
            bs.button.borrow_mut().set_tint_color(self.header_icon_color);
        }
        self.stroke_color = parse_helpers::get_color_prop(props, "stroke_color", resources);
        self.stroke_width = parse_helpers::get_f32_prop(props, "stroke_width").unwrap_or(1.0);

        // Fast-scroll rail. Each default reproduces the pre-prop appearance
        // exactly, so an unstyled list looks identical to before. A `None`
        // background means no fill — the rail sits on the list background.
        self.rail_bg_color = parse_helpers::get_color_prop(props, "rail_bg_color", resources);
        self.rail_text_color = parse_helpers::get_color_prop(props, "rail_text_color", resources)
            .unwrap_or_else(|| {
                // The default bakes the muting into the color rather than
                // applying it at draw time, so an explicitly-set rail_text_color
                // is honoured verbatim — alpha included — not silently dimmed.
                let base = self.item_header_text_color.resolve(resources);
                WatColor::from(Color::from_argb(
                    RAIL_LETTER_ALPHA,
                    base.r(),
                    base.g(),
                    base.b(),
                ))
            });
        self.rail_active_text_color =
            parse_helpers::get_color_prop(props, "rail_active_text_color", resources)
                .unwrap_or(self.selected_color);
    }

    /// Header strip background color (gradient start). Exposed so a data
    /// source can style non-selectable "section header" rows to match the
    /// list's own header strip.
    pub fn header_bg_color(&self) -> WatColor {
        self.header_bg_color
    }

    /// Optional header background gradient end color (`None` = flat fill).
    pub fn header_gradient_end(&self) -> Option<WatColor> {
        self.header_gradient_end
    }

    /// Header strip text color.
    pub fn header_text_color(&self) -> WatColor {
        self.header_text_color
    }

    /// In-body section-header row background color (gradient start).
    pub fn item_header_bg_color(&self) -> WatColor {
        self.item_header_bg_color
    }

    /// Optional in-body section-header background gradient end (`None` = flat).
    pub fn item_header_gradient_end(&self) -> Option<WatColor> {
        self.item_header_gradient_end
    }

    /// In-body section-header row text color.
    pub fn header_icon_color(&self) -> WatColor {
        self.header_icon_color
    }

    pub fn item_header_text_color(&self) -> WatColor {
        self.item_header_text_color
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<ListGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        let list_gizmo = Rc::new(RefCell::new(g));

        // Optionally set up the header and back/home buttons
        if parse_helpers::get_bool_prop(props, "header").unwrap_or(false) {
            list_gizmo.borrow_mut().header = Some(HeaderInfo { height: 75.0 });

            let list_rect = parse_helpers::get_rect_prop(props).unwrap();

            // The header buttons are drawn and hit-tested in the same
            // parent-local space as the list's own rect (each ancestor frame
            // translates the canvas by its origin before the list draws), so
            // they must be offset by the list's origin. Without this, a list
            // nested below the top of its parent (e.g. inside an overlay card)
            // draws its back/home buttons up at the parent's origin instead of
            // in its own header strip. The +2 vertically centers the 72px
            // button in the 75px header; -74 leaves a 2px right margin.
            let bb_rect = Rect::from_xywh(list_rect.x() + 2.0, list_rect.y() + 2.0, 72.0, 72.0);
            let hb_rect =
                Rect::from_xywh(list_rect.right() - 74.0, list_rect.y() + 2.0, 72.0, 72.0);

            let tint = list_gizmo.borrow().header_icon_color;
            let bb = Self::make_header_button("resources/svg/back_chevron.svg", &resources, bb_rect, tint);
            let hb = Self::make_header_button("resources/svg/house.svg", &resources, hb_rect, tint);

            let list_clone = list_gizmo.clone();
            bb.button.borrow_mut().set_on_pressed(move || {
                list_clone.borrow_mut().pop_dsh();
            });

            let list_clone = list_gizmo.clone();
            hb.button.borrow_mut().set_on_pressed(move || {
                list_clone.borrow_mut().pop_all_dsh();
            });

            list_gizmo.borrow_mut().back_button = Some(bb);
            list_gizmo.borrow_mut().home_button = Some(hb);
        }

        list_gizmo
    }

    fn make_header_button(
        icon_path: &str,
        resources: &Resources,
        rect: Rect,
        tint: WatColor,
    ) -> ButtonStuff {
        let mut props = HashMap::<String, PropType>::new();
        props.insert("icon".to_string(), PropType::Value(icon_path.to_string()));
        let button = ButtonGizmo::from_parsed_with_rect(&props, resources, Some(rect));
        // Set after parsing rather than as a `tint_color` prop: a prop can only
        // carry a literal `Color`, which would bake the palette in and leave
        // these two the one pair of icons that ignores a palette switch. This
        // used to be a hardcoded black, invisible on any dark header strip.
        button.borrow_mut().set_tint_color(tint);
        ButtonStuff {
            rect,
            grabbed: false,
            button,
        }
    }

    /// Initiate a grab on a header button if `pt` lands inside its rect.
    fn try_grab_header_button(bs: &mut Option<ButtonStuff>, pt: skia_safe::Point, myid: usize) -> Option<usize> {
        let bs = bs.as_mut()?;
        if !bs.rect.contains(pt) { return None; }
        let _ = bs.button.borrow_mut().find_grab(0);
        bs.grabbed = true;
        Some(myid)
    }

    /// Release a grabbed header button, returning its Rc so the caller can
    /// invoke ungrab outside any list borrow.
    fn take_grabbed_button(opt: &mut Option<ButtonStuff>) -> Option<Rc<RefCell<ButtonGizmo>>> {
        let bs = opt.as_mut()?;
        if !bs.grabbed { return None; }
        bs.grabbed = false;
        Some(bs.button.clone())
    }

    /// Forward a drag to a grabbed header button. Returns true if it was consumed.
    /// Translates `pt` (list-local) into button-local coords before calling
    /// `grab_moved_with_rect`, which expects the same local space that
    /// standalone button grabs use.
    fn move_grabbed_header_button(opt: &mut Option<ButtonStuff>, pt: skia_safe::Point) -> bool {
        if let Some(bs) = opt.as_mut() {
            if bs.grabbed {
                let local_pt = skia_safe::Point::new(pt.x - bs.rect.left(), pt.y - bs.rect.top());
                bs.button.borrow_mut().grab_moved_with_rect(&bs.rect, local_pt);
                return true;
            }
        }
        false
    }

    pub fn set_data_source(&mut self, dsh: DataSourceAndHandler) {
        self.scroll.reset();
        self.rail_grab = false;
        self.rail_gesture = false;
        self.rail_label = None;
        self.stack = vec![StackEntry {
            scroll_offset: 0.0,
            dsh: dsh,
        }];
    }

    fn cur_stack_mut(&mut self) -> &mut StackEntry {
        self.stack.last_mut().unwrap()
    }

    /// Returns (view_height, content_height) used for scroll clamping and
    /// kinetic termination. Caller must ensure `self.stack` is non-empty.
    fn view_and_content_height(&self, nodevec: &Vec<WatNode>, myid: usize) -> (f32, f32) {
        let header_height = self.effective_header_height();
        let view_height = nodevec[myid].rect.height();
        let content_height =
            Self::content_height(self.stack.last().unwrap().dsh.data_source.as_ref())
                + header_height;
        (view_height, content_height)
    }

    fn cur_scroll_offset(&self) -> f32 {
        if let Some(last) = &self.stack.last() {
            last.scroll_offset
        } else {
            0.0
        }
    }

    /// Still owes frames: a drill-in/out slide, scroll motion or the
    /// scrollbar's fade tail, a press waiting on its long-press timer, an
    /// active rail scrub, or a data source that is itself animating (the
    /// browse spinner).
    pub fn is_animating(&self) -> bool {
        if !matches!(self.level_transition, LevelTransitionState::NotTransitioning) {
            return true;
        }
        if self.scroll.is_animating() || self.rail_grab || self.pressed_item.is_some() {
            return true;
        }
        if let Some(b) = &self.back_button {
            if b.button.borrow().is_animating() {
                return true;
            }
        }
        if let Some(h) = &self.home_button {
            if h.button.borrow().is_animating() {
                return true;
            }
        }
        self.stack
            .iter()
            .any(|e| e.dsh.data_source.is_animating())
    }

    pub fn update(&mut self, nodevec: &Vec<WatNode>, myid: usize) {
        if let Some(back_button) = self.back_button.as_mut() {
            back_button.button.borrow_mut().update();
        }

        if let Some(home_button) = self.home_button.as_mut() {
            home_button.button.borrow_mut().update();
        }

        let finished = match &mut self.level_transition {
            LevelTransitionState::NotTransitioning => false,
            LevelTransitionState::TransitioningIn(transition)
            | LevelTransitionState::TransitioningOut(transition) => {
                transition.update();
                transition.done
            }
        };

        if finished {
            if matches!(self.level_transition, LevelTransitionState::TransitioningOut(_)) {
                self.stack.pop();
            }
            self.level_transition = LevelTransitionState::NotTransitioning;
        }

        if self.stack.is_empty() {
            return;
        }

        let (view_height, content_height) = self.view_and_content_height(nodevec, myid);
        let last = self.stack.last_mut().unwrap();
        self.scroll
            .update(view_height, content_height, &mut last.scroll_offset);

        if !self.long_press_fired {
            if let (Some(idx), Some(start)) = (self.pressed_item, self.press_start) {
                if start.elapsed().as_secs_f32() >= 0.5 {
                    let lph = self.stack.last().and_then(|e| e.dsh.long_press_handler.clone());
                    if let Some(lph) = lph {
                        self.long_press_fired = true;
                        self.scroll.cancel_selection();
                        lph.borrow_mut()(idx);
                    }
                }
            }
        }
    }

    pub fn ungrab(rc: Rc<RefCell<ListGizmo>>) {
        // Detach any grabbed header buttons before invoking their callbacks —
        // the callbacks borrow the list mutably, so we must not hold a borrow here.
        let bb = Self::take_grabbed_button(&mut rc.borrow_mut().back_button);
        let hb = Self::take_grabbed_button(&mut rc.borrow_mut().home_button);
        if let Some(b) = bb { b.borrow_mut().ungrab(); }
        if let Some(h) = hb { h.borrow_mut().ungrab(); }
        rc.borrow_mut().ungrab_internal();
    }

    pub fn ungrab_internal(&mut self) {
        // A rail grab never entered the selection FSM, so there's nothing to
        // release — just drop the rail state (which hides the callout). A touch
        // that handed off to content dragging ends on the normal path below, so
        // clear the gesture flag either way.
        let was_rail = self.rail_grab;
        self.rail_grab = false;
        self.rail_gesture = false;
        self.rail_label = None;
        if was_rail {
            return;
        }

        let fired = self.long_press_fired;
        self.pressed_item = None;
        self.press_start = None;
        self.long_press_fired = false;

        let next_dsh = if !fired {
            if let Some(index) = self.scroll.release() {
                if self.disclosure_pressed {
                    let dh = self.stack.last().and_then(|e| e.dsh.disclosure_handler.clone());
                    dh.and_then(|dh| dh.borrow_mut()(index))
                } else {
                    let mut handler = self.cur_stack_mut().dsh.item_handler.borrow_mut();
                    handler(index)
                }
            } else {
                None
            }
        } else {
            None
        };
        self.disclosure_pressed = false;
        if let Some(next_dsh) = next_dsh {
            self.push_dsh(next_dsh);
        }
    }

    pub fn push_dsh(&mut self, dsh: DataSourceAndHandler) {
        self.level_transition =
            LevelTransitionState::TransitioningIn(Transition::new(true, LEVEL_TRANSITION_TIME));

        self.stack.push(StackEntry {
            scroll_offset: 0.0,
            dsh: dsh,
        });
    }

    pub fn push_dsh_immediate(&mut self, dsh: DataSourceAndHandler) {
        self.level_transition = LevelTransitionState::NotTransitioning;
        self.stack.push(StackEntry {
            scroll_offset: 0.0,
            dsh,
        });
    }

    fn pop_dsh(&mut self) {
        if self.stack.len() <= 1 {
            return;
        }
        self.scroll.reset();
        self.rail_grab = false;
        self.rail_gesture = false;
        self.rail_label = None;
        self.level_transition =
            LevelTransitionState::TransitioningOut(Transition::new(false, LEVEL_TRANSITION_TIME));
    }

    fn pop_all_dsh(&mut self) {
        if self.stack.len() <= 1 {
            return;
        }
        self.scroll.reset();
        self.rail_grab = false;
        self.rail_gesture = false;
        self.rail_label = None;
        // Collapse intermediate levels so the transition goes directly from the
        // current level to root, rather than stepping through each one.
        if self.stack.len() > 2 {
            let current = self.stack.pop().unwrap();
            self.stack.truncate(1);
            self.stack.push(current);
        }
        self.level_transition =
            LevelTransitionState::TransitioningOut(Transition::new(false, LEVEL_TRANSITION_TIME));
    }

    pub fn find_grab(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        in_pt: skia_safe::Point,
    ) -> Option<usize> {
        let header_height = self.effective_header_height();

        let pt = skia_safe::Point {
            x: in_pt.x,
            y: in_pt.y - header_height,
        };

        // `in_pt` arrives list-local (ancestor frames subtract their origin as
        // they recurse), but the header buttons store parent-local rects so
        // they line up with what `render_header` draws. Convert back to
        // parent-local for the button hit-test.
        let full_rect = nodevec[myid].rect;
        let header_pt = skia_safe::Point::new(in_pt.x + full_rect.x(), in_pt.y + full_rect.y());

        if self.stack.len() > 1
            && matches!(self.level_transition, LevelTransitionState::NotTransitioning)
        {
            if let Some(id) = Self::try_grab_header_button(&mut self.back_button, header_pt, myid) {
                return Some(id);
            }
            if let Some(id) = Self::try_grab_header_button(&mut self.home_button, header_pt, myid) {
                return Some(id);
            }
        }

        if self.stack.is_empty() {
            return None;
        }
        // Ignore header clicks for now
        if in_pt.y < header_height {
            return None;
        }

        // Only hit-test rail / anchored header at rest. Mid-transition the
        // governing level isn't the top of stack, but `rail_scrub` positions
        // `stack.last()` — so scrubbing then would move the wrong list.
        let at_rest = matches!(
            self.level_transition,
            LevelTransitionState::NotTransitioning
        );
        let sections = if at_rest {
            self.cur_sections()
        } else {
            Vec::new()
        };

        // The fast-scroll rail owns the right edge and takes precedence over row
        // hits — it overlays the same x-range the disclosure zone would use.
        // A rail grab bypasses the selection FSM entirely (see `rail_scrub`).
        let rail_width = if sections.len() >= RAIL_MIN_SECTIONS {
            RAIL_WIDTH
        } else {
            0.0
        };
        if rail_width > 0.0 && in_pt.x >= nodevec[myid].rect.width() - rail_width {
            self.rail_grab = true;
            self.rail_gesture = true;
            // Belt-and-braces: `update` fires the long-press handler off these,
            // and a rail scrub easily outlasts the 0.5s threshold. Clearing them
            // here means a rail drag can never masquerade as a held row.
            self.pressed_item = None;
            self.press_start = None;
            // Grabbing the rail mid-fling must kill the fling: the rail writes
            // the offset directly, and a live kinetic scroll would keep adding
            // velocity to it every frame and drag us off the chosen section.
            self.scroll.stop_motion();
            self.rail_scrub(nodevec, myid, in_pt.y);
            return Some(myid);
        }

        let cur_scroll_offset = self.cur_scroll_offset();

        // The anchored header is opaque and covers a row it doesn't belong to,
        // so a tap on it must not reach that row. Treat the band as dead space:
        // no selection, but still draggable so you can scroll away from it.
        // Gated to at-rest above (`sections` is empty mid-transition), so the
        // top of stack is the governing level here.
        if let Some((_, y_off, h)) = self.sticky_header_at(self.stack.len() - 1, &sections) {
            let y_rel = in_pt.y - header_height;
            if y_rel >= y_off && y_rel < y_off + h {
                self.pressed_item = None;
                self.press_start = None;
                self.long_press_fired = false;
                self.disclosure_pressed = false;
                self.disclosure_selection = false;
                self.scroll.press(pt, None, cur_scroll_offset);
                return Some(myid);
            }
        }

        let data_source = self.stack.last().unwrap().dsh.data_source.clone();

        // Figure out which item (if any) the tap lands on. A tap in the
        // whitespace past the last item, or on a non-selectable item, means
        // `hit = None` and the controller decides what to do.
        let item_at = Self::item_at_y(data_source.as_ref(), pt.y - cur_scroll_offset);
        // Measured in list-local space against the body's right edge (which the
        // rail insets), so the hit zone lines up with the chevron `render_item`
        // actually draws at `row_rect.right() - DISCLOSURE_ZONE_WIDTH`.
        let body_right = nodevec[myid].rect.width() - rail_width;
        let in_disclosure_zone = body_right - in_pt.x < DISCLOSURE_ZONE_WIDTH;

        let hit = match item_at {
            Some(idx) if data_source.is_selectable(idx) => {
                self.disclosure_pressed =
                    in_disclosure_zone && data_source.has_disclosure(idx);
                self.disclosure_selection = self.disclosure_pressed;
                Some(idx)
            }
            _ => {
                self.disclosure_pressed = false;
                self.disclosure_selection = false;
                None
            }
        };

        self.pressed_item = hit;
        self.press_start = hit.map(|_| std::time::Instant::now());
        self.long_press_fired = false;

        if self.scroll.press(pt, hit, cur_scroll_offset) {
            Some(myid)
        } else {
            None
        }
    }

    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, in_pt: skia_safe::Point) {
        // Header buttons store parent-local rects; `in_pt` is list-local — see
        // the matching conversion in `find_grab`.
        let full_rect = nodevec[myid].rect;
        let header_pt = skia_safe::Point::new(in_pt.x + full_rect.x(), in_pt.y + full_rect.y());
        if Self::move_grabbed_header_button(&mut self.back_button, header_pt) { return; }
        if Self::move_grabbed_header_button(&mut self.home_button, header_pt) { return; }

        if self.stack.is_empty() {
            return;
        }

        // Rail scrub: keep re-picking the section under the finger. Never falls
        // through to grab-scroll, so sliding the rail can't also fling the list.
        if self.rail_grab {
            // Handoff: slide left off the rail and the same touch becomes an
            // ordinary 1:1 content drag — jump to a section and fine-tune within
            // it without lifting. `RAIL_HANDOFF_SLOP` keeps a wobble at the
            // rail's edge from tripping it. One-way by design: once you're
            // dragging content, sliding back doesn't re-arm the rail.
            let rail_left = nodevec[myid].rect.width() - RAIL_WIDTH;
            if in_pt.x < rail_left - RAIL_HANDOFF_SLOP {
                self.rail_grab = false;
                self.rail_label = None; // hides the callout
                let header_height = self.effective_header_height();
                let anchor = skia_safe::Point {
                    x: in_pt.x,
                    y: in_pt.y - header_height,
                };
                // Anchor on the *current* point and offset so the content
                // doesn't jump on the frame we take over.
                let offset = self.cur_scroll_offset();
                self.scroll.begin_grab_scroll(anchor, offset);
                return;
            }
            self.rail_scrub(nodevec, myid, in_pt.y);
            return;
        }

        // Reverse handoff: a touch that began on the rail may slide back onto it
        // and resume section jumping. Re-entry needs the finger fully back inside
        // the rail (vs. `RAIL_HANDOFF_SLOP` past its edge to leave) — that gap is
        // hysteresis, so jitter near the boundary can't flap between snapping and
        // dragging. Crossing back *does* jump the list, because rail mode is
        // absolute: your current y picks the section, exactly as a fresh touch
        // there would. The callout reappears immediately to say where you landed.
        if self.rail_gesture && !self.stack.is_empty() {
            let rail_left = nodevec[myid].rect.width() - RAIL_WIDTH;
            if in_pt.x >= rail_left {
                self.rail_grab = true;
                // Drop the body drag's anchor + accumulated velocity, so lifting
                // from the rail can't fling and `update` won't ease a stale target.
                self.scroll.stop_motion();
                self.rail_scrub(nodevec, myid, in_pt.y);
                return;
            }
        }

        let header_height = self.effective_header_height();
        let pt = skia_safe::Point {
            x: in_pt.x,
            y: in_pt.y - header_height,
        };

        // If the finger drifts off the originally pressed item, cancel the
        // long press timer so it can't fire while the touch is elsewhere.
        if !self.long_press_fired && self.press_start.is_some() {
            let item_now = self.stack.last().and_then(|e| {
                Self::item_at_y(e.dsh.data_source.as_ref(), pt.y - e.scroll_offset)
            });
            if item_now != self.pressed_item {
                self.press_start = None;
            }
        }

        // Distance-from-rail precision, but *only* for a gesture that began on
        // the rail (`rail_gesture`) and has since handed off to dragging. A plain
        // row drag — one that never touched the rail — stays a flat 1:1 scroll,
        // exactly as before. `precision_gain` peaks at `PRECISION_MAX_GAIN` right
        // at the handoff boundary; the takeover still has no position jump (the
        // offset integrates from the anchor), only a faster initial follow.
        let gain = if self.rail_gesture {
            Self::precision_gain(nodevec[myid].rect.width(), in_pt.x)
        } else {
            1.0
        };

        let (view_height, content_height) = self.view_and_content_height(nodevec, myid);
        let last = self.stack.last_mut().unwrap();
        self.scroll
            .drag(pt, gain, view_height, content_height, &mut last.scroll_offset);
    }
}

#[cfg(test)]
mod height_index_tests {
    use super::*;

    /// Same rows either way; `indexed` only decides whether the prefix-sum
    /// fast path or the walking fallback gets exercised. Any disagreement
    /// between the two is a bug in the fast path.
    struct Fake {
        heights: Vec<f32>,
        indexed: bool,
    }

    impl Fake {
        fn new(heights: Vec<f32>, indexed: bool) -> Self {
            Self { heights, indexed }
        }
    }

    impl ListDataTrait for Fake {
        fn len(&self) -> usize {
            self.heights.len()
        }
        fn item_height(&self, index: usize) -> f32 {
            self.heights[index]
        }
        fn render_item(
            &self,
            _canvas: &skia_safe::canvas::Canvas,
            _resources: &Resources,
            _index: usize,
            _rect: &skia_safe::Rect,
            _selection_alpha: u8,
            _disclosure_alpha: u8,
        ) {
        }
        fn height_index(&self) -> Option<Rc<Vec<f32>>> {
            if !self.indexed {
                return None;
            }
            let mut offsets = Vec::with_capacity(self.heights.len() + 1);
            let mut acc = 0.0;
            offsets.push(acc);
            for h in &self.heights {
                acc += h;
                offsets.push(acc);
            }
            Some(Rc::new(offsets))
        }
    }

    fn cases() -> Vec<Vec<f32>> {
        vec![
            vec![],
            vec![50.0],
            vec![50.0; 40],
            // Mixed heights, like a browse list with short section headers
            // among two-line rows.
            (0..60)
                .map(|i| if i % 7 == 0 { 32.0 } else { 76.0 })
                .collect(),
        ]
    }

    #[test]
    fn indexed_matches_walking() {
        for heights in cases() {
            let walk = Fake::new(heights.clone(), false);
            let idx = Fake::new(heights.clone(), true);
            let total: f32 = heights.iter().sum();

            assert_eq!(
                ListGizmo::content_height(&walk),
                ListGizmo::content_height(&idx),
                "content_height disagrees for {} rows",
                heights.len()
            );

            let mut y = -40.0;
            while y < total + 40.0 {
                assert_eq!(
                    ListGizmo::item_at_y(&walk, y),
                    ListGizmo::item_at_y(&idx, y),
                    "item_at_y disagrees at y={y} for {} rows",
                    heights.len()
                );
                y += 7.0;
            }

            for &list_h in &[0.0f32, 1.0, 100.0, 480.0, 5000.0] {
                let mut scroll = 40.0;
                while scroll > -(total + 80.0) {
                    assert_eq!(
                        ListGizmo::visible_range(&walk, scroll, list_h),
                        ListGizmo::visible_range(&idx, scroll, list_h),
                        "visible_range disagrees at scroll={scroll} list_h={list_h} \
                         for {} rows",
                        heights.len()
                    );
                    scroll -= 13.0;
                }
            }
        }
    }

    #[test]
    fn inconsistent_index_falls_back_to_walking() {
        struct Liar;
        impl ListDataTrait for Liar {
            fn len(&self) -> usize {
                3
            }
            fn item_height(&self, _index: usize) -> f32 {
                10.0
            }
            fn render_item(
                &self,
                _c: &skia_safe::canvas::Canvas,
                _r: &Resources,
                _i: usize,
                _rect: &skia_safe::Rect,
                _s: u8,
                _d: u8,
            ) {
            }
            fn height_index(&self) -> Option<Rc<Vec<f32>>> {
                // Stale: describes 10 rows while len() says 3.
                Some(Rc::new((0..=10).map(|i| i as f32 * 10.0).collect()))
            }
        }
        // The walking answer (3 rows x 10px) must win over the stale index.
        assert_eq!(ListGizmo::content_height(&Liar), 30.0);
        assert_eq!(ListGizmo::visible_range(&Liar, 0.0, 100.0), (0, 3, 0.0));
    }
}
