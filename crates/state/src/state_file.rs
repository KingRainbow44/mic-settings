use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use memmap2::{MmapOptions, MmapRaw};
use mic_settings_dsp::{ChainParams, ParamError};
use thiserror::Error;

use crate::block::{BLOCK_BYTES, Block, BlockDamage, ReadError};
use crate::report::HostSnapshot;

#[derive(Debug, Error)]
pub enum StateError {
    #[error("could not open the state file {path}")]
    Open { path: PathBuf, source: io::Error },
    #[error("the state file {path} is damaged")]
    Damaged { path: PathBuf, source: BlockDamage },
    #[error("could not lock the state file {path}")]
    Lock { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Param(#[from] ParamError),
}

/// Holds a file of exactly `BLOCK_BYTES`. The content can still be damaged.
pub(crate) struct MappedBlock {
    map: MmapRaw,
    file: File,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    ReadAndWrite,
}

impl MappedBlock {
    pub(crate) fn open(path: &Path) -> Result<Self, StateError> {
        Self::open_to(Access::ReadAndWrite, path)
    }

    fn open_to(access: Access, path: &Path) -> Result<Self, StateError> {
        let file = OpenOptions::new()
            .read(true)
            .write(access == Access::ReadAndWrite)
            .open(path)
            .map_err(|source| open_error(path, source))?;
        let file_bytes = file_bytes(&file).map_err(|source| open_error(path, source))?;
        if file_bytes != BLOCK_BYTES as u64 {
            let source = BlockDamage::WrongFileBytes(file_bytes);
            return Err(StateError::Damaged { path: path.to_owned(), source });
        }

        Self::map(file, access).map_err(|source| open_error(path, source))
    }

    fn create(path: &Path) -> io::Result<Self> {
        // Never truncated: a host may have it mapped, and on Linux that would kill the host.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        // Two writers must not both find the wrong size, the later one would clear a good report.
        lock(&file)?;
        let is_wrong_size = file_bytes(&file)? != BLOCK_BYTES as u64;
        if is_wrong_size {
            file.set_len(BLOCK_BYTES as u64)?;
        }

        let mapped = Self::map(file, Access::ReadAndWrite)?;
        if is_wrong_size {
            mapped.block().clear_report();
        }
        mapped.file.unlock()?;

        Ok(mapped)
    }

    fn map(file: File, access: Access) -> io::Result<Self> {
        let mut options = MmapOptions::new();
        options.len(BLOCK_BYTES);
        let map = match access {
            Access::Read => options.map_raw_read_only(&file),
            Access::ReadAndWrite => options.map_raw(&file),
        }?;

        Ok(Self { map, file })
    }

    pub(crate) fn block(&self) -> &Block {
        // SAFETY: `map` mapped `BLOCK_BYTES` at the start of a page, `self` keeps them mapped, and
        // every field is an atomic, for which any bits are a valid value. `StateReader` only loads.
        unsafe { &*self.map.as_mut_ptr().cast::<Block>() }
    }
}

/// Waits for the short write of another writer, but not for a program that is stuck in one.
fn lock(file: &File) -> io::Result<()> {
    const LONGEST_WAIT: Duration = Duration::from_millis(250);

    let start = Instant::now();
    loop {
        match file.try_lock() {
            Err(TryLockError::WouldBlock) if start.elapsed() < LONGEST_WAIT => {
                std::thread::yield_now();
            }
            result => return result.map_err(io::Error::from),
        }
    }
}

fn file_bytes(file: &File) -> io::Result<u64> {
    Ok(file.metadata()?.len())
}

fn open_error(path: &Path, source: io::Error) -> StateError {
    StateError::Open { path: path.to_owned(), source }
}

/// For a program that only looks. It needs no right to write to the file.
pub struct StateReader(MappedBlock);

impl StateReader {
    pub fn open(path: &Path) -> Result<Self, StateError> {
        MappedBlock::open_to(Access::Read, path).map(Self)
    }

    pub fn read_params(&self) -> Result<ChainParams, ReadError> {
        self.0.block().read_params()
    }
}

/// The side of the window and the command line. Two of them take turns, and the last set stays.
pub struct StateWriter {
    mapped: MappedBlock,
    path: PathBuf,
}

impl StateWriter {
    /// Creates the file, not its folder, or repairs it. After a wrong size a host needs an offer.
    pub fn create(path: &Path, params: &ChainParams) -> Result<Self, StateError> {
        params.check()?;
        let mapped = MappedBlock::create(path).map_err(|source| open_error(path, source))?;
        let writer = Self { mapped, path: path.to_owned() };
        writer.write_alone(|block| {
            block.initialize(params);
            Ok(())
        })?;

        Ok(writer)
    }

    /// A set that a dead writer left half written is fine here, `write_params` replaces it.
    pub fn open(path: &Path) -> Result<Self, StateError> {
        let mapped = MappedBlock::open(path)?;
        if let Err(ReadError::Damaged(source)) = mapped.block().read_params() {
            return Err(StateError::Damaged { path: path.to_owned(), source });
        }

        Ok(Self { mapped, path: path.to_owned() })
    }

    pub fn read_params(&self) -> Result<ChainParams, ReadError> {
        self.mapped.block().read_params()
    }

    /// Writes the whole set, or nothing. Only `create` repairs a block whose header is damaged.
    pub fn write_params(&mut self, params: &ChainParams) -> Result<(), StateError> {
        params.check()?;
        self.write_alone(|block| {
            block.check_header()?;
            block.write_params(params);
            Ok(())
        })
    }

    fn write_alone(
        &self,
        write: impl FnOnce(&Block) -> Result<(), BlockDamage>,
    ) -> Result<(), StateError> {
        let lock_error = |source| StateError::Lock { path: self.path.clone(), source };
        lock(&self.mapped.file).map_err(lock_error)?;
        let written = write(self.mapped.block());
        self.mapped.file.unlock().map_err(lock_error)?;

        written.map_err(|source| StateError::Damaged { path: self.path.clone(), source })
    }

    pub fn read_report(&self) -> HostSnapshot {
        self.mapped.block().read_report()
    }

    #[cfg(test)]
    pub(crate) fn block(&self) -> &Block {
        self.mapped.block()
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use mic_settings_dsp::ChainMeters;

    use super::*;
    use crate::report::{GpuStatus, HostStatus, PassthroughReason};
    use crate::test_folder::TestFolder;

    fn golden_params() -> ChainParams {
        let mut params = ChainParams {
            bypass: true,
            remove_mouse: false,
            strength: 0.5,
            highpass_hz: 100.0,
            limiter_ceiling_db: -2.0,
            output_gain_db: 6.0,
            ..Default::default()
        };
        params.eq[3].gain_db = -4.0;

        params
    }

    fn golden_report() -> HostSnapshot {
        HostSnapshot {
            meters: ChainMeters {
                input_peak: 1.0,
                input_rms: 0.5,
                output_peak: 0.25,
                output_rms: 0.125,
                removed_db: -8.0,
                compressor_reduction_db: -1.0,
            },
            frames_processed: 0x1_0000_0002,
            frame_cost_ns_last: 3,
            frame_cost_ns_max: 4,
            host_status: HostStatus::Passthrough,
            host_sample_rate_hz: 44_100,
            host_block_samples: 128,
            latency_samples: 960,
            passthrough_reason: PassthroughReason::WrongFormat,
            gpu_status: GpuStatus::FellBackToCpu,
        }
    }

    #[rustfmt::skip]
    const GOLDEN_WORDS: [u32; BLOCK_BYTES / 4] = [
        0x5343_494D, 2, 208, 2,
        1, 1, 0, 0, 0x3F00_0000, 1, 0x42C8_0000, 0,
        0x42F0_0000, 0, 0x3F33_3333,
        0x43C8_0000, 0, 0x3F80_0000,
        0x453B_8000, 0, 0x3F80_0000,
        0x45FA_0000, 0xC080_0000, 0x3F33_3333,
        0, 0xC190_0000, 0x4040_0000, 0x40A0_0000, 0x42F0_0000, 0,
        0xC000_0000, 0x40C0_0000, 0,
        0,
        0x3F80_0000, 0x3F00_0000, 0x3E80_0000, 0x3E00_0000, 0xC100_0000, 0xBF80_0000,
        2, 1, 3, 0, 4, 0,
        2, 44_100, 128, 960, 3, 4,
    ];

    fn golden_bytes() -> Vec<u8> {
        GOLDEN_WORDS
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect()
    }

    #[test]
    fn the_golden_bytes_decode_to_their_values() {
        let folder = TestFolder::new();
        std::fs::write(folder.state_file(), golden_bytes()).unwrap();
        let writer = StateWriter::open(&folder.state_file()).unwrap();

        assert_eq!(writer.read_params(), Ok(golden_params()));
        assert_eq!(writer.read_report(), golden_report());
    }

    #[test]
    fn the_values_encode_to_the_golden_bytes() {
        let folder = TestFolder::new();
        let writer = StateWriter::create(&folder.state_file(), &golden_params()).unwrap();
        let reader = MappedBlock::open(&folder.state_file()).unwrap();
        reader.block().write_report(&golden_report());
        drop((writer, reader));

        assert_eq!(std::fs::read(folder.state_file()).unwrap(), golden_bytes());
    }

    #[test]
    fn two_mappings_of_one_file_see_each_other() {
        let folder = TestFolder::new();
        let mut writer =
            StateWriter::create(&folder.state_file(), &ChainParams::default()).unwrap();
        let reader = MappedBlock::open(&folder.state_file()).unwrap();
        assert_eq!(reader.block().read_params(), Ok(ChainParams::default()));
        assert_eq!(writer.read_report(), HostSnapshot::default());

        writer.write_params(&golden_params()).unwrap();
        reader.block().write_report(&golden_report());

        assert_eq!(reader.block().read_params(), Ok(golden_params()));
        assert_eq!(writer.read_report(), golden_report());
    }

    #[test]
    fn a_reader_follows_the_writer_and_needs_no_right_to_write() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        assert!(matches!(
            StateReader::open(&path),
            Err(StateError::Open { .. })
        ));
        let mut writer = StateWriter::create(&path, &ChainParams::default()).unwrap();
        let writable = std::fs::metadata(&path).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&path, read_only).unwrap();

        let reader = StateReader::open(&path);
        // Windows doesn't delete a read-only file with the folder.
        std::fs::set_permissions(&path, writable).unwrap();
        let reader = reader.unwrap();
        assert_eq!(reader.read_params(), Ok(ChainParams::default()));
        writer.write_params(&golden_params()).unwrap();
        assert_eq!(reader.read_params(), Ok(golden_params()));

        writer.block().magic.store(0, RELAXED);
        let damaged = ReadError::Damaged(BlockDamage::WrongMagic);
        assert_eq!(reader.read_params(), Err(damaged));
    }

    #[test]
    fn a_new_writer_finishes_the_set_of_a_dead_one() {
        let folder = TestFolder::new();
        let dead_writer =
            StateWriter::create(&folder.state_file(), &ChainParams::default()).unwrap();
        dead_writer.block().begin_set();
        dead_writer.block().params.store(&golden_params());
        drop(dead_writer);

        let reader = MappedBlock::open(&folder.state_file()).unwrap();
        assert_eq!(reader.block().read_params(), Err(ReadError::HalfWritten));
        let mut writer = StateWriter::open(&folder.state_file()).unwrap();
        assert_eq!(writer.read_params(), Err(ReadError::HalfWritten));

        writer.write_params(&golden_params()).unwrap();
        assert_eq!(reader.block().read_params(), Ok(golden_params()));
    }

    #[test]
    fn a_set_with_a_value_out_of_range_is_not_written() {
        let folder = TestFolder::new();
        let bad = ChainParams { strength: 2.0, ..Default::default() };
        assert!(matches!(
            StateWriter::create(&folder.state_file(), &bad),
            Err(StateError::Param(_))
        ));
        assert!(!folder.state_file().exists());

        let mut writer = StateWriter::create(&folder.state_file(), &golden_params()).unwrap();
        assert!(writer.write_params(&bad).is_err());
        assert_eq!(writer.read_params(), Ok(golden_params()));
    }

    #[test]
    fn a_missing_file_is_not_created_by_opening_it() {
        let folder = TestFolder::new();
        for error in [
            StateWriter::open(&folder.state_file()).err(),
            MappedBlock::open(&folder.state_file()).err(),
        ] {
            let Some(StateError::Open { source, .. }) = error else {
                panic!("expected an open error, got {error:?}");
            };
            assert_eq!(source.kind(), io::ErrorKind::NotFound);
        }

        assert!(!folder.state_file().exists());
    }

    #[test]
    fn a_file_of_the_wrong_size_is_refused_and_can_be_repaired() {
        let folder = TestFolder::new();
        for file_bytes in [0, 1, BLOCK_BYTES - 1, BLOCK_BYTES + 1, 5_000] {
            let mut bytes = golden_bytes();
            bytes.resize(file_bytes, 0xFF);
            std::fs::write(folder.state_file(), bytes).unwrap();

            for error in [
                StateWriter::open(&folder.state_file()).err(),
                MappedBlock::open(&folder.state_file()).err(),
            ] {
                let Some(StateError::Damaged { source, .. }) = error else {
                    panic!("{file_bytes} bytes gave {error:?}");
                };
                assert_eq!(source, BlockDamage::WrongFileBytes(file_bytes as u64));
            }

            let repaired = StateWriter::create(&folder.state_file(), &golden_params()).unwrap();
            assert_eq!(repaired.read_params(), Ok(golden_params()));
            assert_eq!(repaired.read_report(), HostSnapshot::default());
        }
    }

    #[test]
    fn a_writer_refuses_a_damaged_file_and_create_repairs_it_in_place() {
        let folder = TestFolder::new();
        std::fs::write(folder.state_file(), [0xFF; BLOCK_BYTES]).unwrap();
        let reader = MappedBlock::open(&folder.state_file()).unwrap();
        assert_eq!(
            reader.block().read_params(),
            Err(ReadError::Damaged(BlockDamage::WrongMagic))
        );
        assert!(matches!(
            StateWriter::open(&folder.state_file()),
            Err(StateError::Damaged { source: BlockDamage::WrongMagic, .. })
        ));

        let writer = StateWriter::create(&folder.state_file(), &golden_params()).unwrap();
        assert_eq!(reader.block().read_params(), Ok(golden_params()));
        assert_eq!(writer.read_report(), HostSnapshot::default());
    }

    #[test]
    fn a_new_header_clears_what_a_host_wrote_behind_a_bad_one() {
        type HeaderDamage = (&'static str, fn(&Block));
        let damages: [HeaderDamage; 4] = [
            ("magic", |b| b.magic.store(0, RELAXED)),
            ("the old version", |b| b.layout_version.store(1, RELAXED)),
            ("a later version", |b| b.layout_version.store(9, RELAXED)),
            ("block bytes", |b| b.block_bytes.store(204, RELAXED)),
        ];
        for passthrough_reason in [
            PassthroughReason::WrongFormat,
            PassthroughReason::PanicCaught,
        ] {
            for (name, damage) in damages {
                println!("{name}, {passthrough_reason:?}");
                let folder = TestFolder::new();
                let path = folder.state_file();
                let writer = StateWriter::create(&path, &ChainParams::default()).unwrap();
                let report = HostSnapshot { passthrough_reason, ..golden_report() };
                writer.block().write_report(&report);
                damage(writer.block());

                StateWriter::create(&path, &golden_params()).unwrap();
                assert_eq!(writer.read_params(), Ok(golden_params()));
                assert_eq!(writer.read_report(), HostSnapshot::default());
            }
        }
    }

    #[test]
    fn junk_in_the_fields_of_the_host_stays_behind_a_good_header() {
        let folder = TestFolder::new();
        let mut bytes = golden_bytes();
        bytes[offset_of!(Block, host)..].fill(0xFF);
        std::fs::write(folder.state_file(), &bytes).unwrap();

        let writer = StateWriter::create(&folder.state_file(), &ChainParams::default()).unwrap();
        assert_eq!(writer.read_params(), Ok(ChainParams::default()));
        let report = writer.read_report();
        assert_eq!(report.host_status, HostStatus::NotRunning);
        assert_eq!(report.passthrough_reason, PassthroughReason::None);
        assert_eq!(report.gpu_status, GpuStatus::Off);
        drop(writer);

        let repaired = std::fs::read(folder.state_file()).unwrap();
        let host = offset_of!(Block, host)..;
        assert_eq!(repaired[host.clone()], bytes[host]);
    }

    #[test]
    fn a_second_repair_waits_and_keeps_what_the_host_wrote_after_the_first() {
        const LONGEST_WAIT: Duration = Duration::from_millis(250);
        let folder = TestFolder::new();
        let path = folder.state_file();
        let mut bytes = golden_bytes();
        bytes.push(0);
        std::fs::write(&path, &bytes).unwrap();
        let first = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        first.lock().unwrap();

        std::thread::scope(|scope| {
            let second = scope.spawn(|| {
                loop {
                    let start = Instant::now();
                    match StateWriter::create(&path, &golden_params()) {
                        Err(StateError::Open { source, .. })
                            if source.kind() == io::ErrorKind::WouldBlock =>
                        {
                            // A busy PC keeps us locked out for longer, and then callers try again.
                            assert!(start.elapsed() >= LONGEST_WAIT, "it gave up too early");
                        }
                        result => break result.unwrap(),
                    }
                }
            });
            (0..1_000).for_each(|_| std::thread::yield_now());
            let bytes_while_locked = file_bytes(&first).unwrap();

            first.set_len(BLOCK_BYTES as u64).unwrap();
            let host = MappedBlock::open(&path).unwrap();
            host.block().write_report(&golden_report());
            // A failed assert before this would leave the second one waiting forever.
            first.unlock().unwrap();
            assert_eq!(bytes_while_locked, bytes.len() as u64);
            assert_eq!(second.join().unwrap().read_report(), golden_report());
        });
    }

    #[test]
    fn a_program_that_never_lets_go_of_the_file_costs_the_set_and_not_the_window() {
        const LONGER_THAN_ANY_WAIT: Duration = Duration::from_secs(10);
        let folder = TestFolder::new();
        let path = folder.state_file();
        let mut writer = StateWriter::create(&path, &ChainParams::default()).unwrap();
        let stuck = File::options().read(true).write(true).open(&path).unwrap();
        stuck.lock().unwrap();

        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let written = writer.write_params(&golden_params());
                let created = StateWriter::create(&path, &golden_params()).map(drop);
                sender.send((written, created)).unwrap();
            });
            let results = receiver.recv_timeout(LONGER_THAN_ANY_WAIT);
            // A failed assert before this would leave the thread waiting forever.
            stuck.unlock().unwrap();
            let (written, created) = results.expect("it still waits");
            assert!(
                matches!(written, Err(StateError::Lock { .. })),
                "{written:?}"
            );
            assert!(created.is_err());
        });

        assert_eq!(writer.read_params(), Ok(ChainParams::default()));
        writer.write_params(&golden_params()).unwrap();
        assert_eq!(writer.read_params(), Ok(golden_params()));
    }

    #[test]
    fn a_set_is_refused_when_the_header_is_not_ours() {
        type HeaderDamage = (fn(&Block), BlockDamage);
        let damages: [HeaderDamage; 2] = [
            (|b| b.magic.store(0, RELAXED), BlockDamage::WrongMagic),
            (
                |b| b.layout_version.store(1, RELAXED),
                BlockDamage::WrongVersion(1),
            ),
        ];
        for (damage, expected) in damages {
            let folder = TestFolder::new();
            let path = folder.state_file();
            let mut writer = StateWriter::create(&path, &golden_params()).unwrap();
            damage(writer.block());
            let before = std::fs::read(&path).unwrap();

            let error = writer.write_params(&ChainParams::default());
            assert!(
                matches!(error, Err(StateError::Damaged { source, .. }) if source == expected),
                "{error:?}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), before);

            StateWriter::create(&path, &golden_params()).unwrap();
            writer.write_params(&ChainParams::default()).unwrap();
            assert_eq!(writer.read_params(), Ok(ChainParams::default()));
        }
    }

    #[test]
    fn two_writers_at_once_never_leave_a_mixed_set() {
        const WRITES: usize = 20_000;
        let folder = TestFolder::new();
        let path = folder.state_file();
        let sets = [ChainParams::default(), golden_params()];
        StateWriter::create(&path, &sets[0]).unwrap();
        let reader = MappedBlock::open(&path).unwrap();

        std::thread::scope(|scope| {
            let writers = sets.map(|params| {
                let mut writer = StateWriter::open(&path).unwrap();
                scope.spawn(move || {
                    for _ in 0..WRITES {
                        writer.write_params(&params).unwrap();
                    }
                })
            });

            while !writers.iter().all(|writer| writer.is_finished()) {
                match reader.block().read_params() {
                    Ok(params) => assert!(sets.contains(&params), "nobody wrote {params:?}"),
                    Err(error) => assert_eq!(error, ReadError::HalfWritten),
                }
            }
        });
    }

    const RELAXED: std::sync::atomic::Ordering = std::sync::atomic::Ordering::Relaxed;
}
