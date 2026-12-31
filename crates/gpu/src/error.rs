use std::io;
use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum GpuError {
    #[error("could not open the GPU file {path}")]
    Open { path: PathBuf, source: io::Error },
    #[error("{path} is not a GPU file of this version")]
    WrongFile { path: PathBuf },
    #[error("another GPU helper is already running")]
    AlreadyRunning,
    #[error("{action} failed")]
    System {
        action: &'static str,
        source: io::Error,
    },
}

/// Names the failed step. Takes the errors of `std` and of `windows`.
#[cfg(windows)]
pub(crate) fn failed<E: Into<io::Error>>(action: &'static str) -> impl FnOnce(E) -> GpuError {
    move |error| GpuError::System { action, source: error.into() }
}
