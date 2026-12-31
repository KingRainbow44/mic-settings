use std::sync::atomic::Ordering;
use std::time::Instant;

use crate::progress::Progress;
use crate::recorder::Position;
use crate::stream_thread::Control;
use crate::wasapi::capture::capture;
use crate::wasapi::client::{Pace, RenderClient};
use crate::wasapi::com::wait_any;
use crate::wasapi::priority::run_with_priority;
use crate::{CaptureMode, DeviceError, DeviceId};

/// Records and then plays, unless a stop comes first.
pub(crate) fn run_recorder(
    device: &DeviceId,
    mode: CaptureMode,
    length_samples: usize,
    gain_linear: f32,
    control: &Control,
    position: &Position,
) -> Result<(), DeviceError> {
    run_with_priority(|| {
        let mut take = record(device, mode, length_samples, control, position)?;
        if take.len() < length_samples {
            return Ok(());
        }
        for sample in &mut take {
            *sample *= gain_linear;
        }

        position.is_playing.store(true, Ordering::Release);
        play(&take, control, position)
    })
}

/// Returns less than `length_samples` when a stop came first.
fn record(
    device: &DeviceId,
    mode: CaptureMode,
    length_samples: usize,
    control: &Control,
    position: &Position,
) -> Result<Vec<f32>, DeviceError> {
    let mut take = Vec::with_capacity(length_samples);
    capture(device, mode, control, |packet| {
        let missing_samples = length_samples - take.len();
        let wanted_samples = missing_samples.min(packet.samples.len());
        take.extend_from_slice(&packet.samples[..wanted_samples]);
        position
            .recorded_samples
            .store(take.len(), Ordering::Relaxed);
        take.len() < length_samples
    })?;

    Ok(take)
}

fn play(take: &[f32], control: &Control, position: &Position) -> Result<(), DeviceError> {
    let mut output = RenderClient::open_default(Pace::Relaxed)?;
    let written_samples = write_next(&mut output, take)?;
    output.start()?;

    play_on(&mut output, take, written_samples, control, position)
}

fn play_on(
    output: &mut RenderClient,
    take: &[f32],
    mut written_samples: usize,
    control: &Control,
    position: &Position,
) -> Result<(), DeviceError> {
    let mut progress = Progress::start();
    let mut played_samples = 0;
    while played_samples < take.len() {
        // The one wait in this loop. The device ends it every period, and a timeout otherwise.
        if wait_any([&control.stop, output.ready()])? == Some(0) {
            return Ok(());
        }

        let now_played = written_samples - output.waiting_samples()?;
        progress.note(now_played - played_samples, Instant::now())?;
        played_samples = now_played;
        position
            .played_samples
            .store(played_samples, Ordering::Relaxed);
        written_samples += write_next(output, &take[written_samples..])?;
    }
    position.is_finished.store(true, Ordering::Release);

    Ok(())
}

fn write_next(output: &mut RenderClient, rest: &[f32]) -> Result<usize, DeviceError> {
    output.write(rest.len(), |samples| {
        samples.copy_from_slice(&rest[..samples.len()]);
    })
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::allocations::allocations_in;
    use crate::wasapi::com::Com;
    use crate::wasapi::endpoint::tests::microphone;
    use crate::{RecorderState, TestRecorder};

    const HALF_A_SECOND: Duration = Duration::from_millis(500);

    fn silent_recorder(length: Duration) -> TestRecorder {
        TestRecorder::start_with_gain(&microphone(), CaptureMode::WithEffects, length, 0.0).unwrap()
    }

    /// Collects the states until `is_last` accepts one.
    fn states_until(
        recorder: &TestRecorder,
        is_last: impl Fn(&RecorderState) -> bool,
    ) -> Vec<RecorderState> {
        let mut states = vec![recorder.state()];
        loop {
            let state = recorder.state();
            if states.last() != Some(&state) {
                states.push(state.clone());
            }
            if is_last(&state) {
                return states;
            }
            if let RecorderState::Failed(error) = state {
                panic!("the recorder failed: {error}");
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    #[ignore = "needs the real microphone and a default output"]
    fn a_take_is_recorded_and_then_played_to_its_end() {
        let recorder = silent_recorder(HALF_A_SECOND);
        let states = states_until(&recorder, |state| *state == RecorderState::Finished);

        let recorded = states.iter().any(
            |state| matches!(state, RecorderState::Recording { recorded } if !recorded.is_zero()),
        );
        let played = states
            .iter()
            .any(|state| matches!(state, RecorderState::Playing { played } if !played.is_zero()));
        assert!(recorded && played, "{states:?}");
    }

    #[test]
    #[ignore = "needs the real microphone and a default output"]
    fn a_stop_ends_the_recording_without_playing_it() {
        let recorder = silent_recorder(Duration::from_secs(60));
        states_until(
            &recorder,
            |state| matches!(state, RecorderState::Recording { recorded } if !recorded.is_zero()),
        );

        recorder.stop();
        let states = states_until(&recorder, |state| *state == RecorderState::Stopped);
        assert!(
            !states
                .iter()
                .any(|state| matches!(state, RecorderState::Playing { .. }))
        );
    }

    #[test]
    #[ignore = "needs the real microphone and a default output"]
    fn a_stop_ends_the_playback() {
        let recorder = silent_recorder(Duration::from_secs(2));
        states_until(
            &recorder,
            |state| matches!(state, RecorderState::Playing { played } if !played.is_zero()),
        );

        recorder.stop();
        states_until(&recorder, |state| *state == RecorderState::Stopped);
    }

    #[test]
    #[ignore = "needs a default output"]
    fn playing_silence_reaches_the_end_and_its_loop_never_allocates() {
        let _com = Com::enter().unwrap();
        let control = Control::new().unwrap();
        let position = Position::default();
        let silence = vec![0.0; 24_000];
        let mut output = RenderClient::open_default(Pace::Relaxed).unwrap();
        let written_samples = write_next(&mut output, &silence).unwrap();
        output.start().unwrap();

        let mut result = Ok(());
        let calls = allocations_in(|| {
            result = play_on(&mut output, &silence, written_samples, &control, &position);
        });
        assert_eq!(result, Ok(()));
        assert_eq!(calls, 0);
        assert_eq!(position.played_samples.into_inner(), 24_000);
    }
}
