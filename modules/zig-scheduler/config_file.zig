// Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Cross-process publication of configuration files, independent of active sessions.
const std = @import("std");
const u = @import("common.zig");
const module_guard = @import("module_guard.zig");
const c = u.c;

// Keep the existing lock name so older editors still coordinate with us.
pub const WriteLock = struct {
    handle: c.HANDLE,

    pub fn acquire(path: []const u8) !WriteLock {
        const parent = std.fs.path.dirname(path) orelse return error.InvalidConfigPath;
        if (module_guard.isWindowsDriveAbsolute(parent)) {
            const clean = try module_guard.ensureDirNoReparse(u.a, parent, null);
            u.a.free(clean);
        } else {
            try std.fs.cwd().makePath(parent);
        }
        const name = try u.fmt("{s}.web.lock", .{path});
        defer u.a.free(name);
        return acquirePath(name);
    }

    pub fn acquirePath(lock_path: []const u8) !WriteLock {
        const parent = std.fs.path.dirname(lock_path) orelse return error.InvalidConfigPath;
        if (module_guard.isWindowsDriveAbsolute(parent)) {
            const clean = try module_guard.ensureDirNoReparse(u.a, parent, null);
            u.a.free(clean);
        } else {
            try std.fs.cwd().makePath(parent);
        }
        const verified = module_guard.openFileNoReparse(
            u.a,
            lock_path,
            module_guard.win.GENERIC_WRITE,
            0,
            null,
            module_guard.win.OPEN_ALWAYS,
            module_guard.win.FILE_ATTRIBUTE_NORMAL,
            null,
        ) catch |err| switch (err) {
            error.ReparsePointRejected, error.UntrustedRuntimePath, error.InvalidDesktopPlaybackPath => return err,
            else => return error.ConfigurationBusy,
        };
        return .{ .handle = @ptrCast(verified) };
    }

    pub fn release(self: WriteLock) void {
        _ = c.CloseHandle(self.handle);
    }
};

/// A concurrent save wins even if it arrives after the initial existence check.
pub fn publishIfMissing(path: []const u8, bytes: []const u8) !void {
    if (std.fs.path.dirname(path)) |parent| {
        if (module_guard.isWindowsDriveAbsolute(parent)) {
            const clean = try module_guard.ensureDirNoReparse(u.a, parent, null);
            u.a.free(clean);
        } else {
            try std.fs.cwd().makePath(parent);
        }
    }
    if (module_guard.isWindowsDriveAbsolute(path)) {
        try module_guard.rejectExistingReparsePoint(u.a, path, null);
    }
    var nonce: [8]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    const temp = try u.fmt("{s}.init-{s}", .{ path, std.fmt.fmtSliceHexLower(&nonce) });
    defer u.a.free(temp);
    defer u.remove(temp);
    if (module_guard.isWindowsDriveAbsolute(temp)) {
        const handle = try module_guard.openFileNoReparse(
            u.a,
            temp,
            module_guard.win.GENERIC_WRITE,
            0,
            null,
            module_guard.win.CREATE_NEW,
            module_guard.win.FILE_ATTRIBUTE_NORMAL,
            null,
        );
        {
            errdefer module_guard.closeHandle(handle);
            try module_guard.writeAllHandle(handle, bytes, true);
        }
        module_guard.closeHandle(handle);
    } else {
        const file = try std.fs.cwd().createFile(temp, .{ .exclusive = true });
        {
            errdefer file.close();
            try file.writeAll(bytes);
            try file.sync();
        }
        file.close();
    }
    if (module_guard.isWindowsDriveAbsolute(path)) {
        try module_guard.rejectExistingReparsePoint(u.a, path, null);
    }
    const from = try u.wide(temp);
    defer u.a.free(from);
    const to = try u.wide(path);
    defer u.a.free(to);
    if (c.MoveFileExW(from.ptr, to.ptr, c.MOVEFILE_WRITE_THROUGH) == 0) {
        const code = c.GetLastError();
        if (code != c.ERROR_FILE_EXISTS and code != c.ERROR_ALREADY_EXISTS) return error.ConfigInitializationFailed;
    }
}
