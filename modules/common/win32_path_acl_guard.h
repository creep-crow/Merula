// SPDX-License-Identifier: Apache-2.0
// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
/* Shared C11 and C++20 Win32 drive-path, elevation, SID, and fail-closed DACL ACE guard primitives. */
#ifndef MERULA_COMMON_WIN32_PATH_ACL_GUARD_H
#define MERULA_COMMON_WIN32_PATH_ACL_GUARD_H

#include <stddef.h>
#include <wchar.h>

enum {
    MERULA_PATH_FLAG_NONE = 0u,
    MERULA_PATH_FLAG_REJECT_QUOTES = 1u
};

static inline wchar_t merula_win32_ascii_lower_w(wchar_t ch) {
    return (ch >= L'A' && ch <= L'Z') ? (wchar_t)(ch + (L'a' - L'A')) : ch;
}

static inline int merula_win32_starts_with_ci_n_w(
    const wchar_t *str,
    size_t str_len,
    const wchar_t *prefix,
    size_t prefix_len) {
    if (!str || !prefix || str_len < prefix_len) return 0;
    for (size_t i = 0; i < prefix_len; i++) {
        if (merula_win32_ascii_lower_w(str[i]) != merula_win32_ascii_lower_w(prefix[i])) {
            return 0;
        }
    }
    return 1;
}

static inline int merula_win32_is_drive_absolute_n_w(const wchar_t *path, size_t len) {
    if (!path || len < 3) return 0;
    wchar_t drive = path[0];
    if (!((drive >= L'A' && drive <= L'Z') || (drive >= L'a' && drive <= L'z'))) return 0;
    return path[1] == L':' && (path[2] == L'\\' || path[2] == L'/');
}

/* Validates that `path[0..len)` is a safe local Windows drive-letter absolute path:
 * - length in 3..=1024, no embedded NULs
 * - optionally rejects double quotes (`MERULA_PATH_FLAG_REJECT_QUOTES`)
 * - drive-letter absolute (`X:\...` or `X:/...`), rejecting bare names, relative, UNC, device paths
 * - no Alternate Data Streams (`:` after index 1)
 * - no `.` or `..` traversal segments */
static inline int merula_win32_is_safe_drive_path_n_w(
    const wchar_t *path,
    size_t len,
    unsigned int flags) {
    if (!path || len < 3 || len > 1024) return 0;
    if (!merula_win32_is_drive_absolute_n_w(path, len)) return 0;
    for (size_t i = 0; i < len; i++) {
        if (path[i] == L'\0') return 0;
        if ((flags & MERULA_PATH_FLAG_REJECT_QUOTES) != 0u && path[i] == L'"') return 0;
        if (i >= 2 && path[i] == L':') return 0;
    }
    size_t i = 2;
    while (i < len) {
        while (i < len && (path[i] == L'\\' || path[i] == L'/')) i++;
        if (i >= len) break;
        size_t start = i;
        while (i < len && path[i] != L'\\' && path[i] != L'/') i++;
        size_t seg_len = i - start;
        if ((seg_len == 1 && path[start] == L'.') ||
            (seg_len == 2 && path[start] == L'.' && path[start + 1] == L'.')) {
            return 0;
        }
    }
    return 1;
}

/* Strips `\\?\` from a `GetFinalPathNameByHandleW` result, rejects `\\?\UNC\`,
 * verifies drive-letter absolute form (`X:\...` or `X:/...`), and returns a
 * slice `[out_ptr, out_ptr + out_len)` into `final_path`. */
static inline int merula_win32_strip_extended_prefix_n_w(
    const wchar_t *final_path,
    size_t final_len,
    const wchar_t **out_ptr,
    size_t *out_len) {
    if (!final_path || !out_ptr || !out_len) return 0;
    if (merula_win32_starts_with_ci_n_w(final_path, final_len, L"\\\\?\\UNC\\", 8)) return 0;
    const wchar_t *src = final_path;
    size_t len = final_len;
    if (len >= 4 && wcsncmp(src, L"\\\\?\\", 4) == 0) {
        src += 4;
        len -= 4;
    }
    if (!merula_win32_is_drive_absolute_n_w(src, len)) return 0;
    *out_ptr = src;
    *out_len = len;
    return 1;
}

#ifdef _WIN32
#include <windows.h>
#include <aclapi.h>

#define MERULA_WIN32_DACL_WRITE_MASK \
    (FILE_WRITE_DATA |               \
     FILE_APPEND_DATA |              \
     FILE_WRITE_EA |                 \
     FILE_DELETE_CHILD |             \
     FILE_WRITE_ATTRIBUTES |         \
     DELETE |                        \
     WRITE_DAC |                     \
     WRITE_OWNER |                   \
     GENERIC_WRITE |                 \
     GENERIC_ALL)

static inline int merula_win32_process_is_elevated(void) {
    HANDLE token = NULL;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token) || !token) {
        return 1; /* Fail closed when elevation state cannot be determined. */
    }
    TOKEN_ELEVATION elevation = {0};
    DWORD size = 0;
    BOOL ok = GetTokenInformation(token, TokenElevation, &elevation, sizeof(elevation), &size);
    CloseHandle(token);
    if (!ok) return 1;
    return elevation.TokenIsElevated != 0;
}

static inline int merula_win32_is_trusted_admin_or_system_sid(PSID sid) {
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

static inline int merula_win32_is_creator_owner_sid(PSID sid) {
    if (!sid || !IsValidSid(sid)) return 0;
    BYTE creator_sid[SECURITY_MAX_SID_SIZE];
    DWORD creator_size = sizeof(creator_sid);
    if (CreateWellKnownSid(WinCreatorOwnerSid, NULL, creator_sid, &creator_size) &&
        EqualSid(sid, creator_sid)) {
        return 1;
    }
    return 0;
}

typedef enum {
    MERULA_WIN32_ACE_INVALID = 0,
    MERULA_WIN32_ACE_ALLOW = 1,
    MERULA_WIN32_ACE_NON_GRANTING = 2
} merula_win32_ace_kind_t;

typedef struct {
    merula_win32_ace_kind_t kind;
    BYTE ace_type;
    BYTE ace_flags;
    DWORD mask;
    PSID sid;
} merula_win32_parsed_ace_t;

typedef struct {
    ACE_HEADER Header;
    DWORD Mask;
    DWORD Flags;
} merula_win32_object_ace_prefix_t;

/* Fail-closed DACL ACE parser:
 * - validates AceSize bounds for standard, callback, object, and callback-object allow ACEs
 * - validates AceSize bounds for standard deny ACEs and exposes mask/SID for policy checks
 * - explicitly skips the 17 known non-granting ACE types
 * - fails closed (MERULA_WIN32_ACE_INVALID) on malformed or unrecognized ACE types */
static inline merula_win32_ace_kind_t merula_win32_parse_dacl_ace(
    LPVOID ace_ptr,
    merula_win32_parsed_ace_t *out) {
    if (!ace_ptr || !out) return MERULA_WIN32_ACE_INVALID;
    out->kind = MERULA_WIN32_ACE_INVALID;
    out->ace_type = 0;
    out->ace_flags = 0;
    out->mask = 0;
    out->sid = NULL;

    const ACE_HEADER *hdr = (const ACE_HEADER *)ace_ptr;
    out->ace_type = hdr->AceType;
    out->ace_flags = hdr->AceFlags;

    if (hdr->AceType == ACCESS_ALLOWED_ACE_TYPE ||
        hdr->AceType == ACCESS_ALLOWED_CALLBACK_ACE_TYPE) {
        if (hdr->AceSize < sizeof(ACCESS_ALLOWED_ACE)) {
            return MERULA_WIN32_ACE_INVALID;
        }
        ACCESS_ALLOWED_ACE *allowed = (ACCESS_ALLOWED_ACE *)ace_ptr;
        out->kind = MERULA_WIN32_ACE_ALLOW;
        out->mask = allowed->Mask;
        out->sid = (PSID)&allowed->SidStart;
        return MERULA_WIN32_ACE_ALLOW;
    }

    if (hdr->AceType == ACCESS_ALLOWED_OBJECT_ACE_TYPE ||
        hdr->AceType == ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE) {
        if (hdr->AceSize < sizeof(merula_win32_object_ace_prefix_t)) {
            return MERULA_WIN32_ACE_INVALID;
        }
        const merula_win32_object_ace_prefix_t *obj =
            (const merula_win32_object_ace_prefix_t *)ace_ptr;
        size_t sid_offset = sizeof(merula_win32_object_ace_prefix_t);
        if ((obj->Flags & ACE_OBJECT_TYPE_PRESENT) != 0) sid_offset += 16;
        if ((obj->Flags & ACE_INHERITED_OBJECT_TYPE_PRESENT) != 0) sid_offset += 16;
        if (hdr->AceSize < sid_offset + 8) {
            return MERULA_WIN32_ACE_INVALID;
        }
        out->kind = MERULA_WIN32_ACE_ALLOW;
        out->mask = obj->Mask;
        out->sid = (PSID)((BYTE *)ace_ptr + sid_offset);
        return MERULA_WIN32_ACE_ALLOW;
    }

    if (hdr->AceType == ACCESS_DENIED_ACE_TYPE) {
        if (hdr->AceSize < sizeof(ACCESS_DENIED_ACE)) {
            return MERULA_WIN32_ACE_INVALID;
        }
        ACCESS_DENIED_ACE *denied = (ACCESS_DENIED_ACE *)ace_ptr;
        out->kind = MERULA_WIN32_ACE_NON_GRANTING;
        out->mask = denied->Mask;
        out->sid = (PSID)&denied->SidStart;
        return MERULA_WIN32_ACE_NON_GRANTING;
    }

    if (hdr->AceType == ACCESS_DENIED_OBJECT_ACE_TYPE ||
        hdr->AceType == ACCESS_DENIED_CALLBACK_ACE_TYPE ||
        hdr->AceType == ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE ||
        hdr->AceType == SYSTEM_AUDIT_ACE_TYPE ||
        hdr->AceType == SYSTEM_ALARM_ACE_TYPE ||
        hdr->AceType == SYSTEM_AUDIT_OBJECT_ACE_TYPE ||
        hdr->AceType == SYSTEM_ALARM_OBJECT_ACE_TYPE ||
        hdr->AceType == SYSTEM_AUDIT_CALLBACK_ACE_TYPE ||
        hdr->AceType == SYSTEM_ALARM_CALLBACK_ACE_TYPE ||
        hdr->AceType == SYSTEM_AUDIT_CALLBACK_OBJECT_ACE_TYPE ||
        hdr->AceType == SYSTEM_ALARM_CALLBACK_OBJECT_ACE_TYPE ||
        hdr->AceType == SYSTEM_MANDATORY_LABEL_ACE_TYPE ||
        hdr->AceType == 0x12 /* SYSTEM_RESOURCE_ATTRIBUTE_ACE_TYPE */ ||
        hdr->AceType == 0x13 /* SYSTEM_SCOPED_POLICY_ID_ACE_TYPE */ ||
        hdr->AceType == 0x14 /* SYSTEM_PROCESS_TRUST_LABEL_ACE_TYPE */ ||
        hdr->AceType == 0x15 /* SYSTEM_ACCESS_FILTER_ACE_TYPE */) {
        out->kind = MERULA_WIN32_ACE_NON_GRANTING;
        return MERULA_WIN32_ACE_NON_GRANTING;
    }

    return MERULA_WIN32_ACE_INVALID;
}

static inline int merula_win32_allow_ace_has_untrusted_write(
    const merula_win32_parsed_ace_t *ace,
    int is_dir,
    int exempt_dir_creator_owner_inherit_only) {
    if (!ace || ace->kind != MERULA_WIN32_ACE_ALLOW) return 0;
    if ((ace->mask & MERULA_WIN32_DACL_WRITE_MASK) == 0) return 0;
    if (merula_win32_is_trusted_admin_or_system_sid(ace->sid)) return 0;
    if (exempt_dir_creator_owner_inherit_only && is_dir &&
        (ace->ace_flags & INHERIT_ONLY_ACE) != 0 &&
        merula_win32_is_creator_owner_sid(ace->sid)) {
        return 0;
    }
    return 1;
}
#endif

#endif
