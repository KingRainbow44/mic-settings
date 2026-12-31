use std::cell::Cell;

thread_local! {
    static POINTS_LEFT: Cell<Option<u32>> = const { Cell::new(None) };
}

/// Makes the panic point after `skipped` others on this thread panic, once.
pub(super) fn arm(skipped: u32) {
    POINTS_LEFT.set(Some(skipped));
}

/// Was the armed point never reached?
pub(super) fn disarm() -> bool {
    POINTS_LEFT.take().is_some()
}

pub(super) fn pass() {
    match POINTS_LEFT.take() {
        Some(0) => panic!("asked for by the test"),
        left => POINTS_LEFT.set(left.map(|left| left - 1)),
    }
}
