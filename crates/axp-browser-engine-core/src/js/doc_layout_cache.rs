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
use crate::js::cssom_sheet::{active_adopted_css_for_doc, has_adopted_css_for_doc};
use crate::js::dom_extras::current_media_env;
use crate::js::ecmar_rt::{get_vm_data_mut, set_vm_data, type_error};
use crate::js::iframe::with_doc_dom;
use crate::layout::{LayoutTree, Viewport, compute_layout};

const MAX_LAYOUT_CACHE_DOCS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutCacheKey {
    epoch: u64,
    style_epoch: u64,
    style_change_seq: u64,
    vw: u32,
    vh: u32,
    color_scheme: u8,
    media: u64,
    adopted: u64,
}

impl LayoutCacheKey {
    fn same_style_inputs(self, other: Self) -> bool {
        self.style_epoch == other.style_epoch
            && self.vw == other.vw
            && self.vh == other.vh
            && self.color_scheme == other.color_scheme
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

#[inline]
fn color_scheme_tag(scheme: ColorScheme) -> u8 {
    u8::from(matches!(scheme, ColorScheme::Dark))
}

fn layout_cache_key(
    env: &MediaEnv,
    adopted: &[String],
    epoch: u64,
    style_epoch: u64,
    style_change_seq: u64,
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
        epoch,
        style_epoch,
        style_change_seq,
        vw: env.viewport_width.to_bits(),
        vh: env.viewport_height.to_bits(),
        color_scheme: scheme,
        media: mh.finish(),
        adopted: adopted_hash,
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
    let env = current_media_env(vm);
    let vw = env.viewport_width.to_bits();
    let vh = env.viewport_height.to_bits();
    let scheme = color_scheme_tag(env.color_scheme);
    let has_adopted = has_adopted_css_for_doc(vm, doc_id);

    let mut f = Some(f);
    // Zero-allocation in-place cache hit path: no HashMap remove/insert, no
    // stylesheet collection, and no hashing when no adopted sheets are active.
    if !has_adopted
        && let Some(cache) = crate::js::ecmar_rt::get_vm_data::<DocLayoutCache>(vm)
        && let Some(entry) = cache.entries.get(&doc_id)
        && entry.key.adopted == 0
        && entry.key.vw == vw
        && entry.key.vh == vh
        && entry.key.color_scheme == scheme
    {
        let hit = with_doc_dom(vm, doc_id, |state| {
            if entry.key.epoch == state.dom.mutation_epoch()
                && entry.key.style_epoch == state.dom.style_epoch()
                && entry.key.style_change_seq == state.dom.style_change_seq()
            {
                f.take().map(|cb| cb(&state.dom, &entry.layout))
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
    compute_doc_layout_slow(vm, doc_id, &env, has_adopted, cb)
}

fn compute_doc_layout_slow<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    env: &MediaEnv,
    has_adopted: bool,
    f: impl FnOnce(&SlabDom, &LayoutTree) -> R,
) -> EcmaResult<R> {
    let adopted = if has_adopted {
        active_adopted_css_for_doc(vm, doc_id)
    } else {
        Vec::new()
    };
    let prev = get_vm_data_mut::<DocLayoutCache>(vm).and_then(|c| c.entries.remove(&doc_id));
    let hit_or_miss = with_doc_dom(vm, doc_id, |state| {
        let key = layout_cache_key(
            env,
            &adopted,
            state.dom.mutation_epoch(),
            state.dom.style_epoch(),
            state.dom.style_change_seq(),
        );
        if let Some(ref entry) = prev
            && entry.key == key
        {
            let out = f(&state.dom, &entry.layout);
            return prev.map(|e| (e, out));
        }
        let vp = Viewport {
            width: env.viewport_width,
            height: env.viewport_height,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let (mut styles, can_inc) = match prev {
            Some(entry) if entry.key.same_style_inputs(key) => (entry.styles, true),
            _ => (StyleMap::new(), false),
        };
        // Advance only the independent script cursor so paint (frame_state)
        // still sees every style-dirty node since its last repaint.
        let (fd, roots) = state.dom.take_script_style_dirty();
        let full_dirty = fd || !can_inc;
        let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
        let _ = recompute_styles_incremental_with_extra(
            &state.dom,
            &mut styles,
            &roots,
            full_dirty,
            env,
            &[],
            &InteractionState::default(),
            &extra,
        );
        let layout = Arc::new(compute_layout(&state.dom, &styles, vp));
        let out = f(&state.dom, &layout);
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
    }
}
