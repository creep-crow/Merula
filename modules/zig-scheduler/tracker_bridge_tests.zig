//! Silent release-DLL check. Exercise the same UDP worker, version negotiation,
//! pose publication and memory output as the host without opening a device.
const std = @import("std");
const u = @import("common.zig");
const c = u.c;
const tracker = @import("tracker.zig");
const Pipeline = @import("native.zig").Pipeline;
const output = @import("output_processing.zig");
const Stream = @import("output_stream.zig").Stream;
const expect = std.testing.expect;

const Sink = struct {
    ready: std.Thread.ResetEvent = .{},
    seq: u64 = 0,
    energy: [2]f64 = .{ 0, 0 },

    fn publish(context: ?*anyopaque, _: u64, pcm: [*]const f32, frames: u32, channels: u32, tail: u32, token: ?*anyopaque, release: Stream.Release) callconv(.C) c_int {
        const self: *Sink = @ptrCast(@alignCast(context.?));
        if (frames == 0 or frames > 480 or channels != 2) return -1;
        if (tail != 0 or frames < 480) {
            release(token);
            return 0;
        }
        self.energy = .{ 0, 0 };
        for (pcm[0..960], 0..) |value, i| self.energy[i % 2] += @as(f64, value) * value;
        release(token);
        self.ready.set();
        return 0;
    }

    fn bind(self: *Sink, pipe: *Pipeline) !void {
        const Bind = *const fn (?*anyopaque, *const output.NativeConfig, *const @TypeOf(publish), ?*anyopaque) callconv(.C) c_int;
        const attach = try u.symbol(Bind, &pipe.lib, "nsp_pipeline_set_native_pool_output");
        const config = output.NativeConfig.from(.{ .channels = 2, .ceiling = 0.8912509381337456 });
        try expect(attach(pipe.handle, &config, publish, self) == 0);
    }

    fn impulse(self: *Sink, pipe: *Pipeline, session: *tracker.Session) !f64 {
        // One frontal dynamic object, with an impulse followed by 479 zeros.
        var packet = [_]u32{0} ** (8 + 480);
        packet[0..4].* = .{ 1, 480, 1, 5 };
        packet[6] = @bitCast(@as(f32, -1));
        packet[7] = @bitCast(@as(f32, 1));
        packet[8] = @bitCast(@as(f32, 0.25));
        self.ready.reset();
        const bytes = std.mem.asBytes(&packet);
        try expect(pipe.submit(pipe.handle, self.seq, 1, bytes, bytes.len) == 0);
        self.seq += 1;
        try self.ready.timedWait(5 * std.time.ns_per_s);
        // No packet is sent between these reads. The pose age in the DLL
        // must be on the same clock and identify the very same observation.
        const before = session.report().?.ageUs.?;
        const metrics = try pipe.binauralMetrics();
        const after = session.report().?.ageUs.?;
        try expect(metrics.direct == 1 and metrics.mode == 1);
        try expect(before <= metrics.age_us and metrics.age_us <= @max(1, after));
        try expect(self.energy[0] > 0 and self.energy[1] > 0);
        return 10 * @log10(self.energy[0] / self.energy[1]);
    }
};

fn ephemeralAddress() !std.net.Ip4Address {
    const socket = c.socket(c.AF_INET, c.SOCK_DGRAM, c.IPPROTO_UDP);
    if (socket == c.INVALID_SOCKET) return error.Socket;
    defer _ = c.closesocket(socket);
    var addr = std.net.Ip4Address.init(.{ 127, 0, 0, 1 }, 0);
    var size: c_int = @sizeOf(@TypeOf(addr));
    if (c.bind(socket, @ptrCast(&addr), size) != 0 or c.getsockname(socket, @ptrCast(&addr), &size) != 0)
        return error.Socket;
    return addr;
}

const Sender = struct {
    socket: c.SOCKET,
    destination: std.net.Ip4Address,
    session: *tracker.Session,

    fn send(self: Sender, yaw: f32) !void {
        const half = yaw * (std.math.pi / 360.0);
        const q = [_]f32{ @cos(half), 0, 0, @sin(half) };
        var packet = ("/imu\x00\x00\x00\x00,ffff\x00\x00\x00" ++ "\x00" ** 16).*;
        for (q, 0..) |v, i| std.mem.writeInt(u32, packet[16 + 4 * i ..][0..4], @bitCast(v), .big);
        const baseline = self.session.report().?.published;
        // Let the worker finish binding the first time, then send just one
        // sample per rendered block. Subsequent timeouts are real failures.
        const deadline = c.GetTickCount64() + 3000;
        while (c.GetTickCount64() < deadline) {
            const sent = c.sendto(self.socket, &packet, packet.len, 0, @ptrCast(&self.destination), @sizeOf(std.net.Ip4Address));
            try expect(sent == packet.len);
            const retry_at = if (baseline == 0) c.GetTickCount64() + 50 else deadline;
            while (c.GetTickCount64() < retry_at) {
                if (self.session.report()) |s| if (s.published > baseline) return;
                std.time.sleep(std.time.ns_per_ms);
            }
        }
        return error.TrackerTestTimeout;
    }
};

test "P2 live tracker delivers OSC via the actual bridge and eases out of a dropout" {
    const path = std.process.getEnvVarOwned(std.testing.allocator, "NSP_RENDER_BRIDGE_TEST_DLL") catch |err| switch (err) {
        error.EnvironmentVariableNotFound => return error.SkipZigTest,
        else => return err,
    };
    defer std.testing.allocator.free(path);
    var data: c.WSADATA = undefined;
    if (c.WSAStartup(0x0202, &data) != 0) return error.Socket;
    defer _ = c.WSACleanup();
    const destination = try ephemeralAddress();
    const socket = c.socket(c.AF_INET, c.SOCK_DGRAM, c.IPPROTO_UDP);
    if (socket == c.INVALID_SOCKET) return error.Socket;
    defer _ = c.closesocket(socket);
    const config = @import("binaural.zig").HeadTracking{ .enabled = true, .source = .osc, .port = destination.getPort(), .oscPath = "/imu" };
    var sink = Sink{};
    var pipeline = try Pipeline.initBinaural(path, "", 8, .{
        .renderer = "binaural",
        .outputBackend = "wasapi",
        .wasapi = .{ .endpointId = "memory-only", .mode = "exclusive", .periodFrames = 128 },
        .binaural = .{ .headTracking = config, .externalization = 0 },
    }, false);
    defer pipeline.close();
    try sink.bind(&pipeline);
    var session = tracker.Session{};
    try session.attach(&pipeline.lib, pipeline.handle);
    try session.start(config);
    defer session.stop();
    const sender = Sender{ .socket = socket, .destination = destination, .session = &session };
    var steady: [3]f64 = undefined;
    for ([_]f32{ 0, 65, -65 }, &steady) |yaw, *level| {
        for (0..10) |_| {
            try sender.send(yaw);
            level.* = try sink.impulse(&pipeline, &session);
        }
    }
    try expect(steady[1] < steady[0] - 3 and steady[2] > steady[0] + 3);
    std.time.sleep(120 * std.time.ns_per_ms);
    try expect(!session.report().?.fresh);
    const first = try sink.impulse(&pipeline, &session);
    try expect(first > steady[0] + 3);
    var neutral = first;
    for (0..24) |_| neutral = try sink.impulse(&pipeline, &session);
    try std.testing.expectApproxEqAbs(steady[0], neutral, 0.1);
    var recovered: f64 = 0;
    for (0..9) |_| {
        try sender.send(65);
        recovered = try sink.impulse(&pipeline, &session);
    }
    try std.testing.expectApproxEqAbs(steady[1], recovered, 0.1);
    const revision = tracker.requestTimeUs();
    session.requestRecenter(revision);
    for (0..6) |_| {
        try sender.send(65);
        recovered = try sink.impulse(&pipeline, &session);
    }
    try expect(session.recentered() == revision);
    try std.testing.expectApproxEqAbs(steady[0], recovered, 0.1);
    session.stop();
    var result = try pipeline.finish();
    defer result.deinit();
    try expect(u.yes(u.field(result.value, "passed")));
}
