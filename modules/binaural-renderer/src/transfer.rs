//! Preserve the audible path when only dormant assets change. Ownership
//! stays in two prepared engines until the host retires the unused one.
use crate::{BinauralConfig, BinauralEngine, BinauralMode, MeasuredRoomState};
use std::{mem::swap, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ActiveTransfer {
    /// The current engine accepted the edit without replacing its active path.
    KeepCurrent,
    /// The replacement now owns the live state. Exchange the two handles.
    UseNew,
    /// Each engine keeps its assets. The host must crossfade the outputs.
    Fade,
}

// No path comparison on the audio thread. An equal name does not prove
// equal file contents and a new name may refer to the same measurement.
fn same_audible_controls(a: &BinauralConfig, b: &BinauralConfig) -> bool {
    if a.sample_rate != b.sample_rate || a.block_frames != b.block_frames || a.mode != b.mode {
        return false;
    }
    // Stored edits for the other two modes cannot change the active filter.
    // In particular, crossfeed always has unit LFE gain and programme trim.
    if a.mode == BinauralMode::ReferenceCrossfeed {
        return a.crossfeed == b.crossfeed;
    }
    if a.equal_loudness_match != b.equal_loudness_match {
        return false;
    }
    if a.mode == BinauralMode::MeasuredControlRoomBrir {
        return a.brir.lfe_gain_db == b.brir.lfe_gain_db;
    }
    let (x, y) = (&a.hybrid, &b.hybrid);
    x.max_direct_objects == y.max_direct_objects
        && x.hoa_order == y.hoa_order
        && x.decoder == y.decoder
        && x.reference == y.reference
        && x.head_radius_m == y.head_radius_m
        && x.near_field_dvf == y.near_field_dvf
        && x.externalization == y.externalization
        && x.rt60_mid_s == y.rt60_mid_s
        && x.room_dims_m == y.room_dims_m
        && x.drr_front_protect_db == y.drr_front_protect_db
        && x.drr_fr_comp == y.drr_fr_comp
        && x.preference_tilt_db_per_oct == y.preference_tilt_db_per_oct
        && x.lfe_gain_db == y.lfe_gain_db
}

impl BinauralEngine {
    fn swap_room(&mut self, other: &mut Self) {
        swap(&mut self.measured, &mut other.measured);
        swap(&mut self.brir_alignment, &mut other.brir_alignment);
        self.mixer.swap_measured(&mut other.mixer);
    }

    /// Transfer an unchanged active path to avoid a correlated +3 dB bump
    /// and preserve filter tails. Call between blocks on prepared engines
    /// using the same tracking slot. Set `same_brir` only if the host has
    /// established that both room assets have identical content.
    ///
    /// On success the host must keep the indicated engine and retire the
    /// other on a non-render thread. No buffers are allocated or dropped.
    #[inline(never)]
    pub fn retain_active(&mut self, replacement: &mut Self, same_brir: bool) -> ActiveTransfer {
        if !Arc::ptr_eq(&self.slot, &replacement.slot)
            || self.native_bus.is_some() != replacement.native_bus.is_some()
        {
            return ActiveTransfer::Fade;
        }
        let same_room = same_brir
            && self.config.brir.decay_trim_s == replacement.config.brir.decay_trim_s
            && matches!(
                (&self.measured, &replacement.measured),
                (None, None)
                    | (
                        Some(MeasuredRoomState::Matrix(_)),
                        Some(MeasuredRoomState::Matrix(_))
                    )
                    | (
                        Some(MeasuredRoomState::Scene(_)),
                        Some(MeasuredRoomState::Scene(_))
                    )
            );
        // Head and room alignment are only audible in the spatial path. A
        // crossfeed or reference reload may carry a different dormant SOFA
        // without changing the active signal, so it can still adopt scalar
        // edits in place while preserving an existing mode ramp.
        let same_active_assets = match self.config.mode {
            BinauralMode::ReferenceCrossfeed => true,
            BinauralMode::DynamicHybridSpatial => {
                self.head.same_source(&replacement.head)
                    && self.room.same_alignment(&replacement.room)
            }
            BinauralMode::MeasuredControlRoomBrir => self.room.same_alignment(&replacement.room),
        };
        // Reopening the same assets during a mode change is a scalar edit.
        // Keep the warmup and fade clocks instead of mixing correlated copies.
        if self.mixer.fading()
            && !replacement.mixer.fading()
            && same_room
            && same_active_assets
            && self.update_scalars_with_plans(
                &replacement.config,
                replacement.drr_plan(),
                replacement.room_plan(),
            )
        {
            swap(
                &mut self.config.hybrid.sofa_path,
                &mut replacement.config.hybrid.sofa_path,
            );
            swap(
                &mut self.config.brir.brir_path,
                &mut replacement.config.brir.brir_path,
            );
            return ActiveTransfer::KeepCurrent;
        }
        // A scalar mode edit can already be warming a dormant room when a
        // new file arrives. Do not fade that superseded room into the old
        // side of the resource transition. Retarget from the actual mix,
        // preserving any room that has already contributed to the output.
        if let Some(origin) = self.mixer.unheard_room_origin() {
            let active = self.mixer.active();
            self.config.mode = origin;
            self.mixer.update(&self.config);
            self.retire_inactive(active);
        }
        if self.mixer.fading() || replacement.mixer.fading() {
            return ActiveTransfer::Fade;
        }
        // In steady state, an identical-asset reload accompanied by scalar
        // edits can ramp in place rather than forcing a correlated dual-engine
        // crossfade. Keep the steady-state equal-controls match below intact so
        // warming-room reselection still returns `UseNew`.
        if !same_audible_controls(&self.config, &replacement.config) {
            if same_room
                && same_active_assets
                && self.update_scalars_with_plans(
                    &replacement.config,
                    replacement.drr_plan(),
                    replacement.room_plan(),
                )
            {
                swap(
                    &mut self.config.hybrid.sofa_path,
                    &mut replacement.config.hybrid.sofa_path,
                );
                swap(
                    &mut self.config.brir.brir_path,
                    &mut replacement.config.brir.brir_path,
                );
                return ActiveTransfer::KeepCurrent;
            }
            return ActiveTransfer::Fade;
        }
        match self.config.mode {
            BinauralMode::ReferenceCrossfeed => {
                swap(&mut self.cross, &mut replacement.cross);
                swap(&mut self.cross_alignment, &mut replacement.cross_alignment);
            }
            BinauralMode::DynamicHybridSpatial => {
                if !self.head.same_source(&replacement.head)
                    || !self.room.same_alignment(&replacement.room)
                {
                    return ActiveTransfer::Fade;
                }
                // Keep all live spatial voices, A/B handoffs, native HOA and
                // diffuse returns in place. Only exchange the dormant room.
                self.swap_room(replacement);
                swap(&mut self.config.brir, &mut replacement.config.brir);
                swap(
                    &mut self.config.crossfeed,
                    &mut replacement.config.crossfeed,
                );
                swap(
                    &mut self.config.hybrid.sofa_path,
                    &mut replacement.config.hybrid.sofa_path,
                );
                return ActiveTransfer::KeepCurrent;
            }
            BinauralMode::MeasuredControlRoomBrir => {
                if !same_room {
                    return ActiveTransfer::Fade;
                }
                self.swap_room(replacement);
            }
        }
        // Keep the last completed metering block and the render-side pose
        // history coherent even before the replacement's first render.
        swap(&mut self.timeline, &mut replacement.timeline);
        swap(&mut self.pose, &mut replacement.pose);
        swap(&mut self.metrics, &mut replacement.metrics);
        swap(&mut self.meter_input, &mut replacement.meter_input);
        swap(&mut self.mono_scratch, &mut replacement.mono_scratch);
        ActiveTransfer::UseNew
    }
}
