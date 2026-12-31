use std::time::Instant;

use crate::progress::Progress;
use crate::stream_thread::Control;
use crate::wasapi::client::{CaptureClient, Pace, RenderClient};
use crate::wasapi::com::wait_any;
use crate::wasapi::monitor_queue::MonitorQueue;
use crate::wasapi::priority::run_with_priority;
use crate::{CaptureMode, DeviceError, DeviceId};

/// Keeps 10 ms ahead of the output, also when its period is shorter.
const MIN_FILL_SAMPLES: usize = 480;

/// Plays the microphone until a stop is asked for or a device goes away.
pub(crate) fn run_monitor(
    device: &DeviceId,
    mode: CaptureMode,
    gain_linear: f32,
    control: &Control,
) -> Result<(), DeviceError> {
    run_with_priority(|| {
        let mut bridge = Bridge::open(device, mode, gain_linear)?;
        control.mark_running();

        bridge.run(control)
    })
}

struct Bridge {
    microphone: CaptureClient,
    output: RenderClient,
    queue: MonitorQueue,
    /// How much sound the output may hold, as more only adds delay.
    fill_samples: usize,
    gain_linear: f32,
}

impl Bridge {
    fn open(device: &DeviceId, mode: CaptureMode, gain_linear: f32) -> Result<Self, DeviceError> {
        let microphone = CaptureClient::open(device, mode, Pace::Shortest)?;
        let mut output = RenderClient::open_default(Pace::Shortest)?;
        let fill_samples = output
            .period_samples()
            .max(MIN_FILL_SAMPLES)
            .min(output.buffer_samples());
        let queue = MonitorQueue::new(microphone.period_samples(), fill_samples);

        output.write(fill_samples, |samples| samples.fill(0.0))?;
        microphone.start()?;
        output.start()?;

        Ok(Self {
            microphone,
            output,
            queue,
            fill_samples,
            gain_linear,
        })
    }

    fn run(&mut self, control: &Control) -> Result<(), DeviceError> {
        let (mut heard, mut played) = (Progress::start(), Progress::start());
        loop {
            // The one wait in this loop. Either device ends it, and a timeout otherwise.
            let woken = wait_any([&control.stop, self.microphone.ready(), self.output.ready()])?;
            if woken == Some(0) {
                return Ok(());
            }

            let queue = &mut self.queue;
            let heard_samples = self.microphone.drain(|packet| queue.push(packet.samples))?;
            heard.note(heard_samples, Instant::now())?;

            let free_samples = self
                .fill_samples
                .saturating_sub(self.output.waiting_samples()?);
            let played_samples = self.output.write(free_samples, |samples| {
                queue.pull(samples, heard.age_samples());
                for sample in samples {
                    *sample *= self.gain_linear;
                }
            })?;
            played.note(played_samples, Instant::now())?;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::allocations::allocations_in;
    use crate::wasapi::client::tests::clock_seconds;
    use crate::wasapi::com::Com;
    use crate::wasapi::endpoint::tests::microphone;
    use crate::{Monitor, StreamState};

    #[test]
    #[ignore = "needs the real microphone and a default output"]
    fn the_monitor_keeps_both_devices_moving_until_it_is_stopped() {
        let monitor =
            Monitor::start_with_gain(&microphone(), CaptureMode::WithEffects, 0.0).unwrap();

        // Longer than a stream may stand still, so both sides have moved.
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            let state = monitor.state();
            assert!(
                matches!(state, StreamState::Starting | StreamState::Running),
                "{state:?}"
            );
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(monitor.state(), StreamState::Running);

        monitor.stop();
        while monitor.state() == StreamState::Running {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(monitor.state(), StreamState::Stopped);
    }

    #[test]
    #[ignore = "needs the real microphone and a default output"]
    fn the_loop_of_the_monitor_never_allocates_and_never_starves_the_output() {
        let _com = Com::enter().unwrap();
        let control = Control::new().unwrap();
        let mut bridge = Bridge::open(&microphone(), CaptureMode::WithEffects, 0.0).unwrap();
        let mut result = Ok(());
        let calls = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_secs(2));
                control.stop.signal();
            });
            allocations_in(|| result = bridge.run(&control))
        });
        assert_eq!(result, Ok(()));
        assert_eq!(calls, 0);

        let played_seconds = clock_seconds(&bridge.output);
        assert!(played_seconds > 1.8, "{played_seconds} seconds in two");
    }
}
