use std::process;

use mic_settings_apo::{
    Installation, Installed, Library, Reason, Removal, SetupError, Status, Uninstalled,
};

use crate::setup::verdict::{Cause, Remarks, Verdict};

/// Ends the program with an answer for the window that started it.
pub fn answer_window(verdict: Verdict) -> ! {
    process::exit(verdict.code());
}

pub fn judge_install(result: &Result<Installed, SetupError>) -> Verdict {
    match result {
        Ok(installed) => Verdict::Installed(Remarks {
            lowered_protection: installed.lowered_protection,
            services_are_down: !installed.stopped_services.is_empty(),
        }),
        Err(error) => judge_failure(error),
    }
}

pub fn judge_uninstall(result: &Result<Uninstalled, SetupError>) -> Verdict {
    match result {
        Ok(uninstalled) => match uninstalled.removal {
            Removal::Removed => Verdict::Uninstalled,
            Removal::RemovedButUnprotected => Verdict::UninstalledButUnprotected,
            Removal::NothingWasThere => Verdict::NothingWasInstalled,
        },
        Err(error) => judge_failure(error),
    }
}

pub fn judge_failure(error: &SetupError) -> Verdict {
    match error {
        SetupError::PermissionRefused => Verdict::PermissionRefused,
        SetupError::NotStarted(reason) => Verdict::NotStarted(cause(reason)),
        SetupError::RolledBack(reason) => Verdict::RolledBack(cause(reason)),
        SetupError::ChangesLeft { reason, .. } => Verdict::ChangesLeft(cause(reason)),
        SetupError::AudioServiceNotRunning { .. } => Verdict::NoAudioService,
    }
}

fn cause(reason: &Reason) -> Cause {
    match reason {
        Reason::NotLoaded => Cause::NotLoaded,
        Reason::CannotTell => Cause::CannotTell,
        Reason::LibraryMissing(_) => Cause::FileMissing,
        Reason::UnknownMicrophone(_) | Reason::NotActive(_) => Cause::Unplugged,
        Reason::AlreadyRunning => Cause::AlreadyRunning,
        Reason::NothingToRepair => Cause::NothingToRepair,
        Reason::NoSound => Cause::NoSound,
        Reason::WrongRate { .. } | Reason::UnknownFormat(_) => Cause::WrongFormat,
        Reason::TakesNoEffects(_) => Cause::TakesNoEffects,
        Reason::ServiceStuck(..) => Cause::ServiceStuck,
        Reason::KeptOpen { reason, stuck } => match cause(reason) {
            Cause::Other => cause(stuck),
            known => known,
        },
        Reason::StateFile(_) | Reason::Settings(_) => Cause::SavedSettings,
        Reason::HelperOfAnotherCopy => Cause::HelperOfAnotherCopy,
        Reason::Backup { .. } => Cause::NoBackup,
        Reason::Registry { .. } => Cause::Registry,
        Reason::System { .. }
        | Reason::Link(_)
        | Reason::StillInUse
        | Reason::Gpu(_)
        | Reason::MissingVariable(_) => Cause::Other,
    }
}

/// Says how it ended. A failure ends the program here, with a code that a script can tell apart.
pub fn finish<T>(
    command: &str,
    result: Result<T, SetupError>,
    describe: impl FnOnce(T) -> String,
) -> anyhow::Result<()> {
    match result {
        Ok(value) => println!("{}", describe(value)),
        Err(error) => fail(command, &error),
    }

    Ok(())
}

pub fn fail(command: &str, error: &SetupError) -> ! {
    eprintln!("{}", describe_failure(command, error));
    process::exit(exit_code(error));
}

/// 1 is any other error of the program and 2 a wrong command line, so ours start at 3.
fn exit_code(error: &SetupError) -> i32 {
    match error {
        SetupError::PermissionRefused => 3,
        SetupError::NotStarted(_) => 4,
        SetupError::RolledBack(_) => 5,
        SetupError::ChangesLeft { .. } => 6,
        SetupError::AudioServiceNotRunning { .. } => 7,
    }
}

fn describe_failure(command: &str, error: &SetupError) -> String {
    match error {
        SetupError::PermissionRefused => format!(
            "mic-settings {command} needs administrator rights, so nothing was changed: open a \
             terminal as administrator and run it there."
        ),
        SetupError::ChangesLeft { left, .. } | SetupError::AudioServiceNotRunning { left, .. }
            if !left.is_empty() =>
        {
            format!("mic-settings {command}: {error}. Run mic-settings uninstall to try again.")
        }
        _ => format!("mic-settings {command}: {error}."),
    }
}

pub fn describe_install(installed: &Installed) -> String {
    let name = &installed.microphone.name;
    let mut text = format!("The sound chain is on \"{name}\". Every app that uses it hears it.");
    if installed.is_silent {
        text += "\nThe microphone gives only silence right now: check that it is not muted, that \
                 Windows lets apps use it, and that the PC was not locked while the audio service \
                 restarted.";
    }
    if installed.lowered_protection {
        text += "\nWindows refused our unsigned DLL at first, so the protection of its audio \
                 engine is off now, for the whole PC. An uninstall turns it on again.";
    }
    if !installed.stopped_services.is_empty() {
        let names = installed.stopped_services.join(", ");
        text += &format!("\nWindows did not start these services again: {names}. Restart the PC.");
    }
    for file in &installed.left_out_files {
        text += &format!("\nA saved file was left out: {file}");
    }
    if let Some(error) = &installed.gpu_file_error {
        text +=
            &format!("\nThe file for the GPU could not be made, so the CPU does the work: {error}");
    }

    text
}

pub fn describe_uninstall(uninstalled: &Uninstalled) -> String {
    let mut text = describe_removal(uninstalled.removal).to_owned();
    if let Some(error) = &uninstalled.settings_error {
        text += &format!(
            "\n\"Use the GPU\" could not be turned off in the saved settings: {error}. If it is on \
             after the next install, turn it off in the window."
        );
    }

    text
}

fn describe_removal(removal: Removal) -> &'static str {
    match removal {
        Removal::Removed => {
            "The sound chain is gone, and the plain microphone is back. Your settings and \
             profiles are still here."
        }
        Removal::RemovedButUnprotected => {
            "The sound chain is gone, and the plain microphone is back. Your settings and \
             profiles are still here.\n\
             The protection of the Windows audio engine is still off. Nothing says any more \
             whether mic-settings or another program turned it off, so it was left alone. If no \
             other program needs it, delete the value DisableProtectedAudioDG in \
             HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Audio."
        }
        Removal::NothingWasThere => "Nothing was installed, so nothing was removed.",
    }
}

pub fn describe_status(status: &Status) -> String {
    let mut text = describe_installation(status);
    if status.is_audio_down {
        text += "\nThe audio services of Windows are not running, so no app has sound. Run \
                 mic-settings repair as administrator: it starts them again, even with nothing \
                 to repair.";
    }

    text
}

fn describe_installation(status: &Status) -> String {
    let mut text = match &status.installation {
        Installation::NotInstalled => return "The sound chain is not installed.".to_owned(),
        Installation::Installed(microphone) => {
            format!("The sound chain is installed on \"{}\".", microphone.name)
        }
        Installation::Wiped(microphone) => format!(
            "The sound chain was installed on \"{}\", but an update removed it. Run \
             mic-settings repair.",
            microphone.name
        ),
        Installation::Moved { from, to } => format!(
            "The sound chain is installed on \"{}\", but the microphone is \"{}\" now. Run \
             mic-settings repair.",
            from.name, to.name
        ),
        Installation::Unfinished(microphone) => format!(
            "An install on \"{}\" did not finish. Run mic-settings repair, or mic-settings \
             uninstall.",
            microphone.name
        ),
    };
    text += match status.library {
        Library::Missing => "\nIts DLL is missing.",
        Library::SameAsBuild => "\nIts DLL is the one of this program.",
        Library::OtherThanBuild => {
            "\nIts DLL is another version than this program, mic-settings repair replaces it."
        }
        Library::NothingToCompare => "",
    };
    if status.lowered_protection {
        text += "\nThe protection of the Windows audio engine is off because of us.";
    }

    text
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use mic_settings_apo::Microphone;
    use mic_settings_state::MicrophoneId;

    use super::*;

    #[test]
    fn every_ending_has_an_exit_code_of_its_own() {
        let errors = [
            SetupError::PermissionRefused,
            SetupError::NotStarted(Reason::NothingToRepair),
            SetupError::RolledBack(Reason::NoSound),
            SetupError::ChangesLeft { reason: Reason::NoSound, left: Vec::new() },
            SetupError::AudioServiceNotRunning { reason: Reason::NoSound, left: Vec::new() },
        ];

        assert_eq!(errors.each_ref().map(exit_code), [3, 4, 5, 6, 7]);
    }

    #[test]
    fn a_missing_permission_is_told_in_one_sentence() {
        let text = describe_failure("install", &SetupError::PermissionRefused);
        assert_eq!(text.matches('.').count(), 1);
        assert!(text.contains("administrator"), "{text}");
    }

    #[test]
    fn the_window_hears_how_a_step_failed_and_why() {
        let (action, denied) = ("any words".to_owned(), io::ErrorKind::PermissionDenied);
        let backup = Reason::Backup { action: action.clone(), source: denied.into() };
        let registry = Reason::Registry { action: action.clone(), source: denied.into() };
        let system = Reason::System { action, source: denied.into() };
        for (reason, cause) in [
            (Reason::NotLoaded, Cause::NotLoaded),
            (Reason::CannotTell, Cause::CannotTell),
            (
                Reason::LibraryMissing(PathBuf::from("mic.dll")),
                Cause::FileMissing,
            ),
            (Reason::NotActive("Mic".to_owned()), Cause::Unplugged),
            (backup, Cause::NoBackup),
            (registry, Cause::Registry),
            (system, Cause::Other),
        ] {
            let verdict = judge_failure(&SetupError::RolledBack(reason));
            assert_eq!(verdict, Verdict::RolledBack(cause));
        }

        let left = || vec!["the DLL".to_owned()];
        let no_sound = || Reason::NoSound;
        let kept_open = |reason| Reason::KeptOpen {
            reason: Box::new(reason),
            stuck: Box::new(Reason::ServiceStuck("Audiosrv".to_owned(), "stop")),
        };
        let denied = Reason::System {
            action: "any words".to_owned(),
            source: denied.into(),
        };
        for (error, verdict) in [
            (SetupError::PermissionRefused, Verdict::PermissionRefused),
            (
                SetupError::NotStarted(Reason::AlreadyRunning),
                Verdict::NotStarted(Cause::AlreadyRunning),
            ),
            (
                SetupError::ChangesLeft { reason: no_sound(), left: left() },
                Verdict::ChangesLeft(Cause::NoSound),
            ),
            (
                SetupError::ChangesLeft { reason: kept_open(denied), left: left() },
                Verdict::ChangesLeft(Cause::ServiceStuck),
            ),
            (
                SetupError::ChangesLeft { reason: kept_open(no_sound()), left: left() },
                Verdict::ChangesLeft(Cause::NoSound),
            ),
            (
                SetupError::AudioServiceNotRunning { reason: no_sound(), left: left() },
                Verdict::NoAudioService,
            ),
        ] {
            assert_eq!(judge_failure(&error), verdict);
        }
    }

    #[test]
    fn the_window_hears_what_a_step_did_on_the_way() {
        let installed = Installed {
            lowered_protection: true,
            stopped_services: vec!["midisrv".to_owned()],
            left_out_files: vec!["settings.toml is refused".to_owned()],
            is_silent: true,
            ..installed()
        };
        let remarks = Remarks { lowered_protection: true, services_are_down: true };
        assert_eq!(judge_install(&Ok(installed)), Verdict::Installed(remarks));

        for (removal, verdict) in [
            (Removal::Removed, Verdict::Uninstalled),
            (
                Removal::RemovedButUnprotected,
                Verdict::UninstalledButUnprotected,
            ),
            (Removal::NothingWasThere, Verdict::NothingWasInstalled),
        ] {
            assert_eq!(judge_uninstall(&Ok(uninstalled(removal))), verdict);
        }
    }

    fn uninstalled(removal: Removal) -> Uninstalled {
        Uninstalled { removal, settings_error: None }
    }

    fn microphone() -> Microphone {
        Microphone {
            id: MicrophoneId("{a}".to_owned()),
            name: "Mic".to_owned(),
        }
    }

    fn installed() -> Installed {
        Installed {
            microphone: microphone(),
            lowered_protection: false,
            stopped_services: Vec::new(),
            left_out_files: Vec::new(),
            gpu_file_error: None,
            is_silent: false,
        }
    }

    #[test]
    fn an_install_on_a_silent_microphone_says_what_to_check() {
        assert!(!describe_install(&installed()).contains("silence"));

        let silent = Installed { is_silent: true, ..installed() };
        let text = describe_install(&silent);
        assert!(text.contains("only silence right now"), "{text}");
        for check in ["muted", "Windows lets apps use it", "locked"] {
            assert!(text.contains(check), "{text}");
        }
    }

    #[test]
    fn an_install_names_the_services_that_stayed_down() {
        let mut installed = installed();
        assert!(!describe_install(&installed).contains("services"));

        installed.stopped_services.push("midisrv".to_owned());
        assert!(describe_install(&installed).contains("midisrv"));
    }

    #[test]
    fn an_install_names_the_saved_file_that_it_left_out() {
        let mut installed = installed();
        assert!(!describe_install(&installed).contains("left out"));

        installed
            .left_out_files
            .push("settings.toml is refused".to_owned());
        let text = describe_install(&installed);
        assert!(
            text.contains("left out: settings.toml is refused"),
            "{text}"
        );
    }

    #[test]
    fn an_install_without_the_file_for_the_gpu_says_so() {
        let mut installed = installed();
        assert!(!describe_install(&installed).contains("GPU"));

        installed.gpu_file_error = Some("it is a folder".to_owned());
        let text = describe_install(&installed);
        assert!(
            text.contains("the CPU does the work: it is a folder"),
            "{text}"
        );
        assert_eq!(
            judge_install(&Ok(installed)),
            Verdict::Installed(Remarks::default())
        );
    }

    #[test]
    fn an_uninstall_says_when_the_protection_stays_off() {
        let name = "DisableProtectedAudioDG";
        let unprotected = describe_uninstall(&uninstalled(Removal::RemovedButUnprotected));
        assert!(unprotected.contains(name));
        assert!(!describe_uninstall(&uninstalled(Removal::Removed)).contains(name));
    }

    #[test]
    fn an_uninstall_with_settings_that_cannot_be_written_works_and_says_so() {
        let mut uninstalled = uninstalled(Removal::Removed);
        assert!(!describe_uninstall(&uninstalled).contains("GPU"));

        uninstalled.settings_error = Some("settings.toml: Access is denied".to_owned());
        let text = describe_uninstall(&uninstalled);
        assert!(text.contains("settings.toml: Access is denied"), "{text}");
        assert_eq!(judge_uninstall(&Ok(uninstalled)), Verdict::Uninstalled);
    }

    #[test]
    fn a_status_says_what_to_do_next() {
        let microphone = microphone();
        let status = |installation| Status {
            installation,
            lowered_protection: true,
            library: Library::OtherThanBuild,
            is_audio_down: false,
        };

        for installation in [
            Installation::Installed(microphone.clone()),
            Installation::Wiped(microphone.clone()),
            Installation::Moved { from: microphone.clone(), to: microphone.clone() },
            Installation::Unfinished(microphone),
        ] {
            let text = describe_status(&status(installation));
            assert!(text.contains("mic-settings repair"), "{text}");
            assert!(text.contains("protection"), "{text}");
        }
        let text = describe_status(&status(Installation::NotInstalled));
        assert_eq!(text, "The sound chain is not installed.");
    }

    #[test]
    fn a_status_tells_that_the_audio_services_are_down_and_what_starts_them() {
        for installation in [
            Installation::NotInstalled,
            Installation::Unfinished(microphone()),
        ] {
            let mut status = Status {
                installation,
                lowered_protection: false,
                library: Library::SameAsBuild,
                is_audio_down: false,
            };
            assert!(!describe_status(&status).contains("audio services"));

            status.is_audio_down = true;
            let text = describe_status(&status);
            let (_, advice) = text.split_once("audio services").unwrap();
            assert!(advice.contains("mic-settings repair"), "{text}");
        }
    }
}
