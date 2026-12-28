//! Margin side parsing, border field sync, overscroll, and multicol declaration helpers.

use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;

pub(super) fn split_bg_shorthand_tokens(layer_raw: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for tok in split_top_level_whitespace(layer_raw) {
        let (mut start, mut paren, mut quote) = (0usize, 0usize, None::<u8>);
        let bytes = tok.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
                continue;
            }
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => paren = paren.saturating_add(1),
                b')' => paren = paren.saturating_sub(1),
                b'/' if paren == 0 => {
                    if start < i {
                        out.push(&tok[start..i]);
                    }
                    out.push("/");
                    start = i + 1;
                }
                _ => {}
            }
        }
        if start < tok.len() {
            out.push(&tok[start..]);
        }
    }
    out
}
use super::types::{
    ComputedStyle, Cursor, Display, Float, InheritedFlags, Position, TextTransform, WhiteSpace,
};
use super::units::{LengthContext, parse_number_allow_nonfinite, parse_px_length};
use super::writing_bidi::{ClearMode, UnicodeBidi, WritingMode};

/// Parse one margin side into its pixel length and `auto` flag.
pub(super) fn parse_margin_side(value: &str, ctx: &LengthContext) -> Option<(f32, bool)> {
    if value.trim() == "auto" {
        Some((0.0, true))
    } else {
        parse_px_length(value, ctx).map(|px| (px, false))
    }
}

pub(super) fn sync_legacy_border_fields(style: &mut ComputedStyle) {
    let widths = style.border_sides.used_widths();
    let max_w = widths.into_iter().fold(0.0_f32, f32::max);
    style.border_width = max_w;
    style.border_color = if max_w > 0.0 {
        [
            style.border_sides.top,
            style.border_sides.right,
            style.border_sides.bottom,
            style.border_sides.left,
        ]
        .into_iter()
        .find(|s| s.used_width() > 0.0)
        .and_then(|s| s.color)
        .or(style.color)
    } else {
        None
    };
}

pub(super) fn apply_overscroll_decl(style: &mut ComputedStyle, property: &str, v: &str) {
    use super::transform_props::{OverscrollBehavior, OverscrollBehaviorPair};
    match property {
        "overscroll-behavior" => {
            if let Some(pair) = OverscrollBehaviorPair::parse(v) {
                style.overscroll_behavior = pair;
            }
        }
        "overscroll-behavior-x" => {
            if let Some(x) = OverscrollBehavior::parse(v) {
                style.overscroll_behavior.x = x;
            }
        }
        _ => {
            if let Some(y) = OverscrollBehavior::parse(v) {
                style.overscroll_behavior.y = y;
            }
        }
    }
}

pub(super) fn apply_multicol_decl(
    style: &mut ComputedStyle,
    property: &str,
    v: &str,
    ctx: &LengthContext,
) {
    use super::border_props::BorderSideStyle;
    use super::writing_bidi::{ColumnFill, ColumnRule, ColumnSpan, MulticolSpec};
    let mc = style
        .multicol
        .get_or_insert_with(|| Box::new(MulticolSpec::default()));
    match property {
        "column-count" => {
            if let Some(c) = MulticolSpec::parse_column_count(v) {
                mc.column_count = c;
            }
        }
        "column-width" => {
            if let Some(w) = MulticolSpec::parse_column_width(v, ctx) {
                mc.column_width = w;
            }
        }
        "columns" => {
            if let Some((w, c)) = MulticolSpec::parse_columns_shorthand(v, ctx) {
                mc.column_width = w;
                mc.column_count = c;
            }
        }
        "column-rule" => {
            if let Some(rule) = ColumnRule::parse(v, style.color, ctx) {
                mc.column_rule = rule;
            }
        }
        "column-rule-width" => {
            if let Some(rule) = ColumnRule::parse(v, style.color, ctx) {
                mc.column_rule.width = rule.width;
            }
        }
        "column-rule-style" => {
            if let Some(s) = BorderSideStyle::parse(v) {
                mc.column_rule.style = s;
            }
        }
        "column-rule-color" => {
            if let Some(c) = parse_color_with_current(v, style.color) {
                mc.column_rule.color = Some(c);
            }
        }
        "column-span" => {
            if let Some(s) = ColumnSpan::parse(v) {
                mc.column_span = s;
            }
        }
        "column-fill" => {
            if let Some(f) = ColumnFill::parse(v) {
                mc.column_fill = f;
            }
        }
        _ => {}
    }
}

fn parse_cis_axis(
    tokens: &mut std::iter::Peekable<std::str::SplitAsciiWhitespace<'_>>,
    flags: &InheritedFlags,
) -> Option<super::types::ContainIntrinsicAxis> {
    use super::types::ContainIntrinsicAxis as Axis;
    let first = tokens.next()?;
    if first == "none" {
        return Some(Axis::None);
    }
    if first == "auto" {
        let next = tokens.next()?;
        return if next == "none" {
            Some(Axis::None)
        } else {
            super::units::parse_px_length(next, &flags.lengths)
                .filter(|v| *v >= 0.0)
                .map(Axis::AutoPx)
        };
    }
    super::units::parse_px_length(first, &flags.lengths)
        .filter(|v| *v >= 0.0)
        .map(Axis::Px)
}

pub(super) fn apply_contain_decl(
    style: &mut ComputedStyle,
    flags: &InheritedFlags,
    prop: &str,
    val: &str,
) -> bool {
    use super::types::ContentVisibility as Cv;
    match prop {
        "content-visibility" => {
            style.content_visibility = match val {
                "auto" => Cv::Auto,
                "hidden" => Cv::Hidden,
                _ => Cv::Visible,
            };
            true
        }
        "contain" => {
            let mut size = false;
            for tok in val.split_ascii_whitespace() {
                if matches!(tok, "size" | "strict") {
                    size = true;
                } else if tok == "none" {
                    size = false;
                }
            }
            style.contain_size = size;
            false
        }
        "contain-intrinsic-size" => {
            let mut it = val.split_ascii_whitespace().peekable();
            if let Some(a) = parse_cis_axis(&mut it, flags) {
                let b = parse_cis_axis(&mut it, flags).unwrap_or(a);
                let (w, h) = if style.writing_mode.is_vertical() {
                    (b, a)
                } else {
                    (a, b)
                };
                style.contain_intrinsic_width = w;
                style.contain_intrinsic_height = h;
            }
            true
        }
        "contain-intrinsic-width"
        | "contain-intrinsic-height"
        | "contain-intrinsic-inline-size"
        | "contain-intrinsic-block-size" => {
            if let Some(a) = parse_cis_axis(&mut val.split_ascii_whitespace().peekable(), flags) {
                let is_w = match prop {
                    "contain-intrinsic-width" => true,
                    "contain-intrinsic-height" => false,
                    "contain-intrinsic-inline-size" => !style.writing_mode.is_vertical(),
                    _ => style.writing_mode.is_vertical(),
                };
                if is_w {
                    style.contain_intrinsic_width = a;
                } else {
                    style.contain_intrinsic_height = a;
                }
            }
            true
        }
        _ => false,
    }
}

pub(super) fn apply_opacity(style: &mut ComputedStyle, v: &str) {
    if let Some(pct) = v.strip_suffix('%') {
        if let Ok(num) = pct.trim().parse::<f32>()
            && num.is_finite()
        {
            style.opacity = (num / 100.0).clamp(0.0, 1.0);
        }
    } else if let Some(num) = parse_number_allow_nonfinite(v) {
        style.opacity = if num.is_nan() {
            0.0
        } else {
            num.clamp(0.0, 1.0)
        };
    }
}

pub(super) fn apply_text_presentation_decl(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    v: &str,
) {
    match property {
        "white-space" => {
            if let Some(ws) = WhiteSpace::parse(v) {
                style.white_space = ws;
                flags.white_space_set = true;
            }
        }
        "float" => {
            if let Some(fl) = Float::parse(v) {
                style.float = fl;
            }
        }
        "clear" => {
            if let Some(cl) = ClearMode::parse(v) {
                style.clear = cl;
            }
        }
        "writing-mode" => {
            if let Some(wm) = WritingMode::parse(v) {
                style.writing_mode = wm;
                flags.writing_mode_set = true;
            }
        }
        "unicode-bidi" => {
            if let Some(ub) = UnicodeBidi::parse(v) {
                style.unicode_bidi = ub;
            }
        }
        "text-transform" => {
            if let Some(tt) = TextTransform::parse(v) {
                style.text_transform = tt;
                flags.text_transform_set = true;
            }
        }
        "cursor" => {
            if let Some(cur) = parse_cursor(v) {
                style.cursor = cur;
                flags.cursor_set = true;
            }
        }
        "-webkit-text-security" => {
            style.webkit_text_security = v != "none";
            flags.text_security_set = true;
        }
        _ => {}
    }
}

pub(super) fn parse_display(value: &str, fallback: Display) -> Display {
    match value {
        "none" => Display::None,
        "contents" => Display::Contents,
        "flow-root" => Display::FlowRoot,
        "block" | "list-item" => Display::Block,
        "inline" | "inline-block" => Display::Inline,
        "flex" | "inline-flex" => Display::Flex,
        "grid" | "inline-grid" => Display::Grid,
        "table" => Display::Table,
        "table-row" => Display::TableRow,
        "table-cell" => Display::TableCell,
        _ => fallback,
    }
}

pub(super) fn parse_position(value: &str, fallback: Position) -> Position {
    match value {
        "static" => Position::Static,
        "relative" => Position::Relative,
        "absolute" => Position::Absolute,
        "fixed" => Position::Fixed,
        "sticky" => Position::Sticky,
        _ => fallback,
    }
}

fn parse_cursor(value: &str) -> Option<Cursor> {
    let keyword = value.split(',').next_back()?.trim();
    match keyword {
        "auto" => Some(Cursor::Auto),
        "default" => Some(Cursor::Default),
        "none" => Some(Cursor::None),
        "context-menu" => Some(Cursor::ContextMenu),
        "help" => Some(Cursor::Help),
        "pointer" => Some(Cursor::Pointer),
        "progress" => Some(Cursor::Progress),
        "wait" => Some(Cursor::Wait),
        "cell" => Some(Cursor::Cell),
        "crosshair" => Some(Cursor::Crosshair),
        "text" => Some(Cursor::Text),
        "vertical-text" => Some(Cursor::VerticalText),
        "alias" => Some(Cursor::Alias),
        "copy" => Some(Cursor::Copy),
        "move" => Some(Cursor::Move),
        "no-drop" => Some(Cursor::NoDrop),
        "not-allowed" => Some(Cursor::NotAllowed),
        "grab" => Some(Cursor::Grab),
        "grabbing" => Some(Cursor::Grabbing),
        "all-scroll" => Some(Cursor::AllScroll),
        "col-resize" => Some(Cursor::ColResize),
        "row-resize" => Some(Cursor::RowResize),
        "n-resize" => Some(Cursor::NResize),
        "e-resize" => Some(Cursor::EResize),
        "s-resize" => Some(Cursor::SResize),
        "w-resize" => Some(Cursor::WResize),
        "ne-resize" => Some(Cursor::NeResize),
        "nw-resize" => Some(Cursor::NwResize),
        "se-resize" => Some(Cursor::SeResize),
        "sw-resize" => Some(Cursor::SwResize),
        "ew-resize" => Some(Cursor::EwResize),
        "ns-resize" => Some(Cursor::NsResize),
        "nesw-resize" => Some(Cursor::NeswResize),
        "nwse-resize" => Some(Cursor::NwseResize),
        "zoom-in" => Some(Cursor::ZoomIn),
        "zoom-out" => Some(Cursor::ZoomOut),
        _ => None,
    }
}

pub(super) fn apply_gap5_declaration(
    style: &mut ComputedStyle,
    property: &str,
    v: &str,
    ctx: &LengthContext,
) -> bool {
    use super::border_format::{
        apply_border_property, apply_border_radius_property, apply_outline_property,
        parse_box_shadows_css,
    };
    if apply_border_property(&mut style.border_sides, property, v, style.color, ctx) {
        sync_legacy_border_fields(style);
        return true;
    }
    if apply_border_radius_property(&mut style.border_radii, property, v, None, ctx) {
        style.border_radius = style.border_radii.top_left.rx;
        return true;
    }
    if apply_outline_property(&mut style.outline, property, v, style.color, ctx) {
        return true;
    }
    if property == "box-shadow" {
        if let Some(shadows) = parse_box_shadows_css(v, style.color, ctx) {
            style.box_shadow = shadows.first().copied();
            style.box_shadows = shadows;
        }
        return true;
    }
    false
}
