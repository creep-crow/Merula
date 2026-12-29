// SPDX-License-Identifier: Apache-2.0
#include "spatial_endpoint_guard.h"

#include <utility>

namespace spatial {
namespace {

// Exact comparison except for ASCII hex case and one enclosing brace pair.
// A malformed value or a display label must never enable an automatic action.
bool sameGuid(std::wstring_view value, std::wstring_view expected) noexcept {
  if (value.size() != expected.size()) return false;
  for (std::size_t i = 0; i < expected.size(); ++i) {
    wchar_t c = value[i];
    if (c >= L'A' && c <= L'F') c += L'a' - L'A';
    if (c != expected[i]) return false;
  }
  return true;
}

bool headphoneFormat(SpatialEndpointState state) noexcept {
  return state == SpatialEndpointState::WindowsSonic ||
         state == SpatialEndpointState::DolbyAtmosForHeadphones ||
         state == SpatialEndpointState::DTSHeadphoneX;
}

bool activeFormat(SpatialEndpointState state) noexcept {
  return headphoneFormat(state) ||
         state == SpatialEndpointState::DolbyAtmosForSpeakers ||
         state == SpatialEndpointState::DolbyAtmosForHomeTheater ||
         state == SpatialEndpointState::DTSXUltra ||
         state == SpatialEndpointState::DTSXForHomeTheater;
}

bool unknownGuid(std::wstring_view value) noexcept {
  if (value.size() == 38 && value.front() == L'{' && value.back() == L'}')
    value = value.substr(1, 36);
  if (value.size() != 36) return false;
  constexpr int hyphens[] = {8, 13, 18, 23};
  for (std::size_t i = 0; i < value.size(); ++i) {
    bool separator = false;
    for (const int position : hyphens) separator |= static_cast<int>(i) == position;
    if (separator) {
      if (value[i] != L'-') return false;
      continue;
    }
    const wchar_t c = value[i];
    if (!((c >= L'0' && c <= L'9') || (c >= L'a' && c <= L'f') ||
          (c >= L'A' && c <= L'F')))
      return false;
  }
  return value != L"00000000-0000-0000-0000-000000000000";
}

}  // namespace

SpatialEndpointState SpatialEndpointGuard::classify(std::wstring_view value) noexcept {
  if (value.empty()) return SpatialEndpointState::Off;
  if (value.size() == 38 && value.front() == L'{' && value.back() == L'}')
    value = value.substr(1, 36);
  // Spatial subtype identifiers shared with modules/pipeline-init/model.py.
  if (sameGuid(value, L"00000000-0000-0000-0000-000000000000"))
    return SpatialEndpointState::Off;
  if (sameGuid(value, L"b53d940c-b846-4831-9f76-d102b9b725a0"))
    return SpatialEndpointState::WindowsSonic;
  if (sameGuid(value, L"1459ac38-3875-49bf-bb59-0fe80f4d395d"))
    return SpatialEndpointState::DolbyAtmosForHeadphones;
  if (sameGuid(value, L"4444acb0-8dc0-4c2c-a0d8-2c76db470f86"))
    return SpatialEndpointState::DTSHeadphoneX;
  if (sameGuid(value, L"4c81e564-c8ef-4ad9-9f2c-9ef995533790"))
    return SpatialEndpointState::DolbyAtmosForSpeakers;
  if (sameGuid(value, L"a289735d-fa3e-4e35-9d7d-b6f896acb2e7"))
    return SpatialEndpointState::DolbyAtmosForHomeTheater;
  if (sameGuid(value, L"adafd3c6-ac4c-404a-836a-9615e9060564"))
    return SpatialEndpointState::DTSXUltra;
  if (sameGuid(value, L"10201b4a-3322-4967-bf40-2caa9bafca44"))
    return SpatialEndpointState::DTSXForHomeTheater;
  return SpatialEndpointState::Unknown;
}

std::uint64_t SpatialEndpointGuard::select(std::wstring endpointId) noexcept {
  if (endpointId.find(L'\0') != std::wstring::npos) endpointId.clear();
  endpointId_ = std::move(endpointId);
  ++generation_;
  if (generation_ == 0) ++generation_;
  status_ = {};
  return generation_;
}

bool SpatialEndpointGuard::refresh(std::wstring_view endpointId,
                                   std::uint64_t generation,
                                   const SpatialEndpointReading& reading) noexcept {
  if (endpointId_.empty() || generation != generation_ || endpointId != endpointId_) return false;
  status_ = {};
  if (!reading.providerAvailable) return true;
  status_.maxDynamicObjectCount = reading.maxDynamicObjectCount;
  if (!reading.activeSpatialAudioFormat) {
    if (reading.maxDynamicObjectCount) status_.state = SpatialEndpointState::Unknown;
    return true;
  }
  status_.state = classify(*reading.activeSpatialAudioFormat);
  status_.unknownSpatialFormat = status_.state == SpatialEndpointState::Unknown &&
                                 unknownGuid(*reading.activeSpatialAudioFormat);
  if (reading.maxDynamicObjectCount) {
    const bool hasObjects = *reading.maxDynamicObjectCount != 0;
    if (status_.state == SpatialEndpointState::Off && hasObjects) {
      // An empty/zero format and active objects are ambiguous during a switch.
      status_.state = SpatialEndpointState::Unknown;
      status_.countMismatch = true;
    } else if (activeFormat(status_.state) && !hasObjects) {
      status_.countMismatch = true;
    }
  }
  recomputeAction();
  return true;
}

bool SpatialEndpointGuard::refresh(const SpatialEndpointProvider& provider,
                                   std::uint64_t generation) noexcept {
  if (endpointId_.empty() || generation != generation_) return false;
  try {
    // Keep the probed ID stable even if a control event reopens the endpoint
    // while a platform call is pumping messages. Recheck the generation after.
    const std::wstring selected = endpointId_;
    SpatialEndpointReading reading{};
    if (!provider.read(selected, reading)) reading.providerAvailable = false;
    return refresh(selected, generation, reading);
  } catch (...) {
    // A failed diagnostic must never bring down the output session.
    return refresh(endpointId_, generation, {});
  }
}

void SpatialEndpointGuard::setOutputPolicy(bool binauralOutput,
                                           bool exclusive,
                                           bool autoPassthrough) noexcept {
  binauralOutput_ = binauralOutput;
  exclusive_ = exclusive;
  autoPassthrough_ = autoPassthrough;
  recomputeAction();
}

void SpatialEndpointGuard::recomputeAction() noexcept {
  status_.action = SpatialEndpointAction::None;
  // Unknown OEM/Win11 spatial formats can still be active when dynamic
  // objects are reported. Treat that combination as a conflict so callers
  // surface a warning instead of silently double-processing the stream.
  const bool unknownActive = status_.unknownSpatialFormat &&
                             status_.maxDynamicObjectCount &&
                             *status_.maxDynamicObjectCount > 0;
  status_.doubleSpatialization = binauralOutput_ && !exclusive_ &&
                                 (activeFormat(status_.state) || unknownActive);
  if (!status_.doubleSpatialization) return;
  // Speaker and home theater processing can affect a shared binaural stream,
  // but only a corroborated headphone format may request automatic bypass.
  if (!headphoneFormat(status_.state) || !status_.maxDynamicObjectCount || status_.countMismatch) {
    status_.action = SpatialEndpointAction::Warn;
    return;
  }
  status_.action = autoPassthrough_ ? SpatialEndpointAction::AutoPassthrough
                                    : SpatialEndpointAction::PreferExclusive;
}

}  // namespace spatial
