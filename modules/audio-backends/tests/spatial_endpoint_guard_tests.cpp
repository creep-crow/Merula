// SPDX-License-Identifier: Apache-2.0
#include "spatial_endpoint_guard.h"

#include <cstdint>
#include <cstdlib>
#include <iostream>
#include <stdexcept>
#include <string>
#include <string_view>

namespace {

using spatial::SpatialEndpointAction;
using spatial::SpatialEndpointGuard;
using spatial::SpatialEndpointReading;
using spatial::SpatialEndpointState;

constexpr wchar_t kSonic[] = L"{B53D940C-B846-4831-9F76-D102B9B725A0}";
constexpr wchar_t kAtmos[] = L"1459ac38-3875-49bf-bb59-0fe80f4d395d";
constexpr wchar_t kDts[] = L"{4444aCB0-8Dc0-4c2C-a0D8-2C76Db470F86}";
constexpr wchar_t kAtmosSpeakers[] = L"{4C81E564-C8EF-4AD9-9F2C-9EF995533790}";
constexpr wchar_t kAtmosHome[] = L"A289735D-FA3E-4E35-9D7D-B6F896ACB2E7";
constexpr wchar_t kDtsUltra[] = L"{ADAFD3C6-AC4C-404A-836A-9615E9060564}";
constexpr wchar_t kDtsHome[] = L"10201b4a-3322-4967-bf40-2caa9bafca44";
constexpr wchar_t kZero[] = L"{00000000-0000-0000-0000-000000000000}";

void expect(bool condition, const char* message) {
  if (!condition) {
    std::cerr << "FAIL: " << message << '\n';
    std::exit(1);
  }
}

struct FakeProvider final : spatial::SpatialEndpointProvider {
  SpatialEndpointReading reading{};
  mutable int calls = 0;
  bool available = true;
  bool throws = false;
  SpatialEndpointGuard* switchDuringRead = nullptr;

  bool read(std::wstring_view endpointId, SpatialEndpointReading& out) const override {
    ++calls;
    expect(endpointId == L"headphones", "probe dispatched to wrong endpoint");
    if (switchDuringRead) {
      switchDuringRead->select(L"replacement endpoint");
      expect(endpointId == L"headphones", "probe endpoint changed while in flight");
    }
    if (throws) throw std::runtime_error("could not read endpoint");
    out = reading;
    return available;
  }
};

void knownFormatsAndOutputPolicy() {
  struct Case {
    const wchar_t* active;
    SpatialEndpointState state;
    std::uint8_t wireCode;
    bool headphone;
  };
  constexpr Case formats[] = {
      {kSonic, SpatialEndpointState::WindowsSonic, 2, true},
      {kAtmos, SpatialEndpointState::DolbyAtmosForHeadphones, 3, true},
      {kDts, SpatialEndpointState::DTSHeadphoneX, 4, true},
      {kAtmosSpeakers, SpatialEndpointState::DolbyAtmosForSpeakers, 6, false},
      {kAtmosHome, SpatialEndpointState::DolbyAtmosForHomeTheater, 7, false},
      {kDtsUltra, SpatialEndpointState::DTSXUltra, 8, false},
      {kDtsHome, SpatialEndpointState::DTSXForHomeTheater, 9, false},
  };
  SpatialEndpointGuard guard;
  const auto token = guard.select(L"headphones");
  FakeProvider provider;
  for (const auto& format : formats) {
    provider.reading = {true, format.active, 32};
    guard.setOutputPolicy(true, false, false);
    expect(guard.refresh(provider, token), "active format event not accepted");
    const auto& status = guard.status();
    expect(status.state == format.state && static_cast<std::uint8_t>(status.state) == format.wireCode,
           "wrong active subtype or wire code");
    expect(status.maxDynamicObjectCount == 32 && !status.countMismatch, "count lost");
    const auto warning = format.headphone ? SpatialEndpointAction::PreferExclusive : SpatialEndpointAction::Warn;
    expect(status.doubleSpatialization && status.action == warning, "wrong shared format warning");
    guard.setOutputPolicy(true, false, true);
    const auto optIn = format.headphone ? SpatialEndpointAction::AutoPassthrough : SpatialEndpointAction::Warn;
    expect(status.action == optIn, "automatic bypass must be restricted to headphones");
    guard.setOutputPolicy(true, true, true);
    expect(!status.doubleSpatialization && !status.warning(), "exclusive output warned");
    guard.setOutputPolicy(false, false, true);
    expect(!status.doubleSpatialization && !status.warning(), "non-binaural output warned");
    guard.setOutputPolicy(true, false, false);
    expect(status.warning() && status.state == format.state, "mode switch lost active observation");
    guard.setOutputPolicy(true, false, true);
    for (auto count : {std::optional<std::uint32_t>{}, std::optional<std::uint32_t>{0}}) {
      provider.reading = {true, format.active, count};
      expect(guard.refresh(provider, token), "secondary probe failure not reported");
      expect(status.state == format.state && status.doubleSpatialization &&
                 status.action == SpatialEndpointAction::Warn && status.countMismatch == count.has_value(),
             "missing or contradictory count must keep a warning without bypass");
    }
    for (const auto* off : {L"", kZero}) {
      provider.reading = {true, off, 0};
      expect(guard.refresh(provider, token), "off event not accepted");
      expect(status.state == SpatialEndpointState::Off && static_cast<std::uint8_t>(status.state) == 1 &&
                 !status.countMismatch &&
                 status.maxDynamicObjectCount == 0 && !status.warning() && !status.doubleSpatialization,
             "off must clear warnings and retain an observed zero");
    }
  }
}

void missingAndConflictingEvidence() {
  static_assert(static_cast<std::uint8_t>(SpatialEndpointState::Unknown) == 0);
  static_assert(static_cast<std::uint8_t>(SpatialEndpointState::Unavailable) == 5);
  SpatialEndpointGuard guard;
  guard.setOutputPolicy(true, false, true);
  const auto token = guard.select(L"headphones");
  auto observe = [&](const SpatialEndpointReading& reading) {
    expect(guard.refresh(L"headphones", token, reading), "observation rejected");
    return guard.status();
  };
  const auto noCount = observe({true, kAtmos, std::nullopt});
  expect(noCount.doubleSpatialization && !noCount.countMismatch &&
             noCount.action == SpatialEndpointAction::Warn && !noCount.maxDynamicObjectCount,
         "uncorroborated active format must warn without automatic switching");
  const auto conflict = observe({true, kSonic, 0});
  expect(conflict.state == SpatialEndpointState::WindowsSonic && conflict.countMismatch &&
             conflict.action == SpatialEndpointAction::Warn,
         "contradictory count must retain the actual format and suppress automation");
  const auto ambiguous = observe({true, kZero, 9});
  expect(ambiguous.state == SpatialEndpointState::Unknown && ambiguous.countMismatch &&
             !ambiguous.warning(), "mismatched off observation was treated as conclusive");
  const auto oem = observe({true, L"{01234567-89AB-CDEF-0123-456789ABCDEF}", 4});
  expect(oem.state == SpatialEndpointState::Unknown && oem.doubleSpatialization &&
             oem.action == SpatialEndpointAction::Warn,
         "unknown active GUID with dynamic objects must warn about double spatialization");
  for (auto count : {0u, 16u}) {
    auto onlyCount = observe({true, std::nullopt, count});
    expect(onlyCount.state == SpatialEndpointState::Unknown && !onlyCount.warning() &&
               !onlyCount.countMismatch, "object count alone implied a known format");
  }
  for (auto value : {L" ", L"{}", L"WindowsSonic", L"1459ac38-3875-49bf-bb59-0fe80f4d395d ",
                     L"{4444ACB0-8DC0-4C2C-A0D8-2C76DB470F86", L"future-format",
                     L"{A289735D-FA3E-4E35-9D7D-B6F896ACB2E8}"}) {
    const auto unknown = observe({true, value, 12});
    const bool guid = std::wstring_view(value).size() == 38;
    expect(unknown.state == SpatialEndpointState::Unknown &&
               unknown.warning() == guid && unknown.doubleSpatialization == guid &&
               !unknown.countMismatch, "unrecognized format inferred from count, text or prefix");
  }
  expect(observe({}).state == SpatialEndpointState::Unavailable, "unavailable API reported as off");
  expect(observe({false, kSonic, 12}) == spatial::SpatialEndpointStatus{},
         "failed probe leaked partial results");
}

void delayedEventsAndProbeFailures() {
  SpatialEndpointGuard guard;
  FakeProvider provider;
  guard.setOutputPolicy(true, false, false);
  expect(!guard.refresh(provider, 0), "probe without a selected device");
  const auto invalid = guard.select(std::wstring(L"prefix\0suffix", 13));
  expect(!guard.refresh(provider, invalid) && provider.calls == 0, "truncated ID was probed");

  const auto first = guard.select(L"headphones");
  provider.reading = {true, kDts, 8};
  expect(guard.refresh(provider, first) && guard.status().warning(), "initial warning missing");
  const auto second = guard.select(L"other");
  expect(!guard.status().warning(), "carried a warning across endpoint switch");
  expect(guard.refresh(L"other", second, {true, L"", 0}), "new device status rejected");
  const auto before = guard.status();
  expect(!guard.refresh(L"headphones", second, provider.reading), "foreign device event accepted");
  expect(!guard.refresh(L"other", first, provider.reading), "foreign generation accepted");
  expect(!guard.refresh(provider, first) && provider.calls == 1, "obsolete event ran a probe");
  expect(guard.status() == before, "obsolete event changed the current status");

  const auto reopened = guard.select(L"headphones");
  expect(!guard.refresh(provider, first), "old event after returning to same device");
  expect(guard.refresh(provider, reopened) && guard.status().warning(), "reopen failed");
  provider.available = false;
  expect(guard.refresh(provider, reopened) && guard.status() == spatial::SpatialEndpointStatus{},
         "failed provider retained a stale warning");
  provider.available = true;
  expect(guard.refresh(provider, reopened) && guard.status().warning(), "provider recovery failed");
  provider.throws = true;
  expect(guard.refresh(provider, reopened) && guard.status() == spatial::SpatialEndpointStatus{},
         "probe exception propagated or retained stale status");
  provider.throws = false;
  provider.switchDuringRead = &guard;
  expect(!guard.refresh(provider, reopened) && guard.status() == spatial::SpatialEndpointStatus{},
         "in-flight probe overwrote replacement endpoint");
}

}  // namespace

int main() {
  knownFormatsAndOutputPolicy();
  missingAndConflictingEvidence();
  delayedEventsAndProbeFailures();
  std::cout << "Spatial endpoint guard: 3 headphone formats, 4 warning-only formats, 0 off warnings; "
               "policy, conflicts, device changes and recovery passed.\n";
  return 0;
}
