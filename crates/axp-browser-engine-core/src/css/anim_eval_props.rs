//! Computed style property serialization and filter accumulation helpers for `anim_eval`.

use super::background_props::{CssFilter, DropShadowSpec};
use super::background_props_fmt::{
    format_background_image, format_background_position, format_background_size, format_clip_path,
    format_filter, format_filter_with_current, format_object_position,
};
use super::border_format::format_text_shadows;
use super::border_format::{format_box_shadows, format_color_css, format_corner_radius};
use super::border_props::BORDER_WIDTH_MEDIUM;
use super::keyframes_interp::{filter_identity, format_transform_ops, format_transform_origin_css};
use super::style_map::FxHashMap;
use super::text_props::LineHeight;
use super::types::{Color, ComputedStyle, Display, InheritedFlags, Length, Position, Visibility};
use super::units::parse_px_length;

pub(super) const DEFAULT_COLOR: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// Serialize a single `ComputedStyle` property to canonical CSS text for interpolation.
pub(super) fn extract_computed_prop(s: &ComputedStyle, prop: &str) -> Option<String> {
    let cur = s.color.unwrap_or(DEFAULT_COLOR);
    if let Some(out) = extract_box_and_border_prop(s, prop, cur) {
        return Some(out);
    }
    let out = match prop {
        "opacity" => fmt_num(s.opacity),
        "color" => format_color_css(cur),
        "background-color" => format_color_css(s.background.unwrap_or(Color {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        })),
        "font-size" => fmt_px(s.font_size),
        "font-weight" => s.font_weight.to_string(),
        "font-stretch" => format!("{}%", fmt_num(s.font_stretch)),
        "font-style" => if s.font_italic { "italic" } else { "normal" }.to_owned(),
        "font-variant" => s.font_variant.as_str().to_owned(),
        "font-family" => s.font_family.clone().unwrap_or_default(),
        "line-height" => fmt_line_height(s.line_height, s.font_size),
        "letter-spacing" => fmt_px(s.letter_spacing),
        "word-spacing" => fmt_px(s.word_spacing),
        "text-indent" => fmt_len(s.text_indent),
        "text-decoration-line" => s.text_decoration.line.to_css_string(),
        "text-decoration-style" => s.text_decoration.style.as_str().to_owned(),
        "text-decoration-color" => format_color_css(s.text_decoration.color.unwrap_or(cur)),
        "text-decoration-thickness" => {
            let fallback = if s.text_decoration.thickness_from_font {
                "from-font".to_owned()
            } else {
                s.text_decoration
                    .thickness
                    .map_or_else(|| "auto".to_owned(), fmt_px)
            };
            computed_or(s, prop, &fallback)
        }
        "text-emphasis-position" => computed_or(s, prop, "over"),
        "text-emphasis-style" => computed_or(s, prop, "none"),
        "text-underline-position" => computed_or(s, prop, "auto"),
        "z-index" => s
            .z_index
            .map_or_else(|| "auto".to_owned(), |z| z.to_string()),
        "transform" => format_transform_ops(&s.transform_ops),
        "transform-origin" => format_transform_origin_css(s.transform_origin),
        "perspective-origin" => computed_or(s, prop, "50% 50%"),
        "filter" => format_filter_with_current(&s.filters, Some(cur)),
        "backdrop-filter" => format_filter_with_current(&s.backdrop_filters, Some(cur)),
        "clip-path" => s
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("clip-path").cloned())
            .unwrap_or_else(|| format_clip_path(&s.clip_path)),
        "position" => fmt_position(s.position).to_owned(),
        "box-shadow" => format_box_shadows(&s.box_shadows),
        "text-shadow" => format_text_shadows(&s.text_shadows, cur),
        "background-position" => s.background_layers.first().map_or_else(
            || "0% 0%".to_owned(),
            |l| format_background_position(&[l.position]),
        ),
        "background-position-x" => extract_bg_pos_axis(s, true),
        "background-position-y" => extract_bg_pos_axis(s, false),
        "background-size" => {
            if s.background_layers.is_empty() {
                "auto".to_owned()
            } else {
                let sizes: Vec<_> = s.background_layers.iter().map(|l| l.size).collect();
                format_background_size(&sizes)
            }
        }
        "background-image" => s
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("background-image").cloned())
            .unwrap_or_else(|| {
                let imgs: Vec<_> = s
                    .background_layers
                    .iter()
                    .map(|l| l.image.clone())
                    .collect();
                format_background_image(&imgs)
            }),
        "object-position" => format_object_position(s.object_position),
        "visibility" => if matches!(s.visibility, Visibility::Visible) {
            "visible"
        } else {
            "hidden"
        }
        .to_owned(),
        "display" => fmt_display(s.display).to_owned(),
        _ => return extract_multicol_and_misc_prop(s, prop, cur),
    };
    Some(out)
}

fn extract_multicol_and_misc_prop(s: &ComputedStyle, prop: &str, cur: Color) -> Option<String> {
    let out = match prop {
        "object-view-box" => computed_or(s, prop, "none"),
        "font-size-adjust" => computed_or(s, prop, "none"),
        "column-count" => s
            .multicol
            .as_deref()
            .and_then(|m| m.column_count)
            .map_or_else(|| "auto".to_owned(), |n| n.to_string()),
        "column-width" => s
            .multicol
            .as_deref()
            .and_then(|m| m.column_width)
            .map_or_else(|| "auto".to_owned(), fmt_px),
        "column-height" => computed_or(s, prop, "auto"),
        "column-rule-width" => fmt_px(
            s.multicol
                .as_deref()
                .map_or(BORDER_WIDTH_MEDIUM, |m| m.column_rule.width),
        ),
        "column-rule-color" => format_color_css(
            s.multicol
                .as_deref()
                .and_then(|m| m.column_rule.color)
                .unwrap_or(cur),
        ),
        _ => return None,
    };
    Some(out)
}

fn extract_box_and_border_prop(s: &ComputedStyle, prop: &str, cur: Color) -> Option<String> {
    let vertical = s.writing_mode.is_vertical();
    let out = match prop {
        "width" => fmt_len(s.width),
        "height" => fmt_len(s.height),
        "min-width" => fmt_len(s.min_width),
        "min-height" => fmt_len(s.min_height),
        "max-width" => fmt_max_len(s.max_width),
        "max-height" => fmt_max_len(s.max_height),
        "top" => fmt_len(s.top),
        "right" => fmt_len(s.right),
        "bottom" => fmt_len(s.bottom),
        "left" => fmt_len(s.left),
        "margin-top" => fmt_margin_side(s, 0),
        "margin-right" => fmt_margin_side(s, 1),
        "margin-bottom" => fmt_margin_side(s, 2),
        "margin-left" => fmt_margin_side(s, 3),
        "margin-inline" => fmt_pair_px(
            logical_edge_px(s.margin, s, "margin-inline-start"),
            logical_edge_px(s.margin, s, "margin-inline-end"),
        ),
        "margin-block" => fmt_pair_px(
            logical_edge_px(s.margin, s, "margin-block-start"),
            logical_edge_px(s.margin, s, "margin-block-end"),
        ),
        "margin-inline-start" | "margin-inline-end" | "margin-block-start" | "margin-block-end" => {
            fmt_px(logical_edge_px(s.margin, s, prop))
        }
        "padding" => fmt_padding_shorthand(s.padding),
        "padding-inline" => fmt_pair_px(
            logical_edge_px(s.padding, s, "padding-inline-start"),
            logical_edge_px(s.padding, s, "padding-inline-end"),
        ),
        "padding-block" => fmt_pair_px(
            logical_edge_px(s.padding, s, "padding-block-start"),
            logical_edge_px(s.padding, s, "padding-block-end"),
        ),
        "padding-top" => fmt_px(s.padding.top),
        "padding-right" => fmt_px(s.padding.right),
        "padding-bottom" => fmt_px(s.padding.bottom),
        "padding-left" => fmt_px(s.padding.left),
        "padding-inline-start"
        | "padding-inline-end"
        | "padding-block-start"
        | "padding-block-end" => fmt_px(logical_edge_px(s.padding, s, prop)),
        "block-size" => fmt_len(if vertical { s.width } else { s.height }),
        "inline-size" => fmt_len(if vertical { s.height } else { s.width }),
        "min-block-size" => fmt_len(if vertical { s.min_width } else { s.min_height }),
        "min-inline-size" => fmt_len(if vertical { s.min_height } else { s.min_width }),
        "max-block-size" => fmt_max_len(if vertical { s.max_width } else { s.max_height }),
        "max-inline-size" => fmt_max_len(if vertical { s.max_height } else { s.max_width }),
        "row-gap" => {
            if s.row_gap_is_normal {
                "normal".to_owned()
            } else {
                fmt_px(s.row_gap)
            }
        }
        "column-gap" => {
            if s.column_gap_is_normal {
                "normal".to_owned()
            } else {
                fmt_px(s.column_gap)
            }
        }
        "border-top-width" => fmt_px(s.border_sides.top.width),
        "border-right-width" => fmt_px(s.border_sides.right.width),
        "border-bottom-width" => fmt_px(s.border_sides.bottom.width),
        "border-left-width" => fmt_px(s.border_sides.left.width),
        "border-top-color" => format_color_css(s.border_sides.top.color.unwrap_or(cur)),
        "border-right-color" => format_color_css(s.border_sides.right.color.unwrap_or(cur)),
        "border-bottom-color" => format_color_css(s.border_sides.bottom.color.unwrap_or(cur)),
        "border-left-color" => format_color_css(s.border_sides.left.color.unwrap_or(cur)),
        "border-top-left-radius" => format_corner_radius(s.border_radii.top_left),
        "border-top-right-radius" => format_corner_radius(s.border_radii.top_right),
        "border-bottom-right-radius" => format_corner_radius(s.border_radii.bottom_right),
        "border-bottom-left-radius" => format_corner_radius(s.border_radii.bottom_left),
        "outline-width" => fmt_px(s.outline.width),
        "outline-color" => format_color_css(s.outline.color.unwrap_or(cur)),
        "outline-offset" => fmt_px(s.outline.offset),
        _ => return None,
    };
    Some(out)
}

fn computed_or(s: &ComputedStyle, prop: &str, default: &str) -> String {
    s.computed_colors
        .as_deref()
        .and_then(|m| m.get(prop).cloned())
        .unwrap_or_else(|| default.to_owned())
}

fn fmt_num(v: f32) -> String {
    let s = format!("{:.4}", if v.abs() < 1e-6 { 0.0 } else { v });
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" { "0" } else { t }.to_owned()
}

fn extract_bg_pos_axis(s: &ComputedStyle, is_x: bool) -> String {
    if s.background_layers.is_empty() {
        return "0%".to_owned();
    }
    s.background_layers
        .iter()
        .map(|l| fmt_len(if is_x { l.position.x } else { l.position.y }))
        .collect::<Vec<_>>()
        .join(", ")
}

fn logical_edge_px(edges: super::types::BoxEdges, s: &ComputedStyle, prop: &str) -> f32 {
    let vertical = s.writing_mode.is_vertical();
    let rtl = s.direction == Some(crate::text_shaping::TextDirection::Rtl);
    let bs = if vertical {
        if s.writing_mode.is_block_rtl() { 1 } else { 3 }
    } else {
        0
    };
    let is = match (vertical, s.writing_mode.is_inline_reversed() ^ rtl) {
        (true, true) => 2,
        (true, false) => 0,
        (false, true) => 1,
        (false, false) => 3,
    };
    let idx = if prop.ends_with("block-start") {
        bs
    } else if prop.ends_with("block-end") {
        (bs + 2) % 4
    } else if prop.ends_with("inline-start") {
        is
    } else {
        (is + 2) % 4
    };
    [edges.top, edges.right, edges.bottom, edges.left][idx]
}

fn fmt_pair_px(start: f32, end: f32) -> String {
    let (a, b) = (fmt_px(start), fmt_px(end));
    if a == b { a } else { format!("{a} {b}") }
}

fn fmt_padding_shorthand(p: super::types::BoxEdges) -> String {
    let (t, r, b, l) = (
        fmt_px(p.top),
        fmt_px(p.right),
        fmt_px(p.bottom),
        fmt_px(p.left),
    );
    if t == r && r == b && b == l {
        t
    } else if t == b && r == l {
        format!("{t} {r}")
    } else if r == l {
        format!("{t} {r} {b}")
    } else {
        format!("{t} {r} {b} {l}")
    }
}

fn fmt_px(px: f32) -> String {
    format!("{}px", fmt_num(px))
}

fn fmt_max_len(len: Length) -> String {
    match len {
        Length::Auto => "none".to_owned(),
        other => fmt_len(other),
    }
}

fn fmt_margin_side(s: &ComputedStyle, idx: usize) -> String {
    let (px, is_auto) = match idx {
        0 => (s.margin.top, s.margin_auto.top),
        1 => (s.margin.right, s.margin_auto.right),
        2 => (s.margin.bottom, s.margin_auto.bottom),
        _ => (s.margin.left, s.margin_auto.left),
    };
    if is_auto {
        return "auto".to_owned();
    }
    match s.margin_lengths[idx] {
        Length::Px(_) => fmt_px(px),
        other => fmt_len(other),
    }
}

fn fmt_len(len: Length) -> String {
    match len {
        Length::Px(px) => fmt_px(px),
        Length::Percent(pct) => format!("{}%", fmt_num(pct)),
        Length::Vw(v) => format!("{}vw", fmt_num(v)),
        Length::Vh(v) => format!("{}vh", fmt_num(v)),
        Length::Vmin(v) => format!("{}vmin", fmt_num(v)),
        Length::Vmax(v) => format!("{}vmax", fmt_num(v)),
        Length::Calc { px: 0.0, pct } => format!("{}%", fmt_num(pct)),
        Length::Calc { px, pct: 0.0 } => fmt_px(px),
        Length::Calc { px, pct } => {
            let sign = if px >= 0.0 { "+" } else { "-" };
            format!("calc({}% {sign} {}px)", fmt_num(pct), fmt_num(px.abs()))
        }
        Length::Auto => "auto".to_owned(),
    }
}

fn fmt_line_height(lh: LineHeight, font_size: f32) -> String {
    match lh {
        LineHeight::Normal => "normal".to_owned(),
        LineHeight::Number(n) => fmt_px(n * font_size),
        LineHeight::Percent(p) => fmt_px(p / 100.0 * font_size),
        LineHeight::Px(px) => fmt_px(px),
    }
}

/// Accumulate two CSS filter lists component-wise using filter identity defaults.
///
/// Amounts are kept unclamped so subsequent interpolation clamps only the final value.
pub(super) fn try_accumulate_filter(base: &str, val: &str) -> Option<String> {
    use CssFilter as F;
    let (b, v) = (parse_filter_unclamped(base)?, parse_filter_unclamped(val)?);
    if b.is_empty() {
        return Some(format_filter(&v));
    }
    if v.is_empty() {
        return Some(format_filter(&b));
    }
    let max_len = b.len().max(v.len());
    let mut out = Vec::with_capacity(max_len);
    for i in 0..max_len {
        let (x, y) = match (b.get(i), v.get(i)) {
            (Some(x), Some(y)) => (x.clone(), y.clone()),
            (Some(x), None) => (x.clone(), filter_identity(x)),
            (None, Some(y)) => (filter_identity(y), y.clone()),
            (None, None) => continue,
        };
        out.push(match (x, y) {
            (F::Blur(a), F::Blur(b)) => F::Blur(a + b),
            (F::Brightness(a), F::Brightness(b)) => F::Brightness(a + b - 1.0),
            (F::Contrast(a), F::Contrast(b)) => F::Contrast(a + b - 1.0),
            (F::Opacity(a), F::Opacity(b)) => F::Opacity(a + b - 1.0),
            (F::Saturate(a), F::Saturate(b)) => F::Saturate(a + b - 1.0),
            (F::Grayscale(a), F::Grayscale(b)) => F::Grayscale(a + b),
            (F::Invert(a), F::Invert(b)) => F::Invert(a + b),
            (F::Sepia(a), F::Sepia(b)) => F::Sepia(a + b),
            (F::HueRotate(a), F::HueRotate(b)) => F::HueRotate(a + b),
            (F::DropShadow(a), F::DropShadow(b)) => F::DropShadow(DropShadowSpec {
                offset_x: a.offset_x + b.offset_x,
                offset_y: a.offset_y + b.offset_y,
                blur: (a.blur + b.blur).max(0.0),
                color: Color {
                    r: a.color.r.saturating_add(b.color.r),
                    g: a.color.g.saturating_add(b.color.g),
                    b: a.color.b.saturating_add(b.color.b),
                    a: a.color.a.saturating_add(b.color.a),
                },
            }),
            _ => return None,
        });
    }
    Some(format_filter(&out))
}

fn fmt_position(p: Position) -> &'static str {
    match p {
        Position::Static => "static",
        Position::Relative => "relative",
        Position::Absolute => "absolute",
        Position::Fixed => "fixed",
        Position::Sticky => "sticky",
    }
}

/// Extract inline custom properties and intrinsic sizing keywords from an element's `style` attr.
pub(super) fn extract_inline_anim_props(
    slot: &crate::dom::NodeSlot,
) -> (FxHashMap<String, String>, FxHashMap<String, String>) {
    let (mut custom, mut sizing) = (FxHashMap::default(), FxHashMap::default());
    let Some(style_attr) = slot.attr("style") else {
        return (custom, sizing);
    };
    for part in style_attr.split(';') {
        if let Some((k, v)) = part.trim().split_once(':') {
            let (key, val) = (k.trim(), v.trim());
            if key.starts_with("--") && !val.is_empty() {
                custom.insert(key.to_owned(), val.to_owned());
            } else {
                let kl = key.to_ascii_lowercase();
                let vl = val.to_ascii_lowercase();
                if is_sizing_prop(&kl) {
                    if matches!(
                        vl.as_str(),
                        "min-content" | "max-content" | "fit-content" | "stretch"
                    ) {
                        sizing.insert(kl, vl);
                    } else {
                        sizing.remove(&kl);
                    }
                }
            }
        }
    }
    (custom, sizing)
}

pub(super) fn logical_to_physical_prop<'a>(style: &ComputedStyle, prop: &'a str) -> &'a str {
    let rtl = style.direction == Some(crate::text_shaping::TextDirection::Rtl);
    super::expand::physical_name_for_mode(prop, style.writing_mode, rtl)
}

pub(super) fn logical_to_physical_sizing<'a>(style: &ComputedStyle, prop: &'a str) -> &'a str {
    let vertical = style.writing_mode.is_vertical();
    match prop {
        "inline-size" if vertical => "height",
        "inline-size" => "width",
        "block-size" if vertical => "width",
        "block-size" => "height",
        "min-inline-size" if vertical => "min-height",
        "min-inline-size" => "min-width",
        "min-block-size" if vertical => "min-width",
        "min-block-size" => "min-height",
        "max-inline-size" if vertical => "max-height",
        "max-inline-size" => "max-width",
        "max-block-size" if vertical => "max-width",
        "max-block-size" => "max-height",
        other => other,
    }
}

pub(super) fn initial_kw_value(prop: &str) -> Option<&'static str> {
    match prop {
        "row-gap" | "column-gap" => Some("normal"),
        "text-shadow"
        | "clip-path"
        | "filter"
        | "backdrop-filter"
        | "font-size-adjust"
        | "object-view-box"
        | "background-image"
        | "text-decoration-line"
        | "text-emphasis-style" => Some("none"),
        "text-decoration-style" => Some("solid"),
        "text-decoration-thickness" | "text-underline-position" => Some("auto"),
        "text-emphasis-position" => Some("over"),
        "padding"
        | "padding-top"
        | "padding-right"
        | "padding-bottom"
        | "padding-left"
        | "padding-inline"
        | "padding-block"
        | "padding-inline-start"
        | "padding-inline-end"
        | "padding-block-start"
        | "padding-block-end" => Some("0px"),
        "position" => Some("static"),
        "width" | "height" | "block-size" | "inline-size" | "min-width" | "min-height"
        | "min-block-size" | "min-inline-size" | "column-width" | "column-height"
        | "column-count" => Some("auto"),
        "max-width" | "max-height" | "max-block-size" | "max-inline-size" => Some("none"),
        "outline-width"
        | "border-top-width"
        | "border-right-width"
        | "border-bottom-width"
        | "border-left-width"
        | "column-rule-width" => Some("3px"),
        "background-position-x" | "background-position-y" => Some("0%"),
        _ => None,
    }
}

pub(super) fn is_sizing_prop(prop: &str) -> bool {
    matches!(
        prop,
        "width"
            | "height"
            | "min-width"
            | "min-height"
            | "max-width"
            | "max-height"
            | "block-size"
            | "inline-size"
            | "min-block-size"
            | "min-inline-size"
            | "max-block-size"
            | "max-inline-size"
    )
}

pub(super) fn parse_interp_length(
    prop: &str,
    raw: &str,
    ctx: &super::units::LengthContext,
) -> Option<Length> {
    let is_width_kw = matches!(prop, "outline-width" | "border-width" | "column-rule-width")
        || (prop.starts_with("border-") && prop.ends_with("-width"));
    if is_width_kw {
        match raw.trim().to_ascii_lowercase().as_str() {
            "thin" => return Some(Length::Px(1.0)),
            "medium" => return Some(Length::Px(3.0)),
            "thick" => return Some(Length::Px(5.0)),
            _ => {}
        }
    }
    super::units::parse_length_percentage(raw, ctx)
}

/// Parse a CSS filter list without clamping amounts (preserves negative/over-1 intermediates).
pub(super) fn parse_filter_unclamped(value: &str) -> Option<Vec<CssFilter>> {
    let mut rest = value.trim();
    if rest.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    if rest.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    while !rest.is_empty() {
        let open = rest.find('(')?;
        let close = open + super::background_props_parse::find_closing_paren(rest.get(open..)?)?;
        let raw_name = rest.get(..open)?;
        if raw_name.is_empty() || raw_name.chars().any(char::is_whitespace) {
            return None;
        }
        let name = raw_name.to_ascii_lowercase();
        let inner = rest.get(open + 1..close)?.trim();
        let num_or_pct = |s: &str| {
            let t = s.trim();
            if let Some(p) = t.strip_suffix('%') {
                p.trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .map(|v| v / 100.0)
            } else {
                t.parse::<f32>().ok().filter(|v| v.is_finite())
            }
        };
        let fallback = || {
            super::background_props_effects::parse_filter(rest.get(..=close)?)
                .and_then(|v| v.into_iter().next())
        };
        let item = if !inner.is_empty()
            && let Some(ctor) = filter_amount_ctor(&name)
        {
            num_or_pct(inner).map(ctor).or_else(fallback)?
        } else if name == "blur" && !inner.is_empty() {
            inner
                .strip_suffix("px")
                .and_then(|s| s.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .map(CssFilter::Blur)
                .or_else(fallback)?
        } else {
            fallback()?
        };
        out.push(item);
        rest = rest.get(close + 1..)?.trim_start();
    }
    Some(out)
}

fn filter_amount_ctor(name: &str) -> Option<fn(f32) -> CssFilter> {
    Some(match name {
        "brightness" => CssFilter::Brightness,
        "contrast" => CssFilter::Contrast,
        "opacity" => CssFilter::Opacity,
        "saturate" => CssFilter::Saturate,
        "grayscale" => CssFilter::Grayscale,
        "invert" => CssFilter::Invert,
        "sepia" => CssFilter::Sepia,
        _ => return None,
    })
}

/// Sync transitionable properties without dedicated `computed_style_ext` serializers into
/// `style.computed_colors` so `getComputedStyle` observes cascaded and interpolated values.
pub(super) fn sync_transition_computed_prop(
    style: &mut ComputedStyle,
    flags: &InheritedFlags,
    property: &str,
    norm: &str,
) {
    let mut set = |k: &str, v: String| {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(k.to_owned(), v);
    };
    match property {
        "column-count" | "column-width" | "columns" => {
            if matches!(norm, "initial" | "unset") {
                let mc = style
                    .multicol
                    .get_or_insert_with(|| Box::new(super::writing_bidi::MulticolSpec::default()));
                if property != "column-width" {
                    mc.column_count = None;
                    set("column-count", "auto".to_owned());
                }
                if property != "column-count" {
                    mc.column_width = None;
                    set("column-width", "auto".to_owned());
                }
            } else if let Some(mc) = style.multicol.as_deref() {
                if property != "column-width" {
                    set(
                        "column-count",
                        mc.column_count
                            .map_or_else(|| "auto".to_owned(), |n| n.to_string()),
                    );
                }
                if property != "column-count" {
                    set(
                        "column-width",
                        mc.column_width.map_or_else(|| "auto".to_owned(), fmt_px),
                    );
                }
            }
        }
        "column-rule-width" | "column-rule" => {
            if let Some(mc) = style.multicol.as_deref() {
                set("column-rule-width", fmt_px(mc.column_rule.width));
                if property == "column-rule"
                    && let Some(c) = mc.column_rule.color
                {
                    set("column-rule-color", format_color_css(c));
                }
            }
        }
        "column-rule-color" => {
            let is_c4 = norm.contains("color(")
                || norm.contains("lab(")
                || norm.contains("okl")
                || norm.contains("lch(")
                || norm.contains("hwb(")
                || norm.contains("color-mix(")
                || norm.contains("light-dark(");
            if !is_c4 && let Some(c) = style.multicol.as_deref().and_then(|m| m.column_rule.color) {
                set("column-rule-color", format_color_css(c));
            }
        }
        "column-height" => {
            if norm == "auto" {
                set("column-height", "auto".to_owned());
            } else if let Some(px) = parse_px_length(norm, &flags.lengths).filter(|&v| v >= 0.0) {
                set("column-height", fmt_px(px));
            }
        }
        "font-size-adjust" => {
            if norm == "none" {
                set("font-size-adjust", "none".to_owned());
            } else if let Ok(n) = norm.parse::<f32>()
                && n.is_finite()
                && n >= 0.0
            {
                set("font-size-adjust", fmt_num(n));
            }
        }
        "object-view-box"
            if norm == "none"
                || norm.starts_with("inset(")
                || norm.starts_with("rect(")
                || norm.starts_with("xywh(") =>
        {
            set("object-view-box", norm.to_owned());
        }
        "perspective-origin" => super::anim_eval::sync_perspective_origin_prop(style, norm),
        "clip-path" => super::anim_eval::sync_clip_path_prop(style, norm),
        _ => {}
    }
}

/// Interpolate a 1..2-value logical padding shorthand (`padding-inline` / `padding-block`).
pub(super) fn try_interp_pair_padding(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = super::units::LengthContext::default();
    let parse_two = |raw: &str| {
        let parts: Vec<Length> = raw
            .split_ascii_whitespace()
            .map(|tok| parse_interp_length("padding", tok, &ctx))
            .collect::<Option<_>>()?;
        match parts.as_slice() {
            [a] => Some([*a, *a]),
            [a, b] => Some([*a, *b]),
            _ => None,
        }
    };
    let (a, b) = (parse_two(from)?, parse_two(to)?);
    let sides: [String; 2] = std::array::from_fn(|i| {
        let mid = match super::keyframes_interp::interpolate_length(a[i], b[i], t) {
            Length::Px(px) => Length::Px(px.max(0.0)),
            Length::Percent(pct) => Length::Percent(pct.max(0.0)),
            other => other,
        };
        fmt_len(mid)
    });
    let [s, e] = sides;
    Some(if s == e { s } else { format!("{s} {e}") })
}

/// Interpolate a 1..4-value `padding` shorthand list component-wise, clamping negative values.
pub(super) fn try_interp_padding_shorthand(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = super::units::LengthContext::default();
    let parse_four = |raw: &str| {
        let parts: Vec<Length> = raw
            .split_ascii_whitespace()
            .map(|tok| parse_interp_length("padding", tok, &ctx))
            .collect::<Option<_>>()?;
        match parts.as_slice() {
            [a] => Some([*a, *a, *a, *a]),
            [a, b] => Some([*a, *b, *a, *b]),
            [a, b, c] => Some([*a, *b, *c, *b]),
            [a, b, c, d] => Some([*a, *b, *c, *d]),
            _ => None,
        }
    };
    let (a, b) = (parse_four(from)?, parse_four(to)?);
    let sides: [String; 4] = std::array::from_fn(|i| {
        let mid = match super::keyframes_interp::interpolate_length(a[i], b[i], t) {
            Length::Px(px) => Length::Px(px.max(0.0)),
            Length::Percent(pct) => Length::Percent(pct.max(0.0)),
            other => other,
        };
        fmt_len(mid)
    });
    let [top, right, bottom, left] = sides;
    Some(if top == right && right == bottom && bottom == left {
        top
    } else if top == bottom && right == left {
        format!("{top} {right}")
    } else if right == left {
        format!("{top} {right} {bottom}")
    } else {
        format!("{top} {right} {bottom} {left}")
    })
}

fn fmt_display(d: Display) -> &'static str {
    match d {
        Display::None => "none",
        Display::Block => "block",
        Display::Inline => "inline",
        Display::Flex => "flex",
        Display::Grid => "grid",
        Display::Table => "table",
        Display::TableRow => "table-row",
        Display::TableCell => "table-cell",
        Display::Contents => "contents",
        Display::FlowRoot => "flow-root",
    }
}
