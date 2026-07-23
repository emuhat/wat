//! On-demand, off-thread SVG loader + rasterized-image cache.
//!
//! `LoadedSvg::from_file` parses and renders an SVG synchronously, which is
//! fine during tree construction for small button icons but unacceptable on
//! the render path for large emoji assets. This cache defers the load to a
//! `tokio::spawn_blocking` worker, hands the caller `None` on the first hit
//! for a given key, and flips the entry to `Ready` once the worker
//! completes. `tick()` (called once per frame from the container) drains
//! any pending results.
//!
//! Cache keys are `(path, width, height)` — same asset at a different size
//! is a separate cache entry, because `LoadedSvg` pre-rasterizes to the
//! target dimensions.
//!
//! No eviction in this pass; the caller is expected to use a bounded set
//! of paths/sizes. Add LRU or TTL if footprint ever becomes a concern.

use crate::helpers::svg::LoadedSvg;
use std::collections::HashMap;
use std::rc::Rc;
use tokio::sync::oneshot;

enum Entry {
    Loading(oneshot::Receiver<Option<LoadedSvg>>),
    Ready(Rc<LoadedSvg>),
    Failed,
}

pub struct SvgCache {
    entries: HashMap<(String, u32, u32), Entry>,
}

impl SvgCache {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Look up (or kick off) the SVG at `path` rasterized to `w`x`h`.
    ///
    /// - Cache hit (ready): returns `Some(rc)`.
    /// - Cache miss: spawns a blocking load worker, records a `Loading`
    ///   entry, and returns `None`.
    /// - Cache hit (still loading): returns `None`.
    /// - Cache hit (previously failed): returns `None`.
    pub fn get(&mut self, path: &str, w: u32, h: u32) -> Option<Rc<LoadedSvg>> {
        let key = (path.to_string(), w, h);
        if let Some(entry) = self.entries.get(&key) {
            return match entry {
                Entry::Ready(rc) => Some(rc.clone()),
                Entry::Loading(_) | Entry::Failed => None,
            };
        }

        // Miss: kick off a blocking load. `spawn_blocking` parks the work
        // on tokio's blocking thread pool so the async workers keep
        // running — important on Pi where cores are scarce.
        let (tx, rx) = oneshot::channel();
        let path_owned = path.to_string();
        tokio::task::spawn_blocking(move || {
            let result = LoadedSvg::from_file(&path_owned, w, h, 1.0).ok();
            let _ = tx.send(result);
        });
        self.entries.insert(key, Entry::Loading(rx));
        None
    }

    /// Whether any load is still in flight. Such an entry will change what's
    /// drawn when it lands, so the host must keep frames coming until then.
    pub fn has_pending(&self) -> bool {
        self.entries
            .values()
            .any(|e| matches!(e, Entry::Loading(_)))
    }

    /// Drain pending loads. Call once per frame before rendering. Any
    /// entries whose worker has completed flip from `Loading` to `Ready`
    /// (or `Failed`) and become visible to the next `get()`.
    pub fn tick(&mut self) {
        for entry in self.entries.values_mut() {
            let Entry::Loading(rx) = entry else { continue };
            match rx.try_recv() {
                Ok(Some(svg)) => *entry = Entry::Ready(Rc::new(svg)),
                Ok(None) => *entry = Entry::Failed,
                Err(oneshot::error::TryRecvError::Empty) => {} // still loading
                Err(oneshot::error::TryRecvError::Closed) => *entry = Entry::Failed,
            }
        }
    }
}
