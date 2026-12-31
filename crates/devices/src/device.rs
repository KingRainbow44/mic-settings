use std::fmt;

use crate::DeviceError;

/// The rate of every stream, equal to `SAMPLE_RATE_HZ` in `dsp`.
pub const STREAM_RATE_HZ: u32 = 48_000;

/// Survives a replug and a reboot, but another USB port gives the same mic a new one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeviceId(String);

impl DeviceId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceFormat {
    pub rate_hz: u32,
    pub channels: u16,
    pub bits: u16,
}

impl fmt::Display for DeviceFormat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let plural = if self.channels == 1 { "" } else { "s" };
        write!(
            formatter,
            "{} Hz, {} channel{plural}, {} bit",
            self.rate_hz, self.channels, self.bits
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceState {
    Active,
    Disabled,
    /// The jack is empty, but the sound card is there.
    Unplugged,
    /// The hardware itself is gone, as with a USB mic that was pulled out.
    Absent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureDevice {
    pub id: DeviceId,
    pub name: String,
    pub is_default: bool,
    pub state: DeviceState,
    /// The shared-mode format from the system's settings.
    pub format: Option<DeviceFormat>,
}

impl CaptureDevice {
    /// Fails with the device's own rate when it isn't at 48 kHz.
    pub fn check_format(&self) -> Result<(), DeviceError> {
        match self.format {
            Some(DeviceFormat { rate_hz: STREAM_RATE_HZ, .. }) => Ok(()),
            Some(DeviceFormat { rate_hz, .. }) => Err(DeviceError::WrongRate { rate_hz }),
            None => Err(DeviceError::UnknownFormat),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceEvent {
    Added(DeviceId),
    Removed(DeviceId),
    StateChanged(DeviceId, DeviceState),
    DefaultChanged(Option<DeviceId>),
    FormatChanged(DeviceId),
    /// Too many events came at once and some were dropped, so list the devices again.
    Missed,
}

/// Finds a saved mic again, also when it moved to another USB port and got a new ID.
pub fn find_remembered<'a>(
    devices: &'a [CaptureDevice],
    id: &DeviceId,
    name: &str,
) -> Option<&'a CaptureDevice> {
    let same_id = devices.iter().find(|device| device.id == *id);
    if let Some(device) = same_id
        && device.state != DeviceState::Absent
    {
        return same_id;
    }

    let model = name_without_port(name);
    let mut twins = devices.iter().filter(|device| {
        device.state == DeviceState::Active && name_without_port(&device.name) == model
    });
    match (twins.next(), twins.next()) {
        (Some(twin), None) => Some(twin),
        _ => same_id,
    }
}

/// Windows puts a count in front of the model: `Microphone (5- USB PnP Audio Device)`.
fn name_without_port(name: &str) -> String {
    let Some((role, model)) = name.split_once('(') else {
        return name.to_owned();
    };
    let unnumbered = model
        .trim_start_matches(|letter: char| letter.is_ascii_digit())
        .strip_prefix("- ")
        .unwrap_or(model);

    format!("{role}({unnumbered}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn microphone(id: &str, name: &str, state: DeviceState) -> CaptureDevice {
        CaptureDevice {
            id: DeviceId::new(id),
            name: name.to_owned(),
            is_default: false,
            state,
            format: Some(DeviceFormat { rate_hz: 48_000, channels: 1, bits: 16 }),
        }
    }

    #[test]
    fn a_device_at_48_khz_passes_the_format_check() {
        let device = microphone("a", "Mic", DeviceState::Active);

        assert_eq!(device.check_format(), Ok(()));
    }

    #[test]
    fn a_device_at_another_rate_fails_the_check_and_names_its_rate() {
        let mut device = microphone("a", "Mic", DeviceState::Active);
        device.format = Some(DeviceFormat { rate_hz: 44_100, channels: 2, bits: 24 });

        let error = device.check_format().unwrap_err();
        assert_eq!(error, DeviceError::WrongRate { rate_hz: 44_100 });
        assert!(error.to_string().contains("44100 Hz"));
    }

    #[test]
    fn a_device_without_a_format_fails_the_check() {
        let mut device = microphone("a", "Mic", DeviceState::Active);
        device.format = None;

        assert_eq!(device.check_format(), Err(DeviceError::UnknownFormat));
    }

    #[test]
    fn a_format_reads_like_the_sound_settings() {
        let mono = DeviceFormat { rate_hz: 48_000, channels: 1, bits: 16 };
        let stereo = DeviceFormat { rate_hz: 44_100, channels: 2, bits: 24 };

        assert_eq!(mono.to_string(), "48000 Hz, 1 channel, 16 bit");
        assert_eq!(stereo.to_string(), "44100 Hz, 2 channels, 24 bit");
    }

    #[test]
    fn a_remembered_mic_is_found_by_its_id() {
        let devices = [
            microphone("a", "Microphone (USB PnP)", DeviceState::Active),
            microphone("b", "Microphone (2- USB PnP)", DeviceState::Active),
        ];

        let found = find_remembered(&devices, &DeviceId::new("b"), "Microphone (2- USB PnP)");
        assert_eq!(found, Some(&devices[1]));
    }

    #[test]
    fn a_remembered_mic_is_found_after_it_moved_to_another_port() {
        let devices = [
            microphone("old", "Microphone (5- USB PnP)", DeviceState::Absent),
            microphone("other", "Microphone (Webcam)", DeviceState::Active),
            microphone("new", "Microphone (6- USB PnP)", DeviceState::Active),
        ];

        let found = find_remembered(&devices, &DeviceId::new("old"), "Microphone (5- USB PnP)");
        assert_eq!(found, Some(&devices[2]));
    }

    #[test]
    fn a_remembered_mic_that_is_gone_is_returned_as_absent() {
        let devices = [microphone(
            "old",
            "Microphone (5- USB PnP)",
            DeviceState::Absent,
        )];

        let found = find_remembered(&devices, &DeviceId::new("old"), "Microphone (5- USB PnP)");
        assert_eq!(found, Some(&devices[0]));
    }

    #[test]
    fn a_remembered_mic_that_is_disabled_or_unplugged_is_not_swapped_for_its_twin() {
        for state in [DeviceState::Disabled, DeviceState::Unplugged] {
            let devices = [
                microphone("a", "Microphone (USB PnP)", state),
                microphone("b", "Microphone (2- USB PnP)", DeviceState::Active),
            ];

            let found = find_remembered(&devices, &DeviceId::new("a"), "Microphone (USB PnP)");
            assert_eq!(found, Some(&devices[0]));
        }
    }

    #[test]
    fn two_mics_that_match_the_remembered_name_are_not_guessed_between() {
        let devices = [
            microphone("x", "Microphone (6- USB PnP)", DeviceState::Active),
            microphone("y", "Microphone (7- USB PnP)", DeviceState::Active),
        ];

        let found = find_remembered(&devices, &DeviceId::new("old"), "Microphone (5- USB PnP)");
        assert_eq!(found, None);
    }

    #[test]
    fn a_model_name_that_starts_with_a_digit_is_kept() {
        let devices = [
            microphone("x", "Microphone (2i2 USB)", DeviceState::Active),
            microphone("y", "Microphone (4i4 USB)", DeviceState::Active),
        ];

        let found = find_remembered(&devices, &DeviceId::new("old"), "Microphone (3- 4i4 USB)");
        assert_eq!(found, Some(&devices[1]));
    }
}
