// SPDX-License-Identifier: Apache-2.0
// Opt-in diagnostic. Query the real monitor without creating an audio stream.
// Only anonymous enumeration indices are printed. They are local to one run.
#include "spatial_endpoint_windows.h"

#include <mmdeviceapi.h>
#include <wrl/client.h>

#include <array>
#include <chrono>
#include <cstdio>
#include <thread>

namespace {
using Microsoft::WRL::ComPtr;

std::wstring endpointId(IMMDevice* device) {
  LPWSTR id = nullptr;
  if (!device || FAILED(device->GetId(&id)) || !id) return {};
  std::unique_ptr<wchar_t, decltype(&CoTaskMemFree)> owned(id, CoTaskMemFree);
  return std::wstring(owned.get());
}

NspWasapiSpatialStatus query(const std::wstring& id) {
  if (id.empty()) return {};
  // An unavailable provider is distinct from a confirmed disabled effect.
  spatial::SpatialEndpointMonitor monitor(id, false);
  auto state = monitor.status();
  for (unsigned i = 0; i < 50 && state.format == 5; ++i) {
    std::this_thread::sleep_for(std::chrono::milliseconds(20));
    state = monitor.status();
  }
  return state;
}

int inspect() {
  ComPtr<IMMDeviceEnumerator> enumerator;
  if (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_INPROC_SERVER,
                              IID_PPV_ARGS(enumerator.GetAddressOf())))) return 2;
  ComPtr<IMMDeviceCollection> endpoints;
  if (FAILED(enumerator->EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE,
                                           endpoints.GetAddressOf()))) return 3;
  UINT count = 0;
  if (FAILED(endpoints->GetCount(&count))) return 4;
  ComPtr<IMMDevice> primary;
  enumerator->GetDefaultAudioEndpoint(eRender, eMultimedia, primary.GetAddressOf());
  const auto selected = endpointId(primary.Get());
  constexpr std::array names{
      "unknown", "off", "WindowsSonic", "DolbyAtmosForHeadphones", "DTSHeadphoneX",
      "unavailable", "DolbyAtmosForSpeakers", "DolbyAtmosForHomeTheater",
      "DTSXUltra", "DTSXForHomeTheater"};
  std::printf("{\"audioStreamOpened\":false,\"policy\":\"binaural-shared\",\"endpoints\":[");
  for (UINT i = 0; i < count; ++i) {
    ComPtr<IMMDevice> device;
    endpoints->Item(i, device.GetAddressOf());
    const auto id = endpointId(device.Get());
    const auto state = query(id);
    const char* name = state.format < names.size() ? names[state.format] : "unknown";
    std::printf("%s{\"index\":%u,\"defaultMultimedia\":%s,\"format\":\"%s\",\"maxDynamicObjects\":",
                i ? "," : "", i, (!id.empty() && id == selected) ? "true" : "false", name);
    if (state.countValid) std::printf("%u", state.maxDynamicObjects);
    else std::printf("null");
    std::printf(",\"countMismatch\":%s,\"wouldWarn\":%s}",
                state.countMismatch ? "true" : "false",
                state.doubleSpatialization ? "true" : "false");
  }
  std::puts("]}");
  return 0;
}
}  // namespace

int main() {
  if (FAILED(CoInitializeEx(nullptr, COINIT_MULTITHREADED))) return 1;
  const int result = inspect();
  CoUninitialize();
  return result;
}
