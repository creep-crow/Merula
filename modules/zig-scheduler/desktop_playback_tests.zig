// Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const std = @import("std");
const Config = @import("desktop_playback.zig").Config;
comptime {
    std.testing.refAllDecls(@import("binaural.zig"));
    std.testing.refAllDecls(@import("hptf_loader.zig"));
}
fn valid() Config {
    return .{ .bridgeDll = "C:\\fixture\\bridge.dll", .asioDll = "C:\\fixture\\asio.dll", .driver = "asio:test" };
}

test "processing-only headphone calibration reload requests binaural preparation" {
    const settings: @import("binaural.zig").Settings = .{ .mode = .hybrid, .sofaFile = "C:/fixture/head.sofa" };
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, "{\"processing\":{\"headphoneCalibration\":{\"source\":\"personal\"}}}", .{});
    defer parsed.deinit();
    try std.testing.expect(@import("desktop_playback.zig").liveBinauralNeedsPreparation(parsed.value, settings));
}

test "phase3 output calibration and low latency parity" {
    var value = valid();
    value.renderer = "binaural";
    value.outputProcessing = .{ .headphoneCalibration = .{} };
    try value.validate();
    value.outputProcessing.?.headphoneCalibration = .{ .source = .personal, .firFile = "C:/fixture/model.wav" };
    try value.validate();
    value.outputProcessing.?.headphoneCalibration = .{ .source = .personal };
    try std.testing.expectError(error.InvalidBinauralConfig, value.validate());
    value.outputProcessing.?.headphoneCalibration = .{ .source = .personal, .firFile = "relative.wav" };
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, value.validate());
    try std.testing.expect(@import("desktop_playback.zig").sameHeadphoneCalibration(.{}, .{}));
    var a: @import("binaural.zig").Settings = .{ .lowLatencyMode = .jit };
    var values: [5]u32 = undefined;
    var entries: [5]@import("binaural.zig").TlvEntry = undefined;
    a.drrFrComp = 0.5;
    a.preferenceTiltDbPerOct = -0.4;
    try std.testing.expectEqual(@as(usize, 5), try @import("binaural.zig").buildExtensionEntries(a, .{ .compensationPolicy = .@"force-apply" }, &values, &entries));
    try std.testing.expectEqual(@as(u32, 2), values[0]);
    try std.testing.expectEqual(@as(u32, 2), values[1]);
    try std.testing.expectEqual(@as(u32, 1), values[2]);
    try std.testing.expectEqual(@as(u32, @bitCast(@as(f32, 0.5))), values[3]);
    try std.testing.expectEqual(@as(u32, @import("binaural.zig").TlvTags.drr_fr_comp), entries[3].tag);
    try std.testing.expectEqual(@as(u32, @bitCast(@as(f32, -0.4))), values[4]);
    try std.testing.expectEqual(@as(u32, @import("binaural.zig").TlvTags.preference_tilt), entries[4].tag);
    try std.testing.expectEqual(@as(usize, 0), try @import("binaural.zig").buildStartupExtensionEntries(a, null, 0, &values, &entries));
    try std.testing.expectEqual(@as(usize, 1), try @import("binaural.zig").buildStartupExtensionEntries(a, null, (1 << 7) | (1 << 10), &values, &entries));
    try std.testing.expectEqual(@as(usize, 3), try @import("binaural.zig").buildStartupExtensionEntries(a, null, 0xfff, &values, &entries));
    try std.testing.expectEqual(@as(usize, 5), try @import("binaural.zig").buildStartupExtensionEntries(a, null, 0x1fff, &values, &entries));
    try std.testing.expectEqual(@as(u32, @bitCast(@as(f32, 0.5))), values[3]);
    try std.testing.expectEqual(@as(u32, @bitCast(@as(f32, -0.4))), values[4]);
    var small_values: [4]u32 = undefined;
    var small_entries: [4]@import("binaural.zig").TlvEntry = undefined;
    try std.testing.expectError(error.BufferTooSmall, @import("binaural.zig").buildStartupExtensionEntries(a, null, 0x1fff, &small_values, &small_entries));
    a.lowLatencyMode = .standard;
    try std.testing.expectEqual(@as(u32, 1), @intFromEnum(a.lowLatencyMode));
}

test "Unified slot profile and primary policy require the expected source and format" {
    var value = valid();
    value.unifiedSlotProfile = .dtsxHtCompact;
    try std.testing.expectError(error.UnifiedInputRequired, value.validate());
    value.sourcePolicy = "unified";
    try value.validate();
    try std.testing.expectError(error.CompactSlotsRequireActiveDtsxHt, value.validateSpatialFormat(null));
    try std.testing.expectError(error.CompactSlotsRequireActiveDtsxHt, value.validateSpatialFormat("WindowsSonic"));
    try value.validateSpatialFormat("DTSXForHomeTheater");
    value.unifiedSlotProfile = .standard;
    value.unifiedPrimaryPolicy = .objectCount;
    try value.validateSpatialFormat(null);
    try value.validate();
    value.sourcePolicy = "fixed";
    try std.testing.expectError(error.UnifiedInputRequired, value.validate());
}

test "virtual bass requires notebook rendering and bounded independent settings" {
    var value = valid();
    value.outputLayout = "2.0";
    value.notebookVirtualBass = .{ .enabled = true };
    try std.testing.expectError(error.UnsupportedOutputLayout, value.validate());
    value.outputLayout = "7.1.4";
    try std.testing.expectError(error.LsacAdapterRequired, value.validate());
    value = wasapi();
    value.notebookFilterFile = "C:/fixture/filters.nbf";
    value.lsac = null;
    value.notebookVirtualBass = .{ .enabled = true };
    try value.validate();
    value.notebookVirtualBass.?.amount = 0.6;
    try std.testing.expectError(error.InvalidVirtualBass, value.validate());
    value.notebookVirtualBass.?.amount = 0.18;
    value.notebookVirtualBass.?.highpassHz = 50;
    try std.testing.expectError(error.InvalidVirtualBass, value.validate());
    value.notebookVirtualBass.?.highpassHz = 130;
    value.notebookVirtualBass.?.enabled = false;
    try value.validate();
    value.notebookVirtualBass.?.highpassHz = 0;
    value.notebookVirtualBass.?.enabled = true;
    try value.validate();
}

test "LIRA and ROAR share the notebook DSP and explicit WASAPI output" {
    var value = Config{ .bridgeDll = "C:\\fixture\\bridge.dll", .outputBackend = "wasapi", .outputLayout = "2.0", .wasapi = .{ .dllPath = "C:\\fixture\\wasapi.dll", .endpointId = "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}" }, .renderer = "lira", .rendererDll = "C:\\fixture\\lira.dll", .notebookFilterFile = "C:\\fixture\\same-filters.nbf", .notebookVirtualBass = .{ .enabled = true, .amount = 0.26, .highpassHz = 0 }, .master = 3.2 };
    try value.validate();
    const before = value.processingConfig();
    value.renderer = "roar";
    value.mode = "olr";
    try value.validate();
    try std.testing.expectEqual(before.master, value.processingConfig().master);
    try std.testing.expectEqual(@as(f64, 0), value.notebookVirtualBass.?.highpassHz);
}

test "FSA JSON selects explicit shared WASAPI endpoint without ASIO driver" {
    var value = wasapi();
    try value.validate();
    try std.testing.expectEqual(@as(usize, 2), value.channelCount());
    try std.testing.expectEqualStrings("2.0", value.deviceLayout());
    try std.testing.expectEqual(@as(u32, 714), (try value.preset()).code);
    value.lsac.?.gain = 0.5;
    value.lsac.?.limiter = .{ .enabled = true, .ceiling = 0.8 };
    try value.validate();
    try std.testing.expectEqual(@as(f64, 0.5), value.processingConfig().master);
    try std.testing.expect(value.processingConfig().limiter);
    try std.testing.expectEqual(@as(f64, 0.8), value.processingConfig().ceiling);
    value.wasapi.?.mode = "exclusive";
    value.wasapi.?.periodFrames = 128;
    try value.validate();
    value.wasapi.?.periodFrames = 143;
    try value.validate();
    value.wasapi.?.periodFrames = 480;
    try value.validate();
    value.wasapi.?.periodFrames = 1920;
    try value.validate();
    value.wasapi.?.periodFrames = 1921;
    try std.testing.expectError(error.InvalidWasapiPeriod, value.validate());
    value.wasapi.?.periodFrames = 480;
    value.wasapi.?.mode = "invalid";
    try std.testing.expectError(error.InvalidWasapiMode, value.validate());
    value.wasapi.?.mode = "shared";
    value.wasapi.?.periodFrames = 127;
    try std.testing.expectError(error.InvalidWasapiPeriod, value.validate());
    value.wasapi.?.periodFrames = 480;
    value.wasapi.?.endpointId = "default";
    try std.testing.expectError(error.InvalidWasapiEndpoint, value.validate());
    value.wasapi.?.endpointId = "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}";
    value.lsac.?.enabled = false;
    try std.testing.expectError(error.WasapiRequiresLsac48000, value.validate());
    value.lsac.?.enabled = true;
    value.sourcePolicy = "active";
    try std.testing.expectError(error.WasapiRequiresFixedSource, value.validate());
    value.sourcePolicy = "fixed";
    value.wasapi = null;
    try std.testing.expectError(error.WasapiConfigRequired, value.validate());
}

test "FSA playback profile selects native AoIP without ASIO paths" {
    var value = Config{ .bridgeDll = "C:\\fixture\\bridge.dll", .outputBackend = "aoip", .aoip = .{ .interfaceIp = "192.168.50.1", .masterIp = "192.168.50.2", .mac = "f0d7afd04b1d" } };
    try value.validate();
    try std.testing.expect(value.asioDll.len == 0 and value.driver.len == 0);
    value.sourcePolicy = "active";
    try value.validate();
    value.sourcePolicy = "unknown";
    try std.testing.expectError(error.InvalidSourcePolicy, value.validate());
    value.sourcePolicy = "fixed";
    value.driver = "asio:test";
    try value.validate();
    value.asioDll = "C:\\fixture\\asio.dll";
    value.outputBackend = "asio";
    try value.validate();
    value.outputBackend = "aoip";
    value.aoip = null;
    try std.testing.expectError(error.AoipConfigRequired, value.validate());
}

test "diagnostic archives default off and are independent of playback DSP" {
    var value = valid();
    try value.validate();
    const baseline = value.processingConfig();
    try std.testing.expect(baseline.limiter and baseline.ceiling == 0.99 and !baseline.neutral());
    try std.testing.expect(!value.recording.pcm and !value.recording.telemetrySnapshots);
    value.recording.pcm = true;
    try value.validate();
    try std.testing.expect(!value.recording.telemetrySnapshots and std.meta.eql(value.processingConfig(), baseline));
    value.recording.pcm = false;
    value.recording.telemetrySnapshots = true;
    try value.validate();
    try std.testing.expect(!value.recording.pcm and std.meta.eql(value.processingConfig(), baseline));
}

test "seven layouts share channel counts, routing and DSP dimensions across backends" {
    for (@import("layout_presets.zig").presets) |preset| {
        var value = valid();
        value.outputLayout = preset.id;
        for ([_][]const u8{ "roar", "lira" }) |backend| {
            value.renderer = backend;
            value.rendererDll = "C:\\fixture\\lira.dll";
            try value.validate();
            try std.testing.expectEqual(preset.labels.len, value.channelCount());
            try std.testing.expectEqual(preset.labels.len, (try value.sources()).len);
            try std.testing.expectEqual(preset.labels.len, (try value.physical()).len);
            try std.testing.expectEqual(preset.labels.len, value.processingConfig().channels);
            const labels = try value.labels();
            for (preset.labels, 0..) |label, i| try std.testing.expectEqualStrings(label, labels[i]);
        }
    }
}
test "calibration cardinality, DVS wiring and reserved 6DoF slot fail before startup" {
    var value = valid();
    value.outputLayout = "9.1.6";
    value.outputProcessing = .{ .trim = &([_]f64{1} ** 12) };
    try std.testing.expectError(error.InvalidCalibrationChannelCount, value.validate());
    value.outputProcessing = null;
    value.channelOrder = "dvs-speakers";
    try std.testing.expectError(error.DvsOrderRequires714, value.validate());
    value.channelOrder = "olr";
    value.roarCustomLayout = .{ .measurementFile = "C:\\future\\measurement.json" };
    try value.validate();
    value.outputLayout = "roar-custom-6dof";
    try std.testing.expectError(error.ReservedCustomLayoutNotReady, value.validate());
    value.outputLayout = "9.1.6";
    value.renderer = "lira";
    value.rendererDll = "C:\\fixture\\lira.dll";
    try std.testing.expectError(error.RoarOptionsWithLiraBackend, value.validate());
}
test "desktop config separates ROAR backend from its OLR mode and LIRA" {
    var value = valid();
    try value.validate();
    value.renderer = "lira";
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, value.validate());
    value.rendererDll = "C:\\fixture\\lira.dll";
    try value.validate();
    value.channelOrder = "dvs-speakers";
    value.sourceStream = 3;
    value.sampleRate = 96000;
    value.bufferFrames = 128;
    value.master = 0.25;
    try value.validate();
}
test "legacy OLR selector resolves only to ROAR OLR, not a third backend" {
    const selection = @import("desktop_playback.zig").select;
    const current = try selection("roar", "olr");
    const legacy = try selection("olr", null);
    try std.testing.expectEqualStrings("roar", current.backend);
    try std.testing.expectEqualStrings(current.backend, legacy.backend);
    try std.testing.expectEqualStrings(current.mode.?, legacy.mode.?);
    const lira = try selection("lira", null);
    try std.testing.expectEqualStrings("lira", lira.backend);
    try std.testing.expect(lira.mode == null);
    try std.testing.expectError(error.InvalidRendererMode, selection("lira", "olr"));
    try std.testing.expectError(error.InvalidRendererMode, selection("roar", "obr"));
    try std.testing.expectError(error.InvalidRendererMode, selection("olr", "obr"));
    var old = valid();
    old.renderer = "olr";
    try old.validate();
}
test "invalid playback cannot reach endpoint activation" {
    var value = valid();
    value.renderer = "other";
    try std.testing.expectError(error.InvalidDesktopPlayback, value.validate());
    value = valid();
    value.bridgeDll = "relative.dll";
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, value.validate());
    value = valid();
    value.master = std.math.nan(f64);
    try std.testing.expectError(error.InvalidDesktopPlayback, value.validate());
    value = valid();
    value.sourceStream = 4;
    try std.testing.expectError(error.InvalidDesktopPlayback, value.validate());
    value = valid();
    value.bufferFrames = 65537;
    try std.testing.expectError(error.InvalidDesktopPlayback, value.validate());
    value = valid();
    value.sampleRate = 0;
    try std.testing.expectError(error.InvalidDesktopPlayback, value.validate());
    value = valid();
    value.channelOrder = "guess";
    try std.testing.expectError(error.InvalidDesktopPlayback, value.validate());
}

test "legacy JSON defaults and partial DSP preserve the existing processing contract" {
    const text =
        \\{"bridgeDll":"C:\\fixture\\bridge.dll","asioDll":"C:\\fixture\\asio.dll","driver":"asio:test",
        \\"master":0.5,"outputProcessing":{"trim":[0.5,1,1,1,1,1,1,1,1,1,1,1],"delayFrames":[0,2,0,0,0,0,0,0,0,0,0,0],"limiter":{"enabled":true,"ceiling":0.8,"releaseMs":25,"lookaheadFrames":13}}}
    ;
    var parsed = try std.json.parseFromSlice(Config, std.testing.allocator, text, .{});
    defer parsed.deinit();
    try parsed.value.validate();
    const p = parsed.value.processingConfig();
    try std.testing.expect(p.master == 0.5 and p.trim[0] == 0.5 and p.trim[1] == 1 and p.delay_frames[1] == 2);
    try std.testing.expect(p.channels == 12 and p.sample_rate == 48000 and p.limiter and p.ceiling == 0.8 and p.release_ms == 25 and p.lookahead_frames == 13);
    const old = valid();
    try old.validate();
    const default_dsp = old.processingConfig();
    try std.testing.expect(default_dsp.limiter and default_dsp.ceiling == 0.99 and default_dsp.lookahead_frames == 48 and default_dsp.master == 1);
    try std.testing.expectEqual(@as(u32, 48), default_dsp.timing().lookahead_frames);
    try std.testing.expectEqualStrings("linked-true-peak-4x", default_dsp.limiterDetector());
    for (0..12) |ch| try std.testing.expect(default_dsp.trim[ch] == 1 and default_dsp.delay_frames[ch] == 0);
    var zero_lookahead = valid();
    zero_lookahead.outputProcessing = .{ .limiter = .{ .lookaheadFrames = 0 } };
    try zero_lookahead.validate();
    const zero_dsp = zero_lookahead.processingConfig();
    try std.testing.expect(zero_dsp.limiter and zero_dsp.lookahead_frames == 0 and zero_dsp.timing().lookahead_frames == 0);
    try std.testing.expectEqualStrings("linked-sample-peak", zero_dsp.limiterDetector());
    var opt_out = valid();
    opt_out.outputProcessing = .{ .limiter = .{ .enabled = false } };
    try opt_out.validate();
    const neutral = opt_out.processingConfig();
    try std.testing.expect(!neutral.limiter and neutral.neutral() and neutral.lookahead_frames == 48 and neutral.timing().lookahead_frames == 0 and neutral.master == 1);
    try std.testing.expectEqualStrings("bypassed", neutral.limiterDetector());
}

test "DSP resource limits and malformed arrays reject before session creation" {
    const options = @import("desktop_playback.zig");
    var value = valid();
    var trims = [_]f64{1} ** 12;
    var delays = [_]u32{0} ** 12;
    var dsp = options.OutputProcessing{ .trim = &trims, .delayFrames = &delays };
    trims[11] = -1;
    value.outputProcessing = dsp;
    try std.testing.expectError(error.InvalidOutputConfig, value.validate());
    trims[11] = 1;
    delays[0] = 48001;
    value.outputProcessing = dsp;
    try std.testing.expectError(error.InvalidOutputConfig, value.validate());
    delays[0] = 0;
    dsp.limiter.ceiling = 0;
    value.outputProcessing = dsp;
    try std.testing.expectError(error.InvalidOutputConfig, value.validate());
    dsp.limiter.ceiling = 1;
    dsp.limiter.lookaheadFrames = 4801;
    value.outputProcessing = dsp;
    try std.testing.expectError(error.InvalidOutputConfig, value.validate());
    const malformed =
        \\{"bridgeDll":"C:\\b.dll","asioDll":"C:\\a.dll","driver":"asio:test","outputProcessing":{"trim":[1,1]}}
    ;
    try std.testing.expectError(error.InvalidCalibrationChannelCount, options.parse(std.testing.allocator, malformed));
    const malformed_mute =
        \\{"bridgeDll":"C:\\b.dll","asioDll":"C:\\a.dll","driver":"asio:test","outputProcessing":{"mute":[true,false]}}
    ;
    try std.testing.expectError(error.InvalidCalibrationChannelCount, options.parse(std.testing.allocator, malformed_mute));
    const malformed_invert =
        \\{"bridgeDll":"C:\\b.dll","asioDll":"C:\\a.dll","driver":"asio:test","outputProcessing":{"invert":[true,false]}}
    ;
    try std.testing.expectError(error.InvalidCalibrationChannelCount, options.parse(std.testing.allocator, malformed_invert));
    const valid_flags =
        \\{"bridgeDll":"C:\\b.dll","asioDll":"C:\\a.dll","driver":"asio:test","outputProcessing":{"mute":[false,false,true,false,false,false,false,false,false,false,false,false],"invert":[false,false,false,true,false,false,false,false,false,false,false,false]}}
    ;
    var parsed_flags = try options.parse(std.testing.allocator, valid_flags);
    defer parsed_flags.deinit();
    const flag_dsp = parsed_flags.value.processingConfig();
    try std.testing.expect(flag_dsp.mute[2] and !flag_dsp.mute[0] and flag_dsp.invert[3] and !flag_dsp.invert[2]);
}

test "routing addresses physical outputs separately from standard speaker DSP order" {
    const options = @import("desktop_playback.zig");
    var value = valid();
    value.channelOrder = "dvs-speakers";
    value.routing = options.Routing{ .physicalChannels = &.{ 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0 } };
    try value.validate();
    const sources = try value.sources();
    const physical = try value.physical();
    const labels = try value.labels();
    try std.testing.expect(sources[1] == 2 and physical[1] == 10);
    try std.testing.expectEqualStrings("C", labels[1]);
    value.channelOrder = "custom";
    try std.testing.expectError(error.CustomRoutingRequired, value.validate());
    value.routing.?.sourceChannelIndices = &.{ 0, 0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11 };
    try value.validate(); // Explicit fan-out is allowed.
    value.routing.?.physicalChannels = &.{ 11, 11, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0 };
    try std.testing.expectError(error.DuplicatePhysicalChannel, value.validate());
    value.routing.?.physicalChannels = null;
    value.routing.?.sourceChannelIndices = &.{ 12, 0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11 };
    try std.testing.expectError(error.InvalidSourceChannel, value.validate());
    value.routing = null;
    value.channelOrder = "custom";
    try std.testing.expectError(error.CustomRoutingRequired, value.validate());
}

test "OLR mapping and existing device policy are explicit and backend scoped" {
    const options = @import("desktop_playback.zig");
    var value = valid();
    value.positionMapping = options.PositionMapping{ .mode = "scaled", .reference = 2 };
    try value.validate();
    value.renderer = "lira";
    value.rendererDll = "C:\\fixture\\lira.dll";
    try std.testing.expectError(error.OlrOptionsWithLiraBackend, value.validate());
    value.renderer = "roar";
    value.positionMapping.?.mode = "direction";
    try std.testing.expectError(error.InvalidPositionMapping, value.validate());
    value.positionMapping.?.reference = 1;
    value.clockSync = false;
    value.maxRebuffers = 0;
    value.prebufferFrames = 960;
    try value.validate();
    value.startupTimeoutMs = 0;
    value.rebufferTimeoutMs = 0;
    try value.validate();
    value.startupTimeoutMs = 5000;
    value.rebufferTimeoutMs = 1000;
    value.maxRebuffers = 3;
    try value.validate();
    value.drainTimeoutMs = 0;
    try std.testing.expectError(error.InvalidDesktopPlayback, value.validate());
    value.drainTimeoutMs = 5000;
    value.startupTimeoutMs = 5000;
    value.prebufferFrames = 48001;
    try std.testing.expectError(error.InvalidDesktopPlayback, value.validate());
}

test "JSON bypass is explicit and retained separately from neutral auto bypass" {
    var parsed = try @import("desktop_playback.zig").parse(std.testing.allocator, "{\"bridgeDll\":\"C:\\\\b.dll\",\"asioDll\":\"C:\\\\a.dll\",\"driver\":\"asio:test\",\"master\":0.25,\"outputProcessing\":{\"bypass\":true}}");
    defer parsed.deinit();
    const config = parsed.value.processingConfig();
    try std.testing.expect(config.bypass and !config.neutral() and config.master == 0.25);
}

test "PCM stereo gain is an active bounded source setting independent of master" {
    const pcm = @import("desktop_playback.zig").PcmCapture;
    const allocator = std.testing.allocator;
    const prefix =
        \\{"driver":"asio:test","sourcePolicy":"unified","master":0.375,"pcmCapture":{"enabled":true,"stereoGainDb":
    ;
    for ([_][]const u8{ "-60.01", "0.1", "1e400", "null", "false", "\"-6\"", "[0]" }) |invalid| {
        const bytes = try std.mem.concat(allocator, u8, &.{ prefix, invalid, "}}" });
        defer allocator.free(bytes);
        try std.testing.expectError(error.InvalidStereoGainDb, live_dp.parseConfined(allocator, bytes, "C:/fixture"));
    }
    for ([_]f64{ std.math.inf(f64), -std.math.inf(f64), std.math.nan(f64) }) |invalid| {
        try std.testing.expectError(error.InvalidStereoGainDb, pcm.linearGain(invalid));
    }
    var cfg = try live_dp.parseConfined(allocator, prefix ++ "-6.020599913279624}}", "C:/fixture");
    defer cfg.deinit();
    try std.testing.expectApproxEqAbs(@as(f32, 0.5), try pcm.linearGain(cfg.value.pcmStereoGainDb().?), 1e-6);
    try std.testing.expectEqual(@as(f64, 0.375), cfg.value.processingConfig().master);
    try std.testing.expectEqual(@as(f32, 1), try pcm.linearGain((pcm{}).stereoGainDb));
    try std.testing.expectEqual(@as(f32, 0.001), try pcm.linearGain(-60));
    var dormant = try live_dp.parseConfined(allocator,
        \\{"driver":"asio:test","pcmCapture":{"stereoGainDb":"draft","enabled":false}}
    , "C:/fixture");
    defer dormant.deinit();
    try std.testing.expect(dormant.value.pcmStereoGainDb() == null);
}

test "PCM standby separates input endpoint from physical sink" {
    var value = valid();
    value.pcmCapture = .{ .enabled = true, .captureDll = "C:/fixture/capture.dll", .ingressDll = "C:/fixture/ingress.dll", .inputEndpointId = "{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}" };
    try value.validate();
    value.pcmCapture.?.routeToOutput = true;
    try std.testing.expectError(error.PcmOutputRequiresWasapi, value.validate());
    value.pcmCapture.?.enabled = false;
    try std.testing.expectError(error.PcmCaptureDisabled, value.validate());
    value.pcmCapture.?.enabled = true;
    value.pcmCapture.?.routeToOutput = false;
    value.pcmCapture.?.inputEndpointId = "bad";
    try std.testing.expectError(error.InvalidPcmInputEndpoint, value.validate());
    value.outputBackend = "wasapi";
    value.lsac = wasapi().lsac;
    value.channelOrder = "olr";
    value.wasapi = .{ .dllPath = "C:/fixture/output.dll", .endpointId = "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}" };
    value.pcmCapture.?.inputEndpointId = value.wasapi.?.endpointId;
    try std.testing.expectError(error.PcmInputEqualsOutput, value.validate());
}

fn wasapi() Config {
    return .{
        .bridgeDll = "C:/fixture/bridge.dll",
        .outputBackend = "wasapi",
        .outputLayout = "7.1.4",
        .lsac = .{ .enabled = true, .filterFile = "C:/fixture/filters.nbf" },
        .wasapi = .{ .dllPath = "C:/fixture/wasapi.dll", .endpointId = "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}" },
    };
}

test "unified WASAPI validates PCM upmix and independent browser binding" {
    var value = wasapi();
    value.sourcePolicy = "unified";
    try value.validate();
    value.mediaFoundation = .{ .enabled = true };
    try value.validate();
    value.wasapiUpmix = .{ .enabled = true, .dllPath = "C:/joint.dll", .cpuFallbackDll = "C:/cpu.dll", .modelPath = "C:/model.onnx", .freeSurroundDll = "C:/fs.dll" };
    try std.testing.expectError(error.UpmixRequiresUnifiedPcm714, value.validate());
    value.pcmCapture = .{ .enabled = true, .captureDll = "C:/capture.dll", .ingressDll = "C:/ingress.dll", .inputEndpointId = "{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}" };
    try value.validate();
    value.browserIdentity = .{ .enabled = true, .nodeExe = "C:/node.exe", .agentScript = "C:/agent.mjs", .backendExe = "C:/browser.exe", .identityFile = "C:/identity.bin", .extensionId = "abcdefghijklmnopabcdefghijklmnop" };
    try value.validate();
    value.wasapiUpmix.?.enabled = false;
    value.pcmCapture.?.enabled = false;
    try std.testing.expectError(error.BrowserIdentityRequiresPcm, value.validate());
}

test "unified spatial and ordinary PCM can feed AoIP and ASIO" {
    var value = valid();
    value.sourcePolicy = "unified";
    value.pcmCapture = .{
        .enabled = true,
        .captureDll = "C:/capture.dll",
        .ingressDll = "C:/ingress.dll",
        .inputEndpointId = "{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}",
    };
    value.aoip = .{ .interfaceIp = "192.168.50.1", .mac = "f0d7afd04b1d" };
    for ([_][]const u8{ "asio", "aoip" }) |backend| {
        value.outputBackend = backend;
        try value.validate();
        value.wasapiUpmix = .{ .enabled = true, .dllPath = "C:/joint.dll", .modelPath = "C:/model.onnx", .freeSurroundDll = "C:/fs.dll" };
        try value.validate();
        value.outputLayout = "5.1.2";
        try std.testing.expectError(error.UpmixRequiresUnifiedPcm714, value.validate());
        value.outputLayout = "7.1.4";
        value.wasapiUpmix = null;
        value.sourceStream = 1;
        try std.testing.expectError(error.UnifiedInputRequiresRoarStreamZero, value.validate());
        value.sourceStream = 0;
        value.pcmCapture.?.routeToOutput = true;
        try std.testing.expectError(error.UnifiedInputConflictsWithDedicatedPcm, value.validate());
        value.pcmCapture.?.routeToOutput = false;
    }
}

test "Unified PCM saves without an endpoint and resolves it before runtime" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    var value = valid();
    value.sourcePolicy = "unified";
    value.pcmCapture = .{ .enabled = true, .captureDll = "C:/capture.dll", .ingressDll = "C:/ingress.dll" };
    try value.validate();
    try std.testing.expectError(error.InvalidPcmInputEndpoint, value.validateRuntime());
    const endpoint = "{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}";
    try value.resolvePcmInput(arena.allocator(), endpoint);
    try std.testing.expectEqualStrings(endpoint, value.pcmCapture.?.inputEndpointId);
    try value.validateRuntime();
    value.sourcePolicy = "fixed";
    value.pcmCapture.?.inputEndpointId = "";
    try std.testing.expectError(error.InvalidPcmInputEndpoint, value.validate());
}

test "Unified PCM follows the current session and validates the resolved sink" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    var value = wasapi();
    value.sourcePolicy = "unified";
    value.pcmCapture = .{ .enabled = true, .captureDll = "C:/capture.dll", .ingressDll = "C:/ingress.dll", .inputEndpointId = value.wasapi.?.endpointId };
    try value.validate();
    try std.testing.expectError(error.PcmInputEqualsOutput, value.validateRuntime());
    const endpoint = "{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}";
    try value.resolvePcmInput(arena.allocator(), endpoint);
    try std.testing.expectEqualStrings(endpoint, value.pcmCapture.?.inputEndpointId);
    try std.testing.expectError(error.PcmInputEqualsOutput, value.resolvePcmInput(arena.allocator(), value.wasapi.?.endpointId));
    try std.testing.expectError(error.InvalidPcmInputEndpoint, value.resolvePcmInput(arena.allocator(), "bad"));
}

test "desktop_playback.parse rejects UNC paths, traversal segments, device prefixes, and ADS" {
    const dp = @import("desktop_playback.zig");
    const bad_paths = [_][]const u8{
        "\\\\\\\\attacker\\\\share\\\\evil.dll",
        "//attacker/share/evil.dll",
        "\\\\\\\\?\\\\C:\\\\NSP\\\\bridge.dll",
        "\\\\\\\\.\\\\C:\\\\NSP\\\\bridge.dll",
        "C:\\\\NSP\\\\..\\\\evil.dll",
        "C:/NSP/build/../../Users/victim/evil.dll",
        "C:\\\\NSP\\\\bridge.dll:evil",
        "relative.dll",
    };
    for (bad_paths) |bad| {
        const json = try std.fmt.allocPrint(
            std.testing.allocator,
            "{{\"bridgeDll\":\"{s}\",\"asioDll\":\"C:\\\\fixture\\\\asio.dll\",\"driver\":\"asio:test\"}}",
            .{bad},
        );
        defer std.testing.allocator.free(json);
        try std.testing.expectError(error.InvalidDesktopPlaybackPath, dp.parse(std.testing.allocator, json));
    }
}

test "parseConfined resolves omitted executable paths from install root and accepts allowlisted legacy paths" {
    const dp = @import("desktop_playback.zig");
    const root = "C:\\Program Files\\Merula";

    // Omitting executable/DLL paths resolves them from the install root.
    const minimal_asio =
        \\{"outputBackend":"asio","driver":"asio:test","master":0.5}
    ;
    var parsed_asio = try dp.parseConfined(std.testing.allocator, minimal_asio, root);
    defer parsed_asio.deinit();
    try std.testing.expectEqualStrings(
        "C:\\Program Files\\Merula\\build\\nsp-product\\runtime\\release\\nsp_croksor.dll",
        parsed_asio.value.bridgeDll,
    );
    try std.testing.expectEqualStrings(
        "C:\\Program Files\\Merula\\build\\backend-relocation-20261022\\asio\\NSP.AsioOutput.dll",
        parsed_asio.value.asioDll,
    );

    // Legacy playback.json with matching allowlisted paths (mixed slashes/case) is accepted.
    const legacy_valid =
        \\{"outputBackend":"wasapi","sourcePolicy":"unified","outputLayout":"7.1.4",
        \\"bridgeDll":"c:/Program Files/Merula/build/nsp-product/runtime/release/nsp_croksor.dll",
        \\"wasapi":{"dllPath":"C:\\Program Files\\Merula\\build\\audio-backends\\wasapi-exclusive-v1\\NSP.WasapiOutput.dll","endpointId":"{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}"},
        \\"lsac":{"enabled":true,"filterFile":"C:/NSP/filters.nbf"},
        \\"pcmCapture":{"enabled":true,"captureDll":"C:/Program Files/Merula/build/pcm-capture-v1/NSP.PcmCapture.dll","ingressDll":"C:/Program Files/Merula/build/pcm-capture-v1/NSP.PcmIngress.dll"},
        \\"wasapiUpmix":{"enabled":true,"dllPath":"C:/Program Files/Merula/build/semantic-joint480-cpu/NSP.Joint480.dll","modelPath":"C:/Program Files/Merula/work/stemgen-vocal/vocals.onnx","freeSurroundDll":"C:/Program Files/Merula/build/freesurround-mature480/NSP.FreeSurround.dll"},
        \\"browserIdentity":{"enabled":true,"nodeExe":"C:/Program Files/Merula/work/node/node.exe","agentScript":"C:/Program Files/Merula/modules/browser-identity/agent.mjs","backendExe":"C:/Program Files/Merula/build/browser-identity-v1/Merula.BrowserIdentity.exe","identityFile":"C:/Users/alice/AppData/Local/Merula/id.bin","extensionId":"abcdefghijklmnopabcdefghijklmnop"}}
    ;
    var parsed_legacy = try dp.parseConfined(std.testing.allocator, legacy_valid, root);
    defer parsed_legacy.deinit();
    try std.testing.expectEqualStrings(
        "C:\\Program Files\\Merula\\build\\audio-backends\\wasapi-exclusive-v1\\NSP.WasapiOutput.dll",
        parsed_legacy.value.wasapi.?.dllPath,
    );
    try std.testing.expectEqualStrings(
        "C:\\Program Files\\Merula\\work\\node\\node.exe",
        parsed_legacy.value.browserIdentity.?.nodeExe,
    );
}

test "parseConfined rejects user-writable, out-of-root, prefix-confusion, and non-allowlisted paths across all module fields" {
    const dp = @import("desktop_playback.zig");
    const guard = @import("module_guard.zig");
    const root = "C:\\Program Files\\Merula";

    const rejected_payloads = [_][]const u8{
        // bridgeDll in user-writable %LOCALAPPDATA%
        \\{"outputBackend":"asio","driver":"asio:test","bridgeDll":"C:\\Users\\alice\\AppData\\Local\\Merula\\evil.dll"}
        ,
        // Prefix-confusion escape (C:\Program Files\Merula-evil\...)
        \\{"outputBackend":"asio","driver":"asio:test","bridgeDll":"C:\\Program Files\\Merula-evil\\build\\nsp-product\\runtime\\release\\nsp_croksor.dll"}
        ,
        // Non-allowlisted DLL even inside install root
        \\{"outputBackend":"asio","driver":"asio:test","bridgeDll":"C:\\Program Files\\Merula\\evil.dll"}
        ,
        // asioDll outside install root
        \\{"outputBackend":"asio","driver":"asio:test","asioDll":"C:\\Temp\\evil_asio.dll"}
        ,
        // rendererDll outside install root
        \\{"outputBackend":"asio","driver":"asio:test","renderer":"lira","rendererDll":"C:\\Users\\alice\\evil_lira.dll"}
        ,
        // wasapi.dllPath outside install root
        \\{"outputBackend":"wasapi","lsac":{"enabled":true,"filterFile":"C:\\NSP\\f.nbf"},"wasapi":{"dllPath":"C:\\Users\\alice\\evil_wasapi.dll","endpointId":"{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}"}}
        ,
        // pcmCapture.captureDll outside install root
        \\{"outputBackend":"asio","driver":"asio:test","sourcePolicy":"unified","pcmCapture":{"enabled":true,"captureDll":"C:\\Users\\alice\\evil_cap.dll"}}
        ,
        // pcmCapture.ingressDll outside install root
        \\{"outputBackend":"asio","driver":"asio:test","sourcePolicy":"unified","pcmCapture":{"enabled":true,"ingressDll":"C:\\Users\\alice\\evil_ing.dll"}}
        ,
        // wasapiUpmix.dllPath outside install root
        \\{"outputBackend":"asio","driver":"asio:test","sourcePolicy":"unified","pcmCapture":{"enabled":true},"wasapiUpmix":{"enabled":true,"dllPath":"C:\\Users\\alice\\evil_joint.dll"}}
        ,
        // wasapiUpmix.freeSurroundDll outside install root
        \\{"outputBackend":"asio","driver":"asio:test","sourcePolicy":"unified","pcmCapture":{"enabled":true},"wasapiUpmix":{"enabled":true,"freeSurroundDll":"C:\\Users\\alice\\evil_fs.dll"}}
        ,
        // wasapiUpmix.cpuFallbackDll outside install root
        \\{"outputBackend":"asio","driver":"asio:test","sourcePolicy":"unified","pcmCapture":{"enabled":true},"wasapiUpmix":{"enabled":true,"cpuFallbackDll":"C:\\Users\\alice\\evil_cpu.dll"}}
        ,
        // browserIdentity.nodeExe pointing to user-writable binary
        \\{"outputBackend":"asio","driver":"asio:test","sourcePolicy":"unified","pcmCapture":{"enabled":true},"browserIdentity":{"enabled":true,"nodeExe":"C:\\Users\\alice\\AppData\\Local\\Temp\\pwn.exe","identityFile":"C:\\Users\\alice\\id.bin","extensionId":"abcdefghijklmnopabcdefghijklmnop"}}
        ,
        // browserIdentity.agentScript pointing to user-writable script
        \\{"outputBackend":"asio","driver":"asio:test","sourcePolicy":"unified","pcmCapture":{"enabled":true},"browserIdentity":{"enabled":true,"agentScript":"C:\\Users\\alice\\pwn.mjs","identityFile":"C:\\Users\\alice\\id.bin","extensionId":"abcdefghijklmnopabcdefghijklmnop"}}
        ,
        // browserIdentity.backendExe pointing to user-writable exe
        \\{"outputBackend":"asio","driver":"asio:test","sourcePolicy":"unified","pcmCapture":{"enabled":true},"browserIdentity":{"enabled":true,"backendExe":"C:\\Users\\alice\\pwn.exe","identityFile":"C:\\Users\\alice\\id.bin","extensionId":"abcdefghijklmnopabcdefghijklmnop"}}
        ,
    };

    for (rejected_payloads) |payload| {
        try std.testing.expectError(error.UntrustedModulePath, dp.parseConfined(std.testing.allocator, payload, root));
    }

    // Shared loader guard also rejects traversal, UNC, and out-of-root paths.
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, guard.verifyModulePathWithRoot(std.testing.allocator, root, "\\\\attacker\\share\\evil.dll"));
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, guard.verifyModulePathWithRoot(std.testing.allocator, root, "C:\\Program Files\\Merula\\..\\evil.dll"));
    try std.testing.expectError(error.UntrustedModulePath, guard.verifyModulePathWithRoot(std.testing.allocator, root, "C:\\Users\\alice\\AppData\\Local\\Merula\\evil.dll"));
}

test "legacy 2-element WASAPI calibration remains compatible without lsac trim or delay" {
    var value = wasapi();
    const stereo_trim = [_]f64{ 0.75, 0.85 };
    const stereo_delay = [_]u32{ 4, 9 };
    value.outputProcessing = .{ .trim = &stereo_trim, .delayFrames = &stereo_delay };
    try value.validate();
    const dsp = value.processingConfig();
    try std.testing.expectEqual(@as(u32, 2), dsp.channels);
    try std.testing.expectEqual(@as(f64, 0.75), dsp.trim[0]);
    try std.testing.expectEqual(@as(f64, 0.85), dsp.trim[1]);
    try std.testing.expectEqual(@as(u32, 4), dsp.delay_frames[0]);
    try std.testing.expectEqual(@as(u32, 9), dsp.delay_frames[1]);
}

test "WASAPI isolates stereo LSAC calibration and preserves inactive 12-channel ASIO settings" {
    var value = wasapi();
    const asio_trim = [_]f64{ 0.91, 0.92, 0.93, 0.94, 0.95, 0.96, 0.97, 0.98, 0.99, 1.01, 1.02, 1.03 };
    const asio_delay = [_]u32{ 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12 };
    const reversed = [_]u32{ 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0 };
    value.asioDll = "C:/fixture/asio.dll";
    value.driver = "asio:test";
    value.channelOrder = "dvs-speakers";
    value.outputProcessing = .{ .trim = &asio_trim, .delayFrames = &asio_delay };
    value.routing = .{ .physicalChannels = &reversed };
    try value.validate();
    const neutral = value.processingConfig();
    try std.testing.expectEqual(@as(u32, 2), neutral.channels);
    try std.testing.expectEqual(@as(f64, 1), neutral.trim[0]);
    try std.testing.expectEqual(@as(f64, 1), neutral.trim[1]);
    try std.testing.expectEqual(@as(u32, 0), neutral.delay_frames[0]);
    try std.testing.expectEqual(@as(u32, 0), neutral.delay_frames[1]);
    const sources = try value.sources();
    const physical = try value.physical();
    const labels = try value.labels();
    try std.testing.expectEqualSlices(u32, &.{ 0, 1 }, sources);
    try std.testing.expectEqualSlices(u32, &.{ 0, 1 }, physical);
    try std.testing.expectEqualStrings("L", labels[0]);
    try std.testing.expectEqualStrings("R", labels[1]);

    const lsac_trim = [_]f64{ 0.6, 0.8 };
    const lsac_delay = [_]u32{ 3, 7 };
    value.lsac.?.trim = &lsac_trim;
    value.lsac.?.delayFrames = &lsac_delay;
    try value.validate();
    const stereo = value.processingConfig();
    try std.testing.expectEqual(@as(f64, 0.6), stereo.trim[0]);
    try std.testing.expectEqual(@as(f64, 0.8), stereo.trim[1]);
    try std.testing.expectEqual(@as(u32, 3), stereo.delay_frames[0]);
    try std.testing.expectEqual(@as(u32, 7), stereo.delay_frames[1]);

    value.lsac.?.trim = &.{0.5};
    try std.testing.expectError(error.InvalidCalibrationChannelCount, value.validate());
    value.lsac.?.trim = &lsac_trim;
    value.lsac.?.delayFrames = &.{ 1, 2, 3 };
    try std.testing.expectError(error.InvalidCalibrationChannelCount, value.validate());
    value.lsac.?.delayFrames = &lsac_delay;

    value.outputBackend = "asio";
    value.lsac.?.enabled = false;
    try value.validate();
    const restored = value.processingConfig();
    try std.testing.expectEqual(@as(u32, 12), restored.channels);
    for (0..12) |ch| {
        try std.testing.expectEqual(asio_trim[ch], restored.trim[ch]);
        try std.testing.expectEqual(asio_delay[ch], restored.delay_frames[ch]);
    }
    try std.testing.expectEqualSlices(u32, &reversed, try value.physical());
}

test "WASAPI preserves non-7.1.4 layout metadata across 5.1.2 and 9.1.6 roundtrips" {
    const trims_512 = [_]f64{ 0.91, 0.92, 0.93, 0.94, 0.95, 0.96, 0.97, 0.68 };
    const delays_512 = [_]u32{ 1, 2, 3, 4, 5, 6, 7, 8 };
    const routing_512 = [_]u32{ 7, 6, 5, 4, 3, 2, 1, 0 };
    const trims_916 = [_]f64{ 0.9, 0.91, 0.92, 0.93, 0.94, 0.95, 0.96, 0.97, 0.98, 0.99, 1.0, 1.01, 1.02, 1.03, 0.68, 1.05 };
    const delays_916 = [_]u32{ 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16 };
    const routing_916 = [_]u32{ 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0 };
    const lsac_trim = [_]f64{ 0.77, 1.0 };
    const lsac_delay = [_]u32{ 0, 6 };

    const Case = struct {
        layout_id: []const u8,
        trims: []const f64,
        delays: []const u32,
        routing: []const u32,
    };
    for ([_]Case{
        .{ .layout_id = "5.1.2", .trims = &trims_512, .delays = &delays_512, .routing = &routing_512 },
        .{ .layout_id = "9.1.6", .trims = &trims_916, .delays = &delays_916, .routing = &routing_916 },
    }) |item| {
        var value = wasapi();
        value.asioDll = "C:/fixture/asio.dll";
        value.driver = "asio:test";
        value.preservedOutputLayout = item.layout_id;
        value.outputProcessing = .{ .trim = item.trims, .delayFrames = item.delays };
        value.routing = .{ .physicalChannels = item.routing };
        value.lsac.?.trim = &lsac_trim;
        value.lsac.?.delayFrames = &lsac_delay;
        try value.validate();
        try std.testing.expectEqual(@as(u32, 714), (try value.preset()).code);
        try std.testing.expectEqual(@as(usize, 2), value.channelCount());
        const stereo = value.processingConfig();
        try std.testing.expectEqual(@as(f64, 0.77), stereo.trim[0]);
        try std.testing.expectEqual(@as(u32, 6), stereo.delay_frames[1]);

        value.outputBackend = "asio";
        value.outputLayout = value.preservedOutputLayout.?;
        value.preservedOutputLayout = null;
        value.lsac.?.enabled = false;
        try value.validate();
        try std.testing.expectEqual(item.trims.len, value.channelCount());
        const restored = value.processingConfig();
        try std.testing.expectEqual(@as(u32, @intCast(item.trims.len)), restored.channels);
        for (item.trims, 0..) |trim, ch| {
            try std.testing.expectEqual(trim, restored.trim[ch]);
            try std.testing.expectEqual(item.delays[ch], restored.delay_frames[ch]);
        }
        try std.testing.expectEqualSlices(u32, item.routing, try value.physical());
    }

    var invalid = wasapi();
    for ([_][]const u8{ "2.0", "roar-custom-6dof", "unknown" }) |bad_layout| {
        invalid.preservedOutputLayout = bad_layout;
        try std.testing.expectError(error.UnsupportedOutputLayout, invalid.validate());
    }
}

test "multichannel FIR convolution validates paths and gain while staying isolated from WASAPI LSAC" {
    const playback = @import("desktop_playback.zig");
    const valid_json =
        \\{
        \\  "outputBackend": "asio",
        \\  "outputLayout": "7.1.4",
        \\  "bridgeDll": "C:/nsp/nsp_croksor.dll",
        \\  "asioDll": "C:/nsp/asio.dll",
        \\  "driver": "asio:test",
        \\  "outputProcessing": {
        \\    "convolution": {
        \\      "enabled": true,
        \\      "gainDb": -3.5,
        \\      "globalFile": "C:/room/714_ir_48k.wav",
        \\      "channelFiles": {
        \\        "L": "C:/room/left.wav",
        \\        "LFE": "C:/room/sub.wav"
        \\      }
        \\    }
        \\  }
        \\}
    ;
    var parsed = try playback.parse(std.testing.allocator, valid_json);
    defer parsed.deinit();
    const conv = parsed.value.outputProcessing.?.convolution.?;
    try std.testing.expect(conv.enabled);
    try std.testing.expectEqual(@as(f64, -3.5), conv.gainDb);
    try std.testing.expectEqualStrings("C:/room/714_ir_48k.wav", conv.globalFile.?);
    try std.testing.expectEqualStrings("C:/room/left.wav", conv.channelFiles.?.get("L").?);
    try std.testing.expectEqualStrings("C:/room/sub.wav", conv.channelFiles.?.get("LFE").?);
    try std.testing.expect(parsed.value.processingConfig().conv_enabled);

    // Reject relative path in globalFile
    const rel_json =
        \\{
        \\  "outputBackend": "asio",
        \\  "outputLayout": "7.1.4",
        \\  "bridgeDll": "C:/nsp/nsp_croksor.dll",
        \\  "asioDll": "C:/nsp/asio.dll",
        \\  "driver": "asio:test",
        \\  "outputProcessing": {
        \\    "convolution": {
        \\      "enabled": true,
        \\      "globalFile": "relative/ir.wav"
        \\    }
        \\  }
        \\}
    ;
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, playback.parse(std.testing.allocator, rel_json));

    // Reject out-of-range gainDb
    const bad_gain_json =
        \\{
        \\  "outputBackend": "asio",
        \\  "outputLayout": "7.1.4",
        \\  "bridgeDll": "C:/nsp/nsp_croksor.dll",
        \\  "asioDll": "C:/nsp/asio.dll",
        \\  "driver": "asio:test",
        \\  "outputProcessing": {
        \\    "convolution": {
        \\      "enabled": true,
        \\      "gainDb": 30.0,
        \\      "globalFile": "C:/room/ir.wav"
        \\    }
        \\  }
        \\}
    ;
    try std.testing.expectError(error.InvalidOutputConfig, playback.parse(std.testing.allocator, bad_gain_json));

    // WASAPI LSAC isolates stereo processing from inactive multichannel convolution settings
    var wasapi_cfg = wasapi();
    wasapi_cfg.outputProcessing = .{
        .convolution = .{
            .enabled = true,
            .globalFile = "C:/room/714_ir_48k.wav",
        },
    };
    try wasapi_cfg.validate();
    try std.testing.expect(!wasapi_cfg.processingConfig().conv_enabled);
}

const live_dp = @import("desktop_playback.zig");
const LiveHeadphones = @import("binaural.zig").Native;

fn applyTestLiveOutputReload(
    pipelines: anytype,
    request_val: std.json.Value,
    labels: []const []const u8,
    expected_channels: u32,
    convolution_supported: bool,
    startup: ?@import("binaural.zig").Settings,
) !@import("output_processing.zig").Config {
    var ignored_snapshot: ?*anyopaque = null;
    const config = try live_dp.applyLiveOutputReloadWithPcmAndHptf(
        pipelines,
        request_val,
        labels,
        expected_channels,
        convolution_supported,
        startup,
        null,
        null,
        .{},
        &ignored_snapshot,
    );
    if (ignored_snapshot) |snapshot| {
        const Pipeline = @typeInfo(@TypeOf(pipelines[0].?)).Pointer.child;
        if (@hasDecl(Pipeline, "hptfSnapshotDestroy")) {
            for (pipelines) |maybe_pipeline| {
                if (maybe_pipeline) |pipeline| {
                    pipeline.hptfSnapshotDestroy(snapshot);
                    break;
                }
            }
        }
    }
    return config;
}

const FakeLivePipeline = struct {
    pub const ConvolutionSnapshot = struct {
        enabled: bool,
        global_file: ?[]const u8,
        deinited: bool = false,

        pub fn deinit(self: *ConvolutionSnapshot) void {
            self.deinited = true;
        }
    };

    pub const PreparedLiveReload = struct {
        pipeline: *FakeLivePipeline,
        cfg: @import("output_processing.zig").Config,
        headphones: ?LiveHeadphones,
        decay_trim_s: ?f32 = null,
        has_conv: bool,
        conv_enabled: bool,
        global_file: ?[]const u8,
        consumed: bool = false,

        pub fn commit(self: *PreparedLiveReload) !void {
            if (self.consumed) return error.OutputDspUpdate;
            self.consumed = true;
            if (self.has_conv) {
                self.pipeline.conv_updates += 1;
                self.pipeline.conv_enabled = self.conv_enabled;
                self.pipeline.last_global_file = self.global_file;
            }
            self.pipeline.dsp_updates += 1;
            self.pipeline.last_master = self.cfg.master;
            self.pipeline.last_bypass = self.cfg.bypass;
            self.pipeline.last_eq = self.cfg.eq_enabled;
            if (self.headphones) |params| {
                self.pipeline.binaural_updates += 1;
                self.pipeline.last_mode = params.mode;
                self.pipeline.last_decoder = params.decoder;
                self.pipeline.last_near_field_dvf = params.near_field_dvf;
                if (params.sofa) |sofa| {
                    const brir = params.brir orelse unreachable;
                    self.pipeline.profile_changes += 1;
                    self.pipeline.committed_trim = self.decay_trim_s;
                    self.pipeline.committed_sofa = std.hash.Wyhash.hash(0, std.mem.span(sofa));
                    self.pipeline.committed_brir = std.hash.Wyhash.hash(0, std.mem.span(brir));
                } else std.debug.assert(params.brir == null);
            }
            const native_cfg = @import("output_processing.zig").NativeConfig.from(self.cfg);
            self.pipeline.last_mute_mask = native_cfg.mute_mask;
            self.pipeline.last_invert_mask = native_cfg.invert_mask;
        }

        pub fn discard(self: *PreparedLiveReload) void {
            if (!self.consumed) {
                self.consumed = true;
                self.pipeline.discards += 1;
            }
        }
    };

    dsp_updates: usize = 0,
    conv_validations: usize = 0,
    conv_updates: usize = 0,
    prepares: usize = 0,
    discards: usize = 0,
    last_master: f64 = 1.0,
    last_bypass: bool = false,
    last_eq: bool = false,
    binaural_updates: usize = 0,
    profile_changes: usize = 0,
    committed_sofa: u64 = 0,
    committed_brir: u64 = 0,
    committed_trim: ?f32 = null,
    last_mode: u32 = 1,
    last_decoder: u32 = 1,
    last_near_field_dvf: u32 = 1,
    last_mute_mask: u32 = 0,
    last_invert_mask: u32 = 0,
    conv_enabled: bool = true,
    last_global_file: ?[]const u8 = "C:/room/initial.wav",
    missing_file: ?[]const u8 = null,
    fail_prepare_err: ?anyerror = null,

    pub fn loadConvolutionSnapshot(
        self: *FakeLivePipeline,
        conv: live_dp.ConvolutionConfig,
        labels: []const []const u8,
    ) !ConvolutionSnapshot {
        _ = labels;
        self.conv_validations += 1;
        if (conv.enabled) {
            if (conv.globalFile) |path| {
                if (self.missing_file) |missing| {
                    if (std.mem.eql(u8, path, missing)) {
                        return error.ConvolutionFileReadFailed;
                    }
                }
            }
        }
        return .{
            .enabled = conv.enabled,
            .global_file = conv.globalFile,
        };
    }

    pub fn prepareLiveReload(
        self: *FakeLivePipeline,
        cfg: @import("output_processing.zig").Config,
        conv_snapshot: ?*const ConvolutionSnapshot,
        headphones: ?LiveHeadphones,
    ) !PreparedLiveReload {
        self.prepares += 1;
        if (self.fail_prepare_err) |err| return err;
        return .{
            .pipeline = self,
            .cfg = cfg,
            .headphones = headphones,
            .has_conv = conv_snapshot != null,
            .conv_enabled = if (conv_snapshot) |snap| snap.enabled else self.conv_enabled,
            .global_file = if (conv_snapshot) |snap| snap.global_file else self.last_global_file,
        };
    }

    pub fn prepareLiveReloadWithDecay(
        self: *FakeLivePipeline,
        cfg: @import("output_processing.zig").Config,
        conv_snapshot: ?*const ConvolutionSnapshot,
        headphones: ?LiveHeadphones,
        trim: ?f32,
    ) !PreparedLiveReload {
        var pending = try self.prepareLiveReload(cfg, conv_snapshot, headphones);
        pending.decay_trim_s = trim;
        return pending;
    }
};

test "mixed headphone reload preflights settings, pipeline holes, profile and native preparation before any publish" {
    const labels = [_][]const u8{ "L", "R" };
    const request =
        \\{"binaural":{"mode":"crossfeed"},"processing":{
        \\  "channels":2,"sampleRate":48000,"bypass":true,"master":0.5,"limiter":false,
        \\  "ceiling":0.99,"releaseMs":50,"lookaheadFrames":0,"trim":[1,1],"delayFrames":[0,0],
        \\  "eq":{"enabled":true,"preampDb":-3},
        \\  "convolution":{"enabled":true,"globalFile":"C:/room/new.wav"}}}
    ;
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, request, .{});
    defer parsed.deinit();
    var p0 = FakeLivePipeline{};
    var p1 = FakeLivePipeline{ .fail_prepare_err = error.InvalidBinauralConfig };
    const pipelines = [_]?*FakeLivePipeline{ &p0, &p1 };
    const sparse = [_]?*FakeLivePipeline{ &p0, null };
    const absent = [_]?*FakeLivePipeline{null};
    try std.testing.expectError(error.NoDspPipelineAvailable, applyTestLiveOutputReload(&sparse, parsed.value, &labels, 2, true, .{}));
    try std.testing.expectError(error.NoDspPipelineAvailable, applyTestLiveOutputReload(&absent, parsed.value, &labels, 2, true, .{}));
    try std.testing.expectError(error.RestartRequiredForStructuralChange, applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, null));
    try std.testing.expectError(error.RestartRequiredForStructuralChange, applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, .{ .headTracking = .{ .enabled = true, .source = .opentrack } }));
    const settings = parsed.value.object.getPtr("binaural").?;
    const saved_settings = settings.*;
    settings.* = .{ .bool = true };
    try std.testing.expectError(error.InvalidBinauralConfig, applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, .{}));
    settings.* = saved_settings;
    const mode = settings.object.getPtr("mode").?;
    mode.* = .{ .string = "brir" };
    try std.testing.expectError(error.BinauralBrirRequired, applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, .{}));
    mode.* = .{ .string = "crossfeed" };
    try std.testing.expectEqual(@as(usize, 0), p0.conv_validations);

    try std.testing.expectError(error.InvalidBinauralConfig, applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, .{}));
    try std.testing.expectEqual(@as(usize, 1), p0.discards);
    try std.testing.expectEqual(@as(usize, 1), p0.conv_validations);
    for (pipelines) |pipe| {
        const p = pipe.?;
        try std.testing.expect(p.dsp_updates == 0 and p.conv_updates == 0 and p.binaural_updates == 0);
        try std.testing.expect(!p.last_bypass and !p.last_eq and p.last_master == 1 and p.last_mode == 1);
        try std.testing.expectEqualStrings("C:/room/initial.wav", p.last_global_file.?);
    }
    p1.fail_prepare_err = null;
    const applied = try applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, .{});
    try std.testing.expect(applied.bypass and applied.eq_enabled and applied.master == 0.5);
    for (pipelines) |pipe| {
        const p = pipe.?;
        try std.testing.expect(p.dsp_updates == 1 and p.conv_updates == 1 and p.binaural_updates == 1);
        try std.testing.expect(p.last_bypass and p.last_eq and p.last_master == 0.5 and p.last_mode == 0);
        try std.testing.expectEqualStrings("C:/room/new.wav", p.last_global_file.?);
    }
}

test "file reload carries both owned profile paths, rolls back failed preparation and can return to the launch pair" {
    const hp = @import("binaural.zig");
    const labels = [_][]const u8{ "L", "R" };
    const request =
        \\{"binaural":{"mode":"brir","sofaFile":"D:/新的耳模.sofa","brirFile":"D:/room.sofa"},"processing":{
        \\  "channels":2,"sampleRate":48000,"bypass":false,"master":0.5,"limiter":true,
        \\  "ceiling":0.89,"releaseMs":50,"lookaheadFrames":48,"trim":[1,1],"delayFrames":[0,0]}}
    ;
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, request, .{});
    defer parsed.deinit();
    const initial = hp.Settings{ .sofaFile = "D:/first.sofa", .brirFile = "D:/first.wav" };
    const second = hp.Settings{ .sofaFile = "D:/新的耳模.sofa", .brirFile = "D:/room.sofa" };
    var first_pipe = FakeLivePipeline{};
    var last_pipe = FakeLivePipeline{ .fail_prepare_err = error.BinauralReloadUnavailable };
    const pipes = [_]?*FakeLivePipeline{ &first_pipe, &last_pipe };
    const apply = struct {
        fn run(p: [2]?*FakeLivePipeline, doc: std.json.Value, active: hp.Settings) !void {
            _ = try applyTestLiveOutputReload(&p, doc, &labels, 2, true, active);
        }
    }.run;
    try std.testing.expectError(error.BinauralReloadUnavailable, apply(pipes, parsed.value, initial));
    try std.testing.expect(first_pipe.discards == 1 and first_pipe.profile_changes == 0 and first_pipe.dsp_updates == 0);
    last_pipe.fail_prepare_err = null;
    try apply(pipes, parsed.value, initial);
    for (pipes) |p| {
        try std.testing.expect(p.?.profile_changes == 1);
        try std.testing.expectEqual(std.hash.Wyhash.hash(0, second.sofaFile.?), p.?.committed_sofa);
        try std.testing.expectEqual(std.hash.Wyhash.hash(0, second.brirFile.?), p.?.committed_brir);
    }
    // Scalar-only updates do not reopen already loaded files.
    try apply(pipes, parsed.value, second);
    try std.testing.expect(first_pipe.profile_changes == 1 and first_pipe.dsp_updates == 2);
    const profile = parsed.value.object.getPtr("binaural").?;
    profile.object.getPtr("brirFile").?.* = .{ .string = initial.brirFile.? };
    profile.object.getPtr("sofaFile").?.* = .{ .string = initial.sofaFile.? };
    try apply(pipes, parsed.value, second);
    try std.testing.expect(first_pipe.profile_changes == 2);
    try std.testing.expectEqual(std.hash.Wyhash.hash(0, initial.sofaFile.?), first_pipe.committed_sofa);
    try std.testing.expectEqual(std.hash.Wyhash.hash(0, initial.brirFile.?), first_pipe.committed_brir);
    profile.object.getPtr("mode").?.* = .{ .string = "hybrid" };
    profile.object.getPtr("sofaFile").?.* = .null;
    profile.object.getPtr("brirFile").?.* = .null;
    try apply(pipes, parsed.value, initial);
    try std.testing.expect(first_pipe.profile_changes == 3);
    try std.testing.expectEqual(std.hash.Wyhash.hash(0, ""), first_pipe.committed_sofa);
    try std.testing.expectEqual(std.hash.Wyhash.hash(0, ""), first_pipe.committed_brir);
}

test "measured decay edits prepare a full profile set and roll back if a pipeline rejects it" {
    const hp = @import("binaural.zig");
    const labels = [_][]const u8{ "L", "R" };
    const request =
        \\{"binaural":{"decayTrimS":0.25},"processing":{
        \\  "channels":2,"sampleRate":48000,"bypass":false,"master":0.5,"limiter":true,
        \\  "ceiling":0.89,"releaseMs":50,"lookaheadFrames":48,"trim":[1,1],"delayFrames":[0,0]}}
    ;
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, request, .{});
    defer parsed.deinit();
    var current = hp.Settings{ .brirFile = "D:/room.sofa" };
    var first = FakeLivePipeline{};
    var second = FakeLivePipeline{ .fail_prepare_err = error.BinauralReloadUnavailable };
    const pipes = [_]?*FakeLivePipeline{ &first, &second };
    const trim = parsed.value.object.getPtr("binaural").?.object.getPtr("decayTrimS").?;
    try std.testing.expect(live_dp.liveBinauralNeedsPreparation(parsed.value, current));
    try std.testing.expectError(error.BinauralReloadUnavailable, applyTestLiveOutputReload(&pipes, parsed.value, &labels, 2, false, current));
    try std.testing.expect(first.discards == 1 and first.profile_changes == 0 and first.committed_trim == null);
    second.fail_prepare_err = null;
    _ = try applyTestLiveOutputReload(&pipes, parsed.value, &labels, 2, false, current);
    try std.testing.expect(first.committed_trim == 0.25 and second.committed_trim == 0.25);
    try std.testing.expectEqual(std.hash.Wyhash.hash(0, current.brirFile.?), first.committed_brir);
    current.decayTrimS = 0.25;
    try std.testing.expect(!live_dp.liveBinauralNeedsPreparation(parsed.value, current));
    _ = try applyTestLiveOutputReload(&pipes, parsed.value, &labels, 2, false, current);
    try std.testing.expect(first.profile_changes == 1 and first.committed_trim == 0.25);
    trim.* = .{ .integer = 0 };
    try std.testing.expect(live_dp.liveBinauralNeedsPreparation(parsed.value, current));
    _ = try applyTestLiveOutputReload(&pipes, parsed.value, &labels, 2, false, current);
    try std.testing.expect(first.committed_trim == 0);
    current.decayTrimS = 0;
    trim.* = .null;
    try std.testing.expect(live_dp.liveBinauralNeedsPreparation(parsed.value, current));
    _ = try applyTestLiveOutputReload(&pipes, parsed.value, &labels, 2, false, current);
    try std.testing.expect(first.profile_changes == 3 and first.committed_trim == null);
    trim.* = .{ .float = -0.25 };
    try std.testing.expectError(error.InvalidBinauralConfig, applyTestLiveOutputReload(&pipes, parsed.value, &labels, 2, false, current));
    try std.testing.expect(first.profile_changes == 3);
}

test "external tracker configuration defaults to disabled and preserves the v2 ABI prefix" {
    const hp = @import("binaural.zig");
    const defaults = hp.Settings{};
    try std.testing.expect(!defaults.headTracking.enabled and defaults.headTracking.source == .none);
    try std.testing.expectEqual(@as(usize, 104), @sizeOf(hp.NativeV3));
    try std.testing.expectEqual(@as(usize, 0), @offsetOf(hp.NativeV3, "base"));
    try std.testing.expectEqual(@as(usize, 96), @offsetOf(hp.NativeV3, "flags"));
    try std.testing.expectEqual(@as(usize, 100), @offsetOf(hp.NativeV3, "prediction_us"));
    const tracked = hp.Settings{ .headTracking = .{ .enabled = true, .source = .opentrack, .invertAxes = 7 } };
    try tracked.validate();
    const abi = tracked.nativeV3();
    try std.testing.expect(abi.base.size == 104 and abi.base.version == 3 and abi.flags == 1);
    try std.testing.expect(abi.prediction_us <= 15_000 and abi.base.decoder == tracked.native().decoder);
    try std.testing.expect(defaults.native().version == 2 and defaults.native().size == 96);
    try (hp.Settings{ .headTracking = .{ .source = .opentrack, .port = 9000 } }).validate();
    const same_path = try std.testing.allocator.dupe(u8, tracked.headTracking.oscPath);
    defer std.testing.allocator.free(same_path);
    var copy = tracked.headTracking;
    copy.oscPath = same_path;
    try std.testing.expect(copy.eql(tracked.headTracking));
    copy.oscPath = "/other";
    try std.testing.expect(!copy.eql(tracked.headTracking));
    for ([_][]const u8{ "/", "//x", "/x/", "/x//y", "path", "/x y", "/x*", "/x#", "/x,", "/x?y", "/x\n", "/x\x00", "/[abc]", "/{abc}", "/房间", "/" ++ ("x" ** 128) }) |path| {
        const config = hp.Settings{ .headTracking = .{ .enabled = true, .source = .osc, .oscPath = path } };
        try std.testing.expectEqualStrings("binaural.headTracking.oscPath", config.validationIssue(true).?.field);
    }
    for ([_][]const u8{ "/a", "/a/b", "/" ++ ("x" ** 127) }) |path| {
        try (hp.Settings{ .headTracking = .{ .enabled = true, .source = .osc, .oscPath = path } }).validate();
    }
}

test "binaural config v2 retains the x64 prefix, explicit decoder and independent DVF toggle" {
    const hp = @import("binaural.zig");
    try std.testing.expectEqual(@as(usize, 96), @sizeOf(hp.Native));
    try std.testing.expectEqual(@as(usize, 72), @offsetOf(hp.Native, "sofa"));
    try std.testing.expectEqual(@as(usize, 80), @offsetOf(hp.Native, "brir"));
    try std.testing.expectEqual(@as(usize, 88), @offsetOf(hp.Native, "decoder"));
    try std.testing.expectEqual(@as(usize, 92), @offsetOf(hp.Native, "near_field_dvf"));
    try std.testing.expectEqual(@as(usize, 40), @sizeOf(hp.Metrics));
    try std.testing.expectEqual(@as(usize, 48), @sizeOf(hp.HeadPose));
    const defaults = (hp.Settings{}).native();
    try std.testing.expect(defaults.size == 96 and defaults.version == 2);
    try std.testing.expect(defaults.decoder == 1 and defaults.near_field_dvf == 1);
    var studio = hp.Settings{ .decoder = .@"magls-pc", .nearFieldDvf = false };
    try std.testing.expect(studio.native().decoder == 0 and studio.native().near_field_dvf == 0);
    studio.nearFieldDvf = true;
    try std.testing.expect(studio.native().decoder == 0 and studio.native().near_field_dvf == 1);
}

test "decoder changes fail before DSP or convolution preparation, DVF and order remain live" {
    const labels = [_][]const u8{ "L", "R" };
    const request =
        \\{"binaural":{"decoder":"magls-pc","nearFieldDvf":false,"hoaOrder":4,"headRadiusMm":93},"processing":{
        \\  "channels":2,"sampleRate":48000,"bypass":true,"master":0.5,"limiter":false,
        \\  "ceiling":0.99,"releaseMs":50,"lookaheadFrames":0,"trim":[1,1],"delayFrames":[0,0]}}
    ;
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, request, .{});
    defer parsed.deinit();
    var pipe = FakeLivePipeline{};
    const pipelines = [_]?*FakeLivePipeline{&pipe};
    try std.testing.expectError(error.RestartRequiredForStructuralChange, applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, .{}));
    const decoder = parsed.value.object.getPtr("binaural").?.object.getPtr("decoder").?;
    const old = decoder.*;
    for ([_]std.json.Value{ .{ .integer = 0 }, .{ .string = "1" }, .{ .string = "invalid" } }) |invalid| {
        decoder.* = invalid;
        try std.testing.expectError(error.InvalidBinauralConfig, applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, .{}));
    }
    decoder.* = old;
    try std.testing.expect(pipe.prepares == 0 and pipe.conv_validations == 0);
    _ = try applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, .{ .decoder = .@"magls-pc" });
    try std.testing.expect(pipe.binaural_updates == 1 and pipe.dsp_updates == 1);
    try std.testing.expect(pipe.last_decoder == 0 and pipe.last_near_field_dvf == 0);
}

test "live DSP reload rejects missing WAV before publishing master gain" {
    const labels = [_][]const u8{ "L", "R" };
    var p0 = FakeLivePipeline{ .missing_file = "C:/room/missing.wav" };
    var p1 = FakeLivePipeline{ .missing_file = "C:/room/missing.wav" };
    const pipelines = [_]?*FakeLivePipeline{ &p0, &p1 };

    const req_json =
        \\{
        \\  "revision": 2,
        \\  "processing": {
        \\    "channels": 2,
        \\    "sampleRate": 48000,
        \\    "bypass": false,
        \\    "master": 0.5,
        \\    "limiter": true,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 48,
        \\    "trim": [1.0, 1.0],
        \\    "delayFrames": [0, 0],
        \\    "convolution": {
        \\      "enabled": true,
        \\      "gainDb": 0.0,
        \\      "globalFile": "C:/room/missing.wav"
        \\    }
        \\  }
        \\}
    ;
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, req_json, .{});
    defer parsed.deinit();

    try std.testing.expectError(
        error.ConvolutionFileReadFailed,
        applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, null),
    );
    // Neither pipeline should have published the new master gain or mutated convolution.
    try std.testing.expectEqual(@as(usize, 1), p0.conv_validations);
    try std.testing.expectEqual(@as(usize, 0), p1.conv_validations);
    try std.testing.expectEqual(@as(usize, 0), p0.dsp_updates);
    try std.testing.expectEqual(@as(usize, 0), p1.dsp_updates);
    try std.testing.expectEqual(@as(usize, 0), p0.conv_updates);
    try std.testing.expectEqual(@as(usize, 0), p1.conv_updates);
    try std.testing.expectEqual(@as(f64, 1.0), p0.last_master);
    try std.testing.expectEqual(@as(f64, 1.0), p1.last_master);
    try std.testing.expect(p0.conv_enabled);
    try std.testing.expect(p1.conv_enabled);
    try std.testing.expectEqualStrings("C:/room/initial.wav", p0.last_global_file.?);
    try std.testing.expectEqualStrings("C:/room/initial.wav", p1.last_global_file.?);

    // Second-pipeline failure after p0 prepares from the shared snapshot must leave BOTH unchanged.
    var s0 = FakeLivePipeline{};
    var s1 = FakeLivePipeline{ .fail_prepare_err = error.ConvolutionFileReadFailed };
    const split_pipelines = [_]?*FakeLivePipeline{ &s0, &s1 };
    try std.testing.expectError(
        error.ConvolutionFileReadFailed,
        applyTestLiveOutputReload(&split_pipelines, parsed.value, &labels, 2, true, null),
    );
    try std.testing.expectEqual(@as(usize, 1), s0.conv_validations);
    try std.testing.expectEqual(@as(usize, 0), s1.conv_validations);
    try std.testing.expectEqual(@as(usize, 1), s0.prepares);
    try std.testing.expectEqual(@as(usize, 1), s1.prepares);
    try std.testing.expectEqual(@as(usize, 1), s0.discards);
    try std.testing.expectEqual(@as(usize, 0), s0.dsp_updates);
    try std.testing.expectEqual(@as(usize, 0), s1.dsp_updates);
    try std.testing.expectEqual(@as(usize, 0), s0.conv_updates);
    try std.testing.expectEqual(@as(usize, 0), s1.conv_updates);
    try std.testing.expectEqual(@as(f64, 1.0), s0.last_master);
    try std.testing.expectEqual(@as(f64, 1.0), s1.last_master);
    try std.testing.expect(s0.conv_enabled);
    try std.testing.expect(s1.conv_enabled);
    try std.testing.expectEqualStrings("C:/room/initial.wav", s0.last_global_file.?);
    try std.testing.expectEqualStrings("C:/room/initial.wav", s1.last_global_file.?);

    // When both pipelines succeed, the snapshot is loaded once and committed to both atomically.
    var ok0 = FakeLivePipeline{};
    var ok1 = FakeLivePipeline{};
    const ok_pipelines = [_]?*FakeLivePipeline{ &ok0, &ok1 };
    _ = try applyTestLiveOutputReload(&ok_pipelines, parsed.value, &labels, 2, true, null);
    try std.testing.expectEqual(@as(usize, 1), ok0.conv_validations);
    try std.testing.expectEqual(@as(usize, 0), ok1.conv_validations);
    try std.testing.expectEqual(@as(usize, 1), ok0.dsp_updates);
    try std.testing.expectEqual(@as(usize, 1), ok1.dsp_updates);
    try std.testing.expectEqual(@as(usize, 1), ok0.conv_updates);
    try std.testing.expectEqual(@as(usize, 1), ok1.conv_updates);
    try std.testing.expectEqual(@as(f64, 0.5), ok0.last_master);
    try std.testing.expectEqual(@as(f64, 0.5), ok1.last_master);
    try std.testing.expectEqualStrings("C:/room/missing.wav", ok0.last_global_file.?);
    try std.testing.expectEqualStrings("C:/room/missing.wav", ok1.last_global_file.?);
}

test "live DSP reload applies explicit bypass for legacy preset missing convolution section" {
    const labels = [_][]const u8{ "L", "R" };
    var p0 = FakeLivePipeline{};
    const pipelines = [_]?*FakeLivePipeline{&p0};

    const legacy_req_json =
        \\{
        \\  "revision": 3,
        \\  "processing": {
        \\    "channels": 2,
        \\    "sampleRate": 48000,
        \\    "bypass": false,
        \\    "master": 0.75,
        \\    "limiter": true,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 48,
        \\    "trim": [1.0, 1.0],
        \\    "delayFrames": [0, 0]
        \\  }
        \\}
    ;
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, legacy_req_json, .{});
    defer parsed.deinit();

    _ = try applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, null);
    try std.testing.expectEqual(@as(usize, 1), p0.conv_validations);
    try std.testing.expectEqual(@as(usize, 1), p0.conv_updates);
    try std.testing.expect(!p0.conv_enabled);
    try std.testing.expect(p0.last_global_file == null);
    try std.testing.expectEqual(@as(usize, 1), p0.dsp_updates);
    try std.testing.expectEqual(@as(f64, 0.75), p0.last_master);

    // When convolution is unsupported (WASAPI/LSAC), legacy preset updates DSP without calling convolution setter.
    var wasapi_p = FakeLivePipeline{};
    const wasapi_pipelines = [_]?*FakeLivePipeline{&wasapi_p};
    _ = try applyTestLiveOutputReload(&wasapi_pipelines, parsed.value, &labels, 2, false, null);
    try std.testing.expectEqual(@as(usize, 0), wasapi_p.conv_validations);
    try std.testing.expectEqual(@as(usize, 0), wasapi_p.conv_updates);
    try std.testing.expectEqual(@as(usize, 1), wasapi_p.dsp_updates);
    try std.testing.expectEqual(@as(f64, 0.75), wasapi_p.last_master);
}

test "live DSP reload preserves 7.1.4 to stereo WASAPI LSAC device channel count and labels" {
    const lsac_profile_json =
        \\{
        \\  "outputBackend": "wasapi",
        \\  "outputLayout": "7.1.4",
        \\  "bridgeDll": "C:/nsp/build/render-bridge/nsp_render_bridge.dll",
        \\  "wasapi": {
        \\    "dllPath": "C:/nsp/build/wasapi-output/nsp_wasapi_output.dll",
        \\    "endpointId": "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}",
        \\    "mode": "shared"
        \\  },
        \\  "lsac": {
        \\    "enabled": true,
        \\    "filterFile": "C:/nsp/filters/lsac-714.json"
        \\  },
        \\  "master": 1.0,
        \\  "outputProcessing": {
        \\    "limiter": { "enabled": true, "ceiling": 0.99, "releaseMs": 50.0, "lookaheadFrames": 48 }
        \\  }
        \\}
    ;
    var parsed_profile = try live_dp.parse(std.testing.allocator, lsac_profile_json);
    defer parsed_profile.deinit();

    // Production 7.1.4 renderer + stereo LSAC processing: renderer preset has 12 channels,
    // while device DSP processing and liveDspTarget() use 2 stereo channels ("L", "R").
    const renderer_preset = try parsed_profile.value.preset();
    try std.testing.expectEqual(@as(usize, 12), renderer_preset.labels.len);
    const proc_cfg = parsed_profile.value.processingConfig();
    try std.testing.expectEqual(@as(u32, 2), proc_cfg.channels);

    const target = try parsed_profile.value.liveDspTarget();
    try std.testing.expectEqual(@as(u32, 2), target.channels);
    try std.testing.expectEqualStrings("L", target.labels[0]);
    try std.testing.expectEqualStrings("R", target.labels[1]);
    try std.testing.expect(!target.convolution_supported);

    const live_edit_json =
        \\{
        \\  "revision": 4,
        \\  "processing": {
        \\    "channels": 2,
        \\    "sampleRate": 48000,
        \\    "bypass": false,
        \\    "master": 0.6,
        \\    "limiter": true,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 48,
        \\    "trim": [1.0, 0.9],
        \\    "delayFrames": [0, 0],
        \\    "eq": {
        \\      "enabled": true,
        \\      "preampDb": -1.5,
        \\      "globalBands": [
        \\        { "enabled": true, "type": "PK", "frequencyHz": 1000.0, "gainDb": -2.0, "q": 1.4 }
        \\      ]
        \\    }
        \\  }
        \\}
    ;
    var parsed_req = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, live_edit_json, .{});
    defer parsed_req.deinit();

    var p = FakeLivePipeline{};
    const pipelines = [_]?*FakeLivePipeline{&p};
    _ = try applyTestLiveOutputReload(
        &pipelines,
        parsed_req.value,
        target.labels[0..target.channels],
        target.channels,
        target.convolution_supported,
        null,
    );
    try std.testing.expectEqual(@as(usize, 0), p.conv_validations);
    try std.testing.expectEqual(@as(usize, 0), p.conv_updates);
    try std.testing.expectEqual(@as(usize, 1), p.dsp_updates);
    try std.testing.expectEqual(@as(f64, 0.6), p.last_master);

    // A 12-channel reload request must still be rejected against the 2-channel LSAC target.
    const mismatch_req_json =
        \\{
        \\  "revision": 5,
        \\  "processing": {
        \\    "channels": 12,
        \\    "sampleRate": 48000,
        \\    "bypass": false,
        \\    "master": 0.6,
        \\    "limiter": true,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 48,
        \\    "trim": [1,1,1,1,1,1,1,1,1,1,1,1],
        \\    "delayFrames": [0,0,0,0,0,0,0,0,0,0,0,0]
        \\  }
        \\}
    ;
    var parsed_mismatch = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, mismatch_req_json, .{});
    defer parsed_mismatch.deinit();
    try std.testing.expectError(
        error.OutputDspChannelMismatch,
        applyTestLiveOutputReload(
            &pipelines,
            parsed_mismatch.value,
            target.labels[0..target.channels],
            target.channels,
            target.convolution_supported,
            null,
        ),
    );
    try std.testing.expectEqual(@as(usize, 1), p.dsp_updates);
}

test "live DSP reload integrates mute and invert masks across Solo IR swap, failed reload, and Solo clear" {
    const labels = [_][]const u8{ "L", "R", "C", "LFE" };
    // Initial state: R muted (bit 1), C inverted (bit 2), IR A active.
    const orig_mute_mask: u32 = 0b0010;
    const orig_invert_mask: u32 = 0b0100;
    const solo_l_mask: u32 = 0b1110; // L soloed -> R, C, LFE muted

    var p0 = FakeLivePipeline{
        .last_mute_mask = orig_mute_mask,
        .last_invert_mask = orig_invert_mask,
        .last_global_file = "C:/room/ir_a.wav",
    };
    var p1 = FakeLivePipeline{
        .last_mute_mask = orig_mute_mask,
        .last_invert_mask = orig_invert_mask,
        .last_global_file = "C:/room/ir_a.wav",
    };
    const pipelines = [_]?*FakeLivePipeline{ &p0, &p1 };

    // 1. IR swap (ir_b.wav) during Solo on L: single shared snapshot, both pipelines get Solo mask + invert + IR B.
    const solo_swap_json =
        \\{
        \\  "revision": 10,
        \\  "processing": {
        \\    "channels": 4,
        \\    "sampleRate": 48000,
        \\    "bypass": false,
        \\    "master": 1.0,
        \\    "limiter": true,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 48,
        \\    "trim": [1.0, 1.0, 1.0, 1.0],
        \\    "delayFrames": [0, 0, 0, 0],
        \\    "mute": [false, true, true, true],
        \\    "invert": [false, false, true, false],
        \\    "convolution": {
        \\      "enabled": true,
        \\      "gainDb": 0.0,
        \\      "globalFile": "C:/room/ir_b.wav"
        \\    }
        \\  }
        \\}
    ;
    var parsed_swap = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, solo_swap_json, .{});
    defer parsed_swap.deinit();
    _ = try applyTestLiveOutputReload(&pipelines, parsed_swap.value, &labels, 4, true, null);
    try std.testing.expectEqual(@as(usize, 1), p0.conv_validations);
    try std.testing.expectEqual(@as(usize, 0), p1.conv_validations);
    try std.testing.expectEqual(solo_l_mask, p0.last_mute_mask);
    try std.testing.expectEqual(solo_l_mask, p1.last_mute_mask);
    try std.testing.expectEqual(orig_invert_mask, p0.last_invert_mask);
    try std.testing.expectEqual(orig_invert_mask, p1.last_invert_mask);
    try std.testing.expectEqualStrings("C:/room/ir_b.wav", p0.last_global_file.?);
    try std.testing.expectEqualStrings("C:/room/ir_b.wav", p1.last_global_file.?);

    // 2a. Failed reload (missing WAV on snapshot load) attempting to clear masks must leave masks & IR B untouched.
    p0.missing_file = "C:/room/missing.wav";
    const failed_reload_json =
        \\{
        \\  "revision": 11,
        \\  "processing": {
        \\    "channels": 4,
        \\    "sampleRate": 48000,
        \\    "bypass": false,
        \\    "master": 0.5,
        \\    "limiter": true,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 48,
        \\    "trim": [1.0, 1.0, 1.0, 1.0],
        \\    "delayFrames": [0, 0, 0, 0],
        \\    "mute": [false, false, false, false],
        \\    "invert": [false, false, false, false],
        \\    "convolution": {
        \\      "enabled": true,
        \\      "gainDb": 0.0,
        \\      "globalFile": "C:/room/missing.wav"
        \\    }
        \\  }
        \\}
    ;
    var parsed_fail = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, failed_reload_json, .{});
    defer parsed_fail.deinit();
    try std.testing.expectError(
        error.ConvolutionFileReadFailed,
        applyTestLiveOutputReload(&pipelines, parsed_fail.value, &labels, 4, true, null),
    );
    try std.testing.expectEqual(@as(usize, 1), p0.dsp_updates);
    try std.testing.expectEqual(@as(usize, 1), p1.dsp_updates);
    try std.testing.expectEqual(solo_l_mask, p0.last_mute_mask);
    try std.testing.expectEqual(solo_l_mask, p1.last_mute_mask);
    try std.testing.expectEqual(orig_invert_mask, p0.last_invert_mask);
    try std.testing.expectEqual(orig_invert_mask, p1.last_invert_mask);
    try std.testing.expectEqualStrings("C:/room/ir_b.wav", p0.last_global_file.?);
    try std.testing.expectEqualStrings("C:/room/ir_b.wav", p1.last_global_file.?);

    // 2b. Failed reload on second pipeline prepare after p0 prepares must discard p0 and keep masks & IR B unchanged.
    p0.missing_file = null;
    p1.fail_prepare_err = error.ConvolutionFileReadFailed;
    try std.testing.expectError(
        error.ConvolutionFileReadFailed,
        applyTestLiveOutputReload(&pipelines, parsed_fail.value, &labels, 4, true, null),
    );
    try std.testing.expectEqual(@as(usize, 1), p0.discards);
    try std.testing.expectEqual(@as(usize, 1), p0.dsp_updates);
    try std.testing.expectEqual(@as(usize, 1), p1.dsp_updates);
    try std.testing.expectEqual(solo_l_mask, p0.last_mute_mask);
    try std.testing.expectEqual(solo_l_mask, p1.last_mute_mask);
    try std.testing.expectEqual(orig_invert_mask, p0.last_invert_mask);
    try std.testing.expectEqual(orig_invert_mask, p1.last_invert_mask);
    try std.testing.expectEqualStrings("C:/room/ir_b.wav", p0.last_global_file.?);
    try std.testing.expectEqualStrings("C:/room/ir_b.wav", p1.last_global_file.?);

    // 3. Clear Solo: restore original mute mask (R muted) and invert mask (C inverted) while keeping IR B active.
    p1.fail_prepare_err = null;
    const clear_solo_json =
        \\{
        \\  "revision": 12,
        \\  "processing": {
        \\    "channels": 4,
        \\    "sampleRate": 48000,
        \\    "bypass": false,
        \\    "master": 1.0,
        \\    "limiter": true,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 48,
        \\    "trim": [1.0, 1.0, 1.0, 1.0],
        \\    "delayFrames": [0, 0, 0, 0],
        \\    "mute": [false, true, false, false],
        \\    "invert": [false, false, true, false],
        \\    "convolution": {
        \\      "enabled": true,
        \\      "gainDb": 0.0,
        \\      "globalFile": "C:/room/ir_b.wav"
        \\    }
        \\  }
        \\}
    ;
    var parsed_clear = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, clear_solo_json, .{});
    defer parsed_clear.deinit();
    _ = try applyTestLiveOutputReload(&pipelines, parsed_clear.value, &labels, 4, true, null);
    try std.testing.expectEqual(@as(usize, 2), p0.dsp_updates);
    try std.testing.expectEqual(@as(usize, 2), p1.dsp_updates);
    try std.testing.expectEqual(orig_mute_mask, p0.last_mute_mask);
    try std.testing.expectEqual(orig_mute_mask, p1.last_mute_mask);
    try std.testing.expectEqual(orig_invert_mask, p0.last_invert_mask);
    try std.testing.expectEqual(orig_invert_mask, p1.last_invert_mask);
    try std.testing.expectEqualStrings("C:/room/ir_b.wav", p0.last_global_file.?);
    try std.testing.expectEqualStrings("C:/room/ir_b.wav", p1.last_global_file.?);
}

test "live DSP reload preserves loaded IR on transient Solo and Clear when WAV is removed or replaced while keeping legacy preset bypass" {
    const labels = [_][]const u8{ "L", "R" };
    const orig_mute_mask: u32 = 0b00;
    const solo_l_mask: u32 = 0b10; // L soloed -> R muted

    var p0 = FakeLivePipeline{
        .last_mute_mask = orig_mute_mask,
        .last_global_file = "C:/room/unity.wav",
    };
    var p1 = FakeLivePipeline{
        .last_mute_mask = orig_mute_mask,
        .last_global_file = "C:/room/unity.wav",
    };
    const pipelines = [_]?*FakeLivePipeline{ &p0, &p1 };

    // 1. Enable transient Solo L (persist:false -> preserveConvolution:true): must not reload WAV.
    const solo_req_json =
        \\{
        \\  "revision": 20,
        \\  "processing": {
        \\    "channels": 2,
        \\    "sampleRate": 48000,
        \\    "bypass": false,
        \\    "master": 1.0,
        \\    "limiter": false,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 0,
        \\    "trim": [1.0, 1.0],
        \\    "delayFrames": [0, 0],
        \\    "mute": [false, true],
        \\    "invert": [false, false],
        \\    "preserveConvolution": true,
        \\    "convolution": null
        \\  }
        \\}
    ;
    var parsed_solo = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, solo_req_json, .{});
    defer parsed_solo.deinit();
    _ = try applyTestLiveOutputReload(&pipelines, parsed_solo.value, &labels, 2, true, null);
    try std.testing.expectEqual(@as(usize, 0), p0.conv_validations);
    try std.testing.expectEqual(@as(usize, 0), p1.conv_validations);
    try std.testing.expectEqual(@as(usize, 0), p0.conv_updates);
    try std.testing.expectEqual(@as(usize, 0), p1.conv_updates);
    try std.testing.expectEqual(@as(usize, 1), p0.dsp_updates);
    try std.testing.expectEqual(@as(usize, 1), p1.dsp_updates);
    try std.testing.expectEqual(solo_l_mask, p0.last_mute_mask);
    try std.testing.expectEqual(solo_l_mask, p1.last_mute_mask);
    try std.testing.expect(p0.conv_enabled);
    try std.testing.expect(p1.conv_enabled);
    try std.testing.expectEqualStrings("C:/room/unity.wav", p0.last_global_file.?);
    try std.testing.expectEqualStrings("C:/room/unity.wav", p1.last_global_file.?);

    // 2. Move/remove the WAV after Solo, then Clear Solo with preserveConvolution:true.
    // Even if a request still names the moved WAV or omits convolution, preserveConvolution:true
    // skips snapshot creation, restores the prior mask, and keeps the loaded IR untouched.
    p0.missing_file = "C:/room/unity.wav";
    const clear_removed_json =
        \\{
        \\  "revision": 21,
        \\  "processing": {
        \\    "channels": 2,
        \\    "sampleRate": 48000,
        \\    "bypass": false,
        \\    "master": 1.0,
        \\    "limiter": false,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 0,
        \\    "trim": [1.0, 1.0],
        \\    "delayFrames": [0, 0],
        \\    "mute": [false, false],
        \\    "invert": [false, false],
        \\    "preserveConvolution": true,
        \\    "convolution": {
        \\      "enabled": true,
        \\      "gainDb": 0.0,
        \\      "globalFile": "C:/room/unity.wav"
        \\    }
        \\  }
        \\}
    ;
    var parsed_clear_removed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, clear_removed_json, .{});
    defer parsed_clear_removed.deinit();
    _ = try applyTestLiveOutputReload(&pipelines, parsed_clear_removed.value, &labels, 2, true, null);
    try std.testing.expectEqual(@as(usize, 0), p0.conv_validations);
    try std.testing.expectEqual(@as(usize, 0), p0.conv_updates);
    try std.testing.expectEqual(@as(usize, 2), p0.dsp_updates);
    try std.testing.expectEqual(@as(usize, 2), p1.dsp_updates);
    try std.testing.expectEqual(orig_mute_mask, p0.last_mute_mask);
    try std.testing.expectEqual(orig_mute_mask, p1.last_mute_mask);
    try std.testing.expect(p0.conv_enabled);
    try std.testing.expectEqualStrings("C:/room/unity.wav", p0.last_global_file.?);

    // 3. Persistent legacy preset without convolution (preserveConvolution omitted/false)
    // must still apply explicit bypass and clear the loaded IR.
    p0.missing_file = null;
    const legacy_preset_json =
        \\{
        \\  "revision": 22,
        \\  "processing": {
        \\    "channels": 2,
        \\    "sampleRate": 48000,
        \\    "bypass": false,
        \\    "master": 0.8,
        \\    "limiter": false,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 0,
        \\    "trim": [1.0, 1.0],
        \\    "delayFrames": [0, 0],
        \\    "mute": [false, false],
        \\    "invert": [false, false],
        \\    "preserveConvolution": false,
        \\    "convolution": null
        \\  }
        \\}
    ;
    var parsed_legacy = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, legacy_preset_json, .{});
    defer parsed_legacy.deinit();
    _ = try applyTestLiveOutputReload(&pipelines, parsed_legacy.value, &labels, 2, true, null);
    try std.testing.expectEqual(@as(usize, 1), p0.conv_validations);
    try std.testing.expectEqual(@as(usize, 1), p0.conv_updates);
    try std.testing.expectEqual(@as(usize, 1), p1.conv_updates);
    try std.testing.expect(!p0.conv_enabled);
    try std.testing.expect(!p1.conv_enabled);
    try std.testing.expect(p0.last_global_file == null);
    try std.testing.expect(p1.last_global_file == null);
    try std.testing.expectEqual(@as(f64, 0.8), p0.last_master);
    try std.testing.expectEqual(@as(f64, 0.8), p1.last_master);
}

test "live DSP reload failure with bypass and missing WAV leaves pipelines unchanged and does not mark test tone stopped" {
    const op = @import("output_processing.zig");
    const MockPipeline = struct {
        pub const ConvolutionSnapshot = struct {
            enabled: bool,
            global_file: ?[]const u8,
            pub fn deinit(_: *ConvolutionSnapshot) void {}
        };
        pub const PreparedLiveReload = struct {
            owner: *Self,
            dsp: op.Config,
            conv_enabled: bool,
            conv_file: ?[]const u8,
            has_conv: bool,
            pub fn commit(self: *PreparedLiveReload) !void {
                self.owner.dsp_updates += 1;
                self.owner.last_bypass = self.dsp.bypass;
                self.owner.last_eq_enabled = self.dsp.eq_enabled;
                if (self.has_conv) {
                    self.owner.conv_updates += 1;
                    self.owner.conv_enabled = self.conv_enabled;
                    self.owner.last_global_file = self.conv_file;
                }
            }
            pub fn discard(self: *PreparedLiveReload) void {
                self.owner.discards += 1;
            }
        };
        const Self = @This();
        dsp_updates: usize = 0,
        conv_updates: usize = 0,
        discards: usize = 0,
        test_signal_stops: usize = 0,
        last_bypass: bool = false,
        last_eq_enabled: bool = false,
        conv_enabled: bool = true,
        last_global_file: ?[]const u8 = "C:/room/active.wav",
        missing_file: ?[]const u8 = null,
        fail_prepare: bool = false,

        pub fn loadConvolutionSnapshot(self: *Self, conv: live_dp.ConvolutionConfig, _: []const []const u8) !ConvolutionSnapshot {
            if (conv.enabled) {
                if (conv.globalFile) |gf| {
                    if (self.missing_file) |mf| {
                        if (std.mem.eql(u8, gf, mf)) return error.ConvolutionFileReadFailed;
                    }
                }
            }
            return .{ .enabled = conv.enabled, .global_file = conv.globalFile };
        }
        pub fn prepareLiveReload(self: *Self, dsp: op.Config, snapshot: ?*const ConvolutionSnapshot, _: ?LiveHeadphones) !PreparedLiveReload {
            if (self.fail_prepare) return error.OutputDspUpdate;
            return .{
                .owner = self,
                .dsp = dsp,
                .conv_enabled = if (snapshot) |s| s.enabled else false,
                .conv_file = if (snapshot) |s| s.global_file else null,
                .has_conv = snapshot != null,
            };
        }
        pub fn setTestSignal(self: *Self, cfg: op.TestSignalConfig) !void {
            if (cfg.active == 0) self.test_signal_stops += 1;
        }
    };

    const labels = [_][]const u8{ "L", "R" };
    var p0 = MockPipeline{ .missing_file = "C:/room/missing.wav" };
    var p1 = MockPipeline{};
    var pipelines = [_]?*MockPipeline{ &p0, &p1 };

    // Simulate host.zig live reload + bypass-triggered test-signal stop state machine.
    var dsp_bypassed = false;
    var test_signal_active = true;

    const applyHostReload = struct {
        fn run(
            pipes: []const ?*MockPipeline,
            req: std.json.Value,
            bypassed_out: *bool,
            tone_active_out: *bool,
        ) !void {
            _ = try applyTestLiveOutputReload(pipes, req, &labels, 2, true, null);
            const proc = req.object.get("processing").?;
            const next_bypass = proc.object.get("bypass").?.bool;
            bypassed_out.* = next_bypass;
            if (next_bypass and tone_active_out.*) {
                const stop_cfg = op.TestSignalConfig{ .active = 0 };
                for (pipes) |maybe_p| {
                    if (maybe_p) |pipe| pipe.setTestSignal(stop_cfg) catch {};
                }
                tone_active_out.* = false;
            }
        }
    }.run;

    // 1. Failed IR reload requesting bypass=true + EQ + missing WAV must not mutate pipelines or stop the tone.
    const bad_wav_req =
        \\{
        \\  "revision": 30,
        \\  "processing": {
        \\    "channels": 2,
        \\    "sampleRate": 48000,
        \\    "bypass": true,
        \\    "master": 1.0,
        \\    "limiter": false,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 0,
        \\    "trim": [1.0, 1.0],
        \\    "delayFrames": [0, 0],
        \\    "eq": { "enabled": true, "preampDb": 0.0, "globalBands": [], "channelBands": [[], []] },
        \\    "convolution": {
        \\      "enabled": true,
        \\      "gainDb": 0.0,
        \\      "globalFile": "C:/room/missing.wav"
        \\    }
        \\  }
        \\}
    ;
    var parsed_bad = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, bad_wav_req, .{});
    defer parsed_bad.deinit();
    try std.testing.expectError(error.ConvolutionFileReadFailed, applyHostReload(&pipelines, parsed_bad.value, &dsp_bypassed, &test_signal_active));
    try std.testing.expect(!dsp_bypassed);
    try std.testing.expect(test_signal_active);
    try std.testing.expectEqual(@as(usize, 0), p0.dsp_updates);
    try std.testing.expectEqual(@as(usize, 0), p1.dsp_updates);
    try std.testing.expectEqual(@as(usize, 0), p0.conv_updates);
    try std.testing.expectEqual(@as(usize, 0), p0.test_signal_stops);
    try std.testing.expectEqual(@as(usize, 0), p1.test_signal_stops);
    try std.testing.expectEqualStrings("C:/room/active.wav", p0.last_global_file.?);

    // 2. Second-pipeline prepare failure with bypass=true + valid WAV discards p0 and keeps tone active.
    p1.fail_prepare = true;
    const valid_bypass_req =
        \\{
        \\  "revision": 31,
        \\  "processing": {
        \\    "channels": 2,
        \\    "sampleRate": 48000,
        \\    "bypass": true,
        \\    "master": 1.0,
        \\    "limiter": false,
        \\    "ceiling": 0.99,
        \\    "releaseMs": 50.0,
        \\    "lookaheadFrames": 0,
        \\    "trim": [1.0, 1.0],
        \\    "delayFrames": [0, 0],
        \\    "convolution": {
        \\      "enabled": true,
        \\      "gainDb": 0.0,
        \\      "globalFile": "C:/room/active.wav"
        \\    }
        \\  }
        \\}
    ;
    var parsed_valid = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, valid_bypass_req, .{});
    defer parsed_valid.deinit();
    try std.testing.expectError(error.OutputDspUpdate, applyHostReload(&pipelines, parsed_valid.value, &dsp_bypassed, &test_signal_active));
    try std.testing.expect(!dsp_bypassed);
    try std.testing.expect(test_signal_active);
    try std.testing.expectEqual(@as(usize, 1), p0.discards);
    try std.testing.expectEqual(@as(usize, 0), p0.dsp_updates);
    try std.testing.expectEqual(@as(usize, 0), p1.dsp_updates);
    try std.testing.expectEqual(@as(usize, 0), p0.test_signal_stops);
    try std.testing.expectEqual(@as(usize, 0), p1.test_signal_stops);

    // 3. Once both pipelines succeed, bypass commits and stops the playing tone cleanly.
    p1.fail_prepare = false;
    try applyHostReload(&pipelines, parsed_valid.value, &dsp_bypassed, &test_signal_active);
    try std.testing.expect(dsp_bypassed);
    try std.testing.expect(!test_signal_active);
    try std.testing.expect(p0.last_bypass and p1.last_bypass);
    try std.testing.expectEqual(@as(usize, 1), p0.test_signal_stops);
    try std.testing.expectEqual(@as(usize, 1), p1.test_signal_stops);
}

test "binaural fixed and unified render to L/R on ASIO and WASAPI with FIR" {
    for ([_]Config{ valid(), wasapi() }) |initial| {
        var cfg = initial;
        cfg.renderer = "binaural";
        cfg.mode = null;
        cfg.sampleRate = 48000;
        if (cfg.lsacEnabled()) try std.testing.expectError(error.BinauralConflictsWithLsac, cfg.validate());
        cfg.lsac = null;
        cfg.outputProcessing = .{ .trim = &.{ 1, 0.75 }, .mute = &.{ false, true }, .delayFrames = &.{ 0, 7 } };
        cfg.routing = .{ .physicalChannels = &.{ 2, 3 } };
        try cfg.validate();
        try std.testing.expectEqualStrings("2.0", cfg.deviceLayout());
        try std.testing.expectEqualStrings("R", (try cfg.labels())[1]);
        try std.testing.expectEqual(@as(usize, 2), cfg.channelCount());
        try std.testing.expect((try cfg.liveDspTarget()).convolution_supported);
        try std.testing.expectEqual(@as(u32, 7), cfg.processingConfig().delay_frames[1]);
        if (std.mem.eql(u8, cfg.outputBackend, "asio")) try std.testing.expectEqual(@as(u32, 3), (try cfg.physical())[1]);
        cfg.sourcePolicy = "unified";
        cfg.unifiedSlotProfile = .dtsxHtCompact;
        try cfg.validate();
        cfg.binaural = .{ .mode = .brir };
        try std.testing.expectError(error.BinauralBrirRequired, cfg.validate());
        cfg.binaural = .{ .headRadiusMm = 0 };
        try std.testing.expectError(error.InvalidBinauralConfig, cfg.validate());
        cfg.binaural = .{ .mode = .crossfeed };
        cfg.outputProcessing.?.trim = &.{ 1, 1, 1 };
        try std.testing.expectError(error.InvalidCalibrationChannelCount, cfg.validate());
    }
}

test "device rate selection is independent of the 48 kHz stereo DSP and shared mix negotiation" {
    const Device = struct {
        source_channels: u32 = 0,
        output_channels: u32 = 0,
        sources: [2]u32 = .{ 0, 0 },
        physical: [2]i32 = .{ 0, 0 },
        sample_rate: f64 = 0,
        buffer_frames: i32 = 0,
        processing: @import("output_processing.zig").Config = .{},
        clock_sync: bool = true,
        prebuffer_frames: u32 = 0,
        startup_timeout_ms: u32 = 0,
        rebuffer_timeout_ms: u32 = 0,
        max_rebuffers: u32 = 0,
        drain_timeout_ms: u32 = 0,
    };
    for ([_]Config{ valid(), wasapi() }) |initial| {
        var cfg = initial;
        cfg.lsac = null;
        cfg.renderer = "binaural";
        for ([_]f64{ 44100, 48000, 88200, 96000, 176400, 192000 }) |hz| {
            cfg.sampleRate = hz;
            try cfg.validate();
            var device = Device{};
            try cfg.applyOutput(&device);
            try std.testing.expectEqual(hz, device.sample_rate);
            try std.testing.expectEqual(@as(u32, 48000), device.processing.sample_rate);
            try std.testing.expectEqual(@as(u32, 2), device.processing.channels);
            const follows = cfg.wasapi != null and hz == 48000;
            try std.testing.expectEqual(follows, cfg.followsSystemMix());
            try std.testing.expectEqualStrings(if (follows) "system-mix" else "exact", cfg.deviceRatePolicy());
            try std.testing.expectEqual(if (follows) @as(?f64, null) else hz, cfg.requestedDeviceSampleRate());
            if (cfg.wasapi) |*sink| {
                sink.mode = "exclusive";
                try cfg.validate();
                try std.testing.expectEqual(hz, cfg.requestedDeviceSampleRate().?);
                try std.testing.expectEqualStrings("exact", cfg.deviceRatePolicy());
                sink.mode = "shared";
            }
        }
        for ([_]f64{ 0, 44100.5, 47999, 8000, 384000, std.math.inf(f64), std.math.nan(f64) }) |bad| {
            cfg.sampleRate = bad;
            try std.testing.expectError(error.InvalidBinauralSampleRate, cfg.validate());
        }
    }
    var speaker = valid();
    speaker.sampleRate = 192000;
    try speaker.validate();
    var notebook = wasapi();
    notebook.sampleRate = 96000;
    try std.testing.expectError(error.WasapiRequiresLsac48000, notebook.validate());
}

test "headphone profile names are local, role-specific, and safe for the native Windows loader" {
    var cfg = valid();
    cfg.renderer = "binaural";
    cfg.binaural = .{ .mode = .brir, .sofaFile = "D:\\个人耳模\\lpt10.SOFA", .brirFile = "c:/studio//session 3.WaV" };
    try cfg.validate();
    const profile = cfg.binaural.?;
    for ([_][]const u8{
        "",                  "relative.sofa",        "C:drive.sofa",       "//files/share/ears.sofa",
        "\\\\?\\C:\\a.sofa", "C:/room/../a.sofa",    "C:/./a.sofa",        "C:/a:secret.sofa",
        "C:/nul.sofa",       "C:/folder./ears.sofa", "C:/PRN ./ears.sofa", "C:/AUX .sofa",
        "C:/com1.sofa",      "C:/Lpt³.sofa",        "C:/conin$.sofa",     "C:/a.sofa\x00.wav",
        "C:/a\n.sofa",       "C:/foo*/a.sofa",       "C:/.sofa",           "C:/room.wav",
        "C:/a.sofa.bak",     "C:/a.sofa/",           "C:/a.sofa ",         "C:/" ++ ("a" ** 1017) ++ ".sofa",
    }) |bad| {
        cfg.binaural.?.sofaFile = bad;
        try std.testing.expectError(error.InvalidDesktopPlaybackPath, cfg.validate());
        try std.testing.expectEqualStrings("binaural.sofaFile", cfg.binaural.?.validationIssue(true).?.field);
    }
    cfg.binaural = profile;
    cfg.binaural.?.brirFile = "C:/room.sOfA";
    try cfg.validate();
    for ([_][]const u8{ "C:/room.sofa.bak", "C:/.sofa", "C:/con.sofa", "C:/room.sofa:ads.sofa", "D:/room.wav.exe", "C:/a/room.wav:ads.wav", "D:/.wav", "C:/space /room.wav" }) |bad| {
        cfg.binaural.?.brirFile = bad;
        try std.testing.expectError(error.InvalidDesktopPlaybackPath, cfg.validate());
        try std.testing.expectEqualStrings("binaural.brirFile", cfg.binaural.?.validationIssue(true).?.field);
    }
}

test "headphone defaults apply to partial DSP, preserve explicit ceilings, and isolate L/R EQ and IR maps" {
    for ([_]Config{ valid(), wasapi() }) |initial| {
        var cfg = initial;
        try std.testing.expectEqual(@as(f64, 0.99), cfg.processingConfig().ceiling);
        cfg.lsac = null;
        cfg.renderer = "binaural";
        try std.testing.expectEqual(live_dp.binaural_limiter_ceiling, cfg.processingConfig().ceiling);
        cfg.outputProcessing = .{
            .eq = .{ .enabled = true, .channelBands = .{ .R = &.{.{ .gainDb = -1 }} } },
            .convolution = .{ .enabled = true, .channelFiles = .{ .L = "D:/left.wav", .R = "D:/right.wav" } },
            .limiter = .{ .releaseMs = 75 },
        };
        try cfg.validate();
        const proc = cfg.processingConfig();
        try std.testing.expect(proc.limiter and proc.conv_enabled and proc.eq_enabled);
        try std.testing.expectEqual(@as(u32, 48), proc.lookahead_frames);
        try std.testing.expectApproxEqAbs(@as(f64, -1), 20 * @log10(proc.ceiling), 1e-12);
        try std.testing.expectEqual(@as(f64, -1), proc.eq_channel_bands[1][0].gain_db);
        cfg.outputProcessing.?.limiter.ceiling = 0.99;
        try std.testing.expectEqual(@as(f64, 0.99), cfg.processingConfig().ceiling);
        cfg.outputProcessing.?.eq.?.channelBands.?.LFE = &.{};
        try std.testing.expectError(error.BinauralRequiresStereoDsp, cfg.validate());
        try std.testing.expectEqualStrings("outputProcessing.eq.channelBands.LFE", cfg.invalidStereoDspField().?);
        cfg.outputProcessing.?.eq.?.channelBands.?.LFE = null;
        cfg.outputProcessing.?.convolution.?.channelFiles.?.Rtm = "D:/other.wav";
        try std.testing.expectError(error.BinauralRequiresStereoDsp, cfg.validate());
        try std.testing.expectEqualStrings("outputProcessing.convolution.channelFiles.Rtm", cfg.invalidStereoDspField().?);
    }
}

test "WASAPI supports matched volume profiles and bounds both live and saved stereo calibration" {
    const profile = live_dp.Loudness{ .referenceSplDb = 80, .levels = &.{
        .{ .splDb = 40, .lowDb = 3, .highDb = 1 },
        .{ .splDb = 80, .lowDb = 0, .highDb = 0 },
    } };
    var cfg = wasapi();
    cfg.outputProcessing = .{ .trim = &.{ 1, 0.5 }, .delayFrames = &.{ 0, 10 }, .mute = &.{ false, true }, .invert = &.{ true, false } };
    cfg.lsac.?.loudness = profile;
    try cfg.validate();
    try std.testing.expectEqual(@as(f64, 80), cfg.loudness().?.referenceSplDb);
    cfg.outputProcessing.?.invert = &.{ false, true, false };
    try std.testing.expectError(error.InvalidCalibrationChannelCount, cfg.validate());
    try std.testing.expectEqualStrings("outputProcessing.invert.0", cfg.invalidCalibrationField().?);
    cfg.outputProcessing.?.invert = null;
    cfg.lsac.?.mute = &.{true};
    try std.testing.expectError(error.InvalidCalibrationChannelCount, cfg.validate());
    try std.testing.expectEqualStrings("lsac.mute.0", cfg.invalidCalibrationField().?);
    cfg.lsac = null;
    cfg.notebookFilterFile = "C:/calibration/legacy.nbf";
    cfg.outputLayout = "2.0";
    cfg.outputProcessing.?.loudness = profile;
    try cfg.validate();
    cfg.outputLayout = "7.1.4";
    cfg.notebookFilterFile = null;
    cfg.renderer = "binaural";
    cfg.wasapi.?.mode = "exclusive";
    try cfg.validate();
    cfg.outputProcessing.?.loudness.?.referenceSplDb = 81;
    try std.testing.expectError(error.InvalidLoudnessProfile, cfg.validate());
    cfg.outputProcessing.?.loudness = profile;
    cfg.outputBackend = "asio";
    try std.testing.expectError(error.LoudnessRequiresWasapi, cfg.validate());
}

test "stereo routing is checked even while WASAPI uses fixed device routing" {
    var cfg = wasapi();
    cfg.lsac = null;
    cfg.renderer = "binaural";
    cfg.channelOrder = "custom";
    cfg.routing = .{ .sourceChannelIndices = &.{ 1, 0 }, .physicalChannels = &.{ 3, 4 } };
    try cfg.validate();
    try std.testing.expectEqualSlices(u32, &.{ 0, 1 }, try cfg.physical());
    try std.testing.expectEqualSlices(u32, &.{ 0, 1 }, try cfg.sources());
    cfg.routing.?.physicalChannels = &.{ 1, 2, 3 };
    try std.testing.expectError(error.InvalidPhysicalChannelCount, cfg.validate());
    cfg.routing.?.physicalChannels = null;
    cfg.routing.?.sourceChannelIndices = &.{ 0, 2 };
    try std.testing.expectError(error.InvalidSourceChannel, cfg.validate());
    cfg.routing.?.sourceChannelIndices = &.{ 0, 1 };
    cfg.sourcePolicy = "active";
    try std.testing.expectError(error.InvalidSourcePolicy, cfg.validate());
}

test "manual reload rejects invalid boolean types and stereo convolution keys before preparation" {
    const labels = [_][]const u8{ "L", "R" };
    var pipe = FakeLivePipeline{};
    const pipelines = [_]?*FakeLivePipeline{&pipe};
    const prefix =
        \\{"processing":{"channels":2,"sampleRate":48000,"ceiling":0.89,"releaseMs":50,"lookaheadFrames":48,"master":1,"trim":[1,1],"delayFrames":[0,0],
    ;
    for ([_][]const u8{
        "\"limiter\":0",
        "\"bypass\":\"true\"",
        "\"preserveConvolution\":null",
        "\"mute\":[true,false,true]",
        "\"invert\":[true]",
        "\"eq\":{\"enabled\":1}",
        "\"convolution\":{\"enabled\":1}",
        "\"convolution\":{\"globalFile\":true}",
        "\"convolution\":{\"channelFiles\":[]}",
        "\"convolution\":{\"channelFiles\":{\"L\":false}}",
        "\"convolution\":{\"channelFiles\":{\"Other\":\"C:/other.wav\"}}",
        "\"convolution\":{\"channelFiles\":{\"Ls\":\"C:/other.wav\"}}",
    }, 0..) |field, i| {
        const json = try std.mem.concat(std.testing.allocator, u8, &.{ prefix, field, "}}" });
        defer std.testing.allocator.free(json);
        var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, json, .{});
        defer parsed.deinit();
        try std.testing.expectError(if (i == 11) error.BinauralRequiresStereoDsp else error.InvalidOutputConfig, applyTestLiveOutputReload(&pipelines, parsed.value, &labels, 2, true, .{}));
    }
    try std.testing.expect(pipe.prepares == 0 and pipe.dsp_updates == 0 and pipe.conv_validations == 0);
}

test {
    std.testing.refAllDecls(@import("config_document.zig"));
}

const asioPrefix =
    \\{"bridgeDll":"C:/b","asioDll":"C:/a","driver":"asio:test",
;

test "runtime projection leaves malformed inactive drafts intact in the source" {
    const playback = @import("desktop_playback.zig");
    const a = std.testing.allocator;
    const text =
        \\{"bridgeDll":"C:/b","asioDll":"C:/a","driver":"asio:test","sampleRate":96000,
        \\ "aoip":{"interfaceIp":"192.0.2.10","mac":"xx","futureKey":true},"wasapi":true}
    ;
    var doc = try std.json.parseFromSlice(std.json.Value, a, text, .{});
    defer doc.deinit();
    var runtime = try playback.parseValue(a, doc.value);
    defer runtime.deinit();
    try std.testing.expect(runtime.value.aoip == null and runtime.value.wasapi == null);
    try std.testing.expectEqual(@as(f64, 96000), runtime.value.sampleRate);
    try std.testing.expect(doc.value.object.get("aoip").?.object.contains("futureKey"));
    try doc.value.object.put("outputBackend", .{ .string = "aoip" });
    try std.testing.expectError(error.UnknownField, playback.parseValue(a, doc.value));
    _ = doc.value.object.getPtr("aoip").?.object.swapRemove("futureKey");
    try std.testing.expectError(error.InvalidAoipConfig, playback.parseValue(a, doc.value));
    try doc.value.object.put("outputBackend", .{ .string = "wasapi" });
    try std.testing.expectError(error.UnexpectedToken, playback.parseValue(a, doc.value));
    try std.testing.expectEqualStrings("asio:test", runtime.value.driver);
}

test "backend selection ignores non-ASIO driver fields but keeps shared fields strict" {
    const playback = @import("desktop_playback.zig");
    const a = std.testing.allocator;
    const base =
        \\{"bridgeDll":"C:/b","asioDll":false,"driver":123,"wasapi":true,
        \\ "aoip":{"interfaceIp":"192.0.2.20","mac":"f0d7afd04b1d"},"outputBackend":"aoip"
    ;
    var active = try playback.parse(a, "\xef\xbb\xbf" ++ base ++ "}");
    defer active.deinit();
    try std.testing.expect(active.value.driver.len == 0 and active.value.asioDll.len == 0);
    try std.testing.expectError(error.UnknownField, playback.parse(a, base ++ ",\"future\":1}"));
    try std.testing.expectError(error.DuplicateField, playback.parse(a, base ++ ",\"bridgeDll\":\"C:/c\"}"));
    try std.testing.expectError(error.DuplicateField, playback.parse(a, base ++ ",\"recording\":{\"pcm\":true,\"pcm\":false}}"));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, base ++ ",\"master\":\"1\"}"));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, base ++ ",\"renderer\":[114,111,97,114]}"));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, base ++ ",\"sourceStream\":\"0\"}"));
    try std.testing.expectError(error.InvalidNumber, playback.parse(a, base ++ ",\"sourceStream\":1.5}"));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, "{\"driver\":false}"));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, "{\"outputBackend\":[]}"));
}

test "AoIP and media selectors independently validate only the requested fields" {
    const playback = @import("desktop_playback.zig");
    const a = std.testing.allocator;
    const text = "\xef\xbb\xbf" ++
        \\{"outputBackend":"asio","driver":0,"aoip":{"mac":"bad"},"wasapi":false,"mediaFoundation":{"enabled":true}}
    ;
    try std.testing.expect(!try playback.wantsAoip(a, text));
    try std.testing.expect(try playback.mediaEnabled(a, text));
    try std.testing.expect(try playback.wantsAoip(a, "{\"outputBackend\":\"aoip\",\"mediaFoundation\":1}"));
    try std.testing.expect(!try playback.wantsAoip(a, "{\"driver\":123}"));
    try std.testing.expect(!try playback.mediaEnabled(a, "{\"outputBackend\":false}"));
    try std.testing.expect(!try playback.mediaEnabled(a, "{\"mediaFoundation\":null}"));
    try std.testing.expectError(error.UnknownField, playback.mediaEnabled(a, "{\"mediaFoundation\":{\"typo\":1}}"));
    try std.testing.expectError(error.DuplicateField, playback.mediaEnabled(a, "{\"mediaFoundation\":{\"enabled\":false,\"enabled\":true}}"));
    try std.testing.expectError(error.UnexpectedToken, playback.mediaEnabled(a, "{\"mediaFoundation\":{\"enabled\":\"true\"}}"));
    try std.testing.expectError(error.SyntaxError, playback.mediaEnabled(a, "{\"aoip\":[1,]}"));
    try std.testing.expectError(error.SyntaxError, playback.wantsAoip(a, "{}{}"));
}

test "inactive WASAPI endpoint cannot reject PCM capture on ASIO" {
    var config = valid();
    config.wasapi = wasapi().wasapi;
    config.pcmCapture = .{ .enabled = true, .captureDll = "C:/capture", .ingressDll = "C:/ingress", .inputEndpointId = config.wasapi.?.endpointId };
    try config.validateRuntime();
}

test "ASIO timing is local to ASIO and never masks common or native AoIP values" {
    const parse = @import("desktop_playback.zig").parse;
    const a = std.testing.allocator;
    const aoip =
        \\{"outputBackend":"aoip","bridgeDll":"C:/b","clockSync":1,"bufferFrames":"bad","prebufferFrames":null,
        \\ "aoip":{"interfaceIp":"192.0.2.20","mac":"f0d7afd04b1d","prebufferFrames":
    ;
    var parsed = try parse(a, aoip ++ "800}}");
    defer parsed.deinit();
    try std.testing.expect(parsed.value.clockSync and parsed.value.prebufferFrames == 0 and parsed.value.bufferFrames == 0);
    try std.testing.expectEqual(@as(u32, 800), parsed.value.aoip.?.prebufferFrames);
    try std.testing.expectError(error.InvalidAoipConfig, parse(a, aoip ++ "5000}}"));
    try std.testing.expectError(error.UnexpectedToken, parse(a, aoip ++ "800},\"drainTimeoutMs\":\"1\"}"));
    try std.testing.expectError(error.AoipRequires48000, parse(a, aoip ++ "800},\"sampleRate\":96000}"));
    try std.testing.expectError(error.UnexpectedToken, parse(a, asioPrefix ++ "\"clockSync\":1}"));
    try std.testing.expectError(error.InvalidDesktopPlayback, parse(a, asioPrefix ++ "\"bufferFrames\":65537}"));
    try std.testing.expectError(error.InvalidDesktopPlayback, parse(a, asioPrefix ++ "\"prebufferFrames\":48001}"));
}

test "disabled modules retain presence and controls but ignore their own draft payload" {
    const parse = @import("desktop_playback.zig").parse;
    const a = std.testing.allocator;
    const text = asioPrefix ++
        \\"lsac":{"filterFile":42,"gain":"draft","enabled":false},
        \\"wasapiUpmix":{"modelPath":true}, "pcmCapture":{"sourcePid":"bad",
        \\"browserIdentity":{"leaseMs":false},"routeToOutput":false,"enabled":false},
        \\"binaural":{"headRadiusMm":"draft","mode":"brir","enabled":false}}
    ;
    var parsed = try parse(a, text);
    defer parsed.deinit();
    const config = parsed.value;
    try std.testing.expect(!config.lsac.?.enabled and config.lsac.?.gain == null and config.lsac.?.filterFile == null);
    try std.testing.expect(!config.wasapiUpmix.?.enabled and config.wasapiUpmix.?.modelPath == null);
    try std.testing.expect(!config.pcmCapture.?.enabled and config.pcmCapture.?.sourcePid == 0);
    try std.testing.expect(!config.browserBinding().?.enabled and config.browserBinding().?.leaseMs == 500);
    try std.testing.expect(!config.binaural.?.enabled and config.binaural.?.mode == .hybrid);
    var active = try parse(a, asioPrefix ++
        \\"sourcePolicy":"unified","pcmCapture":{"captureDll":"C:/c","ingressDll":"C:/i",
        \\"browserIdentity":{"enabled":false,"nodeExe":42},"enabled":true}}
    );
    defer active.deinit();
    try std.testing.expect(active.value.pcmCapture.?.enabled and !active.value.browserBinding().?.enabled);
}

test "disabled module projection never hides bad switches, active payload or conflicts" {
    const parse = @import("desktop_playback.zig").parse;
    const a = std.testing.allocator;
    inline for (.{ "pcmCapture", "lsac", "wasapiUpmix", "browserIdentity", "binaural" }, .{ "captureDll", "filterFile", "dllPath", "nodeExe", "sofaFile" }) |module, field| {
        const key = asioPrefix ++ "\"" ++ module ++ "\":";
        try std.testing.expectError(error.UnexpectedToken, parse(a, key ++ "false}"));
        try std.testing.expectError(error.UnexpectedToken, parse(a, key ++ "{\"enabled\":\"false\"}}"));
        try std.testing.expectError(error.UnknownField, parse(a, key ++ "{\"enabld\":true}}"));
        try std.testing.expectError(error.UnknownField, parse(a, key ++ "{\"enabled\":false,\"unknown\":true}}"));
        try std.testing.expectError(error.DuplicateField, parse(a, key ++ "{\"enabled\":false,\"enabled\":true}}"));
        try std.testing.expectError(error.UnexpectedToken, parse(a, key ++ "{\"" ++ field ++ "\":false,\"enabled\":true}}"));
    }
    try std.testing.expectError(error.PcmCaptureDisabled, parse(a, asioPrefix ++ "\"pcmCapture\":{\"routeToOutput\":true}}"));
    try std.testing.expectError(error.UnexpectedToken, parse(a, asioPrefix ++ "\"pcmCapture\":{\"routeToOutput\":0}}"));
    try std.testing.expectError(error.BrowserIdentityRequiresPcm, parse(a, asioPrefix ++ "\"pcmCapture\":{\"browserIdentity\":{\"enabled\":true}}}"));
    try std.testing.expectError(error.ConflictingBrowserIdentityConfig, parse(a, asioPrefix ++ "\"browserIdentity\":{},\"pcmCapture\":{\"browserIdentity\":{}}}"));
    try std.testing.expectError(error.ConflictingLsacConfig, parse(a, asioPrefix ++ "\"lsac\":{},\"notebookFilterFile\":\"C:/f\"}"));
    try std.testing.expectError(error.InvalidBinauralConfig, parse(a, asioPrefix ++ "\"renderer\":\"binaural\",\"binaural\":{\"enabled\":false}}"));
    try std.testing.expectError(error.InvalidBinauralConfig, parse(a, asioPrefix ++ "\"renderer\":\"roar\",\"binaural\":{}}"));
}

test "active integer fields accept integral JSON numbers without a double rounding step" {
    const parse = @import("desktop_playback.zig").parse;
    const a = std.testing.allocator;
    var parsed = try parse(a, asioPrefix ++ "\"sourceStream\":0.0,\"bufferFrames\":1e0,\"drainTimeoutMs\":4.294967295e9}");
    defer parsed.deinit();
    try std.testing.expectEqual(@as(u32, 1), parsed.value.bufferFrames);
    try std.testing.expectEqual(std.math.maxInt(u32), parsed.value.drainTimeoutMs);
    try std.testing.expectError(error.InvalidNumber, parse(a, asioPrefix ++ "\"sourceStream\":1.00000000000000001}"));
    try std.testing.expectError(error.Overflow, parse(a, asioPrefix ++ "\"drainTimeoutMs\":4294967296.0}"));
}

test "ambiguous keys are document errors even inside an opaque draft" {
    const playback = @import("desktop_playback.zig");
    const a = std.testing.allocator;
    const dormant = asioPrefix ++ "\"aoip\":{\"nested\":[{\"port\":0,\"p\\u006frt\":5004}]}}";
    try std.testing.expectError(error.DuplicateField, playback.parse(a, dormant));
    try std.testing.expectError(error.DuplicateField, playback.parse(a, asioPrefix ++ "\"lsac\":{\"enabled\":false,\"limiter\":{\"ceiling\":1,\"ceiling\":2}}}"));
    try std.testing.expectError(error.DuplicateField, playback.parse(a, asioPrefix ++ "\"binaural\":{\"enabled\":false,\"crossfeed\":{\"itdUs\":1,\"itdUs\":2}}}"));
    // A selector does not load or rewrite the document.
    try std.testing.expect(!try playback.wantsAoip(a, dormant));
    try std.testing.expect(!try playback.mediaEnabled(a, dormant));
}

test "parseConfined isolates dormant backend drafts while keeping active paths confined" {
    const dp = @import("desktop_playback.zig");
    const root = "C:\\Program Files\\Merula";
    const dormant_draft =
        \\{"outputBackend":"asio","driver":"asio:test","wasapi":{"dllPath":"C:\\Users\\alice\\draft.dll","endpointId":"unfinished"},"aoip":{"mac":"draft"}}
    ;
    var parsed = try dp.parseConfined(std.testing.allocator, dormant_draft, root);
    defer parsed.deinit();
    try std.testing.expect(parsed.value.wasapi == null and parsed.value.aoip == null);
    try std.testing.expectError(
        error.DuplicateField,
        dp.parseConfined(std.testing.allocator, "{\"outputBackend\":\"asio\",\"driver\":\"asio:test\",\"wasapi\":{\"mode\":\"shared\",\"m\\u006fde\":\"exclusive\"}}", root),
    );
}

test "partial live binaural reload preserves omitted DRR/tilt scalars and gates legacy capability bit 12" {
    const hp = @import("binaural.zig");
    const TlvPipeline = struct {
        pub const ConvolutionSnapshot = FakeLivePipeline.ConvolutionSnapshot;
        pub const PreparedLiveReload = struct {
            pub fn commit(self: *@This()) !void {
                _ = self;
            }
            pub fn discard(self: *@This()) void {
                _ = self;
            }
        };
        const PreparedExt = struct {
            drr_bits: ?u32 = null,
            tilt_bits: ?u32 = null,
        };

        capabilities: u32 = 0x1fff,
        committed_drr_bits: ?u32 = null,
        committed_tilt_bits: ?u32 = null,

        pub fn loadConvolutionSnapshot(self: *@This(), conv: live_dp.ConvolutionConfig, labels: []const []const u8) !ConvolutionSnapshot {
            _ = self;
            _ = labels;
            return .{ .enabled = conv.enabled, .global_file = conv.globalFile };
        }
        pub fn validateLiveConvolution(self: *@This(), snapshot: *const ConvolutionSnapshot) !void {
            _ = self;
            _ = snapshot;
        }
        pub fn prepareLiveReload(
            self: *@This(),
            cfg: @import("output_processing.zig").Config,
            conv_snapshot: ?*const ConvolutionSnapshot,
            headphones: ?LiveHeadphones,
        ) !PreparedLiveReload {
            _ = self;
            _ = cfg;
            _ = conv_snapshot;
            _ = headphones;
            return .{};
        }
        pub fn prepareLiveReloadWithDecay(
            self: *@This(),
            cfg: @import("output_processing.zig").Config,
            conv_snapshot: ?*const ConvolutionSnapshot,
            headphones: ?LiveHeadphones,
            trim: ?f32,
        ) !PreparedLiveReload {
            _ = trim;
            return self.prepareLiveReload(cfg, conv_snapshot, headphones);
        }
        pub fn binauralCapabilities(self: *@This()) !u32 {
            return self.capabilities;
        }
        pub fn prepareBinauralExtension(self: *@This(), entries: []const hp.TlvEntry) !*anyopaque {
            _ = self;
            const ext = try std.testing.allocator.create(PreparedExt);
            ext.* = .{};
            for (entries) |entry| {
                if (entry.len == 4 and entry.payload != null) {
                    const value = std.mem.readInt(u32, entry.payload.?[0..4], .little);
                    if (entry.tag == hp.TlvTags.drr_fr_comp) ext.drr_bits = value;
                    if (entry.tag == hp.TlvTags.preference_tilt) ext.tilt_bits = value;
                }
            }
            return @ptrCast(ext);
        }
        pub fn commitBinauralExtension(self: *@This(), raw: *anyopaque) !void {
            const ext: *PreparedExt = @ptrCast(@alignCast(raw));
            defer std.testing.allocator.destroy(ext);
            self.committed_drr_bits = ext.drr_bits;
            self.committed_tilt_bits = ext.tilt_bits;
        }
        pub fn discardBinauralExtension(self: *@This(), raw: *anyopaque) void {
            _ = self;
            const ext: *PreparedExt = @ptrCast(@alignCast(raw));
            std.testing.allocator.destroy(ext);
        }
    };

    const labels = [_][]const u8{ "L", "R" };
    const partial_req =
        \\{"binaural":{"externalization":0.75},"processing":{
        \\  "channels":2,"sampleRate":48000,"bypass":false,"master":1,"limiter":false,
        \\  "ceiling":0.99,"releaseMs":50,"lookaheadFrames":0,"trim":[1,1],"delayFrames":[0,0]}}
    ;
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, partial_req, .{});
    defer parsed.deinit();

    const active = hp.Settings{ .drrFrComp = 0.65, .preferenceTiltDbPerOct = -0.4 };
    var modern = TlvPipeline{ .capabilities = 0x1fff };
    const modern_pipes = [_]?*TlvPipeline{&modern};
    _ = try applyTestLiveOutputReload(&modern_pipes, parsed.value, &labels, 2, false, active);
    try std.testing.expectEqual(@as(?u32, @bitCast(@as(f32, 0.65))), modern.committed_drr_bits);
    try std.testing.expectEqual(@as(?u32, @bitCast(@as(f32, -0.4))), modern.committed_tilt_bits);

    var legacy = TlvPipeline{ .capabilities = 0xfff };
    const legacy_pipes = [_]?*TlvPipeline{&legacy};
    try std.testing.expectError(
        error.BinauralReloadUnavailable,
        applyTestLiveOutputReload(&legacy_pipes, parsed.value, &labels, 2, false, active),
    );
}
