use crate::bundle::WatBundle;
use skia_safe::Color;
use std::rc::Rc;
use std::time::Duration;
use std::time::Instant;

pub struct FpsCounter {
    buf: Vec<Duration>, // fixed‑size ring
    max: usize,         // N
    head: usize,        // next slot to overwrite
    len: usize,         // number of valid samples (≤ max)
    total: Duration,    // running sum of durations in the buffer
    last_tick: Instant,
}

impl FpsCounter {
    /// `max_samples` ≈ how much smoothing you want (e.g. 10)
    pub fn new(max_samples: usize) -> Self {
        Self {
            buf: vec![Duration::ZERO; max_samples],
            max: max_samples,
            head: 0,
            len: 0,
            total: Duration::ZERO,
            last_tick: Instant::now(),
        }
    }

    /// Call once per frame; returns the smoothed FPS.
    pub fn tick(&mut self) -> f32 {
        let now = Instant::now();
        let delta = now - self.last_tick;

        // let delta = now - self.last_tick;

        self.last_tick = now;

        // Remove the old sample at `head` from the sum (only if buffer filled before)
        if self.len == self.max {
            self.total -= self.buf[self.head];
        } else {
            self.len += 1;
        }

        // Insert the new sample
        self.buf[self.head] = delta;
        self.total += delta;
        self.head = (self.head + 1) % self.max;

        // FPS  =  (# samples) / (total_time_of_samples)
        if self.total.is_zero() {
            0.0
        } else {
            self.len as f32 / self.total.as_secs_f32()
        }
    }
}

pub struct WatContainer {
    #[allow(dead_code)]
    width: f32,
    #[allow(dead_code)]
    height: f32,
    #[allow(dead_code)]
    fps: FpsCounter,
    pub bundle: Rc<WatBundle>,
    grabbed_id: Option<usize>,
    grab_path: Vec<usize>,
}

impl WatContainer {
    pub fn new(path: &str, width: f32, height: f32) -> Result<WatContainer, anyhow::Error> {
        let bundle = crate::lua_api::parse(path)?;

        Ok(WatContainer {
            width: width,
            height: height,
            fps: FpsCounter::new(10),
            bundle: bundle.into(),
            grabbed_id: None,
            grab_path: vec![],
        })
    }

    /// Whether the next frame could differ from the one last drawn.
    ///
    /// Hosts use this to skip the entire tick/render/present cycle while the
    /// UI is at rest. Two independent sources: an explicit `request_redraw`
    /// (something changed) and a walk of the tree looking for in-flight
    /// animations (something is *still* changing).
    ///
    /// Conservative in the safe direction — every "maybe" answers yes — but
    /// it can only report what gizmos and callers tell it. Hosts should keep
    /// a low-frequency forced redraw so a missed `request_redraw` costs a
    /// late frame rather than a stuck screen.
    pub fn needs_redraw(&self) -> bool {
        if self.bundle.damage_pending() {
            return true;
        }
        let inner = self.bundle.read();
        // An SVG still decoding will change the picture when it lands.
        if inner.resources.svg_cache.borrow().has_pending() {
            return true;
        }
        let root = &inner.nodevec[0];
        root.gizmo_node.is_animating(&inner.nodevec, 0)
    }

    /// Why `needs_redraw` is returning true, for diagnostics. `None` when it
    /// would return false.
    pub fn redraw_reason(&self) -> Option<String> {
        if self.bundle.damage_pending() {
            return Some(match self.bundle.damage_origin() {
                Some(loc) => format!("damage requested at {loc}"),
                None => "damage requested".to_string(),
            });
        }
        let inner = self.bundle.read();
        if inner.resources.svg_cache.borrow().has_pending() {
            return Some("svg load in flight".to_string());
        }
        let root = &inner.nodevec[0];
        root.gizmo_node
            .animating_reason(&inner.nodevec, 0)
            .map(|w| format!("animating: {w}"))
    }

    /// Ask for one more frame. See `WatBundle::request_redraw`.
    pub fn request_redraw(&self) {
        self.bundle.request_redraw();
    }

    pub fn render(&self, canvas: &skia_safe::Canvas) {
        canvas.clear(Color::BLACK);

        {
            let inner = self.bundle.read();
            // Drain any async SVG loads that completed since the last frame.
            // Must come before `render_frame` so newly-ready entries are
            // visible to `SvgCache::get()` calls made during render.
            inner.resources.svg_cache.borrow_mut().tick();

            // Ages out shaped-text entries nothing has drawn in a while.
            inner.resources.text_cache.borrow_mut().tick();
        }

        self.update_tree();

        self.render_frame(canvas);

        // Everything requested up to this point is now on screen. Anything
        // that changes from here on has to ask again.
        self.bundle.clear_damage();
    }

    pub fn cursor_moved(&mut self, point: skia_safe::Point) {
        if self.grab_path.is_empty() {
            return;
        }
        self.bundle.request_redraw();

        let inner = self.bundle.read();
        let nodevec = &inner.nodevec;
        let mut new_pt = point;

        // Loop through every ID in the path
        for id in &self.grab_path {
            // transform the point into the child space
            let rect = &nodevec[*id].rect;
            new_pt = skia_safe::Point::new(new_pt.x - rect.left(), new_pt.y - rect.top());
        }

        if let Some(grabbed_id) = self.grab_path.last() {
            nodevec[*grabbed_id]
                .gizmo_node
                .grab_moved(nodevec, *grabbed_id, new_pt);
        }
    }

    pub fn start_grab(&mut self, point: skia_safe::Point) {
        self.bundle.request_redraw();
        self.grabbed_id = self.find_grab(&self.bundle, point);

        if let Some(grabbed_id) = self.grabbed_id {
            // make the grab path
            let mut grab_path: Vec<usize> = Vec::with_capacity(10);
            grab_path.push(grabbed_id);

            // Loop back until there is no parent ID
            let inner = self.bundle.read();
            let nodevec = &inner.nodevec;
            let mut parent_id = nodevec[grabbed_id].parent_index;
            while parent_id.is_some() {
                grab_path.push(parent_id.unwrap());
                parent_id = nodevec[parent_id.unwrap()].parent_index;
            }
            drop(inner);
            grab_path.reverse();

            // for index in &grab_path {}

            // Make sure we made it all the way to the root
            if grab_path.len() > 0 && grab_path[0] == 0 {
                self.grab_path = grab_path; // it was good, save the grab path
            } else {
                self.grab_path = vec![]; // no good, clear it
            }
        }
    }

    pub fn release_grab(&mut self) {
        // Release fires callbacks that can rebuild half the tree, quite apart
        // from ending the press flash.
        self.bundle.request_redraw();
        if let Some(grabbed_id) = self.grab_path.last() {
            self.bundle.read().nodevec[*grabbed_id].gizmo_node.ungrab();
        }

        self.grab_path = vec![]; // release it regardless
    }

    pub fn render_frame(&self, canvas: &skia_safe::canvas::Canvas) {
        let inner = self.bundle.read();
        inner.nodevec[0].gizmo_node.render(
            &inner.nodevec,
            0, // root
            canvas,
            &inner.resources,
        );
    }

    pub fn update_tree(&self) {
        let inner = self.bundle.read();
        inner.nodevec[0].gizmo_node.update(&inner.nodevec, 0);
    }

    pub fn find_grab(&self, bundle: &WatBundle, point: skia_safe::Point) -> Option<usize> {
        let inner = bundle.read();
        let root_node = &inner.nodevec[0];

        // FIXME why are we not using xfpoint??
        if let Some(_xf_point) = root_node.check_and_transform_point(point) {
            return root_node.gizmo_node.find_grab(&inner.nodevec, 0, point);
        }

        None
    }
}
