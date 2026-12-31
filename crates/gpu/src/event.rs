/// Wakes the helper when a frame is there for it.
pub const FRAME_EVENT: &str = r"Global\mic-settings-gpu-frame";

#[cfg(not(windows))]
pub(crate) use elsewhere::FrameEvent;
#[cfg(windows)]
pub(crate) use on_windows::FrameEvent;

#[cfg(windows)]
mod on_windows {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::time::Duration;

    use windows::Win32::Foundation::{HANDLE, HLOCAL, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::System::Threading::{
        CREATE_EVENT, CreateEventExW, EVENT_MODIFY_STATE, SYNCHRONIZATION_ACCESS_RIGHTS,
        SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
    };
    use windows::core::{Error, HSTRING, Owned, w};

    use crate::error::{GpuError, failed};

    const AUTO_RESET: CREATE_EVENT = CREATE_EVENT(0);

    /// Each side holds only the right it needs.
    pub(crate) struct FrameEvent(OwnedHandle);

    impl FrameEvent {
        pub(crate) fn for_audio(name: &str) -> Result<Self, GpuError> {
            Self::create_or_open(name, EVENT_MODIFY_STATE)
        }

        pub(crate) fn for_helper(name: &str) -> Result<Self, GpuError> {
            Self::create_or_open(name, SYNCHRONIZATION_SYNCHRONIZE)
        }

        fn create_or_open(
            name: &str,
            rights: SYNCHRONIZATION_ACCESS_RIGHTS,
        ) -> Result<Self, GpuError> {
            let descriptor =
                rights_of_the_event().map_err(failed("reading the rights of the GPU event"))?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: false.into(),
            };
            // SAFETY: the name, the attributes and the descriptor in them outlive the call.
            let event = unsafe {
                CreateEventExW(
                    Some(&raw const attributes),
                    &HSTRING::from(name),
                    AUTO_RESET,
                    rights.0,
                )
            }
            .map_err(failed("opening the GPU event"))?;

            // SAFETY: the call succeeded, so the handle is ours to close.
            Ok(Self(unsafe { OwnedHandle::from_raw_handle(event.0) }))
        }

        fn handle(&self) -> HANDLE {
            HANDLE(self.0.as_raw_handle())
        }

        /// Fine in an audio callback, it waits for nobody.
        pub(crate) fn set(&self) {
            // Nobody can hear of an error here, and it shows as answers that don't come.
            // SAFETY: the handle is open as long as `self`.
            let _ = unsafe { SetEvent(self.handle()) };
        }

        /// Was the event set before the time was over?
        pub(crate) fn wait(&self, timeout: Duration) -> Result<bool, GpuError> {
            let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
            // SAFETY: the handle is open as long as `self`.
            match unsafe { WaitForSingleObject(self.handle(), timeout_ms) } {
                WAIT_OBJECT_0 => Ok(true),
                WAIT_TIMEOUT => Ok(false),
                _ => Err(failed("waiting for a frame")(Error::from_thread())),
            }
        }
    }

    /// The audio engine runs as LS, and IU is whoever is signed in. Both may set and wait.
    fn rights_of_the_event() -> Result<Owned<HLOCAL>, Error> {
        let text = w!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x100002;;;LS)(A;;0x100002;;;IU)");
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the text and the result outlive the call.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text,
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }?;

        // SAFETY: the call made the descriptor for us to free, once.
        Ok(unsafe { Owned::new(HLOCAL(descriptor.0)) })
    }

    #[cfg(test)]
    mod tests {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::thread;
        use std::time::Instant;

        use windows::Win32::Foundation::ERROR_ACCESS_DENIED;

        use super::*;
        use crate::test_folder::TestFolder;

        #[test]
        fn each_side_can_only_do_its_own_part() {
            let folder = TestFolder::new();
            for audio_is_first in [true, false] {
                let open_audio = || FrameEvent::for_audio(&folder.event_name).unwrap();
                let open_helper = || FrameEvent::for_helper(&folder.event_name).unwrap();
                let (audio, helper) = if audio_is_first {
                    let audio = open_audio();
                    (audio, open_helper())
                } else {
                    let helper = open_helper();
                    (open_audio(), helper)
                };

                assert!(!helper.wait(Duration::ZERO).unwrap());
                // SAFETY: the handle is open.
                let refused = unsafe { SetEvent(helper.handle()) }.unwrap_err();
                assert_eq!(refused.code(), ERROR_ACCESS_DENIED.to_hresult());
                assert!(!helper.wait(Duration::ZERO).unwrap());

                audio.set();
                audio.wait(Duration::ZERO).unwrap_err();
                assert!(helper.wait(Duration::ZERO).unwrap());
                assert!(!helper.wait(Duration::ZERO).unwrap(), "it resets itself");
            }
        }

        #[test]
        #[ignore = "measures the speed of a release build"]
        fn what_setting_the_event_costs() {
            const CALLS: usize = 1_000;
            let folder = TestFolder::new();
            let audio = FrameEvent::for_audio(&folder.event_name).unwrap();
            let helper = FrameEvent::for_helper(&folder.event_name).unwrap();
            let print = |what: &str, mut costs: Vec<Duration>| {
                costs.sort_unstable();
                let (median, high) = (costs[CALLS / 2], costs[CALLS * 99 / 100]);
                println!("{what}: median {median:?}, 99 % {high:?}, {CALLS} calls");
            };
            let time_calls = || {
                let frames = (0..CALLS).map(|_| {
                    // One call every 10 ms, like the sound.
                    thread::sleep(Duration::from_millis(10));
                    let start = Instant::now();
                    audio.set();
                    start.elapsed()
                });
                frames.collect()
            };

            print("nobody waits", time_calls());
            let is_done = AtomicBool::new(false);
            thread::scope(|scope| {
                scope.spawn(|| {
                    while !is_done.load(Ordering::Relaxed) {
                        helper.wait(Duration::from_secs(1)).unwrap();
                    }
                });
                print("a helper waits", time_calls());
                is_done.store(true, Ordering::Relaxed);
            });
        }
    }
}

/// Linux has no GPU tier. This only lets the rest be tested there.
#[cfg(not(windows))]
mod elsewhere {
    use std::time::Duration;

    use crate::error::GpuError;

    pub(crate) struct FrameEvent;

    impl FrameEvent {
        pub(crate) fn for_audio(_name: &str) -> Result<Self, GpuError> {
            Ok(Self)
        }

        pub(crate) fn for_helper(_name: &str) -> Result<Self, GpuError> {
            Ok(Self)
        }

        pub(crate) fn set(&self) {}

        pub(crate) fn wait(&self, _timeout: Duration) -> Result<bool, GpuError> {
            Ok(false)
        }
    }
}
