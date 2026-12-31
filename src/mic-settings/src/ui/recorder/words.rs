//! Everything the recorder says, in the words of `docs/design/recorder.md`.

use std::path::Path;

use mic_settings_devices::{DeviceError, STREAM_RATE_HZ};

use crate::record::microphone::{Effects, Refusal};
use crate::record::take::Label;
use crate::ui::model::{Mark, System, this_pc};
use crate::ui::recorder::model::{
    KeptTake, LastTake, Notice, Pressed, Progress, Recorder, ShownTime, Status,
};

pub const KEEP_HELP: &str = "Your press stays out of the take, with 1 s around it. Kept is the \
                             longest stretch without a press.";

/// The names of `KEEP_LENGTHS`, as shown and as spoken.
pub const KEEP_NAMES: [(&str, &str); 3] = [
    ("15 s", "Keep the last 15 seconds"),
    ("1 min", "Keep the last minute"),
    ("5 min", "Keep the last 5 minutes"),
];

pub fn label_name(label: Label) -> &'static str {
    match label {
        Label::Typing => "Typing",
        Label::Mouse => "Mouse",
        Label::Room => "Room",
        Label::Speech => "Speech",
        Label::Keep => "Sounds to keep",
        Label::SpeechTypingTest => "Talking while typing",
    }
}

fn what_belongs(label: Label) -> &'static str {
    match label {
        Label::Typing => "Only the keyboard: normal, fast, and as in a game. No talking.",
        Label::Mouse => "Only the mouse: clicks and the scroll wheel. No talking.",
        Label::Room => "The quiet room with its fans. No typing, no clicks, no talking.",
        Label::Speech => {
            "Only your voice, with no keyboard or mouse behind it. The training adds the clicks \
             itself."
        }
        Label::Keep => "Dropped things, cups, eating and drinking. No keys and no clicks.",
        Label::SpeechTypingTest => {
            "You talk and type at once. Only for listening to the result, the training never \
             hears it."
        }
    }
}

fn hint(progress: &Progress) -> &'static str {
    if !progress.has_its_takes() {
        "Needs 2 takes or more: one is held back to test with."
    } else if progress.has_its_minutes() {
        "It has its minutes. More does no harm."
    } else {
        "Best are takes of about the same length."
    }
}

/// One row of the label list.
#[derive(Clone, Debug, PartialEq)]
pub struct LabelWords {
    pub name: &'static str,
    pub minutes: String,
    pub takes: String,
    pub is_done: bool,
    /// The one line of the small layout.
    pub short: String,
    pub spoken: String,
}

impl LabelWords {
    fn new(label: Label, progress: &Progress) -> Self {
        let name = label_name(label);
        let recorded = minutes(progress.count.seconds);
        let asked = progress.minutes_asked;
        let takes = counted(progress.count.takes as u64, "take");
        let done = if progress.is_done() { ", done" } else { "" };

        Self {
            name,
            minutes: format!("{recorded} of {asked}"),
            takes: progress.count.takes.to_string(),
            is_done: progress.is_done(),
            short: format!("{name}, {recorded} of {asked}, {takes}"),
            spoken: format!("{name}, {recorded} of {asked} minutes, {takes}{done}"),
        }
    }
}

/// Rounds down to a tenth, so a label never looks done before it is.
fn minutes(seconds: f64) -> String {
    let tenths = (seconds / 6.0).floor() as u64;
    match (tenths / 10, tenths % 10) {
        (whole, 0) => whole.to_string(),
        (whole, tenth) => format!("{whole}.{tenth}"),
    }
}

fn counted(number: u64, unit: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {unit}{plural}")
}

fn whole_seconds(samples: u64) -> u64 {
    samples / u64::from(STREAM_RATE_HZ)
}

fn clock(samples: u64) -> String {
    let seconds = whole_seconds(samples);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn spoken_length(samples: u64) -> String {
    let seconds = whole_seconds(samples);
    let rest = counted(seconds % 60, "second");
    match seconds / 60 {
        0 => rest,
        minutes => format!("{} {rest}", counted(minutes, "minute")),
    }
}

/// The shape beside the status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusShape {
    /// A take runs.
    Dot,
    Icon(Mark),
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatusWords {
    pub shape: StatusShape,
    pub title: &'static str,
    pub sentence: String,
}

impl StatusWords {
    fn new(status: &Status, label: Label, name_part: &str, system: System) -> Self {
        let warning = StatusShape::Icon(Mark::Warning);
        let info = StatusShape::Icon(Mark::Info);
        let label = label_name(label);
        let (shape, title, sentence) = match status {
            Status::GetReady => (
                StatusShape::Dot,
                "Get ready",
                "The take begins in 1 s, so your press is not in it.".to_owned(),
            ),
            Status::Recording { is_silent: true } => (
                StatusShape::Dot,
                "Recording",
                format!("{label}. No sound arrives, check whether the microphone is muted."),
            ),
            Status::Recording { is_silent: false } => (
                StatusShape::Dot,
                "Recording",
                format!("{label}. Press Stop to end and save it."),
            ),
            Status::Refused(refusal) => (
                warning,
                refused_title(refusal),
                refused_sentence(refusal, name_part, system),
            ),
            Status::Opening { name } => {
                let name = name.as_deref().unwrap_or("The microphone");
                (
                    info,
                    "Opening the microphone",
                    format!("{name} is starting."),
                )
            }
            Status::Silent { name } => (
                warning,
                "No sound",
                format!("{name} sends only silence. Check whether it is muted."),
            ),
            Status::Listening { name } => (
                info,
                "Listening",
                format!(
                    "Listens to {name} while this window is open. What you do not save is only in \
                     memory, and gone when you close it. Nothing leaves this PC."
                ),
            ),
        };

        Self { shape, title, sentence }
    }
}

fn refused_title(refusal: &Refusal) -> &'static str {
    match refusal {
        Refusal::NoneConnected | Refusal::NoneFits { .. } | Refusal::NoDefault => "No microphone",
        Refusal::Gone { .. } => "Microphone unplugged",
        _ => "Cannot record",
    }
}

fn refused_sentence(refusal: &Refusal, name_part: &str, system: System) -> String {
    let pc = this_pc(system);
    match refusal {
        Refusal::NoneConnected => {
            format!("{pc} finds no microphone. Plug one in, this goes on by itself.")
        }
        Refusal::NoneFits { .. } => format!(
            "No connected microphone has “{name_part}” in its name. Plug it in, this goes on by \
             itself."
        ),
        Refusal::SeveralFit { names, .. } => format!(
            "“{name_part}” fits more than one microphone: {}. Close this window and start it with \
             more of the name.",
            names.join(", ")
        ),
        Refusal::NoDefault => "No microphone is the default of the system. Set one in the sound \
                               settings, this goes on by itself."
            .to_owned(),
        Refusal::Gone { name } => format!(
            "{name} is not connected. Plug it back in, this goes on by itself. What was in memory \
             is gone."
        ),
        Refusal::OursInstalled { .. } | Refusal::WrongFormat { .. } | Refusal::NoRawMode { .. } => {
            with_a_capital(&refusal.to_string())
        }
        Refusal::InstallUnknown { name, .. } => format!(
            "{pc} does not say whether our sound chain is on {name}. This window asks again by \
             itself."
        ),
        Refusal::NotListed(DeviceError::AccessDenied)
        | Refusal::NotOpened { error: DeviceError::AccessDenied, .. } => {
            "Windows does not let desktop apps use the microphone. Allow it in the Windows \
             settings under Privacy & security, Microphone."
                .to_owned()
        }
        Refusal::NotOpened { name, error: DeviceError::InUse } => {
            format!("Another app holds {name} for itself. Close that app, this goes on by itself.")
        }
        Refusal::NotOpened { name, .. } => did_not_start(name),
        Refusal::NotListed(_) => did_not_start("The microphone"),
    }
}

fn did_not_start(name: &str) -> String {
    format!("{name} did not start. Unplug it and plug it back in.")
}

fn with_a_capital(sentence: &str) -> String {
    let mut letters = sentence.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NoticeWords {
    pub mark: Mark,
    pub text: String,
    /// For the small layout, without a path that can be of any length.
    pub short: String,
}

impl NoticeWords {
    fn new(notice: &Notice, folder: &Path, system: System) -> Self {
        let (pc, folder) = (this_pc(system), folder.display());
        let check = "Check the folder and its free space, then press";
        let (mark, text) = match notice {
            Notice::TakeTooShort { samples } => (
                Mark::Info,
                format!(
                    "Not saved. {} s is too short, the training needs 5 s or more.",
                    whole_seconds(*samples)
                ),
            ),
            Notice::KeepTooShort { samples } => (
                Mark::Info,
                format!(
                    "Not saved. Only {} s are new, and the training needs 5 s or more.",
                    whole_seconds(*samples)
                ),
            ),
            Notice::TooLoud => (
                Mark::Warning,
                "Too loud in places. Lower the gain or move back.".to_owned(),
            ),
            Notice::MicrophoneLeft { name, was_too_short } => {
                let more = if *was_too_short {
                    " It was too short to save."
                } else {
                    ""
                };
                (
                    Mark::Warning,
                    format!("{name} went away, so the take ended there.{more}"),
                )
            }
            Notice::ReachedLongest => (
                Mark::Info,
                "The take reached 6 hours, so it ended there.".to_owned(),
            ),
            Notice::StartRefused => (
                Mark::Failed,
                format!("Not saved. {pc} cannot write to {folder}. {check} Start again."),
            ),
            Notice::KeepRefused => (
                Mark::Failed,
                format!(
                    "Not saved. {pc} cannot write to {folder}. {check} the length again. The sound \
                     is still in memory."
                ),
            ),
            Notice::CutOff => (
                Mark::Failed,
                format!(
                    "{pc} cannot write any more to {folder}, so the take ended there. Free some \
                     space before the next one."
                ),
            ),
            Notice::UndoRefused { file } => (
                Mark::Failed,
                format!(
                    "Could not delete {file}. Close the program that has it open, then press Undo \
                     again."
                ),
            ),
        };

        let short = match notice {
            Notice::StartRefused => format!("Not saved. {check} Start again."),
            Notice::KeepRefused => "Not saved. Check the folder, then press again. The sound is \
                                    still in memory."
                .to_owned(),
            Notice::CutOff => {
                "The folder takes no more, so the take ended there. Free some space.".to_owned()
            }
            Notice::UndoRefused { .. } => "Could not delete it. Close the program that has it \
                                           open, then press Undo again."
                .to_owned(),
            _ => text.clone(),
        };

        Self { mark, text, short }
    }
}

/// The last take in both layouts.
#[derive(Clone, Debug, PartialEq)]
pub struct LastWords {
    pub line: String,
    /// The length and what is wrong with it. Only a saved take has one.
    pub length: Option<String>,
    pub short: String,
    pub is_warning: bool,
    spoken: String,
}

impl LastWords {
    fn new(last: &LastTake, folder: &Path) -> Self {
        let plain = |line: String, short: &str| Self {
            spoken: line.clone(),
            line,
            length: None,
            short: short.to_owned(),
            is_warning: false,
        };
        match last {
            LastTake::None => plain(
                format!(
                    "Nothing saved yet in this window. Takes go to {}.",
                    folder.display()
                ),
                "Listens while open. Unsaved sound is only in memory. Nothing leaves this PC.",
            ),
            LastTake::Deleted { file } => plain(
                format!("Deleted {file}. Its sound is gone."),
                "Deleted. Its sound is gone.",
            ),
            LastTake::WasGone { file } => plain(
                format!("{file} is not there any more."),
                "It is not there any more.",
            ),
            LastTake::Saved(kept) => Self::saved(kept),
        }
    }

    fn saved(kept: &KeptTake) -> Self {
        let label = label_name(kept.label);
        let samples = kept.saved.length_samples;
        let flaws: String = flaws(kept).iter().map(|flaw| format!(", {flaw}")).collect();
        let length = format!("{}{flaws}", clock(samples));

        Self {
            line: kept.file(),
            short: format!("{label}, {length}"),
            length: Some(length),
            is_warning: !flaws.is_empty(),
            spoken: format!("Saved. {label}, {}{flaws}", spoken_length(samples)),
        }
    }
}

fn flaws(kept: &KeptTake) -> Vec<String> {
    let mut flaws = Vec::new();
    if kept.saved.level.is_silent() {
        flaws.push("no sound in it".to_owned());
    }
    if kept.saved.level.clipped_samples > 0 {
        flaws.push("too loud in places".to_owned());
    }
    match kept.losses {
        0 => {}
        1 => flaws.push("sound lost once".to_owned()),
        losses => flaws.push(format!("sound lost {losses} times")),
    }
    if kept.effects != Effects::None {
        flaws.push("with effects".to_owned());
    }

    flaws
}

#[derive(Clone, Debug, PartialEq)]
pub enum TimeWords {
    OfTake(String),
    InMemory(String),
}

/// All that the window shows and says, except the level.
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub status: StatusWords,
    /// Is there nothing to record from? Then its sentence is the main thing.
    pub is_refused: bool,
    pub time: Option<TimeWords>,
    pub labels: [LabelWords; Label::ALL.len()],
    pub chosen: usize,
    pub what_belongs: &'static str,
    pub hint: &'static str,
    pub is_taking: bool,
    pub can_choose: bool,
    pub can_record: bool,
    pub pressed: Option<Pressed>,
    pub notice: Option<NoticeWords>,
    pub last: LastWords,
    pub has_undo: bool,
    pub can_undo: bool,
    pub presses: usize,
}

impl Face {
    pub fn of(recorder: &Recorder, system: System) -> Self {
        let status = recorder.status();
        let label = recorder.label();
        let folder = recorder.out();
        let time = recorder.time().map(|time| match time {
            ShownTime::OfTake { samples } => TimeWords::OfTake(clock(samples)),
            ShownTime::InMemory { samples } => TimeWords::InMemory(clock(samples)),
        });
        let name_part = recorder.name_part().unwrap_or_default();

        Self {
            status: StatusWords::new(status, label, name_part, system),
            is_refused: matches!(status, Status::Refused(_)),
            time,
            labels: Label::ALL.map(|label| LabelWords::new(label, &recorder.progress(label))),
            chosen: label as usize,
            what_belongs: what_belongs(label),
            hint: hint(&recorder.progress(label)),
            is_taking: recorder.is_taking(),
            can_choose: recorder.can_choose(),
            can_record: recorder.can_record(),
            pressed: recorder.pressed(),
            notice: recorder
                .notice()
                .map(|notice| NoticeWords::new(notice, folder, system)),
            last: LastWords::new(recorder.last(), folder),
            has_undo: recorder.has_undo(),
            can_undo: recorder.can_undo(),
            presses: recorder.presses(),
        }
    }

    /// What a reader hears of the status. Nothing during a take, which would record it.
    pub fn status_spoken(&self, status: &Status) -> Option<String> {
        let is_said = matches!(
            status,
            Status::Refused(_) | Status::Silent { .. } | Status::Listening { .. }
        );
        let StatusWords { title, sentence, .. } = &self.status;

        is_said.then(|| format!("{title}. {sentence}"))
    }

    pub fn label_spoken(&self) -> String {
        format!("{} {}", self.what_belongs, self.hint)
    }

    /// The notice and then the take, as far as the last press made one.
    pub fn result_spoken(&self, last_is_new: bool) -> String {
        if self.is_taking {
            return String::new();
        }

        let notice = self.notice.as_ref().map(|notice| notice.text.as_str());
        let last = last_is_new.then_some(self.last.spoken.as_str());
        let parts: Vec<_> = notice.into_iter().chain(last).collect();
        parts.join(" ")
    }

    /// The sentence that the small layout shows although a take or the memory goes on.
    pub fn urgent_sentence(&self, status: &Status) -> Option<&str> {
        let is_urgent = matches!(
            status,
            Status::Recording { is_silent: true } | Status::Silent { .. }
        );
        is_urgent.then_some(self.status.sentence.as_str())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::record::library::Count;
    use crate::record::take::{Level, SavedTake};
    use crate::ui::tokens::{MINUTES_ASKED, PRESS_MARGIN, TAKES_NEEDED};

    const DESIGN: &str = include_str!("../../../../../docs/design/recorder.md");

    fn assert_is_in_the_design(text: &str) {
        assert!(DESIGN.contains(text), "not in the design: {text}");
    }

    fn all_statuses() -> Vec<Status> {
        let name = || "{name}".to_owned();
        let name_part = || "{device}".to_owned();
        let failed = |error| Refusal::NotOpened { name: name(), error };
        let refusals = [
            Refusal::NoneConnected,
            Refusal::NoneFits { name_part: name_part() },
            Refusal::SeveralFit {
                name_part: name_part(),
                names: vec!["{names}".to_owned()],
            },
            Refusal::NoDefault,
            Refusal::Gone { name: name() },
            Refusal::OursInstalled { name: name() },
            Refusal::InstallUnknown { name: name(), reason: String::new() },
            failed(DeviceError::AccessDenied),
            failed(DeviceError::InUse),
            failed(DeviceError::Stalled),
        ];
        let mut statuses = vec![
            Status::GetReady,
            Status::Recording { is_silent: true },
            Status::Recording { is_silent: false },
            Status::Opening { name: Some(name()) },
            Status::Silent { name: name() },
            Status::Listening { name: name() },
        ];
        statuses.extend(refusals.map(Status::Refused));

        statuses
    }

    #[test]
    fn every_status_says_what_the_design_says() {
        for status in all_statuses() {
            let words = StatusWords::new(&status, Label::Room, "{device}", System::Windows);
            let sentence = words
                .sentence
                .replace("Room. ", "{Label}. ")
                .replace("Windows finds", "{This PC} finds");
            assert_is_in_the_design(&format!("“{}”", words.title));
            assert_is_in_the_design(&format!("“{sentence}”"));

            let is_warning = !matches!(
                status,
                Status::GetReady
                    | Status::Recording { .. }
                    | Status::Opening { .. }
                    | Status::Listening { .. }
            );
            let has_warning = words.shape == StatusShape::Icon(Mark::Warning);
            assert_eq!(has_warning, is_warning, "{status:?}");
        }
    }

    #[test]
    fn the_sentences_of_the_terminal_begin_with_a_capital() {
        let refusal = Refusal::OursInstalled { name: "Mic".to_owned() };
        let sentence = refused_sentence(&refusal, "", System::Windows);

        assert!(sentence.starts_with("Our sound chain is installed on \"Mic\""));
        assert_eq!(sentence[1..], refusal.to_string()[1..]);
    }

    #[test]
    fn every_notice_says_what_the_design_says() {
        let name = "{name}".to_owned();
        for notice in [
            Notice::TakeTooShort { samples: 144_000 },
            Notice::KeepTooShort { samples: 144_000 },
            Notice::TooLoud,
            Notice::MicrophoneLeft { name, was_too_short: false },
            Notice::ReachedLongest,
            Notice::StartRefused,
            Notice::KeepRefused,
            Notice::CutOff,
            Notice::UndoRefused { file: "{file}".to_owned() },
        ] {
            let words = NoticeWords::new(&notice, Path::new("{folder}"), System::Windows);
            let text = words
                .text
                .replace("Windows cannot", "{This PC} cannot")
                .replace(" 3 s ", " {n} s ");
            assert_is_in_the_design(&format!("“{text}”"));
            if words.short != words.text {
                assert_is_in_the_design(&format!("“{}”", words.short));
                assert!(!words.short.contains('{'), "it can be of any length");
            }
        }
        assert_is_in_the_design("“It was too short to save.”");
        assert_is_in_the_design(KEEP_HELP);
    }

    #[test]
    fn every_label_says_what_the_design_says() {
        let count = |seconds, takes| Count { seconds, takes };
        for (label, asked) in Label::ALL.into_iter().zip(MINUTES_ASKED) {
            let row = format!(
                "| “{}” | `{label}` | {asked} | “{}” |",
                label_name(label),
                what_belongs(label)
            );
            assert_is_in_the_design(&row);
        }

        let progress = |count, needs_takes| Progress { count, minutes_asked: 15, needs_takes };
        let no_take = hint(&progress(count(0.0, 0), true));
        assert_eq!(hint(&progress(count(1_000.0, 1), true)), no_take);
        let enough = hint(&progress(count(900.0, 2), true));
        assert_eq!(hint(&progress(count(900.0, 1), false)), enough);
        let more = hint(&progress(count(899.0, 2), true));
        for hint in [no_take, enough, more] {
            assert_is_in_the_design(&format!("“{hint}”"));
        }
    }

    #[test]
    fn the_names_and_the_rules_are_those_of_the_design() {
        for (shown, spoken) in KEEP_NAMES {
            assert_is_in_the_design(&format!("“{shown}”"));
            assert_is_in_the_design(&format!("“{spoken}”"));
        }
        // These numbers stand inside sentences.
        assert_eq!(PRESS_MARGIN.as_secs(), 1);
        assert_eq!(TAKES_NEEDED, 2);
        assert_eq!(crate::record::tape::TAKE_LEAST.as_secs(), 5);
        assert_eq!(crate::record::tape::TAKE_LONGEST.as_secs(), 6 * 3_600);
    }

    #[test]
    fn minutes_are_rounded_down_so_that_nothing_looks_done_too_early() {
        for (seconds, shown) in [
            (0.0, "0"),
            (5.9, "0"),
            (252.0, "4.2"),
            (899.9, "14.9"),
            (900.0, "15"),
        ] {
            assert_eq!(minutes(seconds), shown);
        }
    }

    #[test]
    fn a_label_is_done_with_its_minutes_and_its_takes() {
        let words = |seconds, takes| {
            let progress = Progress {
                count: Count { seconds, takes },
                minutes_asked: 5,
                needs_takes: true,
            };
            LabelWords::new(Label::Room, &progress)
        };

        let one_take = words(300.0, 1);
        assert!(!one_take.is_done);
        assert_eq!(one_take.spoken, "Room, 5 of 5 minutes, 1 take");
        let done = words(300.0, 2);
        assert!(done.is_done);
        assert_eq!(done.spoken, "Room, 5 of 5 minutes, 2 takes, done");
        assert_eq!(done.short, "Room, 5 of 5, 2 takes");
    }

    fn kept(length_seconds: u64, clipped_samples: usize, losses: usize) -> KeptTake {
        KeptTake {
            label: Label::Speech,
            saved: SavedTake {
                path: PathBuf::from("speech").join("{file}"),
                length_samples: length_seconds * 48_000,
                level: Level { peak_linear: 0.5, clipped_samples },
            },
            losses,
            effects: Effects::None,
        }
    }

    #[test]
    fn a_saved_take_tells_its_length_and_its_flaws() {
        let good = LastWords::saved(&kept(298, 0, 0));
        assert_eq!(good.short, "Speech, 4:58");
        assert!(!good.is_warning);

        let loud = LastWords::saved(&kept(298, 3, 0));
        assert_eq!(loud.length.as_deref(), Some("4:58, too loud in places"));
        assert!(loud.is_warning);
        assert_is_in_the_design(&format!("“{}”", loud.spoken));

        let mut worst = kept(61, 1, 2);
        worst.effects = Effects::OfTheSystem;
        let words = LastWords::saved(&worst);
        assert_eq!(
            words.spoken,
            "Saved. Speech, 1 minute 1 second, too loud in places, sound lost 2 times, with effects"
        );
        for flaw in flaws(&worst) {
            assert_is_in_the_design(&format!("“{}”", flaw.replace('2', "{n}")));
        }
        worst.saved.level = Level::default();
        assert_is_in_the_design(&format!("“{}”", flaws(&worst)[0]));
    }

    #[test]
    fn the_last_take_says_what_the_design_says() {
        let file = "{file}".to_owned();
        for last in [
            LastTake::None,
            LastTake::Deleted { file: file.clone() },
            LastTake::WasGone { file },
        ] {
            let words = LastWords::new(&last, Path::new("{folder}"));
            assert_is_in_the_design(&format!("“{}”", words.line));
            assert_is_in_the_design(&format!("“{}”", words.short));
        }
    }
}
