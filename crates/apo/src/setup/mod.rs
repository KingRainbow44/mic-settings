//! Puts the sound chain on a microphone, takes it off again and tells how that stands.

mod access;
mod audio_engine;
mod error;
mod microphones;
mod place;
mod plan;
mod record;
mod registry;
mod saved_sound;
mod services;
mod status;
mod test_stream;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use mic_settings_state::{MicrophoneId, StateWriter, current_profile_file, settings_file};

pub use error::{Reason, SetupError};
pub use record::Microphone;
pub use status::{Installation, Library, Status};

use crate::setup::audio_engine::Loaded;
use crate::setup::error::failed;
use crate::setup::microphones::{Found, Presence};
use crate::setup::place::{Job, LIBRARY_NAME, Leftover, Place, switch_off_in};
use crate::setup::record::{Record, Step};
use crate::setup::saved_sound::SavedSound;
use crate::setup::services::StoppedAudio;
use crate::setup::test_stream::{Sound, TestStream};

const SETTLING: Duration = Duration::from_secs(5);

/// What a finished install or repair did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub microphone: Microphone,
    /// Windows refused the DLL at first, so the audio engine now runs without protection.
    pub lowered_protection: bool,
    /// Other services that we stopped with the audio ones, and that didn't start again.
    pub stopped_services: Vec<String>,
    /// The saved files that could not be used, each with what is wrong with it.
    pub left_out_files: Vec<String>,
    /// What went wrong with the file for the GPU. The CPU does the work without it.
    pub gpu_file_error: Option<String>,
    /// Did the test stream carry nothing but zeros? A muted microphone does that too.
    pub is_silent: bool,
}

/// What a finished uninstall did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uninstalled {
    pub removal: Removal,
    /// Why "Use the GPU" is still on in the saved settings. The state file wins over them.
    pub settings_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    Removed,
    /// `DisableProtectedAudioDG` is still 1, and no backup says that we did it.
    RemovedButUnprotected,
    NothingWasThere,
}

/// Reads how things stand. Needs no administrator rights.
pub fn status() -> Result<Status, SetupError> {
    let place = Place::on_this_pc().map_err(SetupError::NotStarted)?;
    let library = library_beside_the_program().map_err(SetupError::NotStarted)?;

    status::read(&place, &library).map_err(SetupError::NotStarted)
}

/// Is the sound chain on this microphone? Needs no administrator rights.
pub fn is_installed_on(microphone: &MicrophoneId) -> Result<bool, SetupError> {
    Place::on_this_pc()
        .and_then(|place| place.is_registered_on(&microphone.0))
        .map_err(SetupError::NotStarted)
}

/// Starts audio services that an install left down when it died. Were there any?
pub fn recover_audio() -> Result<bool, SetupError> {
    check_elevated()?;
    let place = Place::on_this_pc().map_err(SetupError::NotStarted)?;
    let _turn = take_turn(&place)?;

    start_stopped_services(&place)
}

/// Puts the sound chain on this microphone, and takes it off any other. Sound stops for a moment.
pub fn install(microphone: &MicrophoneId) -> Result<Installed, SetupError> {
    check_elevated()?;
    let place = Place::on_this_pc().map_err(SetupError::NotStarted)?;
    let _turn = take_turn(&place)?;
    let library = library_beside_the_program().map_err(SetupError::NotStarted)?;
    start_stopped_services(&place)?;
    let target = find_by_id(microphone).map_err(SetupError::NotStarted)?;

    install_on(&place, &target, &library, try_microphone)
}

/// Registers us again, wherever the microphone is now, and mends the DLL and the state file.
pub fn repair() -> Result<Installed, SetupError> {
    check_elevated()?;
    let place = Place::on_this_pc().map_err(SetupError::NotStarted)?;
    let _turn = take_turn(&place)?;
    let library = library_beside_the_program().map_err(SetupError::NotStarted)?;
    start_stopped_services(&place)?;
    let status = status::read(&place, &library).map_err(SetupError::NotStarted)?;
    let microphone = match status.installation {
        Installation::NotInstalled => {
            return Err(SetupError::NotStarted(Reason::NothingToRepair));
        }
        Installation::Installed(microphone)
        | Installation::Wiped(microphone)
        | Installation::Unfinished(microphone)
        // Where it moved to is asked again below, once Windows lists every microphone.
        | Installation::Moved { from: microphone, .. } => microphone,
    };

    let target = find_again(&microphone).map_err(SetupError::NotStarted)?;

    install_on(&place, &target, &library, try_microphone)
}

/// Takes everything back, keeps the settings and turns the GPU off. Needs no window and no files.
pub fn uninstall() -> Result<Uninstalled, SetupError> {
    check_elevated()?;
    let place = Place::on_this_pc().map_err(SetupError::NotStarted)?;
    // Order matters: a planted backup goes with this, and a running install isn't done yet.
    let _turn = take_turn(&place)?;
    let is_clean = place.is_clean().map_err(SetupError::NotStarted)?;
    let (mut leftovers, settings_error) = free_gpu(&place, &settings_file().unwrap_or_default());
    if is_clean {
        start_stopped_services(&place)?;
        end_removal(&place, leftovers, Ok(()))?;
        return Ok(Uninstalled { removal: Removal::NothingWasThere, settings_error });
    }

    let (audio, stuck) = stop_to_remove(&place);
    leftovers.extend(place.take_away());
    end_removal(&place, leftovers, start_again(&place, audio))
        .map_err(|error| add_stuck(&place, error, stuck))?;

    Ok(Uninstalled {
        removal: how_it_was_removed(&place)?,
        settings_error,
    })
}

/// Returns what is left, and what went wrong with the settings, as that is no failed uninstall.
fn free_gpu(place: &Place, settings_file: &Path) -> (Vec<Leftover>, Option<String>) {
    let settings_error = switch_off_in(settings_file).err();
    // Order matters: with the switch off a helper of another copy ends by itself.
    let mut left = Vec::from_iter(place.switch_gpu_off());
    // The helper is this program too, started by its window.
    match std::env::current_exe().map_err(failed("finding this program")) {
        Ok(program) => left.extend(place.end_helper(&program)),
        Err(reason) => left.push(Leftover { what: "the GPU helper".to_owned(), reason }),
    }

    (left, settings_error.map(|reason| reason.to_string()))
}

/// The backup would have put the protection back, but it may be lost or damaged.
fn how_it_was_removed(place: &Place) -> Result<Removal, SetupError> {
    match place.is_unprotected() {
        Ok(false) => Ok(Removal::Removed),
        Ok(true) => Ok(Removal::RemovedButUnprotected),
        Err(reason) => {
            let left = vec!["maybe the registry value DisableProtectedAudioDG".to_owned()];
            Err(SetupError::ChangesLeft { reason, left })
        }
    }
}

fn check_elevated() -> Result<(), SetupError> {
    let is_elevated = access::is_elevated().map_err(SetupError::NotStarted)?;
    is_elevated
        .then_some(())
        .ok_or(SetupError::PermissionRefused)
}

/// A run that died may have left services stopped, and without them no microphone is listed.
fn start_stopped_services(place: &Place) -> Result<bool, SetupError> {
    if place.stopped_services().is_empty() && services::check_running().is_ok() {
        return Ok(false);
    }
    start_noted(place)
        .map_err(|reason| SetupError::AudioServiceNotRunning { reason, left: Vec::new() })?;

    Ok(true)
}

fn stop_audio(place: &Place) -> Result<StoppedAudio, Reason> {
    StoppedAudio::stop(|names| place.note_stopped(names))
}

fn start_audio(place: &Place, audio: StoppedAudio) -> Result<(), Reason> {
    let refused = audio.start(place.stopped_services())?;

    place.keep_stopped(&refused)
}

fn start_noted(place: &Place) -> Result<(), Reason> {
    let refused = services::start(&place.stopped_services())?;

    place.keep_stopped(&refused)
}

fn start_again(place: &Place, audio: Option<StoppedAudio>) -> Result<(), Reason> {
    match audio {
        Some(audio) => start_audio(place, audio),
        // The stop failed, but all that counts in the end is that they run.
        None => start_noted(place),
    }
}

/// Nobody else installs or uninstalls while the result lives.
fn take_turn(place: &Place) -> Result<File, SetupError> {
    place
        .prepare_folders()
        .and_then(|()| place.take_turn())
        .map_err(SetupError::NotStarted)
}

fn library_beside_the_program() -> Result<PathBuf, Reason> {
    let program = std::env::current_exe().map_err(failed("finding this program"))?;

    Ok(program.with_file_name(LIBRARY_NAME))
}

fn list_microphones() -> Result<Vec<Found>, Reason> {
    microphones::list().map_err(failed("listing the microphones"))
}

fn find_by_id(id: &MicrophoneId) -> Result<Found, Reason> {
    let find = |all: &[Found]| all.iter().find(|found| found.microphone.id == *id).cloned();

    find_present(find)?.ok_or_else(|| Reason::UnknownMicrophone(id.0.clone()))
}

fn find_again(microphone: &Microphone) -> Result<Found, Reason> {
    // Order matters: only one that stays away has moved, not one that Windows is still listing.
    let _ = find_by_id(&microphone.id);
    let found = microphones::find_again(&list_microphones()?, microphone).cloned();

    found.ok_or_else(|| Reason::NotActive(microphone.name.clone()))
}

/// Every microphone looks unplugged for a moment after the audio services started.
fn find_present(find: impl Fn(&[Found]) -> Option<Found>) -> Result<Option<Found>, Reason> {
    let mut found = None;
    services::wait_until(SETTLING, || {
        found = find(&list_microphones()?);
        Ok(found
            .as_ref()
            .is_some_and(|found| found.presence != Presence::Absent))
    })?;

    Ok(found)
}

/// What a test stream found out.
struct Trial {
    sound: Result<Sound, Reason>,
    loaded: Loaded,
}

fn try_microphone(microphone: &Microphone, place: &Place) -> Trial {
    let stream = TestStream::open(&microphone.id);
    let state = StateWriter::open(&place.state_file).ok();
    let count_frames = || Some(state.as_ref()?.read_report().frames_processed);
    let frames_before = count_frames();
    let sound = match &stream {
        Ok(stream) => stream.wait_for_sound(),
        Err(_) => Ok(Sound::OnlyZeros),
    };
    let error = stream.as_ref().err().or(sound.as_ref().err());
    // Order matters: the engine lets go of us soon after the stream ends.
    let loaded = judge(frames_before, count_frames(), error, || {
        audio_engine::look_for(&place.library)
    });

    Trial { sound: stream.map(drop).and(sound), loaded }
}

fn judge(
    frames_before: Option<u64>,
    frames_after: Option<u64>,
    stream_error: Option<&Reason>,
    look: impl FnOnce() -> Loaded,
) -> Loaded {
    // Only our DLL counts frames, and reading that takes no special right.
    if frames_after != frames_before {
        return Loaded::Yes;
    }
    // Windows loads effects only for a microphone that it can open.
    if stream_error.is_some_and(test_stream::is_out_of_reach) {
        return Loaded::Unknown;
    }

    look()
}

/// Lowers the protection only if Windows refused the DLL, and then tries again.
fn try_out(
    is_lowered: bool,
    try_microphone: impl Fn() -> Trial,
    lower_protection: impl FnOnce() -> Result<(), Reason>,
) -> Result<Sound, Reason> {
    let mut trial = try_microphone();
    if trial.loaded == Loaded::No && !is_lowered {
        lower_protection()?;
        trial = try_microphone();
    }

    match trial.loaded {
        Loaded::Yes => trial.sound,
        Loaded::No => trial.sound.and(Err(Reason::NotLoaded)),
        Loaded::Unknown => trial.sound.and(Err(Reason::CannotTell)),
    }
}

fn install_on(
    place: &Place,
    target: &Found,
    source_library: &Path,
    try_microphone: impl Fn(&Microphone, &Place) -> Trial,
) -> Result<Installed, SetupError> {
    let saved = check_before(place, target, source_library).map_err(SetupError::NotStarted)?;
    let microphone = &target.microphone;
    let job = Job { source_library, params: &saved.params };

    let audio = stop_audio(place).map_err(SetupError::NotStarted)?;
    let mut record = match put_in_place(place, microphone, &job) {
        Ok(record) => record,
        Err(reason) => return Err(roll_back(place, Some(audio), reason)),
    };
    // Order matters: the sound chain looks for the file when the audio services start.
    let gpu_file = place.make_gpu_file();
    if let Err(reason) = start_audio(place, audio) {
        return Err(roll_back(place, None, reason));
    }

    let tried = try_out(
        record.lowered_protection,
        || try_microphone(microphone, place),
        || {
            let audio = stop_audio(place)?;
            place.lower_protection(&mut record)?;
            start_audio(place, audio)
        },
    );
    let finished = tried.and_then(|sound| {
        place.run(Step::Finished, &mut record, &job)?;
        Ok(sound)
    });
    let sound = match finished {
        Ok(sound) => sound,
        Err(reason) => return Err(roll_back(place, None, reason)),
    };

    Ok(Installed {
        microphone: record.microphone,
        lowered_protection: record.lowered_protection,
        stopped_services: place.stopped_services(),
        left_out_files: saved.left_out,
        gpu_file_error: gpu_file.err().map(|reason| reason.to_string()),
        is_silent: sound == Sound::OnlyZeros,
    })
}

/// Everything that can go wrong before we change anything.
fn check_before(
    place: &Place,
    target: &Found,
    source_library: &Path,
) -> Result<SavedSound, Reason> {
    target.check()?;
    place.check_takes_effects(&target.microphone)?;
    if !source_library.is_file() {
        return Err(Reason::LibraryMissing(source_library.to_owned()));
    }
    let saved = SavedSound::load(&current_profile_file()?, &settings_file()?);
    // With us half installed the microphone may be silent, and that is what we came to mend.
    if place.is_clean()? {
        TestStream::open(&target.microphone.id)?.wait_for_sound()?;
    }

    Ok(saved)
}

/// The audio services are down for this, as the engine keeps an old DLL open.
fn put_in_place(place: &Place, microphone: &Microphone, job: &Job<'_>) -> Result<Record, Reason> {
    audio_engine::wait_until_gone()?;

    place.put_in_place(microphone, job)
}

fn roll_back(place: &Place, audio: Option<StoppedAudio>, reason: Reason) -> SetupError {
    let (audio, stuck) = match audio {
        Some(audio) => (Some(audio), None),
        None => stop_to_remove(place),
    };
    let error = rolled_back(take_back(place, || start_again(place, audio)), reason);

    add_stuck(place, error, stuck)
}

/// A failed install is told by its own reason, unless the end is worse.
fn rolled_back(taken_back: Result<(), SetupError>, reason: Reason) -> SetupError {
    match taken_back {
        Ok(()) => SetupError::RolledBack(reason),
        Err(SetupError::ChangesLeft { left, .. }) => SetupError::ChangesLeft { reason, left },
        Err(error) => error,
    }
}

/// Returns what didn't stop too. We go on: a working microphone is worth a DLL left over.
fn stop_to_remove(place: &Place) -> (Option<StoppedAudio>, Option<Reason>) {
    let (audio, stuck) = match stop_audio(place) {
        Ok(audio) => (Some(audio), None),
        Err(reason) => (None, Some(reason)),
    };
    // Without the wait the DLL may still be open, and then it's reported as left.
    let engine = audio_engine::wait_until_gone().err();

    (audio, stuck.or(engine))
}

/// Says what didn't stop, if our DLL is left over because of it.
fn add_stuck(place: &Place, error: SetupError, stuck: Option<Reason>) -> SetupError {
    let library = place.library.display().to_string();
    match (error, stuck) {
        (SetupError::ChangesLeft { reason, left }, Some(stuck)) if left.contains(&library) => {
            let (reason, stuck) = (Box::new(reason), Box::new(stuck));
            SetupError::ChangesLeft { reason: Reason::KeptOpen { reason, stuck }, left }
        }
        (error, _) => error,
    }
}

/// Takes away all we can, starts the audio services and says what went wrong with either.
fn take_back(
    place: &Place,
    start_audio: impl FnOnce() -> Result<(), Reason>,
) -> Result<(), SetupError> {
    let leftovers = place.take_away();

    end_removal(place, leftovers, start_audio())
}

fn end_removal(
    place: &Place,
    mut leftovers: Vec<Leftover>,
    started: Result<(), Reason>,
) -> Result<(), SetupError> {
    if started.is_ok() {
        let stopped = place.stopped_services().into_iter();
        leftovers.extend(stopped.map(|name| Leftover {
            what: format!("the stopped service {name}"),
            reason: Reason::ServiceStuck(name, "start"),
        }));
    }
    let left = leftovers.iter().map(|left| left.what.clone()).collect();

    match (started, leftovers.into_iter().next()) {
        (Err(reason), _) => Err(SetupError::AudioServiceNotRunning { reason, left }),
        (Ok(()), Some(Leftover { reason, .. })) => Err(SetupError::ChangesLeft { reason, left }),
        (Ok(()), None) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;

    use mic_settings_state::Settings;
    use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, ERROR_NOT_FOUND};
    use windows::Win32::Media::Audio::{AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED};
    use windows::core::{Error, HRESULT};

    use super::*;
    use crate::setup::access::tests::as_normal_user;
    use crate::setup::microphones::tests::found;
    use crate::setup::place::tests::{FIRST, Pc, set_read_only};

    /// The microphone's ID, so nobody runs this on the wrong one.
    const MICROPHONE_VARIABLE: &str = "MIC_SETTINGS_TEST_MICROPHONE";
    const LIBRARY_VARIABLE: &str = "MIC_SETTINGS_TEST_LIBRARY";

    #[test]
    fn a_microphone_without_a_place_for_effects_is_refused_before_any_change() {
        let pc = Pc::new();
        let target = found(FIRST, "Microphone", Presence::Active);
        let missing = Path::new("missing.dll");
        let reason = check_before(&pc.place, &target, missing).unwrap_err();
        assert!(matches!(reason, Reason::LibraryMissing(_)), "{reason}");

        let key = plan::effects_key(FIRST).unwrap();
        pc.place.registry.delete_tree(&key).unwrap();
        let reason = check_before(&pc.place, &target, missing).unwrap_err();
        assert!(matches!(reason, Reason::TakesNoEffects(_)), "{reason}");
    }

    #[test]
    fn a_normal_user_is_refused_whoever_runs_the_test() {
        as_normal_user(|| {
            assert!(matches!(
                check_elevated(),
                Err(SetupError::PermissionRefused)
            ));
        });
    }

    fn stuck() -> Result<(), Reason> {
        Err(Reason::ServiceStuck("Audiosrv".to_owned(), "start"))
    }

    #[test]
    fn a_failed_install_is_taken_back_before_the_audio_services_start() {
        let pc = Pc::new();
        let before = pc.snapshot();
        pc.install(FIRST);
        let taken_back = take_back(&pc.place, || {
            assert_eq!(pc.snapshot(), before);
            Ok(())
        });

        let error = rolled_back(taken_back, Reason::NoSound);
        assert!(matches!(error, SetupError::RolledBack(Reason::NoSound)));
        assert!(pc.place.is_clean().unwrap());
    }

    #[test]
    fn audio_services_that_stay_down_are_told_whatever_else_is_left() {
        use std::os::windows::fs::OpenOptionsExt;

        let pc = Pc::new();
        pc.install(FIRST);
        let mut only_reading = fs::OpenOptions::new();
        only_reading.read(true).share_mode(1);
        let open = only_reading.open(&pc.place.library).unwrap();
        let library = pc.place.library.display().to_string();
        let left = rolled_back(take_back(&pc.place, || Ok(())), Reason::NoSound);
        let SetupError::ChangesLeft { reason: Reason::NoSound, left } = left else {
            panic!("{left}");
        };
        assert_eq!(left, [library.as_str()]);

        let down = rolled_back(take_back(&pc.place, stuck), Reason::NoSound);
        let SetupError::AudioServiceNotRunning { left, .. } = down else {
            panic!("{down}");
        };
        assert_eq!(left, [library]);

        drop(open);
        let down = take_back(&pc.place, stuck).unwrap_err();
        let SetupError::AudioServiceNotRunning { left, .. } = down else {
            panic!("{down}");
        };
        assert!(left.is_empty());
    }

    #[test]
    fn a_service_that_did_not_stop_is_told_only_with_the_library_that_it_kept_open() {
        use std::os::windows::fs::OpenOptionsExt;

        let pc = Pc::new();
        pc.install(FIRST);
        let end = |started: Result<(), Reason>, stuck| {
            let error = take_back(&pc.place, || started).unwrap_err();
            add_stuck(&pc.place, error, stuck)
        };
        let not_stopped = || Reason::ServiceStuck("Audiosrv".to_owned(), "stop");
        let mut only_reading = fs::OpenOptions::new();
        only_reading.read(true).share_mode(1);
        let open = only_reading.open(&pc.place.library).unwrap();

        let without = end(Ok(()), None).to_string();
        let (reason, left) = without.split_once(". This is still in place").unwrap();
        assert_eq!(
            end(Ok(()), Some(not_stopped())).to_string(),
            format!(
                "{reason}, and {}. This is still in place{left}",
                not_stopped()
            )
        );
        let down = end(stuck(), None).to_string();
        assert_eq!(end(stuck(), Some(not_stopped())).to_string(), down);

        drop(open);
        pc.place.keep_stopped(&["midisrv".to_owned()]).unwrap();
        let other = end(Ok(()), None).to_string();
        assert_eq!(end(Ok(()), Some(not_stopped())).to_string(), other);
    }

    #[test]
    fn a_service_that_did_not_start_again_is_told_after_a_removal() {
        let pc = Pc::new();
        pc.install(FIRST);
        let start_audio = || pc.place.keep_stopped(&["midisrv".to_owned()]);
        let ending = take_back(&pc.place, start_audio);

        let Err(SetupError::ChangesLeft { left, .. }) = ending else {
            panic!("{ending:?}");
        };
        assert_eq!(left, ["the stopped service midisrv"]);
        assert!(pc.place.is_clean().unwrap());
    }

    #[test]
    fn a_protection_that_stays_off_after_the_backup_was_lost_is_told() {
        for (damage, expected) in [
            (None, Removal::Removed),
            (Some(""), Removal::RemovedButUnprotected),
            (Some("step = \"Fin"), Removal::RemovedButUnprotected),
        ] {
            let pc = Pc::new();
            let mut record = pc.install(FIRST);
            pc.place.lower_protection(&mut record).unwrap();
            if let Some(text) = damage {
                fs::write(pc.place.record_file(), text).unwrap();
            }

            take_back(&pc.place, || Ok(())).unwrap();
            assert_eq!(how_it_was_removed(&pc.place).unwrap(), expected);
        }
    }

    #[test]
    fn settings_that_cannot_be_written_do_not_make_a_complete_uninstall_fail() {
        let pc = Pc::new();
        pc.install(FIRST);
        let settings_file = pc.place.state_file.with_file_name("settings.toml");
        let saved = Settings { gpu_enabled: true, ..Default::default() };
        saved.save(&settings_file).unwrap();
        set_read_only(&settings_file, true);

        for _ in 0..2 {
            let (mut left, settings_error) = free_gpu(&pc.place, &settings_file);
            left.extend(pc.place.take_away());
            end_removal(&pc.place, left, Ok(())).unwrap();
            assert!(settings_error.unwrap().contains("settings.toml"));
        }

        set_read_only(&settings_file, false);
        assert_eq!(free_gpu(&pc.place, &settings_file).1, None);
    }

    /// Runs the trials in this order. Says how it ended and whether the protection was lowered.
    fn ending_of(is_lowered: bool, trials: Vec<Trial>) -> (Result<Sound, Reason>, bool) {
        let trials = RefCell::new(trials.into_iter());
        let mut was_lowered = false;
        let ending = try_out(
            is_lowered,
            || trials.borrow_mut().next().unwrap(),
            || {
                was_lowered = true;
                Ok(())
            },
        );
        assert!(trials.borrow_mut().next().is_none(), "too few trials");

        (ending, was_lowered)
    }

    fn trial(loaded: Loaded) -> Trial {
        Trial { sound: Ok(Sound::Heard), loaded }
    }

    #[test]
    fn the_protection_is_lowered_only_for_a_library_that_windows_refused() {
        let (ending, was_lowered) = ending_of(false, vec![trial(Loaded::Yes)]);
        assert!(matches!(ending, Ok(Sound::Heard)) && !was_lowered);

        let refused_once = vec![trial(Loaded::No), trial(Loaded::Yes)];
        let (ending, was_lowered) = ending_of(false, refused_once);
        assert!(matches!(ending, Ok(Sound::Heard)) && was_lowered);

        let refused_twice = vec![trial(Loaded::No), trial(Loaded::No)];
        let (ending, was_lowered) = ending_of(false, refused_twice);
        assert!(matches!(ending, Err(Reason::NotLoaded)) && was_lowered);

        // An older install lowered it already, so there is nothing more to try.
        let (ending, was_lowered) = ending_of(true, vec![trial(Loaded::No)]);
        assert!(matches!(ending, Err(Reason::NotLoaded)) && !was_lowered);
    }

    #[test]
    fn an_install_that_cannot_tell_says_so_and_keeps_the_protection() {
        let (ending, was_lowered) = ending_of(false, vec![trial(Loaded::Unknown)]);
        assert!(matches!(ending, Err(Reason::CannotTell)) && !was_lowered);

        let (ending, _) = ending_of(false, vec![trial(Loaded::No), trial(Loaded::Unknown)]);
        assert!(matches!(ending, Err(Reason::CannotTell)), "{ending:?}");
    }

    #[test]
    fn a_running_sound_chain_is_loaded_and_only_one_that_stands_still_is_looked_for() {
        for error in [None, Some(&Reason::NoSound)] {
            let running = judge(Some(7), Some(8), error, || panic!("no need to look"));
            assert_eq!(running, Loaded::Yes);
        }

        // Without a state file there is no count at all.
        for frames in [Some(7), None] {
            for looked in [Loaded::Yes, Loaded::No, Loaded::Unknown] {
                assert_eq!(judge(frames, frames, None, || looked), looked);
            }
        }
    }

    #[test]
    fn a_microphone_out_of_reach_does_not_say_that_the_library_was_refused() {
        let error = |code: HRESULT| failed("opening a stream")(Error::from(code));
        for (error, loaded) in [
            (error(ERROR_NOT_FOUND.to_hresult()), Loaded::Unknown),
            (error(AUDCLNT_E_DEVICE_INVALIDATED), Loaded::Unknown),
            (error(AUDCLNT_E_DEVICE_IN_USE), Loaded::Unknown),
            // A refused effect fails the stream too, and with this one it did.
            (error(CLASS_E_NOAGGREGATION), Loaded::No),
            (Reason::NoSound, Loaded::No),
        ] {
            let judged = judge(Some(7), Some(7), Some(&error), || Loaded::No);
            assert_eq!(judged, loaded, "{error}");
        }
    }

    #[test]
    fn a_failed_stream_is_told_whether_or_not_the_library_was_loaded() {
        let silent = |loaded| Trial { sound: Err(Reason::NoSound), loaded };
        let (ending, was_lowered) = ending_of(false, vec![silent(Loaded::Yes)]);
        assert!(matches!(ending, Err(Reason::NoSound)) && !was_lowered);

        let (ending, was_lowered) = ending_of(false, vec![silent(Loaded::Unknown)]);
        assert!(matches!(ending, Err(Reason::NoSound)) && !was_lowered);

        let refused = vec![silent(Loaded::No), silent(Loaded::No)];
        let (ending, was_lowered) = ending_of(false, refused);
        assert!(matches!(ending, Err(Reason::NoSound)) && was_lowered);
    }

    #[test]
    #[ignore = "installs on a real microphone and restarts the audio services, needs elevation"]
    fn an_install_whose_test_stream_fails_is_rolled_back() {
        let id = MicrophoneId(std::env::var(MICROPHONE_VARIABLE).unwrap());
        let library = PathBuf::from(std::env::var_os(LIBRARY_VARIABLE).unwrap());
        let place = Place::on_this_pc().unwrap();
        assert!(place.is_clean().unwrap(), "something is installed already");
        let _turn = take_turn(&place).unwrap();
        let target = find_by_id(&id).unwrap();

        let result = install_on(&place, &target, &library, |microphone, place| {
            let trial = try_microphone(microphone, place);
            println!("sound {:?}, loaded {:?}", trial.sound, trial.loaded);
            assert_eq!(place.registered_on().unwrap(), [id.0.as_str()]);
            Trial { sound: Err(Reason::NoSound), loaded: Loaded::Yes }
        });

        assert!(matches!(
            result,
            Err(SetupError::RolledBack(Reason::NoSound))
        ));
        assert!(place.is_clean().unwrap());
        TestStream::open(&id).unwrap().wait_for_sound().unwrap();
    }
}
