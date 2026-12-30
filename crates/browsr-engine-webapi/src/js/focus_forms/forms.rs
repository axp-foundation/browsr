//! `HTMLTemplateElement.content`, `HTMLFormElement` (with Constraint Validation API),
//! `HTMLImageElement`, and `HTMLTableElement`.

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::validity::{
    element_check_validity, element_get_validation_message, element_get_validity,
    element_get_will_validate, element_report_validity, element_set_custom_validity,
};
use crate::dom::NodeKind;
use crate::js::ecmar_rt::{
    alloc_array, arg_f64, arg_str, define_accessor, define_method, dom_exception, get_vm_data,
    get_vm_data_mut, js_bool, js_num, js_str, js_undef, make_resolved_promise,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::{read_doc_dom, with_doc_dom};

#[derive(Default)]
pub(super) struct FormControlState {
    pub(super) custom_validity: HashMap<(Option<u32>, u32, u32), String>,
    template_fragments: HashMap<(Option<u32>, u32, u32), ElementHandle>,
    fragment_to_template: HashMap<(Option<u32>, u32, u32), ElementHandle>,
}

/// Evict cached `<template>` fragments and custom validity messages for child iframe `doc_id`.
pub(crate) fn evict_doc_form_control_state(vm: &mut Vm, doc_id: u32) {
    if let Some(st) = get_vm_data_mut::<FormControlState>(vm) {
        st.template_fragments.retain(|k, _| k.0 != Some(doc_id));
        st.fragment_to_template.retain(|k, _| k.0 != Some(doc_id));
        st.custom_validity.retain(|k, _| k.0 != Some(doc_id));
    }
    super::image_data::evict_doc_image_data_state(vm, doc_id);
}

/// Return the `(slot, generation)` of a `<template>` element's `.content` fragment, if created.
#[must_use]
pub(crate) fn template_content_slot(
    vm: &Vm,
    doc_id: Option<u32>,
    tpl_slot: u32,
    tpl_gen: u32,
) -> Option<(u32, u32)> {
    let frag = get_vm_data::<FormControlState>(vm)?
        .template_fragments
        .get(&(doc_id, tpl_slot, tpl_gen))?;
    Some((frag.slot, frag.generation))
}

/// Return the owning `<template>` element's `(slot, generation)` for a `.content` fragment.
#[must_use]
pub(crate) fn template_owner_slot(
    vm: &Vm,
    doc_id: Option<u32>,
    frag_slot: u32,
    frag_gen: u32,
) -> Option<(u32, u32)> {
    let tpl = get_vm_data::<FormControlState>(vm)?
        .fragment_to_template
        .get(&(doc_id, frag_slot, frag_gen))?;
    Some((tpl.slot, tpl.generation))
}

/// Remove `<template>` <-> `.content` entries for reclaimed `(doc_id, slot, generation)` keys.
pub(crate) fn evict_template_fragment_keys(vm: &mut Vm, keys: &[(Option<u32>, u32, u32)]) {
    let Some(st) = get_vm_data_mut::<FormControlState>(vm) else {
        return;
    };
    for key in keys {
        if let Some(frag) = st.template_fragments.remove(key) {
            st.fragment_to_template.remove(&key_of(&frag));
        }
        if let Some(tpl) = st.fragment_to_template.remove(key) {
            st.template_fragments.remove(&key_of(&tpl));
        }
    }
}

#[cfg(test)]
pub(crate) fn form_control_state_counts(vm: &Vm) -> (usize, usize) {
    get_vm_data::<FormControlState>(vm).map_or((0, 0), |s| {
        (s.template_fragments.len(), s.custom_validity.len())
    })
}

/// Install template, form validation, image, and table APIs on their owning interface prototypes.
pub(crate) fn install_forms_media_table_apis(vm: &mut Vm, _el_proto: Handle) -> EcmaResult<()> {
    crate::js::ecmar_rt::init_vm_data(vm, FormControlState::default());
    install_template_and_form_validation_apis(vm)?;
    install_image_and_table_apis(vm)?;
    Ok(())
}

fn install_template_and_form_validation_apis(vm: &mut Vm) -> EcmaResult<()> {
    use crate::js::dom_constructors::html_proto_for_ctor;

    for ctor in ["HTMLTemplateElement", "HTMLMetaElement"] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_accessor(
                vm,
                proto,
                "content",
                Some(Box::new(template_get_content)),
                Some(Box::new(element_set_content)),
            )?;
        }
    }
    for ctor in ["HTMLFormElement", "HTMLFieldSetElement"] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_accessor(
                vm,
                proto,
                "elements",
                Some(Box::new(form_get_elements)),
                None,
            )?;
        }
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLFormElement") {
        define_method(
            vm,
            proto,
            "reset",
            Box::new(super::reset::form_reset_method),
        )?;
    }
    for ctor in [
        "HTMLFormElement",
        "HTMLFieldSetElement",
        "HTMLInputElement",
        "HTMLSelectElement",
        "HTMLTextAreaElement",
        "HTMLButtonElement",
        "HTMLOutputElement",
    ] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_method(vm, proto, "checkValidity", Box::new(element_check_validity))?;
            define_method(
                vm,
                proto,
                "reportValidity",
                Box::new(element_report_validity),
            )?;
        }
    }
    for ctor in [
        "HTMLFieldSetElement",
        "HTMLInputElement",
        "HTMLSelectElement",
        "HTMLTextAreaElement",
        "HTMLButtonElement",
        "HTMLOutputElement",
    ] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_method(
                vm,
                proto,
                "setCustomValidity",
                Box::new(element_set_custom_validity),
            )?;
            define_accessor(
                vm,
                proto,
                "validationMessage",
                Some(Box::new(element_get_validation_message)),
                None,
            )?;
            define_accessor(
                vm,
                proto,
                "willValidate",
                Some(Box::new(element_get_will_validate)),
                None,
            )?;
            define_accessor(
                vm,
                proto,
                "validity",
                Some(Box::new(element_get_validity)),
                None,
            )?;
        }
    }
    Ok(())
}

fn install_image_and_table_apis(vm: &mut Vm) -> EcmaResult<()> {
    use crate::js::dom_constructors::html_proto_for_ctor;

    if let Some(proto) = html_proto_for_ctor(vm, "HTMLImageElement") {
        define_accessor(
            vm,
            proto,
            "naturalWidth",
            Some(Box::new(img_get_natural_width)),
            None,
        )?;
        define_accessor(
            vm,
            proto,
            "naturalHeight",
            Some(Box::new(img_get_natural_height)),
            None,
        )?;
        define_accessor(
            vm,
            proto,
            "complete",
            Some(Box::new(img_get_complete)),
            None,
        )?;
        define_method(vm, proto, "decode", Box::new(img_decode))?;
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLTableElement") {
        define_accessor(vm, proto, "rows", Some(Box::new(table_get_rows)), None)?;
        define_method(vm, proto, "insertRow", Box::new(table_insert_row))?;
        define_method(vm, proto, "deleteRow", Box::new(table_delete_row))?;
    }
    Ok(())
}

pub(super) fn key_of(h: &ElementHandle) -> (Option<u32>, u32, u32) {
    (h.doc_id, h.slot, h.generation)
}

fn template_get_content(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (is_template, meta_content) = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return (false, None);
        };
        let Some(tag) = node.tag() else {
            return (false, None);
        };
        if tag.eq_ignore_ascii_case("template") {
            (true, None)
        } else if tag.eq_ignore_ascii_case("meta") {
            (false, Some(node.attr("content").unwrap_or("").to_owned()))
        } else {
            (false, None)
        }
    })?;
    if let Some(val) = meta_content {
        return js_str(vm, &val);
    }
    if !is_template {
        return Ok(js_undef());
    }
    let key = key_of(&handle);
    if let Some(existing) =
        get_vm_data::<FormControlState>(vm).and_then(|s| s.template_fragments.get(&key).cloned())
    {
        return Ok(JsValue::from_handle(make_element_object(existing, vm)?));
    }
    let frag = with_doc_dom(vm, handle.doc_id, |state| {
        let frag_slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "#fragment".to_owned(),
            },
            Vec::new(),
        );
        let children = state
            .dom
            .get(handle.slot)
            .map_or_else(Vec::new, |n| n.children.clone());
        for child in children {
            state.dom.append_child(frag_slot, child);
        }
        let generation = state.dom.get(frag_slot).map_or(0, |n| n.generation);
        state.dom_mutated = true;
        ElementHandle {
            slot: frag_slot,
            generation,
            doc_id: handle.doc_id,
        }
    })?;
    if let Some(st) = get_vm_data_mut::<FormControlState>(vm) {
        st.fragment_to_template
            .insert(key_of(&frag), handle.clone());
        st.template_fragments.insert(key, frag.clone());
    }
    Ok(JsValue::from_handle(make_element_object(frag, vm)?))
}

fn element_set_content(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = arg_str(vm, args, 0);
    let is_meta_or_template = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state
            .dom
            .get_mut(handle.slot)
            .filter(|n| n.generation == handle.generation)
        else {
            return false;
        };
        let Some(tag) = node.tag() else {
            return false;
        };
        if tag.eq_ignore_ascii_case("meta") {
            node.set_attr("content", val.clone());
            state.dom_mutated = true;
            true
        } else {
            tag.eq_ignore_ascii_case("template")
        }
    })?;
    if !is_meta_or_template && let Some(h) = this.as_handle() {
        let v = args.first().copied().unwrap_or_else(js_undef);
        vm.define_property(h, "content", v, ecmar::PropertyAttributes::DATA_DEFAULT)?;
    }
    Ok(js_undef())
}

pub(super) fn collect_descendants(
    vm: &Vm,
    root: &ElementHandle,
    mut pred: impl FnMut(&str) -> bool,
) -> EcmaResult<Vec<ElementHandle>> {
    read_doc_dom(vm, root.doc_id, |state| {
        let mut out = Vec::new();
        let mut stack = vec![root.slot];
        while let Some(slot_idx) = stack.pop() {
            let Some(node) = state.dom.get(slot_idx) else {
                continue;
            };
            if slot_idx != root.slot
                && let Some(tag) = node.tag()
                && pred(tag)
            {
                out.push(ElementHandle {
                    slot: slot_idx,
                    generation: node.generation,
                    doc_id: root.doc_id,
                });
            }
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        out
    })
}

fn form_get_elements(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    crate::js::live_collections::get_element_collection_cached(
        vm,
        this,
        crate::js::live_collections::LiveCollectionSlot::FormElements,
        crate::js::live_collections::LiveCollectionKind::FormElements,
    )
}

fn read_img_src(vm: &Vm, handle: &ElementHandle) -> EcmaResult<Option<String>> {
    read_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .filter(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("img")))
            .and_then(|n| n.attr("src").map(str::trim).filter(|s| !s.is_empty()))
            .map(str::to_owned)
    })
}

fn lookup_cached_img_dims(vm: &Vm, handle: &ElementHandle) -> EcmaResult<Option<(u32, u32)>> {
    if let Some(dims) = super::image_data::read_image_natural_dims(vm, handle) {
        return Ok(Some(dims));
    }
    let Some(src) = read_img_src(vm, handle)? else {
        return Ok(None);
    };
    if super::image_data::is_data_url_prefix(&src) {
        return Ok(None);
    }
    let base_url = crate::js::dom_bridge::with_bridge(vm, |state| state.base_url.clone())
        .ok()
        .flatten();
    Ok(
        crate::js::doc_layout_runtime::lookup_active_image(vm, base_url.as_deref(), &src)
            .map(|img| (img.width, img.height)),
    )
}

fn img_get_natural_width(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let w = lookup_cached_img_dims(vm, &handle)?.map_or(0.0, |(w, _)| f64::from(w));
    Ok(js_num(w))
}

fn img_get_natural_height(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let h = lookup_cached_img_dims(vm, &handle)?.map_or(0.0, |(_, h)| f64::from(h));
    Ok(js_num(h))
}

fn img_get_complete(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    if let Some(done) = super::image_data::read_image_load_complete(vm, &handle) {
        return Ok(js_bool(done));
    }
    let Some(src) = read_img_src(vm, &handle)? else {
        return Ok(js_bool(true));
    };
    if super::image_data::is_data_url_prefix(&src) {
        // Parser-inserted data URLs do not go through `schedule_image_data_url_load`, so
        // there is no pending async load event to wait for.
        return Ok(js_bool(true));
    }
    let base_url = crate::js::dom_bridge::with_bridge(vm, |state| state.base_url.clone())
        .ok()
        .flatten();
    let loaded =
        crate::js::doc_layout_runtime::lookup_active_image(vm, base_url.as_deref(), &src).is_some();
    Ok(js_bool(loaded))
}

fn img_decode(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let complete_state = super::image_data::read_image_load_complete(vm, &handle);
    let dims = super::image_data::read_image_natural_dims(vm, &handle);
    if complete_state == Some(true) && dims.is_none() {
        let src = read_img_src(vm, &handle)?;
        let is_svg = src
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("image/svg+xml"));
        if !is_svg {
            let err = crate::js::ecmar_rt::make_dom_exception_obj(
                vm,
                "EncodingError",
                "The source image cannot be decoded.",
            )?;
            return crate::js::ecmar_rt::make_rejected_promise(vm, err);
        }
    }
    if let Some(src) = read_img_src(vm, &handle)?
        && !super::image_data::is_data_url_prefix(&src)
    {
        let base_url = crate::js::dom_bridge::with_bridge(vm, |state| state.base_url.clone())
            .ok()
            .flatten();
        if crate::js::doc_layout_runtime::lookup_active_image(vm, base_url.as_deref(), &src)
            .is_none()
        {
            let err = crate::js::ecmar_rt::make_dom_exception_obj(
                vm,
                "EncodingError",
                "The source image cannot be decoded.",
            )?;
            return crate::js::ecmar_rt::make_rejected_promise(vm, err);
        }
    }
    make_resolved_promise(vm, js_undef())
}

fn collect_table_rows(vm: &Vm, table: &ElementHandle) -> EcmaResult<Vec<ElementHandle>> {
    collect_descendants(vm, table, |tag| tag.eq_ignore_ascii_case("tr"))
}

fn table_get_rows(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let rows = collect_table_rows(vm, &handle)?;
    let mut vals = Vec::with_capacity(rows.len());
    for r in rows {
        vals.push(JsValue::from_handle(make_element_object(r, vm)?));
    }
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

fn table_insert_row(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let idx = arg_f64(vm, args, 0).map_or(-1, |n| n as isize);
    let existing = collect_table_rows(vm, &handle)?;
    let new_row = with_doc_dom(vm, handle.doc_id, |state| {
        let is_table = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("table"));
        let parent_slot = if is_table {
            if let Some(tb) = state.dom.get(handle.slot).and_then(|t| {
                t.children.iter().copied().find(|&c| {
                    state
                        .dom
                        .get(c)
                        .and_then(|n| n.tag())
                        .is_some_and(|tag| tag.eq_ignore_ascii_case("tbody"))
                })
            }) {
                tb
            } else {
                let tb = state.dom.alloc_slot(
                    NodeKind::Element {
                        tag: "tbody".to_owned(),
                    },
                    Vec::new(),
                );
                state.dom.append_child(handle.slot, tb);
                tb
            }
        } else {
            handle.slot
        };
        let tr = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "tr".to_owned(),
            },
            Vec::new(),
        );
        if idx >= 0 && (idx as usize) < existing.len() {
            let ref_slot = existing[idx as usize].slot;
            let ref_parent = state.dom.get(ref_slot).map(|n| n.parent);
            if let Some(rp) = ref_parent
                && state.dom.insert_before(rp, tr, ref_slot)
            {
                state.dom_mutated = true;
                return ElementHandle {
                    slot: tr,
                    generation: state.dom.get(tr).map_or(0, |n| n.generation),
                    doc_id: handle.doc_id,
                };
            }
        }
        state.dom.append_child(parent_slot, tr);
        state.dom_mutated = true;
        ElementHandle {
            slot: tr,
            generation: state.dom.get(tr).map_or(0, |n| n.generation),
            doc_id: handle.doc_id,
        }
    })?;
    Ok(JsValue::from_handle(make_element_object(new_row, vm)?))
}

fn table_delete_row(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw_idx = arg_f64(vm, args, 0).map_or(-1, |n| n as isize);
    let rows = collect_table_rows(vm, &handle)?;
    let target_idx = if raw_idx == -1 {
        rows.len().checked_sub(1)
    } else if raw_idx >= 0 && (raw_idx as usize) < rows.len() {
        Some(raw_idx as usize)
    } else {
        None
    };
    let Some(idx) = target_idx else {
        return Err(dom_exception("IndexSizeError", "row index out of bounds"));
    };
    let target = &rows[idx];
    with_doc_dom(vm, target.doc_id, |state| {
        state.dom.detach(target.slot);
        state.dom_mutated = true;
    })?;
    Ok(js_undef())
}
