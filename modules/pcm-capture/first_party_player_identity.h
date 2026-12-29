// SPDX-License-Identifier: Apache-2.0
// Adapted from BestGreed/NativeSpatialPipe (commit ef34866).
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#pragma once
#include "queue_probe.h"
#include "pcm_scan_gate.h"
#include <appmodel.h>
#include <algorithm>
#include <cwchar>
#include <vector>

class FirstPartyPlayerIdentity {
public:
    struct Profile {
        const char* graphKey;
        const char* serviceKey;
        uintptr_t streamVtable;
        uintptr_t streamInfoVtable;
    };

private:
    static constexpr const wchar_t* apps[] = {
        L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo",
        L"Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
    };
    static constexpr size_t appCount = std::size(apps);
    static constexpr Profile profiles[] = {
        {"882DC2C4101A0C7A6008528B0BB73AED1", "4C7AF70B068E25F44D0BEBEFE5D1F8631",
         0x1807f8, 0x180720},
        {"F531DD3F03E3E55E2F2C422E353AFECC1", "B850EA829E95999335FF17EB99F90C591",
         0x180958, 0x180880},
    };
    static constexpr size_t serviceScanBudget = 64 * 1024 * 1024;
    static constexpr size_t streamRecordBytes = 0x250;
    static constexpr size_t ownerRecordBytes = 0xb8;
    static constexpr size_t aumidBufferChars = 64;
    static constexpr size_t aumidReadChars = std::char_traits<wchar_t>::length(apps[0]) + 1;
    static_assert(aumidReadChars == 54, "unexpected first-party AUMID length");
    static_assert(std::char_traits<wchar_t>::length(apps[1]) + 1 == aumidReadChars,
                  "all first-party AUMIDs must share the expected read length");
    static_assert(aumidReadChars <= aumidBufferChars, "AUMID read length must fit in buffer");

    struct CachedStream {
        uintptr_t stream = 0;
        uintptr_t owner = 0;
        uintptr_t ownerVtable = 0;
        size_t appIndex = appCount;
    };

    struct ParsedStream {
        uintptr_t vtable = 0;
        uintptr_t infoVtable = 0;
        uint64_t field30 = 0;
        uintptr_t owner = 0;
        PcmStreamId id{};
        uintptr_t tail248 = 0;
    };

    const Profile* profile = nullptr;
    HANDLE process = nullptr;
    uintptr_t image = 0;
    std::map<PcmStreamId, CachedStream> streamCache;
    std::map<uintptr_t, bool> validatedOwnerVtables;

    bool read(uintptr_t at, void* out, size_t size) const {
        SIZE_T got = 0;
        return ReadProcessMemory(process, reinterpret_cast<void*>(at), out, size, &got) && got == size;
    }

    bool connect() {
        DWORD exitCode = 0;
        if (process && GetExitCodeProcess(process, &exitCode) && exitCode == STILL_ACTIVE) return image != 0;
        clear_caches();
        if (process) CloseHandle(process);
        process = nullptr;
        image = 0;
        if (!profile) return false;

        SC_HANDLE manager = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CONNECT);
        if (!manager) return false;
        SC_HANDLE service = OpenServiceW(manager, L"Audiosrv", SERVICE_QUERY_STATUS);
        SERVICE_STATUS_PROCESS status{};
        DWORD needed = 0;
        const bool running = service && QueryServiceStatusEx(service, SC_STATUS_PROCESS_INFO,
            reinterpret_cast<BYTE*>(&status), sizeof(status), &needed) && status.dwCurrentState == SERVICE_RUNNING;
        if (service) CloseServiceHandle(service);
        CloseServiceHandle(manager);
        if (!running || !status.dwProcessId) return false;

        auto open = [&]() -> DWORD {
            process = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, FALSE, status.dwProcessId);
            if (!process) return GetLastError();
            HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, status.dwProcessId);
            if (snapshot == INVALID_HANDLE_VALUE) {
                const auto error = GetLastError();
                CloseHandle(process);
                process = nullptr;
                return error;
            }
            MODULEENTRY32W module{};
            module.dwSize = sizeof(module);
            for (BOOL more = Module32FirstW(snapshot, &module); more; more = Module32NextW(snapshot, &module)) {
                if (_wcsicmp(module.szModule, L"Audiosrv.dll") != 0) continue;
                const auto base = reinterpret_cast<uintptr_t>(module.modBaseAddr);
                auto readImage = [&](uint64_t offset, void* out, size_t size) { return read(base + offset, out, size); };
                if (matches_service_image(profile, readImage)) image = base;
                break;
            }
            CloseHandle(snapshot);
            return ERROR_SUCCESS;
        };
        const DWORD result = open();
        if (result == ERROR_ACCESS_DENIED && !process) with_audio_read_privilege(open);
        return image != 0;
    }

    static size_t app_index(const wchar_t* id) {
        for (size_t i = 0; i < appCount; ++i)
            if (wcscmp(id, apps[i]) == 0) return i;
        return appCount;
    }

    static ParsedStream parse_stream_record(const BYTE* data) {
        ParsedStream parsed{};
        memcpy(&parsed.vtable, data + 0x00, sizeof(parsed.vtable));
        memcpy(&parsed.infoVtable, data + 0x08, sizeof(parsed.infoVtable));
        memcpy(&parsed.field30, data + 0x30, sizeof(parsed.field30));
        memcpy(&parsed.owner, data + 0x48, sizeof(parsed.owner));
        memcpy(&parsed.id, data + 0x1c0, sizeof(parsed.id));
        memcpy(&parsed.tail248, data + 0x248, sizeof(parsed.tail248));
        return parsed;
    }

    static bool is_valid_stream_record(const ParsedStream& parsed, const Profile& activeProfile,
                                       uintptr_t serviceImage) {
        return parsed.vtable == serviceImage + activeProfile.streamVtable &&
               parsed.infoVtable == serviceImage + activeProfile.streamInfoVtable &&
               parsed.id != PcmStreamId{} &&
               parsed.field30 != 0 &&
               parsed.tail248 != 0;
    }

    template <class Read>
    static size_t stream_app_with(Read&& readMem, uintptr_t owner,
                                  std::map<uintptr_t, bool>& ownerVtableCache,
                                  uintptr_t& outOwnerVtable) {
        outOwnerVtable = 0;
        if (!owner) return appCount;
        std::array<BYTE, ownerRecordBytes> ownerBlock{};
        if (!readMem(owner, ownerBlock.data(), ownerBlock.size())) return appCount;
        uintptr_t ownerVtable = 0;
        uintptr_t text = 0;
        memcpy(&ownerVtable, ownerBlock.data() + 0x00, sizeof(ownerVtable));
        memcpy(&text, ownerBlock.data() + 0xb0, sizeof(text));
        if (!ownerVtable || !text) return appCount;

        auto cached = ownerVtableCache.find(ownerVtable);
        if (cached == ownerVtableCache.end()) {
            uintptr_t getter = 0;
            uint64_t opcode = 0;
            // The observed IAudioProcess getter returns the AUMID pointer at +0xb0.
            const bool valid = readMem(ownerVtable + 0x48, &getter, sizeof(getter)) &&
                               getter != 0 &&
                               readMem(getter, &opcode, sizeof(opcode)) &&
                               opcode == 0xc3000000b0818b48ULL;
            cached = ownerVtableCache.emplace(ownerVtable, valid).first;
        }
        if (!cached->second) return appCount;

        wchar_t id[aumidBufferChars]{};
        if (!readMem(text, id, aumidReadChars * sizeof(wchar_t))) return appCount;
        for (size_t i = 0; i < appCount; ++i) {
            const auto length = wcslen(apps[i]) + 1;
            if (wmemcmp(id, apps[i], length) == 0) {
                outOwnerVtable = ownerVtable;
                return i;
            }
        }
        return appCount;
    }

    template <class Read>
    static bool revalidate_cached_stream(const Profile& activeProfile, uintptr_t serviceImage,
                                         const CachedStream& cached, const PcmStreamId& expectedId,
                                         const std::map<uintptr_t, bool>& ownerVtableCache,
                                         Read&& readMem) {
        if (cached.appIndex >= appCount || !cached.stream || !cached.owner || !cached.ownerVtable ||
            expectedId == PcmStreamId{}) {
            return false;
        }
        const auto vtableIt = ownerVtableCache.find(cached.ownerVtable);
        if (vtableIt == ownerVtableCache.end() || !vtableIt->second) return false;

        std::array<BYTE, streamRecordBytes> streamBlock{};
        if (!readMem(cached.stream, streamBlock.data(), streamBlock.size())) return false;
        const ParsedStream parsed = parse_stream_record(streamBlock.data());
        if (!is_valid_stream_record(parsed, activeProfile, serviceImage) ||
            parsed.id != expectedId || parsed.owner != cached.owner) {
            return false;
        }

        std::array<BYTE, ownerRecordBytes> ownerBlock{};
        if (!readMem(cached.owner, ownerBlock.data(), ownerBlock.size())) return false;
        uintptr_t ownerVtable = 0;
        uintptr_t text = 0;
        memcpy(&ownerVtable, ownerBlock.data() + 0x00, sizeof(ownerVtable));
        memcpy(&text, ownerBlock.data() + 0xb0, sizeof(text));
        if (ownerVtable != cached.ownerVtable || !text) return false;

        wchar_t id[aumidBufferChars]{};
        const auto length = wcslen(apps[cached.appIndex]) + 1;
        return readMem(text, id, length * sizeof(wchar_t)) &&
               wmemcmp(id, apps[cached.appIndex], length) == 0;
    }

    template <class Read>
    static void scan_chunk_with(const Profile& activeProfile, uintptr_t serviceImage,
                                uintptr_t address, const BYTE* chunk, size_t size,
                                const std::vector<QueueInfo>& queues,
                                std::vector<size_t>& matches, std::vector<bool>& seen,
                                std::vector<CachedStream>* resolved,
                                std::map<uintptr_t, bool>& ownerVtableCache,
                                Read&& readMem) {
        const uintptr_t expectedVtable = serviceImage + activeProfile.streamVtable;
        for (size_t i = 0; i + sizeof(uintptr_t) <= size; i += sizeof(uintptr_t)) {
            uintptr_t vtable = 0;
            memcpy(&vtable, chunk + i, sizeof(vtable));
            if (vtable != expectedVtable) continue;

            const auto stream = address + i;
            ParsedStream parsed{};
            if (i + streamRecordBytes <= size) {
                parsed = parse_stream_record(chunk + i);
            } else {
                std::array<BYTE, streamRecordBytes> straddle{};
                if (!readMem(stream, straddle.data(), straddle.size())) continue;
                parsed = parse_stream_record(straddle.data());
            }
            if (!is_valid_stream_record(parsed, activeProfile, serviceImage)) continue;

            bool resolvedApp = false;
            size_t app = appCount;
            uintptr_t ownerVtable = 0;
            for (size_t j = 0; j < queues.size(); ++j) {
                if (queues[j].streamId != parsed.id) continue;
                if (seen[j]) {
                    matches[j] = appCount;
                    if (resolved) (*resolved)[j] = {};
                } else {
                    if (!resolvedApp) {
                        app = stream_app_with(readMem, parsed.owner, ownerVtableCache, ownerVtable);
                        resolvedApp = true;
                    }
                    matches[j] = app;
                    if (resolved) {
                        (*resolved)[j] = (app < appCount)
                            ? CachedStream{stream, parsed.owner, ownerVtable, app}
                            : CachedStream{};
                    }
                }
                seen[j] = true;
            }
        }
    }

    static void apply_matches(std::vector<QueueInfo>& queues, const std::array<DWORD, appCount>& players,
                              const std::vector<size_t>& matches) {
        std::array<unsigned, appCount> counts{};
        for (auto app : matches) if (app < appCount) ++counts[app];
        for (size_t i = 0; i < queues.size(); ++i) {
            const auto app = matches[i];
            if (app < appCount && counts[app] == 1) queues[i].pid = players[app];
        }
    }

public:
    using ActivePlayers = std::array<DWORD, appCount>;

    static constexpr size_t profile_count() { return std::size(profiles); }

    static const Profile* profile_at(size_t index) {
        return index < std::size(profiles) ? &profiles[index] : nullptr;
    }

    static const Profile* profile_for_graph_key(const char* graphKey) {
        if (!graphKey) return nullptr;
        for (const auto& candidate : profiles) {
            if (strcmp(graphKey, candidate.graphKey) == 0) return &candidate;
        }
        return nullptr;
    }

    static const Profile* match_profile_pair(const char* graphKey, const char* serviceKey) {
        const Profile* candidate = profile_for_graph_key(graphKey);
        if (!candidate || !serviceKey) return nullptr;
        return strcmp(serviceKey, candidate->serviceKey) == 0 ? candidate : nullptr;
    }

    template <class Read>
    static bool matches_service_image(const Profile* candidate, Read&& readImage) {
        if (!candidate) return false;
        PcmSymbolKey key{};
        return pcm_symbol_key(readImage, key) && strcmp(key, candidate->serviceKey) == 0;
    }

    explicit FirstPartyPlayerIdentity(const QueueProbe& probe)
        : profile(profile_for_graph_key(probe.pcmSymbolKey)) {}

    explicit FirstPartyPlayerIdentity(const char* graphKey)
        : profile(profile_for_graph_key(graphKey)) {}

    FirstPartyPlayerIdentity(const FirstPartyPlayerIdentity&) = delete;
    FirstPartyPlayerIdentity& operator=(const FirstPartyPlayerIdentity&) = delete;

    ~FirstPartyPlayerIdentity() { if (process) CloseHandle(process); }

    const Profile* selected_profile() const { return profile; }

    void clear_caches() {
        streamCache.clear();
        validatedOwnerVtables.clear();
    }

    ActivePlayers active_players(const std::set<DWORD>& eligible) const {
        ActivePlayers players{};
        if (!profile) return players;
        std::array<bool, appCount> ambiguous{};
        for (DWORD pid : eligible) {
            HANDLE app = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
            if (!app) continue;
            wchar_t id[64]{};
            UINT32 length = std::size(id);
            const auto status = GetApplicationUserModelId(app, &length, id);
            CloseHandle(app);
            if (status != ERROR_SUCCESS) continue;
            const auto index = app_index(id);
            if (index == appCount || ambiguous[index]) continue;
            ambiguous[index] = players[index] != 0;
            players[index] = ambiguous[index] ? 0 : pid;
        }
        return players;
    }

    template <class Read>
    bool match_with_service(std::vector<QueueInfo>& queues, const ActivePlayers& players,
                            uintptr_t serviceImage, uintptr_t chunkAddress,
                            const BYTE* chunk, size_t chunkSize, Read&& readMem) const {
        if (!profile || queues.empty() || !serviceImage || !chunk || chunkSize < sizeof(uintptr_t))
            return false;
        auto readImage = [&](uint64_t offset, void* out, size_t size) {
            return readMem(serviceImage + static_cast<uintptr_t>(offset), out, size);
        };
        if (!matches_service_image(profile, readImage)) return false;
        std::vector<size_t> matches(queues.size(), appCount);
        std::vector<bool> seen(queues.size());
        std::map<uintptr_t, bool> localOwnerVtables;
        scan_chunk_with(*profile, serviceImage, chunkAddress, chunk, chunkSize, queues,
                        matches, seen, nullptr, localOwnerVtables, readMem);
        apply_matches(queues, players, matches);
        return true;
    }

    template <class Read, class ScanChunks>
    bool match_with(std::vector<QueueInfo>& queues, const ActivePlayers& players,
                    uintptr_t serviceImage, Read&& readMem, ScanChunks&& scanChunks) {
        if (!profile || queues.empty() || !serviceImage) return false;
        std::vector<size_t> matches(queues.size(), appCount);
        bool needsScan = false;
        for (size_t i = 0; i < queues.size(); ++i) {
            const auto cached = streamCache.find(queues[i].streamId);
            if (cached == streamCache.end()) {
                needsScan = true;
                continue;
            }
            if (revalidate_cached_stream(*profile, serviceImage, cached->second,
                                         queues[i].streamId, validatedOwnerVtables, readMem)) {
                matches[i] = cached->second.appIndex;
            } else {
                streamCache.erase(cached);
                needsScan = true;
            }
        }
        if (needsScan) {
            matches.assign(queues.size(), appCount);
            std::vector<bool> seen(queues.size());
            std::vector<CachedStream> resolved(queues.size());
            const bool completed = scanChunks([&](uintptr_t address, const BYTE* chunk, size_t size) {
                scan_chunk_with(*profile, serviceImage, address, chunk, size, queues,
                                matches, seen, &resolved, validatedOwnerVtables, readMem);
            });
            if (!completed) return false;
            for (size_t i = 0; i < queues.size(); ++i) {
                if (matches[i] < appCount) {
                    streamCache[queues[i].streamId] = resolved[i];
                } else {
                    streamCache.erase(queues[i].streamId);
                }
            }
        }
        apply_matches(queues, players, matches);
        return true;
    }

    void match(std::vector<QueueInfo>& queues, const ActivePlayers& players,
               std::vector<BYTE>& bytes, HANDLE stop) {
        if (!profile || queues.empty() || !connect()) return;
        auto readMem = [&](uintptr_t at, void* out, size_t size) { return read(at, out, size); };
        auto scanChunks = [&](auto&& onChunk) -> bool {
            size_t scanned = 0;
            for (uintptr_t at = 0x10000; scanned < serviceScanBudget;) {
                MEMORY_BASIC_INFORMATION region{};
                if (!VirtualQueryEx(process, reinterpret_cast<void*>(at), &region, sizeof(region))) break;
                const auto base = reinterpret_cast<uintptr_t>(region.BaseAddress);
                const auto next = base + region.RegionSize;
                if (next <= at) break;
                at = next;
                if (region.State != MEM_COMMIT || region.Type != MEM_PRIVATE ||
                    (region.Protect & (PAGE_GUARD | PAGE_NOACCESS)) ||
                    !(region.Protect & (PAGE_READWRITE | PAGE_WRITECOPY))) continue;
                for (size_t offset = 0; offset < region.RegionSize && scanned < serviceScanBudget; offset += bytes.size()) {
                    if (WaitForSingleObject(stop, 0) == WAIT_OBJECT_0) return false;
                    const auto size = pcm_scan_chunk_size(bytes.size(), region.RegionSize - offset, serviceScanBudget, scanned);
                    if (size == 0) break;
                    const auto address = base + offset;
                    scanned += size;
                    if (!read(address, bytes.data(), size)) continue;
                    onChunk(address, bytes.data(), size);
                }
            }
            return true;
        };
        match_with(queues, players, image, readMem, scanChunks);
    }
};
