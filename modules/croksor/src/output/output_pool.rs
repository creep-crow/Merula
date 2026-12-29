// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
//! Preallocated PCM blocks: native ownership transfer or device ABI leases.
use crate::ring_queue::{RingQueue, TryPopError, TryPushError};
use std::{
    cell::UnsafeCell,
    ffi::c_void,
    fmt,
    ops::{Deref, DerefMut},
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering},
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

pub struct Block {
    pub channels: usize,
    pub data: Vec<f32>,
}

struct SlabSlot {
    block: UnsafeCell<Block>,
    slab_ptr: AtomicPtr<Slab>,
    index: usize,
}

// SAFETY: A slot's `block` is only accessed through its exclusive `BlockLease`
// or (read-only PCM pointer) while leased to a device consumer before `release`.
// `slab_ptr` and `index` are initialized once at slab creation and never mutated.
unsafe impl Sync for SlabSlot {}

struct Slab {
    slots: Box<[SlabSlot]>,
    free: RingQueue<usize>,
    tail_waiters: AtomicUsize,
    wake: Option<crate::render_wake::RenderWake>,
    #[cfg(test)]
    recycled: AtomicU64,
    #[cfg(test)]
    next_unissued: AtomicUsize,
    #[cfg(test)]
    rt_session_id: AtomicU64,
}

impl Slab {
    fn from_blocks(blocks: Vec<Block>, prefill_free: bool) -> Arc<Self> {
        let count = blocks.len();
        let slots = blocks
            .into_iter()
            .enumerate()
            .map(|(index, block)| SlabSlot {
                block: UnsafeCell::new(block),
                slab_ptr: AtomicPtr::new(null_mut()),
                index,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let free = RingQueue::new(count.max(1));
        if prefill_free {
            for index in 0..count {
                let _ = free.try_push(index);
            }
        }
        let slab = Arc::new(Self {
            slots,
            free,
            tail_waiters: AtomicUsize::new(0),
            wake: crate::render_wake::RenderWake::new().ok(),
            #[cfg(test)]
            recycled: AtomicU64::new(0),
            #[cfg(test)]
            next_unissued: AtomicUsize::new(if prefill_free { count } else { 0 }),
            #[cfg(test)]
            rt_session_id: AtomicU64::new(0),
        });
        let raw = Arc::as_ptr(&slab) as *mut Self;
        for slot in slab.slots.iter() {
            slot.slab_ptr.store(raw, Ordering::Release);
        }
        slab
    }

    #[inline]
    fn recycle_index(&self, index: usize) {
        match self.free.try_push(index) {
            Ok(()) => {
                #[cfg(test)]
                self.recycled.fetch_add(1, Ordering::Relaxed);
                if self.tail_waiters.load(Ordering::SeqCst) != 0
                    && let Some(wake) = &self.wake
                {
                    wake.notify();
                }
            }
            Err(TryPushError::Full(_)) => {
                RECYCLE_FAILED.fetch_add(1, Ordering::Relaxed);
            }
            Err(TryPushError::Closed(_)) => {
                // Pool closed during teardown; slot remains in slab until final Arc drop.
            }
        }
    }
}

#[derive(Clone)]
pub struct BlockPool {
    slab: Arc<Slab>,
}

impl BlockPool {
    pub fn new(slot_count: usize, channels: usize, samples_per_block: usize) -> Self {
        let blocks = (0..slot_count)
            .map(|_| Block {
                channels,
                data: vec![0f32; samples_per_block],
            })
            .collect();
        Self {
            slab: Slab::from_blocks(blocks, true),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_rt_session_id(&self, session_id: u64) {
        self.slab.rt_session_id.store(session_id, Ordering::Release);
    }

    #[cfg(test)]
    pub fn new_unissued(slot_count: usize) -> Self {
        let blocks = (0..slot_count)
            .map(|_| Block {
                channels: 0,
                data: Vec::new(),
            })
            .collect();
        Self {
            slab: Slab::from_blocks(blocks, false),
        }
    }

    #[inline]
    pub fn try_acquire(&self) -> Option<BlockLease> {
        let index = self.slab.free.try_pop().ok()?;
        Some(BlockLease {
            slab: Arc::clone(&self.slab),
            index,
            active: true,
        })
    }

    pub fn close(&self) {
        self.slab.free.close();
        if let Some(wake) = &self.slab.wake {
            wake.notify();
        }
    }

    #[cfg(test)]
    pub fn available(&self) -> usize {
        self.slab.free.len()
    }

    #[cfg(test)]
    pub fn recycled(&self) -> u64 {
        self.slab.recycled.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub fn lease_new(&self, channels: usize, data: Vec<f32>) -> BlockLease {
        let index = self.slab.next_unissued.fetch_add(1, Ordering::Relaxed);
        if index < self.slab.slots.len() {
            // SAFETY: `index` was uniquely claimed from the unissued range.
            unsafe {
                *self.slab.slots[index].block.get() = Block { channels, data };
            }
            return BlockLease {
                slab: Arc::clone(&self.slab),
                index,
                active: true,
            };
        }
        let mut lease = self.try_acquire().expect("test BlockPool exhausted");
        lease.channels = channels;
        lease.data = data;
        lease
    }

    #[cfg(test)]
    pub fn take_recycled(&self) -> Option<BlockLease> {
        let index = self.slab.free.try_pop().ok()?;
        Some(BlockLease {
            slab: Arc::clone(&self.slab),
            index,
            active: false,
        })
    }
}

pub struct BlockLease {
    slab: Arc<Slab>,
    index: usize,
    active: bool,
}

impl BlockLease {
    #[inline]
    pub fn recycle(mut self) {
        if self.active {
            self.active = false;
            self.slab.recycle_index(self.index);
        }
    }

    #[inline]
    pub(crate) fn retire(mut self) {
        self.active = false;
    }

    #[inline]
    fn into_raw_token(mut self) -> (*const Slab, usize, *mut c_void) {
        self.active = false;
        let index = self.index;
        let token = (&raw const self.slab.slots[index]) as *mut c_void;
        let slab_ptr = Arc::into_raw(Arc::clone(&self.slab));
        (slab_ptr, index, token)
    }

    #[inline]
    unsafe fn from_raw_parts(slab_ptr: *const Slab, index: usize) -> Self {
        Self {
            slab: unsafe { Arc::from_raw(slab_ptr) },
            index,
            active: true,
        }
    }
}

impl Deref for BlockLease {
    type Target = Block;

    #[inline]
    fn deref(&self) -> &Self::Target {
        // SAFETY: While `BlockLease` is live, it has exclusive access to `slots[index].block`.
        unsafe { &*self.slab.slots[self.index].block.get() }
    }
}

impl DerefMut for BlockLease {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: While `BlockLease` is live, it has exclusive access to `slots[index].block`.
        unsafe { &mut *self.slab.slots[self.index].block.get() }
    }
}

impl Drop for BlockLease {
    #[inline]
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.slab.recycle_index(self.index);
        }
    }
}

struct TailWaiterGuard<'a>(&'a AtomicUsize);

impl<'a> TailWaiterGuard<'a> {
    fn enter(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for TailWaiterGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

// Both renderer and output DSP drains need a spare block. A stalled device
// can still own every lease even after input stops.
pub(crate) const TAIL_STALL_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) fn receive_tail_block(
    pool: &BlockPool,
    timeout: Duration,
) -> Result<BlockLease, String> {
    let deadline = Instant::now() + timeout;
    let _waiter = TailWaiterGuard::enter(&pool.slab.tail_waiters);
    loop {
        match pool.slab.free.try_pop() {
            Ok(index) => {
                return Ok(BlockLease {
                    slab: Arc::clone(&pool.slab),
                    index,
                    active: true,
                });
            }
            Err(TryPopError::Closed) => {
                return Err("Output pool closed during tail drain".to_string());
            }
            Err(TryPopError::Empty) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(format!(
                        "Output pool stalled for {}ms during tail drain",
                        timeout.as_millis()
                    ));
                }
                if let Some(wake) = &pool.slab.wake {
                    let _ = wake.wait_until(Some(deadline));
                } else {
                    std::thread::sleep(Duration::from_millis(1).min(deadline - now));
                }
            }
        }
    }
}

/// Only after the last live render. A long room tail can be produced much
/// faster than the ASIO owner drains its descriptor ring. Retiring surplus
/// blocks here bounds the sum of queued, borrowed and in-flight blocks,
/// including live leases still held by the device. Renderer frames keep their
/// ordinary publish flag so only the post-processor drain counts as DSP tail.
pub(crate) fn limit_binaural_tail(pool: &BlockPool, queue_capacity: usize) -> Result<(), String> {
    // Stream.slots in modules/zig-scheduler/output_stream.zig.
    const DEVICE_SLOTS: usize = 32;
    // Pipeline preallocates queue_capacity + 1 blocks, including the writer's.
    // Smaller pools retain their spare block for double-buffered consumers.
    for _ in DEVICE_SLOTS..=queue_capacity {
        receive_tail_block(pool, TAIL_STALL_TIMEOUT)?.retire();
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolError {
    ChannelMismatch,
    MissingProcessor,
    NativeProcessFailed,
    NativeDrainFailed,
    DspRejected(i32),
    PublishRejected(i32),
    #[cfg(feature = "aoip-output")]
    AoipPublishFailed,
}

impl fmt::Display for PoolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::ChannelMismatch => f.write_str("Pool DSP channel mismatch"),
            Self::MissingProcessor => f.write_str("Missing pool processor"),
            Self::NativeProcessFailed => f.write_str("Pool native DSP processing failed"),
            Self::NativeDrainFailed => f.write_str("Pool native DSP drain failed"),
            Self::DspRejected(code) => write!(f, "Pool DSP rejected PCM: {code}"),
            Self::PublishRejected(code) => write!(f, "Pool publication rejected PCM: {code}"),
            #[cfg(feature = "aoip-output")]
            Self::AoipPublishFailed => f.write_str("AoIP pool publication failed"),
        }
    }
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
    // The slab stays alive via Arc refcount until every outstanding lease returns;
    // during steady state this decrements refcount without freeing any memory.
    let slot = unsafe { &*token.cast::<SlabSlot>() };
    let slab_ptr = slot.slab_ptr.load(Ordering::Acquire);
    let index = slot.index;
    #[cfg(test)]
    let _rt_guard = crate::rt_alloc::RoleGuard::enter_session(
        crate::rt_alloc::Role::Release,
        unsafe { &*slab_ptr }.rt_session_id.load(Ordering::Acquire),
    );
    let slab = unsafe { Arc::from_raw(slab_ptr) };
    slab.recycle_index(index);
}

impl Sink {
    pub fn process(
        &mut self,
        block: &mut Block,
        frames: usize,
        finish: bool,
    ) -> Result<usize, PoolError> {
        let active_samples = frames * block.channels;
        assert!(active_samples <= block.data.len());
        let pcm = &mut block.data[..active_samples];
        let capacity = frames as u32;
        if let Some(processor) = self.native.as_mut() {
            if block.channels != processor.channels() {
                return Err(PoolError::ChannelMismatch);
            }
            return if finish {
                processor.finish();
                processor
                    .drain(pcm)
                    .map_err(|_| PoolError::NativeDrainFailed)
            } else {
                if let Some(eq) = &mut self.lsac_eq {
                    eq.process(pcm);
                    processor.report_adapter_gain(eq.gains_db());
                }
                processor
                    .process(pcm)
                    .map_err(|_| PoolError::NativeProcessFailed)?;
                Ok(capacity as usize)
            };
        }
        let process = self.process.ok_or(PoolError::MissingProcessor)?;
        let mut out_frames = capacity;
        let code = unsafe {
            process(
                self.context as *mut c_void,
                u32::from(finish),
                pcm.as_mut_ptr(),
                capacity,
                block.channels as u32,
                &mut out_frames,
            )
        };
        if code != 0 || out_frames > capacity || (!finish && out_frames != capacity) {
            return Err(PoolError::DspRejected(code));
        }
        Ok(out_frames as usize)
    }

    pub fn publish(
        &self,
        block: BlockLease,
        first: u64,
        frames: usize,
        tail: bool,
    ) -> Result<(), PoolError> {
        let (publish, context) = match &self.destination {
            Destination::Device { publish, context } => (*publish, *context),
            #[cfg(feature = "aoip-output")]
            Destination::Aoip(output) => {
                return output
                    .publish(block, first, frames, tail)
                    .map_err(|_| PoolError::AoipPublishFailed);
            }
            #[cfg(feature = "aoip-output")]
            Destination::RoutedAoip(output) => {
                return output
                    .publish(block, first, frames, tail)
                    .map_err(|_| PoolError::AoipPublishFailed);
            }
        };
        let pcm = block.data.as_ptr();
        let channels = block.channels;
        let (slab_ptr, index, token) = block.into_raw_token();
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
                token,
                release,
            )
        };
        if code != 0 {
            let lease = unsafe { BlockLease::from_raw_parts(slab_ptr, index) };
            lease.recycle();
            return Err(PoolError::PublishRejected(code));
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

    #[test]
    fn binaural_tail_only_retires_blocks_above_device_capacity() {
        for capacity in [1, 8, 31, 32, 64, 256] {
            let pool = BlockPool::new(capacity + 1, 2, 0);
            limit_binaural_tail(&pool, capacity).unwrap();
            assert_eq!(pool.available(), (capacity + 1).min(32));
        }
    }

    #[test]
    fn tail_pool_times_out_with_unreturned_lease_and_accepts_late_release() {
        let pool = BlockPool::new(1, 2, 960);
        let block = pool.try_acquire().unwrap();
        let block_ptr = block.data.as_ptr();
        let (_slab_ptr, _index, token) = block.into_raw_token();
        let timeout = Duration::from_millis(10);
        assert!(matches!(
            receive_tail_block(&pool, timeout),
            Err(message) if message.contains("stalled")
        ));
        unsafe { release(token) };
        let returned = receive_tail_block(&pool, timeout).unwrap();
        assert_eq!(returned.data.as_ptr(), block_ptr);
        returned.retire();
        pool.close();
        assert!(matches!(
            receive_tail_block(&pool, timeout),
            Err(message) if message.contains("closed")
        ));
    }

    #[test]
    fn late_release_after_pool_drop_is_safe() {
        let pool = BlockPool::new(1, 2, 64);
        let block = pool.try_acquire().unwrap();
        let (_slab_ptr, _index, token) = block.into_raw_token();
        pool.close();
        drop(pool);
        // Slab remains alive via the token's Arc refcount until release returns it.
        unsafe { release(token) };
    }
}
