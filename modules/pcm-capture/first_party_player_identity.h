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
        const char *graphKey;
        const char *serviceKey;
        uintptr_t streamVtable;
        uintptr_t streamInfoVtable;
    };

  private:
    static constexpr const wchar_t *apps[] = {
        L"Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo",
        L"Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
    };
    static constexpr size_t appCount = std::size(apps);
    static constexpr Profile profiles[] = {
        {"882DC2C4101A0C7A6008528B0BB73AED1", "4C7AF70B068E25F44D0BEBEFE5D1F8631", 0x1807f8,
         0x180720},
        {"F531DD3F03E3E55E2F2C422E353AFECC1", "B850EA829E95999335FF17EB99F90C591", 0x180958,
         0x180880},
    };
    static constexpr size_t serviceScanBudget = 64 * 1024 * 1024;

    const Profile *profile = nullptr;
    HANDLE process = nullptr;
    uintptr_t image = 0;

    bool read(uintptr_t at, void *out, size_t size) const {
        SIZE_T got = 0;
        return ReadProcessMemory(process, reinterpret_cast<void *>(at), out, size, &got) &&
               got == size;
    }

    bool connect() {
        DWORD exitCode = 0;
        if (process && GetExitCodeProcess(process, &exitCode) && exitCode == STILL_ACTIVE)
            return image != 0;
        if (process)
            CloseHandle(process);
        process = nullptr;
        image = 0;
        if (!profile)
            return false;

        SC_HANDLE manager = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CONNECT);
        if (!manager)
            return false;
        SC_HANDLE service = OpenServiceW(manager, L"Audiosrv", SERVICE_QUERY_STATUS);
        SERVICE_STATUS_PROCESS status{};
        DWORD needed = 0;
        const bool running =
            service &&
            QueryServiceStatusEx(service, SC_STATUS_PROCESS_INFO, reinterpret_cast<BYTE *>(&status),
                                 sizeof(status), &needed) &&
            status.dwCurrentState == SERVICE_RUNNING;
        if (service)
            CloseServiceHandle(service);
        CloseServiceHandle(manager);
        if (!running || !status.dwProcessId)
            return false;

        auto open = [&]() -> DWORD {
            process =
                OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, FALSE, status.dwProcessId);
            if (!process)
                return GetLastError();
            HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32,
                                                       status.dwProcessId);
            if (snapshot == INVALID_HANDLE_VALUE) {
                const auto error = GetLastError();
                CloseHandle(process);
                process = nullptr;
                return error;
            }
            MODULEENTRY32W module{};
            module.dwSize = sizeof(module);
            for (BOOL more = Module32FirstW(snapshot, &module); more;
                 more = Module32NextW(snapshot, &module)) {
                if (_wcsicmp(module.szModule, L"Audiosrv.dll") != 0)
                    continue;
                const auto base = reinterpret_cast<uintptr_t>(module.modBaseAddr);
                auto readImage = [&](uint64_t offset, void *out, size_t size) {
                    return read(base + offset, out, size);
                };
                if (matches_service_image(profile, readImage))
                    image = base;
                break;
            }
            CloseHandle(snapshot);
            return ERROR_SUCCESS;
        };
        const DWORD result = open();
        if (result == ERROR_ACCESS_DENIED && !process)
            with_audio_read_privilege(open);
        return image != 0;
    }

    static size_t app_index(const wchar_t *id) {
        for (size_t i = 0; i < appCount; ++i)
            if (wcscmp(id, apps[i]) == 0)
                return i;
        return appCount;
    }

    template <class Read> static size_t stream_app_with(Read &&readMem, uintptr_t stream) {
        auto val = [&](auto tag, uintptr_t at) {
            using T = decltype(tag);
            T result{};
            readMem(at, &result, sizeof(result));
            return result;
        };
        const auto owner = val(uintptr_t{}, stream + 0x48);
        if (!owner)
            return appCount;
        const auto ownerVtable = val(uintptr_t{}, owner);
        if (!ownerVtable)
            return appCount;
        const auto getter = val(uintptr_t{}, ownerVtable + 0x48);
        // The observed IAudioProcess getter returns the AUMID pointer at +0xb0.
        if (!getter || val(uint64_t{}, getter) != 0xc3000000b0818b48ULL)
            return appCount;
        const auto text = val(uintptr_t{}, owner + 0xb0);
        if (!text)
            return appCount;
        for (size_t i = 0; i < appCount; ++i) {
            wchar_t id[64]{};
            const auto length = wcslen(apps[i]) + 1;
            if (readMem(text, id, length * sizeof(wchar_t)) && wmemcmp(id, apps[i], length) == 0)
                return i;
        }
        return appCount;
    }

    template <class Read>
    static void scan_chunk_with(const Profile &activeProfile, uintptr_t serviceImage,
                                uintptr_t address, const BYTE *chunk, size_t size,
                                const std::vector<QueueInfo> &queues, std::vector<size_t> &matches,
                                std::vector<bool> &seen, Read &&readMem) {
        auto val = [&](auto tag, uintptr_t at) {
            using T = decltype(tag);
            T result{};
            readMem(at, &result, sizeof(result));
            return result;
        };
        for (size_t i = 0; i + sizeof(uintptr_t) <= size; i += sizeof(uintptr_t)) {
            uintptr_t vtable = 0;
            memcpy(&vtable, chunk + i, sizeof(vtable));
            if (vtable != serviceImage + activeProfile.streamVtable)
                continue;
            const auto stream = address + i;
            const auto id = val(PcmStreamId{}, stream + 0x1c0);
            if (id == PcmStreamId{} ||
                val(uintptr_t{}, stream + 8) != serviceImage + activeProfile.streamInfoVtable ||
                !val(uint64_t{}, stream + 0x30) || !val(uintptr_t{}, stream + 0x248))
                continue;
            for (size_t j = 0; j < queues.size(); ++j) {
                if (queues[j].streamId != id)
                    continue;
                matches[j] = seen[j] ? appCount : stream_app_with(readMem, stream);
                seen[j] = true;
            }
        }
    }

    static void apply_matches(std::vector<QueueInfo> &queues,
                              const std::array<DWORD, appCount> &players,
                              const std::vector<size_t> &matches) {
        std::array<unsigned, appCount> counts{};
        for (auto app : matches)
            if (app < appCount)
                ++counts[app];
        for (size_t i = 0; i < queues.size(); ++i) {
            const auto app = matches[i];
            if (app < appCount && counts[app] == 1)
                queues[i].pid = players[app];
        }
    }

  public:
    using ActivePlayers = std::array<DWORD, appCount>;

    static constexpr size_t profile_count() { return std::size(profiles); }

    static const Profile *profile_at(size_t index) {
        return index < std::size(profiles) ? &profiles[index] : nullptr;
    }

    static const Profile *profile_for_graph_key(const char *graphKey) {
        if (!graphKey)
            return nullptr;
        for (const auto &candidate : profiles) {
            if (strcmp(graphKey, candidate.graphKey) == 0)
                return &candidate;
        }
        return nullptr;
    }

    static const Profile *match_profile_pair(const char *graphKey, const char *serviceKey) {
        const Profile *candidate = profile_for_graph_key(graphKey);
        if (!candidate || !serviceKey)
            return nullptr;
        return strcmp(serviceKey, candidate->serviceKey) == 0 ? candidate : nullptr;
    }

    template <class Read>
    static bool matches_service_image(const Profile *candidate, Read &&readImage) {
        if (!candidate)
            return false;
        PcmSymbolKey key{};
        return pcm_symbol_key(readImage, key) && strcmp(key, candidate->serviceKey) == 0;
    }

    explicit FirstPartyPlayerIdentity(const QueueProbe &probe)
        : profile(profile_for_graph_key(probe.pcmSymbolKey)) {}

    explicit FirstPartyPlayerIdentity(const char *graphKey)
        : profile(profile_for_graph_key(graphKey)) {}

    FirstPartyPlayerIdentity(const FirstPartyPlayerIdentity &) = delete;
    FirstPartyPlayerIdentity &operator=(const FirstPartyPlayerIdentity &) = delete;

    ~FirstPartyPlayerIdentity() {
        if (process)
            CloseHandle(process);
    }

    const Profile *selected_profile() const { return profile; }

    ActivePlayers active_players(const std::set<DWORD> &eligible) const {
        ActivePlayers players{};
        if (!profile)
            return players;
        std::array<bool, appCount> ambiguous{};
        for (DWORD pid : eligible) {
            HANDLE app = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
            if (!app)
                continue;
            wchar_t id[64]{};
            UINT32 length = std::size(id);
            const auto status = GetApplicationUserModelId(app, &length, id);
            CloseHandle(app);
            if (status != ERROR_SUCCESS)
                continue;
            const auto index = app_index(id);
            if (index == appCount || ambiguous[index])
                continue;
            ambiguous[index] = players[index] != 0;
            players[index] = ambiguous[index] ? 0 : pid;
        }
        return players;
    }

    template <class Read>
    bool match_with_service(std::vector<QueueInfo> &queues, const ActivePlayers &players,
                            uintptr_t serviceImage, uintptr_t chunkAddress, const BYTE *chunk,
                            size_t chunkSize, Read &&readMem) const {
        if (!profile || queues.empty() || !serviceImage || !chunk || chunkSize < sizeof(uintptr_t))
            return false;
        auto readImage = [&](uint64_t offset, void *out, size_t size) {
            return readMem(serviceImage + static_cast<uintptr_t>(offset), out, size);
        };
        if (!matches_service_image(profile, readImage))
            return false;
        std::vector<size_t> matches(queues.size(), appCount);
        std::vector<bool> seen(queues.size());
        scan_chunk_with(*profile, serviceImage, chunkAddress, chunk, chunkSize, queues, matches,
                        seen, readMem);
        apply_matches(queues, players, matches);
        return true;
    }

    void match(std::vector<QueueInfo> &queues, const ActivePlayers &players,
               std::vector<BYTE> &bytes, HANDLE stop) {
        if (!profile || queues.empty() || !connect())
            return;
        std::vector<size_t> matches(queues.size(), appCount);
        std::vector<bool> seen(queues.size());
        auto readMem = [&](uintptr_t at, void *out, size_t size) { return read(at, out, size); };
        size_t scanned = 0;
        for (uintptr_t at = 0x10000; scanned < serviceScanBudget;) {
            MEMORY_BASIC_INFORMATION region{};
            if (!VirtualQueryEx(process, reinterpret_cast<void *>(at), &region, sizeof(region)))
                break;
            const auto base = reinterpret_cast<uintptr_t>(region.BaseAddress);
            const auto next = base + region.RegionSize;
            if (next <= at)
                break;
            at = next;
            if (region.State != MEM_COMMIT || region.Type != MEM_PRIVATE ||
                (region.Protect & (PAGE_GUARD | PAGE_NOACCESS)) ||
                !(region.Protect & (PAGE_READWRITE | PAGE_WRITECOPY)))
                continue;
            for (size_t offset = 0; offset < region.RegionSize && scanned < serviceScanBudget;
                 offset += bytes.size()) {
                if (WaitForSingleObject(stop, 0) == WAIT_OBJECT_0)
                    return;
                const auto size = pcm_scan_chunk_size(bytes.size(), region.RegionSize - offset,
                                                      serviceScanBudget, scanned);
                if (size == 0)
                    break;
                const auto address = base + offset;
                scanned += size;
                if (!read(address, bytes.data(), size))
                    continue;
                scan_chunk_with(*profile, image, address, bytes.data(), size, queues, matches, seen,
                                readMem);
            }
        }
        apply_matches(queues, players, matches);
    }
};
