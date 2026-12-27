//! CSS float exclusion context (`float: left | right` and `clear: left | right | both | none`).

/// Physical side to which a floated box is shifted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatSide {
    /// Float aligned to the left edge of the available line band.
    Left,
    /// Float aligned to the right edge of the available line band.
    Right,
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
    /// Map a CSS `clear` mode to a physical [`ClearSide`].
    #[must_use]
    pub const fn from_css(mode: crate::css::ClearMode) -> Self {
        match mode {
            crate::css::ClearMode::None => Self::None,
            crate::css::ClearMode::Left | crate::css::ClearMode::InlineStart => Self::Left,
            crate::css::ClearMode::Right | crate::css::ClearMode::InlineEnd => Self::Right,
            crate::css::ClearMode::Both => Self::Both,
        }
    }
}

/// Map a CSS `float` value to a physical [`FloatSide`].
#[must_use]
pub const fn float_side_from_css(float: crate::css::Float) -> Option<FloatSide> {
    match float {
        crate::css::Float::None => None,
        crate::css::Float::Left | crate::css::Float::InlineStart => Some(FloatSide::Left),
        crate::css::Float::Right | crate::css::Float::InlineEnd => Some(FloatSide::Right),
    }
}

/// Shift all layout boxes and clip rectangles in `boxes` by `(dx, dy)`.
pub(super) fn translate_boxes(boxes: &mut [super::tree::LayoutBox], dx: f32, dy: f32) {
    if dx.abs() < 1e-4 && dy.abs() < 1e-4 {
        return;
    }
    for b in boxes {
        b.bounds.x += dx;
        b.bounds.y += dy;
        if let Some(clip) = &mut b.clip_rect {
            clip.x += dx;
            clip.y += dy;
        }
    }
}

/// Return the intrinsic or pseudo-element `aspect-ratio` for an abspos box.
pub(super) fn abspos_ratio_for(
    cs: &crate::css::ComputedStyle,
    styles: &crate::css::StyleMap,
    slot: u32,
) -> Option<f32> {
    cs.aspect_ratio
        .map(|ar| ar.ratio)
        .or_else(|| {
            [styles.pseudo_before(slot), styles.pseudo_after(slot)]
                .into_iter()
                .flatten()
                .find_map(|ps| ps.aspect_ratio.map(|ar| ar.ratio))
        })
        .filter(|r| r.is_finite() && *r > 0.0)
}

/// Return the relative-positioning vertical offset of `cs`, if any.
pub(super) fn rel_offset_y(cs: &crate::css::ComputedStyle, content_h: f32) -> f32 {
    if cs.position == crate::css::Position::Relative {
        super::taffy_extract::resolve_length_px(cs.top, content_h)
            .or_else(|| super::taffy_extract::resolve_length_px(cs.bottom, content_h).map(|v| -v))
            .unwrap_or(0.0)
    } else {
        0.0
    }
}

/// Return the cumulative ancestor `position: relative` vertical offset for a descendant float
/// inside the same BFC as `stop_slot`, or `None` when an intermediate BFC contains the float.
pub(super) fn descendant_float_rel_dy(
    slice: &[super::tree::LayoutBox],
    start: &super::tree::LayoutBox,
    stop_slot: u32,
    styles: &crate::css::StyleMap,
    content_h: f32,
) -> Option<f32> {
    let mut rel_dy = 0.0_f32;
    let mut cur = start.parent_slot;
    for _ in 0..64 {
        let pid = cur?;
        if let Some(ps) = styles.get(&pid) {
            if pid == stop_slot {
                return Some(rel_dy + rel_offset_y(ps, content_h));
            }
            if establishes_bfc(ps) {
                return None;
            }
            rel_dy += rel_offset_y(ps, content_h);
        } else if pid == stop_slot {
            return Some(rel_dy);
        }
        cur = slice
            .iter()
            .find(|b| b.slot_index == pid)
            .and_then(|b| b.parent_slot);
    }
    None
}

/// Stretch an abspos box along one axis and propagate `aspect-ratio` to an unstretched auto cross axis.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_abspos_stretch(
    cs: &crate::css::ComputedStyle,
    styles: &crate::css::StyleMap,
    rec: &FloatChildRecord,
    fb: super::tree::Rect,
    is_inline_axis: bool,
    physical_vert: bool,
    imcb_start: f32,
    imcb_size: f32,
    m0: f32,
    m1: f32,
    boxes: &mut [super::tree::LayoutBox],
) {
    let stretched = (imcb_size - m0 - m1).max(0.0);
    let (dx, dy) = if physical_vert {
        (0.0, (imcb_start + m0) - fb.y)
    } else {
        ((imcb_start + m0) - fb.x, 0.0)
    };
    let other_align = if is_inline_axis {
        cs.align_self.keyword
    } else {
        cs.justify_self.keyword
    };
    let other_size = if physical_vert { cs.width } else { cs.height };
    let ratio = (other_size == crate::css::Length::Auto
        && other_align != crate::css::AlignKeyword::Stretch)
        .then(|| abspos_ratio_for(cs, styles, rec.slot_idx))
        .flatten();
    if let Some(slice) = boxes.get_mut(rec.start_idx..rec.end_idx) {
        translate_boxes(slice, dx, dy);
        if let Some(b) = slice.first_mut() {
            if physical_vert {
                b.bounds.height = stretched;
                if let Some(r) = ratio {
                    b.bounds.width = (stretched * r).max(0.0);
                }
            } else {
                b.bounds.width = stretched;
                if let Some(r) = ratio {
                    b.bounds.height = (stretched / r).max(0.0);
                }
            }
        }
    }
}

/// Return `true` when `style` establishes a new block formatting context.
pub(super) fn establishes_bfc(style: &crate::css::ComputedStyle) -> bool {
    style.clips_overflow()
        || matches!(
            style.display,
            crate::css::Display::FlowRoot
                | crate::css::Display::Flex
                | crate::css::Display::Grid
                | crate::css::Display::Table
        )
        || matches!(
            style.position,
            crate::css::Position::Absolute | crate::css::Position::Fixed
        )
        || style.float != crate::css::Float::None
}

/// Compute the adjusted border-box `(target_x, target_y, new_cursor_y, new_width)` for one
/// child inside a block formatting context tracked by `float_ctx`.
pub(super) fn place_bfc_child(
    float_ctx: &mut FloatContext,
    slot_idx: u32,
    style: &crate::css::ComputedStyle,
    child_w: f32,
    child_h: f32,
    cursor_y: f32,
) -> (f32, f32, f32, Option<f32>) {
    let ml = if style.margin.left.is_finite() {
        style.margin.left
    } else {
        0.0
    };
    let mr = if style.margin.right.is_finite() {
        style.margin.right
    } else {
        0.0
    };
    let mt = if style.margin.top.is_finite() {
        style.margin.top
    } else {
        0.0
    };
    let mb = if style.margin.bottom.is_finite() {
        style.margin.bottom
    } else {
        0.0
    };
    let clear = ClearSide::from_css(style.clear);
    if let Some(side) = float_side_from_css(style.float) {
        let placed = float_ctx.place_float(
            slot_idx,
            side,
            (child_w + ml + mr).max(0.0),
            (child_h + mt + mb).max(0.0),
            cursor_y + mt,
            clear,
        );
        return (placed.x + ml, placed.y + mt, cursor_y, None);
    }
    let cleared_y = float_ctx.clear_y(cursor_y + mt, clear);
    if establishes_bfc(style) {
        let need_w = if style.width == crate::css::Length::Auto {
            0.0
        } else {
            (child_w + ml + mr).max(0.0)
        };
        let (band_y, band) = float_ctx.find_line_band(cleared_y, need_w, child_h.max(1.0));
        let narrowed = (style.width == crate::css::Length::Auto
            && band.width + 0.01 < child_w + ml + mr)
            .then(|| (band.width - ml - mr).max(0.0));
        let used_ml = if style.width != crate::css::Length::Auto {
            let free = (band.width - child_w - ml - mr).max(0.0);
            match (style.margin_auto.left, style.margin_auto.right) {
                (true, true) => ml + free * 0.5,
                (true, false) => ml + free,
                _ => ml,
            }
        } else {
            ml
        };
        let used_h = child_h.max(0.0);
        return (band.left + used_ml, band_y, band_y + used_h + mb, narrowed);
    }
    (
        float_ctx.origin_x() + ml,
        cleared_y,
        cleared_y + child_h.max(0.0) + mb,
        None,
    )
}

/// Recorded slice and initial dimensions of one extracted child inside a float container.
pub(super) struct FloatChildRecord {
    pub(super) start_idx: usize,
    pub(super) end_idx: usize,
    pub(super) slot_idx: u32,
    pub(super) is_out_of_flow: bool,
}

/// Return `true` when any child slot carries `float != none` or `clear != none`.
pub(super) fn has_float_or_clear(
    parent_style: &crate::css::ComputedStyle,
    styles: &crate::css::StyleMap,
    child_slots: impl Iterator<Item = u32>,
) -> bool {
    if !matches!(
        parent_style.display,
        crate::css::Display::Block | crate::css::Display::FlowRoot
    ) {
        return false;
    }
    for slot in child_slots {
        if let Some(s) = styles.get(&slot)
            && (s.float != crate::css::Float::None || s.clear != crate::css::ClearMode::None)
        {
            return true;
        }
    }
    false
}

fn collapse_margins(a: f32, b: f32) -> f32 {
    if a >= 0.0 && b >= 0.0 {
        a.max(b)
    } else if a < 0.0 && b < 0.0 {
        a.min(b)
    } else {
        a + b
    }
}

fn is_self_collapsing_block(style: &crate::css::ComputedStyle, height: f32) -> bool {
    let [bt, _, bb, _] = style.border_sides.used_widths();
    height <= 0.0
        && bt <= 0.0
        && bb <= 0.0
        && style.padding.top <= 0.0
        && style.padding.bottom <= 0.0
        && !establishes_bfc(style)
}

struct MarginState {
    base_y: f32,
    pending_margin: f32,
    at_top: bool,
    can_collapse_parent_top: bool,
    parent_mt: f32,
    parent_shift_y: f32,
}

impl MarginState {
    fn effective_cursor_y(&mut self, mt: f32) -> f32 {
        if self.at_top {
            if self.can_collapse_parent_top {
                let collapsed = collapse_margins(self.parent_mt, mt);
                self.parent_shift_y = self.parent_shift_y.max(collapsed - self.parent_mt);
                self.base_y - mt
            } else {
                self.base_y
            }
        } else {
            self.base_y + collapse_margins(self.pending_margin, mt) - mt
        }
    }

    fn advance(
        &mut self,
        style: &crate::css::ComputedStyle,
        orig_h: f32,
        next_y: f32,
        mt: f32,
        mb: f32,
    ) {
        if is_self_collapsing_block(style, orig_h) {
            if !self.at_top || !self.can_collapse_parent_top {
                self.pending_margin =
                    collapse_margins(collapse_margins(self.pending_margin, mt), mb);
            }
        } else {
            self.at_top = false;
            self.base_y = next_y - mb;
            self.pending_margin = mb;
        }
    }
}

fn finite_margin(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Reflow extracted block children according to CSS 2.1 float and clear rules.
#[allow(clippy::too_many_arguments)]
pub(super) fn reflow_float_children(
    parent_style: &crate::css::ComputedStyle,
    parent_box_idx: usize,
    parent_x: f32,
    parent_y: f32,
    container_w: f32,
    styles: &crate::css::StyleMap,
    records: &[FloatChildRecord],
    boxes: &mut [super::tree::LayoutBox],
) {
    let default_style = crate::css::ComputedStyle::default();
    let [pbt, _, pbb, pbl] = parent_style.border_sides.used_widths();
    let bw = finite_margin(parent_style.border_width).max(0.0);
    let mut float_ctx =
        FloatContext::with_origin(parent_style.padding.left.max(0.0) + pbl, container_w);
    let mut ms = MarginState {
        base_y: parent_style.padding.top.max(0.0) + pbt,
        pending_margin: 0.0,
        at_top: true,
        can_collapse_parent_top: !establishes_bfc(parent_style)
            && pbt <= 0.0
            && parent_style.padding.top <= 0.0
            && matches!(
                parent_style.align_content.keyword,
                crate::css::AlignKeyword::Normal | crate::css::AlignKeyword::Auto
            ),
        parent_mt: finite_margin(parent_style.margin.top),
        parent_shift_y: 0.0,
    };

    for rec in records {
        if rec.is_out_of_flow || rec.start_idx >= rec.end_idx {
            continue;
        }
        let Some(first) = boxes.get(rec.start_idx) else {
            continue;
        };
        let (orig_x, orig_y, orig_w, orig_h) = (
            first.bounds.x,
            first.bounds.y,
            first.bounds.width,
            first.bounds.height,
        );
        let style = styles.get(&rec.slot_idx).unwrap_or(&default_style);
        let (tx, ty, new_w) = if float_side_from_css(style.float).is_some() {
            let (tx, ty, _, nw) = place_bfc_child(
                &mut float_ctx,
                rec.slot_idx,
                style,
                orig_w,
                orig_h,
                ms.base_y,
            );
            (tx, ty, nw)
        } else {
            let (mt, mb) = (
                finite_margin(style.margin.top),
                finite_margin(style.margin.bottom),
            );
            let cursor_y = ms.effective_cursor_y(mt);
            let (tx, ty, next_y, nw) = place_bfc_child(
                &mut float_ctx,
                rec.slot_idx,
                style,
                orig_w,
                orig_h,
                cursor_y,
            );
            ms.advance(style, orig_h, next_y, mt, mb);
            (tx, ty, nw)
        };
        if let Some(slice) = boxes.get_mut(rec.start_idx..rec.end_idx) {
            translate_boxes(slice, (parent_x + tx) - orig_x, (parent_y + ty) - orig_y);
            if let (Some(w), Some(b)) = (new_w, slice.first_mut()) {
                b.bounds.width = w;
            }
        }
    }

    if ms.parent_shift_y.abs() > 1e-4 {
        if let Some(pbox) = boxes.get_mut(parent_box_idx) {
            pbox.bounds.y += ms.parent_shift_y;
        }
        for rec in records {
            if let Some(slice) = boxes.get_mut(rec.start_idx..rec.end_idx) {
                translate_boxes(slice, 0.0, ms.parent_shift_y);
            }
        }
    }

    if parent_style.height == crate::css::Length::Auto {
        let pad_b = parent_style.padding.bottom.max(0.0);
        if establishes_bfc(parent_style) {
            let total_h =
                (ms.base_y.max(float_ctx.lowest_float_bottom(None)) + pad_b + pbb.max(bw)).max(0.0);
            if let Some(pbox) = boxes.get_mut(parent_box_idx) {
                pbox.bounds.height = pbox.bounds.height.max(total_h);
            }
        } else if let Some(pbox) = boxes.get_mut(parent_box_idx) {
            pbox.bounds.height = (ms.base_y + pad_b + pbb.max(bw)).max(0.0);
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
    #[cfg(test)]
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

    #[test]
    fn bfc_auto_margins_resolve_within_float_band() {
        let mut ctx = FloatContext::new(90.0);
        let _ = ctx.place_float(1, FloatSide::Right, 20.0, 40.0, 0.0, ClearSide::None);
        let make_style = |left_auto: bool, right_auto: bool| {
            let mut s = crate::css::ComputedStyle {
                display: crate::css::Display::FlowRoot,
                width: crate::css::Length::Px(40.0),
                ..Default::default()
            };
            s.margin_auto.left = left_auto;
            s.margin_auto.right = right_auto;
            s
        };
        let (x_both, _, _, _) =
            place_bfc_child(&mut ctx, 2, &make_style(true, true), 40.0, 10.0, 0.0);
        let (x_left, _, _, _) =
            place_bfc_child(&mut ctx, 3, &make_style(true, false), 40.0, 10.0, 10.0);
        let (x_right, _, _, _) =
            place_bfc_child(&mut ctx, 4, &make_style(false, true), 40.0, 10.0, 20.0);
        assert!((x_both - 15.0).abs() < 0.01, "x_both={x_both}");
        assert!((x_left - 30.0).abs() < 0.01, "x_left={x_left}");
        assert!((x_right - 0.0).abs() < 0.01, "x_right={x_right}");
    }
}
