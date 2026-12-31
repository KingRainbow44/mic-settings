use pipewire::keys;

use crate::pw::filter::Cycle;
use crate::pw::session::new_main_loop;
use crate::pw::stream::{Route, Stream};
use crate::stream_thread::Control;
use crate::{CaptureMode, DeviceError, DeviceId};

/// A short block for the whole graph, as people hear the delay of their own voice.
const SHORT_BLOCK: &str = "256/48000";

/// Plays the microphone until a stop is asked for or a device goes away.
pub(crate) fn run_monitor(
    device: &DeviceId,
    _mode: CaptureMode,
    gain_linear: f32,
    control: &Control,
) -> Result<(), DeviceError> {
    let main_loop = new_main_loop()?;
    let _wake = control.stop.wake(main_loop.loop_());
    let extra = [(*keys::NODE_LATENCY, SHORT_BLOCK)];
    let mut stream = Stream::open(&main_loop, "mic-settings.monitor", &extra, move |cycle| {
        pass_on(cycle, gain_linear)
    })?;

    stream
        .run(Route::Monitor(device), control, || false)
        .map(|_| ())
}

/// Both devices are in one graph, so PipeWire already bridges their clocks.
fn pass_on(cycle: Cycle<'_>, gain_linear: f32) -> usize {
    let (Some(input), Some(output)) = (cycle.input, cycle.output) else {
        return 0;
    };
    for (out, sample) in output.iter_mut().zip(input) {
        *out = sample * gain_linear;
    }

    input.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocations::allocations_in;
    use crate::pw::filter::Clock;

    #[test]
    fn the_microphone_goes_to_the_output_in_the_same_block_without_an_allocation() {
        for samples in [1, 480, 4_096] {
            let input: Vec<f32> = (0..samples).map(|sample| sample as f32).collect();
            let mut output = vec![0.0; samples];
            let mut moved_samples = 0;
            let calls = allocations_in(|| {
                let cycle = Cycle {
                    clock: Clock::default(),
                    input: Some(&input),
                    output: Some(&mut output),
                };
                moved_samples = pass_on(cycle, 0.5);
            });

            assert_eq!((calls, moved_samples), (0, samples));
            assert!(
                output
                    .iter()
                    .zip(&input)
                    .all(|(out, sample)| *out == 0.5 * sample)
            );
        }
    }

    #[test]
    fn nothing_has_moved_as_long_as_one_side_is_missing() {
        let clock = Clock::default();
        let mut output = [0.0; 4];
        let only_output = Cycle { clock, input: None, output: Some(&mut output) };
        assert_eq!(pass_on(only_output, 1.0), 0);
        let only_input = Cycle { clock, input: Some(&[0.5; 4]), output: None };
        assert_eq!(pass_on(only_input, 1.0), 0);
    }
}
