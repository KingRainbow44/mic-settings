use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use memmap2::{MmapOptions, MmapRaw};

// Keep in sync with the offsets that 'exchange.rs' tests.
const SLOTS: u64 = 4;
const FIRST_REQUEST: u64 = 16;
const REQUEST_BYTES: u64 = 1_936;
const FIRST_ANSWER: u64 = 7_760;
const ANSWER_BYTES: u64 = 1_928;
const FILE_BYTES: usize = 15_472;

/// Looks into the GPU file from the side, to see an answer the moment it is there.
pub struct Answered(MmapRaw);

impl Answered {
    pub fn open(gpu_file: &Path) -> Self {
        // The helper has the file locked, and that shuts out everything but a mapping.
        let file = File::open(gpu_file).unwrap();
        assert_eq!(file.metadata().unwrap().len(), FILE_BYTES as u64);

        Self(MmapOptions::new().map_raw_read_only(&file).unwrap())
    }

    fn number_at(&self, offset: u64) -> u64 {
        assert!(offset.is_multiple_of(8) && offset < FILE_BYTES as u64);
        // SAFETY: the place is mapped, aligned and holds an atomic, which we only read.
        let number = unsafe { &*self.0.as_ptr().add(offset as usize).cast::<AtomicU64>() };

        number.load(Ordering::Acquire)
    }

    pub fn newest_request(&self) -> u64 {
        let numbers = (0..SLOTS).map(|slot| self.number_at(FIRST_REQUEST + slot * REQUEST_BYTES));
        numbers.max().unwrap()
    }

    fn newest_answer(&self) -> u64 {
        let numbers = (0..SLOTS).map(|slot| self.number_at(FIRST_ANSWER + slot * ANSWER_BYTES));
        numbers.max().unwrap()
    }

    pub fn has_answer_to(&self, number: u64) -> bool {
        self.number_at(FIRST_ANSWER + number % SLOTS * ANSWER_BYTES) == number
    }

    /// Was this frame or a later one answered before the time was over?
    pub fn wait_for(&self, number: u64, timeout: Duration) -> bool {
        let start = Instant::now();
        while self.newest_answer() < number {
            if start.elapsed() > timeout {
                return false;
            }
            thread::yield_now();
        }

        true
    }
}
