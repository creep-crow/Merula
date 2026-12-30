//! One session-owned I/O thread, independent of audio callbacks and the
//! slower telemetry poll. Only complete, validated observations cross the FFI.
const std = @import("std");
const c = @import("common.zig").c;
const binaural = @import("binaural.zig");
const protocols = @import("tracker_protocols.zig");
const Pose = binaural.HeadPose;
const Config = binaural.HeadTracking;
const Source = binaural.Tracker;
const loopback = [4]u8{ 127, 0, 0, 1 };
const stale_ns = protocols.stale_ns;
const recenter_lifetime_us = 500 * std.time.us_per_ms;

// Match Croksor exactly, including its floor division and wide intermediate.
fn qpcNs() u64 {
    const windows = std.os.windows;
    const ticks: u128 = windows.QueryPerformanceCounter();
    return @intCast(ticks * std.time.ns_per_s / windows.QueryPerformanceFrequency());
}

/// Shared monotonic request clock for the controller and its session host.
pub fn requestTimeUs() u64 {
    return qpcNs() / std.time.ns_per_us;
}

/// OpenTrack's six little-endian doubles are in centimetres and degrees.
/// Use the camera view (left, up, back) for translations. Intrinsic yaw,
/// pitch and roll become rotations around up, right and front respectively.
/// Axis bits 0, 1 and 2 reverse the corresponding Euler angle *before*
/// composition. OpenTrack's positive roll is right-ear-down in Merula's RFU
/// frame, hence the default roll has the same sign as +Y. Normalization and
/// the rig's recenter state belong to Rust.
fn openTrack(bytes: []const u8, invert: u8, timestamp_ns: u64) ?Pose {
    if (bytes.len != 48 or invert > 7 or timestamp_ns == 0) return null;
    var data: [6]f64 = undefined;
    inline for (&data, 0..) |*v, i| {
        v.* = @bitCast(std.mem.readInt(u64, bytes[i * 8 ..][0..8], .little));
        // The downstream position limit is 10^6 metres. Reject before the
        // f64-to-f32 cast so an out-of-range value cannot round back in.
        if (!std.math.isFinite(v.*) or @abs(v.*) > (if (i < 3) 1e8 else 360.0)) return null;
    }
    const half_rad = std.math.pi / 360.0;
    const yaw = (if (invert & 1 == 0) -data[3] else data[3]) * half_rad;
    const pitch = (if (invert & 2 == 0) data[4] else -data[4]) * half_rad;
    const roll = (if (invert & 4 == 0) data[5] else -data[5]) * half_rad;
    const sy, const cy = .{ @sin(yaw), @cos(yaw) };
    const sp, const cp = .{ @sin(pitch), @cos(pitch) };
    const sr, const cr = .{ @sin(roll), @cos(roll) };
    // q = q_z(yaw) * q_x(pitch) * q_y(roll), scalar last.
    return .{
        .quat_xyzw = .{
            @floatCast(cy * sp * cr - sy * cp * sr),
            @floatCast(cy * cp * sr + sy * sp * cr),
            @floatCast(cy * sp * sr + sy * cp * cr),
            @floatCast(cy * cp * cr - sy * sp * sr),
        },
        .pos_xyz_m = .{ @floatCast(-data[0] / 100), @floatCast(-data[2] / 100), @floatCast(data[1] / 100) },
        .timestamp_ns = timestamp_ns,
        .flags = 3,
    };
}

/// The telemetry projection deliberately excludes coordinates, paths and
/// device identities. Age describes FFI publication, not wall-to-ear latency.
pub const Report = struct {
    source: []const u8,
    fresh: bool,
    fault: ?[]const u8,
    faultDetail: ?[]const u8 = null,
    received: u64,
    rejected: u64,
    published: u64,
    dropped: u64,
    ageUs: ?u64,

    // Preserve the legacy 8-field wire shape whenever faultDetail is null.
    pub fn jsonStringify(self: Report, stream: anytype) !void {
        try stream.beginObject();
        inline for (std.meta.fields(Report)) |field| {
            if (!std.mem.eql(u8, field.name, "faultDetail") or self.faultDetail != null) {
                try stream.objectField(field.name);
                try stream.write(@field(self, field.name));
            }
        }
        try stream.endObject();
    }
};

const Fault = enum(u64) { none, socket, device, publish, noData, stale };
pub const FaultDetail = enum(u64) {
    none,
    udpPortInUse,
    udpBindFailed,
    udpSocketFailed,
    serialInvalidPort,
    serialOpenFailed,
    serialConfigureFailed,
    serialReadFailed,
    midiInvalidDevice,
    midiAmbiguousDevice,
    midiDeviceUnavailable,
    midiDeviceRemoved,
    midiOpenFailed,
    midiLibraryUnavailable,
    midiBusy,
    midiIoFailed,
};

fn socketFaultDetail(err: anyerror) FaultDetail {
    return switch (err) {
        error.UdpPortInUse => .udpPortInUse,
        error.UdpBindFailed => .udpBindFailed,
        else => .udpSocketFailed,
    };
}

fn serialFaultDetail(err: anyerror) FaultDetail {
    return switch (err) {
        error.InvalidTrackerPort => .serialInvalidPort,
        error.TrackerSerialOpen => .serialOpenFailed,
        error.TrackerSerialState, error.TrackerSerialFlush, error.TrackerSerialConfigure, error.TrackerSerialTimeouts => .serialConfigureFailed,
        else => .serialReadFailed,
    };
}

fn midiFaultDetail(err: anyerror) FaultDetail {
    return switch (err) {
        error.InvalidMidiDevice => .midiInvalidDevice,
        error.AmbiguousMidiDevice => .midiAmbiguousDevice,
        error.MidiDeviceUnavailable => .midiDeviceUnavailable,
        error.MidiDeviceRemoved, error.MidiDeviceChanged => .midiDeviceRemoved,
        error.MidiOpen, error.MidiPrepare, error.MidiStart => .midiOpenFailed,
        error.MidiLibrary => .midiLibraryUnavailable,
        error.MidiBusy => .midiBusy,
        else => .midiIoFailed,
    };
}

const Counters = struct {
    received: u64 = 0,
    rejected: u64 = 0,
    ignored: u64 = 0,
    published: u64 = 0,
    last_ns: u64 = 0,
    fault: Fault = .none,
    fault_detail: FaultDetail = .none,

    fn report(self: Counters, source: Source, now: u64) Report {
        const elapsed = now -| self.last_ns;
        const fault = if (self.fault != .none) self.fault else if (self.last_ns == 0) Fault.noData else if (elapsed > stale_ns) Fault.stale else Fault.none;
        const detail: ?[]const u8 = if (self.fault != .none and self.fault_detail != .none) @tagName(self.fault_detail) else null;
        return .{
            .source = @tagName(source),
            .fresh = fault == .none,
            .fault = if (fault == .none) null else @tagName(fault),
            .faultDetail = detail,
            .received = self.received,
            .rejected = self.rejected,
            .published = self.published,
            .dropped = self.received -| self.rejected -| self.published -| self.ignored,
            .ageUs = if (self.last_ns == 0) null else elapsed / std.time.ns_per_us,
        };
    }
};

// Single writer. Each attempt reads a whole publication or discards it.
// Missing one telemetry poll is preferable to stalling the producer.
const Snapshot = struct {
    const Atomic = std.atomic.Value(u64);
    const fields = std.meta.fields(Counters);
    version: Atomic = Atomic.init(0),
    words: [fields.len]Atomic = [_]Atomic{Atomic.init(0)} ** fields.len,

    fn write(self: *Snapshot, counters: Counters) void {
        _ = self.version.fetchAdd(1, .seq_cst);
        inline for (fields, 0..) |field, i| {
            const v = @field(counters, field.name);
            self.words[i].store(if (field.type == Fault or field.type == FaultDetail) @intFromEnum(v) else v, .seq_cst);
        }
        _ = self.version.fetchAdd(1, .seq_cst);
    }

    fn read(self: *const Snapshot) ?Counters {
        for (0..3) |_| {
            const before = self.version.load(.seq_cst);
            if (before & 1 != 0) continue;
            var result: Counters = undefined;
            inline for (fields, 0..) |field, i| {
                const word = self.words[i].load(.seq_cst);
                @field(result, field.name) = if (field.type == Fault or field.type == FaultDetail) @enumFromInt(word) else word;
            }
            if (self.version.load(.seq_cst) == before) return result;
        }
        return null;
    }
};

const Receiver = struct {
    socket: c.SOCKET,
    pending: ?Pose = null,

    fn init(port: u16) !Receiver {
        // Own a Winsock reference even in isolation (including unit tests).
        var data: c.WSADATA = undefined;
        if (c.WSAStartup(0x0202, &data) != 0) return error.UdpSocketFailed;
        errdefer _ = c.WSACleanup();
        const socket = c.WSASocketW(c.AF_INET, c.SOCK_DGRAM, c.IPPROTO_UDP, null, 0, c.WSA_FLAG_NO_HANDLE_INHERIT);
        if (socket == c.INVALID_SOCKET) return error.UdpSocketFailed;
        errdefer _ = c.closesocket(socket);
        const exclusive: c_int = 1;
        if (c.setsockopt(socket, c.SOL_SOCKET, c.SO_EXCLUSIVEADDRUSE, @ptrCast(&exclusive), @sizeOf(c_int)) != 0)
            return error.UdpSocketFailed;
        var mode: c_ulong = 1;
        const fionbio: c_long = @bitCast(@as(u32, 0x8004667e));
        if (c.ioctlsocket(socket, fionbio, &mode) != 0) return error.UdpSocketFailed;
        const addr = std.net.Address.initIp4(loopback, port);
        if (c.bind(socket, @ptrCast(&addr.any), @intCast(addr.getOsSockLen())) != 0) {
            return switch (c.WSAGetLastError()) {
                c.WSAEADDRINUSE, c.WSAEACCES => error.UdpPortInUse,
                else => error.UdpBindFailed,
            };
        }
        return .{ .socket = socket };
    }

    fn deinit(self: *Receiver) void {
        _ = c.closesocket(self.socket);
        _ = c.WSACleanup();
    }

    fn wait(self: *Receiver) !bool {
        var descriptor = c.WSAPOLLFD{ .fd = self.socket, .events = c.POLLRDNORM, .revents = 0 };
        // Wakes on receipt. The timeout only bounds shutdown on a quiet port.
        const result = c.WSAPoll(&descriptor, 1, 20);
        if (result < 0 or (result > 0 and descriptor.revents & c.POLLRDNORM == 0)) return error.UdpSocketFailed;
        return result > 0;
    }

    // Drain to the newest *valid* observation. Limit each run so that a
    // continuously busy source cannot monopolize the thread during shutdown.
    // If more packets are pending, keep the candidate until the queue clears.
    fn drain(self: *Receiver, config: Config, counters: *Counters) !?Pose {
        for (0..128) |_| {
            var bytes: [256]u8 = undefined;
            var peer: std.net.Ip4Address = undefined;
            var peer_size: c_int = @sizeOf(@TypeOf(peer));
            const n = c.recvfrom(self.socket, &bytes, bytes.len, 0, @ptrCast(&peer), &peer_size);
            if (n == c.SOCKET_ERROR) {
                switch (c.WSAGetLastError()) {
                    c.WSAEWOULDBLOCK => {
                        defer self.pending = null;
                        return self.pending;
                    },
                    c.WSAEMSGSIZE => {
                        // An oversized datagram was consumed, never parse its prefix.
                        counters.received += 1;
                        counters.rejected += 1;
                        continue;
                    },
                    else => return error.UdpSocketFailed,
                }
            }
            const timestamp_ns = qpcNs();
            counters.received += 1;
            if (peer_size != @sizeOf(@TypeOf(peer)) or peer.sa.family != c.AF_INET or peer.sa.addr != std.net.Ip4Address.init(loopback, 0).sa.addr) {
                counters.rejected += 1;
                continue;
            }
            const packet = bytes[0..@intCast(n)];
            const sample = switch (config.source) {
                .opentrack => openTrack(packet, config.invertAxes, timestamp_ns),
                .osc => protocols.parseOsc(packet, config.oscPath, timestamp_ns),
                else => unreachable,
            };
            if (sample) |valid| {
                self.pending = valid;
            } else {
                counters.rejected += 1;
            }
        }
        // A saturated queue must still publish the newest valid sample from
        // this bounded batch. Clear the pending slot so the next pass drains
        // fresh input instead of publishing the same pose twice.
        const latest = self.pending;
        self.pending = null;
        return latest;
    }
};

const Apply = *const fn (?*anyopaque, *const Pose) callconv(.C) c_int;
const Target = struct { handle: *anyopaque, apply: Apply };

pub const Session = struct {
    config: Config = .{},
    targets: [5]Target = undefined, // Four fixed streams and an optional PCM owner.
    count: usize = 0,
    thread: ?std.Thread = null,
    stopping: std.Thread.ResetEvent = .{},
    status: Snapshot = .{},
    // Only the control thread queues requests, and only the sensor thread
    // consumes them. An acknowledgment is published after every target accepts.
    recenter_request: std.atomic.Value(u64) = std.atomic.Value(u64).init(0),
    recenter_seen: u64 = 0,
    recenter_applied: std.atomic.Value(u64) = std.atomic.Value(u64).init(0),

    /// Cache function and handle before the worker starts. Host teardown must
    /// join us before any of these pipelines can finish or unload the DLL.
    pub fn attach(self: *Session, lib: *std.DynLib, handle: ?*anyopaque) !void {
        if (self.thread != null or self.count >= self.targets.len) return error.InvalidTrackerTarget;
        self.targets[self.count] = .{
            .handle = handle orelse return error.InvalidTrackerTarget,
            .apply = lib.lookup(Apply, "nsp_pipeline_set_head_pose") orelse return error.ExternalTrackerUnavailable,
        };
        self.count += 1;
    }

    /// The owning host keeps its startup configuration alive through stop().
    /// Profile reloads never replace the tracker's OSC or MIDI identifiers.
    pub fn start(self: *Session, config: Config) !void {
        if (!config.enabled) return;
        try (binaural.Settings{ .headTracking = config }).validate();
        if (self.count == 0 or self.thread != null or self.stopping.isSet()) return error.InvalidTrackerTarget;
        self.config = config;
        // Probe the live ABI without inventing an observation or angular
        // velocity baseline while waiting for the sensor's first real frame.
        if (!self.apply(.{
            .quat_xyzw = .{ 0, 0, 0, 1 },
            .pos_xyz_m = .{ 0, 0, 0 },
            .timestamp_ns = 0,
            .flags = 0,
        })) return error.InvalidHeadPose;
        self.thread = try std.Thread.spawn(.{}, run, .{self});
    }

    pub fn stop(self: *Session) void {
        const thread = self.thread orelse return;
        self.stopping.set();
        thread.join();
        self.thread = null;
    }

    pub fn report(self: *const Session) ?Report {
        if (!self.config.enabled) return null;
        const counters = self.status.read() orelse return null;
        return counters.report(self.config.source, qpcNs());
    }

    pub fn requestRecenter(self: *Session, revision_us: u64) void {
        if (!self.config.enabled or revision_us <= self.recenter_request.load(.acquire)) return;
        const now = requestTimeUs();
        if (revision_us > now or now - revision_us > recenter_lifetime_us) return;
        self.recenter_request.store(revision_us, .release);
    }

    pub fn recentered(self: *const Session) ?u64 {
        const revision = self.recenter_applied.load(.acquire);
        return if (revision == 0) null else revision;
    }

    fn apply(self: *const Session, pose: Pose) bool {
        var accepted = true;
        for (self.targets[0..self.count]) |target| {
            if (target.apply(target.handle, &pose) != 0) accepted = false;
        }
        return accepted;
    }

    fn forward(self: *Session, counters: *Counters, sample: Pose) void {
        var pose = sample;
        const request = self.recenter_request.load(.acquire);
        var recenter = false;
        if (request > self.recenter_seen and request <= pose.timestamp_ns / std.time.ns_per_us) {
            // Never recenter on a disconnected device's first return. A
            // stale or failed command cannot affect subsequent movement.
            if (requestTimeUs() -| request <= recenter_lifetime_us and counters.last_ns != 0 and
                pose.timestamp_ns -| counters.last_ns <= stale_ns)
            {
                pose.flags |= 4;
                recenter = true;
            }
        }
        if (self.apply(pose)) {
            if (recenter) {
                self.recenter_seen = request;
                self.recenter_applied.store(request, .release);
            }
            counters.published += 1;
            counters.last_ns = pose.timestamp_ns;
            counters.fault = .none;
            counters.fault_detail = .none;
        } else {
            counters.fault = .publish;
            counters.fault_detail = .none;
        }
    }

    fn udp(self: *Session, counters: *Counters) !void {
        var receiver = try Receiver.init(self.config.port);
        defer receiver.deinit();
        counters.fault = .none;
        counters.fault_detail = .none;
        self.status.write(counters.*);
        while (!self.stopping.isSet()) {
            if (receiver.pending == null and !try receiver.wait()) continue;
            if (try receiver.drain(self.config, counters)) |pose| self.forward(counters, pose);
            // A pending pose has not been committed or dropped yet.
            if (receiver.pending == null) self.status.write(counters.*);
        }
    }

    fn device(self: *Session, counters: *Counters, comptime Reader: type, identifier: anytype) !void {
        var reader = try Reader.init(identifier);
        defer reader.deinit();
        counters.fault = .none;
        counters.fault_detail = .none;
        self.status.write(counters.*);
        const before = counters.*;
        while (!self.stopping.isSet()) {
            // Delegate blocking to the transport reader (20 ms idle timeout).
            // Capture QPC time after wait returns, and still call read() on
            // idle timeouts so MIDI checkIdentity runs every second.
            if (comptime @hasDecl(Reader, "wait")) {
                _ = try reader.wait();
                if (self.stopping.isSet()) break;
            }
            const pose = try reader.read(qpcNs());
            if (counters.received == before.received + reader.stats.received) continue;
            counters.received = before.received + reader.stats.received;
            counters.rejected = before.rejected + reader.stats.rejected + reader.stats.stale;
            counters.ignored = before.ignored + reader.stats.ignored;
            if (pose) |sample| self.forward(counters, sample);
            self.status.write(counters.*);
        }
    }

    fn run(self: *Session) void {
        var counters: Counters = .{};
        while (!self.stopping.isSet()) {
            switch (self.config.source) {
                .opentrack, .osc => self.udp(&counters) catch |err| {
                    counters.fault = .socket;
                    counters.fault_detail = socketFaultDetail(err);
                },
                .@"usb-imu" => self.device(&counters, protocols.UsbReader, self.config.serialPort.?) catch |err| {
                    counters.fault = .device;
                    counters.fault_detail = serialFaultDetail(err);
                },
                .midi => self.device(&counters, @import("tracker_midi.zig").Reader, self.config.midiDevice.?) catch |err| {
                    counters.fault = .device;
                    counters.fault_detail = midiFaultDetail(err);
                },
                .none => unreachable,
            }
            // Keep rendering on a missing device or busy port. The renderer
            // smoothly recovers when QPC age exceeds 100 ms. Do not replace
            // missing data with fresh timestamps. Retry until the owner stops.
            self.status.write(counters);
            self.stopping.timedWait(std.time.ns_per_s) catch {};
        }
    }
};

fn testPacket(values: [6]f64) [48]u8 {
    var packet: [48]u8 = undefined;
    for (values, 0..) |value, i| std.mem.writeInt(u64, packet[i * 8 ..][0..8], @bitCast(value), .little);
    return packet;
}

test "OpenTrack accepts exactly one current frame and maps centimetres before FFI" {
    const packet = testPacket(.{ 12.5, -3.0, 40.0, 0.0, 0.0, 0.0 });
    const pose = openTrack(&packet, 0, 1234).?;
    try std.testing.expectEqual(@as(u32, 3), pose.flags);
    try std.testing.expectEqual(@as(u64, 1234), pose.timestamp_ns);
    try std.testing.expectApproxEqAbs(@as(f32, -0.125), pose.pos_xyz_m[0], 1e-6);
    try std.testing.expectApproxEqAbs(@as(f32, -0.4), pose.pos_xyz_m[1], 1e-6);
    try std.testing.expectApproxEqAbs(@as(f32, -0.03), pose.pos_xyz_m[2], 1e-6);
    try std.testing.expectApproxEqAbs(@as(f32, 1), pose.quat_xyzw[3], 1e-6);
}

test "OpenTrack rejects malformed size, non-finite values and out-of-range axes" {
    var packet = [_]u8{0} ** 48;
    for (0..48) |n| try std.testing.expect(openTrack(packet[0..n], 0, 1) == null);
    try std.testing.expect(openTrack(&([_]u8{0} ** 49), 0, 1) == null);
    try std.testing.expect(openTrack(&packet, 0, 0) == null);
    try std.testing.expect(openTrack(&packet, 8, 1) == null);
    for (0..6) |axis| {
        const limit: f64 = if (axis < 3) 1e8 else 360;
        for ([_]f64{ std.math.inf(f64), -std.math.inf(f64), std.math.nan(f64), limit + 0.001, -limit - 0.001 }) |bad| {
            std.mem.writeInt(u64, packet[8 * axis ..][0..8], @bitCast(bad), .little);
            try std.testing.expect(openTrack(&packet, 0, 1234) == null);
        }
        std.mem.writeInt(u64, packet[8 * axis ..][0..8], @bitCast(-limit), .little);
        try std.testing.expect(openTrack(&packet, 0, 1234) != null);
        std.mem.writeInt(u64, packet[8 * axis ..][0..8], 0, .little);
    }
}

test "tracker reports no data until a QPC sample is published" {
    const counters = Counters{};
    const report = counters.report(.opentrack, 10);
    try std.testing.expect(!report.fresh);
    try std.testing.expectEqualStrings("noData", report.fault.?);
    try std.testing.expect(report.ageUs == null);
}

test "OpenTrack inversion mask applies to intrinsic yaw, pitch and roll without a dead zone" {
    for (0..8) |bits| {
        for ([_]usize{ 2, 0, 1 }, [_]f32{ -1, 1, 1 }, 0..) |component, sign, axis| {
            var values = [_]f64{0} ** 6;
            values[axis + 3] = 90;
            const q = openTrack(&testPacket(values), @intCast(bits), 1000).?.quat_xyzw;
            const dir = if (bits & (@as(usize, 1) << @intCast(axis)) == 0) sign else -sign;
            for (q[0..3], 0..) |v, i|
                try std.testing.expectApproxEqAbs(if (i == component) dir * std.math.sqrt1_2 else @as(f32, 0), v, 1e-6);
            try std.testing.expectApproxEqAbs(@as(f32, std.math.sqrt1_2), q[3], 1e-6);
        }
    }
    const q = openTrack(&testPacket(.{ 0, 0, 0, 90, 90, 0 }), 0, 1).?.quat_xyzw;
    for (q, [_]f32{ 0.5, -0.5, -0.5, 0.5 }) |got, want| try std.testing.expectApproxEqAbs(want, got, 1e-6);
    const small = openTrack(&testPacket(.{ 0, 0, 0, 0.1, 0, 0 }), 0, 1).?;
    try std.testing.expect(small.quat_xyzw[2] < -0.0008);
}

fn testAddress(socket: c.SOCKET) !std.net.Ip4Address {
    var addr: std.net.Ip4Address = undefined;
    var len: c_int = @sizeOf(@TypeOf(addr));
    if (c.getsockname(socket, @ptrCast(&addr), &len) != 0) return error.Socket;
    try std.testing.expectEqual(std.net.Ip4Address.init(loopback, 0).sa.addr, addr.sa.addr);
    return addr;
}

fn testSend(sender: c.SOCKET, dest: *const std.net.Ip4Address, bytes: []const u8) !void {
    const n = c.sendto(sender, bytes.ptr, @intCast(bytes.len), 0, @ptrCast(dest), @sizeOf(std.net.Ip4Address));
    try std.testing.expectEqual(@as(c_int, @intCast(bytes.len)), n);
}

test "OpenTrack loopback drains bursts and rejects oversized, truncated and malformed packets" {
    // Ephemeral ports keep the test isolated from the user's active tracker.
    var receiver = try Receiver.init(0);
    defer receiver.deinit();
    var sender = try Receiver.init(0);
    defer sender.deinit();
    const dest = try testAddress(receiver.socket);
    try std.testing.expectError(error.UdpPortInUse, Receiver.init(dest.getPort()));
    const config = Config{ .enabled = true, .source = .opentrack };
    var counts = Counters{};
    const start = qpcNs();
    try testSend(sender.socket, &dest, &testPacket(.{ 1, 0, 0, 10, 0, 0 }));
    try testSend(sender.socket, &dest, &([_]u8{0} ** 600));
    try testSend(sender.socket, &dest, &([_]u8{0} ** 47));
    try testSend(sender.socket, &dest, &testPacket(.{ -125, 0, 0, 20, 0, 0 }));
    try testSend(sender.socket, &dest, &testPacket(.{ 0, 0, 0, 361, 0, 0 }));
    try std.testing.expect(try receiver.wait());
    const pose = (try receiver.drain(config, &counts)).?;
    try std.testing.expect(pose.timestamp_ns >= start and pose.timestamp_ns <= qpcNs());
    try std.testing.expectEqual(@as(f32, 1.25), pose.pos_xyz_m[0]);
    try std.testing.expectEqual(@as(u64, 5), counts.received);
    try std.testing.expectEqual(@as(u64, 3), counts.rejected);
    try std.testing.expect((try receiver.drain(config, &counts)) == null);
}

const TestTarget = struct {
    calls: usize = 0,
    last: Pose = undefined,
    fail: bool = false,

    fn accept(ptr: ?*anyopaque, pose: *const Pose) callconv(.C) c_int {
        const target: *TestTarget = @ptrCast(@alignCast(ptr.?));
        target.calls += 1;
        target.last = pose.*;
        return if (target.fail) -1 else 0;
    }
    fn bind(self: *TestTarget) Target {
        return .{ .handle = self, .apply = accept };
    }
};

test "tracker publication, stale and recovery cover every pipeline with bounded telemetry reads" {
    var first = TestTarget{};
    var second = TestTarget{};
    var session = Session{};
    session.targets[0] = first.bind();
    session.targets[1] = second.bind();
    session.count = 2;
    try session.start(.{});
    try std.testing.expect(session.report() == null and session.thread == null and first.calls == 0);
    var counts = Counters{ .received = 3, .rejected = 1 };
    const packet = testPacket(.{ 0, 1, 0, 20, 0, 0 });
    session.forward(&counts, openTrack(&packet, 0, 2000).?);
    session.status.write(counts);
    const snapshot = session.status.read().?;
    try std.testing.expect(snapshot.report(.opentrack, 2000 + stale_ns).fresh);
    const stale = snapshot.report(.opentrack, 2001 + stale_ns);
    try std.testing.expect(!stale.fresh and stale.dropped == 1 and stale.published == 1);
    try std.testing.expectEqualStrings("stale", stale.fault.?);
    first.fail = true;
    counts.received += 1;
    session.forward(&counts, openTrack(&packet, 0, 3000).?);
    try std.testing.expect(second.calls == 2 and second.last.timestamp_ns == 3000);
    try std.testing.expectEqualStrings("publish", counts.report(.opentrack, 4000).fault.?);
    try std.testing.expectEqual(@as(u64, 2000), counts.last_ns);
    first.fail = false;
    counts.received += 1;
    session.forward(&counts, openTrack(&packet, 0, 5000).?);
    try std.testing.expect(counts.report(.opentrack, 6000).fresh);
    try std.testing.expectEqual(@as(u64, 2), counts.published);
    try std.testing.expectEqual(first.last, second.last);
    session.status.version.store(3, .seq_cst);
    try std.testing.expect(session.status.read() == null);
}

test "recenter pulses exactly one fresh frame across pipelines, ignoring stale and superseded requests" {
    var left = TestTarget{};
    var right = TestTarget{};
    var session = Session{ .count = 2, .config = .{ .enabled = true, .source = .opentrack } };
    session.targets[0] = left.bind();
    session.targets[1] = right.bind();
    const packet = testPacket(.{ 2, -4, 3, 65, -12, 5 });
    const now = requestTimeUs();
    const initial_ns = now * std.time.ns_per_us;
    var counters = Counters{ .last_ns = initial_ns - 5000 };
    session.requestRecenter(now -| (recenter_lifetime_us + 1));
    session.requestRecenter(now + std.time.us_per_s);
    try std.testing.expectEqual(@as(u64, 0), session.recenter_request.load(.acquire));
    session.requestRecenter(now - 1);
    session.requestRecenter(now);
    session.requestRecenter(now - 1);
    session.forward(&counters, openTrack(&packet, 0, initial_ns - 1000).?);
    try std.testing.expect(left.last.flags == 3 and session.recentered() == null);
    session.forward(&counters, openTrack(&packet, 0, initial_ns).?);
    try std.testing.expect(left.last.flags == 7 and right.last.flags == 7 and session.recentered() == now);
    session.requestRecenter(now);
    session.forward(&counters, openTrack(&packet, 0, initial_ns + 1000).?);
    try std.testing.expect(left.last.flags == 3 and right.last.flags == 3);
    // A disconnected sensor cannot unexpectedly recenter on reconnection.
    session.recenter_request.store(now + 2, .release);
    session.forward(&counters, openTrack(&packet, 0, initial_ns + stale_ns + 2000).?);
    try std.testing.expect(left.last.flags == 3 and session.recentered() == now);
    right.fail = true;
    session.recenter_request.store(now + 3, .release);
    session.forward(&counters, openTrack(&packet, 0, initial_ns + stale_ns + 3000).?);
    try std.testing.expect(counters.fault == .publish and session.recentered() == now);
    right.fail = false;
    session.forward(&counters, openTrack(&packet, 0, initial_ns + stale_ns + 4000).?);
    try std.testing.expect(left.last.flags == 7 and right.last.flags == 7 and session.recentered() == now + 3);
}

test "tracker worker starts neutral, consumes real OSC loopback packets and joins before target release" {
    var sender = try Receiver.init(0);
    defer sender.deinit();
    var reservation = try Receiver.init(0);
    var reserved = true;
    defer if (reserved) reservation.deinit();
    const dest = try testAddress(reservation.socket);
    var recipient = TestTarget{};
    var session = Session{};
    session.count = 1;
    session.targets[0] = recipient.bind();
    const config = Config{ .enabled = true, .source = .osc, .port = dest.getPort(), .oscPath = "/pose" };
    try session.start(config);
    defer session.stop();
    try std.testing.expectEqual(@as(usize, 1), recipient.calls);
    try std.testing.expectEqual([4]f32{ 0, 0, 0, 1 }, recipient.last.quat_xyzw);
    try std.testing.expect(recipient.last.timestamp_ns == 0 and recipient.last.flags == 0);
    const initial_ns = qpcNs();
    // Occupy the configured port through the first attempt. The worker must
    // neither share it nor claim success, and should recover after release.
    const busy_deadline = c.GetTickCount64() + 2000;
    while (c.GetTickCount64() < busy_deadline) {
        if (session.report()) |s| if (std.mem.eql(u8, s.fault orelse "", "socket")) break;
        c.Sleep(1);
    }
    const busy = session.report().?;
    try std.testing.expect(!busy.fresh and busy.ageUs == null and busy.received == 0);
    try std.testing.expectEqualStrings("socket", busy.fault.?);
    try std.testing.expectEqualStrings("udpPortInUse", busy.faultDetail.?);
    reservation.deinit();
    reserved = false;
    const available = c.GetTickCount64() + 4000;
    while (c.GetTickCount64() < available) {
        if (session.report()) |s| if (std.mem.eql(u8, s.fault orelse "", "noData")) break;
        c.Sleep(5);
    }
    const waiting = session.report().?;
    try std.testing.expectEqualStrings("noData", waiting.fault.?);
    try std.testing.expect(waiting.faultDetail == null);
    const packet = "/pose\x00\x00\x00,ffff\x00\x00\x00" ++ "\x3f\x00\x00\x00" ** 4;
    const deadline = c.GetTickCount64() + 2000;
    while (c.GetTickCount64() < deadline) {
        try testSend(sender.socket, &dest, packet);
        c.Sleep(2);
        if (session.report()) |status| if (status.published > 0) break;
    }
    session.stop();
    const status = session.report().?;
    try std.testing.expect(status.published >= 1);
    try std.testing.expectEqual(status.published + 1, recipient.calls);
    try std.testing.expectEqual([4]f32{ -0.5, 0.5, 0.5, 0.5 }, recipient.last.quat_xyzw);
    try std.testing.expect(recipient.last.timestamp_ns >= initial_ns and recipient.last.timestamp_ns <= qpcNs());
    var rebound = try Receiver.init(dest.getPort());
    rebound.deinit();
}

test "serial and MIDI poller count malformed and coalesced frames over reconnection without opening devices" {
    const Fixture = struct {
        stats: protocols.ProtocolStats = .{},
        closed: *bool,
        fn init(closed: *bool) !@This() {
            return .{ .closed = closed };
        }
        fn deinit(self: *@This()) void {
            self.closed.* = true;
        }
        fn read(self: *@This(), stamp: u64) !?Pose {
            if (self.stats.received == 0) {
                self.stats = .{ .received = 9, .rejected = 1, .stale = 6 };
                return openTrack(&testPacket(.{ 0, 0, 0, 5, -1, 3 }), 0, stamp);
            }
            return error.TestDisconnected;
        }
    };
    var recipient = TestTarget{};
    var session = Session{ .count = 1, .config = .{ .enabled = true, .source = .midi } };
    session.targets[0] = recipient.bind();
    var totals = Counters{};
    for (1..3) |attempt| {
        var closed = false;
        try std.testing.expectError(error.TestDisconnected, session.device(&totals, Fixture, &closed));
        try std.testing.expect(closed);
        const s = session.report().?;
        try std.testing.expectEqual(@as(u64, 9 * attempt), s.received);
        try std.testing.expectEqual(@as(u64, 7 * attempt), s.rejected);
        try std.testing.expectEqual(@as(u64, attempt), s.published);
        try std.testing.expectEqual(@as(u64, attempt), s.dropped);
        try std.testing.expect(recipient.last.timestamp_ns > 0 and recipient.last.timestamp_ns <= qpcNs());
    }
}

test "typed faultDetail preserves MIDI, serial, and UDP bind causes in atomic snapshots" {
    try std.testing.expectEqual(FaultDetail.midiInvalidDevice, midiFaultDetail(error.InvalidMidiDevice));
    try std.testing.expectEqual(FaultDetail.midiAmbiguousDevice, midiFaultDetail(error.AmbiguousMidiDevice));
    try std.testing.expectEqual(FaultDetail.midiDeviceUnavailable, midiFaultDetail(error.MidiDeviceUnavailable));
    try std.testing.expectEqual(FaultDetail.midiDeviceRemoved, midiFaultDetail(error.MidiDeviceRemoved));
    try std.testing.expectEqual(FaultDetail.midiOpenFailed, midiFaultDetail(error.MidiOpen));
    try std.testing.expectEqual(FaultDetail.midiLibraryUnavailable, midiFaultDetail(error.MidiLibrary));
    try std.testing.expectEqual(FaultDetail.midiBusy, midiFaultDetail(error.MidiBusy));
    try std.testing.expectEqual(FaultDetail.midiIoFailed, midiFaultDetail(error.MidiQueue));
    try std.testing.expectEqual(FaultDetail.serialInvalidPort, serialFaultDetail(error.InvalidTrackerPort));
    try std.testing.expectEqual(FaultDetail.serialOpenFailed, serialFaultDetail(error.TrackerSerialOpen));
    try std.testing.expectEqual(FaultDetail.serialConfigureFailed, serialFaultDetail(error.TrackerSerialConfigure));
    try std.testing.expectEqual(FaultDetail.serialReadFailed, serialFaultDetail(error.TrackerSerialRead));
    try std.testing.expectEqual(FaultDetail.udpPortInUse, socketFaultDetail(error.UdpPortInUse));
    try std.testing.expectEqual(FaultDetail.udpBindFailed, socketFaultDetail(error.UdpBindFailed));
    try std.testing.expectEqual(FaultDetail.udpSocketFailed, socketFaultDetail(error.UdpSocketFailed));

    var snapshot = Snapshot{};
    snapshot.write(.{ .fault = .device, .fault_detail = .midiDeviceUnavailable });
    const read_back = snapshot.read().?;
    const rep = read_back.report(.midi, 100);
    try std.testing.expect(!rep.fresh);
    try std.testing.expectEqualStrings("device", rep.fault.?);
    try std.testing.expectEqualStrings("midiDeviceUnavailable", rep.faultDetail.?);

    snapshot.write(.{ .fault = .socket, .fault_detail = .udpPortInUse });
    const udp_rep = snapshot.read().?.report(.opentrack, 100);
    try std.testing.expectEqualStrings("socket", udp_rep.fault.?);
    try std.testing.expectEqualStrings("udpPortInUse", udp_rep.faultDetail.?);
}

test "Session.device delegates blocking wait, caps idle wakeups and stamps poses after wait returns" {
    const State = struct {
        session: *Session,
        started_ns: u64 = 0,
        post_wait_ns: u64 = 0,
        idle_waits: usize = 0,
        idle_reads: usize = 0,
        post_stop_reads: usize = 0,
        ready: bool = false,
        published: bool = false,
        stop_on_wait: bool = false,
        closed: bool = false,
    };
    const BlockingFixture = struct {
        stats: protocols.ProtocolStats = .{},
        state: *State,

        fn init(state: *State) !@This() {
            state.started_ns = qpcNs();
            return .{ .state = state };
        }
        fn deinit(self: *@This()) void {
            self.state.closed = true;
        }
        fn wait(self: *@This()) !bool {
            if (self.state.stop_on_wait) {
                self.state.session.stopping.set();
                return false;
            }
            if (self.state.published) return error.TestDisconnected;
            c.Sleep(20);
            if (qpcNs() -| self.state.started_ns < 200 * std.time.ns_per_ms) {
                self.state.idle_waits += 1;
                return false;
            }
            self.state.post_wait_ns = qpcNs();
            self.state.ready = true;
            return true;
        }
        fn read(self: *@This(), stamp: u64) !?Pose {
            if (self.state.session.stopping.isSet()) {
                self.state.post_stop_reads += 1;
                return null;
            }
            if (!self.state.ready) {
                self.state.idle_reads += 1;
                return null;
            }
            self.state.ready = false;
            self.state.published = true;
            self.stats.received += 1;
            return openTrack(&testPacket(.{ 0, 0, 0, 15, 0, 0 }), 0, stamp);
        }
    };

    var recipient = TestTarget{};
    var session = Session{ .count = 1, .config = .{ .enabled = true, .source = .midi } };
    session.targets[0] = recipient.bind();
    var totals = Counters{};
    var state = State{ .session = &session };
    try std.testing.expectError(error.TestDisconnected, session.device(&totals, BlockingFixture, &state));
    try std.testing.expect(state.closed);
    try std.testing.expect(state.idle_waits >= 1 and state.idle_waits <= 12);
    try std.testing.expectEqual(state.idle_waits, state.idle_reads);
    try std.testing.expect(state.post_wait_ns > 0);
    try std.testing.expect(recipient.last.timestamp_ns >= state.post_wait_ns);
    try std.testing.expectEqual(@as(usize, 1), recipient.calls);

    // Stopping during wait exits cleanly without calling read() after stop.
    var stop_state = State{ .session = &session, .stop_on_wait = true };
    try session.device(&totals, BlockingFixture, &stop_state);
    try std.testing.expect(stop_state.closed);
    try std.testing.expectEqual(@as(usize, 0), stop_state.post_stop_reads);
}
