use std::f32::consts::TAU;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use mic_settings_devices::{
    CaptureDevice, DeviceError, DeviceFormat, DeviceId, DeviceState, RecorderState, StreamState,
};
use mic_settings_dsp::{Chain, ChainParams, FRAME_SAMPLES, NullRemover, SAMPLE_RATE_HZ};
use mic_settings_state::{Engine, GpuStatus, StateWriter};

use crate::setup::verdict::{Cause, Remarks, Verdict};
use crate::ui::model::{
    Called, Daemon, Endpoint, GpuTools, HelperCall, Installation, Listener, Running, SetupReading,
    SetupTools, Step, StepState, System,
};

const FRAME: Duration = Duration::from_millis(10);
/// The made-up microphone that another app holds for itself.
const GOOD_MICROPHONE: &str = "Microphone (Demo K669)";
const BUSY_MICROPHONE: &str = "Headset (Demo)";

/// The real engine on a made-up sound, so the page has a host to talk to.
pub struct DemoHost {
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DemoHost {
    /// Makes the state file too, as the setup would.
    pub fn start(state_file: &Path) -> anyhow::Result<Self> {
        let block = StateWriter::create(state_file, &ChainParams::default())
            .context("could not make the state file of the demo")?;
        let mut engine = Engine::open(Chain::new(Box::new(NullRemover)), state_file);
        engine.set_host_sample_rate_hz(SAMPLE_RATE_HZ);

        let stopping = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("demo host".to_owned())
            .spawn({
                let stopping = stopping.clone();
                move || run(&mut engine, &block, &stopping)
            })
            .context("could not start the demo")?;

        Ok(Self { stopping, thread: Some(thread) })
    }
}

impl Drop for DemoHost {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Only reads from `block`, the window is the one that writes.
fn run(engine: &mut Engine, block: &StateWriter, stopping: &AtomicBool) {
    let mut sound = MadeUpSound::new();
    let mut gpu = MadeUpGpu::new(Instant::now());
    let report = engine.report();
    let mut next_frame_at = Instant::now();
    while !stopping.load(Ordering::Acquire) {
        let mut input = [0.0; FRAME_SAMPLES];
        input.fill_with(|| sound.next_sample());
        engine.process(&input, &mut [0.0; FRAME_SAMPLES]);
        if let Ok(params) = block.read_params() {
            report.set_gpu_status(gpu.follow(params.gpu_enabled, Instant::now()));
        }

        next_frame_at += FRAME;
        thread::sleep(next_frame_at.saturating_duration_since(Instant::now()));
    }
}

/// What the GPU does after a press of its switch. Each time it is turned on, the next one plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuStory {
    Works,
    IsMissing,
    StopsAnswering,
    IsNotFreed,
}

const GPU_STORIES: [GpuStory; 4] = [
    GpuStory::Works,
    GpuStory::IsMissing,
    GpuStory::StopsAnswering,
    GpuStory::IsNotFreed,
];

impl GpuStory {
    /// `elapsed` is the time since the last press.
    fn status(self, is_on: bool, elapsed: Duration) -> GpuStatus {
        const A_MOMENT: Duration = Duration::from_secs(1);
        const A_WHILE: Duration = Duration::from_secs(6);

        match (self, is_on) {
            (_, true) if elapsed < A_MOMENT => GpuStatus::Starting,
            (Self::Works | Self::IsNotFreed, true) => GpuStatus::Active,
            (Self::IsMissing, true) => GpuStatus::NotAvailable,
            (Self::StopsAnswering, true) if elapsed < A_WHILE => GpuStatus::Active,
            (Self::StopsAnswering, true) => GpuStatus::FellBackToCpu,
            (Self::Works, false) if elapsed < A_MOMENT => GpuStatus::Active,
            (Self::IsNotFreed, false) if elapsed < A_WHILE => GpuStatus::Active,
            (_, false) => GpuStatus::Off,
        }
    }
}

/// There is no GPU in the demo, only its status.
struct MadeUpGpu {
    /// None until the switch is turned on for the first time.
    story: Option<GpuStory>,
    times_turned_on: usize,
    is_on: bool,
    pressed_at: Instant,
}

impl MadeUpGpu {
    fn new(now: Instant) -> Self {
        Self {
            story: None,
            times_turned_on: 0,
            is_on: false,
            pressed_at: now,
        }
    }

    fn follow(&mut self, is_on: bool, now: Instant) -> GpuStatus {
        if is_on != self.is_on {
            self.is_on = is_on;
            self.pressed_at = now;
            if is_on {
                self.story = Some(GPU_STORIES[self.times_turned_on % GPU_STORIES.len()]);
                self.times_turned_on += 1;
            }
        }

        let elapsed = now.duration_since(self.pressed_at);
        self.story
            .map_or(GpuStatus::Off, |story| story.status(is_on, elapsed))
    }
}

/// Acts as if there were a helper. `DemoHost` plays what it does.
pub struct DemoGpu;

impl GpuTools for DemoGpu {
    fn call(&self, _call: HelperCall) -> anyhow::Result<Called> {
        Ok(Called::Done)
    }
}

/// Acts as if it listened. It opens no device and makes no sound.
pub struct DemoListener;

impl DemoListener {
    fn failure(microphone: &DeviceId) -> Option<DeviceError> {
        (microphone.as_str() == BUSY_MICROPHONE).then_some(DeviceError::InUse)
    }
}

impl Listener for DemoListener {
    fn record(
        &self,
        microphone: &DeviceId,
        length: Duration,
    ) -> Result<Running<RecorderState>, DeviceError> {
        let (failure, started_at) = (Self::failure(microphone), Instant::now());
        Ok(Box::new(move || match &failure {
            Some(error) => RecorderState::Failed(error.clone()),
            None => recorder_after(started_at.elapsed(), length),
        }))
    }

    fn monitor(&self, microphone: &DeviceId) -> Result<Running<StreamState>, DeviceError> {
        let failure = Self::failure(microphone);
        Ok(Box::new(move || match &failure {
            Some(error) => StreamState::Failed(error.clone()),
            None => StreamState::Running,
        }))
    }
}

fn recorder_after(elapsed: Duration, length: Duration) -> RecorderState {
    if elapsed < length {
        RecorderState::Recording { recorded: elapsed }
    } else if elapsed < length * 2 {
        RecorderState::Playing { played: elapsed - length }
    } else {
        RecorderState::Finished
    }
}

/// What the first installs do. Every later one works.
const INSTALL_STORIES: [Verdict; 2] = [
    Verdict::PermissionRefused,
    Verdict::RolledBack(Cause::NotLoaded),
];

/// A PC that no step really changes.
struct MadeUpPc {
    reading: SetupReading,
    installs: usize,
    /// When an update wipes the install, or the microphone moves to another port.
    trouble_at: Option<Instant>,
    /// What comes after the next good step.
    troubles: Vec<fn(Endpoint) -> Installation>,
}

impl MadeUpPc {
    const CALM: Duration = Duration::from_secs(10);

    fn new(system: System) -> Self {
        let microphone = Endpoint {
            id: DeviceId::new(GOOD_MICROPHONE),
            name: GOOD_MICROPHONE.to_owned(),
        };
        let reading = match system {
            System::Windows => SetupReading {
                installation: Installation::On(microphone),
                ..SetupReading::default()
            },
            System::Linux => SetupReading { daemon: Daemon::Running, ..SetupReading::default() },
        };

        Self {
            reading,
            installs: 0,
            trouble_at: None,
            troubles: vec![|to| Installation::Moved { to }, Installation::Wiped],
        }
    }

    fn read(&mut self, now: Instant) -> SetupReading {
        if self.trouble_at.is_some_and(|trouble_at| now >= trouble_at) {
            self.trouble_at = None;
            if let Installation::On(microphone) = &self.reading.installation
                && let Some(trouble) = self.troubles.pop()
            {
                self.reading.installation = trouble(microphone.clone());
            }
        }

        self.reading.clone()
    }

    fn finish(&mut self, step: &Step, now: Instant) -> Verdict {
        let installation = match step {
            Step::Install(microphone) => {
                self.installs += 1;
                if let Some(verdict) = INSTALL_STORIES.get(self.installs - 1) {
                    return *verdict;
                }
                Installation::On(microphone.clone())
            }
            Step::Move(microphone) => Installation::On(microphone.clone()),
            Step::Repair { .. } => match self.reading.installation.clone() {
                Installation::Wiped(microphone) | Installation::Moved { to: microphone } => {
                    Installation::On(microphone)
                }
                other => other,
            },
            Step::Uninstall { .. } => {
                self.reading.installation = Installation::Nowhere;
                self.trouble_at = None;
                return Verdict::Uninstalled;
            }
        };

        self.reading.installation = installation;
        // The page of the demo stays quiet until someone installs.
        if self.installs > 0 {
            self.trouble_at = Some(now + Self::CALM);
        }

        Verdict::Installed(Remarks::default())
    }
}

/// Acts as if it set this PC up. It starts no program and writes nothing.
pub struct DemoSetup(Arc<Mutex<MadeUpPc>>);

impl DemoSetup {
    const QUESTION: Duration = Duration::from_millis(1_500);
    const STEP: Duration = Duration::from_secs(4);

    pub fn new(system: System) -> Self {
        Self(Arc::new(Mutex::new(MadeUpPc::new(system))))
    }
}

fn lock(pc: &Mutex<MadeUpPc>) -> MutexGuard<'_, MadeUpPc> {
    pc.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SetupTools for DemoSetup {
    fn read(&self) -> SetupReading {
        lock(&self.0).read(Instant::now())
    }

    fn start(&self, step: &Step) -> Running<StepState> {
        let (pc, step, started_at) = (self.0.clone(), step.clone(), Instant::now());
        Box::new(move || match started_at.elapsed() {
            elapsed if elapsed < Self::QUESTION => StepState::WaitingForPermission,
            elapsed if elapsed < Self::STEP => StepState::Running,
            _ => {
                let (mut pc, now) = (lock(&pc), Instant::now());
                StepState::Ended {
                    verdict: pc.finish(&step, now),
                    reading: pc.read(now),
                }
            }
        })
    }
}

/// Syllables of a low voice with pauses, over a little hiss.
struct MadeUpSound {
    sample: u32,
    noise: u32,
}

impl MadeUpSound {
    const VOICE_HZ: f32 = 140.0;
    const SYLLABLES_HZ: f32 = 3.0;
    /// Three seconds of speech, one of silence.
    const SENTENCE_SECONDS: f32 = 4.0;
    const SPOKEN_SECONDS: f32 = 3.0;

    fn new() -> Self {
        Self { sample: 0, noise: 1 }
    }

    fn next_sample(&mut self) -> f32 {
        let seconds = self.sample as f32 / SAMPLE_RATE_HZ as f32;
        // Every part of the sound repeats after a sentence, so the start isn't heard.
        self.sample = (self.sample + 1) % (Self::SENTENCE_SECONDS as u32 * SAMPLE_RATE_HZ);

        let is_spoken = seconds < Self::SPOKEN_SECONDS;
        let syllable = (TAU * Self::SYLLABLES_HZ * seconds / 2.0).sin().abs();
        let loudness = if is_spoken { 0.4 * syllable } else { 0.0 };
        let voice: f32 = (1..=4u8)
            .map(f32::from)
            .map(|harmonic| (TAU * Self::VOICE_HZ * harmonic * seconds).sin() / harmonic)
            .sum();

        loudness * voice + 0.002 * self.next_noise()
    }

    /// A xorshift generator, from -1 to 1.
    fn next_noise(&mut self) -> f32 {
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 17;
        self.noise ^= self.noise << 5;
        self.noise as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// One that works, one that is busy and one with a wrong format.
pub fn microphones() -> Vec<CaptureDevice> {
    let microphone = |name: &str, rate_hz| CaptureDevice {
        id: DeviceId::new(name),
        name: name.to_owned(),
        is_default: false,
        state: DeviceState::Active,
        format: Some(DeviceFormat { rate_hz, channels: 1, bits: 16 }),
    };
    let mut microphones = vec![
        microphone(GOOD_MICROPHONE, 48_000),
        microphone(BUSY_MICROPHONE, 48_000),
        microphone("Webcam (Demo, 44.1 kHz)", 44_100),
    ];
    microphones[0].is_default = true;

    microphones
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::model::Files;
    use crate::ui::scratch_folder::ScratchFolder;

    #[test]
    fn the_made_up_sound_speaks_and_pauses_within_full_scale() {
        let mut sound = MadeUpSound::new();
        let mut loudest_of = |seconds: u32| {
            let samples = (0..seconds * SAMPLE_RATE_HZ).map(|_| sound.next_sample().abs());
            samples.fold(0.0_f32, f32::max)
        };

        let speech = loudest_of(3);
        let pause = loudest_of(1);

        assert!((0.1..1.0).contains(&speech), "{speech}");
        assert!(pause < 0.01, "{pause}");
    }

    #[test]
    fn the_made_up_gpu_plays_every_status_in_four_rounds() {
        let start = Instant::now();
        let mut gpu = MadeUpGpu::new(start);
        assert_eq!(gpu.follow(false, start), GpuStatus::Off);

        let mut now = start;
        let mut statuses_after = |is_on| {
            now += Duration::from_secs(10);
            [0, 1_500, 7_000].map(|elapsed| gpu.follow(is_on, now + Duration::from_millis(elapsed)))
        };
        let (off, starting, active) = (GpuStatus::Off, GpuStatus::Starting, GpuStatus::Active);
        let (missing, fell_back) = (GpuStatus::NotAvailable, GpuStatus::FellBackToCpu);
        for (when_on, when_off) in [
            ([starting, active, active], [active, off, off]),
            ([starting, missing, missing], [off, off, off]),
            ([starting, active, fell_back], [off, off, off]),
            ([starting, active, active], [active, active, off]),
        ] {
            assert_eq!(statuses_after(true), when_on);
            assert_eq!(statuses_after(false), when_off);
        }
    }

    #[test]
    fn the_made_up_pc_plays_every_setup_story() {
        let start = Instant::now();
        let later = |minutes: u64| start + Duration::from_secs(60 * minutes);
        let desk = || Endpoint {
            id: DeviceId::new(GOOD_MICROPHONE),
            name: GOOD_MICROPHONE.to_owned(),
        };
        let name = || GOOD_MICROPHONE.to_owned();
        let worked = Verdict::Installed(Remarks::default());
        let mut pc = MadeUpPc::new(System::Windows);
        // Nothing happens to someone who only looks at the page.
        let on = Installation::On(desk());
        assert_eq!(pc.read(later(1)).installation, on);

        let uninstall = Step::Uninstall { name: name() };
        assert_eq!(pc.finish(&uninstall, later(1)), Verdict::Uninstalled);
        let install = Step::Install(desk());
        for verdict in INSTALL_STORIES {
            assert_eq!(pc.finish(&install, later(2)), verdict);
            assert_eq!(pc.read(later(3)).installation, Installation::Nowhere);
        }

        assert_eq!(pc.finish(&install, later(4)), worked);
        assert_eq!(pc.read(later(4)).installation, on);
        assert_eq!(pc.read(later(5)).installation, Installation::Wiped(desk()));
        let repair = Step::Repair { name: name() };
        assert_eq!(pc.finish(&repair, later(6)), worked);
        let moved = Installation::Moved { to: desk() };
        assert_eq!(pc.read(later(7)).installation, moved);
        assert_eq!(pc.finish(&repair, later(8)), worked);
        assert_eq!(pc.read(later(60)).installation, on);
    }

    #[test]
    fn the_made_up_recorder_records_plays_and_finishes() {
        let length = Duration::from_secs(10);
        let after = |seconds| recorder_after(Duration::from_secs(seconds), length);

        let recorded = Duration::from_secs(3);
        assert_eq!(after(3), RecorderState::Recording { recorded });
        let played = Duration::from_secs(2);
        assert_eq!(after(12), RecorderState::Playing { played });
        assert_eq!(after(20), RecorderState::Finished);
    }

    #[test]
    fn a_control_changes_what_the_engine_of_the_demo_does() {
        let folder = ScratchFolder::new().unwrap();
        let state_file = Files::in_folder(folder.path()).state;
        StateWriter::create(&state_file, &ChainParams::default()).unwrap();
        let mut engine = Engine::open(Chain::new(Box::new(NullRemover)), &state_file);
        let mut writer = StateWriter::open(&state_file).unwrap();
        let mut output_level = |params: ChainParams| {
            writer.write_params(&params).unwrap();
            let mut sound = MadeUpSound::new();
            for _ in 0..50 {
                let mut input = [0.0; FRAME_SAMPLES];
                input.fill_with(|| sound.next_sample());
                engine.process(&input, &mut [0.0; FRAME_SAMPLES]);
            }
            writer.read_report().meters.output_rms
        };

        let normal = output_level(ChainParams::default());
        let quiet = output_level(ChainParams { output_gain_db: -20.0, ..Default::default() });

        assert!(quiet < normal / 5.0, "{quiet} is not below {normal}");
    }
}
