//! Counts what a benchmark asks of the allocator. Every target takes this
//! module with the harness, so all of them allocate through [`Counting`]. When
//! it counts another way, raise the `version` of each target's `Benchmark`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[global_allocator]
static ALLOCATOR: Counting = Counting {
    on: AtomicBool::new(false),
    requests: AtomicU64::new(0),
    bytes: AtomicU64::new(0),
};

/// The system's allocator, which a program without one of its own uses too. It
/// counts what it is asked for while it is on, on every thread. While it is
/// off, as in the timed passes, a request costs one look at `on` more.
struct Counting {
    on: AtomicBool,
    requests: AtomicU64,
    bytes: AtomicU64,
}

/// How often memory was asked for, and how much of it. Growing or shrinking an
/// allocation is one more request, for its whole new size. Giving memory back
/// is none.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Allocations {
    pub requests: u64,
    pub bytes: u64,
}

impl Counting {
    fn note(&self, size: usize) {
        if self.on.load(Relaxed) {
            self.requests.fetch_add(1, Relaxed);
            self.bytes.fetch_add(size as u64, Relaxed);
        }
    }
}

// A global allocator can only be an `unsafe impl`. It is sound because each
// method hands its arguments to `System` as they are and returns what that
// gave, so `System` keeps the whole contract. `note` only touches atomics: it
// neither allocates nor panics.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.note(layout.size());
        // SAFETY: the caller keeps the contract of `alloc`, which is the same.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        self.note(layout.size());
        // SAFETY: the caller keeps the contract of `alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        self.note(new_size);
        // SAFETY: the caller keeps the contract of `realloc`, and `System` gave
        // the block, since every other method hands on to it too.
        unsafe { System.realloc(block, layout, new_size) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: as in `realloc`.
        unsafe { System.dealloc(block, layout) }
    }
}

/// What was counted since the program started.
pub fn so_far() -> Allocations {
    Allocations {
        requests: ALLOCATOR.requests.load(Relaxed),
        bytes: ALLOCATOR.bytes.load(Relaxed),
    }
}

/// Counts while `run` runs.
pub fn counting<T>(run: impl FnOnce() -> T) -> T {
    ALLOCATOR.on.store(true, Relaxed);
    let result = run();
    ALLOCATOR.on.store(false, Relaxed);
    result
}
