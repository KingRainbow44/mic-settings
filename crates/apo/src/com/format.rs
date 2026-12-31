use windows::Win32::Media::Audio::Apo::{
    APOERR_FORMAT_NOT_SUPPORTED, IAudioMediaType, UNCOMPRESSEDAUDIOFORMAT,
};
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::core::Result;

/// 32-bit float samples, the only kind we take. Any rate, the engine judges that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FloatFormat {
    pub(super) sample_rate_hz: u32,
    pub(super) channels: u32,
}

impl FloatFormat {
    pub(super) fn read(media_type: &IAudioMediaType) -> Result<Self> {
        let mut format = UNCOMPRESSEDAUDIOFORMAT::default();
        // SAFETY: `format` outlives the call.
        unsafe { media_type.GetUncompressedAudioFormat(&mut format) }?;

        let is_float = format.guidFormatType == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
            && format.dwBytesPerSampleContainer as usize == size_of::<f32>();
        if !is_float || format.dwSamplesPerFrame == 0 {
            return Err(APOERR_FORMAT_NOT_SUPPORTED.into());
        }

        Ok(Self {
            sample_rate_hz: format.fFramesPerSecond as u32,
            channels: format.dwSamplesPerFrame,
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use windows::Win32::Foundation::E_NOTIMPL;
    use windows::Win32::Media::Audio::Apo::IAudioMediaType_Impl;
    use windows::Win32::Media::Audio::WAVEFORMATEX;
    use windows::Win32::Media::KernelStreaming::KSDATAFORMAT_SUBTYPE_PCM;
    use windows::core::{BOOL, Ref, implement};

    use super::*;

    #[implement(IAudioMediaType)]
    struct MediaType(UNCOMPRESSEDAUDIOFORMAT);

    impl IAudioMediaType_Impl for MediaType_Impl {
        fn IsCompressedFormat(&self) -> Result<BOOL> {
            Ok(false.into())
        }

        fn IsEqual(&self, _other: Ref<IAudioMediaType>) -> Result<u32> {
            Err(E_NOTIMPL.into())
        }

        fn GetAudioFormat(&self) -> *mut WAVEFORMATEX {
            std::ptr::null_mut()
        }

        fn GetUncompressedAudioFormat(&self, format: *mut UNCOMPRESSEDAUDIOFORMAT) -> Result<()> {
            // SAFETY: our callers pass a live local.
            unsafe { format.write(self.0) };
            Ok(())
        }
    }

    fn uncompressed(sample_rate_hz: f32, channels: u32) -> UNCOMPRESSEDAUDIOFORMAT {
        UNCOMPRESSEDAUDIOFORMAT {
            guidFormatType: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
            dwSamplesPerFrame: channels,
            dwBytesPerSampleContainer: 4,
            dwValidBitsPerSample: 32,
            fFramesPerSecond: sample_rate_hz,
            dwChannelMask: 0,
        }
    }

    pub(in crate::com) fn float(sample_rate_hz: f32, channels: u32) -> IAudioMediaType {
        MediaType(uncompressed(sample_rate_hz, channels)).into()
    }

    pub(in crate::com) fn integer() -> IAudioMediaType {
        MediaType(UNCOMPRESSEDAUDIOFORMAT {
            guidFormatType: KSDATAFORMAT_SUBTYPE_PCM,
            dwBytesPerSampleContainer: 2,
            dwValidBitsPerSample: 16,
            ..uncompressed(48_000.0, 1)
        })
        .into()
    }

    #[test]
    fn a_float_format_is_read_at_any_rate() {
        for (sample_rate_hz, channels) in [(48_000, 1), (48_000, 2), (44_100, 8)] {
            let read = FloatFormat::read(&float(sample_rate_hz as f32, channels)).unwrap();
            assert_eq!(read, FloatFormat { sample_rate_hz, channels });
        }
    }

    #[test]
    fn integers_doubles_and_no_channels_are_refused() {
        let doubles = UNCOMPRESSEDAUDIOFORMAT {
            dwBytesPerSampleContainer: 8,
            ..uncompressed(48_000.0, 1)
        };
        for refused in [integer(), MediaType(doubles).into(), float(48_000.0, 0)] {
            let error = FloatFormat::read(&refused).unwrap_err();
            assert_eq!(error.code(), APOERR_FORMAT_NOT_SUPPORTED);
        }
    }
}
