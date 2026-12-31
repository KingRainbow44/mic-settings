use std::io::{self, PipeReader, PipeWriter, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};

use pipewire::loop_::{IoSource, Loop};
use pipewire::spa::support::system::IoFlags;

use crate::DeviceError;

/// Tells the thread of a stream to end, and wakes its loop for it.
#[derive(Debug)]
pub(crate) struct StopSignal {
    is_set: AtomicBool,
    reader: PipeReader,
    writer: PipeWriter,
}

impl StopSignal {
    pub(crate) fn new() -> Result<Self, DeviceError> {
        let (reader, writer) = io::pipe().map_err(|error| DeviceError::System {
            action: "creating a pipe",
            code: error.raw_os_error().unwrap_or_default(),
        })?;

        Ok(Self { is_set: AtomicBool::new(false), reader, writer })
    }

    pub(crate) fn signal(&self) {
        // One byte always fits, so this never waits.
        if !self.is_set.swap(true, Ordering::AcqRel) {
            let written = (&self.writer).write(&[1]);
            debug_assert!(written.is_ok(), "we hold the other end of the pipe");
        }
    }

    pub(super) fn is_set(&self) -> bool {
        self.is_set.load(Ordering::Acquire)
    }

    /// Ends every wait of the loop once the signal is set, for as long as the source lives.
    pub(super) fn wake<'l>(&self, on_loop: &'l Loop) -> IoSource<'l, RawFd> {
        on_loop.add_io(self.reader.as_raw_fd(), IoFlags::IN, |_| {})
    }
}

#[cfg(test)]
pub(super) mod tests {
    use pipewire::loop_::Timeout;
    use pipewire::main_loop::MainLoopRc;

    use super::*;

    pub(crate) fn wait_for(stop: &StopSignal) -> Result<(), DeviceError> {
        pipewire::init();
        let main_loop = MainLoopRc::new(None).unwrap();
        let _wake = stop.wake(main_loop.loop_());
        while !stop.is_set() {
            main_loop.loop_().iterate(Timeout::Infinite);
        }

        Ok(())
    }

    #[test]
    fn a_signal_that_came_before_the_wait_ends_it_and_a_second_one_is_harmless() {
        let stop = StopSignal::new().unwrap();
        assert!(!stop.is_set());
        stop.signal();
        stop.signal();

        assert_eq!(wait_for(&stop), Ok(()));
    }
}
