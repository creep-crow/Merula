// SPDX-License-Identifier: GPL-3.0-or-later
// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
#pragma once

#include <array>
#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <cwctype>
#include <string>
#include <vector>

#ifdef _WIN32
#include <windows.h>
#include <aclapi.h>
#include <bcrypt.h>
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

inline bool is_safe_filename(const wchar_t *name) {
  if (!name || !*name)
    return false;
  const std::wstring s(name);
  if (s == L"." || s == L"..")
    return false;
  for (wchar_t c : s) {
    if (c == L'\\' || c == L'/' || c == L':' || c == L'\0')
      return false;
  }
  return true;
}

#ifdef _WIN32

struct ScopedHandle {
  HANDLE value = INVALID_HANDLE_VALUE;
  ScopedHandle() = default;
  explicit ScopedHandle(HANDLE h) : value(h) {}
  ~ScopedHandle() { reset(); }
  ScopedHandle(const ScopedHandle &) = delete;
  ScopedHandle &operator=(const ScopedHandle &) = delete;
  void reset() {
    if (value && value != INVALID_HANDLE_VALUE)
      CloseHandle(value);
    value = INVALID_HANDLE_VALUE;
  }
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

inline bool final_path_from_handle(const ScopedHandle &handle, bool is_dir,
                                   std::wstring &out_canonical) {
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

inline bool final_path_for_object(const std::wstring &path, bool is_dir,
                                  std::wstring &out_canonical) {
  if (!is_not_reparse_point(path))
    return false;
  const DWORD flags =
      is_dir ? FILE_FLAG_BACKUP_SEMANTICS : FILE_ATTRIBUTE_NORMAL;
  ScopedHandle handle(CreateFileW(
      path.c_str(), FILE_READ_ATTRIBUTES | READ_CONTROL,
      FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
      OPEN_EXISTING, flags | FILE_FLAG_OPEN_REPARSE_POINT, nullptr));
  return final_path_from_handle(handle, is_dir, out_canonical);
}

namespace detail {

struct AllApplicationPackagesSid {
  PSID value = nullptr;

  AllApplicationPackagesSid() = default;
  ~AllApplicationPackagesSid() { reset(); }
  AllApplicationPackagesSid(const AllApplicationPackagesSid &) = delete;
  AllApplicationPackagesSid &operator=(const AllApplicationPackagesSid &) =
      delete;

  void reset() {
    if (value) {
      FreeSid(value);
      value = nullptr;
    }
  }

  bool init() {
    reset();
    // ALL APPLICATION PACKAGES (S-1-15-2-1)
    SID_IDENTIFIER_AUTHORITY app_pkg_authority = {{0, 0, 0, 0, 0, 15}};
    if (!AllocateAndInitializeSid(&app_pkg_authority, 2, 2, 1, 0, 0, 0, 0, 0, 0,
                                  &value) ||
        !value) {
      reset();
      return false;
    }
    return true;
  }
};

struct HandleSecurityInfo {
  PSID owner_sid = nullptr;
  PACL dacl = nullptr;
  PSECURITY_DESCRIPTOR sd = nullptr;

  HandleSecurityInfo() = default;
  ~HandleSecurityInfo() { reset(); }
  HandleSecurityInfo(const HandleSecurityInfo &) = delete;
  HandleSecurityInfo &operator=(const HandleSecurityInfo &) = delete;

  void reset() {
    if (sd) {
      LocalFree(sd);
      sd = nullptr;
    }
    owner_sid = nullptr;
    dacl = nullptr;
  }
};

inline bool inspect_handle_security(HANDLE handle, bool is_dir,
                                    HandleSecurityInfo &out) {
  out.reset();
  if (!handle || handle == INVALID_HANDLE_VALUE)
    return false;

  BY_HANDLE_FILE_INFORMATION info{};
  if (!GetFileInformationByHandle(handle, &info))
    return false;
  if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
    return false;
  const bool actual_dir =
      (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
  if (actual_dir != is_dir)
    return false;

  const DWORD status = GetSecurityInfo(
      handle, SE_FILE_OBJECT,
      OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, &out.owner_sid,
      nullptr, &out.dacl, nullptr, &out.sd);
  if (status != ERROR_SUCCESS || !out.sd) {
    out.reset();
    return false;
  }
  return true;
}

struct AclVerificationPolicy {
  bool require_trusted_owner = true;
  bool reject_non_admin_write = true;
  bool exempt_dir_creator_owner_inherit_only = false;
  bool require_dacl_protected_on_dir = false;
  bool require_staging_rx = false;
};

inline bool verify_handle_acl_with_policy(HANDLE handle, bool is_dir,
                                          const AclVerificationPolicy &policy) {
  HandleSecurityInfo sec_info;
  if (!inspect_handle_security(handle, is_dir, sec_info))
    return false;

  if (policy.require_trusted_owner &&
      (!sec_info.owner_sid ||
       !is_trusted_admin_or_system_sid(sec_info.owner_sid))) {
    return false;
  }

  // A NULL DACL grants Everyone full access.
  if (!sec_info.dacl)
    return false;

  if (policy.require_dacl_protected_on_dir) {
    SECURITY_DESCRIPTOR_CONTROL control = 0;
    DWORD rev = 0;
    if (!GetSecurityDescriptorControl(sec_info.sd, &control, &rev))
      return false;
    if (is_dir && (control & SE_DACL_PROTECTED) == 0)
      return false;
  }

  BYTE users_sid[SECURITY_MAX_SID_SIZE]{};
  BYTE world_sid[SECURITY_MAX_SID_SIZE]{};
  AllApplicationPackagesSid app_pkg_sid;
  if (policy.require_staging_rx) {
    DWORD users_size = sizeof(users_sid);
    DWORD world_size = sizeof(world_sid);
    if (!CreateWellKnownSid(WinBuiltinUsersSid, nullptr, users_sid,
                            &users_size) ||
        !CreateWellKnownSid(WinWorldSid, nullptr, world_sid, &world_size) ||
        !app_pkg_sid.init()) {
      return false;
    }
  }

  ACL_SIZE_INFORMATION acl_info{};
  if (!GetAclInformation(sec_info.dacl, &acl_info, sizeof(acl_info),
                         AclSizeInformation)) {
    return false;
  }

  constexpr DWORD kWriteMask = FILE_WRITE_DATA | FILE_APPEND_DATA |
                               FILE_WRITE_EA | FILE_DELETE_CHILD |
                               FILE_WRITE_ATTRIBUTES | DELETE | WRITE_DAC |
                               WRITE_OWNER | GENERIC_WRITE | GENERIC_ALL;
  constexpr DWORD kReadExecBits = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;

  bool has_users_rx = false;
  bool has_app_pkg_rx = false;

  for (DWORD i = 0; i < acl_info.AceCount; ++i) {
    LPVOID ace_ptr = nullptr;
    if (!GetAce(sec_info.dacl, i, &ace_ptr) || !ace_ptr)
      return false;
    const auto *header = static_cast<const ACE_HEADER *>(ace_ptr);
    if (header->AceType == ACCESS_DENIED_ACE_TYPE) {
      if (policy.require_staging_rx) {
        const auto *denied = static_cast<const ACCESS_DENIED_ACE *>(ace_ptr);
        if ((header->AceFlags & INHERIT_ONLY_ACE) == 0 &&
            (denied->Mask &
             (kReadExecBits | GENERIC_READ | GENERIC_EXECUTE | GENERIC_ALL)) !=
                0) {
          PSID sid_ptr = const_cast<PSID>(
              reinterpret_cast<const void *>(&denied->SidStart));
          if (EqualSid(sid_ptr, users_sid) ||
              EqualSid(sid_ptr, app_pkg_sid.value) ||
              EqualSid(sid_ptr, world_sid)) {
            return false;
          }
        }
      }
      continue;
    }
    if (header->AceType != ACCESS_ALLOWED_ACE_TYPE)
      continue;
    const auto *allowed = static_cast<const ACCESS_ALLOWED_ACE *>(ace_ptr);
    PSID sid_ptr =
        const_cast<PSID>(reinterpret_cast<const void *>(&allowed->SidStart));

    if ((allowed->Mask & kWriteMask) != 0) {
      if (policy.reject_non_admin_write &&
          !is_trusted_admin_or_system_sid(sid_ptr)) {
        const bool exempt_creator_owner =
            policy.exempt_dir_creator_owner_inherit_only && is_dir &&
            (header->AceFlags & INHERIT_ONLY_ACE) != 0 &&
            is_creator_owner_sid(sid_ptr);
        if (!exempt_creator_owner)
          return false;
      }
      if (policy.require_staging_rx &&
          (EqualSid(sid_ptr, users_sid) ||
           EqualSid(sid_ptr, app_pkg_sid.value))) {
        return false;
      }
    }

    if (policy.require_staging_rx &&
        (header->AceFlags & INHERIT_ONLY_ACE) == 0) {
      const bool grants_rx =
          (allowed->Mask & kReadExecBits) == kReadExecBits ||
          (allowed->Mask & (GENERIC_READ | GENERIC_EXECUTE)) ==
              (GENERIC_READ | GENERIC_EXECUTE);
      if (grants_rx) {
        if (EqualSid(sid_ptr, users_sid))
          has_users_rx = true;
        if (EqualSid(sid_ptr, app_pkg_sid.value))
          has_app_pkg_rx = true;
      }
    }
  }

  return !policy.require_staging_rx || (has_users_rx && has_app_pkg_rx);
}

} // namespace detail

inline bool verify_handle_acl(HANDLE handle, bool is_dir) {
  detail::AclVerificationPolicy policy{};
  policy.require_trusted_owner = true;
  policy.reject_non_admin_write = true;
  policy.exempt_dir_creator_owner_inherit_only = true;
  policy.require_dacl_protected_on_dir = false;
  policy.require_staging_rx = false;
  return detail::verify_handle_acl_with_policy(handle, is_dir, policy);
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
  return verify_handle_acl(handle.value, is_dir);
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

inline bool process_user_sid(BYTE (&out_sid)[SECURITY_MAX_SID_SIZE]) {
  HANDLE raw = nullptr;
  if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw) || !raw)
    return false;
  ScopedHandle token(raw);
  alignas(TOKEN_USER) BYTE buf[sizeof(TOKEN_USER) + SECURITY_MAX_SID_SIZE]{};
  DWORD size = 0;
  if (!GetTokenInformation(token.value, TokenUser, buf, sizeof(buf), &size))
    return false;
  PSID sid = reinterpret_cast<const TOKEN_USER *>(buf)->User.Sid;
  return sid && IsValidSid(sid) && CopySid(sizeof(out_sid), out_sid, sid);
}

// The scheduler owns the shared parent. Only the MftRuntime subtree has
// Users and ALL APPLICATION PACKAGES access. Match ProtectedDirAcl in
// module_guard.zig without changing the permissions of either sibling.
inline bool scheduler_parent_acl(PSECURITY_DESCRIPTOR sd, PSID user) {
  PSID owner = nullptr;
  PACL dacl = nullptr;
  BOOL present = FALSE, defaulted = FALSE;
  SECURITY_DESCRIPTOR_CONTROL control = 0;
  DWORD revision = 0;
  if (!sd || !IsValidSecurityDescriptor(sd) || !user || !IsValidSid(user) ||
      !GetSecurityDescriptorOwner(sd, &owner, &defaulted) || !owner ||
      !(IsWellKnownSid(owner, WinBuiltinAdministratorsSid) ||
        IsWellKnownSid(owner, WinLocalSystemSid)) ||
      !GetSecurityDescriptorControl(sd, &control, &revision) ||
      !(control & SE_DACL_PROTECTED) ||
      !GetSecurityDescriptorDacl(sd, &present, &dacl, &defaulted) ||
      !present || !dacl || !IsValidAcl(dacl))
    return false;

  bool admin = false, system = false;
  for (DWORD i = 0; i < dacl->AceCount; ++i) {
    void *raw = nullptr;
    if (!GetAce(dacl, i, &raw) || !raw)
      return false;
    auto *ace = static_cast<ACCESS_ALLOWED_ACE *>(raw);
    constexpr size_t sid_offset = offsetof(ACCESS_ALLOWED_ACE, SidStart);
    if (ace->Header.AceType != ACCESS_ALLOWED_ACE_TYPE ||
        (ace->Header.AceFlags & ~(OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE)) ||
        ace->Header.AceSize < sid_offset + GetSidLengthRequired(0))
      return false;
    PSID sid = &ace->SidStart;
    if (sid_offset + GetSidLengthRequired(*GetSidSubAuthorityCount(sid)) !=
            ace->Header.AceSize ||
        !IsValidSid(sid))
      return false;
    if (IsWellKnownSid(sid, WinBuiltinAdministratorsSid)) {
      admin |= ace->Mask == FILE_ALL_ACCESS;
    } else if (IsWellKnownSid(sid, WinLocalSystemSid)) {
      system |= ace->Mask == FILE_ALL_ACCESS;
    } else if (!EqualSid(sid, user) ||
               (ace->Mask & ~(FILE_GENERIC_READ | FILE_GENERIC_EXECUTE))) {
      return false;
    }
  }
  return admin && system;
}

// Validate an existing, scheduler-provisioned directory through one read-only
// handle. Never create a competing parent with the staging DACL.
inline bool verify_scheduler_parent(const std::wstring &path) {
  std::wstring lexical, final_path;
  if (!canonicalize_lexical(path, lexical) || lexical.size() <= 3 ||
      !verify_no_reparse_between(lexical.substr(0, 3), lexical))
    return false;
  ScopedHandle dir(CreateFileW(
      lexical.c_str(), READ_CONTROL | FILE_READ_ATTRIBUTES,
      FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr, OPEN_EXISTING,
      FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS, nullptr));
  BYTE user[SECURITY_MAX_SID_SIZE]{};
  if (!final_path_from_handle(dir, true, final_path) ||
      !iequals_ascii(lexical, final_path) || !process_user_sid(user))
    return false;
  PSECURITY_DESCRIPTOR sd = nullptr;
  const DWORD status = GetSecurityInfo(
      dir.value, SE_FILE_OBJECT,
      OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, nullptr,
      nullptr, nullptr, nullptr, &sd);
  const bool valid = status == ERROR_SUCCESS && scheduler_parent_acl(sd, user);
  if (sd)
    LocalFree(sd);
  return valid;
}

inline bool resolve_trusted_owner_sid(BYTE (&out_sid)[SECURITY_MAX_SID_SIZE]) {
  if (process_user_sid(out_sid) && IsWellKnownSid(out_sid, WinLocalSystemSid))
    return true;
  DWORD admin_size = sizeof(out_sid);
  return CreateWellKnownSid(WinBuiltinAdministratorsSid, nullptr, out_sid,
                            &admin_size) != FALSE;
}

/// Builds a protected NTFS security descriptor (`SE_DACL_PROTECTED`) for staged
/// directories and files:
/// - Owner: BUILTIN\Administrators (or NT AUTHORITY\SYSTEM when running as
///          SYSTEM) if `set_trusted_owner` is true
/// - BUILTIN\Administrators: Full Control
/// - NT AUTHORITY\SYSTEM:    Full Control
/// - BUILTIN\Users:          Read & Execute
/// - ALL APPLICATION PACKAGES (S-1-15-2-1): Read & Execute
struct StagingSecurityDescriptor {
  BYTE admin_sid[SECURITY_MAX_SID_SIZE]{};
  BYTE system_sid[SECURITY_MAX_SID_SIZE]{};
  BYTE users_sid[SECURITY_MAX_SID_SIZE]{};
  BYTE owner_sid[SECURITY_MAX_SID_SIZE]{};
  detail::AllApplicationPackagesSid app_pkg_sid;
  PACL dacl = nullptr;
  SECURITY_DESCRIPTOR sd{};
  SECURITY_ATTRIBUTES sa{};

  StagingSecurityDescriptor() = default;
  ~StagingSecurityDescriptor() {
    if (dacl)
      LocalFree(dacl);
  }
  StagingSecurityDescriptor(const StagingSecurityDescriptor &) = delete;
  StagingSecurityDescriptor &operator=(const StagingSecurityDescriptor &) =
      delete;

  bool init(bool is_dir, bool set_trusted_owner) {
    DWORD admin_size = sizeof(admin_sid);
    DWORD system_size = sizeof(system_sid);
    DWORD users_size = sizeof(users_sid);

    if (!CreateWellKnownSid(WinBuiltinAdministratorsSid, nullptr, admin_sid,
                            &admin_size) ||
        !CreateWellKnownSid(WinLocalSystemSid, nullptr, system_sid,
                            &system_size) ||
        !CreateWellKnownSid(WinBuiltinUsersSid, nullptr, users_sid,
                            &users_size)) {
      return false;
    }

    if (!app_pkg_sid.init())
      return false;

    const DWORD inheritance =
        is_dir ? SUB_CONTAINERS_AND_OBJECTS_INHERIT : NO_INHERITANCE;
    EXPLICIT_ACCESS_W ea[4]{};
    auto init_ea = [inheritance](EXPLICIT_ACCESS_W &entry, PSID sid,
                                 DWORD access) {
      entry.grfAccessPermissions = access;
      entry.grfAccessMode = GRANT_ACCESS;
      entry.grfInheritance = inheritance;
      entry.Trustee.TrusteeForm = TRUSTEE_IS_SID;
      entry.Trustee.TrusteeType = TRUSTEE_IS_WELL_KNOWN_GROUP;
      entry.Trustee.ptstrName = reinterpret_cast<LPWSTR>(sid);
    };

    init_ea(ea[0], admin_sid, FILE_ALL_ACCESS);
    init_ea(ea[1], system_sid, FILE_ALL_ACCESS);
    init_ea(ea[2], users_sid, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE);
    init_ea(ea[3], app_pkg_sid.value, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE);

    if (SetEntriesInAclW(4, ea, nullptr, &dacl) != ERROR_SUCCESS || !dacl)
      return false;

    if (!InitializeSecurityDescriptor(&sd, SECURITY_DESCRIPTOR_REVISION) ||
        !SetSecurityDescriptorDacl(&sd, TRUE, dacl, FALSE) ||
        !SetSecurityDescriptorControl(&sd, SE_DACL_PROTECTED,
                                      SE_DACL_PROTECTED)) {
      return false;
    }

    if (set_trusted_owner) {
      if (!resolve_trusted_owner_sid(owner_sid) ||
          !SetSecurityDescriptorOwner(&sd, owner_sid, FALSE)) {
        return false;
      }
    }

    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = &sd;
    sa.bInheritHandle = FALSE;
    return true;
  }
};

/// Verifies that a staged directory or file satisfies the protected staging
/// policy:
/// - not a reparse point and matches `is_dir`
/// - non-NULL DACL
/// - when `enforce_acl` is true: owner is Administrators/SYSTEM/TrustedInstaller
///   and no non-admin write ACEs exist
/// - when `is_dir` is true: `SE_DACL_PROTECTED` is set
/// - both `BUILTIN\Users` and `ALL APPLICATION PACKAGES` (`S-1-15-2-1`) have
///   effective Read & Execute without write or conflicting deny ACEs
inline bool verify_protected_staging_policy(const std::wstring &path,
                                            bool is_dir, bool enforce_acl) {
  const DWORD flags = FILE_FLAG_OPEN_REPARSE_POINT |
                      (is_dir ? FILE_FLAG_BACKUP_SEMANTICS
                              : FILE_ATTRIBUTE_NORMAL);
  ScopedHandle handle(CreateFileW(
      path.c_str(), READ_CONTROL | FILE_READ_ATTRIBUTES,
      FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
      OPEN_EXISTING, flags, nullptr));
  if (!handle.valid())
    return false;

  detail::AclVerificationPolicy policy{};
  policy.require_trusted_owner = enforce_acl;
  policy.reject_non_admin_write = enforce_acl;
  policy.exempt_dir_creator_owner_inherit_only = false;
  policy.require_dacl_protected_on_dir = true;
  policy.require_staging_rx = true;
  return detail::verify_handle_acl_with_policy(handle.value, is_dir, policy);
}

/// Explicitly applies the protected staging owner (when `enforce_acl` is true)
/// and protected DACL (`PROTECTED_DACL_SECURITY_INFORMATION`) to a newly
/// created object handle. Windows `CreateDirectoryW`/`CreateFileW` ignore the
/// owner field in `SECURITY_ATTRIBUTES` and assign `TokenOwner` instead, so
/// calling `SetSecurityInfo` on the handle is required to establish
/// `BUILTIN\Administrators` / `NT AUTHORITY\SYSTEM` ownership on non-split
/// elevated admin tokens.
inline bool apply_staging_security_to_handle(HANDLE handle,
                                             StagingSecurityDescriptor &sec,
                                             bool enforce_acl) {
  SECURITY_INFORMATION info =
      DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
  PSID owner = nullptr;
  if (enforce_acl) {
    info |= OWNER_SECURITY_INFORMATION;
    owner = sec.owner_sid;
  }
  return SetSecurityInfo(handle, SE_FILE_OBJECT, info, owner, nullptr, sec.dacl,
                         nullptr) == ERROR_SUCCESS;
}

/// Creates `dir_path` with an explicit trusted owner (when `enforce_acl` is
/// true) and a protected NTFS DACL (`SE_DACL_PROTECTED`):
/// - BUILTIN\Administrators: Full Control (OI)(CI)
/// - NT AUTHORITY\SYSTEM:    Full Control (OI)(CI)
/// - BUILTIN\Users:          Read & Execute (OI)(CI)
/// - ALL APPLICATION PACKAGES (S-1-15-2-1): Read & Execute (OI)(CI)
/// On both creation and reuse, validates that `dir_path` is not a reparse point
/// and satisfies the full protected staging directory policy.
inline bool create_protected_staging_directory(const std::wstring &dir_path,
                                               bool enforce_acl = true) {
  std::wstring lexical;
  if (!canonicalize_lexical(dir_path, lexical))
    return false;

  StagingSecurityDescriptor sec;
  if (!sec.init(true, enforce_acl))
    return false;

  const bool created = CreateDirectoryW(lexical.c_str(), &sec.sa) != FALSE;
  if (!created && GetLastError() != ERROR_ALREADY_EXISTS)
    return false;

  if (created) {
    const DWORD access =
        WRITE_DAC | READ_CONTROL | FILE_READ_ATTRIBUTES |
        (enforce_acl ? static_cast<DWORD>(WRITE_OWNER) : 0u);
    ScopedHandle dir_handle(CreateFileW(
        lexical.c_str(), access,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, nullptr));
    if (!dir_handle.valid())
      return false;

    BY_HANDLE_FILE_INFORMATION info{};
    if (!GetFileInformationByHandle(dir_handle.value, &info) ||
        (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 ||
        (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0) {
      return false;
    }

    if (!apply_staging_security_to_handle(dir_handle.value, sec, enforce_acl))
      return false;
  }

  return verify_protected_staging_policy(lexical, true, enforce_acl);
}

namespace detail {

template <typename WriterFn>
inline bool create_protected_staging_file_impl(const std::wstring &dst_path,
                                               bool enforce_acl,
                                               bool allow_existing,
                                               WriterFn &&writer) {
  std::wstring lexical_dst;
  if (!canonicalize_lexical(dst_path, lexical_dst))
    return false;

  StagingSecurityDescriptor sec;
  if (!sec.init(false, enforce_acl))
    return false;

  const DWORD access =
      GENERIC_WRITE | WRITE_DAC |
      (enforce_acl ? static_cast<DWORD>(WRITE_OWNER) : 0u);
  ScopedHandle dst(CreateFileW(lexical_dst.c_str(), access, 0, &sec.sa,
                               CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr));
  if (!dst.valid())
    return allow_existing && GetLastError() == ERROR_FILE_EXISTS;

  auto rollback = [&]() {
    dst.reset();
    DeleteFileW(lexical_dst.c_str());
    return false;
  };

  if (!apply_staging_security_to_handle(dst.value, sec, enforce_acl))
    return rollback();

  if (!writer(dst.value))
    return rollback();

  return true;
}

} // namespace detail

/// Creates an empty file at `dst_path` with `CREATE_NEW` using the protected
/// staging security descriptor (explicit trusted owner when `enforce_acl` is
/// true + protected DACL). Returns true if created or already existing.
inline bool create_protected_staging_file(const std::wstring &dst_path,
                                          bool enforce_acl) {
  return detail::create_protected_staging_file_impl(
      dst_path, enforce_acl, true, [](HANDLE) { return true; });
}

/// Copies `src_path` to a new file at `dst_path` (`CREATE_NEW`) with an
/// explicit trusted owner (when `enforce_acl` is true) and protected NTFS DACL
/// (`Administrators:F`, `SYSTEM:F`, `Users:RX`, `S-1-15-2-1:RX`).
inline bool copy_file_with_protected_acl(const std::wstring &src_path,
                                         const std::wstring &dst_path,
                                         bool enforce_acl) {
  ScopedHandle src(CreateFileW(src_path.c_str(), GENERIC_READ, FILE_SHARE_READ,
                               nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL,
                               nullptr));
  if (!src.valid())
    return false;

  return detail::create_protected_staging_file_impl(
      dst_path, enforce_acl, false, [&src](HANDLE dst_handle) {
        BYTE buf[65536];
        DWORD read_bytes = 0;
        while (true) {
          if (!ReadFile(src.value, buf, sizeof(buf), &read_bytes, nullptr))
            return false;
          if (read_bytes == 0)
            break;
          DWORD offset = 0;
          while (offset < read_bytes) {
            DWORD written = 0;
            if (!WriteFile(dst_handle, buf + offset, read_bytes - offset,
                           &written, nullptr) ||
                written == 0) {
              return false;
            }
            offset += written;
          }
        }
        return true;
      });
}

inline std::atomic<size_t> &sha256_file_read_counter() {
  static std::atomic<size_t> counter{0};
  return counter;
}

inline bool sha256_file(const std::wstring &path,
                        std::array<uint8_t, 32> &out_digest) {
  BCRYPT_ALG_HANDLE alg = nullptr;
  BCRYPT_HASH_HANDLE hash = nullptr;
  if (!BCRYPT_SUCCESS(BCryptOpenAlgorithmProvider(
          &alg, BCRYPT_SHA256_ALGORITHM, nullptr, 0))) {
    return false;
  }
  struct CngGuard {
    BCRYPT_ALG_HANDLE &a;
    BCRYPT_HASH_HANDLE &h;
    ~CngGuard() {
      if (h)
        BCryptDestroyHash(h);
      if (a)
        BCryptCloseAlgorithmProvider(a, 0);
    }
  } guard{alg, hash};

  if (!BCRYPT_SUCCESS(
          BCryptCreateHash(alg, &hash, nullptr, 0, nullptr, 0, 0))) {
    return false;
  }

  ScopedHandle file(CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ,
                                nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL,
                                nullptr));
  if (!file.valid())
    return false;
  sha256_file_read_counter().fetch_add(1, std::memory_order_relaxed);

  BYTE buf[65536];
  DWORD read_bytes = 0;
  do {
    if (!ReadFile(file.value, buf, sizeof(buf), &read_bytes, nullptr))
      return false;
    if (read_bytes &&
        !BCRYPT_SUCCESS(BCryptHashData(hash, buf, read_bytes, 0))) {
      return false;
    }
  } while (read_bytes);

  return BCRYPT_SUCCESS(BCryptFinishHash(
      hash, out_digest.data(), static_cast<ULONG>(out_digest.size()), 0));
}

inline bool verify_file_sha256_digest(
    const std::wstring &staged_path,
    const std::array<uint8_t, 32> &expected_digest) {
  std::array<uint8_t, 32> dst_digest{};
  if (!sha256_file(staged_path, dst_digest)) {
    return false;
  }
  return std::memcmp(expected_digest.data(), dst_digest.data(), 32) == 0;
}

inline bool verify_file_sha256_match(const std::wstring &source_path,
                                     const std::wstring &staged_path) {
  std::array<uint8_t, 32> src_digest{};
  if (!sha256_file(source_path, src_digest)) {
    return false;
  }
  return verify_file_sha256_digest(staged_path, src_digest);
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

inline bool trusted_log_root(std::wstring &out) {
  std::wstring staging;
  if (!trusted_staging_root(staging))
    return false;
  return canonicalize_lexical(staging + L"\\Logs", out);
}

/// Ensures `log_dir` exists under `trusted_root` (creating it with protected
/// staging ACLs when `enforce_acl` is true), opens `filename` directly with
/// `FILE_FLAG_OPEN_REPARSE_POINT | FILE_ATTRIBUTE_NORMAL` and `OPEN_ALWAYS`,
/// verifies on the opened handle that it is a single-link regular file
/// resolving directly under the verified log directory (with trusted owner and
/// no non-admin write ACEs when `enforce_acl` is true), and duplicates it into
/// a least-privilege inheritable `FILE_APPEND_DATA | SYNCHRONIZE` handle.
inline bool open_protected_log_file(const std::wstring &trusted_root,
                                    const std::wstring &log_dir,
                                    const wchar_t *filename, bool enforce_acl,
                                    HANDLE &out_handle) {
  out_handle = INVALID_HANDLE_VALUE;
  if (!is_safe_filename(filename))
    return false;

  std::wstring lexical_root, lexical_log_dir;
  if (!canonicalize_lexical(trusted_root, lexical_root) ||
      !canonicalize_lexical(log_dir, lexical_log_dir) ||
      !is_within_root_lexical(lexical_root, lexical_log_dir)) {
    return false;
  }

  if (enforce_acl) {
    if (!create_protected_staging_directory(lexical_log_dir, true))
      return false;
  } else {
    if (!CreateDirectoryW(lexical_log_dir.c_str(), nullptr) &&
        GetLastError() != ERROR_ALREADY_EXISTS) {
      return false;
    }
  }

  std::wstring verified_log_dir;
  if (!verify_path_under_trusted_root(lexical_root, lexical_log_dir, true,
                                      enforce_acl, verified_log_dir, true)) {
    return false;
  }

  StagingSecurityDescriptor file_sec;
  LPSECURITY_ATTRIBUTES open_sa = nullptr;
  DWORD open_access =
      FILE_APPEND_DATA | SYNCHRONIZE | FILE_READ_ATTRIBUTES | READ_CONTROL;
  if (enforce_acl) {
    if (!file_sec.init(false, true))
      return false;
    open_sa = &file_sec.sa; // bInheritHandle == FALSE
    open_access |= WRITE_DAC | WRITE_OWNER;
  }

  const std::wstring log_path = verified_log_dir + L"\\" + filename;
  ScopedHandle file(CreateFileW(
      log_path.c_str(), open_access, FILE_SHARE_READ | FILE_SHARE_WRITE,
      open_sa, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
      nullptr));
  const DWORD open_err = GetLastError();
  if (!file.valid())
    return false;
  const bool created = (open_err != ERROR_ALREADY_EXISTS);

  BY_HANDLE_FILE_INFORMATION basic_info{};
  if (!GetFileInformationByHandle(file.value, &basic_info))
    return false;
  if ((basic_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 ||
      (basic_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) {
    return false;
  }

  FILE_STANDARD_INFO std_info{};
  if (!GetFileInformationByHandleEx(file.value, FileStandardInfo, &std_info,
                                    sizeof(std_info))) {
    return false;
  }
  if (std_info.NumberOfLinks != 1 || std_info.DeletePending ||
      std_info.Directory) {
    return false;
  }

  wchar_t final_buf[4096]{};
  const DWORD final_len = GetFinalPathNameByHandleW(
      file.value, final_buf, 4096, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
  if (final_len == 0 || final_len >= 4096)
    return false;

  std::wstring stripped_final, canonical_final, final_parent;
  if (!strip_extended_prefix(std::wstring(final_buf, final_len),
                             stripped_final) ||
      !canonicalize_lexical(stripped_final, canonical_final) ||
      !is_within_root_lexical(verified_log_dir, canonical_final) ||
      !parent_dir_windows(canonical_final, final_parent) ||
      !iequals_ascii(final_parent, verified_log_dir) ||
      !filename_equals_ci(canonical_final, filename)) {
    return false;
  }

  if (enforce_acl) {
    if (created && !apply_staging_security_to_handle(file.value, file_sec, true)) {
      file.reset();
      DeleteFileW(canonical_final.c_str());
      return false;
    }
    if (!verify_handle_acl(file.value, false))
      return false;
  }

  HANDLE inheritable = INVALID_HANDLE_VALUE;
  if (!DuplicateHandle(GetCurrentProcess(), file.value, GetCurrentProcess(),
                       &inheritable, FILE_APPEND_DATA | SYNCHRONIZE, TRUE, 0) ||
      !inheritable || inheritable == INVALID_HANDLE_VALUE) {
    return false;
  }

  out_handle = inheritable;
  return true;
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
