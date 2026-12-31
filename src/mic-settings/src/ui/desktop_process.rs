//! Starts a program as the desktop would: without our rights, and not as our child.

use std::ffi::c_void;
use std::path::Path;

use anyhow::{Context as _, ensure};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    CreateProcessW, DETACHED_PROCESS, EXTENDED_STARTUPINFO_PRESENT,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess,
    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION,
    STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute,
};
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
use windows::core::{HSTRING, Owned, PWSTR};

/// Returns as soon as Windows made the process, which has no console.
pub fn start(program: &Path, argument: &str) -> anyhow::Result<()> {
    create(program, argument).map(drop)
}

/// The line that starts the same process, for the places where Windows wants only one text.
pub fn command_line(program: &Path, argument: &str) -> String {
    format!(r#""{}" {argument}"#, program.display())
}

pub(super) fn create(program: &Path, argument: &str) -> anyhow::Result<Owned<HANDLE>> {
    let desktop = desktop()?;
    let parent = ParentAttribute::new(&desktop)?;
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            ..Default::default()
        },
        lpAttributeList: *parent.list,
    };
    let folder = program.parent().context("the program has no folder")?;
    let mut line: Vec<u16> = command_line(program, argument)
        .encode_utf16()
        .chain([0])
        .collect();
    let mut created = PROCESS_INFORMATION::default();

    // SAFETY: every pointer outlives the call, and the size in `startup` is that of the long form.
    unsafe {
        CreateProcessW(
            &HSTRING::from(program.as_os_str()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            EXTENDED_STARTUPINFO_PRESENT | DETACHED_PROCESS,
            None,
            &HSTRING::from(folder.as_os_str()),
            &raw const startup.StartupInfo,
            &raw mut created,
        )
    }
    .with_context(|| format!("could not start {}", program.display()))?;

    // SAFETY: the call succeeded, so the handle is ours to close.
    drop(unsafe { Owned::new(created.hThread) });
    // SAFETY: the same, and nobody else has it.
    Ok(unsafe { Owned::new(created.hProcess) })
}

/// The process of the taskbar. It has the plain rights of the user who signed in.
fn desktop() -> anyhow::Result<Owned<HANDLE>> {
    let mut id = 0;
    // SAFETY: takes nothing, and a null window only gives no process.
    let window = unsafe { GetShellWindow() };
    // SAFETY: the number outlives the call.
    unsafe { GetWindowThreadProcessId(window, Some(&raw mut id)) };
    ensure!(id != 0, "Windows shows no desktop");

    // SAFETY: takes no pointer.
    let process = unsafe { OpenProcess(PROCESS_CREATE_PROCESS, false, id) }
        .context("could not open the desktop")?;

    // SAFETY: the call succeeded, so the handle is ours to close.
    Ok(unsafe { Owned::new(process) })
}

/// Tells Windows whose child the new process is. It takes the rights from there.
struct ParentAttribute<'a> {
    /// Freed before the memory it lies in.
    list: Owned<LPPROC_THREAD_ATTRIBUTE_LIST>,
    _memory: Vec<usize>,
    _parent: &'a HANDLE,
}

impl<'a> ParentAttribute<'a> {
    fn new(parent: &'a HANDLE) -> anyhow::Result<Self> {
        let mut bytes = 0;
        // Always fails, but tells the size.
        // SAFETY: the number outlives the call, and there is no list to write to yet.
        let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &raw mut bytes) };
        let mut memory = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(memory.as_mut_ptr().cast());

        // SAFETY: the memory has the size that Windows asked for.
        unsafe { InitializeProcThreadAttributeList(Some(list), 1, None, &raw mut bytes) }
            .context("could not make room for the parent")?;
        // SAFETY: the list is initialized, and this frees it once.
        let list = unsafe { Owned::new(list) };
        // SAFETY: the list has room for one attribute, and the handle outlives it.
        unsafe {
            UpdateProcThreadAttribute(
                *list,
                0,
                PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                Some(std::ptr::from_ref(parent).cast::<c_void>()),
                size_of::<HANDLE>(),
                None,
                None,
            )
        }
        .context("could not name the parent")?;

        Ok(Self { list, _memory: memory, _parent: parent })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcessToken, WaitForSingleObject,
    };

    use super::*;
    use crate::ui::scratch_folder::ScratchFolder;

    #[test]
    fn a_folder_with_a_space_stays_one_word() {
        let program = Path::new(r"C:\a folder\mic-settings.exe");

        assert_eq!(
            command_line(program, "gpu-helper"),
            r#""C:\a folder\mic-settings.exe" gpu-helper"#
        );
    }

    #[test]
    fn a_program_that_is_gone_is_an_error() {
        let folder = ScratchFolder::new().unwrap();

        assert!(start(&folder.path().join("gone.exe"), "gpu-helper").is_err());
    }

    #[test]
    #[ignore = "needs the desktop of a user who signed in"]
    fn the_process_has_the_rights_of_the_desktop_and_not_ours() {
        const TIME_TO_END_MS: u32 = 10_000;

        let program = Path::new(r"C:\Windows\System32\PING.EXE");
        let process = create(program, "-n 2 127.0.0.1").unwrap();
        // SAFETY: takes nothing and gives no handle that has to be closed.
        let ours = unsafe { GetCurrentProcess() };
        println!("we are elevated: {}", is_elevated(&ours));
        assert!(!is_elevated(&process));

        // SAFETY: the handle is open as long as `process`.
        let waited = unsafe { WaitForSingleObject(*process, TIME_TO_END_MS) };
        assert_eq!(waited, WAIT_OBJECT_0);
    }

    pub(in crate::ui) fn is_elevated(process: &HANDLE) -> bool {
        let mut token = HANDLE::default();
        // SAFETY: the process handle is open, and the token outlives the call.
        unsafe { OpenProcessToken(*process, TOKEN_QUERY, &raw mut token) }.unwrap();
        // SAFETY: the call succeeded, so the handle is ours to close.
        let token = unsafe { Owned::new(token) };
        let mut elevation = TOKEN_ELEVATION::default();
        let mut bytes = 0;
        // SAFETY: the buffer and its size are those of the answer.
        unsafe {
            GetTokenInformation(
                *token,
                TokenElevation,
                Some((&raw mut elevation).cast()),
                size_of::<TOKEN_ELEVATION>() as u32,
                &raw mut bytes,
            )
        }
        .unwrap();

        elevation.TokenIsElevated != 0
    }
}
