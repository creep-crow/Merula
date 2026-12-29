#pragma once
/* Binary shared-memory ring v2 wire contract shared by Native-Send.c,
   Native-Capture.c, and modules/native-receiver/src/lib.rs. */
#include <stddef.h>
#include <stdint.h>

#ifndef NSP_SEND_QUEUE_SLOTS
#define NSP_SEND_QUEUE_SLOTS 16u
#endif

#define NSP_RING_SLOTS        NSP_SEND_QUEUE_SLOTS
#define NSP_RING_MAGIC        0x3150534eu
#define NSP_RING_VERSION      2u
#define NSP_RING_OBJECTS      160u
#define NSP_RING_PAYLOAD      (NSP_RING_OBJECTS * (32u + 4096u * 4u))
#define NSP_RING_HEADER_BYTES 64u

#define NSP_SLOT_FREE    0
#define NSP_SLOT_READY   1
#define NSP_SLOT_WRITING 2
#define NSP_SLOT_SKIPPED 3

typedef struct {
    uint64_t block;
    uint64_t sequence;
    uint64_t ordinal;
    uint64_t capture_qpc_ns;
    uint64_t callback_start_qpc_ns;
    uint64_t copy_done_qpc_ns;
    uint64_t send_qpc_ns;
    uint32_t buffer_index;
    uint32_t count;
    uint32_t stride;
    uint32_t thread_id;
    uint32_t frames_uniform;
    uint32_t frames[NSP_RING_OBJECTS];
    uint32_t reserved0;
} NspPacketHeader;

typedef struct {
    volatile LONG ready;
    uint32_t nd;
    NspPacketHeader header;
    unsigned char data[NSP_RING_PAYLOAD];
} NspRingSlot;

typedef struct {
    uint32_t magic;
    uint32_t version;
    uint32_t capacity;
    uint32_t slot_bytes;
    volatile LONG write_index;
    volatile LONG read_index;
    volatile LONG consumer_waiting;
    uint32_t reserved[9];
    NspRingSlot slots[NSP_RING_SLOTS];
} NspRing;

_Static_assert(sizeof(LONG) == 4, "LONG must be 32-bit");
_Static_assert(sizeof(NspPacketHeader) == 720, "NspPacketHeader must be 720 bytes");
_Static_assert(offsetof(NspRingSlot, ready) == 0, "NspRingSlot.ready offset");
_Static_assert(offsetof(NspRingSlot, nd) == 4, "NspRingSlot.nd offset");
_Static_assert(offsetof(NspRingSlot, header) == 8, "NspRingSlot.header offset");
_Static_assert(offsetof(NspRingSlot, data) == 728, "NspRingSlot.data offset");
_Static_assert(sizeof(NspRingSlot) == 728u + NSP_RING_PAYLOAD, "NspRingSlot size");
_Static_assert(offsetof(NspRing, write_index) == 16, "NspRing.write_index offset");
_Static_assert(offsetof(NspRing, read_index) == 20, "NspRing.read_index offset");
_Static_assert(offsetof(NspRing, consumer_waiting) == 24, "NspRing.consumer_waiting offset");
_Static_assert(offsetof(NspRing, slots) == NSP_RING_HEADER_BYTES, "NspRing.slots offset");
