//! `DOMStringList` values returned by the IndexedDB API.

use ecmar::{EcmaResult, JsValue, PropertyAttributes, Vm};

use crate::js::ecmar_rt::{alloc_array, arg_f64, arg_str, js_bool, js_null, js_str};

/// Build the list for `names`. Scripts read it by index and by `length`, `item` and `contains`.
pub(super) fn make_string_list(vm: &mut Vm, names: &[String]) -> EcmaResult<JsValue> {
    let mut items = Vec::with_capacity(names.len());
    for name in names {
        items.push(js_str(vm, name)?);
    }
    let list = alloc_array(vm, items)?;
    let hidden = PropertyAttributes::new(true, false, true);
    let contains = vm.alloc_stateless_method(string_list_contains)?;
    vm.define_property(list, "contains", contains, hidden)?;
    let item = vm.alloc_stateless_method(string_list_item)?;
    vm.define_property(list, "item", item, hidden)?;
    Ok(JsValue::from_handle(list))
}

fn string_list_contains(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let wanted = arg_str(vm, args, 0);
    let length = list_length(vm, this)?;
    for index in 0..length {
        let entry = vm.get_property(this, &index.to_string())?;
        if vm.format_value(entry) == wanted {
            return Ok(js_bool(true));
        }
    }
    Ok(js_bool(false))
}

fn string_list_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let index = arg_f64(vm, args, 0).unwrap_or(0.0);
    let index = if index.is_finite() { index as i64 } else { 0 };
    match u32::try_from(index) {
        Ok(index) if index < list_length(vm, this)? => vm.get_property(this, &index.to_string()),
        _ => Ok(js_null()),
    }
}

fn list_length(vm: &mut Vm, this: JsValue) -> EcmaResult<u32> {
    let length = vm.get_property(this, "length")?;
    Ok(length.as_number().map_or(0, |value| value as u32))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn object_store_names_supports_contains_item_and_index() {
        let mut dom = parse_html_chunked("<!doctype html><body></body>");
        let mut realm = FrameJsRealm::new(1);
        let logs = realm
            .eval_script(
                &mut dom,
                r#"
                var req = indexedDB.open("names", 1);
                req.onupgradeneeded = function () {
                    req.result.createObjectStore("b");
                    req.result.createObjectStore("a");
                };
                req.onsuccess = function () {
                    var n = req.result.objectStoreNames;
                    var keys = []; for (var k in n) keys.push(k);
                    console.log(n.contains("a"), n.contains("z"), n.item(1), n.item(9), n[0],
                        n.length, keys.join(","));
                };
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &crate::js::FetchCacheMap::default(),
            )
            .expect("eval");
        assert_eq!(logs.console_logs, vec!["true false b null a 2 0,1"]);
    }
}
