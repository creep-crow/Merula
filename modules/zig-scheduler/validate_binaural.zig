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

pub fn resolveInspectExecutable(override: ?[]const u8, root: []const u8) ![]u8 {
    if (override) |value| if (value.len != 0) return u.a.dupe(u8, value);
    if (std.process.getEnvVarOwned(u.a, "MERULA_BINAURAL_INSPECT")) |value| {
        if (value.len != 0) return value;
        u.a.free(value);
    } else |_| {}
    if (std.fs.selfExeDirPathAlloc(u.a)) |directory| {
        defer u.a.free(directory);
        const candidate = try u.join(&.{ directory, "merula-binaural-inspect.exe" });
        if (u.exists(candidate)) return candidate;
        u.a.free(candidate);
    } else |_| {}
    const build_candidate = try u.join(&.{ root, "build", "nsp-product", "merula-binaural-inspect.exe" });
    if (u.exists(build_candidate)) return build_candidate;
    u.a.free(build_candidate);
    return u.join(&.{ root, "merula-binaural-inspect.exe" });
}

fn checkAssets(args: []const []const u8, root: []const u8, config_path: []const u8) !void {
    if (!u.flag(args, "--check-assets")) return;
    const executable = try resolveInspectExecutable(u.option(args, "--inspect-executable"), root);
    defer u.a.free(executable);
    var argv = [_][]const u8{ executable, "validate-binaural", "--playback-config", config_path, "", "", "", "" };
    var argc: usize = 4;
    if (u.option(args, "--libraries")) |library_path| {
        argv[4] = "--libraries";
        argv[5] = library_path;
        argc = 6;
    }
    if (std.mem.endsWith(u8, executable, ".cmd") or std.mem.endsWith(u8, executable, ".bat")) {
        argv[0] = "cmd.exe";
        argv[1] = "/c";
        argv[2] = executable;
        argv[3] = "validate-binaural";
        argv[4] = "--playback-config";
        argv[5] = config_path;
        argc = 6;
        if (u.option(args, "--libraries")) |library_path| {
            argv[6] = "--libraries";
            argv[7] = library_path;
            argc = 8;
        }
    }
    const result = std.process.Child.run(.{ .allocator = u.a, .argv = argv[0..argc], .max_output_bytes = 4 * 1024 * 1024 }) catch return error.BinauralAssetCheckFailed;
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
    if (!std.mem.eql(u8, u.string(u.field(value, "renderer")) catch "", "binaural")) return error.InvalidBinauralRenderer;
    const sample_rate = u.field(value, "sampleRate");
    const effective_rate: u64 = if (sample_rate == .null) 48000 else if (sample_rate == .integer and sample_rate.integer >= 0)
        @intCast(sample_rate.integer)
    else if (sample_rate == .float and std.math.isFinite(sample_rate.float) and sample_rate.float >= 0 and
        @floor(sample_rate.float) == sample_rate.float and
        sample_rate.float <= @as(f64, @floatFromInt(std.math.maxInt(u32))))
        @intFromFloat(sample_rate.float)
    else
        return error.InvalidBinauralSampleRate;
    if (!allowedRate(effective_rate)) return error.InvalidBinauralSampleRate;
    const binaural = u.field(value, "binaural");
    if (binaural != .null and binaural != .object) return error.InvalidBinauralConfig;
    if (binaural == .object) {
        const low_latency = u.field(binaural, "lowLatencyMode");
        if (low_latency != .null and !validString(low_latency, &.{ "auto", "standard", "jit" })) return error.InvalidBinauralConfig;
        const sofa_library = u.field(binaural, "sofaLibrary");
        if (sofa_library != .null and sofa_library != .array) return error.InvalidBinauralConfig;
        if (sofa_library == .array) for (sofa_library.array.items) |entry| {
            if (entry != .object) return error.InvalidBinauralConfig;
        };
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
            const fir_file = u.field(calibration, "firFile");
            if (source == .string and !std.mem.eql(u8, source.string, "bypass") and fir_file == .null) return error.InvalidBinauralConfig;
        }
    }
    const parsed = playback.parseConfined(u.a, bytes, root) catch return error.InvalidBinauralConfig;
    defer parsed.deinit();
    const check_assets = u.flag(args, "--check-assets");
    try checkAssets(args, root, path);
    const libraries = u.option(args, "--libraries");
    if (libraries) |library_path| {
        const library_bytes = try u.read(library_path);
        defer u.a.free(library_bytes);
        var library_json = try u.parse(library_bytes);
        defer library_json.deinit();
        const library_value = library_json.value;
        if (library_value != .object or u.field(library_value, "libraries") != .array or
            (u.field(library_value, "revision") != .integer and u.field(library_value, "revision") != .float)) return error.InvalidBinauralLibraries;
        for (u.field(library_value, "libraries").array.items) |entry| {
            if (entry != .object or u.field(entry, "id") != .string) return error.InvalidBinauralLibraries;
        }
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

test "binaural extension validation accepts Track B values" {
    var parsed = try u.parse("{\"renderer\":\"binaural\",\"sampleRate\":48000.0,\"binaural\":{\"lowLatencyMode\":\"jit\",\"sofaLibrary\":[{\"id\":\"room\"}]},\"outputProcessing\":{\"headphoneCalibration\":{\"source\":\"bypass\",\"compensationPolicy\":\"auto\"}}}");
    defer parsed.deinit();
    const sample_rate = u.field(parsed.value, "sampleRate");
    try std.testing.expect(sample_rate == .float);
    try std.testing.expectEqual(@as(u64, 48000), @as(u64, @intFromFloat(sample_rate.float)));
    const raw = try u.json(parsed.value);
    defer u.a.free(raw);
    try std.testing.expect(std.mem.indexOf(u8, raw, "headphoneCalibration") != null);
}

test "binaural rate and extension helpers reject invalid values" {
    try std.testing.expect(allowedRate(44100));
    try std.testing.expect(!allowedRate(32000));
    try std.testing.expect(validString(.{ .string = "model-5128" }, &.{ "bypass", "model-5128", "personal" }));
    try std.testing.expect(!validString(.{ .string = "invalid" }, &.{ "bypass", "model-5128", "personal" }));
}
