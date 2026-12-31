use std::io::ErrorKind;
use std::path::Path;

use mic_settings_dsp::ChainParams;
use mic_settings_state::{Profile, Settings, TomlFileError};

use crate::setup::error::with_causes;

/// What a new state file is filled with.
#[derive(Debug, PartialEq)]
pub(super) struct SavedSound {
    pub(super) params: ChainParams,
    /// Names each file that could not be used, and says why.
    pub(super) left_out: Vec<String>,
}

impl SavedSound {
    /// A refused file costs only what is in it. Keep in sync with the window.
    pub(super) fn load(current_profile_file: &Path, settings_file: &Path) -> Self {
        let mut left_out = Vec::new();
        let profile = unless_unusable(Profile::load(current_profile_file), &mut left_out);
        let settings = unless_unusable(Settings::load(settings_file), &mut left_out);

        let mut params = ChainParams::default();
        profile.unwrap_or_else(Profile::k669).apply_to(&mut params);
        settings.unwrap_or_default().apply_to(&mut params);

        Self { params, left_out }
    }
}

fn unless_unusable<T>(loaded: Result<T, TomlFileError>, left_out: &mut Vec<String>) -> Option<T> {
    match loaded {
        Ok(saved) => Some(saved),
        // Nothing was ever saved there.
        Err(TomlFileError::Read { source, .. }) if source.kind() == ErrorKind::NotFound => None,
        Err(error) => {
            left_out.push(with_causes(&error).trim_end().to_owned());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::test_folder::TestFolder;

    #[test]
    fn a_refused_file_costs_only_what_is_in_it_and_is_named() {
        let sound = ChainParams { strength: 0.5, ..Default::default() };
        let switches = Settings { bypass: true, ..Default::default() };
        let both = ChainParams { bypass: true, ..sound };
        let only_switches = ChainParams { bypass: true, ..Default::default() };
        for (refused, params) in [
            (&[][..], both),
            (&["settings.toml"], sound),
            (&["current.toml"], only_switches),
            (&["current.toml", "settings.toml"], ChainParams::default()),
        ] {
            let folder = TestFolder::new();
            let [current, settings] =
                ["current.toml", "settings.toml"].map(|name| folder.path().join(name));
            Profile::new(&sound).unwrap().save(&current).unwrap();
            switches.save(&settings).unwrap();
            for name in refused {
                fs::write(folder.path().join(name), "volume = 11\n").unwrap();
            }

            let saved = SavedSound::load(&current, &settings);
            assert_eq!(saved.params, params);
            assert_eq!(saved.left_out.len(), refused.len());
            for (text, name) in saved.left_out.iter().zip(refused) {
                assert!(text.contains(name) && text.contains("volume"), "{text}");
            }
        }
    }

    #[test]
    fn a_file_that_was_never_saved_is_not_told() {
        let folder = TestFolder::new();
        let missing = folder.path().join("missing.toml");

        let saved = SavedSound::load(&missing, &missing);
        let expected = SavedSound {
            params: ChainParams::default(),
            left_out: Vec::new(),
        };
        assert_eq!(saved, expected);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_told_with_the_reason() {
        let folder = TestFolder::new();
        let missing = folder.path().join("missing.toml");

        let saved = SavedSound::load(folder.path(), &missing);
        let [text] = &saved.left_out[..] else {
            panic!("{:?}", saved.left_out);
        };
        assert!(text.contains(": "), "{text}");
        assert_eq!(saved.params, ChainParams::default());
    }
}
