//! Offline binaural configuration validation.
//! This command deliberately never opens an audio device.
const std = @import("std");
const u = @import("common.zig");
const binaural = @import("binaural.zig");
const playback = @import("desktop_playback.zig");

const rates = [_]u64{ 44100, 48000, 88200, 96000, 176400, 192000 };

pub const Diagnostic = struct {
    code: []const u8,
    field: ?[]const u8 = null,
    expected: ?[]const u8 = null,
};

fn allowedRate(rate: u64) bool {
    for (rates) |candidate| if (candidate == rate) return true;
    return false;
}

pub fn isHelpRequested(args: []const []const u8) bool {
    for (args) |arg| {
        if (std.mem.eql(u8, arg, "--help") or std.mem.eql(u8, arg, "-h")) return true;
    }
    return false;
}

pub fn writeUsage(writer: anytype) !void {
    try writer.writeAll(
        \\Usage: merula-scheduler.exe validate-binaural --playback-config <path> [options]
        \\
        \\Offline binaural playback configuration validation (never opens an audio device).
        \\
        \\Options:
        \\  --playback-config <path>      Path to playback JSON configuration (required)
        \\  --check-assets                Validate referenced SOFA/BRIR/HpTF assets via merula-binaural-inspect.exe
        \\  --libraries <path>            Optional SOFA libraries manifest JSON to validate
        \\  --inspect-executable <path>   Override path to merula-binaural-inspect.exe
        \\  -h, --help                    Show this help message and exit
        \\
    );
}

pub fn writeDiagnostic(writer: anytype, diag: Diagnostic) !void {
    try std.json.stringify(diag, .{}, writer);
    try writer.writeByte('\n');
}

fn reportDiagnostic(diag: Diagnostic) void {
    writeDiagnostic(std.io.getStdErr().writer(), diag) catch {};
}

pub fn writeInspectorFailure(writer: anytype, stdout: []const u8, stderr: []const u8) void {
    const trimmed_err = std.mem.trimRight(u8, stderr, "\r\n");
    if (trimmed_err.len != 0) {
        writer.print("{s}\n", .{trimmed_err}) catch {};
    }
    const trimmed_out = std.mem.trimRight(u8, stdout, "\r\n");
    if (trimmed_out.len != 0) {
        writer.print("{s}\n", .{trimmed_out}) catch {};
    }
}

pub fn describeValidationError(allocator: std.mem.Allocator, err: anyerror, bytes: []const u8) Diagnostic {
    const code = @errorName(err);
    if (err == error.DuplicateField) return .{ .code = code, .field = null, .expected = "Unique keys in every JSON object" };
    if (err == error.InvalidBinauralSampleRate) return .{ .code = code, .field = "sampleRate", .expected = "44100 | 48000 | 88200 | 96000 | 176400 | 192000" };
    if (err == error.InvalidBinauralRenderer) return .{ .code = code, .field = "renderer", .expected = "binaural" };

    var parsed_cfg: ?std.json.Parsed(playback.Config) = playback.parseProjected(allocator, bytes) catch null;
    if (parsed_cfg == null) {
        const trimmed = if (std.mem.startsWith(u8, bytes, "\xef\xbb\xbf")) bytes[3..] else bytes;
        var raw = std.json.parseFromSlice(std.json.Value, allocator, trimmed, .{}) catch null;
        defer if (raw) |*p| p.deinit();
        if (raw) |p| {
            const raw_binaural = u.field(p.value, "binaural");
            if (raw_binaural != .null) {
                if (binaural.Settings.jsonIssue(raw_binaural)) |issue|
                    return .{ .code = @errorName(issue.err), .field = issue.field, .expected = issue.expected };
            }
            const raw_processing = u.field(p.value, "outputProcessing");
            if (raw_processing != .null and raw_processing != .object) {
                return .{ .code = code, .field = "outputProcessing", .expected = "object or null" };
            }
            if (raw_processing == .object) {
                const raw_calibration = u.field(raw_processing, "headphoneCalibration");
                if (raw_calibration != .null) {
                    if (binaural.HeadphoneCalibration.jsonIssue(raw_calibration)) |issue|
                        return .{ .code = @errorName(issue.err), .field = issue.field, .expected = issue.expected };
                }
            }
        }
    }
    defer if (parsed_cfg) |*p| p.deinit();

    if (err == error.InvalidBinauralConfig or err == error.BinauralBrirRequired or err == error.ExternalTrackerUnavailable or err == error.InvalidDesktopPlaybackPath) {
        if (parsed_cfg) |p| {
            if (p.value.outputProcessing) |processing| if (processing.headphoneCalibration) |calibration| {
                if (calibration.validationIssue()) |issue| if (issue.err == err)
                    return .{ .code = code, .field = issue.field, .expected = issue.expected };
            };
            if (p.value.binaural) |params| {
                if (params.validationIssue(p.value.binauralEnabled())) |issue| {
                    if (issue.err == err) return .{ .code = code, .field = issue.field, .expected = issue.expected };
                }
            }
        }
        if (err != error.InvalidDesktopPlaybackPath) return .{ .code = code, .field = "binaural", .expected = "Valid binaural settings" };
    }
    if (err == error.BinauralConflictsWithLsac) {
        if (parsed_cfg) |p| {
            if (p.value.notebookFilterFile != null) return .{ .code = code, .field = "notebookFilterFile", .expected = "null when renderer is binaural" };
            if (p.value.notebookVirtualBass != null) return .{ .code = code, .field = "notebookVirtualBass", .expected = "null when renderer is binaural" };
        }
        return .{ .code = code, .field = "lsac.enabled", .expected = "false when renderer is binaural" };
    }
    if (err == error.BinauralRequiresStereo) {
        if (parsed_cfg) |p| {
            if (std.mem.eql(u8, p.value.outputBackend, "aoip")) return .{ .code = code, .field = "outputBackend", .expected = "asio | wasapi" };
            if (!std.mem.eql(u8, p.value.outputLayout, "7.1.4")) return .{ .code = code, .field = "outputLayout", .expected = "7.1.4" };
        }
        return .{ .code = code, .field = "channelOrder", .expected = "olr | custom" };
    }
    if (err == error.LoudnessRequiresWasapi) return .{ .code = code, .field = "outputProcessing.loudness", .expected = "null when outputBackend is not wasapi" };
    if (err == error.BinauralRequiresStereoDsp) {
        const field = if (parsed_cfg) |p| p.value.invalidStereoDspField() else null;
        return .{ .code = code, .field = field, .expected = "Only L and R channel entries" };
    }
    return .{ .code = code };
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
    const result = std.process.Child.run(.{ .allocator = u.a, .argv = argv[0..argc], .max_output_bytes = 4 * 1024 * 1024 }) catch |err| {
        std.io.getStdErr().writer().print("Failed to execute binaural inspector '{s}': {s}\n", .{ executable, @errorName(err) }) catch {};
        return error.BinauralAssetCheckFailed;
    };
    defer u.a.free(result.stdout);
    defer u.a.free(result.stderr);
    const success = switch (result.term) {
        .Exited => |code| code == 0,
        else => false,
    };
    if (!success) {
        writeInspectorFailure(std.io.getStdErr().writer(), result.stdout, result.stderr);
        return error.BinauralAssetCheckFailed;
    }
}

pub fn run(args: []const []const u8, root: []const u8) !void {
    if (args.len > 2 and isHelpRequested(args[2..])) {
        try writeUsage(std.io.getStdOut().writer());
        return;
    }
    const path = u.option(args, "--playback-config") orelse {
        writeUsage(std.io.getStdErr().writer()) catch {};
        return error.PlaybackConfigRequired;
    };
    const bytes = try u.read(path);
    defer u.a.free(bytes);
    var raw = try u.parse(bytes);
    defer raw.deinit();
    const value = raw.value;
    if (!std.mem.eql(u8, u.string(u.field(value, "renderer")) catch "", "binaural")) {
        reportDiagnostic(.{ .code = @errorName(error.InvalidBinauralRenderer), .field = "renderer", .expected = "binaural" });
        return error.InvalidBinauralRenderer;
    }
    const sample_rate = u.field(value, "sampleRate");
    const effective_rate: u64 = if (sample_rate == .null) 48000 else if (sample_rate == .integer and sample_rate.integer >= 0)
        @intCast(sample_rate.integer)
    else if (sample_rate == .float and std.math.isFinite(sample_rate.float) and sample_rate.float >= 0 and
        @floor(sample_rate.float) == sample_rate.float and
        sample_rate.float <= @as(f64, @floatFromInt(std.math.maxInt(u32))))
        @intFromFloat(sample_rate.float)
    else {
        reportDiagnostic(.{ .code = @errorName(error.InvalidBinauralSampleRate), .field = "sampleRate", .expected = "44100 | 48000 | 88200 | 96000 | 176400 | 192000" });
        return error.InvalidBinauralSampleRate;
    };
    if (!allowedRate(effective_rate)) {
        reportDiagnostic(.{ .code = @errorName(error.InvalidBinauralSampleRate), .field = "sampleRate", .expected = "44100 | 48000 | 88200 | 96000 | 176400 | 192000" });
        return error.InvalidBinauralSampleRate;
    }
    const binaural_value = u.field(value, "binaural");
    if (binaural_value != .null) {
        if (binaural.Settings.jsonIssue(binaural_value)) |issue| {
            reportDiagnostic(.{ .code = @errorName(issue.err), .field = issue.field, .expected = issue.expected });
            return issue.err;
        }
    }
    const processing = u.field(value, "outputProcessing");
    if (processing != .null and processing != .object) {
        reportDiagnostic(.{ .code = @errorName(error.InvalidBinauralConfig), .field = "outputProcessing", .expected = "object or null" });
        return error.InvalidBinauralConfig;
    }
    if (processing == .object) {
        const calibration = u.field(processing, "headphoneCalibration");
        if (calibration != .null) {
            if (binaural.HeadphoneCalibration.jsonIssue(calibration)) |issue| {
                reportDiagnostic(.{ .code = @errorName(issue.err), .field = issue.field, .expected = issue.expected });
                return issue.err;
            }
        }
    }
    const parsed = playback.parseConfined(u.a, bytes, root) catch |err| {
        reportDiagnostic(describeValidationError(u.a, err, bytes));
        return err;
    };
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
        .lowLatencyMode = if (binaural_value == .object) u.field(binaural_value, "lowLatencyMode") else .null,
        .headphoneCalibration = if (processing == .object) u.field(processing, "headphoneCalibration") else .null,
        .assetsChecked = check_assets,
    });
    defer u.a.free(report);
    try std.io.getStdOut().writer().print("{s}\n", .{report});
}

test "binaural extension validation accepts Track B values" {
    var parsed = try u.parse("{\"renderer\":\"binaural\",\"sampleRate\":48000.0,\"binaural\":{\"lowLatencyMode\":\"jit\",\"sofaLibrary\":[{\"path\":\"C:/fixture/room.sofa\",\"role\":\"room\"}]},\"outputProcessing\":{\"headphoneCalibration\":{\"source\":\"bypass\",\"compensationPolicy\":\"auto\"}}}");
    defer parsed.deinit();
    const sample_rate = u.field(parsed.value, "sampleRate");
    try std.testing.expect(sample_rate == .float);
    try std.testing.expectEqual(@as(u64, 48000), @as(u64, @intFromFloat(sample_rate.float)));
    const raw = try u.json(parsed.value);
    defer u.a.free(raw);
    try std.testing.expect(std.mem.indexOf(u8, raw, "headphoneCalibration") != null);
}

test "binaural rate and help helpers validate inputs and usage flags" {
    try std.testing.expect(allowedRate(44100));
    try std.testing.expect(!allowedRate(32000));
    try std.testing.expect(isHelpRequested(&.{"--help"}));
    try std.testing.expect(isHelpRequested(&.{ "--playback-config", "a.json", "-h" }));
    try std.testing.expect(!isHelpRequested(&.{ "--playback-config", "a.json" }));

    var usage = std.ArrayList(u8).init(std.testing.allocator);
    defer usage.deinit();
    try writeUsage(usage.writer());
    try std.testing.expect(std.mem.indexOf(u8, usage.items, "--playback-config") != null);
    try std.testing.expect(std.mem.indexOf(u8, usage.items, "--check-assets") != null);
    try std.testing.expect(std.mem.indexOf(u8, usage.items, "--libraries") != null);
    try std.testing.expect(std.mem.indexOf(u8, usage.items, "--inspect-executable") != null);
}

test "describeValidationError extracts structured code, field, and expected details" {
    const jit_json = "{\"renderer\":\"binaural\",\"outputBackend\":\"asio\",\"driver\":\"asio:test\",\"binaural\":{\"enabled\":true,\"lowLatencyMode\":\"jit\"}}";
    const jit_diag = describeValidationError(std.testing.allocator, error.InvalidBinauralConfig, jit_json);
    try std.testing.expectEqualStrings("InvalidBinauralConfig", jit_diag.code);
    try std.testing.expectEqualStrings("binaural.lowLatencyMode", jit_diag.field.?);
    try std.testing.expectEqualStrings("auto | standard when headTracking.enabled is false", jit_diag.expected.?);

    const fir_json = "{\"renderer\":\"binaural\",\"outputBackend\":\"asio\",\"driver\":\"asio:test\",\"outputProcessing\":{\"headphoneCalibration\":{\"source\":\"personal\",\"firFile\":\"relative.wav\"}}}";
    const fir_diag = describeValidationError(std.testing.allocator, error.InvalidDesktopPlaybackPath, fir_json);
    try std.testing.expectEqualStrings("InvalidDesktopPlaybackPath", fir_diag.code);
    try std.testing.expectEqualStrings("outputProcessing.headphoneCalibration.firFile", fir_diag.field.?);
    try std.testing.expectEqualStrings("Local absolute .wav FIR file", fir_diag.expected.?);

    const role_json = "{\"renderer\":\"binaural\",\"outputBackend\":\"asio\",\"driver\":\"asio:test\",\"binaural\":{\"enabled\":true,\"sofaLibrary\":[{\"path\":\"C:/fixture/ears.sofa\",\"role\":\"bad\"}]}}";
    const role_diag = describeValidationError(std.testing.allocator, error.InvalidBinauralConfig, role_json);
    try std.testing.expectEqualStrings("InvalidBinauralConfig", role_diag.code);
    try std.testing.expectEqualStrings("binaural.sofaLibrary.role", role_diag.field.?);

    var formatted = std.ArrayList(u8).init(std.testing.allocator);
    defer formatted.deinit();
    try writeDiagnostic(formatted.writer(), jit_diag);
    try std.testing.expect(std.mem.indexOf(u8, formatted.items, "\"code\":\"InvalidBinauralConfig\"") != null);
    try std.testing.expect(std.mem.indexOf(u8, formatted.items, "\"field\":\"binaural.lowLatencyMode\"") != null);
}

test "writeInspectorFailure forwards non-empty stderr and stdout" {
    var out = std.ArrayList(u8).init(std.testing.allocator);
    defer out.deinit();
    writeInspectorFailure(out.writer(), "stdout detail\n", "stderr detail\r\n");
    try std.testing.expect(std.mem.indexOf(u8, out.items, "stderr detail\n") != null);
    try std.testing.expect(std.mem.indexOf(u8, out.items, "stdout detail\n") != null);

    var empty = std.ArrayList(u8).init(std.testing.allocator);
    defer empty.deinit();
    writeInspectorFailure(empty.writer(), "", "\n");
    try std.testing.expectEqual(@as(usize, 0), empty.items.len);
}
