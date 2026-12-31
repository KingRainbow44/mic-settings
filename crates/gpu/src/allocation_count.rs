use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

thread_local! {
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

fn count_call() {
    CALLS.with(|calls| calls.set(calls.get() + 1));
}

// SAFETY: every method hands its arguments to `System` unchanged, which upholds the contract.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_call();
        // SAFETY: our caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count_call();
        // SAFETY: `pointer` came from `System` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_bytes: usize) -> *mut u8 {
        count_call();
        // SAFETY: `pointer` came from `System` with this layout.
        unsafe { System.realloc(pointer, layout, new_bytes) }
    }
}

/// Counts what this thread allocates, grows and frees while `run` runs.
pub(crate) fn allocator_calls(run: impl FnOnce()) -> usize {
    let calls_before = CALLS.with(Cell::get);
    run();

    CALLS.with(Cell::get) - calls_before
}

#[test]
fn the_counter_sees_an_allocation_and_its_release() {
    assert_eq!(
        allocator_calls(|| drop(std::hint::black_box(Box::new(1)))),
        2
    );
}
