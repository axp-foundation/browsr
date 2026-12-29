//! Coordinator-registered hooks and constants decoupling WebAPI bindings from `browsr-engine-paint`.

use std::any::Any;
use std::sync::{Arc, OnceLock};

/// Type-erased decoded image cache handle passed across the WebAPI boundary.
pub(crate) type OpaqueImageCache = Arc<dyn Any + Send + Sync>;

/// Maximum permitted dimension (width or height) for a 2D canvas surface in pixels.
pub(crate) const MAX_CANVAS_DIM: u32 = 4_096;

/// Maximum permitted byte size for a single 2D canvas RGBA8 buffer (64 MiB).
pub(crate) const MAX_CANVAS_BYTES: usize = 64 * 1024 * 1024;

/// Maximum combined byte size across all live 2D/WebGL surfaces in one realm (128 MiB).
pub(crate) const MAX_TOTAL_CANVAS_BYTES: usize = 128 * 1024 * 1024;

/// Decoded RGBA8 pixel buffer returned through the coordinator image decode hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedImageRgba {
    /// Width in pixels.
    pub(crate) width: u32,
    /// Height in pixels.
    pub(crate) height: u32,
    /// Packed RGBA8 pixel bytes (`width * height * 4`).
    pub(crate) rgba: Vec<u8>,
}

/// Callback decoding encoded image bytes into RGBA8 pixels.
pub type ImageDecodeHook = fn(&[u8]) -> Result<DecodedImageRgba, String>;

/// Callback probing encoded image bytes for `(width, height)` in pixels.
pub type ImageDimsHook = fn(&[u8]) -> Option<(u32, u32)>;

static IMAGE_DECODE_HOOK: OnceLock<ImageDecodeHook> = OnceLock::new();
static IMAGE_DIMS_HOOK: OnceLock<ImageDimsHook> = OnceLock::new();

/// Install the coordinator's encoded image RGBA decoder hook.
pub fn register_image_decode_hook(hook: ImageDecodeHook) {
    let _ = IMAGE_DECODE_HOOK.set(hook);
}

/// Install the coordinator's encoded image dimension probe hook.
pub fn register_image_dims_hook(hook: ImageDimsHook) {
    let _ = IMAGE_DIMS_HOOK.set(hook);
}

/// Decode encoded image bytes into RGBA8 pixels via the registered hook.
pub(crate) fn decode_image_rgba(bytes: &[u8]) -> Result<DecodedImageRgba, String> {
    let Some(hook) = IMAGE_DECODE_HOOK.get() else {
        return Err("image decode hook not registered".to_owned());
    };
    hook(bytes)
}

/// Probe encoded image bytes for `(width, height)` via the registered hook.
pub(crate) fn probe_image_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    let hook = IMAGE_DIMS_HOOK.get()?;
    hook(bytes)
}

/// Encode `input` as standard RFC 4648 base64 with `=` padding.
pub(crate) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let (chunks, rem) = input.as_chunks::<3>();
    for c in chunks {
        let n = (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2]);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
    }
    if rem.len() == 1 {
        let n = u32::from(rem[0]) << 16;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem.len() == 2 {
        let n = (u32::from(rem[0]) << 16) | (u32::from(rem[1]) << 8);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push('=');
    }
    out
}
