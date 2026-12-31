use std::f32::consts::TAU;
use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use clap::Args;
use mic_settings_dsp::{Chain, ChainParams, FRAME_SAMPLES, SAMPLE_RATE_HZ};
use mic_settings_model::SelectiveRemover;
use mic_settings_state::{Engine, PassthroughReason, StateWriter};

/// The most a frame may cost on one core.
const COST_LIMIT: Duration = Duration::from_micros(500);
/// Emptying the cache or waiting takes far longer than the frame itself, so we time fewer of those.
const MOST_SLOW_FRAMES: usize = 2_000;
/// More than any cache we expect on a desktop.
const CACHE_FILLER_BYTES: usize = 64 << 20;
const CACHE_LINE_BYTES: usize = 64;

#[derive(Args)]
pub struct BenchArgs {
    /// How many 10 ms frames to time
    #[arg(long, default_value_t = 10_000, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
    frames: u32,
}

pub fn run(args: BenchArgs) -> anyhow::Result<()> {
    println!("{}", measure(&args)?);

    Ok(())
}

fn measure(args: &BenchArgs) -> anyhow::Result<String> {
    let folder = std::env::temp_dir().join(format!("mic-settings-bench-{}", std::process::id()));
    std::fs::create_dir_all(&folder)
        .with_context(|| format!("could not make {}", folder.display()))?;
    let result = measure_all(args, &folder.join("state.bin"));
    let is_deleted = std::fs::remove_dir_all(&folder);

    let result = result?;
    is_deleted.with_context(|| format!("could not delete {}", folder.display()))?;
    Ok(result)
}

fn measure_all(args: &BenchArgs, state_file: &Path) -> anyhow::Result<String> {
    let params = every_stage_at_work();
    let on_linux = Chain::new(Box::new(SelectiveRemover::built_in()));
    let cost = measure_with(args, state_file, on_linux, &params)?;
    let text = format!("the chain that the Linux daemon runs, with the CPU model:\n{cost}");
    #[cfg(windows)]
    let text = text + &measure_windows(args, state_file, params)?;

    Ok(text)
}

#[cfg(windows)]
fn measure_windows(
    args: &BenchArgs,
    state_file: &Path,
    params: ChainParams,
) -> anyhow::Result<String> {
    let mut text = String::new();
    for (gpu_enabled, name) in [(false, "off"), (true, "on and no helper to answer")] {
        let params = ChainParams { gpu_enabled, ..params };
        let (chain, _) = windows_chain(state_file)?;
        let cost = measure_with(args, state_file, chain, &params)?;
        text += "\n\n";
        text += &format!("the chain that the Windows effect runs, with the GPU {name}:\n{cost}");
    }
    let params = ChainParams { gpu_enabled: true, ..params };
    text +=
        "\n\nthe chain that the Windows effect runs, with the GPU on and a helper that answers:\n";
    text += &measure_with_helper(args, state_file, &params)?;

    Ok(text)
}

/// Needs a pause before each frame, the helper can't keep up with frames back to back.
#[cfg(windows)]
fn measure_with_helper(
    args: &BenchArgs,
    state_file: &Path,
    params: &ChainParams,
) -> anyhow::Result<String> {
    use std::thread;

    use mic_settings_gpu::RemoverStatus;

    const FRAME: Duration = Duration::from_millis(10);
    const LONGEST_START: Duration = Duration::from_secs(60);

    let program = std::env::current_exe().context("could not find our own program")?;
    if let Some(missing) = missing_for_the_helper(&program) {
        return Ok(format!(
            "left out, there is no {missing} beside the program"
        ));
    }

    let _writer = StateWriter::create(state_file, params)
        .context("could not make a state file for the engine")?;
    let (chain, status) = windows_chain(state_file)?;
    let mut engine = open_engine(chain, state_file)?;
    let frames = (args.frames as usize).min(MOST_SLOW_FRAMES);
    let alone = time_frames(&mut engine, frames, || thread::sleep(FRAME));

    let _helper = BenchHelper::start(&program, state_file)?;
    let start = Instant::now();
    while status.read() != RemoverStatus::Active {
        ensure!(
            start.elapsed() < LONGEST_START,
            "the GPU helper gave no answer"
        );
        time_frames(&mut engine, 1, || thread::sleep(FRAME));
    }
    let answered = time_frames(&mut engine, frames, || thread::sleep(FRAME));
    ensure!(
        status.read() == RemoverStatus::Active,
        "the GPU helper stopped answering"
    );

    Ok(format!(
        "time per 10 ms frame, a pause before each, no helper yet: {alone}\n\
         time per 10 ms frame, a pause before each, with answers: {answered}"
    ))
}

#[cfg(windows)]
fn missing_for_the_helper(program: &Path) -> Option<&'static str> {
    let files = ["onnxruntime.dll", "DirectML.dll", "gpu_net.onnx"];

    files
        .into_iter()
        .find(|name| !program.with_file_name(name).exists())
}

/// Ends with the bench, whatever happens to it.
#[cfg(windows)]
struct BenchHelper(std::process::Child);

#[cfg(windows)]
impl BenchHelper {
    fn start(program: &Path, state_file: &Path) -> anyhow::Result<Self> {
        let helper = std::process::Command::new(program)
            .arg("gpu-helper")
            .arg("--state-file")
            .arg(state_file)
            .arg("--event")
            .arg(event_name())
            .spawn()
            .context("could not start the GPU helper")?;

        Ok(Self(helper))
    }
}

#[cfg(windows)]
impl Drop for BenchHelper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(windows)]
fn event_name() -> String {
    format!(r"Global\mic-settings-bench-{}", std::process::id())
}

/// What the effect builds, with a GPU file and an event of our own.
#[cfg(windows)]
fn windows_chain(state_file: &Path) -> anyhow::Result<(Chain, mic_settings_gpu::StatusHandle)> {
    use mic_settings_gpu::{Exchange, GpuRemover, RemoverStatus, exchange_file};

    let gpu_file = exchange_file(state_file);
    Exchange::create(&gpu_file).context("could not make a GPU file for the effect")?;
    let remover = GpuRemover::open(SelectiveRemover::built_in(), &gpu_file, &event_name());
    let status = remover.status();
    ensure!(
        status.read() != RemoverStatus::NotAvailable,
        "the effect could not open its GPU file or its event"
    );

    Ok((Chain::without_queue(Box::new(remover)), status))
}

fn open_engine(chain: Chain, state_file: &Path) -> anyhow::Result<Engine> {
    let engine = Engine::open(chain, state_file);
    let reason = engine.passthrough_reason();
    ensure!(
        reason == PassthroughReason::None,
        "the engine skips the chain: {reason:?}"
    );

    Ok(engine)
}

fn measure_with(
    args: &BenchArgs,
    state_file: &Path,
    chain: Chain,
    params: &ChainParams,
) -> anyhow::Result<String> {
    let _writer = StateWriter::create(state_file, params)
        .context("could not make a state file for the engine")?;
    let mut engine = open_engine(chain, state_file)?;

    let frames = args.frames as usize;
    let cold_frames = frames.min(MOST_SLOW_FRAMES);
    let filler = vec![1_u8; CACHE_FILLER_BYTES];
    let warm = time_frames(&mut engine, frames, || {});
    let cold = time_frames(&mut engine, cold_frames, || empty_cache(&filler));

    let delay_samples = engine.latency_samples();
    let delay_ms = f64::from(delay_samples) * 1_000.0 / f64::from(SAMPLE_RATE_HZ);
    let holds = warm.high.max(cold.high) <= COST_LIMIT;

    Ok(format!(
        "time per 10 ms frame, frames back to back: {warm}\n\
         time per 10 ms frame, cache emptied before each: {cold}\n\
         limit: {} us, {}\n\
         delay: {delay_samples} samples, {delay_ms:.1} ms",
        COST_LIMIT.as_micros(),
        if holds {
            "holds for 99 % of the frames"
        } else {
            "does not hold for 99 % of the frames"
        },
    ))
}

struct FrameCost {
    frames: usize,
    median: Duration,
    /// 99 % of the frames cost this or less.
    high: Duration,
}

impl FrameCost {
    fn new(mut costs: Vec<Duration>) -> Self {
        costs.sort_unstable();
        let at = |percent: usize| costs[(costs.len() * percent).div_ceil(100) - 1];

        Self { frames: costs.len(), median: at(50), high: at(99) }
    }
}

impl std::fmt::Display for FrameCost {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        let microseconds = |cost: Duration| cost.as_secs_f64() * 1.0e6;
        write!(
            formatter,
            "median {:.1} us, 99 % {:.1} us, {} frames",
            microseconds(self.median),
            microseconds(self.high),
            self.frames
        )
    }
}

fn time_frames(engine: &mut Engine, frames: usize, mut before_each: impl FnMut()) -> FrameCost {
    let second = one_second_of_sound();
    let mut output = [0.0; FRAME_SAMPLES];
    let mut costs = Vec::with_capacity(frames);
    for input in second.chunks(FRAME_SAMPLES).cycle().take(frames) {
        before_each();
        let start = Instant::now();
        engine.process(black_box(input), &mut output);
        costs.push(start.elapsed());
        black_box(&output);
    }

    FrameCost::new(costs)
}

fn empty_cache(filler: &[u8]) {
    let lines = filler.iter().step_by(CACHE_LINE_BYTES);
    black_box(lines.map(|byte| usize::from(*byte)).sum::<usize>());
}

/// A 200 Hz buzz that swells and fades once, loud enough to wake every stage.
fn one_second_of_sound() -> Vec<f32> {
    let sample = |n: u32| {
        let second = n as f32 / SAMPLE_RATE_HZ as f32;
        let swell = (TAU * second).sin();
        let buzz: f32 = (1..=20)
            .map(|k| (TAU * 200.0 * k as f32 * second).sin() / k as f32)
            .sum();

        swell * buzz
    };

    (0..SAMPLE_RATE_HZ).map(sample).collect()
}

fn every_stage_at_work() -> ChainParams {
    let mut params = ChainParams {
        remove_hiss: true,
        eq_enabled: true,
        compressor_enabled: true,
        ..Default::default()
    };
    // The chain skips a band at 0 dB.
    params.eq.iter_mut().for_each(|band| band.gain_db = 6.0);

    params
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Parser)]
    struct BenchCli {
        #[command(flatten)]
        args: BenchArgs,
    }

    fn number_after(output: &str, label: &str) -> f64 {
        let (_, rest) = output.split_once(label).unwrap();
        rest.split_whitespace().next().unwrap().parse().unwrap()
    }

    #[test]
    fn bench_prints_both_costs_the_limit_and_the_delay_of_every_chain() {
        let cli = BenchCli::try_parse_from(["bench", "--frames", "20"]).unwrap();
        let output = measure(&cli.args).unwrap();
        println!("{output}");

        let mut chains: Vec<&str> = output.split("\n\n").collect();
        if cfg!(windows) {
            // Nothing that the helper loads is beside a test.
            let with_helper = chains.pop().unwrap();
            assert!(
                with_helper.ends_with("left out, there is no onnxruntime.dll beside the program")
            );
        }
        let names = if cfg!(windows) {
            &["Linux daemon", "the GPU off:", "the GPU on and no helper"][..]
        } else {
            &["Linux daemon"]
        };
        assert_eq!(chains.len(), names.len());
        for (chain, name) in chains.iter().zip(names) {
            assert!(chain.lines().next().unwrap().contains(name));
            for case in ["back to back: ", "before each: "] {
                let (_, line) = chain.split_once(case).unwrap();
                let median_us = number_after(line, "median ");
                let high_us = number_after(line, "99 % ");
                assert!(median_us > 0.0 && high_us >= median_us);
            }
            assert!(chain.contains("limit: 500 us"));
            assert_eq!(number_after(chain, "delay: "), 960.0);
            assert_eq!(number_after(chain, "samples, "), 20.0);
        }
    }

    #[test]
    fn the_cost_is_the_median_and_the_99th_of_a_hundred_frames() {
        let costs = (0..=100).rev().map(Duration::from_micros).collect();
        let cost = FrameCost::new(costs);
        assert_eq!(cost.median, Duration::from_micros(50));
        assert_eq!(cost.high, Duration::from_micros(99));

        let single = FrameCost::new(vec![Duration::from_micros(7)]);
        assert_eq!(single.median, single.high);
    }

    #[test]
    fn one_slow_frame_among_few_is_not_hidden() {
        for frames in [2, 3, 50, 99] {
            let mut costs = vec![Duration::from_micros(100); frames];
            costs[0] = Duration::from_micros(5_000);
            assert_eq!(
                FrameCost::new(costs).high,
                Duration::from_micros(5_000),
                "{frames} frames"
            );
        }
    }

    #[test]
    fn no_stage_is_idle_in_the_bench() {
        let params = every_stage_at_work();
        assert!(params.highpass_enabled && params.eq_enabled && params.compressor_enabled);
        assert!(params.eq.iter().all(|band| band.gain_db != 0.0));
        assert!(params.remove_keyboard && params.remove_mouse && params.remove_hiss);
        assert!(!params.bypass);
    }

    #[test]
    fn a_frame_count_that_makes_no_sense_is_refused() {
        for frames in ["0", "-1", "1000001", "many"] {
            assert!(BenchCli::try_parse_from(["bench", "--frames", frames]).is_err());
        }
        assert!(BenchCli::try_parse_from(["bench"]).is_ok());
    }
}
