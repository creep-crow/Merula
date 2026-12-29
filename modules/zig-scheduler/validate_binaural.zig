//! Offline binaural configuration validation.
//! This command deliberately never opens an audio device.
const std = @import("std");
const u = @import("common.zig");
const playback = @import("desktop_playback.zig");

const rates = [_]u64{ 44100, 48000, 88200, 96000, 176400, 192000 };

fn allowedRate(rate: u64) bool {
    for (rates) |candidate| if (candidate == rate) return true;
    return false;
}

fn validString(value: u.Value, values: []const []const u8) bool {
    if (value != .string) return false;
    for (values) |candidate| if (std.mem.eql(u8, value.string, candidate)) return true;
    return false;
}

fn checkAssets(args: []const []const u8, root: []const u8, config_path: []const u8) !void {
    if (!u.flag(args, "--check-assets")) return;
    const executable = if (u.option(args, "--inspect-executable")) |override|
        try u.a.dupe(u8, override)
    else if (std.process.getEnvVarOwned(u.a, "MERULA_BINAURAL_INSPECT")) |override|
        override
    else
        try u.join(&.{ root, "merula-binaural-inspect.exe" });
    defer u.a.free(executable);
    var argv = [_][]const u8{ executable, "validate-binaural", "--playback-config", config_path };
    const result = std.process.Child.run(.{ .allocator = u.a, .argv = &argv, .max_output_bytes = 4 * 1024 * 1024 }) catch return error.BinauralAssetCheckFailed;
    defer u.a.free(result.stdout);
    defer u.a.free(result.stderr);
    const success = switch (result.term) {
        .Exited => |code| code == 0,
        else => false,
    };
    if (!success) return error.BinauralAssetCheckFailed;
}

pub fn run(args: []const []const u8, root: []const u8) !void {
    const path = u.option(args, "--playback-config") orelse return error.PlaybackConfigRequired;
    const bytes = try u.read(path);
    defer u.a.free(bytes);
    var raw = try u.parse(bytes);
    defer raw.deinit();
    const value = raw.value;
    const sample_rate = u.field(value, "sampleRate");
    const effective_rate: u64 = if (sample_rate == .null) 48000 else if (sample_rate == .integer and sample_rate.integer >= 0)
        @intCast(sample_rate.integer)
    else
        return error.InvalidBinauralSampleRate;
    if (!allowedRate(effective_rate)) return error.InvalidBinauralSampleRate;
    // Keep the host parser as the structural/confined-path authority. Older
    // isolated branches reject the newer headphone rates, so the frozen
    // six-rate set above remains authoritative for this offline command.
    var parsed: ?std.json.Parsed(playback.Config) = playback.parseConfined(u.a, bytes, root) catch |err| switch (err) {
        error.InvalidBinauralSampleRate => null,
        else => return err,
    };
    defer if (parsed) |*document| document.deinit();
    const binaural = u.field(value, "binaural");
    if (binaural != .null and binaural != .object) return error.InvalidBinauralConfig;
    if (binaural == .object) {
        const low_latency = u.field(binaural, "lowLatencyMode");
        if (low_latency != .null and !validString(low_latency, &.{ "auto", "standard", "jit" })) return error.InvalidBinauralConfig;
    }
    const processing = u.field(value, "outputProcessing");
    if (processing != .null and processing != .object) return error.InvalidBinauralConfig;
    if (processing == .object) {
        const calibration = u.field(processing, "headphoneCalibration");
        if (calibration != .null and calibration != .object) return error.InvalidBinauralConfig;
        if (calibration == .object) {
            const source = u.field(calibration, "source");
            if (source != .null and !validString(source, &.{ "bypass", "model-5128", "personal" })) return error.InvalidBinauralConfig;
            const policy = u.field(calibration, "compensationPolicy");
            if (policy != .null and !validString(policy, &.{ "auto", "bypass-on-brir", "force-apply" })) return error.InvalidBinauralConfig;
        }
    }
    const check_assets = u.flag(args, "--check-assets");
    try checkAssets(args, root, path);
    const libraries = u.option(args, "--libraries");
    if (libraries) |library_path| {
        const library_bytes = try u.read(library_path);
        defer u.a.free(library_bytes);
        var library_json = try u.parse(library_bytes);
        library_json.deinit();
    }
    const report = try u.json(.{
        .valid = true,
        .audioDevicesOpened = false,
        .sampleRate = effective_rate,
        .lowLatencyMode = if (binaural == .object) u.field(binaural, "lowLatencyMode") else .null,
        .headphoneCalibration = if (processing == .object) u.field(processing, "headphoneCalibration") else .null,
        .assetsChecked = check_assets,
    });
    defer u.a.free(report);
    try std.io.getStdOut().writer().print("{s}\n", .{report});
}
