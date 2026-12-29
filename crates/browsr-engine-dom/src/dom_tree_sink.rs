//! `html5ever` `TreeSink` adapter writing parsed nodes into [`SlabDom`].

use std::borrow::Cow;
use std::cell::RefCell;

use markup5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use markup5ever::{Attribute, LocalName, Namespace, QualName};
use tendril::StrTendril;

use crate::dom::{NO_NODE, NodeKind, ShadowMode, SlabDom};

/// Node handle wrapping a slab slot and its HTML5 `QualName`.
#[derive(Clone, Debug)]
pub struct DomHandle {
    /// Slab slot index.
    pub slot: u32,
    qual_name: QualName,
}

impl DomHandle {
    /// Create a new handle for `slot` and `qual_name`.
    pub fn new(slot: u32, qual_name: QualName) -> Self {
        Self { slot, qual_name }
    }
}

fn empty_qual_name() -> QualName {
    QualName::new(None, Namespace::default(), LocalName::from(""))
}

/// `html5ever` `TreeSink` writing parsed nodes directly into a [`SlabDom`].
pub struct SlabDomSink<'a> {
    dom: RefCell<&'a mut SlabDom>,
    document: DomHandle,
    is_fragment: bool,
    template_shadows: RefCell<Vec<(u32, u32)>>,
}

impl<'a> SlabDomSink<'a> {
    /// Construct a sink targeting the root document node of `dom`.
    pub fn for_document(dom: &'a mut SlabDom) -> Self {
        let doc_slot = dom.document_slot();
        Self::new(dom, doc_slot, false)
    }

    /// Construct a sink targeting a fragment root slot in `dom`.
    pub fn for_fragment(dom: &'a mut SlabDom, frag_root: u32) -> Self {
        Self::new(dom, frag_root, true)
    }

    fn new(dom: &'a mut SlabDom, doc_slot: u32, is_fragment: bool) -> Self {
        let document = DomHandle::new(doc_slot, empty_qual_name());
        Self {
            dom: RefCell::new(dom),
            document,
            is_fragment,
            template_shadows: RefCell::new(Vec::new()),
        }
    }

    fn alloc_handle(
        &self,
        kind: NodeKind,
        attrs: Vec<(String, String)>,
        name: QualName,
    ) -> DomHandle {
        DomHandle::new(self.dom.borrow_mut().alloc_slot(kind, attrs), name)
    }
}

fn convert_attrs(attrs: Vec<Attribute>) -> Vec<(String, String)> {
    attrs
        .into_iter()
        .map(|a| (str::to_ascii_lowercase(&a.name.local), a.value.to_string()))
        .collect()
}

impl TreeSink for SlabDomSink<'_> {
    type Handle = DomHandle;
    type Output = ();
    type ElemName<'b>
        = &'b QualName
    where
        Self: 'b;

    fn finish(self) -> Self::Output {}

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        self.document.clone()
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        &target.qual_name
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        _flags: ElementFlags,
    ) -> Self::Handle {
        let kind = NodeKind::Element {
            tag: str::to_ascii_lowercase(&name.local),
        };
        self.alloc_handle(kind, convert_attrs(attrs), name)
    }

    fn create_comment(&self, text: StrTendril) -> Self::Handle {
        self.alloc_handle(
            NodeKind::Comment(text.to_string()),
            Vec::new(),
            empty_qual_name(),
        )
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Self::Handle {
        let kind = NodeKind::ProcessingInstruction {
            target: target.to_string(),
            data: data.to_string(),
        };
        self.alloc_handle(kind, Vec::new(), empty_qual_name())
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        let mut dom = self.dom.borrow_mut();
        match child {
            NodeOrText::AppendNode(handle) => dom.append_child(parent.slot, handle.slot),
            NodeOrText::AppendText(text) => {
                if let Some(last) = dom
                    .get(parent.slot)
                    .and_then(|p| p.children.last().copied())
                    && let Some(slot) = dom.get_mut(last)
                    && let NodeKind::Text(existing) = &mut slot.kind
                {
                    existing.push_str(&text);
                } else {
                    let slot = dom.alloc_slot(NodeKind::Text(text.to_string()), Vec::new());
                    dom.append_child(parent.slot, slot);
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        let has_parent = self
            .dom
            .borrow()
            .get(element.slot)
            .is_some_and(|s| s.parent != NO_NODE);
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        if !self.is_fragment {
            self.dom
                .borrow_mut()
                .append_doctype(&name, &public_id, &system_id);
        }
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        let s = self.template_shadows.borrow();
        let slot = s.iter().find_map(|&(t, r)| (t == target.slot).then_some(r));
        slot.map_or_else(|| target.clone(), |r| DomHandle::new(r, empty_qual_name()))
    }

    fn attach_declarative_shadow(
        &self,
        location: &Self::Handle,
        template: &Self::Handle,
        attrs: &[Attribute],
    ) -> bool {
        let Some(mode) = attrs.iter().find_map(|a| {
            let is_mode = str::eq_ignore_ascii_case(&a.name.local, "shadowrootmode");
            if is_mode && a.value.eq_ignore_ascii_case("open") {
                Some(ShadowMode::Open)
            } else if is_mode && a.value.eq_ignore_ascii_case("closed") {
                Some(ShadowMode::Closed)
            } else {
                None
            }
        }) else {
            return false;
        };
        if let Some(root) = self.dom.borrow_mut().attach_shadow(location.slot, mode) {
            self.template_shadows
                .borrow_mut()
                .push((template.slot, root));
            return true;
        }
        false
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x.slot == y.slot
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        if self.is_fragment {
            return;
        }
        let mut dom = self.dom.borrow_mut();
        dom.quirks_mode = mode;
        dom.bump_mutation_epoch();
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        self.dom
            .borrow_mut()
            .insert_before_sibling(sibling.slot, new_node);
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        self.dom
            .borrow_mut()
            .add_attrs_if_missing_slot(target.slot, convert_attrs(attrs));
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.dom.borrow_mut().detach(target.slot);
    }
    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        let mut dom = self.dom.borrow_mut();
        let children = dom
            .get(node.slot)
            .map_or_else(Vec::new, |slot| slot.children.clone());
        for child in children {
            dom.append_child(new_parent.slot, child);
        }
    }
}
