use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::exchange::Exchange;

/// A folder with a GPU file, and an event name that no other test has.
pub(crate) struct TestFolder {
    path: PathBuf,
    pub(crate) event_name: String,
}

impl TestFolder {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("mic-settings-gpu-test-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(&name);
        std::fs::create_dir_all(&path).unwrap();
        let folder = Self { path, event_name: format!(r"Global\{name}") };
        Exchange::create(&folder.gpu_file()).unwrap();

        folder
    }

    pub(crate) fn gpu_file(&self) -> PathBuf {
        self.path.join("gpu.bin")
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        // Windows refuses while a mapping is still open, the temp folder can keep it.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
