use clap::Args;

// Linux only parses them, to say that this is for Windows.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Args)]
pub struct InstallArgs {
    /// Part of the microphone's name, or its ID
    microphone: Option<String>,
    /// Tell what is installed and change nothing, no administrator rights needed
    #[arg(long, conflicts_with = "microphone")]
    status: bool,
    /// Answer the window that started this, with an exit code of its own
    #[arg(long, hide = true)]
    for_window: bool,
}

#[cfg(not(windows))]
pub fn run(_args: InstallArgs) -> anyhow::Result<()> {
    anyhow::bail!("install only works on Windows")
}

#[cfg(windows)]
pub use on_windows::run;

#[cfg(windows)]
mod on_windows {
    use std::thread;
    use std::time::{Duration, Instant};

    use anyhow::{Context, bail};
    use mic_settings_devices::{CaptureDevice, DeviceState, list_capture_devices};
    use mic_settings_state::MicrophoneId;

    use super::InstallArgs;
    use crate::setup::ending;
    use crate::setup::verdict::{Cause, Verdict};

    /// How long Windows may take to list the microphones after its audio services started.
    const SETTLING: Duration = Duration::from_secs(5);
    const POLL: Duration = Duration::from_millis(100);

    pub fn run(args: InstallArgs) -> anyhow::Result<()> {
        if args.status {
            return ending::finish("install --status", mic_settings_apo::status(), |status| {
                ending::describe_status(&status)
            });
        }

        let wanted = args.microphone.as_deref();
        // Order matters: without its audio services Windows lists no microphone to choose from.
        if wanted.is_some()
            && let Err(error) = mic_settings_apo::recover_audio()
        {
            if args.for_window {
                ending::answer_window(ending::judge_failure(&error));
            }
            ending::fail("install", &error);
        }

        // An uninstall may have started the services just now, so we always wait.
        let start = Instant::now();
        let waits_again = || {
            let is_settling = start.elapsed() < SETTLING;
            if is_settling {
                thread::sleep(POLL);
            }

            is_settling
        };
        let devices = list_until(wanted, waits_again, || {
            list_capture_devices().context("could not list the microphones")
        });
        let chosen = devices.and_then(|devices| choose_microphone(&devices, wanted));
        // The window names an ID that it has just seen, so it can only be gone.
        if chosen.is_err() && args.for_window {
            ending::answer_window(Verdict::NotStarted(Cause::Unplugged));
        }

        let result = mic_settings_apo::install(&chosen?);
        if args.for_window {
            ending::answer_window(ending::judge_install(&result));
        }
        ending::finish("install", result, |installed| {
            ending::describe_install(&installed)
        })
    }

    /// Lists the microphones until one fits or the time is up.
    fn list_until(
        wanted: Option<&str>,
        mut waits_again: impl FnMut() -> bool,
        mut list: impl FnMut() -> anyhow::Result<Vec<CaptureDevice>>,
    ) -> anyhow::Result<Vec<CaptureDevice>> {
        let mut was_missing = false;
        loop {
            let listed = list();
            let is_missing = listed
                .as_ref()
                .map_or(true, |devices| fitting(devices, wanted).is_empty());
            // A late one gets a second look, the name may fit another that is even later.
            let is_settled = !is_missing && !was_missing;
            if is_settled || !waits_again() {
                return listed;
            }
            was_missing = is_missing;
        }
    }

    /// The microphones that are plugged in and have this ID, or this in their name.
    fn fitting<'a>(devices: &'a [CaptureDevice], wanted: Option<&str>) -> Vec<&'a CaptureDevice> {
        let fits = |device: &&CaptureDevice| {
            let Some(wanted) = wanted else {
                return true;
            };
            let name = device.name.to_lowercase();
            device.id.as_str() == wanted || name.contains(&wanted.to_lowercase())
        };
        let active = devices
            .iter()
            .filter(|device| device.state == DeviceState::Active);

        active.filter(fits).collect()
    }

    fn choose_microphone(
        devices: &[CaptureDevice],
        wanted: Option<&str>,
    ) -> anyhow::Result<MicrophoneId> {
        let matches = fitting(devices, wanted);
        let names: Vec<_> = matches.iter().map(|device| device.name.as_str()).collect();

        match (wanted, &matches[..]) {
            (Some(_), [device]) => Ok(MicrophoneId(device.id.as_str().to_owned())),
            (Some(wanted), []) => {
                bail!("no microphone that is plugged in has \"{wanted}\" in its name")
            }
            (Some(wanted), _) => {
                bail!(
                    "\"{wanted}\" fits more than one microphone: {}",
                    names.join(", ")
                )
            }
            (None, _) => bail!(
                "name the microphone, as in: mic-settings install \"USB PnP\". Plugged in now: {}",
                names.join(", ")
            ),
        }
    }

    #[cfg(test)]
    mod tests {
        use std::cell::Cell;

        use mic_settings_devices::DeviceId;

        use super::*;

        fn device(id: &str, name: &str, state: DeviceState) -> CaptureDevice {
            CaptureDevice {
                id: DeviceId::new(id),
                name: name.to_owned(),
                is_default: false,
                state,
                format: None,
            }
        }

        /// Plays these lists, and waits until they are over.
        fn choose_from(
            lists: Vec<anyhow::Result<Vec<CaptureDevice>>>,
            wanted: Option<&str>,
        ) -> (anyhow::Result<MicrophoneId>, usize) {
            let looks_left = Cell::new(lists.len());
            let mut lists = lists.into_iter();
            let listed = list_until(
                wanted,
                || looks_left.get() > 0,
                || {
                    looks_left.update(|left| left - 1);
                    lists.next().unwrap()
                },
            );
            let chosen = listed.and_then(|devices| choose_microphone(&devices, wanted));

            (chosen, looks_left.get())
        }

        fn first(state: DeviceState) -> CaptureDevice {
            device("{a}", "Mic", state)
        }

        #[test]
        fn a_microphone_that_is_listed_late_is_still_found() {
            for wanted in ["mic", "{a}"] {
                let lists = vec![
                    Err(anyhow::anyhow!("no audio service yet")),
                    Ok(Vec::new()),
                    Ok(vec![first(DeviceState::Absent)]),
                    Ok(vec![first(DeviceState::Active)]),
                    Ok(vec![first(DeviceState::Active)]),
                ];
                assert_eq!(choose_from(lists, Some(wanted)).0.unwrap().0, "{a}");
            }
        }

        #[test]
        fn a_microphone_that_never_comes_is_refused_once_the_time_is_up() {
            let lists = vec![Ok(Vec::new()), Ok(vec![first(DeviceState::Absent)])];
            let (refusal, looks_left) = choose_from(lists, Some("mic"));
            let expected = "no microphone that is plugged in has \"mic\" in its name";
            assert_eq!(refusal.unwrap_err().to_string(), expected);
            assert_eq!(looks_left, 0);

            let lists = vec![Err(anyhow::anyhow!("no audio service"))];
            let (refusal, _) = choose_from(lists, Some("mic"));
            assert_eq!(refusal.unwrap_err().to_string(), "no audio service");
        }

        #[test]
        fn a_second_one_that_comes_later_is_not_overlooked() {
            let second = || device("{b}", "Mic 2", DeviceState::Active);
            let lists = vec![
                Ok(Vec::new()),
                Ok(vec![first(DeviceState::Active)]),
                Ok(vec![first(DeviceState::Active), second()]),
            ];

            let refusal = choose_from(lists, Some("mic")).0.unwrap_err().to_string();
            assert!(refusal.contains("more than one"), "{refusal}");
        }

        #[test]
        fn nobody_waits_for_a_microphone_that_is_already_there() {
            let both = || {
                let second = device("{b}", "Mic 2", DeviceState::Active);
                Ok(vec![first(DeviceState::Active), second])
            };
            for wanted in [Some("mic 2"), Some("mic"), None] {
                assert_eq!(choose_from(vec![both(), both()], wanted).1, 1);
            }
        }

        #[test]
        fn a_microphone_is_chosen_by_a_part_of_its_name_or_by_its_id() {
            let devices = [
                device("{a}", "Microphone (USB PnP)", DeviceState::Active),
                device("{b}", "Microphone (Webcam)", DeviceState::Active),
                device("{c}", "Microphone (USB PnP)", DeviceState::Absent),
            ];
            let choose = |wanted| choose_microphone(&devices, wanted);

            assert_eq!(choose(Some("usb")).unwrap().0, "{a}");
            assert_eq!(choose(Some("{b}")).unwrap().0, "{b}");
            for (wanted, part) in [
                (Some("jabra"), "no microphone"),
                (Some("{c}"), "no microphone"),
                (Some("micro"), "more than one"),
                (None, "Microphone (USB PnP), Microphone (Webcam)"),
            ] {
                let refusal = choose(wanted).unwrap_err().to_string();
                assert!(refusal.contains(part), "{refusal}");
            }
        }
    }
}
