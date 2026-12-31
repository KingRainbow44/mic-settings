use std::fmt;
use std::fs::{self, File};
use std::io::{BufWriter, Seek, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::ValueEnum;
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use jiff::civil::DateTime;
use mic_settings_devices::STREAM_RATE_HZ;

const CLIP_LINEAR: f32 = 0.999;
const SILENCE_LINEAR: f32 = 0.0001;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum Label {
    Typing,
    Mouse,
    Room,
    Speech,
    Keep,
    SpeechTypingTest,
}

impl Label {
    pub const ALL: [Self; 6] = [
        Self::Typing,
        Self::Mouse,
        Self::Room,
        Self::Speech,
        Self::Keep,
        Self::SpeechTypingTest,
    ];
}

impl fmt::Display for Label {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = self.to_possible_value().expect("no label is hidden");
        formatter.write_str(value.get_name())
    }
}

pub fn recording_path(out: &Path, label: Label, now: DateTime) -> PathBuf {
    let time = now.strftime("%Y-%m-%d_%H-%M-%S");
    out.join(label.to_string())
        .join(format!("{label}_{time}.wav"))
}

pub fn seconds_of(samples: u64) -> f64 {
    samples as f64 / f64::from(STREAM_RATE_HZ)
}

/// The loudest sample so far, and how many hit the ceiling.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Level {
    pub peak_linear: f32,
    pub clipped_samples: usize,
}

impl Level {
    pub fn note(&mut self, samples: &[f32]) {
        for sample in samples {
            self.peak_linear = self.peak_linear.max(sample.abs());
            self.clipped_samples += usize::from(sample.abs() >= CLIP_LINEAR);
        }
    }

    pub fn is_silent(&self) -> bool {
        self.peak_linear < SILENCE_LINEAR
    }

    pub fn warning(&self) -> &'static str {
        if self.clipped_samples > 0 {
            "  CLIPPING, lower the gain or move back"
        } else if self.is_silent() {
            "  SILENT, is the microphone muted?"
        } else {
            ""
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.peak_linear == 0.0 {
            return formatter.write_str("no sound");
        }

        write!(formatter, "{:.1} dBFS", 20.0 * self.peak_linear.log10())
    }
}

/// One take as it lies on the disk.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedTake {
    pub path: PathBuf,
    pub length_samples: u64,
    pub level: Level,
}

/// A wav file that is valid after every `flush`, whatever happens to the program.
pub struct Take<F: Write + Seek = File> {
    path: PathBuf,
    writer: WavWriter<BufWriter<F>>,
    level: Level,
}

impl Take {
    pub fn create(path: &Path) -> anyhow::Result<Self> {
        let folder = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)
            .with_context(|| format!("could not create {}", folder.display()))?;
        let file = File::create_new(path)
            .with_context(|| format!("could not create {}", path.display()))?;

        Self::start(path, file)
            .inspect_err(|_| {
                let _ = fs::remove_file(path);
            })
            .with_context(|| format!("could not write to {}", path.display()))
    }

    /// Saves a take whose sound is all there. A failure leaves no file behind.
    pub fn save(path: &Path, samples: &[f32]) -> anyhow::Result<SavedTake> {
        let mut take = Self::create(path)?;
        let written = take.write(samples).and_then(|()| take.finish());

        written
            .inspect_err(|_| {
                let _ = fs::remove_file(path);
            })
            .with_context(|| format!("could not write to {}", path.display()))
    }
}

impl<F: Write + Seek> Take<F> {
    fn start(path: &Path, file: F) -> hound::Result<Self> {
        let spec = WavSpec {
            channels: 1,
            sample_rate: STREAM_RATE_HZ,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        let writer = WavWriter::new(BufWriter::new(file), spec)?;

        Ok(Self {
            path: path.to_owned(),
            writer,
            level: Level::default(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_empty(&self) -> bool {
        self.writer.duration() == 0
    }

    pub fn write(&mut self, samples: &[f32]) -> hound::Result<()> {
        for sample in samples {
            self.writer.write_sample(*sample)?;
        }
        self.level.note(samples);

        Ok(())
    }

    pub fn flush(&mut self) -> hound::Result<()> {
        self.writer.flush()
    }

    pub fn finish(self) -> hound::Result<SavedTake> {
        let length_samples = self.writer.duration().into();
        self.writer.finalize()?;

        Ok(SavedTake { path: self.path, length_samples, level: self.level })
    }

    /// Keeps what was flushed, also when the disk refuses more. Without any it leaves no file.
    pub fn close(self) -> Option<SavedTake> {
        // Closes the file. The header never counts a sample that isn't on the disk.
        drop(self.writer);
        let length_samples = WavReader::open(&self.path).map_or(0, |file| file.duration().into());
        if length_samples == 0 {
            let _ = fs::remove_file(self.path);
            return None;
        }

        Some(SavedTake { path: self.path, length_samples, level: self.level })
    }

    pub fn discard(self) -> hound::Result<()> {
        drop(self.writer);
        Ok(fs::remove_file(self.path)?)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, SeekFrom};

    use super::*;
    use crate::record::test_folder::{Folder, read_back};

    #[test]
    fn the_labels_are_the_six_the_training_reads() {
        assert_eq!(Label::value_variants(), Label::ALL);

        let labels = Label::ALL.map(|label| label.to_string());
        assert_eq!(
            labels,
            [
                "typing",
                "mouse",
                "room",
                "speech",
                "keep",
                "speech_typing_test"
            ]
        );
    }

    #[test]
    fn a_recording_is_named_after_its_label_and_time() {
        let now = DateTime::new(2026, 1, 2, 3, 4, 5, 0).unwrap();
        let path = recording_path(Path::new("out"), Label::SpeechTypingTest, now);

        let expected = Path::new("out")
            .join("speech_typing_test")
            .join("speech_typing_test_2026-01-02_03-04-05.wav");
        assert_eq!(path, expected);
    }

    #[test]
    fn a_level_warns_about_clipping_and_about_silence() {
        let mut level = Level::default();
        level.note(&[0.0, 0.0]);
        assert_eq!(level.warning(), "  SILENT, is the microphone muted?");

        level.note(&[0.25, -0.5]);
        assert_eq!(level.warning(), "");
        assert_eq!(level.to_string(), "-6.0 dBFS");

        level.note(&[-1.0, 1.0, 0.5]);
        assert_eq!(level.clipped_samples, 2);
        assert_eq!(level.warning(), "  CLIPPING, lower the gain or move back");
        assert_eq!(level.to_string(), "0.0 dBFS");
    }

    #[test]
    fn a_take_that_is_finished_early_is_a_valid_float_wav() {
        let folder = Folder::new("early-stop");
        let path = folder.path().join("room").join("take.wav");
        let input = [0.0, 0.25, -1.0, 1.0 / 32_768.0];
        let mut take = Take::create(&path).unwrap();
        take.write(&input).unwrap();
        let saved = take.finish().unwrap();
        assert_eq!(seconds_of(saved.length_samples), 4.0 / 48_000.0);
        assert_eq!(saved.level.clipped_samples, 1);

        let (spec, samples) = read_back(&path);
        assert_eq!((spec.channels, spec.sample_rate), (1, 48_000));
        assert_eq!(
            (spec.bits_per_sample, spec.sample_format),
            (32, SampleFormat::Float)
        );
        assert_eq!(samples, input);
    }

    #[test]
    fn a_take_is_valid_up_to_the_last_flush_when_the_program_dies() {
        let folder = Folder::new("killed");
        let path = folder.path().join("take.wav");
        let mut take = Take::create(&path).unwrap();
        take.write(&[0.5; 480]).unwrap();
        take.flush().unwrap();
        take.write(&[0.25; 100]).unwrap();

        // The take is still open, so the file is what a killed program would leave.
        let (_, samples) = read_back(&path);
        assert_eq!(samples, [0.5; 480]);
        take.finish().unwrap();
    }

    #[test]
    fn a_take_never_replaces_an_older_one() {
        let folder = Folder::new("twice");
        let path = folder.path().join("take.wav");
        Take::save(&path, &[0.5]).unwrap();

        assert!(Take::create(&path).is_err());
        assert!(Take::save(&path, &[0.25]).is_err());
        assert_eq!(read_back(&path).1, [0.5]);
    }

    /// Has room for so many bytes, as a disk that is nearly full.
    struct FullDisk {
        file: File,
        room_bytes: u64,
    }

    impl Write for FullDisk {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.file.stream_position()? + bytes.len() as u64 > self.room_bytes {
                return Err(io::ErrorKind::StorageFull.into());
            }

            self.file.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }

    impl Seek for FullDisk {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    #[test]
    fn a_take_keeps_what_was_flushed_before_the_disk_was_full() {
        let folder = Folder::new("full");
        let path = folder.path().join("take.wav");
        fs::create_dir_all(folder.path()).unwrap();
        let file = File::create_new(&path).unwrap();
        let mut take = Take::start(&path, FullDisk { file, room_bytes: 30_000 }).unwrap();
        take.write(&[0.5; 4_800]).unwrap();
        take.flush().unwrap();

        let refused = take.write(&[0.25; 4_800]).and_then(|()| take.flush());
        assert!(refused.is_err());

        let saved = take.close().unwrap();
        assert_eq!(saved.length_samples, 4_800);
        assert_eq!(read_back(&path).1, [0.5; 4_800]);
    }

    #[test]
    fn a_take_the_disk_refused_from_the_start_leaves_no_file() {
        let folder = Folder::new("none");
        let path = folder.path().join("take.wav");
        let mut take = Take::create(&path).unwrap();
        take.write(&[]).unwrap();

        assert_eq!(take.close(), None);
        assert!(!path.exists());
    }
}
