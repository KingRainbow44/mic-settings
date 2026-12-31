//! Installs the real thing on a real microphone. Run it by hand: it cuts the sound of the whole PC.

use std::path::PathBuf;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

use mic_settings_apo::{Installation, status};
use mic_settings_devices::{CaptureMode, CaptureStream, DeviceId};
use mic_settings_dsp::ChainParams;
use mic_settings_state::{HostSnapshot, HostStatus, StateWriter, state_file};

/// The microphone's ID, so nobody runs this on the wrong one.
const MICROPHONE_VARIABLE: &str = "MIC_SETTINGS_TEST_MICROPHONE";
/// The release program with the DLL beside it.
const PROGRAM_VARIABLE: &str = "MIC_SETTINGS_TEST_PROGRAM";
const SOAK: Duration = Duration::from_secs(600);
const BLOCK_SAMPLES: usize = 480;
const ROUNDS: usize = 20;

fn microphone() -> String {
    std::env::var(MICROPHONE_VARIABLE).expect(MICROPHONE_VARIABLE)
}

fn program(arguments: &[&str]) -> Option<i32> {
    let path = PathBuf::from(std::env::var_os(PROGRAM_VARIABLE).expect(PROGRAM_VARIABLE));
    let start = Instant::now();
    let output = Command::new(path).args(arguments).output().unwrap();
    println!(
        "{arguments:?}: {:?} after {:.1} s\n{}{}",
        output.status.code(),
        start.elapsed().as_secs_f64(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    output.status.code()
}

/// Takes the chain off again, however the test ends.
struct Uninstall;

impl Drop for Uninstall {
    fn drop(&mut self) {
        program(&["uninstall"]);
    }
}

/// Puts the settings from before the test back, however it ends.
struct OldSettings(ChainParams);

impl OldSettings {
    /// After the install, because only then the state file is there for sure.
    fn read() -> Self {
        Self(open_state().read_params().unwrap())
    }
}

impl Drop for OldSettings {
    fn drop(&mut self) {
        // The test may have deleted the file, and a panic in here would skip the uninstall.
        let path = state_file().unwrap_or_default();
        if let Err(error) = StateWriter::create(&path, &self.0) {
            eprintln!("could not put the old settings back: {error:?}");
        }
    }
}

/// Ends the second program, or it could still write after the old settings are back.
struct Writer(Child);

impl Drop for Writer {
    fn drop(&mut self) {
        if let Err(error) = self.0.kill().and_then(|()| self.0.wait()) {
            eprintln!("could not end the second program: {error}");
        }
    }
}

struct Listener(CaptureStream);

impl Listener {
    fn new(mode: CaptureMode) -> Self {
        let device = DeviceId::new(microphone());
        let mut listener = Self(CaptureStream::start(&device, mode).unwrap());
        // The first moments of a stream fade in.
        listener.skip(100);

        listener
    }

    fn block(&mut self) -> [f32; BLOCK_SAMPLES] {
        let mut block = [0.0; BLOCK_SAMPLES];
        let mut filled = 0;
        let start = Instant::now();
        while filled < block.len() {
            filled += self.0.read(&mut block[filled..]);
            assert!(start.elapsed() < Duration::from_secs(5), "no sound");
            thread::sleep(Duration::from_millis(1));
        }

        block
    }

    fn skip(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.block();
        }
    }

    /// Throws away what waited in the queue, so the next block is a new one.
    fn catch_up(&mut self) {
        let mut waiting = [0.0; 4096];
        while self.0.read(&mut waiting) > 0 {}
    }

    /// The median over two seconds, so a click in the room doesn't count.
    fn level_db(&mut self) -> f64 {
        self.catch_up();
        self.skip(20);
        median((0..200).map(|_| rms_db(&self.block())).collect())
    }

    /// The sound that arrives here against what the chain says went in. The room is in both.
    fn heard_over_input_db(&mut self) -> f64 {
        let state = open_state();
        self.catch_up();
        self.skip(20);
        let levels = (0..200).map(|_| {
            let heard_db = rms_db(&self.block());
            (heard_db, rms_db(&[state.read_report().meters.input_rms]))
        });
        let (heard, input): (Vec<_>, Vec<_>) = levels.unzip();

        median(heard) - median(input)
    }

    /// How much of the sound lies below about 60 Hz. The loudness of the room doesn't matter.
    fn rumble_db(&mut self) -> f64 {
        const SMOOTHING: f32 = 0.0078;
        self.catch_up();
        self.skip(20);
        let (mut first, mut second) = (0.0, 0.0);
        let shares = (0..200).map(|_| {
            let block = self.block();
            let low = block.map(|sample| {
                first += SMOOTHING * (sample - first);
                second += SMOOTHING * (first - second);
                second
            });
            let mut rest = block;
            for (sample, low) in rest.iter_mut().zip(low) {
                *sample -= low;
            }
            rms_db(&low) - rms_db(&rest)
        });

        median(shares.collect())
    }

    /// The median of a few rounds, as the room itself gets louder and quieter.
    fn change_db(
        &mut self,
        writer: &mut StateWriter,
        [from, to]: [ChainParams; 2],
        measure: fn(&mut Self) -> f64,
    ) -> f64 {
        let changes = (0..5).map(|_| {
            writer.write_params(&from).unwrap();
            let before = measure(self);
            writer.write_params(&to).unwrap();
            measure(self) - before
        });

        median(changes.collect())
    }

    /// From the write until the first block at the new level is in our hands.
    fn time_to(&mut self, writer: &mut StateWriter, gain: ChainParams, middle_db: f64) -> f64 {
        let goes_up = gain.output_gain_db == 0.0;
        self.catch_up();
        self.block();
        let start = Instant::now();
        writer.write_params(&gain).unwrap();

        let mut arrival = None;
        let mut blocks = 0;
        // One loud block may be a noise in the room, three are the new gain.
        while blocks < 3 {
            assert!(start.elapsed() < Duration::from_secs(2), "never arrived");
            let is_new = (rms_db(&self.block()) > middle_db) == goes_up;
            let now_ms = start.elapsed().as_secs_f64() * 1000.0;
            blocks = if is_new { blocks + 1 } else { 0 };
            arrival = if is_new {
                arrival.or(Some(now_ms))
            } else {
                None
            };
        }

        arrival.unwrap()
    }
}

fn rms_db(samples: &[f32]) -> f64 {
    let sum: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample).powi(2))
        .sum();
    10.0 * (sum / samples.len() as f64).max(1e-20).log10()
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn open_state() -> StateWriter {
    StateWriter::open(&state_file().unwrap()).unwrap()
}

/// No model, no filter and no limiter in the way, so only the gain changes the sound.
fn plain() -> ChainParams {
    ChainParams {
        remove_keyboard: false,
        remove_mouse: false,
        highpass_enabled: false,
        ..Default::default()
    }
}

fn with_gain(output_gain_db: f32) -> ChainParams {
    ChainParams { output_gain_db, ..plain() }
}

fn assert_near(what: &str, value: f64, wanted: f64) {
    println!("{what}: {value:.2} dB, expected {wanted:.2} dB");
    assert!((value - wanted).abs() < 2.5, "{what}");
}

fn is_installed() -> bool {
    matches!(status().unwrap().installation, Installation::Installed(_))
}

#[test]
#[ignore = "installs on a real microphone and restarts the audio services, needs elevation"]
fn the_installed_chain_follows_its_settings_also_without_the_window_or_the_state_file() {
    let _uninstall = Uninstall;
    assert_eq!(program(&["install", &microphone()]), Some(0));
    let _old_settings = OldSettings::read();
    assert!(is_installed());

    every_setting_reaches_the_sound();
    settings_outlive_the_program_that_wrote_them();
    a_deleted_state_file_gives_the_plain_microphone();
}

#[test]
#[ignore = "installs on a real microphone and restarts the audio services, needs elevation"]
fn wiped_values_come_back_and_ten_minutes_run_through() {
    let microphone = microphone();
    let _uninstall = Uninstall;
    assert_eq!(program(&["install", &microphone]), Some(0));
    let _old_settings = OldSettings::read();
    a_repair_brings_back_wiped_values(&microphone);

    assert_eq!(program(&["install", &microphone]), Some(0), "a second time");
    assert!(is_installed());
    ten_minutes_with_eq_and_compressor();
}

/// So little rumble gets through this that no room is mistaken for it.
fn filtered() -> ChainParams {
    ChainParams {
        highpass_enabled: true,
        highpass_hz: 300.0,
        ..plain()
    }
}

fn every_setting_reaches_the_sound() {
    let mut writer = open_state();
    for mode in [CaptureMode::WithEffects, CaptureMode::Raw] {
        let mut listener = Listener::new(mode);
        let gain = [with_gain(0.0), with_gain(-12.0)];
        let quieter = listener.change_db(&mut writer, gain, Listener::heard_over_input_db);
        assert_near(&format!("{mode:?}, gain to -12"), quieter, -12.0);

        let bypassed = ChainParams { bypass: true, ..with_gain(-12.0) };
        let bypass = [with_gain(-12.0), bypassed];
        let louder = listener.change_db(&mut writer, bypass, Listener::heard_over_input_db);
        assert_near(&format!("{mode:?}, bypass over gain -12"), louder, 12.0);

        let filter = [plain(), filtered()];
        let less = listener.change_db(&mut writer, filter, Listener::rumble_db);
        println!("{mode:?}, high-pass at 300 Hz, rumble: {less:.2} dB");
        assert!(less < -10.0);
    }

    // Without the rumble of the room a single block tells the level.
    let loud = filtered();
    let mut listener = Listener::new(CaptureMode::WithEffects);
    writer.write_params(&loud).unwrap();
    let middle_db = listener.level_db() - 12.0;
    let mut times = Vec::new();
    for round in 0..ROUNDS {
        let output_gain_db = if round % 2 == 0 { -24.0 } else { 0.0 };
        let gain = ChainParams { output_gain_db, ..loud };
        times.push(listener.time_to(&mut writer, gain, middle_db));
        listener.skip(30);
    }
    let slowest = times.iter().copied().fold(0.0, f64::max);
    println!("arrivals in ms: {times:.1?}");
    println!("median {:.1} ms, slowest {slowest:.1} ms", median(times));
    writer.write_params(&plain()).unwrap();
    let report = writer.read_report();
    println!("{report:?}");
    assert_eq!(report.host_status, HostStatus::Running);
}

fn settings_outlive_the_program_that_wrote_them() {
    open_state().write_params(&plain()).unwrap();
    let mut listener = Listener::new(CaptureMode::WithEffects);
    let plain_db = listener.rumble_db();

    let mut writer = start_writer();
    let start = Instant::now();
    while open_state().read_params().unwrap() != filtered() {
        assert!(start.elapsed() < Duration::from_secs(20), "it never wrote");
        thread::sleep(Duration::from_millis(20));
    }
    let while_open_db = listener.rumble_db();
    let gaps = listener.0.gaps();
    writer.0.kill().unwrap();
    writer.0.wait().unwrap();
    let after_db = listener.rumble_db();

    println!(
        "rumble: {plain_db:.2} dB plain, {while_open_db:.2} dB while the writer lives, \
         {after_db:.2} dB after it was killed, {gaps} gaps before and {} after",
        listener.0.gaps() - gaps
    );
    assert!(while_open_db < plain_db - 10.0);
    assert!(after_db < plain_db - 10.0);
}

fn start_writer() -> Writer {
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "setup::machine_tests::writes_settings_and_waits",
            "--exact",
            "--ignored",
        ])
        .spawn()
        .unwrap();

    Writer(child)
}

#[test]
#[ignore = "the big test starts and kills this one"]
fn writes_settings_and_waits() {
    let mut writer = open_state();
    writer.write_params(&filtered()).unwrap();
    thread::sleep(Duration::from_secs(60));
}

fn a_deleted_state_file_gives_the_plain_microphone() {
    let path = state_file().unwrap();
    let rumble_with = |params| {
        open_state().write_params(&params).unwrap();
        Listener::new(CaptureMode::WithEffects).rumble_db()
    };
    let plain_db = rumble_with(plain());
    let filtered_db = rumble_with(filtered());

    let start = Instant::now();
    while let Err(error) = std::fs::remove_file(&path) {
        assert!(start.elapsed() < Duration::from_secs(60), "{error}");
        thread::sleep(Duration::from_millis(200));
    }
    println!("deleted after {:.1} s", start.elapsed().as_secs_f64());
    let deleted_db = Listener::new(CaptureMode::WithEffects).rumble_db();
    println!(
        "rumble: {plain_db:.2} dB plain, {filtered_db:.2} dB filtered, {deleted_db:.2} dB without \
         a state file"
    );
    assert!(!path.exists());
    assert!(filtered_db < plain_db - 10.0);
    assert!(deleted_db > plain_db - 5.0);

    assert_eq!(program(&["repair"]), Some(0));
    chain_is_heard("after the repair of the state file");
}

fn chain_is_heard(when: &str) {
    let mut writer = open_state();
    let mut listener = Listener::new(CaptureMode::WithEffects);
    let gain = [with_gain(0.0), with_gain(-12.0)];
    let change = listener.change_db(&mut writer, gain, Listener::heard_over_input_db);
    assert_near(when, change, -12.0);
    writer.write_params(&ChainParams::default()).unwrap();
}

fn a_repair_brings_back_wiped_values(microphone: &str) {
    let (_, endpoint) = microphone.split_once("}.").unwrap();
    // `reg.exe` asks for more rights than an administrator has on this key.
    let script = format!(
        r"$path = 'SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\{endpoint}\FxProperties'
        $rights = [Security.AccessControl.RegistryRights]'QueryValues, SetValue'
        $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($path, 'ReadWriteSubTree', $rights)
        $key.DeleteValue('{{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}},7')
        $key.DeleteValue('{{d3993a3f-99c2-4402-b5ec-a92a0367664b}},7')"
    );
    let deleted = Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &script])
        .status();
    assert!(deleted.unwrap().success());
    let wiped = status().unwrap().installation;
    assert!(matches!(wiped, Installation::Wiped(_)), "{wiped:?}");

    assert_eq!(program(&["repair"]), Some(0));
    assert!(is_installed());
    chain_is_heard("after the repair of the registration");
}

fn ten_minutes_with_eq_and_compressor() {
    let mut params = ChainParams {
        eq_enabled: true,
        compressor_enabled: true,
        ..Default::default()
    };
    for (band, gain_db) in params.eq.iter_mut().zip([-3.0, 2.0, 3.0, -2.0]) {
        band.gain_db = gain_db;
    }
    let mut writer = open_state();
    writer.write_params(&params).unwrap();
    let mut listener = Listener::new(CaptureMode::WithEffects);
    let first = writer.read_report();

    let start = Instant::now();
    let mut costs_us = Vec::new();
    while start.elapsed() < SOAK {
        listener.skip(25);
        costs_us.push(writer.read_report().frame_cost_ns_last as f64 / 1000.0);
    }
    let last = writer.read_report();
    let seconds = start.elapsed().as_secs_f64();
    print_soak(costs_us, &first, &last, seconds, listener.0.gaps());
    assert_eq!(last.host_status, HostStatus::Running);
}

fn print_soak(
    mut costs_us: Vec<f64>,
    first: &HostSnapshot,
    last: &HostSnapshot,
    seconds: f64,
    gaps: u32,
) {
    costs_us.sort_by(f64::total_cmp);
    let at = |part: f64| costs_us[((costs_us.len() - 1) as f64 * part) as usize];
    println!(
        "{seconds:.1} s, {} frames, {gaps} gaps\n{} samples of the last cost: median {:.1} us, \
         99% {:.1} us, largest {:.1} us\nlargest cost of any frame: {:.1} us at the start, {:.1} \
         us at the end\n{last:?}",
        last.frames_processed - first.frames_processed,
        costs_us.len(),
        at(0.5),
        at(0.99),
        at(1.0),
        first.frame_cost_ns_max as f64 / 1000.0,
        last.frame_cost_ns_max as f64 / 1000.0,
    );
}
