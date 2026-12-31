use crate::FRAME_SAMPLES;

/// Goes from just above 0 at the first sample of a frame to exactly 1 at the last.
pub(crate) fn ramp_position(sample_index: usize) -> f32 {
    (sample_index + 1) as f32 / FRAME_SAMPLES as f32
}

pub(crate) fn lerp(from: f32, to: f32, position: f32) -> f32 {
    from + (to - from) * position
}

/// Fades into `to` over one frame, without a kink at either end.
pub fn crossfade(from: &[f32; FRAME_SAMPLES], to: &mut [f32; FRAME_SAMPLES]) {
    for (index, (to, from)) in to.iter_mut().zip(from).enumerate() {
        let position = ramp_position(index);
        let smooth_position = position * position * (3.0 - 2.0 * position);
        *to = lerp(*from, *to, smooth_position);
    }
}

/// Makes up a frame that could follow `ended`, for a sound that stops and has to fade out.
pub fn carried_on(ended: &[f32; FRAME_SAMPLES]) -> [f32; FRAME_SAMPLES] {
    // Turned around its last sample, so the level and the slope go on where they were.
    let last = ended[FRAME_SAMPLES - 1];
    let backwards = |index: usize| ended[(FRAME_SAMPLES - 1).saturating_sub(index + 1)];

    std::array::from_fn(|index| 2.0 * last - backwards(index))
}

pub(crate) fn db_to_linear(gain_db: f32) -> f32 {
    10.0_f32.powf(gain_db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crossfade_starts_beside_the_old_sound_and_ends_on_the_new_one() {
        let mut faded = [-1.0; FRAME_SAMPLES];
        crossfade(&[1.0; FRAME_SAMPLES], &mut faded);

        assert!((faded[0] - 1.0).abs() < 1.0e-4);
        assert!(faded.is_sorted_by(|before, after| before >= after));
        assert_eq!(faded[FRAME_SAMPLES - 1], -1.0);
    }

    #[test]
    fn a_sound_that_ended_goes_on_with_its_level_and_its_slope() {
        let rising = std::array::from_fn(|n| n as f32);
        let next = carried_on(&rising);

        for (index, sample) in next[..FRAME_SAMPLES - 1].iter().enumerate() {
            assert_eq!(*sample, (FRAME_SAMPLES + index) as f32);
        }
    }
}
