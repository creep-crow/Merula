//! Test-only per-thread heap accounting. Other tests can run in parallel.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

struct Count;
thread_local! { static COUNT: Cell<Option<(usize, usize)>>=const { Cell::new(None) }; }

#[global_allocator]
static GLOBAL: Count = Count;

// SAFETY: Every operation is forwarded unchanged to System. The default
// realloc and alloc_zeroed methods also use these hooks. Reading this
// constant-initialized TLS cell does not allocate.
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        COUNT.with(|v| {
            if let Some((a, d)) = v.get() {
                v.set(Some((a + 1, d)))
            }
        });
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        COUNT.with(|v| {
            if let Some((a, d)) = v.get() {
                v.set(Some((a, d + 1)))
            }
        });
        unsafe { System.dealloc(pointer, layout) }
    }
}

pub fn start() {
    assert_eq!(COUNT.replace(Some((0, 0))), None);
    // Positive control before the measured interval: a disconnected
    // allocator hook must not make a zero-activity assertion pass.
    drop(std::hint::black_box(Box::new(1_u32)));
    assert_eq!(COUNT.replace(Some((0, 0))), Some((1, 1)));
}

pub fn assert_none() {
    assert_eq!(finish(), (0, 0), "render thread (allocations, frees)");
}

pub fn finish() -> (usize, usize) {
    COUNT.replace(None).expect("allocator probe was not armed")
}
