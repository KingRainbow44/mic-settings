use crate::STREAM_RATE_HZ;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DeviceError {
    #[error("microphones and playback are not built yet on Linux")]
    NotBuilt,
    #[error("no output is set as the system's default")]
    NoDefaultOutput,
    #[error("the device is gone")]
    DeviceGone,
    #[error("the device runs at {rate_hz} Hz and has to run at {STREAM_RATE_HZ} Hz")]
    WrongRate { rate_hz: u32 },
    #[error("the system does not say which format the device runs in")]
    UnknownFormat,
    #[error("this microphone does not offer RAW mode, only sound with the system's effects")]
    RawUnavailable,
    #[error("the system does not let this program use the microphone, check its privacy settings")]
    AccessDenied,
    #[error("another program holds the device for itself")]
    InUse,
    #[error("the system's audio service is not running")]
    ServiceStopped,
    #[error("the device stopped sending or taking sound")]
    Stalled,
    #[error("the audio thread crashed")]
    Crashed,
    #[error("{action} failed with code {code:#010x}")]
    System { action: &'static str, code: i32 },
}
