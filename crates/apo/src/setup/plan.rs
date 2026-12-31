use std::path::Path;

use windows::Win32::Media::KernelStreaming::AUDIO_SIGNALPROCESSINGMODE_DEFAULT;
use windows::core::GUID;

use crate::class;
use crate::setup::registry::{Data, Value};

pub(super) const CAPTURE_KEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture";
const AUDIO_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Audio";
/// Which class is the endpoint effect of a microphone, the one that RAW streams get too.
pub(super) const EFFECT_NAME: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7";
/// The processing modes that effect is for.
pub(super) const MODES_NAME: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},7";
/// What every ID of a microphone starts with, before its key in the registry.
const CAPTURE_PREFIX: &str = "{0.0.1.00000000}.";

fn braced(id: &GUID) -> String {
    format!("{{{id:?}}}")
}

pub(super) fn class_keys() -> [String; 2] {
    let class_id = braced(&class::CLASS_ID);
    [
        format!(r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{class_id}"),
        format!(r"SOFTWARE\Classes\CLSID\{class_id}"),
    ]
}

/// Where a microphone keeps its effects. `None` when the ID isn't one of a microphone.
pub(super) fn effects_key(microphone_id: &str) -> Option<String> {
    let endpoint = microphone_id.strip_prefix(CAPTURE_PREFIX)?;
    let id = endpoint.strip_prefix('{')?.strip_suffix('}')?;
    let is_guid = id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');

    is_guid.then(|| format!(r"{CAPTURE_KEY}\{endpoint}\FxProperties"))
}

pub(super) fn microphone_id(endpoint: &str) -> String {
    format!("{CAPTURE_PREFIX}{endpoint}")
}

/// Makes Windows able to create our class.
pub(super) fn class_values(library: &Path) -> Vec<Value> {
    let [effect_key, class_key] = class_keys();
    let library_key = format!(r"{class_key}\InprocServer32");
    let value = |key: &str, name: &str, data: Data| Value {
        key: key.to_owned(),
        name: name.to_owned(),
        data,
    };
    let text = |key: &str, name: &str, text: &str| value(key, name, Data::text(text));
    let number = |name: &str, number: u32| value(&effect_key, name, Data::number(number));

    vec![
        text(&class_key, "", class::FRIENDLY_NAME),
        text(&library_key, "", &library.to_string_lossy()),
        text(&library_key, "ThreadingModel", "Both"),
        text(&effect_key, "FriendlyName", class::FRIENDLY_NAME),
        text(&effect_key, "Copyright", class::COPYRIGHT),
        number("MajorVersion", 1),
        number("MinorVersion", 0),
        number("Flags", class::FLAGS.0 as u32),
        number("MinInputConnections", 1),
        number("MaxInputConnections", 1),
        number("MinOutputConnections", 1),
        number("MaxOutputConnections", 1),
        number("MaxInstances", class::MAX_INSTANCES),
        number("NumAPOInterfaces", 1),
        text(
            &effect_key,
            "APOInterface0",
            &braced(&class::MAIN_INTERFACE),
        ),
    ]
}

/// Puts our class on one microphone. The class goes last, a mode without one does nothing.
pub(super) fn effect_values(effects_key: &str) -> [Value; 2] {
    let mode = braced(&AUDIO_SIGNALPROCESSINGMODE_DEFAULT);
    [
        Value {
            key: effects_key.to_owned(),
            name: MODES_NAME.to_owned(),
            data: Data::one_text_list(&mode),
        },
        Value {
            key: effects_key.to_owned(),
            name: EFFECT_NAME.to_owned(),
            data: our_effect(),
        },
    ]
}

pub(super) fn our_effect() -> Data {
    Data::text(&braced(&class::CLASS_ID))
}

/// Lets the audio engine load a DLL that nobody signed.
pub(super) fn protection_value() -> Value {
    Value {
        key: AUDIO_KEY.to_owned(),
        name: "DisableProtectedAudioDG".to_owned(),
        data: Data::number(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K669: &str = "{0.0.1.00000000}.{001a23b6-d7f7-40bb-9611-46d724ee4ef7}";
    const CLASS: &str = "{661320B1-153C-4DC2-AEB0-07066AA0156E}";

    fn paths(values: &[Value]) -> Vec<String> {
        values
            .iter()
            .map(|value| format!(r"{}\{}", value.key, value.name))
            .collect()
    }

    #[test]
    fn an_install_writes_the_class_and_two_values_on_the_microphone() {
        let library = Path::new(r"C:\Program Files\mic-settings\mic_settings_apo.dll");
        let values = class_values(library);
        let class = format!(r"SOFTWARE\Classes\CLSID\{CLASS}");
        let effect = format!(r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{CLASS}");
        assert_eq!(
            paths(&values),
            [
                format!(r"{class}\"),
                format!(r"{class}\InprocServer32\"),
                format!(r"{class}\InprocServer32\ThreadingModel"),
                format!(r"{effect}\FriendlyName"),
                format!(r"{effect}\Copyright"),
                format!(r"{effect}\MajorVersion"),
                format!(r"{effect}\MinorVersion"),
                format!(r"{effect}\Flags"),
                format!(r"{effect}\MinInputConnections"),
                format!(r"{effect}\MaxInputConnections"),
                format!(r"{effect}\MinOutputConnections"),
                format!(r"{effect}\MaxOutputConnections"),
                format!(r"{effect}\MaxInstances"),
                format!(r"{effect}\NumAPOInterfaces"),
                format!(r"{effect}\APOInterface0"),
            ]
        );
        assert_eq!(values[1].data, Data::text(&library.to_string_lossy()));
        assert_eq!(
            values[14].data,
            Data::text("{FD7F2B29-24D0-4B5C-B177-592C39F9CA10}")
        );

        let key = effects_key(K669).unwrap();
        assert_eq!(
            key,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\{001a23b6-d7f7-40bb-9611-46d724ee4ef7}\FxProperties"
        );
        let [modes, effect] = effect_values(&key);
        assert_eq!((&modes.key, &effect.key), (&key, &key));
        assert_eq!(modes.name, "{d3993a3f-99c2-4402-b5ec-a92a0367664b},7");
        assert_eq!(effect.name, "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7");
        assert_eq!(effect.data, Data::text(CLASS));
        assert_eq!(
            modes.data,
            Data::one_text_list("{C18E2F7E-933D-4965-B7D1-1EEF228D2AF3}")
        );
    }

    #[test]
    fn an_id_survives_the_way_to_its_key_and_back() {
        assert_eq!(
            microphone_id("{001a23b6-d7f7-40bb-9611-46d724ee4ef7}"),
            K669
        );
        for wrong in [
            "",
            "{001a23b6-d7f7-40bb-9611-46d724ee4ef7}",
            "{0.0.0.00000000}.{001a23b6-d7f7-40bb-9611-46d724ee4ef7}",
            r"{0.0.1.00000000}.{001a23b6-d7f7-40bb-9611-46d724ee4ef7}\..",
            r"{0.0.1.00000000}.{..\..\..\..\..\..\..\..\..\..\..\..\..}",
        ] {
            assert_eq!(effects_key(wrong), None, "{wrong}");
        }
    }
}
