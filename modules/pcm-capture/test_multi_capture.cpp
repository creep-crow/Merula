// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Exercise the real producer with queues owned by this test process.
#include "pcm_capture.cpp"
#include <cassert>
#include <deque>
#include <memory>

struct OwnedQueue {
    std::array<unsigned char, 0x200> object{};
    std::array<unsigned char, 0x40> owner{};
    std::array<unsigned char, 0x100> stat{};
    std::array<uint64_t, 4> control{};
    std::array<float, 15360> samples{}; // 61440 bytes: divisible by 4, 8, 24, 32, 48, 64
    QueueInfo info;
    uintptr_t vtableValue = 0;

    explicit OwnedQueue(uintptr_t vtable) : vtableValue(vtable) {
        info.base = reinterpret_cast<uintptr_t>(object.data());
        info.mapping = reinterpret_cast<uintptr_t>(samples.data());
        info.control = reinterpret_cast<uintptr_t>(control.data());
        info.stat = reinterpret_cast<uintptr_t>(stat.data());
        info.pid = GetCurrentProcessId();
        info.capacity = sizeof(samples);
        configure_format(48000, 2, 3, WAVE_FORMAT_IEEE_FLOAT);
    }

    void write_object_and_stat(uint32_t sampleRate, uint32_t channels, uint32_t mask,
                               uint16_t formatTag, uint16_t bits = 32,
                               uint32_t sub = WAVE_FORMAT_IEEE_FLOAT,
                               uint32_t customCapacity = 0, uint64_t customMapping = 0,
                               PcmStreamId streamId = {}) {
        const uint32_t cap = customCapacity ? customCapacity : static_cast<uint32_t>(sizeof(samples));
        const uint64_t mapAddr = customMapping ? customMapping : reinterpret_cast<uintptr_t>(samples.data());
        const uint32_t align = channels * 4;
        const bool isAppx = (streamId != PcmStreamId{});
        const DWORD pidField = isAppx ? 0u : static_cast<DWORD>(GetCurrentProcessId());
        const uintptr_t ownerAddr = isAppx ? 0u : reinterpret_cast<uintptr_t>(owner.data());
        const uintptr_t assoc = reinterpret_cast<uintptr_t>(object.data()) + 0x1c0;
        memset(owner.data(), 0, owner.size());
        if (!isAppx) {
            memcpy(owner.data() + 0x10, &pidField, sizeof(pidField));
            memcpy(owner.data() + 0x20, &assoc, sizeof(assoc));
        }
        memset(object.data(), 0, object.size());
        memcpy(object.data() + 0x40, &ownerAddr, sizeof(ownerAddr));
        memcpy(object.data() + 0x50, &mapAddr, sizeof(mapAddr));
        memcpy(object.data() + 0x58, &info.control, sizeof(info.control));
        memcpy(object.data() + 0x60, &info.stat, sizeof(info.stat));
        memcpy(object.data() + 0x68, &align, sizeof(align));
        memcpy(object.data() + 0xa8, &cap, sizeof(cap));
        memcpy(object.data() + 0xe0, &streamId, sizeof(streamId));
        memcpy(object.data() + 0x1cc, &pidField, sizeof(pidField));
        memcpy(object.data() + 0x1e0, &vtableValue, sizeof(vtableValue));

        memset(stat.data(), 0, stat.size());
        uint32_t start = 0, end = cap;
        memcpy(stat.data() + 0xa0, &start, sizeof(start));
        memcpy(stat.data() + 0xa4, &end, sizeof(end));
        BYTE fmt[40]{};
        WORD tagW = formatTag, chW = static_cast<WORD>(channels), bitsW = bits;
        DWORD rateD = sampleRate, subD = sub, maskD = mask;
        memcpy(fmt + 0, &tagW, 2);
        memcpy(fmt + 2, &chW, 2);
        memcpy(fmt + 4, &rateD, 4);
        memcpy(fmt + 14, &bitsW, 2);
        if (formatTag == WAVE_FORMAT_EXTENSIBLE) {
            memcpy(fmt + 20, &maskD, 4);
            memcpy(fmt + 24, &subD, 4);
        }
        memcpy(stat.data() + 0xb4, fmt, sizeof(fmt));
    }

    void configure_format(uint32_t sampleRate, uint32_t channels, uint32_t mask,
                          uint16_t formatTag, uint16_t bits = 32,
                          uint32_t sub = WAVE_FORMAT_IEEE_FLOAT,
                          uint32_t customCapacity = 0, uint64_t customMapping = 0,
                          PcmStreamId streamId = {}) {
        write_object_and_stat(sampleRate, channels, mask, formatTag, bits, sub, customCapacity, customMapping, streamId);
        info.mapping = customMapping ? customMapping : reinterpret_cast<uintptr_t>(samples.data());
        info.capacity = customCapacity ? customCapacity : static_cast<uint32_t>(sizeof(samples));
        info.channels = channels;
        info.mask = mask;
        info.align = channels * 4;
        info.sampleRate = sampleRate;
        info.formatTag = formatTag;
        info.streamId = streamId;
        info.pid = (streamId != PcmStreamId{}) ? 0u : static_cast<uint32_t>(GetCurrentProcessId());
    }

    void append(float value, uint32_t frames = 480) {
        const uint32_t capFloats = info.capacity / sizeof(float);
        for (uint32_t sample = 0; sample < frames * info.channels; ++sample)
            samples[(control[2] / 4 + sample) % capFloats] = value;
        control[2] += frames * info.align;
    }
};

static void test_roster() {
    PcmSourcePool pool;
    for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
        PcmSourceKey key;
        key.base = lane + 1;
        assert(pool.vacant() == static_cast<int>(lane));
        assert(pool.bind(lane, key, 1));
    }
    assert(pool.vacant() == -1);
    pool.slots[1].lastProgress = PCM_SOURCE_IDLE_NS;
    pool.expire(PCM_SOURCE_IDLE_NS + 1);
    assert(pool.retirements == 7);
    assert(pool.slots[1].active);
    const uint64_t oldLease = pool.slots[0].lease;
    PcmSourceKey replacement;
    replacement.base = 100;
    assert(pool.bind(0, replacement, PCM_SOURCE_IDLE_NS + 1));
    assert(pool.slots[0].lease == oldLease + 1);
    pool.retire(0, oldLease);
    assert(pool.slots[0].active);
}

static void test_session_notification_com() {
    struct FakeAudioSessionEnumerator final : IAudioSessionEnumerator {
        std::atomic<LONG> refs{0};
        HRESULT getCountHr = S_OK;
        int count = 3;
        uint32_t getCountCalls = 0;

        HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
            if (!ppv) return E_POINTER;
            if (riid == __uuidof(IUnknown) || riid == __uuidof(IAudioSessionEnumerator)) {
                *ppv = static_cast<IAudioSessionEnumerator*>(this);
                AddRef();
                return S_OK;
            }
            *ppv = nullptr;
            return E_NOINTERFACE;
        }
        ULONG STDMETHODCALLTYPE AddRef() override { return static_cast<ULONG>(++refs); }
        ULONG STDMETHODCALLTYPE Release() override { return static_cast<ULONG>(--refs); }
        HRESULT STDMETHODCALLTYPE GetCount(int* sessionCount) override {
            ++getCountCalls;
            if (FAILED(getCountHr)) return getCountHr;
            if (sessionCount) *sessionCount = count;
            return S_OK;
        }
        HRESULT STDMETHODCALLTYPE GetSession(int, IAudioSessionControl** session) override {
            if (session) *session = nullptr;
            return E_NOTIMPL;
        }
    };

    struct FakeAudioSessionManager2 final : IAudioSessionManager2 {
        HRESULT registerHr = S_OK;
        HRESULT getEnumeratorHr = S_OK;
        FakeAudioSessionEnumerator enumerator{};
        IAudioSessionNotification* registered = nullptr;
        uint32_t registerCalls = 0;
        uint32_t unregisterCalls = 0;

        HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
            if (!ppv) return E_POINTER;
            if (riid == __uuidof(IUnknown) || riid == __uuidof(IAudioSessionManager) ||
                riid == __uuidof(IAudioSessionManager2)) {
                *ppv = static_cast<IAudioSessionManager2*>(this);
                return S_OK;
            }
            *ppv = nullptr;
            return E_NOINTERFACE;
        }
        ULONG STDMETHODCALLTYPE AddRef() override { return 1; }
        ULONG STDMETHODCALLTYPE Release() override { return 1; }
        HRESULT STDMETHODCALLTYPE GetAudioSessionControl(LPCGUID, DWORD, IAudioSessionControl** out) override {
            if (out) *out = nullptr;
            return E_NOTIMPL;
        }
        HRESULT STDMETHODCALLTYPE GetSimpleAudioVolume(LPCGUID, DWORD, ISimpleAudioVolume** out) override {
            if (out) *out = nullptr;
            return E_NOTIMPL;
        }
        HRESULT STDMETHODCALLTYPE GetSessionEnumerator(IAudioSessionEnumerator** out) override {
            if (FAILED(getEnumeratorHr)) {
                if (out) *out = nullptr;
                return getEnumeratorHr;
            }
            enumerator.AddRef();
            if (out) *out = &enumerator;
            return S_OK;
        }
        HRESULT STDMETHODCALLTYPE RegisterSessionNotification(IAudioSessionNotification* n) override {
            ++registerCalls;
            if (FAILED(registerHr)) return registerHr;
            registered = n;
            if (registered) registered->AddRef();
            return S_OK;
        }
        HRESULT STDMETHODCALLTYPE UnregisterSessionNotification(IAudioSessionNotification* n) override {
            ++unregisterCalls;
            if (registered == n && registered) {
                registered->Release();
                registered = nullptr;
            }
            return S_OK;
        }
        HRESULT STDMETHODCALLTYPE RegisterDuckNotification(LPCWSTR, IAudioVolumeDuckNotification*) override {
            return E_NOTIMPL;
        }
        HRESULT STDMETHODCALLTYPE UnregisterDuckNotification(IAudioVolumeDuckNotification*) override {
            return E_NOTIMPL;
        }
    };

    HANDLE wake = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    assert(wake != nullptr);
    std::atomic<uint32_t> wakeFlags{PCM_WAKE_NONE};

    // 1. Success: Register -> GetSessionEnumerator -> GetCount -> Release, then OnSessionCreated wakes.
    {
        FakeAudioSessionManager2 manager;
        auto* notification = new PcmSessionNotification(wake, &wakeFlags);
        assert(enable_session_notifications(&manager, notification));
        assert(manager.registerCalls == 1 && manager.unregisterCalls == 0);
        assert(manager.enumerator.getCountCalls == 1 && manager.enumerator.refs.load() == 0);
        assert(manager.registered == notification);
        assert(SUCCEEDED(notification->OnSessionCreated(nullptr)));
        assert((wakeFlags.load() & PCM_WAKE_SESSION_CREATED) != 0);
        assert(WaitForSingleObject(wake, 0) == WAIT_OBJECT_0);
        notification->detach();
        assert(SUCCEEDED(manager.UnregisterSessionNotification(notification)));
        assert(notification->Release() == 0);
    }

    // 2. GetSessionEnumerator failure: rolls back registration and suppresses callbacks.
    {
        wakeFlags.store(PCM_WAKE_NONE);
        ResetEvent(wake);
        FakeAudioSessionManager2 manager;
        manager.getEnumeratorHr = E_FAIL;
        auto* notification = new PcmSessionNotification(wake, &wakeFlags);
        assert(!enable_session_notifications(&manager, notification));
        assert(manager.registerCalls == 1 && manager.unregisterCalls == 1);
        assert(manager.registered == nullptr);
        assert(manager.enumerator.getCountCalls == 0 && manager.enumerator.refs.load() == 0);
        assert(SUCCEEDED(notification->OnSessionCreated(nullptr)));
        assert(wakeFlags.load() == PCM_WAKE_NONE);
        assert(WaitForSingleObject(wake, 0) == WAIT_TIMEOUT);
        assert(notification->Release() == 0);
    }

    // 3. GetCount failure: releases enumerator, rolls back registration, and suppresses callbacks.
    {
        wakeFlags.store(PCM_WAKE_NONE);
        ResetEvent(wake);
        FakeAudioSessionManager2 manager;
        manager.enumerator.getCountHr = E_FAIL;
        auto* notification = new PcmSessionNotification(wake, &wakeFlags);
        assert(!enable_session_notifications(&manager, notification));
        assert(manager.registerCalls == 1 && manager.unregisterCalls == 1);
        assert(manager.registered == nullptr);
        assert(manager.enumerator.getCountCalls == 1 && manager.enumerator.refs.load() == 0);
        assert(SUCCEEDED(notification->OnSessionCreated(nullptr)));
        assert(wakeFlags.load() == PCM_WAKE_NONE);
        assert(WaitForSingleObject(wake, 0) == WAIT_TIMEOUT);
        assert(notification->Release() == 0);
    }

    CloseHandle(wake);
}

int main() {
    test_roster();
    test_session_notification_com();
    auto captureOwner = std::make_unique<PcmCapture>();
    auto& capture = *captureOwner;
    capture.multi = true;
    capture.process = GetCurrentProcess();
    capture.host = GetCurrentProcessId();
    capture.image = 0x10000000;
    uintptr_t vtable_rva = 0;
    for (const auto& profile : NSP_PCM_PROFILES)
        if (profile.level == NSP_PCM_ANCHOR) { vtable_rva = profile.inputVtableRva; break; }
    assert(vtable_rva);
    capture.inputVtable = capture.image + vtable_rva;
    capture.baseName = L"Local\\Merula-Multi-Test-" + std::to_wstring(GetCurrentProcessId()) + L"-" + std::to_wstring(pcm_qpc_ns());
    capture.baseEvent = capture.baseName + L"-event";
    for (uint32_t lane = 0; lane < PCM_SOURCE_INITIAL; ++lane) assert(capture.prepare(lane));
    assert(nsp_pcm_capture_source_mask(&capture) == 15);
    assert(nsp_pcm_capture_activate_source(&capture, 4) == -1);

    std::deque<OwnedQueue> sources;
    for (uint32_t lane = 0; lane < 9; ++lane) sources.emplace_back(capture.inputVtable);
    std::vector<QueueInfo> candidates;
    for (uint32_t lane = 0; lane < PCM_SOURCE_INITIAL; ++lane) candidates.push_back(sources[lane].info);
    capture.select_sources(candidates);
    std::array<PcmCapture::ReaderState, PCM_SOURCE_LIMIT> cursors{};
    auto poll = [&](uint32_t lane) {
        capture.capture_one(lane, capture.pool.slots[lane], capture.queues[lane], cursors[lane]);
    };
    for (uint32_t lane = 0; lane < PCM_SOURCE_INITIAL; ++lane) {
        assert(nsp_pcm_capture_activate_source(&capture, lane) == 0);
        poll(lane);
        sources[lane].append(static_cast<float>(lane + 1));
        poll(lane);
        auto& block = capture.transports[lane].ring->blocks[0];
        assert(block.ready == 1 && block.descriptor.frames == 480);
        assert(block.descriptor.generation == 1);
        for (uint32_t i = 0; i < 960; ++i) assert(block.pcm[i] == static_cast<float>(lane + 1));
        InterlockedExchange(&block.ready, 0);
    }
    for (uint32_t lane = PCM_SOURCE_INITIAL; lane < PCM_SOURCE_LIMIT; ++lane)
        candidates.push_back(sources[lane].info);
    capture.select_sources(candidates);
    assert(nsp_pcm_capture_source_mask(&capture) == 255);
    // A delayed consumer starts at the latest cursor, without replaying audio
    // produced while its slot was waiting for the control-plane attachment.
    sources[4].append(5);
    poll(4);
    assert(capture.transports[4].packets == 0);
    assert(nsp_pcm_capture_activate_source(&capture, 4) == 0);
    poll(4);
    sources[4].append(6);
    poll(4);
    auto& fifth = capture.transports[4].ring->blocks[0];
    assert(fifth.ready == 1 && fifth.descriptor.firstSourceFrame == 480);
    assert(fifth.pcm[0] == 6);

    candidates.push_back(sources[8].info);
    capture.select_sources(candidates);
    assert(capture.pool.capacityMisses == 1);
    assert(capture.pool.slots[0].key.base == sources[0].info.base);
    const uint64_t oldLease = capture.pool.slots[0].lease;
    capture.retire(0, oldLease);
    candidates.erase(candidates.begin());
    capture.select_sources(candidates);
    assert(capture.pool.slots[0].key.base == sources[8].info.base);
    assert(capture.pool.slots[0].lease == oldLease + 1);
    poll(0);
    sources[8].append(9);
    poll(0);
    auto& replacement = capture.transports[0].ring->blocks[1];
    assert(replacement.ready == 1 && replacement.descriptor.generation == 2);
    assert(replacement.pcm[0] == 9);
    // An advancing silent stream remains registered.
    sources[1].append(0);
    poll(1);
    assert(capture.transports[1].ring->blocks[1].pcm[0] == 0);
    assert(capture.pool.slots[1].active);

    // A stalled consumer only loses its own new data. The other source still
    // publishes in its own ring, with no shared cursor or ring index.
    for (uint32_t i = 0; i < PCM_SLOTS; ++i) {
        sources[8].append(9);
        poll(0);
    }
    const auto dropsBefore = capture.dropped.load();
    sources[8].append(9);
    poll(0);
    assert(capture.dropped == dropsBefore + 1);
    sources[1].append(2);
    poll(1);
    assert(capture.transports[1].ring->blocks[2].ready == 1);
    assert(capture.transports[1].ring->blocks[2].pcm[0] == 2);

    // A verified queue format replacement retires the old binding immediately.
    const auto previousLease = capture.pool.slots[1].lease;
    sources[1].configure_format(48000, 2, 12, WAVE_FORMAT_EXTENSIBLE);
    auto changed = sources[1].info;
    auto found = std::find_if(candidates.begin(), candidates.end(), [&](const auto& q) { return q.base == changed.base; });
    assert(found != candidates.end());
    *found = changed;
    capture.select_sources(candidates);
    assert(capture.pool.slots[1].lease == previousLease + 1);
    assert(capture.pool.slots[1].key.mask == 12);

    // An APPX replay can reuse its queue address, mapping and control block.
    auto& reused = sources[1];
    reused.configure_format(48000, 2, 3, WAVE_FORMAT_IEEE_FLOAT, 32, WAVE_FORMAT_IEEE_FLOAT, 0, 0, {1, 2});
    changed = reused.info;
    *found = changed;
    capture.select_sources(candidates);
    const auto firstStreamLease = capture.pool.slots[1].lease;
    poll(1);
    reused.append(3);
    poll(1);
    const auto packetsBeforeReplay = capture.transports[1].packets.load();
    reused.configure_format(48000, 2, 3, WAVE_FORMAT_IEEE_FLOAT, 32, WAVE_FORMAT_IEEE_FLOAT, 0, 0, {3, 4});
    changed = reused.info;
    reused.append(4);
    poll(1);
    assert(capture.transports[1].packets == packetsBeforeReplay);
    assert(!capture.pool.slots[1].active);
    *found = changed;
    capture.select_sources(candidates);
    assert(capture.pool.slots[1].lease == firstStreamLease + 1);
    poll(1);
    reused.append(5);
    poll(1);
    assert(capture.transports[1].packets == packetsBeforeReplay + 1);

    // The verified 8-channel APPX producer can commit more than 64 KiB at once.
    std::vector<float> largeRing(0x4b000 / sizeof(float), 6);
    reused.configure_format(48000, 8, 0x63f, WAVE_FORMAT_EXTENSIBLE, 32, WAVE_FORMAT_IEEE_FLOAT,
                            0x4b000, reinterpret_cast<uintptr_t>(largeRing.data()), {5, 6});
    changed = reused.info;
    reused.control[2] = 0;
    *found = changed;
    capture.select_sources(candidates);
    poll(1);
    const auto framesBeforeBurst = capture.transports[1].frames.load();
    const auto firstBlock = cursors[1].index;
    reused.control[2] = 168960;
    for (unsigned i = 0; i < 3; ++i) poll(1);
    assert(capture.transports[1].frames == framesBeforeBurst + 5280);
    auto& blocks = capture.transports[1].ring->blocks;
    assert(blocks[firstBlock % PCM_SLOTS].descriptor.frames == 2048);
    assert(blocks[(firstBlock + 2) % PCM_SLOTS].descriptor.frames == 1184);
    assert(blocks[(firstBlock + 2) % PCM_SLOTS].pcm[0] == 6);

    // Verify QueueProbe::inspect() accepts mono IEEE float, 44.1/48/96 kHz, 1..16ch, and rejects invalid headers.
    {
        auto probeQueueOwner = std::make_unique<OwnedQueue>(capture.inputVtable);
        auto& probeQueue = *probeQueueOwner;
        const std::set<DWORD> allowed{GetCurrentProcessId()};
        QueueInfo inspected{};

        probeQueue.write_object_and_stat(44100, 1, 0, WAVE_FORMAT_IEEE_FLOAT);
        assert(capture.inspect(probeQueue.info.base, inspected, allowed));
        assert(inspected.mask == 0x4u && inspected.sampleRate == 44100u && inspected.channels == 1u &&
               inspected.formatTag == WAVE_FORMAT_IEEE_FLOAT);

        probeQueue.write_object_and_stat(96000, 12, 0x2d63fu, WAVE_FORMAT_EXTENSIBLE);
        assert(capture.inspect(probeQueue.info.base, inspected, allowed));
        assert(inspected.mask == 0x2d63fu && inspected.sampleRate == 96000u && inspected.channels == 12u);

        probeQueue.write_object_and_stat(48000, 16, 0x3f6ffu, WAVE_FORMAT_EXTENSIBLE);
        assert(capture.inspect(probeQueue.info.base, inspected, allowed));
        assert(inspected.mask == 0x3f6ffu && inspected.sampleRate == 48000u && inspected.channels == 16u);

        const uint64_t rejBefore = capture.formatRejected.load();
        probeQueue.write_object_and_stat(48000, 2, 3, WAVE_FORMAT_IEEE_FLOAT, 16, WAVE_FORMAT_IEEE_FLOAT);
        assert(!capture.inspect(probeQueue.info.base, inspected, allowed));
        probeQueue.write_object_and_stat(48000, 2, 3, WAVE_FORMAT_PCM, 32, WAVE_FORMAT_PCM);
        assert(!capture.inspect(probeQueue.info.base, inspected, allowed));
        probeQueue.write_object_and_stat(22050, 2, 3, WAVE_FORMAT_IEEE_FLOAT);
        assert(!capture.inspect(probeQueue.info.base, inspected, allowed));
        probeQueue.write_object_and_stat(48000, 2, 0x7u, WAVE_FORMAT_EXTENSIBLE);
        assert(!capture.inspect(probeQueue.info.base, inspected, allowed));
        probeQueue.write_object_and_stat(48000, 1, 0x40000u, WAVE_FORMAT_EXTENSIBLE);
        assert(!capture.inspect(probeQueue.info.base, inspected, allowed));
        assert(capture.formatRejected.load() == rejBefore + 5);
    }

    // Mid-stream format switch at fixed q.base for both non-APPX (streamId == 0) and APPX queues:
    // 44.1 kHz stereo -> 48 kHz 5.1 -> 44.1 kHz mono.
    for (bool isAppx : {false, true}) {
        const PcmStreamId sid = isAppx ? PcmStreamId{0xabc, 0xdef} : PcmStreamId{};
        const std::set<DWORD> allowed{GetCurrentProcessId()};
        auto& q = sources[1];
        q.control = {};
        q.configure_format(44100, 2, 0x3u, WAVE_FORMAT_IEEE_FLOAT, 32, WAVE_FORMAT_IEEE_FLOAT, 0, 0, sid);
        QueueInfo inspected{};
        assert(capture.inspect(q.info.base, inspected, allowed, isAppx));
        *found = inspected;
        capture.select_sources(candidates);
        assert(capture.pool.slots[1].active);
        const uint64_t lease1 = capture.pool.slots[1].lease;
        poll(1);
        q.append(0.25f, 441);
        poll(1);
        const uint32_t idx1 = (cursors[1].index - 1) % PCM_SLOTS;
        assert(capture.transports[1].ring->blocks[idx1].descriptor.sampleRate == 44100u);
        assert(capture.transports[1].ring->blocks[idx1].descriptor.channels == 2u);
        assert(capture.transports[1].ring->blocks[idx1].descriptor.channelMask == 0x3u);
        InterlockedExchange(&capture.transports[1].ring->blocks[idx1].ready, 0);

        // Switch 1 (active): switch in-place to 48 kHz 5.1 at the exact same q.base address
        // and advance the cursor. Post-copy/alignment validation must retire immediately without publishing.
        const uint64_t packetsBeforeSwitch1 = capture.transports[1].packets.load();
        q.write_object_and_stat(48000, 6, 0x3fu, WAVE_FORMAT_EXTENSIBLE, 32, WAVE_FORMAT_IEEE_FLOAT, 0, 0, sid);
        assert(!capture.same_queue(capture.queues[1]));
        q.control[2] += 480 * 24;
        poll(1);
        assert(!capture.pool.slots[1].active);
        assert(capture.transports[1].packets.load() == packetsBeforeSwitch1);

        assert(capture.inspect(q.info.base, inspected, allowed, isAppx));
        assert(inspected.sampleRate == 48000u && inspected.channels == 6u && inspected.mask == 0x3fu);
        q.info = inspected;
        *found = inspected;
        capture.select_sources(candidates);
        assert(capture.pool.slots[1].active && capture.pool.slots[1].lease == lease1 + 1);
        poll(1);
        q.control[2] = 0;
        poll(1);
        q.append(0.5f, 480);
        poll(1);
        const uint32_t idx2 = (cursors[1].index - 1) % PCM_SLOTS;
        assert(capture.transports[1].ring->blocks[idx2].descriptor.sampleRate == 48000u);
        assert(capture.transports[1].ring->blocks[idx2].descriptor.channels == 6u);
        assert(capture.transports[1].ring->blocks[idx2].descriptor.channelMask == 0x3fu);
        InterlockedExchange(&capture.transports[1].ring->blocks[idx2].ready, 0);

        // Switch 2 (50 ms idle): switch in-place back to 44.1 kHz mono without advancing cursor.
        // An immediate idle poll reads only the cursor (<= 1 call); once 50 ms elapses, revalidation retires it.
        const uint64_t lease2 = capture.pool.slots[1].lease;
        const uint64_t packetsBeforeSwitch2 = capture.transports[1].packets.load();
        q.write_object_and_stat(44100, 1, 0, WAVE_FORMAT_IEEE_FLOAT, 32, WAVE_FORMAT_IEEE_FLOAT, 0, 0, sid);
        assert(!capture.same_queue(capture.queues[1]));
        cursors[1].lastValidatedNs = pcm_qpc_ns();
        const uint64_t readsBeforeIdleSwitch = capture.readCalls.load();
        poll(1);
        assert(capture.readCalls.load() - readsBeforeIdleSwitch <= 1);
        assert(capture.transports[1].packets.load() == packetsBeforeSwitch2);
        cursors[1].lastValidatedNs = cursors[1].lastValidatedNs >= PcmCapture::idleRevalidateNs
            ? cursors[1].lastValidatedNs - PcmCapture::idleRevalidateNs : 0;
        poll(1);
        assert(!capture.pool.slots[1].active);
        assert(capture.transports[1].packets.load() == packetsBeforeSwitch2);

        assert(capture.inspect(q.info.base, inspected, allowed, isAppx));
        assert(inspected.sampleRate == 44100u && inspected.channels == 1u && inspected.mask == 0x4u);
        q.info = inspected;
        *found = inspected;
        capture.select_sources(candidates);
        assert(capture.pool.slots[1].active && capture.pool.slots[1].lease == lease2 + 1);
    }

    // Active same-size format switch on a non-APPX queue:
    // within activeRevalidateNs, steady-state packets skip same_queue (<= 3 readCalls);
    // once activeRevalidateNs elapses, the next active packet validates and retires without publishing.
    {
        const std::set<DWORD> allowed{GetCurrentProcessId()};
        auto& q = sources[1];
        q.control = {};
        q.configure_format(48000, 2, 0x3u, WAVE_FORMAT_EXTENSIBLE);
        QueueInfo inspected{};
        assert(capture.inspect(q.info.base, inspected, allowed, false));
        *found = inspected;
        capture.select_sources(candidates);
        assert(capture.pool.slots[1].active);
        poll(1);
        q.append(0.25f, 480);
        poll(1);
        const uint32_t prevIdx = (cursors[1].index - 1) % PCM_SLOTS;
        assert(capture.transports[1].ring->blocks[prevIdx].descriptor.channelMask == 0x3u);
        InterlockedExchange(&capture.transports[1].ring->blocks[prevIdx].ready, 0);

        // Mutate channel mask in-place with identical sample rate, channel count, and byte delta.
        q.write_object_and_stat(48000, 2, 0xcu, WAVE_FORMAT_EXTENSIBLE);
        assert(!capture.same_queue(capture.queues[1]));
        cursors[1].lastValidatedNs = pcm_qpc_ns();
        q.append(0.35f, 480);
        const uint64_t readsBeforeSameSize = capture.readCalls.load();
        poll(1);
        assert(capture.readCalls.load() - readsBeforeSameSize <= 3);
        assert(capture.pool.slots[1].active);
        const uint32_t midIdx = (cursors[1].index - 1) % PCM_SLOTS;
        InterlockedExchange(&capture.transports[1].ring->blocks[midIdx].ready, 0);

        const uint64_t packetsBeforeCadenceRetire = capture.transports[1].packets.load();
        cursors[1].lastValidatedNs = cursors[1].lastValidatedNs >= PcmCapture::activeRevalidateNs
            ? cursors[1].lastValidatedNs - PcmCapture::activeRevalidateNs : 0;
        q.append(0.45f, 480);
        poll(1);
        assert(!capture.pool.slots[1].active);
        assert(capture.transports[1].packets.load() == packetsBeforeCadenceRetire);
        assert(capture.transports[1].ring->blocks[cursors[1].index % PCM_SLOTS].ready == 0);

        assert(capture.inspect(q.info.base, inspected, allowed, false));
        assert(inspected.sampleRate == 48000u && inspected.channels == 2u && inspected.mask == 0xcu);
        q.info = inspected;
        *found = inspected;
        capture.select_sources(candidates);
        assert(capture.pool.slots[1].active);
    }

    char stats[8192]{};
    capture.stats(stats, sizeof(stats));
    assert(strstr(stats, "\"capacityMisses\":1"));
    assert(strstr(stats, "\"slot\":7"));

    // Verify reader retirement signals discovery wake event and wakeFlags and bumps rosterVersion.
    capture.wakeFlags.store(PCM_WAKE_NONE);
    ResetEvent(capture.wake);
    const auto wakeLease = capture.pool.slots[0].lease;
    const uint64_t rosterBeforeRetire = capture.rosterVersion.load();
    capture.retire(0, wakeLease);
    assert(capture.rosterVersion.load() == rosterBeforeRetire + 1);
    assert((capture.wakeFlags.load() & PCM_WAKE_SLOT_RETIRED) != 0);
    assert(WaitForSingleObject(capture.wake, 0) == WAIT_OBJECT_0);

    // Verify lightweight sync_and_expire expires idle slots after PCM_SOURCE_IDLE_NS
    // and only bumps rosterVersion when slots actually expire.
    const uint64_t expireBase = pcm_qpc_ns();
    {
        std::lock_guard guard(capture.lock);
        for (uint32_t i = 0; i < PCM_SOURCE_LIMIT; ++i) {
            if (capture.pool.slots[i].active) {
                capture.pool.slots[i].lastProgress = expireBase;
                capture.transports[i].lastProgress.store(expireBase);
            }
        }
    }
    const uint64_t rosterBeforeHealthy = capture.rosterVersion.load();
    const auto stillHealthy = capture.sync_and_expire(expireBase + PCM_SOURCE_IDLE_NS - 1);
    assert(stillHealthy.activeSlots > 0 && stillHealthy.expiredCount == 0);
    assert(capture.rosterVersion.load() == rosterBeforeHealthy);
    const auto expiredAll = capture.sync_and_expire(expireBase + PCM_SOURCE_IDLE_NS);
    assert(expiredAll.activeSlots == 0 && expiredAll.expiredCount == stillHealthy.activeSlots);
    assert(capture.rosterVersion.load() == rosterBeforeHealthy + 1);

    // Verify ReadProcessMemory syscall budgets on primed idle, primed non-APPX active
    // (non-wrapping and wrapping), and 1,000 simulated 8-lane idle ticks.
    {
        auto perfOwner = std::make_unique<PcmCapture>();
        auto& perf = *perfOwner;
        perf.multi = true;
        perf.process = GetCurrentProcess();
        perf.host = GetCurrentProcessId();
        perf.image = capture.image;
        perf.inputVtable = capture.inputVtable;
        perf.baseName = L"Local\\Merula-Perf-Test-" + std::to_wstring(GetCurrentProcessId()) + L"-" + std::to_wstring(pcm_qpc_ns());
        perf.baseEvent = perf.baseName + L"-event";

        std::deque<OwnedQueue> lanes;
        std::vector<QueueInfo> perfCandidates;
        for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
            lanes.emplace_back(perf.inputVtable);
            perfCandidates.push_back(lanes[lane].info);
        }
        perf.select_sources(perfCandidates);
        std::array<PcmCapture::ReaderState, PCM_SOURCE_LIMIT> perfCursors{};
        for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
            assert(nsp_pcm_capture_activate_source(&perf, lane) == 0);
            perf.capture_one(lane, perf.pool.slots[lane], perf.queues[lane], perfCursors[lane]);
            assert(perfCursors[lane].ready);
        }

        // Primed idle tick must issue at most 1 ReadProcessMemory call.
        perfCursors[0].lastValidatedNs = pcm_qpc_ns();
        const uint64_t idleBefore = perf.readCalls.load();
        perf.capture_one(0, perf.pool.slots[0], perf.queues[0], perfCursors[0]);
        assert(perf.readCalls.load() - idleBefore <= 1);

        // Primed non-APPX active tick (non-wrapping) must issue at most 3 calls.
        lanes[0].append(0.75f, 480);
        const uint64_t activeBefore = perf.readCalls.load();
        perf.capture_one(0, perf.pool.slots[0], perf.queues[0], perfCursors[0]);
        const uint64_t activeCalls = perf.readCalls.load() - activeBefore;
        assert(activeCalls <= 3);
        assert(perf.transports[0].packets.load() == 1);
        for (uint32_t i = 0; i < 960; ++i) assert(perf.transports[0].ring->blocks[0].pcm[i] == 0.75f);
        InterlockedExchange(&perf.transports[0].ring->blocks[0].ready, 0);

        // Primed non-APPX active tick (wrapping around ring end) must issue at most 4 calls.
        const uint64_t nearEnd = lanes[0].info.capacity - 480 * lanes[0].info.align + 16;
        lanes[0].control[2] = nearEnd;
        perfCursors[0].local = nearEnd;
        lanes[0].append(0.5f, 480);
        const uint64_t wrapBefore = perf.readCalls.load();
        perf.capture_one(0, perf.pool.slots[0], perf.queues[0], perfCursors[0]);
        const uint64_t wrapCalls = perf.readCalls.load() - wrapBefore;
        assert(wrapCalls <= 4);
        assert(perf.transports[0].packets.load() == 2);
        for (uint32_t i = 0; i < 960; ++i) assert(perf.transports[0].ring->blocks[1].pcm[i] == 0.5f);
        InterlockedExchange(&perf.transports[0].ring->blocks[1].ready, 0);

        // 1,000 simulated 8-lane idle ticks (1 ms cadence): ~8,480 readCalls and 0 steady-state roster locks.
        const uint64_t seenVersion = perf.rosterVersion.load(std::memory_order_acquire);
        uint64_t steadyLocks = 0;
        const uint64_t simBefore = perf.readCalls.load();
        for (uint32_t tick = 0; tick < 1000; ++tick) {
            if (perf.rosterVersion.load(std::memory_order_acquire) != seenVersion) ++steadyLocks;
            for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
                if (perfCursors[lane].lastValidatedNs >= 1000000ULL)
                    perfCursors[lane].lastValidatedNs -= 1000000ULL;
                perf.capture_one(lane, perf.pool.slots[lane], perf.queues[lane], perfCursors[lane]);
            }
        }
        const uint64_t simReads = perf.readCalls.load() - simBefore;
        assert(steadyLocks == 0);
        assert(simReads >= 8000 && simReads <= 9000);
        printf("PCM 1000x8 idle simulation: readCalls=%llu, steadyRosterLocks=%llu (activeCalls=%llu, wrapCalls=%llu)\n",
               static_cast<unsigned long long>(simReads),
               static_cast<unsigned long long>(steadyLocks),
               static_cast<unsigned long long>(activeCalls),
               static_cast<unsigned long long>(wrapCalls));

        // 1,000 simulated 8-lane active ticks (1 ms poll, 10 ms packet period = 800 active packets):
        // steady-state active packets issue 3 readCalls + periodic 50 ms revalidation (~2,880 active packet reads).
        for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
            lanes[lane].control[2] = 0;
            perfCursors[lane].local = 0;
            perfCursors[lane].lastPacketBytes = 0;
            perfCursors[lane].lastValidatedNs = pcm_qpc_ns();
        }
        const uint64_t activePacketsBefore = perf.packets.load();
        const uint64_t activeSimStartReads = perf.readCalls.load();
        uint64_t activePacketReads = 0;
        uint64_t activeSteadyLocks = 0;
        for (uint32_t tick = 0; tick < 1000; ++tick) {
            if (perf.rosterVersion.load(std::memory_order_acquire) != seenVersion) ++activeSteadyLocks;
            const bool emitPacket = ((tick + 1) % 10 == 0);
            for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
                if (perfCursors[lane].lastValidatedNs >= 1000000ULL)
                    perfCursors[lane].lastValidatedNs -= 1000000ULL;
                if (emitPacket) {
                    lanes[lane].append(static_cast<float>(lane + 1) * 0.1f, 480);
                    const uint64_t r0 = perf.readCalls.load();
                    perf.capture_one(lane, perf.pool.slots[lane], perf.queues[lane], perfCursors[lane]);
                    activePacketReads += perf.readCalls.load() - r0;
                    const uint32_t publishedIdx = (perfCursors[lane].index - 1) % PCM_SLOTS;
                    auto& published = perf.transports[lane].ring->blocks[publishedIdx];
                    assert(published.ready == 1 && published.descriptor.frames == 480);
                    InterlockedExchange(&published.ready, 0);
                } else {
                    perf.capture_one(lane, perf.pool.slots[lane], perf.queues[lane], perfCursors[lane]);
                }
            }
        }
        const uint64_t activeSimTotalReads = perf.readCalls.load() - activeSimStartReads;
        const uint64_t activeSimPackets = perf.packets.load() - activePacketsBefore;
        assert(activeSteadyLocks == 0);
        assert(activeSimPackets == 800);
        assert(activePacketReads >= 2400 && activePacketReads <= 3200);
        printf("PCM 1000x8 active simulation (10 ms period): packets=%llu, activePacketReadCalls=%llu, totalReadCalls=%llu, steadyRosterLocks=%llu\n",
               static_cast<unsigned long long>(activeSimPackets),
               static_cast<unsigned long long>(activePacketReads),
               static_cast<unsigned long long>(activeSimTotalReads),
               static_cast<unsigned long long>(activeSteadyLocks));

        // Before-and-after adaptive cadence benchmark: 8 active lanes committing every 10 ms over 2,000 ms.
        // Confirms >= 70% reduction in QueueProbe::readCalls with zero increase in dropped packets
        // and no regression in copiedBeforeWindowsConsumedFrames.
        {
            constexpr uint32_t benchTicks = 2000;
            constexpr uint64_t tickStepNs = 1000000ULL;
            auto resetBench = [&](uint64_t startNs) {
                for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
                    lanes[lane].control = {};
                    perfCursors[lane].local = 0;
                    perfCursors[lane].lastPacketBytes = 0;
                    perfCursors[lane].lastValidatedNs = startNs;
                    perfCursors[lane].ready = true;
                    perfCursors[lane].lease = perf.pool.slots[lane].lease;
                }
            };

            const uint64_t baseStartNs = pcm_qpc_ns();
            resetBench(baseStartNs);
            const uint64_t baseReads0 = perf.readCalls.load();
            const uint64_t basePackets0 = perf.packets.load();
            const uint64_t baseDropped0 = perf.dropped.load();
            const uint64_t baseEarly0 = perf.early.load();
            for (uint32_t tick = 0; tick < benchTicks; ++tick) {
                const uint64_t tickNow = baseStartNs + static_cast<uint64_t>(tick + 1) * tickStepNs;
                const bool emitPacket = ((tick + 1) % 10 == 0);
                for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
                    if (emitPacket) lanes[lane].append(static_cast<float>(lane + 1) * 0.1f, 480);
                    const auto outcome = perf.capture_one(lane, perf.pool.slots[lane], perf.queues[lane], perfCursors[lane], tickNow);
                    if (outcome.committed) {
                        const uint32_t publishedIdx = (perfCursors[lane].index - 1) % PCM_SLOTS;
                        auto& published = perf.transports[lane].ring->blocks[publishedIdx];
                        assert(published.ready == 1 && published.descriptor.frames == 480);
                        InterlockedExchange(&published.ready, 0);
                    }
                }
            }
            const uint64_t baselineReads = perf.readCalls.load() - baseReads0;
            const uint64_t baselinePackets = perf.packets.load() - basePackets0;
            const uint64_t baselineDropped = perf.dropped.load() - baseDropped0;
            const uint64_t baselineEarly = perf.early.load() - baseEarly0;

            const uint64_t cadenceStartNs = baseStartNs + static_cast<uint64_t>(benchTicks + 10) * tickStepNs;
            resetBench(cadenceStartNs);
            PcmCaptureCadence benchCadence;
            for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane)
                benchCadence.on_reset(lane, cadenceStartNs, cadenceStartNs);
            const uint64_t cadenceReads0 = perf.readCalls.load();
            const uint64_t cadencePackets0 = perf.packets.load();
            const uint64_t cadenceDropped0 = perf.dropped.load();
            const uint64_t cadenceEarly0 = perf.early.load();
            for (uint32_t tick = 0; tick < benchTicks; ++tick) {
                const uint64_t tickNow = cadenceStartNs + static_cast<uint64_t>(tick + 1) * tickStepNs;
                const bool emitPacket = ((tick + 1) % 10 == 0);
                for (uint32_t lane = 0; lane < PCM_SOURCE_LIMIT; ++lane) {
                    if (emitPacket) lanes[lane].append(static_cast<float>(lane + 1) * 0.1f, 480);
                    if (!benchCadence.should_poll(lane, tickNow)) continue;
                    const auto outcome = perf.capture_one(lane, perf.pool.slots[lane], perf.queues[lane], perfCursors[lane], tickNow);
                    if (outcome.committed) {
                        benchCadence.on_commit(lane, outcome.observedNs, perfCursors[lane].lastValidatedNs, outcome.burstDraining);
                        const uint32_t publishedIdx = (perfCursors[lane].index - 1) % PCM_SLOTS;
                        auto& published = perf.transports[lane].ring->blocks[publishedIdx];
                        assert(published.ready == 1 && published.descriptor.frames == 480);
                        InterlockedExchange(&published.ready, 0);
                    } else if (outcome.reset) {
                        benchCadence.on_reset(lane, tickNow, perfCursors[lane].lastValidatedNs);
                    } else if (outcome.polled) {
                        benchCadence.on_empty_poll(lane, tickNow, perfCursors[lane].lastValidatedNs);
                    }
                }
            }
            const uint64_t cadenceReads = perf.readCalls.load() - cadenceReads0;
            const uint64_t cadencePackets = perf.packets.load() - cadencePackets0;
            const uint64_t cadenceDropped = perf.dropped.load() - cadenceDropped0;
            const uint64_t cadenceEarly = perf.early.load() - cadenceEarly0;
            const double reductionPct = (1.0 - static_cast<double>(cadenceReads) / static_cast<double>(baselineReads)) * 100.0;

            assert(baselinePackets == 1600 && cadencePackets == baselinePackets);
            assert(baselineDropped == 0 && cadenceDropped == 0);
            assert(cadenceEarly == baselineEarly);
            assert(reductionPct >= 70.0);
            printf("PCM 8-lane 10 ms adaptive cadence benchmark (2000 ms):\n");
            printf("  Before (1 kHz):    readCalls=%llu, packets=%llu, dropped=%llu\n",
                   static_cast<unsigned long long>(baselineReads),
                   static_cast<unsigned long long>(baselinePackets),
                   static_cast<unsigned long long>(baselineDropped));
            printf("  After (adaptive):  readCalls=%llu, packets=%llu, dropped=%llu, reduction=%.2f%%\n",
                   static_cast<unsigned long long>(cadenceReads),
                   static_cast<unsigned long long>(cadencePackets),
                   static_cast<unsigned long long>(cadenceDropped),
                   reductionPct);
        }
    }

    // Verify pcm_qpc_frequency() caches QueryPerformanceFrequency and pcm_qpc_ns() is monotonic.
    {
        LARGE_INTEGER osFreq{};
        assert(QueryPerformanceFrequency(&osFreq) && osFreq.QuadPart > 0);
        const uint64_t f1 = pcm_qpc_frequency();
        const uint64_t f2 = pcm_qpc_frequency();
        assert(f1 == static_cast<uint64_t>(osFreq.QuadPart) && f1 == f2);
        uint64_t prev = pcm_qpc_ns();
        for (int i = 0; i < 64; ++i) {
            const uint64_t cur = pcm_qpc_ns();
            assert(cur >= prev);
            prev = cur;
        }
    }

    // Verify idle PcmCapture::capture() performs zero timer wakeups and zero polls over > 100 ms,
    // updates state accurately, and wakes promptly when a lane is bound and activated.
    {
        auto idleOwner = std::make_unique<PcmCapture>();
        auto& idleCap = *idleOwner;
        idleCap.multi = true;
        idleCap.process = GetCurrentProcess();
        idleCap.host = GetCurrentProcessId();
        idleCap.image = capture.image;
        idleCap.inputVtable = capture.inputVtable;
        idleCap.baseName = L"Local\\Merula-Idle-Test-" + std::to_wstring(GetCurrentProcessId()) + L"-" + std::to_wstring(pcm_qpc_ns());
        idleCap.baseEvent = idleCap.baseName + L"-event";
        assert(idleCap.prepare(0));

        idleCap.reader = std::thread([&] { idleCap.capture(); });
        Sleep(120);
        assert(idleCap.polls.load(std::memory_order_acquire) == 0);
        assert(idleCap.timerWakeups.load(std::memory_order_acquire) == 0);
        assert(idleCap.state.load(std::memory_order_acquire) == 0);

        auto idleQueueOwner = std::make_unique<OwnedQueue>(idleCap.inputVtable);
        auto& idleQueue = *idleQueueOwner;
        idleCap.select_sources({idleQueue.info});
        const uint64_t stateDeadline = pcm_qpc_ns() + 500000000ULL;
        while (pcm_qpc_ns() < stateDeadline && idleCap.state.load(std::memory_order_acquire) != 1) Sleep(2);
        assert(idleCap.state.load(std::memory_order_acquire) == 1);
        Sleep(40);
        assert(idleCap.polls.load(std::memory_order_acquire) == 0);
        assert(idleCap.timerWakeups.load(std::memory_order_acquire) == 0);

        assert(nsp_pcm_capture_activate_source(&idleCap, 0) == 0);
        const uint64_t wakeDeadline = pcm_qpc_ns() + 500000000ULL;
        while (pcm_qpc_ns() < wakeDeadline &&
               (idleCap.polls.load(std::memory_order_acquire) == 0 ||
                idleCap.transports[0].generation.load(std::memory_order_acquire) == 0)) {
            Sleep(2);
        }
        assert(idleCap.polls.load(std::memory_order_acquire) > 0);
        assert(idleCap.transports[0].generation.load(std::memory_order_acquire) >= 1);

        idleQueue.append(0.625f, 480);
        const uint64_t packetDeadline = pcm_qpc_ns() + 500000000ULL;
        while (pcm_qpc_ns() < packetDeadline && idleCap.transports[0].packets.load(std::memory_order_acquire) == 0) Sleep(2);
        assert(idleCap.transports[0].packets.load(std::memory_order_acquire) >= 1);
        assert(idleCap.transports[0].ring->blocks[0].descriptor.frames == 480);
        assert(idleCap.transports[0].ring->blocks[0].pcm[0] == 0.625f);
        InterlockedExchange(&idleCap.transports[0].ring->blocks[0].ready, 0);

        // Rebind lane 0 to a fresh queue/lease while capture() is running and confirm immediate re-priming and first commit.
        const uint32_t genBeforeRebind = idleCap.transports[0].generation.load(std::memory_order_acquire);
        const uint64_t packetsBeforeRebind = idleCap.transports[0].packets.load(std::memory_order_acquire);
        auto reboundQueueOwner = std::make_unique<OwnedQueue>(idleCap.inputVtable);
        auto& reboundQueue = *reboundQueueOwner;
        idleCap.retire(0, idleCap.pool.slots[0].lease);
        idleCap.select_sources({reboundQueue.info});
        const uint64_t rebindPrimeDeadline = pcm_qpc_ns() + 500000000ULL;
        while (pcm_qpc_ns() < rebindPrimeDeadline &&
               idleCap.transports[0].generation.load(std::memory_order_acquire) <= genBeforeRebind) {
            Sleep(2);
        }
        assert(idleCap.transports[0].generation.load(std::memory_order_acquire) > genBeforeRebind);
        reboundQueue.append(0.375f, 480);
        const uint64_t rebindPacketDeadline = pcm_qpc_ns() + 500000000ULL;
        while (pcm_qpc_ns() < rebindPacketDeadline &&
               idleCap.transports[0].packets.load(std::memory_order_acquire) <= packetsBeforeRebind) {
            Sleep(2);
        }
        assert(idleCap.transports[0].packets.load(std::memory_order_acquire) > packetsBeforeRebind);
        assert(idleCap.transports[0].ring->blocks[1].descriptor.frames == 480);
        assert(idleCap.transports[0].ring->blocks[1].pcm[0] == 0.375f);

        SetEvent(idleCap.stop);
        idleCap.reader.join();
        assert(idleCap.state.load(std::memory_order_acquire) == 3);

        // Single-source mode: candidates > 1 wakes readerWake to update state to 2 while staying idle.
        auto singleOwner = std::make_unique<PcmCapture>();
        auto& singleCap = *singleOwner;
        singleCap.multi = false;
        singleCap.activatedMask = 1;
        singleCap.reader = std::thread([&] { singleCap.capture(); });
        Sleep(40);
        assert(singleCap.state.load(std::memory_order_acquire) == 0);
        assert(singleCap.polls.load(std::memory_order_acquire) == 0);
        assert(singleCap.timerWakeups.load(std::memory_order_acquire) == 0);
        singleCap.candidates.store(2, std::memory_order_release);
        singleCap.wake_reader();
        const uint64_t candDeadline = pcm_qpc_ns() + 500000000ULL;
        while (pcm_qpc_ns() < candDeadline && singleCap.state.load(std::memory_order_acquire) != 2) Sleep(2);
        assert(singleCap.state.load(std::memory_order_acquire) == 2);
        assert(singleCap.polls.load(std::memory_order_acquire) == 0);
        assert(singleCap.timerWakeups.load(std::memory_order_acquire) == 0);
        SetEvent(singleCap.stop);
        singleCap.reader.join();
        assert(singleCap.state.load(std::memory_order_acquire) == 3);
    }

    // Verify lock-free BrowserIdentityReader fast path, 4-slot ring lookup, and ReaderState caching.
    {
        auto readerOwner = std::make_unique<BrowserIdentityReader>();
        auto& reader = *readerOwner;
        // Unstarted reader returns empty immediately.
        assert(!reader.active());
        const auto emptyTag = reader.lookup(1, 2, 3, 4, 5);
        assert(emptyTag.tabId == 0 && emptyTag.browserPid == 0);

        reader.started.store(true, std::memory_order_release);
        const uint64_t now = pcm_qpc_ns();
        BrowserIdentityRecord rec{};
        rec.hostPid = 100;
        rec.sourcePid = 200;
        rec.queue = 0x1000;
        rec.mapping = 0x2000;
        rec.control = 0x3000;
        rec.validatedQpcNs = now;
        rec.tag = {0x11, 0x22, 300, 42, 7, 1};
        reader.publish_snapshot(&rec, 1);

        uint64_t validated = 0, snapGen = 0;
        auto foundTag = reader.lookup_at(100, 200, 0x1000, 0x2000, 0x3000, now + 1000, validated, snapGen);
        assert(foundTag.tabId == 42 && foundTag.browserPid == 300 && validated == now && snapGen == 1);

        // Expired record returns empty.
        auto expiredTag = reader.lookup_at(100, 200, 0x1000, 0x2000, 0x3000, now + reader.leaseNs + 1, validated, snapGen);
        assert(expiredTag.tabId == 0);

        // Ambiguous duplicate records return empty.
        BrowserIdentityRecord dup[2]{rec, rec};
        reader.publish_snapshot(dup, 2);
        auto ambigTag = reader.lookup_at(100, 200, 0x1000, 0x2000, 0x3000, now + 1000, validated, snapGen);
        assert(ambigTag.tabId == 0 && snapGen == 2);

        // Deterministic test: hold a reader lease across more than a full 4-slot wrap
        // and verify all correlated fields from the held generation remain intact while
        // newer publications advance cleanly without overwriting the held slot.
        {
            auto makeRecord = [&](uint32_t gen, uint64_t validatedNs) {
                BrowserIdentityRecord r{};
                r.hostPid = 100;
                r.sourcePid = 200;
                r.queue = 0x1000;
                r.mapping = 0x2000;
                r.control = 0x3000;
                r.validatedQpcNs = validatedNs;
                r.tag = {0x10000ULL + gen, 0x20000ULL + gen, 1000u + gen, 100u + gen, 10u + gen, gen};
                return r;
            };
            const uint64_t wrapBaseNow = pcm_qpc_ns();
            BrowserIdentityRecord heldRec = makeRecord(1, wrapBaseNow);
            assert(reader.publish_snapshot(&heldRec, 1));
            const uint64_t heldSnapGen = reader.snapshot_generation();

            auto heldLease = reader.acquire_snapshot();
            assert(static_cast<bool>(heldLease));
            assert(heldLease.snapshot->generation == heldSnapGen);

            // Publish 8 more snapshots (2 full wraps of kSnapshotSlots = 4) with distinct
            // correlated fields and varying record counts while heldLease stays active.
            for (uint32_t g = 2; g <= 9; ++g) {
                std::array<BrowserIdentityRecord, 3> batch{};
                batch[0] = makeRecord(g, wrapBaseNow + g * 100ULL);
                batch[1] = makeRecord(g + 1000u, wrapBaseNow + g * 100ULL);
                batch[1].sourcePid = 201;
                batch[2] = makeRecord(g + 2000u, wrapBaseNow + g * 100ULL);
                batch[2].sourcePid = 202;
                const uint32_t batchCount = (g % 3u) + 1u;
                assert(reader.publish_snapshot(batch.data(), batchCount));
            }

            // A fresh lookup must observe the latest generation (g == 9) with all fields correlated.
            uint64_t latestValidated = 0, latestSnapGen = 0;
            const auto latestTag = reader.lookup_at(100, 200, 0x1000, 0x2000, 0x3000,
                                                    wrapBaseNow + 1000, latestValidated, latestSnapGen);
            assert(latestSnapGen == heldSnapGen + 8);
            assert(latestValidated == wrapBaseNow + 900ULL);
            assert(latestTag.generation == 9u);
            assert(latestTag.tabId == 109u && latestTag.browserPid == 1009u && latestTag.windowId == 19u);
            assert(latestTag.sourceKeyHi == 0x10009ULL && latestTag.sourceKeyLo == 0x20009ULL);

            // The held reader's slot must still contain generation 1's untouched correlated fields.
            assert(heldLease.snapshot->generation == heldSnapGen);
            assert(heldLease.snapshot->count == 1u);
            const auto& kept = heldLease.snapshot->records[0];
            assert(kept.validatedQpcNs == wrapBaseNow);
            assert(kept.tag.generation == 1u);
            assert(kept.tag.tabId == 101u && kept.tag.browserPid == 1001u && kept.tag.windowId == 11u);
            assert(kept.tag.sourceKeyHi == 0x10001ULL && kept.tag.sourceKeyLo == 0x20001ULL);
            heldLease.reset();

            // Pinning all 4 slots simultaneously must cause publish_snapshot to return false
            // without corrupting any pinned slot; releasing one slot allows publishing again.
            std::array<BrowserIdentityReader::SnapshotLease, BrowserIdentityReader::kSnapshotSlots> pinned{};
            for (uint32_t i = 0; i < BrowserIdentityReader::kSnapshotSlots; ++i) {
                BrowserIdentityRecord pinRec = makeRecord(20u + i, wrapBaseNow + 2000ULL + i);
                assert(reader.publish_snapshot(&pinRec, 1));
                pinned[i] = reader.acquire_snapshot();
                assert(static_cast<bool>(pinned[i]));
            }
            BrowserIdentityRecord blockedRec = makeRecord(99u, wrapBaseNow + 3000ULL);
            assert(!reader.publish_snapshot(&blockedRec, 1));
            for (uint32_t i = 0; i < BrowserIdentityReader::kSnapshotSlots; ++i) {
                const uint32_t expectedGen = 20u + i;
                const auto& r = pinned[i].snapshot->records[0];
                assert(r.tag.generation == expectedGen && r.tag.tabId == 100u + expectedGen &&
                       r.tag.browserPid == 1000u + expectedGen && r.tag.windowId == 10u + expectedGen &&
                       r.tag.sourceKeyHi == 0x10000ULL + expectedGen && r.tag.sourceKeyLo == 0x20000ULL + expectedGen);
            }
            pinned[0].reset();
            assert(reader.publish_snapshot(&blockedRec, 1));
        }

        // Concurrent writer wrapping the 4-slot ring while readers verify correlated fields per generation.
        std::atomic<bool> done{false};
        std::thread writer([&] {
            for (uint32_t i = 1; i <= 2000; ++i) {
                BrowserIdentityRecord wrec{};
                wrec.hostPid = 100;
                wrec.sourcePid = 200;
                wrec.queue = 0x1000;
                wrec.mapping = 0x2000;
                wrec.control = 0x3000;
                wrec.validatedQpcNs = pcm_qpc_ns();
                wrec.tag = {0x10000ULL + i, 0x20000ULL + i, 1000u + i, 100u + i, 10u + i, i};
                reader.publish_snapshot(&wrec, 1);
            }
            done.store(true, std::memory_order_release);
        });
        while (!done.load(std::memory_order_acquire)) {
            auto t = reader.lookup(100, 200, 0x1000, 0x2000, 0x3000);
            if (t.tabId != 0) {
                const uint32_t g = t.generation;
                assert(g >= 1u && g <= 2000u);
                assert(t.tabId == 100u + g);
                assert(t.browserPid == 1000u + g);
                assert(t.windowId == 10u + g);
                assert(t.sourceKeyHi == 0x10000ULL + g);
                assert(t.sourceKeyLo == 0x20000ULL + g);
            }
        }
        writer.join();
    }

    // Verify ReaderState browser-identity caching inside capture_one.
    {
        auto taggedOwner = std::make_unique<PcmCapture>();
        auto& tagged = *taggedOwner;
        tagged.multi = false;
        tagged.process = GetCurrentProcess();
        tagged.host = GetCurrentProcessId();
        tagged.image = capture.image;
        tagged.inputVtable = capture.inputVtable;
        tagged.baseName = L"Local\\Merula-Tag-Test-" + std::to_wstring(GetCurrentProcessId()) + L"-" + std::to_wstring(pcm_qpc_ns());
        tagged.baseEvent = tagged.baseName + L"-event";
        assert(tagged.prepare(0));
        assert(nsp_pcm_capture_activate_source(&tagged, 0) == 0);

        auto qOwner = std::make_unique<OwnedQueue>(tagged.inputVtable);
        auto& q = *qOwner;
        tagged.select_sources({q.info});
        tagged.browserIdentity.started.store(true, std::memory_order_release);

        BrowserIdentityRecord rec{};
        rec.hostPid = tagged.host;
        rec.sourcePid = q.info.pid;
        rec.queue = q.info.base;
        rec.mapping = q.info.mapping;
        rec.control = q.info.control;
        rec.validatedQpcNs = pcm_qpc_ns();
        rec.tag = {0xaa, 0xbb, 777, 19, 3, 1};
        tagged.browserIdentity.publish_snapshot(&rec, 1);

        PcmCapture::ReaderState rs{};
        tagged.capture_one(0, tagged.pool.slots[0], tagged.queues[0], rs);
        assert(rs.ready && rs.tagCached && rs.tag.tabId == 19 && rs.tagSnapshotGen == 1 && rs.tagValidatedQpcNs == rec.validatedQpcNs);
        const uint32_t gen1 = rs.generation;

        // Second idle poll reuses cached tag without bumping generation and uses <= 1 readCall.
        rs.lastValidatedNs = pcm_qpc_ns();
        const uint64_t rBefore = tagged.readCalls.load();
        tagged.capture_one(0, tagged.pool.slots[0], tagged.queues[0], rs);
        assert(tagged.readCalls.load() - rBefore <= 1);
        assert(rs.generation == gen1 && rs.tag.tabId == 19);

        // Publishing a new snapshot with an updated tag generation refreshes ReaderState and bumps generation.
        rec.validatedQpcNs = pcm_qpc_ns();
        rec.tag.generation = 2;
        tagged.browserIdentity.publish_snapshot(&rec, 1);
        tagged.capture_one(0, tagged.pool.slots[0], tagged.queues[0], rs);
        assert(rs.generation == gen1 + 1 && rs.tag.generation == 2 && rs.tagSnapshotGen == 2);
    }

    // Verify BrowserIdentityReader::run() metadata gating (including same-tick same-size atomic
    // replacement), parse-failure retry, future-timestamp record rejection, snapshot deduplication,
    // in-memory lease expiry pruning, file deletion handling, and pinned-slot retry.
    {
        wchar_t tempDir[MAX_PATH]{};
        const DWORD dirLen = GetTempPathW(MAX_PATH, tempDir);
        assert(dirLen > 0 && dirLen < MAX_PATH);
        const std::wstring identityPath = std::wstring(tempDir) + L"merula-identity-poll-test-" +
            std::to_wstring(GetCurrentProcessId()) + L"-" + std::to_wstring(pcm_qpc_ns()) + L".bin";
        DeleteFileW(identityPath.c_str());

        uint64_t writeSeq = 0;
        auto writeAtomicBytes = [&](const BYTE* bytes, size_t len) {
            const std::wstring tmpPath = identityPath + L".tmp-" + std::to_wstring(++writeSeq);
            HANDLE f = CreateFileW(tmpPath.c_str(), GENERIC_WRITE, FILE_SHARE_READ, nullptr,
                                   CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
            assert(f != INVALID_HANDLE_VALUE);
            DWORD written = 0;
            assert(len == 0 || (WriteFile(f, bytes, static_cast<DWORD>(len), &written, nullptr) &&
                   written == len));
            CloseHandle(f);
            bool moved = false;
            for (int attempt = 0; attempt < 20; ++attempt) {
                if (MoveFileExW(tmpPath.c_str(), identityPath.c_str(), MOVEFILE_REPLACE_EXISTING)) {
                    moved = true;
                    break;
                }
                Sleep(1);
            }
            if (!moved) DeleteFileW(tmpPath.c_str());
            assert(moved);
        };

        auto writeIdentityFile = [&](const BrowserIdentityRecord* records, uint32_t count, uint64_t publishedQpcNs) {
            std::vector<BYTE> buf(sizeof(BrowserIdentityHeader) + count * sizeof(BrowserIdentityRecord), 0);
            BrowserIdentityHeader hdr{};
            hdr.magic = BROWSER_IDENTITY_MAGIC;
            hdr.version = BROWSER_IDENTITY_VERSION;
            hdr.count = count;
            hdr.recordSize = sizeof(BrowserIdentityRecord);
            hdr.publishedQpcNs = publishedQpcNs;
            memcpy(buf.data(), &hdr, sizeof(hdr));
            if (count > 0 && records)
                memcpy(buf.data() + sizeof(hdr), records, count * sizeof(BrowserIdentityRecord));
            writeAtomicBytes(buf.data(), buf.size());
        };

        auto waitUntil = [](auto predicate, uint32_t timeoutMs = 2500) -> bool {
            const uint64_t deadline = pcm_qpc_ns() + static_cast<uint64_t>(timeoutMs) * 1000000ULL;
            while (pcm_qpc_ns() < deadline) {
                if (predicate()) return true;
                Sleep(10);
            }
            return predicate();
        };

        const uint64_t selfBirth = BrowserIdentityReader::birth(GetCurrentProcess());
        assert(selfBirth != 0);
        auto makeLiveRecord = [&](uint32_t gen, uint64_t validatedNs) {
            BrowserIdentityRecord r{};
            r.hostPid = GetCurrentProcessId();
            r.sourcePid = GetCurrentProcessId();
            r.sourceStarted = selfBirth;
            r.queue = 0x1000;
            r.mapping = 0x2000;
            r.control = 0x3000;
            r.validatedQpcNs = validatedNs;
            r.tag = {0x1111ULL + gen, 0x2222ULL + gen, 500u + gen, 77u, 9u, gen};
            return r;
        };

        {
            auto pollReaderOwner = std::make_unique<BrowserIdentityReader>();
            auto& pollReader = *pollReaderOwner;
            assert(pollReader.start(identityPath.c_str(), 500));

            // 1. Missing file keeps snapshot_generation() stable at 0 across multiple 50 ms ticks.
            Sleep(160);
            assert(pollReader.snapshot_generation() == 0);
            assert(pollReader.updates.load() == 0);

            // 2. Writing a valid file publishes once; static file keeps snapshot_generation() and updates stable.
            const uint64_t t1 = pcm_qpc_ns();
            BrowserIdentityRecord rec1 = makeLiveRecord(1, t1);
            writeIdentityFile(&rec1, 1, t1);
            assert(waitUntil([&] { return pollReader.snapshot_generation() == 1; }));
            const uint64_t updatesAfter1 = pollReader.updates.load();
            assert(updatesAfter1 == 1);
            const auto tag1 = pollReader.lookup(rec1.hostPid, rec1.sourcePid, rec1.queue, rec1.mapping, rec1.control);
            assert(tag1.tabId == 77u && tag1.generation == 1u);
            Sleep(160);
            assert(pollReader.snapshot_generation() == 1);
            assert(pollReader.updates.load() == updatesAfter1);

            // 3. Consecutive same-size atomic replacements with NO Sleep are detected via file index.
            const uint64_t t2 = pcm_qpc_ns();
            BrowserIdentityRecord rec2 = makeLiveRecord(2, t2);
            writeIdentityFile(&rec2, 1, t2);
            assert(waitUntil([&] { return pollReader.snapshot_generation() == 2; }));
            const auto tag2 = pollReader.lookup(rec2.hostPid, rec2.sourcePid, rec2.queue, rec2.mapping, rec2.control);
            assert(tag2.tabId == 77u && tag2.generation == 2u);

            const uint64_t t2b = pcm_qpc_ns();
            BrowserIdentityRecord rec2b = makeLiveRecord(3, t2b);
            writeIdentityFile(&rec2b, 1, t2b);
            assert(waitUntil([&] { return pollReader.snapshot_generation() == 3; }));
            const auto tag2b = pollReader.lookup(rec2b.hostPid, rec2b.sourcePid, rec2b.queue, rec2b.mapping, rec2b.control);
            assert(tag2b.tabId == 77u && tag2b.generation == 3u);

            // 4. Static file whose record lease expires is pruned in memory without re-reading disk,
            // publishing an empty snapshot once and then staying stable.
            const uint64_t t3 = pcm_qpc_ns();
            const uint64_t nearExpiry = t3 > 250000000ULL ? t3 - 250000000ULL : 1ULL;
            BrowserIdentityRecord rec3 = makeLiveRecord(4, nearExpiry);
            writeIdentityFile(&rec3, 1, nearExpiry);
            assert(waitUntil([&] { return pollReader.snapshot_generation() == 4; }));
            const uint64_t updatesBeforeExpiry = pollReader.updates.load();
            assert(waitUntil([&] { return pollReader.snapshot_generation() == 5; }));
            assert(pollReader.updates.load() == updatesBeforeExpiry);
            const auto expiredTag = pollReader.lookup(rec3.hostPid, rec3.sourcePid, rec3.queue, rec3.mapping, rec3.control);
            assert(expiredTag.tabId == 0);
            Sleep(160);
            assert(pollReader.snapshot_generation() == 5);

            // 5. Truncated (!sizeValid) and future-publishedQpcNs files do not cache hasFileMeta,
            // so the reader retries on subsequent ticks without needing the file to change.
            const uint64_t rejectedBeforeTrunc = pollReader.rejected.load();
            const BYTE partial[8]{1, 2, 3, 4, 5, 6, 7, 8};
            writeAtomicBytes(partial, sizeof(partial));
            assert(waitUntil([&] { return pollReader.rejected.load() >= rejectedBeforeTrunc + 2; }));

            const uint64_t rejectedBeforeFutureHdr = pollReader.rejected.load();
            const uint64_t genBeforeFutureHdr = pollReader.snapshot_generation();
            const uint64_t futureHdrTs = pcm_qpc_ns() + 200000000ULL;
            BrowserIdentityRecord recFutureHdr = makeLiveRecord(5, futureHdrTs);
            writeIdentityFile(&recFutureHdr, 1, futureHdrTs);
            assert(waitUntil([&] { return pollReader.rejected.load() > rejectedBeforeFutureHdr; }));
            assert(waitUntil([&] { return pollReader.snapshot_generation() == genBeforeFutureHdr + 1; }));
            const auto recoveredTag = pollReader.lookup(recFutureHdr.hostPid, recFutureHdr.sourcePid,
                                                        recFutureHdr.queue, recFutureHdr.mapping, recFutureHdr.control);
            assert(recoveredTag.tabId == 77u && recoveredTag.generation == 5u);

            // 6. A record with a future validatedQpcNs is rejected at parse time and never enters
            // cachedRecords, so it is not retroactively accepted once now catches up.
            const uint64_t updatesBeforeFutureRec = pollReader.updates.load();
            const uint64_t genBeforeFutureRec = pollReader.snapshot_generation();
            const uint64_t nowForFutureRec = pcm_qpc_ns();
            BrowserIdentityRecord recFutureVal = makeLiveRecord(6, nowForFutureRec + 150000000ULL);
            writeIdentityFile(&recFutureVal, 1, nowForFutureRec);
            assert(waitUntil([&] {
                return pollReader.updates.load() == updatesBeforeFutureRec + 1 &&
                       pollReader.snapshot_generation() == genBeforeFutureRec + 1;
            }));
            Sleep(220);
            const auto futureRecTag = pollReader.lookup(recFutureVal.hostPid, recFutureVal.sourcePid,
                                                        recFutureVal.queue, recFutureVal.mapping, recFutureVal.control);
            assert(futureRecTag.tabId == 0);
            assert(pollReader.snapshot_generation() == genBeforeFutureRec + 1);

            // 7. Deleting a live file publishes an empty snapshot once, then stays stable.
            const uint64_t genBeforeDelete = pollReader.snapshot_generation();
            const uint64_t t4 = pcm_qpc_ns();
            BrowserIdentityRecord rec4 = makeLiveRecord(7, t4);
            writeIdentityFile(&rec4, 1, t4);
            assert(waitUntil([&] { return pollReader.snapshot_generation() == genBeforeDelete + 1; }));
            assert(DeleteFileW(identityPath.c_str()) != 0);
            assert(waitUntil([&] { return pollReader.snapshot_generation() == genBeforeDelete + 2; }));
            const auto deletedTag = pollReader.lookup(rec4.hostPid, rec4.sourcePid, rec4.queue, rec4.mapping, rec4.control);
            assert(deletedTag.tabId == 0);
            Sleep(160);
            assert(pollReader.snapshot_generation() == genBeforeDelete + 2);

            // 8. When all 4 snapshot slots are pinned, run() retries on the next tick once a slot frees.
            std::array<BrowserIdentityReader::SnapshotLease, BrowserIdentityReader::kSnapshotSlots> pinned{};
            uint64_t expectedGen = pollReader.snapshot_generation();
            for (uint32_t i = 0; i < BrowserIdentityReader::kSnapshotSlots; ++i) {
                const uint64_t ts = pcm_qpc_ns();
                BrowserIdentityRecord r = makeLiveRecord(10u + i, ts);
                writeIdentityFile(&r, 1, ts);
                ++expectedGen;
                assert(waitUntil([&] { return pollReader.snapshot_generation() == expectedGen; }));
                pinned[i] = pollReader.acquire_snapshot();
                assert(static_cast<bool>(pinned[i]));
            }
            assert(DeleteFileW(identityPath.c_str()) != 0);
            Sleep(160);
            assert(pollReader.snapshot_generation() == expectedGen);
            pinned[0].reset();
            assert(waitUntil([&] { return pollReader.snapshot_generation() == expectedGen + 1; }));
            for (uint32_t i = 1; i < BrowserIdentityReader::kSnapshotSlots; ++i) pinned[i].reset();
        }
        DeleteFileW(identityPath.c_str());

        // 9. Verify deterministic Win32 shared-memory mapping name canonicalization and
        // live shared-memory leases: 0 snapshot_generation() rotations during steady 10 Hz
        // heartbeats past leaseMs, immediate increment on bindingSequence change, and
        // fail-closed expiry within leaseMs when heartbeats stop.
        {
            const std::wstring n1 = browser_identity_shm_name(L"C:\\Users\\Alice\\identities.bin");
            const std::wstring n2 = browser_identity_shm_name(L"c:/users/alice/IDENTITIES.BIN");
            const std::wstring n3 = browser_identity_shm_name(L"\\\\?\\C:\\Users\\Alice\\identities.bin");
            const std::wstring n4 = browser_identity_shm_name(L"C:\\Users\\Bob\\identities.bin");
            assert(n1.rfind(L"Local\\MerulaBrowserIdentity-", 0) == 0);
            assert(n1 == n2 && n1 == n3 && n1 != n4);

            const std::wstring shmIdentityPath = std::wstring(tempDir) + L"merula-identity-shm-test-" +
                std::to_wstring(GetCurrentProcessId()) + L"-" + std::to_wstring(pcm_qpc_ns()) + L".bin";
            DeleteFileW(shmIdentityPath.c_str());
            const std::wstring shmName = browser_identity_shm_name(shmIdentityPath.c_str());
            auto initShm = [&](HANDLE& outMap, BrowserIdentityShm*& outView) {
                outMap = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0,
                                            static_cast<DWORD>(sizeof(BrowserIdentityShm)), shmName.c_str());
                assert(outMap != nullptr);
                outView = static_cast<BrowserIdentityShm*>(
                    MapViewOfFile(outMap, FILE_MAP_ALL_ACCESS, 0, 0, sizeof(BrowserIdentityShm)));
                assert(outView != nullptr);
                for (auto& rec : outView->records) rec = {};
                outView->header.magic = BROWSER_IDENTITY_SHM_MAGIC;
                outView->header.version = BROWSER_IDENTITY_SHM_VERSION;
                outView->header.maxRecords = BROWSER_IDENTITY_MAX_RECORDS;
                outView->header.recordSize = sizeof(BrowserIdentityRecord);
                outView->header.seqlock.store(0, std::memory_order_relaxed);
                outView->header.bindingSequence.store(0, std::memory_order_relaxed);
                outView->header.publishedQpcNs.store(0, std::memory_order_relaxed);
                outView->header.count.store(0, std::memory_order_relaxed);
                outView->header.writerPid = GetCurrentProcessId();
                outView->header.reserved[0] = 0;
                outView->header.reserved[1] = 0;
                std::atomic_thread_fence(std::memory_order_release);
            };
            HANDLE shmMap = nullptr;
            BrowserIdentityShm* shm = nullptr;
            initShm(shmMap, shm);

            auto shmPublish = [&](const BrowserIdentityRecord* recs, uint32_t count, uint64_t now) {
                uint64_t seq = shm->header.seqlock.load(std::memory_order_relaxed);
                if (seq & 1ULL) ++seq;
                shm->header.seqlock.store(seq + 1, std::memory_order_release);
                std::atomic_thread_fence(std::memory_order_release);
                if (count && recs) memcpy(shm->records, recs, count * sizeof(BrowserIdentityRecord));
                shm->header.count.store(count, std::memory_order_relaxed);
                shm->header.publishedQpcNs.store(count ? now : 0ULL, std::memory_order_release);
                shm->header.bindingSequence.fetch_add(1, std::memory_order_acq_rel);
                shm->header.seqlock.store(seq + 2, std::memory_order_release);
            };

            auto writeShmFallbackFile = [&](const BrowserIdentityRecord* records, uint32_t count, uint64_t publishedQpcNs) {
                std::vector<BYTE> buf(sizeof(BrowserIdentityHeader) + count * sizeof(BrowserIdentityRecord), 0);
                BrowserIdentityHeader hdr{};
                hdr.magic = BROWSER_IDENTITY_MAGIC;
                hdr.version = BROWSER_IDENTITY_VERSION;
                hdr.count = count;
                hdr.recordSize = sizeof(BrowserIdentityRecord);
                hdr.publishedQpcNs = publishedQpcNs;
                memcpy(buf.data(), &hdr, sizeof(hdr));
                if (count > 0 && records)
                    memcpy(buf.data() + sizeof(hdr), records, count * sizeof(BrowserIdentityRecord));
                const std::wstring tmpPath = shmIdentityPath + L".tmp-" + std::to_wstring(++writeSeq);
                HANDLE f = CreateFileW(tmpPath.c_str(), GENERIC_WRITE, FILE_SHARE_READ, nullptr,
                                       CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
                assert(f != INVALID_HANDLE_VALUE);
                DWORD written = 0;
                assert(WriteFile(f, buf.data(), static_cast<DWORD>(buf.size()), &written, nullptr) &&
                       written == buf.size());
                CloseHandle(f);
                bool moved = false;
                for (int attempt = 0; attempt < 20; ++attempt) {
                    if (MoveFileExW(tmpPath.c_str(), shmIdentityPath.c_str(), MOVEFILE_REPLACE_EXISTING)) {
                        moved = true;
                        break;
                    }
                    Sleep(1);
                }
                if (!moved) DeleteFileW(tmpPath.c_str());
                assert(moved);
            };

            {
                auto shmReaderOwner = std::make_unique<BrowserIdentityReader>();
                auto& shmReader = *shmReaderOwner;
                assert(shmReader.start(shmIdentityPath.c_str(), 500));

                // Publish initial binding via shared memory (no identities.bin file on disk).
                const uint64_t t0 = pcm_qpc_ns();
                BrowserIdentityRecord rec = makeLiveRecord(1, t0);
                shmPublish(&rec, 1, t0);
                assert(waitUntil([&] { return shmReader.snapshot_generation() == 1; }));
                assert(GetFileAttributesW(shmIdentityPath.c_str()) == INVALID_FILE_ATTRIBUTES);

                // Pump 10 Hz in-place lease heartbeats for 700 ms (> 500 ms leaseMs):
                // lookup() must remain valid and snapshot_generation() must stay constant at 1.
                for (int tick = 0; tick < 7; ++tick) {
                    Sleep(100);
                    shm->header.publishedQpcNs.store(pcm_qpc_ns(), std::memory_order_release);
                    const auto tag = shmReader.lookup(rec.hostPid, rec.sourcePid, rec.queue, rec.mapping, rec.control);
                    assert(tag.tabId == 77u && tag.generation == 1u);
                }
                assert(shmReader.snapshot_generation() == 1);
                assert(GetFileAttributesW(shmIdentityPath.c_str()) == INVALID_FILE_ATTRIBUTES);

                // Binding change (new generation) increments snapshot_generation() immediately.
                const uint64_t tChange = pcm_qpc_ns();
                BrowserIdentityRecord rec2 = makeLiveRecord(2, tChange);
                rec2.tag.tabId = 88u;
                shmPublish(&rec2, 1, tChange);
                assert(waitUntil([&] { return shmReader.snapshot_generation() == 2; }));
                const auto tag2 = shmReader.lookup(rec2.hostPid, rec2.sourcePid, rec2.queue, rec2.mapping, rec2.control);
                assert(tag2.tabId == 88u && tag2.generation == 2u);

                // Stopping heartbeats (simulating backend crash) must expire lookup() within leaseMs (500 ms)
                // and close the stale shared-memory mapping.
                assert(waitUntil([&] {
                    const auto t = shmReader.lookup(rec2.hostPid, rec2.sourcePid, rec2.queue, rec2.mapping, rec2.control);
                    return t.tabId == 0;
                }, 700));
                assert(waitUntil([&] { return shmReader.snapshot_generation() == 3; }));

                // Backend disappears (closes its section handle): because the reader closed its stale
                // mapping, the named section must disappear and identities.bin fallback must take over.
                UnmapViewOfFile(shm);
                shm = nullptr;
                CloseHandle(shmMap);
                shmMap = nullptr;
                assert(waitUntil([&] {
                    HANDLE probe = OpenFileMappingW(FILE_MAP_READ, FALSE, shmName.c_str());
                    if (probe) {
                        CloseHandle(probe);
                        return false;
                    }
                    return true;
                }));

                const uint64_t tFallback = pcm_qpc_ns();
                BrowserIdentityRecord recFallback = makeLiveRecord(3, tFallback);
                recFallback.tag.tabId = 99u;
                writeShmFallbackFile(&recFallback, 1, tFallback);
                assert(waitUntil([&] { return shmReader.snapshot_generation() == 4; }));
                const auto fallbackTag = shmReader.lookup(recFallback.hostPid, recFallback.sourcePid,
                                                          recFallback.queue, recFallback.mapping, recFallback.control);
                assert(fallbackTag.tabId == 99u && fallbackTag.generation == 3u);

                // Backend restarts with a fresh shared-memory section: reader recovers back to shared memory
                // after bounded reopen backoff.
                initShm(shmMap, shm);
                const uint64_t tRecover = pcm_qpc_ns();
                BrowserIdentityRecord recRecover = makeLiveRecord(4, tRecover);
                recRecover.tag.tabId = 101u;
                shmPublish(&recRecover, 1, tRecover);
                assert(waitUntil([&] {
                    shm->header.publishedQpcNs.store(pcm_qpc_ns(), std::memory_order_release);
                    const auto t = shmReader.lookup(recRecover.hostPid, recRecover.sourcePid,
                                                    recRecover.queue, recRecover.mapping, recRecover.control);
                    return t.tabId == 101u && t.generation == 4u;
                }));
                assert(shmReader.snapshot_generation() >= 5);
            }

            if (shm) UnmapViewOfFile(shm);
            if (shmMap) CloseHandle(shmMap);
            DeleteFileW(shmIdentityPath.c_str());
        }
    }

    puts("PCM multi capture: four prepared, eight candidates, ninth rejected, reuse and independent samples passed");
}
