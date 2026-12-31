use std::fs;
use std::io;
use std::path::Path;

use mic_settings_state::MicrophoneId;
use serde::{Deserialize, Serialize};

use crate::setup::error::Reason;
use crate::setup::plan;
use crate::setup::registry::{Data, Value};

/// A microphone as the registration remembers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Microphone {
    pub id: MicrophoneId,
    pub name: String,
}

/// The last thing an install began. It's written down before the step, not after.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Step {
    StateFile,
    Library,
    Class,
    Effect,
    Protection,
    TestStream,
    Finished,
}

/// One value in a key that isn't ours.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Saved {
    pub(super) written: Value,
    /// `None` when the value wasn't there.
    pub(super) before: Option<Data>,
}

/// The backup and the journal in one file, so neither can be there without the other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Record {
    pub(super) step: Step,
    pub(super) lowered_protection: bool,
    pub(super) microphone: Microphone,
    pub(super) saved: Vec<Saved>,
}

impl Record {
    pub(super) fn load(path: &Path) -> Option<Self> {
        // An unreadable one is as good as none, an uninstall then looks for our values itself.
        toml::from_str(&fs::read_to_string(path).ok()?).ok()
    }

    /// Would an uninstall touch nothing but what an install writes?
    pub(super) fn names_only_our_values(&self) -> bool {
        let Some(key) = plan::effects_key(&self.microphone.id.0) else {
            return false;
        };
        let mut ours = plan::effect_values(&key).to_vec();
        ours.push(plan::protection_value());

        self.saved.iter().all(|saved| ours.contains(&saved.written))
    }

    /// A crash leaves the old file, never half a new one.
    pub(super) fn save(&self, path: &Path) -> Result<(), Reason> {
        let failed = |source| Reason::Backup {
            action: format!("writing the backup {}", path.display()),
            source,
        };
        let text = toml::to_string(self)
            .map_err(io::Error::other)
            .map_err(failed)?;
        let new_file = path.with_extension("new");

        fs::write(&new_file, text)
            .and_then(|()| fs::rename(&new_file, path))
            .map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_folder::TestFolder;

    #[test]
    fn a_record_survives_the_way_through_its_file() {
        let folder = TestFolder::new();
        let path = folder.path().join("install.toml");
        let record = Record {
            step: Step::Effect,
            lowered_protection: true,
            microphone: Microphone {
                id: MicrophoneId("{0.0.1.00000000}.{8a1d}".to_owned()),
                name: "Microphone (5- USB PnP)".to_owned(),
            },
            saved: vec![
                Saved { written: plan::protection_value(), before: None },
                Saved {
                    written: plan::protection_value(),
                    before: Some(Data::text("before")),
                },
            ],
        };

        record.save(&path).unwrap();
        assert_eq!(Record::load(&path), Some(record));
    }

    #[test]
    fn a_record_that_cannot_be_written_says_that_it_was_the_backup() {
        let folder = TestFolder::new();
        let path = folder.path().join("missing").join("install.toml");
        let record = Record {
            step: Step::StateFile,
            lowered_protection: false,
            microphone: Microphone {
                id: MicrophoneId("{a}".to_owned()),
                name: "Mic".to_owned(),
            },
            saved: Vec::new(),
        };

        let reason = record.save(&path).unwrap_err();
        assert!(matches!(reason, Reason::Backup { .. }), "{reason:?}");
    }

    #[test]
    fn a_missing_or_damaged_record_is_none() {
        let folder = TestFolder::new();
        let path = folder.path().join("install.toml");
        assert_eq!(Record::load(&path), None);

        fs::write(&path, "step = \"Finished\"").unwrap();
        assert_eq!(Record::load(&path), None);
    }
}
