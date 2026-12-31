use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject};

use crate::test_folder::TestFolder;

pub const PROGRAM: &str = env!("CARGO_BIN_EXE_mic-settings");

const LONGEST_WAIT_MS: u32 = 60_000;

/// The real helper. It never outlives the test.
pub struct HelperProcess(pub Child);

impl HelperProcess {
    pub fn start(folder: &TestFolder) -> Self {
        Self::start_program(Path::new(PROGRAM), folder)
    }

    pub fn start_program(program: &Path, folder: &TestFolder) -> Self {
        let mut command = Command::new(program);
        command
            .arg("gpu-helper")
            .arg("--state-file")
            .arg(folder.state_file())
            .arg("--event")
            .arg(&folder.event_name);

        Self::start_command(command)
    }

    /// As the window and a logon start it, only that another folder is the one of all programs.
    pub fn start_for_program_data(folder: &Path) -> Self {
        let mut command = Command::new(PROGRAM);
        command.arg("gpu-helper").env("ProgramData", folder);

        Self::start_command(command)
    }

    fn start_command(mut command: Command) -> Self {
        let helper = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn();

        Self(helper.unwrap())
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    /// Is it gone within this time?
    pub fn is_gone_within(&self, timeout_ms: u32) -> bool {
        // SAFETY: the handle is open as long as `self`.
        unsafe { WaitForSingleObject(self.handle(), timeout_ms) == WAIT_OBJECT_0 }
    }

    /// The exit code, and what it had to say.
    pub fn ending(mut self) -> (i32, String) {
        assert!(self.is_gone_within(LONGEST_WAIT_MS), "it runs on");
        let mut words = String::new();
        let mut stderr = self.0.stderr.take().unwrap();
        stderr.read_to_string(&mut words).unwrap();

        (self.0.wait().unwrap().code().unwrap(), words)
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
