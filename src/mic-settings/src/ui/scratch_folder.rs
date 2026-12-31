use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::{env, fs, io, process};

/// An empty folder that goes away with its owner.
pub struct ScratchFolder(PathBuf);

impl ScratchFolder {
    pub fn new() -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("mic-settings-demo-{}-{number}", process::id()));
        fs::create_dir_all(&path)?;

        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchFolder {
    fn drop(&mut self) {
        // Windows refuses while a mapping is still open, the temp folder can keep it.
        let _ = fs::remove_dir_all(&self.0);
    }
}
