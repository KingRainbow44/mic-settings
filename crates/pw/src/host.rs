use std::cell::RefCell;
use std::fmt;
use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Seek, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use mic_settings_dsp::ChainParams;
use mic_settings_state::{MicrophoneId, Profile, Settings, StateWriter, TomlFileError};
use pipewire::context::ContextRc;
use pipewire::keys;
use pipewire::loop_::Signal;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::properties;
use thiserror::Error;

use crate::file_watch::FileWatch;
use crate::session::{OnEvent, Session};

/// The name of our source in every app.
pub(crate) const SOURCE_NAME: &str = "Mic (clean)";
const CHECK_PERIOD: Duration = Duration::from_secs(1);

#[derive(Debug, Error)]
pub enum HostError {
    #[error("another daemon is already running")]
    AlreadyRunning,
    #[error("could not use {path}")]
    File { path: PathBuf, source: io::Error },
    #[error("could not reach PipeWire")]
    Unreachable(#[source] pipewire::Error),
    #[error("PipeWire refused to set up the clean microphone")]
    Refused(#[from] pipewire::Error),
}

/// What the host tells its caller while it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEvent {
    Cleaning {
        name: String,
        id: MicrophoneId,
    },
    NoMicrophone,
    /// The chosen one isn't there.
    Unplugged(MicrophoneId),
    /// The chosen one records our own source.
    Looped(MicrophoneId),
    ConnectionLost,
    Problem(String),
}

impl fmt::Display for HostEvent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cleaning { name, id } => {
                write!(formatter, "\"{SOURCE_NAME}\" cleans \"{name}\" ({})", id.0)
            }
            Self::NoMicrophone => {
                write!(
                    formatter,
                    "\"{SOURCE_NAME}\" is silent, there is no microphone"
                )
            }
            Self::Unplugged(id) => write!(
                formatter,
                "\"{SOURCE_NAME}\" is silent, the chosen microphone is not connected ({})",
                id.0
            ),
            Self::Looped(id) => write!(
                formatter,
                "\"{SOURCE_NAME}\" is silent, the chosen microphone records it ({})",
                id.0
            ),
            Self::ConnectionLost => formatter.write_str("PipeWire is gone, waiting for it"),
            Self::Problem(message) => formatter.write_str(message),
        }
    }
}

/// The files that the window and the daemon share.
#[derive(Debug, Clone)]
pub struct HostFiles {
    pub state: PathBuf,
    pub current_profile: PathBuf,
    pub settings: PathBuf,
}

/// Hosts the chain until SIGTERM or SIGINT. Fails when PipeWire can't be reached at the start.
pub fn run(files: &HostFiles, on_event: impl Fn(HostEvent) + 'static) -> Result<(), HostError> {
    let lock_file = lock(&files.state)?;
    let on_event: OnEvent = Rc::new(move |event| {
        if let Err(error) = note_silence(&lock_file, &event) {
            on_event(HostEvent::Problem(format!(
                "no news for the status: {error}"
            )));
        }
        on_event(event);
    });
    let settings_watch = FileWatch::start_reading(&files.settings);
    let chosen = prepare(files, &on_event);

    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    // Order matters: the threads that the context starts must inherit the blocked signals.
    let _signals = [Signal::TERM, Signal::INT].map(|signal| {
        let stopping = main_loop.clone();
        main_loop
            .loop_()
            .add_signal_local(signal, move || stopping.quit())
    });
    // The default file of older versions gives us no realtime thread.
    let properties = properties! { *keys::CONFIG_NAME => "client-rt.conf" };
    let context = ContextRc::new(&main_loop, Some(properties))?;
    let session = Session::open(&context, &files.state, chosen.clone(), &on_event)?;

    let host = RefCell::new(Host {
        session: Some(session),
        context,
        state_file: files.state.clone(),
        settings_watch,
        chosen,
        on_event,
    });
    let timer = main_loop
        .loop_()
        .add_timer(move |_| host.borrow_mut().check());
    timer
        .update_timer(Some(CHECK_PERIOD), Some(CHECK_PERIOD))
        .into_result()
        .map_err(pipewire::Error::SpaError)?;
    main_loop.run();

    Ok(())
}

/// Is a daemon running that serves this state file?
pub fn is_running(state_file: &Path) -> bool {
    let lock_file = File::open(lock_path(state_file));

    lock_file.is_ok_and(|file| matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

/// Says why a running daemon gives apps silence. The state file has no word for it.
pub fn silence_reason(state_file: &Path) -> Option<String> {
    let reason = fs::read_to_string(lock_path(state_file)).ok()?;

    (!reason.is_empty()).then_some(reason)
}

/// Leaves the reason in the lock file, or nothing when there is sound.
fn note_silence(mut lock_file: &File, event: &HostEvent) -> io::Result<()> {
    let reason = match event {
        HostEvent::Cleaning { .. } => String::new(),
        HostEvent::NoMicrophone | HostEvent::Unplugged(_) | HostEvent::Looped(_) => {
            event.to_string()
        }
        HostEvent::ConnectionLost | HostEvent::Problem(_) => return Ok(()),
    };
    lock_file.rewind()?;
    lock_file.write_all(reason.as_bytes())?;

    lock_file.set_len(reason.len() as u64)
}

struct Host {
    session: Option<Session>,
    context: ContextRc,
    state_file: PathBuf,
    settings_watch: FileWatch<Vec<u8>>,
    chosen: Option<MicrophoneId>,
    on_event: OnEvent,
}

impl Host {
    fn check(&mut self) {
        if self.settings_watch.has_changed() {
            self.choose();
        }
        if self.session.as_ref().is_some_and(Session::is_lost) {
            self.session = None;
            (self.on_event)(HostEvent::ConnectionLost);
        }

        match &mut self.session {
            Some(session) => session.check(),
            None => self.connect(),
        }
    }

    fn choose(&mut self) {
        match chosen_microphone(self.settings_watch.path()) {
            Ok(chosen) => self.chosen = chosen,
            Err(error) => {
                (self.on_event)(HostEvent::Problem(error.to_string()));
                return;
            }
        }

        if let Some(session) = &self.session {
            session.choose(self.chosen.clone());
        }
    }

    fn connect(&mut self) {
        let chosen = self.chosen.clone();
        match Session::open(&self.context, &self.state_file, chosen, &self.on_event) {
            Ok(session) => self.session = Some(session),
            // It isn't back yet, and we already said that we wait.
            Err(HostError::Unreachable(_)) => {}
            Err(error) => (self.on_event)(HostEvent::Problem(error.to_string())),
        }
    }
}

/// Fills a new state file. What we can't read costs only what is in it, never the microphone.
fn prepare(files: &HostFiles, on_event: &OnEvent) -> Option<MicrophoneId> {
    let report = |error: &dyn fmt::Display| on_event(HostEvent::Problem(error.to_string()));
    let profile = unless_missing(Profile::load(&files.current_profile)).unwrap_or_else(|error| {
        report(&error);
        None
    });
    let settings = unless_missing(Settings::load(&files.settings)).unwrap_or_else(|error| {
        report(&error);
        None
    });
    let settings = settings.unwrap_or_default();

    let mut params = ChainParams::default();
    profile.unwrap_or_else(Profile::k669).apply_to(&mut params);
    settings.apply_to(&mut params);
    if let Err(error) = StateWriter::create(&files.state, &params) {
        report(&error);
    }

    settings.microphone_id
}

fn chosen_microphone(settings_file: &Path) -> Result<Option<MicrophoneId>, TomlFileError> {
    let settings = unless_missing(Settings::load(settings_file))?;

    Ok(settings.and_then(|settings| settings.microphone_id))
}

fn unless_missing<T>(loaded: Result<T, TomlFileError>) -> Result<Option<T>, TomlFileError> {
    match loaded {
        Err(TomlFileError::Read { source, .. }) if source.kind() == ErrorKind::NotFound => Ok(None),
        loaded => loaded.map(Some),
    }
}

/// Beside the state file and not on it, because its writers lock that one.
fn lock_path(state_file: &Path) -> PathBuf {
    state_file.with_file_name("daemon.lock")
}

/// Creates the folder too. The lock ends with the process, however that ends.
fn lock(state_file: &Path) -> Result<File, HostError> {
    let path = lock_path(state_file);
    let failed = |source| HostError::File { path: path.clone(), source };
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(failed)?;
    }

    // Without 'truncate', a running daemon has its words in there.
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(failed)?;
    loop {
        match file.try_lock() {
            Ok(()) => {
                file.set_len(0).map_err(failed)?;
                return Ok(file);
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(source)) => return Err(failed(source)),
        }
        // Someone who only asks shares the lock with us, a daemon doesn't.
        match file.try_lock_shared() {
            Ok(()) => file.unlock().map_err(failed)?,
            Err(TryLockError::WouldBlock) => return Err(HostError::AlreadyRunning),
            Err(TryLockError::Error(source)) => return Err(failed(source)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    use super::*;
    use crate::test_folder::TestFolder;

    fn files(folder: &TestFolder) -> HostFiles {
        HostFiles {
            state: folder.path().join("run").join("state.bin"),
            current_profile: folder.path().join("current.toml"),
            settings: folder.path().join("settings.toml"),
        }
    }

    /// Prepares the files and returns the problems it reported.
    fn prepare_and_listen(files: &HostFiles) -> (Option<MicrophoneId>, Vec<HostEvent>) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let heard = Rc::clone(&events);
        let on_event: OnEvent = Rc::new(move |event| heard.borrow_mut().push(event));
        let chosen = prepare(files, &on_event);

        (chosen, events.take())
    }

    #[test]
    fn the_state_file_is_filled_with_the_saved_settings_and_the_microphone_is_read() {
        let folder = TestFolder::new();
        let files = files(&folder);
        let microphone_id = Some(MicrophoneId("alsa_input.fifine".to_owned()));
        let settings = Settings {
            bypass: true,
            gpu_enabled: false,
            microphone_id: microphone_id.clone(),
        };
        settings.save(&files.settings).unwrap();

        let _lock = lock(&files.state).unwrap();
        assert_eq!(prepare_and_listen(&files), (microphone_id, Vec::new()));
        let writer = StateWriter::open(&files.state).unwrap();
        let expected = ChainParams { bypass: true, ..Default::default() };
        assert_eq!(writer.read_params(), Ok(expected));
    }

    #[test]
    fn without_any_settings_the_defaults_and_the_default_microphone_are_used() {
        let folder = TestFolder::new();
        let files = files(&folder);
        let _lock = lock(&files.state).unwrap();

        assert_eq!(prepare_and_listen(&files), (None, Vec::new()));
        let writer = StateWriter::open(&files.state).unwrap();
        assert_eq!(writer.read_params(), Ok(ChainParams::default()));
    }

    /// One of the two files is refused. The other one must still count.
    #[track_caller]
    fn assert_costs_only_itself(refused: &str, expected: &ChainParams, chosen: Option<&str>) {
        let folder = TestFolder::new();
        let files = files(&folder);
        let params = ChainParams { strength: 0.25, ..Default::default() };
        let profile = Profile::new(&params).unwrap();
        profile.save(&files.current_profile).unwrap();
        let settings = Settings {
            bypass: true,
            gpu_enabled: false,
            microphone_id: Some(MicrophoneId("alsa_input.fifine".to_owned())),
        };
        settings.save(&files.settings).unwrap();
        fs::write(folder.path().join(refused), "volume = 11\n").unwrap();
        let _lock = lock(&files.state).unwrap();

        let (microphone, events) = prepare_and_listen(&files);
        assert_eq!(microphone.map(|id| id.0).as_deref(), chosen);
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].to_string().contains(refused), "{}", events[0]);
        let writer = StateWriter::open(&files.state).unwrap();
        assert_eq!(writer.read_params().unwrap(), *expected);
    }

    #[test]
    fn a_refused_file_is_reported_and_costs_only_what_is_in_it() {
        let profile_only = ChainParams { strength: 0.25, ..Default::default() };
        assert_costs_only_itself("settings.toml", &profile_only, None);
        let settings_only = ChainParams { bypass: true, ..Default::default() };
        let chosen = Some("alsa_input.fifine");
        assert_costs_only_itself("current.toml", &settings_only, chosen);
    }

    #[test]
    fn a_second_daemon_is_refused_until_the_first_one_ends() {
        let folder = TestFolder::new();
        let state_file = files(&folder).state;
        assert!(!is_running(&state_file));

        let first = lock(&state_file).unwrap();
        assert!(is_running(&state_file));
        assert!(matches!(lock(&state_file), Err(HostError::AlreadyRunning)));

        drop(first);
        assert!(!is_running(&state_file));
        assert!(lock(&state_file).is_ok());
    }

    #[test]
    fn the_reason_for_silence_can_be_read_until_there_is_sound() {
        let folder = TestFolder::new();
        let state_file = files(&folder).state;
        assert_eq!(silence_reason(&state_file), None);
        let first = lock(&state_file).unwrap();
        assert_eq!(silence_reason(&state_file), None);

        let microphone = || MicrophoneId("alsa_input.fifine".to_owned());
        let sound = HostEvent::Cleaning { name: "K669".to_owned(), id: microphone() };
        for event in [HostEvent::Unplugged(microphone()), HostEvent::NoMicrophone] {
            note_silence(&first, &event).unwrap();
            note_silence(&first, &HostEvent::Problem("other".to_owned())).unwrap();
            assert!(lock(&state_file).is_err());
            assert_eq!(silence_reason(&state_file), Some(event.to_string()));
        }
        note_silence(&first, &sound).unwrap();
        assert_eq!(silence_reason(&state_file), None);

        note_silence(&first, &HostEvent::NoMicrophone).unwrap();
        drop(first);
        let _second = lock(&state_file).unwrap();
        assert_eq!(silence_reason(&state_file), None);
    }

    #[test]
    fn asking_for_a_daemon_never_keeps_one_from_starting() {
        let folder = TestFolder::new();
        let state_file = files(&folder).state;
        drop(lock(&state_file).unwrap());
        let is_done = AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                while !is_done.load(Ordering::Relaxed) {
                    is_running(&state_file);
                }
            });
            let refused = (0..2_000).filter(|_| lock(&state_file).is_err()).count();
            is_done.store(true, Ordering::Relaxed);
            assert_eq!(refused, 0);
        });
    }
}
