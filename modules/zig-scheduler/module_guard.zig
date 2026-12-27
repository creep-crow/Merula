//! Install-root confinement and Windows ACL verification for native modules and helpers.
//! Zero C-header dependencies so standalone probes and unit tests can import this directly.
const std = @import("std");
const builtin = @import("builtin");

pub const ModuleKind = enum {
    bridge_dll,
    renderer_dll,
    asio_dll,
    wasapi_dll,
    pcm_capture_dll,
    pcm_ingress_dll,
    upmix_dll,
    upmix_cpu_fallback_dll,
    upmix_free_surround_dll,
    upmix_model,
    browser_node_exe,
    browser_agent_script,
    browser_backend_exe,
};

pub fn defaultRelativePath(kind: ModuleKind) []const u8 {
    return switch (kind) {
        .bridge_dll => "build/nsp-product/runtime/release/nsp_croksor.dll",
        .renderer_dll => "build/backend-relocation-20261022/lira/NSP.SpatialRenderer.dll",
        .asio_dll => "build/backend-relocation-20261022/asio/NSP.AsioOutput.dll",
        .wasapi_dll => "build/audio-backends/wasapi-exclusive-v1/NSP.WasapiOutput.dll",
        .pcm_capture_dll => "build/pcm-capture-v1/NSP.PcmCapture.dll",
        .pcm_ingress_dll => "build/pcm-capture-v1/NSP.PcmIngress.dll",
        .upmix_dll => "build/semantic-joint480-cpu/NSP.Joint480.dll",
        .upmix_cpu_fallback_dll => "build/semantic-joint480-cpu/NSP.Joint480.dll",
        .upmix_free_surround_dll => "build/freesurround-mature480/NSP.FreeSurround.dll",
        .upmix_model => "work/stemgen-vocal/vocals.onnx",
        .browser_node_exe => "work/node/node.exe",
        .browser_agent_script => "modules/browser-identity/agent.mjs",
        .browser_backend_exe => "build/browser-identity-v1/Merula.BrowserIdentity.exe",
    };
}

/// Returns true iff `path` begins with a Windows drive-letter root (`X:\` or `X:/`).
pub fn isWindowsDriveAbsolute(path: []const u8) bool {
    return path.len >= 3 and
        std.ascii.isAlphabetic(path[0]) and
        path[1] == ':' and
        (path[2] == '\\' or path[2] == '/');
}

/// Validates that `path` is a safe local Windows drive-letter absolute path:
/// - length in 3..=1024, no NUL bytes
/// - drive-letter absolute (rejects relative paths, UNC `\\server\share`, device `\\?\` / `\\.\`)
/// - no `.` or `..` traversal segments
/// - no Alternate Data Streams (`:` after index 1)
pub fn validateSafeDrivePath(path: []const u8) !void {
    if (path.len == 0 or path.len > 1024 or std.mem.indexOfScalar(u8, path, 0) != null)
        return error.InvalidDesktopPlaybackPath;
    if (!isWindowsDriveAbsolute(path))
        return error.InvalidDesktopPlaybackPath;
    if (std.mem.indexOfScalar(u8, path[2..], ':') != null)
        return error.InvalidDesktopPlaybackPath;
    var it = std.mem.tokenizeAny(u8, path[2..], "\\/");
    while (it.next()) |segment| {
        if (std.mem.eql(u8, segment, ".") or std.mem.eql(u8, segment, ".."))
            return error.InvalidDesktopPlaybackPath;
    }
}

/// Normalizes a safe Windows drive-letter absolute path to `X:\a\b\c` form
/// (forward slashes converted to backslashes, redundant separators collapsed,
/// trailing separator removed unless the path is a drive root like `C:\`).
pub fn canonicalizeLexical(allocator: std.mem.Allocator, path: []const u8) ![]u8 {
    try validateSafeDrivePath(path);
    var out = std.ArrayList(u8).init(allocator);
    errdefer out.deinit();
    try out.append(std.ascii.toUpper(path[0]));
    try out.append(':');
    try out.append('\\');
    var it = std.mem.tokenizeAny(u8, path[2..], "\\/");
    var first = true;
    while (it.next()) |segment| {
        if (!first) try out.append('\\');
        first = false;
        try out.appendSlice(segment);
    }
    return out.toOwnedSlice();
}

/// Joins an install root with an allowlisted relative path in canonical Windows form.
pub fn resolveInstallModule(allocator: std.mem.Allocator, root: []const u8, kind: ModuleKind) ![]u8 {
    const clean_root = try canonicalizeLexical(allocator, root);
    defer allocator.free(clean_root);
    const rel = defaultRelativePath(kind);
    const sep: []const u8 = if (clean_root[clean_root.len - 1] == '\\') "" else "\\";
    const joined = try std.fmt.allocPrint(allocator, "{s}{s}{s}", .{ clean_root, sep, rel });
    defer allocator.free(joined);
    return canonicalizeLexical(allocator, joined);
}

/// Case-insensitive Windows prefix containment check with path-separator boundary.
/// Both `canonical_root` and `canonical_candidate` must be normalized `X:\...` paths.
pub fn isWithinRootLexical(canonical_root: []const u8, canonical_candidate: []const u8) bool {
    if (canonical_candidate.len < canonical_root.len) return false;
    if (!std.ascii.eqlIgnoreCase(canonical_candidate[0..canonical_root.len], canonical_root)) return false;
    if (canonical_candidate.len == canonical_root.len) return true;
    if (canonical_root[canonical_root.len - 1] == '\\') return true;
    return canonical_candidate[canonical_root.len] == '\\';
}

/// Validates that `candidate` is a safe local path strictly inside `root` (lexical check).
pub fn validatePathUnderRoot(allocator: std.mem.Allocator, root: []const u8, candidate: []const u8) ![]u8 {
    const clean_root = try canonicalizeLexical(allocator, root);
    defer allocator.free(clean_root);
    const clean_candidate = try canonicalizeLexical(allocator, candidate);
    errdefer allocator.free(clean_candidate);
    if (!isWithinRootLexical(clean_root, clean_candidate) or clean_candidate.len == clean_root.len)
        return error.UntrustedModulePath;
    return clean_candidate;
}

/// Validates that `candidate` matches the exact allowlisted module path under `root`.
pub fn validateAllowlistedPath(allocator: std.mem.Allocator, root: []const u8, kind: ModuleKind, candidate: []const u8) ![]u8 {
    const expected = try resolveInstallModule(allocator, root, kind);
    errdefer allocator.free(expected);
    const actual = try canonicalizeLexical(allocator, candidate);
    defer allocator.free(actual);
    if (!std.ascii.eqlIgnoreCase(actual, expected)) return error.UntrustedModulePath;
    return expected;
}

/// Strips `\\?\` prefix returned by `GetFinalPathNameByHandleW` and rejects `\\?\UNC\`.
pub fn stripExtendedPrefix(final_path: []const u8) ![]const u8 {
    if (std.mem.startsWith(u8, final_path, "\\\\?\\UNC\\") or
        std.mem.startsWith(u8, final_path, "\\\\?\\unc\\"))
        return error.UntrustedModulePath;
    if (std.mem.startsWith(u8, final_path, "\\\\?\\")) {
        const stripped = final_path[4..];
        if (!isWindowsDriveAbsolute(stripped)) return error.UntrustedModulePath;
        return stripped;
    }
    if (!isWindowsDriveAbsolute(final_path)) return error.UntrustedModulePath;
    return final_path;
}

/// Derives the installation root (`dirname(dirname(dirname(selfExe)))`).
pub fn installRoot(allocator: std.mem.Allocator) ![]u8 {
    const exe = try std.fs.selfExePathAlloc(allocator);
    defer allocator.free(exe);
    const d1 = std.fs.path.dirname(exe) orelse return error.RootRequired;
    const d2 = std.fs.path.dirname(d1) orelse return error.RootRequired;
    const d3 = std.fs.path.dirname(d2) orelse return error.RootRequired;
    return allocator.dupe(u8, d3);
}

/// Returns true if the current process runs with an elevated Windows token.
pub fn isProcessElevated() bool {
    if (builtin.os.tag != .windows) return false;
    var token: ?win.HANDLE = null;
    if (win.OpenProcessToken(win.GetCurrentProcess(), win.TOKEN_QUERY, &token) == 0 or token == null)
        return true; // Fail closed when elevation state cannot be determined.
    defer _ = win.CloseHandle(token.?);
    var elevation: win.TOKEN_ELEVATION = .{ .TokenIsElevated = 0 };
    var size: u32 = 0;
    if (win.GetTokenInformation(token.?, win.TokenElevation, &elevation, @sizeOf(win.TOKEN_ELEVATION), &size) == 0)
        return true;
    return elevation.TokenIsElevated != 0;
}

/// Runtime guard called before `LoadLibraryExW` and helper process spawn.
/// Resolves canonical final paths via `GetFinalPathNameByHandleW`, verifies
/// install-root confinement (blocking junctions/symlinks), and when elevated
/// verifies that the target and every parent directory up to the install root
/// are owned by Administrators or SYSTEM with no non-admin write ACEs.
pub fn verifyModulePath(allocator: std.mem.Allocator, path: []const u8) ![]u8 {
    const root = try installRoot(allocator);
    defer allocator.free(root);
    return verifyModulePathWithRoot(allocator, root, path);
}

pub fn verifyModulePathWithRoot(allocator: std.mem.Allocator, root: []const u8, path: []const u8) ![]u8 {
    if (builtin.os.tag != .windows) {
        return validatePathUnderRoot(allocator, root, path);
    }

    const elevated = isProcessElevated();
    const diagnostic = isDiagnosticUnconfinedEnabled(allocator);
    if (diagnostic and elevated) return error.ElevatedDiagnosticModeForbidden;

    // Always reject malformed / UNC / traversal / ADS paths up front.
    const lexical = try canonicalizeLexical(allocator, path);
    defer allocator.free(lexical);

    if (diagnostic and !elevated) {
        const diag_handle = try openNonReparseObject(allocator, lexical, false, false);
        defer _ = win.CloseHandle(diag_handle);
        return finalPathForHandle(allocator, diag_handle);
    }

    const lexical_root = try canonicalizeLexical(allocator, root);
    defer allocator.free(lexical_root);
    if (!isWithinRootLexical(lexical_root, lexical) or lexical.len == lexical_root.len)
        return error.UntrustedModulePath;

    const target_handle = try openNonReparseObject(allocator, lexical, false, false);
    defer _ = win.CloseHandle(target_handle);
    const canonical_target = try finalPathForHandle(allocator, target_handle);
    errdefer allocator.free(canonical_target);

    const root_handle = try openNonReparseObject(allocator, lexical_root, true, false);
    defer _ = win.CloseHandle(root_handle);
    const canonical_root = try finalPathForHandle(allocator, root_handle);
    defer allocator.free(canonical_root);

    if (!isWithinRootLexical(canonical_root, canonical_target) or canonical_target.len == canonical_root.len)
        return error.UntrustedModulePath;

    if (elevated) {
        try verifyHandleAcl(target_handle, false);
        try verifyParentHierarchyAcls(allocator, canonical_root, canonical_target);
    }

    return canonical_target;
}

/// Verifies a Python interpreter executable path.
/// Rejects relative or bare names (such as `"python.exe"`), UNC/device paths,
/// traversal segments, Alternate Data Streams, reparse points, and hard links,
/// resolves the canonical final path via `GetFinalPathNameByHandleW`, and when
/// elevated verifies Administrator/SYSTEM/TrustedInstaller ownership and absence
/// of non-admin write ACEs on the open file handle and its ancestor directory hierarchy.
pub fn verifyPythonExecutable(allocator: std.mem.Allocator, path: []const u8) ![]u8 {
    const lexical = canonicalizeLexical(allocator, path) catch return error.UntrustedPythonPath;
    if (builtin.os.tag != .windows) {
        return lexical;
    }
    defer allocator.free(lexical);

    const target_handle = try openNonReparseObject(allocator, lexical, false, false);
    defer _ = win.CloseHandle(target_handle);
    const canonical = try finalPathForHandle(allocator, target_handle);
    errdefer allocator.free(canonical);

    if (isProcessElevated()) {
        try verifyHandleAcl(target_handle, false);
        try verifyParentHierarchyAclsToDriveRoot(allocator, canonical);
    }

    return canonical;
}

/// Resolves the `--python` CLI argument for scheduler subcommands.
/// When elevated, fails closed if omitted or if the path fails `verifyPythonExecutable`.
/// When non-elevated, preserves the `"python.exe"` default for local developer and
/// unit-test workflows while still validating explicit non-bare paths lexically.
pub fn resolvePythonArg(allocator: std.mem.Allocator, explicit: ?[]const u8) ![]u8 {
    if (isProcessElevated()) {
        const raw = explicit orelse return error.PythonPathRequired;
        return verifyPythonExecutable(allocator, raw);
    }
    const raw = explicit orelse return allocator.dupe(u8, "python.exe");
    if (std.ascii.eqlIgnoreCase(raw, "python.exe")) return allocator.dupe(u8, raw);
    return canonicalizeLexical(allocator, raw) catch return error.UntrustedPythonPath;
}

/// Returns the canonical explicit path to Windows PowerShell
/// (`%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe`), verifying
/// its final path and ACL hierarchy when elevated.
pub fn systemPowerShellPath(allocator: std.mem.Allocator) ![]u8 {
    const sys_root = std.process.getEnvVarOwned(allocator, "SystemRoot") catch
        try allocator.dupe(u8, "C:\\Windows");
    defer allocator.free(sys_root);
    const clean_root = canonicalizeLexical(allocator, sys_root) catch return error.UntrustedExecutablePath;
    defer allocator.free(clean_root);
    const sep: []const u8 = if (clean_root[clean_root.len - 1] == '\\') "" else "\\";
    const joined = try std.fmt.allocPrint(
        allocator,
        "{s}{s}System32\\WindowsPowerShell\\v1.0\\powershell.exe",
        .{ clean_root, sep },
    );
    defer allocator.free(joined);
    const lexical = canonicalizeLexical(allocator, joined) catch return error.UntrustedExecutablePath;
    if (builtin.os.tag != .windows) {
        return lexical;
    }
    defer allocator.free(lexical);

    // Windows CBS/WinSxS services System32 binaries (including powershell.exe)
    // as NTFS hard links into %SystemRoot%\WinSxS (nNumberOfLinks >= 2).
    // Reparse points are still rejected, and handle-anchored owner/DACL checks
    // plus ancestor directory ACL verification still enforce the full boundary.
    const target_handle = try openNonReparseObject(allocator, lexical, false, true);
    defer _ = win.CloseHandle(target_handle);
    const canonical = try finalPathForHandle(allocator, target_handle);
    errdefer allocator.free(canonical);

    if (isProcessElevated()) {
        try verifyHandleAcl(target_handle, false);
        try verifyParentHierarchyAclsToDriveRoot(allocator, canonical);
    }

    return canonical;
}

fn isDiagnosticUnconfinedEnabled(allocator: std.mem.Allocator) bool {
    const value = std.process.getEnvVarOwned(allocator, "NSP_ALLOW_UNCONFINED_MODULES") catch return false;
    defer allocator.free(value);
    return std.mem.eql(u8, value, "1");
}

fn openNonReparseObject(allocator: std.mem.Allocator, path: []const u8, is_dir: bool, allow_hard_links: bool) !win.HANDLE {
    const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, path);
    defer allocator.free(wide);
    const flags: u32 = if (is_dir)
        (win.FILE_FLAG_BACKUP_SEMANTICS | win.FILE_FLAG_OPEN_REPARSE_POINT)
    else
        (win.FILE_ATTRIBUTE_NORMAL | win.FILE_FLAG_OPEN_REPARSE_POINT);
    const handle = win.CreateFileW(
        wide.ptr,
        win.FILE_READ_ATTRIBUTES | win.READ_CONTROL,
        win.FILE_SHARE_READ | win.FILE_SHARE_WRITE | win.FILE_SHARE_DELETE,
        null,
        win.OPEN_EXISTING,
        flags,
        null,
    );
    if (handle == win.INVALID_HANDLE_VALUE) return error.ModulePathOpenFailed;
    errdefer _ = win.CloseHandle(handle);

    var info: win.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(win.BY_HANDLE_FILE_INFORMATION);
    if (win.GetFileInformationByHandle(handle, &info) == 0) return error.UntrustedModulePath;
    if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) return error.UntrustedModulePath;
    if (is_dir) {
        if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_DIRECTORY) == 0) return error.UntrustedModulePath;
    } else {
        if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_DIRECTORY) != 0) return error.UntrustedModulePath;
        if (!allow_hard_links and info.nNumberOfLinks > 1) return error.UntrustedModulePath;
    }
    return handle;
}

fn finalPathForHandle(allocator: std.mem.Allocator, handle: win.HANDLE) ![]u8 {
    var buf: [4096]u16 = undefined;
    const len = win.GetFinalPathNameByHandleW(handle, &buf, buf.len, win.FILE_NAME_NORMALIZED | win.VOLUME_NAME_DOS);
    if (len == 0 or len >= buf.len) return error.UntrustedModulePath;
    const utf8 = try std.unicode.utf16LeToUtf8Alloc(allocator, buf[0..len]);
    defer allocator.free(utf8);
    const stripped = try stripExtendedPrefix(utf8);
    return canonicalizeLexical(allocator, stripped);
}

fn verifyParentHierarchyAcls(allocator: std.mem.Allocator, canonical_root: []const u8, canonical_target: []const u8) !void {
    var current: []const u8 = canonical_target;
    while (true) {
        const parent = parentDirWindows(current) orelse break;
        if (!isWithinRootLexical(canonical_root, parent)) break;
        try verifyDirectoryObjectAcl(allocator, parent);
        if (std.ascii.eqlIgnoreCase(parent, canonical_root)) break;
        current = parent;
    }
}

/// Verifies ACLs on every ancestor directory of `canonical_target` up to
/// (but excluding) the 3-character drive root (`X:\`), which cannot be renamed
/// and carries standard Windows `BUILTIN\Users:(CI)AD` folder-creation ACEs.
fn verifyParentHierarchyAclsToDriveRoot(allocator: std.mem.Allocator, canonical_target: []const u8) !void {
    var current: []const u8 = canonical_target;
    while (true) {
        const parent = parentDirWindows(current) orelse break;
        if (parent.len <= 3) break;
        try verifyDirectoryObjectAcl(allocator, parent);
        current = parent;
    }
}

fn parentDirWindows(path: []const u8) ?[]const u8 {
    if (path.len <= 3) return null;
    const idx = std.mem.lastIndexOfScalar(u8, path, '\\') orelse return null;
    if (idx <= 2) return path[0..3];
    return path[0..idx];
}

fn verifyDirectoryObjectAcl(allocator: std.mem.Allocator, path: []const u8) !void {
    const handle = openNonReparseObject(allocator, path, true, false) catch |err| switch (err) {
        error.ModulePathOpenFailed => return error.ModuleAclCheckFailed,
        else => return err,
    };
    defer _ = win.CloseHandle(handle);
    try verifyHandleAcl(handle, true);
}

fn verifyHandleAcl(handle: win.HANDLE, is_dir: bool) !void {
    var owner_sid: ?*anyopaque = null;
    var dacl: ?*win.ACL = null;
    var sd: ?*anyopaque = null;
    const status = win.GetSecurityInfo(
        handle,
        win.SE_FILE_OBJECT,
        win.OWNER_SECURITY_INFORMATION | win.DACL_SECURITY_INFORMATION,
        &owner_sid,
        null,
        &dacl,
        null,
        &sd,
    );
    if (status != 0 or sd == null) return error.ModuleAclCheckFailed;
    defer _ = win.LocalFree(sd.?);

    if (owner_sid == null or !isTrustedAdminOrSystemSid(owner_sid.?))
        return error.UntrustedModuleOwner;

    // A NULL DACL grants Everyone full access.
    const acl = dacl orelse return error.UntrustedModuleAcl;
    var acl_info: win.ACL_SIZE_INFORMATION = std.mem.zeroes(win.ACL_SIZE_INFORMATION);
    if (win.GetAclInformation(acl, &acl_info, @sizeOf(win.ACL_SIZE_INFORMATION), win.AclSizeInformation) == 0)
        return error.ModuleAclCheckFailed;

    const write_mask: u32 =
        win.FILE_WRITE_DATA |
        win.FILE_APPEND_DATA |
        win.FILE_WRITE_EA |
        win.FILE_DELETE_CHILD |
        win.FILE_WRITE_ATTRIBUTES |
        win.DELETE |
        win.WRITE_DAC |
        win.WRITE_OWNER |
        win.GENERIC_WRITE |
        win.GENERIC_ALL;

    var i: u32 = 0;
    while (i < acl_info.AceCount) : (i += 1) {
        var ace_ptr: ?*anyopaque = null;
        if (win.GetAce(acl, i, &ace_ptr) == 0 or ace_ptr == null)
            return error.ModuleAclCheckFailed;
        const header: *const win.ACE_HEADER = @ptrCast(@alignCast(ace_ptr.?));
        var mask: u32 = 0;
        var sid_ptr: *anyopaque = undefined;
        switch (header.AceType) {
            win.ACCESS_ALLOWED_ACE_TYPE, win.ACCESS_ALLOWED_CALLBACK_ACE_TYPE => {
                if (header.AceSize < @sizeOf(win.ACCESS_ALLOWED_ACE)) return error.UntrustedModuleAcl;
                const allowed: *const win.ACCESS_ALLOWED_ACE = @ptrCast(@alignCast(ace_ptr.?));
                mask = allowed.Mask;
                sid_ptr = @ptrCast(@constCast(&allowed.SidStart));
            },
            win.ACCESS_ALLOWED_OBJECT_ACE_TYPE, win.ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE => {
                if (header.AceSize < @sizeOf(win.ACCESS_ALLOWED_OBJECT_ACE_PREFIX)) return error.UntrustedModuleAcl;
                const obj: *const win.ACCESS_ALLOWED_OBJECT_ACE_PREFIX = @ptrCast(@alignCast(ace_ptr.?));
                mask = obj.Mask;
                var sid_offset: usize = @sizeOf(win.ACCESS_ALLOWED_OBJECT_ACE_PREFIX);
                if ((obj.Flags & win.ACE_OBJECT_TYPE_PRESENT) != 0) sid_offset += 16;
                if ((obj.Flags & win.ACE_INHERITED_OBJECT_TYPE_PRESENT) != 0) sid_offset += 16;
                if (header.AceSize < sid_offset + 8) return error.UntrustedModuleAcl;
                const raw_bytes: [*]const u8 = @ptrCast(ace_ptr.?);
                sid_ptr = @ptrCast(@constCast(&raw_bytes[sid_offset]));
            },
            win.ACCESS_DENIED_ACE_TYPE,
            win.ACCESS_DENIED_OBJECT_ACE_TYPE,
            win.ACCESS_DENIED_CALLBACK_ACE_TYPE,
            win.ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE,
            win.SYSTEM_AUDIT_ACE_TYPE,
            win.SYSTEM_ALARM_ACE_TYPE,
            win.SYSTEM_AUDIT_OBJECT_ACE_TYPE,
            win.SYSTEM_ALARM_OBJECT_ACE_TYPE,
            win.SYSTEM_AUDIT_CALLBACK_ACE_TYPE,
            win.SYSTEM_ALARM_CALLBACK_ACE_TYPE,
            win.SYSTEM_AUDIT_CALLBACK_OBJECT_ACE_TYPE,
            win.SYSTEM_ALARM_CALLBACK_OBJECT_ACE_TYPE,
            win.SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            win.SYSTEM_RESOURCE_ATTRIBUTE_ACE_TYPE,
            win.SYSTEM_SCOPED_POLICY_ID_ACE_TYPE,
            win.SYSTEM_PROCESS_TRUST_LABEL_ACE_TYPE,
            win.SYSTEM_ACCESS_FILTER_ACE_TYPE,
            => continue,
            else => return error.UntrustedModuleAcl,
        }
        if ((mask & write_mask) == 0) continue;
        if (isTrustedAdminOrSystemSid(sid_ptr)) continue;
        // Standard C:\Program Files directories carry an inherit-only CREATOR OWNER
        // placeholder ACE. It grants no access to the directory itself and can only
        // apply to newly created children, which non-admins cannot create because any
        // non-admin write/create ACE on the directory is rejected above.
        if (is_dir and (header.AceFlags & win.INHERIT_ONLY_ACE) != 0 and isCreatorOwnerSid(sid_ptr))
            continue;
        return error.UntrustedModuleAcl;
    }
}

fn isTrustedAdminOrSystemSid(sid: *anyopaque) bool {
    if (win.IsValidSid(sid) == 0) return false;
    var admin_sid: [68]u8 = undefined;
    var admin_size: u32 = admin_sid.len;
    if (win.CreateWellKnownSid(win.WinBuiltinAdministratorsSid, null, &admin_sid, &admin_size) != 0) {
        if (win.EqualSid(sid, &admin_sid) != 0) return true;
    }
    var system_sid: [68]u8 = undefined;
    var system_size: u32 = system_sid.len;
    if (win.CreateWellKnownSid(win.WinLocalSystemSid, null, &system_sid, &system_size) != 0) {
        if (win.EqualSid(sid, &system_sid) != 0) return true;
    }
    // NT SERVICE\TrustedInstaller (S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464)
    var nt_authority = win.SID_IDENTIFIER_AUTHORITY{ .Value = .{ 0, 0, 0, 0, 0, 5 } };
    var ti_sid: ?*anyopaque = null;
    if (win.AllocateAndInitializeSid(
        &nt_authority,
        6,
        80,
        956008885,
        3418522649,
        1831038044,
        1853292631,
        2271478464,
        0,
        0,
        &ti_sid,
    ) != 0 and ti_sid != null) {
        defer _ = win.FreeSid(ti_sid.?);
        if (win.EqualSid(sid, ti_sid.?) != 0) return true;
    }
    return false;
}

fn isCreatorOwnerSid(sid: *anyopaque) bool {
    if (win.IsValidSid(sid) == 0) return false;
    var creator_sid: [68]u8 = undefined;
    var creator_size: u32 = creator_sid.len;
    if (win.CreateWellKnownSid(win.WinCreatorOwnerSid, null, &creator_sid, &creator_size) != 0) {
        if (win.EqualSid(sid, &creator_sid) != 0) return true;
    }
    return false;
}

const win = struct {
    const HANDLE = *anyopaque;
    const BOOL = i32;
    const DWORD = u32;
    const INVALID_HANDLE_VALUE: HANDLE = @ptrFromInt(std.math.maxInt(usize));
    const TOKEN_QUERY: u32 = 0x0008;
    const TokenElevation: u32 = 20;
    const TOKEN_ELEVATION = extern struct { TokenIsElevated: u32 };

    const FILE_READ_ATTRIBUTES: u32 = 0x0080;
    const READ_CONTROL: u32 = 0x00020000;
    const FILE_SHARE_READ: u32 = 0x00000001;
    const FILE_SHARE_WRITE: u32 = 0x00000002;
    const FILE_SHARE_DELETE: u32 = 0x00000004;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x00000010;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x00000080;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x00000400;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
    const FILE_NAME_NORMALIZED: u32 = 0x0;
    const VOLUME_NAME_DOS: u32 = 0x0;

    const SE_FILE_OBJECT: u32 = 1;
    const OWNER_SECURITY_INFORMATION: u32 = 0x00000001;
    const DACL_SECURITY_INFORMATION: u32 = 0x00000004;
    const AclSizeInformation: u32 = 2;
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x00;
    const ACCESS_DENIED_ACE_TYPE: u8 = 0x01;
    const SYSTEM_AUDIT_ACE_TYPE: u8 = 0x02;
    const SYSTEM_ALARM_ACE_TYPE: u8 = 0x03;
    const ACCESS_ALLOWED_OBJECT_ACE_TYPE: u8 = 0x05;
    const ACCESS_DENIED_OBJECT_ACE_TYPE: u8 = 0x06;
    const SYSTEM_AUDIT_OBJECT_ACE_TYPE: u8 = 0x07;
    const SYSTEM_ALARM_OBJECT_ACE_TYPE: u8 = 0x08;
    const ACCESS_ALLOWED_CALLBACK_ACE_TYPE: u8 = 0x09;
    const ACCESS_DENIED_CALLBACK_ACE_TYPE: u8 = 0x0A;
    const ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE: u8 = 0x0B;
    const ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE: u8 = 0x0C;
    const SYSTEM_AUDIT_CALLBACK_ACE_TYPE: u8 = 0x0D;
    const SYSTEM_ALARM_CALLBACK_ACE_TYPE: u8 = 0x0E;
    const SYSTEM_AUDIT_CALLBACK_OBJECT_ACE_TYPE: u8 = 0x0F;
    const SYSTEM_ALARM_CALLBACK_OBJECT_ACE_TYPE: u8 = 0x10;
    const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 0x11;
    const SYSTEM_RESOURCE_ATTRIBUTE_ACE_TYPE: u8 = 0x12;
    const SYSTEM_SCOPED_POLICY_ID_ACE_TYPE: u8 = 0x13;
    const SYSTEM_PROCESS_TRUST_LABEL_ACE_TYPE: u8 = 0x14;
    const SYSTEM_ACCESS_FILTER_ACE_TYPE: u8 = 0x15;
    const ACE_OBJECT_TYPE_PRESENT: u32 = 0x00000001;
    const ACE_INHERITED_OBJECT_TYPE_PRESENT: u32 = 0x00000002;
    const INHERIT_ONLY_ACE: u8 = 0x08;

    const FILE_WRITE_DATA: u32 = 0x0002;
    const FILE_APPEND_DATA: u32 = 0x0004;
    const FILE_WRITE_EA: u32 = 0x0010;
    const FILE_DELETE_CHILD: u32 = 0x0040;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const DELETE: u32 = 0x00010000;
    const WRITE_DAC: u32 = 0x00040000;
    const WRITE_OWNER: u32 = 0x00080000;
    const GENERIC_WRITE: u32 = 0x40000000;
    const GENERIC_ALL: u32 = 0x10000000;

    const WinCreatorOwnerSid: u32 = 3;
    const WinLocalSystemSid: u32 = 22;
    const WinBuiltinAdministratorsSid: u32 = 26;

    const FILETIME = extern struct {
        dwLowDateTime: DWORD,
        dwHighDateTime: DWORD,
    };

    const BY_HANDLE_FILE_INFORMATION = extern struct {
        dwFileAttributes: DWORD,
        ftCreationTime: FILETIME,
        ftLastAccessTime: FILETIME,
        ftLastWriteTime: FILETIME,
        dwVolumeSerialNumber: DWORD,
        nFileSizeHigh: DWORD,
        nFileSizeLow: DWORD,
        nNumberOfLinks: DWORD,
        nFileIndexHigh: DWORD,
        nFileIndexLow: DWORD,
    };

    const SID_IDENTIFIER_AUTHORITY = extern struct {
        Value: [6]u8,
    };

    const ACL = extern struct {
        AclRevision: u8,
        Sbz1: u8,
        AclSize: u16,
        AceCount: u16,
        Sbz2: u16,
    };
    const ACL_SIZE_INFORMATION = extern struct {
        AceCount: u32,
        AclBytesInUse: u32,
        AclBytesFree: u32,
    };
    const ACE_HEADER = extern struct {
        AceType: u8,
        AceFlags: u8,
        AceSize: u16,
    };
    const ACCESS_ALLOWED_ACE = extern struct {
        Header: ACE_HEADER,
        Mask: u32,
        SidStart: u32,
    };
    const ACCESS_ALLOWED_OBJECT_ACE_PREFIX = extern struct {
        Header: ACE_HEADER,
        Mask: u32,
        Flags: u32,
    };

    extern "kernel32" fn GetCurrentProcess() callconv(std.os.windows.WINAPI) HANDLE;
    extern "kernel32" fn CloseHandle(hObject: HANDLE) callconv(std.os.windows.WINAPI) BOOL;
    extern "kernel32" fn LocalFree(hMem: *anyopaque) callconv(std.os.windows.WINAPI) ?*anyopaque;
    extern "kernel32" fn CreateFileW(
        lpFileName: [*:0]const u16,
        dwDesiredAccess: DWORD,
        dwShareMode: DWORD,
        lpSecurityAttributes: ?*anyopaque,
        dwCreationDisposition: DWORD,
        dwFlagsAndAttributes: DWORD,
        hTemplateFile: ?HANDLE,
    ) callconv(std.os.windows.WINAPI) HANDLE;
    extern "kernel32" fn GetFileInformationByHandle(
        hFile: HANDLE,
        lpFileInformation: *BY_HANDLE_FILE_INFORMATION,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "kernel32" fn GetFinalPathNameByHandleW(
        hFile: HANDLE,
        lpszFilePath: [*]u16,
        cchFilePath: DWORD,
        dwFlags: DWORD,
    ) callconv(std.os.windows.WINAPI) DWORD;

    extern "advapi32" fn OpenProcessToken(
        ProcessHandle: HANDLE,
        DesiredAccess: DWORD,
        TokenHandle: *?HANDLE,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn GetTokenInformation(
        TokenHandle: HANDLE,
        TokenInformationClass: DWORD,
        TokenInformation: ?*anyopaque,
        TokenInformationLength: DWORD,
        ReturnLength: *DWORD,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn GetSecurityInfo(
        handle: HANDLE,
        ObjectType: DWORD,
        SecurityInfo: DWORD,
        ppsidOwner: ?*?*anyopaque,
        ppsidGroup: ?*?*anyopaque,
        ppDacl: ?*?*ACL,
        ppSacl: ?*?*ACL,
        ppSecurityDescriptor: *?*anyopaque,
    ) callconv(std.os.windows.WINAPI) DWORD;
    extern "advapi32" fn GetAclInformation(
        pAcl: *ACL,
        pAclInformation: *anyopaque,
        nAclInformationLength: DWORD,
        dwAclInformationClass: DWORD,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn GetAce(
        pAcl: *ACL,
        dwAceIndex: DWORD,
        pAce: *?*anyopaque,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn IsValidSid(pSid: *anyopaque) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn EqualSid(pSid1: *anyopaque, pSid2: *anyopaque) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn CreateWellKnownSid(
        WellKnownSidType: DWORD,
        DomainSid: ?*anyopaque,
        pSid: *anyopaque,
        cbSid: *DWORD,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn AllocateAndInitializeSid(
        pIdentifierAuthority: *const SID_IDENTIFIER_AUTHORITY,
        nSubAuthorityCount: u8,
        nSubAuthority0: DWORD,
        nSubAuthority1: DWORD,
        nSubAuthority2: DWORD,
        nSubAuthority3: DWORD,
        nSubAuthority4: DWORD,
        nSubAuthority5: DWORD,
        nSubAuthority6: DWORD,
        nSubAuthority7: DWORD,
        pSid: *?*anyopaque,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn FreeSid(pSid: *anyopaque) callconv(std.os.windows.WINAPI) ?*anyopaque;
};

test "module_guard rejects UNC, traversal, device paths, ADS, and prefix escapes" {
    const alloc = std.testing.allocator;
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, validateSafeDrivePath("relative.dll"));
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, validateSafeDrivePath("\\\\attacker\\share\\evil.dll"));
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, validateSafeDrivePath("//attacker/share/evil.dll"));
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, validateSafeDrivePath("\\\\?\\C:\\NSP\\bridge.dll"));
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, validateSafeDrivePath("\\\\.\\C:\\NSP\\bridge.dll"));
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, validateSafeDrivePath("C:\\NSP\\..\\evil.dll"));
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, validateSafeDrivePath("C:/NSP/build/../../evil.dll"));
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, validateSafeDrivePath("C:\\NSP\\bridge.dll:stream"));
    try std.testing.expectError(error.UntrustedModulePath, validatePathUnderRoot(alloc, "C:\\NSP", "C:\\NSP-evil\\bridge.dll"));
    try std.testing.expectError(error.UntrustedModulePath, validatePathUnderRoot(alloc, "C:\\NSP", "C:\\Users\\victim\\AppData\\Local\\evil.dll"));
    try std.testing.expectError(error.UntrustedModulePath, stripExtendedPrefix("\\\\?\\UNC\\attacker\\share\\evil.dll"));

    const stripped = try stripExtendedPrefix("\\\\?\\C:\\Program Files\\NSP\\bridge.dll");
    try std.testing.expectEqualStrings("C:\\Program Files\\NSP\\bridge.dll", stripped);

    const expected = try validateAllowlistedPath(
        alloc,
        "C:\\Program Files\\Merula",
        .bridge_dll,
        "c:/Program Files/Merula/build/nsp-product/runtime/release/nsp_croksor.dll",
    );
    defer alloc.free(expected);
    try std.testing.expectEqualStrings("C:\\Program Files\\Merula\\build\\nsp-product\\runtime\\release\\nsp_croksor.dll", expected);

    try std.testing.expectError(
        error.UntrustedModulePath,
        validateAllowlistedPath(alloc, "C:\\Program Files\\Merula", .bridge_dll, "C:\\Program Files\\Merula\\evil.dll"),
    );
}

fn runIcaclsForTest(allocator: std.mem.Allocator, argv: []const []const u8) !void {
    const result = try std.process.Child.run(.{
        .allocator = allocator,
        .argv = argv,
    });
    defer allocator.free(result.stdout);
    defer allocator.free(result.stderr);
    switch (result.term) {
        .Exited => |code| if (code != 0) return error.IcaclsFailed,
        else => return error.IcaclsFailed,
    }
}

test "verifyModulePathWithRoot enforces Windows ACLs on elevated tokens" {
    if (builtin.os.tag != .windows or !isProcessElevated()) return;
    const alloc = std.testing.allocator;
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();

    try tmp.dir.makePath("sub");
    try tmp.dir.writeFile(.{ .sub_path = "sub/dummy.dll", .data = "fixture" });

    const root_path = try tmp.dir.realpathAlloc(alloc, ".");
    defer alloc.free(root_path);
    const sub_path = try tmp.dir.realpathAlloc(alloc, "sub");
    defer alloc.free(sub_path);
    const dll_path = try tmp.dir.realpathAlloc(alloc, "sub/dummy.dll");
    defer alloc.free(dll_path);

    // 1. Align temp install root with expected admin-owned ACL layout: must pass.
    try runIcaclsForTest(alloc, &.{ "icacls.exe", root_path, "/setowner", "*S-1-5-32-544", "/T", "/Q" });
    try runIcaclsForTest(alloc, &.{ "icacls.exe", root_path, "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*S-1-5-32-545:(OI)(CI)RX", "/Q" });
    try runIcaclsForTest(alloc, &.{ "icacls.exe", sub_path, "/reset", "/T", "/Q" });

    const verified_ok = try verifyModulePathWithRoot(alloc, root_path, dll_path);
    defer alloc.free(verified_ok);

    // 2. Standard C:\Program Files inherit-only CREATOR OWNER ACE on directory: must pass.
    try runIcaclsForTest(alloc, &.{ "icacls.exe", root_path, "/grant", "*S-1-3-0:(OI)(CI)(IO)F", "/Q" });
    const verified_co = try verifyModulePathWithRoot(alloc, root_path, dll_path);
    defer alloc.free(verified_co);

    // 3. Untrusted parent directory (BUILTIN\Users Modify): must be rejected.
    try runIcaclsForTest(alloc, &.{ "icacls.exe", sub_path, "/grant", "*S-1-5-32-545:(OI)(CI)M", "/Q" });
    try std.testing.expectError(error.UntrustedModuleAcl, verifyModulePathWithRoot(alloc, root_path, dll_path));

    // 4. Reset parent directory, then make module file itself writable by Everyone: must be rejected.
    try runIcaclsForTest(alloc, &.{ "icacls.exe", sub_path, "/reset", "/T", "/Q" });
    try runIcaclsForTest(alloc, &.{ "icacls.exe", dll_path, "/grant", "*S-1-1-0:W", "/Q" });
    try std.testing.expectError(error.UntrustedModuleAcl, verifyModulePathWithRoot(alloc, root_path, dll_path));
}

test "verifyPythonExecutable rejects bare names, relative paths, UNC, traversal, and ADS" {
    const alloc = std.testing.allocator;
    try std.testing.expectError(error.UntrustedPythonPath, verifyPythonExecutable(alloc, ""));
    try std.testing.expectError(error.UntrustedPythonPath, verifyPythonExecutable(alloc, "python.exe"));
    try std.testing.expectError(error.UntrustedPythonPath, verifyPythonExecutable(alloc, ".\\python.exe"));
    try std.testing.expectError(error.UntrustedPythonPath, verifyPythonExecutable(alloc, "scripts\\python.exe"));
    try std.testing.expectError(error.UntrustedPythonPath, verifyPythonExecutable(alloc, "\\\\attacker\\share\\python.exe"));
    try std.testing.expectError(error.UntrustedPythonPath, verifyPythonExecutable(alloc, "\\\\?\\C:\\Python312\\python.exe"));
    try std.testing.expectError(error.UntrustedPythonPath, verifyPythonExecutable(alloc, "C:\\Python312\\..\\evil\\python.exe"));
    try std.testing.expectError(error.UntrustedPythonPath, verifyPythonExecutable(alloc, "C:\\Python312\\python.exe:stream"));
}

test "verifyPythonExecutable enforces Windows ACLs on elevated tokens" {
    if (builtin.os.tag != .windows or !isProcessElevated()) return;
    const alloc = std.testing.allocator;
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();

    try tmp.dir.makePath("pybin");
    try tmp.dir.writeFile(.{ .sub_path = "pybin/python.exe", .data = "fixture" });

    const py_dir = try tmp.dir.realpathAlloc(alloc, "pybin");
    defer alloc.free(py_dir);
    const py_exe = try tmp.dir.realpathAlloc(alloc, "pybin/python.exe");
    defer alloc.free(py_exe);

    // User-writable directory under temp must be rejected when elevated.
    try runIcaclsForTest(alloc, &.{ "icacls.exe", py_dir, "/grant", "*S-1-5-32-545:(OI)(CI)M", "/Q" });
    try std.testing.expectError(error.UntrustedModuleAcl, verifyPythonExecutable(alloc, py_exe));
}

test "systemPowerShellPath resolves trusted Windows PowerShell binary" {
    if (builtin.os.tag != .windows) return;
    const alloc = std.testing.allocator;
    const ps = try systemPowerShellPath(alloc);
    defer alloc.free(ps);
    try std.testing.expect(std.ascii.endsWithIgnoreCase(ps, "\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"));
}
