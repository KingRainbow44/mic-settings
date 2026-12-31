use std::sync::Arc;

use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use thiserror::Error;

pub use realfft::num_complex::Complex;

/// The smallest overlap of the moved windows, relative to the largest, that we can still undo.
const MIN_RELATIVE_OVERLAP: f64 = 1.0e-6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum StftError {
    #[error("a hop of {hop_samples} samples does not fit a window of {window_samples}")]
    HopOutOfRange {
        hop_samples: usize,
        window_samples: usize,
    },
    #[error("windows moved by {hop_samples} samples do not add up to the whole signal")]
    Overlap { hop_samples: usize },
}

/// Turns a stream into spectra and back, one hop at a time.
pub struct Stft {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    hop_samples: usize,
    analysis_window: Box<[f32]>,
    synthesis_window: Box<[f32]>,
    recent_input: Box<[f32]>,
    windowed: Box<[f32]>,
    spectrum: Box<[Complex<f32>]>,
    pending_output: Box<[f32]>,
    scratch: Box<[Complex<f32>]>,
}

impl Stft {
    /// Works out the synthesis window, so an unchanged spectrum gives the input back.
    pub fn new(window: &[f32], hop_samples: usize) -> Result<Self, StftError> {
        let window_samples = window.len();
        if !(1..=window_samples).contains(&hop_samples) {
            return Err(StftError::HopOutOfRange { hop_samples, window_samples });
        }

        let synthesis_window = synthesis_window(window, hop_samples)?;
        let mut planner = RealFftPlanner::new();
        let forward = planner.plan_fft_forward(window_samples);
        let inverse = planner.plan_fft_inverse(window_samples);
        let scratch_len = forward.get_scratch_len().max(inverse.get_scratch_len());

        Ok(Self {
            hop_samples,
            analysis_window: window.into(),
            synthesis_window,
            recent_input: vec![0.0; window_samples].into(),
            windowed: vec![0.0; window_samples].into(),
            spectrum: vec![Complex::default(); forward.complex_len()].into(),
            pending_output: vec![0.0; window_samples].into(),
            scratch: vec![Complex::default(); scratch_len].into(),
            forward,
            inverse,
        })
    }

    pub fn hop_samples(&self) -> usize {
        self.hop_samples
    }

    /// How late `synthesize` gives back what `analyze` took in.
    pub fn latency_samples(&self) -> usize {
        self.analysis_window.len() - self.hop_samples
    }

    /// Takes exactly one hop. Change the spectrum in place, `synthesize` reads it from there.
    pub fn analyze(&mut self, hop: &[f32]) -> &mut [Complex<f32>] {
        let hop_start = self.latency_samples();
        self.recent_input.copy_within(self.hop_samples.., 0);
        self.recent_input[hop_start..].copy_from_slice(hop);
        for ((windowed, sample), weight) in self
            .windowed
            .iter_mut()
            .zip(&self.recent_input)
            .zip(&self.analysis_window)
        {
            *windowed = sample * weight;
        }

        self.forward
            .process_with_scratch(&mut self.windowed, &mut self.spectrum, &mut self.scratch)
            .expect("every buffer was sized for this transform");

        &mut self.spectrum
    }

    /// Fills exactly one hop, and leaves the spectrum as garbage.
    pub fn synthesize(&mut self, hop: &mut [f32]) {
        self.spectrum[0].im = 0.0;
        if self.windowed.len().is_multiple_of(2) {
            self.spectrum[self.windowed.len() / 2].im = 0.0;
        }

        self.inverse
            .process_with_scratch(&mut self.spectrum, &mut self.windowed, &mut self.scratch)
            .expect("every buffer was sized and the edge bins are real");
        for ((pending, sample), weight) in self
            .pending_output
            .iter_mut()
            .zip(&self.windowed)
            .zip(&self.synthesis_window)
        {
            *pending += sample * weight;
        }

        let kept_samples = self.latency_samples();
        hop.copy_from_slice(&self.pending_output[..self.hop_samples]);
        self.pending_output.copy_within(self.hop_samples.., 0);
        self.pending_output[kept_samples..].fill(0.0);
    }

    pub fn reset(&mut self) {
        self.recent_input.fill(0.0);
        self.pending_output.fill(0.0);
    }
}

/// The window that undoes the analysis window, its overlap and the scale of the transform.
fn synthesis_window(window: &[f32], hop_samples: usize) -> Result<Box<[f32]>, StftError> {
    let mut overlap = vec![0.0; hop_samples];
    for (index, weight) in window.iter().enumerate() {
        overlap[index % hop_samples] += f64::from(*weight) * f64::from(*weight);
    }

    let largest = overlap.iter().copied().fold(0.0, f64::max);
    let is_usable = |sum: &f64| sum.is_normal() && *sum >= largest * MIN_RELATIVE_OVERLAP;
    if !overlap.iter().all(is_usable) {
        return Err(StftError::Overlap { hop_samples });
    }

    let undo = |(index, weight): (usize, &f32)| {
        (f64::from(*weight) / (overlap[index % hop_samples] * window.len() as f64)) as f32
    };

    Ok(window.iter().enumerate().map(undo).collect())
}

/// Matches `torch.hann_window(window_samples).sqrt()`.
pub fn sqrt_hann_window(window_samples: usize) -> Vec<f32> {
    let step = std::f64::consts::PI / window_samples as f64;
    (0..window_samples)
        .map(|n| (n as f64 * step).sin() as f32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocation_count::allocator_calls;

    fn test_signal(samples: usize) -> Vec<f32> {
        let mut state = 0x2545_F491_u32;
        let noise = std::iter::repeat_with(|| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32 - 0.5
        });

        noise.take(samples).collect()
    }

    fn round_trip(stft: &mut Stft, input: &[f32]) -> Vec<f32> {
        let mut output = vec![0.0; input.len()];
        let hop_samples = stft.hop_samples();
        for (input_hop, output_hop) in input
            .chunks_exact(hop_samples)
            .zip(output.chunks_exact_mut(hop_samples))
        {
            stft.analyze(input_hop);
            stft.synthesize(output_hop);
        }

        output
    }

    #[test]
    fn synthesis_gives_the_input_back_after_the_reported_latency() {
        for (window_samples, hop_samples) in [
            (960, 480),
            (960, 240),
            (512, 128),
            (441, 147),
            (640, 480),
            (1000, 333),
        ] {
            let mut stft = Stft::new(&sqrt_hann_window(window_samples), hop_samples).unwrap();
            let latency_samples = stft.latency_samples();
            assert_eq!(latency_samples, window_samples - hop_samples);

            let input = test_signal(hop_samples * 40);
            let output = round_trip(&mut stft, &input);
            assert!(
                output[..latency_samples]
                    .iter()
                    .all(|sample| sample.abs() < 1.0e-6)
            );

            let worst = input.iter().zip(&output[latency_samples..]);
            let worst = worst.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            println!("window {window_samples}, hop {hop_samples}: worst error {worst:e}");
            assert!(
                worst < 1.0e-6,
                "window {window_samples}, hop {hop_samples}: {worst}"
            );
        }
    }

    #[test]
    fn a_plain_window_without_overlap_also_comes_back() {
        let mut stft = Stft::new(&[1.0; 480], 480).unwrap();
        let input = test_signal(4_800);
        let output = round_trip(&mut stft, &input);

        assert_eq!(stft.latency_samples(), 0);
        assert!(
            input
                .iter()
                .zip(&output)
                .all(|(a, b)| (a - b).abs() < 1.0e-6)
        );
    }

    #[test]
    fn a_sine_lands_in_its_bin() {
        let mut stft = Stft::new(&[1.0; 480], 480).unwrap();
        let sine: Vec<f32> = (0..480)
            .map(|n| (n as f32 * std::f32::consts::TAU / 48.0).cos())
            .collect();
        let spectrum = stft.analyze(&sine);

        assert_eq!(spectrum.len(), 241);
        for (bin, value) in spectrum.iter().enumerate() {
            let expected = if bin == 10 { 240.0 } else { 0.0 };
            assert!(
                (value - Complex::new(expected, 0.0)).norm() < 1.0e-2,
                "bin {bin}: {value}"
            );
        }
    }

    #[test]
    fn a_changed_spectrum_changes_the_sound() {
        let mut stft = Stft::new(&sqrt_hann_window(960), 480).unwrap();
        let input = test_signal(4_800);
        let mut output = Vec::new();
        for input_hop in input.as_chunks::<480>().0 {
            for value in stft.analyze(input_hop) {
                *value *= 0.5;
            }

            let mut output_hop = [0.0; 480];
            stft.synthesize(&mut output_hop);
            output.extend(output_hop);
        }

        assert!(
            input
                .iter()
                .zip(&output[480..])
                .all(|(a, b)| (a * 0.5 - b).abs() < 1.0e-6)
        );
    }

    #[test]
    fn a_first_and_last_bin_that_are_not_real_do_no_harm() {
        let mut stft = Stft::new(&sqrt_hann_window(960), 480).unwrap();
        let spectrum = stft.analyze(&[0.1; 480]);
        spectrum[0].im = 1.0;
        spectrum[480].im = 1.0;

        let mut hop = [0.0; 480];
        stft.synthesize(&mut hop);
        assert!(hop.iter().all(|sample| sample.abs() <= 0.1));
    }

    #[test]
    fn a_reset_forgets_the_sound() {
        let mut stft = Stft::new(&sqrt_hann_window(960), 240).unwrap();
        round_trip(&mut stft, &test_signal(2_400));
        stft.reset();

        assert!(
            round_trip(&mut stft, &[0.0; 2_400])
                .iter()
                .all(|sample| *sample == 0.0)
        );
    }

    #[test]
    fn a_window_that_cannot_be_undone_is_refused() {
        let too_far = StftError::HopOutOfRange { hop_samples: 961, window_samples: 960 };
        assert_eq!(Stft::new(&sqrt_hann_window(960), 961).err(), Some(too_far));

        let no_window = StftError::HopOutOfRange { hop_samples: 1, window_samples: 0 };
        assert_eq!(Stft::new(&[], 1).err(), Some(no_window));
        assert!(Stft::new(&[1.0; 4], 0).is_err());

        let gap = StftError::Overlap { hop_samples: 960 };
        assert_eq!(Stft::new(&sqrt_hann_window(960), 960).err(), Some(gap));
        assert!(Stft::new(&[f32::NAN; 960], 480).is_err());
    }

    #[test]
    fn the_stft_never_allocates_once_built() {
        for (window_samples, hop_samples) in [(960, 480), (441, 147)] {
            let mut stft = Stft::new(&sqrt_hann_window(window_samples), hop_samples).unwrap();
            let mut hop = vec![0.5; hop_samples];
            let calls = allocator_calls(|| {
                for _ in 0..3 {
                    stft.analyze(&hop);
                    stft.synthesize(&mut hop);
                }
                stft.reset();
            });

            assert_eq!(calls, 0);
        }
    }
}
