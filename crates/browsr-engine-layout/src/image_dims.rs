//! Narrow read-only image dimension lookup trait separating layout from pixel decoding.

/// Read-only lookup of cached image dimensions without exposing pixel buffers.
pub trait ImageDimensions {
    /// Return `(width, height)` in pixels for `url` resolved against `base_url`, if cached.
    fn peek_resolved_dimensions(&self, base_url: Option<&str>, url: &str) -> Option<(u32, u32)>;
}
