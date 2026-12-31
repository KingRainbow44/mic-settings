//! Measures, and changes nothing. Run it by hand in a release build with `--ignored --nocapture`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mic_settings_dsp::{FRAME_SAMPLES, Remover, RemoverControls};
use mic_settings_model::SelectiveRemover;

struct SizingAllocator;

#[global_allocator]
static ALLOCATOR: SizingAllocator = SizingAllocator;

static HELD_BYTES: AtomicUsize = AtomicUsize::new(0);
static MOST_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every method hands its arguments to `System` unchanged, which upholds the contract.
unsafe impl GlobalAlloc for SizingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held_bytes = HELD_BYTES.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        MOST_BYTES.fetch_max(held_bytes, Ordering::Relaxed);
        // SAFETY: our caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        HELD_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: `pointer` came from `System` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

const ALL: RemoverControls = RemoverControls {
    remove_keyboard: true,
    remove_mouse: true,
    remove_hiss: true,
    use_gpu: false,
};

fn cost_of(remover: &mut SelectiveRemover, mut frame: [f32; FRAME_SAMPLES]) -> Duration {
    let start = Instant::now();
    remover.process_frame(black_box(&mut frame), &ALL);
    start.elapsed()
}

fn median(mut costs: Vec<Duration>) -> Duration {
    costs.sort_unstable();
    costs[costs.len() / 2]
}

#[test]
#[ignore = "measures the memory and the speed of a release build"]
fn the_memory_it_takes_and_what_silence_costs() {
    let before_bytes = HELD_BYTES.load(Ordering::Relaxed);
    MOST_BYTES.store(before_bytes, Ordering::Relaxed);
    let start = Instant::now();
    let mut remover = SelectiveRemover::built_in();
    let built_in = start.elapsed();
    let held_bytes = HELD_BYTES.load(Ordering::Relaxed) - before_bytes;
    let most_bytes = MOST_BYTES.load(Ordering::Relaxed) - before_bytes;
    println!("{held_bytes} bytes held, {most_bytes} at most while it is built in {built_in:?}");

    let sound = |frame: usize| {
        std::array::from_fn(|n| 0.2 * ((frame * FRAME_SAMPLES + n) as f32 * 0.05).sin())
    };
    let mut silent_remover = SelectiveRemover::built_in();
    for frame in 0..500 {
        cost_of(&mut remover, sound(frame));
        cost_of(&mut silent_remover, sound(frame));
    }

    // In turns, so another program that slows us down slows both.
    let (in_sound, in_silence) = (0..3_000)
        .map(|frame| {
            let in_sound = cost_of(&mut remover, sound(500 + frame));
            (in_sound, cost_of(&mut silent_remover, [0.0; FRAME_SAMPLES]))
        })
        .unzip();
    let (in_sound, in_silence) = (median(in_sound), median(in_silence));
    println!("one frame of sound {in_sound:?}, of 30 s of silence after sound {in_silence:?}");
    assert!(in_silence < in_sound.mul_f32(1.2));
}
