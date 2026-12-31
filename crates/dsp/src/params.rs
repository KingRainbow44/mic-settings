use std::fmt;
use std::ops::RangeInclusive;

use thiserror::Error;

pub const EQ_BANDS: usize = 4;

pub const STRENGTH_RANGE: RangeInclusive<f32> = 0.0..=1.0;
pub const HIGHPASS_HZ_RANGE: RangeInclusive<f32> = 20.0..=300.0;
pub const FREQUENCY_HZ_RANGE: RangeInclusive<f32> = 20.0..=20_000.0;
pub const GAIN_DB_RANGE: RangeInclusive<f32> = -18.0..=18.0;
pub const Q_RANGE: RangeInclusive<f32> = 0.1..=10.0;
pub const THRESHOLD_DB_RANGE: RangeInclusive<f32> = -60.0..=0.0;
pub const RATIO_RANGE: RangeInclusive<f32> = 1.0..=20.0;
pub const ATTACK_MS_RANGE: RangeInclusive<f32> = 0.1..=100.0;
pub const RELEASE_MS_RANGE: RangeInclusive<f32> = 10.0..=1000.0;
pub const MAKEUP_DB_RANGE: RangeInclusive<f32> = 0.0..=24.0;
pub const LIMITER_CEILING_DB_RANGE: RangeInclusive<f32> = -12.0..=0.0;
pub const OUTPUT_GAIN_DB_RANGE: RangeInclusive<f32> = -24.0..=24.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChainParams {
    pub bypass: bool,
    pub remove_keyboard: bool,
    pub remove_mouse: bool,
    pub remove_hiss: bool,
    pub strength: f32,
    pub highpass_enabled: bool,
    pub highpass_hz: f32,
    pub eq_enabled: bool,
    /// A low shelf, two peaks and a high shelf.
    pub eq: [EqBand; EQ_BANDS],
    pub compressor_enabled: bool,
    pub compressor: CompressorParams,
    pub limiter_ceiling_db: f32,
    pub output_gain_db: f32,
    /// The chain ignores this one, the host passes it to the remover.
    pub gpu_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqBand {
    pub frequency_hz: f32,
    pub gain_db: f32,
    pub q: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompressorParams {
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
}

impl Default for ChainParams {
    fn default() -> Self {
        Self {
            bypass: false,
            remove_keyboard: true,
            remove_mouse: true,
            remove_hiss: false,
            strength: 1.0,
            highpass_enabled: true,
            highpass_hz: 80.0,
            eq_enabled: false,
            eq: [
                EqBand { frequency_hz: 120.0, gain_db: 0.0, q: 0.7 },
                EqBand { frequency_hz: 400.0, gain_db: 0.0, q: 1.0 },
                EqBand { frequency_hz: 3_000.0, gain_db: 0.0, q: 1.0 },
                EqBand { frequency_hz: 8_000.0, gain_db: 0.0, q: 0.7 },
            ],
            compressor_enabled: false,
            compressor: CompressorParams {
                threshold_db: -18.0,
                ratio: 3.0,
                attack_ms: 5.0,
                release_ms: 120.0,
                makeup_db: 0.0,
            },
            limiter_ceiling_db: -1.0,
            output_gain_db: 0.0,
            gpu_enabled: false,
        }
    }
}

impl ChainParams {
    /// Names the first field that is not finite or outside its range.
    pub fn check(&self) -> Result<(), ParamError> {
        check_range(ParamField::Strength, self.strength, STRENGTH_RANGE)?;
        check_range(ParamField::HighpassHz, self.highpass_hz, HIGHPASS_HZ_RANGE)?;
        for (index, band) in self.eq.iter().enumerate() {
            let frequency = ParamField::EqFrequencyHz(index);
            check_range(frequency, band.frequency_hz, FREQUENCY_HZ_RANGE)?;
            check_range(ParamField::EqGainDb(index), band.gain_db, GAIN_DB_RANGE)?;
            check_range(ParamField::EqQ(index), band.q, Q_RANGE)?;
        }

        let CompressorParams {
            threshold_db,
            ratio,
            attack_ms,
            release_ms,
            makeup_db,
        } = self.compressor;
        check_range(
            ParamField::CompressorThresholdDb,
            threshold_db,
            THRESHOLD_DB_RANGE,
        )?;
        check_range(ParamField::CompressorRatio, ratio, RATIO_RANGE)?;
        check_range(ParamField::CompressorAttackMs, attack_ms, ATTACK_MS_RANGE)?;
        check_range(
            ParamField::CompressorReleaseMs,
            release_ms,
            RELEASE_MS_RANGE,
        )?;
        check_range(ParamField::CompressorMakeupDb, makeup_db, MAKEUP_DB_RANGE)?;

        let ceiling = ParamField::LimiterCeilingDb;
        check_range(ceiling, self.limiter_ceiling_db, LIMITER_CEILING_DB_RANGE)?;
        check_range(
            ParamField::OutputGainDb,
            self.output_gain_db,
            OUTPUT_GAIN_DB_RANGE,
        )
    }
}

fn check_range(
    field: ParamField,
    value: f32,
    range: RangeInclusive<f32>,
) -> Result<(), ParamError> {
    if !value.is_finite() {
        return Err(ParamError::NotFinite(field));
    }
    if !range.contains(&value) {
        let (min, max) = range.into_inner();
        return Err(ParamError::OutOfRange { field, value, min, max });
    }

    Ok(())
}

/// Prints as the name the field has in a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamField {
    Strength,
    HighpassHz,
    EqFrequencyHz(usize),
    EqGainDb(usize),
    EqQ(usize),
    CompressorThresholdDb,
    CompressorRatio,
    CompressorAttackMs,
    CompressorReleaseMs,
    CompressorMakeupDb,
    LimiterCeilingDb,
    OutputGainDb,
}

impl fmt::Display for ParamField {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Strength => formatter.write_str("strength"),
            Self::HighpassHz => formatter.write_str("highpass_hz"),
            Self::EqFrequencyHz(band) => write!(formatter, "eq[{band}].frequency_hz"),
            Self::EqGainDb(band) => write!(formatter, "eq[{band}].gain_db"),
            Self::EqQ(band) => write!(formatter, "eq[{band}].q"),
            Self::CompressorThresholdDb => formatter.write_str("compressor.threshold_db"),
            Self::CompressorRatio => formatter.write_str("compressor.ratio"),
            Self::CompressorAttackMs => formatter.write_str("compressor.attack_ms"),
            Self::CompressorReleaseMs => formatter.write_str("compressor.release_ms"),
            Self::CompressorMakeupDb => formatter.write_str("compressor.makeup_db"),
            Self::LimiterCeilingDb => formatter.write_str("limiter_ceiling_db"),
            Self::OutputGainDb => formatter.write_str("output_gain_db"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Error)]
pub enum ParamError {
    #[error("{0} is not a finite number")]
    NotFinite(ParamField),
    #[error("{field} is {value}, outside {min} to {max}")]
    OutOfRange {
        field: ParamField,
        value: f32,
        min: f32,
        max: f32,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    type Setter = fn(&mut ChainParams, f32);

    fn every_field() -> Vec<(ParamField, f32, f32, Setter)> {
        let mut fields: Vec<(ParamField, f32, f32, Setter)> = vec![
            (ParamField::Strength, 0.0, 1.0, |p, v| p.strength = v),
            (ParamField::HighpassHz, 20.0, 300.0, |p, v| {
                p.highpass_hz = v
            }),
            (ParamField::CompressorThresholdDb, -60.0, 0.0, |p, v| {
                p.compressor.threshold_db = v
            }),
            (ParamField::CompressorRatio, 1.0, 20.0, |p, v| {
                p.compressor.ratio = v
            }),
            (ParamField::CompressorAttackMs, 0.1, 100.0, |p, v| {
                p.compressor.attack_ms = v
            }),
            (ParamField::CompressorReleaseMs, 10.0, 1000.0, |p, v| {
                p.compressor.release_ms = v
            }),
            (ParamField::CompressorMakeupDb, 0.0, 24.0, |p, v| {
                p.compressor.makeup_db = v
            }),
            (ParamField::LimiterCeilingDb, -12.0, 0.0, |p, v| {
                p.limiter_ceiling_db = v
            }),
            (ParamField::OutputGainDb, -24.0, 24.0, |p, v| {
                p.output_gain_db = v
            }),
        ];
        let frequency: [Setter; EQ_BANDS] = [
            |p, v| p.eq[0].frequency_hz = v,
            |p, v| p.eq[1].frequency_hz = v,
            |p, v| p.eq[2].frequency_hz = v,
            |p, v| p.eq[3].frequency_hz = v,
        ];
        let gain: [Setter; EQ_BANDS] = [
            |p, v| p.eq[0].gain_db = v,
            |p, v| p.eq[1].gain_db = v,
            |p, v| p.eq[2].gain_db = v,
            |p, v| p.eq[3].gain_db = v,
        ];
        let q: [Setter; EQ_BANDS] = [
            |p, v| p.eq[0].q = v,
            |p, v| p.eq[1].q = v,
            |p, v| p.eq[2].q = v,
            |p, v| p.eq[3].q = v,
        ];

        for band in 0..EQ_BANDS {
            fields.push((
                ParamField::EqFrequencyHz(band),
                20.0,
                20_000.0,
                frequency[band],
            ));
            fields.push((ParamField::EqGainDb(band), -18.0, 18.0, gain[band]));
            fields.push((ParamField::EqQ(band), 0.1, 10.0, q[band]));
        }

        fields
    }

    fn check_with(set: Setter, value: f32) -> Result<(), ParamError> {
        let mut params = ChainParams::default();
        set(&mut params, value);

        params.check()
    }

    #[test]
    fn the_default_parameters_are_in_range() {
        assert_eq!(ChainParams::default().check(), Ok(()));
    }

    #[test]
    fn the_eq_starts_flat_at_the_frequencies_of_the_window() {
        let bands = ChainParams::default().eq;
        let expected = [
            (120.0, 0.0, 0.7),
            (400.0, 0.0, 1.0),
            (3_000.0, 0.0, 1.0),
            (8_000.0, 0.0, 0.7),
        ];

        assert_eq!(
            bands.map(|band| (band.frequency_hz, band.gain_db, band.q)),
            expected
        );
    }

    #[test]
    fn both_ends_of_every_range_pass() {
        for (field, min, max, set) in every_field() {
            assert_eq!(check_with(set, min), Ok(()), "{field} at {min}");
            assert_eq!(check_with(set, max), Ok(()), "{field} at {max}");
        }
    }

    #[test]
    fn a_value_just_outside_its_range_names_its_field() {
        for (field, min, max, set) in every_field() {
            for value in [min.next_down(), max.next_up()] {
                let expected = ParamError::OutOfRange { field, value, min, max };
                assert_eq!(check_with(set, value), Err(expected));
            }
        }
    }

    #[test]
    fn a_value_that_is_not_finite_names_its_field() {
        for (field, _, _, set) in every_field() {
            for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(check_with(set, value), Err(ParamError::NotFinite(field)));
            }
        }
    }

    #[test]
    fn an_error_names_the_field_as_a_profile_does() {
        let error = check_with(|p, v| p.eq[2].gain_db = v, 19.0).unwrap_err();
        assert_eq!(error.to_string(), "eq[2].gain_db is 19, outside -18 to 18");
    }
}
