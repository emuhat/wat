use crate::base::PropType;
use crate::base::Resources;
use crate::color::{roles, WatColor};
use crate::helpers::scroll::{self, ScrollController, SelectionVisual};
use crate::node::WatNode;
use crate::parse_helpers;
use skia_safe::{ClipOp, Color, Paint, PaintStyle, Point, RRect, Rect};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

// Diagnostic [grid] render timing, gated behind `render_debug_enabled()`
// (WAT_SCROLL_DEBUG / neptune --stats). Rate-limited to ~2/sec so the log stays
// readable while still reflecting live frame costs.
thread_local! {
    static LAST_GRID_LOG: std::cell::Cell<Option<std::time::Instant>> =
        std::cell::Cell::new(None);
}

/// Data source for a grid. Renders one cell at a time; the gizmo owns the
/// cell rects and hands them to the data source.
pub trait GridDataTrait {
    fn len(&self) -> usize;

    /// Render the cell at `index` into `rect` (in the canvas' current
    /// translated coord space — caller has already positioned `rect` for
    /// the cell, no extra translate needed).
    ///
    /// `selection_alpha` goes 0 → 255 → 0 through the press → select →
    /// release cycle (same timing as `ListGizmo`'s row-tint animation).
    /// Data sources can use it to blend their cell's colors with a
    /// highlighted variant; `0` means unselected.
    fn render_cell(
        &self,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
        index: usize,
        rect: &Rect,
        selection_alpha: u8,
    );

    fn is_selectable(&self, _index: usize) -> bool {
        true
    }

    /// Optional hook if the data source wants to precompute anything based
    /// on the current grid rect. Called once per render.
    fn ensure_layout(&self, _resources: &Resources, _rect: &Rect) {}

    // --- Header rows ---
    // Full-width rows rendered above the cell grid, scrolling with content.
    // Default implementation returns 0 headers, so existing data sources
    // need no changes.

    fn header_count(&self) -> usize { 0 }

    fn header_height(&self, _index: usize) -> f32 { 60.0 }

    fn render_header(
        &self,
        _canvas: &skia_safe::canvas::Canvas,
        _resources: &Resources,
        _index: usize,
        _rect: &Rect,
        _selection_alpha: u8,
    ) {}

    fn is_header_selectable(&self, _index: usize) -> bool { true }
}

pub struct GridGizmo {
    cell_width: f32,
    cell_height: f32,
    cell_gap_x: f32,
    cell_gap_y: f32,
    padding: f32,
    /// When `Some(N)`, lock column count to N and derive cell width from the
    /// available inner width (ignoring `cell_width`). When `None`, the column
    /// count is derived from `cell_width`.
    forced_columns: Option<usize>,
    background_color: WatColor,
    stroke_color: Option<WatColor>,
    stroke_width: f32,
    /// Optional per-grid color overrides surfaced for data sources. The
    /// grid itself doesn't paint these — `PresetsDataSource` (and any other
    /// consumer) reads them via the accessor methods and falls back to the
    /// theme's color table if unset.
    tile_base: Option<WatColor>,
    tile_selected: Option<WatColor>,
    text_color: Option<WatColor>,
    pressed_text_color: Option<WatColor>,
    scroll: ScrollController,
    scroll_offset: f32,
    data_source: Option<Rc<dyn GridDataTrait>>,
    on_selected: Option<Box<dyn FnMut(usize)>>,
    on_header_selected: Option<Box<dyn FnMut(usize)>>,
}

impl GridGizmo {
    fn new_empty() -> Self {
        Self {
            cell_width: 100.0,
            cell_height: 100.0,
            cell_gap_x: 10.0,
            cell_gap_y: 10.0,
            padding: 10.0,
            forced_columns: None,
            background_color: WatColor::from(Color::WHITE),
            stroke_color: None,
            stroke_width: 1.0,
            tile_base: None,
            tile_selected: None,
            text_color: None,
            pressed_text_color: None,
            scroll: ScrollController::new(),
            scroll_offset: 0.0,
            data_source: None,
            on_selected: None,
            on_header_selected: None,
        }
    }

    /// The grid's fill. Exposed for tests and for hosts that want to match a
    /// sibling surface to it.
    pub fn background_color(&self) -> WatColor {
        self.background_color
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        self.cell_width = parse_helpers::get_f32_prop(props, "cell_width").unwrap_or(100.0);
        self.cell_height = parse_helpers::get_f32_prop(props, "cell_height").unwrap_or(100.0);
        // `cell_gap` sets both axes; `cell_gap_x`/`cell_gap_y` override per-axis.
        let gap = parse_helpers::get_f32_prop(props, "cell_gap").unwrap_or(10.0);
        self.cell_gap_x = parse_helpers::get_f32_prop(props, "cell_gap_x").unwrap_or(gap);
        self.cell_gap_y = parse_helpers::get_f32_prop(props, "cell_gap_y").unwrap_or(gap);
        self.padding = parse_helpers::get_f32_prop(props, "padding").unwrap_or(10.0);
        self.forced_columns = parse_helpers::get_usize_prop(props, "columns").filter(|n| *n > 0);
        self.background_color = parse_helpers::get_color_prop(props, "background_color", resources)
            .unwrap_or_else(|| WatColor::themed(roles::SURFACE, Color::WHITE, resources));
        self.stroke_color = parse_helpers::get_color_prop(props, "stroke_color", resources);
        self.stroke_width = parse_helpers::get_f32_prop(props, "stroke_width").unwrap_or(1.0);
        self.tile_base = parse_helpers::get_color_prop(props, "tile_base", resources);
        self.tile_selected = parse_helpers::get_color_prop(props, "tile_selected", resources);
        self.text_color = parse_helpers::get_color_prop(props, "text_color", resources);
        self.pressed_text_color =
            parse_helpers::get_color_prop(props, "pressed_text_color", resources);
    }

    /// Resolved `tile_base` override (None if the Lua prop wasn't set).
    pub fn tile_base(&self, resources: &Resources) -> Option<Color> {
        self.tile_base.as_ref().map(|c| c.resolve(resources))
    }

    /// Resolved `tile_selected` override (None if the Lua prop wasn't set).
    pub fn tile_selected(&self, resources: &Resources) -> Option<Color> {
        self.tile_selected.as_ref().map(|c| c.resolve(resources))
    }

    /// Resolved `text_color` override (None if the Lua prop wasn't set).
    pub fn text_color(&self, resources: &Resources) -> Option<Color> {
        self.text_color.as_ref().map(|c| c.resolve(resources))
    }

    /// Resolved `pressed_text_color` override (None if the Lua prop wasn't set).
    pub fn pressed_text_color(&self, resources: &Resources) -> Option<Color> {
        self.pressed_text_color.as_ref().map(|c| c.resolve(resources))
    }

    /// Resolved `stroke_color` override (None if the Lua prop wasn't set).
    pub fn stroke_color_override(&self, resources: &Resources) -> Option<Color> {
        self.stroke_color.as_ref().map(|c| c.resolve(resources))
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<GridGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }

    /// Still owes frames: scroll motion, selection animation, or the
    /// scrollbar's fade tail.
    pub fn is_animating(&self) -> bool {
        self.scroll.is_animating()
    }

    pub fn set_data_source(&mut self, ds: Rc<dyn GridDataTrait>) {
        self.scroll.reset();
        self.scroll_offset = 0.0;
        self.data_source = Some(ds);
    }

    pub fn set_on_selected<F>(&mut self, f: F)
    where
        F: FnMut(usize) + 'static,
    {
        self.on_selected = Some(Box::new(f));
    }

    pub fn set_on_header_selected<F>(&mut self, f: F)
    where
        F: FnMut(usize) + 'static,
    {
        self.on_header_selected = Some(Box::new(f));
    }

    // --- Header layout helpers ---

    /// Total y-offset consumed by all header rows (including one `cell_gap_y`
    /// below each header). This value is added to every cell row's y position
    /// so cells start below all headers, with the same gap as between rows.
    fn header_block_height(&self) -> f32 {
        let ds = match self.data_source.as_ref() {
            Some(d) => d,
            None => return 0.0,
        };
        let n = ds.header_count();
        if n == 0 {
            return 0.0;
        }
        (0..n).map(|i| ds.header_height(i) + self.cell_gap_y).sum()
    }

    /// Rect for header `index` in content space (y=0 is content top).
    fn header_rect(&self, rect: &Rect, index: usize) -> Rect {
        let ds = self.data_source.as_ref().unwrap();
        let inner_w = rect.width() - 2.0 * self.padding;
        let mut y = self.padding;
        for i in 0..index {
            y += ds.header_height(i) + self.cell_gap_y;
        }
        Rect::from_xywh(self.padding, y, inner_w, ds.header_height(index))
    }

    /// Hit-test `content_pt` against header rects. Returns the header index
    /// if the point lands inside a selectable header.
    fn header_at(&self, rect: &Rect, pt: Point) -> Option<usize> {
        let ds = self.data_source.as_ref()?;
        let inner_w = rect.width() - 2.0 * self.padding;
        let mut y = self.padding;
        for i in 0..ds.header_count() {
            let h = ds.header_height(i);
            if pt.x >= self.padding
                && pt.x <= self.padding + inner_w
                && pt.y >= y
                && pt.y < y + h
            {
                return if ds.is_header_selectable(i) { Some(i) } else { None };
            }
            y += h + self.cell_gap_y;
        }
        None
    }

    /// Number of columns that fit in the grid's inner width (or the forced
    /// value when `columns` was set).
    fn columns(&self, rect: &Rect) -> usize {
        if let Some(cols) = self.forced_columns {
            return cols;
        }
        let inner_w = (rect.width() - 2.0 * self.padding).max(0.0);
        let stride = self.cell_width + self.cell_gap_x;
        if stride <= 0.0 {
            return 1;
        }
        ((inner_w + self.cell_gap_x) / stride).floor().max(1.0) as usize
    }

    /// Effective cell width. Normally the configured `cell_width`; when the
    /// caller forced a column count, it's derived from available width so
    /// the cells fill the row.
    fn effective_cell_width(&self, rect: &Rect) -> f32 {
        match self.forced_columns {
            Some(cols) if cols > 0 => {
                let inner_w = (rect.width() - 2.0 * self.padding).max(0.0);
                let total_gap = cols.saturating_sub(1) as f32 * self.cell_gap_x;
                ((inner_w - total_gap) / cols as f32).max(0.0)
            }
            _ => self.cell_width,
        }
    }

    fn rows(&self, rect: &Rect) -> usize {
        let n = self.data_source.as_ref().map(|d| d.len()).unwrap_or(0);
        if n == 0 {
            return 0;
        }
        let c = self.columns(rect);
        (n + c - 1) / c
    }

    /// Total content height including top + bottom padding.
    fn content_height(&self, rect: &Rect) -> f32 {
        let r = self.rows(rect);
        let hbh = self.header_block_height();
        if r == 0 && hbh == 0.0 {
            return 0.0;
        }
        // `hbh` includes a trailing gap after the last header. If no cells
        // follow, subtract that trailing gap so the content ends flush.
        let cell_section = if r > 0 {
            r as f32 * self.cell_height + (r as f32 - 1.0) * self.cell_gap_y
        } else {
            -self.cell_gap_y
        };
        2.0 * self.padding + hbh + cell_section
    }

    /// Horizontal x-offset that centers the grid of cells within the inner
    /// width. If `inner_w` leaves slack after N columns, split it evenly
    /// left/right so the grid reads as centered.
    fn x_start(&self, rect: &Rect, cols: usize, cell_w: f32) -> f32 {
        let inner_w = rect.width() - 2.0 * self.padding;
        let used = cols as f32 * cell_w + (cols as f32 - 1.0).max(0.0) * self.cell_gap_x;
        let slack = (inner_w - used).max(0.0);
        self.padding + slack * 0.5
    }

    /// Cell rect in CONTENT space (y=0 is the top of content, before scroll).
    fn cell_rect(&self, rect: &Rect, index: usize) -> Rect {
        let cols = self.columns(rect);
        let cell_w = self.effective_cell_width(rect);
        let row = index / cols;
        let col = index % cols;
        let x_start = self.x_start(rect, cols, cell_w);
        let x = x_start + col as f32 * (cell_w + self.cell_gap_x);
        let y = self.padding + self.header_block_height()
            + row as f32 * (self.cell_height + self.cell_gap_y);
        Rect::from_xywh(x, y, cell_w, self.cell_height)
    }

    /// Hit test a point in CONTENT space. Returns the cell index if the
    /// point falls inside a cell's rect (not in the inter-cell gap).
    fn cell_at(&self, rect: &Rect, pt: Point) -> Option<usize> {
        let ds = self.data_source.as_ref()?;
        let n = ds.len();
        if n == 0 {
            return None;
        }
        let cols = self.columns(rect);
        let cell_w = self.effective_cell_width(rect);
        let x_start = self.x_start(rect, cols, cell_w);
        let col_stride = cell_w + self.cell_gap_x;
        let row_stride = self.cell_height + self.cell_gap_y;

        let dx = pt.x - x_start;
        let dy = pt.y - self.padding - self.header_block_height();
        if dx < 0.0 || dy < 0.0 {
            return None;
        }
        // Must land on a cell, not on the inter-cell gap.
        let col_f = dx / col_stride;
        let row_f = dy / row_stride;
        let col = col_f.floor() as usize;
        let row = row_f.floor() as usize;
        if col >= cols {
            return None;
        }
        let local_x = dx - col as f32 * col_stride;
        let local_y = dy - row as f32 * row_stride;
        if local_x > cell_w || local_y > self.cell_height {
            return None;
        }
        let idx = row * cols + col;
        if idx >= n {
            return None;
        }
        Some(idx)
    }

    /// Returns (first_row, last_row_exclusive) based on current scroll.
    fn visible_rows(&self, rect: &Rect) -> (usize, usize) {
        let total_rows = self.rows(rect);
        if total_rows == 0 {
            return (0, 0);
        }
        let top_c = -self.scroll_offset;
        let bot_c = top_c + rect.height();
        let row_stride = self.cell_height + self.cell_gap_y;
        if row_stride <= 0.0 {
            return (0, total_rows);
        }
        let cell_y_start = self.padding + self.header_block_height();
        let first_f = ((top_c - cell_y_start) / row_stride).floor();
        let last_f = ((bot_c - cell_y_start) / row_stride).floor();
        let first = first_f.max(0.0) as usize;
        let last = ((last_f.max(0.0) as usize) + 1).min(total_rows);
        (first.min(total_rows), last)
    }

    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        let t_total = std::time::Instant::now();
        let rect = &nodevec[myid].rect;

        let Some(ds) = self.data_source.as_ref() else {
            return;
        };
        let t_ensure = std::time::Instant::now();
        ds.ensure_layout(resources, rect);
        let ensure_elapsed = t_ensure.elapsed();

        canvas.save();
        // Rounded-rect clip + background fill, matching ListGizmo's
        // container treatment (see `list.rs::render`). The fill color
        // defaults to white but can be overridden via `background_color`.
        let clip_radius = 10.0;
        canvas.clip_rrect(
            RRect::new_rect_xy(rect, clip_radius, clip_radius),
            ClipOp::Intersect,
            true,
        );
        let mut fill = Paint::default();
        fill.set_color(self.background_color.resolve(resources));
        canvas.draw_rect(rect, &fill);

        canvas.translate((rect.left(), rect.top()));

        // Now in rect-local space. Apply scroll.
        canvas.translate((0.0, self.scroll_offset));

        let selection = self.scroll.selection_visual();
        let n_cells = ds.len();
        let content_top = -self.scroll_offset;
        let content_bot = content_top + rect.height();

        // --- Header rows ---
        for i in 0..ds.header_count() {
            let hr = self.header_rect(rect, i);
            if hr.bottom() < content_top || hr.top() > content_bot {
                continue;
            }
            let encoded = n_cells + i;
            let selection_alpha = match &selection {
                SelectionVisual::Preselecting { index, alpha } if *index == encoded => *alpha,
                SelectionVisual::Selecting { index } if *index == encoded => 255,
                SelectionVisual::Postselecting { index, alpha } if *index == encoded => *alpha,
                _ => 0,
            };
            ds.render_header(canvas, resources, i, &hr, selection_alpha);
        }

        // --- Grid cells ---
        let cols = self.columns(rect);
        let (first_row, last_row) = self.visible_rows(rect);
        let n = ds.len();

        let mut render_cell_total = std::time::Duration::ZERO;
        let mut cell_count: usize = 0;
        for row in first_row..last_row {
            for col in 0..cols {
                let idx = row * cols + col;
                if idx >= n {
                    break;
                }
                let cell = self.cell_rect(rect, idx);

                // Selection alpha follows the same 0 → 255 → 0 envelope as
                // `ListGizmo`. We hand it off to the data source so the cell
                // can blend its own colors; for simple data sources that
                // skip this, the cell just doesn't animate.
                let selection_alpha = match &selection {
                    SelectionVisual::Preselecting { index, alpha } if *index == idx => *alpha,
                    SelectionVisual::Selecting { index } if *index == idx => 255,
                    SelectionVisual::Postselecting { index, alpha } if *index == idx => *alpha,
                    _ => 0,
                };

                let t_cell = std::time::Instant::now();
                ds.render_cell(canvas, resources, idx, &cell, selection_alpha);
                render_cell_total += t_cell.elapsed();
                cell_count += 1;
            }
        }

        canvas.restore();

        let scroll_top = (-self.scroll_offset).max(0.0);
        let scroll_bottom =
            (self.content_height(rect) + self.scroll_offset - rect.height()).max(0.0);
        scroll::render_scroll_shadows(canvas, rect, clip_radius, 0.0, scroll_top, scroll_bottom, 1.0);

        // Scrollbar — drawn in rect's own coord space.
        scroll::render_scrollbar(
            canvas,
            rect,
            self.scroll_offset,
            self.content_height(rect),
            self.scroll.last_scroll_activity(),
        );

        if let Some(stroke_color) = &self.stroke_color {
            let mut stroke_paint = Paint::default();
            stroke_paint.set_anti_alias(true);
            stroke_paint.set_style(PaintStyle::Stroke);
            stroke_paint.set_stroke_width(self.stroke_width);
            stroke_paint.set_color(stroke_color.resolve(resources));
            canvas.draw_rrect(
                RRect::new_rect_xy(rect, clip_radius, clip_radius),
                &stroke_paint,
            );
        }

        if crate::helpers::render_debug_enabled() {
            let total = t_total.elapsed();
            let should_log = LAST_GRID_LOG.with(|c| {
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
                    "[grid] render: total={:.1}ms ensure_layout={:.1}ms render_cell_sum={:.1}ms cells={}",
                    total.as_secs_f64() * 1000.0,
                    ensure_elapsed.as_secs_f64() * 1000.0,
                    render_cell_total.as_secs_f64() * 1000.0,
                    cell_count,
                );
            }
        }
    }

    pub fn update(&mut self, nodevec: &Vec<WatNode>, myid: usize) {
        let rect = nodevec[myid].rect;
        let content_h = self.content_height(&rect);
        let view_h = rect.height();
        self.scroll
            .update(view_h, content_h, &mut self.scroll_offset);
    }

    pub fn find_grab(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        in_pt: Point,
    ) -> Option<usize> {
        let rect = nodevec[myid].rect;
        // in_pt is already in rect-local space (caller translated).
        // Convert to content space by undoing scroll.
        let content_pt = Point {
            x: in_pt.x,
            y: in_pt.y - self.scroll_offset,
        };
        // Headers are encoded as n_cells + header_index so they never collide
        // with cell indices in the scroll controller's hit tracking.
        let n_cells = self.data_source.as_ref().map(|d| d.len()).unwrap_or(0);
        let hit = self
            .header_at(&rect, content_pt)
            .map(|hi| n_cells + hi)
            .or_else(|| {
                self.cell_at(&rect, content_pt).filter(|idx| {
                    self.data_source
                        .as_ref()
                        .map(|d| d.is_selectable(*idx))
                        .unwrap_or(false)
                })
            });
        if self.scroll.press(in_pt, hit, self.scroll_offset) {
            Some(myid)
        } else {
            None
        }
    }

    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, in_pt: Point) {
        let rect = nodevec[myid].rect;
        let content_h = self.content_height(&rect);
        let view_h = rect.height();
        self.scroll
            .drag(in_pt, 1.0, view_h, content_h, &mut self.scroll_offset);
    }

    pub fn ungrab(&mut self) {
        if let Some(idx) = self.scroll.release() {
            let n_cells = self.data_source.as_ref().map(|d| d.len()).unwrap_or(0);
            if idx >= n_cells {
                if let Some(cb) = self.on_header_selected.as_mut() {
                    cb(idx - n_cells);
                }
            } else if let Some(cb) = self.on_selected.as_mut() {
                cb(idx);
            }
        }
    }
}
