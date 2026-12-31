use std::time::{Duration, Instant};

use crate::DeviceError;

/// A stream that moved nothing for this long is given up.
pub(crate) const PATIENCE: Duration = Duration::from_secs(3);

/// Remembers when sound last moved.
pub(crate) struct Progress(Instant);

impl Progress {
    pub(crate) fn start() -> Self {
        Self(Instant::now())
    }

    pub(crate) fn note(&mut self, moved_samples: usize, now: Instant) -> Result<(), DeviceError> {
        if moved_samples > 0 {
            self.0 = now;
        }
        if now.duration_since(self.0) > PATIENCE {
            return Err(DeviceError::Stalled);
        }

        Ok(())
    }

    #[cfg(windows)]
    pub(crate) fn age_samples(&self) -> usize {
        (self.0.elapsed().as_secs_f64() * f64::from(crate::STREAM_RATE_HZ)) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_stalls_after_three_seconds_without_sound_and_not_before() {
        let start = Instant::now();
        let mut progress = Progress(start);
        let at = |ms| start + Duration::from_millis(ms);

        assert_eq!(progress.note(0, at(3_000)), Ok(()));
        assert_eq!(progress.note(1, at(3_000)), Ok(()));
        assert_eq!(progress.note(0, at(6_000)), Ok(()));
        assert_eq!(progress.note(0, at(6_001)), Err(DeviceError::Stalled));
    }
}
