use std::time::Duration;

use mic_settings_devices::{
    CaptureMode, DeviceError, DeviceId, Monitor, RecorderState, StreamState, TestRecorder,
};

/// Tells the state of a running stream. Dropping it ends the stream.
pub type Running<State> = Box<dyn Fn() -> State>;

/// Opens the microphone for the test section. Neither call waits for a device.
pub trait Listener {
    /// Records `length` of sound and then plays it once.
    fn record(
        &self,
        microphone: &DeviceId,
        length: Duration,
    ) -> Result<Running<RecorderState>, DeviceError>;

    fn monitor(&self, microphone: &DeviceId) -> Result<Running<StreamState>, DeviceError>;
}

/// Hears what every app hears.
pub struct SystemListener;

impl Listener for SystemListener {
    fn record(
        &self,
        microphone: &DeviceId,
        length: Duration,
    ) -> Result<Running<RecorderState>, DeviceError> {
        let recorder = TestRecorder::start(microphone, CaptureMode::WithEffects, length)?;
        Ok(Box::new(move || recorder.state()))
    }

    fn monitor(&self, microphone: &DeviceId) -> Result<Running<StreamState>, DeviceError> {
        let monitor = Monitor::start(microphone, CaptureMode::WithEffects)?;
        Ok(Box::new(move || monitor.state()))
    }
}
