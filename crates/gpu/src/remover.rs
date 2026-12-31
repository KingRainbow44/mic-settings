use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use mic_settings_dsp::{FRAME_SAMPLES, Remover, RemoverControls, carried_on, crossfade};
use mic_settings_model::SelectiveRemover;

use crate::error::GpuError;
use crate::event::FrameEvent;
use crate::exchange::{Exchange, Frame};

/// The delay of a `GpuRemover`, with the GPU and without.
pub const GPU_REMOVER_DELAY_SAMPLES: u32 = 2 * FRAME_SAMPLES as u32;

const MISSES_UNTIL_THE_CPU: u32 = 10;
/// So many frames of ours without one of a newer stream mean that it's gone.
const QUIET_UNTIL_GONE: u32 = 10;
/// How many frames one stream can number before it reaches the numbers of the next one.
const NUMBERS_OF_A_STREAM: u64 = 1 << 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoverStatus {
    Off,
    /// Frames go out, and no answer came yet.
    Starting,
    Active,
    /// There is no GPU file, or it isn't one.
    NotAvailable,
    /// The answers stopped. Frames still go out, and one answer makes it active again.
    FellBackToCpu,
}

/// Shows the status of a remover that a chain already owns.
#[derive(Debug, Clone)]
pub struct StatusHandle(Arc<AtomicU32>);

impl StatusHandle {
    fn new(status: RemoverStatus) -> Self {
        Self(Arc::new(AtomicU32::new(status as u32)))
    }

    fn write(&self, status: RemoverStatus) {
        self.0.store(status as u32, Ordering::Relaxed);
    }

    pub fn read(&self) -> RemoverStatus {
        let status = self.0.load(Ordering::Relaxed);

        [
            RemoverStatus::Off,
            RemoverStatus::Starting,
            RemoverStatus::Active,
            RemoverStatus::NotAvailable,
        ]
        .into_iter()
        .find(|known| *known as u32 == status)
        .unwrap_or(RemoverStatus::FellBackToCpu)
    }
}

/// Takes the helper's answers where they come in time, and the CPU model's sound everywhere else.
pub struct GpuRemover {
    cpu: SelectiveRemover,
    link: Option<Link>,
    status: RemoverStatus,
    shown_status: StatusHandle,
    missed_answers: u32,
    /// What the CPU model made of the frame that is heard next.
    held: Frame,
    is_gpu_heard: bool,
    /// The last frame we handed out, minus what the CPU model made of it.
    difference: Frame,
}

/// The audio side's end of the trade with the helper.
struct Link {
    exchange: Exchange,
    event: FrameEvent,
    number: u64,
    /// Should the helper have the last frame?
    is_wanted: bool,
    /// Was a switch on with that frame?
    is_cleaned: bool,
    /// The last request that we saw of a newer stream.
    newer_request: u64,
    /// Our frames since then.
    quiet_frames: u32,
}

impl Link {
    fn open(gpu_file: &Path, event_name: &str) -> Result<Self, GpuError> {
        let exchange = Exchange::open(gpu_file)?;
        let event = FrameEvent::for_audio(event_name)?;
        let number = first_number(exchange.layout().last_number());

        Ok(Self {
            exchange,
            event,
            number,
            is_wanted: false,
            is_cleaned: false,
            newer_request: 0,
            quiet_frames: QUIET_UNTIL_GONE,
        })
    }

    /// The answer to the last frame, if we want one and it is there.
    fn answer(&self) -> Option<Frame> {
        let answer = self.exchange.layout().read_answer(self.number);

        // Everybody may write into the file, and one NaN would stay in the filters.
        answer.filter(|answer| self.is_wanted && answer.iter().all(|sample| sample.is_finite()))
    }

    fn send(&mut self, frame: &Frame, controls: &RemoverControls) {
        // Frames that stay here count too, so the helper sees that they are missing.
        self.number = self.number.wrapping_add(1);
        self.is_wanted = controls.use_gpu;
        self.is_cleaned = controls.remove_keyboard || controls.remove_mouse || controls.remove_hiss;
        if self.is_wanted && !self.is_newer_stream_there() {
            let layout = self.exchange.layout();
            layout.write_request(self.number, frame, controls);
            self.event.set();
        }
    }

    /// The newest stream has the helper, and our frames would only go over its own.
    fn is_newer_stream_there(&mut self) -> bool {
        let newest_request = self.exchange.layout().newest_request();
        let is_newer = stream_of(newest_request) > stream_of(self.number);
        if is_newer && newest_request > self.newer_request {
            self.newer_request = newest_request;
            self.quiet_frames = 0;
        } else {
            self.quiet_frames = self.quiet_frames.saturating_add(1);
        }

        self.quiet_frames < QUIET_UNTIL_GONE
    }
}

/// Above every number in the file, so no answer from before can be taken for one of ours.
fn first_number(last_in_file: u64) -> u64 {
    // Two streams that start together still see the same file.
    static LAST_STREAM: AtomicU64 = AtomicU64::new(0);
    LAST_STREAM.fetch_max(stream_of(last_in_file), Ordering::Relaxed);
    let stream = LAST_STREAM.fetch_add(1, Ordering::Relaxed) + 1;

    stream.wrapping_mul(NUMBERS_OF_A_STREAM)
}

/// A stream that opened later has a higher one.
fn stream_of(number: u64) -> u64 {
    number / NUMBERS_OF_A_STREAM
}

impl GpuRemover {
    /// For a normal thread. Without a good file it is the CPU model alone, just as late.
    pub fn open(cpu: SelectiveRemover, gpu_file: &Path, event_name: &str) -> Self {
        let link = Link::open(gpu_file, event_name).ok();
        let status = match link {
            Some(_) => RemoverStatus::Off,
            None => RemoverStatus::NotAvailable,
        };

        Self {
            cpu,
            link,
            status,
            shown_status: StatusHandle::new(status),
            missed_answers: 0,
            held: [0.0; FRAME_SAMPLES],
            is_gpu_heard: false,
            difference: [0.0; FRAME_SAMPLES],
        }
    }

    /// Take it before the chain gets the remover.
    pub fn status(&self) -> StatusHandle {
        self.shown_status.clone()
    }

    /// Gives back the answer to the last frame, if it should be heard, and sends this one.
    fn trade(&mut self, frame: &Frame, controls: &RemoverControls) -> Option<Frame> {
        let link = self.link.as_mut()?;
        let (was_wanted, was_cleaned) = (link.is_wanted, link.is_cleaned);
        let answer = link.answer().filter(|_| controls.use_gpu);
        link.send(frame, controls);

        self.missed_answers = match answer {
            None if was_wanted => self.missed_answers.saturating_add(1),
            None => self.missed_answers,
            Some(_) => 0,
        };
        self.status = match self.status {
            _ if !controls.use_gpu => RemoverStatus::Off,
            _ if answer.is_some() => RemoverStatus::Active,
            RemoverStatus::Off => RemoverStatus::Starting,
            RemoverStatus::Active if self.missed_answers >= MISSES_UNTIL_THE_CPU => {
                RemoverStatus::FellBackToCpu
            }
            same => same,
        };
        self.shown_status.write(self.status);

        // Only the CPU model leaves the sound untouched when there is nothing to remove.
        answer.filter(|_| was_cleaned)
    }

    fn mix(&mut self, from_cpu: &Frame, answer: Option<Frame>) -> Frame {
        let mut heard = answer.unwrap_or(*from_cpu);
        if answer.is_some() && !self.is_gpu_heard {
            crossfade(from_cpu, &mut heard);
        }
        if answer.is_none() && self.is_gpu_heard {
            // There is no GPU sound to fade out, so the last difference has to run out instead.
            let difference = carried_on(&self.difference);
            crossfade(&zip(from_cpu, &difference, |a, b| a + b), &mut heard);
        }
        self.is_gpu_heard = answer.is_some();
        self.difference = zip(&heard, from_cpu, |a, b| a - b);

        heard
    }
}

fn zip(one: &Frame, other: &Frame, join: impl Fn(f32, f32) -> f32) -> Frame {
    std::array::from_fn(|index| join(one[index], other[index]))
}

impl Remover for GpuRemover {
    fn latency_samples(&self) -> u32 {
        GPU_REMOVER_DELAY_SAMPLES
    }

    fn process_frame(&mut self, frame: &mut [f32; FRAME_SAMPLES], controls: &RemoverControls) {
        let answer = self.trade(frame, controls);
        self.cpu.process_frame(frame, controls);
        let from_cpu = std::mem::replace(&mut self.held, *frame);

        *frame = self.mix(&from_cpu, answer);
    }

    fn reset(&mut self) {
        self.cpu.reset();
        self.held.fill(0.0);
        self.difference.fill(0.0);
        self.is_gpu_heard = false;
        if let Some(link) = &mut self.link {
            // The jump tells the helper to start over, and the last answer is for old sound.
            link.number = link.number.wrapping_add(1);
            link.is_wanted = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use mic_settings_dsp::{Chain, ChainParams};

    use super::*;
    use crate::allocation_count::allocator_calls;
    use crate::exchange::slot_of;
    use crate::helper::Helper;
    use crate::test_folder::TestFolder;

    const SMALL_WEIGHTS: &[u8] = include_bytes!("../../model/tests/golden/small_weights.bin");
    const GPU_ON: RemoverControls = RemoverControls {
        remove_keyboard: true,
        remove_mouse: false,
        remove_hiss: false,
        use_gpu: true,
    };
    const GPU_OFF: RemoverControls = RemoverControls { use_gpu: false, ..GPU_ON };
    /// What the windows of the CPU model round off.
    const ROUNDING: f32 = 1.0e-6;

    /// A CPU model that takes nothing away, so each source is easy to tell.
    fn harmless_model() -> SelectiveRemover {
        const FIRST_WEIGHT: usize = 8 + 4 * (12 + 20);
        const GAIN_BIAS: usize = 20;
        const FILTER: usize = (24 + 1) * 2 * 5 * 32;
        let mut file = SMALL_WEIGHTS.to_vec();
        file[FIRST_WEIGHT..].fill(0);
        let first_bias = file.len() - 4 * (FILTER + GAIN_BIAS);
        for bias in file[first_bias..][..4 * GAIN_BIAS].as_chunks_mut::<4>().0 {
            // So large that the gain is one.
            *bias = 100.0_f32.to_le_bytes();
        }

        SelectiveRemover::from_weights(&file).unwrap()
    }

    #[track_caller]
    fn assert_heard(heard: &Frame, expected: f32) {
        let is_close = |sample: &f32| (sample - expected).abs() < ROUNDING;
        assert!(heard.iter().all(is_close), "{expected}, not {heard:?}");
    }

    /// A remover and a helper that answers whenever the test says so.
    struct Bench {
        remover: GpuRemover,
        status: StatusHandle,
        helper: Helper,
        folder: TestFolder,
    }

    impl Bench {
        fn new() -> Self {
            let folder = TestFolder::new();
            let remover = open(&folder);
            let status = remover.status();
            let helper = Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();

            Self { remover, status, helper, folder }
        }

        fn hear(&mut self, input: f32, controls: &RemoverControls) -> Frame {
            let mut frame = [input; FRAME_SAMPLES];
            self.remover.process_frame(&mut frame, controls);

            frame
        }

        fn answer(&mut self, answer: f32) -> u64 {
            let number = self.helper.take().unwrap().number;
            self.helper.answer(number, &[answer; FRAME_SAMPLES]);

            number
        }

        /// The helper is there, and its sound is heard.
        fn active() -> Self {
            let mut bench = Self::new();
            for _ in 0..4 {
                bench.hear(0.25, &GPU_ON);
                bench.answer(0.5);
            }
            assert_eq!(bench.status.read(), RemoverStatus::Active);

            bench
        }
    }

    fn open(folder: &TestFolder) -> GpuRemover {
        GpuRemover::open(harmless_model(), &folder.gpu_file(), &folder.event_name)
    }

    #[test]
    fn a_frame_never_allocates_or_frees() {
        let mut bench = Bench::new();
        let mut alone = open(&bench.folder);
        alone.link = None;
        let answers = [true, false, true].map(|is_there| [is_there; 12]);
        let mut seen = Vec::new();
        for (index, is_there) in answers.into_iter().flatten().enumerate() {
            let controls = if index == 30 { GPU_OFF } else { GPU_ON };
            let mut frame = [0.1; FRAME_SAMPLES];
            let calls = allocator_calls(|| {
                bench.remover.process_frame(&mut frame, &controls);
                alone.process_frame(&mut frame, &controls);
            });
            assert_eq!(calls, 0, "frame {index}");

            seen.push(bench.status.read());
            if is_there && controls.use_gpu {
                bench.answer(0.5);
            }
        }
        assert_eq!(allocator_calls(|| bench.remover.reset()), 0);
        assert!(seen.contains(&RemoverStatus::Active));
        assert!(seen.contains(&RemoverStatus::FellBackToCpu));
        assert!(seen.contains(&RemoverStatus::Off));
    }

    #[test]
    fn the_delay_is_two_frames_whatever_the_helper_does() {
        const IMPULSE_AT: usize = 1_000;
        let mut input = vec![0.0; 10 * FRAME_SAMPLES];
        input[IMPULSE_AT] = 0.5;
        for (gpu_enabled, is_helped) in [(false, false), (true, false), (true, true)] {
            let Bench { remover, mut helper, status, folder: _folder } = Bench::new();
            assert_eq!(remover.latency_samples(), 960);
            let mut chain = Chain::without_queue(Box::new(remover));
            chain.set_params(&ChainParams {
                highpass_enabled: false,
                gpu_enabled,
                ..ChainParams::default()
            });
            assert_eq!(chain.latency_samples(), 960);

            let mut output = vec![0.0; input.len()];
            let mut last = [0.0; FRAME_SAMPLES];
            for (input, output) in input.chunks(480).zip(output.chunks_mut(480)) {
                chain.process(input, output);
                if is_helped {
                    // Like the real one, its sound is late by a frame.
                    let request = helper.take().unwrap();
                    helper.answer(request.number, &last);
                    last = request.samples;
                }
            }
            assert_eq!(status.read() == RemoverStatus::Active, is_helped);
            let mut expected = vec![0.0; input.len()];
            expected[IMPULSE_AT + 960] = 0.5;
            let mut pairs = output.iter().zip(&expected);
            assert!(pairs.all(|(heard, expected)| (heard - expected).abs() < ROUNDING));
        }
    }

    #[test]
    fn answers_in_time_are_heard_sample_for_sample() {
        let mut bench = Bench::active();
        for index in 0..100 {
            let answer: Frame = std::array::from_fn(|n| ((index * 480 + n) as f32 * 0.7).sin());
            bench.hear(0.25, &GPU_ON);
            let number = bench.helper.take().unwrap().number;
            bench.helper.answer(number, &answer);
            let mut heard = [0.25; FRAME_SAMPLES];
            bench.remover.process_frame(&mut heard, &GPU_ON);

            assert!(heard == answer);
            bench.answer(0.5);
        }
    }

    #[test]
    fn a_missing_answer_fades_to_the_cpu_and_the_next_one_fades_back() {
        let mut bench = Bench::active();
        assert_eq!(bench.hear(0.25, &GPU_ON), [0.5; FRAME_SAMPLES]);

        let to_cpu = bench.hear(0.25, &GPU_ON);
        assert!(to_cpu.is_sorted_by(|before, after| *after < before + ROUNDING));
        assert!(to_cpu[0] > 0.499 && to_cpu[FRAME_SAMPLES - 1] < 0.25 + ROUNDING);
        assert_heard(&bench.hear(0.25, &GPU_ON), 0.25);

        bench.answer(0.5);
        let to_gpu = bench.hear(0.25, &GPU_ON);
        assert!(to_gpu.is_sorted_by(|before, after| *before < after + ROUNDING));
        assert!(to_gpu[0] < 0.251 && to_gpu[FRAME_SAMPLES - 1] == 0.5);
        bench.answer(0.5);
        assert_eq!(bench.hear(0.25, &GPU_ON), [0.5; FRAME_SAMPLES]);
    }

    #[test]
    fn with_every_switch_off_the_sound_is_untouched_and_the_helper_stays_busy() {
        const ALL_OFF: RemoverControls = RemoverControls { remove_keyboard: false, ..GPU_ON };
        let mut bench = Bench::active();
        // Answers belong to the switches that their frame was sent with.
        assert_eq!(bench.hear(0.25, &ALL_OFF), [0.5; FRAME_SAMPLES]);
        bench.answer(0.9);
        let to_cpu = bench.hear(0.25, &ALL_OFF);
        assert!(to_cpu[0] > 0.499 && to_cpu[FRAME_SAMPLES - 1] < 0.25 + ROUNDING);
        for _ in 0..20 {
            bench.answer(0.9);
            assert_eq!(bench.hear(0.25, &ALL_OFF), [0.25; FRAME_SAMPLES]);
            assert_eq!(bench.status.read(), RemoverStatus::Active);
        }

        bench.answer(0.9);
        assert_eq!(bench.hear(0.25, &GPU_ON), [0.25; FRAME_SAMPLES]);
        bench.answer(0.5);
        let to_gpu = bench.hear(0.25, &GPU_ON);
        assert!(to_gpu[0] < 0.251 && to_gpu[FRAME_SAMPLES - 1] == 0.5);
        bench.answer(0.5);
        assert_eq!(bench.hear(0.25, &GPU_ON), [0.5; FRAME_SAMPLES]);
    }

    /// How sharply the sound bends at its sharpest place. A smooth tone hardly bends, a click does.
    fn sharpest_bend(sound: &[f32]) -> f32 {
        let bends = sound
            .windows(3)
            .map(|near| near[0] - 2.0 * near[1] + near[2]);
        bends.map(f32::abs).fold(0.0, f32::max)
    }

    #[test]
    fn no_change_between_gpu_and_cpu_clicks() {
        const FRAMES: usize = 40;
        /// Times the bend of the tone itself.
        const MOST: f32 = 5.0;
        // The helper makes the tone louder, and it is there for some frames only.
        let is_there = |frame: usize| frame > 4 && !matches!(frame, 9 | 14 | 15 | 20..=32);

        for frequency_hz in [110.0, 250.0, 730.0] {
            let tone: Vec<f32> = (0..FRAMES * FRAME_SAMPLES)
                .map(|n| 0.2 * (std::f32::consts::TAU * frequency_hz * n as f32 / 48_000.0).sin())
                .collect();
            let mut bench = Bench::new();
            let mut last = [0.0; FRAME_SAMPLES];
            let (mut output, mut cut) = (Vec::new(), Vec::new());
            let mut held_for_cut = [0.0; FRAME_SAMPLES];
            for (index, input) in tone.as_chunks::<FRAME_SAMPLES>().0.iter().enumerate() {
                let mut frame = *input;
                bench.remover.process_frame(&mut frame, &GPU_ON);
                output.extend(frame);
                cut.extend(held_for_cut);

                let number = bench.helper.take().unwrap().number;
                held_for_cut = last;
                if is_there(index) {
                    held_for_cut = last.map(|sample| 2.0 * sample);
                    bench.helper.answer(number, &held_for_cut);
                }
                last = *input;
            }

            // The first frames hold the start of the tone, and that is a corner of its own.
            let bend = |sound: &[f32]| sharpest_bend(&sound[3 * 480..]) / sharpest_bend(&tone);
            assert_eq!(bench.status.read(), RemoverStatus::Active);
            assert!(bend(&output) < MOST, "{frequency_hz} Hz: {}", bend(&output));
            assert!(bend(&cut) > 4.0 * MOST, "the measure misses a hard jump");
        }
    }

    #[test]
    fn the_status_tells_what_the_helper_does() {
        let mut bench = Bench::new();
        assert_eq!(bench.status.read(), RemoverStatus::Off);
        bench.hear(0.1, &GPU_OFF);
        assert_eq!(bench.status.read(), RemoverStatus::Off);
        // A helper that takes its time to start hasn't failed.
        for _ in 0..50 {
            bench.hear(0.1, &GPU_ON);
            assert_eq!(bench.status.read(), RemoverStatus::Starting);
        }

        for _ in 0..3 {
            bench.answer(0.5);
            for _ in 0..10 {
                bench.hear(0.1, &GPU_ON);
                assert_eq!(bench.status.read(), RemoverStatus::Active);
            }
            for _ in 0..5 {
                bench.hear(0.1, &GPU_ON);
                assert_eq!(bench.status.read(), RemoverStatus::FellBackToCpu);
            }
        }

        // One answer in ten frames is enough, and it isn't a row of ten any more.
        for _ in 0..5 {
            bench.answer(0.5);
            for _ in 0..10 {
                bench.hear(0.1, &GPU_ON);
                assert_eq!(bench.status.read(), RemoverStatus::Active);
            }
        }
        bench.hear(0.1, &GPU_OFF);
        assert_eq!(bench.status.read(), RemoverStatus::Off);
        bench.hear(0.1, &GPU_ON);
        assert_eq!(bench.status.read(), RemoverStatus::Starting);
    }

    #[test]
    fn an_answer_to_another_frame_is_never_heard() {
        let mut bench = Bench::new();
        bench.hear(0.25, &GPU_ON);
        bench.hear(0.25, &GPU_ON);
        for _ in 0..12 {
            // Every slot but the right one, and the right slot with the number of its last use.
            let number = bench.helper.take().unwrap().number;
            for wrong in [
                number + 4_000,
                number - 4,
                number - 3,
                number - 2,
                number - 1,
                0,
            ] {
                bench.helper.answer(wrong, &[0.9; FRAME_SAMPLES]);
            }
            assert_heard(&bench.hear(0.25, &GPU_ON), 0.25);
            assert_eq!(bench.status.read(), RemoverStatus::Starting);
        }

        // The right number, one frame too late.
        let late = bench.helper.take().unwrap().number;
        bench.hear(0.25, &GPU_ON);
        bench.helper.answer(late, &[0.9; FRAME_SAMPLES]);
        assert_heard(&bench.hear(0.25, &GPU_ON), 0.25);
    }

    #[test]
    fn a_helper_that_dies_in_the_middle_of_an_answer_does_no_harm() {
        let mut bench = Bench::active();
        bench.hear(0.25, &GPU_ON);
        let number = bench.helper.take().unwrap().number;
        let exchange = Exchange::open(&bench.folder.gpu_file()).unwrap();
        let slot = &exchange.layout().answers[slot_of(number)];
        let death = catch_unwind(AssertUnwindSafe(|| {
            slot.sequence
                .write_whole(number, || panic!("asked for by the test"));
        }));
        assert!(death.is_err());
        let Bench { mut remover, status, helper, folder } = bench;
        drop(helper);

        let mut heard = [0.25; FRAME_SAMPLES];
        remover.process_frame(&mut heard, &GPU_ON);
        assert!((heard[FRAME_SAMPLES - 1] - 0.25).abs() < ROUNDING);
        for _ in 0..9 {
            heard.fill(0.25);
            remover.process_frame(&mut heard, &GPU_ON);
            assert_heard(&heard, 0.25);
        }
        assert_eq!(status.read(), RemoverStatus::FellBackToCpu);

        // The next helper carries on where that one stopped.
        let helper = Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();
        let mut bench = Bench { remover, status, helper, folder };
        bench.answer(0.5);
        bench.hear(0.25, &GPU_ON);
        assert_eq!(bench.status.read(), RemoverStatus::Active);
    }

    #[test]
    fn a_broken_answer_is_no_answer() {
        for broken in [f32::NAN, f32::INFINITY] {
            let mut bench = Bench::new();
            for _ in 0..3 {
                bench.hear(0.25, &GPU_ON);
                bench.answer(broken);
            }
            assert_heard(&bench.hear(0.25, &GPU_ON), 0.25);
            assert_eq!(bench.status.read(), RemoverStatus::Starting);
        }
    }

    #[test]
    fn a_remover_with_the_gpu_off_sends_nothing() {
        let mut bench = Bench::new();
        for _ in 0..5 {
            bench.hear(0.1, &GPU_OFF);
        }
        assert_eq!(bench.helper.take(), None);
        assert!(!bench.helper.wait(std::time::Duration::ZERO).unwrap());

        bench.hear(0.1, &GPU_ON);
        assert!(bench.helper.take().is_some());
        assert_eq!(
            bench.helper.wait(std::time::Duration::ZERO).unwrap(),
            cfg!(windows)
        );
        bench.hear(0.1, &GPU_OFF);
        assert_eq!(bench.helper.take(), None);
    }

    #[test]
    fn without_a_good_file_the_cpu_model_is_heard() {
        let folder = TestFolder::new();
        std::fs::write(folder.gpu_file(), "broken").unwrap();
        let mut remover = open(&folder);
        let status = remover.status();
        for controls in [GPU_OFF, GPU_ON, GPU_ON, GPU_ON] {
            assert_eq!(status.read(), RemoverStatus::NotAvailable);
            let mut frame = [0.25; FRAME_SAMPLES];
            remover.process_frame(&mut frame, &controls);
            if controls == GPU_OFF {
                assert_eq!(frame, [0.0; FRAME_SAMPLES]);
            }
        }
        let mut frame = [0.0; FRAME_SAMPLES];
        remover.process_frame(&mut frame, &GPU_ON);
        assert_heard(&frame, 0.25);
        assert_eq!(status.read(), RemoverStatus::NotAvailable);
        assert_eq!(remover.latency_samples(), 960);
    }

    #[test]
    fn a_reset_forgets_the_sound_and_shows_the_helper_a_jump() {
        let mut bench = Bench::active();
        bench.hear(0.25, &GPU_ON);
        let before = bench.answer(0.5);
        bench.remover.reset();

        // Not even the answer that was ready is heard, it's from before.
        assert_heard(&bench.hear(0.1, &GPU_ON), 0.0);
        assert_heard(&bench.hear(0.1, &GPU_ON), 0.0);
        assert_heard(&bench.hear(0.1, &GPU_ON), 0.1);
        assert_eq!(bench.helper.take().unwrap().number, before + 4);
    }

    #[test]
    fn the_newest_stream_has_the_helper_whoever_comes_first_in_a_period() {
        for is_newest_first in [false, true] {
            for frames_ahead in 0..4 {
                let mut bench = Bench::active();
                let mut older = open(&bench.folder);
                for _ in 0..frames_ahead {
                    older.process_frame(&mut [0.1; FRAME_SAMPLES], &GPU_ON);
                }

                let mut newest = open(&bench.folder);
                for _ in 0..30 {
                    let mut heard = [0.1; FRAME_SAMPLES];
                    if is_newest_first {
                        newest.process_frame(&mut [0.1; FRAME_SAMPLES], &GPU_ON);
                    }
                    older.process_frame(&mut heard, &GPU_ON);
                    if !is_newest_first {
                        newest.process_frame(&mut [0.1; FRAME_SAMPLES], &GPU_ON);
                    }
                    assert!(heard.iter().all(|sample| *sample < 0.1 + ROUNDING));
                    bench.answer(0.9);
                }
                let case = format!("newest first {is_newest_first}, {frames_ahead} ahead");
                assert_eq!(newest.status().read(), RemoverStatus::Active, "{case}");
                assert_eq!(older.status().read(), RemoverStatus::Starting, "{case}");
            }
        }
    }

    #[test]
    fn a_stream_gets_the_helper_back_when_the_newer_one_is_gone() {
        let mut bench = Bench::active();
        let mut newer = open(&bench.folder);
        for _ in 0..20 {
            newer.process_frame(&mut [0.1; FRAME_SAMPLES], &GPU_ON);
            bench.answer(0.9);
            bench.hear(0.25, &GPU_ON);
        }
        assert_eq!(bench.status.read(), RemoverStatus::FellBackToCpu);
        assert_heard(&bench.hear(0.25, &GPU_ON), 0.25);

        drop(newer);
        for _ in 0..QUIET_UNTIL_GONE + 4 {
            bench.hear(0.25, &GPU_ON);
        }
        bench.answer(0.5);
        assert_eq!(bench.hear(0.25, &GPU_ON)[FRAME_SAMPLES - 1], 0.5);
        assert_eq!(bench.status.read(), RemoverStatus::Active);
    }

    #[cfg(windows)]
    #[test]
    fn a_helper_on_its_own_thread_is_woken_for_every_frame() {
        use std::sync::mpsc::channel;
        use std::thread;
        use std::time::Duration;

        const FRAMES: usize = 200;
        let Bench { mut remover, status, mut helper, folder: _folder } = Bench::new();
        let (answered, answers) = channel();
        let thread = thread::spawn(move || {
            for _ in 0..FRAMES {
                assert!(helper.wait(Duration::from_secs(10)).unwrap());
                let request = helper.take().unwrap();
                helper.answer(request.number, &request.samples.map(|sample| -sample));
                answered.send(()).unwrap();
            }
        });
        for index in 0..FRAMES {
            let mut heard = [index as f32; FRAME_SAMPLES];
            remover.process_frame(&mut heard, &GPU_ON);
            answers.recv_timeout(Duration::from_secs(10)).unwrap();
            if index > 1 {
                assert_eq!(status.read(), RemoverStatus::Active);
                assert_eq!(heard, [1.0 - index as f32; FRAME_SAMPLES]);
            }
        }
        thread.join().unwrap();
    }
}
