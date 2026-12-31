use std::cell::Cell;
use std::ffi::c_void;
use std::mem;
use std::rc::Rc;

use pipewire::core::{Core, PW_ID_CORE};
use pipewire::spa::spa_interface_call_method;
use pipewire::spa::sys as spa_sys;
use pipewire::spa::utils::hook;
use pipewire::sys as pw_sys;

use crate::DeviceError;

/// Waits for the server to have answered everything we asked so far.
///
/// The listener of the crate asserts on the answers that PipeWire sends for its own sake.
pub(super) struct Answer {
    expected: i32,
    last: Rc<Cell<Option<i32>>>,
    hook: Box<spa_sys::spa_hook>,
    // PipeWire keeps a pointer to it for as long as the hook is in its list.
    _events: Box<pw_sys::pw_core_events>,
}

impl Answer {
    pub(super) fn ask(core: &Core) -> Result<Self, DeviceError> {
        let last = Rc::new(Cell::new(None));
        // SAFETY: zero is a valid value for a table of optional callbacks.
        let mut events = Box::new(unsafe { mem::zeroed::<pw_sys::pw_core_events>() });
        events.version = pw_sys::PW_VERSION_CORE_EVENTS;
        events.done = Some(on_done);
        // SAFETY: zero is a hook that isn't in any list.
        let mut hook = Box::new(unsafe { mem::zeroed::<spa_sys::spa_hook>() });
        // SAFETY: the core is alive, and `drop` takes the hook out before anything here is freed.
        unsafe {
            spa_interface_call_method!(
                core.as_raw_ptr(),
                pw_sys::pw_core_methods,
                add_listener,
                &mut *hook,
                &*events,
                Rc::as_ptr(&last).cast_mut().cast()
            );
        }

        let mut answer = Self { expected: 0, last, hook, _events: events };

        let asked = core.sync(0).map_err(|_| DeviceError::ServiceStopped)?;
        answer.expected = asked.raw();
        Ok(answer)
    }

    pub(super) fn is_here(&self) -> bool {
        self.last.get() == Some(self.expected)
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        hook::remove(*self.hook);
    }
}

unsafe extern "C" fn on_done(data: *mut c_void, id: u32, sequence: i32) {
    // SAFETY: it's the cell of a live `Answer`, and the loop runs on the thread that has it.
    let last = unsafe { &*data.cast::<Cell<Option<i32>>>() };
    if id == PW_ID_CORE {
        last.set(Some(sequence));
    }
}
