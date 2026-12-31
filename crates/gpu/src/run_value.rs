use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::error::{GpuError, failed};

/// The name of the value that starts the helper at every logon.
pub const RUN_VALUE: &str = "mic-settings-gpu";

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");

/// Has Windows run `command` whenever this user signs in.
pub fn set_run_value(name: &str, command: &str) -> Result<(), GpuError> {
    let letters: Vec<u16> = command.encode_utf16().chain([0]).collect();
    // SAFETY: the names and the letters outlive the call, and the size is that of the letters.
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            &HSTRING::from(name),
            REG_SZ.0,
            Some(letters.as_ptr().cast()),
            size_of_val(letters.as_slice()) as u32,
        )
    };

    result.ok().map_err(failed("writing the Run value"))
}

/// Fine when there is no such value.
pub fn clear_run_value(name: &str) -> Result<(), GpuError> {
    // SAFETY: both names outlive the call.
    let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, &HSTRING::from(name)) };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }

    result.ok().map_err(failed("clearing the Run value"))
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};

    use super::*;

    fn read_run_value(name: &str) -> Option<String> {
        let mut letters = [0_u16; 256];
        let mut bytes = size_of_val(&letters) as u32;
        // SAFETY: the buffer and its size outlive the call, and the size is that of the buffer.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                &HSTRING::from(name),
                RRF_RT_REG_SZ,
                None,
                Some(letters.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if result == ERROR_FILE_NOT_FOUND {
            return None;
        }
        result.ok().unwrap();
        let end = letters.iter().position(|letter| *letter == 0).unwrap();

        Some(String::from_utf16(&letters[..end]).unwrap())
    }

    #[test]
    fn the_run_value_is_set_replaced_and_cleared() {
        let name = format!("mic-settings-gpu-test-{}", std::process::id());
        assert_eq!(read_run_value(&name), None);
        for command in [r#""C:\a folder\mic-settings.exe" gpu-helper"#, "ä"] {
            set_run_value(&name, command).unwrap();
            assert_eq!(read_run_value(&name).as_deref(), Some(command));
        }

        clear_run_value(&name).unwrap();
        assert_eq!(read_run_value(&name), None);
        clear_run_value(&name).unwrap();
    }
}
