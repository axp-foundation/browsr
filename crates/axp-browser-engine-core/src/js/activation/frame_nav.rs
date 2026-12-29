//! Navigation of the frame that a link or form names in `target`.

use axp_browser_ipc::{WireFormPost, WireNavigation};
use ecmar::{EcmaResult, Vm};

use crate::dom::{NodeKind, SlabDom};
use crate::engine::CrossAgentMessage;
use crate::js::dom_bridge::{DomBridgeState, with_bridge};
use crate::js::iframe::{read_doc_dom, with_doc_dom};
use crate::js::location::record_navigation;

/// Frame that receives the new document.
enum Destination {
    /// Main document of this realm.
    Own,
    /// `<iframe>` of a document in this realm: `(parent document, slot, generation)`.
    Iframe(Option<u32>, u32, u32),
    /// Frame of another realm or process: `(target frame, source frame)`.
    Remote(u64, u64),
    /// Window that does not exist yet.
    NewWindow,
}

/// Window that a target name stands for.
pub(crate) enum Target {
    /// Existing frame or window.
    Frame(u64),
    /// Window that does not exist yet.
    NewWindow,
}

/// Find the window that `target` names as seen from the document `doc_id`.
pub(crate) fn find_target(vm: &mut Vm, doc_id: Option<u32>, target: &str) -> EcmaResult<Target> {
    let found = destination(vm, doc_id, target)?;
    with_bridge(vm, |st| {
        let tree = &st.frame_tree;
        Target::Frame(match found {
            Destination::Own => tree.current_doc_frame_id(),
            Destination::Iframe(parent_doc_id, slot, _) => tree
                .frame_id_for_parent_slot(parent_doc_id, slot)
                .unwrap_or_else(|| tree.current_doc_frame_id()),
            Destination::Remote(frame_id, _) => frame_id,
            Destination::NewWindow => return Target::NewWindow,
        })
    })
}

/// Return whether a new window from a link or form can reach the page that opened it.
///
/// `_blank` cuts the link unless `rel` has `opener`.
fn keeps_opener(target: &str, rel: &str) -> bool {
    let has = |token: &str| {
        rel.split_ascii_whitespace()
            .any(|t| t.eq_ignore_ascii_case(token))
    };
    !has("noopener")
        && !has("noreferrer")
        && (!target.eq_ignore_ascii_case("_blank") || has("opener"))
}

/// Return the URL that relative URLs in `state.dom` resolve against, including `<base href>`.
pub(crate) fn base_url(state: &DomBridgeState, doc_id: Option<u32>) -> String {
    let document_url = state
        .document_base_url_for(doc_id)
        .unwrap_or("about:blank")
        .to_owned();
    match first_base_attr(&state.dom, "href") {
        Some(href) => crate::js::location::compute_next_href(&document_url, href),
        None => document_url,
    }
}

/// Return `attr` of the first connected `<base>` that has it.
pub(crate) fn first_base_attr(dom: &SlabDom, attr: &str) -> Option<String> {
    dom.iter_slots()
        .filter(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("base")))
        .find(|n| n.attr(attr).is_some() && dom.is_connected(n.slot_index))
        .and_then(|n| n.attr(attr))
        .map(str::to_owned)
}

/// Load `url` in the frame `target` as seen from the document `doc_id`.
///
/// `referrer_policy` is the policy of the link or form, or empty. `rel` is its `rel` attribute.
pub(crate) fn navigate_target(
    vm: &mut Vm,
    doc_id: Option<u32>,
    target: &str,
    url: String,
    post: Option<WireFormPost>,
    referrer_policy: &str,
    rel: &str,
) -> EcmaResult<()> {
    let navigation = page_request(vm, doc_id, url, post, referrer_policy)?;
    let target = target.trim();
    let leaves_frame =
        target.eq_ignore_ascii_case("_top") || target.eq_ignore_ascii_case("_parent");
    if leaves_frame
        && !sandbox_allows(vm, doc_id, "allow-top-navigation")?
        && !sandbox_allows(vm, doc_id, "allow-top-navigation-by-user-activation")?
    {
        return Ok(());
    }
    match destination(vm, doc_id, target)? {
        Destination::Own => {
            record_navigation(vm, navigation);
            Ok(())
        }
        Destination::Iframe(parent_doc_id, slot, generation) => {
            navigate_iframe(vm, doc_id, parent_doc_id, slot, generation, navigation)
        }
        Destination::Remote(target_frame_id, source_frame_id) => with_bridge(vm, |st| {
            st.outbound_agent_messages
                .push(CrossAgentMessage::Navigate {
                    target_frame_id,
                    navigation,
                    source_frame_id,
                });
        }),
        Destination::NewWindow => {
            let name = if target.starts_with('_') { "" } else { target };
            let keep_opener = keeps_opener(target, rel);
            crate::js::window_open::open_window(
                vm,
                doc_id,
                name,
                Some(navigation),
                keep_opener,
                false,
            )
            .map(|_| ())
        }
    }
}

/// Load `url` in a new tab that cannot reach the page.
pub(super) fn navigate_new_tab(
    vm: &mut Vm,
    doc_id: Option<u32>,
    url: String,
    post: Option<WireFormPost>,
    referrer_policy: &str,
    in_background: bool,
) -> EcmaResult<()> {
    let navigation = page_request(vm, doc_id, url, post, referrer_policy)?;
    crate::js::window_open::open_window(vm, doc_id, "", Some(navigation), false, in_background)
        .map(|_| ())
}

/// Return the request of the document `doc_id` for `url`.
pub(super) fn page_request(
    vm: &Vm,
    doc_id: Option<u32>,
    url: String,
    post: Option<WireFormPost>,
    referrer_policy: &str,
) -> EcmaResult<WireNavigation> {
    with_bridge(vm, |st| WireNavigation {
        url,
        replace: false,
        reload: false,
        source_origin: Some(st.document_origin_for(doc_id)),
        post,
        referrer: Some(Box::new(crate::js::referrer::navigation_referrer(
            st,
            doc_id,
            referrer_policy,
        ))),
    })
}

/// Load `url` in the `<iframe>` `(parent document, slot, generation)` for the document `doc_id`.
pub(crate) fn navigate_iframe_to(
    vm: &mut Vm,
    doc_id: Option<u32>,
    (parent_doc_id, slot, generation): (Option<u32>, u32, u32),
    url: String,
) -> EcmaResult<()> {
    let navigation = page_request(vm, doc_id, url, None, "")?;
    navigate_iframe(vm, doc_id, parent_doc_id, slot, generation, navigation)
}

/// Ask the engine to load `navigation` in the `<iframe>` at `slot` of `parent_doc_id`.
fn navigate_iframe(
    vm: &mut Vm,
    source_doc_id: Option<u32>,
    parent_doc_id: Option<u32>,
    slot: u32,
    generation: u32,
    navigation: WireNavigation,
) -> EcmaResult<()> {
    let doc_id = crate::js::iframe::resolve_child_doc_id(vm, parent_doc_id, slot);
    let is_local = with_bridge(vm, |st| st.child_frames.contains_key(&doc_id))?;
    if is_local {
        crate::js::iframe_src::reset_iframe_for_src(vm, doc_id, generation, &navigation.url)?;
    }
    with_bridge(vm, |st| {
        if let Some(child) = st.child_frames.get_mut(&doc_id) {
            // The request below replaces the fetch of `src`.
            child.refetch = false;
        }
        let tree = &st.frame_tree;
        let source_frame_id = tree
            .frame_id_for_doc(source_doc_id)
            .unwrap_or_else(|| tree.current_doc_frame_id());
        let Some(target_frame_id) = tree
            .frame_id_for_doc(Some(doc_id))
            .or_else(|| tree.frame_id_for_parent_slot(parent_doc_id, slot))
        else {
            return;
        };
        st.outbound_agent_messages
            .push(CrossAgentMessage::Navigate {
                target_frame_id,
                navigation,
                source_frame_id,
            });
    })
}

/// Return whether the `<iframe>` elements around `doc_id` in this realm permit `token`.
pub(crate) fn sandbox_allows(vm: &Vm, doc_id: Option<u32>, token: &str) -> EcmaResult<bool> {
    let mut cur = doc_id;
    while let Some(id) = cur {
        let (parent_doc_id, slot) = with_bridge(vm, |st| st.frame_tree.lookup_parent_and_slot(id))?;
        let allowed = read_doc_dom(vm, parent_doc_id, |st| {
            st.dom
                .get(slot)
                .and_then(|n| n.attr("sandbox"))
                .is_none_or(|flags| {
                    flags
                        .split_ascii_whitespace()
                        .any(|flag| flag.eq_ignore_ascii_case(token))
                })
        })?;
        if !allowed {
            return Ok(false);
        }
        if parent_doc_id == Some(id) {
            break;
        }
        cur = parent_doc_id;
    }
    Ok(true)
}

/// Return whether the document `doc_id` can run scripts.
pub(super) fn scripts_allowed(vm: &Vm, doc_id: Option<u32>) -> EcmaResult<bool> {
    with_bridge(vm, |st| {
        let tree = &st.frame_tree;
        let by_tree = tree
            .frame_id_for_doc(doc_id)
            .and_then(|id| tree.node(id))
            .is_none_or(|node| node.allow_scripts);
        let by_frame = doc_id
            .and_then(|id| st.child_frames.get(&id))
            .is_none_or(|child| child.allow_scripts);
        by_tree && by_frame
    })
}

/// Find the `<iframe name>` in `dom`.
fn named_iframe(dom: &SlabDom, name: &str) -> Option<(u32, u32)> {
    dom.iter_slots()
        .find(|n| {
            matches!(n.kind, NodeKind::Element { .. })
                && n.tag().is_some_and(crate::js::iframe::is_iframe_tag)
                && n.attr("name") == Some(name)
                && dom.is_connected(n.slot_index)
        })
        .map(|n| (n.slot_index, n.generation))
}

fn destination(vm: &mut Vm, doc_id: Option<u32>, target: &str) -> EcmaResult<Destination> {
    let is_keyword = target.is_empty() || target.starts_with('_');
    if !is_keyword
        && let Some((slot, generation)) =
            with_doc_dom(vm, doc_id, |st| named_iframe(&st.dom, target))?
    {
        return Ok(Destination::Iframe(doc_id, slot, generation));
    }
    with_bridge(vm, |st| {
        let tree = &st.frame_tree;
        let Some(own) = tree.frame_id_for_doc(doc_id) else {
            return own_document(st, doc_id);
        };
        let wanted = if target.is_empty() || target.eq_ignore_ascii_case("_self") {
            own
        } else if target.eq_ignore_ascii_case("_parent") {
            tree.parent_of(own).unwrap_or(own)
        } else if target.eq_ignore_ascii_case("_top") {
            tree.root_frame_id()
        } else {
            let root = tree.root_frame_id();
            let named = (!is_keyword)
                .then(|| {
                    tree.parent_of(own)
                        .and_then(|p| tree.find_child_by_name(p, target))
                        .or_else(|| tree.find_child_by_name(root, target))
                        .or_else(|| (tree.name(root) == target).then_some(root))
                        .or_else(|| tree.opened_window_by_name(target))
                })
                .flatten();
            let Some(named) = named else {
                return Destination::NewWindow;
            };
            named
        };
        match tree.doc_id_for_frame(wanted) {
            Some(local) => own_document(st, local),
            None => Destination::Remote(wanted, own),
        }
    })
}

/// Address the document `doc_id` of this realm.
fn own_document(state: &DomBridgeState, doc_id: Option<u32>) -> Destination {
    let Some(id) = doc_id else {
        return Destination::Own;
    };
    let tree = &state.frame_tree;
    if let Some(own) = tree.frame_id_for_doc(doc_id)
        && let Some(parent) = tree.parent_of(own)
        && tree.doc_id_for_frame(parent).is_none()
    {
        // The parent document belongs to another realm, so the engine finds the `<iframe>`.
        return Destination::Remote(own, own);
    }
    let (parent_doc_id, slot) = tree.lookup_parent_and_slot(id);
    let generation = state
        .child_frames
        .get(&id)
        .map_or(0, |child| child.generation);
    Destination::Iframe(parent_doc_id, slot, generation)
}
