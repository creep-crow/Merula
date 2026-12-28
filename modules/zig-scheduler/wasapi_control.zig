// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Explicit shared/exclusive endpoint sink. Audio stays in native Rust/C++ code.
const std = @import("std");
const u = @import("common.zig");
const processing = @import("output_processing.zig");
const playback = @import("desktop_playback.zig");
const stream = @import("output_stream.zig");

const unsupported_format: i32 = @bitCast(@as(u32, 0x88890008)); // AUDCLNT_E_UNSUPPORTED_FORMAT

const OpenApi = struct {
    const Open = *const fn ([*:0]const u16) callconv(.C) ?*anyopaque;
    const OpenV2 = *const fn ([*:0]const u16, u32, u32) callconv(.C) ?*anyopaque;
    const OpenV3 = *const fn ([*:0]const u16, u32, u32, u32) callconv(.C) ?*anyopaque;
    const LastError = *const fn () callconv(.C) i32;

    shared: Open,
    v2: ?OpenV2,
    v3: ?OpenV3,
    last_error: ?LastError,

    fn open(self: OpenApi, endpoint: [*:0]const u16, config: *const playback.Config) !*anyopaque {
        const sink = config.wasapi orelse return error.WasapiConfigRequired;
        const exclusive = std.mem.eql(u8, sink.mode, "exclusive");
        if (!exclusive and !std.mem.eql(u8, sink.mode, "shared")) return error.InvalidWasapiMode;
        const binaural = config.binauralEnabled();
        if (config.sampleRate != 48000 and (!binaural or (config.sampleRate != 44100 and config.sampleRate != 96000)))
            return error.WasapiSampleRateUnsupported;
        // Only old 48 kHz profiles can use a pre-v3 DLL. Never retry a failed
        // v3 negotiation with a less restrictive format or a different mode.
        const handle = if (binaural and self.v3 != null)
            self.v3.?(endpoint, @intFromBool(exclusive), sink.periodFrames, @intFromFloat(config.requestedDeviceSampleRate() orelse 0))
        else if (config.sampleRate != 48000)
            return error.WasapiSampleRateUnsupported
        else if (exclusive)
            (self.v2 orelse return error.MissingNativeExport)(endpoint, 1, sink.periodFrames)
        else
            self.shared(endpoint);
        if (handle) |opened| return opened;
        if (self.last_error) |read| if (read() == unsupported_format) return error.WasapiUnsupportedFormat;
        return if (exclusive) error.WasapiExclusiveEndpointOpen else error.WasapiEndpointOpen;
    }
};

pub const Release = *const fn (?*anyopaque) callconv(.C) void;
pub const Publish = *const fn (?*anyopaque, u64, [*]const f32, u32, u32, u32, ?*anyopaque, Release) callconv(.C) c_int;
pub const SpatialConflict = extern struct {
    size: u32 = @sizeOf(SpatialConflict),
    state: u32 = 0,
    conflict: u32 = 0,
    winrt_ok: u32 = 0,
    win32_ok: u32 = 0,
    max_dynamic_objects: u32 = 0,
    generation: u64 = 0,
    winrt_hr: i32 = 0,
    win32_hr: i32 = 0,
};
pub fn spatialConflictStateName(state: u32) []const u8 {
    return switch (state) {
        1 => "off",
        2 => "windows_sonic",
        3 => "dolby_atmos_headphones",
        4 => "dts_headphone_x",
        5 => "other_active",
        6 => "bypassed_exclusive",
        else => "unknown",
    };
}
pub fn isActiveConflictState(state: u32) bool {
    return state == 2 or state == 3 or state == 4 or state == 5;
}
const SpatialConflictFn = *const fn (?*anyopaque, *SpatialConflict) callconv(.C) c_int;
const VolumeRead = *const fn (?*anyopaque) callconv(.C) f64;
const VolumeSet = *const fn (?*anyopaque, f64) callconv(.C) void;
const VolumeControl = struct {
    read: VolumeRead,
    set: VolumeSet,
    pipeline: ?*anyopaque,
    reference: f64,
    attenuation: ?f64 = null,
};
pub const Session = struct {
    lib: std.DynLib,
    handle: ?*anyopaque,
    publish: Publish,
    closeFn: *const fn (?*anyopaque) callconv(.C) void,
    drainFn: *const fn (?*anyopaque, u32) callconv(.C) c_int,
    errorFn: *const fn (?*anyopaque) callconv(.C) i32,
    stateFn: ?*const fn (?*anyopaque) callconv(.C) u32 = null,
    statsFn: *const fn (?*anyopaque, [*]u8, u32) callconv(.C) void,
    spatialConflictFn: ?SpatialConflictFn = null,
    drain_timeout: u32,
    drain_result: ?c_int = null,
    mode: []const u8,
    configured_rate: f64,
    requested_rate: ?f64,
    rate_policy: []const u8,
    renderer_delay: ?u32 = null,
    volume: ?VolumeControl = null,
    auto_passthrough_enabled: bool = false,
    auto_passthrough_active: bool = false,
    pub fn init(config: *const playback.Config) !Session {
        const sink = config.wasapi orelse return error.WasapiConfigRequired;
        var lib = try u.library(sink.dllPath);
        errdefer lib.close();
        const version = try u.symbol(*const fn () callconv(.C) u32, &lib, "nsp_wasapi_abi_version");
        if (version() != 1) return error.WasapiAbiMismatch;
        const api = OpenApi{
            .shared = try u.symbol(OpenApi.Open, &lib, "nsp_wasapi_open"),
            .v2 = lib.lookup(OpenApi.OpenV2, "nsp_wasapi_open_v2"),
            .v3 = lib.lookup(OpenApi.OpenV3, "nsp_wasapi_open_v3"),
            .last_error = lib.lookup(OpenApi.LastError, "nsp_wasapi_last_open_error"),
        };
        const close = try u.symbol(*const fn (?*anyopaque) callconv(.C) void, &lib, "nsp_wasapi_close");
        const publish = try u.symbol(Publish, &lib, "nsp_wasapi_publish");
        const drain_fn = try u.symbol(*const fn (?*anyopaque, u32) callconv(.C) c_int, &lib, "nsp_wasapi_drain");
        const err = try u.symbol(*const fn (?*anyopaque) callconv(.C) i32, &lib, "nsp_wasapi_error");
        const state_fn = lib.lookup(*const fn (?*anyopaque) callconv(.C) u32, "nsp_wasapi_state");
        const stats = try u.symbol(*const fn (?*anyopaque, [*]u8, u32) callconv(.C) void, &lib, "nsp_wasapi_stats");
        const spatial_conflict_fn = lib.lookup(SpatialConflictFn, "nsp_wasapi_spatial_conflict");
        const wide = try u.wide(sink.endpointId);
        defer u.a.free(wide);
        return .{
            .lib = lib,
            .handle = try api.open(wide.ptr, config),
            .publish = publish,
            .closeFn = close,
            .drainFn = drain_fn,
            .errorFn = err,
            .stateFn = state_fn,
            .statsFn = stats,
            .spatialConflictFn = spatial_conflict_fn,
            .drain_timeout = config.drainTimeoutMs,
            .mode = sink.mode,
            .configured_rate = config.sampleRate,
            .requested_rate = config.requestedDeviceSampleRate(),
            .rate_policy = config.deviceRatePolicy(),
            .renderer_delay = if (config.binauralEnabled()) stream.binaural_delay_frames else null,
            .auto_passthrough_enabled = if (config.binaural) |b| b.autoPassthroughOnSpatialConflict else false,
        };
    }
    pub fn bind(self: *Session, lib: *std.DynLib, pipeline: ?*anyopaque, config: processing.Config, loudness: ?playback.Loudness) !void {
        const native = processing.NativeConfig.from(config);
        if (loudness) |profile| {
            const Bind = *const fn (?*anyopaque, *const processing.NativeConfig, Publish, ?*anyopaque, f64, [*]const playback.LoudnessLevel, usize) callconv(.C) c_int;
            const bindFn = try u.symbol(Bind, lib, "nsp_pipeline_set_native_pool_output_v2");
            const read = try u.symbol(VolumeRead, &self.lib, "nsp_wasapi_hardware_volume_db");
            const set = try u.symbol(VolumeSet, lib, "nsp_pipeline_set_hardware_volume_db");
            if (bindFn(pipeline, &native, self.publish, self.handle, profile.referenceSplDb, profile.levels.ptr, profile.levels.len) != 0)
                return error.WasapiPoolBind;
            self.volume = .{ .read = read, .set = set, .pipeline = pipeline, .reference = profile.referenceSplDb };
            self.pollVolume();
            return;
        }
        const Bind = *const fn (?*anyopaque, *const processing.NativeConfig, Publish, ?*anyopaque) callconv(.C) c_int;
        const bindFn = try u.symbol(Bind, lib, "nsp_pipeline_set_native_pool_output");
        if (bindFn(pipeline, &native, self.publish, self.handle) != 0) return error.WasapiPoolBind;
    }
    pub fn pollVolume(self: *Session) void {
        if (self.volume) |*volume| {
            const db = volume.read(self.handle);
            volume.attenuation = if (std.math.isFinite(db)) db else null;
            volume.set(volume.pipeline, db);
        }
    }
    const Status = struct { name: []const u8, failure: ?anyerror = null };
    fn observation(self: *Session) Status {
        const state = if (self.stateFn) |read| read(self.handle) else 1;
        const hr = self.errorFn(self.handle);
        // Recovery retains the last HRESULT until the device is ready. Use a
        // single state read for both the label and the reported failure.
        if (state == 3 or (state != 2 and hr < 0))
            return .{ .name = "faulted", .failure = if (hr == unsupported_format) error.WasapiUnsupportedFormat else error.WasapiOutputFailed };
        return switch (self.drain_result orelse 0) {
            0 => .{ .name = if (state == 2) "recovering" else "running" },
            -2 => .{ .name = "faulted", .failure = error.WasapiDrainTimeout },
            else => .{ .name = "faulted", .failure = error.WasapiDrainFailed },
        };
    }
    pub fn failed(self: *Session) bool {
        return self.observation().failure != null;
    }
    pub fn hardwareAttenuation(self: *const Session) ?f64 {
        return if (self.volume) |volume| volume.attenuation else null;
    }
    pub fn stateName(self: *Session) []const u8 {
        return self.observation().name;
    }
    pub fn readSpatialConflict(self: *const Session) SpatialConflict {
        if (self.spatialConflictFn) |read| {
            var snapshot = SpatialConflict{};
            if (read(self.handle, &snapshot) == 0) return snapshot;
        }
        return .{
            .state = if (std.mem.eql(u8, self.mode, "exclusive")) 6 else 0,
            .conflict = 0,
        };
    }
    pub fn spatialConflictState(self: *const Session) u32 {
        return self.readSpatialConflict().state;
    }
    pub fn spatialConflictGeneration(self: *const Session) u64 {
        return self.readSpatialConflict().generation;
    }
    pub fn setAutoPassthroughEnabled(self: *Session, enabled: bool) void {
        self.auto_passthrough_enabled = enabled;
    }
    pub fn setAutoPassthroughActive(self: *Session, active: bool) void {
        self.auto_passthrough_active = active;
    }
    fn deviceClock(self: *const Session, stats: u.Value, state: []const u8) stream.DeviceClock {
        if (stats != .object or !std.mem.eql(u8, state, "running")) return .{};
        const reported_state = u.field(stats, "state");
        if (reported_state == .string and !std.mem.eql(u8, reported_state.string, "running")) return .{};
        // Only legacy DLLs omit deviceSampleRate. An explicit null is a
        // missing observation during recovery, even with a cached mix rate.
        const observed = stats.object.get("deviceSampleRate") orelse u.field(stats, "endpointSampleRate");
        const rate = std.math.cast(u32, u.number(observed) catch return .{}) orelse return .{};
        const buffer = std.math.cast(u32, u.number(u.field(stats, "deviceBufferFrames")) catch 0) orelse 0;
        return stream.DeviceClock.read(self.requested_rate, @floatFromInt(rate), buffer, true);
    }
    pub fn report(self: *Session, path: []const u8, endpoint: []const u8, source: u32) !void {
        var bytes: [2048]u8 = std.mem.zeroes([2048]u8);
        self.statsFn(self.handle, &bytes, bytes.len);
        var stats = try u.parse(std.mem.sliceTo(&bytes, 0));
        defer stats.deinit();
        const Loudness = struct { hardwareAttenuationDb: ?f64, referenceSplDb: f64, estimatedSplDb: ?f64 };
        const loudness: ?Loudness = if (self.volume) |volume| .{
            .hardwareAttenuationDb = volume.attenuation,
            .referenceSplDb = volume.reference,
            .estimatedSplDb = if (volume.attenuation) |db| volume.reference + db else null,
        } else null;
        const status = self.observation();
        const clock = self.deviceClock(stats.value, status.name);
        const received = u.number(u.field(stats.value, "receivedFrames")) catch null;
        const lookahead = if (clock.rate != null) u.number(u.field(stats.value, "resamplerLookaheadSourceFrames")) catch null else null;
        const SpatialConflictReport = struct {
            state: []const u8,
            conflict: bool,
            autoPassthroughEnabled: bool,
            autoPassthroughActive: bool,
            winrtOk: bool,
            win32Ok: bool,
            maxDynamicObjects: u32,
            generation: u64,
            winrtHr: i32,
            win32Hr: i32,
        };
        const conflict_raw = self.readSpatialConflict();
        const conflict_active = conflict_raw.conflict != 0 or isActiveConflictState(conflict_raw.state);
        const auto_passthrough_active = self.auto_passthrough_active or (self.auto_passthrough_enabled and conflict_active);
        const spatial_conflict = SpatialConflictReport{
            .state = spatialConflictStateName(conflict_raw.state),
            .conflict = conflict_active,
            .autoPassthroughEnabled = self.auto_passthrough_enabled,
            .autoPassthroughActive = auto_passthrough_active,
            .winrtOk = conflict_raw.winrt_ok != 0,
            .win32Ok = conflict_raw.win32_ok != 0,
            .maxDynamicObjects = conflict_raw.max_dynamic_objects,
            .generation = conflict_raw.generation,
            .winrtHr = conflict_raw.winrt_hr,
            .win32Hr = conflict_raw.win32_hr,
        };
        try u.writeJsonNoSync(path, .{
            .outputBackend = "wasapi",
            .endpointId = endpoint,
            .mode = self.mode,
            .outputLayout = "2.0",
            .sourceStream = source,
            .state = status.name,
            .sourceSampleRate = stream.source_rate,
            .configuredDeviceSampleRate = self.configured_rate,
            .requestedDeviceSampleRate = self.requested_rate,
            .deviceRatePolicy = self.rate_policy,
            .deviceSampleRate = clock.rate,
            .deviceRateMismatch = clock.mismatch,
            .deviceBufferFrames = clock.buffer_frames,
            .deviceBufferMs = clock.buffer_ms,
            .rendererDelayFrames = self.renderer_delay,
            .resamplerLookaheadSourceFrames = lookahead,
            .resamplerLookaheadMs = if (lookahead) |frames| stream.sourceSeconds(frames) * 1000 else null,
            .receivedFrames = received,
            .sourceFrames = received,
            .sourceSeconds = if (received) |frames| stream.sourceSeconds(frames) else null,
            .writtenFrames = u.field(stats.value, "writtenFrames"),
            .writtenSeconds = u.field(stats.value, "writtenSeconds"),
            .drained = if (self.drain_result) |result| result == 0 else null,
            .failure = if (status.failure) |err| @errorName(err) else null,
            .spatialConflict = spatial_conflict,
            .stats = stats.value,
            .loudness = loudness,
        });
    }
    /// Caller must finish every bound Rust producer before draining or closing.
    /// The normal exit and the early-unwind guard share one bounded attempt.
    pub fn drain(self: *Session) !void {
        if (self.drain_result == null) self.drain_result = self.drainFn(self.handle, self.drain_timeout);
        if (self.observation().failure) |err| return err;
    }
    pub fn deinit(self: *Session) void {
        self.closeFn(self.handle);
        self.lib.close();
    }
};

test "WASAPI v3 distinguishes shared follow, exact rates and pre-v3 compatibility" {
    const Fake = struct {
        var called: u32 = 0;
        var version: u32 = 0;
        var mode: u32 = 0;
        var period: u32 = 0;
        var rate: u32 = 0;
        var hr: i32 = 0;

        fn shared(_: [*:0]const u16) callconv(.C) ?*anyopaque {
            called += 1;
            version = 1;
            return &called;
        }
        fn v2(_: [*:0]const u16, exclusive: u32, frames: u32) callconv(.C) ?*anyopaque {
            called += 1;
            version = 2;
            mode = exclusive;
            period = frames;
            return &called;
        }
        fn v3(_: [*:0]const u16, exclusive: u32, frames: u32, requested: u32) callconv(.C) ?*anyopaque {
            called += 1;
            version = 3;
            mode = exclusive;
            period = frames;
            rate = requested;
            return if (hr == 0) &called else null;
        }
        fn lastError() callconv(.C) i32 {
            return hr;
        }
    };
    var api = OpenApi{ .shared = Fake.shared, .v2 = Fake.v2, .v3 = Fake.v3, .last_error = Fake.lastError };
    var config = playback.Config{
        .renderer = "binaural",
        .outputBackend = "wasapi",
        .wasapi = .{ .endpointId = "fixture", .periodFrames = 256 },
    };
    const id = std.unicode.utf8ToUtf16LeStringLiteral("fixture");
    for ([_]bool{ false, true }) |exclusive| {
        config.wasapi.?.mode = if (exclusive) "exclusive" else "shared";
        for ([_]u32{ 44100, 48000, 96000 }) |rate| {
            config.sampleRate = @floatFromInt(rate);
            _ = try api.open(id, &config);
            try std.testing.expectEqual(@as(u32, 3), Fake.version);
            try std.testing.expectEqual(@as(u32, @intFromBool(exclusive)), Fake.mode);
            try std.testing.expectEqual(@as(u32, 256), Fake.period);
            const expected = if (!exclusive and rate == 48000) @as(u32, 0) else rate;
            try std.testing.expectEqual(expected, Fake.rate);
        }
    }
    Fake.hr = unsupported_format;
    try std.testing.expectError(error.WasapiUnsupportedFormat, api.open(id, &config));
    Fake.hr = -1;
    try std.testing.expectError(error.WasapiExclusiveEndpointOpen, api.open(id, &config));
    config.wasapi.?.mode = "shared";
    try std.testing.expectError(error.WasapiEndpointOpen, api.open(id, &config));
    try std.testing.expectEqual(@as(u32, 9), Fake.called);
    Fake.hr = 0;
    for ([_]f64{ 0, 48000.5, 88200, std.math.nan(f64) }) |rate| {
        config.sampleRate = rate;
        try std.testing.expectError(error.WasapiSampleRateUnsupported, api.open(id, &config));
    }
    api.v3 = null;
    for ([_]f64{ 44100, 96000 }) |rate| {
        config.sampleRate = rate;
        try std.testing.expectError(error.WasapiSampleRateUnsupported, api.open(id, &config));
    }
    try std.testing.expectEqual(@as(u32, 9), Fake.called);
    config.sampleRate = 48000;
    for ([_]bool{ true, false }) |binaural| {
        // Legacy renderer settings continue to use v1/v2 even in a v3 DLL.
        if (!binaural) {
            config.renderer = "roar";
            api.v3 = Fake.v3;
        }
        config.wasapi.?.mode = "shared";
        _ = try api.open(id, &config);
        try std.testing.expectEqual(@as(u32, 1), Fake.version);
        config.wasapi.?.mode = "exclusive";
        _ = try api.open(id, &config);
        try std.testing.expect(Fake.version == 2 and Fake.mode == 1 and Fake.period == 256);
    }
}

test "WASAPI output preserves null clock observations and drains only once on every exit" {
    const Fake = struct {
        code: c_int = 0,
        hr: i32 = 0,
        drains: u32 = 0,
        state: u32 = 1,
        json: []const u8 =
            \\{"state":"running","deviceSampleRate":96000,"deviceBufferFrames":960,"receivedFrames":960,"writtenFrames":1401,"writtenSeconds":0.02,"resamplerLookaheadSourceFrames":144}
        ,

        fn from(handle: ?*anyopaque) *@This() {
            return @ptrCast(@alignCast(handle.?));
        }
        fn readState(handle: ?*anyopaque) callconv(.C) u32 {
            return from(handle).state;
        }
        fn readError(handle: ?*anyopaque) callconv(.C) i32 {
            return from(handle).hr;
        }
        fn readStats(handle: ?*anyopaque, out: [*]u8, _: u32) callconv(.C) void {
            const bytes = from(handle).json;
            @memcpy(out[0..bytes.len], bytes);
            out[bytes.len] = 0;
        }
        fn drain(handle: ?*anyopaque, timeout: u32) callconv(.C) c_int {
            const self = from(handle);
            self.drains += 1;
            return if (timeout == 500) self.code else -1;
        }
    };
    var fake = Fake{};
    var session = Session{
        .lib = undefined,
        .handle = &fake,
        .publish = undefined,
        .closeFn = undefined,
        .drainFn = Fake.drain,
        .errorFn = Fake.readError,
        .stateFn = Fake.readState,
        .statsFn = Fake.readStats,
        .drain_timeout = 500,
        .mode = "shared",
        .configured_rate = 48000,
        .requested_rate = null,
        .rate_policy = "system-mix",
    };
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(dir);
    const path = try u.join(&.{ dir, "wasapi-output.json" });
    defer u.a.free(path);
    try session.report(path, "fixture", 0);
    const result = try u.load(path);
    defer result.deinit();
    try std.testing.expectEqualStrings("system-mix", try u.string(u.field(result.value, "deviceRatePolicy")));
    try std.testing.expect(u.field(result.value, "requestedDeviceSampleRate") == .null);
    try std.testing.expect(u.field(result.value, "deviceRateMismatch") == .null);
    try std.testing.expectEqual(@as(f64, 96000), u.field(result.value, "deviceSampleRate").float);
    try std.testing.expectEqual(@as(f64, 10), u.field(result.value, "deviceBufferMs").float);
    try std.testing.expectEqual(@as(f64, 3), u.field(result.value, "resamplerLookaheadMs").float);
    try std.testing.expectEqual(@as(f64, 0.02), u.field(result.value, "sourceSeconds").float);
    try std.testing.expectEqual(@as(f64, 0.02), u.field(result.value, "writtenSeconds").float);
    try std.testing.expectEqual(@as(u64, 1401), try u.number(u.field(result.value, "writtenFrames")));
    const old = try u.parse(
        \\{"endpointSampleRate":44100,"deviceBufferFrames":441}
    );
    defer old.deinit();
    const legacy = session.deviceClock(old.value, "running");
    try std.testing.expect(legacy.rate == 44100 and legacy.buffer_ms == 10);
    try std.testing.expect(session.deviceClock(old.value, "recovering").rate == null);
    const missing = try u.parse(
        \\{"deviceSampleRate":null,"endpointSampleRate":44100,"deviceBufferFrames":441}
    );
    defer missing.deinit();
    try std.testing.expect(session.deviceClock(missing.value, "running").rate == null);
    fake.state = 2;
    fake.hr = -1;
    try session.report(path, "fixture", 0);
    const recovery = try u.load(path);
    defer recovery.deinit();
    try std.testing.expectEqualStrings("recovering", try u.string(u.field(recovery.value, "state")));
    try std.testing.expect(u.field(recovery.value, "deviceSampleRate") == .null);
    try std.testing.expect(u.field(recovery.value, "deviceBufferFrames") == .null);
    try std.testing.expect(u.field(recovery.value, "resamplerLookaheadSourceFrames") == .null);
    fake = .{};
    try session.drain();
    try session.drain();
    try std.testing.expectEqual(@as(u32, 1), fake.drains);
    session.drain_result = null;
    fake = .{ .code = -2 };
    try std.testing.expectError(error.WasapiDrainTimeout, session.drain());
    try std.testing.expectError(error.WasapiDrainTimeout, session.drain());
    try std.testing.expectEqual(@as(u32, 1), fake.drains);
    try std.testing.expectEqualStrings("faulted", session.observation().name);
    session.drain_result = null;
    fake = .{ .code = -3, .hr = unsupported_format, .state = 3 };
    try std.testing.expectError(error.WasapiUnsupportedFormat, session.drain());
    try std.testing.expectError(error.WasapiUnsupportedFormat, session.drain());
    try std.testing.expectEqual(@as(u32, 1), fake.drains);
}

test "WASAPI spatial conflict export is optional and serialized into wasapi-output.json" {
    const Fake = struct {
        snapshot: SpatialConflict = .{
            .state = 3,
            .conflict = 1,
            .winrt_ok = 1,
            .win32_ok = 1,
            .max_dynamic_objects = 112,
            .generation = 4,
            .winrt_hr = 0,
            .win32_hr = 0,
        },
        fn from(handle: ?*anyopaque) *@This() {
            return @ptrCast(@alignCast(handle.?));
        }
        fn readState(_: ?*anyopaque) callconv(.C) u32 {
            return 1;
        }
        fn readError(_: ?*anyopaque) callconv(.C) i32 {
            return 0;
        }
        fn readStats(_: ?*anyopaque, out: [*]u8, _: u32) callconv(.C) void {
            const bytes =
                \\{"state":"running","deviceSampleRate":48000,"deviceBufferFrames":480,"receivedFrames":480,"writtenFrames":480,"writtenSeconds":0.01}
            ;
            @memcpy(out[0..bytes.len], bytes);
            out[bytes.len] = 0;
        }
        fn readSpatial(handle: ?*anyopaque, out: *SpatialConflict) callconv(.C) c_int {
            out.* = from(handle).snapshot;
            return 0;
        }
    };
    var fake = Fake{};
    var session = Session{
        .lib = undefined,
        .handle = &fake,
        .publish = undefined,
        .closeFn = undefined,
        .drainFn = undefined,
        .errorFn = Fake.readError,
        .stateFn = Fake.readState,
        .statsFn = Fake.readStats,
        .spatialConflictFn = Fake.readSpatial,
        .drain_timeout = 500,
        .mode = "shared",
        .configured_rate = 48000,
        .requested_rate = null,
        .rate_policy = "system-mix",
        .auto_passthrough_enabled = true,
    };
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(dir);
    const path = try u.join(&.{ dir, "wasapi-output.json" });
    defer u.a.free(path);

    try session.report(path, "fixture", 0);
    const active = try u.load(path);
    defer active.deinit();
    const sc = u.field(active.value, "spatialConflict");
    try std.testing.expectEqualStrings("dolby_atmos_headphones", try u.string(u.field(sc, "state")));
    try std.testing.expect(u.yes(u.field(sc, "conflict")));
    try std.testing.expect(u.yes(u.field(sc, "autoPassthroughEnabled")));
    try std.testing.expect(u.yes(u.field(sc, "autoPassthroughActive")));
    try std.testing.expectEqual(@as(u64, 112), try u.number(u.field(sc, "maxDynamicObjects")));
    try std.testing.expectEqual(@as(u64, 4), try u.number(u.field(sc, "generation")));

    // Backward-compatible fallback when older v1 DLL lacks nsp_wasapi_spatial_conflict.
    session.spatialConflictFn = null;
    session.auto_passthrough_enabled = false;
    session.mode = "shared";
    try std.testing.expectEqual(@as(u32, 0), session.spatialConflictState());
    session.mode = "exclusive";
    try std.testing.expectEqual(@as(u32, 6), session.spatialConflictState());
    try session.report(path, "fixture", 0);
    const exclusive_rep = try u.load(path);
    defer exclusive_rep.deinit();
    const sc_ex = u.field(exclusive_rep.value, "spatialConflict");
    try std.testing.expectEqualStrings("bypassed_exclusive", try u.string(u.field(sc_ex, "state")));
    try std.testing.expect(!u.yes(u.field(sc_ex, "conflict")));
}
