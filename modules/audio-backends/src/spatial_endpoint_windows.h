// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <cstdint>

// Optional v1 query for the host control thread. The first two fields must
// be populated by callers. Codes match NativeSpatialStatus in wasapi_control.zig.
struct NspWasapiSpatialStatus {
  std::uint32_t size = sizeof(NspWasapiSpatialStatus);
  std::uint32_t version = 1;
  // SpatialEndpointState keeps v1 codes 0..5. Codes 6..9 are Atmos speakers,
  // Atmos home theater, DTS:X Ultra and DTS:X home theater (warning only).
  std::uint32_t format = 5;  // unavailable
  std::uint32_t maxDynamicObjects = 0;
  std::uint32_t countValid = 0;
  std::uint32_t countMismatch = 0;
  std::uint32_t doubleSpatialization = 0;
  std::uint32_t exclusive = 0;
};
static_assert(sizeof(NspWasapiSpatialStatus) == 32);

#ifndef NSP_WASAPI_MOCK_TEST
#include <memory>
#include <string>

namespace spatial {

// One immutable endpoint per WASAPI session. Subscriptions and COM objects
// live entirely on the private control thread started by the first query.
class SpatialEndpointMonitor {
 public:
  SpatialEndpointMonitor(const std::wstring& endpoint, bool exclusive);
  ~SpatialEndpointMonitor();
  NspWasapiSpatialStatus status() const noexcept;

 private:
  struct Impl;
  std::unique_ptr<Impl> impl_;
};

}  // namespace spatial
#endif
