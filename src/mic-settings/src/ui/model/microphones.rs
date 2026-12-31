use mic_settings_devices::{CaptureDevice, DeviceError, DeviceId, DeviceState, find_remembered};
use mic_settings_state::MicrophoneId;

use super::setup::Endpoint;
use super::status::System;

/// The daemon's source, never in the list. Keep in sync with `CLEAN_SOURCE` in `devices`.
const CLEAN_SOURCE: &str = "mic-settings.clean";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicrophoneState {
    /// The system hasn't listed its microphones yet.
    Unknown,
    /// None is connected and none was chosen.
    Nothing,
    Unplugged,
    Connected {
        wrong_rate_hz: Option<u32>,
    },
}

/// One entry of the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: DeviceId,
    pub title: String,
}

#[derive(Clone, Debug)]
struct Chosen {
    id: DeviceId,
    /// Not known for a saved microphone that the system has forgotten.
    name: Option<String>,
    origin: Origin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Picked,
    Installed,
    SystemDefault,
}

/// The microphones of this PC and the one the window is about.
pub struct Microphones {
    system: System,
    listed: Option<Vec<CaptureDevice>>,
    chosen: Option<Chosen>,
}

impl Microphones {
    pub fn new(system: System, saved: Option<MicrophoneId>) -> Self {
        let chosen = saved.map(|id| Chosen {
            id: DeviceId::new(id.0),
            name: None,
            origin: Origin::Picked,
        });

        Self { system, listed: None, chosen }
    }

    /// Takes a new list from the system. The chosen microphone stays, also when it's gone.
    pub fn list(&mut self, devices: Vec<CaptureDevice>) {
        match &mut self.chosen {
            // Without a pick the daemon goes on with another one, and we show which.
            Some(chosen) if self.system == System::Linux && chosen.origin != Origin::Picked => {
                let stays = |device: &CaptureDevice| device.id == chosen.id && is_connected(device);
                if devices.iter().any(is_connected_default) || !devices.iter().any(stays) {
                    self.chosen = first_choice(&devices);
                }
            }
            Some(chosen) => follow(chosen, &devices),
            None => self.chosen = first_choice(&devices),
        }
        self.listed = Some(devices);
    }

    /// Until the user picks one, the installed microphone is the one to show.
    pub fn show_installed(&mut self, microphone: &Endpoint) {
        if self.picked().is_some() {
            return;
        }

        self.chosen = Some(Chosen {
            id: microphone.id.clone(),
            name: Some(microphone.name.clone()),
            origin: Origin::Installed,
        });
    }

    pub fn pick(&mut self, id: &DeviceId) {
        let Some(device) = self.devices().iter().find(|device| device.id == *id) else {
            return;
        };
        self.chosen = Some(Chosen {
            id: device.id.clone(),
            name: Some(device.name.clone()),
            origin: Origin::Picked,
        });
    }

    pub fn choices(&self) -> Vec<Choice> {
        let chosen = self.chosen_id();
        let mut choices: Vec<_> = self
            .devices()
            .iter()
            .filter(|device| is_connected(device) || chosen == Some(&device.id))
            .map(|device| Choice {
                id: device.id.clone(),
                title: match is_connected(device) {
                    true => device.name.clone(),
                    false => not_connected(&device.name),
                },
            })
            .collect();

        if let Some(chosen) = &self.chosen
            && self.listed.is_some()
            && self.chosen_device().is_none()
        {
            choices.push(Choice {
                id: chosen.id.clone(),
                title: not_connected(self.name()),
            });
        }

        choices
    }

    pub fn chosen_id(&self) -> Option<&DeviceId> {
        self.chosen.as_ref().map(|chosen| &chosen.id)
    }

    /// The chosen one while it's plugged in.
    pub fn connected(&self) -> Option<Endpoint> {
        let device = self.chosen_device().filter(|device| is_connected(device))?;
        Some(Endpoint { id: device.id.clone(), name: device.name.clone() })
    }

    /// What an app opens to hear the chosen microphone.
    pub fn heard_id(&self) -> Option<DeviceId> {
        match self.system {
            System::Windows => self.chosen_id().cloned(),
            System::Linux => Some(DeviceId::new(CLEAN_SOURCE)),
        }
    }

    /// What `settings.toml` remembers, so only what the user chose.
    pub fn picked(&self) -> Option<MicrophoneId> {
        let chosen = self.chosen.as_ref()?;
        (chosen.origin == Origin::Picked).then(|| MicrophoneId(chosen.id.as_str().to_owned()))
    }

    pub fn name(&self) -> &str {
        let name = self
            .chosen
            .as_ref()
            .and_then(|chosen| chosen.name.as_deref());
        name.unwrap_or("The chosen microphone")
    }

    pub fn state(&self) -> MicrophoneState {
        if self.listed.is_none() {
            return MicrophoneState::Unknown;
        }
        if self.chosen.is_none() {
            return MicrophoneState::Nothing;
        }

        match self.chosen_device() {
            Some(device) if is_connected(device) => MicrophoneState::Connected {
                wrong_rate_hz: match device.check_format() {
                    Err(DeviceError::WrongRate { rate_hz }) => Some(rate_hz),
                    _ => None,
                },
            },
            _ => MicrophoneState::Unplugged,
        }
    }

    fn devices(&self) -> &[CaptureDevice] {
        self.listed.as_deref().unwrap_or_default()
    }

    fn chosen_device(&self) -> Option<&CaptureDevice> {
        let chosen = self.chosen_id()?;
        self.devices().iter().find(|device| device.id == *chosen)
    }
}

/// Finds the microphone again when it moved to another port, where it has a new ID.
fn follow(chosen: &mut Chosen, devices: &[CaptureDevice]) {
    let listed_name = devices
        .iter()
        .find(|device| device.id == chosen.id)
        .map(|device| device.name.clone());
    if listed_name.is_some() {
        chosen.name = listed_name;
    }

    let Some(name) = &chosen.name else {
        return;
    };
    if let Some(device) = find_remembered(devices, &chosen.id, name) {
        chosen.id = device.id.clone();
        chosen.name = Some(device.name.clone());
    }
}

fn first_choice(devices: &[CaptureDevice]) -> Option<Chosen> {
    let device = devices
        .iter()
        .find(|device| is_connected_default(device))
        .or_else(|| devices.iter().find(|device| is_connected(device)))?;

    Some(Chosen {
        id: device.id.clone(),
        name: Some(device.name.clone()),
        origin: Origin::SystemDefault,
    })
}

fn is_connected(device: &CaptureDevice) -> bool {
    device.state == DeviceState::Active
}

fn is_connected_default(device: &CaptureDevice) -> bool {
    device.is_default && is_connected(device)
}

fn not_connected(name: &str) -> String {
    format!("{name}, not connected")
}

#[cfg(test)]
mod tests {
    use mic_settings_devices::DeviceFormat;

    use super::*;

    fn device(id: &str, name: &str, state: DeviceState) -> CaptureDevice {
        CaptureDevice {
            id: DeviceId::new(id),
            name: name.to_owned(),
            is_default: false,
            state,
            format: Some(DeviceFormat { rate_hz: 48_000, channels: 1, bits: 16 }),
        }
    }

    fn titles(microphones: &Microphones) -> Vec<String> {
        let choices = microphones.choices();
        choices.into_iter().map(|choice| choice.title).collect()
    }

    #[test]
    fn nothing_is_said_about_microphones_before_the_first_list() {
        let microphones = Microphones::new(System::Windows, None);

        assert_eq!(microphones.state(), MicrophoneState::Unknown);
        assert!(microphones.choices().is_empty());
    }

    #[test]
    fn the_default_microphone_is_chosen_first_but_not_remembered() {
        let mut microphones = Microphones::new(System::Windows, None);
        let default = CaptureDevice {
            is_default: true,
            ..device("b", "Desk", DeviceState::Active)
        };

        microphones.list(vec![device("a", "Headset", DeviceState::Active), default]);

        assert_eq!(microphones.name(), "Desk");
        assert_eq!(microphones.picked(), None);
    }

    #[test]
    fn a_pulled_out_microphone_stays_chosen_and_says_that_it_is_not_connected() {
        let mut microphones = Microphones::new(System::Windows, None);
        let headset = device("b", "Headset", DeviceState::Active);
        microphones.list(vec![
            device("a", "Desk", DeviceState::Active),
            headset.clone(),
        ]);
        microphones.pick(&DeviceId::new("a"));

        microphones.list(vec![
            device("a", "Desk", DeviceState::Absent),
            headset.clone(),
        ]);
        assert_eq!(microphones.state(), MicrophoneState::Unplugged);
        assert_eq!(titles(&microphones), ["Desk, not connected", "Headset"]);

        microphones.list(vec![headset]);
        assert_eq!(microphones.state(), MicrophoneState::Unplugged);
        assert_eq!(titles(&microphones), ["Headset", "Desk, not connected"]);
        assert_eq!(microphones.picked(), Some(MicrophoneId("a".to_owned())));
    }

    #[test]
    fn without_a_pick_linux_shows_the_microphone_that_the_daemon_takes() {
        let desk = || device("a", "Desk", DeviceState::Active);
        let headset = || device("b", "Headset", DeviceState::Active);
        let default = |device| CaptureDevice { is_default: true, ..device };
        let mut microphones = Microphones::new(System::Linux, None);
        microphones.list(vec![default(desk()), headset()]);
        assert_eq!(microphones.name(), "Desk");

        microphones.list(vec![desk(), default(headset())]);
        assert_eq!(microphones.name(), "Headset");
        // Our own source is the default now, and the daemon keeps what it had.
        microphones.list(vec![desk(), headset()]);
        assert_eq!(microphones.name(), "Headset");
        microphones.list(vec![desk()]);
        assert_eq!(microphones.name(), "Desk");
        assert_eq!(microphones.picked(), None);

        microphones.list(vec![desk(), headset()]);
        microphones.pick(&DeviceId::new("a"));
        microphones.list(vec![desk(), default(headset())]);
        assert_eq!(microphones.name(), "Desk");
    }

    #[test]
    fn a_saved_microphone_that_is_gone_is_not_replaced_by_the_default() {
        let saved = MicrophoneId("gone".to_owned());
        let mut microphones = Microphones::new(System::Windows, Some(saved.clone()));

        microphones.list(vec![device("a", "Desk", DeviceState::Active)]);

        assert_eq!(microphones.state(), MicrophoneState::Unplugged);
        assert_eq!(microphones.picked(), Some(saved));
    }

    #[test]
    fn a_microphone_on_another_port_is_the_same_microphone() {
        let mut microphones = Microphones::new(System::Windows, None);
        microphones.list(vec![device("a", "Mic (K669)", DeviceState::Active)]);
        microphones.pick(&DeviceId::new("a"));

        microphones.list(vec![
            device("a", "Mic (K669)", DeviceState::Absent),
            device("b", "Mic (2- K669)", DeviceState::Active),
        ]);

        assert_eq!(microphones.picked(), Some(MicrophoneId("b".to_owned())));
        assert_eq!(titles(&microphones), ["Mic (2- K669)"]);
    }

    #[test]
    fn microphones_that_are_not_connected_are_not_offered() {
        let mut microphones = Microphones::new(System::Windows, None);

        microphones.list(vec![
            device("a", "Off", DeviceState::Disabled),
            device("b", "Empty jack", DeviceState::Unplugged),
        ]);

        assert_eq!(microphones.state(), MicrophoneState::Nothing);
        assert!(microphones.choices().is_empty());
    }

    #[test]
    fn another_rate_than_48_khz_is_part_of_the_state() {
        let mut microphones = Microphones::new(System::Windows, None);
        let format = DeviceFormat { rate_hz: 44_100, channels: 1, bits: 16 };

        microphones.list(vec![CaptureDevice {
            format: Some(format),
            ..device("a", "Desk", DeviceState::Active)
        }]);

        let wrong_rate_hz = Some(44_100);
        assert_eq!(
            microphones.state(),
            MicrophoneState::Connected { wrong_rate_hz }
        );
    }
}
