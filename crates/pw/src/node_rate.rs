use mic_settings_dsp::SAMPLE_RATE_HZ;
use pipewire::spa::pod::deserialize::PodDeserializer;
use pipewire::spa::pod::{ChoiceValue, Object, Value};
use pipewire::spa::sys as spa_sys;
use pipewire::spa::utils::ChoiceEnum;

/// Reads the rate out of a `Format` or an `EnumFormat`, and picks 48 kHz where there is a choice.
pub(crate) fn rate_hz(pod: &[u8]) -> Option<u32> {
    let Ok((_, Value::Object(Object { properties, .. }))) =
        PodDeserializer::deserialize_any_from(pod)
    else {
        return None;
    };

    let mut properties = properties.iter();
    let rate = properties.find(|property| property.key == spa_sys::SPA_FORMAT_AUDIO_rate)?;
    let wanted = SAMPLE_RATE_HZ as i32;
    let rate_hz = match &rate.value {
        Value::Int(rate_hz) => *rate_hz,
        Value::Choice(ChoiceValue::Int(choice)) => match &choice.1 {
            ChoiceEnum::Range { min, max, .. } if (*min..=*max).contains(&wanted) => wanted,
            ChoiceEnum::Enum { alternatives, .. } if alternatives.contains(&wanted) => wanted,
            ChoiceEnum::None(default)
            | ChoiceEnum::Range { default, .. }
            | ChoiceEnum::Step { default, .. }
            | ChoiceEnum::Enum { default, .. }
            | ChoiceEnum::Flags { default, .. } => *default,
        },
        _ => return None,
    };

    rate_hz.try_into().ok()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use pipewire::spa::param::ParamType;
    use pipewire::spa::pod::Property;
    use pipewire::spa::pod::serialize::PodSerializer;
    use pipewire::spa::utils::{Choice, ChoiceFlags, SpaTypes};

    use super::*;

    fn rate_of(rate: Value) -> Option<u32> {
        let object = Value::Object(Object {
            type_: SpaTypes::ObjectParamFormat.as_raw(),
            id: ParamType::EnumFormat.as_raw(),
            properties: vec![Property::new(spa_sys::SPA_FORMAT_AUDIO_rate, rate)],
        });
        let (bytes, _) = PodSerializer::serialize(Cursor::new(Vec::new()), &object).unwrap();

        rate_hz(bytes.get_ref())
    }

    #[test]
    fn a_device_that_can_run_at_48_khz_counts_as_running_at_it() {
        let choice = |choice| Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), choice)));
        let range = |min, max| choice(ChoiceEnum::Range { default: 44_100, min, max });
        let list = |alternatives| choice(ChoiceEnum::Enum { default: 44_100, alternatives });

        assert_eq!(rate_of(Value::Int(44_100)), Some(44_100));
        assert_eq!(rate_of(range(8_000, 96_000)), Some(48_000));
        assert_eq!(rate_of(range(8_000, 44_100)), Some(44_100));
        assert_eq!(rate_of(list(vec![44_100, 48_000])), Some(48_000));
        assert_eq!(rate_of(list(vec![44_100, 96_000])), Some(44_100));
    }

    #[test]
    fn what_has_no_rate_gives_none() {
        assert_eq!(rate_of(Value::Int(-1)), None);
        assert_eq!(rate_of(Value::None), None);
        assert_eq!(rate_hz(&[]), None);
    }
}
