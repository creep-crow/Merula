/* Synthetic 48 kHz / 480-frame recovery & regression tests for Native-Capture.c (binary ring v2):
 * 1. Multi-producer concurrency (2 and 4 threads) calling nsp_capture_packet() concurrently
 *    with zero spinlock drops, plus vtable layout shift triggering locate_block() re-probe.
 * 2. Full-ring drop (-2 from reserve) and budget rejection advance per-source sequence without
 *    stalling or blocking real-time callbacks.
 * 3. Simulated torn read after slot reservation aborts the slot as NSP_SLOT_SKIPPED, refunds
 *    budget, and does not wedge the ring.
 * 4. Invalid descriptors do not consume source slots or advance registered source sequences.
 * 5. Fatal commit error increments sendErrors cleanly.
 * 6. Regression guard failing if a local staging ring (>= 1 MiB) or c->busy spin-waiting is
 *    reintroduced on the capture path.
 */
#include "Native-Capture.c"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct {
    uint8_t storage[0x200];
    uint8_t desc[0x80];
    uint8_t props[32];
    float pcm[480];
} SyntheticEndpoint;

static void init_layout(NspCaptureLayout *l) {
    memset(l, 0, sizeof(*l));
    l->version = NSP_LAYOUT_VERSION;
    l->vtableCount = 1;
    l->vtableRva[0] = 0x1000;
    l->blockSearchStart = 0;
    l->blockSearchEnd = 0x100;
    l->blockSearchStep = 8;
    l->maxBufferIndex = 1;
    l->flagOffset = 8;
    l->countOffset = 12;
    l->indexOffset = 16;
    l->descPtrOffset = 24;
    l->descPropSizeOffset = 0;
    l->descStrideOffset = 4;
    l->propsBase = 16;
    l->pcmBase = 32;
    l->propStride = 8;
    l->frameCountOffset = 4;
}

static void populate_endpoint(SyntheticEndpoint *ep, void *image_base, int32_t block_offset) {
    memset(ep, 0, sizeof(*ep));
    uint8_t *b = ep->storage + block_offset;
    *(uintptr_t *)b = (uintptr_t)image_base + 0x1000;
    b[8] = 1;  /* flag */
    *(uint32_t *)(b + 12) = 1; /* count = 1 object */
    *(uint32_t *)(b + 16) = 0; /* buffer index = 0 */
    *(uint8_t **)(b + 24) = ep->desc;

    *(uint32_t *)(ep->desc + 0) = 32;        /* prop size */
    *(uint32_t *)(ep->desc + 4) = 480 * 4;   /* stride = 480 frames * 4 bytes */
    *(uint8_t **)(ep->desc + 16) = ep->props;
    *(uint8_t **)(ep->desc + 32) = (uint8_t *)ep->pcm;

    *(uint32_t *)(ep->props + 0) = 1;   /* identity */
    *(uint32_t *)(ep->props + 4) = 480; /* 480 frames (10 ms @ 48 kHz) */
    *(uint32_t *)(ep->props + 8) = 2;   /* FL bed */
    for (int i = 0; i < 480; i++) ep->pcm[i] = 0.25f;
}

typedef struct {
    NspRing *ring;
    volatile LONG reserve_calls;
    volatile LONG commit_calls;
    volatile LONG abort_calls;
    volatile LONG wakes;
    int fail_commit_on_call;
    /* Optional hook for torn-read simulation: clear flag byte after reserve */
    uint8_t *tear_flag_ptr;
    int tear_once;
    /* Optional hook for non-blocking concurrency regression test */
    HANDLE pause_entered;
    HANDLE pause_release;
    volatile LONG pause_armed;
} TestRingLink;

static void test_ring_init(TestRingLink *tl) {
    memset(tl, 0, sizeof(*tl));
    tl->ring = (NspRing *)calloc(1, sizeof(NspRing));
    assert(tl->ring != NULL);
    tl->ring->magic = NSP_RING_MAGIC;
    tl->ring->version = NSP_RING_VERSION;
    tl->ring->capacity = NSP_RING_SLOTS;
    tl->ring->slot_bytes = sizeof(NspRingSlot);
}

static void test_ring_destroy(TestRingLink *tl) {
    free(tl->ring);
    tl->ring = NULL;
}

static int test_ring_reserve(void *ctx, NspPacketHeader **hdr_out, void **data_out, uint32_t *slot_out) {
    TestRingLink *tl = (TestRingLink *)ctx;
    InterlockedIncrement(&tl->reserve_calls);
    NspRing *r = tl->ring;
    for (;;) {
        uint32_t w = (uint32_t)InterlockedCompareExchange(&r->write_index, 0, 0);
        uint32_t rd = (uint32_t)InterlockedCompareExchange(&r->read_index, 0, 0);
        if ((uint32_t)(w - rd) >= NSP_RING_SLOTS) return -2;
        if (InterlockedCompareExchange(&r->write_index, (LONG)(w + 1), (LONG)w) == (LONG)w) {
            uint32_t idx = w % NSP_RING_SLOTS;
            NspRingSlot *s = &r->slots[idx];
            InterlockedExchange(&s->ready, NSP_SLOT_WRITING);
            *hdr_out = &s->header;
            *data_out = s->data;
            *slot_out = idx;
            if (tl->tear_once && tl->tear_flag_ptr) {
                tl->tear_once = 0;
                *tl->tear_flag_ptr = 0;
            }
            if (InterlockedCompareExchange(&tl->pause_armed, 0, 1) == 1) {
                SetEvent(tl->pause_entered);
                WaitForSingleObject(tl->pause_release, 5000);
            }
            return 0;
        }
        YieldProcessor();
    }
}

static int test_ring_commit(void *ctx, uint32_t slot, uint32_t nd) {
    TestRingLink *tl = (TestRingLink *)ctx;
    LONG call = InterlockedIncrement(&tl->commit_calls);
    if (tl->fail_commit_on_call > 0 && call == tl->fail_commit_on_call) {
        return -1;
    }
    if (slot >= NSP_RING_SLOTS || nd == 0 || nd > NSP_RING_PAYLOAD) return -1;
    NspRingSlot *s = &tl->ring->slots[slot];
    s->nd = nd;
    InterlockedExchange(&s->ready, NSP_SLOT_READY);
    if (InterlockedCompareExchange(&tl->ring->consumer_waiting, 0, 0) != 0) {
        InterlockedIncrement(&tl->wakes);
    }
    return 0;
}

static int test_ring_abort(void *ctx, uint32_t slot) {
    TestRingLink *tl = (TestRingLink *)ctx;
    InterlockedIncrement(&tl->abort_calls);
    if (slot >= NSP_RING_SLOTS) return -1;
    NspRingSlot *s = &tl->ring->slots[slot];
    s->nd = 0;
    InterlockedExchange(&s->ready, NSP_SLOT_SKIPPED);
    if (InterlockedCompareExchange(&tl->ring->consumer_waiting, 0, 0) != 0) {
        InterlockedIncrement(&tl->wakes);
    }
    return 0;
}

/* Single consumer helper: returns 1 if READY packet consumed (copying header),
 * 0 if no slot ready yet. Automatically advances past NSP_SLOT_SKIPPED slots. */
static int test_ring_consume_one(TestRingLink *tl, NspPacketHeader *hdr_out, uint32_t *nd_out, uint32_t *skipped_out) {
    NspRing *r = tl->ring;
    for (;;) {
        uint32_t rd = (uint32_t)InterlockedCompareExchange(&r->read_index, 0, 0);
        uint32_t idx = rd % NSP_RING_SLOTS;
        NspRingSlot *s = &r->slots[idx];
        LONG st = InterlockedCompareExchange(&s->ready, 0, 0);
        if (st == NSP_SLOT_SKIPPED) {
            if (skipped_out) (*skipped_out)++;
            InterlockedExchange(&s->ready, NSP_SLOT_FREE);
            InterlockedExchange(&r->read_index, (LONG)(rd + 1));
            continue;
        }
        if (st != NSP_SLOT_READY) return 0;
        if (hdr_out) *hdr_out = s->header;
        if (nd_out) *nd_out = s->nd;
        InterlockedExchange(&s->ready, NSP_SLOT_FREE);
        InterlockedExchange(&r->read_index, (LONG)(rd + 1));
        return 1;
    }
}

typedef struct {
    TestRingLink *tl;
    volatile LONG stop;
    volatile LONG consumed;
    volatile LONG skipped;
} ConsumerArgs;

static DWORD WINAPI consumer_thread(void *arg) {
    ConsumerArgs *ca = (ConsumerArgs *)arg;
    NspPacketHeader hdr;
    uint32_t nd = 0;
    for (;;) {
        uint32_t sk = 0;
        if (test_ring_consume_one(ca->tl, &hdr, &nd, &sk)) {
            if (sk) InterlockedExchangeAdd(&ca->skipped, (LONG)sk);
            assert(hdr.block != 0);
            assert(hdr.count == 1);
            assert(hdr.frames_uniform == 480);
            assert(hdr.capture_qpc_ns <= hdr.copy_done_qpc_ns);
            assert(hdr.copy_done_qpc_ns <= hdr.send_qpc_ns);
            assert(nd == 32u + 480u * 4u);
            InterlockedIncrement(&ca->consumed);
        } else {
            if (sk) InterlockedExchangeAdd(&ca->skipped, (LONG)sk);
            if (InterlockedCompareExchange(&ca->stop, 0, 0) != 0) {
                uint32_t w = (uint32_t)InterlockedCompareExchange(&ca->tl->ring->write_index, 0, 0);
                uint32_t rd = (uint32_t)InterlockedCompareExchange(&ca->tl->ring->read_index, 0, 0);
                if (w == rd) break;
            }
            SwitchToThread();
        }
    }
    return 0;
}

typedef struct {
    Capture *c;
    SyntheticEndpoint *ep;
    int count;
    int sleep_ms;
} ProducerArgs;

static DWORD WINAPI producer_thread(void *arg) {
    ProducerArgs *a = (ProducerArgs *)arg;
    for (int i = 0; i < a->count; i++) {
        nsp_capture_packet(a->c, a->ep->storage);
        if (a->sleep_ms > 0) Sleep((DWORD)a->sleep_ms);
    }
    return 0;
}

static void test_concurrent_2_and_4_producers_and_vtable_reprobe(void) {
    NspCaptureLayout layout;
    init_layout(&layout);
    uint8_t image_base[16] = {0};
    SyntheticEndpoint eps[4];
    for (int i = 0; i < 4; i++) populate_endpoint(&eps[i], image_base, 0x20);

    TestRingLink tl;
    test_ring_init(&tl);
    Capture *c = nsp_capture_create(
        &layout, image_base, (void *)test_ring_reserve, (void *)test_ring_commit,
        (void *)test_ring_abort, &tl, 1024ULL * 1024 * 64);
    assert(c != NULL);

    ConsumerArgs ca = {&tl, 0, 0, 0};
    HANDLE consumer = CreateThread(NULL, 0, consumer_thread, &ca, 0, NULL);
    assert(consumer != NULL);

    /* 1. Two concurrent producer threads */
    ProducerArgs a2[2] = {
        {c, &eps[0], 20, 1},
        {c, &eps[1], 20, 1},
    };
    HANDLE t2[2];
    for (int i = 0; i < 2; i++) {
        t2[i] = CreateThread(NULL, 0, producer_thread, &a2[i], 0, NULL);
        assert(t2[i] != NULL);
    }
    for (int i = 0; i < 2; i++) {
        WaitForSingleObject(t2[i], 5000);
        CloseHandle(t2[i]);
    }
    assert(acquire(&c->concurrent) == 0);
    assert(acquire64(&c->copies) == 40);
    assert(acquire64(&c->sent) == 40);

    /* 2. Four concurrent producer threads */
    ProducerArgs a4[4];
    HANDLE t4[4];
    for (int i = 0; i < 4; i++) {
        a4[i].c = c;
        a4[i].ep = &eps[i];
        a4[i].count = 25;
        a4[i].sleep_ms = 1;
        t4[i] = CreateThread(NULL, 0, producer_thread, &a4[i], 0, NULL);
        assert(t4[i] != NULL);
    }
    for (int i = 0; i < 4; i++) {
        WaitForSingleObject(t4[i], 10000);
        CloseHandle(t4[i]);
    }
    assert(acquire(&c->concurrent) == 0);
    assert(acquire(&c->faults) == 0);
    assert(acquire(&c->send_errors) == 0);
    assert(acquire64(&c->dropped) == 0);
    assert(acquire64(&c->copies) == 140);
    assert(acquire64(&c->sent) == 140);

    /* 3. Vtable layout shift from offset 0x20 to 0x60 triggers locate_block re-probe. */
    populate_endpoint(&eps[0], image_base, 0x60);
    nsp_capture_packet(c, eps[0].storage);
    nsp_capture_packet(c, eps[0].storage);
    assert(acquire64(&c->vt_miss) == 1);
    assert(acquire(&c->blockOffset) == 0x60);
    assert(acquire64(&c->copies) == 142);
    assert(acquire64(&c->sent) == 142);

    assert(nsp_capture_stop(c) == 0);
    InterlockedExchange(&ca.stop, 1);
    WaitForSingleObject(consumer, 5000);
    CloseHandle(consumer);
    assert(ca.consumed == 142);
    assert(ca.skipped == 0);

    nsp_capture_destroy(c);
    test_ring_destroy(&tl);
}

static void test_full_ring_drop_and_budget_rejection_advance_sequence(void) {
    NspCaptureLayout layout;
    init_layout(&layout);
    uint8_t image_base[16] = {0};
    SyntheticEndpoint ep;
    populate_endpoint(&ep, image_base, 0x20);

    /* 1. Fill all 16 ring slots, drop 5 on overflow, consume, capture 1 more -> sequence 21. */
    TestRingLink tl;
    test_ring_init(&tl);
    Capture *c = nsp_capture_create(
        &layout, image_base, (void *)test_ring_reserve, (void *)test_ring_commit,
        (void *)test_ring_abort, &tl, 1024ULL * 1024 * 64);
    assert(c != NULL);

    for (uint32_t i = 0; i < NSP_RING_SLOTS; i++) {
        nsp_capture_packet(c, ep.storage);
    }
    for (int i = 0; i < 5; i++) {
        nsp_capture_packet(c, ep.storage);
    }
    assert(acquire64(&c->dropped) == 5);
    assert(acquire64(&c->sent) == NSP_RING_SLOTS);

    uint64_t seqs[NSP_RING_SLOTS + 1];
    uint32_t seq_count = 0;
    NspPacketHeader hdr;
    uint32_t nd = 0;
    while (test_ring_consume_one(&tl, &hdr, &nd, NULL)) {
        seqs[seq_count++] = hdr.sequence;
    }
    assert(seq_count == NSP_RING_SLOTS);

    nsp_capture_packet(c, ep.storage);
    assert(test_ring_consume_one(&tl, &hdr, &nd, NULL) == 1);
    seqs[seq_count++] = hdr.sequence;

    assert(nsp_capture_stop(c) == 0);
    assert(acquire64(&c->sent) == NSP_RING_SLOTS + 1);
    assert(seqs[NSP_RING_SLOTS - 1] == NSP_RING_SLOTS - 1);
    assert(seqs[NSP_RING_SLOTS] == NSP_RING_SLOTS + 5);
    nsp_capture_destroy(c);
    test_ring_destroy(&tl);

    /* 2. Budget rejection also advances per-source sequence. */
    test_ring_init(&tl);
    uint64_t one_packet_bytes = 32 + 480 * 4;
    c = nsp_capture_create(
        &layout, image_base, (void *)test_ring_reserve, (void *)test_ring_commit,
        (void *)test_ring_abort, &tl, one_packet_bytes);
    assert(c != NULL);
    nsp_capture_packet(c, ep.storage); /* seq 0 accepted */
    nsp_capture_packet(c, ep.storage); /* seq 1 budget-rejected */
    assert(acquire64(&c->budget_rejected) == 1);
    c->budget = one_packet_bytes * 4;
    nsp_capture_packet(c, ep.storage); /* seq 2 accepted */
    assert(nsp_capture_stop(c) == 0);

    assert(test_ring_consume_one(&tl, &hdr, &nd, NULL) == 1);
    assert(hdr.sequence == 0);
    assert(test_ring_consume_one(&tl, &hdr, &nd, NULL) == 1);
    assert(hdr.sequence == 2);
    assert(test_ring_consume_one(&tl, &hdr, &nd, NULL) == 0);
    nsp_capture_destroy(c);
    test_ring_destroy(&tl);
}

static void test_torn_read_abort_marks_skipped_and_does_not_wedge_ring(void) {
    NspCaptureLayout layout;
    init_layout(&layout);
    uint8_t image_base[16] = {0};
    SyntheticEndpoint ep;
    populate_endpoint(&ep, image_base, 0x20);

    TestRingLink tl;
    test_ring_init(&tl);
    Capture *c = nsp_capture_create(
        &layout, image_base, (void *)test_ring_reserve, (void *)test_ring_commit,
        (void *)test_ring_abort, &tl, 1024ULL * 1024 * 64);
    assert(c != NULL);

    /* Simulate torn read: clear flag byte during reserve so post-copy check fails. */
    tl.tear_flag_ptr = ep.storage + 0x20 + 8;
    tl.tear_once = 1;
    nsp_capture_packet(c, ep.storage);

    assert(tl.abort_calls == 1);
    assert(acquire64(&c->invalid) == 1);
    assert(acquire64(&c->sent) == 0);
    assert(acquire64(&c->total) == 0);
    assert(InterlockedCompareExchange(&tl.ring->slots[0].ready, 0, 0) == NSP_SLOT_SKIPPED);

    /* Restore flag and publish 20 valid packets (wrapping the 16-slot ring). */
    ep.storage[0x20 + 8] = 1;
    uint32_t total_skipped = 0;
    uint32_t total_consumed = 0;
    for (int i = 0; i < 20; i++) {
        nsp_capture_packet(c, ep.storage);
        NspPacketHeader hdr;
        uint32_t nd = 0;
        uint32_t sk = 0;
        assert(test_ring_consume_one(&tl, &hdr, &nd, &sk) == 1);
        total_skipped += sk;
        total_consumed++;
        assert(hdr.sequence == (uint64_t)i);
    }
    assert(total_skipped == 1);
    assert(total_consumed == 20);
    assert(acquire64(&c->sent) == 20);
    assert(nsp_capture_stop(c) == 0);
    nsp_capture_destroy(c);
    test_ring_destroy(&tl);
}

static void test_invalid_descriptors_do_not_consume_source_slots(void) {
    NspCaptureLayout layout;
    init_layout(&layout);
    uint8_t image_base[16] = {0};

    SyntheticEndpoint invalid_eps[SOURCE_LIMIT];
    for (uint32_t i = 0; i < SOURCE_LIMIT; i++) {
        populate_endpoint(&invalid_eps[i], image_base, 0x20);
        *(uint32_t *)(invalid_eps[i].props + 4) = 481; /* exceeds stride 480 * 4 */
    }
    SyntheticEndpoint valid_ep;
    populate_endpoint(&valid_ep, image_base, 0x20);

    TestRingLink tl;
    test_ring_init(&tl);
    Capture *c = nsp_capture_create(
        &layout, image_base, (void *)test_ring_reserve, (void *)test_ring_commit,
        (void *)test_ring_abort, &tl, 1024ULL * 1024 * 64);
    assert(c != NULL);

    for (uint32_t i = 0; i < SOURCE_LIMIT; i++) {
        nsp_capture_packet(c, invalid_eps[i].storage);
    }
    assert(acquire(&c->block_count) == 0);
    assert(acquire64(&c->invalid) == SOURCE_LIMIT);
    assert(acquire64(&c->copies) == 0);

    nsp_capture_packet(c, valid_ep.storage);
    assert(acquire(&c->block_count) == 1);
    assert(acquire64(&c->invalid) == SOURCE_LIMIT);
    assert(acquire64(&c->copies) == 1);

    /* An invalid descriptor on an already-registered source must not advance its sequence. */
    *(uint32_t *)(valid_ep.props + 4) = 481;
    nsp_capture_packet(c, valid_ep.storage);
    assert(acquire(&c->block_count) == 1);
    assert(acquire64(&c->invalid) == SOURCE_LIMIT + 1);
    assert(acquire64(&c->copies) == 1);

    *(uint32_t *)(valid_ep.props + 4) = 480;
    nsp_capture_packet(c, valid_ep.storage);
    assert(acquire64(&c->copies) == 2);

    NspPacketHeader hdr;
    uint32_t nd = 0;
    assert(test_ring_consume_one(&tl, &hdr, &nd, NULL) == 1);
    assert(hdr.sequence == 0);
    assert(test_ring_consume_one(&tl, &hdr, &nd, NULL) == 1);
    assert(hdr.sequence == 1);

    assert(nsp_capture_stop(c) == 0);
    assert(acquire64(&c->sent) == 2);
    nsp_capture_destroy(c);
    test_ring_destroy(&tl);
}

static void test_fatal_commit_error_increments_send_errors(void) {
    NspCaptureLayout layout;
    init_layout(&layout);
    uint8_t image_base[16] = {0};
    SyntheticEndpoint ep;
    populate_endpoint(&ep, image_base, 0x20);

    TestRingLink tl;
    test_ring_init(&tl);
    tl.fail_commit_on_call = 2;
    Capture *c = nsp_capture_create(
        &layout, image_base, (void *)test_ring_reserve, (void *)test_ring_commit,
        (void *)test_ring_abort, &tl, 1024ULL * 1024 * 64);
    assert(c != NULL);

    nsp_capture_packet(c, ep.storage);
    nsp_capture_packet(c, ep.storage);
    assert(nsp_capture_stop(c) == 0);
    assert(acquire(&c->send_errors) == 1);
    assert(acquire64(&c->sent) == 1);
    nsp_capture_destroy(c);
    test_ring_destroy(&tl);
}

static void test_regression_no_spinlock_and_no_staging_ring(void) {
    /* 1. Fail if Capture::slots[16] (~40 MiB staging ring) is reintroduced. */
    assert(sizeof(Capture) < 1024u * 1024u);

    NspCaptureLayout layout;
    init_layout(&layout);
    uint8_t image_base[16] = {0};
    SyntheticEndpoint ep1, ep2;
    populate_endpoint(&ep1, image_base, 0x20);
    populate_endpoint(&ep2, image_base, 0x20);
    for (int i = 0; i < 480; i++) ep2.pcm[i] = 0.75f;

    TestRingLink tl;
    test_ring_init(&tl);
    tl.pause_entered = CreateEventW(NULL, TRUE, FALSE, NULL);
    tl.pause_release = CreateEventW(NULL, TRUE, FALSE, NULL);
    assert(tl.pause_entered != NULL && tl.pause_release != NULL);
    InterlockedExchange(&tl.pause_armed, 1);

    Capture *c = nsp_capture_create(
        &layout, image_base, (void *)test_ring_reserve, (void *)test_ring_commit,
        (void *)test_ring_abort, &tl, 1024ULL * 1024 * 64);
    assert(c != NULL);

    /* 2. Pause producer 1 inside reserve() while holding slot 0 in WRITING.
     *    Producer 2 must reserve slot 1 and commit synchronously without spinning
     *    or waiting for producer 1. Reintroducing c->busy would deadlock here. */
    ProducerArgs a1 = {c, &ep1, 1, 0};
    HANDLE t1 = CreateThread(NULL, 0, producer_thread, &a1, 0, NULL);
    assert(t1 != NULL);
    assert(WaitForSingleObject(tl.pause_entered, 5000) == WAIT_OBJECT_0);

    /* Producer 2 runs while producer 1 is paused mid-capture. */
    nsp_capture_packet(c, ep2.storage);
    assert(acquire64(&c->sent) == 1);
    assert(acquire(&c->concurrent) == 0);
    assert(InterlockedCompareExchange(&tl.ring->slots[0].ready, 0, 0) == NSP_SLOT_WRITING);
    assert(InterlockedCompareExchange(&tl.ring->slots[1].ready, 0, 0) == NSP_SLOT_READY);

    /* Verify single-copy direct write into slot 1's shared-memory data buffer. */
    float sample = 0.0f;
    memcpy(&sample, tl.ring->slots[1].data + 32, sizeof(float));
    assert(sample == 0.75f);

    /* Release producer 1 and verify both slots complete cleanly. */
    assert(SetEvent(tl.pause_release) != 0);
    assert(WaitForSingleObject(t1, 5000) == WAIT_OBJECT_0);
    CloseHandle(t1);
    CloseHandle(tl.pause_entered);
    CloseHandle(tl.pause_release);

    assert(acquire64(&c->sent) == 2);
    assert(acquire64(&c->copies) == 2);
    assert(acquire(&c->concurrent) == 0);
    assert(nsp_capture_stop(c) == 0);

    char report[16384];
    int len = nsp_capture_report(c, report, sizeof(report));
    assert(len > 0);
    assert(strstr(report, "\"backend\":\"direct-lock-free-v2\"") != NULL);
    assert(strstr(report, "\"queueDropped\":0") != NULL);
    assert(strstr(report, "\"budgetRejected\":0") != NULL);
    assert(strstr(report, "\"queueRemaining\":0") != NULL);
    assert(strstr(report, "\"concurrentRejected\":0") != NULL);
    assert(strstr(report, "\"faults\":0") != NULL);
    assert(strstr(report, "\"sendErrors\":0") != NULL);

    nsp_capture_destroy(c);
    test_ring_destroy(&tl);
}

int main(void) {
    test_concurrent_2_and_4_producers_and_vtable_reprobe();
    test_full_ring_drop_and_budget_rejection_advance_sequence();
    test_torn_read_abort_marks_skipped_and_does_not_wedge_ring();
    test_invalid_descriptors_do_not_consume_source_slots();
    test_fatal_commit_error_increments_send_errors();
    test_regression_no_spinlock_and_no_staging_ring();
    printf("Native-Capture recovery tests passed.\n");
    return 0;
}
