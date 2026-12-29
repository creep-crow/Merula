// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
/* Canonical path and Windows Administrator ACL verification for external helpers. */
#ifndef NSP_PATH_GUARD_H
#define NSP_PATH_GUARD_H
#include <stddef.h>
#include <wchar.h>
#include "../../common/win32_path_acl_guard.h"

static inline wchar_t nsp_ascii_lower_w(wchar_t ch) {
    return merula_win32_ascii_lower_w(ch);
}

static inline int nsp_starts_with_ci_w(const wchar_t *str, const wchar_t *prefix) {
    if (!str || !prefix) return 0;
    return merula_win32_starts_with_ci_n_w(str, wcslen(str), prefix, wcslen(prefix));
}

/* Validates that `path` is a safe local Windows drive-letter absolute path:
 * - length in 3..=1024, no quotes
 * - drive-letter absolute (`X:\...` or `X:/...`), rejecting bare names, relative, UNC, device paths
 * - no Alternate Data Streams (`:` after index 1)
 * - no `.` or `..` traversal segments */
static inline int nsp_is_safe_drive_path_w(const wchar_t *path) {
    if (!path) return 0;
    return merula_win32_is_safe_drive_path_n_w(path, wcslen(path), MERULA_PATH_FLAG_REJECT_QUOTES);
}

/* Strips `\\?\` from a `GetFinalPathNameByHandleW` result, rejects `\\?\UNC\`,
 * validates safe drive-letter absolute form, and copies into `out`. */
static inline int nsp_strip_extended_prefix_w(const wchar_t *final_path, wchar_t *out, size_t out_cap) {
    if (!final_path || !out || out_cap < 4) return 0;
    const wchar_t *src = NULL;
    size_t len = 0;
    if (!merula_win32_strip_extended_prefix_n_w(final_path, wcslen(final_path), &src, &len)) return 0;
    if (!merula_win32_is_safe_drive_path_n_w(src, len, MERULA_PATH_FLAG_REJECT_QUOTES)) return 0;
    if (len + 1 > out_cap) return 0;
    wmemcpy(out, src, len);
    out[len] = L'\0';
    return 1;
}

#ifdef _WIN32
#include <windows.h>
#include <aclapi.h>

static inline int nsp_process_is_elevated(void) {
    return merula_win32_process_is_elevated();
}

static inline int nsp_is_trusted_admin_or_system_sid(PSID sid) {
    return merula_win32_is_trusted_admin_or_system_sid(sid);
}

static inline int nsp_is_creator_owner_sid(PSID sid) {
    return merula_win32_is_creator_owner_sid(sid);
}

static inline HANDLE nsp_open_non_reparse_w(const wchar_t *path, int is_dir) {
    DWORD flags = is_dir
        ? (FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        : (FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT);
    HANDLE handle = CreateFileW(
        path,
        FILE_READ_ATTRIBUTES | READ_CONTROL,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        flags,
        NULL);
    if (handle == INVALID_HANDLE_VALUE) return INVALID_HANDLE_VALUE;

    BY_HANDLE_FILE_INFORMATION info;
    if (!GetFileInformationByHandle(handle, &info)) {
        CloseHandle(handle);
        return INVALID_HANDLE_VALUE;
    }
    if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
        CloseHandle(handle);
        return INVALID_HANDLE_VALUE;
    }
    if (is_dir) {
        if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0) {
            CloseHandle(handle);
            return INVALID_HANDLE_VALUE;
        }
    } else {
        if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 || info.nNumberOfLinks > 1) {
            CloseHandle(handle);
            return INVALID_HANDLE_VALUE;
        }
    }
    return handle;
}

static inline int nsp_verify_handle_acl(HANDLE handle, int is_dir) {
    PSID owner_sid = NULL;
    PACL dacl = NULL;
    PSECURITY_DESCRIPTOR sd = NULL;
    DWORD status = GetSecurityInfo(
        handle,
        SE_FILE_OBJECT,
        OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
        &owner_sid,
        NULL,
        &dacl,
        NULL,
        &sd);
    if (status != ERROR_SUCCESS || !sd) return 0;

    int trusted = 0;
    do {
        if (!owner_sid || !nsp_is_trusted_admin_or_system_sid(owner_sid)) break;
        if (!dacl) break; /* NULL DACL grants Everyone full access. */
        ACL_SIZE_INFORMATION acl_info = {0};
        if (!GetAclInformation(dacl, &acl_info, sizeof(acl_info), AclSizeInformation)) break;

        int ace_ok = 1;
        for (DWORD i = 0; i < acl_info.AceCount; i++) {
            LPVOID ace_ptr = NULL;
            if (!GetAce(dacl, i, &ace_ptr) || !ace_ptr) {
                ace_ok = 0;
                break;
            }
            merula_win32_parsed_ace_t parsed;
            merula_win32_ace_kind_t kind = merula_win32_parse_dacl_ace(ace_ptr, &parsed);
            if (kind == MERULA_WIN32_ACE_INVALID) {
                ace_ok = 0;
                break;
            }
            if (kind == MERULA_WIN32_ACE_NON_GRANTING) continue;
            if (merula_win32_allow_ace_has_untrusted_write(&parsed, is_dir, 1)) {
                ace_ok = 0;
                break;
            }
        }
        trusted = ace_ok;
    } while (0);

    LocalFree(sd);
    return trusted;
}

static inline int nsp_verify_parent_hierarchy_acls_w(const wchar_t *canonical_file) {
    wchar_t current[1025];
    size_t len = wcslen(canonical_file);
    if (len >= 1025) return 0;
    wmemcpy(current, canonical_file, len + 1);
    while (len > 3) {
        wchar_t *slash = wcsrchr(current, L'\\');
        if (!slash || (size_t)(slash - current) <= 2) break;
        *slash = L'\0';
        len = (size_t)(slash - current);
        if (len <= 3) break;
        HANDLE dir_handle = nsp_open_non_reparse_w(current, 1);
        if (dir_handle == INVALID_HANDLE_VALUE) return 0;
        int ok = nsp_verify_handle_acl(dir_handle, 1);
        CloseHandle(dir_handle);
        if (!ok) return 0;
    }
    return 1;
}

/* Resolves `path` to a canonical final path via `GetFinalPathNameByHandleW`
 * (rejecting reparse points and hard links) and, when running elevated,
 * verifies Administrator/SYSTEM/TrustedInstaller ownership and absence of
 * non-admin write ACEs directly on the open file handle and its ancestor
 * directory hierarchy. */
static inline int nsp_verify_trusted_file_w(const wchar_t *path, wchar_t *canonical_out, size_t out_cap) {
    if (!nsp_is_safe_drive_path_w(path) || !canonical_out || out_cap < 4) return 0;
    HANDLE handle = nsp_open_non_reparse_w(path, 0);
    if (handle == INVALID_HANDLE_VALUE) return 0;

    wchar_t raw_final[4096];
    DWORD final_len = GetFinalPathNameByHandleW(handle, raw_final, 4096, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
    if (final_len == 0 || final_len >= 4096) {
        CloseHandle(handle);
        return 0;
    }

    if (!nsp_strip_extended_prefix_w(raw_final, canonical_out, out_cap)) {
        CloseHandle(handle);
        return 0;
    }
    int ok = 1;
    if (nsp_process_is_elevated()) {
        ok = nsp_verify_handle_acl(handle, 0);
    }
    CloseHandle(handle);
    if (!ok) return 0;

    if (nsp_process_is_elevated()) {
        if (!nsp_verify_parent_hierarchy_acls_w(canonical_out)) return 0;
    }
    return 1;
}
#endif

#endif
