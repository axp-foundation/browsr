//! Cascade resolution for `::before`, `::after`, and `::marker` pseudo-elements.

use std::cell::RefCell;
use std::collections::HashMap;

const MAX_RETAINED_ATOM_CACHE_SLOTS: usize = 65_536;

thread_local! {
    static PSEUDO_ATOM_CACHE: RefCell<ElementAtomCache> = RefCell::new(ElementAtomCache::default());
}

use crate::dom::{NodeKind, ShadowMode, SlabDom};

use super::at_rules::MediaEnv;
use super::cascade::{important_sort_key, normal_sort_key};
use super::cascade_decl::{
    CascadeOrigins, apply_inherited_fallbacks, apply_with_vars, resolves_first,
};
use super::cascade_resolve::is_set_important;
use super::counters::{CounterScope, evaluate_content_with_quotes};
use super::intern::ElementAtomCache;
use super::intern_match::{HasMatchCache, selector_matches_slot_indexed};
use super::pseudo_props::{ContentItem, ContentValue, PseudoElementKind};
use super::rule_index::{CompiledRuleSet, get_or_compile_ruleset};
use super::style_map::StyleMap;
use super::transition_pass::{
    KeyframeSource, StyleBefore, StyledBox, apply_animations, apply_css_transitions,
};
use super::types::{ComputedStyle, Display, InheritedFlags, InteractionState, StyleRule};
use super::units::LengthContext;

/// Map from `(dom_slot, PseudoElementKind)` to resolved pseudo-element [`ComputedStyle`].
pub type PseudoStyleMap = HashMap<(u32, PseudoElementKind), ComputedStyle>;

enum WalkStep {
    Enter(u32),
    Exit,
}

struct PseudoRuleBuckets {
    before: Vec<usize>,
    after: Vec<usize>,
    marker: Vec<usize>,
}

impl PseudoRuleBuckets {
    fn from_rules(rules: &[StyleRule]) -> Self {
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut marker = Vec::new();
        for (idx, rule) in rules.iter().enumerate() {
            match rule.selector.pseudo_element {
                Some(PseudoElementKind::Before) => before.push(idx),
                Some(PseudoElementKind::After) => after.push(idx),
                Some(PseudoElementKind::Marker) => marker.push(idx),
                _ => {}
            }
        }
        Self {
            before,
            after,
            marker,
        }
    }
}

/// Compute resolved `::before`, `::after`, and `::marker` styles for `dom` in document pre-order.
///
/// Tracks `counter-reset`, `counter-increment`, and `counter-set` scopes and evaluates
/// string, `attr()`, `counter()`, `counters()`, and quote `content` items.
/// Returns an empty map in O(1) when the stylesheet contains no pseudo-element rules.
#[must_use]
pub fn compute_pseudo_styles(
    dom: &SlabDom,
    styles: &StyleMap,
    env: &MediaEnv,
    state: &InteractionState,
) -> PseudoStyleMap {
    let compiled = get_or_compile_ruleset(dom, env, &[]);
    if !compiled.has_pseudo_element_rules {
        return PseudoStyleMap::new();
    }
    PSEUDO_ATOM_CACHE.with(|cell| {
        let mut atom_cache = cell.borrow_mut();
        atom_cache.clear();
        let out = compute_pseudo_styles_inner(dom, styles, env, state, &compiled, &mut atom_cache);
        atom_cache.clear();
        // Avoid retaining oversized allocations after an unusually large DOM.
        if atom_cache.entries_capacity() > MAX_RETAINED_ATOM_CACHE_SLOTS {
            *atom_cache = ElementAtomCache::default();
        }
        out
    })
}

fn compute_pseudo_styles_inner(
    dom: &SlabDom,
    styles: &StyleMap,
    env: &MediaEnv,
    state: &InteractionState,
    compiled: &CompiledRuleSet,
    atom_cache: &mut ElementAtomCache,
) -> PseudoStyleMap {
    let buckets = PseudoRuleBuckets::from_rules(&compiled.rules);
    let mut out = PseudoStyleMap::new();
    let mut counters = CounterScope::new();
    let mut has_cache = HasMatchCache::default();
    let mut stack = vec![WalkStep::Enter(dom.document_slot())];
    let default_style = ComputedStyle::default();

    while let Some(step) = stack.pop() {
        let slot_idx = match step {
            WalkStep::Exit => {
                counters.pop_scope();
                continue;
            }
            WalkStep::Enter(s) => s,
        };
        let Some(slot) = dom.get(slot_idx) else {
            continue;
        };
        match slot.kind {
            NodeKind::Document | NodeKind::ShadowRoot(ShadowMode::Open) => {
                for &child in slot.children.iter().rev() {
                    stack.push(WalkStep::Enter(child));
                }
            }
            NodeKind::Element { .. } => {
                let el_style = styles.get(&slot_idx);
                if el_style.is_some_and(|s| s.display == Display::None) {
                    continue;
                }
                let parent_style = el_style.unwrap_or(&default_style);
                counters.push_scope();
                apply_counter_ops(&mut counters, parent_style);
                resolve_element_pseudos(
                    dom,
                    slot_idx,
                    parent_style,
                    compiled,
                    &buckets,
                    env,
                    state,
                    &mut counters,
                    atom_cache,
                    &mut has_cache,
                    &mut out,
                );
                stack.push(WalkStep::Exit);
                if let Some(shadow_slot) = slot.shadow_root
                    && let Some(shadow) = dom.get(shadow_slot)
                    && matches!(shadow.kind, NodeKind::ShadowRoot(ShadowMode::Open))
                {
                    for &child in shadow.children.iter().rev() {
                        stack.push(WalkStep::Enter(child));
                    }
                } else {
                    for &child in slot.children.iter().rev() {
                        stack.push(WalkStep::Enter(child));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn apply_counter_ops(counters: &mut CounterScope, style: &ComputedStyle) {
    if !style.counter_reset.is_empty() {
        counters.reset_all(&style.counter_reset);
    }
    if !style.counter_set.is_empty() {
        counters.set_all(&style.counter_set);
    }
    if !style.counter_increment.is_empty() {
        counters.increment_all(&style.counter_increment);
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_element_pseudos(
    dom: &SlabDom,
    slot_idx: u32,
    parent_style: &ComputedStyle,
    compiled: &CompiledRuleSet,
    buckets: &PseudoRuleBuckets,
    env: &MediaEnv,
    state: &InteractionState,
    counters: &mut CounterScope,
    atom_cache: &mut ElementAtomCache,
    has_cache: &mut HasMatchCache,
    out: &mut PseudoStyleMap,
) {
    for (kind, rules) in [
        (PseudoElementKind::Before, &buckets.before),
        (PseudoElementKind::Marker, &buckets.marker),
        (PseudoElementKind::After, &buckets.after),
    ] {
        if rules.is_empty() {
            continue;
        }
        if let Some(style) = resolve_single_pseudo(
            dom,
            slot_idx,
            kind,
            parent_style,
            compiled,
            rules,
            env,
            state,
            counters,
            atom_cache,
            has_cache,
        ) {
            out.insert((slot_idx, kind), style);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_single_pseudo(
    dom: &SlabDom,
    slot_idx: u32,
    kind: PseudoElementKind,
    parent_style: &ComputedStyle,
    compiled: &CompiledRuleSet,
    rule_indices: &[usize],
    env: &MediaEnv,
    state: &InteractionState,
    counters: &mut CounterScope,
    atom_cache: &mut ElementAtomCache,
    has_cache: &mut HasMatchCache,
) -> Option<ComputedStyle> {
    let mut normal = Vec::new();
    let mut important = Vec::new();
    for &rule_idx in rule_indices {
        let Some(rule) = compiled.rules.get(rule_idx) else {
            continue;
        };
        let Some(compiled_sel) = compiled.rule_set.compiled.get(rule_idx) else {
            continue;
        };
        if !selector_matches_slot_indexed(
            dom,
            slot_idx,
            compiled_sel,
            &compiled.rule_set.interner,
            atom_cache,
            state,
            Some(has_cache),
        ) {
            continue;
        }
        let n_key = normal_sort_key(rule, usize::MAX);
        let i_key = important_sort_key(rule, usize::MAX);
        for (decl_idx, decl) in rule.declarations.iter().enumerate() {
            if decl.important {
                important.push((i_key, rule_idx, decl_idx));
            } else {
                normal.push((n_key, rule_idx, decl_idx));
            }
        }
    }
    if normal.is_empty() && important.is_empty() {
        return None;
    }
    normal.sort_by_key(|(k, _, _)| *k);
    important.sort_by_key(|(k, _, _)| *k);
    let mut style = inherited_pseudo_base(parent_style);
    let ua_base = style.clone();
    let origins = CascadeOrigins {
        parent: parent_style,
        ua: &ua_base,
        prev_layer: None,
    };
    let mut flags = InheritedFlags {
        lengths: LengthContext {
            font_size: parent_style.font_size,
            root_font_size: parent_style.root_font_size,
            viewport_width: env.viewport_width,
            viewport_height: env.viewport_height,
        },
        ..InheritedFlags::default()
    };

    let ordered: Vec<_> = normal
        .iter()
        .chain(important.iter())
        .filter_map(|&(_, r, d)| compiled.rules.get(r)?.declarations.get(d))
        .collect();
    for &decl in ordered.iter().filter(|d| resolves_first(d)) {
        apply_with_vars(&mut style, &mut flags, &origins, decl, None, None);
    }
    if !flags.font_size_set {
        style.font_size = parent_style.font_size;
        flags.font_size_set = true;
    }
    flags.lengths.font_size = style.font_size;
    flags.lengths.root_font_size = parent_style.root_font_size;
    if !flags.color_scheme_set {
        let cs = (parent_style, "color-scheme");
        super::color_value::copy_computed_color_key(&mut style, Some(cs.0), cs.1, None);
    }
    for &decl in ordered.iter().filter(|d| !resolves_first(d)) {
        apply_with_vars(&mut style, &mut flags, &origins, decl, None, None);
    }
    apply_inherited_fallbacks(&mut style, flags, parent_style);
    let styled = dom.get(slot_idx).map(|slot| StyledBox {
        dom,
        slot,
        pseudo: Some(kind),
    });
    if let Some(styled) = styled {
        // The page pass before this one started the transitions.
        let _only_read = super::anim_eval::ReadOnlyTransitionsGuard::enter();
        apply_css_transitions(styled, &mut style, flags, None, StyleBefore::Unknown);
        let source = KeyframeSource {
            keyframes: &compiled.keyframes,
            props: None,
            viewport: super::cascade::viewport_from_env(env),
            parent: parent_style,
            ua: &ua_base,
        };
        let is_important = |prop: &str| is_set_important(ordered.iter().copied(), prop);
        apply_animations(styled, &mut style, source, &is_important);
    }

    if !generates_box(kind, &style) {
        return None;
    }

    evaluate_content(&mut style, dom, slot_idx, counters);
    Some(style)
}

fn generates_box(kind: PseudoElementKind, style: &ComputedStyle) -> bool {
    match kind {
        PseudoElementKind::Before | PseudoElementKind::After => {
            matches!(style.content, ContentValue::Items(_))
        }
        PseudoElementKind::Marker => style.content != ContentValue::Normal,
        _ => true,
    }
}

/// Replace the content items of `style` with their text.
fn evaluate_content(
    style: &mut ComputedStyle,
    dom: &SlabDom,
    slot_idx: u32,
    counters: &mut CounterScope,
) {
    if let ContentValue::Items(items) = &style.content {
        if !style.counter_reset.is_empty()
            || !style.counter_set.is_empty()
            || !style.counter_increment.is_empty()
        {
            counters.push_scope();
            apply_counter_ops(counters, style);
            let evaluated =
                evaluate_content_with_quotes(items, dom, slot_idx, counters, &style.quotes);
            counters.pop_scope();
            style.content = ContentValue::Items(vec![ContentItem::String(evaluated)]);
        } else {
            let evaluated =
                evaluate_content_with_quotes(items, dom, slot_idx, counters, &style.quotes);
            style.content = ContentValue::Items(vec![ContentItem::String(evaluated)]);
        }
    }
}

fn inherited_pseudo_base(parent: &ComputedStyle) -> ComputedStyle {
    ComputedStyle {
        display: Display::Inline,
        display_computed: Some("inline".into()),
        content: ContentValue::Normal,
        color: parent.color,
        font_size: parent.font_size,
        root_font_size: parent.root_font_size,
        font_weight: parent.font_weight,
        font_italic: parent.font_italic,
        font_stretch: parent.font_stretch,
        font_family: parent.font_family.clone(),
        font_variant: parent.font_variant,
        font_feature_settings: parent.font_feature_settings.clone(),
        line_height: parent.line_height,
        text_align: parent.text_align,
        text_transform: parent.text_transform,
        white_space: parent.white_space,
        letter_spacing: parent.letter_spacing,
        word_spacing: parent.word_spacing,
        text_indent: parent.text_indent,
        text_shadows: parent.text_shadows.clone(),
        visibility: parent.visibility,
        pointer_events_none: parent.pointer_events_none,
        direction: parent.direction,
        writing_mode: parent.writing_mode,
        cursor: parent.cursor,
        quotes: parent.quotes.clone(),
        list_style_type: parent.list_style_type.clone(),
        ..ComputedStyle::default()
    }
}
