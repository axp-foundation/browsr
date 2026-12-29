//! Unified `skrifa::outline::OutlinePen` appending Y-flipped glyph outlines into a `BezPath`.

use skrifa::outline::OutlinePen;
use vello_cpu::kurbo::BezPath;

/// Appends `skrifa` glyph outline commands into a `kurbo::BezPath` with OpenType-to-viewport
/// Y-axis inversion (`oy - y`).
pub struct OffsetFlipPen<'a> {
    /// Destination vector path receiving emitted segments.
    pub path: &'a mut BezPath,
    /// Horizontal translation applied to every control and end point.
    pub ox: f64,
    /// Vertical baseline coordinate from which outline Y values are subtracted.
    pub oy: f64,
}

impl<'a> OffsetFlipPen<'a> {
    /// Construct an [`OffsetFlipPen`] translating to `(ox, oy)` with Y flipped.
    #[must_use]
    pub fn new(path: &'a mut BezPath, ox: f64, oy: f64) -> Self {
        Self { path, ox, oy }
    }
}

impl OutlinePen for OffsetFlipPen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path
            .move_to((self.ox + f64::from(x), self.oy - f64::from(y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.path
            .line_to((self.ox + f64::from(x), self.oy - f64::from(y)));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.path.quad_to(
            (self.ox + f64::from(cx0), self.oy - f64::from(cy0)),
            (self.ox + f64::from(x), self.oy - f64::from(y)),
        );
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.path.curve_to(
            (self.ox + f64::from(cx0), self.oy - f64::from(cy0)),
            (self.ox + f64::from(cx1), self.oy - f64::from(cy1)),
            (self.ox + f64::from(x), self.oy - f64::from(y)),
        );
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}
