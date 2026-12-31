//! The last section of the window: the install on Windows, the daemon on Linux.

use std::sync::Arc;
use std::time::{Duration, Instant};

use mic_settings_devices::DeviceId;
use mic_settings_dsp::SAMPLE_RATE_HZ;
use mic_settings_state::HostSnapshot;

use super::listener::Running;
use super::setup_words::{self, Notice, Question};
use super::status::{Daemon, Install, SetupFacts, SetupStep, System};
use super::words::{DaemonCommand, with_thousands};
use crate::setup::verdict::Verdict;
use crate::ui::tokens::{LOOK_AGAIN, SETUP_LOOK, SETUP_SLOW};

/// Reads this PC and changes it. Only the window of this PC has the real one.
pub trait SetupTools: Send + Sync {
    /// Takes a moment, so it belongs on a background thread.
    fn read(&self) -> SetupReading;

    /// Returns at once. The step goes on when nobody asks for its state any more.
    fn start(&self, step: &Step) -> Running<StepState>;
}

/// How the setup stands, whichever microphone the window shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupReading {
    pub installation: Installation,
    /// Did we lower the protection of the Windows audio process?
    pub lowered_protection: bool,
    /// Does Windows run another version than this program?
    pub is_other_version: bool,
    pub daemon: Daemon,
    /// The daemon runs, but nothing starts it at the next login.
    pub runs_only_now: bool,
    /// Does the running daemon give apps silence?
    pub is_silent: bool,
}

/// A microphone as the setup knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub id: DeviceId,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Installation {
    #[default]
    Unknown,
    Nowhere,
    On(Endpoint),
    Wiped(Endpoint),
    /// The same microphone sits on another USB port now.
    Moved {
        to: Endpoint,
    },
    #[cfg_attr(
        not(any(windows, test)),
        expect(dead_code, reason = "only Windows reports it")
    )]
    Unfinished(Endpoint),
}

impl Installation {
    fn microphone(&self) -> Option<&Endpoint> {
        match self {
            Self::Unknown | Self::Nowhere => None,
            Self::On(microphone)
            | Self::Wiped(microphone)
            | Self::Moved { to: microphone }
            | Self::Unfinished(microphone) => Some(microphone),
        }
    }

    /// The same from the side of the microphone that the window shows.
    fn seen_from(&self, chosen: Option<&DeviceId>) -> Install {
        let is_other = |installed: &Endpoint| chosen.is_some_and(|chosen| *chosen != installed.id);

        match self {
            Self::Unknown => Install::Unknown,
            Self::Nowhere => Install::Nowhere,
            Self::On(microphone) if is_other(microphone) => {
                Install::OnAnotherMicrophone { name: microphone.name.clone() }
            }
            Self::On(_) => Install::Here,
            Self::Wiped(microphone) => Install::RemovedByUpdate {
                other: is_other(microphone).then(|| microphone.name.clone()),
            },
            Self::Moved { to } => Install::OnAnotherPort { name: to.name.clone() },
            Self::Unfinished(microphone) => Install::Unfinished { name: microphone.name.clone() },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    Install,
    Repair,
    Uninstall,
    Move,
}

/// What the user said yes to, with the microphone that the question named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Install(Endpoint),
    Repair { name: String },
    Uninstall { name: String },
    Move(Endpoint),
}

impl Step {
    pub fn kind(&self) -> StepKind {
        match self {
            Self::Install(_) => StepKind::Install,
            Self::Repair { .. } => StepKind::Repair,
            Self::Uninstall { .. } => StepKind::Uninstall,
            Self::Move(_) => StepKind::Move,
        }
    }

    pub fn microphone_name(&self) -> &str {
        match self {
            Self::Install(microphone) | Self::Move(microphone) => &microphone.name,
            Self::Repair { name } | Self::Uninstall { name } => name,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepState {
    WaitingForPermission,
    Running,
    /// The reading is from after the step, so nobody sees the PC as it was before.
    Ended {
        verdict: Verdict,
        reading: SetupReading,
    },
}

/// Reads the setup once, away from the window.
pub struct ReadJob {
    tools: Arc<dyn SetupTools>,
    steps_started: u32,
}

pub struct ReadAnswer {
    reading: SetupReading,
    steps_started: u32,
}

impl ReadJob {
    pub fn run(self) -> ReadAnswer {
        ReadAnswer {
            reading: self.tools.read(),
            steps_started: self.steps_started,
        }
    }
}

struct StepUnderWay {
    step: Step,
    state: Running<StepState>,
    /// Not before Windows let it start.
    runs_since: Option<Instant>,
    is_slow: bool,
}

pub struct Setup {
    system: System,
    tools: Arc<dyn SetupTools>,
    reading: SetupReading,
    is_known: bool,
    /// Nothing while a reading is on its way.
    read_due_at: Option<Instant>,
    under_way: Option<StepUnderWay>,
    steps_started: u32,
    notice: Option<Notice>,
    /// The first install that Windows reported with the notice.
    notice_is_about: Installation,
}

impl Setup {
    pub fn new(system: System, tools: Arc<dyn SetupTools>, now: Instant) -> Self {
        Self {
            system,
            tools,
            reading: SetupReading::default(),
            is_known: false,
            read_due_at: Some(now),
            under_way: None,
            steps_started: 0,
            notice: None,
            notice_is_about: Installation::Unknown,
        }
    }

    pub fn facts(&self, chosen: Option<&DeviceId>) -> SetupFacts {
        SetupFacts {
            install: self.reading.installation.seen_from(chosen),
            step: self.step(),
            daemon: self.reading.daemon,
            is_silent: self.reading.is_silent,
        }
    }

    pub fn installed(&self) -> Option<&Endpoint> {
        self.reading.installation.microphone()
    }

    /// Did this PC say that nothing is installed?
    pub fn is_nowhere(&self) -> bool {
        self.reading.installation == Installation::Nowhere
    }

    /// Did this PC answer yet?
    pub fn is_known(&self) -> bool {
        self.is_known
    }

    pub fn runs(&self) -> bool {
        self.under_way.is_some()
    }

    fn step(&self) -> Option<SetupStep> {
        let under_way = self.under_way.as_ref()?;
        if under_way.runs_since.is_none() {
            return Some(SetupStep::WaitingForPermission);
        }

        Some(match under_way.step.kind() {
            StepKind::Install => SetupStep::Installing,
            StepKind::Repair => SetupStep::Repairing,
            StepKind::Uninstall => SetupStep::Uninstalling,
            StepKind::Move => SetupStep::Moving,
        })
    }

    /// Does nothing while another step runs.
    pub fn start(&mut self, step: Step) {
        if self.runs() {
            return;
        }

        self.steps_started += 1;
        self.notice = None;
        self.under_way = Some(StepUnderWay {
            state: self.tools.start(&step),
            step,
            runs_since: None,
            is_slow: false,
        });
    }

    /// Follows the step that runs. Returns whether it just ended.
    pub fn look(&mut self, backup_folder: &str, now: Instant) -> bool {
        let Some(under_way) = &mut self.under_way else {
            return false;
        };

        match (under_way.state)() {
            StepState::WaitingForPermission => false,
            StepState::Running => {
                let since = *under_way.runs_since.get_or_insert(now);
                under_way.is_slow = now.duration_since(since) >= SETUP_SLOW;
                false
            }
            StepState::Ended { verdict, reading } => {
                let was_lowered = self.reading.lowered_protection;
                let notice = Notice::new(&under_way.step, verdict, was_lowered, backup_folder);
                self.notice = Some(notice);
                self.notice_is_about = reading.installation.clone();
                self.reading = reading;
                self.is_known = true;
                self.under_way = None;
                true
            }
        }
    }

    /// Hands out a reading when one is due. The caller runs it and reports with `read`.
    pub fn take_read(&mut self, now: Instant) -> Option<ReadJob> {
        let is_due = self.read_due_at.is_some_and(|due_at| now >= due_at);
        if self.runs() || !is_due {
            return None;
        }

        self.read_due_at = None;
        Some(ReadJob {
            tools: self.tools.clone(),
            steps_started: self.steps_started,
        })
    }

    pub fn read(&mut self, answer: ReadAnswer, now: Instant) {
        // Someone who asked before a step doesn't know what it did.
        if answer.steps_started != self.steps_started {
            self.read_due_at = Some(now);
            return;
        }

        self.reading = answer.reading;
        self.is_known = true;
        self.read_due_at = Some(now + self.read_again_after());
        self.drop_old_notice();
    }

    fn drop_old_notice(&mut self) {
        let reported = &self.reading.installation;
        if *reported == Installation::Unknown {
            return;
        }

        if self.notice_is_about == Installation::Unknown {
            self.notice_is_about = reported.clone();
        } else if self.notice_is_about != *reported {
            self.notice = None;
        }
    }

    fn read_again_after(&self) -> Duration {
        match self.system {
            System::Windows => SETUP_LOOK,
            System::Linux => LOOK_AGAIN,
        }
    }
}

/// What the rest of the window knows about the section.
pub struct Around<'a> {
    pub is_first_use: bool,
    /// The one in the picker, if it's connected.
    pub connected: Option<Endpoint>,
    pub chosen_name: &'a str,
    /// Whether it runs, also before the first reading.
    pub daemon: Daemon,
    pub report: &'a HostSnapshot,
    /// This program, for the command line.
    pub program: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Open,
    Closed,
    /// Its step runs.
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepButton {
    pub kind: StepKind,
    pub press: Press,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fact {
    pub name: &'static str,
    pub value: String,
}

impl Fact {
    fn new(name: &'static str, value: &str) -> Self {
        Self { name, value: value.to_owned() }
    }
}

/// A command that the window shows and never runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub sentence: &'static str,
    pub text: String,
    /// The name of its button for a reader.
    pub spoken_name: &'static str,
}

/// The section as it's drawn, from top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupShown {
    pub facts: Vec<Fact>,
    pub intro: Option<&'static str>,
    pub buttons: Vec<StepButton>,
    /// Why a button is closed.
    pub help: Option<&'static str>,
    pub is_slow: bool,
    pub notice: Option<Notice>,
    pub command: Option<Command>,
}

impl Setup {
    pub fn shown(&self, around: &Around) -> SetupShown {
        match self.system {
            System::Windows => self.shown_on_windows(around),
            System::Linux => self.shown_on_linux(around),
        }
    }

    fn shown_on_windows(&self, around: &Around) -> SetupShown {
        let is_connected = around.connected.is_some();
        let help = !is_connected && !self.runs();

        SetupShown {
            facts: match around.is_first_use {
                true => Vec::new(),
                false => self.install_facts(around.report),
            },
            intro: around.is_first_use.then_some(setup_words::BEFORE_INSTALL),
            buttons: self.buttons(around.is_first_use, is_connected),
            help: help.then_some(setup_words::NO_MICROPHONE),
            is_slow: self.under_way.as_ref().is_some_and(|step| step.is_slow),
            notice: self.notice.clone(),
            command: (!around.is_first_use || self.needs_uninstall()).then(|| Command {
                sentence: setup_words::UNINSTALL_BY_HAND,
                text: uninstall_command(&around.program),
                spoken_name: "Copy uninstall command",
            }),
        }
    }

    fn install_facts(&self, report: &HostSnapshot) -> Vec<Fact> {
        let mut facts = Vec::new();
        if let Installation::On(microphone) = &self.reading.installation {
            facts.push(Fact::new("Installed on", &microphone.name));
        }
        facts.extend(sound_facts(report));
        if self.reading.lowered_protection {
            facts.push(Fact::new("Protection", setup_words::PROTECTION));
        }
        if self.reading.is_other_version {
            facts.push(Fact::new("Version", setup_words::OTHER_VERSION));
        }

        facts
    }

    fn buttons(&self, is_first_use: bool, is_connected: bool) -> Vec<StepButton> {
        let running = self.under_way.as_ref().map(|step| step.step.kind());
        let mut kinds = vec![match is_first_use {
            true => StepKind::Install,
            false => StepKind::Repair,
        }];
        if !is_first_use || self.needs_uninstall() || running == Some(StepKind::Uninstall) {
            kinds.push(StepKind::Uninstall);
        }

        let press = |kind| match running {
            Some(running) if running == kind => Press::Busy,
            Some(_) => Press::Closed,
            None if !is_connected && kind != StepKind::Uninstall => Press::Closed,
            None => Press::Open,
        };
        kinds
            .into_iter()
            .map(|kind| StepButton { kind, press: press(kind) })
            .collect()
    }

    /// Did the last step say to press Uninstall?
    fn needs_uninstall(&self) -> bool {
        let notice = self.notice.as_ref();
        notice.is_some_and(|notice| notice.needs_uninstall)
    }

    fn shown_on_linux(&self, around: &Around) -> SetupShown {
        let mut facts = vec![
            Fact::new("Daemon", daemon_state(around.daemon)),
            Fact::new("Source", "Mic (clean)"),
        ];
        facts.extend(sound_facts(around.report));
        let (sentence, command) = match around.daemon {
            Daemon::Running if self.reading.runs_only_now => {
                (setup_words::RUNS_ONLY_NOW, DaemonCommand::StartAtLogin)
            }
            Daemon::Running | Daemon::Unknown => (setup_words::RUNS, DaemonCommand::Stop),
            Daemon::Stopped => ("Start it with:", DaemonCommand::Start),
            Daemon::Failed => (setup_words::FAILED, DaemonCommand::ShowLog),
            Daemon::NotSetUp => (setup_words::NOT_SET_UP, DaemonCommand::SetUp),
        };

        SetupShown {
            facts,
            intro: None,
            buttons: Vec::new(),
            help: None,
            is_slow: false,
            notice: None,
            command: Some(Command {
                sentence,
                text: command.text().to_owned(),
                spoken_name: command.spoken_name(),
            }),
        }
    }

    /// What to ask before a step, or nothing when it can't start now.
    pub fn question(&self, kind: StepKind, around: &Around) -> Option<Question> {
        if self.runs() || self.system == System::Linux {
            return None;
        }

        let installed = self.installed();
        let installed_name = installed.map(|microphone| microphone.name.as_str());
        let name = installed_name.unwrap_or(around.chosen_name).to_owned();
        let connected = around.connected.clone();
        let step = match kind {
            StepKind::Install => Step::Install(connected?),
            StepKind::Move => Step::Move(connected?),
            StepKind::Repair => connected.map(|_| Step::Repair { name })?,
            StepKind::Uninstall => Step::Uninstall { name },
        };

        Some(Question::new(
            step,
            installed_name.unwrap_or("the other microphone"),
        ))
    }
}

fn daemon_state(daemon: Daemon) -> &'static str {
    match daemon {
        Daemon::Running | Daemon::Unknown => "Running",
        Daemon::Stopped => "Stopped",
        Daemon::Failed => "Failed",
        Daemon::NotSetUp => "Not set up",
    }
}

/// The host writes both with its first frame.
fn sound_facts(report: &HostSnapshot) -> [Fact; 2] {
    let is_known = report.frames_processed > 0 && report.host_sample_rate_hz > 0;
    if !is_known {
        let unknown = "known once an app uses the microphone";
        return ["Added delay", "Format"].map(|name| Fact::new(name, unknown));
    }

    // The chain counts its own samples, whatever the microphone runs at.
    let delay_ms = f64::from(report.latency_samples) * 1_000.0 / f64::from(SAMPLE_RATE_HZ);
    let rate_hz = with_thousands(report.host_sample_rate_hz);
    let block_samples = report.host_block_samples;

    [
        // One decimal at most, and none for a whole number.
        Fact::new(
            "Added delay",
            &format!("{} ms", (delay_ms * 10.0).round() / 10.0),
        ),
        Fact::new(
            "Format",
            &format!("{rate_hz} Hz, blocks of {block_samples} samples"),
        ),
    ]
}

/// PowerShell reads a dollar and a backtick inside double quotes.
fn uninstall_command(program: &str) -> String {
    let program = program.replace('`', "``").replace('$', "`$");
    format!("& \"{program}\" uninstall")
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::super::fake_setup::FakeSetup;
    use super::*;
    use crate::setup::verdict::{self, Cause, Remarks};

    fn desk() -> Endpoint {
        Endpoint { id: DeviceId::new("a"), name: "Desk".to_owned() }
    }

    fn standing(installation: Installation) -> SetupReading {
        SetupReading { installation, ..Default::default() }
    }

    /// A section over a PC that stands like this, and has said so.
    fn open(system: System, reading: SetupReading, now: Instant) -> (Setup, FakeSetup) {
        let pc = FakeSetup::new(reading);
        let mut setup = Setup::new(system, Arc::new(pc.clone()), now);
        let answer = setup.take_read(now).unwrap().run();
        setup.read(answer, now);

        (setup, pc)
    }

    fn around(is_first_use: bool, connected: Option<Endpoint>) -> Around<'static> {
        static REPORT: LazyLock<HostSnapshot> = LazyLock::new(|| HostSnapshot {
            frames_processed: 1,
            host_sample_rate_hz: 48_000,
            host_block_samples: 480,
            latency_samples: 960,
            ..HostSnapshot::default()
        });

        Around {
            is_first_use,
            connected,
            chosen_name: "Desk",
            daemon: Daemon::Running,
            report: &REPORT,
            program: r"C:\Tools\mic-settings.exe".to_owned(),
        }
    }

    fn presses(shown: &SetupShown) -> Vec<(StepKind, Press)> {
        let buttons = shown.buttons.iter();
        buttons.map(|button| (button.kind, button.press)).collect()
    }

    fn values(shown: &SetupShown) -> Vec<(&str, &str)> {
        let facts = shown.facts.iter();
        facts.map(|fact| (fact.name, fact.value.as_str())).collect()
    }

    #[test]
    fn every_result_of_every_step_has_a_notice_and_opens_the_buttons_again() {
        let now = Instant::now();
        let steps = [
            Step::Install(desk()),
            Step::Repair { name: "Desk".to_owned() },
            Step::Uninstall { name: "Desk".to_owned() },
            Step::Move(desk()),
        ];
        for step in steps {
            for verdict in verdict::tests::all() {
                let on = standing(Installation::On(desk()));
                let (mut setup, pc) = open(System::Windows, on, now);
                setup.start(step.clone());
                assert!(setup.runs());
                assert_eq!(setup.shown(&around(false, None)).notice, None);

                pc.end(verdict, standing(Installation::Nowhere));
                assert!(setup.look(r"C:\backup", now));

                let shown = setup.shown(&around(true, Some(desk())));
                let notice = shown.notice.clone().unwrap();
                assert!(notice.text.ends_with('.'));
                assert_eq!(setup.facts(None).step, None);
                let install = (StepKind::Install, Press::Open);
                let uninstall = (StepKind::Uninstall, Press::Open);
                let expected = match notice.needs_uninstall {
                    true => vec![install, uninstall],
                    false => vec![install],
                };
                assert_eq!(presses(&shown), expected, "{verdict:?}");
                assert_eq!(shown.command.is_some(), notice.needs_uninstall);
            }
        }
    }

    #[test]
    fn a_second_press_while_a_step_runs_does_nothing() {
        let now = Instant::now();
        let (mut setup, pc) = open(System::Windows, standing(Installation::On(desk())), now);
        let around = around(false, Some(desk()));
        let question = setup.question(StepKind::Repair, &around).unwrap();
        setup.start(question.step.clone());

        assert_eq!(setup.question(StepKind::Repair, &around), None);
        assert_eq!(setup.question(StepKind::Uninstall, &around), None);
        setup.start(Step::Uninstall { name: "Desk".to_owned() });

        assert_eq!(pc.steps(), [question.step]);
        let shown = setup.shown(&around);
        let expected = [
            (StepKind::Repair, Press::Busy),
            (StepKind::Uninstall, Press::Closed),
        ];
        assert_eq!(presses(&shown), expected);
    }

    #[test]
    fn a_step_waits_for_permission_and_says_when_it_is_slow_after_that() {
        let now = Instant::now();
        let (mut setup, pc) = open(System::Windows, standing(Installation::Nowhere), now);
        let is_slow = |setup: &Setup| setup.shown(&around(true, None)).is_slow;
        setup.start(Step::Install(desk()));

        // Nobody has to hurry with the question of Windows.
        let permitted_at = now + SETUP_SLOW * 2;
        setup.look("", permitted_at);
        assert_eq!(setup.step(), Some(SetupStep::WaitingForPermission));
        assert!(!is_slow(&setup));

        pc.permit();
        setup.look("", permitted_at);
        assert_eq!(setup.step(), Some(SetupStep::Installing));
        setup.look("", permitted_at + SETUP_SLOW - Duration::from_millis(1));
        assert!(!is_slow(&setup));
        setup.look("", permitted_at + SETUP_SLOW);
        assert!(is_slow(&setup));
    }

    #[test]
    fn a_reading_from_before_a_step_does_not_undo_its_result() {
        let now = Instant::now();
        let nowhere = standing(Installation::Nowhere);
        let (mut setup, pc) = open(System::Windows, nowhere, now);
        assert!(setup.take_read(now).is_none());
        let later = now + SETUP_LOOK;
        let old = setup.take_read(later).unwrap().run();
        setup.start(Step::Install(desk()));
        assert!(setup.take_read(later + SETUP_LOOK).is_none());

        let done = Verdict::Installed(Remarks::default());
        pc.end(done, standing(Installation::On(desk())));
        setup.look("", later);
        setup.read(old, later);

        assert_eq!(setup.facts(None).install, Install::Here);
        assert!(setup.take_read(later).is_some());
    }

    #[test]
    fn a_result_goes_once_windows_reports_another_install_than_right_after_the_step() {
        let on = || Installation::On(desk());
        let wiped = || Installation::Wiped(desk());
        for (after, reports, stays) in [
            (on(), [on(), Installation::Unknown, on()], true),
            (on(), [on(), on(), wiped()], false),
            (on(), [Installation::Unknown, wiped(), on()], false),
            (
                Installation::Unknown,
                [Installation::Unknown, on(), on()],
                true,
            ),
            (
                Installation::Unknown,
                [on(), Installation::Unknown, wiped()],
                false,
            ),
        ] {
            let mut now = Instant::now();
            let (mut setup, pc) = open(System::Windows, standing(Installation::Nowhere), now);
            setup.start(Step::Install(desk()));
            let done = Verdict::Installed(Remarks::default());
            pc.end(done, standing(after.clone()));
            setup.look("", now);

            for report in reports.clone() {
                now += SETUP_LOOK;
                pc.set_reading(standing(report));
                let answer = setup.take_read(now).unwrap().run();
                setup.read(answer, now);
            }

            let notice = setup.shown(&around(false, None)).notice;
            assert_eq!(notice.is_some(), stays, "{reports:?} after {after:?}");
        }
    }

    #[test]
    fn the_facts_of_an_install_are_those_of_the_design() {
        let now = Instant::now();
        let reading = SetupReading {
            lowered_protection: true,
            is_other_version: true,
            ..standing(Installation::On(desk()))
        };
        let (setup, _) = open(System::Windows, reading, now);

        let shown = setup.shown(&around(false, Some(desk())));
        let expected = [
            ("Installed on", "Desk"),
            ("Added delay", "20 ms"),
            ("Format", "48,000 Hz, blocks of 480 samples"),
            ("Protection", setup_words::PROTECTION),
            ("Version", setup_words::OTHER_VERSION),
        ];
        assert_eq!(values(&shown), expected);
        let command = shown.command.unwrap().text;
        assert_eq!(command, r#"& "C:\Tools\mic-settings.exe" uninstall"#);

        let before_a_frame = Around {
            report: &HostSnapshot::default(),
            ..around(false, Some(desk()))
        };
        let unknown = "known once an app uses the microphone";
        let shown = setup.shown(&before_a_frame);
        assert_eq!(
            values(&shown)[1..3],
            [("Added delay", unknown), ("Format", unknown)]
        );
    }

    #[test]
    fn powershell_takes_every_character_of_the_path_as_it_is() {
        let command = uninstall_command(r"C:\$a\`b\mic-settings.exe");

        assert_eq!(command, r#"& "C:\`$a\``b\mic-settings.exe" uninstall"#);
    }

    #[test]
    fn without_a_microphone_only_uninstall_works() {
        let now = Instant::now();
        let (setup, _) = open(System::Windows, standing(Installation::On(desk())), now);

        let shown = setup.shown(&around(false, None));
        let expected = [
            (StepKind::Repair, Press::Closed),
            (StepKind::Uninstall, Press::Open),
        ];
        assert_eq!(presses(&shown), expected);
        assert_eq!(setup.question(StepKind::Repair, &around(false, None)), None);

        let shown = setup.shown(&around(true, None));
        assert_eq!(presses(&shown), [(StepKind::Install, Press::Closed)]);
        assert_eq!(shown.help, Some("Plug in a microphone first."));
    }

    #[test]
    fn a_question_names_the_installed_microphone_and_not_the_chosen_one() {
        let now = Instant::now();
        let headset = Endpoint { id: DeviceId::new("b"), name: "Headset".to_owned() };
        let (setup, _) = open(System::Windows, standing(Installation::On(headset)), now);

        let around = around(false, Some(desk()));
        let title = |kind| setup.question(kind, &around).unwrap().title;
        assert_eq!(title(StepKind::Repair), "Repair on “Headset”?");
        assert_eq!(title(StepKind::Uninstall), "Uninstall from “Headset”?");
        assert_eq!(title(StepKind::Move), "Move to “Desk”?");
    }

    #[test]
    fn each_state_of_the_daemon_has_one_sentence_and_one_command() {
        let now = Instant::now();
        let running = SetupReading { daemon: Daemon::Running, ..Default::default() };
        for (daemon, state, spoken_name) in [
            (Daemon::Running, "Running", "Copy stop command"),
            (Daemon::Stopped, "Stopped", "Copy start command"),
            (Daemon::Failed, "Failed", "Copy show log command"),
            (Daemon::NotSetUp, "Not set up", "Copy set up command"),
        ] {
            let (setup, _) = open(System::Linux, running.clone(), now);
            let shown = setup.shown(&Around { daemon, ..around(false, None) });
            assert_eq!(
                values(&shown)[..2],
                [("Daemon", state), ("Source", "Mic (clean)")]
            );
            assert_eq!(shown.command.unwrap().spoken_name, spoken_name);
            assert!(shown.buttons.is_empty());
        }

        let reading = SetupReading { runs_only_now: true, is_silent: true, ..running };
        let (setup, _) = open(System::Linux, reading, now);
        let shown = setup.shown(&around(false, None));
        assert_eq!(
            shown.command.unwrap().text,
            "systemctl --user enable mic-settings"
        );
        // The status at the top says it, and only there.
        assert_eq!(shown.notice, None);
        assert_eq!(
            setup.question(StepKind::Install, &around(false, Some(desk()))),
            None
        );
    }

    #[test]
    fn a_failed_uninstall_names_the_folder_of_the_backup() {
        let now = Instant::now();
        let (mut setup, pc) = open(System::Windows, standing(Installation::On(desk())), now);
        setup.start(Step::Uninstall { name: "Desk".to_owned() });
        let left = Verdict::ChangesLeft(Cause::Registry);
        pc.end(left, standing(Installation::Unfinished(desk())));
        setup.look(r"C:\backup", now);

        let shown = setup.shown(&around(false, Some(desk())));
        assert!(
            shown
                .notice
                .unwrap()
                .text
                .contains(r"The backup is in C:\backup.")
        );
    }
}
