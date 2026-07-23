//! The "something changed" flag, and where it was set from.
//!
//! Shared between a [`crate::bundle::WatBundle`] and every
//! [`crate::tracked::Tracked`] handle it hands out.
//!
//! The origin tracking is not decoration. Both failure modes of damage-driven
//! rendering are silent: forget to mark and a frame goes missing; mark on every
//! frame and idle skipping quietly never engages while everything still looks
//! correct. The second is the harder one to notice and the harder one to chase
//! — "who is damaging the tree?" has no answer at the point you think to ask.
//! `#[track_caller]` gives an exact file:line for the cost of a pointer, and
//! works in release builds where a backtrace would not.

use std::cell::Cell;
use std::panic::Location;

#[derive(Default)]
pub struct Damage {
    flag: Cell<bool>,
    origin: Cell<Option<&'static Location<'static>>>,
}

impl Damage {
    /// Declare that the next frame differs from the last one drawn.
    #[track_caller]
    pub fn mark(&self) {
        self.flag.set(true);
        self.origin.set(Some(Location::caller()));
    }

    pub fn pending(&self) -> bool {
        self.flag.get()
    }

    /// Where the pending damage was marked from, if any.
    pub fn origin(&self) -> Option<&'static Location<'static>> {
        self.origin.get()
    }

    pub fn clear(&self) {
        self.flag.set(false);
    }
}
