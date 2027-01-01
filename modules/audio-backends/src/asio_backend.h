// SPDX-License-Identifier: GPL-3.0-only
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#pragma once
#include "audio_queue.h"
#include "asio_device_config.h"
#include <memory>
#include <stdexcept>
#include <string_view>

namespace spatial {
class Diagnostics;
struct AsioDriverDescriptor { std::wstring id, name; };
std::vector<AsioDriverDescriptor> EnumerateAsioDrivers();
void ProbeAsioDriverJson(const std::wstring& id);
bool IsAsioEndpoint(std::wstring_view id);

class AsioRateUnsupported : public std::runtime_error {
public:
    using std::runtime_error::runtime_error;
};

struct AsioScalarStats {
    std::uint64_t callbacks{};
    std::uint64_t starvationFrames{};
    std::uint32_t bufferFrames{};
    double sampleRate{};
    double sourceFrame{};
};

class AsioRenderer {
public:
    explicit AsioRenderer(const AsioDeviceConfig& config);
    ~AsioRenderer();
    void Prime(const InterleavedPcmQueue& queue); // Once; also arms an already-running silent driver.
    void Start(); // Before Prime, callbacks emit silence without advancing source time.
    void Service(const InterleavedPcmQueue& queue, bool countStarvation, DWORD timeout,HANDLE captureWake=nullptr);
    std::uint64_t BufferedFrames(const InterleavedPcmQueue& queue) const;
    void DiscardConsumed(InterleavedPcmQueue& queue) const;
    std::uint64_t MinimumFramesAvailable(const InterleavedPcmQueue& queue) const;
    std::uint32_t MaximumBufferFrames() const;
    std::uint64_t RequiredWriteFrame() const;
    bool IsDrained(const InterleavedPcmQueue& queue) const;
    bool IsStarted() const;
    void MuteAfterFault() noexcept; // Reject further callback consumption until shutdown.
    bool FormatPending() const noexcept;
    std::uint64_t DeviceFrames(double& seconds) const noexcept;
    std::uint32_t ResamplerLookaheadSourceFrames() const noexcept;
    void Stop();
    void Pause();
    void Hold(bool enabled); // Silent callbacks without consuming queued source; worker only.
    void SetDiagnostics(Diagnostics* diagnostics); // before Start, lifetime exceeds driver
    void EnableClockSync(bool enabled=true); // before Prime; live path only
    void SetInputComplete(); // allow the sinc tail to use zero padding at EOF
    AsioScalarStats ScalarStats() const noexcept;
#ifdef SPATIAL_AUDIO_ASIO_TESTING
    std::uint64_t TestFillCount() const noexcept;
#endif
    std::vector<EndpointRenderStats> Stats() const;
private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};
}
