// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
#include "joint_planar_ring.h"

#include <atomic>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <memory>
#include <thread>
#include <type_traits>
#include <vector>

namespace {

using namespace nsp_joint;

#define CHECK(cond)                                                                              \
 do {                                                                                            \
  if (!(cond)) {                                                                                 \
   std::cerr << "FAIL [" << __FILE__ << ":" << __LINE__ << "]: " #cond "\n";                     \
   std::exit(1);                                                                                 \
  }                                                                                              \
 } while (0)

struct RingFixture {
 std::array<RawPlanarSlot, PlanarSlots> raw{};
 std::array<OutputPlanarSlot, PlanarSlots> result{};
 std::array<WorkerVocalSlot, PlanarSlots> vocal{};
};

float sampleVal(uint64_t frame, unsigned channel, unsigned epoch) {
 const uint64_t h = (frame * 1315423911ULL) ^ (uint64_t(channel + 1) * 2654435761ULL) ^
                    (uint64_t(epoch) * 40503ULL);
 return float(int32_t(h & 0xFFFFu) - 32768) * (1.0f / 32768.0f);
}

void testMemoryFootprintAndTypes() {
 constexpr size_t rawBytes = sizeof(RawPlanarSlot) * PlanarSlots;
 constexpr size_t outBytes = sizeof(OutputPlanarSlot) * PlanarSlots;
 constexpr size_t vocalBytes = sizeof(WorkerVocalSlot) * PlanarSlots;
 constexpr size_t crossThreadBytes = rawBytes + outBytes;
 constexpr size_t totalBytes = crossThreadBytes + vocalBytes;

 static_assert(alignof(RawPlanarSlot) == 64);
 static_assert(alignof(OutputPlanarSlot) == 64);
 static_assert(alignof(WorkerVocalSlot) == 64);
 static_assert(std::is_same_v<decltype(RawPlanarSlot::l), float[HalfBlock]>);
 static_assert(std::is_same_v<decltype(RawPlanarSlot::r), float[HalfBlock]>);
 static_assert(std::is_same_v<decltype(OutputPlanarSlot::pcm), float[12][HalfBlock]>);
 static_assert(std::is_same_v<decltype(WorkerVocalSlot::v), float[HalfBlock]>);
 static_assert(std::is_same_v<decltype(WorkerVocalSlot::w), float[HalfBlock]>);
 static_assert(!std::is_same_v<std::remove_extent_t<decltype(RawPlanarSlot::l)>, std::atomic<float>>);
 static_assert(
     !std::is_same_v<std::remove_all_extents_t<decltype(OutputPlanarSlot::pcm)>, std::atomic<float>>);
 static_assert(crossThreadBytes <= 8u * 1024u * 1024u);
 static_assert(totalBytes <= 7930000u);  // <= 7.5625 MiB

 CHECK(HalfBlock == 240);
 CHECK(PlanarSlots == 512);
 CHECK(RingFrames == 122880);
 CHECK(crossThreadBytes <= 8u * 1024u * 1024u);
 CHECK(totalBytes <= 7930000u);
 std::cout << "PASS testMemoryFootprintAndTypes (crossThread=" << crossThreadBytes
           << " B, totalWithVocal=" << totalBytes << " B)\n";
}

void testBackpressureAndWraparoundBoundaries() {
 // Exact 122,880-frame slot wraparound checks.
 CHECK(rawBackpressureAllows(0, 480, 0, 0));
 CHECK(rawBackpressureAllows(480, 480, 0, 480));
 CHECK(!rawBackpressureAllows(0, 480, 0, 480));    // overlap with active range
 CHECK(!rawBackpressureAllows(240, 480, 480, 960)); // frame < consumed

 // Up to RingFrames from consumedSlotStart is allowed.
 CHECK(rawBackpressureAllows(RingFrames - 480, 480, 0, RingFrames - 480));
 // Reaching RingFrames + 480 while consumed == 0 (slot 0 active) must be rejected.
 CHECK(!rawBackpressureAllows(RingFrames, 480, 0, RingFrames));

 // If consumed is mid-slot (frame 10, still in slot 0), writing at RingFrames would alias slot 0.
 CHECK(!rawBackpressureAllows(RingFrames, 480, 10, RingFrames));
 // Once consumed reaches 240 (slot 1), slot 0 is free -> writing 240 frames at RingFrames is ok.
 CHECK(rawBackpressureAllows(RingFrames, 240, 240, RingFrames));
 // Writing 480 frames at RingFrames would touch slot 1 (still active at consumed=240) -> reject.
 CHECK(!rawBackpressureAllows(RingFrames, 480, 240, RingFrames));
 // Once consumed reaches 480 (slot 2), writing 480 frames at RingFrames is allowed.
 CHECK(rawBackpressureAllows(RingFrames, 480, 480, RingFrames));

 // Non-240-divisible block continuation inside the same slot (B=120, B=128).
 CHECK(rawBackpressureAllows(120, 120, 0, 120));
 CHECK(rawBackpressureAllows(128, 128, 0, 128));
 std::cout << "PASS testBackpressureAndWraparoundBoundaries\n";
}

void testUnalignedSrcHopSlicingAndWraparound() {
 auto fx = std::make_unique<RingFixture>();
 constexpr unsigned epoch = 3;
 constexpr unsigned B = 480;
 constexpr unsigned totalBlocks = 600;  // 288,000 frames (> 2.3x wraparound of 122,880)
 constexpr unsigned totalFrames = totalBlocks * B;

 uint64_t submittedEnd = 0;
 uint64_t consumed = 0;
 uint64_t vocalCursor = 0;
 uint64_t publishCursor = 0;
 unsigned hopIndex = 0;

 std::vector<float> inBlock(2 * B);
 std::vector<float> outBlock(12 * B);
 std::vector<float> ul(256), ur(256);
 std::vector<float> resL(256), resR(256);
 std::vector<float> decoded(12 * HalfBlock);

 for (unsigned blk = 0; blk < totalBlocks; blk++) {
  const uint64_t frame = uint64_t(blk) * B;
  CHECK(rawBackpressureAllows(frame, B, consumed, submittedEnd));
  for (unsigned i = 0; i < B; i++) {
   inBlock[i] = sampleVal(frame + i, 0, epoch);
   inBlock[B + i] = sampleVal(frame + i, 1, epoch);
  }
  for (unsigned off = 0; off < B; off += HalfBlock) {
   writeRawSlotAligned(fx->raw, (frame + off) / HalfBlock, epoch, int64_t(frame + 1000),
                       inBlock.data() + off, inBlock.data() + B + off);
  }
  submittedEnd = frame + B;

  // Drain unaligned SRC hops alternating 139 and 140 frames.
  while (vocalCursor + 140 <= submittedEnd) {
   const unsigned hop = (hopIndex++ % 2 == 0) ? 139u : 140u;
   for (unsigned i = 0; i < hop; i++) {
    ul[i] = sampleVal(vocalCursor + i, 2, epoch) * 0.5f;
    ur[i] = sampleVal(vocalCursor + i, 3, epoch) * 0.5f;
   }
   unsigned done = 0;
   while (done < hop) {
    const uint64_t cur = vocalCursor + done;
    const uint64_t slotIdx = cur / HalfBlock;
    const unsigned slotOff = unsigned(cur % HalfBlock);
    const unsigned chunk = std::min(hop - done, HalfBlock - slotOff);
    const auto& rSlot = fx->raw[slotIdx & PlanarSlotMask];
    CHECK(rSlot.stamp.load(std::memory_order_acquire) == slotTag(epoch, slotIdx));
    auto& vSlot = fx->vocal[slotIdx & PlanarSlotMask];
    std::memcpy(vSlot.v + slotOff, ul.data() + done, chunk * sizeof(float));
    std::memcpy(vSlot.w + slotOff, ur.data() + done, chunk * sizeof(float));
    for (unsigned i = 0; i < chunk; i++) {
     resL[done + i] = rSlot.l[slotOff + i] - ul[done + i];
     resR[done + i] = rSlot.r[slotOff + i] - ur[done + i];
     // Verify bit-exact residual against source.
     CHECK(resL[done + i] == sampleVal(cur + i, 0, epoch) - ul[done + i]);
     CHECK(resR[done + i] == sampleVal(cur + i, 1, epoch) - ur[done + i]);
    }
    done += chunk;
   }
   vocalCursor += hop;
  }

  // Publish every completed 240-frame slot.
  while (publishCursor + HalfBlock <= vocalCursor) {
   const uint64_t slotIdx = publishCursor / HalfBlock;
   for (unsigned c = 0; c < 12; c++) {
    for (unsigned i = 0; i < HalfBlock; i++) {
     decoded[size_t(c) * HalfBlock + i] = sampleVal(publishCursor + i, c + 4, epoch) * 0.25f;
    }
   }
   CHECK(publishOutputSlotAligned(fx->raw, fx->vocal, fx->result, slotIdx, epoch, decoded.data(),
                                  HalfBlock, 0, int64_t(publishCursor + 2000)));
   publishCursor += HalfBlock;
   consumed = publishCursor;
  }

  // Read back every 480-frame block once published.
  if (blk >= 2) {
   const uint64_t readFrame = uint64_t(blk - 2) * B;
   if (readFrame + B <= publishCursor) {
    CHECK(readyOutputSlots(fx->result, readFrame, B, epoch));
    CHECK(readOutputAligned(fx->result, readFrame, B, epoch, outBlock.data()));
    for (unsigned i = 0; i < B; i++) {
     const uint64_t f = readFrame + i;
     const float exp0 = sampleVal(f, 4, epoch) * 0.25f + sampleVal(f, 2, epoch) * 0.5f;
     const float exp1 = sampleVal(f, 5, epoch) * 0.25f + sampleVal(f, 3, epoch) * 0.5f;
     CHECK(outBlock[i] == exp0);
     CHECK(outBlock[B + i] == exp1);
     for (unsigned c = 2; c < 12; c++) {
      CHECK(outBlock[size_t(c) * B + i] == sampleVal(f, c + 4, epoch) * 0.25f);
     }
    }
   }
  }
 }
 CHECK(totalFrames > 2 * RingFrames);
 std::cout << "PASS testUnalignedSrcHopSlicingAndWraparound (" << totalFrames << " frames, "
           << hopIndex << " hops)\n";
}

void testEpochResetAndStaleTickets() {
 auto fx = std::make_unique<RingFixture>();
 constexpr unsigned B = 480;
 std::vector<float> inL(HalfBlock, 0.25f), inR(HalfBlock, -0.25f);
 std::vector<float> decoded(12 * HalfBlock, 0.125f);
 std::vector<float> out(12 * B, 0.0f);

 // Publish block 0 (slots 0 and 1) under epoch 1.
 for (uint64_t s = 0; s < 2; s++) {
  writeRawSlotAligned(fx->raw, s, 1, 100, inL.data(), inR.data());
  CHECK(publishOutputSlotAligned(fx->raw, fx->vocal, fx->result, s, 1, decoded.data(), HalfBlock, 0));
 }
 CHECK(readyOutputSlots(fx->result, 0, B, 1));
 CHECK(!readyOutputSlots(fx->result, 0, B, 2));  // wrong epoch rejected
 CHECK(!readOutputAligned(fx->result, 0, B, 2, out.data()));

 // Now wrap around to slot 512 (aliases physical slot 0) under epoch 2, leaving physical slot 1
 // still stamped with epoch 1 slot 1.
 writeRawSlotAligned(fx->raw, PlanarSlots, 2, 200, inL.data(), inR.data());
 CHECK(publishOutputSlotAligned(fx->raw, fx->vocal, fx->result, PlanarSlots, 2, decoded.data(),
                                HalfBlock, 0));

 // Stale ticket for (frame 0, epoch 1) has its first slot recycled -> both ready & read must reject.
 CHECK(!readyOutputSlots(fx->result, 0, B, 1));
 CHECK(!readOutputAligned(fx->result, 0, B, 1, out.data()));

 // New ticket for (frame RingFrames, epoch 2) only has slot 512 published, not 513 -> must reject.
 CHECK(!readyOutputSlots(fx->result, RingFrames, B, 2));
 CHECK(!readOutputAligned(fx->result, RingFrames, B, 2, out.data()));

 // Publish slot 513 under epoch 2 -> now ready & read succeed.
 writeRawSlotAligned(fx->raw, PlanarSlots + 1, 2, 200, inL.data(), inR.data());
 CHECK(publishOutputSlotAligned(fx->raw, fx->vocal, fx->result, PlanarSlots + 1, 2, decoded.data(),
                                HalfBlock, 0));
 CHECK(readyOutputSlots(fx->result, RingFrames, B, 2));
 CHECK(readOutputAligned(fx->result, RingFrames, B, 2, out.data()));
 std::cout << "PASS testEpochResetAndStaleTickets\n";
}

void testNon240BlockSizesAndRangeReads() {
 auto fx = std::make_unique<RingFixture>();
 constexpr unsigned epoch = 1;
 std::vector<float> inL(HalfBlock), inR(HalfBlock), decoded(12 * HalfBlock);

 for (uint64_t s = 0; s < 8; s++) {
  for (unsigned i = 0; i < HalfBlock; i++) {
   const uint64_t f = s * HalfBlock + i;
   inL[i] = sampleVal(f, 0, epoch);
   inR[i] = sampleVal(f, 1, epoch);
   fx->vocal[s].v[i] = 0.0f;
   fx->vocal[s].w[i] = 0.0f;
   for (unsigned c = 0; c < 12; c++) {
    decoded[size_t(c) * HalfBlock + i] = sampleVal(f, c, epoch);
   }
  }
  writeRawSlotAligned(fx->raw, s, epoch, 500, inL.data(), inR.data());
  CHECK(publishOutputSlotAligned(fx->raw, fx->vocal, fx->result, s, epoch, decoded.data(),
                                 HalfBlock, 0));
 }

 for (unsigned blockSize : {120u, 128u, 240u, 480u}) {
  std::vector<float> out(12 * blockSize);
  for (uint64_t start = 0; start + blockSize <= 8 * HalfBlock; start += blockSize) {
   CHECK(readyOutputSlots(fx->result, start, blockSize, epoch));
   CHECK(readOutputRangeSlots(fx->result, start, blockSize, epoch, out.data()));
   for (unsigned c = 0; c < 12; c++) {
    for (unsigned i = 0; i < blockSize; i++) {
     CHECK(out[size_t(c) * blockSize + i] == sampleVal(start + i, c, epoch));
    }
   }
  }
 }
 std::cout << "PASS testNon240BlockSizesAndRangeReads\n";
}

void testSeqlockRaceAndConcurrentThroughput() {
 // Part A: Seqlock race test — writer rapidly overwrites physical slot 0/1 across epochs while
 // reader attempts to read slot 0/1; every successful read MUST be internally consistent (no torn
 // data from mixed epochs).
 {
  auto fx = std::make_unique<RingFixture>();
  std::atomic<bool> stop{false};
  std::atomic<uint64_t> rejected{0}, accepted{0};
  constexpr unsigned B = 480;

  std::thread writer([&] {
   std::vector<float> dec(12 * HalfBlock);
   for (unsigned ep = 1; ep <= 2000; ep++) {
    const float fillVal = float(ep);
    std::fill(dec.begin(), dec.end(), fillVal);
    for (uint64_t s = 0; s < 2; s++) {
     auto& oSlot = fx->result[s];
     oSlot.stamp.store(0, std::memory_order_relaxed);
     std::atomic_thread_fence(std::memory_order_release);
     for (unsigned c = 0; c < 12; c++) {
      std::fill_n(oSlot.pcm[c], HalfBlock, fillVal);
     }
     oSlot.stamp.store(slotTag(ep, s), std::memory_order_release);
    }
   }
   stop.store(true, std::memory_order_release);
  });

  std::thread reader([&] {
   std::vector<float> out(12 * B);
   while (!stop.load(std::memory_order_acquire)) {
    const uint64_t st = fx->result[0].stamp.load(std::memory_order_acquire);
    if (st == 0) {
     rejected.fetch_add(1, std::memory_order_relaxed);
     continue;
    }
    const unsigned ep = unsigned(st >> 48);
    if (readOutputAligned(fx->result, 0, B, ep, out.data())) {
     const float expected = float(ep);
     for (float v : out) {
      CHECK(v == expected);  // Never torn across epochs!
     }
     accepted.fetch_add(1, std::memory_order_relaxed);
    } else {
     rejected.fetch_add(1, std::memory_order_relaxed);
    }
   }
  });

  writer.join();
  reader.join();
  CHECK(rejected.load() > 0 || accepted.load() > 0);
  std::cout << "PASS testSeqlockRace (accepted=" << accepted.load()
            << ", rejected=" << rejected.load() << ")\n";
 }

 // Part B: Full cross-thread producer -> worker -> consumer bit-exact throughput over 10,000 blocks.
 {
  auto fx = std::make_unique<RingFixture>();
  constexpr unsigned B = 480;
  constexpr unsigned numBlocks = 10000;
  constexpr unsigned epoch = 7;

  std::atomic<uint64_t> rawSubmitted{0};
  std::atomic<uint64_t> rawConsumed{0};
  std::atomic<uint64_t> outPublished{0};

  std::thread worker([&] {
   std::vector<float> dec(12 * HalfBlock);
   uint64_t nextSlot = 0;
   const uint64_t totalSlots = uint64_t(numBlocks) * 2;
   while (nextSlot < totalSlots) {
    while (rawSubmitted.load(std::memory_order_acquire) < (nextSlot + 1) * HalfBlock) {
     std::this_thread::yield();
    }
    const auto& rSlot = fx->raw[nextSlot & PlanarSlotMask];
    CHECK(rSlot.stamp.load(std::memory_order_acquire) == slotTag(epoch, nextSlot));
    auto& vSlot = fx->vocal[nextSlot & PlanarSlotMask];
    for (unsigned i = 0; i < HalfBlock; i++) {
     vSlot.v[i] = rSlot.l[i] * 0.25f;
     vSlot.w[i] = rSlot.r[i] * 0.25f;
     dec[i] = rSlot.l[i] - vSlot.v[i];
     dec[HalfBlock + i] = rSlot.r[i] - vSlot.w[i];
     for (unsigned c = 2; c < 12; c++) {
      dec[size_t(c) * HalfBlock + i] = (rSlot.l[i] + rSlot.r[i]) * (0.05f * float(c));
     }
    }
    CHECK(publishOutputSlotAligned(fx->raw, fx->vocal, fx->result, nextSlot, epoch, dec.data(),
                                   HalfBlock, 0));
    nextSlot++;
    outPublished.store(nextSlot * HalfBlock, std::memory_order_release);
    rawConsumed.store(nextSlot * HalfBlock, std::memory_order_release);
   }
  });

  std::vector<float> in(2 * B), out(12 * B);
  uint64_t submittedEnd = 0;
  for (unsigned blk = 0; blk < numBlocks; blk++) {
   const uint64_t frame = uint64_t(blk) * B;
   while (!rawBackpressureAllows(frame, B, rawConsumed.load(std::memory_order_acquire),
                                 submittedEnd)) {
    std::this_thread::yield();
   }
   for (unsigned i = 0; i < B; i++) {
    in[i] = sampleVal(frame + i, 0, epoch);
    in[B + i] = sampleVal(frame + i, 1, epoch);
   }
   for (unsigned off = 0; off < B; off += HalfBlock) {
    writeRawSlotAligned(fx->raw, (frame + off) / HalfBlock, epoch, int64_t(blk), in.data() + off,
                        in.data() + B + off);
   }
   submittedEnd = frame + B;
   rawSubmitted.store(submittedEnd, std::memory_order_release);

   if (blk >= 2) {
    const uint64_t readFrame = uint64_t(blk - 2) * B;
    while (outPublished.load(std::memory_order_acquire) < readFrame + B) {
     std::this_thread::yield();
    }
    CHECK(readyOutputSlots(fx->result, readFrame, B, epoch));
    CHECK(readOutputAligned(fx->result, readFrame, B, epoch, out.data()));
    for (unsigned i = 0; i < B; i++) {
     const float l = sampleVal(readFrame + i, 0, epoch);
     const float r = sampleVal(readFrame + i, 1, epoch);
     CHECK(std::abs(out[i] - l) <= 1e-6f);
     CHECK(std::abs(out[B + i] - r) <= 1e-6f);
     for (unsigned c = 2; c < 12; c++) {
      CHECK(out[size_t(c) * B + i] == (l + r) * (0.05f * float(c)));
     }
    }
   }
  }
  worker.join();
  std::cout << "PASS testConcurrentThroughput (" << numBlocks << " blocks x 480 frames)\n";
 }
}

}  // namespace

int main() {
 testMemoryFootprintAndTypes();
 testBackpressureAndWraparoundBoundaries();
 testUnalignedSrcHopSlicingAndWraparound();
 testEpochResetAndStaleTickets();
 testNon240BlockSizesAndRangeReads();
 testSeqlockRaceAndConcurrentThroughput();
 std::cout << "ALL PLANAR RING TESTS PASSED\n";
 return 0;
}
