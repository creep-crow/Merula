// Adaptive per-lane capture cadence scheduler with event-gated idle sleep.
#pragma once
#include "pcm_source_pool.h"
#include <algorithm>
#include <array>
#include <cstdint>
#include <limits>

struct PcmCaptureCadenceConfig {
    uint64_t minPollNs = 1000000ULL;          // 1 ms fallback / priming cadence
    uint64_t maxWaitNs = 25000000ULL;         // 25 ms max one-shot timer clamp
    uint64_t idleRevalidateNs = 50000000ULL;  // 50 ms queue revalidation ceiling
    uint64_t leadTimeNs = 500000ULL;          // 0.5 ms safety lead before expected commit
    uint64_t minStablePeriodNs = 3000000ULL;  // 3 ms minimum period eligible for pacing
    uint64_t maxStablePeriodNs = 50000000ULL; // 50 ms maximum period eligible for pacing
    uint64_t jitterToleranceNs = 1500000ULL;  // 1.5 ms tolerance before jitter fallback
    uint32_t stableStreakRequired = 2;        // 2 consecutive consistent intervals (3 commits)
};

struct PcmCaptureCadence {
    static constexpr uint64_t ns_per_ms = 1000000ULL;
    static constexpr uint64_t kIdleWait = (std::numeric_limits<uint64_t>::max)();

    struct LaneState {
        bool primed = false;
        bool stable = false;
        bool burstDraining = false;
        bool hasLastCommit = false;
        uint64_t lastCommitNs = 0;
        uint64_t periodNs = 0;
        uint64_t nextPollNs = 0;
        uint64_t lastValidatedNs = 0;
        uint32_t stableStreak = 0;
    };

    PcmCaptureCadenceConfig config{};
    std::array<LaneState, PCM_SOURCE_LIMIT> lanes{};

    void reset_lane(uint32_t lane) {
        if (lane >= PCM_SOURCE_LIMIT) return;
        lanes[lane] = LaneState{};
    }

    void reset_all() {
        for (auto& lane : lanes) lane = LaneState{};
    }

    bool should_poll(uint32_t lane, uint64_t nowNs) const {
        if (lane >= PCM_SOURCE_LIMIT) return false;
        const auto& st = lanes[lane];
        if (!st.primed || !st.stable || st.burstDraining) {
            return nowNs >= st.nextPollNs;
        }
        return nowNs >= st.nextPollNs;
    }

    void on_reset(uint32_t lane, uint64_t nowNs, uint64_t lastValidatedNs) {
        if (lane >= PCM_SOURCE_LIMIT) return;
        auto& st = lanes[lane];
        st.primed = true;
        st.stable = false;
        st.burstDraining = false;
        st.hasLastCommit = false;
        st.lastCommitNs = 0;
        st.periodNs = 0;
        st.stableStreak = 0;
        st.lastValidatedNs = lastValidatedNs;
        st.nextPollNs = nowNs + config.minPollNs;
    }

    void on_commit(uint32_t lane, uint64_t nowNs, uint64_t lastValidatedNs, bool burstDraining) {
        if (lane >= PCM_SOURCE_LIMIT) return;
        auto& st = lanes[lane];
        st.primed = true;
        st.lastValidatedNs = lastValidatedNs;

        if (burstDraining) {
            st.burstDraining = true;
            st.stable = false;
            st.hasLastCommit = false;
            st.lastCommitNs = nowNs;
            st.periodNs = 0;
            st.stableStreak = 0;
            st.nextPollNs = nowNs + config.minPollNs;
            return;
        }

        st.burstDraining = false;
        if (!st.hasLastCommit || nowNs < st.lastCommitNs) {
            st.hasLastCommit = true;
            st.lastCommitNs = nowNs;
            st.stable = false;
            st.periodNs = 0;
            st.stableStreak = 0;
            st.nextPollNs = nowNs + config.minPollNs;
            return;
        }

        const uint64_t intervalNs = nowNs - st.lastCommitNs;
        st.lastCommitNs = nowNs;

        if (intervalNs < config.minStablePeriodNs || intervalNs > config.maxStablePeriodNs) {
            st.stable = false;
            st.periodNs = 0;
            st.stableStreak = 0;
            st.nextPollNs = nowNs + config.minPollNs;
            return;
        }

        if (st.periodNs == 0) {
            st.periodNs = intervalNs;
            st.stableStreak = 1;
            st.stable = (st.stableStreak >= config.stableStreakRequired);
        } else {
            const uint64_t diffNs = intervalNs > st.periodNs
                ? (intervalNs - st.periodNs)
                : (st.periodNs - intervalNs);
            if (diffNs <= config.jitterToleranceNs) {
                st.periodNs = (st.periodNs * 3ULL + intervalNs + 2ULL) / 4ULL;
                if (st.stableStreak < config.stableStreakRequired) ++st.stableStreak;
                st.stable = (st.stableStreak >= config.stableStreakRequired);
            } else {
                st.stable = false;
                st.stableStreak = 0;
                st.periodNs = 0;
            }
        }

        if (!st.stable) {
            st.nextPollNs = nowNs + config.minPollNs;
            return;
        }

        st.nextPollNs = compute_paced_deadline(nowNs, st.lastCommitNs, st.periodNs, st.lastValidatedNs);
    }

    void on_empty_poll(uint32_t lane, uint64_t nowNs, uint64_t lastValidatedNs) {
        if (lane >= PCM_SOURCE_LIMIT) return;
        auto& st = lanes[lane];
        st.primed = true;
        st.lastValidatedNs = lastValidatedNs;

        if (!st.stable || st.burstDraining || st.periodNs == 0) {
            st.nextPollNs = nowNs + config.minPollNs;
            return;
        }

        const uint64_t lead = effective_lead_ns(st.periodNs);
        const uint64_t expectedCommitNs = st.lastCommitNs + st.periodNs;
        const uint64_t expectedPollNs = expectedCommitNs - lead;
        const uint64_t missDeadlineNs = expectedCommitNs + config.jitterToleranceNs;

        if (nowNs < expectedPollNs) {
            // Woke early for idleRevalidateNs; resume pacing toward expected commit.
            st.nextPollNs = compute_paced_deadline(nowNs, st.lastCommitNs, st.periodNs, st.lastValidatedNs);
        } else if (nowNs >= missDeadlineNs) {
            // Expected commit did not arrive within jitter tolerance: fall back to 1 ms polling.
            st.stable = false;
            st.stableStreak = 0;
            st.periodNs = 0;
            st.hasLastCommit = false;
            st.nextPollNs = nowNs + config.minPollNs;
        } else {
            // Inside lead-time window before expected commit: poll at 1 ms to catch it promptly.
            st.nextPollNs = nowNs + config.minPollNs;
        }
    }

    uint64_t next_wait_ns(uint64_t nowNs, uint32_t activeMask) const {
        if (activeMask == 0) return kIdleWait;
        uint64_t earliestNs = kIdleWait;
        for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
            if ((activeMask & (1u << lane)) == 0) continue;
            const uint64_t dueNs = lanes[lane].nextPollNs;
            if (dueNs < earliestNs) earliestNs = dueNs;
        }
        if (earliestNs == kIdleWait || earliestNs <= nowNs) return config.minPollNs;
        const uint64_t deltaNs = earliestNs - nowNs;
        const uint64_t clampedLow = (std::max)(deltaNs, config.minPollNs);
        return (std::min)(clampedLow, config.maxWaitNs);
    }

private:
    uint64_t effective_lead_ns(uint64_t periodNs) const {
        const uint64_t maxLead = periodNs > config.minPollNs ? (periodNs - config.minPollNs) : 0ULL;
        return (std::min)(config.leadTimeNs, maxLead);
    }

    uint64_t compute_paced_deadline(uint64_t nowNs, uint64_t lastCommitNs,
                                    uint64_t periodNs, uint64_t lastValidatedNs) const {
        const uint64_t lead = effective_lead_ns(periodNs);
        uint64_t targetNs = lastCommitNs + periodNs - lead;
        const uint64_t revalidateAtNs = lastValidatedNs + config.idleRevalidateNs;
        if (targetNs > revalidateAtNs) targetNs = revalidateAtNs;
        const uint64_t minNextNs = nowNs + config.minPollNs;
        if (targetNs < minNextNs) targetNs = minNextNs;
        return targetNs;
    }
};
