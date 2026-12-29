//! Remaining standard CSS properties from the Chrome property ledger (Wave 5).

use super::property_table_data::{PropertyMeta, PropertyValueKind as K};

const fn prop(
    name: &'static str,
    inherited: bool,
    initial_value: &'static str,
    is_shorthand: bool,
    kind: K,
) -> PropertyMeta {
    PropertyMeta {
        name,
        inherited,
        initial_value,
        is_shorthand,
        kind,
    }
}

/// Sorted supplementary table of standard CSS properties complementing `PROPERTY_TABLE`.
///
/// Entries MUST remain strictly sorted in ASCII lexicographical order by `name`
/// for binary search lookup.
pub const PROPERTY_TABLE_WAVE5: &[PropertyMeta] = &[
    prop("anchor-name", false, "none", false, K::Wave4),
    prop("anchor-scope", false, "none", false, K::Wave4),
    prop("animation-trigger", false, "none", false, K::Wave4),
    prop("app-region", false, "none", false, K::Wave4),
    prop("baseline-shift", false, "0px", false, K::Wave4),
    prop("border-block", false, "none", true, K::Wave4),
    prop("border-block-color", false, "currentcolor", true, K::Wave4),
    prop("border-block-end", false, "none", true, K::Wave4),
    prop(
        "border-block-end-color",
        false,
        "currentcolor",
        false,
        K::Wave4,
    ),
    prop("border-block-end-style", false, "none", false, K::Wave4),
    prop("border-block-end-width", false, "medium", false, K::Wave4),
    prop("border-block-start", false, "none", true, K::Wave4),
    prop(
        "border-block-start-color",
        false,
        "currentcolor",
        false,
        K::Wave4,
    ),
    prop("border-block-start-style", false, "none", false, K::Wave4),
    prop("border-block-start-width", false, "medium", false, K::Wave4),
    prop("border-block-style", false, "none", true, K::Wave4),
    prop("border-block-width", false, "medium", true, K::Wave4),
    prop("border-inline", false, "none", true, K::Wave4),
    prop("border-inline-color", false, "currentcolor", true, K::Wave4),
    prop("border-inline-end", false, "none", true, K::Wave4),
    prop(
        "border-inline-end-color",
        false,
        "currentcolor",
        false,
        K::Wave4,
    ),
    prop("border-inline-end-style", false, "none", false, K::Wave4),
    prop("border-inline-end-width", false, "medium", false, K::Wave4),
    prop("border-inline-start", false, "none", true, K::Wave4),
    prop(
        "border-inline-start-color",
        false,
        "currentcolor",
        false,
        K::Wave4,
    ),
    prop("border-inline-start-style", false, "none", false, K::Wave4),
    prop(
        "border-inline-start-width",
        false,
        "medium",
        false,
        K::Wave4,
    ),
    prop("border-inline-style", false, "none", true, K::Wave4),
    prop("border-inline-width", false, "medium", true, K::Wave4),
    prop("border-shape", false, "none", false, K::Wave4),
    prop("box-decoration-break", false, "slice", false, K::Wave4),
    prop("break-after", false, "auto", false, K::Wave4),
    prop("break-before", false, "auto", false, K::Wave4),
    prop("break-inside", false, "auto", false, K::Wave4),
    prop("buffered-rendering", false, "auto", false, K::Wave4),
    prop("caret-animation", true, "auto", false, K::Wave4),
    prop("caret-shape", true, "auto", false, K::Wave4),
    prop("clip-rule", true, "nonzero", false, K::Wave4),
    prop("color-interpolation", true, "srgb", false, K::Wave4),
    prop("color-rendering", true, "auto", false, K::Wave4),
    prop("column-height", false, "auto", false, K::Wave4),
    prop("column-rule-break", false, "normal", false, K::Wave4),
    prop("column-rule-inset", false, "0px", true, K::Wave4),
    prop("column-rule-inset-cap", false, "0px", true, K::Wave4),
    prop("column-rule-inset-cap-end", false, "0px", false, K::Wave4),
    prop("column-rule-inset-cap-start", false, "0px", false, K::Wave4),
    prop("column-rule-inset-end", false, "0px", false, K::Wave4),
    prop("column-rule-inset-junction", false, "0px", true, K::Wave4),
    prop(
        "column-rule-inset-junction-end",
        false,
        "0px",
        false,
        K::Wave4,
    ),
    prop(
        "column-rule-inset-junction-start",
        false,
        "0px",
        false,
        K::Wave4,
    ),
    prop("column-rule-inset-start", false, "0px", false, K::Wave4),
    prop(
        "column-rule-visibility-items",
        false,
        "all",
        false,
        K::Wave4,
    ),
    prop("column-wrap", false, "nowrap", false, K::Wave4),
    prop(
        "contain-intrinsic-block-size",
        false,
        "none",
        false,
        K::Wave4,
    ),
    prop("contain-intrinsic-height", false, "none", false, K::Wave4),
    prop(
        "contain-intrinsic-inline-size",
        false,
        "none",
        false,
        K::Wave4,
    ),
    prop("contain-intrinsic-size", false, "none", true, K::Wave4),
    prop("contain-intrinsic-width", false, "none", false, K::Wave4),
    prop("corner-block-end-shape", false, "round", true, K::Wave4),
    prop("corner-block-start-shape", false, "round", true, K::Wave4),
    prop("corner-bottom-left-shape", false, "round", false, K::Wave4),
    prop("corner-bottom-right-shape", false, "round", false, K::Wave4),
    prop("corner-bottom-shape", false, "round", true, K::Wave4),
    prop("corner-end-end-shape", false, "round", false, K::Wave4),
    prop("corner-end-start-shape", false, "round", false, K::Wave4),
    prop("corner-inline-end-shape", false, "round", true, K::Wave4),
    prop("corner-inline-start-shape", false, "round", true, K::Wave4),
    prop("corner-left-shape", false, "round", true, K::Wave4),
    prop("corner-right-shape", false, "round", true, K::Wave4),
    prop("corner-shape", false, "round", true, K::Wave4),
    prop("corner-start-end-shape", false, "round", false, K::Wave4),
    prop("corner-start-start-shape", false, "round", false, K::Wave4),
    prop("corner-top-left-shape", false, "round", false, K::Wave4),
    prop("corner-top-right-shape", false, "round", false, K::Wave4),
    prop("corner-top-shape", false, "round", true, K::Wave4),
    prop("cx", false, "0px", false, K::Wave4),
    prop("cy", false, "0px", false, K::Wave4),
    prop("d", false, "none", false, K::Wave4),
    prop("dynamic-range-limit", true, "no-limit", false, K::Wave4),
    prop("field-sizing", false, "fixed", false, K::Wave4),
    prop("fill", true, "rgb(0, 0, 0)", false, K::Wave4),
    prop("fill-opacity", true, "1", false, K::Wave4),
    prop("fill-rule", true, "nonzero", false, K::Wave4),
    prop("flex-line-count", false, "none", false, K::Wave4),
    prop("flood-opacity", false, "1", false, K::Wave4),
    prop("font-language-override", true, "normal", false, K::Wave4),
    prop("font-size-adjust", true, "none", false, K::Wave4),
    prop("font-variant-alternates", true, "normal", false, K::Wave4),
    prop("font-variant-emoji", true, "normal", false, K::Wave4),
    prop("font-variation-settings", true, "normal", false, K::Wave4),
    prop("font-width", true, "normal", false, K::Wave4),
    prop("forced-color-adjust", true, "auto", false, K::Wave4),
    prop("frame-sizing", false, "auto", false, K::Wave4),
    prop("grid", false, "none", true, K::Wave4),
    prop("grid-template", false, "none", true, K::Wave4),
    prop("interest-delay", false, "normal", true, K::Wave4),
    prop("interest-delay-end", false, "normal", false, K::Wave4),
    prop("interest-delay-start", false, "normal", false, K::Wave4),
    prop("interpolate-size", true, "numeric-only", false, K::Wave4),
    prop("marker", true, "none", true, K::Wave4),
    prop("marker-end", true, "none", false, K::Wave4),
    prop("marker-mid", true, "none", false, K::Wave4),
    prop("marker-start", true, "none", false, K::Wave4),
    prop("mask-type", false, "luminance", false, K::Wave4),
    prop("math-depth", true, "0", false, K::Wave4),
    prop("math-shift", true, "normal", false, K::Wave4),
    prop("math-style", true, "normal", false, K::Wave4),
    prop("object-view-box", false, "none", false, K::Wave4),
    prop("overflow-clip-margin", false, "0px", false, K::Wave4),
    prop("overlay", false, "none", false, K::Wave4),
    prop("overscroll-behavior-block", false, "auto", false, K::Wave4),
    prop("overscroll-behavior-inline", false, "auto", false, K::Wave4),
    prop("page", false, "auto", false, K::Wave4),
    prop("page-break-after", false, "auto", false, K::Wave4),
    prop("page-break-before", false, "auto", false, K::Wave4),
    prop("page-break-inside", false, "auto", false, K::Wave4),
    prop("page-margin-safety", false, "auto", false, K::Wave4),
    prop("page-orientation", false, "upright", false, K::Wave4),
    prop("paint-order", true, "normal", false, K::Wave4),
    prop("perspective", false, "none", false, K::Wave4),
    prop("position-anchor", false, "none", false, K::Wave4),
    prop("position-area", false, "none", false, K::Wave4),
    prop("position-try", false, "none", true, K::Wave4),
    prop("position-try-fallbacks", false, "none", false, K::Wave4),
    prop("position-try-order", false, "normal", false, K::Wave4),
    prop(
        "position-visibility",
        false,
        "anchors-visible",
        false,
        K::Wave4,
    ),
    prop("print-color-adjust", true, "economy", false, K::Wave4),
    prop("r", false, "0px", false, K::Wave4),
    prop("reading-flow", false, "normal", false, K::Wave4),
    prop("row-rule", false, "none", true, K::Wave4),
    prop("row-rule-break", false, "normal", false, K::Wave4),
    prop("row-rule-color", false, "currentcolor", false, K::Wave4),
    prop("row-rule-inset", false, "0px", true, K::Wave4),
    prop("row-rule-inset-cap", false, "0px", true, K::Wave4),
    prop("row-rule-inset-cap-end", false, "0px", false, K::Wave4),
    prop("row-rule-inset-cap-start", false, "0px", false, K::Wave4),
    prop("row-rule-inset-end", false, "0px", false, K::Wave4),
    prop("row-rule-inset-junction", false, "0px", true, K::Wave4),
    prop("row-rule-inset-junction-end", false, "0px", false, K::Wave4),
    prop(
        "row-rule-inset-junction-start",
        false,
        "0px",
        false,
        K::Wave4,
    ),
    prop("row-rule-inset-start", false, "0px", false, K::Wave4),
    prop("row-rule-style", false, "none", false, K::Wave4),
    prop("row-rule-visibility-items", false, "all", false, K::Wave4),
    prop("row-rule-width", false, "medium", false, K::Wave4),
    prop("ruby-align", true, "space-around", false, K::Wave4),
    prop("ruby-overhang", true, "auto", false, K::Wave4),
    prop("ruby-position", true, "over", false, K::Wave4),
    prop("rule", false, "none", true, K::Wave4),
    prop("rule-break", false, "normal", true, K::Wave4),
    prop("rule-color", false, "currentcolor", true, K::Wave4),
    prop("rule-inset", false, "0px", true, K::Wave4),
    prop("rule-inset-cap", false, "0px", true, K::Wave4),
    prop("rule-inset-end", false, "0px", true, K::Wave4),
    prop("rule-inset-junction", false, "0px", true, K::Wave4),
    prop("rule-inset-start", false, "0px", true, K::Wave4),
    prop("rule-overlap", false, "row-over-column", false, K::Wave4),
    prop("rule-style", false, "none", true, K::Wave4),
    prop("rule-visibility-items", false, "all", true, K::Wave4),
    prop("rule-width", false, "medium", true, K::Wave4),
    prop("rx", false, "auto", false, K::Wave4),
    prop("ry", false, "auto", false, K::Wave4),
    prop("scale", false, "none", false, K::Wave4),
    prop("scroll-axis-lock", false, "none", false, K::Wave4),
    prop("scroll-initial-target", false, "none", false, K::Wave4),
    prop("scroll-marker-group", false, "none", false, K::Wave4),
    prop("scroll-target-group", false, "none", false, K::Wave4),
    prop("scroll-timeline", false, "none", true, K::Wave4),
    prop("scroll-timeline-axis", false, "block", false, K::Wave4),
    prop("scroll-timeline-name", false, "none", false, K::Wave4),
    prop("scrollbar-color", true, "auto", false, K::Wave4),
    prop("scrollbar-gutter", false, "auto", false, K::Wave4),
    prop("scrollbar-width", false, "auto", false, K::Wave4),
    prop("shape-image-threshold", false, "0", false, K::Wave4),
    prop("shape-margin", false, "0px", false, K::Wave4),
    prop("shape-outside", false, "none", false, K::Wave4),
    prop("shape-rendering", true, "auto", false, K::Wave4),
    prop("size", false, "auto", false, K::Wave4),
    prop("speak", true, "normal", false, K::Wave4),
    prop("stop-color", false, "rgb(0, 0, 0)", false, K::Wave4),
    prop("stop-opacity", false, "1", false, K::Wave4),
    prop("stroke", true, "none", false, K::Wave4),
    prop("stroke-dasharray", true, "none", false, K::Wave4),
    prop("stroke-dashoffset", true, "0px", false, K::Wave4),
    prop("stroke-linecap", true, "butt", false, K::Wave4),
    prop("stroke-linejoin", true, "miter", false, K::Wave4),
    prop("stroke-miterlimit", true, "4", false, K::Wave4),
    prop("stroke-opacity", true, "1", false, K::Wave4),
    prop("stroke-width", true, "1px", false, K::Wave4),
    prop("text-anchor", true, "start", false, K::Wave4),
    prop("text-autospace", true, "normal", false, K::Wave4),
    prop("text-combine-upright", true, "none", false, K::Wave4),
    prop("text-decoration-inset", false, "0px", false, K::Wave4),
    prop("text-decoration-skip-ink", true, "auto", false, K::Wave4),
    prop("text-emphasis", true, "none", true, K::Wave4),
    prop("text-emphasis-color", true, "currentcolor", false, K::Wave4),
    prop("text-fit", false, "none", false, K::Wave4),
    prop("text-justify", true, "auto", false, K::Wave4),
    prop("text-orientation", true, "mixed", false, K::Wave4),
    prop("text-size-adjust", true, "auto", false, K::Wave4),
    prop("text-spacing-trim", true, "normal", false, K::Wave4),
    prop("text-wrap", true, "wrap", true, K::Wave4),
    prop("text-wrap-mode", true, "wrap", false, K::Wave4),
    prop("text-wrap-style", true, "auto", false, K::Wave4),
    prop("timeline-scope", false, "none", false, K::Wave4),
    prop("timeline-trigger", false, "none", true, K::Wave4),
    prop(
        "timeline-trigger-activation-range",
        false,
        "normal",
        true,
        K::Wave4,
    ),
    prop(
        "timeline-trigger-activation-range-end",
        false,
        "normal",
        false,
        K::Wave4,
    ),
    prop(
        "timeline-trigger-activation-range-start",
        false,
        "normal",
        false,
        K::Wave4,
    ),
    prop(
        "timeline-trigger-active-range",
        false,
        "auto",
        true,
        K::Wave4,
    ),
    prop(
        "timeline-trigger-active-range-end",
        false,
        "auto",
        false,
        K::Wave4,
    ),
    prop(
        "timeline-trigger-active-range-start",
        false,
        "auto",
        false,
        K::Wave4,
    ),
    prop("timeline-trigger-name", false, "none", false, K::Wave4),
    prop("timeline-trigger-source", false, "auto", false, K::Wave4),
    prop("transform-box", false, "view-box", false, K::Wave4),
    prop("translate", false, "none", false, K::Wave4),
    prop("trigger-scope", false, "none", false, K::Wave4),
    prop("vector-effect", false, "none", false, K::Wave4),
    prop("view-timeline", false, "none", true, K::Wave4),
    prop("view-timeline-axis", false, "block", false, K::Wave4),
    prop("view-timeline-inset", false, "auto", false, K::Wave4),
    prop("view-timeline-name", false, "none", false, K::Wave4),
    prop("view-transition-class", false, "none", false, K::Wave4),
    prop("view-transition-group", false, "normal", false, K::Wave4),
    prop("view-transition-scope", false, "none", false, K::Wave4),
    prop("white-space-collapse", true, "collapse", false, K::Wave4),
    prop("window-drag", false, "none", false, K::Wave4),
    prop("x", false, "0px", false, K::Wave4),
    prop("y", false, "0px", false, K::Wave4),
];

/// Validate and canonically serialize a CSS Fonts 4 `palette-mix()` value.
#[must_use]
pub(crate) fn canonicalize_palette_mix(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() < 13
        || !trimmed
            .get(..12)
            .is_some_and(|p| p.eq_ignore_ascii_case("palette-mix("))
        || !trimmed.ends_with(')')
    {
        return None;
    }
    let inner = trimmed.get(12..trimmed.len() - 1)?.trim();
    let parts = super::values::split_top_level_commas(inner);
    if parts.is_empty() {
        return None;
    }
    let (method_prefix, comp_parts) = if starts_with_in_method(parts[0]) {
        if parts.len() < 2 {
            return None;
        }
        (parse_palette_mix_method(parts[0])?, &parts[1..])
    } else {
        (None, parts.as_slice())
    };
    let mut items = Vec::with_capacity(comp_parts.len());
    for part in comp_parts {
        items.push(parse_palette_mix_component(part)?);
    }
    let formatted_comps = format_palette_mix_components(&mut items);
    match method_prefix {
        Some(m) => Some(format!("palette-mix({m}, {formatted_comps})")),
        None => Some(format!("palette-mix({formatted_comps})")),
    }
}

fn starts_with_in_method(seg: &str) -> bool {
    let t = seg.trim_start();
    t.get(..2).is_some_and(|k| k.eq_ignore_ascii_case("in"))
        && t.as_bytes().get(2).is_some_and(u8::is_ascii_whitespace)
}

fn parse_palette_mix_method(seg: &str) -> Option<Option<String>> {
    let toks = super::flex_grid::split_top_level_whitespace(seg.trim());
    if toks.len() < 2 || !toks[0].eq_ignore_ascii_case("in") {
        return None;
    }
    let raw_space = toks[1].to_ascii_lowercase();
    let (space, is_polar) = match raw_space.as_str() {
        "oklab" => ("oklab", false),
        "srgb" => ("srgb", false),
        "srgb-linear" => ("srgb-linear", false),
        "display-p3" => ("display-p3", false),
        "display-p3-linear" => ("display-p3-linear", false),
        "a98-rgb" => ("a98-rgb", false),
        "prophoto-rgb" => ("prophoto-rgb", false),
        "rec2020" => ("rec2020", false),
        "lab" => ("lab", false),
        "xyz" | "xyz-d65" => ("xyz-d65", false),
        "xyz-d50" => ("xyz-d50", false),
        "hsl" => ("hsl", true),
        "hwb" => ("hwb", true),
        "lch" => ("lch", true),
        "oklch" => ("oklch", true),
        _ => return None,
    };
    let hue_suffix = match toks.len() {
        2 => None,
        4 if is_polar && toks[3].eq_ignore_ascii_case("hue") => {
            match toks[2].to_ascii_lowercase().as_str() {
                "shorter" => None,
                "longer" => Some("longer hue"),
                "increasing" => Some("increasing hue"),
                "decreasing" => Some("decreasing hue"),
                _ => return None,
            }
        }
        _ => return None,
    };
    if space == "oklab" && hue_suffix.is_none() {
        return Some(None);
    }
    match hue_suffix {
        Some(h) => Some(Some(format!("in {space} {h}"))),
        None => Some(Some(format!("in {space}"))),
    }
}

enum PalettePct {
    Literal(f64),
    Calc(String),
}

fn parse_palette_pct(tok: &str) -> Option<PalettePct> {
    let t = tok.trim();
    if t.len() > 5
        && t.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("calc("))
        && t.ends_with(')')
    {
        return Some(PalettePct::Calc(t.to_owned()));
    }
    let num = t.strip_suffix('%')?.trim().parse::<f64>().ok()?;
    (num.is_finite() && (0.0..=100.0).contains(&num)).then_some(PalettePct::Literal(num))
}

fn parse_palette_name(tok: &str) -> Option<String> {
    let t = tok.trim();
    let lower = t.to_ascii_lowercase();
    if matches!(lower.as_str(), "normal" | "light" | "dark") {
        return Some(lower);
    }
    if t.starts_with("--") && t.len() > 2 {
        return Some(t.to_owned());
    }
    if lower.starts_with("palette-mix(") {
        return canonicalize_palette_mix(t);
    }
    None
}

fn parse_palette_mix_component(seg: &str) -> Option<(String, Option<PalettePct>)> {
    let toks = super::flex_grid::split_top_level_whitespace(seg.trim());
    match toks.as_slice() {
        [only] => Some((parse_palette_name(only)?, None)),
        [a, b] => {
            if let Some(p) = parse_palette_pct(b) {
                Some((parse_palette_name(a)?, Some(p)))
            } else if let Some(p) = parse_palette_pct(a) {
                Some((parse_palette_name(b)?, Some(p)))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn format_palette_mix_components(items: &mut [(String, Option<PalettePct>)]) -> String {
    if items.len() == 1 {
        if matches!(items[0].1, Some(PalettePct::Literal(v)) if (v - 100.0).abs() < 1e-9) {
            items[0].1 = None;
        }
    } else if items.len() == 2 {
        let p0 = &items[0].1;
        let p1 = &items[1].1;
        match (p0, p1) {
            (Some(PalettePct::Literal(a)), Some(PalettePct::Literal(b)))
                if (*a - 50.0).abs() < 1e-9 && (*b - 50.0).abs() < 1e-9 =>
            {
                items[0].1 = None;
                items[1].1 = None;
            }
            (Some(PalettePct::Literal(a)), None) if (*a - 50.0).abs() < 1e-9 => {
                items[0].1 = None;
            }
            (None, Some(PalettePct::Literal(b))) if (*b - 50.0).abs() < 1e-9 => {
                items[1].1 = None;
            }
            (Some(PalettePct::Literal(a)), None) => {
                items[1].1 = Some(PalettePct::Literal((100.0 - a).max(0.0)));
            }
            (None, Some(PalettePct::Literal(b))) => {
                items[0].1 = Some(PalettePct::Literal((100.0 - b).max(0.0)));
            }
            _ => {}
        }
    } else {
        let has_calc = items
            .iter()
            .any(|(_, p)| matches!(p, Some(PalettePct::Calc(_))));
        let missing = items.iter().filter(|(_, p)| p.is_none()).count();
        if !has_calc && missing > 0 && missing < items.len() {
            let sum: f64 = items
                .iter()
                .filter_map(|(_, p)| match p {
                    Some(PalettePct::Literal(v)) => Some(*v),
                    _ => None,
                })
                .sum();
            let fill = ((100.0 - sum).max(0.0)) / (missing as f64);
            for (_, p) in items.iter_mut() {
                if p.is_none() {
                    *p = Some(PalettePct::Literal(fill));
                }
            }
        }
    }
    items
        .iter()
        .map(|(name, pct)| match pct {
            None => name.clone(),
            Some(PalettePct::Calc(c)) => format!("{name} {c}"),
            Some(PalettePct::Literal(v)) => {
                let s = if (v - v.round()).abs() < 1e-9 {
                    format!("{}", v.round() as i64)
                } else {
                    format!("{v:.6}")
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_owned()
                };
                format!("{name} {s}%")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn is_valid_clip(lower: &str, ctx: &super::units::LengthContext) -> bool {
    if lower == "auto" {
        return true;
    }
    let Some(inner) = lower
        .strip_prefix("rect(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    let parts: Vec<&str> = if inner.contains(',') {
        super::values::split_top_level_commas(inner)
    } else {
        super::flex_grid::split_top_level_whitespace(inner)
    };
    parts.len() == 4
        && parts
            .into_iter()
            .all(|p| super::units::parse_length_percentage(p.trim(), ctx).is_some())
}

pub(super) fn is_valid_timing_function_list_ext(raw: &str) -> bool {
    let parts = super::values::split_top_level_commas(raw.trim());
    !parts.is_empty()
        && parts.into_iter().all(|part| {
            let item = part.trim();
            if super::transitions::TimingFunction::parse(item).is_some() {
                return true;
            }
            let lower = item.to_ascii_lowercase();
            let Some(inner) = lower
                .strip_prefix("linear(")
                .and_then(|s| s.strip_suffix(')'))
            else {
                return false;
            };
            let stops = super::values::split_top_level_commas(inner.trim());
            stops.len() >= 2 && stops.into_iter().all(is_valid_linear_easing_stop)
        })
}

fn is_valid_linear_easing_stop(raw: &str) -> bool {
    let tokens: Vec<&str> = raw.split_ascii_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 3 || super::units::parse_number(tokens[0]).is_none() {
        return false;
    }
    tokens[1..].iter().all(|tok| {
        tok.strip_suffix('%')
            .is_some_and(|n| super::units::parse_number(n).is_some())
    })
}

/// Validate Wave 7 CSS properties (`transform-box`, `caret-shape`, `perspective`).
pub(super) fn validate_wave7_property(name: &str, lower: &str) -> bool {
    match name {
        "transform-box" => matches!(
            lower,
            "content-box" | "border-box" | "fill-box" | "stroke-box" | "view-box"
        ),
        "scrollbar-width" => matches!(lower, "auto" | "thin" | "none"),
        "scrollbar-gutter" => matches!(
            lower,
            "auto" | "stable" | "stable both-edges" | "both-edges stable"
        ),
        "scrollbar-color" => super::scroll_bar_style::is_valid_scrollbar_color(lower),
        "caret-shape" => matches!(lower, "auto" | "bar" | "block" | "underscore"),
        "font-size-adjust" => {
            matches!(lower, "none" | "from-font") || super::units::parse_number(lower).is_some()
        }
        "font-width" => {
            super::ua_defaults::parse_font_stretch(lower).is_some()
                || super::units::parse_scaled_calc_value(
                    lower,
                    "%",
                    &super::units::LengthContext::default(),
                )
                .is_some()
        }
        "font-variation-settings" => {
            lower == "normal"
                || super::units::format_font_tag_calc_list(
                    lower,
                    &super::units::LengthContext::default(),
                )
                .is_some()
        }
        "font-variant-alternates" => {
            lower == "normal"
                || super::calc_size::resolve_font_variant_alternates_ident(
                    lower,
                    &super::units::LengthContext::default(),
                )
                .is_some()
        }
        "baseline-shift" => {
            matches!(lower, "sub" | "super" | "top" | "center" | "bottom")
                || super::units::parse_length_percentage(
                    lower,
                    &super::units::LengthContext::default(),
                )
                .is_some_and(|l| !matches!(l, super::types::Length::Auto))
        }
        "flood-opacity" => {
            super::units::parse_number(lower.strip_suffix('%').unwrap_or(lower)).is_some()
        }
        "perspective" => {
            lower == "none"
                || (!lower.starts_with('-')
                    && !lower.ends_with('%')
                    && super::units::parse_length_percentage(
                        lower,
                        &super::units::LengthContext::default(),
                    )
                    .is_some())
        }
        _ => false,
    }
}

/// Validate `font-variant-ligatures`, rejecting duplicates and mutually exclusive pairs.
pub(super) fn is_valid_font_variant_ligatures(lower: &str) -> bool {
    if matches!(lower, "normal" | "none") {
        return true;
    }
    let parts = super::flex_grid::split_top_level_whitespace(lower);
    if parts.is_empty() {
        return false;
    }
    let mut seen: u8 = 0;
    for part in parts {
        let bit = match part {
            "common-ligatures" | "no-common-ligatures" => 1 << 0,
            "discretionary-ligatures" | "no-discretionary-ligatures" => 1 << 1,
            "historical-ligatures" | "no-historical-ligatures" => 1 << 2,
            "contextual" | "no-contextual" => 1 << 3,
            _ => return false,
        };
        if seen & bit != 0 {
            return false;
        }
        seen |= bit;
    }
    true
}

pub(super) fn is_valid_rotate(lower: &str) -> bool {
    if lower == "none" {
        return true;
    }
    let parts = super::flex_grid::split_top_level_whitespace(lower);
    match parts.as_slice() {
        [ang] => super::background_props_parse::parse_angle_deg(ang).is_some(),
        [axis, ang] => {
            matches!(*axis, "x" | "y" | "z")
                && super::background_props_parse::parse_angle_deg(ang).is_some()
        }
        [x, y, z, ang] => {
            super::units::parse_number(x).is_some()
                && super::units::parse_number(y).is_some()
                && super::units::parse_number(z).is_some()
                && super::background_props_parse::parse_angle_deg(ang).is_some()
        }
        _ => false,
    }
}

pub(super) fn is_valid_time_list(lower: &str, allow_negative: bool, allow_auto: bool) -> bool {
    super::values::split_top_level_commas(lower)
        .into_iter()
        .all(|i| {
            (allow_auto && i.trim() == "auto")
                || parse_time_ms(i.trim()).is_some_and(|ms| allow_negative || ms >= 0.0)
        })
}

pub(super) fn is_valid_fill_mode_list(lower: &str) -> bool {
    super::values::split_top_level_commas(lower)
        .into_iter()
        .all(|item| matches!(item.trim(), "none" | "forwards" | "backwards" | "both"))
}

pub(super) fn parse_time_ms(value: &str) -> Option<f32> {
    if let Some(ms) = value.strip_suffix("ms") {
        let n = ms.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(n);
    }
    if let Some(secs) = value.strip_suffix('s') {
        let n = secs.trim().parse::<f32>().ok()?;
        let ms = n * 1000.0;
        return ms.is_finite().then_some(ms);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_font_variant_ligatures_mutual_exclusion() {
        assert!(is_valid_font_variant_ligatures("normal"));
        assert!(is_valid_font_variant_ligatures("none"));
        assert!(is_valid_font_variant_ligatures(
            "common-ligatures no-discretionary-ligatures historical-ligatures no-contextual"
        ));
        assert!(!is_valid_font_variant_ligatures("none normal"));
        assert!(!is_valid_font_variant_ligatures("normal common-ligatures"));
        assert!(!is_valid_font_variant_ligatures(
            "common-ligatures no-common-ligatures"
        ));
        assert!(!is_valid_font_variant_ligatures(
            "common-ligatures common-ligatures"
        ));
        assert!(!is_valid_font_variant_ligatures(
            "discretionary-ligatures no-discretionary-ligatures"
        ));
        assert!(!is_valid_font_variant_ligatures(
            "historical-ligatures no-historical-ligatures"
        ));
        assert!(!is_valid_font_variant_ligatures("contextual no-contextual"));
        assert!(!is_valid_font_variant_ligatures("25px"));
    }

    #[test]
    fn validates_linear_easing_timing_function_stops() {
        assert!(is_valid_timing_function_list_ext(
            "linear(0 0%, 0.5 50%, 1 100%)"
        ));
        assert!(is_valid_timing_function_list_ext(
            "linear(0 0%, 10 10%, 10 50%, 25.4 75%, 100 100%)"
        ));
        assert!(is_valid_timing_function_list_ext("linear(0 0%, 1 100%)"));
        assert!(!is_valid_timing_function_list_ext("linear(0 0%)"));
        assert!(is_valid_timing_function_list_ext("linear, ease, linear"));
    }
}
