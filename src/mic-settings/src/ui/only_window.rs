//! Only one window may write the state file, so a second start wakes the first one and ends.

#[cfg(target_os = "linux")]
pub use self::linux::OnlyWindow;
#[cfg(windows)]
pub use self::windows::OnlyWindow;

#[cfg(windows)]
mod windows {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};

    use anyhow::Context as _;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, INFINITE, SetEvent, WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::HSTRING;

    struct NamedEvent(HANDLE);

    // SAFETY: an event handle belongs to the process, and the system lets any thread use it.
    unsafe impl Send for NamedEvent {}
    // SAFETY: as above, and the two calls we share it for are safe at the same time.
    unsafe impl Sync for NamedEvent {}

    impl NamedEvent {
        fn set(&self) -> windows::core::Result<()> {
            // SAFETY: the handle stays open as long as `self`.
            unsafe { SetEvent(self.0) }
        }

        fn wait(&self) -> bool {
            // SAFETY: as in `set`.
            unsafe { WaitForSingleObject(self.0, INFINITE) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for NamedEvent {
        fn drop(&mut self) {
            // SAFETY: nobody else closes the handle, and a failure would only leak it.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// The right to be the only window of this name in this login session.
    pub struct OnlyWindow {
        event: Arc<NamedEvent>,
        closing: Arc<AtomicBool>,
        listener: Option<JoinHandle<()>>,
    }

    impl OnlyWindow {
        /// Gives nothing when there is a window already. That one hears of it in `on_second_start`.
        pub fn claim(
            name: &str,
            on_second_start: impl Fn() + Send + 'static,
        ) -> anyhow::Result<Option<Self>> {
            let event_name = HSTRING::from(format!(r"Local\{name}"));
            // SAFETY: the name lives through the call, and the result is checked before its use.
            let created = unsafe { CreateEventW(None, false, false, &event_name) };
            // SAFETY: reads a number of this thread, right after the call that set it.
            let is_second = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            let event = Arc::new(NamedEvent(
                created.context("could not ask whether a window is open already")?,
            ));

            if is_second {
                // SAFETY: takes a plain number. Without the right the taskbar button blinks instead.
                let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
                event.set().context("could not wake the open window")?;
                return Ok(None);
            }

            let closing = Arc::new(AtomicBool::new(false));
            let listener = thread::Builder::new()
                .name("second start".to_owned())
                .spawn({
                    let (event, closing) = (event.clone(), closing.clone());
                    move || {
                        while event.wait() && !closing.load(Ordering::Acquire) {
                            on_second_start();
                        }
                    }
                })
                .context("could not start the thread for a second start")?;

            Ok(Some(Self { event, closing, listener: Some(listener) }))
        }
    }

    impl Drop for OnlyWindow {
        fn drop(&mut self) {
            self.closing.store(true, Ordering::Release);
            if self.event.set().is_ok()
                && let Some(listener) = self.listener.take()
            {
                let _ = listener.join();
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::ErrorKind;
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};

    use anyhow::Context as _;

    /// The right to be the only window of this name for this user.
    pub struct OnlyWindow {
        address: SocketAddr,
        closing: Arc<AtomicBool>,
        listener: Option<JoinHandle<()>>,
    }

    impl OnlyWindow {
        /// Gives nothing when there is a window already. That one hears of it in `on_second_start`.
        pub fn claim(
            name: &str,
            on_second_start: impl Fn() + Send + 'static,
        ) -> anyhow::Result<Option<Self>> {
            // The runtime folder has the user's number in it. An abstract name dies with us.
            let folder = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
            let address = SocketAddr::from_abstract_name(format!("{folder}/{name}"))
                .context("the name of the window is too long")?;
            let socket = match UnixListener::bind_addr(&address) {
                Ok(socket) => socket,
                Err(error) if error.kind() == ErrorKind::AddrInUse => {
                    UnixStream::connect_addr(&address).context("could not wake the open window")?;
                    return Ok(None);
                }
                Err(error) => {
                    return Err(error).context("could not ask whether a window is open already");
                }
            };

            let closing = Arc::new(AtomicBool::new(false));
            let listener = thread::Builder::new()
                .name("second start".to_owned())
                .spawn({
                    let closing = closing.clone();
                    move || {
                        while socket.accept().is_ok() && !closing.load(Ordering::Acquire) {
                            on_second_start();
                        }
                    }
                })
                .context("could not start the thread for a second start")?;

            Ok(Some(Self { address, closing, listener: Some(listener) }))
        }
    }

    impl Drop for OnlyWindow {
        fn drop(&mut self) {
            self.closing.store(true, Ordering::Release);
            if UnixStream::connect_addr(&self.address).is_ok()
                && let Some(listener) = self.listener.take()
            {
                let _ = listener.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process;
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn a_second_window_is_refused_and_the_first_one_hears_of_it() {
        let name = format!("mic-settings-test-{}", process::id());
        let (sender, wakes) = mpsc::channel();
        let first = OnlyWindow::claim(&name, move || sender.send(()).unwrap()).unwrap();
        assert!(first.is_some());

        let second = OnlyWindow::claim(&name, || {}).unwrap();
        assert!(second.is_none());
        wakes.recv().unwrap();

        drop(first);
        let next = OnlyWindow::claim(&name, || {}).unwrap();
        assert!(next.is_some(), "the name was not given back");
    }
}
