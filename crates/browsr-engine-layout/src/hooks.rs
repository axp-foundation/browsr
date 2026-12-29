//! Process-wide runtime hooks supplied by `browsr-engine-core` to keep layout free of IPC and decoding.

use std::sync::{Arc, OnceLock};

use shapr::fonts::FontId;

/// Callback resolving a missing glyph to an OS fallback font buffer and identifier.
pub type SystemFallbackHook = fn(char, Option<&str>, u16, bool) -> Option<(Arc<[u8]>, FontId)>;

/// Callback probing encoded image header bytes for `(width, height)` in pixels.
pub type ImageDimensionProbeHook = fn(&[u8]) -> Option<(u32, u32)>;

static SYSTEM_FALLBACK_HOOK: OnceLock<SystemFallbackHook> = OnceLock::new();
static IMAGE_DIMENSION_PROBE_HOOK: OnceLock<ImageDimensionProbeHook> = OnceLock::new();

/// Install the host-provided OS fallback font resolver hook.
pub fn register_system_fallback_hook(hook: SystemFallbackHook) {
    let _ = SYSTEM_FALLBACK_HOOK.set(hook);
}

/// Resolve a fallback font for `ch` via the registered hook, if installed.
pub(crate) fn resolve_system_fallback(
    ch: char,
    family_list: Option<&str>,
    weight: u16,
    italic: bool,
) -> Option<(Arc<[u8]>, FontId)> {
    let hook = SYSTEM_FALLBACK_HOOK.get()?;
    hook(ch, family_list, weight, italic)
}

/// Install the host-provided encoded image header dimension probe hook.
pub fn register_image_dimension_probe_hook(hook: ImageDimensionProbeHook) {
    let _ = IMAGE_DIMENSION_PROBE_HOOK.set(hook);
}

/// Probe encoded image header bytes for `(width, height)` via the registered hook, if installed.
pub(crate) fn probe_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let hook = IMAGE_DIMENSION_PROBE_HOOK.get()?;
    hook(bytes)
}
