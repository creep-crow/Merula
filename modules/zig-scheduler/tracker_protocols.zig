//! CCTrack CDC and Supperware quaternion inputs. Only UsbReader touches the OS,
//! on the scheduler's tracker thread. All decoders use fixed storage and the
//! receiver's QPC time. The MCU clock is only used to establish freshness.
const std = @import("std");
const c = @import("common.zig").c;
const HeadPose = @import("binaural.zig").HeadPose;

/// Use the session freshness limit for both pose reporting and CDC recovery.
pub const stale_ns = 100 * std.time.ns_per_ms;

/// Both devices use [w,x,y,z] in front/left/up. Merula stores the head-to-world
/// rotation in right/front/up with scalar last. Keep the sign of equivalent
/// quaternions so the rendering timeline can choose its own shortest arc.
fn orientation(q: [4]f32, timestamp_ns: u64) ?HeadPose {
    if (timestamp_ns == 0) return null;
    var power: f32 = 0;
    for (q) |component| {
        if (!std.math.isFinite(component) or @abs(component) > 1.01) return null;
        power += component * component;
    }
    // The sensor reports a unit vector. Allow fixed-point quantization and
    // roundoff, but do not turn byte-swapped/subnormal samples into a pose.
    if (power < 0.98 or power > 1.02) return null;
    const scale = 1 / @sqrt(power);
    return .{
        .quat_xyzw = .{ -q[2] * scale, q[1] * scale, q[3] * scale, q[0] * scale },
        .pos_xyz_m = .{ 0, 0, 0 },
        .timestamp_ns = timestamp_ns,
        .flags = 1,
    };
}

/// Bridgehead profile contract: literal OSC address, ,ffff, head-to-world
/// wxyz. Profiles.txt and the UDP port are configurable. Reject bundles,
/// non-zero padding, extra arguments and packet suffixes.
pub fn parseOsc(bytes: []const u8, expected_path: []const u8, timestamp_ns: u64) ?HeadPose {
    if (expected_path.len < 2 or expected_path[0] != '/' or expected_path.len >= bytes.len) return null;
    if (!std.mem.startsWith(u8, bytes, expected_path) or std.mem.indexOfScalar(u8, expected_path, 0) != null) return null;
    const addr_len = std.mem.alignForward(usize, expected_path.len + 1, 4);
    const tags = ",ffff\x00\x00\x00";
    if (bytes.len != addr_len + tags.len + 16) return null;
    for (bytes[expected_path.len..addr_len]) |pad| if (pad != 0) return null;
    if (!std.mem.startsWith(u8, bytes[addr_len..], tags)) return null;
    const args = bytes[addr_len + tags.len ..];
    var q: [4]f32 = undefined;
    for (&q, 0..) |*component, i| {
        component.* = @bitCast(std.mem.readInt(u32, args[4 * i ..][0..4], .big));
    }
    return orientation(q, timestamp_ns);
}

/// Supperware ht-api-juce Tracker.h, processSysex message 40/01. Accept a
/// complete MIDI SysEx packet, including F0 and F7. Q2.11 signed fixed point
/// uses two 7-bit MIDI data bytes, high bits first.
pub fn parseSupperwareSysEx(bytes: []const u8, timestamp_ns: u64) ?HeadPose {
    const header = "\xf0\x00\x21\x42\x40\x01";
    if (bytes.len != header.len + 8 + 1 or bytes[bytes.len - 1] != 0xf7 or !std.mem.startsWith(u8, bytes, header)) return null;
    var q: [4]f32 = undefined;
    for (&q, 0..) |*component, i| {
        const pair = bytes[header.len + 2 * i ..][0..2];
        if (pair[0] | pair[1] >= 0x80) return null;
        const word: u14 = (@as(u14, pair[0]) << 7) | pair[1];
        const signed: i14 = @bitCast(word);
        component.* = @as(f32, @floatFromInt(signed)) / 2048;
    }
    return orientation(q, timestamp_ns);
}

pub const ProtocolStats = struct {
    received: u64 = 0,
    rejected: u64 = 0,
    stale: u64 = 0,
    // Valid CCTrack control/status packets consume a frame but do not carry
    // an orientation. Keep them separate from rejected packets so telemetry
    // does not report expected control traffic as dropped poses.
    ignored: u64 = 0,
};

// mpollow/CCTrack docs/protocol.md §1. CRC-16/CCITT-FALSE covers type
// and payload. The two checksum bytes are little-endian on the wire.
fn crc16Ccitt(data: []const u8) u16 {
    var crc: u16 = 0xffff;
    for (data) |byte| {
        crc ^= @as(u16, byte) << 8;
        for (0..8) |_| crc = if (crc & 0x8000 != 0) (crc << 1) ^ 0x1021 else crc << 1;
    }
    return crc;
}

fn decodeCobs(body: []const u8, out: []u8) ?[]const u8 {
    var read: usize = 0;
    var write: usize = 0;
    while (read < body.len) {
        const code = body[read];
        if (code == 0) return null;
        read += 1;
        const count = code - 1;
        if (read + count > body.len or write + count > out.len) return null;
        @memcpy(out[write .. write + count], body[read .. read + count]);
        read += count;
        write += count;
        if (code != 255 and read < body.len) {
            if (write == out.len) return null;
            out[write] = 0;
            write += 1;
        }
    }
    return out[0..write];
}

pub const CcTrackDecoder = struct {
    body: [256]u8 = undefined,
    filled: usize = 0,
    overflow: bool = false,
    remaining: u8 = 6,
    streaming: bool = false,
    last_us: u32 = 0,
    // Anchor the startup window and then the last accepted QUAT in host
    // time. Empty polls, corrupt packets and rejected clocks cannot renew it.
    reference_ns: u64 = 0,
    // A serial handle can retain a pre-open FIFO. Treat the first sequence as
    // a reacquisition until six live intervals have elapsed on the host clock.
    reacquiring: bool = true,

    fn fresh(self: *CcTrackDecoder, ts_us: u32, now_ns: u64) bool {
        if (self.reference_ns == 0) self.reference_ns = now_ns;
        // Opening the port does not flush TinyUSB's transmit FIFO. Discard
        // six valid samples, then require a live ~2.5 ms step. A gap between
        // that backlog and a live sample starts a new candidate pair.
        if (self.remaining > 0) {
            self.remaining -= 1;
            self.last_us = ts_us;
            return false;
        }
        const delta = ts_us -% self.last_us;
        if (!self.streaming) {
            self.last_us = ts_us;
            if (delta < 1000 or delta > 5500) return false;
            // A single queued burst can contain an entire old startup
            // sequence. Require six minimum live intervals in QPC time too.
            if (self.reacquiring and now_ns -| self.reference_ns < 6 * std.time.ns_per_ms) return false;
            self.streaming = true;
            self.reacquiring = false;
        } else {
            // RFC 1982-style half-range comparison. Dropped samples are fine.
            // Replayed packets cannot push the reference backwards.
            if (delta == 0 or delta >= 0x8000_0000) return false;
            self.last_us = ts_us;
        }
        self.reference_ns = now_ns;
        return true;
    }

    fn frame(self: *CcTrackDecoder, timestamp_ns: u64, stats: *ProtocolStats) ?HeadPose {
        stats.received +|= 1;
        var decoded: [256]u8 = undefined;
        const bytes = if (self.overflow) null else decodeCobs(self.body[0..self.filled], &decoded);
        const packet = bytes orelse {
            stats.rejected +|= 1;
            return null;
        };
        if (packet.len < 3 or crc16Ccitt(packet[0 .. packet.len - 2]) != std.mem.readInt(u16, packet[packet.len - 2 ..][0..2], .little)) {
            stats.rejected +|= 1;
            return null;
        }
        // Status and command acknowledgements are valid non-orientation
        // traffic. Count them separately so they cannot inflate dropped.
        if (packet[0] == 0x02 or packet[0] == 0x11) {
            stats.ignored +|= 1;
            return null;
        }
        const payload = packet[1 .. packet.len - 2];
        // flags bit 0 is a sticky MCU rezero status, never a host recenter pulse.
        if (packet[0] != 1 or payload.len != 24 or payload[0] & 0xfe != 0 or payload[1] > 3 or payload[22] != 0 or payload[23] != 0) {
            stats.rejected +|= 1;
            return null;
        }
        var q: [4]f32 = undefined;
        for (&q, 0..) |*component, i| {
            const value: f32 = @bitCast(std.mem.readInt(u32, payload[2 + 4 * i ..][0..4], .little));
            // Factory head-tracking mode (conjugate_output=1) already sends
            // compensation. Restore head orientation before renderer inversion.
            component.* = if (i == 0) value else -value;
        }
        const pose = orientation(q, timestamp_ns) orelse {
            stats.rejected +|= 1;
            return null;
        };
        if (!self.fresh(std.mem.readInt(u32, payload[18..22], .little), timestamp_ns)) {
            stats.stale +|= 1;
            return null;
        }
        return pose;
    }

    /// Stream-oriented CDC decoder. A partial body survives read boundaries.
    /// If a batch contains multiple valid orientations, return only the newest.
    pub fn feed(self: *CcTrackDecoder, bytes: []const u8, timestamp_ns: u64, stats: *ProtocolStats) ?HeadPose {
        // A reset or long suspend can leave the serial handle open while
        // the MCU clock jumps outside the half-range. Restart the startup
        // filter after a dropout and never complete a pre-gap partial frame.
        if (self.reference_ns != 0 and timestamp_ns -| self.reference_ns > stale_ns)
            self.* = .{ .reacquiring = true };
        var newest: ?HeadPose = null;
        for (bytes) |byte| {
            if (byte == 0) {
                if (self.filled != 0) {
                    if (self.frame(timestamp_ns, stats)) |pose| newest = pose;
                }
                self.filled = 0;
                self.overflow = false;
            } else if (self.filled < self.body.len) {
                self.body[self.filled] = byte;
                self.filled += 1;
            } else {
                self.overflow = true;
            }
        }
        return newest;
    }
};

// translate-c treats the DWORD bitfield in winbase.h DCB as opaque. Use
// aligned storage and let Win32 read and update the device's packed settings.
const DcbStorage = [7]u32;

fn setCdcLineCoding(state: *DcbStorage) !void {
    const settings = "baud=115200 parity=n data=8 stop=1 xon=off octs=off odsr=off dtr=on rts=on idsr=off";
    if (c.BuildCommDCBA(settings, @ptrCast(state)) == 0) return error.TrackerSerialConfigure;
    // BuildCommDCB preserves unspecified bitfields. A previous terminal may
    // have enabled fNull, which would silently discard every COBS delimiter.
    // winbase.h DCB DWORD 2: fBinary, fErrorChar, fNull, fAbortOnError.
    const corrupt_stream: u32 = (1 << 10) | (1 << 11) | (1 << 14);
    state[2] = (state[2] & ~corrupt_stream) | 1;
}

pub const UsbReader = struct {
    handle: c.HANDLE,
    previous_state: DcbStorage,
    previous_timeouts: c.COMMTIMEOUTS,
    data: [batch_limit]u8 = undefined,
    count: c.DWORD = 0,
    decoder: CcTrackDecoder = .{},
    stats: ProtocolStats = .{},

    pub fn init(serial_port: u16) !UsbReader {
        if (serial_port == 0 or serial_port > 4096) return error.InvalidTrackerPort;
        var path_buffer: [24]u8 = undefined;
        const path = try std.fmt.bufPrintZ(&path_buffer, "\\\\.\\COM{d}", .{serial_port});
        const handle = c.CreateFileA(path.ptr, c.GENERIC_READ | c.GENERIC_WRITE, 0, null, c.OPEN_EXISTING, 0, null);
        if (handle == c.INVALID_HANDLE_VALUE) return error.TrackerSerialOpen;
        errdefer _ = c.CloseHandle(handle);
        var state = std.mem.zeroes(DcbStorage);
        state[0] = @sizeOf(DcbStorage);
        var timeouts: c.COMMTIMEOUTS = undefined;
        if (c.GetFileType(handle) != c.FILE_TYPE_CHAR or c.GetCommState(handle, @ptrCast(&state)) == 0 or c.GetCommTimeouts(handle, &timeouts) == 0)
            return error.TrackerSerialState;
        // A previous terminal or tracker process can leave stale COBS bytes
        // in the driver FIFO. Drop pending RX data before configuring the
        // live session while preserving TX state for the caller.
        if (c.PurgeComm(handle, c.PURGE_RXCLEAR) == 0) return error.TrackerSerialFlush;
        var configured = state;
        try setCdcLineCoding(&configured);
        if (c.SetCommState(handle, @ptrCast(&configured)) == 0) return error.TrackerSerialConfigure;
        errdefer _ = c.SetCommState(handle, @ptrCast(&state));
        // Synchronous first-byte mode drains any queued burst immediately,
        // otherwise blocks until the first byte arrives or 20 ms elapses.
        // Without FILE_FLAG_OVERLAPPED, no overlapped operation can outlive deinit.
        var first_byte = firstByteTimeouts();
        if (c.SetCommTimeouts(handle, &first_byte) == 0) return error.TrackerSerialTimeouts;
        return .{ .handle = handle, .previous_state = state, .previous_timeouts = timeouts };
    }

    const batch_limit = 4096;

    fn firstByteTimeouts() c.COMMTIMEOUTS {
        var timeouts = std.mem.zeroes(c.COMMTIMEOUTS);
        timeouts.ReadIntervalTimeout = c.MAXDWORD;
        timeouts.ReadTotalTimeoutMultiplier = c.MAXDWORD;
        timeouts.ReadTotalTimeoutConstant = 20;
        return timeouts;
    }

    pub fn wait(self: *UsbReader) !bool {
        self.count = 0;
        if (c.ReadFile(self.handle, &self.data, self.data.len, &self.count, null) == 0)
            return error.TrackerSerialRead;
        return self.count > 0;
    }

    fn consume(self: *UsbReader, bytes: []const u8, timestamp_ns: u64) ?HeadPose {
        const candidate = self.decoder.feed(bytes, timestamp_ns, &self.stats);
        // A full buffer can hide still-newer input after a scheduler stall.
        // Do not publish a backlogged orientation with a fresh QPC timestamp.
        // Keep the partial frame and let the next bounded read drain the rest.
        return if (bytes.len == batch_limit) null else candidate;
    }

    pub fn read(self: *UsbReader, timestamp_ns: u64) !?HeadPose {
        const count = self.count;
        self.count = 0;
        return self.consume(self.data[0..count], timestamp_ns);
    }

    pub fn deinit(self: *UsbReader) void {
        _ = c.SetCommTimeouts(self.handle, &self.previous_timeouts);
        _ = c.SetCommState(self.handle, @ptrCast(&self.previous_state));
        _ = c.CloseHandle(self.handle);
    }
};

const expect = std.testing.expect;
const expectEqual = std.testing.expectEqual;

// Fixtures assembled independently from the stream decoder. A 27-byte body
// always has a single byte of COBS overhead, then one zero delimiter.
fn fixtureFrame(time_us: u32, wxyz: [4]f32) [29]u8 {
    var raw = [_]u8{0} ** 27;
    raw[0..3].* = .{ 1, 1, 3 };
    for (wxyz, 0..) |component, i| {
        std.mem.writeInt(u32, raw[3 + i * 4 ..][0..4], @bitCast(component), .little);
    }
    std.mem.writeInt(u32, raw[19..23], time_us, .little);
    std.mem.writeInt(u16, raw[25..27], crc16Ccitt(raw[0..25]), .little);
    var encoded: [29]u8 = undefined;
    var code_at: usize = 0;
    for (raw, 1..) |byte, index| {
        if (byte == 0) {
            encoded[code_at] = @intCast(index - code_at);
            code_at = index;
        } else {
            encoded[index] = byte;
        }
    }
    encoded[code_at] = @intCast(28 - code_at);
    encoded[28] = 0;
    return encoded;
}

const identity = [4]f32{ 1, 0, 0, 0 };

test "CCTrack CRC reference, six startup frames, timer wrap and axis conversion" {
    try expectEqual(@as(u16, 0x29b1), crc16Ccitt("123456789"));
    // Python struct.pack('<BBBffffIxx', 1, 1, 3, .5, -.5, .5, -.5, 321)
    // with binascii.crc_hqx(payload, 0xffff) and COBS, no decoder helpers.
    const reference = "\x04\x01\x01\x03\x01\x01\x02\x3f\x01\x01\x02\xbf\x01\x01\x02\x3f\x01\x01\x04\xbf\x41\x01\x01\x01\x01\x03\xfb\xf0\x00";
    try std.testing.expectEqualSlices(u8, reference, &fixtureFrame(321, .{ 0.5, -0.5, 0.5, -0.5 }));

    var decoder: CcTrackDecoder = .{};
    var stats: ProtocolStats = .{};
    var time_us = @as(u32, 321) -% 15_000;
    for (0..6) |sample| {
        const frame = fixtureFrame(time_us, identity);
        try expect(decoder.feed(&frame, 100_000 + sample * 2_500_000, &stats) == null);
        time_us +%= 2500;
    }
    try expectEqual(@as(u32, 321), time_us);
    try expect(decoder.feed(reference[0..15], 15_000_000, &stats) == null);
    const got = decoder.feed(reference[15..], 15_100_000, &stats).?;
    try expectEqual(HeadPose{ .quat_xyzw = .{ 0.5, 0.5, 0.5, 0.5 }, .flags = 1, .pos_xyz_m = .{ 0, 0, 0 }, .timestamp_ns = 15_100_000 }, got);
    try expectEqual(ProtocolStats{ .received = 7, .stale = 6 }, stats);
    // Reject a duplicate and a prior frame, without rewinding the timeline.
    try expect(decoder.feed(reference, 15_200_000, &stats) == null);
    try expect(decoder.feed(&fixtureFrame(70, identity), 15_300_000, &stats) == null);
    try expect(decoder.feed(&fixtureFrame(320, identity), 15_400_000, &stats) == null);
    try expect(decoder.feed(&fixtureFrame(50_321, identity), 15_500_000, &stats) != null);
    try expectEqual(ProtocolStats{ .received = 11, .stale = 9 }, stats);
}

test "CCTrack discontinuous startup, batched 400 Hz frames and partial reads" {
    var decoder: CcTrackDecoder = .{};
    var stats: ProtocolStats = .{};
    for (0..6) |i| {
        try expect(decoder.feed(&fixtureFrame(@intCast(i * 2500), identity), 999, &stats) == null);
    }
    try expect(decoder.feed(&fixtureFrame(800_000, identity), 2000, &stats) == null);
    const first = fixtureFrame(802_500, identity);
    const last = fixtureFrame(805_000, .{ 0, 0, 0, -1 });
    const packets = first ++ last;
    var sample: ?HeadPose = null;
    for (packets, 0..) |byte, i| {
        sample = decoder.feed(&.{byte}, 7_000_000 + i, &stats);
        try expect((sample != null) == (i == 28 or i == 57));
    }
    try expectEqual(@as(f32, 1), sample.?.quat_xyzw[2]);
    const batch = fixtureFrame(807_500, identity) ++ fixtureFrame(810_000, .{ 0, 0, -1, 0 });
    const got = decoder.feed(&batch, 8_000_000, &stats).?;
    try expectEqual([4]f32{ -1, 0, 0, 0 }, got.quat_xyzw);
    try expectEqual(ProtocolStats{ .received = 11, .stale = 7 }, stats);
}

test "CCTrack reacquires after an MCU reset or a long host suspend on the same handle" {
    const step = 2500 * std.time.ns_per_us;
    const start = 10 * std.time.ns_per_s;
    for ([_]u64{ 1, 2400 }) |gap_s| {
        var reader = UsbReader{ .handle = null, .previous_state = undefined, .previous_timeouts = undefined };
        for (0..7) |i| {
            const frame = fixtureFrame(@intCast(300_000_000 + i * 2500), identity);
            try expect((reader.consume(&frame, start + i * step) != null) == (i == 6));
        }
        const last = start + 6 * step;
        const partial = fixtureFrame(300_017_500, .{ 0, 0, 0, -1 });
        try expect(reader.consume(partial[0..28], last + step) == null);
        for (3..150) |ms| try expect(reader.consume("", last + ms * std.time.ns_per_ms) == null);
        const now = last + gap_s * std.time.ns_per_s;
        try expect(reader.consume(partial[28..], now) == null);
        const epoch: u32 = if (gap_s == 1) 0 else 2_700_015_000;
        for (0..8) |i| {
            const frame = fixtureFrame(epoch + @as(u32, @intCast(i * 2500)), identity);
            try expect((reader.consume(&frame, now + i * step) != null) == (i >= 6));
        }
        try expectEqual(ProtocolStats{ .received = 15, .stale = 12 }, reader.stats);
    }
}

test "CCTrack preserves the 100 ms boundary and ignores burst replay after a dropout" {
    var decoder: CcTrackDecoder = .{};
    var stats: ProtocolStats = .{};
    const start = 10 * std.time.ns_per_s;
    for (0..7) |i| _ = decoder.feed(&fixtureFrame(@intCast(2500 * i), identity), start + i * 2_500_000, &stats);
    const last = start + 115 * std.time.ns_per_ms;
    try expect(decoder.feed(&fixtureFrame(115_000, identity), last, &stats) != null);
    for (1..101) |ms| try expect(decoder.feed(&fixtureFrame(2500, identity), last + ms * std.time.ns_per_ms, &stats) == null);
    const now = last + 100 * std.time.ns_per_ms + 1;
    var burst: [8 * 29]u8 = undefined;
    for (0..8) |i| burst[i * 29 ..][0..29].* = fixtureFrame(@intCast(i * 2500), identity);
    try expect(decoder.feed(&burst, now, &stats) == null);
    try expect(decoder.feed(&fixtureFrame(20_000, identity), now + 1, &stats) == null);
    try expect(decoder.feed(&fixtureFrame(22_500, identity), now + 6 * std.time.ns_per_ms, &stats) != null);
    try expect(decoder.feed(&fixtureFrame(22_500, identity), now + 7 * std.time.ns_per_ms, &stats) == null);
    try expect(decoder.feed(&fixtureFrame(20_000, identity), now + 8 * std.time.ns_per_ms, &stats) == null);
}

test "CCTrack invalid frames do not advance startup or desynchronize the stream" {
    var decoder: CcTrackDecoder = .{};
    var stats: ProtocolStats = .{};
    var broken = fixtureFrame(123, identity);
    broken[1] ^= 0x40;
    try expect(decoder.feed(&broken, 1, &stats) == null);
    try expect(decoder.feed("\x7f\x01\x00\x00", 1, &stats) == null);
    try expect(decoder.feed(&([_]u8{0x55} ** 800 ++ [_]u8{0}), 1, &stats) == null);
    try expect(decoder.feed(&fixtureFrame(1, .{ 0, 0, 0, 0 }), 1, &stats) == null);
    try expect(decoder.feed(&fixtureFrame(2, .{ std.math.nan(f32), 0, 0, 0 }), 1, &stats) == null);
    try expect(decoder.feed(&fixtureFrame(3, identity), 0, &stats) == null);
    try expectEqual(ProtocolStats{ .received = 6, .rejected = 6 }, stats);
    for (0..7) |i| {
        const frame = fixtureFrame(@intCast(i * 2500), identity);
        try expect((decoder.feed(&frame, i * 2_500_000 + 1, &stats) != null) == (i == 6));
    }
    try expectEqual(ProtocolStats{ .received = 13, .rejected = 6, .stale = 6 }, stats);
}

test "a saturated CCTrack read never labels a backlogged pose as current" {
    var reader = UsbReader{ .handle = null, .previous_state = undefined, .previous_timeouts = undefined };
    var burst: [142 * 29]u8 = undefined;
    for (0..142) |i| {
        const q = if (i == 141) [4]f32{ 0, 0, 0, -1 } else identity;
        burst[i * 29 ..][0..29].* = fixtureFrame(@intCast(i * 2500), q);
    }
    try expect(reader.consume(burst[0..UsbReader.batch_limit], 1000) == null);
    const got = reader.consume(burst[UsbReader.batch_limit..], 7_000_000).?;
    try expectEqual([4]f32{ 0, 0, 1, 0 }, got.quat_xyzw);
    try expectEqual(@as(u64, 7_000_000), got.timestamp_ns);
    try expectEqual(ProtocolStats{ .received = 142, .stale = 141 }, reader.stats);
}

test "Supperware MIDI signed Q2.11, SysEx boundaries and manufacturer" {
    // (w,x,y,z)=(1/2,-1/2,1/2,1/2)
    var packet = [_]u8{ 0xf0, 0, 0x21, 0x42, 0x40, 1, 8, 0, 0x78, 0, 8, 0, 8, 0, 0xf7 };
    const got = parseSupperwareSysEx(&packet, 90).?;
    try expectEqual([4]f32{ -0.5, -0.5, 0.5, 0.5 }, got.quat_xyzw);
    try expectEqual(@as(u64, 90), got.timestamp_ns);
    try expect(parseSupperwareSysEx(packet[1..], 90) == null);
    try expect(parseSupperwareSysEx(packet[0..14], 90) == null);
    for (0..packet.len) |i| {
        packet[i] ^= 0x80;
        try expect(parseSupperwareSysEx(&packet, 90) == null);
        packet[i] ^= 0x80;
    }
}

test "Bridgehead OSC checks profile, padding, argument types, packet extent and endianness" {
    const address = "/SceneRotator/quaternions";
    const prefix = address ++ "\x00\x00\x00,ffff\x00\x00\x00";
    const args = "\x3f\x00\x00\x00\x3f\x00\x00\x00\xbf\x00\x00\x00\x3f\x00\x00\x00";
    const packet = prefix ++ args;
    const got = parseOsc(packet, address, 1234).?;
    try expectEqual([4]f32{ 0.5, 0.5, 0.5, 0.5 }, got.quat_xyzw);
    try expectEqual(@as(u64, 1234), got.timestamp_ns);
    try expect(parseOsc(packet, "/other", 1) == null);
    try expect(parseOsc(packet, "", 1) == null);
    try expect(parseOsc(packet, address, 0) == null);
    for (0..packet.len) |end| try expect(parseOsc(packet[0..end], address, 1) == null);
    try expect(parseOsc(packet ++ "\x00", address, 1) == null);
    var altered = packet.*;
    for (0..prefix.len) |i| {
        altered[i] ^= 1;
        try expect(parseOsc(&altered, address, 1) == null);
        altered[i] ^= 1;
    }
    const le = "\x00\x00\x80\x3f" ++ "\x00" ** 12;
    const nan = "\x7f\xc0\x00\x00" ++ "\x00" ** 12;
    try expect(parseOsc(prefix ++ le, address, 1) == null);
    try expect(parseOsc(prefix ++ nan, address, 1) == null);
    const custom = "/imu\x00\x00\x00\x00,ffff\x00\x00\x00" ++ args;
    try expectEqual(got, parseOsc(custom, "/imu", 1234).?);
}

test "serial bounds are checked before attempting to open a device" {
    try std.testing.expectError(error.InvalidTrackerPort, UsbReader.init(0));
    try std.testing.expectError(error.InvalidTrackerPort, UsbReader.init(4097));
    std.testing.refAllDecls(UsbReader);
}

test "Win32 parses the CCTrack serial settings without a device" {
    var state = std.mem.zeroes(DcbStorage);
    state[0] = @sizeOf(DcbStorage);
    state[2] = 0x4c00; // Previous terminal with NUL filtering and abort on error.
    try setCdcLineCoding(&state);
    try expectEqual(@as(u32, 115200), state[1]);
    try expectEqual(@as(u32, 1), state[2] & 0x4c01);
    // DCB ByteSize, Parity and StopBits from winbase.h.
    try std.testing.expectEqualSlices(u8, &.{ 8, 0, 0 }, std.mem.asBytes(&state)[18..21]);
}

test "UsbReader configures synchronous first-byte 20 ms timeouts without overlapped I/O" {
    const timeouts = UsbReader.firstByteTimeouts();
    try expectEqual(c.MAXDWORD, timeouts.ReadIntervalTimeout);
    try expectEqual(c.MAXDWORD, timeouts.ReadTotalTimeoutMultiplier);
    try expectEqual(@as(c.DWORD, 20), timeouts.ReadTotalTimeoutConstant);
    try expectEqual(@as(c.DWORD, 0), timeouts.WriteTotalTimeoutMultiplier);
    try expectEqual(@as(c.DWORD, 0), timeouts.WriteTotalTimeoutConstant);
    try expect(!@hasField(UsbReader, "operation"));

    var reader = UsbReader{ .handle = null, .previous_state = undefined, .previous_timeouts = undefined };
    const step = 2500 * std.time.ns_per_us;
    const start = 10 * std.time.ns_per_s;
    for (0..7) |i| {
        const frame = fixtureFrame(@intCast(100_000 + i * 2500), identity);
        @memcpy(reader.data[0..frame.len], &frame);
        reader.count = frame.len;
        const pose = try reader.read(start + i * step);
        try expect((pose != null) == (i == 6));
        try expectEqual(@as(c.DWORD, 0), reader.count);
        if (pose) |got| try expectEqual(start + i * step, got.timestamp_ns);
    }
    // Subsequent empty read does not replay the previously buffered frame.
    try expect((try reader.read(start + 8 * step)) == null);
    try expectEqual(ProtocolStats{ .received = 7, .stale = 6 }, reader.stats);
}
