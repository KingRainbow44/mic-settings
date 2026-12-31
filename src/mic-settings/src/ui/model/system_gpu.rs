use std::path::PathBuf;

use super::gpu_helper::{Called, GpuTools, HelperCall};

/// The helper of the PC that the window runs on.
#[cfg_attr(not(windows), expect(dead_code, reason = "only Windows has a helper"))]
pub struct SystemGpu {
    program: PathBuf,
    /// The file for the frames lies beside it.
    state_file: PathBuf,
    /// What the helper is started with, by us and at logon.
    #[cfg(windows)]
    arguments: String,
    #[cfg(windows)]
    run_value: String,
}

impl SystemGpu {
    pub fn new(program: PathBuf, state_file: PathBuf) -> Self {
        Self {
            program,
            state_file,
            #[cfg(windows)]
            arguments: "gpu-helper".to_owned(),
            #[cfg(windows)]
            run_value: mic_settings_gpu::RUN_VALUE.to_owned(),
        }
    }
}

#[cfg(windows)]
impl GpuTools for SystemGpu {
    fn call(&self, call: HelperCall) -> anyhow::Result<Called> {
        use mic_settings_gpu::{
            Exchange, HelperEnd, clear_run_value, end_helper, exchange_file, set_run_value,
        };

        use crate::ui::desktop_process;

        let gpu_file = exchange_file(&self.state_file);

        match call {
            HelperCall::Start => {
                // Order matters: the helper refuses to run without the file.
                Exchange::create(&gpu_file)?;
                desktop_process::start(&self.program, &self.arguments)?;
            }
            HelperCall::End => match end_helper(&gpu_file, &self.program)? {
                HelperEnd::OfAnotherCopy => return Ok(Called::AnotherCopyRuns),
                // No helper to end is just as good.
                HelperEnd::Ended | HelperEnd::NoneThere => {}
            },
            HelperCall::StartAtLogon => {
                let command = desktop_process::command_line(&self.program, &self.arguments);
                set_run_value(&self.run_value, &command)?;
            }
            HelperCall::ForgetLogon => clear_run_value(&self.run_value)?,
        }

        Ok(Called::Done)
    }
}

#[cfg(not(windows))]
impl GpuTools for SystemGpu {
    fn call(&self, _call: HelperCall) -> anyhow::Result<Called> {
        unreachable!("the switch is closed here")
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::fs::File;
    use std::path::Path;
    use std::process::Command;
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use clap::Parser as _;
    use memmap2::MmapOptions;
    use mic_settings_dsp::{FRAME_SAMPLES, Remover as _, RemoverControls};
    use mic_settings_gpu::{GpuRemover, Helper, RemoverStatus, exchange_file};
    use mic_settings_model::SelectiveRemover;
    use windows::Win32::Foundation::{HANDLE, HLOCAL, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        WaitForSingleObject,
    };
    use windows::Win32::UI::Shell::CommandLineToArgvW;
    use windows::core::{HSTRING, Owned};

    use super::*;
    use crate::gpu_helper::test_folder::TestFolder;
    use crate::ui::desktop_process::tests::is_elevated;
    use crate::ui::desktop_process::{command_line, create};
    use crate::ui::model::HelperState;
    use crate::ui::model::gpu_helper::GpuHelper;
    use crate::ui::tokens::HELPER_ENDS;
    use crate::{Cli, Command as Subcommand};

    /// Splits a line as a program that Windows starts with it does.
    fn words(line: &str) -> Vec<String> {
        let mut count = 0;
        // SAFETY: the line and the count outlive the call.
        let words = unsafe { CommandLineToArgvW(&HSTRING::from(line), &raw mut count) };
        assert!(!words.is_null());
        // SAFETY: Windows made the list for us to free, once.
        let _list = unsafe { Owned::new(HLOCAL(words.cast())) };

        (0..count as usize)
            // SAFETY: the list has this many words, and we hold it.
            .map(|index| unsafe { (*words.add(index)).to_string() }.unwrap())
            .collect()
    }

    #[test]
    fn the_window_and_a_logon_reach_the_helper_of_the_real_files() {
        let program = PathBuf::from(r"C:\a folder\mic-settings.exe");
        let gpu = SystemGpu::new(program, r"C:\state.bin".into());

        let words = words(&command_line(&gpu.program, &gpu.arguments));
        assert_eq!(words, [r"C:\a folder\mic-settings.exe", "gpu-helper"]);
        let cli = Cli::try_parse_from(words).unwrap();
        assert!(matches!(cli.command, Some(Subcommand::GpuHelper(_))));
    }

    /// What the Run value holds, or nothing without one.
    fn run_value(name: &str) -> Option<String> {
        let listed = Command::new("reg.exe")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                name,
            ])
            .output()
            .unwrap();
        let text = String::from_utf8(listed.stdout).unwrap();

        Some(text.split_once("REG_SZ")?.1.trim().to_owned())
    }

    /// The helper that has the file now.
    fn running_helper(gpu_file: &Path) -> Option<Owned<HANDLE>> {
        // Keep in sync with 'Layout' in crates/gpu/src/exchange.rs.
        const PROCESS_ID_AT: usize = 12;

        // The helper has the file locked, and that shuts out everything but a mapping.
        let map = MmapOptions::new().map_raw_read_only(&File::open(gpu_file).unwrap());
        // SAFETY: the file is longer than this, and the place is aligned for the number.
        let id = unsafe {
            map.unwrap()
                .as_ptr()
                .add(PROCESS_ID_AT)
                .cast::<u32>()
                .read()
        };
        let rights = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        // SAFETY: takes no pointer.
        let process = unsafe { OpenProcess(rights, false, id) }.ok()?;

        // SAFETY: the call succeeded, so the handle is ours to close.
        Some(unsafe { Owned::new(process) })
    }

    fn is_gone_within(process: &HANDLE, timeout: Duration) -> bool {
        // SAFETY: the handle is open, and it may be waited for.
        unsafe { WaitForSingleObject(*process, timeout.as_millis() as u32) == WAIT_OBJECT_0 }
    }

    /// Leaves nothing behind when an assert fails in the middle.
    struct CleanUp(Arc<SystemGpu>);

    impl Drop for CleanUp {
        fn drop(&mut self) {
            let _ = self.0.call(HelperCall::ForgetLogon);
            let _ = self.0.call(HelperCall::End);
        }
    }

    #[test]
    #[ignore = "needs tools/fetch-onnxruntime.ps1, a GPU and the desktop of a signed-in user"]
    fn the_switch_of_the_window_starts_the_real_helper_and_frees_the_gpu() {
        const FRAME: Duration = Duration::from_millis(10);
        const ALREADY_RUNNING: u32 = 3;

        let folder = TestFolder::new();
        std::fs::remove_file(folder.gpu_file()).unwrap();
        folder.switch_gpu(true);
        let tests = std::env::current_exe().unwrap();
        let build = tests.ancestors().find(|folder| folder.ends_with("build"));
        let program = build.unwrap().with_file_name("mic-settings.exe");
        let state_file = folder.state_file();
        let tools = Arc::new(SystemGpu {
            arguments: format!(
                r#"gpu-helper --state-file "{}" --event {}"#,
                state_file.display(),
                folder.event_name
            ),
            run_value: folder.event_name.replace(r"Global\", ""),
            program,
            state_file,
        });
        let _clean_up = CleanUp(tools.clone());
        let mut window = GpuHelper::new(tools.clone(), Instant::now());
        let run_errands = |window: &mut GpuHelper| {
            while let Some(job) = window.take_job(Instant::now()) {
                window.answered(job.run());
            }
        };

        let started_at = Instant::now();
        window.follow(true, started_at);
        run_errands(&mut window);
        assert_eq!(window.state(), HelperState::Obeys);
        let command = command_line(&tools.program, &tools.arguments);
        assert_eq!(run_value(&tools.run_value), Some(command));

        let gpu_file = exchange_file(&tools.state_file);
        let cpu = SelectiveRemover::built_in();
        let mut audio = GpuRemover::open(cpu, &gpu_file, &folder.event_name);
        let status = audio.status();
        let mut play = || {
            let controls = RemoverControls {
                remove_keyboard: true,
                remove_mouse: true,
                remove_hiss: false,
                use_gpu: true,
            };
            audio.process_frame(&mut [0.1; FRAME_SAMPLES], &controls);
            thread::sleep(FRAME);
            status.read()
        };
        while play() != RemoverStatus::Active {
            assert!(started_at.elapsed() < Duration::from_secs(60), "no answer");
        }
        println!("first answer heard after {:?}", started_at.elapsed());
        let helper = running_helper(&gpu_file).unwrap();
        assert!(!is_elevated(&helper));

        let second_started_at = Instant::now();
        let second = create(&tools.program, &tools.arguments).unwrap();
        assert!(is_gone_within(&second, Duration::from_secs(10)));
        println!(
            "the second one was gone after {:?}",
            second_started_at.elapsed()
        );
        let mut code = 0;
        // SAFETY: the handle is open, and the number outlives the call.
        unsafe { GetExitCodeProcess(*second, &raw mut code) }.unwrap();
        assert_eq!(code, ALREADY_RUNNING);
        let active = (0..300).filter(|_| play() == RemoverStatus::Active).count();
        println!("active after {active} of 300 frames");
        assert_eq!(active, 300);

        let switched_at = Instant::now();
        folder.switch_gpu(false);
        window.follow(false, switched_at);
        run_errands(&mut window);
        assert_eq!(run_value(&tools.run_value), None);
        assert!(is_gone_within(&helper, HELPER_ENDS));
        println!("helper gone after {:?}", switched_at.elapsed());

        thread::sleep(HELPER_ENDS.saturating_sub(switched_at.elapsed()));
        run_errands(&mut window);
        assert_eq!(window.state(), HelperState::Obeys);
        assert_eq!(window.due_at(), None);
        Helper::open(&gpu_file, &folder.event_name).unwrap();
    }
}
