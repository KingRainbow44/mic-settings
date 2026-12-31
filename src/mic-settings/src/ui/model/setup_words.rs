//! Every word of the setup section, as `docs/design/sections.md` has them.

use super::setup::{Step, StepKind};
use super::words::Mark;
use crate::setup::verdict::{Cause, Remarks, Verdict};

pub const BEFORE_INSTALL: &str = "Installing changes the sound system of this PC. The next step \
                                  shows what changes and how to undo it, before anything happens.";
pub const NO_MICROPHONE: &str = "Plug in a microphone first.";
pub const PROTECTION: &str = "Lowered for the Windows audio process. Uninstall puts the old \
                              value back.";
pub const OTHER_VERSION: &str = "Windows runs another version than this window. Repair replaces \
                                 it.";
pub const UNINSTALL_BY_HAND: &str = "You can also uninstall without this window. Run this in \
                                     PowerShell, opened as administrator:";
pub const SLOW: &str = "This takes longer than usual. Leave the PC on.";

pub const RUNS: &str = "It starts by itself when you log in. To stop it and turn that off, run:";
pub const RUNS_ONLY_NOW: &str = "It runs now, but it does not start by itself when you log in. \
                                 With mic-settings.service in ~/.config/systemd/user, this turns \
                                 that on:";
pub const FAILED: &str = "The daemon ended with an error. See why with:";
pub const NOT_SET_UP: &str = "Copy mic-settings.service from the download to \
                              ~/.config/systemd/user, then run:";

const PROTECTION_POINT: &str = "If Windows does not load the effect, it lowers a protection \
                                setting of the Windows audio process (DisableProtectedAudioDG). \
                                What that does to protected video and to anti-cheat is not \
                                tested.";
const RESTART_POINT: &str = "It restarts the audio service. All sound stops for a few seconds, \
                             also in calls and games.";

impl StepKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install => "Install…",
            Self::Repair => "Repair…",
            Self::Uninstall => "Uninstall…",
            Self::Move => "Move here…",
        }
    }

    pub fn spoken_name(self) -> &'static str {
        self.label().trim_end_matches('…')
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Repair => "repair",
            Self::Uninstall => "uninstall",
            Self::Move => "move",
        }
    }
}

/// What the window asks before a step. The focus starts on Cancel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub step: Step,
    pub title: String,
    /// The paragraphs, with a point in a line of its own.
    pub body: String,
    pub confirm: &'static str,
    pub is_primary: bool,
}

impl Question {
    /// `other` is the microphone that the step takes mic-settings away from.
    pub fn new(step: Step, other: &str) -> Self {
        let name = step.microphone_name();
        let (title, body, confirm) = match step.kind() {
            StepKind::Install => (
                format!("Install on “{name}”?"),
                body(
                    "This changes the sound system of the whole PC:",
                    &[
                        "It adds an audio effect to this microphone. Every app that uses the \
                         microphone gets the cleaned sound.",
                        PROTECTION_POINT,
                        RESTART_POINT,
                    ],
                    "To undo all of it, press Uninstall under Setup, or run mic-settings \
                     uninstall in a terminal opened as administrator.\n\
                     Windows asks for your permission next.",
                ),
                "Install",
            ),
            StepKind::Repair => (
                format!("Repair on “{name}”?"),
                body(
                    "This registers the audio effect on this microphone again. Your settings and \
                     profiles stay.",
                    &[PROTECTION_POINT, RESTART_POINT],
                    "To undo it, press Uninstall under Setup.\n\
                     Windows asks for your permission next.",
                ),
                "Repair",
            ),
            StepKind::Uninstall => (
                format!("Uninstall from “{name}”?"),
                body(
                    "",
                    &[
                        "Every app gets the plain microphone again.",
                        "The old Windows settings come back from the backup, the protection \
                         setting included.",
                        "The audio service restarts. All sound stops for a few seconds, also in \
                         calls and games.",
                    ],
                    "Your settings and profiles stay on this PC. Windows asks for your \
                     permission next.",
                ),
                "Uninstall",
            ),
            StepKind::Move => (
                format!("Move to “{name}”?"),
                body(
                    &format!(
                        "mic-settings cleans one microphone at a time. It is removed from \
                         {other} and installed on {name}."
                    ),
                    &[PROTECTION_POINT, RESTART_POINT],
                    "To undo all of it, press Uninstall under Setup. Windows asks for your \
                     permission next.",
                ),
                "Move",
            ),
        };

        Self {
            title,
            body,
            confirm,
            is_primary: step.kind() != StepKind::Uninstall,
            step,
        }
    }
}

fn body(before: &str, points: &[&str], after: &str) -> String {
    let points: Vec<_> = points.iter().map(|point| format!("• {point}")).collect();
    let points = points.join("\n");
    let parts = [before, &points, after];
    let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();

    parts.join("\n\n")
}

/// How a step ended, in words, until the next press.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub mark: Mark,
    pub text: String,
    /// The text says to press Uninstall, so that button has to be there.
    pub needs_uninstall: bool,
}

impl Notice {
    pub fn new(step: &Step, verdict: Verdict, was_lowered: bool, backup_folder: &str) -> Self {
        let kind = step.kind();
        let failed = |cause, ending: &str| {
            let reason = reason(cause, step.microphone_name());
            format!("Could not {}. {reason} {ending}", kind.verb())
        };
        let (mark, text) = match verdict {
            Verdict::Installed(remarks) => installed(step, remarks, was_lowered),
            Verdict::Uninstalled => (
                Mark::Good,
                "Uninstalled. Every app gets the plain microphone again.".to_owned(),
            ),
            Verdict::UninstalledButUnprotected => (Mark::Warning, UNPROTECTED.to_owned()),
            Verdict::NothingWasInstalled => (
                Mark::Info,
                "Nothing was installed, so nothing was removed.".to_owned(),
            ),
            Verdict::PermissionRefused => (
                Mark::Info,
                format!(
                    "Nothing changed. Windows did not get your permission. Press {} to try again.",
                    kind.spoken_name()
                ),
            ),
            Verdict::NotStarted(cause) => (Mark::Failed, failed(cause, "Nothing changed.")),
            Verdict::RolledBack(cause) => {
                let ending = match kind {
                    // The step took the older install away first, and that doesn't come back.
                    StepKind::Repair | StepKind::Move => {
                        "Every app gets the plain microphone again."
                    }
                    StepKind::Install | StepKind::Uninstall => "Everything is back as it was.",
                };
                (Mark::Failed, failed(cause, ending))
            }
            Verdict::ChangesLeft(cause) if kind == StepKind::Uninstall => {
                let reason = reason(cause, step.microphone_name());
                let text = format!(
                    "Could not put everything back. {reason} Run the command below in \
                     PowerShell, opened as administrator. The backup is in {backup_folder}."
                );
                (Mark::Failed, text)
            }
            Verdict::ChangesLeft(cause) => {
                let ending = "Some changes are still in place. Press Uninstall to put the old \
                              settings back.";
                (Mark::Failed, failed(cause, ending))
            }
            Verdict::NoAudioService => (Mark::Failed, NO_AUDIO_SERVICE.to_owned()),
            Verdict::NoAnswer => (Mark::Failed, NO_ANSWER.to_owned()),
        };

        Self {
            mark,
            text,
            needs_uninstall: matches!(verdict, Verdict::ChangesLeft(_) | Verdict::NoAudioService),
        }
    }
}

const UNPROTECTED: &str = "Uninstalled. Every app gets the plain microphone again. The protection \
                           of the Windows audio process is still lowered, and nothing says who \
                           lowered it. If no other program needs that, delete the value \
                           DisableProtectedAudioDG in \
                           HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Audio.";
const NO_AUDIO_SERVICE: &str = "The Windows audio service did not start again, so this PC has no \
                                sound. Press Uninstall. If that does not help, restart the PC.";
const NO_ANSWER: &str = "The step ended without an answer. The status at the top says how things \
                         stand now.";

fn installed(step: &Step, remarks: Remarks, was_lowered: bool) -> (Mark, String) {
    let in_use = "Apps that already use the microphone may need to stop and start it.";
    let mut text = match step.kind() {
        StepKind::Repair => format!("Repaired. {in_use}"),
        StepKind::Move => format!("Moved to {}.", step.microphone_name()),
        StepKind::Install | StepKind::Uninstall => format!("Installed. {in_use}"),
    };
    // A repair also reports what an earlier install did.
    if remarks.lowered_protection && !was_lowered {
        text += " Windows did not load the effect at first, so the protection setting was lowered.";
    }
    if remarks.services_are_down {
        text += " Some Windows services did not start again. Restart the PC.";
        return (Mark::Warning, text);
    }

    (Mark::Good, text)
}

fn reason(cause: Cause, name: &str) -> String {
    let fixed = match cause {
        Cause::Unplugged => return format!("{name} was unplugged."),
        Cause::WrongFormat => {
            return format!(
                "{name} does not run at 48,000 Hz. Set its format to 48000 Hz in the sound \
                 settings."
            );
        }
        Cause::TakesNoEffects => return format!("Windows keeps no audio effects for {name}."),

        Cause::NotLoaded => {
            "Windows does not load the effect, even with the protection setting lowered."
        }
        Cause::FileMissing => {
            "A file is missing next to the program. Unpack the whole download again."
        }
        Cause::Registry => "Windows refused a change in the registry.",
        Cause::NoBackup => {
            "The backup of the old settings could not be written, so nothing was touched."
        }
        Cause::AlreadyRunning => "Another install, repair or uninstall is still running.",
        Cause::NothingToRepair => "Nothing is installed any more.",
        Cause::NoSound => "The microphone sends no sound.",
        Cause::ServiceStuck => "A Windows service did not stop or start in time.",
        Cause::SavedSettings => "The saved settings or the settings file cannot be used.",
        Cause::HelperOfAnotherCopy => {
            "The GPU helper of another copy of mic-settings still runs. Sign out of Windows to \
             end it."
        }
        Cause::Other => "Windows answered one of the steps with an error.",
        Cause::CannotTell => "mic-settings could not find out whether Windows loads the effect.",
    };

    fixed.to_owned()
}

#[cfg(test)]
mod tests {
    use mic_settings_devices::DeviceId;

    use super::*;
    use crate::setup::verdict;
    use crate::ui::model::setup::Endpoint;

    const DESIGN: &str = include_str!("../../../../../docs/design/sections.md");

    /// The design in one line, without the marks of a quote and of a list.
    fn design() -> String {
        let lines = DESIGN.lines().map(|line| {
            let line = line.trim_start_matches(['>', ' ']);
            line.strip_prefix("- ").unwrap_or(line).trim()
        });

        lines.collect::<Vec<_>>().join(" ")
    }

    fn step(kind: StepKind) -> Step {
        let name = "{name}".to_owned();
        let microphone = Endpoint { id: DeviceId::new("a"), name: name.clone() };
        match kind {
            StepKind::Install => Step::Install(microphone),
            StepKind::Repair => Step::Repair { name },
            StepKind::Uninstall => Step::Uninstall { name },
            StepKind::Move => Step::Move(microphone),
        }
    }

    const KINDS: [StepKind; 4] = [
        StepKind::Install,
        StepKind::Repair,
        StepKind::Uninstall,
        StepKind::Move,
    ];

    #[test]
    fn every_question_has_the_words_of_the_design() {
        let design = design();
        for kind in KINDS {
            let question = Question::new(step(kind), "{other}");
            assert!(design.contains(&question.title), "{}", question.title);
            for line in question.body.lines() {
                let line = line.trim_start_matches("• ");
                assert!(design.contains(line), "{line}");
            }
            let buttons = format!("“Cancel”, “{}”", question.confirm);
            assert!(design.contains(&buttons), "{buttons}");
            assert_eq!(question.is_primary, kind != StepKind::Uninstall);
            assert!(
                question
                    .body
                    .contains("Windows asks for your permission next.")
            );
            assert!(question.body.contains("All sound stops"));
        }
    }

    #[test]
    fn every_result_of_the_design_is_shown_word_for_word() {
        let done = Verdict::Installed(Remarks::default());
        let cause = Cause::NotLoaded;
        let not_loaded = reason(cause, "{name}");
        for (kind, verdict, mark) in [
            (StepKind::Install, done, Mark::Good),
            (StepKind::Repair, done, Mark::Good),
            (StepKind::Move, done, Mark::Good),
            (StepKind::Uninstall, Verdict::Uninstalled, Mark::Good),
            (StepKind::Repair, Verdict::PermissionRefused, Mark::Info),
            (StepKind::Install, Verdict::RolledBack(cause), Mark::Failed),
            (StepKind::Move, Verdict::ChangesLeft(cause), Mark::Failed),
            (
                StepKind::Uninstall,
                Verdict::ChangesLeft(cause),
                Mark::Failed,
            ),
            (StepKind::Install, Verdict::NoAudioService, Mark::Failed),
        ] {
            let notice = Notice::new(&step(kind), verdict, false, "{folder}");
            let design = design()
                .replace("{reason}", &not_loaded)
                .replace("{verb}", kind.verb())
                .replace("{button}", kind.spoken_name());
            assert!(design.contains(&format!("“{}”", notice.text)), "{notice:?}");
            assert_eq!(notice.mark, mark);
        }
    }

    #[test]
    fn the_reasons_and_the_fixed_sentences_are_those_of_the_design() {
        let design = design();
        for cause in [
            Cause::NotLoaded,
            Cause::FileMissing,
            Cause::Registry,
            Cause::Unplugged,
            Cause::NoBackup,
            Cause::HelperOfAnotherCopy,
            Cause::CannotTell,
        ] {
            let reason = format!("“{}”", reason(cause, "{name}"));
            assert!(design.contains(&reason), "{reason}");
        }
        for sentence in [
            BEFORE_INSTALL,
            PROTECTION,
            UNINSTALL_BY_HAND,
            SLOW,
            RUNS,
            FAILED,
            NOT_SET_UP,
        ] {
            assert!(design.contains(&format!("“{sentence}”")), "{sentence}");
        }
    }

    #[test]
    fn every_verdict_of_every_step_has_a_sentence_and_asks_only_for_buttons_that_are_there() {
        for kind in KINDS {
            for verdict in verdict::tests::all() {
                let notice = Notice::new(&step(kind), verdict, false, "C:\\backup");
                assert!(notice.text.ends_with('.'), "{}", notice.text);
                assert!(!notice.text.contains('{') || notice.text.contains("{name}"));
                if notice.text.contains("Press Uninstall") {
                    assert!(notice.needs_uninstall || kind == StepKind::Uninstall);
                }
            }
        }
    }

    #[test]
    fn a_rollback_after_an_older_install_says_that_nothing_is_left_of_it() {
        let text = |kind| {
            let verdict = Verdict::RolledBack(Cause::NoSound);
            Notice::new(&step(kind), verdict, false, "").text
        };

        for (kind, verb) in [(StepKind::Repair, "repair"), (StepKind::Move, "move")] {
            let told = format!(
                "Could not {verb}. The microphone sends no sound. Every app gets the plain \
                 microphone again."
            );
            assert_eq!(text(kind), told);
        }
        assert!(text(StepKind::Install).ends_with("Everything is back as it was."));
    }

    #[test]
    fn an_empty_line_keeps_the_points_of_a_question_apart_from_the_rest() {
        for kind in KINDS {
            let body = Question::new(step(kind), "{other}").body;
            let parts: Vec<_> = body.split("\n\n").collect();
            let has_lead = kind != StepKind::Uninstall;
            assert_eq!(parts.len(), if has_lead { 3 } else { 2 }, "{body}");

            let points = parts[usize::from(has_lead)];
            assert!(points.lines().all(|line| line.starts_with("• ")), "{body}");
        }
    }

    #[test]
    fn a_lowered_protection_is_told_once_and_a_dead_service_is_a_warning() {
        let notice = |lowered_protection, services_are_down, was_lowered| {
            let remarks = Remarks { lowered_protection, services_are_down };
            let verdict = Verdict::Installed(remarks);
            Notice::new(&step(StepKind::Repair), verdict, was_lowered, "")
        };

        let lowered = "Windows did not load the effect at first, so the protection setting was \
                       lowered.";
        assert!(design().contains(lowered));
        assert!(notice(true, false, false).text.ends_with(lowered));
        assert!(!notice(true, false, true).text.contains(lowered));
        assert_eq!(notice(true, false, false).mark, Mark::Good);
        assert_eq!(notice(false, true, false).mark, Mark::Warning);
    }
}
