use std::marker::PhantomData;

use mic_settings_dsp::SAMPLE_RATE_HZ;
use mic_settings_state::MicrophoneId;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{PROPERTYKEY, RPC_E_CHANGED_MODE};
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_NOTPRESENT, DEVICE_STATEMASK_ALL, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, PKEY_AudioEngine_DeviceFormat, eCapture,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{BSTR, Result};

use crate::setup::error::Reason;
use crate::setup::record::Microphone;

/// A microphone as Windows sees it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Found {
    pub(super) microphone: Microphone,
    pub(super) presence: Presence,
    pub(super) rate_hz: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Presence {
    Active,
    /// Disabled, or a jack with nothing in it.
    Idle,
    /// The hardware is gone, maybe to another USB port.
    Absent,
}

impl Found {
    /// Can the effect go on this one?
    pub(super) fn check(&self) -> std::result::Result<(), Reason> {
        let name = self.microphone.name.clone();
        if self.presence != Presence::Active {
            return Err(Reason::NotActive(name));
        }

        match self.rate_hz {
            Some(SAMPLE_RATE_HZ) => Ok(()),
            Some(rate_hz) => Err(Reason::WrongRate { name, rate_hz }),
            None => Err(Reason::UnknownFormat(name)),
        }
    }
}

/// Keeps COM alive on this thread. The raw pointer pins the guard to it.
pub(super) struct Com {
    has_entered: bool,
    _this_thread: PhantomData<*const ()>,
}

impl Com {
    pub(super) fn enter() -> Result<Self> {
        // SAFETY: the guard isn't `Send`, so the matching call happens on this thread.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // The window's thread is in an apartment of its own kind, and that one works too.
        let has_entered = result != RPC_E_CHANGED_MODE;
        if has_entered {
            result.ok()?;
        }

        Ok(Self { has_entered, _this_thread: PhantomData })
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.has_entered {
            // SAFETY: `enter` succeeded on this same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// The caller holds a `Com` guard.
pub(super) fn enumerator() -> Result<IMMDeviceEnumerator> {
    // SAFETY: the class matches the interface.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Lists every microphone that Windows knows, also those that are gone.
pub(super) fn list() -> Result<Vec<Found>> {
    let _com = Com::enter()?;
    let enumerator = enumerator()?;
    // SAFETY: the enumerator is a live COM object.
    let endpoints =
        unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE(DEVICE_STATEMASK_ALL)) }?;
    // SAFETY: the collection is a live COM object.
    let count = unsafe { endpoints.GetCount() }?;

    (0..count)
        .map(|index| {
            // SAFETY: the collection is a live COM object and checks the index itself.
            describe(&unsafe { endpoints.Item(index) }?)
        })
        .collect()
}

fn describe(endpoint: &IMMDevice) -> Result<Found> {
    // SAFETY: the endpoint is a live COM object.
    let id_text = unsafe { endpoint.GetId() }?;
    // SAFETY: COM returned a string that ends in a null.
    let id = String::from_utf16_lossy(unsafe { id_text.as_wide() });
    // SAFETY: the string is ours to free, and we have a copy.
    unsafe { CoTaskMemFree(Some(id_text.as_ptr().cast())) };

    // SAFETY: the endpoint is a live COM object.
    let presence = match unsafe { endpoint.GetState() }? {
        DEVICE_STATE_ACTIVE => Presence::Active,
        DEVICE_STATE_NOTPRESENT => Presence::Absent,
        _ => Presence::Idle,
    };
    let name = BSTR::try_from(&property(endpoint, &PKEY_Device_FriendlyName)?)?;
    let rate_hz = rate_of(&property(endpoint, &PKEY_AudioEngine_DeviceFormat)?);

    Ok(Found {
        microphone: Microphone {
            id: MicrophoneId(id),
            name: String::from_utf16_lossy(&name),
        },
        presence,
        rate_hz,
    })
}

fn property(endpoint: &IMMDevice, key: &PROPERTYKEY) -> Result<PROPVARIANT> {
    // SAFETY: the endpoint is a live COM object, and we only ask to read.
    let properties = unsafe { endpoint.OpenPropertyStore(STGM_READ) }?;
    // SAFETY: the store is a live COM object, and the key outlives the call.
    unsafe { properties.GetValue(key) }
}

fn rate_of(value: &PROPVARIANT) -> Option<u32> {
    if value.vt() != VT_BLOB {
        return None;
    }
    // SAFETY: the type tag says that the value holds a blob.
    let blob = unsafe { value.Anonymous.Anonymous.Anonymous.blob };
    if blob.pBlobData.is_null() {
        return None;
    }

    // SAFETY: the blob is that many bytes long and lives as long as the borrowed value.
    let bytes = unsafe { std::slice::from_raw_parts(blob.pBlobData, blob.cbSize as usize) };
    // A 'WAVEFORMATEX' starts with two 16-bit numbers, and then comes the rate.
    Some(u32::from_le_bytes(*bytes.get(4..)?.first_chunk()?))
}

/// Finds a microphone again after it moved to another USB port and got a new ID.
pub(super) fn find_again<'a>(all: &'a [Found], known: &Microphone) -> Option<&'a Found> {
    let same_id = all.iter().find(|found| found.microphone.id == known.id);
    if same_id.is_some_and(|found| found.presence != Presence::Absent) {
        return same_id;
    }

    let model = name_without_port(&known.name);
    let mut twins = all.iter().filter(|found| {
        found.presence == Presence::Active && name_without_port(&found.microphone.name) == model
    });
    match (twins.next(), twins.next()) {
        (Some(twin), None) => Some(twin),
        // Two of them fit, and we don't guess.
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
pub(super) mod tests {
    use super::*;

    pub(in crate::setup) fn found(id: &str, name: &str, presence: Presence) -> Found {
        let microphone = Microphone {
            id: MicrophoneId(id.to_owned()),
            name: name.to_owned(),
        };
        Found { microphone, presence, rate_hz: Some(48_000) }
    }

    #[test]
    fn only_an_active_microphone_at_48_khz_can_have_the_effect() {
        let good = found("a", "Mic", Presence::Active);
        good.check().unwrap();

        for presence in [Presence::Idle, Presence::Absent] {
            let error = Found { presence, ..good.clone() }.check().unwrap_err();
            assert!(matches!(error, Reason::NotActive(_)));
        }
        let slow = Found { rate_hz: Some(44_100), ..good.clone() };
        let text = slow.check().unwrap_err().to_string();
        assert!(text.contains("44100 Hz"), "{text}");
        let unknown = Found { rate_hz: None, ..good };
        assert!(matches!(unknown.check(), Err(Reason::UnknownFormat(_))));
    }

    #[test]
    fn a_microphone_is_found_by_its_id_and_after_a_move_by_its_model() {
        let old = found("old", "Microphone (5- USB PnP)", Presence::Absent);
        let new = found("new", "Microphone (USB PnP)", Presence::Active);
        let other = found("other", "Microphone (Webcam)", Presence::Active);
        let all = [old.clone(), other, new.clone()];

        assert_eq!(find_again(&all, &new.microphone), Some(&new));
        assert_eq!(find_again(&all, &old.microphone), Some(&new));
        let twin = found("twin", "Microphone (2- USB PnP)", Presence::Active);
        let twins = [old.clone(), new.clone(), twin];
        assert_eq!(find_again(&twins, &old.microphone), Some(&old));
        assert_eq!(find_again(&all[1..2], &old.microphone), None);
    }

    #[test]
    fn a_disabled_microphone_is_not_swapped_for_its_twin() {
        let idle = found("a", "Microphone (USB PnP)", Presence::Idle);
        let twin = found("b", "Microphone (2- USB PnP)", Presence::Active);

        let all = [idle.clone(), twin];
        assert_eq!(find_again(&all, &idle.microphone), Some(&idle));
    }
}
