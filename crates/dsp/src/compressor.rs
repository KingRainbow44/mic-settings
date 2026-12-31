use crate::params::CompressorParams;
use crate::ramp::{db_to_linear, lerp, ramp_position};
use crate::{Frame, SAMPLE_RATE_HZ};

/// A cut this small is none, and stopping here keeps denormals away.
const NO_REDUCTION_DB: f32 = 1.0e-6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CompressorShape {
    /// 1 when switched on and 0 when off, anything between only while it ramps.
    activity: f32,
    threshold_db: f32,
    /// How many dB come off for each dB above the threshold.
    slope: f32,
    attack_step: f32,
    release_step: f32,
    makeup_db: f32,
}

impl CompressorShape {
    pub(crate) fn new(enabled: bool, params: &CompressorParams) -> Self {
        Self {
            activity: if enabled { 1.0 } else { 0.0 },
            threshold_db: params.threshold_db,
            slope: 1.0 - 1.0 / params.ratio,
            attack_step: smoothing_step(params.attack_ms),
            release_step: smoothing_step(params.release_ms),
            makeup_db: params.makeup_db,
        }
    }

    fn between(from: &Self, to: &Self, position: f32) -> Self {
        Self {
            activity: lerp(from.activity, to.activity, position),
            threshold_db: lerp(from.threshold_db, to.threshold_db, position),
            slope: lerp(from.slope, to.slope, position),
            attack_step: lerp(from.attack_step, to.attack_step, position),
            release_step: lerp(from.release_step, to.release_step, position),
            makeup_db: lerp(from.makeup_db, to.makeup_db, position),
        }
    }
}

/// How far one sample moves toward its target, for 63% of the way in `time_ms`.
fn smoothing_step(time_ms: f32) -> f32 {
    let time_samples = time_ms * SAMPLE_RATE_HZ as f32 / 1_000.0;
    -(-1.0 / time_samples).exp_m1()
}

#[derive(Debug, Default)]
pub(crate) struct Compressor {
    /// Rises at once and falls with the release.
    held_reduction_db: f32,
    /// Follows the held value with the attack, but never cuts deeper than it.
    reduction_db: f32,
}

impl Compressor {
    /// Returns the deepest cut of the frame in dB, 0 or negative and without the makeup.
    pub(crate) fn process_frame(
        &mut self,
        frame: &mut Frame,
        from: &CompressorShape,
        to: &CompressorShape,
    ) -> f32 {
        if from.activity == 0.0 && to.activity == 0.0 {
            *self = Self::default();
            return 0.0;
        }

        let mut deepest_db = 0.0_f32;
        for (index, sample) in frame.iter_mut().enumerate() {
            let shape = CompressorShape::between(from, to, ramp_position(index));
            let reduction_db = self.follow(*sample, &shape);
            deepest_db = deepest_db.max(shape.activity * reduction_db);
            *sample *= db_to_linear(shape.activity * (shape.makeup_db - reduction_db));
        }

        0.0 - deepest_db
    }

    fn follow(&mut self, sample: f32, shape: &CompressorShape) -> f32 {
        let level_db = 20.0 * sample.abs().log10();
        let wanted_db = (level_db - shape.threshold_db).max(0.0) * shape.slope;
        let released_db =
            self.held_reduction_db + (wanted_db - self.held_reduction_db) * shape.release_step;
        self.held_reduction_db = flush_reduction(wanted_db.max(released_db));

        let missing_db = self.held_reduction_db - self.reduction_db;
        let attacked_db = self.reduction_db + missing_db * shape.attack_step;
        // The held value already fell with the release, so we don't slow it down again.
        self.reduction_db = flush_reduction(attacked_db.min(self.held_reduction_db));

        self.reduction_db
    }
}

fn flush_reduction(reduction_db: f32) -> f32 {
    if reduction_db < NO_REDUCTION_DB {
        0.0
    } else {
        reduction_db
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FRAME_SAMPLES;
    use crate::allocation_count::allocator_calls;

    const PARAMS: CompressorParams = CompressorParams {
        threshold_db: -20.0,
        ratio: 4.0,
        attack_ms: 5.0,
        release_ms: 100.0,
        makeup_db: 0.0,
    };

    fn settled_gain_db(params: &CompressorParams, level_db: f32) -> f32 {
        let shape = CompressorShape::new(true, params);
        let level = db_to_linear(level_db);
        let mut compressor = Compressor::default();
        let mut frame = [level; FRAME_SAMPLES];
        for _ in 0..200 {
            frame = [level; FRAME_SAMPLES];
            compressor.process_frame(&mut frame, &shape, &shape);
        }

        20.0 * (frame[FRAME_SAMPLES - 1] / level).log10()
    }

    #[test]
    fn a_steady_level_lands_on_the_ratio_line() {
        for (level_db, expected_db) in [(0.0, -15.0), (-12.0, -6.0), (-20.0, 0.0), (-50.0, 0.0)] {
            let gain_db = settled_gain_db(&PARAMS, level_db);
            assert!(
                (gain_db - expected_db).abs() < 0.01,
                "{level_db} dB in: {gain_db} dB"
            );
        }
    }

    #[test]
    fn makeup_adds_to_the_whole_curve() {
        let params = CompressorParams { makeup_db: 6.0, ..PARAMS };
        for (level_db, expected_db) in [(-12.0, 0.0), (-50.0, 6.0)] {
            let gain_db = settled_gain_db(&params, level_db);
            assert!(
                (gain_db - expected_db).abs() < 0.01,
                "{level_db} dB in: {gain_db} dB"
            );
        }
    }

    #[test]
    fn the_attack_is_63_percent_done_after_its_time() {
        let shape = CompressorShape::new(true, &PARAMS);
        let mut frame = [1.0; FRAME_SAMPLES];
        Compressor::default().process_frame(&mut frame, &shape, &shape);

        let attack_samples = 240;
        let gain_db = 20.0 * frame[attack_samples - 1].log10();
        assert!((gain_db + 15.0 * 0.632).abs() < 0.02, "{gain_db} dB");
    }

    #[test]
    fn the_release_is_63_percent_done_after_its_time() {
        let shape = CompressorShape::new(true, &CompressorParams { attack_ms: 0.1, ..PARAMS });
        let mut compressor = Compressor::default();
        compressor.process_frame(&mut [1.0; FRAME_SAMPLES], &shape, &shape);

        let mut frame = [0.0; FRAME_SAMPLES];
        for _ in 0..10 {
            frame = [0.01; FRAME_SAMPLES];
            compressor.process_frame(&mut frame, &shape, &shape);
        }

        let gain_db = 20.0 * (frame[FRAME_SAMPLES - 1] / 0.01).log10();
        assert!((gain_db + 15.0 * 0.368).abs() < 0.05, "{gain_db} dB");
    }

    #[test]
    fn a_slow_attack_does_not_stretch_the_release() {
        for (attack_ms, release_ms) in [(100.0, 10.0), (100.0, 100.0), (50.0, 50.0), (5.0, 120.0)] {
            let params = CompressorParams { attack_ms, release_ms, ..PARAMS };
            let shape = CompressorShape::new(true, &params);
            let mut compressor = Compressor::default();
            for _ in 0..200 {
                compressor.process_frame(&mut [1.0; FRAME_SAMPLES], &shape, &shape);
            }

            let mut gains_db = Vec::new();
            for _ in 0..50 {
                let mut frame = [0.01; FRAME_SAMPLES];
                compressor.process_frame(&mut frame, &shape, &shape);
                gains_db.extend(frame.map(|sample| 20.0 * (sample / 0.01).log10()));
            }
            let released = gains_db.iter().position(|gain_db| *gain_db > -15.0 * 0.368);
            let released_ms = released.unwrap() as f32 / 48.0;
            assert!(
                (released_ms / release_ms - 1.0).abs() < 0.02,
                "attack {attack_ms} ms, release {release_ms} ms: took {released_ms} ms"
            );
        }
    }

    #[test]
    fn the_meter_reports_the_cut_without_the_makeup() {
        let shape = CompressorShape::new(true, &CompressorParams { makeup_db: 9.0, ..PARAMS });
        let mut compressor = Compressor::default();
        let mut reduction_db = 0.0;
        for _ in 0..200 {
            reduction_db = compressor.process_frame(&mut [1.0; FRAME_SAMPLES], &shape, &shape);
        }

        assert!((reduction_db + 15.0).abs() < 0.01, "{reduction_db} dB");
    }

    #[test]
    fn a_switched_off_compressor_changes_nothing() {
        let shape = CompressorShape::new(false, &CompressorParams { makeup_db: 24.0, ..PARAMS });
        let mut frame = [1.0; FRAME_SAMPLES];
        let reduction_db = Compressor::default().process_frame(&mut frame, &shape, &shape);

        assert_eq!(frame, [1.0; FRAME_SAMPLES]);
        assert_eq!(reduction_db, 0.0);
    }

    #[test]
    fn a_compressor_that_releases_reaches_exact_zero() {
        let shape = CompressorShape::new(true, &PARAMS);
        let mut compressor = Compressor::default();
        compressor.process_frame(&mut [1.0; FRAME_SAMPLES], &shape, &shape);
        for _ in 0..1_500 {
            compressor.process_frame(&mut [0.0; FRAME_SAMPLES], &shape, &shape);
        }

        assert_eq!(
            (compressor.held_reduction_db, compressor.reduction_db),
            (0.0, 0.0)
        );
    }

    #[test]
    fn compressing_never_allocates() {
        let off = CompressorShape::new(false, &PARAMS);
        let on = CompressorShape::new(true, &PARAMS);
        let mut compressor = Compressor::default();
        let mut frame = [1.0; FRAME_SAMPLES];
        let calls = allocator_calls(|| {
            compressor.process_frame(&mut frame, &off, &on);
            compressor.process_frame(&mut frame, &on, &on);
            compressor.process_frame(&mut frame, &on, &off);
            compressor.process_frame(&mut frame, &off, &off);
        });

        assert_eq!(calls, 0);
    }
}
