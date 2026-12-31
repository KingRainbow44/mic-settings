//! The process that works on the GPU: when it starts, and when it has to be gone.

use std::sync::Arc;
use std::time::Instant;

use tracing::warn;

use crate::ui::tokens::HELPER_ENDS;

/// Starts and ends the helper of this PC.
pub trait GpuTools: Send + Sync {
    /// Can take a moment, so it belongs on a background thread.
    fn call(&self, call: HelperCall) -> anyhow::Result<Called>;
}

/// What came of a call that Windows did not refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Called {
    Done,
    /// We only end helpers of our own program.
    #[cfg_attr(
        not(any(windows, test)),
        expect(dead_code, reason = "only Windows has a helper")
    )]
    AnotherCopyRuns,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperCall {
    /// It goes on without the window. If another one runs, the new one ends by itself.
    Start,
    /// For one that is still there.
    End,
    StartAtLogon,
    ForgetLogon,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HelperState {
    /// Did what the switch says, as far as we know.
    #[default]
    Obeys,
    Ending,
    NotStarted,
    /// It runs, but it doesn't come back after a logon.
    NotAtLogon,
    NotEnded,
    /// The one that is still there belongs to another copy of the program.
    AnotherCopyRuns,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Errand {
    Start,
    /// Turning the switch off and on gets rid of a helper that hangs.
    StartAfresh,
    ForgetLogon,
    End,
    /// For a window that closes and can't wait.
    ForgetAndEnd,
}

/// One errand, away from the window.
pub struct HelperJob {
    tools: Arc<dyn GpuTools>,
    errand: Errand,
}

pub struct HelperAnswer {
    errand: Errand,
    outcome: HelperState,
}

impl HelperJob {
    pub fn run(self) -> HelperAnswer {
        let outcome = match self.errand {
            Errand::Start => self.start(),
            Errand::StartAfresh => {
                self.does(HelperCall::End);
                self.start()
            }
            Errand::ForgetLogon => {
                // A helper that starts with the switch off ends at once, so nobody has to know.
                self.does(HelperCall::ForgetLogon);
                HelperState::Obeys
            }
            Errand::End => self.end(),
            Errand::ForgetAndEnd => {
                self.does(HelperCall::ForgetLogon);
                self.end()
            }
        };

        HelperAnswer { errand: self.errand, outcome }
    }

    fn start(&self) -> HelperState {
        if !self.does(HelperCall::Start) {
            HelperState::NotStarted
        } else if !self.does(HelperCall::StartAtLogon) {
            HelperState::NotAtLogon
        } else {
            HelperState::Obeys
        }
    }

    fn end(&self) -> HelperState {
        match self.call(HelperCall::End) {
            Some(Called::Done) => HelperState::Obeys,
            Some(Called::AnotherCopyRuns) => HelperState::AnotherCopyRuns,
            None => HelperState::NotEnded,
        }
    }

    fn does(&self, call: HelperCall) -> bool {
        self.call(call).is_some()
    }

    fn call(&self, call: HelperCall) -> Option<Called> {
        self.tools
            .call(call)
            .inspect_err(|error| warn!("the GPU helper refused {call:?}: {error:#}"))
            .ok()
    }
}

/// Follows the switch with one errand at a time.
pub struct GpuHelper {
    tools: Arc<dyn GpuTools>,
    /// Nothing until we know what the switch asks for.
    is_wanted: Option<bool>,
    switched_at: Instant,
    next: Option<(Errand, Instant)>,
    is_busy: bool,
    outcome: HelperState,
}

impl GpuHelper {
    pub fn new(tools: Arc<dyn GpuTools>, now: Instant) -> Self {
        Self {
            tools,
            is_wanted: None,
            switched_at: now,
            next: None,
            is_busy: false,
            outcome: HelperState::Obeys,
        }
    }

    pub fn state(&self) -> HelperState {
        let has_errands = self.is_busy || self.next.is_some();
        if has_errands && self.is_wanted == Some(false) {
            HelperState::Ending
        } else {
            self.outcome
        }
    }

    pub fn follow(&mut self, is_wanted: bool, now: Instant) {
        let errand = match (self.is_wanted.replace(is_wanted), is_wanted) {
            (Some(true), true) | (Some(false), false) => return,
            // A logon may have lost it, but one that runs may be in the middle of a call.
            (None, true) => Errand::Start,
            (Some(false), true) => Errand::StartAfresh,
            // The window before this one may have closed too soon to see to it.
            (Some(true) | None, false) => Errand::ForgetLogon,
        };

        self.switched_at = now;
        self.outcome = HelperState::Obeys;
        self.next = Some((errand, now));
    }

    /// Nothing while an errand runs, because the next one waits for its answer.
    pub fn due_at(&self) -> Option<Instant> {
        let (_, due_at) = self.next.filter(|_| !self.is_busy)?;

        Some(due_at)
    }

    /// Hands out the errand that is due. The caller runs it and reports with `answered`.
    pub fn take_job(&mut self, now: Instant) -> Option<HelperJob> {
        if self.due_at().is_none_or(|due_at| now < due_at) {
            return None;
        }
        let (errand, _) = self.next.take()?;
        self.is_busy = true;

        Some(HelperJob { tools: self.tools.clone(), errand })
    }

    /// What is left to do for the switch, all at once, because the window closes.
    pub fn take_last_job(&mut self) -> Option<HelperJob> {
        if self.state() != HelperState::Ending {
            return None;
        }
        self.next = None;
        self.is_busy = false;

        Some(HelperJob {
            tools: self.tools.clone(),
            errand: Errand::ForgetAndEnd,
        })
    }

    pub fn answered(&mut self, answer: HelperAnswer) {
        self.is_busy = false;
        // Someone pressed the switch meanwhile, so this is old news.
        if self.next.is_some() {
            return;
        }

        self.outcome = answer.outcome;
        if answer.errand == Errand::ForgetLogon {
            self.next = Some((Errand::End, self.switched_at + HELPER_ENDS));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::HelperCall::{End, ForgetLogon, Start, StartAtLogon};
    use super::*;
    use crate::ui::model::FakeGpu;

    const MOMENT: Duration = Duration::from_millis(1);

    struct Watched {
        tools: FakeGpu,
        helper: GpuHelper,
        now: Instant,
    }

    impl Watched {
        fn new() -> Self {
            let (tools, now) = (FakeGpu::default(), Instant::now());
            let helper = GpuHelper::new(Arc::new(tools.clone()), now);

            Self { tools, helper, now }
        }

        fn switch(&mut self, is_on: bool) {
            self.helper.follow(is_on, self.now);
        }

        fn take(&mut self) -> Option<HelperJob> {
            self.helper.take_job(self.now)
        }

        /// Runs everything that is due by then, and returns what it did.
        fn after(&mut self, time: Duration) -> Vec<HelperCall> {
            self.now += time;
            while let Some(job) = self.take() {
                self.helper.answered(job.run());
            }

            self.tools.take_calls()
        }
    }

    const START: [HelperCall; 2] = [Start, StartAtLogon];
    const START_AFRESH: [HelperCall; 3] = [End, Start, StartAtLogon];

    #[test]
    fn a_window_that_opens_starts_a_helper_only_with_the_switch_on() {
        let mut on = Watched::new();
        on.switch(true);
        assert_eq!(on.after(Duration::ZERO), START);
        on.switch(true);
        assert!(on.after(HELPER_ENDS * 9).is_empty());

        let mut off = Watched::new();
        off.switch(false);
        assert!(!off.after(HELPER_ENDS * 9).contains(&Start));
        off.switch(true);
        assert_eq!(off.after(Duration::ZERO), START_AFRESH);
    }

    #[test]
    fn a_window_that_opens_with_the_switch_off_ends_what_the_last_one_left() {
        let mut watched = Watched::new();
        watched.switch(false);
        assert_eq!(watched.after(Duration::ZERO), [ForgetLogon]);
        assert!(watched.after(HELPER_ENDS - MOMENT).is_empty());
        assert_eq!(watched.after(MOMENT), [End]);

        watched.switch(false);
        assert!(watched.after(HELPER_ENDS * 9).is_empty());
    }

    #[test]
    fn a_helper_gets_its_time_to_end_by_itself() {
        let mut watched = Watched::new();
        watched.switch(true);
        watched.after(Duration::ZERO);

        watched.switch(false);
        assert_eq!(watched.helper.state(), HelperState::Ending);
        assert_eq!(watched.after(Duration::ZERO), [ForgetLogon]);
        assert!(watched.after(HELPER_ENDS - MOMENT).is_empty());
        assert_eq!(watched.helper.state(), HelperState::Ending);

        assert_eq!(watched.after(MOMENT), [End]);
        assert_eq!(watched.helper.state(), HelperState::Obeys);
        assert_eq!(watched.helper.due_at(), None);
    }

    #[test]
    fn a_press_before_the_helper_is_gone_starts_a_new_one_at_once() {
        let mut watched = Watched::new();
        watched.switch(true);
        watched.after(Duration::ZERO);
        watched.switch(false);
        watched.after(HELPER_ENDS / 2);

        watched.switch(true);
        assert_eq!(watched.after(Duration::ZERO), START_AFRESH);
        assert_eq!(watched.helper.state(), HelperState::Obeys);
        assert!(watched.after(HELPER_ENDS * 9).is_empty());
    }

    #[test]
    fn a_press_during_an_errand_waits_for_its_end_and_wins() {
        let mut watched = Watched::new();
        watched.switch(true);
        let starting = watched.take().unwrap();
        watched.switch(false);
        assert_eq!(watched.helper.due_at(), None);
        assert!(watched.take().is_none());

        watched.tools.refuse(Start);
        watched.helper.answered(starting.run());
        watched.tools.take_calls();
        assert_eq!(watched.helper.state(), HelperState::Ending);
        assert_eq!(watched.after(HELPER_ENDS), [ForgetLogon, End]);

        watched.tools.allow_all();
        watched.switch(true);
        watched.after(Duration::ZERO);
        watched.switch(false);
        let forgetting = watched.take().unwrap();
        watched.switch(true);
        watched.helper.answered(forgetting.run());
        watched.tools.take_calls();
        assert_eq!(watched.after(HELPER_ENDS * 9), START_AFRESH);
    }

    #[test]
    fn a_refusal_is_known_until_the_next_press() {
        for (refused, expected) in [
            (Start, HelperState::NotStarted),
            (StartAtLogon, HelperState::NotAtLogon),
            // The old one may be gone all the same, and the new one tells.
            (End, HelperState::Obeys),
        ] {
            let mut watched = Watched::new();
            watched.switch(false);
            watched.tools.refuse(refused);
            watched.switch(true);
            watched.after(Duration::ZERO);
            assert_eq!(watched.helper.state(), expected, "{refused:?}");
        }

        let mut watched = Watched::new();
        watched.switch(true);
        watched.after(Duration::ZERO);
        watched.tools.refuse(ForgetLogon);
        watched.tools.refuse(End);
        watched.switch(false);
        watched.after(Duration::ZERO);
        assert_eq!(watched.helper.state(), HelperState::Ending);
        watched.after(HELPER_ENDS);
        assert_eq!(watched.helper.state(), HelperState::NotEnded);
        watched.switch(true);
        assert_eq!(watched.helper.state(), HelperState::Obeys);
    }

    #[test]
    fn a_helper_of_another_copy_that_stays_is_known_until_the_next_press() {
        let mut watched = Watched::new();
        watched.switch(true);
        watched.after(Duration::ZERO);
        watched.tools.let_another_copy_run();
        watched.switch(false);
        watched.after(HELPER_ENDS - MOMENT);
        assert_eq!(watched.helper.state(), HelperState::Ending);

        watched.after(MOMENT);
        assert_eq!(watched.helper.state(), HelperState::AnotherCopyRuns);
        watched.switch(true);
        assert_eq!(watched.after(Duration::ZERO), START_AFRESH);
        assert_eq!(watched.helper.state(), HelperState::Obeys);
    }

    #[test]
    fn a_helper_that_did_not_start_is_not_wanted_at_the_next_logon() {
        let mut watched = Watched::new();
        watched.tools.refuse(Start);
        watched.switch(true);

        assert_eq!(watched.after(Duration::ZERO), [Start]);
    }
}
