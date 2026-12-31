use mic_settings_dsp::{Complex, RemoverControls};

use crate::weights::{BINS, SWITCHES, Sizes, WINDOW_SAMPLES};

// The network was trained with these. Change one only together with the Python in 'train/'.
const POWER_FLOOR: f32 = 1.0e-12;
const LEVEL_FLOOR: f32 = 1.0e-10;
const SQUEEZE: f32 = 4.0;
const SQUEEZE_EXPONENT: f32 = -0.35;

/// How the bins share the bands: a straight line from the centre of one band to the next.
pub(crate) struct Bands {
    bins: Box<[BinPlace]>,
    /// What all bins give a band together.
    band_weights: Box<[f32]>,
}

/// The rest of the bin belongs to the band above `band`.
struct BinPlace {
    band: usize,
    share: f32,
}

impl Bands {
    /// `centres` go up from the first bin to the last.
    pub(crate) fn new(centres: &[usize]) -> Self {
        let place = |bin: usize| {
            let band = centres[1..centres.len() - 1].partition_point(|centre| *centre <= bin);
            let (low, high) = (centres[band], centres[band + 1]);
            let share = (high - bin) as f64 / (high - low) as f64;
            BinPlace { band, share: share as f32 }
        };
        let bins: Box<[BinPlace]> = (0..BINS).map(place).collect();
        let mut band_weights: Box<[f32]> = vec![0.0; centres.len()].into();
        add_up(&bins, |_| 1.0, &mut band_weights);

        Self { bins, band_weights }
    }

    /// Draws the gains of the bands out to all bins.
    pub(crate) fn apply(&self, band_gains: &[f32], spectrum: &mut [Complex<f32>]) {
        for (value, place) in spectrum.iter_mut().zip(&self.bins) {
            let (low, high) = (band_gains[place.band], band_gains[place.band + 1]);
            *value *= place.share * low + (1.0 - place.share) * high;
        }
    }
}

/// What goes into the network, in the order it was trained with.
pub(crate) struct Features {
    values: Box<[f32]>,
    power: Box<[f32]>,
    low_bins: usize,
    blocks: usize,
}

impl Features {
    pub(crate) fn new(sizes: &Sizes) -> Self {
        Self {
            values: vec![0.0; sizes.features].into(),
            power: vec![0.0; BINS].into(),
            low_bins: sizes.low_bins,
            blocks: sizes.blocks,
        }
    }

    /// `spectrum` is what the transform gave, without any scale.
    pub(crate) fn read(
        &mut self,
        recent: &[f32],
        spectrum: &[Complex<f32>],
        bands: &Bands,
        controls: &RemoverControls,
    ) -> &[f32] {
        const SCALE: f32 = 2.0 / WINDOW_SAMPLES as f32;
        for (power, value) in self.power.iter_mut().zip(spectrum) {
            *power = (value * SCALE).norm_sqr();
        }

        let (band_levels, rest) = self.values.split_at_mut(bands.band_weights.len());
        let (real, rest) = rest.split_at_mut(self.low_bins);
        let (imaginary, rest) = rest.split_at_mut(self.low_bins);
        let (block_levels, switches) = rest.split_at_mut(self.blocks);

        band_levels.fill(0.0);
        add_up(&bands.bins, |bin| self.power[bin], band_levels);
        for (level, weight) in band_levels.iter_mut().zip(&bands.band_weights) {
            *level = level_of(*level / weight + POWER_FLOOR);
        }

        let low = spectrum.iter().zip(&self.power);
        for ((real, imaginary), (value, power)) in real.iter_mut().zip(imaginary).zip(low) {
            let squeeze = SQUEEZE * (power + POWER_FLOOR).powf(SQUEEZE_EXPONENT) * SCALE;
            *real = value.re * squeeze;
            *imaginary = value.im * squeeze;
        }

        let block_samples = WINDOW_SAMPLES / self.blocks;
        // The first sample has no step, as the sample before the window isn't known here.
        let mut before = recent[0];
        for (level, block) in block_levels.iter_mut().zip(recent.chunks(block_samples)) {
            let mut energy = 0.0;
            for sample in block {
                let step = sample - before;
                energy += step * step;
                before = *sample;
            }
            *level = level_of(energy / block_samples as f32 + LEVEL_FLOOR);
        }

        let as_input = |is_on: bool| if is_on { 1.0 } else { 0.0 };
        let by_class: [f32; SWITCHES] = [
            as_input(controls.remove_keyboard),
            as_input(controls.remove_mouse),
            as_input(controls.remove_hiss),
        ];
        switches.copy_from_slice(&by_class);

        &self.values
    }
}

fn add_up(bins: &[BinPlace], value_of_bin: impl Fn(usize) -> f32, bands: &mut [f32]) {
    for (bin, place) in bins.iter().enumerate() {
        let value = value_of_bin(bin);
        bands[place.band] += place.share * value;
        bands[place.band + 1] += (1.0 - place.share) * value;
    }
}

fn level_of(power: f32) -> f32 {
    (power.log10() + 6.0) / 2.0
}

#[cfg(test)]
mod tests {
    use mic_settings_dsp::{FRAME_SAMPLES, Stft};

    use super::*;
    use crate::golden::{FEATURES_ALL, INPUT, assert_close, floats};
    use crate::remover::{BUILT_IN, training_window};
    use crate::weights::WeightFile;

    const ALL_ON: RemoverControls = RemoverControls {
        remove_keyboard: true,
        remove_mouse: true,
        remove_hiss: true,
        use_gpu: false,
    };

    #[test]
    fn the_features_are_those_the_network_was_trained_with() {
        let file = WeightFile::read(BUILT_IN).unwrap();
        let bands = Bands::new(&file.band_centres);
        let mut features = Features::new(&file.sizes);
        let mut stft = Stft::new(&training_window(), FRAME_SAMPLES).unwrap();
        let sound = [vec![0.0; FRAME_SAMPLES], floats(INPUT)].concat();
        let expected = floats(FEATURES_ALL);

        for (index, expected) in expected.chunks(file.sizes.features).enumerate() {
            let recent = &sound[index * FRAME_SAMPLES..][..WINDOW_SAMPLES];
            let spectrum = stft.analyze(&recent[FRAME_SAMPLES..]);
            let values = features.read(recent, spectrum, &bands, &ALL_ON);
            assert_close(values, expected, 1.0e-4);
        }
    }

    #[test]
    fn each_switch_has_its_own_input() {
        let file = WeightFile::read(BUILT_IN).unwrap();
        let bands = Bands::new(&file.band_centres);
        let mut features = Features::new(&file.sizes);
        let spectrum = [Complex::default(); BINS];
        for on in 0..SWITCHES {
            let controls = RemoverControls {
                remove_keyboard: on == 0,
                remove_mouse: on == 1,
                remove_hiss: on == 2,
                use_gpu: false,
            };
            let values = features.read(&[0.0; WINDOW_SAMPLES], &spectrum, &bands, &controls);
            let switches = &values[values.len() - SWITCHES..];
            assert!((0..SWITCHES).all(|index| switches[index] == f32::from(index == on)));
        }
    }

    #[test]
    fn equal_band_gains_are_one_gain_for_every_bin() {
        let bands = Bands::new(&[0, 3, 100, 480]);
        let mut spectrum = [Complex::new(2.0, -4.0); BINS];
        bands.apply(&[0.25; 4], &mut spectrum);
        assert!(
            spectrum
                .iter()
                .all(|value| (value - Complex::new(0.5, -1.0)).norm() < 1.0e-6)
        );
    }
}
