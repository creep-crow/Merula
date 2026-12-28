//! Read-only preflight for user-selected LSAC data. Keep the binary contract
//! in sync with Filters::load in modules/lsac-adapter/src/lib.rs.
const std = @import("std");
const u = @import("common.zig");
const guard = @import("module_guard.zig");
const c = u.c;
const header_bytes = 24;
const paths = 2 * 12;
const max_bytes = header_bytes + paths * 4096 * @sizeOf(f32);

fn word(data: []const u8, offset: usize) u32 {
    return std.mem.readInt(u32, data[offset..][0..4], .little);
}

fn valid(data: []const u8) bool {
    if (data.len < header_bytes or !std.mem.eql(u8, data[0..8], "NSPNBF01")) return false;
    const taps: usize = word(data, 16);
    if (word(data, 8) != 48000 or word(data, 12) != 12 or word(data, 20) != 0 or
        taps < 32 or taps > 4096 or data.len != header_bytes + paths * taps * @sizeOf(f32)) return false;
    for (0..paths) |channel| {
        var sum: f32 = 0;
        for (0..taps) |tap| {
            const coefficient: f32 = @bitCast(word(data, header_bytes + (channel * taps + tap) * @sizeOf(f32)));
            if (!std.math.isFinite(coefficient)) return false;
            sum += @abs(coefficient);
        }
        if (sum > 32) return false;
    }
    return true;
}

/// A tray request may arrive on an elevated process. Never use its full
/// token to inspect a selected data file or replace an existing thread token.
fn restrictThread() !bool {
    if (!guard.isProcessElevated()) return false;
    var existing: c.HANDLE = null;
    if (c.OpenThreadToken(c.GetCurrentThread(), c.TOKEN_QUERY, c.TRUE, &existing) != 0) {
        _ = c.CloseHandle(existing);
        return error.DeElevationUnavailable;
    }
    if (c.GetLastError() != c.ERROR_NO_TOKEN) return error.DeElevationUnavailable;
    const restricted = try u.createDeElevatedToken();
    defer _ = c.CloseHandle(restricted);
    if (c.ImpersonateLoggedOnUser(restricted) == 0) return error.DeElevationUnavailable;
    return true;
}

const LocalData = struct { file: std.fs.File, bytes: []u8 };

fn readLocal(path: []const u8, limit: usize) !LocalData {
    // Match the local path checks for SOFA/BRIR without imposing a suffix.
    if (!@import("binaural.zig").validProfilePath(path, "")) return error.InvalidDesktopPlaybackPath;
    const restricted = try restrictThread();
    defer if (restricted and c.RevertToSelf() == 0) std.process.exit(20);
    const drive = [_:0]u16{ path[0], ':', '\\' };
    switch (c.GetDriveTypeW(&drive)) {
        c.DRIVE_FIXED, c.DRIVE_REMOVABLE, c.DRIVE_RAMDISK => {},
        else => return error.UntrustedRuntimePath,
    }
    const win = guard.win;
    const handle = try guard.openFileNoReparse(u.a, path, win.GENERIC_READ, win.FILE_SHARE_READ, null, win.OPEN_EXISTING, win.FILE_ATTRIBUTE_NORMAL, null);
    const file = std.fs.File{ .handle = handle };
    errdefer file.close();
    if (c.GetFileType(handle) != c.FILE_TYPE_DISK) return error.UntrustedRuntimePath;
    const info = try file.stat();
    if (info.kind != .file) return error.UntrustedRuntimePath;
    if (info.size > limit) return error.FileTooBig;
    const data = try u.a.alloc(u8, @intCast(info.size));
    errdefer u.a.free(data);
    try file.reader().readNoEof(data);
    return .{ .file = file, .bytes = data };
}

pub fn readPlayback(path: []const u8) ![]u8 {
    const profile = try readLocal(path, 8 * 1024 * 1024);
    profile.file.close();
    return profile.bytes;
}

/// Keep the verified file open with FILE_SHARE_READ while the native
/// pipeline opens the same path. The caller closes it after initialization.
pub fn openChecked(path: []const u8) !std.fs.File {
    const data = readLocal(path, max_bytes) catch |err| switch (err) {
        error.FileTooBig => return error.LsacFilterInvalid,
        else => return error.LsacFilterUnavailable,
    };
    defer u.a.free(data.bytes);
    errdefer data.file.close();
    if (!valid(data.bytes)) return error.LsacFilterInvalid;
    return data.file;
}

pub fn check(path: []const u8) !void {
    const file = try openChecked(path);
    file.close();
}

fn putWord(data: []u8, offset: usize, value: u32) void {
    std.mem.writeInt(u32, data[offset..][0..4], value, .little);
}

test "LSAC filter accepts the exact NSPNBF01 dimensions and finite bounded FIRs" {
    const data = try std.testing.allocator.alloc(u8, max_bytes + 1);
    defer std.testing.allocator.free(data);
    @memset(data, 0);
    @memcpy(data[0..8], "NSPNBF01");
    putWord(data, 8, 48000);
    putWord(data, 12, 12);
    for ([_]u32{ 32, 4096 }) |taps| {
        putWord(data, 16, taps);
        const n = header_bytes + paths * taps * 4;
        try std.testing.expect(valid(data[0..n]));
        try std.testing.expect(!valid(data[0 .. n - 1]) and !valid(data[0 .. n + 1]));
    }
    for ([_][2]u32{ .{ 0, 0 }, .{ 8, 44100 }, .{ 12, 2 }, .{ 16, 31 }, .{ 16, 4097 }, .{ 16, 0xffffffff }, .{ 20, 1 } }) |bad| {
        const original = word(data, bad[0]);
        putWord(data, bad[0], bad[1]);
        try std.testing.expect(!valid(data[0..max_bytes]));
        putWord(data, bad[0], original);
    }
    // Limit is per ear/input, not cumulative across channels. Test the
    // very last coefficient so a truncated scan cannot pass unnoticed.
    putWord(data, header_bytes, @bitCast(@as(f32, 32)));
    putWord(data, max_bytes - 8, @bitCast(@as(f32, -31)));
    putWord(data, max_bytes - 4, @bitCast(@as(f32, 1)));
    try std.testing.expect(valid(data[0..max_bytes]));
    for ([_]f32{ -1.25, std.math.nan(f32), std.math.inf(f32), -std.math.inf(f32) }) |bad| {
        putWord(data, max_bytes - 4, @bitCast(bad));
        try std.testing.expect(!valid(data[0..max_bytes]));
    }
}

test "LSAC filter rejects ambiguous or nonlocal paths before file access" {
    for ([_][]const u8{ "x.nbf", "//example/share/x.nbf", "C:/x/../y", "C:/x:ads", "C:/NUL.nbf", "C:/trailing. /x.nbf" }) |path| {
        try std.testing.expectError(error.LsacFilterUnavailable, check(path));
    }
}

test "LSAC filter permits a second reader but keeps writers out until setup completes" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    var data = [_]u8{0} ** (header_bytes + paths * 32 * 4);
    @memcpy(data[0..8], "NSPNBF01");
    putWord(&data, 8, 48000);
    putWord(&data, 12, 12);
    putWord(&data, 16, 32);
    const name = "measured.nbf";
    try tmp.dir.writeFile(.{ .sub_path = name, .data = &data });
    const path = try tmp.dir.realpathAlloc(std.testing.allocator, name);
    defer std.testing.allocator.free(path);
    {
        const lease = try openChecked(path);
        defer lease.close();
        const reader = try tmp.dir.openFile(name, .{});
        defer reader.close();
        try std.testing.expectEqual(data.len, try reader.getEndPos());
        if (tmp.dir.openFile(name, .{ .mode = .read_write })) |writer| {
            writer.close();
            return error.FilterWriteNotBlocked;
        } else |_| {}
    }
    try tmp.dir.writeFile(.{ .sub_path = name, .data = "RIFF....WAVE" });
    try std.testing.expectError(error.LsacFilterInvalid, check(path));
    try tmp.dir.deleteFile(name);
    try std.testing.expectError(error.LsacFilterUnavailable, check(path));
}
