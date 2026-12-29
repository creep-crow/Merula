// SPDX-License-Identifier: GPL-3.0-or-later
// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
#include "route_watch.h"
#include <atomic>
#include <cassert>
#include <cstdio>
#include <string>

static void test_allowlist_and_path_helpers() {
  wchar_t apple[] =
      L"C:\\Program Files\\WindowsApps\\AppleInc.AppleMusicWin_1.0\\AMPLibraryAgent.exe";
  route_watch_lowercase(apple);
  assert(classify_route_process(apple) == RouteProcessKind::AppleMusic);

  wchar_t films[] =
      L"C:\\Program Files\\WindowsApps\\Microsoft.ZuneVideo_10.0\\Video.UI.exe";
  route_watch_lowercase(films);
  assert(classify_route_process(films) == RouteProcessKind::FilmsTV);

  wchar_t other[] = L"C:\\Windows\\System32\\notepad.exe";
  route_watch_lowercase(other);
  assert(classify_route_process(other) == RouteProcessKind::None);

  wchar_t spoof[] = L"C:\\Temp\\AMPLibraryAgent.exe";
  route_watch_lowercase(spoof);
  assert(classify_route_process(spoof) == RouteProcessKind::None);

  wchar_t dir[512]{};
  assert(route_watch_parent_dir(
      L"C:\\ProgramData\\Merula\\MftRuntime\\abc123\\merula-mft.ini", dir, 512));
  assert(wcscmp(dir, L"C:\\ProgramData\\Merula\\MftRuntime\\abc123") == 0);
  assert(route_watch_parent_dir(L"C:\\merula-mft.ini", dir, 512));
  assert(wcscmp(dir, L"C:\\") == 0);
}

#ifdef _WIN32
struct WatchTestContext {
  HANDLE stop_event = nullptr;
  std::wstring stage_dir;
  std::wstring ini_path;
  volatile LONG running = 1;
  std::atomic<size_t> ini_reads{0};
  std::atomic<size_t> stop_callbacks{0};
};

static DWORD WINAPI watch_test_thread(LPVOID param) {
  auto *ctx = static_cast<WatchTestContext *>(param);
  run_route_watch_loop(
      ctx->stop_event, ctx->stage_dir.c_str(), &ctx->running,
      [ctx]() {
        return route_watch_config_allows(RouteProcessKind::AppleMusic,
                                         ctx->ini_path.c_str(),
                                         &ctx->ini_reads);
      },
      [ctx]() {
        ctx->stop_callbacks.fetch_add(1, std::memory_order_relaxed);
        InterlockedExchange(&ctx->running, 0);
        SetEvent(ctx->stop_event);
        return true;
      });
  return 0;
}

static void test_windows_event_driven_watch() {
  wchar_t temp_root[32768]{};
  const DWORD n = GetTempPathW(32768, temp_root);
  assert(n > 0 && n < 32768);
  const std::wstring dir = std::wstring(temp_root) + L"merula-route-watch-" +
                           std::to_wstring(GetCurrentProcessId());
  CreateDirectoryW(dir.c_str(), nullptr);
  const std::wstring ini = dir + L"\\merula-mft.ini";
  assert(WritePrivateProfileStringW(L"routing", L"enabled", L"1", ini.c_str()));
  assert(
      WritePrivateProfileStringW(L"routing", L"appleMusic", L"1", ini.c_str()));

  // 1. Steady state performs zero INI reads; flipping routing.enabled=0 reacts immediately.
  {
    WatchTestContext ctx;
    ctx.stop_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    assert(ctx.stop_event != nullptr);
    ctx.stage_dir = dir;
    ctx.ini_path = ini;

    HANDLE thread =
        CreateThread(nullptr, 0, watch_test_thread, &ctx, 0, nullptr);
    assert(thread != nullptr);

    Sleep(600);
    assert(ctx.ini_reads.load(std::memory_order_relaxed) == 0);
    assert(ctx.stop_callbacks.load(std::memory_order_relaxed) == 0);

    const ULONGLONG flip_start = GetTickCount64();
    assert(
        WritePrivateProfileStringW(L"routing", L"enabled", L"0", ini.c_str()));
    assert(WaitForSingleObject(thread, 2000) == WAIT_OBJECT_0);
    const ULONGLONG flip_elapsed = GetTickCount64() - flip_start;
    assert(flip_elapsed < 2000);
    assert(ctx.stop_callbacks.load(std::memory_order_relaxed) == 1);
    assert(ctx.ini_reads.load(std::memory_order_relaxed) >= 1);

    CloseHandle(thread);
    CloseHandle(ctx.stop_event);
  }

  // 2. NspRouteStopThread path (signaling stopEvent) exits promptly with zero INI reads.
  assert(WritePrivateProfileStringW(L"routing", L"enabled", L"1", ini.c_str()));
  {
    WatchTestContext ctx;
    ctx.stop_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    assert(ctx.stop_event != nullptr);
    ctx.stage_dir = dir;
    ctx.ini_path = ini;

    HANDLE thread =
        CreateThread(nullptr, 0, watch_test_thread, &ctx, 0, nullptr);
    assert(thread != nullptr);

    Sleep(300);
    assert(ctx.ini_reads.load(std::memory_order_relaxed) == 0);

    const ULONGLONG stop_start = GetTickCount64();
    InterlockedExchange(&ctx.running, 0);
    SetEvent(ctx.stop_event);
    assert(WaitForSingleObject(thread, 3000) == WAIT_OBJECT_0);
    const ULONGLONG stop_elapsed = GetTickCount64() - stop_start;
    assert(stop_elapsed < 1000);
    assert(ctx.ini_reads.load(std::memory_order_relaxed) == 0);
    assert(ctx.stop_callbacks.load(std::memory_order_relaxed) == 0);

    CloseHandle(thread);
    CloseHandle(ctx.stop_event);
  }

  DeleteFileW(ini.c_str());
  RemoveDirectoryW(dir.c_str());
}
#endif

int main() {
  test_allowlist_and_path_helpers();
#ifdef _WIN32
  test_windows_event_driven_watch();
#endif
  std::printf("route_watch_test: PASS\n");
  return 0;
}
