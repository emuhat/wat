//! Gizmo handles that report damage when they're mutated.
//!
//! Hosts skip the whole render cycle when nothing has changed, which makes
//! "did anything change?" a correctness question rather than a bookkeeping
//! one. Gizmo state is public and written directly by host code, so relying on
//! callers to remember `request_redraw` after each write puts a silent,
//! intermittent staleness bug one forgotten line away — and the failure shows
//! up on the device, long after the line was written.
//!
//! [`Tracked`] removes the choice. It's the only way to reach a typed gizmo
//! from a [`crate::bundle::WatBundle`], and taking a `borrow_mut` through it
//! marks the tree damaged. Forgetting is no longer possible; the cost is that
//! a `borrow_mut` that *doesn't* end up changing anything still asks for a
//! frame. That trade is deliberate — an unnecessary frame is invisible, a
//! missing one is a bug.
//!
//! Read paths (`borrow`) are free, so the way to avoid over-damaging is to
//! check with `borrow` and only take `borrow_mut` once you know you're writing:
//!
//! ```ignore
//! if label.borrow().text.as_deref() != Some(new_text) {
//!     label.borrow_mut().text = Some(new_text.to_string());
//! }
//! ```

use crate::damage::Damage;
use std::cell::{BorrowMutError, Ref, RefCell, RefMut};
use std::rc::Rc;

/// A shared handle to a gizmo that damages the tree whenever it is borrowed
/// mutably. See the module docs.
pub struct Tracked<T> {
    inner: Rc<RefCell<T>>,
    damage: Rc<Damage>,
}

impl<T> Tracked<T> {
    pub(crate) fn new(inner: Rc<RefCell<T>>, damage: Rc<Damage>) -> Self {
        Self { inner, damage }
    }

    /// Read-only access. Does not damage — reading can't change the picture.
    pub fn borrow(&self) -> Ref<'_, T> {
        self.inner.borrow()
    }

    /// Mutable access. **Marks the tree damaged**, so the next frame will be
    /// drawn whether or not you actually write anything.
    #[track_caller]
    pub fn borrow_mut(&self) -> RefMut<'_, T> {
        self.damage.mark();
        self.inner.borrow_mut()
    }

    /// `borrow` that yields instead of panicking when the gizmo is already
    /// mutably borrowed. Pair it with `try_borrow_mut` in code that runs from
    /// inside a gizmo callback and wants to check before writing.
    pub fn try_borrow(&self) -> Result<Ref<'_, T>, std::cell::BorrowError> {
        self.inner.try_borrow()
    }

    /// `borrow_mut` that yields instead of panicking when the gizmo is already
    /// mutably borrowed — the usual case being code that runs from inside a
    /// gizmo's own callback. Damages only if the borrow is actually granted.
    #[track_caller]
    pub fn try_borrow_mut(&self) -> Result<RefMut<'_, T>, BorrowMutError> {
        let borrowed = self.inner.try_borrow_mut()?;
        self.damage.mark();
        Ok(borrowed)
    }

    /// Whether two handles refer to the same gizmo.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl<T> Clone for Tracked<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            damage: self.damage.clone(),
        }
    }
}
