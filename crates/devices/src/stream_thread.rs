use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};

use crate::backend::StopSignal;
use crate::{DeviceError, StreamState};

pub(crate) struct Control {
    pub(crate) stop: StopSignal,
    is_running: AtomicBool,
    end: OnceLock<Result<(), DeviceError>>,
}

impl Control {
    pub(crate) fn new() -> Result<Self, DeviceError> {
        Ok(Self {
            stop: StopSignal::new()?,
            is_running: AtomicBool::new(false),
            end: OnceLock::new(),
        })
    }

    pub(crate) fn mark_running(&self) {
        self.is_running.store(true, Ordering::Release);
    }
}

/// Owns the thread of one stream. A drop tells it to stop and doesn't wait for it.
pub(crate) struct StreamThread {
    control: Arc<Control>,
    thread: JoinHandle<()>,
}

impl StreamThread {
    pub(crate) fn spawn(
        name: &str,
        body: impl FnOnce(&Control) -> Result<(), DeviceError> + Send + 'static,
    ) -> Result<Self, DeviceError> {
        let control = Arc::new(Control::new()?);
        let on_thread = Arc::clone(&control);
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let result = body(&on_thread);
                on_thread.end.get_or_init(|| result);
            })
            .map_err(|error| DeviceError::System {
                action: "starting an audio thread",
                code: error.raw_os_error().unwrap_or_default(),
            })?;

        Ok(Self { control, thread })
    }

    pub(crate) fn state(&self) -> StreamState {
        // Order matters: a thread that ends after this line has already set its result.
        let has_ended = self.thread.is_finished();
        match self.control.end.get() {
            Some(Ok(())) => StreamState::Stopped,
            Some(Err(error)) => StreamState::Failed(error.clone()),
            None if has_ended => StreamState::Failed(DeviceError::Crashed),
            None if self.control.is_running.load(Ordering::Acquire) => StreamState::Running,
            None => StreamState::Starting,
        }
    }

    pub(crate) fn stop(&self) {
        self.control.stop.signal();
    }
}

impl Drop for StreamThread {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::wait_for;

    fn end_of(thread: StreamThread) -> StreamState {
        while !thread.thread.is_finished() {
            thread::yield_now();
        }

        thread.state()
    }

    #[test]
    fn a_stopped_thread_says_that_it_stopped() {
        let thread = StreamThread::spawn("test", |control| {
            control.mark_running();
            wait_for(&control.stop)
        })
        .unwrap();
        while thread.state() == StreamState::Starting {
            thread::yield_now();
        }
        assert_eq!(thread.state(), StreamState::Running);

        thread.stop();
        assert_eq!(end_of(thread), StreamState::Stopped);
    }

    #[test]
    fn an_error_on_the_thread_reaches_the_caller() {
        let thread = StreamThread::spawn("test", |_| Err(DeviceError::DeviceGone)).unwrap();

        assert_eq!(end_of(thread), StreamState::Failed(DeviceError::DeviceGone));
    }

    #[test]
    fn a_panic_on_the_thread_reaches_the_caller() {
        let thread = StreamThread::spawn("test", |_| panic!("on purpose")).unwrap();

        assert_eq!(end_of(thread), StreamState::Failed(DeviceError::Crashed));
    }
}
