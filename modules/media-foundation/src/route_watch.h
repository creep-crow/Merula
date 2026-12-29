// SPDX-License-Identifier: GPL-3.0-or-later
// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
#pragma once

#include <atomic>
#include <cstddef>
#include <cwchar>
#include <cwctype>

#ifdef _WIN32
#include <windows.h>
#endif

enum class RouteProcessKind {
  None,
  AppleMusic,
  FilmsTV,
};

static inline void route_watch_lowercase(wchar_t *s) {
  if (!s)
    return;
  for (wchar_t *p = s; *p; ++p)
    *p = static_cast<wchar_t>(towlower(*p));
}

static inline RouteProcessKind classify_route_process(const wchar_t *lower_image) {
  if (!lower_image || !lower_image[0])
    return RouteProcessKind::None;
  if (wcsstr(lower_image, L"\\windowsapps\\appleinc.applemusicwin_") &&
      wcsstr(lower_image, L"\\amplibraryagent.exe")) {
    return RouteProcessKind::AppleMusic;
  }
  if (wcsstr(lower_image, L"\\windowsapps\\microsoft.zunevideo_") &&
      wcsstr(lower_image, L"\\video.ui.exe")) {
    return RouteProcessKind::FilmsTV;
  }
  return RouteProcessKind::None;
}

static inline bool route_watch_parent_dir(const wchar_t *file_path,
                                          wchar_t *out_dir, size_t cap) {
  if (!file_path || !out_dir || cap < 4)
    return false;
  const wchar_t *slash = wcsrchr(file_path, L'\\');
  const wchar_t *other = wcsrchr(file_path, L'/');
  if (other && (!slash || other > slash))
    slash = other;
  if (!slash) {
    out_dir[0] = 0;
    return false;
  }
  size_t len = static_cast<size_t>(slash - file_path);
  if (len == 2 && file_path[1] == L':')
    ++len; // Keep trailing backslash for drive root (e.g. "C:\\").
  if (len == 0 || len >= cap) {
    out_dir[0] = 0;
    return false;
  }
  wmemcpy(out_dir, file_path, len);
  out_dir[len] = 0;
  return true;
}

#ifdef _WIN32
static inline bool route_watch_config_allows(
    RouteProcessKind kind, const wchar_t *config_path,
    std::atomic<size_t> *ini_read_count = nullptr) {
  if (kind == RouteProcessKind::None || !config_path || !config_path[0])
    return false;
  if (ini_read_count)
    ini_read_count->fetch_add(1, std::memory_order_relaxed);
  if (!GetPrivateProfileIntW(L"routing", L"enabled", 0, config_path))
    return false;
  if (ini_read_count)
    ini_read_count->fetch_add(1, std::memory_order_relaxed);
  if (kind == RouteProcessKind::AppleMusic) {
    return GetPrivateProfileIntW(L"routing", L"appleMusic", 0, config_path) !=
           0;
  }
  return GetPrivateProfileIntW(L"routing", L"filmsTV", 0, config_path) != 0;
}

template <typename FnCheckEnabled, typename FnOnDisabled>
static inline void run_route_watch_loop(HANDLE stop_event,
                                        const wchar_t *stage_dir,
                                        volatile LONG *running_flag,
                                        FnCheckEnabled &&check_enabled,
                                        FnOnDisabled &&on_disabled) {
  HANDLE dir_change = INVALID_HANDLE_VALUE;
  if (stage_dir && stage_dir[0]) {
    dir_change = FindFirstChangeNotificationW(
        stage_dir, FALSE,
        FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME |
            FILE_NOTIFY_CHANGE_SIZE);
  }
  while (InterlockedCompareExchange(running_flag, 0, 0)) {
    if (dir_change != INVALID_HANDLE_VALUE) {
      HANDLE handles[2] = {stop_event, dir_change};
      const DWORD wait = WaitForMultipleObjects(2, handles, FALSE, INFINITE);
      if (wait == WAIT_OBJECT_0) {
        break;
      }
      if (wait == WAIT_OBJECT_0 + 1) {
        if (!FindNextChangeNotification(dir_change)) {
          FindCloseChangeNotification(dir_change);
          dir_change = INVALID_HANDLE_VALUE;
        }
        if (!InterlockedCompareExchange(running_flag, 0, 0)) {
          break;
        }
        if (!check_enabled()) {
          if (on_disabled())
            break;
        }
        continue;
      }
      break;
    }
    const DWORD wait = WaitForSingleObject(stop_event, 500);
    if (wait == WAIT_OBJECT_0) {
      break;
    }
    if (!InterlockedCompareExchange(running_flag, 0, 0)) {
      break;
    }
    if (!check_enabled()) {
      if (on_disabled())
        break;
    }
  }
  if (dir_change != INVALID_HANDLE_VALUE) {
    FindCloseChangeNotification(dir_change);
  }
}
#endif
