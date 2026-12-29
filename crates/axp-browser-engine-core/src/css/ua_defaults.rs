//! User-agent default element styles, font descriptors, and HTML `dir` resolution.

use crate::dom::NodeSlot;
use crate::text_shaping::TextDirection;

use super::border_props::{BorderSide, BorderSideStyle, BorderSides};
use super::parser::parse_size;
use super::text_props::{TextAlign, TextDecoration, TextDecorationLine};
use super::types::{
    BoxEdges, Color, ComputedStyle, Display, Length, MarginAuto, Overflow, Position, WhiteSpace,
};
use super::units::LengthContext;

const CANVAS: Color = Color {
    r: 255,
    g: 255,
    b: 255,
    a: 255,
};
const CANVAS_TEXT: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

const LINK_COLOR: Color = Color {
    r: 0,
    g: 0,
    b: 238,
    a: 255,
};

const HR_BORDER: Color = Color {
    r: 128,
    g: 128,
    b: 128,
    a: 255,
};
const FIELDSET_BORDER: Color = Color {
    r: 192,
    g: 192,
    b: 192,
    a: 255,
};
const CONTROL_BORDER: Color = Color {
    r: 118,
    g: 118,
    b: 118,
    a: 255,
};
const BUTTON_BG: Color = Color {
    r: 239,
    g: 239,
    b: 239,
    a: 255,
};
const CONTROL_BG: Color = Color {
    r: 255,
    g: 255,
    b: 255,
    a: 255,
};
const DISABLED_CONTROL_COLOR: Color = Color {
    r: 16,
    g: 16,
    b: 16,
    a: 77,
};

struct UaBoxDefaults {
    margin: BoxEdges,
    padding: BoxEdges,
    border_width: f32,
    border_color: Option<Color>,
    background: Option<Color>,
}

impl UaBoxDefaults {
    const ZERO: Self = Self {
        margin: edges(0.0, 0.0, 0.0, 0.0),
        padding: edges(0.0, 0.0, 0.0, 0.0),
        border_width: 0.0,
        border_color: None,
        background: None,
    };
}

const fn edges(top: f32, right: f32, bottom: f32, left: f32) -> BoxEdges {
    BoxEdges {
        top,
        right,
        bottom,
        left,
    }
}

const fn margin_block(vertical: f32) -> BoxEdges {
    edges(vertical, 0.0, vertical, 0.0)
}

const fn inline_start_edges(start: f32, is_rtl: bool) -> BoxEdges {
    if is_rtl {
        edges(0.0, start, 0.0, 0.0)
    } else {
        edges(0.0, 0.0, 0.0, start)
    }
}

pub(super) fn parse_font_weight(raw_val: &str) -> Option<u16> {
    let value = raw_val.trim();
    if value.eq_ignore_ascii_case("bold") || value.eq_ignore_ascii_case("bolder") {
        return Some(700);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(400);
    }
    if value.eq_ignore_ascii_case("lighter") {
        return Some(300);
    }
    value
        .parse::<u16>()
        .ok()
        .filter(|weight| (1..=1000).contains(weight))
}

pub(super) fn parse_font_style(raw_val: &str) -> Option<bool> {
    let value = raw_val.split_ascii_whitespace().next()?;
    if value.eq_ignore_ascii_case("italic") || value.eq_ignore_ascii_case("oblique") {
        return Some(true);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(false);
    }
    None
}

pub(super) fn parse_font_stretch(raw_val: &str) -> Option<f32> {
    let tok = raw_val.trim();
    let lower = tok.to_ascii_lowercase();
    let pct = match lower.as_str() {
        "ultra-condensed" => 50.0,
        "extra-condensed" => 62.5,
        "condensed" => 75.0,
        "semi-condensed" => 87.5,
        "normal" => 100.0,
        "semi-expanded" => 112.5,
        "expanded" => 125.0,
        "extra-expanded" => 150.0,
        "ultra-expanded" => 200.0,
        other => other.strip_suffix('%')?.trim().parse::<f32>().ok()?,
    };
    pct.is_finite().then_some(pct.clamp(50.0, 200.0))
}

/// Resolve a `font-size` value. `ctx.font_size` holds the parent font size.
pub(super) fn parse_font_size(raw_val: &str, ctx: &LengthContext) -> Option<f32> {
    let base = ctx.font_size;
    let px = match raw_val.trim().to_ascii_lowercase().as_str() {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        "xxx-large" => 48.0,
        "smaller" => base / 1.2,
        "larger" => base * 1.2,
        value => match parse_size(value, ctx)? {
            Length::Px(px) => px,
            Length::Percent(pct) => base * pct / 100.0,
            Length::Calc { px, pct } => base * pct / 100.0 + px,
            Length::Math(id) => super::calc_expr::eval_calc(id, base),
            Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_) => {
                return None;
            }
            other => other.resolve_viewport_px(ctx.viewport_width, ctx.viewport_height)?,
        },
    };
    px.is_finite().then_some(px.max(0.0))
}

pub(super) fn parse_html_dir_attr(slot: &NodeSlot) -> Option<Option<TextDirection>> {
    let dir = slot.attr("dir")?.trim();
    if dir.eq_ignore_ascii_case("rtl") {
        Some(Some(TextDirection::Rtl))
    } else if dir.eq_ignore_ascii_case("ltr") {
        Some(Some(TextDirection::Ltr))
    } else if dir.eq_ignore_ascii_case("auto") {
        Some(None)
    } else {
        None
    }
}

fn input_type_is(slot: &NodeSlot, types: &[&str]) -> bool {
    slot.attr("type")
        .is_some_and(|value| types.iter().any(|t| value.eq_ignore_ascii_case(t)))
}

/// Return `true` for elements whose HTML default style sets `box-sizing: border-box`.
fn is_border_box_by_default(tag: &str, slot: &NodeSlot) -> bool {
    match tag {
        "button" | "select" | "table" => true,
        "input" => input_type_is(
            slot,
            &[
                "button", "checkbox", "color", "radio", "reset", "search", "submit",
            ],
        ),
        _ => false,
    }
}

fn is_hidden_attr(slot: &NodeSlot) -> bool {
    slot.attr("hidden")
        .is_some_and(|val| !val.trim().eq_ignore_ascii_case("until-found"))
}

fn resolve_display(tag: &str, slot: &NodeSlot) -> Display {
    if is_hidden_attr(slot) {
        return Display::None;
    }
    match tag {
        "head" | "script" | "style" | "meta" | "link" | "title" | "noscript" | "template" => {
            Display::None
        }
        "slot" => Display::Contents,
        "dialog" => {
            if slot.attr("open").is_some() {
                Display::Block
            } else {
                Display::None
            }
        }
        "input" if input_type_is(slot, &["hidden"]) => Display::None,
        _ if slot.attr("popover").is_some() && !slot.popover_open => Display::None,
        "table" => Display::Table,
        "tr" => Display::TableRow,
        "td" | "th" => Display::TableCell,
        "span" | "a" | "br" | "em" | "strong" | "b" | "i" | "cite" | "var" | "dfn" | "code"
        | "kbd" | "samp" | "tt" | "label" | "small" | "big" | "sub" | "sup" | "q" | "input"
        | "button" | "textarea" | "select" | "img" | "svg" | "video" | "canvas" => Display::Inline,
        _ => Display::Block,
    }
}

fn resolve_font_size(tag: &str, parent_font_size: f32) -> f32 {
    match tag {
        "h1" => parent_font_size * 2.0,
        "h2" => parent_font_size * 1.5,
        "h3" => parent_font_size * 1.17,
        "h4" => parent_font_size,
        "h5" => parent_font_size * 0.83,
        "h6" => parent_font_size * 0.67,
        "small" | "sub" | "sup" => parent_font_size / 1.2,
        "big" => parent_font_size * 1.2,
        "button" | "input" | "select" | "textarea" => 13.333_333,
        _ => parent_font_size,
    }
}

fn resolve_font_family(tag: &str, parent_family: &Option<String>) -> Option<String> {
    match tag {
        "code" | "kbd" | "samp" | "tt" | "pre" | "xmp" | "plaintext" | "listing" | "textarea" => {
            Some("monospace".to_owned())
        }
        _ => parent_family.clone(),
    }
}

fn resolve_white_space(tag: &str, parent_white_space: WhiteSpace) -> WhiteSpace {
    match tag {
        "pre" | "xmp" | "plaintext" | "listing" => WhiteSpace::Pre,
        "textarea" => WhiteSpace::PreWrap,
        _ => parent_white_space,
    }
}

fn input_box_defaults(slot: &NodeSlot) -> UaBoxDefaults {
    if input_type_is(slot, &["hidden", "range", "file", "image"]) {
        return UaBoxDefaults::ZERO;
    }
    if input_type_is(slot, &["button", "submit", "reset"]) {
        return UaBoxDefaults {
            padding: edges(1.0, 6.0, 1.0, 6.0),
            border_width: 1.0,
            border_color: Some(CONTROL_BORDER),
            background: Some(BUTTON_BG),
            ..UaBoxDefaults::ZERO
        };
    }
    if input_type_is(slot, &["checkbox"]) {
        return UaBoxDefaults {
            margin: edges(3.0, 3.0, 3.0, 4.0),
            ..UaBoxDefaults::ZERO
        };
    }
    if input_type_is(slot, &["radio"]) {
        return UaBoxDefaults {
            margin: edges(3.0, 3.0, 0.0, 5.0),
            ..UaBoxDefaults::ZERO
        };
    }
    UaBoxDefaults {
        padding: edges(1.0, 2.0, 1.0, 2.0),
        border_width: 1.0,
        border_color: Some(CONTROL_BORDER),
        background: Some(CONTROL_BG),
        ..UaBoxDefaults::ZERO
    }
}

fn heading_margin_em(tag: &str) -> Option<f32> {
    match tag {
        "h1" => Some(0.67),
        "h2" => Some(0.83),
        "h3" => Some(1.0),
        "h4" => Some(1.33),
        "h5" => Some(1.67),
        "h6" => Some(2.33),
        _ => None,
    }
}

fn resolve_box_defaults(tag: &str, slot: &NodeSlot, font_size: f32, is_rtl: bool) -> UaBoxDefaults {
    if let Some(em) = heading_margin_em(tag) {
        return UaBoxDefaults {
            margin: margin_block(em * font_size),
            ..UaBoxDefaults::ZERO
        };
    }
    match tag {
        "body" => UaBoxDefaults {
            margin: edges(8.0, 8.0, 8.0, 8.0),
            ..UaBoxDefaults::ZERO
        },
        "p" | "dl" | "multicol" | "pre" | "xmp" | "plaintext" | "listing" => UaBoxDefaults {
            margin: margin_block(font_size),
            ..UaBoxDefaults::ZERO
        },
        "blockquote" | "figure" => UaBoxDefaults {
            margin: edges(font_size, 40.0, font_size, 40.0),
            ..UaBoxDefaults::ZERO
        },
        "dd" => UaBoxDefaults {
            margin: inline_start_edges(40.0, is_rtl),
            ..UaBoxDefaults::ZERO
        },
        "ul" | "ol" | "menu" | "dir" => UaBoxDefaults {
            margin: margin_block(font_size),
            padding: inline_start_edges(40.0, is_rtl),
            ..UaBoxDefaults::ZERO
        },
        "hr" => UaBoxDefaults {
            margin: margin_block(0.5 * font_size),
            border_width: 1.0,
            border_color: Some(HR_BORDER),
            ..UaBoxDefaults::ZERO
        },
        "legend" => UaBoxDefaults {
            padding: edges(0.0, 2.0, 0.0, 2.0),
            ..UaBoxDefaults::ZERO
        },
        "td" | "th" => UaBoxDefaults {
            padding: edges(1.0, 1.0, 1.0, 1.0),
            ..UaBoxDefaults::ZERO
        },
        "fieldset" => UaBoxDefaults {
            margin: edges(0.0, 2.0, 0.0, 2.0),
            padding: edges(
                0.35 * font_size,
                0.75 * font_size,
                0.625 * font_size,
                0.75 * font_size,
            ),
            border_width: 2.0,
            border_color: Some(FIELDSET_BORDER),
            ..UaBoxDefaults::ZERO
        },
        "dialog" if slot.attr("open").is_some() => UaBoxDefaults {
            padding: edges(font_size, font_size, font_size, font_size),
            border_width: 3.0,
            background: Some(CANVAS),
            ..UaBoxDefaults::ZERO
        },
        _ if slot.attr("popover").is_some() && slot.popover_open => {
            let pad = 0.25 * font_size;
            UaBoxDefaults {
                padding: edges(pad, pad, pad, pad),
                border_width: 3.0,
                background: Some(CANVAS),
                ..UaBoxDefaults::ZERO
            }
        }
        "button" => UaBoxDefaults {
            padding: edges(1.0, 6.0, 1.0, 6.0),
            border_width: 1.0,
            border_color: Some(CONTROL_BORDER),
            background: Some(BUTTON_BG),
            ..UaBoxDefaults::ZERO
        },
        "input" => input_box_defaults(slot),
        "select" => UaBoxDefaults {
            border_width: 1.0,
            border_color: Some(CONTROL_BORDER),
            background: Some(CONTROL_BG),
            ..UaBoxDefaults::ZERO
        },
        "textarea" => UaBoxDefaults {
            padding: edges(2.0, 2.0, 2.0, 2.0),
            border_width: 1.0,
            border_color: Some(CONTROL_BORDER),
            background: Some(CONTROL_BG),
            ..UaBoxDefaults::ZERO
        },
        _ => UaBoxDefaults::ZERO,
    }
}

pub(super) fn ua_default_style_in_dom(
    dom: &crate::dom::SlabDom,
    tag: &str,
    slot: &NodeSlot,
    parent_style: &ComputedStyle,
    nested_list: bool,
) -> (ComputedStyle, bool) {
    let (mut style, direction_set) = ua_default_style(tag, slot, parent_style, nested_list);
    if dom.quirks_mode() == markup5ever::interface::tree_builder::QuirksMode::Quirks
        && tag == "table"
    {
        style.font_italic = false;
    }
    (style, direction_set)
}

fn resolve_ua_color_and_decoration(tag: &str, slot: &NodeSlot) -> (TextDecoration, Option<Color>) {
    let is_link = tag == "a" && slot.attr("href").is_some();
    let text_decoration = if is_link {
        TextDecoration {
            line: TextDecorationLine {
                underline: true,
                ..TextDecorationLine::default()
            },
            ..TextDecoration::default()
        }
    } else {
        TextDecoration::default()
    };
    let is_disabled_button = tag == "button" && slot.attr("disabled").is_some();
    let is_dialog_open = tag == "dialog" && slot.attr("open").is_some();
    let is_popover_open = slot.attr("popover").is_some() && slot.popover_open;
    let color = if is_link {
        Some(LINK_COLOR)
    } else if is_disabled_button {
        Some(DISABLED_CONTROL_COLOR)
    } else if is_dialog_open || is_popover_open {
        Some(CANVAS_TEXT)
    } else {
        None
    };
    (text_decoration, color)
}

fn apply_ua_element_overrides(tag: &str, slot: &NodeSlot, style: &mut ComputedStyle) {
    let font_size = style.font_size;
    match tag {
        "hr" => {
            style.margin_auto.left = true;
            style.margin_auto.right = true;
            style.margin_lengths[1] = Length::Auto;
            style.margin_lengths[3] = Length::Auto;
            style.border_sides = BorderSides::uniform(BorderSide {
                width: style.border_width,
                style: BorderSideStyle::Inset,
                color: style.border_color,
            });
            style.overflow_x = Overflow::Hidden;
            style.overflow_y = Overflow::Hidden;
        }
        "fieldset" => {
            style.border_sides = BorderSides::uniform(BorderSide {
                width: style.border_width,
                style: BorderSideStyle::Groove,
                color: style.border_color,
            });
            style.min_width = Length::MinContent;
        }
        "meter" | "progress" => {
            style.display = Display::Inline;
            style.display_computed = Some("inline-block".into());
            style.vertical_align = crate::css::VerticalAlign::Px(-0.2 * font_size);
        }
        "dialog" if slot.attr("open").is_some() => {
            style.position = Position::Absolute;
            style.left = Length::Px(0.0);
            style.right = Length::Px(0.0);
            style.width = Length::FitContent(None);
            style.height = Length::FitContent(None);
            style.margin_auto = MarginAuto {
                top: true,
                right: true,
                bottom: true,
                left: true,
            };
            style.margin_lengths = [Length::Auto; 4];
            if slot.dialog_modal {
                let inset_calc = Length::Calc {
                    px: -(6.0 + 2.0 * font_size),
                    pct: 100.0,
                };
                style.position = Position::Fixed;
                style.top = Length::Px(0.0);
                style.bottom = Length::Px(0.0);
                style.max_width = inset_calc;
                style.max_height = inset_calc;
                style.overflow_x = Overflow::Auto;
                style.overflow_y = Overflow::Auto;
            }
        }
        _ => {}
    }
    if slot.attr("popover").is_some() && slot.popover_open {
        style.position = Position::Fixed;
        style.left = Length::Px(0.0);
        style.right = Length::Px(0.0);
        style.top = Length::Px(0.0);
        style.bottom = Length::Px(0.0);
        style.width = Length::FitContent(None);
        style.height = Length::FitContent(None);
        style.margin_auto = MarginAuto {
            top: true,
            right: true,
            bottom: true,
            left: true,
        };
        style.margin_lengths = [Length::Auto; 4];
        style.overflow_x = Overflow::Auto;
        style.overflow_y = Overflow::Auto;
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert("overlay".to_owned(), "auto".to_owned());
    }
}

pub(super) fn ua_default_style(
    tag: &str,
    slot: &NodeSlot,
    parent_style: &ComputedStyle,
    nested_list: bool,
) -> (ComputedStyle, bool) {
    let display = resolve_display(tag, slot);
    let font_size = resolve_font_size(tag, parent_style.font_size);
    let font_family = resolve_font_family(tag, &parent_style.font_family);
    let white_space = resolve_white_space(tag, parent_style.white_space);
    let font_weight = match tag {
        "b" | "strong" | "th" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => 700,
        _ => parent_style.font_weight,
    };
    let font_italic = match tag {
        "i" | "em" | "cite" | "var" | "dfn" | "address" => true,
        _ => parent_style.font_italic,
    };
    let (text_decoration, color) = resolve_ua_color_and_decoration(tag, slot);
    let is_button_input = tag == "input" && input_type_is(slot, &["button", "submit", "reset"]);
    let text_align = match tag {
        "center" | "th" | "caption" | "button" => TextAlign::Center,
        _ if is_button_input => TextAlign::Center,
        _ => TextAlign::Start,
    };
    let html_dir = parse_html_dir_attr(slot);
    let (direction, direction_set) = match html_dir {
        Some(dir) => (dir, true),
        None => (parent_style.direction, false),
    };
    let is_rtl = direction == Some(TextDirection::Rtl);
    let mut box_defaults = resolve_box_defaults(tag, slot, font_size, is_rtl);
    if nested_list && matches!(tag, "ul" | "ol" | "menu" | "dir") {
        box_defaults.margin.top = 0.0;
        box_defaults.margin.bottom = 0.0;
    }
    let border_sides = if box_defaults.border_width > 0.0 {
        BorderSides::uniform(BorderSide {
            width: box_defaults.border_width,
            style: BorderSideStyle::Solid,
            color: box_defaults.border_color,
        })
    } else {
        BorderSides::default()
    };
    let is_radio_or_check = tag == "input" && input_type_is(slot, &["radio", "checkbox"]);
    let vertical_align = match tag {
        "sup" => crate::css::VerticalAlign::Super,
        "sub" => crate::css::VerticalAlign::Sub,
        "th" | "td" | "tr" | "thead" | "tbody" | "tfoot" => crate::css::VerticalAlign::Middle,
        _ if is_radio_or_check => crate::css::VerticalAlign::Middle,
        _ => crate::css::VerticalAlign::Baseline,
    };
    let mut style = ComputedStyle {
        display,
        margin: box_defaults.margin,
        margin_lengths: [
            crate::css::types::Length::Px(box_defaults.margin.top),
            crate::css::types::Length::Px(box_defaults.margin.right),
            crate::css::types::Length::Px(box_defaults.margin.bottom),
            crate::css::types::Length::Px(box_defaults.margin.left),
        ],
        padding: box_defaults.padding,
        padding_lengths: [
            crate::css::types::Length::Px(box_defaults.padding.top),
            crate::css::types::Length::Px(box_defaults.padding.right),
            crate::css::types::Length::Px(box_defaults.padding.bottom),
            crate::css::types::Length::Px(box_defaults.padding.left),
        ],
        border_width: box_defaults.border_width,
        border_color: box_defaults.border_color,
        border_sides,
        background: box_defaults.background,
        color,
        text_decoration,
        text_align,
        vertical_align,
        font_size,
        font_family,
        font_weight,
        font_italic,
        font_stretch: parent_style.font_stretch,
        white_space,
        root_font_size: parent_style.root_font_size,
        direction,
        rare: None,
        border_box_sizing: is_border_box_by_default(tag, slot),
        ..ComputedStyle::default()
    };
    apply_ua_element_overrides(tag, slot, &mut style);
    (style, direction_set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::NodeKind;

    fn make_slot(tag: &str, attrs: &[(&str, &str)]) -> NodeSlot {
        NodeSlot {
            slot_index: 1,
            generation: 0,
            parent: 0,
            prev_sibling: 0,
            next_sibling: 0,
            children: Vec::new(),
            kind: NodeKind::Element {
                tag: tag.to_owned(),
            },
            attrs: attrs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            value: None,
            selection: None,
            checked: None,
            disabled: false,
            popover_open: false,
            dialog_modal: false,
            dirty_checked: None,
            dirty_selected: None,
            shadow_root: None,
            shadow_host: None,
            natural_size: None,
            script_already_started: false,
        }
    }

    fn ua_style(tag: &str, attrs: &[(&str, &str)]) -> ComputedStyle {
        let slot = make_slot(tag, attrs);
        let parent = ComputedStyle::default();
        ua_default_style(tag, &slot, &parent, false).0
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-3,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn body_default_margin_is_8px() {
        let s = ua_style("body", &[]);
        assert_eq!(s.margin, edges(8.0, 8.0, 8.0, 8.0));
    }

    #[test]
    fn headings_match_chrome_font_sizes_margins_and_weight() {
        let cases = [
            ("h1", 2.0_f32, 0.67_f32),
            ("h2", 1.5, 0.83),
            ("h3", 1.17, 1.0),
            ("h4", 1.0, 1.33),
            ("h5", 0.83, 1.67),
            ("h6", 0.67, 2.33),
        ];
        for (tag, size_em, margin_em) in cases {
            let s = ua_style(tag, &[]);
            let expected_size = 16.0 * size_em;
            let expected_margin = expected_size * margin_em;
            assert_close(s.font_size, expected_size);
            assert_close(s.margin.top, expected_margin);
            assert_close(s.margin.bottom, expected_margin);
            assert_close(s.margin.left, 0.0);
            assert_close(s.margin.right, 0.0);
            assert_eq!(s.font_weight, 700);
        }
    }

    #[test]
    fn flow_blocks_and_lists_match_chrome_defaults() {
        for tag in ["p", "dl", "multicol", "pre", "xmp", "plaintext", "listing"] {
            let s = ua_style(tag, &[]);
            assert_eq!(s.margin, edges(16.0, 0.0, 16.0, 0.0), "{tag}");
        }
        for tag in ["blockquote", "figure"] {
            let s = ua_style(tag, &[]);
            assert_eq!(s.margin, edges(16.0, 40.0, 16.0, 40.0), "{tag}");
        }
        let dd = ua_style("dd", &[]);
        assert_eq!(dd.margin, edges(0.0, 0.0, 0.0, 40.0));
        let dd_rtl = ua_style("dd", &[("dir", "rtl")]);
        assert_eq!(dd_rtl.margin, edges(0.0, 40.0, 0.0, 0.0));

        for tag in ["ul", "ol", "menu", "dir"] {
            let s = ua_style(tag, &[]);
            assert_eq!(s.margin, edges(16.0, 0.0, 16.0, 0.0), "{tag}");
            assert_eq!(s.padding, edges(0.0, 0.0, 0.0, 40.0), "{tag}");
            let rtl = ua_style(tag, &[("dir", "rtl")]);
            assert_eq!(rtl.padding, edges(0.0, 40.0, 0.0, 0.0), "{tag} rtl");
        }
    }

    #[test]
    fn inline_phrasing_and_pre_defaults() {
        for tag in ["b", "strong"] {
            assert_eq!(ua_style(tag, &[]).font_weight, 700, "{tag}");
        }
        for tag in ["i", "em", "cite", "var", "dfn", "address"] {
            assert!(ua_style(tag, &[]).font_italic, "{tag}");
        }
        for tag in [
            "code",
            "kbd",
            "samp",
            "tt",
            "pre",
            "xmp",
            "plaintext",
            "listing",
        ] {
            assert_eq!(
                ua_style(tag, &[]).font_family.as_deref(),
                Some("monospace"),
                "{tag}"
            );
        }
        for tag in ["pre", "xmp", "plaintext", "listing"] {
            assert_eq!(ua_style(tag, &[]).white_space, WhiteSpace::Pre, "{tag}");
        }
        assert_close(ua_style("small", &[]).font_size, 16.0 / 1.2);
        assert_close(ua_style("big", &[]).font_size, 16.0 * 1.2);
        assert_close(ua_style("sub", &[]).font_size, 16.0 / 1.2);
        assert_close(ua_style("sup", &[]).font_size, 16.0 / 1.2);
        assert_eq!(
            ua_style("sub", &[]).vertical_align,
            crate::css::VerticalAlign::Sub
        );
        assert_eq!(
            ua_style("sup", &[]).vertical_align,
            crate::css::VerticalAlign::Super
        );
        assert_eq!(ua_style("slot", &[]).display, Display::Contents);
    }

    #[test]
    fn rules_tables_and_form_controls_match_chrome_defaults() {
        let hr = ua_style("hr", &[]);
        assert_eq!(hr.margin, edges(8.0, 0.0, 8.0, 0.0));
        assert_close(hr.border_width, 1.0);
        assert!(hr.border_color.is_some());

        let th = ua_style("th", &[]);
        assert_eq!(th.display, Display::TableCell);
        assert_eq!(th.font_weight, 700);
        assert_eq!(th.padding, edges(1.0, 1.0, 1.0, 1.0));

        let td = ua_style("td", &[]);
        assert_eq!(td.display, Display::TableCell);
        assert_eq!(td.padding, edges(1.0, 1.0, 1.0, 1.0));

        let fs = ua_style("fieldset", &[]);
        assert_eq!(fs.margin, edges(0.0, 2.0, 0.0, 2.0));
        assert_close(fs.padding.top, 0.35 * 16.0);
        assert_close(fs.padding.right, 0.75 * 16.0);
        assert_close(fs.padding.bottom, 0.625 * 16.0);
        assert_close(fs.padding.left, 0.75 * 16.0);
        assert_close(fs.border_width, 2.0);

        let btn = ua_style("button", &[]);
        assert_eq!(btn.padding, edges(1.0, 6.0, 1.0, 6.0));
        assert_close(btn.border_width, 1.0);
        assert_close(btn.font_size, 13.333_333);
        assert!(btn.border_box_sizing);

        let text_input = ua_style("input", &[("type", "text")]);
        assert_eq!(text_input.padding, edges(1.0, 2.0, 1.0, 2.0));
        assert_close(text_input.border_width, 1.0);

        let submit = ua_style("input", &[("type", "submit")]);
        assert_eq!(submit.padding, edges(1.0, 6.0, 1.0, 6.0));
        assert!(submit.border_box_sizing);

        let checkbox = ua_style("input", &[("type", "checkbox")]);
        assert_eq!(checkbox.margin, edges(3.0, 3.0, 3.0, 4.0));
        assert!(checkbox.border_box_sizing);

        let textarea = ua_style("textarea", &[]);
        assert_eq!(textarea.padding, edges(2.0, 2.0, 2.0, 2.0));
        assert_eq!(textarea.font_family.as_deref(), Some("monospace"));
        assert_eq!(textarea.white_space, WhiteSpace::PreWrap);

        assert_eq!(ua_style("q", &[]).display, Display::Inline);
    }

    #[test]
    fn hidden_details_link_and_center_ua_defaults() {
        assert_eq!(ua_style("div", &[("hidden", "")]).display, Display::None);
        assert_eq!(
            ua_style("div", &[("hidden", "until-found")]).display,
            Display::Block
        );

        let link = ua_style("a", &[("href", "https://example.com")]);
        assert!(link.text_decoration.line.underline);
        assert_eq!(link.color, Some(LINK_COLOR));

        let non_link = ua_style("a", &[]);
        assert!(!non_link.text_decoration.line.underline);
        assert_eq!(non_link.color, None);

        assert_eq!(ua_style("center", &[]).text_align, TextAlign::Center);
        assert_eq!(ua_style("th", &[]).text_align, TextAlign::Center);
        assert_eq!(ua_style("table", &[]).text_align, TextAlign::Start);

        let mut dom = crate::dom::SlabDom::new();
        let details = dom.alloc_slot(
            crate::dom::NodeKind::Element {
                tag: "details".to_owned(),
            },
            Vec::new(),
        );
        let summary1 = dom.alloc_slot(
            crate::dom::NodeKind::Element {
                tag: "summary".to_owned(),
            },
            Vec::new(),
        );
        let body_div = dom.alloc_slot(
            crate::dom::NodeKind::Element {
                tag: "div".to_owned(),
            },
            Vec::new(),
        );
        let summary2 = dom.alloc_slot(
            crate::dom::NodeKind::Element {
                tag: "summary".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(details, summary1);
        dom.append_child(details, body_div);
        dom.append_child(details, summary2);
        let parent = ComputedStyle::default();
        assert_eq!(
            ua_default_style_in_dom(&dom, "summary", dom.get(summary1).unwrap(), &parent, false)
                .0
                .display,
            Display::Block
        );
        // Closed `<details>` hides non-`<summary>` content via `content-visibility: hidden`
        // during layout/paint, NOT `display: none`.
        assert_eq!(
            ua_default_style_in_dom(&dom, "div", dom.get(body_div).unwrap(), &parent, false)
                .0
                .display,
            Display::Block
        );
        assert_eq!(
            ua_default_style_in_dom(&dom, "summary", dom.get(summary2).unwrap(), &parent, false)
                .0
                .display,
            Display::Block
        );
        if let Some(slot) = dom.get_mut(details) {
            slot.set_attr("open", String::new());
        }
        assert_eq!(
            ua_default_style_in_dom(&dom, "div", dom.get(body_div).unwrap(), &parent, false)
                .0
                .display,
            Display::Block
        );
    }

    #[test]
    fn dialog_and_popover_ua_defaults() {
        let non_modal = ua_style("dialog", &[("open", "")]);
        assert_eq!(non_modal.display, Display::Block);
        assert_eq!(non_modal.position, Position::Absolute);
        assert_eq!(non_modal.left, Length::Px(0.0));
        assert_eq!(non_modal.right, Length::Px(0.0));
        assert_eq!(non_modal.width, Length::FitContent(None));
        assert_eq!(non_modal.height, Length::FitContent(None));
        assert_eq!(
            non_modal.margin_auto,
            MarginAuto {
                top: true,
                right: true,
                bottom: true,
                left: true,
            }
        );
        assert_close(non_modal.border_width, 3.0);
        assert_eq!(non_modal.border_sides.top.style, BorderSideStyle::Solid);
        assert_eq!(non_modal.padding, edges(16.0, 16.0, 16.0, 16.0));
        assert_eq!(non_modal.background, Some(CANVAS));
        assert_eq!(non_modal.color, Some(CANVAS_TEXT));

        let mut modal_slot = make_slot("dialog", &[("open", "")]);
        modal_slot.dialog_modal = true;
        let modal = ua_default_style("dialog", &modal_slot, &ComputedStyle::default(), false).0;
        assert_eq!(modal.position, Position::Fixed);
        assert_eq!(modal.top, Length::Px(0.0));
        assert_eq!(modal.bottom, Length::Px(0.0));
        assert_eq!(
            modal.max_width,
            Length::Calc {
                px: -38.0,
                pct: 100.0
            }
        );
        assert_eq!(
            modal.max_height,
            Length::Calc {
                px: -38.0,
                pct: 100.0
            }
        );
        assert_eq!(modal.overflow_x, Overflow::Auto);
        assert_eq!(modal.overflow_y, Overflow::Auto);
    }

    #[test]
    fn popover_ua_defaults() {
        let closed_popover = ua_style("div", &[("popover", "")]);
        assert_eq!(closed_popover.display, Display::None);

        let mut open_popover_slot = make_slot("div", &[("popover", "")]);
        open_popover_slot.popover_open = true;
        let pop = ua_default_style("div", &open_popover_slot, &ComputedStyle::default(), false).0;
        assert_eq!(pop.display, Display::Block);
        assert_eq!(pop.position, Position::Fixed);
        assert_eq!(pop.left, Length::Px(0.0));
        assert_eq!(pop.right, Length::Px(0.0));
        assert_eq!(pop.top, Length::Px(0.0));
        assert_eq!(pop.bottom, Length::Px(0.0));
        assert_eq!(pop.width, Length::FitContent(None));
        assert_eq!(pop.height, Length::FitContent(None));
        assert_eq!(
            pop.margin_auto,
            MarginAuto {
                top: true,
                right: true,
                bottom: true,
                left: true,
            }
        );
        assert_close(pop.border_width, 3.0);
        assert_eq!(pop.border_sides.top.style, BorderSideStyle::Solid);
        assert_eq!(pop.padding, edges(4.0, 4.0, 4.0, 4.0));
        assert_eq!(pop.overflow_x, Overflow::Auto);
        assert_eq!(pop.overflow_y, Overflow::Auto);
        assert_eq!(pop.background, Some(CANVAS));
        assert_eq!(pop.color, Some(CANVAS_TEXT));
    }

    #[test]
    fn html_rendering_a4_ua_defaults() {
        let legend = ua_style("legend", &[]);
        assert_eq!(legend.padding, edges(0.0, 2.0, 0.0, 2.0));

        let hr = ua_style("hr", &[]);
        assert!(hr.margin_auto.left && hr.margin_auto.right);
        assert_eq!(hr.border_sides.top.style, BorderSideStyle::Inset);
        assert_eq!(hr.overflow_x, Overflow::Hidden);
        assert_eq!(hr.overflow_y, Overflow::Hidden);

        let fs = ua_style("fieldset", &[]);
        assert_eq!(fs.border_sides.top.style, BorderSideStyle::Groove);
        assert_eq!(fs.min_width, Length::MinContent);

        let ta = ua_style("textarea", &[]);
        assert_close(ta.font_size, 13.333_333);

        for tag in ["meter", "progress"] {
            let s = ua_style(tag, &[]);
            assert_eq!(s.display, Display::Inline, "{tag}");
            assert_eq!(s.display_computed.as_deref(), Some("inline-block"), "{tag}");
            assert_eq!(
                s.vertical_align,
                crate::css::VerticalAlign::Px(-0.2 * 16.0),
                "{tag}"
            );
        }

        for tag in ["th", "td", "tr", "thead", "tbody", "tfoot"] {
            let s = ua_style(tag, &[]);
            assert_eq!(s.vertical_align, crate::css::VerticalAlign::Middle, "{tag}");
        }

        for ty in ["range", "file", "image"] {
            let s = ua_style("input", &[("type", ty)]);
            assert_close(s.border_width, 0.0);
            assert_eq!(s.background, None, "{ty}");
            assert_eq!(s.padding, edges(0.0, 0.0, 0.0, 0.0), "{ty}");
        }

        for ty in ["button", "submit", "reset"] {
            let s = ua_style("input", &[("type", ty)]);
            assert_eq!(s.text_align, TextAlign::Center, "{ty}");
        }
    }

    #[test]
    fn quirks_table_resets_inherited_font_style() {
        let italic_parent = ComputedStyle {
            font_italic: true,
            ..ComputedStyle::default()
        };
        let table_slot = make_slot("table", &[]);

        let quirks_dom = crate::dom::parse_html_chunked(
            r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.0 Transitional//EN"><table></table>"#,
        );
        assert_eq!(
            quirks_dom.quirks_mode(),
            markup5ever::interface::tree_builder::QuirksMode::Quirks
        );
        assert!(
            !ua_default_style_in_dom(&quirks_dom, "table", &table_slot, &italic_parent, false)
                .0
                .font_italic
        );

        let std_dom = crate::dom::parse_html_chunked("<!doctype html><table></table>");
        assert_eq!(
            std_dom.quirks_mode(),
            markup5ever::interface::tree_builder::QuirksMode::NoQuirks
        );
        assert!(
            ua_default_style_in_dom(&std_dom, "table", &table_slot, &italic_parent, false)
                .0
                .font_italic
        );
    }
}
