//! Shared geometry, caret placement, selection rectangles, and hit-testing for `<input>` / `<textarea>`.

use std::ops::Range;

use skrifa::FontRef;
use vello_cpu::kurbo::Rect as KRect;

use crate::css::{ComputedStyle, TextAlign, WhiteSpace};
use crate::dom::{NodeSlot, SlabDom, TextSelection};
use crate::layout::{FieldFont, LayoutBox};
use crate::text_shaping::TextDirection;

/// Width of the rendered text caret in CSS pixels (scaled by device scale).
pub(super) const CARET_WIDTH_PX: f64 = 1.5;

/// Part of the field that a page key moves the caret by.
const PAGE_PART: f64 = 0.875;

/// Single laid-out line inside a text `<input>` or `<textarea>`.
#[derive(Debug, Clone)]
pub(super) struct FieldLine {
    /// Text of the line as the user edits it.
    text: String,
    /// Start offset in UTF-16 code units of the underlying control value.
    utf16_start: usize,
    /// End offset in UTF-16 code units of the underlying control value.
    utf16_end: usize,
    /// Top coordinate of this line relative to the screen before scroll.
    y: f64,
    /// Horizontal starting coordinate of the line text.
    x: f64,
    /// Measured width of this line in scaled pixels.
    width: f64,
}

/// Complete layout geometry for a text `<input>` or `<textarea>` shared by painting and hit testing.
pub(super) struct FieldGeometry<'a, 'f> {
    pub(super) text_rect: KRect,
    /// What shows the text. A `<textarea>` scrolls its padding too.
    pub(super) clip_rect: KRect,
    pub(super) caret_rect: KRect,
    pub(super) selection_rects: Vec<KRect>,
    pub(super) scroll_x: f64,
    pub(super) scroll_y: f64,
    pub(super) is_placeholder: bool,
    lines: Vec<FieldLine>,
    is_rtl: bool,
    font: FieldFont<'a, 'f>,
}

/// Field with its box and its style.
#[derive(Clone, Copy)]
pub(crate) struct FieldBox<'a> {
    pub(crate) dom: &'a SlabDom,
    pub(crate) slot: &'a NodeSlot,
    pub(crate) layout: &'a LayoutBox,
    pub(crate) style: Option<&'a ComputedStyle>,
    /// Border box in the coordinates of the result.
    pub(crate) rect: KRect,
    pub(crate) scale: f32,
}

/// Move of the caret along the lines that the user sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineMove {
    /// To the line above.
    Up,
    /// To the line below.
    Down,
    /// To the start of the line.
    Start,
    /// To the end of the line.
    End,
    /// Up by what the field shows.
    PageUp,
    /// Down by what the field shows.
    PageDown,
}

/// Return `true` when `slot` is a text-editable `<input>` or `<textarea>` that supports caret/selection.
#[must_use]
pub(crate) fn is_text_field_slot(slot: &NodeSlot) -> bool {
    let Some(tag) = slot.tag() else {
        return false;
    };
    if tag.eq_ignore_ascii_case("textarea") {
        return true;
    }
    if !tag.eq_ignore_ascii_case("input") {
        return false;
    }
    !slot.attr("type").is_some_and(|ty| {
        ty.eq_ignore_ascii_case("hidden")
            || ty.eq_ignore_ascii_case("checkbox")
            || ty.eq_ignore_ascii_case("radio")
            || ty.eq_ignore_ascii_case("range")
            || ty.eq_ignore_ascii_case("color")
            || ty.eq_ignore_ascii_case("image")
            || ty.eq_ignore_ascii_case("button")
            || ty.eq_ignore_ascii_case("submit")
            || ty.eq_ignore_ascii_case("reset")
            || ty.eq_ignore_ascii_case("file")
    })
}

/// Return `true` when `slot` should mask characters with `'•'` dots.
#[must_use]
pub(super) fn is_masked_field(slot: &NodeSlot, style: Option<&ComputedStyle>) -> bool {
    let is_password = slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("input"))
        && slot
            .attr("type")
            .is_some_and(|ty| ty.eq_ignore_ascii_case("password"));
    is_password || style.is_some_and(|s| s.webkit_text_security)
}

/// Return the text of the field, or its placeholder when it has none.
fn value_or_placeholder(field: FieldBox<'_>) -> (String, bool) {
    let slot = field.slot;
    if let Some(label) = crate::engine::input_button_label(slot) {
        return (label.to_owned(), false);
    }
    let value = slot
        .value
        .clone()
        .unwrap_or_else(|| crate::engine::initial_field_value(field.dom, slot.slot_index));
    if !value.is_empty() {
        return (value.replace("\r\n", "\n"), false);
    }
    match slot.attr("placeholder") {
        Some(placeholder) if !placeholder.is_empty() => (placeholder.to_owned(), true),
        _ => (value, false),
    }
}

/// Return UTF-16 length of `s`.
fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Resolve the inner text rect of a form control box from computed border and padding.
pub(super) fn field_text_rect(
    b: &LayoutBox,
    style: Option<&ComputedStyle>,
    rect: KRect,
    scale_min: f32,
) -> KRect {
    let (top, right, bottom, left) = if let Some(st) = style {
        let [bt, br, bb, bl] = st.border_sides.used_widths();
        (
            f64::from((bt.max(0.0) + st.padding.top.max(0.0)) * scale_min),
            f64::from((br.max(0.0) + st.padding.right.max(0.0)) * scale_min),
            f64::from((bb.max(0.0) + st.padding.bottom.max(0.0)) * scale_min),
            f64::from((bl.max(0.0) + st.padding.left.max(0.0)) * scale_min),
        )
    } else {
        let bw = if b.border_width.is_finite() {
            b.border_width.max(0.0)
        } else {
            0.0
        };
        let px = f64::from((bw + 4.0) * scale_min).min(rect.width() * 0.25);
        let py = f64::from((bw + 2.0) * scale_min).min(rect.height() * 0.25);
        (py, px, py, px)
    };
    KRect::new(
        rect.x0 + left,
        rect.y0 + top,
        (rect.x1 - right).max(rect.x0 + left),
        (rect.y1 - bottom).max(rect.y0 + top),
    )
}

/// Return whether long lines of a `<textarea>` continue on the next line.
fn wraps_lines(field: FieldBox<'_>) -> bool {
    !crate::layout::has_wrap_off(field.slot)
        && !field
            .style
            .is_some_and(|st| matches!(st.white_space, WhiteSpace::Pre | WhiteSpace::NoWrap))
}

/// Compute shared geometry for a text `<input>` or `<textarea>`.
pub(super) fn compute_field_geometry<'a, 'f>(
    field: FieldBox<'_>,
    font: Option<&'a FontRef<'f>>,
) -> FieldGeometry<'a, 'f> {
    let FieldBox {
        slot, style, scale, ..
    } = field;
    let text_rect = field_text_rect(field.layout, style, field.rect, scale);
    let is_multiline = slot
        .tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("textarea"));
    let is_rtl = style.and_then(|s| s.direction) == Some(TextDirection::Rtl)
        || slot
            .attr("dir")
            .is_some_and(|d| d.eq_ignore_ascii_case("rtl"));
    let (text, is_placeholder) = value_or_placeholder(field);
    let is_masked = !is_placeholder && is_masked_field(slot, style);
    let font = FieldFont::new(font, style, field.layout.font_size, scale, is_masked);
    let top = if is_multiline {
        text_rect.y0
    } else {
        text_rect.y0 + 0.5 * (text_rect.height() - font.line_height)
    };
    let align = style.map_or(TextAlign::Start, |st| st.text_align);
    let line_x = |width: f64| {
        if is_rtl && width > text_rect.width() {
            return text_rect.x1 - width;
        }
        text_rect.x0 + align.resolve_offset_x(text_rect.width(), width, is_rtl)
    };
    let is_wrapped = is_multiline && wraps_lines(field);
    let max_width = is_wrapped.then(|| text_rect.width().max(1.0));
    let ranges = if is_multiline {
        font.lines(&text, max_width)
    } else {
        std::iter::once(0..text.len()).collect()
    };
    let mut lines = place_lines(&font, &text, ranges, top);
    for line in &mut lines {
        // Spaces at the end of a wrapped line do not move aligned text.
        let kept = if is_wrapped {
            line.text.trim_end_matches(' ')
        } else {
            &line.text
        };
        let width = if kept.len() == line.text.len() {
            line.width
        } else {
            font.width(kept)
        };
        let hanging = if is_rtl { line.width - width } else { 0.0 };
        line.x = line_x(width) - hanging;
    }

    let mut geometry = FieldGeometry {
        text_rect,
        clip_rect: if is_multiline {
            padding_box(field, text_rect)
        } else {
            text_rect
        },
        caret_rect: KRect::ZERO,
        selection_rects: Vec::new(),
        scroll_x: 0.0,
        scroll_y: 0.0,
        is_placeholder,
        lines,
        is_rtl,
        font,
    };
    let total = if is_placeholder { 0 } else { utf16_len(&text) };
    let (start, end, caret) = resolve_selection(slot.selection, total);
    let caret_width = CARET_WIDTH_PX * f64::from(scale);
    let (mut caret_x, line_y) = if is_placeholder {
        (line_x(0.0), top)
    } else {
        geometry.point_at(caret)
    };
    if is_wrapped {
        // Spaces hang over the edge, and the caret stays visible.
        let last = (text_rect.x1 - caret_width).max(text_rect.x0);
        caret_x = caret_x.clamp(text_rect.x0, last);
    }
    let line_height = geometry.font.line_height;
    let caret_y = line_y + 0.5 * (line_height - geometry.font.glyph_height);
    geometry.caret_rect = KRect::new(
        caret_x,
        caret_y,
        caret_x + caret_width,
        caret_y + geometry.font.glyph_height,
    );
    if !is_placeholder && start < end {
        geometry.selection_rects = geometry.rects_between(start, end);
    }
    if is_multiline {
        let (left, down) = field.dom.element_scroll(slot.slot_index);
        let at = (
            f64::from(left) * f64::from(scale),
            f64::from(down) * f64::from(scale),
        );
        (geometry.scroll_x, geometry.scroll_y) = geometry.clamp_scroll(at, is_wrapped);
    } else if slot.selection.is_some() {
        // A field that nobody touched shows the start of its text.
        let caret = geometry.caret_rect;
        geometry.scroll_x = compute_axis_scroll(caret.x0, caret.x1, text_rect.x0, text_rect.x1);
    }
    geometry
}

/// Return the part of the field inside its borders.
fn padding_box(field: FieldBox<'_>, text_rect: KRect) -> KRect {
    let Some(style) = field.style else {
        return text_rect;
    };
    let [top, right, bottom, left] = style
        .border_sides
        .used_widths()
        .map(|width| f64::from(width.max(0.0) * field.scale));
    let rect = field.rect;
    KRect::new(
        rect.x0 + left,
        rect.y0 + top,
        (rect.x1 - right).max(rect.x0 + left),
        (rect.y1 - bottom).max(rect.y0 + top),
    )
}

/// Put each of `ranges` of `text` on its own line below `top`.
fn place_lines(
    font: &FieldFont<'_, '_>,
    text: &str,
    ranges: Vec<Range<usize>>,
    top: f64,
) -> Vec<FieldLine> {
    let (mut y, mut byte, mut units) = (top, 0, 0);
    let mut lines = Vec::with_capacity(ranges.len());
    for range in ranges {
        units += utf16_len(&text[byte..range.start]);
        byte = range.end;
        let line = &text[range];
        let end = units + utf16_len(line);
        lines.push(FieldLine {
            text: line.to_owned(),
            utf16_start: units,
            utf16_end: end,
            y,
            x: 0.0,
            width: font.width(line),
        });
        units = end;
        y += font.line_height;
    }
    lines
}

impl FieldGeometry<'_, '_> {
    /// Keep the scroll offset `at` of a `<textarea>` within its text.
    fn clamp_scroll(&self, at: (f64, f64), is_wrapped: bool) -> (f64, f64) {
        let height = self.font.line_height * self.lines.len() as f64;
        let down = (height - self.text_rect.height()).max(0.0);
        let widest = self.lines.iter().map(|line| line.width).fold(0.0, f64::max);
        let aside = if is_wrapped {
            0.0
        } else {
            (widest - self.text_rect.width()).max(0.0)
        };
        let x = if self.is_rtl {
            at.0.clamp(-aside, 0.0)
        } else {
            at.0.clamp(0.0, aside)
        };
        (x, at.1.clamp(0.0, down))
    }

    /// Return each line with text as the field shows it, and where its glyphs stand.
    pub(super) fn shown_lines(&self) -> impl Iterator<Item = (String, KRect)> + '_ {
        let above = 0.5 * (self.font.line_height - self.font.glyph_height);
        self.lines
            .iter()
            .filter(|line| !line.text.is_empty())
            .map(move |line| {
                let (x, y) = (line.x - self.scroll_x, line.y + above - self.scroll_y);
                let rect = KRect::new(x, y, x + line.width, y + self.font.glyph_height);
                (self.font.shown(&line.text), rect)
            })
            .filter(move |(_, rect)| {
                rect.y1 + above >= self.clip_rect.y0 && rect.y0 - above <= self.clip_rect.y1
            })
    }

    /// Return the index of the line that shows a caret at `offset`.
    fn line_at(&self, offset: usize) -> usize {
        self.lines
            .iter()
            .rposition(|line| line.utf16_start <= offset)
            .unwrap_or(0)
    }

    /// Return the horizontal place of `offset`, and the top of its line.
    fn point_at(&self, offset: usize) -> (f64, f64) {
        self.lines
            .get(self.line_at(offset))
            .map_or((self.text_rect.x0, self.text_rect.y0), |line| {
                (self.x_in_line(line, offset), line.y)
            })
    }

    fn x_in_line(&self, line: &FieldLine, offset: usize) -> f64 {
        let wanted = offset.saturating_sub(line.utf16_start);
        let mut units = 0;
        let mut end = 0;
        for (index, ch) in line.text.char_indices() {
            if units >= wanted {
                break;
            }
            units += ch.len_utf16();
            end = index + ch.len_utf8();
        }
        let before = self.font.width(&line.text[..end]);
        if self.is_rtl {
            line.x + line.width - before
        } else {
            line.x + before
        }
    }

    /// Return the offset in `line` next to the horizontal place `x`.
    fn offset_in_line(&self, line: &FieldLine, x: f64) -> usize {
        let distance = if self.is_rtl {
            line.x + line.width - x
        } else {
            x - line.x
        };
        let mut before = 0.0;
        let mut offset = line.utf16_start;
        for (index, ch) in line.text.char_indices() {
            let after = self.font.width(&line.text[..index + ch.len_utf8()]);
            if distance < 0.5 * (before + after) {
                return offset;
            }
            before = after;
            offset += ch.len_utf16();
        }
        self.last_offset(line)
    }

    /// Return the last offset whose caret stands in `line`. The end of a soft-wrapped line is
    /// the start of the next one.
    fn last_offset(&self, line: &FieldLine) -> usize {
        let is_soft = self
            .lines
            .iter()
            .any(|next| next.utf16_start == line.utf16_end && next.y > line.y);
        let last = line.text.chars().next_back().map_or(0, char::len_utf16);
        if is_soft {
            line.utf16_end - last
        } else {
            line.utf16_end
        }
    }

    fn rects_between(&self, start: usize, end: usize) -> Vec<KRect> {
        self.lines
            .iter()
            .filter_map(|line| {
                let (from, to) = (start.max(line.utf16_start), end.min(line.utf16_end));
                (from < to).then(|| {
                    let (a, b) = (self.x_in_line(line, from), self.x_in_line(line, to));
                    KRect::new(a.min(b), line.y, a.max(b), line.y + self.font.line_height)
                })
            })
            .collect()
    }
}

/// Map a point `(px, py)` (in the same coordinate space as `field.rect`) to a UTF-16 offset.
#[must_use]
pub(crate) fn field_offset_from_point(
    field: FieldBox<'_>,
    font: Option<&FontRef<'_>>,
    (px, py): (f64, f64),
) -> usize {
    let geometry = compute_field_geometry(field, font);
    if geometry.is_placeholder {
        return 0;
    }
    let y = py + geometry.scroll_y;
    let line = geometry
        .lines
        .iter()
        .rfind(|line| line.y <= y)
        .or_else(|| geometry.lines.first());
    line.map_or(0, |line| {
        geometry.offset_in_line(line, px + geometry.scroll_x)
    })
}

/// Return the scroll offset at which the `<textarea>` `field` shows its caret, and the place of
/// the caret at this offset. A field with one line scrolls by itself.
#[must_use]
pub(crate) fn field_caret_view(
    field: FieldBox<'_>,
    font: Option<&FontRef<'_>>,
) -> ((f64, f64), KRect) {
    let geometry = compute_field_geometry(field, font);
    let (caret, view) = (geometry.caret_rect, geometry.text_rect);
    let from = (geometry.scroll_x, geometry.scroll_y);
    let is_multiline = field
        .slot
        .tag()
        .is_some_and(|tag| tag.eq_ignore_ascii_case("textarea"));
    let to = if is_multiline {
        let above = 0.5 * (geometry.font.line_height - geometry.font.glyph_height);
        let (top, bottom) = if geometry.font.line_height <= view.height() {
            (caret.y0 - above, caret.y1 + above)
        } else {
            (caret.y0, caret.y1)
        };
        let by = (
            compute_axis_scroll(caret.x0 - from.0, caret.x1 - from.0, view.x0, view.x1),
            compute_axis_scroll(top - from.1, bottom - from.1, view.y0, view.y1),
        );
        geometry.clamp_scroll((from.0 + by.0, from.1 + by.1), wraps_lines(field))
    } else {
        from
    };
    (to, caret - vello_cpu::kurbo::Vec2::new(to.0, to.1))
}

/// Return where `step` moves a caret from the UTF-16 offset `from`, and its horizontal place.
///
/// `goal_x` is the place that the step before returned.
#[must_use]
pub(crate) fn field_offset_by_line(
    field: FieldBox<'_>,
    font: Option<&FontRef<'_>>,
    from: usize,
    step: LineMove,
    goal_x: Option<f64>,
) -> (usize, f64) {
    let geometry = compute_field_geometry(field, font);
    if geometry.is_placeholder {
        return (0, 0.0);
    }
    let index = geometry.line_at(from);
    let x = goal_x.unwrap_or_else(|| geometry.point_at(from).0);
    let lines = &geometry.lines;
    let to_line = |line: Option<&FieldLine>, edge: usize| {
        line.map_or(edge, |line| geometry.offset_in_line(line, x))
    };
    let last = lines.last().map_or(0, |line| line.utf16_end);
    let page = PAGE_PART * geometry.text_rect.height() / geometry.font.line_height;
    let page = (page as usize).max(1);
    let line = lines.get(index);
    let offset = match step {
        LineMove::Up => to_line(index.checked_sub(1).and_then(|above| lines.get(above)), 0),
        LineMove::Down => to_line(lines.get(index + 1), last),
        LineMove::PageUp => to_line(
            index.checked_sub(page).and_then(|above| lines.get(above)),
            0,
        ),
        LineMove::PageDown => to_line(lines.get(index + page), last),
        LineMove::Start => line.map_or(0, |line| line.utf16_start),
        LineMove::End => line.map_or(0, |line| geometry.last_offset(line)),
    };
    (offset, x)
}

fn resolve_selection(sel: Option<TextSelection>, total_u16: usize) -> (usize, usize, usize) {
    let Some(s) = sel else {
        return (total_u16, total_u16, total_u16);
    };
    let start = s.start.min(total_u16);
    let end = s.end.clamp(start, total_u16);
    let caret = if s.backward { start } else { end };
    (start, end, caret)
}

fn compute_axis_scroll(caret_min: f64, caret_max: f64, view_min: f64, view_max: f64) -> f64 {
    if caret_max > view_max {
        caret_max - view_max
    } else if caret_min < view_min {
        caret_min - view_min
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::StyleMap;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::fonts::resolve_bundled_orlo_font;
    use crate::layout::{LayoutTree, Viewport, compute_layout};
    use crate::raster::{PaintContext, render_rgba_with_resources};

    fn slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
            .unwrap_or_else(|| panic!("missing #{id}"))
    }

    fn field_at<'a>(
        dom: &'a SlabDom,
        layout: &'a LayoutTree,
        styles: &'a StyleMap,
        slot: u32,
    ) -> FieldBox<'a> {
        let layout_box = layout.get(slot).expect("box");
        FieldBox {
            dom,
            slot: dom.get(slot).expect("slot"),
            layout: layout_box,
            style: styles.get(&slot),
            rect: box_rect(layout_box),
            scale: 1.0,
        }
    }

    fn box_rect(b: &LayoutBox) -> KRect {
        KRect::new(
            f64::from(b.bounds.x),
            f64::from(b.bounds.y),
            f64::from(b.bounds.x + b.bounds.width),
            f64::from(b.bounds.y + b.bounds.height),
        )
    }

    #[test]
    fn ltr_rtl_empty_placeholder_wrapped_and_scrolled_field_geometry() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <input id="ltr" value="hello world" style="width:160px;height:30px;font-size:14px">
            <input id="rtl" dir="rtl" value="hello" style="width:160px;height:30px;font-size:14px">
            <input id="empty" value="" style="width:160px;height:30px;font-size:14px">
            <input id="ph" placeholder="Search..." style="width:160px;height:30px;font-size:14px">
            <textarea id="ta" style="width:80px;height:36px;font-size:14px">abcdefghijklmno</textarea>
            <input id="scr" value="0123456789abcdefghijklmnopqrstuvwxyz" style="width:80px;height:30px;font-size:14px">
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let ta_s = slot_by_id(&dom, "ta");
        if let Some(slot) = dom.get_mut(ta_s) {
            slot.value = Some("abcdefghijklmno\npqrstuvwxyz0123456789\nlastline".to_owned());
        }
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 300.0,
            height: 300.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();

        // LTR: click near start vs end.
        let ltr_s = slot_by_id(&dom, "ltr");
        let ltr_b = layout.get(ltr_s).expect("ltr");
        let off_start = field_offset_from_point(
            field_at(&dom, &layout, &styles, ltr_s),
            font.as_ref(),
            (
                f64::from(ltr_b.bounds.x + 2.0),
                f64::from(ltr_b.bounds.y + 15.0),
            ),
        );
        let off_end = field_offset_from_point(
            field_at(&dom, &layout, &styles, ltr_s),
            font.as_ref(),
            (
                f64::from(ltr_b.bounds.x + 150.0),
                f64::from(ltr_b.bounds.y + 15.0),
            ),
        );
        assert_eq!(off_start, 0);
        assert_eq!(off_end, 11);

        let rtl_s = slot_by_id(&dom, "rtl");
        let rtl_b = layout.get(rtl_s).expect("rtl");
        let rtl_off = field_offset_from_point(
            field_at(&dom, &layout, &styles, rtl_s),
            font.as_ref(),
            (
                f64::from(rtl_b.bounds.x + rtl_b.bounds.width - 2.0),
                f64::from(rtl_b.bounds.y + 15.0),
            ),
        );
        assert_eq!(rtl_off, 0);

        for id in ["empty", "ph"] {
            let s = slot_by_id(&dom, id);
            let b = layout.get(s).expect(id);
            let off = field_offset_from_point(
                field_at(&dom, &layout, &styles, s),
                font.as_ref(),
                (f64::from(b.bounds.x + 60.0), f64::from(b.bounds.y + 15.0)),
            );
            assert_eq!(off, 0);
        }
    }

    #[test]
    fn wrapped_textarea_and_scrolled_input_keep_caret_visible() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <textarea id="ta" style="width:80px;height:36px;font-size:14px"></textarea>
            <input id="scr" value="0123456789abcdefghijklmnopqrstuvwxyz" style="width:80px;height:30px;font-size:14px">
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let ta_s = slot_by_id(&dom, "ta");
        if let Some(slot) = dom.get_mut(ta_s) {
            slot.value = Some("abcdefghijklmno\npqrstuvwxyz0123456789\nlastline".to_owned());
        }
        let scr_s = slot_by_id(&dom, "scr");
        for (slot, end) in [(ta_s, 45), (scr_s, 36)] {
            dom.get_mut(slot).expect("field").selection = Some(TextSelection {
                start: end,
                end,
                backward: false,
            });
        }
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 300.0,
            height: 300.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();

        let ta_geom = compute_field_geometry(field_at(&dom, &layout, &styles, ta_s), font.as_ref());
        assert!(ta_geom.lines.len() >= 2, "textarea must wrap long text");
        assert_eq!(ta_geom.scroll_y, 0.0);
        let field = field_at(&dom, &layout, &styles, ta_s);
        let (to, caret) = field_caret_view(field, font.as_ref());
        assert!(to.1 > 0.0, "tall textarea must scroll caret into view");
        assert!(caret.y1 <= ta_geom.text_rect.y1 + 0.01, "{caret:?}");

        let scr_geom =
            compute_field_geometry(field_at(&dom, &layout, &styles, scr_s), font.as_ref());
        assert!(
            scr_geom.scroll_x > 0.0,
            "long input must scroll caret into view"
        );
    }

    /// Lay out `html` and run `check` with the field `f`.
    fn with_field(
        html: &str,
        selection: Option<usize>,
        check: impl Fn(FieldBox<'_>, &FontRef<'_>),
    ) {
        let mut dom = parse_html_chunked(html);
        let slot = slot_by_id(&dom, "f");
        dom.get_mut(slot).expect("field").selection = selection.map(|at| TextSelection {
            start: at,
            end: at,
            backward: false,
        });
        let styles = compute_styles(&dom);
        let view = Viewport {
            width: 400.0,
            height: 300.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, view);
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).expect("font");
        check(field_at(&dom, &layout, &styles, slot), &font);
    }

    #[test]
    fn a_tall_line_fits_its_field_and_the_glyphs_stand_in_the_middle() {
        let html = "<input id=f value=large style='font-size:18px;line-height:40px'>";
        with_field(html, Some(5), |field, font| {
            let geometry = compute_field_geometry(field, Some(font));
            assert!((geometry.text_rect.height() - 40.0).abs() < 0.5);
            let middle = geometry.text_rect.center().y;
            let (_, glyphs) = geometry.shown_lines().next().expect("line");
            assert!((glyphs.center().y - middle).abs() < 0.5);
            assert!((geometry.caret_rect.center().y - middle).abs() < 0.5);
            assert!(geometry.caret_rect.height() < 30.0);
        });
    }

    #[test]
    fn caret_and_clicks_follow_centered_text_and_letter_spacing() {
        let html = "<input id=f value=8888 \
            style='width:300px;font-size:20px;text-align:center;letter-spacing:10px'>";
        with_field(html, Some(2), |field, font| {
            let geometry = compute_field_geometry(field, Some(font));
            let (_, text) = geometry.shown_lines().next().expect("line");
            let middle = geometry.text_rect.center().x;
            assert!((text.center().x - middle).abs() < 0.5);
            assert!((geometry.caret_rect.x0 - middle).abs() < 1.0);
            let at = (geometry.caret_rect.x0 + 1.0, geometry.text_rect.center().y);
            assert_eq!(field_offset_from_point(field, Some(font), at), 2);
        });
        // The caret stands in the middle of an empty field, also over a placeholder.
        let html = "<input id=f placeholder=Code style='width:300px;text-align:center'>";
        with_field(html, None, |field, font| {
            let geometry = compute_field_geometry(field, Some(font));
            assert!(geometry.is_placeholder);
            assert!((geometry.caret_rect.x0 - geometry.text_rect.center().x).abs() < 0.5);
        });
    }

    #[test]
    fn the_first_text_of_a_textarea_wraps_and_shows_its_start() {
        let html = "<textarea id=f style='width:120px;height:40px;font-size:16px'>\
            one two three four five six seven eight nine ten</textarea>";
        with_field(html, None, |field, font| {
            let geometry = compute_field_geometry(field, Some(font));
            assert!(geometry.lines.len() > 2);
            assert!(
                geometry
                    .lines
                    .iter()
                    .rev()
                    .skip(1)
                    .all(|line| line.text.ends_with(' '))
            );
            assert_eq!(geometry.scroll_y, 0.0);
        });
        let html =
            "<textarea id=f wrap=off style='width:120px'>one two three four five six</textarea>";
        with_field(html, None, |field, font| {
            assert_eq!(compute_field_geometry(field, Some(font)).lines.len(), 1);
        });
    }

    #[test]
    fn arrow_keys_follow_wrapped_lines() {
        let html = "<textarea id=f style='width:120px;height:90px;font-size:16px'>\
            one two three four five six seven eight nine ten</textarea>";
        with_field(html, None, |field, font| {
            let geometry = compute_field_geometry(field, Some(font));
            let line = |index: usize| {
                let line = &geometry.lines[index];
                (line.utf16_start, line.utf16_end)
            };
            let go = |from, step| field_offset_by_line(field, Some(font), from, step, None).0;
            assert_eq!(go(0, LineMove::Down), line(1).0);
            assert_eq!(go(line(1).0, LineMove::Up), 0);
            assert_eq!(go(line(1).0 + 2, LineMove::Start), line(1).0);
            // The end is before the space, because the place after it is on the next line.
            assert_eq!(go(line(1).0, LineMove::End), line(1).1 - 1);
            assert_eq!(go(0, LineMove::Up), 0);
            assert_eq!(go(48, LineMove::Down), 48);

            let (offset, goal) = field_offset_by_line(field, Some(font), 5, LineMove::Down, None);
            let (back, _) =
                field_offset_by_line(field, Some(font), offset, LineMove::Up, Some(goal));
            assert_eq!(back, 5);
        });
    }

    #[test]
    fn field_text_rect_uses_computed_padding_and_border() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <input id="inp" value="Email" style="width:200px;height:56px;padding:13px 15px;border:2px solid #000;box-sizing:border-box">
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 300.0,
            height: 100.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let s = slot_by_id(&dom, "inp");
        let b = layout.get(s).expect("inp");
        let tr = field_text_rect(b, styles.get(&s), box_rect(b), 1.0);
        assert!(
            (tr.x0 - (f64::from(b.bounds.x) + 17.0)).abs() <= 0.5,
            "expected left inset 2+15=17px, got {}",
            tr.x0 - f64::from(b.bounds.x)
        );
        assert!(
            (tr.y0 - (f64::from(b.bounds.y) + 15.0)).abs() <= 0.5,
            "expected top inset 2+13=15px, got {}",
            tr.y0 - f64::from(b.bounds.y)
        );
    }

    #[test]
    fn focused_field_paints_caret_selection_and_agent_capture_redacts_password() {
        let html = r#"<!doctype html><html><body style="margin:0;background:#fff">
            <input id="txt" value="hello" style="position:absolute;left:10px;top:10px;width:120px;height:30px;background:#fff;color:#000;caret-color:#ff0000;font-size:16px">
            <input id="pw" type="password" value="secret" style="position:absolute;left:10px;top:50px;width:120px;height:30px;background:#fff;color:#000;font-size:16px">
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let txt_s = slot_by_id(&dom, "txt");
        let pw_s = slot_by_id(&dom, "pw");
        if let Some(slot) = dom.get_mut(txt_s) {
            slot.selection = Some(TextSelection {
                start: 1,
                end: 3,
                backward: true,
            });
        }
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 160.0,
            height: 100.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let font_bytes = resolve_bundled_orlo_font(None, 400, false);
        let ctx = PaintContext {
            font_bytes: Some(font_bytes),
            focused_slot: Some(txt_s),
            selection_bg: Some(crate::css::Color {
                r: 0,
                g: 255,
                b: 0,
                a: 255,
            }),
            ..PaintContext::default()
        };
        // Paint the field. Return the picture, and whether it has a caret and a selection.
        let paint = |dom: &crate::dom::SlabDom| {
            let frame = render_rgba_with_resources(dom, &layout, &styles, &ctx, 160, 100)
                .expect("render focused input");
            let field = (12..38u32).flat_map(|y| (12..120u32).map(move |x| (x, y)));
            let (mut has_caret, mut has_sel) = (false, false);
            for (x, y) in field {
                let idx = ((y * frame.width + x) * 4) as usize;
                let (r, g, b) = (frame.rgba[idx], frame.rgba[idx + 1], frame.rgba[idx + 2]);
                has_caret |= r > 200 && g < 50 && b < 50;
                has_sel |= g > 200 && r < 50 && b < 50;
            }
            (frame, has_caret, has_sel)
        };
        let (frame, has_caret, has_sel) = paint(&dom);
        assert!(has_sel, "focused field must paint ::selection background");
        assert!(!has_caret, "selected text has no caret");
        if let Some(slot) = dom.get_mut(txt_s) {
            slot.selection = Some(TextSelection {
                start: 3,
                end: 3,
                backward: false,
            });
        }
        let (_, has_caret, has_sel) = paint(&dom);
        assert!(has_caret, "focused field must paint red caret-color caret");
        assert!(!has_sel, "a caret selects nothing");

        // Agent capture (redact_sensitive = true) must still cover password field with opaque #181818.
        let pw_idx = ((65 * frame.width + 40) * 4) as usize;
        assert_eq!(
            [
                frame.rgba[pw_idx],
                frame.rgba[pw_idx + 1],
                frame.rgba[pw_idx + 2],
                frame.rgba[pw_idx + 3],
            ],
            [0x18, 0x18, 0x18, 0xFF],
            "agent capture must cover password field with redaction color"
        );
        let _ = pw_s;
    }
}
