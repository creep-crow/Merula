/* Read-only capture-layout state for the tray menu.
 *
 * The menu must answer "does this Windows build have a capture layout?" without
 * starting a helper process, so this header reads three files directly: the
 * on-disk audiodg.exe RSDS, the cached single profile and the shipped table's
 * member index. Explicit menu actions are the only things that spawn the
 * scheduler, which owns the selector and the status sidecar.
 *
 * Everything here is best-effort: an unreadable file means "unknown", never an
 * error dialog or a startup delay. All helpers are inline so the header can be
 * included by tests without unused-function warnings.
 */
#ifndef FSA_CAPTURE_PROFILE_H
#define FSA_CAPTURE_PROFILE_H
#include <windows.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "language.h"

#define FSA_CP_READABLE 1u   /* the disk image RSDS could be read */
#define FSA_CP_AVAILABLE 2u  /* table member exists or the cache already matches */
#define FSA_CP_READY 4u      /* cached profile identity equals the disk image */
#define FSA_CP_BUSY 8u       /* an explicit menu action is running */

#define FSA_CP_KEY_CHARS 40
#define FSA_CP_LAYOUT_CHARS 64
#define FSA_CP_REASON_CHARS 64
#define FSA_CP_DETAIL_CHARS 1024

typedef struct {
    unsigned state;
    wchar_t disk[FSA_CP_KEY_CHARS];
    wchar_t cache[FSA_CP_KEY_CHARS];
    wchar_t layout[FSA_CP_LAYOUT_CHARS];
    wchar_t table[MAX_PATH];
} FSA_CaptureProfile;

typedef struct {
    int valid;
    wchar_t reason[FSA_CP_REASON_CHARS];
    wchar_t detail[FSA_CP_DETAIL_CHARS];
    ULONGLONG elapsed_ms;
    int has_elapsed_ms;
} FSA_CaptureStatus;

static inline int fsa_cp_read_file(const wchar_t *path, BYTE **data, DWORD *size) {
    *data = NULL;
    *size = 0;
    HANDLE file = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                              NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE) return 0;
    LARGE_INTEGER length;
    if (!GetFileSizeEx(file, &length) || length.QuadPart <= 0 || length.QuadPart > 64 * 1024 * 1024) {
        CloseHandle(file);
        return 0;
    }
    BYTE *buffer = (BYTE *)malloc((size_t)length.QuadPart);
    if (!buffer) {
        CloseHandle(file);
        return 0;
    }
    DWORD read = 0;
    int ok = ReadFile(file, buffer, (DWORD)length.QuadPart, &read, NULL) && read == (DWORD)length.QuadPart;
    CloseHandle(file);
    if (!ok) {
        free(buffer);
        return 0;
    }
    *data = buffer;
    *size = read;
    return 1;
}

static inline DWORD fsa_cp_rva_offset(const IMAGE_NT_HEADERS64 *nt, DWORD rva) {
    const IMAGE_SECTION_HEADER *section = IMAGE_FIRST_SECTION(nt);
    for (WORD i = 0; i < nt->FileHeader.NumberOfSections; i++, section++) {
        DWORD span = section->Misc.VirtualSize > section->SizeOfRawData ? section->Misc.VirtualSize : section->SizeOfRawData;
        if (rva >= section->VirtualAddress && rva < section->VirtualAddress + span)
            return section->PointerToRawData + (rva - section->VirtualAddress);
    }
    return 0;
}

/* Read the CodeView RSDS record of a PE image on disk as GUID+age, the symbol
 * key used by the table. The image is not mapped, so RVAs go through the section
 * table instead of being added to the module base. */
static inline int fsa_cp_image_key(const wchar_t *image, wchar_t out[FSA_CP_KEY_CHARS]) {
    BYTE *data = NULL;
    DWORD size = 0;
    out[0] = 0;
    if (!fsa_cp_read_file(image, &data, &size)) return 0;
    int ok = 0;
    if (size >= sizeof(IMAGE_DOS_HEADER)) {
        const IMAGE_DOS_HEADER *dos = (const IMAGE_DOS_HEADER *)data;
        if (dos->e_magic == IMAGE_DOS_SIGNATURE && dos->e_lfanew > 0 &&
            (DWORD)dos->e_lfanew + sizeof(IMAGE_NT_HEADERS64) <= size) {
            const IMAGE_NT_HEADERS64 *nt = (const IMAGE_NT_HEADERS64 *)(data + dos->e_lfanew);
            if (nt->Signature == IMAGE_NT_SIGNATURE && nt->OptionalHeader.Magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC) {
                IMAGE_DATA_DIRECTORY debug = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DEBUG];
                DWORD at = debug.VirtualAddress ? fsa_cp_rva_offset(nt, debug.VirtualAddress) : 0;
                if (at && at + sizeof(IMAGE_DEBUG_DIRECTORY) <= size) {
                    const IMAGE_DEBUG_DIRECTORY *entry = (const IMAGE_DEBUG_DIRECTORY *)(data + at);
                    if (entry->Type == IMAGE_DEBUG_TYPE_CODEVIEW && entry->SizeOfData >= 0x18 &&
                        entry->PointerToRawData + entry->SizeOfData <= size) {
                        const BYTE *rsds = data + entry->PointerToRawData;
                        if (!memcmp(rsds, "RSDS", 4)) {
                            DWORD d1, age;
                            WORD d2, d3;
                            memcpy(&d1, rsds + 4, 4);
                            memcpy(&d2, rsds + 8, 2);
                            memcpy(&d3, rsds + 10, 2);
                            memcpy(&age, rsds + 20, 4);
                            swprintf(out, FSA_CP_KEY_CHARS, L"%08lX%04X%04X", (unsigned long)d1,
                                     (unsigned)d2, (unsigned)d3);
                            for (int i = 0; i < 8; i++)
                                swprintf(out + 16 + i * 2, FSA_CP_KEY_CHARS - 16 - i * 2, L"%02X", rsds[12 + i]);
                            swprintf(out + 32, 8, L"%lX", (unsigned long)age);
                            ok = out[0] != 0;
                        }
                    }
                }
            }
        }
    }
    free(data);
    return ok;
}

/* Find "<key>": "value" in the small generated JSON files and copy the value.
 * The selector only writes ASCII hex, layout ids and numbers here; a plain
 * backslash escape is all the decoding this needs. */
static inline int fsa_cp_json_value(const char *text, size_t size, const char *key,
                                    wchar_t *out, size_t capacity) {
    char pattern[64];
    int used = snprintf(pattern, sizeof(pattern), "\"%s\"", key);
    if (used <= 0 || (size_t)used >= sizeof(pattern) || capacity == 0) return 0;
    out[0] = 0;
    const char *found = NULL;
    for (size_t i = 0; i + (size_t)used <= size; i++)
        if (!memcmp(text + i, pattern, (size_t)used)) {
            found = text + i + used;
            break;
        }
    if (!found) return 0;
    const char *end = text + size;
    while (found < end && (*found == ' ' || *found == '\t' || *found == '\r' || *found == '\n')) found++;
    if (found >= end || *found != ':') return 0;
    found++;
    while (found < end && (*found == ' ' || *found == '\t' || *found == '\r' || *found == '\n')) found++;
    if (found >= end || *found != '"') return 0;
    found++;
    size_t count = 0;
    while (found < end && *found != '"') {
        char ch = *found++;
        if (ch == '\\') {
            if (found >= end) return 0;
            ch = *found++;
        }
        if (count + 1 >= capacity) return 0;
        out[count++] = (wchar_t)(unsigned char)ch;
    }
    out[count] = 0;
    return count > 0;
}

static inline int fsa_cp_widen(const wchar_t *source, char *out, size_t capacity) {
    int used = WideCharToMultiByte(CP_UTF8, 0, source, -1, out, (int)capacity, NULL, NULL);
    return used > 0 && (size_t)used <= capacity;
}

static inline int fsa_cp_cache_identity(const wchar_t *path, wchar_t key[FSA_CP_KEY_CHARS],
                                        wchar_t layout[FSA_CP_LAYOUT_CHARS]) {
    BYTE *data = NULL;
    DWORD size = 0;
    key[0] = 0;
    layout[0] = 0;
    if (!fsa_cp_read_file(path, &data, &size)) return 0;
    int ok = fsa_cp_json_value((const char *)data, size, "symbolKey", key, FSA_CP_KEY_CHARS) &&
             fsa_cp_json_value((const char *)data, size, "layout", layout, FSA_CP_LAYOUT_CHARS);
    free(data);
    return ok;
}

static inline int fsa_cp_table_member(const wchar_t *path, const wchar_t *key,
                                      wchar_t layout[FSA_CP_LAYOUT_CHARS]) {
    BYTE *data = NULL;
    DWORD size = 0;
    layout[0] = 0;
    char ascii[FSA_CP_KEY_CHARS];
    if (!fsa_cp_widen(key, ascii, sizeof(ascii))) return 0;
    if (!fsa_cp_read_file(path, &data, &size)) return 0;
    int ok = fsa_cp_json_value((const char *)data, size, ascii, layout, FSA_CP_LAYOUT_CHARS);
    free(data);
    return ok;
}

static inline const char *fsa_cp_json_skip_ws(const char *p, const char *end) {
    while (p < end && (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n')) p++;
    return p;
}

static inline const char *fsa_cp_json_skip_string(const char *p, const char *end) {
    if (p >= end || *p != '"') return NULL;
    p++;
    while (p < end) {
        if (*p == '\\') {
            p += 2;
            if (p > end) return NULL;
            continue;
        }
        if (*p == '"') return p + 1;
        p++;
    }
    return NULL;
}

static inline const char *fsa_cp_json_skip_value(const char *p, const char *end) {
    if (p >= end) return NULL;
    if (*p == '"') return fsa_cp_json_skip_string(p, end);
    if (*p == '{' || *p == '[') {
        size_t depth = 0;
        int in_string = 0;
        while (p < end) {
            if (in_string) {
                if (*p == '\\') {
                    p += 2;
                    if (p > end) return NULL;
                    continue;
                }
                if (*p == '"') in_string = 0;
                p++;
            } else {
                if (*p == '"') {
                    in_string = 1;
                    p++;
                } else if (*p == '{' || *p == '[') {
                    depth++;
                    p++;
                } else if (*p == '}' || *p == ']') {
                    if (depth == 0) return NULL;
                    depth--;
                    p++;
                    if (depth == 0) return p;
                } else {
                    p++;
                }
            }
        }
        return NULL;
    }
    const char *start = p;
    while (p < end && *p != ',' && *p != '}' && *p != ']' &&
           *p != ' ' && *p != '\t' && *p != '\r' && *p != '\n') p++;
    return p > start ? p : NULL;
}

/* Scan the top-level JSON object for "<key>" and return a pointer to the first
 * non-whitespace byte of its value, or NULL if not present. */
static inline const char *fsa_cp_json_find_value(const char *text, size_t size, const char *key) {
    if (!text || !key || size == 0) return NULL;
    size_t klen = strlen(key);
    const char *p = text;
    const char *end = text + size;
    if (size >= 3 && (unsigned char)p[0] == 0xEFu && (unsigned char)p[1] == 0xBBu &&
        (unsigned char)p[2] == 0xBFu)
        p += 3;
    p = fsa_cp_json_skip_ws(p, end);
    if (p >= end || *p != '{') return NULL;
    p++;
    while (p < end) {
        p = fsa_cp_json_skip_ws(p, end);
        if (p >= end || *p == '}') return NULL;
        if (*p != '"') return NULL;
        const char *kstart = p + 1;
        const char *after_key = fsa_cp_json_skip_string(p, end);
        if (!after_key) return NULL;
        size_t cur_len = (size_t)((after_key - 1) - kstart);
        p = fsa_cp_json_skip_ws(after_key, end);
        if (p >= end || *p != ':') return NULL;
        p = fsa_cp_json_skip_ws(p + 1, end);
        if (p >= end) return NULL;
        if (cur_len == klen && memcmp(kstart, key, klen) == 0) return p;
        p = fsa_cp_json_skip_value(p, end);
        if (!p) return NULL;
        p = fsa_cp_json_skip_ws(p, end);
        if (p < end && *p == ',') {
            p++;
            continue;
        }
        if (p < end && *p == '}') break;
        return NULL;
    }
    return NULL;
}

static inline int fsa_cp_parse_hex4(const char *p, const char *end, unsigned *out) {
    if (p + 4 > end) return 0;
    unsigned code = 0;
    for (int h = 0; h < 4; h++) {
        char c = p[h];
        code <<= 4;
        if (c >= '0' && c <= '9') code |= (unsigned)(c - '0');
        else if (c >= 'a' && c <= 'f') code |= (unsigned)(c - 'a' + 10);
        else if (c >= 'A' && c <= 'F') code |= (unsigned)(c - 'A' + 10);
        else return 0;
    }
    *out = code;
    return 1;
}

static inline size_t fsa_cp_utf8_encode(unsigned cp, char out[4]) {
    if (cp == 0 || cp > 0x10FFFFu) cp = 0xFFFDu;
    if (cp <= 0x7Fu) {
        out[0] = (char)cp;
        return 1;
    }
    if (cp <= 0x7FFu) {
        out[0] = (char)(0xC0u | (cp >> 6));
        out[1] = (char)(0x80u | (cp & 0x3Fu));
        return 2;
    }
    if (cp <= 0xFFFFu) {
        out[0] = (char)(0xE0u | (cp >> 12));
        out[1] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
        out[2] = (char)(0x80u | (cp & 0x3Fu));
        return 3;
    }
    out[0] = (char)(0xF0u | (cp >> 18));
    out[1] = (char)(0x80u | ((cp >> 12) & 0x3Fu));
    out[2] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
    out[3] = (char)(0x80u | (cp & 0x3Fu));
    return 4;
}

static inline size_t fsa_cp_utf8_trim_incomplete(const char *buf, size_t len) {
    if (len == 0) return 0;
    size_t i = len;
    while (i > 0 && ((unsigned char)buf[i - 1] & 0xC0u) == 0x80u) i--;
    if (i == 0) return 0;
    unsigned char lead = (unsigned char)buf[i - 1];
    size_t expected = 1;
    if (lead < 0x80u) expected = 1;
    else if ((lead & 0xE0u) == 0xC0u) expected = 2;
    else if ((lead & 0xF0u) == 0xE0u) expected = 3;
    else if ((lead & 0xF8u) == 0xF0u) expected = 4;
    else return i - 1;
    return (len - (i - 1) < expected) ? (i - 1) : len;
}

/* Decode a JSON string value for "<key>" into a UTF-16 buffer, truncating
 * gracefully on UTF-8 / UTF-16 character boundaries if the decoded text exceeds
 * capacity - 1. Returns 1 when the key exists with a JSON string value (even if
 * empty), 0 otherwise. */
static inline int fsa_cp_json_text(const char *text, size_t size, const char *key,
                                   wchar_t *out, size_t capacity) {
    if (!out || capacity == 0) return 0;
    out[0] = 0;
    const char *p = fsa_cp_json_find_value(text, size, key);
    const char *end = text + size;
    if (!p || p >= end || *p != '"') return 0;
    p++;
    char decoded[FSA_CP_DETAIL_CHARS * 4];
    size_t dlen = 0;
    int truncated = 0;
    while (p < end && *p != '"') {
        char buf[4];
        size_t blen = 1;
        char ch = *p++;
        if (ch == '\\') {
            if (p >= end) return 0;
            char esc = *p++;
            switch (esc) {
            case 'n': buf[0] = '\n'; break;
            case 'r': buf[0] = '\r'; break;
            case 't': buf[0] = '\t'; break;
            case 'b': buf[0] = '\b'; break;
            case 'f': buf[0] = '\f'; break;
            case '"': buf[0] = '"'; break;
            case '\\': buf[0] = '\\'; break;
            case '/': buf[0] = '/'; break;
            case 'u': {
                unsigned code = 0;
                if (fsa_cp_parse_hex4(p, end, &code)) {
                    p += 4;
                    unsigned cp = code;
                    if (code >= 0xD800u && code <= 0xDBFFu) {
                        unsigned low = 0;
                        if (p + 6 <= end && p[0] == '\\' && p[1] == 'u' &&
                            fsa_cp_parse_hex4(p + 2, end, &low) &&
                            low >= 0xDC00u && low <= 0xDFFFu) {
                            p += 6;
                            cp = 0x10000u + (((code - 0xD800u) << 10) | (low - 0xDC00u));
                        } else {
                            cp = 0xFFFDu;
                        }
                    } else if (code >= 0xDC00u && code <= 0xDFFFu) {
                        cp = 0xFFFDu;
                    }
                    blen = fsa_cp_utf8_encode(cp, buf);
                } else {
                    buf[0] = '?';
                }
                break;
            }
            default: buf[0] = esc; break;
            }
        } else {
            buf[0] = ch;
        }
        if (!truncated) {
            if (dlen + blen < sizeof(decoded)) {
                memcpy(decoded + dlen, buf, blen);
                dlen += blen;
            } else {
                truncated = 1;
            }
        }
    }
    if (p >= end || *p != '"') return 0;
    dlen = fsa_cp_utf8_trim_incomplete(decoded, dlen);
    decoded[dlen] = 0;
    if (dlen == 0 || capacity <= 1) {
        out[0] = 0;
        return 1;
    }
    int wide = MultiByteToWideChar(CP_UTF8, 0, decoded, (int)dlen, out, (int)(capacity - 1));
    if (wide > 0) {
        out[wide] = 0;
        return 1;
    }
    if (GetLastError() == ERROR_INSUFFICIENT_BUFFER) {
        int needed = MultiByteToWideChar(CP_UTF8, 0, decoded, (int)dlen, NULL, 0);
        if (needed > 0) {
            wchar_t *tmp = (wchar_t *)malloc((size_t)needed * sizeof(wchar_t));
            if (tmp) {
                int got = MultiByteToWideChar(CP_UTF8, 0, decoded, (int)dlen, tmp, needed);
                if (got > 0) {
                    size_t copy = (size_t)got < capacity - 1 ? (size_t)got : capacity - 1;
                    if (copy > 0 && tmp[copy - 1] >= 0xD800 && tmp[copy - 1] <= 0xDBFF)
                        copy--;
                    memcpy(out, tmp, copy * sizeof(wchar_t));
                    out[copy] = 0;
                    free(tmp);
                    return 1;
                }
                free(tmp);
            }
        }
        /* OOM fallback: shrink UTF-8 input on character boundaries until it fits. */
        size_t trim = dlen;
        while (trim > 0) {
            trim--;
            while (trim > 0 && ((unsigned char)decoded[trim] & 0xC0u) == 0x80u) trim--;
            if (trim == 0) break;
            wide = MultiByteToWideChar(CP_UTF8, 0, decoded, (int)trim, out, (int)(capacity - 1));
            if (wide > 0) {
                out[wide] = 0;
                return 1;
            }
        }
    }
    out[0] = 0;
    return 1;
}

/* Parse an unsigned 64-bit integer value for "<key>" from a JSON buffer. */
static inline int fsa_cp_json_uint64(const char *text, size_t size, const char *key,
                                     ULONGLONG *out) {
    if (!out) return 0;
    *out = 0;
    const char *p = fsa_cp_json_find_value(text, size, key);
    const char *end = text + size;
    if (!p || p >= end || *p < '0' || *p > '9') return 0;
    ULONGLONG value = 0;
    while (p < end && *p >= '0' && *p <= '9') {
        unsigned digit = (unsigned)(*p++ - '0');
        if (value > (ULLONG_MAX - digit) / 10) return 0;
        value = value * 10 + digit;
    }
    *out = value;
    return 1;
}

/* Parse reason, detail and elapsedMs from capture-profile-status.json. */
static inline int fsa_cp_parse_status(const char *text, size_t size, FSA_CaptureStatus *out) {
    if (!out) return 0;
    memset(out, 0, sizeof(*out));
    if (!text || size == 0) return 0;
    if (!fsa_cp_json_text(text, size, "reason", out->reason, FSA_CP_REASON_CHARS) || !out->reason[0])
        return 0;
    fsa_cp_json_text(text, size, "detail", out->detail, FSA_CP_DETAIL_CHARS);
    out->has_elapsed_ms = fsa_cp_json_uint64(text, size, "elapsedMs", &out->elapsed_ms);
    out->valid = 1;
    return 1;
}

static inline int fsa_cp_read_status(const wchar_t *path, FSA_CaptureStatus *out) {
    if (!out) return 0;
    memset(out, 0, sizeof(*out));
    if (!path || !path[0]) return 0;
    BYTE *data = NULL;
    DWORD size = 0;
    if (!fsa_cp_read_file(path, &data, &size)) return 0;
    int ok = fsa_cp_parse_status((const char *)data, size, out);
    free(data);
    return ok;
}

/* Map all 9 structured failure codes from profile_refresh.zig to language.h IDs. */
static inline FSA_Text fsa_cp_reason_text_id(const wchar_t *reason) {
    if (!reason || !reason[0]) return TXT_CAPTURE_LAYOUT_FAILED;
    if (!wcscmp(reason, L"script-missing")) return TXT_CP_ERR_SCRIPT_MISSING;
    if (!wcscmp(reason, L"table-missing")) return TXT_CP_ERR_TABLE_MISSING;
    if (!wcscmp(reason, L"python-spawn")) return TXT_CP_ERR_PYTHON_SPAWN;
    if (!wcscmp(reason, L"selector-timeout")) return TXT_CP_ERR_SELECTOR_TIMEOUT;
    if (!wcscmp(reason, L"selector-failed")) return TXT_CP_ERR_SELECTOR_FAILED;
    if (!wcscmp(reason, L"profile-missing")) return TXT_CP_ERR_PROFILE_MISSING;
    if (!wcscmp(reason, L"profile-invalid")) return TXT_CP_ERR_PROFILE_INVALID;
    if (!wcscmp(reason, L"input-missing")) return TXT_CP_ERR_INPUT_MISSING;
    if (!wcscmp(reason, L"internal-error")) return TXT_CP_ERR_INTERNAL_ERROR;
    return TXT_CAPTURE_LAYOUT_FAILED;
}

/* Fill the menu state from the image, cache and ordered table candidates. */
static inline void fsa_cp_compute(FSA_CaptureProfile *profile, const wchar_t *image,
                                  const wchar_t *cache, const wchar_t *const *tables, int table_count) {
    memset(profile, 0, sizeof(*profile));
    if (!fsa_cp_image_key(image, profile->disk)) return;
    profile->state |= FSA_CP_READABLE;
    wchar_t key[FSA_CP_KEY_CHARS], layout[FSA_CP_LAYOUT_CHARS];
    if (fsa_cp_cache_identity(cache, key, layout)) {
        wcscpy(profile->cache, key);
        if (!wcscmp(profile->disk, key)) {
            /* The cache is already about the running build: nothing to resolve. */
            profile->state |= FSA_CP_READY | FSA_CP_AVAILABLE;
            wcscpy(profile->layout, layout);
            return;
        }
    }
    for (int i = 0; i < table_count; i++) {
        if (tables[i] && fsa_cp_table_member(tables[i], profile->disk, layout)) {
            profile->state |= FSA_CP_AVAILABLE;
            wcscpy(profile->layout, layout);
            wcscpy(profile->table, tables[i]);
            return;
        }
    }
}
#endif
