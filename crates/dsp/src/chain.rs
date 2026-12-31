use crate::compressor::{Compressor, CompressorShape};
use crate::filter::{Filter, FilterShape};
use crate::frame_delay::FrameDelay;
use crate::limiter::Limiter;
use crate::meters::{ChainMeters, peak_and_rms, removed_db};
use crate::params::{ChainParams, EQ_BANDS};
use crate::ramp::{carried_on, crossfade, db_to_linear, lerp, ramp_position};
use crate::remover::{Remover, RemoverControls};
use crate::{FRAME_SAMPLES, Frame};

/// Wild samples are cut here before the filters, whose math would overflow on them.
const MAX_SAMPLE: f32 = 1.0e6;

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<Chain>();
};

/// The parameters in the form the stages work with.
#[derive(Clone, Copy)]
struct Settings {
    highpass: FilterShape,
    strength: f32,
    eq: [FilterShape; EQ_BANDS],
    compressor: CompressorShape,
    ceiling_linear: f32,
    output_gain_linear: f32,
    bypass_mix: f32,
}

impl Settings {
    fn new(params: &ChainParams) -> Self {
        let switched = |enabled: bool, shape: FilterShape| {
            if enabled { shape } else { shape.flat() }
        };
        let [low, low_mid, high_mid, high] = params.eq;
        let eq = [
            FilterShape::low_shelf(low.frequency_hz, low.gain_db, low.q),
            FilterShape::peak(low_mid.frequency_hz, low_mid.gain_db, low_mid.q),
            FilterShape::peak(high_mid.frequency_hz, high_mid.gain_db, high_mid.q),
            FilterShape::high_shelf(high.frequency_hz, high.gain_db, high.q),
        ];

        Self {
            highpass: switched(
                params.highpass_enabled,
                FilterShape::highpass(params.highpass_hz),
            ),
            strength: params.strength,
            eq: eq.map(|shape| switched(params.eq_enabled, shape)),
            compressor: CompressorShape::new(params.compressor_enabled, &params.compressor),
            ceiling_linear: db_to_linear(params.limiter_ceiling_db),
            output_gain_linear: db_to_linear(params.output_gain_db),
            bypass_mix: if params.bypass { 1.0 } else { 0.0 },
        }
    }
}

/// The whole sound chain. Built on a normal thread, then moved to the audio thread.
pub struct Chain {
    params: ChainParams,
    target: Settings,
    /// Where the last frame ended, or nothing when there is no sound to ramp from.
    reached: Option<Settings>,
    collected: Frame,
    finished: Frame,
    collected_samples: usize,
    /// Without it only blocks of whole frames work, and they come out at once.
    has_queue: bool,
    highpass: Filter,
    remover: Box<dyn Remover>,
    dry_delay: FrameDelay,
    eq: [Filter; EQ_BANDS],
    compressor: Compressor,
    limiter: Limiter,
    bypass_delay: FrameDelay,
    meters: ChainMeters,
}

impl Chain {
    pub fn new(remover: Box<dyn Remover>) -> Self {
        Self::with(remover, true)
    }

    /// For a host whose blocks are whole frames. The first one that isn't adds the queue for good.
    pub fn without_queue(remover: Box<dyn Remover>) -> Self {
        Self::with(remover, false)
    }

    fn with(remover: Box<dyn Remover>, has_queue: bool) -> Self {
        let params = ChainParams::default();
        let remover_samples = remover.latency_samples() as usize;

        Self {
            params,
            target: Settings::new(&params),
            reached: None,
            collected: [0.0; FRAME_SAMPLES],
            finished: [0.0; FRAME_SAMPLES],
            collected_samples: 0,
            has_queue,
            highpass: Filter::default(),
            remover,
            dry_delay: FrameDelay::new(remover_samples),
            eq: Default::default(),
            compressor: Compressor::default(),
            limiter: Limiter::default(),
            bypass_delay: FrameDelay::new(remover_samples),
            meters: ChainMeters::default(),
        }
    }

    /// Takes effect at the next frame, over one frame.
    pub fn set_params(&mut self, params: &ChainParams) {
        // The host calls this on every block, usually with nothing new.
        if *params != self.params {
            self.params = *params;
            self.target = Settings::new(params);
        }
    }

    /// `input` and `output` are equally long, from 1 to `MAX_BLOCK_SAMPLES`.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        if !self.has_queue {
            if input.len().is_multiple_of(FRAME_SAMPLES) {
                self.process_whole_frames(input, output);
                return;
            }
            self.add_queue();
        }

        for (input_sample, output_sample) in input.iter().zip(output) {
            *output_sample = self.finished[self.collected_samples];
            self.collected[self.collected_samples] = clean(*input_sample);
            self.collected_samples += 1;

            if self.collected_samples == FRAME_SAMPLES {
                self.process_frame();
                self.collected_samples = 0;
            }
        }
    }

    /// Grows once, when a chain without a queue gets one.
    pub fn latency_samples(&self) -> u32 {
        let queue_samples = if self.has_queue { FRAME_SAMPLES } else { 0 };
        queue_samples as u32 + self.remover.latency_samples()
    }

    pub fn meters(&self) -> ChainMeters {
        self.meters
    }

    /// Forgets all sound and keeps the parameters, and the queue too if there is one.
    pub fn reset(&mut self) {
        self.reached = None;
        self.finished.fill(0.0);
        self.collected_samples = 0;
        self.highpass.reset();
        self.remover.reset();
        self.dry_delay.reset();
        self.eq.iter_mut().for_each(Filter::reset);
        self.compressor = Compressor::default();
        self.limiter = Limiter::default();
        self.bypass_delay.reset();
        self.meters = ChainMeters::default();
    }

    fn process_whole_frames(&mut self, input: &[f32], output: &mut [f32]) {
        let output_frames = output.as_chunks_mut::<FRAME_SAMPLES>().0;
        for (input, output) in input.as_chunks().0.iter().zip(output_frames) {
            self.collected = input.map(clean);
            self.process_frame();
            *output = self.finished;
        }
    }

    /// The frame that was just heard comes a second time, and that is the delay of the queue.
    fn add_queue(&mut self) {
        self.has_queue = true;
        let heard = self.finished;
        crossfade(&carried_on(&heard), &mut self.finished);

        // What we made up may be louder than the sound, but not louder than the limiter allows.
        let highest = peak_and_rms(&heard).0.max(self.target.ceiling_linear);
        for sample in &mut self.finished {
            *sample = clean(sample.clamp(-highest, highest));
        }
    }

    fn process_frame(&mut self) {
        let to = self.target;
        let from = self.reached.replace(to).unwrap_or(to);

        let mut frame = self
            .collected
            .map(|sample| sample.clamp(-MAX_SAMPLE, MAX_SAMPLE));
        self.highpass
            .process_frame(&mut frame, &from.highpass, &to.highpass);
        self.remove_noise(&mut frame, from.strength, to.strength);
        for (filter, (from, to)) in self.eq.iter_mut().zip(from.eq.iter().zip(&to.eq)) {
            filter.process_frame(&mut frame, from, to);
        }

        let compressor_reduction_db =
            self.compressor
                .process_frame(&mut frame, &from.compressor, &to.compressor);
        for (index, sample) in frame.iter_mut().enumerate() {
            *sample *= lerp(
                from.output_gain_linear,
                to.output_gain_linear,
                ramp_position(index),
            );
        }

        self.limiter
            .process_frame(&mut frame, from.ceiling_linear, to.ceiling_linear);

        let (input_peak, input_rms) = peak_and_rms(&self.collected);
        self.bypass_delay.process_frame(&mut self.collected);
        for (index, (sample, untouched)) in frame.iter_mut().zip(&self.collected).enumerate() {
            let bypass_mix = lerp(from.bypass_mix, to.bypass_mix, ramp_position(index));
            // Weighted this way round, a full bypass is exact to the last bit.
            *sample = clean(*sample * (1.0 - bypass_mix) + untouched * bypass_mix);
        }

        let (output_peak, output_rms) = peak_and_rms(&frame);
        self.finished = frame;
        self.meters = ChainMeters {
            input_peak,
            input_rms,
            output_peak,
            output_rms,
            compressor_reduction_db,
            ..self.meters
        };
    }

    fn remove_noise(&mut self, frame: &mut Frame, from_strength: f32, to_strength: f32) {
        let mut dry = *frame;
        self.dry_delay.process_frame(&mut dry);

        let controls = RemoverControls {
            remove_keyboard: self.params.remove_keyboard,
            remove_mouse: self.params.remove_mouse,
            remove_hiss: self.params.remove_hiss,
            use_gpu: self.params.gpu_enabled,
        };
        self.remover.process_frame(frame, &controls);
        // One bad number from a model would stay in the filters forever.
        *frame = frame.map(|sample| clean(sample).clamp(-MAX_SAMPLE, MAX_SAMPLE));

        for (index, (sample, dry)) in frame.iter_mut().zip(&dry).enumerate() {
            let strength = lerp(from_strength, to_strength, ramp_position(index));
            *sample = dry + strength * (*sample - dry);
        }

        self.meters.removed_db = removed_db(&dry, frame);
    }
}

/// Turns NaN, infinity and denormals into silence.
fn clean(sample: f32) -> f32 {
    if sample.is_normal() { sample } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_BLOCK_SAMPLES;
    use crate::allocation_count::allocator_calls;

    struct LateRemover(FrameDelay);

    impl Remover for LateRemover {
        fn latency_samples(&self) -> u32 {
            240
        }

        fn process_frame(&mut self, frame: &mut Frame, _controls: &RemoverControls) {
            self.0.process_frame(frame);
        }

        fn reset(&mut self) {
            self.0.reset();
        }
    }

    #[test]
    fn the_chain_never_allocates_or_frees() {
        let input: Vec<f32> = (0..MAX_BLOCK_SAMPLES)
            .map(|n| (n as f32 * 0.1).sin())
            .collect();
        let mut output = vec![0.0; MAX_BLOCK_SAMPLES];
        let all_on = ChainParams {
            eq_enabled: true,
            compressor_enabled: true,
            ..Default::default()
        };
        let bypassed = ChainParams { bypass: true, ..Default::default() };

        let builders: [fn(Box<dyn Remover>) -> Chain; 2] = [Chain::new, Chain::without_queue];
        for (first_block, build) in [1, 479, 480, 481, MAX_BLOCK_SAMPLES]
            .iter()
            .flat_map(|block| builders.map(|build| (*block, build)))
        {
            let mut chain = build(Box::new(LateRemover(FrameDelay::new(240))));
            let mut run = |chain: &mut Chain, block_samples: usize| {
                chain.process(&input[..block_samples], &mut output[..block_samples]);
            };

            let first_calls = allocator_calls(|| run(&mut chain, first_block));
            assert_eq!(first_calls, 0, "first block of {first_block}");

            let later_calls = allocator_calls(|| {
                for params in [&all_on, &bypassed, &all_on] {
                    chain.set_params(params);
                    for block_samples in [first_block, 1, 479, 480, 481, MAX_BLOCK_SAMPLES, 17, 333]
                    {
                        run(&mut chain, block_samples);
                    }
                    std::hint::black_box(chain.meters());
                    chain.reset();
                    run(&mut chain, first_block);
                }
            });
            assert_eq!(later_calls, 0, "after a first block of {first_block}");
        }
    }
}
