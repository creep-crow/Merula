// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
#pragma once

#include <algorithm>
#include <array>
#include <atomic>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <type_traits>

namespace nsp_joint {

constexpr unsigned HalfBlock = 240;
constexpr unsigned PlanarSlots = 512;
constexpr unsigned PlanarSlotMask = PlanarSlots - 1;
constexpr unsigned RingFrames = PlanarSlots * HalfBlock;

static_assert(PlanarSlots > 0 && (PlanarSlots & (PlanarSlots - 1)) == 0,
              "PlanarSlots must be a power of two");

inline constexpr uint64_t slotTag(unsigned epoch, uint64_t slotIndex) noexcept {
 return (uint64_t(epoch) << 48) | (slotIndex + 1);
}

inline constexpr uint64_t frameTag(unsigned epoch, uint64_t frame) noexcept {
 return (uint64_t(epoch) << 48) | (frame + 1);
}

struct alignas(64) RawPlanarSlot {
 std::atomic<uint64_t> stamp{0};
 int64_t submittedNs{0};
 alignas(32) float l[HalfBlock]{};
 alignas(32) float r[HalfBlock]{};
};

struct alignas(64) OutputPlanarSlot {
 std::atomic<uint64_t> stamp{0};
 int64_t readyNs{0};
 alignas(32) float pcm[12][HalfBlock]{};
};

// Worker-owned vocal separation storage accessed solely by the residual/FS worker
// thread (consumeVocal, publish, referenceFs). Kept out of RawPlanarSlot to reduce
// cross-thread cache traffic and keep the live ring footprint compact.
struct alignas(64) WorkerVocalSlot {
 alignas(32) float v[HalfBlock]{};
 alignas(32) float w[HalfBlock]{};
};

static_assert(alignof(RawPlanarSlot) == 64, "RawPlanarSlot must be cache-line aligned");
static_assert(alignof(OutputPlanarSlot) == 64, "OutputPlanarSlot must be cache-line aligned");
static_assert(alignof(WorkerVocalSlot) == 64, "WorkerVocalSlot must be cache-line aligned");
static_assert(std::is_same_v<decltype(RawPlanarSlot::l), float[HalfBlock]>,
              "RawPlanarSlot::l must be a plain float planar array");
static_assert(std::is_same_v<decltype(RawPlanarSlot::r), float[HalfBlock]>,
              "RawPlanarSlot::r must be a plain float planar array");
static_assert(std::is_same_v<decltype(OutputPlanarSlot::pcm), float[12][HalfBlock]>,
              "OutputPlanarSlot::pcm must be a plain float planar array");
static_assert(sizeof(RawPlanarSlot) * PlanarSlots + sizeof(OutputPlanarSlot) * PlanarSlots <=
                  8u * 1024u * 1024u,
              "Combined cross-thread planar ring memory must stay within 8 MiB");

inline bool rawBackpressureAllows(uint64_t frame, unsigned blockFrames, uint64_t consumed,
                                  uint64_t submittedEnd) noexcept {
 if (frame < consumed) return false;
 const uint64_t activeLen = submittedEnd > consumed ? submittedEnd - consumed : 0;
 if (activeLen > 0) {
  const uint64_t consumedSlotStart = (consumed / HalfBlock) * HalfBlock;
  if (frame < submittedEnd || frame + blockFrames > consumedSlotStart + RingFrames) {
   return false;
  }
 }
 return true;
}

inline void writeRawSlotAligned(std::array<RawPlanarSlot, PlanarSlots>& raw, uint64_t slotIdx,
                                unsigned epoch, int64_t submittedNs, const float* left,
                                const float* right) noexcept {
 auto& slot = raw[slotIdx & PlanarSlotMask];
 slot.stamp.store(0, std::memory_order_relaxed);
 std::atomic_thread_fence(std::memory_order_release);
 slot.submittedNs = submittedNs;
 std::memcpy(slot.l, left, HalfBlock * sizeof(float));
 std::memcpy(slot.r, right, HalfBlock * sizeof(float));
 slot.stamp.store(slotTag(epoch, slotIdx), std::memory_order_release);
}

inline bool publishOutputSlotAligned(const std::array<RawPlanarSlot, PlanarSlots>& raw,
                                     const std::array<WorkerVocalSlot, PlanarSlots>& vocal,
                                     std::array<OutputPlanarSlot, PlanarSlots>& result,
                                     uint64_t slotIdx, unsigned epoch, const float* decoded,
                                     unsigned decodedStride, unsigned decodedOffset,
                                     int64_t readyNs = 0) noexcept {
 const auto& rSlot = raw[slotIdx & PlanarSlotMask];
 if (rSlot.stamp.load(std::memory_order_acquire) != slotTag(epoch, slotIdx)) return false;
 const auto& vSlot = vocal[slotIdx & PlanarSlotMask];
 auto& oSlot = result[slotIdx & PlanarSlotMask];
 oSlot.stamp.store(0, std::memory_order_relaxed);
 std::atomic_thread_fence(std::memory_order_release);
 oSlot.readyNs = readyNs;
 const float* dec0 = decoded + decodedOffset;
 const float* dec1 = decoded + decodedStride + decodedOffset;
 for (unsigned i = 0; i < HalfBlock; i++) {
  oSlot.pcm[0][i] = dec0[i] + vSlot.v[i];
  oSlot.pcm[1][i] = dec1[i] + vSlot.w[i];
 }
 for (unsigned c = 2; c < 12; c++) {
  std::memcpy(oSlot.pcm[c], decoded + size_t(c) * decodedStride + decodedOffset,
              HalfBlock * sizeof(float));
 }
 oSlot.stamp.store(slotTag(epoch, slotIdx), std::memory_order_release);
 return true;
}

inline bool readOutputAligned(const std::array<OutputPlanarSlot, PlanarSlots>& result,
                              uint64_t source, unsigned blockFrames, unsigned sourceEpoch,
                              float* out) noexcept {
 for (unsigned off = 0; off < blockFrames; off += HalfBlock) {
  const uint64_t slotIdx = (source + off) / HalfBlock;
  const auto& slot = result[slotIdx & PlanarSlotMask];
  const uint64_t expected = slotTag(sourceEpoch, slotIdx);
  if (slot.stamp.load(std::memory_order_acquire) != expected) return false;
  for (unsigned c = 0; c < 12; c++) {
   std::memcpy(out + size_t(c) * blockFrames + off, slot.pcm[c], HalfBlock * sizeof(float));
  }
  std::atomic_thread_fence(std::memory_order_acquire);
  if (slot.stamp.load(std::memory_order_relaxed) != expected) return false;
 }
 return true;
}

inline bool readOutputRangeSlots(const std::array<OutputPlanarSlot, PlanarSlots>& result,
                                 uint64_t source, unsigned frames, unsigned sourceEpoch,
                                 float* out) noexcept {
 unsigned done = 0;
 while (done < frames) {
  const uint64_t cur = source + done;
  const uint64_t slotIdx = cur / HalfBlock;
  const unsigned slotOff = unsigned(cur % HalfBlock);
  const unsigned chunk = std::min(frames - done, HalfBlock - slotOff);
  const auto& slot = result[slotIdx & PlanarSlotMask];
  const uint64_t expected = slotTag(sourceEpoch, slotIdx);
  if (slot.stamp.load(std::memory_order_acquire) != expected) return false;
  for (unsigned c = 0; c < 12; c++) {
   std::memcpy(out + size_t(c) * frames + done, slot.pcm[c] + slotOff, chunk * sizeof(float));
  }
  std::atomic_thread_fence(std::memory_order_acquire);
  if (slot.stamp.load(std::memory_order_relaxed) != expected) return false;
  done += chunk;
 }
 return true;
}

inline bool readyOutputSlots(const std::array<OutputPlanarSlot, PlanarSlots>& result,
                             uint64_t source, unsigned frames, unsigned sourceEpoch) noexcept {
 const uint64_t firstSlot = source / HalfBlock;
 const uint64_t lastSlot = (source + frames - 1) / HalfBlock;
 // The residual worker publishes source slots in order. Check both ends
 // to reject a stale ticket whose beginning was already recycled.
 return result[lastSlot & PlanarSlotMask].stamp.load(std::memory_order_acquire) ==
            slotTag(sourceEpoch, lastSlot) &&
        result[firstSlot & PlanarSlotMask].stamp.load(std::memory_order_acquire) ==
            slotTag(sourceEpoch, firstSlot);
}

inline bool readRawSubmittedNs(const std::array<RawPlanarSlot, PlanarSlots>& raw, uint64_t source,
                               unsigned sourceEpoch, int64_t& submittedNsOut) noexcept {
 const uint64_t slotIdx = source / HalfBlock;
 const auto& slot = raw[slotIdx & PlanarSlotMask];
 const uint64_t expected = slotTag(sourceEpoch, slotIdx);
 if (slot.stamp.load(std::memory_order_acquire) != expected) return false;
 const int64_t ts = slot.submittedNs;
 std::atomic_thread_fence(std::memory_order_acquire);
 if (slot.stamp.load(std::memory_order_relaxed) != expected) return false;
 submittedNsOut = ts;
 return true;
}

}  // namespace nsp_joint
