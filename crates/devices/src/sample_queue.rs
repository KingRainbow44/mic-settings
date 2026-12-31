use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// Hands samples from one writing thread to one reading thread without a lock.
pub(crate) struct SampleQueue {
    samples: Box<[AtomicU32]>,
    written: AtomicUsize,
    read: AtomicUsize,
}

impl SampleQueue {
    pub(crate) fn new(capacity_samples: usize) -> Self {
        Self {
            samples: (0..capacity_samples).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
        }
    }

    /// Takes what fits and returns how many samples that was.
    pub(crate) fn push(&self, samples: &[f32]) -> usize {
        let written = self.written.load(Ordering::Relaxed);
        let waiting = written - self.read.load(Ordering::Acquire);
        let count = samples.len().min(self.samples.len() - waiting);
        for (offset, sample) in samples[..count].iter().enumerate() {
            let slot = &self.samples[(written + offset) % self.samples.len()];
            slot.store(sample.to_bits(), Ordering::Relaxed);
        }
        self.written.store(written + count, Ordering::Release);

        count
    }

    pub(crate) fn pop(&self, samples: &mut [f32]) -> usize {
        let read = self.read.load(Ordering::Relaxed);
        let waiting = self.written.load(Ordering::Acquire) - read;
        let count = samples.len().min(waiting);
        for (offset, sample) in samples[..count].iter_mut().enumerate() {
            let slot = &self.samples[(read + offset) % self.samples.len()];
            *sample = f32::from_bits(slot.load(Ordering::Relaxed));
        }
        self.read.store(read + count, Ordering::Release);

        count
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;
    use crate::allocations::allocations_in;

    #[test]
    fn samples_come_out_in_order_across_the_wrap() {
        let queue = SampleQueue::new(4);
        let mut out = [0.0; 3];

        for round in 0..10 {
            let block = [round as f32, round as f32 + 0.25, round as f32 + 0.5];
            assert_eq!(queue.push(&block), 3);
            assert_eq!(queue.pop(&mut out), 3);
            assert_eq!(out, block);
        }
    }

    #[test]
    fn a_full_queue_takes_only_what_fits() {
        let queue = SampleQueue::new(4);
        let mut out = [0.0; 8];

        assert_eq!(queue.push(&[1.0, 2.0, 3.0]), 3);
        assert_eq!(queue.push(&[4.0, 5.0]), 1);
        assert_eq!(queue.push(&[6.0]), 0);
        assert_eq!(queue.pop(&mut out), 4);
        assert_eq!(out[..4], [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(queue.pop(&mut out), 0);
    }

    #[test]
    fn two_threads_lose_and_reorder_nothing() {
        const TOTAL: usize = 200_000;
        let queue = SampleQueue::new(1000);

        thread::scope(|scope| {
            scope.spawn(|| {
                let mut next = 0;
                while next < TOTAL {
                    let end = TOTAL.min(next + 333);
                    let block: Vec<f32> = (next..end).map(|sample| sample as f32).collect();
                    next += queue.push(&block);
                }
            });

            let mut expected = 0;
            let mut block = [0.0; 480];
            while expected < TOTAL {
                let count = queue.pop(&mut block);
                for sample in &block[..count] {
                    assert_eq!(*sample, expected as f32);
                    expected += 1;
                }
            }
        });
    }

    #[test]
    fn moving_samples_never_allocates() {
        let queue = SampleQueue::new(4096);
        let mut block = vec![0.5; 4096];

        for samples in [1, 480, 4096] {
            let calls = allocations_in(|| {
                queue.push(&block[..samples]);
                queue.pop(&mut block[..samples]);
            });
            assert_eq!(calls, 0, "{samples} samples");
        }
    }
}
