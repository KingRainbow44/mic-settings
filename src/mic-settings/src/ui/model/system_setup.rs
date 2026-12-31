use std::path::PathBuf;

use super::listener::Running;
use super::setup::{SetupReading, SetupTools, Step, StepState};
#[cfg(any(target_os = "linux", test))]
use super::status::Daemon;

/// The setup of the PC that the window runs on.
pub struct SystemSetup {
    #[cfg_attr(not(windows), expect(dead_code, reason = "only Windows has steps"))]
    pub program: PathBuf,
    // The daemon has its lock beside it.
    #[cfg_attr(windows, expect(dead_code, reason = "only Linux has a daemon"))]
    pub state_file: PathBuf,
}

#[cfg(windows)]
impl SetupTools for SystemSetup {
    fn read(&self) -> SetupReading {
        windows::read()
    }

    fn start(&self, step: &Step) -> Running<StepState> {
        windows::start(self.program.clone(), step)
    }
}

#[cfg(target_os = "linux")]
impl SetupTools for SystemSetup {
    fn read(&self) -> SetupReading {
        linux::read(&self.state_file)
    }

    fn start(&self, _step: &Step) -> Running<StepState> {
        unreachable!("the daemon section has commands and no steps")
    }
}

#[cfg(windows)]
mod windows {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread;

    use mic_settings_apo::{self as apo, Library, Microphone};
    use mic_settings_devices::DeviceId;
    use mic_settings_state::MicrophoneId;
    use tracing::warn;

    use super::super::setup::{Endpoint, Installation};
    use super::*;
    use crate::setup::elevated::{self, Asker, Task};
    use crate::setup::verdict::{Cause, Verdict};

    pub fn read() -> SetupReading {
        let status = match apo::status() {
            Ok(status) => status,
            Err(error) => {
                let error = anyhow::Error::from(error);
                warn!("could not read how the install stands: {error:#}");
                return SetupReading::default();
            }
        };

        SetupReading {
            installation: installation(status.installation),
            lowered_protection: status.lowered_protection,
            is_other_version: status.library == Library::OtherThanBuild,
            ..SetupReading::default()
        }
    }

    pub fn installation(installation: apo::Installation) -> Installation {
        let endpoint = |microphone: Microphone| Endpoint {
            id: DeviceId::new(microphone.id.0),
            name: microphone.name,
        };
        match installation {
            apo::Installation::NotInstalled => Installation::Nowhere,
            apo::Installation::Installed(microphone) => Installation::On(endpoint(microphone)),
            apo::Installation::Wiped(microphone) => Installation::Wiped(endpoint(microphone)),
            apo::Installation::Moved { to, .. } => Installation::Moved { to: endpoint(to) },
            apo::Installation::Unfinished(microphone) => {
                Installation::Unfinished(endpoint(microphone))
            }
        }
    }

    pub fn task(step: &Step) -> Task {
        match step {
            Step::Install(microphone) | Step::Move(microphone) => {
                Task::Install(MicrophoneId(microphone.id.as_str().to_owned()))
            }
            Step::Repair { .. } => Task::Repair,
            Step::Uninstall { .. } => Task::Uninstall,
        }
    }

    /// Nobody joins the thread: a closed window leaves the step to finish on its own.
    pub fn start(program: PathBuf, step: &Step) -> Running<StepState> {
        let state = Arc::new(Mutex::new(StepState::WaitingForPermission));
        let set = {
            let state = state.clone();
            move |next| *state.lock().unwrap_or_else(PoisonError::into_inner) = next
        };
        let (task, asker) = (task(step), Asker::in_front());

        let spawned = thread::Builder::new().name("setup step".to_owned()).spawn({
            let set = set.clone();
            move || {
                let on_permission = || set(StepState::Running);
                let verdict = elevated::run(&program, &task, asker, on_permission);
                set(StepState::Ended { verdict, reading: read() });
            }
        });
        if let Err(error) = spawned {
            warn!("could not start the setup step: {error}");
            let verdict = Verdict::NotStarted(Cause::Other);
            set(StepState::Ended { verdict, reading: read() });
        }

        Box::new(move || {
            let state = state.lock().unwrap_or_else(PoisonError::into_inner);
            state.clone()
        })
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fmt::Display;
    use std::path::Path;
    use std::process::Command;
    use std::sync::Once;

    use mic_settings_pw::{is_running, silence_reason};
    use tracing::warn;

    use super::{Daemon, SetupReading, Unit};

    const PROPERTIES: &str = "--property=LoadState,ActiveState,SubState,UnitFileState";

    pub fn read(state_file: &Path) -> SetupReading {
        let unit = ask_systemd();
        // Only the daemon holds the lock, so a killed one and one without a unit are told apart.
        let runs = is_running(state_file);

        SetupReading {
            daemon: if runs { Daemon::Running } else { unit.daemon() },
            runs_only_now: runs && unit.is_off_at_login,
            is_silent: runs && silence_reason(state_file).is_some(),
            ..SetupReading::default()
        }
    }

    fn ask_systemd() -> Unit {
        let output = Command::new("systemctl")
            .args(["--user", "show", "mic-settings.service", PROPERTIES])
            .output();
        match output {
            Ok(output) if output.status.success() => {
                Unit::parse(&String::from_utf8_lossy(&output.stdout))
            }
            Ok(output) => complain(String::from_utf8_lossy(&output.stderr).trim()),
            Err(error) => complain(&error),
        }
    }

    /// Once, because we ask every second.
    fn complain(reason: &(impl Display + ?Sized)) -> Unit {
        static COMPLAINT: Once = Once::new();
        COMPLAINT.call_once(|| warn!("systemd does not say how the daemon stands: {reason}"));

        Unit::default()
    }
}

/// What systemd says about the service of the daemon.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Default, PartialEq, Eq)]
struct Unit {
    is_missing: bool,
    has_failed: bool,
    is_off_at_login: bool,
}

#[cfg(any(target_os = "linux", test))]
impl Unit {
    fn parse(properties: &str) -> Self {
        let has = |property| properties.lines().any(|line| line == property);
        let is_missing = has("LoadState=not-found");

        Self {
            is_missing,
            // The service starts again by itself, and is hardly ever "failed" between two crashes.
            has_failed: has("ActiveState=failed") || has("SubState=auto-restart"),
            is_off_at_login: is_missing || has("UnitFileState=disabled"),
        }
    }

    /// The state of a daemon that doesn't run.
    fn daemon(&self) -> Daemon {
        if self.is_missing {
            Daemon::NotSetUp
        } else if self.has_failed {
            Daemon::Failed
        } else {
            Daemon::Stopped
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crashing_a_stopped_and_a_missing_service_are_told_apart() {
        let state = |properties: &str| Unit::parse(properties).daemon();

        let crashing = "LoadState=loaded\nActiveState=activating\nSubState=auto-restart\n";
        assert_eq!(state(crashing), Daemon::Failed);
        let failed = "LoadState=loaded\nActiveState=failed\nSubState=failed\n";
        assert_eq!(state(failed), Daemon::Failed);
        let stopped = "LoadState=loaded\nActiveState=inactive\nSubState=dead\n";
        assert_eq!(state(stopped), Daemon::Stopped);
        let missing = "LoadState=not-found\nActiveState=inactive\nSubState=dead\n";
        assert_eq!(state(missing), Daemon::NotSetUp);
        // Without an answer we don't tell anyone to set it up again.
        assert_eq!(state(""), Daemon::Stopped);
    }

    #[test]
    fn only_a_disabled_or_a_missing_service_is_off_at_login() {
        assert!(Unit::parse("UnitFileState=disabled").is_off_at_login);
        assert!(Unit::parse("LoadState=not-found\nUnitFileState=").is_off_at_login);
        assert!(!Unit::parse("UnitFileState=enabled").is_off_at_login);
        // Without an answer we don't claim anything.
        assert!(!Unit::parse("").is_off_at_login);
    }

    #[cfg(windows)]
    #[test]
    fn a_move_and_an_install_name_the_microphone_and_the_others_name_none() {
        use mic_settings_devices::DeviceId;
        use mic_settings_state::MicrophoneId;

        use super::super::setup::Endpoint;
        use crate::setup::elevated::Task;

        let name = || "Desk".to_owned();
        let desk = || Endpoint { id: DeviceId::new("{a}"), name: name() };
        let install = Task::Install(MicrophoneId("{a}".to_owned()));
        for (step, task) in [
            (Step::Install(desk()), install.clone()),
            (Step::Move(desk()), install),
            (Step::Repair { name: name() }, Task::Repair),
            (Step::Uninstall { name: name() }, Task::Uninstall),
        ] {
            assert_eq!(windows::task(&step), task);
        }
    }
}
