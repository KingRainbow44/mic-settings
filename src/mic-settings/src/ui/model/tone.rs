//! The controls under Tone: what each one may be set to, and how it reads.

use std::ops::RangeInclusive;

use mic_settings_dsp::{
    ATTACK_MS_RANGE, ChainParams, EQ_BANDS, EqBand, FREQUENCY_HZ_RANGE, GAIN_DB_RANGE,
    HIGHPASS_HZ_RANGE, LIMITER_CEILING_DB_RANGE, MAKEUP_DB_RANGE, OUTPUT_GAIN_DB_RANGE, Q_RANGE,
    RATIO_RANGE, RELEASE_MS_RANGE, THRESHOLD_DB_RANGE,
};

/// One slider over one parameter.
pub struct Dial {
    pub label: &'static str,
    /// Has the unit in words, because a slider only reports its number.
    pub spoken_name: &'static str,
    pub range: RangeInclusive<f32>,
    pub step: f32,
    pub is_logarithmic: bool,
    unit: &'static str,
    parameter: fn(&mut ChainParams) -> &mut f32,
}

pub static HIGHPASS: Dial = Dial {
    label: "Frequency",
    spoken_name: "High-pass frequency in hertz",
    range: HIGHPASS_HZ_RANGE,
    step: 1.0,
    is_logarithmic: false,
    unit: " Hz",
    parameter: |params| &mut params.highpass_hz,
};

pub static COMPRESSOR: [Dial; 5] = [
    Dial {
        label: "Threshold",
        spoken_name: "Threshold in decibels",
        range: THRESHOLD_DB_RANGE,
        step: 1.0,
        is_logarithmic: false,
        unit: " dB",
        parameter: |params| &mut params.compressor.threshold_db,
    },
    Dial {
        label: "Ratio",
        spoken_name: "Ratio to one",
        range: RATIO_RANGE,
        step: 0.5,
        is_logarithmic: false,
        unit: " : 1",
        parameter: |params| &mut params.compressor.ratio,
    },
    Dial {
        label: "Attack",
        spoken_name: "Attack in milliseconds",
        range: ATTACK_MS_RANGE,
        step: 0.1,
        is_logarithmic: true,
        unit: " ms",
        parameter: |params| &mut params.compressor.attack_ms,
    },
    Dial {
        label: "Release",
        spoken_name: "Release in milliseconds",
        range: RELEASE_MS_RANGE,
        step: 1.0,
        is_logarithmic: true,
        unit: " ms",
        parameter: |params| &mut params.compressor.release_ms,
    },
    Dial {
        label: "Makeup",
        spoken_name: "Makeup in decibels",
        range: MAKEUP_DB_RANGE,
        step: 0.5,
        is_logarithmic: false,
        unit: " dB",
        parameter: |params| &mut params.compressor.makeup_db,
    },
];

pub static LEVEL: [Dial; 2] = [
    Dial {
        label: "Limiter ceiling",
        spoken_name: "Limiter ceiling in decibels",
        range: LIMITER_CEILING_DB_RANGE,
        step: 0.5,
        is_logarithmic: false,
        unit: " dB",
        parameter: |params| &mut params.limiter_ceiling_db,
    },
    Dial {
        label: "Output level",
        spoken_name: "Output level in decibels",
        range: OUTPUT_GAIN_DB_RANGE,
        step: 0.5,
        is_logarithmic: false,
        unit: " dB",
        parameter: |params| &mut params.output_gain_db,
    },
];

impl Dial {
    pub fn value(&self, params: &ChainParams) -> f32 {
        let mut params = *params;
        *(self.parameter)(&mut params)
    }

    /// A slider counts its steps in `f32`, so its 0.3 can be a little more or less.
    pub fn set(&self, params: &mut ChainParams, value: f32) {
        *(self.parameter)(params) = nearest(rounded(value, 1), &self.range);
    }

    pub fn text(&self, params: &ChainParams) -> String {
        format!("{}{}", rounded(self.value(params), 2), self.unit)
    }
}

pub const BAND_NAMES: [&str; EQ_BANDS] = ["Low shelf", "Peak 1", "Peak 2", "High shelf"];

/// A column of the EQ table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BandField {
    Frequency,
    Gain,
    Q,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

/// A number as the EQ takes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Taken {
    pub value: f32,
    pub was_out_of_range: bool,
}

impl BandField {
    pub const ALL: [Self; 3] = [Self::Frequency, Self::Gain, Self::Q];

    pub fn column(self) -> &'static str {
        match self {
            Self::Frequency => "Frequency, Hz",
            Self::Gain => "Gain, dB",
            Self::Q => "Q",
        }
    }

    pub fn spoken_name(self) -> &'static str {
        match self {
            Self::Frequency => "frequency in hertz",
            Self::Gain => "gain in decibels",
            Self::Q => "Q",
        }
    }

    pub fn text(self, band: &EqBand) -> String {
        self.shown(self.value(band))
    }

    pub fn set(self, band: &mut EqBand, value: f32) {
        let parameter = match self {
            Self::Frequency => &mut band.frequency_hz,
            Self::Gain => &mut band.gain_db,
            Self::Q => &mut band.q,
        };
        *parameter = value;
    }

    /// Nothing for an empty field or a text.
    pub fn typed(self, text: &str) -> Option<Taken> {
        let value: f32 = text.trim().parse().ok()?;

        (!value.is_nan()).then(|| self.take(value))
    }

    /// Goes on from what is typed, or from the last good number.
    pub fn stepped(self, text: &str, band: &EqBand, direction: Direction) -> Taken {
        let value = self
            .typed(text)
            .map_or(self.value(band), |taken| taken.value);
        let step = self.step(value, direction);

        self.take(match direction {
            Direction::Up => value + step,
            Direction::Down => value - step,
        })
    }

    pub fn range_line(self) -> String {
        let name = match self {
            Self::Frequency => "Frequency",
            Self::Gain => "Gain",
            Self::Q => "Q",
        };
        let (min, max) = self.range().into_inner();

        format!("{name} goes from {min} to {max}.")
    }

    fn value(self, band: &EqBand) -> f32 {
        match self {
            Self::Frequency => band.frequency_hz,
            Self::Gain => band.gain_db,
            Self::Q => band.q,
        }
    }

    fn range(self) -> RangeInclusive<f32> {
        match self {
            Self::Frequency => FREQUENCY_HZ_RANGE,
            Self::Gain => GAIN_DB_RANGE,
            Self::Q => Q_RANGE,
        }
    }

    fn step(self, value: f32, direction: Direction) -> f32 {
        // From 100 down is 99, so Up and Down undo each other.
        let is_below = |edge| match direction {
            Direction::Up => value < edge,
            Direction::Down => value <= edge,
        };

        match self {
            Self::Frequency if is_below(100.0) => 1.0,
            Self::Frequency if is_below(1_000.0) => 10.0,
            Self::Frequency => 100.0,
            Self::Gain => 0.5,
            Self::Q => 0.1,
        }
    }

    fn take(self, value: f32) -> Taken {
        let range = self.range();

        Taken {
            value: nearest(rounded(value, self.decimals()), &range),
            was_out_of_range: !range.contains(&value),
        }
    }

    fn shown(self, value: f32) -> String {
        rounded(value, self.decimals()).to_string()
    }

    fn decimals(self) -> i32 {
        match self {
            Self::Frequency => 0,
            Self::Gain => 1,
            Self::Q => 2,
        }
    }
}

fn nearest(value: f32, range: &RangeInclusive<f32>) -> f32 {
    value.clamp(*range.start(), *range.end())
}

fn rounded(value: f32, decimals: i32) -> f32 {
    let scale = 10.0_f32.powi(decimals);
    // Adding 0 turns -0 into 0.
    (value * scale).round() / scale + 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_dial() -> impl Iterator<Item = &'static Dial> {
        std::iter::once(&HIGHPASS).chain(&COMPRESSOR).chain(&LEVEL)
    }

    fn band() -> EqBand {
        EqBand { frequency_hz: 120.0, gain_db: -2.5, q: 0.7 }
    }

    #[test]
    fn every_slider_reaches_both_ends_and_no_step_beyond() {
        for dial in every_dial() {
            let (min, max) = dial.range.clone().into_inner();
            for (wanted, reached) in [
                (min, min),
                (max, max),
                (min - dial.step, min),
                (max + dial.step, max),
            ] {
                let mut params = ChainParams::default();
                dial.set(&mut params, wanted);

                assert_eq!(
                    dial.value(&params),
                    reached,
                    "{} at {wanted}",
                    dial.spoken_name
                );
                assert_eq!(params.check(), Ok(()), "{} at {wanted}", dial.spoken_name);
            }
        }
    }

    #[test]
    fn every_slider_moves_its_own_parameter() {
        for dial in every_dial() {
            let mut params = ChainParams::default();
            dial.set(&mut params, *dial.range.end());

            let moved: Vec<_> = every_dial()
                .filter(|other| other.value(&params) != other.value(&ChainParams::default()))
                .map(|other| other.spoken_name)
                .collect();
            assert_eq!(moved, [dial.spoken_name]);
        }
    }

    #[test]
    fn a_slider_writes_the_clean_number_of_its_step() {
        let mut params = ChainParams::default();
        let [_, _, attack, ..] = &COMPRESSOR;

        attack.set(&mut params, 0.1 + 0.1 * 7.0);

        assert_eq!(params.compressor.attack_ms, 0.8);
    }

    #[test]
    fn the_defaults_read_as_in_the_design() {
        let shown: Vec<_> = every_dial()
            .map(|dial| dial.text(&ChainParams::default()))
            .collect();

        let design = [
            "80 Hz", "-18 dB", "3 : 1", "5 ms", "120 ms", "0 dB", "-1 dB", "0 dB",
        ];
        assert_eq!(shown, design);
    }

    #[test]
    fn a_value_from_a_file_is_not_shown_as_the_step_beside_it() {
        let params = ChainParams { highpass_hz: 95.5, ..Default::default() };

        assert_eq!(HIGHPASS.text(&params), "95.5 Hz");
    }

    #[test]
    fn a_typed_number_out_of_range_becomes_the_nearest_allowed_one() {
        for (field, text, value, was_out_of_range) in [
            (BandField::Frequency, "20", 20.0, false),
            (BandField::Frequency, "20000", 20_000.0, false),
            (BandField::Frequency, "19", 20.0, true),
            (BandField::Frequency, "20001", 20_000.0, true),
            (BandField::Gain, "-18", -18.0, false),
            (BandField::Gain, "18", 18.0, false),
            (BandField::Gain, "-18.5", -18.0, true),
            (BandField::Gain, "18.5", 18.0, true),
            (BandField::Q, "0.1", 0.1, false),
            (BandField::Q, "10", 10.0, false),
            (BandField::Q, "0", 0.1, true),
            (BandField::Q, "10.1", 10.0, true),
            (BandField::Q, "0.707", 0.71, false),
            (BandField::Gain, "-0.04", 0.0, false),
        ] {
            let taken = Taken { value, was_out_of_range };
            assert_eq!(field.typed(text), Some(taken), "{field:?} {text}");
        }
        let huge = BandField::Frequency.typed(&"9".repeat(60)).unwrap();
        assert_eq!(huge.value, 20_000.0);
    }

    #[test]
    fn an_empty_field_or_a_text_is_no_number() {
        for text in ["", " ", "-", ".", "abc", "NaN", "1,000"] {
            assert_eq!(BandField::Frequency.typed(text), None, "{text:?}");
        }
    }

    #[test]
    fn up_and_down_take_the_step_of_the_design_and_undo_each_other() {
        for (field, low, high) in [
            (BandField::Frequency, "98", "99"),
            (BandField::Frequency, "99", "100"),
            (BandField::Frequency, "100", "110"),
            (BandField::Frequency, "990", "1000"),
            (BandField::Frequency, "1000", "1100"),
            (BandField::Gain, "-0.5", "0"),
            (BandField::Gain, "0", "0.5"),
            (BandField::Q, "0.7", "0.8"),
        ] {
            for (from, direction, to) in [(low, Direction::Up, high), (high, Direction::Down, low)]
            {
                let mut band = band();
                let taken = field.stepped(from, &band, direction);
                field.set(&mut band, taken.value);

                assert_eq!(field.text(&band), to, "{field:?} {from} {direction:?}");
                assert!(!taken.was_out_of_range);
            }
        }
    }

    #[test]
    fn a_step_beyond_an_end_stays_there_and_says_so() {
        for (field, end, direction, value) in [
            (BandField::Frequency, "20", Direction::Down, 20.0),
            (BandField::Frequency, "20000", Direction::Up, 20_000.0),
            (BandField::Gain, "-18", Direction::Down, -18.0),
            (BandField::Gain, "18", Direction::Up, 18.0),
            (BandField::Q, "0.1", Direction::Down, 0.1),
            (BandField::Q, "10", Direction::Up, 10.0),
        ] {
            let taken = field.stepped(end, &band(), direction);
            assert_eq!(taken, Taken { value, was_out_of_range: true }, "{field:?}");
        }
    }

    #[test]
    fn a_step_in_an_empty_field_starts_at_the_last_good_number() {
        let taken = BandField::Gain.stepped("", &band(), Direction::Up);

        assert_eq!(taken.value, -2.0);
    }

    #[test]
    fn the_range_is_said_in_the_words_of_the_design() {
        let lines = BandField::ALL.map(BandField::range_line);

        assert_eq!(
            lines,
            [
                "Frequency goes from 20 to 20000.",
                "Gain goes from -18 to 18.",
                "Q goes from 0.1 to 10.",
            ]
        );
    }
}
