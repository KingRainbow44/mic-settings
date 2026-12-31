//! Runs the real helper process, always on files and an event of the test's own.
#![cfg(windows)]

mod answered;
mod helper_process;
mod speed;
#[path = "../../src/gpu_helper/test_folder.rs"]
mod test_folder;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use mic_settings_dsp::{ChainParams, FRAME_SAMPLES, Remover, RemoverControls};
use mic_settings_gpu::{Exchange, GpuRemover, Helper, RemoverStatus, exchange_file};
use mic_settings_model::SelectiveRemover;
use mic_settings_state::StateWriter;

use crate::answered::Answered;
use crate::helper_process::{HelperProcess, PROGRAM};
use crate::test_folder::TestFolder;

const INPUT: &[u8] = include_bytes!("../../../../crates/model/tests/golden/input.f32");
const CLICKS: &[u8] = include_bytes!("../../../../crates/gpu/tests/golden/output_clicks.f32");
const HISS: &[u8] = include_bytes!("../../../../crates/gpu/tests/golden/output_hiss.f32");
const ALL: &[u8] = include_bytes!("../../../../crates/gpu/tests/golden/output_all.f32");

const ALL_ON: RemoverControls = RemoverControls {
    remove_keyboard: true,
    remove_mouse: true,
    remove_hiss: true,
    use_gpu: true,
};

fn frames(golden: &[u8]) -> Vec<[f32; FRAME_SAMPLES]> {
    let words = golden.as_chunks::<4>().0.iter();
    let samples: Vec<f32> = words.map(|word| f32::from_le_bytes(*word)).collect();

    samples.as_chunks().0.to_vec()
}

fn open_audio(folder: &TestFolder) -> GpuRemover {
    let cpu = SelectiveRemover::built_in();

    GpuRemover::open(cpu, &folder.gpu_file(), &folder.event_name)
}

/// Plays silence at the pace of live sound until the helper is heard.
fn wait_until_active(audio: &mut GpuRemover) {
    let (status, start) = (audio.status(), Instant::now());
    while status.read() != RemoverStatus::Active {
        assert!(start.elapsed() < Duration::from_secs(60), "no answer");
        audio.process_frame(&mut [0.0; FRAME_SAMPLES], &ALL_ON);
        thread::sleep(Duration::from_millis(10));
    }
}

/// The program in a folder of its own, without anything that it loads.
struct LonelyProgram(PathBuf);

impl LonelyProgram {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("alone-{}-{number}", std::process::id());
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::hard_link(PROGRAM, folder.join("mic-settings.exe")).unwrap();

        Self(folder)
    }

    fn program(&self) -> PathBuf {
        self.0.join("mic-settings.exe")
    }
}

impl Drop for LonelyProgram {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_helper_that_nobody_wants_ends_at_once_and_without_a_word() {
    let folder = TestFolder::new();
    folder.switch_gpu(false);
    // It would fail on this one if it went any further.
    fs::remove_file(folder.gpu_file()).unwrap();

    let ending = HelperProcess::start(&folder).ending();
    assert_eq!(ending, (0, String::new()));
}

#[test]
fn a_helper_without_good_files_says_so_and_ends() {
    let folder = TestFolder::new();
    let (code, words) = HelperProcess::start(&folder).ending();
    assert_eq!(code, 4);
    assert!(words.contains("state.bin"), "{words}");

    fs::write(folder.state_file(), "broken").unwrap();
    let (code, words) = HelperProcess::start(&folder).ending();
    assert_eq!(code, 4);
    assert!(words.contains("damaged"), "{words}");

    folder.switch_gpu(true);
    fs::write(folder.gpu_file(), "broken").unwrap();
    let (code, words) = HelperProcess::start(&folder).ending();
    assert_eq!(code, 4);
    assert!(words.contains("gpu.bin"), "{words}");
}

#[test]
fn a_second_helper_leaves_the_work_to_the_first() {
    let folder = TestFolder::new();
    folder.switch_gpu(true);
    let _first = Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();

    // It has no network to load, and would trip over that if it tried before it asks for the lock.
    let lonely = LonelyProgram::new();
    let (code, words) = HelperProcess::start_program(&lonely.program(), &folder).ending();
    assert_eq!(code, 3);
    assert!(words.contains("already running"), "{words}");
}

#[test]
fn a_helper_without_arguments_finds_the_files_of_this_pc() {
    let folder = TestFolder::new();
    let state_file = folder.path.join("mic-settings").join("state.bin");
    fs::create_dir(state_file.parent().unwrap()).unwrap();
    let mut params = ChainParams { gpu_enabled: false, ..Default::default() };
    StateWriter::create(&state_file, &params).unwrap();
    let ending = HelperProcess::start_for_program_data(&folder.path).ending();
    assert_eq!(ending, (0, String::new()));

    // Another one runs, so this one ends before it touches the event with the real name.
    params.gpu_enabled = true;
    StateWriter::create(&state_file, &params).unwrap();
    let gpu_file = exchange_file(&state_file);
    Exchange::create(&gpu_file).unwrap();
    let _first = Helper::open(&gpu_file, &folder.event_name).unwrap();
    let (code, words) = HelperProcess::start_for_program_data(&folder.path).ending();
    assert_eq!(code, 3, "{words}");
}

#[test]
fn a_helper_without_its_libraries_names_the_missing_one() {
    let folder = TestFolder::new();
    folder.switch_gpu(true);
    let lonely = LonelyProgram::new();

    let (code, words) = HelperProcess::start_program(&lonely.program(), &folder).ending();
    assert_eq!(code, 5);
    let missing = lonely.0.join("DirectML.dll");
    assert!(words.contains(missing.to_str().unwrap()), "{words}");
    // Its lock is gone with it, so the next one may try.
    Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();
}

#[test]
#[ignore = "needs tools/fetch-onnxruntime.ps1 and a GPU"]
fn the_sound_gets_the_golden_output_from_the_real_helper() {
    let folder = TestFolder::new();
    folder.switch_gpu(true);
    let mut audio = open_audio(&folder);
    assert_eq!(audio.latency_samples(), 960);
    let helper = HelperProcess::start(&folder);
    wait_until_active(&mut audio);
    let answered = Answered::open(&folder.gpu_file());

    for (switches, [remove_keyboard, remove_mouse, remove_hiss], golden) in [
        ("clicks", [true, true, false], CLICKS),
        ("hiss", [false, false, true], HISS),
        ("all", [true, true, true], ALL),
    ] {
        let controls = RemoverControls {
            remove_keyboard,
            remove_mouse,
            remove_hiss,
            use_gpu: true,
        };
        let golden = frames(golden);
        let mut largest = 0.0_f32;
        audio.reset();
        for (index, input) in frames(INPUT).iter().enumerate() {
            let mut heard = *input;
            audio.process_frame(&mut heard, &controls);
            if index == 0 {
                // It gets no answer, so nothing tells us when the helper is done with it.
                thread::sleep(Duration::from_millis(200));
                continue;
            }
            assert!(answered.wait_for(answered.newest_request(), Duration::from_secs(60)));

            // The first answer is still faded in. The golden output itself is late by 480 samples.
            if index > 2 {
                let gaps = heard.iter().zip(&golden[index - 1]);
                let gaps = gaps.map(|(one, other)| (one - other).abs());
                largest = gaps.fold(largest, f32::max);
            }
        }
        println!("{switches}: off by {largest:.1e} at most");
        assert!(largest <= 1.0e-4);
    }

    folder.switch_gpu(false);
    assert_eq!(helper.ending(), (0, String::new()));
}

#[test]
#[ignore = "needs tools/fetch-onnxruntime.ps1 and a GPU"]
fn a_helper_that_starts_or_skips_while_somebody_talks_leaves_no_hole() {
    const HELPER_STARTS_AT: usize = 250;
    /// Too fast for the helper, which then only takes the last of them.
    const IN_A_RUSH: std::ops::Range<usize> = 300..302;
    /// The ear forgives a short dip, but not the end of a frame that is gone.
    const END: std::ops::Range<usize> = 360..FRAME_SAMPLES;

    let folder = TestFolder::new();
    folder.switch_gpu(true);
    let mut audio = open_audio(&folder);
    let status = audio.status();
    let (mut cpu_alone, mut held) = (SelectiveRemover::built_in(), [0.0; FRAME_SAMPLES]);
    let from_gpu = frames(ALL);
    let mut helper = None;
    let level = |frame: &[f32; FRAME_SAMPLES]| {
        let squares = frame[END].iter().map(|sample| sample * sample);
        (squares.sum::<f32>() / END.len() as f32).sqrt()
    };
    for (index, input) in frames(INPUT).iter().enumerate().take(310).skip(200) {
        let (mut heard, from_cpu) = (*input, held);
        audio.process_frame(&mut heard, &ALL_ON);
        held = *input;
        cpu_alone.process_frame(&mut held, &ALL_ON);

        // Either network may remove a sound, a hole is what neither of them made of this frame.
        let gaps = [&from_cpu, &from_gpu[index - 1]].map(|made| {
            let gap = level(&std::array::from_fn(|n| heard[n] - made[n]));
            (gap, level(made))
        });
        assert!(
            gaps.iter().any(|(gap, made)| *gap < 0.5 * made + 1.0e-3),
            "frame {index} ends at {:.4}, (gap, level) of the CPU and the GPU: {gaps:.4?}",
            level(&heard)
        );

        if index == HELPER_STARTS_AT {
            helper = Some(HelperProcess::start(&folder));
            thread::sleep(Duration::from_secs(5));
        } else if helper.is_some() && !IN_A_RUSH.contains(&index) {
            thread::sleep(Duration::from_millis(60));
        }
    }
    assert_eq!(status.read(), RemoverStatus::Active);
}
