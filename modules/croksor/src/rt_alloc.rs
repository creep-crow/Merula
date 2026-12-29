// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
//! Test-only per-thread real-time heap allocation/deallocation accounting.
//! Modeled on `modules/binaural-renderer/tests/support/allocations.rs`.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicU64, AtomicUsize, Ordering},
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

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
static ACTIVE_SESSION: AtomicU64 = AtomicU64::new(0);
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
    static CURRENT_SESSION: Cell<u64> = const { Cell::new(0) };
    static NEXT_PIPELINE_SESSION: Cell<u64> = const { Cell::new(0) };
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
        let active = ACTIVE_SESSION.load(Ordering::Relaxed);
        if active != 0 && CURRENT_SESSION.with(Cell::get) == active {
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
        let active = ACTIVE_SESSION.load(Ordering::Relaxed);
        if active != 0 && CURRENT_SESSION.with(Cell::get) == active {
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

pub(crate) fn reserve_session_id() -> u64 {
    NEXT_SESSION.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn set_next_pipeline_session(session_id: u64) {
    NEXT_PIPELINE_SESSION.with(|cell| cell.set(session_id));
}

pub(crate) fn take_next_pipeline_session() -> u64 {
    NEXT_PIPELINE_SESSION.with(|cell| cell.replace(0))
}

pub(crate) struct RoleGuard {
    prev_role: u8,
    prev_session: u64,
}

impl RoleGuard {
    pub(crate) fn enter_session(role: Role, session_id: u64) -> Self {
        let prev_role = CURRENT_ROLE.with(|cell| cell.replace(role as u8));
        let prev_session = CURRENT_SESSION.with(|cell| cell.replace(session_id));
        Self {
            prev_role,
            prev_session,
        }
    }
}

impl Drop for RoleGuard {
    fn drop(&mut self) {
        let prev_role = self.prev_role;
        let prev_session = self.prev_session;
        CURRENT_ROLE.with(|cell| cell.set(prev_role));
        CURRENT_SESSION.with(|cell| cell.set(prev_session));
    }
}

pub(crate) struct Session {
    _lock: MutexGuard<'static, ()>,
}

impl Session {
    pub(crate) fn start_for(session_id: u64) -> Self {
        assert_ne!(session_id, 0, "session_id must be non-zero");
        let lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Self::reset_counters();
        ACTIVE_SESSION.store(session_id, Ordering::Release);
        // Positive control before the measured interval: verify the global
        // allocator hook actually records allocations and deallocations.
        {
            let _guard = RoleGuard::enter_session(Role::Submit, session_id);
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
        ACTIVE_SESSION.store(0, Ordering::Release);
        Self::reset_counters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn session_ignores_allocations_from_other_parallel_sessions() {
        let session_id = reserve_session_id();
        let b1 = Arc::new(Barrier::new(2));
        let b2 = Arc::new(Barrier::new(2));
        let b1_t = Arc::clone(&b1);
        let b2_t = Arc::clone(&b2);
        let other = std::thread::spawn(move || {
            let _guard = RoleGuard::enter_session(Role::Writer, 0);
            b1_t.wait();
            let v = vec![1u64, 2, 3, 4];
            std::hint::black_box(&v);
            drop(v);
            b2_t.wait();
        });
        let session = Session::start_for(session_id);
        b1.wait();
        b2.wait();
        session.assert_all_zero();
        // Verify allocations in the active session ARE observed.
        {
            let _guard = RoleGuard::enter_session(Role::Worker, session_id);
            drop(std::hint::black_box(Box::new(42u64)));
        }
        assert_eq!(Session::counts(Role::Worker), (1, 1));
        drop(session);
        other.join().unwrap();
    }
}
