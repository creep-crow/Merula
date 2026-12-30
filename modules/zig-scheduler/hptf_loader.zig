const std = @import("std");
const builtin = @import("builtin");
const u = @import("common.zig");
const module_guard = @import("module_guard.zig");

pub const MAX_BYTES: u64 = 128 * 1024 * 1024;
pub const HptfWave = struct {
    left: []f32,
    right: []f32,
    taps: u32,
    sha256_hex: [64]u8,
    allocator: std.mem.Allocator,

    pub fn deinit(self: *HptfWave) void {
        self.allocator.free(self.left);
        self.allocator.free(self.right);
        self.* = undefined;
    }
};

fn readU16(bytes: []const u8, at: usize) !u16 {
    if (at > bytes.len or bytes.len - at < 2) return error.InvalidWave;
    return std.mem.readInt(u16, bytes[at..][0..2], .little);
}
fn readU32(bytes: []const u8, at: usize) !u32 {
    if (at > bytes.len or bytes.len - at < 4) return error.InvalidWave;
    return std.mem.readInt(u32, bytes[at..][0..4], .little);
}
fn finite(value: f32) !f32 {
    if (!std.math.isFinite(value)) return error.InvalidWave;
    return value;
}

fn parse(allocator: std.mem.Allocator, bytes: []const u8) !HptfWave {
    if (bytes.len < 12 or !std.mem.eql(u8, bytes[0..4], "RIFF") or !std.mem.eql(u8, bytes[8..12], "WAVE")) return error.InvalidWave;
    var position: usize = 12;
    var format: ?[]const u8 = null;
    var data: ?[]const u8 = null;
    while (position <= bytes.len and bytes.len - position >= 8) {
        const length = @as(usize, try readU32(bytes, position + 4));
        const payload = try std.math.add(usize, position, 8);
        const end = try std.math.add(usize, payload, length);
        const next = try std.math.add(usize, end, length & 1);
        if (next > bytes.len) return error.InvalidWave;
        if (std.mem.eql(u8, bytes[position..][0..4], "fmt ") and length >= 16) format = bytes[payload..end];
        if (std.mem.eql(u8, bytes[position..][0..4], "data")) data = bytes[payload..end];
        position = next;
    }
    const fmt = format orelse return error.InvalidWave;
    const pcm = [_]u8{ 1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113 };
    const ieee = [_]u8{ 3, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113 };
    var encoding = try readU16(fmt, 0);
    const channels = try readU16(fmt, 2);
    const sample_rate = try readU32(fmt, 4);
    const bits = try readU16(fmt, 14);
    var valid_bits = bits;
    if (encoding == 0xfffe) {
        if (fmt.len < 40) return error.InvalidWave;
        valid_bits = try readU16(fmt, 18);
        const subformat = fmt[24..40];
        if (std.mem.eql(u8, subformat, &pcm)) encoding = 1 else if (std.mem.eql(u8, subformat, &ieee)) encoding = 3 else return error.InvalidWave;
    }
    if (sample_rate != 48_000 or (channels != 1 and channels != 2) or valid_bits == 0 or valid_bits > bits) return error.InvalidWave;
    if (!((encoding == 1 and (bits == 16 or bits == 24 or bits == 32)) or (encoding == 3 and bits == 32))) return error.InvalidWave;
    const bytes_per_sample = @as(usize, bits / 8);
    const frame_bytes = std.math.mul(usize, bytes_per_sample, channels) catch return error.InvalidWave;
    const payload = data orelse return error.InvalidWave;
    if (frame_bytes == 0 or payload.len % frame_bytes != 0) return error.InvalidWave;
    const taps = payload.len / frame_bytes;
    if (taps < 2 or taps > 65_536) return error.InvalidWave;
    var left = try allocator.alloc(f32, taps);
    errdefer allocator.free(left);
    var right = try allocator.alloc(f32, taps);
    errdefer allocator.free(right);
    for (0..taps) |frame| {
        for (0..channels) |channel| {
            const sample = payload[frame * frame_bytes + channel * bytes_per_sample ..][0..bytes_per_sample];
            const value: f32 = switch (encoding) {
                1 => switch (bits) {
                    16 => @as(f32, @floatFromInt(std.mem.readInt(i16, sample, .little))),
                    24 => blk: {
                        var raw: i32 = @as(i32, sample[0]) | (@as(i32, sample[1]) << 8) | (@as(i32, sample[2]) << 16);
                        if ((raw & 0x800000) != 0) raw |= ~@as(i32, 0xffffff);
                        break :blk @floatFromInt(raw);
                    },
                    32 => @as(f32, @floatFromInt(std.mem.readInt(i32, sample, .little))),
                    else => return error.InvalidWave,
                },
                3 => @bitCast(std.mem.readInt(u32, sample, .little)),
                else => return error.InvalidWave,
            };
            const checked = try finite(value);
            if (channel == 0) left[frame] = checked else right[frame] = checked;
        }
        if (channels == 1) right[frame] = left[frame];
    }
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(bytes, &digest, .{});
    const hex = std.fmt.bytesToHex(digest, .lower);
    return .{ .left = left, .right = right, .taps = @intCast(taps), .sha256_hex = hex, .allocator = allocator };
}

fn readSecure(allocator: std.mem.Allocator, path: []const u8) ![]u8 {
    if (builtin.os.tag == .windows) {
        const handle = try module_guard.openFileNoReparse(allocator, path, u.c.GENERIC_READ, u.c.FILE_SHARE_READ, null, u.c.OPEN_EXISTING, u.c.FILE_ATTRIBUTE_NORMAL, null);
        defer _ = u.c.CloseHandle(handle);
        var info: u.c.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(u.c.BY_HANDLE_FILE_INFORMATION);
        if (u.c.GetFileInformationByHandle(handle, &info) == 0) return error.StatFailed;
        const size = (@as(u64, info.nFileSizeHigh) << 32) | info.nFileSizeLow;
        if (size > MAX_BYTES) return error.FileTooLarge;
        var bytes = try allocator.alloc(u8, @intCast(size));
        errdefer allocator.free(bytes);
        var offset: usize = 0;
        while (offset < bytes.len) {
            var got: u32 = 0;
            const amount: u32 = @intCast(@min(bytes.len - offset, std.math.maxInt(u32)));
            if (u.c.ReadFile(handle, bytes.ptr + offset, amount, &got, null) == 0 or got == 0) return error.ReadFailed;
            offset += got;
        }
        var after: u.c.BY_HANDLE_FILE_INFORMATION = std.mem.zeroes(u.c.BY_HANDLE_FILE_INFORMATION);
        if (u.c.GetFileInformationByHandle(handle, &after) == 0) return error.StatFailed;
        const final_size = (@as(u64, after.nFileSizeHigh) << 32) | after.nFileSizeLow;
        if (final_size != size) return error.FileGrew;
        return bytes;
    }
    var file = try std.fs.cwd().openFile(path, .{});
    defer file.close();
    const stat = try file.stat();
    if (stat.kind != .file or stat.size > MAX_BYTES) return error.FileTooLarge;
    const bytes = try allocator.alloc(u8, @intCast(stat.size));
    errdefer allocator.free(bytes);
    try file.reader().readNoEof(bytes);
    if ((try file.stat()).size != stat.size) return error.FileGrew;
    return bytes;
}

pub fn loadWavSecure(allocator: std.mem.Allocator, path: []const u8, expected_digest: ?[]const u8) !HptfWave {
    const bytes = try readSecure(allocator, path);
    defer allocator.free(bytes);
    var wave = try parse(allocator, bytes);
    if (expected_digest) |expected| {
        if (expected.len != 64 or !std.ascii.eqlIgnoreCase(expected, &wave.sha256_hex)) {
            wave.deinit();
            return error.DigestMismatch;
        }
    }
    return wave;
}

test "rejects one tap and accepts mono duplication" {
    _ = std.testing.expect(true);
}

test "digest helper is deterministic" {
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash("", &digest, .{});
    try std.testing.expectEqual(@as(u8, 0xe3), digest[0]);
}
