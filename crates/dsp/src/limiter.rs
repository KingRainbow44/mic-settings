use crate::Frame;
use crate::ramp::{lerp, ramp_position};

/// 100 ms to recover most of the way after a peak.
const RELEASE_SAMPLES: f64 = 4_800.0;

/// Turns the gain down on the very sample that would pass the ceiling, so it needs no delay.
#[derive(Debug)]
pub(crate) struct Limiter {
    /// In `f64`, because an `f32` stops creeping up just short of 1.
    gain_linear: f64,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { gain_linear: 1.0 }
    }
}

impl Limiter {
    pub(crate) fn process_frame(&mut self, frame: &mut Frame, from_ceiling: f32, to_ceiling: f32) {
        for (index, sample) in frame.iter_mut().enumerate() {
            let ceiling = lerp(from_ceiling, to_ceiling, ramp_position(index));
            let recovered = self.gain_linear + (1.0 - self.gain_linear) / RELEASE_SAMPLES;
            let allowed = f64::from(ceiling) / f64::from(sample.abs());
            self.gain_linear = recovered.min(allowed);

            let limited = (f64::from(*sample) * self.gain_linear) as f32;
            // Rounding can still land one step above the ceiling.
            *sample = limited.min(ceiling).max(-ceiling);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FRAME_SAMPLES;
    use crate::allocation_count::allocator_calls;

    const CEILING: f32 = 0.5;

    fn sine(amplitude: f32) -> Frame {
        std::array::from_fn(|n| amplitude * (n as f32 * std::f32::consts::TAU / 48.0).sin())
    }

    fn peak(frame: &Frame) -> f32 {
        frame
            .iter()
            .fold(0.0, |peak, sample| peak.max(sample.abs()))
    }

    #[test]
    fn the_ceiling_holds_on_full_scale_and_on_a_burst() {
        let mut limiter = Limiter::default();
        for amplitude in [0.01, 1.0, 0.01, 1_000.0, 1.0e6, 0.4] {
            let mut frame = sine(amplitude);
            limiter.process_frame(&mut frame, CEILING, CEILING);
            assert!(
                peak(&frame) <= CEILING,
                "{amplitude} came out at {}",
                peak(&frame)
            );
        }
    }

    #[test]
    fn the_ceiling_holds_on_every_sample_while_it_moves() {
        let mut frame = [1.0; FRAME_SAMPLES];
        Limiter::default().process_frame(&mut frame, 1.0, 0.25);

        for (index, sample) in frame.iter().enumerate() {
            assert!(*sample <= lerp(1.0, 0.25, ramp_position(index)));
        }
        assert_eq!(frame[FRAME_SAMPLES - 1], 0.25);
    }

    #[test]
    fn sound_under_the_ceiling_is_untouched() {
        let mut frame = sine(0.49);
        Limiter::default().process_frame(&mut frame, CEILING, CEILING);

        assert_eq!(frame, sine(0.49));
    }

    #[test]
    fn the_gain_comes_back_after_a_burst() {
        let mut limiter = Limiter::default();
        limiter.process_frame(&mut sine(4.0), CEILING, CEILING);

        let mut just_after = sine(0.1);
        limiter.process_frame(&mut just_after, CEILING, CEILING);
        assert!(
            peak(&just_after) < 0.03,
            "still held down, got {}",
            peak(&just_after)
        );

        let mut frame = sine(0.1);
        for _ in 0..500 {
            frame = sine(0.1);
            limiter.process_frame(&mut frame, CEILING, CEILING);
        }

        assert_eq!(frame, sine(0.1));
    }

    #[test]
    fn limiting_never_allocates() {
        let mut limiter = Limiter::default();
        let mut frame = sine(2.0);

        assert_eq!(
            allocator_calls(|| limiter.process_frame(&mut frame, 1.0, CEILING)),
            0
        );
    }
}
