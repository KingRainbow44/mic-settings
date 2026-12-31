use clap::Args;

// Linux only parses it, to say that this is for Windows.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Args)]
pub struct RepairArgs {
    /// Answer the window that started this, with an exit code of its own
    #[arg(long, hide = true)]
    for_window: bool,
}

#[cfg(windows)]
pub fn run(args: RepairArgs) -> anyhow::Result<()> {
    use crate::setup::ending;

    let result = mic_settings_apo::repair();
    if args.for_window {
        ending::answer_window(ending::judge_install(&result));
    }
    ending::finish("repair", result, |installed| {
        ending::describe_install(&installed)
    })
}

#[cfg(not(windows))]
pub fn run(_args: RepairArgs) -> anyhow::Result<()> {
    anyhow::bail!("repair only works on Windows")
}
