use crate::base::Resources;
use crate::gizmo::Gizmo;
use crate::node::WatNode;
use crate::damage::Damage;
use crate::tracked::Tracked;
use anyhow::anyhow;
use std::cell::{Ref, RefCell};
use std::rc::Rc;

/// A gizmo located in a bundle. The typed accessors below are the only way
/// out of it, and each returns a [`Tracked`] handle — see `tracked` for why
/// the raw `Rc<RefCell<..>>` is deliberately not reachable from here.
///
/// Holds an *owned* [`Gizmo`] (an `Rc` clone, so it still points at the one
/// shared cell) rather than a borrow of the bundle. That's what lets the
/// bundle keep its tree behind a `RefCell` — see [`BundleInner`] — while these
/// handles outlive the transient borrow that produced them.
pub struct GizmoWithId {
    gizmo: Gizmo,
    pub index: usize,
    damage: Rc<Damage>,
}

/// Generates the typed accessors: `as_label()`, `as_button()`, and so on.
macro_rules! typed_accessors {
    ($( $method:ident => $variant:ident ( $ty:ty ) ),* $(,)?) => {
        impl GizmoWithId {
            $(
                pub fn $method(&self) -> std::result::Result<Tracked<$ty>, anyhow::Error> {
                    match &self.gizmo {
                        Gizmo::$variant(rc) => {
                            Ok(Tracked::new(rc.clone(), self.damage.clone()))
                        }
                        other => Err(anyhow!(
                            "gizmo at index {} is a {}, not a {}",
                            self.index,
                            other.type_str(),
                            stringify!($variant),
                        )),
                    }
                }
            )*
        }
    };
}

typed_accessors! {
    as_button => Button(crate::gizmos::button::ButtonGizmo),
    as_checkbox => Checkbox(crate::gizmos::checkbox::CheckboxGizmo),
    as_custom_draw => CustomDraw(crate::gizmos::custom_draw::CustomDrawGizmo),
    as_grid => Grid(crate::gizmos::grid::GridGizmo),
    as_icon => Icon(crate::gizmos::icon::IconGizmo),
    as_image => Image(crate::gizmos::image::ImageGizmo),
    as_label => Label(crate::gizmos::label::LabelGizmo),
    as_list => List(crate::gizmos::list::ListGizmo),
    as_slider => Slider(crate::gizmos::slider::SliderGizmo),
    as_switcher => Switcher(crate::gizmos::switcher::SwitcherGizmo),
}

impl GizmoWithId {
    /// Frames, rows and columns share `FrameGizmo`, so this one can't come
    /// from the macro.
    pub fn as_frame(
        &self,
    ) -> std::result::Result<Tracked<crate::gizmos::frame::FrameGizmo>, anyhow::Error> {
        match &self.gizmo {
            Gizmo::Frame(rc) | Gizmo::Row(rc) | Gizmo::Column(rc) => {
                Ok(Tracked::new(rc.clone(), self.damage.clone()))
            }
            other => Err(anyhow!(
                "gizmo at index {} is a {}, not a frame",
                self.index,
                other.type_str(),
            )),
        }
    }
}

/// The swappable half of a bundle: the node tree and the resources it
/// resolves against. Lives behind a `RefCell` in [`WatBundle`] so a hot
/// reload can replace it wholesale (new rects, new colors, reused gizmos)
/// while every outstanding [`Tracked`] handle — which captures the *gizmo*
/// `Rc` and the bundle's `damage`, neither of which lives here — keeps
/// working.
pub struct BundleInner {
    pub nodevec: Vec<WatNode>,
    pub resources: Resources,
}

pub struct WatBundle {
    inner: RefCell<BundleInner>,
    /// Set whenever something changes that the next frame should show.
    ///
    /// Hosts skip the whole tick/render/present cycle when neither this nor
    /// an in-flight animation says otherwise (see `WatContainer::needs_redraw`),
    /// so *anything* that mutates gizmo state has to say so. Gizmo state is
    /// public and written directly by host code, so there's no setter to hook
    /// this onto — it's the caller's job. The cost of forgetting is a frame
    /// that doesn't appear until something else asks for one; hosts are
    /// expected to keep a periodic forced redraw as a backstop.
    ///
    /// Deliberately *outside* `inner`: it survives an in-place reload so the
    /// `Tracked` handles widgets already hold stay wired to the same signal.
    damage: Rc<Damage>,
}

impl WatBundle {
    pub fn new(nodevec: Vec<WatNode>, resources: Resources) -> Self {
        Self {
            inner: RefCell::new(BundleInner { nodevec, resources }),
            // Nothing has been drawn yet, so the first frame is always owed.
            damage: Rc::new(Damage::default()),
        }
    }

    /// Shared read access to the tree + resources for a render/hit/update
    /// pass. One `Ref` covers both fields, so a whole traversal borrows once.
    pub fn read(&self) -> Ref<'_, BundleInner> {
        self.inner.borrow()
    }

    /// Borrow just the resources (fonts, colors, packs, asset caches). The
    /// returned `Ref` deref-coerces to `&Resources`, so `&bundle.resources()`
    /// works anywhere a `&Resources` is wanted. Held only for the borrowing
    /// statement — don't stash it across a reload.
    pub fn resources(&self) -> Ref<'_, Resources> {
        Ref::map(self.inner.borrow(), |i| &i.resources)
    }

    /// Switch to a named alternate palette and mark the frame dirty. Returns
    /// false (changing nothing) if the name is unknown.
    ///
    /// Nothing is re-parsed and no gizmo is touched — see
    /// [`Resources::set_palette`] — so unlike a reload this preserves every
    /// scrap of runtime state, and is cheap enough to drive from a keypress.
    pub fn set_palette(&self, name: &str) -> bool {
        let switched = self.inner.borrow_mut().resources.set_palette(name);
        if switched {
            self.request_redraw();
        }
        switched
    }

    /// Blend between two named palettes and mark the frame dirty. Returns
    /// false (changing nothing) if either name is unknown. See
    /// [`Resources::lerp_palettes`] for what blending does and does not do.
    pub fn lerp_palettes(&self, from: &str, to: &str, t: f32) -> bool {
        let ok = self.inner.borrow_mut().resources.lerp_palettes(from, to, t);
        if ok {
            self.request_redraw();
        }
        ok
    }

    /// The colour a named palette gives a named key, without switching to it.
    pub fn palette_color(&self, palette: &str, key: &str) -> Option<skia_safe::Color> {
        self.inner.borrow().resources.palette_color(palette, key)
    }

    /// Alternate palette names in authored order, cloned out so the caller
    /// isn't holding a borrow while it decides what to do with them.
    pub fn palette_names(&self) -> Vec<String> {
        self.inner.borrow().resources.palette_names().to_vec()
    }

    /// The currently-selected alternate palette, if one has been chosen.
    pub fn active_palette(&self) -> Option<String> {
        self.inner
            .borrow()
            .resources
            .active_palette()
            .map(|s| s.to_string())
    }

    /// Replace the tree and resources in place, keeping this bundle's identity
    /// (and its `damage`) so handles held elsewhere stay valid. The caller is
    /// responsible for having reused gizmo `Rc`s where it wants state
    /// preserved, and for keeping node indices stable if anything caches them.
    pub fn swap_contents(&self, nodevec: Vec<WatNode>, resources: Resources) {
        *self.inner.borrow_mut() = BundleInner { nodevec, resources };
        self.request_redraw();
    }

    /// Clone of this bundle's damage signal, for building a replacement tree
    /// whose handles must point at the same redraw flag.
    pub fn damage_handle(&self) -> Rc<Damage> {
        self.damage.clone()
    }

    /// Consume the bundle, yielding its tree and resources. For hosts that own
    /// the bundle outright and want to cannibalize it (e.g. reconciliation).
    pub fn into_parts(self) -> (Vec<WatNode>, Resources) {
        let inner = self.inner.into_inner();
        (inner.nodevec, inner.resources)
    }

    /// Declare that the next frame would look different from the last one.
    #[track_caller]
    pub fn request_redraw(&self) {
        self.damage.mark();
    }

    /// Whether a redraw has been requested since the last frame was drawn.
    pub fn damage_pending(&self) -> bool {
        self.damage.pending()
    }

    /// Where the pending damage was marked from. See `damage::Damage`.
    pub fn damage_origin(&self) -> Option<&'static std::panic::Location<'static>> {
        self.damage.origin()
    }

    /// Called by the container once a frame has actually been drawn.
    pub(crate) fn clear_damage(&self) {
        self.damage.clear();
    }

    pub fn at_index(&self, index: usize) -> GizmoWithId {
        GizmoWithId {
            gizmo: self.inner.borrow().nodevec[index].gizmo_node.clone(),
            index,
            damage: self.damage.clone(),
        }
    }

    /// Find the first node in the bundle whose id matches `target_id`.
    /// Linear scan — cheap for the small trees we build.
    pub fn find_node_by_id(&self, target_id: &str) -> Option<usize> {
        self.inner
            .borrow()
            .nodevec
            .iter()
            .position(|n| n.id.as_deref() == Some(target_id))
    }

    pub fn set_hidden(&self, index: usize, hidden: bool) {
        let inner = self.inner.borrow();
        if inner.nodevec[index].hidden.get() != hidden {
            self.request_redraw();
        }
        inner.nodevec[index].set_hidden(hidden);
    }

    pub fn child_for_id(
        &self,
        parent_index: usize,
        child_name: &str,
    ) -> std::result::Result<GizmoWithId, anyhow::Error> {
        let inner = self.inner.borrow();
        let nodevec = &inner.nodevec;
        if let Ok(index) = nodevec[parent_index].find_child_by_id(nodevec, child_name) {
            return Ok(GizmoWithId {
                gizmo: nodevec[index].gizmo_node.clone(),
                index,
                damage: self.damage.clone(),
            });
        }
        Err(anyhow!("could not find child ref for {}", child_name))
    }
}
