//! `FontFace` constructor and `document.fonts` (`FontFaceSet`) bindings.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::font_face::{FontFaceLoadState, FontFaceRegistry, FontFaceRule, FontFaceSrc};
use crate::js::ecmar_rt::{
    alloc_array, arg, arg_str, define_accessor, define_method, define_readonly_prop, get_prop,
    get_this_data, get_this_data_mut, install_host_data_object, js_bool, js_num, js_str,
    make_resolved_promise, set_prop, type_error,
};

#[derive(Default)]
struct FontSetState {
    registry: FontFaceRegistry,
    handles: Vec<Handle>,
}

impl HostData for FontSetState {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in &self.handles {
            visitor(JsValue::from_handle(h));
        }
    }
}

struct FontFaceData {
    rule: FontFaceRule,
}

impl HostData for FontFaceData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Install `FontFace` and `document.fonts` (`FontFaceSet`).
pub(super) fn install_font_apis(vm: &mut Vm, window: Handle, doc: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(font_face_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "FontFace")?;
    let ctor_val = JsValue::from_handle(ctor);
    set_prop(vm, window, "FontFace", ctor_val)?;
    vm.set_global("FontFace", ctor_val);

    let set_obj = install_host_data_object(vm, vm.object_proto(), FontSetState::default())?;
    crate::js::ecmar_rt::define_to_string_tag(vm, set_obj, "FontFaceSet")?;
    define_accessor(vm, set_obj, "size", Some(Box::new(fonts_get_size)), None)?;
    define_accessor(
        vm,
        set_obj,
        "status",
        Some(Box::new(fonts_get_status)),
        None,
    )?;
    define_accessor(vm, set_obj, "ready", Some(Box::new(fonts_get_ready)), None)?;
    define_method(vm, set_obj, "check", Box::new(fonts_check))?;
    define_method(vm, set_obj, "load", Box::new(fonts_load))?;
    define_method(vm, set_obj, "add", Box::new(fonts_add))?;
    define_method(vm, set_obj, "delete", Box::new(fonts_delete))?;
    define_readonly_prop(vm, doc, "fonts", JsValue::from_handle(set_obj))?;
    Ok(())
}

fn extract_buffer_source_bytes(vm: &Vm, val: JsValue) -> Option<Vec<u8>> {
    let handle = val.as_handle()?;
    match vm.heap.cell(handle)? {
        ecmar::heap::CellRef::ArrayBuffer(ab) => Some(ab.data.clone()),
        ecmar::heap::CellRef::TypedArray(ta) => {
            let bytes = vm.heap.buffer_bytes(ta.buffer)?;
            let len = ta.length.checked_mul(ta.kind.byte_width())?;
            let end = ta.byte_offset.checked_add(len)?;
            bytes.get(ta.byte_offset..end).map(<[u8]>::to_vec)
        }
        _ => None,
    }
}

fn extract_font_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("url("))
        .and_then(|_| trimmed.get(4..))
        && let Some(end) = rest.find(')')
    {
        return rest[..end].trim().trim_matches(['"', '\'']).to_owned();
    }
    trimmed.to_owned()
}

fn decode_inline_data_font(url: &str) -> Option<Result<Vec<u8>, ()>> {
    if !url
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        return None;
    }
    let decoded = crate::js::data_url::decode_data_url(url, 16 * 1024 * 1024)
        .and_then(|resp| crate::font_decode::decode_web_font(&resp.body_bytes).ok());
    Some(decoded.ok_or(()))
}

fn font_face_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let family = arg_str(vm, args, 0)
        .trim()
        .trim_matches(['"', '\''])
        .to_owned();
    if family.is_empty() {
        return Err(type_error("FontFace requires a font family name"));
    }
    let source_arg = arg(args, 1);
    let (sources, load_state, bytes) =
        if let Some(raw_bytes) = extract_buffer_source_bytes(vm, source_arg) {
            match crate::font_decode::decode_web_font(&raw_bytes) {
                Ok(sfnt) => (Vec::new(), FontFaceLoadState::Loaded, Some(sfnt)),
                Err(_) => (Vec::new(), FontFaceLoadState::Error, None),
            }
        } else {
            let raw_source = arg_str(vm, args, 1);
            let url = extract_font_url(&raw_source);
            let src_list = if url.is_empty() {
                Vec::new()
            } else {
                vec![FontFaceSrc::Url {
                    url: url.clone(),
                    format: None,
                }]
            };
            if let Some(res) = decode_inline_data_font(&url) {
                match res {
                    Ok(sfnt) => (src_list, FontFaceLoadState::Loaded, Some(sfnt)),
                    Err(()) => (src_list, FontFaceLoadState::Error, None),
                }
            } else {
                (src_list, FontFaceLoadState::Unloaded, None)
            }
        };
    let (weight_min, weight_max) = read_weight_descriptor(vm, arg(args, 2))?.unwrap_or((400, 400));
    let font_id = bytes.as_ref().map(|_| crate::fonts::FontId::next());
    let rule = FontFaceRule {
        family: family.clone(),
        sources,
        weight_min,
        weight_max,
        italic: false,
        stretch_min: 100.0,
        stretch_max: 100.0,
        unicode_ranges: Vec::new(),
        load_state,
        bytes,
        font_id,
    };
    make_font_face_object(vm, rule)
}

fn read_weight_descriptor(vm: &mut Vm, desc: JsValue) -> EcmaResult<Option<(u16, u16)>> {
    let Some(desc_handle) = desc.as_handle() else {
        return Ok(None);
    };
    if desc_handle.kind() != ecmar::HeapKind::Object {
        return Ok(None);
    }
    let w_val = get_prop(vm, desc_handle, "weight")?;
    if w_val.is_nullish() {
        return Ok(None);
    }
    let w_str = vm.format_value(w_val);
    Ok(crate::css::parse_font_weight_range(&w_str))
}

fn format_weight_descriptor(rule: &FontFaceRule) -> String {
    if rule.weight_min == rule.weight_max {
        rule.weight_min.to_string()
    } else {
        format!("{} {}", rule.weight_min, rule.weight_max)
    }
}

fn make_font_face_object(vm: &mut Vm, rule: FontFaceRule) -> EcmaResult<JsValue> {
    let family = rule.family.clone();
    let weight = format_weight_descriptor(&rule);
    let obj = install_host_data_object(vm, vm.object_proto(), FontFaceData { rule })?;
    let fam_val = js_str(vm, &family)?;
    define_readonly_prop(vm, obj, "family", fam_val)?;
    let weight_val = js_str(vm, &weight)?;
    define_readonly_prop(vm, obj, "weight", weight_val)?;
    define_accessor(
        vm,
        obj,
        "status",
        Some(Box::new(font_face_get_status)),
        None,
    )?;
    define_method(vm, obj, "load", Box::new(font_face_load))?;
    Ok(JsValue::from_handle(obj))
}

fn font_face_get_status(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let status =
        get_this_data::<FontFaceData>(vm, this).map_or("unloaded", |d| match d.rule.load_state {
            FontFaceLoadState::Unloaded => "unloaded",
            FontFaceLoadState::Loading => "loading",
            FontFaceLoadState::Loaded => "loaded",
            FontFaceLoadState::Error => "error",
        });
    js_str(vm, status)
}

fn font_face_load(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(d) = get_this_data_mut::<FontFaceData>(vm, this)
        && d.rule.load_state == FontFaceLoadState::Unloaded
    {
        if let Some(raw_bytes) = d.rule.bytes.clone() {
            match crate::font_decode::decode_web_font(&raw_bytes) {
                Ok(sfnt) => {
                    d.rule.bytes = Some(sfnt);
                    d.rule.load_state = FontFaceLoadState::Loaded;
                }
                Err(_) => {
                    d.rule.bytes = None;
                    d.rule.load_state = FontFaceLoadState::Error;
                }
            }
        } else if let Some(url) = d.rule.preferred_font_src_url().map(str::to_owned) {
            if let Some(res) = decode_inline_data_font(&url) {
                match res {
                    Ok(sfnt) => {
                        d.rule.bytes = Some(sfnt);
                        d.rule.load_state = FontFaceLoadState::Loaded;
                    }
                    Err(()) => {
                        d.rule.bytes = None;
                        d.rule.load_state = FontFaceLoadState::Error;
                    }
                }
            } else {
                d.rule.load_state = FontFaceLoadState::Loading;
            }
        } else {
            d.rule.load_state = FontFaceLoadState::Error;
        }
    }
    make_resolved_promise(vm, this)
}

fn fonts_get_size(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let len = get_this_data::<FontSetState>(vm, this).map_or(0, |s| s.registry.faces().len());
    Ok(js_num(len as f64))
}

fn fonts_get_status(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let loading = get_this_data::<FontSetState>(vm, this).is_some_and(|s| {
        s.registry
            .faces()
            .iter()
            .any(|f| f.load_state == FontFaceLoadState::Loading)
    });
    js_str(vm, if loading { "loading" } else { "loaded" })
}

fn fonts_get_ready(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    make_resolved_promise(vm, this)
}

fn fonts_check(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let spec = arg_str(vm, args, 0);
    let lower = spec.to_ascii_lowercase();
    let target_weight = parse_font_spec_weight(&spec);
    let ok = get_this_data::<FontSetState>(vm, this).is_some_and(|s| {
        s.registry.faces().iter().any(|f| {
            f.load_state == FontFaceLoadState::Loaded && face_matches_spec(f, &lower, target_weight)
        })
    });
    Ok(js_bool(ok))
}

fn fonts_load(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let spec = arg_str(vm, args, 0);
    let lower = spec.to_ascii_lowercase();
    let target_weight = parse_font_spec_weight(&spec);
    let matching: Vec<JsValue> = get_this_data::<FontSetState>(vm, this)
        .map(|s| {
            s.registry
                .faces()
                .iter()
                .zip(s.handles.iter())
                .filter(|(f, _)| face_matches_spec(f, &lower, target_weight))
                .map(|(_, &handle)| JsValue::from_handle(handle))
                .collect()
        })
        .unwrap_or_default();
    let arr = alloc_array(vm, matching)?;
    make_resolved_promise(vm, JsValue::from_handle(arr))
}

fn face_matches_spec(face: &FontFaceRule, lower_spec: &str, target_weight: Option<u16>) -> bool {
    if !lower_spec.contains(&face.family.to_ascii_lowercase()) {
        return false;
    }
    match target_weight {
        Some(w) => face.weight_distance(w) == 0,
        None => true,
    }
}

fn parse_font_spec_weight(spec: &str) -> Option<u16> {
    for tok in split_font_spec_tokens(spec) {
        if is_font_size_token(tok) {
            break;
        }
        let lower = tok.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "italic"
                | "oblique"
                | "small-caps"
                | "ultra-condensed"
                | "extra-condensed"
                | "condensed"
                | "semi-condensed"
                | "semi-expanded"
                | "expanded"
                | "extra-expanded"
                | "ultra-expanded"
        ) {
            continue;
        }
        if lower == "normal" {
            continue;
        }
        if let Some(w) = crate::css::parse_single_font_weight(tok) {
            return Some(w);
        }
    }
    None
}

fn split_font_spec_tokens(spec: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut start: Option<usize> = None;
    for (idx, ch) in spec.char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                if start.is_none() {
                    start = Some(idx);
                }
                quote = Some(ch);
            }
            '(' => {
                if start.is_none() {
                    start = Some(idx);
                }
                depth += 1;
            }
            ')' => {
                depth = depth.saturating_sub(1);
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    out.push(&spec[s..idx]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(idx);
                }
            }
        }
    }
    if let Some(s) = start {
        out.push(&spec[s..]);
    }
    out
}

fn is_font_size_token(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "xx-small"
            | "x-small"
            | "small"
            | "medium"
            | "large"
            | "x-large"
            | "xx-large"
            | "xxx-large"
            | "smaller"
            | "larger"
    ) {
        return true;
    }
    let size_part = lower.split('/').next().unwrap_or(&lower);
    let starts_num = size_part
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_digit() || *b == b'.');
    starts_num
        && size_part
            .chars()
            .any(|c| c.is_ascii_alphabetic() || c == '%')
}

fn fonts_add(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let face_val = arg(args, 0);
    let Some(face_handle) = face_val.as_handle() else {
        return Err(type_error(
            "document.fonts.add requires a FontFace instance",
        ));
    };
    let Some(rule) = get_this_data::<FontFaceData>(vm, face_val).map(|d| d.rule.clone()) else {
        return Err(type_error(
            "document.fonts.add requires a FontFace instance",
        ));
    };
    if let Some(state) = get_this_data_mut::<FontSetState>(vm, this)
        && !state.handles.contains(&face_handle)
    {
        state.handles.push(face_handle);
        state.registry.register(rule);
    }
    Ok(this)
}

fn fonts_delete(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(face_handle) = arg(args, 0).as_handle() else {
        return Ok(js_bool(false));
    };
    let removed = get_this_data_mut::<FontSetState>(vm, this).is_some_and(|state| {
        if let Some(idx) = state.handles.iter().position(|&h| h == face_handle) {
            state.handles.remove(idx);
            let _ = state.registry.remove_at(idx);
            true
        } else {
            false
        }
    });
    Ok(js_bool(removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_font_spec_weight_handles_keywords_numbers_and_calc() {
        assert_eq!(parse_font_spec_weight("900 16px TestFont"), Some(900));
        assert_eq!(
            parse_font_spec_weight("italic 700 16px/1.2 TestFont"),
            Some(700)
        );
        assert_eq!(parse_font_spec_weight("bold 12px TestFont"), Some(700));
        assert_eq!(
            parse_font_spec_weight("calc(400 + 500) 16px TestFont"),
            Some(900)
        );
        assert_eq!(parse_font_spec_weight("16px TestFont"), None);
        assert_eq!(parse_font_spec_weight("normal 16px TestFont"), None);
        assert_eq!(parse_font_spec_weight("100% TestFont"), None);
    }
}
