//! Pure layout/text hooks decoupling `src/js/` leaf helpers from `browsr-engine-layout`.

use std::sync::OnceLock;

use crate::css::ComputedStyle;
use crate::dom::{NodeSlot, SlabDom};

/// Callback extracting rendered `innerText` for a DOM slot without computed styles.
pub type InnerTextHook = fn(&SlabDom, u32) -> String;

/// Callback checking whether a DOM slot generates no layout box.
pub type NotRenderedHook = fn(&NodeSlot, Option<&ComputedStyle>) -> bool;

/// Callback resolving CSS `transform` translation offset `(tx, ty)` for a box size.
pub type TransformTranslationHook = fn(&ComputedStyle, f32, f32) -> (f32, f32);

static INNER_TEXT_HOOK: OnceLock<InnerTextHook> = OnceLock::new();
static NOT_RENDERED_HOOK: OnceLock<NotRenderedHook> = OnceLock::new();
static TRANSFORM_TRANSLATION_HOOK: OnceLock<TransformTranslationHook> = OnceLock::new();

/// Install the coordinator's `innerText` extraction hook.
pub fn register_inner_text_hook(hook: InnerTextHook) {
    let _ = INNER_TEXT_HOOK.set(hook);
}

/// Install the coordinator's `is_not_rendered` predicate hook.
pub fn register_not_rendered_hook(hook: NotRenderedHook) {
    let _ = NOT_RENDERED_HOOK.set(hook);
}

/// Install the coordinator's `resolve_transform_translation` hook.
pub fn register_transform_translation_hook(hook: TransformTranslationHook) {
    let _ = TRANSFORM_TRANSLATION_HOOK.set(hook);
}

/// Resolve CSS `transform` translation `(tx, ty)` via the registered hook.
pub(crate) fn resolve_transform_translation(
    style: &ComputedStyle,
    box_w: f32,
    box_h: f32,
) -> (f32, f32) {
    match TRANSFORM_TRANSLATION_HOOK.get() {
        Some(hook) => hook(style, box_w, box_h),
        None => (0.0, 0.0),
    }
}

/// Extract rendered `innerText` for `slot` in `dom` via the registered hook.
pub(crate) fn inner_text(dom: &SlabDom, slot: u32) -> String {
    match INNER_TEXT_HOOK.get() {
        Some(hook) => hook(dom, slot),
        None => dom.text_content(slot),
    }
}

/// Check whether `node` with `style` is excluded from layout via the registered hook.
pub(crate) fn is_not_rendered(node: &NodeSlot, style: Option<&ComputedStyle>) -> bool {
    match NOT_RENDERED_HOOK.get() {
        Some(hook) => hook(node, style),
        None => false,
    }
}
