// SPDX-License-Identifier: Apache-2.0
// Focused lifecycle, idle-wakeup, burst-submit, epoch-reset, and shutdown tests
// for Joint::run and Joint::runPost in modules/semantic-separator/joint_pipeline.h.
#define NSP_VOCAL_CUSTOM_MODEL
#ifndef NSP_JOINT_BLOCK
#define NSP_JOINT_BLOCK 480
#endif
#ifndef NSP_JOINT_MATURE_FS
#define NSP_JOINT_MATURE_FS
#endif
#ifndef NSP_JOINT_DUAL_WORKER
#define NSP_JOINT_DUAL_WORKER
#endif

#include <windows.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <deque>
#include <memory>
#include <stdexcept>
#include <thread>
#include <vector>

namespace {

struct MockModelControl {
  std::atomic<uint64_t> processCalls{0};
  std::atomic<uint64_t> resetCalls{0};
  std::atomic<int> failOnCall{-1};
} gModelControl;

struct MockFsState {
  std::deque<float> left;
  std::deque<float> right;
  uint64_t emitted = 0;
};

constexpr unsigned kMockFsDelay = 480;
constexpr unsigned kMockFsHop = kMockFsDelay / 2;

void expect(bool ok, const char* message) {
  if (ok) return;
  std::fprintf(stderr, "FAILED: %s\n", message);
  std::abort();
}

}  // namespace

// Deterministic vocal model: returns half-amplitude vocal stem so both vocal
// and residual branches carry non-zero signal without external runtime SDKs.
class VocalModel {
  std::array<float, 256> out_{};

 public:
  explicit VocalModel(const wchar_t*) {}
  void reset() { gModelControl.resetCalls.fetch_add(1, std::memory_order_relaxed); }
  const float* process(const float* planar128) {
    uint64_t call = gModelControl.processCalls.fetch_add(1, std::memory_order_relaxed);
    int failAt = gModelControl.failOnCall.load(std::memory_order_acquire);
    if (failAt >= 0 && call == uint64_t(failAt)) {
      gModelControl.failOnCall.store(-1, std::memory_order_release);
      throw std::runtime_error("Injected vocal inference fault");
    }
    for (unsigned i = 0; i < 256; i++) out_[i] = planar128[i] * 0.5f;
    return out_.data();
  }
};

extern "C" {
__declspec(dllexport) unsigned nsp_fs_delay() { return kMockFsDelay; }

__declspec(dllexport) void* nsp_fs_mature_open() { return new MockFsState(); }

__declspec(dllexport) int nsp_fs_mature_push(void* p, const float* residual, unsigned count) {
  auto* st = static_cast<MockFsState*>(p);
  if (!st || !residual) return -1;
  for (unsigned i = 0; i < count; i++) {
    st->left.push_back(residual[i]);
    st->right.push_back(residual[count + i]);
  }
  return 0;
}

__declspec(dllexport) int nsp_fs_mature_pull(void* p, float* decoded, unsigned maxFrames,
                                             uint64_t* source, unsigned* frames) {
  auto* st = static_cast<MockFsState*>(p);
  if (!st || !decoded || !source || !frames || maxFrames < kMockFsHop) return -1;
  if (st->left.size() < kMockFsHop) return 0;
  std::fill_n(decoded, 12 * kMockFsHop, 0.0f);
  for (unsigned i = 0; i < kMockFsHop; i++) {
    decoded[i] = st->left.front();
    decoded[kMockFsHop + i] = st->right.front();
    st->left.pop_front();
    st->right.pop_front();
  }
  *source = st->emitted;
  *frames = kMockFsHop;
  st->emitted += kMockFsHop;
  return 1;
}

__declspec(dllexport) void nsp_fs_mature_reset(void* p) {
  auto* st = static_cast<MockFsState*>(p);
  if (!st) return;
  st->left.clear();
  st->right.clear();
  st->emitted = 0;
}

__declspec(dllexport) void nsp_fs_mature_close(void* p) { delete static_cast<MockFsState*>(p); }
}

#include "joint_pipeline.h"

namespace {

std::wstring selfModulePath() {
  wchar_t path[MAX_PATH]{};
  DWORD len = GetModuleFileNameW(nullptr, path, MAX_PATH);
  expect(len > 0 && len < MAX_PATH, "GetModuleFileNameW failed");
  return std::wstring(path, len);
}

void fillToneBlock(std::array<float, 2 * B>& pcm, uint64_t startFrame) {
  for (unsigned i = 0; i < B; i++) {
    float t = static_cast<float>(startFrame + i) / 48000.0f;
    pcm[i] = 0.25f * std::sin(2.0f * 3.14159265f * 440.0f * t);
    pcm[B + i] = 0.25f * std::cos(2.0f * 3.14159265f * 660.0f * t);
  }
}

bool waitForPublishedBlock(const Joint& joint, uint64_t frame, unsigned epoch,
                           std::chrono::milliseconds timeout) {
  const auto deadline = Clock::now() + timeout;
  const uint64_t last = frame + B - 1;
  while (Clock::now() < deadline) {
    if (joint.result[last % R].stamp.load(std::memory_order_acquire) == tag(epoch, last) &&
        joint.result[frame % R].stamp.load(std::memory_order_acquire) == tag(epoch, frame)) {
      return true;
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  return false;
}

bool waitForRawConsumed(const Joint& joint, uint64_t target, std::chrono::milliseconds timeout) {
  const auto deadline = Clock::now() + timeout;
  while (Clock::now() < deadline) {
    if (joint.rawConsumedFrame.load(std::memory_order_acquire) >= target) return true;
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  return false;
}

bool waitForProcessed(const Joint& joint, uint64_t target, std::chrono::milliseconds timeout) {
  const auto deadline = Clock::now() + timeout;
  while (Clock::now() < deadline) {
    if (joint.processed.load(std::memory_order_acquire) >= target) return true;
    std::this_thread::sleep_for(std::chrono::milliseconds(1));
  }
  return false;
}

void testIdlePauseBurstResetAndShutdown(const std::wstring& fsPath) {
  gModelControl.failOnCall.store(-1, std::memory_order_release);
  auto joint = std::make_unique<Joint>(L"mock-model", fsPath.c_str());

  // 1. Multi-second idle window: workers should stay blocked without polling.
  std::this_thread::sleep_for(std::chrono::milliseconds(50));
#ifdef JOINT_TEST_LINUX_SHIM
  joint_test_shim::resetWaitCounters();
#endif
  std::this_thread::sleep_for(std::chrono::milliseconds(1500));
#ifdef JOINT_TEST_LINUX_SHIM
  const uint64_t idleWaits = joint_test_shim::waitCalls.load(std::memory_order_relaxed);
  const uint64_t idleTimeouts = joint_test_shim::waitTimeouts.load(std::memory_order_relaxed);
  std::printf("idle_window_1500ms: wait_calls=%llu wait_timeouts=%llu\n",
              (unsigned long long)idleWaits, (unsigned long long)idleTimeouts);
#endif
  expect(joint->errors.load() == 0, "unexpected errors during initial idle pause");
  expect(joint->processed.load() == 0, "unexpected processed blocks during idle pause");

  // 2. Burst submit in epoch 1 and verify publication + reconstruction + rawConsumedFrame.
  std::array<float, 2 * B> pcm{};
  constexpr unsigned kBurstBlocks = 12;
  for (unsigned b = 0; b < kBurstBlocks; b++) {
    fillToneBlock(pcm, uint64_t(b) * B);
    expect(joint->submit(pcm.data(), uint64_t(b) * B, 1), "burst submit failed");
  }
  expect(waitForProcessed(*joint, kBurstBlocks, std::chrono::milliseconds(3000)),
         "inference worker did not process burst");
  expect(waitForPublishedBlock(*joint, 0, 1, std::chrono::milliseconds(3000)),
         "post worker did not publish block 0");
  expect(waitForPublishedBlock(*joint, uint64_t(kBurstBlocks - 4) * B, 1,
                               std::chrono::milliseconds(3000)),
         "post worker did not publish steady-state burst block");
  expect(joint->errors.load() == 0, "errors during burst submit");
  expect(joint->drops.load() == 0, "drops during burst submit");
  expect(joint->postDrops.load() == 0, "postDrops during burst submit");
  expect(joint->rawConsumedFrame.load(std::memory_order_acquire) >= B,
         "rawConsumedFrame did not advance after burst");

  // Verify exact stereo reconstruction on published block 0 (L+R = residual + vocal).
  fillToneBlock(pcm, 0);
  for (unsigned i = 0; i < B; i++) {
    const float outL = joint->result[i % R].pcm[0].load(std::memory_order_relaxed);
    const float outR = joint->result[i % R].pcm[1].load(std::memory_order_relaxed);
    expect(std::abs(outL - pcm[i]) < 1e-5f, "published L channel mismatch");
    expect(std::abs(outR - pcm[B + i]) < 1e-5f, "published R channel mismatch");
  }

  // 3. Second idle pause after active traffic.
  std::this_thread::sleep_for(std::chrono::milliseconds(200));

  // 4. Epoch reset with non-contiguous frame jump: verify workerOrigin and rawConsumedFrame
  // advance even after a single block (before any postQueue job is emitted).
  const uint64_t resetOrigin = uint64_t(kBurstBlocks + 20) * B;
  fillToneBlock(pcm, resetOrigin);
  expect(joint->submit(pcm.data(), resetOrigin, 2), "epoch-2 first submit failed");
  expect(waitForRawConsumed(*joint, resetOrigin, std::chrono::milliseconds(3000)),
         "rawConsumedFrame did not advance to new workerOrigin on epoch reset");
  expect(joint->workerOrigin.load(std::memory_order_acquire) == resetOrigin,
         "workerOrigin did not update on epoch reset");

  // Submit remaining epoch-2 burst and confirm publication in epoch 2.
  for (unsigned b = 1; b < 10; b++) {
    fillToneBlock(pcm, resetOrigin + uint64_t(b) * B);
    expect(joint->submit(pcm.data(), resetOrigin + uint64_t(b) * B, 2), "epoch-2 submit failed");
  }
  expect(waitForProcessed(*joint, kBurstBlocks + 10, std::chrono::milliseconds(3000)),
         "inference worker did not finish epoch-2 burst");
  expect(waitForPublishedBlock(*joint, resetOrigin, 2, std::chrono::milliseconds(3000)),
         "post worker did not publish epoch-2 block");

  // 5. Error recovery: inject a single model failure and verify workerOrigin advances
  // and subsequent packets recover cleanly.
  const uint64_t callsBeforeFault = gModelControl.processCalls.load(std::memory_order_relaxed);
  gModelControl.failOnCall.store(int(callsBeforeFault), std::memory_order_release);
  const uint64_t faultFrame = resetOrigin + 10 * B;
  fillToneBlock(pcm, faultFrame);
  expect(joint->submit(pcm.data(), faultFrame, 2), "fault-trigger submit failed");
  expect(waitForRawConsumed(*joint, faultFrame + B, std::chrono::milliseconds(3000)),
         "rawConsumedFrame did not advance past failed packet");
  expect(joint->errors.load() == 1, "expected exactly 1 recorded error after injected fault");

  // Follow-up packets after fault should re-anchor and publish cleanly.
  for (unsigned b = 1; b <= 10; b++) {
    fillToneBlock(pcm, faultFrame + uint64_t(b) * B);
    expect(joint->submit(pcm.data(), faultFrame + uint64_t(b) * B, 2), "post-fault submit failed");
  }
  expect(waitForPublishedBlock(*joint, faultFrame + B, 2, std::chrono::milliseconds(3000)),
         "pipeline did not recover after injected fault");

  // 6. Clean shutdown and CPU tick readout.
  joint->finishWorkers();
  std::printf("worker_cpu_ticks: inference=%llu post=%llu\n",
              (unsigned long long)joint->inferenceCpuTicks,
              (unsigned long long)joint->postCpuTicks);
}

void testIdleOnlyCpuTicks(const std::wstring& fsPath) {
  auto joint = std::make_unique<Joint>(L"mock-model", fsPath.c_str());
  std::this_thread::sleep_for(std::chrono::milliseconds(50));
#ifdef JOINT_TEST_LINUX_SHIM
  joint_test_shim::resetWaitCounters();
#endif
  std::this_thread::sleep_for(std::chrono::milliseconds(2000));
#ifdef JOINT_TEST_LINUX_SHIM
  const uint64_t idleWaits = joint_test_shim::waitCalls.load(std::memory_order_relaxed);
  const uint64_t idleTimeouts = joint_test_shim::waitTimeouts.load(std::memory_order_relaxed);
  std::printf("idle_only_2000ms: wait_calls=%llu wait_timeouts=%llu\n",
              (unsigned long long)idleWaits, (unsigned long long)idleTimeouts);
#endif
  joint->finishWorkers();
  std::printf("idle_only_2000ms_cpu_ticks: inference=%llu post=%llu\n",
              (unsigned long long)joint->inferenceCpuTicks,
              (unsigned long long)joint->postCpuTicks);
  expect(joint->errors.load() == 0, "idle-only run recorded errors");
#ifdef JOINT_TEST_EXPECT_INFINITE
  expect(idleTimeouts == 0, "idle workers must not incur WaitForSingleObject timeouts");
  expect(idleWaits == 0, "idle workers must stay blocked with zero wakeups during idle window");
#endif
}

void testRepeatedStartIdleStopCycles(const std::wstring& fsPath) {
  std::array<float, 2 * B> pcm{};
  fillToneBlock(pcm, 0);
  constexpr int kCycles = 32;
  for (int i = 0; i < kCycles; i++) {
    auto joint = std::make_unique<Joint>(L"mock-model", fsPath.c_str());
    if (i % 2 == 0) {
      expect(joint->submit(pcm.data(), 0, 1), "cycle submit failed");
      expect(waitForProcessed(*joint, 1, std::chrono::milliseconds(2000)),
             "cycle inference worker did not process block");
    }
    if (i % 3 == 0) {
      std::this_thread::sleep_for(std::chrono::milliseconds(2));
    }
    joint->finishWorkers();
    expect(joint->errors.load() == 0, "errors during start-idle-stop cycle");
  }
}

#ifdef JOINT_TEST_LINUX_SHIM
void testNullEventHandleValidation(const std::wstring& fsPath) {
  // Fail 1st CreateEventW (postEvent) and 2nd CreateEventW (event).
  for (int failAt = 0; failAt < 2; failAt++) {
    joint_test_shim::createEventCount.store(0, std::memory_order_release);
    joint_test_shim::failCreateEventAfter.store(failAt, std::memory_order_release);
    bool threw = false;
    try {
      auto joint = std::make_unique<Joint>(L"mock-model", fsPath.c_str());
      (void)joint;
    } catch (const std::runtime_error&) {
      threw = true;
    }
    joint_test_shim::failCreateEventAfter.store(-1, std::memory_order_release);
    expect(threw, "Joint::Joint must throw when worker event creation fails");
  }
}
#endif

}  // namespace

int main() {
  const std::wstring fsPath = selfModulePath();
  testIdleOnlyCpuTicks(fsPath);
  testIdlePauseBurstResetAndShutdown(fsPath);
  testRepeatedStartIdleStopCycles(fsPath);
#if defined(JOINT_TEST_LINUX_SHIM) && defined(JOINT_TEST_EXPECT_INFINITE)
  testNullEventHandleValidation(fsPath);
#endif
  std::printf("ALL JOINT WORKER TESTS PASSED\n");
  return 0;
}
