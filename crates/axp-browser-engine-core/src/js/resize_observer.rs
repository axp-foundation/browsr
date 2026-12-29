//! `ResizeObserver`: tells scripts about each change of the size of an element.

use std::any::Any;
use std::cell::RefCell;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{Display, StyleMap};
use crate::dom::SlabDom;
use crate::js::doc_layout_cache::compute_doc_layout_and_styles;
use crate::js::dom_ranges::build_dom_rect;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, define_method, define_readonly_prop, get_prop, get_this_data,
    get_vm_data, install_host_data_object, js_num, js_undef, pin_internal_gc_root, set_prop,
    set_vm_data, string_of, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::observer::is_callable;
use crate::js::uncaught::call_listener;
use crate::layout::LayoutTree;

const MAX_DEPTH: usize = 4_096;
const LOOP_MESSAGE: &str = "ResizeObserver loop completed with undelivered notifications.";

/// Box of the element that an observer watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchedBox {
    Content,
    Border,
    DevicePixelContent,
}

/// Size of an element in CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Size {
    /// Place of the content in the padding box.
    left: f32,
    top: f32,
    content: (f32, f32),
    border: (f32, f32),
}

impl Size {
    fn of(self, watched: WatchedBox) -> (f32, f32) {
        match watched {
            WatchedBox::Content | WatchedBox::DevicePixelContent => self.content,
            WatchedBox::Border => self.border,
        }
    }
}

struct Observed {
    handle: ElementHandle,
    watched: WatchedBox,
    /// Size in the last report. `None` before the first one.
    reported: Option<(f32, f32)>,
}

struct ResizeObsState {
    /// Place in the order of creation, which is also the order of the reports.
    number: u64,
    doc_id: Option<u32>,
    callback: JsValue,
    targets: RefCell<Vec<Observed>>,
}

impl HostData for ResizeObsState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.callback);
    }
}

/// Observers with at least one target, oldest first. They stay alive without a script reference.
#[derive(Default)]
struct ActiveObservers {
    /// Number of observers that the page created.
    created: u64,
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

/// Register the `ResizeObserver` constructor on globals and `window`.
pub(crate) fn install_resize_observer(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(resize_observer_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "ResizeObserver")?;
    define_method(vm, proto, "observe", Box::new(ro_observe))?;
    define_method(vm, proto, "unobserve", Box::new(ro_unobserve))?;
    define_method(vm, proto, "disconnect", Box::new(ro_disconnect))?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "ResizeObserver", val)?;
    vm.set_global("ResizeObserver", val);
    Ok(())
}

fn resize_observer_ctor(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let callback = arg(args, 0);
    if !is_callable(callback) {
        return Err(type_error("ResizeObserver requires a callable callback"));
    }
    let active = active_observers(vm)?;
    active.created += 1;
    let state = ResizeObsState {
        number: active.created,
        doc_id: active_doc_id(vm),
        callback,
        targets: RefCell::new(Vec::new()),
    };
    let proto = this
        .as_handle()
        .and_then(|h| vm.heap.obj(h))
        .and_then(|o| o.proto())
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, state)?;
    Ok(JsValue::from_handle(obj))
}

fn read_watched_box(vm: &mut Vm, options: JsValue) -> EcmaResult<WatchedBox> {
    let Some(options) = options.as_handle() else {
        return Ok(WatchedBox::Content);
    };
    let value = get_prop(vm, options, "box")?;
    if value.is_undefined() {
        return Ok(WatchedBox::Content);
    }
    match string_of(vm, value).as_str() {
        "content-box" => Ok(WatchedBox::Content),
        "border-box" => Ok(WatchedBox::Border),
        "device-pixel-content-box" => Ok(WatchedBox::DevicePixelContent),
        other => Err(type_error(&format!(
            "The provided value '{other}' is not a valid enum value of type ResizeObserverBoxOptions."
        ))),
    }
}

fn ro_observe(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, arg(args, 0))?;
    let watched = read_watched_box(vm, arg(args, 1))?;
    let doc_id = {
        let Some(state) = get_this_data::<ResizeObsState>(vm, this) else {
            return Err(type_error("Illegal invocation"));
        };
        let mut targets = state.targets.borrow_mut();
        if targets
            .iter()
            .any(|t| t.handle == handle && t.watched == watched)
        {
            return Ok(js_undef());
        }
        targets.retain(|t| t.handle != handle);
        targets.push(Observed {
            handle,
            watched,
            reported: None,
        });
        state.doc_id
    };
    let active = active_observers(vm)?;
    if !active.observers.contains(&this) {
        active.observers.push(this);
        let mut observers = std::mem::take(&mut active.observers);
        observers.sort_by_key(|&observer| {
            get_this_data::<ResizeObsState>(vm, observer).map(|state| state.number)
        });
        active_observers(vm)?.observers = observers;
    }
    wake_next_tick(vm, doc_id)?;
    Ok(js_undef())
}

/// Reports come at the end of a tick, so make sure that there is one.
fn wake_next_tick(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<()> {
    let wake = vm.alloc_host_method(Box::new(|_, _, _| Ok(js_undef())))?;
    crate::js::web_apis::push_zero_delay_task(vm, wake, doc_id)?;
    Ok(())
}

fn ro_unobserve(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = read_handle_from_value(vm, arg(args, 0));
    let Some(state) = get_this_data::<ResizeObsState>(vm, this) else {
        return Err(type_error("Illegal invocation"));
    };
    let handle = handle.ok_or_else(|| type_error("unobserve requires an Element"))?;
    state.targets.borrow_mut().retain(|t| t.handle != handle);
    drop_idle_observers(vm)?;
    Ok(js_undef())
}

fn ro_disconnect(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(state) = get_this_data::<ResizeObsState>(vm, this) else {
        return Err(type_error("Illegal invocation"));
    };
    state.targets.borrow_mut().clear();
    drop_idle_observers(vm)?;
    Ok(js_undef())
}

/// Forget observers without targets.
fn drop_idle_observers(vm: &mut Vm) -> EcmaResult<()> {
    let mut observers = std::mem::take(&mut active_observers(vm)?.observers);
    observers.retain(|&observer| {
        get_this_data::<ResizeObsState>(vm, observer)
            .is_some_and(|state| !state.targets.borrow().is_empty())
    });
    active_observers(vm)?.observers = observers;
    Ok(())
}

/// Forget the observers of the document `doc_id`, and its elements in other observers.
pub(crate) fn remove_doc_resize_observers(vm: &mut Vm, doc_id: Option<u32>) {
    if get_vm_data::<ActiveObserversRoot>(vm).is_none() {
        return;
    }
    let observers = active_observers(vm).map_or_else(|_| Vec::new(), |a| a.observers.clone());
    for observer in observers {
        if let Some(state) = get_this_data::<ResizeObsState>(vm, observer) {
            let mut targets = state.targets.borrow_mut();
            targets.retain(|t| state.doc_id != doc_id && t.handle.doc_id != doc_id);
        }
    }
    // The list exists, so this has no error to report.
    let _ = drop_idle_observers(vm);
}

/// Return how many elements are around `slot`.
fn depth_of(dom: &SlabDom, slot: u32) -> usize {
    std::iter::successors(dom.get(slot), |node| {
        dom.get(node.shadow_host.unwrap_or(node.parent))
    })
    .take(MAX_DEPTH)
    .count()
}

/// Return the size of the box of `slot`. An element without a box has the size zero.
fn size_of(dom: &SlabDom, layout: &LayoutTree, styles: &StyleMap, slot: u32) -> Size {
    let (Some(layout_box), Some(style), Some(node)) =
        (layout.get(slot), styles.get(&slot), dom.get(slot))
    else {
        return Size::default();
    };
    let (width, height) = (layout_box.bounds.width, layout_box.bounds.height);
    let is_flex_item = styles
        .get(&node.parent)
        .is_some_and(|parent| matches!(parent.display, Display::Flex | Display::Grid));
    let is_replaced = node.tag().is_some_and(|tag| {
        [
            "img", "svg", "canvas", "video", "audio", "iframe", "embed", "object", "input",
            "button", "select", "textarea",
        ]
        .iter()
        .any(|known| tag.eq_ignore_ascii_case(known))
    });
    if style.display == Display::Inline && !is_flex_item && !is_replaced {
        return Size::default();
    }
    let [top, right, bottom, left] = style.border_sides.used_widths();
    let padding = &style.padding;
    let [pad_top, pad_right, pad_bottom, pad_left] =
        [padding.top, padding.right, padding.bottom, padding.left].map(|side| side.max(0.0));
    Size {
        left: pad_left,
        top: pad_top,
        content: (
            (width - left - right - pad_left - pad_right).max(0.0),
            (height - top - bottom - pad_top - pad_bottom).max(0.0),
        ),
        border: (width, height),
    }
}

/// An element with a new size.
struct Change {
    handle: ElementHandle,
    size: Size,
    depth: usize,
}

/// Return the elements of `observer` of which the size is not the reported one.
fn changes_of(vm: &mut Vm, observer: JsValue) -> EcmaResult<Vec<Change>> {
    let Some(state) = get_this_data::<ResizeObsState>(vm, observer) else {
        return Ok(Vec::new());
    };
    let targets: Vec<_> = state
        .targets
        .borrow()
        .iter()
        .map(|t| (t.handle.clone(), t.watched, t.reported))
        .collect();
    let mut changes = Vec::new();
    for (handle, watched, reported) in targets {
        let (slot, generation) = (handle.slot, handle.generation);
        let (size, depth) =
            compute_doc_layout_and_styles(vm, handle.doc_id, |dom, layout, styles| {
                if dom.get_checked(slot, generation).is_none() {
                    return (Size::default(), 0);
                }
                (size_of(dom, layout, styles, slot), depth_of(dom, slot))
            })?;
        if reported != Some(size.of(watched)) {
            changes.push(Change {
                handle,
                size,
                depth,
            });
        }
    }
    Ok(changes)
}

/// Report the new sizes of observed elements.
///
/// A callback can change sizes again. Those reports go out in the same tick, but only for
/// elements deeper than all elements of the round before, so that the loop ends.
pub(crate) fn run_resize_observer_steps(vm: &mut Vm) -> EcmaResult<()> {
    if get_vm_data::<ActiveObserversRoot>(vm).is_none() {
        return Ok(());
    }
    let mut least_depth = 0;
    loop {
        let observers = active_observers(vm)?.observers.clone();
        let mark = save_gc_roots(vm);
        for &observer in &observers {
            push_gc_root(vm, observer);
        }
        let round = run_round(vm, &observers, least_depth);
        restore_gc_roots(vm, mark);
        let (next_depth, skipped) = round?;
        let Some(next_depth) = next_depth else {
            if let Some(doc_id) = skipped {
                crate::js::window_events::fire_window_error(vm, doc_id, LOOP_MESSAGE, None)?;
                wake_next_tick(vm, doc_id)?;
            }
            return Ok(());
        };
        least_depth = next_depth + 1;
    }
}

/// Report the changes at `least_depth` and deeper.
///
/// Return the least depth of the reported elements, and a document with changes left out.
fn run_round(
    vm: &mut Vm,
    observers: &[JsValue],
    least_depth: usize,
) -> EcmaResult<(Option<usize>, Option<Option<u32>>)> {
    let mut reports = Vec::new();
    let mut skipped = None;
    let mut shallowest = None;
    for &observer in observers {
        let (now, later): (Vec<_>, Vec<_>) = changes_of(vm, observer)?
            .into_iter()
            .partition(|change| change.depth >= least_depth);
        if !later.is_empty() {
            skipped = get_this_data::<ResizeObsState>(vm, observer).map(|state| state.doc_id);
        }
        shallowest = now
            .iter()
            .map(|change| change.depth)
            .chain(shallowest)
            .min();
        if !now.is_empty() {
            reports.push((observer, now));
        }
    }
    for (observer, changes) in reports {
        report(vm, observer, changes)?;
    }
    Ok((shallowest, skipped))
}

fn report(vm: &mut Vm, observer: JsValue, changes: Vec<Change>) -> EcmaResult<()> {
    let Some(state) = get_this_data::<ResizeObsState>(vm, observer) else {
        return Ok(());
    };
    let (callback, doc_id) = (state.callback, state.doc_id);
    for change in &changes {
        let mut targets = state.targets.borrow_mut();
        if let Some(target) = targets.iter_mut().find(|t| t.handle == change.handle) {
            target.reported = Some(change.size.of(target.watched));
        }
    }
    let mark = save_gc_roots(vm);
    push_gc_root(vm, observer);
    let result = (|| -> EcmaResult<()> {
        let mut entries = Vec::with_capacity(changes.len());
        for change in changes {
            let entry = JsValue::from_handle(build_entry(vm, change)?);
            push_gc_root(vm, entry);
            entries.push(entry);
        }
        let entries = JsValue::from_handle(alloc_array(vm, entries)?);
        push_gc_root(vm, entries);
        call_listener(vm, doc_id, callback, observer, &[entries, observer])?;
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    result
}

fn build_size(vm: &mut Vm, (width, height): (f32, f32)) -> EcmaResult<JsValue> {
    let size = alloc_object(vm)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(size));
    let result = (|| {
        crate::js::idl_core_ctors::set_instance_proto(vm, size, "ResizeObserverSize");
        define_readonly_prop(vm, size, "inlineSize", js_num(f64::from(width)))?;
        define_readonly_prop(vm, size, "blockSize", js_num(f64::from(height)))?;
        alloc_array(vm, vec![JsValue::from_handle(size)])
    })();
    restore_gc_roots(vm, mark);
    result.map(JsValue::from_handle)
}

fn build_entry(vm: &mut Vm, change: Change) -> EcmaResult<Handle> {
    let entry = alloc_object(vm)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(entry));
    let result = (|| -> EcmaResult<()> {
        crate::js::idl_core_ctors::set_instance_proto(vm, entry, "ResizeObserverEntry");
        let Size {
            left,
            top,
            content,
            border,
        } = change.size;
        let target = JsValue::from_handle(make_element_object(change.handle, vm)?);
        define_readonly_prop(vm, entry, "target", target)?;
        let rect = build_dom_rect(
            vm,
            f64::from(left),
            f64::from(top),
            f64::from(content.0),
            f64::from(content.1),
        )?;
        define_readonly_prop(vm, entry, "contentRect", JsValue::from_handle(rect))?;
        let pixels = (content.0.round(), content.1.round());
        for (name, size) in [
            ("borderBoxSize", border),
            ("contentBoxSize", content),
            ("devicePixelContentBoxSize", pixels),
        ] {
            let size = build_size(vm, size)?;
            define_readonly_prop(vm, entry, name, size)?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    result.map(|()| entry)
}
