use clap::Args;
#[cfg(any(target_os = "linux", test))]
use mic_settings_state::{HostSnapshot, HostStatus, PassthroughReason};

#[derive(Args)]
pub struct DaemonArgs {
    /// Say whether a daemon runs and what it does, and start nothing
    #[arg(long)]
    status: bool,
}

#[cfg(not(target_os = "linux"))]
pub fn run(DaemonArgs { status: _status }: DaemonArgs) -> anyhow::Result<()> {
    anyhow::bail!("daemon only works on Linux")
}

#[cfg(target_os = "linux")]
pub fn run(args: DaemonArgs) -> anyhow::Result<()> {
    if args.status {
        linux::print_status()
    } else {
        linux::clean_microphone()
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::{self, Write};
    use std::thread;
    use std::time::Duration;

    use anyhow::{Context, bail};
    use mic_settings_pw::{HostEvent, HostFiles, is_running, silence_reason};
    use mic_settings_state::{StateWriter, current_profile_file, settings_file, state_file};

    use super::describe;

    /// Longer than the largest block of a graph, which is 8192 samples.
    const HEARTBEAT: Duration = Duration::from_millis(250);

    pub(super) fn clean_microphone() -> anyhow::Result<()> {
        let files = HostFiles {
            state: state_file()?,
            current_profile: current_profile_file()?,
            settings: settings_file()?,
        };

        mic_settings_pw::run(&files, print_event).context("the daemon stopped")
    }

    fn print_event(event: HostEvent) {
        // We ignore a closed terminal, a panic in here would take the microphone down.
        let _ = match event {
            HostEvent::Cleaning { .. }
            | HostEvent::NoMicrophone
            | HostEvent::Unplugged(_)
            | HostEvent::Looped(_) => writeln!(io::stdout(), "{event}"),
            HostEvent::ConnectionLost | HostEvent::Problem(_) => {
                writeln!(io::stderr(), "{event}")
            }
        };
    }

    pub(super) fn print_status() -> anyhow::Result<()> {
        let path = state_file()?;
        if !is_running(&path) {
            bail!("the daemon does not run");
        }

        let state = StateWriter::open(&path)
            .context("the daemon runs, but apps get the plain microphone")?;
        let before = state.read_report();
        thread::sleep(HEARTBEAT);
        let silence = silence_reason(&path);
        println!(
            "{}",
            describe(&before, &state.read_report(), silence.as_deref())
        );

        Ok(())
    }
}

/// Compares two looks at the state block. Its heartbeat only counts while an app records.
#[cfg(any(target_os = "linux", test))]
fn describe(before: &HostSnapshot, now: &HostSnapshot, silence: Option<&str>) -> String {
    let plain = |reason| format!("The daemon runs, but apps get the plain microphone: {reason}.");
    match (now.host_status, now.passthrough_reason) {
        (HostStatus::NotRunning, _) => "The daemon runs and waits for PipeWire.".to_owned(),
        _ if let Some(silence) = silence => format!("The daemon runs, but {silence}."),
        (_, PassthroughReason::StateFileMissing) => plain("the state file is missing".to_owned()),
        (_, PassthroughReason::StateFileDamaged) => plain("the state file is damaged".to_owned()),
        (_, PassthroughReason::WrongFormat) => plain(format!(
            "it runs at {} Hz and not at 48000 Hz",
            now.host_sample_rate_hz
        )),
        (_, PassthroughReason::PanicCaught) => {
            plain("it hit an error, restart it to clean again".to_owned())
        }
        _ if now.frames_processed == before.frames_processed => {
            "The daemon runs. No app records from \"Mic (clean)\" right now.".to_owned()
        }
        _ => "The daemon runs and cleans the microphone.".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    const UNIT: &str = include_str!("../../../resources/mic-settings.service");

    #[derive(Parser)]
    struct DaemonCli {
        #[command(flatten)]
        args: DaemonArgs,
    }

    #[test]
    fn the_daemon_starts_unless_only_its_status_is_asked() {
        let status = |words: &[&str]| DaemonCli::try_parse_from(words).unwrap().args.status;
        assert!(!status(&["daemon"]));
        assert!(status(&["daemon", "--status"]));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn the_daemon_is_refused_where_there_is_no_pipewire() {
        for status in [false, true] {
            let error = run(DaemonArgs { status }).unwrap_err();
            assert_eq!(error.to_string(), "daemon only works on Linux");
        }
    }

    #[test]
    fn the_status_names_what_apps_get() {
        let idle = HostSnapshot {
            host_status: HostStatus::Running,
            frames_processed: 7,
            ..Default::default()
        };
        let running = HostSnapshot { frames_processed: 8, ..idle };
        assert!(describe(&idle, &running, None).ends_with("cleans the microphone."));
        assert!(describe(&idle, &idle, None).contains("No app records"));
        let silence = Some("it is silent");
        assert!(describe(&idle, &running, silence).contains("it is silent"));
        assert!(describe(&idle, &idle, silence).contains("it is silent"));
        let waiting = HostSnapshot::default();
        assert!(describe(&idle, &waiting, silence).contains("waits for PipeWire"));

        for (passthrough_reason, words) in [
            (PassthroughReason::StateFileMissing, "missing"),
            (PassthroughReason::StateFileDamaged, "damaged"),
            (PassthroughReason::WrongFormat, "44100 Hz"),
            (PassthroughReason::PanicCaught, "restart it"),
        ] {
            let report = HostSnapshot {
                host_status: HostStatus::Passthrough,
                host_sample_rate_hz: 44_100,
                passthrough_reason,
                ..running
            };
            let sentence = describe(&idle, &report, None);
            assert!(sentence.contains("plain microphone"), "{sentence}");
            assert!(sentence.contains(words), "{sentence}");
        }
    }

    #[test]
    fn the_unit_starts_the_daemon_at_login_after_pipewire_and_again_after_a_failure() {
        let mut section = "";
        let fields: Vec<_> = UNIT
            .lines()
            .filter_map(|line| {
                if line.starts_with('[') {
                    section = line;
                }
                Some((section, line.split_once('=')?))
            })
            .collect();
        let value = |section: &str, key: &str| {
            let mut found = fields
                .iter()
                .filter(|(at, (name, _))| *at == section && *name == key);
            let (_, (_, value)) = found.next().unwrap_or_else(|| panic!("no {key}"));
            assert!(found.next().is_none(), "{key} is there twice");
            *value
        };

        let after: Vec<_> = value("[Unit]", "After").split(' ').collect();
        assert!(after.contains(&"pipewire.service"));
        assert_eq!(value("[Unit]", "Wants"), "pipewire.service");
        assert_eq!(value("[Service]", "Restart"), "on-failure");
        assert_eq!(value("[Install]", "WantedBy"), "default.target");

        let (program, subcommand) = value("[Service]", "ExecStart").rsplit_once(' ').unwrap();
        assert!(program.starts_with("%h/") && program.ends_with("/mic-settings"));
        assert_eq!(subcommand, "daemon");
        assert!(UNIT.lines().filter(|line| line.starts_with('#')).count() <= 2);
    }
}
