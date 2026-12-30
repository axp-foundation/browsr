//! Asynchronous `load`/`error` dispatch and dimension state for `<img src="data:...">`.

use std::any::Any;
use std::collections::{HashMap, VecDeque};

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::data_url::{MAX_INLINE_DATA_SCRIPT_BYTES, decode_data_url};
use crate::js::ecmar_rt::{
    get_vm_data, get_vm_data_mut, js_undef, pin_internal_gc_root, set_vm_data,
};
use crate::js::element::{ElementHandle, read_handle_from_value};
use crate::js::events::dispatch_event_with_options;
use crate::js::web_apis::push_zero_delay_task;

type ElementKey = (Option<u32>, u32, u32);

#[derive(Default)]
struct ImageDataLoadState {
    entries: HashMap<ElementKey, (bool, Option<(u32, u32)>)>,
}

struct ImageLoadTaskData {
    obj: Handle,
    event_name: &'static str,
    dims: Option<(u32, u32)>,
}

impl HostData for ImageLoadTaskData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.obj));
    }
}

fn key_of(handle: &ElementHandle) -> ElementKey {
    (handle.doc_id, handle.slot, handle.generation)
}

/// Evict cached `data:` URL image load entries for child iframe `doc_id`.
pub(crate) fn evict_doc_image_data_state(vm: &mut Vm, doc_id: u32) {
    if let Some(st) = get_vm_data_mut::<ImageDataLoadState>(vm) {
        st.entries.retain(|k, _| k.0 != Some(doc_id));
    }
}

/// Return the tracked `complete` flag for an `<img>` element loaded from a `data:` URL.
#[must_use]
pub(crate) fn read_image_load_complete(vm: &Vm, handle: &ElementHandle) -> Option<bool> {
    get_vm_data::<ImageDataLoadState>(vm)
        .and_then(|st| st.entries.get(&key_of(handle)).map(|e| e.0))
}

/// Return the decoded `(width, height)` for an `<img>` element loaded from a `data:` URL.
#[must_use]
pub(crate) fn read_image_natural_dims(vm: &Vm, handle: &ElementHandle) -> Option<(u32, u32)> {
    get_vm_data::<ImageDataLoadState>(vm)
        .and_then(|st| st.entries.get(&key_of(handle)).and_then(|e| e.1))
}

/// Return whether `raw_url` starts with an ASCII case-insensitive `data:` prefix.
#[must_use]
pub(crate) fn is_data_url_prefix(raw_url: &str) -> bool {
    raw_url
        .trim()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
}

/// Record that an `<img>` element settled with a load error (`complete = true`, no natural dims).
#[allow(dead_code)]
pub(crate) fn record_image_error(vm: &mut Vm, handle: &ElementHandle) {
    store_image_state(vm, handle, true, None);
}

/// Look up decoded `(width, height, rgba)` pixels for an `<img>` element (connected or detached).
///
/// Decodes inline `data:` URLs directly and falls back to the VM's active decoded image cache
/// snapshot for network/subresource images.
#[must_use]
pub(crate) fn lookup_image_rgba_for_element(
    vm: &Vm,
    handle: &ElementHandle,
) -> Option<(u32, u32, Vec<u8>)> {
    let src = crate::js::iframe::read_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .filter(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("img")))
            .and_then(|n| n.attr("src").map(str::trim).filter(|s| !s.is_empty()))
            .map(str::to_owned)
    })
    .ok()
    .flatten()?;
    if is_data_url_prefix(&src) {
        let resp = decode_data_url(&src, MAX_INLINE_DATA_SCRIPT_BYTES)?;
        let decoded = crate::js::paint_bridge::decode_image_rgba(&resp.body_bytes).ok()?;
        return Some((decoded.width, decoded.height, decoded.rgba));
    }
    let base_url = crate::js::dom_bridge::with_bridge(vm, |state| state.base_url.clone())
        .ok()
        .flatten();
    let img = crate::js::doc_layout_runtime::lookup_active_image(vm, base_url.as_deref(), &src)?;
    Some((img.width, img.height, img.rgba))
}

fn store_image_state(
    vm: &mut Vm,
    handle: &ElementHandle,
    complete: bool,
    dims: Option<(u32, u32)>,
) {
    let key = key_of(handle);
    if let Some(st) = get_vm_data_mut::<ImageDataLoadState>(vm) {
        st.entries.insert(key, (complete, dims));
    } else {
        let mut st = ImageDataLoadState::default();
        st.entries.insert(key, (complete, dims));
        set_vm_data(vm, st);
    }
}

fn decode_image_data_url(raw_url: &str) -> (&'static str, Option<(u32, u32)>) {
    let Some(resp) = decode_data_url(raw_url.trim(), MAX_INLINE_DATA_SCRIPT_BYTES) else {
        return ("error", None);
    };
    let is_svg = resp.headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("content-type")
            && v.trim()
                .get(..13)
                .is_some_and(|p| p.eq_ignore_ascii_case("image/svg+xml"))
    });
    if is_svg {
        if resp.body_bytes.is_empty() {
            return ("error", None);
        }
        return ("load", None);
    }
    match crate::js::paint_bridge::probe_image_dims(&resp.body_bytes) {
        Some((w, h)) => ("load", Some((w, h))),
        None => ("error", None),
    }
}

fn run_image_data_load(
    vm: &mut Vm,
    callee: Handle,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some((obj, event_name, dims)) = vm
        .host_data::<ImageLoadTaskData>(callee)
        .map(|d| (d.obj, d.event_name, d.dims))
    else {
        return Ok(js_undef());
    };
    let Some(handle) = read_handle_from_value(vm, JsValue::from_handle(obj)) else {
        return Ok(js_undef());
    };
    store_image_state(vm, &handle, true, dims);
    let _ = dispatch_event_with_options(handle, event_name, false, false, vm);
    Ok(js_undef())
}

/// Detached images that load. A page can drop its last reference to them before their event.
#[derive(Default)]
struct LoadingImages {
    /// In the order of their requests. The page can load the same image again.
    images: VecDeque<(ElementKey, JsValue)>,
}

#[derive(Clone, Copy)]
struct LoadingImagesRoot(Handle);

impl HostData for LoadingImages {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &(_, image) in &self.images {
            visitor(image);
        }
    }
}

/// Keep `image` alive until [`release_image`]. A request without an answer ages out.
fn hold_image(vm: &mut Vm, image: JsValue, handle: &ElementHandle) -> EcmaResult<()> {
    const MAX_HELD_IMAGES: usize = 4_096;
    let root = match get_vm_data::<LoadingImagesRoot>(vm).copied() {
        Some(root) => root.0,
        None => {
            let holder = vm.heap.alloc_object(None)?;
            vm.set_host_data(holder, Box::new(LoadingImages::default()))?;
            pin_internal_gc_root(vm, holder);
            set_vm_data(vm, LoadingImagesRoot(holder));
            holder
        }
    };
    if let Some(loading) = vm.host_data_mut::<LoadingImages>(root) {
        let key = key_of(handle);
        loading.images.retain(|(other, _)| *other != key);
        if loading.images.len() >= MAX_HELD_IMAGES {
            loading.images.pop_front();
        }
        loading.images.push_back((key, image));
    }
    Ok(())
}

/// The image at `handle` got its `load` or `error` event.
pub(crate) fn release_image(vm: &mut Vm, handle: &ElementHandle) {
    let Some(root) = get_vm_data::<LoadingImagesRoot>(vm).copied() else {
        return;
    };
    if let Some(loading) = vm.host_data_mut::<LoadingImages>(root.0) {
        let key = key_of(handle);
        loading.images.retain(|(other, _)| *other != key);
    }
}

/// Script set the `src` attribute of the `<img>` at `handle` to `url`.
pub(crate) fn image_src_set(
    vm: &mut Vm,
    image: JsValue,
    handle: &ElementHandle,
    url: &str,
) -> EcmaResult<()> {
    if !is_data_url_prefix(url) && !url.trim().is_empty() {
        let connected = crate::js::iframe::read_doc_dom(vm, handle.doc_id, |state| {
            state.dom.is_connected(handle.slot)
        })?;
        if !connected {
            hold_image(vm, image, handle)?;
        }
    }
    schedule_image_data_url_load(vm, image, handle, url)
}

/// Schedule a zero-delay `load` or `error` event task when `img.src` is set to a `data:` URL.
///
/// The JS `<img>` object handle is rooted inside the task closure data so detached `new Image()`
/// instances stay alive until their event handler fires.
fn schedule_image_data_url_load(
    vm: &mut Vm,
    img_val: JsValue,
    handle: &ElementHandle,
    raw_url: &str,
) -> EcmaResult<()> {
    let trimmed = raw_url.trim();
    if !trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        if let Some(st) = get_vm_data_mut::<ImageDataLoadState>(vm) {
            st.entries.remove(&key_of(handle));
        }
        return Ok(());
    }
    let Some(img_obj) = img_val.as_handle() else {
        return Ok(());
    };
    let (event_name, dims) = decode_image_data_url(trimmed);
    store_image_state(vm, handle, false, None);
    let cb = vm.alloc_host_fn_with_data(
        run_image_data_load,
        Box::new(ImageLoadTaskData {
            obj: img_obj,
            event_name,
            dims,
        }),
        "",
        0,
    )?;
    push_zero_delay_task(vm, cb, handle.doc_id)
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn new_image_data_url_fires_load_and_error_with_natural_dims() {
        crate::js::paint_bridge::register_image_dims_hook(|bytes| {
            if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
                let hdr = bytes.get(0..10)?;
                let w = u16::from_le_bytes([hdr[6], hdr[7]]);
                let h = u16::from_le_bytes([hdr[8], hdr[9]]);
                return Some((u32::from(w), u32::from(h)));
            }
            let hdr = bytes.get(0..24)?;
            if &hdr[0..8] != b"\x89PNG\r\n\x1a\n" {
                return None;
            }
            let w = u32::from_be_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
            let h = u32::from_be_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]);
            Some((w, h))
        });
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var res = {};
                var im = new Image();
                im.mark = "img";
                im.onload = function () {
                    res.ok = [this.mark, this.complete, this.naturalWidth, this.naturalHeight].join(":");
                    update();
                };
                im.onerror = function () {
                    res.ok = "unexpected-error";
                    update();
                };
                im.src = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

                var bad = new Image();
                bad.mark = "bad";
                bad.onload = function () {
                    res.bad = "unexpected-load";
                    update();
                };
                bad.onerror = function () {
                    res.bad = [this.mark, this.complete, this.naturalWidth, this.naturalHeight].join(":");
                    update();
                };
                bad.src = "data:image/png;base64,%%%invalid%%%";

                function update() {
                    document.getElementById("out").textContent = (res.ok || "") + "|" + (res.bad || "");
                }
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval Image data URL");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "img:true:1:1|bad:true:0:0"
        );
    }
}
