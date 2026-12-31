use std::f64::consts::PI;

use mic_settings_dsp::{Complex, FRAME_SAMPLES, Remover, RemoverControls, Stft};

use crate::features::{Bands, Features};
use crate::network::Network;
use crate::weights::{WINDOW_SAMPLES, WeightError, WeightFile};

pub(crate) const BUILT_IN: &[u8] = include_bytes!("../weights.bin");

/// No microphone gives this, and the squares of larger samples would overflow.
const MAX_SAMPLE: f32 = 1.0e6;

/// Our small network: a gain for every band, and a short filter on the lowest bins.
pub struct SelectiveRemover {
    stft: Stft,
    /// The last frame and this one.
    recent: Box<[f32]>,
    features: Features,
    network: Network,
    bands: Bands,
    /// The low bins of the last frames, this one first.
    low_spectra: Box<[Complex<f32>]>,
    low_bins: usize,
    was_on: bool,
}

impl SelectiveRemover {
    /// For a normal thread. The weights that were compiled in.
    pub fn built_in() -> Self {
        Self::from_weights(BUILT_IN).expect("the built-in weights pass the tests")
    }

    /// For a normal thread.
    pub fn from_weights(file: &[u8]) -> Result<Self, WeightError> {
        let mut file = WeightFile::read(file)?;
        let sizes = file.sizes;

        Ok(Self {
            stft: Stft::new(&training_window(), FRAME_SAMPLES)
                .expect("half a sine wave overlaps to one"),
            recent: vec![0.0; WINDOW_SAMPLES].into(),
            features: Features::new(&sizes),
            network: Network::read(&mut file),
            bands: Bands::new(&file.band_centres),
            low_spectra: vec![Complex::default(); sizes.taps * sizes.low_bins].into(),
            low_bins: sizes.low_bins,
            was_on: false,
        })
    }
}

impl Remover for SelectiveRemover {
    fn latency_samples(&self) -> u32 {
        self.stft.latency_samples() as u32
    }

    fn process_frame(&mut self, frame: &mut [f32; FRAME_SAMPLES], controls: &RemoverControls) {
        let (last_frame, this_frame) = self.recent.split_at_mut(FRAME_SAMPLES);
        last_frame.copy_from_slice(this_frame);
        for (kept, sample) in this_frame.iter_mut().zip(&*frame) {
            let is_sane = sample.abs() <= MAX_SAMPLE;
            *kept = if is_sane { *sample } else { 0.0 };
        }

        let spectrum = self.stft.analyze(this_frame);
        let older = self.low_spectra.len() - self.low_bins;
        self.low_spectra.copy_within(..older, self.low_bins);
        self.low_spectra[..self.low_bins].copy_from_slice(&spectrum[..self.low_bins]);

        let features = self
            .features
            .read(&self.recent, spectrum, &self.bands, controls);
        let decision = self.network.run(features);
        let is_on = controls.remove_keyboard || controls.remove_mouse || controls.remove_hiss;
        if is_on {
            self.bands.apply(decision.band_gains, spectrum);
            let taps = decision.filter.as_chunks::<2>().0;
            let filter = taps.chunks_exact(self.low_bins);
            for (taps, low) in filter.zip(self.low_spectra.chunks_exact(self.low_bins)) {
                for ((value, [real, imaginary]), low) in spectrum.iter_mut().zip(taps).zip(low) {
                    *value += Complex::new(*real, *imaginary) * low;
                }
            }
        }

        // Two windows always overlap, and that fades every change of the switches over one frame.
        self.stft.synthesize(frame);
        if !is_on && !self.was_on {
            frame.copy_from_slice(&self.recent[..FRAME_SAMPLES]);
        }
        self.was_on = is_on;
    }

    fn reset(&mut self) {
        self.stft.reset();
        self.recent.fill(0.0);
        self.network.reset();
        self.low_spectra.fill(Complex::default());
        self.was_on = false;
    }
}

/// Half a sample off `sqrt_hann_window`, and the network only knows this one.
pub(crate) fn training_window() -> Vec<f32> {
    let step = PI / WINDOW_SAMPLES as f64;
    (0..WINDOW_SAMPLES)
        .map(|n| ((n as f64 + 0.5) * step).sin() as f32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocation_count::allocator_calls;
    use crate::golden::{INPUT, SMALL_WEIGHTS, floats};

    const ALL_ON: RemoverControls = RemoverControls {
        remove_keyboard: true,
        remove_mouse: true,
        remove_hiss: true,
        use_gpu: false,
    };
    const ALL_OFF: RemoverControls = RemoverControls {
        remove_keyboard: false,
        remove_mouse: false,
        remove_hiss: false,
        use_gpu: false,
    };

    #[test]
    fn a_frame_never_allocates_or_frees() {
        let input = floats(INPUT);
        let frames = input.as_chunks::<FRAME_SAMPLES>().0;
        for file in [BUILT_IN, SMALL_WEIGHTS] {
            let mut remover = SelectiveRemover::from_weights(file).unwrap();
            for controls in [ALL_ON, ALL_ON, ALL_OFF, ALL_OFF, ALL_ON] {
                let mut frame = frames[0];
                let calls = allocator_calls(|| remover.process_frame(&mut frame, &controls));
                assert_eq!(calls, 0, "{controls:?}");
            }

            let mut bad = [f32::NAN; FRAME_SAMPLES];
            assert_eq!(
                allocator_calls(|| remover.process_frame(&mut bad, &ALL_ON)),
                0
            );
            assert_eq!(allocator_calls(|| remover.reset()), 0);
        }
    }

    /// The small network with weights that let its memory fade by half with every silent frame.
    fn fading_network() -> Vec<u8> {
        const FIRST_WEIGHT: usize = 8 + 4 * (12 + 20);
        const FEATURES: usize = 95;
        const HIDDEN: usize = 24;
        const FIRST_BLOCK_LEVEL: usize = 20 + 2 * 32;
        const FIRST_GRU: usize = (FEATURES + 1) * HIDDEN;
        let mut file = SMALL_WEIGHTS.to_vec();
        file[FIRST_WEIGHT..].fill(0);
        for unit in 0..HIDDEN {
            let level = unit * FEATURES + FIRST_BLOCK_LEVEL;
            let level_bias = FEATURES * HIDDEN + unit;
            let fresh = FIRST_GRU + (2 * HIDDEN + unit) * HIDDEN + unit;
            for weight in [level, level_bias, fresh] {
                file[FIRST_WEIGHT + 4 * weight..][..4].copy_from_slice(&1.0_f32.to_le_bytes());
            }
        }

        file
    }

    #[test]
    fn thirty_seconds_of_silence_after_sound_leave_no_denormal() {
        let input = floats(INPUT);
        let fading = fading_network();
        for file in [BUILT_IN, SMALL_WEIGHTS, &fading] {
            let mut remover = SelectiveRemover::from_weights(file).unwrap();
            for frame in input.as_chunks::<FRAME_SAMPLES>().0 {
                remover.process_frame(&mut frame.clone(), &ALL_ON);
            }
            assert!(remover.network.memories().any(|value| value.abs() > 0.1));

            for frame_index in 0..3_000 {
                let mut frame = [0.0; FRAME_SAMPLES];
                remover.process_frame(&mut frame, &ALL_ON);

                let spectra = remover.low_spectra.iter();
                let spectra = spectra.flat_map(|value| [&value.re, &value.im]);
                let states = remover.network.memories().chain(&remover.recent);
                let mut values = states.chain(spectra).chain(&frame);
                assert!(
                    !values.any(|value| value.is_subnormal()),
                    "silent frame {frame_index}"
                );
            }
        }
    }
}
