// Modified by the Merula project, 2026-12-29. See MODIFICATIONS.md.
#pragma once
/* Compact little-endian binary packet header shared between Native-Capture.c
   and native-receiver over the unchanged NSP v1 shared-memory transport.
   Leading magic 0x4250534E ("NSPB") starts with 'N' (0x4E != '{'), allowing
   receivers to dispatch binary headers directly and fall back to legacy JSON
   when the first byte is '{'. */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define NSP_HEADER_MAGIC 0x4250534Eu /* "NSPB" little-endian */
#define NSP_HEADER_VERSION 1u
#define NSP_HEADER_FLAG_NON_UNIFORM 0x0001u
#define NSP_HEADER_MAX_OBJECTS 160u

typedef struct {
    uint32_t magic;
    uint16_t version;
    uint16_t flags;
    uint32_t count;
    uint32_t frames_uniform;
    uint64_t block;
    uint64_t sequence;
    uint64_t ordinal;
    uint64_t capture_qpc_ns;
    uint64_t copy_done_qpc_ns;
    uint64_t send_qpc_ns;
} NspPacketHeader;

_Static_assert(sizeof(NspPacketHeader) == 64, "NspPacketHeader must be 64 bytes");

/* Encodes a packet header into `out` (capacity `cap`).
   Returns encoded byte length on success, or 0 on invalid arguments/bounds. */
static inline uint32_t nsp_encode_packet_header(
    void *out,
    uint32_t cap,
    uint64_t block,
    uint64_t sequence,
    uint64_t ordinal,
    uint32_t count,
    const uint32_t *frames,
    uint64_t capture_qpc_ns,
    uint64_t copy_done_qpc_ns,
    uint64_t send_qpc_ns
) {
    if (!out || !frames || count == 0 || count > NSP_HEADER_MAX_OBJECTS) {
        return 0;
    }
    uint32_t uniform = frames[0];
    for (uint32_t i = 1; i < count; i++) {
        if (frames[i] != uniform) {
            uniform = 0;
            break;
        }
    }
    const uint32_t extra_bytes = uniform ? 0u : (count * (uint32_t)sizeof(uint32_t));
    const uint32_t total_bytes = (uint32_t)sizeof(NspPacketHeader) + extra_bytes;
    if (total_bytes > cap) {
        return 0;
    }
    NspPacketHeader hdr;
    hdr.magic = NSP_HEADER_MAGIC;
    hdr.version = NSP_HEADER_VERSION;
    hdr.flags = uniform ? 0u : (uint16_t)NSP_HEADER_FLAG_NON_UNIFORM;
    hdr.count = count;
    hdr.frames_uniform = uniform;
    hdr.block = block;
    hdr.sequence = sequence;
    hdr.ordinal = ordinal;
    hdr.capture_qpc_ns = capture_qpc_ns;
    hdr.copy_done_qpc_ns = copy_done_qpc_ns;
    hdr.send_qpc_ns = send_qpc_ns;
    memcpy(out, &hdr, sizeof(hdr));
    if (extra_bytes > 0) {
        memcpy((uint8_t *)out + sizeof(hdr), frames, extra_bytes);
    }
    return total_bytes;
}

/* Decodes a binary packet header when the NSPB magic is present.
   If `frames_out` is non-NULL and the packet is non-uniform, copies `count`
   frame counts into `frames_out` (must hold at least `frames_cap` entries).
   Returns 1 on valid binary header, 0 otherwise. */
static inline int nsp_decode_packet_header(
    const void *buf,
    uint32_t len,
    NspPacketHeader *hdr_out,
    uint32_t *frames_out,
    uint32_t frames_cap
) {
    if (!buf || !hdr_out || len < (uint32_t)sizeof(NspPacketHeader)) {
        return 0;
    }
    NspPacketHeader hdr;
    memcpy(&hdr, buf, sizeof(hdr));
    if (hdr.magic != NSP_HEADER_MAGIC || hdr.version != NSP_HEADER_VERSION) {
        return 0;
    }
    if ((hdr.flags & (uint16_t)~NSP_HEADER_FLAG_NON_UNIFORM) != 0) {
        return 0;
    }
    if (hdr.flags & NSP_HEADER_FLAG_NON_UNIFORM) {
        if (hdr.frames_uniform != 0 || hdr.count == 0 || hdr.count > NSP_HEADER_MAX_OBJECTS) {
            return 0;
        }
        uint32_t expected = (uint32_t)sizeof(NspPacketHeader) + hdr.count * (uint32_t)sizeof(uint32_t);
        if (len != expected) {
            return 0;
        }
        if (frames_out) {
            if (frames_cap < hdr.count) {
                return 0;
            }
            memcpy(frames_out, (const uint8_t *)buf + sizeof(hdr), hdr.count * sizeof(uint32_t));
        }
    } else {
        if (len != (uint32_t)sizeof(NspPacketHeader)) {
            return 0;
        }
    }
    *hdr_out = hdr;
    return 1;
}
