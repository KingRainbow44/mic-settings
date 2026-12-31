//! The vectors that `train/` exported with the weights, and a small made-up network.

pub(crate) const SMALL_WEIGHTS: &[u8] = include_bytes!("../tests/golden/small_weights.bin");
pub(crate) const INPUT: &[u8] = include_bytes!("../tests/golden/input.f32");
pub(crate) const FEATURES_ALL: &[u8] = include_bytes!("../tests/golden/features_all.f32");
pub(crate) const NETWORK_ALL: &[u8] = include_bytes!("../tests/golden/network_all.f32");

pub(crate) fn floats(bytes: &[u8]) -> Vec<f32> {
    let (values, rest) = bytes.as_chunks::<4>();
    assert!(rest.is_empty());

    values.iter().copied().map(f32::from_le_bytes).collect()
}

#[track_caller]
pub(crate) fn assert_close(values: &[f32], expected: &[f32], tolerance: f32) {
    assert_eq!(values.len(), expected.len());
    for (index, (value, expected)) in values.iter().zip(expected).enumerate() {
        let difference = (value - expected).abs();
        assert!(
            difference <= tolerance,
            "value {index}: {value}, not {expected}"
        );
    }
}
