//! Places of the scroll bars that lie over the content of an area.

use super::tree::Rect;

/// Width of the strip along the edge that belongs to a bar.
const STRIP: f32 = 12.0;
/// Distance of the thumb from the edges of its strip.
const MARGIN: f32 = 2.0;
/// Shortest thumb.
const SHORTEST: f32 = 24.0;
/// Rounding error that needs no bar.
const TOLERANCE: f32 = 1.0;

/// What an area shows of its content.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scrolled {
    /// Visible part of the area.
    pub port: Rect,
    /// Current scroll offset inside the area.
    pub offset: (f32, f32),
    /// Minimum allowed scroll offset.
    pub min: (f32, f32),
    /// Maximum allowed scroll offset.
    pub max: (f32, f32),
}

/// One scroll bar, in the coordinates of its area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollBar {
    /// Whether this scrollbar is vertical (`true`) or horizontal (`false`).
    pub is_vertical: bool,
    /// Strip that takes the presses.
    pub strip: Rect,
    /// Draggable thumb rectangle inside `strip`.
    pub thumb: Rect,
    /// How far the content scrolls when the thumb moves by one pixel.
    pub per_pixel: f32,
}

impl ScrollBar {
    /// Return the bars of an area. The user scrolls only the axes `(x, y)` in `user`.
    pub fn of(area: Scrolled, user: (bool, bool), is_thin: bool) -> Vec<Self> {
        let Scrolled {
            port,
            offset,
            min,
            max,
        } = area;
        let range = (max.0 - min.0, max.1 - min.1);
        let shows_x = user.0 && range.0 > TOLERANCE && port.height >= 2.0 * STRIP;
        let shows_y = user.1 && range.1 > TOLERANCE && port.width >= 2.0 * STRIP;
        // Two bars leave the corner free.
        let (len_x, len_y) = (
            port.width - if shows_y { STRIP } else { 0.0 },
            port.height - if shows_x { STRIP } else { 0.0 },
        );
        let mut bars = Vec::new();
        if shows_y && len_y >= SHORTEST {
            let (at, len) = thumb(len_y, port.height, range.1, offset.1 - min.1);
            bars.push(Self::placed(true, port, len_y, (at, len), range.1, is_thin));
        }
        if shows_x && len_x >= SHORTEST {
            let (at, len) = thumb(len_x, port.width, range.0, offset.0 - min.0);
            bars.push(Self::placed(
                false,
                port,
                len_x,
                (at, len),
                range.0,
                is_thin,
            ));
        }
        bars
    }

    fn placed(
        is_vertical: bool,
        port: Rect,
        strip_len: f32,
        (at, len): (f32, f32),
        range: f32,
        is_thin: bool,
    ) -> Self {
        let thickness = (STRIP - 2.0 * MARGIN) * if is_thin { 0.5 } else { 1.0 };
        let (strip, thumb) = if is_vertical {
            let edge = port.x + port.width;
            (
                rect(edge - STRIP, port.y, STRIP, strip_len),
                rect(
                    edge - MARGIN - thickness,
                    port.y + at + MARGIN,
                    thickness,
                    len - 2.0 * MARGIN,
                ),
            )
        } else {
            let edge = port.y + port.height;
            (
                rect(port.x, edge - STRIP, strip_len, STRIP),
                rect(
                    port.x + at + MARGIN,
                    edge - MARGIN - thickness,
                    len - 2.0 * MARGIN,
                    thickness,
                ),
            )
        };
        let travel = strip_len - len;
        Self {
            is_vertical,
            strip,
            thumb,
            per_pixel: if travel > 0.0 { range / travel } else { 0.0 },
        }
    }

    /// Return the start and the end of the thumb along the bar.
    pub fn thumb_ends(&self) -> (f32, f32) {
        if self.is_vertical {
            (self.thumb.y, self.thumb.y + self.thumb.height)
        } else {
            (self.thumb.x, self.thumb.x + self.thumb.width)
        }
    }
}

const fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// Return the start and the length of a thumb in a strip of `len`.
fn thumb(len: f32, view: f32, range: f32, from: f32) -> (f32, f32) {
    let size = (len * view / (view + range)).clamp(SHORTEST, len);
    let part = (from / range).clamp(0.0, 1.0);
    ((len - size) * part, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(offset: (f32, f32), max: (f32, f32)) -> Scrolled {
        Scrolled {
            port: rect(10.0, 20.0, 200.0, 100.0),
            offset,
            min: (0.0, 0.0),
            max,
        }
    }

    #[test]
    fn a_thumb_shows_which_part_of_the_content_is_visible() {
        let bars = ScrollBar::of(area((0.0, 50.0), (0.0, 100.0)), (true, true), false);
        let [bar] = bars.as_slice() else {
            panic!("{bars:?}");
        };
        assert!(bar.is_vertical);
        assert_eq!(bar.strip, rect(198.0, 20.0, 12.0, 100.0));
        assert_eq!(bar.thumb, rect(200.0, 47.0, 8.0, 46.0));
        assert_eq!(bar.per_pixel, 2.0);
        assert_eq!(bar.thumb_ends(), (47.0, 93.0));
        // A long page keeps a thumb that the user can grab, and it reaches the end.
        let bars = ScrollBar::of(area((0.0, 9e5), (0.0, 9e5)), (true, true), false);
        assert_eq!(bars[0].thumb, rect(200.0, 98.0, 8.0, 20.0));
    }

    #[test]
    fn an_area_has_bars_only_where_the_user_scrolls_it() {
        let both = area((0.0, 0.0), (300.0, 300.0));
        let bars = ScrollBar::of(both, (true, true), true);
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].strip.height, 88.0, "the corner is free");
        assert_eq!(bars[1].thumb.height, 4.0);
        assert!(ScrollBar::of(both, (false, false), false).is_empty());
        assert!(ScrollBar::of(area((0.0, 0.0), (0.5, 0.0)), (true, true), false).is_empty());
        let small = Scrolled {
            port: rect(0.0, 0.0, 15.0, 15.0),
            ..both
        };
        assert!(ScrollBar::of(small, (true, true), false).is_empty());
    }
}
