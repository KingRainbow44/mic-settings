use std::sync::{Arc, Mutex, MutexGuard};

use mic_settings_devices::{
    CaptureDevice, DeviceError, DeviceFormat, DeviceId, DeviceState, STREAM_RATE_HZ, StreamState,
};

use crate::record::microphone::{Effects, Microphones, Opened, Refusal, Sound};

pub const MICROPHONE: &str = "Microphone (Demo K669)";

/// A microphone that hears what a test plays to it.
#[derive(Clone)]
pub struct FakeMicrophones(Arc<Mutex<Fake>>);

struct Fake {
    devices: Vec<CaptureDevice>,
    refusal: Option<Refusal>,
    effects: Effects,
    state: StreamState,
    /// Sound that has arrived and was not read yet.
    queue: Vec<f32>,
    gaps: u32,
    opens: usize,
}

pub fn microphone(name: &str, is_default: bool) -> CaptureDevice {
    CaptureDevice {
        id: DeviceId::new(name),
        name: name.to_owned(),
        is_default,
        state: DeviceState::Active,
        format: Some(DeviceFormat { rate_hz: STREAM_RATE_HZ, channels: 1, bits: 16 }),
    }
}

impl Default for FakeMicrophones {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Fake {
            devices: vec![microphone(MICROPHONE, true)],
            refusal: None,
            effects: Effects::None,
            state: StreamState::Running,
            queue: Vec::new(),
            gaps: 0,
            opens: 0,
        })))
    }
}

impl FakeMicrophones {
    fn lock(&self) -> MutexGuard<'_, Fake> {
        self.0.lock().unwrap()
    }

    pub fn play(&self, samples: &[f32]) {
        self.lock().queue.extend(samples);
    }

    pub fn lose_sound(&self) {
        self.lock().gaps += 1;
    }

    pub fn connect(&self, devices: Vec<CaptureDevice>) {
        self.lock().devices = devices;
    }

    pub fn unplug(&self) {
        let mut fake = self.lock();
        fake.devices.clear();
        fake.state = StreamState::Failed(DeviceError::DeviceGone);
    }

    /// Lets every opening fail from now on, or work again.
    pub fn refuse(&self, refusal: Option<Refusal>) {
        self.lock().refusal = refusal;
    }

    pub fn have_effects(&self, effects: Effects) {
        self.lock().effects = effects;
    }

    pub fn opens(&self) -> usize {
        self.lock().opens
    }
}

impl Microphones for FakeMicrophones {
    fn list(&self) -> Result<Vec<CaptureDevice>, DeviceError> {
        Ok(self.lock().devices.clone())
    }

    fn open(&self, _device: &CaptureDevice, _allow_effects: bool) -> Result<Opened, Refusal> {
        let mut fake = self.lock();
        fake.opens += 1;
        if let Some(refusal) = &fake.refusal {
            return Err(refusal.clone());
        }

        fake.state = StreamState::Running;
        fake.queue.clear();
        let sound = Box::new(self.clone());
        Ok(Opened { sound, effects: fake.effects })
    }
}

impl Sound for FakeMicrophones {
    fn state(&self) -> StreamState {
        self.lock().state.clone()
    }

    fn read(&mut self, block: &mut [f32]) -> usize {
        let mut fake = self.lock();
        let count = fake.queue.len().min(block.len());
        block[..count].copy_from_slice(&fake.queue[..count]);
        fake.queue.drain(..count);

        count
    }

    fn gaps(&self) -> u32 {
        self.lock().gaps
    }
}
