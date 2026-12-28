//! Incremental style recomputation and cached `BoxTree` layout execution for `doc_layout_cache`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use crate::css::{
    ComputedStyle, InteractionState, MediaEnv, PseudoStyleMap, StyleMap, compute_pseudo_styles,
    pseudo_styles_box_tree_unchanged, recompute_styles_incremental_with_damage_split,
};
use crate::dom::SlabDom;
use crate::font_face::FontFaceRegistry;
use crate::images::DecodedImageCache;
use crate::layout::{
    CachedBoxTree, ConstraintSpace, FontContext, LayoutTree, PlacedChild, Rect, Viewport,
    fragment_to_layout_tree,
};

use super::doc_layout_cache::{DocLayoutEntry, LayoutCacheKey};

static MISMATCH_COUNT: AtomicU64 = AtomicU64::new(0);

fn check_layout_reuse_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("AXP_CHECK_LAYOUT_REUSE").is_some_and(|v| v == "1"))
}

fn check_layout_reuse_panic_enabled() -> bool {
    static PANIC: OnceLock<bool> = OnceLock::new();
    *PANIC
        .get_or_init(|| std::env::var_os("AXP_CHECK_LAYOUT_REUSE_PANIC").is_some_and(|v| v == "1"))
}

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
    let can_inc = prev.is_some();
    let (prev_key, prev_structure_epoch, prev_old_paint, prev_runs) =
        prev.as_ref().map_or((None, 0, false, 0), |e| {
            (Some(e.key), e.structure_epoch, e.old_paint, e.relayout_runs)
        });
    // Take ownership of `styles` before restyle so `Arc::make_mut` mutates in place.
    let mut styles = prev
        .as_mut()
        .map_or_else(Arc::default, |e| std::mem::take(&mut e.styles));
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
    let interaction_state = InteractionState::default();
    let restyle = recompute_styles_incremental_with_damage_split(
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
    if style_only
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
    let transfer_dirty = if same_layout_inputs && !full_dirty && !restyle.full_restyle {
        self_roots.extend(dirty_slots);
        Some((self_roots.as_slice(), child_list_roots.as_slice()))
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
    compare_layout_trees(&state.dom, reused_tree, &fresh_tree);
}

fn compare_layout_trees(dom: &SlabDom, reused: &LayoutTree, fresh: &LayoutTree) {
    let mut mismatched = false;
    for slot in dom.iter_slots() {
        let Some(tag) = slot.tag() else {
            continue;
        };
        if !dom.is_connected(slot.slot_index) {
            continue;
        }
        let reused_rect = reused.get(slot.slot_index).map(|b| b.bounds);
        let fresh_rect = fresh.get(slot.slot_index).map(|b| b.bounds);
        if !rects_match(reused_rect, fresh_rect) {
            let _ = MISMATCH_COUNT.fetch_add(1, Ordering::Relaxed);
            eprintln!(
                "[AXP_CHECK_LAYOUT_REUSE] MISMATCH slot={} tag={} reused={} fresh={}",
                slot.slot_index,
                tag,
                fmt_opt_rect(reused_rect),
                fmt_opt_rect(fresh_rect),
            );
            mismatched = true;
        }
    }
    if mismatched && check_layout_reuse_panic_enabled() {
        std::process::exit(1);
    }
}

fn rects_match(a: Option<Rect>, b: Option<Rect>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(ra), Some(rb)) => {
            (ra.x - rb.x).abs() <= 0.5
                && (ra.y - rb.y).abs() <= 0.5
                && (ra.width - rb.width).abs() <= 0.5
                && (ra.height - rb.height).abs() <= 0.5
        }
        _ => false,
    }
}

fn fmt_opt_rect(rect: Option<Rect>) -> String {
    match rect {
        Some(r) => format!("({:.2},{:.2},{:.2},{:.2})", r.x, r.y, r.width, r.height),
        None => "None".to_owned(),
    }
}
