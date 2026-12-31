//! What the recorder window heard and has not saved. Places are counted in samples heard so far.

use std::collections::VecDeque;
use std::iter;
use std::ops::Range;
use std::time::Duration;

use mic_settings_devices::STREAM_RATE_HZ;

use crate::record::MAX_MINUTES;

/// Left out of a take before and after a press.
pub const PRESS_MARGIN: Duration = Duration::from_secs(1);
/// A shorter take is not saved.
pub const TAKE_LEAST: Duration = Duration::from_secs(5);
/// Presses closer than this belong together: a margin, the shortest take and a margin.
pub const PRESS_RUN: Duration = Duration::from_secs(7);
pub const MEMORY: Duration = Duration::from_mins(5);
pub const TAKE_LONGEST: Duration = Duration::from_mins(MAX_MINUTES as u64);

const MARGIN_SAMPLES: u64 = in_samples(PRESS_MARGIN);
const LEAST_SAMPLES: u64 = in_samples(TAKE_LEAST);
const RUN_SAMPLES: u64 = in_samples(PRESS_RUN);
const MEMORY_SAMPLES: u64 = in_samples(MEMORY);
const LONGEST_SAMPLES: u64 = in_samples(TAKE_LONGEST);
/// The end that a press takes away, so that the longest stretch is still whole after it.
const SPARE_SAMPLES: u64 = RUN_SAMPLES + MARGIN_SAMPLES;
const CAPACITY_SAMPLES: usize = (MEMORY_SAMPLES + SPARE_SAMPLES) as usize;

pub const fn in_samples(time: Duration) -> u64 {
    time.as_secs() * STREAM_RATE_HZ as u64
}

/// What the user did in the window. We hear all of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    MouseDown,
    MouseUp,
    Key,
}

/// Presses that follow each other so closely that no take fits between them.
#[derive(Clone, Copy, Debug)]
struct Run {
    first: u64,
    last: u64,
    is_held: bool,
}

/// Whether the sound before a run has to outlive it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    No,
    Saving,
    /// The disk refused it, so the user may press again.
    Refused,
}

#[derive(Clone, Copy, Debug)]
struct RunningTake {
    begin: u64,
    /// Comes back when the disk refuses the file.
    run_before: Option<Run>,
}

/// Sound without a hole, and the place where it begins. That one may still be ahead of us.
#[derive(Default)]
struct Stretch {
    from: u64,
    samples: VecDeque<f32>,
}

impl Stretch {
    fn len(&self) -> u64 {
        self.samples.len() as u64
    }

    fn end(&self) -> u64 {
        self.from + self.len()
    }

    fn restart(&mut self, from: u64) {
        self.samples.clear();
        self.from = from;
    }

    /// Skips what lies before the stretch, and lets go of its front when it is full.
    fn hear(&mut self, starts_at: u64, samples: &[f32]) {
        let early = self.end().saturating_sub(starts_at) as usize;
        let Some(new) = samples.get(early..) else {
            return;
        };

        let too_many = (self.samples.len() + new.len()).saturating_sub(CAPACITY_SAMPLES);
        self.drop_front(too_many);
        self.samples.extend(new);
    }

    fn drop_front(&mut self, count: usize) {
        self.samples.drain(..count);
        self.from += count as u64;
    }

    fn cut_end(&mut self, end: u64) {
        let left = end.saturating_sub(self.from) as usize;
        self.samples.truncate(left);
    }

    /// Two slices, because one by one takes far too long for minutes of sound.
    fn copy(&self, range: Range<usize>) -> Vec<f32> {
        let (first, second) = self.samples.as_slices();
        let in_second = |place: usize| place.saturating_sub(first.len());
        let mut copy = Vec::with_capacity(range.len());
        copy.extend_from_slice(&first[range.start.min(first.len())..range.end.min(first.len())]);
        copy.extend_from_slice(&second[in_second(range.start)..in_second(range.end)]);

        copy
    }

    fn take_front(&mut self, end: u64) -> Vec<f32> {
        let count = end.saturating_sub(self.from).min(self.len()) as usize;
        let taken = self.copy(0..count);
        self.drop_front(count);

        taken
    }
}

/// Sound that may be saved: no press is in it, and nobody else has it.
#[derive(Debug, PartialEq)]
pub struct Piece {
    pub from: u64,
    pub samples: Vec<f32>,
    /// How often sound was lost in it.
    pub losses: usize,
}

/// How a take ended, with the sound that was still held back.
#[derive(Debug, PartialEq)]
pub struct TakeEnd {
    pub rest: Vec<f32>,
    pub length_samples: u64,
    pub losses: usize,
}

impl TakeEnd {
    pub fn is_too_short(&self) -> bool {
        self.length_samples < LEAST_SAMPLES
    }
}

/// So many samples are new, and that is too few.
#[derive(Debug, PartialEq, Eq)]
pub struct TooShort(pub u64);

pub struct Tape {
    heard: u64,
    /// Unsaved sound from before the run. It stays whole as long as the run goes on.
    memory: Stretch,
    /// Where earlier runs were in the memory, in order. Only silence is there now.
    holes: Vec<Range<u64>>,
    /// Everything since the last press, or all of a take that isn't on the disk yet.
    since: Stretch,
    run: Option<Run>,
    hold: Hold,
    /// When the window came to the front.
    active_at: Option<u64>,
    take: Option<RunningTake>,
    losses: Vec<u64>,
}

impl Tape {
    /// Gets all of its memory here, once.
    pub fn new() -> Self {
        let memory = Stretch {
            from: 0,
            samples: VecDeque::with_capacity(CAPACITY_SAMPLES),
        };

        Self {
            heard: 0,
            memory,
            holes: Vec::new(),
            since: Stretch::default(),
            run: None,
            hold: Hold::No,
            active_at: None,
            take: None,
            losses: Vec::new(),
        }
    }

    pub fn heard(&self) -> u64 {
        self.heard
    }

    /// Empties the memory. It fills again after a margin, for a new stream or after a take.
    pub fn start_over(&mut self) {
        let from = self.heard + MARGIN_SAMPLES;
        self.memory.restart(from);
        self.holes.clear();
        self.since.restart(from);
        self.run = None;
        self.hold = Hold::No;
        self.take = None;
        self.losses.clear();
    }

    pub fn hear(&mut self, samples: &[f32], losses: u32) {
        let starts_at = self.heard;
        self.heard += samples.len() as u64;
        // The stream only counts, so the hole is anywhere in this block.
        self.losses.extend((0..losses).map(|_| starts_at));

        if self.take.is_some() || self.run.is_some() {
            self.since.hear(starts_at, samples);
        } else {
            self.memory.hear(starts_at, samples);
            let oldest = self.memory.from;
            self.losses.retain(|&place| place >= oldest);
            self.holes.retain(|hole| hole.end > oldest);
        }
        self.end_run();
    }

    /// Call it for every press, and only after all sound that has arrived was heard.
    pub fn press(&mut self, press: Press) {
        let at = self.heard;
        if let Some(take) = &mut self.take
            && at < take.begin
        {
            take.begin = at + MARGIN_SAMPLES;
            self.since.restart(take.begin);
            return;
        }

        let was_held = self.run.is_some_and(|run| run.is_held);
        let is_held = match press {
            Press::MouseDown => true,
            Press::MouseUp => false,
            Press::Key => was_held,
        };
        let first = self.run.map_or(self.quiet_until(), |run| run.first);
        if self.run.is_none() && self.take.is_none() {
            self.memory.cut_end(first.saturating_sub(MARGIN_SAMPLES));
        }
        self.run = Some(Run { first, last: at, is_held });
        if self.take.is_none() {
            self.since.restart(at + MARGIN_SAMPLES);
        }
    }

    /// Alt+Tab is a press too, but only when another one follows.
    pub fn came_to_front(&mut self) {
        self.active_at = Some(self.heard);
    }

    /// Is a mouse button down, as far as we know?
    pub fn is_held(&self) -> bool {
        self.run.is_some_and(|run| run.is_held)
    }

    fn end_run(&mut self) {
        let is_over = self
            .run
            .is_some_and(|run| !run.is_held && self.heard - run.last >= RUN_SAMPLES);
        if self.take.is_some() {
            // Held back for too long, and dropping it would leave a hole in the take.
            let is_too_much = self.since.len() > MEMORY_SAMPLES / 2;
            if is_over || is_too_much {
                self.run = None;
            }
        } else if is_over && self.hold == Hold::No {
            self.add_since();
        }
    }

    fn forget_until_since(&mut self) {
        self.memory.restart(self.since.from);
        self.holes.clear();
        self.add_since();
    }

    /// The memory goes on after the run, with silence in the place of the presses.
    fn add_since(&mut self) {
        let hole = self.memory.end()..self.since.from;
        let hole_samples = (hole.end - hole.start) as usize;
        if hole_samples >= CAPACITY_SAMPLES {
            self.memory.restart(hole.end);
            self.holes.clear();
        } else if hole_samples > 0 {
            self.memory.hear(hole.start, &vec![0.0; hole_samples]);
            self.holes.push(hole);
        }

        let (first, second) = self.since.samples.as_slices();
        self.memory.hear(self.memory.end(), first);
        self.memory.hear(self.memory.end(), second);
        self.since.samples.clear();
        self.run = None;
    }

    /// The first of the presses that end with one right now.
    fn quiet_until(&self) -> u64 {
        let active_at = self
            .active_at
            .filter(|active_at| self.heard - active_at < RUN_SAMPLES);
        match (self.run, active_at) {
            (Some(run), _) => run.first,
            (None, Some(active_at)) => active_at,
            (None, None) => self.heard,
        }
    }

    fn free_until(&self) -> u64 {
        self.quiet_until().saturating_sub(MARGIN_SAMPLES)
    }

    /// The longest sound without a press in the last `length`, and the latest of equal ones.
    fn longest_stretch(&self, length: Duration) -> Range<u64> {
        let end = self.memory.end().min(self.free_until());
        let from = end.saturating_sub(in_samples(length)).max(self.memory.from);
        let starts = iter::once(from).chain(self.holes.iter().map(|hole| hole.end.max(from)));
        let ends = self.holes.iter().map(|hole| hole.start.min(end));
        let stretches = starts
            .zip(ends.chain(iter::once(end)))
            .map(|(start, end)| start..end.max(start));

        stretches
            .max_by_key(|stretch| stretch.end - stretch.start)
            .unwrap_or(from..from)
    }

    /// The most that `keep` would find right now.
    pub fn reach_samples(&self) -> u64 {
        let longest = self.longest_stretch(MEMORY);
        longest.end - longest.start
    }

    /// Copies the longest stretch, and holds all of the memory until `kept` or `keep_refused`.
    pub fn keep(&mut self, length: Duration) -> Result<Piece, TooShort> {
        let longest = self.longest_stretch(length);
        let count = longest.end - longest.start;
        if count < LEAST_SAMPLES {
            return Err(TooShort(count));
        }

        self.hold = Hold::Saving;
        let start = (longest.start - self.memory.from) as usize;

        Ok(Piece {
            from: longest.start,
            samples: self.memory.copy(start..start + count as usize),
            losses: self.losses_in(longest),
        })
    }

    pub fn kept(&mut self) {
        if self.hold == Hold::Saving {
            self.hold = Hold::No;
            self.forget_until_since();
        }
    }

    /// Returns whether the sound is still there. It isn't when the microphone left meanwhile.
    pub fn keep_refused(&mut self) -> bool {
        let is_there = self.hold == Hold::Saving;
        if is_there {
            self.hold = Hold::Refused;
        }

        is_there
    }

    /// Begins a take one margin from now. Call it after its press.
    pub fn start_take(&mut self) {
        let begin = self.heard + MARGIN_SAMPLES;
        self.take = Some(RunningTake { begin, run_before: self.run.take() });
        self.active_at = None;
        self.since.restart(begin);
    }

    pub fn is_taking(&self) -> bool {
        self.take.is_some()
    }

    /// Says how long the take is already. Nothing while it hasn't begun.
    pub fn take_length_samples(&self) -> Option<u64> {
        let begin = self.take?.begin;
        (self.heard >= begin).then(|| self.heard.saturating_sub(begin + MARGIN_SAMPLES))
    }

    pub fn take_is_full(&self) -> bool {
        self.take
            .is_some_and(|take| self.free_until() >= take.begin + LONGEST_SAMPLES)
    }

    /// Hands out the part of the take that no press can take away any more.
    pub fn take_sound(&mut self) -> Vec<f32> {
        match self.take_end() {
            Some(end) => self.since.take_front(end),
            None => Vec::new(),
        }
    }

    /// How much `take_sound` would hand out.
    pub fn take_sound_samples(&self) -> u64 {
        let end = self.take_end().unwrap_or(0).min(self.since.end());
        end.saturating_sub(self.since.from)
    }

    fn take_end(&self) -> Option<u64> {
        let longest = self.take?.begin + LONGEST_SAMPLES;
        Some(self.free_until().min(longest))
    }

    /// Ends the take before the run of presses that is going on, or before the last sound.
    pub fn stop_take(&mut self) -> Option<TakeEnd> {
        let begin = self.take?.begin;
        let end = self.take_end()?.max(begin);
        let take_end = TakeEnd {
            rest: self.since.take_front(end),
            length_samples: end - begin,
            losses: self.losses_in(begin..end),
        };
        self.start_over();

        Some(take_end)
    }

    /// The disk refused the file, so what was in memory before the press is back.
    pub fn refuse_take(&mut self) {
        if let Some(take) = self.take.take() {
            // Anything could be pressed during the take, so all of it counts as one run.
            let is_held = self.is_held();
            self.run = take
                .run_before
                .map(|run| Run { last: self.heard, is_held, ..run });
            self.since.restart(self.heard + MARGIN_SAMPLES);
        }
    }

    fn losses_in(&self, range: Range<u64>) -> usize {
        let losses = self.losses.iter();
        losses.filter(|place| range.contains(place)).count()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;

    const RATE: u64 = STREAM_RATE_HZ as u64;
    /// Not a divisor of a second, so nothing lines up by luck.
    const BLOCK: u64 = 1_537;
    const FIVE_MINUTES: Duration = Duration::from_mins(5);
    const QUARTER: Duration = Duration::from_secs(15);

    /// Every sample tells its place in it, and it plays again and again.
    static SOUND: LazyLock<Vec<f32>> =
        LazyLock::new(|| (0..1_000_003).map(|place| place as f32).collect());

    /// The next samples from `from` on, as many as we have in one go.
    fn sound_at(from: u64, most: u64) -> &'static [f32] {
        let rest = &SOUND[(from % SOUND.len() as u64) as usize..];
        &rest[..rest.len().min(most as usize)]
    }

    fn assert_is_the_sound_from(mut from: u64, mut samples: &[f32]) {
        while !samples.is_empty() {
            let expected = sound_at(from, samples.len() as u64);
            let (next, rest) = samples.split_at(expected.len());
            assert!(next == expected, "a sample moved after {from}");
            samples = rest;
            from += expected.len() as u64;
        }
    }

    struct Desk {
        tape: Tape,
        /// What was saved, as places.
        saved: Vec<Range<u64>>,
        /// Those of `saved` that Start and Stop made.
        takes: Vec<Range<u64>>,
        presses: Vec<u64>,
    }

    impl Desk {
        /// The memory is open from the start, as if the stream began a margin ago.
        fn new() -> Self {
            Self {
                tape: Tape::new(),
                saved: Vec::new(),
                takes: Vec::new(),
                presses: Vec::new(),
            }
        }

        fn hear_samples(&mut self, count: u64) {
            let end = self.tape.heard + count;
            while self.tape.heard < end {
                let from = self.tape.heard;
                self.tape.hear(sound_at(from, BLOCK.min(end - from)), 0);
            }
        }

        fn hear(&mut self, seconds: u64) {
            self.hear_samples(seconds * RATE);
        }

        fn press(&mut self) {
            self.presses.push(self.tape.heard);
            self.tape.press(Press::MouseDown);
            self.tape.press(Press::MouseUp);
        }

        fn start(&mut self) {
            self.press();
            self.tape.start_take();
        }

        fn stop(&mut self) -> Result<Range<u64>, u64> {
            self.press();
            self.end_take()
        }

        fn end_take(&mut self) -> Result<Range<u64>, u64> {
            let begin = self.tape.take.unwrap().begin;
            let end = self.tape.stop_take().unwrap();
            if end.is_too_short() {
                return Err(end.length_samples);
            }

            let range = begin..begin + end.length_samples;
            assert_is_the_sound_from(range.end - end.rest.len() as u64, &end.rest);
            self.saved.push(range.clone());
            self.takes.push(range.clone());
            Ok(range)
        }

        fn keep(&mut self, length: Duration) -> Result<Range<u64>, u64> {
            self.press();
            let piece = self
                .tape
                .keep(length)
                .map_err(|TooShort(samples)| samples)?;
            self.tape.kept();
            assert_is_the_sound_from(piece.from, &piece.samples);

            let range = piece.from..piece.from + piece.samples.len() as u64;
            self.saved.push(range.clone());
            Ok(range)
        }
    }

    fn s(seconds: u64) -> u64 {
        seconds * RATE
    }

    #[test]
    fn five_minutes_are_whole_after_a_label_and_a_length_were_pressed() {
        let mut desk = Desk::new();
        desk.hear(360);
        desk.press();
        desk.hear(2);

        assert_eq!(desk.keep(FIVE_MINUTES), Ok(s(59)..s(359)));
    }

    #[test]
    fn five_minutes_outlive_a_press_that_saved_nothing() {
        let mut desk = Desk::new();
        desk.hear(310);
        desk.press();
        desk.hear(8);

        assert_eq!(desk.tape.reach_samples(), s(309 - 17));
        assert_eq!(desk.keep(FIVE_MINUTES), Ok(s(17)..s(309)));
        desk.hear(10);
        assert_eq!(desk.keep(FIVE_MINUTES), Ok(s(319)..s(327)));
    }

    #[test]
    fn the_longest_stretch_between_the_presses_is_kept() {
        let mut desk = Desk::new();
        for seconds in [20, 60, 30, 10] {
            desk.hear(seconds);
            desk.press();
        }
        desk.hear(12);

        assert_eq!(desk.keep(FIVE_MINUTES), Ok(s(21)..s(79)));
    }

    #[test]
    fn a_memory_with_presses_in_it_is_no_longer_than_five_minutes() {
        let mut desk = Desk::new();
        for _ in 0..50 {
            desk.hear(13);
            desk.press();
        }
        desk.hear(9);

        assert!(desk.tape.memory.len() <= CAPACITY_SAMPLES as u64);
        assert!(desk.tape.holes.len() < 30);
        assert_eq!(desk.keep(FIVE_MINUTES), Ok(s(638)..s(649)));
    }

    #[test]
    fn a_stretch_begins_after_a_press_that_was_not_long_ago() {
        let mut desk = Desk::new();
        desk.hear(100);
        desk.press();
        desk.hear(15);

        assert_eq!(desk.keep(QUARTER), Ok(s(101)..s(114)));
    }

    #[test]
    fn a_stretch_never_reaches_over_the_one_that_was_saved_before() {
        let mut desk = Desk::new();
        desk.hear(100);
        assert_eq!(desk.keep(QUARTER), Ok(s(84)..s(99)));
        desk.hear(20);

        assert_eq!(desk.keep(Duration::from_mins(1)), Ok(s(101)..s(119)));
    }

    #[test]
    fn a_take_that_is_stopped_after_four_seconds_is_too_short() {
        let mut desk = Desk::new();
        desk.hear(100);
        desk.start();
        desk.hear(4);

        assert_eq!(desk.stop(), Err(s(2)));
    }

    #[test]
    fn a_take_ends_before_the_way_back_to_the_window() {
        let mut desk = Desk::new();
        desk.hear(100);
        desk.start();
        desk.hear(60);
        desk.tape.came_to_front();
        desk.hear(2);

        assert_eq!(desk.stop(), Ok(s(101)..s(159)));
    }

    #[test]
    fn a_keep_right_after_a_stop_finds_nothing_new() {
        let mut desk = Desk::new();
        desk.hear(100);
        desk.start();
        desk.hear(60);
        desk.stop().unwrap();

        assert_eq!(desk.keep(QUARTER), Err(0));
        desk.hear(6);
        assert_eq!(desk.keep(QUARTER), Err(0));
        desk.hear(7);
        assert_eq!(desk.keep(QUARTER), Ok(s(167)..s(172)));
    }

    #[test]
    fn five_seconds_are_enough_and_one_sample_less_is_not() {
        for (missing, expected) in [(0, Ok(s(101)..s(106))), (1, Err(s(5) - 1))] {
            let mut desk = Desk::new();
            desk.hear(100);
            desk.start();
            desk.hear_samples(s(7) - missing);

            assert_eq!(desk.stop(), expected);
        }
    }

    #[test]
    fn letting_go_of_the_start_button_moves_the_beginning_of_the_take() {
        let mut desk = Desk::new();
        desk.start();
        desk.hear_samples(RATE / 2);
        desk.press();
        assert_eq!(desk.tape.take_length_samples(), None);
        desk.hear(20);

        assert_eq!(desk.stop(), Ok(s(3) / 2..s(39) / 2));
    }

    #[test]
    fn a_click_that_does_not_lead_to_stop_leaves_the_take_whole() {
        let mut desk = Desk::new();
        desk.start();
        desk.hear(20);
        desk.press();
        desk.hear(6);
        // Held back, because Stop may still follow.
        desk.tape.take_sound();
        assert_eq!(desk.tape.since.from, s(19));

        desk.hear(10);
        assert_eq!(desk.stop(), Ok(s(1)..s(35)));
    }

    #[test]
    fn a_mouse_button_that_is_held_keeps_the_sound_before_it() {
        let mut desk = Desk::new();
        desk.hear(100);
        desk.tape.press(Press::MouseDown);
        desk.hear(30);
        desk.tape.press(Press::MouseUp);

        assert_eq!(desk.keep(QUARTER), Ok(s(84)..s(99)));
    }

    #[test]
    fn a_new_stream_starts_with_an_empty_memory_after_a_margin() {
        let mut desk = Desk::new();
        desk.hear(100);
        desk.tape.start_over();
        assert_eq!(desk.tape.reach_samples(), 0);
        desk.hear(10);

        assert_eq!(desk.tape.reach_samples(), s(8));
        assert_eq!(desk.keep(FIVE_MINUTES), Ok(s(101)..s(109)));
    }

    #[test]
    fn a_take_ends_a_margin_before_a_microphone_that_went_away() {
        let mut desk = Desk::new();
        desk.start();
        desk.hear(30);

        assert_eq!(desk.end_take(), Ok(s(1)..s(29)));
    }

    #[test]
    fn a_refused_stretch_is_still_there_at_the_next_press() {
        let mut desk = Desk::new();
        desk.hear(100);
        desk.press();
        let refused = desk.tape.keep(QUARTER).unwrap();
        desk.hear(3);
        assert!(desk.tape.keep_refused());
        desk.hear(90);

        assert_eq!(desk.keep(QUARTER), Ok(s(84)..s(99)));
        assert_eq!(refused.from, s(84));
        desk.hear(20);
        assert_eq!(desk.keep(FIVE_MINUTES), Ok(s(194)..s(212)));
    }

    #[test]
    fn sound_that_arrives_while_a_stretch_is_written_is_not_lost() {
        let mut desk = Desk::new();
        desk.hear(100);
        desk.press();
        desk.tape.keep(QUARTER).unwrap();
        desk.hear(12);
        desk.tape.kept();
        desk.hear(8);

        assert_eq!(desk.keep(FIVE_MINUTES), Ok(s(101)..s(119)));
    }

    #[test]
    fn a_microphone_that_leaves_during_a_save_leaves_nothing_to_keep_again() {
        let mut desk = Desk::new();
        desk.hear(100);
        desk.press();
        desk.tape.keep(QUARTER).unwrap();
        desk.tape.start_over();
        assert!(!desk.tape.keep_refused());

        desk.hear(30);
        desk.tape.kept();
        assert_eq!(desk.tape.reach_samples(), s(28));
    }

    #[test]
    fn a_take_the_disk_refused_gives_the_memory_back() {
        let mut desk = Desk::new();
        desk.hear(100);
        desk.start();
        desk.hear(1);
        desk.tape.refuse_take();
        assert!(!desk.tape.is_taking());
        desk.hear(1);

        assert_eq!(desk.keep(QUARTER), Ok(s(84)..s(99)));
    }

    #[test]
    fn a_click_before_a_late_refusal_is_in_no_stretch() {
        // The first refusal comes soon after the click, the second long after it.
        for wait in [1, 12] {
            let mut desk = Desk::new();
            desk.hear(30);
            desk.start();
            desk.hear(3);
            desk.press();
            desk.hear(wait);
            desk.tape.refuse_take();
            desk.hear(40);

            let refused_at = 33 + wait;
            let kept = desk.keep(Duration::from_mins(1));
            assert_eq!(kept, Ok(s(refused_at + 1)..s(refused_at + 39)));
        }
    }

    #[test]
    fn a_take_ends_by_itself_at_the_limit_of_the_terminal() {
        let mut tape = Tape::new();
        tape.start_take();
        let minute = vec![0.0; s(60) as usize];
        let mut written = 0;
        while !tape.take_is_full() {
            tape.hear(&minute, 0);
            written += tape.take_sound().len() as u64;
        }

        let end = tape.stop_take().unwrap();
        assert_eq!(end.length_samples, s(6 * 3_600));
        assert_eq!(written + end.rest.len() as u64, s(6 * 3_600));
    }

    #[test]
    fn lost_sound_counts_only_for_the_take_that_it_is_missing_in() {
        let block = vec![0.0; s(1) as usize];
        let mut tape = Tape::new();
        for second in 0..60 {
            tape.hear(&block, u32::from(second == 20 || second == 50));
        }
        tape.press(Press::Key);
        assert_eq!(tape.keep(QUARTER).unwrap().losses, 1);
        assert_eq!(tape.keep(FIVE_MINUTES).unwrap().losses, 2);
        tape.kept();

        tape.press(Press::Key);
        tape.start_take();
        for second in 0..30 {
            tape.hear(&block, u32::from(second < 3));
        }
        assert_eq!(tape.stop_take().unwrap().losses, 2);
    }

    #[test]
    fn what_is_shown_stands_still_while_the_presses_go_on() {
        let mut desk = Desk::new();
        desk.hear(400);
        assert_eq!(desk.tape.reach_samples(), s(300));
        desk.tape.start_over();
        desk.hear(62);
        assert_eq!(desk.tape.reach_samples(), s(60));

        for _ in 0..10 {
            desk.press();
            desk.hear(3);
            assert_eq!(desk.tape.reach_samples(), s(60));
        }
    }

    #[test]
    fn the_memory_is_made_once() {
        let mut desk = Desk::new();
        let made = desk.tape.memory.samples.capacity();
        desk.hear(400);
        desk.press();
        desk.hear(400);
        desk.keep(FIVE_MINUTES).unwrap();
        desk.hear(400);

        assert_eq!(desk.tape.memory.samples.capacity(), made);
    }

    /// A generator that gives the same numbers on every PC.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (self.0 >> 33) % sides
        }
    }

    #[test]
    fn no_sample_is_saved_twice_or_near_a_press_in_any_order() {
        for seed in 0..60 {
            let mut dice = Dice(seed);
            let mut desk = Desk::new();
            for _ in 0..25 {
                let is_long = dice.roll(3) == 0;
                desk.hear_samples(dice.roll(if is_long { s(40) } else { s(9) }));
                let is_taking = desk.tape.is_taking();
                match dice.roll(6) {
                    0 => desk.press(),
                    1 => desk.tape.came_to_front(),
                    2 if is_taking => {
                        let _ = desk.tape.take_sound();
                    }
                    2 | 3 if !is_taking => {
                        let length = [QUARTER, Duration::from_mins(1), FIVE_MINUTES];
                        let _ = desk.keep(length[dice.roll(3) as usize]);
                    }
                    _ if is_taking => {
                        let _ = desk.stop();
                    }
                    _ => desk.start(),
                }
            }

            let mut saved = desk.saved.clone();
            saved.sort_by_key(|range| range.start);
            for pair in saved.windows(2) {
                assert!(pair[0].end <= pair[1].start, "seed {seed}: {pair:?}");
            }
            for range in &saved {
                assert!(range.end - range.start >= s(5), "seed {seed}: {range:?}");
            }
            for press in &desk.presses {
                let near = saved.iter().find(|range| {
                    let is_inside = range.contains(press);
                    let is_near = range.start < press + s(1) && *press < range.end + s(1);
                    // A click in a running take that doesn't lead to Stop stays in it.
                    is_near && !(is_inside && desk.takes.contains(range))
                });
                assert_eq!(near, None, "seed {seed}: a press at {press}");
            }
        }
    }
}
