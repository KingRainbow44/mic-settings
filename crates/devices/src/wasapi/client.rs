use std::ptr;

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDCLNT_STREAMOPTIONS_RAW, AudioCategory_Other,
    AudioClientProperties, IAudioCaptureClient, IAudioClient3, IAudioRenderClient, IMMDevice,
    WAVEFORMATEX,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoTaskMemFree};

use crate::wasapi::com::{Event, failed};
use crate::wasapi::endpoint::{default_output, open_endpoint};
use crate::wasapi::frames::{Encoding, FrameReader, WaveFormat, write_float_frames};
use crate::{CaptureMode, DeviceError, DeviceId, STREAM_RATE_HZ};

/// WASAPI counts time in steps of 100 ns.
const TICKS_PER_SECOND: i64 = 10_000_000;
const RELAXED_BUFFER_TICKS: i64 = TICKS_PER_SECOND / 5;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pace {
    /// A deep buffer, so a busy PC loses nothing.
    Relaxed,
    /// The shortest period the driver offers in shared mode.
    Shortest,
}

pub(super) struct Packet<'a> {
    pub(super) samples: &'a [f32],
    /// Did the system lose sound just before this packet?
    pub(super) follows_gap: bool,
}

/// Turns the packets of one stream into mono sound.
struct PacketReader {
    reader: FrameReader,
    mono: Box<[f32]>,
    has_delivered: bool,
}

impl PacketReader {
    fn new(reader: FrameReader, block_samples: usize) -> Self {
        Self {
            reader,
            mono: vec![0.0; block_samples].into_boxed_slice(),
            has_delivered: false,
        }
    }

    /// Hands one packet to `sink`, in blocks, and returns how many samples it held.
    fn read(&mut self, bytes: &[u8], flags: u32, sink: &mut impl FnMut(Packet<'_>)) -> usize {
        let has_flag = |flag: i32| flags & flag as u32 != 0;
        let is_silent = has_flag(AUDCLNT_BUFFERFLAGS_SILENT.0);
        // The first packet always carries this flag.
        let mut follows_gap =
            has_flag(AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0) && self.has_delivered;
        self.has_delivered = true;

        let mut read_samples = 0;
        for block in bytes.chunks(self.mono.len() * self.reader.block_bytes()) {
            let block_samples = self.reader.read(block, &mut self.mono);
            let samples = &mut self.mono[..block_samples];
            if is_silent {
                samples.fill(0.0);
            }

            read_samples += block_samples;
            sink(Packet { samples, follows_gap });
            follows_gap = false;
        }

        read_samples
    }
}

pub(super) struct CaptureClient {
    stream: SharedStream,
    capture: IAudioCaptureClient,
    packets: PacketReader,
}

impl CaptureClient {
    pub(super) fn open(id: &DeviceId, mode: CaptureMode, pace: Pace) -> Result<Self, DeviceError> {
        let device = open_endpoint(id)?;
        with_fallback(pace, |pace| Self::open_with(&device, mode, pace))
    }

    fn open_with(device: &IMMDevice, mode: CaptureMode, pace: Pace) -> Result<Self, DeviceError> {
        let client = activate(device)?;
        if mode == CaptureMode::Raw {
            // This has to come first, as the raw format may be another one.
            skip_effects(&client)?;
        }

        let format = MixFormat::of(&client)?;
        let reader = FrameReader::new(format.parse()?)?;
        let stream = SharedStream::open(client, format.0, pace, 0)?;
        // SAFETY: the client is initialized, and for capture.
        let capture = unsafe { stream.client.GetService() }
            .map_err(failed("opening the capture side of a stream"))?;
        let packets = PacketReader::new(reader, stream.buffer_samples);

        Ok(Self { stream, capture, packets })
    }

    pub(super) fn ready(&self) -> &Event {
        &self.stream.ready
    }

    pub(super) fn period_samples(&self) -> usize {
        self.stream.period_samples
    }

    pub(super) fn start(&self) -> Result<(), DeviceError> {
        self.stream.start()
    }

    /// Hands every waiting packet to `sink` and returns how many samples there were.
    pub(super) fn drain(&mut self, mut sink: impl FnMut(Packet<'_>)) -> Result<usize, DeviceError> {
        let mut drained_samples = 0;
        loop {
            let (mut data, mut count, mut flags) = (ptr::null_mut(), 0, 0);
            // SAFETY: the client is alive and the three results outlive the call.
            unsafe {
                self.capture
                    .GetBuffer(&mut data, &mut count, &mut flags, None, None)
            }
            .map_err(failed("reading from the microphone"))?;
            if count == 0 {
                return Ok(drained_samples);
            }

            let packet_bytes = count as usize * self.packets.reader.block_bytes();
            // SAFETY: WASAPI lends us this many bytes until 'ReleaseBuffer'.
            let bytes = unsafe { std::slice::from_raw_parts(data, packet_bytes) };
            drained_samples += self.packets.read(bytes, flags, &mut sink);
            // SAFETY: 'bytes' isn't used any more, and the count is the one we got.
            unsafe { self.capture.ReleaseBuffer(count) }
                .map_err(failed("reading from the microphone"))?;
        }
    }
}

pub(super) struct RenderClient {
    stream: SharedStream,
    render: IAudioRenderClient,
    channels: u16,
    mono: Box<[f32]>,
}

impl RenderClient {
    pub(super) fn open_default(pace: Pace) -> Result<Self, DeviceError> {
        let device = default_output()?;
        with_fallback(pace, |pace| Self::open_with(&device, pace))
    }

    fn open_with(device: &IMMDevice, pace: Pace) -> Result<Self, DeviceError> {
        let client = activate(device)?;
        let (stream, channels) = match pace {
            Pace::Shortest => {
                let format = MixFormat::of(&client)?;
                let parsed = format.parse()?;
                FrameReader::new(parsed)?;
                if parsed.encoding != Encoding::Float {
                    return Err(DeviceError::UnknownFormat);
                }
                let stream = SharedStream::open(client, format.0, pace, 0)?;
                (stream, parsed.device.channels)
            }
            Pace::Relaxed => {
                let format = float_stereo();
                let flags =
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                let stream = SharedStream::open(client, &format, pace, flags)?;
                (stream, format.nChannels)
            }
        };
        // SAFETY: the client is initialized, and for playback.
        let render = unsafe { stream.client.GetService() }
            .map_err(failed("opening the playback side of a stream"))?;
        let mono = vec![0.0; stream.buffer_samples].into_boxed_slice();

        Ok(Self { stream, render, channels, mono })
    }

    pub(super) fn ready(&self) -> &Event {
        &self.stream.ready
    }

    pub(super) fn period_samples(&self) -> usize {
        self.stream.period_samples
    }

    pub(super) fn buffer_samples(&self) -> usize {
        self.stream.buffer_samples
    }

    pub(super) fn start(&self) -> Result<(), DeviceError> {
        self.stream.start()
    }

    /// How much of what we wrote the system hasn't taken yet.
    pub(super) fn waiting_samples(&self) -> Result<usize, DeviceError> {
        // SAFETY: the client is alive and initialized.
        let waiting = unsafe { self.stream.client.GetCurrentPadding() }
            .map_err(failed("asking the output for its position"))?;

        Ok(waiting as usize)
    }

    /// Lets `fill` write up to `count` samples and returns how many fitted.
    pub(super) fn write(
        &mut self,
        count: usize,
        fill: impl FnOnce(&mut [f32]),
    ) -> Result<usize, DeviceError> {
        let free_samples = self.stream.buffer_samples - self.waiting_samples()?;
        let count = count.min(free_samples);
        if count == 0 {
            return Ok(0);
        }
        // SAFETY: the client is alive, and this many samples are free.
        let data = unsafe { self.render.GetBuffer(count as u32) }
            .map_err(failed("writing to the output"))?;

        let samples = &mut self.mono[..count];
        fill(samples);
        let packet_bytes = count * usize::from(self.channels) * size_of::<f32>();
        // SAFETY: WASAPI lends us this many bytes until 'ReleaseBuffer'.
        let bytes = unsafe { std::slice::from_raw_parts_mut(data, packet_bytes) };
        write_float_frames(samples, bytes, self.channels);
        // SAFETY: 'bytes' isn't used any more, and we filled all of it.
        unsafe { self.render.ReleaseBuffer(count as u32, 0) }
            .map_err(failed("writing to the output"))?;

        Ok(count)
    }
}

/// Tries again at the normal pace when a driver refuses the short one.
fn with_fallback<Client>(
    pace: Pace,
    open: impl Fn(Pace) -> Result<Client, DeviceError>,
) -> Result<Client, DeviceError> {
    match open(pace) {
        Err(_) if pace == Pace::Shortest => open(Pace::Relaxed),
        result => result,
    }
}

fn activate(device: &IMMDevice) -> Result<IAudioClient3, DeviceError> {
    // SAFETY: the device is a live COM object, and an audio client takes no parameters.
    unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(failed("opening the device"))
}

fn skip_effects(client: &IAudioClient3) -> Result<(), DeviceError> {
    let properties = AudioClientProperties {
        cbSize: size_of::<AudioClientProperties>() as u32,
        bIsOffload: false.into(),
        eCategory: AudioCategory_Other,
        Options: AUDCLNT_STREAMOPTIONS_RAW,
    };

    // SAFETY: the struct names its own size and outlives the call.
    unsafe { client.SetClientProperties(&properties) }.map_err(failed("asking for RAW mode"))
}

fn float_stereo() -> WAVEFORMATEX {
    const CHANNELS: u16 = 2;
    const BLOCK_BYTES: u16 = CHANNELS * size_of::<f32>() as u16;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: CHANNELS,
        nSamplesPerSec: STREAM_RATE_HZ,
        nAvgBytesPerSec: STREAM_RATE_HZ * u32::from(BLOCK_BYTES),
        nBlockAlign: BLOCK_BYTES,
        wBitsPerSample: BLOCK_BYTES / CHANNELS * 8,
        cbSize: 0,
    }
}

/// The format the engine runs in, in memory that COM gave us.
struct MixFormat(*mut WAVEFORMATEX);

impl MixFormat {
    fn of(client: &IAudioClient3) -> Result<Self, DeviceError> {
        // SAFETY: the client is a live COM object.
        unsafe { client.GetMixFormat() }
            .map(Self)
            .map_err(failed("reading the device's format"))
    }

    fn parse(&self) -> Result<WaveFormat, DeviceError> {
        // SAFETY: 'GetMixFormat' succeeded, so the pointer leads to a whole header.
        let extra_bytes = unsafe { (*self.0).cbSize };
        let format_bytes = size_of::<WAVEFORMATEX>() + usize::from(extra_bytes);
        // SAFETY: the header says how many bytes follow it in the same allocation.
        let bytes = unsafe { std::slice::from_raw_parts(self.0.cast::<u8>(), format_bytes) };

        WaveFormat::parse(bytes).ok_or(DeviceError::UnknownFormat)
    }
}

impl Drop for MixFormat {
    fn drop(&mut self) {
        // SAFETY: the memory came from 'GetMixFormat' and is ours to free.
        unsafe { CoTaskMemFree(Some(self.0.cast())) };
    }
}

/// An initialized shared-mode client that signals `ready` once per period.
struct SharedStream {
    client: IAudioClient3,
    ready: Event,
    buffer_samples: usize,
    period_samples: usize,
}

impl SharedStream {
    fn open(
        client: IAudioClient3,
        format: *const WAVEFORMATEX,
        pace: Pace,
        extra_flags: u32,
    ) -> Result<Self, DeviceError> {
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | extra_flags;
        let period_samples = match pace {
            Pace::Relaxed => open_relaxed(&client, format, flags)?,
            Pace::Shortest => open_shortest(&client, format, flags)?,
        };

        let ready = Event::new()?;
        // SAFETY: 'Self' keeps the event for as long as it keeps the client.
        unsafe { client.SetEventHandle(ready.handle()) }
            .map_err(failed("connecting the stream's event"))?;
        // SAFETY: the client is initialized.
        let buffer_samples = unsafe { client.GetBufferSize() }
            .map_err(failed("reading the stream's buffer size"))?;

        Ok(Self {
            client,
            ready,
            buffer_samples: buffer_samples as usize,
            period_samples: period_samples as usize,
        })
    }

    fn start(&self) -> Result<(), DeviceError> {
        // SAFETY: the client is initialized and has its event.
        unsafe { self.client.Start() }.map_err(failed("starting the stream"))
    }
}

impl Drop for SharedStream {
    fn drop(&mut self) {
        // It fails when the device is gone, and then there is nothing left to stop.
        // SAFETY: the client is alive until the end of this drop.
        let _ = unsafe { self.client.Stop() };
    }
}

fn open_relaxed(
    client: &IAudioClient3,
    format: *const WAVEFORMATEX,
    flags: u32,
) -> Result<u32, DeviceError> {
    // SAFETY: both callers pass a format that outlives the call.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            RELAXED_BUFFER_TICKS,
            0,
            format,
            None,
        )
    }
    .map_err(failed("opening the stream"))?;

    let mut period_ticks = 0;
    // SAFETY: the result outlives the call.
    unsafe { client.GetDevicePeriod(Some(&mut period_ticks), None) }
        .map_err(failed("reading the device's period"))?;

    Ok((period_ticks * i64::from(STREAM_RATE_HZ) / TICKS_PER_SECOND) as u32)
}

fn open_shortest(
    client: &IAudioClient3,
    format: *const WAVEFORMATEX,
    flags: u32,
) -> Result<u32, DeviceError> {
    let (mut normal, mut step, mut shortest, mut longest) = (0, 0, 0, 0);
    // SAFETY: the format and the four results outlive the call.
    unsafe {
        client.GetSharedModeEnginePeriod(
            format,
            &mut normal,
            &mut step,
            &mut shortest,
            &mut longest,
        )
    }
    .map_err(failed("reading the device's shortest period"))?;

    // SAFETY: the caller passes a format that outlives the call.
    unsafe { client.InitializeSharedAudioStream(flags, shortest, format, None) }
        .map_err(failed("opening the stream"))?;

    Ok(shortest)
}

#[cfg(test)]
pub(super) mod tests {
    use windows::Win32::Media::Audio::IAudioClock;

    use super::*;
    use crate::DeviceFormat;
    use crate::wasapi::com::{Com, wait_any};
    use crate::wasapi::endpoint::tests::microphone_without_raw_mode;

    /// Reads how much the output has played, by its own clock.
    pub(in crate::wasapi) fn clock_seconds(output: &RenderClient) -> f64 {
        // SAFETY: the client is initialized.
        let clock: IAudioClock = unsafe { output.stream.client.GetService() }.unwrap();
        // SAFETY: the clock is a live COM object.
        let ticks_per_second = unsafe { clock.GetFrequency() }.unwrap();
        let mut position = 0;
        // SAFETY: the result outlives the call.
        unsafe { clock.GetPosition(&mut position, None) }.unwrap();

        position as f64 / ticks_per_second as f64
    }

    /// Reads packets of 16 bit samples and returns the blocks, each with its gap mark.
    fn blocks_of(packets: &[(&[i16], i32)]) -> Vec<(Vec<f32>, bool)> {
        let device = DeviceFormat { rate_hz: 48_000, channels: 1, bits: 16 };
        let format = WaveFormat { device, encoding: Encoding::Integer };
        let mut reader = PacketReader::new(FrameReader::new(format).unwrap(), 4);

        let mut blocks = Vec::new();
        for (samples, flags) in packets {
            let bytes: Vec<u8> = samples.iter().copied().flat_map(i16::to_le_bytes).collect();
            let count = reader.read(&bytes, *flags as u32, &mut |packet| {
                blocks.push((packet.samples.to_vec(), packet.follows_gap));
            });
            assert_eq!(count, samples.len());
        }

        blocks
    }

    #[test]
    fn a_gap_is_marked_once_and_never_on_the_first_packet() {
        let gap = AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0;
        let blocks = blocks_of(&[(&[1; 4], gap), (&[1; 4], 0), (&[1; 6], gap), (&[1; 4], 0)]);

        let marks: Vec<bool> = blocks.iter().map(|(_, follows_gap)| *follows_gap).collect();
        assert_eq!(marks, [false, false, true, false, false]);
    }

    #[test]
    fn a_packet_marked_silent_is_blank_whatever_it_holds() {
        let blocks = blocks_of(&[(&[16_384; 6], AUDCLNT_BUFFERFLAGS_SILENT.0), (&[16_384], 0)]);

        assert_eq!(
            blocks,
            [
                (vec![0.0; 4], false),
                (vec![0.0; 2], false),
                (vec![0.5], false)
            ]
        );
    }

    #[test]
    #[ignore = "needs an active microphone without RAW mode"]
    fn raw_sound_from_a_microphone_without_raw_mode_is_refused() {
        let _com = Com::enter().unwrap();
        let device = microphone_without_raw_mode();
        let error = CaptureClient::open(&device, CaptureMode::Raw, Pace::Relaxed).err();

        assert_eq!(error, Some(DeviceError::RawUnavailable));
    }

    #[test]
    #[ignore = "needs a default output"]
    fn an_output_fed_with_silence_moves_its_clock() {
        let _com = Com::enter().unwrap();
        for pace in [Pace::Relaxed, Pace::Shortest] {
            let mut output = RenderClient::open_default(pace).unwrap();
            let mut written_samples = output
                .write(usize::MAX, |samples| samples.fill(0.0))
                .unwrap();
            output.start().unwrap();
            while written_samples < 48_000 {
                assert_eq!(wait_any([output.ready()]), Ok(Some(0)));
                written_samples += output
                    .write(usize::MAX, |samples| samples.fill(0.0))
                    .unwrap();
            }

            let played_seconds = clock_seconds(&output);
            assert!(
                (0.7..=1.0).contains(&played_seconds),
                "{played_seconds} seconds"
            );
        }
    }
}
