// SPDX-License-Identifier: GPL-3.0-or-later
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include <cassert>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

#ifdef _WIN32
#include <windows.h>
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

static bool run_cmd_quiet(const std::wstring &cmd_line) {
  std::wstring mutable_cmd = cmd_line;
  STARTUPINFOW si{sizeof(si)};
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

static void test_windows_staging_acl_reparse_and_hash() {
  wchar_t temp_buf[MAX_PATH]{};
  const DWORD n = GetTempPathW(MAX_PATH, temp_buf);
  assert(n > 0 && n < MAX_PATH);
  const std::wstring base = std::wstring(temp_buf) + L"merula-mft-sec-test-" +
                            std::to_wstring(GetCurrentProcessId());
  remove_tree_best_effort(base);
  assert(CreateDirectoryW(base.c_str(), nullptr));

  const std::wstring src_dir = base + L"\\src";
  const std::wstring stage_root = base + L"\\MftRuntime";
  assert(CreateDirectoryW(src_dir.c_str(), nullptr));

  const wchar_t *names[] = {L"NspDolbyMft.dll", L"NspMftRoute.dll"};
  assert(write_text_file(src_dir + L"\\NspDolbyMft.dll", "fixture-mft-v1"));
  assert(write_text_file(src_dir + L"\\NspMftRoute.dll", "fixture-route-v1"));

  const bool elevated = mft_guard::is_process_elevated();

  // 1. Clean staging into a protected directory succeeds and grants S-1-15-2-1 RX only.
  std::wstring staged_dir;
  const int rc_ok = stage_and_verify_binaries(src_dir, stage_root, names, 2,
                                              elevated, staged_dir);
  assert(rc_ok == 0);
  assert(has_app_package_rx_without_write(stage_root, true));
  assert(has_app_package_rx_without_write(staged_dir, true));
  assert(has_app_package_rx_without_write(staged_dir + L"\\NspDolbyMft.dll",
                                          false));

  // 2. Hash mismatch on a pre-existing staged binary must fail closed (rc == 40).
  assert(write_text_file(staged_dir + L"\\NspDolbyMft.dll", "tampered-mft"));
  std::wstring staged_dir_2;
  const int rc_hash = stage_and_verify_binaries(src_dir, stage_root, names, 2,
                                                elevated, staged_dir_2);
  assert(rc_hash == 40);

  // Restore clean binary for subsequent checks.
  assert(write_text_file(staged_dir + L"\\NspDolbyMft.dll", "fixture-mft-v1"));
  assert(stage_and_verify_binaries(src_dir, stage_root, names, 2, elevated,
                                   staged_dir_2) == 0);

  // 3. Reparse point (directory junction) in staging root must be rejected.
  const std::wstring outside_dir = base + L"\\outside";
  assert(CreateDirectoryW(outside_dir.c_str(), nullptr));
  assert(write_text_file(outside_dir + L"\\NspDolbyMft.dll", "fixture-mft-v1"));
  const std::wstring junction_path = stage_root + L"\\junction-link";
  if (run_cmd_quiet(L"cmd.exe /c mklink /J \"" + junction_path + L"\" \"" +
                    outside_dir + L"\"")) {
    std::wstring resolved;
    assert(!mft_guard::verify_path_under_trusted_root(
        stage_root, junction_path + L"\\NspDolbyMft.dll", false, elevated,
        resolved));
  }

  // 4. Elevated ACL enforcement rejects user-writable staging directories and files.
  if (elevated) {
    // Grant BUILTIN\Users Modify on staged_dir -> must fail closed.
    assert(run_cmd_quiet(L"icacls.exe \"" + staged_dir +
                         L"\" /grant *S-1-5-32-545:(OI)(CI)M /Q"));
    std::wstring dummy_out;
    assert(!mft_guard::verify_path_under_trusted_root(
        stage_root, staged_dir + L"\\NspDolbyMft.dll", false, true, dummy_out));
    assert(stage_and_verify_binaries(src_dir, stage_root, names, 2, true,
                                     dummy_out) != 0);

    // Reset staged_dir to protected admin-only ACL, then make file writable by Everyone.
    assert(run_cmd_quiet(
        L"icacls.exe \"" + staged_dir +
        L"\" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F "
        L"*S-1-5-32-545:(OI)(CI)RX *S-1-15-2-1:(OI)(CI)RX /Q"));
    assert(run_cmd_quiet(L"icacls.exe \"" + staged_dir +
                         L"\\NspDolbyMft.dll\" /grant *S-1-1-0:W /Q"));
    assert(!mft_guard::verify_path_under_trusted_root(
        stage_root, staged_dir + L"\\NspDolbyMft.dll", false, true, dummy_out));
    assert(stage_and_verify_binaries(src_dir, stage_root, names, 2, true,
                                     dummy_out) != 0);
  }

  // 5. verify_route_dll_path rejects untrusted out-of-root paths.
  std::wstring route_out;
  assert(!mft_guard::verify_route_dll_path(
      outside_dir + L"\\NspMftRoute.dll", route_out));

  remove_tree_best_effort(base);
}

#endif // _WIN32

int main() {
  test_lexical_path_confinement();
#ifdef _WIN32
  test_registered_mft_classification();
  test_windows_staging_acl_reparse_and_hash();
#endif
  std::printf("staging_security_test: PASS\n");
  return 0;
}
