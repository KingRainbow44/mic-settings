use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn count() {
    CALLS.with(|calls| calls.set(calls.get() + 1));
}

// SAFETY: every call goes straight to the system allocator, the counter allocates nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller upholds the contract of 'GlobalAlloc'.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        // SAFETY: the caller upholds the contract of 'GlobalAlloc'.
        unsafe { System.dealloc(pointer, layout) }
    }
}

/// Counts what this thread allocates and frees while `work` runs.
pub(crate) fn allocations_in(work: impl FnOnce()) -> usize {
    let before = CALLS.get();
    work();

    CALLS.get() - before
}

#[test]
fn the_counter_sees_an_allocation_and_its_release() {
    assert_eq!(allocations_in(|| drop(Box::new(1_u8))), 2);
}
