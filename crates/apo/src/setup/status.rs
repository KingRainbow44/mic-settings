use std::fs;
use std::path::Path;

use mic_settings_state::MicrophoneId;

use crate::setup::error::Reason;
use crate::setup::microphones::{self, Found};
use crate::setup::place::Place;
use crate::setup::record::{Microphone, Record, Step};
use crate::setup::services;

/// What an install left on this PC, as it's now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub installation: Installation,
    /// Did we set `DisableProtectedAudioDG`, for the whole PC?
    pub lowered_protection: bool,
    pub library: Library,
    /// An install that was killed can leave the audio services stopped.
    pub is_audio_down: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installation {
    NotInstalled,
    Installed(Microphone),
    /// An update of Windows or of the driver wiped us, a repair brings us back.
    Wiped(Microphone),
    /// The microphone sits on another USB port now, a repair follows it.
    Moved {
        from: Microphone,
        to: Microphone,
    },
    /// An install died halfway, a repair or an uninstall cleans up.
    Unfinished(Microphone),
}

/// The DLL that the audio engine loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Library {
    Missing,
    SameAsBuild,
    OtherThanBuild,
    /// There is no DLL beside the program to compare it with.
    NothingToCompare,
}

/// What was read from this PC, so the judgement needs nothing else.
struct Facts {
    record: Option<Record>,
    /// Those with our class. It does nothing on one that isn't in `complete_on` too.
    registered_on: Vec<String>,
    complete_on: Vec<String>,
    is_class_registered: bool,
    library: Library,
    /// Empty when the audio service doesn't answer.
    microphones: Vec<Found>,
    is_audio_down: bool,
}

pub(super) fn read(place: &Place, source_library: &Path) -> Result<Status, Reason> {
    let facts = Facts {
        record: place.record(),
        registered_on: place.registered_on()?,
        complete_on: place.complete_on()?,
        is_class_registered: place.is_class_registered()?,
        library: compare(&place.library, source_library),
        // Without the audio service we still know the rest.
        microphones: microphones::list().unwrap_or_default(),
        // Any other reason means that Windows didn't tell, and then we claim nothing.
        is_audio_down: matches!(services::check_running(), Err(Reason::ServiceStuck(..))),
    };

    Ok(judge(facts))
}

fn compare(installed: &Path, built: &Path) -> Library {
    match (fs::read(installed), fs::read(built)) {
        (Err(_), _) => Library::Missing,
        (Ok(_), Err(_)) => Library::NothingToCompare,
        (Ok(installed), Ok(built)) if installed == built => Library::SameAsBuild,
        _ => Library::OtherThanBuild,
    }
}

fn judge(facts: Facts) -> Status {
    let lowered_protection = facts
        .record
        .as_ref()
        .is_some_and(|record| record.lowered_protection);

    Status {
        installation: installation(&facts),
        lowered_protection,
        library: facts.library,
        is_audio_down: facts.is_audio_down,
    }
}

fn installation(facts: &Facts) -> Installation {
    let microphone = match (&facts.record, &facts.registered_on[..]) {
        (Some(record), _) if record.step != Step::Finished => {
            return Installation::Unfinished(record.microphone.clone());
        }
        (Some(record), _) => record.microphone.clone(),
        (None, [id, ..]) => known_by(id, &facts.microphones),
        (None, []) => return Installation::NotInstalled,
    };

    if let Some(found) = microphones::find_again(&facts.microphones, &microphone)
        && found.microphone.id != microphone.id
    {
        let to = found.microphone.clone();
        return Installation::Moved { from: microphone, to };
    }

    let has_effect = facts.complete_on.contains(&microphone.id.0);
    if has_effect && facts.is_class_registered && facts.library != Library::Missing {
        Installation::Installed(microphone)
    } else {
        Installation::Wiped(microphone)
    }
}

fn known_by(id: &str, microphones: &[Found]) -> Microphone {
    let found = microphones.iter().find(|found| found.microphone.id.0 == id);
    found.map_or_else(
        || Microphone {
            id: MicrophoneId(id.to_owned()),
            name: id.to_owned(),
        },
        |found| found.microphone.clone(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::microphones::Presence;
    use crate::setup::microphones::tests::found;

    fn installed() -> Facts {
        let microphone = found("a", "Microphone (USB PnP)", Presence::Active);
        let record = Record {
            step: Step::Finished,
            lowered_protection: false,
            microphone: microphone.microphone.clone(),
            saved: Vec::new(),
        };

        Facts {
            record: Some(record),
            registered_on: vec!["a".to_owned()],
            complete_on: vec!["a".to_owned()],
            is_class_registered: true,
            library: Library::SameAsBuild,
            microphones: vec![microphone],
            is_audio_down: false,
        }
    }

    fn microphone() -> Microphone {
        installed().microphones.remove(0).microphone
    }

    #[test]
    fn a_finished_install_is_installed_with_and_without_its_backup() {
        let status = judge(installed());
        assert_eq!(status.installation, Installation::Installed(microphone()));
        assert!(!status.lowered_protection);

        let without_backup = Facts { record: None, ..installed() };
        let expected = Installation::Installed(microphone());
        assert_eq!(judge(without_backup).installation, expected);
    }

    #[test]
    fn nothing_anywhere_is_not_installed() {
        let nothing = Facts {
            record: None,
            registered_on: Vec::new(),
            complete_on: Vec::new(),
            is_class_registered: false,
            library: Library::Missing,
            ..installed()
        };

        assert_eq!(judge(nothing).installation, Installation::NotInstalled);
    }

    #[test]
    fn a_registration_that_lost_any_part_is_wiped() {
        let wiped = Installation::Wiped(microphone());
        for facts in [
            Facts {
                registered_on: Vec::new(),
                complete_on: Vec::new(),
                ..installed()
            },
            Facts { complete_on: Vec::new(), ..installed() },
            Facts {
                record: None,
                complete_on: Vec::new(),
                ..installed()
            },
            Facts { is_class_registered: false, ..installed() },
            Facts { library: Library::Missing, ..installed() },
            Facts {
                record: None,
                is_class_registered: false,
                ..installed()
            },
        ] {
            assert_eq!(judge(facts).installation, wiped);
        }
    }

    #[test]
    fn a_microphone_on_another_port_has_moved() {
        let old = found("a", "Microphone (USB PnP)", Presence::Absent);
        let new = found("b", "Microphone (2- USB PnP)", Presence::Active);
        let to = new.microphone.clone();
        let facts = Facts { microphones: vec![old, new], ..installed() };

        let moved = Installation::Moved { from: microphone(), to };
        assert_eq!(judge(facts).installation, moved);
    }

    #[test]
    fn a_silent_audio_service_does_not_hide_an_install() {
        let facts = Facts { microphones: Vec::new(), ..installed() };

        let expected = Installation::Installed(microphone());
        assert_eq!(judge(facts).installation, expected);
    }

    #[test]
    fn an_install_that_died_is_unfinished_at_every_step() {
        for step in [
            Step::StateFile,
            Step::Library,
            Step::Class,
            Step::Effect,
            Step::Protection,
            Step::TestStream,
        ] {
            let mut facts = installed();
            facts.record.as_mut().unwrap().step = step;
            let unfinished = Installation::Unfinished(microphone());
            assert_eq!(judge(facts).installation, unfinished, "{step:?}");
        }
    }

    #[test]
    fn a_lowered_protection_is_told() {
        let mut facts = installed();
        facts.record.as_mut().unwrap().lowered_protection = true;

        assert!(judge(facts).lowered_protection);
    }

    #[test]
    fn stopped_audio_services_are_told_also_when_nothing_was_installed_yet() {
        assert!(!judge(installed()).is_audio_down);

        let killed_early = Facts {
            record: None,
            registered_on: Vec::new(),
            complete_on: Vec::new(),
            microphones: Vec::new(),
            is_audio_down: true,
            ..installed()
        };
        let status = judge(killed_early);
        assert_eq!(status.installation, Installation::NotInstalled);
        assert!(status.is_audio_down);
    }

    #[test]
    fn the_library_is_compared_by_its_content() {
        let folder = crate::test_folder::TestFolder::new();
        let (installed, built) = (folder.path().join("a"), folder.path().join("b"));
        assert_eq!(compare(&installed, &built), Library::Missing);
        fs::write(&installed, "one").unwrap();
        assert_eq!(compare(&installed, &built), Library::NothingToCompare);
        fs::write(&built, "two").unwrap();
        assert_eq!(compare(&installed, &built), Library::OtherThanBuild);
        fs::write(&built, "one").unwrap();
        assert_eq!(compare(&installed, &built), Library::SameAsBuild);
    }
}
