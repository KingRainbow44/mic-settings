use std::borrow::Cow;
use std::time::Instant;

use mic_settings_state::GpuStatus;

use super::gpu_helper::HelperState;
use crate::ui::tokens::{GPU_FREE, GPU_START};

/// Who does the work, and whether the GPU is free. The help line of the switch says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuState {
    /// No app gets the cleaned microphone, so nobody asks for the GPU.
    AtRest,
    Freed,
    Starting,
    InUse,
    Freeing,
    NotAvailable,
    FellBack,
    /// It was asked for before the window opened, so we can't tell why it isn't used.
    NotInUse,
    NotFreed,
    NotStarted,
    NotEnded,
    HeldByAnotherCopy,
    /// Linux has no helper, so the switch is closed there.
    NotHere,
}

/// Stands behind the state while the helper runs only until the user signs out.
const NOT_AT_LOGON: &str =
    "Windows will not start the GPU helper when you sign in. Open this window then to start it.";

impl GpuState {
    pub fn sentence(self) -> &'static str {
        match self {
            Self::AtRest => "The GPU rests until an app gets the cleaned microphone.",
            Self::Freed => "The GPU is free. The CPU does the work.",
            Self::Starting => "Starting on the GPU. The CPU does the work until it is ready.",
            Self::InUse => "GPU in use. Turn this off to free it at once.",
            Self::Freeing => "Freeing the GPU. The CPU does the work already.",
            Self::NotAvailable => {
                "mic-settings cannot use a GPU on this PC. The CPU does the work. You can turn \
                 this off."
            }
            Self::FellBack => {
                "The GPU stopped answering, so the CPU does the work. The sound goes on. Turn \
                 this off and on to try again."
            }
            Self::NotInUse => "The GPU is not in use right now. The CPU does the work.",
            Self::NotFreed => {
                "The GPU is not free yet. Close the apps that use the microphone, then the \
                 helper ends too."
            }
            Self::NotStarted => {
                "The GPU helper did not start, so the CPU does the work. Turn this off and on to \
                 try again, or unpack the whole download again."
            }
            Self::NotEnded => {
                "The GPU is not free, because Windows did not end the GPU helper. Sign out of \
                 Windows to free it."
            }
            Self::HeldByAnotherCopy => {
                "The GPU is not free, because the GPU helper of another copy of mic-settings \
                 still runs. Sign out of Windows to free it."
            }
            Self::NotHere => "mic-settings uses the GPU only on Windows. The CPU does the work.",
        }
    }

    fn is_warning(self) -> bool {
        matches!(
            self,
            Self::NotAvailable
                | Self::FellBack
                | Self::NotFreed
                | Self::NotStarted
                | Self::NotEnded
                | Self::HeldByAnotherCopy
        )
    }

    /// The states in between are over too soon to be worth hearing.
    fn is_spoken(self) -> bool {
        matches!(
            self,
            Self::InUse
                | Self::Freed
                | Self::NotAvailable
                | Self::FellBack
                | Self::NotFreed
                | Self::NotStarted
                | Self::NotEnded
                | Self::HeldByAnotherCopy
        )
    }
}

pub struct GpuFacts {
    /// Can this system use a GPU at all?
    pub has_helper: bool,
    /// Is the switch on?
    pub is_wanted: bool,
    pub status: GpuStatus,
    /// Does an app get the cleaned sound right now?
    pub is_cleaning: bool,
    pub helper: HelperState,
}

/// Follows the GPU from the last press of the switch on.
pub struct Gpu {
    state: GpuState,
    spoken: &'static str,
    is_wanted: bool,
    /// Did the switch move since the window opened?
    was_switched: bool,
    was_active: bool,
    /// Was it ever active since the switch moved?
    has_worked: bool,
    since: Instant,
    is_lost_at_logon: bool,
}

impl Gpu {
    pub fn new(facts: &GpuFacts, now: Instant) -> Self {
        let mut gpu = Self {
            state: GpuState::Freed,
            spoken: "",
            is_wanted: facts.is_wanted,
            was_switched: false,
            was_active: false,
            has_worked: false,
            since: now,
            is_lost_at_logon: false,
        };
        gpu.state = gpu.next_state(facts, now);

        gpu
    }

    pub fn state(&self) -> GpuState {
        self.state
    }

    /// The help line of the switch.
    pub fn help(&self) -> Cow<'static, str> {
        let sentence = self.state.sentence();
        if self.is_lost_at_logon {
            format!("{sentence} {NOT_AT_LOGON}").into()
        } else {
            sentence.into()
        }
    }

    pub fn is_warning(&self) -> bool {
        self.state.is_warning() || self.is_lost_at_logon
    }

    /// Changes only when a reader should hear it.
    pub fn spoken(&self) -> &'static str {
        self.spoken
    }

    pub fn see(&mut self, facts: &GpuFacts, now: Instant) {
        if facts.is_wanted != self.is_wanted {
            self.is_wanted = facts.is_wanted;
            self.was_switched = true;
            self.has_worked = false;
            self.begin(now);
        }

        let state = self.next_state(facts, now);
        if state != self.state && state.is_spoken() {
            self.spoken = state.sentence();
        }
        self.state = state;

        let is_lost_at_logon = facts.helper == HelperState::NotAtLogon;
        if is_lost_at_logon && !self.is_lost_at_logon {
            self.spoken = NOT_AT_LOGON;
        }
        self.is_lost_at_logon = is_lost_at_logon;
    }

    fn begin(&mut self, now: Instant) {
        self.since = now;
        self.was_active = false;
    }

    fn next_state(&mut self, facts: &GpuFacts, now: Instant) -> GpuState {
        if !facts.has_helper {
            return GpuState::NotHere;
        }
        if !facts.is_wanted {
            return self.state_when_off(facts, now);
        }

        match self.state_when_on(facts, now) {
            // One from the last logon can still be at work.
            GpuState::InUse => GpuState::InUse,
            _ if facts.helper == HelperState::NotStarted => GpuState::NotStarted,
            state => state,
        }
    }

    fn state_when_off(&self, facts: &GpuFacts, now: Instant) -> GpuState {
        // A host that was killed leaves its last status behind.
        let is_held =
            facts.is_cleaning && matches!(facts.status, GpuStatus::Active | GpuStatus::Starting);
        let is_just_switched = now.duration_since(self.since) < GPU_FREE;
        // A window that opens only looks for a helper, and there is hardly ever one.
        let is_first_look = is_just_switched && !self.was_switched;
        let is_ending = facts.helper == HelperState::Ending && !is_first_look;
        if facts.helper == HelperState::NotEnded {
            GpuState::NotEnded
        } else if facts.helper == HelperState::AnotherCopyRuns {
            GpuState::HeldByAnotherCopy
        } else if !is_held && !is_ending {
            GpuState::Freed
        } else if is_just_switched {
            GpuState::Freeing
        } else {
            GpuState::NotFreed
        }
    }

    fn state_when_on(&mut self, facts: &GpuFacts, now: Instant) -> GpuState {
        if !facts.is_cleaning {
            self.begin(now);
            return GpuState::AtRest;
        }

        match facts.status {
            GpuStatus::Active => {
                self.was_active = true;
                self.has_worked = true;
                return GpuState::InUse;
            }
            GpuStatus::NotAvailable => return GpuState::NotAvailable,
            GpuStatus::FellBackToCpu => return GpuState::FellBack,
            GpuStatus::Off if self.was_active => return GpuState::FellBack,
            // Another app opened the microphone, and the host starts over.
            GpuStatus::Starting if self.was_active => self.begin(now),
            GpuStatus::Off | GpuStatus::Starting => {}
        }

        if now.duration_since(self.since) < GPU_START {
            GpuState::Starting
        } else if self.has_worked {
            GpuState::FellBack
        } else if self.was_switched {
            GpuState::NotAvailable
        } else {
            GpuState::NotInUse
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const DESIGN: &str = include_str!("../../../../../docs/design/sections.md");
    const MOMENT: Duration = Duration::from_millis(1);

    struct Watched {
        gpu: Gpu,
        facts: GpuFacts,
        now: Instant,
    }

    impl Watched {
        fn open(is_wanted: bool, status: GpuStatus, is_cleaning: bool) -> Self {
            let facts = GpuFacts {
                has_helper: true,
                is_wanted,
                status,
                is_cleaning,
                helper: HelperState::Obeys,
            };
            let now = Instant::now();

            Self { gpu: Gpu::new(&facts, now), facts, now }
        }

        fn see(&mut self) -> GpuState {
            self.gpu.see(&self.facts, self.now);
            self.gpu.state()
        }

        fn switch(&mut self, is_on: bool) -> GpuState {
            self.facts.is_wanted = is_on;
            self.see()
        }

        fn report(&mut self, status: GpuStatus) -> GpuState {
            self.facts.status = status;
            self.see()
        }

        fn after(&mut self, time: Duration) -> GpuState {
            self.now += time;
            self.see()
        }

        fn helper(&mut self, helper: HelperState) -> GpuState {
            self.facts.helper = helper;
            self.see()
        }

        fn clean(&mut self, is_cleaning: bool) -> GpuState {
            self.facts.is_cleaning = is_cleaning;
            self.see()
        }
    }

    #[test]
    fn the_switch_starts_the_gpu_and_frees_it() {
        let mut watched = Watched::open(false, GpuStatus::Off, true);
        assert_eq!(watched.see(), GpuState::Freed);
        assert_eq!(watched.gpu.spoken(), "");

        assert_eq!(watched.switch(true), GpuState::Starting);
        assert_eq!(watched.report(GpuStatus::Starting), GpuState::Starting);
        assert_eq!(watched.report(GpuStatus::Active), GpuState::InUse);
        assert_eq!(watched.gpu.spoken(), GpuState::InUse.sentence());

        assert_eq!(watched.switch(false), GpuState::Freeing);
        assert_eq!(watched.after(GPU_FREE - MOMENT), GpuState::Freeing);
        assert_eq!(watched.gpu.spoken(), GpuState::InUse.sentence());
        assert_eq!(watched.report(GpuStatus::Off), GpuState::Freed);
        assert_eq!(watched.gpu.spoken(), GpuState::Freed.sentence());
    }

    #[test]
    fn a_gpu_that_is_held_too_long_is_not_called_free() {
        for status in [GpuStatus::Active, GpuStatus::Starting] {
            let mut watched = Watched::open(true, status, true);
            watched.switch(false);

            assert_eq!(watched.after(GPU_FREE), GpuState::NotFreed);
            assert_eq!(watched.report(GpuStatus::Off), GpuState::Freed);
        }
    }

    #[test]
    fn a_gpu_that_never_answers_is_not_available() {
        let mut watched = Watched::open(false, GpuStatus::Off, true);
        watched.switch(true);
        watched.report(GpuStatus::Starting);
        assert_eq!(watched.after(GPU_START - MOMENT), GpuState::Starting);
        assert_eq!(watched.after(MOMENT), GpuState::NotAvailable);

        let mut told = Watched::open(false, GpuStatus::Off, true);
        told.switch(true);
        assert_eq!(told.report(GpuStatus::NotAvailable), GpuState::NotAvailable);
    }

    #[test]
    fn a_gpu_that_stops_answering_fell_back() {
        for status in [GpuStatus::Off, GpuStatus::FellBackToCpu] {
            let mut watched = Watched::open(true, GpuStatus::Active, true);
            assert_eq!(watched.report(status), GpuState::FellBack);
            assert_eq!(watched.after(GPU_START), GpuState::FellBack);

            watched.switch(false);
            watched.report(GpuStatus::Off);
            assert_eq!(watched.switch(true), GpuState::Starting);
        }
    }

    #[test]
    fn a_window_that_opens_later_does_not_guess_why_the_gpu_is_unused() {
        let mut watched = Watched::open(true, GpuStatus::Off, true);

        assert_eq!(watched.see(), GpuState::Starting);
        assert_eq!(watched.after(GPU_START), GpuState::NotInUse);
    }

    #[test]
    fn between_two_apps_the_gpu_rests_and_then_starts_over() {
        let mut watched = Watched::open(true, GpuStatus::Active, true);
        assert_eq!(watched.see(), GpuState::InUse);

        assert_eq!(watched.clean(false), GpuState::AtRest);
        watched.after(GPU_START * 3);
        watched.facts.status = GpuStatus::Off;
        assert_eq!(watched.clean(true), GpuState::Starting);

        watched.report(GpuStatus::Active);
        watched.after(GPU_START);
        assert_eq!(watched.report(GpuStatus::Starting), GpuState::Starting);
    }

    #[test]
    fn a_helper_that_dies_between_two_apps_fell_back() {
        for was_on in [false, true] {
            let mut watched = Watched::open(was_on, GpuStatus::Off, true);
            watched.switch(true);
            assert_eq!(watched.report(GpuStatus::Active), GpuState::InUse);

            watched.facts.status = GpuStatus::Off;
            assert_eq!(watched.clean(false), GpuState::AtRest);
            watched.facts.status = GpuStatus::Starting;
            assert_eq!(watched.clean(true), GpuState::Starting);
            assert_eq!(watched.after(GPU_START - MOMENT), GpuState::Starting);
            assert_eq!(watched.after(MOMENT), GpuState::FellBack);
        }
    }

    #[test]
    fn the_gpu_is_not_called_free_while_the_helper_is_there() {
        let mut watched = Watched::open(true, GpuStatus::Active, true);
        watched.facts.helper = HelperState::Ending;
        watched.facts.status = GpuStatus::Off;
        assert_eq!(watched.switch(false), GpuState::Freeing);
        assert_eq!(watched.gpu.spoken(), "");
        assert_eq!(watched.after(GPU_FREE - MOMENT), GpuState::Freeing);
        assert_eq!(watched.after(MOMENT), GpuState::NotFreed);

        for (helper, state) in [
            (HelperState::NotEnded, GpuState::NotEnded),
            (HelperState::AnotherCopyRuns, GpuState::HeldByAnotherCopy),
        ] {
            assert_eq!(watched.helper(helper), state);
            assert_eq!(watched.gpu.spoken(), state.sentence());
            assert!(watched.gpu.is_warning());
        }
        assert_eq!(watched.helper(HelperState::Obeys), GpuState::Freed);
        assert_eq!(watched.gpu.spoken(), GpuState::Freed.sentence());
        assert!(!watched.gpu.is_warning());
    }

    #[test]
    fn a_helper_that_did_not_start_shows_before_an_app_needs_it() {
        for is_cleaning in [false, true] {
            let mut watched = Watched::open(false, GpuStatus::Off, is_cleaning);
            watched.switch(true);
            assert_eq!(
                watched.helper(HelperState::NotStarted),
                GpuState::NotStarted
            );
            assert_eq!(watched.gpu.spoken(), GpuState::NotStarted.sentence());
            assert!(watched.gpu.is_warning());
        }

        // The one from the last logon is still at work.
        let mut watched = Watched::open(true, GpuStatus::Active, true);
        assert_eq!(watched.helper(HelperState::NotStarted), GpuState::InUse);
    }

    #[test]
    fn a_helper_that_a_logon_loses_adds_its_own_sentence() {
        let mut watched = Watched::open(true, GpuStatus::Active, true);
        assert_eq!(watched.helper(HelperState::NotAtLogon), GpuState::InUse);

        let help = format!("{} {NOT_AT_LOGON}", GpuState::InUse.sentence());
        assert_eq!(watched.gpu.help(), help);
        assert!(watched.gpu.is_warning());
        assert_eq!(watched.gpu.spoken(), NOT_AT_LOGON);

        watched.helper(HelperState::Obeys);
        assert_eq!(watched.gpu.help(), GpuState::InUse.sentence());
        assert!(!watched.gpu.is_warning());
    }

    #[test]
    fn a_system_without_a_helper_says_so_whatever_the_host_reports() {
        for (is_wanted, status, is_cleaning) in [
            (false, GpuStatus::Off, false),
            (false, GpuStatus::NotAvailable, true),
            (true, GpuStatus::NotAvailable, true),
            (true, GpuStatus::Active, true),
        ] {
            let mut watched = Watched::open(is_wanted, status, is_cleaning);
            watched.facts.has_helper = false;

            assert_eq!(watched.see(), GpuState::NotHere);
            assert_eq!(watched.gpu.spoken(), "");
            assert!(!watched.gpu.is_warning());
        }
    }

    #[test]
    fn a_switch_that_is_off_has_no_other_line_than_that_the_gpu_is_free() {
        for status in [
            GpuStatus::Off,
            GpuStatus::NotAvailable,
            GpuStatus::FellBackToCpu,
        ] {
            for is_cleaning in [false, true] {
                let mut watched = Watched::open(false, status, is_cleaning);
                assert_eq!(watched.see(), GpuState::Freed);
            }
        }
    }

    #[test]
    fn with_no_frames_a_switch_that_is_on_says_that_the_gpu_rests() {
        for status in [
            GpuStatus::Off,
            GpuStatus::Starting,
            GpuStatus::Active,
            GpuStatus::NotAvailable,
            GpuStatus::FellBackToCpu,
        ] {
            let mut watched = Watched::open(true, status, false);
            assert_eq!(watched.after(GPU_START), GpuState::AtRest);
        }
    }

    #[test]
    fn the_time_to_start_counts_from_the_first_frame() {
        let mut watched = Watched::open(false, GpuStatus::Off, false);
        watched.switch(true);
        watched.after(GPU_START * 3);
        assert_eq!(watched.clean(true), GpuState::Starting);
        assert_eq!(watched.after(GPU_START - MOMENT), GpuState::Starting);
        assert_eq!(watched.after(MOMENT), GpuState::NotAvailable);
    }

    #[test]
    fn only_a_problem_carries_the_warning_and_nothing_in_between_is_spoken() {
        for (state, warns, is_spoken) in [
            (GpuState::AtRest, false, false),
            (GpuState::Freed, false, true),
            (GpuState::Starting, false, false),
            (GpuState::InUse, false, true),
            (GpuState::Freeing, false, false),
            (GpuState::NotAvailable, true, true),
            (GpuState::FellBack, true, true),
            (GpuState::NotInUse, false, false),
            (GpuState::NotFreed, true, true),
            (GpuState::NotStarted, true, true),
            (GpuState::NotEnded, true, true),
            (GpuState::HeldByAnotherCopy, true, true),
            (GpuState::NotHere, false, false),
        ] {
            assert_eq!(state.is_warning(), warns, "{state:?}");
            assert_eq!(state.is_spoken(), is_spoken, "{state:?}");
        }
    }

    #[test]
    fn the_words_are_the_ones_in_the_design() {
        let design = DESIGN.split_whitespace().collect::<Vec<_>>().join(" ");
        for state in [
            GpuState::AtRest,
            GpuState::Freed,
            GpuState::Starting,
            GpuState::InUse,
            GpuState::Freeing,
            GpuState::NotAvailable,
            GpuState::FellBack,
            GpuState::NotInUse,
            GpuState::NotFreed,
            GpuState::NotStarted,
            GpuState::NotEnded,
            GpuState::HeldByAnotherCopy,
            GpuState::NotHere,
        ] {
            assert!(design.contains(&format!("“{}”", state.sentence())));
        }
        assert!(design.contains(&format!("“{NOT_AT_LOGON}”")));
    }
}
