use std::fs::TryLockError;
use std::path::Path;
use std::process;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mic_settings_dsp::{FRAME_SAMPLES, RemoverControls};

use crate::error::GpuError;
use crate::event::FrameEvent;
use crate::exchange::Exchange;

/// One frame that the audio side would like to have cleaned.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// Counts by one. After a jump the frames before it are missing, or the sound started over.
    pub number: u64,
    pub controls: RemoverControls,
    pub samples: [f32; FRAME_SAMPLES],
}

/// The helper's end of the trade. The file stays locked for as long as it lives.
pub struct Helper {
    exchange: Exchange,
    event: FrameEvent,
    last_taken: u64,
}

impl Helper {
    /// Refuses when another helper runs, whoever started it.
    pub fn open(gpu_file: &Path, event_name: &str) -> Result<Self, GpuError> {
        let exchange = Exchange::open(gpu_file)?;
        // The system drops the lock of a dead helper, however it ended.
        exchange.file().try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => GpuError::AlreadyRunning,
            TryLockError::Error(source) => GpuError::Open { path: gpu_file.to_owned(), source },
        })?;
        let event = FrameEvent::for_helper(event_name)?;
        let process_id = &exchange.layout().helper_process_id;
        process_id.store(process::id(), Ordering::Release);

        Ok(Self { exchange, event, last_taken: 0 })
    }

    /// Did a frame come before the time was over? One that nobody took yet counts too.
    pub fn wait(&self, timeout: Duration) -> Result<bool, GpuError> {
        self.event.wait(timeout)
    }

    /// The newest frame, once. Older ones are too late to be heard.
    pub fn take(&mut self) -> Option<Request> {
        let layout = self.exchange.layout();
        let number = layout.newest_request();
        if number == self.last_taken {
            return None;
        }
        let (samples, controls) = layout.read_request(number)?;
        self.last_taken = number;

        Some(Request { number, controls, samples })
    }

    /// `samples` is the cleaned sound, late by one frame like that of the CPU model.
    pub fn answer(&self, number: u64, samples: &[f32; FRAME_SAMPLES]) {
        self.exchange.layout().write_answer(number, samples);
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let process_id = &self.exchange.layout().helper_process_id;
        process_id.store(0, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_folder::TestFolder;

    const CONTROLS: RemoverControls = RemoverControls {
        remove_keyboard: false,
        remove_mouse: true,
        remove_hiss: false,
        use_gpu: true,
    };

    #[test]
    fn only_the_newest_frame_is_taken_and_only_once() {
        let folder = TestFolder::new();
        let mut helper = Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();
        assert_eq!(helper.take(), None);

        let audio = Exchange::open(&folder.gpu_file()).unwrap();
        for number in 1..=7 {
            let samples = [number as f32; FRAME_SAMPLES];
            audio.layout().write_request(number, &samples, &CONTROLS);
        }
        let newest = Request {
            number: 7,
            controls: CONTROLS,
            samples: [7.0; FRAME_SAMPLES],
        };
        assert_eq!(helper.take(), Some(newest));
        assert_eq!(helper.take(), None);
    }

    #[test]
    fn there_is_one_helper_at_a_time_and_its_id_is_in_the_file() {
        let folder = TestFolder::new();
        let audio = Exchange::open(&folder.gpu_file()).unwrap();
        let process_id = || audio.layout().helper_process_id.load(Ordering::Acquire);
        for _ in 0..2 {
            assert_eq!(process_id(), 0);
            let first = Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();
            assert_eq!(process_id(), process::id());

            let second = Helper::open(&folder.gpu_file(), &folder.event_name);
            assert!(matches!(second, Err(GpuError::AlreadyRunning)));
            assert_eq!(process_id(), process::id());
            Exchange::open(&folder.gpu_file()).unwrap();
            Exchange::create(&folder.gpu_file()).unwrap();
            drop(first);
        }
    }
}
