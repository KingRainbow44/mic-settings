use std::path::Path;

use mic_settings_dsp::{Chain, FRAME_SAMPLES, MAX_BLOCK_SAMPLES, Remover, RemoverControls};
use mic_settings_gpu::{
    GPU_REMOVER_DELAY_SAMPLES, GpuRemover, RemoverStatus, StatusHandle, exchange_file,
};
use mic_settings_model::SelectiveRemover;
use mic_settings_state::{Engine, GpuStatus, HostReport, PassthroughReason};

use crate::com::format::FloatFormat;

/// The delay for blocks of whole frames, which is what the audio engine sends.
pub(super) const LATENCY_SAMPLES: u32 = GPU_REMOVER_DELAY_SAMPLES;

/// The most frames that fit in one call of the engine.
const MAX_PART_SAMPLES: usize = MAX_BLOCK_SAMPLES / FRAME_SAMPLES * FRAME_SAMPLES;

#[cfg(not(test))]
const FRAME_EVENT: &str = mic_settings_gpu::FRAME_EVENT;
#[cfg(test)]
const FRAME_EVENT: &str = r"Global\mic-settings-apo-test-frame";

/// The one place that picks the remover.
fn build_remover(state_file: &Path) -> GpuRemover {
    #[cfg(test)]
    crate::com::panic_point::pass();
    let cpu = SelectiveRemover::built_in();

    GpuRemover::open(cpu, &exchange_file(state_file), FRAME_EVENT)
}

/// Stands in after a panic, with the delay of the real one. No sound ever reaches it.
struct SilentRemover;

impl Remover for SilentRemover {
    fn latency_samples(&self) -> u32 {
        LATENCY_SAMPLES
    }

    fn process_frame(&mut self, _: &mut [f32; FRAME_SAMPLES], _: &RemoverControls) {}

    fn reset(&mut self) {}
}

/// The engine between a lock and its unlock, with room for the largest block.
pub(super) struct Host {
    engine: Engine,
    report: HostReport,
    /// Nothing for the host that only reports.
    gpu: Option<StatusHandle>,
    reported_gpu: GpuStatus,
    channels: usize,
    input: Box<[f32]>,
    output: Box<[f32]>,
    /// For all channels but the first: 0 is their own sound, `FRAME_SAMPLES` is all chain.
    chain_mix_samples: Option<usize>,
}

impl Host {
    /// Not for the audio thread, it opens the state file.
    pub(super) fn open(format: FloatFormat, state_file: &Path) -> Self {
        let remover = build_remover(state_file);
        let gpu = remover.status();

        Self::with_remover(Box::new(remover), Some(gpu), format, state_file)
    }

    /// Never asked for sound. It's how the state file still learns about a panic.
    pub(super) fn only_for_its_report(format: FloatFormat, state_file: &Path) -> Self {
        Self::with_remover(Box::new(SilentRemover), None, format, state_file)
    }

    fn with_remover(
        remover: Box<dyn Remover>,
        gpu: Option<StatusHandle>,
        format: FloatFormat,
        state_file: &Path,
    ) -> Self {
        let mut engine = Engine::open(Chain::without_queue(remover), state_file);
        engine.set_host_sample_rate_hz(format.sample_rate_hz);
        let report = engine.report();
        let reported_gpu = gpu_status(gpu.as_ref());
        report.set_gpu_status(reported_gpu);

        Self {
            report,
            gpu,
            reported_gpu,
            engine,
            channels: format.channels as usize,
            input: vec![0.0; MAX_PART_SAMPLES].into_boxed_slice(),
            output: vec![0.0; MAX_PART_SAMPLES].into_boxed_slice(),
            chain_mix_samples: None,
        }
    }

    pub(super) fn report(&self) -> &HostReport {
        &self.report
    }

    /// For the audio thread. No `input` means silence.
    ///
    /// # Safety
    /// Both pointers must hold `block_samples` samples of every channel. They may be the same.
    pub(super) unsafe fn process(
        &mut self,
        input: Option<*const f32>,
        output: *mut f32,
        block_samples: usize,
    ) {
        #[cfg(test)]
        crate::com::panic_point::pass();
        let channels = self.channels;
        for start in (0..block_samples).step_by(MAX_PART_SAMPLES) {
            let part_samples = MAX_PART_SAMPLES.min(block_samples - start);
            let (mono_input, mono_output) = (
                &mut self.input[..part_samples],
                &mut self.output[..part_samples],
            );
            for (index, sample) in mono_input.iter_mut().enumerate() {
                *sample = input.map_or(0.0, |input| {
                    // SAFETY: the caller promises this many samples behind `input`.
                    unsafe { input.add((start + index) * channels).read() }
                });
            }

            self.engine.process(mono_input, mono_output);
            let is_chain = self.engine.passthrough_reason() == PassthroughReason::None;
            // Nobody heard anything before the first block, so there is nothing to fade from.
            let mix_samples =
                self.chain_mix_samples
                    .get_or_insert(if is_chain { FRAME_SAMPLES } else { 0 });
            for (index, chain_sample) in mono_output.iter().enumerate() {
                *mix_samples = if is_chain {
                    FRAME_SAMPLES.min(*mix_samples + 1)
                } else {
                    mix_samples.saturating_sub(1)
                };
                let first = (start + index) * channels;
                // SAFETY: the caller promises this many samples behind `output`.
                unsafe { output.add(first).write(*chain_sample) };

                for place in first + 1..first + channels {
                    // One buffer for both is fine, nothing has written to this place yet.
                    let own = input.map_or(0.0, |input| {
                        // SAFETY: the caller promises this many samples behind `input`.
                        unsafe { input.add(place).read() }
                    });
                    // SAFETY: the caller promises this many samples behind `output`.
                    unsafe {
                        output
                            .add(place)
                            .write(mix(own, *chain_sample, *mix_samples))
                    };
                }
            }
        }
        self.report_gpu();
    }

    fn report_gpu(&mut self) {
        let status = gpu_status(self.gpu.as_ref());
        if status != self.reported_gpu {
            self.report.set_gpu_status(status);
            self.reported_gpu = status;
        }
    }
}

fn gpu_status(remover: Option<&StatusHandle>) -> GpuStatus {
    match remover.map(StatusHandle::read) {
        Some(RemoverStatus::Off) => GpuStatus::Off,
        Some(RemoverStatus::Starting) => GpuStatus::Starting,
        Some(RemoverStatus::Active) => GpuStatus::Active,
        Some(RemoverStatus::FellBackToCpu) => GpuStatus::FellBackToCpu,
        Some(RemoverStatus::NotAvailable) | None => GpuStatus::NotAvailable,
    }
}

#[cfg(test)]
impl Drop for Host {
    fn drop(&mut self) {
        crate::com::panic_point::pass();
    }
}

/// Each end is exact, as passthrough promises the same samples.
fn mix(own: f32, chain: f32, chain_mix_samples: usize) -> f32 {
    match chain_mix_samples {
        0 => own,
        FRAME_SAMPLES => chain,
        samples => own + (chain - own) * (samples as f32 / FRAME_SAMPLES as f32),
    }
}
