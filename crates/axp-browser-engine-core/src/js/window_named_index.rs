//! Epoch-invalidated index for HTML `window` named property access.

use crate::dom::{NodeKind, SlabDom};
use crate::js::dom_index::FxHashMap;
use crate::js::element::ElementHandle;

/// Return `true` when `tag` is an HTML element eligible for `window` named access via `name`.
#[inline]
pub(crate) fn is_named_element_tag(tag: &str) -> bool {
    match tag.len() {
        1 => tag.eq_ignore_ascii_case("a"),
        3 => tag.eq_ignore_ascii_case("img"),
        4 => tag.eq_ignore_ascii_case("area") || tag.eq_ignore_ascii_case("form"),
        5 => tag.eq_ignore_ascii_case("embed") || tag.eq_ignore_ascii_case("frame"),
        6 => {
            tag.eq_ignore_ascii_case("applet")
                || tag.eq_ignore_ascii_case("iframe")
                || tag.eq_ignore_ascii_case("object")
        }
        8 => tag.eq_ignore_ascii_case("frameset"),
        _ => false,
    }
}

/// Cached mapping from `id`/`name` keys to tree-ordered [`ElementHandle`] lists for one DOM.
///
/// Rebuilds lazily when `(dom_id, structure_epoch, form_named_epoch)` changes.
#[derive(Debug, Default)]
pub(crate) struct WindowNamedIndex {
    dom_id: Option<u64>,
    structure_epoch: u64,
    form_named_epoch: u64,
    entries: FxHashMap<String, Vec<ElementHandle>>,
    #[cfg(test)]
    rebuild_count: usize,
}

impl WindowNamedIndex {
    fn ensure_fresh(&mut self, dom: &SlabDom, doc_id: Option<u32>) {
        let dom_id = dom.dom_id.get();
        let structure_epoch = dom.structure_epoch();
        let form_named_epoch = dom.form_named_epoch();
        if self.dom_id == Some(dom_id)
            && self.structure_epoch == structure_epoch
            && self.form_named_epoch == form_named_epoch
        {
            return;
        }
        self.dom_id = Some(dom_id);
        self.structure_epoch = structure_epoch;
        self.form_named_epoch = form_named_epoch;
        self.entries.clear();
        #[cfg(test)]
        {
            self.rebuild_count = self.rebuild_count.saturating_add(1);
        }
        visit_named_elements(dom, doc_id, |name, handle| {
            self.entries
                .entry(name.to_owned())
                .or_default()
                .push(handle);
        });
    }

    /// Return all matching elements in tree order for `key`.
    pub(crate) fn lookup(
        &mut self,
        dom: &SlabDom,
        doc_id: Option<u32>,
        key: &str,
    ) -> &[ElementHandle] {
        self.ensure_fresh(dom, doc_id);
        self.entries.get(key).map_or(&[], Vec::as_slice)
    }

    /// Return `true` when at least one element matches `key`.
    pub(crate) fn contains(&mut self, dom: &SlabDom, doc_id: Option<u32>, key: &str) -> bool {
        self.ensure_fresh(dom, doc_id);
        self.entries.contains_key(key)
    }
}

impl super::dom_bridge::DomBridgeState {
    /// Return cached tree-ordered `window` named-access matches for `key` in `doc_id`.
    pub(crate) fn lookup_window_named(
        &mut self,
        doc_id: Option<u32>,
        key: &str,
    ) -> Vec<ElementHandle> {
        let dom = if self.active_doc == doc_id {
            &self.dom
        } else {
            let Some(id) = doc_id.or(self.active_doc) else {
                return Vec::new();
            };
            let Some(frame) = self.child_frames.get(&id) else {
                return Vec::new();
            };
            &frame.dom
        };
        let index = self.window_named_indices.entry(doc_id).or_default();
        index.lookup(dom, doc_id, key).to_vec()
    }

    /// Return `true` when `key` matches any `window` named-access element in `doc_id`.
    pub(crate) fn has_window_named(&mut self, doc_id: Option<u32>, key: &str) -> bool {
        let dom = if self.active_doc == doc_id {
            &self.dom
        } else {
            let Some(id) = doc_id.or(self.active_doc) else {
                return false;
            };
            let Some(frame) = self.child_frames.get(&id) else {
                return false;
            };
            &frame.dom
        };
        let index = self.window_named_indices.entry(doc_id).or_default();
        index.contains(dom, doc_id, key)
    }
}

fn visit_named_elements(
    dom: &SlabDom,
    doc_id: Option<u32>,
    mut f: impl FnMut(&str, ElementHandle),
) {
    let mut stack = vec![dom.document_slot()];
    let max_visits = dom.len().max(65_536);
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= max_visits {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        let mut skip_children = false;
        if let NodeKind::Element { tag } = &slot.kind {
            skip_children = tag.eq_ignore_ascii_case("template");
            let handle = ElementHandle {
                slot: idx,
                generation: slot.generation,
                doc_id,
            };
            let id_attr = slot.attr("id").filter(|s| !s.is_empty());
            if let Some(id) = id_attr {
                f(id, handle.clone());
            }
            if is_named_element_tag(tag)
                && let Some(name) = slot.attr("name").filter(|s| !s.is_empty())
                && Some(name) != id_attr
            {
                f(name, handle);
            }
        }
        if !skip_children {
            stack.extend(slot.children.iter().rev().copied());
        }
    }
}

/// Collect all named elements in document order, grouped by key.
pub(crate) fn collect_all_named_elements(
    dom: &SlabDom,
    doc_id: Option<u32>,
) -> Vec<(String, Vec<ElementHandle>)> {
    let mut map: FxHashMap<String, Vec<ElementHandle>> = FxHashMap::default();
    let mut order = Vec::new();
    visit_named_elements(dom, doc_id, |name, handle| {
        if let Some(list) = map.get_mut(name) {
            list.push(handle);
        } else {
            order.push(name.to_owned());
            map.insert(name.to_owned(), vec![handle]);
        }
    });
    order
        .into_iter()
        .filter_map(|k| map.remove(&k).map(|v| (k, v)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::SlabDom;

    fn parse(html: &str) -> SlabDom {
        crate::dom::parse_html_chunked(html)
    }

    #[test]
    fn named_element_tag_matches_spec_case_insensitively() {
        for tag in [
            "a", "A", "applet", "APPLET", "area", "embed", "form", "FORM", "frame", "frameset",
            "iframe", "IFRAME", "img", "IMG", "object", "Object",
        ] {
            assert!(is_named_element_tag(tag), "expected {tag} to match");
        }
        for tag in ["div", "span", "input", "button", "select", "textarea", "p"] {
            assert!(!is_named_element_tag(tag), "expected {tag} not to match");
        }
    }

    #[test]
    fn lookup_reuses_index_across_queries() {
        let dom =
            parse(r#"<div id="first"></div><form name="second"></form><iframe name="f"></iframe>"#);
        let mut idx = WindowNamedIndex::default();

        assert_eq!(idx.lookup(&dom, None, "first").len(), 1);
        assert_eq!(idx.lookup(&dom, None, "second").len(), 1);
        assert_eq!(idx.lookup(&dom, None, "f").len(), 1);
        assert!(!idx.contains(&dom, None, "missing"));
        assert_eq!(idx.rebuild_count, 1);

        let frameset_dom = parse(r#"<html><frameset><frame name="fr"></frameset></html>"#);
        assert_eq!(idx.lookup(&frameset_dom, None, "fr").len(), 1);
        assert_eq!(idx.rebuild_count, 2);
    }

    #[test]
    fn lookup_preserves_tree_order_and_dedups_same_id_and_name() {
        let dom = parse(
            r#"<a id="dup" name="dup"></a><img name="shared"><div id="shared"></div><form name="shared"></form>"#,
        );
        let mut idx = WindowNamedIndex::default();

        assert_eq!(idx.lookup(&dom, None, "dup").len(), 1);
        let shared = idx.lookup(&dom, None, "shared");
        assert_eq!(shared.len(), 3);
        let tags: Vec<&str> = shared
            .iter()
            .filter_map(|h| dom.get(h.slot)?.tag())
            .collect();
        assert_eq!(tags, vec!["img", "div", "form"]);
    }

    #[test]
    fn lookup_invalidates_on_attr_mutation_and_removal() {
        let mut dom = parse(r#"<div id="alpha"></div><a name="beta"></a>"#);
        let mut idx = WindowNamedIndex::default();

        let alpha_slot = idx.lookup(&dom, None, "alpha")[0].slot;
        assert_eq!(idx.rebuild_count, 1);

        // Unrelated attribute write does not trigger rebuild.
        if let Some(node) = dom.get_mut(alpha_slot) {
            node.set_attr("class", "cls".to_owned());
        }
        dom.note_index_attr_change(alpha_slot, "class", None, Some("cls".to_owned()));
        assert!(idx.contains(&dom, None, "alpha"));
        assert_eq!(idx.rebuild_count, 1);

        // Renaming `id` invalidates and updates the index.
        if let Some(node) = dom.get_mut(alpha_slot) {
            node.set_attr("id", "gamma".to_owned());
        }
        dom.note_index_attr_change(
            alpha_slot,
            "id",
            Some("alpha".to_owned()),
            Some("gamma".to_owned()),
        );
        assert!(!idx.contains(&dom, None, "alpha"));
        assert_eq!(idx.lookup(&dom, None, "gamma").len(), 1);
        assert_eq!(idx.rebuild_count, 2);

        // Removing the element invalidates the index.
        dom.detach(alpha_slot);
        assert!(!idx.contains(&dom, None, "gamma"));
        assert_eq!(idx.rebuild_count, 3);
    }
}
