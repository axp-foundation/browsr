//! Global `Audio` constructor (`new Audio(src)`).

use ecmar::{EcmaResult, Handle, JsValue, PropertyAttributes, Vm};

use crate::js::ecmar_rt::{arg, define_ctor_meta, set_prop, string_of};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::iframe::with_doc_dom;
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::media_playback::{facts_of, load_element};

/// Install `Audio`, whose objects are `HTMLAudioElement` elements.
pub(super) fn install_audio_ctor(
    vm: &mut Vm,
    window: Handle,
    audio_proto: Option<Handle>,
) -> EcmaResult<()> {
    let (ctor, own_proto) = vm.create_constructor(Box::new(audio_ctor))?;
    let proto = JsValue::from_handle(audio_proto.unwrap_or(own_proto));
    // A constructor keeps its prototype in its own place, which only a write reaches.
    let open = PropertyAttributes::new(true, false, true);
    vm.define_property(ctor, "prototype", proto, open)?;
    set_prop(vm, ctor, "prototype", proto)?;
    let fixed = PropertyAttributes::new(false, false, false);
    vm.define_property(ctor, "prototype", proto, fixed)?;
    define_ctor_meta(vm, ctor, "Audio", 0)?;
    let ctor = JsValue::from_handle(ctor);
    set_prop(vm, window, "Audio", ctor)?;
    vm.set_global("Audio", ctor);
    Ok(())
}

fn audio_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let mut attrs = vec![("preload".to_owned(), "auto".to_owned())];
    let src = arg(args, 0);
    if !src.is_undefined() {
        attrs.push(("src".to_owned(), string_of(vm, src)));
    }
    let handle = with_doc_dom(vm, doc_id, |state| {
        let tag = "audio".to_owned();
        let slot = state
            .dom
            .alloc_slot(crate::dom::NodeKind::Element { tag }, attrs);
        ElementHandle {
            slot,
            generation: state.dom.get(slot).map_or(0, |node| node.generation),
            doc_id,
        }
    })?;
    let element = make_element_object(handle.clone(), vm)?;
    if !src.is_undefined() {
        let facts = facts_of(vm, &handle)?;
        load_element(vm, &facts)?;
    }
    Ok(JsValue::from_handle(element))
}
