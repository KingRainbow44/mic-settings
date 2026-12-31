use std::error::Error as StdError;
use std::io;
use std::path::PathBuf;

use mic_settings_dsp::SAMPLE_RATE_HZ;
use mic_settings_gpu::GpuError;
use mic_settings_state::{MissingVariable, StateError, TomlFileError};
use thiserror::Error;

/// How an install, uninstall or repair ended, when it didn't end well.
#[derive(Debug, Error)]
pub enum SetupError {
    #[error("this needs administrator rights, and nothing was changed")]
    PermissionRefused,
    #[error("nothing was changed: {0}")]
    NotStarted(Reason),
    #[error("everything was taken back and the plain microphone works again: {0}")]
    RolledBack(Reason),
    #[error("{reason}. This is still in place: {}", left.join(", "))]
    ChangesLeft { reason: Reason, left: Vec<String> },
    /// What a failed removal left behind is in `left`.
    #[error(
        "the audio service is not running, so no app has sound: {reason}{}",
        also_left(left)
    )]
    AudioServiceNotRunning { reason: Reason, left: Vec<String> },
}

fn also_left(left: &[String]) -> String {
    if left.is_empty() {
        String::new()
    } else {
        format!(". This is still in place: {}", left.join(", "))
    }
}

#[derive(Debug, Error)]
pub enum Reason {
    #[error("there is no microphone with the ID {0}")]
    UnknownMicrophone(String),
    #[error("\"{0}\" is not plugged in, or it is disabled")]
    NotActive(String),
    #[error("\"{name}\" runs at {rate_hz} Hz and has to run at {SAMPLE_RATE_HZ} Hz")]
    WrongRate { name: String, rate_hz: u32 },
    #[error("Windows does not say which format \"{0}\" runs in")]
    UnknownFormat(String),
    #[error("Windows keeps no effects for \"{0}\", so the sound chain has no place on it")]
    TakesNoEffects(String),
    #[error("{0} is missing, it belongs beside the program")]
    LibraryMissing(PathBuf),
    #[error("nothing is installed, so there is nothing to repair")]
    NothingToRepair,
    #[error("another install, uninstall or repair is still running")]
    AlreadyRunning,
    #[error("{0} is a link to another place, and that is not safe")]
    Link(PathBuf),
    #[error("a microphone still needs it")]
    StillInUse,
    #[error("the GPU helper of another copy of mic-settings still runs, sign out to end it")]
    HelperOfAnotherCopy,
    #[error("the microphone sends no sound")]
    NoSound,
    #[error("the Windows audio engine did not load the effect")]
    NotLoaded,
    #[error("this program could not find out whether the Windows audio engine loads the effect")]
    CannotTell,
    #[error("the service {0} did not {1} in time")]
    ServiceStuck(String, &'static str),
    /// Our DLL stayed, because the audio engine that has it open didn't end.
    #[error("{reason}, and {stuck}")]
    KeptOpen {
        reason: Box<Reason>,
        stuck: Box<Reason>,
    },
    #[error(transparent)]
    MissingVariable(#[from] MissingVariable),
    #[error("{}", with_causes(.0))]
    StateFile(#[from] StateError),
    #[error("{}", with_causes(.0.as_ref()))]
    Settings(#[from] Box<TomlFileError>),
    #[error("{}", with_causes(.0))]
    Gpu(#[from] GpuError),
    #[error("{action} failed: {source}")]
    Backup { action: String, source: io::Error },
    #[error("{action} failed: {source}")]
    Registry { action: String, source: io::Error },
    /// Any other call to Windows.
    #[error("{action} failed: {source}")]
    System { action: String, source: io::Error },
}

pub(super) fn with_causes(error: &dyn StdError) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text = format!("{text}: {error}");
        cause = error.source();
    }

    text
}

/// Names the failed step. Takes the errors of `std` and of `windows`.
pub(super) fn failed<E: Into<io::Error>>(action: impl Into<String>) -> impl FnOnce(E) -> Reason {
    move |error| Reason::System { action: action.into(), source: error.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ending_names_its_reason() {
        let denied = || Reason::System {
            action: "opening a key".to_owned(),
            source: io::ErrorKind::PermissionDenied.into(),
        };
        let left = vec!["the class".to_owned(), "the DLL".to_owned()];
        for error in [
            SetupError::NotStarted(denied()),
            SetupError::RolledBack(denied()),
            SetupError::ChangesLeft { reason: denied(), left: left.clone() },
            SetupError::AudioServiceNotRunning { reason: denied(), left: Vec::new() },
            SetupError::AudioServiceNotRunning { reason: denied(), left },
        ] {
            let text = error.to_string();
            assert!(text.contains("opening a key failed: "), "{text}");
            let names_the_rest = matches!(
                &error,
                SetupError::ChangesLeft { left, .. }
                | SetupError::AudioServiceNotRunning { left, .. } if !left.is_empty()
            );
            assert_eq!(text.contains(": the class, the DLL"), names_the_rest);
        }
    }
}
