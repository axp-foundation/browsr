//! Per-realm host state and internal GC roots, kept on `Object.prototype` without exposing properties.

use std::any::{Any, TypeId};

use ecmar::{Handle, HostData, JsValue, RealmId, Vm};

use crate::js::dom_index::FxHashMap;

struct VmInternalGcRootsOwner(Handle);

/// Host data of one realm, stored on that realm's `Object.prototype`.
///
/// The prototype lives exactly as long as its realm, also after `drop_realm` while script still
/// refers to the realm. A function taken from a removed iframe keeps its prototypes this way.
#[derive(Default)]
struct RealmHostData {
    handles: Vec<Handle>,
    states: FxHashMap<TypeId, Box<dyn Any>>,
}

impl HostData for RealmHostData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in &self.handles {
            visitor(JsValue::from_handle(h));
        }
    }
}

fn realm_host_data(vm: &Vm) -> Option<&RealmHostData> {
    vm.host_data::<RealmHostData>(vm.object_proto()?)
}

fn ensure_realm_host_data(vm: &mut Vm, owner: Handle) -> Option<&mut RealmHostData> {
    if vm.host_data::<RealmHostData>(owner).is_none()
        && let Err(err) = vm.set_host_data(owner, Box::new(RealmHostData::default()))
    {
        debug_assert!(
            false,
            "failed to attach host data to Object.prototype: {err}"
        );
        return None;
    }
    vm.host_data_mut::<RealmHostData>(owner)
}

/// Store `data` for the current realm only.
pub(crate) fn set_realm_state<T: 'static>(vm: &mut Vm, data: T) {
    if let Some(owner) = vm.object_proto()
        && let Some(host) = ensure_realm_host_data(vm, owner)
    {
        host.states.insert(TypeId::of::<T>(), Box::new(data));
    }
}

/// Borrow the state of type `T` that belongs to the current realm.
#[must_use]
pub(crate) fn get_realm_state<T: 'static>(vm: &Vm) -> Option<&T> {
    realm_host_data(vm)?
        .states
        .get(&TypeId::of::<T>())?
        .downcast_ref()
}

/// Mutably borrow the state of type `T` that belongs to the current realm.
#[must_use]
pub(crate) fn get_realm_state_mut<T: 'static>(vm: &mut Vm) -> Option<&mut T> {
    let owner = vm.object_proto()?;
    vm.host_data_mut::<RealmHostData>(owner)?
        .states
        .get_mut(&TypeId::of::<T>())?
        .downcast_mut()
}

/// Return `true` when `handle` is the `Object.prototype` of any realm with web APIs.
#[must_use]
pub(crate) fn is_object_prototype(vm: &Vm, handle: Handle) -> bool {
    vm.object_proto() == Some(handle) || vm.host_data::<RealmHostData>(handle).is_some()
}

/// Keep `handle` alive for as long as the current realm lives.
pub(crate) fn pin_realm_gc_root(vm: &mut Vm, handle: Handle) {
    if let Some(owner) = vm.object_proto()
        && let Some(host) = ensure_realm_host_data(vm, owner)
        && !host.handles.contains(&handle)
    {
        host.handles.push(handle);
    }
}

fn root_object_proto(vm: &mut Vm) -> Option<Handle> {
    if vm.current_realm() == RealmId::ROOT {
        vm.object_proto()
    } else {
        vm.with_realm(RealmId::ROOT, |vm| Ok(vm.object_proto()))
            .ok()
            .flatten()
    }
    .filter(|&h| vm.heap.obj(h).is_some())
}

/// Pin an internal VM heap handle as a GC root without exposing any property on `globalThis`.
///
/// The root list is stored as [`HostData`] on `RealmId::ROOT`'s `Object.prototype`, which is
/// permanently rooted for the entire [`Vm`] lifetime, cannot be dropped by `drop_realm`, and is
/// never overwritten by `set_global("globalThis", ...)`.
pub(crate) fn pin_internal_gc_root(vm: &mut Vm, handle: Handle) {
    let owner = if let Some(existing) = vm.host_state::<VmInternalGcRootsOwner>()
        && vm.heap.obj(existing.0).is_some()
    {
        existing.0
    } else {
        let Some(proto) = root_object_proto(vm) else {
            return;
        };
        vm.set_host_state(VmInternalGcRootsOwner(proto));
        proto
    };
    if let Some(host) = ensure_realm_host_data(vm, owner)
        && !host.handles.contains(&handle)
    {
        host.handles.push(handle);
    }
}

#[cfg(test)]
mod tests {
    use ecmar::{JsValue, Realm};

    use super::pin_internal_gc_root;

    #[test]
    fn pinned_root_from_child_realm_survives_drop_and_gc_reuse() {
        let mut realm = Realm::new().expect("create realm");
        let vm = realm.vm_mut();

        let child = vm.create_realm().expect("create child realm");
        let pinned = vm
            .with_realm(child, |vm| {
                let obj = vm.heap.alloc_object(vm.object_proto())?;
                let obj_val = JsValue::from_handle(obj);
                vm.set_property(obj_val, "sentinel", JsValue::from_int(42))?;
                let tag = vm.heap.alloc_string("alive")?;
                vm.set_property(obj_val, "tag", tag)?;
                pin_internal_gc_root(vm, obj);
                Ok(obj)
            })
            .expect("pin object inside child realm");

        assert!(vm.drop_realm(child), "child realm must drop cleanly");

        vm.collect_garbage();
        vm.collect_garbage();

        let root_proto = vm.object_proto();
        for i in 0..50_000 {
            let tmp = vm.heap.alloc_object(root_proto).expect("alloc temp object");
            vm.set_property(JsValue::from_handle(tmp), "overwrite", JsValue::from_int(i))
                .expect("set overwrite prop");
            if i % 10_000 == 9_999 {
                vm.collect_garbage();
            }
        }
        vm.collect_garbage();

        assert!(
            vm.heap.obj(pinned).is_some(),
            "pinned object handle must remain a live ordinary object"
        );
        let pinned_val = JsValue::from_handle(pinned);
        let sentinel = vm
            .get_property(pinned_val, "sentinel")
            .expect("read sentinel");
        assert_eq!(sentinel.as_number(), Some(42.0));
        let tag = vm.get_property(pinned_val, "tag").expect("read tag");
        assert_eq!(vm.format_value(tag), "alive");
        let overwrite = vm
            .get_property(pinned_val, "overwrite")
            .expect("read overwrite");
        assert!(
            overwrite.is_undefined(),
            "pinned object slot must not have been reused"
        );

        let extra = vm
            .heap
            .alloc_object(root_proto)
            .expect("alloc extra object");
        let extra_val = JsValue::from_handle(extra);
        vm.set_property(extra_val, "id", JsValue::from_int(99))
            .expect("set id");
        pin_internal_gc_root(vm, extra);
        vm.collect_garbage();
        vm.collect_garbage();
        assert_eq!(
            vm.get_property(extra_val, "id")
                .expect("read extra id")
                .as_number(),
            Some(99.0)
        );
    }
}
