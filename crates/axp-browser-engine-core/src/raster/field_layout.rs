//! Shared geometry, caret placement, selection rectangles, and hit-testing for `<input>` / `<textarea>`.

use skrifa::FontRef;
use vello_cpu::kurbo::Rect as KRect;

use crate::css::ComputedStyle;
use crate::dom::{NodeSlot, TextSelection};
use crate::layout::{LayoutBox, line_height_px, measure_line_width_with_props};
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::TextDirection;

/// Width of the rendered text caret in CSS pixels (scaled by device scale).
pub(super) const CARET_WIDTH_PX: f64 = 1.5;

/// Single laid-out line inside a text `<input>` or `<textarea>`.
#[derive(Debug, Clone)]
pub(super) struct FieldLine {
    /// Display text for this line (masked with `'•'` for password fields).
    pub(super) text: String,
    /// Start offset in UTF-16 code units of the underlying control value.
    pub(super) utf16_start: usize,
    /// End offset in UTF-16 code units of the underlying control value.
    pub(super) utf16_end: usize,
    /// Top coordinate of this line relative to the screen before scroll.
    pub(super) y: f64,
    /// Line box height in scaled pixels.
    pub(super) height: f64,
    /// Horizontal starting coordinate of the line text (respecting RTL alignment).
    pub(super) x: f64,
    /// Measured width of this line in scaled pixels.
    pub(super) width: f64,
    /// Whether this line flows right-to-left.
    pub(super) is_rtl: bool,
}

/// Complete layout geometry for a text `<input>` or `<textarea>` shared by painting and hit testing.
#[derive(Debug, Clone)]
pub(super) struct FieldGeometry {
    pub(super) text_rect: KRect,
    pub(super) lines: Vec<FieldLine>,
    pub(super) caret_rect: KRect,
    pub(super) selection_rects: Vec<KRect>,
    pub(super) scroll_x: f64,
    pub(super) scroll_y: f64,
    pub(super) is_placeholder: bool,
    pub(super) font_px: f32,
    pub(super) axes: VariableAxisConfig,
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

/// Extract the raw value (or placeholder) for `slot`.
fn field_value_and_placeholder(slot: &NodeSlot) -> (&str, bool) {
    if let Some(val) = slot.value.as_deref()
        && !val.is_empty()
    {
        return (val, false);
    }
    if let Some(val) = slot.attr("value")
        && !val.is_empty()
    {
        return (val, false);
    }
    if let Some(ph) = slot.attr("placeholder")
        && !ph.is_empty()
    {
        return (ph, true);
    }
    ("", false)
}

/// Mask every character in `raw` with `'•'` for password / `-webkit-text-security` fields.
fn mask_text_to_dots(raw: &str) -> String {
    "•".repeat(raw.chars().count())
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

/// Compute shared geometry for a text `<input>` or `<textarea>`.
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_field_geometry(
    slot: &NodeSlot,
    b: &LayoutBox,
    style: Option<&ComputedStyle>,
    rect: KRect,
    scale_min: f32,
    font: Option<&FontRef<'_>>,
) -> FieldGeometry {
    let text_rect = field_text_rect(b, style, rect, scale_min);
    let is_multiline = slot
        .tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("textarea"));
    let is_rtl = style.and_then(|s| s.direction) == Some(TextDirection::Rtl)
        || slot
            .attr("dir")
            .is_some_and(|d| d.eq_ignore_ascii_case("rtl"));
    let font_px = (b.font_size.max(6.0) * scale_min).min(256.0);
    let axes = VariableAxisConfig::from_css(
        style.map_or(400, |st| st.font_weight),
        style.map_or(100.0, |st| st.font_stretch),
    )
    .with_italic(style.is_some_and(|st| st.font_italic))
    .with_optical_size(font_px);
    let line_h = f64::from(line_height_px(font, font_px, axes)).max(f64::from(font_px));

    let (raw, is_placeholder) = field_value_and_placeholder(slot);
    let display = if !is_placeholder && is_masked_field(slot, style) {
        mask_text_to_dots(raw)
    } else {
        raw.to_owned()
    };

    let base_y = if !is_multiline && text_rect.height() > line_h {
        text_rect.y0 + 0.5 * (text_rect.height() - line_h)
    } else {
        text_rect.y0
    };

    let lines = build_field_lines(
        &display,
        is_multiline,
        is_rtl,
        text_rect,
        base_y,
        line_h,
        font,
        font_px,
        axes,
    );

    let total_u16 = if is_placeholder {
        0
    } else {
        utf16_len(&display)
    };
    let (sel_start, sel_end, caret_u16) = resolve_selection(slot.selection, total_u16);
    let caret_w = CARET_WIDTH_PX * f64::from(scale_min);
    let caret_rect = caret_rect_for_offset(
        &lines, caret_u16, caret_w, text_rect, base_y, line_h, is_rtl, font, font_px, axes,
    );
    let selection_rects = if !is_placeholder && sel_start < sel_end {
        selection_rects_for_range(&lines, sel_start, sel_end, font, font_px, axes)
    } else {
        Vec::new()
    };

    let scroll_x = if !is_multiline {
        compute_axis_scroll(caret_rect.x0, caret_rect.x1, text_rect.x0, text_rect.x1)
    } else {
        0.0
    };
    let scroll_y = if is_multiline {
        compute_axis_scroll(caret_rect.y0, caret_rect.y1, text_rect.y0, text_rect.y1)
    } else {
        0.0
    };

    FieldGeometry {
        text_rect,
        lines,
        caret_rect,
        selection_rects,
        scroll_x,
        scroll_y,
        is_placeholder,
        font_px,
        axes,
    }
}

/// Map a point `(px, py)` (in the same coordinate space as `rect`) to a UTF-16 offset in `slot`.
#[must_use]
pub fn field_offset_from_point(
    slot: &NodeSlot,
    b: &LayoutBox,
    style: Option<&ComputedStyle>,
    rect: KRect,
    scale_min: f32,
    font: Option<&FontRef<'_>>,
    point: (f64, f64),
) -> usize {
    let (px, py) = point;
    let geom = compute_field_geometry(slot, b, style, rect, scale_min, font);
    if geom.is_placeholder || geom.lines.is_empty() {
        return 0;
    }
    let qx = px + geom.scroll_x;
    let qy = py + geom.scroll_y;
    let line = geom
        .lines
        .iter()
        .find(|l| qy >= l.y && qy < l.y + l.height)
        .unwrap_or_else(|| {
            if qy < geom.lines[0].y {
                &geom.lines[0]
            } else {
                &geom.lines[geom.lines.len() - 1]
            }
        });
    offset_in_line(line, qx, font, geom.font_px, geom.axes)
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

fn measure_str(s: &str, font: Option<&FontRef<'_>>, font_px: f32, axes: VariableAxisConfig) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    f64::from(measure_line_width_with_props(
        font,
        s,
        font_px,
        axes,
        crate::layout::TextLayoutProps::default(),
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_field_lines(
    display: &str,
    is_multiline: bool,
    is_rtl: bool,
    text_rect: KRect,
    base_y: f64,
    line_h: f64,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> Vec<FieldLine> {
    if !is_multiline {
        let width = measure_str(display, font, font_px, axes);
        let x = if is_rtl {
            text_rect.x1 - width
        } else {
            text_rect.x0
        };
        return vec![FieldLine {
            text: display.to_owned(),
            utf16_start: 0,
            utf16_end: utf16_len(display),
            y: base_y,
            height: line_h,
            x,
            width,
            is_rtl,
        }];
    }
    let max_w = text_rect.width().max(1.0);
    let mut lines = Vec::new();
    let mut cur_u16 = 0usize;
    let mut y = base_y;
    for raw_line in display.split('\n') {
        let segs = wrap_line(raw_line, max_w, font, font_px, axes);
        for seg in segs {
            let seg_len = utf16_len(&seg);
            let width = measure_str(&seg, font, font_px, axes);
            let x = if is_rtl {
                text_rect.x1 - width
            } else {
                text_rect.x0
            };
            lines.push(FieldLine {
                text: seg,
                utf16_start: cur_u16,
                utf16_end: cur_u16 + seg_len,
                y,
                height: line_h,
                x,
                width,
                is_rtl,
            });
            cur_u16 += seg_len;
            y += line_h;
        }
        cur_u16 += 1; // account for '\n'
    }
    if lines.is_empty() {
        lines.push(FieldLine {
            text: String::new(),
            utf16_start: 0,
            utf16_end: 0,
            y: base_y,
            height: line_h,
            x: if is_rtl { text_rect.x1 } else { text_rect.x0 },
            width: 0.0,
            is_rtl,
        });
    }
    lines
}

fn wrap_line(
    raw: &str,
    max_w: f64,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> Vec<String> {
    if raw.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in raw.chars() {
        let mut next = cur.clone();
        next.push(ch);
        if !cur.is_empty() && measure_str(&next, font, font_px, axes) > max_w {
            out.push(cur);
            cur = ch.to_string();
        } else {
            cur = next;
        }
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}

fn x_at_utf16(
    line: &FieldLine,
    target_u16: usize,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f64 {
    let clamped = target_u16.clamp(line.utf16_start, line.utf16_end);
    let rel = clamped - line.utf16_start;
    let mut seen = 0usize;
    let mut byte_end = 0usize;
    for (idx, ch) in line.text.char_indices() {
        if seen >= rel {
            break;
        }
        seen += ch.len_utf16();
        byte_end = idx + ch.len_utf8();
    }
    let prefix_w = measure_str(&line.text[..byte_end], font, font_px, axes);
    if line.is_rtl {
        line.x + line.width - prefix_w
    } else {
        line.x + prefix_w
    }
}

fn offset_in_line(
    line: &FieldLine,
    qx: f64,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> usize {
    let mut prev_w = 0.0;
    let mut u16_off = 0usize;
    for (idx, ch) in line.text.char_indices() {
        let end = idx + ch.len_utf8();
        let next_w = measure_str(&line.text[..end], font, font_px, axes);
        let mid = 0.5 * (prev_w + next_w);
        let dist = if line.is_rtl {
            (line.x + line.width) - qx
        } else {
            qx - line.x
        };
        if dist < mid {
            return line.utf16_start + u16_off;
        }
        prev_w = next_w;
        u16_off += ch.len_utf16();
    }
    line.utf16_end
}

#[allow(clippy::too_many_arguments)]
fn caret_rect_for_offset(
    lines: &[FieldLine],
    caret_u16: usize,
    caret_w: f64,
    text_rect: KRect,
    base_y: f64,
    line_h: f64,
    is_rtl: bool,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> KRect {
    let Some(line) = lines
        .iter()
        .find(|l| caret_u16 >= l.utf16_start && caret_u16 <= l.utf16_end)
        .or_else(|| lines.last())
    else {
        let x = if is_rtl { text_rect.x1 } else { text_rect.x0 };
        return KRect::new(x, base_y, x + caret_w, base_y + line_h);
    };
    let x = x_at_utf16(line, caret_u16, font, font_px, axes);
    KRect::new(x, line.y, x + caret_w, line.y + line.height)
}

fn selection_rects_for_range(
    lines: &[FieldLine],
    sel_start: usize,
    sel_end: usize,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> Vec<KRect> {
    let mut out = Vec::new();
    for line in lines {
        let a = sel_start.max(line.utf16_start);
        let b = sel_end.min(line.utf16_end);
        if a >= b {
            continue;
        }
        let xa = x_at_utf16(line, a, font, font_px, axes);
        let xb = x_at_utf16(line, b, font, font_px, axes);
        out.push(KRect::new(
            xa.min(xb),
            line.y,
            xa.max(xb),
            line.y + line.height,
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::fonts::resolve_bundled_orlo_font;
    use crate::layout::{Viewport, compute_layout};
    use crate::raster::{PaintContext, render_rgba_with_resources};

    fn slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
            .unwrap_or_else(|| panic!("missing #{id}"))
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
        let ltr_slot = dom.get(ltr_s).expect("slot");
        let off_start = field_offset_from_point(
            ltr_slot,
            ltr_b,
            styles.get(&ltr_s),
            box_rect(ltr_b),
            1.0,
            font.as_ref(),
            (
                f64::from(ltr_b.bounds.x + 2.0),
                f64::from(ltr_b.bounds.y + 15.0),
            ),
        );
        let off_end = field_offset_from_point(
            ltr_slot,
            ltr_b,
            styles.get(&ltr_s),
            box_rect(ltr_b),
            1.0,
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
        let rtl_slot = dom.get(rtl_s).expect("slot");
        let rtl_off = field_offset_from_point(
            rtl_slot,
            rtl_b,
            styles.get(&rtl_s),
            box_rect(rtl_b),
            1.0,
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
            let slot = dom.get(s).expect(id);
            let off = field_offset_from_point(
                slot,
                b,
                styles.get(&s),
                box_rect(b),
                1.0,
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
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 300.0,
            height: 300.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();

        let ta_b = layout.get(ta_s).expect("ta");
        let ta_geom = compute_field_geometry(
            dom.get(ta_s).expect("ta slot"),
            ta_b,
            styles.get(&ta_s),
            box_rect(ta_b),
            1.0,
            font.as_ref(),
        );
        assert!(ta_geom.lines.len() >= 2, "textarea must wrap long text");
        assert!(
            ta_geom.scroll_y > 0.0,
            "tall textarea must scroll caret into view"
        );

        let scr_s = slot_by_id(&dom, "scr");
        let scr_b = layout.get(scr_s).expect("scr");
        let scr_geom = compute_field_geometry(
            dom.get(scr_s).expect("scr slot"),
            scr_b,
            styles.get(&scr_s),
            box_rect(scr_b),
            1.0,
            font.as_ref(),
        );
        assert!(
            scr_geom.scroll_x > 0.0,
            "long input must scroll caret into view"
        );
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
