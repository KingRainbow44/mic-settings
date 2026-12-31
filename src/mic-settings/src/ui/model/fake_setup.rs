use std::sync::{Arc, Mutex, MutexGuard, Weak};

use super::listener::Running;
use super::setup::{SetupReading, SetupTools, Step, StepState};
use crate::setup::verdict::Verdict;

/// A PC that stands as a test says. No step touches the real one.
#[derive(Clone)]
pub struct FakeSetup(Arc<Mutex<FakePc>>);

struct FakePc {
    reading: SetupReading,
    state: StepState,
    steps: Vec<Step>,
    /// Lives as long as someone asks for the state of the step.
    watch: Weak<()>,
}

impl FakeSetup {
    pub fn new(reading: SetupReading) -> Self {
        Self(Arc::new(Mutex::new(FakePc {
            reading,
            state: StepState::WaitingForPermission,
            steps: Vec::new(),
            watch: Weak::new(),
        })))
    }

    fn pc(&self) -> MutexGuard<'_, FakePc> {
        self.0.lock().unwrap()
    }

    pub fn set_reading(&self, reading: SetupReading) {
        self.pc().reading = reading;
    }

    /// The user says yes to Windows.
    pub fn permit(&self) {
        self.pc().state = StepState::Running;
    }

    /// Ends the step and leaves the PC as `reading` says.
    pub fn end(&self, verdict: Verdict, reading: SetupReading) {
        self.set_reading(reading.clone());
        self.pc().state = StepState::Ended { verdict, reading };
    }

    pub fn is_watched(&self) -> bool {
        self.pc().watch.strong_count() > 0
    }

    /// Every step that was started.
    pub fn steps(&self) -> Vec<Step> {
        self.pc().steps.clone()
    }
}

impl SetupTools for FakeSetup {
    fn read(&self) -> SetupReading {
        self.pc().reading.clone()
    }

    fn start(&self, step: &Step) -> Running<StepState> {
        let mut pc = self.pc();
        pc.steps.push(step.clone());
        pc.state = StepState::WaitingForPermission;
        let (fake, watch) = (self.clone(), Arc::new(()));
        pc.watch = Arc::downgrade(&watch);

        Box::new(move || {
            let _watch = &watch;
            fake.pc().state.clone()
        })
    }
}
