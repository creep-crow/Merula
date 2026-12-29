//! Single-renderer exchange. The control side owns preparation and destruction.
//! A queued replacement can be superseded without disturbing an audible fade.
use super::{BANK_ID, BinauralSettings, Ordering, b};
use std::sync::atomic::{AtomicPtr, AtomicU64};

const FADE: usize = b::SAMPLE_RATE_HZ as usize / 50;

/// Cache identity for preserving an unchanged audible room. Hash only
/// the exact validated bytes that feed preparation, never the pathname.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RoomKey(u64, usize, Option<u32>);

impl RoomKey {
    pub(super) fn new(bytes: &[u8], trim: Option<f32>) -> Self {
        use std::hash::{DefaultHasher, Hasher};
        let mut hash = DefaultHasher::new();
        hash.write(bytes);
        Self(hash.finish(), bytes.len(), trim.map(f32::to_bits))
    }
}

pub(super) struct Replacement {
    pub(super) engine: Box<b::BinauralEngine>,
    pub(super) words: BinauralSettings,
    pub(super) room: Option<RoomKey>,
}

#[derive(Default)]
pub(super) struct ProfileExchange {
    issued: AtomicU64,
    latest_edit: AtomicU64,
    committed: AtomicU64,
    pending: AtomicPtr<Replacement>,
    // At publication one bank may already be fading and one may be pending.
    // A full retirement array defers another transition instead of dropping
    // an engine, blocking, or overwriting an unreclaimed pointer.
    retired: [AtomicPtr<Replacement>; 2],
}

impl ProfileExchange {
    pub(super) fn reserve(&self) -> Option<u64> {
        self.issued
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()
            .map(|n| n + 1)
    }

    pub(super) fn committed(&self) -> u64 {
        self.committed.load(Ordering::Acquire)
    }

    pub(super) fn latest_edit(&self) -> u64 {
        self.latest_edit.load(Ordering::Acquire)
    }

    pub(super) fn note_edit(&self, ticket: u64) {
        self.latest_edit.fetch_max(ticket, Ordering::AcqRel);
    }

    pub(super) fn invalidate_preparations(&self) {
        self.note_edit(self.issued.load(Ordering::Acquire));
    }

    // All transfers of ownership go through an atomic exchange. No reader
    // dereferences a pointer that is still held by an atomic slot.
    fn take(slot: &AtomicPtr<Replacement>) -> Option<Box<Replacement>> {
        let raw = slot.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if raw.is_null() {
            return None;
        }
        // SAFETY: a non-null value was produced by Box::into_raw and this
        // exchange removed it before any other thread could acquire it.
        Some(unsafe { Box::from_raw(raw) })
    }

    // The caller serializes publications with the DSP and convolution writer.
    pub(super) fn publish(&self, bank: Box<Replacement>) {
        let revision = bank.words[BANK_ID];
        let old = self.pending.swap(Box::into_raw(bank), Ordering::AcqRel);
        self.committed.store(revision, Ordering::Release);
        if !old.is_null() {
            // SAFETY: the renderer cannot also own the superseded request.
            drop(unsafe { Box::from_raw(old) });
        }
        self.reclaim();
    }

    fn reclaim(&self) {
        for slot in &self.retired {
            drop(Self::take(slot));
        }
    }
}

impl Drop for ProfileExchange {
    fn drop(&mut self) {
        drop(Self::take(&self.pending));
        self.reclaim();
    }
}

pub(super) struct Transition {
    previous: Option<Box<Replacement>>,
    room: Option<RoomKey>,
    warmup: usize,
    progress: usize,
    scratch: Vec<f32>,
    meter: Option<b::metrics::Correlation>,
}

impl Transition {
    pub(super) fn new(frames: usize, room: Option<RoomKey>) -> Self {
        Self {
            previous: None,
            room,
            warmup: 0,
            progress: FADE,
            scratch: vec![0.; 2 * frames],
            meter: None,
        }
    }

    pub(super) fn fading(&self) -> bool {
        self.progress < FADE
    }

    pub(super) fn correlation(&self) -> Option<(f32, f32)> {
        self.meter.map(b::metrics::Correlation::finish)
    }

    #[inline(never)]
    pub(super) fn poll(
        &mut self,
        exchange: &ProfileExchange,
        engine: &mut Box<b::BinauralEngine>,
        last: &mut BinauralSettings,
        discontinuity: bool,
    ) {
        self.meter = None;
        if discontinuity {
            // A whole-scene reset discards both histories. The old renderer
            // must not start receiving samples belonging to a new scene.
            self.progress = FADE;
            self.warmup = 0;
        } else if self.progress == 0
            && !exchange.pending.load(Ordering::Acquire).is_null()
            && let Some(audible) = &mut self.previous
        {
            // No sample from the incoming bank has reached either ear.
            // A newer replacement should start from the actual programme,
            // even if the canceled bank has a multi-second room predelay.
            std::mem::swap(engine, &mut audible.engine);
            std::mem::swap(&mut self.room, &mut audible.room);
            std::mem::swap(last, &mut audible.words);
            self.progress = FADE;
            self.warmup = 0;
        }
        if self.fading() {
            return;
        }
        if self.previous.is_some() {
            self.retire(exchange);
        }
        if self.previous.is_some() || exchange.pending.load(Ordering::Acquire).is_null() {
            return;
        }
        self.previous = ProfileExchange::take(&exchange.pending);
        if let Some(next) = &mut self.previous {
            let same_room = self.room == next.room;
            std::mem::swap(&mut self.room, &mut next.room);
            std::mem::swap(last, &mut next.words);
            // A dry source must not get +3 dB merely because an unused
            // room was replaced. Preserve that path's live history.
            let transfer = if discontinuity {
                b::ActiveTransfer::UseNew
            } else {
                engine.retain_active(&mut next.engine, same_room)
            };
            if !matches!(transfer, b::ActiveTransfer::KeepCurrent) {
                std::mem::swap(engine, &mut next.engine);
            }
            if !matches!(transfer, b::ActiveTransfer::Fade) {
                self.retire(exchange);
                return;
            }
            self.warmup = engine.warmup_frames();
            self.progress = 0;
        }
    }

    // Changing mode during cold preparation cancels the incoming mode.
    // It has no audible history and must not become a third mixing path.
    #[inline(never)]
    pub(super) fn retarget_cold(
        &mut self,
        exchange: &ProfileExchange,
        engine: &mut Box<b::BinauralEngine>,
    ) {
        if self.progress != 0 {
            return;
        }
        let Some(audible) = &mut self.previous else {
            return;
        };
        engine.reset();
        match audible
            .engine
            .retain_active(engine, audible.room == self.room)
        {
            b::ActiveTransfer::Fade => {
                self.warmup = engine.warmup_frames();
                return;
            }
            b::ActiveTransfer::KeepCurrent => std::mem::swap(engine, &mut audible.engine),
            b::ActiveTransfer::UseNew => {}
        }
        self.progress = FADE;
        self.warmup = 0;
        self.retire(exchange);
    }

    fn retire(&mut self, exchange: &ProfileExchange) {
        // Only this renderer fills retirement slots. The control thread can
        // only clear them, so after observing null no CAS retry is necessary.
        for slot in &exchange.retired {
            if slot.load(Ordering::Acquire).is_null() {
                if let Some(old) = self.previous.take() {
                    slot.store(Box::into_raw(old), Ordering::Release);
                }
                break;
            }
        }
    }

    pub(super) fn tail(&self, current: usize) -> usize {
        if self.fading()
            && let Some(old) = &self.previous
        {
            current.max(
                old.engine
                    .tail_frames()
                    .min(self.warmup + FADE - self.progress),
            )
        } else {
            current
        }
    }

    #[inline(never)]
    pub(super) fn render(
        &mut self,
        exchange: &ProfileExchange,
        engine: &mut b::BinauralEngine,
        frame: &b::SceneFrame<'_>,
        output: (&mut [f32], &mut [f32]),
        timing: Option<(u64, u64)>,
    ) -> Result<(), b::BinauralError> {
        let (left, right) = output;
        render_frame(engine, frame, left, right, timing)?;
        if !self.fading() {
            if timing.is_some() || self.meter.is_some() {
                self.meter
                    .get_or_insert_default()
                    .extend(engine.programme());
            }
            return Ok(());
        }
        let Some(old) = self.previous.as_mut() else {
            return Ok(());
        };
        let (a, b) = self.scratch.split_at_mut(frame.frames);
        render_frame(&mut old.engine, frame, a, b, timing)?;
        let old_programme = old.engine.programme();
        let new_programme = engine.programme();
        let old_bass = old.engine.bass();
        let new_bass = engine.bass();
        let meter = self.meter.get_or_insert_default();
        // Apply equal-power weights to the programme only. LFE is the same
        // input on both paths and follows complementary scalar weights.
        for i in 0..frame.frames {
            if self.warmup > 0 {
                self.warmup -= 1;
                left[i] = a[i];
                right[i] = b[i];
                meter.push(old_programme[i]);
                continue;
            }
            self.progress += 1;
            if self.progress == FADE {
                meter.extend(&new_programme[i..]);
                break;
            }
            let angle = std::f32::consts::FRAC_PI_2 * (self.progress as f32 / FADE as f32);
            let (new_gain, old_gain) = angle.sin_cos();
            let old_lfe = old_bass[i];
            let lfe = old_lfe + new_gain * new_gain * (new_bass[i] - old_lfe);
            let mix = std::array::from_fn(|ear| {
                old_gain * old_programme[i][ear] + new_gain * new_programme[i][ear]
            });
            meter.push(mix);
            let flush = |x: f32| if x.is_subnormal() { 0. } else { x };
            left[i] = flush(mix[0] + lfe);
            right[i] = flush(mix[1] + lfe);
        }
        if !self.fading() {
            self.retire(exchange);
        }
        Ok(())
    }
}

#[inline(never)]
fn render_frame(
    engine: &mut b::BinauralEngine,
    scene: &b::SceneFrame<'_>,
    left: &mut [f32],
    right: &mut [f32],
    timing: Option<(u64, u64)>,
) -> Result<(), b::BinauralError> {
    match timing {
        Some((now, ahead)) => engine.process_block_timed(scene, left, right, now, ahead),
        None => engine.process_block(scene, left, right),
    }
}

#[cfg(test)]
#[test]
fn phase2_profiles_full_retirement_slots_keep_ownership_until_control_reclaims() {
    use super::phase2_profiles::{output, replace, stage};
    use crate::unified_input::allocations;

    let mut s = stage(false);
    output(&mut s, 0);
    let next = replace(&s, 0.25, 0);
    s.live.publish_reload(next);
    // Emulate a control thread being descheduled while the return queue is
    // full. Nothing may free either engine on the audio thread.
    let occupied = s.live.profiles.retired.each_ref().map(|slot| {
        let raw = Box::into_raw(replace(&s, 0.75, 0).bank.unwrap());
        assert!(slot.swap(raw, Ordering::AcqRel).is_null());
        raw
    });
    for seq in 1..=4 {
        output(&mut s, seq);
    }
    assert!(!s.transition.fading());
    assert!(s.transition.previous.is_some());
    let exchange = &s.live.profiles;
    for (slot, original) in exchange.retired.iter().zip(occupied) {
        assert_eq!(slot.load(Ordering::Acquire), original);
    }
    exchange.reclaim();
    allocations::start();
    s.transition
        .poll(exchange, &mut s.engine, &mut s.last, false);
    allocations::assert_none();
    assert!(s.transition.previous.is_none());
    assert!(!exchange.retired[0].load(Ordering::Acquire).is_null());
    exchange.reclaim();
}
