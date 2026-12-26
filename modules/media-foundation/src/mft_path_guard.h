// SPDX-License-Identifier: GPL-3.0-or-later
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#pragma once

#include <array>
#include <cstdint>
#include <cstring>
#include <cwctype>
#include <string>
#include <vector>

#ifdef _WIN32
#include <aclapi.h>
#include <wincrypt.h>
#include <windows.h>
#endif

namespace mft_guard {

inline bool is_ascii_alpha(wchar_t c) {
  return (c >= L'A' && c <= L'Z') || (c >= L'a' && c <= L'z');
}

inline wchar_t ascii_upper(wchar_t c) {
  return (c >= L'a' && c <= L'z') ? static_cast<wchar_t>(c - L'a' + L'A') : c;
}

inline wchar_t ascii_lower(wchar_t c) {
  return (c >= L'A' && c <= L'Z') ? static_cast<wchar_t>(c - L'A' + L'a') : c;
}

inline bool iequals_ascii(const std::wstring &a, const std::wstring &b) {
  if (a.size() != b.size())
    return false;
  for (size_t i = 0; i < a.size(); ++i) {
    if (ascii_lower(a[i]) != ascii_lower(b[i]))
      return false;
  }
  return true;
}

inline bool starts_with_iequals(const std::wstring &text,
                                const std::wstring &prefix) {
  if (text.size() < prefix.size())
    return false;
  for (size_t i = 0; i < prefix.size(); ++i) {
    if (ascii_lower(text[i]) != ascii_lower(prefix[i]))
      return false;
  }
  return true;
}

/// Returns true iff `path` begins with a Windows drive-letter root (`X:\` or `X:/`).
inline bool is_windows_drive_absolute(const std::wstring &path) {
  return path.size() >= 3 && is_ascii_alpha(path[0]) && path[1] == L':' &&
         (path[2] == L'\\' || path[2] == L'/');
}

/// Validates that `path` is a safe local Windows drive-letter absolute path:
/// - length in 3..=1024, no embedded NULs
/// - drive-letter absolute (rejects relative paths, UNC `\\server\share`, device `\\?\` / `\\.\`)
/// - no `.` or `..` traversal segments
/// - no Alternate Data Streams (`:` after index 1)
inline bool validate_safe_drive_path(const std::wstring &path) {
  if (path.size() < 3 || path.size() > 1024)
    return false;
  if (path.find(L'\0') != std::wstring::npos)
    return false;
  if (!is_windows_drive_absolute(path))
    return false;
  if (path.find(L':', 2) != std::wstring::npos)
    return false;

  size_t i = 2;
  while (i < path.size()) {
    while (i < path.size() && (path[i] == L'\\' || path[i] == L'/'))
      ++i;
    if (i >= path.size())
      break;
    size_t start = i;
    while (i < path.size() && path[i] != L'\\' && path[i] != L'/')
      ++i;
    size_t len = i - start;
    if ((len == 1 && path[start] == L'.') ||
        (len == 2 && path[start] == L'.' && path[start + 1] == L'.')) {
      return false;
    }
  }
  return true;
}

/// Normalizes a safe Windows drive-letter absolute path to `X:\a\b\c` form.
inline bool canonicalize_lexical(const std::wstring &path, std::wstring &out) {
  if (!validate_safe_drive_path(path))
    return false;
  out.clear();
  out.reserve(path.size());
  out.push_back(ascii_upper(path[0]));
  out.push_back(L':');
  out.push_back(L'\\');

  size_t i = 2;
  bool first = true;
  while (i < path.size()) {
    while (i < path.size() && (path[i] == L'\\' || path[i] == L'/'))
      ++i;
    if (i >= path.size())
      break;
    size_t start = i;
    while (i < path.size() && path[i] != L'\\' && path[i] != L'/')
      ++i;
    if (!first)
      out.push_back(L'\\');
    first = false;
    out.append(path, start, i - start);
  }
  return true;
}

/// Case-insensitive Windows prefix containment check with path-separator boundary.
/// Both `canonical_root` and `canonical_candidate` must be normalized `X:\...` paths.
inline bool is_within_root_lexical(const std::wstring &canonical_root,
                                   const std::wstring &canonical_candidate) {
  if (canonical_root.empty() ||
      canonical_candidate.size() < canonical_root.size())
    return false;
  if (!starts_with_iequals(canonical_candidate, canonical_root))
    return false;
  if (canonical_candidate.size() == canonical_root.size())
    return true;
  if (canonical_root.back() == L'\\')
    return true;
  return canonical_candidate[canonical_root.size()] == L'\\';
}

/// Strips `\\?\` prefix returned by `GetFinalPathNameByHandleW` and rejects `\\?\UNC\`.
inline bool strip_extended_prefix(const std::wstring &final_path,
                                  std::wstring &out) {
  if (starts_with_iequals(final_path, L"\\\\?\\UNC\\"))
    return false;
  if (starts_with_iequals(final_path, L"\\\\?\\")) {
    std::wstring stripped = final_path.substr(4);
    if (!is_windows_drive_absolute(stripped))
      return false;
    out = std::move(stripped);
    return true;
  }
  if (!is_windows_drive_absolute(final_path))
    return false;
  out = final_path;
  return true;
}

inline bool parent_dir_windows(const std::wstring &path, std::wstring &out) {
  if (path.size() <= 3)
    return false;
  const auto idx = path.find_last_of(L'\\');
  if (idx == std::wstring::npos)
    return false;
  if (idx <= 2) {
    out = path.substr(0, 3);
    return true;
  }
  out = path.substr(0, idx);
  return true;
}

inline bool filename_equals_ci(const std::wstring &path,
                               const wchar_t *expected_name) {
  const auto slash = path.find_last_of(L"\\/");
  if (slash == std::wstring::npos || slash + 1 >= path.size())
    return false;
  return iequals_ascii(path.substr(slash + 1), expected_name);
}

#ifdef _WIN32

struct ScopedHandle {
  HANDLE value = INVALID_HANDLE_VALUE;
  ScopedHandle() = default;
  explicit ScopedHandle(HANDLE h) : value(h) {}
  ~ScopedHandle() {
    if (value && value != INVALID_HANDLE_VALUE)
      CloseHandle(value);
  }
  ScopedHandle(const ScopedHandle &) = delete;
  ScopedHandle &operator=(const ScopedHandle &) = delete;
  bool valid() const { return value && value != INVALID_HANDLE_VALUE; }
};

inline bool is_process_elevated() {
  HANDLE raw_token = nullptr;
  if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw_token) ||
      !raw_token) {
    return true; // Fail closed when elevation state cannot be determined.
  }
  ScopedHandle token(raw_token);
  TOKEN_ELEVATION elevation{};
  DWORD size = 0;
  if (!GetTokenInformation(token.value, TokenElevation, &elevation,
                           sizeof(elevation), &size)) {
    return true;
  }
  return elevation.TokenIsElevated != 0;
}

inline bool is_trusted_admin_or_system_sid(PSID sid) {
  if (!sid || !IsValidSid(sid))
    return false;

  BYTE admin_sid[SECURITY_MAX_SID_SIZE]{};
  DWORD admin_size = sizeof(admin_sid);
  if (CreateWellKnownSid(WinBuiltinAdministratorsSid, nullptr, admin_sid,
                         &admin_size) &&
      EqualSid(sid, admin_sid)) {
    return true;
  }

  BYTE system_sid[SECURITY_MAX_SID_SIZE]{};
  DWORD system_size = sizeof(system_sid);
  if (CreateWellKnownSid(WinLocalSystemSid, nullptr, system_sid,
                         &system_size) &&
      EqualSid(sid, system_sid)) {
    return true;
  }

  // NT SERVICE\TrustedInstaller
  // (S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464)
  SID_IDENTIFIER_AUTHORITY nt_authority = SECURITY_NT_AUTHORITY;
  PSID ti_sid = nullptr;
  if (AllocateAndInitializeSid(&nt_authority, 6, 80, 956008885u, 3418522649u,
                               1831038044u, 1853292631u, 2271478464u, 0, 0,
                               &ti_sid) &&
      ti_sid) {
    const bool match = EqualSid(sid, ti_sid) != FALSE;
    FreeSid(ti_sid);
    if (match)
      return true;
  }
  return false;
}

inline bool is_creator_owner_sid(PSID sid) {
  if (!sid || !IsValidSid(sid))
    return false;
  BYTE creator_sid[SECURITY_MAX_SID_SIZE]{};
  DWORD creator_size = sizeof(creator_sid);
  return CreateWellKnownSid(WinCreatorOwnerSid, nullptr, creator_sid,
                            &creator_size) &&
         EqualSid(sid, creator_sid);
}

inline bool is_not_reparse_point(const std::wstring &path) {
  const DWORD attrs = GetFileAttributesW(path.c_str());
  if (attrs == INVALID_FILE_ATTRIBUTES)
    return false;
  return (attrs & FILE_ATTRIBUTE_REPARSE_POINT) == 0;
}

inline bool final_path_for_object(const std::wstring &path, bool is_dir,
                                  std::wstring &out_canonical) {
  if (!is_not_reparse_point(path))
    return false;
  const DWORD flags =
      is_dir ? FILE_FLAG_BACKUP_SEMANTICS : FILE_ATTRIBUTE_NORMAL;
  ScopedHandle handle(CreateFileW(
      path.c_str(), FILE_READ_ATTRIBUTES | READ_CONTROL,
      FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
      OPEN_EXISTING, flags, nullptr));
  if (!handle.valid())
    return false;

  BY_HANDLE_FILE_INFORMATION info{};
  if (!GetFileInformationByHandle(handle.value, &info))
    return false;
  if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
    return false;
  const bool actual_dir =
      (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
  if (actual_dir != is_dir)
    return false;

  wchar_t buf[4096]{};
  const DWORD len = GetFinalPathNameByHandleW(
      handle.value, buf, 4096, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
  if (len == 0 || len >= 4096)
    return false;

  std::wstring stripped;
  if (!strip_extended_prefix(std::wstring(buf, len), stripped))
    return false;
  return canonicalize_lexical(stripped, out_canonical);
}

inline bool verify_single_object_acl(const std::wstring &path, bool is_dir) {
  const DWORD flags = FILE_FLAG_OPEN_REPARSE_POINT |
                      (is_dir ? FILE_FLAG_BACKUP_SEMANTICS
                              : FILE_ATTRIBUTE_NORMAL);
  ScopedHandle handle(CreateFileW(
      path.c_str(), READ_CONTROL | FILE_READ_ATTRIBUTES,
      FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
      OPEN_EXISTING, flags, nullptr));
  if (!handle.valid())
    return false;

  BY_HANDLE_FILE_INFORMATION info{};
  if (!GetFileInformationByHandle(handle.value, &info))
    return false;
  if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
    return false;
  const bool actual_dir =
      (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
  if (actual_dir != is_dir)
    return false;

  PSID owner_sid = nullptr;
  PACL dacl = nullptr;
  PSECURITY_DESCRIPTOR sd = nullptr;
  const DWORD status = GetSecurityInfo(
      handle.value, SE_FILE_OBJECT,
      OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, &owner_sid,
      nullptr, &dacl, nullptr, &sd);
  if (status != ERROR_SUCCESS || !sd)
    return false;

  struct LocalFreeGuard {
    PSECURITY_DESCRIPTOR ptr;
    ~LocalFreeGuard() {
      if (ptr)
        LocalFree(ptr);
    }
  } sd_guard{sd};

  if (!owner_sid || !is_trusted_admin_or_system_sid(owner_sid))
    return false;

  // A NULL DACL grants Everyone full access.
  if (!dacl)
    return false;

  ACL_SIZE_INFORMATION acl_info{};
  if (!GetAclInformation(dacl, &acl_info, sizeof(acl_info),
                         AclSizeInformation)) {
    return false;
  }

  constexpr DWORD kWriteMask = FILE_WRITE_DATA | FILE_APPEND_DATA |
                               FILE_WRITE_EA | FILE_DELETE_CHILD |
                               FILE_WRITE_ATTRIBUTES | DELETE | WRITE_DAC |
                               WRITE_OWNER | GENERIC_WRITE | GENERIC_ALL;

  for (DWORD i = 0; i < acl_info.AceCount; ++i) {
    LPVOID ace_ptr = nullptr;
    if (!GetAce(dacl, i, &ace_ptr) || !ace_ptr)
      return false;
    const auto *header = static_cast<const ACE_HEADER *>(ace_ptr);
    if (header->AceType != ACCESS_ALLOWED_ACE_TYPE)
      continue;
    const auto *allowed = static_cast<const ACCESS_ALLOWED_ACE *>(ace_ptr);
    if ((allowed->Mask & kWriteMask) == 0)
      continue;
    PSID sid_ptr =
        const_cast<PSID>(reinterpret_cast<const void *>(&allowed->SidStart));
    if (is_trusted_admin_or_system_sid(sid_ptr))
      continue;
    if (is_dir && (header->AceFlags & INHERIT_ONLY_ACE) != 0 &&
        is_creator_owner_sid(sid_ptr)) {
      continue;
    }
    return false;
  }
  return true;
}

inline bool verify_no_reparse_between(const std::wstring &canonical_root,
                                      const std::wstring &canonical_candidate) {
  if (!is_not_reparse_point(canonical_candidate))
    return false;
  std::wstring current = canonical_candidate;
  while (!iequals_ascii(current, canonical_root)) {
    std::wstring parent;
    if (!parent_dir_windows(current, parent))
      break;
    if (!is_within_root_lexical(canonical_root, parent))
      break;
    if (!is_not_reparse_point(parent))
      return false;
    current = std::move(parent);
  }
  return is_not_reparse_point(canonical_root);
}

inline bool verify_hierarchy_acls(const std::wstring &canonical_root,
                                  const std::wstring &canonical_target,
                                  bool target_is_dir) {
  if (!verify_single_object_acl(canonical_target, target_is_dir))
    return false;
  if (iequals_ascii(canonical_target, canonical_root))
    return true;
  std::wstring current = canonical_target;
  while (true) {
    std::wstring parent;
    if (!parent_dir_windows(current, parent))
      break;
    if (!is_within_root_lexical(canonical_root, parent))
      break;
    if (!verify_single_object_acl(parent, true))
      return false;
    if (iequals_ascii(parent, canonical_root))
      break;
    current = std::move(parent);
  }
  return true;
}

/// Resolves canonical final paths via `GetFinalPathNameByHandleW`, rejects
/// reparse points and paths outside `root`, and when `enforce_acl` is true
/// verifies that the target and every parent directory up to `root` are owned
/// by Administrators/SYSTEM/TrustedInstaller with no non-admin write ACEs.
inline bool verify_path_under_trusted_root(const std::wstring &root,
                                           const std::wstring &candidate,
                                           bool is_dir, bool enforce_acl,
                                           std::wstring &out_canonical,
                                           bool allow_equal = false) {
  std::wstring lexical_root, lexical_candidate;
  if (!canonicalize_lexical(root, lexical_root) ||
      !canonicalize_lexical(candidate, lexical_candidate)) {
    return false;
  }
  if (!is_within_root_lexical(lexical_root, lexical_candidate))
    return false;
  if (!allow_equal && lexical_candidate.size() == lexical_root.size())
    return false;

  if (!verify_no_reparse_between(lexical_root, lexical_candidate))
    return false;

  std::wstring canonical_root, canonical_target;
  if (!final_path_for_object(lexical_root, true, canonical_root) ||
      !final_path_for_object(lexical_candidate, is_dir, canonical_target)) {
    return false;
  }

  if (!is_within_root_lexical(canonical_root, canonical_target))
    return false;
  if (!allow_equal && canonical_target.size() == canonical_root.size())
    return false;

  if (enforce_acl &&
      !verify_hierarchy_acls(canonical_root, canonical_target, is_dir)) {
    return false;
  }

  out_canonical = std::move(canonical_target);
  return true;
}

/// Creates `dir_path` with a protected NTFS DACL (`SE_DACL_PROTECTED`):
/// - BUILTIN\Administrators: Full Control (OI)(CI)
/// - NT AUTHORITY\SYSTEM:    Full Control (OI)(CI)
/// - BUILTIN\Users:          Read & Execute (OI)(CI)
/// - ALL APPLICATION PACKAGES (S-1-15-2-1): Read & Execute (OI)(CI)
/// If `dir_path` already exists, verifies it is not a reparse point and passes
/// ACL verification (when `verify_existing_acl` is true).
inline bool create_protected_staging_directory(const std::wstring &dir_path,
                                               bool verify_existing_acl = true) {
  std::wstring lexical;
  if (!canonicalize_lexical(dir_path, lexical))
    return false;

  BYTE admin_sid[SECURITY_MAX_SID_SIZE]{};
  DWORD admin_size = sizeof(admin_sid);
  BYTE system_sid[SECURITY_MAX_SID_SIZE]{};
  DWORD system_size = sizeof(system_sid);
  BYTE users_sid[SECURITY_MAX_SID_SIZE]{};
  DWORD users_size = sizeof(users_sid);

  if (!CreateWellKnownSid(WinBuiltinAdministratorsSid, nullptr, admin_sid,
                          &admin_size) ||
      !CreateWellKnownSid(WinLocalSystemSid, nullptr, system_sid,
                          &system_size) ||
      !CreateWellKnownSid(WinBuiltinUsersSid, nullptr, users_sid,
                          &users_size)) {
    return false;
  }

  // ALL APPLICATION PACKAGES (S-1-15-2-1)
  SID_IDENTIFIER_AUTHORITY app_pkg_authority = {{0, 0, 0, 0, 0, 15}};
  PSID app_pkg_sid = nullptr;
  if (!AllocateAndInitializeSid(&app_pkg_authority, 2, 2, 1, 0, 0, 0, 0, 0, 0,
                                &app_pkg_sid) ||
      !app_pkg_sid) {
    return false;
  }
  struct SidGuard {
    PSID sid;
    ~SidGuard() {
      if (sid)
        FreeSid(sid);
    }
  } app_pkg_guard{app_pkg_sid};

  EXPLICIT_ACCESS_W ea[4]{};
  auto init_ea = [](EXPLICIT_ACCESS_W &entry, PSID sid, DWORD access) {
    entry.grfAccessPermissions = access;
    entry.grfAccessMode = GRANT_ACCESS;
    entry.grfInheritance = SUB_CONTAINERS_AND_OBJECTS_INHERIT;
    entry.Trustee.TrusteeForm = TRUSTEE_IS_SID;
    entry.Trustee.TrusteeType = TRUSTEE_IS_WELL_KNOWN_GROUP;
    entry.Trustee.ptstrName = reinterpret_cast<LPWSTR>(sid);
  };

  init_ea(ea[0], admin_sid, FILE_ALL_ACCESS);
  init_ea(ea[1], system_sid, FILE_ALL_ACCESS);
  init_ea(ea[2], users_sid, GENERIC_READ | GENERIC_EXECUTE);
  init_ea(ea[3], app_pkg_sid, GENERIC_READ | GENERIC_EXECUTE);

  PACL dacl = nullptr;
  if (SetEntriesInAclW(4, ea, nullptr, &dacl) != ERROR_SUCCESS || !dacl)
    return false;
  struct AclGuard {
    PACL ptr;
    ~AclGuard() {
      if (ptr)
        LocalFree(ptr);
    }
  } dacl_guard{dacl};

  SECURITY_DESCRIPTOR sd{};
  if (!InitializeSecurityDescriptor(&sd, SECURITY_DESCRIPTOR_REVISION) ||
      !SetSecurityDescriptorDacl(&sd, TRUE, dacl, FALSE) ||
      !SetSecurityDescriptorControl(&sd, SE_DACL_PROTECTED,
                                    SE_DACL_PROTECTED)) {
    return false;
  }

  SECURITY_ATTRIBUTES sa{};
  sa.nLength = sizeof(sa);
  sa.lpSecurityDescriptor = &sd;
  sa.bInheritHandle = FALSE;

  if (!CreateDirectoryW(lexical.c_str(), &sa)) {
    if (GetLastError() != ERROR_ALREADY_EXISTS)
      return false;
  }

  if (!is_not_reparse_point(lexical))
    return false;
  if (verify_existing_acl)
    return verify_single_object_acl(lexical, true);
  return true;
}

inline bool sha256_file(const std::wstring &path,
                        std::array<uint8_t, 32> &out_digest) {
  HCRYPTPROV provider = 0;
  HCRYPTHASH hash = 0;
  if (!CryptAcquireContextW(&provider, nullptr, nullptr, PROV_RSA_AES,
                            CRYPT_VERIFYCONTEXT)) {
    return false;
  }
  struct CryptoGuard {
    HCRYPTPROV &p;
    HCRYPTHASH &h;
    ~CryptoGuard() {
      if (h)
        CryptDestroyHash(h);
      if (p)
        CryptReleaseContext(p, 0);
    }
  } guard{provider, hash};

  if (!CryptCreateHash(provider, CALG_SHA_256, 0, 0, &hash))
    return false;

  ScopedHandle file(CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ,
                                nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL,
                                nullptr));
  if (!file.valid())
    return false;

  BYTE buf[65536];
  DWORD read_bytes = 0;
  do {
    if (!ReadFile(file.value, buf, sizeof(buf), &read_bytes, nullptr))
      return false;
    if (read_bytes && !CryptHashData(hash, buf, read_bytes, 0))
      return false;
  } while (read_bytes);

  DWORD size = static_cast<DWORD>(out_digest.size());
  return CryptGetHashParam(hash, HP_HASHVAL, out_digest.data(), &size, 0) &&
         size == out_digest.size();
}

inline bool verify_file_sha256_match(const std::wstring &source_path,
                                     const std::wstring &staged_path) {
  std::array<uint8_t, 32> src_digest{};
  std::array<uint8_t, 32> dst_digest{};
  if (!sha256_file(source_path, src_digest) ||
      !sha256_file(staged_path, dst_digest)) {
    return false;
  }
  return std::memcmp(src_digest.data(), dst_digest.data(), 32) == 0;
}

inline bool get_env_dir(const wchar_t *name, std::wstring &out_canonical) {
  wchar_t buf[32768]{};
  const DWORD size = GetEnvironmentVariableW(name, buf, 32768);
  if (!size || size >= 32768)
    return false;
  return canonicalize_lexical(std::wstring(buf, size), out_canonical);
}

inline bool trusted_staging_vendor_root(std::wstring &out) {
  std::wstring program_data;
  if (!get_env_dir(L"ProgramData", program_data))
    return false;
  return canonicalize_lexical(program_data + L"\\Merula", out);
}

inline bool trusted_staging_root(std::wstring &out) {
  std::wstring vendor;
  if (!trusted_staging_vendor_root(vendor))
    return false;
  return canonicalize_lexical(vendor + L"\\MftRuntime", out);
}

inline bool user_state_root(std::wstring &out) {
  std::wstring local;
  if (!get_env_dir(L"LOCALAPPDATA", local))
    return false;
  return canonicalize_lexical(local + L"\\Merula", out);
}

inline bool current_exe_dir(std::wstring &out) {
  wchar_t own[32768]{};
  const DWORD len = GetModuleFileNameW(nullptr, own, 32768);
  if (!len || len >= 32768)
    return false;
  std::wstring path(own, len);
  const auto slash = path.find_last_of(L"\\/");
  if (slash == std::wstring::npos)
    return false;
  return canonicalize_lexical(path.substr(0, slash), out);
}

/// Validates `NspMftRoute.dll` before remote injection or `LoadLibraryExW`:
/// must be named `NspMftRoute.dll`, lie under either the trusted staging root
/// (`%ProgramData%\Merula\MftRuntime`) or the controller's own directory, have
/// no reparse points, and pass NTFS owner/DACL verification when elevated.
inline bool verify_route_dll_path(const std::wstring &dll_path,
                                  std::wstring &out_canonical) {
  if (!filename_equals_ci(dll_path, L"NspMftRoute.dll"))
    return false;
  const bool enforce_acl = is_process_elevated();

  std::wstring staging_root;
  if (trusted_staging_root(staging_root) &&
      verify_path_under_trusted_root(staging_root, dll_path, false, enforce_acl,
                                     out_canonical)) {
    return true;
  }

  std::wstring exe_dir;
  if (current_exe_dir(exe_dir) &&
      verify_path_under_trusted_root(exe_dir, dll_path, false, enforce_acl,
                                     out_canonical)) {
    return true;
  }
  return false;
}

#endif // _WIN32

} // namespace mft_guard
