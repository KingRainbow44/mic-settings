use crate::Frame;

/// What `removed_db` shows when nothing is left.
const REMOVED_FLOOR_DB: f32 = -120.0;

/// Measured over the last whole frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChainMeters {
    pub input_peak: f32,
    pub input_rms: f32,
    pub output_peak: f32,
    pub output_rms: f32,
    /// What the remover and the strength took off together, from -120 to 0.
    pub removed_db: f32,
    /// The deepest cut of the compressor, 0 or negative and without the makeup.
    pub compressor_reduction_db: f32,
}

pub(crate) fn peak_and_rms(frame: &Frame) -> (f32, f32) {
    let peak = frame
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    let rms = (energy(frame) / frame.len() as f64).sqrt();

    (peak, rms as f32)
}

pub(crate) fn removed_db(before: &Frame, after: &Frame) -> f32 {
    let (before, after) = (energy(before), energy(after));
    if before == 0.0 {
        return 0.0;
    }

    let change_db = 10.0 * (after / before).log10();
    (change_db as f32).clamp(REMOVED_FLOOR_DB, 0.0)
}

/// In `f64`, because the square of a wild sample overflows an `f32`.
fn energy(frame: &Frame) -> f64 {
    frame
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FRAME_SAMPLES;
    use crate::allocation_count::allocator_calls;

    #[test]
    fn a_sine_reads_its_amplitude_and_its_rms() {
        let frame = std::array::from_fn(|n| -0.5 * (n as f32 * std::f32::consts::TAU / 48.0).sin());
        let (peak, rms) = peak_and_rms(&frame);

        assert!((peak - 0.5).abs() < 1.0e-6, "peak {peak}");
        assert!((rms - 0.353_553).abs() < 1.0e-5, "rms {rms}");
    }

    #[test]
    fn the_largest_finite_samples_keep_the_meters_finite() {
        let (peak, rms) = peak_and_rms(&[f32::MAX; FRAME_SAMPLES]);
        assert!(peak.is_finite() && rms.is_finite());
    }

    #[test]
    fn removed_db_is_the_drop_in_level() {
        let before = [0.5; FRAME_SAMPLES];
        let tenth = removed_db(&before, &[0.05; FRAME_SAMPLES]);

        assert!((tenth + 20.0).abs() < 1.0e-4, "{tenth} dB");
        assert_eq!(removed_db(&before, &before), 0.0);
    }

    #[test]
    fn removed_db_stays_finite_and_never_positive() {
        let (silence, sound) = ([0.0; FRAME_SAMPLES], [0.5; FRAME_SAMPLES]);

        assert_eq!(removed_db(&sound, &silence), -120.0);
        assert_eq!(removed_db(&silence, &silence), 0.0);
        assert_eq!(removed_db(&silence, &sound), 0.0);
    }

    #[test]
    fn metering_never_allocates() {
        let frame = [0.5; FRAME_SAMPLES];
        let calls = allocator_calls(|| {
            std::hint::black_box((peak_and_rms(&frame), removed_db(&frame, &frame)));
        });

        assert_eq!(calls, 0);
    }
}
