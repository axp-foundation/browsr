//! Reset of a form to its default values.

use ecmar::{EcmaResult, JsValue, Vm};

use super::set_dirty_selected;
use crate::js::ecmar_rt::js_undef;
use crate::js::element::{ElementHandle, collect_select_options, require_live_handle};
use crate::js::events::dispatch_event_with_key;
use crate::js::iframe::with_doc_dom;

pub(super) fn form_reset_method(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    form_reset(vm, &handle)?;
    Ok(js_undef())
}

/// Fire `reset` on `form` and restore its controls unless a listener canceled the event.
pub(crate) fn form_reset(vm: &mut Vm, form: &ElementHandle) -> EcmaResult<()> {
    if dispatch_event_with_key(form.clone(), "reset", true, true, None, vm)? {
        return Ok(());
    }
    let options = with_doc_dom(vm, form.doc_id, |state| {
        let controls = super::collect_listed_form_controls(&state.dom, form.slot, form.doc_id);
        let mut options = Vec::new();
        for (control, _, _) in controls {
            let Some(node) = state.dom.get(control.slot) else {
                continue;
            };
            let tag = node.tag().unwrap_or_default().to_ascii_lowercase();
            match tag.as_str() {
                "select" => {
                    options.extend(collect_select_options(
                        &state.dom,
                        control.slot,
                        control.doc_id,
                    ));
                }
                "input" => {
                    let default = node.attr("value").unwrap_or_default().to_owned();
                    state.dom.set_value(control.slot, default);
                    if let Some(node) = state.dom.get_mut(control.slot) {
                        node.checked = None;
                    }
                }
                "textarea" => {
                    let default = state.dom.text_content(control.slot);
                    state.dom.set_value(control.slot, default);
                }
                _ => {}
            }
        }
        state.dom.bump_mutation_epoch();
        state.dom_mutated = true;
        options
            .into_iter()
            .map(|h: ElementHandle| {
                let selected = state
                    .dom
                    .get(h.slot)
                    .is_some_and(|n| n.attr("selected").is_some());
                (h, selected)
            })
            .collect::<Vec<_>>()
    })?;
    for (option, selected) in options {
        set_dirty_selected(vm, &option, selected);
    }
    Ok(())
}
