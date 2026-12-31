use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering, fence};
use std::{ptr, thread};

use crate::block::{Block, HostCells};
use crate::report::{GpuStatus, HostSnapshot, HostStatus, PassthroughReason};
use crate::state_file::{MappedBlock, StateError};

/// The mapped file, or only the reason why there is none.
type Source = Result<MappedBlock, PassthroughReason>;

/// Set in the address of a source that the engine hasn't taken yet.
const FRESH: usize = 1;

const _: () = {
    // An 'AtomicPtr' lets anything cross threads, so we ask for it ourselves.
    const fn assert_shareable<T: Send + Sync>() {}
    assert_shareable::<Source>();
    assert!(align_of::<Source>() > FRESH);
};

struct Shared {
    /// Never null. Only the engine changes it.
    current: AtomicPtr<Source>,
    /// A fresh source for the engine, or the old one it gave back.
    slot: AtomicPtr<Source>,
    /// Counts the threads that may still use a source which just left `current`.
    visitors: AtomicUsize,
    /// What the engine last said about itself. The meters in here stay zero.
    last_status: HostCells,
    gpu_status: AtomicU32,
    panic_caught: AtomicBool,
}

impl Shared {
    /// Fine in an audio callback, like everything here but `free`.
    fn write_block(&self, write: impl FnOnce(&Block)) {
        self.write_into(&self.current, write);
    }

    /// Writes into a block that the engine hasn't taken yet, if there is one.
    fn write_offer(&self, write: impl FnOnce(&Block)) {
        if self.slot.load(Ordering::SeqCst).addr() & FRESH != 0 {
            self.write_into(&self.slot, write);
        }
    }

    fn write_into(&self, place: &AtomicPtr<Source>, write: impl FnOnce(&Block)) {
        self.visitors.fetch_add(1, Ordering::SeqCst);
        let source = place.load(Ordering::SeqCst);
        // SAFETY: it's null or a live source, and `free` waits for our count to go down again.
        let source = unsafe { source.map_addr(|address| address & !FRESH).as_ref() };
        if let Some(Ok(mapped)) = source {
            write(mapped.block());
        }

        self.visitors.fetch_sub(1, Ordering::SeqCst);
    }

    /// Keeps the status for the next offer, and shows it in one that nobody took yet.
    fn write_status(&self, report: &HostSnapshot) {
        self.last_status.store_status(report);
        // Order matters: only after this do we write into a block that an offer fills in too.
        fence(Ordering::SeqCst);
        self.write_offer(|block| block.write_status(report));
    }

    /// `half_shown` runs between the read of the status and its write.
    fn show_status(&self, block: &Block, mut half_shown: impl FnMut()) {
        loop {
            let status = self.last_status();
            half_shown();
            block.write_status(&status);
            block.write_gpu_status(status.gpu_status);

            // Order matters: a newer status is seen below, or its writer comes after us.
            fence(Ordering::SeqCst);
            if self.last_status() == status {
                return;
            }
        }
    }

    fn last_status(&self) -> HostSnapshot {
        HostSnapshot {
            gpu_status: self.gpu_status(),
            ..self.last_status.load()
        }
    }

    fn gpu_status(&self) -> GpuStatus {
        GpuStatus::from_number(self.gpu_status.load(Ordering::Relaxed))
    }

    fn take_offer(&self) -> bool {
        self.take_offer_around(|| ())
    }

    /// `half_taken` runs while the old source is in the slot and in `current` at once.
    fn take_offer_around(&self, half_taken: impl FnOnce()) -> bool {
        if self.slot.load(Ordering::Relaxed).addr() & FRESH == 0 {
            return false;
        }

        // An offer can find the old source before we moved `current` off it, the count holds it.
        self.visitors.fetch_add(1, Ordering::SeqCst);
        let old = self.current.load(Ordering::Relaxed);
        let fresh = self.slot.swap(old, Ordering::SeqCst);
        half_taken();
        self.current
            .store(fresh.map_addr(|address| address & !FRESH), Ordering::SeqCst);
        self.visitors.fetch_sub(1, Ordering::SeqCst);

        true
    }

    /// Takes what an `offer` swapped out of the slot, so nobody can find it there again.
    fn free(&self, replaced: *mut Source) {
        let replaced = replaced.map_addr(|address| address & !FRESH);
        if replaced.is_null() {
            return;
        }
        while self.visitors.load(Ordering::SeqCst) != 0 {
            thread::yield_now();
        }

        // SAFETY: it came from `Box::into_raw`, left the slot for us alone, and `current` moved on.
        drop(unsafe { Box::from_raw(replaced) });
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let (current, slot) = (*self.current.get_mut(), *self.slot.get_mut());
        self.free(current);
        self.free(slot);
    }
}

fn open_source(path: &Path) -> *mut Source {
    let source = MappedBlock::open(path).map_err(|error| match error {
        StateError::Open { source, .. } if source.kind() == ErrorKind::NotFound => {
            PassthroughReason::StateFileMissing
        }
        _ => PassthroughReason::StateFileDamaged,
    });

    Box::into_raw(Box::new(source))
}

/// The engine's side. It can't be cloned, `take_offer` is only sound from one place.
pub(crate) struct LiveSource(Arc<Shared>);

impl LiveSource {
    pub(crate) fn open(path: &Path) -> Self {
        Self(Arc::new(Shared {
            current: AtomicPtr::new(open_source(path)),
            slot: AtomicPtr::new(ptr::null_mut()),
            visitors: AtomicUsize::new(0),
            last_status: HostCells::default(),
            gpu_status: AtomicU32::new(GpuStatus::Off as u32),
            panic_caught: AtomicBool::new(false),
        }))
    }

    /// Moves on to the source of the last offer. Did we get a new one?
    pub(crate) fn take_offer(&mut self) -> bool {
        self.0.take_offer()
    }

    pub(crate) fn current(&self) -> &Source {
        // SAFETY: only `take_offer` lets go of it, and that needs `self` mutably.
        unsafe { &*self.0.current.load(Ordering::Relaxed) }
    }

    pub(crate) fn gpu_status(&self) -> GpuStatus {
        self.0.gpu_status()
    }

    pub(crate) fn is_panic_caught(&self) -> bool {
        self.0.panic_caught.load(Ordering::Relaxed)
    }

    pub(crate) fn write_status(&self, report: &HostSnapshot) {
        self.0.write_status(report);
    }

    pub(crate) fn report(&self) -> HostReport {
        HostReport(Arc::clone(&self.0))
    }

    pub(crate) fn state_slot(&self) -> StateSlot {
        StateSlot(Arc::clone(&self.0))
    }
}

/// Lets a host write its fields of the block without the engine. Fine in an audio callback.
pub struct HostReport(Arc<Shared>);

impl HostReport {
    /// The engine must not be called again after this.
    pub fn panic_caught(&self) {
        self.0.panic_caught.store(true, Ordering::Relaxed);
        self.0.write_status(&HostSnapshot {
            host_status: HostStatus::Passthrough,
            passthrough_reason: PassthroughReason::PanicCaught,
            ..self.0.last_status()
        });
        self.0.write_block(Block::write_panic_caught);
    }

    /// A block that is offered later shows it too.
    pub fn set_gpu_status(&self, status: GpuStatus) {
        self.0.gpu_status.store(status as u32, Ordering::Relaxed);
        // Same order as in `write_status`.
        fence(Ordering::SeqCst);
        self.0.write_block(|block| block.write_gpu_status(status));
        self.0.write_offer(|block| block.write_gpu_status(status));
    }
}

/// Hands a running engine a new state file.
pub struct StateSlot(Arc<Shared>);

impl StateSlot {
    /// Not for the audio thread. A file we can't open is offered too, and gives passthrough.
    pub fn offer(&self, path: &Path) {
        self.offer_around(path, || ());
    }

    fn offer_around(&self, path: &Path, half_shown: impl FnMut()) {
        let fresh = open_source(path);
        // Counted before the swap, so nobody frees it under us, whoever takes it.
        self.0.visitors.fetch_add(1, Ordering::SeqCst);
        let replaced = self
            .0
            .slot
            .swap(fresh.map_addr(|address| address | FRESH), Ordering::SeqCst);
        // SAFETY: it came from `Box::into_raw`, and `free` waits for our count to go down again.
        if let Ok(mapped) = unsafe { &*fresh } {
            self.0.show_status(mapped.block(), half_shown);
        }

        self.0.visitors.fetch_sub(1, Ordering::SeqCst);
        self.0.free(replaced);
    }
}

#[cfg(test)]
mod tests {
    use mic_settings_dsp::{Chain, ChainParams, NullRemover};

    use super::*;
    use crate::engine::Engine;
    use crate::state_file::StateWriter;
    use crate::test_folder::TestFolder;

    /// Offers `path` again while the caller still holds on to the source in the slot.
    fn assert_offer_waits(
        shared: &Shared,
        slot: &StateSlot,
        path: &Path,
        hold: impl FnOnce(&dyn Fn()),
    ) {
        thread::scope(|scope| {
            hold(&|| {
                let given_back = shared.slot.load(Ordering::SeqCst);
                let offering = scope.spawn(|| slot.offer(path));
                while shared.slot.load(Ordering::SeqCst) == given_back {
                    thread::yield_now();
                }
                (0..1_000).for_each(|_| thread::yield_now());

                assert!(!offering.is_finished());
            });
        });
    }

    #[test]
    fn an_offer_waits_for_a_report_that_still_writes_into_the_old_block() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        drop(StateWriter::create(&path, &ChainParams::default()).unwrap());
        let mut live = LiveSource::open(&path);
        let (slot, report) = (live.state_slot(), live.report());
        slot.offer(&path);

        assert_offer_waits(&report.0, &slot, &path, |offer_again| {
            report.0.write_block(|old_block| {
                assert!(live.take_offer());
                offer_again();
                assert_eq!(old_block.check_header(), Ok(()));
            });
        });
    }

    #[test]
    fn an_offer_waits_for_an_engine_that_is_still_taking_the_one_before() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        drop(StateWriter::create(&path, &ChainParams::default()).unwrap());
        let live = LiveSource::open(&path);
        let slot = live.state_slot();
        slot.offer(&path);

        assert_offer_waits(&live.0, &slot, &path, |offer_again| {
            assert!(live.0.take_offer_around(offer_again));
        });
    }

    #[test]
    fn an_offer_waits_for_another_one_that_still_shows_its_status() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        drop(StateWriter::create(&path, &ChainParams::default()).unwrap());
        let live = LiveSource::open(&path);
        let slot = live.state_slot();

        assert_offer_waits(&live.0, &slot, &path, |offer_again| {
            slot.offer_around(&path, offer_again);
        });
    }

    #[test]
    fn a_status_that_changes_while_an_offer_shows_the_old_one_wins() {
        type Change = (&'static str, fn(&mut Engine), HostSnapshot);
        let opened = HostSnapshot {
            host_status: HostStatus::Passthrough,
            latency_samples: 480,
            passthrough_reason: PassthroughReason::StateFileMissing,
            ..Default::default()
        };
        let changes: [Change; 4] = [
            (
                "the engine takes the offer",
                |engine| engine.process(&[0.1; 100], &mut [0.0; 100]),
                HostSnapshot {
                    host_status: HostStatus::Running,
                    host_block_samples: 100,
                    passthrough_reason: PassthroughReason::None,
                    ..opened
                },
            ),
            (
                "another sample rate",
                |engine| engine.set_host_sample_rate_hz(44_100),
                HostSnapshot {
                    host_sample_rate_hz: 44_100,
                    passthrough_reason: PassthroughReason::WrongFormat,
                    ..opened
                },
            ),
            (
                "a panic",
                |engine| engine.report().panic_caught(),
                HostSnapshot {
                    passthrough_reason: PassthroughReason::PanicCaught,
                    ..opened
                },
            ),
            (
                "the GPU",
                |engine| engine.report().set_gpu_status(GpuStatus::Active),
                HostSnapshot { gpu_status: GpuStatus::Active, ..opened },
            ),
        ];
        for (name, change, expected) in changes {
            println!("{name}");
            let folder = TestFolder::new();
            let path = folder.state_file();
            let mut engine = Engine::open(Chain::new(Box::new(NullRemover)), &path);
            let writer = StateWriter::create(&path, &ChainParams::default()).unwrap();
            let slot = engine.state_slot();

            let mut change = Some(change);
            slot.offer_around(&path, || {
                if let Some(change) = change.take() {
                    change(&mut engine);
                }
            });
            assert_eq!(writer.read_report(), expected);
        }
    }
}
