use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::sample_queue::SampleQueue;
use crate::stream_thread::StreamThread;
use crate::{CaptureMode, DeviceError, DeviceId, STREAM_RATE_HZ, StreamState, backend};

const QUEUE_SECONDS: usize = 5;

/// Records one microphone as 48 kHz mono on a thread of its own, until it is dropped.
pub struct CaptureStream {
    thread: StreamThread,
    queue: Arc<SampleQueue>,
    gaps: Arc<AtomicU32>,
}

impl CaptureStream {
    /// Returns at once. A device that can't be opened shows up in `state`.
    pub fn start(device: &DeviceId, mode: CaptureMode) -> Result<Self, DeviceError> {
        let queue = Arc::new(SampleQueue::new(QUEUE_SECONDS * STREAM_RATE_HZ as usize));
        let gaps = Arc::new(AtomicU32::new(0));
        let (device, to_reader, gap_count) =
            (device.clone(), Arc::clone(&queue), Arc::clone(&gaps));
        let thread = StreamThread::spawn("capture", move |control| {
            backend::run_capture(&device, mode, control, &to_reader, &gap_count)
        })?;

        Ok(Self { thread, queue, gaps })
    }

    /// Takes what has arrived, without waiting. Call it at least every few seconds.
    pub fn read(&mut self, samples: &mut [f32]) -> usize {
        self.queue.pop(samples)
    }

    /// Samples that arrived before the end can still be read after it.
    pub fn state(&self) -> StreamState {
        self.thread.state()
    }

    /// How often sound was lost so far.
    pub fn gaps(&self) -> u32 {
        self.gaps.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.thread.stop();
    }
}

impl fmt::Debug for CaptureStream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CaptureStream")
            .field("state", &self.state())
            .field("gaps", &self.gaps())
            .finish_non_exhaustive()
    }
}
