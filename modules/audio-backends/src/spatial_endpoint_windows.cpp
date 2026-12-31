// SPDX-License-Identifier: Apache-2.0
#include "spatial_endpoint_windows.h"
#include "spatial_endpoint_guard.h"
#include "spatial_endpoint_windows_abi.h"

#include <mmdeviceapi.h>
#include <spatialaudioclient.h>
#include <wrl/client.h>
#include <wrl/wrappers/corewrappers.h>

#include <algorithm>
#include <atomic>
#include <utility>

namespace spatial {
namespace {
using Microsoft::WRL::ComPtr;
using Microsoft::WRL::Wrappers::HString;

using namespace endpoint_abi;

// This callback owns only its private event. A late invocation cannot refer
// to the WASAPI pool, its worker, or a newly opened output endpoint.
class ChangeSignal final : public ConfigurationChanged {
 public:
  const HANDLE event = CreateEventW(nullptr, FALSE, FALSE, nullptr);

  HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void** out) noexcept override {
    if (!out) return E_POINTER;
    *out = nullptr;
    if (id != IID_IUnknown && id != kChanged && id != __uuidof(IAgileObject)) return E_NOINTERFACE;
    *out = static_cast<ConfigurationChanged*>(this);
    AddRef();
    return S_OK;
  }
  ULONG STDMETHODCALLTYPE AddRef() noexcept override {
    return refs_.fetch_add(1, std::memory_order_relaxed) + 1;
  }
  ULONG STDMETHODCALLTYPE Release() noexcept override {
    const ULONG remaining = refs_.fetch_sub(1, std::memory_order_acq_rel) - 1;
    if (!remaining) delete this;
    return remaining;
  }
  HRESULT STDMETHODCALLTYPE Invoke(DeviceConfiguration*, IInspectable*) noexcept override {
    SetEvent(event);
    return S_OK;
  }

 private:
  ~ChangeSignal() { if (event) CloseHandle(event); }
  std::atomic<ULONG> refs_{1};
};

std::wstring renderInterface(const std::wstring& endpoint) {
  // The render interface path (WinRT) and raw MMDevice ID (Win32) differ.
  return L"\\\\?\\SWD#MMDEVAPI#" + endpoint + L"#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
}

bool sameId(const HString& value, const std::wstring& expected) noexcept {
  UINT32 len = 0;
  const auto* id = value.GetRawBuffer(&len);
  if (!id || !len || len != expected.size() || len > INT_MAX) return false;
  return CompareStringOrdinal(id, static_cast<int>(len), expected.data(), static_cast<int>(len), TRUE) == CSTR_EQUAL;
}

ComPtr<DeviceConfiguration> openConfiguration(const std::wstring& endpoint) {
  ComPtr<ConfigurationStatics> factory;
  ComPtr<DeviceConfiguration> config;
  HString type, id, selected;
  const auto path = renderInterface(endpoint);
#ifdef NSP_SPATIAL_ENDPOINT_TEST
  constexpr auto activate = testFactory;
#else
  constexpr auto activate = RoGetActivationFactory;
#endif
  if (path.size() > UINT32_MAX ||
      FAILED(type.Set(L"Windows.Media.Audio.SpatialAudioDeviceConfiguration")) ||
      FAILED(activate(type.Get(), kConfigStatics, reinterpret_cast<void**>(factory.GetAddressOf()))) ||
      !factory.Get() ||
      FAILED(id.Set(path.data(), static_cast<UINT32>(path.size()))) ||
      FAILED(factory->GetForDeviceId(id.Get(), config.GetAddressOf())) || !config.Get() ||
      FAILED(config->get_DeviceId(selected.GetAddressOf())) ||
      (!sameId(selected, path) && !sameId(selected, endpoint))) {
    return {};
  }
  return config;
}

class WindowsProvider final : public SpatialEndpointProvider {
 public:
  explicit WindowsProvider(const std::wstring& endpoint) : endpoint_(endpoint) {
    signal_.Attach(new ChangeSignal);
  }
  ~WindowsProvider() override {
    disconnect();
    // Only a late COM delivery can outlive the worker's module reference.
    // Keep the callback code mapped in that case until process exit.
    if (signal_.Reset() != 0) {
      HMODULE module = nullptr;
      GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                         reinterpret_cast<LPCWSTR>(&kChanged), &module);
    }
  }
  HANDLE event() const noexcept { return signal_->event; }
  bool subscribed() const noexcept { return subscribed_; }
  bool hasObjectCount() const noexcept { return lastObjectCount_.has_value(); }
  std::uint64_t formatGeneration() const noexcept { return formatGeneration_; }
  bool read(std::wstring_view endpoint, SpatialEndpointReading& out) const override {
    if (endpoint != endpoint_ || endpoint.empty()) return false;
    if (!config_.Get()) config_ = openConfiguration(endpoint_);
    if (config_.Get()) {
      if (!subscribed_ && event()) {
        subscribed_ = SUCCEEDED(config_->add_ConfigurationChanged(signal_.Get(), &token_));
      }
      HString active;
      if (SUCCEEDED(config_->get_ActiveSpatialAudioFormat(active.GetAddressOf()))) {
        UINT32 len = 0;
        const auto* text = active.GetRawBuffer(&len);
        if (!len) out.activeSpatialAudioFormat.emplace();
        else if (text) out.activeSpatialAudioFormat.emplace(text, len);
      } else {
        disconnect();
      }
    }
    // Activating ISpatialAudioClient can itself raise ConfigurationChanged.
    // Do not reset event() here: a real ConfigurationChanged arriving during
    // objectCount() must wake the monitor, while a self-triggered event with an
    // unchanged format and cached count will perform one lightweight format
    // check without re-activating ISpatialAudioClient. Retry objectCount() when
    // no count is cached yet (including after a prior failure). A missing WinRT
    // format (fallback) is distinct from a successful empty format (spatial
    // audio off).
    const bool formatChanged = !observed_ || lastFormat_ != out.activeSpatialAudioFormat;
    if (formatChanged || !lastObjectCount_ || !subscribed_) {
      lastObjectCount_ = objectCount();
      lastFormat_ = out.activeSpatialAudioFormat;
      observed_ = true;
      if (formatChanged) ++formatGeneration_;
    }
    out.maxDynamicObjectCount = lastObjectCount_;
    return out.activeSpatialAudioFormat || out.maxDynamicObjectCount;
  }

 private:
  std::optional<UINT32> objectCount() const {
#ifdef NSP_SPATIAL_ENDPOINT_TEST
    return testObjectCount(endpoint_);
#else
    if (!enumerator_.Get() &&
        (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
                                 IID_PPV_ARGS(enumerator_.GetAddressOf()))) ||
         !enumerator_.Get())) {
      resetDevice();
      return std::nullopt;
    }
    if (!device_.Get() &&
        (FAILED(enumerator_->GetDevice(endpoint_.c_str(), device_.GetAddressOf())) ||
         !device_.Get())) {
      resetDevice();
      return std::nullopt;
    }
    ComPtr<ISpatialAudioClient> client;
    UINT32 count = 0;
    if (FAILED(device_->Activate(__uuidof(ISpatialAudioClient), CLSCTX_ALL, nullptr,
                                 reinterpret_cast<void**>(client.GetAddressOf()))) ||
        !client.Get() || FAILED(client->GetMaxDynamicObjectCount(&count))) {
      resetDevice();
      return std::nullopt;
    }
    return count;
#endif
  }
  void resetDevice() const noexcept {
    device_.Reset();
    enumerator_.Reset();
  }
  void disconnect() const noexcept {
    if (subscribed_) config_->remove_ConfigurationChanged(token_);
    subscribed_ = false;
    config_.Reset();
    resetDevice();
  }
  const std::wstring& endpoint_;
  ComPtr<ChangeSignal> signal_;
  mutable ComPtr<DeviceConfiguration> config_;
  mutable ComPtr<IMMDeviceEnumerator> enumerator_;
  mutable ComPtr<IMMDevice> device_;
  mutable EventRegistrationToken token_{};
  mutable bool subscribed_ = false;
  mutable bool observed_ = false;
  mutable std::uint64_t formatGeneration_ = 0;
  mutable std::optional<std::wstring> lastFormat_;
  mutable std::optional<UINT32> lastObjectCount_;
};

struct Observation {
  std::uint32_t count = 0;
  std::uint8_t format = 5;
  std::uint8_t valid = 0;
  std::uint8_t mismatch = 0;
  std::uint8_t conflict = 0;
};
static_assert(std::atomic<Observation>::is_always_lock_free);

Observation observe(const SpatialEndpointStatus& status) noexcept {
  Observation result;
  result.format = static_cast<std::uint8_t>(status.state);
  result.count = status.maxDynamicObjectCount.value_or(0);
  result.valid = status.maxDynamicObjectCount.has_value();
  result.mismatch = status.countMismatch;
  result.conflict = status.doubleSpatialization;
  return result;
}
struct MonitorState {
  const HANDLE stop = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  std::atomic<Observation> latest{};
  ~MonitorState() {
    if (stop) CloseHandle(stop);
  }

  void run(const std::wstring& endpoint) noexcept {
    if (WaitForSingleObject(stop, 0) != WAIT_TIMEOUT || FAILED(RoInitialize(RO_INIT_MULTITHREADED)))
      return;
    try {
      WindowsProvider provider(endpoint);
      SpatialEndpointGuard guard;
      guard.setOutputPolicy(true, false, false);
      const auto generation = guard.select(endpoint);
      const HANDLE events[] = {stop, provider.event()};
      constexpr DWORD kBaseCoalesceMs = 75;
      constexpr DWORD kMaxBackoffMs = 1000;
      constexpr DWORD kBaseRetryMs = 2000;
      constexpr DWORD kMaxRetryMs = 5000;
      DWORD coalesceMs = kBaseCoalesceMs;
      DWORD retryMs = kBaseRetryMs;
      std::uint64_t lastFormatGen = 0;
      for (;;) {
        guard.refresh(provider, generation);
        latest.store(observe(guard.status()), std::memory_order_release);
        const auto currentFormatGen = provider.formatGeneration();
        if (currentFormatGen != lastFormatGen) {
          lastFormatGen = currentFormatGen;
          coalesceMs = kBaseCoalesceMs;
          retryMs = kBaseRetryMs;
        }
        const bool hasCount = provider.hasObjectCount();
        if (hasCount) retryMs = kBaseRetryMs;
        const DWORD timeout =
            (events[1] && provider.subscribed() && hasCount) ? INFINITE : retryMs;
        const DWORD result = WaitForMultipleObjects(events[1] ? 2 : 1, events, FALSE, timeout);
        if (result == WAIT_TIMEOUT) {
          if (!hasCount) retryMs = (std::min)(retryMs * 2, kMaxRetryMs);
          continue;
        }
        if (result == WAIT_FAILED)
          latest.store({}, std::memory_order_release);
        if (result != WAIT_OBJECT_0 + 1) break;
        // Merge a burst into one read of the newest format, and back off
        // across consecutive wakes that observe no format change.
        if (WaitForSingleObject(stop, coalesceMs) != WAIT_TIMEOUT) break;
        ResetEvent(events[1]);
        coalesceMs = (std::min)(coalesceMs * 2, kMaxBackoffMs);
      }
    } catch (...) {
      latest.store({}, std::memory_order_release);
    }
    RoUninitialize();
  }
};

struct MonitorWorker {
  std::shared_ptr<MonitorState> state;
  std::wstring endpoint;
  HMODULE module = nullptr;

  MonitorWorker(std::shared_ptr<MonitorState> monitorState, std::wstring monitorEndpoint)
      : state(std::move(monitorState)), endpoint(std::move(monitorEndpoint)) {}

  static DWORD WINAPI start(void* context) noexcept {
    auto* worker = static_cast<MonitorWorker*>(context);
    const HMODULE module = worker->module;
    worker->state->run(worker->endpoint);
    delete worker;
    // The host may already have unloaded its handle. Release the worker's
    // reference only after C++ cleanup and without returning through the DLL.
    FreeLibraryAndExitThread(module, 0);
  }
};
}  // namespace

struct SpatialEndpointMonitor::Impl {
  const std::shared_ptr<MonitorState> state = std::make_shared<MonitorState>();
  HANDLE worker = nullptr;

  explicit Impl(const std::wstring& endpoint) {
    if (!state->stop) return;
    auto context = std::make_unique<MonitorWorker>(state, endpoint);
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                            reinterpret_cast<LPCWSTR>(&kChanged), &context->module))
      return;
    auto* job = context.release();
    worker = CreateThread(nullptr, 0, MonitorWorker::start, job, 0, nullptr);
    if (!worker) {
      FreeLibrary(job->module);
      delete job;
    }
  }
  ~Impl() {
    if (!worker) return;
    SetEvent(state->stop);
    // An Audiosrv call may stall. The worker owns its endpoint, stop event,
    // snapshot and module reference until it can release them independently.
    WaitForSingleObject(worker, 50);
    CloseHandle(worker);
  }
};

SpatialEndpointMonitor::SpatialEndpointMonitor(const std::wstring& endpoint, bool exclusive) {
  // A spatial client can interfere with an exclusive stream. Skip even the
  // observer thread in that mode, including all WinRT and object-count probes.
  if (!exclusive) impl_ = std::make_unique<Impl>(endpoint);
}
SpatialEndpointMonitor::~SpatialEndpointMonitor() = default;

NspWasapiSpatialStatus SpatialEndpointMonitor::status() const noexcept {
  if (!impl_) {
    return {sizeof(NspWasapiSpatialStatus), 1, 5, 0, 0, 0, 0, 1};
  }
  const auto current = impl_->state->latest.load(std::memory_order_acquire);
  return {sizeof(NspWasapiSpatialStatus), 1, current.format, current.count, current.valid,
          current.mismatch, current.conflict, 0};
}
}  // namespace spatial
