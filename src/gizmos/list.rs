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

/// Cap on the rail's letter size, so a short list with few sections doesn't
/// render absurdly large letters in its tall slots.
const RAIL_LABEL_MAX_PX: f32 = 15.0;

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
    /// Total content height across all items.
    /// TODO: prefix-sum cache if lists ever grow beyond ~a few thousand items.
    fn content_height(ds: &dyn ListDataTrait) -> f32 {
        (0..ds.len()).map(|i| ds.item_height(i)).sum()
    }

    /// Which item occupies content-space y `target_y` (where y=0 is the top
    /// of item 0). Returns None if `target_y` is negative or past the end.
    /// TODO: prefix-sum cache + binary search if lists ever grow beyond ~a few thousand items.
    fn item_at_y(ds: &dyn ListDataTrait, target_y: f32) -> Option<usize> {
        if target_y < 0.0 {
            return None;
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
        match self.stack.last() {
            Some(e) => e.dsh.data_source.sections(),
            None => Vec::new(),
        }
    }

    /// Whether the current level shows a fast-scroll rail.
    fn has_rail(&self) -> bool {
        self.cur_sections().len() >= RAIL_MIN_SECTIONS
    }

    /// Horizontal space reserved on the right for the rail (0 when absent).
    /// The list body is narrowed by this so rows and the rail never overlap.
    fn rail_width(&self) -> f32 {
        if self.has_rail() {
            RAIL_WIDTH
        } else {
            0.0
        }
    }

    /// Content-space y of the top of item `index` (y=0 is the top of item 0).
    fn content_y_of_index(ds: &dyn ListDataTrait, index: usize) -> f32 {
        (0..index.min(ds.len())).map(|i| ds.item_height(i)).sum()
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
    ) {
        if sections.len() < RAIL_MIN_SECTIONS {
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

        let size = (slot * 0.72).clamp(7.0, RAIL_LABEL_MAX_PX);
        let font = skia_safe::Font::from_typeface(base_font.typeface(), size);
        let metrics = font.metrics().1;
        let line_h = metrics.descent - metrics.ascent + metrics.leading;

        let base = self.item_header_text_color.resolve(resources);
        let active_color = self.selected_color.resolve(resources);

        let mut paint = Paint::default();
        paint.set_anti_alias(true);

        for (i, (_, label)) in sections.iter().enumerate() {
            let active =
                self.rail_grab && self.rail_label.as_deref() == Some(label.as_str());
            paint.set_color(if active {
                active_color
            } else {
                // Muted: the rail is an affordance, not content.
                Color::from_argb(150, base.r(), base.g(), base.b())
            });
            let (w, _) = font.measure_str(label, Some(&paint));
            let y = body_top + slot * i as f32 + (slot - line_h) * 0.5 - metrics.ascent;
            canvas.draw_str(label, Point::new(cx - w * 0.5, y), &font, &paint);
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

            let title = data_source.header_text();
            let (text_width, _) = primary_font.measure_str(title, Some(&paint));

            let draw_title: String = if text_width <= available {
                title.to_string()
            } else {
                let ellipsis = "…";
                let (ew, _) = primary_font.measure_str(ellipsis, Some(&paint));
                let budget = available - ew;
                let chars: Vec<char> = title.chars().collect();
                let mut lo = 0usize;
                let mut hi = chars.len();
                while lo < hi {
                    let mid = (lo + hi + 1) / 2;
                    let s: String = chars[..mid].iter().collect();
                    let (w, _) = primary_font.measure_str(&s, Some(&paint));
                    if w <= budget { lo = mid; } else { hi = mid - 1; }
                }
                format!("{}{}", chars[..lo].iter().collect::<String>(), ellipsis)
            };

            let (draw_width, _) = primary_font.measure_str(&draw_title, Some(&paint));
            let text_x = title_left + (available - draw_width) * 0.5;

            canvas.draw_str(
                &draw_title,
                Point::new(text_x, header_rect.y() + text_yoff),
                &primary_font,
                &paint,
            );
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

    fn render_with_data(
        &self,
        full_rect: &skia_safe::Rect,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let header_height = self.effective_header_height();
        let current_has_header = header_height > 0.0;

        // Scanned once per frame and reused for both the body inset and the
        // rail draw — `cur_sections` walks every item, so don't call it twice.
        let sections = self.cur_sections();
        let rail_w = if sections.len() >= RAIL_MIN_SECTIONS {
            RAIL_WIDTH
        } else {
            0.0
        };

        // Body area. When a fast-scroll rail is present the rows are inset by
        // its width (the rail shares the right edge with the disclosure zone),
        // but the background still fills edge-to-edge so the rail sits on it.
        let body_rect = Rect::from_xywh(
            full_rect.x(),
            full_rect.y() + header_height,
            full_rect.width(),
            full_rect.height() - header_height,
        );
        let list_rect = Rect::from_xywh(
            body_rect.x(),
            body_rect.y(),
            body_rect.width() - rail_w,
            body_rect.height(),
        );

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

                    canvas.save();
                    canvas.translate((-hshift, 0.0));
                    self.render_list(self.stack.len() - 2, &canvas, &resources, &list_rect);
                    canvas.restore();

                    canvas.save();
                    canvas.translate((full_rect.width() - hshift, 0.0));
                    self.render_list(self.stack.len() - 1, &canvas, &resources, &list_rect);
                    canvas.restore();
                }
            }
        };

        // Rail last so it sits above the rows. Only at rest — mid-transition
        // the two levels have different sections and a rail would be ambiguous.
        if matches!(self.level_transition, LevelTransitionState::NotTransitioning) {
            self.render_rail(full_rect, canvas, resources, &sections);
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

        // no data -- just fill with the configured background and be done
        if self.stack.len() == 0 {
            let mut fill_paint = Paint::default();
            fill_paint.set_color(self.background_color.resolve(&resources));
            canvas.draw_rect(full_rect, &fill_paint);
        }
        // Actual data here -- let that other function do its thing
        else {
            self.render_with_data(full_rect, &canvas, &resources);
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
            scroll::render_scroll_shadows(
                canvas,
                full_rect,
                self.corner_radius,
                header_height,
                scroll_top,
                scroll_bottom,
                alpha_scale,
            );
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
            stroke_color: None,
            stroke_width: 1.0,
            selected_color: WatColor::from(Color::BLUE),
            scroll: ScrollController::new(),
            stack: Vec::with_capacity(5),
            header: None,
            rail_grab: false,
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
        self.text_color = parse_helpers::get_color_prop(props, "text_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::BLACK));
        self.pressed_text_color =
            parse_helpers::get_color_prop(props, "pressed_text_color", resources)
                .unwrap_or_else(|| WatColor::from(Color::WHITE));
        self.primary_font_index =
            resources.index_from_font_key(get_string_prop(props, "primary_font"));
        self.secondary_font_index =
            resources.index_from_font_key(get_string_prop(props, "secondary_font"));
        self.header_bg_color = parse_helpers::get_color_prop(props, "header_bg_color", resources)
            .unwrap_or_else(|| WatColor::from_name("action_secondary".to_string(), resources));
        self.header_text_color =
            parse_helpers::get_color_prop(props, "header_text_color", resources)
                .unwrap_or_else(|| WatColor::from(Color::BLACK));
        self.background_color = parse_helpers::get_color_prop(props, "background_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::WHITE));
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
        self.stroke_color = parse_helpers::get_color_prop(props, "stroke_color", resources);
        self.stroke_width = parse_helpers::get_f32_prop(props, "stroke_width").unwrap_or(1.0);
        self.selected_color = parse_helpers::get_color_prop(props, "selected_color", resources)
            .unwrap_or_else(|| WatColor::from(Color::BLUE));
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

            let bb = Self::make_header_button("resources/svg/back_chevron.svg", &resources, bb_rect);
            let hb = Self::make_header_button("resources/svg/house.svg", &resources, hb_rect);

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

    fn make_header_button(icon_path: &str, resources: &Resources, rect: Rect) -> ButtonStuff {
        let mut props = HashMap::<String, PropType>::new();
        props.insert("icon".to_string(), PropType::Value(icon_path.to_string()));
        props.insert("tint_color".to_string(), PropType::Color(Color::from_argb(255, 0, 0, 0)));
        ButtonStuff {
            rect,
            grabbed: false,
            button: ButtonGizmo::from_parsed_with_rect(&props, resources, Some(rect)),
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
        // release — just drop the rail state (which hides the callout).
        if self.rail_grab {
            self.rail_grab = false;
            self.rail_label = None;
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

        // The fast-scroll rail owns the right edge and takes precedence over row
        // hits — it overlays the same x-range the disclosure zone would use.
        // A rail grab bypasses the selection FSM entirely (see `rail_scrub`).
        let rail_width = self.rail_width();
        if rail_width > 0.0 && in_pt.x >= nodevec[myid].rect.width() - rail_width {
            self.rail_grab = true;
            // Belt-and-braces: `update` fires the long-press handler off these,
            // and a rail scrub easily outlasts the 0.5s threshold. Clearing them
            // here means a rail drag can never masquerade as a held row.
            self.pressed_item = None;
            self.press_start = None;
            self.rail_scrub(nodevec, myid, in_pt.y);
            return Some(myid);
        }

        let cur_scroll_offset = self.cur_scroll_offset();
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
            self.rail_scrub(nodevec, myid, in_pt.y);
            return;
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

        let (view_height, content_height) = self.view_and_content_height(nodevec, myid);
        let last = self.stack.last_mut().unwrap();
        self.scroll
            .drag(pt, view_height, content_height, &mut last.scroll_offset);
    }
}
