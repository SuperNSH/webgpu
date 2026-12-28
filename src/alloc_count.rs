use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::Barrier,
    time::Duration,
};

struct Counting;

thread_local! {
    #[cfg_attr(
        target_os = "android",
        allow(
            clippy::missing_const_for_thread_local,
            reason = "fires on const blocks: rust-clippy issue 13422"
        )
    )]
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call forwards to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        // SAFETY: forwarded from this function's contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded from this function's contract.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        // SAFETY: forwarded from this function's contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

pub(crate) fn allocations() -> usize {
    ALLOCATIONS.with(Cell::get)
}

// why: parking_lot allocates the first time a thread parks, which any lock held by a parallel test can cause.
pub(crate) fn park_once() {
    let gate = parking_lot::Mutex::new(());
    let held = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _gate = gate.lock();
            held.wait();
            std::thread::sleep(Duration::from_millis(20));
        });
        held.wait();
        drop(gate.lock());
    });
}
