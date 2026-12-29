//! Coordinator-registered `Canvas2DBackend` trait decoupling `js/web_std` from `browsr-engine-paint`.

use std::sync::OnceLock;

use crate::js::error::WebApiError;

/// Abstract 2D canvas drawing backend owned by `browsr-engine-paint` and injected by `engine`.
pub trait Canvas2DBackend {
    /// Canvas width in pixels.
    fn width(&self) -> u32;
    /// Canvas height in pixels.
    fn height(&self) -> u32;
    /// Backing pixel buffer size in bytes.
    fn byte_len(&self) -> usize;
    /// Whether the canvas origin remains clean for readback/export.
    fn is_origin_clean(&self) -> bool;
    /// Mark the canvas origin as tainted by cross-origin content.
    fn mark_tainted(&mut self);
    /// Return a copy of the current `(width, height, rgba)` buffer if available.
    fn snapshot_rgba(&mut self) -> Option<(u32, u32, Vec<u8>)>;
    /// Return `(width, height, rgba)` only when the surface was modified since the last snapshot.
    fn take_snapshot_if_dirty(&mut self) -> Option<(u32, u32, Vec<u8>)>;
    /// Return the current CSS `fillStyle` serialization.
    fn fill_style(&self) -> &str;
    /// Parse and assign `fillStyle`.
    fn set_fill_style(&mut self, value: &str);
    /// Return the current CSS `strokeStyle` serialization.
    fn stroke_style(&self) -> &str;
    /// Parse and assign `strokeStyle`.
    fn set_stroke_style(&mut self, value: &str);
    /// Return the current `lineWidth`.
    fn line_width(&self) -> f64;
    /// Set `lineWidth`.
    fn set_line_width(&mut self, value: f64);
    /// Return the current `globalAlpha`.
    fn global_alpha(&self) -> f64;
    /// Set `globalAlpha`.
    fn set_global_alpha(&mut self, value: f64);
    /// Fill an axis-aligned rectangle.
    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64);
    /// Stroke an axis-aligned rectangle.
    fn stroke_rect(&mut self, x: f64, y: f64, w: f64, h: f64);
    /// Clear an axis-aligned rectangle to transparent black.
    fn clear_rect(&mut self, x: f64, y: f64, w: f64, h: f64);
    /// Begin a new current path.
    fn begin_path(&mut self);
    /// Close the current subpath.
    fn close_path(&mut self);
    /// Move the path cursor to `(x, y)`.
    fn move_to(&mut self, x: f64, y: f64);
    /// Add a straight line segment to `(x, y)`.
    fn line_to(&mut self, x: f64, y: f64);
    /// Add a circular arc segment.
    fn arc(&mut self, x: f64, y: f64, r: f64, start: f64, end: f64, ccw: bool);
    /// Fill the current path.
    fn fill(&mut self);
    /// Stroke the current path.
    fn stroke(&mut self);
    /// Intersect the active clip region with the current path.
    fn clip(&mut self);
    /// Read RGBA8 pixels for the requested rectangle.
    fn get_image_data(
        &mut self,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
    ) -> Result<(u32, u32, Vec<u8>), WebApiError>;
    /// Write RGBA8 pixels into the canvas at `(dx, dy)`.
    fn put_image_data(&mut self, w: u32, h: u32, bytes: &[u8], dx: i32, dy: i32);
    /// Encode the canvas surface as PNG/JPEG bytes and return `(bytes, canonical_mime)`.
    fn to_encoded_bytes(
        &mut self,
        mime: &str,
        quality: Option<f64>,
    ) -> Result<(Vec<u8>, &'static str), WebApiError>;
}

/// Factory creating a boxed [`Canvas2DBackend`] of size `(width, height)`.
pub type Canvas2DFactory = fn(u32, u32) -> Result<Box<dyn Canvas2DBackend>, WebApiError>;

static CANVAS2D_FACTORY: OnceLock<Canvas2DFactory> = OnceLock::new();

/// Install the coordinator's [`Canvas2DBackend`] factory hook.
pub fn register_canvas2d_factory(factory: Canvas2DFactory) {
    let _ = CANVAS2D_FACTORY.set(factory);
}

/// Allocate a new 2D canvas surface via the registered factory hook.
pub(crate) fn create_canvas2d(
    width: u32,
    height: u32,
) -> Result<Box<dyn Canvas2DBackend>, WebApiError> {
    let Some(factory) = CANVAS2D_FACTORY.get() else {
        return Err(WebApiError::Paint(
            "canvas2d factory hook not registered".to_owned(),
        ));
    };
    factory(width, height)
}
