use std::path::PathBuf;
use std::process;
use std::sync::atomic::{AtomicU32, Ordering};

use mic_settings_dsp::ChainParams;
use mic_settings_gpu::{Exchange, exchange_file};
use mic_settings_state::StateWriter;

/// A folder with a GPU file, room for a state file, and an event name that no other test has.
pub struct TestFolder {
    pub path: PathBuf,
    pub event_name: String,
}

impl TestFolder {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("mic-settings-helper-test-{}-{number}", process::id());
        let path = std::env::temp_dir().join(&name);
        std::fs::create_dir_all(&path).unwrap();
        let folder = Self { path, event_name: format!(r"Global\{name}") };
        Exchange::create(&folder.gpu_file()).unwrap();

        folder
    }

    pub fn state_file(&self) -> PathBuf {
        self.path.join("state.bin")
    }

    pub fn gpu_file(&self) -> PathBuf {
        exchange_file(&self.state_file())
    }

    /// Makes the state file when it is missing or broken.
    pub fn switch_gpu(&self, gpu_enabled: bool) {
        let params = ChainParams { gpu_enabled, ..Default::default() };
        StateWriter::create(&self.state_file(), &params).unwrap();
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        // Windows refuses while a mapping is still open, the temp folder can keep it.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
