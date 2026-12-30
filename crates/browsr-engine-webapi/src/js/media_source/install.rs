//! Global constructors and the object addresses of media sources.

use ecmar::{EcmaResult, Handle, HostMethodFn, JsValue, Vm};

use super::state::{SourceData, roots, roots_mut};
use super::{buffer, list, source};
use crate::js::blob::{register_blob_url, revoke_blob_url};
use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, js_null, js_str, js_undef, set_prop,
    throw_dom_exception, type_error,
};

const MAX_OBJECT_URLS: usize = 2_048;

pub(super) type Method = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;

/// Register `MediaSource`, `SourceBuffer`, and `SourceBufferList`.
pub(crate) fn install_media_source_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    source::install(vm, window)?;
    buffer::install(vm, window)?;
    list::install(vm, window)
}

pub(super) fn illegal_ctor(_: &mut Vm, _: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

pub(super) fn define_all(
    vm: &mut Vm,
    proto: Handle,
    accessors: &[(&str, Method, Option<Method>)],
    methods: &[(&str, Method)],
) -> EcmaResult<()> {
    for &(name, get, set) in accessors {
        let set = set.map(|set| Box::new(set) as HostMethodFn);
        define_accessor(vm, proto, name, Some(Box::new(get)), set)?;
    }
    for &(name, method) in methods {
        define_method(vm, proto, name, Box::new(method))?;
    }
    Ok(())
}

pub(super) fn set_null_handlers(vm: &mut Vm, object: Handle, names: &[&str]) -> EcmaResult<()> {
    for name in names {
        set_prop(vm, object, name, js_null())?;
    }
    Ok(())
}

/// Native `URL.createObjectURL(blobOrMediaSource)` implementation.
pub(crate) fn url_create_object_url(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let wrong = || type_error("createObjectURL requires a Blob or a MediaSource");
    let object = arg(args, 0).as_handle().ok_or_else(wrong)?;
    if let Some(url) = register_blob_url(vm, object)? {
        return js_str(vm, &url);
    }
    vm.host_data::<SourceData>(object).ok_or_else(wrong)?;
    let count = roots_mut(vm)?.urls.len();
    if count >= MAX_OBJECT_URLS {
        let message = format!("a page can hold {MAX_OBJECT_URLS} MediaSource addresses");
        return Err(throw_dom_exception(vm, "QuotaExceededError", &message));
    }
    let store = crate::js::ecmar_rt::get_vm_data_mut::<crate::js::media_state::MediaStore>(vm)
        .ok_or_else(|| type_error("media store not initialized"))?;
    store.next_url_id = store.next_url_id.wrapping_add(1);
    let url = format!("blob:axp-media/{}", store.next_url_id);
    roots_mut(vm)?.urls.insert(url.clone(), object);
    js_str(vm, &url)
}

/// Native `URL.revokeObjectURL(url)` implementation. An attached element plays on.
pub(crate) fn url_revoke_object_url(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let url = arg_str(vm, args, 0);
    revoke_blob_url(vm, &url);
    if roots(vm).is_some_and(|roots| roots.urls.contains_key(&url)) {
        roots_mut(vm)?.urls.remove(&url);
    }
    Ok(js_undef())
}

/// `true` for the address of a `MediaSource`.
pub(crate) fn is_source_url(vm: &Vm, url: &str) -> bool {
    roots(vm).is_some_and(|roots| roots.urls.contains_key(url))
}
