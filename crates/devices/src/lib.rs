//! Device list, hotplug, format check, live monitor and test recorder.

#[cfg(test)]
mod allocations;
mod capture;
mod device;
mod error;
mod monitor;
mod progress;
#[cfg(target_os = "linux")]
mod pw;
mod recorder;
mod sample_queue;
mod stream;
mod stream_thread;
#[cfg(windows)]
mod wasapi;

#[cfg(target_os = "linux")]
use pw as backend;
#[cfg(windows)]
use wasapi as backend;

pub use backend::{DeviceWatcher, list_capture_devices};
pub use capture::CaptureStream;
pub use device::{
    CaptureDevice, DeviceEvent, DeviceFormat, DeviceId, DeviceState, STREAM_RATE_HZ,
    find_remembered,
};
pub use error::DeviceError;
pub use monitor::Monitor;
pub use recorder::TestRecorder;
pub use stream::{CaptureMode, RecorderState, StreamState};
