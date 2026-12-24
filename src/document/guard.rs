//! Limits what reading a PDF can take.
//!
//! A small file can unfold to any size, and the library that reads it cannot be
//! told how much memory to use. So the thread that runs it is stopped at the
//! allocation that goes too far. It is never resumed: the process is about to
//! end, and the thread that waits for it reports the reason.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const MAX_BYTES: isize = 1024 * 1024 * 1024;

/// The thread that reads a PDF.
pub(super) const THREAD: &str = "ard-pdf";

/// Set when a thread was stopped.
static IS_EXHAUSTED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// What this thread holds, if it is limited.
    static HELD: Cell<Option<isize>> = const { Cell::new(None) };
}

/// Limits the current thread from now on.
pub(super) fn limit_this_thread() {
    IS_EXHAUSTED.store(false, Ordering::Relaxed);
    HELD.set(Some(0));
}

pub(super) fn is_exhausted() -> bool {
    IS_EXHAUSTED.load(Ordering::Relaxed)
}

/// The allocator of the system, with the limit. Only the program sets it: a
/// library must not decide this for its users.
pub struct Allocator;

fn count(change: isize) {
    // Threads that end no longer have the value.
    let held = HELD.try_with(Cell::get).ok().flatten();
    let Some(held) = held else { return };
    let held = held.saturating_add(change);
    let _ = HELD.try_with(|cell| cell.set(Some(held)));
    if change > 0 && held > MAX_BYTES {
        IS_EXHAUSTED.store(true, Ordering::Relaxed);
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }
}

// SAFETY: every call goes to the allocator of the system unchanged.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size().cast_signed());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size().cast_signed());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size.cast_signed() - layout.size().cast_signed());
        unsafe { System.realloc(block, layout, size) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        count(-layout.size().cast_signed());
        unsafe { System.dealloc(block, layout) }
    }
}

/// Keeps a failure of the library off standard error. It is reported as an
/// error of the command.
pub fn silence_panics() {
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() != Some(THREAD) {
            print(info);
        }
    }));
}
