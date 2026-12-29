//! Pure-Rust image header probing, bounded RGBA decoding, and LRU decode cache.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::Arc;

use image::{ImageReader, Limits};
use vello_cpu::peniko::ImageAlphaType;
use vello_cpu::{PixelMetadata, Pixmap};

use crate::error::CoreEngineError;

/// Maximum permitted image width or height in pixels.
pub const MAX_IMAGE_DIM: u32 = 4_096;

/// Default byte budget for [`DecodedImageCache`] (32 MiB).
pub const DEFAULT_IMAGE_CACHE_BYTES: usize = 32 * 1024 * 1024;

const MAX_IMAGE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SVG_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_SVG_WIDTH: f32 = 300.0;
const DEFAULT_SVG_HEIGHT: f32 = 150.0;

/// Pixel dimensions read from an encoded image header without decoding pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDimensions {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// Decoded RGBA8 pixel buffer with verified dimensions and cached `vello_cpu` pixmap.
#[derive(Clone)]
pub struct DecodedImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Packed RGBA8 pixel bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
    /// Pre-built `vello_cpu` pixmap reused across frames without per-frame RGBA copies.
    pixmap: Option<Arc<Pixmap>>,
}

impl DecodedImage {
    /// Return a shared handle to the cached `vello_cpu` pixmap built at decode time.
    pub(crate) fn cached_pixmap(&self) -> Option<Arc<Pixmap>> {
        self.pixmap.as_ref().map(Arc::clone)
    }
}

impl std::fmt::Debug for DecodedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("rgba_len", &self.rgba.len())
            .field("has_pixmap", &self.pixmap.is_some())
            .finish()
    }
}

impl PartialEq for DecodedImage {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width && self.height == other.height && self.rgba == other.rgba
    }
}

impl Eq for DecodedImage {}

impl browsr_engine_layout::ImageDimensions for DecodedImageCache {
    fn peek_resolved_dimensions(&self, base_url: Option<&str>, url: &str) -> Option<(u32, u32)> {
        self.peek_resolved(base_url, url)
            .map(|img| (img.width, img.height))
    }
}

/// Probe image dimensions from header bytes only, rejecting zero or oversized dimensions.
///
/// Supports PNG, JPEG, GIF, WebP, and SVG documents (`<svg ...>`).
pub fn probe_image_dimensions(bytes: &[u8]) -> Result<ImageDimensions, CoreEngineError> {
    if is_avif_bytes(bytes) {
        return Err(CoreEngineError::Image(
            "AVIF decoding is not enabled in this build (missing avif feature/decoder dependency)"
                .to_owned(),
        ));
    }
    if is_svg_bytes(bytes) {
        let (_dom, svg_slot) = parse_svg_dom(bytes)?;
        let node = _dom
            .get(svg_slot)
            .ok_or_else(|| CoreEngineError::Image("SVG root element missing".to_owned()))?;
        return extract_svg_dimensions(node);
    }
    let reader = bounded_image_reader(bytes)?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|err| CoreEngineError::Image(format!("dimension probe failed: {err}")))?;
    check_dimensions(width, height)?;
    Ok(ImageDimensions { width, height })
}

/// Probe dimensions first, then decode PNG/JPEG/GIF/WebP or SVG bytes into a verified RGBA8 buffer.
///
/// SVG images are parsed and rasterized purely in CPU memory inside the sandboxed renderer.
pub fn decode_image_rgba(bytes: &[u8]) -> Result<DecodedImage, CoreEngineError> {
    if is_avif_bytes(bytes) {
        return Err(CoreEngineError::Image(
            "AVIF decoding is not enabled in this build (missing avif feature/decoder dependency)"
                .to_owned(),
        ));
    }
    if is_svg_bytes(bytes) {
        return decode_svg_image(bytes);
    }
    let dims = probe_image_dimensions(bytes)?;
    let expected_len = expected_rgba_len(dims.width, dims.height)?;

    let reader = bounded_image_reader(bytes)?;
    let dynamic = reader
        .decode()
        .map_err(|err| CoreEngineError::Image(format!("image decode failed: {err}")))?;
    let rgba_img = dynamic.into_rgba8();
    let width = rgba_img.width();
    let height = rgba_img.height();
    if width != dims.width || height != dims.height {
        return Err(CoreEngineError::Image(format!(
            "decoded dimensions {width}x{height} differ from header {}x{}",
            dims.width, dims.height
        )));
    }
    let rgba = rgba_img.into_raw();
    if rgba.len() != expected_len {
        return Err(CoreEngineError::Image(format!(
            "decoded RGBA length {} does not match expected {expected_len}",
            rgba.len()
        )));
    }

    let pixmap = build_cached_pixmap(width, height, &rgba);
    Ok(DecodedImage {
        width,
        height,
        rgba,
        pixmap,
    })
}

fn build_cached_pixmap(width: u32, height: u32, rgba: &[u8]) -> Option<Arc<Pixmap>> {
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(width), u16::try_from(height)) else {
        return None;
    };
    let expected_len = usize::from(w_u16)
        .checked_mul(usize::from(h_u16))
        .and_then(|n| n.checked_mul(4))?;
    if rgba.len() != expected_len {
        return None;
    }
    let pixmap = Pixmap::from_parts(
        rgba.to_vec(),
        w_u16,
        h_u16,
        PixelMetadata::new(ImageAlphaType::Alpha, true),
    );
    Some(Arc::new(pixmap))
}

fn bounded_image_reader(bytes: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>, CoreEngineError> {
    if bytes.is_empty() {
        return Err(CoreEngineError::Image("empty image bytes".to_owned()));
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| CoreEngineError::Image(format!("format guess failed: {err}")))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC_BYTES);
    reader.limits(limits);
    Ok(reader)
}

#[derive(Clone)]
struct CacheEntry {
    image: Arc<DecodedImage>,
    byte_len: usize,
    last_used: u64,
}

/// Byte-bounded least-recently-used cache of decoded RGBA8 images.
#[derive(Clone)]
pub struct DecodedImageCache {
    max_bytes: usize,
    used_bytes: usize,
    clock: u64,
    entries: HashMap<String, CacheEntry>,
    order: VecDeque<(u64, String)>,
}

impl std::fmt::Debug for DecodedImageCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedImageCache")
            .field("len", &self.entries.len())
            .field("used_bytes", &self.used_bytes)
            .field("max_bytes", &self.max_bytes)
            .finish()
    }
}

impl Default for DecodedImageCache {
    fn default() -> Self {
        Self::new(DEFAULT_IMAGE_CACHE_BYTES)
    }
}

impl DecodedImageCache {
    /// Create a cache capped at `max_bytes` of decoded RGBA pixel data.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            used_bytes: 0,
            clock: 0,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Return a cached image for `key`, or decode `bytes` and insert under the byte cap.
    ///
    /// Rejects single images larger than `max_bytes` without evicting existing entries.
    pub fn insert_or_decode(
        &mut self,
        key: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Arc<DecodedImage>, CoreEngineError> {
        let key = key.into();
        if let Some(hit) = self.get(&key) {
            return Ok(hit);
        }

        let decoded = decode_image_rgba(bytes)?;
        let byte_len = decoded.rgba.len();
        if byte_len > self.max_bytes {
            return Err(CoreEngineError::Image(format!(
                "decoded image ({byte_len} bytes) exceeds cache budget ({} bytes)",
                self.max_bytes
            )));
        }

        self.evict_for(byte_len);
        let arc = Arc::new(decoded);
        let seq = self.next_seq();
        self.used_bytes = self.used_bytes.saturating_add(byte_len);
        self.entries.insert(
            key.clone(),
            CacheEntry {
                image: Arc::clone(&arc),
                byte_len,
                last_used: seq,
            },
        );
        self.order.push_back((seq, key));
        self.compact_order_if_needed();
        Ok(arc)
    }

    /// Look up `key` without updating LRU recency.
    #[must_use]
    pub fn peek(&self, key: &str) -> Option<Arc<DecodedImage>> {
        self.entries.get(key).map(|entry| Arc::clone(&entry.image))
    }

    /// Look up `src` resolved against `base_url` without updating LRU recency,
    /// falling back to raw `src`.
    #[must_use]
    pub fn peek_resolved(&self, base_url: Option<&str>, src: &str) -> Option<Arc<DecodedImage>> {
        let trimmed = src.trim();
        if let Some(base) = base_url
            && let Ok(parsed_base) = url::Url::parse(base)
            && let Ok(resolved) = parsed_base.join(trimmed)
            && let Some(img) = self.peek(resolved.as_str())
        {
            return Some(img);
        }
        self.peek(trimmed).or_else(|| self.peek(src))
    }

    /// Look up `key` and mark it as most recently used.
    pub fn get(&mut self, key: &str) -> Option<Arc<DecodedImage>> {
        let seq = self.next_seq();
        let image = {
            let entry = self.entries.get_mut(key)?;
            entry.last_used = seq;
            Arc::clone(&entry.image)
        };
        self.order.push_back((seq, key.to_owned()));
        self.compact_order_if_needed();
        Some(image)
    }

    /// Drop every cached image and reset `used_bytes` to zero.
    pub fn evict_all(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.used_bytes = 0;
    }

    /// Number of decoded images currently cached.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the cache holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Current total RGBA bytes retained by the cache.
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    /// Configured maximum RGBA byte budget.
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    fn next_seq(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn evict_for(&mut self, needed: usize) {
        while self.used_bytes.saturating_add(needed) > self.max_bytes {
            let Some((seq, key)) = self.order.pop_front() else {
                break;
            };
            let is_live = self
                .entries
                .get(&key)
                .is_some_and(|entry| entry.last_used == seq);
            if is_live && let Some(removed) = self.entries.remove(&key) {
                self.used_bytes = self.used_bytes.saturating_sub(removed.byte_len);
            }
        }
    }

    fn compact_order_if_needed(&mut self) {
        let threshold = self.entries.len().saturating_mul(4).saturating_add(64);
        if self.order.len() <= threshold {
            return;
        }
        let entries = &self.entries;
        self.order.retain(|(seq, key)| {
            entries
                .get(key)
                .is_some_and(|entry| entry.last_used == *seq)
        });
    }
}

fn check_dimensions(width: u32, height: u32) -> Result<(), CoreEngineError> {
    if width == 0 || height == 0 {
        return Err(CoreEngineError::Image(format!(
            "image dimension is zero ({width}x{height})"
        )));
    }
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(CoreEngineError::Image(format!(
            "image dimension {width}x{height} exceeds MAX_IMAGE_DIM ({MAX_IMAGE_DIM})"
        )));
    }
    Ok(())
}

/// Return `true` when `bytes` appear to begin with an SVG document root (`<svg`).
#[must_use]
pub fn is_svg_bytes(bytes: &[u8]) -> bool {
    let without_bom = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let mut rest = without_bom;
    for _ in 0..8 {
        rest = trim_ascii_start(rest);
        if rest.starts_with(b"<?") {
            let Some(end) = find_bytes(rest, b"?>") else {
                return false;
            };
            rest = &rest[end + 2..];
        } else if rest.starts_with(b"<!--") {
            let Some(end) = find_bytes(rest, b"-->") else {
                return false;
            };
            rest = &rest[end + 3..];
        } else if rest.len() >= 9 && rest[..9].eq_ignore_ascii_case(b"<!doctype") {
            let Some(end) = rest.iter().position(|&b| b == b'>') else {
                return false;
            };
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    if rest.len() < 4 || !rest[..4].eq_ignore_ascii_case(b"<svg") {
        return false;
    }
    matches!(
        rest.get(4).copied(),
        None | Some(b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'>' | b'/')
    )
}

fn is_avif_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis")
}

fn trim_ascii_start(mut b: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = b.split_first() {
        if first.is_ascii_whitespace() {
            b = rest;
        } else {
            break;
        }
    }
    b
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn parse_svg_dom(bytes: &[u8]) -> Result<(crate::dom::SlabDom, u32), CoreEngineError> {
    if bytes.is_empty() {
        return Err(CoreEngineError::Image("empty SVG image bytes".to_owned()));
    }
    if bytes.len() > MAX_SVG_IMAGE_BYTES {
        return Err(CoreEngineError::Image(format!(
            "SVG image ({} bytes) exceeds max ({MAX_SVG_IMAGE_BYTES} bytes)",
            bytes.len()
        )));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|err| CoreEngineError::Image(format!("SVG UTF-8 error: {err}")))?;
    let dom = crate::dom::parse_html_chunked(text);
    let svg_slot = dom
        .iter_slots()
        .find(|slot| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("svg")))
        .map(|slot| slot.slot_index)
        .ok_or_else(|| CoreEngineError::Image("SVG root element not found".to_owned()))?;
    Ok((dom, svg_slot))
}

fn decode_svg_image(bytes: &[u8]) -> Result<DecodedImage, CoreEngineError> {
    let (dom, svg_slot) = parse_svg_dom(bytes)?;
    let node = dom
        .get(svg_slot)
        .ok_or_else(|| CoreEngineError::Image("SVG root element missing".to_owned()))?;
    let dims = extract_svg_dimensions(node)?;
    let expected_len = expected_rgba_len(dims.width, dims.height)?;
    let list =
        crate::svg::build_svg_display_list(&dom, svg_slot, dims.width as f32, dims.height as f32);
    let mut rgba = crate::svg::rasterize_svg_display_list_cpu(&list, dims.width, dims.height);
    let _ = crate::svg::composite_svg_images_cpu(
        &dom,
        svg_slot,
        &list,
        dims.width,
        dims.height,
        &mut rgba,
        |bytes| {
            decode_image_rgba(bytes)
                .ok()
                .map(|d| (d.width, d.height, d.rgba))
        },
    );
    if rgba.len() != expected_len {
        return Err(CoreEngineError::Image(format!(
            "SVG raster length {} does not match expected {expected_len}",
            rgba.len()
        )));
    }
    let pixmap = build_cached_pixmap(dims.width, dims.height, &rgba);
    Ok(DecodedImage {
        width: dims.width,
        height: dims.height,
        rgba,
        pixmap,
    })
}

fn extract_svg_dimensions(node: &crate::dom::NodeSlot) -> Result<ImageDimensions, CoreEngineError> {
    let w_attr = node.attr("width").and_then(parse_svg_intrinsic_length);
    let h_attr = node.attr("height").and_then(parse_svg_intrinsic_length);
    let vb = node.attr("viewbox").and_then(crate::svg::parse_viewbox);
    let (w, h) = match (w_attr, h_attr, vb) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(v)) if v.width > 0.0 => (w, w * v.height / v.width),
        (None, Some(h), Some(v)) if v.height > 0.0 => (h * v.width / v.height, h),
        (None, None, Some(v)) => (v.width, v.height),
        (Some(w), None, _) => (w, DEFAULT_SVG_HEIGHT),
        (None, Some(h), _) => (DEFAULT_SVG_WIDTH, h),
        (None, None, None) => (DEFAULT_SVG_WIDTH, DEFAULT_SVG_HEIGHT),
    };
    if !w.is_finite() || !h.is_finite() {
        return Err(CoreEngineError::Image(
            "non-finite SVG intrinsic dimensions".to_owned(),
        ));
    }
    let width = w.round().max(0.0) as u32;
    let height = h.round().max(0.0) as u32;
    check_dimensions(width, height)?;
    Ok(ImageDimensions { width, height })
}

fn parse_svg_intrinsic_length(raw: &str) -> Option<f32> {
    let s = raw.trim();
    if s.is_empty() || s.ends_with('%') {
        return None;
    }
    let (num_str, factor) = if let Some(n) = s.strip_suffix("px") {
        (n, 1.0)
    } else if let Some(n) = s.strip_suffix("pt") {
        (n, 96.0 / 72.0)
    } else if let Some(n) = s.strip_suffix("pc") {
        (n, 16.0)
    } else if let Some(n) = s.strip_suffix("in") {
        (n, 96.0)
    } else if let Some(n) = s.strip_suffix("cm") {
        (n, 96.0 / 2.54)
    } else if let Some(n) = s.strip_suffix("mm") {
        (n, 96.0 / 25.4)
    } else {
        (s, 1.0)
    };
    let val = num_str.trim().parse::<f32>().ok()? * factor;
    (val.is_finite() && val > 0.0).then_some(val)
}

fn expected_rgba_len(width: u32, height: u32) -> Result<usize, CoreEngineError> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| CoreEngineError::Image("image RGBA buffer size overflow".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_svg_bytes_with_explicit_and_viewbox_dimensions() {
        let svg = br##"<?xml version="1.0" encoding="UTF-8"?>
            <!-- icon -->
            <svg width="24" height="24" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg">
                <rect x="0" y="0" width="24" height="24" fill="#3366cc"/>
            </svg>"##;
        assert!(is_svg_bytes(svg));
        let dims = probe_image_dimensions(svg).expect("probe svg");
        assert_eq!(
            dims,
            ImageDimensions {
                width: 24,
                height: 24
            }
        );
        let img = decode_image_rgba(svg).expect("decode svg");
        assert_eq!((img.width, img.height), (24, 24));
        let center = ((12 * 24 + 12) * 4) as usize;
        assert_eq!(&img.rgba[center..center + 4], &[0x33, 0x66, 0xCC, 0xFF]);

        let vb_only =
            br##"<svg viewBox="0 0 40 20"><rect width="40" height="20" fill="#ff0000"/></svg>"##;
        let img2 = decode_image_rgba(vb_only).expect("decode viewbox svg");
        assert_eq!((img2.width, img2.height), (40, 20));
    }

    #[test]
    fn rejects_avif_with_clear_dep_gap_error() {
        let fake_avif = b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00mif1";
        let err = decode_image_rgba(fake_avif).expect_err("avif unsupported");
        assert!(err.to_string().contains("AVIF"));
    }
}
