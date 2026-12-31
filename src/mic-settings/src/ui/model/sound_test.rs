//! The test recording and the live monitor. Both hear what apps hear.

use std::mem;
use std::time::{Duration, Instant};

use mic_settings_devices::{DeviceError, DeviceId, RecorderState, StreamState};

use super::listener::{Listener, Running};
use super::microphones::MicrophoneState;
use super::status::{StatusFacts, System, is_daemon_missing, wrong_rate_hz};
use super::words::this_pc;
use crate::ui::tokens::STATUS_SETTLE;

const LENGTH: Duration = Duration::from_secs(10);

const RECORD_HELP: &str = "Records what apps hear, then plays it back once. The recording is \
                           gone after that, or when you close this window.";
const MONITOR_HELP: &str = "Plays the microphone to you while this is on. Use headphones, with \
                            speakers it howls.";

/// Why nobody can listen to the microphone right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestBlocker {
    SetupRuns,
    NoMicrophone,
    NoDaemon,
    WrongFormat,
}

impl TestBlocker {
    pub fn of(facts: &StatusFacts) -> Option<Self> {
        if facts.setup.step.is_some() {
            return Some(Self::SetupRuns);
        }
        if !matches!(facts.microphone, MicrophoneState::Connected { .. }) {
            return Some(Self::NoMicrophone);
        }
        if is_daemon_missing(facts) {
            return Some(Self::NoDaemon);
        }

        wrong_rate_hz(facts).map(|_| Self::WrongFormat)
    }

    fn reason(self) -> &'static str {
        match self {
            Self::SetupRuns => "Wait until the setup step is done.",
            Self::NoMicrophone => "Needs a connected microphone.",
            Self::NoDaemon => "Needs the daemon.",
            Self::WrongFormat => "Needs the microphone at 48,000 Hz.",
        }
    }
}

/// Everything around the test that it depends on.
pub struct TestFacts {
    pub system: System,
    pub blocker: Option<TestBlocker>,
    /// What an app opens to hear the chosen microphone.
    pub device: Option<DeviceId>,
    pub microphone: String,
    /// Do apps get the plain sound?
    pub is_plain: bool,
    pub now: Instant,
}

/// What the one button of the recorder does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecorderAction {
    #[default]
    Record,
    StopRecording,
    StopPlaying,
}

impl RecorderAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Record => "Record 10 s",
            Self::StopRecording | Self::StopPlaying => "Stop",
        }
    }

    pub fn spoken_name(self) -> &'static str {
        match self {
            Self::Record => "Record 10 s",
            Self::StopRecording => "Stop recording",
            Self::StopPlaying => "Stop playing",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub name: &'static str,
    pub percent: u8,
}

/// The test section as the window draws it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestShown {
    /// Why both controls are disabled, if they are.
    pub blocker: Option<&'static str>,
    pub action: RecorderAction,
    pub progress: Option<Progress>,
    pub text: String,
    pub text_is_failure: bool,
    pub monitor_is_on: bool,
    pub monitor_help: String,
    pub monitor_failure: Option<String>,
    /// Changes only when a reader should hear it.
    pub spoken: String,
}

pub struct SoundTest {
    listener: Box<dyn Listener>,
    stream: Stream,
    recorder_failure: Option<String>,
    monitor_failure: Option<MonitorFailure>,
    /// What a reader should hear next.
    to_say: Option<String>,
    shown: TestShown,
}

/// Only one can run, so nobody ever hears both.
enum Stream {
    Nothing,
    Recorder {
        state: Running<RecorderState>,
        phase: Phase,
        device: DeviceId,
        is_plain: bool,
    },
    Monitor {
        state: Running<StreamState>,
        device: DeviceId,
    },
}

#[derive(Clone, Copy)]
enum Phase {
    Recording(Duration),
    Playing(Duration),
}

struct MonitorFailure {
    error: DeviceError,
    at: Instant,
    /// The monitor comes back together with the microphone.
    microphone_left: bool,
    sentence: Option<String>,
}

impl MonitorFailure {
    fn new(error: DeviceError, now: Instant) -> Self {
        Self {
            error,
            at: now,
            microphone_left: false,
            sentence: None,
        }
    }

    fn can_come_from_a_pulled_plug(&self) -> bool {
        matches!(
            self.error,
            DeviceError::DeviceGone | DeviceError::ServiceStopped | DeviceError::Stalled
        )
    }

    /// The error doesn't say which device is gone, but the next list of microphones does.
    fn is_explained(&self, now: Instant) -> bool {
        self.microphone_left
            || self.error != DeviceError::DeviceGone
            || now.duration_since(self.at) >= STATUS_SETTLE
    }
}

/// What was going on when an error came.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Activity {
    Recording,
    Playing,
    Monitoring { microphone_left: bool },
}

impl SoundTest {
    pub fn new(listener: Box<dyn Listener>) -> Self {
        Self {
            listener,
            stream: Stream::Nothing,
            recorder_failure: None,
            monitor_failure: None,
            to_say: None,
            shown: TestShown::default(),
        }
    }

    pub fn shown(&self) -> &TestShown {
        &self.shown
    }

    /// Records, or ends the recording or the playback that runs.
    pub fn press(&mut self, facts: &TestFacts) {
        if matches!(self.stream, Stream::Recorder { .. }) {
            self.end_recorder();
        } else if facts.blocker.is_none() {
            self.start_recorder(facts);
        }
        self.show(facts);
    }

    pub fn switch_monitor(&mut self, is_on: bool, facts: &TestFacts) {
        self.monitor_failure = None;
        match &self.stream {
            Stream::Recorder { .. } => self.end_recorder(),
            Stream::Nothing | Stream::Monitor { .. } => self.stream = Stream::Nothing,
        }
        if is_on && facts.blocker.is_none() {
            self.start_monitor(facts);
        }
        self.explain_monitor_failure(facts);
        self.show(facts);
    }

    /// Follows the streams and everything around them.
    pub fn look(&mut self, facts: &TestFacts) {
        self.see_stream(facts);
        match facts.blocker {
            Some(blocker) => self.block(blocker, facts),
            None => self.follow_microphone(facts),
        }
        self.explain_monitor_failure(facts);
        self.show(facts);
    }

    fn see_stream(&mut self, facts: &TestFacts) {
        match &mut self.stream {
            Stream::Nothing => {}
            Stream::Recorder { state, phase, is_plain, .. } => match state() {
                RecorderState::Starting => {}
                RecorderState::Recording { recorded } => {
                    *phase = Phase::Recording(recorded);
                    *is_plain = facts.is_plain;
                }
                RecorderState::Playing { played } => {
                    if let Phase::Recording(_) = phase {
                        self.to_say = Some("Recording done. Playing".to_owned());
                    }
                    *phase = Phase::Playing(played);
                }
                RecorderState::Finished | RecorderState::Stopped => self.end_recorder(),
                RecorderState::Failed(error) => {
                    // The output opens so soon after the recording that we can miss it.
                    let activity = match (phase, &error) {
                        (Phase::Playing(_), _) | (_, DeviceError::NoDefaultOutput) => {
                            Activity::Playing
                        }
                        (Phase::Recording(_), _) => Activity::Recording,
                    };
                    self.fail_recorder(&error, activity, facts);
                }
            },
            Stream::Monitor { state, .. } => match state() {
                StreamState::Starting | StreamState::Running => {}
                StreamState::Stopped => self.stream = Stream::Nothing,
                StreamState::Failed(error) => {
                    self.stream = Stream::Nothing;
                    self.monitor_failure = Some(MonitorFailure::new(error, facts.now));
                }
            },
        }
    }

    fn block(&mut self, blocker: TestBlocker, facts: &TestFacts) {
        let microphone_left = blocker == TestBlocker::NoMicrophone;
        match &self.stream {
            Stream::Nothing => {}
            Stream::Recorder { phase: Phase::Recording(_), .. } if microphone_left => {
                self.fail_recorder(&DeviceError::DeviceGone, Activity::Recording, facts);
            }
            Stream::Recorder { .. } => self.end_recorder(),
            Stream::Monitor { .. } => {
                self.stream = Stream::Nothing;
                self.monitor_failure = microphone_left
                    .then(|| MonitorFailure::new(DeviceError::DeviceGone, facts.now));
            }
        }

        if let Some(failure) = &mut self.monitor_failure
            && microphone_left
            && !failure.microphone_left
            && failure.can_come_from_a_pulled_plug()
        {
            failure.microphone_left = true;
            failure.sentence = None;
        }
    }

    fn follow_microphone(&mut self, facts: &TestFacts) {
        let is_other = |device: &DeviceId| facts.device.as_ref() != Some(device);
        match &self.stream {
            Stream::Nothing => {
                let left = |failure: &MonitorFailure| failure.microphone_left;
                if self.monitor_failure.as_ref().is_some_and(left) {
                    self.start_monitor(facts);
                }
            }
            Stream::Recorder { phase: Phase::Recording(_), device, .. } if is_other(device) => {
                self.end_recorder();
            }
            Stream::Monitor { device, .. } if is_other(device) => self.start_monitor(facts),
            Stream::Recorder { .. } | Stream::Monitor { .. } => {}
        }
    }

    fn start_recorder(&mut self, facts: &TestFacts) {
        let Some(device) = facts.device.clone() else {
            return;
        };

        // What we record is played, so the monitor has to be silent by then.
        self.stream = Stream::Nothing;
        self.recorder_failure = None;
        self.monitor_failure = None;
        match self.listener.record(&device, LENGTH) {
            Ok(state) => {
                self.to_say = Some("Recording".to_owned());
                self.stream = Stream::Recorder {
                    state,
                    phase: Phase::Recording(Duration::ZERO),
                    device,
                    is_plain: facts.is_plain,
                };
            }
            Err(error) => self.fail_recorder(&error, Activity::Recording, facts),
        }
    }

    fn start_monitor(&mut self, facts: &TestFacts) {
        let Some(device) = facts.device.clone() else {
            return;
        };

        // The old stream has to end first, the new one may need its device.
        self.stream = Stream::Nothing;
        self.monitor_failure = None;
        match self.listener.monitor(&device) {
            Ok(state) => self.stream = Stream::Monitor { state, device },
            Err(error) => self.monitor_failure = Some(MonitorFailure::new(error, facts.now)),
        }
    }

    fn end_recorder(&mut self) {
        let done = match &self.stream {
            Stream::Recorder { phase: Phase::Playing(_), .. } => "Playing done",
            _ => "Recording done",
        };
        self.to_say = Some(done.to_owned());
        self.stream = Stream::Nothing;
    }

    fn fail_recorder(&mut self, error: &DeviceError, activity: Activity, facts: &TestFacts) {
        let sentence = failure(error, activity, facts);
        self.to_say = Some(sentence.clone());
        self.recorder_failure = Some(sentence);
        self.stream = Stream::Nothing;
    }

    fn explain_monitor_failure(&mut self, facts: &TestFacts) {
        if let Some(monitor) = &mut self.monitor_failure
            && monitor.sentence.is_none()
            && monitor.is_explained(facts.now)
        {
            let activity = Activity::Monitoring { microphone_left: monitor.microphone_left };
            let sentence = failure(&monitor.error, activity, facts);
            self.to_say = Some(sentence.clone());
            monitor.sentence = Some(sentence);
        }
    }

    fn show(&mut self, facts: &TestFacts) {
        let blocker = facts.blocker.map(TestBlocker::reason);
        let (action, progress, text) = match &self.stream {
            Stream::Recorder { phase, is_plain, .. } => show_phase(*phase, *is_plain),
            _ => (
                RecorderAction::Record,
                None,
                self.recorder_failure
                    .clone()
                    .unwrap_or_else(|| blocker.unwrap_or(RECORD_HELP).to_owned()),
            ),
        };
        let monitor_is_on = matches!(self.stream, Stream::Monitor { .. });
        let monitor_help = if monitor_is_on {
            let microphone = &facts.microphone;
            format!("You hear {microphone}. Closing this window turns this off.")
        } else {
            blocker.unwrap_or(MONITOR_HELP).to_owned()
        };

        self.shown = TestShown {
            blocker,
            action,
            progress,
            text,
            text_is_failure: action == RecorderAction::Record && self.recorder_failure.is_some(),
            monitor_is_on,
            monitor_help,
            monitor_failure: self
                .monitor_failure
                .as_ref()
                .and_then(|failure| failure.sentence.clone()),
            spoken: self.next_spoken(),
        };
    }

    fn next_spoken(&mut self) -> String {
        // A region is silent when the same text comes twice in a row, so we empty it first.
        if self.to_say.as_ref() == Some(&self.shown.spoken) {
            return String::new();
        }

        let shown = mem::take(&mut self.shown.spoken);
        self.to_say.take().unwrap_or(shown)
    }
}

fn show_phase(phase: Phase, is_plain: bool) -> (RecorderAction, Option<Progress>, String) {
    let percent = |time: Duration| (time.as_secs_f64() / LENGTH.as_secs_f64() * 100.0) as u8;
    let length = LENGTH.as_secs();
    match phase {
        Phase::Recording(recorded) => {
            let left = LENGTH.saturating_sub(recorded).as_secs_f64().ceil();
            let progress = Progress { name: "Recording", percent: percent(recorded) };
            let text = format!("Recording, {left} s left");
            (RecorderAction::StopRecording, Some(progress), text)
        }
        Phase::Playing(played) => {
            let warning = if is_plain {
                "This is the plain microphone. "
            } else {
                ""
            };
            let progress = Progress { name: "Playing", percent: percent(played) };
            let text = format!("{warning}Playing, {} of {length} s", played.as_secs());
            (RecorderAction::StopPlaying, Some(progress), text)
        }
    }
}

fn failure(error: &DeviceError, activity: Activity, facts: &TestFacts) -> String {
    let microphone = &facts.microphone;
    if (error, activity) == (&DeviceError::DeviceGone, Activity::Recording) {
        return format!("{microphone} was unplugged. Plug it back in and record again.");
    }

    let (lead, again) = match activity {
        Activity::Recording => ("Could not record.", "record again"),
        Activity::Playing => ("Could not play.", "record again"),
        Activity::Monitoring { .. } => ("The live monitor stopped.", "turn it on again"),
    };
    let cause = match (error, activity) {
        (_, Activity::Monitoring { microphone_left: true }) => {
            format!("{microphone} was unplugged. It goes on when you plug it back in.")
        }
        (DeviceError::NoDefaultOutput, _) => {
            let this_pc = this_pc(facts.system);
            format!("{this_pc} finds no speakers or headphones. Plug some in and {again}.")
        }
        (DeviceError::DeviceGone, _) => {
            format!("The speakers or headphones were unplugged. Plug them back in and {again}.")
        }
        (DeviceError::InUse, _) => {
            let device = match activity {
                Activity::Recording => microphone.clone(),
                Activity::Playing => "the speakers or headphones".to_owned(),
                Activity::Monitoring { .. } => format!("{microphone} or the speakers"),
            };
            format!("Another app holds {device} for itself. Close that app and {again}.")
        }
        (DeviceError::AccessDenied, _) if facts.system == System::Windows => format!(
            "Windows does not let desktop apps use the microphone. Allow it in the Windows \
             settings under Privacy & security, Microphone, then {again}."
        ),
        (_, Activity::Playing) => format!(
            "The speakers or headphones did not start. Unplug them, plug them back in and {again}."
        ),
        _ => format!("{microphone} did not start. Unplug it, plug it back in and {again}."),
    };

    format!("{lead} {cause}")
}

#[cfg(test)]
mod tests {
    use super::super::fake_listener::FakeListener;
    use super::*;

    const DESIGN: &str = include_str!("../../../../../docs/design/sections.md");
    const NO_OUTPUT: DeviceError = DeviceError::NoDefaultOutput;

    /// The section over fake streams, with the facts of a microphone that works.
    struct Section {
        test: SoundTest,
        streams: FakeListener,
        facts: TestFacts,
    }

    impl Section {
        fn new() -> Self {
            let streams = FakeListener::default();
            let facts = TestFacts {
                system: System::Windows,
                blocker: None,
                device: Some(DeviceId::new("a")),
                microphone: "{name}".to_owned(),
                is_plain: false,
                now: Instant::now(),
            };
            let mut section = Self {
                test: SoundTest::new(Box::new(streams.clone())),
                streams,
                facts,
            };
            section.look();

            section
        }

        fn look(&mut self) -> &TestShown {
            self.test.look(&self.facts);
            self.test.shown()
        }

        fn look_later(&mut self) -> &TestShown {
            self.facts.now += STATUS_SETTLE;
            self.look()
        }

        fn press(&mut self) -> &TestShown {
            self.test.press(&self.facts);
            self.test.shown()
        }

        fn switch_monitor(&mut self, is_on: bool) -> &TestShown {
            self.test.switch_monitor(is_on, &self.facts);
            self.test.shown()
        }

        fn record_to(&mut self, state: RecorderState) -> &TestShown {
            self.streams.set_recorder(state);
            self.look()
        }

        fn monitor_to(&mut self, state: StreamState) -> &TestShown {
            self.streams.set_monitor(state);
            self.look()
        }

        fn block(&mut self, blocker: impl Into<Option<TestBlocker>>) -> &TestShown {
            self.facts.blocker = blocker.into();
            self.look()
        }
    }

    fn recorded(milliseconds: u64) -> RecorderState {
        RecorderState::Recording { recorded: Duration::from_millis(milliseconds) }
    }

    fn played(milliseconds: u64) -> RecorderState {
        RecorderState::Playing { played: Duration::from_millis(milliseconds) }
    }

    #[test]
    fn nothing_listens_until_a_control_is_pressed() {
        let mut section = Section::new();
        let shown = section.look();

        assert_eq!(shown.action, RecorderAction::Record);
        assert_eq!(shown.text, RECORD_HELP);
        assert!(!shown.monitor_is_on);
        assert_eq!(shown.monitor_help, MONITOR_HELP);
        assert_eq!(shown.spoken, "");
        assert!(section.streams.starts().is_empty());
    }

    #[test]
    fn a_recording_counts_down_and_then_plays_by_itself() {
        let mut section = Section::new();

        let shown = section.press();
        assert_eq!(shown.action, RecorderAction::StopRecording);
        assert_eq!(shown.text, "Recording, 10 s left");
        assert_eq!(shown.spoken, "Recording");

        let shown = section.record_to(recorded(3_010));
        assert_eq!(shown.text, "Recording, 7 s left");
        let progress = Progress { name: "Recording", percent: 30 };
        assert_eq!(shown.progress, Some(progress));
        assert_eq!(shown.spoken, "Recording");

        let shown = section.record_to(played(4_200));
        assert_eq!(shown.action, RecorderAction::StopPlaying);
        assert_eq!(shown.text, "Playing, 4 of 10 s");
        let progress = Progress { name: "Playing", percent: 42 };
        assert_eq!(shown.progress, Some(progress));
        assert_eq!(shown.spoken, "Recording done. Playing");

        let shown = section.record_to(RecorderState::Finished);
        assert_eq!(shown.action, RecorderAction::Record);
        assert_eq!(shown.progress, None);
        assert_eq!(shown.text, RECORD_HELP);
        assert_eq!(shown.spoken, "Playing done");
        assert!(!section.streams.records());
        assert_eq!(section.streams.starts(), ["record a"]);
    }

    #[test]
    fn stop_ends_the_recording_and_the_playback() {
        for (state, spoken) in [
            (recorded(500), "Recording done"),
            (played(500), "Playing done"),
        ] {
            let mut section = Section::new();
            section.press();
            section.record_to(state);

            let shown = section.press();

            assert_eq!(shown.action, RecorderAction::Record);
            assert!(!shown.text_is_failure);
            assert_eq!(shown.spoken, spoken);
            assert!(!section.streams.records());
        }
    }

    #[test]
    fn a_take_of_the_plain_sound_says_so_also_after_the_sound_changed() {
        let mut section = Section::new();
        section.facts.is_plain = true;
        section.press();
        section.record_to(recorded(9_990));

        section.facts.is_plain = false;
        let shown = section.record_to(played(0));

        let text = "This is the plain microphone. Playing, 0 of 10 s";
        assert_eq!(shown.text, text);
    }

    #[test]
    fn every_failure_of_the_recorder_is_told_until_the_next_press() {
        let gone = DeviceError::DeviceGone;
        let code = DeviceError::System { action: "opening", code: 5 };
        for (state, error, told) in [
            (
                recorded(2_000),
                gone.clone(),
                "{name} was unplugged. Plug it back in",
            ),
            (
                RecorderState::Starting,
                DeviceError::InUse,
                "Could not record. Another app holds {name} for itself.",
            ),
            (
                RecorderState::Starting,
                DeviceError::AccessDenied,
                "Could not record. Windows does not let desktop apps use the microphone.",
            ),
            (
                recorded(9_990),
                NO_OUTPUT,
                "Could not play. Windows finds no speakers or headphones.",
            ),
            (
                played(2_000),
                gone,
                "Could not play. The speakers or headphones were unplugged.",
            ),
            (
                played(0),
                code.clone(),
                "Could not play. The speakers or headphones did not start.",
            ),
            (
                RecorderState::Starting,
                code,
                "Could not record. {name} did not start.",
            ),
        ] {
            let mut section = Section::new();
            section.press();
            section.record_to(state);

            let shown = section.record_to(RecorderState::Failed(error)).clone();

            assert!(shown.text.starts_with(told), "{} is not {told}", shown.text);
            assert!(shown.text_is_failure);
            assert_eq!(shown.action, RecorderAction::Record);
            assert_eq!(shown.spoken, shown.text);
            assert!(!section.streams.records());
            assert_eq!(section.look().text, shown.text);
            assert!(!section.press().text_is_failure);
        }
    }

    #[test]
    fn a_start_that_fails_at_once_is_told_too() {
        let mut section = Section::new();
        section.streams.refuse(DeviceError::InUse);

        let shown = section.press();
        assert!(shown.text_is_failure);
        assert_eq!(shown.action, RecorderAction::Record);

        let shown = section.switch_monitor(true);
        assert!(!shown.monitor_is_on);
        assert!(shown.monitor_failure.is_some());
    }

    /// What a region speaks on its own: every new text that isn't empty.
    fn heard(section: &mut Section, act: impl Fn(&mut Section)) -> Vec<String> {
        let mut last = section.look().spoken.clone();
        let mut heard = Vec::new();
        act(section);
        for _ in 0..3 {
            let spoken = section.test.shown().spoken.clone();
            if spoken != last && !spoken.is_empty() {
                heard.push(spoken.clone());
            }
            last = spoken;
            section.look();
        }

        heard
    }

    #[test]
    fn the_same_failure_is_spoken_each_time_it_happens() {
        let press = |section: &mut Section| {
            section.press();
        };
        let turn_on = |section: &mut Section| {
            section.switch_monitor(true);
        };

        let mut section = Section::new();
        section.streams.refuse(DeviceError::InUse);
        for _ in 0..2 {
            let recorder = heard(&mut section, press);
            assert_eq!(recorder.len(), 1, "{recorder:?}");
            assert!(recorder[0].starts_with("Could not record."));
        }
        for _ in 0..2 {
            let monitor = heard(&mut section, turn_on);
            assert_eq!(monitor.len(), 1, "{monitor:?}");
            assert!(monitor[0].starts_with("The live monitor stopped."));
        }
    }

    #[test]
    fn a_monitor_that_stops_a_second_time_is_heard_again() {
        let mut section = Section::new();
        for _ in 0..2 {
            let monitor = heard(&mut section, |section| {
                section.switch_monitor(true);
                section.look();
                section.monitor_to(StreamState::Failed(NO_OUTPUT));
            });
            assert_eq!(monitor.len(), 1, "{monitor:?}");
        }
    }

    #[test]
    fn a_microphone_pulled_out_of_a_recording_is_told_once_whoever_notices_first() {
        let told = "{name} was unplugged. Plug it back in and record again.";

        let mut stream_first = Section::new();
        stream_first.press();
        stream_first.record_to(RecorderState::Failed(DeviceError::DeviceGone));
        let shown = stream_first.block(TestBlocker::NoMicrophone);
        assert_eq!(shown.text, told);
        assert_eq!(shown.blocker, Some("Needs a connected microphone."));

        let mut list_first = Section::new();
        list_first.press();
        list_first.record_to(recorded(2_000));
        let shown = list_first.block(TestBlocker::NoMicrophone);
        assert_eq!(shown.text, told);
        assert!(!list_first.streams.records());
    }

    #[test]
    fn every_blocker_gives_its_reason_to_both_controls_and_ends_what_runs() {
        for (blocker, reason) in [
            (TestBlocker::SetupRuns, "Wait until the setup step is done."),
            (TestBlocker::NoMicrophone, "Needs a connected microphone."),
            (TestBlocker::NoDaemon, "Needs the daemon."),
            (
                TestBlocker::WrongFormat,
                "Needs the microphone at 48,000 Hz.",
            ),
        ] {
            let mut section = Section::new();
            let shown = section.block(blocker);
            assert_eq!(shown.blocker, Some(reason));
            assert_eq!((&*shown.text, &*shown.monitor_help), (reason, reason));
            section.press();
            section.switch_monitor(true);
            assert!(section.streams.starts().is_empty(), "{blocker:?}");

            let mut section = Section::new();
            section.press();
            section.record_to(played(2_000));
            section.block(blocker);
            assert!(!section.streams.records(), "{blocker:?}");

            let mut section = Section::new();
            section.switch_monitor(true);
            assert!(!section.block(blocker).monitor_is_on);
            assert!(!section.streams.monitors(), "{blocker:?}");
        }
    }

    #[test]
    fn the_monitor_says_whom_you_hear_and_goes_off_by_the_switch() {
        let mut section = Section::new();

        let shown = section.switch_monitor(true);
        assert!(shown.monitor_is_on);
        let help = "You hear {name}. Closing this window turns this off.";
        assert_eq!(shown.monitor_help, help);
        assert!(section.monitor_to(StreamState::Running).monitor_is_on);

        assert!(!section.switch_monitor(false).monitor_is_on);
        assert!(!section.streams.monitors());
    }

    #[test]
    fn the_recorder_and_the_monitor_never_run_together() {
        let mut section = Section::new();
        section.switch_monitor(true);

        assert!(!section.press().monitor_is_on);
        assert!(section.streams.records() && !section.streams.monitors());

        let shown = section.switch_monitor(true);
        assert_eq!(shown.action, RecorderAction::Record);
        assert!(section.streams.monitors() && !section.streams.records());
    }

    #[test]
    fn the_monitor_comes_back_with_the_microphone() {
        let mut section = Section::new();
        section.switch_monitor(true);
        section.monitor_to(StreamState::Failed(DeviceError::DeviceGone));
        assert_eq!(section.look().monitor_failure, None);

        let shown = section.block(TestBlocker::NoMicrophone);
        let told = "The live monitor stopped. {name} was unplugged. It goes on when you plug it \
                    back in.";
        assert_eq!(shown.monitor_failure.as_deref(), Some(told));
        assert_eq!(shown.spoken, told);

        // Another port gives it another ID.
        section.facts.device = Some(DeviceId::new("b"));
        let shown = section.block(None);
        assert!(shown.monitor_is_on);
        assert_eq!(shown.monitor_failure, None);
        assert_eq!(section.streams.starts(), ["monitor a", "monitor b"]);
    }

    #[test]
    fn a_monitor_that_was_turned_off_or_stopped_by_the_setup_stays_off() {
        let mut turned_off = Section::new();
        turned_off.switch_monitor(true);
        turned_off.block(TestBlocker::NoMicrophone);
        turned_off.switch_monitor(false);
        assert!(!turned_off.block(None).monitor_is_on);

        let mut setup_ran = Section::new();
        setup_ran.switch_monitor(true);
        setup_ran.block(TestBlocker::SetupRuns);
        setup_ran.block(TestBlocker::NoMicrophone);
        assert!(!setup_ran.block(None).monitor_is_on);
    }

    #[test]
    fn a_lost_output_stops_the_monitor_for_good() {
        let mut section = Section::new();
        section.switch_monitor(true);

        section.monitor_to(StreamState::Failed(DeviceError::DeviceGone));
        let shown = section.look_later();
        let told = shown.monitor_failure.clone().unwrap();
        assert!(
            told.starts_with("The live monitor stopped. The speakers or headphones"),
            "{told}"
        );
        assert!(!section.look_later().monitor_is_on);

        let shown = section.switch_monitor(true);
        assert_eq!(shown.monitor_failure, None);
        let shown = section.monitor_to(StreamState::Failed(NO_OUTPUT));
        let told = shown.monitor_failure.as_deref().unwrap();
        assert!(told.contains("Windows finds no speakers or headphones."));

        section.block(TestBlocker::NoMicrophone);
        assert!(!section.block(None).monitor_is_on);
    }

    #[test]
    fn a_monitor_that_fails_again_after_its_return_does_not_try_for_ever() {
        let mut section = Section::new();
        section.switch_monitor(true);
        section.block(TestBlocker::NoMicrophone);
        section.block(None);

        section.monitor_to(StreamState::Failed(DeviceError::DeviceGone));
        section.look_later();
        section.look_later();

        assert_eq!(section.streams.starts().len(), 2);
    }

    #[test]
    fn another_microphone_moves_the_monitor_and_ends_the_recording() {
        let mut section = Section::new();
        section.switch_monitor(true);
        section.facts.device = Some(DeviceId::new("b"));
        assert!(section.look().monitor_is_on);
        assert_eq!(section.streams.starts(), ["monitor a", "monitor b"]);

        section.press();
        section.facts.device = Some(DeviceId::new("a"));
        assert_eq!(section.look().action, RecorderAction::Record);
        assert!(!section.streams.records());
    }

    #[test]
    fn dropping_the_section_ends_its_streams() {
        let mut section = Section::new();
        section.press();
        let streams = section.streams.clone();
        assert!(streams.records());

        drop(section);

        assert!(!streams.records());
    }

    #[test]
    fn the_words_are_the_ones_in_the_design() {
        let design = DESIGN.split_whitespace().collect::<Vec<_>>().join(" ");
        let design = design.replace("{This PC}", "Windows");
        let facts = Section::new().facts;
        let recorder = |error| failure(&error, Activity::Recording, &facts);
        let code = DeviceError::System { action: "opening", code: 5 };

        let mut words = vec![
            MONITOR_HELP.to_owned(),
            recorder(DeviceError::InUse),
            recorder(DeviceError::AccessDenied),
            recorder(code),
        ];
        words.extend(
            [
                TestBlocker::SetupRuns,
                TestBlocker::NoMicrophone,
                TestBlocker::NoDaemon,
                TestBlocker::WrongFormat,
            ]
            .map(|blocker| blocker.reason().to_owned()),
        );
        let recording = Phase::Recording(Duration::from_secs(3));
        let playing = Phase::Playing(Duration::from_secs(4));
        for (action, _, text) in [show_phase(recording, false), show_phase(playing, false)] {
            words.push(text);
            words.push(action.label().to_owned());
        }
        words.push(RecorderAction::Record.label().to_owned());

        for word in words {
            assert!(design.contains(&format!("“{word}”")), "{word}");
        }
    }
}
