/// Shorter holes come from a busy machine, and there the recording goes on.
const LONGEST_HOLE_NS: u64 = 100_000_000;

/// Finds the first cycle after a pause, by the clock that PipeWire hands to every cycle.
#[derive(Default)]
pub(crate) struct PauseWatch {
    /// When the last cycle was over, or nothing before the first one.
    expected_ns: Option<u64>,
}

impl PauseWatch {
    /// Did nobody record for a while before this cycle?
    pub(crate) fn is_new_recording(
        &mut self,
        start_ns: u64,
        samples: u64,
        sample_rate_hz: u32,
    ) -> bool {
        let length_ns = samples.saturating_mul(1_000_000_000) / u64::from(sample_rate_hz.max(1));
        let expected_ns = self.expected_ns.replace(start_ns.saturating_add(length_ns));

        expected_ns.is_some_and(|expected| start_ns.saturating_sub(expected) > LONGEST_HOLE_NS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_cycle_after_a_pause_starts_a_new_recording() {
        let mut watch = PauseWatch::default();
        let mut is_new =
            |start_ms: u64, samples| watch.is_new_recording(start_ms * 1_000_000, samples, 48_000);

        assert!(!is_new(5_000, 48));
        assert!(!is_new(5_001, 8_160));
        assert!(!is_new(5_171, 480));
        assert!(!is_new(5_181 + 100, 480), "a hole");
        assert!(is_new(5_291 + 101, 480), "a pause");
        assert!(!is_new(5_402, 480));
        assert!(!is_new(3_000, 480), "a clock of another driver");
        assert!(!is_new(3_010, 480));
    }

    #[test]
    fn a_cycle_without_a_rate_or_with_an_absurd_length_is_no_crash() {
        let mut watch = PauseWatch::default();
        assert!(!watch.is_new_recording(u64::MAX, u64::MAX, 0));
        assert!(!watch.is_new_recording(0, 0, 0));
    }
}
