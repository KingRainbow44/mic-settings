use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};
use windows::core::w;

use crate::DeviceError;
use crate::wasapi::com::Com;

/// Runs the loop of a stream with COM and with the priority that sound needs.
pub(super) fn run_with_priority(
    body: impl FnOnce() -> Result<(), DeviceError>,
) -> Result<(), DeviceError> {
    let _com = Com::enter()?;
    // Without the priority a stream still runs, it just crackles sooner on a busy PC.
    let _priority = AudioPriority::take();

    body()
}

struct AudioPriority(HANDLE);

impl AudioPriority {
    fn take() -> Option<Self> {
        let mut task_index = 0;
        // SAFETY: the name is a constant and the index outlives the call.
        unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) }
            .ok()
            .map(Self)
    }
}

impl Drop for AudioPriority {
    fn drop(&mut self) {
        // SAFETY: 'take' got this handle on this same thread.
        let reverted = unsafe { AvRevertMmThreadCharacteristics(self.0) };
        debug_assert!(reverted.is_ok(), "a priority we took can be given back");
    }
}
