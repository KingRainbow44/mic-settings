use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::pw::filter::{Clock, Cycle};
use crate::pw::session::new_main_loop;
use crate::pw::stream::{Route, Stream};
use crate::sample_queue::SampleQueue;
use crate::stream_thread::Control;
use crate::{CaptureMode, DeviceError, DeviceId};

/// Records into `queue` until a stop is asked for or the device goes away.
pub(crate) fn run_capture(
    device: &DeviceId,
    // PipeWire has no effects of its own on a microphone, so both modes are the same sound.
    _mode: CaptureMode,
    control: &Control,
    queue: &Arc<SampleQueue>,
    gaps: &Arc<AtomicU32>,
) -> Result<(), DeviceError> {
    let main_loop = new_main_loop()?;
    let _wake = control.stop.wake(main_loop.loop_());
    let mut inlet = Inlet {
        queue: Arc::clone(queue),
        gaps: Arc::clone(gaps),
        last: None,
    };
    let mut stream = Stream::open(&main_loop, "mic-settings.capture", &[], move |cycle| {
        inlet.process(&cycle)
    })?;

    stream
        .run(Route::Record(device), control, || false)
        .map(|_| ())
}

/// Hands the sound of the audio thread to the reader.
struct Inlet {
    queue: Arc<SampleQueue>,
    gaps: Arc<AtomicU32>,
    /// When the last block came in.
    last: Option<Clock>,
}

impl Inlet {
    /// Counts one gap when sound is missing before the block or doesn't fit in the queue.
    fn process(&mut self, cycle: &Cycle<'_>) -> usize {
        let Some(input) = cycle.input else {
            return 0;
        };

        let clock = cycle.clock;
        let is_late = self.last.is_some_and(|last| {
            let advance_samples = clock.position_samples.saturating_sub(last.position_samples);
            // Some drivers move on by the old block size after a change, and some by the new.
            last.id == clock.id && advance_samples > last.block_samples.max(clock.block_samples)
        });

        self.last = Some(clock);
        let is_cut = self.queue.push(input) < input.len();
        if is_late || is_cut {
            self.gaps.fetch_add(1, Ordering::Relaxed);
        }

        input.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocations::allocations_in;

    fn inlet(capacity_samples: usize) -> Inlet {
        Inlet {
            queue: Arc::new(SampleQueue::new(capacity_samples)),
            gaps: Arc::default(),
            last: None,
        }
    }

    fn cycle(clock_id: u32, position_samples: u64, input: Option<&[f32]>) -> Cycle<'_> {
        let block_samples = input.map_or(480, |input| input.len() as u64);
        let clock = Clock {
            id: clock_id,
            position_samples,
            block_samples,
            rate_hz: 48_000,
        };

        Cycle { clock, input, output: None }
    }

    #[test]
    fn every_block_reaches_the_reader_whole() {
        let mut inlet = inlet(10_000);
        let sound: Vec<f32> = (0..4_577).map(|sample| sample as f32).collect();
        let (one, rest) = sound.split_at(1);
        let (frame, large) = rest.split_at(480);
        assert_eq!(inlet.process(&cycle(1, 0, Some(one))), 1);
        assert_eq!(inlet.process(&cycle(1, 1, Some(frame))), 480);
        assert_eq!(inlet.process(&cycle(1, 481, Some(large))), 4_096);

        let mut read = vec![0.0; 5_000];
        assert_eq!(inlet.queue.pop(&mut read), 4_577);
        assert!(read[..4_577] == sound);
        assert_eq!(inlet.gaps.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_gap_counts_once_when_the_clock_ran_on_without_us() {
        let mut inlet = inlet(100_000);
        let block = [0.5; 480];
        let mut gaps_after = |clock_id, position_samples, input| {
            inlet.process(&cycle(clock_id, position_samples, input));
            inlet.gaps.load(Ordering::Relaxed)
        };

        assert_eq!(gaps_after(1, 960, None), 0);
        assert_eq!(gaps_after(1, 9_600, Some(&block[..])), 0);
        assert_eq!(gaps_after(1, 10_080, Some(&block)), 0);
        assert_eq!(gaps_after(1, 11_040, Some(&block)), 1);
        assert_eq!(gaps_after(1, 11_520, None), 1);
        assert_eq!(gaps_after(1, 12_000, Some(&block)), 2);
        // Another device drives the graph now, and its clock has nothing to do with the last.
        assert_eq!(gaps_after(2, 500_000, Some(&block)), 2);
        assert_eq!(gaps_after(2, 0, Some(&block)), 2);
    }

    #[test]
    fn a_change_of_the_block_size_is_no_gap() {
        let mut inlet = inlet(100_000);
        let block = [0.5; 2_048];
        // Some drivers have moved on by the old size at this point, and some by the new one.
        for (position_samples, samples) in [(0, 256), (2_048, 2_048), (4_096, 256), (4_352, 256)] {
            inlet.process(&cycle(1, position_samples, Some(&block[..samples])));
        }

        assert_eq!(inlet.gaps.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_gap_counts_when_the_queue_is_full() {
        let mut inlet = inlet(3);
        inlet.process(&cycle(1, 0, Some(&[0.5; 2])));
        assert_eq!(inlet.gaps.load(Ordering::Relaxed), 0);
        inlet.process(&cycle(1, 2, Some(&[0.5; 2])));
        assert_eq!(inlet.gaps.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn capturing_never_allocates() {
        let mut inlet = inlet(10_000);
        let block = [0.5; 4_096];
        let calls = allocations_in(|| {
            for samples in [1, 480, 4_096, 4_096, 4_096] {
                inlet.process(&cycle(1, 0, Some(&block[..samples])));
            }
            inlet.process(&cycle(1, 0, None));
        });

        assert_eq!(calls, 0);
        assert!(inlet.gaps.load(Ordering::Relaxed) > 0);
    }
}
