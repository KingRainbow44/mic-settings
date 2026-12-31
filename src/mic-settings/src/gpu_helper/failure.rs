use mic_settings_gpu::GpuError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Failure {
    #[error("another GPU helper is already running")]
    AlreadyRunning,
    #[error("could not use the files that the sound shares with us")]
    Files(#[source] anyhow::Error),
    #[error("could not start the network on the GPU")]
    NotStarted(#[source] anyhow::Error),
    #[error("the GPU stopped in the middle of the work")]
    Stopped(#[source] anyhow::Error),
}

impl Failure {
    /// 1 is any other error of the program and 2 a wrong command line, so ours start at 3.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::AlreadyRunning => 3,
            Self::Files(_) => 4,
            Self::NotStarted(_) => 5,
            Self::Stopped(_) => 6,
        }
    }
}

impl From<GpuError> for Failure {
    fn from(error: GpuError) -> Self {
        match error {
            GpuError::AlreadyRunning => Self::AlreadyRunning,
            error => Self::Files(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;

    #[test]
    fn every_failure_has_an_exit_code_of_its_own() {
        let failures = [
            Failure::from(GpuError::AlreadyRunning),
            Failure::from(GpuError::WrongFile { path: "gpu.bin".into() }),
            Failure::NotStarted(anyhow!("no card")),
            Failure::Stopped(anyhow!("the card is gone")),
        ];

        assert_eq!(failures.each_ref().map(Failure::exit_code), [3, 4, 5, 6]);
    }
}
