//! Pre-cascade shared computed style cache for identical sibling elements.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::dom::NodeSlot;

use super::custom_props::CustomPropScope;
use super::style_eq::{hash_computed_style, style_eq_bits};
use super::style_map::{FxHashMap, FxHasher};
use super::types::ComputedStyle;

/// Maximum number of cached entries retained during one cascade pass.
const MAX_SHARE_ENTRIES: usize = 1024;

/// Maximum collision-chain entries stored under a single hash bucket.
const MAX_BUCKET_LEN: usize = 8;

/// Key fields describing a shareable element lookup before cascade runs.
pub(super) struct StyleShareKey<'a> {
    pub(super) tag: &'a str,
    pub(super) nested_list: bool,
    pub(super) is_root: bool,
    pub(super) matched_rules: &'a [(usize, usize)],
    pub(super) parent_style: &'a ComputedStyle,
    pub(super) parent_props_id: u64,
}

struct StyleShareEntry {
    tag: Box<str>,
    nested_list: bool,
    is_root: bool,
    matched_rules: Box<[(usize, usize)]>,
    parent_props_id: u64,
    parent_style: ComputedStyle,
    style: ComputedStyle,
    own_props: Option<Arc<CustomPropScope>>,
}

/// Bounded pass-local cache mapping element signatures to resolved styles.
#[derive(Default)]
pub(super) struct StyleShareCache {
    buckets: FxHashMap<u64, Vec<StyleShareEntry>>,
    entry_count: usize,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

impl StyleShareCache {
    /// Compute the lookup hash for `key`.
    pub(super) fn hash_key(key: &StyleShareKey<'_>) -> u64 {
        let mut h = FxHasher::default();
        for b in key.tag.bytes() {
            h.write_u8(b.to_ascii_lowercase());
        }
        h.write_u8(0xff);
        key.nested_list.hash(&mut h);
        key.is_root.hash(&mut h);
        key.parent_props_id.hash(&mut h);
        hash_computed_style(key.parent_style).hash(&mut h);
        key.matched_rules.len().hash(&mut h);
        for &(rule_idx, scope_dist) in key.matched_rules {
            rule_idx.hash(&mut h);
            scope_dist.hash(&mut h);
        }
        h.finish()
    }

    /// Look up a cached `(ComputedStyle, own_props)` for `key`.
    pub(super) fn lookup(
        &mut self,
        hash: u64,
        key: &StyleShareKey<'_>,
    ) -> Option<(ComputedStyle, Option<Arc<CustomPropScope>>)> {
        if let Some(bucket) = self.buckets.get(&hash) {
            for entry in bucket {
                if entry.matches(key) {
                    #[cfg(test)]
                    {
                        self.hits = self.hits.saturating_add(1);
                    }
                    return Some((entry.style.clone(), entry.own_props.clone()));
                }
            }
        }
        #[cfg(test)]
        {
            self.misses = self.misses.saturating_add(1);
        }
        None
    }

    /// Insert a resolved element style into the cache if eligible and within bounds.
    pub(super) fn insert(
        &mut self,
        hash: u64,
        key: &StyleShareKey<'_>,
        style: &ComputedStyle,
        own_props: Option<&Arc<CustomPropScope>>,
    ) {
        if self.entry_count >= MAX_SHARE_ENTRIES {
            return;
        }
        if !style.transitions.is_empty() || style.animation.is_some() {
            return;
        }
        let bucket = self.buckets.entry(hash).or_default();
        if bucket.len() >= MAX_BUCKET_LEN {
            return;
        }
        if bucket.iter().any(|entry| entry.matches(key)) {
            return;
        }
        bucket.push(StyleShareEntry {
            tag: key.tag.to_ascii_lowercase().into_boxed_str(),
            nested_list: key.nested_list,
            is_root: key.is_root,
            matched_rules: key.matched_rules.to_vec().into_boxed_slice(),
            parent_props_id: key.parent_props_id,
            parent_style: key.parent_style.clone(),
            style: style.clone(),
            own_props: own_props.cloned(),
        });
        self.entry_count = self.entry_count.saturating_add(1);
    }

    #[cfg(test)]
    pub(super) fn stats(&self) -> (usize, usize) {
        (self.hits, self.misses)
    }
}

impl StyleShareEntry {
    fn matches(&self, key: &StyleShareKey<'_>) -> bool {
        self.is_root == key.is_root
            && self.nested_list == key.nested_list
            && self.parent_props_id == key.parent_props_id
            && self.tag.eq_ignore_ascii_case(key.tag)
            && self.matched_rules.as_ref() == key.matched_rules
            && style_eq_bits(&self.parent_style, key.parent_style)
    }
}

/// Return `true` when `slot` and `tag` are eligible for pre-cascade style sharing.
pub(super) fn can_share_element_style(slot: &NodeSlot, tag: &str) -> bool {
    if is_attr_dependent_ua_tag(tag) {
        return false;
    }
    if slot.attr("style").is_some() {
        return false;
    }
    !has_presentational_attr(slot)
}

/// Return `true` when `slot` carries any HTML presentational attribute.
pub(super) fn has_presentational_attr(slot: &NodeSlot) -> bool {
    slot.attrs.iter().any(|(name, _)| {
        let lower = name.to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "color"
                | "bgcolor"
                | "background"
                | "align"
                | "valign"
                | "width"
                | "height"
                | "border"
                | "cellpadding"
                | "cellspacing"
                | "size"
                | "face"
                | "nowrap"
                | "hidden"
                | "dir"
                | "colspan"
                | "rowspan"
                | "hspace"
                | "vspace"
                | "frame"
                | "rules"
                | "text"
                | "link"
                | "vlink"
                | "alink"
                | "marginwidth"
                | "marginheight"
                | "topmargin"
                | "leftmargin"
                | "rightmargin"
                | "bottommargin"
                | "start"
                | "reversed"
                | "value"
                | "type"
                | "open"
                | "disabled"
                | "checked"
                | "selected"
                | "multiple"
                | "rows"
                | "cols"
        )
    })
}

/// Return `true` when `tag` has attribute-dependent user-agent default styling.
fn is_attr_dependent_ua_tag(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "input"
            | "button"
            | "select"
            | "textarea"
            | "ol"
            | "li"
            | "ul"
            | "table"
            | "td"
            | "th"
            | "details"
            | "summary"
            | "dialog"
            | "hr"
            | "img"
            | "svg"
            | "video"
            | "audio"
            | "canvas"
            | "iframe"
            | "a"
            | "area"
            | "link"
            | "progress"
            | "meter"
            | "fieldset"
            | "legend"
            | "option"
            | "optgroup"
            | "pre"
            | "col"
            | "colgroup"
            | "font"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::at_rules::MediaEnv;
    use crate::css::cascade::{
        CascadeContext, CascadeScratch, resolve_element_style_with_after_change,
    };
    use crate::css::rule_index::get_or_compile_ruleset;
    use crate::css::types::InteractionState;
    use crate::dom::{NodeKind, parse_html_chunked};

    fn resolve_children_of_container(html: &str) -> (Vec<ComputedStyle>, (usize, usize)) {
        let dom = parse_html_chunked(html);
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let compiled = get_or_compile_ruleset(&dom, &env, &[]);
        let cctx = CascadeContext {
            rules: &compiled.rules,
            rule_set: &compiled.rule_set,
            properties: &compiled.properties,
            keyframes: &compiled.keyframes,
            state: &state,
            env: &env,
            before: None,
        };
        let mut scratch = CascadeScratch::default();
        scratch.rule_scratch.ensure_len(compiled.rules.len());
        let parent_style = ComputedStyle::default();
        let container_idx = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("box"))
            .map(|s| s.slot_index)
            .expect("container #box must exist");
        let container = dom.get(container_idx).expect("container slot must exist");
        let mut resolved = Vec::new();
        for &child_idx in &container.children {
            let slot = dom.get(child_idx).expect("child slot");
            if let NodeKind::Element { tag } = &slot.kind {
                let (style, _, _) = resolve_element_style_with_after_change(
                    &dom,
                    slot,
                    tag,
                    &parent_style,
                    &parent_style,
                    None,
                    &cctx,
                    &[],
                    &mut scratch,
                    super::super::transition_pass::StyleBefore::Unknown,
                );
                resolved.push(style);
            }
        }
        (resolved, scratch.style_share.stats())
    }

    #[test]
    fn fifty_identical_siblings_hit_cache_49_times() {
        let mut html =
            String::from("<style>.row { color: #123456; padding: 4px; }</style><div id=\"box\">");
        for _ in 0..50 {
            html.push_str("<div class=\"row\">x</div>");
        }
        html.push_str("</div>");

        let (styles, (hits, misses)) = resolve_children_of_container(&html);
        assert_eq!(styles.len(), 50);
        assert_eq!(misses, 1);
        assert_eq!(hits, 49);
        let first = &styles[0];
        for style in &styles[1..] {
            assert!(style_eq_bits(first, style));
        }
    }

    #[test]
    fn inline_presentational_diff_rules_and_transitions_bypass_cache() {
        let html = concat!(
            "<style>",
            ".row { color: rgb(1, 2, 3); }",
            ".alt { color: rgb(4, 5, 6); }",
            ".anim { transition: opacity 200ms linear; opacity: 0.5; }",
            "</style>",
            "<div id=\"box\">",
            "<div class=\"row\">a</div>",
            "<div class=\"row\">b</div>",
            "<div class=\"row\" style=\"margin-top: 8px\">c</div>",
            "<div class=\"row\" align=\"center\">d</div>",
            "<div class=\"alt\">e</div>",
            "<div class=\"anim\">f</div>",
            "<div class=\"anim\">g</div>",
            "</div>",
        );

        let (styles, (hits, misses)) = resolve_children_of_container(html);
        assert_eq!(styles.len(), 7);
        // .row a (miss), .row b (hit), inline c (bypass), align d (bypass),
        // .alt e (miss), .anim f (miss, not inserted), .anim g (miss, not inserted).
        assert_eq!(hits, 1);
        assert_eq!(misses, 4);
        assert!(style_eq_bits(&styles[0], &styles[1]));
        assert_eq!(styles[2].margin.top, 8.0);
        assert_ne!(styles[0].text_align, styles[3].text_align);
        assert_ne!(styles[0].color, styles[4].color);
        assert!(!styles[5].transitions.is_empty());
        assert!(!styles[6].transitions.is_empty());
    }
}
