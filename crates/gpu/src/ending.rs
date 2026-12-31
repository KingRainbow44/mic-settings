use std::ffi::OsString;
use std::fs::TryLockError;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::{io, process};

use windows::Win32::Foundation::{ERROR_INVALID_PARAMETER, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
    WaitForSingleObject,
};
use windows::core::{Error, Owned, PWSTR};

use crate::error::{GpuError, failed};
use crate::exchange::Exchange;

const LONGEST_PATH: usize = 32_768;
/// One that Windows ends can take seconds until the process is gone.
const TIME_TO_END_MS: u32 = 10_000;

/// What a try to end the helper came to, if nothing went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperEnd {
    NoneThere,
    Ended,
    /// It runs on, because another copy of the program started it.
    OfAnotherCopy,
}

/// Ends the helper if its program is `program`.
pub fn end_helper(gpu_file: &Path, program: &Path) -> Result<HelperEnd, GpuError> {
    let exchange = match Exchange::open(gpu_file) {
        Ok(exchange) => exchange,
        Err(GpuError::Open { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(HelperEnd::NoneThere);
        }
        // No helper opens such a file either.
        Err(GpuError::WrongFile { .. }) => return Ok(HelperEnd::NoneThere),
        Err(error) => return Err(error),
    };
    // A helper that crashed leaves its ID, and by now that can be the ID of our own window.
    match exchange.file().try_lock() {
        Ok(()) => return Ok(HelperEnd::NoneThere),
        Err(TryLockError::WouldBlock) => {}
        Err(TryLockError::Error(error)) => return Err(failed("looking for a GPU helper")(error)),
    }
    let id = &exchange.layout().helper_process_id;
    let id = id.load(Ordering::Acquire);
    if id == 0 || id == process::id() {
        return Ok(HelperEnd::NoneThere);
    }

    end_process(id, program)
}

fn end_process(id: u32, program: &Path) -> Result<HelperEnd, GpuError> {
    // The ID can't go to another process while we hold this.
    let Some(known) = open_process(id, PROCESS_QUERY_LIMITED_INFORMATION)? else {
        return Ok(HelperEnd::NoneThere);
    };
    if !is_same_file(&image_path(&known)?, program) {
        return Ok(HelperEnd::OfAnotherCopy);
    }
    let Some(helper) = open_process(id, PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)? else {
        return Ok(HelperEnd::NoneThere);
    };
    // SAFETY: the handle is open and may end the process.
    let ended = unsafe { TerminateProcess(*helper, 0) };
    // SAFETY: the handle is open and may be waited for.
    if unsafe { WaitForSingleObject(*helper, TIME_TO_END_MS) } == WAIT_OBJECT_0 {
        // Ending one that is about to end by itself is refused, and it's gone all the same.
        return Ok(HelperEnd::Ended);
    }
    ended.map_err(failed("ending the GPU helper"))?;

    Err(failed("waiting for the GPU helper to end")(
        io::Error::from(io::ErrorKind::TimedOut),
    ))
}

/// Nothing when there is no process with this ID.
fn open_process(id: u32, rights: PROCESS_ACCESS_RIGHTS) -> Result<Option<Owned<HANDLE>>, GpuError> {
    // SAFETY: takes no pointer.
    match unsafe { OpenProcess(rights, false, id) } {
        // SAFETY: the call succeeded, so the handle is ours to close.
        Ok(process) => Ok(Some(unsafe { Owned::new(process) })),
        Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => Ok(None),
        Err(error) => Err(failed("opening the GPU helper")(error)),
    }
}

fn image_path(process: &HANDLE) -> Result<PathBuf, GpuError> {
    let mut letters = vec![0_u16; LONGEST_PATH];
    let mut length = LONGEST_PATH as u32;
    // SAFETY: the handle is open, and the buffer has room for `length` letters.
    let result: Result<(), Error> = unsafe {
        QueryFullProcessImageNameW(
            *process,
            PROCESS_NAME_WIN32,
            PWSTR(letters.as_mut_ptr()),
            &mut length,
        )
    };
    result.map_err(failed("reading the program of the GPU helper"))?;

    Ok(OsString::from_wide(&letters[..length as usize]).into())
}

fn is_same_file(one: &Path, other: &Path) -> bool {
    // One of them may go through a link or a mapped drive.
    let whole = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());

    whole(one)
        .as_os_str()
        .eq_ignore_ascii_case(whole(other).as_os_str())
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::io::{BufRead, BufReader, Read, stdin};
    use std::process::{Child, Command, Stdio};

    use super::*;
    use crate::helper::Helper;
    use crate::test_folder::TestFolder;

    const FILE_VARIABLE: &str = "MIC_SETTINGS_GPU_TEST_FILE";
    const EVENT_VARIABLE: &str = "MIC_SETTINGS_GPU_TEST_EVENT";
    const READY: &str = "the helper is there";

    /// Does nothing by itself. The other tests run it in a process of its own.
    #[test]
    fn a_helper_for_the_other_tests() {
        let Some(gpu_file) = env::var_os(FILE_VARIABLE) else {
            return;
        };
        let event_name = env::var(EVENT_VARIABLE).unwrap();
        let _helper = Helper::open(Path::new(&gpu_file), &event_name).unwrap();
        println!("\n{READY}");

        // Ends by itself when the test that started it is gone.
        let _ = stdin().read(&mut [0]);
    }

    fn start_helper(folder: &TestFolder) -> Child {
        let mut helper = Command::new(env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("ending::tests::a_helper_for_the_other_tests")
            .env(FILE_VARIABLE, folder.gpu_file())
            .env(EVENT_VARIABLE, &folder.event_name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(helper.stdout.take().unwrap()).lines();
        assert!(lines.any(|line| line.unwrap() == READY));

        helper
    }

    #[test]
    fn a_helper_is_ended_only_as_the_right_program() {
        let folder = TestFolder::new();
        let program = env::current_exe().unwrap();
        let mut helper = start_helper(&folder);

        let other_program = Path::new(r"C:\Windows\System32\cmd.exe");
        assert_eq!(
            end_helper(&folder.gpu_file(), other_program).unwrap(),
            HelperEnd::OfAnotherCopy
        );
        assert!(helper.try_wait().unwrap().is_none());

        let program = program.to_str().unwrap().to_uppercase();
        let program = Path::new(&program);
        assert_eq!(
            end_helper(&folder.gpu_file(), program).unwrap(),
            HelperEnd::Ended
        );
        helper.wait().unwrap();

        // It could not clean up, and that is no trouble for anybody.
        for any_program in [program, other_program] {
            assert_eq!(
                end_helper(&folder.gpu_file(), any_program).unwrap(),
                HelperEnd::NoneThere
            );
        }
        Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();
    }

    #[test]
    fn an_id_without_a_helper_ends_nothing() {
        let folder = TestFolder::new();
        let program = env::current_exe().unwrap();
        let mut bystander = start_helper(&TestFolder::new());

        let exchange = Exchange::open(&folder.gpu_file()).unwrap();
        let id = &exchange.layout().helper_process_id;
        for left_behind in [0, process::id(), bystander.id(), u32::MAX] {
            id.store(left_behind, Ordering::Relaxed);
            assert_eq!(
                end_helper(&folder.gpu_file(), &program).unwrap(),
                HelperEnd::NoneThere
            );
        }
        assert!(bystander.try_wait().unwrap().is_none());
        bystander.kill().unwrap();
        bystander.wait().unwrap();
    }

    #[test]
    fn no_file_and_a_broken_file_mean_no_helper() {
        let folder = TestFolder::new();
        let program = env::current_exe().unwrap();
        let missing = folder.gpu_file().with_file_name("missing.bin");
        std::fs::write(folder.gpu_file(), "broken").unwrap();

        for gpu_file in [missing, folder.gpu_file()] {
            assert_eq!(
                end_helper(&gpu_file, &program).unwrap(),
                HelperEnd::NoneThere
            );
        }
    }
}
