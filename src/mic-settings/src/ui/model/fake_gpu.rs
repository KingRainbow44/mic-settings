use std::mem;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::ensure;

use super::gpu_helper::{Called, GpuTools, HelperCall};

/// Writes down what the window asks of the helper, and starts none.
#[derive(Clone, Default)]
pub struct FakeGpu(Arc<Mutex<FakeHelper>>);

#[derive(Default)]
struct FakeHelper {
    calls: Vec<HelperCall>,
    refused: Vec<HelperCall>,
    another_copy_runs: bool,
}

impl FakeGpu {
    fn helper(&self) -> MutexGuard<'_, FakeHelper> {
        self.0.lock().unwrap()
    }

    /// Every call since the last time we asked.
    pub fn take_calls(&self) -> Vec<HelperCall> {
        mem::take(&mut self.helper().calls)
    }

    /// Lets every later call of this kind fail.
    pub fn refuse(&self, call: HelperCall) {
        self.helper().refused.push(call);
    }

    pub fn allow_all(&self) {
        self.helper().refused.clear();
    }

    /// From now on the only helper to end is one that we may not end.
    pub fn let_another_copy_run(&self) {
        self.helper().another_copy_runs = true;
    }
}

impl GpuTools for FakeGpu {
    fn call(&self, call: HelperCall) -> anyhow::Result<Called> {
        let mut helper = self.helper();
        helper.calls.push(call);
        ensure!(!helper.refused.contains(&call), "the test refuses it");

        Ok(if helper.another_copy_runs && call == HelperCall::End {
            Called::AnotherCopyRuns
        } else {
            Called::Done
        })
    }
}
