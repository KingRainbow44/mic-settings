use std::path::Path;
use std::time::{Duration, Instant};

use mic_settings_dsp::{Chain, ChainMeters, ChainParams, FRAME_SAMPLES, SAMPLE_RATE_HZ};

use crate::block::ReadError;
use crate::live_source::{HostReport, LiveSource, StateSlot};
use crate::report::{GpuStatus, HostSnapshot, HostStatus, PassthroughReason};

/// Longer than the window waits between two looks, so it misses no clip.
const PEAK_HOLD_FRAMES: usize = 10;

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<Engine>();
};

/// What both hosts call: the chain, driven by the state file.
pub struct Engine {
    chain: Chain,
    source: LiveSource,
    /// The set we keep while the file holds a half written one.
    last_good: Option<ChainParams>,
    report: HostSnapshot,
    samples_processed: u64,
    is_at_stream_start: bool,
    /// The time spent so far on the frame of input that isn't whole yet.
    open_frame_cost: Duration,
    chain_is_fed: bool,
    /// How long a chain that starts again is fed before we hear it.
    warmup_samples: u32,
    /// 0 is all passthrough, `FRAME_SAMPLES` is all chain.
    chain_mix_samples: usize,
    /// After a restart the frames of the chain don't start where ours do.
    chain_frame_samples: usize,
    /// The input and output peaks of the last whole frames of the chain, newest first.
    recent_peaks: [(f32, f32); PEAK_HOLD_FRAMES],
}

impl Engine {
    /// Not for the audio thread, it opens and maps the file. A missing file stays missing.
    pub fn open(chain: Chain, path: &Path) -> Self {
        let mut engine = Self {
            chain,
            source: LiveSource::open(path),
            last_good: None,
            report: HostSnapshot::default(),
            samples_processed: 0,
            is_at_stream_start: true,
            open_frame_cost: Duration::ZERO,
            chain_is_fed: false,
            warmup_samples: 0,
            chain_mix_samples: 0,
            chain_frame_samples: 0,
            recent_peaks: Default::default(),
        };
        engine.read_state();
        engine.send_report();

        engine
    }

    /// Any other rate than the one of the chain is a wrong format, and that is passthrough.
    pub fn set_host_sample_rate_hz(&mut self, host_sample_rate_hz: u32) {
        self.report.host_sample_rate_hz = host_sample_rate_hz;
        self.read_state();
        self.send_report();
    }

    /// For the audio thread. `input` and `output` are equally long, and any length works.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        self.process_timed(input, output, Instant::now);
    }

    fn process_timed(
        &mut self,
        input: &[f32],
        output: &mut [f32],
        mut now: impl FnMut() -> Instant,
    ) {
        let mut counted_to = now();
        let host_block_samples = input.len();
        let block_samples = host_block_samples.min(output.len());
        let (output, output_rest) = output.split_at_mut(block_samples);
        output_rest.fill(0.0);

        if self.source.take_offer() {
            self.last_good = None;
        }
        self.read_state();
        if self.is_at_stream_start {
            // Nobody heard anything yet, so there is nothing to fade from.
            self.chain_is_fed = self.wants_chain();
            self.chain_mix_samples = if self.chain_is_fed { FRAME_SAMPLES } else { 0 };
            self.is_at_stream_start = block_samples == 0;
        }

        let (mut input, mut output) = (&input[..block_samples], output);
        while !input.is_empty() {
            let into_frame_samples = (self.samples_processed % FRAME_SAMPLES as u64) as usize;
            let part_samples = input.len().min(FRAME_SAMPLES - into_frame_samples);
            let (input_part, input_rest) = input.split_at(part_samples);
            let (output_part, output_rest) = output.split_at_mut(part_samples);
            self.process_part(input_part, output_part);
            self.samples_processed += part_samples as u64;
            (input, output) = (input_rest, output_rest);

            if into_frame_samples + part_samples == FRAME_SAMPLES {
                let frame_end = now();
                self.open_frame_cost += frame_end - counted_to;
                counted_to = frame_end;
                self.close_frame_cost();
            }
        }

        self.report.meters = if self.wants_chain() && self.chain_is_fed {
            self.held_meters()
        } else {
            Default::default()
        };
        self.report.frames_processed = self.samples_processed / FRAME_SAMPLES as u64;
        self.report.host_block_samples = host_block_samples as u32;
        self.send_report();
        // The report is already out, so what it cost goes to the next frame.
        self.open_frame_cost += now() - counted_to;
    }

    /// For the audio thread, between two streams: forgets the sound it holds. Nothing else changes.
    pub fn reset(&mut self) {
        self.restart_chain();
        self.warmup_samples = 0;
        self.is_at_stream_start = true;
        self.report.meters = Default::default();
        self.send_report();
    }

    fn restart_chain(&mut self) {
        self.chain.reset();
        self.chain_frame_samples = 0;
        self.recent_peaks = Default::default();
    }

    fn close_frame_cost(&mut self) {
        let cost = std::mem::take(&mut self.open_frame_cost);
        let cost_ns = u64::try_from(cost.as_nanos()).unwrap_or(u64::MAX);
        self.report.frame_cost_ns_last = cost_ns;
        self.report.frame_cost_ns_max = self.report.frame_cost_ns_max.max(cost_ns);
    }

    /// The delay of the chain, which can grow once. In passthrough the sound has none.
    pub fn latency_samples(&self) -> u32 {
        self.chain.latency_samples()
    }

    pub fn passthrough_reason(&self) -> PassthroughReason {
        if self.source.is_panic_caught() {
            PassthroughReason::PanicCaught
        } else {
            self.report.passthrough_reason
        }
    }

    pub fn report(&self) -> HostReport {
        self.source.report()
    }

    pub fn state_slot(&self) -> StateSlot {
        self.source.state_slot()
    }

    fn wants_chain(&self) -> bool {
        self.passthrough_reason() == PassthroughReason::None
    }

    fn read_params(&self) -> Result<ChainParams, PassthroughReason> {
        let damaged = PassthroughReason::StateFileDamaged;
        match self.source.current() {
            Ok(mapped) => match mapped.block().read_params() {
                Err(ReadError::HalfWritten) => self.last_good.ok_or(damaged),
                read => read.map_err(|_| damaged),
            },
            Err(reason) => Err(*reason),
        }
    }

    fn read_state(&mut self) {
        let mut reason = match self.read_params() {
            Ok(params) => {
                self.last_good = Some(params);
                self.chain.set_params(&params);
                PassthroughReason::None
            }
            Err(reason) => reason,
        };
        if !matches!(self.report.host_sample_rate_hz, 0 | SAMPLE_RATE_HZ) {
            reason = PassthroughReason::WrongFormat;
        }

        self.report.passthrough_reason = reason;
    }

    fn process_part(&mut self, input: &[f32], output: &mut [f32]) {
        let wants_chain = self.wants_chain();
        if !wants_chain && self.chain_mix_samples == 0 {
            self.chain_is_fed = false;
            output.copy_from_slice(input);
            return;
        }

        if !self.chain_is_fed {
            self.chain_is_fed = true;
            self.restart_chain();
            // Until its delay is over the chain only gives silence, so we keep the input.
            self.warmup_samples = self.chain.latency_samples();
        }
        let old_latency_samples = self.chain.latency_samples();
        self.chain.process(input, output);
        if self.warmup_samples > 0 {
            self.warmup_samples += self.chain.latency_samples() - old_latency_samples;
        }
        self.keep_peaks(input.len());

        for (input, output) in input.iter().zip(output) {
            if self.warmup_samples > 0 {
                self.warmup_samples -= 1;
            } else if wants_chain {
                self.chain_mix_samples = FRAME_SAMPLES.min(self.chain_mix_samples + 1);
            } else {
                self.chain_mix_samples = self.chain_mix_samples.saturating_sub(1);
            }

            *output = match self.chain_mix_samples {
                0 => *input,
                FRAME_SAMPLES => *output,
                mix_samples => {
                    let chain_mix = mix_samples as f32 / FRAME_SAMPLES as f32;
                    input + (*output - input) * chain_mix
                }
            };
        }
    }

    /// A part is never longer than a frame, so it ends one frame of the chain at most.
    fn keep_peaks(&mut self, part_samples: usize) {
        self.chain_frame_samples += part_samples;
        if self.chain_frame_samples >= FRAME_SAMPLES {
            self.chain_frame_samples -= FRAME_SAMPLES;
            let meters = self.chain.meters();
            self.recent_peaks.rotate_right(1);
            self.recent_peaks[0] = (meters.input_peak, meters.output_peak);
        }
    }

    fn held_meters(&self) -> ChainMeters {
        let mut meters = self.chain.meters();
        for (input_peak, output_peak) in self.recent_peaks {
            meters.input_peak = meters.input_peak.max(input_peak);
            meters.output_peak = meters.output_peak.max(output_peak);
        }

        meters
    }

    fn send_report(&mut self) {
        self.report.latency_samples = self.latency_samples();
        self.report.host_status = if self.wants_chain() {
            HostStatus::Running
        } else {
            HostStatus::Passthrough
        };
        self.write_report();
    }

    fn write_report(&mut self) {
        self.report.passthrough_reason = self.passthrough_reason();
        self.report.gpu_status = self.source.gpu_status();
        self.source.write_status(&self.report);
        if let Ok(mapped) = self.source.current() {
            mapped.block().write_report(&self.report);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Nobody asks the GPU for anything once the chain and its remover are gone.
        self.report().set_gpu_status(GpuStatus::Off);
        self.report.host_status = HostStatus::NotRunning;
        self.report.meters = Default::default();
        self.write_report();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::f32::consts::TAU;
    use std::panic::AssertUnwindSafe;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::sync::{Arc, Mutex};

    use mic_settings_dsp::{MAX_BLOCK_SAMPLES, NullRemover, Remover, RemoverControls};

    use super::*;
    use crate::allocation_count::allocator_calls;
    use crate::block::{BLOCK_BYTES, Block};
    use crate::state_file::{MappedBlock, StateWriter};
    use crate::test_folder::TestFolder;

    const BLOCKS: [usize; 6] = [1, 479, 480, 481, MAX_BLOCK_SAMPLES, 10_000];

    struct LateRemover(VecDeque<f32>);

    impl LateRemover {
        fn boxed(latency_samples: usize) -> Box<dyn Remover> {
            // One more than it holds, or the first push grows it inside the callback.
            let mut line = VecDeque::with_capacity(latency_samples + 1);
            line.resize(latency_samples, 0.0);

            Box::new(Self(line))
        }
    }

    impl Remover for LateRemover {
        fn latency_samples(&self) -> u32 {
            self.0.len() as u32
        }

        fn process_frame(&mut self, frame: &mut [f32; FRAME_SAMPLES], _: &RemoverControls) {
            for sample in frame {
                self.0.push_back(*sample);
                *sample = self.0.pop_front().unwrap();
            }
        }

        fn reset(&mut self) {
            self.0.iter_mut().for_each(|sample| *sample = 0.0);
        }
    }

    fn null_chain() -> Chain {
        Chain::new(Box::new(NullRemover))
    }

    /// With these the chain is only a delay.
    fn stages_off() -> ChainParams {
        ChainParams { highpass_enabled: false, ..Default::default() }
    }

    fn noise(samples: usize) -> Vec<f32> {
        let mut state = 0x1234_5678_u32;
        let next = |_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            0.5 * (state as f32 / u32::MAX as f32 - 0.5)
        };

        (0..samples).map(next).collect()
    }

    /// Noise with the samples that any arithmetic would change.
    fn awkward_noise(samples: usize) -> Vec<f32> {
        let odd_ones = [f32::NAN, f32::INFINITY, -0.0, f32::from_bits(1), f32::MAX];
        let mut input = noise(samples);
        for (sample, odd_one) in input.iter_mut().step_by(97).zip(odd_ones.iter().cycle()) {
            *sample = *odd_one;
        }

        input
    }

    fn run(engine: &mut Engine, input: &[f32], block_samples: usize) -> Vec<f32> {
        let mut output = vec![9.0; input.len()];
        for (input, output) in input
            .chunks(block_samples)
            .zip(output.chunks_mut(block_samples))
        {
            engine.process(input, output);
        }

        output
    }

    fn delayed(input: &[f32], delay_samples: usize) -> Vec<f32> {
        let mut output = vec![0.0; delay_samples];
        output.extend(input);
        output.truncate(input.len());

        output
    }

    fn bits(samples: &[f32]) -> Vec<u32> {
        samples.iter().map(|sample| sample.to_bits()).collect()
    }

    #[track_caller]
    fn assert_close(output: &[f32], expected: &[f32]) {
        assert_eq!(output.len(), expected.len());
        for (index, (sample, expected)) in output.iter().zip(expected).enumerate() {
            assert!(
                (sample - expected).abs() < 1.0e-6,
                "sample {index}: {sample} instead of {expected}"
            );
        }
    }

    type BlockDamage = (&'static str, fn(&Block));
    type FileDamage = (&'static str, fn(&mut Vec<u8>));

    /// The ones that leave the size alone also work on a mapped file.
    const CONTENT_DAMAGE: [FileDamage; 7] = [
        ("magic", |bytes| bytes[0] = b'X'),
        ("the old version", |bytes| bytes[4] = 1),
        ("a later version", |bytes| bytes[4] = 9),
        ("block bytes", |bytes| bytes[8] = 9),
        ("a switch", |bytes| bytes[16] = 2),
        ("a value out of range", |bytes| {
            bytes[32..36].copy_from_slice(&1.5_f32.to_le_bytes());
        }),
        ("a value that is not finite", |bytes| {
            bytes[32..36].copy_from_slice(&f32::NAN.to_le_bytes());
        }),
    ];
    const SIZE_DAMAGE: [FileDamage; 3] = [
        ("an empty file", |bytes| bytes.clear()),
        ("a short file", |bytes| bytes.truncate(BLOCK_BYTES - 1)),
        ("a long file", |bytes| bytes.push(0)),
    ];

    fn good_file(folder: &TestFolder, params: &ChainParams) -> PathBuf {
        let path = folder.state_file();
        drop(StateWriter::create(&path, params).unwrap());

        path
    }

    #[track_caller]
    fn assert_plain_passthrough(engine: &mut Engine, reason: PassthroughReason) {
        for block_samples in BLOCKS {
            let input = awkward_noise(12_000);
            let output = run(engine, &input, block_samples);
            assert!(bits(&output) == bits(&input), "block of {block_samples}");
        }

        assert_eq!(
            engine.latency_samples(),
            engine.chain.latency_samples(),
            "the delay never changes"
        );
        assert_eq!(engine.passthrough_reason(), reason);
        assert_eq!(engine.report.host_status, HostStatus::Passthrough);
        assert_eq!(engine.report.meters, ChainMeters::default());
        assert!(engine.report.frames_processed > 0);
    }

    #[test]
    fn a_missing_file_gives_passthrough_and_is_not_created() {
        let folder = TestFolder::new();
        let mut engine = Engine::open(null_chain(), &folder.state_file());

        assert_plain_passthrough(&mut engine, PassthroughReason::StateFileMissing);
        assert!(!folder.state_file().exists());
    }

    #[test]
    fn a_damaged_state_file_gives_passthrough() {
        for (name, damage) in CONTENT_DAMAGE.iter().chain(&SIZE_DAMAGE) {
            println!("{name}");
            let folder = TestFolder::new();
            let path = good_file(&folder, &stages_off());
            let mut bytes = std::fs::read(&path).unwrap();
            damage(&mut bytes);
            std::fs::write(&path, bytes).unwrap();

            let mut engine = Engine::open(null_chain(), &path);
            assert_plain_passthrough(&mut engine, PassthroughReason::StateFileDamaged);
        }
    }

    #[test]
    fn a_folder_in_place_of_the_file_gives_passthrough() {
        let folder = TestFolder::new();
        let mut engine = Engine::open(null_chain(), folder.path());

        assert_plain_passthrough(&mut engine, PassthroughReason::StateFileDamaged);
    }

    #[test]
    fn a_half_written_set_with_nothing_before_it_gives_passthrough() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[12] = 3;
        std::fs::write(&path, bytes).unwrap();

        let mut engine = Engine::open(null_chain(), &path);
        assert_plain_passthrough(&mut engine, PassthroughReason::StateFileDamaged);
    }

    #[test]
    fn a_wrong_sample_rate_gives_passthrough() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        engine.set_host_sample_rate_hz(44_100);

        assert_plain_passthrough(&mut engine, PassthroughReason::WrongFormat);
        let report = writer.read_report();
        assert_eq!(report.passthrough_reason, PassthroughReason::WrongFormat);
        assert_eq!(report.host_sample_rate_hz, 44_100);
        assert_eq!(report.latency_samples, 480);

        let mut engine = Engine::open(null_chain(), &path);
        engine.set_host_sample_rate_hz(SAMPLE_RATE_HZ);
        assert_eq!(engine.latency_samples(), 480);
        let input = noise(5_000);
        assert_close(&run(&mut engine, &input, 100), &delayed(&input, 480));
    }

    #[test]
    fn the_reported_delay_equals_the_impulse_delay() {
        const IMPULSE_AT: usize = 700;
        let mut impulse = vec![0.0; 12_000];
        impulse[IMPULSE_AT] = 0.5;

        for remover_samples in [0, 240, 480] {
            for block_samples in BLOCKS {
                let folder = TestFolder::new();
                let path = good_file(&folder, &ChainParams::default());
                let chain = Chain::new(LateRemover::boxed(remover_samples));
                let mut engine = Engine::open(chain, &path);
                let output = run(&mut engine, &impulse, block_samples);

                let loudest = (0..output.len())
                    .max_by(|a, b| output[*a].abs().total_cmp(&output[*b].abs()))
                    .unwrap();
                assert_eq!(
                    loudest - IMPULSE_AT,
                    engine.latency_samples() as usize,
                    "blocks of {block_samples}, remover of {remover_samples}"
                );
                assert_eq!(
                    engine.latency_samples() as usize,
                    FRAME_SAMPLES + remover_samples
                );
            }
        }
    }

    #[test]
    fn a_chain_without_a_queue_reports_its_new_delay_once_it_gets_one() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let chain = Chain::without_queue(LateRemover::boxed(960));
        let mut engine = Engine::open(chain, &path);
        let input = noise(9_600);

        assert_close(&run(&mut engine, &input, 480), &delayed(&input, 960));
        assert_eq!(engine.latency_samples(), 960);
        assert_eq!(writer.read_report().latency_samples, 960);

        engine.process(&input[..128], &mut [0.0; 128]);
        assert_eq!(engine.latency_samples(), 1_440);
        assert_eq!(writer.read_report().latency_samples, 1_440);
        engine.reset();
        assert_close(&run(&mut engine, &input, 128), &delayed(&input, 1_440));
    }

    #[test]
    fn a_chain_that_gets_its_queue_while_it_fills_up_leaves_no_gap() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        writer.block().magic.store(0, RELAXED);
        let chain = Chain::without_queue(LateRemover::boxed(960));
        let mut engine = Engine::open(chain, &path);
        run(&mut engine, &[0.4; 1_280], 128);
        assert_eq!(engine.latency_samples(), 960);

        writer.block().initialize(&stages_off());
        assert_close(&run(&mut engine, &[0.4; 6_400], 128), &[0.4; 6_400]);
        assert_eq!(engine.latency_samples(), 1_440);
    }

    #[test]
    fn every_block_size_gives_the_same_sound() {
        let input = noise(30_000);
        for block_samples in BLOCKS {
            let folder = TestFolder::new();
            let path = good_file(&folder, &stages_off());
            let mut engine = Engine::open(null_chain(), &path);
            let output = run(&mut engine, &input, block_samples);

            assert_close(&output, &delayed(&input, 480));
        }
    }

    #[test]
    fn a_new_set_reaches_the_sound() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let mut writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        let input = vec![0.4; 9_600];
        run(&mut engine, &input, 480);

        writer
            .write_params(&ChainParams { output_gain_db: -20.0, ..stages_off() })
            .unwrap();
        let output = run(&mut engine, &input, 480);
        assert_close(&output[..480], &[0.4; 480]);
        assert_close(&output[960..], &[0.04; 8_640]);
    }

    #[test]
    fn a_dead_writer_leaves_the_last_good_set_running() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        writer.block().begin_set();
        writer.block().params.store(&ChainParams {
            bypass: true,
            output_gain_db: 20.0,
            ..stages_off()
        });
        drop(writer);

        let input = noise(5_000);
        assert_close(&run(&mut engine, &input, 480), &delayed(&input, 480));
        assert_eq!(engine.report.host_status, HostStatus::Running);
    }

    #[test]
    fn damage_while_running_fades_to_passthrough_and_back() {
        const BLOCK_SAMPLES: usize = 333;
        const DAMAGED_AT: usize = 30 * BLOCK_SAMPLES;
        const REPAIRED_AT: usize = 60 * BLOCK_SAMPLES;
        let damages: [BlockDamage; 3] = [
            ("magic", |b| b.magic.store(0, RELAXED)),
            ("version", |b| b.layout_version.store(9, RELAXED)),
            ("strength", |b| b.params.strength.store(u32::MAX, RELAXED)),
        ];
        // One and a half periods per frame, so the late sound is upside down.
        let input: Vec<f32> = (0..90 * BLOCK_SAMPLES)
            .map(|n| 0.5 * (TAU * (n % 320) as f32 / 320.0).sin())
            .collect();
        let late = delayed(&input, 720);

        for (name, damage) in damages {
            println!("{name}");
            let folder = TestFolder::new();
            let path = folder.state_file();
            let writer = StateWriter::create(&path, &stages_off()).unwrap();
            let mut engine = Engine::open(Chain::new(LateRemover::boxed(240)), &path);

            let mut output = run(&mut engine, &input[..DAMAGED_AT], BLOCK_SAMPLES);
            damage(writer.block());
            output.extend(run(
                &mut engine,
                &input[DAMAGED_AT..REPAIRED_AT],
                BLOCK_SAMPLES,
            ));
            assert_eq!(
                engine.passthrough_reason(),
                PassthroughReason::StateFileDamaged
            );
            assert_eq!(engine.latency_samples(), 720);
            let report = writer.read_report();
            if name != "version" {
                assert_eq!(report.host_status, HostStatus::Passthrough);
                assert_eq!(report.latency_samples, 720);
                assert_eq!(report.meters, ChainMeters::default());
            }

            StateWriter::create(&path, &stages_off()).unwrap();
            output.extend(run(&mut engine, &input[REPAIRED_AT..], BLOCK_SAMPLES));
            assert_eq!(writer.read_report().host_status, HostStatus::Running);
            assert_eq!(writer.read_report().latency_samples, 720);

            assert_close(&output[..DAMAGED_AT], &late[..DAMAGED_AT]);
            let untouched = DAMAGED_AT + FRAME_SAMPLES..REPAIRED_AT + 720;
            assert!(bits(&output[untouched.clone()]) == bits(&input[untouched]));
            let settled = REPAIRED_AT + 720 + FRAME_SAMPLES;
            assert_close(&output[settled..], &late[settled..]);

            let largest_step = |samples: &[f32]| {
                samples
                    .windows(2)
                    .map(|pair| (pair[1] - pair[0]).abs())
                    .fold(0.0, f32::max)
            };
            let allowed = largest_step(&input) + 1.01 / FRAME_SAMPLES as f32;
            assert!(largest_step(&output) <= allowed, "{name} clicks");
        }
    }

    #[test]
    fn a_chain_that_starts_again_has_forgotten_the_old_sound() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let params = ChainParams { limiter_ceiling_db: -12.0, ..stages_off() };
        let writer = StateWriter::create(&path, &params).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        run(&mut engine, &[100.0; 4_800], 480);

        writer.block().magic.store(0, RELAXED);
        run(&mut engine, &[0.1; 960], 480);
        writer.block().initialize(&params);
        let output = run(&mut engine, &[0.1; 2_400], 480);

        assert_close(&output, &[0.1; 2_400]);
    }

    #[test]
    fn after_a_reset_it_sounds_like_an_engine_that_was_just_opened() {
        let params = ChainParams {
            eq_enabled: true,
            compressor_enabled: true,
            limiter_ceiling_db: -12.0,
            ..Default::default()
        };
        let input = noise(12_345);

        for block_samples in BLOCKS {
            let folder = TestFolder::new();
            let path = good_file(&folder, &params);
            let open = || Engine::open(Chain::new(LateRemover::boxed(240)), &path);
            let (mut engine, mut fresh) = (open(), open());
            run(&mut engine, &noise(10_000), block_samples);
            engine.reset();

            let output = run(&mut engine, &input, block_samples);
            assert!(
                output[..720].iter().all(|sample| *sample == 0.0),
                "the old sound in blocks of {block_samples}"
            );
            let expected = run(&mut fresh, &input, block_samples);
            assert!(bits(&output) == bits(&expected), "{block_samples}");
        }
    }

    #[test]
    fn a_stream_after_a_reset_starts_without_a_fade() {
        type Pause = (&'static str, fn(&mut Engine));
        let pauses: [Pause; 4] = [
            ("in the fade to passthrough", |engine| {
                engine.set_host_sample_rate_hz(44_100);
                run(engine, &[0.5; 200], 200);
                engine.reset();
            }),
            ("while the chain fills up again", |engine| {
                engine.set_host_sample_rate_hz(44_100);
                run(engine, &[0.5; 960], 480);
                engine.set_host_sample_rate_hz(SAMPLE_RATE_HZ);
                run(engine, &[0.5; 200], 200);
                engine.reset();
            }),
            ("another rate after the reset", |engine| {
                engine.reset();
                engine.set_host_sample_rate_hz(44_100);
            }),
            ("another rate after an empty block", |engine| {
                engine.reset();
                engine.process(&[], &mut []);
                engine.set_host_sample_rate_hz(44_100);
            }),
        ];
        let input = noise(4_800);

        for (name, pause) in pauses {
            let folder = TestFolder::new();
            let path = good_file(&folder, &stages_off());
            let mut engine = Engine::open(null_chain(), &path);
            run(&mut engine, &[0.5; 1_000], 480);
            pause(&mut engine);

            let mut fresh = Engine::open(null_chain(), &path);
            fresh.set_host_sample_rate_hz(engine.report.host_sample_rate_hz);
            let expected = run(&mut fresh, &input, 480);
            assert!(run(&mut engine, &input, 480) == expected, "{name}");
        }
    }

    #[test]
    fn a_reset_empties_the_meters_and_leaves_the_rest_alone() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        let (slot, report) = (engine.state_slot(), engine.report());
        engine.set_host_sample_rate_hz(SAMPLE_RATE_HZ);
        run(&mut engine, &[0.5; 1_200], 480);
        let before = writer.read_report();
        assert_peaks(before.meters, 0.5);

        // A set that is half written now must not cost us the last good one.
        writer.block().begin_set();
        engine.reset();
        let meters = ChainMeters::default();
        assert_eq!(writer.read_report(), HostSnapshot { meters, ..before });
        run(&mut engine, &[0.1; 480], 480);
        let after = writer.read_report();
        assert_eq!(after.host_status, HostStatus::Running);
        assert_eq!(after.frames_processed, (1_200 + 480) / 480);
        assert_peaks(after.meters, 0.1);

        let other = folder.path().join("other.bin");
        let writer = StateWriter::create(&other, &stages_off()).unwrap();
        slot.offer(&other);
        report.set_gpu_status(GpuStatus::Active);
        run(&mut engine, &[0.1; 480], 480);
        assert_eq!(writer.read_report().frames_processed, 4);
        assert_eq!(writer.read_report().gpu_status, GpuStatus::Active);
    }

    #[test]
    fn damage_that_goes_away_during_the_fade_fades_back() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        let input = noise(9_600);
        let late = delayed(&input, 480);

        let mut output = run(&mut engine, &input[..960], 480);
        writer.block().magic.store(0, RELAXED);
        output.extend(run(&mut engine, &input[960..1_160], 200));
        writer.block().initialize(&stages_off());
        output.extend(run(&mut engine, &input[1_160..], 480));

        assert_close(&output[..960], &late[..960]);
        assert_close(&output[1_360..], &late[1_360..]);
    }

    #[test]
    fn the_report_says_what_the_host_does() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        engine.set_host_sample_rate_hz(SAMPLE_RATE_HZ);
        let mut output = [0.0; 1_200];

        engine.process(&[0.25; 1_200], &mut output);
        let first = writer.read_report();
        assert_eq!(first.frames_processed, 2);
        assert_eq!(first.host_status, HostStatus::Running);
        assert_eq!(first.passthrough_reason, PassthroughReason::None);
        assert_eq!(first.host_sample_rate_hz, SAMPLE_RATE_HZ);
        assert_eq!(first.host_block_samples, 1_200);
        assert_eq!(first.latency_samples, 480);
        assert_eq!(first.meters.input_peak, 0.25);
        assert_eq!(first.meters, engine.chain.meters());
        assert!(first.frame_cost_ns_last > 0);
        assert!(first.frame_cost_ns_max >= first.frame_cost_ns_last);

        engine.process(&[0.25; 240], &mut output[..240]);
        let second = writer.read_report();
        assert_eq!(second.frames_processed, 3);
        assert_eq!(second.host_block_samples, 240);
        assert_eq!(
            second.frame_cost_ns_max,
            first.frame_cost_ns_max.max(second.frame_cost_ns_last)
        );

        drop(engine);
        assert_eq!(writer.read_report().host_status, HostStatus::NotRunning);
    }

    #[test]
    fn a_damaged_block_still_says_why() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        writer.block().magic.store(0, RELAXED);
        let _engine = Engine::open(null_chain(), &path);

        let report = writer.read_report();
        assert_eq!(report.host_status, HostStatus::Passthrough);
        assert_eq!(
            report.passthrough_reason,
            PassthroughReason::StateFileDamaged
        );
    }

    #[test]
    fn lengths_that_do_not_match_never_panic() {
        let folder = TestFolder::new();
        let good = good_file(&folder, &stages_off());
        for path in [good, folder.path().join("none")] {
            let mut engine = Engine::open(null_chain(), &path);
            engine.process(&[], &mut []);
            engine.process(&[0.1; 10], &mut []);
            engine.process(&[0.1; 10], &mut [0.0; 4]);

            let mut output = [9.0; 5_000];
            engine.process(&[0.1; 10], &mut output);
            assert!(output[10..].iter().all(|sample| *sample == 0.0));
        }
    }

    #[test]
    fn the_meters_are_zero_from_the_first_call_in_passthrough() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        run(&mut engine, &[0.25; 960], 480);
        assert_eq!(writer.read_report().meters.input_peak, 0.25);

        writer.block().magic.store(0, RELAXED);
        run(&mut engine, &[0.25; 100], 100);
        let report = writer.read_report();
        assert_eq!(report.host_status, HostStatus::Passthrough);
        assert_eq!(report.meters, ChainMeters::default());
    }

    #[track_caller]
    fn assert_peaks(meters: ChainMeters, expected: f32) {
        for peak in [meters.input_peak, meters.output_peak] {
            assert!(
                (peak - expected).abs() < 1.0e-6,
                "{peak} instead of {expected}"
            );
        }
    }

    #[test]
    fn the_block_holds_a_peak_for_ten_frames_and_nothing_else() {
        const LOUD_FRAME: usize = 25;
        let mut input = vec![0.1; 60 * FRAME_SAMPLES];
        input[LOUD_FRAME * FRAME_SAMPLES..][..FRAME_SAMPLES].fill(0.5);

        for block_samples in BLOCKS {
            println!("blocks of {block_samples}");
            let folder = TestFolder::new();
            let path = folder.state_file();
            let writer = StateWriter::create(&path, &stages_off()).unwrap();
            let mut engine = Engine::open(null_chain(), &path);

            let mut heard_samples = 0;
            for block in input.chunks(block_samples) {
                run(&mut engine, block, block_samples);
                heard_samples += block.len();
                let whole_frames = heard_samples / FRAME_SAMPLES;
                if whole_frames == 0 {
                    continue;
                }

                let meters = writer.read_report().meters;
                let is_held = (LOUD_FRAME + 1..=LOUD_FRAME + 10).contains(&whole_frames);
                assert_peaks(meters, if is_held { 0.5 } else { 0.1 });

                let last_frame = engine.chain.meters();
                let is_loud = whole_frames == LOUD_FRAME + 1;
                assert_peaks(last_frame, if is_loud { 0.5 } else { 0.1 });
                let without_hold = ChainMeters {
                    input_peak: last_frame.input_peak,
                    output_peak: last_frame.output_peak,
                    ..meters
                };
                assert_eq!(without_hold, last_frame);
            }
        }
    }

    /// Plays a loud frame, then `interrupt`, and counts the quiet frames until the peak is gone.
    fn quiet_frames_until_gone(interrupt: fn(&mut Engine, &StateWriter)) -> Option<usize> {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        run(&mut engine, &[0.5; 480], 480);
        interrupt(&mut engine, &writer);

        (1..=20).find(|_| {
            run(&mut engine, &[0.1; 480], 480);
            assert_eq!(engine.passthrough_reason(), PassthroughReason::None);
            engine.report.meters.input_peak <= 0.1
        })
    }

    #[test]
    fn an_old_peak_never_outlives_ten_frames_of_sound() {
        let offered = quiet_frames_until_gone(|engine, _| {
            let other = TestFolder::new();
            let path = good_file(&other, &stages_off());
            engine.state_slot().offer(&path);
        });
        assert_eq!(offered, Some(10), "a new block in the middle");

        let short_damage = quiet_frames_until_gone(|engine, writer| {
            writer.block().magic.store(0, RELAXED);
            run(engine, &[0.1; 200], 200);
            assert_eq!(engine.report.meters, ChainMeters::default());
            writer.block().initialize(&stages_off());
        });
        assert_eq!(short_damage, Some(10), "the chain never stopped");

        let long_damage = quiet_frames_until_gone(|engine, writer| {
            writer.block().magic.store(0, RELAXED);
            run(engine, &[0.1; 700], 100);
            assert_eq!(engine.report.meters, ChainMeters::default());
            writer.block().initialize(&stages_off());
        });
        assert_eq!(long_damage, Some(1), "the chain started again");
    }

    #[test]
    fn a_chain_that_starts_again_in_the_middle_of_a_frame_holds_its_own_frames() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        run(&mut engine, &[0.5; 200], 100);
        writer.block().magic.store(0, RELAXED);
        run(&mut engine, &[0.5; 700], 100);
        writer.block().initialize(&stages_off());

        run(&mut engine, &[0.5; 479], 479);
        assert_peaks(writer.read_report().meters, 0.0);
        run(&mut engine, &[0.5; 1], 1);
        assert_peaks(writer.read_report().meters, 0.5);

        run(&mut engine, &[0.1; 4_799], 100);
        assert_peaks(writer.read_report().meters, 0.5);
        run(&mut engine, &[0.1; 1], 1);
        assert_peaks(writer.read_report().meters, 0.1);
    }

    /// Lets the clock of the test run on for as long as a slow model would take.
    struct SlowRemover {
        clock_ns: Arc<AtomicU64>,
        costs_ns: Vec<u64>,
        frame: usize,
    }

    impl Remover for SlowRemover {
        fn latency_samples(&self) -> u32 {
            0
        }

        fn process_frame(&mut self, _: &mut [f32; FRAME_SAMPLES], _: &RemoverControls) {
            let cost_ns = self.costs_ns[self.frame % self.costs_ns.len()];
            self.clock_ns.fetch_add(cost_ns, RELAXED);
            self.frame += 1;
        }

        fn reset(&mut self) {}
    }

    /// The reported last and largest cost after every call, on a clock that we control.
    fn reported_costs(
        costs_ns: &[u64],
        clock_read_ns: u64,
        block_samples: usize,
        samples: usize,
    ) -> Vec<(u64, u64)> {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let clock_ns = Arc::new(AtomicU64::new(0));
        let remover = SlowRemover {
            clock_ns: Arc::clone(&clock_ns),
            costs_ns: costs_ns.to_vec(),
            frame: 0,
        };
        let mut engine = Engine::open(Chain::new(Box::new(remover)), &path);
        let start = Instant::now();
        let mut output = vec![0.0; block_samples];

        (0..samples / block_samples)
            .map(|_| {
                engine.process_timed(&vec![0.1; block_samples], &mut output, || {
                    start + Duration::from_nanos(clock_ns.fetch_add(clock_read_ns, RELAXED))
                });
                let report = engine.report;
                (report.frame_cost_ns_last, report.frame_cost_ns_max)
            })
            .collect()
    }

    #[test]
    fn the_frame_cost_is_the_same_for_every_block_size() {
        for block_samples in [1, 128, 480, 481, 4_096, 10_000] {
            let costs = reported_costs(&[70_000], 0, block_samples, 61_440);
            assert_eq!(
                costs.last(),
                Some(&(70_000, 70_000)),
                "blocks of {block_samples}"
            );
            assert!(costs.iter().all(|cost| matches!(cost.1, 0 | 70_000)));
        }
    }

    #[test]
    fn the_largest_frame_cost_is_that_of_one_frame_and_stays() {
        let costs_ns = [
            10_000, 90_000, 20_000, 30_000, 10_000, 10_000, 10_000, 40_000,
        ];
        for block_samples in [128, 480, 4_096] {
            let costs = reported_costs(&costs_ns, 0, block_samples, 8 * 61_440);
            assert_eq!(
                costs.last(),
                Some(&(40_000, 90_000)),
                "blocks of {block_samples}"
            );
        }
    }

    #[test]
    fn the_frame_cost_adds_up_all_the_calls_that_carried_the_frame() {
        // Every read of the clock costs 100 ns, and a call reads it at both ends.
        let whole = reported_costs(&[5_000], 100, 480, 4_800);
        let halves = reported_costs(&[5_000], 100, 240, 4_800);
        let eighths = reported_costs(&[5_000], 100, 60, 4_800);

        assert_eq!(whole.last().unwrap().0, 5_200);
        assert_eq!(halves.last().unwrap().0, 5_300);
        assert_eq!(eighths.last().unwrap().0, 5_900);
    }

    #[test]
    fn a_running_engine_picks_up_an_offered_file() {
        type Before = (&'static str, Option<usize>, PassthroughReason);
        let cases: [Before; 3] = [
            ("missing", None, PassthroughReason::StateFileMissing),
            ("0 bytes", Some(0), PassthroughReason::StateFileDamaged),
            (
                "short",
                Some(BLOCK_BYTES - 1),
                PassthroughReason::StateFileDamaged,
            ),
        ];
        for (name, bytes, reason) in cases {
            println!("{name}");
            let folder = TestFolder::new();
            let path = folder.state_file();
            if let Some(bytes) = bytes {
                std::fs::write(&path, vec![0; bytes]).unwrap();
            }
            let mut engine = Engine::open(null_chain(), &path);
            let slot = engine.state_slot();
            let input = noise(4_800);
            assert!(bits(&run(&mut engine, &input, 480)) == bits(&input));
            assert_eq!(engine.passthrough_reason(), reason);

            let writer = StateWriter::create(&path, &stages_off()).unwrap();
            slot.offer(&path);
            assert_eq!(engine.passthrough_reason(), reason);
            let output = run(&mut engine, &input, 480);

            assert_eq!(engine.passthrough_reason(), PassthroughReason::None);
            assert_eq!(writer.read_report().host_status, HostStatus::Running);
            assert_eq!(writer.read_report().latency_samples, 480);
            assert!(bits(&output[..480]) == bits(&input[..480]));
            assert_close(&output[960..], &delayed(&input, 480)[960..]);
        }
    }

    #[test]
    fn a_file_that_was_deleted_and_made_again_is_picked_up() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut engine = Engine::open(null_chain(), &path);
        let slot = engine.state_slot();
        let input = vec![0.4; 4_800];
        run(&mut engine, &input, 480);

        std::fs::remove_file(&path).unwrap();
        slot.offer(&path);
        assert!(bits(&run(&mut engine, &input, 480)[480..]) == bits(&input[480..]));
        assert_eq!(
            engine.passthrough_reason(),
            PassthroughReason::StateFileMissing
        );

        let quieter = ChainParams { output_gain_db: -20.0, ..stages_off() };
        let writer = StateWriter::create(&path, &quieter).unwrap();
        slot.offer(&path);
        let output = run(&mut engine, &input, 480);
        assert_close(&output[1_440..], &[0.04; 3_360]);
        assert_eq!(writer.read_report().frames_processed, 30);
    }

    #[test]
    fn restored_settings_leave_the_report_of_an_engine_that_stands_still() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut engine = Engine::open(null_chain(), &path);
        engine.set_host_sample_rate_hz(SAMPLE_RATE_HZ);
        engine.report().set_gpu_status(GpuStatus::Active);
        run(&mut engine, &[0.5; 960], 240);

        let restored = ChainParams { output_gain_db: -20.0, ..stages_off() };
        let writer = StateWriter::create(&path, &restored).unwrap();

        assert_eq!(writer.read_params(), Ok(restored));
        let report = writer.read_report();
        assert_eq!(report, engine.report);
        assert_eq!(report.host_status, HostStatus::Running);
        assert_eq!(report.host_sample_rate_hz, SAMPLE_RATE_HZ);
        assert_eq!(report.host_block_samples, 240);
        assert_eq!(report.latency_samples, 480);
        assert_eq!(report.frames_processed, 2);
        assert_eq!(report.gpu_status, GpuStatus::Active);
        assert_peaks(report.meters, 0.5);
    }

    #[test]
    fn an_offered_block_shows_the_status_of_an_engine_that_stands_still() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut engine = Engine::open(null_chain(), &path);
        engine.set_host_sample_rate_hz(SAMPLE_RATE_HZ);
        engine.report().set_gpu_status(GpuStatus::Active);
        run(&mut engine, &[0.1; 960], 240);

        std::fs::remove_file(&path).unwrap();
        engine.state_slot().offer(&path);
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let in_the_file = HostSnapshot {
            meters: ChainMeters { input_peak: 0.5, ..Default::default() },
            frames_processed: 7,
            frame_cost_ns_last: 8,
            frame_cost_ns_max: 9,
            ..Default::default()
        };
        writer.block().write_report(&in_the_file);
        engine.state_slot().offer(&path);

        let expected = HostSnapshot {
            host_status: HostStatus::Running,
            host_sample_rate_hz: SAMPLE_RATE_HZ,
            host_block_samples: 240,
            latency_samples: 480,
            passthrough_reason: PassthroughReason::None,
            gpu_status: GpuStatus::Active,
            ..in_the_file
        };
        assert_eq!(writer.read_report(), expected);
    }

    #[test]
    fn an_offer_that_lands_before_the_header_is_written_still_shows_the_status() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut engine = Engine::open(null_chain(), &path);
        engine.report().set_gpu_status(GpuStatus::Active);
        run(&mut engine, &[0.1; 480], 480);

        let other = folder.path().join("other.bin");
        std::fs::write(&other, [0; BLOCK_BYTES]).unwrap();
        engine.state_slot().offer(&other);
        let writer = StateWriter::create(&other, &stages_off()).unwrap();

        assert_eq!(writer.read_params(), Ok(stages_off()));
        let expected = HostSnapshot {
            host_status: HostStatus::Running,
            host_block_samples: 480,
            latency_samples: 480,
            gpu_status: GpuStatus::Active,
            ..Default::default()
        };
        assert_eq!(writer.read_report(), expected);
    }

    #[test]
    fn an_offered_block_shows_what_an_engine_without_a_first_block_said_when_it_opened() {
        for (is_missing, host_status, passthrough_reason) in [
            (false, HostStatus::Running, PassthroughReason::None),
            (
                true,
                HostStatus::Passthrough,
                PassthroughReason::StateFileMissing,
            ),
        ] {
            println!("missing: {is_missing}");
            let folder = TestFolder::new();
            let path = folder.state_file();
            if !is_missing {
                good_file(&folder, &stages_off());
            }
            let engine = Engine::open(null_chain(), &path);
            let other = folder.path().join("other.bin");
            let writer = StateWriter::create(&other, &stages_off()).unwrap();
            engine.state_slot().offer(&other);

            let expected = HostSnapshot {
                host_status,
                latency_samples: 480,
                passthrough_reason,
                ..Default::default()
            };
            assert_eq!(writer.read_report(), expected);
        }
    }

    #[test]
    fn an_offer_after_the_engine_is_gone_shows_that_nothing_runs() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut engine = Engine::open(null_chain(), &path);
        run(&mut engine, &[0.1; 480], 480);
        let slot = engine.state_slot();
        drop(engine);

        let other = folder.path().join("other.bin");
        let writer = StateWriter::create(&other, &stages_off()).unwrap();
        slot.offer(&other);
        let report = writer.read_report();
        assert_eq!(report.host_status, HostStatus::NotRunning);
        assert_eq!(report.latency_samples, 480);
    }

    /// Offers a file from inside `process`, and counts what only that offer allocated.
    struct OfferingRemover {
        offer: Arc<Mutex<Option<(StateSlot, PathBuf)>>>,
        offer_calls: Arc<AtomicU64>,
    }

    impl Remover for OfferingRemover {
        fn latency_samples(&self) -> u32 {
            0
        }

        fn process_frame(&mut self, _: &mut [f32; FRAME_SAMPLES], _: &RemoverControls) {
            let calls = allocator_calls(|| {
                if let Some((slot, path)) = self.offer.lock().unwrap().take() {
                    slot.offer(&path);
                }
            });
            self.offer_calls.fetch_add(calls as u64, RELAXED);
        }

        fn reset(&mut self) {}
    }

    #[test]
    fn an_offer_that_lands_in_the_last_block_shows_what_that_block_reports() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let (offer, offer_calls) = (Arc::default(), Arc::default());
        let remover = OfferingRemover {
            offer: Arc::clone(&offer),
            offer_calls: Arc::clone(&offer_calls),
        };
        let mut engine = Engine::open(Chain::new(Box::new(remover)), &path);
        run(&mut engine, &[0.1; 480], 480);

        let other = folder.path().join("other.bin");
        let writer = StateWriter::create(&other, &stages_off()).unwrap();
        *offer.lock().unwrap() = Some((engine.state_slot(), other));
        let mut output = [0.0; 960];
        let calls = allocator_calls(|| engine.process(&[0.1; 960], &mut output));

        let report = writer.read_report();
        assert_eq!(report.host_status, HostStatus::Running);
        assert_eq!(report.host_block_samples, 960);
        assert_eq!(report.frames_processed, 0);
        assert!(offer.lock().unwrap().is_none());
        assert_eq!(calls as u64, offer_calls.load(RELAXED));
    }

    #[test]
    fn a_set_of_the_old_file_is_not_the_last_good_one_of_the_new_file() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut engine = Engine::open(null_chain(), &path);
        run(&mut engine, &[0.1; 480], 480);

        let other = folder.path().join("other.bin");
        let writer = StateWriter::create(&other, &stages_off()).unwrap();
        writer.block().begin_set();
        engine.state_slot().offer(&other);
        run(&mut engine, &[0.1; 480], 480);

        assert_eq!(
            engine.passthrough_reason(),
            PassthroughReason::StateFileDamaged
        );
    }

    thread_local! {
        static UNMAPPED_HERE: Cell<usize> = const { Cell::new(0) };
    }

    impl Drop for MappedBlock {
        fn drop(&mut self) {
            UNMAPPED_HERE.with(|unmapped| unmapped.set(unmapped.get() + 1));
        }
    }

    fn unmapped_by(run: impl FnOnce()) -> usize {
        let before = UNMAPPED_HERE.with(Cell::get);
        run();

        UNMAPPED_HERE.with(Cell::get) - before
    }

    /// What the audio thread allocated, freed and unmapped during one block.
    fn audio_thread_cost(engine: &mut Engine) -> (usize, usize) {
        std::thread::scope(|scope| {
            let audio = scope.spawn(|| {
                let mut output = [0.0; 480];
                let mut calls = 0;
                let unmapped = unmapped_by(|| {
                    calls = allocator_calls(|| engine.process(&[0.1; 480], &mut output));
                });
                (calls, unmapped)
            });
            audio.join().unwrap()
        })
    }

    #[test]
    fn the_old_mapping_is_freed_by_the_next_offer_and_never_by_the_audio_thread() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut engine = Engine::open(null_chain(), &path);
        let slot = engine.state_slot();
        assert_eq!(audio_thread_cost(&mut engine), (0, 0));

        assert_eq!(unmapped_by(|| slot.offer(&path)), 0);
        assert_eq!(audio_thread_cost(&mut engine), (0, 0));
        assert_eq!(audio_thread_cost(&mut engine), (0, 0));
        assert_eq!(unmapped_by(|| slot.offer(&path)), 1);
        assert_eq!(audio_thread_cost(&mut engine), (0, 0));

        assert_eq!(unmapped_by(|| drop(engine)), 0);
        assert_eq!(unmapped_by(|| drop(slot)), 2);
    }

    #[test]
    fn an_offer_that_was_never_taken_is_freed_by_the_next_one() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut engine = Engine::open(null_chain(), &path);
        let slot = engine.state_slot();

        assert_eq!(unmapped_by(|| slot.offer(&path)), 0);
        assert_eq!(unmapped_by(|| slot.offer(&path)), 1);
        assert_eq!(audio_thread_cost(&mut engine), (0, 0));
        assert_eq!(engine.passthrough_reason(), PassthroughReason::None);
        drop(slot);
        assert_eq!(unmapped_by(|| drop(engine)), 2);
    }

    #[test]
    fn offers_and_reports_from_other_threads_never_meet_a_freed_mapping() {
        const OFFERS: usize = 3_000;
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut engine = Engine::open(null_chain(), &path);
        let (slot, report) = (engine.state_slot(), engine.report());
        let is_done = AtomicBool::new(false);

        let unmapped = std::thread::scope(|scope| {
            let offering = scope.spawn(|| {
                let unmapped = unmapped_by(|| (0..OFFERS).for_each(|_| slot.offer(&path)));
                is_done.store(true, RELAXED);
                unmapped
            });
            scope.spawn(|| {
                while !is_done.load(RELAXED) {
                    report.set_gpu_status(GpuStatus::Active);
                }
            });

            while !offering.is_finished() {
                engine.process(&[0.1; 64], &mut [0.0; 64]);
            }
            offering.join().unwrap()
        });

        let left = unmapped_by(|| drop((engine, slot, report)));
        assert_eq!(unmapped + left, OFFERS + 1);
    }

    #[test]
    fn a_caught_panic_is_passthrough_with_its_reason() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(Chain::new(Box::new(PanickingRemover)), &path);
        let report = engine.report();
        engine.process(&[0.25; 479], &mut [0.0; 479]);
        assert_eq!(writer.read_report().host_status, HostStatus::Running);
        let caught = std::panic::catch_unwind(AssertUnwindSafe(|| {
            engine.process(&[0.25; 480], &mut [0.0; 480]);
        }));
        assert!(caught.is_err());

        assert_eq!(allocator_calls(|| report.panic_caught()), 0);
        let written = writer.read_report();
        assert_eq!(written.host_status, HostStatus::Passthrough);
        assert_eq!(written.passthrough_reason, PassthroughReason::PanicCaught);
        assert_eq!(written.meters, ChainMeters::default());
        assert_eq!(written.latency_samples, 480);
        assert_eq!(engine.passthrough_reason(), PassthroughReason::PanicCaught);
        assert_eq!(writer.read_params(), Ok(stages_off()));

        drop(engine);
        let written = writer.read_report();
        assert_eq!(written.host_status, HostStatus::NotRunning);
        assert_eq!(written.passthrough_reason, PassthroughReason::PanicCaught);
    }

    #[track_caller]
    fn assert_panic_shown(writer: &StateWriter, host_status: HostStatus, frames_processed: u64) {
        let gpu_status = match host_status {
            HostStatus::NotRunning => GpuStatus::Off,
            _ => GpuStatus::Active,
        };
        let expected = HostSnapshot {
            frames_processed,
            frame_cost_ns_last: writer.read_report().frame_cost_ns_last,
            frame_cost_ns_max: writer.read_report().frame_cost_ns_max,
            host_status,
            host_sample_rate_hz: SAMPLE_RATE_HZ,
            host_block_samples: 480,
            latency_samples: 480,
            passthrough_reason: PassthroughReason::PanicCaught,
            gpu_status,
            ..Default::default()
        };
        assert_eq!(writer.read_report(), expected);
    }

    #[test]
    fn a_caught_panic_is_still_shown_after_the_settings_were_restored() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut engine = Engine::open(null_chain(), &path);
        engine.set_host_sample_rate_hz(SAMPLE_RATE_HZ);
        run(&mut engine, &[0.1; 960], 480);
        engine.report().set_gpu_status(GpuStatus::Active);
        engine.report().panic_caught();

        let writer = StateWriter::create(&path, &ChainParams::default()).unwrap();
        assert_eq!(writer.read_params(), Ok(ChainParams::default()));
        assert_panic_shown(&writer, HostStatus::Passthrough, 2);

        drop(engine);
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        assert_panic_shown(&writer, HostStatus::NotRunning, 2);
    }

    #[test]
    fn a_caught_panic_is_shown_in_a_file_the_engine_never_takes() {
        for is_offered_first in [true, false] {
            println!("offered first: {is_offered_first}");
            let folder = TestFolder::new();
            let path = good_file(&folder, &stages_off());
            let mut engine = Engine::open(null_chain(), &path);
            let (slot, report) = (engine.state_slot(), engine.report());
            engine.set_host_sample_rate_hz(SAMPLE_RATE_HZ);
            run(&mut engine, &[0.1; 960], 480);

            std::fs::remove_file(&path).unwrap();
            let writer = StateWriter::create(&path, &stages_off()).unwrap();
            if is_offered_first {
                slot.offer(&path);
                assert_eq!(writer.read_report().host_status, HostStatus::Running);
            }
            assert_eq!(allocator_calls(|| report.panic_caught()), 0);
            if !is_offered_first {
                slot.offer(&path);
            }
            report.set_gpu_status(GpuStatus::Active);
            assert_panic_shown(&writer, HostStatus::Passthrough, 0);

            drop(engine);
            assert_panic_shown(&writer, HostStatus::NotRunning, 0);
        }
    }

    #[test]
    fn a_caught_panic_is_shown_in_the_first_file_of_an_engine() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let engine = Engine::open(null_chain(), &path);
        engine.report().panic_caught();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        engine.state_slot().offer(&path);

        let report = writer.read_report();
        assert_eq!(report.host_status, HostStatus::Passthrough);
        assert_eq!(report.passthrough_reason, PassthroughReason::PanicCaught);
    }

    struct PanickingRemover;

    impl Remover for PanickingRemover {
        fn latency_samples(&self) -> u32 {
            0
        }

        fn process_frame(&mut self, _: &mut [f32; FRAME_SAMPLES], _: &RemoverControls) {
            panic!("the test wants a panic here");
        }

        fn reset(&mut self) {}
    }

    #[test]
    fn the_gpu_status_is_shown_at_once_and_stays() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        let mut engine = Engine::open(null_chain(), &path);
        let report = engine.report();
        assert_eq!(writer.read_report().gpu_status, GpuStatus::Off);

        assert_eq!(
            allocator_calls(|| report.set_gpu_status(GpuStatus::Active)),
            0
        );
        assert_eq!(writer.read_report().gpu_status, GpuStatus::Active);
        run(&mut engine, &[0.1; 960], 480);
        assert_eq!(writer.read_report().gpu_status, GpuStatus::Active);
        assert_eq!(writer.read_report().host_status, HostStatus::Running);
    }

    #[test]
    fn without_a_block_a_report_changes_no_file_and_a_later_block_shows_the_gpu() {
        let folder = TestFolder::new();
        let path = folder.state_file();
        let mut engine = Engine::open(null_chain(), &path);
        engine.report().set_gpu_status(GpuStatus::FellBackToCpu);
        run(&mut engine, &[0.1; 480], 480);
        assert!(!path.exists());

        let writer = StateWriter::create(&path, &stages_off()).unwrap();
        engine.state_slot().offer(&path);
        run(&mut engine, &[0.1; 480], 480);
        assert_eq!(writer.read_report().gpu_status, GpuStatus::FellBackToCpu);
        drop(engine);

        let engine = Engine::open(null_chain(), &folder.path().join("none"));
        engine.report().panic_caught();
        assert_eq!(engine.passthrough_reason(), PassthroughReason::PanicCaught);
    }

    #[test]
    fn a_block_of_the_old_version_is_never_written() {
        let folder = TestFolder::new();
        let path = good_file(&folder, &stages_off());
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[4] = 1;
        std::fs::write(&path, &bytes).unwrap();

        let mut engine = Engine::open(null_chain(), &path);
        run(&mut engine, &[0.1; 960], 480);
        engine.report().set_gpu_status(GpuStatus::Active);
        engine.report().panic_caught();
        drop(engine);
        assert!(std::fs::read(&path).unwrap() == bytes);
    }

    #[test]
    fn the_engine_never_allocates_in_any_state_or_between_them() {
        let input = noise(10_000);
        let mut output = vec![0.0; 10_000];
        let all_on = ChainParams {
            eq_enabled: true,
            compressor_enabled: true,
            ..Default::default()
        };

        for first_block in BLOCKS {
            let folder = TestFolder::new();
            let path = folder.state_file();
            let mut writer = StateWriter::create(&path, &stages_off()).unwrap();
            let chain = Chain::new(LateRemover::boxed(240));
            let mut engine = Engine::open(chain, &path);
            let mut missing = Engine::open(null_chain(), &folder.path().join("none"));

            let mut run_all = |engine: &mut Engine| {
                for block_samples in [first_block].into_iter().chain(BLOCKS) {
                    engine.process(&input[..block_samples], &mut output[..block_samples]);
                }
            };
            let calls = allocator_calls(|| {
                run_all(&mut missing);
                run_all(&mut engine);
                writer.write_params(&all_on).unwrap();
                run_all(&mut engine);
                writer.block().magic.store(0, RELAXED);
                run_all(&mut engine);
                writer.block().initialize(&all_on);
                run_all(&mut engine);
                writer.block().begin_set();
                run_all(&mut engine);
                engine.set_host_sample_rate_hz(44_100);
                run_all(&mut engine);
                engine.set_host_sample_rate_hz(SAMPLE_RATE_HZ);
                run_all(&mut engine);
                missing.reset();
                run_all(&mut missing);
                engine.reset();
                run_all(&mut engine);
            });
            assert_eq!(calls, 0, "first block of {first_block}");

            writer.write_params(&all_on).unwrap();
            for offered in [folder.path().join("none"), path.clone()] {
                engine.state_slot().offer(&offered);
                let calls = allocator_calls(|| run_all(&mut engine));
                assert_eq!(calls, 0, "first block of {first_block} after an offer");
            }
            assert_eq!(engine.report.host_status, HostStatus::Running);
        }
    }

    const RELAXED: std::sync::atomic::Ordering = std::sync::atomic::Ordering::Relaxed;
}
