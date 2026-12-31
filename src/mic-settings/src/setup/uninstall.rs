use clap::Args;

// Linux only parses it, to say that this is for Windows.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Args)]
pub struct UninstallArgs {
    /// Answer the window that started this, with an exit code of its own
    #[arg(long, hide = true)]
    for_window: bool,
}

#[cfg(windows)]
pub fn run(args: UninstallArgs) -> anyhow::Result<()> {
    use crate::setup::ending;

    let result = mic_settings_apo::uninstall();
    if args.for_window {
        ending::answer_window(ending::judge_uninstall(&result));
    }
    ending::finish("uninstall", result, |uninstalled| {
        ending::describe_uninstall(&uninstalled)
    })
}

#[cfg(not(windows))]
pub fn run(_args: UninstallArgs) -> anyhow::Result<()> {
    anyhow::bail!("uninstall only works on Windows")
}
