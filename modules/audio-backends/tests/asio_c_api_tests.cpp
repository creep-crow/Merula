// SPDX-License-Identifier: Apache-2.0
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include "asio_test_driver.h"
#include "asio_test_harnesses.h"
#include "asio_output_c.h"
#include "asio_format.h"
#include "sinc_resampler.h"
#include "tpdf_dither.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdlib>
#include <exception>
#include <iomanip>
#include <limits>
#include <new>
#include <sstream>
#include <string>
#include <thread>
extern "C" uint32_t nsp_asio_c_config_size(void);
extern "C" uint32_t nsp_asio_c_stats_size(void);
extern "C" int32_t nsp_asio_c_open(const nsp_asio_config*,nsp_asio_handle*);
extern "C" uint32_t nsp_asio_test_has_scheduling(nsp_asio_handle);
extern "C" uint64_t nsp_asio_test_fill_count(nsp_asio_handle);
namespace {
std::atomic<bool> gCountHeapAllocs{false};
std::atomic<std::uint64_t> gHeapAllocCount{0};
struct ScopedAllocCounter {
    ScopedAllocCounter() noexcept {
        gHeapAllocCount.store(0, std::memory_order_relaxed);
        gCountHeapAllocs.store(true, std::memory_order_release);
    }
    ~ScopedAllocCounter() noexcept {
        gCountHeapAllocs.store(false, std::memory_order_release);
    }
    std::uint64_t Count() const noexcept { return gHeapAllocCount.load(std::memory_order_acquire); }
};
}
void* operator new(std::size_t size) {
    if (gCountHeapAllocs.load(std::memory_order_acquire)) {
        gHeapAllocCount.fetch_add(1, std::memory_order_relaxed);
    }
    if (void* ptr = std::malloc(size ? size : 1)) return ptr;
    throw std::bad_alloc();
}
void operator delete(void* ptr) noexcept { std::free(ptr); }
void operator delete(void* ptr, std::size_t) noexcept { std::free(ptr); }
namespace {
nsp_asio_stats ReadStats(nsp_asio_handle h) {
    nsp_asio_stats stats{};
    stats.struct_size = sizeof(stats);
    Expect(nsp_asio_get_stats(h, &stats) == NSP_ASIO_OK, "Stereo ASIO stats failed");
    return stats;
}

uint32_t CheckDeviceProgress(nsp_asio_handle h, uint64_t expected, double duration) {
    uint64_t frames{};
    double seconds{};
    uint32_t lookahead{};
    Expect(nsp_asio_get_device_frames(h, &frames, &seconds, &lookahead) == NSP_ASIO_OK, "Device progress failed");
    Expect(frames == expected && std::abs(seconds - duration) < 1e-12, "Device PCM count/duration mismatch");
    return lookahead;
}

// These fixtures end just after one callback consumed a full period. A fake
// driver has no background callback thread to drain the rest during stop().
// Exercise the complete prepared reserve and check that no extra frame was
// needed. The separate fault tests still stop with a non-empty ring.
void DrainStereoReserve(nsp_asio_handle h, bool sync) {
    const auto before = ReadStats(h);
    Expect(before.device_sample_rate > 0 && before.device_buffer_frames > 0, "Missing ASIO reserve format");
    const auto periods = before.device_sample_rate > 48000.
        ? std::max(sync ? 3L : 2L, static_cast<long>(
              std::ceil(before.device_sample_rate * .008 / before.device_buffer_frames)))
        : sync ? 3L : 2L;
    for (long i = 1; i < periods; ++i) current->Tick(i & 1);
    const auto after = ReadStats(h);
    Expect(after.callbacks == before.callbacks + periods - 1 &&
           after.starvation_frames == before.starvation_frames &&
           after.source_frame == before.source_frame &&
           after.submitted_frames - after.buffered_source_frames == static_cast<uint64_t>(before.source_frame),
           "Prepared ASIO reserve did not drain exactly");
}

void CheckMutedFault(nsp_asio_handle h) {
    const auto before = ReadStats(h);
    Expect(before.faulted && !before.device_sample_rate && !before.device_buffer_frames,
           "Faulted callback fixture did not latch");
    uint64_t frames{};
    double seconds{};
    uint32_t lookahead{};
    Expect(nsp_asio_get_device_frames(h, &frames, &seconds, &lookahead) == NSP_ASIO_OK &&
           !lookahead, "Faulted ASIO device still advertised a resampler");
    for (int half : {0, 1}) {
        current->Tick(half);
        for (std::size_t i = half; i < current->memory.size(); i += 2)
            for (float v : current->memory[i]) Expect(v == 0, "Faulted driver replayed stale PCM");
    }
    const auto after = ReadStats(h);
    Expect(after.buffered_source_frames == before.buffered_source_frames &&
           after.source_frame == before.source_frame &&
           after.starvation_frames == before.starvation_frames, "Faulted callbacks consumed PCM");
    CheckDeviceProgress(h, frames, seconds);
}

void TestFrozenQueueStop(nsp_asio_config config) {
    for (bool hold : {false, true}) {
        const std::vector<float> pcm(2 * 192000, .25f);
        nsp_asio_handle h{};
        Expect(nsp_asio_open(&config, &h) == NSP_ASIO_OK && nsp_asio_start(h) == NSP_ASIO_OK &&
               nsp_asio_submit(h, 0, pcm.data(), 1024) == NSP_ASIO_OK && nsp_asio_prime(h) == NSP_ASIO_OK,
               "Frozen queue fixture failed");
        current->Tick();
        if (hold) {
            Expect(nsp_asio_hold(h, 1) == NSP_ASIO_OK, "Could not hold ASIO before stop");
            current->Tick(1);
            current->Tick();
        } else {
            // A full input queue is fatal even when no driver reset is pending.
            Expect(nsp_asio_submit(h, 1024, pcm.data(), 192000) == NSP_ASIO_DEVICE_ERROR,
                   "Oversized ASIO queue was accepted");
            CheckMutedFault(h);
        }
        const auto start = std::chrono::steady_clock::now();
        Expect(nsp_asio_stop(h) == NSP_ASIO_OK && nsp_asio_close(&h) == NSP_ASIO_OK,
               "Frozen queue shutdown failed");
        Expect(std::chrono::steady_clock::now() - start < std::chrono::seconds(1),
               "Stop waited for a frozen ASIO ring to drain");
    }
}

void TestServiceWait(nsp_asio_config config) {
    nsp_asio_handle h{};
    Expect(nsp_asio_service_wait(nullptr, 0) == NSP_ASIO_INVALID, "Null service_wait handle accepted");
    Expect(nsp_asio_open(&config, &h) == 0 && nsp_asio_service_wait(h, 1) == NSP_ASIO_STATE,
           "service_wait before start accepted");
    Expect(nsp_asio_start(h) == 0 && nsp_asio_service_wait(h, 0) == 0 &&
           nsp_asio_service_wait(h, 1001) == NSP_ASIO_INVALID &&
           nsp_asio_service_wait(h, UINT32_MAX) == NSP_ASIO_INVALID, "Invalid service_wait timeout handling");
    int32_t foreignResult{};
    std::thread other([&] { foreignResult = nsp_asio_service_wait(h, 1); });
    other.join();
    Expect(foreignResult == NSP_ASIO_STATE, "Foreign thread entered service_wait");
    Expect(nsp_asio_service_wait(h, 1) == 0 && !ReadStats(h).callbacks,
           "Timeout synthesized a callback or faulted the device");

    // A callback on the driver thread must wake the owner promptly and the
    // post-wait refill must run before the caller receives control again.
    std::vector<float> pcm(2 * 1024, .125f);
    Expect(nsp_asio_submit(h, 0, pcm.data(), 1024) == 0 && nsp_asio_prime(h) == 0,
           "service_wait fixture could not prime");
    const auto initial = ReadStats(h);
    std::atomic<bool> stopped{false};
    std::thread callback([&] {
        Sleep(10);
        if (!stopped.load()) current->Tick();
    });
    ThreadStopGuard join{stopped, callback};
    const auto start = std::chrono::steady_clock::now();
    // A posted STA message may also wake the owner before the first callback.
    for (int i = 0; i < 8; ++i) {
        Expect(nsp_asio_service_wait(h, 1000) == 0, "ASIO wait failed");
        if (ReadStats(h).source_frame > initial.source_frame) break;
    }
    const auto elapsed = std::chrono::steady_clock::now() - start;
    const auto after = ReadStats(h);
    callback.join();
    Expect(elapsed < std::chrono::milliseconds(900) && after.callbacks == 1 &&
           after.source_frame == initial.source_frame + initial.device_buffer_frames &&
           after.starvation_frames == 0, "service_wait missed the callback or skipped refill");
    current->Tick(1);
    current->Tick();
    Expect(nsp_asio_stop(h) == 0 && nsp_asio_service_wait(h, 0) == NSP_ASIO_STATE &&
           nsp_asio_close(&h) == 0, "service_wait accepted stopped device or leaked handle");
}

void TestSignalWakeAndZeroAllocStats(nsp_asio_config config) {
    Expect(nsp_asio_signal_wake(nullptr) == NSP_ASIO_INVALID, "Null signal_wake handle accepted");
    nsp_asio_handle h{};
    Expect(nsp_asio_open(&config, &h) == NSP_ASIO_OK && nsp_asio_start(h) == NSP_ASIO_OK,
           "signal_wake fixture open/start failed");

    // 1. Another thread calling nsp_asio_signal_wake must promptly interrupt
    //    nsp_asio_service_wait(h, 1000) without waiting for the 1 s timeout.
    {
        std::atomic<bool> stopped{false};
        std::atomic<bool> wakeSignaled{false};
        std::atomic<int32_t> wakeResult{NSP_ASIO_DEVICE_ERROR};
        std::thread waker([&] {
            Sleep(15);
            if (!stopped.load(std::memory_order_acquire)) {
                wakeResult.store(nsp_asio_signal_wake(h), std::memory_order_release);
                wakeSignaled.store(true, std::memory_order_release);
            }
        });
        ThreadStopGuard join{stopped, waker};
        const auto start = std::chrono::steady_clock::now();
        for (int i = 0; i < 8; ++i) {
            Expect(nsp_asio_service_wait(h, 1000) == NSP_ASIO_OK, "signal_wake service_wait failed");
            if (wakeSignaled.load(std::memory_order_acquire)) break;
        }
        const auto elapsed = std::chrono::steady_clock::now() - start;
        waker.join();
        Expect(wakeResult.load(std::memory_order_acquire) == NSP_ASIO_OK,
               "nsp_asio_signal_wake from foreign thread failed");
        Expect(elapsed < std::chrono::milliseconds(500),
               "nsp_asio_signal_wake did not interrupt nsp_asio_service_wait promptly");
    }

    // 2. Prime and verify WAIT_TIMEOUT skips the redundant post-wait Fill() pass,
    //    while a real callback wake still runs both pre-wait and post-wait Fill().
    std::vector<float> pcm(2 * 1024, .125f);
    Expect(nsp_asio_submit(h, 0, pcm.data(), 1024) == NSP_ASIO_OK && nsp_asio_prime(h) == NSP_ASIO_OK,
           "signal_wake prime failed");
    // Drain any residual wake event or STA message before measuring WAIT_TIMEOUT.
    Expect(nsp_asio_service_wait(h, 0) == NSP_ASIO_OK, "Drain service_wait failed");
    const auto fillsBeforeTimeout = nsp_asio_test_fill_count(h);
    Expect(nsp_asio_service_wait(h, 5) == NSP_ASIO_OK, "Timeout service_wait failed");
    const auto fillsAfterTimeout = nsp_asio_test_fill_count(h);
    Expect(fillsAfterTimeout == fillsBeforeTimeout + 1,
           "WAIT_TIMEOUT ran a redundant post-wait Fill() pass");

    // 3. Verify nsp_asio_get_stats performs zero heap allocations and preserves all fields.
    current->Tick();
    nsp_asio_stats stats{};
    stats.struct_size = sizeof(stats);
    std::uint64_t allocs = 0;
    {
        ScopedAllocCounter counter;
        Expect(nsp_asio_get_stats(h, &stats) == NSP_ASIO_OK, "Zero-alloc get_stats failed");
        allocs = counter.Count();
    }
    Expect(allocs == 0, "nsp_asio_get_stats performed heap allocations");
    Expect(stats.started == 1 && stats.primed == 1 && stats.callbacks == 1 &&
           stats.starvation_frames == 0 && stats.device_buffer_frames == static_cast<uint32_t>(preferred) &&
           stats.device_sample_rate == driverRate && stats.source_frame > 0 &&
           stats.submitted_frames == 1024 && stats.minimum_prime_frames > 0,
           "Zero-alloc nsp_asio_get_stats field mismatch");

    // 4. Verify concurrent nsp_asio_signal_wake during nsp_asio_close never crashes
    //    and stale handles are rejected cleanly after close.
    const nsp_asio_handle rawHandle = h;
    std::atomic<bool> stopSpam{false};
    std::thread spammer([&] {
        while (!stopSpam.load(std::memory_order_acquire)) {
            const int32_t rc = nsp_asio_signal_wake(rawHandle);
            if (rc != NSP_ASIO_OK && rc != NSP_ASIO_STATE) break;
        }
    });
    Sleep(5);
    Expect(nsp_asio_stop(h) == NSP_ASIO_OK && nsp_asio_close(&h) == NSP_ASIO_OK && !h,
           "Close under concurrent signal_wake failed");
    stopSpam.store(true, std::memory_order_release);
    spammer.join();
    Expect(nsp_asio_signal_wake(rawHandle) == NSP_ASIO_STATE,
           "Stale handle after close was not rejected by signal_wake");
}

void TestBinauralRates(nsp_asio_config config) {
    config.flags = NSP_ASIO_BINAURAL_RATE | NSP_ASIO_REOPEN_ON_RESET;
    nsp_asio_handle h{};
    const int before = opens;
    for (double rate : {0., 8000., 44100.5, 48000.01, 384000.}) {
        config.device_sample_rate = rate;
        Expect(nsp_asio_open(&config, &h) == NSP_ASIO_INVALID && !h && opens == before,
               "Unsupported binaural rate reached the driver");
    }
    for (double rate : {44100., 48000., 88200., 96000., 176400., 192000.}) {
        config.device_sample_rate = rate;
        driverRate = rate;
        Expect(nsp_asio_open(&config, &h) == 0 && nsp_asio_start(h) == 0,
               "Supported binaural rate failed to open");
        Expect(ReadStats(h).device_sample_rate == rate, "Supported binaural rate was not adopted");
        Expect(nsp_asio_stop(h) == 0 && nsp_asio_close(&h) == 0, "Supported binaural rate cleanup failed");
    }
    driverRate = 48000;
    config.device_sample_rate = 48000;
    const int beforeMono = opens;
    config.output_channels = 1;
    Expect(nsp_asio_open(&config, &h) == NSP_ASIO_INVALID && !h && opens == beforeMono,
           "Mono binaural route reached the driver");
    config.output_channels = 2;
    driverRate = 44100;
    allow48k = false;
    Expect(nsp_asio_open(&config, &h) == NSP_ASIO_RATE_UNSUPPORTED && !h, "canSampleRate refusal ignored");
    allow48k = true;
    failSetRate = true;
    Expect(nsp_asio_open(&config, &h) == NSP_ASIO_RATE_UNSUPPORTED && !h, "setSampleRate refusal ignored");
    failSetRate = false;
    setRateError = .05; // Inside the legacy 0.1 Hz tolerance, but not the requested sample rate.
    Expect(nsp_asio_open(&config, &h) == NSP_ASIO_RATE_UNSUPPORTED && !h, "Inexact startup rate accepted");
    setRateError = 0;
    Expect(nsp_asio_open(&config, &h) == 0 && nsp_asio_start(h) == 0, "Recovery after readback error failed");
    uint64_t frames{};
    double duration{};
    uint32_t lookahead{};
    Expect(nsp_asio_get_device_frames(h, nullptr, &duration, &lookahead) == NSP_ASIO_INVALID &&
           nsp_asio_get_device_frames(h, &frames, nullptr, &lookahead) == NSP_ASIO_INVALID &&
           nsp_asio_get_device_frames(h, &frames, &duration, nullptr) == NSP_ASIO_INVALID, "Missing progress outputs accepted");
    driverRate = 384000;
    current->callbacks.sampleRateDidChange(driverRate);
    Expect(nsp_asio_service(h) == NSP_ASIO_RATE_UNSUPPORTED, "Unsupported binaural reset silently accepted");
    const auto faulted = ReadStats(h);
    Expect(faulted.faulted && !faulted.device_sample_rate && !faulted.device_buffer_frames,
           "Faulted device published a stale format");
    Expect(CheckDeviceProgress(h, 0, 0) == 0, "Faulted device reported stale lookahead");
    Expect(nsp_asio_stop(h) == 0 && nsp_asio_close(&h) == 0, "Failed binaural reset cleanup failed");

    config.flags = NSP_ASIO_REOPEN_ON_RESET;
    for (double rate : {8000., 88200., 192000., 384000.}) {
        config.device_sample_rate = rate;
        Expect(nsp_asio_open(&config, &h) == 0 && ReadStats(h).device_sample_rate == rate,
               "Binaural restrictions leaked into legacy ASIO");
        Expect(nsp_asio_close(&h) == 0, "Legacy ASIO close failed");
    }
    driverRate = 48000;
    Expect(opens == releases, "ASIO rate negotiation leaked a driver");
}

void TestStereoEof(nsp_asio_config config) {
    preferred = 128;
    for (const uint64_t rate : {44100, 48000, 88200, 96000, 176400, 192000}) {
        config.device_sample_rate = double(rate);
        for (bool sync : {false, true}) {
            config.flags = NSP_ASIO_BINAURAL_RATE | (sync ? NSP_ASIO_CLOCK_SYNC : 0u);
            for (const uint64_t length : {0, 1, 159, 160, 161, 480, 960, 48000}) {
                nsp_asio_handle h{};
                Expect(nsp_asio_open(&config, &h) == 0 && nsp_asio_start(h) == 0, "Stereo open/start failed");
                Expect(ReadStats(h).device_sample_rate == rate && current->buffers[0].channelNum == 7 &&
                       current->buffers[1].channelNum == 3, "Incorrect stereo rate or physical mapping");
                current->Tick();
                const uint32_t lookahead = rate == 44100 ? 156u : rate == 48000 ? 0u : 143u;
                Expect(CheckDeviceProgress(h, 0, 0) == lookahead, "Incorrect initial sinc lookahead");
                // Route channel 1 (DC) to port 7, channel 0 (last-frame impulse) to port 3.
                uint64_t submitted = 0;
                auto feed = [&] {
                    while (submitted < length && ReadStats(h).buffered_source_frames < 1440) {
                        const uint32_t n = static_cast<uint32_t>(std::min<uint64_t>(submitted ? 480 : 17, length - submitted));
                        std::vector<float> pcm(2 * n);
                        for (uint32_t i = 0; i < n; ++i) pcm[i * 2 + 1] = -.25f;
                        if (submitted + n == length) pcm[2 * n - 2] = .5f;
                        Expect(nsp_asio_submit(h, submitted, pcm.data(), n) == 0, "Stereo chunk rejected");
                        submitted += n;
                    }
                    if (submitted == length && !ReadStats(h).input_complete)
                        Expect(nsp_asio_finish_input(h) == 0, "Stereo finish failed");
                };
                feed();
                if (length) Expect(nsp_asio_prime(h) == 0, "Stereo prime failed");
                else Expect(nsp_asio_prime(h) == NSP_ASIO_STATE, "Empty stream primed");
                const uint64_t expected = (length * rate + 47999) / 48000;
                uint64_t written = 0, peakFrame = 0;
                float peak = 0;
                for (uint64_t tick = 0; tick < expected / preferred + 2; ++tick) {
                    feed();
                    Expect(nsp_asio_service(h) == 0, "Stereo service failed");
                    testClockNs = 1'000'000'000ULL + std::llround(double(tick * preferred) * 1e9 / double(rate));
                    const int half = int(tick & 1);
                    current->Tick(half);
                    for (long i = 0; i < preferred; ++i) {
                        const float dc = current->memory[half][i];
                        const float impulse = current->memory[2 + half][i];
                        if (written < expected) {
                            Expect(dc < 0 && std::isfinite(impulse), "Missing stereo PCM or port swap");
                            if (impulse > peak) { peak = impulse; peakFrame = written; }
                            ++written;
                        } else {
                            Expect(dc == 0 && impulse == 0, "Extra frame or stale EOF padding");
                        }
                    }
                    Expect(CheckDeviceProgress(h, written, double(written) / rate) == lookahead,
                           "Nominal clock changed sinc lookahead");
                }
                const auto final = ReadStats(h);
                Expect(final.drained && final.input_complete && !final.starvation_frames &&
                       !final.buffered_source_frames && final.source_frame == length && final.submitted_frames == length,
                       "Stereo source did not drain to its exact input end");
                if (length) {
                    const double ideal = double((length - 1) * rate) / 48000.;
                    Expect(peak > .25f && std::abs(double(peakFrame) - ideal) <= .51, "Last stereo impulse lost or shifted");
                }
                Expect(nsp_asio_stop(h) == 0 && nsp_asio_close(&h) == 0, "Stereo close failed");
            }
        }
    }
    driverRate = 48000;
    testClockNs = 0;
    Expect(opens == releases, "Stereo EOF leaked a driver");
}

void TestStereoReopen(nsp_asio_config config) {
    config.flags = NSP_ASIO_BINAURAL_RATE | NSP_ASIO_REOPEN_ON_RESET | NSP_ASIO_CLOCK_SYNC;
    config.device_sample_rate = 44100;
    preferred = 128;
    nsp_asio_handle h{};
    Expect(nsp_asio_open(&config, &h) == 0 && nsp_asio_start(h) == 0, "Stereo reopen setup failed");
    constexpr uint32_t sourceFrames = 4800;
    auto tone = [](double t) { return .4 * std::sin(2 * 3.141592653589793 * 997 * t); };
    std::vector<float> pcm(2 * sourceFrames);
    for (uint32_t f = 0; f < sourceFrames; ++f) {
        pcm[2 * f] = static_cast<float>(tone(f / 48000.));
        pcm[2 * f + 1] = -.5f * pcm[2 * f];
    }
    Expect(nsp_asio_submit(h, 0, pcm.data(), sourceFrames) == 0 && nsp_asio_finish_input(h) == 0 &&
           nsp_asio_prime(h) == 0, "Stereo reopen prime failed");
    uint64_t written = 0;
    double elapsed = 0;
    auto reopen = [&](double rate, long frames) {
        driverRate = rate;
        preferred = frames;
        current->callbacks.asioMessage(kAsioBufferSizeChange, frames, nullptr, nullptr);
        current->callbacks.sampleRateDidChange(rate);
        current->Tick();
        const auto pending = ReadStats(h);
        Expect(!pending.device_sample_rate && !pending.device_buffer_frames, "Pending reset exposed a stale rate");
        Expect(CheckDeviceProgress(h, written, elapsed) == 0, "Pending reset exposed old lookahead");
        Expect(nsp_asio_service(h) == 0, "Supported stereo reset failed");
        const auto active = ReadStats(h);
        Expect(active.device_sample_rate == rate && active.device_buffer_frames == static_cast<uint32_t>(frames),
               "Reset did not adopt actual driver format");
        Expect(CheckDeviceProgress(h, written, elapsed) == (rate == 44100 ? 156u : 143u),
               "Reopened device did not update sinc lookahead");
    };
    auto render = [&](uint64_t count) {
        const double rate = driverRate;
        for (uint64_t start = 0; start < count; start += preferred) {
            Expect(nsp_asio_service(h) == 0, "Reopened stereo service failed");
            testClockNs = 1'000'000'000ULL + std::llround((elapsed + start / rate) * 1e9);
            current->Tick();
            for (long i = 0; i < preferred; ++i) {
                const auto f = start + i;
                const float sample = current->memory[2][i];
                Expect(current->memory[0][i] == -.5f * sample, "Stereo reset split channel phase");
                if (f >= count) Expect(sample == 0, "Reopened device emitted extra tail samples");
                // Exclude the 2 ms reset fade and the finite sinc input boundaries.
                const double time = elapsed + f / rate;
                if (f < count && f >= rate * .002 && time > .004 && time < .096)
                    Expect(std::abs(sample - tone(time)) < 1e-5, "Stereo reset lost the fractional source phase");
            }
        }
        written += count;
        elapsed += count / rate;
        CheckDeviceProgress(h, written, elapsed);
    };
    render(3 * 128);
    Expect(nsp_asio_hold(h, 1) == 0, "Stereo hold failed");
    current->Tick();
    CheckDeviceProgress(h, written, elapsed);
    Expect(nsp_asio_hold(h, 0) == 0, "Stereo resume failed");
    reopen(96000, 256);
    render(3 * 256);
    reopen(48000, 64);
    render(5 * 64);
    reopen(44100, 128);
    render(static_cast<uint64_t>(std::ceil((sourceFrames / 48000. - elapsed) * 44100)));
    const auto result = ReadStats(h);
    Expect(result.drained && !result.starvation_frames && result.source_frame == sourceFrames,
           "Rate changes truncated or replayed source PCM");
    Expect(nsp_asio_stop(h) == 0 && nsp_asio_close(&h) == 0 && opens == releases,
           "Stereo reopen cleanup failed");
    driverRate = 48000;
    testClockNs = 0;
}

void TestShortReopenTail(nsp_asio_config config) {
    config.flags = NSP_ASIO_BINAURAL_RATE | NSP_ASIO_REOPEN_ON_RESET;
    constexpr uint64_t frames = 16;
    const std::vector<float> pcm(2 * frames, .25f);
    for (uint64_t rate : {44100, 48000, 96000}) {
        nsp_asio_handle h{};
        config.device_sample_rate = double(rate);
        Expect(nsp_asio_open(&config, &h) == 0 && nsp_asio_start(h) == 0 &&
               nsp_asio_submit(h, 0, pcm.data(), frames) == 0 && nsp_asio_finish_input(h) == 0 &&
               nsp_asio_prime(h) == 0, "Short reopen setup failed");
        current->callbacks.asioMessage(kAsioResetRequest, 0, nullptr, nullptr);
        Expect(nsp_asio_service(h) == 0, "Short reopen failed");
        current->Tick();
        const auto count = (frames * rate + 47999) / 48000;
        CheckDeviceProgress(h, count, double(count) / rate);
        Expect(current->memory[0][count - 1] > 0 && ReadStats(h).drained, "Short reopen lost source PCM");
        for (uint64_t i = count; i < static_cast<uint64_t>(preferred); ++i)
            Expect(current->memory[0][i] == 0 && current->memory[2][i] == 0,
                   "Reopen ramp replayed the last sample into EOF padding");
        Expect(nsp_asio_stop(h) == 0 && nsp_asio_close(&h) == 0, "Short reopen cleanup failed");
    }
    driverRate = 48000;
}

void TestPacketPacedPrime(nsp_asio_config config) {
    // Match the owner's automatic prime policy. The first driver callback
    // can run immediately, and can beat a coincident 10 ms producer wake.
    constexpr uint32_t packetFrames = 480;
    constexpr uint64_t packetNs = 10'000'000;
    const std::vector<float> packet(2 * packetFrames, .125f);
    uint64_t starved = 0;
    for (double rate : {44100., 48000., 88200., 96000., 176400., 192000.}) {
        for (long size : {64L, 128L}) {
            for (double drift : {0., -.001, .001}) {
                config.device_sample_rate = rate;
                config.device_buffer_frames = size;
                config.flags = NSP_ASIO_BINAURAL_RATE | (drift ? NSP_ASIO_CLOCK_SYNC : 0u);
                nsp_asio_handle h{};
                Expect(nsp_asio_open(&config, &h) == 0 && nsp_asio_start(h) == 0,
                       "Packet-paced ASIO setup failed");
                const auto minimum = ReadStats(h).minimum_prime_frames;
                const auto prebuffer = minimum + packetFrames;
                Expect(minimum && prebuffer <= 3 * packetFrames, "ASIO auto-prime exceeded bounded prebuffer");
                uint64_t submitted = 0;
                auto feed = [&] {
                    Expect(nsp_asio_submit(h, submitted, packet.data(), packetFrames) == 0,
                           "Packet-paced ASIO submission failed");
                    submitted += packetFrames;
                };
                while (submitted < prebuffer) feed();
                Expect(nsp_asio_prime(h) == 0, "Packet-paced ASIO prime failed");
                uint64_t nextPacket = packetNs;
                const double deviceRate = rate * (1. + drift);
                for (uint64_t tick = 0; tick * size < 2 * deviceRate; ++tick) {
                    const uint64_t elapsed = std::llround(tick * size * 1e9 / deviceRate);
                    if (elapsed > nextPacket) {
                        feed();
                        nextPacket += packetNs;
                    }
                    Expect(nsp_asio_service(h) == 0, "Packet-paced ASIO service failed");
                    testClockNs = 1'000'000'000 + elapsed;
                    current->Tick(tick & 1);
                }
                const auto after = ReadStats(h);
                starved += after.starvation_frames;
                std::cout << "ASIO 10 ms packets at " << rate << " Hz/" << size
                          << ", " << drift * 1e6 << " ppm: prime=" << minimum
                          << ", starved=" << after.starvation_frames << "\n";
                Expect(nsp_asio_hold(h, 1) == 0 && nsp_asio_stop(h) == 0 && nsp_asio_close(&h) == 0,
                       "Packet-paced ASIO cleanup failed");
            }
        }
    }
    testClockNs = 0;
    driverRate = 48000;
    Expect(opens == releases && !starved, "ASIO auto-prime starved on 10 ms source cadence");
}

void TestStereoClockDrift(nsp_asio_config config) {
    config.flags = NSP_ASIO_BINAURAL_RATE | NSP_ASIO_CLOCK_SYNC;
    preferred = 256;
    constexpr uint32_t sourceFrames = 2 * 48000;
    const std::vector<float> silence(2 * sourceFrames);
    for (double rate : {44100., 48000., 96000.}) {
        config.device_sample_rate = rate;
        for (double drift : {-.001, .001}) {
            nsp_asio_handle h{};
            Expect(nsp_asio_open(&config, &h) == 0 && nsp_asio_start(h) == 0 &&
                   nsp_asio_submit(h, 0, silence.data(), sourceFrames) == 0 &&
                   nsp_asio_finish_input(h) == 0 && nsp_asio_prime(h) == 0, "Clock drift setup failed");
            const double physicalRate = rate * (1 + drift);
            for (uint64_t tick = 0; tick < 3 * rate / preferred && !ReadStats(h).drained; ++tick) {
                Expect(nsp_asio_service(h) == 0, "Clock drift service failed");
                testClockNs = 1'000'000'000ULL + std::llround(tick * preferred * 1e9 / physicalRate);
                current->Tick();
            }
            const auto result = ReadStats(h);
            Expect(result.drained && result.source_frame == sourceFrames && !result.starvation_frames,
                   "Clock drift failed to drain exactly");
            uint64_t written{};
            double seconds{};
            uint32_t lookahead{};
            Expect(nsp_asio_get_device_frames(h, &written, &seconds, &lookahead) == 0 &&
                   std::abs(seconds - written / rate) < 1e-12, "Silent PCM lost from device duration");
            const uint32_t expected = rate == 44100 ? 156u : rate == 48000 && drift < 0 ? 144u : 143u;
            Expect(lookahead == expected, "Sinc lookahead did not follow actual clock correction");
            const double uncorrected = 2 * rate / physicalRate;
            Expect(std::abs(written / physicalRate - 2) < .9 * std::abs(uncorrected - 2),
                   "Clock correction did not reduce physical duration error");
            std::cout << "Stereo " << rate << " Hz, clock " << drift * 1e6 << " ppm: "
                      << written << " PCM frames, simulated duration error "
                      << (written / physicalRate - 2) * 1000 << " ms\n";
            Expect(nsp_asio_stop(h) == 0 && nsp_asio_close(&h) == 0, "Clock drift cleanup failed");
        }
    }
    preferred = 128;
    driverRate = 48000;
    testClockNs = 0;
    Expect(opens == releases, "Clock drift leaked a driver");
}
}

int main(){
    try {
        LogStage("asio-c-api", "stage 1/8: ABI layout, config/thread guards, lifecycle, hold, EOF, and fault latch");
        Expect(nsp_asio_c_config_size()==sizeof(nsp_asio_config)&&nsp_asio_c_stats_size()==sizeof(nsp_asio_stats),"C/C++ structure mismatch");
        Expect(nsp_asio_abi_version()==1,"ABI version");
        uint32_t sources[]{1,0};int32_t physical[]{7,3};
        nsp_asio_config config{};config.struct_size=sizeof(config);config.abi_version=1;
        config.driver_id_utf8="asio:test";config.source_channels=2;config.output_channels=2;
        config.source_channel_indices=sources;config.physical_channels=physical;config.device_sample_rate=48000;
        nsp_asio_handle h=nullptr;
        auto invalid=config;invalid.abi_version=2;
        Expect(nsp_asio_c_open(&invalid,&h)==NSP_ASIO_INVALID&&!h&&opens==0,"Version rejection opened driver");
        invalid=config;invalid.flags=16;
        Expect(nsp_asio_c_open(&invalid,&h)==NSP_ASIO_INVALID&&!h,"Unknown config flags accepted");
        int32_t mtaResult=0;
        std::thread mta([&]{
            const auto initialized=CoInitializeEx(nullptr,COINIT_MULTITHREADED);
            nsp_asio_handle rejected=nullptr;
            mtaResult=nsp_asio_open(&config,&rejected);
            if(rejected){nsp_asio_stop(rejected);nsp_asio_close(&rejected);mtaResult=0;}
            if(SUCCEEDED(initialized))CoUninitialize();
        });mta.join();
        Expect(mtaResult==NSP_ASIO_DEVICE_ERROR&&opens==0,"MTA caller reached driver activation");
        Expect(nsp_asio_c_open(&config,&h)==0&&h,"C caller open failed");
        const auto apartmentCheck=CoInitializeEx(nullptr,COINIT_APARTMENTTHREADED);
        Expect(apartmentCheck==S_FALSE,"ASIO owner is not an initialized STA");
        if(SUCCEEDED(apartmentCheck))CoUninitialize();
        Expect(nsp_asio_open(&config,&h)==NSP_ASIO_STATE&&h,"Repeated open lost handle");
        sources[0]=31;physical[0]=31; // The module must already own config copies.
        Expect(current->buffers[0].channelNum==7,"Config lifetime leaked across ABI");
        Expect(nsp_asio_service(h)==NSP_ASIO_STATE,"Service before start accepted");
        Expect(nsp_asio_prime(h)==NSP_ASIO_STATE,"Prime before start accepted");
        Expect(nsp_asio_start(h)==0,"Start failed");current->Tick();
        nsp_asio_stats stats{};stats.struct_size=sizeof(stats);
        Expect(nsp_asio_get_stats(h,&stats)==0&&!stats.primed&&stats.source_frame==0,"Silent start advanced source");
        Expect(nsp_asio_close(&h)==NSP_ASIO_STATE&&h,"Close released active device");
        int32_t otherThread=0;
        std::thread foreign([&]{otherThread=nsp_asio_start(h);});foreign.join();
        Expect(otherThread==NSP_ASIO_STATE,"Foreign thread was not rejected");
        std::vector<float> samples(8192);
        for(std::size_t i=0;i<4096;++i){samples[i*2]=.125f;samples[i*2+1]=-.25f;}
        Expect(nsp_asio_submit(h,1,samples.data(),4096)==NSP_ASIO_INVALID,"Frame gap accepted");
        samples[0]=std::numeric_limits<float>::quiet_NaN();
        Expect(nsp_asio_submit(h,0,samples.data(),4096)==NSP_ASIO_INVALID,"Nonfinite PCM accepted");
        Expect(nsp_asio_get_stats(h,&stats)==0&&!stats.faulted&&stats.submitted_frames==0,"NaN submit faulted handle or advanced timeline");
        samples[0]=std::numeric_limits<float>::infinity();
        Expect(nsp_asio_submit(h,0,samples.data(),4096)==NSP_ASIO_INVALID,"Infinite PCM accepted");
        Expect(nsp_asio_get_stats(h,&stats)==0&&!stats.faulted&&stats.submitted_frames==0,"Inf submit faulted handle or advanced timeline");
        samples[0]=.125f;
        Expect(nsp_asio_submit(h,0,samples.data(),4096)==0,"PCM submit failed");
        std::fill(samples.begin(),samples.end(),0); // Caller may reuse immediately.
        Expect(nsp_asio_prime(h)==0&&nsp_asio_prime(h)==NSP_ASIO_STATE,"Prime lifecycle failed");
        Expect(nsp_asio_get_stats(h,&stats)==0,"Hold stats failed");
        const auto heldSource=stats.source_frame;
        const auto heldStarvation=stats.starvation_frames;
        Expect(nsp_asio_hold(h,1)==0,"Hold failed");
        for(unsigned i=0;i<3;++i)current->Tick();
        Expect(nsp_asio_get_stats(h,&stats)==0&&stats.source_frame==heldSource&&stats.starvation_frames==heldStarvation,"Hold advanced source or counted starvation");
        for(float v:current->memory[0])Expect(v==0,"Held callback did not emit silence");
        Expect(nsp_asio_hold(h,0)==0,"Resume failed");
        for(unsigned i=0;i<4;++i){Expect(nsp_asio_service(h)==0,"Service failed");current->Tick();}
        Expect(current->memory[0].back()==-.25f&&current->memory[2].back()==.125f,"Copied PCM mapping failed");
        Expect(nsp_asio_finish_input(h)==0,"EOF failed");
        Expect(nsp_asio_submit(h,4096,samples.data(),1)==NSP_ASIO_STATE,"Submit after EOF accepted");
        const auto priorOpens=opens;
        current->callbacks.asioMessage(kAsioResetRequest,0,nullptr,nullptr);
        Expect(nsp_asio_service(h)==NSP_ASIO_DEVICE_ERROR&&opens==priorOpens,"Reset automatically reopened driver");
        char message[8]{};Expect(nsp_asio_last_error(message,sizeof(message))>sizeof(message)&&message[7]==0,"Error copy-out failed");
        Expect(nsp_asio_get_stats(h,&stats)==0&&stats.faulted,"Driver fault not latched");
        Expect(nsp_asio_service(h)==NSP_ASIO_STATE,"Faulted device continued");
        CheckMutedFault(h);
        Expect(nsp_asio_stop(h)==0,"Stop failed");
        Expect(nsp_asio_start(h)==NSP_ASIO_STATE,"Stopped device restarted");
        Expect(nsp_asio_close(&h)==0&&!h&&opens==releases,"Close failed or leaked");
        Expect(nsp_asio_close(&h)==0,"Null close not idempotent");
        sources[0]=1;physical[0]=7;failCreate=1;
        Expect(nsp_asio_c_open(&config,&h)==NSP_ASIO_DEVICE_ERROR&&!h&&opens==releases,"Open failure leaked driver");
        failCreate=0;
        Expect(nsp_asio_c_open(&config,&h)==0&&nsp_asio_close(&h)==0,"Failed open poisoned later open");
        LogStage("asio-c-api", "stereo: exact rates, empty/short EOF, fractional reopen, and +/-1000 ppm clocks");
        TestServiceWait(config);
        TestSignalWakeAndZeroAllocStats(config);
        TestFrozenQueueStop(config);
        TestBinauralRates(config);
        TestStereoEof(config);
        TestStereoReopen(config);
        TestStereoClockDrift(config);
        TestPacketPacedPrime(config);
        TestShortReopenTail(config);
        LogStage("asio-c-api", "stage 2/8: 12-channel 7.1.4 480-frame continuity, prime, drain, and cleanup");
        // NSP's existing writer hands off 480-frame, 12-channel interleaved PCM.
        uint32_t layout[]{11,10,9,8,7,6,5,4,3,2,1,0};
        int32_t ports[]{0,2,4,6,8,10,12,14,16,18,20,22};
        config.source_channels=12;config.output_channels=12;
        config.source_channel_indices=layout;config.physical_channels=ports;
        Expect(nsp_asio_open(&config,&h)==0&&nsp_asio_start(h)==0,"714 open/start failed");
        Expect(nsp_asio_get_stats(h,&stats)==0,"714 stats failed");
        const uint32_t blocks=(stats.minimum_prime_frames+479)/480+2;
        std::vector<float> block(480*12);
        for(unsigned f=0;f<480;++f)for(unsigned c=0;c<12;++c)block[f*12+c]=float(c+1)/4.f;
        for(uint32_t b=0;b<blocks;++b)
            Expect(nsp_asio_submit(h,uint64_t(b)*480,block.data(),480)==0,"480-frame continuity failed");
        Expect(nsp_asio_get_stats(h,&stats)==0&&stats.submitted_frames==uint64_t(blocks)*480,"Source frame unit mismatch");
        const auto submitted=stats.submitted_frames;
        Expect(nsp_asio_submit(h,submitted+1,block.data(),480)==NSP_ASIO_INVALID,"714 frame gap accepted");
        Expect(nsp_asio_get_stats(h,&stats)==0&&stats.submitted_frames==submitted,"Rejected frame advanced timeline");
        current->Tick();
        Expect(nsp_asio_get_stats(h,&stats)==0&&stats.source_frame==0&&!stats.primed,"714 silent start consumed data");
        Expect(nsp_asio_prime(h)==0,"714 prime failed");
        bool observed=false;
        for(unsigned tick=0;tick<64&&!observed;++tick){
            Expect(nsp_asio_service(h)==0,"714 service failed");current->Tick();
            if(current->memory[0].back()!=0){
                for(unsigned c=0;c<12;++c){
                    Expect(current->buffers[c].channelNum==ports[c],"714 physical port mismatch");
                    Expect(current->memory[c*2].back()==float(layout[c]+1)/4.f,"714 PCM mapping or float passthrough mismatch");
                }
                observed=true;
            }
        }
        Expect(observed,"714 PCM not observed");
        Expect(nsp_asio_finish_input(h)==0,"714 EOF failed");
        bool drained=false;
        for(unsigned tick=0;tick<128;++tick){
            Expect(nsp_asio_service(h)==0,"714 EOF service failed");current->Tick();
            Expect(nsp_asio_get_stats(h,&stats)==0,"714 EOF stats failed");
            if(stats.drained){drained=true;break;}
        }
        Expect(drained,"714 EOF did not drain");
        Expect(nsp_asio_stop(h)==0&&nsp_asio_close(&h)==0&&!h&&opens==releases,"714 lifecycle leaked");
        LogStage("asio-c-api", "stage 3/8: 12-channel format transition (48k/128 -> 96k/256) and bounded reset loop");
        // Format transition test: 12-channel 7.1.4 with NSP_ASIO_REOPEN_ON_RESET
        // transitioning from 48 kHz / 128 frames to 96 kHz / 256 frames.
        {
            driverRate=48000;preferred=128;failStop=0;
            auto resetConfig=config;
            resetConfig.device_sample_rate=48000;
            resetConfig.device_buffer_frames=128;
            resetConfig.flags=NSP_ASIO_REOPEN_ON_RESET;
            Expect(nsp_asio_open(&resetConfig,&h)==NSP_ASIO_OK&&h,"Reset recovery open failed");
            Expect(nsp_asio_start(h)==NSP_ASIO_OK,"Reset recovery start failed");
            constexpr double kTwoPi=6.28318530717958647692;
            uint64_t nextFrame=0;
            auto submitSineBlocks=[&](uint32_t count){
                std::vector<float> sine(480*12);
                for(uint32_t b=0;b<count;++b){
                    for(uint32_t f=0;f<480;++f){
                        const float sample=static_cast<float>(0.5*std::sin(kTwoPi*1000.0*static_cast<double>(nextFrame+f)/48000.0));
                        for(uint32_t c=0;c<12;++c)sine[f*12+c]=sample;
                    }
                    Expect(nsp_asio_submit(h,nextFrame,sine.data(),480)==NSP_ASIO_OK,"Sine submit failed");
                    nextFrame+=480;
                }
            };
            submitSineBlocks(12);
            Expect(nsp_asio_prime(h)==NSP_ASIO_OK,"Reset recovery prime failed");
            for(unsigned tick=0;tick<4;++tick){
                Expect(nsp_asio_service(h)==NSP_ASIO_OK,"Pre-reset service failed");
                current->Tick();
            }
            Expect(nsp_asio_get_stats(h,&stats)==NSP_ASIO_OK,"Pre-reset stats failed");
            const double sourceBeforeReset=stats.source_frame;
            const int opensBeforeReset=opens;
            preferred=256;
            driverRate=96000;
            Expect(current->callbacks.asioMessage(kAsioBufferSizeChange,256,nullptr,nullptr)==1,"Buffer size change rejected");
            current->callbacks.sampleRateDidChange(96000);
            Expect(current->callbacks.asioMessage(kAsioResetRequest,0,nullptr,nullptr)==1,"Reset request rejected");
            // Callback while pending bit 1 is set must output silence.
            current->Tick();
            for(unsigned c=0;c<12;++c)for(float v:current->memory[c*2])Expect(v==0.f,"Callback during pending reset was not silent");
            const auto recoveryStart=std::chrono::steady_clock::now();
            Expect(nsp_asio_service(h)==NSP_ASIO_OK,"Format transition service failed");
            const auto recoveryMs=std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now()-recoveryStart).count();
            Expect(recoveryMs<200,"Format transition recovery exceeded 200 ms");
            Expect(opens==opensBeforeReset+1,"Format transition did not reopen driver");
            Expect(nsp_asio_get_stats(h,&stats)==NSP_ASIO_OK,"Post-reset stats failed");
            Expect(stats.device_sample_rate==96000.0&&stats.device_buffer_frames==256,"New format not adopted");
            Expect(std::isfinite(stats.source_frame)&&stats.source_frame>=sourceBeforeReset,"Source frame regressed after reset");
            double prevSource=stats.source_frame;
            bool resumedAudio=false;
            for(unsigned tick=0;tick<4;++tick){
                Expect(nsp_asio_service(h)==NSP_ASIO_OK,"Post-reset service failed");
                current->Tick();
                Expect(current->memory[0].size()==256,"Reopened buffer size mismatch");
                for(unsigned c=0;c<12;++c){
                    for(float v:current->memory[c*2]){
                        Expect(std::isfinite(v)&&std::abs(v)<=1.0f,"Post-reset sample NaN or clipped");
                        if(std::abs(v)>1e-3f)resumedAudio=true;
                    }
                }
                Expect(nsp_asio_get_stats(h,&stats)==NSP_ASIO_OK,"Post-reset tick stats failed");
                Expect(std::isfinite(stats.source_frame)&&stats.source_frame>=prevSource,"Source frame non-monotonic after reset");
                prevSource=stats.source_frame;
            }
            Expect(resumedAudio,"Audio did not resume after format transition");
            // Verify bounded consecutive automatic resets (3 allowed within 5s, 4th fails).
            for(int r=0;r<2;++r){
                current->callbacks.asioMessage(kAsioResetRequest,0,nullptr,nullptr);
                Expect(nsp_asio_service(h)==NSP_ASIO_OK,"Reset within bound failed");
            }
            current->callbacks.asioMessage(kAsioResetRequest,0,nullptr,nullptr);
            Expect(nsp_asio_service(h)==NSP_ASIO_DEVICE_ERROR,"Reset loop bound did not trip on 4th reset");
            CheckMutedFault(h);
            Expect(nsp_asio_stop(h)==NSP_ASIO_OK&&nsp_asio_close(&h)==NSP_ASIO_OK&&!h&&opens==releases,"Reset recovery cleanup leaked");
            driverRate=48000;preferred=128;
        }
        LogStage("asio-c-api", "stage 4/8: faulted stop recovery, scheduling reset, reopen, and sample format checks");
        // Faulted stop and reopen test: IASIO::stop() returns ASE_HWMalfunction.
        {
            driverRate=48000;preferred=128;failStop=0;
            auto faultConfig=config;
            faultConfig.device_sample_rate=48000;
            faultConfig.device_buffer_frames=128;
            faultConfig.flags=NSP_ASIO_REOPEN_ON_RESET;
            Expect(nsp_asio_open(&faultConfig,&h)==NSP_ASIO_OK&&h,"Faulted stop test open failed");
            Expect(nsp_asio_start(h)==NSP_ASIO_OK,"Faulted stop test start failed");
            constexpr double kTwoPi=6.28318530717958647692;
            std::vector<float> sine(480*12);
            for(uint32_t f=0;f<480;++f){
                const float sample=static_cast<float>(0.5*std::sin(kTwoPi*1000.0*static_cast<double>(f)/48000.0));
                for(uint32_t c=0;c<12;++c)sine[f*12+c]=sample;
            }
            Expect(nsp_asio_submit(h,0,sine.data(),480)==NSP_ASIO_OK,"Faulted stop test submit failed");
            Expect(nsp_asio_prime(h)==NSP_ASIO_OK,"Faulted stop test prime failed");
            for(unsigned tick=0;tick<2;++tick){
                Expect(nsp_asio_service(h)==NSP_ASIO_OK,"Faulted stop test service failed");
                current->Tick();
            }
            // Drain ring before enabling failStop so Stop() does not wait for callbacks.
            for(unsigned tick=0;tick<4;++tick)current->Tick();
            failStop=1;
            Expect(nsp_asio_stop(h)==NSP_ASIO_DEVICE_ERROR,"Faulted stop did not report device error");
            Expect(nsp_asio_get_stats(h,&stats)==NSP_ASIO_OK&&stats.faulted&&stats.stopped&&!stats.started,"Faulted stop did not clear started state");
            Expect(nsp_asio_close(&h)==NSP_ASIO_OK&&!h&&opens==releases,"Faulted close leaked handle or singleton");
            failStop=0;
            // Fresh open and playback cycle must succeed immediately.
            Expect(nsp_asio_open(&faultConfig,&h)==NSP_ASIO_OK&&h,"Reopen after faulted close failed");
            Expect(nsp_asio_start(h)==NSP_ASIO_OK,"Restart after faulted close failed");
            Expect(nsp_asio_submit(h,0,sine.data(),480)==NSP_ASIO_OK,"Resubmit after faulted close failed");
            Expect(nsp_asio_prime(h)==NSP_ASIO_OK,"Reprime after faulted close failed");
            Expect(nsp_asio_service(h)==NSP_ASIO_OK,"Reservice after faulted close failed");
            current->Tick();
            bool freshAudio=false;
            for(float v:current->memory[0])if(std::abs(v)>1e-3f)freshAudio=true;
            Expect(freshAudio,"Fresh session after faulted close did not produce audio");
            Expect(nsp_asio_stop(h)==NSP_ASIO_OK&&nsp_asio_close(&h)==NSP_ASIO_OK&&!h&&opens==releases,"Fresh session cleanup leaked");
        }
        // Injected stop error must clear started state, reset scheduling, allow close and reopen.
        Expect(nsp_asio_open(&config,&h)==0&&h,"Stop-fault open failed");
        Expect(nsp_asio_start(h)==0,"Stop-fault start failed");
        Expect(nsp_asio_test_has_scheduling(h)==1,"Scheduling not active before stop fault");
        failStop=1;
        const auto stopsBeforeFault=stops;
        Expect(nsp_asio_stop(h)==NSP_ASIO_DEVICE_ERROR,"Injected stop error was hidden");
        char stopError[128]{};
        Expect(nsp_asio_last_error(stopError,sizeof(stopError))>1&&std::strstr(stopError,"stop")!=nullptr,"Stop error detail missing");
        Expect(nsp_asio_get_stats(h,&stats)==0&&!stats.started&&stats.stopped&&stats.faulted,"Stop fault left started or unstopped");
        Expect(nsp_asio_test_has_scheduling(h)==0,"Scheduling leaked after failed stop");
        Expect(nsp_asio_stop(h)==0&&stops==stopsBeforeFault+1,"Repeated stop after fault not idempotent");
        Expect(nsp_asio_close(&h)==0&&!h&&opens==releases,"Close failed or leaked after stop error");
        Expect(nsp_asio_close(&h)==0&&!h,"Repeated close after fault was not idempotent");
        failStop=0;
        Expect(nsp_asio_open(&config,&h)==0&&h&&nsp_asio_start(h)==0,"Reopen after stop error failed");
        current->callbacks.asioMessage(kAsioResetRequest,0,nullptr,nullptr);
        Expect(nsp_asio_service(h)==NSP_ASIO_DEVICE_ERROR,"Faulted device service did not fail");
        Expect(nsp_asio_close(&h)==0&&!h&&opens==releases,"Close rejected faulted device");
        Expect(nsp_asio_open(&config,&h)==0&&h&&nsp_asio_stop(h)==0&&nsp_asio_close(&h)==0&&!h&&opens==releases,"Reopen after faulted close failed");
        float floating{};std::int16_t integer{};
        spatial::WriteAsioSample(&floating,ASIOSTFloat32LSB,2.5);
        Expect(floating==2.5f,"Float format silently limited output");
        spatial::WriteAsioSample(&integer,ASIOSTInt16LSB,2.5);
        Expect(integer==32767,"Integer format did not saturate");
        // Verify AsioPcmRing::PopBatch() wrap-around, partial reads, and position fidelity.
        {
            constexpr std::size_t kCap = 10;
            constexpr std::size_t kCh = 4;
            spatial::AsioPcmRing ring(kCap, kCh);
            std::vector<float> batch(kCap * kCh, -999.f);
            std::vector<double> pos(kCap, -999.0);
            Expect(ring.PopBatch(batch.data(), pos.data(), kCap) == 0, "Empty ring PopBatch returned nonzero");
            Expect(ring.PopBatch(batch.data(), pos.data(), 0) == 0, "Zero maxFrames PopBatch returned nonzero");
            auto pushSeq = [&](std::size_t seq) {
                float frame[kCh];
                for (std::size_t c = 0; c < kCh; ++c) frame[c] = static_cast<float>(seq * 10 + c);
                Expect(ring.Push(frame, static_cast<double>(seq) * 0.5 + 1.0), "Ring Push failed in PopBatch test");
            };
            for (std::size_t i = 0; i < 7; ++i) pushSeq(i);
            Expect(ring.PopBatch(batch.data(), pos.data(), 5) == 5 && ring.Available() == 2,
                   "Initial PopBatch count mismatch");
            for (std::size_t f = 0; f < 5; ++f) {
                Expect(pos[f] == static_cast<double>(f) * 0.5 + 1.0, "Initial PopBatch position mismatch");
                for (std::size_t c = 0; c < kCh; ++c)
                    Expect(batch[f * kCh + c] == static_cast<float>(f * 10 + c), "Initial PopBatch sample mismatch");
            }
            for (std::size_t i = 7; i < 15; ++i) pushSeq(i);
            Expect(ring.Available() == kCap && ring.Free() == 0, "Ring not full before wrap PopBatch");
            Expect(ring.PopBatch(batch.data(), pos.data(), 8) == 8 && ring.Available() == 2,
                   "Wrapped PopBatch count mismatch");
            for (std::size_t f = 0; f < 8; ++f) {
                const std::size_t seq = 5 + f;
                Expect(pos[f] == static_cast<double>(seq) * 0.5 + 1.0, "Wrapped PopBatch position mismatch");
                for (std::size_t c = 0; c < kCh; ++c)
                    Expect(batch[f * kCh + c] == static_cast<float>(seq * 10 + c), "Wrapped PopBatch sample mismatch");
            }
            Expect(ring.PopBatch(batch.data(), pos.data(), 6) == 2 && ring.Available() == 0,
                   "Partial PopBatch count mismatch");
            for (std::size_t f = 0; f < 2; ++f) {
                const std::size_t seq = 13 + f;
                Expect(pos[f] == static_cast<double>(seq) * 0.5 + 1.0, "Partial PopBatch position mismatch");
                for (std::size_t c = 0; c < kCh; ++c)
                    Expect(batch[f * kCh + c] == static_cast<float>(seq * 10 + c), "Partial PopBatch sample mismatch");
            }
        }
        // Verify AsioPcmRing::PushBatch() wrap-around, partial fills, and position fidelity.
        {
            constexpr std::size_t kCap = 10;
            constexpr std::size_t kCh = 4;
            spatial::AsioPcmRing ring(kCap, kCh);
            std::vector<float> inBatch(kCap * kCh);
            std::vector<double> inPos(kCap);
            std::vector<float> outBatch(kCap * kCh, -999.f);
            std::vector<double> outPos(kCap, -999.0);
            Expect(ring.PushBatch(inBatch.data(), inPos.data(), 0) == 0, "Zero count PushBatch returned nonzero");
            Expect(ring.PushBatch(nullptr, inPos.data(), 2) == 0, "Null frames PushBatch returned nonzero");
            Expect(ring.PushBatch(inBatch.data(), nullptr, 2) == 0, "Null positions PushBatch returned nonzero");
            auto fillSeq = [&](std::size_t startSeq, std::size_t count) {
                for (std::size_t f = 0; f < count; ++f) {
                    const std::size_t seq = startSeq + f;
                    inPos[f] = static_cast<double>(seq) * 0.25 + 2.0;
                    for (std::size_t c = 0; c < kCh; ++c)
                        inBatch[f * kCh + c] = static_cast<float>(seq * 100 + c);
                }
            };
            // Push 6 frames without wrapping, then pop 4 so write index is 6 and free is 8.
            fillSeq(0, 6);
            Expect(ring.PushBatch(inBatch.data(), inPos.data(), 6) == 6 && ring.Available() == 6 && ring.Free() == 4,
                   "Initial PushBatch count mismatch");
            Expect(ring.PopBatch(outBatch.data(), outPos.data(), 4) == 4 && ring.Available() == 2,
                   "Pre-wrap PopBatch count mismatch");
            // Push 7 frames across the wrap boundary (6..10 and 0..3): 2 + 7 = 9 frames available.
            fillSeq(6, 7);
            Expect(ring.PushBatch(inBatch.data(), inPos.data(), 7) == 7 && ring.Available() == 9 && ring.Free() == 1,
                   "Wrapped PushBatch count mismatch");
            // Attempt to push 4 frames when only 1 slot is free: must partially accept exactly 1 frame.
            fillSeq(13, 4);
            Expect(ring.PushBatch(inBatch.data(), inPos.data(), 4) == 1 && ring.Available() == kCap && ring.Free() == 0,
                   "Partial PushBatch count mismatch");
            // Ring is now full: PushBatch must return 0 without mutating contents.
            fillSeq(100, 3);
            Expect(ring.PushBatch(inBatch.data(), inPos.data(), 3) == 0 && ring.Available() == kCap,
                   "Full ring PushBatch accepted frames");
            // Drain all 10 frames (sequences 4..13) and verify exact sample and position parity.
            Expect(ring.PopBatch(outBatch.data(), outPos.data(), kCap) == kCap && ring.Available() == 0,
                   "Post-PushBatch PopBatch count mismatch");
            for (std::size_t f = 0; f < kCap; ++f) {
                const std::size_t seq = 4 + f;
                Expect(outPos[f] == static_cast<double>(seq) * 0.25 + 2.0, "PushBatch position mismatch");
                for (std::size_t c = 0; c < kCh; ++c)
                    Expect(outBatch[f * kCh + c] == static_cast<float>(seq * 100 + c), "PushBatch sample mismatch");
            }
        }
        // Verify byte-for-byte parity between ResolveAsioChannelWriter() and WriteAsioSample()
        // across all ASIO PCM formats, NaN/Inf/-0.0, clamping, and 16-bit TPDF dither.
        {
            constexpr long kAllAsioFormats[] = {
                ASIOSTInt16MSB, ASIOSTInt24MSB, ASIOSTInt32MSB, ASIOSTFloat32MSB, ASIOSTFloat64MSB,
                ASIOSTInt32MSB16, ASIOSTInt32MSB18, ASIOSTInt32MSB20, ASIOSTInt32MSB24,
                ASIOSTInt16LSB, ASIOSTInt24LSB, ASIOSTInt32LSB, ASIOSTFloat32LSB, ASIOSTFloat64LSB,
                ASIOSTInt32LSB16, ASIOSTInt32LSB18, ASIOSTInt32LSB20, ASIOSTInt32LSB24,
            };
            std::vector<float> testSamples = {
                std::numeric_limits<float>::quiet_NaN(),
                std::numeric_limits<float>::infinity(),
                -std::numeric_limits<float>::infinity(),
                -0.0f, 0.0f, 1e-30f, -1e-30f,
                -3.5f, -2.0f, -1.5f, -1.0f, -0.99999994f, -0.5f, -0.25f,
                -1.0f / 65536.0f, 1.0f / 65536.0f, 3.0f / 65536.0f, -3.0f / 65536.0f,
                0.49999994f / 32768.0f, -0.49999994f / 32768.0f,
                1.0f / 16777216.0f, -1.0f / 16777216.0f,
                0.25f, 0.5f, 0.99999994f, 1.0f, 1.5f, 2.0f, 3.5f,
            };
            for (int i = 0; i < 64; ++i) {
                testSamples.push_back(static_cast<float>(1.2 * std::sin(0.173 * i) + 0.05 * std::cos(1.91 * i)));
            }
            constexpr std::size_t kStride = 5;
            constexpr std::size_t kChan = 2;
            const std::size_t nFrames = testSamples.size();
            std::vector<float> interleaved(nFrames * kStride, 0.12345f);
            for (std::size_t f = 0; f < nFrames; ++f) interleaved[f * kStride + kChan] = testSamples[f];
            for (long fmt : kAllAsioFormats) {
                const int sampleBytes = spatial::AsioSampleBytes(fmt);
                const auto writer = spatial::ResolveAsioChannelWriter(fmt);
                Expect(writer != nullptr, "ResolveAsioChannelWriter returned null");
                for (bool useDither : {false, true}) {
                    std::vector<unsigned char> expected(nFrames * static_cast<std::size_t>(sampleBytes), 0xA5);
                    std::vector<unsigned char> actual(nFrames * static_cast<std::size_t>(sampleBytes), 0x5A);
                    std::uint64_t expDither = spatial::TpdfChannelSeed(3);
                    std::uint64_t actDither = spatial::TpdfChannelSeed(3);
                    for (std::size_t f = 0; f < nFrames; ++f) {
                        spatial::WriteAsioSample(
                            expected.data() + f * static_cast<std::size_t>(sampleBytes),
                            fmt, interleaved[f * kStride + kChan],
                            useDither ? &expDither : nullptr);
                    }
                    writer(actual.data(), interleaved.data() + kChan, kStride, nFrames,
                           useDither ? &actDither : nullptr);
                    Expect(expected == actual, "ResolveAsioChannelWriter byte parity mismatch");
                    Expect(expDither == actDither, "ResolveAsioChannelWriter dither state mismatch");
                }
            }
            // Verify specialized float writers preserve headroom above +/-1.0.
            {
                const float headroom[2] = {-2.5f, 2.5f};
                float f32Out[2]{};
                double f64Out[2]{};
                spatial::ResolveAsioChannelWriter(ASIOSTFloat32LSB)(f32Out, headroom, 1, 2, nullptr);
                Expect(f32Out[0] == -2.5f && f32Out[1] == 2.5f, "Float32LSB writer did not preserve headroom");
                spatial::ResolveAsioChannelWriter(ASIOSTFloat64LSB)(f64Out, headroom, 1, 2, nullptr);
                Expect(f64Out[0] == -2.5 && f64Out[1] == 2.5, "Float64LSB writer did not preserve headroom");
            }
        }
        LogStage("asio-c-api", "stage 5/8: prime/hold signal tests, concurrent start-then-prime handoff, and 16-bit hold silence");
        {
            std::vector<float> sinePcm(16384 * 2);
            for (std::uint64_t f = 0; f < 16384; ++f) {
                const float s = asio_test::SineAt48k(f);
                sinePcm[f * 2] = s;
                sinePcm[f * 2 + 1] = -s;
            }
            uint32_t sineSources[]{0, 1};
            int32_t sinePhysical[]{0, 1};
            for (double rate : {48000., 96000.}) {
                const unsigned rampFrames = static_cast<unsigned>(std::lround(rate * 0.002));
                Expect(rampFrames == (rate == 48000. ? 96U : 192U), "Unexpected C API 2ms ramp length");
                for (long bufFrames : {64L, 128L, 256L}) {
                    preferred = bufFrames;
                    driverRate = rate;
                    nsp_asio_config cfg{};
                    cfg.struct_size = sizeof(cfg);
                    cfg.abi_version = 1;
                    cfg.driver_id_utf8 = "asio:test";
                    cfg.source_channels = 2;
                    cfg.output_channels = 2;
                    cfg.source_channel_indices = sineSources;
                    cfg.physical_channels = sinePhysical;
                    cfg.device_buffer_frames = static_cast<int32_t>(bufFrames);
                    cfg.device_sample_rate = rate;
                    // 1. Prime-then-start through C API (pre-start prime allowed once PCM is submitted).
                    {
                        nsp_asio_handle sh = nullptr;
                        Expect(nsp_asio_open(&cfg, &sh) == 0 && sh, "C API prime-then-start open failed");
                        Expect(nsp_asio_prime(sh) == NSP_ASIO_STATE, "C API empty-queue pre-start prime accepted");
                        Expect(nsp_asio_submit(sh, 0, sinePcm.data(), 8192) == 0, "C API prime-then-start submit failed");
                        Expect(nsp_asio_prime(sh) == 0, "C API pre-start prime rejected");
                        Expect(nsp_asio_prime(sh) == NSP_ASIO_STATE, "C API duplicate pre-start prime accepted");
                        Expect(nsp_asio_start(sh) == 0, "C API prime-then-start start failed");
                        for (unsigned tick = 0; tick < 4; ++tick) {
                            Expect(nsp_asio_service(sh) == 0, "C API prime-then-start service failed");
                            current->Tick(tick & 1);
                            const auto& ch0 = current->memory[tick & 1];
                            const auto& ch1 = current->memory[2 + (tick & 1)];
                            for (long f = 0; f < bufFrames; ++f) {
                                const auto outIdx = static_cast<std::uint64_t>(tick) * bufFrames + f;
                                const float exp = asio_test::ExpectedSine(outIdx, rate);
                                Expect(std::abs(ch0[f] - exp) < 1e-5f && std::abs(ch1[f] + exp) < 1e-5f,
                                       "C API prime-then-start sine mismatch");
                            }
                        }
                        nsp_asio_stats st{}; st.struct_size = sizeof(st);
                        Expect(nsp_asio_get_stats(sh, &st) == 0 && st.starvation_frames == 0 && st.primed && st.started,
                               "C API prime-then-start stats mismatch");
                        DrainStereoReserve(sh, false);
                        Expect(nsp_asio_stop(sh) == 0 && nsp_asio_close(&sh) == 0 && !sh, "C API prime-then-start cleanup failed");
                    }
                    // 2. Start-then-prime with concurrent BufferSwitch during nsp_asio_prime.
                    {
                        nsp_asio_handle sh = nullptr;
                        Expect(nsp_asio_open(&cfg, &sh) == 0 && sh, "C API start-then-prime open failed");
                        Expect(nsp_asio_start(sh) == 0, "C API start-then-prime start failed");
                        Expect(nsp_asio_submit(sh, 0, sinePcm.data(), 8192) == 0, "C API start-then-prime submit failed");
                        struct CApiPrimeAdapter {
                            nsp_asio_handle sh;
                            void prime() const {
                                Expect(nsp_asio_prime(sh) == 0, "C API start-then-prime prime failed");
                            }
                            asio_test::ConcurrentPrimeStats stats() const {
                                nsp_asio_stats s{}; s.struct_size = sizeof(s);
                                const bool ok = (nsp_asio_get_stats(sh, &s) == 0);
                                return {ok, s.callbacks, s.starvation_frames};
                            }
                        };
                        asio_test::RunConcurrentPrimeHandoff(rate, bufFrames, "C API", CApiPrimeAdapter{sh});
                        DrainStereoReserve(sh, false);
                        Expect(nsp_asio_stop(sh) == 0 && nsp_asio_close(&sh) == 0 && !sh, "C API start-then-prime cleanup failed");
                    }
                    // 3. Mid-sine nsp_asio_hold(1) / nsp_asio_hold(0) ramp continuity and zero-drift resume.
                    {
                        nsp_asio_handle sh = nullptr;
                        Expect(nsp_asio_open(&cfg, &sh) == 0 && sh, "C API hold test open failed");
                        Expect(nsp_asio_submit(sh, 0, sinePcm.data(), 16384) == 0, "C API hold test submit failed");
                        Expect(nsp_asio_prime(sh) == 0 && nsp_asio_start(sh) == 0, "C API hold test prime/start failed");
                        struct CApiHoldAdapter {
                            nsp_asio_handle sh;
                            nsp_asio_stats getStats() const {
                                nsp_asio_stats s{}; s.struct_size = sizeof(s);
                                Expect(nsp_asio_get_stats(sh, &s) == 0, "C API hold stats failed");
                                return s;
                            }
                            void service(const char* msg) const {
                                Expect(nsp_asio_service(sh) == 0, msg);
                            }
                            void hold(bool enabled) const {
                                Expect(nsp_asio_hold(sh, enabled ? 1u : 0u) == 0,
                                       enabled ? "C API hold(1) failed" : "C API hold(0) failed");
                            }
                            std::uint64_t starvationFrames() const { return getStats().starvation_frames; }
                            std::uint64_t bufferedFrames() const { return getStats().buffered_source_frames; }
                            std::uint64_t submittedFrames() const { return getStats().submitted_frames; }
                        };
                        asio_test::RunMidSineHoldRamp(rate, bufFrames, rampFrames, CApiHoldAdapter{sh});
                        DrainStereoReserve(sh, false);
                        Expect(nsp_asio_stop(sh) == 0 && nsp_asio_close(&sh) == 0 && !sh, "C API hold test cleanup failed");
                    }
                }
            }
            preferred = 128;
            driverRate = 48000;
            // 4. 16-bit ASIO output: pre-prime and steady hold silence stay exact zero (no TPDF dither),
            //    while hold entry/exit ramp segments use normal 16-bit output conversion.
            {
                driverSampleType = ASIOSTInt16LSB;
                nsp_asio_config cfg16{};
                cfg16.struct_size = sizeof(cfg16);
                cfg16.abi_version = 1;
                cfg16.driver_id_utf8 = "asio:test";
                cfg16.source_channels = 2;
                cfg16.output_channels = 2;
                cfg16.source_channel_indices = sineSources;
                cfg16.physical_channels = sinePhysical;
                cfg16.device_buffer_frames = 128;
                cfg16.device_sample_rate = 48000.;
                nsp_asio_handle sh = nullptr;
                Expect(nsp_asio_open(&cfg16, &sh) == 0 && sh, "16-bit ASIO open failed");
                Expect(nsp_asio_start(sh) == 0, "16-bit ASIO start failed");
                for (unsigned tick = 0; tick < 2; ++tick) {
                    current->Tick(tick & 1);
                    const auto* ch0 = reinterpret_cast<const std::int16_t*>(current->memory[tick & 1].data());
                    const auto* ch1 = reinterpret_cast<const std::int16_t*>(current->memory[2 + (tick & 1)].data());
                    for (long f = 0; f < 128; ++f) {
                        Expect(ch0[f] == 0 && ch1[f] == 0, "16-bit pre-prime silence was not exact zero");
                    }
                }
                Expect(nsp_asio_submit(sh, 0, sinePcm.data(), 16384) == 0, "16-bit submit failed");
                Expect(nsp_asio_prime(sh) == 0, "16-bit prime failed");
                Expect(nsp_asio_hold(sh, 1) == 0, "16-bit pre-audio hold(1) failed");
                for (unsigned tick = 0; tick < 2; ++tick) {
                    Expect(nsp_asio_service(sh) == 0, "16-bit pre-audio hold service failed");
                    current->Tick(tick & 1);
                    const auto* ch0 = reinterpret_cast<const std::int16_t*>(current->memory[tick & 1].data());
                    const auto* ch1 = reinterpret_cast<const std::int16_t*>(current->memory[2 + (tick & 1)].data());
                    for (long f = 0; f < 128; ++f) {
                        Expect(ch0[f] == 0 && ch1[f] == 0, "16-bit pre-audio hold silence was not exact zero");
                    }
                }
                Expect(nsp_asio_hold(sh, 0) == 0, "16-bit hold(0) before playback failed");
                const std::uint64_t preHoldFrames = 256;
                double prev = 0.0;
                for (unsigned tick = 0; tick < 2; ++tick) {
                    Expect(nsp_asio_service(sh) == 0, "16-bit active service failed");
                    current->Tick(tick & 1);
                    const auto* ch0 = reinterpret_cast<const std::int16_t*>(current->memory[tick & 1].data());
                    const auto* ch1 = reinterpret_cast<const std::int16_t*>(current->memory[2 + (tick & 1)].data());
                    for (long f = 0; f < 128; ++f) {
                        const auto outIdx = static_cast<std::uint64_t>(tick) * 128 + f;
                        const double expL = asio_test::ExpectedSine(outIdx, 48000.) * 32768.0;
                        const double expR = -expL;
                        Expect(std::abs(static_cast<double>(ch0[f]) - std::clamp(expL, -32768.0, 32767.0)) <= 2.0 &&
                               std::abs(static_cast<double>(ch1[f]) - std::clamp(expR, -32768.0, 32767.0)) <= 2.0,
                               "16-bit active playback mismatch");
                        prev = static_cast<double>(ch0[f]) / 32768.0;
                    }
                }
                Expect(std::abs(prev) > 0.5, "16-bit hold entry did not land mid-sine");
                Expect(nsp_asio_hold(sh, 1) == 0, "16-bit mid-sine hold(1) failed");
                constexpr unsigned rampFrames = 96;
                bool sawFadeOutNonZero = false;
                for (unsigned tick = 0; tick < 4; ++tick) {
                    Expect(nsp_asio_service(sh) == 0, "16-bit hold service failed");
                    current->Tick(tick & 1);
                    const auto* ch0 = reinterpret_cast<const std::int16_t*>(current->memory[tick & 1].data());
                    const auto* ch1 = reinterpret_cast<const std::int16_t*>(current->memory[2 + (tick & 1)].data());
                    for (long f = 0; f < 128; ++f) {
                        const unsigned holdIdx = tick * 128U + static_cast<unsigned>(f);
                        const double v = static_cast<double>(ch0[f]) / 32768.0;
                        Expect(std::abs(v - prev) <= 0.15, "16-bit hold fade-out step exceeded 15% FS");
                        if (holdIdx < rampFrames && ch0[f] != 0) sawFadeOutNonZero = true;
                        if (holdIdx >= rampFrames) {
                            Expect(ch0[f] == 0 && ch1[f] == 0, "16-bit steady hold silence was altered by dither");
                        }
                        prev = v;
                    }
                }
                Expect(sawFadeOutNonZero, "16-bit hold fade-out produced no ramp samples");
                Expect(nsp_asio_hold(sh, 0) == 0, "16-bit mid-sine hold(0) failed");
                bool sawFadeInNonZero = false;
                for (unsigned tick = 0; tick < 3; ++tick) {
                    Expect(nsp_asio_service(sh) == 0, "16-bit resume service failed");
                    current->Tick(tick & 1);
                    const auto* ch0 = reinterpret_cast<const std::int16_t*>(current->memory[tick & 1].data());
                    const auto* ch1 = reinterpret_cast<const std::int16_t*>(current->memory[2 + (tick & 1)].data());
                    for (long f = 0; f < 128; ++f) {
                        const unsigned resIdx = tick * 128U + static_cast<unsigned>(f);
                        const double v = static_cast<double>(ch0[f]) / 32768.0;
                        Expect(std::abs(v - prev) <= 0.15, "16-bit hold fade-in step exceeded 15% FS");
                        if (resIdx < rampFrames && ch0[f] != 0) sawFadeInNonZero = true;
                        if (resIdx >= rampFrames) {
                            const double expL = asio_test::ExpectedSine(preHoldFrames + resIdx, 48000.) * 32768.0;
                            const double expR = -expL;
                            Expect(std::abs(static_cast<double>(ch0[f]) - std::clamp(expL, -32768.0, 32767.0)) <= 2.0 &&
                                   std::abs(static_cast<double>(ch1[f]) - std::clamp(expR, -32768.0, 32767.0)) <= 2.0,
                                   "16-bit post-resume steady sine mismatch");
                        }
                        prev = v;
                    }
                }
                Expect(sawFadeInNonZero, "16-bit hold fade-in produced no ramp samples");
                DrainStereoReserve(sh, false);
                Expect(nsp_asio_stop(sh) == 0 && nsp_asio_close(&sh) == 0 && !sh, "16-bit ASIO cleanup failed");
                driverSampleType = ASIOSTFloat32LSB;
            }
            Expect(opens == releases, "C API prime/hold signal tests leaked driver");
            LogStage("asio-c-api", "stage 5/8 passed: prime/hold signal tests and concurrent handoff");
        }
        LogStage("asio-c-api", "stage 6/8: 16-bit TPDF dither saturation, idle silence, and -80/-98 dBFS spectral tests");
        // 16-bit TPDF dither: saturation, idle silence, -80 dBFS harmonic suppression, -98 dBFS tone recovery.
        std::uint64_t dither=spatial::TpdfChannelSeed(0);
        for(int i=0;i<1024;++i){
            spatial::WriteAsioSample(&integer,ASIOSTInt16LSB,2.5,&dither);
            Expect(integer==32767,"Dithered Int16 positive saturation failed");
            spatial::WriteAsioSample(&integer,ASIOSTInt16LSB,-2.5,&dither);
            Expect(integer==-32768,"Dithered Int16 negative saturation failed");
        }
        integer=12345;
        spatial::WriteAsioSample(&integer,ASIOSTInt16LSB,0.0,nullptr);
        Expect(integer==0,"Idle silence was not exact zero");
        constexpr double sampleRate=48000.0;
        constexpr std::size_t toneFrames=48000;
        auto measureBinDbfs=[&](const std::vector<double>& signal,double freqHz){
            double re=0.0,im=0.0;
            const double w=2.0*3.14159265358979323846*freqHz/sampleRate;
            for(std::size_t n=0;n<signal.size();++n){
                re+=signal[n]*std::cos(w*static_cast<double>(n));
                im+=signal[n]*std::sin(w*static_cast<double>(n));
            }
            const double mag=2.0*std::hypot(re,im)/static_cast<double>(signal.size());
            return 20.0*std::log10(std::max(mag,1e-15));
        };
        {
            const double amp80=std::pow(10.0,-80.0/20.0);
            std::vector<double> dithered(toneFrames);
            std::uint64_t state=spatial::TpdfChannelSeed(0);
            for(std::size_t n=0;n<toneFrames;++n){
                const double x=amp80*std::sin(2.0*3.14159265358979323846*997.0*static_cast<double>(n)/sampleRate);
                std::int16_t q=0;
                spatial::WriteAsioSample(&q,ASIOSTInt16LSB,x,&state);
                dithered[n]=static_cast<double>(q)/32768.0;
            }
            const double f1=measureBinDbfs(dithered,997.0);
            const double h3=measureBinDbfs(dithered,2991.0)-f1;
            const double h5=measureBinDbfs(dithered,4985.0)-f1;
            Expect(std::abs(f1-(-80.0))<0.5,"Dithered -80 dBFS fundamental level mismatch");
            Expect(h3<-45.0,"Dithered Int16 H3 harmonic spur not suppressed");
            Expect(h5<-45.0,"Dithered Int16 H5 harmonic spur not suppressed");
        }
        {
            const double amp98=std::pow(10.0,-98.0/20.0);
            std::vector<double> dithered(toneFrames);
            std::uint64_t state=spatial::TpdfChannelSeed(1);
            bool unditheredNonZero=false;
            for(std::size_t n=0;n<toneFrames;++n){
                const double x=amp98*std::sin(2.0*3.14159265358979323846*997.0*static_cast<double>(n)/sampleRate);
                std::int16_t raw=0,q=0;
                spatial::WriteAsioSample(&raw,ASIOSTInt16LSB,x,nullptr);
                if(raw!=0)unditheredNonZero=true;
                spatial::WriteAsioSample(&q,ASIOSTInt16LSB,x,&state);
                dithered[n]=static_cast<double>(q)/32768.0;
            }
            Expect(!unditheredNonZero,"Undithered -98 dBFS baseline was expected to quantize to zero");
            const double f1=measureBinDbfs(dithered,997.0);
            double noiseSum=0.0;
            int noiseBins=0;
            for(int hz=980;hz<=1014;++hz){
                if(std::abs(hz-997)<=2)continue;
                noiseSum+=measureBinDbfs(dithered,static_cast<double>(hz));
                ++noiseBins;
            }
            const double noiseFloor=noiseSum/static_cast<double>(noiseBins);
            Expect(std::abs(f1-(-98.0))<2.0,"Dithered -98 dBFS tone level mismatch");
            Expect(f1-noiseFloor>20.0,"Dithered -98 dBFS tone did not rise above noise floor");
        }
        LogStage("asio-c-api", "stage 7/8: C API starvation clock-sync matrix (24 cells)");
        // Synthetic-signal C API matrix with NSP_ASIO_CLOCK_SYNC enabled:
        // 1 kHz sine and linear ramp, 48/96 kHz,
        // 64/128/256 buffer frames, full (50.67 ms) and partial underruns.
        {
            struct CApiStatsView {
                double sourceFrame = 0.0;
                std::uint64_t starvationFrames = 0;
                double sampleRate = 0.0;
                std::uint32_t bufferFrames = 0;
            };
            struct CApiCellAdapter {
                int signalKind = 0;
                double rate = 48000.0;
                long bufFrames = 128;
                nsp_asio_handle ch = nullptr;
                std::uint64_t submitted = 0;
                double prevSource = 0.0;
                asio_test::WindowPpmTracker ppm{};

                CApiCellAdapter(int kind, double sampleRate, long frames, uint32_t flags)
                    : signalKind(kind), rate(sampleRate), bufFrames(frames) {
                    uint32_t srcIdx[]{0, 1};
                    int32_t physIdx[]{0, 1};
                    nsp_asio_config cfg{};
                    cfg.struct_size = sizeof(cfg);
                    cfg.abi_version = NSP_ASIO_ABI_VERSION;
                    cfg.driver_id_utf8 = "asio:test";
                    cfg.source_channels = 2;
                    cfg.output_channels = 2;
                    cfg.source_channel_indices = srcIdx;
                    cfg.physical_channels = physIdx;
                    cfg.device_buffer_frames = static_cast<int32_t>(frames);
                    cfg.device_sample_rate = sampleRate;
                    cfg.flags = flags;
                    Expect(nsp_asio_open(&cfg, &ch) == NSP_ASIO_OK && ch, "Matrix C API open failed");
                    Expect(nsp_asio_start(ch) == NSP_ASIO_OK, "Matrix C API start failed");
                }
                std::uint64_t sincRadius() const {
                    uint64_t written = 0;
                    double seconds = 0.0;
                    uint32_t lookahead = 0;
                    Expect(nsp_asio_get_device_frames(ch, &written, &seconds, &lookahead) == NSP_ASIO_OK,
                           "Matrix C API get_device_frames failed");
                    return lookahead;
                }
                void submitTo(std::uint64_t targetEnd) {
                    if (targetEnd <= submitted) return;
                    while (submitted < targetEnd) {
                        const auto chunk = static_cast<std::uint32_t>(std::min<std::uint64_t>(targetEnd - submitted, 4096));
                        std::vector<float> block(static_cast<std::size_t>(chunk) * 2);
                        for (std::uint32_t i = 0; i < chunk; ++i) {
                            const float v = static_cast<float>(asio_test::StarvationSignalValue(signalKind, static_cast<double>(submitted + i)));
                            block[static_cast<std::size_t>(i) * 2] = v;
                            block[static_cast<std::size_t>(i) * 2 + 1] = -v;
                        }
                        Expect(nsp_asio_submit(ch, submitted, block.data(), chunk) == NSP_ASIO_OK, "Matrix C API submit failed");
                        submitted += chunk;
                    }
                }
                void primeAndStart(std::uint64_t initialFrames) {
                    submitTo(initialFrames);
                    Expect(nsp_asio_prime(ch) == NSP_ASIO_OK, "Matrix C API prime failed");
                }
                void service(const char* msg) { Expect(nsp_asio_service(ch) == NSP_ASIO_OK, msg); }
                void discardConsumed() {}
                nsp_asio_stats rawStats() const {
                    nsp_asio_stats s{}; s.struct_size = sizeof(s);
                    Expect(nsp_asio_get_stats(ch, &s) == NSP_ASIO_OK, "Matrix C API get_stats failed");
                    return s;
                }
                CApiStatsView stats() const {
                    const auto s = rawStats();
                    return {s.source_frame, s.starvation_frames, s.device_sample_rate, s.device_buffer_frames};
                }
                std::uint64_t requiredWriteFrame() const { return rawStats().required_write_frame; }
                void drainBeforeFault(const asio_test::ClockTicker& tick) {
                    const long periods = asio_test::StereoReservePeriods(rate, bufFrames);
                    for (long i = 0; i < periods; ++i) {
                        service("Matrix C API drain service failed");
                        tick();
                    }
                }
                void injectPartialFault(double sourceBeforeFault, double nominalStep, const asio_test::ClockTicker& tick) {
                    const long half = bufFrames / 2;
                    uint64_t written = 0;
                    double seconds = 0.0;
                    uint32_t lookahead = 0;
                    Expect(nsp_asio_get_device_frames(ch, &written, &seconds, &lookahead) == NSP_ASIO_OK,
                           "Matrix C API get_device_frames failed");
                    submitTo(static_cast<std::uint64_t>(
                        std::ceil(sourceBeforeFault + static_cast<double>(half) * nominalStep + static_cast<double>(lookahead))));
                    service("Matrix C API partial service failed");
                    tick();
                    const auto st = stats();
                    Expect(st.starvationFrames > 0 && st.starvationFrames < static_cast<std::uint64_t>(bufFrames),
                           "Matrix C API partial underrun count mismatch");
                    Expect(st.sourceFrame > sourceBeforeFault && st.sourceFrame < sourceBeforeFault + static_cast<double>(bufFrames) * nominalStep,
                           "Matrix C API partial source advance mismatch");
                }
                void onRecoveryStart(const CApiStatsView& faultStats, double nominalStep) {
                    prevSource = faultStats.sourceFrame;
                    ppm.Reset(rate, bufFrames, nominalStep);
                }
                void onRecoveryTick(unsigned i, const CApiStatsView& st, double sourceAtRecovery, double nominalStep) {
                    if (i == 0) {
                        const double expectedFirst = static_cast<double>(asio_test::StereoReservePeriods(rate, bufFrames)) * static_cast<double>(bufFrames) * nominalStep;
                        const double firstDelta = st.sourceFrame - sourceAtRecovery;
                        const double firstPpm = std::abs((firstDelta / expectedFirst - 1.0) * 1e6);
                        Expect(firstPpm <= 50.0, "Matrix C API first recovery refill rate exceeded 50 ppm");
                    } else if (i == 1) {
                        const double expectedNext = static_cast<double>(bufFrames) * nominalStep;
                        const double nextDelta = st.sourceFrame - prevSource;
                        const double nextPpm = std::abs((nextDelta / expectedNext - 1.0) * 1e6);
                        Expect(nextPpm <= 50.0, "Matrix C API second recovery callback rate exceeded 50 ppm");
                    }
                    if (i >= 2) ppm.Observe(st.sourceFrame);
                    Expect(st.sourceFrame >= prevSource, "Matrix C API source_frame regressed");
                    prevSource = st.sourceFrame;
                }
                void onRecoveryComplete(const CApiStatsView&) const {
                    Expect(ppm.maxWindowPpm <= 50.0, "Matrix C API post-recovery rate exceeded 50 ppm");
                    Expect(ppm.endWindowPpm <= 10.0, "Matrix C API end playback rate exceeded 10 ppm");
                }
                void close() {
                    DrainStereoReserve(ch, true);
                    Expect(nsp_asio_stop(ch) == NSP_ASIO_OK && nsp_asio_close(&ch) == NSP_ASIO_OK && !ch,
                           "Matrix C API cleanup failed");
                }
            };
            asio_test::RunStarvationMatrix("asio-c-api", "stage 7/8 progress",
                [](int signalKind, double rate, long bufFrames) {
                    return CApiCellAdapter(signalKind, rate, bufFrames, NSP_ASIO_CLOCK_SYNC);
                });
            std::cout<<"ASIO C API starvation matrix (24 cells: sine/ramp x 48/96 kHz x 64/128/256 x full/partial) passed\n"<<std::flush;
        }
        LogStage("asio-c-api", "stage 8/8: C API stall-during-reset recovery (48k/128 -> 96k/256)");
        // C API recovery when a format-changing device reset arrives during a
        // starvation stall with NSP_ASIO_CLOCK_SYNC | NSP_ASIO_REOPEN_ON_RESET.
        {
            struct CApiResetStatsView {
                double sourceFrame = 0.0;
                std::uint64_t starvationFrames = 0;
                double sampleRate = 0.0;
                std::uint32_t bufferFrames = 0;
            };
            struct CApiResetAdapter {
                nsp_asio_handle ch = nullptr;
                std::uint64_t submitted = 0;
                double prevSource = 0.0;
                asio_test::WindowPpmTracker ppm{};

                CApiResetAdapter(double rate, long frames) {
                    uint32_t srcIdx[]{0, 1};
                    int32_t physIdx[]{0, 1};
                    nsp_asio_config cfg{};
                    cfg.struct_size = sizeof(cfg);
                    cfg.abi_version = NSP_ASIO_ABI_VERSION;
                    cfg.driver_id_utf8 = "asio:test";
                    cfg.source_channels = 2;
                    cfg.output_channels = 2;
                    cfg.source_channel_indices = srcIdx;
                    cfg.physical_channels = physIdx;
                    cfg.device_buffer_frames = static_cast<int32_t>(frames);
                    cfg.device_sample_rate = rate;
                    cfg.flags = NSP_ASIO_CLOCK_SYNC | NSP_ASIO_REOPEN_ON_RESET;
                    Expect(nsp_asio_open(&cfg, &ch) == NSP_ASIO_OK && ch, "Stall-reset C API open failed");
                    Expect(nsp_asio_start(ch) == NSP_ASIO_OK, "Stall-reset C API start failed");
                }
                void submitTo(std::uint64_t targetEnd) {
                    if (targetEnd <= submitted) return;
                    while (submitted < targetEnd) {
                        const auto chunk = static_cast<std::uint32_t>(std::min<std::uint64_t>(targetEnd - submitted, 4096));
                        std::vector<float> block(static_cast<std::size_t>(chunk) * 2);
                        for (std::uint32_t i = 0; i < chunk; ++i) {
                            const float v = static_cast<float>(asio_test::StarvationSignalValue(0, static_cast<double>(submitted + i)));
                            block[static_cast<std::size_t>(i) * 2] = v;
                            block[static_cast<std::size_t>(i) * 2 + 1] = -v;
                        }
                        Expect(nsp_asio_submit(ch, submitted, block.data(), chunk) == NSP_ASIO_OK, "Stall-reset C API submit failed");
                        submitted += chunk;
                    }
                }
                void primeAndStart(std::uint64_t initialFrames) {
                    submitTo(initialFrames);
                    Expect(nsp_asio_prime(ch) == NSP_ASIO_OK, "Stall-reset C API prime failed");
                }
                void service(const char* msg) { Expect(nsp_asio_service(ch) == NSP_ASIO_OK, msg); }
                void discardConsumed() {}
                nsp_asio_stats rawStats() const {
                    nsp_asio_stats s{}; s.struct_size = sizeof(s);
                    Expect(nsp_asio_get_stats(ch, &s) == NSP_ASIO_OK, "Stall-reset C API get_stats failed");
                    return s;
                }
                CApiResetStatsView stats() const {
                    const auto s = rawStats();
                    return {s.source_frame, s.starvation_frames, s.device_sample_rate, s.device_buffer_frames};
                }
                std::uint64_t requiredWriteFrame() const { return rawStats().required_write_frame; }
                void drainBeforeStall(const asio_test::ClockTicker& tick) {
                    for (unsigned i = 0; i < 3; ++i) {
                        service("Stall-reset C API drain service failed");
                        tick();
                    }
                    Expect(stats().starvationFrames == 0, "Stall-reset C API clean drain starved");
                }
                void induceStall(const asio_test::ClockTicker& tick) {
                    // Induce starvation stall (50.67 ms / 19 callbacks at 48 kHz / 128 frames).
                    for (unsigned i = 0; i < 19; ++i) {
                        service("Stall-reset C API stall service failed");
                        tick();
                    }
                }
                void onReopened(const CApiResetStatsView& reopened, double sourceAtReset, double newRate, long newBuf, double newStep) {
                    Expect(reopened.sourceFrame >= sourceAtReset, "Stall-reset C API source_frame regressed");
                    prevSource = reopened.sourceFrame;
                    ppm.Reset(newRate, newBuf, newStep);
                }
                void onRecoveryTick(unsigned i, const CApiResetStatsView& st, long curBuf, double newStep) {
                    if (i == 1) {
                        const double expectedNext = static_cast<double>(curBuf) * newStep;
                        const double nextDelta = st.sourceFrame - prevSource;
                        const double nextPpm = std::abs((nextDelta / expectedNext - 1.0) * 1e6);
                        Expect(nextPpm <= 50.0, "Stall-reset C API post-reset callback rate exceeded 50 ppm");
                    }
                    if (i >= 2) ppm.Observe(st.sourceFrame);
                    Expect(st.sourceFrame >= prevSource, "Stall-reset C API source_frame regressed during recovery");
                    prevSource = st.sourceFrame;
                }
                void onRecoveryComplete(const CApiResetStatsView&) const {
                    Expect(ppm.maxWindowPpm <= 50.0, "Stall-reset C API post-recovery rate exceeded 50 ppm");
                    Expect(ppm.endWindowPpm <= 10.0, "Stall-reset C API end playback rate exceeded 10 ppm");
                }
                void close() {
                    DrainStereoReserve(ch, true);
                    Expect(nsp_asio_stop(ch) == NSP_ASIO_OK && nsp_asio_close(&ch) == NSP_ASIO_OK && !ch,
                           "Stall-reset C API cleanup failed");
                }
            };
            asio_test::RunStallDuringReset([](double rate, long bufFrames) {
                return CApiResetAdapter(rate, bufFrames);
            });
            preferred=128;driverRate=48000;testClockNs=0;
            Expect(opens==releases,"Stall-reset C API leaked driver");
            std::cout<<"ASIO C API stall-during-reset recovery (48k/128 -> 96k/256) passed\n"<<std::flush;
        }
        LogStage("asio-c-api", "all 8 stages completed");
        std::cout<<"ASIO C ABI: C layout/calls, config/PCM ownership, thread/lifecycle guards, fault latch and cleanup passed\n"<<std::flush;
        return 0;
    }catch(const std::exception& e){std::cerr<<e.what()<<'\n';return 1;}
}
