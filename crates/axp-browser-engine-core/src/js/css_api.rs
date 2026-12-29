//! CSSOM `window.CSS` namespace (`CSS.supports`, `CSS.escape`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, arg, define_stateless_method, js_bool, js_str, set_prop, string_of,
};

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
        let prop = string_of(vm, arg(args, 0));
        let value = string_of(vm, arg(args, 1));
        return Ok(js_bool(supports_declaration(&prop, &value)));
    }
    let condition = string_of(vm, arg(args, 0));
    Ok(js_bool(eval_supports_condition(condition.trim())))
}

fn supports_declaration(prop: &str, value: &str) -> bool {
    crate::css::validate_property_value(prop, value)
}

fn eval_supports_condition(raw: &str) -> bool {
    crate::css::eval_supports_query(raw)
}

/// `CSS.escape(ident)` per CSSOM §2.1 "The `escape()` method".
fn css_escape(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let value = string_of(vm, arg(args, 0));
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
        assert!(!supports_declaration("width", "\u{000b}5px"));
        assert!(!supports_declaration("opacity", "\u{000b}0.5"));
        assert!(supports_declaration("width", " 5px"));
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
