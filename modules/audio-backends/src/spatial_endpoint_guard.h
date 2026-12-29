// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <cstdint>
#include <optional>
#include <string>
#include <string_view>

namespace spatial {

// Only supply values from the selected endpoint's ActiveSpatialAudioFormat
// and GetMaxDynamicObjectCount. Successful reads of "" and 0 are distinct
// from an unavailable API (nullopt). Never substitute the preferred format.
struct SpatialEndpointReading {
  bool providerAvailable = true;
  std::optional<std::wstring> activeSpatialAudioFormat;
  std::optional<std::uint32_t> maxDynamicObjectCount;
};

class SpatialEndpointProvider {
 public:
  virtual ~SpatialEndpointProvider() = default;
  virtual bool read(std::wstring_view endpointId, SpatialEndpointReading& out) const = 0;
};

// NspWasapiSpatialStatus v1 format codes, also decoded by wasapi_control.zig.
enum class SpatialEndpointState : std::uint8_t {
  Unknown = 0,
  Off = 1,
  WindowsSonic = 2,
  DolbyAtmosForHeadphones = 3,
  DTSHeadphoneX = 4,
  Unavailable = 5,
  DolbyAtmosForSpeakers = 6,
  DolbyAtmosForHomeTheater = 7,
  DTSXUltra = 8,
  DTSXForHomeTheater = 9,
};

enum class SpatialEndpointAction : std::uint8_t {
  None,
  Warn,
  PreferExclusive,
  AutoPassthrough,
};

struct SpatialEndpointStatus {
  SpatialEndpointState state = SpatialEndpointState::Unavailable;
  SpatialEndpointAction action = SpatialEndpointAction::None;
  std::optional<std::uint32_t> maxDynamicObjectCount;
  bool countMismatch = false;
  bool doubleSpatialization = false;
  // True for an unrecognized, GUID-shaped active format. OEM spatial APOs
  // often ship a new GUID before the host knows its display subtype.
  bool unknownSpatialFormat = false;

  bool warning() const noexcept { return action != SpatialEndpointAction::None; }
  bool operator==(const SpatialEndpointStatus&) const = default;
};

// Owned exclusively by the host's control thread. Event handlers enqueue
// their captured generation and never dereference the guard or probe a device.
class SpatialEndpointGuard {
 public:
  SpatialEndpointGuard() = default;

  // Selecting a new endpoint invalidates all observations made for the old
  // one. The returned generation is an opaque token for a later refresh.
  std::uint64_t select(std::wstring endpointId) noexcept;

  // False means no observation was accepted, e.g. an event from a previous
  // subscription. An unavailable observation clears a previous warning.
  bool refresh(std::wstring_view endpointId,
               std::uint64_t generation,
               const SpatialEndpointReading& reading) noexcept;
  bool refresh(const SpatialEndpointProvider& provider, std::uint64_t generation) noexcept;

  // Reports the suggested action only. The host owns output reconfiguration.
  void setOutputPolicy(bool binauralOutput, bool exclusive, bool autoPassthrough) noexcept;

  std::uint64_t generation() const noexcept { return generation_; }
  const std::wstring& endpointId() const noexcept { return endpointId_; }
  const SpatialEndpointStatus& status() const noexcept { return status_; }

  static SpatialEndpointState classify(std::wstring_view activeFormat) noexcept;

 private:
  void recomputeAction() noexcept;

  std::wstring endpointId_;
  std::uint64_t generation_ = 0;
  bool binauralOutput_ = false;
  bool exclusive_ = false;
  bool autoPassthrough_ = false;
  SpatialEndpointStatus status_{};
};

}  // namespace spatial
