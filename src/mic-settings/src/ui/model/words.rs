use super::status::{SetupStep, Status, System};

/// The shape beside a status. The colour only repeats it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Good,
    Warning,
    Failed,
    Info,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusAction {
    Repair,
    MoveHere,
    OpenSoundSettings,
    RestoreSettings,
    Copy(DaemonCommand),
}

impl StatusAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Repair => "Repair…",
            Self::MoveHere => "Move here…",
            Self::OpenSoundSettings => "Open sound settings…",
            Self::RestoreSettings => "Restore settings",
            Self::Copy(_) => "Copy command",
        }
    }

    pub fn spoken_name(self) -> &'static str {
        match self {
            Self::Repair => "Repair",
            Self::MoveHere => "Move here",
            Self::OpenSoundSettings => "Open sound settings",
            Self::RestoreSettings => "Restore settings",
            Self::Copy(command) => command.spoken_name(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonCommand {
    SetUp,
    Start,
    Restart,
    Stop,
    StartAtLogin,
    ShowLog,
}

impl DaemonCommand {
    pub fn text(self) -> &'static str {
        match self {
            Self::SetUp => "systemctl --user enable --now mic-settings",
            Self::Start => "systemctl --user start mic-settings",
            Self::Restart => "systemctl --user restart mic-settings",
            Self::Stop => "systemctl --user disable --now mic-settings",
            Self::StartAtLogin => "systemctl --user enable mic-settings",
            Self::ShowLog => "journalctl --user -u mic-settings -n 50",
        }
    }

    /// The name of its button for a reader.
    pub fn spoken_name(self) -> &'static str {
        match self {
            Self::SetUp => "Copy set up command",
            Self::Start => "Copy start command",
            Self::Restart => "Copy restart command",
            Self::Stop => "Copy stop command",
            Self::StartAtLogin => "Copy start at login command",
            Self::ShowLog => "Copy show log command",
        }
    }
}

/// One status as the window writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusWords {
    pub mark: Mark,
    pub title: &'static str,
    pub sentence: String,
    pub action: Option<StatusAction>,
    /// Does the step of its button run?
    pub is_busy: bool,
}

impl StatusWords {
    pub fn new(status: &Status, system: System, microphone: &str) -> Self {
        let (mark, title) = heading(status);

        Self {
            mark,
            title,
            sentence: sentence(status, system, microphone),
            action: action(status, system),
            is_busy: false,
        }
    }

    pub fn command(&self) -> Option<&'static str> {
        match self.action {
            Some(StatusAction::Copy(command)) => Some(command.text()),
            _ => None,
        }
    }
}

fn heading(status: &Status) -> (Mark, &'static str) {
    match status {
        Status::SetupRuns(step) => (Mark::Info, step_title(*step)),
        Status::NoMicrophone => (Mark::Warning, "No microphone"),
        Status::MicrophoneUnplugged => (Mark::Warning, "Microphone unplugged"),
        Status::NotInstalled => (Mark::Warning, "Not installed"),
        Status::RemovedByUpdate { .. } => (Mark::Warning, "Removed by an update"),
        Status::InstalledElsewhere { .. } => (Mark::Warning, "Installed on another microphone"),
        Status::OnAnotherPort { .. } => (Mark::Warning, "Installed on another port"),
        Status::Unfinished { .. } => (Mark::Warning, "Setup not finished"),
        Status::DaemonNotSetUp => (Mark::Warning, "Daemon not set up"),
        Status::DaemonStopped => (Mark::Warning, "Daemon stopped"),
        Status::DaemonFailed => (Mark::Warning, "Daemon failed"),
        Status::SettingsNotSaved { .. } => (Mark::Failed, "Settings not saved"),
        Status::Silent
        | Status::WrongFormat { .. }
        | Status::StateFileMissing
        | Status::StateFileDamaged => (Mark::Warning, "Not cleaning"),
        Status::CleaningStopped => (Mark::Failed, "Cleaning stopped"),
        Status::Bypassed => (Mark::Info, "Bypassed"),
        Status::Cleaning => (Mark::Good, "Cleaning"),
        Status::SettingsRestored => (Mark::Good, "Settings restored"),
        Status::Ready => (Mark::Good, "Ready"),
    }
}

fn step_title(step: SetupStep) -> &'static str {
    match step {
        SetupStep::WaitingForPermission => "Waiting for permission",
        SetupStep::Installing => "Installing",
        SetupStep::Repairing => "Repairing",
        SetupStep::Uninstalling => "Uninstalling",
        SetupStep::Moving => "Moving",
    }
}

fn sentence(status: &Status, system: System, microphone: &str) -> String {
    let fixed = match status {
        Status::NoMicrophone => {
            let this_pc = this_pc(system);
            return format!(
                "{this_pc} finds no microphone. Plug one in, it shows up here by itself."
            );
        }
        Status::MicrophoneUnplugged => {
            return format!(
                "{microphone} is not connected. Plug it back in and the cleaning goes on. Your \
                 settings are kept."
            );
        }
        Status::RemovedByUpdate { other } => {
            let installed = other.as_deref().unwrap_or("this microphone");
            return format!(
                "Windows no longer runs mic-settings on {installed}. That happens after a \
                 Windows or driver update. Apps get the plain microphone until you repair it."
            );
        }
        Status::InstalledElsewhere { name } => {
            return format!(
                "mic-settings cleans {name}. Apps get the plain sound of {microphone}."
            );
        }
        Status::OnAnotherPort { name } => {
            return format!(
                "{name} is on another USB port now, where Windows does not run mic-settings. Apps \
                 get the plain microphone until you repair it."
            );
        }
        Status::Unfinished { name } => {
            return format!(
                "A setup step on {name} is not finished. If none is running right now, press \
                 Repair to finish it, or Uninstall under Setup to take it back."
            );
        }

        Status::SettingsNotSaved { file } => {
            let file = file.display();
            let way_out = match system {
                System::Windows => "Repair sets the rights again.",
                System::Linux => "Check who owns that folder.",
            };
            return format!(
                "mic-settings cannot write {file}. Changes here do not reach the sound. {way_out}"
            );
        }
        Status::WrongFormat { rate_hz } => {
            return wrong_format_sentence(system, microphone, *rate_hz);
        }

        Status::SetupRuns(SetupStep::WaitingForPermission) => {
            "Windows asks whether mic-settings may change this PC. If you do not see the \
             question, look for it on the taskbar."
        }
        Status::SetupRuns(_) => {
            "The audio service restarts, so all sound stops for a few seconds. Closing this \
             window does not stop this step."
        }
        Status::NotInstalled => {
            "Apps get the plain microphone. Install mic-settings on it to clean it for every app."
        }

        Status::DaemonNotSetUp => {
            "Copy mic-settings.service from the download to ~/.config/systemd/user, then run the \
             command below."
        }
        Status::DaemonStopped => {
            "Apps cannot use “Mic (clean)” until the daemon runs. Start it with the command below."
        }
        Status::DaemonFailed => {
            "The daemon ended with an error. Apps cannot use “Mic (clean)” until it runs again. \
             Start it with the command below."
        }
        Status::Silent => {
            "Apps get silence from “Mic (clean)”, because the daemon cannot use the chosen \
             microphone. Pick another one above, or plug it back in."
        }
        Status::StateFileMissing => {
            "The settings file is missing, so apps get the plain microphone. Restore it from \
             your last settings."
        }
        Status::StateFileDamaged => {
            "The settings file is damaged, so apps get the plain microphone. Restore it from \
             your last settings."
        }
        Status::CleaningStopped => match system {
            System::Windows => {
                "mic-settings hit an error and switched itself off. Apps get the plain \
                 microphone. Close the apps that use the microphone and open them again. If this \
                 comes back, uninstall mic-settings."
            }
            System::Linux => {
                "mic-settings hit an error and switched itself off. “Mic (clean)” carries the \
                 plain microphone. Restart the daemon with the command below."
            }
        },
        Status::Bypassed => {
            "Apps get the plain microphone because Bypass is on. That stays so when you close \
             this window."
        }
        Status::Cleaning => {
            "Apps get the cleaned microphone. You can close this window, the cleaning goes on."
        }
        Status::SettingsRestored => {
            "If an app still gets the plain sound, stop and start its microphone."
        }
        Status::Ready => match system {
            System::Windows => {
                "No app is using the cleaned microphone right now. The next one that opens it \
                 gets it. You can close this window."
            }
            System::Linux => {
                "No app is using “Mic (clean)” right now. Pick it as the microphone in your app. \
                 You can close this window."
            }
        },
    };

    fixed.to_owned()
}

fn wrong_format_sentence(system: System, microphone: &str, rate_hz: u32) -> String {
    let rate = with_thousands(rate_hz);
    match system {
        System::Windows => format!(
            "{microphone} is set to {rate} Hz. mic-settings works only at 48,000 Hz, so apps get \
             the plain microphone. In the sound settings, open this microphone and set its \
             format to 48000 Hz."
        ),
        System::Linux => format!(
            "{microphone} runs at {rate} Hz. mic-settings works only at 48,000 Hz, so “Mic \
             (clean)” carries the plain microphone. Set default.clock.rate to 48000 in the \
             PipeWire settings, then restart PipeWire."
        ),
    }
}

fn action(status: &Status, system: System) -> Option<StatusAction> {
    match (status, system) {
        (
            Status::RemovedByUpdate { .. }
            | Status::OnAnotherPort { .. }
            | Status::Unfinished { .. },
            _,
        ) => Some(StatusAction::Repair),
        (Status::InstalledElsewhere { .. }, _) => Some(StatusAction::MoveHere),
        (Status::SettingsNotSaved { .. }, System::Windows) => Some(StatusAction::Repair),
        (Status::WrongFormat { .. }, System::Windows) => Some(StatusAction::OpenSoundSettings),
        (Status::StateFileMissing | Status::StateFileDamaged, _) => {
            Some(StatusAction::RestoreSettings)
        }
        (Status::DaemonNotSetUp, _) => Some(StatusAction::Copy(DaemonCommand::SetUp)),
        (Status::DaemonStopped | Status::DaemonFailed, _) => {
            Some(StatusAction::Copy(DaemonCommand::Start))
        }
        (Status::CleaningStopped, System::Linux) => {
            Some(StatusAction::Copy(DaemonCommand::Restart))
        }
        _ => None,
    }
}

pub fn this_pc(system: System) -> &'static str {
    match system {
        System::Windows => "Windows",
        System::Linux => "Linux",
    }
}

pub fn with_thousands(number: u32) -> String {
    match number {
        0..1000 => number.to_string(),
        _ => format!("{},{:03}", number / 1000, number % 1000),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const DESIGN: &str = include_str!("../../../../../docs/design/window.md");

    fn all() -> Vec<Status> {
        vec![
            Status::SetupRuns(SetupStep::WaitingForPermission),
            Status::SetupRuns(SetupStep::Installing),
            Status::SetupRuns(SetupStep::Repairing),
            Status::SetupRuns(SetupStep::Uninstalling),
            Status::SetupRuns(SetupStep::Moving),
            Status::NoMicrophone,
            Status::MicrophoneUnplugged,
            Status::NotInstalled,
            Status::RemovedByUpdate { other: None },
            Status::InstalledElsewhere { name: "{other}".to_owned() },
            Status::OnAnotherPort { name: "{name}".to_owned() },
            Status::Unfinished { name: "{installed}".to_owned() },
            Status::DaemonNotSetUp,
            Status::DaemonStopped,
            Status::SettingsNotSaved { file: PathBuf::from("{path}") },
            Status::Silent,
            Status::WrongFormat { rate_hz: 44_100 },
            Status::StateFileMissing,
            Status::StateFileDamaged,
            Status::CleaningStopped,
            Status::Bypassed,
            Status::Cleaning,
            Status::Ready,
        ]
    }

    #[test]
    fn every_word_of_a_status_is_the_one_in_the_design() {
        let design = DESIGN
            .replace("{This PC}", "Linux")
            .replace("{rate}", "44,100")
            .replace(
                "reach the sound.” Windows adds “Repair",
                "reach the sound. Repair",
            );
        for status in all() {
            for system in [System::Windows, System::Linux] {
                let words = StatusWords::new(&status, system, "{name}");
                let sentence = words
                    .sentence
                    .replace("Windows finds", "Linux finds")
                    .replace(" Check who owns that folder.", "");
                assert!(design.contains(&format!("“{}”", words.title)), "{words:?}");
                assert!(design.contains(&sentence), "{sentence}");

                let label = words.action.map_or("", StatusAction::label);
                assert!(design.contains(label), "{label}");
                assert!(design.contains(words.command().unwrap_or_default()));
            }
        }
    }

    #[test]
    fn a_button_is_spoken_without_its_dots() {
        for action in [
            StatusAction::Repair,
            StatusAction::MoveHere,
            StatusAction::OpenSoundSettings,
            StatusAction::RestoreSettings,
        ] {
            assert_eq!(action.label().trim_end_matches('…'), action.spoken_name());
        }
    }

    #[test]
    fn only_linux_offers_a_command_after_an_error() {
        let words = |system| StatusWords::new(&Status::CleaningStopped, system, "Mic");

        assert_eq!(words(System::Windows).action, None);
        assert_eq!(
            words(System::Linux).command(),
            Some("systemctl --user restart mic-settings")
        );
    }
}
