use std::f64::consts::{PI, SQRT_2};

use crate::ramp::{lerp, ramp_position};
use crate::{FRAME_SAMPLES, Frame, SAMPLE_RATE_HZ};

/// Far below anything a mic can pick up, far above where denormals start.
const SILENCE: f64 = 1.0e-20;
/// 100 ms, long enough for all but the narrowest low bands to settle.
const HISTORY_FRAMES: usize = 10;

/// A state-variable filter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FilterShape {
    warped_frequency: f64,
    damping: f64,
    input_mix: f64,
    band_mix: f64,
    low_mix: f64,
}

impl FilterShape {
    /// Butterworth, 12 dB per octave.
    pub(crate) fn highpass(frequency_hz: f32) -> Self {
        Self {
            warped_frequency: warp(frequency_hz),
            damping: SQRT_2,
            input_mix: 1.0,
            band_mix: -SQRT_2,
            low_mix: -1.0,
        }
    }

    pub(crate) fn low_shelf(frequency_hz: f32, gain_db: f32, q: f32) -> Self {
        let root_gain = root_gain(gain_db);
        let damping = 1.0 / f64::from(q);

        Self {
            warped_frequency: warp(frequency_hz) / root_gain.sqrt(),
            damping,
            input_mix: 1.0,
            band_mix: damping * (root_gain - 1.0),
            low_mix: root_gain * root_gain - 1.0,
        }
    }

    pub(crate) fn peak(frequency_hz: f32, gain_db: f32, q: f32) -> Self {
        let root_gain = root_gain(gain_db);
        let damping = 1.0 / (f64::from(q) * root_gain);

        Self {
            warped_frequency: warp(frequency_hz),
            damping,
            input_mix: 1.0,
            band_mix: damping * (root_gain * root_gain - 1.0),
            low_mix: 0.0,
        }
    }

    pub(crate) fn high_shelf(frequency_hz: f32, gain_db: f32, q: f32) -> Self {
        let root_gain = root_gain(gain_db);
        let damping = 1.0 / f64::from(q);

        Self {
            warped_frequency: warp(frequency_hz) * root_gain.sqrt(),
            damping,
            input_mix: root_gain * root_gain,
            band_mix: damping * (1.0 - root_gain) * root_gain,
            low_mix: 1.0 - root_gain * root_gain,
        }
    }

    /// The same filter without its effect, so switching it is a ramp like any other.
    pub(crate) fn flat(self) -> Self {
        Self {
            input_mix: 1.0,
            band_mix: 0.0,
            low_mix: 0.0,
            ..self
        }
    }

    fn is_flat(&self) -> bool {
        self.input_mix == 1.0 && self.band_mix == 0.0 && self.low_mix == 0.0
    }

    fn feedback(&self) -> f64 {
        1.0 / (1.0 + self.warped_frequency * (self.warped_frequency + self.damping))
    }
}

fn warp(frequency_hz: f32) -> f64 {
    (PI * f64::from(frequency_hz) / f64::from(SAMPLE_RATE_HZ)).tan()
}

/// The square root of the linear gain.
fn root_gain(gain_db: f32) -> f64 {
    10.0_f64.powf(f64::from(gain_db) / 40.0)
}

#[derive(Debug, Clone, Copy, Default)]
struct FilterState {
    band: f64,
    low: f64,
}

#[derive(Debug)]
pub(crate) struct Filter {
    state: FilterState,
    /// The last input, as a ring.
    history: Box<[Frame; HISTORY_FRAMES]>,
    oldest_frame: usize,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            state: FilterState::default(),
            history: Box::new([[0.0; FRAME_SAMPLES]; HISTORY_FRAMES]),
            oldest_frame: 0,
        }
    }
}

impl Filter {
    pub(crate) fn process_frame(
        &mut self,
        frame: &mut Frame,
        from: &FilterShape,
        to: &FilterShape,
    ) {
        let input = *frame;
        if from.is_flat() && to.is_flat() {
            self.state = FilterState::default();
        } else if from == to {
            let feedback = to.feedback();
            for sample in frame {
                *sample = self.state.process_sample(*sample, to, feedback);
            }
        } else {
            self.crossfade(frame, from, to);
        }

        self.history[self.oldest_frame] = input;
        self.oldest_frame = (self.oldest_frame + 1) % HISTORY_FRAMES;
    }

    pub(crate) fn reset(&mut self) {
        self.state = FilterState::default();
        self.history.fill([0.0; FRAME_SAMPLES]);
    }

    fn crossfade(&mut self, frame: &mut Frame, from: &FilterShape, to: &FilterShape) {
        let (from_feedback, to_feedback) = (from.feedback(), to.feedback());
        let mut from_state = std::mem::take(&mut self.state);
        // The old state bursts in the new shape, so the new one hears the past again.
        let (newer, older) = self.history.split_at(self.oldest_frame);
        for sample in older.iter().chain(newer).flatten() {
            self.state.process_sample(*sample, to, to_feedback);
        }

        for (index, sample) in frame.iter_mut().enumerate() {
            let old = from_state.process_sample(*sample, from, from_feedback);
            let new = self.state.process_sample(*sample, to, to_feedback);
            *sample = lerp(old, new, ramp_position(index));
        }
    }
}

impl FilterState {
    fn process_sample(&mut self, sample: f32, shape: &FilterShape, feedback: f64) -> f32 {
        let input = f64::from(sample);
        let high = input - self.low;
        let band = feedback * (self.band + shape.warped_frequency * high);
        let low = self.low + shape.warped_frequency * band;
        self.band = 2.0 * band - self.band;
        self.low = 2.0 * low - self.low;
        // Both or none, one state alone at zero would leave the other stuck.
        if self.band.abs() + self.low.abs() < SILENCE {
            *self = Self::default();
        }

        let output = shape.input_mix * input + shape.band_mix * band + shape.low_mix * low;
        if output.abs() < SILENCE {
            0.0
        } else {
            output as f32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocation_count::allocator_calls;

    struct Cookbook {
        b: [f64; 3],
        a: [f64; 3],
    }

    impl Cookbook {
        fn response_db(&self, frequency_hz: f64) -> f64 {
            let w = 2.0 * PI * frequency_hz / 48_000.0;
            let power = |c: &[f64; 3]| {
                let re = c[0] + c[1] * w.cos() + c[2] * (2.0 * w).cos();
                let im = c[1] * w.sin() + c[2] * (2.0 * w).sin();
                re * re + im * im
            };

            10.0 * (power(&self.b) / power(&self.a)).log10()
        }

        fn highpass(frequency_hz: f64, q: f64) -> Self {
            let (cos, alpha) = angles(frequency_hz, q);

            Self {
                b: [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0],
                a: [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
            }
        }

        fn peak(frequency_hz: f64, gain_db: f64, q: f64) -> Self {
            let (cos, alpha) = angles(frequency_hz, q);
            let a = 10.0_f64.powf(gain_db / 40.0);

            Self {
                b: [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
                a: [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
            }
        }

        fn shelf(frequency_hz: f64, gain_db: f64, q: f64, side: f64) -> Self {
            let (cos, alpha) = angles(frequency_hz, q);
            let cos = side * cos;
            let a = 10.0_f64.powf(gain_db / 40.0);
            let slope = 2.0 * a.sqrt() * alpha;

            Self {
                b: [
                    a * ((a + 1.0) - (a - 1.0) * cos + slope),
                    side * 2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - slope),
                ],
                a: [
                    (a + 1.0) + (a - 1.0) * cos + slope,
                    side * -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - slope,
                ],
            }
        }
    }

    fn angles(frequency_hz: f64, q: f64) -> (f64, f64) {
        let w = 2.0 * PI * frequency_hz / 48_000.0;
        (w.cos(), w.sin() / (2.0 * q))
    }

    fn measured_response_db(shape: &FilterShape, frequency_hz: f64) -> f64 {
        let mut filter = Filter::default();
        let (mut re, mut im) = (0.0, 0.0);
        for frame_index in 0..200 {
            let mut frame = [0.0; FRAME_SAMPLES];
            if frame_index == 0 {
                frame[0] = 1.0;
            }

            filter.process_frame(&mut frame, shape, shape);
            for (index, sample) in frame.iter().enumerate() {
                let sample_index = (frame_index * FRAME_SAMPLES + index) as f64;
                let angle = 2.0 * PI * frequency_hz * sample_index / 48_000.0;
                re += f64::from(*sample) * angle.cos();
                im += f64::from(*sample) * angle.sin();
            }
        }

        10.0 * (re * re + im * im).log10()
    }

    fn assert_follows(shape: &FilterShape, formula: &Cookbook, name: &str) {
        for frequency_hz in [30.0, 80.0, 250.0, 1_000.0, 4_000.0, 12_000.0, 20_000.0] {
            let measured = measured_response_db(shape, frequency_hz);
            let expected = formula.response_db(frequency_hz);
            assert!(
                (measured - expected).abs() < 0.01,
                "{name} at {frequency_hz} Hz: {measured} dB, formula says {expected} dB"
            );
        }
    }

    #[test]
    fn the_highpass_follows_its_formula() {
        for frequency_hz in [20.0, 80.0, 300.0] {
            let formula = Cookbook::highpass(f64::from(frequency_hz), 0.5_f64.sqrt());
            assert_follows(&FilterShape::highpass(frequency_hz), &formula, "high-pass");
        }
    }

    #[test]
    fn the_highpass_is_3_db_down_at_its_frequency() {
        let measured = measured_response_db(&FilterShape::highpass(80.0), 80.0);
        assert!((measured + 3.0103).abs() < 0.01, "{measured} dB");
    }

    #[test]
    fn every_eq_band_follows_its_formula() {
        for (hz, db, q) in [
            (100.0, 6.0, 0.7),
            (1_000.0, -18.0, 0.1),
            (9_000.0, 18.0, 10.0),
        ] {
            let (hz_wide, db_wide, q_wide) = (f64::from(hz), f64::from(db), f64::from(q));

            let formula = Cookbook::shelf(hz_wide, db_wide, q_wide, 1.0);
            assert_follows(&FilterShape::low_shelf(hz, db, q), &formula, "low shelf");

            let formula = Cookbook::peak(hz_wide, db_wide, q_wide);
            assert_follows(&FilterShape::peak(hz, db, q), &formula, "peak");

            let formula = Cookbook::shelf(hz_wide, db_wide, q_wide, -1.0);
            assert_follows(&FilterShape::high_shelf(hz, db, q), &formula, "high shelf");
        }
    }

    #[test]
    fn a_flat_filter_changes_no_sample() {
        let shape = FilterShape::peak(1_000.0, 12.0, 1.0).flat();
        let input: Frame = std::array::from_fn(|n| (n as f32 * 0.37).sin());
        let mut output = input;
        Filter::default().process_frame(&mut output, &shape, &shape);

        assert_eq!(output, input);
    }

    #[test]
    fn a_filter_that_rings_out_reaches_exact_zero() {
        let shape = FilterShape::peak(20.0, 18.0, 10.0);
        let mut filter = Filter::default();
        filter.process_frame(&mut [1.0; FRAME_SAMPLES], &shape, &shape);
        for _ in 0..3_000 {
            let mut frame = [0.0; FRAME_SAMPLES];
            filter.process_frame(&mut frame, &shape, &shape);
            assert!(
                frame
                    .iter()
                    .all(|sample| *sample == 0.0 || sample.is_normal())
            );
        }

        assert_eq!((filter.state.band, filter.state.low), (0.0, 0.0));
    }

    #[test]
    fn filtering_never_allocates() {
        let mut filter = Filter::default();
        let mut frame = [0.5; FRAME_SAMPLES];
        let low = FilterShape::highpass(20.0);
        let high = FilterShape::highpass(300.0);

        assert_eq!(
            allocator_calls(|| filter.process_frame(&mut frame, &low, &high)),
            0
        );
        assert_eq!(
            allocator_calls(|| filter.process_frame(&mut frame, &high, &high)),
            0
        );
    }
}
