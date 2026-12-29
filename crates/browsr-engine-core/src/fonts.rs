//! Re-export bridge combining `shapr::fonts` with Linux IPC slab builders.

#[cfg(target_os = "linux")]
pub use crate::fonts_slab::{build_bundled_orlo_font_slab, build_bundled_web_font_slab};
pub use shapr::fonts::*;
