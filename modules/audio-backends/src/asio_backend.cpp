// SPDX-License-Identifier: GPL-3.0-only
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include "json_text.h"
#include "asio_backend.h"
#include "diagnostics.h"
#include "asio_format.h"
#include "tpdf_dither.h"
#include "clock_sync.h"
#include "audio_gap_ramp.h"
#include "sinc_resampler.h"
#include "audio_platform.h"
#include "iasiodrv.h"
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstring>
#include <iostream>
#include <numeric>
#include <set>
#include <stdexcept>

namespace spatial {
#ifdef NSP_ASIO_NETWORK_RETURN_TEST
ASIOError CreateAsioReturnBuffers(IASIO*, std::vector<ASIOBufferInfo>&, long, ASIOCallbacks*);
void CaptureAsioReturn(long) noexcept;
void CaptureAsioOutput(long) noexcept;
#endif
#ifdef SPATIAL_AUDIO_ASIO_TESTING
std::uint64_t TestAsioClockNs();
#endif
#ifdef SPATIAL_AUDIO_ASIO_TESTING
IASIO* MakeTestAsioDriver();
#endif

namespace {
void Check(ASIOError result, const char* operation) {
    if (result != ASE_OK && result != ASE_SUCCESS)
        throw std::runtime_error(std::string("ASIO ") + operation + " failed (" + std::to_string(result) + ").");
}
std::wstring Wide(const char* text) {
    int n = MultiByteToWideChar(CP_ACP, 0, text, -1, nullptr, 0);
    if (n <= 1) return {};
    std::wstring result(n, L'\0');
    MultiByteToWideChar(CP_ACP, 0, text, -1, result.data(), n);
    result.pop_back();
    return result;
}
std::wstring ReadRegistry(HKEY key, const wchar_t* name) {
    wchar_t text[4096]{};
    DWORD size = sizeof(text);
    if (RegGetValueW(key, nullptr, name, RRF_RT_REG_SZ, nullptr, text, &size) != ERROR_SUCCESS) return {};
    return text;
}
class Driver {
public:
    ComPtr<IASIO> api;
    std::wstring name;
    Driver(const std::wstring& id) {
#ifdef SPATIAL_AUDIO_ASIO_TESTING
        (void)id;
        api.Attach(MakeTestAsioDriver());
        name = L"Deterministic ASIO test driver";
#else
        const auto drivers = EnumerateAsioDrivers();
        const auto found = std::find_if(drivers.begin(), drivers.end(), [&](const auto& d) {
            return Lowercase(d.id) == Lowercase(id) || Lowercase(d.name) == Lowercase(id);
        });
        if (found == drivers.end()) throw std::runtime_error("ASIO：未找到已注册的 64 位驱动。");
        CLSID clsid{};
        ThrowIfFailed(CLSIDFromString(found->id.substr(5).c_str(), &clsid), "Parse ASIO CLSID");
        ThrowIfFailed(CoCreateInstance(clsid, nullptr, CLSCTX_INPROC_SERVER, clsid,
            reinterpret_cast<void**>(api.GetAddressOf())), "Load ASIO driver (64-bit)");
        name = found->name;
#endif
        if (!api->init(GetDesktopWindow())) {
            char error[256]{};
            api->getErrorMessage(error);
            throw std::runtime_error(std::string("ASIO 初始化失败：") + error);
        }
    }
};
bool ValidRate(double rate) { return std::isfinite(rate) && rate >= 8000 && rate <= 384000; }
}
bool IsAsioEndpoint(std::wstring_view id) { return id.size() > 5 && Lowercase(std::wstring(id.substr(0,5))) == L"asio:"; }
std::vector<AsioDriverDescriptor> EnumerateAsioDrivers() {
    HKEY root{};
    std::vector<AsioDriverDescriptor> result;
    if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, L"SOFTWARE\\ASIO", 0, KEY_READ | KEY_WOW64_64KEY, &root) != ERROR_SUCCESS) return result;
    for (DWORD index = 0;; ++index) {
        wchar_t name[512]{};
        DWORD length = 512;
        auto status = RegEnumKeyExW(root, index, name, &length, nullptr, nullptr, nullptr, nullptr);
        if (status == ERROR_NO_MORE_ITEMS) break;
        if (status != ERROR_SUCCESS) continue;
        HKEY key{};
        if (RegOpenKeyExW(root, name, 0, KEY_READ, &key) != ERROR_SUCCESS) continue;
        std::wstring id = ReadRegistry(key, L"CLSID"), description = ReadRegistry(key, L"Description");
        RegCloseKey(key);
        CLSID clsid{};
        if (FAILED(CLSIDFromString(id.c_str(), &clsid))) continue;
        wchar_t canonical[40]{};
        StringFromGUID2(clsid, canonical, 40);
        const std::wstring stable = L"asio:" + std::wstring(canonical);
        if (std::none_of(result.begin(), result.end(), [&](const auto& d) { return d.id == stable; }))
            result.push_back({stable, description.empty() ? name : description});
    }
    RegCloseKey(root);
    return result;
}
void ProbeAsioDriverJson(const std::wstring& id) {
    Driver driver(id);
    long inputs{}, outputs{}, minimum{}, maximum{}, preferred{}, granularity{};
    double rate{};
    Check(driver.api->getChannels(&inputs, &outputs), "getChannels");
    Check(driver.api->getBufferSize(&minimum, &maximum, &preferred, &granularity), "getBufferSize");
    Check(driver.api->getSampleRate(&rate), "getSampleRate");
    if (outputs < 0 || outputs > 256 || !ValidRate(rate)) throw std::runtime_error("ASIO: invalid driver capabilities.");
    std::cout << "{\"name\":" << JsonString(driver.name) << ",\"inputChannels\":" << inputs
        << ",\"outputChannels\":" << outputs << ",\"sampleRate\":" << rate
        << ",\"minimumBuffer\":" << minimum << ",\"maximumBuffer\":" << maximum
        << ",\"preferredBuffer\":" << preferred << ",\"granularity\":" << granularity
        << ",\"supportedRates\":[";
    bool first = true;
    for (double candidate : {32000.,44100.,48000.,88200.,96000.,176400.,192000.}) {
        if (driver.api->canSampleRate(candidate) == ASE_OK) {
            if (!first) std::cout << ',';
            first = false;
            std::cout << candidate;
        }
    }
    std::cout << "],\"channels\":[";
    for (long i = 0; i < outputs; ++i) {
        ASIOChannelInfo channel{};
        channel.channel = i;
        Check(driver.api->getChannelInfo(&channel), "getChannelInfo");
        if (i) std::cout << ',';
        std::cout << "{\"number\":" << i + 1 << ",\"name\":" << JsonString(Wide(channel.name))
                  << ",\"sampleType\":" << channel.type << '}';
    }
    std::cout << "]}\n";
}

struct AsioRenderer::Impl {
    AsioDeviceConfig config;
    // A common time base gives integral phase steps at 44.1, 48 and 96 kHz.
    // Keep the ring's end positions in the same units so a reopen can resume
    // an exact fractional source frame. Clock correction may add fractions.
    static constexpr double kPhaseRate = std::lcm(44100, 96000);
    static constexpr double kSourceStep = kPhaseRate / 48000;
    double rate = 48000, sourcePhase = 0, phaseError = 0;
    double SourceFrame() const noexcept { return sourcePhase / kSourceStep; }
    double ConsumedFrame() const noexcept { return consumedPhase.load(std::memory_order_acquire) / kSourceStep; }
    std::unique_ptr<Driver> driver;
    std::vector<ASIOBufferInfo> buffers;
    std::vector<long> types;
    std::vector<int> bytes;
    std::vector<AsioChannelWriter> writers;
    std::vector<std::uint64_t> ditherStates;
    std::vector<float> producerBatch, callbackBatch;
    std::vector<double> producerPositions, callbackPositions;
    std::vector<std::uint8_t> activeMask;
    std::array<float,32> sincFrame{};
    HighQualitySincSession resampler{};
    ClockRateServo clockServo;
    AudioGapRamp gapRamp;
    bool clockSync=false;
    std::atomic<bool> inputComplete{false};
    std::uint64_t primeRendered{},seenClockSequence{},seenClockGapEpoch{};
    std::atomic<std::uint64_t> clockSequence{0},clockNs{0},clockGapEpoch{0};
    std::atomic<double> clockConsumed{0};
    std::unique_ptr<AsioPcmRing> ring;
    WinHandle wake{CreateEventW(nullptr, FALSE, FALSE, nullptr)};
    ASIOCallbacks callbacks{};
    long bufferFrames{}, minimum{}, preferred{}, outputLatency{};
    unsigned minimumPeriods{};
    std::atomic<bool> buffersReady{false};
    std::atomic<bool> active{false}, countStarvation{false}, hold{false}, primed{false};
    std::atomic<unsigned> pending{0};
    std::atomic<double> pendingRate{0};
    std::atomic<std::uint64_t> starved{0}, rendered{0};
    std::atomic<double> consumedPhase{0};
    std::atomic<std::uint64_t> deviceFrames{0};
    std::uint64_t priorDeviceFrames{}, priorRendered{};
    double priorDeviceSeconds{}, priorClockSeconds{};
    Diagnostics* diagnostics{};
    std::atomic<std::uint64_t> callbackCount{0},maxGapNs{0},maxWorkNs{0},resets{0},resyncs{0},rateChanges{0},latencyChanges{0};
    std::uint64_t previousBeginNs{};
    bool started = false, created = false, outputReady = false, feeding = false;
    static constexpr std::size_t kMaxResetsInWindow = 3;
    static constexpr auto kResetWindow = std::chrono::seconds(5);
    std::array<std::chrono::steady_clock::time_point, kMaxResetsInWindow> recentResets{};
    std::size_t recentResetCount = 0;
    std::chrono::steady_clock::time_point lastCallback = std::chrono::steady_clock::now();
    std::uint64_t previousRendered = 0;
#ifdef SPATIAL_AUDIO_ASIO_TESTING
    std::uint64_t fillCount = 0;
#endif
    // ASIO callbacks have no context argument. Exactly one driver per process.
    static inline std::atomic<Impl*> instance{nullptr};

    explicit Impl(const AsioDeviceConfig& value) : config(value) {
        if (!wake.IsValid()) throw std::runtime_error("Failed to create ASIO callback event");
        if (!IsAsioEndpoint(config.endpointFilter))
            throw std::runtime_error("所有输出声道必须使用同一个 ASIO 驱动。");
        if (!config.sourceChannels || config.sourceChannels > 32 ||
            config.sourceChannelIndices.empty() || config.sourceChannelIndices.size() > 32 ||
            (!config.physicalChannels.empty() && config.physicalChannels.size() != config.sourceChannelIndices.size()) ||
            std::any_of(config.sourceChannelIndices.begin(), config.sourceChannelIndices.end(),
                [&](auto index) { return index >= config.sourceChannels; })) {
            throw std::invalid_argument("Invalid ASIO PCM channel configuration");
        }
        if (config.binauralRate && (config.sourceChannels != 2 || config.sourceChannelIndices.size() != 2 ||
                                    !IsBinauralAsioRate(config.asioSampleRate)))
            throw std::invalid_argument("Binaural ASIO requires stereo at a supported device rate");
        Impl* expected = nullptr;
        if (!instance.compare_exchange_strong(expected, this)) throw std::runtime_error("ASIO：当前进程已打开一个驱动。");
        try { Open(); } catch (...) { Close(); instance.store(nullptr); throw; }
    }
    ~Impl() { Close(); instance.store(nullptr, std::memory_order_release); }
    void Open(bool adoptDriverFormat = false, bool primeSilent = false) {
        const auto& route = config;
        driver = std::make_unique<Driver>(route.endpointFilter);
        long inputs{}, outputs{}, maximum{}, granularity{};
        Check(driver->api->getChannels(&inputs, &outputs), "getChannels");
        if (outputs <= 0 || outputs > 256) throw std::runtime_error("ASIO：驱动返回的输出声道数无效。");
        const std::size_t channels = route.sourceChannelIndices.size();
        if (channels == 0 || channels > 32 || channels > static_cast<std::size_t>(outputs))
            throw std::runtime_error("ASIO：驱动输出声道数不足以容纳此布局。");
        buffers.assign(channels, {}); types.resize(channels); bytes.resize(channels);
        writers.resize(channels);
        ditherStates.resize(channels);
        std::set<long> unique;
        for (std::size_t i = 0; i < channels; ++i) {
            ditherStates[i] = TpdfChannelSeed(i);
            const long physical = route.physicalChannels.empty() ? static_cast<long>(i) : route.physicalChannels.at(i);
            if (physical < 0 || physical >= outputs || !unique.insert(physical).second)
                throw std::runtime_error("ASIO：物理输出通道超出范围或重复。");
            buffers[i].isInput = ASIOFalse;
            buffers[i].channelNum = physical;
            ASIOChannelInfo info{}; info.channel = physical;
            Check(driver->api->getChannelInfo(&info), "getChannelInfo");
            types[i] = info.type; bytes[i] = AsioSampleBytes(info.type);
            writers[i] = ResolveAsioChannelWriter(info.type);
        }
        double readback{};
        Check(driver->api->getSampleRate(&readback), "getSampleRate");
        const double signaledRate = pendingRate.exchange(0.0, std::memory_order_acq_rel);
        if (route.binauralRate) {
            const double requested = adoptDriverFormat ? (signaledRate > 0 ? signaledRate : readback)
                                                       : route.asioSampleRate;
            if (!IsBinauralAsioRate(requested))
                throw AsioRateUnsupported("Binaural ASIO driver reset to an unsupported sample rate");
            if (!adoptDriverFormat || readback != requested) {
                const auto supported = driver->api->canSampleRate(requested);
                if (supported != ASE_OK && supported != ASE_SUCCESS)
                    throw AsioRateUnsupported("ASIO driver does not support the requested sample rate");
                if (readback != requested) {
                    const auto changed = driver->api->setSampleRate(requested);
                    if (changed != ASE_OK && changed != ASE_SUCCESS)
                        throw AsioRateUnsupported("ASIO driver rejected the requested sample rate");
                }
                Check(driver->api->getSampleRate(&readback), "getSampleRate");
                if (readback != requested)
                    throw AsioRateUnsupported("ASIO sample rate readback differs from the requested rate");
            }
        } else if (adoptDriverFormat) {
            if (ValidRate(signaledRate) && std::abs(readback - signaledRate) > .1 &&
                driver->api->canSampleRate(signaledRate) == ASE_OK) {
                Check(driver->api->setSampleRate(signaledRate), "setSampleRate");
                Check(driver->api->getSampleRate(&readback), "getSampleRate");
            }
        } else {
            const double requested = route.asioSampleRate;
            if (requested > 0) {
                if (!ValidRate(requested)) throw std::runtime_error("ASIO：请求的采样率无效。");
                Check(driver->api->canSampleRate(requested), "canSampleRate");
                if (std::abs(readback - requested) > .1) Check(driver->api->setSampleRate(requested), "setSampleRate");
                Check(driver->api->getSampleRate(&readback), "getSampleRate");
                if (std::abs(readback - requested) > .1) throw std::runtime_error("ASIO：驱动未接受请求的采样率。");
            } else if (std::abs(readback - 48000) > .1 && driver->api->canSampleRate(48000) == ASE_OK) {
                Check(driver->api->setSampleRate(48000), "setSampleRate 48000");
                Check(driver->api->getSampleRate(&readback), "getSampleRate");
            }
        }
        if (!ValidRate(readback)) throw std::runtime_error("ASIO：驱动返回的采样率无效。");
        rate = readback;
        Check(driver->api->getBufferSize(&minimum, &maximum, &preferred, &granularity), "getBufferSize");
        bufferFrames = SelectAsioBuffer(minimum, maximum, preferred, granularity,
            adoptDriverFormat ? 0 : route.asioBufferFrames);
        const auto batchFrames = static_cast<std::size_t>(bufferFrames);
        callbackBatch.resize(batchFrames * channels);
        callbackPositions.resize(batchFrames);
        activeMask.resize(batchFrames);
        if (adoptDriverFormat && primeSilent) gapRamp.ResetPrimedSilent(rate);
        else gapRamp.Reset(rate);
        // A zero size follows the driver's control panel; explicit sizes are validated.
        // At high stereo rates, two or three short callbacks can elapse in
        // less than a millisecond. Reserve at least 8 ms of device frames,
        // rounded to whole callbacks. A reset can change both factors.
        const bool lowLatency48k = route.lowLatencyJit && std::abs(rate - 48000.0) <= 0.1;
        minimumPeriods = lowLatency48k
            ? 2U
            : (route.sourceChannels == 2 && rate > 48000.
                ? static_cast<unsigned>(std::ceil(rate / (125. * bufferFrames))) : 0U);
        const std::size_t ringCapacity = batchFrames * std::max(4U, minimumPeriods);
        producerBatch.resize(ringCapacity * channels);
        producerPositions.resize(ringCapacity);
        ring = std::make_unique<AsioPcmRing>(ringCapacity, channels);
        pending.store(0, std::memory_order_release);
        pendingRate.store(0.0, std::memory_order_release);
        callbacks = {BufferSwitch, RateChanged, Message, TimeSwitch};
#ifdef NSP_ASIO_NETWORK_RETURN_TEST
        Check(CreateAsioReturnBuffers(driver->api.Get(), buffers, bufferFrames, &callbacks), "createBuffers duplex test");
#else
        Check(driver->api->createBuffers(buffers.data(), static_cast<long>(channels), bufferFrames, &callbacks), "createBuffers");
#endif
        created = true;
        for (std::size_t c = 0; c < channels; ++c) for (int half = 0; half < 2; ++half) {
            if (!buffers[c].buffers[half]) throw std::runtime_error("ASIO：驱动返回了空输出缓冲区。");
            std::memset(buffers[c].buffers[half], 0, static_cast<std::size_t>(bufferFrames) * bytes[c]);
        }
        long inputLatency{};
        Check(driver->api->getLatencies(&inputLatency, &outputLatency), "getLatencies");
        outputReady = driver->api->outputReady() == ASE_OK;
        buffersReady.store(true, std::memory_order_release);
    }
    void Close() noexcept {
        active.store(false, std::memory_order_release);
        primed.store(false, std::memory_order_release);
        if (driver) {
            if (started) driver->api->stop();
            started = false;
            // ASIO stop joins the callback. Do not touch the driver's
            // buffers inside createBuffers or once disposal starts.
            buffersReady.store(false, std::memory_order_release);
            if (created) driver->api->disposeBuffers();
            created = false;
            driver.reset();
        }
    }
    static void BufferSwitch(long index, ASIOBool) noexcept {
        auto* self = instance.load(std::memory_order_acquire);
        if (self) self->Render(index);
    }
    static ASIOTime* TimeSwitch(ASIOTime* time, long index, ASIOBool direct) noexcept {
        (void)direct;
        if(auto* self=instance.load(std::memory_order_acquire))self->Render(index,time);
        return time;
    }
    static void RateChanged(ASIOSampleRate newRate) noexcept {
        if (auto* self = instance.load(std::memory_order_acquire)) {
            ++self->rateChanges;
            if (ValidRate(newRate)) self->pendingRate.store(newRate, std::memory_order_relaxed);
            self->pending.fetch_or(1, std::memory_order_acq_rel);
            SetEvent(self->wake.Get());
        }
    }
    static long Message(long selector, long value, void*, double*) noexcept {
        if (selector == kAsioSelectorSupported) return value == kAsioResetRequest ||
            value == kAsioBufferSizeChange || value == kAsioResyncRequest ||
            value == kAsioLatenciesChanged || value == kAsioEngineVersion || value == kAsioSupportsTimeInfo;
        if (selector == kAsioEngineVersion) return 2;
        if (selector == kAsioSupportsTimeInfo) return 1;
        auto* self = instance.load(std::memory_order_acquire);
        if (!self) return 0;
        if (selector == kAsioResetRequest || selector == kAsioBufferSizeChange || selector == kAsioResyncRequest) {
            if(selector==kAsioResyncRequest)++self->resyncs;else ++self->resets;
            self->pending.fetch_or(1, std::memory_order_acq_rel); SetEvent(self->wake.Get()); return 1;
        }
        if (selector == kAsioLatenciesChanged) {
            ++self->latencyChanges;
            self->pending.fetch_or(2, std::memory_order_acq_rel);
            SetEvent(self->wake.Get());
            return 1;
        }
        return 0;
    }
    void Render(long index,ASIOTime* time=nullptr) noexcept {
        if (index < 0 || index > 1) return;
        if (!active.load(std::memory_order_acquire)) {
            // Some drivers issue a final switch while stop() is in flight.
            // Never replay the previous half or advance the source clock.
            if (buffersReady.load(std::memory_order_acquire)) {
                for (std::size_t c = 0; c < buffers.size(); ++c)
                    std::memset(buffers[c].buffers[index], 0, static_cast<std::size_t>(bufferFrames) * bytes[c]);
            }
            return;
        }
#ifdef NSP_ASIO_NETWORK_RETURN_TEST
        CaptureAsioReturn(index);
#endif
        const auto begin=Diagnostics::NowNs();
        const auto queuedBefore=ring->Available();
        const auto channels = buffers.size();
        std::uint64_t missing = 0;
        double position = consumedPhase.load(std::memory_order_relaxed);
        const bool armed=primed.load(std::memory_order_acquire);
        const bool held=hold.load(std::memory_order_acquire);
        const bool resetPending=(pending.load(std::memory_order_acquire) & 1) != 0;
        const bool silence = !armed||held||resetPending;
        const bool finishing = inputComplete.load(std::memory_order_acquire);
        const bool trackStarvation = !finishing && countStarvation.load(std::memory_order_relaxed);
        const auto frames = static_cast<std::size_t>(bufferFrames);
        const std::size_t poppedCount = silence ? 0 : ring->PopBatch(callbackBatch.data(), callbackPositions.data(), frames);
        std::size_t activeCount = 0;
        for (std::size_t f = 0; f < frames; ++f) {
            const bool popped = f < poppedCount;
            const double nextPosition = popped ? callbackPositions[f] : position;
            const bool have = popped && (!clockSync || nextPosition > position);
            if (have) position = nextPosition;
            if (!have) ++missing;
            // A short final block may end during a reopen fade-in. Padding
            // after EOF is silence, never a new fade-out of the last sample.
            const bool ramp = armed && !resetPending &&
                (have || held || trackStarvation || (!finishing && gapRamp.InGap()));
            bool activeSample = have;
            if (ramp) activeSample = gapRamp.Process({callbackBatch.data() + f * channels, channels}, have);
            activeMask[f] = activeSample ? 1U : 0U;
            if (activeSample) ++activeCount;
        }
        if (activeCount == frames) {
            for (std::size_t c = 0; c < channels; ++c) {
                writers[c](buffers[c].buffers[index], callbackBatch.data() + c, channels,
                           frames, &ditherStates[c]);
            }
        } else if (activeCount == 0) {
            for (std::size_t c = 0; c < channels; ++c) {
                std::memset(buffers[c].buffers[index], 0, frames * static_cast<std::size_t>(bytes[c]));
            }
        } else {
            for (std::size_t c = 0; c < channels; ++c) {
                auto* chanBuf = static_cast<unsigned char*>(buffers[c].buffers[index]);
                const auto sampleBytes = static_cast<std::size_t>(bytes[c]);
                std::size_t f = 0;
                while (f < frames) {
                    const std::uint8_t state = activeMask[f];
                    const std::size_t runStart = f;
                    while (f < frames && activeMask[f] == state) ++f;
                    const std::size_t runLen = f - runStart;
                    if (state) {
                        writers[c](chanBuf + runStart * sampleBytes,
                                   callbackBatch.data() + runStart * channels + c,
                                   channels, runLen, &ditherStates[c]);
                    } else {
                        std::memset(chanBuf + runStart * sampleBytes, 0, runLen * sampleBytes);
                    }
                }
            }
        }
#ifdef NSP_ASIO_NETWORK_RETURN_TEST
        CaptureAsioOutput(index);
#endif
        deviceFrames.fetch_add(bufferFrames - missing, std::memory_order_relaxed);
        consumedPhase.store(position, std::memory_order_release);
        const bool realStarvation = !silence && missing > 0;
        const bool skipClock = silence || realStarvation;
        if (skipClock) {
            // Padding at a known EOF is neither a valid clock sample nor
            // evidence that the device clock jumped.
            if (clockSync && !finishing && realStarvation)
                clockGapEpoch.fetch_add(1, std::memory_order_release);
        } else {
            clockSequence.fetch_add(1,std::memory_order_acq_rel);
            auto clockStamp=begin;
#ifdef SPATIAL_AUDIO_ASIO_TESTING
            if(const auto simulated=TestAsioClockNs())clockStamp=simulated;
#endif
            // Publish the payload words with release semantics before
            // closing the even sequence value. This keeps the seqlock
            // payload ordering explicit on C++20 implementations where a
            // relaxed atomic payload could otherwise be reordered.
            clockNs.store(clockStamp,std::memory_order_release);
            clockConsumed.store(position / kSourceStep,std::memory_order_release);
            clockSequence.fetch_add(1,std::memory_order_release);
        }
        if (realStarvation && trackStarvation) starved.fetch_add(missing, std::memory_order_relaxed);
        rendered.fetch_add(bufferFrames, std::memory_order_relaxed);
        if (outputReady) driver->api->outputReady();
        const auto end=Diagnostics::NowNs();
        ++callbackCount;
        if(previousBeginNs&&begin-previousBeginNs>maxGapNs.load(std::memory_order_relaxed))maxGapNs.store(begin-previousBeginNs,std::memory_order_relaxed);
        if(end-begin>maxWorkNs.load(std::memory_order_relaxed))maxWorkNs.store(end-begin,std::memory_order_relaxed);
        if(diagnostics&&diagnostics->AudioEnabled()){
            AsioDiagnostic info{};info.beginNs=begin;info.endNs=end;info.previousBeginNs=previousBeginNs;
            info.sourceFrame=position / kSourceStep;info.sampleRate=rate;info.frames=bufferFrames;info.channels=static_cast<std::uint32_t>(channels);
            info.missing=static_cast<std::uint32_t>(missing);info.queuedBefore=static_cast<std::uint32_t>(queuedBefore);info.queuedAfter=static_cast<std::uint32_t>(ring->Available());
            info.index=static_cast<std::uint32_t>(index);info.stateFlags=pending.load(std::memory_order_relaxed)|(countStarvation.load(std::memory_order_relaxed)?256U:0U);
            if(time){info.timeFlags=time->timeInfo.flags;info.samplePosition=(static_cast<std::uint64_t>(time->timeInfo.samplePosition.hi)<<32)|time->timeInfo.samplePosition.lo;info.systemTime=(static_cast<std::uint64_t>(time->timeInfo.systemTime.hi)<<32)|time->timeInfo.systemTime.lo;}
            std::array<DiagnosticPart,33> parts{};parts[0]={&info,sizeof(info)};
            for(std::size_t c=0;c<channels;++c){info.sampleTypes[c]=types[c];parts[c+1]={buffers[c].buffers[index],static_cast<std::size_t>(bufferFrames)*bytes[c]};}
            diagnostics->Record(Diagnostics::Asio,3,begin,{parts.data(),channels+1});
            const auto complete=Diagnostics::NowNs();
            if(complete-begin>maxWorkNs.load(std::memory_order_relaxed))maxWorkNs.store(complete-begin,std::memory_order_relaxed);
        }
        previousBeginNs=begin;
        SetEvent(wake.Get());
    }
    static constexpr double kNominalDeadbandPpm = 0.001;
    static constexpr double kUnityDeadbandPpm = 0.5;
    unsigned SoftwarePeriods() const noexcept {
        if (config.lowLatencyJit && std::abs(rate - 48000.0) <= 0.1) return std::max(2U, minimumPeriods);
        return std::max(clockSync ? 3U : 2U, minimumPeriods);
    }
    bool IsUnityBypass() const noexcept {
        return std::abs(rate - 48000.0) <= 0.1 &&
            PhaseStep() == kSourceStep &&
            phaseError == 0.0 &&
            std::floor(SourceFrame()) == SourceFrame();
    }
    bool UsesSinc() const {
        if (IsUnityBypass()) return false;
        return clockSync || std::abs(rate - 48000.0) > 0.1 || std::floor(SourceFrame()) != SourceFrame();
    }
    double PhaseStep() const noexcept {
        // A nominal device clock rounded to nanoseconds can produce a tiny
        // nonzero servo reading. At 48 kHz, use a 0.5 ppm deadband (matching
        // WASAPI) so sub-0.5 ppm timing noise keeps zero-lookahead unity
        // bypass active while preserving sinc history.
        const double deadbandPpm =
            std::abs(rate - 48000.0) <= 0.1
                ? kUnityDeadbandPpm
                : kNominalDeadbandPpm;
        const double ratio = clockSync && std::abs(clockServo.Ppm()) >= deadbandPpm ? clockServo.Ratio() : 1.;
        return kPhaseRate / rate * ratio;
    }
    double MaximumResampleStep(double deviceRate) const noexcept {
        return 48000.0 / deviceRate * (clockSync ? 1.002 : 1.0);
    }
    void Fill(const InterleavedPcmQueue& queue) {
#ifdef SPATIAL_AUDIO_ASIO_TESTING
        ++fillCount;
#endif
        if (queue.Channels() != config.sourceChannels)
            throw std::invalid_argument("ASIO PCM queue channel count mismatch");
        const auto& route = config;
        if(clockSync&&feeding&&!hold.load(std::memory_order_acquire)&&rendered.load(std::memory_order_acquire)>primeRendered){
            const auto gapEpoch=clockGapEpoch.load(std::memory_order_acquire);
            if(gapEpoch!=seenClockGapEpoch){
                clockServo.MarkDiscontinuity();
                resampler.Reset();
                seenClockGapEpoch=gapEpoch;
                seenClockSequence=clockSequence.load(std::memory_order_acquire);
            } else {
                for(unsigned attempt=0;attempt<3;++attempt){
                    const auto sequence=clockSequence.load(std::memory_order_acquire);
                    if(sequence&1)continue;
                    const auto stamp=clockNs.load(std::memory_order_acquire);
                    const auto frame=clockConsumed.load(std::memory_order_acquire);
                    if(sequence!=clockSequence.load(std::memory_order_acquire))continue;
                    const auto latestGapEpoch=clockGapEpoch.load(std::memory_order_acquire);
                    if(latestGapEpoch!=gapEpoch){
                        clockServo.MarkDiscontinuity();
                        resampler.Reset();
                        seenClockGapEpoch=latestGapEpoch;
                        seenClockSequence=clockSequence.load(std::memory_order_acquire);
                        break;
                    }
                    if(sequence!=seenClockSequence){clockServo.Observe(stamp,frame);seenClockSequence=sequence;}break;
                }
            }
        }
        const double phaseStep = PhaseStep();
        const double step = phaseStep / kSourceStep;
        // A missing frame freezes the consumer position. On a driver reopen
        // Service discards queued output and restores the last consumed phase.
        // HQ input rendering and output sinc share this worker. Service may
        // have to prepare several periods before the next clustered wake.
        const auto target = static_cast<std::uint64_t>(bufferFrames) * SoftwarePeriods();
        const auto available = ring->Available();
        const auto frames = available < target ? target - available : 0;
        if (frames == 0) return;
        const std::size_t maxBatch = std::min<std::size_t>(
            static_cast<std::size_t>(frames),
            std::min(producerPositions.size(), static_cast<std::size_t>(ring->Free())));
        if (maxBatch == 0) return;
        const bool finishing = inputComplete.load(std::memory_order_relaxed);
        const bool alwaysSinc = std::abs(rate - 48000.0) > 0.1;
        const double sincRadius = static_cast<double>(HighQualitySincSession::Lookahead(step));
        const double queueEnd = static_cast<double>(queue.EndFrame());
        const double queueEndPhase = queueEnd * kSourceStep;
        const auto validBegin = static_cast<std::int64_t>(queue.BaseFrame());
        const auto validEnd = static_cast<std::int64_t>(queue.EndFrame());
        const std::size_t outChannels = route.sourceChannelIndices.size();
        const bool partialRouting = outChannels < queue.Channels();
        double phase = sourcePhase;
        double error = phaseError;
        const bool exactUnityStep = !alwaysSinc && phaseStep == kSourceStep && error == 0.0;
        const double initialCursor = phase / kSourceStep;
        std::size_t produced = 0;
        if (alwaysSinc || (exactUnityStep && std::floor(initialCursor) != initialCursor)) {
            while (produced < maxBatch) {
                const double cursor = phase / kSourceStep;
                if (cursor >= queueEnd) break;
                if (!finishing && cursor + sincRadius >= queueEnd) break;
                float* dst = producerBatch.data() + produced * outChannels;
                if (partialRouting) {
                    resampler.SampleRing(
                        cursor,
                        step,
                        queue.Channels(),
                        queue.RingData(),
                        queue.RingCapacity(),
                        validBegin,
                        validEnd,
                        route.sourceChannelIndices,
                        {dst, outChannels});
                } else {
                    resampler.SampleRing(
                        cursor,
                        step,
                        queue.Channels(),
                        queue.RingData(),
                        queue.RingCapacity(),
                        validBegin,
                        validEnd,
                        {sincFrame.data(), queue.Channels()});
                    for (std::size_t c = 0; c < outChannels; ++c) {
                        dst[c] = sincFrame[route.sourceChannelIndices[c]];
                    }
                }
                // Compensate the fractional step under clock drift. At EOF the last
                // partial device frame ends at the submitted source boundary.
                const double increment = phaseStep - error;
                const double next = phase + increment;
                const double end = finishing ? std::min(next, queueEndPhase) : next;
                producerPositions[produced] = end;
                error = (next - phase) - increment;
                phase = end;
                ++produced;
            }
        } else if (exactUnityStep) {
            while (produced < maxBatch) {
                const double cursor = phase / kSourceStep;
                if (cursor >= queueEnd) break;
                float* dst = producerBatch.data() + produced * outChannels;
                if (cursor >= 0.0) {
                    const auto frameIdx = static_cast<std::uint64_t>(cursor);
                    if (const float* srcFrame = queue.Frame(static_cast<std::int64_t>(frameIdx))) {
                        for (std::size_t c = 0; c < outChannels; ++c) {
                            dst[c] = srcFrame[route.sourceChannelIndices[c]];
                        }
                    } else {
                        std::memset(dst, 0, outChannels * sizeof(float));
                    }
                } else {
                    std::memset(dst, 0, outChannels * sizeof(float));
                }
                const double increment = phaseStep - error;
                const double next = phase + increment;
                const double end = finishing ? std::min(next, queueEndPhase) : next;
                producerPositions[produced] = end;
                error = (next - phase) - increment;
                phase = end;
                ++produced;
            }
        } else {
            while (produced < maxBatch) {
                const double cursor = phase / kSourceStep;
                if (cursor >= queueEnd) break;
                const bool useSinc = std::floor(cursor) != cursor;
                if (useSinc && !finishing && cursor + sincRadius >= queueEnd) break;
                float* dst = producerBatch.data() + produced * outChannels;
                if (useSinc) {
                    if (partialRouting) {
                        resampler.SampleRing(
                            cursor,
                            step,
                            queue.Channels(),
                            queue.RingData(),
                            queue.RingCapacity(),
                            validBegin,
                            validEnd,
                            route.sourceChannelIndices,
                            {dst, outChannels});
                    } else {
                        resampler.SampleRing(
                            cursor,
                            step,
                            queue.Channels(),
                            queue.RingData(),
                            queue.RingCapacity(),
                            validBegin,
                            validEnd,
                            {sincFrame.data(), queue.Channels()});
                        for (std::size_t c = 0; c < outChannels; ++c) {
                            dst[c] = sincFrame[route.sourceChannelIndices[c]];
                        }
                    }
                } else if (cursor >= 0.0) {
                    const auto frameIdx = static_cast<std::uint64_t>(cursor);
                    if (const float* srcFrame = queue.Frame(static_cast<std::int64_t>(frameIdx))) {
                        for (std::size_t c = 0; c < outChannels; ++c) {
                            dst[c] = srcFrame[route.sourceChannelIndices[c]];
                        }
                    } else {
                        std::memset(dst, 0, outChannels * sizeof(float));
                    }
                } else {
                    std::memset(dst, 0, outChannels * sizeof(float));
                }
                const double increment = phaseStep - error;
                const double next = phase + increment;
                const double end = finishing ? std::min(next, queueEndPhase) : next;
                producerPositions[produced] = end;
                error = (next - phase) - increment;
                phase = end;
                ++produced;
            }
        }
        if (produced > 0) {
            const std::size_t pushed = ring->PushBatch(producerBatch.data(), producerPositions.data(), produced);
            if (pushed == produced) {
                sourcePhase = phase;
                phaseError = error;
            } else if (pushed > 0) {
                sourcePhase = producerPositions[pushed - 1];
                phaseError = 0.0;
            }
        }
    }
    void Start() {
        if (started) return;
        const auto begin=Diagnostics::NowNs();
        if(diagnostics)diagnostics->Event("{\"event\":\"asio_start_begin\"}");
        active.store(true, std::memory_order_release);
        auto result = driver->api->start();
        if (result != ASE_OK && result != ASE_SUCCESS) { active.store(false); Check(result, "start"); }
        started = true;
        previousRendered = rendered.load();
        lastCallback = std::chrono::steady_clock::now();
        if(diagnostics)diagnostics->Event("{\"event\":\"asio_start_end\",\"durationMs\":"+std::to_string((Diagnostics::NowNs()-begin)/1e6)+"}");
    }
};
AsioRenderer::AsioRenderer(const AsioDeviceConfig& config)
    : impl_(std::make_unique<Impl>(config)) {}
AsioRenderer::~AsioRenderer() = default;
void AsioRenderer::Prime(const InterleavedPcmQueue& queue) {
    // Start may have been called with an empty ring to finish a blocking
    // driver handshake before capture. Arm PCM on the worker, without another
    // driver start/stop. Idle callbacks write zero and do not consume source.
    if (impl_->feeding) throw std::runtime_error("ASIO: playback is already primed.");
    impl_->resampler.Reset();
    impl_->Fill(queue);
    impl_->primeRendered=impl_->rendered.load();impl_->clockServo.Reset();
    impl_->seenClockGapEpoch=impl_->clockGapEpoch.load(std::memory_order_acquire);
    impl_->seenClockSequence=impl_->clockSequence.load(std::memory_order_acquire);
    impl_->feeding=true;
    impl_->primed.store(true, std::memory_order_release);
}
void AsioRenderer::Start() { impl_->Start(); }
void AsioRenderer::SetDiagnostics(Diagnostics* diagnostics) {
    impl_->diagnostics=diagnostics;
    if(diagnostics){std::ostringstream out;out<<"{\"event\":\"asio_open\",\"driver\":"<<JsonString(impl_->driver->name)<<",\"sampleRate\":"<<impl_->rate<<",\"bufferFrames\":"<<impl_->bufferFrames<<",\"outputLatencyFrames\":"<<impl_->outputLatency<<",\"outputReady\":"<<(impl_->outputReady?"true":"false")<<",\"channels\":[";
        for(std::size_t c=0;c<impl_->buffers.size();++c){if(c)out<<',';out<<"{\"physicalZeroBased\":"<<impl_->buffers[c].channelNum<<",\"sampleType\":"<<impl_->types[c]<<'}';}out<<"]}";diagnostics->Event(out.str());}
}
void AsioRenderer::EnableClockSync(bool enabled) {
    if(impl_->feeding)throw std::runtime_error("Clock sync must be selected before playback");
    impl_->clockSync=enabled;
}
void AsioRenderer::SetInputComplete(){impl_->inputComplete.store(true, std::memory_order_release);}
void AsioRenderer::Service(const InterleavedPcmQueue& queue, bool count, DWORD timeout,HANDLE captureWake) {
    auto& p = *impl_;
    MSG message{};
    while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
        TranslateMessage(&message); DispatchMessageW(&message);
    }
    p.countStarvation.store(count);
    const unsigned requests = p.pending.load(std::memory_order_acquire);
    if (requests & 1) {
        // Only clear a reset after the old driver stops. Clearing it on a
        // fatal policy rejection lets late callbacks pop stale-format PCM.
        if (!p.config.reopenOnReset) {
            throw std::runtime_error("ASIO device reset requested; stop and restart explicitly");
        }
        const auto now = std::chrono::steady_clock::now();
        std::size_t kept = 0;
        for (std::size_t i = 0; i < p.recentResetCount; ++i) {
            if (now - p.recentResets[i] <= Impl::kResetWindow) {
                p.recentResets[kept++] = p.recentResets[i];
            }
        }
        p.recentResetCount = kept;
        if (p.recentResetCount >= Impl::kMaxResetsInWindow) {
            throw std::runtime_error("ASIO device reset loop detected; exceeded maximum automatic resets");
        }
        p.recentResets[p.recentResetCount++] = now;
        if(p.diagnostics)p.diagnostics->Event("{\"event\":\"asio_reset_begin\"}");
        const bool wasStarted = p.started;
        const bool hadActivity = wasStarted || p.rendered.load(std::memory_order_acquire) > 0;
        // Stop joins the callback before replacing any callback-owned storage.
        p.Close();
        p.pending.store(0, std::memory_order_release);
        p.sourcePhase = p.consumedPhase.load(std::memory_order_acquire);
        p.phaseError = 0;
        p.resampler.Reset();
        const auto frames = p.deviceFrames.load(std::memory_order_relaxed);
        const auto rendered = p.rendered.load(std::memory_order_relaxed);
        p.priorDeviceSeconds += (frames - p.priorDeviceFrames) / p.rate;
        p.priorClockSeconds += (rendered - p.priorRendered) / p.rate;
        p.priorDeviceFrames = frames;
        p.priorRendered = rendered;
        p.clockServo.Reset();p.primeRendered=p.rendered.load(std::memory_order_acquire);
        p.seenClockGapEpoch=p.clockGapEpoch.load(std::memory_order_acquire);
        p.seenClockSequence=p.clockSequence.load(std::memory_order_acquire);
        p.Open(/*adoptDriverFormat=*/true, /*primeSilent=*/hadActivity);SetDiagnostics(p.diagnostics);
        if(p.feeding){p.Fill(queue);p.primed.store(true, std::memory_order_release);}
        if(wasStarted)p.Start();
        if(p.diagnostics)p.diagnostics->Event("{\"event\":\"asio_reset_end\"}");
    } else if (requests & 2) {
        p.pending.fetch_and(~2u, std::memory_order_acq_rel);
        long input{};
        Check(p.driver->api->getLatencies(&input, &p.outputLatency), "getLatencies");
    }
    if(p.feeding)p.Fill(queue);
    const HANDLE events[]{p.wake.Get(), captureWake};
    // This is also the driver's STA. A posted message should wake the owner
    // for the next dispatch even when no device callback is running.
    const DWORD result = timeout
        ? MsgWaitForMultipleObjectsEx(captureWake ? 2 : 1, events, timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        : WaitForMultipleObjects(captureWake ? 2 : 1, events, FALSE, 0);
    if (result == WAIT_FAILED) throw std::runtime_error("ASIO callback wait failed");
    if (p.feeding && result != WAIT_TIMEOUT) p.Fill(queue);
    const auto rendered = p.rendered.load();
    if (rendered != p.previousRendered) { p.previousRendered = rendered; p.lastCallback = std::chrono::steady_clock::now(); }
    if (std::chrono::steady_clock::now() - p.lastCallback > std::chrono::seconds(3))
        throw std::runtime_error("ASIO：驱动停止提供回调。请检查设备连接并重新启动音频桥。");
}
void AsioRenderer::DiscardConsumed(InterleavedPcmQueue& queue) const {
    // A reset can switch from exact 48 kHz bypass to a wider sinc kernel
    // immediately after a queue erase. Retain the widest permitted past
    // window, without adding it to the active format's playback latency.
    const auto& p = *impl_;
    const double lowestRate = p.config.reopenOnReset ? (p.config.binauralRate ? 44100. : 8000.) : p.rate;
    const unsigned history = p.config.reopenOnReset || p.clockSync || p.UsesSinc()
        ? HighQualitySinc::Radius(p.MaximumResampleStep(lowestRate)) + 2 : 0;
    queue.DiscardBefore(std::max(0., p.ConsumedFrame() - history));
}
std::uint64_t AsioRenderer::BufferedFrames(const InterleavedPcmQueue& queue) const {return queue.FramesAvailable(impl_->ConsumedFrame());}
std::uint64_t AsioRenderer::MinimumFramesAvailable(const InterleavedPcmQueue& queue) const { return queue.FramesAvailable(impl_->SourceFrame()); }
std::uint32_t AsioRenderer::MaximumBufferFrames() const {
    const bool unityBypass = impl_->IsUnityBypass();
    const double maxStep = unityBypass ? 1.0 : impl_->MaximumResampleStep(impl_->rate);
    const std::uint32_t lookahead = impl_->UsesSinc() ? HighQualitySinc::Radius(maxStep) + 2 : 0;
    const auto reserve = static_cast<std::uint32_t>(
        std::ceil(impl_->bufferFrames * impl_->SoftwarePeriods() * maxStep));
    return (std::max)(std::uint32_t(1), reserve + lookahead);
}
std::uint64_t AsioRenderer::RequiredWriteFrame() const {
    if(!impl_->started||!impl_->feeding)return 0;
    return static_cast<std::uint64_t>(std::max(0.,std::ceil(impl_->ConsumedFrame())))+MaximumBufferFrames();
}
bool AsioRenderer::IsDrained(const InterleavedPcmQueue& queue) const {
    // A callback can have popped the last frame without publishing its count yet.
    return queue.FramesAvailable(impl_->SourceFrame()) == 0 &&
        (!impl_->ring || impl_->ring->Available() == 0) &&
        impl_->consumedPhase.load(std::memory_order_acquire) >= impl_->sourcePhase;
}
bool AsioRenderer::FormatPending() const noexcept {
    return (impl_->pending.load(std::memory_order_acquire) & 1) != 0;
}
std::uint64_t AsioRenderer::DeviceFrames(double& seconds) const noexcept {
    const auto frames = impl_->deviceFrames.load(std::memory_order_relaxed);
    seconds = impl_->priorDeviceSeconds + (frames - impl_->priorDeviceFrames) / impl_->rate;
    return frames;
}
std::uint32_t AsioRenderer::ResamplerLookaheadSourceFrames() const noexcept {
    return impl_->UsesSinc() ? HighQualitySinc::Radius(impl_->PhaseStep() / Impl::kSourceStep) : 0;
}
bool AsioRenderer::IsStarted() const { return impl_->started; }
void AsioRenderer::MuteAfterFault() noexcept {
    // Buffer ownership remains with ASIO until stop/dispose on the owner.
    // Late callbacks take the existing buffersReady silence path.
    impl_->active.store(false, std::memory_order_release);
}
void AsioRenderer::Pause() {
    auto& p=*impl_;
    if (!p.started) return;
    struct StopStateGuard {
        std::atomic<bool>& active;
        bool& started;
        ~StopStateGuard() noexcept {
            active.store(false, std::memory_order_release);
            started = false;
        }
    } guard{p.active, p.started};
    p.active.store(false,std::memory_order_release);
    if (p.driver) Check(p.driver->api->stop(),"pause");
}
void AsioRenderer::Hold(bool enabled) {
    if(!impl_->started||!impl_->feeding)throw std::runtime_error("Hold requires active primed playback");
    if(!enabled){
        impl_->resampler.Reset();
        impl_->clockServo.Reset();impl_->primeRendered=impl_->rendered.load();
        impl_->seenClockGapEpoch=impl_->clockGapEpoch.load(std::memory_order_acquire);
        impl_->seenClockSequence=impl_->clockSequence.load(std::memory_order_acquire);
    }
    impl_->hold.store(enabled,std::memory_order_release);
}
void AsioRenderer::Stop() {
    auto& p = *impl_;
    if (!p.started) return;
    struct StopStateGuard {
        std::atomic<bool>& active;
        bool& started;
        ~StopStateGuard() noexcept {
            active.store(false, std::memory_order_release);
            started = false;
        }
    } guard{p.active, p.started};
    p.countStarvation.store(false);
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    // Hold and fault deliberately freeze source consumption. Waiting for
    // their queued PCM would only expire the full two-second watchdog.
    const bool drain = p.active.load(std::memory_order_acquire) && !p.hold.load(std::memory_order_acquire);
    while (drain && p.ring && p.ring->Available() && !(p.pending.load(std::memory_order_acquire) & 1) &&
           std::chrono::steady_clock::now() < deadline) {
        WaitForSingleObject(p.wake.Get(), 10);
    }
    // Round up so a sub-millisecond output latency still waits for the DAC.
    Sleep(static_cast<DWORD>(std::clamp(std::ceil(p.outputLatency * 1000.0 / p.rate), 0.0, 1000.0)));
    p.active.store(false, std::memory_order_release);
    if (p.driver) Check(p.driver->api->stop(), "stop");
}
AsioScalarStats AsioRenderer::ScalarStats() const noexcept {
    const auto& p = *impl_;
    AsioScalarStats stats{};
    stats.callbacks = p.callbackCount.load();
    stats.starvationFrames = p.starved.load();
    stats.bufferFrames = static_cast<std::uint32_t>(p.bufferFrames);
    stats.sampleRate = p.rate;
    stats.sourceFrame = p.SourceFrame();
    return stats;
}
#ifdef SPATIAL_AUDIO_ASIO_TESTING
std::uint64_t AsioRenderer::TestFillCount() const noexcept { return impl_->fillCount; }
#endif
std::vector<EndpointRenderStats> AsioRenderer::Stats() const {
    const auto& p = *impl_;
    EndpointRenderStats stats;
    stats.routeName = p.config.name;
    stats.endpointName = L"ASIO: " + (p.driver ? p.driver->name : L"") + L" (" + std::to_wstring(static_cast<int>(p.rate)) + L" Hz)";
    stats.isMaster = true;
    stats.bufferFrames = p.bufferFrames;
    stats.bufferMilliseconds = p.bufferFrames * 1000.0 / p.rate;
    stats.driverLatencyMilliseconds = p.outputLatency * 1000.0 / p.rate;
    stats.streamLatencyMilliseconds = (p.outputLatency + p.bufferFrames * p.SoftwarePeriods()) * 1000.0 / p.rate;
    stats.defaultPeriodFrames = p.preferred; stats.minimumPeriodFrames = p.minimum; stats.selectedPeriodFrames = p.bufferFrames;
    stats.starvationFrames = p.starved.load(); stats.clockSeconds = p.priorClockSeconds + (p.rendered.load() - p.priorRendered) / p.rate;
    stats.callbacks=p.callbackCount.load();stats.callbackMaxGapNs=p.maxGapNs.load();stats.callbackMaxWorkNs=p.maxWorkNs.load();
    stats.resets=p.resets.load();stats.resyncs=p.resyncs.load();stats.rateChanges=p.rateChanges.load();stats.latencyChanges=p.latencyChanges.load();
    stats.asioRingFrames=p.ring ? static_cast<std::uint32_t>(p.ring->Available()) : 0U;stats.sourceFrame=p.SourceFrame();stats.sampleRate=p.rate;
    stats.resamplerLookaheadMilliseconds = ResamplerLookaheadSourceFrames() / 48.;
    if (p.clockSync) {
        stats.resampleAdjustmentPpm = p.clockServo.Ppm();
        stats.phaseErrorMilliseconds = p.clockServo.PhaseMs();
        stats.clockDiscontinuities = p.clockServo.Resets();
    }
    return {stats};
}
}
