use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Context;
use mic_settings_state::StateReader;

/// The window mends a broken state file, and that is over well within this.
const PATIENCE: Duration = Duration::from_secs(1);

/// Reads `gpu_enabled` from the state file.
pub struct GpuSwitch {
    state_file: PathBuf,
    last_good_look: Option<Instant>,
}

impl GpuSwitch {
    pub fn new(state_file: &Path) -> Self {
        Self {
            state_file: state_file.to_owned(),
            last_good_look: None,
        }
    }

    /// Stays on while the file is broken for a moment, but not when it already was at first.
    pub fn is_on(&mut self, now: Instant) -> anyhow::Result<bool> {
        match self.read() {
            Ok(is_on) => {
                self.last_good_look = Some(now);
                Ok(is_on)
            }
            Err(_)
                if self
                    .last_good_look
                    .is_some_and(|good| now < good + PATIENCE) =>
            {
                Ok(true)
            }
            Err(error) => Err(error),
        }
    }

    /// Opens the file anew each time, a deleted one would stay readable for us.
    fn read(&self) -> anyhow::Result<bool> {
        let params = StateReader::open(&self.state_file)?
            .read_params()
            .with_context(|| format!("could not read {}", self.state_file.display()))?;

        Ok(params.gpu_enabled)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::gpu_helper::test_folder::TestFolder;

    #[test]
    fn the_switch_follows_the_state_file() {
        let folder = TestFolder::new();
        let mut switch = GpuSwitch::new(&folder.state_file());
        let now = Instant::now();
        for gpu_enabled in [true, false, true] {
            folder.switch_gpu(gpu_enabled);
            assert_eq!(switch.is_on(now).unwrap(), gpu_enabled);
        }
    }

    #[test]
    fn a_state_file_that_is_no_good_from_the_start_is_an_error_at_once() {
        let folder = TestFolder::new();
        let mut switch = GpuSwitch::new(&folder.state_file());
        assert!(switch.is_on(Instant::now()).is_err());

        fs::write(folder.state_file(), "broken").unwrap();
        assert!(switch.is_on(Instant::now()).is_err());
    }

    #[test]
    fn a_state_file_may_be_gone_or_broken_for_a_moment_only() {
        let folder = TestFolder::new();
        let mut switch = GpuSwitch::new(&folder.state_file());
        let mut now = Instant::now();
        let breaks: [fn(&Path); 2] = [
            |state_file| fs::remove_file(state_file).unwrap(),
            |state_file| fs::write(state_file, "broken").unwrap(),
        ];
        for break_file in breaks {
            folder.switch_gpu(true);
            assert!(switch.is_on(now).unwrap());
            break_file(&folder.state_file());
            assert!(
                switch
                    .is_on(now + PATIENCE - Duration::from_millis(1))
                    .unwrap()
            );

            // It came back in time, so the next break has all of the patience again.
            folder.switch_gpu(true);
            now += PATIENCE;
            assert!(switch.is_on(now).unwrap());
            break_file(&folder.state_file());
            assert!(switch.is_on(now + PATIENCE / 2).unwrap());
            assert!(switch.is_on(now + PATIENCE).is_err());
            now += PATIENCE;
        }
    }
}
