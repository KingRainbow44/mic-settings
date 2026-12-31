//! Runs the real daemon in a PipeWire of its own, started by `private-session.sh`.
#![cfg(target_os = "linux")]

mod desk;
mod recorder;

use std::fs;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

use desk::{Desk, wait_until};
use mic_settings_dsp::ChainParams;
use mic_settings_state::{HostStatus, PassthroughReason, StateWriter};
use recorder::Recorder;

const CLEAN: &str = "mic-settings.clean";
const CHAIN_DELAY_SAMPLES: usize = 960;

/// With these the chain is only its delay and a gain of a half.
fn half() -> ChainParams {
    ChainParams {
        remove_keyboard: false,
        remove_mouse: false,
        highpass_enabled: false,
        output_gain_db: -20.0 * 2.0_f32.log10(),
        limiter_ceiling_db: 0.0,
        ..Default::default()
    }
}

/// A desk with a noisy microphone, the daemon on it and an app that records both.
fn recording_desk() -> (Desk, Recorder, StateWriter) {
    let mut desk = Desk::start();
    desk.add_microphone("test-mic");
    desk.play_into("test-mic");
    desk.write_settings("test-mic");
    desk.start_daemon();

    let mut state = StateWriter::open(&desk.state_file()).unwrap();
    state.write_params(&half()).unwrap();
    let recorder = Recorder::start(&desk);
    desk.link("test-mic:capture_MONO", "test-recorder:input_FL");
    desk.link(&format!("{CLEAN}:capture_MONO"), "test-recorder:input_FR");

    (desk, recorder, state)
}

#[test]
#[ignore = "needs private-session.sh"]
fn the_clean_source_appears_and_its_links_stay() {
    let mut desk = Desk::start();
    desk.add_microphone("test-mic");
    desk.start_daemon();
    let node = desk.node(CLEAN).unwrap();
    assert_eq!(node.property("media.class"), Some("Audio/Source/Virtual"));
    assert_eq!(node.property("node.description"), Some("Mic (clean)"));
    wait_until("both links", || desk.objects("Link").len() == 2);

    let links = desk.link_ids();
    sleep(Duration::from_secs(5));
    assert_eq!(desk.link_ids(), links, "the daemon made its links again");
    println!("the ports report the delay: {}", desk.reports_delay());
    println!("{}", desk.daemon_output());
}

#[test]
#[ignore = "needs private-session.sh"]
fn the_noise_comes_out_with_the_delay_of_the_chain_and_follows_the_state_file() {
    let (_desk, recorder, mut state) = recording_desk();
    recorder.expect("half", 3.0, CHAIN_DELAY_SAMPLES, 0.5);

    let quarter = ChainParams {
        output_gain_db: 2.0 * half().output_gain_db,
        ..half()
    };
    state.write_params(&quarter).unwrap();
    recorder.expect("a quarter", 2.0, CHAIN_DELAY_SAMPLES, 0.25);

    let bypass = ChainParams { bypass: true, ..half() };
    state.write_params(&bypass).unwrap();
    recorder.expect("bypass", 2.0, CHAIN_DELAY_SAMPLES, 1.0);

    let report = state.read_report();
    println!("{report:?}");
    assert_eq!(report.host_status, HostStatus::Running);
    assert_eq!(report.host_sample_rate_hz, 48_000);
}

/// Only does something when the test below starts it as a process of its own.
#[test]
#[ignore = "a helper of the test below"]
fn endless_writer() {
    let Some(path) = std::env::var_os("ENDLESS_WRITER") else {
        return;
    };
    let mut state = StateWriter::open(path.as_ref()).unwrap();
    loop {
        state.write_params(&half()).unwrap();
    }
}

#[test]
#[ignore = "needs private-session.sh"]
fn killing_the_writer_of_the_parameters_changes_nothing() {
    let (desk, recorder, state) = recording_desk();
    drop(state);
    let mut half_written = 0;
    for _ in 0..5 {
        let mut writer = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "endless_writer"])
            .env("ENDLESS_WRITER", desk.state_file())
            .spawn()
            .unwrap();
        recorder.expect("while it writes", 1.0, CHAIN_DELAY_SAMPLES, 0.5);
        writer.kill().unwrap();
        writer.wait().unwrap();

        let state = StateWriter::open(&desk.state_file()).unwrap();
        half_written += usize::from(state.read_params().is_err());
        recorder.expect("after the kill", 1.0, CHAIN_DELAY_SAMPLES, 0.5);
    }

    println!("{half_written} of 5 kills left a half written set");
}

#[test]
#[ignore = "needs private-session.sh"]
fn a_deleted_state_file_gives_the_plain_microphone_and_a_new_one_the_chain() {
    let (desk, recorder, _state) = recording_desk();
    recorder.expect("the chain", 2.0, CHAIN_DELAY_SAMPLES, 0.5);

    fs::remove_file(desk.state_file()).unwrap();
    recorder.expect("deleted", 2.0, 0, 1.0);
    assert!(!desk.state_file().exists());
    assert!(desk.status().1.contains("plain microphone"));

    let state = StateWriter::create(&desk.state_file(), &half()).unwrap();
    recorder.expect("a new file", 2.0, CHAIN_DELAY_SAMPLES, 0.5);
    assert_eq!(state.read_report().host_status, HostStatus::Running);
}

#[test]
#[ignore = "needs private-session.sh"]
fn the_quantum_changes_while_it_runs() {
    let (desk, recorder, state) = recording_desk();
    // 0.3.48 only takes powers of two.
    for quantum in [64, 256, 1024, 2048, 8192, 64, 2048, 256] {
        desk.set("clock.force-quantum", &quantum.to_string());
        let what = format!("quantum {quantum}");
        recorder.expect(&what, 2.0, CHAIN_DELAY_SAMPLES, 0.5);
        assert_eq!(state.read_report().host_block_samples, quantum);
    }
}

#[test]
#[ignore = "needs private-session.sh"]
fn a_minute_at_the_usual_quantum_and_one_at_a_small_one() {
    let (desk, recorder, state) = recording_desk();
    println!("realtime: {}", desk.is_daemon_realtime());
    recorder.wait(1.0);
    println!("{:?}", state.read_report());
    for quantum in [1024, 256] {
        desk.set("clock.force-quantum", &quantum.to_string());
        let what = format!("a minute at {quantum}");
        recorder.expect(&what, 60.0, CHAIN_DELAY_SAMPLES, 0.5);
        let report = state.read_report();
        println!(
            "one 10 ms frame costs {} ns, at most {} ns",
            report.frame_cost_ns_last, report.frame_cost_ns_max
        );
    }
}

#[test]
#[ignore = "needs private-session.sh"]
fn a_graph_at_another_rate_is_passthrough() {
    let (desk, recorder, state) = recording_desk();
    desk.set("clock.force-rate", "44100");
    recorder.wait(2.0);
    let report = state.read_report();
    assert_eq!(report.passthrough_reason, PassthroughReason::WrongFormat);
    assert_eq!(report.host_sample_rate_hz, 44_100);
    assert!(desk.status().1.contains("44100 Hz"));

    desk.set("clock.force-rate", "48000");
    recorder.expect("48000 again", 2.0, CHAIN_DELAY_SAMPLES, 0.5);
}

#[test]
#[ignore = "needs private-session.sh"]
fn a_microphone_at_another_rate_is_passthrough() {
    let mut desk = Desk::start();
    desk.add_microphone_with("slow-mic", "audio.rate=44100 priority.driver=10");
    desk.write_settings("slow-mic");
    desk.start_daemon();
    let state = StateWriter::open(&desk.state_file()).unwrap();
    let recorder = Recorder::start(&desk);
    desk.link(&format!("{CLEAN}:capture_MONO"), "test-recorder:input_FL");
    desk.wait_until_fed_by("slow-mic");
    recorder.wait(2.0);

    let report = state.read_report();
    println!("{report:?}\n{}", desk.daemon_output());
    assert_eq!(report.passthrough_reason, PassthroughReason::WrongFormat);
    assert_eq!(report.host_sample_rate_hz, 44_100);
    assert!(desk.status().1.contains("44100 Hz"));

    desk.add_microphone("test-mic");
    desk.write_settings("test-mic");
    desk.wait_until_fed_by("test-mic");
    recorder.wait(1.0);
    assert_eq!(state.read_report().host_status, HostStatus::Running);
}

#[test]
#[ignore = "needs private-session.sh"]
fn a_graph_that_may_run_at_48000_does_it_for_us() {
    let mut desk = Desk::start();
    desk.set("clock.allowed-rates", "[ 44100 48000 ]");
    desk.set("clock.rate", "44100");
    desk.add_microphone("test-mic");
    desk.start_daemon();
    let state = StateWriter::open(&desk.state_file()).unwrap();
    let recorder = Recorder::start(&desk);
    desk.link(&format!("{CLEAN}:capture_MONO"), "test-recorder:input_FL");
    recorder.wait(2.0);

    let rate_hz = state.read_report().host_sample_rate_hz;
    println!("rate {rate_hz}");
    assert_eq!(rate_hz, 48_000);
}

#[test]
#[ignore = "needs private-session.sh"]
fn the_microphone_goes_away_and_comes_back() {
    let (mut desk, recorder, _state) = recording_desk();
    recorder.expect("before", 2.0, CHAIN_DELAY_SAMPLES, 0.5);

    desk.remove_node("test-mic");
    recorder.wait(1.0);
    recorder.expect_silence("gone", 2.0);
    assert!(desk.daemon_output().contains("not connected"));
    assert!(desk.status().1.contains("not connected"));

    desk.add_microphone("test-mic");
    desk.play_into("test-mic");
    desk.link("test-mic:capture_MONO", "test-recorder:input_FL");
    recorder.expect("back", 3.0, CHAIN_DELAY_SAMPLES, 0.5);
    assert!(desk.status().1.contains("cleans the microphone"));
}

#[test]
#[ignore = "needs private-session.sh"]
fn a_refused_profile_still_cleans_and_no_microphone_is_no_success() {
    let mut desk = Desk::start();
    let profile = desk.settings_file().with_file_name("current.toml");
    fs::write(&profile, "strength = 2.0\n").unwrap();
    desk.start_daemon();
    let recorder = Recorder::start(&desk);
    desk.link(&format!("{CLEAN}:capture_MONO"), "test-recorder:input_FR");
    recorder.wait(2.0);
    let (_, said) = desk.status();
    println!("{said}\n{}", desk.daemon_output());
    assert!(said.contains("there is no microphone"));
    assert!(desk.daemon_output().contains("current.toml is refused"));

    desk.add_microphone("test-mic");
    desk.write_settings("test-mic");
    desk.wait_until_fed_by("test-mic");
    assert!(desk.status().1.contains("cleans the microphone"));
}

#[test]
#[ignore = "needs private-session.sh"]
fn no_other_microphone_stands_in_and_a_new_choice_is_followed() {
    let mut desk = Desk::start();
    desk.add_microphone("test-mic");
    desk.add_microphone("other-mic");
    desk.write_settings("test-mic");
    desk.start_daemon();
    desk.wait_until_fed_by("test-mic");

    desk.set_default("other-mic");
    desk.remove_node("test-mic");
    sleep(Duration::from_secs(3));
    assert_eq!(desk.fed_by(), None);
    desk.add_microphone("test-mic");
    desk.wait_until_fed_by("test-mic");

    desk.write_settings("other-mic");
    desk.wait_until_fed_by("other-mic");
    assert_eq!(desk.objects("Link").len(), 2);
    let settings = fs::read_to_string(desk.settings_file()).unwrap();
    fs::write(
        desk.settings_file(),
        settings.replace("other-mic", "third-mic"),
    )
    .unwrap();
    wait_until("the news", || {
        desk.daemon_output().contains("not connected (third-mic)")
    });

    // With no choice left it's the default, and we never feed our own source into itself.
    fs::remove_file(desk.settings_file()).unwrap();
    desk.set_default("test-mic");
    desk.wait_until_fed_by("test-mic");
    desk.set_default(CLEAN);
    sleep(Duration::from_secs(3));
    assert_eq!(desk.fed_by().as_deref(), Some("test-mic"));
    println!("{}", desk.daemon_output());
}

#[test]
#[ignore = "needs private-session.sh"]
fn effects_that_record_our_own_source_are_left_for_the_microphone() {
    let mut desk = Desk::start();
    desk.start_loopback("room", 2009, false);
    // WirePlumber never links two loopbacks, so the effects need another one to start on.
    desk.add_microphone_with("test-mic", "priority.driver=2000 priority.session=3000");
    desk.start_loopback("effects", 10, true);
    desk.set_default("effects");
    desk.start_daemon();
    desk.wait_until_fed_by("effects");

    desk.set_default(CLEAN);
    desk.wait_until_fed_by("room");
    sleep(Duration::from_secs(3));
    assert_eq!(desk.fed_by().as_deref(), Some("room"));

    desk.write_settings("effects");
    wait_until("the news", || {
        desk.daemon_output().contains("microphone records it")
    });
    assert_eq!(desk.fed_by(), None);
    println!("{}", desk.daemon_output());
}

#[test]
#[ignore = "needs private-session.sh"]
fn pipewire_restarts_and_the_source_is_back_without_a_busy_loop() {
    let mut desk = Desk::start();
    desk.add_microphone("test-mic");
    desk.start_daemon();
    desk.stop_pipewire();
    wait_until("the news", || {
        desk.daemon_output().contains("PipeWire is gone")
    });
    assert!(desk.status().1.contains("waits for PipeWire"));

    let cpu_before = desk.daemon_cpu();
    sleep(Duration::from_secs(5));
    let cpu = desk.daemon_cpu() - cpu_before;
    println!("{cpu:?} of CPU in 5 s without PipeWire");
    assert!(cpu < Duration::from_millis(250));

    desk.start_pipewire();
    desk.add_microphone("test-mic");
    wait_until("the source", || desk.node(CLEAN).is_some());
    wait_until("both links", || desk.objects("Link").len() == 2);
    println!("{}", desk.daemon_output());
}

#[test]
#[ignore = "needs private-session.sh"]
fn the_heartbeat_stands_still_while_no_app_records() {
    let (mut desk, recorder, state) = recording_desk();
    wait_until("the heartbeat", || state.read_report().frames_processed > 0);
    assert!(desk.status().1.contains("cleans the microphone"));

    drop(recorder);
    desk.stop_playing();
    let mut frames = 0;
    wait_until("silence", || {
        let before = std::mem::replace(&mut frames, state.read_report().frames_processed);
        sleep(Duration::from_secs(1));
        before == frames
    });
    assert!(desk.status().1.contains("No app records"));
    assert_eq!(state.read_report().host_status, HostStatus::Running);
}

#[test]
#[ignore = "needs private-session.sh"]
fn the_next_app_never_hears_the_last_recording() {
    let (mut desk, recorder, _state) = recording_desk();
    recorder.wait(2.0);
    drop(recorder);
    wait_until("the end of the app", || {
        desk.node("test-recorder").is_none()
    });
    desk.stop_playing();
    sleep(Duration::from_secs(1));

    let recorder = Recorder::start(&desk);
    desk.link(&format!("{CLEAN}:capture_MONO"), "test-recorder:input_FR");
    recorder.expect_silence("the next app", 2.0);
}

#[test]
#[ignore = "needs private-session.sh"]
fn sigterm_and_sigint_end_it_and_the_node_disappears() {
    let mut desk = Desk::start();
    desk.add_microphone("test-mic");
    let (is_running, said) = desk.status();
    assert!(!is_running && said.contains("does not run"), "{said}");
    assert_eq!(desk.short_status(), (is_running, said));

    for signal in ["TERM", "INT"] {
        desk.start_daemon();
        let state = StateWriter::open(&desk.state_file()).unwrap();
        assert!(desk.status().0);
        wait_until("the same words", || desk.short_status() == desk.status());
        assert_eq!(state.read_report().host_status, HostStatus::Running);
        let second = desk.daemon_command().output().unwrap();
        assert!(!second.status.success());

        let start = Instant::now();
        assert!(desk.end_daemon(signal).success(), "{signal}");
        println!("{signal} took {:?}", start.elapsed());
        wait_until("no source", || desk.node(CLEAN).is_none());
        assert_eq!(state.read_report().host_status, HostStatus::NotRunning);
        assert!(!desk.status().0);
    }
}

#[test]
#[ignore = "needs private-session.sh"]
fn without_pipewire_it_ends_with_an_error() {
    let mut desk = Desk::start();
    desk.stop_pipewire();

    let ended = desk.daemon_command().output().unwrap();
    let error = String::from_utf8(ended.stderr).unwrap();
    println!("{error}");
    assert_eq!(ended.status.code(), Some(1));
    assert!(error.contains("could not reach PipeWire"));
}
