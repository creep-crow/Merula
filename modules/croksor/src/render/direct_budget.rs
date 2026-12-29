//! Limit simultaneous A/B migrations only on the timed 4 × 120-frame
//! product path. The settings snapshot still contains the requested count.
//! The public renderer and the legacy 480-frame ABI apply edits immediately.

// One step per 480-frame transport packet, never once per pose refresh.
// A migration lasts six packets. Limiting the number of new migrations
// bounds how many expensive moving-filter corrections start together.
// Two seats per packet cap a 64 → 0 edit at twelve simultaneous planned
// migrations. The last pair starts on packet 32 and still gets its full
// 60 ms handoff, just like the first pair.
const STEP: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DirectBudget(usize);

impl DirectBudget {
    // A fresh engine has no audible route to migrate. Treat a prepared
    // replacement the same way instead of inheriting the retiring bank.
    pub(super) fn new(requested: usize) -> Self {
        Self(requested)
    }

    pub(super) fn effective(self) -> usize {
        self.0
    }

    // Plan from the most recently applied limit, never from a queued edit.
    // The caller commits this value only if the engine accepts the update.
    pub(super) fn advance(self, requested: usize, active: usize, timed: bool) -> Self {
        let old = self.0.min(active);
        let next = requested.min(active);
        if !timed || old.abs_diff(next) <= STEP {
            // No need to hold unused seats when sources retire, or to replay
            // old edits after hybrid rendering has become inactive.
            Self(requested)
        } else if next > old {
            Self(old + STEP)
        } else {
            Self(old - STEP)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_legacy_and_small_edits_apply_immediately() {
        let budget = DirectBudget::new(64);
        assert_eq!(budget.effective(), 64);
        assert_eq!(budget.advance(0, 160, false).effective(), 0);
        assert_eq!(budget.advance(63, 160, true).effective(), 63);
        assert_eq!(budget.advance(64, 160, true), budget);
    }

    #[test]
    fn every_stable_target_settles_without_overshoot() {
        for start in 0..=64 {
            for target in 0..=64 {
                let mut budget = DirectBudget::new(start);
                for _ in 0..start.abs_diff(target).div_ceil(STEP) {
                    let next = budget.advance(target, 160, true);
                    assert!(budget.effective().abs_diff(next.effective()) <= STEP);
                    assert!(
                        next.effective().abs_diff(target) < budget.effective().abs_diff(target)
                    );
                    budget = next;
                }
                assert_eq!(budget.effective(), target);
                assert_eq!(budget.advance(target, 160, true), budget);
            }
        }
    }

    #[test]
    fn reverse_reselect_retire_and_reactivate_do_not_replay_stale_targets() {
        let initial = DirectBudget::new(16);
        let up = initial.advance(64, 160, true);
        assert_eq!(up.effective(), 16 + STEP);
        assert_eq!(up.advance(0, 160, true), initial);
        assert_eq!(up.advance(0, 2, true).effective(), 0);
        assert_eq!(up.advance(64, 12, true).effective(), 64);
        let inactive = up.advance(0, 0, true);
        let resumed = inactive.advance(64, 0, true);
        assert_eq!(resumed.effective(), 64);
        assert_eq!(resumed.advance(64, 160, true), resumed);
    }
}
