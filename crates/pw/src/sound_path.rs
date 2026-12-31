use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use mic_settings_dsp::{Chain, MAX_BLOCK_SAMPLES, Remover, SAMPLE_RATE_HZ};
use mic_settings_model::SelectiveRemover;
use mic_settings_state::{Engine, GpuStatus, HostReport, StateSlot};

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<SoundPath>();
};

static SILENCE: [f32; MAX_BLOCK_SAMPLES] = [0.0; MAX_BLOCK_SAMPLES];

/// The one place that decides which remover the daemon runs.
pub(crate) fn build_remover() -> Box<dyn Remover> {
    Box::new(SelectiveRemover::built_in())
}

/// What the audio thread calls: the engine, and the plain microphone after a panic in it.
pub(crate) struct SoundPath {
    engine: Engine,
    report: HostReport,
    /// What the engine knows. 0 until the first block, so it hears of every rate.
    sample_rate_hz: u32,
    /// The rate of the device, 0 while nobody knows it. PipeWire resamples without a word.
    microphone_rate_hz: Arc<AtomicU32>,
    is_broken: bool,
}

impl SoundPath {
    /// Not for the audio thread, it takes all memory and maps the state file.
    pub(crate) fn open(remover: Box<dyn Remover>, state_file: &Path) -> Self {
        let engine = Engine::open(Chain::new(remover), state_file);
        let report = engine.report();
        // Blocks that aren't whole frames leave no time to wait for a GPU.
        report.set_gpu_status(GpuStatus::NotAvailable);

        Self {
            engine,
            report,
            sample_rate_hz: 0,
            microphone_rate_hz: Arc::default(),
            is_broken: false,
        }
    }

    pub(crate) fn state_slot(&self) -> StateSlot {
        self.engine.state_slot()
    }

    pub(crate) fn microphone_rate_hz(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.microphone_rate_hz)
    }

    pub(crate) fn latency_samples(&self) -> u32 {
        self.engine.latency_samples()
    }

    /// For the audio thread. Without a microphone there is no `input`, and we play silence.
    pub(crate) fn process(
        &mut self,
        graph_rate_hz: u32,
        input: Option<&[f32]>,
        output: &mut [f32],
    ) {
        if !self.is_broken {
            let run = AssertUnwindSafe(|| self.run_engine(graph_rate_hz, input, output));
            self.is_broken = catch_unwind(run).is_err();
        }

        if self.is_broken {
            // With every block, so a state file that comes later shows it too.
            self.report.panic_caught();
            copy(input, output);
        }
    }

    /// For the audio thread, before the first block of a new recording.
    pub(crate) fn forget(&mut self) {
        if !self.is_broken {
            let run = AssertUnwindSafe(|| self.engine.reset());
            self.is_broken = catch_unwind(run).is_err();
        }
    }

    fn run_engine(&mut self, graph_rate_hz: u32, input: Option<&[f32]>, output: &mut [f32]) {
        let sample_rate_hz = match self.microphone_rate_hz.load(Ordering::Relaxed) {
            0 => graph_rate_hz,
            _ if graph_rate_hz != SAMPLE_RATE_HZ => graph_rate_hz,
            microphone_rate_hz => microphone_rate_hz,
        };
        if sample_rate_hz != self.sample_rate_hz {
            self.sample_rate_hz = sample_rate_hz;
            self.engine.set_host_sample_rate_hz(sample_rate_hz);
        }

        let Some(input) = input else {
            for part in output.chunks_mut(MAX_BLOCK_SAMPLES) {
                self.engine.process(&SILENCE[..part.len()], part);
            }
            return;
        };
        self.engine.process(input, output);
    }
}

fn copy(input: Option<&[f32]>, output: &mut [f32]) {
    match input {
        Some(input) if input.len() == output.len() => output.copy_from_slice(input),
        _ => output.fill(0.0),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;

    use mic_settings_dsp::{ChainMeters, ChainParams, FRAME_SAMPLES, RemoverControls};
    use mic_settings_state::{HostSnapshot, HostStatus, PassthroughReason, StateWriter};

    use super::*;
    use crate::allocation_count::allocator_calls;
    use crate::test_folder::TestFolder;

    /// The block sizes a graph really uses. 8192 is more than one call of the chain takes.
    const QUANTUMS: [usize; 7] = [64, 256, 480, 1024, 2048, 4096, 8192];

    /// Panics when the frame is loud.
    struct FragileRemover;

    impl Remover for FragileRemover {
        fn latency_samples(&self) -> u32 {
            0
        }

        fn process_frame(&mut self, frame: &mut [f32; FRAME_SAMPLES], _: &RemoverControls) {
            assert!(frame.iter().all(|sample| sample.abs() < 0.9), "too loud");
        }

        fn reset(&mut self) {}
    }

    /// With these the chain is only a delay.
    fn stages_off() -> ChainParams {
        ChainParams {
            remove_keyboard: false,
            remove_mouse: false,
            highpass_enabled: false,
            ..Default::default()
        }
    }

    fn state_file(folder: &TestFolder) -> (PathBuf, StateWriter) {
        let path = folder.path().join("state.bin");
        let writer = StateWriter::create(&path, &stages_off()).unwrap();

        (path, writer)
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

    #[test]
    fn the_window_is_told_that_there_is_no_gpu_here() {
        let folder = TestFolder::new();
        let (path, mut writer) = state_file(&folder);
        let gpu_enabled = ChainParams { gpu_enabled: true, ..stages_off() };
        writer.write_params(&gpu_enabled).unwrap();
        let mut sound = SoundPath::open(build_remover(), &path);
        assert_eq!(writer.read_report().gpu_status, GpuStatus::NotAvailable);

        run(&mut sound, &noise(4_800), &[256]);
        assert_eq!(writer.read_report().gpu_status, GpuStatus::NotAvailable);
    }

    /// Feeds `input` in blocks of these sizes, one after the other and then again.
    fn run(sound: &mut SoundPath, input: &[f32], quantums: &[usize]) -> Vec<f32> {
        let mut output = vec![9.0; input.len()];
        let (mut input, mut rest) = (input, output.as_mut_slice());
        for quantum in quantums.iter().cycle() {
            if input.is_empty() {
                break;
            }
            let block_samples = input.len().min(*quantum);
            let (input_block, input_rest) = input.split_at(block_samples);
            let (output_block, output_rest) = rest.split_at_mut(block_samples);
            sound.process(SAMPLE_RATE_HZ, Some(input_block), output_block);
            (input, rest) = (input_rest, output_rest);
        }

        output
    }

    #[track_caller]
    fn assert_passthrough(report: &HostSnapshot, reason: PassthroughReason) {
        assert_eq!(report.host_status, HostStatus::Passthrough);
        assert_eq!(report.passthrough_reason, reason);
    }

    #[test]
    fn every_quantum_and_a_changing_one_get_the_chain_with_its_delay() {
        let input = noise(40_000);
        let sizes = QUANTUMS.iter().map(std::slice::from_ref);
        for quantums in sizes.chain([&QUANTUMS[..], &[1, 8192, 479, 481]]) {
            let folder = TestFolder::new();
            let (path, _writer) = state_file(&folder);
            let mut sound = SoundPath::open(build_remover(), &path);
            let output = run(&mut sound, &input, quantums);

            let delay_samples = sound.latency_samples() as usize;
            assert!(output[..delay_samples].iter().all(|sample| *sample == 0.0));
            for (index, (sample, expected)) in
                output[delay_samples..].iter().zip(&input).enumerate()
            {
                assert!(
                    (sample - expected).abs() < 1.0e-6,
                    "{quantums:?}, sample {index}: {sample} instead of {expected}"
                );
            }
        }
    }

    #[test]
    fn the_model_works_in_the_chain() {
        let folder = TestFolder::new();
        let (path, mut writer) = state_file(&folder);
        let hiss_only = ChainParams { remove_hiss: true, ..stages_off() };
        writer.write_params(&hiss_only).unwrap();
        let mut sound = SoundPath::open(build_remover(), &path);
        let hiss: Vec<f32> = noise(48_000).iter().map(|sample| 0.04 * sample).collect();
        let output = run(&mut sound, &hiss, &[1024]);
        assert_eq!(sound.latency_samples(), 960);

        let energy = |sound: &[f32]| sound.iter().map(|sample| sample * sample).sum::<f32>();
        let kept = energy(&output[24_000..]) / energy(&hiss[24_000..]);
        assert!(kept < 0.25, "{kept} of the hiss is still there");
    }

    #[test]
    fn the_callback_never_allocates() {
        let folder = TestFolder::new();
        let (path, mut writer) = state_file(&folder);
        let mut sound = SoundPath::open(build_remover(), &path);
        let slot = sound.state_slot();
        let input = noise(8192);
        let mut output = vec![0.0; 8192];

        let mut calls = |rate_hz, microphone: Option<&[f32]>, samples: usize| {
            let microphone = microphone.map(|input| &input[..samples]);
            allocator_calls(|| sound.process(rate_hz, microphone, &mut output[..samples]))
        };
        for quantum in [1].into_iter().chain(QUANTUMS) {
            assert_eq!(calls(48_000, Some(&input), quantum), 0, "first {quantum}");
            assert_eq!(calls(48_000, Some(&input), quantum), 0, "then {quantum}");
            assert_eq!(calls(48_000, None, quantum), 0, "no microphone, {quantum}");
        }

        writer.write_params(&ChainParams::default()).unwrap();
        assert_eq!(calls(48_000, Some(&input), 256), 0, "new parameters");
        slot.offer(&path);
        assert_eq!(calls(48_000, Some(&input), 256), 0, "a new state file");
        slot.offer(&folder.path().join("missing"));
        assert_eq!(calls(48_000, Some(&input), 256), 0, "a missing state file");
        assert_eq!(calls(44_100, Some(&input), 512), 0, "another rate");
        assert_eq!(calls(48_000, Some(&input), 512), 0, "the right rate again");
    }

    #[test]
    fn another_rate_is_passthrough_until_the_graph_is_back_at_48000() {
        let folder = TestFolder::new();
        let (path, writer) = state_file(&folder);
        let mut sound = SoundPath::open(build_remover(), &path);
        let input = noise(512);
        let mut output = vec![9.0; 512];
        sound.process(48_000, Some(&input), &mut output);
        assert_eq!(writer.read_report().host_sample_rate_hz, 48_000);

        // The first of the two fades from the chain to the plain microphone.
        for _ in 0..2 {
            sound.process(44_100, Some(&input), &mut output);
        }
        assert_eq!(output, input);
        assert_passthrough(&writer.read_report(), PassthroughReason::WrongFormat);
        assert_eq!(writer.read_report().host_sample_rate_hz, 44_100);

        sound.process(48_000, Some(&input), &mut output);
        assert_eq!(writer.read_report().host_status, HostStatus::Running);
        assert_eq!(writer.read_report().host_sample_rate_hz, 48_000);
    }

    #[test]
    fn a_microphone_at_another_rate_is_passthrough_in_a_graph_at_48000() {
        let folder = TestFolder::new();
        let (path, writer) = state_file(&folder);
        let mut sound = SoundPath::open(build_remover(), &path);
        let microphone_rate_hz = sound.microphone_rate_hz();
        let (input, mut output) = (noise(512), vec![9.0; 512]);

        for (microphone, graph, expected) in [
            (0, 48_000, 48_000),
            (48_000, 48_000, 48_000),
            (44_100, 48_000, 44_100),
            (48_000, 44_100, 44_100),
        ] {
            microphone_rate_hz.store(microphone, Ordering::Relaxed);
            sound.process(graph, Some(&input), &mut output);
            let report = writer.read_report();
            assert_eq!(report.host_sample_rate_hz, expected);
            let is_wrong = report.passthrough_reason == PassthroughReason::WrongFormat;
            assert_eq!(is_wrong, expected != 48_000);
        }
    }

    #[test]
    fn without_a_microphone_the_last_sound_runs_out_and_then_there_is_silence() {
        let folder = TestFolder::new();
        let (path, writer) = state_file(&folder);
        let mut sound = SoundPath::open(build_remover(), &path);
        let input = noise(480);
        let mut output = vec![9.0; 480];
        sound.process(48_000, Some(&input), &mut output);

        let mut rest = vec![9.0; 8192];
        sound.process(48_000, None, &mut rest);
        assert!(rest[..480].iter().all(|sample| *sample == 0.0));
        assert!(
            rest[480..960]
                .iter()
                .zip(&input)
                .all(|(a, b)| (a - b).abs() < 1.0e-6)
        );
        assert!(rest[960..].iter().all(|sample| *sample == 0.0));
        assert_eq!(writer.read_report().frames_processed, (480 + 8192) / 480);
    }

    #[test]
    fn a_new_recording_starts_without_the_sound_of_the_last_one() {
        let folder = TestFolder::new();
        let path = folder.path().join("state.bin");
        let writer = StateWriter::create(&path, &ChainParams::default()).unwrap();
        let mut sound = SoundPath::open(build_remover(), &path);
        run(&mut sound, &noise(4_900), &[1024]);
        assert_eq!(allocator_calls(|| sound.forget()), 0);

        let mut output = vec![9.0; 8192];
        sound.process(48_000, Some(&[0.0; 8192]), &mut output);
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(writer.read_report().host_status, HostStatus::Running);
        assert_eq!(writer.read_report().host_sample_rate_hz, 48_000);

        // From its first sample on it's the chain with its delay, and never the plain microphone.
        sound.forget();
        let input = noise(20_000);
        let mut fresh = SoundPath::open(build_remover(), &path);
        assert_eq!(
            run(&mut sound, &input, &QUANTUMS),
            run(&mut fresh, &input, &QUANTUMS)
        );
    }

    #[test]
    fn a_new_recording_never_looks_like_a_wrong_format() {
        /// Looks into the block from inside the chain, where a moment is long enough to see.
        struct Onlooker {
            state: StateWriter,
            saw_wrong_format: Arc<AtomicBool>,
        }

        impl Onlooker {
            fn look(&self) {
                if self.state.read_report().passthrough_reason == PassthroughReason::WrongFormat {
                    self.saw_wrong_format.store(true, Ordering::Relaxed);
                }
            }
        }

        impl Remover for Onlooker {
            fn latency_samples(&self) -> u32 {
                0
            }

            fn process_frame(&mut self, _: &mut [f32; FRAME_SAMPLES], _: &RemoverControls) {
                self.look();
            }

            fn reset(&mut self) {
                self.look();
            }
        }

        let folder = TestFolder::new();
        let (path, writer) = state_file(&folder);
        let saw_wrong_format = Arc::new(AtomicBool::new(false));
        let onlooker = Onlooker {
            state: StateWriter::open(&path).unwrap(),
            saw_wrong_format: Arc::clone(&saw_wrong_format),
        };
        let mut sound = SoundPath::open(Box::new(onlooker), &path);
        run(&mut sound, &noise(4_900), &[1024]);
        let before = writer.read_report();
        sound.forget();

        assert!(!saw_wrong_format.load(Ordering::Relaxed));
        let meters = ChainMeters::default();
        assert_eq!(writer.read_report(), HostSnapshot { meters, ..before });
    }

    #[test]
    fn a_panic_while_it_forgets_is_caught_too() {
        struct Broken;
        impl Remover for Broken {
            fn latency_samples(&self) -> u32 {
                0
            }

            fn process_frame(&mut self, _: &mut [f32; FRAME_SAMPLES], _: &RemoverControls) {}

            fn reset(&mut self) {
                panic!("no way back");
            }
        }

        let folder = TestFolder::new();
        let (path, writer) = state_file(&folder);
        let mut sound = SoundPath::open(Box::new(Broken), &path);
        let (input, mut output) = (noise(480), vec![9.0; 480]);
        sound.process(48_000, Some(&input), &mut output);
        sound.forget();
        sound.process(48_000, Some(&input), &mut output);
        assert_eq!(output, input);
        assert_passthrough(&writer.read_report(), PassthroughReason::PanicCaught);
    }

    #[test]
    fn a_panic_turns_the_host_to_the_plain_microphone_for_good() {
        let folder = TestFolder::new();
        let (path, writer) = state_file(&folder);
        let mut sound = SoundPath::open(Box::new(FragileRemover), &path);
        let slot = sound.state_slot();
        let mut output = vec![9.0; 480];
        sound.process(48_000, Some(&[0.5; 480]), &mut output);
        assert_eq!(writer.read_report().host_status, HostStatus::Running);

        for loudness in [1.0, 0.25] {
            sound.process(48_000, Some(&[loudness; 480]), &mut output);
            assert_eq!(output, [loudness; 480]);
            assert_passthrough(&writer.read_report(), PassthroughReason::PanicCaught);
        }
        let (mut calls, input) = (0, [0.25; 480]);
        calls += allocator_calls(|| sound.process(48_000, Some(&input), &mut output));
        calls += allocator_calls(|| sound.process(48_000, None, &mut output));
        assert_eq!(calls, 0);
        assert_eq!(output, [0.0; 480]);

        let new_folder = TestFolder::new();
        let (path, writer) = state_file(&new_folder);
        slot.offer(&path);
        sound.process(48_000, Some(&input), &mut output);
        assert_eq!(output, input);
        assert_passthrough(&writer.read_report(), PassthroughReason::PanicCaught);
    }

    #[test]
    fn a_missing_state_file_is_the_plain_microphone_without_a_delay() {
        let folder = TestFolder::new();
        let mut sound = SoundPath::open(build_remover(), &folder.path().join("state.bin"));
        let input = noise(20_000);

        assert_eq!(run(&mut sound, &input, &QUANTUMS), input);
    }
}
