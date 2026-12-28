// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
//! Test-only per-thread real-time heap allocation/deallocation accounting.
//! Modeled on `modules/binaural-renderer/tests/support/allocations.rs`.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Role {
    Submit = 1,
    Worker = 2,
    Writer = 3,
    Release = 4,
}

const ROLE_COUNT: usize = 4;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static ALLOCS: [AtomicUsize; ROLE_COUNT] = [
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
];
static DEALLOCS: [AtomicUsize; ROLE_COUNT] = [
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
];
static TEST_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    static CURRENT_ROLE: Cell<u8> = const { Cell::new(0) };
    static THREAD_COUNT: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

struct RtAllocCounter;

#[global_allocator]
static GLOBAL: RtAllocCounter = RtAllocCounter;

// SAFETY: Every operation is forwarded unchanged to System. The default
// realloc and alloc_zeroed methods also delegate to these hooks. Reading the
// constant-initialized TLS cells does not allocate.
unsafe impl GlobalAlloc for RtAllocCounter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        THREAD_COUNT.with(|v| {
            if let Some((a, d)) = v.get() {
                v.set(Some((a + 1, d)));
            }
        });
        if ACTIVE.load(Ordering::Relaxed) {
            let role = CURRENT_ROLE.with(Cell::get);
            if role != 0 {
                ALLOCS[(role - 1) as usize].fetch_add(1, Ordering::Relaxed);
            }
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        THREAD_COUNT.with(|v| {
            if let Some((a, d)) = v.get() {
                v.set(Some((a, d + 1)));
            }
        });
        if ACTIVE.load(Ordering::Relaxed) {
            let role = CURRENT_ROLE.with(Cell::get);
            if role != 0 {
                DEALLOCS[(role - 1) as usize].fetch_add(1, Ordering::Relaxed);
            }
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

pub(crate) fn start() {
    assert_eq!(THREAD_COUNT.replace(Some((0, 0))), None);
    // Positive control before the measured interval: a disconnected
    // allocator hook must not make a zero-activity assertion pass.
    drop(std::hint::black_box(Box::new(1_u32)));
    assert_eq!(THREAD_COUNT.replace(Some((0, 0))), Some((1, 1)));
}

pub(crate) fn assert_none() {
    assert_eq!(
        THREAD_COUNT.replace(None),
        Some((0, 0)),
        "render thread (allocations, frees)"
    );
}

pub(crate) struct RoleGuard {
    prev: u8,
}

impl RoleGuard {
    pub(crate) fn enter(role: Role) -> Self {
        let prev = CURRENT_ROLE.with(|cell| cell.replace(role as u8));
        Self { prev }
    }
}

impl Drop for RoleGuard {
    fn drop(&mut self) {
        let prev = self.prev;
        CURRENT_ROLE.with(|cell| cell.set(prev));
    }
}

pub(crate) struct Session {
    _lock: MutexGuard<'static, ()>,
}

impl Session {
    pub(crate) fn start() -> Self {
        let lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Self::reset_counters();
        ACTIVE.store(true, Ordering::Release);
        // Positive control before the measured interval: verify the global
        // allocator hook actually records allocations and deallocations.
        {
            let _guard = RoleGuard::enter(Role::Submit);
            drop(std::hint::black_box(Box::new(1_u32)));
        }
        assert_eq!(
            Self::counts(Role::Submit),
            (1, 1),
            "positive control failed: global allocator hook did not observe allocation"
        );
        Self::reset_counters();
        Self { _lock: lock }
    }

    fn reset_counters() {
        for i in 0..ROLE_COUNT {
            ALLOCS[i].store(0, Ordering::Release);
            DEALLOCS[i].store(0, Ordering::Release);
        }
    }

    pub(crate) fn counts(role: Role) -> (usize, usize) {
        let idx = (role as usize) - 1;
        (
            ALLOCS[idx].load(Ordering::Acquire),
            DEALLOCS[idx].load(Ordering::Acquire),
        )
    }

    pub(crate) fn assert_all_zero(&self) {
        for role in [Role::Submit, Role::Worker, Role::Writer, Role::Release] {
            assert_eq!(
                Self::counts(role),
                (0, 0),
                "RT role {role:?} performed (allocations, deallocations)"
            );
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
        Self::reset_counters();
    }
}
