use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED, DEVICE_STATE_UNPLUGGED,
    DEVICE_STATEMASK_ALL, EDataFlow, IMMDevice, IMMDeviceEnumerator, IMMEndpoint,
    MMDeviceEnumerator, PKEY_AudioEngine_DeviceFormat, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{BSTR, HSTRING, Interface};

use crate::wasapi::com::{Com, failed, take_string};
use crate::wasapi::frames::WaveFormat;
use crate::{CaptureDevice, DeviceError, DeviceFormat, DeviceId, DeviceState};

/// Lists every microphone the system knows, also those that are disabled or not plugged in.
pub fn list_capture_devices() -> Result<Vec<CaptureDevice>, DeviceError> {
    let _com = Com::enter()?;
    let enumerator = enumerator()?;
    let default_id = match default_endpoint(&enumerator, eCapture) {
        Ok(device) => Some(endpoint_id(&device)?),
        Err(DeviceError::DeviceGone) => None,
        Err(error) => return Err(error),
    };

    // SAFETY: the enumerator is a live COM object.
    let endpoints =
        unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE(DEVICE_STATEMASK_ALL)) }
            .map_err(failed("listing the microphones"))?;
    // SAFETY: the collection is a live COM object.
    let count = unsafe { endpoints.GetCount() }.map_err(failed("counting the microphones"))?;

    let mut devices = Vec::new();
    for index in 0..count {
        // SAFETY: the collection is a live COM object and checks the index itself.
        let endpoint = unsafe { endpoints.Item(index) }.map_err(failed("opening a microphone"));
        match endpoint.and_then(|endpoint| describe(&endpoint, default_id.as_ref())) {
            Ok(device) => devices.push(device),
            // It was removed while we listed the others.
            Err(DeviceError::DeviceGone) => {}
            Err(error) => return Err(error),
        }
    }

    Ok(devices)
}

pub(super) fn enumerator() -> Result<IMMDeviceEnumerator, DeviceError> {
    // SAFETY: the callers hold a 'Com' guard, and the class matches the interface.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(failed("opening the device list"))
}

pub(super) fn open_endpoint(id: &DeviceId) -> Result<IMMDevice, DeviceError> {
    // SAFETY: the enumerator is a live COM object and the string outlives the call.
    unsafe { enumerator()?.GetDevice(&HSTRING::from(id.as_str())) }
        .map_err(failed("finding the device"))
}

pub(super) fn default_output() -> Result<IMMDevice, DeviceError> {
    default_endpoint(&enumerator()?, eRender).map_err(|error| match error {
        DeviceError::DeviceGone => DeviceError::NoDefaultOutput,
        other => other,
    })
}

pub(super) fn is_capture_endpoint(
    enumerator: &IMMDeviceEnumerator,
    id: &DeviceId,
) -> Result<bool, DeviceError> {
    // SAFETY: the enumerator is a live COM object and the string outlives the call.
    let device = unsafe { enumerator.GetDevice(&HSTRING::from(id.as_str())) }
        .map_err(failed("finding the device"))?;
    let endpoint: IMMEndpoint = device.cast().map_err(failed("reading the device's side"))?;
    // SAFETY: the endpoint is a live COM object.
    let flow = unsafe { endpoint.GetDataFlow() }.map_err(failed("reading the device's side"))?;

    Ok(flow == eCapture)
}

pub(super) fn device_state(state: DEVICE_STATE) -> DeviceState {
    match state {
        DEVICE_STATE_ACTIVE => DeviceState::Active,
        DEVICE_STATE_DISABLED => DeviceState::Disabled,
        DEVICE_STATE_UNPLUGGED => DeviceState::Unplugged,
        _ => DeviceState::Absent,
    }
}

fn default_endpoint(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
) -> Result<IMMDevice, DeviceError> {
    // SAFETY: the enumerator is a live COM object.
    unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
        .map_err(failed("finding the default device"))
}

fn endpoint_id(device: &IMMDevice) -> Result<DeviceId, DeviceError> {
    // SAFETY: the device is a live COM object.
    let id = unsafe { device.GetId() }.map_err(failed("reading a device's ID"))?;

    Ok(DeviceId::new(take_string(id)))
}

fn describe(
    device: &IMMDevice,
    default_id: Option<&DeviceId>,
) -> Result<CaptureDevice, DeviceError> {
    let id = endpoint_id(device)?;
    // SAFETY: the device is a live COM object.
    let state = unsafe { device.GetState() }.map_err(failed("reading a device's state"))?;
    // SAFETY: the device is a live COM object, and we only ask to read.
    let properties = unsafe { device.OpenPropertyStore(STGM_READ) }
        .map_err(failed("opening a device's properties"))?;

    let name = property(&properties, &PKEY_Device_FriendlyName)?;
    let name = BSTR::try_from(&name).map_err(failed("reading a device's name"))?;
    let format = property(&properties, &PKEY_AudioEngine_DeviceFormat)?;

    Ok(CaptureDevice {
        name: String::from_utf16_lossy(&name),
        is_default: default_id == Some(&id),
        state: device_state(state),
        format: device_format(&format),
        id,
    })
}

fn property(properties: &IPropertyStore, key: &PROPERTYKEY) -> Result<PROPVARIANT, DeviceError> {
    // SAFETY: the store is a live COM object and the key outlives the call.
    unsafe { properties.GetValue(key) }.map_err(failed("reading a device's property"))
}

fn device_format(value: &PROPVARIANT) -> Option<DeviceFormat> {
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
    WaveFormat::parse(bytes).map(|format| format.device)
}

#[cfg(test)]
pub(super) mod tests {
    use windows::Win32::System::Variant::VT_BOOL;
    use windows::core::GUID;

    use super::*;

    pub(in crate::wasapi) fn microphone() -> DeviceId {
        let devices = list_capture_devices().unwrap();
        let k669 = devices.iter().find(|device| {
            device.name.contains("USB PnP Audio Device") && device.state == DeviceState::Active
        });

        k669.expect("the K669 is plugged in").id.clone()
    }

    pub(in crate::wasapi) fn microphone_without_raw_mode() -> DeviceId {
        const RAW_PROCESSING_SUPPORTED: PROPERTYKEY = PROPERTYKEY {
            fmtid: GUID::from_u128(0x8943b373_388c_4395_b557_bc6dbaffafdb),
            pid: 2,
        };
        let has_no_raw_mode = |device: &CaptureDevice| {
            let endpoint = open_endpoint(&device.id).unwrap();
            // SAFETY: the device is a live COM object, and we only ask to read.
            let properties = unsafe { endpoint.OpenPropertyStore(STGM_READ) }.unwrap();
            let value = property(&properties, &RAW_PROCESSING_SUPPORTED).unwrap();
            value.vt() == VT_BOOL && !bool::try_from(&value).unwrap()
        };

        let devices = list_capture_devices().unwrap();
        let found = devices
            .iter()
            .find(|device| device.state == DeviceState::Active && has_no_raw_mode(device));
        found
            .expect("a microphone without RAW mode is active")
            .id
            .clone()
    }

    #[test]
    #[ignore = "needs the real microphone"]
    fn the_list_shows_the_k669_at_48_khz_mono() {
        let id = microphone();
        let devices = list_capture_devices().unwrap();
        let k669 = devices.iter().find(|device| device.id == id).unwrap();

        assert_eq!(
            k669.format,
            Some(DeviceFormat { rate_hz: 48_000, channels: 1, bits: 16 })
        );
        assert_eq!(k669.check_format(), Ok(()));
        assert!(devices.iter().filter(|device| device.is_default).count() <= 1);
    }

    #[test]
    #[ignore = "needs the real microphone"]
    fn a_microphone_is_told_apart_from_an_output() {
        let _com = Com::enter().unwrap();
        let enumerator = enumerator().unwrap();
        let output = endpoint_id(&default_output().unwrap()).unwrap();

        assert_eq!(is_capture_endpoint(&enumerator, &microphone()), Ok(true));
        assert_eq!(is_capture_endpoint(&enumerator, &output), Ok(false));
    }

    #[test]
    #[ignore = "needs a running audio service"]
    fn an_id_that_does_not_exist_is_reported_as_gone() {
        let _com = Com::enter().unwrap();
        let id = DeviceId::new("{0.0.1.00000000}.{00000000-0000-0000-0000-000000000000}");

        assert_eq!(open_endpoint(&id).unwrap_err(), DeviceError::DeviceGone);
    }
}
