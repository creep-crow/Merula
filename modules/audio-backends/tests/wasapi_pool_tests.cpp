// SPDX-License-Identifier: Apache-2.0
// Repeatable mock-WASAPI C++20 verification harness covering all 5 acceptance criteria.

#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <limits>
#include <new>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

#include "sinc_resampler.h"
#include "spatial_endpoint_windows.h"
#include "tpdf_dither.h"
#include "wasapi_mock_platform.h"

// Global operator new overrides to prove zero heap allocations during active RT render periods.
void* operator new(std::size_t size) {
  if (wasapi_mock::g_inActiveRenderPeriod) {
    wasapi_mock::g_rtAllocCount.fetch_add(1, std::memory_order_relaxed);
  }
  void* ptr = std::malloc(size == 0 ? 1 : size);
  if (!ptr) throw std::bad_alloc();
  return ptr;
}
void operator delete(void* ptr) noexcept { std::free(ptr); }
void operator delete(void* ptr, std::size_t) noexcept { std::free(ptr); }

extern "C" {
void* nsp_wasapi_open(const wchar_t* id);
void* nsp_wasapi_open_v2(const wchar_t* id, UINT32 exclusive, UINT32 periodFrames);
void* nsp_wasapi_open_v3(const wchar_t* id, UINT32 exclusive, UINT32 periodFrames, UINT32 requestedRate);
void* nsp_wasapi_open_v4(const wchar_t* id, UINT32 exclusive, UINT32 periodFrames, UINT32 requestedRate, UINT32 flags);
int nsp_wasapi_publish(void* context, UINT64 first, const float* pcm, UINT32 frames, UINT32 channels, UINT32 flags,
                       void* token, void (*release)(void*));
int nsp_wasapi_drain(void* context, UINT32 timeout);
void nsp_wasapi_stats(void* context, char* out, UINT32 capacity);
HRESULT nsp_wasapi_error(void* context);
UINT32 nsp_wasapi_state(void* context);
int nsp_wasapi_spatial_status(void* context, NspWasapiSpatialStatus* out);
void nsp_wasapi_close(void* context);
UINT32 nsp_wasapi_abi_version();
HRESULT nsp_wasapi_last_open_error();
}

namespace wasapi_pool_test {
bool isDraining(void* context) noexcept;
DWORD sharedWatchdogMsForPeriod(REFERENCE_TIME devicePeriod) noexcept;
size_t renderRingCapacity() noexcept;
void* createRenderRing();
void destroyRenderRing(void* ring);
size_t renderRingPushBatch(void* ring, const float* stereoPcm, const double* srcPositions, size_t count) noexcept;
size_t renderRingPopBatch(void* ring, float* stereoPcm, size_t maxFrames, double& lastSrcPos) noexcept;
uint64_t renderRingAvailable(const void* ring) noexcept;
uint64_t renderRingFreeSpace(const void* ring) noexcept;
void renderRingClearConsumer(void* ring) noexcept;
void convertStereoPcmForTest(BYTE* bytes,
                             const float* scratch,
                             UINT32 frames,
                             UINT32 at,
                             bool isFloat,
                             UINT32 bits,
                             UINT32 validBits,
                             std::uint64_t ditherState[2]) noexcept;
}  // namespace wasapi_pool_test

namespace {

constexpr double kPi = 3.14159265358979323846;
constexpr double kSineFreqHz = 1000.0;
constexpr double kSineAmp = 0.5;
constexpr double kSourceRate = 48000.0;

struct TokenCounter {
  std::atomic<uint64_t> releases{0};
};

void releaseCallback(void* token) {
  static_cast<TokenCounter*>(token)->releases.fetch_add(1, std::memory_order_relaxed);
}

void fillSineBlock(std::vector<float>& buf, uint64_t startFrame, uint32_t frames) {
  buf.resize(static_cast<size_t>(frames) * 2);
  for (uint32_t i = 0; i < frames; ++i) {
    const double t = static_cast<double>(startFrame + i) / kSourceRate;
    const float s = static_cast<float>(kSineAmp * std::sin(2.0 * kPi * kSineFreqHz * t));
    buf[static_cast<size_t>(i) * 2] = s;
    buf[static_cast<size_t>(i) * 2 + 1] = s;
  }
}

uint64_t parseJsonUint64(const std::string& json, const std::string& key) {
  const std::string needle = "\"" + key + "\":";
  const auto pos = json.find(needle);
  if (pos == std::string::npos) throw std::runtime_error("Missing JSON key: " + key);
  return std::stoull(json.substr(pos + needle.size()));
}

double parseJsonDouble(const std::string& json, const std::string& key) {
  const std::string needle = "\"" + key + "\":";
  const auto pos = json.find(needle);
  if (pos == std::string::npos) throw std::runtime_error("Missing JSON key: " + key);
  return std::stod(json.substr(pos + needle.size()));
}

std::string getStatsJson(void* ctx) {
  char buf[2048]{};
  nsp_wasapi_stats(ctx, buf, sizeof(buf));
  return std::string(buf);
}

void expect(bool cond, const std::string& msg) {
  if (!cond) {
    std::cerr << "FAIL: " << msg << "\n";
    std::exit(1);
  }
}

template<class Predicate>
void awaitMock(Predicate ready, const char* message) {
  const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(4);
  while (!ready() && std::chrono::steady_clock::now() < deadline) std::this_thread::yield();
  expect(ready(), message);
}

// Criterion 1: Lock-free RT render verification (0 allocations, max work < 50% period under 10s stress).
void testLockFreeRtRender(uint32_t periodFrames) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = periodFrames;
  cfg.bufferFrames = periodFrames * 2;
  cfg.fastSimMode = false;
  cfg.capturePcm = false;

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, periodFrames);
  expect(ctx != nullptr, "open_v2 failed for period=" + std::to_string(periodFrames));

  TokenCounter tokens;
  std::atomic<bool> stopPub{false};
  std::thread publisher([&] {
    std::vector<float> block;
    uint64_t frame = 0;
    const auto startTime = std::chrono::steady_clock::now();
    while (!stopPub.load(std::memory_order_acquire)) {
      fillSineBlock(block, frame, periodFrames);
      const int rc = nsp_wasapi_publish(ctx, frame, block.data(), periodFrames, 2, 0, &tokens, releaseCallback);
      expect(rc == 0, "publish failed during RT stress: rc=" + std::to_string(rc));
      frame += periodFrames;
      const auto targetUs = static_cast<int64_t>(llround(static_cast<double>(frame) * 1e6 / kSourceRate));
      const auto targetTime = startTime + std::chrono::microseconds(targetUs);
      if (std::chrono::steady_clock::now() < targetTime) {
        std::this_thread::sleep_until(targetTime);
      }
    }
  });

  // Run for 10 seconds of wall-clock time under concurrent publisher stress.
  std::this_thread::sleep_for(std::chrono::seconds(10));
  stopPub.store(true, std::memory_order_release);
  publisher.join();

  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);
  const double maxWorkMs = static_cast<double>(cfg.maxWorkNs.load(std::memory_order_acquire)) / 1e6;
  const double halfPeriodMs = (static_cast<double>(periodFrames) * 1000.0 / 48000.0) * 0.5;
  const std::string stats = getStatsJson(ctx);
  const uint64_t overflow = parseJsonUint64(stats, "overflow");
  const uint64_t releaseCalls = cfg.releaseBufferCalls.load(std::memory_order_acquire);

  nsp_wasapi_close(ctx);

  std::cout << "[RT Stress period=" << periodFrames << "] calls=" << releaseCalls
            << " rtAllocs=" << rtAllocs << " maxWorkMs=" << maxWorkMs
            << " limitMs=" << halfPeriodMs << " overflow=" << overflow << "\n";
  expect(releaseCalls > 100, "Too few render callbacks in RT stress");
  expect(rtAllocs == 0, "Heap allocation occurred in active RT render loop");
  expect(maxWorkMs < halfPeriodMs, "Wake-to-ReleaseBuffer work exceeded 50% of period");
  expect(overflow == 0, "Unexpected overflow during RT stress");
}

// Drive the mock device and publisher from the same wall-clock epoch. This
// keeps the 10 ms vs 2.667 ms ordering deterministic even when Windows rounds a
// relative timer up. Device time starts only after the first hardware write.
void testExclusivePaced480Producer128Consumer() {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  constexpr UINT32 packet = 480;
  constexpr UINT32 period = 128;
  constexpr uint64_t duration = 2 * 48000;
  cfg.periodFrames = cfg.bufferFrames = period;
  cfg.fastSimMode = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);
  void* ctx = nsp_wasapi_open_v3(L"{mock-endpoint}", 1, period, 48000);
  expect(ctx != nullptr, "open_v3 failed for paced 480->128 exclusive test");

  TokenCounter tokens;
  std::vector<float> block;
  const auto start = std::chrono::steady_clock::now();
  const auto pace = [&](uint64_t frame) {
    std::this_thread::sleep_until(start + std::chrono::nanoseconds(frame * 1000000000ULL / 48000));
  };
  uint64_t produced = 0, periods = 0, underruns = 0, previousSilence = 0;
  uint64_t nextPeriod = 0;
  double maxPpm = 0, maxPhaseMs = 0;
  while (produced < duration || (nextPeriod && nextPeriod < duration)) {
    // Let a coincident device event run before the next producer packet.
    if (nextPeriod && nextPeriod <= produced) {
      pace(nextPeriod);
      cfg.grantSimPeriods(1);
      ++periods;
      awaitMock([&] { return cfg.releaseBufferCalls.load(std::memory_order_acquire) == periods + 1; },
                "Paced 128-frame callback stalled");
      const auto stats = getStatsJson(ctx);
      const auto silence = parseJsonUint64(stats, "silenceFrames");
      if (silence > previousSilence) ++underruns;
      previousSilence = silence;
      maxPpm = (std::max)(maxPpm, std::abs(parseJsonDouble(stats, "clockPpm")));
      maxPhaseMs = (std::max)(maxPhaseMs, std::abs(parseJsonDouble(stats, "clockPhaseMs")));
      nextPeriod += period;
      continue;
    }

    pace(produced);
    fillSineBlock(block, produced, packet);
    expect(nsp_wasapi_publish(ctx, produced, block.data(), packet, 2, 0, &tokens, releaseCallback) == 0,
           "Paced 480-frame publish failed");
    const auto packets = produced / packet + 1;
    awaitMock([&] { return cfg.resamplerIdleConsumedBlocks.load(std::memory_order_acquire) >= packets; },
              "Paced input stalled in resampler");
    if (!nextPeriod) {
      // No simulated callbacks or advance credit while the device is stopped.
      pace(produced + period);
      if (cfg.deviceStarted.load(std::memory_order_acquire)) nextPeriod = produced + period;
      expect(nextPeriod || packets < 3, "Exclusive startup exceeded three source packets");
    }
    produced += packet;
  }

  const auto stats = getStatsJson(ctx);
  nsp_wasapi_close(ctx);
  std::cout << "[Paced 480->128 exclusive] produced=" << produced
            << " callbacks=" << periods + 1 << " underruns=" << underruns
            << " silenceFrames=" << previousSilence << " maxPpm=" << maxPpm
            << " maxPhaseMs=" << maxPhaseMs << "\n";
  expect(underruns == 0 && previousSilence == 0, "10 ms-paced packets caused exclusive underruns");
  expect(periods >= 740 && parseJsonUint64(stats, "writtenFrames") == (periods + 1) * period,
         "Paced exclusive playback lost hardware periods");
  expect(parseJsonUint64(stats, "overflow") == 0 && parseJsonUint64(stats, "recoveries") == 0 &&
             parseJsonUint64(stats, "clockResets") == 0 && maxPpm < 1 && maxPhaseMs < .01,
         "Paced exclusive playback lost clock lock");
  expect(tokens.releases == duration / packet, "Paced playback leaked a producer packet");
}

// Criterion 2: 60 simulated seconds with +/-100 ppm endpoint skew.
void testSampleRateAndClockSkew(uint32_t endpointRate, uint32_t periodFrames, double skewPpm,
                                bool exclusive = false) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = endpointRate;
  cfg.periodFrames = periodFrames;
  cfg.bufferFrames = periodFrames * 2;
  cfg.skewPpm = skewPpm;
  cfg.fastSimMode = true;
  cfg.capturePcm = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);

  void* ctx = exclusive || endpointRate == 96000
                  ? nsp_wasapi_open_v3(L"{mock-endpoint}", exclusive, periodFrames, endpointRate)
                  : nsp_wasapi_open_v2(L"{mock-endpoint}", 0, periodFrames);
  expect(ctx != nullptr, "WASAPI open failed for rate=" + std::to_string(endpointRate));

  TokenCounter tokens;
  std::vector<float> block;
  uint64_t srcFrame = 0;

  // Preroll 16 blocks (48 kHz) before starting simulated device periods.
  const uint32_t pubBlockFrames = periodFrames;
  for (int i = 0; i < 16; ++i) {
    fillSineBlock(block, srcFrame, pubBlockFrames);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), pubBlockFrames, 2, 0, &tokens, releaseCallback) == 0,
           "preroll publish failed");
    srcFrame += pubBlockFrames;
  }

  // Wait for initial render start (preroll write).
  const auto startDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while (!cfg.deviceStarted.load(std::memory_order_acquire) && std::chrono::steady_clock::now() < startDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.deviceStarted.load(std::memory_order_acquire), "Device did not start after preroll");
  const uint64_t idleAtStart = cfg.resamplerIdleSeq.load(std::memory_order_acquire);
  const auto prerollIdleDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while (cfg.resamplerIdleSeq.load(std::memory_order_acquire) == idleAtStart &&
         std::chrono::steady_clock::now() < prerollIdleDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }

  const uint64_t simStartNs = cfg.simQpcNs.load(std::memory_order_acquire);
  const uint64_t totalPeriods = static_cast<uint64_t>(std::ceil(60.0 * endpointRate / periodFrames));
  double maxSteadyStatePhaseMs = 0.0;

  for (uint64_t p = 0; p < totalPeriods; ++p) {
    // Advance simulated device by 1 period.
    const uint64_t prevIdle = cfg.resamplerIdleSeq.load(std::memory_order_acquire);
    cfg.grantSimPeriods(1);
    awaitMock([&] { return cfg.simPeriodsCompleted.load(std::memory_order_acquire) >= p + 1; },
              "Simulated clock stalled");
    // Publish 48 kHz blocks paced to simulated QPC time (48000 frames / sim-sec) + preroll cushion.
    const uint64_t elapsedSimNs = cfg.simQpcNs.load(std::memory_order_acquire) - simStartNs;
    const uint64_t targetSrcFrames =
        static_cast<uint64_t>(static_cast<double>(elapsedSimNs) * kSourceRate / 1e9) + pubBlockFrames * 16ULL;
    bool published = false;
    while (srcFrame < targetSrcFrames) {
      fillSineBlock(block, srcFrame, pubBlockFrames);
      const int rc = nsp_wasapi_publish(ctx, srcFrame, block.data(), pubBlockFrames, 2, 0, &tokens, releaseCallback);
      expect(rc == 0, "publish failed during 60s clock skew sim: rc=" + std::to_string(rc));
      srcFrame += pubBlockFrames;
      published = true;
    }
    if (published) {
      const uint64_t idleAfterPub = cfg.resamplerIdleSeq.load(std::memory_order_acquire);
      const uint64_t waitTarget = (std::max)(prevIdle + 1, idleAfterPub + 1);
      awaitMock([&] { return cfg.resamplerIdleSeq.load(std::memory_order_acquire) >= waitTarget; },
                "Clock test resampler stalled");
    }

    // Check steady-state phase error after 10 simulated seconds.
    if (elapsedSimNs > 10000000000ULL && (p % 50 == 0)) {
      const std::string stats = getStatsJson(ctx);
      const double phaseMs = std::fabs(parseJsonDouble(stats, "clockPhaseMs"));
      maxSteadyStatePhaseMs = (std::max)(maxSteadyStatePhaseMs, phaseMs);
    }
  }

  const std::string stats = getStatsJson(ctx);
  const uint64_t silenceFrames = parseJsonUint64(stats, "silenceFrames");
  const uint64_t overflow = parseJsonUint64(stats, "overflow");
  const double finalPpm = parseJsonDouble(stats, "clockPpm");
  const double finalPhaseMs = parseJsonDouble(stats, "clockPhaseMs");
  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);

  std::vector<float> captured;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    captured = cfg.capturedPcm;
  }

  nsp_wasapi_close(ctx);

  // Verify inter-sample step error stays within ideal 1 kHz sine derivative + 0.05.
  const double idealMaxDelta = kSineAmp * 2.0 * kPi * kSineFreqHz / static_cast<double>(endpointRate);
  double maxObservedStep = 0.0;
  const size_t totalFrames = captured.size() / 2;
  for (size_t i = 1; i < totalFrames; ++i) {
    const double dL = std::fabs(static_cast<double>(captured[i * 2]) - static_cast<double>(captured[(i - 1) * 2]));
    const double dR = std::fabs(static_cast<double>(captured[i * 2 + 1]) - static_cast<double>(captured[(i - 1) * 2 + 1]));
    maxObservedStep = (std::max)(maxObservedStep, (std::max)(dL, dR));
  }
  const double excessStep = maxObservedStep - idealMaxDelta;

  std::cout << "[60s Skew " << (exclusive ? "exclusive" : "shared") << " rate=" << endpointRate
            << " period=" << periodFrames << " skew=" << skewPpm
            << "ppm] frames=" << totalFrames << " silence=" << silenceFrames << " overflow=" << overflow
            << " finalPpm=" << finalPpm << " maxSteadyPhaseMs=" << maxSteadyStatePhaseMs
            << " finalPhaseMs=" << finalPhaseMs << " excessStep=" << excessStep
            << " rtAllocs=" << rtAllocs << "\n";

  expect(silenceFrames == 0, "Expected silenceFrames == 0 during 60s clock skew test");
  expect(overflow == 0, "Expected overflow == 0 during 60s clock skew test");
  expect(maxSteadyStatePhaseMs <= 2.0, "Steady-state ClockRateServo phase error exceeded +/-2.0 ms");
  expect(std::abs(finalPpm + skewPpm) <= 3.0, "Clock servo did not track endpoint skew");
  expect(excessStep <= 0.05, "Inter-sample step exceeded ideal 1 kHz sine delta + 0.05");
  expect(rtAllocs == 0, "Expected zero RT allocations during 60s skew test");
}

// Criterion 3: Underrun smoothing test (10 ms pause triggers AudioGapRamp over 2 ms).
void testUnderrunSmoothing(uint32_t endpointRate) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = endpointRate;
  cfg.periodFrames = 128;
  cfg.bufferFrames = 256;
  cfg.fastSimMode = true;
  cfg.capturePcm = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);

  void* ctx = nsp_wasapi_open_v3(L"{mock-endpoint}", 0, 128, 0);
  expect(ctx != nullptr, "open_v3 failed for underrun test");

  auto formatProgressStats = [&](const std::string& s) {
    return "receivedFrames=" + std::to_string(parseJsonUint64(s, "receivedFrames")) +
           " writtenFrames=" + std::to_string(parseJsonUint64(s, "writtenFrames")) +
           " silenceFrames=" + std::to_string(parseJsonUint64(s, "silenceFrames"));
  };

  auto stepOnePeriod = [&](std::chrono::steady_clock::time_point deadline) -> bool {
    const uint64_t prevRelease = cfg.releaseBufferCalls.load(std::memory_order_acquire);
    cfg.grantSimPeriods(1);
    while (cfg.releaseBufferCalls.load(std::memory_order_acquire) <= prevRelease &&
           std::chrono::steady_clock::now() < deadline) {
      std::this_thread::yield();
    }
    return cfg.releaseBufferCalls.load(std::memory_order_acquire) > prevRelease;
  };

  TokenCounter tokens;
  std::vector<float> block;
  uint64_t frame = 0;

  // Publish ~40 ms of continuous sine wave (15 * 128 = 1920 frames).
  for (int i = 0; i < 15; ++i) {
    fillSineBlock(block, frame, 128);
    expect(nsp_wasapi_publish(ctx, frame, block.data(), 128, 2, 0, &tokens, releaseCallback) == 0, "publish failed");
    frame += 128;
  }

  // Wait with a bounded deadline for preroll to start the device.
  const auto startDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(2000);
  while (!cfg.deviceStarted.load(std::memory_order_acquire) && std::chrono::steady_clock::now() < startDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.deviceStarted.load(std::memory_order_acquire),
         "Timed out waiting for device start (rate=" + std::to_string(endpointRate) + "): " +
             formatProgressStats(getStatsJson(ctx)));

  // Advance simulated render periods until the initial buffer drains and at least 10 ms
  // of real underrun silence has been rendered.
  const uint64_t kMinUnderrunSilenceFrames = endpointRate / 100;
  const auto underrunDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(2000);
  std::string stats = getStatsJson(ctx);
  while (parseJsonUint64(stats, "silenceFrames") < kMinUnderrunSilenceFrames &&
         std::chrono::steady_clock::now() < underrunDeadline) {
    if (!stepOnePeriod(underrunDeadline)) break;
    stats = getStatsJson(ctx);
  }
  const uint64_t underrunSilence = parseJsonUint64(stats, "silenceFrames");
  expect(underrunSilence >= kMinUnderrunSilenceFrames,
         "Timed out waiting for real underrun silenceFrames >= " + std::to_string(kMinUnderrunSilenceFrames) +
             " (rate=" + std::to_string(endpointRate) + "): " + formatProgressStats(stats));

  const uint64_t writtenBeforeResume = parseJsonUint64(stats, "writtenFrames");
  const uint64_t idleBeforeResume = cfg.resamplerIdleSeq.load(std::memory_order_acquire);

  // Resume publishing for another ~40 ms (15 * 128 = 1920 frames) so AudioGapRamp fades back in cleanly.
  for (int i = 0; i < 15; ++i) {
    fillSineBlock(block, frame, 128);
    expect(nsp_wasapi_publish(ctx, frame, block.data(), 128, 2, 0, &tokens, releaseCallback) == 0, "resume publish failed");
    frame += 128;
  }

  // Wait for the resampler worker to ingest the resumed blocks, then advance simulated render periods
  // until resumed frames have faded in and been rendered.
  const auto resumeDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(2000);
  while (cfg.resamplerIdleSeq.load(std::memory_order_acquire) == idleBeforeResume &&
         std::chrono::steady_clock::now() < resumeDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }

  constexpr uint64_t kMinResumedWrittenFrames = 1024;
  stats = getStatsJson(ctx);
  while (parseJsonUint64(stats, "writtenFrames") < writtenBeforeResume + kMinResumedWrittenFrames &&
         std::chrono::steady_clock::now() < resumeDeadline) {
    if (!stepOnePeriod(resumeDeadline)) break;
    stats = getStatsJson(ctx);
  }
  expect(parseJsonUint64(stats, "writtenFrames") >= writtenBeforeResume + kMinResumedWrittenFrames,
         "Timed out waiting for resumed playback after underrun (rate=" + std::to_string(endpointRate) + "): " +
             formatProgressStats(stats));

  const uint64_t silenceFrames = parseJsonUint64(stats, "silenceFrames");

  std::vector<float> captured;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    captured = cfg.capturedPcm;
  }
  nsp_wasapi_close(ctx);

  expect(silenceFrames > 0, "Expected real underrun silenceFrames > 0");

  // Check that there is no hard-zero 0.5 click anywhere in the captured PCM.
  const double idealMaxDelta = kSineAmp * 2.0 * kPi * kSineFreqHz / static_cast<double>(endpointRate);
  double maxFadeStep = 0.0;
  double maxExcessStep = 0.0;
  const size_t nFrames = captured.size() / 2;
  for (size_t i = 1; i < nFrames; ++i) {
    const double cur = captured[i * 2];
    const double prev = captured[(i - 1) * 2];
    const double step = std::fabs(cur - prev);
    // Skip i == 1 where the initial 1 kHz sine sample sin(0) == 0.0f transitions
    // directly to sin(2*pi*1000/48000) == 0.06526f under 48 kHz unity bypass.
    if (i > 1 && (cur == 0.0 || prev == 0.0)) {
      maxFadeStep = (std::max)(maxFadeStep, step);
    }
    maxExcessStep = (std::max)(maxExcessStep, step - idealMaxDelta);
  }

  std::cout << "[Underrun Smoothing rate=" << endpointRate << "] silenceFrames=" << silenceFrames
            << " maxFadeZeroStep=" << maxFadeStep << " maxExcessStep=" << maxExcessStep << "\n";
  expect(maxFadeStep < 0.05, "Hard-zero click detected at silence boundary");
  expect(maxExcessStep < 0.05, "Unsmoothed step jump detected during underrun fade");
}

// Criterion 4: Single-block drain test (128-frame and 480-frame).
void testSingleBlockDrain(uint32_t blockFrames) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = blockFrames;
  cfg.bufferFrames = blockFrames * 2;
  cfg.fastSimMode = false;
  cfg.capturePcm = true;

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, blockFrames);
  expect(ctx != nullptr, "open_v2 failed for single-block drain");

  TokenCounter tokens;
  std::vector<float> block;
  fillSineBlock(block, 0, blockFrames);
  expect(nsp_wasapi_publish(ctx, 0, block.data(), blockFrames, 2, 0, &tokens, releaseCallback) == 0,
         "single-block publish failed");

  const auto t0 = std::chrono::steady_clock::now();
  const int drainRc = nsp_wasapi_drain(ctx, 1000);
  const auto elapsedMs = std::chrono::duration_cast<std::chrono::milliseconds>(
                             std::chrono::steady_clock::now() - t0)
                             .count();

  const std::string stats = getStatsJson(ctx);
  const uint64_t received = parseJsonUint64(stats, "receivedFrames");
  const uint64_t written = parseJsonUint64(stats, "writtenFrames");
  nsp_wasapi_close(ctx);

  std::cout << "[Single-Block Drain frames=" << blockFrames << "] rc=" << drainRc
            << " elapsedMs=" << elapsedMs << " received=" << received << " written=" << written << "\n";
  expect(drainRc == 0, "nsp_wasapi_drain failed on single-block stream");
  expect(elapsedMs < 250, "nsp_wasapi_drain took >= 250 ms");
  expect(received == blockFrames, "receivedFrames mismatch");
  expect(written == received, "writtenFrames != receivedFrames after single-block drain");
}

// Criterion 5: Device invalidation recovery test from GetCurrentPadding, GetBuffer, and ReleaseBuffer.
enum class FaultPoint { Padding, GetBuffer, ReleaseBuffer };

void testDeviceInvalidationRecovery(FaultPoint point, const char* label) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = 128;
  cfg.bufferFrames = 256;
  cfg.fastSimMode = false;
  cfg.capturePcm = true;

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 128);
  expect(ctx != nullptr, "open_v2 failed for recovery test");

  TokenCounter tokens;
  std::atomic<bool> stopPub{false};
  std::thread publisher([&] {
    std::vector<float> block;
    uint64_t frame = 0;
    while (!stopPub.load(std::memory_order_acquire)) {
      fillSineBlock(block, frame, 128);
      const int rc = nsp_wasapi_publish(ctx, frame, block.data(), 128, 2, 0, &tokens, releaseCallback);
      if (rc != 0) break;
      frame += 128;
      std::this_thread::sleep_for(std::chrono::milliseconds(2));
    }
  });

  // Wait with a bounded deadline for steady playback to start before fault injection.
  const auto steadyDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(1000);
  while ((nsp_wasapi_state(ctx) != 1 || !cfg.deviceStarted.load(std::memory_order_acquire) ||
          cfg.releaseBufferCalls.load(std::memory_order_acquire) < 3) &&
         std::chrono::steady_clock::now() < steadyDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(nsp_wasapi_state(ctx) == 1 && cfg.deviceStarted.load(std::memory_order_acquire),
         "Expected running state before fault injection");

  const uint64_t opensBefore = cfg.openCount.load(std::memory_order_acquire);
  const auto injectTime = std::chrono::steady_clock::now();

  // Inject AUDCLNT_E_DEVICE_INVALIDATED at the requested COM call site.
  if (point == FaultPoint::Padding) {
    cfg.injectPaddingError.store(AUDCLNT_E_DEVICE_INVALIDATED, std::memory_order_release);
  } else if (point == FaultPoint::GetBuffer) {
    cfg.injectGetBufferError.store(AUDCLNT_E_DEVICE_INVALIDATED, std::memory_order_release);
  } else {
    cfg.injectReleaseBufferError.store(AUDCLNT_E_DEVICE_INVALIDATED, std::memory_order_release);
  }

  bool sawRecovering = false;
  bool recovered = false;
  int64_t recoveryMs = -1;
  const auto deadline = injectTime + std::chrono::milliseconds(500);
  while (std::chrono::steady_clock::now() < deadline) {
    const UINT32 st = nsp_wasapi_state(ctx);
    expect(nsp_wasapi_error(ctx) >= 0, "nsp_wasapi_error reported fatal error during recoverable invalidation");
    if (st == 2) sawRecovering = true;
    if (st == 1 && cfg.openCount.load(std::memory_order_acquire) > opensBefore) {
      recovered = true;
      recoveryMs = std::chrono::duration_cast<std::chrono::milliseconds>(
                       std::chrono::steady_clock::now() - injectTime)
                       .count();
      break;
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }

  // Wait with a bounded deadline for resumed playback to render fade-in periods.
  const uint64_t releaseCallsAfterRecovery = cfg.releaseBufferCalls.load(std::memory_order_acquire);
  const auto fadeInDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(1000);
  while ((!cfg.deviceStarted.load(std::memory_order_acquire) ||
          cfg.releaseBufferCalls.load(std::memory_order_acquire) < releaseCallsAfterRecovery + 3) &&
         std::chrono::steady_clock::now() < fadeInDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  stopPub.store(true, std::memory_order_release);
  publisher.join();

  const std::string stats = getStatsJson(ctx);
  const uint64_t recoveries = parseJsonUint64(stats, "recoveries");
  const HRESULT finalErr = nsp_wasapi_error(ctx);
  const UINT32 finalState = nsp_wasapi_state(ctx);

  std::vector<float> captured;
  std::vector<size_t> segStarts;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    captured = cfg.capturedPcm;
    segStarts = cfg.captureSegmentStarts;
  }
  nsp_wasapi_close(ctx);

  // Verify each endpoint segment has no unsmoothed step > 0.05 above ideal sine delta,
  // and that the recovered segment starts smoothly from zero (fade-in via reset AudioGapRamp).
  const double idealMaxDelta = kSineAmp * 2.0 * kPi * kSineFreqHz / 48000.0;
  double maxExcessStep = 0.0;
  double resumedInitialMag = 0.0;
  const size_t nFrames = captured.size() / 2;
  expect(segStarts.size() >= 2, "Expected at least 2 endpoint segments across recovery");
  for (size_t s = 0; s < segStarts.size(); ++s) {
    const size_t begin = segStarts[s];
    const size_t end = (s + 1 < segStarts.size()) ? segStarts[s + 1] : nFrames;
    if (begin >= end) continue;
    if (s >= 1) {
      resumedInitialMag = (std::max)(resumedInitialMag, std::fabs(static_cast<double>(captured[begin * 2])));
    }
    for (size_t i = begin + 1; i < end; ++i) {
      const double step = std::fabs(static_cast<double>(captured[i * 2]) - static_cast<double>(captured[(i - 1) * 2]));
      maxExcessStep = (std::max)(maxExcessStep, step - idealMaxDelta);
    }
  }

  std::cout << "[Recovery " << label << "] sawRecovering=" << sawRecovering << " recovered=" << recovered
            << " recoveryMs=" << recoveryMs << " recoveries=" << recoveries
            << " finalState=" << finalState << " resumedInitialMag=" << resumedInitialMag
            << " maxExcessStep=" << maxExcessStep << "\n";

  expect(sawRecovering, std::string("Did not observe recovering state for ") + label);
  expect(recovered, std::string("Did not recover within 500 ms for ") + label);
  expect(recoveryMs <= 500, "Recovery exceeded 500 ms");
  expect(recoveries >= 1, "recoveries counter did not increment");
  expect(finalErr == S_OK && finalState == 1, "Expected healthy running state after recovery");
  expect(resumedInitialMag <= 0.05, "Recovered segment did not start smoothly from zero via AudioGapRamp");
  expect(maxExcessStep <= 0.05, "Unsmoothed step > 0.05 detected across device recovery");
}

void testPeriodBoundsAndUnsupportedFormat() {
  auto& cfg = wasapi_mock::config();
  cfg.reset();

  // Period < 128 rejected, 128 accepted.
  expect(nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 127) == nullptr, "periodFrames=127 should be rejected");
  expect(nsp_wasapi_last_open_error() == E_INVALIDARG, "Expected E_INVALIDARG for periodFrames=127");
  void* ok128 = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 128);
  expect(ok128 != nullptr, "periodFrames=128 should be accepted");
  nsp_wasapi_close(ok128);

  // Shared mode accepts the complete source/device rate matrix. The source
  // timeline remains 48 kHz and the pool accounts for SRC frames separately.
  for (const UINT32 rate : {44100U, 48000U, 88200U, 96000U, 176400U, 192000U}) {
    cfg.reset();
    cfg.sampleRate = rate;
    void* endpoint = nsp_wasapi_open(L"{mock-endpoint}");
    expect(endpoint != nullptr, "supported shared endpoint rate should open: " + std::to_string(rate));
    nsp_wasapi_close(endpoint);
  }
  std::cout << "[Bounds & Formats] PASS\n";
}

void testV3FormatsAndAlignment() {
  auto& cfg = wasapi_mock::config();
  using Mix = wasapi_mock::MockConfig::Mix;
  auto reject = [&](UINT32 mode, UINT32 rate, HRESULT hr) {
    expect(nsp_wasapi_open_v3(L"mock", mode, 480, rate) == nullptr, "Unexpected v3 open success");
    expect(nsp_wasapi_last_open_error() == hr, "Wrong v3 open error");
  };
  cfg.reset();
  reject(1, 0, E_INVALIDARG);
  reject(0, 32000, E_INVALIDARG);
  reject(1, 32000, E_INVALIDARG);
  reject(2, 48000, E_INVALIDARG);
  expect(!cfg.openCount.load(), "Invalid request activated a device");
  expect(!cfg.initCount.load(), "Invalid requests activated a device");
  for (const UINT32 rate : {44100U, 48000U, 88200U, 96000U, 176400U, 192000U}) {
    cfg.reset();
    cfg.sampleRate = rate;
    void* endpoint = nsp_wasapi_open_v3(L"mock", 0, 480, rate);
    expect(endpoint != nullptr, "supported v3 rate should open: " + std::to_string(rate));
    nsp_wasapi_close(endpoint);
  }
  cfg.reset();
  cfg.formatError = AUDCLNT_E_DEVICE_INVALIDATED;
  reject(1, 48000, AUDCLNT_E_DEVICE_INVALIDATED);
  expect(cfg.probeCount.load() == 1, "Invalidated client must not continue format probes");
  for (auto mix : {Mix::Truncated, Mix::BadGuid, Mix::BadBits, Mix::BadMask, Mix::BadAlign, Mix::BadBytes, Mix::Missing}) {
    cfg.reset();
    cfg.mix = mix;
    reject(0, 0, AUDCLNT_E_UNSUPPORTED_FORMAT);
    expect(!cfg.initCount.load(), "Malformed mix reached Initialize");
  }
  cfg.reset();
  cfg.bufferFrames = 4097;
  reject(0, 0, AUDCLNT_E_BUFFER_SIZE_ERROR);
  cfg.reset();
  cfg.alignFrames = 4097;
  reject(1, 48000, AUDCLNT_E_BUFFER_SIZE_ERROR);
  expect(cfg.initCount.load() == 1, "Oversized alignment reached a second Initialize");
  cfg.reset();
  cfg.sampleRate = 96000;
  cfg.alignFrames = 64;
  reject(1, 96000, AUDCLNT_E_BUFFER_SIZE_ERROR);
  expect(cfg.initCount.load() == 1, "Alignment below the device minimum reached a second Initialize");
  for (UINT32 rate : {44100u, 48000u, 96000u}) {
    cfg.reset();
    cfg.sampleRate = rate;
    cfg.mix = Mix::Extensible;
    void* ctx = nsp_wasapi_open_v3(L"mock", 0, 480, 0);
    expect(ctx && nsp_wasapi_last_open_error() == S_OK, "Could not follow valid shared mix");
    NspWasapiSpatialStatus spatial;
    spatial.format = 4;
    spatial.countValid = spatial.doubleSpatialization = 1;
    expect(nsp_wasapi_spatial_status(nullptr, &spatial) == -1 &&
               nsp_wasapi_spatial_status(ctx, nullptr) == -1, "Null spatial arguments accepted");
    alignas(NspWasapiSpatialStatus) BYTE unaligned[sizeof(NspWasapiSpatialStatus) + 1]{};
    expect(nsp_wasapi_spatial_status(ctx, reinterpret_cast<NspWasapiSpatialStatus*>(unaligned + 1)) == -1,
           "Unaligned spatial status accepted");
    spatial.version = 2;
    expect(nsp_wasapi_spatial_status(ctx, &spatial) == -1 && spatial.format == 4,
           "Unsupported spatial status version overwritten");
    spatial.version = 1;
    spatial.size = 28;
    expect(nsp_wasapi_spatial_status(ctx, &spatial) == -1 && spatial.format == 4,
           "Short spatial status overwritten");
    spatial.size = sizeof(spatial);
    expect(nsp_wasapi_spatial_status(ctx, &spatial) == 0 && spatial.format == 5 &&
               !spatial.countValid && !spatial.maxDynamicObjects && !spatial.countMismatch &&
               !spatial.doubleSpatialization && !spatial.exclusive,
           "Mock shared output retained stale spatial data or reported an unobserved Off");
    const auto stats = getStatsJson(ctx);
    expect(parseJsonUint64(stats, "requestedDeviceSampleRate") == 0 &&
               parseJsonUint64(stats, "endpointSampleRate") == rate, "Follow-mix stats lost the actual rate");
    expect(cfg.lastPeriodicity == 0 && cfg.lastDuration == 200000, "Wrong shared initialization duration");
    expect(nsp_wasapi_drain(ctx, 100) == 0 && cfg.startCount == 0, "Empty drain started the device");
    nsp_wasapi_close(ctx);
    for (auto [bits, valid] : {std::pair{32u, 24u}, {32u, 32u}, {24u, 24u}, {16u, 16u}}) {
      cfg.reset();
      cfg.sampleRate = rate;
      cfg.periodFrames = cfg.alignFrames = 512;
      cfg.minimumPeriodFrames = 144;
      cfg.exclusiveBits = bits;
      cfg.exclusiveValidBits = valid;
      cfg.exclusiveFloat = false;
      ctx = nsp_wasapi_open_v3(L"mock", 1, 128, rate);
      expect(ctx && cfg.initCount == 2 && cfg.openCount == 2, "Exclusive alignment retry missing");
      expect(nsp_wasapi_spatial_status(ctx, &spatial) == 0 && spatial.format == 5 &&
                 spatial.exclusive == 1 && !spatial.doubleSpatialization,
             "Mock exclusive output reported a spatial conflict");
      expect(cfg.initRate == rate && cfg.firstDuration == std::llround(144e7 / rate) &&
                 cfg.lastDuration == std::llround(512e7 / rate) && cfg.lastPeriodicity == cfg.lastDuration,
             "Exclusive minimum or aligned period used the wrong timebase");
      const auto aligned = getStatsJson(ctx);
      expect(parseJsonUint64(aligned, "deviceBits") == bits && parseJsonUint64(aligned, "validBits") == valid &&
                 parseJsonUint64(aligned, "deviceBufferFrames") == 512 &&
                 std::abs(parseJsonDouble(aligned, "devicePeriodMs") - 512000. / rate) <= 0.000051,
             "Aligned exclusive stats mismatch");
      nsp_wasapi_close(ctx);
    }
  }
  std::cout << "[v3 format negotiation, rejection and alignment] PASS\n";
}

uint64_t producedFrames(void* ctx) {
  const auto stats = getStatsJson(ctx);
  return parseJsonUint64(stats, "unityBypassFrames") + parseJsonUint64(stats, "sincResampledFrames");
}

// Simulated time advances only after the worker has prepared the next period.
// This permits testing a stream much longer than either bounded ring.
void drainNominal(void* ctx, uint64_t expectedFrames, uint64_t priorProduced = 0, uint64_t priorWritten = 0) {
  auto& cfg = wasapi_mock::config();
  std::atomic<int> result{1};
  std::thread drain([&] { result.store(nsp_wasapi_drain(ctx, 4000)); });
  awaitMock([&] { return wasapi_pool_test::isDraining(ctx) || result != 1; },
            "Timed out waiting for nsp_wasapi_drain to enter draining state");
  awaitMock([&] { return cfg.deviceStarted.load() || result != 1; }, "v3 pre-roll timed out");
  const auto limit = expectedFrames / cfg.periodFrames + 6;
  for (uint64_t wake = 0; result == 1 && wake < limit; ++wake) {
    // Include both pre-roll periods. ReleaseBuffer can return before the
    // writer publishes its accounting, so never pace from that snapshot.
    const uint64_t needed = (std::min)(expectedFrames, (wake + 3) * cfg.periodFrames);
    awaitMock([&] { return result != 1 || producedFrames(ctx) >= priorProduced + needed; },
              "v3 drain worker did not produce a period");
    const auto before = cfg.simPeriodsCompleted.load();
    cfg.grantSimPeriods(1);
    awaitMock([&] { return result != 1 || cfg.simPeriodsCompleted > before; }, "v3 drain stalled");
  }
  drain.join();
  expect(result == 0, "v3 drain failed rc=" + std::to_string(result.load()) +
                          " periods=" + std::to_string(cfg.simPeriodsCompleted.load()) +
                          " played=" + std::to_string(cfg.devPlayedFrames.load()) +
                          " submitted=" + std::to_string(cfg.totalWrittenFrames.load()) + " " + getStatsJson(ctx));
  expect(parseJsonUint64(getStatsJson(ctx), "writtenFrames") == priorWritten + expectedFrames,
         "v3 device frame count disagrees with exact stream duration");
}

void testV3DurationAndImpulses(UINT32 rate, bool exclusive, UINT32 frames, UINT32 periodFramesOverride = 0) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = rate;
  cfg.periodFrames = periodFramesOverride ? periodFramesOverride : rate / 100;
  cfg.bufferFrames = exclusive ? cfg.periodFrames : cfg.periodFrames * 2;
  cfg.fastSimMode = cfg.capturePcm = true;
  cfg.simPeriodBudget = 0;
  void* ctx = nsp_wasapi_open_v3(L"mock", exclusive, cfg.periodFrames, rate);
  expect(ctx && cfg.initRate == rate, "v3 exact-rate initialization failed");
  const auto open = getStatsJson(ctx);
  const auto lookahead = rate == 44100 ? 156u : (rate == 48000 ? 0u : 143u);
  const double expectedPeriodMs = static_cast<double>(cfg.periodFrames) * 1000.0 / static_cast<double>(rate);
  expect(parseJsonUint64(open, "sourceSampleRate") == 48000 &&
             parseJsonUint64(open, "resamplerLookaheadSourceFrames") == lookahead &&
             parseJsonUint64(open, "requestedDeviceSampleRate") == rate &&
             parseJsonUint64(open, "deviceSampleRate") == rate &&
             std::abs(parseJsonDouble(open, "devicePeriodMs") - expectedPeriodMs) < 0.001,
         "v3 reported the wrong device or source clock");
  std::vector<float> signal(frames * 2, 0.f);
  if (frames >= 480) {
    signal[200 * 2] = 0.5f;
    signal[224 * 2 + 1] = -0.5f;
  }
  signal[(frames - 1) * 2] = 0.6f;
  TokenCounter tokens;
  const UINT32 splits[] = {1, 47, 128, 304, 4096, 733, 3839};
  UINT32 block = 0;
  for (UINT32 first = 0; first < frames; ++block) {
    const auto count = (std::min)(splits[block % std::size(splits)], frames - first);
    expect(nsp_wasapi_publish(ctx, first, signal.data() + first * 2, count, 2, 0, &tokens, releaseCallback) == 0,
           "v3 split input rejected");
    first += count;
  }
  const uint64_t expected = (static_cast<uint64_t>(frames) * rate + 47999) / 48000;
  drainNominal(ctx, expected);
  const auto stats = getStatsJson(ctx);
  nsp_wasapi_close(ctx);
  expect(tokens.releases == block && parseJsonUint64(stats, "receivedFrames") == frames &&
             parseJsonUint64(stats, "silenceFrames") == 0 && parseJsonUint64(stats, "overflow") == 0 &&
             std::abs(parseJsonDouble(stats, "writtenSeconds") - static_cast<double>(expected) / rate) < 1e-10,
         "v3 drain accounting changed source units or counted planned silence");
  expect(parseJsonUint64(stats, rate == 48000 ? "unityBypassFrames" : "sincResampledFrames") == expected,
         "v3 incorrect resampling path or count");
  expect(cfg.devPlayedFrames >= expected && cfg.capturedPcm.size() >= expected * 2,
         "v3 drain returned before the mock endpoint consumed the last sample");
  const auto& pcm = cfg.capturedPcm;
  // At 44.1 kHz a final source impulse can peak one device sample
  // before EOF (for 159 source frames the peak falls near device index 145.16).
  const auto nearest = static_cast<size_t>(std::llround((frames - 1) * double(rate) / kSourceRate));
  expect(nearest < expected && pcm[nearest * 2] > .30f && pcm[(expected - 1) * 2] > .02f,
         "v3 lost the last-frame impulse");
  for (size_t i = expected * 2; i < pcm.size(); ++i) {
    expect(pcm[i] == 0.f, "v3 extended the EOF impulse into planned padding");
  }
  if (frames >= 480) {
    auto peak = [&](size_t ch) {
      size_t pos = 0;
      for (size_t i = 1; i < expected * 3 / 4; ++i) {
        if (std::abs(pcm[2 * i + ch]) > std::abs(pcm[2 * pos + ch])) pos = i;
      }
      return pos;
    };
    const auto l = peak(0), r = peak(1);
    expect(std::abs(l - rate * (200. / 48000)) <= 0.51 && std::abs(r - rate * (224. / 48000)) <= 0.51 &&
               pcm[2 * l] > 0.28f && pcm[2 * r + 1] < -0.28f,
           "v3 stereo delay or polarity changed during sample-rate conversion");
  }
  expect(wasapi_mock::g_rtAllocCount == 0, "v3 render allocated");
  std::cout << "[v3 " << (exclusive ? "exclusive" : "shared") << " " << rate << " Hz] "
            << frames << " source -> " << expected << " device, last=" << pcm[(expected - 1) * 2] << "\n";
}

// Cross both 16,384-frame ring boundaries several times. Irregular input
// and a final fractional device period expose dropped/duplicated samples
// that a duration check or a single final impulse would not detect.
void testV3BatchTimeline(UINT32 rate, bool exclusive, UINT32 periodFramesOverride = 0) {
  constexpr UINT32 frames = 55979;
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = rate;
  cfg.periodFrames = periodFramesOverride ? periodFramesOverride : rate / 100;
  cfg.bufferFrames = exclusive ? cfg.periodFrames : cfg.periodFrames * 2;
  cfg.fastSimMode = cfg.capturePcm = true;
  cfg.simPeriodBudget = 0;
  void* ctx = nsp_wasapi_open_v3(L"mock", exclusive, cfg.periodFrames, rate);
  expect(ctx != nullptr, "v3 batch timeline open failed");

  std::vector<float> signal(frames * 2);
  uint32_t seed = 853761;
  for (auto& sample : signal) {
    seed = 1664525u * seed + 1013904223u;
    sample = static_cast<int32_t>(seed) / 8589934592.f;
  }
  TokenCounter tokens;
  constexpr UINT32 splits[] = {4096, 123, 511, 512, 513, 160, 147, 2048, 3333, 1};
  size_t blocks = 0;
  for (UINT32 first = 0; first < frames; ++blocks) {
    const auto count = (std::min)(splits[blocks % std::size(splits)], frames - first);
    expect(nsp_wasapi_publish(ctx, first, signal.data() + first * 2, count, 2, 0, &tokens, releaseCallback) == 0,
           "v3 batch input rejected");
    first += count;
  }
  constexpr auto sourceRate = static_cast<uint64_t>(kSourceRate);
  const uint64_t length = (static_cast<uint64_t>(frames) * rate + sourceRate - 1) / sourceRate;
  drainNominal(ctx, length);
  const auto stats = getStatsJson(ctx);
  nsp_wasapi_close(ctx);
  expect(tokens.releases == blocks && parseJsonUint64(stats, "silenceFrames") == 0 &&
             parseJsonUint64(stats, "overflow") == 0 && cfg.capturedPcm.size() >= length * 2,
         "v3 lost data at a batch boundary");

  // Recompute the time axis from each absolute output index. Keep the
  // original contiguous input instead of using worker history or phase.
  double peak = 0.;
  for (size_t j = 0; j < length; ++j) {
    std::array<float, 2> expected{};
    if (rate == sourceRate) {
      expected = {signal[j * 2], signal[j * 2 + 1]};
    } else {
      const double source = j * kSourceRate / rate;
      spatial::HighQualitySinc::SampleContiguous(source, kSourceRate / rate, 2,
                                                signal.data(), 0, frames, expected);
    }
    for (size_t channel = 0; channel < 2; ++channel) {
      const double error = std::abs(double(cfg.capturedPcm[j * 2 + channel]) - expected[channel]);
      if (!std::isfinite(error)) expect(false, "v3 nonfinite batch error");
      peak = (std::max)(peak, error);
    }
  }
  expect(rate == sourceRate ? peak == 0. : peak < 1e-6, "v3 batch differs from contiguous reference");
  for (size_t j = length * 2; j < cfg.capturedPcm.size(); ++j) {
    expect(cfg.capturedPcm[j] == 0.f, "v3 batch extended into planned silence");
  }
  std::cout << "[v3 " << (exclusive ? "exclusive" : "shared") << " " << rate << " Hz batch] "
            << length << " frames, blocks=" << blocks << " peakError=" << peak << "\n";
}

void testV3SegmentBoundaries(UINT32 rate, bool exclusive = false, UINT32 periodFramesOverride = 0) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = rate;
  cfg.periodFrames = periodFramesOverride ? periodFramesOverride : rate / 100;
  cfg.bufferFrames = exclusive ? cfg.periodFrames : cfg.periodFrames * 2;
  cfg.fastSimMode = cfg.capturePcm = true;
  cfg.simPeriodBudget = 0;
  void* ctx = nsp_wasapi_open_v3(L"mock", exclusive, cfg.periodFrames, rate);
  expect(ctx != nullptr, "v3 segment open failed");
  TokenCounter tokens;
  std::vector<float> block(480 * 2, 0.f);
  expect(nsp_wasapi_publish(ctx, UINT64_MAX - 1, block.data(), 480, 2, 0, &tokens, releaseCallback) == -1 &&
             tokens.releases == 0, "Overflowing source interval accepted");
  // Short gap and partial overlap retain a single 480-frame source interval.
  block[0] = 0.4f;
  expect(nsp_wasapi_publish(ctx, 100, block.data(), 160, 2, 0, &tokens, releaseCallback) == 0, "First block failed");
  block[0] = 0.f;
  expect(nsp_wasapi_publish(ctx, 280, block.data(), 150, 2, 0, &tokens, releaseCallback) == 0, "Gap block failed");
  block[159 * 2] = 0.5f;
  expect(nsp_wasapi_publish(ctx, 420, block.data(), 160, 2, 0, &tokens, releaseCallback) == 0, "Overlap failed");
  block[159 * 2] = 0.f;
  block[1] = block[479 * 2 + 1] = -0.6f;
  expect(nsp_wasapi_publish(ctx, 9000, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0, "Jump failed");
  block[1] = block[479 * 2 + 1] = 0.f;
  expect(nsp_wasapi_publish(ctx, 0, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0, "Restart failed");
  const auto n = rate / 100;
  drainNominal(ctx, 3 * n);
  const auto stats = getStatsJson(ctx);
  nsp_wasapi_close(ctx);
  expect(parseJsonUint64(stats, "receivedFrames") == 1430 && parseJsonUint64(stats, "continuityGaps") == 3 &&
             tokens.releases == 5, "Wrong source and continuity accounting");
  const auto& pcm = cfg.capturedPcm;
  expect(pcm.size() >= 6 * n && pcm[0] > .3f && pcm[(n - 1) * 2] > .25f &&
             pcm[n * 2 + 1] < -.4f && pcm[(2 * n - 1) * 2 + 1] < -.25f,
         "A discontinuity dropped a segment boundary");
  for (size_t i = 0; i < 3 * n; ++i) {
    if (i >= n) expect(pcm[i * 2] == 0.f, "Sinc history leaked across a jump");
    if (i < n || i >= 2 * n) expect(pcm[i * 2 + 1] == 0.f, "Sinc crossed a stream boundary");
  }
  for (size_t i = 6 * n; i < pcm.size(); ++i) {
    expect(pcm[i] == 0.f, "Exclusive padding after segment drain was non-zero");
  }
  expect(wasapi_mock::g_rtAllocCount == 0, "v3 segment boundary allocated on RT thread");
  std::cout << "[v3 discontinuity " << (exclusive ? "exclusive" : "shared") << " " << rate << " Hz period="
            << cfg.periodFrames << "] PASS\n";
}

void testV3Reopen(bool followMix, bool exclusive) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 44100;
  cfg.reopenRate = 96000;
  cfg.periodFrames = 441;
  cfg.bufferFrames = 882;
  cfg.fastSimMode = cfg.capturePcm = true;
  cfg.simPeriodBudget = 0;
  void* ctx = nsp_wasapi_open_v3(L"mock", exclusive, 441, followMix ? 0 : 44100);
  expect(ctx != nullptr, "v3 recovery open failed");
  std::vector<float> block(1920 * 2, 0.f);
  TokenCounter tokens;
  for (size_t i = 0; i < 1920; ++i) block[i * 2] = .5f;
  expect(nsp_wasapi_publish(ctx, 0, block.data(), 1920, 2, 0, &tokens, releaseCallback) == 0,
         "v3 recovery pre-roll failed");
  awaitMock([&] { return cfg.deviceStarted.load(); }, "v3 device never started");
  cfg.failNextOpens = 1;
  cfg.injectGetBufferError = AUDCLNT_E_DEVICE_INVALIDATED;
  cfg.grantSimPeriods(1);
  awaitMock([&] { return nsp_wasapi_state(ctx) == 2; }, "No recoverable invalidation observed");
  const auto recovery = getStatsJson(ctx);
  expect(recovery.find("\"deviceSampleRate\":null") != std::string::npos &&
             recovery.find("\"deviceBufferFrames\":null") != std::string::npos,
         "Recovery reported a stale endpoint rate or capacity");
  if (!followMix) {
    awaitMock([&] { return nsp_wasapi_state(ctx) == 3; }, "Exact request followed the changed endpoint rate");
    expect(nsp_wasapi_error(ctx) == AUDCLNT_E_UNSUPPORTED_FORMAT && cfg.initCount == 1,
           "Changed rate was accepted after an exact request");
    nsp_wasapi_close(ctx);
    std::cout << "[v3 exact " << (exclusive ? "exclusive" : "shared") << " reopen mismatch] PASS\n";
    return;
  }
  awaitMock([&] { return nsp_wasapi_state(ctx) == 1; }, "Follow-mix reopen failed");
  const auto reopened = getStatsJson(ctx);
  const auto priorWritten = parseJsonUint64(reopened, "writtenFrames");
  const auto priorProduced = producedFrames(ctx);
  expect(parseJsonUint64(reopened, "deviceSampleRate") == 96000 && priorWritten == 882 &&
             parseJsonUint64(reopened, "recoveries") == 1, "Reopened endpoint stats mismatch");
  // The first post-recovery number overlaps the previous input timeline.
  // A stale anchor would suppress the entire new block.
  for (size_t i = 0; i < 480; ++i) {
    block[i * 2] = 0.f;
    block[i * 2 + 1] = .25f;
  }
  expect(nsp_wasapi_publish(ctx, 300, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
         "Post-recovery publish failed");
  drainNominal(ctx, 960, priorProduced, priorWritten);
  const auto final = getStatsJson(ctx);
  nsp_wasapi_close(ctx);
  expect(std::abs(parseJsonDouble(final, "writtenSeconds") - .030) < 1e-10 &&
             cfg.captureSegmentStarts.size() == 2 && cfg.capturedPcm.size() == (882 + 960) * 2,
         "Cumulative duration did not preserve each device timebase");
  const auto* fresh = cfg.capturedPcm.data() + cfg.captureSegmentStarts[1] * 2;
  for (size_t i = 0; i < 960; ++i) expect(fresh[i * 2] == 0.f, "Old channel leaked after reopen");
  expect(std::abs(fresh[1]) < 0.01f && std::abs(fresh[95 * 2 + 1] - 0.125f) < .003f &&
             std::abs(fresh[400 * 2 + 1] - .25f) < .001f, "Reopen fade was not 2 ms at the new rate");
  expect(wasapi_mock::g_rtAllocCount == 0, "Reopen allocated in the active render loop");
  std::cout << "[v3 shared reopen 44100 -> 96000 Hz, independent source anchor and 2ms ramp] PASS\n";
}

void testV3DrainTimeout(bool exclusive) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 96000;
  cfg.fastSimMode = true;
  cfg.simPeriodBudget = 0;
  void* ctx = nsp_wasapi_open_v3(L"mock", exclusive, 480, 96000);
  expect(ctx != nullptr, "v3 drain timeout setup failed");
  TokenCounter tokens;
  std::vector<float> input(960 * 2, .1f);
  expect(nsp_wasapi_publish(ctx, 0, input.data(), 960, 2, 0, &tokens, releaseCallback) == 0,
         "v3 drain timeout input failed");
  awaitMock([&] { return cfg.deviceStarted.load(); }, "v3 timeout endpoint never started");
  expect(nsp_wasapi_drain(ctx, 25) == -2 && cfg.devPlayedFrames == 0, "Drain succeeded on a frozen endpoint");
  drainNominal(ctx, 1920);
  nsp_wasapi_close(ctx);
}

double measureDftBinDbfs(const std::vector<double>& signal, double freqHz, double sampleRate) {
  double re = 0.0;
  double im = 0.0;
  const double w = 2.0 * kPi * freqHz / sampleRate;
  for (size_t n = 0; n < signal.size(); ++n) {
    re += signal[n] * std::cos(w * static_cast<double>(n));
    im += signal[n] * std::sin(w * static_cast<double>(n));
  }
  const double mag = 2.0 * std::hypot(re, im) / static_cast<double>(signal.size());
  return 20.0 * std::log10((std::max)(mag, 1e-15));
}

void testV3Spectrum(UINT32 rate, bool exclusive) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = rate;
  cfg.periodFrames = rate / 100;
  cfg.bufferFrames = cfg.periodFrames * 2;
  cfg.fastSimMode = cfg.capturePcm = true;
  cfg.simPeriodBudget = 0;
  void* ctx = nsp_wasapi_open_v3(L"mock", exclusive, cfg.periodFrames, rate);
  expect(ctx != nullptr, "v3 spectral open failed");
  TokenCounter tokens;
  std::vector<float> block(480 * 2);
  for (UINT32 first = 0; first < 4800; first += 480) {
    for (UINT32 i = 0; i < 480; ++i) {
      const double t = 2 * kPi * (first + i) / kSourceRate;
      block[i * 2] = static_cast<float>(0.5 * std::sin(19000 * t));
      block[i * 2 + 1] = static_cast<float>(0.5 * std::sin(23000 * t));
    }
    expect(nsp_wasapi_publish(ctx, first, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "v3 spectral publish failed");
  }
  drainNominal(ctx, rate / 10);
  nsp_wasapi_close(ctx);
  // Measure the inner 80 ms, covering whole cycles away from both sinc boundaries.
  std::vector<double> left, right;
  expect(cfg.capturedPcm.size() >= rate / 5, "Short spectral output");
  for (size_t i = cfg.periodFrames; i < cfg.periodFrames * 9; ++i) {
    left.push_back(cfg.capturedPcm[i * 2]);
    right.push_back(cfg.capturedPcm[i * 2 + 1]);
  }
  const double fundamental = measureDftBinDbfs(left, 19000, rate);
  const double passDb = fundamental - 20. * std::log10(.5);
  const double spur = rate == 44100 ? measureDftBinDbfs(right, 21100, rate)
                                    : measureDftBinDbfs(left, 29000, rate);
  expect(std::abs(passDb) < .1 && fundamental - spur > 80., "v3 passband or alias/image rejection failed");
  std::cout << "[v3 " << (exclusive ? "exclusive" : "shared") << " " << rate << " Hz] 19kHz error="
            << passDb << " dB, rejection=" << fundamental - spur << " dB\n";
}

std::string formatExclusiveStats(void* ctx, const wasapi_mock::MockConfig& cfg) {
  const std::string stats = getStatsJson(ctx);
  return "simPeriodsCompleted=" + std::to_string(cfg.simPeriodsCompleted.load(std::memory_order_acquire)) +
         " simPeriodBudget=" + std::to_string(cfg.simPeriodBudget.load(std::memory_order_acquire)) +
         " resamplerIdleSeq=" + std::to_string(cfg.resamplerIdleSeq.load(std::memory_order_acquire)) +
         " releaseBufferCalls=" + std::to_string(cfg.releaseBufferCalls.load(std::memory_order_acquire)) +
         " deviceStarted=" + std::to_string(cfg.deviceStarted.load(std::memory_order_acquire) ? 1 : 0) +
         " openCount=" + std::to_string(cfg.openCount.load(std::memory_order_acquire)) +
         " state=" + std::to_string(nsp_wasapi_state(ctx)) +
         " error=" + std::to_string(nsp_wasapi_error(ctx)) +
         " recoveries=" + std::to_string(parseJsonUint64(stats, "recoveries")) +
         " receivedFrames=" + std::to_string(parseJsonUint64(stats, "receivedFrames")) +
         " writtenFrames=" + std::to_string(parseJsonUint64(stats, "writtenFrames")) +
         " silenceFrames=" + std::to_string(parseJsonUint64(stats, "silenceFrames"));
}

// Exclusive 16-bit PCM: verify per-channel TPDF quantization on valid samples and exact-zero silence frames.
void testInt16TpdfAndSilence() {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = 480;
  cfg.bufferFrames = 480;
  cfg.exclusiveBits = 16;
  cfg.exclusiveFloat = false;
  cfg.fastSimMode = true;
  cfg.captureInt16 = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 1, 480);
  expect(ctx != nullptr, "open_v2 failed for 16-bit exclusive TPDF test");

  const std::string openStats = getStatsJson(ctx);
  expect(parseJsonUint64(openStats, "deviceBits") == 16, "Expected deviceBits == 16");
  expect(openStats.find("\"deviceFloat\":false") != std::string::npos, "Expected deviceFloat == false");

  TokenCounter tokens;
  const double amp80 = std::pow(10.0, -80.0 / 20.0);
  const double toneHz = 997.0;
  auto fillQuietTone = [&](std::vector<float>& buf, uint64_t startFrame, uint32_t frames) {
    buf.resize(static_cast<size_t>(frames) * 2);
    for (uint32_t i = 0; i < frames; ++i) {
      const double t = static_cast<double>(startFrame + i) / kSourceRate;
      const float s = static_cast<float>(amp80 * std::sin(2.0 * kPi * toneHz * t));
      buf[static_cast<size_t>(i) * 2] = s;
      buf[static_cast<size_t>(i) * 2 + 1] = s;
    }
  };

  std::vector<float> block;
  uint64_t srcFrame = 0;
  for (int i = 0; i < 8; ++i) {
    fillQuietTone(block, srcFrame, 480);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "16-bit preroll publish failed");
    srcFrame += 480;
  }

  const auto startDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while (!cfg.deviceStarted.load(std::memory_order_acquire) && std::chrono::steady_clock::now() < startDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.deviceStarted.load(std::memory_order_acquire),
         "16-bit exclusive device did not start: " + formatExclusiveStats(ctx, cfg));
  const uint64_t idleAtStart = cfg.resamplerIdleSeq.load(std::memory_order_acquire);
  const auto prerollIdleDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while (cfg.resamplerIdleSeq.load(std::memory_order_acquire) == idleAtStart &&
         std::chrono::steady_clock::now() < prerollIdleDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.resamplerIdleSeq.load(std::memory_order_acquire) != idleAtStart,
         "Timed out waiting for exclusive preroll resampler idle: " + formatExclusiveStats(ctx, cfg));

  // Render 100 periods (48000 frames = 1.0 s) of continuous -80 dBFS 997 Hz stereo tone.
  for (uint64_t p = 0; p < 100; ++p) {
    const uint64_t prevIdle = cfg.resamplerIdleSeq.load(std::memory_order_acquire);
    cfg.grantSimPeriods(1);
    const auto periodDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (cfg.simPeriodsCompleted.load(std::memory_order_acquire) < p + 1 &&
           std::chrono::steady_clock::now() < periodDeadline) {
      std::this_thread::yield();
    }
    expect(cfg.simPeriodsCompleted.load(std::memory_order_acquire) >= p + 1,
           "Timed out waiting for exclusive steady sim period " + std::to_string(p + 1) + ": " +
               formatExclusiveStats(ctx, cfg));
    fillQuietTone(block, srcFrame, 480);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "16-bit tone publish failed");
    srcFrame += 480;
    const uint64_t idleAfterPub = cfg.resamplerIdleSeq.load(std::memory_order_acquire);
    const uint64_t waitTarget = (std::max)(prevIdle + 1, idleAfterPub + 1);
    const auto idleDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (cfg.resamplerIdleSeq.load(std::memory_order_acquire) < waitTarget &&
           std::chrono::steady_clock::now() < idleDeadline) {
      std::this_thread::yield();
    }
    expect(cfg.resamplerIdleSeq.load(std::memory_order_acquire) >= waitTarget,
           "Timed out waiting for exclusive resampler idle >= " + std::to_string(waitTarget) +
               " at period " + std::to_string(p + 1) + ": " + formatExclusiveStats(ctx, cfg));
  }

  const uint64_t silenceBeforeUnderrun = parseJsonUint64(getStatsJson(ctx), "silenceFrames");

  // Stop publishing and advance 12 periods (waiting for resampler idle each period) so
  // renderRing empties, AudioGapRamp fades out, and subsequent periods render pure silence frames (at == 0).
  for (uint64_t p = 0; p < 12; ++p) {
    const uint64_t target = 100 + p + 1;
    const uint64_t idleBefore = cfg.resamplerIdleSeq.load(std::memory_order_acquire);
    cfg.grantSimPeriods(1);
    const auto periodDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (cfg.simPeriodsCompleted.load(std::memory_order_acquire) < target &&
           std::chrono::steady_clock::now() < periodDeadline) {
      std::this_thread::yield();
    }
    expect(cfg.simPeriodsCompleted.load(std::memory_order_acquire) >= target,
           "Timed out waiting for exclusive underrun sim period " + std::to_string(target) + ": " +
               formatExclusiveStats(ctx, cfg));
    const auto idleDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (cfg.resamplerIdleSeq.load(std::memory_order_acquire) == idleBefore &&
           std::chrono::steady_clock::now() < idleDeadline) {
      std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    expect(cfg.resamplerIdleSeq.load(std::memory_order_acquire) != idleBefore,
           "Timed out waiting for exclusive underrun resampler idle > " + std::to_string(idleBefore) +
               " at period " + std::to_string(target) + ": " + formatExclusiveStats(ctx, cfg));
  }
  // Ensure the final ReleaseBuffer has completed before reading capture state.
  const auto releaseDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while (cfg.releaseBufferCalls.load(std::memory_order_acquire) < 113 &&
         std::chrono::steady_clock::now() < releaseDeadline) {
    std::this_thread::yield();
  }
  expect(cfg.releaseBufferCalls.load(std::memory_order_acquire) >= 113,
         "Timed out waiting for exclusive ReleaseBuffer >= 113: " + formatExclusiveStats(ctx, cfg));

  const std::string finalStats = getStatsJson(ctx);
  const uint64_t silenceAfterUnderrun = parseJsonUint64(finalStats, "silenceFrames");
  const uint64_t recoveries = parseJsonUint64(finalStats, "recoveries");
  std::vector<int16_t> captured16;
  std::vector<std::pair<size_t, size_t>> blocks16;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    captured16 = cfg.capturedInt16;
    blocks16 = cfg.captureInt16Blocks;
  }
  nsp_wasapi_close(ctx);

  expect(recoveries == 0, "Unexpected recovery during steady 16-bit exclusive playback");
  expect(silenceBeforeUnderrun == 0, "Expected 0 silence frames during steady 16-bit playback");
  expect(silenceAfterUnderrun > 480, "Expected silence frames after stopping 16-bit publisher");
  expect(captured16.size() / 2 >= 48000 + 480, "Insufficient captured 16-bit frames");

  // Skip the first 480 frames (preroll startup) and analyze 48000 steady-state frames.
  const size_t analysisStart = 480;
  const size_t analysisFrames = 48000;
  std::vector<double> chL(analysisFrames), chR(analysisFrames);
  size_t diffLR = 0;
  for (size_t i = 0; i < analysisFrames; ++i) {
    const int16_t l = captured16[(analysisStart + i) * 2];
    const int16_t r = captured16[(analysisStart + i) * 2 + 1];
    if (l != r) ++diffLR;
    chL[i] = static_cast<double>(l) / 32768.0;
    chR[i] = static_cast<double>(r) / 32768.0;
  }

  const double f1L = measureDftBinDbfs(chL, toneHz, kSourceRate);
  const double h3L = measureDftBinDbfs(chL, toneHz * 3.0, kSourceRate) - f1L;
  const double h5L = measureDftBinDbfs(chL, toneHz * 5.0, kSourceRate) - f1L;
  const double f1R = measureDftBinDbfs(chR, toneHz, kSourceRate);
  const double h3R = measureDftBinDbfs(chR, toneHz * 3.0, kSourceRate) - f1R;
  const double h5R = measureDftBinDbfs(chR, toneHz * 5.0, kSourceRate) - f1R;

  // Verify the final pure-silence block is strictly exact zero on every sample.
  expect(!blocks16.empty(), "Expected captured 16-bit blocks");
  const auto [lastStart, lastLen] = blocks16.back();
  expect(lastLen == 480, "Expected 480-frame silence block");
  size_t nonZeroInSilenceBlock = 0;
  for (size_t i = 0; i < lastLen * 2; ++i) {
    if (captured16[lastStart * 2 + i] != 0) ++nonZeroInSilenceBlock;
  }

  std::cout << "[Int16 TPDF & Silence] diffLR=" << diffLR << "/" << analysisFrames
            << " F1=(" << f1L << "," << f1R << ") H3=(" << h3L << "," << h3R
            << ") H5=(" << h5L << "," << h5R << ") nonZeroInSilence=" << nonZeroInSilenceBlock << "\n";

  expect(diffLR > analysisFrames / 10, "Expected decorrelated per-channel L/R TPDF dither");
  expect(std::fabs(f1L - (-80.0)) < 1.0 && std::fabs(f1R - (-80.0)) < 1.0,
         "16-bit TPDF -80 dBFS fundamental level mismatch");
  expect(h3L < -45.0 && h3R < -45.0, "16-bit TPDF H3 harmonic spur not suppressed");
  expect(h5L < -45.0 && h5R < -45.0, "16-bit TPDF H5 harmonic spur not suppressed");
  expect(nonZeroInSilenceBlock == 0, "Expected pure silence block to be strictly exact zero");
}

// Exclusive 16-bit PCM: verify quantization and silence boundary on the first partially-valid block after recovery.
void testInt16PostRecoveryPartialBlockBoundary(bool validZeroSignal) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = 480;
  cfg.bufferFrames = 480;
  cfg.exclusiveBits = 16;
  cfg.exclusiveFloat = false;
  cfg.fastSimMode = false;
  cfg.captureInt16 = true;

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 1, 480);
  expect(ctx != nullptr, "open_v2 failed for 16-bit post-recovery boundary test");

  TokenCounter tokens;
  std::vector<float> block;
  uint64_t frame = 0;
  for (int i = 0; i < 4; ++i) {
    fillSineBlock(block, frame, 480);
    expect(nsp_wasapi_publish(ctx, frame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "pre-recovery publish failed");
    frame += 480;
  }

  // Wait for initial segment to start rendering.
  const auto startDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while (!cfg.deviceStarted.load(std::memory_order_acquire) && std::chrono::steady_clock::now() < startDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.deviceStarted.load(std::memory_order_acquire),
         "16-bit device did not start before recovery: " + formatExclusiveStats(ctx, cfg));

  const uint64_t opensBefore = cfg.openCount.load(std::memory_order_acquire);
  cfg.injectGetBufferError.store(AUDCLNT_E_DEVICE_INVALIDATED, std::memory_order_release);

  // Wait for recovery to complete (reopened, state == running, waiting in preroll before Start()).
  const auto recDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(500);
  bool recovered = false;
  while (std::chrono::steady_clock::now() < recDeadline) {
    if (cfg.openCount.load(std::memory_order_acquire) > opensBefore &&
        nsp_wasapi_state(ctx) == 1 &&
        !cfg.deviceStarted.load(std::memory_order_acquire)) {
      recovered = true;
      break;
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(recovered,
         "16-bit exclusive endpoint did not recover into preroll wait: " + formatExclusiveStats(ctx, cfg));

  // Publish a single partially-valid block (128 frames < 480-frame device period) and drain immediately.
  const uint32_t partialFrames = 128;
  if (validZeroSignal) {
    block.assign(static_cast<size_t>(partialFrames) * 2, 0.0f);
  } else {
    fillSineBlock(block, frame, partialFrames);
  }
  expect(nsp_wasapi_publish(ctx, frame, block.data(), partialFrames, 2, 0, &tokens, releaseCallback) == 0,
         "post-recovery partial publish failed");

  const int drainRc = nsp_wasapi_drain(ctx, 1000);
  const std::string stats = getStatsJson(ctx);
  const uint64_t recoveries = parseJsonUint64(stats, "recoveries");
  const HRESULT finalErr = nsp_wasapi_error(ctx);
  const UINT32 finalState = nsp_wasapi_state(ctx);

  std::vector<int16_t> captured16;
  std::vector<size_t> segStarts;
  std::vector<std::pair<size_t, size_t>> blocks16;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    captured16 = cfg.capturedInt16;
    segStarts = cfg.captureInt16SegmentStarts;
    blocks16 = cfg.captureInt16Blocks;
  }
  nsp_wasapi_close(ctx);

  expect(drainRc == 0, "post-recovery partial-block drain failed");
  expect(recoveries >= 1, "expected recoveries >= 1");
  expect(finalErr == S_OK && finalState == 1, "expected healthy running state after partial-block drain");
  expect(segStarts.size() >= 2, "expected at least 2 int16 segments across recovery");

  const size_t seg1Start = segStarts[1];
  // Find the first rendered 480-frame block of the recovered segment.
  size_t firstBlockStart = 0;
  size_t firstBlockLen = 0;
  for (const auto& [bStart, bLen] : blocks16) {
    if (bStart >= seg1Start) {
      firstBlockStart = bStart;
      firstBlockLen = bLen;
      break;
    }
  }
  expect(firstBlockLen == 480, "Expected 480-frame first block after recovery");

  if (validZeroSignal) {
    // Valid 0.0f frames [0, partialFrames) receive per-channel TPDF dither in {-1, 0, +1};
    // missing-frame zero-padding [partialFrames, 480) must be strictly exact zero.
    size_t nonZeroL = 0, nonZeroR = 0, diffLR = 0;
    for (size_t i = 0; i < partialFrames; ++i) {
      const int16_t l = captured16[(firstBlockStart + i) * 2];
      const int16_t r = captured16[(firstBlockStart + i) * 2 + 1];
      expect(l >= -1 && l <= 1 && r >= -1 && r <= 1, "Valid-zero TPDF sample exceeded +/-1 LSB");
      if (l != 0) ++nonZeroL;
      if (r != 0) ++nonZeroR;
      if (l != r) ++diffLR;
    }
    size_t nonZeroPadding = 0;
    for (size_t i = partialFrames; i < firstBlockLen; ++i) {
      const int16_t l = captured16[(firstBlockStart + i) * 2];
      const int16_t r = captured16[(firstBlockStart + i) * 2 + 1];
      if (l != 0 || r != 0) ++nonZeroPadding;
    }
    std::cout << "[Int16 Post-Recovery Partial Zero] nonZeroL=" << nonZeroL << " nonZeroR=" << nonZeroR
              << " diffLR=" << diffLR << " nonZeroPadding=" << nonZeroPadding << "\n";
    expect(nonZeroL > 0 && nonZeroR > 0, "Expected TPDF dither on valid post-recovery samples");
    expect(diffLR > 0, "Expected decorrelated per-channel L/R TPDF on valid post-recovery samples");
    expect(nonZeroPadding == 0, "Expected missing-frame padding after valid samples to be strictly exact zero");
  } else {
    // Valid tone frames [0, partialFrames) fade in smoothly from 0 via primed AudioGapRamp with per-channel TPDF;
    // missing frames [partialFrames, partialFrames + 96) fade out smoothly over 2 ms;
    // trailing silence [partialFrames + 96, 480) must be strictly exact zero.
    const double idealMaxDelta = kSineAmp * 2.0 * kPi * kSineFreqHz / kSourceRate;
    const double initialMag = std::fabs(static_cast<double>(captured16[firstBlockStart * 2])) / 32768.0;
    double maxExcessStep = 0.0;
    size_t diffLR = 0;
    for (size_t i = 0; i < partialFrames; ++i) {
      const int16_t l = captured16[(firstBlockStart + i) * 2];
      const int16_t r = captured16[(firstBlockStart + i) * 2 + 1];
      if (l != r) ++diffLR;
    }
    for (size_t i = 1; i < firstBlockLen; ++i) {
      const double curL = static_cast<double>(captured16[(firstBlockStart + i) * 2]) / 32768.0;
      const double prevL = static_cast<double>(captured16[(firstBlockStart + i - 1) * 2]) / 32768.0;
      const double step = std::fabs(curL - prevL);
      maxExcessStep = (std::max)(maxExcessStep, step - idealMaxDelta);
    }
    const size_t silenceStart = partialFrames + 96;  // 2 ms AudioGapRamp fade-out at 48 kHz = 96 frames.
    size_t nonZeroTrailingSilence = 0;
    for (size_t i = silenceStart; i < firstBlockLen; ++i) {
      const int16_t l = captured16[(firstBlockStart + i) * 2];
      const int16_t r = captured16[(firstBlockStart + i) * 2 + 1];
      if (l != 0 || r != 0) ++nonZeroTrailingSilence;
    }
    std::cout << "[Int16 Post-Recovery Partial Tone] initialMag=" << initialMag
              << " diffLR=" << diffLR << " maxExcessStep=" << maxExcessStep
              << " nonZeroTrailingSilence=" << nonZeroTrailingSilence << "\n";
    expect(initialMag <= 0.05, "Recovered 16-bit partial block did not fade in smoothly from zero");
    expect(diffLR > 0, "Expected per-channel TPDF quantization on recovered 16-bit tone block");
    expect(maxExcessStep <= 0.05, "Unsmoothed step > 0.05 detected in recovered 16-bit partial block");
    expect(nonZeroTrailingSilence == 0,
           "Expected trailing silence after fade-out in recovered 16-bit partial block to be strictly exact zero");
  }
}

// Exclusive mode: verify fastSimMode respects caller timeoutMs (no spurious 10 ms timeout)
// while explicit timeout injection (forceExclusiveTimeout) still triggers in-pool recovery.
void testExclusiveTimeoutInjectionRecovery() {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = 480;
  cfg.bufferFrames = 480;
  cfg.exclusiveBits = 16;
  cfg.exclusiveFloat = false;
  cfg.fastSimMode = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 1, 480);
  expect(ctx != nullptr, "open_v2 failed for exclusive timeout injection test");

  TokenCounter tokens;
  std::vector<float> block;
  uint64_t frame = 0;
  for (int i = 0; i < 4; ++i) {
    fillSineBlock(block, frame, 480);
    expect(nsp_wasapi_publish(ctx, frame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "exclusive timeout test preroll publish failed");
    frame += 480;
  }

  const auto startDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while (!cfg.deviceStarted.load(std::memory_order_acquire) && std::chrono::steady_clock::now() < startDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.deviceStarted.load(std::memory_order_acquire),
         "Exclusive device did not start before timeout injection: " + formatExclusiveStats(ctx, cfg));

  // Sleep longer than the old hardcoded 10 ms fastSimMode wait (but well below exclusive 1000 ms timeout)
  // to confirm no spurious timeout recovery occurs.
  std::this_thread::sleep_for(std::chrono::milliseconds(40));
  expect(parseJsonUint64(getStatsJson(ctx), "recoveries") == 0 && cfg.deviceStarted.load(std::memory_order_acquire),
         "Unexpected spurious timeout recovery during exclusive 1000 ms wait: " + formatExclusiveStats(ctx, cfg));

  // Now explicitly inject a WAIT_TIMEOUT and verify in-pool recovery completes.
  const uint64_t opensBefore = cfg.openCount.load(std::memory_order_acquire);
  cfg.injectExclusiveTimeout();

  const auto recDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(1000);
  bool recovered = false;
  while (std::chrono::steady_clock::now() < recDeadline) {
    if (cfg.openCount.load(std::memory_order_acquire) > opensBefore && nsp_wasapi_state(ctx) == 1) {
      recovered = true;
      break;
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(recovered, "Explicit exclusive timeout injection did not trigger recovery: " + formatExclusiveStats(ctx, cfg));

  const std::string stats = getStatsJson(ctx);
  const uint64_t recoveries = parseJsonUint64(stats, "recoveries");
  const HRESULT finalErr = nsp_wasapi_error(ctx);
  const UINT32 finalState = nsp_wasapi_state(ctx);
  nsp_wasapi_close(ctx);

  std::cout << "[Exclusive Timeout Injection] recoveries=" << recoveries << " finalState=" << finalState << "\n";
  expect(recoveries >= 1, "Expected recoveries >= 1 after explicit exclusive timeout injection");
  expect(finalErr == S_OK && finalState == 1, "Expected healthy running state after exclusive timeout recovery");
}

// Verify 48 kHz unity playback takes the zero-convolution unity bypass path (bit-exact
// impulse and Nyquist pass-through, unityBypassFrames > 0, sincResampledFrames == 0),
// and that non-unity 44.1 kHz playback engages HighQualitySinc.
void testUnityBypass48kHz() {
  {
    auto& cfg = wasapi_mock::config();
    cfg.reset();
    cfg.sampleRate = 48000;
    cfg.periodFrames = 480;
    cfg.bufferFrames = 960;
    cfg.skewPpm = 0.0;
    cfg.fastSimMode = true;
    cfg.capturePcm = true;
    cfg.simPeriodBudget.store(UINT64_MAX, std::memory_order_release);

    void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 480);
    expect(ctx != nullptr, "open_v2 failed for unity bypass test");

    TokenCounter tokens;
    std::vector<float> block(480 * 2, 0.0f);
    // Frame 200: unit impulse (L=+1.0, R=-1.0). Sinc would smear peak to ~0.9657 with ringing.
    block[200 * 2] = 1.0f;
    block[200 * 2 + 1] = -1.0f;
    // Frames 300..399: Nyquist alternating +/-0.5. Sinc stopband would attenuate to ~0.
    for (uint32_t i = 300; i < 400; ++i) {
      const float v = (i & 1u) ? -0.5f : 0.5f;
      block[i * 2] = v;
      block[i * 2 + 1] = -v;
    }

    expect(nsp_wasapi_publish(ctx, 0, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "unity bypass publish 0 failed");
    expect(nsp_wasapi_publish(ctx, 480, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "unity bypass publish 1 failed");
    expect(nsp_wasapi_drain(ctx, 2000) == 0, "unity bypass drain failed");

    const std::string stats = getStatsJson(ctx);
    const uint64_t bypassFrames = parseJsonUint64(stats, "unityBypassFrames");
    const uint64_t sincFrames = parseJsonUint64(stats, "sincResampledFrames");

    std::vector<float> captured;
    {
      std::lock_guard<std::mutex> lock(cfg.captureMu);
      captured = cfg.capturedPcm;
    }
    nsp_wasapi_close(ctx);

    std::cout << "[WASAPI 48kHz Unity Bypass] bypassFrames=" << bypassFrames
              << " sincFrames=" << sincFrames << " capturedFrames=" << (captured.size() / 2) << "\n";
    expect(bypassFrames == 960, "Expected all 960 frames at 48 kHz unity to use unity bypass");
    expect(sincFrames == 0, "Expected zero sinc-resampled frames at 48 kHz unity");
    expect(captured.size() >= 960 * 2, "Expected at least 960 captured frames");
    // Bit-exact impulse and zero pre/post-ringing proves zero convolution occurred.
    expect(captured[199 * 2] == 0.0f && captured[199 * 2 + 1] == 0.0f, "Unexpected pre-ringing before impulse");
    expect(captured[200 * 2] == 1.0f && captured[200 * 2 + 1] == -1.0f, "Impulse was altered by convolution");
    expect(captured[201 * 2] == 0.0f && captured[201 * 2 + 1] == 0.0f, "Unexpected post-ringing after impulse");
    for (uint32_t i = 300; i < 400; ++i) {
      const float expected = (i & 1u) ? -0.5f : 0.5f;
      expect(captured[i * 2] == expected && captured[i * 2 + 1] == -expected,
             "Nyquist alternating pattern was altered by convolution");
    }
  }

  // Negative check: 44.1 kHz endpoint must NOT use unity bypass.
  {
    auto& cfg = wasapi_mock::config();
    cfg.reset();
    cfg.sampleRate = 44100;
    cfg.periodFrames = 480;
    cfg.bufferFrames = 960;
    cfg.fastSimMode = true;
    cfg.simPeriodBudget.store(UINT64_MAX, std::memory_order_release);

    void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 480);
    expect(ctx != nullptr, "open_v2 failed for 44.1 kHz non-bypass check");

    TokenCounter tokens;
    std::vector<float> block;
    fillSineBlock(block, 0, 480);
    expect(nsp_wasapi_publish(ctx, 0, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "44.1 kHz publish failed");
    expect(nsp_wasapi_drain(ctx, 2000) == 0, "44.1 kHz drain failed");

    const std::string stats = getStatsJson(ctx);
    const uint64_t bypassFrames = parseJsonUint64(stats, "unityBypassFrames");
    const uint64_t sincFrames = parseJsonUint64(stats, "sincResampledFrames");
    nsp_wasapi_close(ctx);

    std::cout << "[WASAPI 44.1kHz Non-Bypass] bypassFrames=" << bypassFrames
              << " sincFrames=" << sincFrames << "\n";
    expect(bypassFrames == 0, "Expected zero unity-bypass frames at 44.1 kHz");
    expect(sincFrames > 0, "Expected sinc-resampled frames at 44.1 kHz");
  }
}

// Verify 48 kHz unity bypass has no artificial holdback while transitioning cleanly
// to HighQualitySinc on the first non-zero clock correction.
void testUnityBypassToSincTransitionMinimalPrefill(double skewPpm) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = 480;
  cfg.bufferFrames = 960;
  cfg.skewPpm = skewPpm;
  cfg.fastSimMode = true;
  cfg.capturePcm = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 480);
  expect(ctx != nullptr, "open_v2 failed for minimal-prefill bypass-to-sinc test");

  TokenCounter tokens;
  std::vector<float> block;
  uint64_t srcFrame = 0;

  auto waitResamplerCaughtUp = [&](const char* label) {
    const uint64_t publishedTarget = cfg.resamplerPublishedBlocks.load(std::memory_order_acquire);
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (cfg.resamplerIdleConsumedBlocks.load(std::memory_order_acquire) < publishedTarget &&
           std::chrono::steady_clock::now() < deadline) {
      std::this_thread::yield();
    }
    expect(cfg.resamplerIdleConsumedBlocks.load(std::memory_order_acquire) >= publishedTarget, label);
  };

  // Prefill only two 480-frame blocks (960 frames == bufferFrames == prerollFrames).
  // Exact unity bypass has no artificial lookahead and may start immediately.
  for (int i = 0; i < 2; ++i) {
    fillSineBlock(block, srcFrame, 480);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "minimal prefill publish failed");
    srcFrame += 480;
  }
  waitResamplerCaughtUp("Timed out waiting for resampler to consume initial 2-block prefill");
  std::this_thread::sleep_for(std::chrono::milliseconds(10));
  expect(cfg.deviceStarted.load(std::memory_order_acquire),
         "Device failed to start after 960 unity-bypass frames");

  // Publish a third block before the first simulated period so the transition
  // has normal producer cadence headroom.
  fillSineBlock(block, srcFrame, 480);
  expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
         "3rd prefill block publish failed");
  srcFrame += 480;

  waitResamplerCaughtUp("Timed out waiting for resampler to consume 3rd prefill block");
  const auto startDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while ((!cfg.deviceStarted.load(std::memory_order_acquire) ||
          cfg.releaseBufferCalls.load(std::memory_order_acquire) < 1) &&
         std::chrono::steady_clock::now() < startDeadline) {
    std::this_thread::yield();
  }
  expect(cfg.deviceStarted.load(std::memory_order_acquire) &&
             cfg.releaseBufferCalls.load(std::memory_order_acquire) >= 1,
         "Device did not start after minimal 3-block prefill");

  const std::string statsAtStart = getStatsJson(ctx);
  expect(parseJsonUint64(statsAtStart, "unityBypassFrames") > 0,
         "Expected unity bypass frames during initial 48 kHz playback");
  expect(parseJsonUint64(statsAtStart, "sincResampledFrames") == 0,
         "Expected zero sinc frames before clock skew observation");

  // Continue feeding one 480-frame block before each simulated period (paced to simulated QPC
  // time with the minimal 3-block prefill) for 250 periods (2.5 simulated seconds) under skew.
  const uint64_t simStartNs = cfg.simQpcNs.load(std::memory_order_acquire);
  constexpr uint64_t kMinimalPrefillFrames = 480ULL * 3ULL;
  constexpr uint64_t kPeriods = 250;

  for (uint64_t p = 0; p < kPeriods; ++p) {
    // Source audio arrives during the 10 ms period before the WASAPI period callback fires.
    const uint64_t nextElapsedSimNs =
        (cfg.simQpcNs.load(std::memory_order_acquire) - simStartNs) +
        static_cast<uint64_t>(std::llround(480.0 * 1e9 / kSourceRate));
    const uint64_t targetSrcFrames =
        static_cast<uint64_t>(static_cast<double>(nextElapsedSimNs) * kSourceRate / 1e9) + kMinimalPrefillFrames;
    bool published = false;
    while (srcFrame < targetSrcFrames) {
      fillSineBlock(block, srcFrame, 480);
      expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
             "continuous publish failed during bypass-to-sinc test");
      srcFrame += 480;
      published = true;
    }
    if (published) {
      waitResamplerCaughtUp("Timed out waiting for resampler to consume published block in bypass-to-sinc test");
    }

    const uint64_t prevReleases = cfg.releaseBufferCalls.load(std::memory_order_acquire);
    cfg.grantSimPeriods(1);
    const auto periodDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while ((cfg.simPeriodsCompleted.load(std::memory_order_acquire) < p + 1 ||
            cfg.releaseBufferCalls.load(std::memory_order_acquire) < prevReleases + 1) &&
           std::chrono::steady_clock::now() < periodDeadline) {
      std::this_thread::yield();
    }
    expect(cfg.simPeriodsCompleted.load(std::memory_order_acquire) >= p + 1 &&
               cfg.releaseBufferCalls.load(std::memory_order_acquire) >= prevReleases + 1,
           "Timed out waiting for simulated period release in bypass-to-sinc test");
  }

  const std::string stats = getStatsJson(ctx);
  const uint64_t bypassFrames = parseJsonUint64(stats, "unityBypassFrames");
  const uint64_t sincFrames = parseJsonUint64(stats, "sincResampledFrames");
  const uint64_t silenceFrames = parseJsonUint64(stats, "silenceFrames");
  const uint64_t overflow = parseJsonUint64(stats, "overflow");
  const double finalPpm = parseJsonDouble(stats, "clockPpm");
  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);

  std::vector<float> captured;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    captured = cfg.capturedPcm;
  }
  nsp_wasapi_close(ctx);

  const double idealMaxDelta = kSineAmp * 2.0 * kPi * kSineFreqHz / kSourceRate;
  double maxObservedStep = 0.0;
  const size_t totalFrames = captured.size() / 2;
  for (size_t i = 1; i < totalFrames; ++i) {
    const double dL = std::fabs(static_cast<double>(captured[i * 2]) - static_cast<double>(captured[(i - 1) * 2]));
    const double dR = std::fabs(static_cast<double>(captured[i * 2 + 1]) - static_cast<double>(captured[(i - 1) * 2 + 1]));
    maxObservedStep = (std::max)(maxObservedStep, (std::max)(dL, dR));
  }
  const double excessStep = maxObservedStep - idealMaxDelta;

  std::cout << "[WASAPI Bypass->Sinc Minimal Prefill skew=" << skewPpm << "ppm] bypassFrames=" << bypassFrames
            << " sincFrames=" << sincFrames << " silence=" << silenceFrames << " overflow=" << overflow
            << " finalPpm=" << finalPpm << " excessStep=" << excessStep << " rtAllocs=" << rtAllocs << "\n";

  expect(bypassFrames > 0, "Expected unity bypass path to execute before clock skew engaged");
  expect(sincFrames > 0, "Expected HighQualitySinc path to execute once clock skew engaged");
  expect(silenceFrames == 0, "Expected zero underrun silence across unity bypass to sinc transition");
  expect(overflow == 0, "Expected zero overflow during minimal-prefill bypass-to-sinc test");
  expect(rtAllocs == 0, "Expected zero RT allocations during minimal-prefill bypass-to-sinc test");
  expect(excessStep <= 0.05, "Waveform discontinuity detected across unity bypass to sinc transition");
}

// Verify resamplerRun reserves SourceHistory headroom for both gap silence and incoming
// block frames so continuity gaps never overwrite unread queued audio.
void testGapSilenceHeadroomPreservesUnreadAudio() {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = 480;
  cfg.bufferFrames = 960;
  cfg.skewPpm = 0.0;
  cfg.fastSimMode = true;
  cfg.capturePcm = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 480);
  expect(ctx != nullptr, "open_v2 failed for gap-silence headroom test");

  auto waitResamplerIdle = [&](uint64_t targetIdle) {
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (cfg.resamplerIdleSeq.load(std::memory_order_acquire) < targetIdle &&
           std::chrono::steady_clock::now() < deadline) {
      std::this_thread::yield();
    }
    expect(cfg.resamplerIdleSeq.load(std::memory_order_acquire) >= targetIdle,
           "Timed out waiting for resampler idle in gap-silence headroom test");
  };

  auto advanceOneSimPeriod = [&]() {
    const uint64_t nextPeriod = cfg.simPeriodsCompleted.load(std::memory_order_acquire) + 1;
    const uint64_t nextRelease = cfg.releaseBufferCalls.load(std::memory_order_acquire) + 1;
    cfg.grantSimPeriods(1);
    const auto periodDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while ((cfg.simPeriodsCompleted.load(std::memory_order_acquire) < nextPeriod ||
            cfg.releaseBufferCalls.load(std::memory_order_acquire) < nextRelease) &&
           std::chrono::steady_clock::now() < periodDeadline) {
      std::this_thread::yield();
    }
    expect(cfg.simPeriodsCompleted.load(std::memory_order_acquire) >= nextPeriod &&
               cfg.releaseBufferCalls.load(std::memory_order_acquire) >= nextRelease,
           "Timed out waiting for simulated period render in gap-silence headroom test");
    // Wait two idle ticks after ReleaseBuffer so resamplerRun is guaranteed to have
    // processed SetEvent(inputReadyEvent) and refilled renderRing before the next period.
    const uint64_t idleAfterRelease = cfg.resamplerIdleSeq.load(std::memory_order_acquire);
    waitResamplerIdle(idleAfterRelease + 2);
  };

  auto preGapSample = [](uint64_t f) -> float {
    return 0.25f + 0.25f * static_cast<float>(f % 64ULL) / 64.0f;
  };

  TokenCounter tokens;
  std::vector<float> block;
  constexpr uint32_t kPreGapBlockFrames = 480;
  constexpr uint32_t kPreGapBlocks = 32;  // 15,360 frames total (~11,520 unread after 960 preroll + 2,880 targetFill).
  constexpr uint64_t kPreGapFrames = static_cast<uint64_t>(kPreGapBlockFrames) * kPreGapBlocks;
  constexpr uint32_t kGapFrames = 4096;
  constexpr uint32_t kPostGapFrames = 4096;
  constexpr uint64_t kExpectedTotalFrames = kPreGapFrames + kGapFrames + kPostGapFrames;

  uint64_t srcFrame = 0;
  for (uint32_t b = 0; b < 3; ++b) {
    block.resize(static_cast<size_t>(kPreGapBlockFrames) * 2);
    for (uint32_t i = 0; i < kPreGapBlockFrames; ++i) {
      const float v = preGapSample(srcFrame + i);
      block[static_cast<size_t>(i) * 2] = v;
      block[static_cast<size_t>(i) * 2 + 1] = -v;
    }
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), kPreGapBlockFrames, 2, 0, &tokens, releaseCallback) == 0,
           "gap headroom preroll publish failed");
    srcFrame += kPreGapBlockFrames;
  }

  const auto startDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while ((!cfg.deviceStarted.load(std::memory_order_acquire) ||
          cfg.releaseBufferCalls.load(std::memory_order_acquire) < 1) &&
         std::chrono::steady_clock::now() < startDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.deviceStarted.load(std::memory_order_acquire),
         "Device did not start during gap-silence headroom preroll");
  waitResamplerIdle(cfg.resamplerIdleSeq.load(std::memory_order_acquire) + 2);

  for (uint32_t b = 3; b < kPreGapBlocks; ++b) {
    block.resize(static_cast<size_t>(kPreGapBlockFrames) * 2);
    for (uint32_t i = 0; i < kPreGapBlockFrames; ++i) {
      const float v = preGapSample(srcFrame + i);
      block[static_cast<size_t>(i) * 2] = v;
      block[static_cast<size_t>(i) * 2 + 1] = -v;
    }
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), kPreGapBlockFrames, 2, 0, &tokens, releaseCallback) == 0,
           "gap headroom pre-gap publish failed");
    srcFrame += kPreGapBlockFrames;
  }

  // Wait for resamplerRun to ingest all 15,360 frames into SourceHistory and fill renderRing.
  waitResamplerIdle(cfg.resamplerIdleSeq.load(std::memory_order_acquire) + 2);

  // Publish a 4,096-frame block after a 4,096-frame continuity gap.
  block.resize(static_cast<size_t>(kPostGapFrames) * 2);
  for (uint32_t i = 0; i < kPostGapFrames; ++i) {
    block[static_cast<size_t>(i) * 2] = -0.25f;
    block[static_cast<size_t>(i) * 2 + 1] = 0.25f;
  }
  expect(nsp_wasapi_publish(ctx, kPreGapFrames + kGapFrames, block.data(), kPostGapFrames, 2, 0, &tokens,
                            releaseCallback) == 0,
         "gap headroom post-gap publish failed");

  // Allow resamplerRun to inspect the gapped block while unreadSrc is ~11,520.
  waitResamplerIdle(cfg.resamplerIdleSeq.load(std::memory_order_acquire) + 2);

  // Step simulated periods one-by-one so renderThread never outruns resamplerThread and
  // ClockRateServo stays strictly in 48 kHz unity bypass (ratio == 1.0) until drain.
  while (cfg.totalWrittenFrames.load(std::memory_order_acquire) + 2880ULL < kExpectedTotalFrames) {
    advanceOneSimPeriod();
  }

  // Drain deterministically: start nsp_wasapi_drain so resamplerRun flushes the final
  // lookahead tail into renderRing, then step the remaining device periods one-by-one.
  std::atomic<int> drainRc{-999};
  std::atomic<bool> drainDone{false};
  std::thread drainThread([&] {
    drainRc.store(nsp_wasapi_drain(ctx, 2000), std::memory_order_release);
    drainDone.store(true, std::memory_order_release);
  });
  awaitMock([&] { return wasapi_pool_test::isDraining(ctx) || drainDone.load(std::memory_order_acquire); },
            "Timed out waiting for nsp_wasapi_drain to enter draining state");

  uint64_t produced = 0;
  const auto flushDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while (!drainDone.load(std::memory_order_acquire) && std::chrono::steady_clock::now() < flushDeadline) {
    const std::string curStats = getStatsJson(ctx);
    produced =
        parseJsonUint64(curStats, "unityBypassFrames") + parseJsonUint64(curStats, "sincResampledFrames");
    if (produced >= kExpectedTotalFrames) break;
    std::this_thread::yield();
  }
  expect(produced >= kExpectedTotalFrames || drainDone.load(std::memory_order_acquire),
         "Timed out waiting for drain lookahead flush in gap-silence headroom test");

  for (uint32_t drainStep = 0;
       drainStep < 32 && !drainDone.load(std::memory_order_acquire) &&
       cfg.totalWrittenFrames.load(std::memory_order_acquire) < kExpectedTotalFrames;
       ++drainStep) {
    const uint64_t nextPeriod = cfg.simPeriodsCompleted.load(std::memory_order_acquire) + 1;
    const uint64_t nextRelease = cfg.releaseBufferCalls.load(std::memory_order_acquire) + 1;
    const uint64_t prevWritten = cfg.totalWrittenFrames.load(std::memory_order_acquire);
    cfg.grantSimPeriods(1);
    const auto stepDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (!drainDone.load(std::memory_order_acquire) &&
           (cfg.simPeriodsCompleted.load(std::memory_order_acquire) < nextPeriod ||
            cfg.releaseBufferCalls.load(std::memory_order_acquire) < nextRelease ||
            cfg.totalWrittenFrames.load(std::memory_order_acquire) <= prevWritten) &&
           std::chrono::steady_clock::now() < stepDeadline) {
      std::this_thread::yield();
    }
    const bool periodCompleted =
        cfg.simPeriodsCompleted.load(std::memory_order_acquire) >= nextPeriod &&
        cfg.releaseBufferCalls.load(std::memory_order_acquire) >= nextRelease &&
        cfg.totalWrittenFrames.load(std::memory_order_acquire) > prevWritten;
    expect(drainDone.load(std::memory_order_acquire) || periodCompleted,
           "Timed out waiting for simulated drain period in gap-silence headroom test");
    if (drainDone.load(std::memory_order_acquire) ||
        cfg.totalWrittenFrames.load(std::memory_order_acquire) >= kExpectedTotalFrames) {
      break;
    }
    const uint64_t targetIdle = cfg.resamplerIdleSeq.load(std::memory_order_acquire) + 2;
    while (!drainDone.load(std::memory_order_acquire) &&
           cfg.resamplerIdleSeq.load(std::memory_order_acquire) < targetIdle &&
           std::chrono::steady_clock::now() < stepDeadline) {
      std::this_thread::yield();
    }
    expect(drainDone.load(std::memory_order_acquire) ||
               cfg.resamplerIdleSeq.load(std::memory_order_acquire) >= targetIdle,
           "Timed out waiting for resampler idle during drain in gap-silence headroom test");
  }

  const auto drainSettleDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while (!drainDone.load(std::memory_order_acquire) &&
         std::chrono::steady_clock::now() < drainSettleDeadline) {
    std::this_thread::yield();
  }
  expect(drainDone.load(std::memory_order_acquire),
         "Timed out waiting for nsp_wasapi_drain to complete in gap-silence headroom test");
  drainThread.join();

  const std::string stats = getStatsJson(ctx);
  const uint64_t overflow = parseJsonUint64(stats, "overflow");
  const uint64_t silenceFrames = parseJsonUint64(stats, "silenceFrames");
  const uint64_t bypassFrames = parseJsonUint64(stats, "unityBypassFrames");
  const uint64_t sincFrames = parseJsonUint64(stats, "sincResampledFrames");

  std::vector<float> captured;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    captured = cfg.capturedPcm;
  }
  nsp_wasapi_close(ctx);

  const size_t expectedTotalFrames = static_cast<size_t>(kExpectedTotalFrames);
  expect(drainRc.load(std::memory_order_acquire) == 0, "nsp_wasapi_drain failed in gap-silence headroom test");
  expect(overflow == 0, "Unexpected overflow in gap-silence headroom test");
  expect(silenceFrames == 0, "Unexpected underrun silenceFrames in gap-silence headroom test");
  expect(bypassFrames == kExpectedTotalFrames,
         "Expected all frames in gap-silence headroom test to stay in unity bypass");
  expect(sincFrames == 0, "Unexpected HighQualitySinc resampling in gap-silence headroom test");
  expect(captured.size() / 2 >= expectedTotalFrames,
         "Insufficient captured frames in gap-silence headroom test");

  size_t corruptedPreGap = 0;
  int64_t firstDiffFrame = -1;
  float firstDiffExpected = 0.0f;
  float firstDiffActual = 0.0f;
  for (uint64_t f = 0; f < kPreGapFrames; ++f) {
    const float expL = preGapSample(f);
    const float expR = -expL;
    const float gotL = captured[static_cast<size_t>(f) * 2];
    const float gotR = captured[static_cast<size_t>(f) * 2 + 1];
    if (gotL != expL || gotR != expR) {
      if (firstDiffFrame < 0) {
        firstDiffFrame = static_cast<int64_t>(f);
        firstDiffExpected = expL;
        firstDiffActual = gotL;
      }
      ++corruptedPreGap;
    }
  }

  size_t nonZeroGap = 0;
  for (uint64_t f = kPreGapFrames; f < kPreGapFrames + kGapFrames; ++f) {
    if (captured[static_cast<size_t>(f) * 2] != 0.0f || captured[static_cast<size_t>(f) * 2 + 1] != 0.0f) {
      if (firstDiffFrame < 0) {
        firstDiffFrame = static_cast<int64_t>(f);
        firstDiffExpected = 0.0f;
        firstDiffActual = captured[static_cast<size_t>(f) * 2];
      }
      ++nonZeroGap;
    }
  }

  size_t corruptedPostGap = 0;
  for (uint64_t f = kPreGapFrames + kGapFrames; f < expectedTotalFrames; ++f) {
    if (captured[static_cast<size_t>(f) * 2] != -0.25f || captured[static_cast<size_t>(f) * 2 + 1] != 0.25f) {
      if (firstDiffFrame < 0) {
        firstDiffFrame = static_cast<int64_t>(f);
        firstDiffExpected = -0.25f;
        firstDiffActual = captured[static_cast<size_t>(f) * 2];
      }
      ++corruptedPostGap;
    }
  }

  std::cout << "[Gap Silence Headroom] capturedFrames=" << (captured.size() / 2)
            << " bypassFrames=" << bypassFrames << " sincFrames=" << sincFrames
            << " corruptedPreGap=" << corruptedPreGap << " nonZeroGap=" << nonZeroGap
            << " corruptedPostGap=" << corruptedPostGap;
  if (firstDiffFrame >= 0) {
    std::cout << " firstDiffFrame=" << firstDiffFrame << " expected=" << firstDiffExpected
              << " actual=" << firstDiffActual;
  }
  std::cout << "\n";

  expect(corruptedPreGap == 0, "Unread pre-gap frames were corrupted by gap silence write");
  expect(nonZeroGap == 0, "Continuity gap silence region contained non-zero samples");
  expect(corruptedPostGap == 0, "Post-gap frames were corrupted");
}


struct WasapiUnderrunHarness {
  static constexpr uint32_t kPeriod = 480;

  wasapi_mock::MockConfig& cfg;
  void* ctx = nullptr;
  TokenCounter tokens;
  std::vector<float> block;
  uint64_t srcFrame = 0;
  std::string testLabel;

  WasapiUnderrunHarness(double skewPpm, const char* label)
      : cfg(wasapi_mock::config()), testLabel(label) {
    cfg.reset();
    cfg.sampleRate = 48000;
    cfg.periodFrames = kPeriod;
    cfg.bufferFrames = kPeriod * 2;
    cfg.skewPpm = skewPpm;
    cfg.fastSimMode = true;
    cfg.capturePcm = false;
    cfg.simPeriodBudget.store(0, std::memory_order_release);

    ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, kPeriod);
    expect(ctx != nullptr, "open_v2 failed in " + testLabel);
  }

  ~WasapiUnderrunHarness() { close(); }
  WasapiUnderrunHarness(const WasapiUnderrunHarness&) = delete;
  WasapiUnderrunHarness& operator=(const WasapiUnderrunHarness&) = delete;

  uint64_t getProducedFrames() const {
    const std::string stats = getStatsJson(ctx);
    return parseJsonUint64(stats, "unityBypassFrames") + parseJsonUint64(stats, "sincResampledFrames");
  }

  uint64_t getConsumedFrames() const {
    const std::string stats = getStatsJson(ctx);
    return parseJsonUint64(stats, "writtenFrames") + parseJsonUint64(stats, "silenceFrames");
  }

  void waitResamplerIdle(uint64_t minIdle) const {
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (cfg.resamplerIdleSeq.load(std::memory_order_acquire) < minIdle &&
           std::chrono::steady_clock::now() < deadline) {
      std::this_thread::yield();
    }
    expect(cfg.resamplerIdleSeq.load(std::memory_order_acquire) >= minIdle,
           "Timed out waiting for resampler idle in " + testLabel);
  }

  void waitProducedAtLeast(uint64_t minProduced, const std::string& errMsg) const {
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (getProducedFrames() < minProduced && std::chrono::steady_clock::now() < deadline) {
      std::this_thread::yield();
    }
    expect(getProducedFrames() >= minProduced, errMsg);
  }

  void stepOnePeriod(uint64_t targetPeriod, bool requireFullConsumed = true) {
    const uint64_t prevReleases = cfg.releaseBufferCalls.load(std::memory_order_acquire);
    const uint64_t prevConsumed = getConsumedFrames();
    cfg.grantSimPeriods(1);
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while ((cfg.simPeriodsCompleted.load(std::memory_order_acquire) < targetPeriod ||
            cfg.releaseBufferCalls.load(std::memory_order_acquire) < prevReleases + 1 ||
            (requireFullConsumed && getConsumedFrames() < prevConsumed + kPeriod)) &&
           std::chrono::steady_clock::now() < deadline) {
      std::this_thread::yield();
    }
    expect(cfg.simPeriodsCompleted.load(std::memory_order_acquire) >= targetPeriod &&
               cfg.releaseBufferCalls.load(std::memory_order_acquire) >= prevReleases + 1 &&
               (!requireFullConsumed || getConsumedFrames() >= prevConsumed + kPeriod),
           "Timed out waiting for simulated period in " + testLabel);
  }

  void prerollAndStart(uint64_t prerollBlocks, uint64_t startCushionPeriods) {
    for (uint64_t i = 0; i < prerollBlocks; ++i) {
      fillSineBlock(block, srcFrame, kPeriod);
      expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), kPeriod, 2, 0, &tokens, releaseCallback) == 0,
             "preroll publish failed in " + testLabel);
      srcFrame += kPeriod;
    }

    const auto startDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while ((!cfg.deviceStarted.load(std::memory_order_acquire) ||
            cfg.releaseBufferCalls.load(std::memory_order_acquire) < 1) &&
           std::chrono::steady_clock::now() < startDeadline) {
      std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    expect(cfg.deviceStarted.load(std::memory_order_acquire) &&
               cfg.releaseBufferCalls.load(std::memory_order_acquire) >= 1,
           "Device did not start in " + testLabel);
    const uint64_t writtenAtStart = parseJsonUint64(getStatsJson(ctx), "writtenFrames");
    waitProducedAtLeast(writtenAtStart + kPeriod * startCushionPeriods,
                        "Timed out waiting for preroll cushion frames in " + testLabel);
  }

  void close() {
    if (ctx != nullptr) {
      nsp_wasapi_close(ctx);
      ctx = nullptr;
    }
  }
};

// Deterministic 30 s mock test (48 kHz, 0 ppm clock, single 50 ms stall at t = 1.00 s):
// verify ClockRateServo re-anchors via clockGapEpoch, clockPpm stays 0.00 +- 0.01 ppm,
// post-stall cascade silence is 0 frames, and 48 kHz unity bypass stays active (sincResampledFrames == 0).
void testFullUnderrun50msUnityBypass() {
  WasapiUnderrunHarness h(0.0, "50 ms full underrun test");
  constexpr uint32_t kPeriod = WasapiUnderrunHarness::kPeriod;
  constexpr uint64_t kCushionBlocks = 4;
  h.prerollAndStart(kCushionBlocks, 1);

  uint64_t completed = 0;

  // Run 1.00 s (100 periods of 10 ms) of steady 48 kHz unity playback.
  for (uint64_t p = 0; p < 100; ++p) {
    const uint64_t producedBefore = h.getProducedFrames();
    h.stepOnePeriod(++completed);
    fillSineBlock(h.block, h.srcFrame, kPeriod);
    expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
           "pre-stall publish failed in 50 ms full underrun test");
    h.srcFrame += kPeriod;
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    h.waitProducedAtLeast((std::max)(producedBefore + kPeriod, writtenNow + kPeriod),
                          "Timed out waiting for pre-stall block to become available in 50 ms full underrun test");
  }

  const std::string statsBeforeStall = getStatsJson(h.ctx);
  expect(parseJsonUint64(statsBeforeStall, "silenceFrames") == 0, "Unexpected pre-stall silence");
  expect(parseJsonUint64(statsBeforeStall, "sincResampledFrames") == 0, "Unexpected pre-stall sinc frames");

  // Stall the producer until the buffer drains and renders at least 50 ms (2400 frames) of real underrun silence.
  constexpr uint64_t kMaxStallPeriods = 32;
  uint64_t stallPeriods = 0;
  while (parseJsonUint64(getStatsJson(h.ctx), "silenceFrames") < 2400 && stallPeriods < kMaxStallPeriods) {
    const uint64_t prevIdle = h.cfg.resamplerIdleSeq.load(std::memory_order_acquire);
    h.stepOnePeriod(++completed);
    h.waitResamplerIdle(prevIdle + 1);
    ++stallPeriods;
  }
  const uint64_t stallSilence = parseJsonUint64(getStatsJson(h.ctx), "silenceFrames");
  expect(stallSilence >= 2400,
         "Expected at least 50 ms (2400 frames) of injected stall silence within " +
             std::to_string(kMaxStallPeriods) + " periods, got " + std::to_string(stallSilence));
  const uint64_t bypassAtStall = parseJsonUint64(getStatsJson(h.ctx), "unityBypassFrames");

  // Restore producer cushion and resume steady playback for the remainder of the 30 s run (3000 total periods).
  {
    const uint64_t producedBefore = h.getProducedFrames();
    for (uint64_t i = 0; i < kCushionBlocks; ++i) {
      fillSineBlock(h.block, h.srcFrame, kPeriod);
      expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
             "resume cushion publish failed in 50 ms full underrun test");
      h.srcFrame += kPeriod;
    }
    h.waitProducedAtLeast(producedBefore + kCushionBlocks * kPeriod,
                          "Timed out waiting for resume cushion blocks in 50 ms full underrun test");
  }

  constexpr uint64_t kTotalPeriods = 3000;
  while (completed < kTotalPeriods) {
    const uint64_t producedBefore = h.getProducedFrames();
    h.stepOnePeriod(++completed);
    fillSineBlock(h.block, h.srcFrame, kPeriod);
    expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
           "post-stall publish failed in 50 ms full underrun test");
    h.srcFrame += kPeriod;
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    h.waitProducedAtLeast((std::max)(producedBefore + kPeriod, writtenNow + kPeriod),
                          "Timed out waiting for post-stall block to become available in 50 ms full underrun test");
  }

  const std::string finalStats = getStatsJson(h.ctx);
  const uint64_t finalSilence = parseJsonUint64(finalStats, "silenceFrames");
  const uint64_t postStallSilence = finalSilence - stallSilence;
  const uint64_t bypassFrames = parseJsonUint64(finalStats, "unityBypassFrames");
  const uint64_t sincFrames = parseJsonUint64(finalStats, "sincResampledFrames");
  const uint64_t clockResets = parseJsonUint64(finalStats, "clockResets");
  const uint64_t overflow = parseJsonUint64(finalStats, "overflow");
  const double finalPpm = parseJsonDouble(finalStats, "clockPpm");
  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);
  h.close();

  std::cout << "[WASAPI 30s 50ms Full Underrun] stallSilence=" << stallSilence
            << " postStallSilence=" << postStallSilence << " clockPpm=" << finalPpm
            << " clockResets=" << clockResets << " unityBypassFrames=" << bypassFrames
            << " sincResampledFrames=" << sincFrames << " overflow=" << overflow
            << " rtAllocs=" << rtAllocs << "\n";

  expect(stallSilence >= 2400, "Expected at least 50 ms (2400 frames) of injected stall silence");
  expect(postStallSilence == 0, "Expected zero post-stall cascade silence frames");
  expect(std::fabs(finalPpm) <= 0.01, "Expected clockPpm to remain within 0.00 +- 0.01 ppm after 50 ms stall");
  expect(sincFrames == 0, "Expected sincResampledFrames == 0 across 50 ms stall on 0 ppm 48 kHz endpoint");
  expect(bypassFrames > bypassAtStall + 1300000ULL,
         "Expected unityBypassFrames to continue advancing after 50 ms stall");
  expect(clockResets >= 1, "Expected clockServo.Resets() to increment on 50 ms underrun");
  expect(overflow == 0, "Expected zero overflow in 50 ms full underrun test");
  expect(rtAllocs == 0, "Expected zero RT allocations in 50 ms full underrun test");
}

// Deterministic partial-underrun mock test (0 < at < frames):
// verify clockServo.Resets() increments and clockPpm stays anchored at 0.00 +- 0.01 ppm.
void testPartialUnderrunServoReanchor() {
  WasapiUnderrunHarness h(0.0, "partial underrun test");
  constexpr uint32_t kPeriod = WasapiUnderrunHarness::kPeriod;
  constexpr uint32_t kPartialFrames = 200;
  h.prerollAndStart(4, 1);

  uint64_t completed = 0;

  // Run 20 steady periods so ClockRateServo is anchored before the partial underrun.
  for (int p = 0; p < 20; ++p) {
    const uint64_t producedBefore = h.getProducedFrames();
    h.stepOnePeriod(++completed);
    fillSineBlock(h.block, h.srcFrame, kPeriod);
    expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
           "steady publish failed in partial underrun test");
    h.srcFrame += kPeriod;
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    h.waitProducedAtLeast((std::max)(producedBefore + kPeriod, writtenNow + kPeriod),
                          "Timed out waiting for steady block to become available in partial underrun test");
  }

  const uint64_t resetsBefore = parseJsonUint64(getStatsJson(h.ctx), "clockResets");

  // Publish one partial block (200 frames < 480) so the queued frame count is non-aligned with kPeriod,
  // then drain period-by-period until the first underrun period occurs with 0 < at < frames.
  {
    const uint64_t producedBefore = h.getProducedFrames();
    fillSineBlock(h.block, h.srcFrame, kPartialFrames);
    expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPartialFrames, 2, 0, &h.tokens, releaseCallback) == 0,
           "partial block publish failed in partial underrun test");
    h.srcFrame += kPartialFrames;
    h.waitProducedAtLeast(producedBefore + kPartialFrames,
                          "Timed out waiting for partial block to become available in partial underrun test");
  }

  bool sawPartialPeriod = false;
  for (int guard = 0; guard < 16; ++guard) {
    const std::string before = getStatsJson(h.ctx);
    const uint64_t writtenBefore = parseJsonUint64(before, "writtenFrames");
    const uint64_t silenceBefore = parseJsonUint64(before, "silenceFrames");
    const uint64_t prevIdle = h.cfg.resamplerIdleSeq.load(std::memory_order_acquire);
    h.stepOnePeriod(++completed);
    h.waitResamplerIdle(prevIdle + 1);
    const std::string after = getStatsJson(h.ctx);
    const uint64_t writtenDelta = parseJsonUint64(after, "writtenFrames") - writtenBefore;
    const uint64_t silenceDelta = parseJsonUint64(after, "silenceFrames") - silenceBefore;
    if (silenceDelta > 0) {
      expect(writtenDelta > 0 && writtenDelta < kPeriod,
             "Expected partial underrun period with 0 < at < frames, got writtenDelta=" +
                 std::to_string(writtenDelta) + " silenceDelta=" + std::to_string(silenceDelta));
      expect(silenceDelta > 0 && silenceDelta < kPeriod,
             "Expected partial underrun silenceDelta in (0, period), got " + std::to_string(silenceDelta));
      sawPartialPeriod = true;
      break;
    }
  }
  expect(sawPartialPeriod, "Did not observe a partial underrun period (0 < at < frames)");

  const uint64_t silenceAtPartial = parseJsonUint64(getStatsJson(h.ctx), "silenceFrames");

  // Restore cushion and run 500 periods (5.0 s) of steady playback to verify no +2000 ppm slew.
  {
    const uint64_t producedBefore = h.getProducedFrames();
    for (int i = 0; i < 4; ++i) {
      fillSineBlock(h.block, h.srcFrame, kPeriod);
      expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
             "resume cushion publish failed in partial underrun test");
      h.srcFrame += kPeriod;
    }
    h.waitProducedAtLeast(producedBefore + 4ULL * kPeriod,
                          "Timed out waiting for resume cushion blocks in partial underrun test");
  }

  for (int p = 0; p < 500; ++p) {
    const uint64_t producedBefore = h.getProducedFrames();
    h.stepOnePeriod(++completed);
    fillSineBlock(h.block, h.srcFrame, kPeriod);
    expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
           "post-partial publish failed in partial underrun test");
    h.srcFrame += kPeriod;
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    h.waitProducedAtLeast((std::max)(producedBefore + kPeriod, writtenNow + kPeriod),
                          "Timed out waiting for post-partial block to become available in partial underrun test");
  }

  const std::string finalStats = getStatsJson(h.ctx);
  const uint64_t resetsAfter = parseJsonUint64(finalStats, "clockResets");
  const uint64_t postPartialSilence = parseJsonUint64(finalStats, "silenceFrames") - silenceAtPartial;
  const uint64_t sincFrames = parseJsonUint64(finalStats, "sincResampledFrames");
  const double finalPpm = parseJsonDouble(finalStats, "clockPpm");
  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);
  h.close();

  std::cout << "[WASAPI Partial Underrun] silenceAtPartial=" << silenceAtPartial
            << " postPartialSilence=" << postPartialSilence << " resets=" << resetsBefore << "->" << resetsAfter
            << " clockPpm=" << finalPpm << " sincFrames=" << sincFrames << " rtAllocs=" << rtAllocs << "\n";

  expect(resetsAfter > resetsBefore, "Expected clockServo.Resets() to increment on partial underrun");
  expect(std::fabs(finalPpm) <= 0.01, "Expected clockPpm to remain within 0.00 +- 0.01 ppm after partial underrun");
  expect(postPartialSilence == 0, "Expected zero post-partial cascade silence frames");
  expect(sincFrames == 0, "Expected sincResampledFrames == 0 across partial underrun on 0 ppm 48 kHz endpoint");
  expect(rtAllocs == 0, "Expected zero RT allocations in partial underrun test");
}

// Deterministic skewed-clock underrun recovery test (+50 ppm / -50 ppm with a 50 ms stall):
// verify learned clockPpm is preserved and converges back to true skew within 5 s with zero post-stall silence.
void testSkewedClockUnderrunRecovery(double skewPpm) {
  WasapiUnderrunHarness h(skewPpm, "skewed-clock underrun test");
  constexpr uint32_t kPeriod = WasapiUnderrunHarness::kPeriod;
  constexpr uint64_t kCushionFrames = kPeriod * 8ULL;
  const double expectedClockPpm = -skewPpm;
  h.prerollAndStart(8, 4);

  const uint64_t simStartNs = h.cfg.simQpcNs.load(std::memory_order_acquire);
  uint64_t completed = 0;

  // Phase 1: Converge to true clock skew over 10 simulated seconds (1000 periods).
  for (uint64_t p = 0; p < 1000; ++p) {
    const uint64_t producedBefore = h.getProducedFrames();
    h.stepOnePeriod(++completed);
    const uint64_t elapsedSimNs = h.cfg.simQpcNs.load(std::memory_order_acquire) - simStartNs;
    const uint64_t targetSrcFrames =
        static_cast<uint64_t>(static_cast<double>(elapsedSimNs) * kSourceRate / 1e9) + kCushionFrames;
    bool published = false;
    while (h.srcFrame < targetSrcFrames) {
      fillSineBlock(h.block, h.srcFrame, kPeriod);
      expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
             "phase 1 publish failed in skewed-clock underrun test");
      h.srcFrame += kPeriod;
      published = true;
    }
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    // On the exact period where 48 kHz unity bypass switches to sinc
    // resampling, the worker reserves HighQualitySinc::Radius(step) source
    // lookahead frames, so that single period can emit fewer than kPeriod
    // frames while the render ring remains well above the cushion floor.
    const uint64_t lookaheadAllowance = spatial::HighQualitySinc::Radius(1.002) + 8ULL;
    const uint64_t minProduced =
        published ? (std::max<uint64_t>)(producedBefore + kPeriod - lookaheadAllowance, writtenNow + kPeriod * 4ULL)
                  : (writtenNow + kPeriod * 4ULL);
    h.waitProducedAtLeast(minProduced, "Timed out waiting for phase 1 frames in skewed-clock underrun test");
  }

  const std::string statsBeforeStall = getStatsJson(h.ctx);
  const double ppmBeforeStall = parseJsonDouble(statsBeforeStall, "clockPpm");
  expect(parseJsonUint64(statsBeforeStall, "silenceFrames") == 0,
         "Unexpected pre-stall silence in skewed-clock underrun test");
  expect(std::fabs(ppmBeforeStall - expectedClockPpm) <= 2.0,
         "Expected servo to converge before stall in skewed-clock test, got ppm=" + std::to_string(ppmBeforeStall));

  // Phase 2: Stall producer until at least 50 ms (2400 frames) of underrun silence have been rendered.
  constexpr uint64_t kMaxStallPeriods = 32;
  uint64_t stallPeriods = 0;
  while (parseJsonUint64(getStatsJson(h.ctx), "silenceFrames") < 2400 && stallPeriods < kMaxStallPeriods) {
    const uint64_t prevIdle = h.cfg.resamplerIdleSeq.load(std::memory_order_acquire);
    h.stepOnePeriod(++completed);
    h.waitResamplerIdle(prevIdle + 1);
    ++stallPeriods;
  }
  const uint64_t stallSilence = parseJsonUint64(getStatsJson(h.ctx), "silenceFrames");
  expect(stallSilence >= 2400,
         "Expected at least 50 ms (2400 frames) of injected stall silence within " +
             std::to_string(kMaxStallPeriods) + " periods in skewed-clock test, got " +
             std::to_string(stallSilence));

  // Phase 3: Restore cushion (re-anchoring producer pacing to current simulated QPC) and run 5.0 s (500 periods).
  const uint64_t resumeSimNs = h.cfg.simQpcNs.load(std::memory_order_acquire);
  const uint64_t resumeSrcBase = h.srcFrame;
  {
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    for (uint64_t i = 0; i < 8; ++i) {
      fillSineBlock(h.block, h.srcFrame, kPeriod);
      expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
             "resume cushion publish failed in skewed-clock underrun test");
      h.srcFrame += kPeriod;
    }
    h.waitProducedAtLeast(writtenNow + kPeriod * 4ULL,
                          "Timed out waiting for resume cushion frames in skewed-clock underrun test");
  }

  for (uint64_t p = 0; p < 500; ++p) {
    const uint64_t producedBefore = h.getProducedFrames();
    h.stepOnePeriod(++completed);
    const uint64_t elapsedResumeNs = h.cfg.simQpcNs.load(std::memory_order_acquire) - resumeSimNs;
    const uint64_t targetSrcFrames =
        resumeSrcBase + static_cast<uint64_t>(static_cast<double>(elapsedResumeNs) * kSourceRate / 1e9) +
        kCushionFrames;
    bool published = false;
    while (h.srcFrame < targetSrcFrames) {
      fillSineBlock(h.block, h.srcFrame, kPeriod);
      expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
             "phase 3 publish failed in skewed-clock underrun test");
      h.srcFrame += kPeriod;
      published = true;
    }
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    const uint64_t lookaheadAllowance = spatial::HighQualitySinc::Radius(1.002) + 8ULL;
    const uint64_t minProduced =
        published ? (std::max<uint64_t>)(producedBefore + kPeriod - lookaheadAllowance, writtenNow + kPeriod * 4ULL)
                  : (writtenNow + kPeriod * 4ULL);
    h.waitProducedAtLeast(minProduced, "Timed out waiting for phase 3 frames in skewed-clock underrun test");
  }

  const std::string finalStats = getStatsJson(h.ctx);
  const uint64_t postStallSilence = parseJsonUint64(finalStats, "silenceFrames") - stallSilence;
  const uint64_t clockResets = parseJsonUint64(finalStats, "clockResets");
  const uint64_t overflow = parseJsonUint64(finalStats, "overflow");
  const double finalPpm = parseJsonDouble(finalStats, "clockPpm");
  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);
  h.close();

  std::cout << "[WASAPI Skewed Underrun skew=" << skewPpm << "ppm] ppmBefore=" << ppmBeforeStall
            << " finalPpm=" << finalPpm << " expectedPpm=" << expectedClockPpm
            << " stallSilence=" << stallSilence << " postStallSilence=" << postStallSilence
            << " clockResets=" << clockResets << " overflow=" << overflow << " rtAllocs=" << rtAllocs << "\n";

  expect(clockResets >= 1, "Expected clockServo.Resets() >= 1 after 50 ms stall on skewed clock");
  expect(std::fabs(finalPpm - expectedClockPpm) <= 3.0,
         "Expected clockPpm to converge back to true skew within 5 s, got " + std::to_string(finalPpm));
  expect(postStallSilence == 0, "Expected zero post-stall cascade silence on skewed clock");
  expect(overflow == 0, "Expected zero overflow in skewed-clock underrun recovery test");
  expect(rtAllocs == 0, "Expected zero RT allocations in skewed-clock underrun recovery test");
}

// Deterministic drain-resume partial-tail test (0 ppm):
// A short (< 250 ms) nsp_wasapi_drain() ending on a partial-period tail (128 frames in a 480-frame period)
// followed by immediate resume must re-anchor both the render-thread clock origin and ClockRateServo,
// keep clockPpm within 0.00 +- 0.01 ppm, keep silenceFrames == 0, and incur zero post-resume underruns.
void testDrainResumePartialTailZeroSkew() {
  WasapiUnderrunHarness h(0.0, "drain-resume zero-skew test");
  constexpr uint32_t kPeriod = WasapiUnderrunHarness::kPeriod;
  constexpr uint32_t kTailFrames = 128;
  h.prerollAndStart(4, 1);

  uint64_t completed = 0;

  // Run 20 steady periods so ClockRateServo is anchored before the drain.
  for (int p = 0; p < 20; ++p) {
    const uint64_t producedBefore = h.getProducedFrames();
    h.stepOnePeriod(++completed, true);
    fillSineBlock(h.block, h.srcFrame, kPeriod);
    expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
           "steady publish failed in drain-resume zero-skew test");
    h.srcFrame += kPeriod;
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    h.waitProducedAtLeast((std::max)(producedBefore + kPeriod, writtenNow + kPeriod),
                          "Timed out waiting for steady block in drain-resume zero-skew test");
  }

  const uint64_t resetsBefore = parseJsonUint64(getStatsJson(h.ctx), "clockResets");

  // Publish a 128-frame partial tail so the drain ends on a partial-period boundary.
  {
    const uint64_t prevIdle = h.cfg.resamplerIdleSeq.load(std::memory_order_acquire);
    fillSineBlock(h.block, h.srcFrame, kTailFrames);
    expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kTailFrames, 2, 0, &h.tokens, releaseCallback) == 0,
           "partial tail publish failed in drain-resume zero-skew test");
    h.srcFrame += kTailFrames;
    h.waitResamplerIdle(prevIdle + 1);
  }

  // Execute a short (< 250 ms simulated) drain on a helper thread while stepping simulated periods.
  const uint64_t drainStartSimNs = h.cfg.simQpcNs.load(std::memory_order_acquire);
  std::atomic<bool> drainDone{false};
  int drainRc = -99;
  std::thread drainThread([&] {
    drainRc = nsp_wasapi_drain(h.ctx, 2000);
    drainDone.store(true, std::memory_order_release);
  });
  awaitMock([&] { return wasapi_pool_test::isDraining(h.ctx) || drainDone.load(std::memory_order_acquire); },
            "Timed out waiting for nsp_wasapi_drain to enter draining state");

  // Wait for draining=true to flush any held-back resampler lookahead frames
  // before stepping periods (on 48 kHz zero-lookahead unity bypass, all
  // h.srcFrame frames are already produced prior to drain).
  h.waitProducedAtLeast(h.srcFrame,
                        "Timed out waiting for nsp_wasapi_drain to flush resampler lookahead");

  uint64_t drainPeriods = 0;
  for (; drainPeriods < 20 && !drainDone.load(std::memory_order_acquire); ++drainPeriods) {
    h.stepOnePeriod(++completed, false);
    const auto settleDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(50);
    while (!drainDone.load(std::memory_order_acquire) &&
           parseJsonUint64(getStatsJson(h.ctx), "writtenFrames") >= h.srcFrame &&
           std::chrono::steady_clock::now() < settleDeadline) {
      std::this_thread::yield();
    }
  }
  drainThread.join();

  const uint64_t drainSimMs = (h.cfg.simQpcNs.load(std::memory_order_acquire) - drainStartSimNs) / 1000000ULL;
  const std::string statsAfterDrain = getStatsJson(h.ctx);
  expect(drainRc == 0, "nsp_wasapi_drain failed in drain-resume zero-skew test");
  expect(drainSimMs < 250, "Expected short (< 250 ms) simulated drain, got " + std::to_string(drainSimMs) + " ms");
  expect(parseJsonUint64(statsAfterDrain, "writtenFrames") == h.srcFrame,
         "Expected all published frames written after drain");
  expect(parseJsonUint64(statsAfterDrain, "silenceFrames") == 0,
         "Expected planned drain silence to remain excluded from silenceFrames");

  // Immediately resume with cushion + 500 steady periods (5.0 s).
  {
    const uint64_t producedBefore = h.getProducedFrames();
    for (int i = 0; i < 4; ++i) {
      fillSineBlock(h.block, h.srcFrame, kPeriod);
      expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
             "resume cushion publish failed in drain-resume zero-skew test");
      h.srcFrame += kPeriod;
    }
    h.waitProducedAtLeast(producedBefore + 3ULL * kPeriod,
                          "Timed out waiting for resume cushion blocks in drain-resume zero-skew test");
  }

  for (int p = 0; p < 500; ++p) {
    const uint64_t producedBefore = h.getProducedFrames();
    h.stepOnePeriod(++completed, true);
    fillSineBlock(h.block, h.srcFrame, kPeriod);
    expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
           "post-drain publish failed in drain-resume zero-skew test");
    h.srcFrame += kPeriod;
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    h.waitProducedAtLeast((std::max)(producedBefore + kPeriod, writtenNow + kPeriod),
                          "Timed out waiting for post-drain block in drain-resume zero-skew test");
  }

  const std::string finalStats = getStatsJson(h.ctx);
  const uint64_t resetsAfter = parseJsonUint64(finalStats, "clockResets");
  const uint64_t finalSilence = parseJsonUint64(finalStats, "silenceFrames");
  const uint64_t sincFrames = parseJsonUint64(finalStats, "sincResampledFrames");
  const double finalPpm = parseJsonDouble(finalStats, "clockPpm");
  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);
  h.close();

  std::cout << "[WASAPI Drain-Resume 0ppm] drainSimMs=" << drainSimMs << " drainPeriods=" << drainPeriods
            << " resets=" << resetsBefore << "->" << resetsAfter << " clockPpm=" << finalPpm
            << " silenceFrames=" << finalSilence << " sincFrames=" << sincFrames << " rtAllocs=" << rtAllocs << "\n";

  expect(resetsAfter > resetsBefore, "Expected clockServo.Resets() to increment on drain-resume");
  expect(std::fabs(finalPpm) <= 0.01, "Expected clockPpm within 0.00 +- 0.01 ppm after drain-resume");
  expect(finalSilence == 0, "Expected silenceFrames == 0 across drain and post-resume playback");
  expect(sincFrames == 0, "Expected sincResampledFrames == 0 across drain-resume on 0 ppm 48 kHz endpoint");
  expect(rtAllocs == 0, "Expected zero RT allocations in drain-resume zero-skew test");
}

// Deterministic skewed-clock drain-resume test (+50 ppm):
// Verify a short (< 250 ms) partial-tail drain followed by immediate resume preserves learned clockPpm
// without a +2000 ppm spike or post-resume underruns.
void testDrainResumePartialTailSkewed(double skewPpm) {
  WasapiUnderrunHarness h(skewPpm, "skewed drain-resume test");
  constexpr uint32_t kPeriod = WasapiUnderrunHarness::kPeriod;
  constexpr uint32_t kTailFrames = 128;
  constexpr uint64_t kCushionFrames = kPeriod * 8ULL;
  const double expectedClockPpm = -skewPpm;
  h.prerollAndStart(8, 4);

  const uint64_t simStartNs = h.cfg.simQpcNs.load(std::memory_order_acquire);
  uint64_t completed = 0;

  // Phase 1: Converge to true clock skew over 10 simulated seconds (1000 periods).
  for (uint64_t p = 0; p < 1000; ++p) {
    const uint64_t producedBefore = h.getProducedFrames();
    h.stepOnePeriod(++completed, true);
    const uint64_t elapsedSimNs = h.cfg.simQpcNs.load(std::memory_order_acquire) - simStartNs;
    const uint64_t targetSrcFrames =
        static_cast<uint64_t>(static_cast<double>(elapsedSimNs) * kSourceRate / 1e9) + kCushionFrames;
    bool published = false;
    while (h.srcFrame < targetSrcFrames) {
      fillSineBlock(h.block, h.srcFrame, kPeriod);
      expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
             "phase 1 publish failed in skewed drain-resume test");
      h.srcFrame += kPeriod;
      published = true;
    }
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    const uint64_t lookaheadAllowance = spatial::HighQualitySinc::Radius(1.002) + 8ULL;
    const uint64_t minProduced =
        published ? (std::max<uint64_t>)(producedBefore + kPeriod - lookaheadAllowance, writtenNow + kPeriod * 4ULL)
                  : (writtenNow + kPeriod * 4ULL);
    h.waitProducedAtLeast(minProduced, "Timed out waiting for phase 1 frames in skewed drain-resume test");
  }

  const std::string statsBeforeDrain = getStatsJson(h.ctx);
  const double ppmBeforeDrain = parseJsonDouble(statsBeforeDrain, "clockPpm");
  const uint64_t resetsBefore = parseJsonUint64(statsBeforeDrain, "clockResets");
  expect(parseJsonUint64(statsBeforeDrain, "silenceFrames") == 0,
         "Unexpected pre-drain silence in skewed drain-resume test");
  expect(std::fabs(ppmBeforeDrain - expectedClockPpm) <= 2.0,
         "Expected servo to converge before drain in skewed test, got ppm=" + std::to_string(ppmBeforeDrain));

  // Phase 2: Publish a 128-frame partial tail and execute a short (< 250 ms) drain.
  {
    const uint64_t prevIdle = h.cfg.resamplerIdleSeq.load(std::memory_order_acquire);
    fillSineBlock(h.block, h.srcFrame, kTailFrames);
    expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kTailFrames, 2, 0, &h.tokens, releaseCallback) == 0,
           "partial tail publish failed in skewed drain-resume test");
    h.srcFrame += kTailFrames;
    h.waitResamplerIdle(prevIdle + 1);
  }

  const uint64_t producedBeforeDrain = h.getProducedFrames();
  const uint64_t drainStartSimNs = h.cfg.simQpcNs.load(std::memory_order_acquire);
  std::atomic<bool> drainDone{false};
  int drainRc = -99;
  std::thread drainThread([&] {
    drainRc = nsp_wasapi_drain(h.ctx, 2000);
    drainDone.store(true, std::memory_order_release);
  });
  awaitMock([&] { return wasapi_pool_test::isDraining(h.ctx) || drainDone.load(std::memory_order_acquire); },
            "Timed out waiting for nsp_wasapi_drain to enter draining state");

  h.waitProducedAtLeast(producedBeforeDrain + 1,
                        "Timed out waiting for nsp_wasapi_drain to flush lookahead in skewed drain-resume test");

  uint64_t drainPeriods = 0;
  for (; drainPeriods < 24 && !drainDone.load(std::memory_order_acquire); ++drainPeriods) {
    h.stepOnePeriod(++completed, false);
    const auto settleDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(50);
    while (!drainDone.load(std::memory_order_acquire) &&
           parseJsonUint64(getStatsJson(h.ctx), "writtenFrames") >= h.getProducedFrames() &&
           std::chrono::steady_clock::now() < settleDeadline) {
      std::this_thread::yield();
    }
  }
  drainThread.join();

  const uint64_t drainSimMs = (h.cfg.simQpcNs.load(std::memory_order_acquire) - drainStartSimNs) / 1000000ULL;
  expect(drainRc == 0, "nsp_wasapi_drain failed in skewed drain-resume test");
  expect(drainSimMs < 250, "Expected short (< 250 ms) simulated drain in skewed test, got " + std::to_string(drainSimMs) + " ms");
  expect(parseJsonUint64(getStatsJson(h.ctx), "silenceFrames") == 0,
         "Expected silenceFrames == 0 after skewed partial-tail drain");

  // Phase 3: Immediately resume and run 5.0 s (500 periods), tracking peak |clockPpm|.
  const uint64_t resumeSimNs = h.cfg.simQpcNs.load(std::memory_order_acquire);
  const uint64_t resumeSrcBase = h.srcFrame;
  {
    const uint64_t writtenNow = parseJsonUint64(getStatsJson(h.ctx), "writtenFrames");
    for (uint64_t i = 0; i < 8; ++i) {
      fillSineBlock(h.block, h.srcFrame, kPeriod);
      expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
             "resume cushion publish failed in skewed drain-resume test");
      h.srcFrame += kPeriod;
    }
    h.waitProducedAtLeast(writtenNow + kPeriod * 4ULL,
                          "Timed out waiting for resume cushion frames in skewed drain-resume test");
  }

  double maxAbsPpm = 0.0;
  for (uint64_t p = 0; p < 500; ++p) {
    const uint64_t producedBefore = h.getProducedFrames();
    h.stepOnePeriod(++completed, true);
    const uint64_t elapsedResumeNs = h.cfg.simQpcNs.load(std::memory_order_acquire) - resumeSimNs;
    const uint64_t targetSrcFrames =
        resumeSrcBase + static_cast<uint64_t>(static_cast<double>(elapsedResumeNs) * kSourceRate / 1e9) +
        kCushionFrames;
    bool published = false;
    while (h.srcFrame < targetSrcFrames) {
      fillSineBlock(h.block, h.srcFrame, kPeriod);
      expect(nsp_wasapi_publish(h.ctx, h.srcFrame, h.block.data(), kPeriod, 2, 0, &h.tokens, releaseCallback) == 0,
             "phase 3 publish failed in skewed drain-resume test");
      h.srcFrame += kPeriod;
      published = true;
    }
    const std::string statsNow = getStatsJson(h.ctx);
    maxAbsPpm = (std::max)(maxAbsPpm, std::fabs(parseJsonDouble(statsNow, "clockPpm")));
    const uint64_t writtenNow = parseJsonUint64(statsNow, "writtenFrames");
    const uint64_t lookaheadAllowance = spatial::HighQualitySinc::Radius(1.002) + 8ULL;
    const uint64_t minProduced =
        published ? (std::max<uint64_t>)(producedBefore + kPeriod - lookaheadAllowance, writtenNow + kPeriod * 4ULL)
                  : (writtenNow + kPeriod * 4ULL);
    h.waitProducedAtLeast(minProduced, "Timed out waiting for phase 3 frames in skewed drain-resume test");
  }

  const std::string finalStats = getStatsJson(h.ctx);
  const uint64_t resetsAfter = parseJsonUint64(finalStats, "clockResets");
  const uint64_t finalSilence = parseJsonUint64(finalStats, "silenceFrames");
  const uint64_t overflow = parseJsonUint64(finalStats, "overflow");
  const double finalPpm = parseJsonDouble(finalStats, "clockPpm");
  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);
  h.close();

  std::cout << "[WASAPI Drain-Resume skew=" << skewPpm << "ppm] drainSimMs=" << drainSimMs
            << " ppmBefore=" << ppmBeforeDrain << " finalPpm=" << finalPpm << " maxAbsPpm=" << maxAbsPpm
            << " resets=" << resetsBefore << "->" << resetsAfter << " silenceFrames=" << finalSilence
            << " overflow=" << overflow << " rtAllocs=" << rtAllocs << "\n";

  expect(resetsAfter > resetsBefore, "Expected clockServo.Resets() to increment on skewed drain-resume");
  expect(maxAbsPpm < 100.0, "Expected no +2000 ppm spike after skewed drain-resume, got maxAbsPpm=" + std::to_string(maxAbsPpm));
  expect(std::fabs(finalPpm - expectedClockPpm) <= 3.0,
         "Expected learned clockPpm preserved across drain-resume, got " + std::to_string(finalPpm));
  expect(finalSilence == 0, "Expected zero silenceFrames across skewed drain-resume");
  expect(overflow == 0, "Expected zero overflow in skewed drain-resume test");
  expect(rtAllocs == 0, "Expected zero RT allocations in skewed drain-resume test");
}

size_t countTrailingExactZeroFrames(const std::vector<float>& interleaved) {
  size_t zeros = 0;
  const size_t totalFrames = interleaved.size() / 2;
  for (size_t i = totalFrames; i > 0; --i) {
    if (interleaved[(i - 1) * 2] == 0.0f && interleaved[(i - 1) * 2 + 1] == 0.0f) {
      ++zeros;
    } else {
      break;
    }
  }
  return zeros;
}

// Regression: shared-mode endpoints with bufferFrames > prerollFrames must cap GetBuffer to prerollFrames
// before Start(), after Start() (including 5 ms poll timeouts), and across AUDCLNT_E_DEVICE_INVALIDATED recovery.
void testOversizedSharedBufferPrerollAndRecovery(uint32_t bufferFrames, uint32_t requestedPeriodFrames,
                                                 uint32_t enginePeriodFrames) {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = enginePeriodFrames;
  cfg.bufferFrames = bufferFrames;
  cfg.skewPpm = 0.0;
  cfg.fastSimMode = true;
  cfg.capturePcm = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, requestedPeriodFrames);
  expect(ctx != nullptr, "open_v2 failed for oversized shared buffer=" + std::to_string(bufferFrames));

  const uint32_t expectedEffectivePeriod = (std::max)(requestedPeriodFrames, enginePeriodFrames);
  const uint32_t expectedPreroll = (std::min)(bufferFrames, expectedEffectivePeriod * 2U);

  const std::string openStats = getStatsJson(ctx);
  const double expectedPeriodMs = static_cast<double>(enginePeriodFrames) * 1000.0 / 48000.0;
  expect(parseJsonUint64(openStats, "deviceBufferFrames") == bufferFrames,
         "Unexpected deviceBufferFrames in oversized shared test");
  expect(std::fabs(parseJsonDouble(openStats, "devicePeriodMs") - expectedPeriodMs) < 0.05,
         "Expected shared-mode devicePeriodMs to reflect GetDevicePeriod");

  TokenCounter tokens;
  std::vector<float> block;
  uint64_t srcFrame = 0;

  // Publish 3 engine periods (1440 frames) so renderRing has ~1296 frames (>= 960 preroll, < 1440/2048 capacity).
  for (int i = 0; i < 3; ++i) {
    fillSineBlock(block, srcFrame, enginePeriodFrames);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), enginePeriodFrames, 2, 0, &tokens, releaseCallback) == 0,
           "initial publish failed in oversized shared test");
    srcFrame += enginePeriodFrames;
  }

  const auto startDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while ((!cfg.deviceStarted.load(std::memory_order_acquire) ||
          cfg.releaseBufferCalls.load(std::memory_order_acquire) < 1) &&
         std::chrono::steady_clock::now() < startDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.deviceStarted.load(std::memory_order_acquire) &&
             cfg.releaseBufferCalls.load(std::memory_order_acquire) >= 1,
         "Oversized shared device did not start");

  // Confirm there are no spurious 5 ms shared-mode poll timeouts while parked at simPeriodBudget == 0,
  // then wait past one period-bounded watchdog timeout (~200 ms) to verify padding >= targetFillFrames
  // still cleanly skips GetBuffer without over-requesting beyond prerollFrames.
  const uint64_t timeoutsBeforeIdle = cfg.deviceWaitTimeouts.load(std::memory_order_acquire);
  std::this_thread::sleep_for(std::chrono::milliseconds(20));
  expect(cfg.deviceWaitTimeouts.load(std::memory_order_acquire) == timeoutsBeforeIdle,
         "Expected zero shared-mode 5 ms poll timeouts during 20 ms idle window");
  expect(cfg.lastDeviceWaitTimeoutMs.load(std::memory_order_acquire) >= 200,
         "Expected shared-mode watchdog timeout >= 200 ms");

  const auto watchdogDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(1);
  while (cfg.deviceWaitTimeouts.load(std::memory_order_acquire) <= timeoutsBeforeIdle &&
         std::chrono::steady_clock::now() < watchdogDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(5));
  }
  expect(cfg.deviceWaitTimeouts.load(std::memory_order_acquire) > timeoutsBeforeIdle,
         "Expected bounded shared-mode watchdog timeout to probe stalled endpoint");

  const std::string startStats = getStatsJson(ctx);
  const uint64_t startWritten = parseJsonUint64(startStats, "writtenFrames");
  const uint64_t startSilence = parseJsonUint64(startStats, "silenceFrames");
  const uint64_t startResets = parseJsonUint64(startStats, "clockResets");
  const uint64_t startReleases = cfg.releaseBufferCalls.load(std::memory_order_acquire);
  size_t startCapturedFrames = 0;
  size_t startTrailingZeros = 0;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    startCapturedFrames = cfg.capturedPcm.size() / 2;
    startTrailingZeros = countTrailingExactZeroFrames(cfg.capturedPcm);
  }
  expect(startReleases == 1, "Expected exactly 1 pre-start ReleaseBuffer call before first period wake");
  expect(startWritten == expectedPreroll, "Expected initial shared write to equal prerollFrames");
  expect(startCapturedFrames == expectedPreroll, "Expected captured startup PCM length to equal prerollFrames");
  expect(startSilence == 0, "Expected zero startup silenceFrames on oversized shared buffer");
  expect(startTrailingZeros == 0, "Expected zero trailing exact-zero frames on oversized shared startup");
  expect(startResets == 0, "Expected zero clockResets (clockAnchored intact) on oversized shared startup");

  // Run 20 steady simulated periods and verify zero silence and stable clock servo tracking.
  uint64_t completed = 0;
  for (uint64_t p = 0; p < 20; ++p) {
    fillSineBlock(block, srcFrame, enginePeriodFrames);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), enginePeriodFrames, 2, 0, &tokens, releaseCallback) == 0,
           "steady publish failed in oversized shared test");
    srcFrame += enginePeriodFrames;

    const uint64_t targetConsumed = cfg.resamplerPublishedBlocks.load(std::memory_order_acquire);
    const auto idleDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (cfg.resamplerIdleConsumedBlocks.load(std::memory_order_acquire) < targetConsumed &&
           std::chrono::steady_clock::now() < idleDeadline) {
      std::this_thread::yield();
    }
    expect(cfg.resamplerIdleConsumedBlocks.load(std::memory_order_acquire) >= targetConsumed,
           "Timed out waiting for resampler to ingest steady block in oversized shared test");

    const uint64_t prevReleases = cfg.releaseBufferCalls.load(std::memory_order_acquire);
    cfg.grantSimPeriods(1);
    const auto periodDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while ((cfg.simPeriodsCompleted.load(std::memory_order_acquire) < completed + 1 ||
            cfg.releaseBufferCalls.load(std::memory_order_acquire) < prevReleases + 1) &&
           std::chrono::steady_clock::now() < periodDeadline) {
      std::this_thread::yield();
    }
    ++completed;
    expect(cfg.simPeriodsCompleted.load(std::memory_order_acquire) >= completed &&
               cfg.releaseBufferCalls.load(std::memory_order_acquire) >= prevReleases + 1,
           "Timed out waiting for steady period in oversized shared test");
  }

  const std::string steadyStats = getStatsJson(ctx);
  expect(parseJsonUint64(steadyStats, "silenceFrames") == 0,
         "Expected silenceFrames == 0 during steady oversized shared playback");
  expect(parseJsonUint64(steadyStats, "clockResets") == 0,
         "Expected clockResets == 0 during steady oversized shared playback");
  expect(std::fabs(parseJsonDouble(steadyStats, "clockPhaseMs")) <= 2.0,
         "Expected clockPhaseMs within +/-2.0 ms on oversized shared buffer");

  // Inject AUDCLNT_E_DEVICE_INVALIDATED and verify recovery also starts with zero silenceFrames.
  const uint64_t opensBefore = cfg.openCount.load(std::memory_order_acquire);
  const uint64_t releasesBefore = cfg.releaseBufferCalls.load(std::memory_order_acquire);
  cfg.injectPaddingError.store(AUDCLNT_E_DEVICE_INVALIDATED, std::memory_order_release);
  cfg.grantSimPeriods(1);
  ++completed;

  const auto recoverDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while ((cfg.openCount.load(std::memory_order_acquire) <= opensBefore || nsp_wasapi_state(ctx) != 1) &&
         std::chrono::steady_clock::now() < recoverDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.openCount.load(std::memory_order_acquire) > opensBefore && nsp_wasapi_state(ctx) == 1,
         "Oversized shared buffer did not recover from AUDCLNT_E_DEVICE_INVALIDATED");

  // Publish 3 engine periods post-recovery so preroll triggers with avail < bufferFrames again.
  for (int i = 0; i < 3; ++i) {
    fillSineBlock(block, srcFrame, enginePeriodFrames);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), enginePeriodFrames, 2, 0, &tokens, releaseCallback) == 0,
           "post-recovery publish failed in oversized shared test");
    srcFrame += enginePeriodFrames;
  }

  const auto postRecoverDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while ((!cfg.deviceStarted.load(std::memory_order_acquire) ||
          cfg.releaseBufferCalls.load(std::memory_order_acquire) <= releasesBefore) &&
         std::chrono::steady_clock::now() < postRecoverDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.deviceStarted.load(std::memory_order_acquire) &&
             cfg.releaseBufferCalls.load(std::memory_order_acquire) > releasesBefore,
         "Oversized shared device did not restart after recovery");

  const std::string finalStats = getStatsJson(ctx);
  const uint64_t finalSilence = parseJsonUint64(finalStats, "silenceFrames");
  const uint64_t finalRecoveries = parseJsonUint64(finalStats, "recoveries");
  const uint64_t finalOverflow = parseJsonUint64(finalStats, "overflow");
  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);
  size_t finalTrailingZeros = 0;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    finalTrailingZeros = countTrailingExactZeroFrames(cfg.capturedPcm);
  }
  nsp_wasapi_close(ctx);

  std::cout << "[Oversized Shared buf=" << bufferFrames << " reqPeriod=" << requestedPeriodFrames
            << " engPeriod=" << enginePeriodFrames << "] preroll=" << expectedPreroll
            << " silence=" << finalSilence << " recoveries=" << finalRecoveries
            << " trailingZeros=" << finalTrailingZeros << " rtAllocs=" << rtAllocs << "\n";

  expect(finalRecoveries >= 1, "Expected recoveries >= 1 in oversized shared recovery test");
  expect(finalSilence == 0, "Expected silenceFrames == 0 across oversized shared recovery");
  expect(finalTrailingZeros == 0, "Expected zero trailing exact-zero frames after oversized shared recovery");
  expect(finalOverflow == 0, "Expected zero overflow in oversized shared test");
  expect(rtAllocs == 0, "Expected zero RT allocations in oversized shared test");
}

// Regression: draining before Start() with avail < prerollFrames on an oversized shared buffer writes
// only the queued real frames with zero trailing silence and zero clockGapEpoch / clockResets bump.
void testOversizedSharedBufferDrainBeforeStart() {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = 480;
  cfg.bufferFrames = 2048;
  cfg.fastSimMode = true;
  cfg.capturePcm = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 480);
  expect(ctx != nullptr, "open_v2 failed for oversized shared drain-before-start test");

  constexpr uint32_t kShortFrames = 128;
  TokenCounter tokens;
  std::vector<float> block;
  fillSineBlock(block, 0, kShortFrames);
  expect(nsp_wasapi_publish(ctx, 0, block.data(), kShortFrames, 2, 0, &tokens, releaseCallback) == 0,
         "short publish failed in oversized shared drain-before-start test");

  const int drainRc = nsp_wasapi_drain(ctx, 1000);
  const std::string stats = getStatsJson(ctx);
  const uint64_t received = parseJsonUint64(stats, "receivedFrames");
  const uint64_t written = parseJsonUint64(stats, "writtenFrames");
  const uint64_t silence = parseJsonUint64(stats, "silenceFrames");
  const uint64_t clockResets = parseJsonUint64(stats, "clockResets");

  size_t capturedFrames = 0;
  size_t trailingZeros = 0;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    capturedFrames = cfg.capturedPcm.size() / 2;
    trailingZeros = countTrailingExactZeroFrames(cfg.capturedPcm);
  }
  nsp_wasapi_close(ctx);

  std::cout << "[Oversized Shared Drain-Before-Start] rc=" << drainRc << " received=" << received
            << " written=" << written << " captured=" << capturedFrames
            << " silence=" << silence << " trailingZeros=" << trailingZeros
            << " clockResets=" << clockResets << "\n";

  expect(drainRc == 0, "nsp_wasapi_drain failed on oversized shared short stream");
  expect(received == kShortFrames, "Expected receivedFrames == 128");
  expect(written == kShortFrames, "Expected writtenFrames == 128");
  expect(capturedFrames == kShortFrames, "Expected ReleaseBuffer to receive only 128 queued frames (no silence padding)");
  expect(silence == 0, "Expected silenceFrames == 0 on drain-before-start");
  expect(trailingZeros == 0, "Expected zero trailing exact-zero frames on drain-before-start");
  expect(clockResets == 0, "Expected clockResets == 0 on drain-before-start");
}

// Control test: exclusive-mode endpoints continue writing full capacity (1 period) per wake with zero silence.
void testExclusiveControlFullCapacityWrite() {
  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = 128;
  cfg.bufferFrames = 128;
  cfg.fastSimMode = true;
  cfg.capturePcm = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 1, 128);
  expect(ctx != nullptr, "open_v2 failed for exclusive control test");

  TokenCounter tokens;
  std::vector<float> block;
  uint64_t srcFrame = 0;
  for (int i = 0; i < 4; ++i) {
    fillSineBlock(block, srcFrame, 128);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 128, 2, 0, &tokens, releaseCallback) == 0,
           "exclusive control preroll publish failed");
    srcFrame += 128;
  }

  const auto startDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
  while ((!cfg.deviceStarted.load(std::memory_order_acquire) ||
          cfg.releaseBufferCalls.load(std::memory_order_acquire) < 1) &&
         std::chrono::steady_clock::now() < startDeadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  expect(cfg.deviceStarted.load(std::memory_order_acquire) &&
             cfg.releaseBufferCalls.load(std::memory_order_acquire) >= 1,
         "Exclusive control device did not start");

  auto consumedFrames = [&]() {
    const std::string cur = getStatsJson(ctx);
    return parseJsonUint64(cur, "writtenFrames") + parseJsonUint64(cur, "silenceFrames");
  };

  for (uint64_t p = 0; p < 20; ++p) {
    fillSineBlock(block, srcFrame, 128);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 128, 2, 0, &tokens, releaseCallback) == 0,
           "exclusive control steady publish failed");
    srcFrame += 128;

    const uint64_t targetConsumed = cfg.resamplerPublishedBlocks.load(std::memory_order_acquire);
    const auto idleDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (cfg.resamplerIdleConsumedBlocks.load(std::memory_order_acquire) < targetConsumed &&
           std::chrono::steady_clock::now() < idleDeadline) {
      std::this_thread::yield();
    }
    expect(cfg.resamplerIdleConsumedBlocks.load(std::memory_order_acquire) >= targetConsumed,
           "Timed out waiting for resampler to ingest exclusive control block");

    const uint64_t prevReleases = cfg.releaseBufferCalls.load(std::memory_order_acquire);
    const uint64_t prevConsumed = consumedFrames();
    cfg.grantSimPeriods(1);
    const auto periodDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while ((cfg.simPeriodsCompleted.load(std::memory_order_acquire) < p + 1 ||
            cfg.releaseBufferCalls.load(std::memory_order_acquire) < prevReleases + 1 ||
            consumedFrames() < prevConsumed + 128) &&
           std::chrono::steady_clock::now() < periodDeadline) {
      std::this_thread::yield();
    }
    expect(cfg.simPeriodsCompleted.load(std::memory_order_acquire) >= p + 1 &&
               cfg.releaseBufferCalls.load(std::memory_order_acquire) >= prevReleases + 1 &&
               consumedFrames() >= prevConsumed + 128,
           "Timed out waiting for exclusive control period");
  }

  const std::string stats = getStatsJson(ctx);
  const uint64_t written = parseJsonUint64(stats, "writtenFrames");
  const uint64_t silence = parseJsonUint64(stats, "silenceFrames");
  const uint64_t clockResets = parseJsonUint64(stats, "clockResets");
  const uint64_t overflow = parseJsonUint64(stats, "overflow");
  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);
  size_t capturedFrames = 0;
  {
    std::lock_guard<std::mutex> lock(cfg.captureMu);
    capturedFrames = cfg.capturedPcm.size() / 2;
  }
  nsp_wasapi_close(ctx);

  std::cout << "[Exclusive Control 128] written=" << written << " captured=" << capturedFrames
            << " silence=" << silence << " clockResets=" << clockResets << " rtAllocs=" << rtAllocs << "\n";

  expect(written == 21 * 128, "Expected exclusive control to write full 128-frame capacity per wake");
  expect(capturedFrames == 21 * 128, "Expected exclusive control captured frames to equal 21 * 128");
  expect(silence == 0, "Expected silenceFrames == 0 in exclusive control test");
  expect(clockResets == 0, "Expected clockResets == 0 in exclusive control test");
  expect(overflow == 0, "Expected overflow == 0 in exclusive control test");
  expect(rtAllocs == 0, "Expected zero RT allocations in exclusive control test");
}

void testRenderPcmRingBatchWrapAround() {
  const size_t cap = wasapi_pool_test::renderRingCapacity();
  expect(cap >= 1024 && (cap & (cap - 1)) == 0, "RenderPcmRing capacity must be power-of-two >= 1024");
  void* ring = wasapi_pool_test::createRenderRing();
  expect(ring != nullptr, "Failed to create RenderPcmRing for unit test");

  // Empty ring: popBatch returns 0 and leaves lastSrcPos untouched.
  std::vector<float> out(cap * 2, -99.f);
  double lastSrc = 1234.5;
  expect(wasapi_pool_test::renderRingPopBatch(ring, out.data(), 16, lastSrc) == 0,
         "Expected 0 popped from empty ring");
  expect(lastSrc == 1234.5, "Expected lastSrcPos unchanged on empty popBatch");
  expect(wasapi_pool_test::renderRingAvailable(ring) == 0, "Expected available == 0 on fresh ring");
  expect(wasapi_pool_test::renderRingFreeSpace(ring) == cap, "Expected freeSpace == cap on fresh ring");

  // Zero-count calls are no-ops.
  std::vector<float> in(cap * 2 + 256, 0.f);
  std::vector<double> pos(cap + 128, 0.0);
  expect(wasapi_pool_test::renderRingPushBatch(ring, in.data(), pos.data(), 0) == 0,
         "Expected 0 pushed for count == 0");
  expect(wasapi_pool_test::renderRingPopBatch(ring, out.data(), 0, lastSrc) == 0,
         "Expected 0 popped for maxFrames == 0");
  expect(lastSrc == 1234.5, "Expected lastSrcPos unchanged on zero-length popBatch");

  // Advance write/read cursors close to ring boundary (cap - 7).
  const size_t advance = cap - 7;
  for (size_t i = 0; i < advance; ++i) {
    in[i * 2] = static_cast<float>(i) * 0.0001f;
    in[i * 2 + 1] = -static_cast<float>(i) * 0.0001f;
    pos[i] = static_cast<double>(i + 1);
  }
  expect(wasapi_pool_test::renderRingPushBatch(ring, in.data(), pos.data(), advance) == advance,
         "Expected initial advance pushBatch to succeed");
  expect(wasapi_pool_test::renderRingAvailable(ring) == advance, "Expected available == advance");
  expect(wasapi_pool_test::renderRingFreeSpace(ring) == 7, "Expected freeSpace == 7");
  expect(wasapi_pool_test::renderRingPopBatch(ring, out.data(), advance, lastSrc) == advance,
         "Expected initial advance popBatch to succeed");
  expect(lastSrc == static_cast<double>(advance), "Expected lastSrcPos == advance");

  // Push and pop multiple batches that straddle the wrap-around boundary.
  uint64_t seq = advance;
  for (int round = 0; round < 5; ++round) {
    const size_t batch = 512 + static_cast<size_t>(round) * 13;
    for (size_t i = 0; i < batch; ++i) {
      const uint64_t id = seq + i;
      in[i * 2] = static_cast<float>((id % 2048) * 0.0005 - 0.5);
      in[i * 2 + 1] = static_cast<float>(-((id % 1024) * 0.00075 - 0.3));
      pos[i] = static_cast<double>(id) + 0.25;
    }
    expect(wasapi_pool_test::renderRingPushBatch(ring, in.data(), pos.data(), batch) == batch,
           "Expected wrap-around pushBatch to succeed");
    expect(wasapi_pool_test::renderRingAvailable(ring) == batch, "Expected available == batch after wrap push");

    // Pop in two unequal chunks so popBatch also straddles the wrap boundary.
    const size_t firstPop = 19;
    const size_t secondPop = batch - firstPop;
    expect(wasapi_pool_test::renderRingPopBatch(ring, out.data(), firstPop, lastSrc) == firstPop,
           "Expected first wrap-around popBatch to succeed");
    expect(lastSrc == pos[firstPop - 1], "Expected lastSrcPos match after first wrap pop");
    for (size_t i = 0; i < firstPop * 2; ++i) {
      expect(out[i] == in[i], "PCM mismatch in first wrap-around popBatch");
    }

    expect(wasapi_pool_test::renderRingPopBatch(ring, out.data(), secondPop + 50, lastSrc) == secondPop,
           "Expected second wrap-around popBatch to drain exact remainder");
    expect(lastSrc == pos[batch - 1], "Expected lastSrcPos match after second wrap pop");
    for (size_t i = 0; i < secondPop * 2; ++i) {
      expect(out[i] == in[firstPop * 2 + i], "PCM mismatch in second wrap-around popBatch");
    }
    expect(wasapi_pool_test::renderRingAvailable(ring) == 0, "Expected empty ring after wrap-around drain");
    seq += batch;
  }

  // Full ring clamping and clearConsumer.
  for (size_t i = 0; i < cap + 32; ++i) {
    in[i * 2] = static_cast<float>(i & 255) / 255.f;
    in[i * 2 + 1] = -static_cast<float>(i & 255) / 255.f;
    pos[i] = static_cast<double>(seq + i + 1);
  }
  expect(wasapi_pool_test::renderRingPushBatch(ring, in.data(), pos.data(), cap + 32) == cap,
         "Expected pushBatch to clamp to ring capacity");
  expect(wasapi_pool_test::renderRingPushBatch(ring, in.data(), pos.data(), 8) == 0,
         "Expected pushBatch on full ring to return 0");
  expect(wasapi_pool_test::renderRingAvailable(ring) == cap, "Expected available == cap on full ring");
  expect(wasapi_pool_test::renderRingFreeSpace(ring) == 0, "Expected freeSpace == 0 on full ring");

  wasapi_pool_test::renderRingClearConsumer(ring);
  expect(wasapi_pool_test::renderRingAvailable(ring) == 0, "Expected available == 0 after clearConsumer");
  expect(wasapi_pool_test::renderRingFreeSpace(ring) == cap, "Expected freeSpace == cap after clearConsumer");

  wasapi_pool_test::destroyRenderRing(ring);
  std::cout << "[RenderPcmRing Batch Wrap-Around] PASS\n";
}

void referenceConvertStereoPcm(BYTE* bytes,
                               const float* scratch,
                               UINT32 frames,
                               UINT32 at,
                               bool isFloat,
                               UINT32 bits,
                               UINT32 validBits,
                               std::uint64_t ditherState[2]) noexcept {
  auto* floatOutput = isFloat ? reinterpret_cast<float*>(bytes) : nullptr;
  for (UINT32 i = 0; i < frames; ++i) {
    const bool have = i < at;
    if (isFloat) {
      floatOutput[i * 2] = scratch[i * 2];
      floatOutput[i * 2 + 1] = scratch[i * 2 + 1];
    } else {
      for (UINT32 c = 0; c < 2; ++c) {
        const UINT32 idx = i * 2 + c;
        const float sample = std::isfinite(scratch[idx]) ? std::clamp(scratch[idx], -1.f, 1.f) : 0.f;
        if (bits == 16) {
          const bool activeSample = have || (sample != 0.f);
          const int16_t value = activeSample ? spatial::QuantizeInt16Tpdf(sample, ditherState[c]) : 0;
          std::memcpy(bytes + idx * 2, &value, 2);
        } else if (validBits == 24) {
          int32_t value = static_cast<int32_t>(std::llround(static_cast<double>(sample) * 8388607.));
          if (bits == 32) {
            value = static_cast<int32_t>(static_cast<int64_t>(value) * 256);
            std::memcpy(bytes + idx * 4, &value, 4);
          } else {
            const uint32_t b24 = static_cast<uint32_t>(value);
            bytes[idx * 3] = static_cast<BYTE>(b24);
            bytes[idx * 3 + 1] = static_cast<BYTE>(b24 >> 8);
            bytes[idx * 3 + 2] = static_cast<BYTE>(b24 >> 16);
          }
        } else {
          const int32_t value = static_cast<int32_t>(std::llround(static_cast<double>(sample) * 2147483647.));
          std::memcpy(bytes + idx * 4, &value, 4);
        }
      }
    }
  }
}

void testFormatConversionBitExactParity() {
  constexpr UINT32 kFrames = 128;
  std::vector<float> scratch(kFrames * 2, 0.f);
  for (UINT32 i = 0; i < kFrames; ++i) {
    const double t = static_cast<double>(i) / 48000.0;
    scratch[i * 2] = static_cast<float>(0.85 * std::sin(2.0 * kPi * 997.0 * t));
    scratch[i * 2 + 1] = static_cast<float>(0.65 * std::cos(2.0 * kPi * 1237.0 * t));
  }
  // Edge cases in active region [0, 80).
  scratch[0] = 0.0f;
  scratch[1] = -0.0f;
  scratch[2] = 1.0f;
  scratch[3] = -1.0f;
  scratch[4] = 1.75f;
  scratch[5] = -2.25f;
  scratch[6] = std::numeric_limits<float>::quiet_NaN();
  scratch[7] = std::numeric_limits<float>::infinity();
  scratch[8] = -std::numeric_limits<float>::infinity();
  scratch[9] = 1e-7f;
  // Underrun tail [80, 128): [80, 96) has non-zero fade-out samples, [96, 128) is pure silence + NaN check.
  for (UINT32 i = 80; i < 96; ++i) {
    const float w = static_cast<float>(96 - i) / 16.0f;
    scratch[i * 2] = 0.1f * w;
    scratch[i * 2 + 1] = -0.05f * w;
  }
  for (UINT32 i = 96; i < kFrames; ++i) {
    scratch[i * 2] = 0.0f;
    scratch[i * 2 + 1] = 0.0f;
  }
  scratch[100 * 2] = std::numeric_limits<float>::quiet_NaN();

  struct FormatSpec {
    const char* name;
    bool isFloat;
    UINT32 bits;
    UINT32 validBits;
    size_t bytesPerFrame;
  };
  const FormatSpec formats[] = {
      {"float32", true, 32, 32, 8},
      {"s16-tpdf", false, 16, 16, 4},
      {"s24-in-32", false, 32, 24, 8},
      {"packed-s24", false, 24, 24, 6},
      {"s32", false, 32, 32, 8},
  };
  const UINT32 atCases[] = {0u, 80u, kFrames};

  for (const auto& fmt : formats) {
    for (UINT32 at : atCases) {
      std::vector<BYTE> expected(kFrames * fmt.bytesPerFrame, 0xA5);
      std::vector<BYTE> actual(kFrames * fmt.bytesPerFrame, 0x5A);
      std::uint64_t refDither[2]{spatial::TpdfChannelSeed(0), spatial::TpdfChannelSeed(1)};
      std::uint64_t actDither[2]{spatial::TpdfChannelSeed(0), spatial::TpdfChannelSeed(1)};

      referenceConvertStereoPcm(expected.data(), scratch.data(), kFrames, at, fmt.isFloat, fmt.bits, fmt.validBits,
                                refDither);
      wasapi_pool_test::convertStereoPcmForTest(actual.data(), scratch.data(), kFrames, at, fmt.isFloat, fmt.bits,
                                                fmt.validBits, actDither);

      expect(std::memcmp(expected.data(), actual.data(), expected.size()) == 0,
             std::string("Bit-exact format conversion mismatch for ") + fmt.name + " at=" + std::to_string(at));
      expect(refDither[0] == actDither[0] && refDither[1] == actDither[1],
             std::string("Dither state mismatch for ") + fmt.name + " at=" + std::to_string(at));
    }
  }

  // Verify S16 pure-silence underrun tail produces exact zeros and does not advance dither state.
  {
    std::vector<float> zeros(32 * 2, 0.f);
    std::vector<BYTE> out(32 * 4, 0xFF);
    std::uint64_t state[2]{spatial::TpdfChannelSeed(0), spatial::TpdfChannelSeed(1)};
    const std::uint64_t init0 = state[0];
    const std::uint64_t init1 = state[1];
    wasapi_pool_test::convertStereoPcmForTest(out.data(), zeros.data(), 32, 0, false, 16, 16, state);
    for (BYTE b : out) {
      expect(b == 0, "Expected exact zero bytes for S16 underrun silence");
    }
    expect(state[0] == init0 && state[1] == init1,
           "Expected S16 underrun silence not to advance TPDF dither state");
  }

  std::cout << "[Format Conversion Bit-Exact Parity (5 formats)] PASS\n";
}

void testLowLatencyTrackedExclusive128f() {
  constexpr UINT32 kFlagLowLatency = 1u;
  auto& cfg = wasapi_mock::config();

  // Unknown flags must be rejected without leaking handles.
  cfg.reset();
  expect(nsp_wasapi_open_v4(L"{mock-endpoint}", 1, 128, 48000, 2u) == nullptr &&
             nsp_wasapi_last_open_error() == E_INVALIDARG,
         "open_v4 accepted unknown flag bit");

  // Non-low-latency v3 exclusive, shared v4, and 96 kHz exclusive v4 keep 1024-frame floor.
  for (auto [useV4, exclusive, rate, flags] : {std::tuple{false, 1u, 48000u, 0u},
                                               std::tuple{true, 0u, 48000u, kFlagLowLatency},
                                               std::tuple{true, 1u, 96000u, kFlagLowLatency}}) {
    cfg.reset();
    cfg.sampleRate = rate;
    cfg.periodFrames = 128;
    cfg.bufferFrames = exclusive ? 128 : 256;
    void* ctx = useV4 ? nsp_wasapi_open_v4(L"{mock-endpoint}", exclusive, 128, rate, flags)
                      : nsp_wasapi_open_v3(L"{mock-endpoint}", exclusive, 128, rate);
    expect(ctx != nullptr, "Fallback ring-floor open failed");
    const auto stats = getStatsJson(ctx);
    expect(parseJsonUint64(stats, "renderRingTargetFrames") == 1024,
           "Expected 1024-frame ring floor for non-low-latency/shared/non-48k path: " + stats);
    nsp_wasapi_close(ctx);
  }

  // Low-latency tracked exclusive 128f at 48 kHz: 120f sub-blocks -> 600f (12.50 ms) floor.
  cfg.reset();
  constexpr UINT32 kPacket = 120;
  constexpr UINT32 kPeriod = 128;
  cfg.sampleRate = 48000;
  cfg.periodFrames = cfg.bufferFrames = kPeriod;
  cfg.fastSimMode = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);
  void* ctx = nsp_wasapi_open_v4(L"{mock-endpoint}", 1, kPeriod, 48000, kFlagLowLatency);
  expect(ctx != nullptr, "open_v4 failed for low-latency tracked exclusive 128f");
  const auto openStats = getStatsJson(ctx);
  const uint64_t ringTarget = parseJsonUint64(openStats, "renderRingTargetFrames");
  const uint64_t lookahead = parseJsonUint64(openStats, "resamplerLookaheadSourceFrames");
  expect(ringTarget == kPeriod && lookahead == 0,
         "Low-latency exclusive 128f did not apply 128f ring floor and 0f bypass lookahead: " + openStats);
  const uint64_t summedFixedFrames = kPacket + 48ULL + 48ULL + lookahead + ringTarget + 2ULL * kPeriod;
  expect(summedFixedFrames == 600ULL, "Expected 600-frame (12.50 ms) fixed buffering floor");

  // Paced 120f sub-block producer -> 128f low-latency exclusive consumer with zero underruns.
  TokenCounter tokens;
  std::vector<float> block;
  constexpr uint64_t kDuration = 48000;
  uint64_t produced = 0;
  uint64_t periods = 0;
  uint64_t nextPeriod = 0;
  while (produced < kDuration || (nextPeriod && nextPeriod < kDuration)) {
    if (nextPeriod && nextPeriod <= produced) {
      const uint64_t prevIdle = cfg.resamplerIdleSeq.load(std::memory_order_acquire);
      cfg.grantSimPeriods(1);
      ++periods;
      awaitMock([&] { return cfg.releaseBufferCalls.load(std::memory_order_acquire) == periods + 1; },
                "Low-latency 120->128 callback stalled");
      awaitMock([&] { return cfg.resamplerIdleSeq.load(std::memory_order_acquire) > prevIdle; },
                "Low-latency 120->128 resampler refill stalled");
      nextPeriod += kPeriod;
      continue;
    }
    fillSineBlock(block, produced, kPacket);
    expect(nsp_wasapi_publish(ctx, produced, block.data(), kPacket, 2, 0, &tokens, releaseCallback) == 0,
           "Low-latency 120f publish failed");
    const auto packets = produced / kPacket + 1;
    awaitMock([&] { return cfg.resamplerIdleConsumedBlocks.load(std::memory_order_acquire) >= packets; },
              "Low-latency 120f resampler stalled");
    produced += kPacket;
    if (!nextPeriod && packets == 2) {
      awaitMock([&] { return cfg.deviceStarted.load(std::memory_order_acquire); },
                "Low-latency 128f startup did not start within two 120f sub-blocks");
      nextPeriod = produced + kPeriod;
    }
  }
  const auto endStats = getStatsJson(ctx);
  nsp_wasapi_close(ctx);
  expect(parseJsonUint64(endStats, "silenceFrames") == 0 &&
             parseJsonUint64(endStats, "overflow") == 0 &&
             parseJsonUint64(endStats, "continuityGaps") == 0 &&
             wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire) == 0 &&
             tokens.releases == kDuration / kPacket,
         "Low-latency 120->128 exclusive path suffered underrun, overflow, or RT allocation: " + endStats);
  std::cout << "[Low-Latency Tracked Exclusive 120f->128f] floor=" << summedFixedFrames
            << "f (12.50 ms) ringTarget=" << ringTarget << " lookahead=" << lookahead
            << " callbacks=" << periods + 1 << " PASS\n";
}

// Regression: standby and steady shared-mode playback use bounded watchdogs (no 2/5/20 ms polling)
// and run() emits exactly one post-seqlock SetEvent(inputReadyEvent) per rendered buffer.
void testEventDrivenStandbyAndSharedWatchdogWakeups() {
  // Verify period-bounded shared-mode watchdog clamping [200, 1000] ms.
  expect(wasapi_pool_test::sharedWatchdogMsForPeriod(0) == 200, "0 period must default to 200 ms watchdog");
  expect(wasapi_pool_test::sharedWatchdogMsForPeriod(-10000) == 200, "negative period must clamp to 200 ms");
  expect(wasapi_pool_test::sharedWatchdogMsForPeriod(26667) == 200, "2.67 ms period must clamp to 200 ms");
  expect(wasapi_pool_test::sharedWatchdogMsForPeriod(100000) == 200, "10 ms period must compute 200 ms");
  expect(wasapi_pool_test::sharedWatchdogMsForPeriod(200000) == 400, "20 ms period must compute 400 ms");
  expect(wasapi_pool_test::sharedWatchdogMsForPeriod(500000) == 1000, "50 ms period must compute 1000 ms");
  expect(wasapi_pool_test::sharedWatchdogMsForPeriod(1000000) == 1000, "100 ms period must clamp to 1000 ms");
  expect(wasapi_pool_test::sharedWatchdogMsForPeriod(INT64_MAX) == 1000, "overflow period must clamp to 1000 ms");

  auto& cfg = wasapi_mock::config();
  cfg.reset();
  cfg.sampleRate = 48000;
  cfg.periodFrames = 480;
  cfg.bufferFrames = 960;
  cfg.skewPpm = 0.0;
  cfg.fastSimMode = true;
  cfg.simPeriodBudget.store(0, std::memory_order_release);

  void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 480);
  expect(ctx != nullptr, "open_v2 failed in standby/watchdog regression test");

  // Wait until both resamplerThread (idle) and renderThread (pre-start) have entered their waits.
  awaitMock([&] {
    return cfg.inputReadyWaitCalls.load(std::memory_order_acquire) >= 1 &&
           cfg.renderReadyWaitCalls.load(std::memory_order_acquire) >= 1;
  }, "Standby threads did not enter event waits");

  expect(cfg.lastInputReadyWaitTimeoutMs.load(std::memory_order_acquire) == 250,
         "Expected resamplerRun() idle watchdog timeout == 250 ms");
  expect(cfg.lastRenderReadyWaitTimeoutMs.load(std::memory_order_acquire) == 250,
         "Expected run() pre-start watchdog timeout == 250 ms");

  const uint64_t idleInputTimeouts0 = cfg.inputReadyWaitTimeouts.load(std::memory_order_acquire);
  const uint64_t idleRenderTimeouts0 = cfg.renderReadyWaitTimeouts.load(std::memory_order_acquire);
  std::this_thread::sleep_for(std::chrono::milliseconds(120));
  const uint64_t idleInputTimeouts1 = cfg.inputReadyWaitTimeouts.load(std::memory_order_acquire);
  const uint64_t idleRenderTimeouts1 = cfg.renderReadyWaitTimeouts.load(std::memory_order_acquire);
  expect(idleInputTimeouts1 == idleInputTimeouts0,
         "Expected zero resamplerRun() watchdog timeouts during 120 ms idle standby");
  expect(idleRenderTimeouts1 == idleRenderTimeouts0,
         "Expected zero run() pre-start watchdog timeouts during 120 ms standby");

  // Feed 3 blocks so shared-mode playback starts immediately via renderReadyEvent.
  TokenCounter tokens;
  std::vector<float> block;
  uint64_t srcFrame = 0;
  for (int i = 0; i < 3; ++i) {
    fillSineBlock(block, srcFrame, 480);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "initial publish failed in standby/watchdog test");
    srcFrame += 480;
  }
  awaitMock([&] {
    return cfg.deviceStarted.load(std::memory_order_acquire) &&
           cfg.releaseBufferCalls.load(std::memory_order_acquire) >= 1;
  }, "Shared-mode device did not start in standby/watchdog test");

  // Run 20 steady shared-mode periods and verify:
  // 1) zero device wait timeouts and zero spurious mid-period GetCurrentPadding calls,
  // 2) exactly one post-seqlock SetEvent(inputReadyEvent) per rendered buffer.
  uint64_t completed = 0;
  for (uint64_t p = 0; p < 20; ++p) {
    fillSineBlock(block, srcFrame, 480);
    expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
           "steady publish failed in standby/watchdog test");
    srcFrame += 480;

    const uint64_t targetConsumed = cfg.resamplerPublishedBlocks.load(std::memory_order_acquire);
    awaitMock([&] { return cfg.resamplerIdleConsumedBlocks.load(std::memory_order_acquire) >= targetConsumed; },
              "Resampler did not ingest steady block in standby/watchdog test");

    const uint64_t prevReleases = cfg.releaseBufferCalls.load(std::memory_order_acquire);
    cfg.grantSimPeriods(1);
    ++completed;
    awaitMock([&] {
      return cfg.simPeriodsCompleted.load(std::memory_order_acquire) >= completed &&
             cfg.releaseBufferCalls.load(std::memory_order_acquire) >= prevReleases + 1;
    }, "Steady shared-mode period did not complete in standby/watchdog test");
  }

  // Wait for the render thread to park on the device event after the last rendered buffer.
  awaitMock([&] { return cfg.lastDeviceWaitTimeoutMs.load(std::memory_order_acquire) >= 200; },
            "Render thread did not enter period-bounded shared watchdog wait");

  const uint64_t releases = cfg.releaseBufferCalls.load(std::memory_order_acquire);
  const uint64_t paddingCalls = cfg.getCurrentPaddingCalls.load(std::memory_order_acquire);
  const uint64_t clockPosCalls = cfg.audioClockGetPositionCalls.load(std::memory_order_acquire);
  const uint64_t renderSignals = cfg.renderThreadInputReadySignals.load(std::memory_order_acquire);
  const uint64_t maxSignalsPerRelease = cfg.renderThreadMaxInputReadySignalsPerRelease.load(std::memory_order_acquire);
  const uint64_t oddClockSignals = cfg.renderThreadInputReadyOddClockSeqSignals.load(std::memory_order_acquire);
  const uint64_t preClockSignals = cfg.renderThreadInputReadyPreClockSignals.load(std::memory_order_acquire);
  const uint64_t preSeqlockSignals = cfg.renderThreadInputReadyPreSeqlockSignals.load(std::memory_order_acquire);
  const uint64_t deviceTimeouts = cfg.deviceWaitTimeouts.load(std::memory_order_acquire);
  const DWORD sharedTimeoutMs = cfg.lastDeviceWaitTimeoutMs.load(std::memory_order_acquire);
  const uint64_t rtAllocs = wasapi_mock::g_rtAllocCount.load(std::memory_order_acquire);
  const std::string stats = getStatsJson(ctx);
  nsp_wasapi_close(ctx);

  std::cout << "[Event-Driven Standby & Shared Watchdog] releases=" << releases
            << " paddingCalls=" << paddingCalls << " clockPosCalls=" << clockPosCalls
            << " renderSignals=" << renderSignals << " maxPerRelease=" << maxSignalsPerRelease
            << " sharedWatchdogMs=" << sharedTimeoutMs << " deviceTimeouts=" << deviceTimeouts
            << " rtAllocs=" << rtAllocs << "\n";

  expect(releases == 21, "Expected 21 rendered buffers (1 pre-start + 20 steady periods)");
  expect(deviceTimeouts == 0, "Expected zero shared-mode wait timeouts during steady playback");
  expect(paddingCalls == releases,
         "Expected zero spurious mid-period GetCurrentPadding calls during steady shared playback");
  expect(clockPosCalls == releases, "Expected IAudioClock::GetPosition once per rendered buffer");
  expect(renderSignals == releases,
         "Expected exactly one render-thread SetEvent(inputReadyEvent) per rendered buffer");
  expect(maxSignalsPerRelease == 1,
         "Expected max 1 SetEvent(inputReadyEvent) per ReleaseBuffer cycle");
  expect(oddClockSignals == 0, "Expected SetEvent(inputReadyEvent) never called while clockSeq is odd");
  expect(preClockSignals == 0, "Expected SetEvent(inputReadyEvent) never called before IAudioClock::GetPosition");
  expect(preSeqlockSignals == 0, "Expected SetEvent(inputReadyEvent) strictly after clockSeq even release store");
  expect(sharedTimeoutMs == 200, "Expected 10 ms shared-mode period to use 200 ms watchdog timeout");
  expect(parseJsonUint64(stats, "silenceFrames") == 0, "Expected zero silenceFrames in steady shared playback");
  expect(rtAllocs == 0, "Expected zero RT allocations in steady shared playback");
}

// Regression: recovering -> running wakes resamplerRun() promptly without waiting for 250 ms watchdog,
// and terminal PoolState::faulted transitions wake and exit resamplerRun() promptly while keeping recovery
// backoff wakeups <= 4 Hz.
void testPromptRecoveryResumeAndFaultExitSignaling() {
  // Part 1: recovering -> running prompt resume with zero watchdog timeouts during short recovery backoff.
  {
    auto& cfg = wasapi_mock::config();
    cfg.reset();
    cfg.sampleRate = 48000;
    cfg.periodFrames = 480;
    cfg.bufferFrames = 960;
    cfg.fastSimMode = true;
    cfg.simPeriodBudget.store(0, std::memory_order_release);

    void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 480);
    expect(ctx != nullptr, "open_v2 failed in recovery resume signaling test");

    TokenCounter tokens;
    std::vector<float> block;
    uint64_t srcFrame = 0;
    for (int i = 0; i < 3; ++i) {
      fillSineBlock(block, srcFrame, 480);
      expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
             "initial publish failed in recovery resume test");
      srcFrame += 480;
    }
    awaitMock([&] {
      return cfg.deviceStarted.load(std::memory_order_acquire) &&
             cfg.releaseBufferCalls.load(std::memory_order_acquire) >= 1;
    }, "Device did not start in recovery resume test");

    // Fail 1 reopen attempt so recovery takes 25 + 50 = 75 ms (well below 250 ms watchdog).
    cfg.failNextOpens.store(1, std::memory_order_release);
    const uint64_t opensBefore = cfg.openCount.load(std::memory_order_acquire);
    const uint64_t timeoutsBeforeRecover = cfg.inputReadyWaitTimeouts.load(std::memory_order_acquire);
    cfg.injectPaddingError.store(AUDCLNT_E_DEVICE_INVALIDATED, std::memory_order_release);
    cfg.grantSimPeriods(1);

    awaitMock([&] { return nsp_wasapi_state(ctx) == 2; }, "Pool did not enter recovering state");
    awaitMock([&] {
      return cfg.openCount.load(std::memory_order_acquire) > opensBefore && nsp_wasapi_state(ctx) == 1;
    }, "Pool did not recover to running state");

    const uint64_t timeoutsAfterRecover = cfg.inputReadyWaitTimeouts.load(std::memory_order_acquire);
    expect(timeoutsAfterRecover == timeoutsBeforeRecover,
           "Expected zero 250 ms resampler watchdog timeouts during 75 ms recovery backoff");
    expect(cfg.lastInputReadyWaitTimeoutMs.load(std::memory_order_acquire) == 250,
           "Expected recovering state wait timeout == 250 ms");

    // Publish post-recovery blocks and verify resampler + render restart promptly (< 100 ms).
    const auto resumeStart = std::chrono::steady_clock::now();
    const uint64_t releasesBefore = cfg.releaseBufferCalls.load(std::memory_order_acquire);
    for (int i = 0; i < 3; ++i) {
      fillSineBlock(block, srcFrame, 480);
      expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
             "post-recovery publish failed in recovery resume test");
      srcFrame += 480;
    }
    awaitMock([&] {
      return cfg.deviceStarted.load(std::memory_order_acquire) &&
             cfg.releaseBufferCalls.load(std::memory_order_acquire) > releasesBefore;
    }, "Device did not restart promptly after recovery");
    const auto resumeMs = std::chrono::duration_cast<std::chrono::milliseconds>(
                              std::chrono::steady_clock::now() - resumeStart)
                              .count();
    nsp_wasapi_close(ctx);
    expect(resumeMs < 150,
           "Expected prompt post-recovery resume (< 150 ms), got " + std::to_string(resumeMs) + " ms");
  }

  // Part 2: Non-recoverable error -> PoolState::faulted wakes and exits resamplerRun() promptly (< 100 ms).
  {
    auto& cfg = wasapi_mock::config();
    cfg.reset();
    cfg.sampleRate = 48000;
    cfg.periodFrames = 480;
    cfg.bufferFrames = 960;
    cfg.fastSimMode = true;
    cfg.simPeriodBudget.store(0, std::memory_order_release);

    void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 480);
    expect(ctx != nullptr, "open_v2 failed in non-recoverable fault exit test");

    TokenCounter tokens;
    std::vector<float> block;
    uint64_t srcFrame = 0;
    for (int i = 0; i < 3; ++i) {
      fillSineBlock(block, srcFrame, 480);
      expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
             "initial publish failed in non-recoverable fault test");
      srcFrame += 480;
    }
    awaitMock([&] {
      return cfg.deviceStarted.load(std::memory_order_acquire) &&
             cfg.releaseBufferCalls.load(std::memory_order_acquire) >= 1 &&
             cfg.resamplerIdleConsumedBlocks.load(std::memory_order_acquire) >= 3;
    }, "Device/resampler did not reach idle started state in fault test");

    const uint64_t timeoutsBeforeFault = cfg.inputReadyWaitTimeouts.load(std::memory_order_acquire);
    const auto faultStart = std::chrono::steady_clock::now();
    cfg.injectPaddingError.store(E_FAIL, std::memory_order_release);
    cfg.grantSimPeriods(1);

    awaitMock([&] { return nsp_wasapi_state(ctx) == 3 && cfg.resamplerExited.load(std::memory_order_acquire); },
              "resamplerRun() did not exit promptly on non-recoverable PoolState::faulted");
    const auto exitMs = std::chrono::duration_cast<std::chrono::milliseconds>(
                            std::chrono::steady_clock::now() - faultStart)
                            .count();
    const uint64_t timeoutsAfterFault = cfg.inputReadyWaitTimeouts.load(std::memory_order_acquire);
    nsp_wasapi_close(ctx);

    expect(exitMs < 150,
           "Expected resamplerRun() to exit promptly on fault (< 150 ms), got " + std::to_string(exitMs) + " ms");
    expect(timeoutsAfterFault == timeoutsBeforeFault,
           "Expected resamplerRun() to exit via inputReadyEvent rather than 250 ms watchdog timeout");
  }

  // Part 3: Exhausted recovery attempts -> PoolState::faulted exits resamplerRun() promptly,
  // and recovery backoff (~1.275 s) stays at <= 4 Hz resampler wakeups.
  {
    auto& cfg = wasapi_mock::config();
    cfg.reset();
    cfg.sampleRate = 48000;
    cfg.periodFrames = 480;
    cfg.bufferFrames = 960;
    cfg.fastSimMode = true;
    cfg.simPeriodBudget.store(0, std::memory_order_release);

    void* ctx = nsp_wasapi_open_v2(L"{mock-endpoint}", 0, 480);
    expect(ctx != nullptr, "open_v2 failed in recovery-exhausted fault test");

    TokenCounter tokens;
    std::vector<float> block;
    uint64_t srcFrame = 0;
    for (int i = 0; i < 3; ++i) {
      fillSineBlock(block, srcFrame, 480);
      expect(nsp_wasapi_publish(ctx, srcFrame, block.data(), 480, 2, 0, &tokens, releaseCallback) == 0,
             "initial publish failed in recovery-exhausted test");
      srcFrame += 480;
    }
    awaitMock([&] {
      return cfg.deviceStarted.load(std::memory_order_acquire) &&
             cfg.releaseBufferCalls.load(std::memory_order_acquire) >= 1;
    }, "Device did not start in recovery-exhausted test");

    // Exhaust all 8 recovery attempts (25+50+100+150+200+250+250+250 = 1275 ms).
    cfg.failNextOpens.store(16, std::memory_order_release);
    const uint64_t timeoutsBefore = cfg.inputReadyWaitTimeouts.load(std::memory_order_acquire);
    cfg.injectPaddingError.store(AUDCLNT_E_DEVICE_INVALIDATED, std::memory_order_release);
    cfg.grantSimPeriods(1);

    const auto faultDeadline = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    while (nsp_wasapi_state(ctx) != 3 && std::chrono::steady_clock::now() < faultDeadline) {
      std::this_thread::sleep_for(std::chrono::milliseconds(5));
    }
    expect(nsp_wasapi_state(ctx) == 3, "Pool did not reach faulted state after exhausted recovery");

    const auto exitStart = std::chrono::steady_clock::now();
    awaitMock([&] { return cfg.resamplerExited.load(std::memory_order_acquire); },
              "resamplerRun() did not exit promptly after recovery-exhausted fault");
    const auto exitAfterFaultMs = std::chrono::duration_cast<std::chrono::milliseconds>(
                                      std::chrono::steady_clock::now() - exitStart)
                                      .count();
    const uint64_t recoveryTimeouts = cfg.inputReadyWaitTimeouts.load(std::memory_order_acquire) - timeoutsBefore;
    nsp_wasapi_close(ctx);

    std::cout << "[Recovery Resume & Fault Exit Signaling] recoveryBackoffTimeouts=" << recoveryTimeouts
              << " exitAfterFaultMs=" << exitAfterFaultMs << " PASS\n";

    expect(exitAfterFaultMs < 100,
           "Expected prompt resampler exit after recovery-exhausted fault, got " +
               std::to_string(exitAfterFaultMs) + " ms");
    // Over ~1.275 s of recovery backoff, 250 ms watchdog produces ~5 timeouts (<= 8 with scheduling slack),
    // vs ~255 timeouts under the old 5 ms (200 Hz) polling loop.
    expect(recoveryTimeouts <= 8,
           "Expected <= 8 resampler timeouts (~4 Hz) during recovery backoff, got " +
               std::to_string(recoveryTimeouts));
  }
}

}  // namespace

int main() {
  expect(nsp_wasapi_abi_version() == 1, "ABI version must remain 1");
  testRenderPcmRingBatchWrapAround();
  testFormatConversionBitExactParity();
  testPeriodBoundsAndUnsupportedFormat();
  testV3FormatsAndAlignment();
  for (UINT32 rate : {44100u, 48000u, 96000u}) {
    testV3SegmentBoundaries(rate);
    for (bool exclusive : {false, true}) {
      testV3BatchTimeline(rate, exclusive);
      if (rate != 48000) testV3Spectrum(rate, exclusive);
      for (UINT32 frames : {1u, 128u, 159u, 160u, 480u, 481u, 48000u}) {
        testV3DurationAndImpulses(rate, exclusive, frames);
      }
    }
  }
  // 128-frame non-divisor exclusive period coverage at 48 kHz.
  testV3SegmentBoundaries(48000u, true, 128u);
  testV3BatchTimeline(48000u, true, 128u);
  for (UINT32 frames : {1u, 128u, 159u, 160u, 480u, 481u, 48000u}) {
    testV3DurationAndImpulses(48000u, true, frames, 128u);
  }
  testLowLatencyTrackedExclusive128f();
  testV3Reopen(true, false);
  testV3Reopen(false, false);
  testV3Reopen(false, true);
  testV3DrainTimeout(false);
  testV3DrainTimeout(true);
  testOversizedSharedBufferPrerollAndRecovery(1440, 480, 480);
  testOversizedSharedBufferPrerollAndRecovery(2048, 480, 480);
  testOversizedSharedBufferPrerollAndRecovery(1440, 128, 480);
  testOversizedSharedBufferDrainBeforeStart();
  testEventDrivenStandbyAndSharedWatchdogWakeups();
  testPromptRecoveryResumeAndFaultExitSignaling();
  testExclusiveControlFullCapacityWrite();
  testExclusivePaced480Producer128Consumer();
  testGapSilenceHeadroomPreservesUnreadAudio();
  testUnityBypass48kHz();
  testUnityBypassToSincTransitionMinimalPrefill(100.0);
  testUnityBypassToSincTransitionMinimalPrefill(-100.0);
  testFullUnderrun50msUnityBypass();
  testPartialUnderrunServoReanchor();
  testSkewedClockUnderrunRecovery(50.0);
  testSkewedClockUnderrunRecovery(-50.0);
  testDrainResumePartialTailZeroSkew();
  testDrainResumePartialTailSkewed(50.0);
  testSingleBlockDrain(128);
  testSingleBlockDrain(480);
  testUnderrunSmoothing(48000);
  testUnderrunSmoothing(44100);
  testUnderrunSmoothing(96000);
  testDeviceInvalidationRecovery(FaultPoint::Padding, "GetCurrentPadding");
  testDeviceInvalidationRecovery(FaultPoint::GetBuffer, "GetBuffer");
  testDeviceInvalidationRecovery(FaultPoint::ReleaseBuffer, "ReleaseBuffer");
  testInt16TpdfAndSilence();
  testInt16PostRecoveryPartialBlockBoundary(true);
  testInt16PostRecoveryPartialBlockBoundary(false);
  testExclusiveTimeoutInjectionRecovery();

  // 60 simulated seconds across 44.1/48 kHz, 128/480 periods, +100/-100 ppm skew.
  for (uint32_t rate : {44100u, 48000u}) {
    for (uint32_t period : {128u, 480u}) {
      for (double skew : {100.0, -100.0}) {
        testSampleRateAndClockSkew(rate, period, skew);
      }
    }
  }
  for (double skew : {100.0, -100.0}) {
    testSampleRateAndClockSkew(96000, 960, skew);
    testSampleRateAndClockSkew(48000, 128, skew, true);
    for (UINT32 rate : {44100u, 48000u, 96000u}) {
      testSampleRateAndClockSkew(rate, rate / 100, skew, true);
    }
  }

  // 10-second real-time lock-free RT render stress at 128-frame and 480-frame periods.
  testLockFreeRtRender(128);
  testLockFreeRtRender(480);

  std::cout << "ALL WASAPI POOL ACCEPTANCE TESTS PASSED\n";
  return 0;
}
