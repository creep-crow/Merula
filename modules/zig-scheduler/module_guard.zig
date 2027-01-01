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

/// Queries whether the current process runs with an elevated Windows token.
/// Returns `error.TokenUnavailable` if the process token or elevation state
/// cannot be queried.
pub fn queryProcessElevation() error{TokenUnavailable}!bool {
    if (builtin.os.tag != .windows) return false;
    var token: ?win.HANDLE = null;
    if (win.OpenProcessToken(win.GetCurrentProcess(), win.TOKEN_QUERY, &token) == 0 or token == null)
        return error.TokenUnavailable;
    defer _ = win.CloseHandle(token.?);
    var elevation: win.TOKEN_ELEVATION = .{ .TokenIsElevated = 0 };
    var size: u32 = 0;
    if (win.GetTokenInformation(token.?, win.TokenElevation, &elevation, @sizeOf(win.TOKEN_ELEVATION), &size) == 0)
        return error.TokenUnavailable;
    return elevation.TokenIsElevated != 0;
}

/// Returns true if the current process runs with an elevated Windows token.
/// Fails closed when elevation state cannot be determined.
pub fn isProcessElevated() bool {
    return queryProcessElevation() catch true;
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

    return verifyExecutableHandleAndAcls(allocator, lexical, false);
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
    return verifyExecutableHandleAndAcls(allocator, lexical, true);
}

fn verifyExecutableHandleAndAcls(allocator: std.mem.Allocator, lexical: []const u8, allow_hard_links: bool) ![]u8 {
    const target_handle = try openNonReparseObject(allocator, lexical, false, allow_hard_links);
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

/// Resolves an open Win32 file or directory handle to a normalized canonical
/// lexical path (`X:\...`) via `GetFinalPathNameByHandleW`.
pub fn finalPathFromHandle(allocator: std.mem.Allocator, handle: win.HANDLE) ![]u8 {
    var buf: [4096]u16 = undefined;
    const len = win.GetFinalPathNameByHandleW(handle, &buf, buf.len, win.FILE_NAME_NORMALIZED | win.VOLUME_NAME_DOS);
    if (len == 0 or len >= buf.len) return error.FinalPathResolutionFailed;
    const utf8 = try std.unicode.utf16LeToUtf8Alloc(allocator, buf[0..len]);
    defer allocator.free(utf8);
    const stripped = try stripExtendedPrefix(utf8);
    return canonicalizeLexical(allocator, stripped);
}

fn finalPathForHandle(allocator: std.mem.Allocator, handle: win.HANDLE) ![]u8 {
    return finalPathFromHandle(allocator, handle) catch |err| switch (err) {
        error.FinalPathResolutionFailed => error.UntrustedModulePath,
        else => err,
    };
}

fn finalPathForRuntimeHandle(allocator: std.mem.Allocator, handle: win.HANDLE) ![]u8 {
    return finalPathFromHandle(allocator, handle) catch |err| switch (err) {
        error.FinalPathResolutionFailed => error.UntrustedRuntimePath,
        else => err,
    };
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

const WRITE_MASK: u32 =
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

const SecurityDescriptorSnapshot = struct {
    sd: *anyopaque,
    dacl: *win.ACL,
    ace_count: u32,

    fn query(handle: win.HANDLE) error{ SecurityQueryFailed, UntrustedOwner, NullDacl }!SecurityDescriptorSnapshot {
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
        if (status != 0 or sd == null) return error.SecurityQueryFailed;
        errdefer _ = win.LocalFree(sd.?);

        if (owner_sid == null or !isTrustedAdminOrSystemSid(owner_sid.?))
            return error.UntrustedOwner;

        // A NULL DACL grants Everyone full access.
        const acl = dacl orelse return error.NullDacl;
        var acl_info: win.ACL_SIZE_INFORMATION = std.mem.zeroes(win.ACL_SIZE_INFORMATION);
        if (win.GetAclInformation(acl, &acl_info, @sizeOf(win.ACL_SIZE_INFORMATION), win.AclSizeInformation) == 0)
            return error.SecurityQueryFailed;

        return .{
            .sd = sd.?,
            .dacl = acl,
            .ace_count = acl_info.AceCount,
        };
    }

    fn deinit(self: SecurityDescriptorSnapshot) void {
        _ = win.LocalFree(self.sd);
    }
};

fn verifyHandleAcl(handle: win.HANDLE, is_dir: bool) !void {
    const snap = SecurityDescriptorSnapshot.query(handle) catch |err| switch (err) {
        error.SecurityQueryFailed => return error.ModuleAclCheckFailed,
        error.UntrustedOwner => return error.UntrustedModuleOwner,
        error.NullDacl => return error.UntrustedModuleAcl,
    };
    defer snap.deinit();

    var i: u32 = 0;
    while (i < snap.ace_count) : (i += 1) {
        var ace_ptr: ?*anyopaque = null;
        if (win.GetAce(snap.dacl, i, &ace_ptr) == 0 or ace_ptr == null)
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
        if ((mask & WRITE_MASK) == 0) continue;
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

fn isDenyAceType(ace_type: u8) bool {
    return ace_type == win.ACCESS_DENIED_ACE_TYPE or
        ace_type == win.ACCESS_DENIED_OBJECT_ACE_TYPE or
        ace_type == win.ACCESS_DENIED_CALLBACK_ACE_TYPE or
        ace_type == win.ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE;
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

/// Resolves `%ProgramData%\Merula` in canonical lexical form.
pub fn defaultProgramDataMerulaDir(allocator: std.mem.Allocator) ![]u8 {
    const program_data = try std.process.getEnvVarOwned(allocator, "PROGRAMDATA");
    defer allocator.free(program_data);
    const clean_pd = try canonicalizeLexical(allocator, program_data);
    defer allocator.free(clean_pd);
    const sep: []const u8 = if (clean_pd[clean_pd.len - 1] == '\\') "" else "\\";
    const joined = try std.fmt.allocPrint(allocator, "{s}{s}Merula", .{ clean_pd, sep });
    defer allocator.free(joined);
    return canonicalizeLexical(allocator, joined);
}

/// Resolves `%ProgramData%\Merula\Runtime` in canonical lexical form.
pub fn defaultElevatedRuntimeHome(allocator: std.mem.Allocator) ![]u8 {
    const merula_dir = try defaultProgramDataMerulaDir(allocator);
    defer allocator.free(merula_dir);
    const joined = try std.fmt.allocPrint(allocator, "{s}\\Runtime", .{merula_dir});
    defer allocator.free(joined);
    return canonicalizeLexical(allocator, joined);
}

/// Resolves `%ProgramData%\Merula\WebRuntime` in canonical lexical form.
pub fn defaultWebRuntimeDir(allocator: std.mem.Allocator) ![]u8 {
    const merula_dir = try defaultProgramDataMerulaDir(allocator);
    defer allocator.free(merula_dir);
    const joined = try std.fmt.allocPrint(allocator, "{s}\\WebRuntime", .{merula_dir});
    defer allocator.free(joined);
    return canonicalizeLexical(allocator, joined);
}

/// Resolves `%ProgramData%\Merula\Profile` in canonical lexical form.
pub fn defaultProfileSidecarDir(allocator: std.mem.Allocator) ![]u8 {
    const merula_dir = try defaultProgramDataMerulaDir(allocator);
    defer allocator.free(merula_dir);
    const joined = try std.fmt.allocPrint(allocator, "{s}\\Profile", .{merula_dir});
    defer allocator.free(joined);
    return canonicalizeLexical(allocator, joined);
}

fn isNotReparsePointPath(allocator: std.mem.Allocator, path: []const u8) !bool {
    if (builtin.os.tag != .windows) return true;
    const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, path);
    defer allocator.free(wide);
    const attrs = win.GetFileAttributesW(wide.ptr);
    if (attrs == win.INVALID_FILE_ATTRIBUTES) {
        const err = win.GetLastError();
        if (err == win.ERROR_FILE_NOT_FOUND or err == win.ERROR_PATH_NOT_FOUND) return true;
        return false;
    }
    return (attrs & win.FILE_ATTRIBUTE_REPARSE_POINT) == 0;
}

/// Verifies that no existing path component from `canonical_path` up to the drive
/// root (or `required_root`) is a reparse point.
pub fn verifyNoReparseAncestors(allocator: std.mem.Allocator, canonical_path: []const u8) !void {
    if (builtin.os.tag != .windows) return;
    var current: []const u8 = canonical_path;
    while (true) {
        if (!(try isNotReparsePointPath(allocator, current))) return error.ReparsePointRejected;
        const parent = parentDirWindows(current) orelse break;
        if (parent.len <= 3) break;
        current = parent;
    }
}

/// Expands Windows 8.3 short filename components (e.g. `RUNNER~1`) to their
/// long names via `GetLongPathNameW` without resolving NTFS junctions or
/// symlinks, so `finalPathFromHandle` comparisons do not false-positive on
/// short paths in `%LOCALAPPDATA%` or `%TEMP%`.
fn expectedLongPath(allocator: std.mem.Allocator, lexical: []const u8) ![]u8 {
    if (builtin.os.tag != .windows) return allocator.dupe(u8, lexical);
    const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, lexical);
    defer allocator.free(wide);
    var buf: [4096]u16 = undefined;
    const len = win.GetLongPathNameW(wide.ptr, &buf, buf.len);
    if (len == 0 or len >= buf.len) return allocator.dupe(u8, lexical);
    const utf8 = try std.unicode.utf16LeToUtf8Alloc(allocator, buf[0..len]);
    defer allocator.free(utf8);
    return canonicalizeLexical(allocator, utf8);
}

fn resolveCurrentUserSid(out_sid: *[68]u8) bool {
    var token: ?win.HANDLE = null;
    if (win.OpenProcessToken(win.GetCurrentProcess(), win.TOKEN_QUERY, &token) == 0 or token == null) return false;
    defer _ = win.CloseHandle(token.?);
    var buf: [256]u8 = undefined;
    var needed: u32 = 0;
    if (win.GetTokenInformation(token.?, win.TokenUser, &buf, buf.len, &needed) == 0 or needed < @sizeOf(win.TOKEN_USER))
        return false;
    const user: *const win.TOKEN_USER = @ptrCast(@alignCast(&buf));
    const sid = user.User.Sid orelse return false;
    if (win.IsValidSid(sid) == 0) return false;
    return win.CopySid(out_sid.len, out_sid, sid) != 0;
}

fn resolveTrustedOwnerSid(out_sid: *[68]u8) bool {
    var system_sid: [68]u8 = undefined;
    var system_size: u32 = system_sid.len;
    if (win.CreateWellKnownSid(win.WinLocalSystemSid, null, &system_sid, &system_size) != 0) {
        var current_user_sid: [68]u8 = undefined;
        if (resolveCurrentUserSid(&current_user_sid) and win.EqualSid(&current_user_sid, &system_sid) != 0) {
            return win.CopySid(out_sid.len, out_sid, &system_sid) != 0;
        }
    }
    var admin_size: u32 = out_sid.len;
    return win.CreateWellKnownSid(win.WinBuiltinAdministratorsSid, null, out_sid, &admin_size) != 0;
}

const ProtectedDirAcl = struct {
    admin_sid: [68]u8 = undefined,
    system_sid: [68]u8 = undefined,
    user_sid: [68]u8 = undefined,
    owner_sid: [68]u8 = undefined,
    dacl: ?*win.ACL = null,
    sd: win.SECURITY_DESCRIPTOR = std.mem.zeroes(win.SECURITY_DESCRIPTOR),
    sa: win.SECURITY_ATTRIBUTES = std.mem.zeroes(win.SECURITY_ATTRIBUTES),

    fn init(self: *ProtectedDirAcl, allow_current_user_read: bool) bool {
        var admin_size: u32 = self.admin_sid.len;
        var system_size: u32 = self.system_sid.len;
        if (win.CreateWellKnownSid(win.WinBuiltinAdministratorsSid, null, &self.admin_sid, &admin_size) == 0) return false;
        if (win.CreateWellKnownSid(win.WinLocalSystemSid, null, &self.system_sid, &system_size) == 0) return false;
        if (!resolveTrustedOwnerSid(&self.owner_sid)) return false;

        var ea: [3]win.EXPLICIT_ACCESS_W = std.mem.zeroes([3]win.EXPLICIT_ACCESS_W);
        ea[0] = .{
            .grfAccessPermissions = win.FILE_ALL_ACCESS,
            .grfAccessMode = win.GRANT_ACCESS,
            .grfInheritance = win.SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            .Trustee = .{
                .pMultipleTrustee = null,
                .MultipleTrusteeOperation = 0,
                .TrusteeForm = win.TRUSTEE_IS_SID,
                .TrusteeType = win.TRUSTEE_IS_WELL_KNOWN_GROUP,
                .ptstrName = &self.admin_sid,
            },
        };
        ea[1] = .{
            .grfAccessPermissions = win.FILE_ALL_ACCESS,
            .grfAccessMode = win.GRANT_ACCESS,
            .grfInheritance = win.SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            .Trustee = .{
                .pMultipleTrustee = null,
                .MultipleTrusteeOperation = 0,
                .TrusteeForm = win.TRUSTEE_IS_SID,
                .TrusteeType = win.TRUSTEE_IS_WELL_KNOWN_GROUP,
                .ptstrName = &self.system_sid,
            },
        };
        var count: u32 = 2;
        if (allow_current_user_read) {
            if (!resolveCurrentUserSid(&self.user_sid)) return false;
            if (!isTrustedAdminOrSystemSid(&self.user_sid)) {
                ea[2] = .{
                    .grfAccessPermissions = win.FILE_GENERIC_READ | win.FILE_GENERIC_EXECUTE,
                    .grfAccessMode = win.GRANT_ACCESS,
                    .grfInheritance = win.SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                    .Trustee = .{
                        .pMultipleTrustee = null,
                        .MultipleTrusteeOperation = 0,
                        .TrusteeForm = win.TRUSTEE_IS_SID,
                        .TrusteeType = win.TRUSTEE_IS_USER,
                        .ptstrName = &self.user_sid,
                    },
                };
                count = 3;
            }
        }
        if (win.SetEntriesInAclW(count, &ea, null, &self.dacl) != 0 or self.dacl == null) return false;
        if (win.InitializeSecurityDescriptor(&self.sd, win.SECURITY_DESCRIPTOR_REVISION) == 0) return false;
        if (win.SetSecurityDescriptorDacl(&self.sd, 1, self.dacl, 0) == 0) return false;
        if (win.SetSecurityDescriptorControl(&self.sd, win.SE_DACL_PROTECTED, win.SE_DACL_PROTECTED) == 0) return false;
        if (win.SetSecurityDescriptorOwner(&self.sd, &self.owner_sid, 0) == 0) return false;
        self.sa = .{
            .nLength = @sizeOf(win.SECURITY_ATTRIBUTES),
            .lpSecurityDescriptor = &self.sd,
            .bInheritHandle = 0,
        };
        return true;
    }

    fn deinit(self: *ProtectedDirAcl) void {
        if (self.dacl) |acl| {
            _ = win.LocalFree(acl);
            self.dacl = null;
        }
    }
};

const DirectoryOpenError = error{
    OpenFailed,
    InfoQueryFailed,
    ReparsePoint,
    NotDirectory,
};

fn openNonReparseDirectoryHandleWide(wide_ptr: [*:0]const u16, desired_access: u32) DirectoryOpenError!win.HANDLE {
    const handle = win.CreateFileW(
        wide_ptr,
        desired_access,
        win.FILE_SHARE_READ | win.FILE_SHARE_WRITE | win.FILE_SHARE_DELETE,
        null,
        win.OPEN_EXISTING,
        win.FILE_FLAG_BACKUP_SEMANTICS | win.FILE_FLAG_OPEN_REPARSE_POINT,
        null,
    );
    if (handle == win.INVALID_HANDLE_VALUE) return error.OpenFailed;
    errdefer _ = win.CloseHandle(handle);

    var info: win.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(win.BY_HANDLE_FILE_INFORMATION);
    if (win.GetFileInformationByHandle(handle, &info) == 0) return error.InfoQueryFailed;
    if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) return error.ReparsePoint;
    if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_DIRECTORY) == 0) return error.NotDirectory;
    return handle;
}

fn openNonReparseDirectoryHandle(
    allocator: std.mem.Allocator,
    lexical_path: []const u8,
    desired_access: u32,
) (std.mem.Allocator.Error || error{InvalidUtf8} || DirectoryOpenError)!win.HANDLE {
    const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, lexical_path);
    defer allocator.free(wide);
    return openNonReparseDirectoryHandleWide(wide.ptr, desired_access);
}

fn ensureWithinRequiredRootLexical(
    allocator: std.mem.Allocator,
    canonical_path: []const u8,
    required_root: ?[]const u8,
) !void {
    const root = required_root orelse return;
    const clean_root = try canonicalizeLexical(allocator, root);
    defer allocator.free(clean_root);
    if (!isWithinRootLexical(clean_root, canonical_path)) return error.UntrustedRuntimePath;
}

fn verifyRuntimeHandleFinalPath(
    allocator: std.mem.Allocator,
    handle: win.HANDLE,
    lexical_path: []const u8,
    required_root: ?[]const u8,
) !void {
    const final_path = try finalPathForRuntimeHandle(allocator, handle);
    defer allocator.free(final_path);
    const expected_long = try expectedLongPath(allocator, lexical_path);
    defer allocator.free(expected_long);
    if (!std.ascii.eqlIgnoreCase(final_path, expected_long)) return error.ReparsePointRejected;
    if (required_root) |root| {
        const clean_root = try canonicalizeLexical(allocator, root);
        defer allocator.free(clean_root);
        const expected_root = try expectedLongPath(allocator, clean_root);
        defer allocator.free(expected_root);
        if (!isWithinRootLexical(expected_root, final_path)) return error.UntrustedRuntimePath;
    }
}

fn verifyProtectedDirectory(allocator: std.mem.Allocator, dir_path: []const u8, allow_current_user_read: bool) ![]u8 {
    const lexical = try canonicalizeLexical(allocator, dir_path);
    errdefer allocator.free(lexical);
    if (builtin.os.tag != .windows) return lexical;

    try verifyNoReparseAncestors(allocator, lexical);

    const handle = openNonReparseDirectoryHandle(
        allocator,
        lexical,
        win.READ_CONTROL | win.FILE_READ_ATTRIBUTES,
    ) catch |err| switch (err) {
        error.OpenFailed, error.InfoQueryFailed, error.NotDirectory => return error.UntrustedRuntimeDirectory,
        error.ReparsePoint => return error.ReparsePointRejected,
        else => |e| return e,
    };
    defer _ = win.CloseHandle(handle);

    try verifyRuntimeHandleFinalPath(allocator, handle, lexical, null);

    const snap = SecurityDescriptorSnapshot.query(handle) catch |err| switch (err) {
        error.SecurityQueryFailed, error.NullDacl => return error.UntrustedRuntimeAcl,
        error.UntrustedOwner => return error.UntrustedRuntimeOwner,
    };
    defer snap.deinit();

    var control: u16 = 0;
    var rev: u32 = 0;
    if (win.GetSecurityDescriptorControl(snap.sd, &control, &rev) == 0) return error.UntrustedRuntimeAcl;
    if ((control & win.SE_DACL_PROTECTED) == 0) return error.UntrustedRuntimeAcl;

    var current_user_sid: [68]u8 = undefined;
    const have_user_sid = if (allow_current_user_read) resolveCurrentUserSid(&current_user_sid) else false;
    var has_admin_allow = false;

    var i: u32 = 0;
    while (i < snap.ace_count) : (i += 1) {
        var ace_ptr: ?*anyopaque = null;
        if (win.GetAce(snap.dacl, i, &ace_ptr) == 0 or ace_ptr == null) return error.UntrustedRuntimeAcl;
        const header: *const win.ACE_HEADER = @ptrCast(@alignCast(ace_ptr.?));
        if (isDenyAceType(header.AceType)) continue;
        if (header.AceType != win.ACCESS_ALLOWED_ACE_TYPE) return error.UntrustedRuntimeAcl;
        const allowed: *const win.ACCESS_ALLOWED_ACE = @ptrCast(@alignCast(ace_ptr.?));
        const sid_ptr: *anyopaque = @ptrCast(@constCast(&allowed.SidStart));
        if (isTrustedAdminOrSystemSid(sid_ptr)) {
            has_admin_allow = true;
            continue;
        }
        if (!allow_current_user_read) {
            // Strict Admin/SYSTEM-only directory: reject ANY non-admin allow ACE (including read).
            return error.UntrustedRuntimeAcl;
        }
        // Admin-write, current-user-read directory: reject any write ACE and any other user/group SID (including BUILTIN\Users).
        if ((allowed.Mask & WRITE_MASK) != 0) return error.UntrustedRuntimeAcl;
        if (!have_user_sid or win.EqualSid(sid_ptr, &current_user_sid) == 0) return error.UntrustedRuntimeAcl;
    }
    if (!has_admin_allow) return error.UntrustedRuntimeAcl;

    return lexical;
}

fn createOrVerifyProtectedDirectory(allocator: std.mem.Allocator, dir_path: []const u8, allow_current_user_read: bool) ![]u8 {
    const lexical = try canonicalizeLexical(allocator, dir_path);
    errdefer allocator.free(lexical);
    if (builtin.os.tag != .windows) {
        try std.fs.cwd().makePath(lexical);
        return lexical;
    }

    try verifyNoReparseAncestors(allocator, lexical);

    var sec = ProtectedDirAcl{};
    if (!sec.init(allow_current_user_read)) return error.UntrustedRuntimeAcl;
    defer sec.deinit();

    const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, lexical);
    defer allocator.free(wide);
    const created = win.CreateDirectoryW(wide.ptr, &sec.sa) != 0;
    if (!created and win.GetLastError() != win.ERROR_ALREADY_EXISTS) {
        return error.UntrustedRuntimeDirectory;
    }

    if (created) {
        const handle = openNonReparseDirectoryHandleWide(
            wide.ptr,
            win.WRITE_DAC | win.WRITE_OWNER | win.READ_CONTROL | win.FILE_READ_ATTRIBUTES,
        ) catch |err| switch (err) {
            error.OpenFailed => return error.UntrustedRuntimeDirectory,
            error.InfoQueryFailed, error.ReparsePoint, error.NotDirectory => return error.ReparsePointRejected,
        };
        defer _ = win.CloseHandle(handle);
        const set_status = win.SetSecurityInfo(
            handle,
            win.SE_FILE_OBJECT,
            win.OWNER_SECURITY_INFORMATION | win.DACL_SECURITY_INFORMATION | win.PROTECTED_DACL_SECURITY_INFORMATION,
            &sec.owner_sid,
            null,
            sec.dacl,
            null,
        );
        if (set_status != 0) return error.UntrustedRuntimeAcl;
    }

    const verified = try verifyProtectedDirectory(allocator, lexical, allow_current_user_read);
    allocator.free(lexical);
    return verified;
}

fn shouldVerifyProtectedParent(allocator: std.mem.Allocator, parent: []const u8) !bool {
    if (builtin.os.tag != .windows) return false;
    const parent_wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, parent);
    defer allocator.free(parent_wide);
    if (win.GetFileAttributesW(parent_wide.ptr) == win.INVALID_FILE_ATTRIBUTES) return true;
    const base_name = std.fs.path.basename(parent);
    if (std.ascii.eqlIgnoreCase(base_name, "Merula")) return true;
    if (defaultProgramDataMerulaDir(allocator)) |pd_merula| {
        defer allocator.free(pd_merula);
        if (std.ascii.eqlIgnoreCase(parent, pd_merula)) return true;
    } else |_| {}
    return false;
}

/// Verifies that an existing directory is owned by Administrators/SYSTEM, has
/// `SE_DACL_PROTECTED`, contains no reparse points, and grants access ONLY to
/// Administrators/SYSTEM.
pub fn verifyAdminOnlyDirectory(allocator: std.mem.Allocator, dir_path: []const u8) ![]u8 {
    return verifyProtectedDirectory(allocator, dir_path, false);
}

fn ensureProtectedDirectory(allocator: std.mem.Allocator, dir_path: []const u8, allow_current_user_read: bool) ![]u8 {
    const lexical = try canonicalizeLexical(allocator, dir_path);
    defer allocator.free(lexical);
    if (parentDirWindows(lexical)) |parent| {
        if (parent.len > 3 and try shouldVerifyProtectedParent(allocator, parent)) {
            const parent_verified = try createOrVerifyProtectedDirectory(allocator, parent, true);
            allocator.free(parent_verified);
        }
    }
    return createOrVerifyProtectedDirectory(allocator, lexical, allow_current_user_read);
}

/// Provisions (if absent) and verifies an Administrator/SYSTEM-only directory.
/// When creating or verifying under `...\Merula\Runtime`, also verifies the
/// `Merula` parent directory (even if it already exists) with Admin-write /
/// current-user-read protected ACLs so a pre-created user-writable parent
/// fails closed.
pub fn ensureAdminOnlyDirectory(allocator: std.mem.Allocator, dir_path: []const u8) ![]u8 {
    return ensureProtectedDirectory(allocator, dir_path, false);
}

/// Provisions (if absent) and verifies an Admin-write, current-user-read-only
/// directory (`%ProgramData%\Merula\WebRuntime`) for publishing least-privilege
/// web tokens without exposing them to other local users.
pub fn ensureAdminWriteUserReadDirectory(allocator: std.mem.Allocator, dir_path: []const u8) ![]u8 {
    return ensureProtectedDirectory(allocator, dir_path, true);
}

/// Resolves the elevated runtime home directory.
/// - If `requested_home` is supplied:
///   - When it lexically matches `%ProgramData%\Merula\Runtime`, provisions and
///     verifies it (and its `sessions` subdirectory) as Admin-only.
///   - Otherwise requires it to already pass `verifyAdminOnlyDirectory`
///     (Administrator-owned, protected SYSTEM/Administrators-only DACL, no
///     reparse points) and fails closed if verification fails — never silently
///     redirecting an invalid `--home` override to production `%ProgramData%`.
/// - When `requested_home` is null, provisions and verifies
///   `%ProgramData%\Merula\Runtime` and `%ProgramData%\Merula\Runtime\sessions`.
pub fn resolveElevatedRuntimeHome(allocator: std.mem.Allocator, requested_home: ?[]const u8) ![]u8 {
    const default_home = try defaultElevatedRuntimeHome(allocator);
    defer allocator.free(default_home);
    const verified = if (requested_home) |candidate| blk: {
        const clean_candidate = try canonicalizeLexical(allocator, candidate);
        defer allocator.free(clean_candidate);
        if (std.ascii.eqlIgnoreCase(clean_candidate, default_home)) {
            break :blk try ensureAdminOnlyDirectory(allocator, default_home);
        }
        break :blk try verifyAdminOnlyDirectory(allocator, clean_candidate);
    } else try ensureAdminOnlyDirectory(allocator, default_home);
    errdefer allocator.free(verified);
    const sessions = try std.fmt.allocPrint(allocator, "{s}\\sessions", .{verified});
    defer allocator.free(sessions);
    const verified_sessions = try ensureAdminOnlyDirectory(allocator, sessions);
    allocator.free(verified_sessions);
    return verified;
}

/// Ensures `dir_path` exists without traversing or creating through any reparse point,
/// verifying confinement inside `required_root` when provided.
pub fn ensureDirNoReparse(allocator: std.mem.Allocator, dir_path: []const u8, required_root: ?[]const u8) ![]u8 {
    if (builtin.os.tag != .windows) {
        if (isPosixAbsolute(dir_path)) {
            if (required_root) |root| {
                const pin = try pinConfinedDirectoryNoReparse(allocator, root, dir_path);
                std.posix.close(pin.handle);
                return pin.canonical_path;
            }
            const lexical = try canonicalizePosixLexical(allocator, dir_path);
            defer allocator.free(lexical);
            const open_flags: std.posix.O = .{
                .ACCMODE = .RDONLY,
                .DIRECTORY = true,
                .NOFOLLOW = true,
                .CLOEXEC = true,
            };
            var current_fd = std.posix.open("/", open_flags, 0) catch return error.UntrustedRuntimePath;
            defer std.posix.close(current_fd);
            var seg_iter = std.mem.tokenizeScalar(u8, lexical[1..], '/');
            while (seg_iter.next()) |seg| {
                const next_fd = std.posix.openat(current_fd, seg, open_flags, 0) catch |err| switch (err) {
                    error.FileNotFound => blk: {
                        std.posix.mkdirat(current_fd, seg, 0o755) catch |mk_err| switch (mk_err) {
                            error.PathAlreadyExists => {},
                            else => return error.RuntimeDirectoryCreateFailed,
                        };
                        break :blk std.posix.openat(current_fd, seg, open_flags, 0) catch |open_err| switch (open_err) {
                            error.SymLinkLoop => return error.ReparsePointRejected,
                            error.NotDir => return error.NotDir,
                            else => return error.UntrustedRuntimePath,
                        };
                    },
                    error.SymLinkLoop => return error.ReparsePointRejected,
                    error.NotDir => return error.NotDir,
                    else => return error.UntrustedRuntimePath,
                };
                std.posix.close(current_fd);
                current_fd = next_fd;
            }
            return std.fs.cwd().realpathAlloc(allocator, lexical) catch return error.UntrustedRuntimePath;
        }
        const lexical = try canonicalizeLexical(allocator, dir_path);
        defer allocator.free(lexical);
        try ensureWithinRequiredRootLexical(allocator, lexical, required_root);
        return error.UnsupportedPlatform;
    }

    const lexical = try canonicalizeLexical(allocator, dir_path);
    errdefer allocator.free(lexical);
    try ensureWithinRequiredRootLexical(allocator, lexical, required_root);

    try verifyNoReparseAncestors(allocator, lexical);

    // Create missing leaf segments one by one so every component is checked.
    var pos: usize = 3; // after "X:\"
    while (pos <= lexical.len) {
        const next_sep = std.mem.indexOfScalarPos(u8, lexical, pos, '\\') orelse lexical.len;
        const prefix = lexical[0..next_sep];
        const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, prefix);
        defer allocator.free(wide);
        const attrs = win.GetFileAttributesW(wide.ptr);
        if (attrs == win.INVALID_FILE_ATTRIBUTES) {
            if (win.CreateDirectoryW(wide.ptr, null) == 0 and win.GetLastError() != win.ERROR_ALREADY_EXISTS) {
                return error.RuntimeDirectoryCreateFailed;
            }
        } else if ((attrs & win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
            return error.ReparsePointRejected;
        } else if ((attrs & win.FILE_ATTRIBUTE_DIRECTORY) == 0) {
            return error.NotDir;
        }
        if (next_sep == lexical.len) break;
        pos = next_sep + 1;
    }

    const handle = openNonReparseDirectoryHandle(
        allocator,
        lexical,
        win.FILE_READ_ATTRIBUTES,
    ) catch |err| switch (err) {
        error.OpenFailed, error.InfoQueryFailed => return error.UntrustedRuntimePath,
        error.ReparsePoint => return error.ReparsePointRejected,
        error.NotDirectory => return error.NotDir,
        else => |e| return e,
    };
    defer _ = win.CloseHandle(handle);

    try verifyRuntimeHandleFinalPath(allocator, handle, lexical, required_root);
    return lexical;
}

/// Rejects `path` if it exists and is a reparse point, or if any ancestor is a reparse point.
pub fn rejectExistingReparsePoint(allocator: std.mem.Allocator, path: []const u8, required_root: ?[]const u8) !void {
    const lexical = try canonicalizeLexical(allocator, path);
    defer allocator.free(lexical);
    try ensureWithinRequiredRootLexical(allocator, lexical, required_root);
    if (builtin.os.tag != .windows) return;
    try verifyNoReparseAncestors(allocator, lexical);

    const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, lexical);
    defer allocator.free(wide);
    const attrs = win.GetFileAttributesW(wide.ptr);
    if (attrs == win.INVALID_FILE_ATTRIBUTES) {
        const err = win.GetLastError();
        if (err == win.ERROR_FILE_NOT_FOUND or err == win.ERROR_PATH_NOT_FOUND) return;
        return error.UntrustedRuntimePath;
    }
    if ((attrs & win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) return error.ReparsePointRejected;
}

/// Opens a regular file using `FILE_FLAG_OPEN_REPARSE_POINT`, rejects
/// `FILE_ATTRIBUTE_REPARSE_POINT` and directories via `GetFileInformationByHandle`,
/// and verifies `GetFinalPathNameByHandleW` matches the canonical lexical path
/// and stays inside `required_root` (if non-null).
pub fn openFileNoReparse(
    allocator: std.mem.Allocator,
    path: []const u8,
    desired_access: u32,
    share_mode: u32,
    security_attrs: ?*anyopaque,
    creation_disposition: u32,
    extra_flags: u32,
    required_root: ?[]const u8,
) !win.HANDLE {
    const lexical = try canonicalizeLexical(allocator, path);
    defer allocator.free(lexical);
    try ensureWithinRequiredRootLexical(allocator, lexical, required_root);
    if (builtin.os.tag != .windows) return error.UnsupportedPlatform;

    try verifyNoReparseAncestors(allocator, lexical);

    const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, lexical);
    defer allocator.free(wide);
    const handle = win.CreateFileW(
        wide.ptr,
        desired_access | win.FILE_READ_ATTRIBUTES,
        share_mode,
        security_attrs,
        creation_disposition,
        extra_flags | win.FILE_FLAG_OPEN_REPARSE_POINT,
        null,
    );
    if (handle == win.INVALID_HANDLE_VALUE) {
        const err = win.GetLastError();
        if (err == win.ERROR_FILE_NOT_FOUND or err == win.ERROR_PATH_NOT_FOUND) return error.FileNotFound;
        return error.OpenFileFailed;
    }
    errdefer _ = win.CloseHandle(handle);

    var info: win.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(win.BY_HANDLE_FILE_INFORMATION);
    if (win.GetFileInformationByHandle(handle, &info) == 0) return error.UntrustedRuntimePath;
    if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) return error.ReparsePointRejected;
    if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_DIRECTORY) != 0) return error.IsDir;

    try verifyRuntimeHandleFinalPath(allocator, handle, lexical, required_root);

    return handle;
}

fn resolveNonReparseDirectoryFinalPath(allocator: std.mem.Allocator, lexical_dir: []const u8) ![]u8 {
    const handle = openNonReparseDirectoryHandle(
        allocator,
        lexical_dir,
        win.FILE_READ_ATTRIBUTES,
    ) catch |err| switch (err) {
        error.OpenFailed, error.InfoQueryFailed => return error.UntrustedRuntimePath,
        error.ReparsePoint => return error.ReparsePointRejected,
        error.NotDirectory => return error.NotDir,
        else => |e| return e,
    };
    defer _ = win.CloseHandle(handle);
    return finalPathFromHandle(allocator, handle);
}

/// Resolves `candidate` to its canonical final path while verifying that it is
/// a regular file strictly confined inside `root_dir` with no reparse points on
/// `root_dir`, any intermediate directory inside `root_dir`, or `candidate`.
/// Opens directories with `FILE_READ_ATTRIBUTES` and files with `GENERIC_READ`
/// so unprivileged user tokens succeed without requiring `READ_CONTROL` or
/// rejecting hard links.
pub fn resolveConfinedFileNoReparse(allocator: std.mem.Allocator, root_dir: []const u8, candidate: []const u8) ![]u8 {
    if (builtin.os.tag != .windows) {
        if (isPosixAbsolute(root_dir) and isPosixAbsolute(candidate)) {
            return resolveConfinedFilePosix(allocator, root_dir, candidate);
        }
        const lex_root = try canonicalizeLexical(allocator, root_dir);
        defer allocator.free(lex_root);
        const lex_cand = try canonicalizeLexical(allocator, candidate);
        defer allocator.free(lex_cand);
        if (!isWithinRootLexical(lex_root, lex_cand) or lex_cand.len == lex_root.len) {
            return error.UntrustedRuntimePath;
        }
        return error.UnsupportedPlatform;
    }

    const lex_root = try canonicalizeLexical(allocator, root_dir);
    defer allocator.free(lex_root);
    const lex_cand = try canonicalizeLexical(allocator, candidate);
    defer allocator.free(lex_cand);
    if (!isWithinRootLexical(lex_root, lex_cand) or lex_cand.len == lex_root.len) {
        return error.UntrustedRuntimePath;
    }

    const real_root = try resolveNonReparseDirectoryFinalPath(allocator, lex_root);
    defer allocator.free(real_root);

    // Reject symlinks/junctions on every intermediate directory inside root_dir.
    var cursor: []const u8 = lex_cand;
    while (parentDirWindows(cursor)) |parent| {
        if (std.ascii.eqlIgnoreCase(parent, lex_root)) break;
        if (!isWithinRootLexical(lex_root, parent)) return error.UntrustedRuntimePath;
        const parent_real = try resolveNonReparseDirectoryFinalPath(allocator, parent);
        defer allocator.free(parent_real);
        if (!isWithinRootLexical(real_root, parent_real) or parent_real.len == real_root.len) {
            return error.UntrustedRuntimePath;
        }
        cursor = parent;
    }

    const file_handle = try openFileNoReparse(
        allocator,
        lex_cand,
        win.GENERIC_READ,
        win.FILE_SHARE_READ | win.FILE_SHARE_WRITE | win.FILE_SHARE_DELETE,
        null,
        win.OPEN_EXISTING,
        win.FILE_ATTRIBUTE_NORMAL | win.FILE_FLAG_BACKUP_SEMANTICS,
        lex_root,
    );
    defer _ = win.CloseHandle(file_handle);

    const real_cand = try finalPathFromHandle(allocator, file_handle);
    errdefer allocator.free(real_cand);
    if (!isWithinRootLexical(real_root, real_cand) or real_cand.len == real_root.len) {
        return error.UntrustedRuntimePath;
    }
    return real_cand;
}

/// Returns true iff `path` is a POSIX absolute path (`/...`) and not a UNC-like `//...` prefix.
pub fn isPosixAbsolute(path: []const u8) bool {
    return path.len > 0 and path[0] == '/' and !(path.len >= 2 and path[1] == '/');
}

fn validateSafePosixPath(path: []const u8) !void {
    if (path.len == 0 or path.len > 1024 or std.mem.indexOfScalar(u8, path, 0) != null)
        return error.InvalidDesktopPlaybackPath;
    if (!isPosixAbsolute(path))
        return error.InvalidDesktopPlaybackPath;
    var it = std.mem.tokenizeScalar(u8, path[1..], '/');
    while (it.next()) |segment| {
        if (std.mem.eql(u8, segment, ".") or std.mem.eql(u8, segment, ".."))
            return error.InvalidDesktopPlaybackPath;
    }
}

fn canonicalizePosixLexical(allocator: std.mem.Allocator, path: []const u8) ![]u8 {
    try validateSafePosixPath(path);
    var out = std.ArrayList(u8).init(allocator);
    errdefer out.deinit();
    try out.append('/');
    var it = std.mem.tokenizeScalar(u8, path[1..], '/');
    var first = true;
    while (it.next()) |segment| {
        if (!first) try out.append('/');
        first = false;
        try out.appendSlice(segment);
    }
    return out.toOwnedSlice();
}

/// Strictly case-sensitive POSIX prefix containment check with `/` boundary.
fn isWithinRootPosixLexical(canonical_root: []const u8, canonical_candidate: []const u8) bool {
    if (canonical_candidate.len < canonical_root.len) return false;
    if (!std.mem.eql(u8, canonical_candidate[0..canonical_root.len], canonical_root)) return false;
    if (canonical_candidate.len == canonical_root.len) return true;
    if (canonical_root[canonical_root.len - 1] == '/') return true;
    return canonical_candidate[canonical_root.len] == '/';
}

fn verifyNoSymlinkAncestorsPosix(canonical_path: []const u8) !void {
    var cursor: []const u8 = canonical_path;
    while (cursor.len > 1) {
        const st = std.posix.fstatat(std.posix.AT.FDCWD, cursor, std.posix.AT.SYMLINK_NOFOLLOW) catch {
            return error.UntrustedRuntimePath;
        };
        if (std.posix.S.ISLNK(st.mode)) return error.ReparsePointRejected;
        if (!std.posix.S.ISDIR(st.mode)) return error.NotDir;
        cursor = std.fs.path.dirname(cursor) orelse break;
    }
}

fn classifyOpenDirNoFollowError(dir_fd: std.posix.fd_t, seg: []const u8, err: anyerror) error{ ReparsePointRejected, NotDir, UntrustedRuntimePath } {
    return switch (err) {
        error.SymLinkLoop => error.ReparsePointRejected,
        error.NotDir => blk: {
            if (std.posix.fstatat(dir_fd, seg, std.posix.AT.SYMLINK_NOFOLLOW)) |st| {
                if (std.posix.S.ISLNK(st.mode)) break :blk error.ReparsePointRejected;
            } else |_| {}
            break :blk error.NotDir;
        },
        else => error.UntrustedRuntimePath,
    };
}

fn resolveConfinedFilePosix(allocator: std.mem.Allocator, root_dir: []const u8, candidate: []const u8) ![]u8 {
    const lex_root = try canonicalizePosixLexical(allocator, root_dir);
    defer allocator.free(lex_root);
    const lex_cand = try canonicalizePosixLexical(allocator, candidate);
    defer allocator.free(lex_cand);
    if (lex_cand.len <= 1 or !isWithinRootPosixLexical(lex_root, lex_cand) or lex_cand.len == lex_root.len) {
        return error.UntrustedRuntimePath;
    }

    try verifyNoSymlinkAncestorsPosix(lex_root);
    const real_root = std.fs.cwd().realpathAlloc(allocator, lex_root) catch return error.UntrustedRuntimePath;
    defer allocator.free(real_root);

    const dir_flags: std.posix.O = .{
        .ACCMODE = .RDONLY,
        .DIRECTORY = true,
        .NOFOLLOW = true,
        .CLOEXEC = true,
    };
    var current_fd = std.posix.open(real_root, dir_flags, 0) catch return error.UntrustedRuntimePath;
    defer std.posix.close(current_fd);

    const tail = if (lex_root[lex_root.len - 1] == '/')
        lex_cand[lex_root.len..]
    else
        lex_cand[lex_root.len + 1 ..];

    const last_slash = std.mem.lastIndexOfScalar(u8, tail, '/');
    const dir_tail = if (last_slash) |idx| tail[0..idx] else "";
    const leaf_name = if (last_slash) |idx| tail[idx + 1 ..] else tail;
    if (leaf_name.len == 0 or std.mem.eql(u8, leaf_name, ".") or std.mem.eql(u8, leaf_name, "..")) {
        return error.InvalidDesktopPlaybackPath;
    }

    var seg_iter = std.mem.tokenizeScalar(u8, dir_tail, '/');
    while (seg_iter.next()) |seg| {
        const next_fd = std.posix.openat(current_fd, seg, dir_flags, 0) catch |err| {
            return classifyOpenDirNoFollowError(current_fd, seg, err);
        };
        std.posix.close(current_fd);
        current_fd = next_fd;
    }

    const file_flags: std.posix.O = .{
        .ACCMODE = .RDONLY,
        .NOFOLLOW = true,
        .CLOEXEC = true,
    };
    const file_fd = std.posix.openat(current_fd, leaf_name, file_flags, 0) catch |err| switch (err) {
        error.SymLinkLoop => return error.ReparsePointRejected,
        error.IsDir => return error.UntrustedRuntimePath,
        else => return error.UntrustedRuntimePath,
    };
    defer std.posix.close(file_fd);

    const file_st = std.posix.fstat(file_fd) catch return error.UntrustedRuntimePath;
    if (!std.posix.S.ISREG(file_st.mode)) return error.UntrustedRuntimePath;

    const real_file = std.fs.cwd().realpathAlloc(allocator, lex_cand) catch return error.UntrustedRuntimePath;
    errdefer allocator.free(real_file);
    if (real_file.len <= 1 or !isWithinRootPosixLexical(real_root, real_file) or real_file.len == real_root.len) {
        return error.UntrustedRuntimePath;
    }

    const live_st = std.posix.fstatat(std.posix.AT.FDCWD, real_file, std.posix.AT.SYMLINK_NOFOLLOW) catch {
        return error.UntrustedRuntimePath;
    };
    if (std.posix.S.ISLNK(live_st.mode)) return error.ReparsePointRejected;
    if (!std.posix.S.ISREG(live_st.mode)) return error.UntrustedRuntimePath;
    if (live_st.dev != file_st.dev or live_st.ino != file_st.ino) return error.UntrustedRuntimePath;

    return real_file;
}

fn resolvePosixPathForAtomicWrite(allocator: std.mem.Allocator, raw_path: []const u8) ![]u8 {
    if (isPosixAbsolute(raw_path)) {
        return canonicalizePosixLexical(allocator, raw_path);
    }
    if (raw_path.len == 0 or raw_path[0] == '/' or raw_path[0] == '\\' or std.mem.indexOfScalar(u8, raw_path, 0) != null) {
        return error.InvalidDesktopPlaybackPath;
    }
    var seg_iter = std.mem.tokenizeScalar(u8, raw_path, '/');
    while (seg_iter.next()) |seg| {
        if (std.mem.eql(u8, seg, ".") or std.mem.eql(u8, seg, "..")) {
            return error.InvalidDesktopPlaybackPath;
        }
    }
    const cwd_path = std.fs.cwd().realpathAlloc(allocator, ".") catch return error.UntrustedRuntimePath;
    defer allocator.free(cwd_path);
    const joined = if (cwd_path.len > 0 and cwd_path[cwd_path.len - 1] == '/')
        try std.fmt.allocPrint(allocator, "{s}{s}", .{ cwd_path, raw_path })
    else
        try std.fmt.allocPrint(allocator, "{s}/{s}", .{ cwd_path, raw_path });
    defer allocator.free(joined);
    return canonicalizePosixLexical(allocator, joined);
}

fn openNoSymlinkDirPosix(dir_path: []const u8, create_missing: bool) !std.posix.fd_t {
    const open_flags: std.posix.O = .{
        .ACCMODE = .RDONLY,
        .DIRECTORY = true,
        .NOFOLLOW = true,
        .CLOEXEC = true,
    };
    var current_fd = std.posix.open("/", open_flags, 0) catch return error.UntrustedRuntimePath;
    errdefer std.posix.close(current_fd);

    var seg_iter = std.mem.tokenizeScalar(u8, dir_path[1..], '/');
    while (seg_iter.next()) |seg| {
        const next_fd = std.posix.openat(current_fd, seg, open_flags, 0) catch |err| switch (err) {
            error.FileNotFound => if (create_missing) blk: {
                std.posix.mkdirat(current_fd, seg, 0o755) catch |mk_err| switch (mk_err) {
                    error.PathAlreadyExists => {},
                    else => return error.RuntimeDirectoryCreateFailed,
                };
                break :blk std.posix.openat(current_fd, seg, open_flags, 0) catch |open_err| {
                    return classifyOpenDirNoFollowError(current_fd, seg, open_err);
                };
            } else return error.UntrustedRuntimePath,
            else => return classifyOpenDirNoFollowError(current_fd, seg, err),
        };
        std.posix.close(current_fd);
        current_fd = next_fd;
    }
    return current_fd;
}

/// Atomically writes `bytes` to `path` on POSIX while confining all directory
/// creation, temporary file creation, and atomic replacement inside a pinned
/// non-symlink directory handle (`openat` + `renameat`). When `verified_root`
/// is non-null, enforces strict case-sensitive containment inside `verified_root`.
pub fn writeAtomicFileConfinedPosix(
    allocator: std.mem.Allocator,
    verified_root: ?[]const u8,
    path: []const u8,
    bytes: []const u8,
    comptime durable: bool,
) !void {
    if (builtin.os.tag == .windows) return error.UnsupportedPlatform;

    const abs_path = try resolvePosixPathForAtomicWrite(allocator, path);
    defer allocator.free(abs_path);

    const abs_root: ?[]u8 = if (verified_root) |root|
        try resolvePosixPathForAtomicWrite(allocator, root)
    else
        null;
    defer if (abs_root) |root| allocator.free(root);

    if (abs_root) |root| {
        if (abs_path.len <= 1 or !isWithinRootPosixLexical(root, abs_path) or abs_path.len == root.len) {
            return error.UntrustedRuntimePath;
        }
    }

    const parent = std.fs.path.dirname(abs_path) orelse return error.UntrustedRuntimePath;
    const basename = std.fs.path.basename(abs_path);
    if (basename.len == 0 or std.mem.eql(u8, basename, ".") or std.mem.eql(u8, basename, "..") or
        std.mem.indexOfScalar(u8, basename, '/') != null or std.mem.indexOfScalar(u8, basename, 0) != null)
    {
        return error.InvalidDesktopPlaybackPath;
    }

    var pin: ?ConfinedDirPin = null;
    defer if (pin) |*p| p.deinit();
    var raw_parent_fd: ?std.posix.fd_t = null;
    defer if (raw_parent_fd) |fd| std.posix.close(fd);

    const parent_fd: std.posix.fd_t = if (abs_root) |root| blk: {
        if (std.mem.eql(u8, parent, root)) {
            try verifyNoSymlinkAncestorsPosix(root);
            const fd = try openNoSymlinkDirPosix(root, false);
            raw_parent_fd = fd;
            break :blk fd;
        }
        pin = try pinConfinedDirectoryNoReparse(allocator, root, parent);
        break :blk pin.?.handle;
    } else blk: {
        const fd = try openNoSymlinkDirPosix(parent, true);
        raw_parent_fd = fd;
        break :blk fd;
    };

    if (std.posix.fstatat(parent_fd, basename, std.posix.AT.SYMLINK_NOFOLLOW)) |st| {
        if (std.posix.S.ISLNK(st.mode)) return error.ReparsePointRejected;
        if (std.posix.S.ISDIR(st.mode)) return error.IsDir;
    } else |err| switch (err) {
        error.FileNotFound => {},
        else => return error.UntrustedRuntimePath,
    }

    var nonce: [8]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    const tmp_name = try std.fmt.allocPrint(allocator, ".{s}.{s}.tmp", .{ basename, std.fmt.fmtSliceHexLower(&nonce) });
    defer allocator.free(tmp_name);

    const tmp_fd = std.posix.openat(parent_fd, tmp_name, .{
        .ACCMODE = .WRONLY,
        .CREAT = true,
        .EXCL = true,
        .NOFOLLOW = true,
        .CLOEXEC = true,
    }, 0o600) catch return error.WriteFailed;
    var tmp_open = true;
    errdefer if (tmp_open) std.posix.close(tmp_fd);
    errdefer std.posix.unlinkat(parent_fd, tmp_name, 0) catch {};

    var written: usize = 0;
    while (written < bytes.len) {
        const n = std.posix.write(tmp_fd, bytes[written..]) catch return error.WriteFailed;
        if (n == 0) return error.WriteFailed;
        written += n;
    }
    if (durable) {
        std.posix.fsync(tmp_fd) catch return error.SyncFailed;
    }
    std.posix.close(tmp_fd);
    tmp_open = false;

    if (std.posix.fstatat(parent_fd, basename, std.posix.AT.SYMLINK_NOFOLLOW)) |st| {
        if (std.posix.S.ISLNK(st.mode)) return error.ReparsePointRejected;
        if (std.posix.S.ISDIR(st.mode)) return error.IsDir;
    } else |err| switch (err) {
        error.FileNotFound => {},
        else => return error.UntrustedRuntimePath,
    }
    if (pin) |*p| {
        try p.verifyStillConfined(allocator, abs_root.?);
    }

    std.posix.renameat(parent_fd, tmp_name, parent_fd, basename) catch return error.AtomicReplaceFailed;
    if (durable) {
        std.posix.fsync(parent_fd) catch {};
    }
}

fn resolveConfinedDirectoryPosix(allocator: std.mem.Allocator, root_dir: []const u8, candidate: []const u8) ![]u8 {
    const lex_root = try canonicalizePosixLexical(allocator, root_dir);
    defer allocator.free(lex_root);
    const lex_cand = try canonicalizePosixLexical(allocator, candidate);
    defer allocator.free(lex_cand);
    if (lex_cand.len <= 1 or !isWithinRootPosixLexical(lex_root, lex_cand) or lex_cand.len == lex_root.len) {
        return error.UntrustedRuntimePath;
    }

    try verifyNoSymlinkAncestorsPosix(lex_root);
    const real_root = std.fs.cwd().realpathAlloc(allocator, lex_root) catch return error.UntrustedRuntimePath;
    defer allocator.free(real_root);

    var deepest_real: ?[]u8 = try allocator.dupe(u8, real_root);
    defer if (deepest_real) |d| allocator.free(d);

    var prefix = std.ArrayList(u8).init(allocator);
    defer prefix.deinit();
    try prefix.appendSlice(lex_root);

    var missing_suffix = std.ArrayList(u8).init(allocator);
    defer missing_suffix.deinit();

    const tail = if (lex_root[lex_root.len - 1] == '/')
        lex_cand[lex_root.len..]
    else
        lex_cand[lex_root.len + 1 ..];

    var missing_seen = false;
    var seg_iter = std.mem.tokenizeScalar(u8, tail, '/');
    while (seg_iter.next()) |seg| {
        if (!missing_seen) {
            if (prefix.items.len == 0 or prefix.items[prefix.items.len - 1] != '/') {
                try prefix.append('/');
            }
            try prefix.appendSlice(seg);

            const st = std.posix.fstatat(std.posix.AT.FDCWD, prefix.items, std.posix.AT.SYMLINK_NOFOLLOW) catch |err| switch (err) {
                error.FileNotFound => {
                    missing_seen = true;
                    try missing_suffix.append('/');
                    try missing_suffix.appendSlice(seg);
                    continue;
                },
                else => return error.UntrustedRuntimePath,
            };
            if (std.posix.S.ISLNK(st.mode)) return error.ReparsePointRejected;
            if (!std.posix.S.ISDIR(st.mode)) return error.NotDir;

            const seg_real = std.fs.cwd().realpathAlloc(allocator, prefix.items) catch return error.UntrustedRuntimePath;
            if (!isWithinRootPosixLexical(real_root, seg_real) or seg_real.len == real_root.len) {
                allocator.free(seg_real);
                return error.UntrustedRuntimePath;
            }
            if (deepest_real) |old| {
                allocator.free(old);
                deepest_real = null;
            }
            deepest_real = seg_real;
        } else {
            try missing_suffix.append('/');
            try missing_suffix.appendSlice(seg);
        }
    }

    const deepest = deepest_real.?;
    const combined = if (missing_suffix.items.len == 0)
        try allocator.dupe(u8, deepest)
    else if (deepest[deepest.len - 1] == '/')
        try std.fmt.allocPrint(allocator, "{s}{s}", .{ deepest, missing_suffix.items[1..] })
    else
        try std.fmt.allocPrint(allocator, "{s}{s}", .{ deepest, missing_suffix.items });
    defer allocator.free(combined);

    const final_path = try canonicalizePosixLexical(allocator, combined);
    errdefer allocator.free(final_path);
    if (final_path.len <= 1 or !isWithinRootPosixLexical(real_root, final_path) or final_path.len == real_root.len) {
        return error.UntrustedRuntimePath;
    }
    return final_path;
}

/// Resolves `candidate` to a canonical directory path strictly confined inside
/// `root_dir` without creating missing leaf directories. Verifies that
/// `root_dir` exists and is not a reparse point/symlink (nor any of its
/// ancestors), and that every existing intermediate directory inside `root_dir`
/// (and `candidate` itself if it exists) is a non-reparse/non-symlink directory
/// whose canonical final path stays strictly inside the canonical final path of
/// `root_dir`.
pub fn resolveConfinedDirectoryNoReparse(allocator: std.mem.Allocator, root_dir: []const u8, candidate: []const u8) ![]u8 {
    if (builtin.os.tag != .windows) {
        if (isPosixAbsolute(root_dir) and isPosixAbsolute(candidate)) {
            return resolveConfinedDirectoryPosix(allocator, root_dir, candidate);
        }
        const lex_root = try canonicalizeLexical(allocator, root_dir);
        defer allocator.free(lex_root);
        const lex_cand = try canonicalizeLexical(allocator, candidate);
        defer allocator.free(lex_cand);
        if (lex_cand.len <= 3 or !isWithinRootLexical(lex_root, lex_cand) or lex_cand.len == lex_root.len) {
            return error.UntrustedRuntimePath;
        }
        return error.UnsupportedPlatform;
    }

    const lex_root = try canonicalizeLexical(allocator, root_dir);
    defer allocator.free(lex_root);
    const lex_cand = try canonicalizeLexical(allocator, candidate);
    defer allocator.free(lex_cand);
    if (lex_cand.len <= 3 or !isWithinRootLexical(lex_root, lex_cand) or lex_cand.len == lex_root.len) {
        return error.UntrustedRuntimePath;
    }

    try verifyNoReparseAncestors(allocator, lex_root);
    const real_root = try resolveNonReparseDirectoryFinalPath(allocator, lex_root);
    defer allocator.free(real_root);

    var deepest_real: ?[]u8 = try allocator.dupe(u8, real_root);
    defer if (deepest_real) |d| allocator.free(d);

    var prefix = std.ArrayList(u8).init(allocator);
    defer prefix.deinit();
    try prefix.appendSlice(lex_root);

    var missing_suffix = std.ArrayList(u8).init(allocator);
    defer missing_suffix.deinit();

    const tail = if (lex_root[lex_root.len - 1] == '\\')
        lex_cand[lex_root.len..]
    else
        lex_cand[lex_root.len + 1 ..];

    var missing_seen = false;
    var seg_iter = std.mem.tokenizeScalar(u8, tail, '\\');
    while (seg_iter.next()) |seg| {
        if (!missing_seen) {
            if (prefix.items.len == 0 or prefix.items[prefix.items.len - 1] != '\\') {
                try prefix.append('\\');
            }
            try prefix.appendSlice(seg);

            const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, prefix.items);
            defer allocator.free(wide);
            const attrs = win.GetFileAttributesW(wide.ptr);
            if (attrs == win.INVALID_FILE_ATTRIBUTES) {
                const err = win.GetLastError();
                if (err == win.ERROR_FILE_NOT_FOUND or err == win.ERROR_PATH_NOT_FOUND) {
                    missing_seen = true;
                    try missing_suffix.append('\\');
                    try missing_suffix.appendSlice(seg);
                    continue;
                }
                return error.UntrustedRuntimePath;
            }
            if ((attrs & win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) return error.ReparsePointRejected;
            if ((attrs & win.FILE_ATTRIBUTE_DIRECTORY) == 0) return error.NotDir;

            const seg_real = try resolveNonReparseDirectoryFinalPath(allocator, prefix.items);
            if (!isWithinRootLexical(real_root, seg_real) or seg_real.len == real_root.len) {
                allocator.free(seg_real);
                return error.UntrustedRuntimePath;
            }
            if (deepest_real) |old| {
                allocator.free(old);
                deepest_real = null;
            }
            deepest_real = seg_real;
        } else {
            try missing_suffix.append('\\');
            try missing_suffix.appendSlice(seg);
        }
    }

    const deepest = deepest_real.?;
    const combined = if (missing_suffix.items.len == 0)
        try allocator.dupe(u8, deepest)
    else if (deepest[deepest.len - 1] == '\\')
        try std.fmt.allocPrint(allocator, "{s}{s}", .{ deepest, missing_suffix.items[1..] })
    else
        try std.fmt.allocPrint(allocator, "{s}{s}", .{ deepest, missing_suffix.items });
    defer allocator.free(combined);

    const final_path = try canonicalizeLexical(allocator, combined);
    errdefer allocator.free(final_path);
    if (final_path.len <= 3 or !isWithinRootLexical(real_root, final_path) or final_path.len == real_root.len) {
        return error.UntrustedRuntimePath;
    }
    return final_path;
}

/// An open, verified handle pinning a confined destination directory against
/// rename/delete-and-swap TOCTOU attacks while a child downloader or writer
/// operates on that directory.
/// - On Windows, the directory handle is opened with `FILE_FLAG_OPEN_REPARSE_POINT`
///   and `FILE_SHARE_READ | FILE_SHARE_WRITE` (deliberately omitting
///   `FILE_SHARE_DELETE`), which prevents NTFS from deleting or renaming the
///   pinned directory or any of its ancestor directories while held open.
/// - On POSIX, each path segment is created/opened relative to its parent fd
///   with `O_DIRECTORY | O_NOFOLLOW` and `verifyStillConfined` verifies `(dev, ino)`
///   identity against the live non-symlink path.
pub const ConfinedDirPin = struct {
    allocator: std.mem.Allocator,
    canonical_path: []u8,
    handle: if (builtin.os.tag == .windows) win.HANDLE else std.posix.fd_t,

    pub fn deinit(self: *ConfinedDirPin) void {
        if (builtin.os.tag == .windows) {
            _ = win.CloseHandle(self.handle);
        } else {
            std.posix.close(self.handle);
        }
        self.allocator.free(self.canonical_path);
        self.* = undefined;
    }

    pub fn verifyStillConfined(self: *const ConfinedDirPin, allocator: std.mem.Allocator, root_dir: []const u8) !void {
        if (builtin.os.tag == .windows) {
            var info: win.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(win.BY_HANDLE_FILE_INFORMATION);
            if (win.GetFileInformationByHandle(self.handle, &info) == 0) return error.UntrustedRuntimePath;
            if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) return error.ReparsePointRejected;
            if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_DIRECTORY) == 0) return error.NotDir;

            const handle_path = try finalPathForRuntimeHandle(allocator, self.handle);
            defer allocator.free(handle_path);
            if (!std.ascii.eqlIgnoreCase(handle_path, self.canonical_path)) return error.UntrustedRuntimePath;

            const rechecked = try resolveConfinedDirectoryNoReparse(allocator, root_dir, self.canonical_path);
            defer allocator.free(rechecked);
            if (!std.ascii.eqlIgnoreCase(rechecked, self.canonical_path)) return error.UntrustedRuntimePath;

            try verifyPinnedWindowsIdentity(allocator, self.canonical_path, info);
            return;
        }

        const pin_st = std.posix.fstat(self.handle) catch return error.UntrustedRuntimePath;
        if (!std.posix.S.ISDIR(pin_st.mode)) return error.NotDir;

        const rechecked = try resolveConfinedDirectoryNoReparse(allocator, root_dir, self.canonical_path);
        defer allocator.free(rechecked);
        if (!std.mem.eql(u8, rechecked, self.canonical_path)) return error.UntrustedRuntimePath;

        const live_st = std.posix.fstatat(std.posix.AT.FDCWD, self.canonical_path, std.posix.AT.SYMLINK_NOFOLLOW) catch {
            return error.UntrustedRuntimePath;
        };
        if (std.posix.S.ISLNK(live_st.mode)) return error.ReparsePointRejected;
        if (!std.posix.S.ISDIR(live_st.mode)) return error.NotDir;
        if (live_st.dev != pin_st.dev or live_st.ino != pin_st.ino) return error.UntrustedRuntimePath;
    }

    /// Re-verifies a Windows directory pin (including when the pinned directory
    /// equals `required_root` or when `required_root` is null).
    pub fn verifyPinnedWindows(self: *const ConfinedDirPin, allocator: std.mem.Allocator, required_root: ?[]const u8) !void {
        if (builtin.os.tag != .windows) return error.UnsupportedPlatform;
        var info: win.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(win.BY_HANDLE_FILE_INFORMATION);
        if (win.GetFileInformationByHandle(self.handle, &info) == 0) return error.UntrustedRuntimePath;
        if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) return error.ReparsePointRejected;
        if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_DIRECTORY) == 0) return error.NotDir;

        const handle_path = try finalPathForRuntimeHandle(allocator, self.handle);
        defer allocator.free(handle_path);
        if (!std.ascii.eqlIgnoreCase(handle_path, self.canonical_path)) return error.UntrustedRuntimePath;

        try verifyRuntimeHandleFinalPath(allocator, self.handle, self.canonical_path, required_root);
        try verifyPinnedWindowsIdentity(allocator, self.canonical_path, info);
    }

    fn verifyPinnedWindowsIdentity(
        allocator: std.mem.Allocator,
        canonical_path: []const u8,
        pin_info: win.BY_HANDLE_FILE_INFORMATION,
    ) !void {
        const live_handle = openNonReparseDirectoryHandle(
            allocator,
            canonical_path,
            win.FILE_READ_ATTRIBUTES,
        ) catch |err| switch (err) {
            error.ReparsePoint => return error.ReparsePointRejected,
            error.NotDirectory => return error.NotDir,
            else => return error.UntrustedRuntimePath,
        };
        defer _ = win.CloseHandle(live_handle);

        var live_info: win.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(win.BY_HANDLE_FILE_INFORMATION);
        if (win.GetFileInformationByHandle(live_handle, &live_info) == 0) return error.UntrustedRuntimePath;
        if (live_info.dwVolumeSerialNumber != pin_info.dwVolumeSerialNumber or
            live_info.nFileIndexHigh != pin_info.nFileIndexHigh or
            live_info.nFileIndexLow != pin_info.nFileIndexLow)
        {
            return error.UntrustedRuntimePath;
        }
    }
};

/// Ensures `dir_path` exists on Windows without traversing or creating through
/// any reparse point (verifying confinement inside `required_root` when provided,
/// allowing `dir_path == required_root`), and returns a `ConfinedDirPin` holding
/// an open directory handle with `FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES`
/// and `FILE_SHARE_READ | FILE_SHARE_WRITE` (omitting `FILE_SHARE_DELETE`).
pub fn pinDirectoryNoReparseWindows(
    allocator: std.mem.Allocator,
    dir_path: []const u8,
    required_root: ?[]const u8,
) !ConfinedDirPin {
    if (builtin.os.tag != .windows) return error.UnsupportedPlatform;

    const ensured = try ensureDirNoReparse(allocator, dir_path, required_root);
    defer allocator.free(ensured);

    const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, ensured);
    defer allocator.free(wide);
    const handle = win.CreateFileW(
        wide.ptr,
        win.FILE_LIST_DIRECTORY | win.FILE_READ_ATTRIBUTES,
        win.FILE_SHARE_READ | win.FILE_SHARE_WRITE,
        null,
        win.OPEN_EXISTING,
        win.FILE_FLAG_BACKUP_SEMANTICS | win.FILE_FLAG_OPEN_REPARSE_POINT,
        null,
    );
    if (handle == win.INVALID_HANDLE_VALUE) return error.UntrustedRuntimePath;
    errdefer _ = win.CloseHandle(handle);

    var info: win.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(win.BY_HANDLE_FILE_INFORMATION);
    if (win.GetFileInformationByHandle(handle, &info) == 0) return error.UntrustedRuntimePath;
    if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) return error.ReparsePointRejected;
    if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_DIRECTORY) == 0) return error.NotDir;

    try verifyRuntimeHandleFinalPath(allocator, handle, ensured, required_root);
    const final_path = try finalPathForRuntimeHandle(allocator, handle);
    errdefer allocator.free(final_path);

    return .{
        .allocator = allocator,
        .canonical_path = final_path,
        .handle = handle,
    };
}

/// Ensures `candidate` exists strictly inside `root_dir` without traversing any
/// reparse point or symlink, and returns a `ConfinedDirPin` holding an open
/// handle to the verified directory.
pub fn pinConfinedDirectoryNoReparse(allocator: std.mem.Allocator, root_dir: []const u8, candidate: []const u8) !ConfinedDirPin {
    const resolved = try resolveConfinedDirectoryNoReparse(allocator, root_dir, candidate);
    defer allocator.free(resolved);

    if (builtin.os.tag == .windows) {
        const lex_root = try canonicalizeLexical(allocator, root_dir);
        defer allocator.free(lex_root);
        const real_root = try resolveNonReparseDirectoryFinalPath(allocator, lex_root);
        defer allocator.free(real_root);
        const ensured = try ensureDirNoReparse(allocator, resolved, real_root);
        defer allocator.free(ensured);

        const wide = try std.unicode.utf8ToUtf16LeAllocZ(allocator, ensured);
        defer allocator.free(wide);
        const handle = win.CreateFileW(
            wide.ptr,
            win.FILE_LIST_DIRECTORY | win.FILE_READ_ATTRIBUTES,
            win.FILE_SHARE_READ | win.FILE_SHARE_WRITE,
            null,
            win.OPEN_EXISTING,
            win.FILE_FLAG_BACKUP_SEMANTICS | win.FILE_FLAG_OPEN_REPARSE_POINT,
            null,
        );
        if (handle == win.INVALID_HANDLE_VALUE) return error.UntrustedRuntimePath;
        errdefer _ = win.CloseHandle(handle);

        var info: win.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(win.BY_HANDLE_FILE_INFORMATION);
        if (win.GetFileInformationByHandle(handle, &info) == 0) return error.UntrustedRuntimePath;
        if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) return error.ReparsePointRejected;
        if ((info.dwFileAttributes & win.FILE_ATTRIBUTE_DIRECTORY) == 0) return error.NotDir;

        const final_path = try finalPathForRuntimeHandle(allocator, handle);
        errdefer allocator.free(final_path);
        if (final_path.len <= 3 or !isWithinRootLexical(real_root, final_path) or final_path.len == real_root.len) {
            return error.UntrustedRuntimePath;
        }
        return .{
            .allocator = allocator,
            .canonical_path = final_path,
            .handle = handle,
        };
    }

    const lex_root = try canonicalizePosixLexical(allocator, root_dir);
    defer allocator.free(lex_root);
    const real_root = std.fs.cwd().realpathAlloc(allocator, lex_root) catch return error.UntrustedRuntimePath;
    defer allocator.free(real_root);

    const open_flags: std.posix.O = .{
        .ACCMODE = .RDONLY,
        .DIRECTORY = true,
        .NOFOLLOW = true,
        .CLOEXEC = true,
    };
    var current_fd = std.posix.open(real_root, open_flags, 0) catch return error.UntrustedRuntimePath;
    errdefer std.posix.close(current_fd);

    const tail = if (real_root[real_root.len - 1] == '/')
        resolved[real_root.len..]
    else
        resolved[real_root.len + 1 ..];
    var seg_iter = std.mem.tokenizeScalar(u8, tail, '/');
    while (seg_iter.next()) |seg| {
        const next_fd = std.posix.openat(current_fd, seg, open_flags, 0) catch |err| switch (err) {
            error.FileNotFound => blk: {
                std.posix.mkdirat(current_fd, seg, 0o755) catch |mk_err| switch (mk_err) {
                    error.PathAlreadyExists => {},
                    else => return error.RuntimeDirectoryCreateFailed,
                };
                break :blk std.posix.openat(current_fd, seg, open_flags, 0) catch |open_err| switch (open_err) {
                    error.SymLinkLoop => return error.ReparsePointRejected,
                    error.NotDir => return error.NotDir,
                    else => return error.UntrustedRuntimePath,
                };
            },
            error.SymLinkLoop => return error.ReparsePointRejected,
            error.NotDir => return error.NotDir,
            else => return error.UntrustedRuntimePath,
        };
        std.posix.close(current_fd);
        current_fd = next_fd;
    }

    const pin_st = std.posix.fstat(current_fd) catch return error.UntrustedRuntimePath;
    if (!std.posix.S.ISDIR(pin_st.mode)) return error.NotDir;

    const canonical = try resolveConfinedDirectoryNoReparse(allocator, root_dir, resolved);
    errdefer allocator.free(canonical);

    const live_st = std.posix.fstatat(std.posix.AT.FDCWD, canonical, std.posix.AT.SYMLINK_NOFOLLOW) catch {
        return error.UntrustedRuntimePath;
    };
    if (std.posix.S.ISLNK(live_st.mode)) return error.ReparsePointRejected;
    if (!std.posix.S.ISDIR(live_st.mode)) return error.NotDir;
    if (live_st.dev != pin_st.dev or live_st.ino != pin_st.ino) return error.UntrustedRuntimePath;

    return .{
        .allocator = allocator,
        .canonical_path = canonical,
        .handle = current_fd,
    };
}

/// Reads a regular file safely without following symlinks or junctions.
pub fn readFileNoReparse(allocator: std.mem.Allocator, path: []const u8, max_bytes: usize) ![]u8 {
    if (builtin.os.tag != .windows) {
        return std.fs.cwd().readFileAlloc(allocator, path, max_bytes);
    }
    const handle = try openFileNoReparse(
        allocator,
        path,
        win.GENERIC_READ,
        win.FILE_SHARE_READ | win.FILE_SHARE_WRITE | win.FILE_SHARE_DELETE,
        null,
        win.OPEN_EXISTING,
        win.FILE_ATTRIBUTE_NORMAL,
        null,
    );
    defer _ = win.CloseHandle(handle);

    var out = std.ArrayList(u8).init(allocator);
    errdefer out.deinit();
    var chunk: [16384]u8 = undefined;
    while (true) {
        var read_now: u32 = 0;
        if (win.ReadFile(handle, &chunk, chunk.len, &read_now, null) == 0) return error.ReadFailed;
        if (read_now == 0) break;
        if (out.items.len + read_now > max_bytes) return error.FileTooBig;
        try out.appendSlice(chunk[0..read_now]);
    }
    return out.toOwnedSlice();
}

/// Writes all bytes to a verified Win32 handle, optionally flushing to disk.
pub fn writeAllHandle(handle: win.HANDLE, bytes: []const u8, durable: bool) !void {
    if (builtin.os.tag != .windows) return error.UnsupportedPlatform;
    var offset: usize = 0;
    while (offset < bytes.len) {
        const remaining = bytes.len - offset;
        const to_write: u32 = @intCast(@min(remaining, @as(usize, 1024 * 1024)));
        var written: u32 = 0;
        if (win.WriteFile(handle, bytes[offset..].ptr, to_write, &written, null) == 0 or written == 0) {
            return error.WriteFailed;
        }
        offset += written;
    }
    if (durable) {
        if (win.FlushFileBuffers(handle) == 0) return error.SyncFailed;
    }
}

/// Rejects a verified Win32 file handle if it has more than one NTFS hard link
/// (`nNumberOfLinks > 1`), preventing truncation or overwrite of an aliased
/// target file through a hard link placed in a writable directory.
pub fn rejectHardLinkedHandle(handle: win.HANDLE) !void {
    if (builtin.os.tag != .windows) return error.UnsupportedPlatform;
    var info: win.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(win.BY_HANDLE_FILE_INFORMATION);
    if (win.GetFileInformationByHandle(handle, &info) == 0) return error.UntrustedRuntimePath;
    if (info.nNumberOfLinks > 1) return error.HardLinkRejected;
}

/// Truncates an already-verified Win32 file handle to zero bytes.
pub fn truncateHandle(handle: win.HANDLE) !void {
    if (builtin.os.tag != .windows) return error.UnsupportedPlatform;
    if (win.SetFilePointerEx(handle, 0, null, win.FILE_BEGIN) == 0) return error.TruncateFailed;
    if (win.SetEndOfFile(handle) == 0) return error.TruncateFailed;
}

pub fn closeHandle(handle: win.HANDLE) void {
    if (builtin.os.tag != .windows) return;
    _ = win.CloseHandle(handle);
}

pub const win = struct {
    pub const HANDLE = *anyopaque;
    const BOOL = i32;
    const DWORD = u32;
    const INVALID_HANDLE_VALUE: HANDLE = @ptrFromInt(std.math.maxInt(usize));
    const TOKEN_QUERY: u32 = 0x0008;
    const TokenUser: u32 = 1;
    const TokenElevation: u32 = 20;
    const TOKEN_ELEVATION = extern struct { TokenIsElevated: u32 };

    pub const FILE_LIST_DIRECTORY: u32 = 0x0001;
    pub const FILE_READ_ATTRIBUTES: u32 = 0x0080;
    const READ_CONTROL: u32 = 0x00020000;
    pub const FILE_SHARE_READ: u32 = 0x00000001;
    pub const FILE_SHARE_WRITE: u32 = 0x00000002;
    pub const FILE_SHARE_DELETE: u32 = 0x00000004;
    pub const CREATE_NEW: u32 = 1;
    pub const CREATE_ALWAYS: u32 = 2;
    pub const OPEN_EXISTING: u32 = 3;
    pub const OPEN_ALWAYS: u32 = 4;
    pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x00000010;
    pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x00000080;
    pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x00000400;
    const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFFFFFF;
    pub const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
    pub const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
    const FILE_NAME_NORMALIZED: u32 = 0x0;
    const VOLUME_NAME_DOS: u32 = 0x0;
    const FILE_BEGIN: u32 = 0;

    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_PATH_NOT_FOUND: u32 = 3;
    const ERROR_ALREADY_EXISTS: u32 = 183;

    const SE_FILE_OBJECT: u32 = 1;
    const OWNER_SECURITY_INFORMATION: u32 = 0x00000001;
    const DACL_SECURITY_INFORMATION: u32 = 0x00000004;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x80000000;
    const SE_DACL_PROTECTED: u16 = 0x1000;
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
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
    const GRANT_ACCESS: u32 = 1;
    const SUB_CONTAINERS_AND_OBJECTS_INHERIT: u32 = 0x3;
    const TRUSTEE_IS_SID: u32 = 0;
    const TRUSTEE_IS_USER: u32 = 1;
    const TRUSTEE_IS_WELL_KNOWN_GROUP: u32 = 5;

    const FILE_WRITE_DATA: u32 = 0x0002;
    const FILE_APPEND_DATA: u32 = 0x0004;
    const FILE_WRITE_EA: u32 = 0x0010;
    const FILE_DELETE_CHILD: u32 = 0x0040;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const DELETE: u32 = 0x00010000;
    const WRITE_DAC: u32 = 0x00040000;
    const WRITE_OWNER: u32 = 0x00080000;
    const FILE_ALL_ACCESS: u32 = 0x001F01FF;
    const FILE_GENERIC_READ: u32 = 0x00120089;
    const FILE_GENERIC_EXECUTE: u32 = 0x001200A0;
    pub const GENERIC_READ: u32 = 0x80000000;
    pub const GENERIC_WRITE: u32 = 0x40000000;
    const GENERIC_ALL: u32 = 0x10000000;

    const WinCreatorOwnerSid: u32 = 3;
    const WinLocalSystemSid: u32 = 22;
    const WinBuiltinAdministratorsSid: u32 = 26;
    const WinBuiltinUsersSid: u32 = 27;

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

    const SID_AND_ATTRIBUTES = extern struct {
        Sid: ?*anyopaque,
        Attributes: DWORD,
    };

    const TOKEN_USER = extern struct {
        User: SID_AND_ATTRIBUTES,
    };

    const SECURITY_ATTRIBUTES = extern struct {
        nLength: DWORD,
        lpSecurityDescriptor: ?*anyopaque,
        bInheritHandle: BOOL,
    };

    const SECURITY_DESCRIPTOR = extern struct {
        Revision: u8,
        Sbz1: u8,
        Control: u16,
        Owner: ?*anyopaque,
        Group: ?*anyopaque,
        Sacl: ?*ACL,
        Dacl: ?*ACL,
    };

    const TRUSTEE_W = extern struct {
        pMultipleTrustee: ?*TRUSTEE_W,
        MultipleTrusteeOperation: u32,
        TrusteeForm: u32,
        TrusteeType: u32,
        ptstrName: ?*anyopaque,
    };

    const EXPLICIT_ACCESS_W = extern struct {
        grfAccessPermissions: DWORD,
        grfAccessMode: u32,
        grfInheritance: DWORD,
        Trustee: TRUSTEE_W,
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
    extern "kernel32" fn GetLastError() callconv(std.os.windows.WINAPI) DWORD;
    extern "kernel32" fn GetFileAttributesW(lpFileName: [*:0]const u16) callconv(std.os.windows.WINAPI) DWORD;
    extern "kernel32" fn CreateDirectoryW(
        lpPathName: [*:0]const u16,
        lpSecurityAttributes: ?*SECURITY_ATTRIBUTES,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "kernel32" fn GetFileInformationByHandle(
        hFile: HANDLE,
        lpFileInformation: *BY_HANDLE_FILE_INFORMATION,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "kernel32" fn ReadFile(
        hFile: HANDLE,
        lpBuffer: [*]u8,
        nNumberOfBytesToRead: DWORD,
        lpNumberOfBytesRead: *DWORD,
        lpOverlapped: ?*anyopaque,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "kernel32" fn WriteFile(
        hFile: HANDLE,
        lpBuffer: [*]const u8,
        nNumberOfBytesToWrite: DWORD,
        lpNumberOfBytesWritten: *DWORD,
        lpOverlapped: ?*anyopaque,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "kernel32" fn FlushFileBuffers(hFile: HANDLE) callconv(std.os.windows.WINAPI) BOOL;
    extern "kernel32" fn SetFilePointerEx(
        hFile: HANDLE,
        liDistanceToMove: i64,
        lpNewFilePointer: ?*i64,
        dwMoveMethod: DWORD,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "kernel32" fn SetEndOfFile(hFile: HANDLE) callconv(std.os.windows.WINAPI) BOOL;
    extern "kernel32" fn CreateFileW(
        lpFileName: [*:0]const u16,
        dwDesiredAccess: DWORD,
        dwShareMode: DWORD,
        lpSecurityAttributes: ?*anyopaque,
        dwCreationDisposition: DWORD,
        dwFlagsAndAttributes: DWORD,
        hTemplateFile: ?HANDLE,
    ) callconv(std.os.windows.WINAPI) HANDLE;
    extern "kernel32" fn GetFinalPathNameByHandleW(
        hFile: HANDLE,
        lpszFilePath: [*]u16,
        cchFilePath: DWORD,
        dwFlags: DWORD,
    ) callconv(std.os.windows.WINAPI) DWORD;
    extern "kernel32" fn GetLongPathNameW(
        lpszShortPath: [*:0]const u16,
        lpszLongPath: [*]u16,
        cchBuffer: DWORD,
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
    extern "advapi32" fn SetSecurityInfo(
        handle: HANDLE,
        ObjectType: DWORD,
        SecurityInfo: DWORD,
        psidOwner: ?*anyopaque,
        psidGroup: ?*anyopaque,
        pDacl: ?*ACL,
        pSacl: ?*ACL,
    ) callconv(std.os.windows.WINAPI) DWORD;
    extern "advapi32" fn GetSecurityDescriptorControl(
        pSecurityDescriptor: *anyopaque,
        pControl: *u16,
        lpdwRevision: *DWORD,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn InitializeSecurityDescriptor(
        pSecurityDescriptor: *SECURITY_DESCRIPTOR,
        dwRevision: DWORD,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn SetSecurityDescriptorDacl(
        pSecurityDescriptor: *SECURITY_DESCRIPTOR,
        bDaclPresent: BOOL,
        pDacl: ?*ACL,
        bDaclDefaulted: BOOL,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn SetSecurityDescriptorControl(
        pSecurityDescriptor: *SECURITY_DESCRIPTOR,
        ControlBitsOfInterest: u16,
        ControlBitsToSet: u16,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn SetSecurityDescriptorOwner(
        pSecurityDescriptor: *SECURITY_DESCRIPTOR,
        pOwner: ?*anyopaque,
        bOwnerDefaulted: BOOL,
    ) callconv(std.os.windows.WINAPI) BOOL;
    extern "advapi32" fn SetEntriesInAclW(
        cCountOfExplicitEntries: u32,
        pListOfExplicitEntries: [*]EXPLICIT_ACCESS_W,
        OldAcl: ?*ACL,
        NewAcl: *?*ACL,
    ) callconv(std.os.windows.WINAPI) DWORD;
    extern "advapi32" fn CopySid(
        nDestinationSidLength: DWORD,
        pDestinationSid: *anyopaque,
        pSourceSid: *anyopaque,
    ) callconv(std.os.windows.WINAPI) BOOL;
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

test "ensureAdminOnlyDirectory enforces protected Admin/SYSTEM-only DACL and rejects junctions" {
    if (builtin.os.tag != .windows or !isProcessElevated()) return;
    const alloc = std.testing.allocator;
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();

    const base_path = try tmp.dir.realpathAlloc(alloc, ".");
    defer alloc.free(base_path);

    const runtime_dir = try std.fmt.allocPrint(alloc, "{s}\\Merula\\Runtime", .{base_path});
    defer alloc.free(runtime_dir);
    const verified = try ensureAdminOnlyDirectory(alloc, runtime_dir);
    defer alloc.free(verified);

    // Re-verifying the provisioned Admin-only directory must succeed.
    const verified_again = try verifyAdminOnlyDirectory(alloc, verified);
    defer alloc.free(verified_again);

    // Granting BUILTIN\Users even read-only access must be rejected on Admin-only runtime dir.
    try runIcaclsForTest(alloc, &.{ "icacls.exe", verified, "/grant", "*S-1-5-32-545:(OI)(CI)R", "/Q" });
    try std.testing.expectError(error.UntrustedRuntimeAcl, verifyAdminOnlyDirectory(alloc, verified));

    // WebRuntime allows current-user Read & Execute but rejects BUILTIN\Users read and any non-admin write.
    const web_dir = try std.fmt.allocPrint(alloc, "{s}\\Merula\\WebRuntime", .{base_path});
    defer alloc.free(web_dir);
    const verified_web = try ensureAdminWriteUserReadDirectory(alloc, web_dir);
    defer alloc.free(verified_web);
    try runIcaclsForTest(alloc, &.{ "icacls.exe", verified_web, "/grant", "*S-1-5-32-545:(OI)(CI)R", "/Q" });
    try std.testing.expectError(error.UntrustedRuntimeAcl, verifyProtectedDirectory(alloc, verified_web, true));

    // Pre-existing permissive Merula parent directory must fail closed (not be skipped).
    const bad_parent_base = try std.fmt.allocPrint(alloc, "{s}\\bad-parent\\Merula", .{base_path});
    defer alloc.free(bad_parent_base);
    try std.fs.cwd().makePath(bad_parent_base);
    try runIcaclsForTest(alloc, &.{ "icacls.exe", bad_parent_base, "/grant", "*S-1-5-32-545:(OI)(CI)M", "/Q" });
    const bad_runtime = try std.fmt.allocPrint(alloc, "{s}\\Runtime", .{bad_parent_base});
    defer alloc.free(bad_runtime);
    try std.testing.expectError(error.UntrustedRuntimeAcl, ensureAdminOnlyDirectory(alloc, bad_runtime));

    // resolveElevatedRuntimeHome must fail closed on an unverified --home override.
    try std.testing.expectError(error.UntrustedRuntimeAcl, resolveElevatedRuntimeHome(alloc, bad_parent_base));

    // NTFS directory junction must be rejected by openFileNoReparse and readFileNoReparse.
    try tmp.dir.makePath("real-target");
    try tmp.dir.writeFile(.{ .sub_path = "real-target/secret.txt", .data = "protected" });
    const target_dir = try tmp.dir.realpathAlloc(alloc, "real-target");
    defer alloc.free(target_dir);
    const junction_dir = try std.fmt.allocPrint(alloc, "{s}\\junction-dir", .{base_path});
    defer alloc.free(junction_dir);
    try runIcaclsForTest(alloc, &.{ "cmd.exe", "/c", "mklink", "/J", junction_dir, target_dir });
    const through_junction = try std.fmt.allocPrint(alloc, "{s}\\secret.txt", .{junction_dir});
    defer alloc.free(through_junction);
    try std.testing.expectError(error.ReparsePointRejected, readFileNoReparse(alloc, through_junction, 4096));
    try std.testing.expectError(
        error.ReparsePointRejected,
        openFileNoReparse(
            alloc,
            through_junction,
            win.GENERIC_WRITE,
            0,
            null,
            win.OPEN_ALWAYS,
            win.FILE_ATTRIBUTE_NORMAL,
            null,
        ),
    );

    // Exact directory-open and reparse error mappings across protected directory and no-reparse guards.
    const missing_dir = try std.fmt.allocPrint(alloc, "{s}\\does-not-exist", .{base_path});
    defer alloc.free(missing_dir);
    try std.testing.expectError(error.OpenFailed, openNonReparseDirectoryHandle(alloc, missing_dir, win.FILE_READ_ATTRIBUTES));
    try std.testing.expectError(error.UntrustedRuntimeDirectory, verifyProtectedDirectory(alloc, missing_dir, false));

    const regular_file = try std.fmt.allocPrint(alloc, "{s}\\real-target\\secret.txt", .{base_path});
    defer alloc.free(regular_file);
    try std.testing.expectError(error.NotDirectory, openNonReparseDirectoryHandle(alloc, regular_file, win.FILE_READ_ATTRIBUTES));
    try std.testing.expectError(error.UntrustedRuntimeDirectory, verifyProtectedDirectory(alloc, regular_file, false));
    try std.testing.expectError(error.NotDir, ensureDirNoReparse(alloc, regular_file, base_path));

    try std.testing.expectError(error.ReparsePoint, openNonReparseDirectoryHandle(alloc, junction_dir, win.FILE_READ_ATTRIBUTES));
    try std.testing.expectError(error.ReparsePointRejected, verifyProtectedDirectory(alloc, junction_dir, false));
    try std.testing.expectError(error.ReparsePointRejected, ensureDirNoReparse(alloc, junction_dir, base_path));
    try std.testing.expectError(error.ReparsePointRejected, rejectExistingReparsePoint(alloc, junction_dir, base_path));

    // Out-of-root confinement fails closed with UntrustedRuntimePath on real Windows paths.
    try std.testing.expectError(error.UntrustedRuntimePath, ensureDirNoReparse(alloc, target_dir, verified));
    try std.testing.expectError(error.UntrustedRuntimePath, rejectExistingReparsePoint(alloc, regular_file, verified));
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        openFileNoReparse(
            alloc,
            regular_file,
            win.GENERIC_READ,
            win.FILE_SHARE_READ,
            null,
            win.OPEN_EXISTING,
            win.FILE_ATTRIBUTE_NORMAL,
            verified,
        ),
    );
}

test "module_guard enforces lexical root confinement across runtime guard helpers" {
    const alloc = std.testing.allocator;
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        ensureDirNoReparse(alloc, "C:\\Merula-evil\\sub", "C:\\Merula"),
    );
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        ensureDirNoReparse(alloc, "D:\\Other\\sub", "C:\\Merula"),
    );
    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        ensureDirNoReparse(alloc, "C:\\Merula\\sub", "\\\\attacker\\share"),
    );

    try std.testing.expectError(
        error.UntrustedRuntimePath,
        rejectExistingReparsePoint(alloc, "C:\\Merula-evil\\token.json", "C:\\Merula"),
    );
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        rejectExistingReparsePoint(alloc, "D:\\Other\\token.json", "C:\\Merula"),
    );
    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        rejectExistingReparsePoint(alloc, "C:\\Merula\\token.json", "relative\\root"),
    );

    try std.testing.expectError(
        error.UntrustedRuntimePath,
        openFileNoReparse(
            alloc,
            "C:\\Merula-evil\\token.json",
            win.GENERIC_READ,
            win.FILE_SHARE_READ,
            null,
            win.OPEN_EXISTING,
            win.FILE_ATTRIBUTE_NORMAL,
            "C:\\Merula",
        ),
    );
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        openFileNoReparse(
            alloc,
            "D:\\Other\\token.json",
            win.GENERIC_READ,
            win.FILE_SHARE_READ,
            null,
            win.OPEN_EXISTING,
            win.FILE_ATTRIBUTE_NORMAL,
            "C:\\Merula",
        ),
    );
    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        openFileNoReparse(
            alloc,
            "C:\\Merula\\token.json",
            win.GENERIC_READ,
            win.FILE_SHARE_READ,
            null,
            win.OPEN_EXISTING,
            win.FILE_ATTRIBUTE_NORMAL,
            "\\\\?\\C:\\Merula",
        ),
    );

    try ensureWithinRequiredRootLexical(alloc, "C:\\Merula\\Runtime\\sessions", "c:/merula/runtime/");
    try ensureWithinRequiredRootLexical(alloc, "C:\\Merula\\Runtime", null);
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        ensureWithinRequiredRootLexical(alloc, "C:\\Merula\\Runtime-other", "C:\\Merula\\Runtime"),
    );

    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        resolveConfinedFileNoReparse(alloc, "", "C:\\Merula\\session.json"),
    );
    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        resolveConfinedFileNoReparse(alloc, "C:\\Merula", ""),
    );
    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        resolveConfinedFileNoReparse(alloc, "C:\\Merula", "C:\\Merula\\..\\escape.json"),
    );
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        resolveConfinedFileNoReparse(alloc, "C:\\Merula", "C:\\Merula"),
    );
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        resolveConfinedFileNoReparse(alloc, "C:\\Merula", "C:\\Merula-evil\\session.json"),
    );
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        resolveConfinedFileNoReparse(alloc, "C:\\Merula", "D:\\Other\\session.json"),
    );
    if (builtin.os.tag != .windows) {
        try std.testing.expectError(
            error.UnsupportedPlatform,
            resolveConfinedFileNoReparse(alloc, "C:\\Merula", "C:\\Merula\\session.json"),
        );
    }
}

test "queryProcessElevation matches isProcessElevated contract" {
    if (builtin.os.tag != .windows) {
        try std.testing.expectEqual(false, try queryProcessElevation());
        try std.testing.expectEqual(false, isProcessElevated());
        return;
    }
    const queried = try queryProcessElevation();
    try std.testing.expectEqual(queried, isProcessElevated());
}

test "resolveConfinedFileNoReparse resolves confined regular files and rejects directories and junctions" {
    if (builtin.os.tag != .windows) return;
    const alloc = std.testing.allocator;
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();

    try tmp.dir.makePath("root/sub");
    try tmp.dir.writeFile(.{ .sub_path = "root/sub/session.json", .data = "{}" });
    try tmp.dir.makePath("outside");
    try tmp.dir.writeFile(.{ .sub_path = "outside/escape.json", .data = "{}" });

    const root_path = try tmp.dir.realpathAlloc(alloc, "root");
    defer alloc.free(root_path);
    const sub_path = try tmp.dir.realpathAlloc(alloc, "root/sub");
    defer alloc.free(sub_path);
    const session_path = try tmp.dir.realpathAlloc(alloc, "root/sub/session.json");
    defer alloc.free(session_path);
    const outside_dir = try tmp.dir.realpathAlloc(alloc, "outside");
    defer alloc.free(outside_dir);
    const outside_file = try tmp.dir.realpathAlloc(alloc, "outside/escape.json");
    defer alloc.free(outside_file);

    const resolved = try resolveConfinedFileNoReparse(alloc, root_path, session_path);
    defer alloc.free(resolved);
    const expected = try canonicalizeLexical(alloc, session_path);
    defer alloc.free(expected);
    try std.testing.expect(std.ascii.eqlIgnoreCase(expected, resolved));

    try std.testing.expectError(error.IsDir, resolveConfinedFileNoReparse(alloc, root_path, sub_path));
    try std.testing.expectError(error.UntrustedRuntimePath, resolveConfinedFileNoReparse(alloc, root_path, outside_file));

    const missing = try std.fmt.allocPrint(alloc, "{s}\\missing.json", .{root_path});
    defer alloc.free(missing);
    try std.testing.expectError(error.FileNotFound, resolveConfinedFileNoReparse(alloc, root_path, missing));

    const junction_dir = try std.fmt.allocPrint(alloc, "{s}\\junction", .{root_path});
    defer alloc.free(junction_dir);
    try runIcaclsForTest(alloc, &.{ "cmd.exe", "/c", "mklink", "/J", junction_dir, outside_dir });
    const through_junction = try std.fmt.allocPrint(alloc, "{s}\\escape.json", .{junction_dir});
    defer alloc.free(through_junction);
    try std.testing.expectError(error.ReparsePointRejected, resolveConfinedFileNoReparse(alloc, root_path, through_junction));
}

test "resolveConfinedDirectoryNoReparse enforces root confinement and rejects junctions" {
    const alloc = std.testing.allocator;
    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        resolveConfinedDirectoryNoReparse(alloc, "", "C:\\Merula\\sofa-libraries\\pack"),
    );
    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        resolveConfinedDirectoryNoReparse(alloc, "C:\\Merula", ""),
    );
    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        resolveConfinedDirectoryNoReparse(alloc, "C:\\Merula", "\\\\server\\share\\pack"),
    );
    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        resolveConfinedDirectoryNoReparse(alloc, "C:\\Merula", "C:\\Merula\\..\\escape"),
    );
    try std.testing.expectError(
        error.InvalidDesktopPlaybackPath,
        resolveConfinedDirectoryNoReparse(alloc, "C:\\Merula", "C:\\Merula\\pack:ads"),
    );
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        resolveConfinedDirectoryNoReparse(alloc, "C:\\Merula", "C:\\"),
    );
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        resolveConfinedDirectoryNoReparse(alloc, "C:\\Merula", "C:\\Merula"),
    );
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        resolveConfinedDirectoryNoReparse(alloc, "C:\\Merula", "C:\\Merula-evil\\pack"),
    );
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        resolveConfinedDirectoryNoReparse(alloc, "C:\\Merula", "D:\\Other\\pack"),
    );

    if (builtin.os.tag != .windows) {
        // Windows drive paths on non-Windows fail closed instead of returning lexical-only paths.
        try std.testing.expectError(
            error.UnsupportedPlatform,
            resolveConfinedDirectoryNoReparse(alloc, "c:/Merula/", "c:/Merula/sofa-libraries/custom/"),
        );

        var tmp = std.testing.tmpDir(.{});
        defer tmp.cleanup();
        try tmp.dir.makePath("Home/sofa-libraries");
        try tmp.dir.makePath("home");
        try tmp.dir.writeFile(.{ .sub_path = "Home/not-a-dir.txt", .data = "x" });
        try tmp.dir.writeFile(.{ .sub_path = "Home/sofa-libraries/nested-file.txt", .data = "x" });
        try tmp.dir.makePath("outside");

        const home_path = try tmp.dir.realpathAlloc(alloc, "Home");
        defer alloc.free(home_path);
        const lower_home = try tmp.dir.realpathAlloc(alloc, "home");
        defer alloc.free(lower_home);
        const existing_sub = try tmp.dir.realpathAlloc(alloc, "Home/sofa-libraries");
        defer alloc.free(existing_sub);
        const regular_file = try tmp.dir.realpathAlloc(alloc, "Home/not-a-dir.txt");
        defer alloc.free(regular_file);
        const nested_file = try tmp.dir.realpathAlloc(alloc, "Home/sofa-libraries/nested-file.txt");
        defer alloc.free(nested_file);
        const outside_dir = try tmp.dir.realpathAlloc(alloc, "outside");
        defer alloc.free(outside_dir);

        // Existing and non-existent subdirectories inside home succeed.
        const resolved_existing = try resolveConfinedDirectoryNoReparse(alloc, home_path, existing_sub);
        defer alloc.free(resolved_existing);
        try std.testing.expectEqualStrings(existing_sub, resolved_existing);

        const future_sub = try std.fmt.allocPrint(alloc, "{s}/sofa-libraries/new-pack/nested", .{home_path});
        defer alloc.free(future_sub);
        const resolved_future = try resolveConfinedDirectoryNoReparse(alloc, home_path, future_sub);
        defer alloc.free(resolved_future);
        try std.testing.expectEqualStrings(future_sub, resolved_future);

        // Strict POSIX case sensitivity, non-directory, root equality, and outside paths are rejected.
        const wrong_case = try std.fmt.allocPrint(alloc, "{s}/pack", .{lower_home});
        defer alloc.free(wrong_case);
        try std.testing.expectError(error.UntrustedRuntimePath, resolveConfinedDirectoryNoReparse(alloc, home_path, wrong_case));
        try std.testing.expectError(error.UntrustedRuntimePath, resolveConfinedDirectoryNoReparse(alloc, home_path, home_path));
        try std.testing.expectError(error.UntrustedRuntimePath, resolveConfinedDirectoryNoReparse(alloc, home_path, "/"));
        try std.testing.expectError(error.UntrustedRuntimePath, resolveConfinedDirectoryNoReparse(alloc, home_path, outside_dir));
        try std.testing.expectError(error.NotDir, resolveConfinedDirectoryNoReparse(alloc, home_path, regular_file));
        try std.testing.expectError(error.NotDir, resolveConfinedDirectoryNoReparse(alloc, home_path, nested_file));
        const under_nested_file = try std.fmt.allocPrint(alloc, "{s}/leaf", .{nested_file});
        defer alloc.free(under_nested_file);
        try std.testing.expectError(error.NotDir, resolveConfinedDirectoryNoReparse(alloc, home_path, under_nested_file));

        // Symlinked subdirectory or ancestor inside home is rejected (including after deepest_real advances).
        const link_dir = try std.fmt.allocPrint(alloc, "{s}/link-outside", .{home_path});
        defer alloc.free(link_dir);
        try std.fs.cwd().symLink(outside_dir, link_dir, .{ .is_directory = true });
        try std.testing.expectError(error.ReparsePointRejected, resolveConfinedDirectoryNoReparse(alloc, home_path, link_dir));
        const under_link = try std.fmt.allocPrint(alloc, "{s}/nested-pack", .{link_dir});
        defer alloc.free(under_link);
        try std.testing.expectError(error.ReparsePointRejected, resolveConfinedDirectoryNoReparse(alloc, home_path, under_link));
        const nested_link = try std.fmt.allocPrint(alloc, "{s}/nested-link", .{existing_sub});
        defer alloc.free(nested_link);
        try std.fs.cwd().symLink(outside_dir, nested_link, .{ .is_directory = true });
        try std.testing.expectError(error.ReparsePointRejected, resolveConfinedDirectoryNoReparse(alloc, home_path, nested_link));

        // Symlinked root_dir itself is rejected.
        const link_home = try std.fmt.allocPrint(alloc, "{s}/link-home", .{outside_dir});
        defer alloc.free(link_home);
        try std.fs.cwd().symLink(home_path, link_home, .{ .is_directory = true });
        const under_link_home = try std.fmt.allocPrint(alloc, "{s}/sofa-libraries", .{link_home});
        defer alloc.free(under_link_home);
        try std.testing.expectError(error.ReparsePointRejected, resolveConfinedDirectoryNoReparse(alloc, link_home, under_link_home));

        // TOCTOU race regression: pin confined dir, then rename & swap with symlink -> verifyStillConfined detects swap.
        const pinned_target = try std.fmt.allocPrint(alloc, "{s}/sofa-libraries/pinned-pack", .{home_path});
        defer alloc.free(pinned_target);
        var pin = try pinConfinedDirectoryNoReparse(alloc, home_path, pinned_target);
        defer pin.deinit();
        try pin.verifyStillConfined(alloc, home_path);

        const moved_aside = try std.fmt.allocPrint(alloc, "{s}/sofa-libraries/pinned-pack.moved", .{home_path});
        defer alloc.free(moved_aside);
        try std.fs.cwd().rename(pinned_target, moved_aside);
        try std.fs.cwd().symLink(outside_dir, pinned_target, .{ .is_directory = true });
        try std.testing.expectError(error.ReparsePointRejected, pin.verifyStillConfined(alloc, home_path));

        // Even swapping with a different regular directory is caught by (dev, ino) identity check.
        try std.fs.cwd().deleteFile(pinned_target);
        try std.fs.cwd().makePath(pinned_target);
        try std.testing.expectError(error.UntrustedRuntimePath, pin.verifyStillConfined(alloc, home_path));

        // ensureDirNoReparse on POSIX creates confined dirs without following symlinks and rejects symlink ancestors.
        const created_dir = try std.fmt.allocPrint(alloc, "{s}/sofa-libraries/ensured-sub/deep", .{home_path});
        defer alloc.free(created_dir);
        const ensured_path = try ensureDirNoReparse(alloc, created_dir, home_path);
        defer alloc.free(ensured_path);
        try std.testing.expectEqualStrings(created_dir, ensured_path);
        try std.testing.expectError(error.ReparsePointRejected, ensureDirNoReparse(alloc, under_link, home_path));
        try std.testing.expectError(error.UntrustedRuntimePath, ensureDirNoReparse(alloc, wrong_case, home_path));

        // resolveConfinedFileNoReparse on POSIX accepts regular in-home files and rejects
        // symlinks, symlink ancestors, directories, wrong-case roots, and outside files.
        const resolved_file = try resolveConfinedFileNoReparse(alloc, home_path, regular_file);
        defer alloc.free(resolved_file);
        try std.testing.expectEqualStrings(regular_file, resolved_file);
        try std.testing.expectError(error.UntrustedRuntimePath, resolveConfinedFileNoReparse(alloc, home_path, existing_sub));
        try tmp.dir.writeFile(.{ .sub_path = "outside/secret.csv", .data = "100,0\n" });
        const outside_file = try tmp.dir.realpathAlloc(alloc, "outside/secret.csv");
        defer alloc.free(outside_file);
        try std.testing.expectError(error.UntrustedRuntimePath, resolveConfinedFileNoReparse(alloc, home_path, outside_file));
        const link_file = try std.fmt.allocPrint(alloc, "{s}/link-secret.csv", .{home_path});
        defer alloc.free(link_file);
        try std.fs.cwd().symLink(outside_file, link_file, .{});
        try std.testing.expectError(error.ReparsePointRejected, resolveConfinedFileNoReparse(alloc, home_path, link_file));
        const file_under_link_dir = try std.fmt.allocPrint(alloc, "{s}/secret.csv", .{link_dir});
        defer alloc.free(file_under_link_dir);
        try std.testing.expectError(error.ReparsePointRejected, resolveConfinedFileNoReparse(alloc, home_path, file_under_link_dir));
        const lower_file = try std.fmt.allocPrint(alloc, "{s}/lower.csv", .{lower_home});
        defer alloc.free(lower_file);
        try tmp.dir.writeFile(.{ .sub_path = "home/lower.csv", .data = "100,0\n" });
        try std.testing.expectError(error.UntrustedRuntimePath, resolveConfinedFileNoReparse(alloc, home_path, lower_file));

        // writeAtomicFileConfinedPosix writes inside confined root (including nested new dirs and root-level files)
        // and rejects symlink parents, symlink targets, wrong-case roots, and outside paths.
        const compile_req_path = try std.fmt.allocPrint(alloc, "{s}/headphone-calibrations/.compile-req-1.json", .{home_path});
        defer alloc.free(compile_req_path);
        try writeAtomicFileConfinedPosix(alloc, home_path, compile_req_path, "{\"leftText\":\"100 0\"}", false);
        const written_req = try std.fs.cwd().readFileAlloc(alloc, compile_req_path, 4096);
        defer alloc.free(written_req);
        try std.testing.expectEqualStrings("{\"leftText\":\"100 0\"}", written_req);

        const root_level_file = try std.fmt.allocPrint(alloc, "{s}/state.json", .{home_path});
        defer alloc.free(root_level_file);
        try writeAtomicFileConfinedPosix(alloc, home_path, root_level_file, "{\"ok\":true}", true);
        const written_root = try std.fs.cwd().readFileAlloc(alloc, root_level_file, 4096);
        defer alloc.free(written_root);
        try std.testing.expectEqualStrings("{\"ok\":true}", written_root);

        try std.testing.expectError(error.ReparsePointRejected, writeAtomicFileConfinedPosix(alloc, home_path, file_under_link_dir, "bad", false));
        try std.testing.expectError(error.ReparsePointRejected, writeAtomicFileConfinedPosix(alloc, home_path, link_file, "bad", false));
        try std.testing.expectError(error.UntrustedRuntimePath, writeAtomicFileConfinedPosix(alloc, home_path, lower_file, "bad", false));
        try std.testing.expectError(error.UntrustedRuntimePath, writeAtomicFileConfinedPosix(alloc, home_path, outside_file, "bad", false));
        return;
    }

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();

    try tmp.dir.makePath("home/sofa-libraries");
    try tmp.dir.writeFile(.{ .sub_path = "home/not-a-dir.txt", .data = "x" });
    try tmp.dir.writeFile(.{ .sub_path = "home/sofa-libraries/nested-file.txt", .data = "x" });
    try tmp.dir.makePath("outside");

    const home_path = try tmp.dir.realpathAlloc(alloc, "home");
    defer alloc.free(home_path);
    const existing_sub = try tmp.dir.realpathAlloc(alloc, "home/sofa-libraries");
    defer alloc.free(existing_sub);
    const regular_file = try tmp.dir.realpathAlloc(alloc, "home/not-a-dir.txt");
    defer alloc.free(regular_file);
    const nested_file = try tmp.dir.realpathAlloc(alloc, "home/sofa-libraries/nested-file.txt");
    defer alloc.free(nested_file);
    const outside_dir = try tmp.dir.realpathAlloc(alloc, "outside");
    defer alloc.free(outside_dir);

    const resolved_existing = try resolveConfinedDirectoryNoReparse(alloc, home_path, existing_sub);
    defer alloc.free(resolved_existing);
    const expected_existing = try canonicalizeLexical(alloc, existing_sub);
    defer alloc.free(expected_existing);
    try std.testing.expect(std.ascii.eqlIgnoreCase(expected_existing, resolved_existing));

    const future_sub = try std.fmt.allocPrint(alloc, "{s}\\sofa-libraries\\new-pack\\nested", .{home_path});
    defer alloc.free(future_sub);
    const resolved_future = try resolveConfinedDirectoryNoReparse(alloc, home_path, future_sub);
    defer alloc.free(resolved_future);
    try std.testing.expect(isWithinRootLexical(expected_existing, resolved_future));

    try std.testing.expectError(error.NotDir, resolveConfinedDirectoryNoReparse(alloc, home_path, regular_file));
    try std.testing.expectError(error.NotDir, resolveConfinedDirectoryNoReparse(alloc, home_path, nested_file));
    const under_nested_file = try std.fmt.allocPrint(alloc, "{s}\\leaf", .{nested_file});
    defer alloc.free(under_nested_file);
    try std.testing.expectError(error.NotDir, resolveConfinedDirectoryNoReparse(alloc, home_path, under_nested_file));
    try std.testing.expectError(error.UntrustedRuntimePath, resolveConfinedDirectoryNoReparse(alloc, home_path, outside_dir));

    const junction_dir = try std.fmt.allocPrint(alloc, "{s}\\junction", .{home_path});
    defer alloc.free(junction_dir);
    try runIcaclsForTest(alloc, &.{ "cmd.exe", "/c", "mklink", "/J", junction_dir, outside_dir });
    try std.testing.expectError(error.ReparsePointRejected, resolveConfinedDirectoryNoReparse(alloc, home_path, junction_dir));
    const under_junction = try std.fmt.allocPrint(alloc, "{s}\\sub", .{junction_dir});
    defer alloc.free(under_junction);
    try std.testing.expectError(error.ReparsePointRejected, resolveConfinedDirectoryNoReparse(alloc, home_path, under_junction));
    const nested_junction = try std.fmt.allocPrint(alloc, "{s}\\nested-junction", .{existing_sub});
    defer alloc.free(nested_junction);
    try runIcaclsForTest(alloc, &.{ "cmd.exe", "/c", "mklink", "/J", nested_junction, outside_dir });
    try std.testing.expectError(error.ReparsePointRejected, resolveConfinedDirectoryNoReparse(alloc, home_path, nested_junction));

    // Windows TOCTOU race regression: pinning a destination directory either blocks
    // delete/rename swaps via NTFS share mode (FILE_LIST_DIRECTORY without FILE_SHARE_DELETE)
    // or detects any swap via handle-bound verifyStillConfined.
    const pinned_target = try std.fmt.allocPrint(alloc, "{s}\\sofa-libraries\\pinned-pack", .{home_path});
    defer alloc.free(pinned_target);
    var pin = try pinConfinedDirectoryNoReparse(alloc, home_path, pinned_target);
    defer pin.deinit();
    try pin.verifyStillConfined(alloc, home_path);
    const moved_aside = try std.fmt.allocPrint(alloc, "{s}\\sofa-libraries\\pinned-pack.moved", .{home_path});
    defer alloc.free(moved_aside);
    if (std.fs.cwd().rename(pinned_target, moved_aside)) |_| {
        // If rename succeeded on this filesystem, handle-bound verification must detect the move/swap.
        try std.testing.expectError(error.UntrustedRuntimePath, pin.verifyStillConfined(alloc, home_path));
        try runIcaclsForTest(alloc, &.{ "cmd.exe", "/c", "mklink", "/J", pinned_target, outside_dir });
        if (pin.verifyStillConfined(alloc, home_path)) |_| {
            return error.TestUnexpectedResult;
        } else |_| {}
    } else |_| {
        // Rename was blocked by the pinned directory handle; handle remains confined.
        try pin.verifyStillConfined(alloc, home_path);
        if (std.fs.cwd().deleteDir(pinned_target)) |_| {
            try std.testing.expectError(error.UntrustedRuntimePath, pin.verifyStillConfined(alloc, home_path));
        } else |_| {
            try pin.verifyStillConfined(alloc, home_path);
        }
    }
    try std.testing.expectError(error.ReparsePointRejected, pinConfinedDirectoryNoReparse(alloc, home_path, junction_dir));

    // pinDirectoryNoReparseWindows supports both root-equal and nested parent directories
    // for confined atomic writes, while still rejecting junctions and outside-root paths.
    var root_pin = try pinDirectoryNoReparseWindows(alloc, home_path, home_path);
    defer root_pin.deinit();
    try root_pin.verifyPinnedWindows(alloc, home_path);

    const atomic_parent = try std.fmt.allocPrint(alloc, "{s}\\calibration\\compile", .{home_path});
    defer alloc.free(atomic_parent);
    var atomic_pin = try pinDirectoryNoReparseWindows(alloc, atomic_parent, home_path);
    defer atomic_pin.deinit();
    try atomic_pin.verifyPinnedWindows(alloc, home_path);

    try std.testing.expectError(error.ReparsePointRejected, pinDirectoryNoReparseWindows(alloc, junction_dir, home_path));
    try std.testing.expectError(error.UntrustedRuntimePath, pinDirectoryNoReparseWindows(alloc, outside_dir, home_path));
}
