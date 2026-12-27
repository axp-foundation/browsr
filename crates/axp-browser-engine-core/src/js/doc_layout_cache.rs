//! Per-document layout and incremental style cache for CSSOM geometry queries.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ecmar::{EcmaResult, Vm};

use crate::css::{
    ColorScheme, InteractionState, MediaEnv, StyleMap, recompute_styles_incremental_with_extra,
};
use crate::dom::SlabDom;
use crate::font_face::FontFaceRegistry;
use crate::images::DecodedImageCache;
use crate::js::cssom_sheet::active_adopted_css_for_doc;
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_extras::media_env_for_doc;
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data, type_error};
use crate::js::iframe::with_doc_dom;
use crate::layout::{LayoutTree, Viewport, compute_layout_with_resources};

const MAX_LAYOUT_CACHE_DOCS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutCacheKey {
    epoch: u64,
    style_epoch: u64,
    font_epoch: u64,
    image_epoch: u64,
    vw: u32,
    vh: u32,
    scroll_x: u32,
    scroll_y: u32,
    media: u64,
    adopted: u64,
}

impl LayoutCacheKey {
    fn same_style_inputs(self, other: Self) -> bool {
        self.style_epoch == other.style_epoch
            && self.vw == other.vw
            && self.vh == other.vh
            && self.media == other.media
            && self.adopted == other.adopted
    }
}

struct DocLayoutEntry {
    key: LayoutCacheKey,
    styles: StyleMap,
    layout: Arc<LayoutTree>,
}

#[derive(Default)]
struct DocLayoutCache {
    entries: HashMap<Option<u32>, DocLayoutEntry>,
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

fn layout_cache_key(
    env: &MediaEnv,
    adopted: &[String],
    epoch: u64,
    style_epoch: u64,
    font_epoch: u64,
    image_epoch: u64,
    scroll: (f32, f32),
) -> LayoutCacheKey {
    let mut mh = DefaultHasher::new();
    env.viewport_width.to_bits().hash(&mut mh);
    env.viewport_height.to_bits().hash(&mut mh);
    u8::from(matches!(env.color_scheme, ColorScheme::Dark)).hash(&mut mh);
    let mut ah = DefaultHasher::new();
    adopted.hash(&mut ah);
    LayoutCacheKey {
        epoch,
        style_epoch,
        font_epoch,
        image_epoch,
        vw: env.viewport_width.to_bits(),
        vh: env.viewport_height.to_bits(),
        scroll_x: scroll.0.to_bits(),
        scroll_y: scroll.1.to_bits(),
        media: mh.finish(),
        adopted: ah.finish(),
    }
}

fn store_doc_layout_cache(vm: &mut Vm, doc_id: Option<u32>, entry: DocLayoutEntry) {
    if let Some(cache) = get_vm_data_mut::<DocLayoutCache>(vm) {
        if cache.entries.len() >= MAX_LAYOUT_CACHE_DOCS
            && !cache.entries.contains_key(&doc_id)
            && let Some(evict) = cache.entries.keys().next().copied()
        {
            cache.entries.remove(&evict);
        }
        cache.entries.insert(doc_id, entry);
        return;
    }
    let mut cache = DocLayoutCache::default();
    cache.entries.insert(doc_id, entry);
    set_vm_data(vm, cache);
}

/// Remove any cached layout and style state for child document `doc_id`.
pub(super) fn invalidate_doc_layout_cache(vm: &mut Vm, doc_id: u32) {
    if let Some(cache) = get_vm_data_mut::<DocLayoutCache>(vm) {
        cache.entries.remove(&Some(doc_id));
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

/// Compute or reuse the cached [`LayoutTree`] and [`StyleMap`] for `doc_id` with
/// the given scroll offset, calling `f` with the document DOM and fresh layout tree.
pub(crate) fn compute_doc_layout_with_scroll<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    scroll: (f32, f32),
    f: impl FnOnce(&SlabDom, &LayoutTree) -> R,
) -> EcmaResult<R> {
    compute_doc_layout_and_styles_with_scroll(vm, doc_id, scroll, |dom, tree, _| f(dom, tree))
}

/// Compute or reuse the cached [`LayoutTree`] and [`StyleMap`] for `doc_id`,
/// calling `f` with the document DOM, fresh layout tree, and computed styles.
pub(crate) fn compute_doc_layout_and_styles<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&SlabDom, &LayoutTree, &StyleMap) -> R,
) -> EcmaResult<R> {
    compute_doc_layout_and_styles_with_scroll(vm, doc_id, (0.0, 0.0), f)
}

fn take_dirty_style_roots(
    dom: &mut SlabDom,
    doc_id: Option<u32>,
    can_inc: bool,
) -> (bool, Vec<u32>) {
    if doc_id.is_some() {
        let (fd, r) = dom.take_style_dirty();
        (fd || !can_inc, r)
    } else {
        let r = dom.style_dirty_roots().to_vec();
        let fd = !can_inc || (dom.is_style_full_dirty() && r.is_empty());
        (fd, r)
    }
}

fn compute_doc_layout_and_styles_with_scroll<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    scroll: (f32, f32),
    f: impl FnOnce(&SlabDom, &LayoutTree, &StyleMap) -> R,
) -> EcmaResult<R> {
    let env = media_env_for_doc(vm, doc_id);
    let adopted = active_adopted_css_for_doc(vm, doc_id);
    let font_faces = get_vm_data::<ActiveFontFaces>(vm).map(|f| (f.epoch, Arc::clone(&f.registry)));
    let font_epoch = font_faces.as_ref().map_or(0, |(e, _)| *e);
    let active_images = get_vm_data::<ActiveImages>(vm).map(|i| (i.epoch, Arc::clone(&i.cache)));
    let image_epoch = active_images.as_ref().map_or(0, |(e, _)| *e);
    let base_url = with_bridge(vm, |s| s.base_url.clone()).ok().flatten();
    let prev = get_vm_data_mut::<DocLayoutCache>(vm).and_then(|c| c.entries.remove(&doc_id));
    let hit_or_miss = with_doc_dom(vm, doc_id, |state| {
        let key = layout_cache_key(
            &env,
            &adopted,
            state.dom.mutation_epoch(),
            state.dom.style_epoch(),
            font_epoch,
            image_epoch,
            scroll,
        );
        if let Some(ref entry) = prev
            && entry.key == key
        {
            let out = f(&state.dom, &entry.layout, &entry.styles);
            return prev.map(|e| (e, out));
        }
        let vp = Viewport {
            width: env.viewport_width,
            height: env.viewport_height,
            scroll_x: scroll.0,
            scroll_y: scroll.1,
        };
        let (mut styles, can_inc) = match prev {
            Some(entry) if entry.key.same_style_inputs(key) => (entry.styles, true),
            _ => (StyleMap::new(), false),
        };
        let (full_dirty, roots) = take_dirty_style_roots(&mut state.dom, doc_id, can_inc);
        let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
        let _ = recompute_styles_incremental_with_extra(
            &state.dom,
            &mut styles,
            &roots,
            full_dirty,
            &env,
            &[],
            &InteractionState::default(),
            &extra,
        );
        let images_ref = active_images.as_ref().map(|(_, c)| c.as_ref());
        let layout = Arc::new(match font_faces.as_ref() {
            Some((_, registry)) if !registry.faces().is_empty() => {
                let resolver = |style: &crate::css::ComputedStyle, text: &str| {
                    let fam = style.font_family.as_deref()?;
                    registry.resolve_family_list_for_text(
                        fam,
                        style.font_weight,
                        style.font_italic,
                        Some(text),
                    )
                };
                compute_layout_with_resources(
                    &state.dom,
                    &styles,
                    vp,
                    images_ref,
                    base_url.as_deref(),
                    Some(&resolver),
                )
            }
            _ => compute_layout_with_resources(
                &state.dom,
                &styles,
                vp,
                images_ref,
                base_url.as_deref(),
                None,
            ),
        });
        let out = f(&state.dom, &layout, &styles);
        Some((
            DocLayoutEntry {
                key,
                styles,
                layout,
            },
            out,
        ))
    });
    match hit_or_miss {
        Ok(Some((entry, out))) => {
            store_doc_layout_cache(vm, doc_id, entry);
            Ok(out)
        }
        Ok(None) => Err(type_error("missing cached layout entry")),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
    use crate::js::ecmar_rt::make_vm_config;

    use super::*;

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
}
