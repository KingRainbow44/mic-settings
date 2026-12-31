use std::path::PathBuf;
use std::time::Instant;

use mic_settings_state::{HostSnapshot, HostStatus, PassthroughReason};

use super::microphones::MicrophoneState;
use crate::ui::tokens::STATUS_SETTLE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    Windows,
    Linux,
}

impl System {
    pub const HERE: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Linux
    };

    /// Can the GPU do the work here?
    pub fn has_gpu_helper(self) -> bool {
        self == Self::Windows
    }
}

/// What the setup side knows about this PC. It starts as unknown, and the state file decides then.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupFacts {
    pub install: Install,
    pub step: Option<SetupStep>,
    pub daemon: Daemon,
    /// Does the running daemon give apps silence?
    pub is_silent: bool,
}

/// Where the effect is registered on Windows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Install {
    #[default]
    Unknown,
    Nowhere,
    Here,
    RemovedByUpdate {
        /// The installed microphone, when another one is picked.
        other: Option<String>,
    },
    OnAnotherMicrophone {
        name: String,
    },
    OnAnotherPort {
        name: String,
    },
    /// The last step was cut short, or it runs outside of this window.
    Unfinished {
        name: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupStep {
    WaitingForPermission,
    Installing,
    Repairing,
    Uninstalling,
    Moving,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Daemon {
    #[default]
    Unknown,
    NotSetUp,
    Stopped,
    #[cfg_attr(
        all(windows, not(test)),
        expect(dead_code, reason = "only systemd reports it")
    )]
    Failed,
    Running,
}

/// What we found at the path of the state file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockState {
    Open,
    Missing,
    Damaged,
    Refused,
}

/// Everything the status is made of.
pub struct StatusFacts<'a> {
    pub system: System,
    pub setup: &'a SetupFacts,
    pub microphone: MicrophoneState,
    pub block: BlockState,
    /// The file that couldn't be written, if there is one.
    pub unwritten_file: Option<PathBuf>,
    pub report: HostSnapshot,
    /// Does the host still count frames?
    pub frames_arrive: bool,
    pub bypass: bool,
    /// Did the user restore the settings, with no cleaned frame since?
    pub settings_restored: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    SetupRuns(SetupStep),
    NoMicrophone,
    MicrophoneUnplugged,
    NotInstalled,
    RemovedByUpdate { other: Option<String> },
    InstalledElsewhere { name: String },
    OnAnotherPort { name: String },
    Unfinished { name: String },
    DaemonNotSetUp,
    DaemonStopped,
    DaemonFailed,
    SettingsNotSaved { file: PathBuf },
    Silent,
    WrongFormat { rate_hz: u32 },
    StateFileMissing,
    StateFileDamaged,
    CleaningStopped,
    Bypassed,
    Cleaning,
    SettingsRestored,
    Ready,
}

impl Status {
    /// The first line of the list in the design that is true.
    pub fn of(facts: &StatusFacts) -> Self {
        if let Some(step) = facts.setup.step {
            return Self::SetupRuns(step);
        }

        match facts.microphone {
            MicrophoneState::Nothing => return Self::NoMicrophone,
            MicrophoneState::Unplugged => return Self::MicrophoneUnplugged,
            MicrophoneState::Unknown | MicrophoneState::Connected { .. } => {}
        }

        let missing_setup = match facts.system {
            System::Windows => missing_install(facts),
            System::Linux => missing_daemon(facts),
        };
        missing_setup
            .or_else(|| trouble(facts))
            .unwrap_or_else(|| undisturbed(facts))
    }

    /// Are these two states of one working setup, which a reader shouldn't hear come and go?
    pub fn is_quiet_change(&self, next: &Self) -> bool {
        let works = |status: &Self| matches!(status, Self::Cleaning | Self::Ready);
        works(self) && works(next)
    }

    /// Do apps get the microphone as it is?
    pub fn gives_plain_sound(&self) -> bool {
        matches!(
            self,
            Self::RemovedByUpdate { .. }
                | Self::InstalledElsewhere { .. }
                | Self::OnAnotherPort { .. }
                | Self::WrongFormat { .. }
                | Self::StateFileMissing
                | Self::StateFileDamaged
                | Self::CleaningStopped
                | Self::Bypassed
        )
    }

    /// Would a change made now get lost?
    pub fn blocks_changes(&self) -> bool {
        matches!(
            self,
            Self::SetupRuns(_)
                | Self::SettingsNotSaved { .. }
                | Self::StateFileMissing
                | Self::StateFileDamaged
        )
    }
}

/// Is nothing installed, so that the window only offers to install?
pub fn is_first_use(system: System, install: &Install, block: BlockState) -> bool {
    let nothing_installed = match install {
        Install::Nowhere => true,
        Install::Unknown => matches!(block, BlockState::Missing | BlockState::Refused),
        Install::Here
        | Install::RemovedByUpdate { .. }
        | Install::OnAnotherMicrophone { .. }
        | Install::OnAnotherPort { .. }
        | Install::Unfinished { .. } => false,
    };

    system == System::Windows && nothing_installed
}

fn missing_install(facts: &StatusFacts) -> Option<Status> {
    if is_first_use(facts.system, &facts.setup.install, facts.block) {
        return Some(Status::NotInstalled);
    }

    match &facts.setup.install {
        Install::RemovedByUpdate { other } => {
            Some(Status::RemovedByUpdate { other: other.clone() })
        }
        Install::OnAnotherMicrophone { name } => {
            Some(Status::InstalledElsewhere { name: name.clone() })
        }
        Install::OnAnotherPort { name } => Some(Status::OnAnotherPort { name: name.clone() }),
        Install::Unfinished { name } => Some(Status::Unfinished { name: name.clone() }),
        Install::Unknown | Install::Nowhere | Install::Here => None,
    }
}

/// Is there no daemon that offers us a cleaned microphone?
pub fn is_daemon_missing(facts: &StatusFacts) -> bool {
    facts.system == System::Linux && missing_daemon(facts).is_some()
}

fn missing_daemon(facts: &StatusFacts) -> Option<Status> {
    match daemon(facts) {
        Daemon::NotSetUp => Some(Status::DaemonNotSetUp),
        Daemon::Stopped => Some(Status::DaemonStopped),
        Daemon::Failed => Some(Status::DaemonFailed),
        Daemon::Running | Daemon::Unknown => None,
    }
}

/// What the setup knows of the daemon, or what its file says until then.
pub fn daemon(facts: &StatusFacts) -> Daemon {
    if facts.setup.daemon != Daemon::Unknown {
        return facts.setup.daemon;
    }

    // The daemon makes the file when it starts, and says goodbye in it.
    match (facts.block, facts.report.host_status) {
        (BlockState::Missing | BlockState::Refused, _) => Daemon::NotSetUp,
        (BlockState::Open, HostStatus::NotRunning) => Daemon::Stopped,
        _ => Daemon::Running,
    }
}

fn trouble(facts: &StatusFacts) -> Option<Status> {
    if let Some(file) = &facts.unwritten_file {
        return Some(Status::SettingsNotSaved { file: file.clone() });
    }

    if facts.setup.is_silent {
        return Some(Status::Silent);
    }

    if let Some(rate_hz) = wrong_rate_hz(facts) {
        return Some(Status::WrongFormat { rate_hz });
    }

    let reason = passthrough_reason(facts);
    // A host that opened its file too early keeps the old reason until the next app.
    let host_lacks = |lost| reason == lost && !facts.settings_restored;
    if facts.block == BlockState::Missing || host_lacks(PassthroughReason::StateFileMissing) {
        return Some(Status::StateFileMissing);
    }
    if facts.block == BlockState::Damaged || host_lacks(PassthroughReason::StateFileDamaged) {
        return Some(Status::StateFileDamaged);
    }

    (reason == PassthroughReason::PanicCaught).then_some(Status::CleaningStopped)
}

fn passthrough_reason(facts: &StatusFacts) -> PassthroughReason {
    match facts.report.host_status {
        HostStatus::Passthrough => facts.report.passthrough_reason,
        HostStatus::NotRunning | HostStatus::Running => PassthroughReason::None,
    }
}

/// The system's list is newer than the report of a host that no longer runs.
pub fn wrong_rate_hz(facts: &StatusFacts) -> Option<u32> {
    if let MicrophoneState::Connected { wrong_rate_hz: Some(rate_hz) } = facts.microphone {
        return Some(rate_hz);
    }

    let host_complains =
        passthrough_reason(facts) == PassthroughReason::WrongFormat && facts.frames_arrive;
    host_complains.then_some(facts.report.host_sample_rate_hz)
}

fn undisturbed(facts: &StatusFacts) -> Status {
    if facts.bypass {
        return Status::Bypassed;
    }
    if facts.frames_arrive && facts.report.host_status == HostStatus::Running {
        return Status::Cleaning;
    }
    if facts.settings_restored {
        return Status::SettingsRestored;
    }

    Status::Ready
}

/// Shows a new status only once it has held for a moment.
pub struct Settled<S> {
    shown: S,
    waiting: Option<(S, Instant)>,
}

impl<S: PartialEq> Settled<S> {
    pub fn new(status: S) -> Self {
        Self { shown: status, waiting: None }
    }

    pub fn shown(&self) -> &S {
        &self.shown
    }

    pub fn see(&mut self, status: S, now: Instant) {
        if status == self.shown {
            self.waiting = None;
            return;
        }

        let since = match &self.waiting {
            Some((waiting, since)) if *waiting == status => *since,
            _ => now,
        };
        if now.duration_since(since) >= STATUS_SETTLE {
            self.shown = status;
            self.waiting = None;
        } else {
            self.waiting = Some((status, since));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const HEARD: MicrophoneState = MicrophoneState::Connected { wrong_rate_hz: None };

    fn installed() -> SetupFacts {
        SetupFacts {
            install: Install::Here,
            daemon: Daemon::Running,
            ..SetupFacts::default()
        }
    }

    fn facts(system: System, setup: &SetupFacts) -> StatusFacts<'_> {
        StatusFacts {
            system,
            setup,
            microphone: HEARD,
            block: BlockState::Open,
            unwritten_file: None,
            report: HostSnapshot::default(),
            frames_arrive: false,
            bypass: false,
            settings_restored: false,
        }
    }

    fn passthrough(reason: PassthroughReason) -> HostSnapshot {
        HostSnapshot {
            host_status: HostStatus::Passthrough,
            passthrough_reason: reason,
            host_sample_rate_hz: 44_100,
            ..HostSnapshot::default()
        }
    }

    fn running() -> HostSnapshot {
        HostSnapshot {
            host_status: HostStatus::Running,
            ..HostSnapshot::default()
        }
    }

    type Step = (fn(&mut StatusFacts), fn(&mut SetupFacts), Status);

    /// Makes every state of one system true at once, then takes them away from the top.
    fn walk_down(system: System, steps: &[Step]) {
        let mut setup = SetupFacts {
            install: Install::Nowhere,
            daemon: Daemon::NotSetUp,
            step: Some(SetupStep::WaitingForPermission),
            is_silent: false,
        };
        let mut facts_left: Vec<fn(&mut StatusFacts)> = Vec::new();
        for (change_facts, change_setup, expected) in steps {
            change_setup(&mut setup);
            facts_left.push(*change_facts);

            let mut facts = StatusFacts {
                microphone: MicrophoneState::Nothing,
                block: BlockState::Missing,
                unwritten_file: Some(PathBuf::from("state.bin")),
                report: passthrough(PassthroughReason::WrongFormat),
                frames_arrive: true,
                bypass: true,
                ..facts(system, &setup)
            };
            for change in &facts_left {
                change(&mut facts);
            }
            assert_eq!(Status::of(&facts), *expected);
        }
    }

    fn same_facts(_: &mut StatusFacts) {}
    fn same_setup(_: &mut SetupFacts) {}

    #[test]
    fn the_first_true_state_of_the_list_wins_on_windows() {
        let elsewhere = Status::InstalledElsewhere { name: "Headset".to_owned() };
        let file = PathBuf::from("state.bin");
        walk_down(
            System::Windows,
            &[
                (
                    same_facts,
                    same_setup,
                    Status::SetupRuns(SetupStep::WaitingForPermission),
                ),
                (
                    same_facts,
                    |setup| setup.step = Some(SetupStep::Installing),
                    Status::SetupRuns(SetupStep::Installing),
                ),
                (same_facts, |setup| setup.step = None, Status::NoMicrophone),
                (
                    |facts| facts.microphone = MicrophoneState::Unplugged,
                    same_setup,
                    Status::MicrophoneUnplugged,
                ),
                (
                    |facts| facts.microphone = HEARD,
                    same_setup,
                    Status::NotInstalled,
                ),
                (
                    same_facts,
                    |setup| setup.install = Install::RemovedByUpdate { other: None },
                    Status::RemovedByUpdate { other: None },
                ),
                (
                    same_facts,
                    |setup| {
                        let name = "Headset".to_owned();
                        setup.install = Install::OnAnotherMicrophone { name };
                    },
                    elsewhere,
                ),
                (
                    same_facts,
                    |setup| setup.install = Install::Here,
                    Status::SettingsNotSaved { file },
                ),
                (
                    |facts| facts.unwritten_file = None,
                    same_setup,
                    Status::WrongFormat { rate_hz: 44_100 },
                ),
                (
                    |facts| facts.report = passthrough(PassthroughReason::StateFileMissing),
                    same_setup,
                    Status::StateFileMissing,
                ),
                (
                    |facts| {
                        facts.block = BlockState::Damaged;
                        facts.report = passthrough(PassthroughReason::PanicCaught);
                    },
                    same_setup,
                    Status::StateFileDamaged,
                ),
                (
                    |facts| facts.block = BlockState::Open,
                    same_setup,
                    Status::CleaningStopped,
                ),
                (
                    |facts| facts.report = running(),
                    same_setup,
                    Status::Bypassed,
                ),
                (|facts| facts.bypass = false, same_setup, Status::Cleaning),
                (
                    |facts| facts.frames_arrive = false,
                    same_setup,
                    Status::Ready,
                ),
            ],
        );
    }

    #[test]
    fn the_daemon_takes_the_place_of_the_install_on_linux() {
        let file = PathBuf::from("state.bin");
        walk_down(
            System::Linux,
            &[
                (
                    |facts| facts.microphone = HEARD,
                    |setup| setup.step = None,
                    Status::DaemonNotSetUp,
                ),
                (
                    same_facts,
                    |setup| setup.daemon = Daemon::Stopped,
                    Status::DaemonStopped,
                ),
                (
                    same_facts,
                    |setup| setup.daemon = Daemon::Failed,
                    Status::DaemonFailed,
                ),
                (
                    same_facts,
                    |setup| setup.daemon = Daemon::Running,
                    Status::SettingsNotSaved { file },
                ),
            ],
        );
    }

    #[test]
    fn a_half_or_misplaced_install_and_a_silent_daemon_have_a_status_of_their_own() {
        let name = || "Desk".to_owned();
        for (install, status) in [
            (
                Install::OnAnotherPort { name: name() },
                Status::OnAnotherPort { name: name() },
            ),
            (
                Install::Unfinished { name: name() },
                Status::Unfinished { name: name() },
            ),
        ] {
            let setup = SetupFacts { install, ..installed() };
            assert_eq!(Status::of(&facts(System::Windows, &setup)), status);
        }

        let setup = SetupFacts { is_silent: true, ..installed() };
        let facts = facts(System::Linux, &setup);
        assert_eq!(Status::of(&facts), Status::Silent);
        assert!(!is_daemon_missing(&facts));
    }

    #[test]
    fn without_word_from_the_setup_the_state_file_decides() {
        let unknown = SetupFacts::default();
        let status = |system, block, report| {
            Status::of(&StatusFacts { block, report, ..facts(system, &unknown) })
        };
        let silent = HostSnapshot::default();

        for block in [BlockState::Missing, BlockState::Refused] {
            assert_eq!(status(System::Windows, block, silent), Status::NotInstalled);
            assert_eq!(status(System::Linux, block, silent), Status::DaemonNotSetUp);
        }
        assert_eq!(
            status(System::Windows, BlockState::Open, silent),
            Status::Ready
        );
        assert_eq!(
            status(System::Linux, BlockState::Open, silent),
            Status::DaemonStopped
        );
        assert_eq!(
            status(System::Linux, BlockState::Open, running()),
            Status::Ready
        );
    }

    #[test]
    fn a_host_that_says_running_without_new_frames_counts_as_ready() {
        let setup = installed();
        let facts = StatusFacts {
            report: running(),
            ..facts(System::Windows, &setup)
        };

        assert_eq!(Status::of(&facts), Status::Ready);
    }

    #[test]
    fn the_rate_of_the_microphone_counts_before_an_app_uses_it() {
        let setup = installed();
        let wrong = MicrophoneState::Connected { wrong_rate_hz: Some(96_000) };
        let asks = StatusFacts {
            microphone: wrong,
            ..facts(System::Windows, &setup)
        };
        assert_eq!(Status::of(&asks), Status::WrongFormat { rate_hz: 96_000 });

        let repaired_since = StatusFacts {
            report: passthrough(PassthroughReason::WrongFormat),
            ..facts(System::Windows, &setup)
        };
        assert_eq!(Status::of(&repaired_since), Status::Ready);
    }

    #[test]
    fn restored_settings_are_reported_until_cleaned_frames_arrive() {
        let setup = installed();
        for report in [
            passthrough(PassthroughReason::StateFileMissing),
            passthrough(PassthroughReason::StateFileDamaged),
            HostSnapshot::default(),
        ] {
            let facts = StatusFacts {
                report,
                frames_arrive: true,
                settings_restored: true,
                ..facts(System::Windows, &setup)
            };
            assert_eq!(Status::of(&facts), Status::SettingsRestored);
        }

        let cleaned = StatusFacts {
            report: running(),
            frames_arrive: true,
            settings_restored: true,
            ..facts(System::Windows, &setup)
        };
        assert_eq!(Status::of(&cleaned), Status::Cleaning);
    }

    #[test]
    fn a_new_status_shows_only_after_it_held() {
        let start = Instant::now();
        let mut status = Settled::new(Status::Ready);

        status.see(Status::Cleaning, start);
        status.see(Status::Ready, start + STATUS_SETTLE / 2);
        status.see(Status::Cleaning, start + STATUS_SETTLE);
        assert_eq!(status.shown(), &Status::Ready);

        let almost = start + STATUS_SETTLE * 2 - Duration::from_millis(1);
        status.see(Status::Cleaning, almost);
        assert_eq!(status.shown(), &Status::Ready);
        status.see(Status::Cleaning, start + STATUS_SETTLE * 2);
        assert_eq!(status.shown(), &Status::Cleaning);
    }
}
