//! Opaque cloneable side-table attachments and teardown hooks for [`crate::dom::SlabDom`].

use std::any::Any;
use std::sync::{PoisonError, RwLock};

/// Type-erased, cloneable, debuggable side-table attachment stored on [`crate::dom::SlabDom`].
///
/// Allows upper engine layers (`style`, `layout`, `webapi`) to attach document-scoped
/// caches to a DOM instance without introducing upward dependencies from `browsr-engine-dom`.
pub trait DomAttachment: Any + Send + Sync + std::fmt::Debug {
    /// Clone this attachment into a new boxed trait object.
    fn clone_box(&self) -> Box<dyn DomAttachment>;
    /// Borrow as `&dyn Any` for concrete downcasting.
    fn as_any(&self) -> &dyn Any;
    /// Borrow mutably as `&mut dyn Any` for concrete downcasting.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// Optional container for a single [`DomAttachment`].
#[derive(Debug, Default)]
pub struct AttachmentSlot(Option<Box<dyn DomAttachment>>);

impl Clone for AttachmentSlot {
    fn clone(&self) -> Self {
        Self(self.0.as_ref().map(|item| item.clone_box()))
    }
}

impl AttachmentSlot {
    /// Create an empty attachment slot.
    #[must_use]
    pub const fn empty() -> Self {
        Self(None)
    }

    /// Borrow the stored attachment downcast to `T`.
    #[must_use]
    pub fn get<T: DomAttachment>(&self) -> Option<&T> {
        self.0.as_deref()?.as_any().downcast_ref::<T>()
    }

    /// Mutably borrow the stored attachment downcast to `T`.
    pub fn get_mut<T: DomAttachment>(&mut self) -> Option<&mut T> {
        self.0.as_deref_mut()?.as_any_mut().downcast_mut::<T>()
    }

    /// Return a mutable reference to the stored `T`, inserting `init()` when absent.
    pub fn get_or_insert_with<T: DomAttachment>(&mut self, init: impl FnOnce() -> T) -> &mut T {
        let matches = self
            .0
            .as_deref()
            .is_some_and(|item| item.as_any().is::<T>());
        if !matches {
            self.0 = Some(Box::new(init()));
        }
        match self.0.as_deref_mut() {
            Some(item) => match item.as_any_mut().downcast_mut::<T>() {
                Some(val) => val,
                None => std::process::abort(),
            },
            None => std::process::abort(),
        }
    }

    /// Store a concrete attachment value, replacing any previous entry.
    pub fn set<T: DomAttachment>(&mut self, value: T) {
        self.0 = Some(Box::new(value));
    }

    /// Replace the stored value with `Option<T>`.
    pub fn set_opt<T: DomAttachment>(&mut self, value: Option<T>) {
        self.0 = value.map(|v| Box::new(v) as Box<dyn DomAttachment>);
    }

    /// Remove and drop any stored attachment.
    pub fn clear(&mut self) {
        self.0 = None;
    }

    /// Return `true` when no attachment is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}

static FORGET_ANIMATIONS_HOOK: RwLock<Option<fn(u64)>> = RwLock::new(None);

/// Register a callback invoked whenever a `DomInstanceId` is dropped.
///
/// The CSS/animation layer registers its cleanup callback once at startup so
/// `browsr-engine-dom` never depends on `browsr-engine-style`.
pub fn register_forget_animations_hook(hook: fn(u64)) {
    let mut slot = FORGET_ANIMATIONS_HOOK
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    *slot = Some(hook);
}

/// Invoke the registered animation teardown hook, if installed.
pub(crate) fn notify_forget_animations(dom_id: u64) {
    let hook = *FORGET_ANIMATIONS_HOOK
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(callback) = hook {
        callback(dom_id);
    }
}

/// Callback table invoked on DOM mutations affecting `window` named-property access.
#[derive(Clone, Copy)]
pub struct NamedMutationHooks {
    /// Called after `child` is inserted under `parent`.
    pub subtree_inserted: fn(&mut crate::dom::SlabDom, u32, u32),
    /// Called before `child` is removed from `parent`.
    pub subtree_removed: fn(&mut crate::dom::SlabDom, u32, u32),
    /// Called before all children of `parent` are cleared.
    pub children_cleared: fn(&mut crate::dom::SlabDom, u32),
    /// Called after `id` or `name` attribute changes on `slot`.
    pub attr_changed: fn(&mut crate::dom::SlabDom, u32, bool, Option<&str>),
}

static NAMED_MUTATION_HOOKS: RwLock<Option<NamedMutationHooks>> = RwLock::new(None);

/// Register mutation hooks for the JS `window` named-property index.
pub fn register_named_mutation_hooks(hooks: NamedMutationHooks) {
    let mut slot = NAMED_MUTATION_HOOKS
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    *slot = Some(hooks);
}

pub(crate) fn named_mutation_hooks() -> Option<NamedMutationHooks> {
    *NAMED_MUTATION_HOOKS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
}
