// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Versioned, bounded native PCM transport. One producer, one consumer.
#pragma once
#include <windows.h>
#include <stdint.h>
#include "../browser-identity/registry.h"
constexpr uint32_t PCM_MAGIC=0x314d4350,PCM_RING_VERSION=3,PCM_SLOTS=16,PCM_MAX_CHANNELS=16,PCM_BED_MAX_CHANNELS=12,PCM_MAX_FRAMES=4096,PCM_SUPPORTED_SPEAKER_MASK=0x3ffffu;
struct PcmDescriptor {
 uint32_t size,sourcePid,hostPid,generation,sampleRate,channels,channelMask,frames;
 uint64_t streamId,firstSourceFrame,observedQpcNs,copyDoneQpcNs,windowsReadFrame;
 uint32_t flags,reserved; // bit0: copied while still unconsumed; no presentation timestamp claimed.
 BrowserIdentityTag browser; // flags bit1: fresh, structurally verified browser identity.
};
struct PcmSlot {volatile LONG ready;PcmDescriptor descriptor;float pcm[PCM_MAX_FRAMES*PCM_MAX_CHANNELS];};
struct PcmRing {uint32_t magic,version,slots,slotBytes;PcmSlot blocks[PCM_SLOTS];};
inline uint64_t pcm_qpc_frequency(){static const uint64_t freq=[]()->uint64_t{LARGE_INTEGER h{};QueryPerformanceFrequency(&h);return h.QuadPart>0?static_cast<uint64_t>(h.QuadPart):1ULL;}();return freq;}
static inline uint64_t pcm_qpc_ns(){LARGE_INTEGER q{};QueryPerformanceCounter(&q);const uint64_t count=static_cast<uint64_t>(q.QuadPart),freq=pcm_qpc_frequency();return count/freq*1000000000ULL+count%freq*1000000000ULL/freq;}
