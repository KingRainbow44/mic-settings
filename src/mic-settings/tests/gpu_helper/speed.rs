//! Measurements for a release build on a PC with a GPU. Run them one at a time.

use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use mic_settings_dsp::Remover;
use mic_settings_gpu::GpuRemover;
use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::System::Threading::{
    AvSetMmThreadCharacteristicsW, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW,
    GetProcessTimes, GetSystemTimes, INFINITE, SetWaitableTimer, TIMER_ALL_ACCESS,
    WaitForSingleObject,
};
use windows::core::w;

use crate::answered::Answered;
use crate::helper_process::{HelperProcess, PROGRAM};
use crate::test_folder::TestFolder;
use crate::{ALL_ON, INPUT, frames, open_audio};

const FRAME: Duration = Duration::from_millis(10);
/// How long to play, for a shorter try.
const SECONDS_VARIABLE: &str = "MIC_SETTINGS_TEST_SECONDS";
const ROUNDS: usize = 10;

/// Wakes a thread at a given time, much closer than a sleep.
struct Timer {
    handle: HANDLE,
    _owner: OwnedHandle,
}

impl Timer {
    fn new() -> Self {
        let kind = CREATE_WAITABLE_TIMER_HIGH_RESOLUTION;
        // SAFETY: takes no pointer.
        let timer = unsafe { CreateWaitableTimerExW(None, None, kind, TIMER_ALL_ACCESS.0) };
        let handle = timer.unwrap();
        // SAFETY: the call succeeded, so the handle is ours to close.
        let owner = unsafe { OwnedHandle::from_raw_handle(handle.0) };

        Self { handle, _owner: owner }
    }

    fn wait_until(&self, due: Instant) {
        let left = due.saturating_duration_since(Instant::now());
        // A negative time counts from now, in steps of 100 ns.
        let relative = -((left.as_nanos() / 100) as i64);
        if relative == 0 {
            return;
        }
        // SAFETY: the handle is open and the time outlives the call.
        unsafe { SetWaitableTimer(self.handle, &relative, 0, None, None, false) }.unwrap();
        // SAFETY: the handle is open.
        unsafe { WaitForSingleObject(self.handle, INFINITE) };
    }
}

/// A frame that went out, and when.
type Sent = (u64, Instant);

#[derive(Default)]
struct Played {
    /// For every frame but the last: was its answer there when the next one came?
    in_time: Vec<bool>,
}

impl Played {
    fn misses(&self) -> usize {
        self.in_time.iter().filter(|in_time| !**in_time).count()
    }

    fn longest_run_of_misses(&self) -> usize {
        let runs = self.in_time.split(|in_time| *in_time);
        runs.map(<[bool]>::len).max().unwrap_or(0)
    }
}

/// The audio engine's part: one frame every 10 ms, and it never waits for the helper.
fn play(
    audio: &mut GpuRemover,
    answered: &Answered,
    is_over: impl Fn(usize) -> bool,
    sent: Option<&Sender<Sent>>,
) -> Played {
    let mut task_index = 0;
    // SAFETY: the name is a constant and the index outlives the call.
    unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) }.unwrap();
    let timer = Timer::new();
    let input = frames(INPUT);
    let mut played = Played::default();
    let mut last_sent = None;
    let start = Instant::now();
    for index in 0.. {
        timer.wait_until(start + FRAME * index as u32);
        if let Some(number) = last_sent {
            played.in_time.push(answered.has_answer_to(number));
        }
        if is_over(index) {
            break;
        }

        let mut frame = input[index % input.len()];
        let now = Instant::now();
        audio.process_frame(&mut frame, &ALL_ON);
        let number = answered.newest_request();
        last_sent = Some(number);
        if let Some(sent) = sent {
            sent.send((number, now)).unwrap();
        }
    }

    played
}

/// Spins while an answer is on its way, so it sees the answer within microseconds.
fn time_round_trips(answered: &Answered, sent: &Receiver<Sent>) -> (Vec<Duration>, usize) {
    const SLOTS: usize = 4;
    let (mut round_trips, mut never) = (Vec::new(), 0);
    let mut waiting: Vec<Sent> = Vec::new();
    loop {
        if waiting.is_empty() {
            let Ok(next) = sent.recv() else {
                return (round_trips, never);
            };
            waiting.push(next);
        }
        waiting.extend(sent.try_iter());
        waiting.retain(|(number, sent_at)| {
            let is_there = answered.has_answer_to(*number);
            if is_there {
                round_trips.push(sent_at.elapsed());
            }

            !is_there
        });
        // The helper only takes the newest frame, and the slot of an old one is used again.
        while waiting.len() >= SLOTS
            || waiting
                .first()
                .is_some_and(|old| old.1.elapsed() > 4 * FRAME)
        {
            waiting.remove(0);
            never += 1;
        }
        std::hint::spin_loop();
    }
}

fn describe(mut times: Vec<Duration>) -> String {
    times.sort_unstable();
    let at = |per_mille: usize| {
        let index = (times.len() * per_mille).div_ceil(1_000) - 1;
        times[index].as_secs_f64() * 1.0e3
    };
    let (median, slowest, count) = (at(500), at(1_000), times.len());
    // The rare ones only mean something when there are many.
    let rare = if count < 1_000 {
        String::new()
    } else {
        format!("99 % {:.2} ms, 99.9 % {:.2} ms, ", at(990), at(999))
    };

    format!("median {median:.2} ms, {rare}slowest {slowest:.2} ms, n {count}")
}

fn duration(time: FILETIME) -> Duration {
    let steps = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);

    Duration::from_nanos(100 * steps)
}

fn processor_time(helper: &HelperProcess) -> Duration {
    let [mut created, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
    let handle = helper.handle();
    // SAFETY: the handle is open and the places outlive the call.
    unsafe { GetProcessTimes(handle, &mut created, &mut ended, &mut kernel, &mut user) }.unwrap();

    duration(kernel) + duration(user)
}

/// Idle and whole processor time of the PC.
fn pc_times() -> (Duration, Duration) {
    let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
    // SAFETY: the places outlive the call.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.unwrap();

    (duration(idle), duration(kernel) + duration(user))
}

/// Runs `body`, and says how busy the helper and the PC were meanwhile.
fn with_load<T>(helper: &HelperProcess, body: impl FnOnce() -> T) -> T {
    let (start, helper_before, pc_before) = (Instant::now(), processor_time(helper), pc_times());
    let result = body();
    let helper_share = (processor_time(helper) - helper_before).div_duration_f64(start.elapsed());
    let (idle, whole) = pc_times();
    let idle_share = (idle - pc_before.0).div_duration_f64(whole - pc_before.1);
    println!(
        "  helper: {:.2} % of one core. The PC: {:.0} % busy",
        100.0 * helper_share,
        100.0 * (1.0 - idle_share)
    );

    result
}

fn output(program: &str, arguments: &[&str]) -> String {
    let output = Command::new(program).args(arguments).output().unwrap();

    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn gpu(fields: &str) -> String {
    let query = format!("--query-gpu={fields}");
    output("nvidia-smi", &[&query, "--format=csv,noheader"])
}

fn gpu_memory_mib() -> i64 {
    let query = ["--query-gpu=memory.used", "--format=csv,noheader,nounits"];
    output("nvidia-smi", &query).parse().unwrap()
}

fn helper_memory(helper: &HelperProcess) -> String {
    let question = format!(
        "$p = Get-Process -Id {}; '{{0:N0}} MB private, {{1:N0}} MB working set, {{2}} threads' -f \
         ($p.PrivateMemorySize64 / 1MB), ($p.WorkingSet64 / 1MB), $p.Threads.Count",
        helper.0.id()
    );
    output("pwsh", &["-NoProfile", "-Command", &question])
}

/// Plays until `body` is done, or fails.
fn while_playing<T>(audio: &mut GpuRemover, answered: &Answered, body: impl FnOnce() -> T) -> T {
    let (done, is_done) = channel::<()>();
    thread::scope(|scope| {
        let is_over = move |_| is_done.try_recv() == Err(TryRecvError::Disconnected);
        scope.spawn(move || play(audio, answered, is_over, None));
        // It goes away with us, and that is what the player waits for.
        let _done = done;

        body()
    })
}

/// Waits for an answer to a frame that comes from now on.
fn wait_for_first_answer(answered: &Answered) {
    let next = answered.newest_request() + 1;
    assert!(answered.wait_for(next, Duration::from_secs(60)));
}

#[test]
#[ignore = "measures a release build on the GPU for ten minutes"]
fn how_the_trade_goes_at_the_pace_of_live_sound() {
    let seconds = env::var(SECONDS_VARIABLE).map_or(300, |seconds| seconds.parse().unwrap());
    let folder = TestFolder::new();
    folder.switch_gpu(true);
    let mut audio = open_audio(&folder);
    let gpu_before_mib = gpu_memory_mib();
    let helper = HelperProcess::start(&folder);
    let answered = Answered::open(&folder.gpu_file());
    while_playing(&mut audio, &answered, || {
        wait_for_first_answer(&answered);
        thread::sleep(Duration::from_secs(5));
    });

    for is_watched in [false, true] {
        let (sent, received) = channel();
        println!("{seconds} s, an answer watched by a spinning thread: {is_watched}");
        let (played, round_trips) = with_load(&helper, || {
            thread::scope(|scope| {
                let answered = &answered;
                let watcher = scope.spawn(move || time_round_trips(answered, &received));
                let audio = &mut audio;
                let player = scope.spawn(move || {
                    let sent = is_watched.then_some(&sent);
                    play(audio, answered, |index| index == 100 * seconds, sent)
                });

                (player.join().unwrap(), watcher.join().unwrap())
            })
        });
        let (all, misses) = (played.in_time.len(), played.misses());
        println!(
            "  {all} frames, {misses} not answered in time ({:.3} %), at most {} in a row",
            100.0 * misses as f64 / all as f64,
            played.longest_run_of_misses()
        );
        if is_watched {
            let (round_trips, never) = round_trips;
            println!("  round trip: {}, never: {never}", describe(round_trips));
        }
    }

    while_playing(&mut audio, &answered, || {
        println!("at work: {}", helper_memory(&helper));
        println!(
            "  GPU: {}",
            gpu("pstate,clocks.sm,utilization.gpu,power.draw")
        );
        println!(
            "  GPU memory: {} MiB more than before",
            gpu_memory_mib() - gpu_before_mib
        );
    });
    println!("30 s without a frame:");
    with_load(&helper, || thread::sleep(Duration::from_secs(30)));
    println!("  {}", helper_memory(&helper));
    println!(
        "  GPU: {}",
        gpu("pstate,clocks.sm,utilization.gpu,power.draw")
    );
}

/// The four files of the helper in a new folder, as a package brings them.
fn unpack(folder: &TestFolder) -> PathBuf {
    let source = Path::new(PROGRAM).parent().unwrap();
    for name in [
        "mic-settings.exe",
        "gpu_net.onnx",
        "onnxruntime.dll",
        "DirectML.dll",
    ] {
        fs::copy(source.join(name), folder.path.join(name)).unwrap();
    }

    folder.path.join("mic-settings.exe")
}

#[test]
#[ignore = "measures a release build on the GPU"]
fn how_long_the_helper_takes_to_start_and_to_be_gone() {
    let folder = TestFolder::new();
    let program = unpack(&folder);
    let mut audio = open_audio(&folder);
    let answered = Answered::open(&folder.gpu_file());
    for is_killed in [false, true] {
        let (mut starts, mut ends, mut frees) = (Vec::new(), Vec::new(), Vec::new());
        println!("ended by TerminateProcess: {is_killed}");
        for round in 0..ROUNDS {
            folder.switch_gpu(true);
            let before_mib = gpu_memory_mib();
            while_playing(&mut audio, &answered, || {
                let start = Instant::now();
                let mut helper = HelperProcess::start_program(&program, &folder);
                wait_for_first_answer(&answered);
                let first_answer = start.elapsed();
                thread::sleep(Duration::from_secs(1));
                let at_work_mib = gpu_memory_mib();

                let start = Instant::now();
                if is_killed {
                    helper.0.kill().unwrap();
                } else {
                    folder.switch_gpu(false);
                }
                assert!(helper.is_gone_within(60_000));
                let gone = start.elapsed();
                // One look takes a while by itself, so this is an upper bound.
                while gpu_memory_mib() > before_mib + (at_work_mib - before_mib) / 4 {}
                let free = start.elapsed();
                println!(
                    "  {round}: first answer {:.0} ms, gone {gone:.0?}, GPU memory \
                     {before_mib} -> {at_work_mib} -> {} MiB, seen after {free:.0?}, {:?}",
                    first_answer.as_secs_f64() * 1.0e3,
                    gpu_memory_mib(),
                    helper.0.wait().unwrap().code()
                );
                if round > 0 || is_killed {
                    starts.push(first_answer);
                }
                ends.push(gone);
                frees.push(free);
            });
        }
        println!(
            "  first answer, without the very first: {}",
            describe(starts)
        );
        println!("  gone: {}", describe(ends));
        println!("  GPU memory seen free: {}", describe(frees));
    }
}
