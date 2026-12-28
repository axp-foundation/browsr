//! Per-document layout and incremental style cache for CSSOM geometry queries.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ecmar::{EcmaResult, Vm};

use crate::css::{
    ColorScheme, ComputedStyle, InteractionState, MediaEnv, PseudoStyleMap, StyleMap,
    compute_pseudo_styles, needs_full_restyle, recompute_styles_incremental_with_damage,
};
use crate::dom::SlabDom;
use crate::font_face::FontFaceRegistry;
use crate::images::DecodedImageCache;
use crate::js::cssom_sheet::{active_adopted_css_for_doc, has_adopted_css_for_doc};
use crate::js::doc_layout_change::StyleChange;
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_extras::media_env_for_doc;
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data, type_error};
use crate::js::element::ElementHandle;
use crate::js::iframe::with_doc_dom;
use crate::layout::{
    CachedBoxTree, ConstraintSpace, FontContext, LayoutTree, Viewport, fragment_to_layout_tree,
};

const MAX_LAYOUT_CACHE_DOCS: usize = 16;

/// Shared read-only resource snapshot passed from the engine into the JS realm
/// so script layout reads match the exact images and `@font-face` entries used by drawing.
#[derive(Clone, Default)]
pub(crate) struct LayoutResources {
    pub(crate) images: Option<Arc<DecodedImageCache>>,
    pub(crate) font_faces: Option<Arc<FontFaceRegistry>>,
    pub(crate) resource_epoch: u64,
}

impl std::fmt::Debug for LayoutResources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayoutResources")
            .field("has_images", &self.images.is_some())
            .field("has_font_faces", &self.font_faces.is_some())
            .field("resource_epoch", &self.resource_epoch)
            .finish()
    }
}

/// Completed top-document layout snapshot exported back to `FrameState` so
/// drawing reuses script-computed layout in `O(1)` without recomputing it.
#[derive(Clone)]
pub(crate) struct SharedLayoutSnapshot {
    pub(crate) dom_epoch: u64,
    pub(crate) style_epoch: u64,
    pub(crate) style_change_seq: u64,
    pub(crate) resource_epoch: u64,
    pub(crate) vw: u32,
    pub(crate) vh: u32,
    pub(crate) scroll_epoch: u64,
    /// Scroll position of the layout. Fixed and sticky boxes move with it.
    pub(crate) scroll: (u32, u32),
    pub(crate) user: InteractionState,
    pub(crate) layout: Arc<LayoutTree>,
    pub(crate) styles: Arc<StyleMap>,
}

impl SharedLayoutSnapshot {
    pub(crate) fn matches(&self, dom: &SlabDom, resource_epoch: u64, viewport: Viewport) -> bool {
        self.dom_epoch == dom.mutation_epoch()
            && self.style_epoch == dom.style_epoch()
            && self.style_change_seq == dom.style_change_seq()
            && self.resource_epoch == resource_epoch
            && self.scroll_epoch == dom.scroll_epoch()
            && self.user == dom.interaction_state()
            && self.vw == viewport.width.to_bits()
            && self.vh == viewport.height.to_bits()
            && self.scroll == (viewport.scroll_x.to_bits(), viewport.scroll_y.to_bits())
    }
}

impl std::fmt::Debug for SharedLayoutSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedLayoutSnapshot")
            .field("dom_epoch", &self.dom_epoch)
            .field("style_epoch", &self.style_epoch)
            .field("style_change_seq", &self.style_change_seq)
            .field("resource_epoch", &self.resource_epoch)
            .field("vw", &self.vw)
            .field("vh", &self.vh)
            .finish()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutCacheKey {
    epoch: u64,
    /// Number of the last scroll of an element. It moves boxes and keeps their sizes.
    scroll_epoch: u64,
    /// What the `:hover`, `:active`, and `:focus` selectors match.
    user: InteractionState,
    style_epoch: u64,
    style_change_seq: u64,
    resource_epoch: u64,
    font_epoch: u64,
    image_epoch: u64,
    vw: u32,
    vh: u32,
    scroll_x: u32,
    scroll_y: u32,
    color_scheme: u8,
    media: u64,
    adopted: u64,
}

impl LayoutCacheKey {
    const fn at_scroll_of(self, other: Self) -> Self {
        Self {
            scroll_x: other.scroll_x,
            scroll_y: other.scroll_y,
            ..self
        }
    }

    fn same_style_inputs(self, other: Self) -> bool {
        self.style_epoch == other.style_epoch
            && self.vw == other.vw
            && self.vh == other.vh
            && self.color_scheme == other.color_scheme
            && self.media == other.media
            && self.adopted == other.adopted
    }

    fn same_layout_inputs(self, other: Self) -> bool {
        self.same_style_inputs(other)
            && self.scroll_x == other.scroll_x
            && self.scroll_y == other.scroll_y
            && self.resource_epoch == other.resource_epoch
            && self.font_epoch == other.font_epoch
            && self.image_epoch == other.image_epoch
    }
}

struct DocLayoutEntry {
    key: LayoutCacheKey,
    structure_epoch: u64,
    styles: Arc<StyleMap>,
    pseudo_styles: PseudoStyleMap,
    layout: Arc<LayoutTree>,
    /// Boxes hold outdated colors: sizes and positions stay right, but nobody can paint them.
    old_paint: bool,
    cached_box_tree: Option<CachedBoxTree>,
    relayout_runs: u64,
}

#[derive(Default)]
struct DocLayoutCache {
    entries: HashMap<Option<u32>, DocLayoutEntry>,
    top_layout_dirty: bool,
}

#[inline]
fn color_scheme_tag(scheme: ColorScheme) -> u8 {
    u8::from(matches!(scheme, ColorScheme::Dark))
}

/// Active `@font-face` registry synced from the host frame before each JS turn.
struct ActiveFontFaces {
    epoch: u64,
    registry: Arc<FontFaceRegistry>,
}

/// Active decoded image cache snapshot synced from the renderer before each JS turn.
struct ActiveImages {
    epoch: u64,
    cache: Arc<DecodedImageCache>,
}

/// Install or refresh the active `@font-face` registry on `vm`.
pub(crate) fn set_vm_font_faces(vm: &mut Vm, epoch: u64, registry: Arc<FontFaceRegistry>) {
    set_vm_data(vm, ActiveFontFaces { epoch, registry });
}

/// Install or refresh the active decoded image cache snapshot on `vm`.
pub(crate) fn set_vm_images(vm: &mut Vm, epoch: u64, cache: Arc<DecodedImageCache>) {
    set_vm_data(vm, ActiveImages { epoch, cache });
}

/// Return whether the main document has any non-`data:` `<img>` element not yet in `ActiveImages`.
pub(crate) fn main_document_has_pending_images(vm: &Vm) -> EcmaResult<bool> {
    let base_url = with_bridge(vm, |s| s.base_url.clone()).ok().flatten();
    let cache = get_vm_data::<ActiveImages>(vm).map(|i| Arc::clone(&i.cache));
    with_doc_dom(vm, None, |state| {
        state.dom.iter_slots().any(|slot| {
            if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("img")) {
                return false;
            }
            let Some(raw) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
                return false;
            };
            if raw
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
            {
                return false;
            }
            cache
                .as_ref()
                .is_none_or(|c| c.peek_resolved(base_url.as_deref(), raw).is_none())
        })
    })
}

#[allow(clippy::too_many_arguments)]
fn layout_cache_key(
    env: &MediaEnv,
    adopted: &[String],
    dom: &SlabDom,
    resource_epoch: u64,
    font_epoch: u64,
    image_epoch: u64,
    scroll: (f32, f32),
) -> LayoutCacheKey {
    let scheme = color_scheme_tag(env.color_scheme);
    let mut mh = DefaultHasher::new();
    env.viewport_width.to_bits().hash(&mut mh);
    env.viewport_height.to_bits().hash(&mut mh);
    scheme.hash(&mut mh);
    let adopted_hash = if adopted.is_empty() {
        0
    } else {
        let mut ah = DefaultHasher::new();
        adopted.hash(&mut ah);
        ah.finish()
    };
    LayoutCacheKey {
        epoch: dom.mutation_epoch(),
        scroll_epoch: dom.scroll_epoch(),
        user: dom.interaction_state(),
        style_epoch: dom.style_epoch(),
        style_change_seq: dom.style_change_seq(),
        resource_epoch,
        font_epoch,
        image_epoch,
        vw: env.viewport_width.to_bits(),
        vh: env.viewport_height.to_bits(),
        scroll_x: scroll.0.to_bits(),
        scroll_y: scroll.1.to_bits(),
        color_scheme: scheme,
        media: mh.finish(),
        adopted: adopted_hash,
    }
}

fn store_doc_layout_cache(vm: &mut Vm, doc_id: Option<u32>, entry: DocLayoutEntry, updated: bool) {
    if let Some(cache) = get_vm_data_mut::<DocLayoutCache>(vm) {
        if cache.entries.len() >= MAX_LAYOUT_CACHE_DOCS
            && !cache.entries.contains_key(&doc_id)
            && let Some(evict) = cache.entries.keys().next().copied()
        {
            cache.entries.remove(&evict);
        }
        cache.entries.insert(doc_id, entry);
        if doc_id.is_none() && updated {
            cache.top_layout_dirty = true;
        }
        return;
    }
    let mut cache = DocLayoutCache::default();
    cache.entries.insert(doc_id, entry);
    if doc_id.is_none() && updated {
        cache.top_layout_dirty = true;
    }
    set_vm_data(vm, cache);
}

/// Export a fresh top-document layout snapshot back to `FrameState` if script layout updated it.
///
/// A layout with outdated colors stays here, so the painter makes its own.
pub(crate) fn take_top_doc_shared_layout(vm: &mut Vm) -> Option<SharedLayoutSnapshot> {
    let cache = get_vm_data_mut::<DocLayoutCache>(vm)?;
    if !cache.top_layout_dirty {
        return None;
    }
    cache.top_layout_dirty = false;
    let entry = cache.entries.get(&None).filter(|e| !e.old_paint)?;
    Some(SharedLayoutSnapshot {
        dom_epoch: entry.key.epoch,
        scroll_epoch: entry.key.scroll_epoch,
        user: entry.key.user,
        style_epoch: entry.key.style_epoch,
        style_change_seq: entry.key.style_change_seq,
        resource_epoch: entry.key.resource_epoch,
        vw: entry.key.vw,
        vh: entry.key.vh,
        scroll: (entry.key.scroll_x, entry.key.scroll_y),
        layout: Arc::clone(&entry.layout),
        styles: Arc::clone(&entry.styles),
    })
}

/// Remove any cached layout and style state for child document `doc_id`.
pub(super) fn invalidate_doc_layout_cache(vm: &mut Vm, doc_id: u32) {
    if let Some(cache) = get_vm_data_mut::<DocLayoutCache>(vm) {
        cache.entries.remove(&Some(doc_id));
    }
}

#[derive(Clone, Copy)]
struct CisPresenceCache {
    dom_ptr: usize,
    style_epoch: u64,
    mutation_epoch: u64,
    has_decl: bool,
}

/// Flush `contain-intrinsic-size: auto` state for the top document only when it holds
/// remembered/pending CIS entries or contains a `contain-intrinsic` declaration.
pub(crate) fn flush_cis_for_rendering_if_needed(vm: &mut Vm) {
    let has_adopted = has_adopted_css_for_doc(vm, None);
    let cached = get_vm_data::<CisPresenceCache>(vm).copied();
    let probe = with_doc_dom(vm, None, |state| {
        let dom = &state.dom;
        if crate::layout::has_cis_entries(dom) {
            return (true, None);
        }
        let dom_ptr = dom as *const SlabDom as usize;
        let style_epoch = dom.style_epoch();
        let mutation_epoch = dom.mutation_epoch();
        if let Some(c) = cached
            && c.dom_ptr == dom_ptr
            && c.style_epoch == style_epoch
            && c.mutation_epoch == mutation_epoch
            && !has_adopted
        {
            return (c.has_decl, None);
        }
        let has_decl = crate::layout::dom_has_cis_declaration(dom);
        (
            has_decl,
            Some(CisPresenceCache {
                dom_ptr,
                style_epoch,
                mutation_epoch,
                has_decl,
            }),
        )
    });
    let Ok((mut needs_flush, new_cache)) = probe else {
        return;
    };
    if let Some(entry) = new_cache
        && !has_adopted
    {
        set_vm_data(vm, entry);
    }
    if !needs_flush && has_adopted {
        let adopted = active_adopted_css_for_doc(vm, None);
        needs_flush = adopted
            .iter()
            .any(|css| crate::layout::css_has_cis_auto_declaration(css));
    }
    if needs_flush {
        let _ = compute_doc_layout(vm, None, |dom, _tree| {
            crate::layout::flush_cis_for_rendering(dom);
        });
        if let Some(cache) = get_vm_data_mut::<DocLayoutCache>(vm) {
            cache.entries.remove(&None);
        }
    }
}

/// Compute or reuse the cached [`LayoutTree`] and [`StyleMap`] for `doc_id`,
/// calling `f` with the document DOM and fresh layout tree.
pub(crate) fn compute_doc_layout<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&SlabDom, &LayoutTree) -> R,
) -> EcmaResult<R> {
    compute_doc_layout_and_styles(vm, doc_id, |dom, tree, _| f(dom, tree))
}

/// Compute or reuse the cached [`LayoutTree`] and [`StyleMap`] for `doc_id`,
/// calling `f` with the document DOM, fresh layout tree, and computed styles.
///
/// Fixed and sticky boxes can stand where they were at an earlier scroll position.
/// [`compute_client_layout`] has them in the right place.
pub(crate) fn compute_doc_layout_and_styles<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&SlabDom, &LayoutTree, &StyleMap) -> R,
) -> EcmaResult<R> {
    compute_doc_layout_at(vm, doc_id, None, f)
}

/// Compute or reuse a layout with the element `handle` in the right place, for its client rects.
///
/// `f` also gets the scroll position to subtract. Only a fixed or sticky element, or one inside
/// it, needs a new layout after the document scrolled.
pub(crate) fn compute_client_layout<R>(
    vm: &mut Vm,
    handle: &ElementHandle,
    f: impl FnOnce(&SlabDom, &LayoutTree, &StyleMap, (f32, f32)) -> R,
) -> EcmaResult<R> {
    let doc_id = handle.doc_id;
    let now = crate::js::page_scroll::doc_scroll(vm, doc_id);
    let is_current = get_vm_data::<DocLayoutCache>(vm)
        .and_then(|cache| cache.entries.get(&doc_id))
        .is_some_and(|e| (e.key.scroll_x, e.key.scroll_y) == (now.0.to_bits(), now.1.to_bits()));
    let moves = !is_current
        && compute_doc_layout(vm, doc_id, |dom, tree| {
            let mut slot = handle.slot;
            while let Some(node) = dom.get(slot) {
                if tree.get(slot).is_some_and(|b| b.is_fixed || b.is_sticky) {
                    return true;
                }
                slot = node.parent;
            }
            false
        })?;
    compute_doc_layout_at(vm, doc_id, moves.then_some(now), |dom, tree, styles| {
        f(dom, tree, styles, now)
    })
}

/// Compute or reuse the layout of `doc_id` at `scroll`. `None` accepts any scroll position.
pub(crate) fn compute_doc_layout_at<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    scroll: Option<(f32, f32)>,
    f: impl FnOnce(&SlabDom, &LayoutTree, &StyleMap) -> R,
) -> EcmaResult<R> {
    let env = media_env_for_doc(vm, doc_id);
    let vw = env.viewport_width.to_bits();
    let vh = env.viewport_height.to_bits();
    let scroll_bits = scroll.map(|(x, y)| (x.to_bits(), y.to_bits()));
    let scheme = color_scheme_tag(env.color_scheme);
    let has_adopted = has_adopted_css_for_doc(vm, doc_id);
    let font_faces = get_vm_data::<ActiveFontFaces>(vm).map(|f| (f.epoch, Arc::clone(&f.registry)));
    let font_epoch = font_faces.as_ref().map_or(0, |(e, _)| *e);
    let active_images = get_vm_data::<ActiveImages>(vm).map(|i| (i.epoch, Arc::clone(&i.cache)));
    let image_epoch = active_images.as_ref().map_or(0, |(e, _)| *e);

    let mut f = Some(f);
    // Zero-allocation in-place cache hit path: no HashMap remove/insert, no
    // stylesheet collection, and no hashing when no adopted sheets are active.
    if !has_adopted
        && let Some(cache) = get_vm_data::<DocLayoutCache>(vm)
        && let Some(entry) = cache.entries.get(&doc_id)
        && entry.key.adopted == 0
        && entry.key.vw == vw
        && entry.key.vh == vh
        && scroll_bits.is_none_or(|at| at == (entry.key.scroll_x, entry.key.scroll_y))
        && entry.key.color_scheme == scheme
        && entry.key.font_epoch == font_epoch
        && entry.key.image_epoch == image_epoch
    {
        let hit = with_doc_dom(vm, doc_id, |state| {
            let res_epoch = if doc_id.is_none() {
                state.layout_resources.resource_epoch
            } else {
                0
            };
            if entry.key.epoch == state.dom.mutation_epoch()
                && entry.key.scroll_epoch == state.dom.scroll_epoch()
                && entry.key.user == state.dom.interaction_state()
                && entry.key.style_epoch == state.dom.style_epoch()
                && entry.key.style_change_seq == state.dom.style_change_seq()
                && entry.key.resource_epoch == res_epoch
            {
                f.take()
                    .map(|cb| cb(&state.dom, &entry.layout, &entry.styles))
            } else {
                None
            }
        })?;
        if let Some(out) = hit {
            return Ok(out);
        }
    }

    let Some(cb) = f else {
        return Err(type_error("missing layout callback"));
    };
    compute_doc_layout_slow(
        vm,
        doc_id,
        &env,
        scroll,
        has_adopted,
        font_faces,
        active_images,
        cb,
    )
}

#[allow(clippy::too_many_arguments)]
fn compute_doc_layout_slow<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    env: &MediaEnv,
    scroll: Option<(f32, f32)>,
    has_adopted: bool,
    font_faces: Option<(u64, Arc<FontFaceRegistry>)>,
    active_images: Option<(u64, Arc<DecodedImageCache>)>,
    f: impl FnOnce(&SlabDom, &LayoutTree, &StyleMap) -> R,
) -> EcmaResult<R> {
    let font_epoch = font_faces.as_ref().map_or(0, |(e, _)| *e);
    let image_epoch = active_images.as_ref().map_or(0, |(e, _)| *e);
    let adopted = if has_adopted {
        active_adopted_css_for_doc(vm, doc_id)
    } else {
        Vec::new()
    };
    let takes_any_scroll = scroll.is_none();
    let prev = get_vm_data_mut::<DocLayoutCache>(vm).and_then(|c| c.entries.remove(&doc_id));
    let hit_or_miss = with_doc_dom(vm, doc_id, |state| {
        let res_epoch = if doc_id.is_none() {
            state.layout_resources.resource_epoch
        } else {
            0
        };
        let scroll = scroll.unwrap_or_else(|| state.scroll_of(doc_id));
        let key = layout_cache_key(
            env,
            &adopted,
            &state.dom,
            res_epoch,
            font_epoch,
            image_epoch,
            scroll,
        );
        if let Some(ref entry) = prev
            && (entry.key == key || (takes_any_scroll && entry.key.at_scroll_of(key) == key))
        {
            let out = f(&state.dom, &entry.layout, &entry.styles);
            return prev.map(|e| (e, out, false));
        }
        let vp = Viewport {
            width: env.viewport_width,
            height: env.viewport_height,
            scroll_x: scroll.0,
            scroll_y: scroll.1,
        };
        let entry = build_or_update_doc_layout(
            doc_id,
            state,
            env,
            &adopted,
            font_faces.as_ref().map(|(_, r)| r.as_ref()),
            active_images.as_ref().map(|(_, c)| c.as_ref()),
            prev,
            key,
            vp,
        );
        let out = f(&state.dom, &entry.layout, &entry.styles);
        Some((entry, out, true))
    });
    match hit_or_miss {
        Ok(Some((entry, out, updated))) => {
            store_doc_layout_cache(vm, doc_id, entry, updated);
            Ok(out)
        }
        Ok(None) => Err(type_error("missing cached layout entry")),
        Err(err) => Err(err),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_or_update_doc_layout(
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
    let prev_runs = prev.as_ref().map_or(0, |entry| entry.relayout_runs);
    let prev = prev.filter(|entry| entry.key.same_style_inputs(key));
    let structure_epoch = state.dom.structure_epoch();
    // Advance only the independent script cursor so paint (frame_state)
    // still sees every style-dirty node since its last repaint.
    let (all_dirty, mut roots) = state.dom.take_script_style_dirty();
    let full_dirty = all_dirty || prev.is_none();
    let mut styles = prev
        .as_ref()
        .map_or_else(Arc::default, |entry| Arc::clone(&entry.styles));
    let mut dirty_slots = Vec::new();
    let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
    let user = &key.user;
    // The boxes that keep their size stay, so this is no reason to drop them.
    let user_dirty = prev.as_ref().is_some_and(|entry| {
        needs_full_restyle(&state.dom, env, &extra, &entry.key.user, user, &mut roots)
    });
    let _did_full_restyle = recompute_styles_incremental_with_damage(
        &state.dom,
        Arc::make_mut(&mut styles),
        &roots,
        full_dirty || user_dirty,
        env,
        &[],
        user,
        &extra,
        &mut dirty_slots,
    );
    let pseudo_styles = compute_pseudo_styles(&state.dom, &styles, env, user);

    let need_cis = styles_or_cache_need_cis(&state.dom, &styles);

    // Only the same images, fonts, and viewport give the same boxes.
    let mut kept = prev.filter(|entry| !full_dirty && entry.key.same_layout_inputs(key));
    if !need_cis && let Some(mut entry) = kept.take() {
        let change = StyleChange::between(
            (&entry.styles, &entry.pseudo_styles),
            (&styles, &pseudo_styles),
        );
        if entry.structure_epoch == structure_epoch
            && dirty_slots.is_empty()
            && change.keeps_geometry(&roots)
            && (entry.key.scroll_epoch == key.scroll_epoch || entry.cached_box_tree.is_some())
        {
            if entry.key.scroll_epoch != key.scroll_epoch
                && let Some(boxes) = entry.cached_box_tree.as_mut()
            {
                // Only positions changed, so the fragments stay.
                entry.layout = run_cached_layout(doc_id, state, &styles, vm_font_faces, vp, boxes);
            }
            entry.key = key;
            entry.styles = styles;
            entry.old_paint |= !change.slots.is_empty();
            return entry;
        }
        roots.extend(dirty_slots);
        roots.extend(change.slots);
        kept = Some(entry);
    }

    let (images, base_url) = if doc_id.is_none() {
        (
            state.layout_resources.images.as_deref().or(vm_images),
            state.base_url.as_deref(),
        )
    } else {
        (vm_images, None)
    };
    let (layout, cached_box_tree) = if need_cis {
        (
            run_cis_layout(doc_id, state, &styles, images, base_url, vm_font_faces, vp),
            None,
        )
    } else {
        let pseudos = (!pseudo_styles.is_empty()).then_some(&pseudo_styles);
        let mut cbt =
            CachedBoxTree::build_with_resources(&state.dom, &styles, pseudos, images, base_url);
        if !roots.is_empty()
            && let Some(entry) = kept.as_ref().filter(|entry| !entry.old_paint)
            && let Some(prev_cbt) = entry.cached_box_tree.as_ref()
        {
            let _ = cbt.transfer_clean_fragments(prev_cbt, &state.dom, &roots);
        }
        let layout = run_cached_layout(doc_id, state, &styles, vm_font_faces, vp, &mut cbt);
        (layout, Some(cbt))
    };
    DocLayoutEntry {
        key,
        structure_epoch,
        styles,
        pseudo_styles,
        layout,
        old_paint: false,
        cached_box_tree,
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

fn run_cis_layout(
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    vm_font_faces: Option<&FontFaceRegistry>,
    vp: Viewport,
) -> Arc<LayoutTree> {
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
    let layout = if let Some(ff) = font_faces {
        let resolver = |style: &ComputedStyle, text: &str| {
            let fam = style.font_family.as_deref()?;
            ff.resolve_family_list_identified_for_text(
                fam,
                style.font_weight,
                style.font_italic,
                Some(text),
            )
        };
        crate::layout::compute_layout_with_resources(
            &state.dom,
            styles,
            vp,
            images,
            base_url,
            Some(&resolver),
        )
    } else {
        crate::layout::compute_layout_with_resources(&state.dom, styles, vp, images, base_url, None)
    };
    Arc::new(layout)
}

fn run_cached_layout(
    doc_id: Option<u32>,
    state: &crate::js::dom_bridge::DomBridgeState,
    styles: &StyleMap,
    vm_font_faces: Option<&FontFaceRegistry>,
    vp: Viewport,
    cbt: &mut CachedBoxTree,
) -> Arc<LayoutTree> {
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
    let placed = if let Some(ff) = font_faces {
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
    };
    let Some(placed) = placed else {
        return Arc::new(LayoutTree::new(vp, Vec::new(), state.dom.slot_capacity()));
    };
    Arc::new(fragment_to_layout_tree(
        &cbt.tree, &placed, &state.dom, styles, vp,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::{JsValue, Realm};

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::cssom_sheet::install_cssom_and_geometry_apis;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
    use crate::js::ecmar_rt::make_vm_config;
    use crate::js::element::dom_prototypes;

    fn setup(html: &str) -> (Realm, Rc<RefCell<DomBridgeState>>) {
        let limits = JsLimits {
            max_created_elements: 65_536,
            ..JsLimits::default()
        };
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            limits,
            Some("http://127.0.0.1:8080/".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(limits)).unwrap();
        let vm = realm.vm_mut();
        let window = install_dom_globals(vm, Rc::clone(&state)).unwrap();
        let doc = vm
            .get_global("document")
            .and_then(|v| v.as_handle())
            .unwrap();
        let el_proto = dom_prototypes(vm).unwrap().element_proto;
        install_cssom_and_geometry_apis(vm, window, doc, el_proto).unwrap();
        (realm, state)
    }

    fn one_by_one_png() -> Vec<u8> {
        let mut img = image::RgbaImage::new(16, 16);
        for px in img.pixels_mut() {
            *px = image::Rgba([0, 0, 255, 255]);
        }
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn compute_doc_layout_uses_synced_image_cache_and_base_url() {
        let html = r#"<!doctype html><html><body style="margin:0"><img id="i" src="support/solidblue.png"></body></html>"#;
        let dom = parse_html_chunked(html);
        let img_slot = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("i"))
            .unwrap()
            .slot_index;
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/css/css-flexbox/test.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default())).unwrap();
        let vm = realm.vm_mut();
        let _ = install_dom_globals(vm, state).unwrap();

        let h_before = compute_doc_layout(vm, None, |_dom, tree| {
            tree.get(img_slot).map(|b| b.bounds.height).unwrap_or(0.0)
        })
        .unwrap();
        assert_eq!(h_before, 0.0);

        let mut cache = DecodedImageCache::default();
        cache
            .insert_or_decode(
                "http://127.0.0.1:8080/css/css-flexbox/support/solidblue.png",
                &one_by_one_png(),
            )
            .unwrap();
        set_vm_images(vm, 1, Arc::new(cache));

        let (w_after, h_after) = compute_doc_layout(vm, None, |_dom, tree| {
            tree.get(img_slot)
                .map(|b| (b.bounds.width, b.bounds.height))
                .unwrap_or((0.0, 0.0))
        })
        .unwrap();
        assert_eq!((w_after, h_after), (16.0, 16.0));
    }

    #[test]
    fn script_layout_read_advances_script_cursor_without_clearing_paint_cursor() {
        let (mut realm, state) = setup(
            r#"<!doctype html><html><head><style>#b{width:120px}</style></head><body><div id="b">hi</div></body></html>"#,
        );
        assert!(state.borrow().dom.has_style_dirty());
        assert!(state.borrow().dom.has_script_style_dirty());

        let w = realm
            .eval(r#"document.getElementById("b").offsetWidth"#)
            .unwrap();
        assert_eq!(w.as_number(), Some(120.0));

        // Script cursor synced; paint cursor must still see the pending full restyle.
        assert!(!state.borrow().dom.has_script_style_dirty());
        assert!(state.borrow().dom.has_style_dirty());
        assert!(state.borrow().dom.is_style_full_dirty());

        // Second read without mutation hits the cache in place.
        let w2 = realm
            .eval(r#"document.getElementById("b").scrollWidth"#)
            .unwrap();
        assert_eq!(w2.as_number(), Some(120.0));
        assert!(!state.borrow().dom.has_script_style_dirty());
        assert!(state.borrow().dom.has_style_dirty());
    }

    #[test]
    fn forced_layout_4000_rows_keeps_script_restyle_incremental() {
        let mut html = String::from(
            r#"<!doctype html><meta charset=utf-8><style id=st></style><body><div id=box style="width:200px"></div><div id=big>"#,
        );
        for i in 0..4000 {
            html.push_str(&format!(
                "<div class=c{}><span class=d{}>t{}</span></div>",
                i % 400,
                i % 50,
                i
            ));
        }
        html.push_str("</div></body>");
        let (mut realm, state) = setup(&html);
        let out = realm
            .eval(
                r#"
                var s = '';
                for (var i = 0; i < 400; i++) s += '.c' + i + ' .d' + (i % 50) + '{color:rgb(' + (i % 255) + ',0,0)}';
                document.getElementById('st').textContent = s;
                var box = document.getElementById('box');
                var w0 = box.scrollWidth;
                var e = document.createElement('i');
                e.textContent = 'x';
                box.append(e);
                var w1 = box.scrollWidth;
                var h1 = box.offsetHeight;
                [w0, w1, h1 > 0, getComputedStyle(box).color];
                "#,
            )
            .unwrap();
        // Verify box geometry stayed accurate and script cursor is fully caught up.
        assert!(!state.borrow().dom.has_script_style_dirty());
        let vm = realm.vm_mut();
        let arr = out.as_handle().unwrap();
        let w0 = vm.get_property(JsValue::from_handle(arr), "0").unwrap();
        let w1 = vm.get_property(JsValue::from_handle(arr), "1").unwrap();
        let h1 = vm.get_property(JsValue::from_handle(arr), "2").unwrap();
        assert_eq!(w0.as_number(), Some(200.0));
        assert_eq!(w1.as_number(), Some(200.0));
        assert_eq!(h1.as_bool(), Some(true));

        let cache = crate::js::ecmar_rt::get_vm_data::<DocLayoutCache>(vm).unwrap();
        let entry = cache.entries.get(&None).unwrap();
        let cbt = entry.cached_box_tree.as_ref().unwrap();
        assert!(
            cbt.cache.cache_hits > 0,
            "expected kept fragment reuse for unchanged #big subtree, got 0 hits"
        );
    }

    #[test]
    fn img_rect_with_layout_resources_matches_drawing_layout() {
        use crate::css::compute_styles;
        use crate::images::DecodedImageCache;
        use crate::layout::{Viewport, compute_layout_with_resources};
        use std::sync::Arc;

        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="137" height="53"></svg>"#;
        let mut images = DecodedImageCache::default();
        images
            .insert_or_decode("http://127.0.0.1:8080/logo.svg".to_owned(), svg)
            .unwrap();
        let images = Arc::new(images);

        let html = r#"<!doctype html><html><body style="margin:0"><img id="logo" src="logo.svg"></body></html>"#;
        let (mut realm, state) = setup(html);
        state.borrow_mut().layout_resources = LayoutResources {
            images: Some(Arc::clone(&images)),
            font_faces: None,
            resource_epoch: 1,
        };

        let out = realm
            .eval(
                r#"
                var r = document.getElementById('logo').getBoundingClientRect();
                [r.width, r.height];
                "#,
            )
            .unwrap();
        let vm = realm.vm_mut();
        let arr = out.as_handle().unwrap();
        let script_w = vm
            .get_property(JsValue::from_handle(arr), "0")
            .unwrap()
            .as_number()
            .unwrap();
        let script_h = vm
            .get_property(JsValue::from_handle(arr), "1")
            .unwrap()
            .as_number()
            .unwrap();
        assert_eq!(script_w, 137.0);
        assert_eq!(script_h, 53.0);

        let snap = take_top_doc_shared_layout(vm).expect("shared layout exported");
        let st = state.borrow();
        let styles = compute_styles(&st.dom);
        let draw_layout = compute_layout_with_resources(
            &st.dom,
            &styles,
            Viewport {
                width: snap.layout.viewport().width,
                height: snap.layout.viewport().height,
                scroll_x: 0.0,
                scroll_y: 0.0,
            },
            Some(&images),
            st.base_url.as_deref(),
            None,
        );
        let logo_slot = st
            .dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("logo"))
            .unwrap()
            .slot_index;
        let draw_rect = draw_layout.box_for_slot(logo_slot).unwrap().bounds;
        assert_eq!(script_w as f32, draw_rect.width);
        assert_eq!(script_h as f32, draw_rect.height);
    }

    #[test]
    fn paint_only_color_change_triggers_zero_relayout() {
        let html = r#"<!doctype html><html><head><style>#b{width:120px;height:40px;color:rgb(0,0,0)}</style></head><body><div id="b">hi</div></body></html>"#;
        let (mut realm, _state) = setup(html);
        let _ = realm
            .eval(r#"document.getElementById('b').offsetWidth"#)
            .unwrap();
        let runs_before = {
            let vm = realm.vm_mut();
            let cache = crate::js::ecmar_rt::get_vm_data::<DocLayoutCache>(vm).unwrap();
            cache.entries.get(&None).unwrap().relayout_runs
        };
        assert_eq!(runs_before, 1);

        let w = realm
            .eval(
                r#"
                var b = document.getElementById('b');
                b.setAttribute('style', 'color: rgb(255, 0, 0)');
                b.offsetWidth;
                "#,
            )
            .unwrap();
        assert_eq!(w.as_number(), Some(120.0));
        let runs_after = {
            let vm = realm.vm_mut();
            let cache = crate::js::ecmar_rt::get_vm_data::<DocLayoutCache>(vm).unwrap();
            cache.entries.get(&None).unwrap().relayout_runs
        };
        assert_eq!(
            runs_after, runs_before,
            "paint-only color change must not trigger relayout"
        );
    }

    #[test]
    fn cis_auto_client_size_uses_last_remembered_size_via_doc_layout_cache() {
        let html = r#"<!doctype html><meta charset="utf-8"><style>
            #target { width: max-content; height: max-content; }
            .cis-auto { contain-intrinsic-size: auto 1px auto 2px; }
            .skip-contents { content-visibility: hidden; }
            .size-100-50 { width: 100px; height: 50px; }
            .size-75-25 { width: 75px; height: 25px; }
        </style><body><div id="parent"><div id="target"><div id="contents"></div></div></div></body>"#;
        let (mut realm, _state) = setup(html);

        let fallback = realm
            .eval(
                r#"
                var target = document.getElementById('target');
                var contents = document.getElementById('contents');
                target.className = 'cis-auto skip-contents';
                contents.classList.add('size-100-50');
                [target.clientWidth, target.clientHeight];
                "#,
            )
            .unwrap();
        let vm = realm.vm_mut();
        let arr = fallback.as_handle().unwrap();
        assert_eq!(
            vm.get_property(JsValue::from_handle(arr), "0")
                .unwrap()
                .as_number(),
            Some(1.0)
        );
        assert_eq!(
            vm.get_property(JsValue::from_handle(arr), "1")
                .unwrap()
                .as_number(),
            Some(2.0)
        );

        let normal = realm
            .eval(
                r#"
                target.classList.remove('skip-contents');
                [target.clientWidth, target.clientHeight];
                "#,
            )
            .unwrap();
        let vm = realm.vm_mut();
        let arr = normal.as_handle().unwrap();
        assert_eq!(
            vm.get_property(JsValue::from_handle(arr), "0")
                .unwrap()
                .as_number(),
            Some(100.0)
        );
        assert_eq!(
            vm.get_property(JsValue::from_handle(arr), "1")
                .unwrap()
                .as_number(),
            Some(50.0)
        );

        flush_cis_for_rendering_if_needed(realm.vm_mut());

        let remembered = realm
            .eval(
                r#"
                target.classList.add('skip-contents');
                contents.classList.remove('size-100-50');
                contents.classList.add('size-75-25');
                [target.clientWidth, target.clientHeight];
                "#,
            )
            .unwrap();
        let vm = realm.vm_mut();
        let arr = remembered.as_handle().unwrap();
        assert_eq!(
            vm.get_property(JsValue::from_handle(arr), "0")
                .unwrap()
                .as_number(),
            Some(100.0)
        );
        assert_eq!(
            vm.get_property(JsValue::from_handle(arr), "1")
                .unwrap()
                .as_number(),
            Some(50.0)
        );
    }
}
