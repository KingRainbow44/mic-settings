pub mod disk;
pub mod library;
pub mod microphone;
pub mod take;
pub mod tape;
#[cfg(test)]
pub mod test_folder;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::Args;
use jiff::ZonedDateTime;
use mic_settings_devices::{
    CaptureDevice, DeviceError, DeviceState, STREAM_RATE_HZ, StreamState, list_capture_devices,
};

use crate::record::microphone::{Effects, Microphones as _, SystemMicrophones, choose_device};
use crate::record::take::{Label, Level, SavedTake, Take, recording_path, seconds_of};
use crate::ui;

/// A wav file counts its bytes in 32 bits, and this stays below that.
const MAX_MINUTES: f64 = 360.0;
const BLOCK_SAMPLES: usize = STREAM_RATE_HZ as usize / 10;
const POLL: Duration = Duration::from_millis(20);

#[derive(Args)]
pub struct RecordArgs {
    /// What the recording holds
    #[arg(long, value_enum)]
    label: Option<Label>,
    /// How long to record, parts of a minute allowed
    #[arg(long, value_parser = parse_minutes)]
    minutes: Option<f64>,
    /// Part of the microphone's name, instead of the system's default
    #[arg(long)]
    device: Option<String>,
    /// Folder that gets one subfolder per label
    #[arg(long, default_value = "recordings")]
    out: PathBuf,
    /// Record even when effects of the system or our own sound chain are in the sound
    #[arg(long)]
    allow_effects: bool,
    /// Show the microphones and their formats, and record nothing
    #[arg(long)]
    list: bool,
    /// Open a small window that stays on top and records by click
    #[arg(long, conflicts_with_all = ["label", "minutes", "list"])]
    window: bool,
}

fn parse_minutes(text: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(minutes) if minutes > 0.0 && minutes <= MAX_MINUTES => Ok(minutes),
        _ => Err(format!(
            "give a number above 0 and up to {MAX_MINUTES}, such as 15 or 0.5"
        )),
    }
}

pub fn run(args: RecordArgs) -> anyhow::Result<()> {
    if args.window {
        return ui::recorder::run(args.device, args.out, args.allow_effects);
    }

    let devices = list_capture_devices().context("could not list the microphones")?;
    if args.list {
        print_devices(&devices);
        return Ok(());
    }
    let (Some(label), Some(minutes)) = (args.label, args.minutes) else {
        bail!(
            "record needs --label <label> and --minutes <n>, or --window, or --list, see record --help"
        );
    };

    let device = choose_device(&devices, args.device.as_deref())?;
    let is_stopped = Arc::new(AtomicBool::new(false));
    let on_stop = Arc::clone(&is_stopped);
    ctrlc::set_handler(move || on_stop.store(true, Ordering::Relaxed))
        .context("could not listen for Ctrl+C")?;

    let microphones = SystemMicrophones { is_stopped: Arc::clone(&is_stopped) };
    let opened = microphones.open(device, args.allow_effects)?;
    if opened.effects == Effects::OfTheSystem {
        println!("This microphone has no RAW mode, so the system's effects are recorded too.");
    }
    let mut sound = opened.sound;
    let path = recording_path(&args.out, label, ZonedDateTime::now().datetime());
    let mut take = Take::create(&path)?;
    println!("Recording \"{}\" as {label}. Ctrl+C stops.", device.name);

    // Order matters: what arrived before the stream ended is still in its queue.
    let read = |block: &mut [f32]| (sound.state(), sound.read(block));
    let ended = record(read, &mut take, minutes, &is_stopped)
        .with_context(|| format!("could not write to {}", path.display()));
    let saved = finish(take).with_context(|| format!("could not finish {}", path.display()))?;

    if let Some(SavedTake { length_samples, level, .. }) = &saved {
        let seconds = seconds_of(*length_samples);
        println!("{}: {seconds:.1} s, peak {level}", path.display());
        if level.clipped_samples > 0 {
            println!("Warning: {} samples clipped.", level.clipped_samples);
        }
    }
    if sound.gaps() > 0 {
        println!("Warning: sound was lost {} times.", sound.gaps());
    }
    if let Some(error) = ended? {
        bail!("the recording ended early: {error}");
    }
    if saved.is_none() {
        bail!("stopped before any sound arrived, so nothing was saved");
    }

    Ok(())
}

/// Gives nothing and leaves no file when no sound arrived.
fn finish(take: Take) -> hound::Result<Option<SavedTake>> {
    if take.is_empty() {
        take.discard()?;
        return Ok(None);
    }

    take.finish().map(Some)
}

fn print_devices(devices: &[CaptureDevice]) {
    let known = devices
        .iter()
        .filter(|device| device.state != DeviceState::Absent);
    for device in known {
        let format = device
            .format
            .map_or("unknown format".to_owned(), |format| format.to_string());
        let state = match device.state {
            DeviceState::Active => "",
            DeviceState::Disabled => ", disabled",
            DeviceState::Unplugged | DeviceState::Absent => ", not plugged in",
        };
        let default = if device.is_default { ", default" } else { "" };
        println!("{}: {format}{state}{default}", device.name);
    }
}

/// Returns the reason when the microphone ended the recording before the time was up.
fn record(
    mut read: impl FnMut(&mut [f32]) -> (StreamState, usize),
    take: &mut Take,
    minutes: f64,
    is_stopped: &AtomicBool,
) -> hound::Result<Option<DeviceError>> {
    let length_samples = (minutes * 60.0 * f64::from(STREAM_RATE_HZ)).round() as usize;
    let mut block = vec![0.0; BLOCK_SAMPLES];
    let mut recorded_samples = 0;
    let mut second = Level::default();
    let mut next_report_samples = STREAM_RATE_HZ as usize;
    while recorded_samples < length_samples && !is_stopped.load(Ordering::Relaxed) {
        let wanted_samples = BLOCK_SAMPLES.min(length_samples - recorded_samples);
        let (state, count) = read(&mut block[..wanted_samples]);
        if count == 0 {
            match state {
                StreamState::Failed(error) => return Ok(Some(error)),
                StreamState::Stopped => return Ok(None),
                StreamState::Starting | StreamState::Running => thread::sleep(POLL),
            }
            continue;
        }

        take.write(&block[..count])?;
        second.note(&block[..count]);
        recorded_samples += count;
        if recorded_samples >= next_report_samples {
            take.flush()?;
            report(recorded_samples, second);
            second = Level::default();
            next_report_samples += STREAM_RATE_HZ as usize;
        }
    }

    Ok(None)
}

fn report(recorded_samples: usize, second: Level) {
    let seconds = recorded_samples / STREAM_RATE_HZ as usize;
    println!(
        "{:02}:{:02}  peak {second}{}",
        seconds / 60,
        seconds % 60,
        second.warning()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::test_folder::{Folder, read_back};

    #[test]
    fn minutes_may_be_a_fraction_but_not_zero_negative_or_endless() {
        assert_eq!(parse_minutes("15"), Ok(15.0));
        assert_eq!(parse_minutes("0.5"), Ok(0.5));
        for refused in ["0", "-1", "nan", "inf", "361", "ten", ""] {
            assert!(parse_minutes(refused).is_err(), "{refused:?} was taken");
        }
    }

    #[test]
    fn a_take_without_any_sound_leaves_no_file() {
        let folder = Folder::new("empty");
        let path = folder.path().join("take.wav");
        let saved = finish(Take::create(&path).unwrap()).unwrap();

        assert_eq!(saved, None);
        assert!(!path.exists());
    }

    /// Records `sound` in packets from a microphone that is in `state` all along.
    fn record_from(
        sound: &[f32],
        state: StreamState,
        minutes: f64,
        folder: &Folder,
    ) -> (Option<DeviceError>, Vec<f32>) {
        let path = folder.path().join("take.wav");
        let mut take = Take::create(&path).unwrap();
        let mut rest = sound;
        let read = |block: &mut [f32]| {
            let count = rest.len().min(block.len()).min(700);
            let (packet, later) = rest.split_at(count);
            block[..count].copy_from_slice(packet);
            rest = later;
            (state.clone(), count)
        };

        let is_stopped = AtomicBool::new(false);
        let ended = record(read, &mut take, minutes, &is_stopped).unwrap();
        take.finish().unwrap();
        (ended, read_back(&path).1)
    }

    fn ramp(count: usize) -> Vec<f32> {
        (0..count).map(|sample| sample as f32 / 1e6).collect()
    }

    #[test]
    fn a_recording_is_as_long_as_its_minutes_say_to_the_sample() {
        let folder = Folder::new("length");
        let sound = ramp(200_000);
        let (ended, saved) = record_from(&sound, StreamState::Running, 0.05, &folder);

        assert_eq!(ended, None);
        assert_eq!(saved.len(), 144_000);
        assert!(saved == sound[..144_000], "samples were lost or moved");
    }

    #[test]
    fn what_arrived_before_the_microphone_failed_is_saved_with_the_reason() {
        let folder = Folder::new("failed");
        let sound = ramp(60_000);
        let gone = StreamState::Failed(DeviceError::DeviceGone);
        let (ended, saved) = record_from(&sound, gone, 1.0, &folder);

        assert_eq!(ended, Some(DeviceError::DeviceGone));
        assert!(saved == sound, "{} samples were saved", saved.len());
    }

    #[test]
    fn a_stop_ends_a_recording_and_keeps_what_was_read() {
        let folder = Folder::new("stopped");
        let path = folder.path().join("take.wav");
        let mut take = Take::create(&path).unwrap();
        let is_stopped = AtomicBool::new(false);
        let read = |block: &mut [f32]| {
            let was_stopped = is_stopped.swap(true, Ordering::Relaxed);
            assert!(!was_stopped, "still reading after the stop");
            block.fill(0.5);
            (StreamState::Running, block.len())
        };

        let ended = record(read, &mut take, 1.0, &is_stopped).unwrap();
        take.finish().unwrap();
        assert_eq!(ended, None);
        assert_eq!(read_back(&path).1, [0.5; BLOCK_SAMPLES]);
    }
}
