use windows::Win32::Media::Audio::Apo::{
    APO_FLAG, APO_FLAG_DEFAULT, APO_FLAG_INPLACE, IAudioProcessingObject,
};
use windows::core::{GUID, Interface};

/// Never change it. An uninstall looks for it in the registry.
pub(crate) const CLASS_ID: GUID = GUID::from_u128(0x661320b1_153c_4dc2_aeb0_07066aa0156e);
pub(crate) const FRIENDLY_NAME: &str = "mic-settings sound chain";
pub(crate) const COPYRIGHT: &str = "mic-settings";
pub(crate) const FLAGS: APO_FLAG = APO_FLAG(APO_FLAG_INPLACE.0 | APO_FLAG_DEFAULT.0);
pub(crate) const MAX_INSTANCES: u32 = u32::MAX;
pub(crate) const MAIN_INTERFACE: GUID = IAudioProcessingObject::IID;
