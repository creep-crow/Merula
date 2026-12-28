// 400 Hz non-RT head tracking worker and protocol decoders:
// - OpenTrack loopback UDP (127.0.0.1, default port 4242, strict 48-byte LE f64[6])
// - CCTrack USB-CDC (COBS + CRC-16/CCITT-FALSE, 24-byte QUAT wxyz + u32 ts_us)
// - Supperware USB-MIDI SysEx & Bridgehead OSC (loopback UDP / WinMM MIDI)
const std = @import("std");
const builtin = @import("builtin");
const u = @import("common.zig");
const binaural = @import("binaural.zig");
const n = @import("native.zig");
const c = u.c;

pub const FLAG_TRACKING: u32 = 1 << 0;
pub const FLAG_POSITION_VALID: u32 = 1 << 1;
pub const FLAG_RECENTER: u32 = 1 << 2;

pub const OPENTRACK_PACKET_LEN: usize = 48;
pub const CCTRACK_QUAT_FRAME_TYPE: u8 = 0x01;
pub const CCTRACK_QUAT_FRAME_LEN: usize = 24;
pub const CCTRACK_STARTUP_DROP_FRAMES: u32 = 6;

pub const SUPPERWARE_MFR_ID = [3]u8{ 0x00, 0x21, 0x42 };
pub const SUPPERWARE_MSG_QUAT: u8 = 0x40;
pub const SUPPERWARE_MSG_YPR: u8 = 0x41;
pub const SUPPERWARE_MSG_RECENTER: u8 = 0x42;

const DEG_TO_RAD: f64 = std.math.pi / 180.0;
const FRESH_TIMEOUT_NS: u64 = 250_000_000; // 250 ms

/// Returns monotonic nanoseconds in the same Windows QPC domain as Croksor's qpc_ns().
pub fn qpcNs() u64 {
    if (builtin.os.tag == .windows) {
        var counter: c.LARGE_INTEGER = undefined;
        var freq: c.LARGE_INTEGER = undefined;
        if (c.QueryPerformanceCounter(&counter) == 0 or c.QueryPerformanceFrequency(&freq) == 0) {
            return 0;
        }
        const ticks = counter.QuadPart;
        const hz = freq.QuadPart;
        if (ticks <= 0 or hz <= 0) return 0;
        const num: u128 = @as(u128, @intCast(ticks)) * 1_000_000_000;
        return @intCast(num / @as(u128, @intCast(hz)));
    } else {
        const ns = std.time.nanoTimestamp();
        return if (ns <= 0) 0 else @intCast(ns);
    }
}

pub fn normalizeQuat(q: [4]f32) ?[4]f32 {
    for (q) |v| {
        if (!std.math.isFinite(v)) return null;
    }
    const norm2: f64 = @as(f64, q[0]) * @as(f64, q[0]) +
        @as(f64, q[1]) * @as(f64, q[1]) +
        @as(f64, q[2]) * @as(f64, q[2]) +
        @as(f64, q[3]) * @as(f64, q[3]);
    if (!std.math.isFinite(norm2) or norm2 < 1e-12) return null;
    const inv: f64 = 1.0 / @sqrt(norm2);
    return .{
        @floatCast(@as(f64, q[0]) * inv),
        @floatCast(@as(f64, q[1]) * inv),
        @floatCast(@as(f64, q[2]) * inv),
        @floatCast(@as(f64, q[3]) * inv),
    };
}

/// Intrinsic z-x-y Euler angles (yaw about +Z up, pitch about +X right, roll about +Y front)
/// converted to a unit quaternion in `[x, y, z, w]` order.
pub fn eulerZxyToQuat(yaw_rad: f64, pitch_rad: f64, roll_rad: f64) ?[4]f32 {
    if (!std.math.isFinite(yaw_rad) or !std.math.isFinite(pitch_rad) or !std.math.isFinite(roll_rad)) {
        return null;
    }
    const hz = yaw_rad * 0.5;
    const hx = pitch_rad * 0.5;
    const hy = roll_rad * 0.5;

    const cz = @cos(hz);
    const sz = @sin(hz);
    const cx = @cos(hx);
    const sx = @sin(hx);
    const cy = @cos(hy);
    const sy = @sin(hy);

    // q = qz * qx * qy
    // First qz * qx:
    const zx_w = cz * cx;
    const zx_x = cz * sx;
    const zx_y = sz * sx;
    const zx_z = sz * cx;

    // Then (qz * qx) * qy:
    const w = zx_w * cy - zx_y * sy;
    const x = zx_x * cy + zx_z * sy;
    const y = zx_y * cy + zx_w * sy;
    const z = zx_z * cy - zx_x * sy;

    return normalizeQuat(.{
        @floatCast(x),
        @floatCast(y),
        @floatCast(z),
        @floatCast(w),
    });
}

fn applyAxisInvert(yaw_deg: f64, pitch_deg: f64, roll_deg: f64, axis_invert: u8) [3]f64 {
    return .{
        if ((axis_invert & 0x01) != 0) -yaw_deg else yaw_deg,
        if ((axis_invert & 0x02) != 0) -pitch_deg else pitch_deg,
        if ((axis_invert & 0x04) != 0) -roll_deg else roll_deg,
    };
}

fn readF64Le(bytes: *const [8]u8) f64 {
    return @bitCast(std.mem.readInt(u64, bytes, .little));
}

fn readF32Le(bytes: *const [4]u8) f32 {
    return @bitCast(std.mem.readInt(u32, bytes, .little));
}

fn readF32Be(bytes: *const [4]u8) f32 {
    return @bitCast(std.mem.readInt(u32, bytes, .big));
}

/// Checks that an IPv4 address in network byte order is strictly 127.0.0.1.
pub fn isLoopbackIpv4NetOrder(addr_be: u32) bool {
    const host = std.mem.bigToNative(u32, addr_be);
    return host == 0x7F000001;
}

// ============================================================================
// Protocol 1: OpenTrack UDP (strict 48-byte LE f64[6], loopback-only)
// ============================================================================

pub fn parseOpenTrackPacket(buf: []const u8, axis_invert: u8, timestamp_ns: u64) ?binaural.HeadPose {
    if (buf.len != OPENTRACK_PACKET_LEN) return null;
    if (axis_invert > 7) return null;

    var vals: [6]f64 = undefined;
    for (0..6) |i| {
        const v = readF64Le(buf[i * 8 ..][0..8]);
        if (!std.math.isFinite(v)) return null;
        vals[i] = v;
    }

    const yaw_raw = vals[3];
    const pitch_raw = vals[4];
    const roll_raw = vals[5];
    if (@abs(yaw_raw) > 360.0 or @abs(pitch_raw) > 360.0 or @abs(roll_raw) > 360.0) {
        return null;
    }

    const adj = applyAxisInvert(yaw_raw, pitch_raw, roll_raw, axis_invert);
    const quat = eulerZxyToQuat(adj[0] * DEG_TO_RAD, adj[1] * DEG_TO_RAD, adj[2] * DEG_TO_RAD) orelse return null;

    return .{
        .quat_xyzw = quat,
        .pos_xyz_m = .{ 0, 0, 0 },
        .timestamp_ns = timestamp_ns,
        .flags = FLAG_TRACKING,
    };
}

// ============================================================================
// Protocol 2: CCTrack USB-CDC (COBS + CRC-16/CCITT-FALSE + 24-byte QUAT)
// ============================================================================

pub const CobsError = error{
    EmptyFrame,
    UnexpectedZero,
    TruncatedFrame,
    OutputTooSmall,
};

/// Decodes a single COBS-encoded frame (excluding the trailing 0x00 delimiter).
pub fn cobsDecode(src: []const u8, dst: []u8) CobsError!usize {
    if (src.len == 0) return error.EmptyFrame;
    var read_idx: usize = 0;
    var write_idx: usize = 0;

    while (read_idx < src.len) {
        const code = src[read_idx];
        if (code == 0) return error.UnexpectedZero;
        read_idx += 1;

        const copy_len: usize = @as(usize, code) - 1;
        if (read_idx + copy_len > src.len) return error.TruncatedFrame;
        if (write_idx + copy_len > dst.len) return error.OutputTooSmall;

        for (0..copy_len) |i| {
            const b = src[read_idx + i];
            if (b == 0) return error.UnexpectedZero;
            dst[write_idx + i] = b;
        }
        read_idx += copy_len;
        write_idx += copy_len;

        if (code < 0xFF and read_idx < src.len) {
            if (write_idx >= dst.len) return error.OutputTooSmall;
            dst[write_idx] = 0;
            write_idx += 1;
        }
    }
    return write_idx;
}

/// CRC-16/CCITT-FALSE (init 0xFFFF, poly 0x1021, no reflection, no final XOR).
pub fn crc16CcittFalse(data: []const u8) u16 {
    var crc: u16 = 0xFFFF;
    for (data) |byte| {
        crc ^= @as(u16, byte) << 8;
        for (0..8) |_| {
            if ((crc & 0x8000) != 0) {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    return crc;
}

pub const CcTrackFrame = struct {
    quat_xyzw: [4]f32,
    ts_us: u32,
    recenter: bool,
};

/// Parses a decoded 24-byte CCTrack `type=0x01` QUAT frame:
/// [0] type (0x01)
/// [1] flags (bit 0 = recenter)
/// [2..6] ts_us (u32 LE)
/// [6..22] w, x, y, z (f32[4] LE)
/// [22..24] crc16 (u16 LE over bytes 0..22)
pub fn parseCcTrackDecodedFrame(decoded: []const u8) ?CcTrackFrame {
    if (decoded.len != CCTRACK_QUAT_FRAME_LEN) return null;
    if (decoded[0] != CCTRACK_QUAT_FRAME_TYPE) return null;

    const expected_crc = std.mem.readInt(u16, decoded[22..24], .little);
    const actual_crc = crc16CcittFalse(decoded[0..22]);
    if (expected_crc != actual_crc) return null;

    const frame_flags = decoded[1];
    const ts_us = std.mem.readInt(u32, decoded[2..6], .little);
    const w = readF32Le(decoded[6..10]);
    const x = readF32Le(decoded[10..14]);
    const y = readF32Le(decoded[14..18]);
    const z = readF32Le(decoded[18..22]);

    const quat = normalizeQuat(.{ x, y, z, w }) orelse return null;
    return .{
        .quat_xyzw = quat,
        .ts_us = ts_us,
        .recenter = (frame_flags & 0x01) != 0,
    };
}

/// Stateful CCTrack stream processor:
/// - Unwraps 32-bit microsecond timestamps across u32 rollover
/// - Rejects backwards / out-of-order jumps
/// - Drops the first `CCTRACK_STARTUP_DROP_FRAMES` (~6 frames = 15 ms at 400 Hz)
///   stale buffered USB-CDC frames on connect.
pub const CcTrackStream = struct {
    startup_remaining: u32 = CCTRACK_STARTUP_DROP_FRAMES,
    last_ts_us: ?u32 = null,
    unwrapped_us: u64 = 0,
    frames_dropped_startup: u64 = 0,

    pub fn reset(self: *CcTrackStream) void {
        self.* = .{};
    }

    pub fn ingestCobsFrame(self: *CcTrackStream, cobs_frame: []const u8, host_qpc_ns: u64) ?binaural.HeadPose {
        var decoded_buf: [64]u8 = undefined;
        const len = cobsDecode(cobs_frame, &decoded_buf) catch return null;
        const frame = parseCcTrackDecodedFrame(decoded_buf[0..len]) orelse return null;

        if (self.last_ts_us) |prev| {
            const delta_u32: u32 = frame.ts_us -% prev;
            // Reject backwards jumps (high bit set => negative signed 32-bit delta).
            if ((delta_u32 & 0x8000_0000) != 0) return null;
            self.unwrapped_us += @as(u64, delta_u32);
        }
        self.last_ts_us = frame.ts_us;

        if (self.startup_remaining > 0) {
            self.startup_remaining -= 1;
            self.frames_dropped_startup += 1;
            return null;
        }

        var flags: u32 = FLAG_TRACKING;
        if (frame.recenter) flags |= FLAG_RECENTER;

        return .{
            .quat_xyzw = frame.quat_xyzw,
            .pos_xyz_m = .{ 0, 0, 0 },
            .timestamp_ns = host_qpc_ns,
            .flags = flags,
        };
    }
};

// ============================================================================
// Protocol 3A: Bridgehead OSC (strict path, type tag, and big-endian alignment)
// ============================================================================

fn readOscPaddedString(buf: []const u8, offset: *usize) ?[]const u8 {
    if (offset.* >= buf.len) return null;
    const nul = std.mem.indexOfScalarPos(u8, buf, offset.*, 0) orelse return null;
    const s = buf[offset.*..nul];
    const next_unaligned = nul + 1;
    const padded = (next_unaligned + 3) & ~@as(usize, 3);
    if (padded > buf.len) return null;
    // Verify zero padding bytes.
    for (buf[next_unaligned..padded]) |pad| {
        if (pad != 0) return null;
    }
    offset.* = padded;
    return s;
}

const OscPathKind = enum {
    quat_wxyz,
    ypr_deg,
};

fn classifyOscPath(path: []const u8, custom_path: ?[]const u8) ?OscPathKind {
    if (path.len == 0 or path[0] != '/') return null;
    if (custom_path) |custom| {
        if (custom.len > 0 and std.mem.eql(u8, path, custom)) {
            return if (std.mem.indexOf(u8, path, "quat") != null) .quat_wxyz else .ypr_deg;
        }
    }
    // Paths aligned with Supperware Bridgehead Profiles.txt
    if (std.mem.eql(u8, path, "/SceneRotator/quaternions") or
        std.mem.eql(u8, path, "/quaternions"))
    {
        return .quat_wxyz;
    }
    if (std.mem.eql(u8, path, "/orientation") or
        std.mem.eql(u8, path, "/ypr") or
        std.mem.eql(u8, path, "/SceneRotator/ypr"))
    {
        return .ypr_deg;
    }
    return null;
}

pub fn parseBridgeheadOsc(
    buf: []const u8,
    custom_path: ?[]const u8,
    axis_invert: u8,
    timestamp_ns: u64,
) ?binaural.HeadPose {
    if (buf.len < 8 or (buf.len % 4) != 0) return null;
    if (axis_invert > 7) return null;
    // Reject OSC bundles ("#bundle") — require a direct message starting with '/'.
    if (buf[0] != '/') return null;

    var offset: usize = 0;
    const address = readOscPaddedString(buf, &offset) orelse return null;
    const kind = classifyOscPath(address, custom_path) orelse return null;

    const tags = readOscPaddedString(buf, &offset) orelse return null;
    if (tags.len < 2 or tags[0] != ',') return null;
    const arg_tags = tags[1..];

    switch (kind) {
        .quat_wxyz => {
            if (!std.mem.eql(u8, arg_tags, "ffff")) return null;
            if (offset + 16 != buf.len) return null;
            const w = readF32Be(buf[offset..][0..4]);
            const x = readF32Be(buf[offset + 4 ..][0..4]);
            const y = readF32Be(buf[offset + 8 ..][0..4]);
            const z = readF32Be(buf[offset + 12 ..][0..4]);
            const quat = normalizeQuat(.{ x, y, z, w }) orelse return null;
            return .{
                .quat_xyzw = quat,
                .pos_xyz_m = .{ 0, 0, 0 },
                .timestamp_ns = timestamp_ns,
                .flags = FLAG_TRACKING,
            };
        },
        .ypr_deg => {
            if (!std.mem.eql(u8, arg_tags, "fff")) return null;
            if (offset + 12 != buf.len) return null;
            const yaw_deg: f64 = readF32Be(buf[offset..][0..4]);
            const pitch_deg: f64 = readF32Be(buf[offset + 4 ..][0..4]);
            const roll_deg: f64 = readF32Be(buf[offset + 8 ..][0..4]);
            if (!std.math.isFinite(yaw_deg) or !std.math.isFinite(pitch_deg) or !std.math.isFinite(roll_deg)) {
                return null;
            }
            if (@abs(yaw_deg) > 360.0 or @abs(pitch_deg) > 360.0 or @abs(roll_deg) > 360.0) {
                return null;
            }
            const adj = applyAxisInvert(yaw_deg, pitch_deg, roll_deg, axis_invert);
            const quat = eulerZxyToQuat(adj[0] * DEG_TO_RAD, adj[1] * DEG_TO_RAD, adj[2] * DEG_TO_RAD) orelse return null;
            return .{
                .quat_xyzw = quat,
                .pos_xyz_m = .{ 0, 0, 0 },
                .timestamp_ns = timestamp_ns,
                .flags = FLAG_TRACKING,
            };
        },
    }
}

// ============================================================================
// Protocol 3B: Supperware USB-MIDI SysEx (7-bit clean 14-bit quat / YPR)
// ============================================================================

fn decodeSigned14Bit(msb: u8, lsb: u8) i16 {
    const raw: u14 = (@as(u14, msb & 0x7F) << 7) | @as(u14, lsb & 0x7F);
    // Sign-extend 14-bit two's complement to i16.
    const signed14: i14 = @bitCast(raw);
    return @as(i16, signed14);
}

pub fn parseSupperwareSysEx(buf: []const u8, axis_invert: u8, timestamp_ns: u64) ?binaural.HeadPose {
    if (buf.len < 6) return null;
    if (axis_invert > 7) return null;
    if (buf[0] != 0xF0 or buf[buf.len - 1] != 0xF7) return null;

    // Every payload byte between 0xF0 and 0xF7 must be strictly 7-bit clean.
    for (buf[1 .. buf.len - 1]) |b| {
        if ((b & 0x80) != 0) return null;
    }

    if (!std.mem.eql(u8, buf[1..4], &SUPPERWARE_MFR_ID)) return null;
    const msg_type = buf[4];
    const payload = buf[5 .. buf.len - 1];

    switch (msg_type) {
        SUPPERWARE_MSG_QUAT => {
            if (payload.len != 8) return null;
            const scale: f32 = 1.0 / 8192.0;
            const w = @as(f32, @floatFromInt(decodeSigned14Bit(payload[0], payload[1]))) * scale;
            const x = @as(f32, @floatFromInt(decodeSigned14Bit(payload[2], payload[3]))) * scale;
            const y = @as(f32, @floatFromInt(decodeSigned14Bit(payload[4], payload[5]))) * scale;
            const z = @as(f32, @floatFromInt(decodeSigned14Bit(payload[6], payload[7]))) * scale;
            const quat = normalizeQuat(.{ x, y, z, w }) orelse return null;
            return .{
                .quat_xyzw = quat,
                .pos_xyz_m = .{ 0, 0, 0 },
                .timestamp_ns = timestamp_ns,
                .flags = FLAG_TRACKING,
            };
        },
        SUPPERWARE_MSG_YPR => {
            if (payload.len != 6) return null;
            const scale: f64 = 180.0 / 8192.0;
            const yaw_deg = @as(f64, @floatFromInt(decodeSigned14Bit(payload[0], payload[1]))) * scale;
            const pitch_deg = @as(f64, @floatFromInt(decodeSigned14Bit(payload[2], payload[3]))) * scale;
            const roll_deg = @as(f64, @floatFromInt(decodeSigned14Bit(payload[4], payload[5]))) * scale;
            const adj = applyAxisInvert(yaw_deg, pitch_deg, roll_deg, axis_invert);
            const quat = eulerZxyToQuat(adj[0] * DEG_TO_RAD, adj[1] * DEG_TO_RAD, adj[2] * DEG_TO_RAD) orelse return null;
            return .{
                .quat_xyzw = quat,
                .pos_xyz_m = .{ 0, 0, 0 },
                .timestamp_ns = timestamp_ns,
                .flags = FLAG_TRACKING,
            };
        },
        SUPPERWARE_MSG_RECENTER => {
            if (payload.len != 0) return null;
            return .{
                .quat_xyzw = .{ 0, 0, 0, 1 },
                .pos_xyz_m = .{ 0, 0, 0 },
                .timestamp_ns = timestamp_ns,
                .flags = FLAG_TRACKING | FLAG_RECENTER,
            };
        },
        else => return null,
    }
}

// ============================================================================
// Dedicated Non-RT Head Tracking Worker
// ============================================================================

pub const Worker = struct {
    config: binaural.HeadTracking,
    pipelines: [4]?*n.Pipeline = .{ null, null, null, null },
    pipeline_count: usize = 0,
    stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    thread: ?std.Thread = null,
    active: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    fault: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    last_valid_ns: std.atomic.Value(u64) = std.atomic.Value(u64).init(0),
    received: std.atomic.Value(u64) = std.atomic.Value(u64).init(0),
    rejected: std.atomic.Value(u64) = std.atomic.Value(u64).init(0),
    published: std.atomic.Value(u64) = std.atomic.Value(u64).init(0),

    pub fn init(config: binaural.HeadTracking, pipelines: [4]?*n.Pipeline, pipeline_count: usize) Worker {
        return .{
            .config = config,
            .pipelines = pipelines,
            .pipeline_count = pipeline_count,
        };
    }

    pub fn start(self: *Worker) !void {
        if (!self.config.enabled or self.config.source == .none) return;
        self.stop.store(false, .release);
        self.thread = try std.Thread.spawn(.{}, Worker.run, .{self});
    }

    pub fn stopAndJoin(self: *Worker) void {
        self.stop.store(true, .release);
        if (self.thread) |t| {
            t.join();
            self.thread = null;
        }
        self.active.store(false, .release);
    }

    pub fn status(self: *const Worker) binaural.TrackingStatus {
        const last_ns = self.last_valid_ns.load(.acquire);
        const now_ns = qpcNs();
        const is_fresh = last_ns != 0 and now_ns >= last_ns and (now_ns - last_ns) <= FRESH_TIMEOUT_NS;
        return .{
            .enabled = self.config.enabled,
            .source = @tagName(self.config.source),
            .active = self.active.load(.acquire),
            .fresh = is_fresh,
            .fault = self.fault.load(.acquire),
            .received = self.received.load(.acquire),
            .rejected = self.rejected.load(.acquire),
            .published = self.published.load(.acquire),
        };
    }

    fn publishPose(self: *Worker, pose: *const binaural.HeadPose) void {
        var any_ok = false;
        for (self.pipelines[0..self.pipeline_count]) |maybe_pipeline| {
            if (maybe_pipeline) |pipeline| {
                if (pipeline.setHeadPose(pose)) {
                    any_ok = true;
                } else |_| {}
            }
        }
        if (any_ok) {
            self.last_valid_ns.store(pose.timestamp_ns, .release);
            _ = self.published.fetchAdd(1, .monotonic);
        }
    }

    fn run(self: *Worker) void {
        self.active.store(true, .release);
        defer self.active.store(false, .release);

        if (builtin.os.tag != .windows) {
            while (!self.stop.load(.acquire)) {
                std.time.sleep(5 * std.time.ns_per_ms);
            }
            return;
        }

        switch (self.config.source) {
            .none => {},
            .opentrack => self.runLoopbackUdp(.opentrack),
            .osc => self.runLoopbackUdp(.osc),
            .@"usb-imu" => self.runUsbCdc(),
        }
    }

    fn runLoopbackUdp(self: *Worker, comptime proto: enum { opentrack, osc }) void {
        const sock = c.socket(c.AF_INET, c.SOCK_DGRAM, c.IPPROTO_UDP);
        if (sock == c.INVALID_SOCKET) {
            self.fault.store(true, .release);
            return;
        }
        defer _ = c.closesocket(sock);

        var nonblock: c_ulong = 1;
        if (c.ioctlsocket(sock, @as(c_long, @bitCast(@as(u32, 0x8004667e))), &nonblock) != 0) {
            self.fault.store(true, .release);
            return;
        }

        // Strict loopback bind: 127.0.0.1 only.
        var addr: c.sockaddr_in = std.mem.zeroes(c.sockaddr_in);
        addr.sin_family = c.AF_INET;
        addr.sin_port = std.mem.nativeToBig(u16, self.config.effectivePort());
        addr.sin_addr.S_un.S_addr = std.mem.nativeToBig(u32, 0x7F000001);

        if (c.bind(sock, @ptrCast(&addr), @sizeOf(c.sockaddr_in)) != 0) {
            self.fault.store(true, .release);
            return;
        }

        var buf: [512]u8 = undefined;
        while (!self.stop.load(.acquire)) {
            var latest_pose: ?binaural.HeadPose = null;
            var drained: u32 = 0;

            // Drain socket queue completely so only the freshest pose is published.
            while (drained < 256) : (drained += 1) {
                var from: c.sockaddr_in = std.mem.zeroes(c.sockaddr_in);
                var from_len: c_int = @sizeOf(c.sockaddr_in);
                const nbytes = c.recvfrom(sock, &buf, @intCast(buf.len), 0, @ptrCast(&from), &from_len);
                if (nbytes <= 0) break;

                _ = self.received.fetchAdd(1, .monotonic);
                if (from.sin_family != c.AF_INET or !isLoopbackIpv4NetOrder(from.sin_addr.S_un.S_addr)) {
                    _ = self.rejected.fetchAdd(1, .monotonic);
                    continue;
                }

                const slice = buf[0..@intCast(nbytes)];
                const ts = qpcNs();
                const parsed = switch (proto) {
                    .opentrack => parseOpenTrackPacket(slice, self.config.axisInvert, ts),
                    .osc => parseBridgeheadOsc(slice, self.config.oscPath, self.config.axisInvert, ts),
                };
                if (parsed) |pose| {
                    latest_pose = pose;
                } else {
                    _ = self.rejected.fetchAdd(1, .monotonic);
                }
            }

            if (latest_pose) |*pose| {
                self.publishPose(pose);
            } else {
                c.Sleep(1);
            }
        }
    }

    fn runUsbCdc(self: *Worker) void {
        const dev = self.config.device orelse {
            self.fault.store(true, .release);
            return;
        };
        var path_buf: [64]u8 = undefined;
        const path_z = std.fmt.bufPrintZ(&path_buf, "\\\\.\\{s}", .{dev}) catch {
            self.fault.store(true, .release);
            return;
        };

        const handle = c.CreateFileA(
            path_z.ptr,
            c.GENERIC_READ,
            0,
            null,
            c.OPEN_EXISTING,
            c.FILE_ATTRIBUTE_NORMAL,
            null,
        );
        if (handle == c.INVALID_HANDLE_VALUE) {
            self.fault.store(true, .release);
            return;
        }
        defer _ = c.CloseHandle(handle);

        const Win32Dcb = extern struct {
            DCBlength: c.DWORD = 28,
            BaudRate: c.DWORD = 0,
            flags: c.DWORD = 0,
            wReserved: c.WORD = 0,
            XonLim: c.WORD = 0,
            XoffLim: c.WORD = 0,
            ByteSize: c.BYTE = 0,
            Parity: c.BYTE = 0,
            StopBits: c.BYTE = 0,
            XonChar: u8 = 0,
            XoffChar: u8 = 0,
            ErrorChar: u8 = 0,
            EofChar: u8 = 0,
            EvtChar: u8 = 0,
            wReserved1: c.WORD = 0,
        };
        comptime {
            std.debug.assert(@sizeOf(Win32Dcb) == 28);
        }
        var dcb = Win32Dcb{};
        if (c.GetCommState(handle, @ptrCast(&dcb)) != 0) {
            dcb.BaudRate = 921600;
            dcb.ByteSize = 8;
            dcb.Parity = c.NOPARITY;
            dcb.StopBits = c.ONESTOPBIT;
            _ = c.SetCommState(handle, @ptrCast(&dcb));
        }

        var timeouts: c.COMMTIMEOUTS = std.mem.zeroes(c.COMMTIMEOUTS);
        timeouts.ReadIntervalTimeout = c.MAXDWORD;
        timeouts.ReadTotalTimeoutMultiplier = 0;
        timeouts.ReadTotalTimeoutConstant = 0;
        _ = c.SetCommTimeouts(handle, &timeouts);
        _ = c.PurgeComm(handle, c.PURGE_RXCLEAR);

        var stream = CcTrackStream{};
        var frame_buf: [128]u8 = undefined;
        var frame_len: usize = 0;
        var read_buf: [256]u8 = undefined;

        while (!self.stop.load(.acquire)) {
            var got: c.DWORD = 0;
            const ok = c.ReadFile(handle, &read_buf, @intCast(read_buf.len), &got, null);
            if (ok == 0) {
                self.fault.store(true, .release);
                break;
            }
            if (got == 0) {
                c.Sleep(1);
                continue;
            }

            var latest_pose: ?binaural.HeadPose = null;
            for (read_buf[0..got]) |b| {
                if (b == 0) {
                    if (frame_len > 0) {
                        _ = self.received.fetchAdd(1, .monotonic);
                        const ts = qpcNs();
                        const before_dropped = stream.frames_dropped_startup;
                        if (stream.ingestCobsFrame(frame_buf[0..frame_len], ts)) |pose| {
                            latest_pose = pose;
                        } else if (stream.frames_dropped_startup == before_dropped) {
                            _ = self.rejected.fetchAdd(1, .monotonic);
                        }
                        frame_len = 0;
                    }
                } else if (frame_len < frame_buf.len) {
                    frame_buf[frame_len] = b;
                    frame_len += 1;
                } else {
                    // Frame overflow: discard until next 0x00 delimiter.
                    frame_len = 0;
                    _ = self.rejected.fetchAdd(1, .monotonic);
                }
            }

            if (latest_pose) |*pose| {
                self.publishPose(pose);
            }
        }
    }
};

// ============================================================================
// Offline Unit Tests (OpenTrack, CCTrack, Bridgehead OSC, Supperware SysEx)
// ============================================================================

fn encodeCobsForTest(src: []const u8, dst: []u8) usize {
    var read_idx: usize = 0;
    var write_idx: usize = 1;
    var code_idx: usize = 0;
    var code: u8 = 1;
    while (read_idx < src.len) : (read_idx += 1) {
        if (src[read_idx] == 0) {
            dst[code_idx] = code;
            code_idx = write_idx;
            write_idx += 1;
            code = 1;
        } else {
            dst[write_idx] = src[read_idx];
            write_idx += 1;
            code += 1;
            if (code == 0xFF) {
                dst[code_idx] = code;
                code_idx = write_idx;
                write_idx += 1;
                code = 1;
            }
        }
    }
    dst[code_idx] = code;
    return write_idx;
}

fn buildCcTrackQuatFrame(ts_us: u32, w: f32, x: f32, y: f32, z: f32, recenter: bool) [CCTRACK_QUAT_FRAME_LEN]u8 {
    var raw: [CCTRACK_QUAT_FRAME_LEN]u8 = undefined;
    raw[0] = CCTRACK_QUAT_FRAME_TYPE;
    raw[1] = if (recenter) 0x01 else 0x00;
    std.mem.writeInt(u32, raw[2..6], ts_us, .little);
    std.mem.writeInt(u32, raw[6..10], @bitCast(w), .little);
    std.mem.writeInt(u32, raw[10..14], @bitCast(x), .little);
    std.mem.writeInt(u32, raw[14..18], @bitCast(y), .little);
    std.mem.writeInt(u32, raw[18..22], @bitCast(z), .little);
    const crc = crc16CcittFalse(raw[0..22]);
    std.mem.writeInt(u16, raw[22..24], crc, .little);
    return raw;
}

test "opentrack rejects wrong length, NaN, out-of-range degrees, and applies 3-bit axis inversion" {
    var pkt: [OPENTRACK_PACKET_LEN]u8 = undefined;
    const vals = [6]f64{ 0.0, 0.0, 0.0, 90.0, 0.0, 0.0 };
    for (vals, 0..) |v, i| {
        std.mem.writeInt(u64, pkt[i * 8 ..][0..8], @bitCast(v), .little);
    }

    // Wrong length rejected
    try std.testing.expect(parseOpenTrackPacket(pkt[0..47], 0, 1000) == null);

    // Valid +90 deg yaw
    const p1 = parseOpenTrackPacket(&pkt, 0, 1000).?;
    try std.testing.expectEqual(FLAG_TRACKING, p1.flags);
    try std.testing.expectApproxEqAbs(@as(f32, @floatCast(@sin(std.math.pi / 4.0))), p1.quat_xyzw[2], 1e-5);
    try std.testing.expectApproxEqAbs(@as(f32, @floatCast(@cos(std.math.pi / 4.0))), p1.quat_xyzw[3], 1e-5);

    // Axis invert bit 0 flips yaw sign
    const p2 = parseOpenTrackPacket(&pkt, 0x01, 2000).?;
    try std.testing.expectApproxEqAbs(-p1.quat_xyzw[2], p2.quat_xyzw[2], 1e-5);

    // Out-of-range angle (> 360 deg) rejected
    std.mem.writeInt(u64, pkt[24..32], @bitCast(@as(f64, 361.0)), .little);
    try std.testing.expect(parseOpenTrackPacket(&pkt, 0, 3000) == null);

    // NaN rejected
    std.mem.writeInt(u64, pkt[24..32], @bitCast(std.math.nan(f64)), .little);
    try std.testing.expect(parseOpenTrackPacket(&pkt, 0, 4000) == null);

    // Loopback check
    try std.testing.expect(isLoopbackIpv4NetOrder(std.mem.nativeToBig(u32, 0x7F000001)));
    try std.testing.expect(!isLoopbackIpv4NetOrder(std.mem.nativeToBig(u32, 0xC0A80101)));
}

test "cctrack COBS, CRC-16, u32 timestamp wrap, and 6-frame startup stale drop" {
    // Known CRC-16/CCITT-FALSE check vector: "123456789" -> 0x29B1
    try std.testing.expectEqual(@as(u16, 0x29B1), crc16CcittFalse("123456789"));

    var stream = CcTrackStream{};
    var cobs_buf: [64]u8 = undefined;

    // First 6 frames starting near u32::MAX must be dropped during startup warmup.
    const start_ts: u32 = std.math.maxInt(u32) - 5_000; // wraps across 0 after 2 frames
    for (0..CCTRACK_STARTUP_DROP_FRAMES) |i| {
        const ts: u32 = start_ts +% @as(u32, @intCast(i * 2500));
        const raw = buildCcTrackQuatFrame(ts, 1.0, 0.0, 0.0, 0.0, false);
        const enc_len = encodeCobsForTest(&raw, &cobs_buf);
        try std.testing.expect(stream.ingestCobsFrame(cobs_buf[0..enc_len], 10_000 + i * 2_500_000) == null);
    }
    try std.testing.expectEqual(@as(u64, CCTRACK_STARTUP_DROP_FRAMES), stream.frames_dropped_startup);

    // 7th frame (after u32 wrap) is accepted and preserves recenter bit.
    const ts7: u32 = start_ts +% @as(u32, CCTRACK_STARTUP_DROP_FRAMES * 2500);
    const raw7 = buildCcTrackQuatFrame(ts7, 0.70710678, 0.0, 0.0, 0.70710678, true);
    const enc7 = encodeCobsForTest(&raw7, &cobs_buf);
    const pose7 = stream.ingestCobsFrame(cobs_buf[0..enc7], 50_000_000).?;
    try std.testing.expectEqual(FLAG_TRACKING | FLAG_RECENTER, pose7.flags);
    try std.testing.expectApproxEqAbs(@as(f32, 0.70710678), pose7.quat_xyzw[2], 1e-4);
    try std.testing.expectApproxEqAbs(@as(f32, 0.70710678), pose7.quat_xyzw[3], 1e-4);

    // Corrupted CRC rejected.
    var bad_raw = raw7;
    bad_raw[23] ^= 0xFF;
    const bad_enc = encodeCobsForTest(&bad_raw, &cobs_buf);
    try std.testing.expect(stream.ingestCobsFrame(cobs_buf[0..bad_enc], 60_000_000) == null);

    // Backwards timestamp rejected.
    const back_raw = buildCcTrackQuatFrame(ts7 -% 5000, 1.0, 0.0, 0.0, 0.0, false);
    const back_enc = encodeCobsForTest(&back_raw, &cobs_buf);
    try std.testing.expect(stream.ingestCobsFrame(cobs_buf[0..back_enc], 70_000_000) == null);
}

test "bridgehead OSC validates paths, type tags, alignment, and big-endian floats" {
    // "/quaternions\0\0\0\0" (16) + ",ffff\0\0\0" (8) + 4 big-endian f32 (16) = 40 bytes
    var pkt: [40]u8 = [_]u8{0} ** 40;
    @memcpy(pkt[0..12], "/quaternions");
    @memcpy(pkt[16..21], ",ffff");
    std.mem.writeInt(u32, pkt[24..28], @bitCast(@as(f32, 0.70710678)), .big); // w
    std.mem.writeInt(u32, pkt[28..32], @bitCast(@as(f32, 0.0)), .big); // x
    std.mem.writeInt(u32, pkt[32..36], @bitCast(@as(f32, 0.0)), .big); // y
    std.mem.writeInt(u32, pkt[36..40], @bitCast(@as(f32, 0.70710678)), .big); // z

    const pose = parseBridgeheadOsc(&pkt, null, 0, 12345).?;
    try std.testing.expectApproxEqAbs(@as(f32, 0.70710678), pose.quat_xyzw[2], 1e-4);
    try std.testing.expectApproxEqAbs(@as(f32, 0.70710678), pose.quat_xyzw[3], 1e-4);

    // Wrong type tag rejected
    pkt[20] = 'i';
    try std.testing.expect(parseBridgeheadOsc(&pkt, null, 0, 12345) == null);

    // Non-4-byte aligned length rejected
    try std.testing.expect(parseBridgeheadOsc(pkt[0..39], null, 0, 12345) == null);
}

test "supperware USB-MIDI SysEx validates 7-bit cleanliness and decodes 14-bit quat and recenter" {
    // 14-bit signed 8191 (~+1.0) = 0x1FFF -> msb=0x3F, lsb=0x7F
    const quat_sysex = [_]u8{
        0xF0, 0x00, 0x21, 0x42, SUPPERWARE_MSG_QUAT,
        0x3F, 0x7F, // w ~= 1.0
        0x00, 0x00, // x = 0
        0x00, 0x00, // y = 0
        0x00, 0x00, // z = 0
        0xF7,
    };
    const pose = parseSupperwareSysEx(&quat_sysex, 0, 999).?;
    try std.testing.expectApproxEqAbs(@as(f32, 1.0), pose.quat_xyzw[3], 1e-4);

    // Non-7-bit byte inside SysEx rejected
    var bad_sysex = quat_sysex;
    bad_sysex[6] = 0x80;
    try std.testing.expect(parseSupperwareSysEx(&bad_sysex, 0, 999) == null);

    // Recenter SysEx sets RECENTER bit 2
    const recenter_sysex = [_]u8{ 0xF0, 0x00, 0x21, 0x42, SUPPERWARE_MSG_RECENTER, 0xF7 };
    const rec = parseSupperwareSysEx(&recenter_sysex, 0, 1000).?;
    try std.testing.expectEqual(FLAG_TRACKING | FLAG_RECENTER, rec.flags);
}
