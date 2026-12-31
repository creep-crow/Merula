// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Explicit shared/exclusive endpoint sink. Audio stays in native Rust/C++ code.
const std = @import("std");
const u = @import("common.zig");
const processing = @import("output_processing.zig");
const playback = @import("desktop_playback.zig");
const stream = @import("output_stream.zig");

const unsupported_format: i32 = @bitCast(@as(u32, 0x88890008)); // AUDCLNT_E_UNSUPPORTED_FORMAT

// Optional v1 observation. A pre-P2 DLL provides no evidence of an "off" state.
const NativeSpatialStatus = extern struct {
    size: u32 = @sizeOf(NativeSpatialStatus),
    version: u32 = 1,
    format: u32 = 0,
    max_dynamic_objects: u32 = 0,
    count_valid: u32 = 0,
    count_mismatch: u32 = 0,
    double_spatialization: u32 = 0,
    exclusive: u32 = 0,
};
const ReadSpatialStatus = *const fn (?*anyopaque, *NativeSpatialStatus) callconv(.C) c_int;

pub const SpatialAudio = struct {
    pub const Format = enum(u32) {
        unknown = 0,
        off = 1,
        WindowsSonic = 2,
        DolbyAtmosForHeadphones = 3,
        DTSHeadphoneX = 4,
        unavailable = 5,
        DolbyAtmosForSpeakers = 6,
        DolbyAtmosForHomeTheater = 7,
        DTSXUltra = 8,
        DTSXForHomeTheater = 9,

        fn conflicts(self: Format, shared: bool) bool {
            return shared and switch (self) {
                .WindowsSonic, .DolbyAtmosForHeadphones, .DTSHeadphoneX => true,
                .DolbyAtmosForSpeakers, .DolbyAtmosForHomeTheater, .DTSXUltra, .DTSXForHomeTheater => true,
                .unknown, .off, .unavailable => false,
            };
        }

        fn validWarning(self: Format, shared: bool, max_dynamic_objects: ?u32, count_mismatch: bool, warning: bool) bool {
            if (self == .unknown and shared and !count_mismatch and (max_dynamic_objects orelse 0) > 0) {
                return true;
            }
            return warning == self.conflicts(shared);
        }
    };
    format: Format = .unavailable,
    maxDynamicObjects: ?u32 = null,
    countMismatch: bool = false,
    doubleSpatialization: bool = false,

    // Only the selected output endpoint is relevant. The capture endpoint's
    // frontend format can be active even on a different, entirely clean sink.
    pub fn fromReport(report: u.Value, cfg: *const playback.Config) ?SpatialAudio {
        if (!cfg.binauralEnabled() or !std.mem.eql(u8, cfg.outputBackend, "wasapi")) return null;
        const sink = cfg.wasapi orelse return null;
        const id = u.string(u.field(report, "endpointId")) catch return null;
        const mode = u.string(u.field(report, "mode")) catch return null;
        if (id.len == 0 or !std.mem.eql(u8, id, sink.endpointId) or !std.mem.eql(u8, mode, sink.mode)) return null;
        if (!std.mem.eql(u8, mode, "shared") and !std.mem.eql(u8, mode, "exclusive")) return null;
        const value = u.field(report, "spatialAudio");
        const name = u.string(u.field(value, "format")) catch return null;
        const format = std.meta.stringToEnum(Format, name) orelse return null;
        const count = u.field(value, "maxDynamicObjects");
        const max_dynamic_objects: ?u32 = if (count == .null) null else std.math.cast(u32, u.number(count) catch return null) orelse return null;
        const mismatch = u.field(value, "countMismatch");
        const warning = u.field(value, "doubleSpatialization");
        if (mismatch != .bool or warning != .bool or
            !format.validWarning(std.mem.eql(u8, mode, "shared"), max_dynamic_objects, mismatch.bool, warning.bool)) return null;
        return .{
            .format = format,
            .maxDynamicObjects = max_dynamic_objects,
            .countMismatch = mismatch.bool,
            .doubleSpatialization = warning.bool,
        };
    }
};

const OpenApi = struct {
    const Open = *const fn ([*:0]const u16) callconv(.C) ?*anyopaque;
    const OpenV2 = *const fn ([*:0]const u16, u32, u32) callconv(.C) ?*anyopaque;
    const OpenV3 = *const fn ([*:0]const u16, u32, u32, u32) callconv(.C) ?*anyopaque;
    const OpenV4 = *const fn ([*:0]const u16, u32, u32, u32, u32) callconv(.C) ?*anyopaque;
    const LastError = *const fn () callconv(.C) i32;
    const flag_low_latency_tracked: u32 = 1;

    shared: Open,
    v2: ?OpenV2,
    v3: ?OpenV3,
    v4: ?OpenV4 = null,
    last_error: ?LastError,

    fn open(self: OpenApi, endpoint: [*:0]const u16, config: *const playback.Config) !*anyopaque {
        const sink = config.wasapi orelse return error.WasapiConfigRequired;
        const exclusive = std.mem.eql(u8, sink.mode, "exclusive");
        if (!exclusive and !std.mem.eql(u8, sink.mode, "shared")) return error.InvalidWasapiMode;
        const binaural = config.binauralEnabled();
        if (config.sampleRate != 48000 and (!binaural or (config.sampleRate != 44100 and config.sampleRate != 88200 and config.sampleRate != 96000 and config.sampleRate != 176400 and config.sampleRate != 192000)))
            return error.WasapiSampleRateUnsupported;
        const low_latency_tracked = binaural and exclusive and config.sampleRate == 48000 and
            (if (config.binaural) |b| b.lowLatencyMode == .jit and b.headTracking.enabled else false);
        // Only old 48 kHz profiles can use a pre-v3 DLL. Never retry a failed
        // v3/v4 negotiation with a less restrictive format or a different mode,
        // and never silently fall back to open_v3 in low-latency tracked mode.
        const handle = if (low_latency_tracked)
            (self.v4 orelse return error.WasapiLowLatencyAbiRequired)(endpoint, 1, sink.periodFrames, 48000, flag_low_latency_tracked)
        else if (binaural and self.v3 != null)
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
    spatialFn: ?ReadSpatialStatus = null,
    spatial_audio: ?SpatialAudio = null,
    statsFn: *const fn (?*anyopaque, [*]u8, u32) callconv(.C) void,
    drain_timeout: u32,
    drain_result: ?c_int = null,
    mode: []const u8,
    configured_rate: f64,
    requested_rate: ?f64,
    rate_policy: []const u8,
    renderer_delay: ?u32 = null,
    volume: ?VolumeControl = null,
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
            .v4 = lib.lookup(OpenApi.OpenV4, "nsp_wasapi_open_v4"),
            .last_error = lib.lookup(OpenApi.LastError, "nsp_wasapi_last_open_error"),
        };
        const close = try u.symbol(*const fn (?*anyopaque) callconv(.C) void, &lib, "nsp_wasapi_close");
        const publish = try u.symbol(Publish, &lib, "nsp_wasapi_publish");
        const drain_fn = try u.symbol(*const fn (?*anyopaque, u32) callconv(.C) c_int, &lib, "nsp_wasapi_drain");
        const err = try u.symbol(*const fn (?*anyopaque) callconv(.C) i32, &lib, "nsp_wasapi_error");
        const state_fn = lib.lookup(*const fn (?*anyopaque) callconv(.C) u32, "nsp_wasapi_state");
        const stats = try u.symbol(*const fn (?*anyopaque, [*]u8, u32) callconv(.C) void, &lib, "nsp_wasapi_stats");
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
            .spatialFn = if (config.binauralEnabled()) lib.lookup(ReadSpatialStatus, "nsp_wasapi_spatial_status") else null,
            .statsFn = stats,
            .drain_timeout = config.drainTimeoutMs,
            .mode = sink.mode,
            .configured_rate = config.sampleRate,
            .requested_rate = config.requestedDeviceSampleRate(),
            .rate_policy = config.deviceRatePolicy(),
            .renderer_delay = if (config.binauralEnabled()) stream.binaural_delay_frames else null,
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
    // Called only from the host control loop while the sink is alive. Never
    // let an invalidated endpoint or a failed read retain a previous alert.
    pub fn pollSpatial(self: *Session, state: []const u8) void {
        self.spatial_audio = null;
        if (self.drain_result != null or !std.mem.eql(u8, state, "running")) return;
        const read = self.spatialFn orelse return;
        var wire = NativeSpatialStatus{};
        if (read(self.handle, &wire) != 0 or wire.size != @sizeOf(NativeSpatialStatus) or wire.version != 1 or
            wire.exclusive != @intFromBool(std.mem.eql(u8, self.mode, "exclusive")) or
            wire.count_valid > 1 or wire.count_mismatch > 1 or wire.double_spatialization > 1) return;
        const format = std.meta.intToEnum(SpatialAudio.Format, wire.format) catch return;
        const max_dynamic_objects: ?u32 = if (wire.count_valid == 1) wire.max_dynamic_objects else null;
        const count_mismatch = wire.count_mismatch == 1;
        const warning = wire.double_spatialization == 1;
        if (!format.validWarning(std.mem.eql(u8, self.mode, "shared"), max_dynamic_objects, count_mismatch, warning)) return;
        self.spatial_audio = .{
            .format = format,
            .maxDynamicObjects = max_dynamic_objects,
            .countMismatch = count_mismatch,
            .doubleSpatialization = warning,
        };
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
        const stats_state = u.field(stats.value, "state");
        const still_running = self.drain_result == null and std.mem.eql(u8, status.name, "running") and
            (stats_state == .null or (stats_state == .string and std.mem.eql(u8, stats_state.string, "running")));
        const clock = self.deviceClock(stats.value, status.name);
        const received = u.number(u.field(stats.value, "receivedFrames")) catch null;
        const lookahead = if (clock.rate != null) u.number(u.field(stats.value, "resamplerLookaheadSourceFrames")) catch null else null;
        try u.writeJsonNoSync(path, .{
            .outputBackend = "wasapi",
            .endpointId = endpoint,
            .mode = self.mode,
            .outputLayout = "2.0",
            .sourceStream = source,
            .state = status.name,
            .spatialAudio = if (still_running) self.spatial_audio else null,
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
        for ([_]u32{ 44100, 48000, 88200, 96000, 176400, 192000 }) |rate| {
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
    try std.testing.expectEqual(@as(u32, 15), Fake.called);
    Fake.hr = 0;
    for ([_]f64{ 0, 32000, 48000.5, 384000, std.math.nan(f64) }) |rate| {
        config.sampleRate = rate;
        try std.testing.expectError(error.WasapiSampleRateUnsupported, api.open(id, &config));
    }
    api.v3 = null;
    for ([_]f64{ 44100, 88200, 96000, 176400, 192000 }) |rate| {
        config.sampleRate = rate;
        try std.testing.expectError(error.WasapiSampleRateUnsupported, api.open(id, &config));
    }
    try std.testing.expectEqual(@as(u32, 15), Fake.called);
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

test "WASAPI binaural spatial report uses the active format and clears stale alerts" {
    const Fake = struct {
        wire: NativeSpatialStatus = .{},
        result: c_int = 0,
        calls: u32 = 0,
        fn status(handle: ?*anyopaque, out: *NativeSpatialStatus) callconv(.C) c_int {
            const self: *@This() = @ptrCast(@alignCast(handle.?));
            self.calls += 1;
            if (out.size != 32 or out.version != 1) return -1;
            out.* = self.wire;
            return self.result;
        }
        fn err(_: ?*anyopaque) callconv(.C) i32 {
            return 0;
        }
        fn stats(_: ?*anyopaque, bytes: [*]u8, _: u32) callconv(.C) void {
            @memcpy(bytes[0..2], "{}");
        }
    };
    var fake = Fake{};
    var session = Session{
        .lib = undefined,
        .handle = &fake,
        .publish = undefined,
        .closeFn = undefined,
        .drainFn = undefined,
        .errorFn = Fake.err,
        .statsFn = Fake.stats,
        .drain_timeout = 500,
        .mode = "shared",
        .configured_rate = 48000,
        .requested_rate = null,
        .rate_policy = "system-mix",
    };
    session.pollSpatial("running");
    try std.testing.expect(session.spatial_audio == null and fake.calls == 0);
    session.spatialFn = Fake.status;
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(dir);
    const path = try u.join(&.{ dir, "wasapi-output.json" });
    defer u.a.free(path);
    // The index is the raw DLL code. In particular code 6 must survive the
    // entire status path as Atmos for Speakers, distinct from code 3.
    const formats = [_]SpatialAudio.Format{
        .unknown,               .off,                      .WindowsSonic, .DolbyAtmosForHeadphones, .DTSHeadphoneX, .unavailable,
        .DolbyAtmosForSpeakers, .DolbyAtmosForHomeTheater, .DTSXUltra,    .DTSXForHomeTheater,
    };
    for (formats, 0..) |format, wire_code| {
        for ([_]bool{ false, true }) |exclusive| {
            const active = wire_code >= 2 and wire_code != 5;
            const expected = active and !exclusive;
            session.mode = if (exclusive) "exclusive" else "shared";
            fake.wire = .{
                .format = @intCast(wire_code),
                .exclusive = @intFromBool(exclusive),
                .double_spatialization = @intFromBool(expected),
                .count_valid = 1,
                .max_dynamic_objects = if (format == .unknown) 16 else 0,
                .count_mismatch = @intFromBool(format == .unknown or active),
            };
            session.pollSpatial("running");
            try session.report(path, "sink", 0);
            const report = try u.load(path);
            defer report.deinit();
            const cfg = playback.Config{ .renderer = "binaural", .outputBackend = "wasapi", .wasapi = .{ .endpointId = "sink", .mode = session.mode } };
            const observed = SpatialAudio.fromReport(report.value, &cfg).?;
            try std.testing.expectEqual(format, observed.format);
            try std.testing.expectEqual(expected, observed.doubleSpatialization);
            try std.testing.expectEqual(fake.wire.max_dynamic_objects, observed.maxDynamicObjects.?);
            try std.testing.expectEqual(fake.wire.count_mismatch == 1, observed.countMismatch);
        }
    }
    session.mode = "shared";
    // Shared unknown OEM GUID with dynamic objects warns and survives report round-trip.
    const shared_cfg = playback.Config{ .renderer = "binaural", .outputBackend = "wasapi", .wasapi = .{ .endpointId = "sink", .mode = "shared" } };
    const exclusive_cfg = playback.Config{ .renderer = "binaural", .outputBackend = "wasapi", .wasapi = .{ .endpointId = "sink", .mode = "exclusive" } };
    for ([_]struct {
        mode: []const u8,
        wire: NativeSpatialStatus,
        expected_count: ?u32,
        expected_warning: bool,
    }{
        .{
            .mode = "shared",
            .wire = .{ .format = 0, .count_valid = 1, .max_dynamic_objects = 4, .double_spatialization = 1 },
            .expected_count = 4,
            .expected_warning = true,
        },
        .{
            .mode = "shared",
            .wire = .{ .format = 0, .count_valid = 1, .max_dynamic_objects = 4, .double_spatialization = 0 },
            .expected_count = 4,
            .expected_warning = false,
        },
        .{
            .mode = "shared",
            .wire = .{ .format = 0, .count_valid = 1, .max_dynamic_objects = 0, .double_spatialization = 0 },
            .expected_count = 0,
            .expected_warning = false,
        },
        .{
            .mode = "shared",
            .wire = .{ .format = 0, .count_valid = 0, .max_dynamic_objects = 4, .double_spatialization = 0 },
            .expected_count = null,
            .expected_warning = false,
        },
        .{
            .mode = "exclusive",
            .wire = .{ .format = 0, .exclusive = 1, .count_valid = 1, .max_dynamic_objects = 4, .double_spatialization = 0 },
            .expected_count = 4,
            .expected_warning = false,
        },
    }) |case| {
        session.mode = case.mode;
        fake.wire = case.wire;
        session.pollSpatial("running");
        try session.report(path, "sink", 0);
        const report = try u.load(path);
        defer report.deinit();
        const cfg = if (std.mem.eql(u8, case.mode, "exclusive")) &exclusive_cfg else &shared_cfg;
        const observed = SpatialAudio.fromReport(report.value, cfg).?;
        try std.testing.expectEqual(SpatialAudio.Format.unknown, observed.format);
        try std.testing.expectEqual(case.expected_count, observed.maxDynamicObjects);
        try std.testing.expect(!observed.countMismatch);
        try std.testing.expectEqual(case.expected_warning, observed.doubleSpatialization);
    }
    session.mode = "shared";
    for ([_]NativeSpatialStatus{
        .{ .format = 0, .count_valid = 1, .max_dynamic_objects = 0, .double_spatialization = 1 },
        .{ .format = 0, .count_valid = 0, .max_dynamic_objects = 4, .double_spatialization = 1 },
        .{ .format = 0, .count_valid = 1, .max_dynamic_objects = 4, .count_mismatch = 1, .double_spatialization = 1 },
        .{ .format = 0, .count_valid = 1, .max_dynamic_objects = 4, .double_spatialization = 2 },
    }) |invalid| {
        fake.wire = invalid;
        session.pollSpatial("running");
        try std.testing.expect(session.spatial_audio == null);
    }
    session.mode = "exclusive";
    fake.wire = .{ .format = 0, .exclusive = 1, .count_valid = 1, .max_dynamic_objects = 4, .double_spatialization = 1 };
    session.pollSpatial("running");
    try std.testing.expect(session.spatial_audio == null);
    for ([_]struct { json: []const u8, cfg: *const playback.Config }{
        .{
            .json =
            \\{"endpointId":"sink","mode":"shared","spatialAudio":{"format":"unknown","maxDynamicObjects":0,"countMismatch":false,"doubleSpatialization":true}}
            ,
            .cfg = &shared_cfg,
        },
        .{
            .json =
            \\{"endpointId":"sink","mode":"shared","spatialAudio":{"format":"unknown","maxDynamicObjects":null,"countMismatch":false,"doubleSpatialization":true}}
            ,
            .cfg = &shared_cfg,
        },
        .{
            .json =
            \\{"endpointId":"sink","mode":"shared","spatialAudio":{"format":"unknown","maxDynamicObjects":4,"countMismatch":true,"doubleSpatialization":true}}
            ,
            .cfg = &shared_cfg,
        },
        .{
            .json =
            \\{"endpointId":"sink","mode":"exclusive","spatialAudio":{"format":"unknown","maxDynamicObjects":4,"countMismatch":false,"doubleSpatialization":true}}
            ,
            .cfg = &exclusive_cfg,
        },
    }) |invalid_report| {
        const parsed = try u.parse(invalid_report.json);
        defer parsed.deinit();
        try std.testing.expect(SpatialAudio.fromReport(parsed.value, invalid_report.cfg) == null);
    }
    session.mode = "shared";
    fake.wire = .{ .format = 2, .double_spatialization = 1 };
    session.pollSpatial("running");
    try std.testing.expect(session.spatial_audio.?.doubleSpatialization and session.spatial_audio.?.maxDynamicObjects == null);
    const calls = fake.calls;
    session.pollSpatial("recovering");
    try std.testing.expect(session.spatial_audio == null and fake.calls == calls);
    fake.result = -1;
    session.pollSpatial("running");
    try std.testing.expect(session.spatial_audio == null);
    fake.result = 0;
    for ([_]NativeSpatialStatus{ .{ .version = 2 }, .{ .size = 0 }, .{ .format = 99 }, .{ .exclusive = 1 }, .{ .format = 1, .double_spatialization = 1 } }) |invalid| {
        fake.wire = invalid;
        session.pollSpatial("running");
        try std.testing.expect(session.spatial_audio == null);
    }
    session.spatialFn = null;
    session.pollSpatial("running");
    try std.testing.expect(session.spatial_audio == null);
    session.drain_result = 0;
    session.pollSpatial("running");
    try std.testing.expect(session.spatial_audio == null);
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

test "WASAPI low-latency tracked mode requires open_v4 without silent v3 fallback" {
    const Fake = struct {
        var called: u32 = 0;
        var version: u32 = 0;
        var mode: u32 = 0;
        var period: u32 = 0;
        var rate: u32 = 0;
        var flags: u32 = 0;

        fn shared(_: [*:0]const u16) callconv(.C) ?*anyopaque {
            called += 1;
            version = 1;
            return &called;
        }
        fn v3(_: [*:0]const u16, exclusive: u32, frames: u32, requested: u32) callconv(.C) ?*anyopaque {
            called += 1;
            version = 3;
            mode = exclusive;
            period = frames;
            rate = requested;
            flags = 0;
            return &called;
        }
        fn v4(_: [*:0]const u16, exclusive: u32, frames: u32, requested: u32, open_flags: u32) callconv(.C) ?*anyopaque {
            called += 1;
            version = 4;
            mode = exclusive;
            period = frames;
            rate = requested;
            flags = open_flags;
            return &called;
        }
    };
    const id = std.unicode.utf8ToUtf16LeStringLiteral("fixture");
    var config = playback.Config{
        .renderer = "binaural",
        .outputBackend = "wasapi",
        .sampleRate = 48000,
        .wasapi = .{ .endpointId = "fixture", .mode = "exclusive", .periodFrames = 128 },
        .binaural = .{ .lowLatencyMode = .jit, .headTracking = .{ .enabled = true } },
    };
    var api_without_v4 = OpenApi{ .shared = Fake.shared, .v2 = null, .v3 = Fake.v3, .v4 = null, .last_error = null };
    try std.testing.expectError(error.WasapiLowLatencyAbiRequired, api_without_v4.open(id, &config));
    try std.testing.expectEqual(@as(u32, 0), Fake.called);

    // Non-48 kHz or non-JIT paths still use v3 normally without requiring v4.
    config.sampleRate = 96000;
    _ = try api_without_v4.open(id, &config);
    try std.testing.expectEqual(@as(u32, 3), Fake.version);
    try std.testing.expectEqual(@as(u32, 96000), Fake.rate);

    // With v4 present, 48 kHz exclusive tracked JIT opens via v4 with flag_low_latency_tracked.
    config.sampleRate = 48000;
    var api_with_v4 = OpenApi{ .shared = Fake.shared, .v2 = null, .v3 = Fake.v3, .v4 = Fake.v4, .last_error = null };
    _ = try api_with_v4.open(id, &config);
    try std.testing.expectEqual(@as(u32, 4), Fake.version);
    try std.testing.expectEqual(@as(u32, 1), Fake.mode);
    try std.testing.expectEqual(@as(u32, 128), Fake.period);
    try std.testing.expectEqual(@as(u32, 48000), Fake.rate);
    try std.testing.expectEqual(OpenApi.flag_low_latency_tracked, Fake.flags);
}
