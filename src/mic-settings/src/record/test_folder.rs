use std::path::{Path, PathBuf};
use std::{env, fs, process};

use hound::{WavReader, WavSpec};

/// A folder of its own for one test, removed again when the test is over.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        Self(env::temp_dir().join(format!("mic-settings-{name}-{}", process::id())))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn read_back(path: &Path) -> (WavSpec, Vec<f32>) {
    let mut reader = WavReader::open(path).unwrap();
    let samples = reader.samples().map(Result::unwrap).collect();

    (reader.spec(), samples)
}
