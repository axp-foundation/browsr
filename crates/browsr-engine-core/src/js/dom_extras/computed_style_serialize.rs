//! Resolved CSS longhand serialization and shorthand synthesis for `getComputedStyle`.
#![allow(dead_code)]

use std::collections::HashMap;

use crate::css::{
    Alignment, ComputedStyle, CustomPropScope, Display, FlexDirection, FlexWrap, GridLine,
    GridTrack, GridTrackBound, LONGHAND_PROPERTIES, Length, LonghandDef, Position, Visibility,
    format_color, format_corner_radius, format_num, format_px,
};
use crate::text_shaping::TextDirection;

use super::computed_style::ComputedStyleData;

/// Return the computed value of the longhand property `name`.
pub(crate) fn computed_property(style: &ComputedStyle, name: &str) -> Option<String> {
    let property = LONGHAND_PROPERTIES.iter().find(|def| def.name == name)?;
    Some(resolve_longhand_value(style, property, "", ""))
}

/// Serialize all supported longhands from `LONGHAND_PROPERTIES` plus custom properties.
pub(super) fn serialize_computed_style(
    s: &ComputedStyle,
    resolved_width: String,
    resolved_height: String,
    custom_props: Option<&CustomPropScope>,
) -> ComputedStyleData {
    let mut props = HashMap::with_capacity(LONGHAND_PROPERTIES.len() + 8);
    let mut ordered_keys = Vec::with_capacity(LONGHAND_PROPERTIES.len() + 8);
    for def in LONGHAND_PROPERTIES {
        let val = resolve_longhand_value(s, def, &resolved_width, &resolved_height);
        ordered_keys.push(def.name.to_owned());
        props.insert(def.name.to_owned(), val);
    }
    if let Some(custom) = custom_props {
        for (k, v) in custom.to_entries() {
            ordered_keys.push(k.to_owned());
            props.insert(k.to_owned(), v.to_owned());
        }
    }
    ComputedStyleData {
        props,
        ordered_keys,
    }
}

fn resolve_longhand_value(
    s: &ComputedStyle,
    def: &LonghandDef,
    resolved_width: &str,
    resolved_height: &str,
) -> String {
    if let Some(core) = resolve_core_longhand(s, def.name, resolved_width, resolved_height) {
        return core;
    }
    if let Some(rare_val) = s.rare.as_deref().and_then(|r| r.get(def.name)) {
        return match def.name {
            "line-height" => resolve_line_height_value(rare_val, s.font_size),
            _ => rare_val.to_owned(),
        };
    }
    if let Some(fallback) = resolve_inherited_default(s, def.name) {
        return fallback;
    }
    def.initial.to_owned()
}

fn resolve_core_longhand(
    s: &ComputedStyle,
    name: &str,
    resolved_width: &str,
    resolved_height: &str,
) -> Option<String> {
    let val = match name {
        "display" => display_str(s.display).to_owned(),
        "visibility" => match s.visibility {
            Visibility::Hidden => "hidden",
            Visibility::Collapse => "collapse",
            Visibility::Visible => "visible",
        }
        .to_owned(),
        "opacity" => format_num(s.opacity),
        "position" => position_str(s.position).to_owned(),
        "z-index" => s
            .z_index
            .map_or_else(|| "auto".to_owned(), |z| z.to_string()),
        "pointer-events" => if s.pointer_events_none {
            "none"
        } else {
            "auto"
        }
        .to_owned(),
        "text-overflow" => if s.text_overflow_ellipsis {
            "ellipsis"
        } else {
            "clip"
        }
        .to_owned(),
        "width" => resolved_width.to_owned(),
        "height" => resolved_height.to_owned(),
        "min-width" => format_length(s.min_width),
        "max-width" => format_max_length(s.max_width),
        "min-height" => format_length(s.min_height),
        "max-height" => format_max_length(s.max_height),
        "top" => format_length(s.top),
        "right" => format_length(s.right),
        "bottom" => format_length(s.bottom),
        "left" => format_length(s.left),
        "margin-top" => {
            if s.margin_auto.top {
                "auto".to_owned()
            } else {
                format_px(s.margin.top)
            }
        }
        "margin-right" => {
            if s.margin_auto.right {
                "auto".to_owned()
            } else {
                format_px(s.margin.right)
            }
        }
        "margin-bottom" => {
            if s.margin_auto.bottom {
                "auto".to_owned()
            } else {
                format_px(s.margin.bottom)
            }
        }
        "margin-left" => {
            if s.margin_auto.left {
                "auto".to_owned()
            } else {
                format_px(s.margin.left)
            }
        }
        "padding-top" => format_px(s.padding.top),
        "padding-right" => format_px(s.padding.right),
        "padding-bottom" => format_px(s.padding.bottom),
        "padding-left" => format_px(s.padding.left),
        "color" => s
            .color
            .map_or_else(|| "rgb(0, 0, 0)".to_owned(), format_color),
        "background-color" => s
            .background
            .map_or_else(|| "rgba(0, 0, 0, 0)".to_owned(), format_color),
        "border-top-left-radius" => format_corner_radius(s.border_radii.top_left),
        "border-top-right-radius" => format_corner_radius(s.border_radii.top_right),
        "border-bottom-right-radius" => format_corner_radius(s.border_radii.bottom_right),
        "border-bottom-left-radius" => format_corner_radius(s.border_radii.bottom_left),
        _ => return resolve_core_text_and_layout(s, name),
    };
    Some(val)
}

fn resolve_core_text_and_layout(s: &ComputedStyle, name: &str) -> Option<String> {
    let val = match name {
        "font-size" => format_px(s.font_size),
        "font-family" => s
            .font_family
            .clone()
            .unwrap_or_else(|| "sans-serif".to_owned()),
        "font-weight" => s.font_weight.to_string(),
        "font-style" => if s.font_italic { "italic" } else { "normal" }.to_owned(),
        "font-stretch" => format!("{}%", format_num(s.font_stretch)),
        "white-space" => s.white_space.as_str().to_owned(),
        "direction" => match s.direction {
            Some(TextDirection::Rtl) => "rtl",
            _ => "ltr",
        }
        .to_owned(),
        "float" => s.float.as_str().to_owned(),
        "text-transform" => s.text_transform.as_str().to_owned(),
        "cursor" => s.cursor.as_str().to_owned(),
        "isolation" => if s.isolation_isolate {
            "isolate"
        } else {
            "auto"
        }
        .to_owned(),
        "flex-direction" => flex_dir_str(s.flex_direction).to_owned(),
        "flex-wrap" => if s.flex_wrap == FlexWrap::Wrap {
            "wrap"
        } else {
            "nowrap"
        }
        .to_owned(),
        "justify-content" => justify_content_str(s.justify_content).to_owned(),
        "align-items" => align_items_str(s.align_items).to_owned(),
        "flex-grow" => format_num(s.flex_grow),
        "flex-shrink" => format_num(s.flex_shrink),
        "flex-basis" => format_length(s.flex_basis),
        "row-gap" => format_px(s.row_gap),
        "column-gap" => format_px(s.column_gap),
        "grid-template-columns" => format_grid_tracks(s.grid_template_columns()),
        "grid-template-rows" => format_grid_tracks(s.grid_template_rows()),
        "grid-column-start" => format_grid_line(s.grid_column.start),
        "grid-column-end" => format_grid_line(s.grid_column.end),
        "grid-row-start" => format_grid_line(s.grid_row.start),
        "grid-row-end" => format_grid_line(s.grid_row.end),
        "transform" => resolve_transform(s),
        _ => return None,
    };
    Some(val)
}

fn resolve_inherited_default(s: &ComputedStyle, name: &str) -> Option<String> {
    match name {
        "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color" => {
            Some(
                s.border_color
                    .or(s.color)
                    .map_or_else(|| "rgb(0, 0, 0)".to_owned(), format_color),
            )
        }
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" => {
            Some(format_px(s.border_width))
        }
        "outline-color" | "column-rule-color" | "text-decoration-color" => Some(
            s.color
                .map_or_else(|| "rgb(0, 0, 0)".to_owned(), format_color),
        ),
        "overflow-x" => Some(s.overflow_x.as_str().to_owned()),
        "overflow-y" => Some(s.overflow_y.as_str().to_owned()),
        _ => None,
    }
}

fn resolve_line_height_value(raw: &str, font_size: f32) -> String {
    let trimmed = raw.trim();
    if trimmed == "normal" {
        return "normal".to_owned();
    }
    if let Ok(mult) = trimmed.parse::<f32>()
        && mult.is_finite()
    {
        return format_px(mult * font_size);
    }
    trimmed.to_owned()
}

fn resolve_transform(s: &ComputedStyle) -> String {
    if !s.has_transform {
        return "none".to_owned();
    }
    if let Some(raw) = s.rare.as_deref().and_then(|r| r.get("transform")) {
        let t = raw.trim();
        if t.starts_with("matrix(") || t.starts_with("matrix3d(") {
            return t.to_owned();
        }
    }
    let tr = s.transform;
    format!(
        "matrix({}, 0, 0, {}, {}, {})",
        format_num(tr.scale_x),
        format_num(tr.scale_y),
        format_num(tr.translate_x),
        format_num(tr.translate_y)
    )
}

/// Synthesize CSS shorthand values from resolved longhands for `getPropertyValue` / camelCase reads.
#[must_use]
pub(super) fn synthesize_shorthand(props: &HashMap<String, String>, name: &str) -> Option<String> {
    let get = |k: &str| props.get(k).map(String::as_str).unwrap_or("");
    let val = match name {
        "margin" => collapse_four(
            get("margin-top"),
            get("margin-right"),
            get("margin-bottom"),
            get("margin-left"),
        ),
        "padding" => collapse_four(
            get("padding-top"),
            get("padding-right"),
            get("padding-bottom"),
            get("padding-left"),
        ),
        "inset" => collapse_four(get("top"), get("right"), get("bottom"), get("left")),
        "border-width" => collapse_four(
            get("border-top-width"),
            get("border-right-width"),
            get("border-bottom-width"),
            get("border-left-width"),
        ),
        "border-style" => collapse_four(
            get("border-top-style"),
            get("border-right-style"),
            get("border-bottom-style"),
            get("border-left-style"),
        ),
        "border-color" => collapse_four(
            get("border-top-color"),
            get("border-right-color"),
            get("border-bottom-color"),
            get("border-left-color"),
        ),
        "border-radius" => collapse_four(
            get("border-top-left-radius"),
            get("border-top-right-radius"),
            get("border-bottom-right-radius"),
            get("border-bottom-left-radius"),
        ),
        "border" => format!(
            "{} {} {}",
            get("border-top-width"),
            get("border-top-style"),
            get("border-top-color")
        ),
        "border-top" => format!(
            "{} {} {}",
            get("border-top-width"),
            get("border-top-style"),
            get("border-top-color")
        ),
        "border-right" => format!(
            "{} {} {}",
            get("border-right-width"),
            get("border-right-style"),
            get("border-right-color")
        ),
        "border-bottom" => format!(
            "{} {} {}",
            get("border-bottom-width"),
            get("border-bottom-style"),
            get("border-bottom-color")
        ),
        "border-left" => format!(
            "{} {} {}",
            get("border-left-width"),
            get("border-left-style"),
            get("border-left-color")
        ),
        "overflow" => collapse_two(get("overflow-x"), get("overflow-y")),
        "overscroll-behavior" => {
            collapse_two(get("overscroll-behavior-x"), get("overscroll-behavior-y"))
        }
        _ => return synthesize_layout_and_visual_shorthand(props, name),
    };
    Some(val)
}

fn synthesize_layout_and_visual_shorthand(
    props: &HashMap<String, String>,
    name: &str,
) -> Option<String> {
    let get = |k: &str| props.get(k).map(String::as_str).unwrap_or("");
    let val = match name {
        "gap" => collapse_two(get("row-gap"), get("column-gap")),
        "flex" => format!(
            "{} {} {}",
            get("flex-grow"),
            get("flex-shrink"),
            get("flex-basis")
        ),
        "flex-flow" => format!("{} {}", get("flex-direction"), get("flex-wrap")),
        "grid-column" => format!("{} / {}", get("grid-column-start"), get("grid-column-end")),
        "grid-row" => format!("{} / {}", get("grid-row-start"), get("grid-row-end")),
        "grid-area" => format!(
            "{} / {} / {} / {}",
            get("grid-row-start"),
            get("grid-column-start"),
            get("grid-row-end"),
            get("grid-column-end")
        ),
        "place-items" => collapse_two(get("align-items"), get("justify-items")),
        "place-content" => collapse_two(get("align-content"), get("justify-content")),
        "place-self" => collapse_two(get("align-self"), get("justify-self")),
        "outline" => format!(
            "{} {} {}",
            get("outline-color"),
            get("outline-style"),
            get("outline-width")
        ),
        "column-rule" => format!(
            "{} {} {}",
            get("column-rule-width"),
            get("column-rule-style"),
            get("column-rule-color")
        ),
        "text-decoration" => format!(
            "{} {} {}",
            get("text-decoration-line"),
            get("text-decoration-style"),
            get("text-decoration-color")
        ),
        "transition" => format!(
            "{} {} {} {}",
            get("transition-property"),
            get("transition-duration"),
            get("transition-timing-function"),
            get("transition-delay")
        ),
        "animation" => format!(
            "{} {} {} {} {} {} {} {}",
            get("animation-duration"),
            get("animation-timing-function"),
            get("animation-delay"),
            get("animation-iteration-count"),
            get("animation-direction"),
            get("animation-fill-mode"),
            get("animation-play-state"),
            get("animation-name")
        ),
        "list-style" => format!(
            "{} {} {}",
            get("list-style-position"),
            get("list-style-image"),
            get("list-style-type")
        ),
        "columns" => format!("{} {}", get("column-width"), get("column-count")),
        "font" => format!(
            "{} {} {} / {} {}",
            get("font-style"),
            get("font-weight"),
            get("font-size"),
            get("line-height"),
            get("font-family")
        ),
        "background" => format!(
            "{} {} {} / {} {} {} {} {}",
            get("background-color"),
            get("background-image"),
            get("background-repeat"),
            get("background-attachment"),
            get("background-position-x"),
            get("background-position-y"),
            get("background-size"),
            get("background-origin")
        ),
        _ => return None,
    };
    Some(val)
}

fn collapse_two(a: &str, b: &str) -> String {
    if a == b {
        a.to_owned()
    } else {
        format!("{a} {b}")
    }
}

fn collapse_four(t: &str, r: &str, b: &str, l: &str) -> String {
    if t == r && r == b && b == l {
        t.to_owned()
    } else if t == b && r == l {
        format!("{t} {r}")
    } else if r == l {
        format!("{t} {r} {b}")
    } else {
        format!("{t} {r} {b} {l}")
    }
}

fn display_str(d: Display) -> &'static str {
    match d {
        Display::None => "none",
        Display::Block => "block",
        Display::Inline => "inline",
        Display::Contents => "contents",
        Display::FlowRoot => "flow-root",
        Display::Flex => "flex",
        Display::Grid => "grid",
        Display::Table => "table",
        Display::TableRow => "table-row",
        Display::TableCell => "table-cell",
    }
}

fn position_str(p: Position) -> &'static str {
    match p {
        Position::Static => "static",
        Position::Relative => "relative",
        Position::Absolute => "absolute",
        Position::Fixed => "fixed",
        Position::Sticky => "sticky",
    }
}

fn flex_dir_str(d: FlexDirection) -> &'static str {
    match d {
        FlexDirection::Row => "row",
        FlexDirection::Column => "column",
        FlexDirection::RowReverse => "row-reverse",
        FlexDirection::ColumnReverse => "column-reverse",
    }
}

fn justify_content_str(j: Alignment) -> String {
    j.to_css()
}

fn align_items_str(a: Alignment) -> String {
    a.to_css()
}

fn format_grid_line(line: GridLine) -> String {
    match line {
        GridLine::Auto => "auto".to_owned(),
        GridLine::Line(n) => n.to_string(),
        GridLine::Span(n) => format!("span {n}"),
    }
}

fn format_max_length(l: Length) -> String {
    match l {
        Length::Auto => "none".to_owned(),
        other => format_length(other),
    }
}

pub(super) fn format_length(l: Length) -> String {
    match l {
        Length::Auto => "auto".to_owned(),
        Length::Px(px) => format_px(px),
        Length::Percent(pct) => format!("{}%", format_num(pct)),
        Length::Vw(v) => format!("{}vw", format_num(v)),
        Length::Vh(v) => format!("{}vh", format_num(v)),
        Length::Vmin(v) => format!("{}vmin", format_num(v)),
        Length::Vmax(v) => format!("{}vmax", format_num(v)),
        Length::Calc { px, pct } => format!("calc({}% + {}px)", format_num(pct), format_num(px)),
        Length::Math(id) => crate::css::format_calc(id),
        Length::MinContent => "min-content".to_owned(),
        Length::MaxContent => "max-content".to_owned(),
        Length::FitContent(None) => "fit-content".to_owned(),
        Length::FitContent(Some(id)) => format!("fit-content({})", crate::css::format_calc(id)),
    }
}

fn format_grid_track_bound(bound: GridTrackBound) -> String {
    match bound {
        GridTrackBound::Px(px) => format_px(px),
        GridTrackBound::Percent(pct) => format!("{}%", format_num(pct)),
        GridTrackBound::Fr(fr) => format!("{}fr", format_num(fr)),
        GridTrackBound::Calc { px, pct } => {
            format!("calc({}% + {}px)", format_num(pct), format_num(px))
        }
        GridTrackBound::Auto => "auto".to_owned(),
    }
}

fn format_grid_tracks(tracks: &[GridTrack]) -> String {
    if tracks.is_empty() {
        return "none".to_owned();
    }
    tracks
        .iter()
        .map(|t| match *t {
            GridTrack::Px(px) => format_px(px),
            GridTrack::Fr(fr) => format!("{}fr", format_num(fr)),
            GridTrack::Auto => "auto".to_owned(),
            GridTrack::MinMax { min, max } => {
                format!(
                    "minmax({}, {})",
                    format_grid_track_bound(min),
                    format_grid_track_bound(max)
                )
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[allow(clippy::too_many_lines)]
pub(super) fn populate_logical_properties(
    s: &ComputedStyle,
    props: &mut HashMap<String, String>,
    ordered_keys: &mut Vec<String>,
) {
    let vertical = s.writing_mode.is_vertical();
    let rtl = s.direction == Some(crate::text_shaping::TextDirection::Rtl);
    let bs = match (vertical, s.writing_mode.is_block_rtl()) {
        (true, true) => 1usize,
        (true, false) => 3usize,
        (false, _) => 0usize,
    };
    let is = match (vertical, s.writing_mode.is_inline_reversed() ^ rtl) {
        (true, true) => 2usize,
        (true, false) => 0usize,
        (false, true) => 1usize,
        (false, false) => 3usize,
    };
    let (be, ie) = ((bs + 2) % 4, (is + 2) % 4);
    let copy = |props: &mut HashMap<String, String>, keys: &mut Vec<String>, l: &str, p: &str| {
        if let Some(v) = props.get(p).cloned() {
            if !props.contains_key(l) {
                keys.push(l.to_owned());
            }
            props.insert(l.to_owned(), v);
        }
    };
    for (l, h, v) in [
        ("inline-size", "width", "height"),
        ("block-size", "height", "width"),
        ("min-inline-size", "min-width", "min-height"),
        ("min-block-size", "min-height", "min-width"),
        ("max-inline-size", "max-width", "max-height"),
        ("max-block-size", "max-height", "max-width"),
        ("overflow-inline", "overflow-x", "overflow-y"),
        ("overflow-block", "overflow-y", "overflow-x"),
    ] {
        copy(props, ordered_keys, l, if vertical { v } else { h });
    }
    const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
    for (suf, idx) in [
        ("block-start", bs),
        ("block-end", be),
        ("inline-start", is),
        ("inline-end", ie),
    ] {
        let side = SIDES[idx];
        copy(props, ordered_keys, &format!("inset-{suf}"), side);
        copy(
            props,
            ordered_keys,
            &format!("margin-{suf}"),
            &format!("margin-{side}"),
        );
        copy(
            props,
            ordered_keys,
            &format!("padding-{suf}"),
            &format!("padding-{side}"),
        );
        for tail in ["width", "style", "color"] {
            copy(
                props,
                ordered_keys,
                &format!("border-{suf}-{tail}"),
                &format!("border-{side}-{tail}"),
            );
        }
    }
    let corner = |b: usize, i: usize| -> &'static str {
        match if b == 0 || b == 2 { (b, i) } else { (i, b) } {
            (0, 3) => "border-top-left-radius",
            (0, 1) => "border-top-right-radius",
            (2, 3) => "border-bottom-left-radius",
            _ => "border-bottom-right-radius",
        }
    };
    for (l, b, i) in [
        ("border-start-start-radius", bs, is),
        ("border-start-end-radius", bs, ie),
        ("border-end-start-radius", be, is),
        ("border-end-end-radius", be, ie),
    ] {
        copy(props, ordered_keys, l, corner(b, i));
    }
    for (sh, a, b) in [
        ("inset-block", "inset-block-start", "inset-block-end"),
        ("inset-inline", "inset-inline-start", "inset-inline-end"),
        ("margin-block", "margin-block-start", "margin-block-end"),
        ("margin-inline", "margin-inline-start", "margin-inline-end"),
        ("padding-block", "padding-block-start", "padding-block-end"),
        (
            "padding-inline",
            "padding-inline-start",
            "padding-inline-end",
        ),
        (
            "border-block-width",
            "border-block-start-width",
            "border-block-end-width",
        ),
        (
            "border-inline-width",
            "border-inline-start-width",
            "border-inline-end-width",
        ),
        (
            "border-block-style",
            "border-block-start-style",
            "border-block-end-style",
        ),
        (
            "border-inline-style",
            "border-inline-start-style",
            "border-inline-end-style",
        ),
        (
            "border-block-color",
            "border-block-start-color",
            "border-block-end-color",
        ),
        (
            "border-inline-color",
            "border-inline-start-color",
            "border-inline-end-color",
        ),
    ] {
        if let (Some(va), Some(vb)) = (props.get(a), props.get(b)) {
            let val = if va == vb {
                va.clone()
            } else {
                format!("{va} {vb}")
            };
            if !props.contains_key(sh) {
                ordered_keys.push(sh.to_owned());
            }
            props.insert(sh.to_owned(), val);
        }
    }
}

pub(super) fn layout_style_if_needed(style: &ComputedStyle) -> Option<ComputedStyle> {
    let has_pct_padding = style.padding_lengths.iter().any(|l| {
        matches!(l, Length::Percent(_)) || matches!(l, Length::Calc { pct, .. } if *pct != 0.0)
    });
    let has_calc_size = |key: &str| {
        style
            .computed_colors
            .as_deref()
            .and_then(|m| m.get(key))
            .is_some_and(|v| {
                v.get(..10)
                    .is_some_and(|p| p.eq_ignore_ascii_case("calc-size("))
            })
    };
    let has_size_clamp = style.min_width != Length::Auto
        || style.max_width != Length::Auto
        || style.min_height != Length::Auto
        || style.max_height != Length::Auto;
    let has_auto_margin = style.margin_auto.left || style.margin_auto.right;
    let needs_layout = style.display != Display::None
        && (style.position != Position::Static
            || matches!(
                style.width,
                Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_)
            )
            || matches!(
                style.height,
                Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_)
            )
            || has_size_clamp
            || has_auto_margin
            || has_calc_size("width")
            || has_calc_size("height")
            || style.display == Display::Grid
            || has_pct_padding);
    needs_layout.then(|| style.clone())
}

pub(super) fn serialize_for_node(
    style: &ComputedStyle,
    custom_props: Option<&crate::css::CustomPropScope>,
) -> ComputedStyleData {
    let mut data = super::computed_style_ext::serialize_computed_style(
        style,
        super::computed_style_ext::format_length(style.width),
        super::computed_style_ext::format_length(style.height),
        custom_props,
    );
    if let Some(mc) = style.multicol.as_deref() {
        let span = mc.column_span.as_str().to_owned();
        if !data.props.contains_key("column-span") {
            data.ordered_keys.push("column-span".to_owned());
        }
        data.props.insert("column-span".to_owned(), span);
    }
    data
}

pub(super) fn format_clip_path_computed(clip: &crate::css::ClipPath) -> String {
    let raw = crate::css::format_clip_path(clip);
    if let Some(rest) = raw
        .strip_prefix("circle(")
        .and_then(|s| s.strip_suffix(" at 50% 50%)"))
    {
        return format!("circle({rest})");
    }
    if let Some(rest) = raw
        .strip_prefix("ellipse(")
        .and_then(|s| s.strip_suffix(" at 50% 50%)"))
    {
        return format!("ellipse({rest})");
    }
    if let Some(inner) = raw.strip_prefix("inset(").and_then(|s| s.strip_suffix(')')) {
        let (sides_raw, round_part) = match inner.split_once(" round ") {
            Some((a, b)) => (a, Some(b)),
            None => (inner, None),
        };
        let parts: Vec<&str> = sides_raw.split_ascii_whitespace().collect();
        let shortened = if parts.len() == 4 {
            super::style_canon::format_four_sides_shortest(parts[0], parts[1], parts[2], parts[3])
        } else {
            sides_raw.to_owned()
        };
        return match round_part {
            Some(r) => format!("inset({shortened} round {r})"),
            None => format!("inset({shortened})"),
        };
    }
    raw
}

#[cfg(test)]
mod clip_path_fmt_tests {
    use super::format_clip_path_computed;
    use crate::css::{BackgroundPosition, BorderRadii, ClipPath, Length};

    #[test]
    fn shortens_default_center_and_equal_inset_sides() {
        let c = ClipPath::Circle {
            radius: Length::Px(0.0),
            center: BackgroundPosition::center(),
        };
        assert_eq!(format_clip_path_computed(&c), "circle(0px)");
        let e = ClipPath::Ellipse {
            rx: Length::Px(0.0),
            ry: Length::Px(0.0),
            center: BackgroundPosition::center(),
        };
        assert_eq!(format_clip_path_computed(&e), "ellipse(0px 0px)");
        let i = ClipPath::Inset {
            top: Length::Percent(10.0),
            right: Length::Percent(10.0),
            bottom: Length::Percent(10.0),
            left: Length::Percent(10.0),
            radii: BorderRadii::ZERO,
        };
        assert_eq!(format_clip_path_computed(&i), "inset(10%)");
        let ir = ClipPath::Inset {
            top: Length::Percent(10.0),
            right: Length::Percent(10.0),
            bottom: Length::Percent(10.0),
            left: Length::Percent(10.0),
            radii: BorderRadii::uniform(26.0),
        };
        assert_eq!(format_clip_path_computed(&ir), "inset(10% round 26px)");
    }
}
