use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_BAD_LENGTH, ERROR_NO_MORE_FILES, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CREATE_TOOLHELP_SNAPSHOT_FLAGS, CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW,
    Module32NextW, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPMODULE,
    TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetProcessInformation, OpenProcess, PROCESS_PROTECTION_LEVEL_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROTECTION_LEVEL_NONE, ProcessProtectionLevelInfo,
};
use windows::core::{Owned, Result as WindowsResult};

use crate::setup::access;
use crate::setup::error::{Reason, failed};
use crate::setup::services::wait_until;

const PROCESS_NAME: &str = "audiodg.exe";
const PATIENCE: Duration = Duration::from_secs(15);

/// Does the audio engine have our DLL in memory?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Loaded {
    Yes,
    No,
    /// Windows didn't let us look, and that says nothing about the DLL.
    Unknown,
}

/// What we got to see of one process of the audio engine.
struct Engine {
    modules: Vec<PathBuf>,
    is_protected: bool,
}

/// Looks through everything that the audio engine has loaded.
pub(super) fn look_for(library: &Path) -> Loaded {
    // If a policy forbids it, the lists stay unreadable, and we say so.
    let _ = access::allow_looking_into_processes();
    let ids = process_ids().unwrap_or_default();
    let engines: Vec<_> = ids
        .into_iter()
        .map(|id| Engine {
            modules: modules(id).unwrap_or_default(),
            is_protected: is_protected(id).unwrap_or_default(),
        })
        .collect();

    judge(&engines, library)
}

fn judge(engines: &[Engine], library: &Path) -> Loaded {
    let mut modules = engines.iter().flat_map(|engine| &engine.modules);
    if modules.any(|module| is_same_path(module, library)) {
        return Loaded::Yes;
    }

    // Every process lists its own program, so an empty list is one that we couldn't read.
    let is_unreadable = |engine: &Engine| engine.modules.is_empty() && !engine.is_protected;
    if engines.is_empty() || engines.iter().any(is_unreadable) {
        Loaded::Unknown
    } else {
        Loaded::No
    }
}

/// The engine goes away a moment after its service, and until then it holds our DLL open.
pub(super) fn wait_until_gone() -> Result<(), Reason> {
    if !wait_until(PATIENCE, || Ok(process_ids()?.is_empty()))? {
        return Err(Reason::ServiceStuck(PROCESS_NAME.to_owned(), "stop"));
    }

    Ok(())
}

fn is_same_path(module: &Path, library: &Path) -> bool {
    module.as_os_str().eq_ignore_ascii_case(library)
}

fn process_ids() -> Result<Vec<u32>, Reason> {
    let listed = failed("listing the processes");
    let snapshot = match snapshot(TH32CS_SNAPPROCESS, 0) {
        Ok(snapshot) => snapshot,
        Err(error) => return Err(listed(error)),
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = Vec::new();
    // SAFETY: the snapshot is open, and the entry knows its own size.
    let mut result = unsafe { Process32FirstW(*snapshot, &mut entry) };
    while result.is_ok() {
        if text_of(&entry.szExeFile).eq_ignore_ascii_case(PROCESS_NAME) {
            found.push(entry.th32ProcessID);
        }
        // SAFETY: the snapshot is open, and the entry knows its own size.
        result = unsafe { Process32NextW(*snapshot, &mut entry) };
    }

    at_the_end(result).map_err(listed)?;
    Ok(found)
}

fn modules(process_id: u32) -> WindowsResult<Vec<PathBuf>> {
    let snapshot = loop {
        match snapshot(TH32CS_SNAPMODULE, process_id) {
            // The process loaded something at this very moment.
            Err(error) if error.code() == ERROR_BAD_LENGTH.to_hresult() => {}
            result => break result?,
        }
    };

    let mut entry = MODULEENTRY32W {
        dwSize: size_of::<MODULEENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = Vec::new();
    // SAFETY: the snapshot is open, and the entry knows its own size.
    let mut result = unsafe { Module32FirstW(*snapshot, &mut entry) };
    while result.is_ok() {
        found.push(PathBuf::from(text_of(&entry.szExePath)));
        // SAFETY: the snapshot is open, and the entry knows its own size.
        result = unsafe { Module32NextW(*snapshot, &mut entry) };
    }

    at_the_end(result)?;
    Ok(found)
}

/// Does Windows keep even administrators out of it? Asking takes no special right.
fn is_protected(process_id: u32) -> WindowsResult<bool> {
    // SAFETY: a plain call, a wrong process ID only gives an error.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) }?;
    // SAFETY: the call succeeded, so the handle is ours to close.
    let process = unsafe { Owned::new(process) };

    let mut protection = PROCESS_PROTECTION_LEVEL_INFORMATION::default();
    // SAFETY: the process is open for this, and the result is as long as we say.
    unsafe {
        GetProcessInformation(
            *process,
            ProcessProtectionLevelInfo,
            (&raw mut protection).cast(),
            size_of::<PROCESS_PROTECTION_LEVEL_INFORMATION>() as u32,
        )
    }?;

    Ok(protection.ProtectionLevel != PROTECTION_LEVEL_NONE)
}

fn snapshot(what: CREATE_TOOLHELP_SNAPSHOT_FLAGS, process_id: u32) -> WindowsResult<Owned<HANDLE>> {
    // SAFETY: a plain call, a wrong process ID only gives an error.
    let snapshot = unsafe { CreateToolhelp32Snapshot(what, process_id) }?;

    // SAFETY: the call succeeded, so the handle is ours to close.
    Ok(unsafe { Owned::new(snapshot) })
}

fn at_the_end(result: WindowsResult<()>) -> WindowsResult<()> {
    match result {
        Err(error) if error.code() == ERROR_NO_MORE_FILES.to_hresult() => Ok(()),
        result => result,
    }
}

fn text_of(letters: &[u16]) -> String {
    let end = letters.iter().position(|letter| *letter == 0);
    String::from_utf16_lossy(&letters[..end.unwrap_or(letters.len())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::access::tests::{forbid_looking_into_processes, may_look_into_processes};

    #[test]
    fn the_modules_of_a_process_name_its_program() {
        let program = std::env::current_exe().unwrap();
        let modules = modules(std::process::id()).unwrap();

        assert!(modules.iter().any(|module| is_same_path(module, &program)));
    }

    #[test]
    fn a_list_that_cannot_be_read_does_not_say_that_the_library_is_missing() {
        let library = Path::new(r"C:\Program Files\mic-settings\mic_settings_apo.dll");
        let engine = |modules, is_protected| Engine { modules, is_protected };
        let program = || vec![PathBuf::from(r"C:\Windows\System32\audiodg.exe")];
        let ours = || vec![PathBuf::from(library.to_str().unwrap().to_uppercase())];
        let without = || engine(program(), false);
        let with = || engine(ours(), false);
        let unreadable = || engine(Vec::new(), false);
        let protected = || engine(Vec::new(), true);

        for (row, (engines, loaded)) in [
            (vec![without()], Loaded::No),
            (vec![without(), with()], Loaded::Yes),
            (vec![unreadable(), with()], Loaded::Yes),
            (vec![unreadable()], Loaded::Unknown),
            (vec![without(), unreadable()], Loaded::Unknown),
            // Without an audio engine there was nothing to look at.
            (vec![], Loaded::Unknown),
            // A protected one never lets us look, and it refuses an unsigned DLL.
            (vec![protected()], Loaded::No),
            (vec![protected(), without()], Loaded::No),
            (vec![protected(), with()], Loaded::Yes),
            (vec![protected(), unreadable()], Loaded::Unknown),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(judge(&engines, library), loaded, "row {row}");
        }
    }

    #[test]
    fn a_program_of_our_own_is_not_protected() {
        assert!(!is_protected(std::process::id()).unwrap());
    }

    #[test]
    fn an_administrator_gets_the_right_to_look_before_the_look() {
        // Whoever holds no such right can't get it, so there both sides say no.
        access::allow_looking_into_processes().unwrap();
        let is_administrator = may_look_into_processes();
        forbid_looking_into_processes();
        assert!(!may_look_into_processes());

        look_for(Path::new(r"C:\missing.dll"));
        assert_eq!(may_look_into_processes(), is_administrator);
    }

    #[test]
    #[ignore = "needs an elevated terminal, best one without SeDebugPrivilege, and a playing sound"]
    fn an_ordinary_administrator_can_look_into_the_audio_engine() {
        let engine = Path::new(r"C:\Windows\System32\audiodg.exe");

        assert_eq!(look_for(engine), Loaded::Yes);
        assert_eq!(look_for(Path::new(r"C:\missing.dll")), Loaded::No);
    }
}
