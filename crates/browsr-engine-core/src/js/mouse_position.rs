//! Members of `MouseEvent` that follow from `clientX` and `clientY`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::doc_layout_cache::compute_client_layout;
use crate::js::ecmar_rt::{define_stateless_accessor, get_prop, js_num};
use crate::js::element::read_handle_from_value;
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::page_scroll::doc_scroll;

type Getter = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;

/// Add `x`, `y`, `pageX`, `pageY`, `offsetX`, and `offsetY` to `MouseEvent.prototype`.
pub(crate) fn install(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    let getters: [(&str, Getter); 6] = [
        ("x", |vm, this, _| Ok(js_num(client_point(vm, this)?.0))),
        ("y", |vm, this, _| Ok(js_num(client_point(vm, this)?.1))),
        ("pageX", |vm, this, _| Ok(js_num(page_point(vm, this)?.0))),
        ("pageY", |vm, this, _| Ok(js_num(page_point(vm, this)?.1))),
        ("offsetX", |vm, this, _| {
            Ok(js_num(offset_point(vm, this)?.0))
        }),
        ("offsetY", |vm, this, _| {
            Ok(js_num(offset_point(vm, this)?.1))
        }),
    ];
    for (name, getter) in getters {
        define_stateless_accessor(vm, proto, name, Some(getter), None)?;
    }
    Ok(())
}

fn client_point(vm: &mut Vm, event: JsValue) -> EcmaResult<(f64, f64)> {
    let Some(event) = event.as_handle() else {
        return Ok((0.0, 0.0));
    };
    let mut read = |name| -> EcmaResult<f64> {
        let value = get_prop(vm, event, name)?;
        let value = vm.to_number(value);
        Ok(if value.is_finite() { value } else { 0.0 })
    };
    Ok((read("clientX")?, read("clientY")?))
}

fn page_point(vm: &mut Vm, event: JsValue) -> EcmaResult<(f64, f64)> {
    let (x, y) = client_point(vm, event)?;
    let scroll = doc_scroll(vm, active_doc_id(vm));
    Ok((x + f64::from(scroll.0), y + f64::from(scroll.1)))
}

/// Return the point relative to the padding edge of the target.
fn offset_point(vm: &mut Vm, event: JsValue) -> EcmaResult<(f64, f64)> {
    let target = match event.as_handle() {
        Some(event) => get_prop(vm, event, "target")?,
        None => return Ok((0.0, 0.0)),
    };
    let Some(target) = read_handle_from_value(vm, target) else {
        return page_point(vm, event);
    };
    let (x, y) = client_point(vm, event)?;
    let edge = compute_client_layout(vm, &target, |_, tree, _, (sx, sy)| {
        let rect = tree.bounding_client_rect(target.slot, sx, sy)?;
        let border = tree.client_metrics(target.slot)?;
        Some((rect.x + border.client_left, rect.y + border.client_top))
    })?;
    let (left, top) = edge.unwrap_or((0.0, 0.0));
    Ok((x - f64::from(left), y - f64::from(top)))
}
