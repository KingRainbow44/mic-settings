use std::ffi::c_void;
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{E_NOINTERFACE, E_NOTIMPL, E_POINTER, S_OK};
use windows::Win32::Media::Audio::Apo::{
    IAudioProcessingObject, IAudioProcessingObject_Vtbl, IAudioProcessingObjectConfiguration_Vtbl,
    IAudioProcessingObjectRT_Vtbl, IAudioSystemEffects3_Vtbl,
};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, IUnknownImpl, Interface};
use windows_core::{ComObject, ComObjectInner};

use crate::com::effect::Effect;

static INNER: IUnknown_Vtbl = IUnknown_Vtbl {
    QueryInterface: inner_query,
    AddRef: inner_add_ref,
    Release: inner_release,
};
// The number is how many pointers the field sits behind the start of the object.
static PROCESSING: IAudioProcessingObject_Vtbl =
    IAudioProcessingObject_Vtbl::new::<ApoObject, -1>();
static REALTIME: IAudioProcessingObjectRT_Vtbl =
    IAudioProcessingObjectRT_Vtbl::new::<ApoObject, -2>();
static CONFIGURATION: IAudioProcessingObjectConfiguration_Vtbl =
    IAudioProcessingObjectConfiguration_Vtbl::new::<ApoObject, -3>();
static EFFECTS: IAudioSystemEffects3_Vtbl = IAudioSystemEffects3_Vtbl::new::<ApoObject, -4>();

const _: () = {
    const POINTER_BYTES: usize = size_of::<usize>();
    assert!(offset_of!(ApoObject, inner) == 0);
    assert!(offset_of!(ApoObject, processing) == POINTER_BYTES);
    assert!(offset_of!(ApoObject, realtime) == 2 * POINTER_BYTES);
    assert!(offset_of!(ApoObject, configuration) == 3 * POINTER_BYTES);
    assert!(offset_of!(ApoObject, effects) == 4 * POINTER_BYTES);
};

/// Written by hand, as `#[implement]` refuses the outer object that the audio engine passes.
#[repr(C)]
pub(super) struct ApoObject {
    inner: &'static IUnknown_Vtbl,
    processing: &'static IAudioProcessingObject_Vtbl,
    realtime: &'static IAudioProcessingObjectRT_Vtbl,
    configuration: &'static IAudioProcessingObjectConfiguration_Vtbl,
    effects: &'static IAudioSystemEffects3_Vtbl,
    references: AtomicU32,
    outer: *mut c_void,
    pub(super) effect: Effect,
}

const _: () = {
    const fn assert_shareable<T: Send + Sync>() {}
    assert_shareable::<Effect>();
};

// SAFETY: `Effect` is checked above, the count is an atomic, and `outer` never changes and
// belongs to the audio engine, which may call it from any thread as well.
unsafe impl Send for ApoObject {}
// SAFETY: as above.
unsafe impl Sync for ApoObject {}

impl ApoObject {
    /// The result holds one reference. `outer` gets none from us, or the two would never go away.
    pub(super) fn create(outer: *mut c_void, state_file: PathBuf) -> *mut c_void {
        let object = Self {
            inner: &INNER,
            processing: &PROCESSING,
            realtime: &REALTIME,
            configuration: &CONFIGURATION,
            effects: &EFFECTS,
            references: AtomicU32::new(1),
            outer,
            effect: Effect::new(state_file),
        };

        Box::into_raw(Box::new(object)).cast()
    }

    /// The object that answers for our interfaces: the outer one, or ourselves without it.
    fn controlling(&self) -> *mut c_void {
        if self.outer.is_null() {
            (&raw const *self).cast_mut().cast()
        } else {
            self.outer
        }
    }

    fn controlling_vtable(&self) -> &IUnknown_Vtbl {
        // SAFETY: every COM object starts with a pointer to a table that starts like this one.
        unsafe { &**self.controlling().cast::<*const IUnknown_Vtbl>() }
    }
}

unsafe extern "system" fn inner_query(
    this: *mut c_void,
    interface_id: *const GUID,
    interface: *mut *mut c_void,
) -> HRESULT {
    if interface_id.is_null() || interface.is_null() {
        return E_POINTER;
    }
    // SAFETY: `inner` is the first field, so `this` is the whole object.
    let object = unsafe { &*this.cast::<ApoObject>() };
    // SAFETY: checked for null above.
    let interface_id = unsafe { &*interface_id };

    let found: *const c_void = if *interface_id == IUnknown::IID {
        this
    } else if IAudioProcessingObject_Vtbl::matches(interface_id) {
        (&raw const object.processing).cast()
    } else if IAudioProcessingObjectRT_Vtbl::matches(interface_id) {
        (&raw const object.realtime).cast()
    } else if IAudioProcessingObjectConfiguration_Vtbl::matches(interface_id) {
        (&raw const object.configuration).cast()
    } else if IAudioSystemEffects3_Vtbl::matches(interface_id) {
        (&raw const object.effects).cast()
    } else {
        // SAFETY: checked for null above.
        unsafe { interface.write(null_mut()) };
        return E_NOINTERFACE;
    };

    if *interface_id == IUnknown::IID {
        // SAFETY: `this` is the live object we were called on.
        unsafe { inner_add_ref(this) };
    } else {
        object.AddRef();
    }
    // SAFETY: checked for null above.
    unsafe { interface.write(found.cast_mut()) };

    S_OK
}

unsafe extern "system" fn inner_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: `inner` is the first field, so `this` is the whole object.
    let object = unsafe { &*this.cast::<ApoObject>() };

    object.references.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn inner_release(this: *mut c_void) -> u32 {
    // SAFETY: `inner` is the first field, so `this` is the whole object.
    let object = unsafe { &*this.cast::<ApoObject>() };
    let references_left = object.references.fetch_sub(1, Ordering::AcqRel) - 1;
    if references_left == 0 {
        // SAFETY: that was the last reference to a box that `create` made.
        let object = unsafe { Box::from_raw(this.cast::<ApoObject>()) };
        // An engine that panics while it goes away must not take the audio service with it.
        let _ = catch_unwind(AssertUnwindSafe(|| drop(object)));
    }

    references_left
}

impl IUnknownImpl for ApoObject {
    type Impl = Effect;
    type Identity = IAudioProcessingObject;

    fn get_impl(&self) -> &Effect {
        &self.effect
    }

    fn get_impl_mut(&mut self) -> &mut Effect {
        &mut self.effect
    }

    fn into_inner(self) -> Effect {
        self.effect
    }

    unsafe fn QueryInterface(
        &self,
        interface_id: *const GUID,
        interface: *mut *mut c_void,
    ) -> HRESULT {
        let query = self.controlling_vtable().QueryInterface;
        // SAFETY: the controlling object is alive, and the caller vouches for the pointers.
        unsafe { query(self.controlling(), interface_id, interface) }
    }

    fn AddRef(&self) -> u32 {
        // SAFETY: the controlling object is alive for as long as we are.
        unsafe { (self.controlling_vtable().AddRef)(self.controlling()) }
    }

    unsafe fn Release(this: *mut Self) -> u32 {
        // SAFETY: the caller gives back a reference, so the object is still alive.
        let object = unsafe { &*this };
        let (release, controlling) = (object.controlling_vtable().Release, object.controlling());
        // SAFETY: both belong to the live controlling object.
        unsafe { release(controlling) }
    }

    fn is_reference_count_one(&self) -> bool {
        self.references.load(Ordering::Acquire) == 1
    }

    unsafe fn GetTrustLevel(&self, _value: *mut i32) -> HRESULT {
        E_NOTIMPL
    }

    fn to_object(&self) -> ComObject<Effect> {
        unreachable!("the audio engine only gets raw interfaces")
    }
}

impl ComObjectInner for Effect {
    type Outer = ApoObject;

    fn into_object(self) -> ComObject<Self> {
        unreachable!("the audio engine only gets raw interfaces")
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Media::Audio::Apo::{
        IAudioProcessingObjectConfiguration, IAudioProcessingObjectRT, IAudioProcessingObjectVBR,
        IAudioSystemEffects, IAudioSystemEffects2, IAudioSystemEffects3,
    };
    use windows::core::implement;

    use super::*;

    /// Knows none of our interfaces, so an answer shows who was asked.
    #[implement]
    struct Outer;

    fn create(outer: *mut c_void) -> IUnknown {
        // SAFETY: `create` returns one reference, and we take it over.
        unsafe { IUnknown::from_raw(ApoObject::create(outer, PathBuf::new())) }
    }

    fn references(object: &IUnknown) -> u32 {
        // SAFETY: every test passes an object that `create` made.
        unsafe { &*object.as_raw().cast::<ApoObject>() }
            .references
            .load(Ordering::Relaxed)
    }

    #[test]
    fn an_object_without_an_outer_answers_for_itself() {
        let object = create(null_mut());
        let realtime: IAudioProcessingObjectRT = object.cast().unwrap();
        let processing: IAudioProcessingObject = realtime.cast().unwrap();
        processing
            .cast::<IAudioProcessingObjectConfiguration>()
            .unwrap();
        processing.cast::<IAudioSystemEffects>().unwrap();
        processing.cast::<IAudioSystemEffects2>().unwrap();
        processing.cast::<IAudioSystemEffects3>().unwrap();

        assert!(processing.cast::<IAudioProcessingObjectVBR>().is_err());
        assert_eq!(processing.cast::<IUnknown>().unwrap(), object);
        assert_eq!(references(&object), 3);
    }

    #[test]
    fn an_aggregated_object_counts_and_answers_through_its_outer() {
        let outer: IUnknown = Outer.into();
        let inner = create(outer.as_raw());
        let processing: IAudioProcessingObject = inner.cast().unwrap();

        assert_eq!(references(&inner), 1, "the outer object is counted instead");
        assert_eq!(processing.cast::<IUnknown>().unwrap(), outer);
        assert!(processing.cast::<IAudioProcessingObjectRT>().is_err());
        assert!(inner.cast::<IAudioProcessingObjectRT>().is_ok());
    }

    #[test]
    fn a_query_without_a_place_for_the_answer_is_refused() {
        let object = create(null_mut());
        // SAFETY: the object is alive, and null is what we test.
        let result = unsafe { inner_query(object.as_raw(), &IUnknown::IID, null_mut()) };

        assert_eq!(result, E_POINTER);
    }
}
