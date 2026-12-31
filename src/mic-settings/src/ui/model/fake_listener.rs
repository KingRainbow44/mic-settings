use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use mic_settings_devices::{DeviceError, DeviceId, RecorderState, StreamState};

use super::listener::{Listener, Running};

/// Streams that do what a test says and make no sound.
#[derive(Clone, Default)]
pub struct FakeListener(Rc<FakeStreams>);

struct FakeStreams {
    recorder: Rc<RefCell<RecorderState>>,
    monitor: Rc<RefCell<StreamState>>,
    /// Every start, as "record a" or "monitor a".
    starts: RefCell<Vec<String>>,
    refusal: RefCell<Option<DeviceError>>,
}

impl Default for FakeStreams {
    fn default() -> Self {
        Self {
            recorder: Rc::new(RefCell::new(RecorderState::Starting)),
            monitor: Rc::new(RefCell::new(StreamState::Starting)),
            starts: RefCell::default(),
            refusal: RefCell::default(),
        }
    }
}

impl FakeListener {
    pub fn set_recorder(&self, state: RecorderState) {
        *self.0.recorder.borrow_mut() = state;
    }

    pub fn set_monitor(&self, state: StreamState) {
        *self.0.monitor.borrow_mut() = state;
    }

    /// Lets every start fail from now on.
    pub fn refuse(&self, error: DeviceError) {
        *self.0.refusal.borrow_mut() = Some(error);
    }

    pub fn records(&self) -> bool {
        Rc::strong_count(&self.0.recorder) > 1
    }

    pub fn monitors(&self) -> bool {
        Rc::strong_count(&self.0.monitor) > 1
    }

    pub fn starts(&self) -> Vec<String> {
        self.0.starts.borrow().clone()
    }

    fn start(&self, what: &str, microphone: &DeviceId) -> Result<(), DeviceError> {
        let start = format!("{what} {}", microphone.as_str());
        self.0.starts.borrow_mut().push(start);

        match &*self.0.refusal.borrow() {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

impl Listener for FakeListener {
    fn record(
        &self,
        microphone: &DeviceId,
        _length: Duration,
    ) -> Result<Running<RecorderState>, DeviceError> {
        self.start("record", microphone)?;
        self.set_recorder(RecorderState::Starting);
        let state = self.0.recorder.clone();
        Ok(Box::new(move || state.borrow().clone()))
    }

    fn monitor(&self, microphone: &DeviceId) -> Result<Running<StreamState>, DeviceError> {
        self.start("monitor", microphone)?;
        self.set_monitor(StreamState::Starting);
        let state = self.0.monitor.clone();
        Ok(Box::new(move || state.borrow().clone()))
    }
}
