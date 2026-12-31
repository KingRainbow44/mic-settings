use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Tells one file at a path from the next. Not by its times, every mapped write changes those.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    device: u64,
    inode: u64,
    bytes: u64,
}

impl FileIdentity {
    /// A path we can't look at counts as missing.
    fn at(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;

        Some(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            bytes: metadata.len(),
        })
    }
}

/// Looks at a file from time to time.
pub(crate) struct FileWatch<T> {
    path: PathBuf,
    look: fn(&Path) -> Option<T>,
    seen: Option<T>,
}

impl FileWatch<FileIdentity> {
    /// Notices when the file goes away, comes back, is replaced or gets another size.
    pub(crate) fn start(path: &Path) -> Self {
        Self::with(path, FileIdentity::at)
    }
}

impl FileWatch<Vec<u8>> {
    /// Notices other words too, so only for a small file. An inode comes back within a second.
    pub(crate) fn start_reading(path: &Path) -> Self {
        Self::with(path, |path| fs::read(path).ok())
    }
}

impl<T: PartialEq> FileWatch<T> {
    /// Start it before you open the file, or it misses a change in between.
    fn with(path: &Path, look: fn(&Path) -> Option<T>) -> Self {
        Self { path: path.to_owned(), look, seen: look(path) }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Is it another one than at the last call?
    pub(crate) fn has_changed(&mut self) -> bool {
        let now = (self.look)(&self.path);
        let has_changed = now != self.seen;
        self.seen = now;

        has_changed
    }
}

#[cfg(test)]
mod tests {
    use mic_settings_dsp::ChainParams;
    use mic_settings_state::{HostStatus, PassthroughReason, StateWriter};

    use super::*;
    use crate::sound_path::{SoundPath, build_remover};
    use crate::test_folder::TestFolder;

    /// The daemon's once-a-second check, and one block after it.
    fn check(
        watch: &mut FileWatch<FileIdentity>,
        sound: &mut SoundPath,
        input: &[f32],
    ) -> (bool, Vec<f32>) {
        let has_changed = watch.has_changed();
        if has_changed {
            sound.state_slot().offer(watch.path());
        }
        let mut output = vec![9.0; input.len()];
        sound.process(48_000, Some(input), &mut output);

        (has_changed, output)
    }

    #[test]
    fn a_deleted_file_gives_the_plain_microphone_and_a_new_one_the_chain() {
        let folder = TestFolder::new();
        let path = folder.path().join("state.bin");
        let quiet = ChainParams {
            remove_keyboard: false,
            remove_mouse: false,
            highpass_enabled: false,
            output_gain_db: -20.0,
            ..Default::default()
        };
        let mut writer = StateWriter::create(&path, &quiet).unwrap();
        let mut watch = FileWatch::start(&path);
        let mut sound = SoundPath::open(build_remover(), &path);
        let input = vec![0.25; 4800];
        let (has_changed, output) = check(&mut watch, &mut sound, &input);
        assert!(!has_changed);
        assert!((output[4799] - 0.025).abs() < 1.0e-3, "{}", output[4799]);

        writer.write_params(&quiet).unwrap();
        assert!(!check(&mut watch, &mut sound, &input).0, "only written to");

        fs::remove_file(&path).unwrap();
        assert!(check(&mut watch, &mut sound, &input).0);
        assert_eq!(
            check(&mut watch, &mut sound, &input),
            (false, input.clone())
        );

        let writer = StateWriter::create(&path, &quiet).unwrap();
        assert!(check(&mut watch, &mut sound, &input).0);
        let (has_changed, output) = check(&mut watch, &mut sound, &input);
        assert!(!has_changed);
        assert!((output[4799] - 0.025).abs() < 1.0e-3, "{}", output[4799]);
        assert_eq!(writer.read_report().host_status, HostStatus::Running);
    }

    #[test]
    fn a_file_that_gets_another_size_is_offered_again_in_place() {
        let folder = TestFolder::new();
        let path = folder.path().join("state.bin");
        fs::write(&path, "short").unwrap();
        let mut watch = FileWatch::start(&path);
        let mut sound = SoundPath::open(build_remover(), &path);
        let input = vec![0.25; 480];
        assert_eq!(
            check(&mut watch, &mut sound, &input),
            (false, input.clone())
        );

        let writer = StateWriter::create(&path, &ChainParams::default()).unwrap();
        assert!(check(&mut watch, &mut sound, &input).0);
        let report = writer.read_report();
        assert_eq!(report.host_status, HostStatus::Running);
        assert_eq!(report.passthrough_reason, PassthroughReason::None);
    }

    #[test]
    fn other_words_of_the_same_length_are_a_change() {
        let folder = TestFolder::new();
        let path = folder.path().join("settings.toml");
        fs::write(&path, "one").unwrap();
        let mut watch = FileWatch::start_reading(&path);
        assert!(!watch.has_changed());
        fs::write(&path, "two").unwrap();

        assert!(watch.has_changed());
        assert!(!watch.has_changed());
        fs::remove_file(&path).unwrap();
        assert!(watch.has_changed());
        fs::write(&path, "two").unwrap();
        assert!(watch.has_changed());
    }

    #[test]
    fn a_file_that_is_renamed_into_place_is_another_one() {
        let folder = TestFolder::new();
        let (path, new_file) = (folder.path().join("a.toml"), folder.path().join("a.new"));
        fs::write(&path, "one").unwrap();
        let mut watch = FileWatch::start(&path);
        fs::write(&new_file, "two").unwrap();
        fs::rename(new_file, &path).unwrap();

        assert!(watch.has_changed());
        assert!(!watch.has_changed());
    }
}
