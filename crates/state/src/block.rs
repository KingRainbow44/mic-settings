use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use mic_settings_dsp::{ChainMeters, ChainParams, CompressorParams, EQ_BANDS, EqBand, ParamError};
use thiserror::Error;

use crate::report::{GpuStatus, HostSnapshot, HostStatus, PassthroughReason};

const MAGIC: u32 = u32::from_le_bytes(*b"MICS");
/// Raise it with every change of the layout.
const LAYOUT_VERSION: u32 = 2;
/// What a new file has until its writer gets to the header.
const NEW_FILE_VERSION: u32 = 0;
pub(crate) const BLOCK_BYTES: usize = size_of::<Block>();
/// A callback can't wait for the writer, so it gives up after these.
const READ_TRIES: usize = 4;

// The file is little endian and we store plain numbers.
const _: () = assert!(cfg!(target_endian = "little"));

/// The whole state file, as both processes map it.
#[cfg_attr(test, derive(Default))]
#[repr(C)]
pub(crate) struct Block {
    pub(crate) magic: AtomicU32,
    pub(crate) layout_version: AtomicU32,
    pub(crate) block_bytes: AtomicU32,
    /// Odd while the writer is in the middle of a set.
    pub(crate) sequence: AtomicU32,
    pub(crate) params: ParamCells,
    pub(crate) host: HostCells,
}

#[cfg_attr(test, derive(Default))]
#[repr(C)]
pub(crate) struct ParamCells {
    pub(crate) bypass: AtomicU32,
    pub(crate) remove_keyboard: AtomicU32,
    pub(crate) remove_mouse: AtomicU32,
    pub(crate) remove_hiss: AtomicU32,
    pub(crate) strength: AtomicU32,
    pub(crate) highpass_enabled: AtomicU32,
    pub(crate) highpass_hz: AtomicU32,
    pub(crate) eq_enabled: AtomicU32,
    pub(crate) eq: [EqCells; EQ_BANDS],
    pub(crate) compressor_enabled: AtomicU32,
    pub(crate) compressor: CompressorCells,
    pub(crate) limiter_ceiling_db: AtomicU32,
    pub(crate) output_gain_db: AtomicU32,
    pub(crate) gpu_enabled: AtomicU32,
}

#[cfg_attr(test, derive(Default))]
#[repr(C)]
pub(crate) struct EqCells {
    frequency_hz: AtomicU32,
    gain_db: AtomicU32,
    q: AtomicU32,
}

#[cfg_attr(test, derive(Default))]
#[repr(C)]
pub(crate) struct CompressorCells {
    threshold_db: AtomicU32,
    ratio: AtomicU32,
    attack_ms: AtomicU32,
    release_ms: AtomicU32,
    makeup_db: AtomicU32,
}

#[derive(Default)]
#[repr(C)]
pub(crate) struct HostCells {
    input_peak: AtomicU32,
    input_rms: AtomicU32,
    output_peak: AtomicU32,
    output_rms: AtomicU32,
    removed_db: AtomicU32,
    compressor_reduction_db: AtomicU32,
    frames_processed: AtomicU64,
    frame_cost_ns_last: AtomicU64,
    frame_cost_ns_max: AtomicU64,
    host_status: AtomicU32,
    host_sample_rate_hz: AtomicU32,
    host_block_samples: AtomicU32,
    latency_samples: AtomicU32,
    passthrough_reason: AtomicU32,
    gpu_status: AtomicU32,
}

/// What makes a state file unusable. There is no clamping.
#[derive(Debug, Clone, Copy, PartialEq, Error)]
pub enum BlockDamage {
    #[error("the state file has {0} bytes, not {BLOCK_BYTES}")]
    WrongFileBytes(u64),
    #[error("the state file doesn't start with MICS")]
    WrongMagic,
    #[error("the state file has layout version {0}, not {LAYOUT_VERSION}")]
    WrongVersion(u32),
    #[error("the state file says it has {0} bytes, not {BLOCK_BYTES}")]
    WrongBlockBytes(u32),
    #[error("{0} is neither on nor off")]
    NotASwitch(&'static str),
    #[error(transparent)]
    Param(#[from] ParamError),
}

#[derive(Debug, Clone, Copy, PartialEq, Error)]
pub enum ReadError {
    #[error("a set of parameters is only half written")]
    HalfWritten,
    #[error(transparent)]
    Damaged(#[from] BlockDamage),
}

impl Block {
    /// Makes the block a good one, whatever is in it now.
    pub(crate) fn initialize(&self, params: &ChainParams) {
        let odd_sequence = self.begin_set();
        self.params.store(params);
        // A host that stands still can't write its fields again, so a good header keeps them.
        if self.check_header().is_err() {
            self.clear_report();
        }
        // The header goes last, so whoever trusts it already sees the odd counter.
        self.magic.store(MAGIC, Ordering::Release);
        self.layout_version.store(LAYOUT_VERSION, Ordering::Release);
        self.block_bytes
            .store(BLOCK_BYTES as u32, Ordering::Release);
        self.end_set(odd_sequence);
    }

    /// Leaves a new file alone: it's still zero there, or the host filled it in already.
    pub(crate) fn clear_report(&self) {
        if self.layout_version.load(Ordering::Acquire) != NEW_FILE_VERSION {
            self.host.store(&HostSnapshot::default());
        }
    }

    pub(crate) fn write_params(&self, params: &ChainParams) {
        let odd_sequence = self.begin_set();
        self.params.store(params);
        self.end_set(odd_sequence);
    }

    /// Stays odd when a dead writer left it odd.
    pub(crate) fn begin_set(&self) -> u32 {
        let odd_sequence = self.sequence.load(Ordering::Relaxed) | 1;
        self.sequence.store(odd_sequence, Ordering::Relaxed);
        fence(Ordering::Release);

        odd_sequence
    }

    pub(crate) fn end_set(&self, odd_sequence: u32) {
        let even_sequence = odd_sequence.wrapping_add(1);
        self.sequence.store(even_sequence, Ordering::Release);
    }

    /// Never waits: a set that keeps changing is `HalfWritten` after a few tries.
    pub(crate) fn read_params(&self) -> Result<ChainParams, ReadError> {
        self.check_header()?;
        for _ in 0..READ_TRIES {
            let Some(sequence) = self.begin_read() else {
                continue;
            };
            let params = self.params.load();
            // Judged only now, a mixed set can look damaged.
            if self.is_unchanged_since(sequence) {
                let params = params?;
                params.check().map_err(BlockDamage::from)?;
                return Ok(params);
            }
        }

        Err(ReadError::HalfWritten)
    }

    fn begin_read(&self) -> Option<u32> {
        let sequence = self.sequence.load(Ordering::Acquire);
        sequence.is_multiple_of(2).then_some(sequence)
    }

    fn is_unchanged_since(&self, sequence: u32) -> bool {
        fence(Ordering::Acquire);
        self.sequence.load(Ordering::Relaxed) == sequence
    }

    pub(crate) fn check_header(&self) -> Result<(), BlockDamage> {
        if self.magic.load(Ordering::Acquire) != MAGIC {
            return Err(BlockDamage::WrongMagic);
        }
        let layout_version = self.layout_version.load(Ordering::Acquire);
        if layout_version != LAYOUT_VERSION {
            return Err(BlockDamage::WrongVersion(layout_version));
        }
        let block_bytes = self.block_bytes.load(Ordering::Acquire);
        if block_bytes as usize != BLOCK_BYTES {
            return Err(BlockDamage::WrongBlockBytes(block_bytes));
        }

        Ok(())
    }

    pub(crate) fn write_report(&self, report: &HostSnapshot) {
        if let Some(host) = self.writable_host() {
            host.store(report);
        }
    }

    pub(crate) fn write_status(&self, report: &HostSnapshot) {
        if let Some(host) = self.writable_host() {
            host.store_status(report);
        }
    }

    pub(crate) fn write_gpu_status(&self, gpu_status: GpuStatus) {
        if let Some(host) = self.writable_host() {
            store_number(&host.gpu_status, gpu_status as u32);
        }
    }

    pub(crate) fn write_panic_caught(&self) {
        if let Some(host) = self.writable_host() {
            host.store_meters(&ChainMeters::default());
            store_number(&host.host_status, HostStatus::Passthrough as u32);
            store_number(
                &host.passthrough_reason,
                PassthroughReason::PanicCaught as u32,
            );
        }
    }

    fn writable_host(&self) -> Option<&HostCells> {
        // Another version keeps something else at our offsets, maybe its parameters.
        let layout_version = self.layout_version.load(Ordering::Acquire);
        matches!(layout_version, NEW_FILE_VERSION | LAYOUT_VERSION).then_some(&self.host)
    }

    pub(crate) fn read_report(&self) -> HostSnapshot {
        self.host.load()
    }
}

impl ParamCells {
    pub(crate) fn store(&self, params: &ChainParams) {
        let ChainParams {
            bypass,
            remove_keyboard,
            remove_mouse,
            remove_hiss,
            strength,
            highpass_enabled,
            highpass_hz,
            eq_enabled,
            eq,
            compressor_enabled,
            compressor,
            limiter_ceiling_db,
            output_gain_db,
            gpu_enabled,
        } = *params;
        store_switch(&self.bypass, bypass);
        store_switch(&self.remove_keyboard, remove_keyboard);
        store_switch(&self.remove_mouse, remove_mouse);
        store_switch(&self.remove_hiss, remove_hiss);
        store_float(&self.strength, strength);
        store_switch(&self.highpass_enabled, highpass_enabled);
        store_float(&self.highpass_hz, highpass_hz);
        store_switch(&self.eq_enabled, eq_enabled);
        for (cells, band) in self.eq.iter().zip(&eq) {
            store_float(&cells.frequency_hz, band.frequency_hz);
            store_float(&cells.gain_db, band.gain_db);
            store_float(&cells.q, band.q);
        }

        store_switch(&self.compressor_enabled, compressor_enabled);
        store_float(&self.compressor.threshold_db, compressor.threshold_db);
        store_float(&self.compressor.ratio, compressor.ratio);
        store_float(&self.compressor.attack_ms, compressor.attack_ms);
        store_float(&self.compressor.release_ms, compressor.release_ms);
        store_float(&self.compressor.makeup_db, compressor.makeup_db);
        store_float(&self.limiter_ceiling_db, limiter_ceiling_db);
        store_float(&self.output_gain_db, output_gain_db);
        store_switch(&self.gpu_enabled, gpu_enabled);
    }

    fn load(&self) -> Result<ChainParams, BlockDamage> {
        Ok(ChainParams {
            bypass: load_switch(&self.bypass, "bypass")?,
            remove_keyboard: load_switch(&self.remove_keyboard, "remove_keyboard")?,
            remove_mouse: load_switch(&self.remove_mouse, "remove_mouse")?,
            remove_hiss: load_switch(&self.remove_hiss, "remove_hiss")?,
            strength: load_float(&self.strength),
            highpass_enabled: load_switch(&self.highpass_enabled, "highpass_enabled")?,
            highpass_hz: load_float(&self.highpass_hz),
            eq_enabled: load_switch(&self.eq_enabled, "eq_enabled")?,
            eq: self.eq.each_ref().map(|cells| EqBand {
                frequency_hz: load_float(&cells.frequency_hz),
                gain_db: load_float(&cells.gain_db),
                q: load_float(&cells.q),
            }),
            compressor_enabled: load_switch(&self.compressor_enabled, "compressor_enabled")?,
            compressor: CompressorParams {
                threshold_db: load_float(&self.compressor.threshold_db),
                ratio: load_float(&self.compressor.ratio),
                attack_ms: load_float(&self.compressor.attack_ms),
                release_ms: load_float(&self.compressor.release_ms),
                makeup_db: load_float(&self.compressor.makeup_db),
            },
            limiter_ceiling_db: load_float(&self.limiter_ceiling_db),
            output_gain_db: load_float(&self.output_gain_db),
            gpu_enabled: load_switch(&self.gpu_enabled, "gpu_enabled")?,
        })
    }
}

impl HostCells {
    fn store(&self, report: &HostSnapshot) {
        self.store_meters(&report.meters);
        store_long(&self.frames_processed, report.frames_processed);
        store_long(&self.frame_cost_ns_last, report.frame_cost_ns_last);
        store_long(&self.frame_cost_ns_max, report.frame_cost_ns_max);
        self.store_status(report);
        store_number(&self.gpu_status, report.gpu_status as u32);
    }

    /// Leaves out the GPU, another thread writes that one.
    pub(crate) fn store_status(&self, report: &HostSnapshot) {
        store_number(&self.host_status, report.host_status as u32);
        store_number(&self.host_sample_rate_hz, report.host_sample_rate_hz);
        store_number(&self.host_block_samples, report.host_block_samples);
        store_number(&self.latency_samples, report.latency_samples);
        store_number(&self.passthrough_reason, report.passthrough_reason as u32);
    }

    fn store_meters(&self, meters: &ChainMeters) {
        store_float(&self.input_peak, meters.input_peak);
        store_float(&self.input_rms, meters.input_rms);
        store_float(&self.output_peak, meters.output_peak);
        store_float(&self.output_rms, meters.output_rms);
        store_float(&self.removed_db, meters.removed_db);
        store_float(
            &self.compressor_reduction_db,
            meters.compressor_reduction_db,
        );
    }

    pub(crate) fn load(&self) -> HostSnapshot {
        HostSnapshot {
            meters: ChainMeters {
                input_peak: load_float(&self.input_peak),
                input_rms: load_float(&self.input_rms),
                output_peak: load_float(&self.output_peak),
                output_rms: load_float(&self.output_rms),
                removed_db: load_float(&self.removed_db),
                compressor_reduction_db: load_float(&self.compressor_reduction_db),
            },
            frames_processed: self.frames_processed.load(Ordering::Relaxed),
            frame_cost_ns_last: self.frame_cost_ns_last.load(Ordering::Relaxed),
            frame_cost_ns_max: self.frame_cost_ns_max.load(Ordering::Relaxed),
            host_status: HostStatus::from_number(load_number(&self.host_status)),
            host_sample_rate_hz: load_number(&self.host_sample_rate_hz),
            host_block_samples: load_number(&self.host_block_samples),
            latency_samples: load_number(&self.latency_samples),
            passthrough_reason: PassthroughReason::from_number(load_number(
                &self.passthrough_reason,
            )),
            gpu_status: GpuStatus::from_number(load_number(&self.gpu_status)),
        }
    }
}

fn store_number(cell: &AtomicU32, value: u32) {
    cell.store(value, Ordering::Relaxed);
}

fn load_number(cell: &AtomicU32) -> u32 {
    cell.load(Ordering::Relaxed)
}

fn store_long(cell: &AtomicU64, value: u64) {
    cell.store(value, Ordering::Relaxed);
}

fn store_float(cell: &AtomicU32, value: f32) {
    store_number(cell, value.to_bits());
}

fn load_float(cell: &AtomicU32) -> f32 {
    f32::from_bits(load_number(cell))
}

fn store_switch(cell: &AtomicU32, is_on: bool) {
    store_number(cell, u32::from(is_on));
}

fn load_switch(cell: &AtomicU32, name: &'static str) -> Result<bool, BlockDamage> {
    match load_number(cell) {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(BlockDamage::NotASwitch(name)),
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use mic_settings_dsp::ParamField;

    use super::*;

    /// Two sets in a row differ in every field, so a mix of them shows.
    fn numbered_params(number: u32) -> ChainParams {
        let is_odd = number % 2 == 1;
        let part = (number % 1_000) as f32 / 1_000.0;
        let band = EqBand {
            frequency_hz: 20.0 + part * 1_000.0,
            gain_db: part,
            q: 0.1 + part,
        };

        ChainParams {
            bypass: is_odd,
            remove_keyboard: is_odd,
            remove_mouse: is_odd,
            remove_hiss: is_odd,
            strength: part,
            highpass_enabled: is_odd,
            highpass_hz: 20.0 + part,
            eq_enabled: is_odd,
            eq: [band; EQ_BANDS],
            compressor_enabled: is_odd,
            compressor: CompressorParams {
                threshold_db: -part,
                ratio: 1.0 + part,
                attack_ms: 0.1 + part,
                release_ms: 10.0 + part,
                makeup_db: part,
            },
            limiter_ceiling_db: -part,
            output_gain_db: part,
            gpu_enabled: is_odd,
        }
    }

    fn good_block(params: &ChainParams) -> Block {
        let block = Block::default();
        block.initialize(params);

        block
    }

    #[test]
    fn every_field_stays_at_its_offset() {
        fn bytes_of<Field>(_: impl Fn(&Block) -> &Field) -> usize {
            size_of::<Field>()
        }
        macro_rules! place {
            ($($field:tt)+) => {
                (stringify!($($field)+), offset_of!(Block, $($field)+), bytes_of(|b| &b.$($field)+))
            };
        }

        let places = [
            place!(magic),
            place!(layout_version),
            place!(block_bytes),
            place!(sequence),
            place!(params.bypass),
            place!(params.remove_keyboard),
            place!(params.remove_mouse),
            place!(params.remove_hiss),
            place!(params.strength),
            place!(params.highpass_enabled),
            place!(params.highpass_hz),
            place!(params.eq_enabled),
            place!(params.eq),
            place!(params.compressor_enabled),
            place!(params.compressor.threshold_db),
            place!(params.compressor.ratio),
            place!(params.compressor.attack_ms),
            place!(params.compressor.release_ms),
            place!(params.compressor.makeup_db),
            place!(params.limiter_ceiling_db),
            place!(params.output_gain_db),
            place!(params.gpu_enabled),
            place!(host.input_peak),
            place!(host.input_rms),
            place!(host.output_peak),
            place!(host.output_rms),
            place!(host.removed_db),
            place!(host.compressor_reduction_db),
            place!(host.frames_processed),
            place!(host.frame_cost_ns_last),
            place!(host.frame_cost_ns_max),
            place!(host.host_status),
            place!(host.host_sample_rate_hz),
            place!(host.host_block_samples),
            place!(host.latency_samples),
            place!(host.passthrough_reason),
            place!(host.gpu_status),
        ];
        let expected = [
            (0, 4),
            (4, 4),
            (8, 4),
            (12, 4),
            (16, 4),
            (20, 4),
            (24, 4),
            (28, 4),
            (32, 4),
            (36, 4),
            (40, 4),
            (44, 4),
            (48, 48),
            (96, 4),
            (100, 4),
            (104, 4),
            (108, 4),
            (112, 4),
            (116, 4),
            (120, 4),
            (124, 4),
            (128, 4),
            (136, 4),
            (140, 4),
            (144, 4),
            (148, 4),
            (152, 4),
            (156, 4),
            (160, 8),
            (168, 8),
            (176, 8),
            (184, 4),
            (188, 4),
            (192, 4),
            (196, 4),
            (200, 4),
            (204, 4),
        ];
        for ((name, offset, bytes), expected) in places.into_iter().zip(expected) {
            assert_eq!((offset, bytes), expected, "{name}");
        }

        assert_eq!(places.len(), expected.len());
        assert_eq!(offset_of!(EqCells, frequency_hz), 0);
        assert_eq!(offset_of!(EqCells, gain_db), 4);
        assert_eq!(offset_of!(EqCells, q), 8);
        assert_eq!((size_of::<EqCells>(), BLOCK_BYTES), (12, 208));
    }

    #[test]
    fn a_reader_in_the_middle_of_a_set_never_sees_a_mix() {
        let (old, new) = (numbered_params(1), numbered_params(2));
        let block = good_block(&old);
        assert_eq!(block.read_params(), Ok(old));

        let odd = block.begin_set();
        assert_eq!(block.read_params(), Err(ReadError::HalfWritten));
        block.params.store(&new);
        assert_eq!(block.read_params(), Err(ReadError::HalfWritten));
        block.end_set(odd);

        assert_eq!(block.read_params(), Ok(new));
    }

    #[test]
    fn a_set_that_changes_under_a_reader_is_noticed() {
        let block = good_block(&numbered_params(1));

        let sequence = block.begin_read().unwrap();
        assert!(block.is_unchanged_since(sequence));
        let odd = block.begin_set();
        assert!(!block.is_unchanged_since(sequence));
        block.end_set(odd);
        assert!(!block.is_unchanged_since(sequence));
    }

    #[test]
    fn a_new_writer_takes_over_a_counter_that_was_left_odd() {
        let block = good_block(&numbered_params(1));
        let before = block.begin_read().unwrap();
        block.begin_set();
        block.write_params(&numbered_params(2));

        assert_eq!(block.read_params(), Ok(numbered_params(2)));
        assert!(!block.is_unchanged_since(before));
    }

    #[test]
    fn the_counter_survives_its_wrap() {
        let block = good_block(&numbered_params(1));
        block.sequence.store(u32::MAX - 1, Ordering::Relaxed);
        block.write_params(&numbered_params(2));

        assert_eq!(block.sequence.load(Ordering::Relaxed), 0);
        assert_eq!(block.read_params(), Ok(numbered_params(2)));
    }

    #[test]
    fn a_busy_writer_never_gives_a_reader_a_mixed_set() {
        const WRITES: u32 = 200_000;
        let block = good_block(&numbered_params(0));

        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                for number in 1..=WRITES {
                    block.write_params(&numbered_params(number));
                }
            });

            while !writer.is_finished() {
                match block.read_params() {
                    Ok(params) => {
                        let part = (params.strength * 1_000.0).round() as u32;
                        assert_eq!(params, numbered_params(part));
                    }
                    Err(error) => assert_eq!(error, ReadError::HalfWritten),
                }
            }
        });

        assert_eq!(block.read_params(), Ok(numbered_params(WRITES)));
    }

    #[test]
    fn every_kind_of_damage_is_named() {
        type Damage = fn(&Block);
        let cases: [(Damage, BlockDamage); 6] = [
            (
                |b| b.magic.store(0, Ordering::Relaxed),
                BlockDamage::WrongMagic,
            ),
            (
                |b| b.layout_version.store(1, Ordering::Relaxed),
                BlockDamage::WrongVersion(1),
            ),
            (
                |b| b.block_bytes.store(204, Ordering::Relaxed),
                BlockDamage::WrongBlockBytes(204),
            ),
            (
                |b| b.params.gpu_enabled.store(2, Ordering::Relaxed),
                BlockDamage::NotASwitch("gpu_enabled"),
            ),
            (
                |b| store_float(&b.params.strength, 1.5),
                BlockDamage::Param(ParamError::OutOfRange {
                    field: ParamField::Strength,
                    value: 1.5,
                    min: 0.0,
                    max: 1.0,
                }),
            ),
            (
                |b| store_float(&b.params.eq[3].q, f32::NAN),
                BlockDamage::Param(ParamError::NotFinite(ParamField::EqQ(3))),
            ),
        ];
        for (damage, expected) in cases {
            let block = good_block(&ChainParams::default());
            damage(&block);
            assert_eq!(block.read_params(), Err(ReadError::Damaged(expected)));

            block.initialize(&ChainParams::default());
            assert_eq!(block.read_params(), Ok(ChainParams::default()));
        }
    }

    #[test]
    fn a_wrong_header_counts_even_when_the_counter_is_odd() {
        let block = Block::default();
        block.sequence.store(u32::MAX, Ordering::Relaxed);

        let expected = ReadError::Damaged(BlockDamage::WrongMagic);
        assert_eq!(block.read_params(), Err(expected));
    }

    #[test]
    fn a_report_is_never_written_into_another_layout() {
        let block = good_block(&ChainParams::default());
        block
            .layout_version
            .store(LAYOUT_VERSION + 1, Ordering::Relaxed);
        block.write_report(&HostSnapshot { frames_processed: 7, ..Default::default() });
        block.write_gpu_status(GpuStatus::Active);
        block.write_panic_caught();

        assert_eq!(block.read_report(), HostSnapshot::default());
    }
}
