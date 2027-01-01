// Unit tests for adaptive per-lane capture cadence and event-gated idle sleep.
#include "pcm_capture_cadence.h"
#undef NDEBUG
#include <cassert>
#include <cstdio>

static void test_idle_sleep() {
    PcmCaptureCadence cadence;
    constexpr uint64_t ms = PcmCaptureCadence::ns_per_ms;

    assert(cadence.next_wait_ns(0, 0) == PcmCaptureCadence::kIdleWait);
    assert(cadence.next_wait_ns(100 * ms, 0) == PcmCaptureCadence::kIdleWait);

    // Even if a lane had prior state, activeMask == 0 always requests idle sleep.
    cadence.on_reset(0, 10 * ms, 10 * ms);
    assert(cadence.next_wait_ns(10 * ms, 0) == PcmCaptureCadence::kIdleWait);
    assert(cadence.next_wait_ns(10 * ms, 1u << 0) == 1 * ms);
}

static void test_priming_and_reset_1ms() {
    PcmCaptureCadence cadence;
    constexpr uint64_t ms = PcmCaptureCadence::ns_per_ms;

    // Unprimed lane is immediately due and waits 1 ms after priming reset.
    assert(cadence.should_poll(0, 100 * ms));
    cadence.on_reset(0, 100 * ms, 100 * ms);
    assert(cadence.lanes[0].primed);
    assert(!cadence.lanes[0].stable);
    assert(!cadence.should_poll(0, 100 * ms + 500000ULL));
    assert(cadence.should_poll(0, 101 * ms));
    assert(cadence.next_wait_ns(100 * ms, 1u << 0) == 1 * ms);

    // Empty polls during priming remain at 1 ms cadence.
    for (uint64_t t = 101; t <= 105; ++t) {
        assert(cadence.should_poll(0, t * ms));
        cadence.on_empty_poll(0, t * ms, 100 * ms);
        assert(!cadence.lanes[0].stable);
        assert(cadence.next_wait_ns(t * ms, 1u << 0) == 1 * ms);
    }

    // First two commits stay at 1 ms until stableStreakRequired (2 intervals / 3 commits) is reached.
    cadence.on_commit(0, 110 * ms, 100 * ms, false);
    assert(!cadence.lanes[0].stable);
    assert(cadence.next_wait_ns(110 * ms, 1u << 0) == 1 * ms);

    cadence.on_commit(0, 120 * ms, 100 * ms, false);
    assert(!cadence.lanes[0].stable);
    assert(cadence.lanes[0].periodNs == 10 * ms);
    assert(cadence.next_wait_ns(120 * ms, 1u << 0) == 1 * ms);

    // Resetting a stable lane immediately returns to 1 ms polling.
    cadence.on_commit(0, 130 * ms, 130 * ms, false);
    assert(cadence.lanes[0].stable);
    assert(cadence.next_wait_ns(130 * ms, 1u << 0) > 1 * ms);
    cadence.on_reset(0, 140 * ms, 140 * ms);
    assert(!cadence.lanes[0].stable);
    assert(cadence.next_wait_ns(140 * ms, 1u << 0) == 1 * ms);
}

static void test_steady_10ms_pacing() {
    PcmCaptureCadence cadence;
    constexpr uint64_t ms = PcmCaptureCadence::ns_per_ms;

    // Prime and establish steady 10 ms period (commits at 10, 20, 30 ms).
    cadence.on_reset(0, 0, 0);
    cadence.on_commit(0, 10 * ms, 0, false);
    cadence.on_commit(0, 20 * ms, 0, false);
    cadence.on_commit(0, 30 * ms, 30 * ms, false);
    assert(cadence.lanes[0].stable);
    assert(cadence.lanes[0].periodNs == 10 * ms);

    // Next poll should skip ticks 31..39 ms and fire at 40 ms (default 0.5 ms lead -> 39.5 ms).
    const uint64_t waitNs = cadence.next_wait_ns(30 * ms, 1u << 0);
    assert(waitNs == 10 * ms - cadence.config.leadTimeNs);
    for (uint64_t t = 31; t <= 39; ++t) {
        assert(!cadence.should_poll(0, t * ms));
    }
    assert(cadence.should_poll(0, 39 * ms + 500000ULL));
    assert(cadence.should_poll(0, 40 * ms));

    // Also verify configurable 2 ms safety lead time explicitly.
    PcmCaptureCadence lead2ms;
    lead2ms.config.leadTimeNs = 2 * ms;
    lead2ms.on_reset(0, 0, 0);
    lead2ms.on_commit(0, 10 * ms, 0, false);
    lead2ms.on_commit(0, 20 * ms, 0, false);
    lead2ms.on_commit(0, 30 * ms, 30 * ms, false);
    assert(lead2ms.lanes[0].stable);
    assert(lead2ms.next_wait_ns(30 * ms, 1u << 0) == 8 * ms);
    for (uint64_t t = 31; t <= 37; ++t) assert(!lead2ms.should_poll(0, t * ms));
    assert(lead2ms.should_poll(0, 38 * ms));
    // Inside lead window before expected commit: empty poll steps by 1 ms while staying stable.
    lead2ms.on_empty_poll(0, 38 * ms, 30 * ms);
    assert(lead2ms.lanes[0].stable);
    assert(lead2ms.next_wait_ns(38 * ms, 1u << 0) == 1 * ms);
}

static void test_appx_burst_fallback() {
    PcmCaptureCadence cadence;
    constexpr uint64_t ms = PcmCaptureCadence::ns_per_ms;

    // Establish steady 10 ms pacing first.
    cadence.on_reset(0, 0, 0);
    cadence.on_commit(0, 10 * ms, 0, false);
    cadence.on_commit(0, 20 * ms, 0, false);
    cadence.on_commit(0, 30 * ms, 30 * ms, false);
    assert(cadence.lanes[0].stable);

    // APPX burst (available > maxBlock) forces immediate 1 ms polling to drain remaining chunks.
    cadence.on_commit(0, 40 * ms, 40 * ms, true);
    assert(!cadence.lanes[0].stable);
    assert(cadence.lanes[0].burstDraining);
    assert(cadence.next_wait_ns(40 * ms, 1u << 0) == 1 * ms);

    // Second burst chunk still draining -> stays at 1 ms.
    cadence.on_commit(0, 41 * ms, 41 * ms, true);
    assert(!cadence.lanes[0].stable);
    assert(cadence.lanes[0].burstDraining);
    assert(cadence.next_wait_ns(41 * ms, 1u << 0) == 1 * ms);

    // Final chunk completes drain -> clears burstDraining, stays at 1 ms until steady period returns.
    cadence.on_commit(0, 42 * ms, 42 * ms, false);
    assert(!cadence.lanes[0].burstDraining);
    assert(!cadence.lanes[0].stable);
    assert(cadence.next_wait_ns(42 * ms, 1u << 0) == 1 * ms);

    // Re-stabilizes after subsequent steady 10 ms commits.
    cadence.on_commit(0, 52 * ms, 42 * ms, false);
    assert(!cadence.lanes[0].stable);
    cadence.on_commit(0, 62 * ms, 42 * ms, false);
    assert(cadence.lanes[0].stable);
    assert(cadence.next_wait_ns(62 * ms, 1u << 0) > 1 * ms);
}

static void test_jitter_and_stall_fallback() {
    PcmCaptureCadence cadence;
    constexpr uint64_t ms = PcmCaptureCadence::ns_per_ms;

    // Establish steady 10 ms pacing.
    cadence.on_reset(0, 0, 0);
    cadence.on_commit(0, 10 * ms, 0, false);
    cadence.on_commit(0, 20 * ms, 0, false);
    cadence.on_commit(0, 30 * ms, 30 * ms, false);
    assert(cadence.lanes[0].stable);

    // Irregular commit interval (e.g. 15 ms instead of 10 ms -> 5 ms jitter > 1.5 ms) drops to 1 ms.
    cadence.on_commit(0, 45 * ms, 45 * ms, false);
    assert(!cadence.lanes[0].stable);
    assert(cadence.next_wait_ns(45 * ms, 1u << 0) == 1 * ms);

    // Re-stabilize at 10 ms.
    cadence.on_commit(0, 55 * ms, 45 * ms, false);
    cadence.on_commit(0, 65 * ms, 45 * ms, false);
    assert(cadence.lanes[0].stable);

    // Missed/overdue commit (empty poll past lastCommit + period + jitterTolerance) drops to 1 ms.
    cadence.on_empty_poll(0, 77 * ms, 45 * ms);
    assert(!cadence.lanes[0].stable);
    assert(cadence.next_wait_ns(77 * ms, 1u << 0) == 1 * ms);

    // Alternating irregular intervals (6 ms / 14 ms) must never falsely stabilize.
    cadence.on_reset(1, 0, 0);
    uint64_t jitterNow = 0;
    for (uint32_t i = 0; i < 10; ++i) {
        jitterNow += (i % 2 == 0 ? 6 : 14) * ms;
        cadence.on_commit(1, jitterNow, jitterNow, false);
        assert(!cadence.lanes[1].stable);
        assert(cadence.next_wait_ns(jitterNow, 1u << 1) == 1 * ms);
    }
}

static void benchmark_8lane_10ms_reduction() {
    PcmCaptureCadence cadence;
    constexpr uint64_t ms = PcmCaptureCadence::ns_per_ms;
    constexpr uint32_t totalTicks = 2000;

    std::array<uint64_t, PCM_SOURCE_LIMIT> lastValidated{};
    for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
        cadence.on_reset(lane, 0, 0);
    }

    uint64_t baselineReads = 0;
    uint64_t adaptiveReads = 0;
    uint64_t adaptiveCommits = 0;
    for (uint32_t tick = 0; tick < totalTicks; ++tick) {
        const uint64_t nowNs = static_cast<uint64_t>(tick + 1) * ms;
        const bool emit = ((tick + 1) % 10 == 0);
        for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
            const bool revalidate = (nowNs - lastValidated[lane] >= cadence.config.idleRevalidateNs);
            baselineReads += emit ? (3ULL + (revalidate ? 3ULL : 0ULL)) : 1ULL;
            if (!cadence.should_poll(lane, nowNs)) continue;
            if (emit) {
                adaptiveReads += 3ULL + (revalidate ? 3ULL : 0ULL);
                if (revalidate) lastValidated[lane] = nowNs;
                cadence.on_commit(lane, nowNs, lastValidated[lane], false);
                ++adaptiveCommits;
            } else {
                adaptiveReads += 1ULL;
                if (revalidate) {
                    adaptiveReads += 3ULL;
                    lastValidated[lane] = nowNs;
                }
                cadence.on_empty_poll(lane, nowNs, lastValidated[lane]);
            }
        }
    }

    const double reductionPct = (1.0 - static_cast<double>(adaptiveReads) / static_cast<double>(baselineReads)) * 100.0;
    printf("PCM capture cadence 8-lane 10 ms benchmark (2000 ms):\n");
    printf("  Before (1 kHz):   %llu reads\n", static_cast<unsigned long long>(baselineReads));
    printf("  After (adaptive): %llu reads (%llu commits), reduction=%.2f%%\n",
           static_cast<unsigned long long>(adaptiveReads),
           static_cast<unsigned long long>(adaptiveCommits),
           reductionPct);
    assert(adaptiveCommits == 1600);
    assert(reductionPct >= 70.0);
}

static void test_idle_revalidation_and_max_wait_clamp() {
    PcmCaptureCadence cadence;
    constexpr uint64_t ms = PcmCaptureCadence::ns_per_ms;

    // 1. Honor 50 ms idleRevalidateNs ceiling even when steady commit is further out.
    cadence.on_reset(0, 0, 0);
    cadence.on_commit(0, 20 * ms, 0, false);
    cadence.on_commit(0, 40 * ms, 0, false);
    // At t = 45 ms with lastValidatedNs = 0, revalidateAt = 50 ms < expectedPoll (64.5 ms).
    cadence.on_reset(1, 0, 0);
    cadence.on_commit(1, 15 * ms, 0, false);
    cadence.on_commit(1, 30 * ms, 0, false);
    cadence.on_commit(1, 45 * ms, 0, false);
    assert(cadence.lanes[1].stable);
    assert(cadence.lanes[1].nextPollNs == 50 * ms);
    assert(cadence.next_wait_ns(45 * ms, 1u << 1) == 5 * ms);

    // Waking at 50 ms for idle revalidation updates lastValidatedNs and resumes pacing to expected poll.
    assert(cadence.should_poll(1, 50 * ms));
    cadence.on_empty_poll(1, 50 * ms, 50 * ms);
    assert(cadence.lanes[1].stable);
    assert(cadence.lanes[1].nextPollNs == 60 * ms - cadence.config.leadTimeNs);

    // 2. Clamp timer wait to maxWaitNs (25 ms) even for a 40 ms steady period.
    cadence.on_reset(2, 0, 0);
    cadence.on_commit(2, 40 * ms, 40 * ms, false);
    cadence.on_commit(2, 80 * ms, 80 * ms, false);
    cadence.on_commit(2, 120 * ms, 120 * ms, false);
    assert(cadence.lanes[2].stable);
    assert(cadence.lanes[2].nextPollNs == 160 * ms - cadence.config.leadTimeNs);
    assert(cadence.next_wait_ns(120 * ms, 1u << 2) == 25 * ms);
}

static void test_multi_lane_earliest_deadline() {
    PcmCaptureCadence cadence;
    constexpr uint64_t ms = PcmCaptureCadence::ns_per_ms;

    // Lane 0 steady at 10 ms (next poll at 39.5 ms).
    cadence.on_reset(0, 0, 0);
    cadence.on_commit(0, 10 * ms, 0, false);
    cadence.on_commit(0, 20 * ms, 0, false);
    cadence.on_commit(0, 30 * ms, 30 * ms, false);

    // Lane 1 steady at 10 ms, staggered by 4 ms (next poll at 33.5 ms).
    cadence.on_reset(1, 0, 0);
    cadence.on_commit(1, 4 * ms, 0, false);
    cadence.on_commit(1, 14 * ms, 0, false);
    cadence.on_commit(1, 24 * ms, 24 * ms, false);

    const uint32_t bothMask = (1u << 0) | (1u << 1);
    assert(cadence.next_wait_ns(30 * ms, bothMask) == 3 * ms + 500000ULL);

    // Adding an unprimed/priming lane 2 forces 1 ms wait for the group without destabilizing lanes 0 & 1.
    cadence.on_reset(2, 30 * ms, 30 * ms);
    assert(cadence.next_wait_ns(30 * ms, bothMask | (1u << 2)) == 1 * ms);
    assert(cadence.lanes[0].stable && cadence.lanes[1].stable);
}

static void test_new_binding_priming_to_first_commit() {
    PcmCaptureCadence cadence;
    constexpr uint64_t ms = PcmCaptureCadence::ns_per_ms;

    struct SimCursor {
        bool ready = false;
        uint64_t lease = 0;
        uint64_t lastValidatedNs = 0;
    };

    SimCursor cursor{};
    uint64_t cadenceLease = 0;
    uint64_t bindingLease = 1;
    uint32_t primeCount = 0;
    uint32_t commitCount = 0;

    auto step = [&](uint64_t nowNs, bool allowPrime, bool hasData) {
        if (cadenceLease != bindingLease) {
            cadence.reset_lane(0);
            cadenceLease = bindingLease;
        }
        const bool needsPrime = !cursor.ready || cursor.lease != bindingLease;
        if (!needsPrime && !cadence.should_poll(0, nowNs)) return;

        if (!allowPrime && needsPrime) {
            // Simulate early bailout (e.g. sourceTabId filter mismatch) leaving cursor unready.
            cadence.on_reset(0, nowNs, cursor.lastValidatedNs);
            return;
        }
        if (needsPrime) {
            cursor.ready = true;
            cursor.lease = bindingLease;
            cursor.lastValidatedNs = nowNs;
            ++primeCount;
            cadence.on_reset(0, nowNs, cursor.lastValidatedNs);
            return;
        }
        if (hasData) {
            ++commitCount;
            cadence.on_commit(0, nowNs, cursor.lastValidatedNs, false);
        } else {
            cadence.on_empty_poll(0, nowNs, cursor.lastValidatedNs);
        }
    };

    // Initial tick: newly bound lane must poll immediately (even if first attempt cannot prime yet).
    step(100 * ms, false, false);
    assert(!cursor.ready && primeCount == 0 && commitCount == 0);
    assert(cadence.next_wait_ns(100 * ms, 1u << 0) == 1 * ms);

    // Next tick (1 ms later): priming succeeds immediately and schedules 1 ms poll for first commit.
    step(101 * ms, true, false);
    assert(cursor.ready && cursor.lease == 1 && primeCount == 1 && commitCount == 0);
    assert(cadence.lanes[0].primed && !cadence.lanes[0].stable);
    assert(cadence.next_wait_ns(101 * ms, 1u << 0) == 1 * ms);

    // Empty poll at 102 ms, then first commit arrives at 111 ms.
    step(102 * ms, true, false);
    assert(commitCount == 0);
    step(111 * ms, true, true);
    assert(commitCount == 1);

    // Two more 10 ms commits stabilize the lane.
    step(121 * ms, true, true);
    step(131 * ms, true, true);
    assert(commitCount == 3 && cadence.lanes[0].stable);
    assert(cadence.next_wait_ns(131 * ms, 1u << 0) > 1 * ms);

    // Rebinding the same lane to a new lease resets cadence once and immediately primes + commits.
    bindingLease = 2;
    step(135 * ms, true, false);
    assert(cursor.ready && cursor.lease == 2 && primeCount == 2);
    assert(!cadence.lanes[0].stable);
    assert(cadence.next_wait_ns(135 * ms, 1u << 0) == 1 * ms);
    step(136 * ms, true, true);
    assert(commitCount == 4);
}

int main() {
    test_idle_sleep();
    test_priming_and_reset_1ms();
    test_steady_10ms_pacing();
    test_appx_burst_fallback();
    test_jitter_and_stall_fallback();
    test_idle_revalidation_and_max_wait_clamp();
    test_multi_lane_earliest_deadline();
    test_new_binding_priming_to_first_commit();
    benchmark_8lane_10ms_reduction();
    puts("PCM capture cadence tests passed");
    return 0;
}
