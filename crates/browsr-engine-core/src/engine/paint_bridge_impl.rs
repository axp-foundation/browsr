//! Concrete `Canvas2DBackend` wrapper over `browsr_engine_paint::canvas2d::Canvas2D`.

use crate::canvas2d::Canvas2D;
use crate::js::WebApiError;
use crate::js::canvas_bridge::Canvas2DBackend;

struct PaintCanvas2D(Canvas2D);

impl Canvas2DBackend for PaintCanvas2D {
    fn width(&self) -> u32 {
        self.0.width()
    }
    fn height(&self) -> u32 {
        self.0.height()
    }
    fn byte_len(&self) -> usize {
        self.0.byte_len()
    }
    fn is_origin_clean(&self) -> bool {
        self.0.is_origin_clean()
    }
    fn mark_tainted(&mut self) {
        self.0.mark_tainted();
    }
    fn snapshot_rgba(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.0.snapshot_rgba()
    }
    fn take_snapshot_if_dirty(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.0.take_snapshot_if_dirty()
    }
    fn fill_style(&self) -> &str {
        self.0.fill_style()
    }
    fn set_fill_style(&mut self, value: &str) {
        let _ = self.0.set_fill_style(value);
    }
    fn stroke_style(&self) -> &str {
        self.0.stroke_style()
    }
    fn set_stroke_style(&mut self, value: &str) {
        let _ = self.0.set_stroke_style(value);
    }
    fn line_width(&self) -> f64 {
        self.0.line_width()
    }
    fn set_line_width(&mut self, value: f64) {
        self.0.set_line_width(value);
    }
    fn global_alpha(&self) -> f64 {
        self.0.global_alpha()
    }
    fn set_global_alpha(&mut self, value: f64) {
        self.0.set_global_alpha(value);
    }
    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.0.fill_rect(x, y, w, h);
    }
    fn stroke_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.0.stroke_rect(x, y, w, h);
    }
    fn clear_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.0.clear_rect(x, y, w, h);
    }
    fn begin_path(&mut self) {
        self.0.begin_path();
    }
    fn close_path(&mut self) {
        self.0.close_path();
    }
    fn move_to(&mut self, x: f64, y: f64) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f64, y: f64) {
        self.0.line_to(x, y);
    }
    fn arc(&mut self, x: f64, y: f64, r: f64, start: f64, end: f64, ccw: bool) {
        self.0.arc(x, y, r, start, end, ccw);
    }
    fn fill(&mut self) {
        self.0.fill();
    }
    fn stroke(&mut self) {
        self.0.stroke();
    }
    fn clip(&mut self) {
        self.0.clip();
    }
    fn get_image_data(
        &mut self,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
    ) -> Result<(u32, u32, Vec<u8>), WebApiError> {
        self.0
            .get_image_data(sx, sy, sw, sh)
            .map(|img| (img.width, img.height, img.data))
            .map_err(paint_err_to_webapi)
    }
    fn put_image_data(&mut self, w: u32, h: u32, bytes: &[u8], dx: i32, dy: i32) {
        self.0.put_image_data(w, h, bytes, dx, dy);
    }
    fn to_encoded_bytes(
        &mut self,
        mime: &str,
        quality: Option<f64>,
    ) -> Result<(Vec<u8>, &'static str), WebApiError> {
        self.0
            .to_encoded_bytes(mime, quality)
            .map_err(paint_err_to_webapi)
    }
}

fn paint_err_to_webapi(err: browsr_engine_paint::PaintError) -> WebApiError {
    match err {
        browsr_engine_paint::PaintError::Image(msg)
        | browsr_engine_paint::PaintError::Paint(msg) => WebApiError::Paint(msg),
        browsr_engine_paint::PaintError::ActionRejected(msg) => WebApiError::ActionRejected(msg),
    }
}

/// Allocate a `browsr-engine-paint` [`Canvas2D`] wrapped in [`Canvas2DBackend`].
pub(super) fn create_canvas2d_backend(
    width: u32,
    height: u32,
) -> Result<Box<dyn Canvas2DBackend>, WebApiError> {
    Canvas2D::new(width, height)
        .map(|c| Box::new(PaintCanvas2D(c)) as Box<dyn Canvas2DBackend>)
        .map_err(paint_err_to_webapi)
}
