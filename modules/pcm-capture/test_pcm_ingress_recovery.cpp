/* Synthetic 48 kHz / 480-frame recovery tests for pcm_ingress.cpp:
 * 1. Injecting -2 from stub submitLeased into PcmIngress::consume drops only the
 *    backpressured 480-frame blocks, increments backpressureDrops, keeps run()
 *    alive, and resumes clean 480-frame submission on the very next block.
 * 2. Injecting fatal -1 sets error = -1 and terminates PcmIngress::run cleanly.
 */
#include "pcm_ingress.cpp"
#include <cassert>
#include <cstring>
#include <iostream>
#include <mutex>

struct StubPipeline {
    std::atomic<uint64_t> calls{0};
    std::atomic<uint64_t> accepted{0};
    uint32_t expected_channels = 2;
    int mode = 0; /* 1 = 10-block -2 burst on calls 2..11, 2 = fatal -1 on call 2 */
    std::mutex mu;
    std::vector<uint64_t> all_leases;
    std::vector<uint64_t> accepted_leases;
};

static int stub_submit_leased(void *ctx, uint64_t seq, uint32_t channels, const unsigned char *data,
                              size_t size, uint64_t capture_ns, uint64_t lease) {
    (void)seq;
    (void)data;
    (void)capture_ns;
    auto *p = static_cast<StubPipeline *>(ctx);
    assert(channels == p->expected_channels);
    assert(size == p->expected_channels * (32 + 480 * 4));
    assert((lease & ~PcmIngress::kSourceLeaseDiscontinuity) >= 1);
    uint64_t n = p->calls.fetch_add(1, std::memory_order_relaxed);
    {
        std::lock_guard<std::mutex> lock(p->mu);
        p->all_leases.push_back(lease);
    }
    if (p->mode == 1 && n >= 2 && n < 12)
        return -2;
    if (p->mode == 2 && n == 2)
        return -1;
    {
        std::lock_guard<std::mutex> lock(p->mu);
        p->accepted_leases.push_back(lease);
    }
    p->accepted.fetch_add(1, std::memory_order_relaxed);
    return 0;
}

static PcmDescriptor make_descriptor(uint64_t first_frame, uint32_t sample_rate = 48000,
                                     uint32_t channels = 2, uint32_t mask = 3,
                                     uint32_t frames = 480) {
    PcmDescriptor d{};
    d.size = sizeof(PcmDescriptor);
    d.sampleRate = sample_rate;
    d.channels = channels;
    d.channelMask = mask;
    d.frames = frames;
    d.streamId = 42;
    d.generation = 1;
    d.firstSourceFrame = first_frame;
    return d;
}

static void push_ring_block(PcmRing *ring, HANDLE event, uint32_t slot_index, uint64_t first_frame,
                            uint32_t sample_rate = 48000, uint32_t channels = 2, uint32_t mask = 3,
                            uint32_t frames = 480) {
    PcmSlot &slot = ring->blocks[slot_index % PCM_SLOTS];
    while (InterlockedCompareExchange(&slot.ready, 0, 0) != 0) {
        Sleep(1);
    }
    slot.descriptor = make_descriptor(first_frame, sample_rate, channels, mask, frames);
    for (uint32_t i = 0; i < frames * channels; i++)
        slot.pcm[i] = 0.25f;
    InterlockedExchange(&slot.ready, 1);
    SetEvent(event);
}

static void test_backpressure_burst_recovery() {
    auto *ring = new PcmRing{};
    ring->magic = PCM_MAGIC;
    ring->version = PCM_RING_VERSION;
    ring->slots = PCM_SLOTS;
    ring->slotBytes = sizeof(PcmSlot);

    StubPipeline pipe;
    pipe.expected_channels = 2;
    pipe.mode = 1;

    PcmIngress ingress;
    ingress.ring = ring;
    ingress.event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    ingress.pipeline = &pipe;
    ingress.submitLeased = stub_submit_leased;
    ingress.worker = std::thread([&ingress] { ingress.run(); });

    /* Push 16 blocks: 2 ok, 10 return -2, 4 post-burst ok. */
    for (uint32_t i = 0; i < 16; i++) {
        push_ring_block(ring, ingress.event, i, (uint64_t)i * 480);
    }
    /* Wait until all 16 packets are received and processed. */
    for (int wait = 0; wait < 500 && ingress.received.load() < 16; wait++) {
        Sleep(1);
    }
    assert(ingress.received.load() == 16);
    assert(ingress.backpressureDrops.load() == 10);
    assert(ingress.submitted.load() == 6);
    assert(ingress.frames.load() == 6 * 480);
    assert(ingress.error.load() == 0);
    assert(pipe.accepted.load() == 6);

    char stats[1024]{};
    nsp_pcm_ingress_stats(&ingress, stats, sizeof(stats));
    assert(std::strstr(stats, "\"backpressureDrops\":10") != nullptr);
    assert(std::strstr(stats, "\"error\":0") != nullptr);

    /* Cleanly stop worker before freeing ring. */
    SetEvent(ingress.stop);
    ingress.worker.join();
    assert(pipe.accepted_leases.size() == 6);
    /* Startup blocks 0..1 must not set bit 63; first block after -2 burst sets bit 63 once;
     * blocks 3..5 clear it. */
    assert(pipe.accepted_leases[0] == 1);
    assert(pipe.accepted_leases[1] == 1);
    assert(pipe.accepted_leases[2] == (1 | PcmIngress::kSourceLeaseDiscontinuity));
    assert(pipe.accepted_leases[3] == 1);
    assert(pipe.accepted_leases[4] == 1);
    assert(pipe.accepted_leases[5] == 1);
    /* During the -2 burst (calls 2..11), call 2 had no prior discontinuity; calls 3..11 stayed
     * latched. */
    assert(pipe.all_leases.size() == 16);
    assert(pipe.all_leases[2] == 1);
    for (size_t i = 3; i < 12; i++) {
        assert(pipe.all_leases[i] == (1 | PcmIngress::kSourceLeaseDiscontinuity));
    }
    ingress.ring = nullptr;
    delete ring;
}

static void test_fatal_submit_terminates_run() {
    auto *ring = new PcmRing{};
    ring->magic = PCM_MAGIC;
    ring->version = PCM_RING_VERSION;
    ring->slots = PCM_SLOTS;
    ring->slotBytes = sizeof(PcmSlot);

    StubPipeline pipe;
    pipe.expected_channels = 2;
    pipe.mode = 2;

    PcmIngress ingress;
    ingress.ring = ring;
    ingress.event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    ingress.pipeline = &pipe;
    ingress.submitLeased = stub_submit_leased;
    ingress.worker = std::thread([&ingress] { ingress.run(); });

    for (uint32_t i = 0; i < 4; i++) {
        push_ring_block(ring, ingress.event, i, (uint64_t)i * 480);
    }
    ingress.worker.join();
    assert(ingress.error.load() == -1);
    assert(ingress.submitted.load() == 2);
    assert(ingress.backpressureDrops.load() == 0);

    ingress.ring = nullptr;
    delete ring;
}

static void test_folded_resampled_backpressure_and_fatal() {
    /* 14ch (0x2d6ff) at 44.1 kHz folds to 12ch 7.1.4 bed and resamples to 48 kHz. */
    {
        auto *ring = new PcmRing{};
        ring->magic = PCM_MAGIC;
        ring->version = PCM_RING_VERSION;
        ring->slots = PCM_SLOTS;
        ring->slotBytes = sizeof(PcmSlot);

        StubPipeline pipe;
        pipe.expected_channels = 12;
        pipe.mode = 1; /* 10-block -2 burst on calls 2..11 */

        PcmIngress ingress;
        ingress.ring = ring;
        ingress.event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        ingress.pipeline = &pipe;
        ingress.submitLeased = stub_submit_leased;
        ingress.worker = std::thread([&ingress] { ingress.run(); });

        /* 20 packets * 441 frames at 44.1 kHz ~= 19+ 480-frame output blocks at 48 kHz. */
        for (uint32_t i = 0; i < 20; i++) {
            push_ring_block(ring, ingress.event, i, (uint64_t)i * 441, 44100, 14, 0x2d6ffu, 441);
        }
        for (int wait = 0; wait < 1000 && ingress.received.load() < 20; wait++) {
            Sleep(1);
        }
        SetEvent(ingress.stop);
        ingress.worker.join();

        assert(ingress.received.load() == 20);
        assert(ingress.error.load() == 0);
        assert(ingress.backpressureDrops.load() == 10);
        assert(ingress.submitted.load() >= 6);
        assert(ingress.downmixedBlocks.load() == ingress.submitted.load());
        assert(pipe.accepted.load() == ingress.submitted.load());
        assert(pipe.accepted_leases.size() == ingress.submitted.load());
        assert(pipe.accepted_leases[0] == 1);
        assert(pipe.accepted_leases[1] == 1);
        assert(pipe.accepted_leases[2] == (1 | PcmIngress::kSourceLeaseDiscontinuity));
        for (size_t i = 3; i < pipe.accepted_leases.size(); i++) {
            assert(pipe.accepted_leases[i] == 1);
        }

        ingress.ring = nullptr;
        delete ring;
    }

    /* Fatal -1 on folded resampled path still sets error = -1 and terminates run(). */
    {
        auto *ring = new PcmRing{};
        ring->magic = PCM_MAGIC;
        ring->version = PCM_RING_VERSION;
        ring->slots = PCM_SLOTS;
        ring->slotBytes = sizeof(PcmSlot);

        StubPipeline pipe;
        pipe.expected_channels = 12;
        pipe.mode = 2; /* fatal -1 on call 2 */

        PcmIngress ingress;
        ingress.ring = ring;
        ingress.event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        ingress.pipeline = &pipe;
        ingress.submitLeased = stub_submit_leased;
        ingress.worker = std::thread([&ingress] { ingress.run(); });

        for (uint32_t i = 0; i < 6; i++) {
            push_ring_block(ring, ingress.event, i, (uint64_t)i * 441, 44100, 14, 0x2d6ffu, 441);
        }
        ingress.worker.join();
        assert(ingress.error.load() == -1);
        assert(ingress.submitted.load() == 2);
        assert(ingress.downmixedBlocks.load() == 2);
        assert(ingress.backpressureDrops.load() == 0);

        ingress.ring = nullptr;
        delete ring;
    }
}

struct SequenceRecordPipeline {
    uint64_t calls = 0;
    uint64_t drop_on_call = 1;
    uint64_t drop_end_call = 2; /* exclusive: drop when drop_on_call <= call < drop_end_call */
    std::vector<uint64_t> all_leases;
    std::vector<uint64_t> seqs;
    std::vector<uint32_t> idents;
    std::vector<uint64_t> leases;
};

static int record_submit_leased(void *ctx, uint64_t seq, uint32_t channels,
                                const unsigned char *data, size_t size, uint64_t capture_ns,
                                uint64_t lease) {
    (void)channels;
    (void)size;
    (void)capture_ns;
    auto *p = static_cast<SequenceRecordPipeline *>(ctx);
    uint64_t call = p->calls++;
    p->all_leases.push_back(lease);
    if (call >= p->drop_on_call && call < p->drop_end_call)
        return -2;
    uint32_t ident = 0;
    std::memcpy(&ident, data, sizeof(ident));
    p->seqs.push_back(seq);
    p->idents.push_back(ident);
    p->leases.push_back(lease);
    return 0;
}

static int record_submit_standalone(void *ctx, uint64_t seq, uint32_t channels,
                                    const unsigned char *data, size_t size) {
    return record_submit_leased(ctx, seq, channels, data, size, 0, 0);
}

static void test_drop_and_gap_propagation_leased_and_standalone() {
    std::vector<float> pcm(480 * 2, 0.25f);

    /* 1. Leased mode: 1 accepted, 1 -2 drop, 1 accepted, 1 upstream 960-frame gap, 1 clean block.
     */
    {
        SequenceRecordPipeline pipe;
        PcmIngress ingress;
        ingress.pipeline = &pipe;
        ingress.submitLeased = record_submit_leased;

        assert(ingress.consume(make_descriptor(0), pcm.data()));
        assert(ingress.consume(make_descriptor(480), pcm.data())); /* -2 drop */
        assert(ingress.consume(make_descriptor(960), pcm.data())); /* accepted after -2 */
        assert(ingress.consume(make_descriptor(960 + 480 + 960), pcm.data())); /* 960-frame gap */
        assert(ingress.consume(make_descriptor(960 + 480 + 960 + 480),
                               pcm.data())); /* clean recovery */

        assert(ingress.submitted.load() == 4);
        assert(ingress.backpressureDrops.load() == 1);
        assert(ingress.gaps.load() == 2);
        assert(pipe.seqs.size() == 4);
        assert(pipe.seqs[0] == 0 && pipe.seqs[1] == 1 && pipe.seqs[2] == 2 && pipe.seqs[3] == 3);
        assert(pipe.idents[0] == 0x001u && pipe.idents[1] == 0x101u && pipe.idents[2] == 0x201u &&
               pipe.idents[3] == 0x201u);
        assert((pipe.leases == std::vector<uint64_t>{
                                   1,
                                   1 | PcmIngress::kSourceLeaseDiscontinuity,
                                   1 | PcmIngress::kSourceLeaseDiscontinuity,
                                   1,
                               }));
    }

    /* 2. Standalone mode: same sequence triggers 2 Engine sequence discontinuities with accurate
     * submitted count. */
    {
        SequenceRecordPipeline pipe;
        PcmIngress ingress;
        ingress.pipeline = &pipe;
        ingress.submit = record_submit_standalone;

        assert(ingress.consume(make_descriptor(0), pcm.data()));
        assert(ingress.consume(make_descriptor(480), pcm.data())); /* -2 drop */
        assert(ingress.consume(make_descriptor(960), pcm.data())); /* accepted after -2 */
        assert(ingress.consume(make_descriptor(960 + 480 + 960), pcm.data())); /* 960-frame gap */

        assert(ingress.submitted.load() == 3);
        assert(ingress.backpressureDrops.load() == 1);
        assert(ingress.gaps.load() == 2);
        assert(pipe.seqs.size() == 3);
        assert(pipe.seqs[0] == 0 && pipe.seqs[1] == 2 && pipe.seqs[2] == 4);
        assert(pipe.idents[0] == 0x001u && pipe.idents[1] == 0x101u && pipe.idents[2] == 0x201u);
    }
}

static void test_discontinuity_latch_partial_gap_and_resampled() {
    constexpr uint64_t kDisc = PcmIngress::kSourceLeaseDiscontinuity;

    /* 1. 48 kHz: gap followed by partial packet (<480 frames) keeps latch until a full block is
     * accepted. */
    {
        SequenceRecordPipeline pipe;
        pipe.drop_on_call = 1000;
        pipe.drop_end_call = 1000;
        PcmIngress ingress;
        ingress.pipeline = &pipe;
        ingress.submitLeased = record_submit_leased;
        std::vector<float> pcm(480 * 2, 0.25f);

        assert(ingress.consume(make_descriptor(0, 48000, 2, 3, 480), pcm.data()));
        /* Partial packet before gap gets discarded by fill=0 on gap. */
        assert(ingress.consume(make_descriptor(480, 48000, 2, 3, 200), pcm.data()));
        /* Same-source gap with only 200 frames -> fill resets to 0 then becomes 200, no submit yet.
         */
        assert(ingress.consume(make_descriptor(1600, 48000, 2, 3, 200), pcm.data()));
        assert(pipe.leases.size() == 1);
        /* Contiguous 280 frames completes the 480-frame block -> must still carry bit 63. */
        assert(ingress.consume(make_descriptor(1800, 48000, 2, 3, 280), pcm.data()));
        /* Next contiguous 480-frame block clears bit 63. */
        assert(ingress.consume(make_descriptor(2080, 48000, 2, 3, 480), pcm.data()));

        assert((pipe.seqs == std::vector<uint64_t>{0, 1, 2}));
        assert((pipe.leases == std::vector<uint64_t>{1, 1 | kDisc, 1}));
    }

    /* 2. 48 kHz: capture gap immediately followed by consecutive -2 drops keeps bit 63 latched
     * until accepted. */
    {
        SequenceRecordPipeline pipe;
        pipe.drop_on_call = 1;
        pipe.drop_end_call = 4; /* calls 1, 2, 3 return -2 */
        PcmIngress ingress;
        ingress.pipeline = &pipe;
        ingress.submitLeased = record_submit_leased;
        std::vector<float> pcm(480 * 2, 0.25f);

        assert(ingress.consume(make_descriptor(0), pcm.data()));
        /* Gap on call 1 -> -2 drop; calls 2 and 3 -> -2 drop; call 4 -> accepted; call 5 ->
         * accepted. */
        assert(ingress.consume(make_descriptor(1440), pcm.data()));
        assert(ingress.consume(make_descriptor(1920), pcm.data()));
        assert(ingress.consume(make_descriptor(2400), pcm.data()));
        assert(ingress.consume(make_descriptor(2880), pcm.data()));
        assert(ingress.consume(make_descriptor(3360), pcm.data()));

        assert(ingress.backpressureDrops.load() == 3);
        assert(ingress.gaps.load() == 4);
        assert((pipe.all_leases == std::vector<uint64_t>{
                                       1,
                                       1 | kDisc,
                                       1 | kDisc,
                                       1 | kDisc,
                                       1 | kDisc,
                                       1,
                                   }));
        assert((pipe.seqs == std::vector<uint64_t>{0, 1, 2}));
        assert((pipe.leases == std::vector<uint64_t>{1, 1 | kDisc, 1}));
    }

    /* 3. Resampled rates (44.1 kHz and 96 kHz): startup has no bit 63; same-source gap sets bit 63
     * once. */
    for (uint32_t rate : {44100u, 96000u}) {
        SequenceRecordPipeline pipe;
        pipe.drop_on_call = 1000;
        pipe.drop_end_call = 1000;
        PcmIngress ingress;
        ingress.pipeline = &pipe;
        ingress.submitLeased = record_submit_leased;
        const uint32_t chunk = (rate == 44100u) ? 441u : 960u;
        std::vector<float> pcm(chunk * 2, 0.25f);

        uint64_t cursor = 0;
        for (int i = 0; i < 4; i++) {
            assert(ingress.consume(make_descriptor(cursor, rate, 2, 3, chunk), pcm.data()));
            cursor += chunk;
        }
        const size_t before_gap = pipe.leases.size();
        assert(before_gap >= 2);
        for (size_t i = 0; i < before_gap; i++) {
            assert(pipe.leases[i] == 1);
        }

        /* Inject a same-source capture gap. */
        cursor += chunk * 3;
        for (int i = 0; i < 4; i++) {
            assert(ingress.consume(make_descriptor(cursor, rate, 2, 3, chunk), pcm.data()));
            cursor += chunk;
        }
        assert(pipe.leases.size() >= before_gap + 2);
        assert(pipe.leases[before_gap] == (1 | kDisc));
        for (size_t i = before_gap + 1; i < pipe.leases.size(); i++) {
            assert(pipe.leases[i] == 1);
        }
        for (size_t i = 0; i < pipe.seqs.size(); i++) {
            assert(pipe.seqs[i] == i);
        }
    }
}

int main() {
    test_backpressure_burst_recovery();
    test_fatal_submit_terminates_run();
    test_folded_resampled_backpressure_and_fatal();
    test_drop_and_gap_propagation_leased_and_standalone();
    test_discontinuity_latch_partial_gap_and_resampled();
    std::cout << "PcmIngress recovery tests passed.\n";
    return 0;
}
