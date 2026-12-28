// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const std = @import("std");
const u = @import("common.zig");
const n = @import("native.zig");
const d = @import("desktop_playback.zig");
const Session = @import("pcm_capture.zig").Session;
const SubmitLeased = *const fn (?*anyopaque, u64, u32, [*]const u8, usize, u64, u64) callconv(.C) c_int;
const Submit = *const fn (?*anyopaque, u64, u32, [*]const u8, usize) callconv(.C) c_int;

const TestSourceState = struct {
    ready: u32 = 0x0f,
    opened: u32 = 0,
    activated: u32 = 0,
    open_calls: usize = 0,
    close_calls: usize = 0,
    fail_open: ?usize = null,
    order_valid: bool = true,
    gains: [8]f32 = [_]f32{1} ** 8,
    refuse: ?usize = null,
    leased: bool = true,
    bed: bool = false,
    padded: bool = true,
};
var test_sources = TestSourceState{};

fn testSourceMask(_: ?*anyopaque) callconv(.C) u32 {
    return test_sources.ready;
}
fn testOpenLeased(name: [*:0]const u16, event: [*:0]const u16, handle: ?*anyopaque, _: SubmitLeased) callconv(.C) ?*anyopaque {
    const ring = std.mem.span(name);
    const signal = std.mem.span(event);
    const source: usize = if (ring[ring.len - 2] == '-') @intCast(ring[ring.len - 1] - '0') else 0;
    test_sources.open_calls += 1;
    if (test_sources.fail_open == source) return null;
    if (handle == null or (source != 0 and signal[signal.len - 1] != ring[ring.len - 1])) test_sources.order_valid = false;
    test_sources.opened |= @as(u32, 1) << @intCast(source);
    return @ptrFromInt(source + 1);
}
fn testActivate(_: ?*anyopaque, source: u32) callconv(.C) c_int {
    const bit = @as(u32, 1) << @intCast(source);
    if (test_sources.opened & bit == 0) test_sources.order_valid = false;
    test_sources.activated |= bit;
    return 0;
}
fn testClose(handle: ?*anyopaque) callconv(.C) void {
    const source = @intFromPtr(handle.?) - 1;
    test_sources.opened &= ~(@as(u32, 1) << @intCast(source));
    test_sources.close_calls += 1;
}

fn testSubmit(_: ?*anyopaque, _: u64, _: u32, _: [*]const u8, _: usize) callconv(.C) c_int {
    return 0;
}

fn testOpenV2(name: [*:0]const u16, event: [*:0]const u16, ctx: ?*anyopaque, submit: ?Submit, leased: ?SubmitLeased, bed: u32, gain: f32, padded: u32) callconv(.C) ?*anyopaque {
    if (padded != @as(u32, @intFromBool(test_sources.padded))) return null;
    if (ctx == null or (submit == null) == (leased == null) or (leased != null) != test_sources.leased or
        bed != @as(u32, @intFromBool(test_sources.bed))) return null;
    const handle: *anyopaque = if (leased) |cb| testOpenLeased(name, event, ctx, cb) orelse return null else @ptrFromInt(1);
    test_sources.gains[@intFromPtr(handle) - 1] = gain;
    return handle;
}

fn testSetGain(handle: ?*anyopaque, gain: f32) callconv(.C) c_int {
    const index = @intFromPtr(handle.?) - 1;
    if (test_sources.refuse == index) return -1;
    test_sources.gains[index] = gain;
    return 0;
}

test "PCM stereo gain initializes fixed ingress before submission and needs both new entry points" {
    test_sources = .{ .leased = false, .bed = true, .padded = false };
    var pipeline: n.Pipeline = undefined;
    pipeline.handle = @ptrFromInt(1);
    pipeline.submit = testSubmit;
    var session = Session{
        .captureLib = undefined,
        .ingressLib = undefined,
        .capture = null,
        .closeCapture = undefined,
        .closeIngress = testClose,
        .captureStats = undefined,
        .ingressStats = undefined,
        .pipeline = pipeline,
        .shared = null,
        .openIngress = undefined,
        .ingressName = try u.wide("Local\\fixed"),
        .ingressEvent = try u.wide("Local\\fixed-ready"),
        .stereoGainDb = -20,
        .preserveBed = true,
        .allowPaddedStereo = false,
    };
    defer u.a.free(session.ingressName);
    defer u.a.free(session.ingressEvent);
    try std.testing.expectError(error.PcmStereoGainUnavailable, session.startIngress());
    session.gainApi = .{ .open = testOpenV2, .set = testSetGain };
    try session.startIngress();
    try std.testing.expectApproxEqAbs(@as(f32, 0.1), test_sources.gains[0], 1e-7);
    var none: [0]n.Pipeline.PreparedLiveReload = .{};
    try session.commitWithGain(0, &none);
    try std.testing.expectEqual(@as(f32, 1), test_sources.gains[0]);
    session.gainApi = null;
    try std.testing.expectError(error.PcmStereoGainUnavailable, session.commitWithGain(-12, &none));
    try std.testing.expectEqual(@as(f64, 0), session.gainTarget());
}

test "prepared PCM rings attach once before activation and retry a late source independently" {
    const dll = try std.fs.cwd().realpathAlloc(u.a, "build/nsp-product/runtime/release/nsp_croksor.dll");
    defer u.a.free(dll);
    const config = d.Config{ .bridgeDll = dll, .asioDll = "unused", .driver = "unused", .sourcePolicy = "unified", .unifiedSlotProfile = .dtsxHtCompact };
    var pipeline = try n.Pipeline.initUnified(dll, "unused.f32", false, 1.0, config);
    defer pipeline.close();
    const name = try u.wide("Local\\Merula-PCM-fixture");
    defer u.a.free(name);
    const event = try u.wide("Local\\Merula-PCM-fixture-ready");
    defer u.a.free(event);
    test_sources = .{};
    var session = Session{
        .captureLib = undefined,
        .ingressLib = undefined,
        .capture = null,
        .closeCapture = undefined,
        .closeIngress = testClose,
        .captureStats = undefined,
        .ingressStats = undefined,
        .pipeline = null,
        .shared = &pipeline,
        .openIngress = undefined,
        .ingressName = name,
        .ingressEvent = event,
        .sourceMask = testSourceMask,
        .openLeasedIngress = testOpenLeased,
        .activateSource = testActivate,
    };
    defer for (session.ingress) |handle| {
        if (handle != null) testClose(handle);
    };
    try session.startIngress();
    try std.testing.expectEqual(@as(u32, 0x0f), test_sources.activated);
    try std.testing.expectEqual(@as(usize, 4), test_sources.open_calls);
    const original = session.ingress[0..4].*;
    test_sources.ready = 0xff;
    test_sources.fail_open = 4;
    try session.startIngress();
    try std.testing.expectEqual(@as(u32, 0xef), test_sources.activated);
    try std.testing.expect(session.ingressErrors[4] != null);
    try std.testing.expect(session.ingressErrors[4].? == error.PcmIngressOpen);
    try std.testing.expectEqualSlices(?*anyopaque, &original, session.ingress[0..4]);
    test_sources.fail_open = null;
    try session.startIngress();
    try std.testing.expectEqual(@as(u32, 0xff), test_sources.activated);
    try std.testing.expect(session.ingressErrors[4] == null);
    const count = test_sources.open_calls;
    try session.startIngress();
    try std.testing.expectEqual(count, test_sources.open_calls);
    try std.testing.expect(test_sources.order_valid);
    try std.testing.expectEqual(@as(usize, 0), test_sources.close_calls);
    try std.testing.expectError(error.PcmSourceUnavailable, session.attachSource(8, name, event));
    try std.testing.expectEqual(@as(u32, 0xff), session.attachedSourceMask());
    // Reuse the synthetic, idle Croksor input handles. A DLL with v2 can
    // accept gain edits before the first source has created a ring.
    for (&session.ingress) |*handle| {
        testClose(handle.*);
        handle.* = null;
    }
    test_sources = .{ .ready = 0 };
    session.gainApi = .{ .open = testOpenV2, .set = testSetGain };
    session.stereoGainDb = -20;
    try session.startIngress();
    try std.testing.expectEqual(@as(u32, 0), session.attachedSourceMask());
    const Entry = struct {
        fail: bool = false,
        commits: usize = 0,
        pub fn commit(self: *@This()) !void {
            if (self.fail) return error.OutputDspUpdate;
            self.commits += 1;
        }
    };
    var updates = [_]Entry{.{}};
    try session.commitWithGain(-6, &updates);
    test_sources.ready = 0x81;
    try session.syncSources();
    const half = try d.PcmCapture.linearGain(-6);
    try std.testing.expectEqual(half, test_sources.gains[0]);
    try std.testing.expectEqual(half, test_sources.gains[7]);
    test_sources.refuse = 7;
    try std.testing.expectError(error.PcmStereoGainFailed, session.commitWithGain(-10, &updates));
    try std.testing.expectEqual(half, test_sources.gains[0]);
    try std.testing.expectEqual(@as(usize, 1), updates[0].commits);
    test_sources.refuse = null;
    updates[0].fail = true;
    try std.testing.expectError(error.OutputDspUpdate, session.commitWithGain(-25, &updates));
    try std.testing.expectEqual(half, test_sources.gains[0]);
    try std.testing.expectEqual(half, test_sources.gains[7]);
    try std.testing.expectEqual(@as(f64, -6), session.gainTarget());
    updates[0].fail = false;
    try session.commitWithGain(-60, &updates);
    test_sources.ready = 0xff;
    try session.syncSources();
    try std.testing.expectEqual(@as(u32, 0xff), test_sources.activated);
    for (test_sources.gains) |gain| try std.testing.expectEqual(@as(f32, 0.001), gain);
    try std.testing.expectEqual(@as(usize, 2), updates[0].commits);
    var report = try pipeline.finish();
    report.deinit();
}

test "refreshWindowLabels batches inactive slots without EnumWindows and respects 500 ms TTL" {
    const window_identity = @import("pcm_window_identity.zig");
    var session = Session{
        .captureLib = undefined,
        .ingressLib = undefined,
        .capture = null,
        .closeCapture = undefined,
        .closeIngress = undefined,
        .captureStats = undefined,
        .ingressStats = undefined,
        .pipeline = null,
        .shared = null,
        .openIngress = undefined,
        .ingressName = undefined,
        .ingressEvent = undefined,
        .sourceMask = testSourceMask,
    };
    defer for (&session.windowLabels) |*label| {
        if (label.*) |*value| value.deinit(u.a);
    };

    var stats = try u.parse("{\"sources\":[{\"pid\":0,\"processStarted\":0},{\"pid\":0,\"processStarted\":0}]}");
    defer stats.deinit();

    const calls_before = window_identity.enum_windows_calls_for_test;
    try session.refreshWindowLabels(stats.value, 1000);
    try std.testing.expectEqual(calls_before, window_identity.enum_windows_calls_for_test);
    try std.testing.expect(session.windowLabels[0] != null);
    try std.testing.expectEqual(window_identity.Reason.invalid_identity, session.windowLabels[0].?.reason);

    // Within 500 ms TTL with unchanged PID/processStarted, refreshWindowLabels is a no-op.
    const observed = session.windowLabels[0].?.observed_monotonic_ms;
    try session.refreshWindowLabels(stats.value, observed + 100);
    try std.testing.expectEqual(observed, session.windowLabels[0].?.observed_monotonic_ms);
    try std.testing.expectEqual(calls_before, window_identity.enum_windows_calls_for_test);
}

test "writeJsonNoSync produces readable atomic status snapshots" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(dir);
    const wasapi_path = try u.join(&.{ dir, "wasapi-output.json" });
    defer u.a.free(wasapi_path);
    const pcm_path = try u.join(&.{ dir, "pcm-capture.json" });
    defer u.a.free(pcm_path);

    try u.writeJsonNoSync(wasapi_path, .{ .outputBackend = "wasapi", .state = "running" });
    try u.writeJsonNoSync(pcm_path, .{ .attachedSources = @as(u32, 2), .sharedMemoryVersion = @as(u32, 3) });

    var wasapi_parsed = try u.load(wasapi_path);
    defer wasapi_parsed.deinit();
    try std.testing.expectEqualStrings("running", try u.string(u.field(wasapi_parsed.value, "state")));

    var pcm_parsed = try u.load(pcm_path);
    defer pcm_parsed.deinit();
    try std.testing.expectEqual(@as(u64, 2), try u.number(u.field(pcm_parsed.value, "attachedSources")));
}
