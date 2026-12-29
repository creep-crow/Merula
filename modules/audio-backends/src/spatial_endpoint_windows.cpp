// SPDX-License-Identifier: Apache-2.0
#include "spatial_endpoint_windows.h"
#include "spatial_endpoint_guard.h"
#include "spatial_endpoint_windows_abi.h"

#include <mmdeviceapi.h>
#include <spatialaudioclient.h>
#include <wrl/client.h>
#include <wrl/wrappers/corewrappers.h>

#include <atomic>
#include <thread>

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

std::optional<UINT32> objectCount(const std::wstring& endpoint) {
#ifdef NSP_SPATIAL_ENDPOINT_TEST
  return testObjectCount(endpoint);
#else
  ComPtr<IMMDeviceEnumerator> enumerator;
  ComPtr<IMMDevice> device;
  ComPtr<ISpatialAudioClient> client;
  UINT32 count = 0;
  if (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
                              IID_PPV_ARGS(enumerator.GetAddressOf()))) || !enumerator.Get() ||
      FAILED(enumerator->GetDevice(endpoint.c_str(), device.GetAddressOf())) || !device.Get() ||
      FAILED(device->Activate(__uuidof(ISpatialAudioClient), CLSCTX_ALL, nullptr,
                              reinterpret_cast<void**>(client.GetAddressOf()))) || !client.Get() ||
      FAILED(client->GetMaxDynamicObjectCount(&count))) return std::nullopt;
  return count;
#endif
}

class WindowsProvider final : public SpatialEndpointProvider {
 public:
  explicit WindowsProvider(const std::wstring& endpoint) : endpoint_(endpoint) {
    signal_.Attach(new ChangeSignal);
  }
  ~WindowsProvider() override {
    disconnect();
    // A delayed delivery can retain a COM reference after the host closes
    // the DLL. Only in that case keep the callback code mapped. The event
    // itself is freed by the final Release.
    if (signal_.Reset() != 0) {
      HMODULE module = nullptr;
      GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                         reinterpret_cast<LPCWSTR>(&kChanged), &module);
    }
  }
  HANDLE event() const noexcept { return signal_->event; }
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
    out.maxDynamicObjectCount = objectCount(endpoint_);
    return out.activeSpatialAudioFormat || out.maxDynamicObjectCount;
  }

 private:
  void disconnect() const noexcept {
    if (subscribed_) config_->remove_ConfigurationChanged(token_);
    subscribed_ = false;
    config_.Reset();
  }
  const std::wstring& endpoint_;
  ComPtr<ChangeSignal> signal_;
  mutable ComPtr<DeviceConfiguration> config_;
  mutable EventRegistrationToken token_{};
  mutable bool subscribed_ = false;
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
}  // namespace

struct SpatialEndpointMonitor::Impl {
  const bool exclusive;
  const HANDLE stop = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  std::atomic<Observation> latest{};
  std::thread worker;

  explicit Impl(bool mode) : exclusive(mode) {}
  ~Impl() {
    if (stop) SetEvent(stop);
    if (worker.joinable()) worker.join();
    if (stop) CloseHandle(stop);
  }

  void run(const std::wstring& endpoint) noexcept {
    if (FAILED(RoInitialize(RO_INIT_MULTITHREADED))) return;
    try {
      WindowsProvider provider(endpoint);
      SpatialEndpointGuard guard;
      guard.setOutputPolicy(true, exclusive, false);
      const auto generation = guard.select(endpoint);
      const HANDLE events[] = {stop, provider.event()};
      do {
        guard.refresh(provider, generation);
        latest.store(observe(guard.status()), std::memory_order_release);
        // The timed refresh also covers drivers that do not send events.
        const DWORD result = WaitForMultipleObjects(events[1] ? 2 : 1, events, FALSE, 2000);
        if (result == WAIT_FAILED) latest.store({}, std::memory_order_release);
        if (result != WAIT_TIMEOUT && result != WAIT_OBJECT_0 + 1) break;
        // Coalesce notification bursts without busy-looping against a
        // device that fires a change during every spatial client activation.
      } while (WaitForSingleObject(stop, 20) == WAIT_TIMEOUT);
    } catch (...) {
      latest.store({}, std::memory_order_release);
    }
    RoUninitialize();
  }
};

SpatialEndpointMonitor::SpatialEndpointMonitor(const std::wstring& endpoint, bool exclusive)
    : impl_(std::make_unique<Impl>(exclusive)) {
  if (impl_->stop)
    impl_->worker = std::thread([p = impl_.get(), endpoint] { p->run(endpoint); });
}
SpatialEndpointMonitor::~SpatialEndpointMonitor() = default;

NspWasapiSpatialStatus SpatialEndpointMonitor::status() const noexcept {
  const auto current = impl_->latest.load(std::memory_order_acquire);
  return {sizeof(NspWasapiSpatialStatus), 1, current.format, current.count, current.valid,
          current.mismatch, current.conflict, impl_->exclusive};
}
}  // namespace spatial
