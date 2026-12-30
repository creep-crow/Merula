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
        // Treat the two IEEE representations of zero as one room identity.
        // A scalar update can otherwise spuriously replace an otherwise
        // identical prepared engine when the host serializes `-0.0`.
        let trim = trim.map(|value| if value == 0.0 { 0.0 } else { value }.to_bits());
        Self(hash.finish(), bytes.len(), trim)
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

    // Only this renderer fills retirement slots. The control thread can
    // only clear them, so after observing null no CAS retry is necessary.
    fn retirement_slot(&self) -> Option<&AtomicPtr<Replacement>> {
        self.retired
            .iter()
            .find(|slot| slot.load(Ordering::Acquire).is_null())
    }

    /// Reclaim engines retired by the audio renderer. Control callers should
    /// invoke this opportunistically after publishing or preparing updates.
    pub(super) fn reclaim(&self) {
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
    last_hptf_gate: [f32; 2],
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
            last_hptf_gate: [1., 1.],
        }
    }

    pub(super) fn fading(&self) -> bool {
        self.progress < FADE
    }

    pub(super) fn last_hptf_gate(&self) -> [f32; 2] {
        self.last_hptf_gate
    }

    pub(super) fn correlation(&self) -> Option<(f32, f32)> {
        self.meter.map(b::metrics::Correlation::finish)
    }

    #[inline(never)]
    pub(super) fn poll(
        &mut self,
        live: &super::BinauralLiveControl,
        engine: &mut Box<b::BinauralEngine>,
        last_drr_bits: u32,
        last_tilt_bits: u32,
        last: &mut BinauralSettings,
        discontinuity: bool,
    ) {
        let exchange = &live.profiles;
        self.meter = None;
        if discontinuity {
            // A whole-scene reset discards both histories. The old renderer
            // must not start receiving samples belonging to a new scene.
            self.progress = FADE;
            self.warmup = 0;
        }
        if self.progress == 0
            && let Some(audible) = &mut self.previous
        {
            // Reserve somewhere to return one engine before taking a third.
            // The control thread may replace and free pending until take().
            if exchange.pending.load(Ordering::Acquire).is_null() {
                return;
            }
            let Some(slot) = exchange.retirement_slot() else {
                return;
            };
            let Some(mut next) = ProfileExchange::take(&exchange.pending) else {
                return;
            };
            // Reselecting the same room must not restart its predelay.
            // Apply scalar ramps to the warming path before transferring
            // its convolver into the newly prepared bank (possibly a new
            // dormant head). Leave the audible bank and both clocks intact.
            if last[0] == 2 && next.words[0] == 2 && self.room == next.room {
                let (drr_bits, tilt_bits, drr_plan, room_plan) = live
                    .bundle
                    .read()
                    .map(super::unpack_bundle)
                    .filter(|(w, ..)| w[super::BANK_ID] == next.words[super::BANK_ID])
                    .map(|(_, drr, tilt, drr_plan, room_plan)| (drr, tilt, drr_plan, room_plan))
                    .unwrap_or_else(|| {
                        (
                            last_drr_bits,
                            last_tilt_bits,
                            engine.drr_plan(),
                            engine.room_plan(),
                        )
                    });
                let mut cfg = super::config(next.words);
                cfg.block_frames = self.scratch.len() / 2;
                cfg.hybrid.drr_fr_comp = f32::from_bits(drr_bits);
                cfg.hybrid.preference_tilt_db_per_oct = f32::from_bits(tilt_bits);
                if engine.update_precomputed(&cfg, drr_plan, room_plan)
                    && matches!(
                        engine.retain_active(&mut next.engine, true),
                        b::ActiveTransfer::UseNew
                    )
                {
                    std::mem::swap(engine, &mut next.engine);
                    *last = next.words;
                    slot.store(Box::into_raw(next), Ordering::Release);
                    return;
                }
            }
            // A different target replaces the unheard bank. Start from the
            // actual programme even if the canceled predelay spans seconds.
            std::mem::swap(engine, &mut audible.engine);
            std::mem::swap(&mut self.room, &mut audible.room);
            std::mem::swap(last, &mut audible.words);
            let canceled = std::mem::replace(audible, next);
            slot.store(Box::into_raw(canceled), Ordering::Release);
            self.progress = FADE;
            self.warmup = 0;
        } else {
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
        }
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

    pub(super) fn update_fading_drr(
        &mut self,
        hybrid: &b::HybridSpatialConfig,
        drr_plan: b::DrrCompPlan,
    ) {
        if !self.fading() {
            return;
        }
        if let Some(old) = self.previous.as_mut() {
            let _ = old.engine.update_drr_only(hybrid, drr_plan);
        }
    }

    fn retire(&mut self, exchange: &ProfileExchange) {
        if let Some(slot) = exchange.retirement_slot()
            && let Some(old) = self.previous.take()
        {
            slot.store(Box::into_raw(old), Ordering::Release);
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
        policy: u32,
    ) -> Result<(), b::BinauralError> {
        let (left, right) = output;
        let start_warmup = self.warmup;
        let start_progress = self.progress;
        // Defer K changes on both banks until this is a single-engine path again.
        if self.fading()
            && let Some(old) = self.previous.as_mut()
        {
            engine.freeze_direct_budget();
            old.engine.freeze_direct_budget();
        }
        render_frame(engine, frame, left, right, timing)?;
        if !self.fading() {
            self.last_hptf_gate = engine.hptf_active_gain_range_for_policy(policy);
            if timing.is_some() || self.meter.is_some() {
                self.meter
                    .get_or_insert_default()
                    .extend(engine.programme());
            }
            return Ok(());
        }
        let Some(old) = self.previous.as_mut() else {
            self.last_hptf_gate = engine.hptf_active_gain_range_for_policy(policy);
            return Ok(());
        };
        let (a, b) = self.scratch.split_at_mut(frame.frames);
        render_frame(&mut old.engine, frame, a, b, timing)?;
        let old_gate = old.engine.hptf_active_gain_range_for_policy(policy);
        let new_gate = engine.hptf_active_gain_range_for_policy(policy);
        let gate_start = [
            blend_gate(start_warmup, start_progress, old_gate[0], new_gate[0]),
            blend_gate(start_warmup, start_progress, old_gate[1], new_gate[1]),
        ];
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
        let gate_end = [
            blend_gate(self.warmup, self.progress, old_gate[0], new_gate[0]),
            blend_gate(self.warmup, self.progress, old_gate[1], new_gate[1]),
        ];
        self.last_hptf_gate = [gate_start[0], gate_end[1]];
        if !self.fading() {
            self.retire(exchange);
        }
        Ok(())
    }
}

fn blend_gate(warmup: usize, progress: usize, old_gate: f32, new_gate: f32) -> f32 {
    if warmup > 0 {
        return old_gate;
    }
    if progress >= FADE {
        return new_gate;
    }
    let angle = std::f32::consts::FRAC_PI_2 * (progress as f32 / FADE as f32);
    let (new_weight, old_weight) = angle.sin_cos();
    (old_weight * old_weight * old_gate + new_weight * new_weight * new_gate).clamp(0.0, 1.0)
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
fn room_key_normalizes_negative_zero_trim() {
    assert!(RoomKey::new(b"room", Some(-0.0)) == RoomKey::new(b"room", Some(0.0)));
    assert!(RoomKey::new(b"room", Some(0.0)) != RoomKey::new(b"room", None));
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
    // Prepare both replacements before publishing either raw pointer. Each
    // prepare call may reclaim completed slots, so storing one first would
    // let the next preparation empty it and invalidate this full-queue test.
    let banks = [
        replace(&s, 0.75, 0).bank.unwrap(),
        replace(&s, 0.75, 0).bank.unwrap(),
    ];
    let occupied: Vec<_> = s
        .live
        .profiles
        .retired
        .iter()
        .zip(banks)
        .map(|(slot, bank)| {
            let raw = Box::into_raw(bank);
            assert!(slot.swap(raw, Ordering::AcqRel).is_null());
            raw
        })
        .collect();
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
    s.transition.poll(
        &s.live,
        &mut s.engine,
        s.last_drr_fr_comp_bits,
        s.last_preference_tilt_bits,
        &mut s.last,
        false,
    );
    allocations::assert_none();
    assert!(s.transition.previous.is_none());
    assert!(!exchange.retired[0].load(Ordering::Acquire).is_null());
    exchange.reclaim();
    // A control-side idle reclaim must promptly take ownership back from the
    // renderer without waiting for another audio block. Every retirement slot
    // is empty immediately after the call, proving the retired engine can be
    // dropped off the real-time thread.
    assert!(
        exchange
            .retired
            .iter()
            .all(|slot| slot.load(Ordering::Acquire).is_null())
    );
}

#[cfg(test)]
#[test]
fn phase2_profiles_cold_reselection_waits_for_a_retirement_slot() {
    use super::phase2_profiles::{output, replace, stage};

    let mut s = stage(false);
    output(&mut s, 0);
    s.live.publish_reload(replace(&s, -0.5, 2400));
    output(&mut s, 1);
    let old = s.last[BANK_ID];
    s.live.publish_reload(replace(&s, -0.5, 2400));
    let pending = s.live.profiles.pending.load(Ordering::Acquire);
    assert!(!pending.is_null());
    // As above, prepare both banks before filling the retirement array so the
    // control-side reclaim in prepare_reload cannot clear an earlier slot.
    let banks = [
        replace(&s, 0.75, 0).bank.unwrap(),
        replace(&s, 0.75, 0).bank.unwrap(),
    ];
    for (slot, bank) in s.live.profiles.retired.iter().zip(banks) {
        let raw = Box::into_raw(bank);
        assert!(slot.swap(raw, Ordering::AcqRel).is_null());
    }
    // The pending pointer remains under control ownership until a return
    // slot opens. Both live engines still receive the next packet.
    output(&mut s, 2);
    assert_eq!(s.live.profiles.pending.load(Ordering::Acquire), pending);
    assert_eq!(s.last[BANK_ID], old);
    assert_eq!(s.transition.warmup, 1440);
    s.live.profiles.reclaim();
    output(&mut s, 3);
    assert!(s.live.profiles.pending.load(Ordering::Acquire).is_null());
    assert_eq!(s.last[BANK_ID], s.live.profiles.committed());
    assert_eq!(s.transition.warmup, 960);
}
