// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
//! Bounded lock-free MPMC ring queue with pre-allocated slots and atomic head/tail indices.
use std::{
    cell::UnsafeCell,
    mem::MaybeUninit,
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

#[repr(align(64))]
struct CachePadded<T>(T);

impl<T> Deref for CachePadded<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for CachePadded<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

struct Slot<T> {
    sequence: AtomicU64,
    value: UnsafeCell<MaybeUninit<T>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TryPushError<T> {
    Full(T),
    Closed(T),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TryPopError {
    Empty,
    Closed,
}

/// Bounded lock-free MPMC ring queue (Vyukov algorithm) with exact capacity
/// and race-free close signaling. Performs zero heap allocations or locks
/// after construction.
pub(crate) struct RingQueue<T> {
    slots: Box<[Slot<T>]>,
    cap: u64,
    head: CachePadded<AtomicU64>,
    tail: CachePadded<AtomicU64>,
    closed: AtomicBool,
}

// SAFETY: Slot values are transferred exclusively from producer to consumer
// via acquire/release sequence numbers on each slot.
unsafe impl<T: Send> Send for RingQueue<T> {}
unsafe impl<T: Send> Sync for RingQueue<T> {}

impl<T> RingQueue<T> {
    pub(crate) fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        let slots = (0..cap)
            .map(|i| Slot {
                sequence: AtomicU64::new((i as u64).wrapping_mul(2)),
                value: UnsafeCell::new(MaybeUninit::uninit()),
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            slots,
            cap: cap as u64,
            head: CachePadded(AtomicU64::new(0)),
            tail: CachePadded(AtomicU64::new(0)),
            closed: AtomicBool::new(false),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn capacity(&self) -> usize {
        self.cap as usize
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        tail.saturating_sub(head) as usize
    }

    pub(crate) fn try_push(&self, value: T) -> Result<(), TryPushError<T>> {
        if self.closed.load(Ordering::Acquire) {
            return Err(TryPushError::Closed(value));
        }
        let mut pos = self.tail.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[(pos % self.cap) as usize];
            let seq = slot.sequence.load(Ordering::Acquire);
            // Stride-2 sequence numbers keep readable (2*pos + 1) distinct from
            // the next writable generation (2*(pos + cap)) even when cap == 1.
            let expected = pos.wrapping_mul(2);
            let diff = seq.wrapping_sub(expected) as i64;
            if diff == 0 {
                match self.tail.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::Release,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        // SAFETY: We exclusively claimed `pos` while `seq == 2 * pos`.
                        unsafe {
                            (*slot.value.get()).write(value);
                        }
                        slot.sequence
                            .store(expected.wrapping_add(1), Ordering::Release);
                        return Ok(());
                    }
                    Err(actual) => pos = actual,
                }
            } else if diff < 0 {
                if self.closed.load(Ordering::Acquire) {
                    return Err(TryPushError::Closed(value));
                }
                return Err(TryPushError::Full(value));
            } else {
                std::hint::spin_loop();
                pos = self.tail.load(Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn try_pop(&self) -> Result<T, TryPopError> {
        let mut pos = self.head.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[(pos % self.cap) as usize];
            let seq = slot.sequence.load(Ordering::Acquire);
            let expected = pos.wrapping_mul(2).wrapping_add(1);
            let diff = seq.wrapping_sub(expected) as i64;
            if diff == 0 {
                match self.head.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        // SAFETY: Producer published `value` before storing `seq == 2 * pos + 1`.
                        let value = unsafe { (*slot.value.get()).assume_init_read() };
                        slot.sequence.store(
                            pos.wrapping_add(self.cap).wrapping_mul(2),
                            Ordering::Release,
                        );
                        return Ok(value);
                    }
                    Err(actual) => pos = actual,
                }
            } else if diff < 0 {
                if self.closed.load(Ordering::Acquire) {
                    // Re-check tail after observing closed so items pushed before
                    // close() (including in-flight producers) are never missed.
                    if self.tail.load(Ordering::Acquire) > pos {
                        std::hint::spin_loop();
                        continue;
                    }
                    return Err(TryPopError::Closed);
                }
                return Err(TryPopError::Empty);
            } else {
                std::hint::spin_loop();
                pos = self.head.load(Ordering::Relaxed);
            }
        }
    }
}

impl<T> Drop for RingQueue<T> {
    fn drop(&mut self) {
        while self.try_pop().is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering as AtomicOrdering},
    };
    use std::thread;

    #[test]
    fn fifo_exact_capacity_and_wraparound() {
        let q = RingQueue::new(3);
        assert_eq!(q.capacity(), 3);
        assert_eq!(q.try_pop(), Err(TryPopError::Empty));

        for round in 0..10u64 {
            let base = round * 3;
            assert_eq!(q.try_push(base), Ok(()));
            assert_eq!(q.try_push(base + 1), Ok(()));
            assert_eq!(q.try_push(base + 2), Ok(()));
            assert_eq!(q.try_push(999), Err(TryPushError::Full(999)));
            assert_eq!(q.len(), 3);
            assert_eq!(q.try_pop(), Ok(base));
            assert_eq!(q.try_pop(), Ok(base + 1));
            assert_eq!(q.try_pop(), Ok(base + 2));
            assert_eq!(q.try_pop(), Err(TryPopError::Empty));
            assert_eq!(q.len(), 0);
        }
    }

    #[test]
    fn close_drains_remaining_items_then_reports_closed() {
        let q = RingQueue::new(4);
        assert_eq!(q.try_push(10u32), Ok(()));
        assert_eq!(q.try_push(20u32), Ok(()));
        q.close();
        assert!(q.is_closed());
        assert_eq!(q.try_push(30u32), Err(TryPushError::Closed(30)));
        assert_eq!(q.try_pop(), Ok(10));
        assert_eq!(q.try_pop(), Ok(20));
        assert_eq!(q.try_pop(), Err(TryPopError::Closed));
    }

    #[test]
    fn drop_cleans_up_remaining_elements() {
        let drops = Arc::new(AtomicUsize::new(0));
        struct Track(Arc<AtomicUsize>);
        impl Drop for Track {
            fn drop(&mut self) {
                self.0.fetch_add(1, AtomicOrdering::Relaxed);
            }
        }
        {
            let q = RingQueue::new(4);
            q.try_push(Track(drops.clone())).ok().unwrap();
            q.try_push(Track(drops.clone())).ok().unwrap();
            q.try_push(Track(drops.clone())).ok().unwrap();
            let popped = q.try_pop().ok().unwrap();
            drop(popped);
            assert_eq!(drops.load(AtomicOrdering::Relaxed), 1);
        }
        assert_eq!(drops.load(AtomicOrdering::Relaxed), 3);
    }

    #[test]
    fn mpmc_stress_preserves_every_item_exactly_once() {
        const PRODUCERS: usize = 4;
        const CONSUMERS: usize = 4;
        const PER_PRODUCER: usize = 2_000;
        const TOTAL: usize = PRODUCERS * PER_PRODUCER;

        let q = Arc::new(RingQueue::<usize>::new(16));
        let seen: Arc<Vec<AtomicUsize>> =
            Arc::new((0..TOTAL).map(|_| AtomicUsize::new(0)).collect());
        let consumed = Arc::new(AtomicUsize::new(0));

        let mut p_handles = Vec::new();
        for p in 0..PRODUCERS {
            let q = Arc::clone(&q);
            p_handles.push(thread::spawn(move || {
                let start = p * PER_PRODUCER;
                for mut item in start..start + PER_PRODUCER {
                    loop {
                        match q.try_push(item) {
                            Ok(()) => break,
                            Err(TryPushError::Full(v)) => {
                                item = v;
                                thread::yield_now();
                            }
                            Err(TryPushError::Closed(_)) => panic!("unexpected close"),
                        }
                    }
                }
            }));
        }

        let mut c_handles = Vec::new();
        for _ in 0..CONSUMERS {
            let q = Arc::clone(&q);
            let seen = Arc::clone(&seen);
            let consumed = Arc::clone(&consumed);
            c_handles.push(thread::spawn(move || {
                loop {
                    match q.try_pop() {
                        Ok(item) => {
                            seen[item].fetch_add(1, AtomicOrdering::Relaxed);
                            consumed.fetch_add(1, AtomicOrdering::Relaxed);
                        }
                        Err(TryPopError::Empty) => thread::yield_now(),
                        Err(TryPopError::Closed) => break,
                    }
                }
            }));
        }

        for h in p_handles {
            h.join().unwrap();
        }
        q.close();
        for h in c_handles {
            h.join().unwrap();
        }

        assert_eq!(consumed.load(AtomicOrdering::Relaxed), TOTAL);
        for (i, slot) in seen.iter().enumerate() {
            assert_eq!(slot.load(AtomicOrdering::Relaxed), 1, "item {i} count");
        }
    }

    #[test]
    fn one_slot_fifo_full_wraparound_and_close() {
        let q = RingQueue::new(1);
        assert_eq!(q.capacity(), 1);
        assert_eq!(q.len(), 0);
        assert_eq!(q.try_pop(), Err(TryPopError::Empty));

        for round in 0..16u64 {
            assert_eq!(q.try_push(round), Ok(()));
            assert_eq!(q.len(), 1);
            assert_eq!(
                q.try_push(round + 100),
                Err(TryPushError::Full(round + 100))
            );
            assert_eq!(q.len(), 1);
            assert_eq!(q.try_pop(), Ok(round));
            assert_eq!(q.len(), 0);
            assert_eq!(q.try_pop(), Err(TryPopError::Empty));
        }

        assert_eq!(q.try_push(777), Ok(()));
        assert_eq!(q.try_push(888), Err(TryPushError::Full(888)));
        q.close();
        assert!(q.is_closed());
        assert_eq!(q.try_push(999), Err(TryPushError::Closed(999)));
        assert_eq!(q.try_pop(), Ok(777));
        assert_eq!(q.try_pop(), Err(TryPopError::Closed));
    }

    #[test]
    fn mpmc_stress_one_slot_preserves_every_item_exactly_once() {
        const PRODUCERS: usize = 4;
        const CONSUMERS: usize = 4;
        const PER_PRODUCER: usize = 500;
        const TOTAL: usize = PRODUCERS * PER_PRODUCER;

        let q = Arc::new(RingQueue::<usize>::new(1));
        assert_eq!(q.capacity(), 1);
        let seen: Arc<Vec<AtomicUsize>> =
            Arc::new((0..TOTAL).map(|_| AtomicUsize::new(0)).collect());
        let consumed = Arc::new(AtomicUsize::new(0));

        let mut p_handles = Vec::new();
        for p in 0..PRODUCERS {
            let q = Arc::clone(&q);
            p_handles.push(thread::spawn(move || {
                let start = p * PER_PRODUCER;
                for mut item in start..start + PER_PRODUCER {
                    loop {
                        match q.try_push(item) {
                            Ok(()) => break,
                            Err(TryPushError::Full(v)) => {
                                item = v;
                                thread::yield_now();
                            }
                            Err(TryPushError::Closed(_)) => panic!("unexpected close"),
                        }
                    }
                }
            }));
        }

        let mut c_handles = Vec::new();
        for _ in 0..CONSUMERS {
            let q = Arc::clone(&q);
            let seen = Arc::clone(&seen);
            let consumed = Arc::clone(&consumed);
            c_handles.push(thread::spawn(move || {
                loop {
                    match q.try_pop() {
                        Ok(item) => {
                            seen[item].fetch_add(1, AtomicOrdering::Relaxed);
                            consumed.fetch_add(1, AtomicOrdering::Relaxed);
                        }
                        Err(TryPopError::Empty) => thread::yield_now(),
                        Err(TryPopError::Closed) => break,
                    }
                }
            }));
        }

        for h in p_handles {
            h.join().unwrap();
        }
        q.close();
        for h in c_handles {
            h.join().unwrap();
        }

        assert_eq!(consumed.load(AtomicOrdering::Relaxed), TOTAL);
        for (i, slot) in seen.iter().enumerate() {
            assert_eq!(slot.load(AtomicOrdering::Relaxed), 1, "item {i} count");
        }
    }
}
