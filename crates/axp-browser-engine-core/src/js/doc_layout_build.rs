//! Incremental style recomputation and cached `BoxTree` layout execution for `doc_layout_cache`.

use std::borrow::Cow;
use std::sync::Arc;

use crate::css::{
    ComputedStyle, InteractionState, MediaEnv, PseudoStyleMap, StyleMap, compute_pseudo_styles,
    pseudo_styles_box_tree_unchanged, recompute_styles_incremental_with_damage_detailed,
    recompute_styles_incremental_with_damage_split,
};
use crate::dom::{NO_NODE, SlabDom};
use crate::font_face::{
    FontFaceLoadState, FontFaceRegistry, FontFaceRule, FontFaceSrc, parse_font_face_rule,
};
use crate::images::DecodedImageCache;
use crate::layout::{
    CachedBoxTree, ConstraintSpace, FontContext, LayoutTree, PlacedChild, Viewport,
    fragment_to_layout_tree,
};

use super::doc_layout_cache::{DocLayoutEntry, LayoutCacheKey};
use super::doc_layout_verify::{check_layout_reuse_enabled, verify_layout_reuse_result};

#[allow(clippy::too_many_arguments)]
fn rebuild_and_layout_box_tree(
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    styles: &StyleMap,
    pseudo_styles: &PseudoStyleMap,
    vm_font_faces: Option<&FontFaceRegistry>,
    vm_images: Option<&DecodedImageCache>,
    prev: Option<DocLayoutEntry>,
    transfer_dirty: Option<(&[u32], &[u32])>,
    vp: Viewport,
) -> (CachedBoxTree, Option<PlacedChild>, bool) {
    let (images, base_url) = if doc_id.is_none() {
        (
            state.layout_resources.images.as_deref().or(vm_images),
            state.base_url.as_deref(),
        )
    } else {
        (vm_images, None)
    };
    let pseudos = (!pseudo_styles.is_empty()).then_some(pseudo_styles);
    if let Some(mut entry) = prev
        && let Some((self_roots, child_list_roots)) = transfer_dirty
        && (!self_roots.is_empty() || !child_list_roots.is_empty())
    {
        if entry.cached_box_tree.try_update_local_subtrees(
            &state.dom,
            styles,
            pseudos,
            images,
            base_url,
            self_roots,
            child_list_roots,
        ) {
            let placed = run_cached_layout(
                doc_id,
                state,
                styles,
                vm_font_faces,
                vp,
                &mut entry.cached_box_tree,
            );
            return (entry.cached_box_tree, placed, true);
        }
        let mut cbt =
            CachedBoxTree::build_with_resources(&state.dom, styles, pseudos, images, base_url);
        let _ = cbt.transfer_clean_fragments_split(
            &entry.cached_box_tree,
            &state.dom,
            self_roots,
            child_list_roots,
        );
        let placed = run_cached_layout(doc_id, state, styles, vm_font_faces, vp, &mut cbt);
        return (cbt, placed, true);
    }
    let mut cbt =
        CachedBoxTree::build_with_resources(&state.dom, styles, pseudos, images, base_url);
    let placed = run_cached_layout(doc_id, state, styles, vm_font_faces, vp, &mut cbt);
    (cbt, placed, false)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_or_update_doc_layout(
    doc_id: Option<u32>,
    state: &mut crate::js::dom_bridge::DomBridgeState,
    env: &MediaEnv,
    adopted: &[String],
    vm_font_faces: Option<&FontFaceRegistry>,
    vm_images: Option<&DecodedImageCache>,
    prev: Option<DocLayoutEntry>,
    key: LayoutCacheKey,
    vp: Viewport,
) -> DocLayoutEntry {
    let mut prev = prev.filter(|entry| entry.key.same_style_inputs(key));
    let (prev_key, prev_structure_epoch, prev_old_paint, prev_runs) =
        prev.as_ref().map_or((None, 0, false, 0), |e| {
            (Some(e.key), e.structure_epoch, e.old_paint, e.relayout_runs)
        });
    // Take ownership of `styles` before restyle so `Arc::make_mut` mutates in place.
    let mut styles = prev
        .as_mut()
        .map_or_else(Arc::default, |e| std::mem::take(&mut e.styles));
    let structure_epoch = state.dom.structure_epoch();
    // Advance only the independent script cursor so paint (frame_state)
    // still sees every style-dirty node since its last repaint.
    let (all_dirty, mut self_roots, child_list_roots) =
        state.dom.take_script_style_dirty_detailed();
    let full_dirty = all_dirty || prev.is_none();
    let same_layout_inputs = prev_key.is_some_and(|pk| pk.same_layout_inputs(key));
    let style_only = same_layout_inputs && prev_structure_epoch == structure_epoch && !full_dirty;
    let has_any_roots = !self_roots.is_empty() || !child_list_roots.is_empty();
    let mut dirty_slots = Vec::new();
    let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
    let interaction_state = InteractionState::default();
    let restyle = recompute_styles_incremental_with_damage_detailed(
        &state.dom,
        Arc::make_mut(&mut styles),
        &self_roots,
        &child_list_roots,
        full_dirty,
        env,
        &[],
        &interaction_state,
        &extra,
        &mut dirty_slots,
    );
    let mut precomputed_pseudo_styles = None;
    let need_cis = styles_or_cache_need_cis(&state.dom, &styles);
    if !need_cis
        && style_only
        && !restyle.full_restyle
        && !restyle.box_tree_changed
        && let Some(entry) = prev
    {
        let next_pseudo = if has_any_roots {
            compute_pseudo_styles(&state.dom, &styles, env, &interaction_state)
        } else {
            entry.pseudo_styles.clone()
        };
        if pseudo_styles_box_tree_unchanged(&entry.pseudo_styles, &next_pseudo) {
            return finish_and_verify_style_only(
                doc_id,
                state,
                env,
                &interaction_state,
                &extra,
                styles,
                next_pseudo,
                entry,
                prev_old_paint,
                has_any_roots,
                &dirty_slots,
                vm_font_faces,
                vm_images,
                key,
                structure_epoch,
                prev_runs,
                vp,
            );
        }
        precomputed_pseudo_styles = Some(next_pseudo);
        prev = Some(entry);
    }
    let pseudo_styles = precomputed_pseudo_styles
        .unwrap_or_else(|| compute_pseudo_styles(&state.dom, &styles, env, &interaction_state));
    if need_cis {
        #[rustfmt::skip]
        return run_cis_layout(doc_id, state, styles, pseudo_styles, vm_font_faces, vm_images, key, structure_epoch, prev_runs, vp);
    }
    let child_list_slots: Vec<u32> = child_list_roots.iter().map(|&(s, _)| s).collect();
    let transfer_dirty = if same_layout_inputs && !full_dirty && !restyle.full_restyle {
        self_roots.extend(dirty_slots);
        Some((self_roots.as_slice(), child_list_slots.as_slice()))
    } else {
        None
    };
    build_and_verify_rebuild(
        doc_id,
        state,
        env,
        &interaction_state,
        styles,
        pseudo_styles,
        &extra,
        vm_font_faces,
        vm_images,
        prev,
        transfer_dirty,
        !full_dirty && !restyle.full_restyle,
        key,
        structure_epoch,
        prev_runs,
        vp,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_and_verify_rebuild(
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    env: &MediaEnv,
    interaction_state: &InteractionState,
    styles: Arc<StyleMap>,
    pseudo_styles: PseudoStyleMap,
    extra: &[&str],
    vm_font_faces: Option<&FontFaceRegistry>,
    vm_images: Option<&DecodedImageCache>,
    prev: Option<DocLayoutEntry>,
    transfer_dirty: Option<(&[u32], &[u32])>,
    allow_verify: bool,
    key: LayoutCacheKey,
    structure_epoch: u64,
    prev_runs: u64,
    vp: Viewport,
) -> DocLayoutEntry {
    let (cbt, placed, transferred) = rebuild_and_layout_box_tree(
        doc_id,
        state,
        &styles,
        &pseudo_styles,
        vm_font_faces,
        vm_images,
        prev,
        transfer_dirty,
        vp,
    );
    let result = DocLayoutEntry {
        key,
        structure_epoch,
        styles,
        pseudo_styles,
        vp,
        placed,
        layout: None,
        old_paint: false,
        cached_box_tree: cbt,
        relayout_runs: prev_runs.saturating_add(1),
    };
    maybe_verify_layout_reuse(
        transferred || allow_verify,
        doc_id,
        state,
        env,
        interaction_state,
        extra,
        vm_font_faces,
        vm_images,
        vp,
        &result,
    );
    result
}

#[allow(clippy::too_many_arguments)]
fn maybe_verify_layout_reuse(
    reused: bool,
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    env: &MediaEnv,
    interaction_state: &InteractionState,
    extra: &[&str],
    vm_font_faces: Option<&FontFaceRegistry>,
    vm_images: Option<&DecodedImageCache>,
    vp: Viewport,
    result: &DocLayoutEntry,
) {
    if reused && check_layout_reuse_enabled() {
        verify_layout_reuse(
            doc_id,
            state,
            env,
            interaction_state,
            extra,
            vm_font_faces,
            vm_images,
            vp,
            result,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_and_verify_style_only(
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    env: &MediaEnv,
    interaction_state: &InteractionState,
    extra: &[&str],
    styles: Arc<StyleMap>,
    next_pseudo: PseudoStyleMap,
    entry: DocLayoutEntry,
    prev_old_paint: bool,
    has_any_roots: bool,
    dirty_slots: &[u32],
    vm_font_faces: Option<&FontFaceRegistry>,
    vm_images: Option<&DecodedImageCache>,
    key: LayoutCacheKey,
    structure_epoch: u64,
    prev_runs: u64,
    vp: Viewport,
) -> DocLayoutEntry {
    let result = finish_style_only_layout(
        doc_id,
        state,
        styles,
        next_pseudo,
        entry,
        prev_old_paint,
        has_any_roots,
        dirty_slots,
        vm_font_faces,
        key,
        structure_epoch,
        prev_runs,
        vp,
    );
    maybe_verify_layout_reuse(
        true,
        doc_id,
        state,
        env,
        interaction_state,
        extra,
        vm_font_faces,
        vm_images,
        vp,
        &result,
    );
    result
}

#[allow(clippy::too_many_arguments)]
fn finish_style_only_layout(
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    styles: Arc<StyleMap>,
    pseudo_styles: PseudoStyleMap,
    entry: DocLayoutEntry,
    prev_old_paint: bool,
    has_any_roots: bool,
    dirty_slots: &[u32],
    vm_font_faces: Option<&FontFaceRegistry>,
    key: LayoutCacheKey,
    structure_epoch: u64,
    prev_runs: u64,
    vp: Viewport,
) -> DocLayoutEntry {
    let mut cbt = entry.cached_box_tree;
    let pseudo_dirty_slots = cbt.sync_pseudo_styles(&pseudo_styles);
    if dirty_slots.is_empty() && pseudo_dirty_slots.is_empty() {
        return DocLayoutEntry {
            key,
            structure_epoch,
            styles,
            pseudo_styles,
            vp: entry.vp,
            placed: entry.placed,
            layout: entry.layout,
            old_paint: prev_old_paint || has_any_roots,
            cached_box_tree: cbt,
            relayout_runs: prev_runs,
        };
    }
    for &slot in dirty_slots {
        cbt.mark_slot_dirty_to_root(slot);
    }
    for slot in pseudo_dirty_slots {
        cbt.mark_slot_dirty_to_root(slot);
    }
    let placed = run_cached_layout(doc_id, state, &styles, vm_font_faces, vp, &mut cbt);
    DocLayoutEntry {
        key,
        structure_epoch,
        styles,
        pseudo_styles,
        vp,
        placed,
        layout: None,
        old_paint: prev_old_paint,
        cached_box_tree: cbt,
        relayout_runs: prev_runs.saturating_add(1),
    }
}

fn styles_or_cache_need_cis(dom: &SlabDom, styles: &StyleMap) -> bool {
    crate::layout::has_cis_entries(dom)
        || styles.iter().any(|(_, s)| {
            s.contain_intrinsic_width.is_auto()
                || s.contain_intrinsic_height.is_auto()
                || s.is_size_contained()
        })
}

#[allow(clippy::too_many_arguments)]
fn run_cis_layout(
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    styles: Arc<StyleMap>,
    pseudo_styles: PseudoStyleMap,
    vm_font_faces: Option<&FontFaceRegistry>,
    vm_images: Option<&DecodedImageCache>,
    key: LayoutCacheKey,
    structure_epoch: u64,
    prev_runs: u64,
    vp: Viewport,
) -> DocLayoutEntry {
    let (images, base_url) = if doc_id.is_none() {
        (
            state.layout_resources.images.as_deref().or(vm_images),
            state.base_url.as_deref(),
        )
    } else {
        (vm_images, None)
    };
    let pseudos = (!pseudo_styles.is_empty()).then_some(&pseudo_styles);
    let cis_styles = crate::layout::prepare_cis_styles(&state.dom, &styles);
    let effective_styles = cis_styles.as_ref().unwrap_or(&styles);
    let mut cbt = CachedBoxTree::build_with_resources(
        &state.dom,
        effective_styles,
        pseudos,
        images,
        base_url,
    );
    let placed = run_cached_layout(doc_id, state, effective_styles, vm_font_faces, vp, &mut cbt);
    let layout = materialize_layout_tree(&cbt, placed.as_ref(), &state.dom, effective_styles, vp);
    crate::layout::record_cis_from_layout(&state.dom, &styles, &layout);
    DocLayoutEntry {
        key,
        structure_epoch,
        styles,
        pseudo_styles,
        vp,
        placed,
        layout: Some(Arc::new(layout)),
        old_paint: false,
        cached_box_tree: cbt,
        relayout_runs: prev_runs.saturating_add(1),
    }
}

fn run_cached_layout(
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    styles: &StyleMap,
    vm_font_faces: Option<&FontFaceRegistry>,
    vp: Viewport,
    cbt: &mut CachedBoxTree,
) -> Option<PlacedChild> {
    let space = ConstraintSpace::from_viewport(vp);
    let font_faces = doc_id
        .is_none()
        .then_some(
            state
                .layout_resources
                .font_faces
                .as_deref()
                .or(vm_font_faces),
        )
        .flatten()
        .filter(|ff| !ff.faces().is_empty());
    if let Some(ff) = font_faces {
        let effective_ff = augment_dynamic_font_faces(&state.dom, state.base_url.as_deref(), ff);
        let resolver = |style: &ComputedStyle, text: &str| {
            let fam = style.font_family.as_deref()?;
            effective_ff.resolve_family_list_identified_for_text(
                fam,
                style.font_weight,
                style.font_italic,
                Some(text),
            )
        };
        let fonts = FontContext {
            font: None,
            font_id: None,
            resolve_font: Some(&resolver),
        };
        cbt.layout_with_fonts(styles, space, fonts)
    } else {
        cbt.layout_with_fonts(styles, space, FontContext::default())
    }
}

fn augment_dynamic_font_faces<'a>(
    dom: &SlabDom,
    base_url: Option<&str>,
    base_ff: &'a FontFaceRegistry,
) -> Cow<'a, FontFaceRegistry> {
    let style_slots = dom.style_slots();
    if style_slots.is_empty() {
        return Cow::Borrowed(base_ff);
    }
    let doc_slot = dom.document_slot();
    let mut reg = Cow::Borrowed(base_ff);
    for &slot_idx in style_slots {
        if !is_connected_active_style(dom, doc_slot, slot_idx) {
            continue;
        }
        let css = dom.text_content(slot_idx);
        if !contains_font_face_at_rule(&css) {
            continue;
        }
        for block in extract_font_face_blocks(&css) {
            let Some(mut rule) = parse_font_face_rule(block) else {
                continue;
            };
            if reg.contains_rule(&rule) {
                continue;
            }
            if let Some((bytes, font_id)) = find_loaded_face_by_url(base_ff, base_url, &rule) {
                rule.bytes = Some(bytes);
                rule.font_id = Some(font_id);
                rule.load_state = FontFaceLoadState::Loaded;
                reg.to_mut().register(rule);
            }
        }
    }
    reg
}

fn is_connected_active_style(dom: &SlabDom, doc_slot: u32, style_slot: u32) -> bool {
    if dom
        .get(style_slot)
        .is_some_and(|s| s.attr("disabled").is_some())
    {
        return false;
    }
    let mut cur = style_slot;
    for _ in 0..256 {
        let Some(slot) = dom.get(cur) else {
            return false;
        };
        if cur == doc_slot {
            return true;
        }
        if slot.parent == NO_NODE {
            return false;
        }
        cur = slot.parent;
    }
    false
}

fn contains_font_face_at_rule(css: &str) -> bool {
    css.as_bytes()
        .windows(10)
        .any(|w| w.eq_ignore_ascii_case(b"@font-face"))
}

fn extract_font_face_blocks(css: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let bytes = css.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i = i.saturating_add(2);
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = css[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |rel| i + 2 + rel + 2);
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == b'@'
            && bytes
                .get(i..i + 10)
                .is_some_and(|w| w.eq_ignore_ascii_case(b"@font-face"))
        {
            let mut j = i + 10;
            while let Some(&c) = bytes.get(j) {
                if c.is_ascii_whitespace() {
                    j += 1;
                } else {
                    break;
                }
            }
            if bytes.get(j) == Some(&b'{')
                && let Some(end) = find_closing_brace(css, j + 1)
            {
                blocks.push(&css[j + 1..end]);
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    blocks
}

fn find_closing_brace(css: &str, start: usize) -> Option<usize> {
    let bytes = css.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i = i.saturating_add(2);
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = css[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |rel| i + 2 + rel + 2);
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'}' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn resolve_font_face_url(base_url: Option<&str>, raw: &str) -> String {
    let trimmed = raw.trim();
    if url::Url::parse(trimmed).is_ok() {
        return trimmed.to_owned();
    }
    base_url
        .and_then(|base| url::Url::parse(base).ok())
        .and_then(|base| base.join(trimmed).ok())
        .map_or_else(|| trimmed.to_owned(), |u| u.to_string())
}

fn find_loaded_face_by_url(
    base_ff: &FontFaceRegistry,
    base_url: Option<&str>,
    rule: &FontFaceRule,
) -> Option<(Vec<u8>, crate::fonts::FontId)> {
    for src in &rule.sources {
        let FontFaceSrc::Url { url, .. } = src else {
            continue;
        };
        let raw_target = url.trim();
        let resolved_target = resolve_font_face_url(base_url, raw_target);
        for loaded in base_ff.faces() {
            if loaded.load_state != FontFaceLoadState::Loaded {
                continue;
            }
            let (Some(bytes), Some(font_id)) = (loaded.bytes.as_ref(), loaded.font_id) else {
                continue;
            };
            let matches = loaded.sources.iter().any(|ls| {
                let FontFaceSrc::Url { url: lurl, .. } = ls else {
                    return false;
                };
                let lraw = lurl.trim();
                lraw == raw_target || resolve_font_face_url(base_url, lraw) == resolved_target
            });
            if matches {
                return Some((bytes.clone(), font_id));
            }
        }
    }
    None
}

fn materialize_layout_tree(
    cbt: &CachedBoxTree,
    placed: Option<&PlacedChild>,
    dom: &SlabDom,
    styles: &StyleMap,
    vp: Viewport,
) -> LayoutTree {
    match placed {
        Some(root) => fragment_to_layout_tree(&cbt.tree, root, dom, styles, vp),
        None => LayoutTree::new(vp, Vec::new(), dom.slot_capacity()),
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_layout_reuse(
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    env: &MediaEnv,
    interaction_state: &InteractionState,
    extra: &[&str],
    vm_font_faces: Option<&FontFaceRegistry>,
    vm_images: Option<&DecodedImageCache>,
    vp: Viewport,
    reused: &DocLayoutEntry,
) {
    let mut fresh_styles = StyleMap::default();
    let fresh_pseudos = {
        let _ro_transitions = crate::css::ReadOnlyTransitionsGuard::enter();
        let _ = recompute_styles_incremental_with_damage_split(
            &state.dom,
            &mut fresh_styles,
            &[],
            &[],
            true,
            env,
            &[],
            interaction_state,
            extra,
            &mut Vec::new(),
        );
        compute_pseudo_styles(&state.dom, &fresh_styles, env, interaction_state)
    };
    let (fresh_cbt, fresh_placed, _) = rebuild_and_layout_box_tree(
        doc_id,
        state,
        &fresh_styles,
        &fresh_pseudos,
        vm_font_faces,
        vm_images,
        None,
        None,
        vp,
    );
    let fresh_tree = materialize_layout_tree(
        &fresh_cbt,
        fresh_placed.as_ref(),
        &state.dom,
        &fresh_styles,
        vp,
    );
    let materialized = reused.layout.is_none().then(|| {
        materialize_layout_tree(
            &reused.cached_box_tree,
            reused.placed.as_ref(),
            &state.dom,
            &reused.styles,
            reused.vp,
        )
    });
    let reused_tree = match (reused.layout.as_deref(), materialized.as_ref()) {
        (Some(tree), _) => tree,
        (None, Some(tree)) => tree,
        (None, None) => return,
    };
    let reused_pseudo = reused
        .placed
        .as_ref()
        .map(|p| (&reused.cached_box_tree.tree, p));
    let fresh_pseudo = fresh_placed.as_ref().map(|p| (&fresh_cbt.tree, p));
    verify_layout_reuse_result(
        &state.dom,
        reused_tree,
        &fresh_tree,
        reused_pseudo,
        fresh_pseudo,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn augment_dynamic_font_faces_registers_quoted_generic_from_loaded_url() {
        let dom = crate::dom::parse_html_chunked(
            r#"<html><head><style>@font-face { font-family: "serif"; src: local(Ahem), url('/fonts/Ahem.ttf'); }</style></head><body>00000</body></html>"#,
        );

        let mut base = FontFaceRegistry::new();
        assert!(base.register_from_block(
            r#"font-family: "Ahem"; src: url("https://example.test/fonts/Ahem.ttf");"#
        ));
        assert_eq!(
            base.mark_loaded_by_url(|u| u.ends_with("/fonts/Ahem.ttf"), &[0x01, 0x02]),
            1
        );

        let augmented =
            augment_dynamic_font_faces(&dom, Some("https://example.test/css-fonts/t.html"), &base);
        assert!(matches!(augmented, Cow::Owned(_)));
        assert_eq!(
            augmented.resolve_family_list_for_text("\"serif\"", 400, false, Some("00000")),
            Some([0x01u8, 0x02].as_slice())
        );
        assert!(
            augmented
                .resolve_family_list_for_text("serif", 400, false, Some("00000"))
                .is_none()
        );
    }

    #[test]
    fn augment_dynamic_font_faces_borrows_when_no_font_face_present() {
        let dom = crate::dom::parse_html_chunked(
            r#"<html><head><style>div { color: red; }</style></head><body></body></html>"#,
        );

        let base = FontFaceRegistry::new();
        let augmented = augment_dynamic_font_faces(&dom, None, &base);
        assert!(matches!(augmented, Cow::Borrowed(_)));
    }
}
