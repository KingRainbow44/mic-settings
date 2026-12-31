use std::marker::PhantomData;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::{
    E_ACCESSDENIED, ERROR_NOT_FOUND, HANDLE, RPC_E_CHANGED_MODE, WAIT_FAILED, WAIT_OBJECT_0,
    WAIT_TIMEOUT, WIN32_ERROR,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_RAW_MODE_UNSUPPORTED,
    AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects};
use windows::core::{Error, HRESULT, PCWSTR, PWSTR};

use crate::DeviceError;

/// Wakes a loop now and then, as a device that is gone may never signal again.
const WAIT_MS: u32 = 200;
const NOT_FOUND: HRESULT = ERROR_NOT_FOUND.to_hresult();
const RPC_SERVER_UNAVAILABLE: HRESULT = WIN32_ERROR(1722).to_hresult();
const RPC_CALL_FAILED: HRESULT = WIN32_ERROR(1726).to_hresult();

/// Names the failed step, and turns the codes a caller can act on into their own errors.
pub(super) fn failed(action: &'static str) -> impl Fn(Error) -> DeviceError {
    move |error| match error.code() {
        AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_RESOURCES_INVALIDATED | NOT_FOUND => {
            DeviceError::DeviceGone
        }
        AUDCLNT_E_SERVICE_NOT_RUNNING | RPC_SERVER_UNAVAILABLE | RPC_CALL_FAILED => {
            DeviceError::ServiceStopped
        }
        AUDCLNT_E_RAW_MODE_UNSUPPORTED => DeviceError::RawUnavailable,
        AUDCLNT_E_DEVICE_IN_USE => DeviceError::InUse,
        E_ACCESSDENIED => DeviceError::AccessDenied,
        HRESULT(code) => DeviceError::System { action, code },
    }
}

/// Keeps COM alive on this thread. The raw pointer pins the guard to it.
pub(super) struct Com {
    has_entered: bool,
    _this_thread: PhantomData<*const ()>,
}

impl Com {
    pub(super) fn enter() -> Result<Self, DeviceError> {
        // SAFETY: the guard isn't 'Send', so the matching call happens on this thread.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // A UI thread is already in an apartment of its own kind, and that one works too.
        let has_entered = result != RPC_E_CHANGED_MODE;
        if has_entered {
            result.ok().map_err(failed("starting COM"))?;
        }

        Ok(Self { has_entered, _this_thread: PhantomData })
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.has_entered {
            // SAFETY: 'enter' succeeded on this same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Copies a string that COM handed to us and frees the original.
pub(super) fn take_string(text: PWSTR) -> String {
    // SAFETY: COM returned a string that ends in a null, and we haven't freed it yet.
    let copy = String::from_utf16_lossy(unsafe { text.as_wide() });
    // SAFETY: the string is ours to free, and nothing points to it any more.
    unsafe { CoTaskMemFree(Some(text.as_ptr().cast())) };

    copy
}

pub(crate) struct Event(OwnedHandle);

impl Event {
    pub(crate) fn new() -> Result<Self, DeviceError> {
        // SAFETY: there are no attributes and no name that have to stay alive.
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map_err(failed("creating an event"))?;

        // SAFETY: the handle is new and nobody else closes it.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle.0) }))
    }

    pub(super) fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub(crate) fn signal(&self) {
        // SAFETY: the handle is open for as long as 'self' lives.
        let signalled = unsafe { SetEvent(self.handle()) };
        debug_assert!(signalled.is_ok(), "an open event can always be signalled");
    }
}

/// Returns which event woke us, the first one if several did, or `None` after a while.
pub(super) fn wait_any<const COUNT: usize>(
    events: [&Event; COUNT],
) -> Result<Option<usize>, DeviceError> {
    let handles = events.map(Event::handle);
    // SAFETY: the borrowed events keep every handle open until the call returns.
    let woken = unsafe { WaitForMultipleObjects(&handles, false, WAIT_MS) };
    match woken {
        WAIT_TIMEOUT => Ok(None),
        WAIT_FAILED => Err(failed("waiting for the device")(Error::from_thread())),
        _ => Ok(Some((woken.0 - WAIT_OBJECT_0.0) as usize)),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn wait_for(event: &Event) -> Result<(), DeviceError> {
        while wait_any([event])?.is_none() {}
        Ok(())
    }

    #[test]
    fn codes_a_caller_can_act_on_get_their_own_error() {
        let cases = [
            (AUDCLNT_E_DEVICE_INVALIDATED, DeviceError::DeviceGone),
            (NOT_FOUND, DeviceError::DeviceGone),
            (AUDCLNT_E_SERVICE_NOT_RUNNING, DeviceError::ServiceStopped),
            (RPC_SERVER_UNAVAILABLE, DeviceError::ServiceStopped),
            (AUDCLNT_E_RAW_MODE_UNSUPPORTED, DeviceError::RawUnavailable),
            (E_ACCESSDENIED, DeviceError::AccessDenied),
        ];
        for (code, expected) in cases {
            assert_eq!(failed("a step")(Error::from_hresult(code)), expected);
        }
    }

    #[test]
    fn an_unknown_code_names_the_step_that_failed() {
        let error = failed("opening a stream")(Error::from_hresult(HRESULT(0x8889_0008_u32 as _)));

        assert_eq!(
            error.to_string(),
            "opening a stream failed with code 0x88890008"
        );
    }

    #[test]
    fn a_wait_names_the_event_and_the_first_one_wins() {
        let events = [Event::new().unwrap(), Event::new().unwrap()];
        events[1].signal();
        assert_eq!(wait_any([&events[0], &events[1]]), Ok(Some(1)));

        events[0].signal();
        events[1].signal();
        assert_eq!(wait_any([&events[0], &events[1]]), Ok(Some(0)));
    }
}
