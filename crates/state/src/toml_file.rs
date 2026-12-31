use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TomlFileError {
    #[error("could not read {path}")]
    Read { path: PathBuf, source: io::Error },
    #[error("{path} is refused: {reason}")]
    Refused {
        path: PathBuf,
        reason: toml::de::Error,
    },
    #[error("could not turn the values into TOML")]
    Encode(#[from] toml::ser::Error),
    #[error("could not write {path}")]
    Write { path: PathBuf, source: io::Error },
}

pub(crate) fn load<T: DeserializeOwned>(path: &Path) -> Result<T, TomlFileError> {
    let text = std::fs::read_to_string(path)
        .map_err(|source| TomlFileError::Read { path: path.to_owned(), source })?;

    toml::from_str(&text).map_err(|reason| TomlFileError::Refused { path: path.to_owned(), reason })
}

/// Creates the folder when it's missing. A crash leaves the old file, never half a new one.
pub(crate) fn save(path: &Path, value: &impl Serialize) -> Result<(), TomlFileError> {
    let text = toml::to_string(value)?;

    replace_file(path, &text)
        .map_err(|source| TomlFileError::Write { path: path.to_owned(), source })
}

fn replace_file(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }

    let new_file = path.with_extension("new");
    let replaced = std::fs::write(&new_file, text).and_then(|()| std::fs::rename(&new_file, path));
    if replaced.is_err() {
        // Why it wasn't replaced says more than why this one stays.
        let _ = std::fs::remove_file(&new_file);
    }

    replaced
}
