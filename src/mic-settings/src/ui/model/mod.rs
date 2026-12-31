//! What the page shows and changes, without a window.

#[cfg(test)]
mod fake_gpu;
#[cfg(test)]
mod fake_listener;
#[cfg(test)]
mod fake_setup;
mod gpu;
mod gpu_helper;
mod levels;
mod listener;
mod microphones;
mod profiles;
mod setup;
mod setup_words;
mod sound_test;
mod status;
mod system_gpu;
mod system_setup;
mod tone;
mod words;

use std::env;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, ensure};
use mic_settings_devices::{CaptureDevice, DeviceId};
use mic_settings_dsp::ChainParams;
use mic_settings_state::{
    GpuStatus, HostSnapshot, HostStatus, Profile, Settings, StateError, StateWriter, TomlFileError,
    current_profile_file, profiles_folder, settings_file, state_file,
};
use thiserror::Error;
use tracing::warn;

#[cfg(test)]
pub use fake_gpu::FakeGpu;
#[cfg(test)]
pub use fake_listener::FakeListener;
#[cfg(test)]
pub use fake_setup::FakeSetup;
pub use gpu::GpuState;
use gpu::{Gpu, GpuFacts};
use gpu_helper::GpuHelper;
pub use gpu_helper::{Called, GpuTools, HelperAnswer, HelperCall, HelperJob, HelperState};
use levels::LevelFacts;
pub use levels::{Bar, InputLevel, LevelMeters, LevelRow, LevelText};
pub use listener::{Listener, Running, SystemListener};
pub use microphones::Choice;
use microphones::{MicrophoneState, Microphones};
pub use profiles::{NameCheck, ProfileAnswer, ProfileChoice, ProfileJob, ProfileName, Profiles};
use setup::{Around, ReadAnswer, ReadJob, Setup};
pub use setup::{
    Command, Endpoint, Fact, Installation, Press, SetupReading, SetupShown, SetupTools, Step,
    StepButton, StepKind, StepState,
};
pub use setup_words::{Notice, Question, SLOW};
pub use sound_test::TestShown;
use sound_test::{SoundTest, TestBlocker, TestFacts};
use status::{BlockState, SetupFacts, StatusFacts, daemon, is_first_use};
pub use status::{Daemon, Settled, Status, System};
pub use system_gpu::SystemGpu;
pub use system_setup::SystemSetup;
pub use tone::{BAND_NAMES, BandField, COMPRESSOR, Dial, Direction, HIGHPASS, LEVEL, Taken};
pub use words::{Mark, StatusAction, StatusWords, this_pc};

use crate::ui::tokens::{HEARTBEAT_LOST, LOOK_AGAIN, SAVE_AFTER, SAVE_AGAIN};

/// The files the window reads and writes.
#[derive(Clone, Debug)]
pub struct Files {
    pub state: PathBuf,
    pub current_profile: PathBuf,
    /// The folder with the user's own profiles.
    pub profiles: PathBuf,
    pub settings: PathBuf,
    /// This program, for the command that uninstalls it.
    pub program: PathBuf,
}

impl Files {
    pub fn of_this_user() -> anyhow::Result<Self> {
        Ok(Self {
            program: env::current_exe().context("could not find the path of this program")?,
            state: state_file()?,
            current_profile: current_profile_file()?,
            profiles: profiles_folder()?,
            settings: settings_file()?,
        })
    }

    pub fn in_folder(folder: &Path) -> Self {
        Self {
            state: folder.join("state.bin"),
            current_profile: folder.join("current.toml"),
            profiles: folder.join("profiles"),
            settings: folder.join("settings.toml"),
            program: folder.join("mic-settings.exe"),
        }
    }

    /// Where the setup keeps the old settings of Windows.
    fn backup(&self) -> PathBuf {
        self.state.with_file_name("backup")
    }
}

/// How Bypass and everything that shapes the sound are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Controls {
    /// Nothing is installed, so they would control nothing.
    NotDrawn,
    /// Closed until the setup step is done.
    Waiting,
    Disabled,
    Enabled,
}

impl Controls {
    pub fn are_disabled(self) -> bool {
        self != Self::Enabled
    }

    /// A disabled control gives its reason where its help line was.
    pub fn help(self, help: &'static str) -> &'static str {
        match self {
            Self::Enabled => help,
            Self::Waiting => "Wait until the setup step is done.",
            Self::Disabled | Self::NotDrawn => "Changes cannot be saved right now.",
        }
    }
}

/// Where the button of a setup step was pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskedIn {
    Status,
    Setup,
}

pub struct Model {
    system: System,
    files: Files,
    block: Block,
    params: ChainParams,
    profiles: Profiles,
    microphones: Microphones,
    setup: Setup,
    setup_facts: SetupFacts,
    /// The button in the status that started the last step, if it was one there.
    busy_in_status: Option<StatusAction>,
    report: HostSnapshot,
    heartbeat: Heartbeat,
    status: Settled<Status>,
    sound_test: SoundTest,
    gpu: Gpu,
    gpu_helper: GpuHelper,
    settings_restored: bool,
    save_due_at: Option<Instant>,
    unwritten_file: Option<PathBuf>,
    look_again_at: Instant,
}

impl Model {
    /// Shows what the state file holds now, and what was saved when there is none.
    pub fn open(
        system: System,
        files: Files,
        listener: Box<dyn Listener>,
        tools: Arc<dyn SetupTools>,
        gpu_tools: Arc<dyn GpuTools>,
        now: Instant,
    ) -> Self {
        let settings = saved_settings(&files);
        let mut block = Block::open(&files.state);
        let saved = saved_params(&files, &settings);
        let params = block.take_over(saved);
        let is_unsaved = params != saved && !has_refused_file(&files);
        let gpu = GpuFacts {
            has_helper: system.has_gpu_helper(),
            is_wanted: params.gpu_enabled,
            status: GpuStatus::Off,
            is_cleaning: false,
            helper: HelperState::Obeys,
        };
        let mut model = Self {
            system,
            block,
            params,
            profiles: Profiles::open(files.profiles.clone(), &params),
            files,
            microphones: Microphones::new(system, settings.microphone_id),
            setup: Setup::new(system, tools, now),
            setup_facts: SetupFacts::default(),
            busy_in_status: None,
            report: HostSnapshot::default(),
            heartbeat: Heartbeat::default(),
            status: Settled::new(Status::Ready),
            sound_test: SoundTest::new(listener),
            gpu: Gpu::new(&gpu, now),
            gpu_helper: GpuHelper::new(gpu_tools, now),
            settings_restored: false,
            save_due_at: is_unsaved.then(|| now + SAVE_AFTER),
            unwritten_file: None,
            look_again_at: now + LOOK_AGAIN,
        };
        model.read_report(now);
        model.show_status_at_once(now);

        model
    }

    pub fn params(&self) -> &ChainParams {
        &self.params
    }

    pub fn status(&self) -> &Status {
        self.status.shown()
    }

    pub fn status_words(&self) -> StatusWords {
        let words = StatusWords::new(self.status(), self.system, self.microphones.name());
        match self.busy_in_status {
            Some(action) if self.controls() == Controls::Waiting => {
                StatusWords { action: Some(action), is_busy: true, ..words }
            }
            _ => words,
        }
    }

    pub fn controls(&self) -> Controls {
        if self.is_first_use() {
            Controls::NotDrawn
        } else if self.setup_runs() || matches!(self.status(), Status::SetupRuns(_)) {
            Controls::Waiting
        } else if self.status().blocks_changes() || !self.takes_changes() {
            Controls::Disabled
        } else {
            Controls::Enabled
        }
    }

    pub fn system(&self) -> System {
        self.system
    }

    pub fn microphones(&self) -> &Microphones {
        &self.microphones
    }

    pub fn profiles(&self) -> &Profiles {
        &self.profiles
    }

    pub fn level_facts(&self, now: Instant) -> LevelFacts<'_> {
        LevelFacts {
            status: self.status(),
            report: self.report,
            frames_arrive: self.heartbeat.beats(now),
            params: &self.params,
        }
    }

    pub fn sound_test(&self) -> &TestShown {
        self.sound_test.shown()
    }

    /// Starts the test recording, or stops what the recorder does.
    pub fn press_recorder(&mut self, now: Instant) {
        let facts = self.test_facts(now);
        self.sound_test.press(&facts);
    }

    pub fn switch_monitor(&mut self, is_on: bool, now: Instant) {
        let facts = self.test_facts(now);
        self.sound_test.switch_monitor(is_on, &facts);
    }

    pub fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    /// Is the switch on, on a system that has one?
    pub fn wants_gpu(&self) -> bool {
        self.system.has_gpu_helper() && self.params.gpu_enabled
    }

    pub fn helper_due_at(&self) -> Option<Instant> {
        self.gpu_helper.due_at()
    }

    /// Hands out what the helper needs next. The caller runs it and reports with `helper_answered`.
    pub fn take_helper_job(&mut self, now: Instant) -> Option<HelperJob> {
        self.gpu_helper.take_job(now)
    }

    /// For a window that closes with the switch off, before the helper is gone.
    pub fn take_last_helper_job(&mut self) -> Option<HelperJob> {
        self.gpu_helper.take_last_job()
    }

    pub fn helper_answered(&mut self, answer: HelperAnswer, now: Instant) {
        self.gpu_helper.answered(answer);
        self.settle_status(now);
    }

    pub fn setup_runs(&self) -> bool {
        self.setup.runs()
    }

    fn is_first_use(&self) -> bool {
        is_first_use(self.system, &self.setup_facts.install, self.block.state())
    }

    /// Do we show what this PC says, and not only a guess?
    pub fn is_known(&self) -> bool {
        self.setup.is_known() && self.microphones.state() != MicrophoneState::Unknown
    }

    pub fn setup_shown(&self) -> SetupShown {
        self.setup.shown(&self.around_setup())
    }

    /// What to ask before a step, or nothing when it can't start now.
    pub fn setup_question(&self, kind: StepKind) -> Option<Question> {
        self.setup.question(kind, &self.around_setup())
    }

    fn around_setup(&self) -> Around<'_> {
        Around {
            is_first_use: self.is_first_use(),
            connected: self.microphones.connected(),
            chosen_name: self.microphones.name(),
            daemon: self.setup_facts.daemon,
            report: &self.report,
            program: self.files.program.display().to_string(),
        }
    }

    /// Does nothing while another step runs.
    pub fn start_step(&mut self, step: Step, asked_in: AskedIn, now: Instant) {
        if self.setup.runs() {
            return;
        }

        self.busy_in_status = match (asked_in, step.kind()) {
            (AskedIn::Status, StepKind::Repair) => Some(StatusAction::Repair),
            (AskedIn::Status, StepKind::Move) => Some(StatusAction::MoveHere),
            _ => None,
        };
        self.setup.start(step);
        self.settle_status(now);
    }

    /// Hands out a look at the setup when one is due. The caller reports with `setup_read`.
    pub fn take_setup_read(&mut self, now: Instant) -> Option<ReadJob> {
        self.setup.take_read(now)
    }

    pub fn setup_read(&mut self, answer: ReadAnswer, now: Instant) {
        let was_known = self.setup.is_known();
        self.setup.read(answer, now);
        self.show_installed_microphone();
        if was_known {
            self.settle_status(now);
        } else {
            self.show_status_at_once(now);
        }
    }

    /// Writes one whole set, or nothing when a value is outside its range.
    pub fn change(
        &mut self,
        edit: impl FnOnce(&mut ChainParams),
        now: Instant,
    ) -> anyhow::Result<()> {
        self.follow_uninstall(now);
        let mut params = self.params;
        edit(&mut params);
        params.check()?;
        ensure!(self.takes_changes(), "there is no state file to write to");
        if let Block::Open(writer) = &mut self.block {
            let written = writer.write_params(&params);
            if matches!(written, Err(StateError::Lock { .. })) {
                self.unwritten_file = Some(self.files.state.clone());
                self.save_due_at = Some(now + SAVE_AGAIN);
                self.settle_status(now);
            }
            written?;
        }

        self.params = params;
        self.save_due_at = Some(now + SAVE_AFTER);
        self.settle_status(now);

        Ok(())
    }

    /// The caller runs the job and reports with `profile_answered`.
    pub fn load_profile(&mut self, name: ProfileName) -> ProfileJob {
        self.profiles.load(name)
    }

    pub fn save_profile(&mut self, name: String) -> ProfileJob {
        let profile = Profile::new(&self.params).expect("only checked sets are kept");
        self.profiles.save(name, profile)
    }

    pub fn list_profiles(&self) -> ProfileJob {
        self.profiles.list()
    }

    /// A loaded profile goes into the sound as one set.
    pub fn profile_answered(&mut self, answer: ProfileAnswer, now: Instant) -> anyhow::Result<()> {
        match self.profiles.take(answer) {
            Some(profile) => self.change(|params| profile.apply_to(params), now),
            None => Ok(()),
        }
    }

    pub fn list_microphones(&mut self, devices: Vec<CaptureDevice>, now: Instant) {
        let is_first_list = self.microphones.state() == MicrophoneState::Unknown;
        let before = self.microphones.picked();
        self.microphones.list(devices);
        if self.microphones.picked() != before {
            self.save_due_at = Some(now + SAVE_AFTER);
        }

        if is_first_list {
            self.show_status_at_once(now);
        } else {
            self.settle_status(now);
        }
    }

    fn show_installed_microphone(&mut self) {
        if let Some(installed) = self.setup.installed() {
            self.microphones.show_installed(installed);
        }
    }

    pub fn pick_microphone(&mut self, id: &DeviceId, now: Instant) {
        self.microphones.pick(id);
        self.save_due_at = Some(now + SAVE_AFTER);
        self.settle_status(now);
    }

    /// Looks at the host, for the meters and the status. Returns whether the page changed.
    pub fn look(&mut self, now: Instant) -> bool {
        let (status, controls) = (self.status().clone(), self.controls());
        let (sound_test, gpu) = (self.sound_test().clone(), self.gpu.state());
        let setup = self.setup_shown();

        let backup = self.files.backup().display().to_string();
        if self.setup.look(&backup, now) {
            self.show_installed_microphone();
            // The step may have made a new state file.
            self.look_again_at = now;
        }
        if now >= self.look_again_at {
            self.look_again_at = now + LOOK_AGAIN;
            self.look_for_new_block(now);
        }
        self.read_report(now);
        self.settle_status(now);

        *self.status() != status
            || self.controls() != controls
            || *self.sound_test() != sound_test
            || self.gpu.state() != gpu
            || self.setup_shown() != setup
    }

    /// Makes the state file again from the last saved settings.
    pub fn restore_settings(&mut self, now: Instant) -> anyhow::Result<()> {
        let params = saved_params(&self.files, &saved_settings(&self.files));
        let writer = StateWriter::create(&self.files.state, &params)
            .context("could not restore the settings")?;

        self.block = Block::Open(writer);
        self.params = params;
        self.settings_restored = true;
        self.settle_status(now);

        Ok(())
    }

    pub fn save_due_at(&self) -> Option<Instant> {
        self.save_due_at
    }

    /// Hands out what isn't on disk yet. The caller runs it and reports with `saved`.
    pub fn take_save(&mut self) -> Option<SaveJob> {
        self.save_due_at.take()?;
        let profile = Profile::new(&self.params).expect("only checked sets are kept");

        Some(SaveJob {
            profile,
            settings: Settings {
                bypass: self.params.bypass,
                gpu_enabled: self.params.gpu_enabled && !self.has_missed_uninstall(),
                microphone_id: self.microphones.picked(),
            },
            files: self.files.clone(),
        })
    }

    pub fn saved(&mut self, result: Result<(), SaveError>, now: Instant) {
        self.unwritten_file = match result {
            Ok(()) => None,
            Err(error) => {
                let file = error.file.clone();
                let error = anyhow::Error::from(error);
                warn!("the settings are not saved, trying again: {error:#}");
                // A newer change may already wait for its own turn.
                self.save_due_at.get_or_insert(now + SAVE_AGAIN);
                Some(file)
            }
        };
        self.settle_status(now);
    }

    /// The daemon starts with what was saved, so Linux takes changes without a state file.
    fn takes_changes(&self) -> bool {
        match self.block.state() {
            BlockState::Open => true,
            BlockState::Missing => self.system == System::Linux,
            BlockState::Damaged | BlockState::Refused => false,
        }
    }

    /// A setup or a daemon that started makes a new file, and the old mapping leads nowhere.
    fn look_for_new_block(&mut self, now: Instant) {
        let is_in_use = self.heartbeat.beats(now);
        if !is_in_use {
            self.block = Block::open(&self.files.state);
        }
        // Order matters: what we write below must not turn the GPU on again.
        self.follow_uninstall(now);
        if is_in_use {
            return;
        }

        let shown = self.params;
        if let Block::Open(writer) = &mut self.block
            && writer.read_params() != Ok(shown)
            && let Err(error) = writer.write_params(&shown)
        {
            let error = anyhow::Error::from(error);
            warn!("could not write to the new state file: {error:#}");
        }
    }

    fn follow_uninstall(&mut self, now: Instant) {
        if self.has_missed_uninstall() {
            self.params.gpu_enabled = false;
            self.save_due_at = Some(now + SAVE_AFTER);
        }
    }

    /// An uninstall turns the GPU off, and one in a terminal may be over before we ask.
    fn has_missed_uninstall(&self) -> bool {
        let is_off = matches!(
            &self.block,
            Block::Open(writer) if writer.read_params().is_ok_and(|held| !held.gpu_enabled)
        );

        self.wants_gpu() && (is_off || self.setup.is_nowhere())
    }

    fn read_report(&mut self, now: Instant) {
        self.report = match &self.block {
            Block::Open(writer) => writer.read_report(),
            _ => HostSnapshot::default(),
        };
        self.heartbeat.see(self.report.frames_processed, now);
        if self.heartbeat.beats(now) && self.report.host_status == HostStatus::Running {
            self.settings_restored = false;
        }
    }

    /// For news about what was only a guess, so it doesn't have to hold.
    fn show_status_at_once(&mut self, now: Instant) {
        self.follow_setup(now);
        self.status = Settled::new(Status::of(&self.facts(now)));
        self.follow_status(now);
    }

    fn follow_setup(&mut self, now: Instant) {
        self.setup_facts = self.setup.facts(self.microphones.chosen_id());
        self.setup_facts.daemon = daemon(&self.facts(now));
    }

    fn settle_status(&mut self, now: Instant) {
        self.follow_setup(now);
        let status = Status::of(&self.facts(now));
        self.status.see(status, now);
        self.follow_status(now);
    }

    /// The test section and the GPU line depend on the same facts as the status.
    fn follow_status(&mut self, now: Instant) {
        let facts = self.test_facts(now);
        self.sound_test.look(&facts);

        let is_cleaning =
            self.heartbeat.beats(now) && self.report.host_status == HostStatus::Running;
        self.follow_switch(now);
        let facts = GpuFacts {
            has_helper: self.system.has_gpu_helper(),
            is_wanted: self.params.gpu_enabled,
            status: self.report.gpu_status,
            is_cleaning,
            helper: self.gpu_helper.state(),
        };
        self.gpu.see(&facts, now);
    }

    /// The helper reads the switch from the state file, and an uninstall takes the helper away.
    fn follow_switch(&mut self, now: Instant) {
        if !self.system.has_gpu_helper() {
            return;
        }
        // Only a start depends on what is installed.
        if self.setup.is_known() || !self.wants_gpu() {
            let has_work = !self.is_first_use() && self.block.state() == BlockState::Open;
            self.gpu_helper.follow(self.wants_gpu() && has_work, now);
        }
    }

    fn test_facts(&self, now: Instant) -> TestFacts {
        TestFacts {
            system: self.system,
            blocker: TestBlocker::of(&self.facts(now)),
            device: self.microphones.heard_id(),
            microphone: self.microphones.name().to_owned(),
            is_plain: self.status().gives_plain_sound(),
            now,
        }
    }

    fn facts(&self, now: Instant) -> StatusFacts<'_> {
        let unwritten_file = match self.block.state() {
            BlockState::Refused => Some(self.files.state.clone()),
            _ => self.unwritten_file.clone(),
        };

        StatusFacts {
            system: self.system,
            setup: &self.setup_facts,
            microphone: self.microphones.state(),
            block: self.block.state(),
            unwritten_file,
            report: self.report,
            frames_arrive: self.heartbeat.beats(now),
            bypass: self.params.bypass,
            settings_restored: self.settings_restored,
        }
    }
}

/// What is written to disk a moment after the last change.
pub struct SaveJob {
    profile: Profile,
    settings: Settings,
    files: Files,
}

#[derive(Debug, Error)]
#[error("could not write {}", .file.display())]
pub struct SaveError {
    file: PathBuf,
    source: Box<TomlFileError>,
}

impl SaveJob {
    pub fn run(self) -> Result<(), SaveError> {
        let Files { current_profile, settings, .. } = self.files;
        let error = |file, source| SaveError { file, source: Box::new(source) };
        self.profile
            .save(&current_profile)
            .map_err(|source| error(current_profile, source))?;
        self.settings
            .save(&settings)
            .map_err(|source| error(settings, source))
    }
}

enum Block {
    Open(StateWriter),
    Missing,
    Damaged,
    Refused,
}

impl Block {
    fn open(path: &Path) -> Self {
        match StateWriter::open(path) {
            Ok(writer) => Self::Open(writer),
            Err(StateError::Damaged { .. }) => Self::Damaged,
            Err(StateError::Open { source, .. }) if source.kind() == ErrorKind::NotFound => {
                Self::Missing
            }
            Err(_) => Self::Refused,
        }
    }

    /// What the block holds wins over what was saved, unless no host could use it.
    fn take_over(&mut self, saved: ChainParams) -> ChainParams {
        let Self::Open(writer) = self else {
            return saved;
        };

        match writer.read_params() {
            Ok(params) => params,
            Err(error) => {
                warn!("replacing the settings in the state file: {error}");
                if let Err(error) = writer.write_params(&saved) {
                    let error = anyhow::Error::from(error);
                    warn!("could not write to the state file: {error:#}");
                }
                saved
            }
        }
    }

    fn state(&self) -> BlockState {
        match self {
            Self::Open(_) => BlockState::Open,
            Self::Missing => BlockState::Missing,
            Self::Damaged => BlockState::Damaged,
            Self::Refused => BlockState::Refused,
        }
    }
}

/// Tells a host at work from a number it left behind.
#[derive(Default)]
struct Heartbeat {
    frames_processed: Option<u64>,
    changed_at: Option<Instant>,
}

impl Heartbeat {
    fn see(&mut self, frames_processed: u64, now: Instant) {
        let before = self.frames_processed.replace(frames_processed);
        if before.is_some_and(|before| before != frames_processed) {
            self.changed_at = Some(now);
        }
    }

    fn beats(&self, now: Instant) -> bool {
        self.changed_at
            .is_some_and(|changed_at| now.duration_since(changed_at) < HEARTBEAT_LOST)
    }
}

/// A refused file costs only what is in it.
fn saved_params(files: &Files, settings: &Settings) -> ChainParams {
    let mut params = ChainParams::default();
    load_saved(Profile::load(&files.current_profile))
        .unwrap_or_else(Profile::k669)
        .apply_to(&mut params);
    settings.apply_to(&mut params);

    params
}

fn saved_settings(files: &Files) -> Settings {
    load_saved(Settings::load(&files.settings)).unwrap_or_default()
}

fn has_refused_file(files: &Files) -> bool {
    matches!(
        Profile::load(&files.current_profile),
        Err(TomlFileError::Refused { .. })
    ) || matches!(
        Settings::load(&files.settings),
        Err(TomlFileError::Refused { .. })
    )
}

fn load_saved<T>(loaded: Result<T, TomlFileError>) -> Option<T> {
    match loaded {
        Ok(saved) => Some(saved),
        Err(TomlFileError::Read { source, .. }) if source.kind() == ErrorKind::NotFound => None,
        Err(error) => {
            let error = anyhow::Error::from(error);
            warn!("going on without a saved file: {error:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use mic_settings_devices::{DeviceFormat, DeviceState, RecorderState};
    use mic_settings_dsp::{Chain, FRAME_SAMPLES, NullRemover};
    use mic_settings_state::{Engine, MicrophoneId};

    use super::*;
    use crate::setup::verdict::{Remarks, Verdict};
    use crate::ui::scratch_folder::ScratchFolder;
    use crate::ui::tokens::{HELPER_ENDS, SETUP_LOOK, STATUS_SETTLE};

    struct Setup {
        folder: ScratchFolder,
        files: Files,
        streams: FakeListener,
        tools: FakeSetup,
        gpu: FakeGpu,
        start: Instant,
    }

    impl Setup {
        fn new() -> Self {
            let folder = ScratchFolder::new().unwrap();
            let files = Files::in_folder(folder.path());

            Self {
                folder,
                files,
                streams: FakeListener::default(),
                tools: FakeSetup::new(SetupReading::default()),
                gpu: FakeGpu::default(),
                start: Instant::now(),
            }
        }

        fn with_block() -> Self {
            let setup = Self::new();
            StateWriter::create(&setup.files.state, &ChainParams::default()).unwrap();

            setup
        }

        fn open(&self, system: System) -> Model {
            let streams = Box::new(self.streams.clone());
            let tools = Arc::new(self.tools.clone());
            let gpu = Arc::new(self.gpu.clone());
            Model::open(system, self.files.clone(), streams, tools, gpu, self.start)
        }

        /// Lets the model look at a setup that stands like this.
        fn read(&self, model: &mut Model, reading: SetupReading, now: Instant) {
            self.tools.set_reading(reading);
            let job = model.take_setup_read(now).expect("no reading is due");
            model.setup_read(job.run(), now);
        }

        /// Runs what the helper needs by now, and returns it.
        fn follow_helper(&self, model: &mut Model, now: Instant) -> Vec<HelperCall> {
            while let Some(job) = model.take_helper_job(now) {
                model.helper_answered(job.run(), now);
            }

            self.gpu.take_calls()
        }

        fn params_in_block(&self) -> ChainParams {
            let writer = StateWriter::open(&self.files.state).unwrap();
            writer.read_params().unwrap()
        }

        fn host(&self) -> Engine {
            Engine::open(Chain::new(Box::new(NullRemover)), &self.files.state)
        }
    }

    fn microphone(id: &str) -> CaptureDevice {
        CaptureDevice {
            id: DeviceId::new(id),
            name: format!("Microphone {id}"),
            is_default: false,
            state: DeviceState::Active,
            format: Some(DeviceFormat { rate_hz: 48_000, channels: 1, bits: 16 }),
        }
    }

    fn repair() -> Step {
        Step::Repair { name: "Microphone a".to_owned() }
    }

    fn installed_on(id: &str) -> SetupReading {
        let CaptureDevice { id, name, .. } = microphone(id);
        SetupReading {
            installation: Installation::On(Endpoint { id, name }),
            ..Default::default()
        }
    }

    const WORKED: Verdict = Verdict::Installed(Remarks {
        lowered_protection: false,
        services_are_down: false,
    });

    fn process_frame(host: &mut Engine) {
        let mut output = [0.0; FRAME_SAMPLES];
        host.process(&[0.1; FRAME_SAMPLES], &mut output);
    }

    fn settle(model: &mut Model, from: Instant) {
        model.look(from);
        model.look(from + STATUS_SETTLE);
    }

    #[test]
    fn a_change_is_in_the_block_at_once() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);

        model
            .change(|params| params.remove_keyboard = false, setup.start)
            .unwrap();

        assert!(!setup.params_in_block().remove_keyboard);
        assert!(!model.params().remove_keyboard);
    }

    #[test]
    fn a_value_outside_its_range_never_reaches_the_block() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);

        for strength in [-0.01, 1.01, f32::NAN, f32::INFINITY] {
            let changed = model.change(
                |params| {
                    params.bypass = true;
                    params.strength = strength;
                },
                setup.start,
            );
            assert!(changed.is_err(), "{strength} was taken");
        }

        assert_eq!(setup.params_in_block(), ChainParams::default());
        assert_eq!(*model.params(), ChainParams::default());
        assert_eq!(model.save_due_at(), None);
    }

    #[test]
    fn the_window_starts_with_what_the_block_holds() {
        let setup = Setup::new();
        let params = ChainParams { bypass: true, strength: 0.25, ..Default::default() };
        StateWriter::create(&setup.files.state, &params).unwrap();

        assert_eq!(*setup.open(System::Windows).params(), params);
    }

    #[test]
    fn a_profile_reaches_the_block_as_one_set_and_leaves_bypass_alone() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        let edit = |params: &mut ChainParams| {
            params.bypass = true;
            params.strength = 0.5;
            params.eq_enabled = true;
            params.eq[2].gain_db = 4.5;
        };
        model.change(edit, setup.start).unwrap();
        let voice = *model.params();
        let answer = model.save_profile("Voice".to_owned()).run();
        model.profile_answered(answer, setup.start).unwrap();

        let answer = model.load_profile(ProfileName::BuiltIn).run();
        model.profile_answered(answer, setup.start).unwrap();
        let built_in = ChainParams { bypass: true, ..Default::default() };
        assert_eq!(setup.params_in_block(), built_in);

        let answer = model
            .load_profile(ProfileName::User("Voice".to_owned()))
            .run();
        model.profile_answered(answer, setup.start).unwrap();
        assert_eq!(setup.params_in_block(), voice);
        assert!(!model.profiles().is_changed(model.params()));
    }

    #[test]
    fn a_refused_profile_leaves_the_block_as_it_was() {
        let setup = Setup::with_block();
        std::fs::create_dir(&setup.files.profiles).unwrap();
        std::fs::write(setup.files.profiles.join("Bad.toml"), "strength = 2").unwrap();
        let mut model = setup.open(System::Windows);
        model
            .change(|params| params.strength = 0.5, setup.start)
            .unwrap();
        let before = setup.params_in_block();

        let answer = model
            .load_profile(ProfileName::User("Bad".to_owned()))
            .run();
        model.profile_answered(answer, setup.start).unwrap();

        assert_eq!(setup.params_in_block(), before);
        assert!(model.profiles().notice().is_some());
    }

    #[test]
    fn a_save_waits_until_the_changes_stop() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        let last_change = setup.start + SAVE_AFTER / 2;

        for (strength, now) in [(0.5, setup.start), (0.4, last_change)] {
            model
                .change(|params| params.strength = strength, now)
                .unwrap();
        }

        assert_eq!(model.save_due_at(), Some(last_change + SAVE_AFTER));
        assert!(!setup.files.current_profile.exists());
    }

    #[test]
    fn the_first_list_of_microphones_shows_its_status_at_once() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);

        model.list_microphones(Vec::new(), setup.start);
        assert_eq!(*model.status(), Status::NoMicrophone);

        model.list_microphones(vec![microphone("a")], setup.start);
        assert_eq!(*model.status(), Status::NoMicrophone);
        model.look(setup.start + STATUS_SETTLE);
        assert_eq!(*model.status(), Status::Ready);
    }

    #[test]
    fn a_save_keeps_the_sound_the_switches_and_the_microphone() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        model.list_microphones(vec![microphone("a"), microphone("b")], setup.start);
        assert_eq!(model.save_due_at(), None);

        model.pick_microphone(&DeviceId::new("b"), setup.start);
        let edit = |params: &mut ChainParams| {
            params.bypass = true;
            params.strength = 0.5;
        };
        model.change(edit, setup.start).unwrap();
        model.take_save().unwrap().run().unwrap();
        assert!(model.take_save().is_none());

        let settings = Settings::load(&setup.files.settings).unwrap();
        assert_eq!(settings.microphone_id, Some(MicrophoneId("b".to_owned())));
        assert_eq!(saved_params(&setup.files, &settings), *model.params());
    }

    #[test]
    fn a_change_that_never_reached_the_disk_is_saved_by_the_next_window() {
        let setup = Setup::new();
        let params = ChainParams { bypass: true, strength: 0.25, ..Default::default() };
        StateWriter::create(&setup.files.state, &params).unwrap();

        let mut model = setup.open(System::Windows);
        assert_eq!(model.save_due_at(), Some(setup.start + SAVE_AFTER));
        model.take_save().unwrap().run().unwrap();
        let settings = Settings::load(&setup.files.settings).unwrap();
        assert_eq!(saved_params(&setup.files, &settings), params);
        assert_eq!(setup.open(System::Windows).save_due_at(), None);

        // Someone wrote that by hand and may want to mend it.
        std::fs::write(&setup.files.current_profile, "strength = 'loud'").unwrap();
        assert_eq!(setup.open(System::Windows).save_due_at(), None);
    }

    #[test]
    fn a_state_file_that_someone_holds_is_shown_until_it_may_be_free() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        let file = setup.files.state.clone();
        let holder = std::fs::File::options().write(true).open(&file).unwrap();
        holder.lock().unwrap();

        let changed = model.change(|params| params.bypass = true, setup.start);
        assert!(changed.is_err());
        model.look(setup.start + STATUS_SETTLE);
        assert_eq!(*model.status(), Status::SettingsNotSaved { file });
        assert!(!model.params().bypass);

        holder.unlock().unwrap();
        assert_eq!(model.save_due_at(), Some(setup.start + SAVE_AGAIN));
        let result = model.take_save().unwrap().run();
        model.saved(result, setup.start + SAVE_AGAIN);
        model.look(setup.start + SAVE_AGAIN + STATUS_SETTLE);
        assert_eq!(*model.status(), Status::Ready);
    }

    #[test]
    fn a_failed_save_is_shown_and_tried_again() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        // A folder in its place can't be replaced by a file.
        std::fs::create_dir_all(setup.files.settings.join("in the way")).unwrap();
        model
            .change(|params| params.bypass = true, setup.start)
            .unwrap();

        let result = model.take_save().unwrap().run();
        model.saved(result, setup.start);
        model.look(setup.start + STATUS_SETTLE);

        let file = setup.files.settings.clone();
        assert_eq!(*model.status(), Status::SettingsNotSaved { file });
        assert_eq!(model.controls(), Controls::Disabled);
        assert_eq!(model.save_due_at(), Some(setup.start + SAVE_AGAIN));
        model.saved(Ok(()), setup.start + STATUS_SETTLE);
        model.look(setup.start + STATUS_SETTLE * 2);
        assert_eq!(*model.status(), Status::Bypassed);
    }

    #[test]
    fn without_a_state_file_windows_only_offers_to_install() {
        let setup = Setup::new();
        let mut model = setup.open(System::Windows);

        assert_eq!(*model.status(), Status::NotInstalled);
        assert_eq!(model.controls(), Controls::NotDrawn);
        let changed = model.change(|params| params.bypass = true, setup.start);
        assert!(changed.is_err());
        assert!(!setup.files.state.exists());
    }

    #[test]
    fn a_lost_state_file_is_restored_from_the_saved_settings() {
        let setup = Setup::new();
        let mut model = setup.open(System::Windows);
        let saved = ChainParams { strength: 0.5, ..Default::default() };
        Profile::new(&saved)
            .unwrap()
            .save(&setup.files.current_profile)
            .unwrap();
        setup.read(&mut model, installed_on("a"), setup.start);
        settle(&mut model, setup.start);
        assert_eq!(*model.status(), Status::StateFileMissing);
        assert_eq!(model.controls(), Controls::Disabled);

        model.restore_settings(setup.start + STATUS_SETTLE).unwrap();
        settle(&mut model, setup.start + STATUS_SETTLE);

        assert_eq!(setup.params_in_block(), saved);
        assert_eq!(*model.params(), saved);
        assert_eq!(*model.status(), Status::SettingsRestored);
        assert_eq!(model.controls(), Controls::Enabled);
    }

    #[test]
    fn a_refused_file_costs_only_what_is_in_it() {
        let sound = ChainParams { strength: 0.5, ..Default::default() };
        let switches = Settings { bypass: true, ..Default::default() };
        for (refuses_settings, expected) in [
            (true, sound),
            (false, ChainParams { bypass: true, ..Default::default() }),
        ] {
            let setup = Setup::new();
            let Files { current_profile, settings, .. } = &setup.files;
            Profile::new(&sound).unwrap().save(current_profile).unwrap();
            switches.save(settings).unwrap();
            let refused = if refuses_settings {
                settings
            } else {
                current_profile
            };
            std::fs::write(refused, "strength = 'loud'").unwrap();

            let mut model = setup.open(System::Windows);
            assert_eq!(*model.params(), expected);
            model.restore_settings(setup.start).unwrap();
            assert_eq!(setup.params_in_block(), expected);
        }
    }

    #[test]
    fn a_damaged_state_file_is_restored_too() {
        let setup = Setup::with_block();
        std::fs::write(&setup.files.state, b"not a block").unwrap();
        let mut model = setup.open(System::Windows);
        assert_eq!(*model.status(), Status::StateFileDamaged);

        model.restore_settings(setup.start).unwrap();

        assert_eq!(setup.params_in_block(), ChainParams::default());
    }

    #[test]
    fn a_block_that_appears_later_gets_what_the_window_shows() {
        let setup = Setup::new();
        let mut model = setup.open(System::Linux);
        assert_eq!(*model.status(), Status::DaemonNotSetUp);
        assert_eq!(model.controls(), Controls::Enabled);
        model
            .change(|params| params.remove_mouse = false, setup.start)
            .unwrap();

        StateWriter::create(&setup.files.state, &ChainParams::default()).unwrap();
        model.look(setup.start + LOOK_AGAIN);

        assert!(!setup.params_in_block().remove_mouse);
    }

    #[test]
    fn a_host_that_counts_frames_is_cleaning_and_one_that_stopped_is_not() {
        let setup = Setup::with_block();
        let mut host = setup.host();
        let mut model = setup.open(System::Windows);
        model.list_microphones(vec![microphone("a")], setup.start);
        assert_eq!(*model.status(), Status::Ready);

        process_frame(&mut host);
        assert!(!model.look(setup.start));
        assert!(model.level_facts(setup.start).frames_arrive);
        process_frame(&mut host);
        assert!(model.look(setup.start + STATUS_SETTLE));
        assert_eq!(*model.status(), Status::Cleaning);

        settle(&mut model, setup.start + STATUS_SETTLE + HEARTBEAT_LOST);
        assert_eq!(*model.status(), Status::Ready);
    }

    #[test]
    fn a_panic_in_the_host_is_shown_as_stopped() {
        let setup = Setup::with_block();
        let host = setup.host();
        host.report().panic_caught();

        let model = setup.open(System::Windows);

        assert_eq!(*model.status(), Status::CleaningStopped);
        assert_eq!(model.controls(), Controls::Enabled);
    }

    #[test]
    fn a_first_start_shows_the_installed_microphone_whichever_answer_comes_first() {
        let setup = Setup::with_block();
        let default = || CaptureDevice { is_default: true, ..microphone("a") };
        let list = |model: &mut Model| {
            model.list_microphones(vec![default(), microphone("b")], setup.start);
        };

        let mut list_first = setup.open(System::Windows);
        list(&mut list_first);
        setup.read(&mut list_first, installed_on("b"), setup.start);
        let mut setup_first = setup.open(System::Windows);
        setup.read(&mut setup_first, installed_on("b"), setup.start);
        list(&mut setup_first);

        for mut model in [list_first, setup_first] {
            assert_eq!(model.microphones().name(), "Microphone b");
            assert_eq!(*model.status(), Status::Ready);
            assert_eq!(model.save_due_at(), None);

            model.pick_microphone(&DeviceId::new("a"), setup.start);
            let later = setup.start + SETUP_LOOK;
            setup.read(&mut model, installed_on("b"), later);
            assert_eq!(model.microphones().name(), "Microphone a");
        }
    }

    #[test]
    fn a_setup_step_disables_the_controls_and_a_finished_one_frees_them() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);

        model.start_step(repair(), AskedIn::Setup, setup.start);
        settle(&mut model, setup.start);
        assert_eq!(model.controls(), Controls::Waiting);
        assert!(model.setup_runs());

        setup.tools.end(WORKED, installed_on("a"));
        settle(&mut model, setup.start + STATUS_SETTLE);
        assert_eq!(model.controls(), Controls::Enabled);
    }

    #[test]
    fn a_closed_control_names_the_setup_step_until_it_opens_again() {
        let reason = "Wait until the setup step is done.";
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        assert_eq!(model.controls().help("Key presses"), "Key presses");

        model.start_step(repair(), AskedIn::Setup, setup.start);
        assert_eq!(model.controls().help("Key presses"), reason);
        settle(&mut model, setup.start);
        assert_eq!(model.controls().help("Key presses"), reason);

        setup.tools.end(WORKED, installed_on("a"));
        model.look(setup.start + STATUS_SETTLE);
        assert_eq!(model.controls().help("Key presses"), reason);
        settle(&mut model, setup.start + STATUS_SETTLE);
        assert_eq!(model.controls().help("Key presses"), "Key presses");
    }

    #[test]
    fn a_setup_step_ends_the_monitor_and_closes_the_test_until_it_is_done() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        model.list_microphones(vec![microphone("a")], setup.start);
        model.switch_monitor(true, setup.start);
        assert!(setup.streams.monitors());

        model.start_step(repair(), AskedIn::Setup, setup.start);
        assert!(!setup.streams.monitors());
        let reason = "Wait until the setup step is done.";
        assert_eq!(model.sound_test().blocker, Some(reason));

        setup.tools.end(WORKED, installed_on("a"));
        model.look(setup.start);
        assert_eq!(model.sound_test().blocker, None);
        assert!(!setup.streams.monitors());
    }

    #[test]
    fn the_file_that_an_install_makes_is_opened_as_soon_as_it_ends() {
        let setup = Setup::new();
        let mut model = setup.open(System::Windows);
        model.list_microphones(vec![microphone("a")], setup.start);
        let nowhere = SetupReading {
            installation: Installation::Nowhere,
            ..Default::default()
        };
        setup.read(&mut model, nowhere, setup.start);
        assert_eq!(model.controls(), Controls::NotDrawn);
        let question = model.setup_question(StepKind::Install).unwrap();

        model.start_step(question.step, AskedIn::Setup, setup.start);
        settle(&mut model, setup.start);
        assert_eq!(model.controls(), Controls::NotDrawn);
        StateWriter::create(&setup.files.state, &ChainParams::default()).unwrap();
        setup.tools.end(WORKED, installed_on("a"));
        settle(&mut model, setup.start + STATUS_SETTLE);

        assert_eq!(*model.status(), Status::Ready);
        assert_eq!(model.controls(), Controls::Enabled);
    }

    #[test]
    fn a_window_that_closes_during_a_step_leaves_the_next_one_what_the_pc_says() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        model.start_step(repair(), AskedIn::Setup, setup.start);
        drop(model);

        let mut model = setup.open(System::Windows);
        model.list_microphones(vec![microphone("a")], setup.start);
        let Installation::On(microphone) = installed_on("a").installation else {
            unreachable!();
        };
        let name = microphone.name.clone();
        let half = SetupReading {
            installation: Installation::Unfinished(microphone),
            ..Default::default()
        };
        setup.read(&mut model, half, setup.start);
        assert!(!model.setup_runs());
        assert_eq!(*model.status(), Status::Unfinished { name });

        let later = setup.start + SETUP_LOOK;
        setup.read(&mut model, installed_on("a"), later);
        settle(&mut model, later);
        assert_eq!(*model.status(), Status::Ready);
        assert_eq!(model.setup_shown().notice, None);
    }

    #[test]
    fn another_pick_turns_the_install_into_one_on_another_microphone() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        model.list_microphones(vec![microphone("a"), microphone("b")], setup.start);
        setup.read(&mut model, installed_on("a"), setup.start);
        assert_eq!(*model.status(), Status::Ready);

        model.pick_microphone(&DeviceId::new("b"), setup.start);
        settle(&mut model, setup.start);
        let name = "Microphone a".to_owned();
        assert_eq!(*model.status(), Status::InstalledElsewhere { name });

        let question = model.setup_question(StepKind::Move).unwrap();
        assert_eq!(question.title, "Move to “Microphone b”?");
        assert!(question.body.contains("removed from Microphone a and"));
    }

    #[test]
    fn an_update_that_removed_us_names_the_installed_microphone_when_another_is_picked() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        model.list_microphones(vec![microphone("a"), microphone("b")], setup.start);
        let Installation::On(installed) = installed_on("a").installation else {
            unreachable!();
        };
        let wiped = SetupReading {
            installation: Installation::Wiped(installed),
            ..Default::default()
        };
        setup.read(&mut model, wiped, setup.start);
        let sentence = model.status_words().sentence;
        assert!(sentence.starts_with("Windows no longer runs mic-settings on this microphone."));

        model.pick_microphone(&DeviceId::new("b"), setup.start);
        settle(&mut model, setup.start);
        let sentence = model.status_words().sentence;
        assert!(sentence.starts_with("Windows no longer runs mic-settings on Microphone a."));
    }

    #[test]
    fn a_silent_daemon_is_not_ready_and_an_idle_one_is() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Linux);
        model.list_microphones(vec![microphone("a")], setup.start);
        let running = SetupReading { daemon: Daemon::Running, ..Default::default() };
        setup.read(&mut model, running.clone(), setup.start);
        assert_eq!(*model.status(), Status::Ready);

        let silent = SetupReading { is_silent: true, ..running };
        let later = setup.start + LOOK_AGAIN;
        setup.read(&mut model, silent, later);
        settle(&mut model, later);
        assert_eq!(*model.status(), Status::Silent);
    }

    #[test]
    fn a_microphone_that_leaves_and_returns_takes_the_monitor_with_it() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        model.list_microphones(vec![microphone("a"), microphone("b")], setup.start);
        model.switch_monitor(true, setup.start);

        model.list_microphones(vec![microphone("b")], setup.start);
        assert!(!setup.streams.monitors());
        let failure = model.sound_test().monitor_failure.as_deref();
        assert!(failure.unwrap().contains("Microphone a was unplugged."));

        model.list_microphones(vec![microphone("b"), microphone("a")], setup.start);
        assert!(model.sound_test().monitor_is_on);
        assert_eq!(setup.streams.starts(), ["monitor a", "monitor a"]);
    }

    #[test]
    fn a_microphone_at_another_rate_cannot_be_tested() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        let mut slow = microphone("a");
        slow.format = Some(DeviceFormat { rate_hz: 44_100, channels: 1, bits: 16 });

        model.list_microphones(vec![slow], setup.start);

        let reason = "Needs the microphone at 48,000 Hz.";
        assert_eq!(model.sound_test().blocker, Some(reason));
    }

    #[test]
    fn linux_listens_to_what_the_daemon_offers() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Linux);
        let daemon = |daemon| SetupReading { daemon, ..Default::default() };
        setup.read(&mut model, daemon(Daemon::Running), setup.start);

        // The list of the devices crate never holds our own source.
        model.list_microphones(vec![microphone("a")], setup.start);
        assert_eq!(model.sound_test().blocker, None);
        model.press_recorder(setup.start);
        assert_eq!(setup.streams.starts(), ["record mic-settings.clean"]);

        let later = setup.start + LOOK_AGAIN;
        setup.read(&mut model, daemon(Daemon::Stopped), later);
        assert_eq!(model.sound_test().blocker, Some("Needs the daemon."));
        assert!(!setup.streams.records());
    }

    #[test]
    fn a_look_that_only_moves_the_recording_changes_the_page() {
        let setup = Setup::with_block();
        let mut model = setup.open(System::Windows);
        model.list_microphones(vec![microphone("a")], setup.start);
        model.press_recorder(setup.start);
        assert!(!model.look(setup.start));

        let recorded = Duration::from_secs(1);
        setup
            .streams
            .set_recorder(RecorderState::Recording { recorded });

        assert!(model.look(setup.start));
        assert!(!model.look(setup.start));
    }

    #[test]
    fn the_gpu_line_follows_the_switch_and_the_host() {
        let setup = Setup::with_block();
        let mut host = setup.host();
        let mut model = setup.open(System::Windows);
        model
            .change(|params| params.gpu_enabled = true, setup.start)
            .unwrap();
        assert!(setup.params_in_block().gpu_enabled);
        assert_eq!(model.gpu().state(), GpuState::AtRest);

        process_frame(&mut host);
        assert!(model.look(setup.start));
        assert_eq!(model.gpu().state(), GpuState::Starting);

        host.report().set_gpu_status(GpuStatus::Active);
        assert!(model.look(setup.start));
        assert_eq!(model.gpu().state(), GpuState::InUse);

        model
            .change(|params| params.gpu_enabled = false, setup.start)
            .unwrap();
        assert_eq!(model.gpu().state(), GpuState::Freeing);
    }

    fn with_gpu() -> ChainParams {
        ChainParams { gpu_enabled: true, ..Default::default() }
    }

    #[test]
    fn a_helper_starts_with_the_window_once_we_know_that_something_is_installed() {
        let setup = Setup::new();
        StateWriter::create(&setup.files.state, &with_gpu()).unwrap();
        let mut model = setup.open(System::Windows);
        assert!(setup.follow_helper(&mut model, setup.start).is_empty());

        setup.read(&mut model, installed_on("a"), setup.start);
        let calls = setup.follow_helper(&mut model, setup.start);
        assert_eq!(calls, [HelperCall::Start, HelperCall::StartAtLogon]);
        assert!(setup.follow_helper(&mut model, setup.start).is_empty());
    }

    #[test]
    fn a_switch_that_goes_off_before_the_setup_is_known_also_forgets_the_logon() {
        let setup = Setup::new();
        StateWriter::create(&setup.files.state, &with_gpu()).unwrap();
        let mut model = setup.open(System::Windows);
        model.look(setup.start);
        model
            .change(|params| params.gpu_enabled = false, setup.start)
            .unwrap();
        assert_eq!(model.gpu().state(), GpuState::Freeing);
        let calls = setup.follow_helper(&mut model, setup.start);
        assert_eq!(calls, [HelperCall::ForgetLogon]);

        let later = setup.start + HELPER_ENDS;
        setup.read(&mut model, installed_on("a"), later);
        let calls = setup.follow_helper(&mut model, later);
        assert_eq!(calls, [HelperCall::End]);
        assert_eq!(model.gpu().state(), GpuState::Freed);
    }

    #[test]
    fn an_uninstall_turns_the_gpu_off_also_in_a_window_that_stays_open() {
        let setup = Setup::new();
        let sound = ChainParams { bypass: true, ..Default::default() };
        let with_gpu = ChainParams { gpu_enabled: true, ..sound };
        StateWriter::create(&setup.files.state, &with_gpu).unwrap();
        let mut model = setup.open(System::Windows);
        setup.read(&mut model, installed_on("a"), setup.start);
        let calls = setup.follow_helper(&mut model, setup.start);
        assert_eq!(calls, [HelperCall::Start, HelperCall::StartAtLogon]);

        let removed = setup.start + SETUP_LOOK;
        let nowhere = SetupReading {
            installation: Installation::Nowhere,
            ..Default::default()
        };
        setup.read(&mut model, nowhere, removed);
        model.look(removed);
        assert_eq!(*model.params(), sound);
        assert_eq!(setup.params_in_block(), sound);
        let calls = setup.follow_helper(&mut model, removed);
        assert_eq!(calls, [HelperCall::ForgetLogon]);
        let calls = setup.follow_helper(&mut model, removed + HELPER_ENDS);
        assert_eq!(calls, [HelperCall::End]);
        model.take_save().unwrap().run().unwrap();
        let saved = Settings::load(&setup.files.settings).unwrap();
        assert!(saved.bypass && !saved.gpu_enabled);

        let installed = removed + SETUP_LOOK;
        setup.read(&mut model, installed_on("a"), installed);
        model.look(installed);
        assert!(!model.wants_gpu());
        assert!(setup.follow_helper(&mut model, installed).is_empty());
    }

    #[test]
    fn a_window_that_missed_an_uninstall_does_not_turn_the_gpu_on_again() {
        for is_new_file in [false, true] {
            let setup = Setup::new();
            StateWriter::create(&setup.files.state, &with_gpu()).unwrap();
            let mut host = (!is_new_file).then(|| setup.host());
            let mut model = setup.open(System::Windows);
            setup.read(&mut model, installed_on("a"), setup.start);
            setup.follow_helper(&mut model, setup.start);

            // The next install is done before we ask again, and an app already uses it.
            if is_new_file {
                model.block = Block::Missing;
            }
            StateWriter::create(&setup.files.state, &ChainParams::default()).unwrap();
            let later = setup.start + LOOK_AGAIN;
            if let Some(host) = &mut host {
                process_frame(host);
            }
            model.look(later);
            assert!(!model.wants_gpu());
            assert!(!setup.params_in_block().gpu_enabled);
            let calls = setup.follow_helper(&mut model, later);
            assert_eq!(calls, [HelperCall::ForgetLogon]);
        }
    }

    #[test]
    fn a_slider_moved_right_after_an_uninstall_does_not_turn_the_gpu_on_again() {
        let setup = Setup::new();
        StateWriter::create(&setup.files.state, &with_gpu()).unwrap();
        let mut model = setup.open(System::Windows);
        setup.read(&mut model, installed_on("a"), setup.start);
        setup.follow_helper(&mut model, setup.start);

        let mut terminal = StateWriter::open(&setup.files.state).unwrap();
        terminal.write_params(&ChainParams::default()).unwrap();
        model
            .change(|params| params.strength = 0.5, setup.start)
            .unwrap();

        let expected = ChainParams { strength: 0.5, ..Default::default() };
        assert_eq!(setup.params_in_block(), expected);
        model.take_save().unwrap().run().unwrap();
        assert!(!Settings::load(&setup.files.settings).unwrap().gpu_enabled);
        let calls = setup.follow_helper(&mut model, setup.start);
        assert_eq!(calls, [HelperCall::ForgetLogon]);
    }

    #[test]
    fn a_change_from_before_an_uninstall_is_saved_with_the_gpu_off() {
        let setup = Setup::new();
        StateWriter::create(&setup.files.state, &with_gpu()).unwrap();
        let mut model = setup.open(System::Windows);
        model
            .change(|params| params.bypass = true, setup.start)
            .unwrap();

        let mut terminal = StateWriter::open(&setup.files.state).unwrap();
        terminal.write_params(&ChainParams::default()).unwrap();
        model.take_save().unwrap().run().unwrap();

        let saved = Settings::load(&setup.files.settings).unwrap();
        assert!(saved.bypass && !saved.gpu_enabled);
    }

    #[test]
    fn a_helper_waits_for_a_state_file_that_it_can_read() {
        let setup = Setup::new();
        std::fs::write(&setup.files.state, b"not a block").unwrap();
        Settings { gpu_enabled: true, ..Default::default() }
            .save(&setup.files.settings)
            .unwrap();
        let mut model = setup.open(System::Windows);
        setup.read(&mut model, installed_on("a"), setup.start);
        let calls = setup.follow_helper(&mut model, setup.start);
        assert!(!calls.contains(&HelperCall::Start), "{calls:?}");

        model.restore_settings(setup.start).unwrap();
        assert!(setup.params_in_block().gpu_enabled);
        let calls = setup.follow_helper(&mut model, setup.start);
        assert!(calls.contains(&HelperCall::Start), "{calls:?}");
    }

    #[test]
    fn linux_asks_for_no_helper() {
        let setup = Setup::new();
        StateWriter::create(&setup.files.state, &with_gpu()).unwrap();
        let mut model = setup.open(System::Linux);
        let running = SetupReading { daemon: Daemon::Running, ..Default::default() };
        setup.read(&mut model, running, setup.start);
        model.look(setup.start);

        assert_eq!(model.helper_due_at(), None);
        assert_eq!(model.gpu().state(), GpuState::NotHere);
        assert!(!model.wants_gpu());
    }

    #[test]
    fn a_daemon_that_failed_is_told_from_one_that_stopped() {
        let setup = Setup::new();
        let mut model = setup.open(System::Linux);
        let failed = SetupReading { daemon: Daemon::Failed, ..Default::default() };

        setup.read(&mut model, failed, setup.start);

        assert_eq!(*model.status(), Status::DaemonFailed);
        assert!(setup.folder.path().exists());
    }
}
