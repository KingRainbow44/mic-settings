//! The process that cleans frames on the GPU. Its end is what frees the GPU.

#[cfg(windows)]
mod failure;
#[cfg(windows)]
mod frames;
#[cfg(windows)]
mod gpu_switch;
#[cfg(windows)]
mod network;
#[cfg(all(test, windows))]
pub(crate) mod test_folder;

use std::path::PathBuf;

use clap::Args;

#[derive(Args)]
pub struct GpuHelperArgs {
    /// Work for another state file than the one of this PC
    #[arg(long, hide = true, requires = "event")]
    state_file: Option<PathBuf>,
    /// The name of the event that tells of a frame, for that other state file
    #[arg(long, hide = true, requires = "state_file")]
    event: Option<String>,
}

#[cfg(not(windows))]
pub fn run(
    GpuHelperArgs { state_file: _state_file, event: _event }: GpuHelperArgs,
) -> anyhow::Result<()> {
    anyhow::bail!("there is no GPU tier on Linux, the CPU does the work")
}

#[cfg(windows)]
pub fn run(args: GpuHelperArgs) -> anyhow::Result<()> {
    crate::own_console::close();
    if let Err(failure) = on_windows::clean_until_switched_off(args) {
        let code = failure.exit_code();
        eprintln!(
            "mic-settings gpu-helper: {:#}",
            anyhow::Error::from(failure)
        );
        std::process::exit(code);
    }

    Ok(())
}

#[cfg(windows)]
mod on_windows {
    use std::env;
    use std::time::Instant;

    use anyhow::Context;
    use mic_settings_dsp::{FRAME_SAMPLES, RemoverControls};
    use mic_settings_gpu::{FRAME_EVENT, Helper, Request, exchange_file};
    use mic_settings_state::state_file;
    use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
    use windows::core::w;

    use super::GpuHelperArgs;
    use super::failure::Failure;
    use super::frames::{Answers, answer_until_switched_off};
    use super::gpu_switch::GpuSwitch;
    use super::network::{Device, Memory, NETWORK_FILE, Network, load_runtime};

    pub(super) fn clean_until_switched_off(args: GpuHelperArgs) -> Result<(), Failure> {
        let state_file = match args.state_file {
            Some(state_file) => state_file,
            None => state_file().map_err(|error| Failure::Files(error.into()))?,
        };
        let event_name = args.event.as_deref().unwrap_or(FRAME_EVENT);
        let mut switch = GpuSwitch::new(&state_file);
        if !switch.is_on(Instant::now()).map_err(Failure::Files)? {
            return Ok(());
        }

        // Before the slow part, so whoever wants us gone already finds our process ID.
        let mut helper = Helper::open(&exchange_file(&state_file), event_name)?;
        let mut network = start_network().map_err(Failure::NotStarted)?;
        enter_pro_audio();
        let answers = Answers::new(|request, memory| network.clean(request, memory));

        answer_until_switched_off(&mut helper, &mut switch, answers)
    }

    fn start_network() -> anyhow::Result<Network> {
        let program = env::current_exe().context("could not find our own program")?;
        let folder = program.parent().context("our program is in no folder")?;
        let runtime = load_runtime(folder)?;
        let mut network = Network::start(&runtime, &folder.join(NETWORK_FILE), Device::Gpu)?;

        // DirectML finishes its shaders with the first frame, and nobody should wait for those.
        let made_up = Request {
            number: 0,
            controls: RemoverControls {
                remove_keyboard: true,
                remove_mouse: true,
                remove_hiss: true,
                use_gpu: true,
            },
            samples: [0.0; FRAME_SAMPLES],
        };
        network.clean(&made_up, Memory::Empty)?;

        Ok(network)
    }

    /// Puts this thread before the ones of normal programs, until it ends.
    fn enter_pro_audio() {
        let mut task_index = 0;
        // SAFETY: the name is a constant and the index outlives the call.
        let entered = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) };
        if let Err(error) = entered {
            // It works without, only more answers come too late on a busy PC.
            eprintln!("mic-settings gpu-helper: no priority for sound: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Parser)]
    struct HelperCli {
        #[command(flatten)]
        args: GpuHelperArgs,
    }

    #[test]
    fn another_state_file_never_goes_with_the_real_event() {
        let parse = |words: &[&str]| HelperCli::try_parse_from(words);
        assert!(parse(&["gpu-helper"]).is_ok());
        assert!(parse(&["gpu-helper", "--state-file", "a", "--event", "b"]).is_ok());
        assert!(parse(&["gpu-helper", "--state-file", "a"]).is_err());
        assert!(parse(&["gpu-helper", "--event", "b"]).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn the_helper_is_refused_where_there_is_no_gpu_tier() {
        let error = run(GpuHelperArgs { state_file: None, event: None }).unwrap_err();
        assert!(error.to_string().contains("no GPU tier on Linux"));
    }
}
