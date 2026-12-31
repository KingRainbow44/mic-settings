use std::io;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

const PREFIX: &str = "mic-settings-state-";
/// No run of the tests takes this long.
const OLDEST_IN_USE: Duration = Duration::from_secs(3_600);

/// An empty folder that goes away with the test.
pub(crate) struct TestFolder(PathBuf);

impl TestFolder {
    pub(crate) fn new() -> Self {
        static SWEEP: Once = Once::new();
        static NEXT: AtomicU32 = AtomicU32::new(0);
        // A run that was killed drops nothing, so the next one cleans up after it.
        SWEEP.call_once(|| {
            if let Err(error) = remove_old(&std::env::temp_dir(), SystemTime::now()) {
                eprintln!("old test folders stay: {error}");
            }
        });

        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("{PREFIX}{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();

        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    pub(crate) fn state_file(&self) -> PathBuf {
        self.0.join("state.bin")
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        // Windows refuses while a mapping is still open, a later run tries again.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn remove_old(parent: &Path, now: SystemTime) -> io::Result<()> {
    for entry in parent.read_dir()? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with(PREFIX) {
            continue;
        }

        let modified = entry.metadata().and_then(|metadata| metadata.modified());
        let is_old = modified.is_ok_and(|modified| {
            now.duration_since(modified)
                .is_ok_and(|age| age > OLDEST_IN_USE)
        });
        if is_old {
            // Another run may be sweeping too, and then it's already gone.
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }

    Ok(())
}

#[test]
fn only_old_folders_of_these_tests_are_swept() {
    let folder = TestFolder::new();
    let ours = folder.path().join(format!("{PREFIX}1-0"));
    let foreign = folder.path().join("another-program");
    for path in [&ours, &foreign] {
        std::fs::create_dir(path).unwrap();
        std::fs::write(path.join("state.bin"), "left").unwrap();
    }

    let now = SystemTime::now();
    remove_old(folder.path(), now).unwrap();
    assert!(ours.exists(), "another run may still use it");
    remove_old(folder.path(), now + 2 * OLDEST_IN_USE).unwrap();
    assert!(!ours.exists());
    assert!(foreign.exists());
}
