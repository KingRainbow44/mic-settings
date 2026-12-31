//! Runs a subcommand of this program with administrator rights, which the window doesn't have.

use std::ffi::OsStr;
use std::path::Path;

use anyhow::{Context as _, ensure};
use mic_settings_state::MicrophoneId;
use tracing::warn;
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SW_HIDE};
use windows::core::{HSTRING, PCWSTR, w};

use crate::setup::verdict::{Cause, Verdict};

/// What the program is told to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Task {
    Install(MicrophoneId),
    Repair,
    Uninstall,
}

impl Task {
    fn arguments(&self) -> anyhow::Result<String> {
        Ok(match self {
            Self::Install(MicrophoneId(id)) => {
                ensure!(
                    !id.contains(['"', '\\']),
                    "{id} is not the ID of a microphone"
                );
                format!("install --for-window -- \"{id}\"")
            }
            Self::Repair => "repair --for-window".to_owned(),
            Self::Uninstall => "uninstall --for-window".to_owned(),
        })
    }
}

/// The window that Windows shows its question over.
#[derive(Clone, Copy)]
pub struct Asker(isize);

impl Asker {
    /// The one that the user has just pressed a button in.
    pub fn in_front() -> Self {
        // SAFETY: takes nothing, and a null window is a good answer for us.
        Self(unsafe { GetForegroundWindow() }.0 as isize)
    }
}

/// Blocks until the step is done. `on_permission` runs once Windows let it start.
pub fn run(program: &Path, task: &Task, asker: Asker, on_permission: impl FnOnce()) -> Verdict {
    let started = task
        .arguments()
        .and_then(|arguments| start(program, &arguments, asker));
    let process = match started {
        Ok(Some(process)) => process,
        Ok(None) => return Verdict::PermissionRefused,
        Err(error) => {
            warn!("{error:#}");
            return Verdict::NotStarted(Cause::Other);
        }
    };

    on_permission();
    match process.wait() {
        Ok(code) => Verdict::from_code(code),
        Err(error) => {
            warn!("{error:#}");
            Verdict::NoAnswer
        }
    }
}

/// Gives nothing when the user said no.
fn start(program: &Path, arguments: &str, asker: Asker) -> anyhow::Result<Option<Process>> {
    let _com = Apartment::enter();
    let program = HSTRING::from(AsRef::<OsStr>::as_ref(program));
    let arguments = HSTRING::from(arguments);
    let mut request = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: HWND(asker.0 as *mut _),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    // SAFETY: the size is set, and every string in the request outlives the call.
    match unsafe { ShellExecuteExW(&raw mut request) } {
        Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
        result => result.context("could not start the setup step")?,
    }
    ensure!(
        !request.hProcess.is_invalid(),
        "Windows gave us no process to wait for"
    );

    Ok(Some(Process(request.hProcess)))
}

struct Process(HANDLE);

impl Process {
    fn wait(&self) -> anyhow::Result<u32> {
        // SAFETY: the handle stays open as long as `self`.
        let waited = unsafe { WaitForSingleObject(self.0, INFINITE) };
        ensure!(waited == WAIT_OBJECT_0, "could not wait for the setup step");

        let mut code = 0;
        // SAFETY: the handle is still open, and the code is a local number.
        unsafe { GetExitCodeProcess(self.0, &raw mut code) }
            .context("could not read how the setup step ended")?;

        Ok(code)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: nobody else closes the handle, and a failure would only leak it.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The shell wants COM on the thread that calls it.
struct Apartment(bool);

impl Apartment {
    fn enter() -> Self {
        // SAFETY: takes plain values, and the matching call is in `drop`.
        let result =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };

        Self(result.is_ok())
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: matches the call in `enter`, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::*;
    use crate::{Cli, Command};

    /// Splits as Windows does, for arguments without a quote in them.
    fn parse(task: &Task) -> Command {
        let arguments = task.arguments().unwrap();
        let words = arguments.split(' ').map(|word| word.trim_matches('"'));
        let line = std::iter::once("mic-settings").chain(words);

        Cli::try_parse_from(line).unwrap().command.unwrap()
    }

    #[test]
    fn the_program_understands_what_the_window_asks_of_it() {
        let microphone = MicrophoneId("{0.0.1.00000000}.{8a1d}".to_owned());

        assert!(matches!(
            parse(&Task::Install(microphone)),
            Command::Install(_)
        ));
        assert!(matches!(parse(&Task::Repair), Command::Repair(_)));
        assert!(matches!(parse(&Task::Uninstall), Command::Uninstall(_)));
    }

    #[test]
    fn an_id_that_would_end_its_quotes_is_refused() {
        for id in ["{a}\" --status", "{a}\\"] {
            let task = Task::Install(MicrophoneId(id.to_owned()));
            assert!(task.arguments().is_err(), "{id}");
        }
    }
}
