//! The sounds the user keeps under a name. K669 is built in and has no file.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use mic_settings_dsp::ChainParams;
use mic_settings_state::{Profile, TomlFileError};
use tracing::warn;

const BUILT_IN_NAME: &str = "K669";
const EXTENSION: &str = "toml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileName {
    BuiltIn,
    User(String),
}

impl ProfileName {
    pub fn as_str(&self) -> &str {
        match self {
            Self::BuiltIn => BUILT_IN_NAME,
            Self::User(name) => name,
        }
    }
}

/// One line of the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileChoice {
    pub name: ProfileName,
    pub title: String,
}

pub struct Profiles {
    folder: PathBuf,
    user_names: Vec<String>,
    current: ProfileName,
    /// The current profile as it is on disk.
    loaded: Profile,
    notice: Option<String>,
}

impl Profiles {
    /// No file keeps the name of the current profile, so we look for the one that sounds the same.
    pub fn open(folder: PathBuf, params: &ChainParams) -> Self {
        let user_names = names_in(&folder);
        let found = user_names.iter().find_map(|name| {
            let profile = Profile::load(&file_of(&folder, name)).ok()?;
            is_same(&profile, params).then(|| (ProfileName::User(name.clone()), profile))
        });
        let (current, loaded) = match found {
            Some(found) if !is_same(&Profile::k669(), params) => found,
            _ => (ProfileName::BuiltIn, Profile::k669()),
        };

        Self { folder, user_names, current, loaded, notice: None }
    }

    pub fn current(&self) -> &ProfileName {
        &self.current
    }

    pub fn is_changed(&self, params: &ChainParams) -> bool {
        !is_same(&self.loaded, params)
    }

    pub fn choices(&self, params: &ChainParams) -> Vec<ProfileChoice> {
        let user_names = self.user_names.iter().cloned().map(ProfileName::User);
        std::iter::once(ProfileName::BuiltIn)
            .chain(user_names)
            .map(|name| ProfileChoice { title: self.title(&name, params), name })
            .collect()
    }

    /// What went wrong with the last choice.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn check_name(&self, typed: &str) -> NameCheck {
        let name = typed.trim();
        let is = |other: &str| other.to_lowercase() == name.to_lowercase();

        if name.is_empty() {
            NameCheck::Empty
        } else if is(BUILT_IN_NAME) {
            NameCheck::BuiltIn
        } else if name.contains(is_forbidden) {
            NameCheck::BadCharacter
        } else if let Some(taken) = self.user_names.iter().find(|taken| is(taken)) {
            NameCheck::Taken(taken.clone())
        } else {
            NameCheck::Free(name.to_owned())
        }
    }

    pub fn load(&mut self, name: ProfileName) -> ProfileJob {
        self.job(Work::Load(name))
    }

    pub fn save(&mut self, name: String, profile: Profile) -> ProfileJob {
        self.job(Work::Save(name, profile))
    }

    /// Finds the files that came or went since the last job.
    pub fn list(&self) -> ProfileJob {
        ProfileJob { folder: self.folder.clone(), work: Work::List }
    }

    /// Takes what a job did, and hands out the profile that has to go into the sound.
    pub fn take(&mut self, answer: ProfileAnswer) -> Option<Profile> {
        self.user_names = answer.user_names;
        match answer.done {
            Done::Listed => None,
            Done::Loaded(name, Ok(profile)) => {
                self.current = name;
                self.loaded = profile;
                Some(profile)
            }
            Done::Loaded(name, Err(error)) => {
                self.notice = Some(load_failure(name.as_str(), &error));
                warn!("{:#}", anyhow::Error::from(error));
                None
            }
            Done::Saved(name, profile, Ok(())) => {
                self.current = ProfileName::User(name);
                self.loaded = profile;
                None
            }
            Done::Saved(name, _, Err(error)) => {
                self.notice = Some(format!(
                    "Could not save “{name}”. mic-settings cannot write to {}. Your settings are \
                     still in use.",
                    self.folder.display()
                ));
                warn!("{:#}", anyhow::Error::from(error));
                None
            }
        }
    }

    fn job(&mut self, work: Work) -> ProfileJob {
        self.notice = None;

        ProfileJob { folder: self.folder.clone(), work }
    }

    fn title(&self, name: &ProfileName, params: &ChainParams) -> String {
        if *name == self.current && self.is_changed(params) {
            return format!("{}, changed", name.as_str());
        }

        match name {
            ProfileName::BuiltIn => format!("{BUILT_IN_NAME} (built in)"),
            ProfileName::User(name) => name.clone(),
        }
    }
}

/// What a typed name would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameCheck {
    Empty,
    BuiltIn,
    BadCharacter,
    /// The name as the existing file has it.
    Taken(String),
    Free(String),
}

impl NameCheck {
    pub fn help(&self) -> String {
        match self {
            Self::Empty | Self::Free(_) => {
                "Holds everything under Remove and Tone. Bypass and the GPU switch are not part \
                 of it."
                    .to_owned()
            }
            Self::BuiltIn => {
                "K669 is built in and cannot be replaced. Pick another name.".to_owned()
            }
            Self::BadCharacter => "A name cannot contain \\ / : * ? \" < > |".to_owned(),
            Self::Taken(name) => format!("“{name}” exists. Saving replaces it."),
        }
    }

    pub fn button(&self) -> &'static str {
        match self {
            Self::Taken(_) => "Replace",
            _ => "Save",
        }
    }

    /// The name to save under, if there can be one.
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Taken(name) | Self::Free(name) => Some(name),
            Self::Empty | Self::BuiltIn | Self::BadCharacter => None,
        }
    }
}

/// Reads or writes a profile, away from the thread that draws.
pub struct ProfileJob {
    folder: PathBuf,
    work: Work,
}

enum Work {
    List,
    Load(ProfileName),
    Save(String, Profile),
}

pub struct ProfileAnswer {
    user_names: Vec<String>,
    done: Done,
}

enum Done {
    Listed,
    Loaded(ProfileName, Result<Profile, TomlFileError>),
    Saved(String, Profile, Result<(), TomlFileError>),
}

impl ProfileJob {
    pub fn run(self) -> ProfileAnswer {
        let folder = self.folder;
        let done = match self.work {
            Work::List => Done::Listed,
            Work::Load(name) => {
                let loaded = match &name {
                    ProfileName::BuiltIn => Ok(Profile::k669()),
                    ProfileName::User(user_name) => Profile::load(&file_of(&folder, user_name)),
                };
                Done::Loaded(name, loaded)
            }
            Work::Save(name, profile) => {
                let saved = profile.save(&file_of(&folder, &name));
                Done::Saved(name, profile, saved)
            }
        };

        ProfileAnswer { user_names: names_in(&folder), done }
    }
}

fn is_same(profile: &Profile, params: &ChainParams) -> bool {
    Profile::new(params).as_ref() == Ok(profile)
}

fn file_of(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{name}.{EXTENSION}"))
}

fn names_in(folder: &Path) -> Vec<String> {
    let files = match fs::read_dir(folder) {
        Ok(files) => files,
        Err(error) if error.kind() == ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            warn!("could not list the profiles: {error}");
            return Vec::new();
        }
    };

    let mut names: Vec<_> = files
        .flatten()
        .filter_map(|file| {
            let path = file.path();
            let is_profile = path.extension()? == EXTENSION && path.is_file();
            let name = path.file_stem()?.to_str()?;
            // A file of that name would look like the built-in one.
            let is_built_in = name.eq_ignore_ascii_case(BUILT_IN_NAME);
            (is_profile && !is_built_in).then(|| name.to_owned())
        })
        .collect();
    names.sort_by_key(|name| name.to_lowercase());

    names
}

fn is_forbidden(character: char) -> bool {
    character.is_control() || r#"\/:*?"<>|"#.contains(character)
}

fn load_failure(name: &str, error: &TomlFileError) -> String {
    let reason = match error {
        TomlFileError::Read { source, .. } if source.kind() == ErrorKind::NotFound => {
            "The file is gone.".to_owned()
        }
        TomlFileError::Refused { reason, .. } => {
            let field = bad_field(reason.message()).unwrap_or("A value");
            format!("{field} in the file is missing or out of range.")
        }
        _ => "The file cannot be read.".to_owned(),
    };

    format!("Could not load “{name}”. {reason} Nothing changed.")
}

/// The field in "missing field `ratio`", or in "eq[2].gain_db is 19, outside -18 to 18".
fn bad_field(message: &str) -> Option<&str> {
    let quoted = message.split('`').nth(1);
    let first_word = || {
        let (field, _) = message.split_once(" is ")?;
        (!field.contains(' ')).then_some(field)
    };

    quoted.or_else(first_word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::scratch_folder::ScratchFolder;

    struct Shelf {
        scratch: ScratchFolder,
        folder: PathBuf,
    }

    impl Shelf {
        fn new() -> Self {
            let scratch = ScratchFolder::new().unwrap();
            let folder = scratch.path().join("profiles");

            Self { scratch, folder }
        }

        fn keep(&self, name: &str, params: &ChainParams) {
            let profile = Profile::new(params).unwrap();
            profile.save(&file_of(&self.folder, name)).unwrap();
        }

        fn open(&self, params: &ChainParams) -> Profiles {
            Profiles::open(self.folder.clone(), params)
        }
    }

    fn quiet() -> ChainParams {
        ChainParams { strength: 0.5, ..Default::default() }
    }

    fn user(name: &str) -> ProfileName {
        ProfileName::User(name.to_owned())
    }

    fn titles(profiles: &Profiles, params: &ChainParams) -> Vec<String> {
        let choices = profiles.choices(params);
        choices.into_iter().map(|choice| choice.title).collect()
    }

    #[test]
    fn the_built_in_profile_is_first_and_the_others_are_by_name() {
        let shelf = Shelf::new();
        for name in ["voice", "Radio", "k669", "call"] {
            shelf.keep(name, &quiet());
        }
        fs::write(shelf.folder.join("notes.txt"), "no profile").unwrap();
        fs::create_dir(shelf.folder.join("folder.toml")).unwrap();

        let params = ChainParams::default();
        let profiles = shelf.open(&params);

        let expected = ["K669 (built in)", "call", "Radio", "voice"];
        assert_eq!(titles(&profiles, &params), expected);
    }

    #[test]
    fn without_a_folder_there_is_only_the_built_in_profile() {
        let shelf = Shelf::new();
        let params = ChainParams::default();

        assert_eq!(titles(&shelf.open(&params), &params), ["K669 (built in)"]);
        assert!(shelf.scratch.path().exists());
    }

    #[test]
    fn the_window_opens_on_the_profile_that_sounds_the_same() {
        let shelf = Shelf::new();
        shelf.keep("Voice", &quiet());

        let params = ChainParams { bypass: true, ..quiet() };
        let profiles = shelf.open(&params);

        assert_eq!(*profiles.current(), user("Voice"));
        assert!(!profiles.is_changed(&params));
        let changed = ChainParams { strength: 0.6, ..quiet() };
        assert_eq!(*shelf.open(&changed).current(), ProfileName::BuiltIn);
    }

    #[test]
    fn a_change_shows_in_the_title_and_the_way_back_takes_it_away() {
        let shelf = Shelf::new();
        let profiles = shelf.open(&ChainParams::default());

        assert_eq!(titles(&profiles, &quiet()), ["K669, changed"]);
        let bypassed = ChainParams {
            bypass: true,
            gpu_enabled: true,
            ..Default::default()
        };
        assert_eq!(titles(&profiles, &bypassed), ["K669 (built in)"]);
    }

    #[test]
    fn a_saved_profile_is_the_current_one_and_loads_again() {
        let shelf = Shelf::new();
        let mut profiles = shelf.open(&ChainParams::default());

        let profile = Profile::new(&quiet()).unwrap();
        let answer = profiles.save("Voice".to_owned(), profile).run();
        assert_eq!(profiles.take(answer), None);
        assert_eq!(*profiles.current(), user("Voice"));
        assert_eq!(titles(&profiles, &quiet()), ["K669 (built in)", "Voice"]);

        let answer = profiles.load(ProfileName::BuiltIn).run();
        assert_eq!(profiles.take(answer), Some(Profile::k669()));
        let answer = profiles.load(user("Voice")).run();
        assert_eq!(profiles.take(answer), Some(profile));
        assert_eq!(profiles.notice(), None);
    }

    #[test]
    fn a_name_is_checked_before_it_becomes_a_file() {
        let shelf = Shelf::new();
        shelf.keep("Voice", &quiet());
        let profiles = shelf.open(&ChainParams::default());

        for (typed, check) in [
            ("", NameCheck::Empty),
            ("   ", NameCheck::Empty),
            ("K669", NameCheck::BuiltIn),
            (" k669 ", NameCheck::BuiltIn),
            ("voice", NameCheck::Taken("Voice".to_owned())),
            (" Radio ", NameCheck::Free("Radio".to_owned())),
            ("a.b", NameCheck::Free("a.b".to_owned())),
            ("a\tb", NameCheck::BadCharacter),
            ("../a", NameCheck::BadCharacter),
        ] {
            assert_eq!(profiles.check_name(typed), check, "{typed:?}");
        }
        for character in r#"\/:*?"<>|"#.chars() {
            let check = profiles.check_name(&format!("a{character}b"));
            assert_eq!(check, NameCheck::BadCharacter, "{character}");
        }
    }

    #[test]
    fn only_a_usable_name_can_be_saved_and_a_taken_one_is_replaced() {
        let name = "Voice".to_owned();
        for (check, button, saved_as) in [
            (NameCheck::Empty, "Save", None),
            (NameCheck::BuiltIn, "Save", None),
            (NameCheck::BadCharacter, "Save", None),
            (NameCheck::Free(name.clone()), "Save", Some("Voice")),
            (NameCheck::Taken(name), "Replace", Some("Voice")),
        ] {
            assert_eq!(check.button(), button, "{check:?}");
            assert_eq!(check.name(), saved_as, "{check:?}");
        }
    }

    #[test]
    fn a_refused_file_names_its_bad_field_and_changes_nothing() {
        let shelf = Shelf::new();
        shelf.keep("Voice", &quiet());
        let file = file_of(&shelf.folder, "Voice");
        let good = fs::read_to_string(&file).unwrap();
        let mut profiles = shelf.open(&ChainParams::default());

        for (text, field) in [
            (good.replace("strength = 0.5", "strength = 1.5"), "strength"),
            (good.replace("strength = 0.5", ""), "strength"),
            (
                good.replace("ratio = 3.0", "ratio = 0.5"),
                "compressor.ratio",
            ),
            (
                good.replace("ratio = 3.0", "ratio = nan"),
                "compressor.ratio",
            ),
            (good.replacen("q = 1.0", "q = 11.0", 1), "eq[1].q"),
            (
                good.replace("strength = 0.5", "strength = \"it is loud\""),
                "A value",
            ),
            ("{ not toml".to_owned(), "A value"),
        ] {
            fs::write(&file, text).unwrap();
            let answer = profiles.load(user("Voice")).run();

            assert_eq!(profiles.take(answer), None);
            let expected = format!(
                "Could not load “Voice”. {field} in the file is missing or out of range. Nothing \
                 changed."
            );
            assert_eq!(profiles.notice(), Some(expected.as_str()));
            assert_eq!(*profiles.current(), ProfileName::BuiltIn);
        }
    }

    #[test]
    fn a_file_that_is_gone_leaves_the_list() {
        let shelf = Shelf::new();
        shelf.keep("Voice", &quiet());
        let params = ChainParams::default();
        let mut profiles = shelf.open(&params);
        fs::remove_file(file_of(&shelf.folder, "Voice")).unwrap();

        let answer = profiles.load(user("Voice")).run();
        assert_eq!(profiles.take(answer), None);

        let gone = "Could not load “Voice”. The file is gone. Nothing changed.";
        assert_eq!(profiles.notice(), Some(gone));
        assert_eq!(titles(&profiles, &params), ["K669 (built in)"]);
    }

    #[test]
    fn a_failed_save_names_the_folder_until_the_next_choice() {
        let shelf = Shelf::new();
        // A file where the folder should be.
        fs::write(&shelf.folder, "in the way").unwrap();
        let mut profiles = shelf.open(&ChainParams::default());

        let answer = profiles.save("Voice".to_owned(), Profile::k669()).run();
        profiles.take(answer);

        let expected = format!(
            "Could not save “Voice”. mic-settings cannot write to {}. Your settings are still in \
             use.",
            shelf.folder.display()
        );
        assert_eq!(profiles.notice(), Some(expected.as_str()));
        assert_eq!(*profiles.current(), ProfileName::BuiltIn);
        let _ = profiles.load(ProfileName::BuiltIn);
        assert_eq!(profiles.notice(), None);
    }
}
