// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
/* FSA worker control for the optional player adapter. */
#ifndef FSA_FILMS_TV_H
#define FSA_FILMS_TV_H
#include <stdint.h>
#include <stddef.h>
#include <wchar.h>
#include <wctype.h>

#define FSA_FILMS_TV_RETRY_MS 30000ULL

typedef struct {
    int found;
    wchar_t path[1024];
    uint64_t write_time;
    uint64_t create_time;
    uint64_t file_size;
} FSA_FilmsTvPlaybackMeta;

typedef struct {
    int initialized;
    int launched;
    int reconcile_requested;
    int watching;
    uint64_t retry_due;
    FSA_FilmsTvPlaybackMeta last_playback;
    wchar_t last_endpoint[1024];
    wchar_t mutex_name[128];
} FSA_FilmsTvState;

static inline void films_tv_route_mutex(const wchar_t *config, wchar_t *out, size_t cap) {
    unsigned long long hash = 1469598103934665603ULL;
    for (const wchar_t *p = config; p && *p; ++p) {
        hash ^= (unsigned long long)towlower(*p);
        hash *= 1099511628211ULL;
    }
    swprintf(out, cap, L"Local\\Merula.FilmsTV.MFT.%016llx", hash);
}

static inline int films_tv_wcs_equal_ci(const wchar_t *a, const wchar_t *b) {
    if (!a || !b) return a == b;
    while (*a && *b) {
        if (towlower(*a) != towlower(*b)) return 0;
        ++a;
        ++b;
    }
    return *a == *b;
}

static inline int films_tv_playback_meta_equal(const FSA_FilmsTvPlaybackMeta *a,
                                               const FSA_FilmsTvPlaybackMeta *b) {
    if (a->found != b->found) return 0;
    if (!a->found) return 1;
    return a->write_time == b->write_time &&
           a->create_time == b->create_time &&
           a->file_size == b->file_size &&
           films_tv_wcs_equal_ci(a->path, b->path);
}

static inline int films_tv_evaluate_reconcile(FSA_FilmsTvState *state,
                                              uint64_t now_ms,
                                              const FSA_FilmsTvPlaybackMeta *playback,
                                              const wchar_t *endpoint,
                                              int watcher_mutex_alive) {
    const wchar_t *ep = endpoint ? endpoint : L"";
    int need = 0;
    if (!state->initialized) {
        need = 1;
    } else if (state->reconcile_requested) {
        need = 1;
    } else if (!films_tv_playback_meta_equal(&state->last_playback, playback)) {
        need = 1;
    } else if (wcscmp(state->last_endpoint, ep) != 0) {
        need = 1;
    } else if (state->watching && !watcher_mutex_alive) {
        need = 1;
    } else if (state->retry_due && now_ms >= state->retry_due) {
        need = 1;
    }
    if (!need) return 0;
    state->initialized = 1;
    state->launched = 1;
    state->reconcile_requested = 0;
    state->retry_due = 0;
    state->last_playback = *playback;
    wcsncpy(state->last_endpoint, ep, 1023);
    state->last_endpoint[1023] = 0;
    if (state->watching && !watcher_mutex_alive) {
        state->watching = 0;
    }
    return 1;
}

#if defined(_WIN32) && !defined(FSA_FILMS_TV_PORTABLE_ONLY)
static HANDLE films_tv_prepare;
static FSA_FilmsTvState films_tv_state;

static inline void films_tv_request_reconcile(void) {
    films_tv_state.reconcile_requested = 1;
}

static inline int films_tv_read_playback_meta(FSA_FilmsTvPlaybackMeta *out) {
    ZeroMemory(out, sizeof(*out));
    int found = 0;
    if (!nsp_resolve_playback_path(ini, out->path, 1024, &found)) return 0;
    out->found = found;
    if (!found) return 1;
    WIN32_FILE_ATTRIBUTE_DATA data = {0};
    if (!GetFileAttributesExW(out->path, GetFileExInfoStandard, &data)) {
        out->found = 0;
        out->path[0] = 0;
        return 1;
    }
    out->write_time = ((uint64_t)data.ftLastWriteTime.dwHighDateTime << 32) |
                      (uint64_t)data.ftLastWriteTime.dwLowDateTime;
    out->create_time = ((uint64_t)data.ftCreationTime.dwHighDateTime << 32) |
                       (uint64_t)data.ftCreationTime.dwLowDateTime;
    out->file_size = ((uint64_t)data.nFileSizeHigh << 32) |
                     (uint64_t)data.nFileSizeLow;
    return 1;
}

static inline int films_tv_probe_mutex(const wchar_t *name) {
    if (!name || !name[0]) return 0;
    HANDLE h = OpenMutexW(SYNCHRONIZE, FALSE, name);
    if (!h) return 0;
    CloseHandle(h);
    return 1;
}

static inline void films_tv_refresh_watcher_state(void) {
    films_tv_state.watching = 0;
    films_tv_state.mutex_name[0] = 0;
    wchar_t dll_path[1024] = {0};
    DWORD bytes = sizeof(dll_path);
    LSTATUS rc = RegGetValueW(
        HKEY_LOCAL_MACHINE,
        L"SOFTWARE\\Classes\\CLSID\\{173E4427-2284-4AF4-8930-CEEF38EF8425}\\InprocServer32",
        NULL, RRF_RT_REG_SZ, NULL, dll_path, &bytes);
    if (rc != ERROR_SUCCESS || !dll_path[0]) return;
    const wchar_t *clean = (!wcsncmp(dll_path, L"\\\\?\\", 4)) ? dll_path + 4 : dll_path;
    wchar_t config_path[1024] = {0};
    wcsncpy(config_path, clean, 1023);
    config_path[1023] = 0;
    wchar_t *slash = wcsrchr(config_path, L'\\');
    if (!slash) return;
    if ((size_t)(slash + 1 - config_path) + wcslen(L"merula-mft.ini") >= 1024) return;
    wcscpy(slash + 1, L"merula-mft.ini");
    wchar_t candidate[128] = {0};
    films_tv_route_mutex(config_path, candidate, 128);
    if (films_tv_probe_mutex(candidate)) {
        wcsncpy(films_tv_state.mutex_name, candidate, 127);
        films_tv_state.mutex_name[127] = 0;
        films_tv_state.watching = 1;
    }
}

static int films_tv_launch(int disabling) {
    wchar_t controller[MAX_PATH], program[MAX_PATH], command[4096];
    DWORD length = GetModuleFileNameW(NULL, controller, MAX_PATH);
    if (!length || length >= MAX_PATH) return 0;
    wchar_t *slash = wcsrchr(controller, L'\\');
    if (!slash || wcslen(L"MerulaMftRouteControl.exe") + 1 > MAX_PATH - (size_t)(slash + 1 - controller)) return 0;
    wcscpy(slash + 1, L"MerulaMftRouteControl.exe");
    if (!nsp_verified_program(program)) return 0;
    int count = swprintf(command, 4096, L"\"%ls\" media-foundation --mft-controller \"%ls\"%ls",
                         program, controller, disabling ? L" --disable" : L"");
    if (count < 0 || (!disabling && !nsp_append_playback(command, 4096, ini))) return 0;
    STARTUPINFOW startup = {.cb = sizeof(startup)};
    PROCESS_INFORMATION child = {0};
    if (CreateProcessW(program, command, NULL, NULL, FALSE, CREATE_NO_WINDOW, NULL, NULL, &startup, &child)) {
        CloseHandle(child.hThread);
        films_tv_prepare = child.hProcess;
        return 1;
    }
    log_line(L"Media Foundation controller", HRESULT_FROM_WIN32(GetLastError()));
    return 0;
}

static int films_tv_collect_status(DWORD timeout, int *completed, DWORD *exit_code) {
    if (completed) *completed = 0;
    if (exit_code) *exit_code = 0;
    if (!films_tv_prepare) return 1;
    if (WaitForSingleObject(films_tv_prepare, timeout) != WAIT_OBJECT_0) return 0;
    DWORD code = 1;
    GetExitCodeProcess(films_tv_prepare, &code);
    CloseHandle(films_tv_prepare);
    films_tv_prepare = NULL;
    if (completed) *completed = 1;
    if (exit_code) *exit_code = code;
    if (code) log_line(L"Media Foundation controller", HRESULT_FROM_WIN32(code));
    return 1;
}

static int films_tv_collect(DWORD timeout) {
    return films_tv_collect_status(timeout, NULL, NULL);
}

static void films_tv_tick(void) {
    if (quiet_start) return;
    int completed = 0;
    DWORD code = 0;
    if (!films_tv_collect_status(0, &completed, &code)) return;
    if (completed) {
        if (code == 0) {
            films_tv_state.retry_due = 0;
            films_tv_refresh_watcher_state();
        } else {
            films_tv_state.watching = 0;
            films_tv_state.mutex_name[0] = 0;
            films_tv_state.retry_due = GetTickCount64() + FSA_FILMS_TV_RETRY_MS;
        }
    }
    FSA_FilmsTvPlaybackMeta playback = {0};
    if (!films_tv_read_playback_meta(&playback)) return;
    int watcher_alive = films_tv_state.watching ? films_tv_probe_mutex(films_tv_state.mutex_name) : 0;
    if (!films_tv_evaluate_reconcile(&films_tv_state, GetTickCount64(), &playback,
                                     profiles[0].endpoint, watcher_alive)) {
        return;
    }
    if (!films_tv_launch(0)) {
        films_tv_state.retry_due = GetTickCount64() + FSA_FILMS_TV_RETRY_MS;
    }
}

static void films_tv_shutdown(void) {
    if (!quiet_start && films_tv_state.launched && films_tv_collect(20000)) {
        if (films_tv_launch(1)) {
            if (!films_tv_collect(20000)) log_line(L"Media Foundation shutdown pending", HRESULT_FROM_WIN32(WAIT_TIMEOUT));
        }
    }
    if (films_tv_prepare) CloseHandle(films_tv_prepare);
}
#endif
#endif
