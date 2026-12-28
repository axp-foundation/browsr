//! Unified DOM node insertion pipeline shared by `appendChild`, `insertBefore`,
//! `append`, `prepend`, `before`, `after`, `replaceWith`, `replaceChild`, and
//! `replaceChildren` across `Element`, `Document`, `DocumentFragment`,
//! `ShadowRoot`, and `CharacterData` / `DocumentType` nodes.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::js::dom_bridge::{check_string_limit, sync_inserted_wrapper_lifetimes, with_bridge};
use crate::js::dom_constructors::notify_custom_elements_connected;
use crate::js::dom_insert_helpers::{
    build_merge_ctx, compute_insert_tree_meta, inspect_insert_handles, notify_removed_ranges,
};
use crate::js::dom_ranges::{adopt_node_into_doc, is_fragment_node};
use crate::js::ecmar_rt::{throw_dom_exception, type_error};
use crate::js::element::{ElementHandle, is_ancestor_or_too_deep};
use crate::js::focus_forms::{notify_ranges_insert, notify_ranges_remove_from_current_parent};
use crate::js::iframe::with_doc_dom;
use crate::js::iframe_globals::{cleanup_removed_iframes, collect_removed_iframes};
use crate::js::observer::{
    has_active_child_list_observer, record_child_list_mutation_with_siblings,
};

/// Positioning mode for [`dom_insert_nodes`].
#[derive(Clone, Debug)]
pub(crate) enum InsertMode {
    /// Insert at the end of `parent`.
    Append,
    /// Insert before the first child of `parent` not being moved.
    Prepend,
    /// Insert immediately before `ref_child` (must be a direct child of `parent`).
    Before(ElementHandle),
    /// Insert immediately after `ref_child`.
    After(ElementHandle),
    /// Replace `old_child` (must be a direct child of `parent`) with the inserted nodes.
    ReplaceChild(ElementHandle),
    /// Replace `target` (direct child of `parent`) with the inserted nodes.
    ReplaceWith(ElementHandle),
    /// Remove all existing children of `parent` and insert the new nodes.
    ReplaceChildren,
}

enum InsertInput {
    Node(ElementHandle),
    Text(String),
}

enum ExpandedItem {
    Existing(ElementHandle),
    NewText(String),
}

struct PreparedPlan {
    noop: bool,
    moved: Vec<ElementHandle>,
    removed_existing: Vec<ElementHandle>,
    dropped_slots: Vec<u32>,
    removed_iframes: Vec<(u32, u32)>,
    removed_list: Vec<(u32, u32, usize)>,
    insert_idx: usize,
    previous_sibling: Option<ElementHandle>,
    next_sibling: Option<ElementHandle>,
    any_script: bool,
    parent_has_shadow: bool,
    parent_connected: bool,
    is_single_leaf: bool,
    parent_detached_root: Option<(u32, u32)>,
    parent_only_has_moved: bool,
    source_fragment: Option<(u32, u32)>,
    is_single_non_frag: bool,
}

fn handle_of(dom: &SlabDom, slot: u32, doc_id: Option<u32>) -> Option<ElementHandle> {
    dom.get(slot).map(|n| ElementHandle {
        slot,
        generation: n.generation,
        doc_id,
    })
}

fn parse_insert_inputs(
    vm: &mut Vm,
    parent: &ElementHandle,
    args: &[JsValue],
    allow_strings: bool,
    method_name: &str,
) -> EcmaResult<Vec<InsertInput>> {
    let mut max_bytes: Option<usize> = None;
    let mut inputs = Vec::with_capacity(args.len());
    for &val in args {
        if let Some(child) = crate::js::focus_forms::resolve_node_handle(vm, val) {
            let adopted = adopt_node_into_doc(vm, val, child, parent.doc_id)?;
            inputs.push(InsertInput::Node(adopted));
        } else if allow_strings {
            let text = vm.format_value(val);
            let limit = match max_bytes {
                Some(n) => n,
                None => {
                    let n = with_bridge(vm, |state| state.limits.max_string_bytes)?;
                    max_bytes = Some(n);
                    n
                }
            };
            check_string_limit(&text, limit, method_name)?;
            inputs.push(InsertInput::Text(text));
        } else {
            return Err(type_error(&format!("{method_name} requires a DOM node")));
        }
    }
    Ok(inputs)
}

fn validate_non_fragment_child(
    dom: &SlabDom,
    parent_slot: u32,
    child_slot: u32,
) -> Result<(), (&'static str, &'static str)> {
    let Some(node) = dom.get(child_slot) else {
        return Err(("NotFoundError", "target child is stale or removed"));
    };
    let msg = match &node.kind {
        NodeKind::ShadowRoot(_) => "cannot insert a ShadowRoot as a child",
        _ if parent_slot == child_slot => "cannot insert a node into itself",
        _ if child_slot == dom.document_slot() => "cannot insert the document node",
        _ if !node.children.is_empty() && is_ancestor_or_too_deep(dom, child_slot, parent_slot) => {
            "cyclic DOM insertion rejected"
        }
        _ => return Ok(()),
    };
    Err(("HierarchyRequestError", msg))
}

fn validate_document_batch(
    dom: &SlabDom,
    doc_slot: u32,
    items: &[ExpandedItem],
    removed_slots: &[u32],
    moved_slots: &[u32],
) -> Result<(), (&'static str, &'static str)> {
    let mut elem_count = 0usize;
    let mut doctype_count = 0usize;
    if let Some(doc) = dom.get(doc_slot) {
        for &c in &doc.children {
            if removed_slots.contains(&c) || moved_slots.contains(&c) {
                continue;
            }
            if let Some(node) = dom.get(c) {
                if node.is_real_element() {
                    elem_count += 1;
                } else if node.tag() == Some("#doctype") {
                    doctype_count += 1;
                }
            }
        }
    }
    for item in items {
        match item {
            ExpandedItem::NewText(_) => {
                return Err((
                    "HierarchyRequestError",
                    "Cannot insert Text node as a child of Document.",
                ));
            }
            ExpandedItem::Existing(h) => {
                let Some(node) = dom.get(h.slot) else {
                    return Err(("NotFoundError", "target child is stale or removed"));
                };
                match &node.kind {
                    NodeKind::Text(_) | NodeKind::CDataSection(_) => {
                        return Err((
                            "HierarchyRequestError",
                            "Cannot insert Text node as a child of Document.",
                        ));
                    }
                    NodeKind::Element { tag } if tag == "#doctype" => doctype_count += 1,
                    NodeKind::Element { tag } if tag != "#fragment" => elem_count += 1,
                    NodeKind::Document | NodeKind::ShadowRoot(_) => {
                        return Err((
                            "HierarchyRequestError",
                            "cannot insert Document or ShadowRoot as child",
                        ));
                    }
                    _ => {}
                }
            }
        }
    }
    if elem_count > 1 || doctype_count > 1 {
        return Err((
            "HierarchyRequestError",
            "Only one element and one doctype allowed on Document.",
        ));
    }
    Ok(())
}

type DomErr = (&'static str, &'static str);
type ExpandedResult = (Vec<ExpandedItem>, Option<(u32, u32)>);

fn expand_inputs(
    dom: &SlabDom,
    parent_doc_id: Option<u32>,
    inputs: &[InsertInput],
) -> Result<ExpandedResult, DomErr> {
    let mut items = Vec::with_capacity(inputs.len());
    let mut single_frag: Option<(u32, u32)> = None;
    for (idx, input) in inputs.iter().enumerate() {
        match input {
            InsertInput::Text(t) => items.push(ExpandedItem::NewText(t.clone())),
            InsertInput::Node(h) => {
                if h.doc_id != parent_doc_id || dom.get_checked(h.slot, h.generation).is_none() {
                    return Err(("NotFoundError", "target child is stale or removed"));
                }
                if is_fragment_node(dom, h.slot) {
                    if inputs.len() == 1 && idx == 0 {
                        single_frag = Some((h.slot, h.generation));
                    }
                    let children = dom
                        .get(h.slot)
                        .map_or_else(Vec::new, |n| n.children.clone());
                    for slot in children {
                        if let Some(ch) = handle_of(dom, slot, parent_doc_id) {
                            items.push(ExpandedItem::Existing(ch));
                        }
                    }
                } else {
                    items.push(ExpandedItem::Existing(h.clone()));
                }
            }
        }
    }
    Ok((items, single_frag))
}

fn require_direct_child(
    dom: &SlabDom,
    parent: &ElementHandle,
    target: &ElementHandle,
    label: &'static str,
) -> Result<(), (&'static str, &'static str)> {
    let ok = target.doc_id == parent.doc_id
        && dom
            .get_checked(target.slot, target.generation)
            .is_some_and(|n| n.parent == parent.slot);
    if ok {
        Ok(())
    } else {
        Err(("NotFoundError", label))
    }
}

fn find_anchor_and_siblings(
    dom: &SlabDom,
    parent: &ElementHandle,
    mode: &InsertMode,
    moved_slots: &[u32],
    removed_slots: &[u32],
) -> (Option<u32>, Option<ElementHandle>, Option<ElementHandle>) {
    let children = dom
        .get(parent.slot)
        .map(|n| n.children.as_slice())
        .unwrap_or(&[]);
    let is_excluded = |s: u32| moved_slots.contains(&s) || removed_slots.contains(&s);
    let anchor_start = match mode {
        InsertMode::Append | InsertMode::ReplaceChildren => children.len(),
        InsertMode::Prepend => 0,
        InsertMode::Before(t) => children
            .iter()
            .position(|&c| c == t.slot)
            .unwrap_or(children.len()),
        InsertMode::After(t) | InsertMode::ReplaceWith(t) | InsertMode::ReplaceChild(t) => children
            .iter()
            .position(|&c| c == t.slot)
            .map_or(children.len(), |i| i + 1),
    };
    let anchor = children[anchor_start..]
        .iter()
        .copied()
        .find(|&s| !is_excluded(s));
    let next_sib = anchor.and_then(|s| handle_of(dom, s, parent.doc_id));
    let prev_sib = children[..anchor_start]
        .iter()
        .rev()
        .copied()
        .find(|&s| !is_excluded(s))
        .and_then(|s| handle_of(dom, s, parent.doc_id));
    (anchor, prev_sib, next_sib)
}

fn compute_insert_index(
    dom: &SlabDom,
    parent_slot: u32,
    anchor: Option<u32>,
    removed_slots: &[u32],
    moved_slots: &[u32],
) -> usize {
    let children = dom
        .get(parent_slot)
        .map(|n| n.children.as_slice())
        .unwrap_or(&[]);
    let mut idx = 0usize;
    for &c in children {
        if Some(c) == anchor {
            break;
        }
        if !removed_slots.contains(&c) && !moved_slots.contains(&c) {
            idx += 1;
        }
    }
    idx
}

fn is_noop_mode(
    mode: &InsertMode,
    single_frag: Option<(u32, u32)>,
    items: &[ExpandedItem],
) -> bool {
    if single_frag.is_some() || items.len() != 1 {
        return false;
    }
    let ExpandedItem::Existing(h) = &items[0] else {
        return false;
    };
    match mode {
        InsertMode::Before(t) | InsertMode::ReplaceChild(t) => h.slot == t.slot,
        _ => false,
    }
}

fn resolve_existing_removed(
    dom: &SlabDom,
    parent: &ElementHandle,
    mode: &InsertMode,
) -> Vec<ElementHandle> {
    match mode {
        InsertMode::ReplaceChild(t) | InsertMode::ReplaceWith(t) => vec![t.clone()],
        InsertMode::ReplaceChildren => dom
            .get(parent.slot)
            .map(|n| {
                n.children
                    .iter()
                    .filter_map(|&s| handle_of(dom, s, parent.doc_id))
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn validate_plan_items(
    dom: &SlabDom,
    parent: &ElementHandle,
    items: &[ExpandedItem],
    removed_slots: &[u32],
    moved_existing_slots: &[u32],
) -> Result<(), (&'static str, &'static str)> {
    for &slot in moved_existing_slots {
        validate_non_fragment_child(dom, parent.slot, slot)?;
    }
    if parent.slot == dom.document_slot() {
        validate_document_batch(dom, parent.slot, items, removed_slots, moved_existing_slots)?;
    }
    Ok(())
}

fn materialize_moved_handles(
    dom: &mut SlabDom,
    doc_id: Option<u32>,
    items: Vec<ExpandedItem>,
) -> Vec<ElementHandle> {
    let mut moved = Vec::with_capacity(items.len());
    for item in items {
        match item {
            ExpandedItem::Existing(h) => moved.push(h),
            ExpandedItem::NewText(text) => {
                let slot = dom.alloc_slot(NodeKind::Text(text), Vec::new());
                let generation = dom.get(slot).map_or(0, NodeSlot::generation_or_zero);
                moved.push(ElementHandle {
                    slot,
                    generation,
                    doc_id,
                });
            }
        }
    }
    moved
}

fn detach_removed_slots(
    vm: &Vm,
    dom: &mut SlabDom,
    parent: &ElementHandle,
    removed_slots: &[u32],
    has_ranges: bool,
) {
    if removed_slots.is_empty() {
        return;
    }
    for &s in removed_slots {
        if has_ranges {
            notify_ranges_remove_from_current_parent(vm, dom, parent.doc_id, s);
        }
        dom.detach(s);
    }
}

fn validate_parent_and_mode(
    dom: &SlabDom,
    parent: &ElementHandle,
    mode: &InsertMode,
) -> Result<(), DomErr> {
    if dom.get_checked(parent.slot, parent.generation).is_none() {
        return Err(("NotFoundError", "parent node is stale or removed"));
    }
    match mode {
        InsertMode::Before(t) => {
            require_direct_child(dom, parent, t, "refChild is not a child of this node")?;
        }
        InsertMode::ReplaceChild(t) => {
            require_direct_child(dom, parent, t, "oldChild is not a child of this node")?;
        }
        _ => {}
    }
    Ok(())
}

fn plan_and_apply_in_dom(
    vm: &Vm,
    state: &mut crate::js::dom_bridge::DomBridgeState,
    parent: &ElementHandle,
    mode: &InsertMode,
    inputs: &[InsertInput],
    has_ranges: bool,
) -> Result<PreparedPlan, DomErr> {
    validate_parent_and_mode(&state.dom, parent, mode)?;
    let (items, single_frag) = expand_inputs(&state.dom, parent.doc_id, inputs)?;
    if is_noop_mode(mode, single_frag, &items) {
        return Ok(empty_noop_plan());
    }
    let existing_removed = resolve_existing_removed(&state.dom, parent, mode);
    let removed_slots: Vec<u32> = existing_removed.iter().map(|h| h.slot).collect();
    let moved_existing_slots: Vec<u32> = items
        .iter()
        .filter_map(|i| match i {
            ExpandedItem::Existing(h) => Some(h.slot),
            ExpandedItem::NewText(_) => None,
        })
        .collect();
    validate_plan_items(
        &state.dom,
        parent,
        &items,
        &removed_slots,
        &moved_existing_slots,
    )?;
    let dropped_slots: Vec<u32> = removed_slots
        .iter()
        .copied()
        .filter(|s| !moved_existing_slots.contains(s))
        .collect();
    let (anchor, previous_sibling, next_sibling) = find_anchor_and_siblings(
        &state.dom,
        parent,
        mode,
        &moved_existing_slots,
        &removed_slots,
    );
    let insert_idx = compute_insert_index(
        &state.dom,
        parent.slot,
        anchor,
        &removed_slots,
        &moved_existing_slots,
    );
    let moved = materialize_moved_handles(&mut state.dom, parent.doc_id, items);
    let parent_has_shadow = state
        .dom
        .get(parent.slot)
        .is_some_and(|n| n.shadow_root.is_some());
    let (is_single_leaf, any_script, removed_list) =
        inspect_insert_handles(&state.dom, &moved, has_ranges, single_frag.map(|(s, _)| s));
    let removed_iframes = if state.has_iframes() && !dropped_slots.is_empty() {
        collect_removed_iframes(&state.dom, &dropped_slots)
    } else {
        Vec::new()
    };
    detach_removed_slots(vm, &mut state.dom, parent, &removed_slots, has_ranges);
    apply_dom_insert(&mut state.dom, parent.slot, &moved, anchor, single_frag);
    if !moved.is_empty() || !existing_removed.is_empty() {
        state.dom_mutated = true;
    }
    let (parent_connected, parent_detached_root, parent_only_has_moved) =
        compute_insert_tree_meta(vm, &state.dom, parent, moved.len());
    Ok(PreparedPlan {
        noop: false,
        moved,
        removed_existing: existing_removed,
        dropped_slots,
        removed_iframes,
        removed_list,
        insert_idx,
        previous_sibling,
        next_sibling,
        any_script,
        parent_has_shadow,
        parent_connected,
        is_single_leaf,
        parent_detached_root,
        parent_only_has_moved,
        source_fragment: single_frag,
        is_single_non_frag: inputs.len() == 1 && single_frag.is_none(),
    })
}

fn apply_dom_insert(
    dom: &mut SlabDom,
    parent_slot: u32,
    moved: &[ElementHandle],
    anchor: Option<u32>,
    single_frag: Option<(u32, u32)>,
) {
    if anchor.is_none()
        && let Some((frag_slot, _)) = single_frag
    {
        dom.move_all_children(frag_slot, parent_slot);
        return;
    }
    for h in moved {
        if let Some(a) = anchor {
            let _ = dom.insert_before(parent_slot, h.slot, a);
        } else {
            dom.append_child(parent_slot, h.slot);
        }
    }
}

fn empty_noop_plan() -> PreparedPlan {
    PreparedPlan {
        noop: true,
        moved: Vec::new(),
        removed_existing: Vec::new(),
        dropped_slots: Vec::new(),
        removed_iframes: Vec::new(),
        removed_list: Vec::new(),
        insert_idx: 0,
        previous_sibling: None,
        next_sibling: None,
        any_script: false,
        parent_has_shadow: false,
        parent_connected: false,
        is_single_leaf: false,
        parent_detached_root: None,
        parent_only_has_moved: false,
        source_fragment: None,
        is_single_non_frag: false,
    }
}

trait GenerationExt {
    fn generation_or_zero(&self) -> u32;
}

impl GenerationExt for NodeSlot {
    fn generation_or_zero(&self) -> u32 {
        self.generation
    }
}

/// Unified DOM insertion pipeline for all standard insertion methods.
pub(crate) fn dom_insert_nodes(
    vm: &mut Vm,
    parent_val: JsValue,
    parent: ElementHandle,
    mode: InsertMode,
    args: &[JsValue],
    allow_strings: bool,
    method_name: &str,
) -> EcmaResult<()> {
    let inputs = parse_insert_inputs(vm, &parent, args, allow_strings, method_name)?;
    let has_ranges = crate::js::focus_forms::has_live_ranges(vm);
    let plan = with_doc_dom(vm, parent.doc_id, |state| {
        plan_and_apply_in_dom(vm, state, &parent, &mode, &inputs, has_ranges)
    })?
    .map_err(|(name, msg)| throw_dom_exception(vm, name, msg))?;
    if plan.noop {
        return Ok(());
    }
    if !plan.removed_iframes.is_empty() {
        cleanup_removed_iframes(vm, parent.doc_id, &plan.removed_iframes);
    }
    if !plan.dropped_slots.is_empty() {
        crate::js::ecmar_rt::detach_subtrees_tree_group(
            vm,
            parent.doc_id,
            parent.slot,
            plan.parent_connected,
            &plan.dropped_slots,
        );
    }
    if !plan.moved.is_empty() {
        let single_child_val = if plan.is_single_non_frag {
            args.first().copied().unwrap_or_else(JsValue::undefined)
        } else {
            JsValue::undefined()
        };
        let merge_ctx = build_merge_ctx(
            &parent,
            parent_val,
            single_child_val,
            plan.is_single_non_frag,
            plan.parent_detached_root,
            plan.parent_only_has_moved,
        );
        sync_inserted_wrapper_lifetimes(
            vm,
            &parent,
            &plan.moved,
            plan.parent_connected,
            plan.is_single_leaf,
            merge_ctx,
            plan.source_fragment,
        );
    }
    notify_removed_ranges(vm, &parent, plan.removed_list);
    if !plan.moved.is_empty() {
        notify_ranges_insert(
            vm,
            parent.doc_id,
            parent.slot,
            plan.insert_idx,
            plan.moved.len(),
        );
        notify_custom_elements_connected(vm, parent.clone(), &plan.moved)?;
        if plan.parent_connected {
            if plan.any_script {
                for h in &plan.moved {
                    crate::js::dom_extras::maybe_exec_inline_script(vm, h);
                }
            }
            // HTML `<script>` children changed steps: appending text into a connected empty
            // `<script>` element prepares and executes it synchronously.
            crate::js::dom_extras::maybe_exec_inline_script(vm, &parent);
            crate::js::iframe_src::maybe_load_connected_blob_iframes(
                vm,
                parent.doc_id,
                &plan.moved,
            );
            crate::js::dom_insert_helpers::maybe_fire_connected_style_load(
                vm,
                parent.doc_id,
                &plan.moved,
            );
        }
        if plan.parent_has_shadow {
            crate::js::dom_extras::notify_slotchange(vm, &parent);
        }
    }
    if has_active_child_list_observer(vm)
        && (!plan.moved.is_empty() || !plan.removed_existing.is_empty())
    {
        record_child_list_mutation_with_siblings(
            vm,
            parent,
            plan.moved,
            plan.removed_existing,
            plan.previous_sibling,
            plan.next_sibling,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::dom::{NodeKind, parse_html_chunked};
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    fn eval_text_out(html: &str, script: &str) -> String {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("rn"))
            .expect("rn div");
        dom.text_content(out_slot.slot_index)
    }

    #[test]
    fn slab_dom_refuses_inserting_document_fragment_directly() {
        let mut dom = parse_html_chunked(
            "<!doctype html><html><body><div id='p'><span>a</span></div></body></html>",
        );
        let parent = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("p"))
            .expect("parent")
            .slot_index;
        let existing_child = dom.get(parent).expect("parent slot").children[0];
        let frag = dom.alloc_slot(
            NodeKind::Element {
                tag: "#fragment".to_owned(),
            },
            Vec::new(),
        );
        let child = dom.alloc_slot(
            NodeKind::Element {
                tag: "i".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(frag, child);
        dom.append_child(parent, frag);
        assert_eq!(
            dom.get(parent).expect("parent").children,
            vec![existing_child]
        );
        assert!(!dom.insert_before(parent, frag, existing_child));
        assert_eq!(
            dom.get(parent).expect("parent").children,
            vec![existing_child]
        );
        // Also refuse inserting a fragment into another fragment.
        let outer_frag = dom.alloc_slot(
            NodeKind::Element {
                tag: "#fragment".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(outer_frag, frag);
        assert!(dom.get(outer_frag).expect("outer_frag").children.is_empty());
        assert_eq!(dom.get(frag).expect("frag").children, vec![child]);
        // move_all_children refuses if a fragment were somehow present in children.
        if let Some(slot) = dom.get_mut(outer_frag) {
            slot.children.push(frag);
        }
        assert_eq!(dom.move_all_children(outer_frag, parent), 0);
        assert_eq!(
            dom.get(parent).expect("parent").children,
            vec![existing_child]
        );
    }

    #[test]
    fn fragment_insert_html_has_zero_failures() {
        let html =
            r#"<!doctype html><html><body><div id="rn"></div><pre id="log"></pre></body></html>"#;
        let script = r#"
const out=[];const mkf=()=>{const f=document.createDocumentFragment();f.append(document.createElement('i'),document.createElement('b'));return f};
const W={append:(p,f)=>p.append(f),prepend:(p,f)=>p.prepend(f),appendChild:(p,f)=>p.appendChild(f),insertBefore:(p,f)=>p.insertBefore(f,p.firstChild),before:(p,f)=>p.firstChild.before(f),after:(p,f)=>p.firstChild.after(f),replaceWith:(p,f)=>p.firstChild.replaceWith(f),replaceChild:(p,f)=>p.replaceChild(f,p.firstChild),replaceChildren:(p,f)=>p.replaceChildren(f),'append two':(p,f)=>p.append(f,'x'),'prepend two':(p,f)=>p.prepend('x',f),'before two':(p,f)=>p.firstChild.before('x',f)};
const E={append:'<u></u><i></i><b></b>',prepend:'<i></i><b></b><u></u>',appendChild:'<u></u><i></i><b></b>',insertBefore:'<i></i><b></b><u></u>',before:'<i></i><b></b><u></u>',after:'<u></u><i></i><b></b>',replaceWith:'<i></i><b></b>',replaceChild:'<i></i><b></b>',replaceChildren:'<i></i><b></b>','append two':'<u></u><i></i><b></b>x','prepend two':'x<i></i><b></b><u></u>','before two':'x<i></i><b></b><u></u>'};
for(const inDoc of [0,1])for(const emptyParent of [0,1])for(const k in W){if(emptyParent&&!/append$|prepend$|appendChild|insertBefore|replaceChildren/.test(k))continue;const p=document.createElement('div');if(inDoc)document.body.append(p);if(!emptyParent)p.append(document.createElement('u'));const f=mkf();const b=f.lastChild;let r;try{W[k](p,f);r=p.innerHTML+'|'+f.childNodes.length+'|'+(b.parentNode===p)}catch(e){r=String(e)}const w=(emptyParent?E[k].replace('<u></u>',''):E[k])+'|0|true';if(r!==w)out.push((inDoc?'document ':'detached ')+(emptyParent?'empty ':'')+k+': '+r);p.remove()}
rn.textContent=out.length===0?'0':out.join('; ');
"#;
        assert_eq!(eval_text_out(html, script), "0");
    }

    #[test]
    fn fragment_simple_html_has_zero_failures() {
        let html =
            r#"<!doctype html><html><body><div id="rn"></div><pre id="log"></pre></body></html>"#;
        let script = r#"
const o=[];const t=(n,mk)=>{const p=document.createElement('div');p.innerHTML='<u></u>';const f=mk();p.prepend(f);o.push(n+': '+p.innerHTML+' type '+p.firstChild.nodeType)};
t('createDocumentFragment + append',()=>{const f=document.createDocumentFragment();f.append(document.createElement('i'));return f});
t('createDocumentFragment + appendChild',()=>{const f=document.createDocumentFragment();f.appendChild(document.createElement('i'));return f});
t('new DocumentFragment',()=>{const f=new DocumentFragment;f.append(document.createElement('i'));return f});
t('template.content',()=>{const f=document.createElement('template');f.innerHTML='<i></i>';return f.content});
t('template clone',()=>{const f=document.createElement('template');f.innerHTML='<i></i>';return f.content.cloneNode(true)});
t('importNode',()=>{const f=document.createElement('template');f.innerHTML='<i></i>';return document.importNode(f.content,true)});
t('range',()=>document.createRange().createContextualFragment('<i></i>'));
const bad=o.filter(x=>x.includes('fragment>')||!x.includes('<i></i><u></u> type 1'));
rn.textContent=bad.length===0?'0':bad.join('; ');
"#;
        assert_eq!(eval_text_out(html, script), "0");
    }

    #[test]
    fn unified_insert_handles_shadow_text_document_observers_ranges_scripts_and_custom_elements() {
        let html =
            r#"<!doctype html><html><body><div id="host"></div><div id="rn"></div></body></html>"#;
        let script = r#"
var errs = [];
function check(name, ok, detail) { if (!ok) errs.push(name + ':' + detail); }

// 1. Empty fragment no-op
var ep = document.createElement('div');
ep.innerHTML = '<u></u>';
var ef = document.createDocumentFragment();
ep.prepend(ef);
ep.firstChild.before(ef);
ep.firstChild.after(ef);
ep.replaceChildren(ef);
check('empty-frag', ep.innerHTML === '', ep.innerHTML);

// 2. ShadowRoot replaceChild / prepend / replaceChildren with fragment
var host = document.getElementById('host');
var sr = host.attachShadow({ mode: 'open' });
var su = document.createElement('u');
sr.appendChild(su);
var sf = document.createDocumentFragment();
sf.append(document.createElement('i'), document.createElement('b'));
sr.replaceChild(sf, su);
check('shadow-replaceChild', sr.childNodes.length === 2 && sf.childNodes.length === 0 && sr.firstChild.tagName === 'I' && sr.lastChild.tagName === 'B', sr.childNodes.length);

// 3. Text node before / after / replaceWith with fragment
var tp = document.createElement('div');
var tn = document.createTextNode('mid');
tp.appendChild(tn);
var tf1 = document.createDocumentFragment();
tf1.append(document.createElement('a'), 'x');
tn.before(tf1);
var tf2 = document.createDocumentFragment();
tf2.append('y', document.createElement('em'));
tn.after(tf2);
check('text-before-after', tp.innerHTML === '<a></a>xmidy<em></em>' && tf1.childNodes.length === 0 && tf2.childNodes.length === 0, tp.innerHTML);
var tf3 = document.createDocumentFragment();
tf3.append(document.createElement('s'));
tn.replaceWith(tf3);
check('text-replaceWith', tp.innerHTML === '<a></a>x<s></s>y<em></em>' && tf3.childNodes.length === 0, tp.innerHTML);

// 4. DocumentFragment prepend / append / replaceChildren with another fragment
var fOuter = document.createDocumentFragment();
fOuter.append(document.createElement('u'));
var fInner = document.createDocumentFragment();
fInner.append(document.createElement('i'), document.createElement('b'));
fOuter.prepend(fInner);
check('frag-in-frag-prepend', fOuter.childNodes.length === 3 && fInner.childNodes.length === 0 && fOuter.firstChild.tagName === 'I', fOuter.childNodes.length);

// 5. MutationObserver records fragment children + siblings, never fragment itself
var mp = document.createElement('div');
var mu = document.createElement('u');
mp.appendChild(mu);
document.body.appendChild(mp);
var records = [];
var mo = new MutationObserver(function(list) { for (var i = 0; i < list.length; i++) records.push(list[i]); });
mo.observe(mp, { childList: true });
var mf = document.createDocumentFragment();
mf.append(document.createElement('i'), document.createElement('b'));
mp.prepend(mf);
var taken = mo.takeRecords();
check('mo-count', taken.length === 1, taken.length);
if (taken.length === 1) {
    var rec = taken[0];
    check('mo-added', rec.addedNodes.length === 2 && rec.addedNodes[0].tagName === 'I' && rec.addedNodes[1].tagName === 'B', rec.addedNodes.length);
    check('mo-sibs', rec.previousSibling === null && rec.nextSibling === mu, String(rec.previousSibling) + '/' + String(rec.nextSibling));
}
mp.remove();

// 6. Live Range updates on fragment prepend
var rp = document.createElement('div');
var ru = document.createElement('u');
rp.appendChild(ru);
document.body.appendChild(rp);
var rng = document.createRange();
rng.setStart(rp, 0);
rng.setEnd(rp, 1);
var rf = document.createDocumentFragment();
rf.append(document.createElement('i'), document.createElement('b'));
rp.prepend(rf);
check('range-offset', rng.startOffset === 0 && rng.endOffset === 3, rng.startOffset + ':' + rng.endOffset);
rp.remove();

// 7. Inline script execution via fragment prepend
window.__fragScriptRan = 0;
var sp = document.createElement('div');
document.body.appendChild(sp);
var sc = document.createElement('script');
sc.textContent = 'window.__fragScriptRan += 1;';
var scf = document.createDocumentFragment();
scf.appendChild(sc);
sp.prepend(scf);
check('script-exec', window.__fragScriptRan === 1, window.__fragScriptRan);
sp.remove();

// 8. Custom element connectedCallback via fragment prepend
var ceConnected = 0;
class FragCe extends HTMLElement {
    connectedCallback() { ceConnected += 1; }
}
customElements.define('frag-ce-test', FragCe);
var cp = document.createElement('div');
document.body.appendChild(cp);
var cf = document.createDocumentFragment();
cf.appendChild(document.createElement('frag-ce-test'));
cp.prepend(cf);
check('ce-connected', ceConnected === 1, ceConnected);
cp.remove();

// 9. Document.replaceChildren rejects text node with HierarchyRequestError
var docErr = '';
try { document.replaceChildren('nope'); } catch (e) { docErr = e.name; }
check('doc-reject-text', docErr === 'HierarchyRequestError', docErr);

rn.textContent = errs.length === 0 ? '0' : errs.join('|');
"#;
        assert_eq!(eval_text_out(html, script), "0");
    }
}
