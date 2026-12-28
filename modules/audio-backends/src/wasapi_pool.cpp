// SPDX-License-Identifier: Apache-2.0
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Bounded stereo shared/exclusive sink for Rust output-pool leases.
#ifdef NSP_WASAPI_MOCK_TEST
#include "wasapi_mock_platform.h"
#define NSP_WASAPI_EXPORT
#else
#include <windows.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <endpointvolume.h>
#include <spatialaudioclient.h>
#include <avrt.h>
#define NSP_WASAPI_EXPORT __declspec(dllexport)
#endif
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <cwctype>
#include <limits>
#include <memory>
#include <mutex>
#include <span>
#include <string>
#include <thread>
#include "audio_gap_ramp.h"
#include "clock_sync.h"
#include "sinc_resampler.h"
#include "tpdf_dither.h"
#ifdef NSP_WASAPI_TRACE
#include "wasapi_trace.h"
#endif

namespace {
constexpr UINT32 kSourceSampleRate = 48000;
constexpr UINT32 kMaxBlockFrames = 4096;
constexpr UINT32 kMinPeriodFrames = 128;
constexpr UINT32 kMaxPeriodFrames = 1920;
constexpr size_t kInputRingSlots = 64;
constexpr size_t kInputRingMask = kInputRingSlots - 1;
constexpr size_t kSrcHistoryFrames = 16384;
constexpr size_t kSrcHistoryMask = kSrcHistoryFrames - 1;
constexpr size_t kRenderRingFrames = 16384;
constexpr size_t kRenderRingMask = kRenderRingFrames - 1;
constexpr size_t kResamplerBatchFrames = 512;
constexpr unsigned kMaxRecoveryAttempts = 8;

constexpr bool supportedDeviceRate(UINT32 rate) noexcept {
  return rate == 44100 || rate == kSourceSampleRate || rate == 96000;
}

bool sharedStereoFloat(const WAVEFORMATEX* f) noexcept {
  if (!f || f->nChannels != 2 || f->wBitsPerSample != 32 || f->nBlockAlign != 8 ||
      !supportedDeviceRate(f->nSamplesPerSec) || f->nAvgBytesPerSec != f->nSamplesPerSec * 8) {
    return false;
  }
  if (f->wFormatTag == WAVE_FORMAT_IEEE_FLOAT) return true;
  if (f->wFormatTag != WAVE_FORMAT_EXTENSIBLE || f->cbSize < 22) return false;
  const auto* ext = reinterpret_cast<const WAVEFORMATEXTENSIBLE*>(f);
  constexpr GUID ieeeFloat{WAVE_FORMAT_IEEE_FLOAT, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};
  return ext->Samples.wValidBitsPerSample == 32 &&
         (ext->dwChannelMask == 0 || ext->dwChannelMask == 3) &&
         std::memcmp(&ext->SubFormat, &ieeeFloat, sizeof(ieeeFloat)) == 0;
}

// Keep the fractional phase in device-rate units. At nominal clock speed
// adding 48000 and reducing modulo the endpoint rate is exact, including
// 160:147. The same bounded accumulator integrates non-integral servo steps.
struct SourcePhase {
  uint64_t whole = 0;
  double fraction = 0;

  double position(UINT32 rate) const noexcept {
    return static_cast<double>(whole) + fraction / rate;
  }

  void advance(double ticks, UINT32 rate) noexcept {
    fraction += ticks;
    // With a 44.1 kHz minimum rate and at most 1.002x correction, an
    // output sample crosses at most two source sample boundaries.
    if (fraction >= rate) {
      fraction -= rate;
      ++whole;
      if (fraction >= rate) {
        fraction -= rate;
        ++whole;
      }
    }
  }
};

enum class PoolState : UINT32 {
  starting = 0,
  running = 1,
  recovering = 2,
  faulted = 3,
  stopped = 4,
};

const char* stateName(UINT32 state) noexcept {
  switch (static_cast<PoolState>(state)) {
    case PoolState::starting: return "starting";
    case PoolState::running: return "running";
    case PoolState::recovering: return "recovering";
    case PoolState::faulted: return "faulted";
    case PoolState::stopped: return "stopped";
    default: return "faulted";
  }
}

enum class SpatialConflictState : UINT32 {
  unknown = 0,
  off = 1,
  windows_sonic = 2,
  dolby_atmos_headphones = 3,
  dts_headphone_x = 4,
  other_active = 5,
  bypassed_exclusive = 6,
};

struct NspWasapiSpatialConflict {
  UINT32 size;
  UINT32 state;
  UINT32 conflict;
  UINT32 winrt_ok;
  UINT32 win32_ok;
  UINT32 max_dynamic_objects;
  UINT64 generation;
  HRESULT winrt_hr;
  HRESULT win32_hr;
};

const char* spatialConflictStateName(UINT32 state) noexcept {
  switch (static_cast<SpatialConflictState>(state)) {
    case SpatialConflictState::off: return "off";
    case SpatialConflictState::windows_sonic: return "windows_sonic";
    case SpatialConflictState::dolby_atmos_headphones: return "dolby_atmos_headphones";
    case SpatialConflictState::dts_headphone_x: return "dts_headphone_x";
    case SpatialConflictState::other_active: return "other_active";
    case SpatialConflictState::bypassed_exclusive: return "bypassed_exclusive";
    case SpatialConflictState::unknown:
    default: return "unknown";
  }
}

constexpr bool isSpatialConflictActive(SpatialConflictState state) noexcept {
  return state == SpatialConflictState::windows_sonic ||
         state == SpatialConflictState::dolby_atmos_headphones ||
         state == SpatialConflictState::dts_headphone_x ||
         state == SpatialConflictState::other_active;
}

std::wstring buildWinrtDeviceInterfaceId(const std::wstring& endpointId) {
  if (endpointId.rfind(L"\\\\?\\", 0) == 0) return endpointId;
  std::wstring out;
  out.reserve(endpointId.size() + 64);
  out.append(L"\\\\?\\SWD#MMDEVAPI#");
  out.append(endpointId);
  out.append(L"#{e6327cad-dcec-4949-ae8a-991e976a79d2}");
  return out;
}

std::wstring normalizeGuidUpper(const std::wstring& raw) {
  size_t start = 0;
  size_t end = raw.size();
  while (start < end && std::iswspace(raw[start])) ++start;
  while (end > start && std::iswspace(raw[end - 1])) --end;
  if (start < end && raw[start] == L'{') ++start;
  if (end > start && raw[end - 1] == L'}') --end;
  std::wstring norm;
  norm.reserve(end - start);
  for (size_t i = start; i < end; ++i) {
    norm.push_back(static_cast<wchar_t>(std::towupper(raw[i])));
  }
  return norm;
}

// Known Windows 11 spatial audio format GUIDs from modules/pipeline-init/Spatial-Format.ps1.
SpatialConflictState parseWinrtActiveSpatialFormat(const std::wstring& activeFormat) {
  const std::wstring norm = normalizeGuidUpper(activeFormat);
  if (norm.empty() || norm == L"00000000-0000-0000-0000-000000000000") {
    return SpatialConflictState::off;
  }
  if (norm == L"B53D940C-B846-4831-9F76-D102B9B725A0") {
    return SpatialConflictState::windows_sonic;
  }
  if (norm == L"1459AC38-3875-49BF-BB59-0FE80F4D395D") {
    return SpatialConflictState::dolby_atmos_headphones;
  }
  if (norm == L"4444ACB0-8DC0-4C2C-A0D8-2C76DB470F86") {
    return SpatialConflictState::dts_headphone_x;
  }
  return SpatialConflictState::other_active;
}

SpatialConflictState classifySpatialConflict(bool exclusive,
                                             bool winrtOk,
                                             const std::wstring& winrtActiveFormat,
                                             bool win32Ok,
                                             UINT32 maxDynamicObjects) {
  if (exclusive) return SpatialConflictState::bypassed_exclusive;
  if (winrtOk) {
    const SpatialConflictState winrtState = parseWinrtActiveSpatialFormat(winrtActiveFormat);
    if (winrtState == SpatialConflictState::off) {
      if (win32Ok && maxDynamicObjects > 0) {
        return SpatialConflictState::other_active;
      }
      return SpatialConflictState::off;
    }
    if (win32Ok && maxDynamicObjects == 0) {
      // WinRT reports an active spatializer while Win32 ISpatialAudioClient reports 0 dynamic objects.
      return SpatialConflictState::unknown;
    }
    return winrtState;
  }
  if (win32Ok && maxDynamicObjects > 0) {
    return SpatialConflictState::other_active;
  }
  return SpatialConflictState::unknown;
}

#ifndef NSP_WASAPI_MOCK_TEST
namespace winrt_abi {
struct NspHStringOpaque;
using NspHString = NspHStringOpaque*;

struct EventRegistrationToken {
  int64_t value;
};

struct IInspectableAbi : ::IUnknown {
  virtual HRESULT STDMETHODCALLTYPE GetIids(ULONG* iidCount, IID** iids) = 0;
  virtual HRESULT STDMETHODCALLTYPE GetRuntimeClassName(NspHString* className) = 0;
  virtual HRESULT STDMETHODCALLTYPE GetTrustLevel(int* trustLevel) = 0;
};

struct ISpatialAudioDeviceConfigurationAbi;

struct ITypedEventHandlerAbi : ::IUnknown {
  virtual HRESULT STDMETHODCALLTYPE Invoke(ISpatialAudioDeviceConfigurationAbi* sender,
                                           IInspectableAbi* args) = 0;
};

struct ISpatialAudioDeviceConfigurationAbi : IInspectableAbi {
  virtual HRESULT STDMETHODCALLTYPE get_DeviceId(NspHString* value) = 0;
  virtual HRESULT STDMETHODCALLTYPE get_IsSpatialAudioSupported(unsigned char* value) = 0;
  virtual HRESULT STDMETHODCALLTYPE IsSpatialAudioFormatSupported(NspHString subtype, unsigned char* value) = 0;
  virtual HRESULT STDMETHODCALLTYPE get_ActiveSpatialAudioFormat(NspHString* value) = 0;
  virtual HRESULT STDMETHODCALLTYPE get_DefaultSpatialAudioFormat(NspHString* value) = 0;
  virtual HRESULT STDMETHODCALLTYPE SetDefaultSpatialAudioFormatAsync(NspHString subtype,
                                                                      IInspectableAbi** operation) = 0;
  virtual HRESULT STDMETHODCALLTYPE add_ConfigurationChanged(ITypedEventHandlerAbi* handler,
                                                             EventRegistrationToken* token) = 0;
  virtual HRESULT STDMETHODCALLTYPE remove_ConfigurationChanged(EventRegistrationToken token) = 0;
};

struct ISpatialAudioDeviceConfigurationStaticsAbi : IInspectableAbi {
  virtual HRESULT STDMETHODCALLTYPE GetForDeviceId(NspHString deviceId,
                                                   ISpatialAudioDeviceConfigurationAbi** configuration) = 0;
};

// {695238D9-5694-49A1-A95B-B36A19E9E4CC}
constexpr GUID kIidSpatialAudioDeviceConfigurationStatics = {
    0x695238D9u, 0x5694u, 0x49A1u, {0xA9u, 0x5Bu, 0xB3u, 0x6Au, 0x19u, 0xE9u, 0xE4u, 0xCCu}};
// Parameterized IID for ITypedEventHandler<Windows.Media.Audio.SpatialAudioDeviceConfiguration*, IInspectable*>
// {28AE67FF-4502-5005-A912-27C39D28B18C}
constexpr GUID kIidTypedEventHandlerSpatialConfig = {
    0x28AE67FFu, 0x4502u, 0x5005u, {0xA9u, 0x12u, 0x27u, 0xC3u, 0x9Du, 0x28u, 0xB1u, 0x8Cu}};
// {94EA2B94-E9CC-49E0-C0FF-EE64CA8F5B90}
constexpr GUID kIidAgileObject = {
    0x94EA2B94u, 0xE9CCu, 0x49E0u, {0xC0u, 0xFFu, 0xEEu, 0x64u, 0xCAu, 0x8Fu, 0x5Bu, 0x90u}};

using RoGetActivationFactoryFn = HRESULT(WINAPI*)(NspHString, REFIID, void**);
using WindowsCreateStringFn = HRESULT(WINAPI*)(const wchar_t*, UINT32, NspHString*);
using WindowsDeleteStringFn = HRESULT(WINAPI*)(NspHString);
using WindowsGetStringRawBufferFn = const wchar_t*(WINAPI*)(NspHString, UINT32*);

template <typename Fn>
bool loadProc(HMODULE mod, const char* name, Fn& out) noexcept {
  const FARPROC proc = GetProcAddress(mod, name);
  if (!proc) return false;
  std::memcpy(&out, &proc, sizeof(out));
  return true;
}

struct CombaseApi {
  HMODULE module = nullptr;
  RoGetActivationFactoryFn roGetActivationFactory = nullptr;
  WindowsCreateStringFn windowsCreateString = nullptr;
  WindowsDeleteStringFn windowsDeleteString = nullptr;
  WindowsGetStringRawBufferFn windowsGetStringRawBuffer = nullptr;

  bool load() noexcept {
    if (module) return true;
    module = LoadLibraryW(L"combase.dll");
    if (!module) return false;
    if (!loadProc(module, "RoGetActivationFactory", roGetActivationFactory) ||
        !loadProc(module, "WindowsCreateString", windowsCreateString) ||
        !loadProc(module, "WindowsDeleteString", windowsDeleteString) ||
        !loadProc(module, "WindowsGetStringRawBuffer", windowsGetStringRawBuffer)) {
      FreeLibrary(module);
      module = nullptr;
      roGetActivationFactory = nullptr;
      windowsCreateString = nullptr;
      windowsDeleteString = nullptr;
      windowsGetStringRawBuffer = nullptr;
      return false;
    }
    return true;
  }

  void unload() noexcept {
    if (module) {
      FreeLibrary(module);
      module = nullptr;
    }
    roGetActivationFactory = nullptr;
    windowsCreateString = nullptr;
    windowsDeleteString = nullptr;
    windowsGetStringRawBuffer = nullptr;
  }
};

class ConfigurationChangedHandler final : public ITypedEventHandlerAbi {
 public:
  using Callback = void (*)(void*);

  ConfigurationChangedHandler(Callback cb, void* ctx) noexcept : cb_(cb), ctx_(ctx) {}

  void detach() noexcept {
    std::lock_guard<std::mutex> lock(mu_);
    cb_ = nullptr;
    ctx_ = nullptr;
  }

  HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppvObject) override {
    if (!ppvObject) return E_POINTER;
    if (IsEqualGUID(riid, IID_IUnknown) || IsEqualGUID(riid, kIidTypedEventHandlerSpatialConfig) ||
        IsEqualGUID(riid, kIidAgileObject)) {
      *ppvObject = static_cast<ITypedEventHandlerAbi*>(this);
      AddRef();
      return S_OK;
    }
    *ppvObject = nullptr;
    return E_NOINTERFACE;
  }

  ULONG STDMETHODCALLTYPE AddRef() override {
    return refCount_.fetch_add(1, std::memory_order_relaxed) + 1;
  }

  ULONG STDMETHODCALLTYPE Release() override {
    const ULONG count = refCount_.fetch_sub(1, std::memory_order_acq_rel) - 1;
    if (count == 0) delete this;
    return count;
  }

  HRESULT STDMETHODCALLTYPE Invoke(ISpatialAudioDeviceConfigurationAbi*, IInspectableAbi*) override {
    std::lock_guard<std::mutex> lock(mu_);
    if (cb_) cb_(ctx_);
    return S_OK;
  }

 private:
  std::atomic<ULONG> refCount_{1};
  std::mutex mu_;
  Callback cb_ = nullptr;
  void* ctx_ = nullptr;
};
}  // namespace winrt_abi
#endif

bool isRecoverableError(HRESULT hr) noexcept {
  return hr == AUDCLNT_E_DEVICE_INVALIDATED ||
         hr == AUDCLNT_E_RESOURCES_INVALIDATED ||
         hr == AUDCLNT_E_SERVICE_NOT_RUNNING ||
         hr == HRESULT_FROM_WIN32(ERROR_TIMEOUT);
}

UINT64 queryQpcNs() noexcept {
  LARGE_INTEGER freq{}, counter{};
  if (!QueryPerformanceFrequency(&freq) || freq.QuadPart <= 0) return 0;
  if (!QueryPerformanceCounter(&counter) || counter.QuadPart <= 0) return 0;
  const uint64_t ticks = static_cast<uint64_t>(counter.QuadPart);
  const uint64_t hz = static_cast<uint64_t>(freq.QuadPart);
  const uint64_t sec = ticks / hz;
  const uint64_t rem = ticks % hz;
  return sec * 1000000000ULL + (rem * 1000000000ULL) / hz;
}

struct InputBlock {
  std::array<float, kMaxBlockFrames * 2> pcm{};
  UINT32 frames = 0;
  UINT64 first = 0;
};

// Bounded lock-free SPSC ring of 48 kHz stereo input blocks (publisher -> resampler worker).
struct InputBlockRing {
  std::array<InputBlock, kInputRingSlots> slots{};
  alignas(64) std::atomic<uint64_t> head{0};
  alignas(64) std::atomic<uint64_t> tail{0};

  uint64_t available() const noexcept {
    const uint64_t h = head.load(std::memory_order_acquire);
    const uint64_t t = tail.load(std::memory_order_acquire);
    return h >= t ? h - t : 0;
  }

  bool push(UINT64 first, const float* pcm, UINT32 frames) noexcept {
    const uint64_t h = head.load(std::memory_order_relaxed);
    const uint64_t t = tail.load(std::memory_order_acquire);
    if (h - t >= kInputRingSlots) return false;
    auto& slot = slots[h & kInputRingMask];
    std::memcpy(slot.pcm.data(), pcm, static_cast<size_t>(frames) * 2 * sizeof(float));
    slot.frames = frames;
    slot.first = first;
    head.store(h + 1, std::memory_order_release);
    return true;
  }

  const InputBlock* peek() const noexcept {
    const uint64_t t = tail.load(std::memory_order_relaxed);
    const uint64_t h = head.load(std::memory_order_acquire);
    if (t == h) return nullptr;
    return &slots[t & kInputRingMask];
  }

  void consume() noexcept {
    const uint64_t t = tail.load(std::memory_order_relaxed);
    tail.store(t + 1, std::memory_order_release);
  }
};

// Bounded lock-free SPSC stereo PCM ring (resampler worker -> MMCSS Pro Audio render thread).
// Zero locks, zero dynamic allocations.
struct RenderPcmRing {
  std::array<float, kRenderRingFrames * 2> pcm{};
  std::array<double, kRenderRingFrames> srcPos{};
  alignas(64) std::atomic<uint64_t> writePos{0};
  alignas(64) std::atomic<uint64_t> readPos{0};

  uint64_t available() const noexcept {
    const uint64_t w = writePos.load(std::memory_order_acquire);
    const uint64_t r = readPos.load(std::memory_order_acquire);
    return w >= r ? w - r : 0;
  }

  uint64_t freeSpace() const noexcept {
    const uint64_t avail = available();
    return avail < kRenderRingFrames ? kRenderRingFrames - avail : 0;
  }

  bool push(float left, float right, double sourcePosition) noexcept {
    const uint64_t w = writePos.load(std::memory_order_relaxed);
    const uint64_t r = readPos.load(std::memory_order_acquire);
    if (w - r >= kRenderRingFrames) return false;
    const size_t idx = static_cast<size_t>(w & kRenderRingMask);
    pcm[idx * 2] = left;
    pcm[idx * 2 + 1] = right;
    srcPos[idx] = sourcePosition;
    writePos.store(w + 1, std::memory_order_release);
    return true;
  }

  bool pop(float& left, float& right, double& sourcePosition) noexcept {
    const uint64_t r = readPos.load(std::memory_order_relaxed);
    const uint64_t w = writePos.load(std::memory_order_acquire);
    if (r == w) return false;
    const size_t idx = static_cast<size_t>(r & kRenderRingMask);
    left = pcm[idx * 2];
    right = pcm[idx * 2 + 1];
    sourcePosition = srcPos[idx];
    readPos.store(r + 1, std::memory_order_release);
    return true;
  }

  size_t pushBatch(const float* stereoPcm, const double* srcPositions, size_t count) noexcept {
    if (count == 0) return 0;
    const uint64_t w = writePos.load(std::memory_order_relaxed);
    const uint64_t r = readPos.load(std::memory_order_acquire);
    const uint64_t used = w - r;
    if (used >= kRenderRingFrames) return 0;
    const size_t freeFrames = static_cast<size_t>(kRenderRingFrames - used);
    const size_t toWrite = (std::min)(count, freeFrames);
    const size_t firstIdx = static_cast<size_t>(w & kRenderRingMask);
    const size_t firstPart = (std::min)(toWrite, kRenderRingFrames - firstIdx);
    std::memcpy(&pcm[firstIdx * 2], stereoPcm, firstPart * 2 * sizeof(float));
    std::memcpy(&srcPos[firstIdx], srcPositions, firstPart * sizeof(double));
    const size_t secondPart = toWrite - firstPart;
    if (secondPart > 0) {
      std::memcpy(&pcm[0], stereoPcm + firstPart * 2, secondPart * 2 * sizeof(float));
      std::memcpy(&srcPos[0], srcPositions + firstPart, secondPart * sizeof(double));
    }
    writePos.store(w + toWrite, std::memory_order_release);
    return toWrite;
  }

  size_t popBatch(float* stereoPcm, size_t maxFrames, double& lastSrcPos) noexcept {
    if (maxFrames == 0) return 0;
    const uint64_t r = readPos.load(std::memory_order_relaxed);
    const uint64_t w = writePos.load(std::memory_order_acquire);
    const uint64_t avail = w >= r ? (w - r) : 0;
    if (avail == 0) return 0;
    const size_t toRead = (std::min)(maxFrames, static_cast<size_t>(avail));
    const size_t firstIdx = static_cast<size_t>(r & kRenderRingMask);
    const size_t firstPart = (std::min)(toRead, kRenderRingFrames - firstIdx);
    std::memcpy(stereoPcm, &pcm[firstIdx * 2], firstPart * 2 * sizeof(float));
    const size_t secondPart = toRead - firstPart;
    if (secondPart > 0) {
      std::memcpy(stereoPcm + firstPart * 2, &pcm[0], secondPart * 2 * sizeof(float));
    }
    const size_t lastIdx = static_cast<size_t>((r + toRead - 1) & kRenderRingMask);
    lastSrcPos = srcPos[lastIdx];
    readPos.store(r + toRead, std::memory_order_release);
    return toRead;
  }

  // Called only by consumer thread when resetting outside the active render loop.
  void clearConsumer() noexcept {
    const uint64_t w = writePos.load(std::memory_order_acquire);
    readPos.store(w, std::memory_order_release);
  }
};

void convertStereoPcm(BYTE* bytes,
                      const float* scratch,
                      UINT32 frames,
                      UINT32 at,
                      bool isFloat,
                      UINT32 bits,
                      UINT32 validBits,
                      std::array<std::uint64_t, 2>& ditherState) noexcept {
  if (frames == 0) return;
  if (isFloat) {
    std::memcpy(bytes, scratch, static_cast<size_t>(frames) * 2 * sizeof(float));
  } else if (bits == 16) {
    const size_t activeFrames = (std::min)(static_cast<size_t>(at), static_cast<size_t>(frames));
    const size_t totalFrames = static_cast<size_t>(frames);
    std::uint64_t state0 = ditherState[0];
    std::uint64_t state1 = ditherState[1];
    for (size_t i = 0; i < activeFrames; ++i) {
      const float raw0 = scratch[i * 2];
      const float raw1 = scratch[i * 2 + 1];
      const float s0 = std::isfinite(raw0) ? std::clamp(raw0, -1.f, 1.f) : 0.f;
      const float s1 = std::isfinite(raw1) ? std::clamp(raw1, -1.f, 1.f) : 0.f;
      const int16_t v0 = spatial::QuantizeInt16Tpdf(s0, state0);
      const int16_t v1 = spatial::QuantizeInt16Tpdf(s1, state1);
      std::memcpy(bytes + (i * 2) * 2, &v0, 2);
      std::memcpy(bytes + (i * 2 + 1) * 2, &v1, 2);
    }
    for (size_t i = activeFrames; i < totalFrames; ++i) {
      const float raw0 = scratch[i * 2];
      const float raw1 = scratch[i * 2 + 1];
      const float s0 = std::isfinite(raw0) ? std::clamp(raw0, -1.f, 1.f) : 0.f;
      const float s1 = std::isfinite(raw1) ? std::clamp(raw1, -1.f, 1.f) : 0.f;
      const int16_t v0 = (s0 != 0.f) ? spatial::QuantizeInt16Tpdf(s0, state0) : 0;
      const int16_t v1 = (s1 != 0.f) ? spatial::QuantizeInt16Tpdf(s1, state1) : 0;
      std::memcpy(bytes + (i * 2) * 2, &v0, 2);
      std::memcpy(bytes + (i * 2 + 1) * 2, &v1, 2);
    }
    ditherState[0] = state0;
    ditherState[1] = state1;
  } else if (validBits == 24 && bits == 32) {
    const size_t totalSamples = static_cast<size_t>(frames) * 2;
    for (size_t idx = 0; idx < totalSamples; ++idx) {
      const float raw = scratch[idx];
      const float sample = std::isfinite(raw) ? std::clamp(raw, -1.f, 1.f) : 0.f;
      int32_t value = static_cast<int32_t>(std::llround(static_cast<double>(sample) * 8388607.));
      value = static_cast<int32_t>(static_cast<int64_t>(value) * 256);
      std::memcpy(bytes + idx * 4, &value, 4);
    }
  } else if (validBits == 24) {
    const size_t totalSamples = static_cast<size_t>(frames) * 2;
    for (size_t idx = 0; idx < totalSamples; ++idx) {
      const float raw = scratch[idx];
      const float sample = std::isfinite(raw) ? std::clamp(raw, -1.f, 1.f) : 0.f;
      const int32_t value = static_cast<int32_t>(std::llround(static_cast<double>(sample) * 8388607.));
      const uint32_t bits24 = static_cast<uint32_t>(value);
      bytes[idx * 3] = static_cast<BYTE>(bits24);
      bytes[idx * 3 + 1] = static_cast<BYTE>(bits24 >> 8);
      bytes[idx * 3 + 2] = static_cast<BYTE>(bits24 >> 16);
    }
  } else {
    const size_t totalSamples = static_cast<size_t>(frames) * 2;
    for (size_t idx = 0; idx < totalSamples; ++idx) {
      const float raw = scratch[idx];
      const float sample = std::isfinite(raw) ? std::clamp(raw, -1.f, 1.f) : 0.f;
      const int32_t value = static_cast<int32_t>(std::llround(static_cast<double>(sample) * 2147483647.));
      std::memcpy(bytes + idx * 4, &value, 4);
    }
  }
}

// Pre-allocated circular source history owned exclusively by the resampler worker thread.
struct SourceHistory {
  std::array<float, kSrcHistoryFrames * 2> data{};
  uint64_t base = 0;
  uint64_t end = 0;

  void reset() noexcept {
    base = 0;
    end = 0;
  }

  void appendFrames(const float* interleaved, uint32_t frames) noexcept {
    for (uint32_t i = 0; i < frames; ++i) {
      const size_t idx = static_cast<size_t>(end & kSrcHistoryMask);
      data[idx * 2] = interleaved[i * 2];
      data[idx * 2 + 1] = interleaved[i * 2 + 1];
      ++end;
    }
    if (end - base > kSrcHistoryFrames) {
      base = end - kSrcHistoryFrames;
    }
  }

  void appendSilence(uint32_t frames) noexcept {
    for (uint32_t i = 0; i < frames; ++i) {
      const size_t idx = static_cast<size_t>(end & kSrcHistoryMask);
      data[idx * 2] = 0.f;
      data[idx * 2 + 1] = 0.f;
      ++end;
    }
    if (end - base > kSrcHistoryFrames) {
      base = end - kSrcHistoryFrames;
    }
  }

  const float* frame(int64_t f) const noexcept {
    if (f < 0) return nullptr;
    const uint64_t uf = static_cast<uint64_t>(f);
    if (uf < base || uf >= end) return nullptr;
    return &data[static_cast<size_t>(uf & kSrcHistoryMask) * 2];
  }
};

struct EndpointHandles {
  IMMDeviceEnumerator* enumerator = nullptr;
  IMMDevice* device = nullptr;
  IAudioClient* client = nullptr;
  IAudioRenderClient* render = nullptr;
  IAudioClock* clock = nullptr;
  UINT64 clockFreq = 0;
  UINT32 capacity = 0;
  UINT32 sampleRate = kSourceSampleRate;
  UINT32 bits = 32;
  UINT32 validBits = 32;
  bool isFloat = true;
  REFERENCE_TIME devicePeriod = 0;
  REFERENCE_TIME streamLatency = 0;

  void releaseAll(bool started) noexcept {
    if (started && client) client->Stop();
    if (clock) { clock->Release(); clock = nullptr; }
    if (render) { render->Release(); render = nullptr; }
    if (client) { client->Release(); client = nullptr; }
    if (device) { device->Release(); device = nullptr; }
    if (enumerator) { enumerator->Release(); enumerator = nullptr; }
    clockFreq = 0;
    capacity = 0;
  }
};
}  // namespace

using Release = void (*)(void*);

struct WasapiPool {
  std::wstring endpoint;
  bool exclusive = false;
  UINT32 requestedPeriodFrames = 480;
  UINT32 requestedRate = 0;  // Zero follows GetMixFormat, exclusive always requests an exact rate.
  bool rateAware = false;     // v1/v2 preserve their original format limits and drain contract.

  std::atomic<UINT32> deviceFrames{0};
  std::atomic<UINT32> deviceBits{32};
  std::atomic<UINT32> validBits{32};
  std::atomic<bool> deviceFloat{true};
  std::atomic<UINT32> endpointSampleRate{kSourceSampleRate};
  std::atomic<UINT32> sourceLookahead{0};
  std::atomic<REFERENCE_TIME> devicePeriod{0};
  std::atomic<REFERENCE_TIME> streamLatency{0};

  // Per-channel TPDF dither state and stereo scratch owned exclusively by the RT render thread (zero RT allocations).
  std::array<std::uint64_t, 2> ditherState{spatial::TpdfChannelSeed(0), spatial::TpdfChannelSeed(1)};
  spatial::AudioGapRamp gapRamp{};
  std::array<float, kMaxBlockFrames * 2> renderScratch{};

  // Lock-free SPSC rings (zero mutexes).
  InputBlockRing inputRing{};
  RenderPcmRing renderRing{};

  // Owned exclusively by resampler worker thread.
  SourceHistory srcHistory{};
  spatial::HighQualitySincSession resampler{};
  std::array<float, kResamplerBatchFrames * 2> resamplerStagePcm{};
  std::array<double, kResamplerBatchFrames> resamplerStageSrcPos{};
  spatial::ClockRateServo clockServo{};
  SourcePhase sourcePhase{};
  uint64_t expectedFirst = 0;
  bool hasFirstAnchor = false;
  uint64_t seenClockSeq = 0;
  uint64_t seenClockGapEpoch = 0;
  uint64_t resampledInputFramesCount = 0;
  std::atomic<uint64_t> resampledUpToInputFrames{0};
  std::atomic<uint64_t> committedRenderReadPos{0};
  std::atomic<uint64_t> drainedRenderReadPos{0};
  std::atomic<uint64_t> continuityGaps{0};

  // Lock-free seqlock for clock observations (render thread -> resampler worker).
  alignas(64) std::atomic<uint64_t> clockSeq{0};
  std::atomic<uint64_t> clockNs{0};
  std::atomic<double> clockConsumed{0.0};
  std::atomic<uint64_t> clockGapEpoch{0};
  std::atomic<double> activeStep{1.0};

  // Cached servo stats for JSON reporting.
  std::atomic<double> reportedClockPpm{0.0};
  std::atomic<double> reportedClockPhaseMs{0.0};
  std::atomic<uint64_t> reportedClockResets{0};
  std::atomic<uint64_t> unityBypassFrames{0};
  std::atomic<uint64_t> sincResampledFrames{0};

  // Synchronization events (no std::mutex / std::condition_variable).
  HANDLE stop = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  HANDLE initEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  HANDLE inputReadyEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);
  HANDLE inputSpaceEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);
  HANDLE renderReadyEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);
  HANDLE drainEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);

  std::thread renderThread;
  std::thread resamplerThread;

  std::atomic<bool> draining{false};
  std::atomic<uint64_t> resetRequested{0};
  std::atomic<uint64_t> resetAck{0};

  std::atomic<UINT32> state{static_cast<UINT32>(PoolState::starting)};
  std::atomic<HRESULT> error{S_OK};
  std::atomic<HRESULT> lastRecoverableError{S_OK};
  std::atomic<UINT64> recoveries{0};
  std::atomic<UINT64> received{0}, released{0}, written{0}, silence{0}, blocks{0}, overflow{0}, highWater{0};
  std::atomic<double> writtenSeconds{0.0};
  std::atomic<UINT32> phase{0}, stallPhase{0};

#ifdef NSP_WASAPI_TRACE
  wasapi_trace::Trace trace;
#endif

  // Only the host control thread uses these. The device writer never calls COM for volume.
  IAudioEndpointVolume* volume = nullptr;
  bool volumeInitialized = false, volumeCom = false;
  float volumeMaxDb = 0;

  // Dual-path WinRT/Win32 spatial conflict state. Probing and ConfigurationChanged run ONLY
  // on the control thread or WinRT MTA callback thread, NEVER on the RT render or resampler threads.
  std::atomic<UINT32> spatialState{static_cast<UINT32>(SpatialConflictState::unknown)};
  std::atomic<UINT32> spatialConflictFlag{0};
  std::atomic<UINT32> spatialWinrtOk{0};
  std::atomic<UINT32> spatialWin32Ok{0};
  std::atomic<UINT32> spatialMaxDynamicObjects{0};
  std::atomic<UINT64> spatialGeneration{0};
  std::atomic<HRESULT> spatialWinrtHr{E_FAIL};
  std::atomic<HRESULT> spatialWin32Hr{E_FAIL};
  std::atomic<UINT64> spatialSeenRecoveries{0};

  std::mutex spatialMu;
#ifdef NSP_WASAPI_MOCK_TEST
  int64_t spatialChangedToken = 0;
#else
  winrt_abi::CombaseApi combase{};
  winrt_abi::ISpatialAudioDeviceConfigurationAbi* spatialConfig = nullptr;
  winrt_abi::ConfigurationChangedHandler* spatialChangedHandler = nullptr;
  winrt_abi::EventRegistrationToken spatialChangedToken{0};
#endif

  WasapiPool(const wchar_t* id, bool x, UINT32 period, UINT32 rate, bool v3)
      : endpoint(id), exclusive(x), requestedPeriodFrames(period), requestedRate(rate), rateAware(v3) {
    if (exclusive) {
      spatialState.store(static_cast<UINT32>(SpatialConflictState::bypassed_exclusive), std::memory_order_release);
      spatialConflictFlag.store(0, std::memory_order_release);
      spatialWinrtHr.store(S_OK, std::memory_order_release);
      spatialWin32Hr.store(S_OK, std::memory_order_release);
    }
#ifdef NSP_WASAPI_TRACE
    trace.open();
#endif
  }

  ~WasapiPool() {
    teardownSpatialMonitor();
    if (stop) SetEvent(stop);
    if (inputReadyEvent) SetEvent(inputReadyEvent);
    if (inputSpaceEvent) SetEvent(inputSpaceEvent);
    if (renderReadyEvent) SetEvent(renderReadyEvent);
    if (drainEvent) SetEvent(drainEvent);
    if (resamplerThread.joinable()) resamplerThread.join();
    if (renderThread.joinable()) renderThread.join();
    if (drainEvent) CloseHandle(drainEvent);
    if (renderReadyEvent) CloseHandle(renderReadyEvent);
    if (inputSpaceEvent) CloseHandle(inputSpaceEvent);
    if (inputReadyEvent) CloseHandle(inputReadyEvent);
    if (initEvent) CloseHandle(initEvent);
    if (stop) CloseHandle(stop);
    if (volume) volume->Release();
    if (volumeCom) CoUninitialize();
  }

  bool handlesValid() const noexcept {
    return stop && initEvent && inputReadyEvent && inputSpaceEvent && renderReadyEvent && drainEvent;
  }

  bool isFaulted() const noexcept {
    return state.load(std::memory_order_acquire) == static_cast<UINT32>(PoolState::faulted) ||
           FAILED(error.load(std::memory_order_acquire));
  }

  void clearDraining() noexcept {
    if (draining.exchange(false, std::memory_order_acq_rel)) {
      clockGapEpoch.fetch_add(1, std::memory_order_release);
    }
  }

  double hardwareVolumeDb() {
    const double unavailable = std::numeric_limits<double>::quiet_NaN();
    if (!volumeInitialized) {
      volumeInitialized = true;
      const HRESULT co = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
      volumeCom = SUCCEEDED(co);
      if (!volumeCom && co != RPC_E_CHANGED_MODE) return unavailable;
      IMMDeviceEnumerator* e = nullptr;
      IMMDevice* d = nullptr;
      IAudioEndpointVolume* candidate = nullptr;
      DWORD mask = 0;
      float minimum = 0, step = 0;
      HRESULT hr = CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, IID_PPV_ARGS(&e));
      if (SUCCEEDED(hr)) hr = e->GetDevice(endpoint.c_str(), &d);
      if (SUCCEEDED(hr)) hr = d->Activate(__uuidof(IAudioEndpointVolume), CLSCTX_ALL, nullptr, (void**)&candidate);
      if (SUCCEEDED(hr)) hr = candidate->QueryHardwareSupport(&mask);
      if (SUCCEEDED(hr) && (mask & ENDPOINT_HARDWARE_SUPPORT_VOLUME) &&
          SUCCEEDED(candidate->GetVolumeRange(&minimum, &volumeMaxDb, &step))) {
        volume = candidate;
      } else if (candidate) {
        candidate->Release();
      }
      if (d) d->Release();
      if (e) e->Release();
    }
    float level = 0;
    if (!volume || FAILED(volume->GetMasterVolumeLevel(&level)) || !std::isfinite(level)) return unavailable;
    return (std::min)(0., double(level) - volumeMaxDb);
  }

  static void onSpatialConfigurationChanged(void* context) noexcept {
    if (!context) return;
    static_cast<WasapiPool*>(context)->probeSpatialConflictControlThread(false);
  }

  void queryWin32SpatialClient(bool& outOk, UINT32& outMaxObjects, HRESULT& outHr) noexcept {
    outOk = false;
    outMaxObjects = 0;
    outHr = E_FAIL;
    const HRESULT co = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    const bool coOwned = SUCCEEDED(co);
    if (!coOwned && co != RPC_E_CHANGED_MODE) {
      outHr = co;
      return;
    }
    IMMDeviceEnumerator* enumerator = nullptr;
    IMMDevice* device = nullptr;
    ISpatialAudioClient* spatialClient = nullptr;
    HRESULT hr = CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, IID_PPV_ARGS(&enumerator));
    if (SUCCEEDED(hr)) hr = enumerator->GetDevice(endpoint.c_str(), &device);
    if (SUCCEEDED(hr)) {
      hr = device->Activate(__uuidof(ISpatialAudioClient), CLSCTX_ALL, nullptr,
                            reinterpret_cast<void**>(&spatialClient));
    }
    if (SUCCEEDED(hr) && spatialClient) {
      UINT32 maxObjects = 0;
      hr = spatialClient->GetMaxDynamicObjectCount(&maxObjects);
      if (SUCCEEDED(hr)) {
        outOk = true;
        outMaxObjects = maxObjects;
      }
    }
    outHr = hr;
    if (spatialClient) spatialClient->Release();
    if (device) device->Release();
    if (enumerator) enumerator->Release();
    if (coOwned) CoUninitialize();
  }

  void probeSpatialConflictControlThread(bool subscribeIfNeeded) {
    if (exclusive) {
      spatialState.store(static_cast<UINT32>(SpatialConflictState::bypassed_exclusive), std::memory_order_release);
      spatialConflictFlag.store(0, std::memory_order_release);
      spatialWinrtOk.store(0, std::memory_order_release);
      spatialWin32Ok.store(0, std::memory_order_release);
      spatialMaxDynamicObjects.store(0, std::memory_order_release);
      spatialWinrtHr.store(S_OK, std::memory_order_release);
      spatialWin32Hr.store(S_OK, std::memory_order_release);
      spatialGeneration.fetch_add(1, std::memory_order_release);
      return;
    }

    std::lock_guard<std::mutex> lock(spatialMu);
    bool winrtOk = false;
    HRESULT winrtHr = E_FAIL;
    std::wstring winrtActiveFormat;
    const std::wstring deviceInterfaceId = buildWinrtDeviceInterfaceId(endpoint);

#ifdef NSP_WASAPI_MOCK_TEST
    winrtHr = wasapi_mock::mockQueryWinrtSpatialFormat(deviceInterfaceId, winrtActiveFormat);
    winrtOk = SUCCEEDED(winrtHr);
    if (subscribeIfNeeded && spatialChangedToken == 0) {
      int64_t tok = 0;
      if (SUCCEEDED(wasapi_mock::mockSubscribeSpatialChanged(
              deviceInterfaceId, &WasapiPool::onSpatialConfigurationChanged, this, &tok))) {
        spatialChangedToken = tok;
      }
    }
#else
    const HRESULT co = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    const bool coOwned = SUCCEEDED(co);
    if (!coOwned && co != RPC_E_CHANGED_MODE) {
      winrtHr = co;
    } else if (!combase.load()) {
      winrtHr = E_NOINTERFACE;
    } else {
      winrt_abi::ISpatialAudioDeviceConfigurationAbi* cfg = spatialConfig;
      if (cfg) {
        cfg->AddRef();
        winrtHr = S_OK;
      } else {
        winrt_abi::NspHString className = nullptr;
        winrt_abi::NspHString devIdStr = nullptr;
        winrt_abi::ISpatialAudioDeviceConfigurationStaticsAbi* statics = nullptr;
        static constexpr wchar_t kRuntimeClass[] = L"Windows.Media.Audio.SpatialAudioDeviceConfiguration";
        winrtHr = combase.windowsCreateString(kRuntimeClass, static_cast<UINT32>(std::wcslen(kRuntimeClass)),
                                              &className);
        if (SUCCEEDED(winrtHr)) {
          winrtHr = combase.roGetActivationFactory(className, winrt_abi::kIidSpatialAudioDeviceConfigurationStatics,
                                                   reinterpret_cast<void**>(&statics));
        }
        if (SUCCEEDED(winrtHr) && statics) {
          winrtHr = combase.windowsCreateString(deviceInterfaceId.c_str(),
                                                static_cast<UINT32>(deviceInterfaceId.size()), &devIdStr);
          if (SUCCEEDED(winrtHr)) {
            winrtHr = statics->GetForDeviceId(devIdStr, &cfg);
          }
        }
        if (devIdStr) combase.windowsDeleteString(devIdStr);
        if (className) combase.windowsDeleteString(className);
        if (statics) statics->Release();

        if (SUCCEEDED(winrtHr) && cfg && subscribeIfNeeded && !spatialConfig) {
          auto* handler = new (std::nothrow)
              winrt_abi::ConfigurationChangedHandler(&WasapiPool::onSpatialConfigurationChanged, this);
          if (handler) {
            winrt_abi::EventRegistrationToken tok{0};
            if (SUCCEEDED(cfg->add_ConfigurationChanged(handler, &tok))) {
              spatialConfig = cfg;
              spatialConfig->AddRef();
              spatialChangedHandler = handler;
              spatialChangedToken = tok;
            } else {
              handler->Release();
            }
          }
        }
      }

      if (SUCCEEDED(winrtHr) && cfg) {
        winrt_abi::NspHString activeStr = nullptr;
        winrtHr = cfg->get_ActiveSpatialAudioFormat(&activeStr);
        if (SUCCEEDED(winrtHr)) {
          winrtOk = true;
          if (activeStr) {
            UINT32 len = 0;
            const wchar_t* buf = combase.windowsGetStringRawBuffer(activeStr, &len);
            if (buf && len > 0) winrtActiveFormat.assign(buf, len);
            combase.windowsDeleteString(activeStr);
          }
        }
      }
      if (cfg) cfg->Release();
    }
    if (coOwned) CoUninitialize();
#endif

    bool win32Ok = false;
    UINT32 maxDynamicObjects = 0;
    HRESULT win32Hr = E_FAIL;
    queryWin32SpatialClient(win32Ok, maxDynamicObjects, win32Hr);

    const SpatialConflictState classified =
        classifySpatialConflict(exclusive, winrtOk, winrtActiveFormat, win32Ok, maxDynamicObjects);
    spatialState.store(static_cast<UINT32>(classified), std::memory_order_release);
    spatialConflictFlag.store(isSpatialConflictActive(classified) ? 1U : 0U, std::memory_order_release);
    spatialWinrtOk.store(winrtOk ? 1U : 0U, std::memory_order_release);
    spatialWin32Ok.store(win32Ok ? 1U : 0U, std::memory_order_release);
    spatialMaxDynamicObjects.store(maxDynamicObjects, std::memory_order_release);
    spatialWinrtHr.store(winrtHr, std::memory_order_release);
    spatialWin32Hr.store(win32Hr, std::memory_order_release);
    spatialGeneration.fetch_add(1, std::memory_order_release);
  }

  void initSpatialMonitor() {
    spatialSeenRecoveries.store(recoveries.load(std::memory_order_acquire), std::memory_order_release);
    probeSpatialConflictControlThread(true);
  }

  void teardownSpatialMonitor() noexcept {
#ifdef NSP_WASAPI_MOCK_TEST
    int64_t tok = 0;
    {
      std::lock_guard<std::mutex> lock(spatialMu);
      tok = spatialChangedToken;
      spatialChangedToken = 0;
    }
    wasapi_mock::mockUnsubscribeSpatialChanged(tok);
#else
    winrt_abi::ISpatialAudioDeviceConfigurationAbi* cfg = nullptr;
    winrt_abi::ConfigurationChangedHandler* handler = nullptr;
    winrt_abi::EventRegistrationToken tok{0};
    {
      std::lock_guard<std::mutex> lock(spatialMu);
      cfg = spatialConfig;
      spatialConfig = nullptr;
      handler = spatialChangedHandler;
      spatialChangedHandler = nullptr;
      tok = spatialChangedToken;
      spatialChangedToken = {0};
    }
    if (handler) handler->detach();
    if (cfg) {
      if (tok.value != 0) cfg->remove_ConfigurationChanged(tok);
      cfg->Release();
    }
    if (handler) handler->Release();
    combase.unload();
#endif
  }

  void ensureSpatialFresh() {
    const UINT64 curRecoveries = recoveries.load(std::memory_order_acquire);
    UINT64 seen = spatialSeenRecoveries.load(std::memory_order_acquire);
    if (curRecoveries != seen) {
      if (spatialSeenRecoveries.compare_exchange_strong(
              seen, curRecoveries, std::memory_order_acq_rel)) {
        probeSpatialConflictControlThread(true);
      }
    }
  }

  void readSpatialConflictSnapshot(NspWasapiSpatialConflict& out) {
    ensureSpatialFresh();
    out.size = sizeof(NspWasapiSpatialConflict);
    out.state = spatialState.load(std::memory_order_acquire);
    out.conflict = spatialConflictFlag.load(std::memory_order_acquire);
    out.winrt_ok = spatialWinrtOk.load(std::memory_order_acquire);
    out.win32_ok = spatialWin32Ok.load(std::memory_order_acquire);
    out.max_dynamic_objects = spatialMaxDynamicObjects.load(std::memory_order_acquire);
    out.generation = spatialGeneration.load(std::memory_order_acquire);
    out.winrt_hr = spatialWinrtHr.load(std::memory_order_acquire);
    out.win32_hr = spatialWin32Hr.load(std::memory_order_acquire);
  }

  HRESULT openEndpoint(EndpointHandles& ep, HANDLE event) {
    ep.releaseAll(false);
    ep = {};
    HRESULT hr = CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, IID_PPV_ARGS(&ep.enumerator));
    if (SUCCEEDED(hr)) hr = ep.enumerator->GetDevice(endpoint.c_str(), &ep.device);
    if (SUCCEEDED(hr)) hr = ep.device->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr, (void**)&ep.client);

    WAVEFORMATEXTENSIBLE selected{};
    if (SUCCEEDED(hr) && exclusive) {
      REFERENCE_TIME minimum = 0;
      hr = ep.client->GetDevicePeriod(&ep.devicePeriod, &minimum);
      if (SUCCEEDED(hr)) {
        hr = AUDCLNT_E_UNSUPPORTED_FORMAT;
        const UINT32 bits[] = {32, 32, 32, 24, 16};
        const UINT32 valid[] = {32, 24, 32, 24, 16};
        for (UINT32 i = 0; i < 5; i++) {
          WAVEFORMATEXTENSIBLE candidate{};
          auto& fmt = candidate.Format;
          fmt.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
          fmt.nChannels = 2;
          fmt.nSamplesPerSec = requestedRate;
          fmt.wBitsPerSample = (WORD)bits[i];
          fmt.nBlockAlign = (WORD)(2 * bits[i] / 8);
          fmt.nAvgBytesPerSec = requestedRate * fmt.nBlockAlign;
          fmt.cbSize = 22;
          candidate.Samples.wValidBitsPerSample = (WORD)valid[i];
          candidate.dwChannelMask = 3;
          candidate.SubFormat = {(DWORD)(i == 0 ? WAVE_FORMAT_IEEE_FLOAT : WAVE_FORMAT_PCM),
                                 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};
          const HRESULT probe = ep.client->IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &fmt, nullptr);
          if (probe == S_OK) {
            selected = candidate;
            ep.bits = bits[i];
            ep.validBits = valid[i];
            ep.isFloat = (i == 0);
            ep.sampleRate = requestedRate;
            hr = S_OK;
            break;
          }
          if (FAILED(probe) && probe != AUDCLNT_E_UNSUPPORTED_FORMAT) {
            hr = probe;
            break;
          }
        }
      }
      if (SUCCEEDED(hr)) {
        REFERENCE_TIME period = (std::max)(minimum, (REFERENCE_TIME)llround(requestedPeriodFrames * 10000000.0 / ep.sampleRate));
        hr = ep.client->Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, period, period, &selected.Format, nullptr);
        if (hr == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED) {
          UINT32 aligned = 0;
          hr = ep.client->GetBufferSize(&aligned);
          if (SUCCEEDED(hr) && (aligned == 0 || aligned > kMaxBlockFrames)) hr = AUDCLNT_E_BUFFER_SIZE_ERROR;
          if (SUCCEEDED(hr)) {
            period = (REFERENCE_TIME)llround(aligned * 10000000.0 / ep.sampleRate);
            if (period < minimum) hr = AUDCLNT_E_BUFFER_SIZE_ERROR;
          }
          if (SUCCEEDED(hr)) {
            ep.client->Release();
            ep.client = nullptr;
            hr = ep.device->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr, (void**)&ep.client);
            if (SUCCEEDED(hr)) {
              hr = ep.client->Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, period, period, &selected.Format, nullptr);
            }
          }
        }
        ep.devicePeriod = period;
      }
    }

    WAVEFORMATEX* f = nullptr;
    if (SUCCEEDED(hr) && !exclusive) hr = ep.client->GetMixFormat(&f);
    if (SUCCEEDED(hr) && !exclusive) {
      if (!sharedStereoFloat(f) || (!rateAware && f->nSamplesPerSec == 96000) ||
          (requestedRate != 0 && requestedRate != f->nSamplesPerSec)) {
        hr = AUDCLNT_E_UNSUPPORTED_FORMAT;
      } else {
        ep.sampleRate = f->nSamplesPerSec;
        ep.bits = 32;
        ep.validBits = 32;
        ep.isFloat = true;
      }
    }
    if (SUCCEEDED(hr) && !exclusive) {
      ep.devicePeriod = 0;
      REFERENCE_TIME defaultPeriod = 0;
      if (SUCCEEDED(ep.client->GetDevicePeriod(&defaultPeriod, nullptr)) && defaultPeriod > 0) {
        ep.devicePeriod = defaultPeriod;
      }
      hr = ep.client->Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 200000, 0, f, nullptr);
    }
    if (f) CoTaskMemFree(f);
    if (SUCCEEDED(hr)) hr = ep.client->SetEventHandle(event);
    if (SUCCEEDED(hr)) hr = ep.client->GetBufferSize(&ep.capacity);
    if (SUCCEEDED(hr)) {
      if (ep.capacity == 0 || ep.capacity > kMaxBlockFrames) {
        hr = AUDCLNT_E_BUFFER_SIZE_ERROR;
      } else {
        ep.client->GetStreamLatency(&ep.streamLatency);
      }
    }
    if (SUCCEEDED(hr)) hr = ep.client->GetService(IID_PPV_ARGS(&ep.render));
    if (SUCCEEDED(hr)) {
      HRESULT clockHr = ep.client->GetService(IID_PPV_ARGS(&ep.clock));
      if (SUCCEEDED(clockHr) && ep.clock) {
        if (FAILED(ep.clock->GetFrequency(&ep.clockFreq)) || ep.clockFreq == 0) {
          ep.clock->Release();
          ep.clock = nullptr;
          ep.clockFreq = 0;
        }
      }
    }
    if (SUCCEEDED(hr)) {
      deviceFrames.store(ep.capacity, std::memory_order_release);
      deviceBits.store(ep.bits, std::memory_order_release);
      validBits.store(ep.validBits, std::memory_order_release);
      deviceFloat.store(ep.isFloat, std::memory_order_release);
      endpointSampleRate.store(ep.sampleRate, std::memory_order_release);
      const double initialStep = ep.sampleRate == kSourceSampleRate ? 1.002 : double(kSourceSampleRate) / ep.sampleRate;
      sourceLookahead.store(spatial::HighQualitySinc::Radius(initialStep), std::memory_order_relaxed);
      devicePeriod.store(ep.devicePeriod, std::memory_order_release);
      streamLatency.store(ep.streamLatency, std::memory_order_release);
    } else {
      ep.releaseAll(false);
    }
    return hr;
  }

  void clearSourceHistory() noexcept {
    srcHistory.reset();
    resampler.Reset();
    sourcePhase = {};
    expectedFirst = 0;
    hasFirstAnchor = false;
  }

  void resamplerRun() {
    while (WaitForSingleObject(stop, 0) != WAIT_OBJECT_0) {
      // Handle recovery reset requests from render thread (outside active RT loop).
      const uint64_t req = resetRequested.load(std::memory_order_acquire);
      if (req != resetAck.load(std::memory_order_relaxed)) {
        clockServo.Reset();
        seenClockSeq = clockSeq.load(std::memory_order_acquire);
        seenClockGapEpoch = clockGapEpoch.load(std::memory_order_acquire);
        reportedClockPpm.store(0.0, std::memory_order_relaxed);
        reportedClockPhaseMs.store(0.0, std::memory_order_relaxed);
        reportedClockResets.store(clockServo.Resets(), std::memory_order_relaxed);
        clearSourceHistory();
        resetAck.store(req, std::memory_order_release);
      }

      // 1. Drain available 48 kHz input blocks from lock-free InputBlockRing into SourceHistory.
      bool ingested = false;
      bool endOfSegment = false;
      while (const InputBlock* blk = inputRing.peek()) {
        if (state.load(std::memory_order_acquire) != static_cast<UINT32>(PoolState::recovering)) {
          uint64_t gap = hasFirstAnchor && blk->first > expectedFirst ? blk->first - expectedFirst : 0;
          if (gap > kMaxBlockFrames || (hasFirstAnchor && blk->first == 0)) {
            // Preserve every unread sample on the old side, using a zero
            // extension for the sinc rather than borrowing from a new stream.
            if (sourcePhase.whole < srcHistory.end) {
              endOfSegment = true;
              break;
            }
            srcHistory.base = srcHistory.end;
            resampler.Reset();
            sourcePhase = {srcHistory.end, 0};
            hasFirstAnchor = false;
            gap = 0;
            continuityGaps.fetch_add(1, std::memory_order_relaxed);
          }
          const uint64_t overlap = hasFirstAnchor && blk->first < expectedFirst ? expectedFirst - blk->first : 0;
          if (overlap < blk->frames) {
            const auto keep = static_cast<UINT32>(blk->frames - overlap);
            const uint64_t unread = srcHistory.end > sourcePhase.whole ? srcHistory.end - sourcePhase.whole : 0;
            // Reserve history for backward taps and account for short gaps.
            if (unread + gap + keep + 512 >= kSrcHistoryFrames) break;
            if (gap != 0) {
              srcHistory.appendSilence(static_cast<uint32_t>(gap));
              continuityGaps.fetch_add(1, std::memory_order_relaxed);
            }
            srcHistory.appendFrames(blk->pcm.data() + static_cast<size_t>(overlap) * 2, keep);
            expectedFirst = blk->first + blk->frames;
            hasFirstAnchor = true;
          }
        }
        resampledInputFramesCount += blk->frames;
        inputRing.consume();
#ifdef NSP_WASAPI_MOCK_TEST
        wasapi_mock::notifyInputConsumed();
#endif
        SetEvent(inputSpaceEvent);
        ingested = true;
      }

      // 2. Read latest lock-free clock observation from render thread and update ClockRateServo.
      const uint64_t gapEpoch = clockGapEpoch.load(std::memory_order_acquire);
      if (gapEpoch != seenClockGapEpoch) {
        clockServo.MarkDiscontinuity();
        resampler.Reset();
        seenClockGapEpoch = gapEpoch;
        seenClockSeq = clockSeq.load(std::memory_order_acquire);
        reportedClockPpm.store(clockServo.Ppm(), std::memory_order_relaxed);
        reportedClockPhaseMs.store(clockServo.PhaseMs(), std::memory_order_relaxed);
        reportedClockResets.store(clockServo.Resets(), std::memory_order_relaxed);
      } else {
        for (unsigned attempt = 0; attempt < 3; ++attempt) {
          const uint64_t seq = clockSeq.load(std::memory_order_acquire);
          if (seq & 1ULL) continue;
          const uint64_t ns = clockNs.load(std::memory_order_relaxed);
          const double consumed = clockConsumed.load(std::memory_order_relaxed);
          if (seq != clockSeq.load(std::memory_order_acquire)) continue;
          const uint64_t latestGapEpoch = clockGapEpoch.load(std::memory_order_acquire);
          if (latestGapEpoch != gapEpoch) {
            clockServo.MarkDiscontinuity();
            resampler.Reset();
            seenClockGapEpoch = latestGapEpoch;
            seenClockSeq = clockSeq.load(std::memory_order_acquire);
            reportedClockPpm.store(clockServo.Ppm(), std::memory_order_relaxed);
            reportedClockPhaseMs.store(clockServo.PhaseMs(), std::memory_order_relaxed);
            reportedClockResets.store(clockServo.Resets(), std::memory_order_relaxed);
            break;
          }
          if (seq != seenClockSeq && ns > 0) {
            clockServo.Observe(ns, consumed);
            seenClockSeq = seq;
            reportedClockPpm.store(clockServo.Ppm(), std::memory_order_relaxed);
            reportedClockPhaseMs.store(clockServo.PhaseMs(), std::memory_order_relaxed);
            reportedClockResets.store(clockServo.Resets(), std::memory_order_relaxed);
          }
          break;
        }
      }

      const UINT32 curState = state.load(std::memory_order_acquire);
      if (curState == static_cast<UINT32>(PoolState::recovering)) {
        // While recovering, discard stale pre-recovery history so publisher stays unblocked
        // and no stale pre-recovery audio bleeds into the first post-recovery block.
        clearSourceHistory();
        if (inputRing.available() == 0) {
          resampledUpToInputFrames.store(resampledInputFramesCount, std::memory_order_release);
        }
        HANDLE waits[]{stop, inputReadyEvent};
        WaitForMultipleObjects(2, waits, FALSE, 5);
        continue;
      }
      if (curState == static_cast<UINT32>(PoolState::faulted) ||
          curState == static_cast<UINT32>(PoolState::stopped)) {
        break;
      }

      // 3. Resample 48 kHz -> endpointSampleRate with HighQualitySinc + ClockRateServo.
      const UINT32 outRate = endpointSampleRate.load(std::memory_order_acquire);
      const double ticks = kSourceSampleRate * clockServo.Ratio();
      const double step = ticks / outRate;
      activeStep.store(step, std::memory_order_relaxed);

      const bool isDraining = draining.load(std::memory_order_acquire) && inputRing.available() == 0;
      const bool unityBypass =
          outRate == kSourceSampleRate && step == 1.0 && sourcePhase.fraction == 0;
      // On the 48 kHz bypass reserve the full servo range so switching to
      // fractional interpolation cannot starve the next period.
      const unsigned requiredLookahead =
          spatial::HighQualitySincSession::Lookahead(unityBypass ? 1.002 : step);
      sourceLookahead.store(requiredLookahead, std::memory_order_relaxed);
      const UINT32 cap = deviceFrames.load(std::memory_order_acquire);
      const uint64_t targetFill = std::clamp<uint64_t>(
          static_cast<uint64_t>((std::max)(cap, requestedPeriodFrames)) * 3ULL,
          1024ULL,
          8192ULL);

      // Limit the batch in source-frame units. A discontinuity has the
      // same zero-extension boundary as EOF, but must not cross segments.
      const auto limit = isDraining || endOfSegment
          ? srcHistory.end
          : srcHistory.end - (std::min<uint64_t>)(requiredLookahead, srcHistory.end);
      bool produced = false;
      while (sourcePhase.whole < limit) {
        const uint64_t avail = renderRing.available();
        const uint64_t target = isDraining ? kRenderRingFrames : targetFill;
        if (avail >= target) break;
        const size_t batchLimit = static_cast<size_t>(
            (std::min<uint64_t>)(target - avail, kResamplerBatchFrames));

        size_t count = 0;
        auto next = sourcePhase;
        if (unityBypass) {
          for (; count < batchLimit && next.whole < limit; ++count) {
            if (const float* srcFrame = srcHistory.frame(static_cast<std::int64_t>(next.whole))) {
              resamplerStagePcm[count * 2] = srcFrame[0];
              resamplerStagePcm[count * 2 + 1] = srcFrame[1];
            } else {
              resamplerStagePcm[count * 2] = 0.f;
              resamplerStagePcm[count * 2 + 1] = 0.f;
            }
            resamplerStageSrcPos[count] = static_cast<double>(++next.whole);
          }
        } else {
          for (; count < batchLimit && next.whole < limit; ++count) {
            resampler.SampleRing(
                next.position(outRate),
                step,
                2,
                srcHistory.data.data(),
                kSrcHistoryFrames,
                static_cast<std::int64_t>(srcHistory.base),
                static_cast<std::int64_t>(srcHistory.end),
                std::span<float>(&resamplerStagePcm[count * 2], 2));
            next.advance(ticks, outRate);
            resamplerStageSrcPos[count] = next.position(outRate);
          }
        }

        const size_t pushed = renderRing.pushBatch(
            resamplerStagePcm.data(), resamplerStageSrcPos.data(), count);
        if (!pushed) break;
        if (unityBypass) {
          unityBypassFrames.fetch_add(pushed, std::memory_order_relaxed);
        } else {
          sincResampledFrames.fetch_add(pushed, std::memory_order_relaxed);
        }
        produced = true;
        if (pushed < count) {
          // Preserve the exact rational phase even on a partial commit.
          for (size_t i = 0; i < pushed; ++i) sourcePhase.advance(ticks, outRate);
          break;
        }
        sourcePhase = next;
      }

      if (produced) {
        SetEvent(renderReadyEvent);
      }

      if (inputRing.available() == 0 && sourcePhase.whole >= srcHistory.end) {
        if (rateAware && isDraining) srcHistory.base = srcHistory.end;
        resampledUpToInputFrames.store(resampledInputFramesCount, std::memory_order_release);
        if (isDraining) {
          SetEvent(renderReadyEvent);
          if (renderRing.available() == 0) {
            SetEvent(drainEvent);
          }
        }
      }

      if (!ingested && !produced) {
#ifdef NSP_WASAPI_MOCK_TEST
        wasapi_mock::notifyResamplerIdle();
#endif
        HANDLE waits[]{stop, inputReadyEvent};
        WaitForMultipleObjects(2, waits, FALSE, 2);
      }
    }
  }

  void run() {
    const HRESULT co = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    HRESULT hr = co;
    HANDLE event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    HANDLE mmcss = nullptr;
    EndpointHandles ep{};
    bool initialOpenSignaled = false;
    bool recoveredAtLeastOnce = false;
    bool endpointOpen = false;

    if (SUCCEEDED(hr) && !event) hr = HRESULT_FROM_WIN32(GetLastError());
    if (SUCCEEDED(hr)) {
      DWORD task = 0;
      mmcss = AvSetMmThreadCharacteristicsW(L"Pro Audio", &task);
      if (!mmcss) hr = E_FAIL;
    }
#ifdef NSP_WASAPI_TRACE
    trace.mark(wasapi_trace::scheduling, 3, mmcss != nullptr, 0);
    UINT64 deviceCursor = 0;
#endif

    // Outer lifecycle loop: open -> active RT render loop -> teardown / bounded recovery.
    while (SUCCEEDED(hr) && WaitForSingleObject(stop, 0) != WAIT_OBJECT_0) {
      if (!endpointOpen) {
        hr = openEndpoint(ep, event);
        endpointOpen = SUCCEEDED(hr);
      }
      if (!initialOpenSignaled) {
        error.store(hr, std::memory_order_release);
        state.store(SUCCEEDED(hr) ? static_cast<UINT32>(PoolState::running)
                                  : static_cast<UINT32>(PoolState::faulted),
                    std::memory_order_release);
        initialOpenSignaled = true;
        SetEvent(initEvent);
        if (FAILED(hr)) break;
      } else if (FAILED(hr)) {
        break;
      }

      // Reset gap ramp for the endpoint sample rate.
      // After a device recovery, prime it into the "was silent" state so the first
      // resumed frame fades in smoothly over 2 ms with zero step discontinuity.
      gapRamp.Reset(static_cast<double>(ep.sampleRate));
      if (recoveredAtLeastOnce) {
        float zeroFrame[2]{0.f, 0.f};
        gapRamp.Process(std::span<float>(zeroFrame, 2), true);
        gapRamp.Process(std::span<float>(zeroFrame, 2), false);
      }

      state.store(static_cast<UINT32>(PoolState::running), std::memory_order_release);
      error.store(S_OK, std::memory_order_release);

      bool started = false;
      bool clockAnchored = false;
      uint64_t seenRenderGapEpoch = clockGapEpoch.load(std::memory_order_acquire);
      UINT64 devPosOrigin = 0;
      uint64_t totalDeviceFramesWritten = 0;
      const double previousSeconds = writtenSeconds.load(std::memory_order_relaxed);
      uint64_t segmentWritten = 0;
      uint64_t lastDataEnd = 0;
      uint64_t pendingDrainPos = 0;
      uint64_t writtenFramesAtAnchor = 0;
      double lastConsumedSrc = 0.0;
      const UINT32 capacity = ep.capacity;
      UINT32 devicePeriodFrames = 0;
      if (ep.devicePeriod > 0 && ep.sampleRate > 0) {
        const double periodFramesD =
            static_cast<double>(ep.devicePeriod) * static_cast<double>(ep.sampleRate) / 10000000.0;
        if (std::isfinite(periodFramesD) && periodFramesD > 0.0) {
          devicePeriodFrames = static_cast<UINT32>(
              std::clamp<long long>(llround(periodFramesD), 1LL, static_cast<long long>(capacity)));
        }
      }
      const UINT32 effectivePeriodFrames = (std::max)(requestedPeriodFrames, devicePeriodFrames);
      const UINT32 prerollFrames = (std::min)(capacity, effectivePeriodFrames * 2U);
      const UINT32 targetFillFrames = exclusive ? capacity : prerollFrames;

      // Active MMCSS "Pro Audio" render loop:
      // ZERO std::mutex, ZERO condition variables, ZERO heap allocations, ZERO COM enumeration.
      while (SUCCEEDED(hr) && WaitForSingleObject(stop, 0) != WAIT_OBJECT_0) {
        phase.store(1, std::memory_order_relaxed);
        uint64_t preStartAvail = 0;
        bool preStartDrain = false;
        if (!started) {
          preStartAvail = renderRing.available();
          const bool resamplerDone =
              inputRing.available() == 0 &&
              resampledUpToInputFrames.load(std::memory_order_acquire) >= received.load(std::memory_order_acquire);
          preStartDrain = draining.load(std::memory_order_acquire) && resamplerDone && preStartAvail > 0;
          if (preStartAvail < prerollFrames && !preStartDrain) {
            HANDLE waits[]{stop, renderReadyEvent};
            WaitForMultipleObjects(2, waits, FALSE, 20);
            continue;
          }
        }
        if (started) {
          phase.store(2, std::memory_order_relaxed);
          HANDLE waits[]{stop, event};
          const DWORD wait = WaitForMultipleObjects(2, waits, FALSE, exclusive ? 1000 : 5);
          if (wait == WAIT_OBJECT_0) break;
          if (exclusive && wait == WAIT_TIMEOUT) {
            hr = HRESULT_FROM_WIN32(ERROR_TIMEOUT);
            break;
          }
          if (wait != WAIT_OBJECT_0 + 1 && wait != WAIT_TIMEOUT) {
            hr = E_FAIL;
            break;
          }
        }

        phase.store(3, std::memory_order_relaxed);
        UINT32 padding = 0;
        if (!exclusive) {
          hr = ep.client->GetCurrentPadding(&padding);
          if (FAILED(hr)) break;
          if (padding > capacity) {
            hr = AUDCLNT_E_BUFFER_SIZE_ERROR;
            break;
          }
        }
        if (pendingDrainPos != 0) {
          // A successful ReleaseBuffer only queues samples. Shared padding
          // locates the last real frame. In event-exclusive mode the two
          // alternating buffers must both advance before Stop is safe.
          const uint64_t inFlight = exclusive ? capacity : padding;
          if (totalDeviceFramesWritten >= lastDataEnd + inFlight) {
            drainedRenderReadPos.store(pendingDrainPos, std::memory_order_release);
            pendingDrainPos = 0;
            if (draining.load(std::memory_order_acquire)) SetEvent(drainEvent);
          }
        }
        UINT32 frames = targetFillFrames > padding ? targetFillFrames - padding : 0;
        const bool isDrainingNow = draining.load(std::memory_order_acquire);
        if (!started && !exclusive && preStartDrain) {
          frames = (std::min)(frames, static_cast<UINT32>(preStartAvail));
        }
        if (rateAware && !exclusive && isDrainingNow) {
          // Shared streams can end on the actual partial frame count.
          frames = (std::min)(frames, static_cast<UINT32>(renderRing.available()));
        }
        if (!frames) continue;

#ifdef NSP_WASAPI_TRACE
        trace.mark(wasapi_trace::device_request, deviceCursor, frames, 0);
#endif
        phase.store(4, std::memory_order_relaxed);
        BYTE* bytes = nullptr;
        hr = ep.render->GetBuffer(frames, &bytes);
        if (FAILED(hr)) break;

        phase.store(5, std::memory_order_relaxed);
        const bool plannedEnd = rateAware && isDrainingNow &&
            resampledUpToInputFrames.load(std::memory_order_acquire) >= received.load(std::memory_order_acquire);

        float* const scratch = renderScratch.data();
        const UINT32 at = static_cast<UINT32>(renderRing.popBatch(scratch, frames, lastConsumedSrc));
        if (at < frames) {
          std::memset(scratch + static_cast<size_t>(at) * 2,
                      0,
                      static_cast<size_t>(frames - at) * 2 * sizeof(float));
        }
        // Do not extend the last impulse with a held-sample underrun
        // fade after EOF. The device period is padded with exact zeros.
        const UINT32 rampFrames = plannedEnd ? at : frames;
        for (UINT32 i = 0; i < rampFrames; ++i) {
          gapRamp.Process(std::span<float>(scratch + static_cast<size_t>(i) * 2, 2), i < at);
        }
        convertStereoPcm(bytes, scratch, frames, at, ep.isFloat, ep.bits, ep.validBits, ditherState);

        if (at < frames) {
          if (plannedEnd && at != 0) gapRamp.Reset(static_cast<double>(ep.sampleRate));
          if (!isDrainingNow || (rateAware && !plannedEnd)) {
            silence.fetch_add(frames - at, std::memory_order_relaxed);
          }
          seenRenderGapEpoch = clockGapEpoch.fetch_add(1, std::memory_order_release) + 1;
          clockAnchored = false;
        }

        phase.store(6, std::memory_order_relaxed);
        hr = ep.render->ReleaseBuffer(frames, 0);
        if (FAILED(hr)) break;

#ifdef NSP_WASAPI_TRACE
        trace.mark(wasapi_trace::device_write, deviceCursor, written.load(std::memory_order_relaxed), at);
        deviceCursor += frames;
#endif
        written.fetch_add(at, std::memory_order_release);
        if (at != 0) {
          segmentWritten += at;
          writtenSeconds.store(previousSeconds + static_cast<double>(segmentWritten) / ep.sampleRate,
                               std::memory_order_release);
          lastDataEnd = totalDeviceFramesWritten + at;
          if (rateAware) pendingDrainPos = renderRing.readPos.load(std::memory_order_relaxed);
        }
        totalDeviceFramesWritten += frames;

        if (!started) {
          hr = ep.client->Start();
          if (FAILED(hr)) break;
          started = true;
        }
        committedRenderReadPos.store(renderRing.readPos.load(std::memory_order_relaxed), std::memory_order_release);

        const uint64_t curRenderGapEpoch = clockGapEpoch.load(std::memory_order_acquire);
        if (curRenderGapEpoch != seenRenderGapEpoch) {
          seenRenderGapEpoch = curRenderGapEpoch;
          clockAnchored = false;
        }

        // Sample IAudioClock::GetPosition + QPC and publish to resampler worker via lock-free seqlock.
        if (started && at == frames && !isDrainingNow) {
          UINT64 devPos = 0, qpcPos = 0;
          uint64_t sampleNs = 0;
          double dacSource = lastConsumedSrc;
          const double curStep = activeStep.load(std::memory_order_relaxed);

          if (ep.clock && ep.clockFreq > 0 && SUCCEEDED(ep.clock->GetPosition(&devPos, &qpcPos))) {
            sampleNs = qpcPos > 0 ? qpcPos * 100ULL : queryQpcNs();
            if (!clockAnchored) {
              devPosOrigin = devPos;
              const uint64_t currentBuffered =
                  exclusive ? static_cast<uint64_t>(frames) : static_cast<uint64_t>(padding) + frames;
              writtenFramesAtAnchor =
                  totalDeviceFramesWritten >= currentBuffered ? (totalDeviceFramesWritten - currentBuffered) : 0;
              clockAnchored = true;
            }
            const uint64_t deltaDev = devPos >= devPosOrigin ? (devPos - devPosOrigin) : 0;
            const double devPlayedFrames =
                static_cast<double>(deltaDev) * static_cast<double>(ep.sampleRate) / static_cast<double>(ep.clockFreq);
            const uint64_t deltaWritten =
                totalDeviceFramesWritten >= writtenFramesAtAnchor ? (totalDeviceFramesWritten - writtenFramesAtAnchor)
                                                                  : 0;
            const double inFlight = std::clamp(
                static_cast<double>(deltaWritten) - devPlayedFrames,
                0.0,
                static_cast<double>(capacity) * 2.0);
            dacSource = lastConsumedSrc - inFlight * curStep;
          } else {
            sampleNs = queryQpcNs();
          }

          if (sampleNs > 0) {
            clockSeq.fetch_add(1, std::memory_order_acq_rel);
            clockNs.store(sampleNs, std::memory_order_relaxed);
            clockConsumed.store(dacSource, std::memory_order_relaxed);
            clockSeq.fetch_add(1, std::memory_order_release);
          }
        }

        // Wake resampler worker when render ring has room; wake drain if emptied.
        SetEvent(inputReadyEvent);
        if (isDrainingNow && renderRing.available() == 0) {
          SetEvent(drainEvent);
        }
      }

      // Active render loop exited: stop and release all COM interfaces before any recovery.
      ep.releaseAll(started);
      endpointOpen = false;

      if (WaitForSingleObject(stop, 0) == WAIT_OBJECT_0) {
        state.store(static_cast<UINT32>(PoolState::stopped), std::memory_order_release);
        break;
      }

      if (FAILED(hr) && isRecoverableError(hr)) {
        state.store(static_cast<UINT32>(PoolState::recovering), std::memory_order_release);
        lastRecoverableError.store(hr, std::memory_order_relaxed);
        error.store(S_OK, std::memory_order_release);

        // Request resampler worker to reset ClockRateServo and discard stale history.
        const uint64_t req = resetRequested.fetch_add(1, std::memory_order_acq_rel) + 1;
        SetEvent(inputReadyEvent);
        for (unsigned waitIter = 0; waitIter < 50 && resetAck.load(std::memory_order_acquire) != req; ++waitIter) {
          if (WaitForSingleObject(stop, 1) == WAIT_OBJECT_0) break;
        }
        if (resetAck.load(std::memory_order_acquire) != req) {
          if (WaitForSingleObject(stop, 0) == WAIT_OBJECT_0) {
            state.store(static_cast<UINT32>(PoolState::stopped), std::memory_order_release);
          } else {
            error.store(HRESULT_FROM_WIN32(ERROR_TIMEOUT), std::memory_order_release);
            state.store(static_cast<UINT32>(PoolState::faulted), std::memory_order_release);
            SetEvent(drainEvent);
            SetEvent(inputSpaceEvent);
          }
          break;
        }
        renderRing.clearConsumer();
        committedRenderReadPos.store(renderRing.readPos.load(std::memory_order_relaxed), std::memory_order_release);
        drainedRenderReadPos.store(renderRing.readPos.load(std::memory_order_relaxed), std::memory_order_release);

        // Bounded backoff recovery loop.
        static constexpr DWORD kBackoffMs[kMaxRecoveryAttempts] = {25, 50, 100, 150, 200, 250, 250, 250};
        HRESULT recoverHr = hr;
        bool recovered = false;
        for (unsigned attempt = 0; attempt < kMaxRecoveryAttempts; ++attempt) {
          if (WaitForSingleObject(stop, kBackoffMs[attempt]) == WAIT_OBJECT_0) {
            state.store(static_cast<UINT32>(PoolState::stopped), std::memory_order_release);
            recovered = false;
            recoverHr = S_OK;
            break;
          }
          recoverHr = openEndpoint(ep, event);
          if (SUCCEEDED(recoverHr)) {
            endpointOpen = true;
            recovered = true;
            break;
          }
        }

        if (WaitForSingleObject(stop, 0) == WAIT_OBJECT_0) {
          state.store(static_cast<UINT32>(PoolState::stopped), std::memory_order_release);
          break;
        }

        if (recovered) {
          recoveredAtLeastOnce = true;
          recoveries.fetch_add(1, std::memory_order_release);
          hr = S_OK;
          continue;
        }

        // Recovery attempts exhausted -> terminal faulted state.
        error.store(recoverHr, std::memory_order_release);
        state.store(static_cast<UINT32>(PoolState::faulted), std::memory_order_release);
        SetEvent(drainEvent);
        SetEvent(inputSpaceEvent);
        break;
      }

      // Non-recoverable error -> terminal faulted state.
      error.store(hr, std::memory_order_release);
      state.store(static_cast<UINT32>(PoolState::faulted), std::memory_order_release);
      SetEvent(drainEvent);
      SetEvent(inputSpaceEvent);
      break;
    }

    if (!initialOpenSignaled) {
      error.store(hr, std::memory_order_release);
      state.store(static_cast<UINT32>(PoolState::faulted), std::memory_order_release);
      SetEvent(initEvent);
    }
    ep.releaseAll(false);
    if (event) CloseHandle(event);
    if (mmcss) AvRevertMmThreadCharacteristics(mmcss);
    if (SUCCEEDED(co)) CoUninitialize();
  }
};

static std::atomic<HRESULT> lastOpenError{S_OK};

static void* openPool(const wchar_t* id, UINT32 exclusive, UINT32 periodFrames, UINT32 rate, bool rateAware) noexcept {
  if (!id || !*id || exclusive > 1 || periodFrames < kMinPeriodFrames || periodFrames > kMaxPeriodFrames ||
      (!supportedDeviceRate(rate) && (exclusive || rate != 0))) {
    lastOpenError = E_INVALIDARG;
    return nullptr;
  }
  try {
    auto pool = std::make_unique<WasapiPool>(id, exclusive != 0, periodFrames, rate, rateAware);
    auto* p = pool.get();
    if (!p->handlesValid()) {
      const HRESULT hr = HRESULT_FROM_WIN32(GetLastError());
      lastOpenError = FAILED(hr) ? hr : E_FAIL;
      return nullptr;
    }
    // Prepare the sinc tables before playback, even for a nominally 48 kHz
    // session that may need its first fractional step while running.
    std::array<float, 2> scratch{};
    spatial::HighQualitySinc::SampleRing(0.0, 1.0, 2, p->srcHistory.data.data(), kSrcHistoryFrames, 0, 1, scratch);
    p->renderThread = std::thread([p] { p->run(); });
    const DWORD wait = WaitForSingleObject(p->initEvent, 5000);
    if (wait != WAIT_OBJECT_0 || FAILED(p->error.load(std::memory_order_acquire))) {
      lastOpenError = wait == WAIT_OBJECT_0 ? p->error.load(std::memory_order_acquire)
                                            : HRESULT_FROM_WIN32(ERROR_TIMEOUT);
      return nullptr;
    }
    p->initSpatialMonitor();
    p->resamplerThread = std::thread([p] { p->resamplerRun(); });
    lastOpenError = S_OK;
    return pool.release();
  } catch (const std::bad_alloc&) {
    lastOpenError = E_OUTOFMEMORY;
  } catch (...) {
    lastOpenError = E_FAIL;
  }
  return nullptr;
}

// v3 uses device frames for periodFrames. A shared zero follows the mix on
// initial open and recovery. All nonzero requests must match exactly.
extern "C" NSP_WASAPI_EXPORT void* nsp_wasapi_open_v3(const wchar_t* id, UINT32 exclusive, UINT32 periodFrames,
                                                     UINT32 requestedRate) {
  return openPool(id, exclusive, periodFrames, requestedRate, true);
}

extern "C" NSP_WASAPI_EXPORT void* nsp_wasapi_open_v2(const wchar_t* id, UINT32 exclusive, UINT32 periodFrames) {
  return openPool(id, exclusive, periodFrames, exclusive ? kSourceSampleRate : 0, false);
}

extern "C" NSP_WASAPI_EXPORT void* nsp_wasapi_open(const wchar_t* id) {
  return nsp_wasapi_open_v2(id, 0, 480);
}

extern "C" NSP_WASAPI_EXPORT double nsp_wasapi_hardware_volume_db(void* context) {
  return context ? static_cast<WasapiPool*>(context)->hardwareVolumeDb()
                 : std::numeric_limits<double>::quiet_NaN();
}

extern "C" NSP_WASAPI_EXPORT HRESULT nsp_wasapi_last_open_error() {
  return lastOpenError.load(std::memory_order_acquire);
}

extern "C" NSP_WASAPI_EXPORT int nsp_wasapi_process(void*, UINT32 op, float*, UINT32 capacity, UINT32 channels, UINT32* frames) {
  if (!frames || channels != 2) return -1;
  *frames = op == 0 ? capacity : 0;
  return 0;
}

extern "C" NSP_WASAPI_EXPORT int nsp_wasapi_publish(void* context, UINT64 first, const float* pcm, UINT32 frames, UINT32 channels, UINT32, void* token, Release release) {
  auto* p = static_cast<WasapiPool*>(context);
  if (!p || !pcm || !release || !token || channels != 2 || !frames || frames > kMaxBlockFrames ||
      first > UINT64_MAX - frames || p->isFaulted()) {
    return -1;
  }
  // Reject nonfinite/over-range output rather than silently clip or alter DSP.
  for (UINT32 i = 0; i < frames * 2; i++) {
    if (!std::isfinite(pcm[i]) || std::fabs(pcm[i]) > 1.f) return -2;
  }

  p->clearDraining();

  std::chrono::steady_clock::time_point deadline{};
  while (!p->inputRing.push(first, pcm, frames)) {
    if (p->isFaulted() || WaitForSingleObject(p->stop, 0) == WAIT_OBJECT_0) return -1;
    const auto now = std::chrono::steady_clock::now();
    if (deadline == std::chrono::steady_clock::time_point{}) deadline = now + std::chrono::seconds(1);
    if (now >= deadline) {
      p->stallPhase.store(p->phase.load(std::memory_order_relaxed), std::memory_order_relaxed);
      p->overflow.fetch_add(1, std::memory_order_relaxed);
      return -3;
    }
    const auto remMs = std::chrono::duration_cast<std::chrono::milliseconds>(deadline - now).count();
    const DWORD waitMs = static_cast<DWORD>(std::clamp<long long>(remMs, 1, 10));
    HANDLE waits[]{p->stop, p->inputSpaceEvent};
    WaitForMultipleObjects(2, waits, FALSE, waitMs);
  }

  const uint64_t depth = p->inputRing.available();
  uint64_t prevHigh = p->highWater.load(std::memory_order_relaxed);
  while (depth > prevHigh && !p->highWater.compare_exchange_weak(prevHigh, depth, std::memory_order_relaxed)) {
  }
  p->received.fetch_add(frames, std::memory_order_release);
  p->blocks.fetch_add(1, std::memory_order_relaxed);
#ifdef NSP_WASAPI_MOCK_TEST
  wasapi_mock::notifyInputPublished();
#endif
#ifdef NSP_WASAPI_TRACE
  p->trace.mark(wasapi_trace::sink_publish, first, frames,
                p->received.load(std::memory_order_relaxed));  // Source frames. device_write records device frames.
#endif
  SetEvent(p->inputReadyEvent);
  release(token);
  p->released.fetch_add(1, std::memory_order_relaxed);
  return 0;
}

#ifdef NSP_WASAPI_TRACE
extern "C" NSP_WASAPI_EXPORT void nsp_wasapi_trace_mark(void* context, UINT32 kind, UINT64 sequence, UINT64 a, UINT64 b) {
  static_cast<WasapiPool*>(context)->trace.mark(kind, sequence, a, b);
}
#endif

extern "C" NSP_WASAPI_EXPORT UINT32 nsp_wasapi_state(void* context) {
  return context ? static_cast<WasapiPool*>(context)->state.load(std::memory_order_acquire)
                 : static_cast<UINT32>(PoolState::faulted);
}

extern "C" NSP_WASAPI_EXPORT int nsp_wasapi_spatial_conflict(void* context, NspWasapiSpatialConflict* out) {
  if (!context || !out || out->size < sizeof(NspWasapiSpatialConflict)) return -1;
  static_cast<WasapiPool*>(context)->readSpatialConflictSnapshot(*out);
  return 0;
}

extern "C" NSP_WASAPI_EXPORT void nsp_wasapi_stats(void* context, char* out, UINT32 capacity) {
  if (!context || !out || !capacity) return;
  auto* p = static_cast<WasapiPool*>(context);
  const auto state = p->state.load(std::memory_order_acquire);
  NspWasapiSpatialConflict spatial{};
  p->readSpatialConflictSnapshot(spatial);
  char rate[16] = "null", buffer[16] = "null", lookahead[16] = "null";
  if (state == static_cast<UINT32>(PoolState::running)) {
    snprintf(rate, sizeof(rate), "%u", p->endpointSampleRate.load(std::memory_order_acquire));
    snprintf(buffer, sizeof(buffer), "%u", p->deviceFrames.load(std::memory_order_relaxed));
    snprintf(lookahead, sizeof(lookahead), "%u", p->sourceLookahead.load(std::memory_order_relaxed));
  }
  snprintf(
      out,
      capacity,
      "{\"mode\":\"%s\",\"state\":\"%s\",\"sourceSampleRate\":%u,\"requestedDeviceSampleRate\":%u,"
      "\"deviceSampleRate\":%s,\"endpointSampleRate\":%s,\"deviceBits\":%u,\"validBits\":%u,"
      "\"deviceFloat\":%s,\"deviceBufferFrames\":%s,\"devicePeriodMs\":%.6f,\"reportedStreamLatencyMs\":%.6f,"
      "\"receivedFrames\":%llu,\"writtenFrames\":%llu,\"writtenSeconds\":%.12f,\"releasedBlocks\":%llu,\"blocks\":%llu,"
      "\"continuityGaps\":%llu,\"resamplerLookaheadSourceFrames\":%s,"
      "\"silenceFrames\":%llu,\"overflow\":%llu,\"queueHighWater\":%llu,\"nativeCopiesBeforeWasapi\":1,"
      "\"recoveries\":%llu,\"clockPpm\":%.3f,\"clockPhaseMs\":%.4f,\"clockResets\":%llu,\"unityBypassFrames\":%llu,\"sincResampledFrames\":%llu,\"phase\":%u,\"stallPhase\":%u,\"hr\":%ld,"
      "\"spatialConflict\":{\"state\":\"%s\",\"conflict\":%s,\"winrtOk\":%s,\"win32Ok\":%s,\"maxDynamicObjects\":%u,\"generation\":%llu,\"winrtHr\":%ld,\"win32Hr\":%ld}}",
      p->exclusive ? "exclusive" : "shared",
      stateName(state),
      kSourceSampleRate,
      p->requestedRate,
      rate, rate,
      p->deviceBits.load(std::memory_order_relaxed),
      p->validBits.load(std::memory_order_relaxed),
      p->deviceFloat.load(std::memory_order_relaxed) ? "true" : "false",
      buffer,
      p->devicePeriod.load(std::memory_order_relaxed) / 10000.,
      p->streamLatency.load(std::memory_order_relaxed) / 10000.,
      (unsigned long long)p->received.load(std::memory_order_acquire),
      (unsigned long long)p->written.load(std::memory_order_acquire),
      p->writtenSeconds.load(std::memory_order_acquire),
      (unsigned long long)p->released.load(std::memory_order_relaxed),
      (unsigned long long)p->blocks.load(std::memory_order_relaxed),
      (unsigned long long)p->continuityGaps.load(std::memory_order_relaxed),
      lookahead,
      (unsigned long long)p->silence.load(std::memory_order_relaxed),
      (unsigned long long)p->overflow.load(std::memory_order_relaxed),
      (unsigned long long)p->highWater.load(std::memory_order_relaxed),
      (unsigned long long)p->recoveries.load(std::memory_order_relaxed),
      p->reportedClockPpm.load(std::memory_order_relaxed),
      p->reportedClockPhaseMs.load(std::memory_order_relaxed),
      (unsigned long long)p->reportedClockResets.load(std::memory_order_relaxed),
      (unsigned long long)p->unityBypassFrames.load(std::memory_order_relaxed),
      (unsigned long long)p->sincResampledFrames.load(std::memory_order_relaxed),
      p->phase.load(std::memory_order_relaxed),
      p->stallPhase.load(std::memory_order_relaxed),
      (long)p->error.load(std::memory_order_acquire),
      spatialConflictStateName(spatial.state),
      spatial.conflict ? "true" : "false",
      spatial.winrt_ok ? "true" : "false",
      spatial.win32_ok ? "true" : "false",
      spatial.max_dynamic_objects,
      (unsigned long long)spatial.generation,
      (long)spatial.winrt_hr,
      (long)spatial.win32_hr);
}

extern "C" NSP_WASAPI_EXPORT void nsp_wasapi_close(void* context) {
  delete static_cast<WasapiPool*>(context);
}

extern "C" NSP_WASAPI_EXPORT UINT32 nsp_wasapi_abi_version() {
  return 1;
}

extern "C" NSP_WASAPI_EXPORT HRESULT nsp_wasapi_error(void* context) {
  return context ? static_cast<WasapiPool*>(context)->error.load(std::memory_order_acquire) : E_POINTER;
}

extern "C" NSP_WASAPI_EXPORT int nsp_wasapi_drain(void* context, UINT32 timeout) {
  if (!context || !timeout) return -1;
  auto* p = static_cast<WasapiPool*>(context);
  const auto generation = p->resetRequested.load(std::memory_order_acquire);
  const uint64_t targetInputFrames = p->received.load(std::memory_order_acquire);
  p->draining.store(true, std::memory_order_release);
  SetEvent(p->inputReadyEvent);
  SetEvent(p->renderReadyEvent);

  const auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(timeout);
  while (true) {
    if (p->isFaulted() || (p->rateAware &&
        (p->state.load(std::memory_order_acquire) != static_cast<UINT32>(PoolState::running) ||
         p->resetRequested.load(std::memory_order_acquire) != generation))) {
      p->clearDraining();
      return -3;
    }
    const bool allResampled =
        p->inputRing.available() == 0 &&
        p->resampledUpToInputFrames.load(std::memory_order_acquire) >= targetInputFrames;
    const auto& played = p->rateAware ? p->drainedRenderReadPos : p->committedRenderReadPos;
    const bool allRendered = played.load(std::memory_order_acquire) >= p->renderRing.writePos.load(std::memory_order_acquire);
    if (allResampled && allRendered) break;

    const auto now = std::chrono::steady_clock::now();
    if (now >= deadline) {
      p->clearDraining();
      return -2;
    }
    const auto remMs = std::chrono::duration_cast<std::chrono::milliseconds>(deadline - now).count();
    const DWORD waitMs = static_cast<DWORD>(std::clamp<long long>(remMs, 1, 10));
    SetEvent(p->inputReadyEvent);
    SetEvent(p->renderReadyEvent);
    HANDLE waits[]{p->stop, p->drainEvent};
    WaitForMultipleObjects(2, waits, FALSE, waitMs);
  }

  const bool failed = p->isFaulted();
  // v3 keeps planned silence active until the next publish. Its render
  // thread has already observed actual queue progress within the timeout.
  if (p->rateAware) return failed || p->resetRequested.load(std::memory_order_acquire) != generation ? -3 : 0;
  p->clearDraining();
  if (!failed && p->exclusive) {
    const UINT32 cap = p->deviceFrames.load(std::memory_order_relaxed);
    const UINT32 rate = p->endpointSampleRate.load(std::memory_order_relaxed);
    if (cap > 0 && rate > 0) {
      Sleep((DWORD)ceil(cap * 2000.0 / rate));
    }
  }
  return failed ? -3 : 0;
}

#ifdef NSP_WASAPI_MOCK_TEST
namespace wasapi_pool_test {

size_t renderRingCapacity() noexcept {
  return kRenderRingFrames;
}

void* createRenderRing() {
  return new RenderPcmRing();
}

void destroyRenderRing(void* ring) {
  delete static_cast<RenderPcmRing*>(ring);
}

size_t renderRingPushBatch(void* ring, const float* stereoPcm, const double* srcPositions, size_t count) noexcept {
  return static_cast<RenderPcmRing*>(ring)->pushBatch(stereoPcm, srcPositions, count);
}

size_t renderRingPopBatch(void* ring, float* stereoPcm, size_t maxFrames, double& lastSrcPos) noexcept {
  return static_cast<RenderPcmRing*>(ring)->popBatch(stereoPcm, maxFrames, lastSrcPos);
}

uint64_t renderRingAvailable(const void* ring) noexcept {
  return static_cast<const RenderPcmRing*>(ring)->available();
}

uint64_t renderRingFreeSpace(const void* ring) noexcept {
  return static_cast<const RenderPcmRing*>(ring)->freeSpace();
}

void renderRingClearConsumer(void* ring) noexcept {
  static_cast<RenderPcmRing*>(ring)->clearConsumer();
}

void convertStereoPcmForTest(BYTE* bytes,
                             const float* scratch,
                             UINT32 frames,
                             UINT32 at,
                             bool isFloat,
                             UINT32 bits,
                             UINT32 validBits,
                             std::uint64_t ditherState[2]) noexcept {
  std::array<std::uint64_t, 2> state{ditherState[0], ditherState[1]};
  convertStereoPcm(bytes, scratch, frames, at, isFloat, bits, validBits, state);
  ditherState[0] = state[0];
  ditherState[1] = state[1];
}

}  // namespace wasapi_pool_test
#endif
