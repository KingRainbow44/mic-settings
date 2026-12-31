use std::collections::VecDeque;
use std::f32::consts::TAU;

use mic_settings_dsp::{
    Chain, ChainParams, EqBand, FRAME_SAMPLES, MAX_BLOCK_SAMPLES, NullRemover, Remover,
    RemoverControls,
};

/// Late by a fixed number of samples, and keeps only this much of the sound.
struct LateRemover {
    line: VecDeque<f32>,
    kept_linear: f32,
}

impl LateRemover {
    fn boxed(latency_samples: usize, kept_linear: f32) -> Box<dyn Remover> {
        Box::new(Self {
            line: vec![0.0; latency_samples].into(),
            kept_linear,
        })
    }
}

impl Remover for LateRemover {
    fn latency_samples(&self) -> u32 {
        self.line.len() as u32
    }

    fn process_frame(&mut self, frame: &mut [f32; FRAME_SAMPLES], _controls: &RemoverControls) {
        for sample in frame {
            self.line.push_back(*sample * self.kept_linear);
            *sample = self.line.pop_front().unwrap();
        }
    }

    fn reset(&mut self) {
        self.line.iter_mut().for_each(|sample| *sample = 0.0);
    }
}

fn stages_off() -> ChainParams {
    ChainParams { highpass_enabled: false, ..Default::default() }
}

fn stages_on() -> ChainParams {
    let mut params = ChainParams {
        eq_enabled: true,
        compressor_enabled: true,
        ..Default::default()
    };
    for (band, gain_db) in params.eq.iter_mut().zip([6.0, -9.0, 4.0, 12.0]) {
        band.gain_db = gain_db;
    }
    params.compressor.threshold_db = -30.0;
    params.compressor.makeup_db = 6.0;
    params.strength = 0.7;

    params
}

/// A burst of noise, then a quiet part, over and over.
fn noise(samples: usize) -> Vec<f32> {
    let mut state = 0x1234_5678_u32;
    let next = |index: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let level = if index % 9_000 < 3_000 { 1.8 } else { 0.05 };
        level * (state as f32 / u32::MAX as f32 - 0.5)
    };

    (0..samples).map(next).collect()
}

fn sine(frequency_hz: f32, amplitude: f32, samples: usize) -> Vec<f32> {
    let cycle = |n: usize| (n as f64 * f64::from(frequency_hz) / 48_000.0).fract() as f32;
    (0..samples)
        .map(|n| amplitude * (TAU * cycle(n)).sin())
        .collect()
}

fn run(chain: &mut Chain, input: &[f32], block_samples: &[usize]) -> Vec<f32> {
    let mut output = vec![f32::NAN; input.len()];
    let mut start = 0;
    for block in block_samples.iter().cycle() {
        let end = input.len().min(start + block);
        chain.process(&input[start..end], &mut output[start..end]);
        start = end;
        if start == input.len() {
            break;
        }
    }

    output
}

fn delayed(input: &[f32], delay_samples: usize) -> Vec<f32> {
    let silence = std::iter::repeat_n(0.0, delay_samples);
    silence
        .chain(input.iter().copied())
        .take(input.len())
        .collect()
}

fn is_audible(output: &[f32]) -> bool {
    output.iter().any(|sample| sample.abs() > 0.01)
}

#[test]
fn the_reported_delay_equals_the_impulse_delay() {
    const IMPULSE_AT: usize = 700;
    let mut impulse = vec![0.0; 9_000];
    impulse[IMPULSE_AT] = 0.5;

    let settings = [
        ("default", ChainParams::default()),
        ("every stage off", stages_off()),
        (
            "strength 0",
            ChainParams { strength: 0.0, ..Default::default() },
        ),
        ("bypass", ChainParams { bypass: true, ..stages_on() }),
        ("every stage on", stages_on()),
    ];
    let cuts: [&[usize]; 6] = [
        &[1],
        &[479],
        &[480],
        &[481],
        &[4096],
        &[3, 1000, 64, 480, 7],
    ];

    for remover_samples in [0, 1, 240, 480] {
        for (name, params) in &settings {
            for cut in cuts {
                let remover = match remover_samples {
                    0 => Box::new(NullRemover),
                    _ => LateRemover::boxed(remover_samples, 1.0),
                };
                let mut chain = Chain::new(remover);
                chain.set_params(params);
                let output = run(&mut chain, &impulse, cut);

                let context = format!("{name}, remover {remover_samples}, blocks {cut:?}");
                assert_eq!(chain.latency_samples() as usize, 480 + remover_samples);
                let expected_at = IMPULSE_AT + chain.latency_samples() as usize;
                let first = output.iter().position(|sample| *sample != 0.0);
                assert_eq!(first, Some(expected_at), "first sound: {context}");

                let loudest =
                    (0..output.len()).max_by(|a, b| output[*a].abs().total_cmp(&output[*b].abs()));
                assert_eq!(loudest, Some(expected_at), "loudest sample: {context}");
            }
        }
    }
}

#[test]
fn the_output_is_the_same_however_the_input_is_cut() {
    let input = noise(60_000);
    let changes = [
        (0, stages_on()),
        (10_001, ChainParams { bypass: true, ..stages_on() }),
        (20_000, stages_off()),
        (
            30_239,
            ChainParams { strength: 0.2, highpass_hz: 300.0, ..stages_on() },
        ),
        (45_123, ChainParams::default()),
    ];
    let play = |cut: &[usize]| {
        let mut chain = Chain::new(LateRemover::boxed(240, 0.3));
        let mut output = Vec::new();
        for (index, (start, params)) in changes.iter().enumerate() {
            let end = changes.get(index + 1).map_or(input.len(), |next| next.0);
            chain.set_params(params);
            output.extend(run(&mut chain, &input[*start..end], cut));
        }
        (output, chain.meters())
    };

    let expected = play(&[480]);
    assert!(is_audible(&expected.0));
    let cuts: [&[usize]; 7] = [
        &[1],
        &[2],
        &[479],
        &[481],
        &[1024],
        &[4096],
        &[1, 4096, 13, 480, 2_047, 479, 5],
    ];
    for cut in cuts {
        assert!(play(cut) == expected, "blocks of {cut:?} sound different");
    }
}

#[test]
fn every_block_size_from_1_to_4096_works_in_one_stream() {
    let mut chain = Chain::new(Box::new(NullRemover));
    chain.set_params(&ChainParams { bypass: true, ..Default::default() });

    let mut position = 0_usize;
    for block_samples in 1..=MAX_BLOCK_SAMPLES {
        let value_at = |n: usize| (n % 1_009) as f32 / 2_000.0;
        let input: Vec<f32> = (position..position + block_samples).map(value_at).collect();
        let mut output = vec![f32::NAN; block_samples];
        chain.process(&input, &mut output);

        for (offset, sample) in output.iter().enumerate() {
            let expected = (position + offset)
                .checked_sub(FRAME_SAMPLES)
                .map_or(0.0, value_at);
            assert_eq!(
                *sample, expected,
                "block of {block_samples}, sample {offset}"
            );
        }
        position += block_samples;
    }
}

#[test]
fn a_reset_gives_silence_for_the_latency_and_then_the_same_sound_again() {
    let input = noise(20_000);
    for params in [stages_on(), ChainParams { bypass: true, ..stages_on() }] {
        let mut chain = Chain::new(LateRemover::boxed(240, 0.5));
        chain.set_params(&params);
        let first = run(&mut chain, &input, &[777]);
        chain.reset();
        assert_eq!(chain.meters(), Default::default());

        let second = run(&mut chain, &input, &[777]);
        assert!(second[..720].iter().all(|sample| *sample == 0.0));
        assert!(first == second);
        assert!(is_audible(&second));
    }
}

#[test]
fn bypass_gives_the_delayed_input_back_sample_for_sample() {
    let input = noise(20_000);
    let mut chain = Chain::new(LateRemover::boxed(240, 0.0));
    chain.set_params(&ChainParams { bypass: true, ..stages_on() });

    assert!(run(&mut chain, &input, &[500]) == delayed(&input, 720));
}

#[test]
fn strength_sets_how_much_of_the_removal_is_heard() {
    let input = sine(1_000.0, 0.5, 9_600);
    for (strength, expected_linear) in [(0.0, 1.0), (0.25, 0.8), (1.0, 0.2)] {
        let mut chain = Chain::new(LateRemover::boxed(240, 0.2));
        chain.set_params(&ChainParams { strength, ..stages_off() });
        let output = run(&mut chain, &input, &[480]);

        for (sample, dry) in output.iter().zip(delayed(&input, 720)) {
            assert!(
                (sample - dry * expected_linear).abs() < 1.0e-6,
                "strength {strength}"
            );
        }
        let expected_db = 20.0 * f32::log10(expected_linear);
        let removed_db = chain.meters().removed_db;
        assert!(
            (removed_db - expected_db).abs() < 0.01,
            "strength {strength}: {removed_db} dB"
        );
    }
}

#[test]
fn a_change_takes_one_frame_and_moves_evenly() {
    let mut chain = Chain::new(Box::new(NullRemover));
    chain.set_params(&stages_off());
    run(&mut chain, &[0.5; 480], &[480]);
    chain.set_params(&ChainParams { output_gain_db: -20.0, ..stages_off() });
    let output = run(&mut chain, &[0.5; 1_440], &[480]);

    for (n, sample) in output[480..960].iter().enumerate() {
        let expected = 0.5 - 0.45 * (n + 1) as f32 / 480.0;
        assert!((sample - expected).abs() < 1.0e-6, "sample {n}: {sample}");
    }
    assert!(
        output[960..]
            .iter()
            .all(|sample| (sample - 0.05).abs() < 1.0e-6)
    );
}

#[test]
fn no_switch_clicks_on_a_steady_sine() {
    let off = stages_off();
    let band = |frequency_hz, gain_db| EqBand { frequency_hz, gain_db, q: 0.7 };
    let eq = [
        band(100.0, 12.0),
        band(440.0, 12.0),
        band(3_000.0, 12.0),
        band(8_000.0, 12.0),
    ];
    let equalized = ChainParams { eq_enabled: true, eq, ..off };
    let mut retuned = equalized;
    retuned.eq[1] = band(4_000.0, -12.0);

    let mut squashed = ChainParams { compressor_enabled: true, ..off };
    squashed.compressor.threshold_db = -40.0;
    squashed.compressor.release_ms = 1_000.0;
    let mut made_up = squashed;
    made_up.compressor.makeup_db = 12.0;

    let bypassed = ChainParams { bypass: true, ..equalized };
    let kept_whole = ChainParams { strength: 0.0, ..off };
    let low_cut = ChainParams { highpass_enabled: true, highpass_hz: 20.0, ..off };
    let high_cut = ChainParams { highpass_enabled: true, highpass_hz: 300.0, ..off };
    let low_ceiling = ChainParams { limiter_ceiling_db: -12.0, ..kept_whole };
    let louder = ChainParams { output_gain_db: 12.0, ..off };

    let switches = [
        ("bypass", 0.1, equalized, bypassed),
        ("strength", 0.1, off, kept_whole),
        ("high-pass", 0.1, off, high_cut),
        ("high-pass frequency", 0.1, low_cut, high_cut),
        ("eq", 0.1, off, equalized),
        ("eq band", 0.1, equalized, retuned),
        ("compressor", 0.1, off, squashed),
        ("compressor makeup", 0.1, squashed, made_up),
        ("limiter ceiling", 0.85, kept_whole, low_ceiling),
        ("output gain", 0.1, off, louder),
    ];
    for (name, amplitude, before, after) in switches {
        for frequency_hz in [103.0, 437.0] {
            for switch_frame in 50..58 {
                let step = switching_step(before, after, frequency_hz, amplitude, switch_frame);
                assert!(
                    step.switching < step.allowed,
                    "{name} at {frequency_hz} Hz, frame {switch_frame}: {step:?}"
                );
            }
        }
    }
}

#[derive(Debug)]
struct LargestStep {
    switching: f32,
    allowed: f32,
}

/// Switches there and back, and compares the jumps between samples with those of steady sound.
fn switching_step(
    before: ChainParams,
    after: ChainParams,
    frequency_hz: f32,
    amplitude: f32,
    switch_frame: usize,
) -> LargestStep {
    let input = sine(frequency_hz, amplitude, 250 * FRAME_SAMPLES);
    let mut chain = Chain::new(LateRemover::boxed(240, 0.3));
    let mut output = Vec::new();
    for (index, frame) in input.as_chunks::<FRAME_SAMPLES>().0.iter().enumerate() {
        let is_after = (switch_frame..150).contains(&index);
        chain.set_params(if is_after { &after } else { &before });
        output.extend(run(&mut chain, frame, &[480]));
    }

    let largest_step = |frames: std::ops::Range<usize>| {
        let part = &output[frames.start * FRAME_SAMPLES..frames.end * FRAME_SAMPLES];
        part.windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    };
    let steady = largest_step(30..50).max(largest_step(130..150));
    let switching = largest_step(50..130).max(largest_step(150..250));
    let loudest = output
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));

    // Up to four filters ramp in one frame, and each adds its own slope to that of the sine.
    LargestStep {
        switching,
        allowed: steady + 4.0 * loudest / FRAME_SAMPLES as f32,
    }
}

fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

#[test]
fn no_eq_change_bursts_on_a_steady_sine() {
    let band = |frequency_hz, gain_db, q| EqBand { frequency_hz, gain_db, q };
    let mut switches = Vec::new();
    for frequency_hz in [100.0, 1_000.0] {
        for (q, new_q) in [
            (10.0, 0.1),
            (10.0, 1.0),
            (4.0, 0.7),
            (1.0, 0.1),
            (0.1, 10.0),
        ] {
            let (before, after) = (band(frequency_hz, 18.0, q), band(frequency_hz, 18.0, new_q));
            switches.push((1, before, after, frequency_hz));
        }
    }
    for shelf in [0, 3] {
        for sine_hz in [80.0, 120.0, 200.0] {
            for (q, new_q) in [(0.1, 10.0), (10.0, 0.1)] {
                let (before, after) = (band(120.0, 18.0, q), band(120.0, 18.0, new_q));
                switches.push((shelf, before, after, sine_hz));
            }
        }
    }
    switches.push((
        1,
        band(100.0, 18.0, 1.0),
        band(10_000.0, 18.0, 1.0),
        1_000.0,
    ));

    for (index, before, after, sine_hz) in switches {
        let mut params = ChainParams { eq_enabled: true, ..stages_off() };
        let input = sine(sine_hz, 0.001, 96_000);
        let mut chain = Chain::new(Box::new(NullRemover));
        params.eq[index] = before;
        chain.set_params(&params);
        let old = run(&mut chain, &input, &[480]);
        params.eq[index] = after;
        chain.set_params(&params);
        let new = run(&mut chain, &input, &[480]);

        let steady = peak(&old[86_400..]).max(peak(&new[86_400..]));
        let burst_db = 20.0 * (peak(&new) / steady).log10();
        assert!(
            burst_db < 3.0,
            "band {index} at {sine_hz} Hz, {before:?} to {after:?}: {burst_db} dB"
        );
    }
}

#[test]
fn the_ceiling_holds_on_full_scale_and_on_a_burst() {
    for (ceiling_db, ceiling_linear) in [(0.0, 1.0), (-1.0, 0.891_251), (-12.0, 0.251_189)] {
        let mut input = sine(997.0, 1.0, 24_000);
        input.extend(vec![0.0; 4_800]);
        input.extend(noise(24_000).iter().map(|sample| sample * 100.0));

        let mut chain = Chain::new(Box::new(NullRemover));
        let params = ChainParams { limiter_ceiling_db: ceiling_db, ..stages_on() };
        chain.set_params(&params);
        let output = run(&mut chain, &input, &[480]);

        let peak = output
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(
            peak <= ceiling_linear + 1.0e-6,
            "{ceiling_db} dB let {peak} through"
        );
        assert!(
            peak > ceiling_linear * 0.99,
            "{ceiling_db} dB only reached {peak}"
        );
    }
}

#[test]
fn no_output_gain_lifts_the_sound_over_the_ceiling() {
    let mut input = sine(997.0, 1.0, 24_000);
    input.extend(vec![0.0; 4_800]);
    input.extend(noise(24_000).iter().map(|sample| sample * 100.0));

    for (ceiling_db, ceiling_linear) in [(-1.0, 0.891_251), (-12.0, 0.251_189)] {
        for output_gain_db in [24.0, 6.0, -24.0] {
            for stages in [stages_off(), stages_on()] {
                let mut chain = Chain::new(Box::new(NullRemover));
                chain.set_params(&ChainParams {
                    limiter_ceiling_db: ceiling_db,
                    output_gain_db,
                    ..stages
                });
                let peak = peak(&run(&mut chain, &input, &[480]));

                let context = format!("{output_gain_db} dB under {ceiling_db} dB: {peak}");
                assert!(peak <= ceiling_linear + 1.0e-6, "{context}");
                assert!(
                    output_gain_db < 0.0 || peak > ceiling_linear * 0.99,
                    "{context}"
                );
            }
        }
    }
}

fn is_clean(sample: f32) -> bool {
    sample == 0.0 || sample.is_normal()
}

#[test]
fn broken_samples_come_out_finite_and_never_denormal() {
    let broken = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN,
        f32::MIN_POSITIVE,
        f32::MIN_POSITIVE / 2.0,
        f32::from_bits(1),
        -1.0e-39,
        0.5,
    ];
    let mut input: Vec<f32> = broken.iter().copied().cycle().take(4_800).collect();
    input.extend(vec![f32::from_bits(1); 4_800]);
    input.extend(vec![f32::MAX; 480]);
    input.extend(vec![0.0; 6 * 48_000]);
    input.extend(sine(440.0, 0.1, 4_800));

    let busy = ChainParams { output_gain_db: 24.0, ..stages_on() };
    for (first, second) in [
        (busy, busy),
        (stages_off(), stages_off()),
        (busy, ChainParams { bypass: true, ..busy }),
        (ChainParams { strength: 0.0, ..stages_off() }, busy),
    ] {
        let mut chain = Chain::new(LateRemover::boxed(1, 0.5));
        let mut output = Vec::new();
        for (index, frame) in input.as_chunks::<FRAME_SAMPLES>().0.iter().enumerate() {
            chain.set_params(if index % 2 == 0 { &first } else { &second });
            output.extend(run(&mut chain, frame, &[480]));

            let meters = chain.meters();
            for value in [
                meters.input_rms,
                meters.output_rms,
                meters.output_peak,
                meters.removed_db,
            ] {
                assert!(value.is_finite());
            }
        }

        let bad = output.iter().position(|sample| !is_clean(*sample));
        assert_eq!(
            bad,
            None,
            "{first:?} and {second:?}: {:?}",
            bad.map(|index| output[index])
        );
        assert!(
            output[output.len() - 480..]
                .iter()
                .any(|sample| sample.abs() > 0.01)
        );
    }
}

#[test]
fn a_nan_or_infinite_sample_counts_as_silence() {
    let mut broken = noise(9_600);
    let mut silent = broken.clone();
    for (index, value) in [
        (100, f32::NAN),
        (2_000, f32::INFINITY),
        (2_001, f32::NEG_INFINITY),
    ] {
        broken[index] = value;
        silent[index] = 0.0;
    }

    let play = |input: &[f32]| {
        let mut chain = Chain::new(Box::new(NullRemover));
        chain.set_params(&stages_on());
        run(&mut chain, input, &[480])
    };
    assert!(play(&broken) == play(&silent));
    assert!(is_audible(&play(&silent)));
}

#[test]
fn a_remover_that_fails_once_does_not_poison_the_chain() {
    struct BrokenOnce(bool);

    impl Remover for BrokenOnce {
        fn latency_samples(&self) -> u32 {
            0
        }

        fn process_frame(&mut self, frame: &mut [f32; FRAME_SAMPLES], _: &RemoverControls) {
            if !std::mem::replace(&mut self.0, true) {
                frame.fill(f32::NAN);
            }
        }

        fn reset(&mut self) {}
    }

    let play = |has_failed| {
        let mut chain = Chain::new(Box::new(BrokenOnce(has_failed)));
        chain.set_params(&stages_on());
        run(&mut chain, &sine(440.0, 0.1, 96_000), &[480])
    };
    let (output, healthy) = (play(false), play(true));

    assert!(output.iter().all(|sample| is_clean(*sample)));
    assert!(is_audible(&healthy[95_520..]));
    for (sample, expected) in output[95_520..].iter().zip(&healthy[95_520..]) {
        assert!(
            (sample - expected).abs() < 1.0e-5,
            "{sample}, not {expected}"
        );
    }
}

/// Fills the frame with one number, so the output shows what the remover was given.
struct Telltale(fn(&[f32; FRAME_SAMPLES], &RemoverControls) -> f32);

impl Remover for Telltale {
    fn latency_samples(&self) -> u32 {
        0
    }

    fn process_frame(&mut self, frame: &mut [f32; FRAME_SAMPLES], controls: &RemoverControls) {
        let number = (self.0)(frame, controls);
        frame.fill(number);
    }

    fn reset(&mut self) {}
}

#[test]
fn every_remove_switch_reaches_the_remover_as_itself() {
    for (switches, expected) in [
        ([true, false, false, false], 0.1),
        ([false, true, false, false], 0.2),
        ([false, false, true, false], 0.4),
        ([false, false, false, true], 0.8),
    ] {
        let mut chain = Chain::new(Box::new(Telltale(|_, controls| {
            0.1 * f32::from(controls.remove_keyboard)
                + 0.2 * f32::from(controls.remove_mouse)
                + 0.4 * f32::from(controls.remove_hiss)
                + 0.8 * f32::from(controls.use_gpu)
        })));
        let [remove_keyboard, remove_mouse, remove_hiss, gpu_enabled] = switches;
        chain.set_params(&ChainParams {
            remove_keyboard,
            remove_mouse,
            remove_hiss,
            gpu_enabled,
            ..stages_off()
        });
        let output = run(&mut chain, &[0.5; 960], &[480]);

        let heard = output[959];
        assert!((heard - expected).abs() < 1.0e-6, "{switches:?}: {heard}");
    }
}

#[test]
fn every_eq_band_has_its_own_shape_and_values() {
    let flat = ChainParams { eq_enabled: true, ..stages_off() };
    let low_shelf = [12.0, 6.0, 0.0];
    let bell = [0.0, 12.0, 0.0];
    let high_shelf = [0.0, 6.0, 12.0];
    for (index, expected_db) in [low_shelf, bell, bell, high_shelf].into_iter().enumerate() {
        let mut params = flat;
        params.eq[index] = EqBand { frequency_hz: 1_000.0, gain_db: 12.0, q: 0.7 };

        for (frequency_hz, expected_db) in [100.0, 1_000.0, 16_000.0].into_iter().zip(expected_db) {
            let mut chain = Chain::new(Box::new(NullRemover));
            chain.set_params(&params);
            run(&mut chain, &sine(frequency_hz, 0.1, 48_000), &[480]);

            let meters = chain.meters();
            let gain_db = 20.0 * (meters.output_rms / meters.input_rms).log10();
            assert!(
                (gain_db - expected_db).abs() < 0.5,
                "band {index} at {frequency_hz} Hz: {gain_db} dB"
            );
        }
    }
}

#[test]
fn the_remover_hears_the_sound_after_the_highpass() {
    let mut chain = Chain::new(Box::new(Telltale(|frame, _| peak(frame))));
    chain.set_params(&ChainParams { highpass_hz: 300.0, ..Default::default() });
    let output = run(&mut chain, &sine(100.0, 0.5, 48_000), &[480]);

    // A third of the cutoff, so a ninth of the level and a bit less.
    let heard = output[47_999];
    assert!((heard - 0.0552).abs() < 1.0e-3, "{heard}");
}

#[test]
fn the_compressor_hears_the_sound_after_the_eq() {
    let mut params = ChainParams {
        eq_enabled: true,
        compressor_enabled: true,
        ..stages_off()
    };
    params.eq[1] = EqBand { frequency_hz: 1_000.0, gain_db: 18.0, q: 1.0 };
    params.compressor.threshold_db = -20.0;
    params.compressor.ratio = 20.0;
    let mut chain = Chain::new(Box::new(NullRemover));
    chain.set_params(&params);
    run(&mut chain, &sine(1_000.0, 0.031_623, 48_000), &[480]);

    let reduction_db = chain.meters().compressor_reduction_db;
    assert!((reduction_db + 7.6).abs() < 0.2, "{reduction_db} dB");
}

#[test]
fn the_eq_hears_the_sound_after_the_strength_mix() {
    let mut params = ChainParams { eq_enabled: true, strength: 0.0, ..stages_off() };
    params.eq[1] = EqBand { frequency_hz: 1_000.0, gain_db: 12.0, q: 1.0 };
    let mut chain = Chain::new(LateRemover::boxed(240, 0.0));
    chain.set_params(&params);
    let output = run(&mut chain, &sine(1_000.0, 0.1, 48_000), &[480]);

    let heard = peak(&output[43_200..]);
    assert!((heard - 0.3981).abs() < 1.0e-3, "{heard}");
}

#[test]
fn the_output_gain_sits_between_the_compressor_and_the_limiter() {
    let mut params = ChainParams {
        compressor_enabled: true,
        limiter_ceiling_db: -12.0,
        ..stages_off()
    };
    params.compressor.threshold_db = -20.0;
    params.compressor.ratio = 20.0;

    for (output_gain_db, expected_peak) in [(24.0, 0.251_189), (-24.0, 0.007_08)] {
        params.output_gain_db = output_gain_db;
        let mut chain = Chain::new(Box::new(NullRemover));
        chain.set_params(&params);
        let output = run(&mut chain, &sine(1_000.0, 1.0, 48_000), &[480]);

        let heard = peak(&output[43_200..]);
        assert!(
            (heard / expected_peak - 1.0).abs() < 0.02,
            "{output_gain_db} dB: {heard}"
        );
        let reduction_db = chain.meters().compressor_reduction_db;
        assert!((reduction_db + 19.0).abs() < 0.2, "{reduction_db} dB");
    }
}

#[test]
fn a_quiet_output_gain_keeps_the_limiter_asleep() {
    let mut chain = Chain::new(Box::new(NullRemover));
    chain.set_params(&ChainParams {
        limiter_ceiling_db: -12.0,
        output_gain_db: -20.0,
        ..stages_off()
    });
    let input = sine(1_000.0, 1.0, 9_600);
    let output = run(&mut chain, &input, &[480]);

    for (sample, dry) in output.iter().zip(delayed(&input, 480)) {
        assert!((sample - dry * 0.1).abs() < 1.0e-6, "{sample}, not {dry}");
    }
}

#[test]
fn the_meters_show_the_last_whole_frame() {
    let mut chain = Chain::new(LateRemover::boxed(0, 0.1));
    let mut params = ChainParams { compressor_enabled: true, ..stages_off() };
    params.compressor.threshold_db = -40.0;
    params.compressor.ratio = 2.0;
    chain.set_params(&params);
    run(&mut chain, &sine(1_000.0, 1.0, 48_000), &[480]);

    let meters = chain.meters();
    assert!((meters.input_peak - 1.0).abs() < 1.0e-3, "{meters:?}");
    assert!(
        (meters.input_rms - std::f32::consts::FRAC_1_SQRT_2).abs() < 1.0e-3,
        "{meters:?}"
    );
    assert!((meters.removed_db + 20.0).abs() < 1.0e-3, "{meters:?}");
    assert!(
        (meters.compressor_reduction_db + 10.0).abs() < 0.2,
        "{meters:?}"
    );
    assert!((meters.output_peak - 0.0316).abs() < 1.0e-3, "{meters:?}");
}

/// Blocks that are whole frames, the largest one a host may hand over among them.
const WHOLE_FRAMES: [usize; 3] = [480, 960, 3_840];

#[test]
fn without_a_queue_only_the_remover_delays_the_sound() {
    const IMPULSE_AT: usize = 700;
    let mut impulse = vec![0.0; 9_600];
    impulse[IMPULSE_AT] = 0.5;

    for remover_samples in [0, 1, 480, 960] {
        for (blocks, queue_samples) in [
            (&[480][..], 0),
            (&[960], 0),
            (&[3_840], 0),
            (&[480, 960, 3_840], 0),
            (&[1], 480),
            (&[128], 480),
            (&[481], 480),
            (&[4_096], 480),
            // The queue stays, whatever comes after it.
            (&[128, 352, 480, 480, 480], 480),
        ] {
            let mut chain = Chain::without_queue(LateRemover::boxed(remover_samples, 1.0));
            assert_eq!(chain.latency_samples() as usize, remover_samples);
            chain.set_params(&stages_off());
            // The impulse comes once the blocks have had their say.
            run(&mut chain, &[0.0; 4_800], blocks);
            let output = run(&mut chain, &impulse, blocks);

            let context = format!("remover {remover_samples}, blocks {blocks:?}");
            let delay_samples = remover_samples + queue_samples;
            assert_eq!(chain.latency_samples() as usize, delay_samples, "{context}");
            assert!(output == delayed(&impulse, delay_samples), "{context}");
        }
    }
}

#[test]
fn without_a_queue_every_sample_is_the_one_of_a_chain_with_a_queue() {
    let input = noise(57_600);
    let changes = [
        (0, stages_on()),
        (9_600, ChainParams { bypass: true, ..stages_on() }),
        (
            30_240,
            ChainParams { strength: 0.2, highpass_hz: 300.0, ..stages_on() },
        ),
    ];
    let play = |chain: &mut Chain, blocks: &[usize]| {
        let mut output = Vec::new();
        for (index, (start, params)) in changes.iter().enumerate() {
            let end = changes.get(index + 1).map_or(input.len(), |next| next.0);
            chain.set_params(params);
            output.extend(run(chain, &input[*start..end], blocks));
        }
        output
    };

    let remover = || LateRemover::boxed(960, 0.3);
    let queued = play(&mut Chain::new(remover()), &[480]);
    assert!(is_audible(&queued));
    for block_samples in WHOLE_FRAMES {
        let mut chain = Chain::without_queue(remover());
        let output = play(&mut chain, &[block_samples]);
        assert!(delayed(&output, 480) == queued, "blocks of {block_samples}");
    }

    // With an odd block at the very start there is no difference at all.
    for block_samples in [1, 128, 481, 4_096] {
        let mut chain = Chain::without_queue(remover());
        chain.process(&[], &mut []);
        assert_eq!(chain.latency_samples(), 960, "an empty block is no block");
        let output = play(&mut chain, &[block_samples]);
        assert!(output == queued, "blocks of {block_samples}");
    }
}

/// How sharply the sound bends at its sharpest place. A smooth tone hardly bends, a click does.
fn sharpest_bend(sound: &[f32]) -> f32 {
    let bends = sound
        .windows(3)
        .map(|near| near[0] - 2.0 * near[1] + near[2]);
    bends.map(f32::abs).fold(0.0, f32::max)
}

#[test]
fn the_block_that_adds_the_queue_does_not_click() {
    const TURN: usize = 20 * FRAME_SAMPLES;
    /// Times the bend of the tone itself.
    const MOST: f32 = 5.0;

    let (mut worst_fade, mut worst_jump) = (0.0_f32, 0.0_f32);
    for frequency_hz in [75.0, 130.0, 250.0, 440.0, 1_030.0] {
        // Each start meets the tone at another place.
        for start_samples in (0..960).step_by(61) {
            let tone = sine(frequency_hz, 0.3, start_samples + TURN + 4_800);
            let input = &tone[start_samples..];
            let mut chain = Chain::without_queue(LateRemover::boxed(960, 1.0));
            chain.set_params(&stages_off());
            let mut output = run(&mut chain, &input[..TURN], &[480]);
            output.extend(run(&mut chain, &input[TURN..], &[128]));
            assert_eq!(chain.latency_samples(), 1_440);

            let (early, late) = (delayed(input, 960), delayed(input, 1_440));
            assert!(output[..TURN] == early[..TURN]);
            assert!(output[TURN + FRAME_SAMPLES..] == late[TURN + FRAME_SAMPLES..]);

            let near = TURN - FRAME_SAMPLES..TURN + 2 * FRAME_SAMPLES;
            let of_tone = sharpest_bend(input);
            let bend = |sound: &[f32]| sharpest_bend(&sound[near.clone()]) / of_tone;
            let faded = bend(&output);
            worst_fade = worst_fade.max(faded);
            assert!(
                faded < MOST,
                "{frequency_hz} Hz from {start_samples}: {faded}"
            );
            worst_jump = worst_jump.max(bend(&[&early[..TURN], &late[TURN..]].concat()));
        }
    }
    println!("faded at worst {worst_fade:.2}, a hard jump {worst_jump:.0}");
    assert!(worst_jump > 100.0 * MOST, "the measure misses a hard jump");
}

#[test]
fn the_block_that_adds_the_queue_keeps_the_ceiling() {
    for (params, ceiling_linear) in [
        (stages_off(), 0.891_251),
        (ChainParams { bypass: true, ..stages_off() }, 1.0),
    ] {
        for turn in 20..30 {
            let input = sine(130.0, 1.0, (turn + 10) * FRAME_SAMPLES);
            let mut chain = Chain::without_queue(Box::new(NullRemover));
            chain.set_params(&params);
            let (before, after) = input.split_at(turn * FRAME_SAMPLES);
            run(&mut chain, before, &[480]);
            let peak = peak(&run(&mut chain, after, &[481]));

            assert!(peak <= ceiling_linear + 1.0e-6, "frame {turn}: {peak}");
        }
    }
}

#[test]
fn a_reset_forgets_the_sound_and_keeps_the_queue() {
    let input = noise(9_600);
    for (first_block, delay_samples) in [(480, 960), (128, 1_440)] {
        let mut chain = Chain::without_queue(LateRemover::boxed(960, 0.5));
        chain.set_params(&stages_on());
        run(&mut chain, &input, &[first_block]);
        chain.reset();
        assert_eq!(chain.latency_samples(), delay_samples);

        let output = run(&mut chain, &input, &[480]);
        assert_eq!(chain.latency_samples(), delay_samples);
        let (silence, sound) = output.split_at(delay_samples as usize);
        assert!(silence.iter().all(|sample| *sample == 0.0));
        assert!(is_audible(sound));
    }
}
