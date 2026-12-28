//! Incremental style recomputation and cached `BoxTree` layout execution for `doc_layout_cache`.

use std::sync::Arc;

use crate::css::{
    ComputedStyle, InteractionState, MediaEnv, PseudoStyleMap, StyleMap, compute_pseudo_styles,
    pseudo_styles_box_tree_unchanged, recompute_styles_incremental_with_damage_split,
};
use crate::font_face::FontFaceRegistry;
use crate::images::DecodedImageCache;
use crate::layout::{CachedBoxTree, ConstraintSpace, FontContext, PlacedChild, Viewport};

use super::doc_layout_cache::{DocLayoutEntry, LayoutCacheKey};

#[allow(clippy::too_many_arguments)]
fn rebuild_and_layout_box_tree(
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    styles: &StyleMap,
    pseudo_styles: &PseudoStyleMap,
    vm_font_faces: Option<&FontFaceRegistry>,
    vm_images: Option<&DecodedImageCache>,
    prev: Option<&DocLayoutEntry>,
    transfer_dirty: Option<(&mut Vec<u32>, &[u32])>,
    vp: Viewport,
) -> (CachedBoxTree, Option<PlacedChild>) {
    let (images, base_url) = if doc_id.is_none() {
        (
            state.layout_resources.images.as_deref().or(vm_images),
            state.base_url.as_deref(),
        )
    } else {
        (vm_images, None)
    };
    let pseudos = (!pseudo_styles.is_empty()).then_some(pseudo_styles);
    let mut cbt =
        CachedBoxTree::build_with_resources(&state.dom, styles, pseudos, images, base_url);
    if let Some(entry) = prev
        && let Some((self_roots, child_list_roots)) = transfer_dirty
        && (!self_roots.is_empty() || !child_list_roots.is_empty())
    {
        let _ = cbt.transfer_clean_fragments_split(
            &entry.cached_box_tree,
            &state.dom,
            self_roots,
            child_list_roots,
        );
    }
    let placed = run_cached_layout(doc_id, state, styles, vm_font_faces, vp, &mut cbt);
    (cbt, placed)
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
    let can_inc = prev.is_some();
    let prev_key = prev.as_ref().map(|entry| entry.key);
    let prev_structure_epoch = prev.as_ref().map_or(0, |entry| entry.structure_epoch);
    let prev_old_paint = prev.as_ref().is_some_and(|entry| entry.old_paint);
    let prev_runs = prev.as_ref().map_or(0, |entry| entry.relayout_runs);
    // Take ownership of `styles` before restyle so `Arc::make_mut` mutates in place.
    let mut styles = prev
        .as_mut()
        .map_or_else(Arc::default, |entry| std::mem::take(&mut entry.styles));
    let structure_epoch = state.dom.structure_epoch();
    let same_layout_inputs = prev_key.is_some_and(|pk| pk.same_layout_inputs(key));
    let same_structure = prev_key.is_some() && prev_structure_epoch == structure_epoch;
    // Advance only the independent script cursor so paint (frame_state)
    // still sees every style-dirty node since its last repaint.
    let (all_dirty, mut self_roots, child_list_roots) = state.dom.take_script_style_dirty_split();
    let full_dirty = all_dirty || !can_inc;
    let style_only = same_layout_inputs && same_structure && !full_dirty;
    let has_any_roots = !self_roots.is_empty() || !child_list_roots.is_empty();
    let mut dirty_slots = Vec::new();
    let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
    let restyle = recompute_styles_incremental_with_damage_split(
        &state.dom,
        Arc::make_mut(&mut styles),
        &self_roots,
        &child_list_roots,
        full_dirty,
        env,
        &[],
        &InteractionState::default(),
        &extra,
        &mut dirty_slots,
    );
    let mut precomputed_pseudo_styles = None;
    if style_only
        && !restyle.full_restyle
        && !restyle.box_tree_changed
        && let Some(entry) = prev
    {
        let next_pseudo = if !has_any_roots {
            entry.pseudo_styles.clone()
        } else {
            compute_pseudo_styles(&state.dom, &styles, env, &InteractionState::default())
        };
        if pseudo_styles_box_tree_unchanged(&entry.pseudo_styles, &next_pseudo) {
            return finish_style_only_layout(
                doc_id,
                state,
                styles,
                next_pseudo,
                entry,
                prev_old_paint,
                has_any_roots,
                &dirty_slots,
                vm_font_faces,
                key,
                structure_epoch,
                prev_runs,
                vp,
            );
        }
        precomputed_pseudo_styles = Some(next_pseudo);
        prev = Some(entry);
    }
    let pseudo_styles = precomputed_pseudo_styles.unwrap_or_else(|| {
        compute_pseudo_styles(&state.dom, &styles, env, &InteractionState::default())
    });
    let transfer_dirty = (same_layout_inputs && !full_dirty && !restyle.full_restyle).then(|| {
        self_roots.extend(dirty_slots);
        (&mut self_roots, child_list_roots.as_slice())
    });
    let (cbt, placed) = rebuild_and_layout_box_tree(
        doc_id,
        state,
        &styles,
        &pseudo_styles,
        vm_font_faces,
        vm_images,
        prev.as_ref(),
        transfer_dirty,
        vp,
    );
    DocLayoutEntry {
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
    }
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
    if dirty_slots.is_empty() {
        return DocLayoutEntry {
            key,
            structure_epoch,
            styles,
            pseudo_styles,
            vp: entry.vp,
            placed: entry.placed,
            layout: entry.layout,
            old_paint: prev_old_paint || has_any_roots,
            cached_box_tree: entry.cached_box_tree,
            relayout_runs: prev_runs,
        };
    }
    let mut cbt = entry.cached_box_tree;
    for &slot in dirty_slots {
        let _ = cbt.mark_slot_dirty(slot, &styles);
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
        let resolver = |style: &ComputedStyle, text: &str| {
            let fam = style.font_family.as_deref()?;
            ff.resolve_family_list_identified_for_text(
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
