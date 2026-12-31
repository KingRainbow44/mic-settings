use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use crate::stream_thread::StreamThread;
use crate::{
    CaptureMode, DeviceError, DeviceId, RecorderState, STREAM_RATE_HZ, StreamState, backend,
};

#[derive(Default)]
pub(crate) struct Position {
    pub(crate) recorded_samples: AtomicUsize,
    pub(crate) played_samples: AtomicUsize,
    pub(crate) is_playing: AtomicBool,
    pub(crate) is_finished: AtomicBool,
}

/// Records a moment into memory and then plays it on the default output.
pub struct TestRecorder {
    thread: StreamThread,
    position: Arc<Position>,
}

impl TestRecorder {
    /// Returns at once. A device that can't be opened shows up in `state`.
    pub fn start(
        device: &DeviceId,
        mode: CaptureMode,
        length: Duration,
    ) -> Result<Self, DeviceError> {
        Self::start_with_gain(device, mode, length, 1.0)
    }

    pub(crate) fn start_with_gain(
        device: &DeviceId,
        mode: CaptureMode,
        length: Duration,
        gain_linear: f32,
    ) -> Result<Self, DeviceError> {
        let position = Arc::new(Position::default());
        let (device, on_thread) = (device.clone(), Arc::clone(&position));
        let thread = StreamThread::spawn("test recorder", move |control| {
            let length_samples = (length.as_secs_f64() * f64::from(STREAM_RATE_HZ)) as usize;
            backend::run_recorder(
                &device,
                mode,
                length_samples,
                gain_linear,
                control,
                &on_thread,
            )
        })?;

        Ok(Self { thread, position })
    }

    pub fn state(&self) -> RecorderState {
        let position = &*self.position;
        match self.thread.state() {
            StreamState::Starting => RecorderState::Starting,
            StreamState::Running if position.is_playing.load(Ordering::Acquire) => {
                RecorderState::Playing { played: duration_of(&position.played_samples) }
            }
            StreamState::Running => {
                RecorderState::Recording { recorded: duration_of(&position.recorded_samples) }
            }
            StreamState::Stopped if position.is_finished.load(Ordering::Acquire) => {
                RecorderState::Finished
            }
            StreamState::Stopped => RecorderState::Stopped,
            StreamState::Failed(error) => RecorderState::Failed(error),
        }
    }

    /// Ends the recording or the playback, whichever runs.
    pub fn stop(&self) {
        self.thread.stop();
    }
}

impl fmt::Debug for TestRecorder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TestRecorder")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

fn duration_of(samples: &AtomicUsize) -> Duration {
    let samples = samples.load(Ordering::Relaxed);
    Duration::from_secs_f64(samples as f64 / f64::from(STREAM_RATE_HZ))
}
