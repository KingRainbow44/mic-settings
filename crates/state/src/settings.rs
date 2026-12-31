use std::path::Path;

use mic_settings_dsp::ChainParams;
use serde::{Deserialize, Serialize};

use crate::toml_file::{self, TomlFileError};

/// The name the system gives the microphone, not the one people see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MicrophoneId(pub String);

/// What isn't part of a sound: the content of `settings.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub bypass: bool,
    pub gpu_enabled: bool,
    /// Not in the file until a microphone is chosen.
    pub microphone_id: Option<MicrophoneId>,
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self, TomlFileError> {
        toml_file::load(path)
    }

    pub fn save(&self, path: &Path) -> Result<(), TomlFileError> {
        toml_file::save(path, self)
    }

    /// Sets `bypass` and `gpu_enabled` and leaves the sound alone.
    pub fn apply_to(&self, params: &mut ChainParams) {
        params.bypass = self.bypass;
        params.gpu_enabled = self.gpu_enabled;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_folder::TestFolder;

    const SETTINGS: &str = "\
bypass = true
gpu_enabled = true
microphone_id = \"{0.0.1.00000000}.{8a1d}\"
";

    fn settings() -> Settings {
        Settings {
            bypass: true,
            gpu_enabled: true,
            microphone_id: Some(MicrophoneId("{0.0.1.00000000}.{8a1d}".to_owned())),
        }
    }

    #[test]
    fn a_settings_file_has_the_fields_by_name_and_survives_the_round_trip() {
        let folder = TestFolder::new();
        let path = folder.path().join("new").join("settings.toml");
        settings().save(&path).unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), SETTINGS);
        assert_eq!(Settings::load(&path).unwrap(), settings());
    }

    #[test]
    fn a_microphone_that_was_never_chosen_is_not_in_the_file() {
        let folder = TestFolder::new();
        let path = folder.path().join("settings.toml");
        Settings::default().save(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "bypass = false\ngpu_enabled = false\n");
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
    }

    #[test]
    fn a_file_that_cannot_be_replaced_leaves_no_new_one_behind() {
        let folder = TestFolder::new();
        let path = folder.path().join("settings.toml");
        std::fs::create_dir(&path).unwrap();

        let error = settings().save(&path).unwrap_err();
        assert!(matches!(error, TomlFileError::Write { .. }), "{error:?}");
        assert!(!path.with_extension("new").exists());
    }

    #[test]
    fn an_unknown_a_missing_or_a_mistyped_field_is_refused_by_name() {
        let folder = TestFolder::new();
        let path = folder.path().join("settings.toml");
        for (field, text) in [
            ("strength", format!("strength = 1.0\n{SETTINGS}")),
            ("bypass", SETTINGS.replace("bypass = true\n", "")),
            (
                "gpu_enabled",
                SETTINGS.replace("gpu_enabled = true", "gpu_enabled = 1"),
            ),
        ] {
            std::fs::write(&path, text).unwrap();
            let error = Settings::load(&path).unwrap_err();
            assert!(matches!(error, TomlFileError::Refused { .. }), "{error:?}");
            assert!(error.to_string().contains(field), "{field}: {error}");
        }
    }

    #[test]
    fn the_switches_are_set_and_the_sound_stays() {
        let sound = ChainParams { strength: 0.25, ..Default::default() };
        let mut params = sound;
        settings().apply_to(&mut params);

        let expected = ChainParams { bypass: true, gpu_enabled: true, ..sound };
        assert_eq!(params, expected);
    }
}
