// SPDX-License-Identifier: GPL-3.0-or-later
// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
#include "../../../work/minhook/include/MinHook.h"
#include "decoder.h"
#include "route_watch.h"
#include <cwctype>
#include <initializer_list>
static IClassFactory *factory = nullptr;
static HMODULE mft = nullptr;
static void *target = nullptr;
static bool registered = false, created = false, hooked = false,
            ownsEngine = false;
static volatile LONG callbacks = 0, running = 0;
static HANDLE watcher = nullptr;
static HANDLE stopEvent = nullptr;
static wchar_t cachedImage[32768]{};
static wchar_t cachedConfig[32768]{};
static wchar_t cachedStageDir[32768]{};
static RouteProcessKind cachedKind = RouteProcessKind::None;
static bool pathsCached = false;
static SRWLOCK control = SRWLOCK_INIT;
using EnumFn = HRESULT(WINAPI *)(GUID, UINT32, const MFT_REGISTER_TYPE_INFO *,
                                 const MFT_REGISTER_TYPE_INFO *,
                                 IMFActivate ***, UINT32 *);
static EnumFn enumerateOriginal = nullptr;
#include "session_clock_route.h"
static void cacheProcessPaths() {
  if (pathsCached)
    return;
  cachedImage[0] = 0;
  GetModuleFileNameW(nullptr, cachedImage, 32768);
  route_watch_lowercase(cachedImage);
  cachedKind = classify_route_process(cachedImage);
  cachedConfig[0] = 0;
  sibling(cachedConfig, L"merula-mft.ini");
  route_watch_parent_dir(cachedConfig, cachedStageDir, 32768);
  pathsCached = true;
}
static bool matchesProcess() {
  return route_watch_config_allows(cachedKind, cachedConfig);
}
static HRESULT WINAPI enumerate(GUID category, UINT32 flags,
                                const MFT_REGISTER_TYPE_INFO *input,
                                const MFT_REGISTER_TYPE_INFO *output,
                                IMFActivate ***items, UINT32 *count) {
  InterlockedIncrement(&callbacks);
  bool match = category == MFT_CATEGORY_AUDIO_DECODER &&
               (!input || (input->guidMajorType == MFMediaType_Audio &&
                           (input->guidSubtype == MFAudioFormat_Dolby_DDPlus ||
                            input->guidSubtype == TrueHD ||
                            input->guidSubtype == MFAudioFormat_Dolby_AC3))) &&
               (!output || (output->guidMajorType == MFMediaType_Audio &&
                            (output->guidSubtype == MFAudioFormat_PCM ||
                             output->guidSubtype == MFAudioFormat_Float)));
  HRESULT hr = enumerateOriginal(
      category,
      match ? flags | MFT_ENUM_FLAG_LOCALMFT |
                  (configuredAsync() ? MFT_ENUM_FLAG_ASYNCMFT : 0)
            : flags,
      input, output, items, count);
  if (match && SUCCEEDED(hr) && items && count) {
    for (UINT32 i = 0; i < *count; i++) {
      GUID cls{};
      auto *activation = (*items)[i];
      if (SUCCEEDED(activation->GetGUID(MFT_TRANSFORM_CLSID_Attribute, &cls)) &&
          cls == Class) {
        activation->SetString(MFT_FRIENDLY_NAME_Attribute, FriendlyName);
        if (i) {
          auto *own = activation;
          memmove(*items + 1, *items, i * sizeof(IMFActivate *));
          (*items)[0] = own;
        }
        break;
      }
    }
  }
  InterlockedDecrement(&callbacks);
  return hr;
}
static HRESULT stopInternal() {
  AcquireSRWLockExclusive(&control);
  HRESULT hr = S_OK;
  disableClockRouting();
  if (hooked) {
    if (MH_DisableHook(target) != MH_OK) {
      ReleaseSRWLockExclusive(&control);
      return E_FAIL;
    }
    hooked = false;
  }
  ULONGLONG end = GetTickCount64() + 2000;
  while (callbacks && GetTickCount64() < end)
    Sleep(1);
  if (callbacks) {
    ReleaseSRWLockExclusive(&control);
    return HRESULT_FROM_WIN32(ERROR_BUSY);
  }
  if (registered) {
    hr = MFTUnregisterLocalByCLSID(Class);
    if (FAILED(hr)) {
      ReleaseSRWLockExclusive(&control);
      return hr;
    }
    registered = false;
  }
  if (created) {
    if (MH_RemoveHook(target) != MH_OK) {
      ReleaseSRWLockExclusive(&control);
      return E_FAIL;
    }
    created = false;
  }
  removeClockRouting();
  if (ownsEngine) {
    MH_Uninitialize();
    ownsEngine = false;
  }
  if (factory) {
    factory->Release();
    factory = nullptr;
  }
  if (mft) {
    auto unload = (HRESULT(WINAPI *)())GetProcAddress(mft, "DllCanUnloadNow");
    if (unload && unload() == S_OK) {
      FreeLibrary(mft);
      mft = nullptr;
    }
  }
  InterlockedExchange(&running, 0);
  if (stopEvent)
    SetEvent(stopEvent);
  ReleaseSRWLockExclusive(&control);
  return hr;
}
static DWORD WINAPI watch(LPVOID) {
  HRESULT co = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  run_route_watch_loop(
      stopEvent, cachedStageDir, &running,
      []() { return matchesProcess(); },
      []() { return SUCCEEDED(stopInternal()); });
  if (SUCCEEDED(co))
    CoUninitialize();
  return 0;
}
extern "C" __declspec(dllexport) DWORD WINAPI NspRouteStopThread(LPVOID) {
  HRESULT hr = stopInternal();
  if (watcher) {
    if (WaitForSingleObject(watcher, 3000) != WAIT_OBJECT_0)
      return HRESULT_FROM_WIN32(ERROR_BUSY);
    CloseHandle(watcher);
    watcher = nullptr;
  }
  if (stopEvent) {
    CloseHandle(stopEvent);
    stopEvent = nullptr;
  }
  return hr;
}
extern "C" __declspec(dllexport) DWORD WINAPI NspRouteStatusThread(LPVOID) {
  return (running ? 1 : 0) | (hooked ? 2 : 0) | (registered ? 4 : 0) |
         (mft ? 8 : 0);
}
extern "C" __declspec(dllexport) DWORD WINAPI NspRouteStartThread(LPVOID) {
  AcquireSRWLockExclusive(&control);
  cacheProcessPaths();
  if (!matchesProcess()) {
    ReleaseSRWLockExclusive(&control);
    return E_ACCESSDENIED;
  }
  if (running || created || registered) {
    ReleaseSRWLockExclusive(&control);
    return S_FALSE;
  }
  if (watcher) {
    WaitForSingleObject(watcher, 3000);
    CloseHandle(watcher);
    watcher = nullptr;
  }
  if (stopEvent) {
    CloseHandle(stopEvent);
    stopEvent = nullptr;
  }
  HRESULT co = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  if (FAILED(co)) {
    ReleaseSRWLockExclusive(&control);
    return co;
  }
  wchar_t path[32768];
  sibling(path, L"NspDolbyMft.dll");
  mft = LoadLibraryExW(path, nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
  HRESULT hr = mft ? S_OK : HRESULT_FROM_WIN32(GetLastError());
  auto get =
      mft ? reinterpret_cast<HRESULT(WINAPI *)(REFCLSID, REFIID, void **)>(
                GetProcAddress(mft, "DllGetClassObject"))
          : nullptr;
  if (SUCCEEDED(hr))
    hr = get ? get(Class, IID_IClassFactory, (void **)&factory) : E_NOINTERFACE;
  if (SUCCEEDED(hr)) {
    MFT_REGISTER_TYPE_INFO in[] = {{MFMediaType_Audio,
                                    MFAudioFormat_Dolby_DDPlus},
                                   {MFMediaType_Audio, TrueHD},
                                   {MFMediaType_Audio,
                                    MFAudioFormat_Dolby_AC3}},
                           out[] = {{MFMediaType_Audio, MFAudioFormat_PCM},
                                    {MFMediaType_Audio, MFAudioFormat_Float}};
    hr = MFTRegisterLocalByCLSID(
        Class, MFT_CATEGORY_AUDIO_DECODER, FriendlyName,
        (configuredAsync() ? MFT_ENUM_FLAG_ASYNCMFT : MFT_ENUM_FLAG_SYNCMFT), 3,
        in, 2, out);
    registered = SUCCEEDED(hr);
  }
  bool useHook =
      GetPrivateProfileIntW(L"routing", L"hookEnumeration", 0, cachedConfig) !=
      0;
  bool films = cachedKind == RouteProcessKind::FilmsTV;
  if (useHook)
    useHook = GetPrivateProfileIntW(L"routing",
                                    films ? L"hookFilmsTV" : L"hookAppleMusic",
                                    films ? 0 : 1, cachedConfig) != 0;
  bool useClock =
      GetPrivateProfileIntW(L"routing", L"bindSessionClock", 0, cachedConfig) !=
      0;
  // CLSID registration retains a stable identity for targeted candidate
  // ordering.
  if (SUCCEEDED(hr) && (useHook || useClock)) {
    auto status = MH_Initialize();
    ownsEngine = status == MH_OK;
    if (status != MH_OK && status != MH_ERROR_ALREADY_INITIALIZED)
      hr = E_FAIL;
  }
  if (SUCCEEDED(hr) && useHook) {
    target =
        (void *)GetProcAddress(GetModuleHandleW(L"mfplat.dll"), "MFTEnumEx");
    if (!target || MH_CreateHook(target, (void *)&enumerate,
                                 (void **)&enumerateOriginal) != MH_OK)
      hr = E_FAIL;
    else
      created = true;
  }
  if (SUCCEEDED(hr) && useHook) {
    if (MH_EnableHook(target) != MH_OK)
      hr = E_FAIL;
    else
      hooked = true;
  }
  if (SUCCEEDED(hr) && useClock)
    hr = startClockRouting();
  if (SUCCEEDED(hr)) {
    stopEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!stopEvent) {
      hr = HRESULT_FROM_WIN32(GetLastError());
    } else {
      InterlockedExchange(&running, 1);
      watcher = CreateThread(nullptr, 0, watch, nullptr, 0, nullptr);
      if (!watcher) {
        InterlockedExchange(&running, 0);
        CloseHandle(stopEvent);
        stopEvent = nullptr;
        hr = HRESULT_FROM_WIN32(GetLastError());
      }
    }
  }
  CoUninitialize();
  ReleaseSRWLockExclusive(&control);
  if (FAILED(hr)) {
    stopInternal();
    if (!watcher && stopEvent) {
      CloseHandle(stopEvent);
      stopEvent = nullptr;
    }
  }
  return hr;
}
BOOL WINAPI DllMain(HINSTANCE h, DWORD why, LPVOID) {
  if (why == DLL_PROCESS_ATTACH) {
    module = h;
    DisableThreadLibraryCalls(h);
  }
  return TRUE;
}
