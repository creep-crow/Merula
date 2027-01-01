// Adapted from BestGreed/NativeSpatialPipe (commit ef34866).
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Ordinary V1 queue reader: no target writes, injection, or audio interception.
#define NOMINMAX
#include "pcm_ring.h"
#include "queue_probe.h"
#include "first_party_player_identity.h"
#include <mmdeviceapi.h>
#include <audiopolicy.h>
#include <mmreg.h>
#include <tlhelp32.h>
#include <avrt.h>
#include <atomic>
#include <algorithm>
#include <mutex>
#include <thread>
#include <vector>
#include <set>
#include <map>
#include <string>
#include <cstdio>
#include <cstring>
#include "browser_identity_reader.h"
#include "pcm_source_pool.h"
#include "pcm_scan_gate.h"
#include "pcm_capture_cadence.h"
#include <array>
#include <sstream>

class PcmSessionNotification final : public IAudioSessionNotification {
    std::atomic<LONG> refs{1};
    std::atomic<bool> attached{true};
    HANDLE wakeEvent = nullptr;
    std::atomic<uint32_t>* wakeFlags = nullptr;

public:
    PcmSessionNotification(HANDLE wake, std::atomic<uint32_t>* flags)
        : wakeEvent(wake), wakeFlags(flags) {}

    void detach() {
        attached.store(false, std::memory_order_release);
    }

    ULONG STDMETHODCALLTYPE AddRef() override {
        return static_cast<ULONG>(refs.fetch_add(1, std::memory_order_relaxed) + 1);
    }

    ULONG STDMETHODCALLTYPE Release() override {
        const LONG remaining = refs.fetch_sub(1, std::memory_order_acq_rel) - 1;
        if (remaining == 0) delete this;
        return static_cast<ULONG>(remaining);
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == __uuidof(IUnknown) || riid == __uuidof(IAudioSessionNotification)) {
            *ppv = static_cast<IAudioSessionNotification*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }

    HRESULT STDMETHODCALLTYPE OnSessionCreated(IAudioSessionControl*) override {
        if (attached.load(std::memory_order_acquire) && wakeFlags) {
            wakeFlags->fetch_or(PCM_WAKE_SESSION_CREATED, std::memory_order_release);
            if (wakeEvent) SetEvent(wakeEvent);
        }
        return S_OK;
    }
};

static bool enable_session_notifications(IAudioSessionManager2* sessionManager,
                                         PcmSessionNotification* sessionNotification) {
    if (!sessionManager || !sessionNotification) return false;
    return pcm_enable_session_notifications<IAudioSessionEnumerator*>(
        [&] { return SUCCEEDED(sessionManager->RegisterSessionNotification(sessionNotification)); },
        [&](IAudioSessionEnumerator** out) { return SUCCEEDED(sessionManager->GetSessionEnumerator(out)); },
        [&](IAudioSessionEnumerator* prime, int* count) { return SUCCEEDED(prime->GetCount(count)); },
        [&](IAudioSessionEnumerator* prime) { prime->Release(); },
        [&] {
            sessionNotification->detach();
            sessionManager->UnregisterSessionNotification(sessionNotification);
        });
}

struct PcmSourceTransport {
    HANDLE mapping = nullptr, event = nullptr;
    PcmRing* ring = nullptr;
    std::atomic<uint64_t> lastProgress{0}, activeLease{0}, packets{0}, frames{0};
    std::atomic<uint32_t> generation{0};
    ~PcmSourceTransport() {
        if (ring) UnmapViewOfFile(ring);
        if (mapping) CloseHandle(mapping);
        if (event) CloseHandle(event);
    }
    bool prepare(const std::wstring& name, const std::wstring& eventName) {
        HANDLE newMapping = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, sizeof(PcmRing), name.c_str());
        if (!newMapping) return false;
        if (GetLastError() == ERROR_ALREADY_EXISTS) { CloseHandle(newMapping); return false; }
        HANDLE newEvent = CreateEventW(nullptr, FALSE, FALSE, eventName.c_str());
        if (!newEvent) { CloseHandle(newMapping); return false; }
        if (GetLastError() == ERROR_ALREADY_EXISTS) { CloseHandle(newEvent); CloseHandle(newMapping); return false; }
        auto* newRing = static_cast<PcmRing*>(MapViewOfFile(newMapping, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, sizeof(PcmRing)));
        if (!newRing) { CloseHandle(newEvent); CloseHandle(newMapping); return false; }
        memset(newRing, 0, sizeof(PcmRing));
        newRing->magic = PCM_MAGIC;
        newRing->version = PCM_RING_VERSION;
        newRing->slots = PCM_SLOTS;
        newRing->slotBytes = sizeof(PcmSlot);
        mapping = newMapping;
        event = newEvent;
        ring = newRing;
        return true;
    }

};

struct PcmCapture : QueueProbe {
    static constexpr uint32_t copyBufferBytes = 65536;
    static_assert(copyBufferBytes <= sizeof(PcmSlot::pcm), "copyBufferBytes must fit in PcmSlot::pcm");
    HANDLE stop = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    HANDLE wake = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    HANDLE readerWake = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    std::atomic<uint32_t> wakeFlags{PCM_WAKE_NONE};
    std::thread discover, reader;
    std::mutex lock;
    bool multi = false;
    std::wstring baseName, baseEvent;
    PcmSourcePool pool;
    std::array<QueueInfo, PCM_SOURCE_LIMIT> queues{};
    std::array<PcmSourceTransport, PCM_SOURCE_LIMIT> transports;
    std::atomic<uint32_t> preparedMask{0}, activatedMask{0};
    std::atomic<uint64_t> rosterVersion{0};
    BrowserIdentityReader browserIdentity;
    std::atomic<uint32_t> sourceTabId{0};
    std::atomic<uint64_t> polls{0}, packets{0}, frames{0}, early{0}, dropped{0}, resets{0}, errors{0}, discoveries{0}, timerWakeups{0};
    std::atomic<uint32_t> candidates{0}, state{0}, queuesFound{0};

    void wake_reader() {
        if (readerWake) SetEvent(readerWake);
    }

    static uint64_t process_started(DWORD pid) {
        HANDLE owner = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
        if (!owner) return 0;
        FILETIME created{}, exited{}, kernel{}, user{};
        const BOOL ok = GetProcessTimes(owner, &created, &exited, &kernel, &user);
        CloseHandle(owner);
        return ok ? (uint64_t(created.dwHighDateTime) << 32) | created.dwLowDateTime : 0;
    }

    static PcmSourceKey key(const QueueInfo& q, uint64_t started) {
        return {q.base, q.mapping, q.control, started, q.pid, q.start, q.capacity, q.align, q.channels, q.mask, q.sampleRate, q.streamId};
    }

    bool prepare(uint32_t slot) {
        if (preparedMask.load(std::memory_order_acquire) & (1u << slot)) return true;
        const auto suffix = slot ? L"-" + std::to_wstring(slot) : L"";
        if (!transports[slot].prepare(baseName + suffix, baseEvent + suffix)) {
            ++errors;
            return false;
        }
        preparedMask.fetch_or(1u << slot, std::memory_order_release);
        return true;
    }

    void select_sources(const std::vector<QueueInfo>& advancing) {
        const uint64_t now = pcm_qpc_ns();
        std::vector<PcmSourceKey> keys;
        keys.reserve(advancing.size());
        std::map<uint32_t, uint64_t> started;
        for (const auto& q : advancing) {
            auto [it, inserted] = started.try_emplace(q.pid, 0);
            if (inserted) it->second = process_started(q.pid);
            keys.push_back(key(q, it->second));
        }
        bool rosterChanged = false;
        {
            std::lock_guard guard(lock);
            const uint64_t beforeRetirements = pool.retirements;
            for (uint32_t i = 0; i < PCM_SOURCE_LIMIT; ++i) {
                auto& binding = pool.slots[i];
                const bool replaced = binding.active && std::any_of(keys.begin(), keys.end(), [&](const auto& current) {
                    return current.base == binding.key.base && current != binding.key;
                });
                const bool appxLost = binding.active && binding.key.streamId != PcmStreamId{} &&
                    std::find(keys.begin(), keys.end(), binding.key) == keys.end();
                if (replaced || appxLost) pool.retire(i, binding.lease);
                binding.lastProgress = (std::max)(binding.lastProgress, transports[i].lastProgress.load());
                if (binding.active && std::find(keys.begin(), keys.end(), binding.key) != keys.end())
                    binding.lastProgress = now;
            }
            if (!multi && advancing.size() != 1) pool.retire(0, pool.slots[0].lease);
            pool.expire(now);
            for (uint32_t i = 0; i < PCM_SOURCE_LIMIT; ++i) {
                if (!pool.slots[i].active) transports[i].activeLease.store(0, std::memory_order_release);
            }
            if (pool.retirements != beforeRetirements) {
                rosterVersion.fetch_add(1, std::memory_order_release);
                rosterChanged = true;
            }
        }
        if (!multi && advancing.size() != 1) {
            if (rosterChanged) wake_reader();
            return;
        }
        for (size_t candidate = 0; candidate < keys.size(); ++candidate) {
            int slot;
            {
                std::lock_guard guard(lock);
                if (pool.find(keys[candidate]) >= 0) continue;
                slot = pool.vacant(multi ? PCM_SOURCE_LIMIT : 1);
                if (slot < 0) { ++pool.capacityMisses; continue; }
            }
            // Only this discovery thread installs transports. Existing capture
            // reads continue while a late slot's pages are prepared here.
            if (!prepare(static_cast<uint32_t>(slot))) continue;
            std::lock_guard guard(lock);
            if (pool.bind(slot, keys[candidate], now)) {
                queues[slot] = advancing[candidate];
                transports[slot].lastProgress.store(now);
                transports[slot].activeLease.store(pool.slots[slot].lease, std::memory_order_release);
                rosterVersion.fetch_add(1, std::memory_order_release);
                rosterChanged = true;
            }
        }
        if (rosterChanged) wake_reader();
    }
    struct SlotHealthSummary {
        uint32_t activeSlots = 0;
        uint32_t expiredCount = 0;
    };

    void wake_discovery(uint32_t reason) {
        wakeFlags.fetch_or(reason, std::memory_order_release);
        if (wake) SetEvent(wake);
    }

    SlotHealthSummary sync_and_expire(uint64_t now) {
        SlotHealthSummary summary{};
        {
            std::lock_guard guard(lock);
            const uint64_t beforeRetirements = pool.retirements;
            for (uint32_t i = 0; i < PCM_SOURCE_LIMIT; ++i) {
                auto& binding = pool.slots[i];
                binding.lastProgress = (std::max)(binding.lastProgress,
                    transports[i].lastProgress.load(std::memory_order_acquire));
            }
            pool.expire(now);
            summary.expiredCount = static_cast<uint32_t>(pool.retirements - beforeRetirements);
            if (summary.expiredCount > 0)
                rosterVersion.fetch_add(1, std::memory_order_release);
            const uint32_t limit = multi ? PCM_SOURCE_LIMIT : 1;
            for (uint32_t i = 0; i < PCM_SOURCE_LIMIT; ++i) {
                if (!pool.slots[i].active) {
                    transports[i].activeLease.store(0, std::memory_order_release);
                } else if (i < limit) {
                    ++summary.activeSlots;
                }
            }
        }
        if (summary.expiredCount > 0) wake_reader();
        return summary;
    }

    void find() {
        HRESULT co = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        IMMDeviceEnumerator* enumerator = nullptr;
        CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
                         __uuidof(IMMDeviceEnumerator), reinterpret_cast<void**>(&enumerator));
        IMMDevice* endpointDevice = nullptr;
        IAudioSessionManager2* sessionManager = nullptr;
        PcmSessionNotification* sessionNotification = nullptr;
        bool sessionHooksAvailable = false;
        if (enumerator && !endpoint.empty() &&
            SUCCEEDED(enumerator->GetDevice(endpoint.c_str(), &endpointDevice)) &&
            SUCCEEDED(endpointDevice->Activate(__uuidof(IAudioSessionManager2), CLSCTX_ALL, nullptr,
                                               reinterpret_cast<void**>(&sessionManager)))) {
            sessionNotification = new PcmSessionNotification(wake, &wakeFlags);
            if (enable_session_notifications(sessionManager, sessionNotification)) {
                sessionHooksAvailable = true;
            } else {
                sessionNotification->detach();
                sessionNotification->Release();
                sessionNotification = nullptr;
                sessionManager->Release();
                sessionManager = nullptr;
                endpointDevice->Release();
                endpointDevice = nullptr;
            }
        } else {
            if (sessionManager) { sessionManager->Release(); sessionManager = nullptr; }
            if (endpointDevice) { endpointDevice->Release(); endpointDevice = nullptr; }
        }
        std::vector<BYTE> bytes(1024 * 1024);
        FirstPartyPlayerIdentity playerIdentity(*this);
        std::map<PcmStreamId, uint64_t> lastAppxPositions;
        PcmScanGate gate;
        bool cacheAttempted = false;
        auto publishProfile = [&] {
            if (pcmFingerprint && !cacheAttempted && packets.load(std::memory_order_acquire) != 0) {
                remember_pcm_profile();
                cacheAttempted = true;
            }
        };
        auto wait_discovery = [&](uint32_t timeoutMs) -> bool {
            if (timeoutMs == 0) return WaitForSingleObject(stop, 0) == WAIT_OBJECT_0;
            if (wake) {
                HANDLE waits[]{stop, wake};
                return WaitForMultipleObjects(2, waits, FALSE, timeoutMs) == WAIT_OBJECT_0;
            }
            return WaitForSingleObject(stop, timeoutMs) == WAIT_OBJECT_0;
        };
        while (WaitForSingleObject(stop, 0) != WAIT_OBJECT_0) {
            publishProfile();
            const uint64_t tickNow = pcm_qpc_ns();
            const uint32_t pendingWake = wakeFlags.exchange(PCM_WAKE_NONE, std::memory_order_acq_rel);
            const auto health = sync_and_expire(tickNow);
            if (!gate.should_scan(tickNow, multi, health.activeSlots, health.expiredCount, pendingWake)) {
                if (wait_discovery(gate.wait_timeout_ms(tickNow, health.activeSlots))) break;
                continue;
            }
            uint64_t admissionsBefore = 0;
            {
                std::lock_guard guard(lock);
                admissionsBefore = pool.admissions;
            }
            auto allowed = enumerator ? eligible(enumerator) : std::set<DWORD>{};
            std::vector<QueueInfo> found;
            uint64_t scanned = 0;
            const auto players = sourceTabId ? FirstPartyPlayerIdentity::ActivePlayers{} :
                playerIdentity.active_players(allowed);
            const bool appx = std::any_of(players.begin(), players.end(), [](DWORD pid) { return pid != 0; });
            if (!allowed.empty()) {
                for (uintptr_t at = 0x10000; at < 0x00007fffffff0000ULL && scanned < PCM_SCAN_BUDGET_BYTES;) {
                    MEMORY_BASIC_INFORMATION region{};
                    if (!VirtualQueryEx(process, reinterpret_cast<void*>(at), &region, sizeof(region))) break;
                    uintptr_t next = reinterpret_cast<uintptr_t>(region.BaseAddress) + region.RegionSize;
                    if (next <= at) break;
                    at = next;
                    if (region.State != MEM_COMMIT || region.Type != MEM_PRIVATE ||
                        (region.Protect & (PAGE_GUARD | PAGE_NOACCESS)) ||
                        !(region.Protect & (PAGE_READWRITE | PAGE_WRITECOPY)) ||
                        region.RegionSize > 32 * 1024 * 1024) continue;
                    for (size_t offset = 0; offset < region.RegionSize && scanned < PCM_SCAN_BUDGET_BYTES; offset += bytes.size()) {
                        if (WaitForSingleObject(stop, 0) == WAIT_OBJECT_0) break;
                        const size_t n = pcm_scan_chunk_size(bytes.size(), region.RegionSize - offset,
                                                             PCM_SCAN_BUDGET_BYTES, scanned);
                        if (n == 0) break;
                        const uintptr_t address = reinterpret_cast<uintptr_t>(region.BaseAddress) + offset;
                        if (!read(address, bytes.data(), n)) continue;
                        scanned += n;
                        for (size_t p = 0; p + 8 <= n; p += 8) {
                            uintptr_t v;
                            memcpy(&v, bytes.data() + p, 8);
                            if (v == inputVtable && address + p >= 0x1e0) {
                                QueueInfo q;
                                if (inspect(address + p - 0x1e0, q, allowed, appx) &&
                                    std::none_of(found.begin(), found.end(), [&](auto& old) { return old.base == q.base; }))
                                    found.push_back(q);
                            }
                        }
                    }
                }
            }
            // Queue objects can outlive playback. Distinguish live producers by cursor
            // progression, never by audio level: an advancing silent stream is still live.
            std::vector<uint64_t> positions(found.size());
            std::vector<bool> valid(found.size());
            for (size_t i = 0; i < found.size(); i++) valid[i] = value(found[i].control + 0x10, positions[i]);
            if (!found.empty() && WaitForSingleObject(stop, 30) == WAIT_OBJECT_0) break;
            std::vector<QueueInfo> advancing, anonymous;
            std::map<PcmStreamId, uint64_t> appxPositions;
            for (size_t i = 0; i < found.size(); i++) {
                uint64_t now = 0;
                QueueInfo verified;
                if (!valid[i] || !value(found[i].control + 0x10, now) ||
                    !inspect(found[i].base, verified, allowed, appx) || verified.mapping != found[i].mapping ||
                    verified.control != found[i].control || verified.streamId != found[i].streamId) continue;
                if (!verified.pid) {
                    // These players commit in bursts that can be wider than the ordinary 30 ms probe.
                    const auto previous = lastAppxPositions.find(verified.streamId);
                    const auto before = previous == lastAppxPositions.end() ? positions[i] : previous->second;
                    appxPositions[verified.streamId] = now;
                    if (now > before) anonymous.push_back(verified);
                } else if (now > positions[i]) {
                    auto tag = browserIdentity.lookup(host, verified.pid, verified.base, verified.mapping, verified.control);
                    if (!sourceTabId || tag.tabId == sourceTabId) advancing.push_back(verified);
                }
            }
            lastAppxPositions.swap(appxPositions);
            playerIdentity.match(anonymous, players, bytes, stop);
            for (const auto& queue : anonymous) if (queue.pid) advancing.push_back(queue);
            queuesFound = static_cast<uint32_t>(found.size());
            const uint32_t newCandidates = static_cast<uint32_t>(advancing.size());
            if (candidates.exchange(newCandidates, std::memory_order_acq_rel) != newCandidates)
                wake_reader();
            select_sources(advancing);
            uint32_t activeAfter = 0;
            uint64_t admissionsAfter = 0;
            {
                std::lock_guard guard(lock);
                admissionsAfter = pool.admissions;
                const uint32_t limit = multi ? PCM_SOURCE_LIMIT : 1;
                for (uint32_t i = 0; i < limit; ++i)
                    if (pool.slots[i].active) ++activeAfter;
            }
            discoveries++;
            const uint64_t afterScanNs = pcm_qpc_ns();
            const uint32_t effectiveWake = pendingWake | (health.expiredCount ? PCM_WAKE_SLOT_EXPIRED : PCM_WAKE_NONE);
            gate.on_scan_completed(afterScanNs, multi, activeAfter, allowed.empty(),
                                   effectiveWake, admissionsAfter - admissionsBefore, sessionHooksAvailable);
            if (wait_discovery(gate.wait_timeout_ms(afterScanNs, activeAfter))) break;
        }
        publishProfile();
        if (sessionNotification) {
            sessionNotification->detach();
            if (sessionManager && sessionHooksAvailable)
                sessionManager->UnregisterSessionNotification(sessionNotification);
            sessionNotification->Release();
            sessionNotification = nullptr;
        }
        if (sessionManager) sessionManager->Release();
        if (endpointDevice) endpointDevice->Release();
        if (enumerator) enumerator->Release();
        if (SUCCEEDED(co)) CoUninitialize();
    }

    void retire(uint32_t slot, uint64_t lease) {
        bool retired = false;
        {
            std::lock_guard guard(lock);
            const uint64_t before = pool.retirements;
            pool.retire(slot, lease);
            retired = pool.retirements != before;
            if (retired) rosterVersion.fetch_add(1, std::memory_order_release);
            if (!pool.slots[slot].active)
                transports[slot].activeLease.store(0, std::memory_order_release);
        }
        if (retired) {
            wake_discovery(PCM_WAKE_SLOT_RETIRED);
            wake_reader();
        }
    }

    static constexpr uint64_t idleRevalidateNs = 50000000ULL;
    static constexpr uint64_t activeRevalidateNs = 50000000ULL;

    struct ReaderState {
        uint64_t lease = 0, local = 0, lastValidatedNs = 0, lastPacketBytes = 0;
        uint64_t tagValidatedQpcNs = 0, tagSnapshotGen = 0;
        uint32_t generation = 0, index = 0;
        bool ready = false, tagCached = false;
        BrowserIdentityTag tag{};
    };

    bool next_generation(uint32_t slot, ReaderState& active, uint64_t lease) {
        if (active.generation == UINT32_MAX) {
            ++errors;
            active.ready = false;
            retire(slot, lease);
            return false;
        }
        ++active.generation;
        transports[slot].generation.store(active.generation);
        ++resets;
        return true;
    }

    bool same_queue(const QueueInfo& q) {
        if (!q.base || !q.stat) return false;
        constexpr size_t first = 0x40;
        std::array<BYTE, 0x1e0 + sizeof(uintptr_t) - first> object{};
        if (!read(q.base + first, object.data(), object.size())) return false;
        const auto matches = [&](size_t offset, const auto& expected) {
            return memcmp(object.data() + offset - first, &expected, sizeof(expected)) == 0;
        };
        if (!matches(0x1e0, inputVtable) || !matches(0x50, q.mapping) || !matches(0x58, q.control) ||
            !matches(0x60, q.stat) || !matches(0x68, q.align) || !matches(0xa8, q.capacity)) {
            return false;
        }
        if (q.streamId == PcmStreamId{}) {
            uintptr_t owner = 0;
            memcpy(&owner, object.data(), sizeof(owner));
            std::array<BYTE, 0x10 + sizeof(uintptr_t)> ownerBlock{};
            if (!matches(0x1cc, static_cast<DWORD>(q.pid)) || !owner ||
                !read(owner + 0x10, ownerBlock.data(), ownerBlock.size())) {
                return false;
            }
            DWORD ownerPid = 0;
            uintptr_t association = 0;
            memcpy(&ownerPid, ownerBlock.data(), sizeof(ownerPid));
            memcpy(&association, ownerBlock.data() + 0x10, sizeof(association));
            if (ownerPid != q.pid || association != q.base + 0x1c0) {
                return false;
            }
        } else {
            if (!matches(0x1cc, DWORD{0}) || !matches(0x40, uintptr_t{0}) || !matches(0xe0, q.streamId)) {
                return false;
            }
        }
        std::array<BYTE, 0x14 + 40> statHeader{};
        if (!read(q.stat + 0xa0, statHeader.data(), statHeader.size())) return false;
        uint32_t start = 0, end = 0;
        memcpy(&start, statHeader.data(), sizeof(start));
        memcpy(&end, statHeader.data() + 4, sizeof(end));
        if (start != q.start || end < start || end - start != q.capacity) return false;
        uint16_t tag = 0, bits = 0;
        uint32_t channels = 0, rate = 0, mask = 0, sub = 0;
        pcm_parse_waveformat(statHeader.data() + 0x14, tag, channels, rate, mask, bits, sub);
        return bits == 32 && sub == WAVE_FORMAT_IEEE_FLOAT && channels == q.channels &&
               rate == q.sampleRate && mask == q.mask && (!q.formatTag || tag == q.formatTag);
    }

    struct CaptureOutcome {
        bool polled = false;
        bool committed = false;
        bool reset = false;
        bool burstDraining = false;
        uint64_t observedNs = 0;
    };

    CaptureOutcome capture_one(uint32_t lane, const PcmSourceBinding& binding, const QueueInfo& q,
                               ReaderState& active, uint64_t tickNowNs = 0) {
        CaptureOutcome outcome{};
        auto& transport = transports[lane];
        if (!binding.active || !(activatedMask.load(std::memory_order_acquire) & (1u << lane))) {
            active.ready = false;
            active.tagCached = false;
            active.lastPacketBytes = 0;
            return outcome;
        }
        uint64_t nowNs = tickNowNs;
        auto get_now = [&]() -> uint64_t {
            if (!nowNs) nowNs = pcm_qpc_ns();
            return nowNs;
        };
        const bool identityActive = browserIdentity.active();
        BrowserIdentityTag tag{};
        uint64_t tagValidatedQpcNs = 0;
        uint64_t tagSnapGen = 0;
        if (identityActive) {
            const uint64_t currentGen = browserIdentity.snapshot_generation();
            if (active.tagCached && active.lease == binding.lease && active.tagSnapshotGen == currentGen) {
                if (active.tag.tabId != 0) {
                    const uint64_t now = get_now();
                    const uint64_t effectiveValidated = browserIdentity.effective_validated_qpc_ns(currentGen, active.tagValidatedQpcNs);
                    if (effectiveValidated > 0 && effectiveValidated <= now && now - effectiveValidated <= browserIdentity.leaseNs) {
                        tag = active.tag;
                        tagValidatedQpcNs = effectiveValidated;
                    }
                }
                tagSnapGen = currentGen;
            } else {
                tag = browserIdentity.lookup_at(host, q.pid, q.base, q.mapping, q.control,
                                                get_now(), tagValidatedQpcNs, tagSnapGen);
            }
        }
        if (sourceTabId && tag.tabId != sourceTabId) {
            active.ready = false;
            active.tagCached = false;
            active.lastPacketBytes = 0;
            return outcome;
        }
        const bool primed = active.ready && active.lease == binding.lease;
        if (!primed) {
            if (!same_queue(q)) {
                ++errors; active.ready = false; active.tagCached = false; active.lastPacketBytes = 0; retire(lane, binding.lease); return outcome;
            }
            active.lastValidatedNs = get_now();
        }
        uint64_t cursors[2]{};
        ++polls;
        if (!read(q.control + 0x10, cursors, sizeof(cursors))) {
            ++errors; active.ready = false; active.tagCached = false; active.lastPacketBytes = 0; retire(lane, binding.lease); return outcome;
        }
        outcome.polled = true;
        const uint64_t producerWrite = cursors[0];
        uint64_t write = producerWrite;
        const bool changedTag = active.tag.sourceKeyHi != tag.sourceKeyHi || active.tag.sourceKeyLo != tag.sourceKeyLo ||
            active.tag.browserPid != tag.browserPid || active.tag.tabId != tag.tabId || active.tag.generation != tag.generation;
        const bool resetState = !primed || write < active.local || changedTag;
        if (resetState) {
            outcome.reset = true;
            if (primed && write < active.local) {
                if (!same_queue(q)) {
                    ++errors; active.ready = false; active.tagCached = false; active.lastPacketBytes = 0; retire(lane, binding.lease); return outcome;
                }
                active.lastValidatedNs = get_now();
            }
            if (!next_generation(lane, active, binding.lease)) {
                active.lastPacketBytes = 0;
                return outcome;
            }
            active.lease = binding.lease;
            active.tag = tag;
            active.tagValidatedQpcNs = tagValidatedQpcNs;
            active.tagSnapshotGen = tagSnapGen;
            active.tagCached = identityActive;
            active.local = write;
            active.lastPacketBytes = 0;
            active.ready = true;
        } else if (identityActive) {
            active.tagValidatedQpcNs = tagValidatedQpcNs;
            active.tagSnapshotGen = tagSnapGen;
            active.tagCached = true;
        }
        if (write == active.local) {
            if (primed && !resetState) {
                const uint64_t now = get_now();
                if (now >= active.lastValidatedNs && now - active.lastValidatedNs >= idleRevalidateNs) {
                    if (!same_queue(q)) {
                        ++errors; active.ready = false; active.tagCached = false; active.lastPacketBytes = 0; retire(lane, binding.lease); return outcome;
                    }
                    active.lastValidatedNs = now;
                }
            }
            outcome.observedNs = nowNs;
            return outcome;
        }
        const uint64_t available = write - active.local;
        const uint64_t observed = tickNowNs ? tickNowNs : pcm_qpc_ns();
        outcome.observedNs = observed;
        transport.lastProgress.store(observed);
        const uint64_t maxBlock = (std::min)(copyBufferBytes / q.align, PCM_MAX_FRAMES) * q.align;
        if (available > q.capacity || available % q.align ||
            (q.streamId == PcmStreamId{} && available > maxBlock)) {
            if (!same_queue(q)) {
                ++errors; active.ready = false; active.tagCached = false; active.lastPacketBytes = 0; retire(lane, binding.lease); return outcome;
            }
            active.lastValidatedNs = observed;
            active.lastPacketBytes = 0;
            outcome.reset = true;
            ++dropped; active.local = write; next_generation(lane, active, binding.lease); return outcome;
        }
        // Drain each verified APPX burst in bounded blocks over successive reader polls.
        const uint64_t count = (std::min)(available, maxBlock);
        const bool burstDraining = available > maxBlock;
        write = active.local + count;
        if (transport.activeLease.load(std::memory_order_acquire) != binding.lease) {
            active.ready = false;
            active.tagCached = false;
            active.lastPacketBytes = 0;
            return outcome;
        }
        auto& slot = transport.ring->blocks[active.index % PCM_SLOTS];
        if (InterlockedCompareExchange(&slot.ready, 0, 0) != 0) {
            outcome.reset = true;
            ++dropped; active.local = write; return outcome;
        }
        const uint32_t offset = static_cast<uint32_t>(active.local % q.capacity);
        const uint32_t first = (std::min)(static_cast<uint32_t>(count), q.capacity - offset);
        if (!read(q.mapping + q.start + offset, slot.pcm, first) ||
            (count > first && !read(q.mapping + q.start, reinterpret_cast<BYTE*>(slot.pcm) + first, count - first))) {
            ++errors; active.ready = false; active.tagCached = false; active.lastPacketBytes = 0; retire(lane, binding.lease); return outcome;
        }
        uint64_t after[2]{};
        const bool afterOk = read(q.control + 0x10, after, sizeof(after));
        const bool cursorAnomaly = !afterOk || after[0] < producerWrite || after[0] - active.local > q.capacity;
        const bool sizeAnomaly = active.lastPacketBytes != 0 &&
            (available > active.lastPacketBytes
                 ? available - active.lastPacketBytes > q.align
                 : active.lastPacketBytes - available > q.align);
        const bool cadenceElapsed = observed >= active.lastValidatedNs &&
            observed - active.lastValidatedNs >= activeRevalidateNs;
        const bool needValidate = cadenceElapsed || cursorAnomaly || sizeAnomaly || q.streamId != PcmStreamId{};
        const bool sameAfter = !needValidate || same_queue(q);
        if (cursorAnomaly || !sameAfter) {
            ++dropped; active.ready = false; active.tagCached = false; active.lastPacketBytes = 0;
            if (!sameAfter) retire(lane, binding.lease);
            return outcome;
        }
        if (needValidate) active.lastValidatedNs = observed;
        if (transport.activeLease.load(std::memory_order_acquire) != binding.lease) {
            active.ready = false;
            active.tagCached = false;
            active.lastPacketBytes = 0;
            return outcome;
        }
        const bool unread = after[1] <= active.local;
        const uint32_t n = static_cast<uint32_t>(count / q.align);
        slot.descriptor = {sizeof(PcmDescriptor), q.pid, host, active.generation, q.sampleRate, q.channels, q.mask, n,
            q.base, active.local / q.align, observed, pcm_qpc_ns(), after[1] / q.align, unread ? 1u : 0u, 0, tag};
        if (tag.tabId) slot.descriptor.flags |= 2;
        InterlockedExchange(&slot.ready, 1);
        ++active.index; ++packets; frames += n;
        ++transport.packets; transport.frames += n;
        if (unread) early += n;
        SetEvent(transport.event);
        active.local = write;
        active.lastPacketBytes = available;
        outcome.committed = true;
        outcome.burstDraining = burstDraining;
        return outcome;
    }

    void capture() {
        DWORD task = 0;
        HANDLE mmcss = AvSetMmThreadCharacteristicsW(L"Pro Audio", &task);
        HANDLE timer = CreateWaitableTimerExW(nullptr, nullptr, 2, TIMER_ALL_ACCESS);
        if (!timer || !readerWake) {
            ++errors;
            if (timer) CloseHandle(timer);
            if (mmcss) AvRevertMmThreadCharacteristics(mmcss);
            return;
        }
        std::array<ReaderState, PCM_SOURCE_LIMIT> cursors{};
        std::array<PcmSourceBinding, PCM_SOURCE_LIMIT> bindings{};
        std::array<QueueInfo, PCM_SOURCE_LIMIT> snapshot{};
        std::array<uint64_t, PCM_SOURCE_LIMIT> cadenceLeases{};
        PcmCaptureCadence cadence;
        uint64_t seenRosterVersion = 0;
        bool timerArmed = false;
        while (WaitForSingleObject(stop, 0) != WAIT_OBJECT_0) {
            const uint64_t currentRosterVersion = rosterVersion.load(std::memory_order_acquire);
            if (currentRosterVersion != seenRosterVersion) {
                std::lock_guard guard(lock);
                bindings = pool.slots;
                snapshot = queues;
                seenRosterVersion = rosterVersion.load(std::memory_order_relaxed);
            }
            const uint32_t laneLimit = multi ? PCM_SOURCE_LIMIT : 1;
            const uint32_t currentActivated = activatedMask.load(std::memory_order_acquire);
            bool anyBound = false;
            uint32_t activeMask = 0;
            for (uint32_t lane = 0; lane < laneLimit; ++lane) {
                const bool laneBound = bindings[lane].active;
                anyBound |= laneBound;
                if (laneBound && (currentActivated & (1u << lane))) {
                    activeMask |= (1u << lane);
                    if (cadenceLeases[lane] != bindings[lane].lease) {
                        cadence.reset_lane(lane);
                        cadenceLeases[lane] = bindings[lane].lease;
                    }
                } else {
                    cursors[lane].ready = false;
                    cursors[lane].tagCached = false;
                    cursors[lane].lastPacketBytes = 0;
                    if (cadenceLeases[lane] != 0) {
                        cadence.reset_lane(lane);
                        cadenceLeases[lane] = 0;
                    }
                }
            }
            state = anyBound ? 1 : (!multi && candidates.load(std::memory_order_acquire) > 1 ? 2 : 0);
            if (activeMask == 0) {
                if (timerArmed) {
                    CancelWaitableTimer(timer);
                    timerArmed = false;
                }
                HANDLE waits[]{stop, readerWake};
                if (WaitForMultipleObjects(2, waits, FALSE, INFINITE) == WAIT_OBJECT_0) break;
                continue;
            }
            const uint64_t tickNow = pcm_qpc_ns();
            bool anyCommitted = false;
            for (uint32_t lane = 0; lane < laneLimit; ++lane) {
                if ((activeMask & (1u << lane)) == 0) continue;
                const bool needsPrime = !cursors[lane].ready || cursors[lane].lease != bindings[lane].lease;
                if (!needsPrime && !cadence.should_poll(lane, tickNow)) continue;
                const auto outcome = capture_one(lane, bindings[lane], snapshot[lane], cursors[lane], tickNow);
                if (!cursors[lane].ready) {
                    cadence.on_reset(lane, tickNow, cursors[lane].lastValidatedNs);
                } else if (outcome.committed) {
                    anyCommitted = true;
                    cadence.on_commit(lane, outcome.observedNs, cursors[lane].lastValidatedNs, outcome.burstDraining);
                } else if (outcome.reset) {
                    cadence.on_reset(lane, tickNow, cursors[lane].lastValidatedNs);
                } else if (outcome.polled) {
                    cadence.on_empty_poll(lane, tickNow, cursors[lane].lastValidatedNs);
                }
            }
            const uint64_t afterNow = anyCommitted ? pcm_qpc_ns() : tickNow;
            const uint64_t waitNs = cadence.next_wait_ns(afterNow, activeMask);
            LARGE_INTEGER due{};
            due.QuadPart = -static_cast<LONGLONG>((waitNs + 99ULL) / 100ULL);
            if (due.QuadPart >= 0) due.QuadPart = -10000;
            if (!SetWaitableTimer(timer, &due, 0, nullptr, nullptr, FALSE)) {
                ++errors;
                break;
            }
            timerArmed = true;
            HANDLE waits[]{stop, readerWake, timer};
            const DWORD waited = WaitForMultipleObjects(3, waits, FALSE, INFINITE);
            if (waited == WAIT_OBJECT_0) break;
            if (waited == WAIT_OBJECT_0 + 2) {
                timerArmed = false;
                ++timerWakeups;
            }
        }
        state = 3;
        CancelWaitableTimer(timer);
        CloseHandle(timer);
        if (mmcss) AvRevertMmThreadCharacteristics(mmcss);
    }

    void stats(char* out, uint32_t size) {
        PcmSourcePool snapshot;
        {
            std::lock_guard guard(lock);
            snapshot = pool;
        }
        const auto& first = snapshot.slots[0];
        std::ostringstream json;
        json << "{\"state\":" << state.load() << ",\"candidates\":" << candidates.load()
             << ",\"discoveredQueues\":" << queuesFound.load()
             << ",\"selectedPid\":" << (first.active ? first.key.pid : 0)
             << ",\"selectedProcessStarted\":" << (first.active ? first.key.processStarted : 0)
             << ",\"packets\":" << packets.load() << ",\"frames\":" << frames.load()
             << ",\"copiedBeforeWindowsConsumedFrames\":" << early.load()
             << ",\"dropped\":" << dropped.load() << ",\"resets\":" << resets.load()
             << ",\"readErrors\":" << errors.load() << ",\"polls\":" << polls.load()
             << ",\"discoveries\":" << discoveries.load() << ",\"multiSource\":" << (multi ? "true" : "false")
             << ",\"slotLimit\":" << (multi ? PCM_SOURCE_LIMIT : 1)
             << ",\"sourceAdmissions\":" << snapshot.admissions << ",\"sourceRetirements\":" << snapshot.retirements
             << ",\"capacityMisses\":" << snapshot.capacityMisses << ",\"sources\":[";
        for (uint32_t lane = 0; lane < (multi ? PCM_SOURCE_LIMIT : 1); ++lane) {
            if (lane) json << ',';
            const auto& binding = snapshot.slots[lane];
            const auto& transport = transports[lane];
            json << "{\"slot\":" << lane << ",\"active\":" << (binding.active ? "true" : "false")
                 << ",\"prepared\":" << ((preparedMask.load() & (1u << lane)) ? "true" : "false")
                 << ",\"activated\":" << ((activatedMask.load() & (1u << lane)) ? "true" : "false")
                 << ",\"pid\":" << (binding.active ? binding.key.pid : 0)
                 << ",\"processStarted\":" << (binding.active ? binding.key.processStarted : 0)
                 << ",\"streamId\":\"0x" << std::hex << (binding.active ? binding.key.base : 0) << std::dec << '"'
                 << ",\"lease\":" << binding.lease << ",\"generation\":" << transport.generation.load()
                 << ",\"packets\":" << transport.packets.load() << ",\"frames\":" << transport.frames.load() << '}';
        }
        json << "],\"readOnlyTarget\":true,\"scope\":\"ordinary V1 queues, 48k Float32, no SRC\"}";
        const auto text = json.str();
        if (text.size() >= size) { if (size) out[0] = 0; return; }
        memcpy(out, text.c_str(), text.size() + 1);
    }

    ~PcmCapture() {
        if (stop) SetEvent(stop);
        if (reader.joinable()) reader.join();
        if (discover.joinable()) discover.join();
        if (readerWake) CloseHandle(readerWake);
        if (wake) CloseHandle(wake);
        if (stop) CloseHandle(stop);
    }
};
static void*open_capture(DWORD pid,const wchar_t*endpoint,DWORD source,const wchar_t*name,const wchar_t*event,const wchar_t*identityFile,uint32_t leaseMs,uint32_t tabId,bool multi=false){
 if(!endpoint||!name||!event)return nullptr;auto*p=new PcmCapture;p->host=pid;p->source=source;p->endpoint=endpoint;
 auto open_and_find_image=[&]() -> DWORD {
  if(p->process){CloseHandle(p->process);p->process=nullptr;}
  p->process=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|PROCESS_VM_READ,FALSE,pid);
  if(!p->process)return GetLastError();
  DWORD protection=0;
  if(!GetProcessInformation(p->process,(PROCESS_INFORMATION_CLASS)7,&protection,4)||protection!=0xfffffffe)
   return ERROR_NOT_SUPPORTED;
  HANDLE snapshot=CreateToolhelp32Snapshot(TH32CS_SNAPMODULE|TH32CS_SNAPMODULE32,pid);
  if(snapshot==INVALID_HANDLE_VALUE)return GetLastError();
  MODULEENTRY32W mod{};
  mod.dwSize = sizeof(mod);
  if(Module32FirstW(snapshot,&mod)&&!_wcsicmp(mod.szModule,L"audiodg.exe"))p->image=(uintptr_t)mod.modBaseAddr;
  CloseHandle(snapshot);
  return p->image?ERROR_SUCCESS:ERROR_MOD_NOT_FOUND;
 };
 const DWORD status=open_and_find_image();
 if(status!=ERROR_SUCCESS&&(status!=ERROR_ACCESS_DENIED||!with_audio_read_privilege(open_and_find_image))){delete p;return nullptr;}
 if(!p->image||!p->select_pcm_profile()){delete p;return nullptr;}

 p->multi=multi;p->baseName=name;p->baseEvent=event;
 for(uint32_t lane=0;lane<(multi?PCM_SOURCE_INITIAL:1);++lane)if(!p->prepare(lane)){delete p;return nullptr;}
 if(!multi)p->activatedMask=1;
 if(identityFile){if(!p->browserIdentity.start(identityFile,leaseMs)){delete p;return nullptr;}p->sourceTabId=tabId;}
 p->discover=std::thread([p]{p->find();});p->reader=std::thread([p]{p->capture();});return p;
}
extern "C" __declspec(dllexport) void*nsp_pcm_capture_open(DWORD pid,const wchar_t*endpoint,DWORD source,const wchar_t*name,const wchar_t*event){return open_capture(pid,endpoint,source,name,event,nullptr,0,0);}
extern "C" __declspec(dllexport) void*nsp_pcm_capture_open_browser(DWORD pid,const wchar_t*endpoint,DWORD source,const wchar_t*name,const wchar_t*event,const wchar_t*identityFile,uint32_t leaseMs,uint32_t tabId){return open_capture(pid,endpoint,source,name,event,identityFile,leaseMs,tabId);}
extern "C" __declspec(dllexport) void*nsp_pcm_capture_open_multi(DWORD pid,const wchar_t*endpoint,DWORD source,const wchar_t*name,const wchar_t*event,const wchar_t*identityFile,uint32_t leaseMs,uint32_t tabId){return open_capture(pid,endpoint,source,name,event,identityFile,leaseMs,tabId,true);}
extern "C" __declspec(dllexport) uint32_t nsp_pcm_capture_source_mask(void*ctx){return ctx?static_cast<PcmCapture*>(ctx)->preparedMask.load(std::memory_order_acquire):0;}
extern "C" __declspec(dllexport) int nsp_pcm_capture_activate_source(void*ctx,uint32_t lane){
 if(!ctx||lane>=PCM_SOURCE_LIMIT)return -1;
 auto*p=static_cast<PcmCapture*>(ctx);
 if(!(p->preparedMask.load(std::memory_order_acquire)&(1u<<lane)))return -1;
 const uint32_t bit=1u<<lane;
 if((p->activatedMask.fetch_or(bit,std::memory_order_acq_rel)&bit)==0)p->wake_reader();
 return 0;
}
extern "C" __declspec(dllexport) void nsp_pcm_capture_stats(void*ctx,char*out,uint32_t n){if(ctx&&out)static_cast<PcmCapture*>(ctx)->stats(out,n);}
extern "C" __declspec(dllexport) void nsp_pcm_capture_close(void*ctx){delete (PcmCapture*)ctx;}
