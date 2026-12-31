use std::fs;
use std::path::Path;

use hound::WavReader;

use crate::record::take::Label;

/// What the folder of one label holds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Count {
    pub seconds: f64,
    pub takes: usize,
}

/// One count per label, in the order of `Label::ALL`.
pub type Counts = [Count; Label::ALL.len()];

/// Counts the takes in `out`. A file that can't be read is no take, and neither is `running`.
pub fn count(out: &Path, running: Option<&Path>) -> Counts {
    Label::ALL.map(|label| {
        let mut count = Count::default();
        // A folder that isn't there yet has no takes in it.
        let files = fs::read_dir(out.join(label.to_string()));
        for file in files.into_iter().flatten().flatten() {
            let path = file.path();
            if Some(path.as_path()) == running {
                continue;
            }
            if let Some(seconds) = length_seconds(&path) {
                count.seconds += seconds;
                count.takes += 1;
            }
        }

        count
    })
}

fn length_seconds(path: &Path) -> Option<f64> {
    if !path.extension()?.eq_ignore_ascii_case("wav") {
        return None;
    }
    let file = WavReader::open(path).ok()?;
    let seconds = f64::from(file.duration()) / f64::from(file.spec().sample_rate);

    (seconds > 0.0).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::take::Take;
    use crate::record::test_folder::Folder;

    #[test]
    fn only_wav_files_that_can_be_read_are_takes() {
        let folder = Folder::new("counted");
        let typing = folder.path().join("typing");
        Take::save(&typing.join("typing_1.wav"), &[0.1; 48_000]).unwrap();
        Take::save(&typing.join("another name.WAV"), &[0.1; 24_000]).unwrap();
        Take::save(&typing.join("empty.wav"), &[]).unwrap();
        Take::save(&typing.join("deeper").join("typing_2.wav"), &[0.1; 48_000]).unwrap();
        Take::save(&folder.path().join("speech").join("1.wav"), &[0.1; 4_800]).unwrap();
        Take::save(&folder.path().join("holdout").join("1.wav"), &[0.1; 4_800]).unwrap();
        fs::write(typing.join("broken.wav"), b"RIFF").unwrap();
        fs::write(typing.join("notes.txt"), b"typing").unwrap();
        fs::write(folder.path().join("split.json"), b"{}").unwrap();

        let counts = count(folder.path(), None);

        let nothing = Count::default();
        let typing = Count { seconds: 1.5, takes: 2 };
        let speech = Count { seconds: 0.1, takes: 1 };
        assert_eq!(counts, [typing, nothing, nothing, speech, nothing, nothing]);
    }

    #[test]
    fn a_take_that_still_runs_does_not_count() {
        let folder = Folder::new("running");
        let running = folder.path().join("room").join("room_2.wav");
        Take::save(
            &folder.path().join("room").join("room_1.wav"),
            &[0.1; 48_000],
        )
        .unwrap();
        Take::save(&running, &[0.1; 48_000]).unwrap();

        let counts = count(folder.path(), Some(&running));

        assert_eq!(counts[2], Count { seconds: 1.0, takes: 1 });
    }

    #[test]
    fn a_folder_that_is_not_there_has_no_takes() {
        let folder = Folder::new("not-there");
        assert_eq!(count(folder.path(), None), Counts::default());
    }
}
