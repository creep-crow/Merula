// Modified by the Merula project, 2026-12-29. See MODIFICATIONS.md.
#include "pcm_ingress.cpp"
#include <algorithm>
#include <cassert>
#include <cmath>
#include <limits>
#include <optional>
#include <vector>
static std::vector<unsigned char> last;static uint64_t calls=0;
static int accept(void*,uint64_t seq,uint32_t channels,const unsigned char*data,size_t bytes){assert(seq==calls++);assert(channels==2);last.assign(data,data+bytes);return 0;}

struct Output {
 HANDLE ready = CreateEventW(nullptr, TRUE, FALSE, nullptr);
 std::atomic<uint32_t> calls{0};
 float expected;
 uint32_t channels;
 Output(float value, uint32_t count) : expected(value), channels(count) { assert(ready); }
 ~Output() { CloseHandle(ready); }
};

static int accept_source(void* context, uint64_t seq, uint32_t channels, const unsigned char* data, size_t bytes) {
 auto& output = *static_cast<Output*>(context);
 assert(seq == output.calls.load());
 assert(channels == output.channels && bytes == channels * (32 + 480 * sizeof(float)));
 for (uint32_t sample = 0; sample < 480; ++sample) {
  float left, right;
  memcpy(&left, data + channels * 32 + sample * sizeof(float), sizeof(float));
  memcpy(&right, data + channels * 32 + (480 + sample) * sizeof(float), sizeof(float));
  assert(left == output.expected && right == -output.expected);
 }
 ++output.calls;
 SetEvent(output.ready);
 return 0;
}

static int accept_source_leased(void* context, uint64_t seq, uint32_t channels, const unsigned char* data,
                                size_t bytes, uint64_t captureNs, uint64_t lease) {
 assert(captureNs == 0 && lease == 1);
 return accept_source(context, seq, channels, data, bytes);
}

struct Source {
 wchar_t mappingName[80]{}, eventName[80]{};
 HANDLE mapping, event;
 PcmRing* ring;
 Output output;
 float input;
 void* ingress;

 Source(uint32_t lane, float value, bool preserve = false, bool leased = false,
        std::optional<float> gain = std::nullopt, bool padded = false)
     : output(value * gain.value_or(1.0f), padded ? 8u : 2u), input(value) {
  swprintf(mappingName, 80, L"Local\\Merula-ingress-test-%lu-%u", GetCurrentProcessId(), lane);
  swprintf(eventName, 80, L"%ls-ready", mappingName);
  mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, sizeof(PcmRing), mappingName);
  event = CreateEventW(nullptr, FALSE, FALSE, eventName);
  assert(mapping && event);
  ring = static_cast<PcmRing*>(MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, sizeof(PcmRing)));
  assert(ring);
  ring->magic = PCM_MAGIC;
  ring->version = PCM_RING_VERSION;
  ring->slots = PCM_SLOTS;
  ring->slotBytes = sizeof(PcmSlot);
  if (gain) {
   // A hot producer can have a complete packet queued before open returns.
   publish(0, 0, 480);
   ingress = nsp_pcm_ingress_open_v2(mappingName, eventName, &output, leased ? nullptr : accept_source,
                                     leased ? accept_source_leased : nullptr, preserve, *gain, padded);
  } else if (leased) {
   ingress = (preserve ? nsp_pcm_ingress_open_binaural_leased : nsp_pcm_ingress_open_leased)(
       mappingName, eventName, &output, accept_source_leased);
  } else {
   ingress = (preserve ? nsp_pcm_ingress_open_binaural : nsp_pcm_ingress_open)(
       mappingName, eventName, &output, accept_source);
  }
  assert(ingress);
  assert(static_cast<PcmIngress*>(ingress)->preserveBed == preserve);
  assert(static_cast<PcmIngress*>(ingress)->allowPaddedStereo == padded);
 }

 void publish(uint32_t index, uint64_t firstFrame, uint32_t frames) {
  auto& slot = ring->blocks[index];
  assert(InterlockedCompareExchange(&slot.ready, 0, 0) == 0);
  const uint32_t count = output.channels;
  slot.descriptor = {sizeof(PcmDescriptor), 123, 456, 1, 48000, count, count == 8 ? 0x63fu : 3u,
                     frames, 99, firstFrame, 0, 0, 0, 0, 0, {}};
  for (uint32_t sample = 0; sample < frames; ++sample) {
   slot.pcm[sample * count] = input;
   slot.pcm[sample * count + 1] = -input;
   for (uint32_t c = 2; c < count; ++c) slot.pcm[sample * count + c] = 0.0f;
  }
  InterlockedExchange(&slot.ready, 1);
  assert(SetEvent(event));
 }

 ~Source() {
  nsp_pcm_ingress_close(ingress);
  UnmapViewOfFile(ring);
  CloseHandle(event);
  CloseHandle(mapping);
 }
};

static void test_independent_rings() {
 Source first(8, 0.125f);
 Source second(9, 0.5f);
 first.publish(0, 0, 300);
 second.publish(0, 0, 480);
 assert(WaitForSingleObject(second.output.ready, 5000) == WAIT_OBJECT_0);
 assert(first.output.calls == 0);
 first.publish(1, 300, 180);
 assert(WaitForSingleObject(first.output.ready, 5000) == WAIT_OBJECT_0);
 assert(first.output.calls == 1 && second.output.calls == 1);
 Source native(10, 0.25f, true), leased(11, 0.375f, true, true), ordinaryLeased(12, 0.5f, false, true);
 native.publish(0, 0, 480);
 leased.publish(0, 0, 480);
 ordinaryLeased.publish(0, 0, 480);
 assert(WaitForSingleObject(native.output.ready, 5000) == WAIT_OBJECT_0);
 assert(WaitForSingleObject(leased.output.ready, 5000) == WAIT_OBJECT_0);
 assert(WaitForSingleObject(ordinaryLeased.output.ready, 5000) == WAIT_OBJECT_0);
}

static void test_stereo_gain_open() {
 for (uint32_t mode = 0; mode < 8; ++mode) {
  Source source(20 + mode, 0.625f, mode & 1, mode & 2, mode == 0 ? 0.001f : 0.25f, mode & 4);
  assert(WaitForSingleObject(source.output.ready, 5000) == WAIT_OBJECT_0);
  assert(source.output.calls == 1);
 }
 assert(nsp_pcm_ingress_set_stereo_gain(nullptr, 1.0f) == -1);
 Source source(28, 0.5f, false, false, 1.0f);
 assert(WaitForSingleObject(source.output.ready, 5000) == WAIT_OBJECT_0);
 auto invalid = [&](Submit submit, SubmitLeased leased, uint32_t preserve, float gain, uint32_t padded = 0) {
  assert(!nsp_pcm_ingress_open_v2(source.mappingName, source.eventName, &source.output,
                                  submit, leased, preserve, gain, padded));
 };
 invalid(nullptr, nullptr, 0, 1.0f);
 invalid(accept_source, accept_source_leased, 0, 1.0f);
 invalid(accept_source, nullptr, 2, 1.0f);
 invalid(accept_source, nullptr, 0, 1.0f, 2);
 for (float gain : {-1.0f, 0.0f, std::nextafter(0.001f, 0.0f), std::nextafter(1.0f, 2.0f),
                    std::numeric_limits<float>::quiet_NaN(), std::numeric_limits<float>::infinity(),
                    -std::numeric_limits<float>::infinity()}) {
  invalid(accept_source, nullptr, 0, gain);
  assert(nsp_pcm_ingress_set_stereo_gain(source.ingress, gain) == -1);
 }
 assert(ResetEvent(source.output.ready));
 source.publish(1, 480, 480);
 assert(WaitForSingleObject(source.output.ready, 5000) == WAIT_OBJECT_0);
 assert(source.output.calls == 2);
}

static int accept_lease(void* context, uint64_t seq, uint32_t, const unsigned char*, size_t,
                        uint64_t captureNs, uint64_t lease) {
 auto& leases = *static_cast<std::vector<uint64_t>*>(context);
 assert(captureNs == 0 && seq == leases.size());
 leases.push_back(lease);
 return 0;
}

static void test_source_leases() {
 PcmIngress ingress;
 std::vector<uint64_t> leases;
 ingress.pipeline = &leases;
 ingress.submitLeased = accept_lease;
 std::array<float, 480 * 2> samples{};
 PcmDescriptor descriptor{sizeof(PcmDescriptor), 1, 2, 1, 48000, 2, 3, 480, 3, 0, 0, 0, 0, 0, 0, {}};
 assert(ingress.consume(descriptor, samples.data()));
 descriptor.firstSourceFrame = 960;
 assert(ingress.consume(descriptor, samples.data()));
 descriptor.generation++;
 descriptor.firstSourceFrame = 0;
 assert(ingress.consume(descriptor, samples.data()));
 descriptor.firstSourceFrame = 480;
 assert(ingress.consume(descriptor, samples.data()));
 assert((leases == std::vector<uint64_t>{
     1,
     1 | PcmIngress::kSourceLeaseDiscontinuity,
     2 | PcmIngress::kSourceLeaseDiscontinuity,
     2,
 }));
}

struct CapturedPackets {
 std::vector<uint64_t> seqs;
 std::vector<uint64_t> leases;
 std::vector<uint32_t> channelCounts;
 std::vector<std::vector<uint32_t>> bedTypes;
 std::vector<std::vector<std::vector<float>>> channels;
};

static int capture_packet(void* context, uint64_t seq, uint32_t chCount, const unsigned char* data, size_t bytes,
                          uint64_t, uint64_t lease) {
 auto& out = *static_cast<CapturedPackets*>(context);
 assert(bytes == chCount * (32 + 480 * sizeof(float)));
 out.seqs.push_back(seq);
 out.leases.push_back(lease);
 out.channelCounts.push_back(chCount);
 std::vector<uint32_t> types(chCount);
 std::vector<std::vector<float>> planar(chCount, std::vector<float>(480));
 for (uint32_t c = 0; c < chCount; ++c) {
  uint32_t frames = 0;
  memcpy(&frames, data + c * 32 + 4, 4);
  assert(frames == 480);
  memcpy(&types[c], data + c * 32 + 8, 4);
  memcpy(planar[c].data(), data + chCount * 32 + c * 480 * sizeof(float), 480 * sizeof(float));
 }
 out.bedTypes.push_back(std::move(types));
 out.channels.push_back(std::move(planar));
 return 0;
}

static void expect_stereo_mode(PcmIngress& ingress, const char* mode) {
 char stats[1024]{}, field[64]{};
 nsp_pcm_ingress_stats(&ingress, stats, sizeof(stats));
 snprintf(field, sizeof(field), "\"stereoMode\":\"%s\"", mode);
 assert(strstr(stats, field) && stats[strlen(stats) - 1] == '}');
}

// Compare to a unity pass through the same route, including the sinc startup
// transient. The envelope runs on output samples, independent of capture rate.
static void test_stereo_gain_ramp_and_bypass() {
 for (bool preserve : {false, true}) {
  for (uint32_t rate : {44100u, 48000u, 96000u}) {
   // BC alone and BL/BR/BC both fold to two outputs in the speaker route.
   struct Case { uint32_t mask; bool allowPadded; bool eligible; };
   for (auto [mask, allowPadded, eligible] : {
      Case{0x3, false, true}, Case{0x3, true, true}, Case{0x4, true, false}, Case{0x30, true, false},
      Case{0x100, true, false}, Case{0x130, true, false}, Case{0x3f, false, false}, Case{0x63f, false, false},
      Case{0x3f, true, true}, Case{0x60f, true, true}, Case{0x63f, true, true}, Case{0xff, true, preserve},
      Case{0x2d63f, true, false}, Case{0x3f6ff, true, false}}) {
    PcmIngress reference, controlled;
    CapturedPackets unity, result;
    reference.pipeline = &unity;
    controlled.pipeline = &result;
    reference.submitLeased = controlled.submitLeased = capture_packet;
    reference.preserveBed = controlled.preserveBed = preserve;
    controlled.allowPaddedStereo = allowPadded;
    expect_stereo_mode(controlled, "unknown");
    const uint32_t channels = __builtin_popcount(mask);
    const uint32_t frames = rate / 100;
    std::vector<float> pcm(frames * channels);
    for (uint32_t f = 0; f < frames; ++f) {
     for (uint32_t c = 0; c < channels; ++c) {
      pcm[f * channels + c] = c >= 2 ? (f % 2 ? -0.0f : 0.0f)
                                      : (c % 2 ? -1.0f : 1.0f) * (0.25f + ((f + c) % 17) / 64.0f);
     }
    }
    pcm[0] = -0.0f;
    size_t rise = 0, reverse = 0;
    for (uint32_t block = 0; block < 6; ++block) {
     const size_t produced = result.channels.size() * 480 + controlled.fill;
     if (block == 1) rise = produced;
     if (block == 2) reverse = produced;
     // Repeated targets must not restart a ramp. Invalid edits keep the last target.
     const float gain = block == 0 ? 0.001f : block == 1 ? 1.0f : 0.25f;
     assert(nsp_pcm_ingress_set_stereo_gain(&controlled, gain) == 0);
     assert(nsp_pcm_ingress_set_stereo_gain(&controlled, 1.01f) == -1);
     PcmDescriptor d{sizeof(PcmDescriptor), 1, 2, 1, rate, channels, mask, frames, 99, block * frames, 0, 0, 0, 0, 0, {}};
     assert(reference.consume(d, pcm.data()));
     assert(controlled.consume(d, pcm.data()));
     expect_stereo_mode(controlled, mask == 3 ? "direct" : eligible ? "padded" : "other");
    }
    assert(result.channels.size() >= 5 && rise > 0 && reverse > rise && reverse - rise < 720);
    assert(unity.seqs == result.seqs && unity.leases == result.leases && unity.bedTypes == result.bedTypes);
    assert(unity.channelCounts == result.channelCounts);
    const double peak = 0.001f + (1.0 - 0.001f) * (reverse - rise) / 720.0;
    for (size_t b = 0; b < result.channels.size(); ++b) {
     for (size_t c = 0; c < result.channels[b].size(); ++c) {
      const auto& original = unity.channels[b][c];
      const auto& actual = result.channels[b][c];
      if (!eligible || c >= 2) {
       assert(memcmp(original.data(), actual.data(), 480 * sizeof(float)) == 0);
       continue;
      }
      for (size_t f = 0; f < 480; ++f) {
       const size_t index = b * 480 + f;
       if (index < rise) {
        assert(actual[f] == original[f] * 0.001f);
       } else if (index + 1 >= reverse + 720) {
        assert(actual[f] == original[f] * 0.25f);
       } else {
        const double level = index < reverse
         ? 0.001f + (1.0 - 0.001f) * (index + 1 - rise) / 720.0
         : peak + (0.25 - peak) * (index + 1 - reverse) / 720.0;
        assert(std::abs(actual[f] - original[f] * level) <= 2e-7);
       }
      }
     }
    }
   }
  }
 }
}

static void test_padded_surround_latch() {
 // The last sample of the last raw channel must veto the entire packet,
 // even for subnormals or values sanitization would turn into silence.
 for (float marker : {std::numeric_limits<float>::denorm_min(), -std::numeric_limits<float>::denorm_min(),
                      std::numeric_limits<float>::quiet_NaN(), std::numeric_limits<float>::infinity(),
                      -std::numeric_limits<float>::infinity(), 0.5f}) {
  PcmIngress ingress;
  CapturedPackets packets;
  ingress.pipeline = &packets;
  ingress.submitLeased = capture_packet;
  ingress.allowPaddedStereo = true;
  assert(nsp_pcm_ingress_set_stereo_gain(&ingress, 0.25f) == 0);
  PcmDescriptor d{sizeof(PcmDescriptor), 1, 2, 1, 48000, 8, 0x63f, 480, 99, 0, 0, 0, 0, 0, 0, {}};
  std::vector<float> pcm(480 * 8);
  for (uint32_t f = 0; f < 480; ++f) {
   pcm[f * 8] = 0.5f;
   pcm[f * 8 + 1] = -0.75f;
  }
  auto push = [&](bool padded) {
   assert(ingress.consume(d, pcm.data()));
   expect_stereo_mode(ingress, padded ? "padded" : "other");
   const auto& packet = packets.channels.back();
   for (uint32_t f = 0; f < 480; ++f) {
    for (uint32_t c = 0; c < 8; ++c) {
     float expected = pcm[f * 8 + c];
     if (!std::isfinite(expected)) expected = 0.0f;
     if (padded && c < 2) expected *= 0.25f;
     assert(memcmp(&packet[c][f], &expected, sizeof(float)) == 0);
    }
   }
   d.firstSourceFrame += d.frames;
  };
  pcm.back() = marker;
  push(false);
  pcm.back() = 0.0f;
  push(false);
  d.firstSourceFrame += 2000;
  push(false); // Neither a gap nor a sample rate change unlocks detection.
  d.sampleRate = 96000;
  assert(ingress.consume(d, pcm.data()));
  expect_stereo_mode(ingress, "other");
  d.sampleRate = 48000;
  push(false);
  ++d.generation;
  push(true);
  ++d.generation;
  pcm[2] = marker;
  push(false);
  ++d.streamId;
  pcm[2] = 0.0f;
  push(true);
 }
}

static void test_padded_release() {
 // The first nonzero surround channel ends the padded mode. The already
 // attenuated fronts return to unity while all surround samples pass intact.
 for (uint32_t channel = 2; channel < 8; ++channel) {
  PcmIngress ingress;
  CapturedPackets packets;
  ingress.pipeline = &packets;
  ingress.submitLeased = capture_packet;
  ingress.allowPaddedStereo = true;
  PcmDescriptor d{sizeof(PcmDescriptor), 1, 2, 1, 48000, 8, 0x63f, 480, 99, 0, 0, 0, 0, 0, 0, {}};
  std::vector<float> pcm(480 * 8);
  for (uint32_t f = 0; f < 480; ++f) {
   pcm[f * 8] = 0.5f;
   pcm[f * 8 + 1] = -0.75f;
  }
  for (uint32_t b = 0; b < 4; ++b) {
   pcm[479 * 8 + channel] = b == 1 ? 0.3125f : 0.0f;
   assert(nsp_pcm_ingress_set_stereo_gain(&ingress, b ? 0.001f : 0.25f) == 0);
   assert(ingress.consume(d, pcm.data()));
   expect_stereo_mode(ingress, b ? "other" : "padded");
   d.firstSourceFrame += d.frames;
   for (uint32_t f = 0; f < 480; ++f) {
    const double gain = b ? 0.25 + 0.75 * std::min(1.0, ((b - 1) * 480 + f + 1) / 720.0) : 0.25;
    for (uint32_t c = 0; c < 8; ++c) {
     const float actual = packets.channels[b][c][f], original = pcm[8 * f + c];
     if (c >= 2 || gain == 1.0) assert(memcmp(&actual, &original, sizeof(float)) == 0);
     else assert(std::abs(actual - original * gain) <= 1e-7);
    }
   }
  }
  assert(ingress.gaps == 0 && ingress.lease == 1);
 }
}

static void test_stereo_gain_source_changes() {
 PcmIngress ingress;
 CapturedPackets packets;
 ingress.pipeline = &packets;
 ingress.submitLeased = capture_packet;
 PcmDescriptor d{sizeof(PcmDescriptor), 1, 2, 1, 48000, 2, 3, 480, 99, 0, 0, 0, 0, 0, 0, {}};
 auto push = [&](uint32_t frames, float gain, float expected) {
  const auto before = packets.channels.size();
  d.frames = frames;
  std::vector<float> pcm(frames * d.channels, 0.5f);
  assert(nsp_pcm_ingress_set_stereo_gain(&ingress, gain) == 0);
  assert(ingress.consume(d, pcm.data()));
  d.firstSourceFrame += frames;
  if (frames < 480) {
   assert(packets.channels.size() == before);
   return;
  }
  assert(packets.channels.size() == before + 1);
  for (const auto& channel : packets.channels.back()) {
   for (float sample : channel) assert(sample == expected);
  }
 };
 push(480, 1.0f, 0.5f);
 push(123, 0.5f, 0.0f);
 ++d.generation;
 push(480, 0.5f, 0.25f);
 push(100, 1.0f, 0.0f);
 ++d.streamId;
 push(480, 1.0f, 0.5f);
 push(50, 0.125f, 0.0f);
 d.channels = 6;
 d.channelMask = 0x3fu;
 push(480, 0.125f, 0.5f);
 d.channels = 2;
 d.channelMask = 3;
 push(480, 0.25f, 0.125f);
 assert(ingress.gaps == 4 && ingress.lease == 5);
}

static double goertzel_power(const std::vector<float>& samples, double freqHz, double sampleRate) {
 const size_t n = samples.size();
 constexpr double kTwoPi = 6.283185307179586476925286766559;
 const double omega = kTwoPi * freqHz / sampleRate;
 const double coeff = 2.0 * std::cos(omega);
 double s0 = 0.0, s1 = 0.0, s2 = 0.0;
 for (size_t i = 0; i < n; ++i) {
  // Hann window suppresses spectral leakage well below -60 dB.
  const double w = 0.5 * (1.0 - std::cos(kTwoPi * static_cast<double>(i) / static_cast<double>(n - 1)));
  s0 = samples[i] * w + coeff * s1 - s2;
  s2 = s1;
  s1 = s0;
 }
 const double power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
 return power > 0.0 ? power : 1e-30;
}

static void test_layout_beacons() {
 static constexpr std::array<uint32_t, 12> kCroksorBedTypes = {
  2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096
 };
 auto is_croksor_bed = [&](uint32_t t) {
  for (uint32_t b : kCroksorBedTypes) if (b == t) return true;
  return false;
 };
 struct LayoutCase {
  const char* name;
  uint32_t mask;
  uint32_t inChannels;
  std::vector<uint32_t> expectedBeds;
  bool folded;
  // For each input channel c, expected output channel indices receiving beacon c.
  std::vector<std::vector<uint32_t>> expectedTargets;
 };
 const std::vector<uint32_t> kCore714Beds = {2, 4, 8, 16, 128, 256, 32, 64, 512, 1024, 2048, 4096};
 const std::vector<LayoutCase> layouts = {
  {"mono", 0x4u, 1, {8}, false, {{0}}},
  {"stereo", 0x3u, 2, {2, 4}, false, {{0}, {1}}},
  {"5.1", 0x3fu, 6, {2, 4, 8, 16, 128, 256}, false, {{0}, {1}, {2}, {3}, {4}, {5}}},
  {"7.1.4", 0x2d63fu, 12, kCore714Beds, false, {{0}, {1}, {2}, {3}, {4}, {5}, {6}, {7}, {8}, {9}, {10}, {11}}},
  // 9.1.6-14ch (0x2d6ff): FLC (in 6) -> FL (0) + C (2), FRC (in 7) -> FR (1) + C (2).
  {"9.1.6-14ch", 0x2d6ffu, 14, kCore714Beds, true,
   {{0}, {1}, {2}, {3}, {4}, {5}, {0, 2}, {1, 2}, {6}, {7}, {8}, {9}, {10}, {11}}},
  // 9.1.6-16ch (0x3f6ff): FLC -> FL+C, FRC -> FR+C, TFC (in 11) -> TFL (8) + TFR (9), TBC (in 14) -> TBL (10) + TBR (11).
  {"9.1.6-16ch", 0x3f6ffu, 16, kCore714Beds, true,
   {{0}, {1}, {2}, {3}, {4}, {5}, {0, 2}, {1, 2}, {6}, {7}, {8}, {8, 9}, {9}, {10}, {10, 11}, {11}}},
 };
 static constexpr double kPrimes[16] = {
  311.0, 419.0, 521.0, 631.0, 733.0, 839.0, 941.0, 1049.0,
  1151.0, 1259.0, 1361.0, 1471.0, 1579.0, 1693.0, 1789.0, 1901.0
 };
 constexpr double kTwoPi = 6.283185307179586476925286766559;
 for (const auto& layout : layouts) {
  const uint32_t inCh = layout.inChannels;
  const uint32_t outCh = static_cast<uint32_t>(layout.expectedBeds.size());
  assert(static_cast<uint32_t>(__builtin_popcount(layout.mask)) == inCh);
  assert(outCh <= PCM_BED_MAX_CHANNELS);
  PcmIngress ingress;
  CapturedPackets captured;
  ingress.pipeline = &captured;
  ingress.submitLeased = capture_packet;
  constexpr uint32_t totalBlocks = 10;
  constexpr uint32_t blockFrames = 480;
  std::vector<float> interleaved(blockFrames * inCh);
  for (uint32_t b = 0; b < totalBlocks; ++b) {
   for (uint32_t f = 0; f < blockFrames; ++f) {
    const double t = static_cast<double>(b * blockFrames + f) / 48000.0;
    for (uint32_t c = 0; c < inCh; ++c) {
     interleaved[f * inCh + c] = static_cast<float>(0.5 * std::sin(kTwoPi * kPrimes[c] * t));
    }
   }
   PcmDescriptor d{sizeof(PcmDescriptor), 10, 20, 1, 48000, inCh, layout.mask, blockFrames, 0x100, b * blockFrames, 0, 0, 0, 0, 0, {}};
   assert(ingress.consume(d, interleaved.data()));
  }
  assert(captured.seqs.size() == totalBlocks);
  assert(ingress.gaps.load() == 0 && ingress.unsupported.load() == 0 && ingress.error.load() == 0);
  assert(ingress.downmixedBlocks.load() == (layout.folded ? totalBlocks : 0));
  for (uint32_t b = 0; b < totalBlocks; ++b) {
   assert(captured.seqs[b] == b);
   assert(captured.channelCounts[b] == outCh);
   assert(captured.bedTypes[b] == layout.expectedBeds);
   for (uint32_t t : captured.bedTypes[b]) assert(is_croksor_bed(t));
  }
  std::vector<std::vector<float>> concat(outCh);
  for (uint32_t b = 0; b < totalBlocks; ++b) {
   for (uint32_t c = 0; c < outCh; ++c) {
    concat[c].insert(concat[c].end(), captured.channels[b][c].begin(), captured.channels[b][c].end());
   }
  }
  for (uint32_t inIdx = 0; inIdx < inCh; ++inIdx) {
   const auto& targets = layout.expectedTargets[inIdx];
   for (uint32_t outIdx = 0; outIdx < outCh; ++outIdx) {
    const bool isTarget = std::find(targets.begin(), targets.end(), outIdx) != targets.end();
    const double power = goertzel_power(concat[outIdx], kPrimes[inIdx], 48000.0);
    if (isTarget) {
     assert(power > 1.0);
    } else {
     // Compare bleed against the target channel's power for this beacon.
     const double refPower = goertzel_power(concat[targets[0]], kPrimes[inIdx], 48000.0);
     const double sepDb = 10.0 * std::log10(refPower / power);
     assert(sepDb >= 60.0);
    }
   }
  }
 }

 // Verify 14ch -> 16ch -> unknown mask (0x40000) -> 48kHz stereo -> 44.1kHz 16ch continuity.
 {
  PcmIngress ingress;
  CapturedPackets captured;
  ingress.pipeline = &captured;
  ingress.submitLeased = capture_packet;
  std::vector<float> buf14(480 * 14, 0.125f);
  std::vector<float> buf16(480 * 16, 0.25f);
  std::vector<float> bufUnknown(480, 0.5f);
  std::vector<float> bufStereo(480 * 2, 0.5f);
  PcmDescriptor d14{sizeof(PcmDescriptor), 1, 2, 1, 48000, 14, 0x2d6ffu, 480, 1, 0, 0, 0, 0, 0, 0, {}};
  assert(ingress.consume(d14, buf14.data()));
  PcmDescriptor d16{sizeof(PcmDescriptor), 1, 2, 2, 48000, 16, 0x3f6ffu, 480, 1, 0, 0, 0, 0, 0, 0, {}};
  assert(ingress.consume(d16, buf16.data()));
  PcmDescriptor dBad{sizeof(PcmDescriptor), 1, 2, 3, 48000, 1, 0x40000u, 480, 1, 0, 0, 0, 0, 0, 0, {}};
  assert(ingress.consume(dBad, bufUnknown.data()));
  assert(ingress.unsupported.load() == 1);
  PcmDescriptor dStereo{sizeof(PcmDescriptor), 1, 2, 4, 48000, 2, 0x3u, 480, 1, 0, 0, 0, 0, 0, 0, {}};
  assert(ingress.consume(dStereo, bufStereo.data()));
  assert(ingress.error.load() == 0);
  assert(captured.seqs.size() == 3);
  assert(captured.channelCounts[0] == 12 && captured.channelCounts[1] == 12 && captured.channelCounts[2] == 2);
  assert(captured.bedTypes[0] == kCore714Beds && captured.bedTypes[1] == kCore714Beds);
  assert((captured.bedTypes[2] == std::vector<uint32_t>{2, 4}));
  assert(ingress.downmixedBlocks.load() == 2);
  char statsJson[1024]{};
  nsp_pcm_ingress_stats(&ingress, statsJson, sizeof(statsJson));
  assert(strstr(statsJson, "\"downmixedBlocks\":2") != nullptr);
  assert(strstr(statsJson, "\"unsupported\":1") != nullptr);
 }
}

static void test_preserved_pcm_positions() {
 // WAVE order differs from the AudioObjectType bit order. Test all six
 // non-7.1.4 positions, including both height centres and BackCenter.
 const std::array<uint32_t, 18> waveTypes = {
     2, 4, 8, 16, 128, 256, 0x4d500001, 0x4d500002, 131072,
     32, 64, 0x4d500003, 512, 0x4d500004, 1024, 2048, 0x4d500005, 4096
 };
 for (uint32_t rate : {44100u, 48000u, 96000u}) {
  for (uint32_t mask : {0x2d6ffu, 0x2d7ffu, 0x2dfffu, 0x3f6ffu}) {
   std::vector<uint32_t> expected;
   for (uint32_t i = 0; i < waveTypes.size(); ++i) {
    if (mask & (1u << i)) expected.push_back(waveTypes[i]);
   }
   const auto count = static_cast<uint32_t>(expected.size());
   assert(count >= 14 && count <= 16);
   PcmIngress ingress;
   CapturedPackets captured;
   ingress.preserveBed = true;
   ingress.pipeline = &captured;
   ingress.submitLeased = capture_packet;
   const uint32_t frames = rate / 100;
   std::vector<float> pcm(frames * count);
   for (uint32_t f = 0; f < frames; ++f) {
    for (uint32_t c = 0; c < count; ++c) pcm[f * count + c] = (c + 1) / 32.0f;
   }
   for (uint32_t i = 0; i < 12; ++i) {
    PcmDescriptor d{sizeof(PcmDescriptor), 1, 2, 1, rate, count, mask, frames, 99, i * frames, 0, 0, 0, 0, 0, {}};
    assert(ingress.consume(d, pcm.data()));
   }
   assert(captured.channels.size() >= 11);
   assert(ingress.downmixedBlocks == 0 && ingress.gaps == 0 && ingress.unsupported == 0);
   for (size_t b = 0; b < captured.channels.size(); ++b) {
    assert(captured.bedTypes[b] == expected && captured.leases[b] == 1);
    if (rate != 48000 && b == 0) continue; // Skip the resampler startup transient.
    for (uint32_t c = 0; c < count; ++c) {
     for (float sample : captured.channels[b][c]) {
      const float tolerance = rate == 48000 ? 0.0f : 1e-5f;
      assert(std::abs(sample - pcm[c]) <= tolerance);
     }
    }
   }
  }
 }
}

static void test_resampling_accuracy() {
 constexpr double kTwoPi = 6.283185307179586476925286766559;
 for (uint32_t inRate : {44100u, 96000u}) {
  PcmIngress ingress;
  CapturedPackets captured;
  ingress.pipeline = &captured;
  ingress.submitLeased = capture_packet;
  const uint32_t chunkFrames = (inRate == 44100u) ? 441u : 960u;
  const uint32_t totalChunks = 100; // 1.0 second
  std::vector<float> interleaved(chunkFrames * 2);
  uint64_t cursor = 0;
  for (uint32_t chunk = 0; chunk < totalChunks; ++chunk) {
   for (uint32_t f = 0; f < chunkFrames; ++f) {
    const double t = static_cast<double>(cursor + f) / static_cast<double>(inRate);
    const float s = static_cast<float>(0.5 * std::sin(kTwoPi * 1000.0 * t));
    interleaved[f * 2] = s;
    interleaved[f * 2 + 1] = -s;
   }
   PcmDescriptor d{sizeof(PcmDescriptor), 11, 22, 1, inRate, 2, 0x3u, chunkFrames, 0x200, cursor, 0, 0, 0, 0, 0, {}};
   assert(ingress.consume(d, interleaved.data()));
   cursor += chunkFrames;
  }
  assert(ingress.gaps.load() == 0 && ingress.unsupported.load() == 0);
  assert(captured.seqs.size() >= 95);
  for (size_t i = 0; i < captured.seqs.size(); ++i) {
   assert(captured.seqs[i] == i);
   assert(captured.leases[i] == 1);
  }
  // Skip first 2 blocks of sinc startup transient, analyze steady-state 48 kHz output.
  std::vector<float> left;
  for (size_t i = 2; i < captured.channels.size(); ++i) {
   left.insert(left.end(), captured.channels[i][0].begin(), captured.channels[i][0].end());
  }
  double bestFreq = 0.0, bestPower = -1.0;
  for (double f = 990.0; f <= 1010.0; f += 0.25) {
   const double p = goertzel_power(left, f, 48000.0);
   if (p > bestPower) { bestPower = p; bestFreq = f; }
  }
  assert(std::abs(bestFreq - 1000.0) <= 1.0);
 }
}

static void test_nan_inf_continuity() {
 PcmIngress ingress;
 CapturedPackets captured;
 ingress.pipeline = &captured;
 ingress.submitLeased = capture_packet;
 constexpr uint32_t ch = 6;
 constexpr uint32_t mask51 = 0x3fu;
 std::vector<float> first(300 * ch);
 for (uint32_t f = 0; f < 300; ++f) {
  for (uint32_t c = 0; c < ch; ++c) first[f * ch + c] = static_cast<float>((f + 1) * 0.001 + c * 0.01);
 }
 PcmDescriptor d1{sizeof(PcmDescriptor), 33, 44, 1, 48000, ch, mask51, 300, 0x300, 0, 0, 0, 0, 0, 0, {}};
 assert(ingress.consume(d1, first.data()));
 assert(ingress.fill == 300 && ingress.gaps.load() == 0 && captured.seqs.empty());

 std::vector<float> second(180 * ch);
 for (uint32_t f = 0; f < 180; ++f) {
  for (uint32_t c = 0; c < ch; ++c) second[f * ch + c] = static_cast<float>((300 + f + 1) * 0.001 + c * 0.01);
 }
 second[100 * ch + 0] = std::numeric_limits<float>::quiet_NaN();
 second[100 * ch + 1] = std::numeric_limits<float>::infinity();
 second[100 * ch + 2] = -std::numeric_limits<float>::infinity();
 PcmDescriptor d2{sizeof(PcmDescriptor), 33, 44, 1, 48000, ch, mask51, 180, 0x300, 300, 0, 0, 0, 0, 0, {}};
 assert(ingress.consume(d2, second.data()));

 assert(ingress.sanitizedSamples.load() == 3);
 assert(ingress.gaps.load() == 0);
 assert(ingress.unsupported.load() == 0);
 assert(ingress.expected == 480);
 assert(ingress.fill == 0);
 assert(captured.seqs.size() == 1 && captured.seqs[0] == 0);
 for (uint32_t f = 0; f < 300; ++f) {
  for (uint32_t c = 0; c < ch; ++c) {
   assert(captured.channels[0][c][f] == first[f * ch + c]);
  }
 }
 assert(captured.channels[0][0][400] == 0.0f);
 assert(captured.channels[0][1][400] == 0.0f);
 assert(captured.channels[0][2][400] == 0.0f);
 assert(captured.channels[0][3][400] == second[100 * ch + 3]);
 assert(captured.channels[0][4][400] == second[100 * ch + 4]);
 assert(captured.channels[0][5][400] == second[100 * ch + 5]);

 char statsJson[1024]{};
 nsp_pcm_ingress_stats(&ingress, statsJson, sizeof(statsJson));
 assert(strstr(statsJson, "\"sanitizedSamples\":3") != nullptr);
 assert(strstr(statsJson, "\"discontinuities\":0") != nullptr);

 // Subsequent clean packet continues without any discontinuity.
 std::vector<float> third(480 * ch, 0.125f);
 PcmDescriptor d3{sizeof(PcmDescriptor), 33, 44, 1, 48000, ch, mask51, 480, 0x300, 480, 0, 0, 0, 0, 0, {}};
 assert(ingress.consume(d3, third.data()));
 assert(ingress.gaps.load() == 0 && captured.seqs.size() == 2 && captured.seqs[1] == 1);
}

int main(){
 test_stereo_gain_open();
 test_stereo_gain_ramp_and_bypass();
 test_stereo_gain_source_changes();
 test_padded_surround_latch();
 test_padded_release();
 puts("PASS stereo gain: preloaded rings, 720-frame retargeting at 44.1/48/96 kHz, source resets and strict bypass");
 puts("PASS optional 5.1/7.1 padding, raw surround latch, mode stats and 720-frame front-only release");
 test_source_leases();
 test_layout_beacons();
 test_preserved_pcm_positions();
 test_resampling_accuracy();
 test_nan_inf_continuity();
 PcmIngress adapter;adapter.submit=accept;adapter.pipeline=(void*)1;
 PcmDescriptor d{sizeof(PcmDescriptor),123,456,1,48000,2,3,300,99,0,1,2,0,1,0,{}};
 float first[600],second[360];for(int i=0;i<300;i++){first[i*2]=i*.001f;first[i*2+1]=-i*.001f;}for(int i=0;i<180;i++){second[i*2]=(i+300)*.001f;second[i*2+1]=-(i+300)*.001f;}
 assert(adapter.consume(d,first)&&calls==0);d.frames=180;d.firstSourceFrame=300;assert(adapter.consume(d,second)&&calls==1);
 uint32_t type=0;memcpy(&type,last.data()+8,4);assert(type==2);memcpy(&type,last.data()+40,4);assert(type==4);
 for(int i=0;i<480;i++){float l,r;memcpy(&l,last.data()+64+i*4,4);memcpy(&r,last.data()+64+480*4+i*4,4);assert(l==i*.001f&&r==-i*.001f);}
 d.frames=300;d.firstSourceFrame=480;assert(adapter.consume(d,first));d.generation++;d.frames=180;d.firstSourceFrame=0;assert(adapter.consume(d,second)&&calls==1&&adapter.fill==180);
 d.sampleRate=22050;assert(adapter.consume(d,second)&&adapter.unsupported==1);
 test_independent_rings();
 puts("PASS split-block reassembly, stereo bed labels, bit-exact planar PCM, generation reset and unsupported rate rejection");
 puts("PASS layout beacons (mono, stereo, 5.1, 7.1.4, 9.1.6), 44.1/96 kHz sinc resampling, and NaN/Inf continuity");
 puts("PASS independent named-ring workers assemble and emit separate PCM blocks");
 puts("PASS binaural 14, 15 and 16 channel PCM identity at 44.1/48/96 kHz");
}
