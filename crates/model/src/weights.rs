use mic_settings_dsp::FRAME_SAMPLES;
use thiserror::Error;

pub(crate) const WINDOW_SAMPLES: usize = 2 * FRAME_SAMPLES;
pub(crate) const BINS: usize = FRAME_SAMPLES + 1;
/// Keyboard, mouse, hiss.
pub(crate) const SWITCHES: usize = 3;

const MAGIC: &[u8; 8] = b"MICNET01";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WeightError {
    #[error("this is not a weight file of a version we know")]
    WrongMagic,
    #[error("the file ends inside its header")]
    ShortHeader,
    #[error("{name} is {value}, and that fits neither our sound nor the other sizes")]
    Size { name: &'static str, value: u32 },
    #[error("the bands do not go up from the first bin to the last one")]
    BandCentres,
    #[error("the sizes need {expected} weights, and the header says {stated}")]
    WeightCount { expected: u128, stated: u32 },
    #[error("the sizes need {expected} bytes, and the file has {found}")]
    FileBytes { expected: u128, found: usize },
    #[error("weight {index} is not a finite number")]
    NotFinite { index: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sizes {
    pub(crate) bands: usize,
    pub(crate) low_bins: usize,
    pub(crate) taps: usize,
    pub(crate) blocks: usize,
    pub(crate) features: usize,
    pub(crate) hidden: usize,
    pub(crate) layers: usize,
}

impl Sizes {
    /// A real and an imaginary part for every tap of every low bin.
    pub(crate) fn filter_values(&self) -> usize {
        2 * self.taps * self.low_bins
    }
}

/// A weight file whose sizes all fit each other, with its tensors still to take.
pub(crate) struct WeightFile<'a> {
    pub(crate) sizes: Sizes,
    pub(crate) band_centres: Box<[usize]>,
    tensors: &'a [[u8; 4]],
}

impl<'a> WeightFile<'a> {
    pub(crate) fn read(file: &'a [u8]) -> Result<Self, WeightError> {
        let rest = file.strip_prefix(MAGIC).ok_or(WeightError::WrongMagic)?;
        // A tail of 1 to 3 bytes is left to the check of the file size.
        let (words, _) = rest.as_chunks::<4>();
        let (header, words) = words.split_first_chunk().ok_or(WeightError::ShortHeader)?;
        let (sizes, weights) = read_sizes(&header.map(u32::from_le_bytes))?;

        let header_bytes = MAGIC.len() + size_of_val(header) + 4 * sizes.bands;
        let expected = header_bytes as u128 + 4 * u128::from(weights);
        if file.len() as u128 != expected {
            return Err(WeightError::FileBytes { expected, found: file.len() });
        }

        let (centres, tensors) = words.split_at(sizes.bands);
        let is_finite = |word: &[u8; 4]| f32::from_le_bytes(*word).is_finite();
        if let Some(index) = tensors.iter().position(|word| !is_finite(word)) {
            return Err(WeightError::NotFinite { index });
        }

        Ok(Self {
            sizes,
            band_centres: read_band_centres(centres)?,
            tensors,
        })
    }

    /// The next tensor. The order of the calls is the order of the file.
    pub(crate) fn take(&mut self, count: usize) -> Box<[f32]> {
        let (tensor, rest) = self.tensors.split_at(count);
        self.tensors = rest;

        tensor.iter().copied().map(f32::from_le_bytes).collect()
    }
}

/// Returns the number of weights too. Nothing may allocate by these sizes before this is through.
fn read_sizes(header: &[u32; 12]) -> Result<(Sizes, u32), WeightError> {
    let [
        frame,
        window,
        bins,
        bands,
        low_bins,
        taps,
        blocks,
        switches,
        features,
        hidden,
        layers,
        stated,
    ] = *header;
    let wide_features = u64::from(bands) + 2 * u64::from(low_bins) + u64::from(blocks);
    let checks = [
        ("frame", frame, frame as usize == FRAME_SAMPLES),
        ("window", window, window as usize == WINDOW_SAMPLES),
        ("bins", bins, bins as usize == BINS),
        ("bands", bands, (2..=BINS).contains(&(bands as usize))),
        (
            "low bins",
            low_bins,
            (1..=BINS).contains(&(low_bins as usize)),
        ),
        ("taps", taps, taps > 0),
        (
            "blocks",
            blocks,
            blocks > 0 && WINDOW_SAMPLES.is_multiple_of(blocks as usize),
        ),
        ("switches", switches, switches as usize == SWITCHES),
        (
            "features",
            features,
            u64::from(features) == wide_features + SWITCHES as u64,
        ),
        ("hidden", hidden, hidden > 0),
        ("layers", layers, layers > 0),
    ];
    if let Some((name, value, _)) = checks.into_iter().find(|(_, _, fits)| !fits) {
        return Err(WeightError::Size { name, value });
    }

    let dense = |inputs: u128, outputs: u128| (inputs + 1) * outputs;
    let wide = hidden.into();
    let expected = dense(features.into(), wide)
        + u128::from(layers) * 2 * dense(wide, 3 * wide)
        + dense(wide, bands.into())
        + dense(wide, 2 * u128::from(taps) * u128::from(low_bins));
    if u128::from(stated) != expected {
        return Err(WeightError::WeightCount { expected, stated });
    }

    let sizes = Sizes {
        bands: bands as usize,
        low_bins: low_bins as usize,
        taps: taps as usize,
        blocks: blocks as usize,
        features: features as usize,
        hidden: hidden as usize,
        layers: layers as usize,
    };

    Ok((sizes, stated))
}

fn read_band_centres(words: &[[u8; 4]]) -> Result<Box<[usize]>, WeightError> {
    let centres: Box<[usize]> = words
        .iter()
        .map(|word| u32::from_le_bytes(*word) as usize)
        .collect();
    let goes_up = centres.is_sorted_by(|low, high| low < high);
    if !goes_up || centres.first() != Some(&0) || centres.last() != Some(&(BINS - 1)) {
        return Err(WeightError::BandCentres);
    }

    Ok(centres)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocation_count::allocator_calls;
    use crate::golden::SMALL_WEIGHTS;

    const FIRST_SIZE: usize = MAGIC.len();
    const FIRST_CENTRE: usize = FIRST_SIZE + 12 * 4;

    fn with_word(index: usize, value: u32) -> Vec<u8> {
        let mut file = SMALL_WEIGHTS.to_vec();
        file[FIRST_SIZE + 4 * index..][..4].copy_from_slice(&value.to_le_bytes());

        file
    }

    fn error_of(file: &[u8]) -> WeightError {
        WeightFile::read(file).err().expect("the file was taken")
    }

    #[test]
    fn the_sizes_come_from_the_header_and_the_tensors_use_up_the_file() {
        let mut file = WeightFile::read(SMALL_WEIGHTS).unwrap();
        let expected = Sizes {
            bands: 20,
            low_bins: 32,
            taps: 5,
            blocks: 8,
            features: 95,
            hidden: 24,
            layers: 3,
        };
        assert_eq!(file.sizes, expected);
        assert_eq!(file.band_centres[..4], [0, 2, 4, 6]);

        let tensors = &SMALL_WEIGHTS[FIRST_CENTRE + 4 * 20..];
        assert_eq!(file.take(21_604).len() * 4, tensors.len());
        assert!(file.tensors.is_empty());
    }

    #[test]
    fn a_file_that_is_cut_short_or_too_long_is_refused() {
        for bytes in (0..FIRST_CENTRE + 100).chain([10_001, SMALL_WEIGHTS.len() - 1]) {
            let expected = match bytes {
                0..FIRST_SIZE => WeightError::WrongMagic,
                FIRST_SIZE..FIRST_CENTRE => WeightError::ShortHeader,
                found => WeightError::FileBytes { expected: SMALL_WEIGHTS.len() as u128, found },
            };
            assert_eq!(error_of(&SMALL_WEIGHTS[..bytes]), expected, "{bytes} bytes");
        }

        let too_long = [SMALL_WEIGHTS, &[0]].concat();
        assert!(matches!(error_of(&too_long), WeightError::FileBytes { .. }));
    }

    #[test]
    fn a_wrong_magic_is_refused() {
        let mut file = SMALL_WEIGHTS.to_vec();
        file[7] = b'2';
        assert_eq!(error_of(&file), WeightError::WrongMagic);
    }

    #[test]
    fn no_size_can_be_changed_alone_and_none_makes_us_allocate() {
        for index in 0..12 {
            let start = FIRST_SIZE + 4 * index;
            let right = u32::from_le_bytes(SMALL_WEIGHTS[start..start + 4].try_into().unwrap());
            for value in [0, 1, right - 1, right + 1, 2 * right, 1 << 31, u32::MAX] {
                let file = with_word(index, value);
                let calls = allocator_calls(|| {
                    let error = error_of(&file);
                    let is_named = matches!(
                        error,
                        WeightError::Size { .. } | WeightError::WeightCount { .. }
                    );
                    assert!(is_named, "size {index} as {value}: {error}");
                });
                assert_eq!(calls, 0, "size {index} as {value}");
            }
        }
    }

    #[test]
    fn huge_sizes_that_agree_with_each_other_are_refused_by_the_file_size() {
        let mut file = with_word(5, 2_000_000);
        file[FIRST_SIZE + 4 * 11..][..4].copy_from_slice(&3_200_013_604_u32.to_le_bytes());
        let found = SMALL_WEIGHTS.len();
        let expected = (FIRST_CENTRE + 4 * 20) as u128 + 4 * 3_200_013_604;

        let calls = allocator_calls(|| {
            assert_eq!(error_of(&file), WeightError::FileBytes { expected, found });
        });
        assert_eq!(calls, 0);
    }

    #[test]
    fn band_centres_out_of_order_or_off_the_ends_are_refused() {
        for (band, bin) in [(0, 1), (1, 0), (1, 4), (5, u32::MAX), (19, 479), (19, 481)] {
            let file = with_word(12 + band, bin);
            assert_eq!(error_of(&file), WeightError::BandCentres, "band {band}");
        }
    }

    #[test]
    fn a_weight_that_is_not_finite_is_refused() {
        for bad in [f32::NAN, f32::INFINITY] {
            let file = with_word(12 + 20 + 1_000, bad.to_bits());
            assert_eq!(error_of(&file), WeightError::NotFinite { index: 1_000 });
        }
    }
}
