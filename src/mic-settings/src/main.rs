mod bench;
mod daemon;
mod gpu_helper;
#[cfg(windows)]
mod own_console;
mod record;
mod setup;
mod ui;

use clap::{Parser, Subcommand};

use crate::setup::{install, repair, uninstall};

/// What `status` is short for on this system.
#[cfg(windows)]
const STATUS: [&str; 3] = ["mic-settings", "install", "--status"];
#[cfg(not(windows))]
const STATUS: [&str; 3] = ["mic-settings", "daemon", "--status"];

/// Opens the window when no command is given
#[derive(Parser)]
#[command(args_conflicts_with_subcommands = true)]
struct Cli {
    /// Open the window on a made-up microphone, without touching this PC
    #[arg(long)]
    demo: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Measure the speed of the sound chain
    Bench(bench::BenchArgs),
    /// Record and label microphone samples
    Record(record::RecordArgs),
    /// Install the sound chain on the microphone (Windows, elevated)
    Install(install::InstallArgs),
    /// Remove the sound chain and restore the old settings (Windows, elevated)
    Uninstall(uninstall::UninstallArgs),
    /// Register the sound chain again after an update removed it (Windows, elevated)
    Repair(repair::RepairArgs),
    /// Offer the cleaned microphone as a PipeWire source (Linux)
    Daemon(daemon::DaemonArgs),
    /// Clean the sound on the GPU until it is switched off (Windows, started by the window)
    GpuHelper(gpu_helper::GpuHelperArgs),
    /// Say what the sound chain does right now, and change nothing
    Status,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if cli.demo {
        return ui::run(ui::Source::Demo);
    }

    run(cli.command)
}

fn run(command: Option<Command>) -> anyhow::Result<()> {
    match command {
        None => ui::run(ui::Source::ThisPc),
        Some(Command::Bench(args)) => bench::run(args),
        Some(Command::Record(args)) => record::run(args),
        Some(Command::Install(args)) => install::run(args),
        Some(Command::Uninstall(args)) => uninstall::run(args),
        Some(Command::Repair(args)) => repair::run(args),
        Some(Command::Daemon(args)) => daemon::run(args),
        Some(Command::GpuHelper(args)) => gpu_helper::run(args),
        Some(Command::Status) => run(Cli::parse_from(STATUS).command),
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_command_line_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[cfg(windows)]
    #[test]
    fn status_asks_what_is_installed() {
        let asked = Cli::try_parse_from(STATUS).unwrap().command;
        assert!(matches!(asked, Some(Command::Install(_))));
        assert!(STATUS.contains(&"--status"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn status_asks_the_daemon() {
        let asked = Cli::try_parse_from(STATUS).unwrap().command;
        assert!(matches!(asked, Some(Command::Daemon(_))));
        assert!(STATUS.contains(&"--status"));
    }

    #[test]
    fn the_demo_is_the_window_and_not_a_way_to_run_a_command() {
        let cli = Cli::try_parse_from(["mic-settings", "--demo"]).unwrap();
        assert!(cli.demo);
        assert!(cli.command.is_none());

        assert!(Cli::try_parse_from(["mic-settings", "--demo", "install"]).is_err());
    }

    #[test]
    fn every_subcommand_name_parses() {
        for name in [
            "bench",
            "record",
            "install",
            "uninstall",
            "repair",
            "daemon",
            "gpu-helper",
            "status",
        ] {
            let parsed = Cli::try_parse_from(["mic-settings", name]);
            assert!(
                parsed.is_ok_and(|cli| cli.command.is_some()),
                "{name} does not parse"
            );
        }
    }

    #[test]
    fn the_recorder_window_takes_a_folder_and_a_microphone_but_no_label() {
        let record = |rest: &[&'static str]| {
            let args = ["mic-settings", "record", "--window"].iter().chain(rest);
            Cli::try_parse_from(args)
        };

        assert!(record(&[]).is_ok());
        let taken = ["--device", "K669", "--out", "takes", "--allow-effects"];
        assert!(record(&taken).is_ok());
        for refused in [&["--label", "typing"][..], &["--minutes", "5"], &["--list"]] {
            assert!(record(refused).is_err(), "{refused:?} was taken");
        }
    }
}
