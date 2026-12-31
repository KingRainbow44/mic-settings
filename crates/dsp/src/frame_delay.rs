use crate::{FRAME_SAMPLES, Frame};

/// Holds back whole frames by a fixed number of samples.
#[derive(Debug)]
pub(crate) struct FrameDelay {
    /// The samples still to come out, with room for one new frame behind them.
    samples: Box<[f32]>,
}

impl FrameDelay {
    pub(crate) fn new(delay_samples: usize) -> Self {
        Self {
            samples: vec![0.0; delay_samples + FRAME_SAMPLES].into(),
        }
    }

    pub(crate) fn process_frame(&mut self, frame: &mut Frame) {
        let delay_samples = self.samples.len() - FRAME_SAMPLES;
        self.samples[delay_samples..].copy_from_slice(frame);
        frame.copy_from_slice(&self.samples[..FRAME_SAMPLES]);
        self.samples.copy_within(FRAME_SAMPLES.., 0);
    }

    pub(crate) fn reset(&mut self) {
        self.samples.fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocation_count::allocator_calls;

    #[test]
    fn every_sample_comes_out_late_by_the_delay() {
        for delay_samples in [0, 1, 240, 480, 960] {
            let mut delay = FrameDelay::new(delay_samples);
            let mut output = Vec::new();
            for frame_index in 0..5 {
                let mut frame =
                    std::array::from_fn(|n| (frame_index * FRAME_SAMPLES + n + 1) as f32);
                delay.process_frame(&mut frame);
                output.extend(frame);
            }

            for (index, sample) in output.iter().enumerate() {
                assert_eq!(*sample, (index + 1).saturating_sub(delay_samples) as f32);
            }
        }
    }

    #[test]
    fn delaying_never_allocates() {
        let mut delay = FrameDelay::new(240);
        let mut frame = [0.5; FRAME_SAMPLES];

        assert_eq!(allocator_calls(|| delay.process_frame(&mut frame)), 0);
        assert_eq!(allocator_calls(|| delay.reset()), 0);
    }
}
