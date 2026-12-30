// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Preallocated PCM blocks: native ownership transfer or device ABI leases.
use std::{
    cell::{Cell, UnsafeCell},
    ffi::c_void,
    fmt, ptr,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
pub static RELEASED: AtomicU64 = AtomicU64::new(0);
pub static RECYCLE_FAILED: AtomicU64 = AtomicU64::new(0);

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

const CLOSED_BIT: usize = 1usize << (usize::BITS - 1);

#[repr(align(64))]
struct CachePadded<T>(T);

struct Slot {
    seq: AtomicUsize,
    data: UnsafeCell<*mut Block>,
}

/// Bounded lock-free MPSC free-list for preallocated output [`Block`]s.
///
/// Uses per-slot atomic sequence counters (Vyukov bounded ring) with exact
/// capacity enforcement and a `CLOSED_BIT` sentinel in `enqueue_pos` so
/// [`FreePoolConsumer::drop`] drains all in-flight producers without locking
/// or leaking.
pub struct FreePool {
    enqueue_pos: CachePadded<AtomicUsize>,
    dequeue_pos: CachePadded<AtomicUsize>,
    slots: Box<[Slot]>,
    capacity: usize,
    mask: usize,
}

// SAFETY: `FreePool` transfers owned `Box<Block>` pointers across threads
// using Acquire/Release synchronization on per-slot `seq` counters.
unsafe impl Send for FreePool {}
unsafe impl Sync for FreePool {}

impl fmt::Debug for FreePool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FreePool")
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

/// Single-consumer handle for [`FreePool`].
///
/// Intentionally `Send` and `!Sync` (via `Cell<usize>`) so consumer ownership
/// can be transferred from the render worker to the writer thread at EOF while
/// statically preventing concurrent multi-consumer pops.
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
    pub fn new(capacity: usize) -> (Arc<Self>, FreePoolConsumer) {
        assert!(capacity > 0, "FreePool capacity must be > 0");
        assert!(
            capacity < (CLOSED_BIT >> 1),
            "FreePool capacity exceeds sequence space"
        );
        // Vyukov's sequence protocol requires at least 2 slots so `pos + 1`
        // and `pos + slot_count` never alias; power-of-two enables bitmasking.
        let slot_count = capacity.max(2).next_power_of_two();
        let slots: Vec<Slot> = (0..slot_count)
            .map(|i| Slot {
                seq: AtomicUsize::new(i),
                data: UnsafeCell::new(ptr::null_mut()),
            })
            .collect();
        let pool = Arc::new(Self {
            enqueue_pos: CachePadded(AtomicUsize::new(0)),
            dequeue_pos: CachePadded(AtomicUsize::new(0)),
            slots: slots.into_boxed_slice(),
            capacity,
            mask: slot_count - 1,
        });
        let consumer = FreePoolConsumer {
            pool: Arc::clone(&pool),
            head: Cell::new(0),
        };
        (pool, consumer)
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
        // SAFETY: While `block` is owned by this function, either `block.recycle`
        // or the caller keeps `*pool` alive. No dereference of `pool` or its
        // fields occurs after `seq.store(pos + 1, Ordering::Release)`.
        let enqueue_pos = unsafe { &(*pool).enqueue_pos.0 };
        let dequeue_pos = unsafe { &(*pool).dequeue_pos.0 };
        let capacity = unsafe { (*pool).capacity } as isize;
        let mask = unsafe { (*pool).mask };
        let slots_ptr = unsafe { (*pool).slots.as_ptr() };

        loop {
            let pos = enqueue_pos.load(Ordering::Acquire);
            if pos & CLOSED_BIT != 0 {
                return Err(PushError::Closed(block));
            }
            let head = dequeue_pos.load(Ordering::Acquire);
            if (pos.wrapping_sub(head) as isize) >= capacity {
                return Err(PushError::Full(block));
            }
            let slot = unsafe { slots_ptr.add(pos & mask) };
            let seq = unsafe { (*slot).seq.load(Ordering::Acquire) };
            let diff = (seq as isize).wrapping_sub(pos as isize);
            if diff == 0 {
                match enqueue_pos.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        let raw = Box::into_raw(block);
                        unsafe {
                            *(*slot).data.get() = raw;
                            (*slot).seq.store(pos.wrapping_add(1), Ordering::Release);
                        }
                        // `pool` and `slot` MUST NOT be touched after this store.
                        return Ok(());
                    }
                    Err(_) => continue,
                }
            } else if diff < 0 {
                return Err(PushError::Full(block));
            } else {
                std::hint::spin_loop();
            }
        }
    }
}

impl FreePoolConsumer {
    fn try_pop_slot(&self) -> Option<Box<Block>> {
        let head = self.head.get();
        let slot = &self.pool.slots[head & self.pool.mask];
        let seq = slot.seq.load(Ordering::Acquire);
        let diff = (seq as isize).wrapping_sub(head.wrapping_add(1) as isize);
        if diff == 0 {
            let raw = unsafe { *slot.data.get() };
            let slot_count = self.pool.slots.len();
            slot.seq
                .store(head.wrapping_add(slot_count), Ordering::Release);
            let next_head = head.wrapping_add(1);
            self.head.set(next_head);
            self.pool.dequeue_pos.0.store(next_head, Ordering::Release);
            Some(unsafe { Box::from_raw(raw) })
        } else {
            None
        }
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
        // Atomically seal `enqueue_pos`. Every producer that succeeded CAS
        // before `CLOSED_BIT` was set is bounded by `final_enqueue` and will
        // commit its slot shortly; any producer after sees `CLOSED_BIT` and
        // drops its block directly.
        let final_enqueue = self
            .pool
            .enqueue_pos
            .0
            .fetch_or(CLOSED_BIT, Ordering::AcqRel)
            & !CLOSED_BIT;
        while self.head.get() != final_enqueue {
            if let Some(block) = self.try_pop_slot() {
                drop(block);
            } else {
                std::hint::spin_loop();
            }
        }
    }
}

#[derive(Debug)]
pub struct Block {
    pub channels: usize,
    pub data: Vec<f32>,
    pub recycle: Arc<FreePool>,
}

impl Block {
    /// Returns this block to its owning [`FreePool`] without cloning or
    /// dropping `Arc<FreePool>` on the steady-state real-time path.
    pub fn recycle_rt(self: Box<Self>) -> Result<(), RecycleError> {
        let pool = Arc::as_ptr(&self.recycle);
        // SAFETY: `self.recycle` keeps `*pool` alive until the slot's Release
        // store publishes `self` to the consumer; `try_push_raw` does not
        // touch `pool` after that store.
        match unsafe { FreePool::try_push_raw(pool, self) } {
            Ok(()) => Ok(()),
            Err(PushError::Full(block)) => {
                drop(block);
                Err(RecycleError::Full)
            }
            Err(PushError::Closed(block)) => {
                drop(block);
                Err(RecycleError::Closed)
            }
        }
    }
}

// Both renderer and output DSP drains need a spare block. A stalled device
// can still own every lease (and hence every Arc<FreePool>) even after input stops.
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
        drop(receive_tail_block(pool, TAIL_STALL_TIMEOUT)?);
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
    // After renderer/writer teardown the consumer is gone; `recycle_rt` drops
    // the returned block safely. No Pipeline pointer is retained by a lease.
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
    use std::sync::mpsc::sync_channel;

    #[test]
    fn binaural_tail_only_retires_blocks_above_device_capacity() {
        for capacity in [1, 8, 31, 32, 64, 256] {
            let (tx, pool) = FreePool::new(capacity + 1);
            for _ in 0..=capacity {
                tx.try_push(Box::new(Block {
                    channels: 2,
                    data: Vec::new(),
                    recycle: Arc::clone(&tx),
                }))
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
        let (recycle, pool) = FreePool::new(1);
        let block = Box::new(Block {
            channels: 2,
            data: vec![0.; 960],
            recycle,
        });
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

        let (pool_tx, pool_rx) = FreePool::new(CAPACITY);
        let (work_tx, work_rx) = sync_channel::<Box<Block>>(CAPACITY);
        for i in 0..CAPACITY {
            pool_tx
                .try_push(Box::new(Block {
                    channels: 2,
                    data: vec![i as f32; 4],
                    recycle: Arc::clone(&pool_tx),
                }))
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
        let (tx, pool) = FreePool::new(1);
        tx.try_push(Box::new(Block {
            channels: 2,
            data: vec![1.0; 8],
            recycle: Arc::clone(&tx),
        }))
        .unwrap();

        let extra = Box::new(Block {
            channels: 2,
            data: vec![2.0; 8],
            recycle: Arc::clone(&tx),
        });
        let token = Box::into_raw(extra);
        let before = RECYCLE_FAILED.load(Ordering::Relaxed);
        unsafe { release(token.cast()) };
        let after = RECYCLE_FAILED.load(Ordering::Relaxed);
        assert!(after > before, "RECYCLE_FAILED must increment on full ring");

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

        let (tx, pool) = FreePool::new(2);
        let block = Box::new(Block {
            channels: 2,
            data: vec![0.5; 16],
            recycle: Arc::clone(&tx),
        });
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
        let (tx, pool) = FreePool::new(2);
        let weak = Arc::downgrade(&tx);
        let b1 = Box::new(Block {
            channels: 2,
            data: vec![1.0; 8],
            recycle: Arc::clone(&tx),
        });
        let b2 = Box::new(Block {
            channels: 2,
            data: vec![2.0; 8],
            recycle: Arc::clone(&tx),
        });
        tx.try_push(b1).unwrap();
        drop(tx);

        let token = Box::into_raw(b2);
        // Dropping the consumer seals the ring and drains `b1`.
        drop(pool);
        assert_eq!(weak.strong_count(), 1);

        // Late FFI release after teardown safely drops `b2` without incrementing RECYCLE_FAILED.
        let failed_before = RECYCLE_FAILED.load(Ordering::Relaxed);
        unsafe { release(token.cast()) };
        assert_eq!(RECYCLE_FAILED.load(Ordering::Relaxed), failed_before);
        assert_eq!(weak.strong_count(), 0);
    }

    #[test]
    fn eof_consumer_handoff_drains_tail_and_handles_early_exit() {
        // Normal EOF handoff: render worker transfers FreePoolConsumer before closing output.
        let (tx, consumer) = FreePool::new(2);
        for v in [1.0_f32, 2.0_f32] {
            tx.try_push(Box::new(Block {
                channels: 2,
                data: vec![v; 4],
                recycle: Arc::clone(&tx),
            }))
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
        let (tx2, consumer2) = FreePool::new(1);
        tx2.try_push(Box::new(Block {
            channels: 2,
            data: vec![0.0; 4],
            recycle: Arc::clone(&tx2),
        }))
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
}
