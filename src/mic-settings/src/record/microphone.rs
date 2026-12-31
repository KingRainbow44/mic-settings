use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use mic_settings_devices::{
    CaptureDevice, CaptureMode, CaptureStream, DeviceError, DeviceId, DeviceState, STREAM_RATE_HZ,
    StreamState, find_remembered, list_capture_devices,
};
#[cfg(windows)]
use mic_settings_state::MicrophoneId;
use thiserror::Error;

const POLL: Duration = Duration::from_millis(20);

/// Why there is nothing to record from. These are the sentences of the terminal.
#[derive(Clone, Debug, PartialEq, Error)]
pub enum Refusal {
    #[error("could not list the microphones")]
    NotListed(#[source] DeviceError),
    #[error("no microphone is plugged in, see --list")]
    NoneConnected,
    #[error("no microphone is set as the system's default, so name one with --device")]
    NoDefault,
    #[error("no microphone that is plugged in has \"{name_part}\" in its name, see --list")]
    NoneFits { name_part: String },
    #[error("\"{name_part}\" fits more than one microphone: {}", names.join(", "))]
    SeveralFit {
        name_part: String,
        names: Vec<String>,
    },
    #[error("\"{name}\" is not plugged in any more")]
    Gone { name: String },
    #[error("{sentence}")]
    WrongFormat { sentence: String },
    #[error(
        "our sound chain is installed on \"{name}\", so it would be in the recording. Run \
         mic-settings uninstall first, or add --allow-effects to record it that way."
    )]
    OursInstalled { name: String },
    #[error("could not ask if the sound chain is installed on \"{name}\": {reason}")]
    InstallUnknown { name: String, reason: String },
    #[error(
        "\"{name}\" has no RAW mode, so the system's effects would be in the recording. Add \
         --allow-effects to record it that way."
    )]
    NoRawMode { name: String },
    #[error("could not open \"{name}\"")]
    NotOpened {
        name: String,
        #[source]
        error: DeviceError,
    },
}

impl Refusal {
    /// A microphone that went away reads the same, whatever noticed it first.
    pub fn of_open(name: &str, error: DeviceError) -> Self {
        let name = name.to_owned();
        match error {
            DeviceError::DeviceGone => Self::Gone { name },
            error => Self::NotOpened { name, error },
        }
    }
}

/// Whose effects are in the sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effects {
    None,
    Ours,
    OfTheSystem,
}

/// Sound that arrives by itself, and is read without waiting.
pub trait Sound: Send {
    fn state(&self) -> StreamState;
    fn read(&mut self, block: &mut [f32]) -> usize;
    /// How often sound was lost so far.
    fn gaps(&self) -> u32;
}

impl Sound for CaptureStream {
    fn state(&self) -> StreamState {
        self.state()
    }

    fn read(&mut self, block: &mut [f32]) -> usize {
        self.read(block)
    }

    fn gaps(&self) -> u32 {
        self.gaps()
    }
}

pub struct Opened {
    pub sound: Box<dyn Sound>,
    pub effects: Effects,
}

/// The microphones we can record from. Both calls may wait on the system.
pub trait Microphones: Send + Sync {
    fn list(&self) -> Result<Vec<CaptureDevice>, DeviceError>;
    fn open(&self, device: &CaptureDevice, allow_effects: bool) -> Result<Opened, Refusal>;
}

#[derive(Default)]
pub struct SystemMicrophones {
    /// Ends the wait for a microphone that never opens.
    pub is_stopped: Arc<AtomicBool>,
}

impl Microphones for SystemMicrophones {
    fn list(&self) -> Result<Vec<CaptureDevice>, DeviceError> {
        list_capture_devices()
    }

    fn open(&self, device: &CaptureDevice, allow_effects: bool) -> Result<Opened, Refusal> {
        if let Err(error) = device.check_format() {
            let sentence = describe_rate_problem(device, &error);
            return Err(Refusal::WrongFormat { sentence });
        }

        let is_ours_on = is_ours_on(&device.id).map_err(|error| Refusal::InstallUnknown {
            name: device.name.clone(),
            reason: format!("{error:#}"),
        })?;
        check_our_effect(&device.name, is_ours_on, allow_effects)?;

        self.open_stream(device, is_ours_on, allow_effects)
    }
}

impl SystemMicrophones {
    fn open_stream(
        &self,
        device: &CaptureDevice,
        is_ours_on: bool,
        allow_effects: bool,
    ) -> Result<Opened, Refusal> {
        let (stream, effects) = match self.start_stream(&device.id, CaptureMode::Raw) {
            Err(DeviceError::RawUnavailable) if allow_effects => (
                self.start_stream(&device.id, CaptureMode::WithEffects),
                Effects::OfTheSystem,
            ),
            Err(DeviceError::RawUnavailable) => {
                return Err(Refusal::NoRawMode { name: device.name.clone() });
            }
            stream if is_ours_on => (stream, Effects::Ours),
            stream => (stream, Effects::None),
        };
        let stream = stream.map_err(|error| Refusal::of_open(&device.name, error))?;

        Ok(Opened { sound: Box::new(stream), effects })
    }

    fn start_stream(
        &self,
        device: &DeviceId,
        mode: CaptureMode,
    ) -> Result<CaptureStream, DeviceError> {
        let stream = CaptureStream::start(device, mode)?;
        wait_while_starting(|| stream.state(), &self.is_stopped)?;

        Ok(stream)
    }
}

/// Gives up on a stop too, as a device that never opens would hold us here.
fn wait_while_starting(
    state: impl Fn() -> StreamState,
    is_stopped: &AtomicBool,
) -> Result<(), DeviceError> {
    while !is_stopped.load(Ordering::Relaxed) {
        match state() {
            StreamState::Starting => thread::sleep(POLL),
            StreamState::Failed(error) => return Err(error),
            StreamState::Running | StreamState::Stopped => break,
        }
    }

    Ok(())
}

pub fn choose_device<'a>(
    devices: &'a [CaptureDevice],
    name_part: Option<&str>,
) -> Result<&'a CaptureDevice, Refusal> {
    let active: Vec<_> = devices
        .iter()
        .filter(|device| device.state == DeviceState::Active)
        .collect();
    if active.is_empty() {
        return Err(Refusal::NoneConnected);
    }
    let Some(name_part) = name_part else {
        let default = active.into_iter().find(|device| device.is_default);
        return default.ok_or(Refusal::NoDefault);
    };

    let lowercase = name_part.to_lowercase();
    let matches: Vec<_> = active
        .into_iter()
        .filter(|device| device.name.to_lowercase().contains(&lowercase))
        .collect();
    let name_part = name_part.to_owned();
    match matches[..] {
        [device] => Ok(device),
        [] => Err(Refusal::NoneFits { name_part }),
        _ => {
            let names = matches.iter().map(|device| device.name.clone()).collect();
            Err(Refusal::SeveralFit { name_part, names })
        }
    }
}

/// Finds the microphone we recorded from before, also on another USB port.
pub fn find_again<'a>(
    devices: &'a [CaptureDevice],
    id: &DeviceId,
    name: &str,
) -> Result<&'a CaptureDevice, Refusal> {
    find_remembered(devices, id, name)
        .filter(|device| device.state == DeviceState::Active)
        .ok_or_else(|| Refusal::Gone { name: name.to_owned() })
}

fn describe_rate_problem(device: &CaptureDevice, error: &DeviceError) -> String {
    let place = if cfg!(windows) {
        "Open Settings > System > Sound > Input, pick this microphone and set its format to"
    } else {
        "In the settings of PipeWire, set default.clock.rate to"
    };

    format!(
        "\"{}\": {error}. {place} {STREAM_RATE_HZ} Hz, then try again.",
        device.name
    )
}

#[cfg(windows)]
fn is_ours_on(id: &DeviceId) -> anyhow::Result<bool> {
    let id = MicrophoneId(id.as_str().to_owned());
    Ok(mic_settings_apo::is_installed_on(&id)?)
}

/// Linux offers the clean sound as a source of its own and leaves the microphone alone.
#[cfg(not(windows))]
#[expect(clippy::unnecessary_wraps, reason = "Windows can fail to answer")]
fn is_ours_on(_id: &DeviceId) -> anyhow::Result<bool> {
    Ok(false)
}

/// RAW skips the effects of Windows, but not ours.
fn check_our_effect(name: &str, is_ours_on: bool, allow_effects: bool) -> Result<(), Refusal> {
    if is_ours_on && !allow_effects {
        return Err(Refusal::OursInstalled { name: name.to_owned() });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use mic_settings_devices::DeviceFormat;

    use super::*;

    fn microphone(name: &str, is_default: bool, state: DeviceState) -> CaptureDevice {
        CaptureDevice {
            id: DeviceId::new(name),
            name: name.to_owned(),
            is_default,
            state,
            format: Some(DeviceFormat { rate_hz: 48_000, channels: 1, bits: 16 }),
        }
    }

    #[test]
    fn the_default_microphone_is_taken_when_no_name_is_given() {
        let devices = [
            microphone("Webcam", false, DeviceState::Active),
            microphone("FIFINE", true, DeviceState::Active),
        ];

        assert_eq!(choose_device(&devices, None).unwrap().name, "FIFINE");
        assert_eq!(choose_device(&devices[..1], None), Err(Refusal::NoDefault));
        assert_eq!(choose_device(&[], None), Err(Refusal::NoneConnected));
    }

    #[test]
    fn a_part_of_the_name_picks_a_plugged_in_microphone_in_any_case() {
        let devices = [
            microphone("Microphone (4- USB PnP)", false, DeviceState::Absent),
            microphone("Microphone (5- USB PnP)", false, DeviceState::Active),
            microphone("Webcam", true, DeviceState::Active),
        ];

        let chosen = choose_device(&devices, Some("usb pnp")).unwrap();
        assert_eq!(chosen.name, "Microphone (5- USB PnP)");
    }

    #[test]
    fn a_name_that_fits_two_or_no_microphones_is_refused() {
        let devices = [
            microphone("Mic one", true, DeviceState::Active),
            microphone("Mic two", false, DeviceState::Active),
        ];

        let error = choose_device(&devices, Some("mic"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Mic one") && error.contains("Mic two"),
            "{error}"
        );
        assert!(choose_device(&devices, Some("three")).is_err());
    }

    #[test]
    fn a_microphone_is_found_again_on_another_port_but_not_unplugged() {
        let old = DeviceId::new("Microphone (4- USB PnP)");
        let name = old.as_str().to_owned();
        let mut devices = [
            microphone("Microphone (4- USB PnP)", false, DeviceState::Absent),
            microphone("Microphone (5- USB PnP)", false, DeviceState::Active),
            microphone("Webcam", true, DeviceState::Active),
        ];
        let found = find_again(&devices, &old, &name).unwrap();
        assert_eq!(found.name, "Microphone (5- USB PnP)");

        devices[1].state = DeviceState::Unplugged;
        let gone = find_again(&devices, &old, &name);
        assert_eq!(gone, Err(Refusal::Gone { name }));
    }

    #[test]
    fn a_wrong_rate_is_explained_with_the_way_to_set_it() {
        let device = microphone("Webcam", true, DeviceState::Active);
        let sentence = describe_rate_problem(&device, &DeviceError::WrongRate { rate_hz: 44_100 });

        let place = if cfg!(windows) {
            "Settings >"
        } else {
            "PipeWire"
        };
        for part in ["Webcam", "44100 Hz", "48000 Hz", place] {
            assert!(sentence.contains(part), "{part} is missing in: {sentence}");
        }
    }

    #[test]
    fn a_microphone_with_our_effect_is_refused_unless_effects_are_allowed() {
        check_our_effect("Mic", false, false).unwrap();
        check_our_effect("Mic", true, true).unwrap();

        let refusal = check_our_effect("Mic", true, false).unwrap_err();
        let sentence = refusal.to_string();
        for part in ["\"Mic\"", "mic-settings uninstall", "--allow-effects"] {
            assert!(sentence.contains(part), "{sentence}");
        }
    }

    #[test]
    fn a_stop_ends_the_wait_for_a_microphone_that_never_opens() {
        let is_stopped = AtomicBool::new(false);
        let stop_while_starting = || {
            let was_stopped = is_stopped.swap(true, Ordering::Relaxed);
            assert!(!was_stopped, "still waiting after the stop");
            StreamState::Starting
        };

        assert_eq!(
            wait_while_starting(stop_while_starting, &is_stopped),
            Ok(())
        );
    }
}
