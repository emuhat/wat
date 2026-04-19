use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::gizmos::button::ButtonGizmo;
use crate::helpers::transition::Transition;
use crate::helpers::velocity_tracker::VelocityTracker;
use crate::node::WatNode;
use crate::parse_helpers;
use crate::parse_helpers::get_string_prop;
use skia_safe::ClipOp;
use skia_safe::Color;
use skia_safe::Contains;
use skia_safe::Paint;
use skia_safe::Point;
use skia_safe::RRect;
use skia_safe::Rect;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

const KINETIC_DECAY: f32 = 0.97;
const KINETIC_SCROLLING_THRESHOLD: f32 = 50.0;
const SELECTION_TRANSITION_TIME: f32 = 0.2;
const PRESELECTION_TRANSITION_TIME: f32 = 0.1;
const LEVEL_TRANSITION_TIME: f32 = 0.25;

const SCROLLBAR_WIDTH: f32 = 4.0;
const SCROLLBAR_MARGIN: f32 = 3.0;
const SCROLLBAR_MIN_HEIGHT: f32 = 24.0;
const SCROLLBAR_HOLD_SECONDS: f32 = 0.4;
const SCROLLBAR_FADE_SECONDS: f32 = 0.35;
const SCROLLBAR_PEAK_ALPHA: f32 = 140.0;

pub trait ListDataTrait {
    fn len(&self) -> usize;
    fn render(
        &self,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
        start_index: usize,
        end_index: usize,
    );
    fn item_height(&self, index: usize) -> f32;
    fn header_text(&self) -> &str {
        "" // empty by default
    }
    fn is_selectable(&self, _index: usize) -> bool {
        true
    }
    /// Called by ListGizmo at the top of render with the available width,
    /// giving the data source a chance to (re)measure wrapped text and
    /// populate its internal layout cache. Default impl is a no-op for
    /// uniform-height data sources.
    fn ensure_layout(&self, _resources: &Resources, _width: f32) {}
}

struct GrabData {
    grab_pt: skia_safe::Point,
    initial_scroll_offset: f32,
    velocity_tracker: VelocityTracker,
}

struct KineticData {
    time: Instant,
    scroll_velocity: f32,
}

struct PrePostSelectingState {
    transition: Transition,
    index: usize,
}

struct PrePreSelectingState {
    time: Instant,
    index: usize,
}

struct SelectingState {
    index: usize,
}

enum ListState {
    Idle,
    PrePreSelecting(PrePreSelectingState),
    PreSelecting(PrePostSelectingState),
    Selecting(SelectingState),
    PostSelecting(PrePostSelectingState),
    GrabScrolling,
    KineticScrolling(KineticData),
}

pub type ItemHandler = RefCell<Box<dyn FnMut(usize) -> Option<DataSourceAndHandler>>>;
pub struct DataSourceAndHandler {
    pub item_handler: Rc<ItemHandler>,
    pub data_source: Rc<dyn ListDataTrait>,
}

impl DataSourceAndHandler {
    pub fn new<F>(data_source: Rc<dyn ListDataTrait>, item_handler: F) -> Self
    where
        F: FnMut(usize) -> Option<DataSourceAndHandler> + 'static,
    {
        DataSourceAndHandler {
            item_handler: Rc::new(RefCell::new(Box::new(item_handler))),
            data_source,
        }
    }

    pub fn new_from_rc(data_source: Rc<dyn ListDataTrait>, handler: Rc<ItemHandler>) -> Self {
        DataSourceAndHandler {
            item_handler: handler,
            data_source: data_source,
        }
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

struct BackButtonStuff {
    rect: skia_safe::Rect,
    button: Rc<RefCell<ButtonGizmo>>,
    grabbed: bool,
}

pub struct ListGizmo {
    pub text_color: WatColor,
    pub primary_font_index: Option<usize>,
    pub secondary_font_index: Option<usize>,
    header_bg_color: WatColor,
    grab_data: Option<GrabData>,
    kinetic_data: Option<KineticData>,
    state: ListState,
    header: Option<HeaderInfo>,
    stack: Vec<StackEntry>,
    back_button: Option<BackButtonStuff>,
    level_transition: LevelTransitionState,
    last_scroll_activity: Option<Instant>,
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

    fn render_list(
        &self,
        stack_index: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
        rect: &skia_safe::Rect,
    ) {
        let mut debug_paint = Paint::default();

        let entry = &self.stack[stack_index];
        let data_source = &entry.dsh.data_source;

        // Give the data source a chance to rebuild its layout cache for the
        // current width. Idempotent when up-to-date.
        data_source.ensure_layout(resources, rect.width());

        canvas.save();
        canvas.clip_rect(rect, skia_safe::ClipOp::Intersect, true);
        canvas.translate((rect.left(), rect.top()));

        let cur_scroll_offset = entry.scroll_offset;
        let (first_visible, last_visible, first_y) =
            Self::visible_range(data_source.as_ref(), cur_scroll_offset, rect.height());

        // Translate so the top of the first visible item sits where it should
        // on screen: its content-space y (`first_y`) plus the scroll offset.
        canvas.translate((0.0, cur_scroll_offset + first_y));

        // First — render all the backgrounds. Walk from first_visible,
        // accumulating y starting at 0 (the pre-translate puts us at the top
        // of the first visible item).
        let mut bg_y = 0.0;
        for n in first_visible..last_visible {
            let h = data_source.item_height(n);
            let color_rect = skia_safe::Rect::from_xywh(0.0, bg_y, rect.width(), h);

            if let Some(color) = match &self.state {
                ListState::PreSelecting(state) => {
                    if state.index == n {
                        let alpha = state.transition.alpha();
                        Some(Color::from_argb(alpha, 0, 0, 255))
                    } else {
                        None
                    }
                }
                ListState::Selecting(state) => {
                    if state.index == n {
                        Some(Color::BLUE)
                    } else {
                        None
                    }
                }
                ListState::PostSelecting(state) => {
                    if state.index == n {
                        let alpha = state.transition.alpha();
                        Some(Color::from_argb(alpha, 0, 0, 255))
                    } else {
                        None
                    }
                }
                _ => None,
            } {
                debug_paint.set_color(color);
                canvas.draw_rect(color_rect, &debug_paint);
            }

            bg_y += h;
        }

        // Then — render all the actual items. Data source owns its own
        // per-item y accumulation, starting at 0 (top of first_visible).
        data_source.render(canvas, &resources, first_visible, last_visible);

        canvas.restore();
    }

    fn render_scrollbar(
        &self,
        stack_index: usize,
        canvas: &skia_safe::canvas::Canvas,
        rect: &skia_safe::Rect,
    ) {
        let alpha = match self.last_scroll_activity {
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

        let entry = &self.stack[stack_index];
        let data_source = &entry.dsh.data_source;
        let total_h = Self::content_height(data_source.as_ref());
        let list_h = rect.height();
        if total_h <= list_h {
            return;
        }

        let max_scroll = total_h - list_h;
        let frac_pos = ((-entry.scroll_offset) / max_scroll).clamp(0.0, 1.0);
        let frac_visible = (list_h / total_h).clamp(0.0, 1.0);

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

            let paint = Paint::default();
            let primary_font = &resources.get_font_from_index(self.primary_font_index.unwrap());

            let metrics = primary_font.metrics().1;
            let ascent = metrics.ascent;
            let descent = metrics.descent;

            // Total line height (useful for layout)
            let leading = metrics.leading;
            let line_height = descent - ascent + leading;
            let text_yoff = (header_rect.height() - line_height) * 0.5 - ascent;

            let mut xoff = 15.0;

            if stack_index > 0 {
                if let Some(back_button) = &self.back_button {
                    back_button.button.borrow().render_with_rect(
                        &back_button.rect,
                        &canvas,
                        &resources,
                    );
                    xoff += 50.0;
                }
            }

            canvas.draw_str(
                data_source.header_text(),
                Point::new(header_rect.x() + xoff, header_rect.y() + text_yoff),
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

        let list_rect = Rect::from_xywh(
            full_rect.x(),
            full_rect.y() + header_height,
            full_rect.width(),
            full_rect.height() - header_height,
        );

        // Default to a white background
        let mut debug_paint = Paint::default();
        debug_paint.set_color(Color::WHITE);
        canvas.draw_rect(list_rect, &debug_paint);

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
            header_bg_paint.set_color(self.header_bg_color.resolve(&resources));
            header_bg_paint.set_anti_alias(true);
            canvas.draw_rect(header_rect, &header_bg_paint);
        }

        match &self.level_transition {
            // Not transitioning -- the normal state -- just draw the list at the top of the stack
            LevelTransitionState::NotTransitioning => {
                self.render_list(self.stack.len() - 1, &canvas, &resources, &list_rect);
                self.render_scrollbar(self.stack.len() - 1, &canvas, &list_rect);

                if let Some(header) = &self.header {
                    self.render_header(self.stack.len() - 1, &header_rect, &canvas, &resources);
                }
            }

            // If we're transitioning we need to draw both the old and new lists
            LevelTransitionState::TransitioningIn(transition)
            | LevelTransitionState::TransitioningOut(transition) => {
                // this better be true if we're transitioning
                if self.stack.len() >= 2 {
                    let value = transition.value();
                    let alpha = transition.alpha();

                    if let Some(header) = &self.header {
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
            RRect::new_rect_xy(full_rect, 10.0, 10.0),
            ClipOp::Intersect,
            true,
        );

        // no data -- just fill with a white BG and be done
        if self.stack.len() == 0 {
            let mut fill_paint = Paint::default();
            fill_paint.set_color(Color::WHITE);
            canvas.draw_rect(full_rect, &fill_paint);
        }
        // Actual data here -- let that other function do its thing
        else {
            self.render_with_data(full_rect, &canvas, &resources);
        }

        canvas.restore();
    }

    fn new_empty() -> Self {
        Self {
            text_color: WatColor::from(Color::BLACK),
            primary_font_index: None,
            secondary_font_index: None,
            header_bg_color: WatColor::from(Color::from_argb(255, 200, 200, 200)),
            grab_data: None,
            kinetic_data: None,
            state: ListState::Idle,
            stack: Vec::with_capacity(5),
            header: None,
            back_button: None,
            level_transition: LevelTransitionState::NotTransitioning,
            last_scroll_activity: None,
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
        self.primary_font_index =
            resources.index_from_font_key(get_string_prop(props, "primary_font"));
        self.secondary_font_index =
            resources.index_from_font_key(get_string_prop(props, "secondary_font"));
        self.header_bg_color = parse_helpers::get_color_prop(props, "header_bg_color", resources)
            .unwrap_or_else(|| WatColor::from_name("action_secondary".to_string(), resources));
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<ListGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        let list_gizmo = Rc::new(RefCell::new(g));

        // Optionally set up the header and back button
        if parse_helpers::get_bool_prop(props, "header").unwrap_or(false) {
            // Setup the header
            {
                list_gizmo.borrow_mut().header = Some(HeaderInfo { height: 65.0 });
            }

            // Back button properties
            let mut button_props = HashMap::<String, PropType>::new();
            button_props.insert(
                "icon".to_string(),
                PropType::Value("resources/svg/back_chevron.svg".to_string()),
            );
            button_props.insert(
                "tint_color".to_string(),
                PropType::Color(Color::from_argb(255, 0, 0, 0)),
            );

            let list_rect = parse_helpers::get_rect_prop(props);

            // Back button
            let bb_rect = Rect::from_xywh(15.0, 15.0, 55.0, 55.0);
            let bb = ButtonGizmo::from_parsed_with_rect(
                &button_props,
                &resources,
                Some(bb_rect.clone()),
            );

            // Back button callback
            let list_gizmo_clone = list_gizmo.clone();
            bb.borrow_mut().set_on_pressed(move || {
                list_gizmo_clone.borrow_mut().pop_dsh();
            });

            {
                list_gizmo.borrow_mut().back_button = Some(BackButtonStuff {
                    rect: bb_rect.clone(),
                    grabbed: false,
                    button: bb,
                });
            }
        }

        list_gizmo
    }

    pub fn set_data_source(&mut self, dsh: DataSourceAndHandler) {
        self.grab_data = None;
        self.kinetic_data = None;
        self.state = ListState::Idle;

        self.stack = vec![StackEntry {
            scroll_offset: 0.0,
            dsh: dsh,
        }];
    }

    fn update_scroll_offset(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        new_scroll_offset: Option<f32>,
    ) -> bool {
        let num_data_entries = self.num_data_entries();
        if num_data_entries == 0 {
            return false;
        }

        let header_height = self.effective_header_height();

        let data_source = &self.stack.last().unwrap().dsh.data_source;
        let rect = &nodevec[myid].rect;
        let total_item_height = Self::content_height(data_source.as_ref()) + header_height;

        // Skip all this is there's no scrolling needed
        if total_item_height < rect.height() {
            return true;
        }

        let max_scroll_height = total_item_height - rect.height();
        if let Some(new_scroll_offset) = new_scroll_offset {
            let clamped = new_scroll_offset.clamp(-max_scroll_height, 0.0);
            let prev = self.cur_scroll_offset();
            if (clamped - prev).abs() > 0.01 {
                self.last_scroll_activity = Some(Instant::now());
            }
            self.cur_stack_mut().scroll_offset = clamped;
        }

        let cur_scroll_offset = self.cur_scroll_offset();
        cur_scroll_offset >= 0.0 || cur_scroll_offset <= -max_scroll_height // at the start/end
    }

    fn cur_stack_mut(&mut self) -> &mut StackEntry {
        self.stack.last_mut().unwrap()
    }

    fn cur_scroll_offset(&self) -> f32 {
        if let Some(last) = &self.stack.last() {
            last.scroll_offset
        } else {
            0.0
        }
    }

    fn num_data_entries(&self) -> usize {
        if let Some(last) = &self.stack.last() {
            last.dsh.data_source.len()
        } else {
            0
        }
    }

    pub fn update(&mut self, nodevec: &Vec<WatNode>, myid: usize) {
        if let Some(back_button) = self.back_button.as_mut() {
            back_button.button.borrow_mut().update();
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
            // If we just finished transitioning out, then pop the data stack
            if matches!(
                self.level_transition,
                LevelTransitionState::TransitioningOut(_)
            ) {
                self.stack.pop();
            }

            self.level_transition = LevelTransitionState::NotTransitioning;
        }

        let mut new_scroll_offset = None;
        let cur_scroll_offset = self.cur_scroll_offset();

        // State update
        if let Some(new_state) = match &mut self.state {
            ListState::PrePreSelecting(state) => {
                let now = Instant::now();
                let dt = now.duration_since(state.time).as_secs_f32();

                // After a delay, transition to preselecting
                if dt > PRESELECTION_TRANSITION_TIME {
                    Some(ListState::PreSelecting(PrePostSelectingState {
                        index: state.index,
                        transition: Transition::new(true, SELECTION_TRANSITION_TIME),
                    }))
                } else {
                    None
                }
            }

            // After N seconds, preselecting transitions to Selecting
            ListState::PreSelecting(state) => {
                state.transition.update();

                let now = Instant::now();
                let dt = now.duration_since(state.transition.grab_time).as_secs_f32();

                // After a second transition to selecting state
                if dt > SELECTION_TRANSITION_TIME {
                    Some(ListState::Selecting(SelectingState { index: state.index }))
                } else {
                    None
                }
            }

            // After N seconds, preselecting transitions to Selecting
            ListState::PostSelecting(state) => {
                state.transition.update();

                let now = Instant::now();
                let dt = now.duration_since(state.transition.grab_time).as_secs_f32();

                // After a second transition to selecting state
                if dt > SELECTION_TRANSITION_TIME {
                    Some(ListState::Idle)
                } else {
                    None
                }
            }

            // Handle the kinetic scrolling update
            ListState::KineticScrolling(state) => {
                let now = Instant::now();
                let dt = now.duration_since(state.time).as_secs_f32();
                new_scroll_offset = Some(cur_scroll_offset + state.scroll_velocity * dt);
                state.scroll_velocity *= KINETIC_DECAY;

                // Update timestamp for next frame
                state.time = now;

                // If the velocity has fallen low enough, switch back to Idle mode -- otherwise stay kinetic
                if state.scroll_velocity.abs() < KINETIC_SCROLLING_THRESHOLD {
                    Some(ListState::Idle)
                } else {
                    None
                }
            }

            _ => None, // everything else stays the same
        } {
            self.state = new_state; // Apply the new state if there is one
        }

        // update the scroll offset
        let at_list_end = self.update_scroll_offset(nodevec, myid, new_scroll_offset);

        if let ListState::KineticScrolling(_data) = &self.state {
            // println!("It's Bar with: {:?}", data);
            if at_list_end {
                self.state = ListState::Idle;
                // println!("at end");
            }
        }
    }

    pub fn ungrab(rc: Rc<RefCell<ListGizmo>>) {
        // Grab a copy of the BB rc if the back button is currently pressed
        let mut bb_copy: Option<Rc<RefCell<ButtonGizmo>>> = None;
        if let Some(back_button) = rc.borrow_mut().back_button.as_mut() {
            if back_button.grabbed {
                bb_copy = Some(back_button.button.clone());
                back_button.grabbed = false;
            }
        }

        // Now process the BB ungrab if necessary... at this point the list is NOT borrowed
        // so we should be able to get away with a list.borrow_mut in the bb callback
        if let Some(bb) = bb_copy {
            bb.borrow_mut().ungrab();
        }

        // Continue on with the rest of the list's ungrab with a mutable borrow of the entire list
        rc.borrow_mut().ungrab_internal();
    }

    pub fn ungrab_internal(&mut self) {
        // First, decide what to do based on the *current* state
        let next = match &self.state {
            // These all trigger the callback and go to PostSelecting
            ListState::PrePreSelecting(s) => Some(s.index),
            ListState::PreSelecting(s) => Some(s.index),
            ListState::Selecting(s) => Some(s.index),

            // Handle grab scrolling → idle or kinetic
            ListState::GrabScrolling => {
                let mut next_state = ListState::Idle;

                if let Some(grab_data) = &self.grab_data {
                    if let Some(velocity) = grab_data.velocity_tracker.compute_velocity() {
                        if velocity.y.abs() > KINETIC_SCROLLING_THRESHOLD {
                            next_state = ListState::KineticScrolling(KineticData {
                                time: Instant::now(),
                                scroll_velocity: velocity.y,
                            });
                        }
                    }
                }

                self.state = next_state;
                self.grab_data = None;
                return;
            }

            // PostSelecting → Idle
            ListState::PostSelecting(_) => {
                self.state = ListState::Idle;
                self.grab_data = None;
                return;
            }

            // Everything else: no change
            _ => {
                self.grab_data = None;
                return;
            }
        };

        // If we got here, we have an index and must fire the callback
        let index = match next {
            Some(i) => i,
            None => {
                self.grab_data = None;
                return;
            }
        };

        let next_dsh = {
            let mut handler = self.cur_stack_mut().dsh.item_handler.borrow_mut();
            handler(index)
        };

        if let Some(next_dsh) = next_dsh {
            self.push_dsh(next_dsh);
        }

        self.state = ListState::PostSelecting(PrePostSelectingState {
            index,
            transition: Transition::new(false, SELECTION_TRANSITION_TIME),
        });

        self.grab_data = None;
    }

    fn push_dsh(&mut self, dsh: DataSourceAndHandler) {
        self.level_transition =
            LevelTransitionState::TransitioningIn(Transition::new(true, LEVEL_TRANSITION_TIME));

        self.stack.push(StackEntry {
            scroll_offset: 0.0,
            dsh: dsh,
        });
    }

    fn pop_dsh(&mut self) {
        // If there's only one data source don't pop it
        if self.stack.len() <= 1 {
            return;
        }

        self.grab_data = None;
        self.kinetic_data = None;
        self.state = ListState::Idle;
        self.level_transition =
            LevelTransitionState::TransitioningOut(Transition::new(false, LEVEL_TRANSITION_TIME));
    }

    pub fn find_grab(
        &mut self,
        _nodevec: &Vec<WatNode>,
        myid: usize,
        in_pt: skia_safe::Point,
    ) -> Option<usize> {
        let header_height = self.effective_header_height();

        let pt = skia_safe::Point {
            x: in_pt.x,
            y: in_pt.y - header_height,
        };

        if let Some(back_button) = self.back_button.as_mut() {
            // Check for back button taps -- only allow if we're not doing a level transition
            if self.stack.len() > 1
                && matches!(
                    self.level_transition,
                    LevelTransitionState::NotTransitioning
                )
                && back_button.rect.contains(in_pt)
            {
                let _ = back_button.button.borrow_mut().find_grab(0); // pass a fake ID, doesn't matter
                back_button.grabbed = true;
                return Some(myid);
            }
        }

        if let Some(last) = self.stack.last() {
            // Ignore header clicks for now
            if in_pt.y < header_height {
                return None;
            }

            let cur_scroll_offset = self.cur_scroll_offset();
            let data_source = last.dsh.data_source.clone();

            // Figure out which item (if any) the tap lands on. A tap in the
            // whitespace past the last item returns None — no preselect, no
            // grab, no scroll initiation.
            let hit_item =
                Self::item_at_y(data_source.as_ref(), pt.y - cur_scroll_offset);

            // From Idle/PostSelecting, a tap that doesn't hit an item is a no-op.
            // From KineticScrolling, any tap arrests the kinetic and switches to
            // grab-scrolling regardless of hit-test.
            let new_state = match &self.state {
                ListState::Idle | ListState::PostSelecting(_) => {
                    let Some(idx) = hit_item else {
                        return None;
                    };
                    if !data_source.is_selectable(idx) {
                        return None;
                    }
                    Some(ListState::PrePreSelecting(PrePreSelectingState {
                        time: Instant::now(),
                        index: idx,
                    }))
                }
                ListState::KineticScrolling(_) => Some(ListState::GrabScrolling),
                _ => {
                    panic!("Invalid state at find_grab");
                }
            };

            self.grab_data = Some(GrabData {
                grab_pt: pt,
                velocity_tracker: VelocityTracker::new(),
                initial_scroll_offset: cur_scroll_offset,
            });

            if let Some(new_state) = new_state {
                self.state = new_state;
            }

            Some(myid)
        } else {
            None
        }
    }

    // on move:
    //   State can't be KineticScrolling or Idle
    //   If Preselecting or Selecting -- may transition to GrabScrolling or stay as is
    //   If GrabScrolling -- stays there
    pub fn grab_moved(&mut self, nodevec: &Vec<WatNode>, myid: usize, in_pt: skia_safe::Point) {
        if let Some(back_button) = self.back_button.as_mut() {
            if back_button.grabbed {
                // println!("BACK BUTTON UPDATE!!!!!");
                back_button
                    .button
                    .borrow_mut()
                    .grab_moved_with_rect(&back_button.rect, in_pt);
                // return Some(myid);
                return;
            }
        }

        let header_height = self.effective_header_height();
        let pt = skia_safe::Point {
            x: in_pt.x,
            y: in_pt.y - header_height,
        };

        // maybe should panic here? This should always exist at this point
        if self.grab_data.is_none() {
            return;
        }

        // We do this regardless when we're moving around in a grabbed state -- compute the updated
        // scroll offset and capture the filtered velocity
        let mut new_scroll_offset: Option<f32> = None;
        if let Some(grab_data) = &mut self.grab_data {
            let y_diff = pt.y - grab_data.grab_pt.y;
            grab_data.velocity_tracker.add_sample(pt);
            new_scroll_offset = Some(grab_data.initial_scroll_offset + y_diff);
        }

        // update the scroll offset
        let _ = self.update_scroll_offset(nodevec, myid, new_scroll_offset);

        // helper lambda used below
        let maybe_transition_to_grab_scrolling = || {
            if (pt.y - self.grab_data.as_ref().unwrap().grab_pt.y).abs() > 10.0 {
                // println!("transition to grab scroll");
                Some(ListState::GrabScrolling)
            } else {
                None
            }
        };

        // State update
        if let Some(new_state) = match &self.state {
            // For both of these, if the finger has moved enough we abandon the selection and
            // switch to grab scrolling mode
            ListState::Selecting(_) => maybe_transition_to_grab_scrolling(),
            ListState::PreSelecting(_) => maybe_transition_to_grab_scrolling(),
            ListState::PrePreSelecting(_) => maybe_transition_to_grab_scrolling(),

            _ => None, // everything else stays the same
        } {
            self.state = new_state; // Apply the new state if there is one
        }
    }
}
