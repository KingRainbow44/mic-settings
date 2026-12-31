use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use crate::progress::Progress;
use crate::sample_queue::SampleQueue;
use crate::stream_thread::Control;
use crate::wasapi::client::{CaptureClient, Pace, Packet};
use crate::wasapi::com::wait_any;
use crate::wasapi::priority::run_with_priority;
use crate::{CaptureMode, DeviceError, DeviceId};

/// Records into `queue` until a stop is asked for or the device goes away.
pub(crate) fn run_capture(
    device: &DeviceId,
    mode: CaptureMode,
    control: &Control,
    queue: &SampleQueue,
    gaps: &AtomicU32,
) -> Result<(), DeviceError> {
    run_with_priority(|| {
        capture(device, mode, control, |packet| {
            deliver(&packet, queue, gaps);
            true
        })
    })
}

/// Counts one gap when sound is missing before the packet or doesn't fit in the queue.
fn deliver(packet: &Packet<'_>, queue: &SampleQueue, gaps: &AtomicU32) {
    let queued_samples = queue.push(packet.samples);
    if packet.follows_gap || queued_samples < packet.samples.len() {
        gaps.fetch_add(1, Ordering::Relaxed);
    }
}

/// Feeds `sink` until it returns false, a stop is asked for or the device goes away.
pub(super) fn capture(
    device: &DeviceId,
    mode: CaptureMode,
    control: &Control,
    sink: impl FnMut(Packet<'_>) -> bool,
) -> Result<(), DeviceError> {
    let mut client = CaptureClient::open(device, mode, Pace::Relaxed)?;
    client.start()?;
    control.mark_running();

    move_packets(&mut client, control, sink)
}

fn move_packets(
    client: &mut CaptureClient,
    control: &Control,
    mut sink: impl FnMut(Packet<'_>) -> bool,
) -> Result<(), DeviceError> {
    let mut progress = Progress::start();
    let mut wants_more = true;
    while wants_more {
        // The one wait in this loop. The device ends it every period, and a timeout otherwise.
        if wait_any([&control.stop, client.ready()])? == Some(0) {
            return Ok(());
        }

        let moved_samples = client.drain(|packet| wants_more = wants_more && sink(packet))?;
        progress.note(moved_samples, Instant::now())?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::allocations::allocations_in;
    use crate::wasapi::com::Com;
    use crate::wasapi::endpoint::tests::microphone;
    use crate::{CaptureStream, StreamState};

    fn read_samples(stream: &mut CaptureStream, count: usize) -> Vec<f32> {
        let mut samples = vec![0.0; count];
        let mut filled = 0;
        while filled < count {
            filled += stream.read(&mut samples[filled..]);
            let state = stream.state();
            assert!(
                matches!(state, StreamState::Starting | StreamState::Running),
                "{state:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }

        samples
    }

    fn wait_for_end(stream: &CaptureStream) -> StreamState {
        loop {
            match stream.state() {
                StreamState::Starting | StreamState::Running => {
                    thread::sleep(Duration::from_millis(5));
                }
                end => return end,
            }
        }
    }

    #[test]
    fn a_gap_counts_when_the_system_reports_it_and_when_the_queue_is_full() {
        let (queue, gaps) = (SampleQueue::new(4), AtomicU32::new(0));
        let gaps_after = |samples: &[f32], follows_gap| {
            deliver(&Packet { samples, follows_gap }, &queue, &gaps);
            gaps.load(Ordering::Relaxed)
        };

        assert_eq!(gaps_after(&[0.5; 2], false), 0);
        assert_eq!(gaps_after(&[0.5], true), 1);
        assert_eq!(gaps_after(&[0.5], false), 1);
        assert_eq!(gaps_after(&[0.5], false), 2);
    }

    #[test]
    #[ignore = "needs the real microphone"]
    fn one_second_of_raw_sound_is_whole_finite_and_not_all_zero() {
        let mut stream = CaptureStream::start(&microphone(), CaptureMode::Raw).unwrap();
        let samples = read_samples(&mut stream, 48_000);

        assert!(samples.iter().all(|sample| sample.is_finite()));
        assert!(samples.iter().any(|sample| *sample != 0.0));
        assert_eq!(stream.gaps(), 0);
    }

    #[test]
    #[ignore = "needs the real microphone"]
    fn a_stream_survives_ten_stops_and_starts_in_both_modes() {
        let device = microphone();
        for round in 0..10 {
            let mode = [CaptureMode::Raw, CaptureMode::WithEffects][round % 2];
            let mut stream = CaptureStream::start(&device, mode).unwrap();
            read_samples(&mut stream, 4_800);

            stream.stop();
            assert_eq!(
                wait_for_end(&stream),
                StreamState::Stopped,
                "round {round}, {mode:?}"
            );
        }
    }

    #[test]
    #[ignore = "needs the real microphone"]
    fn the_loop_that_moves_samples_never_allocates() {
        let _com = Com::enter().unwrap();
        let control = Control::new().unwrap();
        let mut client =
            CaptureClient::open(&microphone(), CaptureMode::Raw, Pace::Relaxed).unwrap();
        client.start().unwrap();

        let queue = SampleQueue::new(48_000);
        let mut moved_samples = 0;
        let mut result = Ok(());
        let calls = allocations_in(|| {
            result = move_packets(&mut client, &control, |packet| {
                moved_samples += queue.push(packet.samples);
                moved_samples < 24_000
            });
        });
        assert_eq!(result, Ok(()));
        assert_eq!(calls, 0);
    }

    #[test]
    #[ignore = "needs a running audio service"]
    fn a_device_that_does_not_exist_ends_the_stream_with_an_error() {
        let device = DeviceId::new("{0.0.1.00000000}.{00000000-0000-0000-0000-000000000000}");
        let stream = CaptureStream::start(&device, CaptureMode::Raw).unwrap();

        assert_eq!(
            wait_for_end(&stream),
            StreamState::Failed(DeviceError::DeviceGone)
        );
    }
}
