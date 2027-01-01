// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const std = @import("std");
const builtin = @import("builtin");
const json_value = @import("json_value.zig");
const module_guard = @import("module_guard.zig");
pub const c = @cImport({
    @cDefine("_WIN32_WINNT", "0x0A00");
    @cDefine("WIN32_LEAN_AND_MEAN", "1");
    @cInclude("winsock2.h");
    @cInclude("windows.h");
    @cInclude("tlhelp32.h");
    @cInclude("Native-Hook.h");
});
pub const a = std.heap.page_allocator;
pub const Value = json_value.Value;
pub fn fmt(comptime f: []const u8, args: anytype) ![]u8 {
    return std.fmt.allocPrint(a, f, args);
}
pub fn join(parts: []const []const u8) ![]u8 {
    return std.fs.path.resolve(a, parts);
}
pub fn wide(s: []const u8) ![:0]u16 {
    return std.unicode.utf8ToUtf16LeAllocZ(a, s);
}
pub fn exists(path: []const u8) bool {
    std.fs.cwd().access(path, .{}) catch return false;
    return true;
}
pub fn read(path: []const u8) ![]u8 {
    if (module_guard.isWindowsDriveAbsolute(path)) {
        return module_guard.readFileNoReparse(a, path, 8 * 1024 * 1024);
    }
    return std.fs.cwd().readFileAlloc(a, path, 8 * 1024 * 1024);
}
pub fn parse(bytes: []const u8) !std.json.Parsed(Value) {
    return std.json.parseFromSlice(Value, a, std.mem.trimLeft(u8, bytes, "\xef\xbb\xbf"), .{ .allocate = .alloc_always });
}
pub const field = json_value.field;
pub const string = json_value.string;
pub const number = json_value.number;
pub const float = json_value.float;
pub const yes = json_value.yes;
pub fn json(value: anytype) ![]u8 {
    return std.json.stringifyAlloc(a, value, .{});
}
fn resolveWindowsPathForAtomicWrite(raw_path: []const u8) ![]u8 {
    if (module_guard.isWindowsDriveAbsolute(raw_path)) {
        return a.dupe(u8, raw_path);
    }
    if (raw_path.len == 0 or raw_path[0] == '\\' or raw_path[0] == '/') {
        return error.UntrustedRuntimePath;
    }
    const cwd_path = std.fs.cwd().realpathAlloc(a, ".") catch return error.UntrustedRuntimePath;
    defer a.free(cwd_path);
    if (!module_guard.isWindowsDriveAbsolute(cwd_path)) return error.UntrustedRuntimePath;
    const joined = try join(&.{ cwd_path, raw_path });
    errdefer a.free(joined);
    if (!module_guard.isWindowsDriveAbsolute(joined)) return error.UntrustedRuntimePath;
    return joined;
}

fn writeAtomicUnderRoot(verified_root: ?[]const u8, path: []const u8, bytes: []const u8, comptime durable: bool) !void {
    if (builtin.os.tag != .windows) {
        return module_guard.writeAtomicFileConfinedPosix(a, verified_root, path, bytes, durable);
    }

    const abs_path = try resolveWindowsPathForAtomicWrite(path);
    defer a.free(abs_path);

    const abs_root: ?[]u8 = if (verified_root) |root|
        try resolveWindowsPathForAtomicWrite(root)
    else
        null;
    defer if (abs_root) |root| a.free(root);
    const effective_root: ?[]const u8 = abs_root;

    const parent = std.fs.path.dirname(abs_path) orelse return error.UntrustedRuntimePath;
    const basename = std.fs.path.basename(abs_path);
    if (basename.len == 0 or std.mem.eql(u8, basename, ".") or std.mem.eql(u8, basename, "..") or
        std.mem.indexOfAny(u8, basename, "\\/:") != null or std.mem.indexOfScalar(u8, basename, 0) != null)
    {
        return error.InvalidDesktopPlaybackPath;
    }

    var parent_pin = try module_guard.pinDirectoryNoReparseWindows(a, parent, effective_root);
    defer parent_pin.deinit();

    const pinned_target = try join(&.{ parent_pin.canonical_path, basename });
    defer a.free(pinned_target);
    try module_guard.rejectExistingReparsePoint(a, pinned_target, parent_pin.canonical_path);

    var nonce: [8]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    const tmp_name = try fmt("{s}.{s}.tmp", .{ basename, std.fmt.fmtSliceHexLower(&nonce) });
    defer a.free(tmp_name);
    const tmp = try join(&.{ parent_pin.canonical_path, tmp_name });
    defer a.free(tmp);

    const handle = try module_guard.openFileNoReparse(
        a,
        tmp,
        module_guard.win.GENERIC_WRITE,
        0,
        null,
        module_guard.win.CREATE_NEW,
        module_guard.win.FILE_ATTRIBUTE_NORMAL,
        parent_pin.canonical_path,
    );
    {
        errdefer module_guard.closeHandle(handle);
        try module_guard.writeAllHandle(handle, bytes, durable);
    }
    module_guard.closeHandle(handle);
    errdefer std.fs.cwd().deleteFile(tmp) catch {};

    try parent_pin.verifyPinnedWindows(a, effective_root);
    try module_guard.rejectExistingReparsePoint(a, pinned_target, parent_pin.canonical_path);
    const from = try wide(tmp);
    defer a.free(from);
    const to = try wide(pinned_target);
    defer a.free(to);
    const flags: c.DWORD = if (durable) c.MOVEFILE_REPLACE_EXISTING | c.MOVEFILE_WRITE_THROUGH else c.MOVEFILE_REPLACE_EXISTING;
    if (c.MoveFileExW(from.ptr, to.ptr, flags) == 0) return error.AtomicReplaceFailed;
}
fn writeAtomic(path: []const u8, bytes: []const u8, comptime durable: bool) !void {
    try writeAtomicUnderRoot(null, path, bytes, durable);
}
pub fn write(path: []const u8, bytes: []const u8) !void {
    try writeAtomic(path, bytes, true);
}
pub fn writeJson(path: []const u8, value: anytype) !void {
    const bytes = try json(value);
    defer a.free(bytes);
    try write(path, bytes);
}
pub fn writeJsonUnderRoot(verified_root: []const u8, path: []const u8, value: anytype) !void {
    const bytes = try json(value);
    defer a.free(bytes);
    try writeAtomicUnderRoot(verified_root, path, bytes, true);
}
pub fn writeAtomicNoSync(path: []const u8, bytes: []const u8) !void {
    try writeAtomic(path, bytes, false);
}
pub fn writeAtomicNoSyncUnderRoot(verified_root: []const u8, path: []const u8, bytes: []const u8) !void {
    try writeAtomicUnderRoot(verified_root, path, bytes, false);
}
pub fn writeJsonNoSync(path: []const u8, value: anytype) !void {
    const bytes = try json(value);
    defer a.free(bytes);
    try writeAtomicNoSync(path, bytes);
}
pub const FileStamp = struct {
    inode: std.fs.File.INode,
    mtime: i128,
    ctime: i128,
    size: u64,

    pub fn eql(self: FileStamp, other: FileStamp) bool {
        return self.inode == other.inode and
            self.mtime == other.mtime and
            self.ctime == other.ctime and
            self.size == other.size;
    }
};
pub const FilePollCache = struct {
    pub const default_recheck_interval_ms: u64 = 1000;

    last_stamp: ?FileStamp = null,
    last_checked_ms: u64 = 0,
    recheck_interval_ms: u64 = default_recheck_interval_ms,

    pub const Status = union(enum) {
        missing,
        unchanged,
        changed: FileStamp,
    };

    pub fn reset(self: *FilePollCache) void {
        self.last_stamp = null;
        self.last_checked_ms = 0;
    }

    pub fn check(self: *FilePollCache, path: []const u8, now_ms: u64) Status {
        const stat = std.fs.cwd().statFile(path) catch {
            self.reset();
            return .missing;
        };
        const stamp = FileStamp{
            .inode = stat.inode,
            .mtime = stat.mtime,
            .ctime = stat.ctime,
            .size = stat.size,
        };
        if (self.last_stamp) |cached| {
            if (cached.eql(stamp) and now_ms >= self.last_checked_ms and (now_ms - self.last_checked_ms) < self.recheck_interval_ms) {
                return .unchanged;
            }
        }
        return .{ .changed = stamp };
    }

    pub fn commit(self: *FilePollCache, stamp: FileStamp, now_ms: u64) void {
        self.last_stamp = stamp;
        self.last_checked_ms = now_ms;
    }
};
pub fn load(path: []const u8) !std.json.Parsed(Value) {
    const bytes = try read(path);
    defer a.free(bytes);
    return parse(bytes);
}
pub fn remove(path: []const u8) void {
    std.fs.cwd().deleteFile(path) catch {};
}
pub fn option(args: []const []const u8, key: []const u8) ?[]const u8 {
    for (args, 0..) |arg, i| if (std.mem.eql(u8, arg, key) and i + 1 < args.len) return args[i + 1];
    return null;
}
pub fn flag(args: []const []const u8, key: []const u8) bool {
    for (args) |arg| {
        if (std.mem.eql(u8, arg, key)) return true;
    }
    return false;
}
pub const Process = struct {
    handle: c.HANDLE,
    pid: u32,
    pub fn close(self: *Process) void {
        if (self.handle != null) {
            _ = c.CloseHandle(self.handle);
            self.handle = null;
        }
    }
    pub fn terminateAndClose(self: *Process, grace_ms: u32) void {
        if (self.handle != null) {
            if (c.WaitForSingleObject(self.handle, grace_ms) != c.WAIT_OBJECT_0) {
                _ = c.TerminateProcess(self.handle, 1);
                _ = c.WaitForSingleObject(self.handle, 1000);
            }
            self.close();
        }
    }
};
pub fn quote(args: []const []const u8) ![]u8 {
    var text = std.ArrayList(u8).init(a);
    errdefer text.deinit();
    for (args, 0..) |arg, index| {
        if (index != 0) try text.append(' ');
        try text.append('"');
        var slashes: usize = 0;
        for (arg) |ch| {
            if (ch == '\\') {
                slashes += 1;
                continue;
            }
            try text.appendNTimes('\\', slashes * (if (ch == '"') @as(usize, 2) else 1) + @intFromBool(ch == '"'));
            slashes = 0;
            try text.append(ch);
        }
        try text.appendNTimes('\\', slashes * 2);
        try text.append('"');
    }
    return text.toOwnedSlice();
}
fn spawnWithConfinedHandles(
    token: c.HANDLE,
    app_ptr: ?[*:0]const u16,
    cmd_w: [:0]u16,
    file: c.HANDLE,
    attrs: *c.SECURITY_ATTRIBUTES,
) !Process {
    var extended = std.mem.zeroes(c.STARTUPINFOEXW);
    extended.StartupInfo.cb = @sizeOf(c.STARTUPINFOEXW);
    const startup = &extended.StartupInfo;
    var info = std.mem.zeroes(c.PROCESS_INFORMATION);
    const nul = try wide("NUL");
    defer a.free(nul);
    const input = c.CreateFileW(nul.ptr, c.GENERIC_READ, c.FILE_SHARE_READ | c.FILE_SHARE_WRITE, attrs, c.OPEN_EXISTING, 0, null);
    if (input == c.INVALID_HANDLE_VALUE) return error.ChildInput;
    defer _ = c.CloseHandle(input);
    // Only these two handles belong to this child. Inheriting a caller's
    // redirected pipe keeps a short-lived desktop control request open for
    // the entire detached backend lifetime.
    var attribute_bytes: usize = 0;
    _ = c.InitializeProcThreadAttributeList(null, 1, 0, &attribute_bytes);
    const attribute_storage = try a.alignedAlloc(u8, @alignOf(usize), attribute_bytes);
    defer a.free(attribute_storage);
    extended.lpAttributeList = @ptrCast(attribute_storage.ptr);
    if (c.InitializeProcThreadAttributeList(extended.lpAttributeList, 1, 0, &attribute_bytes) == 0) return error.ChildAttributes;
    defer c.DeleteProcThreadAttributeList(extended.lpAttributeList);
    var handles = [_]c.HANDLE{ input, file };
    if (c.UpdateProcThreadAttribute(extended.lpAttributeList, 0, c.PROC_THREAD_ATTRIBUTE_HANDLE_LIST, @ptrCast(&handles), @sizeOf(@TypeOf(handles)), null, null) == 0) return error.ChildAttributes;
    startup.dwFlags = c.STARTF_USESTDHANDLES;
    startup.hStdInput = input;
    startup.hStdOutput = file;
    startup.hStdError = file;
    const creation_flags: c.DWORD = c.CREATE_NO_WINDOW | c.EXTENDED_STARTUPINFO_PRESENT;
    const spawned = if (token != null)
        c.CreateProcessAsUserW(token, app_ptr, cmd_w.ptr, null, null, 1, creation_flags, null, null, startup, &info)
    else
        c.CreateProcessW(app_ptr, cmd_w.ptr, null, null, 1, creation_flags, null, null, startup, &info);
    if (spawned == 0) return error.ChildSpawn;
    _ = c.CloseHandle(info.hThread);
    return .{ .handle = info.hProcess, .pid = info.dwProcessId };
}
fn openChildLogHandle(log: ?[]const u8, attrs: *c.SECURITY_ATTRIBUTES, required_root: ?[]const u8) !c.HANDLE {
    if (log) |log_path| {
        if (std.fs.path.dirname(log_path)) |parent| {
            if (module_guard.isWindowsDriveAbsolute(parent)) {
                const clean_parent = try module_guard.ensureDirNoReparse(a, parent, required_root);
                a.free(clean_parent);
            } else if (required_root != null) {
                return error.UntrustedRuntimePath;
            }
        }
        const verified = module_guard.openFileNoReparse(
            a,
            log_path,
            module_guard.win.GENERIC_WRITE,
            module_guard.win.FILE_SHARE_READ | module_guard.win.FILE_SHARE_WRITE,
            attrs,
            module_guard.win.OPEN_ALWAYS,
            module_guard.win.FILE_ATTRIBUTE_NORMAL,
            required_root,
        ) catch |err| switch (err) {
            error.ReparsePointRejected, error.UntrustedRuntimePath, error.InvalidDesktopPlaybackPath => return err,
            else => return error.ChildLog,
        };
        errdefer module_guard.closeHandle(verified);
        try module_guard.rejectHardLinkedHandle(verified);
        module_guard.truncateHandle(verified) catch return error.ChildLog;
        return @ptrCast(verified);
    }
    const logW = try wide("NUL");
    defer a.free(logW);
    const nul_out = c.CreateFileW(logW.ptr, c.GENERIC_WRITE, c.FILE_SHARE_READ | c.FILE_SHARE_WRITE, attrs, c.OPEN_EXISTING, c.FILE_ATTRIBUTE_NORMAL, null);
    if (nul_out == c.INVALID_HANDLE_VALUE) return error.ChildLog;
    return nul_out;
}
pub fn spawnLogUnderRoot(args: []const []const u8, log: ?[]const u8, required_root: ?[]const u8) !Process {
    if (args.len == 0) return error.ChildSpawn;
    const explicit_app = module_guard.isWindowsDriveAbsolute(args[0]);
    if (!explicit_app and module_guard.isProcessElevated()) return error.UntrustedExecutablePath;
    const app_w = if (explicit_app) try wide(args[0]) else null;
    defer if (app_w) |val| a.free(val);
    const command = try quote(args);
    defer a.free(command);
    const w = try wide(command);
    defer a.free(w);
    var attrs = std.mem.zeroes(c.SECURITY_ATTRIBUTES);
    attrs.nLength = @sizeOf(c.SECURITY_ATTRIBUTES);
    attrs.bInheritHandle = 1;
    const file = try openChildLogHandle(log, &attrs, required_root);
    defer _ = c.CloseHandle(file);
    const app_ptr: ?[*:0]const u16 = if (app_w) |val| val.ptr else null;
    return spawnWithConfinedHandles(null, app_ptr, w, file, &attrs);
}
pub fn spawnLog(args: []const []const u8, log: ?[]const u8) !Process {
    return spawnLogUnderRoot(args, log, null);
}
pub fn spawn(args: []const []const u8) !Process {
    return spawnLog(args, null);
}
pub fn createDeElevatedToken() !c.HANDLE {
    var current_token: c.HANDLE = null;
    if (c.OpenProcessToken(
        c.GetCurrentProcess(),
        c.TOKEN_DUPLICATE | c.TOKEN_QUERY | c.TOKEN_ASSIGN_PRIMARY | c.TOKEN_ADJUST_DEFAULT,
        &current_token,
    ) == 0 or current_token == null) return error.DeElevationUnavailable;
    defer _ = c.CloseHandle(current_token);

    // BUILTIN\Administrators (S-1-5-32-544) disabled as deny-only in the child token.
    var nt_authority = c.SID_IDENTIFIER_AUTHORITY{ .Value = .{ 0, 0, 0, 0, 0, 5 } };
    var admin_sid: c.PSID = null;
    if (c.AllocateAndInitializeSid(&nt_authority, 2, 32, 544, 0, 0, 0, 0, 0, 0, &admin_sid) == 0 or admin_sid == null)
        return error.DeElevationUnavailable;
    defer _ = c.FreeSid(admin_sid);

    var disable_sids = [_]c.SID_AND_ATTRIBUTES{.{
        .Sid = admin_sid,
        .Attributes = 0,
    }};
    var restricted: c.HANDLE = null;
    if (c.CreateRestrictedToken(current_token, c.DISABLE_MAX_PRIVILEGE, 1, &disable_sids, 0, null, 0, null, &restricted) == 0 or restricted == null)
        return error.DeElevationUnavailable;
    errdefer _ = c.CloseHandle(restricted);

    // Lower token integrity level to Medium IL (S-1-16-8192).
    var mandatory_authority = c.SID_IDENTIFIER_AUTHORITY{ .Value = .{ 0, 0, 0, 0, 0, 16 } };
    var medium_sid: c.PSID = null;
    if (c.AllocateAndInitializeSid(&mandatory_authority, 1, 0x00002000, 0, 0, 0, 0, 0, 0, 0, &medium_sid) == 0 or medium_sid == null)
        return error.DeElevationUnavailable;
    defer _ = c.FreeSid(medium_sid);

    var label = c.TOKEN_MANDATORY_LABEL{
        .Label = .{
            .Sid = medium_sid,
            .Attributes = c.SE_GROUP_INTEGRITY,
        },
    };
    if (c.SetTokenInformation(
        restricted,
        c.TokenIntegrityLevel,
        &label,
        @as(u32, @sizeOf(c.TOKEN_MANDATORY_LABEL)) + c.GetLengthSid(medium_sid),
    ) == 0) return error.DeElevationUnavailable;

    // On non-split elevated tokens (e.g. CI runneradmin or built-in Administrator),
    // TokenOwner is BUILTIN\Administrators and TokenDefaultDacl only grants
    // Administrators and SYSTEM. Once BUILTIN\Administrators is marked deny-only,
    // reset TokenOwner to TokenUser and grant TokenUser + SYSTEM in TokenDefaultDacl
    // so the Medium-IL child can access its own kernel objects and sockets.
    var user_buf: [256]u8 align(@alignOf(c.TOKEN_USER)) = undefined;
    var user_len: u32 = 0;
    if (c.GetTokenInformation(restricted, c.TokenUser, &user_buf, @intCast(user_buf.len), &user_len) != 0) {
        const token_user: *const c.TOKEN_USER = @ptrCast(&user_buf);
        if (token_user.User.Sid != null) {
            var owner = c.TOKEN_OWNER{ .Owner = token_user.User.Sid };
            _ = c.SetTokenInformation(restricted, c.TokenOwner, &owner, @sizeOf(c.TOKEN_OWNER));

            var system_sid: c.PSID = null;
            if (c.AllocateAndInitializeSid(&nt_authority, 1, 18, 0, 0, 0, 0, 0, 0, 0, &system_sid) != 0 and system_sid != null) {
                defer _ = c.FreeSid(system_sid);
                var acl_buf: [512]u8 align(@alignOf(c.ACL)) = undefined;
                const dacl: c.PACL = @ptrCast(&acl_buf);
                if (c.InitializeAcl(dacl, @intCast(acl_buf.len), c.ACL_REVISION) != 0 and
                    c.AddAccessAllowedAce(dacl, c.ACL_REVISION, c.GENERIC_ALL, token_user.User.Sid) != 0 and
                    c.AddAccessAllowedAce(dacl, c.ACL_REVISION, c.GENERIC_ALL, system_sid) != 0)
                {
                    var default_dacl = c.TOKEN_DEFAULT_DACL{ .DefaultDacl = dacl };
                    _ = c.SetTokenInformation(restricted, c.TokenDefaultDacl, &default_dacl, @sizeOf(c.TOKEN_DEFAULT_DACL));
                }
            }
        }
    }

    return restricted;
}
fn spawnLogWithRestrictedToken(token: c.HANDLE, args: []const []const u8, log: ?[]const u8, required_root: ?[]const u8) !Process {
    const app_w = try wide(args[0]);
    defer a.free(app_w);
    const command = try quote(args);
    defer a.free(command);
    const cmd_w = try wide(command);
    defer a.free(cmd_w);
    var attrs = std.mem.zeroes(c.SECURITY_ATTRIBUTES);
    attrs.nLength = @sizeOf(c.SECURITY_ATTRIBUTES);
    attrs.bInheritHandle = 1;
    const file = try openChildLogHandle(log, &attrs, required_root);
    defer _ = c.CloseHandle(file);
    return spawnWithConfinedHandles(token, app_w.ptr, cmd_w, file, &attrs);
}
fn spawnDeElevatedViaShell(args: []const []const u8) !Process {
    var shell_pid: u32 = 0;
    const shell_wnd = c.GetShellWindow();
    if (shell_wnd == null) return error.DeElevationUnavailable;
    _ = c.GetWindowThreadProcessId(shell_wnd, &shell_pid);
    if (shell_pid == 0) return error.DeElevationUnavailable;
    const shell = c.OpenProcess(c.PROCESS_QUERY_LIMITED_INFORMATION, 0, shell_pid) orelse return error.DeElevationUnavailable;
    defer _ = c.CloseHandle(shell);
    var shell_token: c.HANDLE = null;
    if (c.OpenProcessToken(shell, c.TOKEN_QUERY | c.TOKEN_DUPLICATE, &shell_token) == 0 or shell_token == null)
        return error.DeElevationUnavailable;
    defer _ = c.CloseHandle(shell_token);
    var elevation = std.mem.zeroes(c.TOKEN_ELEVATION);
    var elevation_len: u32 = 0;
    if (c.GetTokenInformation(shell_token, c.TokenElevation, &elevation, @sizeOf(c.TOKEN_ELEVATION), &elevation_len) == 0 or
        elevation.TokenIsElevated != 0)
        return error.DeElevationUnavailable;
    var primary: c.HANDLE = null;
    if (c.DuplicateTokenEx(shell_token, c.MAXIMUM_ALLOWED, null, c.SecurityImpersonation, c.TokenPrimary, &primary) == 0 or primary == null)
        return error.DeElevationUnavailable;
    defer _ = c.CloseHandle(primary);
    const exe_w = try wide(args[0]);
    defer a.free(exe_w);
    const command = try quote(args);
    defer a.free(command);
    const cmd_w = try wide(command);
    defer a.free(cmd_w);
    var startup = std.mem.zeroes(c.STARTUPINFOW);
    startup.cb = @sizeOf(c.STARTUPINFOW);
    const desktop = try wide("winsta0\\default");
    defer a.free(desktop);
    startup.lpDesktop = desktop.ptr;
    var info = std.mem.zeroes(c.PROCESS_INFORMATION);
    if (c.CreateProcessWithTokenW(primary, 0, exe_w.ptr, cmd_w.ptr, c.CREATE_NO_WINDOW, null, null, &startup, &info) == 0)
        return error.ChildSpawn;
    _ = c.CloseHandle(info.hThread);
    return .{ .handle = info.hProcess, .pid = info.dwProcessId };
}
/// Spawns a helper process without inheriting Administrator privileges.
/// Uses a restricted Medium-IL primary token with `CreateProcessAsUserW` so
/// de-elevation works in both interactive desktops and headless/elevated CI
/// sessions (where `GetShellWindow()` is NULL) while preserving inherited
/// `log` redirection (`hStdOutput`/`hStdError`). Falls back to the non-elevated
/// Explorer shell token only when `log == null`. Fails closed if de-elevation
/// is unavailable when elevated.
pub fn spawnLogDeElevatedUnderRoot(args: []const []const u8, log: ?[]const u8, required_root: ?[]const u8) !Process {
    if (args.len == 0) return error.ChildSpawn;
    if (!module_guard.isProcessElevated()) return spawnLogUnderRoot(args, log, required_root);
    if (!module_guard.isWindowsDriveAbsolute(args[0])) return error.UntrustedExecutablePath;
    if (createDeElevatedToken()) |restricted| {
        defer _ = c.CloseHandle(restricted);
        if (spawnLogWithRestrictedToken(restricted, args, log, required_root)) |proc| {
            return proc;
        } else |err| {
            if (log != null) return err;
        }
    } else |err| {
        if (log != null) return err;
    }
    return spawnDeElevatedViaShell(args);
}
pub fn spawnLogDeElevated(args: []const []const u8, log: ?[]const u8) !Process {
    return spawnLogDeElevatedUnderRoot(args, log, null);
}
pub fn done(child: *Process) !?u32 {
    if (c.WaitForSingleObject(child.handle, 0) != c.WAIT_OBJECT_0) return null;
    var code: u32 = 0;
    if (c.GetExitCodeProcess(child.handle, &code) == 0) return error.ChildExitCode;
    return code;
}
pub fn run(args: []const []const u8) ![]u8 {
    const elevated = module_guard.isProcessElevated();
    const tmpDir = if (elevated)
        try module_guard.resolveElevatedRuntimeHome(a, null)
    else
        try std.process.getEnvVarOwned(a, "TEMP");
    defer a.free(tmpDir);
    var nonce: [16]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    const path = try fmt("{s}\\nsp-zig-{s}.log", .{ tmpDir, std.fmt.fmtSliceHexLower(&nonce) });
    defer a.free(path);
    defer remove(path);
    const required_root: ?[]const u8 = if (elevated) tmpDir else null;
    var child = try spawnLogUnderRoot(args, path, required_root);
    defer child.close();
    if (c.WaitForSingleObject(child.handle, 40000) != c.WAIT_OBJECT_0) {
        child.terminateAndClose(500);
        return error.ChildTimeout;
    }
    if ((try done(&child)).? != 0) {
        const failure = read(path) catch null;
        if (failure) |bytes| {
            defer a.free(bytes);
            std.debug.print("Native child failed: {s}\n", .{bytes});
        }
        return error.ChildFailed;
    }
    return read(path);
}
pub const ProcessHandleOpen = union(enum) {
    opened: c.HANDLE,
    failed: u32,
};
pub fn openProcessForObservationRaw(pid: u32) ProcessHandleOpen {
    const h = c.OpenProcess(c.PROCESS_QUERY_LIMITED_INFORMATION | c.SYNCHRONIZE, 0, pid);
    if (h == null) return .{ .failed = c.GetLastError() };
    return .{ .opened = h };
}
pub fn openProcessForObservation(pid: u32) !?c.HANDLE {
    return switch (openProcessForObservationRaw(pid)) {
        .opened => |h| h,
        .failed => |os_error| if (os_error == c.ERROR_INVALID_PARAMETER) null else error.ProcessAccessDenied,
    };
}
pub fn processCreationTime(handle: c.HANDLE) !u64 {
    var created: c.FILETIME = undefined;
    var exited: c.FILETIME = undefined;
    var kernel: c.FILETIME = undefined;
    var user: c.FILETIME = undefined;
    if (c.GetProcessTimes(handle, &created, &exited, &kernel, &user) == 0) return error.ProcessIdentityFailed;
    return (@as(u64, created.dwHighDateTime) << 32) | created.dwLowDateTime;
}
pub const ProcessHandleProbe = union(enum) {
    alive: u64,
    exited,
    wait_failed: u32,
    query_failed: u32,
};
pub fn probeProcessHandle(handle: c.HANDLE) ProcessHandleProbe {
    const wait = c.WaitForSingleObject(handle, 0);
    if (wait == c.WAIT_OBJECT_0) return .exited;
    if (wait != c.WAIT_TIMEOUT) return .{ .wait_failed = c.GetLastError() };
    const created = processCreationTime(handle) catch return .{ .query_failed = c.GetLastError() };
    return .{ .alive = created };
}
pub fn processIdentity(pid: u32) !?u64 {
    const h = (try openProcessForObservation(pid)) orelse return null;
    defer _ = c.CloseHandle(h);
    // A reaped process object can retain its PID while another handle is open.
    // It is not a running owner/Hook target merely because OpenProcess works.
    return switch (probeProcessHandle(h)) {
        .alive => |created| created,
        .exited => null,
        .wait_failed, .query_failed => error.ProcessIdentityFailed,
    };
}
pub fn inspectProcessIdentity(pid: u32) !?u64 {
    return processIdentity(pid) catch |err| {
        if (err != error.ProcessAccessDenied) return err;
        // Explorer-launched elevated programs normally inherit SeDebugPrivilege
        // disabled. Enable it before retrying audiodg access, not afterwards.
        try debugPrivilege();
        return processIdentity(pid);
    };
}
pub fn debugPrivilege() !void {
    var token: c.HANDLE = null;
    if (c.OpenProcessToken(c.GetCurrentProcess(), c.TOKEN_ADJUST_PRIVILEGES | c.TOKEN_QUERY, &token) == 0) return error.TokenAccess;
    defer _ = c.CloseHandle(token);
    var privileges = std.mem.zeroes(c.TOKEN_PRIVILEGES);
    privileges.PrivilegeCount = 1;
    const name = try wide("SeDebugPrivilege");
    defer a.free(name);
    if (c.LookupPrivilegeValueW(null, name.ptr, &privileges.Privileges[0].Luid) == 0) return error.PrivilegeLookup;
    privileges.Privileges[0].Attributes = c.SE_PRIVILEGE_ENABLED;
    if (c.AdjustTokenPrivileges(token, 0, &privileges, @sizeOf(c.TOKEN_PRIVILEGES), null, null) == 0 or c.GetLastError() != 0) return error.PrivilegeUnavailable;
}
pub fn audioPid() !u32 {
    const snap = c.CreateToolhelp32Snapshot(c.TH32CS_SNAPPROCESS, 0);
    if (snap == c.INVALID_HANDLE_VALUE) return error.ProcessInventory;
    defer _ = c.CloseHandle(snap);
    var entry = std.mem.zeroes(c.PROCESSENTRY32W);
    entry.dwSize = @sizeOf(c.PROCESSENTRY32W);
    var more = c.Process32FirstW(snap, &entry);
    var pid: u32 = 0;
    while (more != 0) : (more = c.Process32NextW(snap, &entry)) {
        const name = try std.unicode.utf16LeToUtf8Alloc(a, std.mem.sliceTo(&entry.szExeFile, 0));
        defer a.free(name);
        if (std.ascii.eqlIgnoreCase(name, "audiodg.exe")) {
            if (pid != 0) return error.MultipleAudioHosts;
            pid = entry.th32ProcessID;
        }
    }
    if (pid == 0) return error.NoAudioHost;
    return pid;
}
pub const Modules = struct {
    names: std.ArrayList([]u8),
    pub fn deinit(self: *Modules) void {
        for (self.names.items) |name| a.free(name);
        self.names.deinit();
    }
    pub fn has(self: *Modules, name: []const u8) bool {
        for (self.names.items) |item| {
            if (std.ascii.eqlIgnoreCase(item, name)) return true;
        }
        return false;
    }
};
pub fn modules(pid: u32) !Modules {
    const snap = c.CreateToolhelp32Snapshot(c.TH32CS_SNAPMODULE | c.TH32CS_SNAPMODULE32, pid);
    if (snap == c.INVALID_HANDLE_VALUE) return error.ModuleInventory;
    defer _ = c.CloseHandle(snap);
    var result = Modules{ .names = std.ArrayList([]u8).init(a) };
    errdefer result.deinit();
    var entry = std.mem.zeroes(c.MODULEENTRY32W);
    entry.dwSize = @sizeOf(c.MODULEENTRY32W);
    var more = c.Module32FirstW(snap, &entry);
    if (more == 0) return error.ModuleInventory;
    while (more != 0) : (more = c.Module32NextW(snap, &entry)) try result.names.append(try std.unicode.utf16LeToUtf8Alloc(a, std.mem.sliceTo(&entry.szModule, 0)));
    return result;
}
pub fn checkModules(pid: u32) !bool {
    var inventory = try modules(pid);
    defer inventory.deinit();
    for (inventory.names.items) |name| {
        const lower = try std.ascii.allocLowerString(a, name);
        defer a.free(lower);
        for ([_][]const u8{ "frida", "gum-js", "quickjs", "v8" }) |part| if (std.mem.indexOf(u8, lower, part) != null) return error.RuntimeAlreadyPresent;
    }
    return inventory.has("nsp_native_hook.dll");
}
pub fn checkTarget(pid: u32) !u64 {
    try debugPrivilege();
    const h = c.OpenProcess(0x43a, 0, pid);
    if (h == null) return error.ProcessAccessDenied;
    defer _ = c.CloseHandle(h);
    var protection: u32 = 0;
    if (c.GetProcessInformation(h, 7, &protection, 4) == 0 or protection != 0xfffffffe) return error.ProtectedTarget;
    var path: [32768]u16 = undefined;
    var count: u32 = path.len;
    if (c.QueryFullProcessImageNameW(h, 0, &path, &count) == 0) return error.TargetImage;
    const name = try std.unicode.utf16LeToUtf8Alloc(a, path[0..count]);
    defer a.free(name);
    var system: [32768]u16 = undefined;
    const size = c.GetSystemDirectoryW(&system, system.len);
    const sys = try std.unicode.utf16LeToUtf8Alloc(a, system[0..size]);
    defer a.free(sys);
    const expected = try join(&.{ sys, "audiodg.exe" });
    defer a.free(expected);
    if (!std.ascii.eqlIgnoreCase(name, expected)) return error.TargetImage;
    // Build identity is no longer asserted here. The resolved capture profile
    // owns the anchor (entry RVA, prologue, vtables, descriptor offsets) and the
    // hook refuses to install without a usable layout, so an unknown build fails
    // closed at that point instead of being admitted or rejected by a file hash.
    return (try processIdentity(pid)) orelse error.TargetExited;
}
pub fn symbol(comptime T: type, lib: *std.DynLib, name: [:0]const u8) !T {
    return lib.lookup(T, name) orelse {
        std.debug.print("Missing native export: {s}\n", .{name});
        return error.MissingNativeExport;
    };
}
pub fn library(path: []const u8) !std.DynLib {
    // Verify canonical final path stays inside the install root and satisfies
    // Administrator/SYSTEM ACL checks before loading any native module.
    const verified = try module_guard.verifyModulePath(a, path);
    defer a.free(verified);
    const w = try wide(verified);
    defer a.free(w);
    // Match ctypes' dependency lookup: bundled libunwind beside the Rust DLL,
    // plus Windows default directories; never search the working directory.
    const handle = c.LoadLibraryExW(w.ptr, null, 0x1100) orelse {
        std.debug.print("LoadLibraryExW {s}: Win32={d}\n", .{ verified, c.GetLastError() });
        return error.NativeLibraryLoad;
    };
    return .{ .inner = .{ .dll = @ptrCast(handle) } };
}
pub fn line(stream: std.net.Stream, limit: usize) ![]u8 {
    var bytes = std.ArrayList(u8).init(a);
    errdefer bytes.deinit();
    while (bytes.items.len < limit) {
        var ch: [1]u8 = undefined;
        if (try stream.read(&ch) == 0) return error.EndOfStream;
        if (ch[0] == '\n') return bytes.toOwnedSlice();
        try bytes.append(ch[0]);
    }
    return error.LineTooLong;
}

fn runCmdForTest(allocator: std.mem.Allocator, argv: []const []const u8) !bool {
    const result = try std.process.Child.run(.{
        .allocator = allocator,
        .argv = argv,
    });
    defer allocator.free(result.stdout);
    defer allocator.free(result.stderr);
    return switch (result.term) {
        .Exited => |code| code == 0,
        else => false,
    };
}

test "spawnLogDeElevated rejects NTFS junctions, file symlinks, and hard links and enforces root confinement" {
    if (@import("builtin").os.tag != .windows) return;
    const alloc = std.testing.allocator;
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();

    var system: [32768]u16 = undefined;
    const size = c.GetSystemDirectoryW(&system, system.len);
    try std.testing.expect(size > 0 and size < system.len);
    const sys = try std.unicode.utf16LeToUtf8Alloc(alloc, system[0..size]);
    defer alloc.free(sys);
    const cmd_exe = try std.fs.path.join(alloc, &.{ sys, "cmd.exe" });
    defer alloc.free(cmd_exe);
    const hostname_exe = try std.fs.path.join(alloc, &.{ sys, "hostname.exe" });
    defer alloc.free(hostname_exe);

    const base_path = try tmp.dir.realpathAlloc(alloc, ".");
    defer alloc.free(base_path);

    try tmp.dir.makePath("real-target");
    try tmp.dir.writeFile(.{ .sub_path = "real-target/canary.log", .data = "canary-untouched" });
    const target_dir = try tmp.dir.realpathAlloc(alloc, "real-target");
    defer alloc.free(target_dir);
    const canary_path = try tmp.dir.realpathAlloc(alloc, "real-target/canary.log");
    defer alloc.free(canary_path);

    // 1. NTFS directory junction at the log parent must be rejected with error.ReparsePointRejected.
    const junction_dir = try std.fmt.allocPrint(alloc, "{s}\\junction-dir", .{base_path});
    defer alloc.free(junction_dir);
    try std.testing.expect(try runCmdForTest(alloc, &.{ cmd_exe, "/c", "mklink", "/J", junction_dir, target_dir }));
    const through_junction = try std.fmt.allocPrint(alloc, "{s}\\canary.log", .{junction_dir});
    defer alloc.free(through_junction);
    try std.testing.expectError(
        error.ReparsePointRejected,
        spawnLogDeElevated(&.{ cmd_exe, "/c", "echo", "compromised" }, through_junction),
    );
    const after_junction = try std.fs.cwd().readFileAlloc(alloc, canary_path, 4096);
    defer alloc.free(after_junction);
    try std.testing.expectEqualStrings("canary-untouched", after_junction);

    // 2. File symlink at the log path must be rejected with error.ReparsePointRejected.
    const symlink_log = try std.fmt.allocPrint(alloc, "{s}\\symlink.log", .{base_path});
    defer alloc.free(symlink_log);
    const symlink_created = try runCmdForTest(alloc, &.{ cmd_exe, "/c", "mklink", symlink_log, canary_path });
    if (module_guard.isProcessElevated()) {
        try std.testing.expect(symlink_created);
    }
    if (symlink_created) {
        try std.testing.expectError(
            error.ReparsePointRejected,
            spawnLogDeElevated(&.{ cmd_exe, "/c", "echo", "compromised" }, symlink_log),
        );
        const after_symlink = try std.fs.cwd().readFileAlloc(alloc, canary_path, 4096);
        defer alloc.free(after_symlink);
        try std.testing.expectEqualStrings("canary-untouched", after_symlink);
    }

    // 3. Hard link at the log path must be rejected with error.HardLinkRejected without truncating the target.
    const hardlink_log = try std.fmt.allocPrint(alloc, "{s}\\hardlink.log", .{base_path});
    defer alloc.free(hardlink_log);
    try std.testing.expect(try runCmdForTest(alloc, &.{ cmd_exe, "/c", "mklink", "/H", hardlink_log, canary_path }));
    try std.testing.expectError(
        error.HardLinkRejected,
        spawnLogDeElevated(&.{hostname_exe}, hardlink_log),
    );
    const after_hardlink = try std.fs.cwd().readFileAlloc(alloc, canary_path, 4096);
    defer alloc.free(after_hardlink);
    try std.testing.expectEqualStrings("canary-untouched", after_hardlink);

    // 4. Log path outside required_root must be rejected with error.UntrustedRuntimePath.
    try tmp.dir.makePath("confined");
    const confined_dir = try tmp.dir.realpathAlloc(alloc, "confined");
    defer alloc.free(confined_dir);
    const outside_log = try std.fmt.allocPrint(alloc, "{s}\\outside.log", .{base_path});
    defer alloc.free(outside_log);
    try std.testing.expectError(
        error.UntrustedRuntimePath,
        spawnLogDeElevatedUnderRoot(&.{hostname_exe}, outside_log, confined_dir),
    );

    // 5. log == null must continue redirecting stdout/stderr to NUL without drive-path checks.
    var nul_child = try spawnLogDeElevated(&.{hostname_exe}, null);
    defer nul_child.close();
    try std.testing.expect(c.WaitForSingleObject(nul_child.handle, 10_000) == c.WAIT_OBJECT_0);
    try std.testing.expectEqual(@as(?u32, 0), try done(&nul_child));
}

test "shared process identity helpers open, probe, and read creation time consistently" {
    if (@import("builtin").os.tag != .windows) return;
    const pid = c.GetCurrentProcessId();
    const expected = try processCreationTime(c.GetCurrentProcess());
    try std.testing.expect(expected != 0);
    try std.testing.expectEqual(@as(?u64, expected), try processIdentity(pid));

    const handle = (try openProcessForObservation(pid)) orelse return error.TestUnexpectedResult;
    defer _ = c.CloseHandle(handle);
    try std.testing.expectEqual(expected, try processCreationTime(handle));
    switch (probeProcessHandle(handle)) {
        .alive => |observed| try std.testing.expectEqual(expected, observed),
        else => return error.TestUnexpectedResult,
    }

    switch (openProcessForObservationRaw(0)) {
        .failed => |os_error| try std.testing.expectEqual(@as(u32, c.ERROR_INVALID_PARAMETER), os_error),
        .opened => |h| {
            _ = c.CloseHandle(h);
            return error.TestUnexpectedResult;
        },
    }
    try std.testing.expectEqual(@as(?c.HANDLE, null), try openProcessForObservation(0));

    try std.testing.expectError(error.ProcessIdentityFailed, processCreationTime(null));
    switch (probeProcessHandle(null)) {
        .wait_failed => |os_error| try std.testing.expect(os_error != 0),
        else => return error.TestUnexpectedResult,
    }

    var system: [32768]u16 = undefined;
    const size = c.GetSystemDirectoryW(&system, system.len);
    try std.testing.expect(size > 0 and size < system.len);
    const sys = try std.unicode.utf16LeToUtf8Alloc(std.testing.allocator, system[0..size]);
    defer std.testing.allocator.free(sys);
    const hostname_exe = try std.fs.path.join(std.testing.allocator, &.{ sys, "hostname.exe" });
    defer std.testing.allocator.free(hostname_exe);

    var child = try spawn(&.{hostname_exe});
    defer child.close();
    try std.testing.expectEqual(c.WAIT_OBJECT_0, c.WaitForSingleObject(child.handle, 10_000));
    try std.testing.expect((try processCreationTime(child.handle)) != 0);
    try std.testing.expectEqual(ProcessHandleProbe.exited, probeProcessHandle(child.handle));
}
