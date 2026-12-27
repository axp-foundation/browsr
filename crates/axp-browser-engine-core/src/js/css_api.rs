//! CSSOM `window.CSS` namespace (`CSS.supports`, `CSS.escape`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::css::{
    LonghandKind, PropertySyntax, lookup_longhand, parse_selector_list_strict,
    validate_syntax_value,
};
use crate::js::ecmar_rt::{alloc_object, arg, define_stateless_method, js_bool, js_str, set_prop};

/// Install `window.CSS` (`supports`, `escape`) on `win`.
pub(crate) fn install_css_api(vm: &mut Vm, win: Handle) -> EcmaResult<()> {
    let css_obj = alloc_object(vm)?;
    define_stateless_method(vm, css_obj, "supports", css_supports)?;
    define_stateless_method(vm, css_obj, "escape", css_escape)?;
    let val = JsValue::from_handle(css_obj);
    set_prop(vm, win, "CSS", val)?;
    vm.set_global("CSS", val);
    Ok(())
}

/// `CSS.supports(property, value)` or `CSS.supports(conditionText)`.
fn css_supports(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Ok(js_bool(false));
    }
    if args.len() >= 2 {
        let prop = vm.format_value(arg(args, 0));
        let value = vm.format_value(arg(args, 1));
        return Ok(js_bool(supports_declaration(prop.trim(), value.trim())));
    }
    let condition = vm.format_value(arg(args, 0));
    Ok(js_bool(eval_supports_condition(condition.trim())))
}

fn supports_declaration(prop: &str, value: &str) -> bool {
    if prop.is_empty() || value.is_empty() || !is_balanced_css_value(value) {
        return false;
    }
    if prop.starts_with("--") {
        return prop.len() > 2 && is_valid_custom_prop_name(prop);
    }
    let lower = prop.to_ascii_lowercase();
    if !lower
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return false;
    }
    let trimmed = strip_important(value);
    let val_lower = trimmed.to_ascii_lowercase();
    if trimmed.is_empty() || has_top_level_separator(trimmed) {
        return false;
    }
    if matches!(
        val_lower.as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    ) || val_lower.contains("var(")
    {
        return lookup_longhand(&lower).is_some()
            || is_known_shorthand(&lower)
            || is_core_longhand(&lower);
    }
    if let Some(valid) = check_enumerated_property(&lower, &val_lower) {
        return valid;
    }
    if let Some((_, def)) = lookup_longhand(&lower) {
        return check_longhand_value(def.kind, trimmed);
    }
    is_known_shorthand(&lower) || is_core_longhand(&lower)
}

fn is_valid_custom_prop_name(name: &str) -> bool {
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') || b >= 0x80)
}

fn strip_important(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 10 {
        let tail_start = trimmed.len() - 10;
        if trimmed.is_char_boundary(tail_start)
            && trimmed[tail_start..].eq_ignore_ascii_case("!important")
        {
            return trimmed[..tail_start].trim();
        }
    }
    trimmed
}

fn has_top_level_separator(value: &str) -> bool {
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b';' | b'{' | b'}' if depth == 0 => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

fn is_balanced_css_value(value: &str) -> bool {
    let mut stack = Vec::new();
    let mut quote: Option<u8> = None;
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => stack.push(b')'),
            b'[' => stack.push(b']'),
            b'{' => stack.push(b'}'),
            b')' | b']' | b'}' if stack.pop() != Some(b) => return false,
            _ => {}
        }
        i += 1;
    }
    quote.is_none() && stack.is_empty()
}

fn check_enumerated_property(lower: &str, val_lower: &str) -> Option<bool> {
    let valid = match lower {
        "display" => matches!(
            val_lower,
            "none"
                | "block"
                | "inline"
                | "inline-block"
                | "flex"
                | "inline-flex"
                | "grid"
                | "inline-grid"
                | "contents"
                | "flow-root"
                | "table"
                | "table-row"
                | "table-cell"
                | "list-item"
                | "inline-table"
                | "table-caption"
                | "table-row-group"
                | "table-header-group"
                | "table-footer-group"
                | "table-column"
                | "table-column-group"
                | "run-in"
                | "subgrid"
        ),
        "position" => matches!(
            val_lower,
            "static" | "relative" | "absolute" | "fixed" | "sticky"
        ),
        "visibility" => matches!(val_lower, "visible" | "hidden" | "collapse"),
        "overflow" | "overflow-x" | "overflow-y" => {
            matches!(val_lower, "visible" | "hidden" | "scroll" | "auto" | "clip")
        }
        "box-sizing" => matches!(val_lower, "content-box" | "border-box"),
        "pointer-events" => matches!(
            val_lower,
            "auto"
                | "none"
                | "all"
                | "visiblepainted"
                | "visiblefill"
                | "visiblestroke"
                | "visible"
                | "painted"
                | "fill"
                | "stroke"
        ),
        "flex-direction" => matches!(
            val_lower,
            "row" | "column" | "row-reverse" | "column-reverse"
        ),
        "flex-wrap" => matches!(val_lower, "nowrap" | "wrap" | "wrap-reverse"),
        _ => return None,
    };
    Some(valid)
}

fn check_longhand_value(kind: LonghandKind, value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    match kind {
        LonghandKind::Color => {
            matches!(lower.as_str(), "currentcolor" | "transparent")
                || lower.starts_with("color-mix(")
                || lower.starts_with("light-dark(")
                || crate::css::parse_color_with_current(value, None).is_some()
                || validate_syntax_value(PropertySyntax::Color, value)
        }
        LonghandKind::Length => {
            lower.starts_with("calc(")
                || lower.starts_with("min(")
                || lower.starts_with("max(")
                || lower.starts_with("clamp(")
                || validate_syntax_value(PropertySyntax::Length, value)
                || validate_syntax_value(PropertySyntax::Percentage, value)
        }
        LonghandKind::LengthOrAuto => {
            lower == "auto"
                || lower == "max-content"
                || lower == "min-content"
                || lower.starts_with("fit-content(")
                || check_longhand_value(LonghandKind::Length, value)
        }
        LonghandKind::LengthOrNone => {
            lower == "none"
                || lower == "max-content"
                || lower == "min-content"
                || lower.starts_with("fit-content(")
                || check_longhand_value(LonghandKind::Length, value)
        }
        LonghandKind::Number => {
            lower.starts_with("calc(")
                || validate_syntax_value(PropertySyntax::Number, value)
                || validate_syntax_value(PropertySyntax::Percentage, value)
        }
        LonghandKind::Keyword | LonghandKind::Transform | LonghandKind::Raw => !value.is_empty(),
    }
}

fn is_core_longhand(lower: &str) -> bool {
    matches!(
        lower,
        "display"
            | "position"
            | "visibility"
            | "opacity"
            | "z-index"
            | "color"
            | "background-color"
            | "background-image"
            | "width"
            | "height"
            | "min-width"
            | "max-width"
            | "min-height"
            | "max-height"
            | "top"
            | "right"
            | "bottom"
            | "left"
            | "margin-top"
            | "margin-right"
            | "margin-bottom"
            | "margin-left"
            | "padding-top"
            | "padding-right"
            | "padding-bottom"
            | "padding-left"
            | "border-width"
            | "border-style"
            | "border-color"
            | "border-radius"
            | "box-sizing"
            | "font-size"
            | "font-family"
            | "font-weight"
            | "font-style"
            | "line-height"
            | "text-align"
            | "text-transform"
            | "white-space"
            | "flex-direction"
            | "flex-wrap"
            | "flex-grow"
            | "flex-shrink"
            | "flex-basis"
            | "align-items"
            | "justify-content"
            | "gap"
            | "row-gap"
            | "column-gap"
            | "grid-template-columns"
            | "grid-template-rows"
            | "grid-auto-flow"
            | "grid-auto-columns"
            | "grid-auto-rows"
            | "overflow-x"
            | "overflow-y"
            | "vertical-align"
            | "float"
            | "clear"
    )
}

fn is_known_shorthand(lower: &str) -> bool {
    matches!(
        lower,
        "all"
            | "animation"
            | "background"
            | "border"
            | "border-top"
            | "border-right"
            | "border-bottom"
            | "border-left"
            | "border-width"
            | "border-style"
            | "border-color"
            | "border-radius"
            | "border-block"
            | "border-inline"
            | "column-rule"
            | "columns"
            | "container"
            | "flex"
            | "flex-flow"
            | "font"
            | "gap"
            | "grid"
            | "grid-area"
            | "grid-column"
            | "grid-row"
            | "grid-template"
            | "inset"
            | "inset-block"
            | "inset-inline"
            | "list-style"
            | "margin"
            | "margin-block"
            | "margin-inline"
            | "outline"
            | "overflow"
            | "overscroll-behavior"
            | "padding"
            | "padding-block"
            | "padding-inline"
            | "place-content"
            | "place-items"
            | "place-self"
            | "scroll-margin"
            | "scroll-padding"
            | "text-decoration"
            | "transition"
    )
}

fn eval_supports_condition(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return false;
    }
    if let Some(rest) = s
        .strip_prefix("not ")
        .or_else(|| s.strip_prefix("NOT "))
        .or_else(|| s.strip_prefix("not("))
    {
        let inner = if s.starts_with("not(") {
            let Some(trimmed) = rest.strip_suffix(')') else {
                return false;
            };
            trimmed
        } else {
            rest
        };
        return !eval_supports_condition(inner);
    }
    let parts = split_top_level_logical(s, " and ");
    if parts.len() > 1 {
        return parts.into_iter().all(eval_supports_condition);
    }
    let parts = split_top_level_logical(s, " or ");
    if parts.len() > 1 {
        return parts.into_iter().any(eval_supports_condition);
    }
    if let Some(rest) = s
        .strip_prefix("selector(")
        .or_else(|| s.strip_prefix("SELECTOR("))
        && let Some(sel) = rest.strip_suffix(')')
    {
        return parse_selector_list_strict(sel.trim()).is_ok();
    }
    if let Some(inner) = s.strip_prefix('(').and_then(|v| v.strip_suffix(')')) {
        let trimmed = inner.trim();
        if let Some((prop, val)) = trimmed.split_once(':') {
            return supports_declaration(prop.trim(), val.trim());
        }
        return eval_supports_condition(trimmed);
    }
    if let Some((prop, val)) = s.split_once(':') {
        return supports_declaration(prop.trim(), val.trim());
    }
    false
}

fn split_top_level_logical<'a>(input: &'a str, kw: &str) -> Vec<&'a str> {
    let lower = input.to_ascii_lowercase();
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let bytes = lower.as_bytes();
    let kw_bytes = kw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && bytes[i..].starts_with(kw_bytes) => {
                parts.push(&input[start..i]);
                i += kw_bytes.len();
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&input[start..]);
    parts
}

/// `CSS.escape(ident)` per CSSOM §2.1 "The `escape()` method".
fn css_escape(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let value = vm.format_value(arg(args, 0));
    let mut out = String::with_capacity(value.len());
    let chars: Vec<char> = value.chars().collect();
    let len = chars.len();
    for (idx, &ch) in chars.iter().enumerate() {
        let code = ch as u32;
        if code == 0x0000 {
            out.push('\u{FFFD}');
            continue;
        }
        if (0x0001..=0x001F).contains(&code)
            || code == 0x007F
            || (idx == 0 && ch.is_ascii_digit())
            || (idx == 1 && ch.is_ascii_digit() && chars[0] == '-')
        {
            out.push('\\');
            out.push_str(&format!("{code:x}"));
            out.push(' ');
            continue;
        }
        if idx == 0 && len == 1 && ch == '-' {
            out.push('\\');
            out.push(ch);
            continue;
        }
        if code >= 0x0080 || matches!(ch, '-' | '_') || ch.is_ascii_alphanumeric() {
            out.push(ch);
            continue;
        }
        out.push('\\');
        out.push(ch);
    }
    js_str(vm, &out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_supports_handles_declarations_and_conditions() {
        assert!(supports_declaration("display", "grid"));
        assert!(!supports_declaration("display", "not-a-display"));
        assert!(!supports_declaration("not-a-real-prop", "10px"));
        assert!(supports_declaration("backdrop-filter", "blur(4px)"));
        assert!(supports_declaration("color", "#fff"));
        assert!(supports_declaration("color", "rebeccapurple"));
        assert!(!supports_declaration("color", "not-a-color"));
        assert!(supports_declaration("opacity", "0.5"));
        assert!(!supports_declaration("opacity", "bogus"));
        assert!(supports_declaration("width", "calc(100% - 20px)"));
        assert!(supports_declaration("--custom-prop", "123px"));
        assert!(!supports_declaration("--bad", "calc(10px"));
        assert!(eval_supports_condition(
            "(display: flex) and (position: sticky)"
        ));
        assert!(eval_supports_condition("not (display: bogus)"));
        assert!(eval_supports_condition(
            "(display: bogus) or (display: grid)"
        ));
        assert!(!eval_supports_condition("(display: bogus)"));
        assert!(eval_supports_condition("selector(:has(div))"));
        assert!(!eval_supports_condition("selector(div > )"));
    }

    #[test]
    fn css_escape_matches_cssom_rules() {
        let mut vm = Vm::new(ecmar::VmConfig::default());
        let win = alloc_object(&mut vm).unwrap();
        install_css_api(&mut vm, win).unwrap();
        let cases = [
            (".foo#bar", r"\.foo\#bar"),
            ("123abc", r"\31 23abc"),
            ("-4px", r"-\34 px"),
            ("-", r"\-"),
            ("plain_id-1", "plain_id-1"),
            ("\0", "\u{FFFD}"),
        ];
        for (input, expected) in cases {
            let v = js_str(&mut vm, input).unwrap();
            let escaped = css_escape(&mut vm, JsValue::from_handle(win), &[v]).unwrap();
            assert_eq!(vm.format_value(escaped), expected);
        }
    }
}
