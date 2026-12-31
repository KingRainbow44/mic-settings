use std::io::IsTerminal as _;

use tracing::warn;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{
    FreeConsole, GetConsoleProcessList, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};

/// Closes the console that Windows opened only for us. One that we were started from stays.
pub fn close() {
    // Another process in it is the shell that started us.
    let mut processes = [0; 2];
    // SAFETY: the slice is ours, and the call writes no more than it holds.
    if unsafe { GetConsoleProcessList(&mut processes) } != 1 {
        return;
    }

    for (stream, is_ours) in [
        (STD_OUTPUT_HANDLE, std::io::stdout().is_terminal()),
        (STD_ERROR_HANDLE, std::io::stderr().is_terminal()),
    ] {
        // Windows keeps the closed handle there, and its number may soon belong to another file.
        // SAFETY: only drops the handle from a table, nobody closes or uses it here.
        if is_ours && let Err(error) = unsafe { SetStdHandle(stream, HANDLE::default()) } {
            warn!("could not let go of the console: {error}");
            return;
        }
    }
    // SAFETY: takes nothing, and nothing of ours writes to the console after this.
    if let Err(error) = unsafe { FreeConsole() } {
        warn!("could not close the console: {error}");
    }
}
