use pipewire::spa::param::audio::AudioFormat;
use pipewire::spa::pod::deserialize::PodDeserializer;
use pipewire::spa::pod::{ChoiceValue, Object, Value};
use pipewire::spa::sys as spa_sys;
use pipewire::spa::utils::{ChoiceEnum, Id};

use crate::{DeviceFormat, STREAM_RATE_HZ};

/// Reads the pod of a `Format` or an `EnumFormat`, and picks 48 kHz where there is a choice.
pub(super) fn device_format(pod: &[u8]) -> Option<DeviceFormat> {
    let Ok((_, Value::Object(object))) = PodDeserializer::deserialize_any_from(pod) else {
        return None;
    };

    let is_raw = id(&object, spa_sys::SPA_FORMAT_mediaSubtype)? == spa_sys::SPA_MEDIA_SUBTYPE_raw;
    if !is_raw {
        return None;
    }

    Some(DeviceFormat {
        rate_hz: rate_hz(&object)?,
        channels: channels(&object)?,
        bits: bits(AudioFormat(id(&object, spa_sys::SPA_FORMAT_AUDIO_format)?))?,
    })
}

fn property(object: &Object, key: u32) -> Option<&Value> {
    let mut properties = object.properties.iter();
    properties
        .find(|property| property.key == key)
        .map(|property| &property.value)
}

fn id(object: &Object, key: u32) -> Option<u32> {
    match property(object, key)? {
        Value::Id(Id(id)) => Some(*id),
        Value::Choice(ChoiceValue::Id(choice)) => Some(preferred(&choice.1).0),
        _ => None,
    }
}

fn channels(object: &Object) -> Option<u16> {
    let channels = match property(object, spa_sys::SPA_FORMAT_AUDIO_channels)? {
        Value::Int(channels) => *channels,
        Value::Choice(ChoiceValue::Int(choice)) => preferred(&choice.1),
        _ => return None,
    };

    channels.try_into().ok()
}

fn rate_hz(object: &Object) -> Option<u32> {
    let wanted = STREAM_RATE_HZ as i32;
    let rate_hz = match property(object, spa_sys::SPA_FORMAT_AUDIO_rate)? {
        Value::Int(rate_hz) => *rate_hz,
        Value::Choice(ChoiceValue::Int(choice)) if offers(&choice.1, wanted) => wanted,
        Value::Choice(ChoiceValue::Int(choice)) => preferred(&choice.1),
        _ => return None,
    };

    rate_hz.try_into().ok()
}

fn preferred<T: Copy + pipewire::spa::pod::CanonicalFixedSizedPod>(choice: &ChoiceEnum<T>) -> T {
    match choice {
        ChoiceEnum::None(value) => *value,
        ChoiceEnum::Range { default, .. }
        | ChoiceEnum::Step { default, .. }
        | ChoiceEnum::Enum { default, .. }
        | ChoiceEnum::Flags { default, .. } => *default,
    }
}

fn offers(choice: &ChoiceEnum<i32>, wanted: i32) -> bool {
    match choice {
        ChoiceEnum::None(value) => *value == wanted,
        ChoiceEnum::Range { min, max, .. } => (*min..=*max).contains(&wanted),
        ChoiceEnum::Step { min, max, step, .. } => {
            (*min..=*max).contains(&wanted) && (wanted - min).checked_rem(*step) == Some(0)
        }
        ChoiceEnum::Enum { default, alternatives } => {
            *default == wanted || alternatives.contains(&wanted)
        }
        ChoiceEnum::Flags { .. } => false,
    }
}

fn bits(format: AudioFormat) -> Option<u16> {
    Some(match format {
        AudioFormat::S8 | AudioFormat::U8 | AudioFormat::S8P | AudioFormat::U8P => 8,
        AudioFormat::ULAW | AudioFormat::ALAW => 8,
        AudioFormat::S16LE | AudioFormat::S16BE | AudioFormat::S16P => 16,
        AudioFormat::U16LE | AudioFormat::U16BE => 16,
        AudioFormat::S18LE | AudioFormat::S18BE | AudioFormat::U18LE | AudioFormat::U18BE => 18,
        AudioFormat::S20LE | AudioFormat::S20BE | AudioFormat::U20LE | AudioFormat::U20BE => 20,
        AudioFormat::S24LE | AudioFormat::S24BE | AudioFormat::S24P => 24,
        AudioFormat::U24LE | AudioFormat::U24BE => 24,
        AudioFormat::S24_32LE | AudioFormat::S24_32BE | AudioFormat::S24_32P => 24,
        AudioFormat::U24_32LE | AudioFormat::U24_32BE => 24,
        AudioFormat::S32LE | AudioFormat::S32BE | AudioFormat::S32P => 32,
        AudioFormat::U32LE | AudioFormat::U32BE => 32,
        AudioFormat::F32LE | AudioFormat::F32BE | AudioFormat::F32P => 32,
        AudioFormat::F64LE | AudioFormat::F64BE | AudioFormat::F64P => 64,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use pipewire::spa::param::ParamType;
    use pipewire::spa::pod::serialize::PodSerializer;
    use pipewire::spa::pod::{Property, PropertyFlags};
    use pipewire::spa::utils::{Choice, ChoiceFlags, SpaTypes};

    use super::*;

    fn pod(subtype: u32, format: Value, rate: Value) -> Vec<u8> {
        let property = |key, value| Property { key, flags: PropertyFlags::empty(), value };
        let object = Value::Object(Object {
            type_: SpaTypes::ObjectParamFormat.as_raw(),
            id: ParamType::EnumFormat.as_raw(),
            properties: vec![
                property(
                    spa_sys::SPA_FORMAT_mediaType,
                    Value::Id(Id(spa_sys::SPA_MEDIA_TYPE_audio)),
                ),
                property(spa_sys::SPA_FORMAT_mediaSubtype, Value::Id(Id(subtype))),
                property(spa_sys::SPA_FORMAT_AUDIO_format, format),
                property(spa_sys::SPA_FORMAT_AUDIO_rate, rate),
                property(spa_sys::SPA_FORMAT_AUDIO_channels, Value::Int(1)),
            ],
        });

        let (bytes, _) = PodSerializer::serialize(Cursor::new(Vec::new()), &object).unwrap();
        bytes.into_inner()
    }

    fn sixteen_bits() -> Value {
        Value::Id(Id(AudioFormat::S16LE.as_raw()))
    }

    fn rate_choice(choice: ChoiceEnum<i32>) -> Value {
        Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), choice)))
    }

    fn rate_of(rate: Value) -> Option<u32> {
        let pod = pod(spa_sys::SPA_MEDIA_SUBTYPE_raw, sixteen_bits(), rate);
        device_format(&pod).map(|format| format.rate_hz)
    }

    #[test]
    fn a_format_in_use_is_read_as_it_is() {
        let pod = pod(
            spa_sys::SPA_MEDIA_SUBTYPE_raw,
            sixteen_bits(),
            Value::Int(44_100),
        );

        assert_eq!(
            device_format(&pod),
            Some(DeviceFormat { rate_hz: 44_100, channels: 1, bits: 16 })
        );
    }

    #[test]
    fn a_device_that_can_run_at_48_khz_counts_as_running_at_it() {
        let range = |min, max| rate_choice(ChoiceEnum::Range { default: 44_100, min, max });
        let list = |alternatives| rate_choice(ChoiceEnum::Enum { default: 44_100, alternatives });

        assert_eq!(rate_of(range(8_000, 96_000)), Some(48_000));
        assert_eq!(rate_of(range(8_000, 44_100)), Some(44_100));
        assert_eq!(rate_of(list(vec![44_100, 48_000])), Some(48_000));
        assert_eq!(rate_of(list(vec![44_100, 96_000])), Some(44_100));
    }

    #[test]
    fn the_first_sample_format_on_offer_gives_the_bits() {
        let offered = Value::Choice(ChoiceValue::Id(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Enum {
                default: Id(AudioFormat::S24_32LE.as_raw()),
                alternatives: vec![Id(AudioFormat::S16LE.as_raw())],
            },
        )));
        let pod = pod(spa_sys::SPA_MEDIA_SUBTYPE_raw, offered, Value::Int(48_000));

        assert_eq!(device_format(&pod).unwrap().bits, 24);
    }

    #[test]
    fn what_is_no_plain_sound_has_no_format() {
        let encoded = pod(
            spa_sys::SPA_MEDIA_SUBTYPE_iec958,
            sixteen_bits(),
            Value::Int(48_000),
        );
        assert_eq!(device_format(&encoded), None);
        assert_eq!(rate_of(Value::Int(-1)), None);
        assert_eq!(rate_of(Value::None), None);

        let whole = pod(
            spa_sys::SPA_MEDIA_SUBTYPE_raw,
            sixteen_bits(),
            Value::Int(48_000),
        );
        for length in 0..whole.len() - 8 {
            assert_eq!(device_format(&whole[..length]), None, "{length} bytes");
        }
    }
}
