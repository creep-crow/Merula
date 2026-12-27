// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
/* Canonical path and Windows Administrator ACL verification for external helpers. */
#ifndef NSP_PATH_GUARD_H
#define NSP_PATH_GUARD_H
#include <stddef.h>
#include <wchar.h>

static inline wchar_t nsp_ascii_lower_w(wchar_t ch) {
    return (ch >= L'A' && ch <= L'Z') ? (wchar_t)(ch + (L'a' - L'A')) : ch;
}

static inline int nsp_starts_with_ci_w(const wchar_t *str, const wchar_t *prefix) {
    if (!str || !prefix) return 0;
    while (*prefix) {
        if (nsp_ascii_lower_w(*str) != nsp_ascii_lower_w(*prefix)) return 0;
        str++;
        prefix++;
    }
    return 1;
}

/* Validates that `path` is a safe local Windows drive-letter absolute path:
 * - length in 3..=1024, no quotes
 * - drive-letter absolute (`X:\...` or `X:/...`), rejecting bare names, relative, UNC, device paths
 * - no Alternate Data Streams (`:` after index 1)
 * - no `.` or `..` traversal segments */
static inline int nsp_is_safe_drive_path_w(const wchar_t *path) {
    if (!path) return 0;
    size_t len = wcslen(path);
    if (len < 3 || len > 1024) return 0;
    wchar_t drive = path[0];
    if (!((drive >= L'A' && drive <= L'Z') || (drive >= L'a' && drive <= L'z'))) return 0;
    if (path[1] != L':' || (path[2] != L'\\' && path[2] != L'/')) return 0;
    for (size_t i = 0; i < len; i++) {
        if (path[i] == L'"') return 0;
        if (i >= 2 && path[i] == L':') return 0;
    }
    const wchar_t *p = path + 2;
    while (*p) {
        while (*p == L'\\' || *p == L'/') p++;
        if (!*p) break;
        const wchar_t *start = p;
        while (*p && *p != L'\\' && *p != L'/') p++;
        size_t seg_len = (size_t)(p - start);
        if ((seg_len == 1 && start[0] == L'.') ||
            (seg_len == 2 && start[0] == L'.' && start[1] == L'.')) {
            return 0;
        }
    }
    return 1;
}

/* Strips `\\?\` from a `GetFinalPathNameByHandleW` result, rejects `\\?\UNC\`,
 * validates safe drive-letter absolute form, and copies into `out`. */
static inline int nsp_strip_extended_prefix_w(const wchar_t *final_path, wchar_t *out, size_t out_cap) {
    if (!final_path || !out || out_cap < 4) return 0;
    if (nsp_starts_with_ci_w(final_path, L"\\\\?\\UNC\\")) return 0;
    const wchar_t *src = final_path;
    if (wcsncmp(src, L"\\\\?\\", 4) == 0) src += 4;
    if (!nsp_is_safe_drive_path_w(src)) return 0;
    size_t len = wcslen(src);
    if (len + 1 > out_cap) return 0;
    wmemcpy(out, src, len + 1);
    return 1;
}

#ifdef _WIN32
#include <windows.h>
#include <aclapi.h>

static inline int nsp_process_is_elevated(void) {
    HANDLE token = NULL;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token) || !token)
        return 1; /* Fail closed when elevation state cannot be determined. */
    TOKEN_ELEVATION elevation = {0};
    DWORD size = 0;
    BOOL ok = GetTokenInformation(token, TokenElevation, &elevation, sizeof(elevation), &size);
    CloseHandle(token);
    if (!ok) return 1;
    return elevation.TokenIsElevated != 0;
}

static inline int nsp_is_trusted_admin_or_system_sid(PSID sid) {
    if (!sid || !IsValidSid(sid)) return 0;
    BYTE admin_sid[SECURITY_MAX_SID_SIZE];
    DWORD admin_size = sizeof(admin_sid);
    if (CreateWellKnownSid(WinBuiltinAdministratorsSid, NULL, admin_sid, &admin_size) &&
        EqualSid(sid, admin_sid)) {
        return 1;
    }
    BYTE system_sid[SECURITY_MAX_SID_SIZE];
    DWORD system_size = sizeof(system_sid);
    if (CreateWellKnownSid(WinLocalSystemSid, NULL, system_sid, &system_size) &&
        EqualSid(sid, system_sid)) {
        return 1;
    }
    /* NT SERVICE\TrustedInstaller (S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464) */
    SID_IDENTIFIER_AUTHORITY nt_authority = SECURITY_NT_AUTHORITY;
    PSID ti_sid = NULL;
    if (AllocateAndInitializeSid(
            &nt_authority, 6, 80,
            956008885u, 3418522649u, 1831038044u, 1853292631u, 2271478464u,
            0, 0, &ti_sid) && ti_sid) {
        int match = EqualSid(sid, ti_sid) != 0;
        FreeSid(ti_sid);
        if (match) return 1;
    }
    return 0;
}

static inline int nsp_is_creator_owner_sid(PSID sid) {
    if (!sid || !IsValidSid(sid)) return 0;
    BYTE creator_sid[SECURITY_MAX_SID_SIZE];
    DWORD creator_size = sizeof(creator_sid);
    if (CreateWellKnownSid(WinCreatorOwnerSid, NULL, creator_sid, &creator_size) &&
        EqualSid(sid, creator_sid)) {
        return 1;
    }
    return 0;
}

static inline int nsp_verify_single_object_acl_w(const wchar_t *path, int is_dir) {
    DWORD flags = is_dir ? FILE_FLAG_BACKUP_SEMANTICS : FILE_ATTRIBUTE_NORMAL;
    HANDLE handle = CreateFileW(
        path,
        READ_CONTROL,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        flags,
        NULL);
    if (handle == INVALID_HANDLE_VALUE) return 0;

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
    CloseHandle(handle);
    if (status != ERROR_SUCCESS || !sd) return 0;

    int trusted = 0;
    do {
        if (!owner_sid || !nsp_is_trusted_admin_or_system_sid(owner_sid)) break;
        if (!dacl) break; /* NULL DACL grants Everyone full access. */
        ACL_SIZE_INFORMATION acl_info = {0};
        if (!GetAclInformation(dacl, &acl_info, sizeof(acl_info), AclSizeInformation)) break;

        const DWORD write_mask =
            FILE_WRITE_DATA |
            FILE_APPEND_DATA |
            FILE_WRITE_EA |
            FILE_DELETE_CHILD |
            FILE_WRITE_ATTRIBUTES |
            DELETE |
            WRITE_DAC |
            WRITE_OWNER |
            GENERIC_WRITE |
            GENERIC_ALL;

        int ace_ok = 1;
        for (DWORD i = 0; i < acl_info.AceCount; i++) {
            LPVOID ace_ptr = NULL;
            if (!GetAce(dacl, i, &ace_ptr) || !ace_ptr) {
                ace_ok = 0;
                break;
            }
            const ACE_HEADER *hdr = (const ACE_HEADER *)ace_ptr;
            if (hdr->AceType != ACCESS_ALLOWED_ACE_TYPE) continue;
            const ACCESS_ALLOWED_ACE *allowed = (const ACCESS_ALLOWED_ACE *)ace_ptr;
            if ((allowed->Mask & write_mask) == 0) continue;
            PSID sid_ptr = (PSID)(void *)&allowed->SidStart;
            if (nsp_is_trusted_admin_or_system_sid(sid_ptr)) continue;
            if (is_dir && (hdr->AceFlags & INHERIT_ONLY_ACE) && nsp_is_creator_owner_sid(sid_ptr))
                continue;
            ace_ok = 0;
            break;
        }
        trusted = ace_ok;
    } while (0);

    LocalFree(sd);
    return trusted;
}

static inline int nsp_verify_hierarchy_acls_w(const wchar_t *canonical_file) {
    if (!nsp_verify_single_object_acl_w(canonical_file, 0)) return 0;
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
        if (!nsp_verify_single_object_acl_w(current, 1)) return 0;
    }
    return 1;
}

/* Resolves `path` to a canonical final path via `GetFinalPathNameByHandleW`
 * and, when running elevated, verifies Administrator/SYSTEM/TrustedInstaller
 * ownership and absence of non-admin write ACEs on the file and its directory
 * hierarchy. */
static inline int nsp_verify_trusted_file_w(const wchar_t *path, wchar_t *canonical_out, size_t out_cap) {
    if (!nsp_is_safe_drive_path_w(path) || !canonical_out || out_cap < 4) return 0;
    HANDLE handle = CreateFileW(
        path,
        FILE_READ_ATTRIBUTES | READ_CONTROL,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL);
    if (handle == INVALID_HANDLE_VALUE) return 0;

    wchar_t raw_final[4096];
    DWORD final_len = GetFinalPathNameByHandleW(handle, raw_final, 4096, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
    CloseHandle(handle);
    if (final_len == 0 || final_len >= 4096) return 0;

    if (!nsp_strip_extended_prefix_w(raw_final, canonical_out, out_cap)) return 0;
    if (nsp_process_is_elevated()) {
        if (!nsp_verify_hierarchy_acls_w(canonical_out)) return 0;
    }
    return 1;
}
#endif

#endif
