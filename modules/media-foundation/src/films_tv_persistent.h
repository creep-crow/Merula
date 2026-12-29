// SPDX-License-Identifier: GPL-3.0-or-later
// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
#pragma once
#include <mfapi.h>
#include <mferror.h>
#include <mmdeviceapi.h>
#include <bcrypt.h>
#include <memory>
#include "mft_path_guard.h"

static const CLSID kMftClass = {
    0x173e4427,
    0x2284,
    0x4af4,
    {0x89, 0x30, 0xce, 0xef, 0x38, 0xef, 0x84, 0x25}};
static constexpr wchar_t kMftClassKey[] =
    L"SOFTWARE\\Classes\\CLSID\\{173E4427-2284-4AF4-8930-CEEF38EF8425}";
static constexpr wchar_t kMftInprocKey[] =
    L"SOFTWARE\\Classes\\CLSID\\{173E4427-2284-4AF4-8930-CEEF38EF8425}\\InprocServer32";

static inline bool hash_file_dual(BCRYPT_ALG_HANDLE alg,
                                  BCRYPT_HASH_HANDLE combined_hash,
                                  const std::wstring &path,
                                  std::array<uint8_t, 32> &out_file_digest) {
  BCRYPT_HASH_HANDLE file_hash = nullptr;
  if (!BCRYPT_SUCCESS(
          BCryptCreateHash(alg, &file_hash, nullptr, 0, nullptr, 0, 0))) {
    return false;
  }
  struct HashGuard {
    BCRYPT_HASH_HANDLE &h;
    ~HashGuard() {
      if (h)
        BCryptDestroyHash(h);
    }
  } guard{file_hash};

  mft_guard::ScopedHandle file(CreateFileW(path.c_str(), GENERIC_READ,
                                           FILE_SHARE_READ, nullptr,
                                           OPEN_EXISTING, 0, nullptr));
  if (!file.valid())
    return false;
  mft_guard::sha256_file_read_counter().fetch_add(1, std::memory_order_relaxed);
  BYTE bytes[65536];
  DWORD n = 0;
  do {
    if (!ReadFile(file.value, bytes, sizeof(bytes), &n, nullptr))
      return false;
    if (n) {
      if (!BCRYPT_SUCCESS(BCryptHashData(combined_hash, bytes, n, 0)))
        return false;
      if (!BCRYPT_SUCCESS(BCryptHashData(file_hash, bytes, n, 0)))
        return false;
    }
  } while (n);
  return BCRYPT_SUCCESS(BCryptFinishHash(
      file_hash, out_file_digest.data(),
      static_cast<ULONG>(out_file_digest.size()), 0));
}

static inline bool write_ini_if_changed(const wchar_t *section,
                                        const wchar_t *key,
                                        const wchar_t *value,
                                        const wchar_t *ini_path,
                                        size_t *writes_performed = nullptr) {
  static constexpr wchar_t kMissingSentinel[] = L"\x1F__MERULA_MISSING__\x1F";
  const size_t value_len = value ? wcslen(value) : 0;
  if (value && value_len < 2047) {
    wchar_t current[2048]{};
    GetPrivateProfileStringW(section, key, kMissingSentinel, current, 2048,
                             ini_path);
    if (wcscmp(current, value) == 0)
      return true;
  }
  if (!WritePrivateProfileStringW(section, key, value, ini_path))
    return false;
  if (writes_performed)
    ++(*writes_performed);
  return true;
}

static std::wstring route_mutex(const std::wstring &config) {
  unsigned long long hash = 1469598103934665603ull;
  for (wchar_t c : config) {
    hash ^= towlower(c);
    hash *= 1099511628211ull;
  }
  wchar_t name[128];
  swprintf(name, 128, L"Local\\Merula.FilmsTV.MFT.%016llx", hash);
  return name;
}

static bool is_legacy_localstate_mft_path(const std::wstring &dll_path,
                                          const std::wstring &local_app_data) {
  std::wstring canonical_dll;
  if (!mft_guard::canonicalize_lexical(dll_path, canonical_dll))
    return false;
  const wchar_t *legacy_suffixes[] = {
      L"\\Packages\\Microsoft.ZuneVideo_8wekyb3d8bbwe\\LocalState\\Merula-Mft",
      L"\\Packages\\Microsoft.ZuneVideo_8wekyb3d8bbwe\\LocalState\\NSP-Mft-FSA",
  };
  for (const wchar_t *suffix : legacy_suffixes) {
    std::wstring root;
    if (mft_guard::canonicalize_lexical(local_app_data + suffix, root) &&
        mft_guard::is_within_root_lexical(root, canonical_dll) &&
        canonical_dll.size() > root.size()) {
      return true;
    }
  }
  return false;
}

enum class RegisteredMftOrigin {
  Foreign,
  TrustedStaged,
  LegacyLocalState,
};

static RegisteredMftOrigin classify_registered_mft_path(
    const std::wstring &dll_path, const std::wstring &staging_root,
    const std::wstring &local_app_data) {
  if (!mft_guard::filename_equals_ci(dll_path, L"NspDolbyMft.dll"))
    return RegisteredMftOrigin::Foreign;
  std::wstring canonical_root, canonical_dll;
  if (mft_guard::canonicalize_lexical(staging_root, canonical_root) &&
      mft_guard::canonicalize_lexical(dll_path, canonical_dll) &&
      mft_guard::is_within_root_lexical(canonical_root, canonical_dll) &&
      canonical_dll.size() > canonical_root.size()) {
    return RegisteredMftOrigin::TrustedStaged;
  }
  if (!local_app_data.empty() &&
      is_legacy_localstate_mft_path(dll_path, local_app_data)) {
    return RegisteredMftOrigin::LegacyLocalState;
  }
  return RegisteredMftOrigin::Foreign;
}

static HRESULT unregister_mft_direct() {
  HRESULT hr = MFTUnregister(kMftClass);
  if (FAILED(hr) && hr != MF_E_NOT_FOUND &&
      hr != HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND) &&
      hr != HRESULT_FROM_WIN32(ERROR_PATH_NOT_FOUND)) {
    return hr;
  }
  const LSTATUS rc = RegDeleteTreeW(HKEY_LOCAL_MACHINE, kMftClassKey);
  if (rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND &&
      rc != ERROR_PATH_NOT_FOUND) {
    return HRESULT_FROM_WIN32(rc);
  }
  return S_OK;
}

static inline int stage_and_verify_binaries(
    const std::wstring &source_dir, const std::wstring &staging_root,
    const wchar_t *const *names, size_t count, bool enforce_acl,
    std::wstring &out_stage_dir,
    std::vector<std::array<uint8_t, 32>> *out_source_digests = nullptr) {
  BCRYPT_ALG_HANDLE alg = nullptr;
  BCRYPT_HASH_HANDLE hash = nullptr;
  if (!BCRYPT_SUCCESS(BCryptOpenAlgorithmProvider(
          &alg, BCRYPT_SHA256_ALGORITHM, nullptr, 0)))
    return 21;
  if (!BCRYPT_SUCCESS(
          BCryptCreateHash(alg, &hash, nullptr, 0, nullptr, 0, 0))) {
    BCryptCloseAlgorithmProvider(alg, 0);
    return 22;
  }
  std::vector<std::array<uint8_t, 32>> source_digests(count);
  bool valid = true;
  for (size_t i = 0; i < count; ++i)
    valid = valid && hash_file_dual(alg, hash, source_dir + L"\\" + names[i],
                                    source_digests[i]);
  BYTE digest[32]{};
  valid = valid && BCRYPT_SUCCESS(BCryptFinishHash(
                       hash, digest, static_cast<ULONG>(sizeof(digest)), 0));
  BCryptDestroyHash(hash);
  BCryptCloseAlgorithmProvider(alg, 0);
  if (!valid)
    return 23;

  wchar_t version[33]{};
  for (unsigned i = 0; i < 16; ++i)
    swprintf(version + i * 2, 3, L"%02x", digest[i]);

  if (!mft_guard::create_protected_staging_directory(staging_root, enforce_acl))
    return 24;

  std::wstring verified_root;
  if (!mft_guard::verify_path_under_trusted_root(
          staging_root, staging_root, true, enforce_acl, verified_root, true))
    return 39;

  const std::wstring stage = verified_root + L"\\" + version;
  if (!mft_guard::create_protected_staging_directory(stage, enforce_acl))
    return 25;

  std::wstring verified_stage;
  if (!mft_guard::verify_path_under_trusted_root(verified_root, stage, true,
                                                 enforce_acl, verified_stage))
    return 39;

  for (size_t i = 0; i < count; ++i) {
    const std::wstring src = source_dir + L"\\" + names[i];
    const std::wstring target = verified_stage + L"\\" + names[i];
    if (GetFileAttributesW(target.c_str()) == INVALID_FILE_ATTRIBUTES) {
      if (!mft_guard::copy_file_with_protected_acl(src, target, enforce_acl))
        return 26;
    }
    std::wstring verified_target;
    if (!mft_guard::verify_path_under_trusted_root(
            verified_root, target, false, enforce_acl, verified_target))
      return 39;
    if (!mft_guard::verify_protected_staging_policy(verified_target, false,
                                                    enforce_acl))
      return 39;
    if (!mft_guard::verify_file_sha256_digest(verified_target,
                                              source_digests[i]))
      return 40;
  }

  out_stage_dir = std::move(verified_stage);
  if (out_source_digests)
    *out_source_digests = std::move(source_digests);
  return 0;
}

static inline int disable_persistent_route() {
  std::wstring staging_root;
  if (!mft_guard::trusted_staging_root(staging_root))
    return 20;
  std::wstring local_app_data;
  mft_guard::get_env_dir(L"LOCALAPPDATA", local_app_data);

  wchar_t path[32768]{};
  DWORD bytes = sizeof(path);
  const LSTATUS rc = RegGetValueW(HKEY_LOCAL_MACHINE, kMftInprocKey, nullptr,
                                  RRF_RT_REG_SZ, nullptr, path, &bytes);
  if (rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND)
    return 0;
  if (rc != ERROR_SUCCESS)
    return 30;

  const std::wstring dll = path;
  const auto origin =
      classify_registered_mft_path(dll, staging_root, local_app_data);
  if (origin == RegisteredMftOrigin::Foreign)
    return 0;

  if (origin == RegisteredMftOrigin::TrustedStaged) {
    const auto slash = dll.find_last_of(L'\\');
    if (slash != dll.npos) {
      const std::wstring config = dll.substr(0, slash + 1) + L"merula-mft.ini";
      std::wstring verified_config;
      const bool enforce_acl = mft_guard::is_process_elevated();
      if (mft_guard::verify_path_under_trusted_root(
              staging_root, config, false, enforce_acl, verified_config)) {
        if (!write_ini_if_changed(L"routing", L"enabled", L"0",
                                  verified_config.c_str()))
          return 29;
        const auto mutex_name = route_mutex(verified_config);
        mft_guard::ScopedHandle watch(
            OpenMutexW(SYNCHRONIZE, FALSE, mutex_name.c_str()));
        if (watch.valid()) {
          const DWORD wait = WaitForSingleObject(watch.value, 15000);
          if (wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED)
            return 38;
        }
      }
    }
  }

  // Never call LoadLibraryExW on previously registered DLLs (especially legacy
  // %LOCALAPPDATA% paths); unregister directly via MFTUnregister + RegDeleteTreeW.
  HRESULT init = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  if (FAILED(init))
    return 27;
  const HRESULT hr = unregister_mft_direct();
  CoUninitialize();
  return FAILED(hr) ? 32 : 0;
}

// Called by FSA automatically. Reuses the existing native watch implementation;
// no script, service, task, decoder shortcut or default-device change.
static inline int ensure_films_tv() {
  std::wstring source, vendor_root, home, log_root;
  if (!mft_guard::current_exe_dir(source) ||
      !mft_guard::trusted_staging_vendor_root(vendor_root) ||
      !mft_guard::trusted_staging_root(home) ||
      !mft_guard::trusted_log_root(log_root))
    return 20;

  const bool enforce_acl = mft_guard::is_process_elevated();
  if (!mft_guard::verify_scheduler_parent(vendor_root))
    return 24;

  const wchar_t *names[] = {L"NspDolbyMft.dll", L"nsp_mf_decoder.dll",
                            L"libunwind.dll", L"NspMftRoute.dll",
                            L"MerulaMftRouteControl.exe"};
  std::wstring stage;
  std::vector<std::array<uint8_t, 32>> source_digests;
  const int stage_rc = stage_and_verify_binaries(
      source, home, names, 5, enforce_acl, stage, &source_digests);
  if (stage_rc != 0)
    return stage_rc;

  HRESULT co = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  if (FAILED(co))
    return 27;
  IMMDeviceEnumerator *enumerator = nullptr;
  IMMDevice *device = nullptr;
  LPWSTR id = nullptr;
  HRESULT hr = CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr,
                                CLSCTX_ALL, IID_PPV_ARGS(&enumerator));
  if (SUCCEEDED(hr))
    hr = enumerator->GetDefaultAudioEndpoint(eRender, eMultimedia, &device);
  if (SUCCEEDED(hr))
    hr = device->GetId(&id);
  std::wstring endpoint = id ? id : L"";
  if (id)
    CoTaskMemFree(id);
  if (device)
    device->Release();
  if (enumerator)
    enumerator->Release();
  if (FAILED(hr)) {
    CoUninitialize();
    return 28;
  }

  const std::wstring config = stage + L"\\merula-mft.ini";
  std::wstring verified_config;
  if (GetFileAttributesW(config.c_str()) == INVALID_FILE_ATTRIBUTES) {
    if (!mft_guard::create_protected_staging_file(config, enforce_acl)) {
      CoUninitialize();
      return 29;
    }
  }
  if (!mft_guard::verify_path_under_trusted_root(home, config, false,
                                                 enforce_acl, verified_config) ||
      !mft_guard::verify_protected_staging_policy(verified_config, false,
                                                  enforce_acl)) {
    CoUninitialize();
    return 39;
  }
  const auto write = [&](const wchar_t *section, const wchar_t *key,
                         const wchar_t *value) {
    return write_ini_if_changed(section, key, value, verified_config.c_str());
  };
  const bool valid =
      write(L"testing", L"pcmPreview", L"0") &&
      write(L"diagnostics", L"trace", L"0") &&
      write(L"spatial", L"enabled", L"1") &&
      write(L"spatial", L"asynchronous", L"1") &&
      write(L"spatial", L"endpoint", endpoint.c_str()) &&
      write(L"routing", L"enabled", L"1") &&
      write(L"routing", L"filmsTV", L"1") &&
      write(L"routing", L"appleMusic", L"1") &&
      write(L"routing", L"hookEnumeration", L"1") &&
      write(L"routing", L"hookAppleMusic", L"1") &&
      write(L"routing", L"hookFilmsTV", L"0") &&
      write(L"routing", L"bindSessionClock", L"1");
  if (!valid ||
      !mft_guard::verify_path_under_trusted_root(home, config, false,
                                                 enforce_acl, verified_config) ||
      !mft_guard::verify_protected_staging_policy(verified_config, false,
                                                  enforce_acl)) {
    CoUninitialize();
    return 29;
  }

  HKEY registry = nullptr;
  wchar_t registered[32768]{};
  DWORD bytes = sizeof(registered), type = 0;
  if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, kMftInprocKey, 0,
                    KEY_READ | KEY_WOW64_64KEY, &registry) == ERROR_SUCCESS) {
    LSTATUS rc =
        RegQueryValueExW(registry, nullptr, nullptr, &type,
                         reinterpret_cast<BYTE *>(registered), &bytes);
    RegCloseKey(registry);
    if (rc != ERROR_SUCCESS || type != REG_SZ) {
      CoUninitialize();
      return 30;
    }
  }

  std::wstring verified_target;
  const std::wstring target = stage + L"\\NspDolbyMft.dll";
  if (!mft_guard::verify_path_under_trusted_root(home, target, false,
                                                 enforce_acl, verified_target)) {
    CoUninitialize();
    return 40;
  }

  if (*registered && _wcsicmp(registered, verified_target.c_str())) {
    std::wstring local_app_data;
    mft_guard::get_env_dir(L"LOCALAPPDATA", local_app_data);
    const auto origin =
        classify_registered_mft_path(registered, home, local_app_data);
    if (origin == RegisteredMftOrigin::Foreign) {
      CoUninitialize();
      return 31;
    }
    if (origin == RegisteredMftOrigin::TrustedStaged) {
      std::wstring old_config = registered;
      const auto old_slash = old_config.find_last_of(L'\\');
      if (old_slash != old_config.npos) {
        old_config.resize(old_slash);
        old_config += L"\\merula-mft.ini";
        std::wstring verified_old_config;
        if (mft_guard::verify_path_under_trusted_root(
                home, old_config, false, enforce_acl, verified_old_config)) {
          WritePrivateProfileStringW(L"routing", L"enabled", L"0",
                                     verified_old_config.c_str());
        }
      }
    }
    // Unregister previous/legacy CLSID directly without loading the old DLL.
    hr = unregister_mft_direct();
    if (FAILED(hr)) {
      CoUninitialize();
      return 32;
    }
  }

  if (!*registered || _wcsicmp(registered, verified_target.c_str())) {
    HMODULE module = LoadLibraryExW(
        verified_target.c_str(), nullptr,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    auto reg = module ? reinterpret_cast<HRESULT(WINAPI *)()>(
                            GetProcAddress(module, "DllRegisterServer"))
                      : nullptr;
    hr = reg ? reg() : E_FAIL;
    if (module)
      FreeLibrary(module);
    if (FAILED(hr)) {
      CoUninitialize();
      return 33;
    }
  }
  CoUninitialize();

  const std::wstring name = route_mutex(verified_config);
  mft_guard::ScopedHandle existing(
      OpenMutexW(SYNCHRONIZE, FALSE, name.c_str()));
  if (existing.valid())
    return 0;

  std::wstring verified_exe;
  const std::wstring exe = stage + L"\\MerulaMftRouteControl.exe";
  if (!mft_guard::verify_path_under_trusted_root(home, exe, false, enforce_acl,
                                                 verified_exe) ||
      source_digests.size() < 5 ||
      !mft_guard::verify_file_sha256_digest(verified_exe, source_digests[4]))
    return 40;

  // Store runtime log in an Administrator-protected log directory under
  // %ProgramData%\Merula\MftRuntime\Logs and validate the opened handle
  // before passing it to the elevated watcher process.
  mft_guard::ScopedHandle log;
  if (!mft_guard::open_protected_log_file(home, log_root, L"route-watch.jsonl",
                                          enforce_acl, log.value) ||
      !log.valid())
    return 37;

  std::wstring command =
      L"\"" + verified_exe + L"\" watch \"" + verified_config + L"\"";
  STARTUPINFOW startup{};
  startup.cb = sizeof(startup);
  PROCESS_INFORMATION child{};
  startup.dwFlags |= STARTF_USESTDHANDLES;
  startup.hStdOutput = log.value;
  startup.hStdError = log.value;
  if (!CreateProcessW(verified_exe.c_str(), command.data(), nullptr, nullptr,
                      TRUE, CREATE_NO_WINDOW, nullptr, stage.c_str(), &startup,
                      &child))
    return 34;
  CloseHandle(child.hThread);
  mft_guard::ScopedHandle process(child.hProcess);
  for (unsigned attempt = 0; attempt < 100; ++attempt) {
    mft_guard::ScopedHandle guard(
        OpenMutexW(SYNCHRONIZE, FALSE, name.c_str()));
    if (guard.valid())
      return 0;
    if (WaitForSingleObject(process.value, 20) == WAIT_OBJECT_0)
      return 35;
  }
  return 36;
}
