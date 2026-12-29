//! `IntersectionObserver` implementation backed by host `ElementHandle` geometry.

use std::any::Any;
use std::cell::RefCell;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use super::intersection_geometry::{Margin, Root, Sight, parse_margins, sight_of};
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_ranges::build_dom_rect;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, define_method, define_readonly_prop, get_prop, get_this_data,
    get_vm_data, install_host_data_object, js_bool, js_null, js_num, js_str, js_undef,
    pin_internal_gc_root, set_prop, set_vm_data, throw_dom_exception, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::uncaught::call_listener;

fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

/// Register the `IntersectionObserver` constructor on globals and `window`.
pub(crate) fn install_intersection_observer(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(intersection_observer_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "IntersectionObserver")?;
    define_method(vm, proto, "observe", Box::new(io_observe))?;
    define_method(vm, proto, "unobserve", Box::new(io_unobserve))?;
    define_method(vm, proto, "disconnect", Box::new(io_disconnect))?;
    define_method(vm, proto, "takeRecords", Box::new(io_take_records))?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "IntersectionObserver", val)?;
    vm.set_global("IntersectionObserver", val);
    Ok(())
}

/// One observed element, and what its last report said.
struct Observed {
    handle: ElementHandle,
    /// Number of thresholds that the visible share reached. Zero means out of view.
    reached: Option<usize>,
}

struct IntersectionObsState {
    callback: JsValue,
    /// Value of `root`, kept alive for the getter.
    root_value: JsValue,
    root: Root,
    margins: [Margin; 4],
    thresholds: Vec<f64>,
    doc_id: Option<u32>,
    targets: RefCell<Vec<Observed>>,
    records: RefCell<Vec<JsValue>>,
}

impl HostData for IntersectionObsState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.callback);
        visitor(self.root_value);
        for &r in self.records.borrow().iter() {
            visitor(r);
        }
    }
}

/// Observers with at least one target. They stay alive without a script reference.
#[derive(Default)]
struct ActiveObservers {
    observers: Vec<JsValue>,
}

impl HostData for ActiveObservers {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &observer in &self.observers {
            visitor(observer);
        }
    }
}

#[derive(Clone, Copy)]
struct ActiveObserversRoot(Handle);

fn active_observers(vm: &mut Vm) -> EcmaResult<&mut ActiveObservers> {
    let holder = match get_vm_data::<ActiveObserversRoot>(vm).copied() {
        Some(root) => root.0,
        None => {
            let holder = vm.heap.alloc_object(None)?;
            vm.set_host_data(holder, Box::new(ActiveObservers::default()))?;
            pin_internal_gc_root(vm, holder);
            set_vm_data(vm, ActiveObserversRoot(holder));
            holder
        }
    };
    vm.host_data_mut::<ActiveObservers>(holder)
        .ok_or_else(|| type_error("observer list is missing"))
}

fn parse_thresholds(vm: &mut Vm, opts: Option<Handle>) -> Vec<f64> {
    let Some(obj) = opts else {
        return vec![0.0];
    };
    let Ok(val) = get_prop(vm, obj, "threshold") else {
        return vec![0.0];
    };
    if let Some(arr) = val.as_handle()
        && let Ok(len_v) = get_prop(vm, arr, "length")
    {
        let len = vm.to_number(len_v) as usize;
        if len > 0 && len <= 128 {
            let mut out = Vec::with_capacity(len);
            for i in 0..len {
                if let Ok(item) = get_prop(vm, arr, &i.to_string()) {
                    let n = vm.to_number(item);
                    if n.is_finite() {
                        out.push(n.clamp(0.0, 1.0));
                    }
                }
            }
            if !out.is_empty() {
                out.sort_by(f64::total_cmp);
                return out;
            }
        }
    }
    let n = vm.to_number(val);
    if n.is_finite() {
        vec![n.clamp(0.0, 1.0)]
    } else {
        vec![0.0]
    }
}

fn intersection_observer_ctor(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(cb) {
        return Err(type_error(
            "IntersectionObserver requires a callable callback",
        ));
    }
    let opts = arg(args, 1).as_handle();
    let doc_id = active_doc_id(vm);
    let root_value = opts
        .and_then(|o| get_prop(vm, o, "root").ok())
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(js_null);
    let root = read_root(vm, root_value)?;
    let margin_text = opts
        .and_then(|o| get_prop(vm, o, "rootMargin").ok())
        .filter(|v| !v.is_undefined())
        .map_or_else(String::new, |v| vm.format_value(v));
    let Some(margins) = parse_margins(&margin_text) else {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            "rootMargin must be specified in pixels or percent.",
        ));
    };
    let thresholds = parse_thresholds(vm, opts);
    let t_vals: Vec<JsValue> = thresholds.iter().copied().map(js_num).collect();
    let t_arr = alloc_array(vm, t_vals)?;
    let [top, right, bottom, left] = margins;
    let rm_val = js_str(vm, &format!("{top} {right} {bottom} {left}"))?;
    let st = IntersectionObsState {
        callback: cb,
        root_value,
        root,
        margins,
        thresholds,
        doc_id,
        targets: RefCell::new(Vec::new()),
        records: RefCell::new(Vec::new()),
    };
    let proto = this
        .as_handle()
        .and_then(|h| vm.heap.obj(h))
        .and_then(|o| o.proto())
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, st)?;
    define_readonly_prop(vm, obj, "root", root_value)?;
    define_readonly_prop(vm, obj, "rootMargin", rm_val)?;
    define_readonly_prop(vm, obj, "thresholds", JsValue::from_handle(t_arr))?;
    Ok(JsValue::from_handle(obj))
}

fn read_root(vm: &mut Vm, value: JsValue) -> EcmaResult<Root> {
    if value.is_null() {
        return Ok(Root::Page);
    }
    let error = || type_error("IntersectionObserver root must be an Element or a Document");
    if let Some(element) = read_handle_from_value(vm, value) {
        return Ok(Root::Element(element));
    }
    let object = value.as_handle().ok_or_else(error)?;
    // A document names its root element.
    let html = get_prop(vm, object, "documentElement")?;
    read_handle_from_value(vm, html)
        .map(|html| Root::Document(html.doc_id))
        .ok_or_else(error)
}

fn io_observe(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = require_live_handle(vm, arg(args, 0))?;
    let doc_id = {
        let Some(st) = get_this_data::<IntersectionObsState>(vm, this) else {
            return Err(type_error("Illegal invocation"));
        };
        let mut targets = st.targets.borrow_mut();
        if targets.iter().any(|t| t.handle == target) {
            return Ok(js_undef());
        }
        targets.push(Observed {
            handle: target,
            reached: None,
        });
        st.doc_id
    };
    let active = active_observers(vm)?;
    if !active.observers.contains(&this) {
        active.observers.push(this);
    }
    // The first report comes with the next tick, so make sure that there is one.
    let wake = vm.alloc_host_method(Box::new(|_, _, _| Ok(js_undef())))?;
    crate::js::web_apis::push_zero_delay_task(vm, wake, doc_id)?;
    Ok(js_undef())
}

fn is_observing(vm: &Vm, observer: JsValue) -> bool {
    get_this_data::<IntersectionObsState>(vm, observer)
        .is_some_and(|st| !st.targets.borrow().is_empty())
}

/// Forget observers without targets.
fn drop_idle_observers(vm: &mut Vm) -> EcmaResult<()> {
    let mut observers = std::mem::take(&mut active_observers(vm)?.observers);
    observers.retain(|&observer| is_observing(vm, observer));
    active_observers(vm)?.observers = observers;
    Ok(())
}

/// Report each observed element that came into view, left it, or passed a threshold.
pub(crate) fn run_intersection_steps(vm: &mut Vm) -> EcmaResult<()> {
    if get_vm_data::<ActiveObserversRoot>(vm).is_none() {
        return Ok(());
    }
    let observers = active_observers(vm)?.observers.clone();
    let mark = save_gc_roots(vm);
    for &observer in &observers {
        push_gc_root(vm, observer);
    }
    let result = observers.into_iter().try_for_each(|observer| {
        measure_targets(vm, observer)?;
        deliver_records(vm, observer)
    });
    restore_gc_roots(vm, mark);
    result
}

fn measure_targets(vm: &mut Vm, observer: JsValue) -> EcmaResult<()> {
    let Some(st) = get_this_data::<IntersectionObsState>(vm, observer) else {
        return Ok(());
    };
    let (root, margins, thresholds) = (st.root.clone(), st.margins, st.thresholds.clone());
    let targets: Vec<_> = st
        .targets
        .borrow()
        .iter()
        .map(|t| (t.handle.clone(), t.reached))
        .collect();
    for (target, before) in targets {
        let sight = sight_of(vm, &target, &root, margins)?;
        let ratio = sight.ratio();
        let reached = if sight.visible.is_some() {
            thresholds.iter().filter(|t| **t <= ratio).count()
        } else {
            0
        };
        if before == Some(reached) {
            continue;
        }
        let entry = build_entry(vm, &target, &sight, reached > 0)?;
        if let Some(st) = get_this_data::<IntersectionObsState>(vm, observer) {
            st.records.borrow_mut().push(JsValue::from_handle(entry));
            let mut targets = st.targets.borrow_mut();
            if let Some(observed) = targets.iter_mut().find(|t| t.handle == target) {
                observed.reached = Some(reached);
            }
        }
    }
    Ok(())
}

fn deliver_records(vm: &mut Vm, observer: JsValue) -> EcmaResult<()> {
    let Some(st) = get_this_data::<IntersectionObsState>(vm, observer) else {
        return Ok(());
    };
    let (callback, doc_id) = (st.callback, st.doc_id);
    let records = std::mem::take(&mut *st.records.borrow_mut());
    if records.is_empty() {
        return Ok(());
    }
    let records = JsValue::from_handle(alloc_array(vm, records)?);
    call_listener(vm, doc_id, callback, observer, &[records, observer])?;
    Ok(())
}

fn build_entry(
    vm: &mut Vm,
    target: &ElementHandle,
    sight: &Sight,
    is_intersecting: bool,
) -> EcmaResult<Handle> {
    let time = with_bridge(vm, |s| s.elapsed_ms()).unwrap_or(0.0);
    let entry = alloc_object(vm)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(entry));
    let result = (|| -> EcmaResult<()> {
        crate::js::idl_core_ctors::set_instance_proto(vm, entry, "IntersectionObserverEntry");
        let rects = [
            ("boundingClientRect", sight.target),
            ("intersectionRect", sight.visible.unwrap_or_default()),
            ("rootBounds", sight.root),
        ];
        for (name, at) in rects {
            let rect = build_dom_rect(
                vm,
                f64::from(at.left),
                f64::from(at.top),
                f64::from(at.width()),
                f64::from(at.height()),
            )?;
            define_readonly_prop(vm, entry, name, JsValue::from_handle(rect))?;
        }
        let target = JsValue::from_handle(make_element_object(target.clone(), vm)?);
        define_readonly_prop(vm, entry, "target", target)?;
        define_readonly_prop(vm, entry, "intersectionRatio", js_num(sight.ratio()))?;
        define_readonly_prop(vm, entry, "isIntersecting", js_bool(is_intersecting))?;
        define_readonly_prop(vm, entry, "time", js_num(time))
    })();
    restore_gc_roots(vm, mark);
    result.map(|()| entry)
}

fn io_unobserve(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(target) = read_handle_from_value(vm, arg(args, 0))
        && let Some(st) = get_this_data::<IntersectionObsState>(vm, this)
    {
        st.targets.borrow_mut().retain(|t| t.handle != target);
    }
    drop_idle_observers(vm)?;
    Ok(js_undef())
}

fn io_disconnect(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(st) = get_this_data::<IntersectionObsState>(vm, this) {
        st.targets.borrow_mut().clear();
        st.records.borrow_mut().clear();
    }
    drop_idle_observers(vm)?;
    Ok(js_undef())
}

fn io_take_records(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let taken = get_this_data::<IntersectionObsState>(vm, this)
        .map(|st| std::mem::take(&mut *st.records.borrow_mut()))
        .unwrap_or_default();
    Ok(JsValue::from_handle(alloc_array(vm, taken)?))
}
