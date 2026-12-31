use std::time::Duration;

use crate::DeviceError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    /// What every app gets, after the system's effects.
    WithEffects,
    /// Before the effects a stream can skip, an error when the device doesn't offer it.
    Raw,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamState {
    Starting,
    Running,
    Stopped,
    Failed(DeviceError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecorderState {
    Starting,
    Recording { recorded: Duration },
    Playing { played: Duration },
    Finished,
    Stopped,
    Failed(DeviceError),
}
