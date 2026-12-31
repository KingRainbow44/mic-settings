use std::fmt;

use crate::stream_thread::StreamThread;
use crate::{CaptureMode, DeviceError, DeviceId, StreamState, backend};

/// Plays the microphone on the default output, until it is dropped.
pub struct Monitor {
    thread: StreamThread,
}

impl Monitor {
    /// Returns at once. A device that can't be opened shows up in `state`.
    pub fn start(device: &DeviceId, mode: CaptureMode) -> Result<Self, DeviceError> {
        Self::start_with_gain(device, mode, 1.0)
    }

    pub(crate) fn start_with_gain(
        device: &DeviceId,
        mode: CaptureMode,
        gain_linear: f32,
    ) -> Result<Self, DeviceError> {
        let device = device.clone();
        let thread = StreamThread::spawn("monitor", move |control| {
            backend::run_monitor(&device, mode, gain_linear, control)
        })?;

        Ok(Self { thread })
    }

    pub fn state(&self) -> StreamState {
        self.thread.state()
    }

    pub fn stop(&self) {
        self.thread.stop();
    }
}

impl fmt::Debug for Monitor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Monitor")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}
