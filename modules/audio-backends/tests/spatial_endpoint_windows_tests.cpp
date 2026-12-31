// SPDX-License-Identifier: Apache-2.0
// The real monitor binds only to the two fake device APIs below.
#ifndef NSP_SPATIAL_ENDPOINT_TEST
#error Build this test together with spatial_endpoint_windows.cpp using NSP_SPATIAL_ENDPOINT_TEST
#endif
#include "spatial_endpoint_windows.h"
#include "spatial_endpoint_windows_abi.h"

#include <winstring.h>
#include <wrl/client.h>

#include <atomic>
#include <cstdio>
#include <cstdlib>
#include <mutex>
#include <string_view>

namespace {
using namespace spatial::endpoint_abi;
using Microsoft::WRL::ComPtr;
using spatial::SpatialEndpointMonitor;

constexpr wchar_t kId[] = L"{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}";
constexpr wchar_t kPath[] =
    L"\\\\?\\SWD#MMDEVAPI#{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}"
    L"#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
constexpr wchar_t kSonic[] = L"{B53D940C-B846-4831-9F76-D102B9B725A0}";
constexpr wchar_t kAtmos[] = L"1459ac38-3875-49bf-bb59-0fe80f4d395d";
constexpr wchar_t kDts[] = L"{4444ACB0-8DC0-4C2C-A0D8-2C76DB470F86}";
constexpr wchar_t kAtmosSpeakers[] = L"{4C81E564-C8EF-4AD9-9F2C-9EF995533790}";
constexpr wchar_t kAtmosHome[] = L"{A289735D-FA3E-4E35-9D7D-B6F896ACB2E7}";
constexpr wchar_t kDtsUltra[] = L"{ADAFD3C6-AC4C-404A-836A-9615E9060564}";
constexpr wchar_t kDtsHome[] = L"{10201B4A-3322-4967-BF40-2CAA9BAFCA44}";

void expect(bool ok, const char* message) {
  if (ok) return;
  std::fprintf(stderr, "FAILED: %s\n", message);
  std::abort();
}

std::wstring_view view(HSTRING value) {
  UINT32 len = 0;
  const auto* raw = WindowsGetStringRawBuffer(value, &len);
  return {raw, len};
}

struct Endpoint {
  std::mutex lock;
  ComPtr<ConfigurationChanged> handler;
  std::atomic<const wchar_t*> format{kSonic};
  std::atomic<int> count{16};
  std::atomic<bool> wrongId{false};
  std::atomic<bool> noEvents{false};
  std::atomic<unsigned> reads{0}, adds{0}, removes{0};
  std::atomic<unsigned> objectReads{0};
  std::atomic<bool> blockReads{false}, releaseReads{false}, notifyOnAdd{false};
  std::atomic<bool> notifyOnObjectCount{false};
  std::atomic<bool> blockObjectCount{false}, releaseObjectCount{false}, inObjectCount{false};

  ComPtr<ConfigurationChanged> capture() {
    std::lock_guard hold(lock);
    return handler;
  }
  void change(const wchar_t* value, int objects) {
    auto signal = capture();
    expect(signal.Get() != nullptr, "no event subscriber");
    count = objects;
    format = value;
    expect(signal->Invoke(nullptr, nullptr) == S_OK, "event failed");
  }
} source;

template <typename Interface, typename Self>
struct Stub : Interface {
  std::atomic<ULONG> refs{1};
  HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void**) override { return E_NOINTERFACE; }
  ULONG STDMETHODCALLTYPE AddRef() override { return ++refs; }
  ULONG STDMETHODCALLTYPE Release() override {
    const auto left = --refs;
    if (!left) delete static_cast<Self*>(this);
    return left;
  }
  HRESULT STDMETHODCALLTYPE GetIids(ULONG*, IID**) override { return E_NOTIMPL; }
  HRESULT STDMETHODCALLTYPE GetRuntimeClassName(HSTRING*) override { return E_NOTIMPL; }
  HRESULT STDMETHODCALLTYPE GetTrustLevel(TrustLevel*) override { return E_NOTIMPL; }
};

struct FakeConfig final : Stub<DeviceConfiguration, FakeConfig> {
  HRESULT STDMETHODCALLTYPE get_DeviceId(HSTRING* id) override {
    const wchar_t* path = source.wrongId ? L"other" : kPath;
    return WindowsCreateString(path, static_cast<UINT32>(std::wcslen(path)), id);
  }
  HRESULT STDMETHODCALLTYPE get_IsSpatialAudioSupported(boolean*) override { std::abort(); }
  HRESULT STDMETHODCALLTYPE IsSpatialAudioFormatSupported(HSTRING, boolean*) override { std::abort(); }
  HRESULT STDMETHODCALLTYPE get_DefaultSpatialAudioFormat(HSTRING*) override { std::abort(); }
  HRESULT STDMETHODCALLTYPE UnusedSetDefault(HSTRING, IInspectable**) override { std::abort(); }
  HRESULT STDMETHODCALLTYPE get_ActiveSpatialAudioFormat(HSTRING* format) override {
    ++source.reads;
    if (source.blockReads) {
      while (!source.releaseReads) Sleep(1);
    }
    const auto* value = source.format.load();
    if (!value) return E_FAIL;
    return WindowsCreateString(value, static_cast<UINT32>(std::wcslen(value)), format);
  }
  HRESULT STDMETHODCALLTYPE add_ConfigurationChanged(ConfigurationChanged* callback,
                                                      EventRegistrationToken* token) override {
    if (source.noEvents) return E_NOTIMPL;
    std::lock_guard hold(source.lock);
    expect(!source.handler.Get(), "duplicate subscription");
    expect(callback->QueryInterface(kChanged, reinterpret_cast<void**>(source.handler.GetAddressOf())) == S_OK,
           "handler rejected the WinRT delegate IID");
    token->value = 42;
    ++source.adds;
    if (source.notifyOnAdd) callback->Invoke(nullptr, nullptr);
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE remove_ConfigurationChanged(EventRegistrationToken token) override {
    std::lock_guard hold(source.lock);
    expect(token.value == 42 && source.handler.Get(), "incorrect event token");
    source.handler.Reset();
    ++source.removes;
    return S_OK;
  }
};

struct FakeFactory final : Stub<ConfigurationStatics, FakeFactory> {
  HRESULT STDMETHODCALLTYPE GetForDeviceId(HSTRING id, DeviceConfiguration** out) override {
    expect(view(id) == kPath, "WinRT lookup did not target the selected render interface");
    *out = new FakeConfig;
    return S_OK;
  }
};

void await(const SpatialEndpointMonitor& monitor, UINT32 format, int count, bool conflict,
           bool exclusive = false, bool mismatch = false, DWORD timeoutMs = 1500) {
  const auto deadline = GetTickCount64() + timeoutMs;
  do {
    const auto s = monitor.status();
    if (s.size == 32 && s.version == 1 && s.format == format && s.countValid == (count >= 0) &&
        s.maxDynamicObjects == (count < 0 ? 0u : static_cast<UINT32>(count)) &&
        s.doubleSpatialization == conflict && s.exclusive == exclusive &&
        s.countMismatch == mismatch) return;
    Sleep(1);
  } while (GetTickCount64() < deadline);
  const auto actual = monitor.status();
  std::fprintf(stderr, "expected f=%u c=%d x=%d m=%d actual f=%u c=%u v=%u x=%u m=%u\n",
               format, count, conflict, mismatch, actual.format, actual.maxDynamicObjects,
               actual.countValid, actual.exclusive, actual.countMismatch);
  expect(false, "no matching endpoint snapshot");
}
}  // namespace

namespace spatial::endpoint_abi {
HRESULT WINAPI testFactory(HSTRING classId, REFIID id, void** factory) {
  expect(view(classId) == L"Windows.Media.Audio.SpatialAudioDeviceConfiguration" &&
             id == kConfigStatics, "wrong WinRT class or factory");
  *factory = static_cast<ConfigurationStatics*>(new FakeFactory);
  return S_OK;
}
std::optional<UINT32> testObjectCount(const std::wstring& endpoint) {
  expect(endpoint == kId, "Win32 lookup did not receive raw endpoint ID");
  ++source.objectReads;
  const auto count = source.count.load();
  if (source.blockObjectCount) {
    source.inObjectCount = true;
    while (!source.releaseObjectCount) Sleep(1);
    source.inObjectCount = false;
  }
  if (source.notifyOnObjectCount) {
    if (auto signal = source.capture(); signal.Get()) {
      expect(signal->Invoke(nullptr, nullptr) == S_OK, "self-triggered event failed");
    }
  }
  if (count < 0) return std::nullopt;
  return static_cast<UINT32>(count);
}
}  // namespace spatial::endpoint_abi

int main() {
  ComPtr<ConfigurationChanged> late;
  {
    SpatialEndpointMonitor shared(kId, false);
    await(shared, 2, 16, true);
    const auto objectReads = source.objectReads.load();
    const auto readsBeforeIdle = source.reads.load();
    expect(objectReads == 1, "initial read should query object count once");
    Sleep(2200);
    expect(source.objectReads == objectReads,
           "unchanged format reactivated the spatial client on timer refresh");
    expect(source.reads == readsBeforeIdle,
           "subscribed monitor polled WinRT format on a timer while idle");
    // A spurious ConfigurationChanged with an unchanged format must reuse the cached count.
    source.change(kSonic, 16);
    const auto unchangedDeadline = GetTickCount64() + 1000;
    while (source.reads.load() == readsBeforeIdle && GetTickCount64() < unchangedDeadline) Sleep(1);
    expect(source.reads.load() == readsBeforeIdle + 1,
           "unchanged ConfigurationChanged did not perform a WinRT format check");
    expect(source.objectReads == objectReads,
           "unchanged ConfigurationChanged reactivated the spatial client");
    source.change(kAtmos, 0);
    await(shared, 3, 0, true, false, true);
    expect(source.objectReads == objectReads + 1,
           "actual format change did not query object count exactly once");
    source.change(kDts, -1);
    await(shared, 4, -1, true);
    source.change(kAtmosSpeakers, 16);
    await(shared, 6, 16, true);
    source.change(kAtmosHome, 0);
    await(shared, 7, 0, true, false, true);
    source.change(kDtsUltra, -1);
    await(shared, 8, -1, true);
    source.change(kDtsHome, 24);
    await(shared, 9, 24, true);
    source.change(L"", 0);
    await(shared, 1, 0, false);
    source.change(L"unrecognized", 8);
    await(shared, 0, 8, false);
    late = source.capture();
    source.change(nullptr, 16);
    await(shared, 0, 16, false);
    expect(source.adds == 1 && source.removes == 1, "failed read kept stale subscription");
  }
  source.format = kSonic;
  {
    SpatialEndpointMonitor exclusive(kId, true);
    // Exclusive output bypasses Windows spatial activation completely. It
    // reports an unavailable endpoint and must not subscribe to callbacks.
    await(exclusive, 5, -1, false, true);
    expect(source.adds == 1 && source.removes == 1,
           "exclusive monitor activated the spatial client");
    expect(late.Get() && late->Invoke(nullptr, nullptr) == S_OK, "stale delivery unsafe");
    late.Reset();
  }
  expect(source.adds == 1 && source.removes == 1, "teardown leaked event handler");
  source.count = 24;
  source.wrongId = true;
  const auto reads = source.reads.load();
  {
    SpatialEndpointMonitor wrong(kId, false);
    await(wrong, 0, 24, false);
    expect(source.reads == reads && source.adds == 1, "wrong device format consumed");
  }
  source.wrongId = false;
  source.noEvents = true;
  source.format = kDts;
  source.count = 24;
  {
    SpatialEndpointMonitor polled(kId, false);
    await(polled, 4, 24, true);
    source.count = 0;
    source.format = L"";
    await(polled, 1, 0, false, false, false, 5000);
  }
  source.noEvents = false;
  source.format = kSonic;
  source.count = 24;
  source.notifyOnAdd = true;
  source.releaseReads = false;
  {
    SpatialEndpointMonitor debounced(kId, false);
    await(debounced, 2, 24, true);
    const auto objectReads = source.objectReads.load();
    Sleep(120);
    expect(source.objectReads == objectReads,
           "self-triggered ConfigurationChanged was not debounced");
  }
  source.notifyOnAdd = false;
  source.format = kSonic;
  source.count = 24;
  source.notifyOnObjectCount = true;
  {
    SpatialEndpointMonitor selfTriggering(kId, false);
    await(selfTriggering, 2, 24, true);
    const auto objectReads = source.objectReads.load();
    const auto readsAfterInit = source.reads.load();
    Sleep(250);
    expect(source.objectReads == objectReads,
           "self-triggering testObjectCount re-entered in a loop on startup");
    expect(source.reads <= readsAfterInit + 1,
           "self-triggering testObjectCount caused repeated WinRT reads on startup");
    source.change(kAtmos, 12);
    await(selfTriggering, 3, 12, true);
    expect(source.objectReads == objectReads + 1,
           "format change did not query object count exactly once on self-triggering device");
    const auto readsAfterChange = source.reads.load();
    Sleep(250);
    expect(source.objectReads == objectReads + 1,
           "self-triggering testObjectCount re-entered in a loop after format change");
    expect(source.reads <= readsAfterChange + 1,
           "self-triggering testObjectCount caused repeated WinRT reads after format change");
  }
  source.notifyOnObjectCount = false;
  // A real ConfigurationChanged arriving while objectCount() is executing must not be lost.
  source.format = kSonic;
  source.count = 16;
  source.blockObjectCount = true;
  source.releaseObjectCount = false;
  source.inObjectCount = false;
  {
    SpatialEndpointMonitor raced(kId, false);
    const auto blockDeadline = GetTickCount64() + 1500;
    while (!source.inObjectCount.load() && GetTickCount64() < blockDeadline) Sleep(1);
    expect(source.inObjectCount.load(), "testObjectCount was not entered while blocked");
    source.change(kAtmos, 12);
    source.blockObjectCount = false;
    source.releaseObjectCount = true;
    await(raced, 3, 12, true);
  }
  source.blockObjectCount = false;
  source.releaseObjectCount = false;
  source.inObjectCount = false;
  // A failed objectCount() query must retry on a subsequent same-format ConfigurationChanged.
  source.format = kSonic;
  source.count = -1;
  {
    SpatialEndpointMonitor recover(kId, false);
    await(recover, 2, -1, true);
    const auto objectReadsAfterFail = source.objectReads.load();
    source.change(kSonic, 16);
    await(recover, 2, 16, true);
    expect(source.objectReads.load() == objectReadsAfterFail + 1,
           "same-format event after objectCount failure did not retry once");
    const auto readsAfterRecover = source.reads.load();
    source.change(kSonic, 16);
    const auto stableDeadline = GetTickCount64() + 1000;
    while (source.reads.load() == readsAfterRecover && GetTickCount64() < stableDeadline) Sleep(1);
    expect(source.reads.load() == readsAfterRecover + 1,
           "same-format event after recovery did not perform a WinRT format check");
    expect(source.objectReads.load() == objectReadsAfterFail + 1,
           "same-format event after recovery unexpectedly re-queried cached object count");
  }
  // A failed objectCount() query on a subscribed endpoint must retry on a bounded
  // timeout without ConfigurationChanged and return to idle once a count is cached.
  source.format = kSonic;
  source.count = -1;
  {
    SpatialEndpointMonitor timeoutRecover(kId, false);
    await(timeoutRecover, 2, -1, true);
    expect(source.capture().Get() != nullptr,
           "timeout recovery monitor did not subscribe to ConfigurationChanged");
    const auto objectReadsAfterFail = source.objectReads.load();
    source.count = 16;
    await(timeoutRecover, 2, 16, true, false, false, 5000);
    expect(source.objectReads.load() == objectReadsAfterFail + 1,
           "timeout recovery did not retry objectCount exactly once");
    const auto objectReadsAfterRecover = source.objectReads.load();
    const auto readsAfterRecover = source.reads.load();
    Sleep(2200);
    expect(source.objectReads.load() == objectReadsAfterRecover,
           "monitor kept re-querying objectCount after timeout recovery");
    expect(source.reads.load() == readsAfterRecover,
           "subscribed monitor kept polling WinRT format after timeout recovery");
  }
  source.blockReads = true;
  source.releaseReads = false;
  const auto teardownStart = GetTickCount64();
  const auto readsBeforeBlocked = source.reads.load();
  {
    SpatialEndpointMonitor blocked(kId, false);
    const auto deadline = GetTickCount64() + 1000;
    while (source.reads.load() == readsBeforeBlocked && GetTickCount64() < deadline) Sleep(1);
  }
  const auto teardownMs = GetTickCount64() - teardownStart;
  expect(teardownMs < 900, "spatial monitor teardown blocked the host thread");
  source.releaseReads = true;
  const auto releaseDeadline = GetTickCount64() + 2000;
  while (source.removes.load() < source.adds.load() && GetTickCount64() < releaseDeadline)
    Sleep(1);
  source.blockReads = false;
  std::puts("PASS: selected endpoint, event refresh, revocation, stale delivery, polling fallback");
}
