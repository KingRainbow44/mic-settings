use std::path::Path;

use mic_settings_dsp::{ChainParams, CompressorParams, EQ_BANDS, EqBand, ParamError};
use serde::{Deserialize, Serialize};

use crate::toml_file::{self, TomlFileError};

/// A checked set of parameters without `bypass` and `gpu_enabled`, those aren't part of a sound.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ProfileFields", into = "ProfileFields")]
pub struct Profile(ChainParams);

impl Profile {
    pub fn new(params: &ChainParams) -> Result<Self, ParamError> {
        params.check()?;

        Ok(Self(ChainParams {
            bypass: false,
            gpu_enabled: false,
            ..*params
        }))
    }

    /// The built-in default. Plain chain defaults until the owner tunes the K669 by ear.
    pub fn k669() -> Self {
        Self(ChainParams::default())
    }

    /// Leaves `bypass` and `gpu_enabled` as they are.
    pub fn apply_to(&self, params: &mut ChainParams) {
        *params = ChainParams {
            bypass: params.bypass,
            gpu_enabled: params.gpu_enabled,
            ..self.0
        };
    }

    /// Loads a user profile or `current.toml`.
    pub fn load(path: &Path) -> Result<Self, TomlFileError> {
        toml_file::load(path)
    }

    pub fn save(&self, path: &Path) -> Result<(), TomlFileError> {
        toml_file::save(path, self)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileFields {
    remove_keyboard: bool,
    remove_mouse: bool,
    remove_hiss: bool,
    strength: f32,
    highpass_enabled: bool,
    highpass_hz: f32,
    eq_enabled: bool,
    compressor_enabled: bool,
    limiter_ceiling_db: f32,
    output_gain_db: f32,
    compressor: CompressorFields,
    eq: [EqFields; EQ_BANDS],
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EqFields {
    frequency_hz: f32,
    gain_db: f32,
    q: f32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompressorFields {
    threshold_db: f32,
    ratio: f32,
    attack_ms: f32,
    release_ms: f32,
    makeup_db: f32,
}

impl From<Profile> for ProfileFields {
    fn from(profile: Profile) -> Self {
        let ChainParams {
            bypass: _,
            remove_keyboard,
            remove_mouse,
            remove_hiss,
            strength,
            highpass_enabled,
            highpass_hz,
            eq_enabled,
            eq,
            compressor_enabled,
            compressor,
            limiter_ceiling_db,
            output_gain_db,
            gpu_enabled: _,
        } = profile.0;

        Self {
            remove_keyboard,
            remove_mouse,
            remove_hiss,
            strength,
            highpass_enabled,
            highpass_hz,
            eq_enabled,
            compressor_enabled,
            limiter_ceiling_db,
            output_gain_db,
            compressor: CompressorFields {
                threshold_db: compressor.threshold_db,
                ratio: compressor.ratio,
                attack_ms: compressor.attack_ms,
                release_ms: compressor.release_ms,
                makeup_db: compressor.makeup_db,
            },
            eq: eq.map(|band| EqFields {
                frequency_hz: band.frequency_hz,
                gain_db: band.gain_db,
                q: band.q,
            }),
        }
    }
}

impl TryFrom<ProfileFields> for Profile {
    type Error = ParamError;

    fn try_from(fields: ProfileFields) -> Result<Self, ParamError> {
        let ProfileFields { compressor, eq, .. } = fields;

        Self::new(&ChainParams {
            bypass: false,
            remove_keyboard: fields.remove_keyboard,
            remove_mouse: fields.remove_mouse,
            remove_hiss: fields.remove_hiss,
            strength: fields.strength,
            highpass_enabled: fields.highpass_enabled,
            highpass_hz: fields.highpass_hz,
            eq_enabled: fields.eq_enabled,
            eq: eq.map(|band| EqBand {
                frequency_hz: band.frequency_hz,
                gain_db: band.gain_db,
                q: band.q,
            }),
            compressor_enabled: fields.compressor_enabled,
            compressor: CompressorParams {
                threshold_db: compressor.threshold_db,
                ratio: compressor.ratio,
                attack_ms: compressor.attack_ms,
                release_ms: compressor.release_ms,
                makeup_db: compressor.makeup_db,
            },
            limiter_ceiling_db: fields.limiter_ceiling_db,
            output_gain_db: fields.output_gain_db,
            gpu_enabled: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use super::*;
    use crate::test_folder::TestFolder;

    const PROFILE: &str = "\
remove_keyboard = false
remove_mouse = true
remove_hiss = true
strength = 0.7
highpass_enabled = false
highpass_hz = 95.5
eq_enabled = true
compressor_enabled = true
limiter_ceiling_db = -3.0
output_gain_db = 2.5

[compressor]
threshold_db = -20.0
ratio = 4.0
attack_ms = 6.0
release_ms = 130.0
makeup_db = 1.0

[[eq]]
frequency_hz = 110.0
gain_db = -1.0
q = 0.8

[[eq]]
frequency_hz = 410.0
gain_db = -2.0
q = 0.9

[[eq]]
frequency_hz = 3100.0
gain_db = 3.0
q = 1.1

[[eq]]
frequency_hz = 9000.0
gain_db = 4.0
q = 1.2
";

    fn profile_params() -> ChainParams {
        let band = |frequency_hz, gain_db, q| EqBand { frequency_hz, gain_db, q };

        ChainParams {
            bypass: false,
            remove_keyboard: false,
            remove_mouse: true,
            remove_hiss: true,
            strength: 0.7,
            highpass_enabled: false,
            highpass_hz: 95.5,
            eq_enabled: true,
            eq: [
                band(110.0, -1.0, 0.8),
                band(410.0, -2.0, 0.9),
                band(3_100.0, 3.0, 1.1),
                band(9_000.0, 4.0, 1.2),
            ],
            compressor_enabled: true,
            compressor: CompressorParams {
                threshold_db: -20.0,
                ratio: 4.0,
                attack_ms: 6.0,
                release_ms: 130.0,
                makeup_db: 1.0,
            },
            limiter_ceiling_db: -3.0,
            output_gain_db: 2.5,
            gpu_enabled: false,
        }
    }

    fn refusal(text: &str) -> String {
        let folder = TestFolder::new();
        let path = folder.path().join("bad.toml");
        std::fs::write(&path, text).unwrap();

        match Profile::load(&path) {
            Err(error @ TomlFileError::Refused { .. }) => error.to_string(),
            other => panic!("{text}\ngave {other:?}"),
        }
    }

    #[test]
    fn a_profile_file_has_the_fields_by_name_and_survives_the_round_trip() {
        let folder = TestFolder::new();
        let path = folder.path().join("profiles").join("mine.toml");
        let profile = Profile::new(&profile_params()).unwrap();
        profile.save(&path).unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), PROFILE);
        assert_eq!(Profile::load(&path).unwrap(), profile);
    }

    #[test]
    fn saving_again_replaces_the_file_and_leaves_nothing_else() {
        let folder = TestFolder::new();
        let path = folder.path().join("current.toml");
        Profile::new(&profile_params())
            .unwrap()
            .save(&path)
            .unwrap();
        Profile::k669().save(&path).unwrap();

        assert_eq!(Profile::load(&path).unwrap(), Profile::k669());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_profile_leaves_bypass_and_the_gpu_switch_alone() {
        let mut params = ChainParams {
            bypass: true,
            gpu_enabled: true,
            ..Default::default()
        };
        let profile = Profile::new(&ChainParams { bypass: true, ..profile_params() }).unwrap();
        profile.apply_to(&mut params);

        let expected = ChainParams {
            bypass: true,
            gpu_enabled: true,
            ..profile_params()
        };
        assert_eq!(params, expected);
        assert_eq!(profile, Profile::new(&profile_params()).unwrap());
    }

    #[test]
    fn a_value_out_of_range_is_refused_by_name() {
        for (good, bad, field) in [
            ("strength = 0.7", "strength = 1.01", "strength"),
            ("strength = 0.7", "strength = nan", "strength"),
            ("ratio = 4.0", "ratio = 1e300", "compressor.ratio"),
            ("gain_db = 3.0", "gain_db = 18.5", "eq[2].gain_db"),
        ] {
            let message = refusal(&PROFILE.replace(good, bad));
            assert!(message.contains(field), "{bad}: {message}");
        }

        let bad = ChainParams { strength: -0.1, ..Default::default() };
        assert!(Profile::new(&bad).is_err());
    }

    #[test]
    fn an_unknown_a_missing_or_a_mistyped_field_is_refused_by_name() {
        for (field, text) in [
            ("bypass", format!("bypass = false\n{PROFILE}")),
            ("gpu_enabled", format!("gpu_enabled = true\n{PROFILE}")),
            (
                "knee_db",
                PROFILE.replace("[compressor]", "[compressor]\nknee_db = 1.0"),
            ),
            ("slope", PROFILE.replace("q = 1.1", "q = 1.1\nslope = 2.0")),
            ("strength", PROFILE.replace("strength = 0.7\n", "")),
            (
                "remove_hiss",
                PROFILE.replace("remove_hiss = true", "remove_hiss = 1"),
            ),
            ("eq", PROFILE.split("[[eq]]").next().unwrap().to_owned()),
        ] {
            let message = refusal(&text);
            assert!(message.contains(field), "{field}: {message}");
        }
    }

    #[test]
    fn a_missing_profile_says_so() {
        let folder = TestFolder::new();
        let error = Profile::load(&folder.path().join("none.toml")).unwrap_err();
        let TomlFileError::Read { source, .. } = error else {
            panic!("expected a read error, got {error:?}");
        };

        assert_eq!(source.kind(), ErrorKind::NotFound);
    }
}
