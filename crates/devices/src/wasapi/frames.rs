use windows::Win32::Media::Audio::WAVE_FORMAT_PCM;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;

use crate::{DeviceError, DeviceFormat, STREAM_RATE_HZ};

const BASE_BYTES: usize = 18;
const EXTENSIBLE_BYTES: usize = 40;
const SUBTYPE_AT: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Encoding {
    Integer,
    Float,
}

/// A `WAVEFORMATEX` whose sizes agree with each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WaveFormat {
    pub(super) device: DeviceFormat,
    pub(super) encoding: Encoding,
}

impl WaveFormat {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
        let u16_at = |at: usize| Some(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?));
        let rate_hz = u32::from_le_bytes(*bytes.get(4..)?.first_chunk()?);
        let (channels, bits) = (u16_at(2)?, u16_at(14)?);
        let extra_bytes = usize::from(u16_at(BASE_BYTES - 2)?);

        let mut tag = u32::from(u16_at(0)?);
        if tag == WAVE_FORMAT_EXTENSIBLE {
            if BASE_BYTES + extra_bytes < EXTENSIBLE_BYTES || bytes.len() < EXTENSIBLE_BYTES {
                return None;
            }
            tag = u32::from(u16_at(SUBTYPE_AT)?);
        }
        let encoding = match tag {
            WAVE_FORMAT_PCM => Encoding::Integer,
            WAVE_FORMAT_IEEE_FLOAT => Encoding::Float,
            _ => return None,
        };

        let device = DeviceFormat { rate_hz, channels, bits };
        let format = Self { device, encoding };
        let is_consistent = format.block_bytes() > 0
            && bits.is_multiple_of(8)
            && format.block_bytes() == usize::from(u16_at(12)?);

        is_consistent.then_some(format)
    }

    /// The size of one sample of every channel.
    pub(super) fn block_bytes(self) -> usize {
        usize::from(self.device.channels) * usize::from(self.device.bits / 8)
    }
}

/// What the capture loop can read: 48 kHz in one of the two encodings we decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FrameReader {
    block_bytes: usize,
    encoding: Encoding,
}

impl FrameReader {
    pub(super) fn new(format: WaveFormat) -> Result<Self, DeviceError> {
        let rate_hz = format.device.rate_hz;
        if rate_hz != STREAM_RATE_HZ {
            return Err(DeviceError::WrongRate { rate_hz });
        }

        match (format.encoding, format.device.bits) {
            (Encoding::Integer, 16) | (Encoding::Float, 32) => Ok(Self {
                block_bytes: format.block_bytes(),
                encoding: format.encoding,
            }),
            _ => Err(DeviceError::UnknownFormat),
        }
    }

    pub(super) fn block_bytes(self) -> usize {
        self.block_bytes
    }

    /// Reads the first channel, as the sound chain does, and returns how many samples it holds.
    pub(super) fn read(self, bytes: &[u8], mono: &mut [f32]) -> usize {
        let blocks = bytes.chunks_exact(self.block_bytes);
        let count = blocks.len().min(mono.len());
        for (sample, block) in mono.iter_mut().zip(blocks) {
            *sample = match (self.encoding, block) {
                (Encoding::Integer, [low, high, ..]) => {
                    f32::from(i16::from_le_bytes([*low, *high])) / 32_768.0
                }
                (Encoding::Float, [a, b, c, d, ..]) => f32::from_le_bytes([*a, *b, *c, *d]),
                _ => 0.0,
            };
        }

        count
    }
}

/// Writes mono sound to the front left and right of float frames, and silence to the rest.
pub(super) fn write_float_frames(mono: &[f32], bytes: &mut [u8], channels: u16) {
    let block_bytes = usize::from(channels) * size_of::<f32>();
    for (sample, block) in mono.iter().zip(bytes.chunks_exact_mut(block_bytes)) {
        block.fill(0);
        let (speakers, _) = block.as_chunks_mut();
        for speaker in speakers.iter_mut().take(2) {
            *speaker = sample.to_le_bytes();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocations::allocations_in;

    fn wave_format(tag: u32, channels: u16, rate_hz: u32, bits: u16, extra: &[u8]) -> Vec<u8> {
        let block_bytes = channels * bits / 8;
        let mut bytes = Vec::new();
        bytes.extend((tag as u16).to_le_bytes());
        bytes.extend(channels.to_le_bytes());
        bytes.extend(rate_hz.to_le_bytes());
        bytes.extend((rate_hz * u32::from(block_bytes)).to_le_bytes());
        bytes.extend(block_bytes.to_le_bytes());
        bytes.extend(bits.to_le_bytes());
        bytes.extend((extra.len() as u16).to_le_bytes());
        bytes.extend(extra);
        bytes
    }

    fn extensible(subtype_tag: u8, channels: u16, rate_hz: u32, bits: u16) -> Vec<u8> {
        let mut extra = Vec::new();
        extra.extend(bits.to_le_bytes());
        extra.extend(4_u32.to_le_bytes());
        extra.extend([subtype_tag, 0, 0, 0, 0, 0, 0x10, 0]);
        extra.extend([0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
        wave_format(WAVE_FORMAT_EXTENSIBLE, channels, rate_hz, bits, &extra)
    }

    fn reader(bytes: &[u8]) -> FrameReader {
        FrameReader::new(WaveFormat::parse(bytes).unwrap()).unwrap()
    }

    #[test]
    fn a_plain_16_bit_format_is_read() {
        let format = WaveFormat::parse(&wave_format(WAVE_FORMAT_PCM, 1, 48_000, 16, &[])).unwrap();

        assert_eq!(
            format.device,
            DeviceFormat { rate_hz: 48_000, channels: 1, bits: 16 }
        );
        assert_eq!(format.encoding, Encoding::Integer);
        assert_eq!(format.block_bytes(), 2);
    }

    #[test]
    fn an_extensible_format_takes_its_encoding_from_the_subtype() {
        let float = WaveFormat::parse(&extensible(3, 2, 44_100, 32)).unwrap();
        let integer = WaveFormat::parse(&extensible(1, 2, 44_100, 24)).unwrap();

        assert_eq!(float.encoding, Encoding::Float);
        assert_eq!(integer.encoding, Encoding::Integer);
        assert_eq!(integer.block_bytes(), 6);
    }

    #[test]
    fn a_short_or_senseless_format_is_refused() {
        let good = extensible(3, 1, 48_000, 32);
        for length in 0..good.len() {
            assert_eq!(WaveFormat::parse(&good[..length]), None, "{length} bytes");
        }

        let mut wrong_block = wave_format(WAVE_FORMAT_PCM, 2, 48_000, 16, &[]);
        wrong_block[12] = 3;
        assert_eq!(WaveFormat::parse(&wrong_block), None);

        let no_channels = wave_format(WAVE_FORMAT_PCM, 0, 48_000, 16, &[]);
        assert_eq!(WaveFormat::parse(&no_channels), None);

        let alien_tag = wave_format(0x55, 1, 48_000, 16, &[]);
        assert_eq!(WaveFormat::parse(&alien_tag), None);
    }

    #[test]
    fn a_reader_refuses_another_rate_and_names_it() {
        let format = WaveFormat::parse(&extensible(3, 1, 44_100, 32)).unwrap();

        assert_eq!(
            FrameReader::new(format),
            Err(DeviceError::WrongRate { rate_hz: 44_100 })
        );
    }

    #[test]
    fn a_reader_refuses_an_encoding_it_cannot_decode() {
        let format = WaveFormat::parse(&extensible(1, 1, 48_000, 24)).unwrap();

        assert_eq!(FrameReader::new(format), Err(DeviceError::UnknownFormat));
    }

    #[test]
    fn sixteen_bit_mono_becomes_float_between_minus_one_and_one() {
        let reader = reader(&wave_format(WAVE_FORMAT_PCM, 1, 48_000, 16, &[]));
        let bytes: Vec<u8> = [0_i16, 16_384, i16::MIN, i16::MAX]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        let mut mono = [9.0; 6];

        assert_eq!(reader.read(&bytes, &mut mono), 4);
        assert_eq!(mono[..4], [0.0, 0.5, -1.0, 32_767.0 / 32_768.0]);
        assert_eq!(mono[4..], [9.0, 9.0]);
    }

    #[test]
    fn float_stereo_gives_the_first_channel() {
        let reader = reader(&extensible(3, 2, 48_000, 32));
        let bytes: Vec<u8> = [0.25_f32, -1.0, -0.5, 1.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let mut mono = [0.0; 2];

        assert_eq!(reader.read(&bytes, &mut mono), 2);
        assert_eq!(mono, [0.25, -0.5]);
    }

    #[test]
    fn mono_sound_reaches_the_two_front_speakers_only() {
        let mut bytes = vec![0xff; 2 * 6 * 4];
        write_float_frames(&[0.5, -0.25], &mut bytes, 6);

        let (samples, _) = bytes.as_chunks();
        let samples: Vec<f32> = samples.iter().copied().map(f32::from_le_bytes).collect();
        assert_eq!(samples[..6], [0.5, 0.5, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(samples[6..], [-0.25, -0.25, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn converting_frames_never_allocates() {
        let reader = reader(&extensible(3, 1, 48_000, 32));
        let mut bytes = vec![0; 4096 * 4];
        let mut mono = vec![0.0; 4096];

        for samples in [1, 480, 4096] {
            let calls = allocations_in(|| {
                reader.read(&bytes[..samples * 4], &mut mono);
                write_float_frames(&mono[..samples], &mut bytes[..samples * 4], 1);
            });
            assert_eq!(calls, 0, "{samples} samples");
        }
    }
}
