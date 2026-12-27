//! CSS float exclusion context (`float: left | right` and `clear: left | right | both | none`).

#![allow(dead_code)]

/// Physical side to which a floated box is shifted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatSide {
    /// Float aligned to the left edge of the available line band.
    Left,
    /// Float aligned to the right edge of the available line band.
    Right,
}

impl FloatSide {
    /// Resolve a logical or physical float specification against inline direction (`is_rtl`).
    ///
    /// Pass `(is_none, is_right)` or map directly from `FloatMode::resolve_is_right`.
    #[must_use]
    pub const fn from_resolved(is_right: Option<bool>) -> Option<Self> {
        match is_right {
            Some(false) => Some(Self::Left),
            Some(true) => Some(Self::Right),
            None => None,
        }
    }
}

/// Physical side clearance constraint applied before placing a block or float.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ClearSide {
    /// Do not advance past active floats.
    #[default]
    None,
    /// Advance below all active left floats.
    Left,
    /// Advance below all active right floats.
    Right,
    /// Advance below all active left and right floats.
    Both,
}

impl ClearSide {
    /// Construct from resolved physical `(clear_left, clear_right)` flags.
    #[must_use]
    pub const fn from_flags(left: bool, right: bool) -> Self {
        match (left, right) {
            (false, false) => Self::None,
            (true, false) => Self::Left,
            (false, true) => Self::Right,
            (true, true) => Self::Both,
        }
    }
}

/// Geometry of a placed float exclusion box (margin box coordinates).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedFloat {
    /// Optional caller-supplied identifier (such as a DOM slot index).
    pub id: u32,
    /// Physical side of the float.
    pub side: FloatSide,
    /// Left coordinate of the float's margin box.
    pub x: f32,
    /// Top coordinate of the float's margin box.
    pub y: f32,
    /// Width of the float's margin box (`>= 0.0`).
    pub width: f32,
    /// Height of the float's margin box (`>= 0.0`).
    pub height: f32,
}

impl PlacedFloat {
    /// Right edge (`x + width`).
    #[must_use]
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// Bottom edge (`y + height`).
    #[must_use]
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Return `true` when this float vertically intersects `[y, y + height)`.
    ///
    /// Zero-height queries test half-open point containment `[self.y, self.bottom())`.
    #[must_use]
    pub fn overlaps_y(&self, y: f32, height: f32) -> bool {
        if self.height <= 0.0 {
            return false;
        }
        let end_y = y + height.max(0.0);
        if height <= 0.0 {
            self.y <= y && y < self.bottom()
        } else {
            self.y < end_y && y < self.bottom()
        }
    }
}

/// Available horizontal span for a line box or float at a given vertical band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineBand {
    /// Left edge available after excluding left floats.
    pub left: f32,
    /// Right edge available after excluding right floats.
    pub right: f32,
    /// Available horizontal width (`(right - left).max(0.0)`).
    pub width: f32,
}

/// Active float exclusion tracker scoped to one block formatting context (BFC).
#[derive(Debug, Clone, PartialEq)]
pub struct FloatContext {
    origin_x: f32,
    containing_width: f32,
    floats: Vec<PlacedFloat>,
    last_float_top: f32,
}

impl FloatContext {
    /// Create a float exclusion context spanning `[0.0, containing_width]`.
    #[must_use]
    pub fn new(containing_width: f32) -> Self {
        Self::with_origin(0.0, containing_width)
    }

    /// Create a float exclusion context spanning `[origin_x, origin_x + containing_width]`.
    #[must_use]
    pub fn with_origin(origin_x: f32, containing_width: f32) -> Self {
        let ox = if origin_x.is_finite() { origin_x } else { 0.0 };
        let cw = if containing_width.is_finite() {
            containing_width.max(0.0)
        } else {
            0.0
        };
        Self {
            origin_x: ox,
            containing_width: cw,
            floats: Vec::new(),
            last_float_top: f32::NEG_INFINITY,
        }
    }

    /// Return the containing block's left coordinate.
    #[must_use]
    pub const fn origin_x(&self) -> f32 {
        self.origin_x
    }

    /// Return the containing block's inline width.
    #[must_use]
    pub const fn containing_width(&self) -> f32 {
        self.containing_width
    }

    /// Return all placed floats in insertion order.
    #[must_use]
    pub fn floats(&self) -> &[PlacedFloat] {
        &self.floats
    }

    /// Return `true` when no floats have been placed yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.floats.is_empty()
    }

    /// Remove all tracked floats.
    pub fn reset(&mut self) {
        self.floats.clear();
        self.last_float_top = f32::NEG_INFINITY;
    }

    /// Shift all placed floats and the containing origin by `(dx, dy)`.
    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.origin_x += dx;
        if self.last_float_top.is_finite() {
            self.last_float_top += dy;
        }
        for fl in &mut self.floats {
            fl.x += dx;
            fl.y += dy;
        }
    }

    /// Advance `current_y` past all active floats matching `clear` (CSS 2.1 §9.5.2).
    #[must_use]
    pub fn clear_y(&self, current_y: f32, clear: ClearSide) -> f32 {
        let mut y = current_y;
        if clear == ClearSide::None {
            return y;
        }
        for fl in &self.floats {
            let matches_side = match clear {
                ClearSide::None => false,
                ClearSide::Left => fl.side == FloatSide::Left,
                ClearSide::Right => fl.side == FloatSide::Right,
                ClearSide::Both => true,
            };
            if matches_side {
                y = y.max(fl.bottom());
            }
        }
        y
    }

    /// Return the lowest bottom edge among placed floats (optionally filtered by `side`).
    #[must_use]
    pub fn lowest_float_bottom(&self, side: Option<FloatSide>) -> f32 {
        let mut bottom = f32::NEG_INFINITY;
        for fl in &self.floats {
            if side.is_none() || side == Some(fl.side) {
                bottom = bottom.max(fl.bottom());
            }
        }
        if bottom.is_finite() { bottom } else { 0.0 }
    }

    /// Return the horizontal [`LineBand`] left open by active floats overlapping `[y, y + height)`.
    #[must_use]
    pub fn available_band(&self, y: f32, height: f32) -> LineBand {
        let mut left = self.origin_x;
        let mut right = self.origin_x + self.containing_width;
        for fl in &self.floats {
            if !fl.overlaps_y(y, height) {
                continue;
            }
            match fl.side {
                FloatSide::Left => left = left.max(fl.right()),
                FloatSide::Right => right = right.min(fl.x),
            }
        }
        LineBand {
            left,
            right,
            width: (right - left).max(0.0),
        }
    }

    /// Find the nearest float bottom strictly below `y` overlapping `[y, y + height)`.
    #[must_use]
    pub fn next_float_bottom_after(&self, y: f32, height: f32) -> Option<f32> {
        let mut best: Option<f32> = None;
        for fl in &self.floats {
            let b = fl.bottom();
            if fl.overlaps_y(y, height) && b > y {
                best = Some(best.map_or(b, |prev| prev.min(b)));
            }
        }
        best
    }

    /// Find the earliest `y >= start_y` where available width is at least `min_width`,
    /// or where no floats remain overlapping the band.
    #[must_use]
    pub fn find_line_band(&self, start_y: f32, min_width: f32, height: f32) -> (f32, LineBand) {
        let mut y = start_y;
        let need = if min_width.is_finite() {
            min_width.max(0.0)
        } else {
            0.0
        };
        let h = height.max(0.0);
        for _ in 0..=self.floats.len() {
            let band = self.available_band(y, h);
            if band.width + 0.01 >= need {
                return (y, band);
            }
            let Some(next_y) = self.next_float_bottom_after(y, h) else {
                return (y, band);
            };
            if next_y <= y {
                return (y, band);
            }
            y = next_y;
        }
        (y, self.available_band(y, h))
    }

    /// Place a float box without overlapping existing floats (CSS 2.1 §9.5.1).
    pub fn place_float(
        &mut self,
        id: u32,
        side: FloatSide,
        width: f32,
        height: f32,
        min_y: f32,
        clear: ClearSide,
    ) -> PlacedFloat {
        let w = if width.is_finite() {
            width.max(0.0)
        } else {
            0.0
        };
        let h = if height.is_finite() {
            height.max(0.0)
        } else {
            0.0
        };
        let mut y = self.clear_y(min_y, clear);
        if self.last_float_top.is_finite() {
            y = y.max(self.last_float_top);
        }

        let x = loop {
            if let Some(slot_x) = self.find_float_x(side, y, w, h) {
                break slot_x;
            }
            let Some(next_y) = self.next_float_bottom_after(y, h) else {
                break match side {
                    FloatSide::Left => self.origin_x,
                    FloatSide::Right => {
                        (self.origin_x + self.containing_width - w).max(self.origin_x)
                    }
                };
            };
            if next_y <= y {
                break match side {
                    FloatSide::Left => self.origin_x,
                    FloatSide::Right => {
                        (self.origin_x + self.containing_width - w).max(self.origin_x)
                    }
                };
            }
            y = next_y;
        };

        let placed = PlacedFloat {
            id,
            side,
            x,
            y,
            width: w,
            height: h,
        };
        self.last_float_top = self.last_float_top.max(y);
        self.floats.push(placed);
        placed
    }

    fn find_float_x(&self, side: FloatSide, y: f32, width: f32, height: f32) -> Option<f32> {
        let mut intervals: Vec<(f32, f32)> = self
            .floats
            .iter()
            .filter(|fl| fl.overlaps_y(y, height))
            .map(|fl| (fl.x, fl.right()))
            .collect();
        if intervals.is_empty() {
            return Some(match side {
                FloatSide::Left => self.origin_x,
                FloatSide::Right => {
                    (self.origin_x + self.containing_width - width).max(self.origin_x)
                }
            });
        }
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
        let container_right = self.origin_x + self.containing_width;
        let mut gaps: Vec<(f32, f32)> = Vec::new();
        let mut cursor = self.origin_x;
        for (l, r) in intervals {
            if l > cursor + 0.01 {
                gaps.push((cursor, l.min(container_right)));
            }
            cursor = cursor.max(r);
        }
        if container_right > cursor + 0.01 {
            gaps.push((cursor, container_right));
        }
        match side {
            FloatSide::Left => gaps
                .into_iter()
                .find(|&(l, r)| (r - l) + 0.01 >= width)
                .map(|(l, _)| l),
            FloatSide::Right => gaps
                .into_iter()
                .rev()
                .find(|&(l, r)| (r - l) + 0.01 >= width)
                .map(|(_, r)| (r - width).max(self.origin_x)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_floats_stack_horizontally_then_wrap_without_overlap() {
        let mut ctx = FloatContext::new(200.0);
        let f1 = ctx.place_float(1, FloatSide::Left, 80.0, 40.0, 0.0, ClearSide::None);
        let f2 = ctx.place_float(2, FloatSide::Left, 80.0, 60.0, 0.0, ClearSide::None);
        let f3 = ctx.place_float(3, FloatSide::Left, 80.0, 30.0, 0.0, ClearSide::None);

        assert_eq!((f1.x, f1.y), (0.0, 0.0));
        assert_eq!((f2.x, f2.y), (80.0, 0.0));
        // Only 40px remains at y=0, so f3 drops past f1 (y=40) where f2 still blocks 80..160.
        assert_eq!((f3.x, f3.y), (0.0, 40.0));
    }

    #[test]
    fn left_and_right_floats_shorten_available_line_band() {
        let mut ctx = FloatContext::new(300.0);
        let left = ctx.place_float(1, FloatSide::Left, 70.0, 50.0, 0.0, ClearSide::None);
        let right = ctx.place_float(2, FloatSide::Right, 80.0, 90.0, 0.0, ClearSide::None);
        assert_eq!(left.x, 0.0);
        assert_eq!(right.x, 220.0);

        let mid = ctx.available_band(10.0, 20.0);
        assert_eq!((mid.left, mid.right, mid.width), (70.0, 220.0, 150.0));

        let below_left = ctx.available_band(60.0, 20.0);
        assert_eq!(
            (below_left.left, below_left.right, below_left.width),
            (0.0, 220.0, 220.0)
        );

        let (found_y, found_band) = ctx.find_line_band(0.0, 200.0, 16.0);
        assert_eq!(found_y, 50.0);
        assert_eq!(found_band.width, 220.0);
    }

    #[test]
    fn clear_left_right_and_both_advance_y_past_matching_floats() {
        let mut ctx = FloatContext::new(400.0);
        let _ = ctx.place_float(1, FloatSide::Left, 100.0, 50.0, 10.0, ClearSide::None);
        let _ = ctx.place_float(2, FloatSide::Right, 100.0, 90.0, 10.0, ClearSide::None);

        assert_eq!(ctx.clear_y(10.0, ClearSide::None), 10.0);
        assert_eq!(ctx.clear_y(10.0, ClearSide::Left), 60.0);
        assert_eq!(ctx.clear_y(10.0, ClearSide::Right), 100.0);
        assert_eq!(ctx.clear_y(10.0, ClearSide::Both), 100.0);

        let cleared = ctx.place_float(3, FloatSide::Left, 100.0, 20.0, 20.0, ClearSide::Both);
        assert_eq!((cleared.x, cleared.y), (0.0, 100.0));
        assert_eq!(ctx.lowest_float_bottom(None), 120.0);
        assert_eq!(ctx.lowest_float_bottom(Some(FloatSide::Right)), 100.0);
    }

    #[test]
    fn oversized_float_places_without_looping() {
        let mut ctx = FloatContext::new(100.0);
        let big = ctx.place_float(1, FloatSide::Right, 180.0, 30.0, 0.0, ClearSide::None);
        assert_eq!((big.x, big.y), (0.0, 0.0));
    }
}
