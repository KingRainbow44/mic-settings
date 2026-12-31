//! What the levels at the bottom show, made of the report of the host.

use std::time::Instant;

use mic_settings_dsp::{ChainMeters, ChainParams};
use mic_settings_state::{HostSnapshot, HostStatus};

use super::status::{SetupStep, Status};
use crate::ui::tokens::{METER_FALL, METER_NUMBER, METER_SPOKEN, PEAK_HOLD, TOO_LOUD_HOLD};

const QUIETEST_DB: f32 = -60.0;
const MOST_REMOVED_DB: f32 = 40.0;
const MOST_COMPRESSED_DB: f32 = 24.0;
const FULL_SCALE_DB: f32 = 0.0;
/// Bars move in steps of about one pixel, so a steady sound draws nothing.
const BAR_STEP_DB: f32 = 0.25;

const COST_LIMIT_NS: u64 = 500_000;
const NS_PER_MS: f64 = 1_000_000.0;

/// Everything the levels are made of.
pub struct LevelFacts<'a> {
    pub status: &'a Status,
    pub report: HostSnapshot,
    pub frames_arrive: bool,
    pub params: &'a ChainParams,
}

/// The sound of one short moment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InputLevel {
    pub peak_linear: f32,
    pub rms_linear: f32,
}

/// The rows from top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelRow {
    Input,
    Output,
    Removed,
    Compressed,
    /// The only one without a bar.
    Cost,
}

/// Both parts go from 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bar {
    pub fill: f32,
    pub peak: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LevelText {
    pub text: String,
    pub is_warning: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LevelsShown {
    bars: [Bar; 4],
    texts: [LevelText; 5],
    /// Has units in words, because a reader stumbles over "-18 dB".
    spoken: [String; 5],
    /// The numbers that lose their rows in a low window.
    short_line: String,
    rest: Option<&'static str>,
}

/// Follows the host with the falls and the holds of the design.
#[derive(Default)]
pub struct LevelMeters {
    shown: LevelsShown,
    kind: Option<Kind>,
    input: SoundLevel,
    output: SoundLevel,
    removed_db: f32,
    compressed_db: f32,
    seen_at: Option<Instant>,
    text_at: Option<Instant>,
    spoken_at: Option<Instant>,
}

/// A change here is shown at once, everything else waits for its turn.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Kind {
    removes: bool,
    compresses: bool,
    input_is_too_loud: bool,
}

impl LevelMeters {
    pub fn shown(&self) -> &LevelsShown {
        &self.shown
    }

    /// Without motion the bars jump with the numbers. Returns whether there is something to draw.
    pub fn see(&mut self, facts: &LevelFacts, moves: bool, now: Instant) -> bool {
        let before = self.shown.clone();
        match rest(facts) {
            Some(rest) => {
                *self = Self {
                    shown: LevelsShown::at_rest(rest),
                    ..Self::default()
                };
            }
            None => self.follow(facts, moves, now),
        }

        self.shown != before
    }

    /// Shows one level without a chain behind it. Without a sound the row rests.
    pub fn see_input(&mut self, sound: Option<InputLevel>, moves: bool, now: Instant) -> bool {
        let level = sound.unwrap_or_default();
        let report = HostSnapshot {
            meters: ChainMeters {
                input_peak: level.peak_linear,
                input_rms: level.rms_linear,
                ..Default::default()
            },
            host_status: HostStatus::Running,
            ..Default::default()
        };
        let status = match sound {
            Some(_) => Status::Cleaning,
            None => Status::NoMicrophone,
        };
        let facts = LevelFacts {
            status: &status,
            report,
            frames_arrive: true,
            params: &ChainParams::default(),
        };

        self.see(&facts, moves, now)
    }

    fn follow(&mut self, facts: &LevelFacts, moves: bool, now: Instant) {
        let seen_at = self.seen_at.replace(now).unwrap_or(now);
        let fall_db = if moves {
            METER_FALL * now.duration_since(seen_at).as_secs_f32()
        } else {
            f32::INFINITY
        };
        self.measure(&facts.report.meters, fall_db, now);

        let kind = self.kind(facts.params, now);
        let is_new_kind = self.kind.replace(kind) != Some(kind);
        let is_due = |last: Option<Instant>, every| {
            is_new_kind || last.is_none_or(|last| now.duration_since(last) >= every)
        };
        let text_is_due = is_due(self.text_at, METER_NUMBER);
        let spoken_is_due = is_due(self.spoken_at, METER_SPOKEN);

        let next = self.measured(&facts.report, kind, now);
        if moves || text_is_due {
            self.shown.bars = next.bars;
        }
        if text_is_due {
            self.text_at = Some(now);
            self.shown.texts = next.texts;
            self.shown.short_line = next.short_line;
            self.shown.rest = None;
        }
        if spoken_is_due {
            self.spoken_at = Some(now);
            self.shown.spoken = next.spoken;
        }
    }

    fn measure(&mut self, meters: &ChainMeters, fall_db: f32, now: Instant) {
        self.input
            .see(meters.input_peak, meters.input_rms, fall_db, now);
        self.output
            .see(meters.output_peak, meters.output_rms, fall_db, now);
        self.removed_db = fallen(self.removed_db, -meters.removed_db, fall_db);
        self.compressed_db = fallen(self.compressed_db, -meters.compressor_reduction_db, fall_db);
    }

    fn kind(&self, params: &ChainParams, now: Instant) -> Kind {
        let removes = params.remove_keyboard || params.remove_mouse || params.remove_hiss;

        Kind {
            removes: removes && !params.bypass,
            compresses: params.compressor_enabled && !params.bypass,
            input_is_too_loud: self.input.too_loud(now).is_some(),
        }
    }

    fn measured(&self, report: &HostSnapshot, kind: Kind, now: Instant) -> LevelsShown {
        let removed = Reading::of_reduction(kind.removes, self.removed_db, MOST_REMOVED_DB);
        let compressed =
            Reading::of_reduction(kind.compresses, self.compressed_db, MOST_COMPRESSED_DB);
        let (cost, short_cost) = cost(report);
        let short_line = format!(
            "Removed {}, compressed {}, {short_cost}",
            removed.text.text, compressed.text.text
        );
        let rows = [
            self.input.reading(self.input.too_loud(now)),
            // The limiter holds it at the ceiling, and 0 dB there is a choice.
            self.output.reading(None),
            removed,
            compressed,
            cost,
        ];

        LevelsShown {
            bars: std::array::from_fn(|row| rows[row].bar),
            texts: std::array::from_fn(|row| rows[row].text.clone()),
            spoken: std::array::from_fn(|row| rows[row].spoken.clone()),
            short_line,
            rest: None,
        }
    }
}

impl LevelsShown {
    fn at_rest(rest: &'static str) -> Self {
        let none = Reading::word("none");

        Self {
            bars: Default::default(),
            texts: std::array::from_fn(|_| none.text.clone()),
            spoken: std::array::from_fn(|_| none.spoken.clone()),
            short_line: String::new(),
            rest: Some(rest),
        }
    }

    /// The cost is a number only.
    pub fn bar(&self, row: LevelRow) -> Option<Bar> {
        self.bars.get(row as usize).copied()
    }

    pub fn text(&self, row: LevelRow) -> &LevelText {
        &self.texts[row as usize]
    }

    pub fn spoken(&self, row: LevelRow) -> &str {
        &self.spoken[row as usize]
    }

    pub fn short_line(&self) -> &str {
        &self.short_line
    }

    /// Why nothing moves. It takes the place of the cost.
    pub fn rest(&self) -> Option<&'static str> {
        self.rest
    }
}

/// Everything one row says at one moment.
struct Reading {
    bar: Bar,
    text: LevelText,
    spoken: String,
}

impl Reading {
    fn new(text: String, spoken: String) -> Self {
        Self {
            bar: Bar::default(),
            text: LevelText { text, is_warning: false },
            spoken,
        }
    }

    fn word(word: &str) -> Self {
        Self::new(word.to_owned(), word.to_owned())
    }

    fn of_reduction(is_on: bool, reduction_db: f32, full_db: f32) -> Self {
        if !is_on {
            return Self::word("off");
        }

        let number = whole(reduction_db);
        Self {
            bar: Bar { fill: fraction(reduction_db, full_db), peak: None },
            ..Self::new(format!("{number} dB"), format!("{number} decibels"))
        }
    }

    fn warning(self) -> Self {
        Self {
            text: LevelText { is_warning: true, ..self.text },
            ..self
        }
    }
}

/// The level at one end of the chain.
struct SoundLevel {
    rms_db: f32,
    peak_db: f32,
    peak_at: Option<Instant>,
    /// The loudest peak at or over full scale, and when the last one came.
    clipped: Option<(f32, Instant)>,
}

impl Default for SoundLevel {
    fn default() -> Self {
        Self {
            rms_db: QUIETEST_DB,
            peak_db: QUIETEST_DB,
            peak_at: None,
            clipped: None,
        }
    }
}

impl SoundLevel {
    fn see(&mut self, peak: f32, rms: f32, fall_db: f32, now: Instant) {
        self.rms_db = fallen(self.rms_db, decibels(rms), fall_db);

        let peak_db = decibels(peak);
        let is_over = self
            .peak_at
            .is_none_or(|peak_at| now.duration_since(peak_at) >= PEAK_HOLD);
        if is_over || peak_db >= self.peak_db {
            self.peak_db = peak_db;
            self.peak_at = Some(now);
        }
        if peak_db >= FULL_SCALE_DB {
            let loudest = self.too_loud(now).map_or(peak_db, |loud| loud.max(peak_db));
            self.clipped = Some((loudest, now));
        }
    }

    fn too_loud(&self, now: Instant) -> Option<f32> {
        self.clipped
            .filter(|(_, clipped_at)| now.duration_since(*clipped_at) < TOO_LOUD_HOLD)
            .map(|(peak_db, _)| peak_db)
    }

    fn reading(&self, too_loud: Option<f32>) -> Reading {
        let above_floor = |db: f32| fraction(db - QUIETEST_DB, -QUIETEST_DB);
        // The held peak ends at once, while the level is still on its way down.
        let peak_db = self.peak_db.max(self.rms_db);
        let peak = above_floor(peak_db);
        let words = match too_loud {
            Some(peak_db) => {
                let spoken = format!("too loud, peak {} decibels", spoken_number(peak_db));
                Reading::new("Too loud".to_owned(), spoken).warning()
            }
            None => {
                let (rms, peak) = (spoken_number(self.rms_db), spoken_number(peak_db));
                let spoken = format!("{rms} decibels, peak {peak}");
                Reading::new(format!("{} dB", whole(self.rms_db)), spoken)
            }
        };

        Reading {
            bar: Bar {
                fill: above_floor(self.rms_db),
                peak: (peak > 0.0).then_some(peak),
            },
            ..words
        }
    }
}

/// The sentence for a host that has nothing to measure.
fn rest(facts: &LevelFacts) -> Option<&'static str> {
    const NO_APP: &str =
        "No app is using the microphone. Turn on the live monitor to see the levels move.";
    const PLAIN: &str = "The levels rest while apps get the plain microphone.";

    match facts.status {
        // Nothing has restarted yet while Windows still asks.
        Status::SetupRuns(SetupStep::WaitingForPermission) => {}
        Status::SetupRuns(_) => return Some("The audio service is restarting."),
        Status::NoMicrophone | Status::MicrophoneUnplugged | Status::Silent => {
            return Some("No microphone to measure.");
        }
        Status::DaemonNotSetUp | Status::DaemonStopped | Status::DaemonFailed => {
            return Some("The daemon is not running.");
        }
        _ => {}
    }

    let is_plain = matches!(
        facts.status,
        Status::NotInstalled
            | Status::RemovedByUpdate { .. }
            | Status::InstalledElsewhere { .. }
            | Status::OnAnotherPort { .. }
            | Status::WrongFormat { .. }
            | Status::StateFileMissing
            | Status::StateFileDamaged
            | Status::CleaningStopped
    );
    match (facts.frames_arrive, facts.report.host_status) {
        (true, HostStatus::Running) => None,
        (true, _) => Some(PLAIN),
        (false, _) if is_plain => Some(PLAIN),
        (false, _) => Some(NO_APP),
    }
}

/// The long and the short form. The block already counts the cost for one frame of 10 ms.
fn cost(report: &HostSnapshot) -> (Reading, String) {
    let ms = |ns: u64| format!("{:.2}", ns as f64 / NS_PER_MS);
    let (last, highest) = (ms(report.frame_cost_ns_last), ms(report.frame_cost_ns_max));

    if report.frame_cost_ns_last > COST_LIMIT_NS {
        let reading = Reading::new(
            format!("{last} ms per frame, limit 0.5 ms"),
            format!("{last} milliseconds, limit 0.5"),
        );
        (reading.warning(), format!("CPU {last} ms, limit 0.5 ms"))
    } else {
        let reading = Reading::new(
            format!("{last} ms per frame, highest {highest} ms"),
            format!("{last} milliseconds, highest {highest}"),
        );
        (reading, format!("CPU {last} ms"))
    }
}

/// A meter rises at once and falls slowly.
fn fallen(shown_db: f32, measured_db: f32, fall_db: f32) -> f32 {
    measured_db.max(shown_db - fall_db)
}

fn decibels(linear: f32) -> f32 {
    // `max` also drops the NaN and the infinity that no sound can have.
    (20.0 * linear.log10()).max(QUIETEST_DB)
}

fn fraction(db: f32, full_db: f32) -> f32 {
    let step = (db / BAR_STEP_DB).round() * BAR_STEP_DB;
    (step / full_db).clamp(0.0, 1.0)
}

fn whole(db: f32) -> i32 {
    db.round() as i32
}

fn spoken_number(db: f32) -> String {
    match whole(db) {
        below @ ..0 => format!("minus {}", below.unsigned_abs()),
        number => number.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use mic_settings_state::PassthroughReason;

    use super::*;
    use crate::ui::tokens::METER_FRAME;

    const NO_APP: &str =
        "No app is using the microphone. Turn on the live monitor to see the levels move.";

    fn linear(db: f32) -> f32 {
        10.0_f32.powf(db / 20.0)
    }

    fn meters(rms_db: f32, peak_db: f32) -> ChainMeters {
        ChainMeters {
            input_peak: linear(peak_db),
            input_rms: linear(rms_db),
            output_peak: linear(peak_db),
            output_rms: linear(rms_db),
            removed_db: -12.0,
            compressor_reduction_db: -3.0,
        }
    }

    fn running(meters: ChainMeters) -> HostSnapshot {
        HostSnapshot {
            meters,
            host_status: HostStatus::Running,
            frame_cost_ns_last: 210_000,
            frame_cost_ns_max: 430_000,
            ..Default::default()
        }
    }

    fn all_on() -> ChainParams {
        ChainParams { compressor_enabled: true, ..Default::default() }
    }

    struct Watch {
        meters: LevelMeters,
        now: Instant,
        params: ChainParams,
        moves: bool,
    }

    impl Watch {
        fn new() -> Self {
            Self {
                meters: LevelMeters::default(),
                now: Instant::now(),
                params: all_on(),
                moves: true,
            }
        }

        fn see(&mut self, report: HostSnapshot) -> bool {
            self.see_as(&Status::Cleaning, report, true)
        }

        fn see_as(&mut self, status: &Status, report: HostSnapshot, frames_arrive: bool) -> bool {
            let facts = LevelFacts {
                status,
                report,
                frames_arrive,
                params: &self.params,
            };
            self.meters.see(&facts, self.moves, self.now)
        }

        fn see_after(&mut self, time: Duration, report: HostSnapshot) -> bool {
            self.now += time;
            self.see(report)
        }

        fn shown(&self) -> &LevelsShown {
            self.meters.shown()
        }

        fn fill(&self, row: LevelRow) -> f32 {
            self.shown().bar(row).unwrap().fill
        }

        fn peak(&self, row: LevelRow) -> Option<f32> {
            self.shown().bar(row).unwrap().peak
        }

        fn text(&self, row: LevelRow) -> &str {
            &self.shown().text(row).text
        }

        fn warns(&self, row: LevelRow) -> bool {
            self.shown().text(row).is_warning
        }

        fn spoken(&self, row: LevelRow) -> &str {
            self.shown().spoken(row)
        }
    }

    #[test]
    fn a_sound_reads_as_in_the_design() {
        let mut watch = Watch::new();
        watch.see(running(meters(-18.0, -9.0)));

        let shown = watch.shown();
        assert_eq!(shown.rest(), None);
        assert_eq!(watch.fill(LevelRow::Input), 0.7);
        assert_eq!(watch.peak(LevelRow::Input), Some(0.85));
        assert_eq!(watch.text(LevelRow::Input), "-18 dB");
        let spoken = "minus 18 decibels, peak minus 9";
        assert_eq!(watch.spoken(LevelRow::Input), spoken);
        assert_eq!(watch.spoken(LevelRow::Output), spoken);
        assert_eq!(watch.fill(LevelRow::Removed), 0.3);
        assert_eq!(watch.text(LevelRow::Removed), "12 dB");
        assert_eq!(watch.spoken(LevelRow::Removed), "12 decibels");
        assert_eq!(watch.fill(LevelRow::Compressed), 0.125);
        assert_eq!(watch.text(LevelRow::Compressed), "3 dB");
        assert_eq!(
            watch.text(LevelRow::Cost),
            "0.21 ms per frame, highest 0.43 ms"
        );
        assert_eq!(
            watch.spoken(LevelRow::Cost),
            "0.21 milliseconds, highest 0.43"
        );
        assert_eq!(
            shown.short_line(),
            "Removed 12 dB, compressed 3 dB, CPU 0.21 ms"
        );
    }

    #[test]
    fn silence_is_an_empty_bar_and_not_an_infinite_number() {
        let mut watch = Watch::new();
        watch.see(running(ChainMeters::default()));

        assert_eq!(
            (watch.fill(LevelRow::Input), watch.peak(LevelRow::Input)),
            (0.0, None)
        );
        assert_eq!(watch.text(LevelRow::Input), "-60 dB");
        assert_eq!(watch.text(LevelRow::Removed), "0 dB");
    }

    #[test]
    fn numbers_no_sound_can_have_do_not_break_the_meters() {
        for bad in [f32::NAN, f32::INFINITY, -1.0, f32::MAX] {
            let mut watch = Watch::new();
            let broken = ChainMeters {
                input_peak: bad,
                input_rms: bad,
                removed_db: bad,
                compressor_reduction_db: bad,
                ..Default::default()
            };
            watch.see(running(broken));

            for row in [LevelRow::Input, LevelRow::Removed, LevelRow::Compressed] {
                let fill = watch.fill(row);
                assert!((0.0..=1.0).contains(&fill), "{bad} in {row:?}: {fill}");
            }
        }
    }

    #[test]
    fn full_scale_says_too_loud_for_a_while() {
        let mut watch = Watch::new();
        watch.see(running(meters(-3.0, 0.0)));

        assert_eq!(watch.peak(LevelRow::Input), Some(1.0));
        assert_eq!(watch.text(LevelRow::Input), "Too loud");
        assert_eq!(watch.spoken(LevelRow::Input), "too loud, peak 0 decibels");
        assert!(watch.warns(LevelRow::Input));

        let quiet = running(meters(-30.0, -20.0));
        watch.see_after(TOO_LOUD_HOLD - METER_FRAME, quiet);
        assert_eq!(watch.text(LevelRow::Input), "Too loud");
        watch.see_after(METER_FRAME, quiet);
        assert_eq!(watch.text(LevelRow::Input), "-30 dB");
        assert!(!watch.warns(LevelRow::Input));
    }

    #[test]
    fn the_output_never_says_too_loud() {
        let mut watch = Watch::new();
        watch.see(running(meters(-3.0, 0.0)));

        assert_eq!(watch.text(LevelRow::Output), "-3 dB");
        assert_eq!(watch.spoken(LevelRow::Output), "minus 3 decibels, peak 0");
        assert_eq!(watch.peak(LevelRow::Output), Some(1.0));
        assert!(!watch.warns(LevelRow::Output));
        assert!(watch.warns(LevelRow::Input));
    }

    #[test]
    fn just_below_full_scale_is_not_too_loud() {
        let mut watch = Watch::new();
        watch.see(running(meters(-3.0, -0.01)));

        assert_eq!(watch.text(LevelRow::Input), "-3 dB");
    }

    #[test]
    fn a_bar_rises_at_once_and_falls_slowly_to_the_new_level() {
        let mut watch = Watch::new();
        watch.see(running(meters(-40.0, -40.0)));
        watch.see_after(METER_FRAME, running(meters(-10.0, -10.0)));
        assert_eq!(watch.fill(LevelRow::Input), 50.0 / 60.0);

        let quiet = running(meters(-40.0, -40.0));
        watch.see_after(Duration::from_millis(500), quiet);
        assert_eq!(watch.fill(LevelRow::Input), 40.0 / 60.0);
        watch.see_after(Duration::from_secs(5), quiet);
        assert_eq!(watch.fill(LevelRow::Input), 20.0 / 60.0);
    }

    #[test]
    fn the_peak_mark_stays_and_then_follows() {
        let mut watch = Watch::new();
        watch.see(running(meters(-30.0, -6.0)));
        let quiet = running(meters(-30.0, -30.0));

        watch.see_after(PEAK_HOLD - METER_FRAME, quiet);
        assert_eq!(watch.peak(LevelRow::Input), Some(0.9));
        watch.see_after(METER_FRAME, quiet);
        assert_eq!(watch.peak(LevelRow::Input), Some(0.5));
    }

    #[test]
    fn the_peak_is_never_below_the_level_beside_it() {
        let mut watch = Watch::new();
        watch.see(running(meters(-6.0, -3.0)));
        let quiet = running(meters(-50.0, -50.0));

        watch.see_after(PEAK_HOLD, quiet);

        for row in [LevelRow::Input, LevelRow::Output] {
            assert_eq!(watch.fill(row), 24.0 / 60.0);
            assert_eq!(watch.peak(row), Some(24.0 / 60.0));
            assert_eq!(watch.spoken(row), "minus 36 decibels, peak minus 36");
        }
    }

    #[test]
    fn the_number_and_the_spoken_value_change_less_often_than_the_bar() {
        let mut watch = Watch::new();
        watch.see(running(meters(-40.0, -40.0)));
        let louder = running(meters(-20.0, -20.0));

        watch.see_after(METER_NUMBER - METER_FRAME, louder);
        assert_eq!(watch.fill(LevelRow::Input), 40.0 / 60.0);
        assert_eq!(watch.text(LevelRow::Input), "-40 dB");
        watch.see_after(METER_FRAME, louder);
        assert_eq!(watch.text(LevelRow::Input), "-20 dB");
        assert!(watch.spoken(LevelRow::Input).starts_with("minus 40"));
        watch.see_after(METER_SPOKEN - METER_NUMBER, louder);
        assert!(watch.spoken(LevelRow::Input).starts_with("minus 20"));
    }

    #[test]
    fn a_steady_sound_draws_nothing() {
        let mut watch = Watch::new();
        let steady = running(meters(-18.0, -9.0));
        assert!(watch.see(steady));

        for _ in 0..40 {
            assert!(!watch.see_after(METER_FRAME, steady));
        }
    }

    #[test]
    fn with_reduced_motion_a_bar_jumps_with_its_number() {
        let mut watch = Watch::new();
        watch.moves = false;
        watch.see(running(meters(-10.0, -10.0)));
        let quiet = running(meters(-40.0, -40.0));

        assert!(!watch.see_after(METER_NUMBER - METER_FRAME, quiet));
        assert!(watch.see_after(METER_FRAME, quiet));
        assert_eq!(watch.fill(LevelRow::Input), 20.0 / 60.0);
        assert_eq!(watch.text(LevelRow::Input), "-40 dB");
    }

    #[test]
    fn a_stage_that_is_off_says_so_at_once() {
        let sound = running(meters(-18.0, -9.0));
        let removes_nothing = ChainParams {
            remove_keyboard: false,
            remove_mouse: false,
            ..all_on()
        };
        for (params, removed, compressed) in [
            (all_on(), "12 dB", "3 dB"),
            (ChainParams::default(), "12 dB", "off"),
            (removes_nothing, "off", "3 dB"),
            (ChainParams { bypass: true, ..all_on() }, "off", "off"),
        ] {
            let mut watch = Watch::new();
            watch.see(sound);
            watch.params = params;
            watch.see_after(METER_FRAME, sound);

            assert_eq!(watch.text(LevelRow::Removed), removed);
            assert_eq!(watch.text(LevelRow::Compressed), compressed);
            assert_eq!(watch.fill(LevelRow::Removed) == 0.0, removed == "off");
            assert_eq!(watch.text(LevelRow::Input), "-18 dB");
        }
    }

    #[test]
    fn a_frame_over_its_limit_warns_without_a_color() {
        let with_cost = |frame_cost_ns_last| HostSnapshot {
            frame_cost_ns_last,
            frame_cost_ns_max: 700_000,
            ..running(meters(-18.0, -9.0))
        };
        let mut watch = Watch::new();
        watch.see(with_cost(500_000));
        assert_eq!(
            watch.text(LevelRow::Cost),
            "0.50 ms per frame, highest 0.70 ms"
        );
        assert!(!watch.warns(LevelRow::Cost));

        watch.see_after(METER_NUMBER, with_cost(620_000));
        let shown = watch.shown();
        assert_eq!(
            watch.text(LevelRow::Cost),
            "0.62 ms per frame, limit 0.5 ms"
        );
        assert!(watch.warns(LevelRow::Cost));
        assert!(shown.short_line().ends_with("CPU 0.62 ms, limit 0.5 ms"));
    }

    #[test]
    fn a_passthrough_rests_although_its_heart_beats() {
        let mut watch = Watch::new();
        let passthrough = HostSnapshot {
            host_status: HostStatus::Passthrough,
            passthrough_reason: PassthroughReason::WrongFormat,
            ..Default::default()
        };
        watch.see(running(meters(-18.0, -9.0)));
        watch.see(passthrough);

        let shown = watch.shown();
        let sentence = "The levels rest while apps get the plain microphone.";
        assert_eq!(shown.rest(), Some(sentence));
        assert_eq!(
            (watch.fill(LevelRow::Input), watch.peak(LevelRow::Input)),
            (0.0, None)
        );
        for row in [LevelRow::Input, LevelRow::Removed, LevelRow::Cost] {
            assert_eq!((watch.text(row), watch.spoken(row)), ("none", "none"));
        }
    }

    #[test]
    fn a_stopped_heartbeat_empties_the_bars_and_a_new_one_starts_afresh() {
        let mut watch = Watch::new();
        let loud = running(meters(-3.0, 0.0));
        watch.see(loud);

        watch.see_as(&Status::Ready, loud, false);
        assert_eq!(watch.shown().rest(), Some(NO_APP));
        assert_eq!(watch.fill(LevelRow::Input), 0.0);

        watch.see(running(meters(-30.0, -20.0)));
        assert_eq!(watch.shown().rest(), None);
        assert_eq!(watch.text(LevelRow::Input), "-30 dB");
    }

    #[test]
    fn every_reason_to_rest_has_its_own_sentence() {
        let plain = "The levels rest while apps get the plain microphone.";
        for (status, sentence) in [
            (Status::Ready, NO_APP),
            (Status::Bypassed, NO_APP),
            (Status::CleaningStopped, plain),
            (Status::WrongFormat { rate_hz: 44_100 }, plain),
            (Status::StateFileDamaged, plain),
            (Status::NoMicrophone, "No microphone to measure."),
            (Status::MicrophoneUnplugged, "No microphone to measure."),
            (Status::Silent, "No microphone to measure."),
            (Status::DaemonStopped, "The daemon is not running."),
            (Status::DaemonFailed, "The daemon is not running."),
            (
                Status::SetupRuns(SetupStep::Repairing),
                "The audio service is restarting.",
            ),
            (Status::SetupRuns(SetupStep::WaitingForPermission), NO_APP),
        ] {
            let mut watch = Watch::new();
            watch.see_as(&status, HostSnapshot::default(), false);

            assert_eq!(watch.shown().rest(), Some(sentence), "{status:?}");
        }
    }
}
