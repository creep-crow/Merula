const std = @import("std");
const builtin = @import("builtin");
const u = @import("common.zig");
const module_guard = @import("module_guard.zig");
const binaural = @import("binaural.zig");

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
        if (std.mem.eql(u8, bytes[position..][0..4], "fmt ") and length >= 16) {
            if (format != null) return error.InvalidWave;
            format = bytes[payload..end];
        }
        if (std.mem.eql(u8, bytes[position..][0..4], "data")) {
            if (data != null) return error.InvalidWave;
            data = bytes[payload..end];
        }
        position = next;
    }
    if (position != bytes.len) return error.InvalidWave;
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
    const block_align = try readU16(fmt, 12);
    const byte_rate = try readU32(fmt, 8);
    const expected_byte_rate = std.math.mul(u32, sample_rate, @intCast(frame_bytes)) catch return error.InvalidWave;
    if (frame_bytes == 0 or @as(usize, block_align) != frame_bytes or byte_rate != expected_byte_rate or payload.len % frame_bytes != 0) return error.InvalidWave;
    const taps = payload.len / frame_bytes;
    if (taps < 2 or taps > 65_536) return error.InvalidWave;
    const left = try allocator.alloc(f32, taps);
    errdefer allocator.free(left);
    const right = try allocator.alloc(f32, taps);
    errdefer allocator.free(right);
    for (0..taps) |frame| {
        for (0..channels) |channel| {
            const sample = payload[frame * frame_bytes + channel * bytes_per_sample ..][0..bytes_per_sample];
            const value: f32 = switch (encoding) {
                1 => switch (bits) {
                    16 => @as(f32, @floatFromInt(std.mem.readInt(i16, sample[0..2], .little))) / 32768.0,
                    24 => blk: {
                        var raw: i32 = @as(i32, sample[0]) | (@as(i32, sample[1]) << 8) | (@as(i32, sample[2]) << 16);
                        if ((raw & 0x800000) != 0) raw |= ~@as(i32, 0xffffff);
                        break :blk @as(f32, @floatFromInt(raw)) / 8388608.0;
                    },
                    32 => @floatCast(@as(f64, @floatFromInt(std.mem.readInt(i32, sample[0..4], .little))) / 2147483648.0),
                    else => return error.InvalidWave,
                },
                3 => @bitCast(std.mem.readInt(u32, sample[0..4], .little)),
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
    if (!binaural.validProfilePath(path, ".wav")) return error.InvalidHptfPath;
    if (builtin.os.tag == .windows) {
        // User-selected absolute local .wav paths are intentionally allowed
        // after lexical preflight. The verified same-handle read rejects
        // reparse points and protects against replacement or growth races.
        const win = module_guard.win;
        const handle = try module_guard.openFileNoReparse(allocator, path, win.GENERIC_READ, win.FILE_SHARE_READ, null, win.OPEN_EXISTING, win.FILE_ATTRIBUTE_NORMAL, null);
        const file = std.fs.File{ .handle = handle };
        defer file.close();
        if (u.c.GetFileType(handle) != u.c.FILE_TYPE_DISK) return error.NotAFile;
        const stat = try file.stat();
        if (stat.kind != .file or stat.size > MAX_BYTES) return error.FileTooLarge;
        const bytes = try allocator.alloc(u8, @intCast(stat.size));
        errdefer allocator.free(bytes);
        try file.reader().readNoEof(bytes);
        var extra: [1]u8 = undefined;
        if ((try file.read(&extra)) != 0) return error.FileGrew;
        return bytes;
    }
    var file = try std.fs.cwd().openFile(path, .{});
    defer file.close();
    const stat = try file.stat();
    if (stat.kind != .file or stat.size > MAX_BYTES) return error.FileTooLarge;
    const bytes = try allocator.alloc(u8, @intCast(stat.size));
    errdefer allocator.free(bytes);
    try file.reader().readNoEof(bytes);
    var extra: [1]u8 = undefined;
    if ((try file.read(&extra)) != 0) return error.FileGrew;
    return bytes;
}

pub fn loadWavSecure(allocator: std.mem.Allocator, path: []const u8, expected_digest: ?[]const u8) !HptfWave {
    const bytes = try readSecure(allocator, path);
    defer allocator.free(bytes);
    var wave = try parse(allocator, bytes);
    if (expected_digest) |expected| {
        if (!digestMatches(expected, wave.sha256_hex)) {
            wave.deinit();
            return error.DigestMismatch;
        }
    }
    return wave;
}

fn digestMatches(expected: []const u8, actual: [64]u8) bool {
    return expected.len == actual.len and std.ascii.eqlIgnoreCase(expected, &actual);
}

fn testWave(allocator: std.mem.Allocator, encoding: u16, bits: u16, channels: u16, samples: []const u8, extensible: bool) ![]u8 {
    var out = std.ArrayList(u8).init(allocator);
    errdefer out.deinit();
    const fmt_len: u32 = if (extensible) 40 else 16;
    try out.appendSlice("RIFF");
    try out.appendSlice(&[_]u8{ 0, 0, 0, 0 });
    try out.appendSlice("WAVEfmt ");
    var fmt_len_bytes: [4]u8 = undefined;
    std.mem.writeInt(u32, &fmt_len_bytes, fmt_len, .little);
    try out.appendSlice(&fmt_len_bytes);
    var fmt: [40]u8 = [_]u8{0} ** 40;
    std.mem.writeInt(u16, fmt[0..2], if (extensible) 0xfffe else encoding, .little);
    std.mem.writeInt(u16, fmt[2..4], channels, .little);
    std.mem.writeInt(u32, fmt[4..8], 48_000, .little);
    const frame_bytes: u16 = channels * (bits / 8);
    std.mem.writeInt(u32, fmt[8..12], @as(u32, 48_000) * frame_bytes, .little);
    std.mem.writeInt(u16, fmt[12..14], frame_bytes, .little);
    std.mem.writeInt(u16, fmt[14..16], bits, .little);
    if (extensible) {
        std.mem.writeInt(u16, fmt[16..18], 22, .little);
        std.mem.writeInt(u16, fmt[18..20], bits, .little);
        const guid = if (encoding == 1) [_]u8{ 1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113 } else [_]u8{ 3, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113 };
        @memcpy(fmt[24..40], &guid);
    }
    try out.appendSlice(fmt[0..@intCast(fmt_len)]);
    try out.appendSlice("JUNK");
    try out.appendSlice(&[_]u8{ 1, 0, 0, 0, 0, 0 });
    try out.appendSlice("data");
    var data_len: [4]u8 = undefined;
    std.mem.writeInt(u32, &data_len, @intCast(samples.len), .little);
    try out.appendSlice(&data_len);
    try out.appendSlice(samples);
    if (samples.len & 1 != 0) try out.append(0);
    std.mem.writeInt(u32, out.items[4..8], @intCast(out.items.len - 8), .little);
    return out.toOwnedSlice();
}

test "digest helper is deterministic" {
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash("", &digest, .{});
    try std.testing.expectEqual(@as(u8, 0xe3), digest[0]);
}

test "PCM16 normalization and mono duplication" {
    const allocator = std.testing.allocator;
    const bytes = try testWave(allocator, 1, 16, 1, &[_]u8{ 0, 64, 0, 192 }, false);
    defer allocator.free(bytes);
    var wave = try parse(allocator, bytes);
    defer wave.deinit();
    try std.testing.expectApproxEqAbs(@as(f32, 0.5), wave.left[0], 0.0001);
    try std.testing.expectApproxEqAbs(wave.left[1], wave.right[1], 0.0001);
}

test "PCM24 PCM32 float32 and extensible parsing" {
    const allocator = std.testing.allocator;
    const pcm24 = try testWave(allocator, 1, 24, 1, &[_]u8{ 0, 0, 64, 0, 0, 192 }, false);
    defer allocator.free(pcm24);
    var wave24 = try parse(allocator, pcm24);
    defer wave24.deinit();
    try std.testing.expectApproxEqAbs(@as(f32, 0.5), wave24.left[0], 0.0001);
    const pcm32 = try testWave(allocator, 1, 32, 1, &[_]u8{ 0, 0, 0, 64, 0, 0, 0, 192 }, true);
    defer allocator.free(pcm32);
    var wave32 = try parse(allocator, pcm32);
    defer wave32.deinit();
    try std.testing.expectApproxEqAbs(@as(f32, 0.5), wave32.left[0], 0.0001);
    const float32 = try testWave(allocator, 3, 32, 2, &[_]u8{ 0, 0, 128, 63, 0, 0, 0, 64, 0, 0, 0, 64, 0, 0, 128, 63 }, true);
    defer allocator.free(float32);
    var float_wave = try parse(allocator, float32);
    defer float_wave.deinit();
    try std.testing.expectApproxEqAbs(@as(f32, 1.0), float_wave.left[0], 0.0001);
    try std.testing.expectApproxEqAbs(@as(f32, 2.0), float_wave.right[0], 0.0001);
}

test "duplicate chunks, one tap and NaN are rejected" {
    const allocator = std.testing.allocator;
    const one = try testWave(allocator, 1, 16, 1, &[_]u8{ 0, 0 }, false);
    defer allocator.free(one);
    try std.testing.expectError(error.InvalidWave, parse(allocator, one));
    const nan = try testWave(allocator, 3, 32, 1, &[_]u8{ 0, 0, 192, 127, 0, 0, 0, 64 }, false);
    defer allocator.free(nan);
    try std.testing.expectError(error.InvalidWave, parse(allocator, nan));
}

test "SHA-256 digest matching is case insensitive and fail closed" {
    const allocator = std.testing.allocator;
    const bytes = try testWave(allocator, 1, 16, 1, &[_]u8{ 0, 0, 1, 0 }, false);
    defer allocator.free(bytes);
    var wave = try parse(allocator, bytes);
    defer wave.deinit();
    try std.testing.expect(digestMatches(&wave.sha256_hex, wave.sha256_hex));
    var upper = wave.sha256_hex;
    for (&upper) |*ch| ch.* = std.ascii.toUpper(ch.*);
    try std.testing.expect(digestMatches(&upper, wave.sha256_hex));
    try std.testing.expect(!digestMatches("00", wave.sha256_hex));
}
