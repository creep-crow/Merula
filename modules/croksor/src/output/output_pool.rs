// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Preallocated PCM blocks: native ownership transfer or device ABI leases.
use std::{
    cell::Cell,
    ffi::c_void,
    fmt, ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering},
        mpsc::{SendError, SyncSender},
    },
    time::{Duration, Instant},
};
pub static RELEASED: AtomicU64 = AtomicU64::new(0);
pub static RECYCLE_FAILED: AtomicU64 = AtomicU64::new(0);
pub static RETIRED_DEFERRED: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "aoip-output")]
#[path = "output_pool/aoip.rs"]
pub mod aoip;
#[cfg(any(test, feature = "aoip-output"))]
#[path = "output_pool/aoip_source.rs"]
pub mod aoip_source;
#[cfg(any(test, feature = "experimental-aoip-pool"))]
// Standalone experimental-aoip-pool builds compile the pool source without an active network consumer.
#[cfg_attr(
    all(
        feature = "experimental-aoip-pool",
        not(feature = "aoip-output"),
        not(test)
    ),
    allow(dead_code)
)]
#[path = "output_pool/network.rs"]
pub mod network;
#[cfg(any(test, feature = "aoip-output"))]
#[path = "output_pool/output_route.rs"]
pub mod output_route;

// Non-null misaligned sentinel that can never alias a heap-allocated `Block`.
const CLOSED_SENTINEL: *mut Block = ptr::without_provenance_mut(1);
const _: () = assert!(std::mem::align_of::<Block>() >= 2);

const MAX_PUSH_PASSES: usize = 4;
const RECLAIMER_POLL_INTERVAL: Duration = Duration::from_millis(50);
const RECLAIMER_INCONSISTENT_BACKOFF: Duration = Duration::from_millis(1);

#[repr(align(64))]
struct CachePadded<T>(T);

#[repr(C)]
#[derive(Debug)]
struct RetiredNode {
    next: AtomicPtr<RetiredNode>,
}

// Persistent sentinel node for Vyukov's intrusive MPSC retirement queue.
// Never freed; exclusively re-pushed by the single non-RT consumer when detached.
static RETIRED_STUB: CachePadded<RetiredNode> = CachePadded(RetiredNode {
    next: AtomicPtr::new(ptr::null_mut()),
});

#[inline]
fn retired_stub_ptr() -> *mut RetiredNode {
    (&raw const RETIRED_STUB.0).cast_mut()
}

// Producer-side head of the wait-free Vyukov intrusive MPSC retirement queue.
// Producers perform a single unconditional `swap` + `Release` link store:
// zero CAS loops and immune to ABA because a node cannot be freed while any
// producer still holds it as `prev` (its `next` pointer remains null until the
// producer links it).
static RETIRED_HEAD: CachePadded<AtomicPtr<RetiredNode>> =
    CachePadded(AtomicPtr::new((&raw const RETIRED_STUB.0).cast_mut()));

struct RetiredConsumer {
    tail: *mut RetiredNode,
}

// SAFETY: `RetiredConsumer` is exclusively accessed under `RETIRED_CONSUMER`
// on non-RT threads, and `tail` always points to `'static` `RETIRED_STUB` or
// a heap-allocated `Block` owned by the retirement queue.
unsafe impl Send for RetiredConsumer {}

static RETIRED_CONSUMER: Mutex<RetiredConsumer> = Mutex::new(RetiredConsumer {
    tail: (&raw const RETIRED_STUB.0).cast_mut(),
});

// Counts retired blocks currently popped from `RETIRED_CONSUMER` and being
// dropped outside the lock so `drain_retired_blocks()` waits for any in-flight
// `FreePool::drop` on the reclaimer thread before calling `stop_if_idle()`.
static IN_FLIGHT_RECLAIM: AtomicUsize = AtomicUsize::new(0);

struct InFlightReclaimGuard;

impl Drop for InFlightReclaimGuard {
    fn drop(&mut self) {
        IN_FLIGHT_RECLAIM.fetch_sub(1, Ordering::Release);
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleExW(flags: u32, address: *const c_void, module: *mut *mut c_void) -> i32;
    fn FreeLibrary(module: *mut c_void) -> i32;
    fn FreeLibraryAndExitThread(module: *mut c_void, exit_code: u32) -> !;
}

struct ActiveReclaimer {
    handle: std::thread::JoinHandle<()>,
    thread_id: std::thread::ThreadId,
    thread_box: Box<std::thread::Thread>,
    stop: Arc<AtomicBool>,
    module_handle: *mut c_void,
}

// SAFETY: `ActiveReclaimer` is only accessed under `ReclaimerController::state`
// or moved to the single thread joining it; `module_handle` is a process-global
// Windows `HMODULE` (or null on non-Windows).
unsafe impl Send for ActiveReclaimer {}

struct ReclaimerState {
    active: Option<ActiveReclaimer>,
}

struct ReclaimerController {
    active_pools: AtomicUsize,
    in_flight_defer: AtomicUsize,
    thread_ptr: AtomicPtr<std::thread::Thread>,
    state: Mutex<ReclaimerState>,
}

impl ReclaimerController {
    const fn new() -> Self {
        Self {
            active_pools: AtomicUsize::new(0),
            in_flight_defer: AtomicUsize::new(0),
            thread_ptr: AtomicPtr::new(ptr::null_mut()),
            state: Mutex::new(ReclaimerState { active: None }),
        }
    }

    fn acquire_pool(&'static self) -> Result<(), String> {
        self.acquire_pool_with(|| spawn_reclaimer_for(self))
    }

    fn acquire_pool_with<F>(&self, spawn: F) -> Result<(), String>
    where
        F: FnOnce() -> std::io::Result<ActiveReclaimer>,
    {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.active_pools.fetch_add(1, Ordering::AcqRel);
        if state.active.is_some() {
            return Ok(());
        }
        match spawn() {
            Ok(active) => {
                self.thread_ptr.store(
                    ptr::from_ref(active.thread_box.as_ref()).cast_mut(),
                    Ordering::Release,
                );
                state.active = Some(active);
                Ok(())
            }
            Err(err) => {
                self.active_pools.fetch_sub(1, Ordering::AcqRel);
                Err(format!(
                    "Failed to start output pool reclaimer thread: {err}"
                ))
            }
        }
    }

    fn release_pool(&self) {
        if self.active_pools.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.stop_if_idle();
        }
    }

    fn stop_if_idle(&self) {
        if self.active_pools.load(Ordering::Acquire) != 0 {
            return;
        }
        let active = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.active_pools.load(Ordering::Acquire) != 0 {
                return;
            }
            let Some(active) = state.active.as_ref() else {
                return;
            };
            // If `FreePool::drop` is running on the reclaimer thread itself,
            // do not self-join; `reclaimer_loop` will observe `active_pools == 0`
            // on its next iteration and self-exit cleanly.
            if active.thread_id == std::thread::current().id() {
                return;
            }
            while self.in_flight_defer.load(Ordering::Acquire) != 0 {
                std::thread::yield_now();
            }
            let active = state.active.take().unwrap();
            self.thread_ptr.store(ptr::null_mut(), Ordering::Release);
            active.stop.store(true, Ordering::Release);
            active.thread_box.unpark();
            active
        };
        let _ = active.handle.join();
        drop(active.thread_box);
        #[cfg(windows)]
        if !active.module_handle.is_null() {
            // SAFETY: `module_handle` was acquired with `GetModuleHandleExW`
            // (incrementing the DLL refcount without `PIN`) and the reclaimer
            // thread has already joined.
            unsafe { FreeLibrary(active.module_handle) };
        }
        #[cfg(not(windows))]
        let _ = active.module_handle;
    }

    fn try_self_exit(&self, my_stop: &Arc<AtomicBool>) -> Option<*mut c_void> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if my_stop.load(Ordering::Acquire) {
            return None;
        }
        if self.active_pools.load(Ordering::Acquire) != 0
            || self.in_flight_defer.load(Ordering::Acquire) != 0
        {
            return None;
        }
        let active = state.active.take()?;
        self.thread_ptr.store(ptr::null_mut(), Ordering::Release);
        let module = active.module_handle;
        // Detach `JoinHandle` and free `thread_box` before dropping `state` and
        // potentially calling `FreeLibraryAndExitThread`.
        drop(active.handle);
        drop(active.thread_box);
        drop(state);
        Some(module)
    }

    #[inline]
    fn wake_rt(&self) {
        let ptr = self.thread_ptr.load(Ordering::Acquire);
        if !ptr.is_null() {
            // SAFETY: Caller holds `in_flight_defer >= 1`, and both
            // `stop_if_idle` and `try_self_exit` wait for `in_flight_defer == 0`
            // (after `active_pools == 0`) before storing null and dropping
            // `thread_box`.
            unsafe { (*ptr).unpark() };
        }
    }

    #[cfg(test)]
    fn active_thread_id(&self) -> Option<std::thread::ThreadId> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active.as_ref().map(|active| active.thread_id)
    }
}

static RECLAIMER: ReclaimerController = ReclaimerController::new();

/// Wait-free Vyukov MPSC intrusive enqueue: a single unconditional `swap` on
/// `RETIRED_HEAD` followed by a `Release` link store on `(*prev).next`.
///
/// Returns `true` when the queue transitioned out of the stub-only state.
#[inline]
fn push_retired_node(node: *mut RetiredNode) -> bool {
    // SAFETY: `node` is exclusively owned by this thread (a detached `Box<Block>`
    // or `RETIRED_STUB` exclusively owned by the single consumer during re-push).
    unsafe { (*node).next.store(ptr::null_mut(), Ordering::Relaxed) };
    let prev = RETIRED_HEAD.0.swap(node, Ordering::AcqRel);
    // SAFETY: `prev` cannot be freed (or re-pushed if `prev == RETIRED_STUB`)
    // until this `Release` store publishes `node` into `(*prev).next`, because
    // the consumer only advances past `prev` after observing a non-null
    // `(*prev).next` with `Acquire` ordering.
    unsafe { (*prev).next.store(node, Ordering::Release) };
    prev == retired_stub_ptr()
}

enum PopRetired {
    Node(*mut Block),
    Empty,
    Inconsistent,
}

impl RetiredConsumer {
    fn try_pop(&mut self) -> PopRetired {
        let stub = retired_stub_ptr();
        let mut cur = self.tail;
        // SAFETY: `cur` is either `'static` `RETIRED_STUB` or a retired `Block`
        // owned by the retirement queue.
        let mut next = unsafe { (*cur).next.load(Ordering::Acquire) };
        if cur == stub {
            if next.is_null() {
                if RETIRED_HEAD.0.load(Ordering::Acquire) != stub {
                    return PopRetired::Inconsistent;
                }
                return PopRetired::Empty;
            }
            self.tail = next;
            cur = next;
            next = unsafe { (*cur).next.load(Ordering::Acquire) };
        }
        if !next.is_null() {
            self.tail = next;
            return PopRetired::Node(cur.cast::<Block>());
        }
        let head = RETIRED_HEAD.0.load(Ordering::Acquire);
        if cur != head {
            return PopRetired::Inconsistent;
        }
        // `cur == head` and `cur != stub`, so `stub` is completely detached and
        // exclusively owned by this consumer. Re-push `stub` so `cur` receives a
        // successor link and can be popped safely.
        push_retired_node(stub);
        next = unsafe { (*cur).next.load(Ordering::Acquire) };
        if !next.is_null() {
            self.tail = next;
            return PopRetired::Node(cur.cast::<Block>());
        }
        PopRetired::Inconsistent
    }
}

fn reclaimer_loop(my_stop: Arc<AtomicBool>, controller: &'static ReclaimerController) {
    let mut inconsistent_spins = 0usize;
    let exit_module: *mut c_void = loop {
        let (drained, inconsistent) = drain_retired_blocks_inner();
        if drained > 0 {
            inconsistent_spins = 0;
            continue;
        }
        if inconsistent {
            if inconsistent_spins < 8 {
                inconsistent_spins += 1;
                std::thread::yield_now();
            } else {
                std::thread::park_timeout(RECLAIMER_INCONSISTENT_BACKOFF);
            }
            continue;
        }
        inconsistent_spins = 0;
        if my_stop.load(Ordering::Acquire) {
            break ptr::null_mut();
        }
        if controller.active_pools.load(Ordering::Acquire) == 0
            && controller.in_flight_defer.load(Ordering::Acquire) == 0
        {
            // Give a control thread finishing teardown (`Pipeline::finish` ->
            // `drain_retired_blocks` -> `stop_if_idle`) one poll interval to
            // stop and synchronously join this thread before falling back to
            // detached `FreeLibraryAndExitThread` self-exit for orphaned late
            // FFI releases.
            if !my_stop.load(Ordering::Acquire) {
                std::thread::park_timeout(RECLAIMER_POLL_INTERVAL);
            }
            if my_stop.load(Ordering::Acquire) {
                break ptr::null_mut();
            }
            let (drained, inconsistent) = drain_retired_blocks_inner();
            if drained > 0 || inconsistent {
                continue;
            }
            if let Some(module) = controller.try_self_exit(&my_stop) {
                break module;
            }
            if my_stop.load(Ordering::Acquire) {
                break ptr::null_mut();
            }
            continue;
        }
        std::thread::park_timeout(RECLAIMER_POLL_INTERVAL);
    };
    // Drop all local heap-owning values before `FreeLibraryAndExitThread`.
    drop(my_stop);
    #[cfg(windows)]
    if !exit_module.is_null() {
        // SAFETY: `exit_module` was acquired via `GetModuleHandleExW` (without
        // `PIN`) and transferred exclusively to this detached thread by
        // `try_self_exit`. All local values with `Drop` have already been
        // dropped.
        unsafe { FreeLibraryAndExitThread(exit_module, 0) };
    }
    #[cfg(not(windows))]
    let _ = exit_module;
}

fn spawn_reclaimer_for(
    controller: &'static ReclaimerController,
) -> std::io::Result<ActiveReclaimer> {
    #[cfg(windows)]
    let module_handle = {
        let mut handle: *mut c_void = ptr::null_mut();
        // `GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS` (0x4) without `PIN` (0x1)
        // or `UNCHANGED_REFCOUNT` (0x2) increments the DLL reference count so
        // `nsp_croksor.dll` cannot be unmapped while the reclaimer thread is
        // still executing its epilogue.
        let ok = unsafe {
            GetModuleHandleExW(
                0x4,
                (reclaimer_loop as *const ()) as *const c_void,
                &mut handle,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        handle
    };
    #[cfg(not(windows))]
    let module_handle: *mut c_void = ptr::null_mut();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_for_thread = Arc::clone(&stop);
    let handle = match std::thread::Builder::new()
        .name("croksor-pool-reclaimer".to_string())
        .spawn(move || reclaimer_loop(stop_for_thread, controller))
    {
        Ok(handle) => handle,
        Err(err) => {
            #[cfg(windows)]
            if !module_handle.is_null() {
                unsafe { FreeLibrary(module_handle) };
            }
            return Err(err);
        }
    };
    let thread_id = handle.thread().id();
    let thread_box = Box::new(handle.thread().clone());
    Ok(ActiveReclaimer {
        handle,
        thread_id,
        thread_box,
        stop,
        module_handle,
    })
}

/// Defers deallocation of `block` off real-time (MMCSS) threads via a wait-free,
/// ABA-free Vyukov intrusive MPSC stub-node queue and wakes the lifecycle-managed
/// non-RT reclaimer thread. Never retries in a CAS loop, never allocates, never
/// locks, never overflows, and never drops `Block`/`Vec`/`Arc` inline on the caller.
pub(crate) fn defer_drop_rt(block: Box<Block>) {
    RECLAIMER.in_flight_defer.fetch_add(1, Ordering::AcqRel);
    let node = Box::into_raw(block).cast::<RetiredNode>();
    let was_stub = push_retired_node(node);
    RETIRED_DEFERRED.fetch_add(1, Ordering::Relaxed);
    if was_stub {
        RECLAIMER.wake_rt();
    }
    RECLAIMER.in_flight_defer.fetch_sub(1, Ordering::Release);
}

fn drain_retired_blocks_inner() -> (usize, bool) {
    let mut drained = 0;
    let mut inconsistent_retries = 0usize;
    const MAX_INCONSISTENT_RETRIES: usize = 16;
    loop {
        let popped = {
            let mut consumer = RETIRED_CONSUMER
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let item = consumer.try_pop();
            if matches!(item, PopRetired::Node(_)) {
                IN_FLIGHT_RECLAIM.fetch_add(1, Ordering::AcqRel);
            }
            item
        };
        match popped {
            PopRetired::Node(raw) => {
                let _guard = InFlightReclaimGuard;
                inconsistent_retries = 0;
                // SAFETY: `try_pop` only returns non-stub `Block` pointers after
                // observing a non-null `next` with `Acquire` ordering, guaranteeing
                // no producer can touch `raw` again and granting exclusive ownership.
                // Drop outside `RETIRED_CONSUMER` so `FreePool::drop` ->
                // `ReclaimerController::stop_if_idle` can never deadlock with the
                // reclaimer thread waiting on `RETIRED_CONSUMER`.
                drop(unsafe { Box::from_raw(raw) });
                drained += 1;
            }
            PopRetired::Empty => return (drained, false),
            PopRetired::Inconsistent => {
                if inconsistent_retries < MAX_INCONSISTENT_RETRIES {
                    inconsistent_retries += 1;
                    std::thread::yield_now();
                    continue;
                }
                return (drained, true);
            }
        }
    }
}

/// Reclaims any blocks currently queued on the wait-free retirement queue.
/// Invoked automatically by the lifecycle-managed non-RT reclaimer thread and
/// also called eagerly on non-RT lifecycle boundaries (pool creation and
/// post-join control-thread teardown). Must never be called on an active MMCSS
/// thread.
pub fn drain_retired_blocks() -> usize {
    let mut total = 0;
    loop {
        let (drained, inconsistent) = drain_retired_blocks_inner();
        total += drained;
        if !inconsistent && IN_FLIGHT_RECLAIM.load(Ordering::Acquire) == 0 {
            break;
        }
        std::thread::yield_now();
    }
    RECLAIMER.stop_if_idle();
    total
}

/// Bounded lock-free MPSC free-list for preallocated output [`Block`]s.
///
/// Backed by an exact-capacity array of `AtomicPtr<Block>` slots published in a
/// single atomic `compare_exchange(null, raw)` step. Eliminates two-phase slot
/// reservation so a descheduled producer never causes head-of-line stalls for
/// the consumer or hangs [`FreePoolConsumer::drop`].
pub struct FreePool {
    push_cursor: CachePadded<AtomicUsize>,
    pop_count: CachePadded<AtomicUsize>,
    closed: CachePadded<AtomicBool>,
    slots: Box<[AtomicPtr<Block>]>,
    registered_with_reclaimer: bool,
}

impl Drop for FreePool {
    fn drop(&mut self) {
        if self.registered_with_reclaimer {
            RECLAIMER.release_pool();
        }
    }
}

// SAFETY: `FreePool` transfers owned `Box<Block>` pointers across threads
// using Acquire/Release synchronization on per-slot `AtomicPtr`s.
unsafe impl Send for FreePool {}
unsafe impl Sync for FreePool {}

impl fmt::Debug for FreePool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FreePool")
            .field("capacity", &self.slots.len())
            .finish_non_exhaustive()
    }
}

/// Single-consumer handle for [`FreePool`].
///
/// Intentionally `Send` and `!Sync` (via `Cell<usize>`) so consumer ownership
/// can be transferred from the render worker to the writer thread at EOF while
/// statically preventing concurrent multi-consumer pops.
#[derive(Debug)]
pub struct FreePoolConsumer {
    pool: Arc<FreePool>,
    head: Cell<usize>,
}

#[derive(Debug)]
pub enum PushError {
    Full(Box<Block>),
    Closed(Box<Block>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecycleError {
    Full,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopError {
    Empty,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquireError {
    Stalled {
        timeout_ms: u64,
        released: u64,
        recycle_failed: u64,
    },
    Closed {
        released: u64,
        recycle_failed: u64,
    },
}

impl AcquireError {
    pub fn into_message(self) -> String {
        match self {
            Self::Stalled {
                timeout_ms,
                released,
                recycle_failed,
            } => format!(
                "Writer buffer pool stalled for {timeout_ms}ms (leases released {released}, recycle failures {recycle_failed})"
            ),
            Self::Closed {
                released,
                recycle_failed,
            } => format!(
                "Writer buffer pool closed (leases released {released}, recycle failures {recycle_failed})"
            ),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PublishError {
    Rejected(i32),
    #[cfg(feature = "aoip-output")]
    Aoip(String),
}

impl PublishError {
    pub fn into_message(self) -> String {
        match self {
            Self::Rejected(code) => format!("Pool publication rejected PCM: {code}"),
            #[cfg(feature = "aoip-output")]
            Self::Aoip(msg) => msg,
        }
    }
}

impl FreePool {
    /// Creates a bounded lock-free free-list with exact `capacity` (`>= 1`).
    /// Fails closed if the lifecycle-managed non-RT reclaimer thread cannot
    /// start, guaranteeing every live [`FreePool`] has an active off-RT
    /// reclaimer that stops and joins cleanly once all pools and blocks drop.
    pub fn new(capacity: usize) -> Result<(Arc<Self>, FreePoolConsumer), String> {
        Self::new_with_reclaimer(capacity, || RECLAIMER.acquire_pool(), true)
    }

    fn new_with_reclaimer<F>(
        capacity: usize,
        start_reclaimer: F,
        registered_with_reclaimer: bool,
    ) -> Result<(Arc<Self>, FreePoolConsumer), String>
    where
        F: FnOnce() -> Result<(), String>,
    {
        assert!(capacity > 0, "FreePool capacity must be > 0");
        start_reclaimer()?;
        drain_retired_blocks();
        let slots: Vec<AtomicPtr<Block>> = (0..capacity)
            .map(|_| AtomicPtr::new(ptr::null_mut()))
            .collect();
        let pool = Arc::new(Self {
            push_cursor: CachePadded(AtomicUsize::new(0)),
            pop_count: CachePadded(AtomicUsize::new(0)),
            closed: CachePadded(AtomicBool::new(false)),
            slots: slots.into_boxed_slice(),
            registered_with_reclaimer,
        });
        let consumer = FreePoolConsumer {
            pool: Arc::clone(&pool),
            head: Cell::new(0),
        };
        Ok((pool, consumer))
    }

    /// Attempts to push `block` into the free-list without blocking or allocating.
    pub fn try_push(&self, block: Box<Block>) -> Result<(), PushError> {
        // SAFETY: `self` is borrowed for the entire call and outlives the push.
        unsafe { Self::try_push_raw(ptr::from_ref(self), block) }
    }

    /// Lock-free push using a raw `*const FreePool` so [`Block::recycle_rt`]
    /// can transfer ownership of `block` (and its embedded `Arc<FreePool>`)
    /// without keeping a `&FreePool` reference live across or after the
    /// release store.
    unsafe fn try_push_raw(pool: *const Self, block: Box<Block>) -> Result<(), PushError> {
        // SAFETY: Delegated to `try_push_raw_with_hook` with a no-op hook.
        unsafe { Self::try_push_raw_with_hook(pool, block, |_| {}) }
    }

    /// Single-step atomic slot publication with strictly bounded passes and
    /// zero unbounded spinning. `on_cursor_reserved` is a zero-cost hook used
    /// by deterministic concurrency tests to pause right after cursor claim.
    unsafe fn try_push_raw_with_hook<F>(
        pool: *const Self,
        block: Box<Block>,
        on_cursor_reserved: F,
    ) -> Result<(), PushError>
    where
        F: FnOnce(usize),
    {
        // SAFETY: While `block` is owned by this function (including as `raw`
        // prior to a successful `compare_exchange`), either `block.recycle` or
        // the caller keeps `*pool` alive. All field pointers are raw so no
        // `&FreePool` or field references remain live across or after a
        // successful `compare_exchange(..., Release, ...)`.
        let closed = unsafe { &raw const (*pool).closed.0 };
        if unsafe { (*closed).load(Ordering::Acquire) } {
            return Err(PushError::Closed(block));
        }
        let pop_count = unsafe { &raw const (*pool).pop_count.0 };
        let (slots_ptr, len) = unsafe {
            let slots = &(*pool).slots;
            (slots.as_ptr(), slots.len())
        };
        let push_cursor = unsafe { &raw const (*pool).push_cursor.0 };
        let start = unsafe { (*push_cursor).fetch_add(1, Ordering::Relaxed) } % len;
        on_cursor_reserved(start);

        let raw = Box::into_raw(block);
        for _pass in 0..MAX_PUSH_PASSES {
            let pops_before = unsafe { (*pop_count).load(Ordering::Acquire) };
            for offset in 0..len {
                let idx = (start + offset) % len;
                let slot = unsafe { slots_ptr.add(idx) };
                match unsafe {
                    (*slot).compare_exchange(
                        ptr::null_mut(),
                        raw,
                        Ordering::Release,
                        Ordering::Acquire,
                    )
                } {
                    Ok(_) => {
                        // `pool` and `slot` MUST NOT be touched after this store.
                        return Ok(());
                    }
                    Err(observed) if observed == CLOSED_SENTINEL => {
                        return Err(PushError::Closed(unsafe { Box::from_raw(raw) }));
                    }
                    Err(_) => continue,
                }
            }
            if unsafe { (*closed).load(Ordering::Acquire) } {
                return Err(PushError::Closed(unsafe { Box::from_raw(raw) }));
            }
            // If the consumer did not pop any slot during a full scan, every
            // slot was genuinely occupied and the pool is full.
            if unsafe { (*pop_count).load(Ordering::Acquire) } == pops_before {
                break;
            }
        }
        Err(PushError::Full(unsafe { Box::from_raw(raw) }))
    }
}

impl FreePoolConsumer {
    fn try_pop_slot(&self) -> Option<Box<Block>> {
        let slots = &self.pool.slots;
        let len = slots.len();
        let start = self.head.get();
        for offset in 0..len {
            let idx = (start + offset) % len;
            let slot = &slots[idx];
            let ptr = slot.load(Ordering::Relaxed);
            if !ptr.is_null() && ptr != CLOSED_SENTINEL {
                // Single consumer: only we transition occupied -> null.
                // `AcqRel` synchronizes with the producer's `Release` CAS.
                let taken = slot.swap(ptr::null_mut(), Ordering::AcqRel);
                debug_assert_eq!(taken, ptr);
                self.head.set((idx + 1) % len);
                self.pool.pop_count.0.fetch_add(1, Ordering::Release);
                return Some(unsafe { Box::from_raw(taken) });
            }
        }
        None
    }

    /// Lock-free single-consumer pop. Returns [`PopError::Closed`] when the
    /// ring is empty and no external producers or live blocks remain.
    pub fn try_pop(&self) -> Result<Box<Block>, PopError> {
        if let Some(block) = self.try_pop_slot() {
            return Ok(block);
        }
        // Every live or in-ring `Block` owns an `Arc<FreePool>`, so a strong
        // count of 1 means only this consumer remains.
        if Arc::strong_count(&self.pool) == 1 {
            Err(PopError::Closed)
        } else {
            Err(PopError::Empty)
        }
    }

    /// Real-time block acquisition: lock-free `try_pop` fast path with bounded
    /// spin-yield fallback up to `timeout`, returning a non-allocating error.
    pub fn acquire_rt(&self, timeout: Duration) -> Result<Box<Block>, AcquireError> {
        match self.try_pop() {
            Ok(block) => return Ok(block),
            Err(PopError::Closed) => {
                return Err(AcquireError::Closed {
                    released: RELEASED.load(Ordering::Relaxed),
                    recycle_failed: RECYCLE_FAILED.load(Ordering::Relaxed),
                });
            }
            Err(PopError::Empty) => {}
        }
        let deadline = Instant::now() + timeout;
        let mut spins: u32 = 0;
        loop {
            match self.try_pop() {
                Ok(block) => return Ok(block),
                Err(PopError::Closed) => {
                    return Err(AcquireError::Closed {
                        released: RELEASED.load(Ordering::Relaxed),
                        recycle_failed: RECYCLE_FAILED.load(Ordering::Relaxed),
                    });
                }
                Err(PopError::Empty) => {
                    if Instant::now() >= deadline {
                        return Err(AcquireError::Stalled {
                            timeout_ms: timeout.as_millis().min(u64::MAX as u128) as u64,
                            released: RELEASED.load(Ordering::Relaxed),
                            recycle_failed: RECYCLE_FAILED.load(Ordering::Relaxed),
                        });
                    }
                    if spins < 64 {
                        spins += 1;
                        std::hint::spin_loop();
                    } else {
                        std::thread::yield_now();
                    }
                }
            }
        }
    }
}

impl Drop for FreePoolConsumer {
    fn drop(&mut self) {
        // Seal the pool in a single strictly bounded O(capacity) pass with
        // zero spinning. Any producer whose CAS linearized before our swap on
        // slot `i` has its block deferred via wait-free `defer_drop_rt` so
        // consumer teardown never drops `Box<Block>` inline or acquires the
        // non-RT reclaimer mutex; any producer whose CAS attempts after our
        // swap observes `CLOSED_SENTINEL` and defers reclamation cleanly.
        self.pool.closed.0.store(true, Ordering::Release);
        for slot in self.pool.slots.iter() {
            let prev = slot.swap(CLOSED_SENTINEL, Ordering::AcqRel);
            if !prev.is_null() && prev != CLOSED_SENTINEL {
                defer_drop_rt(unsafe { Box::from_raw(prev) });
            }
        }
    }
}

/// Hands `consumer` off to the writer thread over `handoff_tx`, or retains it
/// in `retained_consumer` when the handoff receiver is already closed (for
/// example when the writer exited on error while the render worker's MMCSS
/// revert failed) so the final `Arc<FreePool>` is never dropped inline on a
/// still-MMCSS-active thread.
pub(crate) fn handoff_consumer_or_retain(
    handoff_tx: &SyncSender<FreePoolConsumer>,
    consumer: FreePoolConsumer,
    retained_consumer: &mut Option<FreePoolConsumer>,
) {
    if let Err(SendError(consumer)) = handoff_tx.send(consumer) {
        *retained_consumer = Some(consumer);
    }
}

#[repr(C)]
#[derive(Debug)]
pub struct Block {
    retired_node: RetiredNode,
    pub channels: usize,
    pub data: Vec<f32>,
    pub recycle: Arc<FreePool>,
}

const _: () = assert!(std::mem::offset_of!(Block, retired_node) == 0);

impl Block {
    pub fn new(channels: usize, data: Vec<f32>, recycle: Arc<FreePool>) -> Self {
        Self {
            retired_node: RetiredNode {
                next: AtomicPtr::new(ptr::null_mut()),
            },
            channels,
            data,
            recycle,
        }
    }

    /// Returns this block to its owning [`FreePool`] without cloning or
    /// dropping `Arc<FreePool>` or deallocating heap memory on the real-time
    /// path. On `Full` or `Closed`, reclamation is deferred via wait-free
    /// [`defer_drop_rt`] onto the Vyukov intrusive MPSC retirement queue and
    /// freed off the RT path by the persistent non-RT reclaimer thread.
    pub fn recycle_rt(self: Box<Self>) -> Result<(), RecycleError> {
        let pool = Arc::as_ptr(&self.recycle);
        // SAFETY: `self.recycle` keeps `*pool` alive until the slot's Release
        // CAS publishes `self` to the consumer; `try_push_raw` does not
        // touch `pool` after that store.
        match unsafe { FreePool::try_push_raw(pool, self) } {
            Ok(()) => Ok(()),
            Err(PushError::Full(block)) => {
                defer_drop_rt(block);
                Err(RecycleError::Full)
            }
            Err(PushError::Closed(block)) => {
                defer_drop_rt(block);
                Err(RecycleError::Closed)
            }
        }
    }
}

// Both renderer and output DSP drains need a spare block. A stalled device
// can still own every lease (and hence every Arc<FreePool>) even after input stops.
// Non-RT EOF helper: must only be called after reverting MMCSS.
pub(crate) const TAIL_STALL_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) fn receive_tail_block(
    pool: &FreePoolConsumer,
    timeout: Duration,
) -> Result<Box<Block>, String> {
    match pool.try_pop() {
        Ok(block) => return Ok(block),
        Err(PopError::Closed) => return Err("Output pool closed during tail drain".to_string()),
        Err(PopError::Empty) => {}
    }
    let deadline = Instant::now() + timeout;
    let mut backoff = Duration::from_micros(250);
    const MAX_BACKOFF: Duration = Duration::from_millis(5);
    loop {
        match pool.try_pop() {
            Ok(block) => return Ok(block),
            Err(PopError::Closed) => {
                return Err("Output pool closed during tail drain".to_string());
            }
            Err(PopError::Empty) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(format!(
                        "Output pool stalled for {}ms during tail drain",
                        timeout.as_millis()
                    ));
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(backoff.min(remaining));
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

/// Only after the last live render. A long room tail can be produced much
/// faster than the ASIO owner drains its descriptor ring. Retiring surplus
/// blocks here bounds the sum of queued, borrowed and in-flight blocks,
/// including live leases still held by the device. Renderer frames keep their
/// ordinary publish flag so only the post-processor drain counts as DSP tail.
pub(crate) fn limit_binaural_tail(
    pool: &FreePoolConsumer,
    queue_capacity: usize,
) -> Result<(), String> {
    // Stream.slots in modules/zig-scheduler/output_stream.zig.
    const DEVICE_SLOTS: usize = 32;
    // Pipeline preallocates queue_capacity + 1 blocks, including the writer's.
    // Smaller pools retain their spare block for double-buffered consumers.
    for _ in DEVICE_SLOTS..=queue_capacity {
        defer_drop_rt(receive_tail_block(pool, TAIL_STALL_TIMEOUT)?);
    }
    Ok(())
}

pub type Process = unsafe extern "C" fn(*mut c_void, u32, *mut f32, u32, u32, *mut u32) -> i32;
pub type Release = unsafe extern "C" fn(*mut c_void);
pub type Publish =
    unsafe extern "C" fn(*mut c_void, u64, *const f32, u32, u32, u32, *mut c_void, Release) -> i32;
pub enum Destination {
    Device {
        publish: Publish,
        context: usize,
    },
    #[cfg(feature = "aoip-output")]
    Aoip(aoip::Output),
    #[cfg(feature = "aoip-output")]
    RoutedAoip(aoip::RoutedOutput),
}
pub struct Sink {
    pub lsac_eq: Option<nsp_lsac_adapter::loudness::Loudness>,
    pub process: Option<Process>,
    pub native: Option<crate::output_processing::Processor>,
    pub destination: Destination,
    pub context: usize,
}

unsafe extern "C" fn release(token: *mut c_void) {
    RELEASED.fetch_add(1, Ordering::Relaxed);
    // Called exactly once after successful publication, never for rejected blocks.
    let block = unsafe { Box::from_raw(token.cast::<Block>()) };
    // After renderer/writer teardown the consumer is gone; `recycle_rt` defers
    // reclamation to the persistent non-RT reclaimer safely. No Pipeline pointer
    // is retained by a lease.
    if let Err(RecycleError::Full) = block.recycle_rt() {
        RECYCLE_FAILED.fetch_add(1, Ordering::Relaxed);
    }
}
impl Sink {
    pub fn set_hptf_gate(&mut self, gate: [f32; 2]) {
        if let Some(processor) = self.native.as_mut() {
            processor.set_hptf_gate(gate);
        }
    }
    pub fn process(&mut self, block: &mut Block, finish: bool) -> Result<usize, String> {
        let capacity = (block.data.len() / block.channels) as u32;
        if let Some(processor) = self.native.as_mut() {
            if block.channels != processor.channels() {
                return Err("Pool DSP channel mismatch".into());
            }
            return if finish {
                processor.finish();
                processor.drain(&mut block.data)
            } else {
                if let Some(eq) = &mut self.lsac_eq {
                    eq.process(&mut block.data);
                    processor.report_adapter_gain(eq.gains_db());
                }
                processor.process(&mut block.data)?;
                Ok(capacity as usize)
            };
        }
        let mut frames = capacity;
        let code = unsafe {
            (self.process.ok_or("Missing pool processor")?)(
                self.context as *mut c_void,
                u32::from(finish),
                block.data.as_mut_ptr(),
                capacity,
                block.channels as u32,
                &mut frames,
            )
        };
        if code != 0 || frames > capacity || (!finish && frames != capacity) {
            return Err(format!("Pool DSP rejected PCM: {code}"));
        }
        Ok(frames as usize)
    }
    pub fn publish(
        &self,
        block: Box<Block>,
        first: u64,
        frames: usize,
        tail: bool,
    ) -> Result<(), PublishError> {
        let (publish, context) = match &self.destination {
            Destination::Device { publish, context } => (*publish, *context),
            #[cfg(feature = "aoip-output")]
            Destination::Aoip(output) => {
                return output
                    .publish(block, first, frames, tail)
                    .map_err(PublishError::Aoip);
            }
            #[cfg(feature = "aoip-output")]
            Destination::RoutedAoip(output) => {
                return output
                    .publish(block, first, frames, tail)
                    .map_err(PublishError::Aoip);
            }
        };
        let pcm = block.data.as_ptr();
        let channels = block.channels;
        let token = Box::into_raw(block);
        // After this call succeeds we MUST NOT dereference token: the consumer
        // may already have released/reused it on another thread.
        let code = unsafe {
            publish(
                context as *mut c_void,
                first,
                pcm,
                frames as u32,
                channels as u32,
                u32::from(tail),
                token.cast(),
                release,
            )
        };
        if code != 0 {
            let block = unsafe { Box::from_raw(token) };
            if let Err(RecycleError::Full) = block.recycle_rt() {
                RECYCLE_FAILED.fetch_add(1, Ordering::Relaxed);
            }
            return Err(PublishError::Rejected(code));
        }
        Ok(())
    }
    pub fn finish(&self) -> Result<(), String> {
        match &self.destination {
            #[cfg(feature = "aoip-output")]
            Destination::Aoip(output) => output.finish(),
            #[cfg(feature = "aoip-output")]
            Destination::RoutedAoip(output) => output.finish(),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tail_tests {
    use super::*;
    use std::sync::{Weak, mpsc::sync_channel};

    static GLOBAL_COUNTER_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn wait_for_strong_count(weak: &Weak<FreePool>, target: usize, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while weak.strong_count() > target && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn wait_for_reclaim(weak: &Weak<FreePool>, timeout: Duration) {
        wait_for_strong_count(weak, 0, timeout);
    }

    #[test]
    fn binaural_tail_only_retires_blocks_above_device_capacity() {
        for capacity in [1, 8, 31, 32, 64, 256] {
            let (tx, pool) = FreePool::new(capacity + 1).unwrap();
            for _ in 0..=capacity {
                tx.try_push(Box::new(Block::new(2, Vec::new(), Arc::clone(&tx))))
                    .unwrap();
            }
            drop(tx);
            limit_binaural_tail(&pool, capacity).unwrap();
            let mut remaining = 0;
            while pool.try_pop().is_ok() {
                remaining += 1;
            }
            assert_eq!(remaining, (capacity + 1).min(32));
        }
    }

    #[test]
    fn tail_pool_times_out_with_unreturned_lease_and_accepts_late_release() {
        let (recycle, pool) = FreePool::new(1).unwrap();
        let block = Box::new(Block::new(2, vec![0.; 960], recycle));
        let token = Box::into_raw(block);
        let timeout = Duration::from_millis(10);
        assert!(matches!(
            receive_tail_block(&pool, timeout),
            Err(message) if message.contains("stalled")
        ));
        unsafe { release(token.cast()) };
        let returned = receive_tail_block(&pool, timeout).unwrap();
        assert_eq!(std::ptr::from_ref(returned.as_ref()), token.cast_const());
        drop(returned);
        assert!(matches!(
            receive_tail_block(&pool, timeout),
            Err(message) if message.contains("closed")
        ));
    }

    #[test]
    fn lock_free_concurrent_recycle_preserves_all_blocks() {
        const PRODUCERS: usize = 4;
        const PER_PRODUCER: usize = 512;
        const CAPACITY: usize = 16;

        let (pool_tx, pool_rx) = FreePool::new(CAPACITY).unwrap();
        let (work_tx, work_rx) = sync_channel::<Box<Block>>(CAPACITY);
        for i in 0..CAPACITY {
            pool_tx
                .try_push(Box::new(Block::new(
                    2,
                    vec![i as f32; 4],
                    Arc::clone(&pool_tx),
                )))
                .unwrap();
        }
        drop(pool_tx);

        let work_rx = Arc::new(std::sync::Mutex::new(work_rx));
        let mut handles = Vec::with_capacity(PRODUCERS);
        for _ in 0..PRODUCERS {
            let rx = Arc::clone(&work_rx);
            handles.push(std::thread::spawn(move || {
                while let Ok(block) = rx.lock().unwrap().recv() {
                    block.recycle_rt().unwrap();
                }
            }));
        }

        let total = PRODUCERS * PER_PRODUCER;
        for _ in 0..total {
            let block = pool_rx.acquire_rt(Duration::from_secs(2)).unwrap();
            work_tx.send(block).unwrap();
        }
        drop(work_tx);
        for h in handles {
            h.join().unwrap();
        }

        let mut recovered = 0;
        while pool_rx.try_pop().is_ok() {
            recovered += 1;
        }
        assert_eq!(recovered, CAPACITY);
        assert_eq!(pool_rx.try_pop().unwrap_err(), PopError::Closed);
    }

    #[test]
    fn full_ring_release_increments_recycle_failed_without_leaking() {
        let _guard = GLOBAL_COUNTER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (tx, pool) = FreePool::new(1).unwrap();
        tx.try_push(Box::new(Block::new(2, vec![1.0; 8], Arc::clone(&tx))))
            .unwrap();

        let extra = Box::new(Block::new(2, vec![2.0; 8], Arc::clone(&tx)));
        let token = Box::into_raw(extra);
        let before = RECYCLE_FAILED.load(Ordering::Relaxed);
        let deferred_before = RETIRED_DEFERRED.load(Ordering::Relaxed);
        unsafe { release(token.cast()) };
        let after = RECYCLE_FAILED.load(Ordering::Relaxed);
        assert!(after > before, "RECYCLE_FAILED must increment on full ring");
        assert!(
            RETIRED_DEFERRED.load(Ordering::Relaxed) > deferred_before,
            "full-ring release must defer reclamation off the RT path"
        );
        drain_retired_blocks();

        // The original block is still intact and recoverable.
        let popped = pool.try_pop().unwrap();
        assert_eq!(popped.data[0], 1.0);
        drop(tx);
        drop(popped);
        assert_eq!(pool.try_pop().unwrap_err(), PopError::Closed);
    }

    #[test]
    fn rejected_sink_publish_recycles_block_without_dropping_inline() {
        unsafe extern "C" fn reject_publish(
            _ctx: *mut c_void,
            _first: u64,
            _pcm: *const f32,
            _frames: u32,
            _channels: u32,
            _tail: u32,
            _token: *mut c_void,
            _release: Release,
        ) -> i32 {
            -42
        }

        let (tx, pool) = FreePool::new(2).unwrap();
        let block = Box::new(Block::new(2, vec![0.5; 16], Arc::clone(&tx)));
        let ptr_before = std::ptr::from_ref(block.as_ref());
        drop(tx);

        let sink = Sink {
            lsac_eq: None,
            process: None,
            native: None,
            destination: Destination::Device {
                publish: reject_publish,
                context: 0,
            },
            context: 0,
        };

        let err = sink.publish(block, 0, 8, false).unwrap_err();
        assert_eq!(err, PublishError::Rejected(-42));
        assert_eq!(err.into_message(), "Pool publication rejected PCM: -42");

        // Block must have been recycled back into `pool`, not dropped.
        let recycled = pool.try_pop().unwrap();
        assert_eq!(std::ptr::from_ref(recycled.as_ref()), ptr_before);
        assert_eq!(recycled.data[0], 0.5);
    }

    #[test]
    fn late_release_after_consumer_drop_is_safe_and_leak_free() {
        let _guard = GLOBAL_COUNTER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (tx, pool) = FreePool::new(2).unwrap();
        let weak = Arc::downgrade(&tx);
        let b1 = Box::new(Block::new(2, vec![1.0; 8], Arc::clone(&tx)));
        let b2 = Box::new(Block::new(2, vec![2.0; 8], Arc::clone(&tx)));
        tx.try_push(b1).unwrap();
        drop(tx);

        let token = Box::into_raw(b2);
        // Dropping the consumer seals the ring and defers `b1` off-RT.
        drop(pool);
        drain_retired_blocks();
        wait_for_strong_count(&weak, 1, Duration::from_secs(2));
        assert_eq!(weak.strong_count(), 1);

        // Late FFI release after teardown defers `b2` off the RT path without
        // incrementing RECYCLE_FAILED; non-RT drain reclaims it with zero leaks.
        let failed_before = RECYCLE_FAILED.load(Ordering::Relaxed);
        let deferred_before = RETIRED_DEFERRED.load(Ordering::Relaxed);
        unsafe { release(token.cast()) };
        assert_eq!(RECYCLE_FAILED.load(Ordering::Relaxed), failed_before);
        assert!(
            RETIRED_DEFERRED.load(Ordering::Relaxed) > deferred_before,
            "closed-pool release must defer reclamation off the RT path"
        );
        drain_retired_blocks();
        wait_for_reclaim(&weak, Duration::from_secs(2));
        assert_eq!(weak.strong_count(), 0);
    }

    #[test]
    fn paused_producer_after_cursor_reservation_does_not_stall_consumer() {
        use std::sync::Barrier;

        let (tx, pool) = FreePool::new(4).unwrap();
        let b1 = Box::new(Block::new(2, vec![1.0; 4], Arc::clone(&tx)));
        let b2 = Box::new(Block::new(2, vec![2.0; 4], Arc::clone(&tx)));
        drop(tx);

        let paused = Arc::new(Barrier::new(2));
        let resume = Arc::new(Barrier::new(2));
        let paused_p1 = Arc::clone(&paused);
        let resume_p1 = Arc::clone(&resume);

        // Producer 1 claims its starting cursor and deterministically pauses
        // before attempting the atomic slot CAS.
        let p1 = std::thread::spawn(move || {
            let pool_ptr = Arc::as_ptr(&b1.recycle);
            unsafe {
                FreePool::try_push_raw_with_hook(pool_ptr, b1, |_| {
                    paused_p1.wait();
                    resume_p1.wait();
                })
            }
            .unwrap();
        });

        paused.wait();

        // While Producer 1 is paused after reservation, Producer 2 publishes
        // and the single consumer immediately acquires `b2` without stalling.
        b2.recycle_rt().unwrap();
        let acquired = pool.acquire_rt(Duration::from_millis(50)).unwrap();
        assert_eq!(acquired.data[0], 2.0);
        drop(acquired);

        // Resuming Producer 1 completes its publication cleanly.
        resume.wait();
        p1.join().unwrap();
        let acquired_p1 = pool.acquire_rt(Duration::from_millis(50)).unwrap();
        assert_eq!(acquired_p1.data[0], 1.0);
        drop(acquired_p1);
        assert_eq!(pool.try_pop().unwrap_err(), PopError::Closed);
    }

    #[test]
    fn consumer_drop_does_not_hang_with_paused_producer() {
        use std::sync::Barrier;

        let (tx, pool) = FreePool::new(4).unwrap();
        let weak = Arc::downgrade(&tx);
        let b1 = Box::new(Block::new(2, vec![1.0; 4], Arc::clone(&tx)));
        let b2 = Box::new(Block::new(2, vec![2.0; 4], Arc::clone(&tx)));
        tx.try_push(b2).unwrap();
        drop(tx);

        let paused = Arc::new(Barrier::new(2));
        let resume = Arc::new(Barrier::new(2));
        let paused_p1 = Arc::clone(&paused);
        let resume_p1 = Arc::clone(&resume);

        let p1 = std::thread::spawn(move || {
            let pool_ptr = Arc::as_ptr(&b1.recycle);
            let res = unsafe {
                FreePool::try_push_raw_with_hook(pool_ptr, b1, |_| {
                    paused_p1.wait();
                    resume_p1.wait();
                })
            };
            match res {
                Err(PushError::Closed(block)) => {
                    defer_drop_rt(block);
                }
                other => panic!("expected PushError::Closed after consumer drop, got {other:?}"),
            }
        });

        paused.wait();

        // Drop the consumer while Producer 1 is still paused after cursor
        // reservation. This must complete immediately without spinning/hanging.
        drop(pool);

        // Now allow Producer 1 to resume; it observes `CLOSED_SENTINEL` and
        // defers drop cleanly.
        resume.wait();
        p1.join().unwrap();
        drain_retired_blocks();
        wait_for_reclaim(&weak, Duration::from_secs(2));
        assert_eq!(weak.strong_count(), 0);
    }

    #[test]
    fn eof_consumer_handoff_drains_tail_and_handles_early_exit() {
        // Normal EOF handoff: render worker transfers FreePoolConsumer before closing output.
        let (tx, consumer) = FreePool::new(2).unwrap();
        for v in [1.0_f32, 2.0_f32] {
            tx.try_push(Box::new(Block::new(2, vec![v; 4], Arc::clone(&tx))))
                .unwrap();
        }
        drop(tx);

        let (out_tx, out_rx) = sync_channel::<Box<Block>>(2);
        let (handoff_tx, handoff_rx) = sync_channel::<FreePoolConsumer>(1);

        let writer = std::thread::spawn(move || {
            for block in out_rx {
                block.recycle_rt().unwrap();
            }
            let writer_pool = handoff_rx.recv().unwrap();
            let tail_block = receive_tail_block(&writer_pool, Duration::from_millis(50)).unwrap();
            tail_block.recycle_rt().unwrap();
            let mut drained = 0;
            while writer_pool.try_pop().is_ok() {
                drained += 1;
            }
            drained
        });

        let blk = consumer.acquire_rt(Duration::from_millis(50)).unwrap();
        out_tx.send(blk).unwrap();
        handoff_tx.send(consumer).unwrap();
        drop(handoff_tx);
        drop(out_tx);
        assert_eq!(writer.join().unwrap(), 2);

        // Early error exit: handoff channel dropped without sending does not block writer.
        let (tx2, consumer2) = FreePool::new(1).unwrap();
        tx2.try_push(Box::new(Block::new(2, vec![0.0; 4], Arc::clone(&tx2))))
            .unwrap();
        drop(tx2);

        let (out_tx2, out_rx2) = sync_channel::<Box<Block>>(1);
        let (handoff_tx2, handoff_rx2) = sync_channel::<FreePoolConsumer>(1);
        let writer2 = std::thread::spawn(move || {
            for block in out_rx2 {
                block.recycle_rt().unwrap();
            }
            handoff_rx2.recv().is_err()
        });
        drop(consumer2);
        drop(handoff_tx2);
        drop(out_tx2);
        assert!(writer2.join().unwrap());
    }

    #[test]
    fn burst_over_128_retired_blocks_never_drops_inline_and_reclaims_automatically() {
        let _guard = GLOBAL_COUNTER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        const BURST: usize = 256;

        let (tx, pool) = FreePool::new(1).unwrap();
        let weak = Arc::downgrade(&tx);
        tx.try_push(Box::new(Block::new(2, vec![1.0; 4], Arc::clone(&tx))))
            .unwrap();

        let reclaimer_id = RECLAIMER
            .active_thread_id()
            .expect("lifecycle-managed non-RT reclaimer thread must be running");
        assert_ne!(
            reclaimer_id,
            std::thread::current().id(),
            "reclaimer must run on a separate non-RT thread"
        );

        let tokens: Vec<*mut Block> = (0..BURST)
            .map(|i| Box::into_raw(Box::new(Block::new(2, vec![i as f32; 4], Arc::clone(&tx)))))
            .collect();

        let failed_before = RECYCLE_FAILED.load(Ordering::Relaxed);
        let deferred_before = RETIRED_DEFERRED.load(Ordering::Relaxed);
        for token in tokens {
            unsafe { release(token.cast()) };
        }
        assert!(
            RECYCLE_FAILED.load(Ordering::Relaxed) >= failed_before + BURST as u64,
            "every full-ring release must increment RECYCLE_FAILED"
        );
        assert!(
            RETIRED_DEFERRED.load(Ordering::Relaxed) >= deferred_before + BURST as u64,
            "every retired block (>128) must be deferred off-RT with zero inline overflow drops"
        );

        drop(tx);
        let original = pool.try_pop().unwrap();
        assert_eq!(original.data[0], 1.0);
        drop(original);
        drop(pool);

        // Do NOT call `drain_retired_blocks()` manually: the persistent non-RT
        // reclaimer must reclaim all 256 blocks and drop the `Arc<FreePool>`.
        wait_for_reclaim(&weak, Duration::from_secs(2));
        assert_eq!(
            weak.strong_count(),
            0,
            "persistent non-RT reclaimer must reclaim all >128 deferred blocks automatically"
        );
    }

    #[test]
    fn late_release_after_final_lifecycle_drain_reclaims_without_manual_drain() {
        let _guard = GLOBAL_COUNTER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (tx, pool) = FreePool::new(2).unwrap();
        let weak = Arc::downgrade(&tx);
        let b1 = Box::new(Block::new(2, vec![1.0; 8], Arc::clone(&tx)));
        let b2 = Box::new(Block::new(2, vec![2.0; 8], Arc::clone(&tx)));
        tx.try_push(b1).unwrap();
        drop(tx);

        let token = Box::into_raw(b2);
        // Simulate full pipeline teardown including the final post-join drain.
        drop(pool);
        drain_retired_blocks();
        wait_for_strong_count(&weak, 1, Duration::from_secs(2));
        assert_eq!(weak.strong_count(), 1);

        // Late FFI release arrives AFTER the final lifecycle drain.
        let failed_before = RECYCLE_FAILED.load(Ordering::Relaxed);
        let deferred_before = RETIRED_DEFERRED.load(Ordering::Relaxed);
        unsafe { release(token.cast()) };
        assert_eq!(RECYCLE_FAILED.load(Ordering::Relaxed), failed_before);
        assert!(
            RETIRED_DEFERRED.load(Ordering::Relaxed) > deferred_before,
            "post-drain late release must defer reclamation off the RT path"
        );

        // Do NOT call `drain_retired_blocks()` manually: the persistent non-RT
        // reclaimer must automatically reclaim both the block and `Arc<FreePool>`.
        wait_for_reclaim(&weak, Duration::from_secs(2));
        assert_eq!(
            weak.strong_count(),
            0,
            "post-drain late release must not leak Block or Arc<FreePool>"
        );
    }

    #[test]
    fn consumer_drop_defers_queued_blocks_off_rt_and_reclaims_automatically() {
        let _guard = GLOBAL_COUNTER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (tx, pool) = FreePool::new(4).unwrap();
        let weak = Arc::downgrade(&tx);
        for i in 0..4 {
            tx.try_push(Box::new(Block::new(2, vec![i as f32; 8], Arc::clone(&tx))))
                .unwrap();
        }
        drop(tx);

        let deferred_before = RETIRED_DEFERRED.load(Ordering::Relaxed);
        drop(pool);
        assert!(
            RETIRED_DEFERRED.load(Ordering::Relaxed) >= deferred_before + 4,
            "FreePoolConsumer::drop must defer all queued blocks off-RT rather than dropping inline"
        );

        wait_for_reclaim(&weak, Duration::from_secs(2));
        assert_eq!(
            weak.strong_count(),
            0,
            "persistent non-RT reclaimer must reclaim blocks deferred by FreePoolConsumer::drop"
        );
    }

    #[test]
    fn concurrent_vyukov_retirement_and_reclamation_stress() {
        let _guard = GLOBAL_COUNTER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        const PRODUCERS: usize = 4;
        const PER_PRODUCER: usize = 1024;

        let (tx, pool) = FreePool::new(1).unwrap();
        let weak = Arc::downgrade(&tx);
        // Seal the pool so every `recycle_rt` routes through wait-free `defer_drop_rt`.
        drop(pool);

        let deferred_before = RETIRED_DEFERRED.load(Ordering::Relaxed);
        let stop_drainer = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop_drainer);
        let drainer = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Acquire) {
                drain_retired_blocks();
                std::thread::yield_now();
            }
            drain_retired_blocks();
        });

        let mut handles = Vec::with_capacity(PRODUCERS);
        for tid in 0..PRODUCERS {
            let pool_tx = Arc::clone(&tx);
            handles.push(std::thread::spawn(move || {
                for i in 0..PER_PRODUCER {
                    let block = Box::new(Block::new(
                        2,
                        vec![(tid * PER_PRODUCER + i) as f32; 8],
                        Arc::clone(&pool_tx),
                    ));
                    assert_eq!(block.recycle_rt(), Err(RecycleError::Closed));
                }
            }));
        }
        drop(tx);

        for handle in handles {
            handle.join().unwrap();
        }
        stop_drainer.store(true, Ordering::Release);
        drainer.join().unwrap();
        drain_retired_blocks();

        assert!(
            RETIRED_DEFERRED.load(Ordering::Relaxed)
                >= deferred_before + (PRODUCERS * PER_PRODUCER) as u64,
            "every retired block must be accounted for by wait-free defer_drop_rt"
        );
        wait_for_reclaim(&weak, Duration::from_secs(2));
        assert_eq!(
            weak.strong_count(),
            0,
            "all concurrently retired blocks must be reclaimed with zero leaks or corruption"
        );
    }

    #[test]
    fn reclaimer_initializer_retries_after_transient_spawn_failure() {
        static TEST_RECLAIMER: ReclaimerController = ReclaimerController::new();

        let err = TEST_RECLAIMER
            .acquire_pool_with(|| Err(std::io::Error::other("transient thread spawn failure")))
            .unwrap_err();
        assert!(
            err.contains("transient thread spawn failure"),
            "transient spawn failure must propagate error"
        );
        assert!(
            TEST_RECLAIMER.active_thread_id().is_none(),
            "transient spawn failure must not permanently cache an inactive state"
        );
        assert_eq!(
            TEST_RECLAIMER.active_pools.load(Ordering::Acquire),
            0,
            "failed startup must roll back active_pools count"
        );

        TEST_RECLAIMER
            .acquire_pool()
            .expect("subsequent attempt must retry and start the reclaimer thread");
        let first_id = TEST_RECLAIMER
            .active_thread_id()
            .expect("reclaimer thread must be active while a pool is registered");
        assert_ne!(first_id, std::thread::current().id());

        TEST_RECLAIMER
            .acquire_pool_with(|| panic!("fast path must not re-invoke spawn once active"))
            .expect("second pool must reuse the active reclaimer");
        TEST_RECLAIMER.release_pool();
        assert_eq!(
            TEST_RECLAIMER.active_thread_id(),
            Some(first_id),
            "reclaimer must remain running while another pool is still active"
        );

        // Dropping the last pool stops and joins the reclaimer synchronously.
        TEST_RECLAIMER.release_pool();
        assert!(
            TEST_RECLAIMER.active_thread_id().is_none(),
            "reclaimer must stop and join when the last pool drops"
        );

        // A subsequent session cleanly starts a fresh reclaimer thread.
        TEST_RECLAIMER
            .acquire_pool()
            .expect("subsequent pool must restart a fresh reclaimer thread");
        assert!(TEST_RECLAIMER.active_thread_id().is_some());
        TEST_RECLAIMER.release_pool();
        assert!(TEST_RECLAIMER.active_thread_id().is_none());
    }

    #[test]
    fn free_pool_new_fails_closed_when_reclaimer_startup_fails() {
        let err = FreePool::new_with_reclaimer(
            2,
            || {
                Err(
                    "Failed to start output pool reclaimer thread: resource unavailable"
                        .to_string(),
                )
            },
            false,
        )
        .unwrap_err();
        assert!(
            err.contains("Failed to start output pool reclaimer thread"),
            "FreePool::new must fail closed when reclaimer thread startup fails, got: {err}"
        );

        let (pool, consumer) = FreePool::new_with_reclaimer(2, || Ok(()), false).unwrap();
        drop(pool);
        assert_eq!(consumer.try_pop().unwrap_err(), PopError::Closed);
    }

    #[test]
    fn failed_handoff_on_mmcss_revert_failure_retains_consumer_off_rt() {
        let (tx, consumer) = FreePool::new(2).unwrap();
        let weak = Arc::downgrade(&tx);
        drop(tx);
        assert_eq!(
            weak.strong_count(),
            1,
            "consumer must hold the final Arc<FreePool> reference"
        );

        let (handoff_tx, handoff_rx) = sync_channel::<FreePoolConsumer>(1);
        // Writer already exited on error, closing the handoff receiver.
        drop(handoff_rx);

        // Simulate a render worker whose AvRevertMmThreadCharacteristics call
        // failed (so MMCSS remains active during shutdown handoff).
        let worker = std::thread::spawn(move || {
            let mmcss_revert_succeeded = false;
            let mut retained_consumer: Option<FreePoolConsumer> = None;
            handoff_consumer_or_retain(&handoff_tx, consumer, &mut retained_consumer);
            assert!(
                !mmcss_revert_succeeded,
                "test simulates failed MMCSS revert"
            );
            assert!(
                retained_consumer.is_some(),
                "failed handoff must retain FreePoolConsumer instead of dropping it inline"
            );
            retained_consumer
        });

        let retained = worker.join().unwrap();
        assert_eq!(
            weak.strong_count(),
            1,
            "final Arc<FreePool> must stay alive until control-thread teardown"
        );

        // Control thread drops the retained consumer and drains retired blocks.
        drop(retained);
        drain_retired_blocks();
        wait_for_reclaim(&weak, Duration::from_secs(2));
        assert_eq!(
            weak.strong_count(),
            0,
            "FreePool must be reclaimed once dropped on the non-RT control thread"
        );
    }

    #[test]
    fn drain_retired_blocks_synchronously_joins_reclaimer_after_reclaimer_drops_last_block() {
        let _guard = GLOBAL_COUNTER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (tx, rx) = FreePool::new(2).unwrap();
        let weak = Arc::downgrade(&tx);
        tx.try_push(Box::new(Block::new(2, vec![0.0; 16], Arc::clone(&tx))))
            .unwrap();
        // Drop both pool handles while the block is still queued in `rx` ->
        // `FreePoolConsumer::drop` defers that block to the reclaimer thread.
        drop(tx);
        drop(rx);

        // Let the reclaimer thread pop and drop the final `Block` (and thus
        // run `FreePool::drop` on the reclaimer thread itself).
        wait_for_reclaim(&weak, Duration::from_secs(2));
        assert_eq!(weak.strong_count(), 0);

        // Control-thread `drain_retired_blocks()` must synchronously stop and
        // join the reclaimer thread when no pools remain active.
        drain_retired_blocks();
        if RECLAIMER.active_pools.load(Ordering::Acquire) == 0 {
            assert!(
                RECLAIMER.active_thread_id().is_none(),
                "drain_retired_blocks must synchronously join an idle reclaimer before DLL unload"
            );
        }
    }
}
