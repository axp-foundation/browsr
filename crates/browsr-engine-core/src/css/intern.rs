//! Lightweight CSS string interner (`CssAtom`) and pre-interned selector matching.

use std::sync::Arc;

use crate::dom::NodeSlot;

use super::has_index::HasInvalidationIndex;
use super::selector::{AttrSelector, Combinator, CompoundSelector, PseudoClass, Selector};
use super::style_map::FxHashMap;

const STACK_LOWER_CAP: usize = 64;

/// Compact 32-bit interned ID for a lowercased tag name, `id` value, or class token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct CssAtom(pub(super) u32);

impl CssAtom {
    /// Sentinel value returned for tokens not present in the stylesheet interner.
    #[allow(dead_code)]
    pub(super) const UNKNOWN: Self = Self(u32::MAX);
}

/// String interner for CSS selector and element tag, `id`, and class tokens.
#[derive(Debug, Default)]
pub(super) struct CssInterner {
    strings: Vec<Arc<str>>,
    map: FxHashMap<Arc<str>, CssAtom>,
}

impl CssInterner {
    /// Create an empty interner.
    #[cfg(test)]
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Intern `s` verbatim and return its [`CssAtom`].
    pub(super) fn intern(&mut self, s: &str) -> CssAtom {
        if let Some(&atom) = self.map.get(s) {
            return atom;
        }
        let id = u32::try_from(self.strings.len()).unwrap_or(u32::MAX - 1);
        if id == u32::MAX - 1 && self.strings.len() >= (u32::MAX - 1) as usize {
            return CssAtom::UNKNOWN;
        }
        let atom = CssAtom(id);
        let shared: Arc<str> = Arc::from(s);
        self.strings.push(Arc::clone(&shared));
        self.map.insert(shared, atom);
        atom
    }

    /// Intern `s` lowercased for ASCII case-insensitive HTML tag matching.
    pub(super) fn intern_lower_ascii(&mut self, s: &str) -> CssAtom {
        if !s.bytes().any(|b| b.is_ascii_uppercase()) {
            return self.intern(s);
        }
        let lower = s.to_ascii_lowercase();
        self.intern(&lower)
    }

    /// Look up `s` without inserting it. Returns `None` if absent.
    #[inline]
    pub(super) fn get(&self, s: &str) -> Option<CssAtom> {
        self.map.get(s).copied()
    }

    /// Look up `s` ASCII-lowercased without inserting it.
    #[inline]
    pub(super) fn get_lower_ascii(&self, s: &str) -> Option<CssAtom> {
        let bytes = s.as_bytes();
        if !bytes.iter().any(|b| b.is_ascii_uppercase()) {
            return self.get(s);
        }
        if bytes.len() <= STACK_LOWER_CAP {
            let mut buf = [0u8; STACK_LOWER_CAP];
            for (dst, &src) in buf.iter_mut().zip(bytes.iter()) {
                *dst = src.to_ascii_lowercase();
            }
            let lower = std::str::from_utf8(&buf[..bytes.len()]).ok()?;
            return self.get(lower);
        }
        let lower = s.to_ascii_lowercase();
        self.get(&lower)
    }

    /// Return the string associated with `atom`, if valid.
    pub(super) fn resolve(&self, atom: CssAtom) -> Option<&str> {
        self.strings.get(atom.0 as usize).map(Arc::as_ref)
    }
}

/// Cached interned tag, id, and class-slice range for one DOM slot.
#[derive(Debug, Clone, Copy)]
pub(super) struct ElementAtoms {
    pub(super) tag: Option<CssAtom>,
    pub(super) id: Option<CssAtom>,
    class_start: u32,
    class_len: u32,
}

/// Per-restyle-pass cache of interned tag, id, and class atoms indexed by `slot_index`.
#[derive(Default)]
pub(super) struct ElementAtomCache {
    entries: Vec<Option<ElementAtoms>>,
    class_buf: Vec<CssAtom>,
}

impl ElementAtomCache {
    /// Reset cached entries while retaining backing vector capacities across passes.
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.class_buf.clear();
    }

    /// Return the allocated slot capacity of the entry vector.
    pub(super) fn entries_capacity(&self) -> usize {
        self.entries.capacity()
    }

    /// Intern (or reuse cached) atoms for `slot` with known `tag` and return
    /// `(tag_atom, id_atom, class_atoms)`.
    #[inline]
    pub(super) fn intern_slot(
        &mut self,
        slot: &NodeSlot,
        tag: &str,
        interner: &CssInterner,
    ) -> (Option<CssAtom>, Option<CssAtom>, &[CssAtom]) {
        let idx = slot.slot_index as usize;
        if idx >= self.entries.len() {
            self.entries.resize(idx.saturating_add(1), None);
        }
        if self.entries[idx].is_none() {
            let tag_atom = interner.get_lower_ascii(tag);
            let id_atom = slot.attr("id").and_then(|v| interner.get(v));
            let class_start = u32::try_from(self.class_buf.len()).unwrap_or(u32::MAX);
            if let Some(cls_attr) = slot.attr("class") {
                for tok in cls_attr.split_ascii_whitespace() {
                    if let Some(atom) = interner.get(tok) {
                        self.class_buf.push(atom);
                    }
                }
            }
            let class_end = u32::try_from(self.class_buf.len()).unwrap_or(class_start);
            self.entries[idx] = Some(ElementAtoms {
                tag: tag_atom,
                id: id_atom,
                class_start,
                class_len: class_end.saturating_sub(class_start),
            });
        }
        let Some(entry) = self.entries[idx] else {
            return (None, None, &[]);
        };
        let start = entry.class_start as usize;
        let end = start.saturating_add(entry.class_len as usize);
        let classes = self.class_buf.get(start..end).unwrap_or(&[]);
        (entry.tag, entry.id, classes)
    }

    /// Return previously interned atoms for `slot_idx` without re-reading the DOM.
    #[inline]
    pub(super) fn get_cached_atoms(
        &self,
        slot_idx: u32,
    ) -> (Option<CssAtom>, Option<CssAtom>, &[CssAtom]) {
        let Some(Some(entry)) = self.entries.get(slot_idx as usize) else {
            return (None, None, &[]);
        };
        let start = entry.class_start as usize;
        let end = start.saturating_add(entry.class_len as usize);
        let classes = self.class_buf.get(start..end).unwrap_or(&[]);
        (entry.tag, entry.id, classes)
    }

    /// Intern (or reuse cached) atoms for any element `slot` without requiring a separate `tag`.
    #[inline]
    pub(super) fn get_or_intern(
        &mut self,
        slot: &NodeSlot,
        interner: &CssInterner,
    ) -> (Option<CssAtom>, Option<CssAtom>, &[CssAtom]) {
        let Some(tag) = slot.tag() else {
            return (None, None, &[]);
        };
        self.intern_slot(slot, tag, interner)
    }
}

const MAX_SIBLING_TARGETS: usize = 64;

/// Right-side compound filter for sibling and structural invalidation rules.
#[derive(Debug, Clone, Default)]
pub(super) struct SiblingTargetFilter {
    /// True when any rule can match regardless of tag, id, or class.
    pub(super) match_all: bool,
    tags: Vec<CssAtom>,
    ids: Vec<CssAtom>,
    classes: Vec<CssAtom>,
}

impl SiblingTargetFilter {
    #[inline]
    pub(super) fn is_active(&self) -> bool {
        self.match_all || !self.tags.is_empty() || !self.ids.is_empty() || !self.classes.is_empty()
    }

    pub(super) fn record(&mut self, compound: &InternedCompound) {
        if self.match_all || compound.never_match {
            return;
        }
        if let Some(id) = compound.id {
            if !self.ids.contains(&id) {
                self.ids.push(id);
            }
        } else if let Some(&cls) = compound.classes.first() {
            if !self.classes.contains(&cls) {
                self.classes.push(cls);
            }
        } else if let Some(tag) = compound.tag {
            if !self.tags.contains(&tag) {
                self.tags.push(tag);
            }
        } else {
            self.set_match_all();
            return;
        }
        if self.tags.len() + self.ids.len() + self.classes.len() > MAX_SIBLING_TARGETS {
            self.set_match_all();
        }
    }

    fn set_match_all(&mut self) {
        self.match_all = true;
        self.tags.clear();
        self.ids.clear();
        self.classes.clear();
    }

    #[inline]
    pub(super) fn matches_slot(&self, slot: &NodeSlot, interner: &CssInterner) -> bool {
        if self.match_all {
            return true;
        }
        if !self.is_active() {
            return false;
        }
        if !self.ids.is_empty()
            && let Some(id) = slot.attr("id").and_then(|v| interner.get(v))
            && self.ids.contains(&id)
        {
            return true;
        }
        if !self.classes.is_empty()
            && let Some(cls_attr) = slot.attr("class")
            && cls_attr
                .split_ascii_whitespace()
                .filter_map(|t| interner.get(t))
                .any(|a| self.classes.contains(&a))
        {
            return true;
        }
        if !self.tags.is_empty()
            && let Some(tag) = slot.tag().and_then(|t| interner.get_lower_ascii(t))
            && self.tags.contains(&tag)
        {
            return true;
        }
        false
    }
}

/// Summary flags describing selector features that affect incremental invalidation.
#[derive(Debug, Clone, Default)]
pub(super) struct RuleInvalidationFlags {
    /// True when any selector contains `+` (outside `:has(...)`).
    pub(super) has_adj_sibling: bool,
    /// True when any selector contains `~` (outside `:has(...)`).
    pub(super) has_gen_sibling: bool,
    /// True when any selector contains `:first-child` or `:first-of-type` (outside `:has(...)`).
    pub(super) has_first_structural: bool,
    /// True when any selector contains `:nth-child`, `:nth-child(... of ...)`, or `:nth-of-type`.
    pub(super) has_pos_structural: bool,
    /// True when any selector contains `:last-child` or `:only-child` (outside `:has(...)`).
    pub(super) has_last_child: bool,
    /// True when any selector contains `:nth-last-child`, `:nth-last-child(... of ...)`,
    /// `:last-of-type`, `:only-of-type`, or `:nth-last-of-type` (outside `:has(...)`).
    pub(super) has_nth_last_structural: bool,
    /// True when any selector contains `:nth-child(... of S)` or `:nth-last-child(... of S)`.
    pub(super) has_nth_of_selector: bool,
    /// True when any sibling/structural rule appears on a non-subject compound (requiring descend).
    pub(super) has_descendant_after_sibling: bool,
    /// True when any selector contains `:empty`.
    pub(super) has_empty_pseudo: bool,
    /// True when any selector contains `:has(...)`.
    pub(super) has_has_pseudo: bool,
    /// True when any selector contains `:hover`, `:active`, or a `:focus` selector.
    pub(super) has_user_pseudo: bool,
    /// Target filter for `+` right-hand compounds.
    pub(super) adj_targets: SiblingTargetFilter,
    /// Target filter for `~` right-hand compounds.
    pub(super) gen_targets: SiblingTargetFilter,
    /// Target filter for `:first-child` / `:first-of-type` / `:nth-child` / `:nth-of-type`.
    pub(super) pos_targets: SiblingTargetFilter,
    /// Target filter for `:last-child` / `:only-child`.
    pub(super) last_targets: SiblingTargetFilter,
    /// Target filter for `:nth-last-child` / `:last-of-type` / `:only-of-type` / `:nth-last-of-type`.
    pub(super) nth_last_targets: SiblingTargetFilter,
}

impl RuleInvalidationFlags {
    /// True when mutating a child list can affect siblings' matched rules.
    #[inline]
    pub(super) fn affects_siblings(&self) -> bool {
        self.has_adj_sibling
            || self.has_gen_sibling
            || self.has_first_structural
            || self.has_pos_structural
            || self.has_last_child
            || self.has_nth_last_structural
    }

    fn note_non_subject(&mut self, is_subject: bool, in_nested_list: bool) {
        if !is_subject && !in_nested_list {
            self.has_descendant_after_sibling = true;
        }
    }

    fn record_first(&mut self, anchor: &InternedCompound, is_subject: bool, in_nested_list: bool) {
        self.has_first_structural = true;
        self.pos_targets.record(anchor);
        self.note_non_subject(is_subject, in_nested_list);
    }

    fn record_pos(&mut self, anchor: &InternedCompound, is_subject: bool, in_nested_list: bool) {
        self.has_pos_structural = true;
        self.pos_targets.record(anchor);
        self.note_non_subject(is_subject, in_nested_list);
    }

    fn record_last(&mut self, anchor: &InternedCompound, is_subject: bool, in_nested_list: bool) {
        self.has_last_child = true;
        self.last_targets.record(anchor);
        self.note_non_subject(is_subject, in_nested_list);
    }

    fn record_nth_last(
        &mut self,
        anchor: &InternedCompound,
        is_subject: bool,
        in_nested_list: bool,
    ) {
        self.has_nth_last_structural = true;
        self.nth_last_targets.record(anchor);
        self.note_non_subject(is_subject, in_nested_list);
    }
}

/// Pre-interned relative selector inside `:has(...)`.
#[derive(Debug, Clone)]
pub(super) struct InternedRelativeSelector {
    pub(super) leading_combinator: Combinator,
    pub(super) selector: InternedSelector,
}

/// Pre-interned pseudo-class predicate.
#[derive(Debug, Clone)]
pub(super) enum InternedPseudoClass {
    Is(Vec<InternedSelector>),
    Where(Vec<InternedSelector>),
    Not(Vec<InternedSelector>),
    Has {
        id: u32,
        selectors: Vec<InternedRelativeSelector>,
    },
    Root,
    Scope,
    Host,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    Empty,
    NthChild(i32, i32),
    NthLastChild(i32, i32),
    NthChildOf(super::selectors_ext::NthExpr),
    NthLastChildOf(super::selectors_ext::NthExpr),
    NthOfType(i32, i32),
    NthLastOfType(i32, i32),
    Lang(Vec<String>),
    Enabled,
    Disabled,
    Required,
    Optional,
    Valid,
    Invalid,
    ReadOnly,
    ReadWrite,
    Indeterminate,
    Hover,
    Focus,
    FocusVisible,
    FocusWithin,
    Active,
    Checked,
    Default,
    InRange,
    OutOfRange,
    PlaceholderShown,
    PopoverOpen,
    Modal,
    Link,
    Visited,
}

/// Pre-interned compound selector whose tag, id, and classes compare `u32` IDs.
#[derive(Debug, Clone, Default)]
pub(super) struct InternedCompound {
    pub(super) tag: Option<CssAtom>,
    pub(super) id: Option<CssAtom>,
    pub(super) classes: Vec<CssAtom>,
    pub(super) attrs: Vec<AttrSelector>,
    pub(super) pseudos: Vec<InternedPseudoClass>,
    pub(super) never_match: bool,
}

/// Pre-interned complex selector stored right-to-left.
#[derive(Debug, Clone)]
pub(super) struct InternedSelector {
    pub(super) subject: InternedCompound,
    pub(super) links: Vec<(Combinator, InternedCompound)>,
    pub(super) pseudo_element: Option<super::pseudo_props::PseudoElementKind>,
}

/// Compile a parsed [`Selector`] into an [`InternedSelector`], updating `interner`, `flags`,
/// and `:has(...)` invalidation metadata.
pub(super) fn compile_selector(
    selector: &Selector,
    interner: &mut CssInterner,
    flags: &mut RuleInvalidationFlags,
    next_has_id: &mut u32,
    has_index: &mut HasInvalidationIndex,
) -> InternedSelector {
    let subject = compile_compound(
        &selector.subject,
        interner,
        flags,
        next_has_id,
        has_index,
        true,
        None,
    );
    let mut links: Vec<(Combinator, InternedCompound)> = Vec::with_capacity(selector.links.len());
    for (i, (comb, compound)) in selector.links.iter().enumerate() {
        let right = if i == 0 { &subject } else { &links[i - 1].1 };
        match comb {
            Combinator::NextSibling => {
                flags.has_adj_sibling = true;
                flags.adj_targets.record(right);
                if i > 0 {
                    flags.has_descendant_after_sibling = true;
                }
            }
            Combinator::SubsequentSibling => {
                flags.has_gen_sibling = true;
                flags.gen_targets.record(right);
                if i > 0 {
                    flags.has_descendant_after_sibling = true;
                }
            }
            Combinator::Descendant | Combinator::Child => {}
        }
        links.push((
            *comb,
            compile_compound(
                compound,
                interner,
                flags,
                next_has_id,
                has_index,
                false,
                None,
            ),
        ));
    }
    InternedSelector {
        subject,
        links,
        pseudo_element: selector.pseudo_element,
    }
}

fn compile_compound(
    compound: &CompoundSelector,
    interner: &mut CssInterner,
    flags: &mut RuleInvalidationFlags,
    next_has_id: &mut u32,
    has_index: &mut HasInvalidationIndex,
    is_subject: bool,
    target_override: Option<&InternedCompound>,
) -> InternedCompound {
    let tag = compound
        .tag
        .as_deref()
        .map(|t| interner.intern_lower_ascii(t));
    let id = compound.id.as_deref().map(|v| interner.intern(v));
    let classes = compound
        .classes
        .iter()
        .map(|c| interner.intern(c))
        .collect();
    let mut compiled_compound = InternedCompound {
        tag,
        id,
        classes,
        attrs: compound.attrs.clone(),
        pseudos: Vec::with_capacity(compound.pseudos.len()),
        never_match: compound.never_match,
    };
    let anchor = target_override.unwrap_or(&compiled_compound);
    let pseudos = compound
        .pseudos
        .iter()
        .map(|p| {
            compile_pseudo(
                p,
                anchor,
                interner,
                flags,
                next_has_id,
                has_index,
                is_subject,
                target_override.is_some(),
            )
        })
        .collect();
    compiled_compound.pseudos = pseudos;
    compiled_compound
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn compile_pseudo(
    pseudo: &PseudoClass,
    anchor: &InternedCompound,
    interner: &mut CssInterner,
    flags: &mut RuleInvalidationFlags,
    next_has_id: &mut u32,
    has_index: &mut HasInvalidationIndex,
    is_subject: bool,
    in_nested_list: bool,
) -> InternedPseudoClass {
    match pseudo {
        PseudoClass::Is(list) => InternedPseudoClass::Is(compile_list(
            list,
            anchor,
            interner,
            flags,
            next_has_id,
            has_index,
            is_subject,
        )),
        PseudoClass::Where(list) => InternedPseudoClass::Where(compile_list(
            list,
            anchor,
            interner,
            flags,
            next_has_id,
            has_index,
            is_subject,
        )),
        PseudoClass::Not(list) => InternedPseudoClass::Not(compile_list(
            list,
            anchor,
            interner,
            flags,
            next_has_id,
            has_index,
            is_subject,
        )),
        PseudoClass::Has(rel_list) => {
            flags.has_has_pseudo = true;
            let id = *next_has_id;
            *next_has_id = next_has_id.saturating_add(1);
            let mut inner_flags = RuleInvalidationFlags::default();
            let selectors: Vec<InternedRelativeSelector> = rel_list
                .iter()
                .map(|r| {
                    let rel = InternedRelativeSelector {
                        leading_combinator: r.leading_combinator,
                        selector: compile_selector(
                            &r.selector,
                            interner,
                            &mut inner_flags,
                            next_has_id,
                            has_index,
                        ),
                    };
                    has_index.record(anchor, &rel);
                    rel
                })
                .collect();
            InternedPseudoClass::Has { id, selectors }
        }
        PseudoClass::Root => InternedPseudoClass::Root,
        PseudoClass::Scope => InternedPseudoClass::Scope,
        PseudoClass::Host => InternedPseudoClass::Host,
        PseudoClass::FirstChild => {
            flags.record_first(anchor, is_subject, in_nested_list);
            InternedPseudoClass::FirstChild
        }
        PseudoClass::LastChild => {
            flags.record_last(anchor, is_subject, in_nested_list);
            InternedPseudoClass::LastChild
        }
        PseudoClass::OnlyChild => {
            flags.record_first(anchor, is_subject, in_nested_list);
            flags.record_last(anchor, is_subject, in_nested_list);
            InternedPseudoClass::OnlyChild
        }
        PseudoClass::FirstOfType => {
            flags.record_first(anchor, is_subject, in_nested_list);
            InternedPseudoClass::FirstOfType
        }
        PseudoClass::LastOfType => {
            flags.record_nth_last(anchor, is_subject, in_nested_list);
            InternedPseudoClass::LastOfType
        }
        PseudoClass::OnlyOfType => {
            flags.record_first(anchor, is_subject, in_nested_list);
            flags.record_nth_last(anchor, is_subject, in_nested_list);
            InternedPseudoClass::OnlyOfType
        }
        PseudoClass::Empty => {
            flags.has_empty_pseudo = true;
            InternedPseudoClass::Empty
        }
        PseudoClass::NthChild(a, b) => {
            flags.record_pos(anchor, is_subject, in_nested_list);
            InternedPseudoClass::NthChild(*a, *b)
        }
        PseudoClass::NthLastChild(a, b) => {
            flags.record_nth_last(anchor, is_subject, in_nested_list);
            InternedPseudoClass::NthLastChild(*a, *b)
        }
        PseudoClass::NthChildOf(expr) => {
            flags.has_nth_of_selector = true;
            flags.record_pos(anchor, is_subject, in_nested_list);
            InternedPseudoClass::NthChildOf(expr.clone())
        }
        PseudoClass::NthLastChildOf(expr) => {
            flags.has_nth_of_selector = true;
            flags.record_nth_last(anchor, is_subject, in_nested_list);
            InternedPseudoClass::NthLastChildOf(expr.clone())
        }
        PseudoClass::NthOfType(a, b) => {
            flags.record_pos(anchor, is_subject, in_nested_list);
            InternedPseudoClass::NthOfType(*a, *b)
        }
        PseudoClass::NthLastOfType(a, b) => {
            flags.record_nth_last(anchor, is_subject, in_nested_list);
            InternedPseudoClass::NthLastOfType(*a, *b)
        }
        PseudoClass::Lang(l) => InternedPseudoClass::Lang(l.clone()),
        PseudoClass::Enabled => InternedPseudoClass::Enabled,
        PseudoClass::Disabled => InternedPseudoClass::Disabled,
        PseudoClass::Required => InternedPseudoClass::Required,
        PseudoClass::Optional => InternedPseudoClass::Optional,
        PseudoClass::Valid => InternedPseudoClass::Valid,
        PseudoClass::Invalid => InternedPseudoClass::Invalid,
        PseudoClass::ReadOnly => InternedPseudoClass::ReadOnly,
        PseudoClass::ReadWrite => InternedPseudoClass::ReadWrite,
        PseudoClass::Indeterminate => InternedPseudoClass::Indeterminate,
        PseudoClass::Hover => {
            flags.has_user_pseudo = true;
            InternedPseudoClass::Hover
        }
        PseudoClass::Focus => {
            flags.has_user_pseudo = true;
            InternedPseudoClass::Focus
        }
        PseudoClass::FocusVisible => {
            flags.has_user_pseudo = true;
            InternedPseudoClass::FocusVisible
        }
        PseudoClass::FocusWithin => {
            flags.has_user_pseudo = true;
            InternedPseudoClass::FocusWithin
        }
        PseudoClass::Active => {
            flags.has_user_pseudo = true;
            InternedPseudoClass::Active
        }
        PseudoClass::Checked => InternedPseudoClass::Checked,
        PseudoClass::Default => InternedPseudoClass::Default,
        PseudoClass::InRange => InternedPseudoClass::InRange,
        PseudoClass::OutOfRange => InternedPseudoClass::OutOfRange,
        PseudoClass::PlaceholderShown => InternedPseudoClass::PlaceholderShown,
        PseudoClass::PopoverOpen => InternedPseudoClass::PopoverOpen,
        PseudoClass::Modal => InternedPseudoClass::Modal,
        PseudoClass::Link => InternedPseudoClass::Link,
        PseudoClass::Visited => InternedPseudoClass::Visited,
    }
}

fn compile_list(
    list: &[Selector],
    anchor: &InternedCompound,
    interner: &mut CssInterner,
    flags: &mut RuleInvalidationFlags,
    next_has_id: &mut u32,
    has_index: &mut HasInvalidationIndex,
    is_subject: bool,
) -> Vec<InternedSelector> {
    list.iter()
        .map(|s| {
            let subject = compile_compound(
                &s.subject,
                interner,
                flags,
                next_has_id,
                has_index,
                is_subject,
                Some(anchor),
            );
            let mut links = Vec::with_capacity(s.links.len());
            for (comb, compound) in &s.links {
                match comb {
                    Combinator::NextSibling => {
                        flags.has_adj_sibling = true;
                        flags.adj_targets.record(anchor);
                        if !is_subject {
                            flags.has_descendant_after_sibling = true;
                        }
                    }
                    Combinator::SubsequentSibling => {
                        flags.has_gen_sibling = true;
                        flags.gen_targets.record(anchor);
                        if !is_subject {
                            flags.has_descendant_after_sibling = true;
                        }
                    }
                    Combinator::Descendant | Combinator::Child => {}
                }
                links.push((
                    *comb,
                    compile_compound(
                        compound,
                        interner,
                        flags,
                        next_has_id,
                        has_index,
                        false,
                        Some(anchor),
                    ),
                ));
            }
            InternedSelector {
                subject,
                links,
                pseudo_element: s.pseudo_element,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::intern_match::selector_matches_slot_indexed;
    use crate::css::selector::parse_selector_list_strict;
    use crate::css::types::InteractionState;
    use crate::dom::{SlabDom, parse_html_chunked};

    fn find_slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id")
            .slot_index
    }

    #[test]
    fn interner_deduplicates_and_lowercases_tags() {
        let mut interner = CssInterner::new();
        let a = interner.intern_lower_ascii("DIV");
        let b = interner.intern_lower_ascii("div");
        assert_eq!(a, b);
        assert_eq!(interner.resolve(a), Some("div"));
        assert_eq!(interner.get_lower_ascii("DiV"), Some(a));
        assert_eq!(interner.get_lower_ascii("missing"), None);

        let c1 = interner.intern("Card");
        let c2 = interner.intern("Card");
        let c3 = interner.intern("card");
        assert_eq!(c1, c2);
        assert_ne!(c1, c3);
    }

    #[test]
    fn interned_selector_matches_tags_ids_classes_and_combinators() {
        let dom = parse_html_chunked(
            r#"<!doctype html><html><body>
                <section id="wrap" class="outer main">
                    <div id="first" class="item active">One</div>
                    <p id="second" class="item">Two</p>
                    <span id="third" class="tail">Three</span>
                </section>
                <div id="outside" class="item">Out</div>
            </body></html>"#,
        );
        let cases = [
            ("#wrap > DIV.item.active", "first", true),
            ("#wrap > div.item.active", "second", false),
            (".outer .item + p.item", "second", true),
            (".outer .item.active + span.tail", "third", false),
            (".outer .item ~ span.tail", "third", true),
            ("section#wrap span.tail", "outside", false),
            ("div.item", "outside", true),
        ];
        for (sel_str, target_id, expected) in cases {
            let list = parse_selector_list_strict(sel_str).expect("valid selector");
            let mut interner = CssInterner::new();
            let mut flags = RuleInvalidationFlags::default();
            let mut next_has_id = 0u32;
            let mut has_index = HasInvalidationIndex::default();
            let compiled = compile_selector(
                &list.selectors[0],
                &mut interner,
                &mut flags,
                &mut next_has_id,
                &mut has_index,
            );
            let mut cache = ElementAtomCache::default();
            let slot = find_slot_by_id(&dom, target_id);
            let matched = selector_matches_slot_indexed(
                &dom,
                slot,
                &compiled,
                &interner,
                &mut cache,
                &InteractionState::default(),
                None,
            );
            assert_eq!(matched, expected, "selector={sel_str} target={target_id}");
        }
    }
}
