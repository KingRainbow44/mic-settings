use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jiff::ZonedDateTime;
use mic_settings_devices::{CaptureDevice, DeviceError, DeviceId, STREAM_RATE_HZ, StreamState};

use crate::record::disk::{Answer, Disk, Order};
use crate::record::library::{Count, Counts};
use crate::record::microphone::{Effects, Microphones, Opened, Refusal, choose_device, find_again};
use crate::record::take::{Label, Level, SavedTake, recording_path};
use crate::record::tape::{Press, Tape, TooShort, in_samples};
use crate::ui::model::Settled;
use crate::ui::tokens::{
    KEEP_LENGTHS, MINUTES_ASKED, PRESS_MARGIN, SETUP_LOOK, SILENT_AFTER, TAKES_NEEDED,
};

const BLOCK_SAMPLES: usize = STREAM_RATE_HZ as usize / 10;
/// As often as the terminal does it, so a crash costs no more than a second.
const FLUSH_SAMPLES: u64 = STREAM_RATE_HZ as u64;

/// The first one that is true is shown.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    GetReady,
    Recording { is_silent: bool },
    Refused(Refusal),
    Opening { name: Option<String> },
    Silent { name: String },
    Listening { name: String },
}

impl Status {
    pub fn is_take(&self) -> bool {
        matches!(self, Self::GetReady | Self::Recording { .. })
    }
}

/// How the last press ended when there is something to say about it.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    TakeTooShort { samples: u64 },
    KeepTooShort { samples: u64 },
    TooLoud,
    MicrophoneLeft { name: String, was_too_short: bool },
    ReachedLongest,
    StartRefused,
    KeepRefused,
    CutOff,
    UndoRefused { file: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum LastTake {
    None,
    Saved(KeptTake),
    Deleted { file: String },
    WasGone { file: String },
}

/// A saved take with all that a user may want to know about it.
#[derive(Clone, Debug, PartialEq)]
pub struct KeptTake {
    pub label: Label,
    pub saved: SavedTake,
    pub losses: usize,
    pub effects: Effects,
}

impl KeptTake {
    pub fn file(&self) -> String {
        let name = self.saved.path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }
}

/// The button that waits for the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    Stop,
    /// One of `KEEP_LENGTHS`.
    Keep(usize),
    Undo,
}

/// The minutes and the takes of one label, against what the training asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub count: Count,
    pub minutes_asked: u32,
    /// Only a label the training hears needs a second take.
    pub needs_takes: bool,
}

impl Progress {
    pub fn has_its_minutes(&self) -> bool {
        self.count.seconds >= f64::from(self.minutes_asked) * 60.0
    }

    pub fn has_its_takes(&self) -> bool {
        !self.needs_takes || self.count.takes >= TAKES_NEEDED
    }

    pub fn is_done(&self) -> bool {
        self.has_its_minutes() && self.has_its_takes()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShownTime {
    OfTake { samples: u64 },
    InMemory { samples: u64 },
}

/// The sound since the last look, for the meter.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HeardLevel {
    pub level: Level,
    square_sum: f64,
    samples: usize,
}

impl HeardLevel {
    fn note(&mut self, samples: &[f32]) {
        self.level.note(samples);
        let squares = samples.iter().map(|sample| f64::from(*sample).powi(2));
        self.square_sum += squares.sum::<f64>();
        self.samples += samples.len();
    }

    pub fn rms_linear(&self) -> f32 {
        (self.square_sum / self.samples.max(1) as f64).sqrt() as f32
    }

    pub fn is_empty(&self) -> bool {
        self.samples == 0
    }
}

pub struct Setup {
    /// What `--device` said.
    pub name_part: Option<String>,
    pub allow_effects: bool,
    pub out: PathBuf,
    pub microphones: Arc<dyn Microphones>,
    pub wall_clock: Box<dyn Fn() -> ZonedDateTime>,
}

enum Device {
    /// Still to be found, or to be found again.
    Wanted,
    Found(CaptureDevice),
    Open {
        name: String,
        opened: Opened,
        gaps: u32,
    },
}

/// What the file of a take can't tell later.
#[derive(Clone, Copy)]
struct TakeFacts {
    label: Label,
    effects: Effects,
    losses: usize,
}

/// The recorder without its window: it listens, remembers and saves.
pub struct Recorder {
    setup: Setup,
    device: Device,
    /// Chosen once. A new default of the system changes nothing.
    chosen: Option<(DeviceId, String)>,
    refusal: Option<Refusal>,
    look_at: Instant,
    is_asking: bool,
    changed_meanwhile: bool,
    tape: Tape,
    block: Vec<f32>,
    heard_level: HeardLevel,
    loud_at: u64,
    disk: Disk,
    label: Option<Label>,
    counts: Counts,
    /// Of the take that runs or is being saved.
    facts: Option<TakeFacts>,
    pressed: Option<Pressed>,
    notice: Option<Notice>,
    last: LastTake,
    last_is_new: bool,
    presses: usize,
    status: Settled<Status>,
}

/// Asks the system for a microphone. That can take a while.
pub enum MicrophoneJob {
    Find {
        microphones: Arc<dyn Microphones>,
        name_part: Option<String>,
        chosen: Option<(DeviceId, String)>,
    },
    Open {
        microphones: Arc<dyn Microphones>,
        device: CaptureDevice,
        allow_effects: bool,
    },
}

pub enum MicrophoneAnswer {
    Found(Result<CaptureDevice, Refusal>),
    Opened(Result<Opened, Refusal>),
}

impl MicrophoneJob {
    pub fn run(self) -> MicrophoneAnswer {
        match self {
            Self::Find { microphones, name_part, chosen } => {
                let found = microphones
                    .list()
                    .map_err(Refusal::NotListed)
                    .and_then(|devices| find(&devices, name_part.as_deref(), chosen));
                MicrophoneAnswer::Found(found)
            }
            Self::Open { microphones, device, allow_effects } => {
                MicrophoneAnswer::Opened(microphones.open(&device, allow_effects))
            }
        }
    }
}

fn find(
    devices: &[CaptureDevice],
    name_part: Option<&str>,
    chosen: Option<(DeviceId, String)>,
) -> Result<CaptureDevice, Refusal> {
    let found = match chosen {
        Some((id, name)) => find_again(devices, &id, &name),
        None => choose_device(devices, name_part),
    };

    found.cloned()
}

impl Recorder {
    pub fn new(setup: Setup, now: Instant) -> Self {
        let disk = Disk::new(setup.out.clone());
        disk.order(Order::Count);

        Self {
            setup,
            device: Device::Wanted,
            chosen: None,
            refusal: None,
            look_at: now,
            is_asking: false,
            changed_meanwhile: false,
            tape: Tape::new(),
            block: vec![0.0; BLOCK_SAMPLES],
            heard_level: HeardLevel::default(),
            loud_at: 0,
            disk,
            label: None,
            counts: Counts::default(),
            facts: None,
            pressed: None,
            notice: None,
            last: LastTake::None,
            last_is_new: false,
            presses: 0,
            status: Settled::new(Status::Opening { name: None }),
        }
    }

    pub fn out(&self) -> &Path {
        &self.setup.out
    }

    pub fn name_part(&self) -> Option<&str> {
        self.setup.name_part.as_deref()
    }

    pub fn disk(&self) -> &Disk {
        &self.disk
    }

    pub fn status(&self) -> &Status {
        self.status.shown()
    }

    pub fn label(&self) -> Label {
        self.label.unwrap_or(Label::Typing)
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub fn last(&self) -> &LastTake {
        &self.last
    }

    /// Did the last press save or delete something?
    pub fn last_is_new(&self) -> bool {
        self.last_is_new
    }

    /// Counts the presses that can have a result.
    pub fn presses(&self) -> usize {
        self.presses
    }

    pub fn pressed(&self) -> Option<Pressed> {
        self.pressed
    }

    pub fn is_taking(&self) -> bool {
        self.tape.is_taking()
    }

    pub fn can_choose(&self) -> bool {
        !self.is_taking()
    }

    /// Start and the three lengths need the same.
    pub fn can_record(&self) -> bool {
        matches!(self.device, Device::Open { .. }) && !self.is_taking() && self.pressed.is_none()
    }

    pub fn has_undo(&self) -> bool {
        matches!(self.last, LastTake::Saved(_))
    }

    pub fn can_undo(&self) -> bool {
        self.has_undo() && !self.is_taking() && self.pressed.is_none()
    }

    pub fn progress(&self, label: Label) -> Progress {
        let place = label as usize;

        Progress {
            count: self.counts[place],
            minutes_asked: MINUTES_ASKED[place],
            needs_takes: label != Label::SpeechTypingTest,
        }
    }

    pub fn time(&self) -> Option<ShownTime> {
        match self.status() {
            Status::Recording { .. } => {
                let samples = self.tape.take_length_samples().unwrap_or(0);
                Some(ShownTime::OfTake { samples })
            }
            Status::Silent { .. } | Status::Listening { .. } => {
                let samples = self.tape.reach_samples();
                Some(ShownTime::InMemory { samples })
            }
            _ => None,
        }
    }

    /// Nothing while no microphone is open. Starts to count again after every call.
    pub fn take_heard_level(&mut self) -> Option<HeardLevel> {
        let heard = std::mem::take(&mut self.heard_level);
        matches!(self.device, Device::Open { .. }).then_some(heard)
    }

    /// Call it many times a second, also while nobody sees the window.
    pub fn look(&mut self, now: Instant) {
        self.hear(now);
        if self.tape.take_is_full() {
            self.end_take(Some(Notice::ReachedLongest));
        } else if self.tape.take_sound_samples() >= FLUSH_SAMPLES {
            self.disk.order(Order::Write(self.tape.take_sound()));
        }

        self.settle(now);
    }

    fn settle(&mut self, now: Instant) {
        let status = self.status_now();
        if status.is_take() || self.status.shown().is_take() {
            self.status = Settled::new(status);
        } else {
            self.status.see(status, now);
        }
    }

    fn status_now(&self) -> Status {
        let is_silent = self.tape.heard() - self.loud_at >= in_samples(SILENT_AFTER);
        if self.is_taking() {
            return match self.tape.take_length_samples() {
                Some(_) => Status::Recording { is_silent },
                None => Status::GetReady,
            };
        }
        if let Some(refusal) = &self.refusal {
            return Status::Refused(refusal.clone());
        }

        match &self.device {
            Device::Wanted => Status::Opening { name: None },
            Device::Found(device) => Status::Opening { name: Some(device.name.clone()) },
            Device::Open { name, .. } if is_silent => Status::Silent { name: name.clone() },
            Device::Open { name, .. } => Status::Listening { name: name.clone() },
        }
    }

    fn hear(&mut self, now: Instant) {
        let Device::Open { name, opened, gaps } = &mut self.device else {
            return;
        };

        let error = loop {
            // Order matters: what arrived before the stream ended is still in its queue.
            let state = opened.sound.state();
            let count = opened.sound.read(&mut self.block);
            if count == 0 {
                match state {
                    StreamState::Failed(error) => break error,
                    StreamState::Stopped => break DeviceError::Stalled,
                    StreamState::Starting | StreamState::Running => return,
                }
            }

            let samples = &self.block[..count];
            let new_gaps = opened.sound.gaps();
            self.tape.hear(samples, new_gaps.saturating_sub(*gaps));
            *gaps = new_gaps;
            self.heard_level.note(samples);
            let mut level = Level::default();
            level.note(samples);
            if !level.is_silent() {
                self.loud_at = self.tape.heard();
            }
        };
        let name = name.clone();
        self.lose_microphone(name, error, now);
    }

    fn lose_microphone(&mut self, name: String, error: DeviceError, now: Instant) {
        self.device = Device::Wanted;
        self.refusal = Some(Refusal::of_open(&name, error));
        self.look_at = now;
        self.end_take(Some(Notice::MicrophoneLeft { name, was_too_short: false }));
        self.tape.start_over();
    }

    /// Gives the next question for the system, but only one at a time.
    pub fn take_microphone_job(&mut self, now: Instant) -> Option<MicrophoneJob> {
        if self.is_asking {
            return None;
        }

        let microphones = Arc::clone(&self.setup.microphones);
        let job = match &self.device {
            Device::Wanted if now >= self.look_at => MicrophoneJob::Find {
                microphones,
                name_part: self.setup.name_part.clone(),
                chosen: self.chosen.clone(),
            },
            Device::Found(device) => MicrophoneJob::Open {
                microphones,
                device: device.clone(),
                allow_effects: self.setup.allow_effects,
            },
            Device::Wanted | Device::Open { .. } => return None,
        };
        self.is_asking = true;
        self.changed_meanwhile = false;

        Some(job)
    }

    pub fn microphone_answered(&mut self, answer: MicrophoneAnswer, now: Instant) {
        self.is_asking = false;
        match answer {
            MicrophoneAnswer::Found(Ok(device)) => {
                if !self.was_refused_at_opening() {
                    self.refusal = None;
                }
                self.chosen = Some((device.id.clone(), device.name.clone()));
                self.device = Device::Found(device);
            }
            MicrophoneAnswer::Opened(Ok(opened)) => {
                let name = self.chosen.as_ref().map(|(_, name)| name.clone());
                self.refusal = None;
                self.tape.start_over();
                self.loud_at = self.tape.heard();
                self.device = Device::Open {
                    name: name.unwrap_or_default(),
                    gaps: opened.sound.gaps(),
                    opened,
                };
            }
            MicrophoneAnswer::Found(Err(refusal)) | MicrophoneAnswer::Opened(Err(refusal)) => {
                self.device = Device::Wanted;
                self.refusal = Some(refusal);
                let wait = if self.changed_meanwhile {
                    Duration::ZERO
                } else {
                    SETUP_LOOK
                };
                self.look_at = now + wait;
            }
        }
        self.settle(now);
    }

    /// A microphone that didn't open keeps its reason until it does, or the line would flicker.
    fn was_refused_at_opening(&self) -> bool {
        matches!(
            self.refusal,
            Some(
                Refusal::WrongFormat { .. }
                    | Refusal::OursInstalled { .. }
                    | Refusal::InstallUnknown { .. }
                    | Refusal::NoRawMode { .. }
                    | Refusal::NotOpened { .. }
            )
        )
    }

    pub fn devices_changed(&mut self, now: Instant) {
        self.look_at = now;
        self.changed_meanwhile = true;
    }

    pub fn press(&mut self, press: Press, now: Instant) {
        self.hear(now);
        self.tape.press(press);
    }

    /// The end of a drag or of a menu can swallow the event of the button that goes up.
    pub fn mouse_is_up(&mut self, now: Instant) {
        if self.tape.is_held() {
            self.press(Press::MouseUp, now);
        }
    }

    pub fn came_to_front(&mut self, now: Instant) {
        self.hear(now);
        self.tape.came_to_front();
        self.disk.order(Order::Count);
    }

    pub fn choose(&mut self, label: Label) {
        if self.can_choose() {
            self.label = Some(label);
        }
    }

    /// A press without the mouse and the keys, such as one of a screen reader, counts too.
    fn begin_press(&mut self, now: Instant) {
        self.press(Press::Key, now);
        self.notice = None;
        self.last_is_new = false;
        self.presses += 1;
    }

    pub fn start(&mut self, now: Instant) {
        if !self.can_record() {
            return;
        }

        self.begin_press(now);
        // The microphone may have left in this very moment.
        let Device::Open { opened, .. } = &self.device else {
            return;
        };
        let label = self.label();
        self.facts = Some(TakeFacts { label, effects: opened.effects, losses: 0 });
        let begins_at = self.wall_time() + PRESS_MARGIN;
        let path = recording_path(&self.setup.out, label, begins_at.datetime());
        self.disk.order(Order::StartTake(path));
        self.tape.start_take();
        self.settle(now);
    }

    pub fn stop(&mut self, now: Instant) {
        if self.is_taking() {
            self.press(Press::Key, now);
            self.end_take(None);
            self.settle(now);
        }
    }

    fn end_take(&mut self, notice: Option<Notice>) {
        let Some(end) = self.tape.stop_take() else {
            return;
        };

        self.pressed = Some(Pressed::Stop);
        if end.is_too_short() {
            self.disk.order(Order::DiscardTake);
            self.notice = Some(match notice {
                Some(Notice::MicrophoneLeft { name, .. }) => {
                    Notice::MicrophoneLeft { name, was_too_short: true }
                }
                _ => Notice::TakeTooShort { samples: end.length_samples },
            });
        } else {
            self.note_losses(end.losses);
            self.disk.order(Order::Write(end.rest));
            self.disk.order(Order::FinishTake);
            self.notice = notice;
        }
    }

    fn note_losses(&mut self, losses: usize) {
        if let Some(facts) = &mut self.facts {
            facts.losses = losses;
        }
    }

    /// Saves the last sound in memory, as long as one of `KEEP_LENGTHS` says.
    pub fn keep(&mut self, length: usize, now: Instant) {
        if !self.can_record() {
            return;
        }

        self.begin_press(now);
        let Device::Open { opened, .. } = &self.device else {
            return;
        };
        let effects = opened.effects;
        let piece = match self.tape.keep(KEEP_LENGTHS[length]) {
            Ok(piece) => piece,
            Err(TooShort(samples)) => {
                self.notice = Some(Notice::KeepTooShort { samples });
                return;
            }
        };

        let label = self.label();
        let age_samples = self.tape.heard() - piece.from;
        let age = Duration::from_nanos(age_samples * 1_000_000_000 / u64::from(STREAM_RATE_HZ));
        let began_at = self.wall_time() - age;
        let path = recording_path(&self.setup.out, label, began_at.datetime());
        self.facts = Some(TakeFacts { label, effects, losses: piece.losses });
        self.pressed = Some(Pressed::Keep(length));
        self.disk
            .order(Order::Save { path, samples: piece.samples });
    }

    fn wall_time(&self) -> ZonedDateTime {
        (self.setup.wall_clock)()
    }

    pub fn undo(&mut self, now: Instant) {
        if !self.can_undo() {
            return;
        }
        let LastTake::Saved(kept) = &self.last else {
            return;
        };

        let path = kept.saved.path.clone();
        self.begin_press(now);
        self.pressed = Some(Pressed::Undo);
        self.disk.order(Order::Delete(path));
    }

    pub fn disk_answered(&mut self, answers: Vec<Answer>) {
        for answer in answers {
            if !matches!(answer, Answer::Counted(_)) {
                self.pressed = None;
            }
            match answer {
                Answer::Counted(counts) => self.count(counts),
                Answer::TakeRefused => {
                    self.tape.refuse_take();
                    self.notice = Some(Notice::StartRefused);
                }
                Answer::TakeDiscarded => {}
                Answer::TakeCutOff(saved) => {
                    if let Some(end) = self.tape.stop_take() {
                        self.note_losses(end.losses);
                    }
                    self.notice = Some(Notice::CutOff);
                    if let Some(saved) = saved {
                        self.remember(saved);
                    }
                }
                Answer::TakeSaved(saved) => self.remember(saved),
                Answer::Saved(saved) => {
                    self.tape.kept();
                    self.remember(saved);
                }
                Answer::SaveRefused => {
                    // Without the sound the way out is a new take.
                    let is_there = self.tape.keep_refused();
                    self.notice = Some(if is_there {
                        Notice::KeepRefused
                    } else {
                        Notice::StartRefused
                    });
                }
                Answer::Deleted => self.forget(|file| LastTake::Deleted { file }),
                Answer::WasGone => self.forget(|file| LastTake::WasGone { file }),
                Answer::DeleteRefused => {
                    if let LastTake::Saved(kept) = &self.last {
                        self.notice = Some(Notice::UndoRefused { file: kept.file() });
                    }
                }
            }
        }
    }

    fn count(&mut self, counts: Counts) {
        self.counts = counts;
        if self.label.is_none() {
            let missing = |label: &Label| !self.progress(*label).has_its_minutes();
            let first = Label::ALL.into_iter().find(missing);
            self.label = Some(first.unwrap_or(Label::Typing));
        }
    }

    fn remember(&mut self, saved: SavedTake) {
        let Some(facts) = self.facts.take() else {
            return;
        };

        if self.notice.is_none() && saved.level.clipped_samples > 0 {
            self.notice = Some(Notice::TooLoud);
        }
        self.last = LastTake::Saved(KeptTake {
            label: facts.label,
            saved,
            losses: facts.losses,
            effects: facts.effects,
        });
        self.last_is_new = true;
        self.disk.order(Order::Count);
    }

    fn forget(&mut self, now_it_is: impl FnOnce(String) -> LastTake) {
        if let LastTake::Saved(kept) = &self.last {
            self.last = now_it_is(kept.file());
            self.last_is_new = true;
            self.disk.order(Order::Count);
        }
    }

    /// Saves a take that runs, as Stop does, and lets go of the microphone.
    pub fn close(&mut self, now: Instant) {
        self.stop(now);
        self.device = Device::Wanted;
        self.look_at = now + SETUP_LOOK;
        self.disk.work();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::ops::Range;
    use std::rc::Rc;

    use jiff::civil::date;
    use jiff::tz::TimeZone;

    use super::*;
    use crate::record::take::Take;
    use crate::record::test_folder::{Folder, read_back};
    use crate::ui::recorder::fake_microphones::{FakeMicrophones, MICROPHONE, microphone};
    use crate::ui::tokens::STATUS_SETTLE;

    const LOOK_SAMPLES: u64 = 2_400;
    const QUARTER: usize = 0;
    const MINUTE: usize = 1;

    /// The recorder with a microphone, a disk and a clock that only move when a test says so.
    struct Desk {
        recorder: Recorder,
        microphones: FakeMicrophones,
        folder: Folder,
        started_at: Instant,
        played: Rc<Cell<u64>>,
        loudness: f32,
    }

    impl Desk {
        fn new(name: &str) -> Self {
            Self::with(name, None, |_| {})
        }

        fn with(
            name: &str,
            name_part: Option<&str>,
            prepare: impl FnOnce(&FakeMicrophones),
        ) -> Self {
            let microphones = FakeMicrophones::default();
            prepare(&microphones);
            let folder = Folder::new(name);
            let played = Rc::new(Cell::new(0));
            let started_at = Instant::now();
            let clock = Rc::clone(&played);
            let wall_clock = move || {
                let noon = date(2026, 12, 27).at(12, 0, 0, 0);
                let start = noon.to_zoned_datetime(TimeZone::UTC).unwrap();
                start + time_of(clock.get())
            };
            let setup = Setup {
                name_part: name_part.map(str::to_owned),
                allow_effects: false,
                out: folder.path().to_owned(),
                microphones: Arc::new(microphones.clone()),
                wall_clock: Box::new(wall_clock),
            };
            let recorder = Recorder::new(setup, started_at);
            let mut desk = Self {
                recorder,
                microphones,
                folder,
                started_at,
                played,
                loudness: 0.1,
            };
            desk.do_jobs();

            desk
        }

        fn now(&self) -> Instant {
            self.started_at + time_of(self.played.get())
        }

        fn do_jobs(&mut self) {
            while let Some(job) = self.recorder.take_microphone_job(self.now()) {
                let answer = job.run();
                self.recorder.microphone_answered(answer, self.now());
            }
            self.do_disk();
        }

        fn do_disk(&mut self) {
            while self.recorder.disk().has_work() {
                let answers = self.recorder.disk().clone().work();
                self.recorder.disk_answered(answers);
            }
        }

        /// Lets the microphone hear so many seconds, without the disk.
        fn hear_only(&mut self, seconds: u64) {
            let looks = in_samples(Duration::from_secs(seconds)) / LOOK_SAMPLES;
            for _ in 0..looks {
                self.microphones
                    .play(&[self.loudness; LOOK_SAMPLES as usize]);
                self.played.set(self.played.get() + LOOK_SAMPLES);
                self.recorder.look(self.now());
            }
        }

        fn hear(&mut self, seconds: u64) {
            for _ in 0..seconds {
                self.hear_only(1);
                self.do_jobs();
            }
        }

        fn start(&mut self) {
            let now = self.now();
            self.recorder.start(now);
            self.do_disk();
        }

        fn stop(&mut self) {
            let now = self.now();
            self.recorder.stop(now);
            self.do_disk();
        }

        fn keep(&mut self, length: usize) {
            let now = self.now();
            self.recorder.keep(length, now);
            self.do_disk();
        }

        fn undo(&mut self) {
            let now = self.now();
            self.recorder.undo(now);
            self.do_disk();
        }

        fn last(&self) -> &KeptTake {
            match self.recorder.last() {
                LastTake::Saved(kept) => kept,
                last => panic!("{last:?}, {:?}", self.recorder.notice()),
            }
        }

        fn last_seconds(&self) -> u64 {
            self.last().saved.length_samples / u64::from(STREAM_RATE_HZ)
        }

        fn files(&self) -> Vec<String> {
            let mut files = Vec::new();
            for label in Label::ALL {
                let folder = fs::read_dir(self.folder.path().join(label.to_string()));
                for file in folder.into_iter().flatten().flatten() {
                    files.push(file.file_name().into_string().unwrap());
                }
            }

            files
        }
    }

    fn time_of(samples: u64) -> Duration {
        Duration::from_nanos(samples * 1_000_000_000 / u64::from(STREAM_RATE_HZ))
    }

    #[test]
    fn a_take_from_start_to_stop_is_saved_as_the_terminal_does_it() {
        let mut desk = Desk::new("window-start-stop");
        desk.hear(10);
        desk.recorder.choose(Label::Speech);
        desk.start();
        assert!(!desk.recorder.can_choose() && !desk.recorder.can_record());
        assert_eq!(*desk.recorder.status(), Status::GetReady);
        desk.hear(60);
        assert_eq!(
            *desk.recorder.status(),
            Status::Recording { is_silent: false }
        );
        desk.stop();

        let kept = desk.last();
        // Pressed at 12:00:10, and the sound begins a second later.
        assert_eq!(kept.file(), "speech_2026-12-27_12-00-11.wav");
        assert_eq!(
            kept.saved.path.parent().unwrap().file_name().unwrap(),
            "speech"
        );
        assert_eq!(kept.saved.length_samples, 58 * 48_000);
        let (spec, samples) = read_back(&kept.saved.path);
        assert_eq!(
            (spec.channels, spec.sample_rate, spec.bits_per_sample),
            (1, 48_000, 32)
        );
        assert_eq!(samples.len(), 58 * 48_000);
        assert_eq!(desk.recorder.notice(), None);
        assert_eq!(desk.recorder.progress(Label::Speech).count.takes, 1);
        assert_eq!(desk.recorder.progress(Label::Speech).count.seconds, 58.0);
    }

    #[test]
    fn a_running_take_is_on_the_disk_up_to_the_last_second() {
        let mut desk = Desk::new("window-flushed");
        desk.start();
        desk.hear(30);

        let file = desk.files().pop().unwrap();
        let (_, samples) = read_back(&desk.folder.path().join("typing").join(file));
        let seconds = samples.len() / 48_000;
        assert!((27..=28).contains(&seconds), "{seconds} s are there");
        assert_eq!(
            desk.recorder.progress(Label::Typing).count,
            Count::default()
        );
    }

    #[test]
    fn the_last_fifteen_seconds_are_saved_under_the_chosen_label() {
        let mut desk = Desk::new("window-keep");
        desk.hear(40);
        desk.recorder.choose(Label::Mouse);
        desk.keep(QUARTER);

        assert_eq!(desk.last_seconds(), 15);
        // Kept at 12:00:40, less the margin and the 15 s.
        assert_eq!(desk.last().file(), "mouse_2026-12-27_12-00-24.wav");

        desk.hear(20);
        desk.keep(MINUTE);
        assert_eq!(desk.last_seconds(), 18);
        assert_eq!(desk.files().len(), 2);
    }

    #[test]
    fn a_name_that_the_terminal_already_took_does_not_stop_a_take() {
        let mut desk = Desk::new("window-same-second");
        let typing = desk.folder.path().join("typing");
        for name in ["12-00-24", "12-00-41"] {
            let path = typing.join(format!("typing_2026-12-27_{name}.wav"));
            Take::save(&path, &[0.5; 48_000]).unwrap();
        }

        desk.hear(40);
        desk.keep(QUARTER);
        assert_eq!(desk.recorder.notice(), None);
        assert_eq!(desk.last().file(), "typing_2026-12-27_12-00-24_2.wav");
        assert_eq!(desk.last_seconds(), 15);

        desk.start();
        desk.hear(10);
        desk.stop();
        assert_eq!(desk.last().file(), "typing_2026-12-27_12-00-41_2.wav");
        let older = typing.join("typing_2026-12-27_12-00-24.wav");
        assert_eq!(read_back(&older).1, [0.5; 48_000]);
        assert_eq!(desk.recorder.progress(Label::Typing).count.takes, 4);
    }

    #[test]
    fn a_stretch_that_is_too_short_is_not_saved_and_says_so() {
        let mut desk = Desk::new("window-short");
        desk.hear(5);
        desk.keep(QUARTER);
        let expected = Notice::KeepTooShort { samples: 3 * 48_000 };
        assert_eq!(desk.recorder.notice(), Some(&expected));

        desk.start();
        assert_eq!(desk.recorder.notice(), None);
        desk.hear(4);
        desk.stop();
        let expected = Notice::TakeTooShort { samples: 2 * 48_000 };
        assert_eq!(desk.recorder.notice(), Some(&expected));
        assert_eq!(desk.files(), [""; 0]);
        assert!(desk.recorder.can_record());
    }

    #[test]
    fn undo_deletes_the_last_take_and_nothing_older() {
        let mut desk = Desk::new("window-undo");
        desk.hear(30);
        desk.keep(QUARTER);
        let first = desk.last().file();
        desk.hear(30);
        desk.keep(QUARTER);
        let second = desk.last().file();
        desk.hear(1);

        desk.undo();
        assert_eq!(*desk.recorder.last(), LastTake::Deleted { file: second });
        assert_eq!(desk.recorder.progress(Label::Typing).count.takes, 1);
        assert!(!desk.recorder.has_undo());

        desk.undo();
        assert_eq!(desk.files(), [first]);
    }

    #[test]
    fn undo_says_so_when_the_file_is_gone_already() {
        let mut desk = Desk::new("window-gone");
        desk.hear(30);
        desk.keep(QUARTER);
        let kept = desk.last().clone();
        fs::remove_file(&kept.saved.path).unwrap();

        desk.undo();

        let file = kept.file();
        assert_eq!(*desk.recorder.last(), LastTake::WasGone { file });
    }

    #[test]
    fn a_folder_that_cannot_be_written_loses_nothing_from_memory() {
        let mut desk = Desk::new("window-refused");
        let folder = desk.folder.path().to_owned();
        fs::write(&folder, b"a file where the folder should be").unwrap();
        desk.hear(30);

        desk.keep(QUARTER);
        assert_eq!(desk.recorder.notice(), Some(&Notice::KeepRefused));
        desk.hear(20);
        desk.start();
        assert_eq!(desk.recorder.notice(), Some(&Notice::StartRefused));
        assert!(!desk.recorder.is_taking());

        fs::remove_file(&folder).unwrap();
        desk.hear(20);
        desk.keep(QUARTER);
        assert_eq!(desk.last_seconds(), 15);
        assert_eq!(desk.last().file(), "typing_2026-12-27_12-00-14.wav");
    }

    #[test]
    fn a_stretch_that_is_refused_after_the_microphone_left_is_not_promised_again() {
        let mut desk = Desk::new("window-left-refused");
        fs::write(desk.folder.path(), b"a file where the folder should be").unwrap();
        desk.hear(30);
        let now = desk.now();
        desk.recorder.keep(QUARTER, now);
        desk.microphones.unplug();
        desk.hear_only(1);
        desk.do_disk();
        fs::remove_file(desk.folder.path()).unwrap();

        assert_eq!(desk.recorder.notice(), Some(&Notice::StartRefused));
    }

    #[test]
    fn a_second_press_waits_until_the_disk_is_done() {
        let mut desk = Desk::new("window-busy");
        desk.hear(30);
        let now = desk.now();
        desk.recorder.keep(QUARTER, now);
        assert_eq!(desk.recorder.pressed(), Some(Pressed::Keep(QUARTER)));
        desk.recorder.keep(QUARTER, now);
        desk.recorder.start(now);
        assert!(!desk.recorder.is_taking());

        desk.do_disk();
        assert_eq!(desk.recorder.pressed(), None);
        assert_eq!(desk.files().len(), 1);
    }

    #[test]
    fn a_disk_that_takes_no_more_ends_the_take_and_keeps_what_it_has() {
        let mut desk = Desk::new("window-cut");
        desk.start();
        desk.hear(20);
        let saved = SavedTake {
            path: PathBuf::from("typing.wav"),
            length_samples: 480_000,
            level: Level { peak_linear: 0.1, clipped_samples: 0 },
        };

        desk.recorder
            .disk_answered(vec![Answer::TakeCutOff(Some(saved))]);

        assert!(!desk.recorder.is_taking());
        assert_eq!(desk.recorder.notice(), Some(&Notice::CutOff));
        assert_eq!(desk.last_seconds(), 10);
        assert!(desk.recorder.can_record());
    }

    #[test]
    fn a_microphone_that_goes_away_ends_the_take_and_comes_back_by_itself() {
        let mut desk = Desk::new("window-unplugged");
        desk.start();
        desk.hear(30);
        desk.microphones.unplug();
        desk.hear_only(1);
        desk.do_jobs();

        let left = Notice::MicrophoneLeft { name: MICROPHONE.to_owned(), was_too_short: false };
        assert_eq!(desk.recorder.notice(), Some(&left));
        assert_eq!(desk.last_seconds(), 28);
        let gone = Refusal::Gone { name: MICROPHONE.to_owned() };
        assert_eq!(*desk.recorder.status(), Status::Refused(gone));
        assert!(!desk.recorder.can_record() && desk.recorder.can_choose());

        let twin = "Microphone (Another)";
        let devices = vec![microphone(twin, true), microphone(MICROPHONE, false)];
        desk.microphones.connect(devices);
        let now = desk.now();
        desk.recorder.devices_changed(now);
        desk.do_jobs();
        desk.hear(1);
        let back = Status::Listening { name: MICROPHONE.to_owned() };
        assert_eq!(*desk.recorder.status(), back);
        assert!(desk.recorder.can_record());
    }

    #[test]
    fn the_window_refuses_while_our_chain_is_installed_and_asks_again() {
        let ours = Refusal::OursInstalled { name: MICROPHONE.to_owned() };
        let mut desk = Desk::with("window-installed", None, |microphones| {
            microphones.refuse(Some(ours.clone()));
        });
        desk.hear_only(1);
        assert_eq!(*desk.recorder.status(), Status::Refused(ours));
        desk.start();
        desk.keep(QUARTER);
        assert_eq!(desk.recorder.presses(), 0);
        assert_eq!(desk.files(), [""; 0]);
        assert_eq!(desk.microphones.opens(), 1);

        desk.hear(6);
        assert_eq!(desk.microphones.opens(), 2);
        desk.microphones.refuse(None);
        desk.hear(6);
        assert!(desk.recorder.can_record());
    }

    #[test]
    fn a_name_that_fits_two_microphones_is_refused_with_both() {
        let mut desk = Desk::with("window-two", Some("mic"), |microphones| {
            microphones.connect(vec![microphone("Mic 1", true), microphone("Mic 2", false)]);
        });
        desk.hear_only(1);

        let several = Refusal::SeveralFit {
            name_part: "mic".to_owned(),
            names: vec!["Mic 1".to_owned(), "Mic 2".to_owned()],
        };
        assert_eq!(*desk.recorder.status(), Status::Refused(several));
        assert_eq!(desk.microphones.opens(), 0);
    }

    #[test]
    fn silence_is_said_after_three_seconds_also_in_a_take() {
        let mut desk = Desk::new("window-silent");
        desk.hear(5);
        desk.loudness = 0.0;
        desk.hear(2);
        assert!(matches!(desk.recorder.status(), Status::Listening { .. }));
        desk.hear(2);
        assert!(matches!(desk.recorder.status(), Status::Silent { .. }));

        desk.start();
        desk.hear(10);
        assert_eq!(
            *desk.recorder.status(),
            Status::Recording { is_silent: true }
        );
        desk.stop();
        assert!(desk.last().saved.level.is_silent());
    }

    #[test]
    fn a_new_status_waits_a_moment_but_a_take_shows_at_once() {
        let mut desk = Desk::new("window-settle");
        let opening = Status::Opening { name: None };
        assert_eq!(*desk.recorder.status(), opening);
        let now = desk.now();
        desk.recorder.look(now + STATUS_SETTLE / 2);
        assert_eq!(*desk.recorder.status(), opening);
        desk.recorder.look(now + STATUS_SETTLE);
        assert!(matches!(desk.recorder.status(), Status::Listening { .. }));
    }

    #[test]
    fn a_take_knows_what_is_wrong_with_it() {
        let mut desk = Desk::with("window-flaws", None, |microphones| {
            microphones.have_effects(Effects::Ours);
        });
        desk.hear(10);
        desk.microphones.lose_sound();
        desk.hear(1);
        desk.loudness = 1.0;
        desk.hear(10);
        desk.keep(QUARTER);

        let kept = desk.last();
        assert_eq!((kept.losses, kept.effects), (1, Effects::Ours));
        assert!(kept.saved.level.clipped_samples > 0);
        assert_eq!(desk.recorder.notice(), Some(&Notice::TooLoud));
    }

    #[test]
    fn closing_saves_the_take_that_runs() {
        let mut desk = Desk::new("window-closed");
        desk.hear(10);
        desk.start();
        desk.hear_only(20);

        let now = desk.now();
        desk.recorder.close(now);

        let path = desk.folder.path().join("typing").join(&desk.files()[0]);
        assert_eq!(read_back(&path).1.len(), 18 * 48_000);
    }

    #[test]
    fn the_first_label_without_its_minutes_is_chosen() {
        let desk = Desk::new("window-first-label");
        assert_eq!(desk.recorder.label(), Label::Typing);

        let mut desk = Desk::new("window-second-label");
        let full = Count { seconds: 900.0, takes: 1 };
        desk.recorder.label = None;
        let mut counts = Counts::default();
        counts[0] = full;
        desk.recorder.disk_answered(vec![Answer::Counted(counts)]);
        assert_eq!(desk.recorder.label(), Label::Mouse);

        desk.recorder
            .disk_answered(vec![Answer::Counted([full; 6])]);
        assert_eq!(desk.recorder.label(), Label::Mouse, "it changed a choice");
    }

    #[test]
    fn no_two_files_share_a_moment_whatever_is_pressed() {
        let mut desk = Desk::new("window-moments");
        for (index, seconds) in [30, 9, 40, 12, 8, 25, 61].into_iter().enumerate() {
            desk.hear(seconds);
            match index % 3 {
                0 => desk.keep(MINUTE),
                1 => desk.start(),
                _ => desk.stop(),
            }
        }
        desk.hear(9);
        desk.stop();

        let mut moments = Vec::new();
        for name in desk.files() {
            let (_, samples) = read_back(&desk.folder.path().join("typing").join(&name));
            let clock: Vec<usize> = name[name.len() - 12..name.len() - 4]
                .split('-')
                .map(|part| part.parse().unwrap())
                .collect();
            let begin = (clock[0] * 60 + clock[1]) * 60 + clock[2];
            moments.push(begin..begin + samples.len() / 48_000);
        }
        moments.sort_by_key(|moment: &Range<usize>| moment.start);
        assert!(moments.len() > 2, "{moments:?}");
        for pair in moments.windows(2) {
            assert!(pair[0].end <= pair[1].start, "{moments:?}");
        }
    }
}
