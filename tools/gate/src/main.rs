use std::env;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::SystemTime;

const SOURCE_FOLDERS: [&str; 3] = ["crates", "src", "tools"];
const STEPS: [&[&str]; 4] = [
    &["fmt", "--all", "--check"],
    &[
        "clippy",
        "--workspace",
        "--all-targets",
        "-j",
        "4",
        "--",
        "-D",
        "warnings",
    ],
    &["test", "--workspace", "-j", "4"],
    &["deny", "--workspace", "check"],
];

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let gate = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => run_steps,
        ["--wsl"] => run_in_wsl,
        _ => {
            eprintln!("usage: mic-settings-gate [--wsl]");
            return ExitCode::FAILURE;
        }
    };

    match run(gate) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("gate: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(gate: fn(&Path) -> io::Result<bool>) -> io::Result<bool> {
    let manifest_folder = env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let root = repository_root(manifest_folder.as_deref())?;
    println!("gate: testing {}", root.display());
    let _lock = hold_lock()?;

    gate(&root)
}

fn hold_lock() -> io::Result<File> {
    let lock = File::create(env::temp_dir().join("mic-settings-gate.lock"))?;
    if lock.try_lock().is_err() {
        println!("gate: waiting for another gate to finish");
        lock.lock()?;
    }

    Ok(lock)
}

fn run_steps(root: &Path) -> io::Result<bool> {
    let mut passed = true;
    let mut report = Vec::new();
    for step in STEPS {
        let name = step.join(" ");
        if !passed {
            report.push(format!("gate: not run: cargo {name}"));
            continue;
        }

        for folder in SOURCE_FOLDERS {
            mark_sources_changed(&root.join(folder), SystemTime::now())?;
        }

        println!("gate: cargo {name}");
        passed = step_command(root, step).status()?.success();
        let outcome = if passed { "passed" } else { "failed" };
        report.push(format!("gate: {outcome}: cargo {name}"));
    }

    println!("{}", report.join("\n"));
    Ok(passed)
}

fn step_command(root: &Path, step: &[&str]) -> Command {
    let mut command = Command::new("cargo");
    // Set by whoever started us, maybe from a folder that pins another toolchain.
    command.env_remove("RUSTUP_TOOLCHAIN");
    command.args(step).current_dir(root);

    command
}

/// Mirrors the working tree into WSL and runs this same gate there.
fn run_in_wsl(root: &Path) -> io::Result<bool> {
    let status = Command::new("wsl")
        .args(["-d", "Ubuntu-22.04", "--exec"])
        .args(["bash", "-l", "tools/gate/wsl.sh"])
        .current_dir(root)
        .status()?;

    Ok(status.success())
}

/// Asks at run time, because a path built in goes stale when a checkout is moved.
fn repository_root(manifest_folder: Option<&Path>) -> io::Result<PathBuf> {
    manifest_folder
        .and_then(|folder| folder.ancestors().nth(2))
        .filter(|root| root.is_absolute())
        .map(Path::to_owned)
        .ok_or_else(|| io::Error::other("start the gate with cargo run"))
}

/// All worktrees share one build in WSL, and cargo keeps it when our files are older.
fn mark_sources_changed(folder: &Path, now: SystemTime) -> io::Result<()> {
    for entry in folder.read_dir()? {
        let path = entry?.path();
        if path.is_dir() {
            mark_sources_changed(&path, now)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            File::options().write(true).open(path)?.set_modified(now)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_root_is_the_one_cargo_names_at_run_time() {
        let other_checkout = env::temp_dir().join("other-checkout");
        let manifest_folder = other_checkout.join("tools").join("gate");

        assert_eq!(
            repository_root(Some(&manifest_folder)).unwrap(),
            other_checkout
        );
    }

    #[test]
    fn without_a_root_from_cargo_there_is_no_gate() {
        assert!(repository_root(None).is_err());
        assert!(repository_root(Some(Path::new("gate"))).is_err());
    }

    #[test]
    fn every_step_uses_the_toolchain_that_the_root_pins() {
        let root = env::temp_dir();
        let command = step_command(&root, STEPS[0]);

        assert_eq!(command.get_program(), "cargo");
        assert_eq!(command.get_current_dir(), Some(root.as_path()));
        assert!(
            command
                .get_envs()
                .any(|variable| variable == ("RUSTUP_TOOLCHAIN".as_ref(), None))
        );
    }

    #[test]
    fn every_source_file_looks_newer_than_the_build_of_another_worktree() {
        let folder = env::temp_dir().join(format!("mic-settings-gate-{}", std::process::id()));
        let nested = folder.join("dsp").join("src");
        std::fs::create_dir_all(&nested).unwrap();
        let old = SystemTime::now() - Duration::from_secs(3_600);
        let files = [folder.join("main.rs"), nested.join("lib.rs")];
        for file in &files {
            File::create(file).unwrap().set_modified(old).unwrap();
        }

        let build_time = SystemTime::now() - Duration::from_secs(60);
        mark_sources_changed(&folder, SystemTime::now()).unwrap();
        let modified = files.map(|file| file.metadata().unwrap().modified().unwrap());
        std::fs::remove_dir_all(&folder).unwrap();

        assert!(modified.iter().all(|modified| *modified > build_time));
    }
}
