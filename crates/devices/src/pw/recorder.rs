use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::pw::filter::Cycle;
use crate::pw::session::new_main_loop;
use crate::pw::stream::{End, Route, Stream};
use crate::recorder::Position;
use crate::stream_thread::Control;
use crate::{CaptureMode, DeviceError, DeviceId};

/// Records and then plays, unless a stop comes first.
pub(crate) fn run_recorder(
    device: &DeviceId,
    _mode: CaptureMode,
    length_samples: usize,
    gain_linear: f32,
    control: &Control,
    position: &Arc<Position>,
) -> Result<(), DeviceError> {
    let main_loop = new_main_loop()?;
    let _wake = control.stop.wake(main_loop.loop_());
    let mut take = Take::new(length_samples, gain_linear, position);
    let mut stream = Stream::open(
        &main_loop,
        "mic-settings.test-recorder",
        &[],
        move |cycle| take.process(cycle),
    )?;

    let is_recorded = || position.recorded_samples.load(Ordering::Relaxed) == length_samples;
    if stream.run(Route::Record(device), control, is_recorded)? == End::Stopped {
        return Ok(());
    }

    position.is_playing.store(true, Ordering::Release);
    let is_played = || position.played_samples.load(Ordering::Relaxed) == length_samples;
    if stream.run(Route::Play, control, is_played)? == End::Done {
        position.is_finished.store(true, Ordering::Release);
    }

    Ok(())
}

/// Fills itself from the input, and then plays itself on the output.
struct Take {
    samples: Box<[f32]>,
    recorded_samples: usize,
    played_samples: usize,
    gain_linear: f32,
    position: Arc<Position>,
}

impl Take {
    fn new(length_samples: usize, gain_linear: f32, position: &Arc<Position>) -> Self {
        Self {
            samples: vec![0.0; length_samples].into_boxed_slice(),
            recorded_samples: 0,
            played_samples: 0,
            gain_linear,
            position: Arc::clone(position),
        }
    }

    /// Returns how many samples it recorded or played.
    fn process(&mut self, cycle: Cycle<'_>) -> usize {
        let free = &mut self.samples[self.recorded_samples..];
        if !free.is_empty() {
            let input = cycle.input.unwrap_or_default();
            let count = free.len().min(input.len());
            free[..count].copy_from_slice(&input[..count]);
            self.recorded_samples += count;
            let recorded_samples = &self.position.recorded_samples;
            recorded_samples.store(self.recorded_samples, Ordering::Relaxed);
            return count;
        }

        let rest = &self.samples[self.played_samples..];
        let output = cycle.output.unwrap_or_default();
        let count = rest.len().min(output.len());
        for (out, sample) in output.iter_mut().zip(rest) {
            *out = sample * self.gain_linear;
        }

        self.played_samples += count;
        let played_samples = &self.position.played_samples;
        played_samples.store(self.played_samples, Ordering::Relaxed);

        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocations::allocations_in;
    use crate::pw::filter::Clock;

    fn cycle<'a>(input: Option<&'a [f32]>, output: Option<&'a mut [f32]>) -> Cycle<'a> {
        Cycle { clock: Clock::default(), input, output }
    }

    #[test]
    fn a_take_fills_up_and_is_then_played_once() {
        let position = Arc::new(Position::default());
        let mut take = Take::new(5, 0.5, &position);
        let mut output = [0.0; 4];
        assert_eq!(take.process(cycle(None, None)), 0);
        assert_eq!(
            take.process(cycle(Some(&[1.0, 2.0, 3.0]), Some(&mut output))),
            3
        );
        assert_eq!(output, [0.0; 4]);
        assert_eq!(take.process(cycle(Some(&[4.0, 5.0, 6.0]), None)), 2);
        assert_eq!(position.recorded_samples.load(Ordering::Relaxed), 5);

        // The output isn't linked yet, and the microphone still is.
        assert_eq!(take.process(cycle(Some(&[7.0; 3]), None)), 0);
        assert_eq!(position.played_samples.load(Ordering::Relaxed), 0);
        assert_eq!(take.process(cycle(None, Some(&mut output))), 4);
        assert_eq!(output, [0.5, 1.0, 1.5, 2.0]);
        output = [0.0; 4];
        assert_eq!(take.process(cycle(None, Some(&mut output))), 1);
        assert_eq!(output, [2.5, 0.0, 0.0, 0.0]);
        assert_eq!(position.played_samples.load(Ordering::Relaxed), 5);
        assert_eq!(take.process(cycle(None, Some(&mut output))), 0);
    }

    #[test]
    fn a_take_never_allocates() {
        for samples in [1, 480, 4_096] {
            let mut take = Take::new(2 * samples, 1.0, &Arc::default());
            let input = vec![0.5; samples];
            let mut output = vec![0.0; samples];
            let mut moved_samples = 0;
            let calls = allocations_in(|| {
                for _ in 0..3 {
                    moved_samples += take.process(cycle(Some(&input), None));
                }
                for _ in 0..3 {
                    moved_samples += take.process(cycle(None, Some(&mut output)));
                }
            });

            assert_eq!(calls, 0, "{samples} samples");
            assert_eq!(moved_samples, 4 * samples);
        }
    }
}
