//! `<style>.sheet` / `<link rel="stylesheet">.sheet` owner sheet helpers and `document.styleSheets`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::doc_layout_runtime::invalidate_doc_layout_cache;
use crate::js::ecmar_rt::{get_this_data, js_null, js_undef};
use crate::js::element::{ElementHandle, read_handle_from_value};
use crate::js::iframe::{read_doc_id, with_doc_dom};

use super::cssom_sheet::{
    AdoptedSheetsGcRoot, CssStyleSheetData, build_css_stylesheet, ensure_adopted_gc_root,
    opt_handle_to_js, split_top_level_rules,
};

pub(super) fn get_or_create_owner_sheet(
    vm: &mut Vm,
    owner: ElementHandle,
    css: &str,
) -> EcmaResult<Handle> {
    let key = (owner.doc_id, owner.slot, owner.generation);
    let root = ensure_adopted_gc_root(vm)?;
    let existing = vm
        .host_data::<AdoptedSheetsGcRoot>(root)
        .and_then(|gc| gc.owner_sheets.get(&key).copied());
    let parsed = split_top_level_rules(css);
    if let Some(sheet_h) = existing
        && let Some(data) = vm.host_data_mut::<CssStyleSheetData>(sheet_h)
    {
        data.rules = parsed;
        return Ok(sheet_h);
    }
    let sheet_h = build_css_stylesheet(vm, parsed, Some(owner))?;
    if let Some(gc) = vm.host_data_mut::<AdoptedSheetsGcRoot>(root) {
        gc.owner_sheets.insert(key, sheet_h);
    }
    Ok(sheet_h)
}

pub(super) fn sync_owner_style_element(
    vm: &mut Vm,
    owner: Option<ElementHandle>,
    css: &str,
) -> EcmaResult<()> {
    let Some(owner) = owner else {
        return Ok(());
    };
    with_doc_dom(vm, owner.doc_id, |st| {
        let is_style = st
            .dom
            .get_checked(owner.slot, owner.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("style"));
        if is_style
            && crate::js::element::set_text_content(&mut st.dom, owner.clone(), css.to_owned())
        {
            st.dom.mark_style_dirty(owner.slot);
            let _ = st.dom.get_mut(owner.slot);
            st.dom.bump_mutation_epoch();
            st.dom_mutated = true;
        }
    })?;
    if let Some(doc_id) = owner.doc_id {
        invalidate_doc_layout_cache(vm, doc_id);
    }
    Ok(())
}

pub(super) fn sync_owner_sheet_disabled(
    vm: &mut Vm,
    owner: Option<ElementHandle>,
    disabled: bool,
) -> EcmaResult<()> {
    let Some(owner) = owner else {
        return Ok(());
    };
    with_doc_dom(vm, owner.doc_id, |st| {
        let is_live_sheet_owner = st
            .dom
            .get_checked(owner.slot, owner.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("style") || t.eq_ignore_ascii_case("link"));
        if !is_live_sheet_owner {
            return;
        }
        let changed = if let Some(node) = st.dom.get_mut(owner.slot) {
            let had = node.attr("disabled").is_some();
            if disabled && !had {
                node.set_attr("disabled", String::new());
                true
            } else if !disabled && had {
                node.remove_attr("disabled")
            } else {
                false
            }
        } else {
            false
        };
        if changed {
            st.dom.mark_style_dirty(owner.slot);
            st.dom.bump_mutation_epoch();
            st.dom_mutated = true;
        }
    })?;
    if let Some(doc_id) = owner.doc_id {
        invalidate_doc_layout_cache(vm, doc_id);
    }
    Ok(())
}

pub(super) fn sheet_get_owner_node(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    opt_handle_to_js(
        vm,
        get_this_data::<CssStyleSheetData>(vm, this).and_then(|d| d.owner.clone()),
    )
}

pub(super) fn el_get_sheet(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_handle_from_value(vm, this) else {
        return Ok(js_undef());
    };
    let info = with_doc_dom(vm, handle.doc_id, |st| {
        let node = st.dom.get_checked(handle.slot, handle.generation)?;
        let tag = node.tag()?;
        if tag.eq_ignore_ascii_case("style") {
            return Some(
                st.dom
                    .is_connected(handle.slot)
                    .then(|| st.dom.text_content(handle.slot)),
            );
        }
        if tag.eq_ignore_ascii_case("link") {
            let is_sheet = node.attr("rel").is_some_and(|r| {
                r.split_ascii_whitespace()
                    .any(|w| w.eq_ignore_ascii_case("stylesheet"))
            });
            return Some((is_sheet && st.dom.is_connected(handle.slot)).then(String::new));
        }
        None
    })?;
    match info {
        Some(Some(css)) => Ok(JsValue::from_handle(get_or_create_owner_sheet(
            vm, handle, &css,
        )?)),
        Some(None) => Ok(js_null()),
        None => Ok(js_undef()),
    }
}

pub(super) fn doc_get_stylesheets(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let entries = with_doc_dom(vm, doc_id, |st| {
        st.dom
            .iter_slots()
            .filter(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")))
            .map(|s| {
                let handle = ElementHandle {
                    slot: s.slot_index,
                    generation: s.generation,
                    doc_id,
                };
                (handle, st.dom.text_content(s.slot_index))
            })
            .collect::<Vec<_>>()
    })?;
    let mut vals = Vec::with_capacity(entries.len());
    for (handle, css) in entries {
        vals.push(JsValue::from_handle(get_or_create_owner_sheet(
            vm, handle, &css,
        )?));
    }
    Ok(JsValue::from_handle(
        crate::js::idl_core_ctors::alloc_dom_list(vm, vals, "StyleSheetList")?,
    ))
}

pub(super) fn shadow_get_stylesheets(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(root) = read_handle_from_value(vm, this) else {
        return Ok(JsValue::from_handle(
            crate::js::idl_core_ctors::alloc_dom_list(vm, Vec::new(), "StyleSheetList")?,
        ));
    };
    let entries = with_doc_dom(vm, root.doc_id, |st| {
        let Some(root_node) = st.dom.get_checked(root.slot, root.generation) else {
            return Vec::new();
        };
        if !matches!(root_node.kind, crate::dom::NodeKind::ShadowRoot(_)) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut stack: Vec<u32> = root_node.children.iter().rev().copied().collect();
        while let Some(slot_idx) = stack.pop() {
            let Some(node) = st.dom.get(slot_idx) else {
                continue;
            };
            if let Some(tag) = node.tag() {
                if tag.eq_ignore_ascii_case("template") {
                    continue;
                }
                if tag.eq_ignore_ascii_case("style") {
                    let handle = ElementHandle {
                        slot: node.slot_index,
                        generation: node.generation,
                        doc_id: root.doc_id,
                    };
                    out.push((handle, st.dom.text_content(node.slot_index)));
                    continue;
                }
            }
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        out
    })?;
    let mut vals = Vec::with_capacity(entries.len());
    for (handle, css) in entries {
        vals.push(JsValue::from_handle(get_or_create_owner_sheet(
            vm, handle, &css,
        )?));
    }
    Ok(JsValue::from_handle(
        crate::js::idl_core_ctors::alloc_dom_list(vm, vals, "StyleSheetList")?,
    ))
}

/// Hash document and shadow-root adopted stylesheet lists into a cache key component.
pub(crate) fn hash_adopted_styles(
    adopted: &[String],
    shadow_adopted: &[((u32, u32), String)],
) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    adopted.hash(&mut hasher);
    shadow_adopted.hash(&mut hasher);
    hasher.finish()
}

/// Filter shadow-root adopted stylesheets against live DOM slots and generations.
pub(crate) fn live_shadow_extra_css<'a>(
    dom: &crate::dom::SlabDom,
    shadow_adopted: &'a [((u32, u32), String)],
) -> Vec<(u32, &'a str)> {
    shadow_adopted
        .iter()
        .filter_map(|&((slot, generation), ref css)| {
            dom.get_checked(slot, generation)
                .map(|_| (slot, css.as_str()))
        })
        .collect()
}
