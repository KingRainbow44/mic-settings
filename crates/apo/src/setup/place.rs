use std::fs::{self, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use mic_settings_dsp::ChainParams;
use mic_settings_gpu::{
    Exchange, HelperEnd, RUN_VALUE, clear_run_value, end_helper, exchange_file,
};
use mic_settings_state::{Settings, StateError, StateReader, StateWriter, TomlFileError};

use crate::setup::access::{Access, is_closed};
use crate::setup::error::{Reason, failed};
use crate::setup::plan;
use crate::setup::record::{Microphone, Record, Saved, Step};
use crate::setup::registry::{Registry, Value};
use crate::setup::services::wait_until;

pub(super) const LIBRARY_NAME: &str = "mic_settings_apo.dll";
const FOLDER: &str = "mic-settings";
const RECORD_NAME: &str = "install.toml";
/// One name in each line. The file is there only while services are down.
const SERVICES_NAME: &str = "stopped-services.txt";
/// How long a helper that we may not end gets to see that the switch is off.
const HELPER_ENDS: Duration = Duration::from_millis(500);

/// Everything an install writes to, apart from the services.
pub(super) struct Place {
    pub(super) registry: Registry,
    pub(super) state_file: PathBuf,
    /// Where the audio engine loads us from. Only administrators may write there.
    pub(super) library: PathBuf,
    /// The value that starts the GPU helper when this user signs in.
    pub(super) helper_run_value: String,
}

/// What the steps of an install need to know.
pub(super) struct Job<'a> {
    pub(super) source_library: &'a Path,
    pub(super) params: &'a ChainParams,
}

pub(super) struct Leftover {
    pub(super) what: String,
    pub(super) reason: Reason,
}

impl Place {
    pub(super) fn on_this_pc() -> Result<Self, Reason> {
        let programs = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| {
                failed("finding the Program Files folder")(io::Error::from(ErrorKind::NotFound))
            })?;

        Ok(Self {
            registry: Registry::of_this_pc(),
            state_file: mic_settings_state::state_file()?,
            library: programs.join(FOLDER).join(LIBRARY_NAME),
            helper_run_value: RUN_VALUE.to_owned(),
        })
    }

    fn data_folder(&self) -> &Path {
        self.state_file.parent().unwrap_or(&self.state_file)
    }

    fn backup_folder(&self) -> PathBuf {
        self.data_folder().join("backup")
    }

    pub(super) fn record_file(&self) -> PathBuf {
        self.backup_folder().join(RECORD_NAME)
    }

    fn library_folder(&self) -> &Path {
        self.library.parent().unwrap_or(&self.library)
    }

    /// One install, uninstall or repair at a time. The system drops the lock of a dead one.
    pub(super) fn take_turn(&self) -> Result<fs::File, Reason> {
        let path = self.backup_folder().join("lock");
        let action = || format!("locking {}", path.display());
        let lock = fs::File::create(&path).map_err(failed(action()))?;

        match lock.try_lock() {
            Ok(()) => Ok(lock),
            Err(TryLockError::WouldBlock) => Err(Reason::AlreadyRunning),
            Err(TryLockError::Error(error)) => Err(failed(action())(error)),
        }
    }

    pub(super) fn prepare_folders(&self) -> Result<(), Reason> {
        let backup_folder = self.backup_folder();
        make_folder(self.data_folder(), Access::SharedFolder)?;
        let is_ours = backup_folder.exists() && is_closed(&backup_folder)?;
        make_folder(&backup_folder, Access::AdministratorsOnly)?;
        for name in ["lock", RECORD_NAME, "install.new", SERVICES_NAME] {
            let file = backup_folder.join(name);
            // Until the first install anybody could put a file there, so we believe none of them.
            if !is_ours {
                remove_file(&file)?;
            }
            refuse_link(&file)?;
        }

        Ok(())
    }

    pub(super) fn record(&self) -> Option<Record> {
        // A status reads one from before the first install too, and it can't name other keys.
        Record::load(&self.record_file()).filter(Record::names_only_our_values)
    }

    pub(super) fn save(&self, record: &Record) -> Result<(), Reason> {
        record.save(&self.record_file())
    }

    /// Services that we or a run that died stopped, and that have to run again.
    pub(super) fn stopped_services(&self) -> Vec<String> {
        let text = fs::read_to_string(self.backup_folder().join(SERVICES_NAME));
        text.unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Order matters: this comes before the stop, so a death in between can't hide them.
    pub(super) fn note_stopped(&self, names: &[String]) -> Result<(), Reason> {
        let mut all = names.to_vec();
        all.extend(self.stopped_services());
        // A service that a dead run stopped isn't running now, so it's only in the file.
        all.sort();
        all.dedup();

        self.keep_stopped(&all)
    }

    /// Forgets the ones that run again. The next run starts what is still in the file.
    pub(super) fn keep_stopped(&self, names: &[String]) -> Result<(), Reason> {
        let path = self.backup_folder().join(SERVICES_NAME);
        if names.is_empty() {
            return remove_file(&path);
        }

        fs::write(&path, names.join("\n")).map_err(failed(format!("writing {}", path.display())))
    }

    /// The IDs of all microphones that name our class as their effect.
    pub(super) fn registered_on(&self) -> Result<Vec<String>, Reason> {
        let mut found = Vec::new();
        for endpoint in self.registry.subkeys(plan::CAPTURE_KEY)? {
            let id = plan::microphone_id(&endpoint);
            if self.is_registered_on(&id)? {
                found.push(id);
            }
        }

        Ok(found)
    }

    /// Administrators can't make the key for the effects, only Windows and the driver can.
    pub(super) fn check_takes_effects(&self, microphone: &Microphone) -> Result<(), Reason> {
        let id = &microphone.id.0;
        let key = plan::effects_key(id).ok_or_else(|| Reason::UnknownMicrophone(id.clone()))?;
        if !self.registry.has_key(&key)? {
            return Err(Reason::TakesNoEffects(microphone.name.clone()));
        }

        Ok(())
    }

    pub(super) fn is_registered_on(&self, microphone_id: &str) -> Result<bool, Reason> {
        let Some(key) = plan::effects_key(microphone_id) else {
            return Ok(false);
        };

        Ok(self.registry.read(&key, plan::EFFECT_NAME)? == Some(plan::our_effect()))
    }

    /// The IDs of all microphones where every value is ours, so Windows really runs us there.
    pub(super) fn complete_on(&self) -> Result<Vec<String>, Reason> {
        let mut found = Vec::new();
        for id in self.registered_on()? {
            if let Some(key) = plan::effects_key(&id)
                && self.holds(&plan::effect_values(&key))?
            {
                found.push(id);
            }
        }

        Ok(found)
    }

    pub(super) fn is_class_registered(&self) -> Result<bool, Reason> {
        self.holds(&plan::class_values(&self.library))
    }

    fn holds(&self, values: &[Value]) -> Result<bool, Reason> {
        for value in values {
            if self.registry.read(&value.key, &value.name)?.as_ref() != Some(&value.data) {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// Does the audio engine load DLLs that nobody signed?
    pub(super) fn is_unprotected(&self) -> Result<bool, Reason> {
        self.holds(&[plan::protection_value()])
    }

    /// Is there nothing of ours at all, not even a part?
    pub(super) fn is_clean(&self) -> Result<bool, Reason> {
        let mut has_keys = false;
        for key in plan::class_keys() {
            has_keys |= self.registry.has_key(&key)?;
        }

        Ok(!has_keys
            && !self.record_file().exists()
            && !self.library.exists()
            && self.registered_on()?.is_empty())
    }

    /// Writes the backup. Nothing else is changed yet, unless the effect sits on another mic.
    pub(super) fn begin(&self, microphone: &Microphone) -> Result<Record, Reason> {
        let id = &microphone.id.0;
        let key = plan::effects_key(id).ok_or_else(|| Reason::UnknownMicrophone(id.clone()))?;
        let mut old = self.record();
        let is_recorded_elsewhere = old.as_ref().is_some_and(|old| old.microphone.id.0 != *id);
        if is_recorded_elsewhere || self.registered_on()?.iter().any(|other| other != id) {
            if let Some(left) = self.take_away().into_iter().next() {
                return Err(left.reason);
            }
            old = None;
        }

        let mut record = Record {
            step: Step::StateFile,
            lowered_protection: false,
            microphone: microphone.clone(),
            saved: self.saved_effect(&key, old.as_ref())?,
        };
        if let Some(old) = old.filter(|old| old.lowered_protection) {
            record.lowered_protection = true;
            let protection = plan::protection_value();
            let is_protection = |saved: &Saved| saved.written == protection;
            record
                .saved
                .extend(old.saved.into_iter().filter(is_protection));
        }
        self.save(&record)?;

        Ok(record)
    }

    /// Reads what is there now, but never takes our own values for the ones before us.
    fn saved_effect(&self, key: &str, old: Option<&Record>) -> Result<Vec<Saved>, Reason> {
        let is_ours = self.registry.read(key, plan::EFFECT_NAME)? == Some(plan::our_effect());
        let mut saved = Vec::new();
        for written in plan::effect_values(key) {
            let current = self.registry.read(key, &written.name)?;
            let before = match old {
                Some(old) if current.as_ref() == Some(&written.data) => old
                    .saved
                    .iter()
                    .find(|saved| saved.written == written)
                    .and_then(|saved| saved.before.clone()),
                None if is_ours => None,
                _ => current,
            };
            saved.push(Saved { written, before });
        }

        Ok(saved)
    }

    /// Every step up to the test stream. The audio services have to be down.
    pub(super) fn put_in_place(
        &self,
        microphone: &Microphone,
        job: &Job<'_>,
    ) -> Result<Record, Reason> {
        let mut record = self.begin(microphone)?;
        self.run(Step::StateFile, &mut record, job)?;
        // A file that was there before us keeps its old rights, so it needs them set by name.
        Access::SharedFile.apply_to(&self.state_file)?;

        // Program Files is safe, but a folder of ours that is older than us may not be.
        make_folder(self.library_folder(), Access::AdministratorsOnly)?;
        for step in [Step::Library, Step::Class, Step::Effect, Step::TestStream] {
            self.run(step, &mut record, job)?;
        }

        Ok(record)
    }

    pub(super) fn run(&self, step: Step, record: &mut Record, job: &Job<'_>) -> Result<(), Reason> {
        record.step = step;
        self.save(record)?;

        match step {
            Step::StateFile => self.make_state_file(job.params),
            Step::Library => self.copy_library(job.source_library),
            Step::Class => plan::class_values(&self.library)
                .iter()
                .try_for_each(|value| self.registry.write(value)),
            Step::Effect => record
                .saved
                .iter()
                .try_for_each(|saved| self.registry.write(&saved.written)),
            Step::Protection | Step::TestStream | Step::Finished => Ok(()),
        }
    }

    /// Lets Windows load a DLL that nobody signed, on the whole PC.
    pub(super) fn lower_protection(&self, record: &mut Record) -> Result<(), Reason> {
        let written = plan::protection_value();
        let before = self.registry.read(&written.key, &written.name)?;
        record.step = Step::Protection;
        record.lowered_protection = true;
        record
            .saved
            .push(Saved { written: written.clone(), before });
        self.save(record)?;

        self.registry.write(&written)
    }

    fn make_state_file(&self, params: &ChainParams) -> Result<(), Reason> {
        refuse_link(&self.state_file)?;
        // A good one holds the live values, so it stays as it is.
        if StateWriter::open(&self.state_file).is_err() {
            StateWriter::create(&self.state_file, params)?;
        }

        Ok(())
    }

    /// Not a step of the install, because the CPU cleans without this file.
    pub(super) fn make_gpu_file(&self) -> Result<(), Reason> {
        let gpu_file = exchange_file(&self.state_file);
        refuse_link(&gpu_file)?;
        Exchange::create(&gpu_file)?;

        Access::SharedFile.apply_to(&gpu_file)
    }

    /// Turns "Use the GPU" off for the next install too, and returns it if it's still on.
    pub(super) fn switch_gpu_off(&self) -> Option<Leftover> {
        let reason = self.switch_off_in_state().err()?;
        let what = format!("\"Use the GPU\" in {}", self.state_file.display());

        Some(Leftover { what, reason })
    }

    fn switch_off_in_state(&self) -> Result<(), Reason> {
        let held = match StateReader::open(&self.state_file) {
            Ok(reader) => reader.read_params(),
            // The next install makes such a file again, with the switch off.
            Err(StateError::Damaged { .. }) => return Ok(()),
            Err(StateError::Open { source, .. }) if source.kind() == ErrorKind::NotFound => {
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        if let Ok(params) = held
            && params.gpu_enabled
        {
            StateWriter::open(&self.state_file)?
                .write_params(&ChainParams { gpu_enabled: false, ..params })?;
        }

        Ok(())
    }

    /// Frees the GPU, now and after every logon, and returns what is left. Its file stays.
    pub(super) fn end_helper(&self, program: &Path) -> Vec<Leftover> {
        let gpu_file = exchange_file(&self.state_file);
        let is_gone = || Ok(end_helper(&gpu_file, program)? != HelperEnd::OfAnotherCopy);
        let ended = wait_until(HELPER_ENDS, is_gone)
            .and_then(|is_gone| is_gone.then_some(()).ok_or(Reason::HelperOfAnotherCopy));
        let cleared = clear_run_value(&self.helper_run_value).map_err(Reason::from);

        [
            ("the GPU helper", ended),
            ("the start of the GPU helper at logon", cleared),
        ]
        .into_iter()
        .filter_map(|(what, result)| {
            let reason = result.err()?;
            Some(Leftover { what: what.to_owned(), reason })
        })
        .collect()
    }

    fn copy_library(&self, source: &Path) -> Result<(), Reason> {
        let new_file = self.library.with_extension("new");
        // One that is there already would keep its rights, and a link would lead us elsewhere.
        remove_file(&new_file)?;

        fs::create_dir_all(self.library_folder())
            .and_then(|()| fs::copy(source, &new_file))
            .and_then(|_| fs::rename(&new_file, &self.library))
            .map_err(failed(format!("copying {}", self.library.display())))
    }

    /// Takes back all we can and returns what is left. The state file stays, it's harmless.
    pub(super) fn take_away(&self) -> Vec<Leftover> {
        let mut left = Vec::new();
        let mut note = |what: String, result: Result<(), Reason>| {
            left.extend(result.err().map(|reason| Leftover { what, reason }));
        };

        let saved = self.record().map(|record| record.saved);
        // Backwards, so a microphone loses our class before the mode that goes with it.
        for saved in saved.iter().flatten().rev() {
            let what = format!("the registry value {}", saved.written.name);
            note(what, self.restore(saved));
        }
        note(
            "the effect on a microphone".to_owned(),
            self.remove_unrecorded_effects(),
        );

        // While a microphone names our class, deleting the class would silence it.
        if self.registered_on().is_ok_and(|ids| ids.is_empty()) {
            for key in plan::class_keys() {
                let result = self.registry.delete_tree(&key);
                note(format!("the registry key {key}"), result);
            }
            note(self.library.display().to_string(), self.remove_library());
        } else {
            let what = self.library.display().to_string();
            note(what, Err(Reason::StillInUse));
        }

        if left.is_empty()
            && let Err(reason) = remove_file(&self.record_file())
        {
            let what = self.record_file().display().to_string();
            left.push(Leftover { what, reason });
        }

        left
    }

    fn restore(&self, saved: &Saved) -> Result<(), Reason> {
        let Saved { written, before } = saved;
        // The microphone itself may be gone from the registry.
        if !self.registry.has_key(&written.key)? {
            return Ok(());
        }
        let current = self.registry.read(&written.key, &written.name)?;
        // Another program took our place, and its value isn't ours to undo.
        if current.is_some() && current.as_ref() != Some(&written.data) {
            return Ok(());
        }

        match before {
            Some(data) => {
                let mut value = written.clone();
                value.data = data.clone();
                self.registry.write(&value)
            }
            None => self.registry.delete(&written.key, &written.name),
        }
    }

    /// Without a backup we know only our own values, so only those go.
    fn remove_unrecorded_effects(&self) -> Result<(), Reason> {
        for id in self.registered_on()? {
            let Some(key) = plan::effects_key(&id) else {
                continue;
            };
            for value in plan::effect_values(&key).iter().rev() {
                if self.registry.read(&key, &value.name)?.as_ref() == Some(&value.data) {
                    self.registry.delete(&key, &value.name)?;
                }
            }
        }

        Ok(())
    }

    fn remove_library(&self) -> Result<(), Reason> {
        remove_file(&self.library.with_extension("new"))?;
        remove_file(&self.library)?;
        let folder = self.library_folder();

        // The program itself may live there too, and then the folder stays.
        match fs::remove_dir(folder) {
            Err(error)
                if !matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
                ) =>
            {
                Err(failed(format!("deleting {}", folder.display()))(error))
            }
            _ => Ok(()),
        }
    }
}

/// Turns "Use the GPU" off in the saved settings, which only count without a state file.
pub(super) fn switch_off_in(settings_file: &Path) -> Result<(), Reason> {
    let settings = match Settings::load(settings_file) {
        Ok(settings) => settings,
        // The next install leaves out a damaged file, and then the switch is off too.
        Err(TomlFileError::Refused { .. }) => return Ok(()),
        Err(TomlFileError::Read { source, .. })
            if matches!(source.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) =>
        {
            return Ok(());
        }
        Err(error) => return Err(Box::new(error).into()),
    };
    if settings.gpu_enabled {
        refuse_link(&settings_file.with_extension("new"))?;
        let settings = Settings { gpu_enabled: false, ..settings };
        settings.save(settings_file).map_err(Box::new)?;
    }

    Ok(())
}

fn make_folder(folder: &Path, access: Access) -> Result<(), Reason> {
    fs::create_dir_all(folder).map_err(failed(format!("creating {}", folder.display())))?;
    refuse_link(folder)?;

    access.apply_to(folder)
}

/// Anybody may have made it before us, and a link would lead our rights to another file.
fn refuse_link(path: &Path) -> Result<(), Reason> {
    if fs::symlink_metadata(path).is_ok_and(|found| found.is_symlink()) {
        return Err(Reason::Link(path.to_owned()));
    }

    Ok(())
}

fn remove_file(path: &Path) -> Result<(), Reason> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(failed(format!("deleting {}", path.display()))(error))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader, Read};
    use std::process::{Child, Command, Stdio};

    use mic_settings_gpu::{Helper, set_run_value};
    use mic_settings_state::MicrophoneId;

    use super::*;
    use crate::setup::access::is_elevated;
    use crate::setup::access::tests::as_normal_user;
    use crate::setup::registry::Data;
    use crate::setup::registry::tests::Scratch;
    use crate::test_folder::TestFolder;

    pub(in crate::setup) const FIRST: &str =
        "{0.0.1.00000000}.{001a23b6-d7f7-40bb-9611-46d724ee4ef7}";
    const SECOND: &str = "{0.0.1.00000000}.{7cdbe720-715e-4f4a-a307-3616d9068083}";
    const STEPS: [Step; 4] = [Step::StateFile, Step::Library, Step::Class, Step::Effect];

    /// A PC with two microphones. The first one has an effect of its own.
    pub(in crate::setup) struct Pc {
        pub(in crate::setup) place: Place,
        scratch: Scratch,
        folder: TestFolder,
        source: PathBuf,
        params: ChainParams,
    }

    impl Pc {
        pub(in crate::setup) fn new() -> Self {
            let (scratch, folder) = (Scratch::new(), TestFolder::new());
            let source = folder.path().join("built.dll");
            fs::write(&source, "the library").unwrap();
            let place = Place {
                registry: scratch.reopen(),
                state_file: folder.path().join("data").join("state.bin"),
                library: folder.path().join("programs").join(LIBRARY_NAME),
                helper_run_value: folder.path().file_name().unwrap().display().to_string(),
            };
            fs::create_dir_all(place.backup_folder()).unwrap();

            let params = ChainParams::default();
            let pc = Self { place, scratch, folder, source, params };
            pc.write(FIRST, plan::EFFECT_NAME, Data::text("{the vendor's}"));
            pc.write(FIRST, plan::MODES_NAME, Data::one_text_list("{its mode}"));
            pc.write(FIRST, "{other},7", Data::number(1));
            pc.write(SECOND, "{other},7", Data::number(2));

            pc
        }

        fn write(&self, id: &str, name: &str, data: Data) {
            let key = plan::effects_key(id).unwrap();
            let value = Value { key, name: name.to_owned(), data };
            self.scratch.registry.write(&value).unwrap();
        }

        fn delete(&self, id: &str, name: &str) {
            let key = plan::effects_key(id).unwrap();
            self.scratch.registry.delete(&key, name).unwrap();
        }

        fn job(&self) -> Job<'_> {
            Job { source_library: &self.source, params: &self.params }
        }

        pub(in crate::setup) fn install(&self, id: &str) -> Record {
            let mut record = self.place.begin(&microphone(id)).unwrap();
            for step in STEPS {
                self.place.run(step, &mut record, &self.job()).unwrap();
            }
            let _ = self.place.make_gpu_file();
            record.step = Step::Finished;
            self.place.save(&record).unwrap();

            record
        }

        fn uninstall(&self) {
            let left = self.place.take_away();
            let names: Vec<_> = left.iter().map(|left| &left.what).collect();
            assert!(names.is_empty(), "{names:?} are left");
            assert!(self.place.is_clean().unwrap());
            assert!(!self.folder.path().join("programs").exists());
        }

        pub(in crate::setup) fn snapshot(&self) -> BTreeMap<String, Option<Data>> {
            let mut found = self.scratch.snapshot();
            // Parents that Windows always has stay behind in the scratch key.
            found.retain(|path, _| path.contains('|'));
            found
        }
    }

    pub(in crate::setup) fn microphone(id: &str) -> Microphone {
        Microphone {
            id: MicrophoneId(id.to_owned()),
            name: format!("Microphone {id}"),
        }
    }

    #[test]
    fn an_uninstall_restores_what_the_install_found() {
        for id in [FIRST, SECOND] {
            let pc = Pc::new();
            let before = pc.snapshot();
            pc.install(id);
            assert_eq!(pc.place.registered_on().unwrap(), [id]);
            assert!(pc.place.is_class_registered().unwrap());
            assert_eq!(fs::read(&pc.place.library).unwrap(), b"the library");
            assert!(StateWriter::open(&pc.place.state_file).is_ok());

            pc.uninstall();
            assert_eq!(pc.snapshot(), before);
            assert!(pc.place.state_file.exists());
            pc.uninstall();
            assert_eq!(pc.snapshot(), before);
        }
    }

    #[test]
    fn a_second_install_keeps_the_first_backup() {
        let pc = Pc::new();
        let before = pc.snapshot();
        let first = pc.install(FIRST);
        assert_eq!(pc.install(FIRST), first);

        pc.uninstall();
        assert_eq!(pc.snapshot(), before);
    }

    #[test]
    fn an_install_on_another_microphone_moves_the_effect() {
        let pc = Pc::new();
        let before = pc.snapshot();
        pc.install(FIRST);
        pc.install(SECOND);
        assert_eq!(pc.place.registered_on().unwrap(), [SECOND]);

        pc.uninstall();
        assert_eq!(pc.snapshot(), before);
    }

    #[test]
    fn without_a_backup_exactly_our_values_go() {
        let pc = Pc::new();
        let before = pc.snapshot();
        pc.install(SECOND);
        fs::remove_file(pc.place.record_file()).unwrap();
        pc.uninstall();
        assert_eq!(pc.snapshot(), before);

        pc.install(SECOND);
        fs::remove_file(pc.place.record_file()).unwrap();
        pc.install(SECOND);
        pc.uninstall();
        assert_eq!(pc.snapshot(), before, "our own values are no backup");
    }

    #[test]
    fn a_death_after_any_write_is_undone_by_an_uninstall_and_by_a_repair() {
        let value_count = {
            let place = Pc::new().place;
            plan::class_values(&place.library).len() + 2
        };

        for id in [FIRST, SECOND] {
            for written in 0..=value_count {
                for repairs_first in [false, true] {
                    let pc = Pc::new();
                    let before = pc.snapshot();
                    let mut record = pc.place.begin(&microphone(id)).unwrap();
                    pc.place
                        .run(Step::StateFile, &mut record, &pc.job())
                        .unwrap();
                    pc.place.run(Step::Library, &mut record, &pc.job()).unwrap();
                    let values = plan::class_values(&pc.place.library)
                        .into_iter()
                        .chain(record.saved.iter().map(|saved| saved.written.clone()));
                    for value in values.take(written) {
                        pc.place.registry.write(&value).unwrap();
                    }

                    if repairs_first {
                        pc.install(id);
                        assert_eq!(pc.place.registered_on().unwrap(), [id]);
                    }
                    pc.uninstall();
                    assert_eq!(pc.snapshot(), before, "{written} values, {repairs_first}");
                }
            }
        }
    }

    #[test]
    fn a_death_before_or_in_a_step_is_undone() {
        for steps in 0..=STEPS.len() {
            let pc = Pc::new();
            let before = pc.snapshot();
            let mut record = pc.place.begin(&microphone(FIRST)).unwrap();
            for step in &STEPS[..steps] {
                pc.place.run(*step, &mut record, &pc.job()).unwrap();
            }
            assert_eq!(pc.place.record(), Some(record));

            pc.uninstall();
            assert_eq!(pc.snapshot(), before);
        }
    }

    #[test]
    fn the_protection_goes_back_to_what_it_was_and_only_if_we_lowered_it() {
        let protection = plan::protection_value();
        for old in [None, Some(Data::number(0))] {
            let pc = Pc::new();
            if let Some(data) = old {
                let value = Value { data, ..protection.clone() };
                pc.scratch.registry.write(&value).unwrap();
            }
            let before = pc.snapshot();
            let mut record = pc.install(FIRST);
            pc.place.lower_protection(&mut record).unwrap();
            let current = pc.place.registry.read(&protection.key, &protection.name);
            assert_eq!(current.unwrap(), Some(Data::number(1)));

            assert!(pc.install(FIRST).lowered_protection);
            pc.uninstall();
            assert_eq!(pc.snapshot(), before);
        }

        let pc = Pc::new();
        pc.scratch.registry.write(&protection).unwrap();
        pc.install(FIRST);
        pc.uninstall();
        let current = pc.place.registry.read(&protection.key, &protection.name);
        assert_eq!(current.unwrap(), Some(Data::number(1)));
    }

    #[test]
    fn a_planted_backup_can_not_write_anywhere_else() {
        let pc = Pc::new();
        let mut record = pc.place.begin(&microphone(FIRST)).unwrap();
        let mut elsewhere = plan::protection_value();
        elsewhere.key = r"SOFTWARE\Another".to_owned();
        pc.scratch.registry.write(&elsewhere).unwrap();
        let before = pc.snapshot();
        record.saved.push(Saved {
            written: elsewhere,
            before: Some(Data::text("planted")),
        });
        pc.place.save(&record).unwrap();

        assert_eq!(pc.place.record(), None);
        pc.uninstall();
        assert_eq!(pc.snapshot(), before);
    }

    #[test]
    fn files_from_before_the_first_install_are_not_believed_and_ours_are() {
        if !is_elevated().unwrap() {
            return;
        }
        let pc = Pc::new();
        let place = &pc.place;
        let mut planted = place.begin(&microphone(FIRST)).unwrap();
        planted.saved[0].before = Some(Data::text("planted"));
        place.save(&planted).unwrap();
        place.note_stopped(&["planted".to_owned()]).unwrap();
        place.prepare_folders().unwrap();
        assert_eq!(place.record(), None);
        assert!(place.stopped_services().is_empty());

        let record = pc.install(FIRST);
        place.note_stopped(&["midisrv".to_owned()]).unwrap();
        place.prepare_folders().unwrap();
        assert_eq!(place.record(), Some(record));
        assert_eq!(place.stopped_services(), ["midisrv"]);
    }

    #[test]
    fn what_another_program_wrote_over_our_values_stays() {
        let pc = Pc::new();
        pc.install(FIRST);
        pc.write(FIRST, plan::EFFECT_NAME, Data::text("{another program's}"));
        pc.uninstall();

        let key = plan::effects_key(FIRST).unwrap();
        let current = pc.place.registry.read(&key, plan::EFFECT_NAME).unwrap();
        assert_eq!(current, Some(Data::text("{another program's}")));
    }

    #[test]
    fn values_that_an_update_wiped_come_back_with_a_repair() {
        let pc = Pc::new();
        let before = pc.snapshot();
        pc.install(SECOND);
        pc.delete(SECOND, plan::EFFECT_NAME);
        pc.delete(SECOND, plan::MODES_NAME);
        assert!(pc.place.registered_on().unwrap().is_empty());

        pc.install(SECOND);
        assert_eq!(pc.place.registered_on().unwrap(), [SECOND]);
        pc.uninstall();
        assert_eq!(pc.snapshot(), before);
    }

    #[test]
    fn an_effect_that_lost_its_mode_is_not_complete_until_a_repair() {
        let pc = Pc::new();
        pc.install(SECOND);
        assert_eq!(pc.place.complete_on().unwrap(), [SECOND]);
        pc.delete(SECOND, plan::MODES_NAME);
        assert_eq!(pc.place.registered_on().unwrap(), [SECOND]);
        assert!(pc.place.complete_on().unwrap().is_empty());

        pc.install(SECOND);
        assert_eq!(pc.place.complete_on().unwrap(), [SECOND]);
    }

    #[test]
    fn a_microphone_that_left_the_registry_does_not_stop_an_uninstall() {
        let pc = Pc::new();
        pc.install(FIRST);
        let key = plan::effects_key(FIRST).unwrap();
        pc.scratch.registry.delete_tree(&key).unwrap();

        pc.uninstall();
        assert!(!pc.place.registry.has_key(&key).unwrap());
    }

    #[test]
    fn a_good_state_file_is_kept_and_a_damaged_one_is_made_again() {
        let pc = Pc::new();
        let quiet = ChainParams { output_gain_db: -12.0, ..Default::default() };
        drop(StateWriter::create(&pc.place.state_file, &quiet).unwrap());
        pc.install(FIRST);
        let kept = StateWriter::open(&pc.place.state_file).unwrap();
        assert_eq!(kept.read_params(), Ok(quiet));
        drop(kept);

        fs::write(&pc.place.state_file, "damaged").unwrap();
        pc.install(FIRST);
        let made = StateWriter::open(&pc.place.state_file).unwrap();
        assert_eq!(made.read_params(), Ok(ChainParams::default()));
    }

    #[test]
    fn an_uninstall_leaves_the_gpu_off_wherever_the_switch_is_kept() {
        let pc = Pc::new();
        let sound = ChainParams {
            bypass: true,
            output_gain_db: -12.0,
            ..Default::default()
        };
        let with_gpu = ChainParams { gpu_enabled: true, ..sound };
        drop(StateWriter::create(&pc.place.state_file, &with_gpu).unwrap());
        let settings_file = pc.folder.path().join("settings.toml");
        let settings = Settings {
            bypass: true,
            gpu_enabled: false,
            microphone_id: Some(MicrophoneId(FIRST.to_owned())),
        };
        let saved = Settings { gpu_enabled: true, ..settings.clone() };
        saved.save(&settings_file).unwrap();

        pc.install(FIRST);
        for _ in 0..2 {
            assert!(pc.place.switch_gpu_off().is_none());
            switch_off_in(&settings_file).unwrap();
            pc.uninstall();
            let kept = StateWriter::open(&pc.place.state_file).unwrap();
            assert_eq!(kept.read_params(), Ok(sound));
            assert_eq!(Settings::load(&settings_file).unwrap(), settings);
        }
    }

    #[test]
    fn a_missing_or_damaged_file_with_the_switch_is_no_trouble() {
        let pc = Pc::new();
        let settings_file = pc.folder.path().join("settings.toml");
        assert!(pc.place.switch_gpu_off().is_none());
        switch_off_in(&settings_file).unwrap();
        assert!(!pc.place.state_file.exists());
        assert!(!settings_file.exists());

        for damage in [&b"damaged"[..], b"\xFF is no text"] {
            for file in [&pc.place.state_file, &settings_file] {
                fs::write(file, damage).unwrap();
            }
            assert!(pc.place.switch_gpu_off().is_none());
            switch_off_in(&settings_file).unwrap();
            for file in [&pc.place.state_file, &settings_file] {
                assert_eq!(fs::read(file).unwrap(), damage);
            }
        }
    }

    #[test]
    fn a_switch_that_cannot_be_turned_off_in_the_settings_is_told() {
        let pc = Pc::new();
        let settings_file = pc.folder.path().join("settings.toml");
        let saved = Settings { gpu_enabled: true, ..Default::default() };
        saved.save(&settings_file).unwrap();
        // The new file is written there first, and a folder is in its way.
        fs::create_dir(settings_file.with_extension("new")).unwrap();

        let reason = switch_off_in(&settings_file).unwrap_err().to_string();
        assert!(reason.contains("settings.toml"), "{reason}");
    }

    #[test]
    fn a_state_file_that_cannot_be_written_now_is_told_while_the_gpu_is_on_in_it() {
        use std::os::windows::fs::OpenOptionsExt;

        const NOBODY_ELSE: u32 = 0;
        const ONLY_READERS: u32 = 1;

        for gpu_enabled in [true, false] {
            let pc = Pc::new();
            let state_file = &pc.place.state_file;
            let params = ChainParams { gpu_enabled, ..Default::default() };
            drop(StateWriter::create(state_file, &params).unwrap());
            let is_left = || pc.place.switch_gpu_off().is_some();

            set_read_only(state_file, true);
            let is_told = is_left();
            set_read_only(state_file, false);
            assert_eq!(is_told, gpu_enabled);

            for (share, expected) in [(ONLY_READERS, gpu_enabled), (NOBODY_ELSE, true)] {
                let mut only_reading = fs::OpenOptions::new();
                let open = only_reading.read(true).share_mode(share).open(state_file);
                let is_told = is_left();
                drop(open.unwrap());
                assert_eq!(is_told, expected, "shared with {share}");
            }

            assert!(!is_left());
            let state = StateWriter::open(state_file).unwrap();
            assert_eq!(state.read_params(), Ok(ChainParams::default()));
        }
    }

    #[test]
    fn a_settings_file_that_cannot_be_read_now_is_told() {
        use std::os::windows::fs::OpenOptionsExt;

        let pc = Pc::new();
        let settings_file = pc.folder.path().join("settings.toml");
        let saved = Settings { gpu_enabled: true, ..Default::default() };
        saved.save(&settings_file).unwrap();
        let mut only_ours = fs::OpenOptions::new();
        let open = only_ours.read(true).share_mode(0).open(&settings_file);

        assert!(switch_off_in(&settings_file).is_err());
        drop(open.unwrap());
        switch_off_in(&settings_file).unwrap();
        assert!(!Settings::load(&settings_file).unwrap().gpu_enabled);
    }

    #[test]
    fn a_missing_gpu_file_is_made_and_a_good_one_is_kept() {
        let pc = Pc::new();
        let gpu_file = exchange_file(&pc.place.state_file);
        assert!(!gpu_file.exists());
        pc.install(FIRST);
        Exchange::open(&gpu_file).unwrap();

        // The last byte belongs to a sample, so it says nothing about the file.
        let mut used = fs::read(&gpu_file).unwrap();
        *used.last_mut().unwrap() = 7;
        fs::write(&gpu_file, &used).unwrap();
        pc.install(FIRST);
        assert!(fs::read(&gpu_file).unwrap() == used);
        fs::write(&gpu_file, "damaged").unwrap();
        pc.install(FIRST);
        Exchange::open(&gpu_file).unwrap();

        pc.uninstall();
        assert!(gpu_file.exists());
    }

    #[test]
    fn a_gpu_file_that_cannot_be_made_does_not_stop_an_install() {
        for is_folder in [false, true] {
            let pc = Pc::new();
            let gpu_file = exchange_file(&pc.place.state_file);
            if is_folder {
                fs::create_dir_all(&gpu_file).unwrap();
            } else {
                fs::write(&gpu_file, "damaged").unwrap();
                set_read_only(&gpu_file, true);
            }

            pc.install(FIRST);
            assert!(pc.place.make_gpu_file().is_err());
            assert_eq!(pc.place.complete_on().unwrap(), [FIRST]);
            if !is_folder {
                set_read_only(&gpu_file, false);
            }
        }
    }

    pub(in crate::setup) fn set_read_only(path: &Path, is_read_only: bool) {
        let mut rights = fs::metadata(path).unwrap().permissions();
        rights.set_readonly(is_read_only);
        fs::set_permissions(path, rights).unwrap();
    }

    #[test]
    fn the_start_at_logon_goes_and_a_missing_helper_is_no_trouble() {
        let pc = Pc::new();
        let program = std::env::current_exe().unwrap();
        for has_gpu_file in [false, true] {
            if has_gpu_file {
                pc.install(FIRST);
            }
            set_run_value(&pc.place.helper_run_value, "a command").unwrap();
            for _ in 0..2 {
                assert!(pc.place.end_helper(&program).is_empty());
                assert!(!has_run_value(&pc.place.helper_run_value));
            }
        }
    }

    fn has_run_value(name: &str) -> bool {
        let listed = Command::new("reg.exe")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
            ])
            .arg(name)
            .output();

        listed.unwrap().status.success()
    }

    #[test]
    fn a_running_helper_is_ended_and_one_of_another_program_is_not() {
        let pc = Pc::new();
        pc.install(FIRST);
        let gpu_file = exchange_file(&pc.place.state_file);
        let mut helper = start_helper(&gpu_file);
        let program = std::env::current_exe().unwrap();
        let left = pc.place.end_helper(&pc.source);
        let left: Vec<&str> = left.iter().map(|left| left.what.as_str()).collect();
        assert_eq!(left, ["the GPU helper"]);
        assert!(helper.try_wait().unwrap().is_none());

        assert!(pc.place.end_helper(&program).is_empty());
        helper.wait().unwrap();
        Helper::open(&gpu_file, &pc.place.helper_run_value).unwrap();
    }

    #[test]
    fn a_helper_of_another_program_that_is_about_to_end_is_not_told() {
        let pc = Pc::new();
        pc.install(FIRST);
        let mut helper = start_helper(&exchange_file(&pc.place.state_file));

        drop(helper.stdin.take());
        assert!(pc.place.end_helper(&pc.source).is_empty());
        helper.wait().unwrap();
    }

    const HELPER_VARIABLE: &str = "MIC_SETTINGS_SETUP_TEST_GPU_FILE";
    const READY: &str = "the helper is there";

    fn start_helper(gpu_file: &Path) -> Child {
        let mut helper = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("setup::place::tests::a_helper_for_the_test_that_ends_one")
            .env(HELPER_VARIABLE, gpu_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(helper.stdout.take().unwrap()).lines();
        assert!(lines.any(|line| line.unwrap() == READY));

        helper
    }

    /// Does nothing by itself. The other test runs it in a process of its own.
    #[test]
    fn a_helper_for_the_test_that_ends_one() {
        let Some(gpu_file) = std::env::var_os(HELPER_VARIABLE) else {
            return;
        };
        let _helper = Helper::open(Path::new(&gpu_file), "mic-settings-setup-test").unwrap();
        println!("\n{READY}");

        // Ends by itself when the test that started it is gone.
        let _ = std::io::stdin().read(&mut [0]);
        // Nobody reads our output any more, and the test harness would complain.
        std::process::exit(0);
    }

    #[test]
    fn a_library_that_is_still_open_is_named_and_the_next_uninstall_deletes_it() {
        use std::os::windows::fs::OpenOptionsExt;

        let pc = Pc::new();
        let before = pc.snapshot();
        pc.install(FIRST);
        let open = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&pc.place.library)
            .unwrap();
        let left = pc.place.take_away();
        assert_eq!(left.len(), 1);
        assert!(left[0].what.ends_with(LIBRARY_NAME));
        assert!(pc.place.record().is_some(), "the backup is still needed");
        assert_eq!(pc.snapshot(), before);

        drop(open);
        pc.uninstall();
    }

    #[test]
    fn services_stopped_by_a_dead_run_are_remembered_until_they_run_again() {
        let pc = Pc::new();
        let place = &pc.place;
        assert!(place.stopped_services().is_empty());
        let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        let (first, second): (Vec<_>, Vec<_>) =
            (names(&["midisrv", "Audiosrv"]), names(&["Audiosrv"]));
        place.note_stopped(&first).unwrap();
        place.note_stopped(&second).unwrap();
        assert_eq!(place.stopped_services(), ["Audiosrv", "midisrv"]);

        place.keep_stopped(&["midisrv".to_owned()]).unwrap();
        assert_eq!(place.stopped_services(), ["midisrv"]);
        place.keep_stopped(&[]).unwrap();
        assert!(place.stopped_services().is_empty());
    }

    #[test]
    fn a_normal_user_writes_to_the_state_file_and_not_to_the_dll_or_the_backup() {
        let pc = Pc::new();
        let place = &pc.place;
        // All of these were there before us, with rights of their own.
        let new_library = place.library.with_extension("new");
        fs::create_dir_all(place.library_folder()).unwrap();
        fs::write(&new_library, "planted").unwrap();
        drop(StateWriter::create(&place.state_file, &pc.params).unwrap());
        let _ = Access::SharedFile.apply_to(&new_library);
        let _ = Access::AdministratorsOnly.apply_to(&place.state_file);
        fs::write(exchange_file(&place.state_file), "planted").unwrap();
        let _ = Access::AdministratorsOnly.apply_to(&exchange_file(&place.state_file));
        let prepared = place.prepare_folders();
        let installed = place.put_in_place(&microphone(FIRST), &pc.job());
        if !is_elevated().unwrap() {
            assert!(prepared.is_err(), "nobody else may hand a folder over");
            assert!(installed.is_err(), "nobody else may hand a file over");
            return;
        }
        prepared.unwrap();
        installed.unwrap();
        place.make_gpu_file().unwrap();

        as_normal_user(|| {
            let changes = |path: &Path| fs::OpenOptions::new().append(true).open(path).is_ok();
            for file in [&place.library, &place.record_file()] {
                assert!(fs::read(file).is_ok(), "{} can't be read", file.display());
                assert!(!changes(file), "{} can be changed", file.display());
                assert!(fs::write(file.with_file_name("new"), "planted").is_err());
            }
            assert!(changes(&place.state_file));
            assert!(changes(&exchange_file(&place.state_file)));
            fs::write(place.data_folder().join("new"), "a new state file").unwrap();
        });
    }

    #[test]
    fn a_link_in_place_of_a_folder_is_refused() {
        let folder = TestFolder::new();
        let link = folder.path().join("link");
        refuse_link(folder.path()).unwrap();
        // The standard library only makes links that need more rights than a test has.
        let made = Command::new("cmd.exe")
            .args(["/c", "mklink", "/J"])
            .args([&link, folder.path()])
            .output();
        assert!(made.unwrap().status.success());

        assert!(matches!(refuse_link(&link), Err(Reason::Link(_))));
        fs::remove_dir(&link).unwrap();
    }

    #[test]
    fn a_second_setup_has_to_wait_for_the_first() {
        let pc = Pc::new();
        let turn = pc.place.take_turn().unwrap();
        assert!(matches!(pc.place.take_turn(), Err(Reason::AlreadyRunning)));

        drop(turn);
        pc.place.take_turn().unwrap();
    }
}
