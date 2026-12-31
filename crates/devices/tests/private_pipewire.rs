//! Runs the backend in a PipeWire of its own, started by `private-session.sh`.
#![cfg(target_os = "linux")]

mod desk;

use std::fs;
use std::sync::mpsc::{self, Receiver};
use std::thread::sleep;
use std::time::{Duration, Instant};

use desk::{Desk, MICROPHONE, SPEAKER, TONE_PEAK, read_wav, share_of_tone, wait_until};
use hound::SampleFormat;
use mic_settings_devices::{
    CaptureDevice, CaptureMode, CaptureStream, DeviceError, DeviceEvent, DeviceId, DeviceState,
    DeviceWatcher, Monitor, RecorderState, StreamState, TestRecorder, list_capture_devices,
};

/// A machine without a sound card loses blocks. Another wrong sound matches next to nothing.
const LEAST_TONE: f64 = 0.9;

fn microphone() -> DeviceId {
    DeviceId::new(MICROPHONE)
}

/// A desk with a microphone that hears a tone, and a speaker.
fn desk_with_tone() -> Desk {
    let mut desk = Desk::start();
    desk.add_microphone(MICROPHONE, "");
    desk.add_speaker(SPEAKER);
    wait_until("the default output", || desk.default_is("sink", SPEAKER));
    desk.play_tone_into(MICROPHONE);

    desk
}

fn listed(name: &str) -> Option<CaptureDevice> {
    let devices = list_capture_devices().unwrap();
    devices
        .into_iter()
        .find(|device| device.id == DeviceId::new(name))
}

#[track_caller]
fn read_samples(stream: &mut CaptureStream, count: usize) -> Vec<f32> {
    let mut samples = vec![0.0; count];
    let mut filled = 0;
    wait_until("sound", || {
        filled += stream.read(&mut samples[filled..]);
        let state = stream.state();
        assert!(
            matches!(state, StreamState::Starting | StreamState::Running),
            "{state:?}"
        );
        filled == count
    });

    samples
}

#[track_caller]
fn end_of(state: impl Fn() -> StreamState) -> StreamState {
    wait_until("the end of the stream", || {
        !matches!(state(), StreamState::Starting | StreamState::Running)
    });

    state()
}

#[track_caller]
fn assert_tone(what: &str, samples: &[f32]) {
    let share = share_of_tone(samples);
    let peak = samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    println!(
        "{what}: {share:.5} of {} samples are the tone, peak {peak}",
        samples.len()
    );
    assert!(samples.iter().all(|sample| sample.is_finite()));
    assert!(share >= LEAST_TONE, "{what}: {share} is too little");
    assert!((peak - TONE_PEAK).abs() < 0.01, "{what}: peak {peak}");
}

/// Cuts off the silence around what was heard.
fn sounding(samples: &[f32]) -> &[f32] {
    let is_loud = |sample: &f32| sample.abs() > 0.01;
    let first = samples.iter().position(is_loud).unwrap_or(0);
    let last = samples.iter().rposition(is_loud).unwrap_or(0);

    &samples[first..=last]
}

#[test]
#[ignore = "needs private-session.sh"]
fn the_list_shows_every_source_and_its_rate_and_not_our_clean_one() {
    let mut desk = desk_with_tone();
    desk.add_microphone("slow-mic", "audio.rate=44100");
    desk.start_daemon();
    desk.set_default_source(MICROPHONE);
    let devices = list_capture_devices().unwrap();
    println!("{devices:#?}");

    let mut ids: Vec<_> = devices.iter().map(|device| device.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["slow-mic", MICROPHONE]);
    let good = listed(MICROPHONE).unwrap();
    assert_eq!(good.name, "The test-mic");
    assert_eq!((good.is_default, good.state), (true, DeviceState::Active));
    assert_eq!(good.check_format(), Ok(()));
    let slow = listed("slow-mic").unwrap();
    assert!(!slow.is_default);
    assert_eq!(
        slow.check_format(),
        Err(DeviceError::WrongRate { rate_hz: 44_100 })
    );

    desk.set_default_source("mic-settings.clean");
    let devices = list_capture_devices().unwrap();
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().all(|device| !device.is_default));
}

#[test]
#[ignore = "needs private-session.sh"]
fn one_second_of_capture_is_whole_finite_and_the_tone() {
    let _desk = desk_with_tone();
    for mode in [CaptureMode::Raw, CaptureMode::WithEffects] {
        let mut stream = CaptureStream::start(&microphone(), mode).unwrap();
        let samples = read_samples(&mut stream, 48_000);

        assert_tone(&format!("{mode:?}"), sounding(&samples));
        println!("{mode:?}: {} gaps", stream.gaps());
    }
}

#[test]
#[ignore = "needs private-session.sh"]
fn the_clean_source_can_be_recorded_and_monitored() {
    let mut desk = desk_with_tone();
    desk.start_daemon();
    let clean = DeviceId::new("mic-settings.clean");
    let mut stream = CaptureStream::start(&clean, CaptureMode::WithEffects).unwrap();
    // The daemon links the microphone a second after its start.
    read_samples(&mut stream, 96_000);
    let samples = read_samples(&mut stream, 48_000);
    assert_tone("through the chain", sounding(&samples));

    let monitor = Monitor::start(&clean, CaptureMode::WithEffects).unwrap();
    wait_until("the monitor", || monitor.state() != StreamState::Starting);
    assert_eq!(monitor.state(), StreamState::Running);
}

#[test]
#[ignore = "needs private-session.sh"]
fn a_stream_survives_ten_starts_and_stops() {
    let _desk = desk_with_tone();
    for round in 0..10 {
        let started = Instant::now();
        let mut stream = CaptureStream::start(&microphone(), CaptureMode::Raw).unwrap();
        read_samples(&mut stream, 4_800);
        let heard = started.elapsed();

        let stopped = Instant::now();
        stream.stop();
        assert_eq!(end_of(|| stream.state()), StreamState::Stopped);
        println!(
            "round {round}: 100 ms of sound after {heard:?}, ended {:?} after the stop",
            stopped.elapsed()
        );
    }
}

#[test]
#[ignore = "needs private-session.sh"]
fn a_stream_that_can_not_go_on_says_why() {
    let mut desk = desk_with_tone();
    desk.add_microphone("slow-mic", "audio.rate=44100");
    let start = |name: &str| CaptureStream::start(&DeviceId::new(name), CaptureMode::Raw).unwrap();

    let nobody = start("nobody");
    assert_eq!(
        end_of(|| nobody.state()),
        StreamState::Failed(DeviceError::DeviceGone)
    );
    let slow = start("slow-mic");
    assert_eq!(
        end_of(|| slow.state()),
        StreamState::Failed(DeviceError::WrongRate { rate_hz: 44_100 })
    );

    let mut stream = start(MICROPHONE);
    read_samples(&mut stream, 4_800);
    desk.remove_node(MICROPHONE);
    assert_eq!(
        end_of(|| stream.state()),
        StreamState::Failed(DeviceError::DeviceGone)
    );

    desk.add_microphone(MICROPHONE, "");
    desk.force_rate(44_100);
    let stream = start(MICROPHONE);
    assert_eq!(
        end_of(|| stream.state()),
        StreamState::Failed(DeviceError::WrongRate { rate_hz: 44_100 })
    );
    desk.force_rate(0);

    let mut stream = start(MICROPHONE);
    read_samples(&mut stream, 4_800);
    desk.freeze_pipewire();
    let frozen = Instant::now();
    assert_eq!(
        end_of(|| stream.state()),
        StreamState::Failed(DeviceError::Stalled)
    );
    println!("stalled after {:?}", frozen.elapsed());
    desk.thaw_pipewire();

    let mut stream = start(MICROPHONE);
    read_samples(&mut stream, 4_800);
    desk.kill_pipewire();
    assert_eq!(
        end_of(|| stream.state()),
        StreamState::Failed(DeviceError::ServiceStopped)
    );
    let stream = start(MICROPHONE);
    assert_eq!(
        end_of(|| stream.state()),
        StreamState::Failed(DeviceError::ServiceStopped)
    );
    assert_eq!(list_capture_devices(), Err(DeviceError::ServiceStopped));
}

#[track_caller]
fn wait_for_event(events: &Receiver<DeviceEvent>, expected: &DeviceEvent) {
    let mut others = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_secs(10)) {
        if event == *expected {
            return;
        }
        others.push(event);
    }

    panic!("no {expected:?}, only {others:?}");
}

#[test]
#[ignore = "needs private-session.sh"]
fn changes_to_the_microphones_are_reported_also_across_a_restart_of_pipewire() {
    let mut desk = Desk::start();
    desk.add_microphone(MICROPHONE, "");
    wait_until("the default", || desk.default_is("source", MICROPHONE));
    let (sender, events) = mpsc::channel();
    let watcher = DeviceWatcher::start(move |event| {
        println!("{event:?}");
        let _ = sender.send(event);
    })
    .unwrap();
    let other = DeviceId::new("other-mic");

    desk.add_microphone("other-mic", "");
    wait_for_event(&events, &DeviceEvent::Added(other.clone()));
    desk.set_default_source("other-mic");
    wait_for_event(&events, &DeviceEvent::DefaultChanged(Some(other.clone())));
    desk.remove_node("other-mic");
    wait_for_event(&events, &DeviceEvent::Removed(other.clone()));
    desk.add_speaker(SPEAKER);
    desk.start_daemon();
    sleep(Duration::from_secs(2));
    let is_ours = |event: &DeviceEvent| matches!(event, DeviceEvent::Added(_));
    assert!(!events.try_iter().any(|event| is_ours(&event)));

    desk.kill_pipewire();
    wait_for_event(&events, &DeviceEvent::Removed(microphone()));
    desk.start_pipewire();
    desk.add_microphone(MICROPHONE, "");
    wait_for_event(&events, &DeviceEvent::Added(microphone()));

    drop(watcher);
    // The callback owns the only sender, so a hang-up means that the thread let go of it.
    while events.recv_timeout(Duration::from_secs(5)).is_ok() {}
    assert_eq!(events.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

#[test]
#[ignore = "needs private-session.sh"]
fn a_take_is_recorded_and_then_played_to_its_end() {
    let desk = desk_with_tone();
    let listener = desk.listen_to(SPEAKER);
    let length = Duration::from_secs(2);
    let recorder = TestRecorder::start(&microphone(), CaptureMode::Raw, length).unwrap();

    let (mut recorded, mut played) = (Duration::ZERO, Duration::ZERO);
    wait_until("the end of the take", || {
        match recorder.state() {
            RecorderState::Recording { recorded: now } => recorded = now,
            RecorderState::Playing { played: now } => played = now,
            RecorderState::Failed(error) => panic!("{error}"),
            _ => {}
        }
        recorder.state() == RecorderState::Finished
    });
    assert!(!recorded.is_zero() && !played.is_zero());

    for (side, heard) in listener.stop().iter().enumerate() {
        let heard = sounding(heard);
        assert_tone(&format!("side {side}"), heard);
        assert!(heard.len() > 90_000, "{} samples of 96000", heard.len());
    }
}

#[test]
#[ignore = "needs private-session.sh"]
fn a_stop_ends_the_recording_without_playing_it_and_ends_the_playback() {
    let desk = desk_with_tone();
    let minute = Duration::from_secs(60);
    let recorder = TestRecorder::start(&microphone(), CaptureMode::Raw, minute).unwrap();
    wait_until(
        "a recording",
        || matches!(recorder.state(), RecorderState::Recording { recorded } if !recorded.is_zero()),
    );
    recorder.stop();
    wait_until("the stop", || recorder.state() == RecorderState::Stopped);

    let recorder =
        TestRecorder::start(&microphone(), CaptureMode::Raw, Duration::from_secs(5)).unwrap();
    wait_until(
        "a playback",
        || matches!(recorder.state(), RecorderState::Playing { played } if !played.is_zero()),
    );
    recorder.stop();
    wait_until("the stop", || recorder.state() == RecorderState::Stopped);

    let recorder =
        TestRecorder::start(&microphone(), CaptureMode::Raw, Duration::from_secs(1)).unwrap();
    wait_until("a recording", || {
        matches!(recorder.state(), RecorderState::Recording { .. })
    });
    desk.remove_node(SPEAKER);
    wait_until("the end of the take", || {
        matches!(recorder.state(), RecorderState::Failed(_))
    });
    assert_eq!(
        recorder.state(),
        RecorderState::Failed(DeviceError::NoDefaultOutput)
    );
}

#[test]
#[ignore = "needs private-session.sh"]
fn the_monitor_plays_the_microphone_on_both_sides_until_the_output_goes_away() {
    let desk = desk_with_tone();
    let listener = desk.listen_to(SPEAKER);
    let monitor = Monitor::start(&microphone(), CaptureMode::WithEffects).unwrap();
    // Longer than a stream may stand still, so both sides have moved.
    sleep(Duration::from_secs(5));
    assert_eq!(monitor.state(), StreamState::Running);
    monitor.stop();
    assert_eq!(end_of(|| monitor.state()), StreamState::Stopped);

    for (side, heard) in listener.stop().iter().enumerate() {
        let heard = sounding(heard);
        assert_tone(&format!("side {side}"), heard);
        assert!(heard.len() > 4 * 48_000, "{} samples", heard.len());
    }

    let monitor = Monitor::start(&microphone(), CaptureMode::WithEffects).unwrap();
    wait_until("the monitor", || monitor.state() == StreamState::Running);
    desk.remove_node(SPEAKER);
    assert_eq!(
        end_of(|| monitor.state()),
        StreamState::Failed(DeviceError::DeviceGone)
    );
    let monitor = Monitor::start(&microphone(), CaptureMode::WithEffects).unwrap();
    assert_eq!(
        end_of(|| monitor.state()),
        StreamState::Failed(DeviceError::NoDefaultOutput)
    );
}

#[test]
#[ignore = "needs private-session.sh"]
fn the_record_subcommand_lists_the_microphone_and_saves_three_seconds_of_it() {
    let desk = desk_with_tone();
    desk.add_microphone("slow-mic", "audio.rate=44100");
    let list = desk.run_mic_settings(&["record", "--list"]);
    let said = String::from_utf8(list.stdout).unwrap();
    println!("{said}");
    assert!(list.status.success());
    assert!(said.contains("The test-mic: 48000 Hz, 1 channel"), "{said}");

    let out = desk.path("recordings");
    let folder = out.to_str().unwrap();
    let take = ["record", "--label", "room", "--minutes", "0.05"];
    let named = |name| [&take[..], &["--out", folder, "--device", name]].concat();
    let recorded = desk.run_mic_settings(&named("test-mic"));
    println!("{}", String::from_utf8_lossy(&recorded.stdout));
    assert!(recorded.status.success(), "{recorded:?}");

    let files: Vec<_> = fs::read_dir(out.join("room")).unwrap().collect();
    let [Ok(file)] = &files[..] else {
        panic!("{files:?}");
    };
    let (spec, samples) = read_wav(&file.path());
    assert_eq!((spec.channels, spec.sample_rate), (1, 48_000));
    assert_eq!(spec.sample_format, SampleFormat::Float);
    assert_eq!(samples.len(), 3 * 48_000);
    assert_tone("the wav", sounding(&samples));

    let refused = desk.run_mic_settings(&named("slow-mic"));
    let why = String::from_utf8(refused.stderr).unwrap();
    println!("{why}");
    assert!(!refused.status.success());
    assert!(why.contains("44100 Hz") && !why.contains("Settings >"));
}
