use std::io;
use std::ptr::null_mut;
use std::slice;
use std::thread;
use std::time::{Duration, Instant};

use mic_settings_state::MicrophoneId;
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_SHAREMODE_SHARED, IAudioCaptureClient, IAudioClient, WAVEFORMATEX,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoTaskMemFree};
use windows::core::{Error, HSTRING, Result as WindowsResult};

use crate::setup::error::{Reason, failed};
use crate::setup::microphones::{Com, enumerator};

/// After a restart Windows needs a moment before its microphones work again.
const OPEN_PATIENCE: Duration = Duration::from_secs(10);
const SOUND_PATIENCE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(10);
/// 200 ms in COM's steps of 100 ns.
const BUFFER_TICKS: i64 = 2_000_000;
/// Enough to know that sound keeps coming.
const WANTED_BLOCKS: u32 = 20;
/// A stream fades in, so a good microphone can begin with zeros too.
const FADE_IN: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sound {
    Heard,
    /// Blocks came, but every sample in them was exactly zero.
    OnlyZeros,
}

/// An ordinary shared stream, opened the way an app does it.
pub(super) struct TestStream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    /// One sample of every channel.
    frame_bytes: usize,
    _com: Com,
}

impl TestStream {
    /// Tries again for a while, as the first tries fail right after a restart.
    pub(super) fn open(id: &MicrophoneId) -> Result<Self, Reason> {
        let start = Instant::now();
        loop {
            match Self::try_open(id) {
                Err(_) if start.elapsed() < OPEN_PATIENCE => thread::sleep(10 * POLL),
                result => return result.map_err(failed("opening a stream on the microphone")),
            }
        }
    }

    fn try_open(id: &MicrophoneId) -> WindowsResult<Self> {
        let com = Com::enter()?;
        // SAFETY: the enumerator is a live COM object, and the ID outlives the call.
        let endpoint = unsafe { enumerator()?.GetDevice(&HSTRING::from(&id.0)) }?;
        // SAFETY: the endpoint is a live COM object, and an audio client takes no parameters.
        let client: IAudioClient = unsafe { endpoint.Activate(CLSCTX_ALL, None) }?;
        // SAFETY: the client is a live COM object.
        let format: *mut WAVEFORMATEX = unsafe { client.GetMixFormat() }?;
        // SAFETY: the format came from the client, and it's freed only below.
        let opened = unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, BUFFER_TICKS, 0, format, None)
        };
        // SAFETY: the format came from the client, and it's freed only below.
        let frame_bytes = usize::from(unsafe { (*format).nBlockAlign });
        // SAFETY: the format is ours to free, and nothing uses it any more.
        unsafe { CoTaskMemFree(Some(format.cast())) };
        opened?;

        // SAFETY: the client is initialized, and for capture.
        let capture = unsafe { client.GetService() }?;
        // SAFETY: the client is initialized.
        unsafe { client.Start() }?;

        Ok(Self { client, capture, frame_bytes, _com: com })
    }

    pub(super) fn wait_for_sound(&self) -> Result<Sound, Reason> {
        let start = Instant::now();
        let mut blocks = 0;
        let mut sound = Sound::OnlyZeros;
        while blocks < WANTED_BLOCKS || (sound == Sound::OnlyZeros && start.elapsed() < FADE_IN) {
            if start.elapsed() > SOUND_PATIENCE {
                return Err(Reason::NoSound);
            }
            thread::sleep(POLL);
            blocks += self
                .read_waiting_blocks(&mut sound)
                .map_err(failed("reading from the microphone"))?;
        }

        Ok(sound)
    }

    fn read_waiting_blocks(&self, sound: &mut Sound) -> WindowsResult<u32> {
        let mut blocks = 0;
        loop {
            let (mut data, mut samples, mut flags) = (null_mut(), 0, 0);
            // SAFETY: the client is alive, and the three results outlive the call.
            unsafe {
                self.capture
                    .GetBuffer(&mut data, &mut samples, &mut flags, None, None)
            }?;
            if samples == 0 {
                return Ok(blocks);
            }

            let block_bytes = samples as usize * self.frame_bytes;
            // SAFETY: Windows lends us this many bytes until the release below.
            let block = unsafe { slice::from_raw_parts(data, block_bytes) };
            if !is_silence(flags, block) {
                *sound = Sound::Heard;
            }
            // SAFETY: the count is the one we just got, and nothing uses the block any more.
            unsafe { self.capture.ReleaseBuffer(samples) }?;
            blocks += 1;
        }
    }
}

impl Drop for TestStream {
    fn drop(&mut self) {
        // It fails when the microphone is gone, and then there is nothing left to stop.
        // SAFETY: the client is alive until the end of this drop.
        let _ = unsafe { self.client.Stop() };
    }
}

/// Is the microphone gone, or does another app have it for itself?
pub(super) fn is_out_of_reach(reason: &Reason) -> bool {
    let Reason::System { source, .. } = reason else {
        return false;
    };

    [
        ERROR_NOT_FOUND.to_hresult(),
        AUDCLNT_E_DEVICE_INVALIDATED,
        AUDCLNT_E_DEVICE_IN_USE,
    ]
    .into_iter()
    .any(|code| io::Error::from(Error::from(code)).raw_os_error() == source.raw_os_error())
}

fn is_silence(flags: u32, block: &[u8]) -> bool {
    // Windows mixes in 32-bit floats, and there a zero can have a minus.
    let is_zero = |sample: &[u8]| matches!(sample, [0, 0, 0, 0 | 0x80]);

    flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || block.chunks(4).all(is_zero)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_zeros_and_blocks_that_windows_calls_silent_are_silence() {
        let block = |samples: [f32; 3]| samples.map(f32::to_le_bytes).concat();
        let quietest = f32::from_bits(1);
        assert!(is_silence(0, &block([0.0, -0.0, 0.0])));
        assert!(!is_silence(0, &block([0.0, 0.0, quietest])));
        assert!(!is_silence(0, &block([-quietest, 0.0, 0.0])));

        let silent = AUDCLNT_BUFFERFLAGS_SILENT.0 as u32;
        assert!(is_silence(silent, &block([0.5; 3])));
        assert!(!is_silence(!silent, &block([0.5; 3])));
    }
}
