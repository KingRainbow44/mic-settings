use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::ptr::{null_mut, write_bytes};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use mic_settings_dsp::SAMPLE_RATE_HZ;
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HANDLE};
use windows::Win32::Media::Audio::Apo::{
    APO_BUFFER_FLAGS, APO_CONNECTION_DESCRIPTOR, APO_CONNECTION_PROPERTY, APO_REG_PROPERTIES,
    APOERR_APO_LOCKED, APOERR_FORMAT_NOT_SUPPORTED, APOERR_NUM_CONNECTIONS_INVALID,
    AUDIO_SYSTEMEFFECT, AUDIO_SYSTEMEFFECT_STATE, BUFFER_SILENT, BUFFER_VALID, IAudioMediaType,
    IAudioProcessingObject_Impl, IAudioProcessingObjectConfiguration_Impl,
    IAudioProcessingObjectRT_Impl, IAudioSystemEffects_Impl, IAudioSystemEffects2_Impl,
    IAudioSystemEffects3_Impl,
};
use windows::Win32::System::Com::CoTaskMemAlloc;
use windows::core::{GUID, Ref, Result};

use crate::class;
use crate::com::exclusive::Exclusive;
use crate::com::format::FloatFormat;
use crate::com::host::{Host, LATENCY_SAMPLES};
use crate::com::object::ApoObject;

/// COM counts time in steps of 100 ns.
const TICKS_PER_SECOND: i64 = 10_000_000;

/// The sound chain as an effect on one microphone.
pub(super) struct Effect {
    state_file: PathBuf,
    /// Only there between a lock and its unlock.
    host: Exclusive<Option<Host>>,
    /// 0 until the first lock.
    channels: AtomicU32,
    /// Stays set for the rest of our life, and then we only copy.
    has_panicked: AtomicBool,
}

impl Effect {
    pub(super) fn new(state_file: PathBuf) -> Self {
        Self {
            state_file,
            host: Exclusive::new(None),
            channels: AtomicU32::new(0),
            has_panicked: AtomicBool::new(false),
        }
    }

    fn has_panicked(&self) -> bool {
        self.has_panicked.load(Ordering::Relaxed)
    }

    /// Nothing unwinds past this. `None` means that `call` panicked.
    fn catch<T>(&self, call: impl FnOnce() -> T) -> Option<T> {
        let guarded = || {
            #[cfg(test)]
            crate::com::panic_point::pass();
            call()
        };
        let result = catch_unwind(AssertUnwindSafe(guarded));
        if result.is_err() {
            self.has_panicked.store(true, Ordering::Relaxed);
        }

        result.ok()
    }

    /// Without a format on the other side any will do. We convert nothing, so both are the same.
    fn check_format(
        &self,
        other_side: Ref<IAudioMediaType>,
        requested: Ref<IAudioMediaType>,
    ) -> Result<IAudioMediaType> {
        self.catch(|| {
            let requested = requested.ok()?;
            let format = FloatFormat::read(requested)?;
            if let Some(other_side) = other_side.as_ref()
                && FloatFormat::read(other_side)? != format
            {
                return Err(APOERR_FORMAT_NOT_SUPPORTED.into());
            }

            Ok(requested.clone())
        })
        .unwrap_or(Err(E_FAIL.into()))
    }

    fn lock(
        &self,
        input: &APO_CONNECTION_DESCRIPTOR,
        output: &APO_CONNECTION_DESCRIPTOR,
    ) -> Result<()> {
        let format = FloatFormat::read(input.pFormat.as_ref().ok_or(E_POINTER)?)?;
        if format != FloatFormat::read(output.pFormat.as_ref().ok_or(E_POINTER)?)? {
            return Err(APOERR_FORMAT_NOT_SUPPORTED.into());
        }
        let Some(mut host) = self.host.try_borrow() else {
            return Err(APOERR_APO_LOCKED.into());
        };

        self.channels.store(format.channels, Ordering::Relaxed);
        // The old engine goes first, or its last report would cover the new one.
        *host = None;
        if !self.has_panicked() {
            *host = self.catch(|| Host::open(format, &self.state_file));
        }
        if self.has_panicked() {
            *host = self.catch(|| Host::only_for_its_report(format, &self.state_file));
        }

        Ok(())
    }

    /// Returns false when there is no engine to ask, or when it panicked.
    fn run_engine(
        &self,
        input: &APO_CONNECTION_PROPERTY,
        output: &mut APO_CONNECTION_PROPERTY,
    ) -> bool {
        let Some(mut host) = self.host.try_borrow() else {
            return false;
        };
        let Some(host) = host.as_mut() else {
            return false;
        };

        let samples = is_valid(input).then_some(input.pBuffer as *const f32);
        let block_samples = input.u32ValidFrameCount as usize;
        // SAFETY: the audio engine sized both buffers for the format it locked us with.
        unsafe { host.process(samples, output.pBuffer as *mut f32, block_samples) };
        // The chain is late, so silence going in can still come out as sound.
        set_result(output, input.u32ValidFrameCount, BUFFER_VALID);

        true
    }

    fn pass_through(&self, input: &APO_CONNECTION_PROPERTY, output: &mut APO_CONNECTION_PROPERTY) {
        let channels = self.channels.load(Ordering::Relaxed) as usize;
        let samples = input.u32ValidFrameCount as usize * channels;
        let (from, to) = (input.pBuffer as *const f32, output.pBuffer as *mut f32);
        let flags = if is_valid(input) {
            // SAFETY: the engine sized both buffers for this block, and `copy` allows overlap.
            unsafe { to.copy_from(from, samples) };
            BUFFER_VALID
        } else {
            // SAFETY: the engine sized the buffer for this block, and zero is a valid float.
            unsafe { write_bytes(to, 0, samples) };
            BUFFER_SILENT
        };
        set_result(output, input.u32ValidFrameCount, flags);

        if self.has_panicked()
            && let Some(host) = self.host.try_borrow()
            && let Some(host) = host.as_ref()
        {
            host.report().panic_caught();
        }
    }
}

fn is_valid(input: &APO_CONNECTION_PROPERTY) -> bool {
    input.u32BufferFlags == BUFFER_VALID
}

fn set_result(output: &mut APO_CONNECTION_PROPERTY, block_samples: u32, flags: APO_BUFFER_FLAGS) {
    output.u32ValidFrameCount = block_samples;
    output.u32BufferFlags = flags;
}

fn registration() -> APO_REG_PROPERTIES {
    let mut properties = APO_REG_PROPERTIES {
        clsid: class::CLASS_ID,
        Flags: class::FLAGS,
        u32MajorVersion: 1,
        u32MinInputConnections: 1,
        u32MaxInputConnections: 1,
        u32MinOutputConnections: 1,
        u32MaxOutputConnections: 1,
        u32MaxInstances: class::MAX_INSTANCES,
        u32NumAPOInterfaces: 1,
        iidAPOInterfaceList: [class::MAIN_INTERFACE],
        ..Default::default()
    };
    for (target, text) in [
        (&mut properties.szFriendlyName, class::FRIENDLY_NAME),
        (&mut properties.szCopyrightInfo, class::COPYRIGHT),
    ] {
        for (target, letter) in target.iter_mut().zip(text.encode_utf16()) {
            *target = letter;
        }
    }

    properties
}

impl IAudioProcessingObject_Impl for ApoObject {
    fn Reset(&self) -> Result<()> {
        // Each lock already starts with a new engine.
        Ok(())
    }

    fn GetLatency(&self) -> Result<i64> {
        Ok(i64::from(LATENCY_SAMPLES) * TICKS_PER_SECOND / i64::from(SAMPLE_RATE_HZ))
    }

    fn GetRegistrationProperties(&self) -> Result<*mut APO_REG_PROPERTIES> {
        self.effect
            .catch(|| {
                // SAFETY: the caller frees this memory with `CoTaskMemFree`.
                let memory = unsafe { CoTaskMemAlloc(size_of::<APO_REG_PROPERTIES>()) }
                    .cast::<APO_REG_PROPERTIES>();
                if memory.is_null() {
                    return Err(E_OUTOFMEMORY.into());
                }
                // SAFETY: `memory` is new and as large as this type.
                unsafe { memory.write(registration()) };

                Ok(memory)
            })
            .unwrap_or(Err(E_FAIL.into()))
    }

    fn Initialize(&self, _init_bytes: u32, _init: *const u8) -> Result<()> {
        // The chain needs nothing from it, neither the mode nor the endpoint.
        Ok(())
    }

    fn IsInputFormatSupported(
        &self,
        output: Ref<IAudioMediaType>,
        requested: Ref<IAudioMediaType>,
    ) -> Result<IAudioMediaType> {
        self.effect.check_format(output, requested)
    }

    fn IsOutputFormatSupported(
        &self,
        input: Ref<IAudioMediaType>,
        requested: Ref<IAudioMediaType>,
    ) -> Result<IAudioMediaType> {
        self.effect.check_format(input, requested)
    }

    fn GetInputChannelCount(&self) -> Result<u32> {
        Ok(self.effect.channels.load(Ordering::Relaxed))
    }
}

impl IAudioProcessingObjectConfiguration_Impl for ApoObject {
    fn LockForProcess(
        &self,
        input_count: u32,
        inputs: *const *const APO_CONNECTION_DESCRIPTOR,
        output_count: u32,
        outputs: *const *const APO_CONNECTION_DESCRIPTOR,
    ) -> Result<()> {
        self.effect
            .catch(|| {
                if input_count != 1 || output_count != 1 || inputs.is_null() || outputs.is_null() {
                    return Err(APOERR_NUM_CONNECTIONS_INVALID.into());
                }
                // SAFETY: the engine passes one descriptor on each side, alive during the call.
                let (input, output) = unsafe { ((*inputs).as_ref(), (*outputs).as_ref()) };

                self.effect
                    .lock(input.ok_or(E_POINTER)?, output.ok_or(E_POINTER)?)
            })
            .unwrap_or(Err(E_FAIL.into()))
    }

    fn UnlockForProcess(&self) -> Result<()> {
        // A panic here has nothing left to break, the stream is over.
        self.effect.catch(|| {
            if let Some(mut host) = self.effect.host.try_borrow() {
                *host = None;
            }
        });

        Ok(())
    }
}

impl IAudioProcessingObjectRT_Impl for ApoObject {
    fn APOProcess(
        &self,
        input_count: u32,
        inputs: *const *const APO_CONNECTION_PROPERTY,
        output_count: u32,
        outputs: *mut *mut APO_CONNECTION_PROPERTY,
    ) {
        if input_count == 0 || output_count == 0 || inputs.is_null() || outputs.is_null() {
            return;
        }
        // SAFETY: the engine passes two separate connections that live as long as the call.
        let (input, output) = unsafe { ((*inputs).as_ref(), (*outputs).as_mut()) };
        let (Some(input), Some(output)) = (input, output) else {
            return;
        };

        let effect = &self.effect;
        let is_done = !effect.has_panicked()
            && effect
                .catch(|| effect.run_engine(input, output))
                .unwrap_or(false);
        if !is_done {
            effect.pass_through(input, output);
        }
    }

    fn CalcInputFrames(&self, output_samples: u32) -> u32 {
        output_samples
    }

    fn CalcOutputFrames(&self, input_samples: u32) -> u32 {
        input_samples
    }
}

impl IAudioSystemEffects_Impl for ApoObject {}

impl IAudioSystemEffects2_Impl for ApoObject {
    fn GetEffectsList(&self, effects: *mut *mut GUID, count: *mut u32, _: HANDLE) -> Result<()> {
        write_empty_list(effects, count)
    }
}

impl IAudioSystemEffects3_Impl for ApoObject {
    fn GetControllableSystemEffectsList(
        &self,
        effects: *mut *mut AUDIO_SYSTEMEFFECT,
        count: *mut u32,
        _: HANDLE,
    ) -> Result<()> {
        write_empty_list(effects, count)
    }

    fn SetAudioSystemEffectState(&self, _: &GUID, _: AUDIO_SYSTEMEFFECT_STATE) -> Result<()> {
        Err(E_INVALIDARG.into())
    }
}

/// None of Windows' own effect names fits our chain, so apps are told of none.
fn write_empty_list<T>(list: *mut *mut T, count: *mut u32) -> Result<()> {
    if list.is_null() || count.is_null() {
        return Err(E_POINTER.into());
    }
    // SAFETY: checked for null, and COM gives us a writable place.
    unsafe { list.write(null_mut()) };
    // SAFETY: checked for null, and COM gives us a writable place.
    unsafe { count.write(0) };

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::mem::ManuallyDrop;

    use mic_settings_dsp::ChainParams;
    use mic_settings_gpu::{Exchange, Helper, exchange_file};
    use mic_settings_state::{GpuStatus, HostStatus, PassthroughReason, StateWriter};
    use windows::Win32::Media::Audio::Apo::{
        BUFFER_INVALID, IAudioProcessingObject, IAudioProcessingObjectConfiguration,
        IAudioProcessingObjectRT, IAudioSystemEffects3,
    };
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::core::{IUnknown, Interface};

    use super::*;
    use crate::allocation_count::allocator_calls;
    use crate::com::format::tests::{float, integer};
    use crate::com::panic_point;
    use crate::test_folder::TestFolder;

    const CHAIN_DELAY_SAMPLES: usize = 960;
    const BLOCKS: [usize; 6] = [1, 479, 480, 481, 4096, 10_000];

    struct Stream {
        object: IUnknown,
        channels: usize,
    }

    impl Stream {
        /// An APO that is locked at 48 kHz.
        fn open(state_file: PathBuf, channels: usize) -> Self {
            let stream = Self::closed(state_file, channels);
            stream.lock(&float(48_000.0, channels as u32)).unwrap();

            stream
        }

        fn closed(state_file: PathBuf, channels: usize) -> Self {
            // SAFETY: `create` returns one reference, and we take it over.
            let object = unsafe { IUnknown::from_raw(ApoObject::create(null_mut(), state_file)) };
            Self { object, channels }
        }

        fn interface<T: Interface>(&self) -> T {
            self.object.cast().unwrap()
        }

        fn lock(&self, format: &IAudioMediaType) -> Result<()> {
            self.lock_between(format, format)
        }

        fn lock_between(&self, input: &IAudioMediaType, output: &IAudioMediaType) -> Result<()> {
            let descriptor = |format: &IAudioMediaType| APO_CONNECTION_DESCRIPTOR {
                pFormat: ManuallyDrop::new(Some(format.clone())),
                ..Default::default()
            };
            let (mut input, mut output) = (descriptor(input), descriptor(output));
            let configuration: IAudioProcessingObjectConfiguration = self.interface();
            // SAFETY: both descriptors outlive the call.
            let locked = unsafe { configuration.LockForProcess(&[&input], &[&output]) };
            // SAFETY: nothing uses the formats after this.
            unsafe { ManuallyDrop::drop(&mut input.pFormat) };
            // SAFETY: nothing uses the formats after this.
            unsafe { ManuallyDrop::drop(&mut output.pFormat) };

            locked
        }

        fn unlock(&self) {
            let configuration: IAudioProcessingObjectConfiguration = self.interface();
            // SAFETY: a plain call on a live object.
            unsafe { configuration.UnlockForProcess() }.unwrap();
        }

        /// Returns the flags of the output and what the call allocated.
        fn process_into(
            &self,
            input: *const f32,
            output: *mut f32,
            samples: usize,
            flags: APO_BUFFER_FLAGS,
        ) -> (APO_BUFFER_FLAGS, usize) {
            let block_samples = (samples / self.channels) as u32;
            let input = APO_CONNECTION_PROPERTY {
                pBuffer: input as usize,
                u32ValidFrameCount: block_samples,
                u32BufferFlags: flags,
                u32Signature: 0,
            };
            let mut output =
                APO_CONNECTION_PROPERTY { pBuffer: output as usize, ..Default::default() };
            let (inputs, mut outputs) = ([&raw const input], [&raw mut output]);
            let realtime: IAudioProcessingObjectRT = self.interface();
            let allocations = allocator_calls(|| {
                // SAFETY: both connections and their buffers outlive the call.
                unsafe { realtime.APOProcess(1, inputs.as_ptr(), 1, outputs.as_mut_ptr()) };
            });

            assert_eq!(output.u32ValidFrameCount, block_samples);
            (output.u32BufferFlags, allocations)
        }

        fn process(&self, input: &[f32], block_samples: usize) -> Vec<f32> {
            let mut output = vec![9.0; input.len()];
            let block = block_samples * self.channels;
            for (input, output) in input.chunks(block).zip(output.chunks_mut(block)) {
                let (flags, allocations) = self.process_into(
                    input.as_ptr(),
                    output.as_mut_ptr(),
                    input.len(),
                    BUFFER_VALID,
                );
                assert_eq!(flags, BUFFER_VALID);
                assert_eq!(allocations, 0, "blocks of {block_samples}");
            }

            output
        }
    }

    /// With these the chain is only a delay.
    fn stages_off() -> ChainParams {
        ChainParams {
            remove_keyboard: false,
            remove_mouse: false,
            highpass_enabled: false,
            ..Default::default()
        }
    }

    fn state_file(folder: &TestFolder, params: &ChainParams) -> StateWriter {
        StateWriter::create(&folder.state_file(), params).unwrap()
    }

    /// Another sound on every channel, and never the same sample twice in a row.
    fn sound(block_samples: usize, channels: usize) -> Vec<f32> {
        (0..block_samples * channels)
            .map(|index| 0.4 * (index as f32 * 0.37).sin())
            .collect()
    }

    #[track_caller]
    fn assert_close(output: &[f32], expected: impl Iterator<Item = f32>) {
        for (index, (sample, expected)) in output.iter().zip(expected).enumerate() {
            let difference = (sample - expected).abs();
            assert!(
                difference < 1.0e-6,
                "sample {index}: {sample}, not {expected}"
            );
        }
    }

    #[test]
    fn channel_0_goes_through_the_chain_into_every_channel_without_an_allocation() {
        for channels in [1, 2] {
            // Only whole frames go through without a queue.
            for (block_samples, delay_samples) in [
                (480, CHAIN_DELAY_SAMPLES),
                (960, CHAIN_DELAY_SAMPLES),
                (9_600, CHAIN_DELAY_SAMPLES),
                (1, CHAIN_DELAY_SAMPLES + 480),
                (479, CHAIN_DELAY_SAMPLES + 480),
                (481, CHAIN_DELAY_SAMPLES + 480),
            ] {
                let folder = TestFolder::new();
                let writer = state_file(&folder, &stages_off());
                let stream = Stream::open(folder.state_file(), channels);
                let input = sound(12_000, channels);
                let output = stream.process(&input[..9_600 * channels], block_samples);
                let reported_samples = writer.read_report().latency_samples;
                assert_eq!(reported_samples as usize, delay_samples);

                let delayed = (0..delay_samples)
                    .map(|_| 0.0)
                    .chain(input.iter().copied().step_by(channels));
                let expected = delayed.flat_map(|sample| (0..channels).map(move |_| sample));
                assert_close(&output, expected);
            }
        }
    }

    #[test]
    fn a_helper_is_heard_and_the_state_file_tells_of_it() {
        let folder = TestFolder::new();
        // With every switch off nobody would hear the helper.
        let gpu_enabled = ChainParams {
            gpu_enabled: true,
            remove_mouse: true,
            ..stages_off()
        };
        let mut writer = state_file(&folder, &gpu_enabled);
        let gpu_file = exchange_file(&folder.state_file());
        let stream = Stream::open(folder.state_file(), 1);
        stream.process(&[0.1; 480], 480);
        assert_eq!(writer.read_report().gpu_status, GpuStatus::NotAvailable);

        // The file is only looked for when a stream is locked.
        Exchange::create(&gpu_file).unwrap();
        stream.process(&[0.1; 480], 480);
        assert_eq!(writer.read_report().gpu_status, GpuStatus::NotAvailable);
        stream.unlock();
        stream.lock(&float(48_000.0, 1)).unwrap();
        assert_eq!(writer.read_report().gpu_status, GpuStatus::Off);

        let other_folder = TestFolder::new();
        let _other_writer = state_file(&other_folder, &gpu_enabled);
        let cpu_alone = Stream::open(other_folder.state_file(), 1);
        let mut from_cpu = Vec::new();

        let mut helper = Helper::open(&gpu_file, "mic-settings-apo-test-helper").unwrap();
        let mut heard = Vec::new();
        for expected in [GpuStatus::Starting, GpuStatus::Active, GpuStatus::Active] {
            heard = stream.process(&[0.1; 480], 480);
            from_cpu = cpu_alone.process(&[0.1; 480], 480);
            assert_eq!(writer.read_report().gpu_status, expected);
            let request = helper.take().unwrap();
            helper.answer(request.number, &[0.3; 480]);
        }
        assert_close(&heard, std::iter::repeat(0.3));
        assert!(from_cpu.iter().all(|sample| (sample - 0.3).abs() > 0.1));

        for _ in 0..12 {
            heard = stream.process(&[0.1; 480], 480);
            from_cpu = cpu_alone.process(&[0.1; 480], 480);
        }
        assert_close(&heard, from_cpu.iter().copied());
        assert!(from_cpu.iter().all(|sample| (sample - 0.3).abs() > 0.1));
        assert_eq!(writer.read_report().gpu_status, GpuStatus::FellBackToCpu);
        writer.write_params(&stages_off()).unwrap();
        stream.process(&[0.1; 480], 480);
        assert_eq!(writer.read_report().gpu_status, GpuStatus::Off);
    }

    #[test]
    fn a_stream_that_ends_no_longer_says_that_the_gpu_is_in_use() {
        let folder = TestFolder::new();
        let gpu_enabled = ChainParams { gpu_enabled: true, ..stages_off() };
        let writer = state_file(&folder, &gpu_enabled);
        let gpu_file = exchange_file(&folder.state_file());
        Exchange::create(&gpu_file).unwrap();
        let stream = Stream::open(folder.state_file(), 1);
        let mut helper = Helper::open(&gpu_file, "mic-settings-apo-test-end").unwrap();
        for _ in 0..3 {
            stream.process(&[0.1; 480], 480);
            let request = helper.take().unwrap();
            helper.answer(request.number, &[0.3; 480]);
        }
        assert_eq!(writer.read_report().gpu_status, GpuStatus::Active);

        stream.unlock();
        assert_eq!(writer.read_report().gpu_status, GpuStatus::Off);
    }

    #[test]
    fn the_model_works_in_the_chain() {
        let folder = TestFolder::new();
        let hiss_only = ChainParams { remove_hiss: true, ..stages_off() };
        let _writer = state_file(&folder, &hiss_only);
        let mut state = 0x1234_5678_u32;
        let hiss: Vec<f32> = std::iter::repeat_with(|| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            0.02 * (state as f32 / u32::MAX as f32 - 0.5)
        })
        .take(48_000)
        .collect();
        let output = Stream::open(folder.state_file(), 1).process(&hiss, 480);

        let energy = |sound: &[f32]| sound.iter().map(|sample| sample * sample).sum::<f32>();
        let kept = energy(&output[24_000..]) / energy(&hiss[24_000..]);
        assert!(kept < 0.25, "{kept} of the hiss is still there");
    }

    #[test]
    fn a_new_set_of_parameters_is_taken_without_an_allocation() {
        let folder = TestFolder::new();
        let mut writer = state_file(&folder, &stages_off());
        let stream = Stream::open(folder.state_file(), 1);
        stream.process(&[0.1; 4_800], 480);

        let louder = ChainParams { output_gain_db: 6.0, ..stages_off() };
        writer.write_params(&louder).unwrap();
        let output = stream.process(&[0.1; 4_800], 480);
        assert_close(&output[4_000..], std::iter::repeat(0.199_526_23));
    }

    #[test]
    fn one_buffer_for_input_and_output_works() {
        for channels in [1, 2] {
            let folder = TestFolder::new();
            let _writer = state_file(&folder, &stages_off());
            let expected = Stream::open(folder.state_file(), channels)
                .process(&sound(10_000, channels), 10_000);

            let stream = Stream::open(folder.state_file(), channels);
            let mut buffer = sound(10_000, channels);
            let place = buffer.as_mut_ptr();
            let samples = buffer.len();
            stream.process_into(place, place, samples, BUFFER_VALID);
            assert!(buffer == expected);
        }
    }

    #[test]
    fn a_missing_state_file_gives_passthrough() {
        for channels in [1, 2, 6] {
            let folder = TestFolder::new();
            let stream = Stream::open(folder.state_file(), channels);
            for block_samples in BLOCKS {
                let input = sound(12_000, channels);
                assert!(stream.process(&input, block_samples) == input);

                let mut buffer = input.clone();
                let (place, samples) = (buffer.as_mut_ptr(), buffer.len());
                stream.process_into(place, place, samples, BUFFER_VALID);
                assert!(buffer == input, "one buffer for both, {channels} channels");
            }

            assert!(!folder.state_file().exists());
        }
    }

    #[test]
    fn every_channel_fades_when_the_chain_goes_away_and_comes_back() {
        let folder = TestFolder::new();
        let _writer = state_file(&folder, &stages_off());
        let good = std::fs::read(folder.state_file()).unwrap();
        let stream = Stream::open(folder.state_file(), 2);
        let input = [0.3, -0.3].repeat(2_400);
        let settled = |output: &[f32]| [output[output.len() - 2], output[output.len() - 1]];
        assert_eq!(settled(&stream.process(&input, 480)), [0.3, 0.3]);

        let mut last = 0.3;
        for (content, expected) in [(vec![0; good.len()], -0.3), (good, 0.3)] {
            // Windows doesn't let anybody cut a mapped file short, so this only overwrites it.
            let mut options = std::fs::OpenOptions::new();
            let mut file = options.write(true).open(folder.state_file()).unwrap();
            std::io::Write::write_all(&mut file, &content).unwrap();
            let output = stream.process(&input, 480);
            for sample in output.iter().skip(1).step_by(2) {
                let step: f32 = sample - last;
                assert!(step.abs() < 0.002, "a jump from {last} to {sample}");
                last = *sample;
            }
            assert_eq!(settled(&output), [0.3, expected]);
        }
    }

    #[test]
    fn a_state_file_that_came_back_is_found_at_the_next_lock() {
        let folder = TestFolder::new();
        let stream = Stream::open(folder.state_file(), 1);
        let input = sound(4_800, 1);
        assert!(stream.process(&input, 480) == input);

        let writer = state_file(&folder, &stages_off());
        assert!(stream.process(&input, 480) == input);
        stream.unlock();
        stream.lock(&float(48_000.0, 1)).unwrap();
        let output = stream.process(&input, 480);
        assert_close(&output[CHAIN_DELAY_SAMPLES..], input.iter().copied());
        assert_eq!(writer.read_report().host_status, HostStatus::Running);

        stream.unlock();
        assert_eq!(writer.read_report().host_status, HostStatus::NotRunning);
    }

    #[test]
    fn a_buffer_that_holds_no_sound_is_silence_whatever_is_in_it() {
        let folder = TestFolder::new();
        let _writer = state_file(&folder, &stages_off());
        let (garbage, mut output) = ([0.7; 1_920], [9.0; 1_920]);
        for flags in [BUFFER_SILENT, BUFFER_INVALID] {
            let stream = Stream::open(folder.state_file(), 1);
            stream.process(&[0.3; CHAIN_DELAY_SAMPLES], 480);
            let result = stream.process_into(garbage.as_ptr(), output.as_mut_ptr(), 1_920, flags);

            assert_eq!(result, (BUFFER_VALID, 0));
            let (sound, silence) = output.split_at(CHAIN_DELAY_SAMPLES);
            assert_close(sound, std::iter::repeat(0.3));
            assert!(silence.iter().all(|sample| sample.abs() < 1.0e-6));
        }

        let never_locked = Stream::closed(folder.state_file(), 1);
        let (input, place) = (garbage.as_ptr(), output.as_mut_ptr());
        let result = never_locked.process_into(input, place, 480, BUFFER_SILENT);
        assert_eq!(result, (BUFFER_SILENT, 0));
    }

    #[test]
    fn another_rate_is_taken_and_passed_through_as_a_wrong_format() {
        let folder = TestFolder::new();
        let writer = state_file(&folder, &ChainParams::default());
        let stream = Stream::closed(folder.state_file(), 1);
        let format = float(44_100.0, 1);
        let processing: IAudioProcessingObject = stream.interface();
        // SAFETY: the format is a live COM object.
        let supported = unsafe { processing.IsInputFormatSupported(None, &format) }.unwrap();
        assert_eq!(supported, format);

        let stereo = Stream::closed(folder.state_file(), 2);
        stereo.lock(&float(44_100.0, 2)).unwrap();
        let input = sound(4_410, 2);
        assert!(stereo.process(&input, 441) == input);
        drop(stereo);

        stream.lock(&format).unwrap();
        let input = sound(4_410, 1);
        assert!(stream.process(&input, 441) == input);
        let report = writer.read_report();
        assert_eq!(report.passthrough_reason, PassthroughReason::WrongFormat);
        assert_eq!(report.host_sample_rate_hz, 44_100);
    }

    #[test]
    fn integer_samples_and_unequal_sides_are_refused() {
        let folder = TestFolder::new();
        let stream = Stream::closed(folder.state_file(), 1);
        let processing: IAudioProcessingObject = stream.interface();
        let refused = [
            // SAFETY: the format is a live COM object.
            unsafe { processing.IsInputFormatSupported(None, &integer()) }.err(),
            // SAFETY: the format is a live COM object.
            unsafe { processing.IsOutputFormatSupported(None, &integer()) }.err(),
            stream.lock(&integer()).err(),
            stream
                .lock_between(&float(48_000.0, 1), &float(48_000.0, 2))
                .err(),
            stream
                .lock_between(&float(48_000.0, 1), &float(44_100.0, 1))
                .err(),
        ];

        for error in refused {
            assert_eq!(error.unwrap().code(), APOERR_FORMAT_NOT_SUPPORTED);
        }
    }

    #[test]
    fn a_format_is_supported_exactly_when_a_lock_takes_it_with_the_other_side() {
        let folder = TestFolder::new();
        let formats = [
            float(48_000.0, 1),
            float(48_000.0, 2),
            float(44_100.0, 1),
            integer(),
        ];
        for (index, input) in formats.iter().enumerate() {
            for (other_index, output) in formats.iter().enumerate() {
                let stream = Stream::closed(folder.state_file(), 1);
                let processing: IAudioProcessingObject = stream.interface();
                let takes = stream.lock_between(input, output).is_ok();
                assert_eq!(takes, index == other_index && index < 3);

                // SAFETY: both formats are live COM objects.
                let supported = unsafe { processing.IsInputFormatSupported(output, input) };
                assert_eq!(
                    supported.is_ok(),
                    takes,
                    "input {index}, output {other_index}"
                );
                // SAFETY: both formats are live COM objects.
                let supported = unsafe { processing.IsOutputFormatSupported(input, output) };
                assert_eq!(
                    supported.is_ok(),
                    takes,
                    "input {index}, output {other_index}"
                );
            }
        }
    }

    #[test]
    fn the_delay_is_reported_in_ticks_of_100_ns() {
        let processing: IAudioProcessingObject = Stream::closed(PathBuf::new(), 1).interface();
        // SAFETY: a plain call on a live object.
        assert_eq!(unsafe { processing.GetLatency() }, Ok(200_000));
    }

    #[test]
    fn the_object_says_the_same_about_itself_as_the_registry() {
        let processing: IAudioProcessingObject = Stream::closed(PathBuf::new(), 1).interface();
        // SAFETY: a plain call on a live object.
        let memory = unsafe { processing.GetRegistrationProperties() }.unwrap();
        // SAFETY: the call succeeded, so this is a whole struct.
        let properties = unsafe { memory.read() };
        // SAFETY: the memory is ours to free, and we have a copy.
        unsafe { CoTaskMemFree(Some(memory.cast())) };

        let name = String::from_utf16_lossy(&properties.szFriendlyName);
        assert_eq!(name.trim_end_matches('\0'), class::FRIENDLY_NAME);
        assert_eq!(properties.clsid, class::CLASS_ID);
        assert_eq!(properties.Flags.0, 15);
    }

    #[test]
    fn no_effect_of_windows_is_claimed() {
        let effects: IAudioSystemEffects3 = Stream::closed(PathBuf::new(), 1).interface();
        let (mut list, mut count) = (std::ptr::dangling_mut(), 7);
        // SAFETY: both results outlive the call.
        unsafe { effects.GetControllableSystemEffectsList(&mut list, &mut count, None) }.unwrap();
        assert_eq!((list, count), (null_mut(), 0));

        let (mut ids, mut count) = (std::ptr::dangling_mut(), 7);
        // SAFETY: both results outlive the call.
        unsafe { effects.GetEffectsList(&mut ids, &mut count, HANDLE::default()) }.unwrap();
        assert_eq!((ids, count), (null_mut(), 0));
    }

    type EntryPoint = (&'static str, fn(&Stream));

    /// Every method that does more than read a number, called the way the audio engine does it.
    const ENTRY_POINTS: [EntryPoint; 5] = [
        ("GetRegistrationProperties", |stream| {
            let processing: IAudioProcessingObject = stream.interface();
            // SAFETY: a plain call on a live object.
            let _ = unsafe { processing.GetRegistrationProperties() };
        }),
        ("IsInputFormatSupported", |stream| {
            let processing: IAudioProcessingObject = stream.interface();
            // SAFETY: the format is a live COM object.
            let _ = unsafe { processing.IsInputFormatSupported(None, &float(48_000.0, 1)) };
        }),
        ("LockForProcess", |stream| {
            let _ = stream.lock(&float(48_000.0, 1));
        }),
        ("APOProcess", |stream| {
            let (input, mut output) = (sound(480, 1), [9.0; 480]);
            stream.process_into(input.as_ptr(), output.as_mut_ptr(), 480, BUFFER_VALID);
            assert!(output[..] == input || output == [0.0; 480]);
        }),
        ("UnlockForProcess", Stream::unlock),
    ];

    #[test]
    fn a_panic_in_any_entry_point_gives_passthrough_from_then_on() {
        for (name, call) in ENTRY_POINTS {
            for skipped in 0.. {
                let folder = TestFolder::new();
                let writer = state_file(&folder, &ChainParams::default());
                let stream = Stream::open(folder.state_file(), 1);
                panic_point::arm(skipped);
                call(&stream);
                if panic_point::disarm() {
                    assert!(skipped > 0, "{name} has no panic point");
                    break;
                }

                for _ in 0..2 {
                    let input = sound(4_096, 1);
                    assert!(stream.process(&input, 480) == input, "{name} {skipped}");
                    stream.lock(&float(48_000.0, 1)).unwrap();
                }
                stream.process(&sound(480, 1), 480);
                let report = writer.read_report();
                assert_eq!(report.host_status, HostStatus::Passthrough, "{name}");
                assert_eq!(report.passthrough_reason, PassthroughReason::PanicCaught);
                assert_eq!(report.latency_samples as usize, CHAIN_DELAY_SAMPLES);
            }
        }
    }

    #[test]
    fn a_panic_while_the_object_goes_away_stays_inside() {
        let stream = Stream::open(PathBuf::new(), 1);
        panic_point::arm(0);
        drop(stream);
        assert!(!panic_point::disarm(), "the engine did not go away");
    }

    #[test]
    fn a_second_lock_reports_its_own_engine_and_not_the_end_of_the_first() {
        let folder = TestFolder::new();
        let writer = state_file(&folder, &ChainParams::default());
        let stream = Stream::open(folder.state_file(), 1);
        stream.lock(&float(48_000.0, 1)).unwrap();

        assert_eq!(writer.read_report().host_status, HostStatus::Running);
    }

    #[test]
    fn a_lock_whose_engine_panics_still_gives_a_stream() {
        let folder = TestFolder::new();
        let writer = state_file(&folder, &ChainParams::default());
        let stream = Stream::closed(folder.state_file(), 2);
        // The points before it are the lock itself and the catch around the engine.
        panic_point::arm(2);
        stream.lock(&float(48_000.0, 2)).unwrap();
        assert!(!panic_point::disarm(), "the engine was not built");

        let input = sound(4_096, 2);
        assert!(stream.process(&input, 480) == input);
        assert_eq!(
            writer.read_report().passthrough_reason,
            PassthroughReason::PanicCaught
        );
    }
}
