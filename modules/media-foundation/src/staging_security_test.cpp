// SPDX-License-Identifier: GPL-3.0-or-later
// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
#include <cassert>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

#ifdef _WIN32
#include <windows.h>
#include <sddl.h>
#include "films_tv_persistent.h"
#else
#include "mft_path_guard.h"
#endif

static void test_lexical_path_confinement() {
  // Reject relative, UNC, extended/device, traversal, and ADS paths.
  assert(!mft_guard::validate_safe_drive_path(L""));
  assert(!mft_guard::validate_safe_drive_path(L"NspDolbyMft.dll"));
  assert(!mft_guard::validate_safe_drive_path(
      L"\\\\attacker\\share\\NspDolbyMft.dll"));
  assert(!mft_guard::validate_safe_drive_path(
      L"//attacker/share/NspDolbyMft.dll"));
  assert(!mft_guard::validate_safe_drive_path(
      L"\\\\?\\C:\\ProgramData\\Merula\\MftRuntime\\NspDolbyMft.dll"));
  assert(!mft_guard::validate_safe_drive_path(
      L"\\\\.\\C:\\ProgramData\\Merula\\MftRuntime\\NspDolbyMft.dll"));
  assert(!mft_guard::validate_safe_drive_path(
      L"C:\\ProgramData\\Merula\\MftRuntime\\..\\evil.dll"));
  assert(!mft_guard::validate_safe_drive_path(
      L"C:/ProgramData/Merula/MftRuntime/v1/../../evil.dll"));
  assert(!mft_guard::validate_safe_drive_path(
      L"C:\\ProgramData\\Merula\\MftRuntime\\NspDolbyMft.dll:stream"));
  std::wstring embedded_nul(L"C:\\ProgramData\\Merula\\MftRuntime\\a");
  embedded_nul.push_back(L'\0');
  embedded_nul.append(L"NspDolbyMft.dll");
  assert(!mft_guard::validate_safe_drive_path(embedded_nul));

  std::wstring canonical;
  assert(mft_guard::canonicalize_lexical(
      L"c:/ProgramData//Merula/MftRuntime/abc123/NspDolbyMft.dll", canonical));
  assert(canonical ==
         L"C:\\ProgramData\\Merula\\MftRuntime\\abc123\\NspDolbyMft.dll");

  // Prefix boundary checks prevent sibling prefix escapes.
  assert(mft_guard::is_within_root_lexical(
      L"C:\\ProgramData\\Merula\\MftRuntime",
      L"C:\\ProgramData\\Merula\\MftRuntime\\v1\\NspDolbyMft.dll"));
  assert(!mft_guard::is_within_root_lexical(
      L"C:\\ProgramData\\Merula\\MftRuntime",
      L"C:\\ProgramData\\Merula\\MftRuntime-evil\\v1\\NspDolbyMft.dll"));
  assert(!mft_guard::is_within_root_lexical(
      L"C:\\ProgramData\\Merula\\MftRuntime",
      L"C:\\Users\\alice\\AppData\\Local\\Packages\\Microsoft.ZuneVideo_8wekyb3d8bbwe\\LocalState\\Merula-Mft\\v1\\NspDolbyMft.dll"));

  // Extended prefix stripping rejects \\?\UNC\.
  std::wstring stripped;
  assert(!mft_guard::strip_extended_prefix(
      L"\\\\?\\UNC\\attacker\\share\\NspDolbyMft.dll", stripped));
  assert(mft_guard::strip_extended_prefix(
      L"\\\\?\\C:\\ProgramData\\Merula\\MftRuntime\\v1\\NspDolbyMft.dll",
      stripped));
  assert(stripped ==
         L"C:\\ProgramData\\Merula\\MftRuntime\\v1\\NspDolbyMft.dll");

  // Filename matching.
  assert(mft_guard::filename_equals_ci(
      L"C:\\ProgramData\\Merula\\MftRuntime\\v1\\nspdolbymft.dll",
      L"NspDolbyMft.dll"));
  assert(!mft_guard::filename_equals_ci(
      L"C:\\ProgramData\\Merula\\MftRuntime\\v1\\evil.dll",
      L"NspDolbyMft.dll"));

  // Safe filename validation for log files.
  assert(mft_guard::is_safe_filename(L"route-watch.jsonl"));
  assert(!mft_guard::is_safe_filename(nullptr));
  assert(!mft_guard::is_safe_filename(L""));
  assert(!mft_guard::is_safe_filename(L"."));
  assert(!mft_guard::is_safe_filename(L".."));
  assert(!mft_guard::is_safe_filename(L"sub\\route-watch.jsonl"));
  assert(!mft_guard::is_safe_filename(L"sub/route-watch.jsonl"));
  assert(!mft_guard::is_safe_filename(L"route-watch.jsonl:ads"));
}

#ifdef _WIN32

static bool write_text_file(const std::wstring &path, const std::string &data) {
  mft_guard::ScopedHandle h(CreateFileW(path.c_str(), GENERIC_WRITE, 0, nullptr,
                                        CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL,
                                        nullptr));
  if (!h.valid())
    return false;
  DWORD written = 0;
  return WriteFile(h.value, data.data(), static_cast<DWORD>(data.size()),
                   &written, nullptr) &&
         written == data.size();
}

static bool read_text_file(const std::wstring &path, std::string &out) {
  out.clear();
  mft_guard::ScopedHandle h(CreateFileW(
      path.c_str(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr,
      OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr));
  if (!h.valid())
    return false;
  char buf[4096];
  DWORD n = 0;
  while (ReadFile(h.value, buf, sizeof(buf), &n, nullptr) && n > 0) {
    out.append(buf, n);
  }
  return true;
}

static bool run_cmd_quiet(const std::wstring &cmd_line) {
  std::wstring mutable_cmd = cmd_line;
  STARTUPINFOW si{};
  si.cb = sizeof(si);
  PROCESS_INFORMATION pi{};
  if (!CreateProcessW(nullptr, mutable_cmd.data(), nullptr, nullptr, FALSE,
                      CREATE_NO_WINDOW, nullptr, nullptr, &si, &pi)) {
    return false;
  }
  CloseHandle(pi.hThread);
  mft_guard::ScopedHandle proc(pi.hProcess);
  if (WaitForSingleObject(proc.value, 15000) != WAIT_OBJECT_0)
    return false;
  DWORD code = 1;
  return GetExitCodeProcess(proc.value, &code) && code == 0;
}

static void remove_tree_best_effort(const std::wstring &dir) {
  run_cmd_quiet(L"cmd.exe /c rmdir /s /q \"" + dir + L"\"");
}

static bool has_app_package_rx_without_write(const std::wstring &path,
                                             bool is_dir) {
  const DWORD flags =
      is_dir ? FILE_FLAG_BACKUP_SEMANTICS : FILE_ATTRIBUTE_NORMAL;
  mft_guard::ScopedHandle h(CreateFileW(
      path.c_str(), READ_CONTROL,
      FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
      OPEN_EXISTING, flags, nullptr));
  if (!h.valid())
    return false;

  PACL dacl = nullptr;
  PSECURITY_DESCRIPTOR sd = nullptr;
  if (GetSecurityInfo(h.value, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION,
                      nullptr, nullptr, &dacl, nullptr, &sd) != ERROR_SUCCESS ||
      !sd || !dacl) {
    if (sd)
      LocalFree(sd);
    return false;
  }
  struct LocalGuard {
    PSECURITY_DESCRIPTOR p;
    ~LocalGuard() {
      if (p)
        LocalFree(p);
    }
  } sd_guard{sd};

  SECURITY_DESCRIPTOR_CONTROL control = 0;
  DWORD rev = 0;
  if (!GetSecurityDescriptorControl(sd, &control, &rev))
    return false;
  if (is_dir && (control & SE_DACL_PROTECTED) == 0)
    return false;

  SID_IDENTIFIER_AUTHORITY app_pkg_authority = {{0, 0, 0, 0, 0, 15}};
  PSID app_pkg_sid = nullptr;
  if (!AllocateAndInitializeSid(&app_pkg_authority, 2, 2, 1, 0, 0, 0, 0, 0, 0,
                                &app_pkg_sid) ||
      !app_pkg_sid) {
    return false;
  }
  struct SidGuard {
    PSID s;
    ~SidGuard() {
      if (s)
        FreeSid(s);
    }
  } sid_guard{app_pkg_sid};

  ACL_SIZE_INFORMATION info{};
  if (!GetAclInformation(dacl, &info, sizeof(info), AclSizeInformation))
    return false;

  constexpr DWORD kWriteBits = FILE_WRITE_DATA | FILE_APPEND_DATA |
                               FILE_WRITE_EA | FILE_DELETE_CHILD |
                               FILE_WRITE_ATTRIBUTES | DELETE | WRITE_DAC |
                               WRITE_OWNER | GENERIC_WRITE | GENERIC_ALL;
  constexpr DWORD kReadExecBits = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;

  bool found_rx = false;
  for (DWORD i = 0; i < info.AceCount; ++i) {
    LPVOID ace = nullptr;
    if (!GetAce(dacl, i, &ace) || !ace)
      return false;
    const auto *hdr = static_cast<const ACE_HEADER *>(ace);
    if (hdr->AceType != ACCESS_ALLOWED_ACE_TYPE)
      continue;
    const auto *allowed = static_cast<const ACCESS_ALLOWED_ACE *>(ace);
    PSID sid =
        const_cast<PSID>(reinterpret_cast<const void *>(&allowed->SidStart));
    if (!EqualSid(sid, app_pkg_sid))
      continue;
    if ((allowed->Mask & kWriteBits) != 0)
      return false;
    if ((allowed->Mask & kReadExecBits) == kReadExecBits ||
        (allowed->Mask & (GENERIC_READ | GENERIC_EXECUTE)) ==
            (GENERIC_READ | GENERIC_EXECUTE)) {
      found_rx = true;
    }
  }
  return found_rx;
}

static bool has_protected_dacl_without_app_package_ace(
    const std::wstring &path) {
  mft_guard::ScopedHandle h(CreateFileW(
      path.c_str(), READ_CONTROL,
      FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
      OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, nullptr));
  if (!h.valid())
    return false;

  PACL dacl = nullptr;
  PSECURITY_DESCRIPTOR sd = nullptr;
  if (GetSecurityInfo(h.value, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION,
                      nullptr, nullptr, &dacl, nullptr, &sd) != ERROR_SUCCESS ||
      !sd || !dacl) {
    if (sd)
      LocalFree(sd);
    return false;
  }
  struct LocalGuard {
    PSECURITY_DESCRIPTOR p;
    ~LocalGuard() {
      if (p)
        LocalFree(p);
    }
  } sd_guard{sd};

  SECURITY_DESCRIPTOR_CONTROL control = 0;
  DWORD rev = 0;
  if (!GetSecurityDescriptorControl(sd, &control, &rev))
    return false;
  if ((control & SE_DACL_PROTECTED) == 0)
    return false;

  SID_IDENTIFIER_AUTHORITY app_pkg_authority = {{0, 0, 0, 0, 0, 15}};
  PSID app_pkg_sid = nullptr;
  if (!AllocateAndInitializeSid(&app_pkg_authority, 2, 2, 1, 0, 0, 0, 0, 0, 0,
                                &app_pkg_sid) ||
      !app_pkg_sid) {
    return false;
  }
  struct SidGuard {
    PSID s;
    ~SidGuard() {
      if (s)
        FreeSid(s);
    }
  } sid_guard{app_pkg_sid};

  ACL_SIZE_INFORMATION info{};
  if (!GetAclInformation(dacl, &info, sizeof(info), AclSizeInformation))
    return false;

  for (DWORD i = 0; i < info.AceCount; ++i) {
    LPVOID ace = nullptr;
    if (!GetAce(dacl, i, &ace) || !ace)
      return false;
    const auto *hdr = static_cast<const ACE_HEADER *>(ace);
    PSID sid = nullptr;
    if (hdr->AceType == ACCESS_ALLOWED_ACE_TYPE) {
      const auto *allowed = static_cast<const ACCESS_ALLOWED_ACE *>(ace);
      sid = const_cast<PSID>(
          reinterpret_cast<const void *>(&allowed->SidStart));
    } else if (hdr->AceType == ACCESS_DENIED_ACE_TYPE) {
      const auto *denied = static_cast<const ACCESS_DENIED_ACE *>(ace);
      sid =
          const_cast<PSID>(reinterpret_cast<const void *>(&denied->SidStart));
    } else {
      continue;
    }
    if (EqualSid(sid, app_pkg_sid))
      return false;
  }
  return true;
}

static void test_registered_mft_classification() {
  const std::wstring staging = L"C:\\ProgramData\\Merula\\MftRuntime";
  const std::wstring local = L"C:\\Users\\alice\\AppData\\Local";

  assert(classify_registered_mft_path(
             L"C:\\ProgramData\\Merula\\MftRuntime\\abcd1234\\NspDolbyMft.dll",
             staging, local) == RegisteredMftOrigin::TrustedStaged);
  assert(classify_registered_mft_path(
             L"C:\\Users\\alice\\AppData\\Local\\Packages\\Microsoft."
             L"ZuneVideo_8wekyb3d8bbwe\\LocalState\\Merula-Mft\\abcd1234\\NspD"
             L"olbyMft.dll",
             staging, local) == RegisteredMftOrigin::LegacyLocalState);
  assert(classify_registered_mft_path(
             L"C:\\Users\\alice\\AppData\\Local\\Packages\\Microsoft."
             L"ZuneVideo_8wekyb3d8bbwe\\LocalState\\NSP-Mft-FSA\\abcd1234\\Nsp"
             L"DolbyMft.dll",
             staging, local) == RegisteredMftOrigin::LegacyLocalState);
  assert(classify_registered_mft_path(
             L"C:\\Users\\alice\\AppData\\Local\\Temp\\NspDolbyMft.dll",
             staging, local) == RegisteredMftOrigin::Foreign);
  assert(classify_registered_mft_path(
             L"C:\\ProgramData\\Merula\\MftRuntime\\abcd1234\\evil.dll",
             staging, local) == RegisteredMftOrigin::Foreign);
}

static void check_stage_rc(const char *stage_name, int actual, int expected,
                           int line) {
  if (actual != expected) {
    std::fprintf(stderr,
                 "staging_security_test FAIL at line %d [%s]: rc=%d "
                 "(expected %d, last_error=%lu)\n",
                 line, stage_name, actual, expected,
                 static_cast<unsigned long>(GetLastError()));
    std::fflush(stderr);
    std::exit(1);
  }
}

static void check_stage_nonzero(const char *stage_name, int actual, int line) {
  if (actual == 0) {
    std::fprintf(stderr,
                 "staging_security_test FAIL at line %d [%s]: rc=0 "
                 "(expected non-zero failure)\n",
                 line, stage_name);
    std::fflush(stderr);
    std::exit(1);
  }
}

static void check_bool(const char *stage_name, bool cond, int line) {
  if (!cond) {
    std::fprintf(stderr,
                 "staging_security_test FAIL at line %d [%s]: check returned "
                 "false (last_error=%lu)\n",
                 line, stage_name,
                 static_cast<unsigned long>(GetLastError()));
    std::fflush(stderr);
    std::exit(1);
  }
}

static PSECURITY_DESCRIPTOR parse_descriptor(const std::wstring &sddl) {
  PSECURITY_DESCRIPTOR sd = nullptr;
  check_bool("parse_fixture_acl",
             ConvertStringSecurityDescriptorToSecurityDescriptorW(
                 sddl.c_str(), SDDL_REVISION_1, &sd, nullptr) && sd,
             __LINE__);
  return sd;
}

static void test_scheduler_parent_acl() {
  // Tests with explicit SIDs also run as an ordinary user, without creating
  // any protected files or needing an administrator token.
  const std::wstring admins = L"(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
  const std::wstring base = L"O:BAD:P" + admins;
  const std::wstring rx = L"(A;OICI;FRFX;;;S-1-5-21-1-2-3-1000)";
  PSID user = nullptr;
  check_bool("fixture_user",
             ConvertStringSidToSidW(L"S-1-5-21-1-2-3-1000", &user) != FALSE,
             __LINE__);
  auto check = [user](const char *name, const std::wstring &sddl, bool ok) {
    auto sd = parse_descriptor(sddl);
    check_bool(name, mft_guard::scheduler_parent_acl(sd, user) == ok, __LINE__);
    LocalFree(sd);
  };
  check("scheduler_parent_user_read", base + rx, true);
  check("scheduler_parent_system_owner", L"O:SYD:P" + admins, true);
  check("reject_owner", L"O:BUD:P" + admins + rx, false);
  check("reject_inheritance", L"O:BAD:" + admins + rx, false);
  check("reject_null_dacl", L"O:BAD:PNO_ACCESS_CONTROL", false);
  check("reject_missing_system", L"O:BAD:P(A;OICI;FA;;;BA)" + rx, false);
  check("reject_missing_admin", L"O:BAD:P(A;OICI;FA;;;SY)" + rx, false);
  check("reject_users", base + L"(A;OICI;FRFX;;;BU)", false);
  check("reject_app_packages", base + L"(A;OICI;FRFX;;;S-1-15-2-1)", false);
  check("reject_other_user", base + L"(A;;FR;;;S-1-5-21-1-2-3-1001)", false);
  check("reject_user_write", base + L"(A;;FW;;;S-1-5-21-1-2-3-1000)", false);
  check("reject_user_delete", base + L"(A;;SD;;;S-1-5-21-1-2-3-1000)", false);
  check("reject_inherit_only", base + L"(A;OICIIO;FA;;;BU)", false);
  check("reject_deny", L"O:BAD:P(D;;FR;;;WD)" + admins, false);
  LocalFree(user);
}

static std::vector<BYTE> make_standard_allow_ace(BYTE ace_type, DWORD mask,
                                                 PSID sid) {
  const DWORD sid_len = GetLengthSid(sid);
  const WORD ace_size = static_cast<WORD>(
      (offsetof(ACCESS_ALLOWED_ACE, SidStart) + sid_len + 3u) & ~3u);
  std::vector<BYTE> buf(ace_size, 0);
  auto *ace = reinterpret_cast<ACCESS_ALLOWED_ACE *>(buf.data());
  ace->Header.AceType = ace_type;
  ace->Header.AceFlags = 0;
  ace->Header.AceSize = ace_size;
  ace->Mask = mask;
  std::memcpy(&ace->SidStart, sid, sid_len);
  return buf;
}

static std::vector<BYTE> make_object_allow_ace(BYTE ace_type, DWORD mask,
                                               DWORD obj_flags, PSID sid) {
  const DWORD sid_len = GetLengthSid(sid);
  size_t sid_offset = sizeof(merula_win32_object_ace_prefix_t);
  if ((obj_flags & ACE_OBJECT_TYPE_PRESENT) != 0)
    sid_offset += 16;
  if ((obj_flags & ACE_INHERITED_OBJECT_TYPE_PRESENT) != 0)
    sid_offset += 16;
  const WORD ace_size = static_cast<WORD>((sid_offset + sid_len + 3u) & ~3u);
  std::vector<BYTE> buf(ace_size, 0);
  auto *obj = reinterpret_cast<merula_win32_object_ace_prefix_t *>(buf.data());
  obj->Header.AceType = ace_type;
  obj->Header.AceFlags = 0;
  obj->Header.AceSize = ace_size;
  obj->Mask = mask;
  obj->Flags = obj_flags;
  std::memcpy(buf.data() + sid_offset, sid, sid_len);
  return buf;
}

static void test_fail_closed_ace_parsing() {
  BYTE admin_sid[SECURITY_MAX_SID_SIZE]{};
  DWORD admin_size = sizeof(admin_sid);
  BYTE system_sid[SECURITY_MAX_SID_SIZE]{};
  DWORD system_size = sizeof(system_sid);
  BYTE users_sid[SECURITY_MAX_SID_SIZE]{};
  DWORD users_size = sizeof(users_sid);
  mft_guard::detail::AllApplicationPackagesSid app_pkg_sid;
  check_bool("ace_test_init_sids",
             CreateWellKnownSid(WinBuiltinAdministratorsSid, nullptr, admin_sid,
                                &admin_size) &&
                 CreateWellKnownSid(WinLocalSystemSid, nullptr, system_sid,
                                    &system_size) &&
                 CreateWellKnownSid(WinBuiltinUsersSid, nullptr, users_sid,
                                    &users_size) &&
                 app_pkg_sid.init(),
             __LINE__);

  mft_guard::detail::AclVerificationPolicy handle_policy{};
  handle_policy.require_trusted_owner = true;
  handle_policy.reject_non_admin_write = true;
  handle_policy.exempt_dir_creator_owner_inherit_only = true;
  handle_policy.require_dacl_protected_on_dir = false;
  handle_policy.require_staging_rx = false;

  mft_guard::detail::AclVerificationPolicy staging_policy{};
  staging_policy.require_trusted_owner = true;
  staging_policy.reject_non_admin_write = true;
  staging_policy.exempt_dir_creator_owner_inherit_only = false;
  staging_policy.require_dacl_protected_on_dir = true;
  staging_policy.require_staging_rx = true;

  auto eval_with_extra_ace = [&](const char *name,
                                 const std::vector<BYTE> *extra_ace,
                                 bool expected) {
    std::vector<std::vector<BYTE>> aces;
    aces.push_back(make_standard_allow_ace(ACCESS_ALLOWED_ACE_TYPE,
                                           FILE_ALL_ACCESS, system_sid));
    aces.push_back(make_standard_allow_ace(ACCESS_ALLOWED_ACE_TYPE,
                                           FILE_ALL_ACCESS, admin_sid));
    aces.push_back(make_standard_allow_ace(
        ACCESS_ALLOWED_ACE_TYPE, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
        users_sid));
    aces.push_back(make_standard_allow_ace(
        ACCESS_ALLOWED_ACE_TYPE, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
        app_pkg_sid.value));
    if (extra_ace)
      aces.push_back(*extra_ace);

    size_t total_size = sizeof(ACL);
    for (const auto &a : aces)
      total_size += a.size();
    total_size = (total_size + 3u) & ~3u;

    std::vector<BYTE> acl_buf(total_size, 0);
    auto *dacl = reinterpret_cast<PACL>(acl_buf.data());
    dacl->AclRevision = ACL_REVISION_DS;
    dacl->AclSize = static_cast<WORD>(total_size);
    dacl->AceCount = static_cast<WORD>(aces.size());
    size_t offset = sizeof(ACL);
    for (const auto &a : aces) {
      std::memcpy(acl_buf.data() + offset, a.data(), a.size());
      offset += a.size();
    }

    SECURITY_DESCRIPTOR sd{};
    check_bool("ace_test_init_sd",
               InitializeSecurityDescriptor(&sd, SECURITY_DESCRIPTOR_REVISION) &&
                   SetSecurityDescriptorOwner(&sd, admin_sid, FALSE) &&
                   SetSecurityDescriptorDacl(&sd, TRUE, dacl, FALSE) &&
                   SetSecurityDescriptorControl(&sd, SE_DACL_PROTECTED,
                                                SE_DACL_PROTECTED),
               __LINE__);

    const bool handle_res =
        mft_guard::detail::verify_security_descriptor_acl_with_policy(
            &sd, admin_sid, dacl, false, handle_policy);
    const bool staging_res =
        mft_guard::detail::verify_security_descriptor_acl_with_policy(
            &sd, admin_sid, dacl, false, staging_policy);
    check_bool(name, handle_res == expected && staging_res == expected,
               __LINE__);
  };

  // Baseline clean DACL passes both handle and staging policies.
  eval_with_extra_ace("ace_baseline_clean", nullptr, true);

  // Callback allow ACE granting write to BUILTIN\Users must be rejected.
  auto cb_users_write = make_standard_allow_ace(
      ACCESS_ALLOWED_CALLBACK_ACE_TYPE, FILE_WRITE_DATA, users_sid);
  eval_with_extra_ace("ace_reject_callback_allow_users_write", &cb_users_write,
                      false);

  // Callback allow ACE granting write to BUILTIN\Administrators stays allowed.
  auto cb_admin_write = make_standard_allow_ace(
      ACCESS_ALLOWED_CALLBACK_ACE_TYPE, FILE_WRITE_DATA, admin_sid);
  eval_with_extra_ace("ace_allow_callback_allow_admin_write", &cb_admin_write,
                      true);

  // Object allow ACEs (0, 1, and 2 GUIDs) granting write to Users must fail.
  auto obj_no_guid = make_object_allow_ace(ACCESS_ALLOWED_OBJECT_ACE_TYPE,
                                           FILE_WRITE_DATA, 0, users_sid);
  eval_with_extra_ace("ace_reject_object_allow_0guid_users_write", &obj_no_guid,
                      false);

  auto obj_1_guid = make_object_allow_ace(ACCESS_ALLOWED_OBJECT_ACE_TYPE,
                                          FILE_WRITE_DATA,
                                          ACE_OBJECT_TYPE_PRESENT, users_sid);
  eval_with_extra_ace("ace_reject_object_allow_1guid_users_write", &obj_1_guid,
                      false);

  auto obj_2_guids = make_object_allow_ace(
      ACCESS_ALLOWED_OBJECT_ACE_TYPE, FILE_WRITE_DATA,
      ACE_OBJECT_TYPE_PRESENT | ACE_INHERITED_OBJECT_TYPE_PRESENT, users_sid);
  eval_with_extra_ace("ace_reject_object_allow_2guid_users_write", &obj_2_guids,
                      false);

  // Callback-object allow ACE granting write to Users must fail.
  auto cb_obj_write = make_object_allow_ace(
      ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE, FILE_WRITE_DATA,
      ACE_OBJECT_TYPE_PRESENT, users_sid);
  eval_with_extra_ace("ace_reject_callback_object_allow_users_write",
                      &cb_obj_write, false);

  // Unknown ACE type must fail closed.
  std::vector<BYTE> unknown_ace(16, 0);
  auto *unknown_hdr = reinterpret_cast<ACE_HEADER *>(unknown_ace.data());
  unknown_hdr->AceType = 0x7F;
  unknown_hdr->AceFlags = 0;
  unknown_hdr->AceSize = 16;
  eval_with_extra_ace("ace_reject_unknown_type", &unknown_ace, false);

  // Truncated allow ACE (AceSize < sizeof(ACCESS_ALLOWED_ACE)) must fail closed.
  std::vector<BYTE> truncated_ace(8, 0);
  auto *trunc_hdr = reinterpret_cast<ACE_HEADER *>(truncated_ace.data());
  trunc_hdr->AceType = ACCESS_ALLOWED_ACE_TYPE;
  trunc_hdr->AceFlags = 0;
  trunc_hdr->AceSize = 8;
  eval_with_extra_ace("ace_reject_truncated_allow", &truncated_ace, false);

  // Known non-granting ACE type (SYSTEM_MANDATORY_LABEL_ACE_TYPE) is skipped.
  auto label_ace = make_standard_allow_ace(SYSTEM_MANDATORY_LABEL_ACE_TYPE, 1u,
                                           users_sid);
  eval_with_extra_ace("ace_skip_known_non_granting", &label_ace, true);
}

static std::wstring scheduler_parent_sddl(const std::wstring &dir) {
  constexpr auto fields = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
  PSECURITY_DESCRIPTOR sd = nullptr;
  check_bool("read_parent_acl",
             GetNamedSecurityInfoW(dir.c_str(), SE_FILE_OBJECT, fields,
                                   nullptr, nullptr, nullptr, nullptr, &sd) ==
                     ERROR_SUCCESS &&
                 sd,
             __LINE__);
  LPWSTR text = nullptr;
  check_bool("format_parent_acl",
             ConvertSecurityDescriptorToStringSecurityDescriptorW(
                 sd, SDDL_REVISION_1, fields, &text, nullptr) != FALSE,
             __LINE__);
  std::wstring result(text);
  LocalFree(text);
  LocalFree(sd);
  return result;
}

static void create_scheduler_fixture(const std::wstring &parent) {
  BYTE sid[SECURITY_MAX_SID_SIZE]{};
  LPWSTR user = nullptr;
  check_bool("read_process_user",
             mft_guard::process_user_sid(sid) && ConvertSidToStringSidW(sid, &user),
             __LINE__);
  std::wstring sddl = L"O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
  if (!IsWellKnownSid(sid, WinLocalSystemSid))
    sddl += std::wstring(L"(A;OICI;FRFX;;;") + user + L")";
  LocalFree(user);
  auto sd = parse_descriptor(sddl);
  SECURITY_ATTRIBUTES sa{sizeof(SECURITY_ATTRIBUTES), sd, FALSE};
  check_bool("create_shared_parent", CreateDirectoryW(parent.c_str(), &sa) != 0,
             __LINE__);
  check_bool("set_parent_owner",
             SetFileSecurityW(parent.c_str(), OWNER_SECURITY_INFORMATION, sd) != 0,
             __LINE__);
  LocalFree(sd);
}

static void test_windows_staging_acl_reparse_and_hash() {
  wchar_t temp_buf[MAX_PATH]{};
  const DWORD n = GetTempPathW(MAX_PATH, temp_buf);
  check_bool("get_temp_path", n > 0 && n < MAX_PATH, __LINE__);
  wchar_t long_temp_buf[4096]{};
  const DWORD ln = GetLongPathNameW(temp_buf, long_temp_buf, 4096);
  const std::wstring temp_dir =
      (ln > 0 && ln < 4096) ? std::wstring(long_temp_buf, ln)
                            : std::wstring(temp_buf, n);
  const std::wstring base = temp_dir + L"merula-mft-sec-test-" +
                            std::to_wstring(GetCurrentProcessId());
  remove_tree_best_effort(base);
  check_bool("create_base_dir", CreateDirectoryW(base.c_str(), nullptr) != 0,
             __LINE__);

  const std::wstring src_dir = base + L"\\src";
  const bool elevated = mft_guard::is_process_elevated();
  const std::wstring parent = base + L"\\Merula";
  const std::wstring stage_root = (elevated ? parent : base) + L"\\MftRuntime";
  std::wstring original_parent;
  check_bool("reject_absent_parent", !mft_guard::verify_scheduler_parent(parent),
             __LINE__);
  check_bool("guard_did_not_create_parent",
             GetFileAttributesW(parent.c_str()) == INVALID_FILE_ATTRIBUTES,
             __LINE__);
  if (elevated) {
    create_scheduler_fixture(parent);
    original_parent = scheduler_parent_sddl(parent);
    check_bool("verify_shared_parent", mft_guard::verify_scheduler_parent(parent),
               __LINE__);
    check_bool("parent_is_not_staging",
               !mft_guard::verify_protected_staging_policy(parent, true, true),
               __LINE__);
  }
  check_bool("create_src_dir", CreateDirectoryW(src_dir.c_str(), nullptr) != 0,
             __LINE__);

  const wchar_t *names[] = {L"NspDolbyMft.dll", L"NspMftRoute.dll"};
  check_bool("write_src_mft",
             write_text_file(src_dir + L"\\NspDolbyMft.dll", "fixture-mft-v1"),
             __LINE__);
  check_bool(
      "write_src_route",
      write_text_file(src_dir + L"\\NspMftRoute.dll", "fixture-route-v1"),
      __LINE__);

  std::printf("staging_security_test: elevated=%d\n", elevated ? 1 : 0);
  std::fflush(stdout);

  // 1. Clean staging into a protected directory succeeds, establishes trusted
  //    owner + protected DACL, and grants S-1-15-2-1 RX only on dirs & files.
  std::wstring staged_dir;
  const int rc_ok = stage_and_verify_binaries(src_dir, stage_root, names, 2,
                                              elevated, staged_dir);
  check_stage_rc("clean_staging", rc_ok, 0, __LINE__);
  check_bool("clean_staging_root_rx",
             has_app_package_rx_without_write(stage_root, true), __LINE__);
  check_bool("clean_staging_dir_rx",
             has_app_package_rx_without_write(staged_dir, true), __LINE__);
  check_bool("clean_staging_mft_rx",
             has_app_package_rx_without_write(
                 staged_dir + L"\\NspDolbyMft.dll", false),
             __LINE__);
  check_bool("clean_staging_route_rx",
             has_app_package_rx_without_write(
                 staged_dir + L"\\NspMftRoute.dll", false),
             __LINE__);
  check_bool(
      "clean_staging_root_policy",
      mft_guard::verify_protected_staging_policy(stage_root, true, elevated),
      __LINE__);
  check_bool(
      "clean_staging_dir_policy",
      mft_guard::verify_protected_staging_policy(staged_dir, true, elevated),
      __LINE__);
  check_bool("clean_staging_mft_policy",
             mft_guard::verify_protected_staging_policy(
                 staged_dir + L"\\NspDolbyMft.dll", false, elevated),
             __LINE__);
  check_bool("clean_staging_route_policy",
             mft_guard::verify_protected_staging_policy(
                 staged_dir + L"\\NspMftRoute.dll", false, elevated),
             __LINE__);

  // 2. Clean reuse of existing protected staging directory and copied files.
  std::wstring staged_dir_reuse;
  const int rc_reuse = stage_and_verify_binaries(src_dir, stage_root, names, 2,
                                                 elevated, staged_dir_reuse);
  check_stage_rc("clean_reuse", rc_reuse, 0, __LINE__);
  if (elevated) {
    check_bool("reuse_shared_parent",
               mft_guard::verify_scheduler_parent(parent) &&
                   scheduler_parent_sddl(parent) == original_parent,
               __LINE__);
    check_bool("reject_child_acl_on_parent",
               !mft_guard::verify_scheduler_parent(stage_root), __LINE__);
    const auto link = base + L"\\alias";
    if (run_cmd_quiet(L"cmd.exe /c mklink /J \"" + link + L"\" \"" +
                      parent + L"\""))
      check_bool("reject_parent_junction",
                 !mft_guard::verify_scheduler_parent(link), __LINE__);
  }
  check_bool("clean_reuse_same_dir",
             mft_guard::iequals_ascii(staged_dir, staged_dir_reuse), __LINE__);
  check_bool("clean_reuse_mft_rx",
             has_app_package_rx_without_write(
                 staged_dir_reuse + L"\\NspDolbyMft.dll", false),
             __LINE__);
  check_bool("clean_reuse_route_rx",
             has_app_package_rx_without_write(
                 staged_dir_reuse + L"\\NspMftRoute.dll", false),
             __LINE__);

  // 3. Hash mismatch on a pre-existing staged binary must fail closed (rc == 40).
  check_bool(
      "tamper_staged_mft",
      write_text_file(staged_dir + L"\\NspDolbyMft.dll", "tampered-mft"),
      __LINE__);
  std::wstring staged_dir_2;
  const int rc_hash = stage_and_verify_binaries(src_dir, stage_root, names, 2,
                                                elevated, staged_dir_2);
  check_stage_rc("hash_mismatch_reject", rc_hash, 40, __LINE__);

  // Restore clean binary for subsequent checks.
  check_bool(
      "restore_staged_mft",
      write_text_file(staged_dir + L"\\NspDolbyMft.dll", "fixture-mft-v1"),
      __LINE__);
  const int rc_restore = stage_and_verify_binaries(src_dir, stage_root, names,
                                                   2, elevated, staged_dir_2);
  check_stage_rc("restore_clean_reuse", rc_restore, 0, __LINE__);

  // 4. Reparse point (directory junction) in staging root must be rejected.
  const std::wstring outside_dir = base + L"\\outside";
  check_bool("create_outside_dir",
             CreateDirectoryW(outside_dir.c_str(), nullptr) != 0, __LINE__);
  check_bool(
      "write_outside_mft",
      write_text_file(outside_dir + L"\\NspDolbyMft.dll", "fixture-mft-v1"),
      __LINE__);
  const std::wstring junction_path = stage_root + L"\\junction-link";
  if (run_cmd_quiet(L"cmd.exe /c mklink /J \"" + junction_path + L"\" \"" +
                    outside_dir + L"\"")) {
    std::wstring resolved;
    check_bool("reject_junction",
               !mft_guard::verify_path_under_trusted_root(
                   stage_root, junction_path + L"\\NspDolbyMft.dll", false,
                   elevated, resolved),
               __LINE__);
  }

  // 5. Elevated ACL & protected-policy enforcement rejects untrusted objects.
  if (elevated) {
    std::wstring dummy_out;

    // 5a. Re-enabling inheritance (clearing SE_DACL_PROTECTED) on reuse must fail.
    check_bool("clear_dacl_protected",
               run_cmd_quiet(L"icacls.exe \"" + staged_dir +
                             L"\" /inheritance:e /Q"),
               __LINE__);
    check_bool("reject_unprotected_reuse_dir",
               !mft_guard::create_protected_staging_directory(staged_dir, true),
               __LINE__);
    const int rc_unprotected = stage_and_verify_binaries(
        src_dir, stage_root, names, 2, true, dummy_out);
    check_stage_rc("reject_unprotected_reuse_stage", rc_unprotected, 25,
                   __LINE__);

    // 5b. Protected dir missing ALL APPLICATION PACKAGES (S-1-15-2-1) RX must fail on reuse.
    check_bool(
        "remove_app_pkg_rx",
        run_cmd_quiet(L"icacls.exe \"" + staged_dir +
                      L"\" /inheritance:r /remove *S-1-15-2-1 /Q"),
        __LINE__);
    check_bool("precond_missing_app_pkg_protected_no_ace",
               has_protected_dacl_without_app_package_ace(staged_dir),
               __LINE__);
    check_bool("precond_missing_app_pkg_no_rx",
               !has_app_package_rx_without_write(staged_dir, true), __LINE__);
    check_bool("reject_missing_app_pkg_reuse_dir",
               !mft_guard::create_protected_staging_directory(staged_dir, true),
               __LINE__);
    const int rc_no_app_pkg = stage_and_verify_binaries(
        src_dir, stage_root, names, 2, true, dummy_out);
    check_stage_rc("reject_missing_app_pkg_reuse_stage", rc_no_app_pkg, 25,
                   __LINE__);

    // 5c. Restore protected ACL and verify reuse succeeds again, then verify
    //     direct verify_handle_acl checks (including CREATOR OWNER
    //     INHERIT_ONLY_ACE divergence from verify_protected_staging_policy) and
    //     create_protected_staging_file before testing BUILTIN\Users Modify.
    check_bool(
        "restore_protected_dir_acl",
        run_cmd_quiet(
            L"icacls.exe \"" + staged_dir +
            L"\" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F "
            L"/grant:r *S-1-5-32-544:(OI)(CI)F "
            L"/grant:r *S-1-5-32-545:(OI)(CI)RX "
            L"/grant:r *S-1-15-2-1:(OI)(CI)RX /Q"),
        __LINE__);
    check_bool("restore_protected_dir_rx",
               has_app_package_rx_without_write(staged_dir, true), __LINE__);
    check_stage_rc("restore_protected_dir_reuse",
                   stage_and_verify_binaries(src_dir, stage_root, names, 2,
                                             true, dummy_out),
                   0, __LINE__);

    {
      check_bool("verify_handle_acl_rejects_null",
                 !mft_guard::verify_handle_acl(nullptr, false), __LINE__);
      check_bool("verify_handle_acl_rejects_invalid",
                 !mft_guard::verify_handle_acl(INVALID_HANDLE_VALUE, true),
                 __LINE__);
      mft_guard::ScopedHandle dir_h(CreateFileW(
          staged_dir.c_str(), READ_CONTROL | FILE_READ_ATTRIBUTES,
          FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
          OPEN_EXISTING,
          FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, nullptr));
      check_bool("verify_handle_acl_open_dir", dir_h.valid(), __LINE__);
      check_bool("verify_handle_acl_dir_ok",
                 mft_guard::verify_handle_acl(dir_h.value, true), __LINE__);
      check_bool("verify_handle_acl_dir_type_mismatch",
                 !mft_guard::verify_handle_acl(dir_h.value, false), __LINE__);

      const std::wstring cfg_path = staged_dir + L"\\merula-mft.ini";
      check_bool("create_protected_staging_file_new",
                 mft_guard::create_protected_staging_file(cfg_path, true),
                 __LINE__);
      check_bool("create_protected_staging_file_existing",
                 mft_guard::create_protected_staging_file(cfg_path, true),
                 __LINE__);
      check_bool("create_protected_staging_file_policy",
                 mft_guard::verify_protected_staging_policy(cfg_path, false,
                                                            true),
                 __LINE__);
      mft_guard::ScopedHandle file_h(CreateFileW(
          cfg_path.c_str(), READ_CONTROL | FILE_READ_ATTRIBUTES,
          FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
          OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
          nullptr));
      check_bool("verify_handle_acl_open_file", file_h.valid(), __LINE__);
      check_bool("verify_handle_acl_file_ok",
                 mft_guard::verify_handle_acl(file_h.value, false), __LINE__);
      check_bool("verify_handle_acl_file_type_mismatch",
                 !mft_guard::verify_handle_acl(file_h.value, true), __LINE__);

      // End-to-end NTFS handle test: an ACCESS_ALLOWED_CALLBACK_ACE_TYPE
      // granting write to BUILTIN\Users must be rejected by both
      // verify_handle_acl and verify_protected_staging_policy.
      {
        const std::wstring cb_path = staged_dir + L"\\callback-ace-probe.ini";
        check_bool("cb_probe_create",
                   mft_guard::create_protected_staging_file(cb_path, true),
                   __LINE__);
        mft_guard::ScopedHandle cb_h(CreateFileW(
            cb_path.c_str(), READ_CONTROL | FILE_READ_ATTRIBUTES | WRITE_DAC,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
            OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            nullptr));
        check_bool("cb_probe_open", cb_h.valid(), __LINE__);
        check_bool("cb_probe_baseline_handle_ok",
                   mft_guard::verify_handle_acl(cb_h.value, false), __LINE__);
        check_bool("cb_probe_baseline_policy_ok",
                   mft_guard::verify_protected_staging_policy(cb_path, false,
                                                              true),
                   __LINE__);

        PSECURITY_DESCRIPTOR cb_sd = parse_descriptor(
            L"D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;BU)(A;;FRFX;;;S-1-15-2-1)"
            L"(XA;;FW;;;BU;(Member_of {SID(BU)}))");
        PACL cb_dacl = nullptr;
        BOOL cb_present = FALSE;
        BOOL cb_defaulted = FALSE;
        check_bool("cb_probe_extract_dacl",
                   GetSecurityDescriptorDacl(cb_sd, &cb_present, &cb_dacl,
                                             &cb_defaulted) &&
                       cb_present && cb_dacl,
                   __LINE__);
        check_bool(
            "cb_probe_apply_dacl",
            SetSecurityInfo(cb_h.value, SE_FILE_OBJECT,
                            DACL_SECURITY_INFORMATION |
                                PROTECTED_DACL_SECURITY_INFORMATION,
                            nullptr, nullptr, cb_dacl,
                            nullptr) == ERROR_SUCCESS,
            __LINE__);
        LocalFree(cb_sd);

        check_bool("cb_probe_reject_handle_acl",
                   !mft_guard::verify_handle_acl(cb_h.value, false), __LINE__);
        check_bool("cb_probe_reject_staging_policy",
                   !mft_guard::verify_protected_staging_policy(cb_path, false,
                                                               true),
                   __LINE__);
        cb_h.reset();
        DeleteFileW(cb_path.c_str());
      }

      // Adding CREATOR OWNER (OI)(CI)(IO)F on a directory remains allowed by
      // verify_handle_acl (explicit INHERIT_ONLY_ACE exemption) while
      // verify_protected_staging_policy rejects it under strict staging rules.
      check_bool("grant_creator_owner_io_dir",
                 run_cmd_quiet(L"icacls.exe \"" + staged_dir +
                               L"\" /grant *S-1-3-0:(OI)(CI)(IO)F /Q"),
                 __LINE__);
      check_bool("verify_handle_acl_allows_creator_owner_io_dir",
                 mft_guard::verify_handle_acl(dir_h.value, true), __LINE__);
      check_bool(
          "verify_protected_staging_policy_rejects_creator_owner_io_dir",
          !mft_guard::verify_protected_staging_policy(staged_dir, true, true),
          __LINE__);
      check_bool(
          "remove_creator_owner_io_dir",
          run_cmd_quiet(L"icacls.exe \"" + staged_dir +
                        L"\" /remove *S-1-3-0 /Q"),
          __LINE__);
      check_bool(
          "verify_protected_staging_policy_restored_after_creator_owner",
          mft_guard::verify_protected_staging_policy(staged_dir, true, true),
          __LINE__);
    }

    check_bool("grant_users_modify_dir",
               run_cmd_quiet(L"icacls.exe \"" + staged_dir +
                             L"\" /grant *S-1-5-32-545:(OI)(CI)M /Q"),
               __LINE__);
    check_bool("reject_user_writable_dir_path",
               !mft_guard::verify_path_under_trusted_root(
                   stage_root, staged_dir + L"\\NspDolbyMft.dll", false, true,
                   dummy_out),
               __LINE__);
    const int rc_user_dir = stage_and_verify_binaries(
        src_dir, stage_root, names, 2, true, dummy_out);
    check_stage_nonzero("reject_user_writable_dir_stage", rc_user_dir,
                        __LINE__);

    // 5d. Reset staged_dir to protected admin-only ACL, then make file writable by Everyone.
    check_bool(
        "reset_protected_dir_acl",
        run_cmd_quiet(
            L"icacls.exe \"" + staged_dir +
            L"\" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F "
            L"/grant:r *S-1-5-32-544:(OI)(CI)F "
            L"/grant:r *S-1-5-32-545:(OI)(CI)RX "
            L"/grant:r *S-1-15-2-1:(OI)(CI)RX /Q"),
        __LINE__);
    check_bool("grant_everyone_write_file",
               run_cmd_quiet(L"icacls.exe \"" + staged_dir +
                             L"\\NspDolbyMft.dll\" /grant *S-1-1-0:W /Q"),
               __LINE__);
    check_bool("reject_everyone_writable_file_path",
               !mft_guard::verify_path_under_trusted_root(
                   stage_root, staged_dir + L"\\NspDolbyMft.dll", false, true,
                   dummy_out),
               __LINE__);
    const int rc_everyone_file = stage_and_verify_binaries(
        src_dir, stage_root, names, 2, true, dummy_out);
    check_stage_nonzero("reject_everyone_writable_file_stage", rc_everyone_file,
                        __LINE__);
  }

  // 6. verify_route_dll_path rejects untrusted out-of-root paths.
  std::wstring route_out;
  check_bool("reject_out_of_root_route_dll",
             !mft_guard::verify_route_dll_path(
                 outside_dir + L"\\NspMftRoute.dll", route_out),
             __LINE__);

  remove_tree_best_effort(base);
}

static void test_windows_protected_log_open() {
  wchar_t temp_buf[MAX_PATH]{};
  const DWORD n = GetTempPathW(MAX_PATH, temp_buf);
  check_bool("log_get_temp_path", n > 0 && n < MAX_PATH, __LINE__);
  wchar_t long_temp_buf[4096]{};
  const DWORD ln = GetLongPathNameW(temp_buf, long_temp_buf, 4096);
  const std::wstring temp_dir =
      (ln > 0 && ln < 4096) ? std::wstring(long_temp_buf, ln)
                            : std::wstring(temp_buf, n);
  const std::wstring base = temp_dir + L"merula-mft-log-test-" +
                            std::to_wstring(GetCurrentProcessId());
  remove_tree_best_effort(base);
  check_bool("log_create_base_dir",
             CreateDirectoryW(base.c_str(), nullptr) != 0, __LINE__);

  const bool elevated = mft_guard::is_process_elevated();
  const std::wstring trusted_root = base + L"\\MftRuntime";
  const std::wstring log_dir = trusted_root + L"\\Logs";
  const std::wstring outside_dir = base + L"\\outside";

  if (elevated) {
    check_bool("log_create_trusted_root_protected",
               mft_guard::create_protected_staging_directory(trusted_root, true),
               __LINE__);
  } else {
    check_bool("log_create_trusted_root",
               CreateDirectoryW(trusted_root.c_str(), nullptr) != 0, __LINE__);
  }
  check_bool("log_create_outside_dir",
             CreateDirectoryW(outside_dir.c_str(), nullptr) != 0, __LINE__);

  // 1. Normal log creation, inheritable handle, and append across opens.
  HANDLE raw_h1 = INVALID_HANDLE_VALUE;
  check_bool("log_open_create",
             mft_guard::open_protected_log_file(
                 trusted_root, log_dir, L"route-watch.jsonl", elevated, raw_h1),
             __LINE__);
  {
    mft_guard::ScopedHandle h1(raw_h1);
    check_bool("log_h1_valid", h1.valid(), __LINE__);
    DWORD flags = 0;
    check_bool("log_h1_inheritable",
               GetHandleInformation(h1.value, &flags) != 0 &&
                   (flags & HANDLE_FLAG_INHERIT) != 0,
               __LINE__);
    const char line1[] = "{\"event\":\"start\"}\n";
    DWORD written = 0;
    check_bool("log_h1_write",
               WriteFile(h1.value, line1, sizeof(line1) - 1, &written,
                         nullptr) != 0 &&
                   written == sizeof(line1) - 1,
               __LINE__);
  }

  HANDLE raw_h2 = INVALID_HANDLE_VALUE;
  check_bool("log_open_append",
             mft_guard::open_protected_log_file(
                 trusted_root, log_dir, L"route-watch.jsonl", elevated, raw_h2),
             __LINE__);
  {
    mft_guard::ScopedHandle h2(raw_h2);
    check_bool("log_h2_valid", h2.valid(), __LINE__);
    const char line2[] = "{\"event\":\"attached\"}\n";
    DWORD written = 0;
    check_bool("log_h2_write",
               WriteFile(h2.value, line2, sizeof(line2) - 1, &written,
                         nullptr) != 0 &&
                   written == sizeof(line2) - 1,
               __LINE__);
  }

  std::string contents;
  check_bool("log_read_back",
             read_text_file(log_dir + L"\\route-watch.jsonl", contents),
             __LINE__);
  check_bool("log_contents_appended",
             contents == "{\"event\":\"start\"}\n{\"event\":\"attached\"}\n",
             __LINE__);

  // 2. Reject a directory junction as the log parent directory.
  const std::wstring junction_logs = trusted_root + L"\\LogsJunction";
  if (run_cmd_quiet(L"cmd.exe /c mklink /J \"" + junction_logs + L"\" \"" +
                    outside_dir + L"\"")) {
    HANDLE raw_bad = INVALID_HANDLE_VALUE;
    check_bool("log_reject_junction_parent",
               !mft_guard::open_protected_log_file(
                   trusted_root, junction_logs, L"route-watch.jsonl", elevated,
                   raw_bad),
               __LINE__);
    check_bool("log_reject_junction_handle_invalid",
               raw_bad == INVALID_HANDLE_VALUE, __LINE__);
    check_bool("log_reject_junction_no_outside_file",
               GetFileAttributesW((outside_dir + L"\\route-watch.jsonl")
                                      .c_str()) == INVALID_FILE_ATTRIBUTES,
               __LINE__);
  }

  // 3. Reject a symlinked log file without touching the symlink target.
  const std::wstring outside_victim = outside_dir + L"\\victim.txt";
  check_bool("log_create_outside_victim",
             write_text_file(outside_victim, "untouched"), __LINE__);
  const std::wstring symlink_log = log_dir + L"\\symlink-watch.jsonl";
  const DWORD sym_flags = elevated ? 0u : 0x2u; // ALLOW_UNPRIVILEGED_CREATE
  if (CreateSymbolicLinkW(symlink_log.c_str(), outside_victim.c_str(),
                          sym_flags) != 0) {
    HANDLE raw_sym = INVALID_HANDLE_VALUE;
    check_bool("log_reject_symlink_file",
               !mft_guard::open_protected_log_file(
                   trusted_root, log_dir, L"symlink-watch.jsonl", elevated,
                   raw_sym),
               __LINE__);
    check_bool("log_reject_symlink_handle_invalid",
               raw_sym == INVALID_HANDLE_VALUE, __LINE__);
    std::string victim_contents;
    check_bool("log_read_victim", read_text_file(outside_victim, victim_contents),
               __LINE__);
    check_bool("log_victim_untouched", victim_contents == "untouched", __LINE__);
  }

  // 4. Reject a hard-linked log file (NumberOfLinks > 1).
  const std::wstring hardlink_log = log_dir + L"\\hardlink-watch.jsonl";
  if (CreateHardLinkW(hardlink_log.c_str(), outside_victim.c_str(), nullptr) !=
      0) {
    HANDLE raw_hl = INVALID_HANDLE_VALUE;
    check_bool("log_reject_hardlink_file",
               !mft_guard::open_protected_log_file(
                   trusted_root, log_dir, L"hardlink-watch.jsonl", elevated,
                   raw_hl),
               __LINE__);
    check_bool("log_reject_hardlink_handle_invalid",
               raw_hl == INVALID_HANDLE_VALUE, __LINE__);
  }

  // 5. Elevated ACL enforcement on log directory and log file.
  if (elevated) {
    check_bool("log_dir_protected_policy",
               mft_guard::verify_protected_staging_policy(log_dir, true, true),
               __LINE__);
    check_bool("log_file_acl_valid",
               mft_guard::verify_single_object_acl(
                   log_dir + L"\\route-watch.jsonl", false),
               __LINE__);

    // Granting BUILTIN\Users Modify on log_dir must fail closed.
    check_bool("log_grant_users_modify_dir",
               run_cmd_quiet(L"icacls.exe \"" + log_dir +
                             L"\" /grant *S-1-5-32-545:(OI)(CI)M /Q"),
               __LINE__);
    HANDLE raw_acl = INVALID_HANDLE_VALUE;
    check_bool("log_reject_user_writable_dir",
               !mft_guard::open_protected_log_file(
                   trusted_root, log_dir, L"route-watch.jsonl", true, raw_acl),
               __LINE__);
    check_bool("log_reject_user_writable_dir_handle_invalid",
               raw_acl == INVALID_HANDLE_VALUE, __LINE__);

    // Restore protected ACL on log_dir and verify open succeeds again.
    check_bool("log_restore_dir_acl",
               run_cmd_quiet(L"icacls.exe \"" + log_dir +
                             L"\" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F "
                             L"/grant:r *S-1-5-32-544:(OI)(CI)F "
                             L"/grant:r *S-1-5-32-545:(OI)(CI)RX "
                             L"/grant:r *S-1-15-2-1:(OI)(CI)RX /Q"),
               __LINE__);
    HANDLE raw_restored = INVALID_HANDLE_VALUE;
    check_bool("log_open_after_restore",
               mft_guard::open_protected_log_file(
                   trusted_root, log_dir, L"route-watch.jsonl", true,
                   raw_restored),
               __LINE__);
    mft_guard::ScopedHandle restored(raw_restored);
    check_bool("log_restored_handle_valid", restored.valid(), __LINE__);
    restored.reset();

    // Granting Everyone Write on route-watch.jsonl must fail closed.
    check_bool("log_grant_everyone_write_file",
               run_cmd_quiet(L"icacls.exe \"" + log_dir +
                             L"\\route-watch.jsonl\" /grant *S-1-1-0:W /Q"),
               __LINE__);
    HANDLE raw_file_acl = INVALID_HANDLE_VALUE;
    check_bool("log_reject_everyone_writable_file",
               !mft_guard::open_protected_log_file(trusted_root, log_dir,
                                                   L"route-watch.jsonl", true,
                                                   raw_file_acl),
               __LINE__);
    check_bool("log_reject_everyone_writable_file_handle_invalid",
               raw_file_acl == INVALID_HANDLE_VALUE, __LINE__);
  }

  remove_tree_best_effort(base);
}

#endif // _WIN32

int main(int argc, char **argv) {
  test_lexical_path_confinement();
#ifdef _WIN32
  test_scheduler_parent_acl();
  test_fail_closed_ace_parsing();
  if (argc == 2 && std::strcmp(argv[1], "--parent-only") == 0) {
    std::printf("staging_security_test: scheduler parent PASS\n");
    return 0;
  }
  test_registered_mft_classification();
  test_windows_staging_acl_reparse_and_hash();
  test_windows_protected_log_open();
#else
  (void)argc;
  (void)argv;
#endif
  std::printf("staging_security_test: PASS\n");
  return 0;
}
