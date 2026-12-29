//! Interpolation of padding shorthands, and lookups of transition values.

/// Interpolate a 1..2-value logical padding shorthand (`padding-inline` / `padding-block`).
pub(super) fn try_interp_pair_padding(from: &str, to: &str, t: f32) -> Option<String> {
    use super::anim_eval_props::{fmt_len, parse_interp_length};
    use super::types::Length;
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
    use super::anim_eval_props::{fmt_len, parse_interp_length};
    use super::types::Length;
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

pub(super) fn fmt_display(d: super::types::Display) -> &'static str {
    use super::types::Display;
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

pub(super) fn stretch_size_override(
    style: &super::types::ComputedStyle,
    prop: &str,
) -> Option<&'static str> {
    let bit = match super::anim_eval_props::logical_to_physical_sizing(style, prop) {
        "min-width" => 1u8 << 0,
        "max-width" => 1u8 << 1,
        "min-height" => 1u8 << 2,
        "max-height" => 1u8 << 3,
        _ => return None,
    };
    (style.stretch_size_flags & bit != 0).then_some("stretch")
}

pub(super) fn is_discrete_prop(prop: &str) -> bool {
    matches!(
        prop,
        "display"
            | "visibility"
            | "position"
            | "text-decoration-line"
            | "text-decoration-style"
            | "text-emphasis-position"
            | "text-emphasis-style"
            | "text-underline-position"
            | "background-image"
            | "list-style-image"
            | "border-collapse"
            | "alignment-baseline"
            | "baseline-source"
            | "dominant-baseline"
            | "color-interpolation-filters"
            | "overlay"
    )
}
