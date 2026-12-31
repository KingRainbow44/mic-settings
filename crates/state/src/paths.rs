use std::ffi::OsString;
use std::path::PathBuf;

use thiserror::Error;

const FOLDER: &str = "mic-settings";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the environment variable {0} is not set to a full path")]
pub struct MissingVariable(&'static str);

/// Where the state file of this machine is. Creates nothing, like all paths here.
pub fn state_file() -> Result<PathBuf, MissingVariable> {
    state_file_with(std::env::var_os)
}

/// Where the user keeps profiles of their own.
pub fn profiles_folder() -> Result<PathBuf, MissingVariable> {
    Ok(config_folder_with(std::env::var_os)?.join("profiles"))
}

/// Beside the profiles folder and not in it, or it would show up as a profile.
pub fn current_profile_file() -> Result<PathBuf, MissingVariable> {
    Ok(config_folder_with(std::env::var_os)?.join("current.toml"))
}

/// Holds the switches and the microphone, which no profile does.
pub fn settings_file() -> Result<PathBuf, MissingVariable> {
    Ok(config_folder_with(std::env::var_os)?.join("settings.toml"))
}

fn state_file_with(
    variable: impl Fn(&'static str) -> Option<OsString>,
) -> Result<PathBuf, MissingVariable> {
    let name = if cfg!(windows) {
        "ProgramData"
    } else {
        "XDG_RUNTIME_DIR"
    };
    Ok(full_path(name, variable(name))?
        .join(FOLDER)
        .join("state.bin"))
}

fn config_folder_with(
    variable: impl Fn(&'static str) -> Option<OsString>,
) -> Result<PathBuf, MissingVariable> {
    if cfg!(windows) {
        return Ok(full_path("AppData", variable("AppData"))?.join(FOLDER));
    }

    let base = full_path("XDG_CONFIG_HOME", variable("XDG_CONFIG_HOME"))
        .or_else(|_| full_path("HOME", variable("HOME")).map(|home| home.join(".config")))?;

    Ok(base.join(FOLDER))
}

fn full_path(name: &'static str, value: Option<OsString>) -> Result<PathBuf, MissingVariable> {
    value
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or(MissingVariable(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(
        variables: &'static [(&'static str, &'static str)],
    ) -> impl Fn(&'static str) -> Option<OsString> {
        |name| {
            let (_, value) = variables.iter().find(|(known, _)| *known == name)?;
            Some(value.into())
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_keeps_the_block_in_program_data_and_the_profiles_in_app_data() {
        let variables = with(&[
            ("ProgramData", r"C:\ProgramData"),
            ("AppData", r"C:\Users\me\AppData\Roaming"),
        ]);

        assert_eq!(
            state_file_with(&variables).unwrap(),
            PathBuf::from(r"C:\ProgramData\mic-settings\state.bin")
        );
        assert_eq!(
            config_folder_with(&variables).unwrap(),
            PathBuf::from(r"C:\Users\me\AppData\Roaming\mic-settings")
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_or_relative_variable_is_named() {
        let missing = with(&[]);
        assert_eq!(
            state_file_with(&missing),
            Err(MissingVariable("ProgramData"))
        );
        assert_eq!(
            config_folder_with(&missing),
            Err(MissingVariable("AppData"))
        );

        let relative = with(&[("ProgramData", "data"), ("AppData", "")]);
        assert_eq!(
            state_file_with(&relative),
            Err(MissingVariable("ProgramData"))
        );
        assert_eq!(
            config_folder_with(&relative),
            Err(MissingVariable("AppData"))
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn linux_keeps_the_block_in_the_runtime_folder_and_the_profiles_in_the_config_folder() {
        let variables = with(&[
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("XDG_CONFIG_HOME", "/home/me/settings"),
            ("HOME", "/home/me"),
        ]);

        assert_eq!(
            state_file_with(&variables).unwrap(),
            PathBuf::from("/run/user/1000/mic-settings/state.bin")
        );
        assert_eq!(
            config_folder_with(&variables).unwrap(),
            PathBuf::from("/home/me/settings/mic-settings")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn linux_falls_back_to_the_config_folder_in_home() {
        for variables in [
            with(&[("HOME", "/home/me")]),
            with(&[("HOME", "/home/me"), ("XDG_CONFIG_HOME", "")]),
        ] {
            assert_eq!(
                config_folder_with(variables).unwrap(),
                PathBuf::from("/home/me/.config/mic-settings")
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn a_missing_or_relative_variable_is_named() {
        let missing = with(&[]);
        assert_eq!(
            state_file_with(&missing),
            Err(MissingVariable("XDG_RUNTIME_DIR"))
        );
        assert_eq!(config_folder_with(&missing), Err(MissingVariable("HOME")));

        let relative = with(&[("XDG_RUNTIME_DIR", "run"), ("HOME", "me")]);
        assert_eq!(
            state_file_with(&relative),
            Err(MissingVariable("XDG_RUNTIME_DIR"))
        );
        assert_eq!(config_folder_with(&relative), Err(MissingVariable("HOME")));
    }
}
