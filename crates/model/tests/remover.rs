use std::f32::consts::TAU;

use mic_settings_dsp::{
    Chain, ChainParams, FRAME_SAMPLES, MAX_ADDED_DELAY_SAMPLES, Remover, RemoverControls,
};
use mic_settings_model::SelectiveRemover;

const SMALL_WEIGHTS: &[u8] = include_bytes!("golden/small_weights.bin");
/// How far we may be from the Python that trained the network.
const TOLERANCE: f32 = 1.0e-4;

const OFF: RemoverControls = switches(false, false, false);
const CLICKS: RemoverControls = switches(true, true, false);
const HISS: RemoverControls = switches(false, false, true);
const ALL: RemoverControls = switches(true, true, true);

const fn switches(keyboard: bool, mouse: bool, hiss: bool) -> RemoverControls {
    RemoverControls {
        remove_keyboard: keyboard,
        remove_mouse: mouse,
        remove_hiss: hiss,
        use_gpu: false,
    }
}

fn floats(name: &str) -> Vec<f32> {
    let path = format!("{}/tests/golden/{name}", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(path).unwrap();
    let (values, rest) = bytes.as_chunks::<4>();
    assert!(rest.is_empty());

    values.iter().copied().map(f32::from_le_bytes).collect()
}

/// `controls` gives the switches of each frame.
fn run(
    remover: &mut SelectiveRemover,
    input: &[f32],
    controls: impl Fn(usize) -> RemoverControls,
) -> Vec<f32> {
    let mut output = input.to_vec();
    for (index, frame) in output
        .as_chunks_mut::<FRAME_SAMPLES>()
        .0
        .iter_mut()
        .enumerate()
    {
        remover.process_frame(frame, &controls(index));
    }

    output
}

#[track_caller]
fn worst_difference(output: &[f32], expected: &[f32]) -> f32 {
    assert_eq!(output.len(), expected.len());
    assert!(output.iter().all(|sample| sample.is_finite()));
    let differences = output.iter().zip(expected).map(|(a, b)| (a - b).abs());

    differences.fold(0.0, f32::max)
}

/// Where the gains start among the weights of the small network.
const GAIN_WEIGHTS: usize = 13_104;
const GAIN_BIAS: usize = GAIN_WEIGHTS + BANDS * HIDDEN;
const BANDS: usize = 20;
const HIDDEN: usize = 24;
const FEATURES: usize = 95;
const FIRST_WEIGHT: usize = 8 + 4 * (12 + BANDS);
/// A real and an imaginary part for 5 taps of 32 low bins.
const FILTER_VALUES: usize = 2 * 5 * 32;
const FILTER_BIAS: usize = GAIN_BIAS + BANDS + FILTER_VALUES * HIDDEN;

/// The small network with nothing but these weights in it.
fn made_up_remover(weights: impl Iterator<Item = (usize, f32)>) -> SelectiveRemover {
    let mut file = SMALL_WEIGHTS.to_vec();
    file[FIRST_WEIGHT..].fill(0);
    let places = file[FIRST_WEIGHT..].as_chunks_mut().0;
    for (index, weight) in weights {
        places[index] = weight.to_le_bytes();
    }

    SelectiveRemover::from_weights(&file).unwrap()
}

/// Every gain is 1, so it changes nothing.
fn open_remover() -> SelectiveRemover {
    made_up_remover((0..BANDS).map(|band| (GAIN_BIAS + band, 40.0)))
}

/// The gains follow the switches at once, and the filter adds to the lowest bins of this frame.
fn switched_remover() -> SelectiveRemover {
    let units = (0..3).map(|unit| (unit * FEATURES + FEATURES - 3 + unit, 1.0));
    let gains = (0..BANDS).flat_map(|band| {
        let row = GAIN_WEIGHTS + band * HIDDEN;
        let by_switch = [(row, -1.0), (row + 1, -1.0), (row + 2, -5.0)];
        by_switch.into_iter().chain([(GAIN_BIAS + band, 3.0)])
    });
    let filter = (0..8).map(|bin| (FILTER_BIAS + 2 * bin, 0.5));

    made_up_remover(units.chain(gains).chain(filter))
}

/// The small network, deaf to its three switches, so they can't change what it remembers.
fn switch_deaf_remover() -> SelectiveRemover {
    let mut file = SMALL_WEIGHTS.to_vec();
    let encode = &mut file[FIRST_WEIGHT..][..4 * HIDDEN * FEATURES];
    for unit in encode.as_chunks_mut::<{ 4 * FEATURES }>().0 {
        unit[4 * (FEATURES - 3)..].fill(0);
    }

    SelectiveRemover::from_weights(&file).unwrap()
}

fn delayed(input: &[f32], delay_samples: usize) -> Vec<f32> {
    let kept = &input[..input.len() - delay_samples];
    [&vec![0.0; delay_samples], kept].concat()
}

/// With these the chain is only its delay and the remover.
fn only_the_remover() -> ChainParams {
    ChainParams {
        remove_hiss: true,
        highpass_enabled: false,
        limiter_ceiling_db: 0.0,
        ..Default::default()
    }
}

fn run_chain(chain: &mut Chain, input: &[f32], block_samples: &[usize]) -> Vec<f32> {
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

#[test]
fn the_built_in_network_sounds_like_the_one_in_python() {
    let input = floats("input.f32");
    assert_eq!(input.len(), 192_000);
    for (controls, expected) in [
        (CLICKS, "output_clicks.f32"),
        (HISS, "output_hiss.f32"),
        (ALL, "output_all.f32"),
    ] {
        let output = run(&mut SelectiveRemover::built_in(), &input, |_| controls);
        let worst = worst_difference(&output, &floats(expected));
        println!("{expected}: largest difference {worst:e}");
        assert!(worst <= TOLERANCE, "{expected}: {worst}");
    }
}

#[test]
fn a_network_of_other_sizes_only_needs_its_own_file() {
    let mut remover = SelectiveRemover::from_weights(SMALL_WEIGHTS).unwrap();
    let mut controls = ALL;
    controls.remove_mouse = false;
    let output = run(&mut remover, &floats("input.f32")[..48_000], |_| controls);

    let worst = worst_difference(&output, &floats("small_output.f32"));
    println!("largest difference {worst:e}");
    assert!(worst <= TOLERANCE, "{worst}");
}

#[test]
fn an_impulse_comes_out_after_the_reported_delay() {
    for (controls, open) in [(OFF, false), (OFF, true), (ALL, true)] {
        for position in [0, 1, 479, 480, 700] {
            let mut remover = if open {
                open_remover()
            } else {
                SelectiveRemover::built_in()
            };
            assert_eq!(remover.latency_samples(), 480);

            let mut input = vec![0.0; 5 * FRAME_SAMPLES];
            input[position] = 0.5;
            let output = run(&mut remover, &input, |_| controls);
            let worst = worst_difference(&output, &delayed(&input, 480));
            assert!(worst < 1.0e-6, "{controls:?}, at {position}: {worst}");
        }
    }
}

#[test]
fn the_chain_with_the_model_reports_its_impulse_delay_and_keeps_the_limit() {
    for block_samples in [1, 128, 480, 1024, 4096] {
        let mut chain = Chain::new(Box::new(open_remover()));
        chain.set_params(&only_the_remover());
        let latency_samples = chain.latency_samples() as usize;
        assert_eq!(latency_samples, 960);
        assert!(latency_samples <= MAX_ADDED_DELAY_SAMPLES);

        let mut input = vec![0.0; 10 * FRAME_SAMPLES];
        input[600] = 0.5;
        let output = run_chain(&mut chain, &input, &[block_samples]);
        let worst = worst_difference(&output, &delayed(&input, latency_samples));
        assert!(worst < 1.0e-6, "blocks of {block_samples}: {worst}");
    }
}

#[test]
fn with_every_switch_off_the_input_comes_out_untouched_and_late() {
    let input = &floats("input.f32")[..48_000];
    let output = run(&mut SelectiveRemover::built_in(), input, |_| OFF);
    assert_eq!(output, delayed(input, 480));

    // One frame after the switches went off nothing of the network is left.
    let controls = |frame| if frame < 50 { ALL } else { OFF };
    let output = run(&mut SelectiveRemover::built_in(), input, controls);
    let settled = 51 * FRAME_SAMPLES;
    assert_ne!(output[..settled], delayed(input, 480)[..settled]);
    assert_eq!(output[settled..], delayed(input, 480)[settled..]);
}

#[test]
fn what_it_heard_while_every_switch_was_off_counts_when_one_comes_back_on() {
    const BACK_ON: usize = 60;
    let input = &floats("input.f32")[..48_000];
    let controls = |frame| {
        if (20..BACK_ON).contains(&frame) {
            OFF
        } else {
            ALL
        }
    };
    let output = run(&mut switch_deaf_remover(), input, controls);
    let never_off = run(&mut switch_deaf_remover(), input, |_| ALL);

    let faded = (BACK_ON + 1) * FRAME_SAMPLES;
    assert_ne!(output[..faded], never_off[..faded]);
    assert_eq!(output[faded..], never_off[faded..]);
}

/// How sharply the sound bends at its sharpest place. A smooth tone hardly bends, a click does.
fn sharpest_bend(sound: &[f32]) -> f32 {
    let bends = sound
        .windows(3)
        .map(|near| near[0] - 2.0 * near[1] + near[2]);
    bends.map(f32::abs).fold(0.0, f32::max)
}

#[test]
fn a_switch_that_changes_during_a_tone_does_not_click() {
    const CHANGE_FRAME: usize = 40;
    const CHANGE: usize = CHANGE_FRAME * FRAME_SAMPLES;
    /// Times the bend of the tone itself. A fade over one frame bends a little more than that.
    const MOST: f32 = 5.0;

    // Every frame starts at a crest, where a sudden change of the gain is the largest step.
    let tone = |n: usize| 0.3 * (TAU * (n % FRAME_SAMPLES) as f32 / FRAME_SAMPLES as f32).cos();
    let input: Vec<f32> = (0..60 * FRAME_SAMPLES).map(tone).collect();
    let near = CHANGE - 2 * FRAME_SAMPLES..CHANGE + 10 * FRAME_SAMPLES;
    let of_tone = sharpest_bend(&input);
    let bend = |output: &[f32]| sharpest_bend(&output[near.clone()]) / of_tone;

    let kinds = [OFF, CLICKS, HISS, ALL];
    for (from, to) in kinds.iter().flat_map(|from| kinds.map(|to| (*from, to))) {
        if from == to {
            continue;
        }
        let controls = |frame| if frame < CHANGE_FRAME { from } else { to };
        let faded = bend(&run(&mut switched_remover(), &input, controls));

        let before = run(&mut switched_remover(), &input, |_| from);
        let after = run(&mut switched_remover(), &input, |_| to);
        let hard_cut = bend(&[&before[..CHANGE], &after[CHANGE..]].concat());
        println!("faded {faded:.2}, hard cut {hard_cut:.0}");
        assert!(faded < MOST, "{from:?} to {to:?}: {faded}");
        assert!(hard_cut > 100.0 * MOST, "the measure misses a hard cut");
    }
}

#[test]
fn a_sample_that_is_no_number_counts_as_silence_and_is_then_forgotten() {
    let mut input = floats("input.f32")[..48_000].to_vec();
    let mut healed = input.clone();
    let bad_ones = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX];
    for (index, bad) in (4_000..9_000).step_by(37).zip(bad_ones.iter().cycle()) {
        input[index] = *bad;
        healed[index] = 0.0;
    }

    for controls in [ALL, OFF] {
        let output = run(&mut SelectiveRemover::built_in(), &input, |_| controls);
        let expected = run(&mut SelectiveRemover::built_in(), &healed, |_| controls);
        assert!(output.iter().all(|sample| sample.is_finite()));
        assert_eq!(output, expected);
    }
}

#[test]
fn a_reset_forgets_the_sound() {
    let input = floats("input.f32");
    let (first, second) = input.split_at(48_000);
    let second = &second[..48_000];
    for controls in [ALL, OFF] {
        let mut remover = SelectiveRemover::built_in();
        let unreset = run(&mut remover, first, |_| ALL);
        assert_ne!(unreset, first);
        remover.reset();

        let expected = run(&mut SelectiveRemover::built_in(), second, |_| controls);
        assert_eq!(run(&mut remover, second, |_| controls), expected);
    }
}

#[test]
fn the_block_size_of_the_host_changes_nothing() {
    let input = &floats("input.f32")[..96_000];
    let frame_by_frame = run(&mut SelectiveRemover::built_in(), input, |_| ALL);
    let new_chain = || {
        let mut chain = Chain::new(Box::new(SelectiveRemover::built_in()));
        chain.set_params(&only_the_remover());
        chain
    };
    let in_frames = run_chain(&mut new_chain(), input, &[FRAME_SAMPLES]);
    // The chain mixes the strength in, and that rounds.
    let worst = worst_difference(&in_frames, &delayed(&frame_by_frame, FRAME_SAMPLES));
    assert!(worst < 1.0e-6, "{worst}");

    for blocks in [&[1][..], &[128], &[1024], &[4096], &[1, 4096, 479, 481, 64]] {
        let output = run_chain(&mut new_chain(), input, blocks);
        assert!(output == in_frames, "blocks of {blocks:?}");
    }
}
