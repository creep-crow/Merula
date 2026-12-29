// SPDX-License-Identifier: Apache-2.0
// Adapted from BestGreed/NativeSpatialPipe (commit ef34866).
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Offline unit tests for paired audiodg.exe / Audiosrv.dll AppX player identity.
#include "first_party_player_identity.h"
#undef NDEBUG
#include <array>
#include <cassert>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

static constexpr char kLegacyGraphKey[] = "882DC2C4101A0C7A6008528B0BB73AED1";
static constexpr char kLegacyServiceKey[] = "4C7AF70B068E25F44D0BEBEFE5D1F8631";
static constexpr uintptr_t kLegacyStreamVtable = 0x1807f8;
static constexpr uintptr_t kLegacyStreamInfoVtable = 0x180720;

static constexpr char kWin11GraphKey[] = "F531DD3F03E3E55E2F2C422E353AFECC1";
static constexpr char kWin11ServiceKey[] = "B850EA829E95999335FF17EB99F90C591";
static constexpr uintptr_t kWin11StreamVtable = 0x180958;
static constexpr uintptr_t kWin11StreamInfoVtable = 0x180880;

static unsigned hex_value(const char* text, int digits) {
    unsigned value = 0;
    for (int i = 0; i < digits; ++i) {
        const char ch = text[i];
        value <<= 4;
        value |= (ch >= '0' && ch <= '9') ? static_cast<unsigned>(ch - '0')
                                          : static_cast<unsigned>((ch | 32) - 'a' + 10);
    }
    return value;
}

static std::vector<BYTE> image_for_key(const char* key) {
    std::vector<BYTE> image(0x400, 0);
    image[0] = 'M';
    image[1] = 'Z';
    const uint32_t peOffset = 0x80;
    memcpy(image.data() + 0x3C, &peOffset, sizeof(peOffset));
    memcpy(image.data() + peOffset, "PE\0\0", 4);
    auto* nt = reinterpret_cast<IMAGE_NT_HEADERS64*>(image.data() + peOffset);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DEBUG].VirtualAddress = 0x200;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DEBUG].Size = sizeof(IMAGE_DEBUG_DIRECTORY);
    auto* debug = reinterpret_cast<IMAGE_DEBUG_DIRECTORY*>(image.data() + 0x200);
    debug->Type = IMAGE_DEBUG_TYPE_CODEVIEW;
    debug->SizeOfData = 0x20;
    debug->AddressOfRawData = 0x240;
    BYTE* rsds = image.data() + 0x240;
    memcpy(rsds, "RSDS", 4);
    const uint32_t d1 = hex_value(key, 8);
    const uint16_t d2 = static_cast<uint16_t>(hex_value(key + 8, 4));
    const uint16_t d3 = static_cast<uint16_t>(hex_value(key + 12, 4));
    memcpy(rsds + 4, &d1, 4);
    memcpy(rsds + 8, &d2, 2);
    memcpy(rsds + 10, &d3, 2);
    for (int i = 0; i < 8; ++i) rsds[12 + i] = static_cast<BYTE>(hex_value(key + 16 + i * 2, 2));
    const uint32_t age = strtoul(key + 32, nullptr, 16);
    memcpy(rsds + 20, &age, 4);
    return image;
}

struct SyntheticStreamRecord {
    std::array<BYTE, 0x280> stream{};
    std::array<BYTE, 0x100> owner{};
    std::array<BYTE, 0x80> ownerVtable{};
    uint64_t getterCode = 0xc3000000b0818b48ULL;
    std::array<wchar_t, 64> aumid{};

    void configure(uintptr_t serviceBase, uintptr_t streamVtableRva, uintptr_t streamInfoVtableRva,
                   PcmStreamId streamId, const wchar_t* appId, uint64_t getterOpcode = 0xc3000000b0818b48ULL) {
        stream.fill(0);
        owner.fill(0);
        ownerVtable.fill(0);
        aumid.fill(0);
        getterCode = getterOpcode;
        wcscpy(aumid.data(), appId);

        const uintptr_t getterAddr = reinterpret_cast<uintptr_t>(&getterCode);
        memcpy(ownerVtable.data() + 0x48, &getterAddr, sizeof(getterAddr));

        const uintptr_t ownerVtableAddr = reinterpret_cast<uintptr_t>(ownerVtable.data());
        const uintptr_t textAddr = reinterpret_cast<uintptr_t>(aumid.data());
        memcpy(owner.data() + 0x00, &ownerVtableAddr, sizeof(ownerVtableAddr));
        memcpy(owner.data() + 0xb0, &textAddr, sizeof(textAddr));

        const uintptr_t vtable = serviceBase + streamVtableRva;
        const uintptr_t infoVtable = serviceBase + streamInfoVtableRva;
        const uint64_t nonZeroField = 1;
        const uintptr_t ownerAddr = reinterpret_cast<uintptr_t>(owner.data());
        const uintptr_t tailMarker = 0x1234;
        memcpy(stream.data() + 0x00, &vtable, sizeof(vtable));
        memcpy(stream.data() + 0x08, &infoVtable, sizeof(infoVtable));
        memcpy(stream.data() + 0x30, &nonZeroField, sizeof(nonZeroField));
        memcpy(stream.data() + 0x48, &ownerAddr, sizeof(ownerAddr));
        memcpy(stream.data() + 0x1c0, &streamId, sizeof(streamId));
        memcpy(stream.data() + 0x248, &tailMarker, sizeof(tailMarker));
    }
};

static bool read_local_memory(uintptr_t at, void* out, size_t size) {
    if (!at || !out) return false;
    memcpy(out, reinterpret_cast<const void*>(at), size);
    return true;
}

static void init_probe_from_graph_image(QueueProbe& probe, const std::vector<BYTE>& graphImage) {
    auto readImage = [&](uint64_t offset, void* out, size_t size) {
        if (offset + size > graphImage.size()) return false;
        memcpy(out, graphImage.data() + offset, size);
        return true;
    };
    assert(pcm_symbol_key(readImage, probe.pcmSymbolKey));
}

static void verify_paired_profile_end_to_end(const char* graphKey, const char* serviceKey,
                                             uintptr_t expectedStreamVtable,
                                             uintptr_t expectedStreamInfoVtable,
                                             uintptr_t wrongStreamVtable,
                                             uintptr_t wrongStreamInfoVtable) {
    // 1. Verify exact graphKey is an active anchor row in generated profile table.
    const NspPcmProfile* generated = pcm_profile_for_key(graphKey);
    assert(generated != nullptr);
    assert(generated->level == NSP_PCM_ANCHOR);
    assert(generated->baseOffset == -0x1e0);

    // 2. Verify QueueProbe RSDS extraction selects the exact expected profile.
    const auto graphImage = image_for_key(graphKey);
    QueueProbe probe;
    init_probe_from_graph_image(probe, graphImage);
    assert(strcmp(probe.pcmSymbolKey, graphKey) == 0);

    FirstPartyPlayerIdentity identity(probe);
    const auto* selected = identity.selected_profile();
    assert(selected != nullptr);
    assert(strcmp(selected->graphKey, graphKey) == 0);
    assert(strcmp(selected->serviceKey, serviceKey) == 0);
    assert(selected->streamVtable == expectedStreamVtable);
    assert(selected->streamInfoVtable == expectedStreamInfoVtable);
    assert(FirstPartyPlayerIdentity::match_profile_pair(graphKey, serviceKey) == selected);

    // 3. Verify paired Audiosrv.dll RSDS image and stream vtables resolve both AppX players.
    auto serviceImage = image_for_key(serviceKey);
    const uintptr_t serviceBase = reinterpret_cast<uintptr_t>(serviceImage.data());

    SyntheticStreamRecord videoRecord{};
    SyntheticStreamRecord musicRecord{};
    const PcmStreamId videoId{0x1111, 0x2222};
    const PcmStreamId musicId{0x3333, 0x4444};
    videoRecord.configure(serviceBase, expectedStreamVtable, expectedStreamInfoVtable,
                          videoId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");
    musicRecord.configure(serviceBase, expectedStreamVtable, expectedStreamInfoVtable,
                          musicId, L"Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic");

    // Place both stream records in one contiguous scan chunk with leading padding.
    struct ChunkLayout {
        std::array<BYTE, 0x20> prefix{};
        std::array<BYTE, 0x280> first{};
        std::array<BYTE, 0x20> gap{};
        std::array<BYTE, 0x280> second{};
    };
    ChunkLayout chunk{};
    chunk.first = videoRecord.stream;
    chunk.second = musicRecord.stream;

    std::vector<QueueInfo> queues(2);
    queues[0].streamId = videoId;
    queues[1].streamId = musicId;
    const FirstPartyPlayerIdentity::ActivePlayers players{4100u, 5200u};

    assert(identity.match_with_service(queues, players, serviceBase,
                                       reinterpret_cast<uintptr_t>(&chunk),
                                       reinterpret_cast<const BYTE*>(&chunk), sizeof(chunk),
                                       read_local_memory));
    assert(queues[0].pid == 4100u);
    assert(queues[1].pid == 5200u);

    // 4. Verify mismatched streamVtable (from the other profile) fails closed.
    videoRecord.configure(serviceBase, wrongStreamVtable, expectedStreamInfoVtable,
                          videoId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");
    chunk.first = videoRecord.stream;
    queues[0].pid = 0;
    queues[1].pid = 0;
    assert(identity.match_with_service(queues, players, serviceBase,
                                       reinterpret_cast<uintptr_t>(&chunk),
                                       reinterpret_cast<const BYTE*>(&chunk), sizeof(chunk),
                                       read_local_memory));
    assert(queues[0].pid == 0);
    assert(queues[1].pid == 5200u);

    // 5. Verify mismatched streamInfoVtable (from the other profile) fails closed.
    videoRecord.configure(serviceBase, expectedStreamVtable, wrongStreamInfoVtable,
                          videoId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");
    chunk.first = videoRecord.stream;
    queues[0].pid = 0;
    queues[1].pid = 0;
    assert(identity.match_with_service(queues, players, serviceBase,
                                       reinterpret_cast<uintptr_t>(&chunk),
                                       reinterpret_cast<const BYTE*>(&chunk), sizeof(chunk),
                                       read_local_memory));
    assert(queues[0].pid == 0);
    assert(queues[1].pid == 5200u);

    // 6. Verify ambiguous duplicate streamId or two queues for one app fail closed.
    videoRecord.configure(serviceBase, expectedStreamVtable, expectedStreamInfoVtable,
                          videoId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");
    chunk.first = videoRecord.stream;
    chunk.second = videoRecord.stream; // duplicate stream record for videoId
    queues[0].pid = 0;
    queues[1].pid = 0;
    assert(identity.match_with_service(queues, players, serviceBase,
                                       reinterpret_cast<uintptr_t>(&chunk),
                                       reinterpret_cast<const BYTE*>(&chunk), sizeof(chunk),
                                       read_local_memory));
    assert(queues[0].pid == 0);
    assert(queues[1].pid == 0);

    // Two distinct streamIds claiming the same AUMID must fail closed for both queues.
    musicRecord.configure(serviceBase, expectedStreamVtable, expectedStreamInfoVtable,
                          musicId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");
    chunk.first = videoRecord.stream;
    chunk.second = musicRecord.stream;
    queues[0].pid = 0;
    queues[1].pid = 0;
    assert(identity.match_with_service(queues, players, serviceBase,
                                       reinterpret_cast<uintptr_t>(&chunk),
                                       reinterpret_cast<const BYTE*>(&chunk), sizeof(chunk),
                                       read_local_memory));
    assert(queues[0].pid == 0);
    assert(queues[1].pid == 0);

    // 7. Verify wrong getter opcode or non-first-party AUMID fails closed.
    videoRecord.configure(serviceBase, expectedStreamVtable, expectedStreamInfoVtable,
                          videoId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo",
                          0x9090909090909090ULL);
    musicRecord.configure(serviceBase, expectedStreamVtable, expectedStreamInfoVtable,
                          musicId, L"Contoso.OtherPlayer_8wekyb3d8bbwe!App");
    chunk.first = videoRecord.stream;
    chunk.second = musicRecord.stream;
    queues[0].pid = 0;
    queues[1].pid = 0;
    assert(identity.match_with_service(queues, players, serviceBase,
                                       reinterpret_cast<uintptr_t>(&chunk),
                                       reinterpret_cast<const BYTE*>(&chunk), sizeof(chunk),
                                       read_local_memory));
    assert(queues[0].pid == 0);
    assert(queues[1].pid == 0);
}

static void verify_cross_pair_rejected(const char* graphKey, const char* wrongServiceKey,
                                       uintptr_t streamVtable, uintptr_t streamInfoVtable) {
    assert(FirstPartyPlayerIdentity::match_profile_pair(graphKey, wrongServiceKey) == nullptr);

    const auto graphImage = image_for_key(graphKey);
    QueueProbe probe;
    init_probe_from_graph_image(probe, graphImage);
    FirstPartyPlayerIdentity identity(probe);
    assert(identity.selected_profile() != nullptr);

    auto wrongServiceImage = image_for_key(wrongServiceKey);
    const uintptr_t serviceBase = reinterpret_cast<uintptr_t>(wrongServiceImage.data());
    auto readWrongImage = [&](uint64_t offset, void* out, size_t size) {
        if (offset + size > wrongServiceImage.size()) return false;
        memcpy(out, wrongServiceImage.data() + offset, size);
        return true;
    };
    assert(!FirstPartyPlayerIdentity::matches_service_image(identity.selected_profile(), readWrongImage));

    SyntheticStreamRecord record{};
    const PcmStreamId streamId{0xaaaa, 0xbbbb};
    record.configure(serviceBase, streamVtable, streamInfoVtable,
                     streamId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");

    std::vector<QueueInfo> queues(1);
    queues[0].streamId = streamId;
    const FirstPartyPlayerIdentity::ActivePlayers players{4100u, 5200u};

    assert(!identity.match_with_service(queues, players, serviceBase,
                                        reinterpret_cast<uintptr_t>(record.stream.data()),
                                        record.stream.data(), record.stream.size(),
                                        read_local_memory));
    assert(queues[0].pid == 0);
}

static void verify_unknown_and_corrupt_fail_closed() {
    assert(FirstPartyPlayerIdentity::profile_count() == 2);
    assert(FirstPartyPlayerIdentity::profile_for_graph_key(nullptr) == nullptr);
    assert(FirstPartyPlayerIdentity::profile_for_graph_key("") == nullptr);
    assert(FirstPartyPlayerIdentity::match_profile_pair(kLegacyGraphKey, nullptr) == nullptr);
    assert(FirstPartyPlayerIdentity::match_profile_pair(kWin11GraphKey, "") == nullptr);

    const char* unknownGraphKeys[] = {
        "000000000000000000000000000000000",
        "f531dd3f03e3e55e2f2c422e353afecc1", // lowercase must fail exact match
        "05D1F85F4EA9FF1F7680B101BD8F1F311", // sibling L31930_9F4F8 key without verified Audiosrv pair
        "0218F26965122444422AD1A05B69F33D1", // other anchor layout key
    };
    const std::set<DWORD> eligible{GetCurrentProcessId()};
    const FirstPartyPlayerIdentity::ActivePlayers players{4100u, 5200u};
    auto validServiceImage = image_for_key(kWin11ServiceKey);
    const uintptr_t serviceBase = reinterpret_cast<uintptr_t>(validServiceImage.data());
    std::vector<BYTE> scanBuf(4096);

    for (const char* key : unknownGraphKeys) {
        assert(FirstPartyPlayerIdentity::profile_for_graph_key(key) == nullptr);
        assert(FirstPartyPlayerIdentity::match_profile_pair(key, kLegacyServiceKey) == nullptr);
        assert(FirstPartyPlayerIdentity::match_profile_pair(key, kWin11ServiceKey) == nullptr);

        QueueProbe probe;
        strcpy(probe.pcmSymbolKey, key);
        FirstPartyPlayerIdentity identity(probe);
        assert(identity.selected_profile() == nullptr);

        const auto active = identity.active_players(eligible);
        assert(active[0] == 0 && active[1] == 0);

        std::vector<QueueInfo> queues(1);
        queues[0].streamId = {0x99, 0x88};
        identity.match(queues, players, scanBuf, nullptr);
        assert(queues[0].pid == 0);

        assert(!identity.match_with_service(queues, players, serviceBase,
                                            reinterpret_cast<uintptr_t>(scanBuf.data()),
                                            scanBuf.data(), scanBuf.size(),
                                            read_local_memory));
        assert(queues[0].pid == 0);
    }

    // Corrupted / truncated Audiosrv PE image must fail closed even for valid graphKey.
    FirstPartyPlayerIdentity win11Identity(kWin11GraphKey);
    assert(win11Identity.selected_profile() != nullptr);
    std::vector<BYTE> truncated(0x20, 0);
    auto readTruncated = [&](uint64_t offset, void* out, size_t size) {
        if (offset + size > truncated.size()) return false;
        memcpy(out, truncated.data() + offset, size);
        return true;
    };
    assert(!FirstPartyPlayerIdentity::matches_service_image(win11Identity.selected_profile(), readTruncated));

    const uintptr_t truncatedBase = reinterpret_cast<uintptr_t>(truncated.data());
    auto readTruncatedMem = [&](uintptr_t at, void* out, size_t size) -> bool {
        if (at < truncatedBase || at - truncatedBase > truncated.size() ||
            size > truncated.size() - (at - truncatedBase)) {
            return false;
        }
        memcpy(out, reinterpret_cast<const void*>(at), size);
        return true;
    };
    std::vector<QueueInfo> queues(1);
    queues[0].streamId = {0x77, 0x66};
    assert(!win11Identity.match_with_service(queues, players, truncatedBase,
                                             reinterpret_cast<uintptr_t>(scanBuf.data()),
                                             scanBuf.data(), scanBuf.size(),
                                             readTruncatedMem));
    assert(queues[0].pid == 0);

    std::vector<BYTE> nonPeImage(0x400, 0);
    assert(!win11Identity.match_with_service(queues, players,
                                             reinterpret_cast<uintptr_t>(nonPeImage.data()),
                                             reinterpret_cast<uintptr_t>(scanBuf.data()),
                                             scanBuf.data(), scanBuf.size(),
                                             read_local_memory));
    assert(queues[0].pid == 0);
}

static void verify_caching_and_chunk_parsing() {
    auto serviceImage = image_for_key(kWin11ServiceKey);
    const uintptr_t serviceBase = reinterpret_cast<uintptr_t>(serviceImage.data());
    FirstPartyPlayerIdentity identity(kWin11GraphKey);
    assert(identity.selected_profile() != nullptr);

    SyntheticStreamRecord videoRecord{};
    SyntheticStreamRecord musicRecord{};
    SyntheticStreamRecord decoyRecord{};
    const PcmStreamId videoId{0x1010, 0x2020};
    const PcmStreamId musicId{0x3030, 0x4040};
    const PcmStreamId decoyId{0x5050, 0x6060};
    videoRecord.configure(serviceBase, kWin11StreamVtable, kWin11StreamInfoVtable,
                          videoId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");
    musicRecord.configure(serviceBase, kWin11StreamVtable, kWin11StreamInfoVtable,
                          musicId, L"Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic");
    // Share ownerVtable between videoRecord and musicRecord to also test ownerVtable validation caching.
    const uintptr_t sharedOwnerVtableAddr = reinterpret_cast<uintptr_t>(videoRecord.ownerVtable.data());
    memcpy(musicRecord.owner.data() + 0x00, &sharedOwnerVtableAddr, sizeof(sharedOwnerVtableAddr));
    // Decoy has matching streamVtable, valid fields, but an unrequested PcmStreamId.
    decoyRecord.configure(serviceBase, kWin11StreamVtable, kWin11StreamInfoVtable,
                          decoyId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");

    // Non-matching streamVtable hit (bad streamInfoVtable) inside the chunk must issue 0 readMem calls.
    SyntheticStreamRecord badInfoRecord{};
    badInfoRecord.configure(serviceBase, kWin11StreamVtable, kLegacyStreamInfoVtable,
                            videoId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");

    struct ChunkLayout {
        std::array<BYTE, 0x20> prefix{};
        std::array<BYTE, 0x280> badInfo{};
        std::array<BYTE, 0x280> decoy{};
        std::array<BYTE, 0x280> first{};
        std::array<BYTE, 0x280> second{};
    };
    ChunkLayout chunk{};
    chunk.badInfo = badInfoRecord.stream;
    chunk.decoy = decoyRecord.stream;
    chunk.first = videoRecord.stream;
    chunk.second = musicRecord.stream;

    size_t readCalls = 0;
    size_t chunkScanCalls = 0;
    auto countingRead = [&](uintptr_t at, void* out, size_t size) -> bool {
        ++readCalls;
        return read_local_memory(at, out, size);
    };
    auto scanFullChunk = [&](auto&& onChunk) -> bool {
        ++chunkScanCalls;
        onChunk(reinterpret_cast<uintptr_t>(&chunk),
                reinterpret_cast<const BYTE*>(&chunk), sizeof(chunk));
        return true;
    };

    const FirstPartyPlayerIdentity::ActivePlayers players{4100u, 5200u};

    // 1. Cold scan with only non-matching streamVtable hits inside a chunk issues 0 readMem calls.
    {
        FirstPartyPlayerIdentity coldOnly(kWin11GraphKey);
        std::vector<QueueInfo> missQueues(1);
        missQueues[0].streamId = {0x9999, 0x8888};
        readCalls = 0;
        chunkScanCalls = 0;
        assert(coldOnly.match_with(missQueues, players, serviceBase, countingRead, scanFullChunk));
        assert(chunkScanCalls == 1);
        assert(readCalls == 0);
        assert(missQueues[0].pid == 0);
    }

    // 2. Cold scan matching two streams:
    //    - 0 reads for badInfo and decoy hits inside the chunk
    //    - 4 reads for first matched stream (owner 0xb8, getter ptr, getter opcode, AUMID)
    //    - 2 reads for second matched stream sharing ownerVtable (owner 0xb8, AUMID)
    //    Total <= 4 reads per matched stream (6 total here vs 18+ unoptimized).
    std::vector<QueueInfo> queues(2);
    queues[0].streamId = videoId;
    queues[1].streamId = musicId;
    readCalls = 0;
    chunkScanCalls = 0;
    assert(identity.match_with(queues, players, serviceBase, countingRead, scanFullChunk));
    assert(chunkScanCalls == 1);
    assert(readCalls == 6);
    assert(queues[0].pid == 4100u);
    assert(queues[1].pid == 5200u);
    const size_t coldMatchedReads = readCalls;

    // 3. Steady-state cache hit: 0 chunk scan reads and at most 3 readMem calls per stream (6 total).
    queues[0].pid = 0;
    queues[1].pid = 0;
    readCalls = 0;
    chunkScanCalls = 0;
    assert(identity.match_with(queues, players, serviceBase, countingRead, scanFullChunk));
    assert(chunkScanCalls == 0);
    assert(readCalls == 6);
    assert(queues[0].pid == 4100u);
    assert(queues[1].pid == 5200u);
    const size_t steadyHitReads = readCalls;

    // 4. Chunk-boundary straddling hit: split the buffer right inside chunk.first so its streamVtable
    //    is inside chunk A but i + 0x250 > chunkASize. Expect 1 batched 0x250 fallback read + <= 4 reads.
    {
        FirstPartyPlayerIdentity straddleIdentity(kWin11GraphKey);
        const auto* baseBytes = reinterpret_cast<const BYTE*>(&chunk);
        const uintptr_t baseAddr = reinterpret_cast<uintptr_t>(&chunk);
        const size_t splitOffset = offsetof(ChunkLayout, first) + 0x40;
        std::vector<QueueInfo> oneQueue(1);
        oneQueue[0].streamId = videoId;
        readCalls = 0;
        chunkScanCalls = 0;
        auto scanSplitChunks = [&](auto&& onChunk) -> bool {
            ++chunkScanCalls;
            onChunk(baseAddr, baseBytes, splitOffset);
            onChunk(baseAddr + splitOffset, baseBytes + splitOffset, sizeof(chunk) - splitOffset);
            return true;
        };
        assert(straddleIdentity.match_with(oneQueue, players, serviceBase, countingRead, scanSplitChunks));
        assert(chunkScanCalls == 1);
        assert(readCalls == 5); // 1 straddle 0x250 read + 4 stream_app_with reads
        assert(oneQueue[0].pid == 4100u);

        // Next cycle hits the cache with 0 chunk scans and 3 reads.
        oneQueue[0].pid = 0;
        readCalls = 0;
        chunkScanCalls = 0;
        assert(straddleIdentity.match_with(oneQueue, players, serviceBase, countingRead, scanSplitChunks));
        assert(chunkScanCalls == 0);
        assert(readCalls == 3);
        assert(oneQueue[0].pid == 4100u);
    }

    // 5. Stale / mutated cached stream invalidates cache and falls back to full scan to rebind new address.
    SyntheticStreamRecord movedVideo{};
    movedVideo.configure(serviceBase, kWin11StreamVtable, kWin11StreamInfoVtable,
                         videoId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");
    memcpy(movedVideo.owner.data() + 0x00, &sharedOwnerVtableAddr, sizeof(sharedOwnerVtableAddr));
    // Corrupt old cached location (chunk.first) and place the live stream at chunk.decoy.
    chunk.first.fill(0);
    chunk.decoy = movedVideo.stream;
    queues[0].pid = 0;
    queues[1].pid = 0;
    readCalls = 0;
    chunkScanCalls = 0;
    assert(identity.match_with(queues, players, serviceBase, countingRead, scanFullChunk));
    assert(chunkScanCalls == 1); // Fell back to full scan after chunk.first failed revalidation
    assert(queues[0].pid == 4100u);
    assert(queues[1].pid == 5200u);

    // Subsequent cycle uses the updated cached address with 0 chunk scans and 3 reads per stream.
    queues[0].pid = 0;
    queues[1].pid = 0;
    readCalls = 0;
    chunkScanCalls = 0;
    assert(identity.match_with(queues, players, serviceBase, countingRead, scanFullChunk));
    assert(chunkScanCalls == 0);
    assert(readCalls == 6);
    assert(queues[0].pid == 4100u);
    assert(queues[1].pid == 5200u);

    // 6. clear_caches() (as called on Audiosrv reconnect) clears both stream and ownerVtable caches.
    identity.clear_caches();
    queues[0].pid = 0;
    queues[1].pid = 0;
    readCalls = 0;
    chunkScanCalls = 0;
    assert(identity.match_with(queues, players, serviceBase, countingRead, scanFullChunk));
    assert(chunkScanCalls == 1);
    assert(readCalls == 6); // Re-validated ownerVtable (4 reads for first + 2 for second)
    assert(queues[0].pid == 4100u);
    assert(queues[1].pid == 5200u);

    // 7. Ambiguity fail-closed: duplicate PcmStreamId on fallback scan fails closed.
    chunk.first = movedVideo.stream; // duplicate videoId alongside chunk.decoy
    chunk.second.fill(0);            // force musicId revalidation failure -> fallback full scan
    queues[0].pid = 0;
    queues[1].pid = 0;
    chunkScanCalls = 0;
    assert(identity.match_with(queues, players, serviceBase, countingRead, scanFullChunk));
    assert(chunkScanCalls == 1);
    assert(queues[0].pid == 0);
    assert(queues[1].pid == 0);

    // 8. Ambiguity fail-closed: two distinct streamIds claiming the same AUMID fail closed even on cache hit.
    SyntheticStreamRecord dupAumidMusic{};
    dupAumidMusic.configure(serviceBase, kWin11StreamVtable, kWin11StreamInfoVtable,
                            musicId, L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo");
    memcpy(dupAumidMusic.owner.data() + 0x00, &sharedOwnerVtableAddr, sizeof(sharedOwnerVtableAddr));
    chunk.first.fill(0);
    chunk.decoy = movedVideo.stream;
    chunk.second = dupAumidMusic.stream;
    queues[0].pid = 0;
    queues[1].pid = 0;
    assert(identity.match_with(queues, players, serviceBase, countingRead, scanFullChunk));
    assert(queues[0].pid == 0);
    assert(queues[1].pid == 0);
    // Steady-state cached cycle must continue failing closed for duplicate AUMID claims.
    queues[0].pid = 0;
    queues[1].pid = 0;
    chunkScanCalls = 0;
    assert(identity.match_with(queues, players, serviceBase, countingRead, scanFullChunk));
    assert(chunkScanCalls == 0);
    assert(queues[0].pid == 0);
    assert(queues[1].pid == 0);

    printf("FirstPartyPlayerIdentity readCalls: cold2Streams=%zu, steady2Streams=%zu (0 chunk scans)\n",
           coldMatchedReads, steadyHitReads);
}

int main() {
    // (a) Legacy Win11 audiodg / Audiosrv pair.
    verify_paired_profile_end_to_end(kLegacyGraphKey, kLegacyServiceKey,
                                     kLegacyStreamVtable, kLegacyStreamInfoVtable,
                                     kWin11StreamVtable, kWin11StreamInfoVtable);

    // (b) Newer Win11 audiodg / Audiosrv pair.
    verify_paired_profile_end_to_end(kWin11GraphKey, kWin11ServiceKey,
                                     kWin11StreamVtable, kWin11StreamInfoVtable,
                                     kLegacyStreamVtable, kLegacyStreamInfoVtable);

    // (c) Mismatched cross-pairs and unknown/corrupted pairs fail closed.
    verify_cross_pair_rejected(kLegacyGraphKey, kWin11ServiceKey,
                               kLegacyStreamVtable, kLegacyStreamInfoVtable);
    verify_cross_pair_rejected(kWin11GraphKey, kLegacyServiceKey,
                               kWin11StreamVtable, kWin11StreamInfoVtable);
    verify_unknown_and_corrupt_fail_closed();

    // (d) Stream caching, in-chunk parsing, boundary straddling, and invalidation.
    verify_caching_and_chunk_parsing();

    puts("PASS first-party player identity: legacy pair, Win11 pair, vtable checks, caching and fail-closed rejection");
    return 0;
}
