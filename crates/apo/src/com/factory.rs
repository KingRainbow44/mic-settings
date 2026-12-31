use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, E_FAIL, E_NOINTERFACE, E_POINTER, S_FALSE,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::core::{BOOL, GUID, HRESULT, IUnknown, Interface, Ref, Result, implement};

use crate::class::CLASS_ID;
use crate::com::object::ApoObject;

fn guarded(call: impl FnOnce() -> Result<()>) -> Result<()> {
    let guarded = || {
        #[cfg(test)]
        crate::com::panic_point::pass();
        call()
    };

    catch_unwind(AssertUnwindSafe(guarded)).unwrap_or(Err(E_FAIL.into()))
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        interface_id: *const GUID,
        interface: *mut *mut c_void,
    ) -> Result<()> {
        guarded(|| {
            let interface_id = checked_request(interface_id, interface)?;
            // An outer object has to start with our 'IUnknown', the only one we count ourselves.
            if !outer.is_null() && interface_id != IUnknown::IID {
                return Err(E_NOINTERFACE.into());
            }

            // Without a path there is no file, and that is passthrough.
            let state_file = mic_settings_state::state_file().unwrap_or_default();
            let outer = outer.as_ref().map_or(null_mut(), Interface::as_raw);
            // SAFETY: `create` returns one reference, and we take it over.
            let object = unsafe { IUnknown::from_raw(ApoObject::create(outer, state_file)) };
            // SAFETY: `checked_request` looked at both pointers.
            unsafe { object.query(&interface_id, interface) }.ok()
        })
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

fn checked_request(interface_id: *const GUID, interface: *mut *mut c_void) -> Result<GUID> {
    if interface_id.is_null() || interface.is_null() {
        return Err(E_POINTER.into());
    }
    // SAFETY: checked for null, and COM gives us a writable place.
    unsafe { interface.write(null_mut()) };
    // SAFETY: checked for null above.
    Ok(unsafe { *interface_id })
}

/// # Safety
/// COM calls this with two readable IDs and a writable place for the interface.
#[unsafe(no_mangle)]
unsafe extern "system" fn DllGetClassObject(
    class_id: *const GUID,
    interface_id: *const GUID,
    interface: *mut *mut c_void,
) -> HRESULT {
    guarded(|| {
        let interface_id = checked_request(interface_id, interface)?;
        // SAFETY: the caller passes a readable ID, or null.
        if unsafe { class_id.as_ref() } != Some(&CLASS_ID) {
            return Err(CLASS_E_CLASSNOTAVAILABLE.into());
        }

        let factory: IClassFactory = Factory.into();
        // SAFETY: `checked_request` looked at both pointers.
        unsafe { factory.query(&interface_id, interface) }.ok()
    })
    .into()
}

/// Always no. The DLL goes away with the audio engine's process.
#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use windows::Win32::Media::Audio::Apo::IAudioProcessingObject;

    use super::*;
    use crate::com::panic_point;

    #[implement]
    struct Outer;

    fn class_object(class_id: &GUID) -> Result<IClassFactory> {
        let mut factory = null_mut();
        // SAFETY: every pointer leads to a live local.
        unsafe { DllGetClassObject(class_id, &IClassFactory::IID, &mut factory) }.ok()?;

        // SAFETY: the call succeeded, so this is a factory with one reference for us.
        Ok(unsafe { IClassFactory::from_raw(factory) })
    }

    fn create<T: Interface>(outer: Option<&IUnknown>) -> Result<T> {
        // SAFETY: the factory is a live COM object, and `outer` outlives the call.
        unsafe { class_object(&CLASS_ID)?.CreateInstance(outer) }
    }

    #[test]
    fn the_dll_makes_only_our_class() {
        let error = class_object(&IUnknown::IID).unwrap_err();
        assert_eq!(error.code(), CLASS_E_CLASSNOTAVAILABLE);
        create::<IAudioProcessingObject>(None).unwrap();
    }

    #[test]
    fn an_outer_object_has_to_ask_for_iunknown() {
        let outer: IUnknown = Outer.into();
        create::<IUnknown>(Some(&outer)).unwrap();

        let error = create::<IAudioProcessingObject>(Some(&outer)).unwrap_err();
        assert_eq!(error.code(), E_NOINTERFACE);
    }

    #[test]
    fn a_panic_never_leaves_the_dll() {
        panic_point::arm(0);
        assert_eq!(class_object(&CLASS_ID).unwrap_err().code(), E_FAIL);

        panic_point::arm(1);
        assert_eq!(create::<IUnknown>(None).unwrap_err().code(), E_FAIL);
        create::<IUnknown>(None).unwrap();
    }
}
