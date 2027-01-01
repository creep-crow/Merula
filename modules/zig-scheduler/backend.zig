// Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const std = @import("std");
const Document = @import("config_document.zig");
const config_file = @import("config_file.zig");
const SocketIO = @import("socket_io.zig").SocketIO;
const http_request = @import("http_request.zig");
const u = @import("common.zig");
const module_guard = @import("module_guard.zig");
const n = @import("native.zig");
const fault_mod = @import("fault.zig");
const output_stream = @import("output_stream.zig");
const SpatialAudio = @import("wasapi_control.zig").SpatialAudio;
const tracker = @import("tracker.zig");
const a = u.a;
const c = u.c;
pub const Config = struct { version: u32 = 1, spatialFormat: []const u8 = "WindowsSonic", fullTiming: bool = false };
pub const SessionScript = enum {
    launch,
    restore,
    query,

    pub fn resolve(script: SessionScript, root: []const u8) ![]u8 {
        const relative: []const u8 = switch (script) {
            .launch => "modules/zig-scheduler/Run-GameTelemetry.ps1",
            .restore => "tools/zig-scheduler/Confirm-EndpointRestore.ps1",
            .query => "modules/pipeline-init/Spatial-Format.ps1",
        };
        const path = try u.join(&.{ root, relative });
        defer a.free(path);
        return module_guard.verifyModulePathWithRoot(a, root, path) catch |err| switch (err) {
            error.ModulePathOpenFailed => return switch (script) {
                .launch => error.SessionScriptUnavailable,
                .restore => error.RestoreScriptUnavailable,
                .query => error.SpatialQueryUnavailable,
            },
            else => return err,
        };
    }
};

pub fn validFormat(format: []const u8) bool {
    return knownFormat(format) != null;
}
fn knownFormat(format: []const u8) ?[]const u8 {
    for ([_][]const u8{ "WindowsSonic", "DTSXForHomeTheater", "DolbyAtmosForHomeTheater", "DolbyAtmosForHeadphones", "DolbyAtmosForSpeakers", "DTSHeadphoneX", "DTSXUltra" }) |name| {
        if (std.mem.eql(u8, format, name)) return name;
    }
    return null;
}

/// Only a missing file gets defaults. The editor and the controller must accept
/// the same complete document. Return a static name independent of parsed JSON.
pub fn parseConfig(bytes: []const u8) !Config {
    const Wire = struct { version: u.Value, spatialFormat: u.Value, fullTiming: bool };
    const json = if (std.mem.startsWith(u8, bytes, "\xef\xbb\xbf")) bytes[3..] else bytes;
    var parsed = try std.json.parseFromSlice(Wire, a, json, .{});
    defer parsed.deinit();
    const config = parsed.value;
    if (config.version != .integer or config.version.integer != 1 or config.spatialFormat != .string) return error.InvalidConfig;
    return .{
        .spatialFormat = knownFormat(config.spatialFormat.string) orelse return error.InvalidConfig,
        .fullTiming = config.fullTiming,
    };
}

fn readConfig(path: []const u8) !Config {
    const bytes = try u.read(path);
    defer a.free(bytes);
    return parseConfig(bytes);
}

test "startup preserves Web revisions and a stale controller cannot overwrite a saved default" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const path = try u.join(&.{ home, "config.json" });
    defer a.free(path);

    var controller = try Controller.init(home, home, "unused", 0, 0);
    try std.testing.expect(!controller.config.fullTiming);
    var patch = try u.parse("{\"spatialFormat\":\"DTSXForHomeTheater\"}");
    defer patch.deinit();
    {
        const editor = try config_file.WriteLock.acquire(path);
        defer editor.release();
        try std.testing.expectError(error.ConfigurationBusy, controller.command("configure", patch.value));
        try u.write(path, "{ \"version\":1, \"spatialFormat\":\"WindowsSonic\", \"fullTiming\":true }\n");
    }
    const saved = try u.read(path);
    defer a.free(saved);
    try config_file.publishIfMissing(path, "{}");
    try std.testing.expectError(error.RevisionConflict, controller.command("configure", patch.value));
    try std.testing.expect(!controller.config.fullTiming);
    var restarted = try Controller.init(home, home, "unused", 0, 0);
    try std.testing.expect(restarted.config.fullTiming);
    const reloaded = try u.read(path);
    defer a.free(reloaded);
    try std.testing.expectEqualStrings(saved, reloaded);
    const response = try restarted.command("configure", patch.value);
    defer a.free(response);
    const after = try readConfig(path);
    try std.testing.expect(after.fullTiming);
    try std.testing.expectEqualStrings("DTSXForHomeTheater", after.spatialFormat);
}

test "staticFile allows query options and rejects double-slash and traversal paths" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const root = try temp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const index_path = try u.join(&.{ root, "build/nsp-product/web/index.html" });
    defer a.free(index_path);
    try u.write(index_path, "<!doctype html><title>Merula</title>");
    const license_path = try u.join(&.{ root, "LICENSE" });
    defer a.free(license_path);
    try u.write(license_path, "GNU GPL v3\n");
    const ok = try staticFile(root, "/?navigation=off");
    defer a.free(ok.body);
    try std.testing.expectEqualStrings("<!doctype html><title>Merula</title>", ok.body);
    const notice = try staticFile(root, "/notices/LICENSE");
    defer a.free(notice.body);
    try std.testing.expectEqualStrings("text/plain; charset=utf-8", notice.mime);
    try std.testing.expectEqualStrings("GNU GPL v3\n", notice.body);
    try std.testing.expectError(error.InvalidPath, staticFile(root, ""));
    try std.testing.expectError(error.InvalidPath, staticFile(root, "//index.html"));
    try std.testing.expectError(error.InvalidPath, staticFile(root, "/../fsa.ini?navigation=off"));
    try std.testing.expectError(error.InvalidPath, staticFile(root, "/notices/README.md"));
    try std.testing.expectError(error.InvalidPath, staticFile(root, "/notices/../fsa.ini"));
    try std.testing.expectError(error.InvalidPath, staticFile(root, "/notices/sub/LICENSE"));
}

test "hot output control writes only route intent and preserves capture session" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "route-test" });
    defer a.free(output);
    var controller = Controller{ .root = home, .home = home, .python = "unused", .port = 0, .telemetryPort = 0, .state = "running", .session = .{ .id = "route-test", .outputDirectory = output, .config = .{}, .ownerPid = 123, .endpoint = "fixture", .orchestratorPid = 456, .playback = .{ .bridgeDll = "C:\\fixture\\bridge.dll", .outputBackend = "aoip", .aoip = .{ .interfaceIp = "192.168.50.1", .masterIp = "192.168.50.2", .mac = "f0d7afd04b1d" } } } };
    var testRequest = try u.parse("{\"ownerPid\":123,\"sessionId\":\"route-test\",\"sourcePolicy\":\"fixed\",\"sourceStream\":1}");
    defer testRequest.deinit();
    const response = try controller.command("select-output", testRequest.value);
    defer a.free(response);
    const path = try u.join(&.{ output, "observed", "output-route-request.json" });
    defer a.free(path);
    var route = try u.load(path);
    defer route.deinit();
    try std.testing.expectEqual(@as(u64, 1), try u.number(u.field(route.value, "sourceStream")));
    try std.testing.expectEqualStrings("running", controller.state);
    try std.testing.expectEqual(@as(u32, 456), controller.session.?.orchestratorPid);
    try std.testing.expectEqual(@as(u32, 0), controller.session.?.playback.?.sourceStream);
    try std.testing.expect(controller.process == null);
    try testRequest.value.object.put("ownerPid", .{ .integer = 124 });
    try std.testing.expectError(error.OwnerConflict, controller.command("select-output", testRequest.value));
    try testRequest.value.object.put("ownerPid", .{ .integer = 123 });
    controller.session.?.playback.?.sourcePolicy = "unified";
    try std.testing.expectError(error.OutputRouteUnavailable, controller.command("select-output", testRequest.value));
}

test "reload-dsp keeps the unified endpoint, acknowledges stereo gain, and isolates transient Solo" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const endpoint = "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}";
    const initial = Playback{
        .driver = "asio:test",
        .asioDll = "C:/fixture/asio.dll",
        .bridgeDll = "C:/fixture/bridge.dll",
        .sourcePolicy = "unified",
        .master = 0.375,
        .pcmCapture = .{ .enabled = true, .inputEndpointId = endpoint, .captureDll = "C:/fixture/cap.dll", .ingressDll = "C:/fixture/ing.dll" },
    };
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{ .id = "gain", .outputDirectory = home, .config = .{}, .ownerPid = 123, .endpoint = endpoint, .playback = initial, .activeConfigurationRevision = "0" ** 64 },
    };
    defer if (controller.playback_owner) |*parsed| parsed.deinit();
    defer controller.clearPendingReloads();
    const request_file = try u.join(&.{ home, "observed", "dsp-reload-request.json" });
    defer a.free(request_file);
    const status = try u.join(&.{ home, "observed", "dsp-reload-status.json" });
    defer a.free(status);
    const Fixture = struct {
        fn submit(target: *Controller, profile: Playback, revision: []const u8, transient: bool) !u64 {
            const bytes = try u.json(.{ .playback = profile, .revision = revision, .preserveConvolution = transient });
            defer a.free(bytes);
            var parsed = try u.parse(bytes);
            defer parsed.deinit();
            a.free(try target.command("reload-dsp", parsed.value));
            return target.session.?.pendingDspRequestRevision.?;
        }
    };
    var saved = initial;
    saved.pcmCapture.?.inputEndpointId = "";
    saved.pcmCapture.?.stereoGainDb = -12.5;
    const first = try Fixture.submit(&controller, saved, "1" ** 64, false);
    var wire = try u.load(request_file);
    defer wire.deinit();
    try std.testing.expect(u.yes(u.field(wire.value, "pcmGainOnly")));
    try std.testing.expectEqual(@as(f64, -12.5), u.field(wire.value, "pcmStereoGainDb").float);
    try std.testing.expect(u.field(wire.value, "processing") == .null);
    try std.testing.expectEqual(@as(f64, 0), controller.session.?.playback.?.pcmStereoGainDb().?);
    try std.testing.expectError(error.DspReloadBusy, Fixture.submit(&controller, saved, "0" ** 64, true));
    try u.writeJson(status, .{ .revision = first, .configRevision = "1" ** 64, .applied = true, .appliedPcmStereoGainDb = -12.5 });
    try controller.tick();
    try std.testing.expectEqualStrings("1" ** 64, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expectEqualStrings(endpoint, controller.session.?.playback.?.pcmCapture.?.inputEndpointId);
    try std.testing.expectEqual(@as(f64, -12.5), controller.session.?.playback.?.pcmStereoGainDb().?);
    saved.pcmCapture.?.stereoGainDb = -48;
    const solo = try Fixture.submit(&controller, saved, "1" ** 64, true);
    var mask = try u.load(request_file);
    defer mask.deinit();
    try std.testing.expect(u.field(mask.value, "pcmStereoGainDb") == .null);
    try std.testing.expect(u.yes(u.field(u.field(mask.value, "processing"), "preserveConvolution")));
    try u.writeJson(status, .{ .revision = solo, .configRevision = "1" ** 64, .applied = true });
    try controller.tick();
    try std.testing.expectEqual(@as(f64, -12.5), controller.session.?.playback.?.pcmStereoGainDb().?);
    saved.master = 0.25;
    const mixed = try Fixture.submit(&controller, saved, "2" ** 64, false);
    var combined = try u.load(request_file);
    defer combined.deinit();
    try std.testing.expectEqual(@as(f64, 0.25), u.field(u.field(combined.value, "processing"), "master").float);
    try std.testing.expectEqual(@as(f64, -48), try u.float(u.field(combined.value, "pcmStereoGainDb")));
    // A legacy host's success for DSP only must not promote a gain it ignored.
    try u.writeJson(status, .{ .revision = mixed, .configRevision = "2" ** 64, .applied = true });
    try controller.tick();
    try std.testing.expect(controller.session.?.dspReloadError != null);
    try std.testing.expectEqualStrings("1" ** 64, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expectEqual(@as(f64, 0.375), controller.session.?.playback.?.master);
    try std.testing.expectEqual(@as(f64, -12.5), controller.session.?.playback.?.pcmStereoGainDb().?);
    // Overlapping fader movements do not rebuild DSP or IRs. Returning to
    // the original target still sends an explicit undo for an in-flight edit.
    saved.master = 0.375;
    const earlier = try Fixture.submit(&controller, saved, "3" ** 64, false);
    saved.pcmCapture.?.stereoGainDb = -12.5;
    const undo = try Fixture.submit(&controller, saved, "4" ** 64, false);
    var latest = try u.load(request_file);
    defer latest.deinit();
    try std.testing.expect(undo > earlier and u.yes(u.field(latest.value, "pcmGainOnly")));
    try std.testing.expectEqual(@as(f64, -12.5), u.field(latest.value, "pcmStereoGainDb").float);
    try u.writeJson(status, .{
        .revision = undo,
        .configRevision = "4" ** 64,
        .applied = false,
        .@"error" = "PcmStereoGainFailed",
        .appliedRevision = earlier,
        .appliedConfigRevision = "3" ** 64,
        .appliedPcmStereoGainDb = -48,
    });
    try controller.tick();
    try std.testing.expectEqualStrings("3" ** 64, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expectEqual(@as(f64, -48), controller.session.?.playback.?.pcmStereoGainDb().?);
    try std.testing.expectEqualStrings("PcmStereoGainFailed", controller.session.?.dspReloadError.?);
    saved.pcmCapture.?.allowPaddedStereo = false;
    try std.testing.expectError(error.RestartRequiredForStructuralChange, Fixture.submit(&controller, saved, "5" ** 64, false));
}

test "reload-dsp separates pending and active revisions across unprocessed, failed, and consecutive saves" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "dsp-test" });
    defer a.free(output);
    const initial_rev = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const initial_playback = Playback{ .bridgeDll = "C:\\fixture\\bridge.dll", .asioDll = "C:\\fixture\\asio.dll", .driver = "asio:{00000000-0000-0000-0000-000000000000}", .master = 1.0 };
    var controller = Controller{ .root = home, .home = home, .python = "unused", .port = 0, .telemetryPort = 0, .state = "running", .session = .{ .id = "dsp-test", .outputDirectory = output, .config = .{}, .ownerPid = 123, .endpoint = "fixture", .orchestratorPid = 456, .playback = initial_playback, .activeConfigurationRevision = initial_rev } };
    defer if (controller.playback_owner) |*parsed| parsed.deinit();
    defer controller.clearPendingReloads();

    const rev1 = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    const rev2 = "1111111122222222333333334444444455555555666666667777777788888888";
    const rev3 = "9999999988888888777777776666666655555555444444443333333322222222";
    const req_path = try u.join(&.{ output, "observed", "dsp-reload-request.json" });
    defer a.free(req_path);
    const ack_path = try u.join(&.{ output, "observed", "dsp-reload-status.json" });
    defer a.free(ack_path);

    // 1. Pipeline has not processed request yet: active revision and playback must stay on initial version.
    var live_req1 = try u.parse("{\"revision\":\"fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210\",\"playback\":{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"asioDll\":\"C:\\\\fixture\\\\asio.dll\",\"driver\":\"asio:{00000000-0000-0000-0000-000000000000}\",\"master\":0.75,\"outputProcessing\":{\"bypass\":false,\"limiter\":{\"enabled\":true,\"ceiling\":0.9,\"releaseMs\":40,\"lookaheadFrames\":120}}}}");
    defer live_req1.deinit();
    const response1 = try controller.command("reload-dsp", live_req1.value);
    defer a.free(response1);
    try std.testing.expectEqualStrings(initial_rev, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expectEqualStrings(rev1, controller.session.?.pendingConfigurationRevision.?);
    try std.testing.expect(controller.session.?.pendingDspRequestRevision != null);
    try std.testing.expect(controller.session.?.dspReloadError == null);
    try std.testing.expectApproxEqAbs(@as(f64, 1.0), controller.session.?.playback.?.master, 1e-9);
    const req1_id = controller.session.?.pendingDspRequestRevision.?;
    {
        var saved_req = try u.load(req_path);
        defer saved_req.deinit();
        try std.testing.expectEqual(req1_id, try u.number(u.field(saved_req.value, "revision")));
        try std.testing.expectEqualStrings(rev1, try u.string(u.field(saved_req.value, "configRevision")));
    }

    // 2. Apply failure (e.g. no DSP pipeline available): must not overwrite active revision or playback.
    try u.writeJson(ack_path, .{
        .revision = req1_id,
        .configRevision = rev1,
        .applied = false,
        .@"error" = "NoDspPipelineAvailable",
        .appliedRevision = @as(?u64, null),
        .appliedConfigRevision = @as(?[]const u8, null),
    });
    const status_after_fail = try controller.status();
    defer a.free(status_after_fail);
    try std.testing.expectEqualStrings(initial_rev, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expect(controller.session.?.pendingConfigurationRevision == null);
    try std.testing.expect(controller.session.?.pendingDspRequestRevision == null);
    try std.testing.expectEqualStrings("NoDspPipelineAvailable", controller.session.?.dspReloadError.?);
    try std.testing.expectApproxEqAbs(@as(f64, 1.0), controller.session.?.playback.?.master, 1e-9);

    // 3. Consecutive saves (V1 then V2 before V1 is confirmed): stale V1 acks must be ignored.
    const resp_v1 = try controller.command("reload-dsp", live_req1.value);
    defer a.free(resp_v1);
    const req_v1_id = controller.session.?.pendingDspRequestRevision.?;
    try std.testing.expect(req_v1_id > req1_id);
    try std.testing.expectEqualStrings(rev1, controller.session.?.pendingConfigurationRevision.?);
    try std.testing.expect(controller.session.?.dspReloadError == null);

    var live_req2 = try u.parse("{\"revision\":\"1111111122222222333333334444444455555555666666667777777788888888\",\"playback\":{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"asioDll\":\"C:\\\\fixture\\\\asio.dll\",\"driver\":\"asio:{00000000-0000-0000-0000-000000000000}\",\"master\":0.5}}");
    defer live_req2.deinit();
    const resp_v2 = try controller.command("reload-dsp", live_req2.value);
    defer a.free(resp_v2);
    const req_v2_id = controller.session.?.pendingDspRequestRevision.?;
    try std.testing.expect(req_v2_id > req_v1_id);
    try std.testing.expectEqualStrings(initial_rev, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expectEqualStrings(rev2, controller.session.?.pendingConfigurationRevision.?);

    // Stale success ack for V1 must not promote V1 or clear V2 pending state.
    try u.writeJson(ack_path, .{
        .revision = req_v1_id,
        .configRevision = rev1,
        .applied = true,
        .@"error" = @as(?[]const u8, null),
        .appliedRevision = req_v1_id,
        .appliedConfigRevision = rev1,
    });
    const status_stale_ok = try controller.status();
    defer a.free(status_stale_ok);
    try std.testing.expectEqualStrings(initial_rev, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expectEqualStrings(rev2, controller.session.?.pendingConfigurationRevision.?);
    try std.testing.expectEqual(req_v2_id, controller.session.?.pendingDspRequestRevision.?);
    try std.testing.expect(controller.session.?.dspReloadError == null);

    // Stale failure ack for V1 must not clear V2 pending state or set dspReloadError.
    try u.writeJson(ack_path, .{
        .revision = req_v1_id,
        .configRevision = rev1,
        .applied = false,
        .@"error" = "OutputDspUpdateFailed",
        .appliedRevision = @as(?u64, null),
        .appliedConfigRevision = @as(?[]const u8, null),
    });
    const status_stale_err = try controller.status();
    defer a.free(status_stale_err);
    try std.testing.expectEqualStrings(initial_rev, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expectEqualStrings(rev2, controller.session.?.pendingConfigurationRevision.?);
    try std.testing.expect(controller.session.?.dspReloadError == null);

    // Matching success ack for V2 promotes V2 to activeConfigurationRevision and playback.
    try u.writeJson(ack_path, .{
        .revision = req_v2_id,
        .configRevision = rev2,
        .applied = true,
        .@"error" = @as(?[]const u8, null),
        .appliedRevision = req_v2_id,
        .appliedConfigRevision = rev2,
    });
    const status_v2_ok = try controller.status();
    defer a.free(status_v2_ok);
    try std.testing.expectEqualStrings(rev2, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expect(controller.session.?.pendingConfigurationRevision == null);
    try std.testing.expect(controller.session.?.pendingDspRequestRevision == null);
    try std.testing.expect(controller.session.?.dspReloadError == null);
    try std.testing.expectApproxEqAbs(@as(f64, 0.5), controller.session.?.playback.?.master, 1e-9);

    // 4. Subsequent V3 failure preserves V2 as active and does not get satisfied by V2's prior ack.
    var live_req3 = try u.parse("{\"revision\":\"9999999988888888777777776666666655555555444444443333333322222222\",\"playback\":{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"asioDll\":\"C:\\\\fixture\\\\asio.dll\",\"driver\":\"asio:{00000000-0000-0000-0000-000000000000}\",\"master\":0.25}}");
    defer live_req3.deinit();
    const resp_v3 = try controller.command("reload-dsp", live_req3.value);
    defer a.free(resp_v3);
    const req_v3_id = controller.session.?.pendingDspRequestRevision.?;
    try std.testing.expect(req_v3_id > req_v2_id);
    try std.testing.expectEqualStrings(rev2, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expectEqualStrings(rev3, controller.session.?.pendingConfigurationRevision.?);

    try u.writeJson(ack_path, .{
        .revision = req_v3_id,
        .configRevision = rev3,
        .applied = false,
        .@"error" = "OutputDspUpdateFailed",
        .appliedRevision = req_v2_id,
        .appliedConfigRevision = rev2,
    });
    const status_v3_fail = try controller.status();
    defer a.free(status_v3_fail);
    try std.testing.expectEqualStrings(rev2, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expect(controller.session.?.pendingConfigurationRevision == null);
    try std.testing.expectEqualStrings("OutputDspUpdateFailed", controller.session.?.dspReloadError.?);
    try std.testing.expectApproxEqAbs(@as(f64, 0.5), controller.session.?.playback.?.master, 1e-9);

    // 5. Structural edit is rejected without modifying active state.
    var structural_req = try u.parse("{\"revision\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"playback\":{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"asioDll\":\"C:\\\\fixture\\\\asio.dll\",\"driver\":\"asio:{11111111-1111-1111-1111-111111111111}\",\"master\":0.75}}");
    defer structural_req.deinit();
    try std.testing.expectError(error.RestartRequiredForStructuralChange, controller.command("reload-dsp", structural_req.value));
    try std.testing.expectEqualStrings(rev2, controller.session.?.activeConfigurationRevision.?);
}

test "new start rejects unavailable LSAC filters before publishing a session" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    var controller = Controller{ .root = home, .home = home, .python = "unused", .port = 0, .telemetryPort = 0 };
    // A syntactically absolute but unusable filename exercises runtime
    // preflight without accessing any real playback file or starting a host.
    var payload = try u.parse(
        \\{"ownerPid":123,"endpoint":"fixture","playback":{"outputBackend":"wasapi","outputLayout":"7.1.4",
        \\ "bridgeDll":"C:/fixture/bridge.dll","lsac":{"enabled":true,"filterFile":"C:/fixture/invalid?.nbf"},
        \\ "wasapi":{"dllPath":"C:/fixture/output.dll","endpointId":"{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}"}}}
    );
    defer payload.deinit();
    try std.testing.expectError(error.LsacFilterUnavailable, controller.command("start-session", payload.value));
    try std.testing.expect(controller.session == null and controller.process == null);
    try std.testing.expectEqualStrings("idle", controller.state);
    try std.testing.expectError(error.FileNotFound, temp.dir.access("session.json", .{}));
}

test "missing orchestrator or failed durable start keeps the stopped session and permits retry" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const prior = Session{
        .id = "prior",
        .outputDirectory = home,
        .config = .{},
        .ownerPid = 41,
        .endpoint = "previous",
        .state = "stopped",
        .activeConfigurationRevision = "1" ** 64,
        .playback = .{ .renderer = "binaural", .sampleRate = 96000 },
    };
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = prior.state,
        .session = prior,
    };
    const generation = controller.hook_proof_generation;
    try controller.save();
    const session_path = try tmp.dir.realpathAlloc(a, "session.json");
    defer a.free(session_path);
    const original = try u.read(session_path);
    defer a.free(original);
    const log = try u.join(&.{ home, "never.log" });
    defer a.free(log);
    for ([_]u32{ 42, 43 }) |owner| {
        const bytes = try u.json(.{ .ownerPid = owner, .endpoint = "next" });
        defer a.free(bytes);
        var payload = try u.parse(bytes);
        defer payload.deinit();
        try std.testing.expectError(error.SessionScriptUnavailable, controller.command("start-session", payload.value));
        const next = Session{ .id = "new", .outputDirectory = home, .config = .{}, .ownerPid = owner, .endpoint = "next" };
        {
            // Simulate a reader that prevents the atomic replacement.
            const reader = try module_guard.openFileNoReparse(a, session_path, module_guard.win.GENERIC_READ, module_guard.win.FILE_SHARE_READ, null, module_guard.win.OPEN_EXISTING, module_guard.win.FILE_ATTRIBUTE_NORMAL, home);
            defer module_guard.closeHandle(reader);
            try std.testing.expectError(error.AtomicReplaceFailed, controller.spawnWithIntent(next, &.{}, log));
        }
        // Empty argv fails synchronously after the durable intent was written.
        try std.testing.expectError(error.ChildSpawn, controller.spawnWithIntent(next, &.{}, log));
        const after = try u.read(session_path);
        defer a.free(after);
        try std.testing.expectEqualStrings(original, after);
        try std.testing.expect(!u.exists(log));
        try std.testing.expectEqualStrings("stopped", controller.state);
        try std.testing.expectEqualStrings(prior.id, controller.session.?.id);
        try std.testing.expectEqual(prior.ownerPid, controller.session.?.ownerPid);
        try std.testing.expectEqualStrings(prior.activeConfigurationRevision.?, controller.session.?.activeConfigurationRevision.?);
        try std.testing.expectEqual(@as(f64, 96000), controller.session.?.playback.?.sampleRate);
        try std.testing.expectEqual(generation, controller.hook_proof_generation);
        try std.testing.expect(controller.process == null and controller.ready_event == null);
    }
}

test "failure before the first child exists leaves no session or persistent lock" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    var controller = try Controller.init(home, home, "unused", 0, 0);
    const path = try u.join(&.{ home, "session.json" });
    defer a.free(path);
    const next = Session{ .id = "first", .outputDirectory = home, .config = .{}, .ownerPid = 42, .endpoint = "next" };
    // An existing directory cannot serve as a child log.
    try tmp.dir.makeDir("blocked.log");
    const log = try u.join(&.{ home, "blocked.log" });
    defer a.free(log);
    try std.testing.expectError(error.ChildLog, controller.spawnWithIntent(next, &.{home}, log));
    try std.testing.expect(!u.exists(path));
    try std.testing.expect(controller.session == null and controller.process == null);
    const restarted = try Controller.init(home, home, "unused", 0, 0);
    try std.testing.expectEqualStrings("idle", restarted.state);
    try std.testing.expect(restarted.session == null);
}

test "reload-dsp retains the actual binaural commit across an overlapping failure and a locked session file" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const req_path = try u.join(&.{ home, "observed", "dsp-reload-request.json" });
    defer a.free(req_path);
    const ack_path = try u.join(&.{ home, "observed", "dsp-reload-status.json" });
    defer a.free(ack_path);
    const session_path = try u.join(&.{ home, "session.json" });
    defer a.free(session_path);
    const initial = Playback{
        .renderer = "binaural",
        .binaural = .{},
        .sampleRate = 96000,
        .bridgeDll = "C:\\fixture\\bridge.dll",
        .asioDll = "C:\\fixture\\asio.dll",
        .driver = "asio:{00000000-0000-0000-0000-000000000000}",
    };
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{ .id = "binaural", .outputDirectory = home, .config = .{}, .ownerPid = 123, .endpoint = "fixture", .playback = initial, .activeConfigurationRevision = "0" ** 64 },
    };
    defer if (controller.playback_owner) |*parsed| parsed.deinit();
    defer controller.clearPendingReloads();
    const submit = struct {
        fn run(target: *Controller, profile: Playback, revision: ?[]const u8) !u64 {
            const bytes = try u.json(.{ .playback = profile, .revision = revision });
            defer a.free(bytes);
            var payload = try u.parse(bytes);
            defer payload.deinit();
            const response = try target.command("reload-dsp", payload.value);
            defer a.free(response);
            return target.session.?.pendingDspRequestRevision.?;
        }
    }.run;

    // Refuse atomic replacement of session.json while still allowing the
    // host to read requests. All request JSON is freed before each tick.
    try tmp.dir.makeDir("session.json");
    var first = initial;
    first.master = 0.5;
    first.binaural.?.mode = .crossfeed;
    first.binaural.?.nearFieldDvf = false;
    first.binaural.?.headRadiusMm = 96;
    first.binaural.?.hoaOrder = 4;
    first.binaural.?.sofaFile = "D:/head.sofa";
    first.binaural.?.brirFile = "D:/room.sofa";
    first.binaural.?.decayTrimS = 0.25;
    var untrimmed = first;
    untrimmed.binaural.?.decayTrimS = null;
    try std.testing.expect(binauralFilesChanged(first, untrimmed));
    const rev1 = "a" ** 64;
    var structural = first;
    structural.binaural.?.decoder = .@"magls-pc";
    try std.testing.expectError(error.RestartRequiredForStructuralChange, submit(&controller, structural, rev1));
    structural = first;
    structural.binaural.?.headTracking = .{ .enabled = true, .source = .opentrack };
    try std.testing.expectError(error.RestartRequiredForStructuralChange, submit(&controller, structural, rev1));
    structural = first;
    structural.sampleRate = 44100;
    try std.testing.expectError(error.RestartRequiredForStructuralChange, submit(&controller, structural, rev1));
    try std.testing.expect(!u.exists(req_path));
    const req1 = try submit(&controller, first, rev1);
    {
        const transient = try u.json(.{ .playback = initial, .revision = rev1, .preserveConvolution = true });
        defer a.free(transient);
        var payload = try u.parse(transient);
        defer payload.deinit();
        try std.testing.expectError(error.DspReloadBusy, controller.command("reload-dsp", payload.value));
        try std.testing.expectEqual(req1, controller.session.?.pendingDspRequestRevision.?);
    }
    {
        var published_request = try u.load(req_path);
        defer published_request.deinit();
        const hp = u.field(published_request.value, "binaural");
        try std.testing.expectEqualStrings("bimagls", try u.string(u.field(hp, "decoder")));
        try std.testing.expectEqual(false, u.field(hp, "nearFieldDvf").bool);
        try std.testing.expectEqual(@as(f64, 0.25), u.field(hp, "decayTrimS").float);
        try std.testing.expectEqual(@as(u64, 4), try u.number(u.field(hp, "hoaOrder")));
        try std.testing.expectEqual(@as(u64, 48000), try u.number(u.field(u.field(published_request.value, "processing"), "sampleRate")));
    }
    try std.testing.expect(controller.reload_save_pending);
    try std.testing.expectEqualStrings(rev1, controller.session.?.pendingConfigurationRevision.?);
    try tmp.dir.deleteDir("session.json");
    try controller.tick();
    try std.testing.expect(!controller.reload_save_pending);
    {
        var saved = try u.load(session_path);
        defer saved.deinit();
        try std.testing.expectEqual(req1, try u.number(u.field(saved.value, "pendingDspRequestRevision")));
    }

    // The intermediate edit reuses the same digest, as transient solo does.
    // Only the first request actually reached the renderer before the failure.
    var intermediate = initial;
    intermediate.master = 0.25;
    const req2 = try submit(&controller, intermediate, rev1);
    var rejected = initial;
    rejected.outputProcessing = .{ .convolution = .{ .enabled = true, .globalFile = "C:\\fixture\\missing.wav" } };
    const req3 = try submit(&controller, rejected, null);
    try std.testing.expect(req1 < req2 and req2 < req3);
    try tmp.dir.deleteFile("session.json");
    try tmp.dir.makeDir("session.json");
    try u.writeJson(ack_path, .{
        .revision = req3,
        .configRevision = controller.session.?.pendingConfigurationRevision,
        .applied = false,
        .@"error" = "OutputConvolutionFileIO",
        .appliedRevision = req1,
        .appliedConfigRevision = rev1,
    });
    try controller.tick();
    try std.testing.expect(controller.reload_save_pending);
    try std.testing.expectEqual(@as(usize, 0), controller.pending_reloads.items.len);
    try std.testing.expectEqualStrings(rev1, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expectEqual(first.master, controller.session.?.playback.?.master);
    try std.testing.expectEqual(first.binaural.?.mode, controller.session.?.playback.?.binaural.?.mode);
    try std.testing.expect(!controller.session.?.playback.?.binaural.?.nearFieldDvf);
    try std.testing.expectEqualStrings("D:/head.sofa", controller.session.?.playback.?.binaural.?.sofaFile.?);
    try std.testing.expectEqualStrings("D:/room.sofa", controller.session.?.playback.?.binaural.?.brirFile.?);
    try std.testing.expect(controller.session.?.playback.?.binaural.?.decayTrimS == 0.25);
    try std.testing.expectEqual(@as(f64, 96000), controller.session.?.playback.?.sampleRate);
    try std.testing.expectEqualStrings("OutputConvolutionFileIO", controller.session.?.dspReloadError.?);
    try std.testing.expect(controller.session.?.pendingDspRequestRevision == null);
    try std.testing.expect(controller.session.?.pendingConfigurationRevision == null);
    try tmp.dir.deleteDir("session.json");
    try controller.tick();
    try std.testing.expect(!controller.reload_save_pending);
    var saved = try u.load(session_path);
    defer saved.deinit();
    try std.testing.expectEqualStrings(rev1, try u.string(u.field(saved.value, "activeConfigurationRevision")));
    try std.testing.expectEqualStrings("crossfeed", try u.string(u.field(u.field(u.field(saved.value, "playback"), "binaural"), "mode")));
    var published = try u.load(req_path);
    defer published.deinit();
    try std.testing.expectEqual(req3, try u.number(u.field(published.value, "revision")));
}

test "reload-dsp bounds unconfirmed snapshots and frees obsolete requests on a delayed acknowledgement" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const req_path = try u.join(&.{ home, "observed", "dsp-reload-request.json" });
    defer a.free(req_path);
    const ack_path = try u.join(&.{ home, "observed", "dsp-reload-status.json" });
    defer a.free(ack_path);
    const profile = Playback{ .bridgeDll = "C:\\fixture\\bridge.dll", .asioDll = "C:\\fixture\\asio.dll", .driver = "asio:fixture" };
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{ .id = "stalled", .outputDirectory = home, .config = .{}, .ownerPid = 123, .endpoint = "fixture", .playback = profile },
    };
    defer controller.clearPendingReloads();
    const revision = "b" ** 64;
    const bytes = try u.json(.{ .playback = profile, .revision = revision });
    defer a.free(bytes);
    var payload = try u.parse(bytes);
    defer payload.deinit();
    for (0..Controller.max_pending_reloads) |_| {
        a.free(try controller.command("reload-dsp", payload.value));
    }
    const newest = controller.session.?.pendingDspRequestRevision.?;
    try std.testing.expectError(error.DspReloadBusy, controller.command("reload-dsp", payload.value));
    var published = try u.load(req_path);
    defer published.deinit();
    try std.testing.expectEqual(newest, try u.number(u.field(published.value, "revision")));
    const previous = controller.pending_reloads.items[Controller.max_pending_reloads - 2].request;
    try u.writeJson(ack_path, .{
        .revision = previous,
        .configRevision = revision,
        .applied = true,
        .appliedRevision = previous,
        .appliedConfigRevision = revision,
    });
    try controller.tick();
    try std.testing.expectEqual(@as(usize, 2), controller.pending_reloads.items.len);
    try std.testing.expectEqual(newest, controller.session.?.pendingDspRequestRevision.?);
    try std.testing.expect(controller.session.?.activeConfigurationRevision == null);
    a.free(try controller.command("reload-dsp", payload.value));
    try std.testing.expect(controller.session.?.pendingDspRequestRevision.? > newest);
}

test "reload-dsp accepts live WASAPI trim and delay updates and rejects structural WASAPI edits" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "wasapi-dsp-test" });
    defer a.free(output);
    const initial_rev = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const updated_rev = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    const initial_trim = [_]f64{ 1.0, 1.0 };
    const initial_delay = [_]u32{ 0, 0 };
    const initial_playback = Playback{
        .bridgeDll = "C:\\fixture\\bridge.dll",
        .outputBackend = "wasapi",
        .outputLayout = "7.1.4",
        .sampleRate = 48000,
        .wasapi = .{
            .dllPath = "C:\\fixture\\NSP.WasapiOutput.dll",
            .endpointId = "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}",
            .mode = "shared",
            .periodFrames = 480,
        },
        .lsac = .{
            .enabled = true,
            .filterFile = "C:\\fixture\\filters.nbf",
            .trim = &initial_trim,
            .delayFrames = &initial_delay,
        },
    };
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{
            .id = "wasapi-dsp-test",
            .outputDirectory = output,
            .config = .{},
            .ownerPid = 123,
            .endpoint = "fixture",
            .orchestratorPid = 456,
            .playback = initial_playback,
            .activeConfigurationRevision = initial_rev,
        },
    };
    defer if (controller.playback_owner) |*parsed| parsed.deinit();
    defer controller.clearPendingReloads();

    var live_req = try u.parse("{\"revision\":\"abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789\",\"playback\":{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"outputBackend\":\"wasapi\",\"outputLayout\":\"7.1.4\",\"sampleRate\":48000,\"wasapi\":{\"dllPath\":\"C:\\\\fixture\\\\NSP.WasapiOutput.dll\",\"endpointId\":\"{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}\",\"mode\":\"shared\",\"periodFrames\":480},\"lsac\":{\"enabled\":true,\"filterFile\":\"C:\\\\fixture\\\\filters.nbf\",\"trim\":[0.95,1.0],\"delayFrames\":[4,2]}}}");
    defer live_req.deinit();
    const response = try controller.command("reload-dsp", live_req.value);
    defer a.free(response);

    const req_path = try u.join(&.{ output, "observed", "dsp-reload-request.json" });
    defer a.free(req_path);
    const req_id = controller.session.?.pendingDspRequestRevision.?;
    {
        var saved_req = try u.load(req_path);
        defer saved_req.deinit();
        const proc = u.field(saved_req.value, "processing");
        try std.testing.expectEqual(@as(u64, 2), try u.number(u.field(proc, "channels")));
        const trim = u.field(proc, "trim").array.items;
        try std.testing.expectEqual(@as(usize, 2), trim.len);
        try std.testing.expectApproxEqAbs(@as(f64, 0.95), trim[0].float, 1e-9);
        try std.testing.expectApproxEqAbs(@as(f64, 1.0), trim[1].float, 1e-9);
        const delay = u.field(proc, "delayFrames").array.items;
        try std.testing.expectEqual(@as(usize, 2), delay.len);
        try std.testing.expectEqual(@as(i64, 4), delay[0].integer);
        try std.testing.expectEqual(@as(i64, 2), delay[1].integer);
    }

    const ack_path = try u.join(&.{ output, "observed", "dsp-reload-status.json" });
    defer a.free(ack_path);
    try u.writeJson(ack_path, .{
        .revision = req_id,
        .configRevision = updated_rev,
        .applied = true,
        .@"error" = @as(?[]const u8, null),
        .appliedRevision = req_id,
        .appliedConfigRevision = updated_rev,
    });
    const status_after = try controller.status();
    defer a.free(status_after);
    try std.testing.expectEqualStrings(updated_rev, controller.session.?.activeConfigurationRevision.?);
    try std.testing.expect(controller.session.?.pendingConfigurationRevision == null);

    // Structural WASAPI edits must still be rejected.
    var structural_endpoint = try u.parse("{\"revision\":\"1111111111111111111111111111111111111111111111111111111111111111\",\"playback\":{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"outputBackend\":\"wasapi\",\"outputLayout\":\"7.1.4\",\"sampleRate\":48000,\"wasapi\":{\"dllPath\":\"C:\\\\fixture\\\\NSP.WasapiOutput.dll\",\"endpointId\":\"{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}\",\"mode\":\"shared\",\"periodFrames\":480},\"lsac\":{\"enabled\":true,\"filterFile\":\"C:\\\\fixture\\\\filters.nbf\",\"trim\":[0.95,1.0],\"delayFrames\":[4,2]}}}");
    defer structural_endpoint.deinit();
    try std.testing.expectError(error.RestartRequiredForStructuralChange, controller.command("reload-dsp", structural_endpoint.value));

    var structural_mode = try u.parse("{\"revision\":\"2222222222222222222222222222222222222222222222222222222222222222\",\"playback\":{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"outputBackend\":\"wasapi\",\"outputLayout\":\"7.1.4\",\"sampleRate\":48000,\"wasapi\":{\"dllPath\":\"C:\\\\fixture\\\\NSP.WasapiOutput.dll\",\"endpointId\":\"{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}\",\"mode\":\"exclusive\",\"periodFrames\":480},\"lsac\":{\"enabled\":true,\"filterFile\":\"C:\\\\fixture\\\\filters.nbf\",\"trim\":[0.95,1.0],\"delayFrames\":[4,2]}}}");
    defer structural_mode.deinit();
    try std.testing.expectError(error.RestartRequiredForStructuralChange, controller.command("reload-dsp", structural_mode.value));

    var structural_filter = try u.parse("{\"revision\":\"3333333333333333333333333333333333333333333333333333333333333333\",\"playback\":{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"outputBackend\":\"wasapi\",\"outputLayout\":\"7.1.4\",\"sampleRate\":48000,\"wasapi\":{\"dllPath\":\"C:\\\\fixture\\\\NSP.WasapiOutput.dll\",\"endpointId\":\"{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}\",\"mode\":\"shared\",\"periodFrames\":480},\"lsac\":{\"enabled\":true,\"filterFile\":\"C:\\\\fixture\\\\other.nbf\",\"trim\":[0.95,1.0],\"delayFrames\":[4,2]}}}");
    defer structural_filter.deinit();
    try std.testing.expectError(error.RestartRequiredForStructuralChange, controller.command("reload-dsp", structural_filter.value));
}

test "reload-dsp propagates preserveConvolution for transient mask-only reloads while keeping legacy preset bypass" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "session-out" });
    defer a.free(output);
    const observed = try u.join(&.{ output, "observed" });
    defer a.free(observed);
    try std.fs.cwd().makePath(observed);

    var initial_owner = try @import("desktop_playback.zig").parse(a, "{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"asioDll\":\"C:\\\\fixture\\\\asio.dll\",\"driver\":\"asio:{00000000-0000-0000-0000-000000000000}\",\"outputLayout\":\"7.1.4\",\"sampleRate\":48000,\"outputProcessing\":{\"mute\":[false,false,false,false,false,false,false,false,false,false,false,false],\"convolution\":{\"enabled\":true,\"gainDb\":0.0,\"globalFile\":\"C:\\\\fixture\\\\room.wav\"}}}");
    defer initial_owner.deinit();

    const initial_rev = "1111111111111111111111111111111111111111111111111111111111111111";
    const legacy_rev = "2222222222222222222222222222222222222222222222222222222222222222";
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{
            .id = "sess-conv-preserve",
            .outputDirectory = output,
            .config = .{},
            .ownerPid = 4242,
            .endpoint = "fixture",
            .orchestratorPid = 456,
            .playback = initial_owner.value,
            .activeConfigurationRevision = initial_rev,
        },
    };
    defer if (controller.playback_owner) |*parsed| parsed.deinit();
    defer controller.clearPendingReloads();

    const req_path = try u.join(&.{ output, "observed", "dsp-reload-request.json" });
    defer a.free(req_path);

    // 1. Transient Solo/Clear reload with preserveConvolution=true must omit IR payload and set preserveConvolution=true.
    var transient_req = try u.parse("{\"revision\":\"1111111111111111111111111111111111111111111111111111111111111111\",\"preserveConvolution\":true,\"playback\":{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"asioDll\":\"C:\\\\fixture\\\\asio.dll\",\"driver\":\"asio:{00000000-0000-0000-0000-000000000000}\",\"outputLayout\":\"7.1.4\",\"sampleRate\":48000,\"outputProcessing\":{\"mute\":[false,true,true,true,true,true,true,true,true,true,true,true],\"convolution\":{\"enabled\":true,\"gainDb\":0.0,\"globalFile\":\"C:\\\\fixture\\\\room.wav\"}}}}");
    defer transient_req.deinit();
    const resp1 = try controller.command("reload-dsp", transient_req.value);
    defer a.free(resp1);
    {
        var saved = try u.load(req_path);
        defer saved.deinit();
        const proc = u.field(saved.value, "processing");
        try std.testing.expect(u.yes(u.field(proc, "preserveConvolution")));
        try std.testing.expect(u.field(proc, "convolution") == .null);
    }

    // 2. Persistent legacy preset without convolution must set preserveConvolution=false so desktop_playback applies bypass.
    var legacy_req = try u.parse("{\"revision\":\"2222222222222222222222222222222222222222222222222222222222222222\",\"playback\":{\"bridgeDll\":\"C:\\\\fixture\\\\bridge.dll\",\"asioDll\":\"C:\\\\fixture\\\\asio.dll\",\"driver\":\"asio:{00000000-0000-0000-0000-000000000000}\",\"outputLayout\":\"7.1.4\",\"sampleRate\":48000,\"outputProcessing\":{\"mute\":[false,false,false,false,false,false,false,false,false,false,false,false]}}}");
    defer legacy_req.deinit();
    const resp2 = try controller.command("reload-dsp", legacy_req.value);
    defer a.free(resp2);
    {
        var saved = try u.load(req_path);
        defer saved.deinit();
        const proc = u.field(saved.value, "processing");
        try std.testing.expect(!u.yes(u.field(proc, "preserveConvolution")));
        try std.testing.expect(u.field(proc, "convolution") == .null);
        try std.testing.expectEqualStrings(legacy_rev, try u.string(u.field(saved.value, "configRevision")));
    }
}

test "head-recenter belongs to a live tracked headphone session and requires a matching fresh source" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.makePath("observed");
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const report = try u.join(&.{ home, "observed", "telemetry-routing.json" });
    defer a.free(report);
    const target = try u.join(&.{ home, "observed", "head-recenter-request.json" });
    defer a.free(target);
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{
            .id = "head-fixture",
            .ownerPid = 99,
            .outputDirectory = home,
            .config = .{},
            .endpoint = "fixture",
            .playback = .{ .renderer = "binaural", .binaural = .{ .headTracking = .{ .enabled = true, .source = .opentrack } } },
        },
    };
    var recenter_request = try u.parse("{\"sessionId\":\"head-fixture\"}");
    defer recenter_request.deinit();
    var wrong = try u.parse("{\"sessionId\":\"old-session\"}");
    defer wrong.deinit();
    try std.testing.expect(isWebAllowedAction("head-recenter"));
    try std.testing.expectError(error.OwnerConflict, controller.command("head-recenter", wrong.value));
    try std.testing.expectError(error.TrackerUnavailable, controller.command("head-recenter", recenter_request.value));
    const sample = .{ .source = "opentrack", .fresh = true, .fault = null, .ageUs = 3800 };
    try u.writeJson(report, .{ .headTracking = .{ .source = "opentrack", .fresh = false, .fault = "socket", .faultDetail = "udpPortInUse", .ageUs = null } });
    const faulted_status = controller.session.?.withOutputStatus(true).headTrackingStatus.?;
    try std.testing.expect(!faulted_status.fresh);
    try std.testing.expectEqual(tracker.FaultDetail.udpPortInUse, faulted_status.faultDetail.?);
    try u.writeJson(report, .{ .headTracking = .{ .source = "opentrack", .fresh = false, .fault = "stale", .ageUs = 200_000 } });
    try std.testing.expectError(error.TrackerUnavailable, controller.command("head-recenter", recenter_request.value));
    try u.writeJson(report, .{ .headTracking = sample });
    const playback = &controller.session.?.playback.?;
    playback.binaural.?.mode = .crossfeed;
    try std.testing.expectError(error.TrackerCrossfeedFixed, controller.command("head-recenter", recenter_request.value));
    playback.binaural.?.mode = .hybrid;
    playback.renderer = "roar";
    try std.testing.expectError(error.TrackerUnavailable, controller.command("head-recenter", recenter_request.value));
    playback.renderer = "binaural";
    playback.binaural.?.headTracking.enabled = false;
    try std.testing.expectError(error.TrackerUnavailable, controller.command("head-recenter", recenter_request.value));
    playback.binaural.?.headTracking.enabled = true;
    playback.binaural.?.headTracking.source = .osc;
    try std.testing.expectError(error.TrackerUnavailable, controller.command("head-recenter", recenter_request.value));
    playback.binaural.?.headTracking.source = .opentrack;
    try std.testing.expect(!u.exists(target));
    const result = try controller.command("head-recenter", recenter_request.value);
    defer a.free(result);
    var queued = try u.parse(result);
    defer queued.deinit();
    try std.testing.expect(u.yes(u.field(queued.value, "queued")));
    const revision = try u.number(u.field(queued.value, "revisionUs"));
    var intent = try u.load(target);
    defer intent.deinit();
    try std.testing.expectEqual(revision, try u.number(u.field(intent.value, "revisionUs")));
    try std.testing.expect(controller.session.?.withOutputStatus(true).headTrackingStatus.?.recenteredUs == null);
    try u.writeJson(report, .{ .headTracking = sample, .recenteredUs = revision });
    try std.testing.expectEqual(revision, controller.session.?.withOutputStatus(true).headTrackingStatus.?.recenteredUs.?);
    try std.testing.expect(controller.session.?.withOutputStatus(false).headTrackingStatus == null);
    controller.state = "idle";
    try std.testing.expectError(error.SessionNotRunning, controller.command("head-recenter", recenter_request.value));
}

test "test-signal-stop awaits matching host revision across delayed ack, host apply failure, retry, and session absence" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "ts-stop-test" });
    defer a.free(output);
    const initial_playback = Playback{ .bridgeDll = "C:\\fixture\\bridge.dll", .asioDll = "C:\\fixture\\asio.dll", .driver = "asio:{00000000-0000-0000-0000-000000000000}", .master = 1.0 };
    var controller = Controller{ .root = home, .home = home, .python = "unused", .port = 0, .telemetryPort = 0, .state = "running", .session = .{ .id = "ts-stop-test", .outputDirectory = output, .config = .{}, .ownerPid = 123, .endpoint = "fixture", .orchestratorPid = 456, .playback = initial_playback } };

    const req_path = try u.join(&.{ output, "observed", "test-signal-request.json" });
    defer a.free(req_path);
    const status_path = try u.join(&.{ output, "observed", "test-signal-status.json" });
    defer a.free(status_path);

    var start_req = try u.parse("{\"waveform\":\"pink\",\"channel\":0,\"frequencyHz\":1000,\"levelDbfs\":-20}");
    defer start_req.deinit();
    var empty_obj = try u.parse("{}");
    defer empty_obj.deinit();

    // 1. Start test signal and confirm host start status.
    const start_reply = try controller.command("test-signal-start", start_req.value);
    defer a.free(start_reply);
    const rev_start_1 = controller.test_signal_revision;
    try std.testing.expect(rev_start_1 > 0);
    try u.writeJson(status_path, .{
        .revision = rev_start_1,
        .active = true,
        .waveform = "pink",
        .channel = @as(u32, 0),
        .frequencyHz = @as(f64, 1000.0),
        .levelDbfs = @as(f64, -20.0),
        .remainingMs = @as(u64, 58000),
        .@"error" = @as(?[]const u8, null),
    });

    // 2. Successful stop request write followed by delayed host acknowledgement:
    //    controller must NOT report inactive while host status still has stale rev_start_1.
    const stop_reply_1 = try controller.command("test-signal-stop", empty_obj.value);
    defer a.free(stop_reply_1);
    const rev_stop_1 = controller.test_signal_revision;
    try std.testing.expect(rev_stop_1 > rev_start_1);
    {
        var req_file = try u.load(req_path);
        defer req_file.deinit();
        try std.testing.expectEqual(rev_stop_1, try u.number(u.field(req_file.value, "revision")));
        try std.testing.expect(!u.yes(u.field(req_file.value, "active")));
    }
    {
        var parsed = try u.parse(stop_reply_1);
        defer parsed.deinit();
        try std.testing.expect(u.yes(u.field(parsed.value, "active")));
        try std.testing.expect(u.yes(u.field(parsed.value, "stopPending")));
        try std.testing.expect(u.field(parsed.value, "error") == .null);
    }
    const status_before_ack = try controller.command("test-signal-status", empty_obj.value);
    defer a.free(status_before_ack);
    {
        var parsed = try u.parse(status_before_ack);
        defer parsed.deinit();
        try std.testing.expect(u.yes(u.field(parsed.value, "active")));
        try std.testing.expect(u.yes(u.field(parsed.value, "stopPending")));
    }
    // Host eventually acknowledges rev_stop_1 as inactive -> confirmed silent.
    try u.writeJson(status_path, .{
        .revision = rev_stop_1,
        .active = false,
        .waveform = "pink",
        .channel = @as(u32, 0),
        .frequencyHz = @as(f64, 1000.0),
        .levelDbfs = @as(f64, -20.0),
        .remainingMs = @as(u64, 0),
        .@"error" = @as(?[]const u8, null),
    });
    const status_after_ack = try controller.command("test-signal-status", empty_obj.value);
    defer a.free(status_after_ack);
    {
        var parsed = try u.parse(status_after_ack);
        defer parsed.deinit();
        try std.testing.expect(!u.yes(u.field(parsed.value, "active")));
        try std.testing.expect(!u.yes(u.field(parsed.value, "stopPending")));
        try std.testing.expect(u.field(parsed.value, "error") == .null);
    }

    // 3. Successful stop request write followed by host apply failure (active=true + error):
    //    status must NOT be masked as inactive, and retry Stop must be able to confirm silence.
    const start_reply_2 = try controller.command("test-signal-start", start_req.value);
    defer a.free(start_reply_2);
    const stop_reply_2 = try controller.command("test-signal-stop", empty_obj.value);
    defer a.free(stop_reply_2);
    const rev_stop_2 = controller.test_signal_revision;
    try u.writeJson(status_path, .{
        .revision = rev_stop_2,
        .active = true,
        .waveform = "pink",
        .channel = @as(u32, 0),
        .frequencyHz = @as(f64, 1000.0),
        .levelDbfs = @as(f64, -20.0),
        .remainingMs = @as(u64, 55000),
        .@"error" = "TestSignalUpdateFailed",
    });
    const status_after_fail = try controller.command("test-signal-status", empty_obj.value);
    defer a.free(status_after_fail);
    {
        var parsed = try u.parse(status_after_fail);
        defer parsed.deinit();
        try std.testing.expect(u.yes(u.field(parsed.value, "active")));
        try std.testing.expect(!u.yes(u.field(parsed.value, "stopPending")));
        try std.testing.expect((try u.number(u.field(parsed.value, "remainingSeconds"))) > 0);
        try std.testing.expectEqualStrings("TestSignalUpdateFailed", try u.string(u.field(parsed.value, "error")));
    }
    // Retry Stop writes a higher revision and confirms silence once host applies it.
    const stop_reply_3 = try controller.command("test-signal-stop", empty_obj.value);
    defer a.free(stop_reply_3);
    const rev_stop_3 = controller.test_signal_revision;
    try std.testing.expect(rev_stop_3 > rev_stop_2);
    try u.writeJson(status_path, .{
        .revision = rev_stop_3,
        .active = false,
        .waveform = "pink",
        .channel = @as(u32, 0),
        .frequencyHz = @as(f64, 1000.0),
        .levelDbfs = @as(f64, -20.0),
        .remainingMs = @as(u64, 0),
        .@"error" = @as(?[]const u8, null),
    });
    const status_after_retry = try controller.command("test-signal-status", empty_obj.value);
    defer a.free(status_after_retry);
    {
        var parsed = try u.parse(status_after_retry);
        defer parsed.deinit();
        try std.testing.expect(!u.yes(u.field(parsed.value, "active")));
        try std.testing.expect(!u.yes(u.field(parsed.value, "stopPending")));
        try std.testing.expect(u.field(parsed.value, "error") == .null);
    }

    // 4. Confirmed session absence clears pending stop immediately.
    const start_reply_3 = try controller.command("test-signal-start", start_req.value);
    defer a.free(start_reply_3);
    const stop_reply_4 = try controller.command("test-signal-stop", empty_obj.value);
    defer a.free(stop_reply_4);
    try std.testing.expect(controller.test_signal_pending_stop_revision != null);
    controller.state = "stopped";
    const status_after_session_stop = try controller.command("test-signal-status", empty_obj.value);
    defer a.free(status_after_session_stop);
    {
        var parsed = try u.parse(status_after_session_stop);
        defer parsed.deinit();
        try std.testing.expect(!u.yes(u.field(parsed.value, "active")));
        try std.testing.expect(!u.yes(u.field(parsed.value, "running")));
        try std.testing.expect(!u.yes(u.field(parsed.value, "stopPending")));
    }
}

test "test-signal-start rejects when global DSP bypass is active and keeps stop until host confirms bypass" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "ts-bypass-test" });
    defer a.free(output);

    const bypassed_playback = Playback{ .bridgeDll = "C:\\fixture\\bridge.dll", .asioDll = "C:\\fixture\\asio.dll", .driver = "asio:{00000000-0000-0000-0000-000000000000}", .master = 1.0, .outputProcessing = .{ .bypass = true } };

    var controller = Controller{ .root = home, .home = home, .python = "unused", .port = 0, .telemetryPort = 0, .state = "running", .session = .{ .id = "ts-bypass-test", .outputDirectory = output, .config = .{}, .ownerPid = 123, .endpoint = "fixture", .orchestratorPid = 456, .playback = bypassed_playback } };

    var start_req = try u.parse("{\"waveform\":\"sine\",\"channel\":2,\"frequencyHz\":1000,\"levelDbfs\":-20}");
    defer start_req.deinit();
    try std.testing.expectError(error.TestSignalBlockedByBypass, controller.command("test-signal-start", start_req.value));
}

const Playback = @import("desktop_playback.zig").Config;

pub fn sha256Hex(bytes: []const u8) [64]u8 {
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(bytes, &digest, .{});
    return std.fmt.bytesToHex(digest, .lower);
}

fn validRevisionHex(rev: []const u8) bool {
    if (rev.len != 64) return false;
    for (rev) |ch| {
        if (!std.ascii.isHex(ch)) return false;
    }
    return true;
}

fn stripLiveDsp(cfg: Playback) Playback {
    var copy = cfg;
    copy.master = 1;
    if (copy.pcmCapture) |*pcm| {
        pcm.stereoGainDb = 0;
        // Unified input follows the session endpoint. The saved document
        // often omits the endpoint that was resolved on start.
        if (std.mem.eql(u8, copy.sourcePolicy, "unified")) pcm.inputEndpointId = "";
    }
    if (copy.binauralEnabled()) {
        const settings = copy.binaural orelse @import("binaural.zig").Settings{};
        // SOFA and BRIR assets are prepared and swapped by the renderer on a
        // live reload. Exclude their paths from the structural comparison.
        // Decoder and tracker changes still require a new session.
        copy.binaural = .{ .headTracking = settings.headTracking, .decoder = settings.decoder };
    }
    if (copy.outputProcessing) |op| {
        copy.outputProcessing = if (op.loudness != null) .{ .loudness = op.loudness } else null;
    }
    if (copy.lsac) |*lsac| {
        lsac.gain = null;
        lsac.limiter = null;
        lsac.trim = null;
        lsac.delayFrames = null;
        lsac.mute = null;
        lsac.invert = null;
    }
    return copy;
}

pub fn normalizedStructuralJson(allocator: std.mem.Allocator, cfg: Playback) ![]u8 {
    return std.json.stringifyAlloc(allocator, stripLiveDsp(cfg), .{});
}

pub fn onlyLiveDspChanged(a_cfg: Playback, b_cfg: Playback) !bool {
    const norm_a = try normalizedStructuralJson(a, a_cfg);
    defer a.free(norm_a);
    const norm_b = try normalizedStructuralJson(a, b_cfg);
    defer a.free(norm_b);
    return std.mem.eql(u8, norm_a, norm_b);
}

pub fn binauralFilesChanged(active: Playback, next: Playback) bool {
    if (!active.binauralEnabled() or !next.binauralEnabled()) return false;
    const Binaural = @import("binaural.zig").Settings;
    const files_changed = !@import("desktop_playback.zig").sameBinauralFiles(active.binaural orelse Binaural{}, next.binaural orelse Binaural{});
    const old_calibration = if (active.outputProcessing) |processing| processing.headphoneCalibration else null;
    const new_calibration = if (next.outputProcessing) |processing| processing.headphoneCalibration else null;
    return files_changed or !@import("desktop_playback.zig").sameHeadphoneCalibration(old_calibration, new_calibration);
}

fn unchangedExceptPcmGain(active: Playback, next: Playback) !bool {
    var copy = next;
    if (copy.pcmCapture) |*capture| capture.stereoGainDb = active.pcmStereoGainDb() orelse 0;
    const first = try u.json(active);
    defer a.free(first);
    const second = try u.json(copy);
    defer a.free(second);
    return std.mem.eql(u8, first, second);
}

const TrackingStatus = struct {
    fresh: bool,
    fault: ?enum { noData, socket, device, publish, stale },
    faultDetail: ?tracker.FaultDetail = null,
    recenteredUs: ?u64,
};

const observation_max_age_ms: u32 = 1500;

const OutputMetrics = struct {
    spatialAudio: ?SpatialAudio = null,
    rendererDelayFrames: ?u32 = null,
    rendererDelayMs: ?f64 = null,
    resamplerLookaheadSourceFrames: ?u32 = null,
    resamplerLookaheadMs: ?f64 = null,
    deviceSampleRate: ?f64 = null,
    deviceRateMismatch: ?bool = null,
    deviceBufferFrames: ?u32 = null,
    deviceBufferMs: ?f64 = null,

    fn applyTo(self: OutputMetrics, obs: *OutputObservation) void {
        obs.spatialAudio = self.spatialAudio;
        obs.rendererDelayFrames = self.rendererDelayFrames;
        obs.rendererDelayMs = self.rendererDelayMs;
        obs.resamplerLookaheadSourceFrames = self.resamplerLookaheadSourceFrames;
        obs.resamplerLookaheadMs = self.resamplerLookaheadMs;
        obs.deviceSampleRate = self.deviceSampleRate;
        obs.deviceRateMismatch = self.deviceRateMismatch;
        obs.deviceBufferFrames = self.deviceBufferFrames;
        obs.deviceBufferMs = self.deviceBufferMs;
    }
};

const OutputObservation = struct {
    headTrackingStatus: ?TrackingStatus = null,
    spatialAudio: ?SpatialAudio = null,
    rendererDelayFrames: ?u32 = null,
    rendererDelayMs: ?f64 = null,
    resamplerLookaheadSourceFrames: ?u32 = null,
    resamplerLookaheadMs: ?f64 = null,
    deviceSampleRate: ?f64 = null,
    deviceRateMismatch: ?bool = null,
    deviceBufferFrames: ?u32 = null,
    deviceBufferMs: ?f64 = null,
};

const OutputObservationTarget = struct {
    const OutputBackendKind = enum { none, wasapi, asio };

    generation: u64,
    session_id: []u8,
    output_directory: []u8,
    tracking_source: ?@import("binaural.zig").Tracker = null,
    output_backend: OutputBackendKind = .none,
    binaural_enabled: bool = false,
    sample_rate: f64 = 0,
    requested_device_sample_rate: ?f64 = null,
    wasapi_endpoint_id: ?[]u8 = null,
    wasapi_mode: ?[]u8 = null,

    fn deinit(self: *OutputObservationTarget) void {
        a.free(self.session_id);
        a.free(self.output_directory);
        if (self.wasapi_endpoint_id) |id| a.free(id);
        if (self.wasapi_mode) |mode| a.free(mode);
    }

    fn fromSession(session: Session, generation: u64) !?OutputObservationTarget {
        const profile = session.playback orelse return null;
        const tracking_source = Session.trackingSource(profile);
        const output_backend: OutputBackendKind = if (std.mem.eql(u8, profile.outputBackend, "wasapi"))
            .wasapi
        else if (std.mem.eql(u8, profile.outputBackend, "asio"))
            .asio
        else
            .none;
        if (tracking_source == null and output_backend == .none) return null;

        const session_id = try a.dupe(u8, session.id);
        errdefer a.free(session_id);
        const output_directory = try a.dupe(u8, session.outputDirectory);
        errdefer a.free(output_directory);
        var wasapi_endpoint_id: ?[]u8 = null;
        errdefer if (wasapi_endpoint_id) |id| a.free(id);
        var wasapi_mode: ?[]u8 = null;
        errdefer if (wasapi_mode) |mode| a.free(mode);
        if (output_backend == .wasapi) {
            if (profile.wasapi) |sink| {
                wasapi_endpoint_id = try a.dupe(u8, sink.endpointId);
                wasapi_mode = try a.dupe(u8, sink.mode);
            }
        }
        return .{
            .generation = generation,
            .session_id = session_id,
            .output_directory = output_directory,
            .tracking_source = tracking_source,
            .output_backend = output_backend,
            .binaural_enabled = profile.binauralEnabled(),
            .sample_rate = profile.sampleRate,
            .requested_device_sample_rate = profile.requestedDeviceSampleRate(),
            .wasapi_endpoint_id = wasapi_endpoint_id,
            .wasapi_mode = wasapi_mode,
        };
    }

    fn outputFileName(self: OutputObservationTarget) ?[]const u8 {
        return switch (self.output_backend) {
            .none => null,
            .wasapi => "wasapi-output.json",
            .asio => "asio-output.json",
        };
    }

    fn parseOutputMetrics(self: OutputObservationTarget, v: u.Value) OutputMetrics {
        var metrics = OutputMetrics{};
        if (self.output_backend == .none) return metrics;
        const wasapi = self.output_backend == .wasapi;
        const backend_name: []const u8 = if (wasapi) "wasapi" else "asio";
        const backend = u.string(u.field(v, "outputBackend")) catch return metrics;
        const state = u.string(u.field(v, "state")) catch return metrics;
        if (!std.mem.eql(u8, backend, backend_name) or
            Session.rate(u.field(v, "configuredDeviceSampleRate")) != self.sample_rate or
            Session.rate(u.field(v, "sourceSampleRate")) != output_stream.source_rate or
            u.field(v, "failure") != .null) return metrics;
        if (wasapi) {
            if (!std.mem.eql(u8, state, "running")) return metrics;
            const cfg = Playback{
                .outputBackend = backend_name,
                .renderer = if (self.binaural_enabled) "binaural" else "roar",
                .wasapi = if (self.wasapi_endpoint_id) |endpoint_id| .{
                    .endpointId = endpoint_id,
                    .mode = self.wasapi_mode orelse "",
                } else null,
                .sampleRate = self.sample_rate,
            };
            metrics.spatialAudio = SpatialAudio.fromReport(v, &cfg);
        } else if (!std.mem.eql(u8, state, "waiting") and !std.mem.eql(u8, state, "playing") and
            !std.mem.eql(u8, state, "rebuffering") and !std.mem.eql(u8, state, "draining")) return metrics;
        // Both delays use the source clock. A driver reset invalidates the
        // SRC observation, but the host can still report the renderer delay.
        if (Session.frameCount(u.field(v, "rendererDelayFrames"))) |delay| {
            metrics.rendererDelayFrames = delay;
            metrics.rendererDelayMs = output_stream.sourceSeconds(delay) * 1000;
        }
        const actual = Session.rate(u.field(v, "deviceSampleRate")) orelse return metrics;
        if (Session.frameCount(u.field(v, "resamplerLookaheadSourceFrames"))) |lookahead| {
            metrics.resamplerLookaheadSourceFrames = lookahead;
            metrics.resamplerLookaheadMs = output_stream.sourceSeconds(lookahead) * 1000;
        }
        const frames = Session.frameCount(u.field(v, "deviceBufferFrames")) orelse 0;
        const clock = output_stream.DeviceClock.read(self.requested_device_sample_rate, actual, frames, true);
        metrics.deviceSampleRate = clock.rate;
        metrics.deviceRateMismatch = clock.mismatch;
        metrics.deviceBufferFrames = clock.buffer_frames;
        metrics.deviceBufferMs = clock.buffer_ms;
        return metrics;
    }

    fn read(self: OutputObservationTarget) OutputObservation {
        var obs = OutputObservation{};
        if (self.tracking_source) |source| {
            obs.headTrackingStatus = Session.readTrackingStatus(self.output_directory, source);
        }
        const file_name = self.outputFileName() orelse return obs;
        var report = Session.readObservationFile(self.output_directory, file_name, observation_max_age_ms) orelse return obs;
        defer report.deinit();
        self.parseOutputMetrics(report.value).applyTo(&obs);
        return obs;
    }
};

const OutputObservationCache = struct {
    mutex: std.Thread.Mutex = .{},
    output_directory: ?[]u8 = null,

    tracking_path: ?[]u8 = null,
    tracking_source: ?@import("binaural.zig").Tracker = null,
    tracking_cache: u.FilePollCache = .{},
    tracking_value: ?TrackingStatus = null,
    tracking_parses: usize = 0,

    output_path: ?[]u8 = null,
    output_backend: OutputObservationTarget.OutputBackendKind = .none,
    binaural_enabled: bool = false,
    sample_rate: f64 = 0,
    requested_device_sample_rate: ?f64 = null,
    wasapi_endpoint_id: ?[]u8 = null,
    wasapi_mode: ?[]u8 = null,
    output_cache: u.FilePollCache = .{},
    output_value: OutputMetrics = .{},
    output_parses: usize = 0,

    fn eqlOptionalSlice(first: ?[]const u8, second: ?[]const u8) bool {
        if (first == null and second == null) return true;
        if (first == null or second == null) return false;
        return std.mem.eql(u8, first.?, second.?);
    }

    fn eqlOptionalF64(first: ?f64, second: ?f64) bool {
        if (first == null and second == null) return true;
        if (first == null or second == null) return false;
        return first.? == second.?;
    }

    fn isFreshStamp(stamp: u.FileStamp, now_ns: i128) bool {
        const age = now_ns - stamp.mtime;
        return age >= 0 and age <= @as(i128, observation_max_age_ms) * std.time.ns_per_ms;
    }

    fn clearTrackingLocked(self: *OutputObservationCache) void {
        if (self.tracking_path) |p| a.free(p);
        self.tracking_path = null;
        self.tracking_source = null;
        self.tracking_cache.reset();
        self.tracking_value = null;
    }

    fn clearOutputLocked(self: *OutputObservationCache) void {
        if (self.output_path) |p| a.free(p);
        self.output_path = null;
        self.output_backend = .none;
        self.binaural_enabled = false;
        self.sample_rate = 0;
        self.requested_device_sample_rate = null;
        if (self.wasapi_endpoint_id) |id| a.free(id);
        self.wasapi_endpoint_id = null;
        if (self.wasapi_mode) |mode| a.free(mode);
        self.wasapi_mode = null;
        self.output_cache.reset();
        self.output_value = .{};
    }

    fn clearLocked(self: *OutputObservationCache) void {
        if (self.output_directory) |dir| a.free(dir);
        self.output_directory = null;
        self.clearTrackingLocked();
        self.clearOutputLocked();
    }

    fn clear(self: *OutputObservationCache) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        self.clearLocked();
    }

    fn deinit(self: *OutputObservationCache) void {
        self.clear();
    }

    fn readTrackingLocked(self: *OutputObservationCache, target: OutputObservationTarget, now_ms: u64, now_ns: i128) ?TrackingStatus {
        const source = target.tracking_source orelse {
            self.clearTrackingLocked();
            return null;
        };
        const path = u.join(&.{ target.output_directory, "observed", "telemetry-routing.json" }) catch {
            self.clearTrackingLocked();
            return null;
        };
        defer a.free(path);
        const key_matches = self.tracking_source == source and
            eqlOptionalSlice(self.tracking_path, path);
        if (!key_matches) {
            self.clearTrackingLocked();
            self.tracking_path = a.dupe(u8, path) catch return null;
            self.tracking_source = source;
        }
        switch (self.tracking_cache.check(path, now_ms)) {
            .missing => {
                self.tracking_value = null;
                return null;
            },
            .unchanged => {
                const stamp = self.tracking_cache.last_stamp orelse {
                    self.tracking_value = null;
                    return null;
                };
                if (!isFreshStamp(stamp, now_ns)) {
                    self.tracking_value = null;
                    return null;
                }
                return self.tracking_value;
            },
            .changed => |stamp| {
                self.tracking_value = null;
                var report = Session.readObservationFileAt(target.output_directory, "telemetry-routing.json", observation_max_age_ms, now_ns) orelse return null;
                defer report.deinit();
                self.tracking_parses += 1;
                self.tracking_value = Session.parseTrackingStatus(report.value, source);
                self.tracking_cache.commit(stamp, now_ms);
                return self.tracking_value;
            },
        }
    }

    fn readOutputLocked(self: *OutputObservationCache, target: OutputObservationTarget, now_ms: u64, now_ns: i128) OutputMetrics {
        const file_name = target.outputFileName() orelse {
            self.clearOutputLocked();
            return .{};
        };
        const path = u.join(&.{ target.output_directory, "observed", file_name }) catch {
            self.clearOutputLocked();
            return .{};
        };
        defer a.free(path);
        const key_matches = self.output_backend == target.output_backend and
            self.binaural_enabled == target.binaural_enabled and
            self.sample_rate == target.sample_rate and
            eqlOptionalF64(self.requested_device_sample_rate, target.requested_device_sample_rate) and
            eqlOptionalSlice(self.wasapi_endpoint_id, target.wasapi_endpoint_id) and
            eqlOptionalSlice(self.wasapi_mode, target.wasapi_mode) and
            eqlOptionalSlice(self.output_path, path);
        if (!key_matches) {
            self.clearOutputLocked();
            self.output_path = a.dupe(u8, path) catch return .{};
            if (target.wasapi_endpoint_id) |endpoint_id| {
                self.wasapi_endpoint_id = a.dupe(u8, endpoint_id) catch {
                    self.clearOutputLocked();
                    return .{};
                };
            }
            if (target.wasapi_mode) |mode| {
                self.wasapi_mode = a.dupe(u8, mode) catch {
                    self.clearOutputLocked();
                    return .{};
                };
            }
            self.output_backend = target.output_backend;
            self.binaural_enabled = target.binaural_enabled;
            self.sample_rate = target.sample_rate;
            self.requested_device_sample_rate = target.requested_device_sample_rate;
        }
        switch (self.output_cache.check(path, now_ms)) {
            .missing => {
                self.output_value = .{};
                return .{};
            },
            .unchanged => {
                const stamp = self.output_cache.last_stamp orelse {
                    self.output_value = .{};
                    return .{};
                };
                if (!isFreshStamp(stamp, now_ns)) {
                    self.output_value = .{};
                    return .{};
                }
                return self.output_value;
            },
            .changed => |stamp| {
                self.output_value = .{};
                var report = Session.readObservationFileAt(target.output_directory, file_name, observation_max_age_ms, now_ns) orelse return .{};
                defer report.deinit();
                self.output_parses += 1;
                self.output_value = target.parseOutputMetrics(report.value);
                self.output_cache.commit(stamp, now_ms);
                return self.output_value;
            },
        }
    }

    fn readWithClocks(self: *OutputObservationCache, target: OutputObservationTarget, now_ms: u64, now_ns: i128) OutputObservation {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (!eqlOptionalSlice(self.output_directory, target.output_directory)) {
            self.clearLocked();
            self.output_directory = a.dupe(u8, target.output_directory) catch return .{};
        }
        var obs = OutputObservation{};
        obs.headTrackingStatus = self.readTrackingLocked(target, now_ms, now_ns);
        self.readOutputLocked(target, now_ms, now_ns).applyTo(&obs);
        return obs;
    }

    fn read(self: *OutputObservationCache, target: OutputObservationTarget) OutputObservation {
        return self.readWithClocks(target, c.GetTickCount64(), std.time.nanoTimestamp());
    }
};

const Session = struct {
    playback: ?Playback = null,
    activeConfigurationRevision: ?[]const u8 = null,
    pendingConfigurationRevision: ?[]const u8 = null,
    pendingDspRequestRevision: ?u64 = null,
    dspReloadError: ?[]const u8 = null,
    id: []const u8,
    outputDirectory: []const u8,
    config: Config,
    ownerPid: u32,
    endpoint: []const u8,
    orchestratorPid: u32 = 0,
    state: []const u8 = "starting",
    @"error": ?[]const u8 = null,
    fault: ?fault_mod.Fault = null,
    sourceSampleRate: u32 = output_stream.source_rate,
    configuredDeviceSampleRate: ?f64 = null,
    requestedDeviceSampleRate: ?f64 = null,
    deviceRatePolicy: ?[]const u8 = null,
    deviceSampleRate: ?f64 = null,
    deviceBufferFrames: ?u32 = null,
    deviceBufferMs: ?f64 = null,
    deviceRateMismatch: ?bool = null,
    spatialAudio: ?SpatialAudio = null,
    headTrackingStatus: ?TrackingStatus = null,
    rendererDelayFrames: ?u32 = null,
    rendererDelayMs: ?f64 = null,
    resamplerLookaheadSourceFrames: ?u32 = null,
    resamplerLookaheadMs: ?f64 = null,

    fn readObservationFileAt(output_directory: []const u8, name: []const u8, max_age_ms: u32, now_ns: i128) ?std.json.Parsed(u.Value) {
        const path = u.join(&.{ output_directory, "observed", name }) catch return null;
        defer a.free(path);
        const report_handle = module_guard.openFileNoReparse(
            a,
            path,
            module_guard.win.GENERIC_READ,
            module_guard.win.FILE_SHARE_READ | module_guard.win.FILE_SHARE_WRITE | module_guard.win.FILE_SHARE_DELETE,
            null,
            module_guard.win.OPEN_EXISTING,
            module_guard.win.FILE_ATTRIBUTE_NORMAL,
            output_directory,
        ) catch return null;
        const file = std.fs.File{ .handle = report_handle };
        defer file.close();
        const stat = file.stat() catch return null;
        const age = now_ns - stat.mtime;
        if (stat.kind != .file or stat.size > 32768 or age < 0 or age > @as(i128, max_age_ms) * std.time.ns_per_ms) return null;
        const bytes = file.readToEndAlloc(a, 32768) catch return null;
        defer a.free(bytes);
        return u.parse(bytes) catch null;
    }

    fn readObservationFile(output_directory: []const u8, name: []const u8, max_age_ms: u32) ?std.json.Parsed(u.Value) {
        return readObservationFileAt(output_directory, name, max_age_ms, std.time.nanoTimestamp());
    }

    fn observation(self: Session, name: []const u8, max_age_ms: u32) ?std.json.Parsed(u.Value) {
        return readObservationFile(self.outputDirectory, name, max_age_ms);
    }

    fn trackingSource(profile: Playback) ?@import("binaural.zig").Tracker {
        const hp = profile.binaural orelse return null;
        if (!profile.binauralEnabled() or !hp.enabled or !hp.headTracking.enabled or hp.headTracking.source == .none) return null;
        return hp.headTracking.source;
    }

    fn parseTrackingStatus(report_value: u.Value, expected_source: @import("binaural.zig").Tracker) ?TrackingStatus {
        const tracking = u.field(report_value, "headTracking");
        const source = u.string(u.field(tracking, "source")) catch return null;
        if (!std.mem.eql(u8, source, @tagName(expected_source))) return null;
        const fresh = u.field(tracking, "fresh");
        if (fresh != .bool) return null;
        var result = TrackingStatus{
            .fresh = fresh.bool,
            .fault = null,
            .faultDetail = null,
            .recenteredUs = u.number(u.field(report_value, "recenteredUs")) catch null,
        };
        if (result.recenteredUs) |revision| if (revision > tracker.requestTimeUs()) return null;
        const fault = u.field(tracking, "fault");
        const detail = u.field(tracking, "faultDetail");
        if (fresh.bool) {
            if (fault != .null or detail != .null or (u.number(u.field(tracking, "ageUs")) catch return null) > 100_000) return null;
        } else {
            const name = u.string(fault) catch return null;
            result.fault = std.meta.stringToEnum(@TypeOf(result.fault.?), name) orelse return null;
            if (detail != .null) {
                const detail_name = u.string(detail) catch return null;
                const parsed_detail = std.meta.stringToEnum(tracker.FaultDetail, detail_name) orelse return null;
                if (parsed_detail != .none) result.faultDetail = parsed_detail;
            }
        }
        return result;
    }

    fn readTrackingStatus(output_directory: []const u8, expected_source: @import("binaural.zig").Tracker) ?TrackingStatus {
        var report = readObservationFile(output_directory, "telemetry-routing.json", observation_max_age_ms) orelse return null;
        defer report.deinit();
        return parseTrackingStatus(report.value, expected_source);
    }

    fn trackingStatus(self: Session) ?TrackingStatus {
        const profile = self.playback orelse return null;
        const source = trackingSource(profile) orelse return null;
        return readTrackingStatus(self.outputDirectory, source);
    }

    fn rate(value: u.Value) ?f64 {
        const hz: f64 = switch (value) {
            .integer => @floatFromInt(value.integer),
            .float => value.float,
            else => return null,
        };
        return if (hz >= 8000 and hz <= 384000) hz else null;
    }

    fn frameCount(value: u.Value) ?u32 {
        return std.math.cast(u32, u.number(value) catch return null);
    }

    fn applyOutputObservation(
        self: Session,
        running: bool,
        obs: ?OutputObservation,
        obs_tracking_source: ?@import("binaural.zig").Tracker,
    ) Session {
        var result = self;
        result.spatialAudio = null;
        result.headTrackingStatus = null;
        result.deviceSampleRate = null;
        result.deviceBufferFrames = null;
        result.deviceBufferMs = null;
        result.deviceRateMismatch = null;
        result.rendererDelayFrames = null;
        result.rendererDelayMs = null;
        result.resamplerLookaheadSourceFrames = null;
        result.resamplerLookaheadMs = null;
        const profile = self.playback orelse return result;
        result.configuredDeviceSampleRate = profile.sampleRate;
        result.requestedDeviceSampleRate = profile.requestedDeviceSampleRate();
        result.deviceRatePolicy = profile.deviceRatePolicy();
        if (!running) return result;
        const observed = obs orelse return result;
        if (trackingSource(profile)) |expected_source| {
            if (obs_tracking_source == expected_source) {
                result.headTrackingStatus = observed.headTrackingStatus;
            }
        }
        result.spatialAudio = observed.spatialAudio;
        result.rendererDelayFrames = observed.rendererDelayFrames;
        result.rendererDelayMs = observed.rendererDelayMs;
        result.resamplerLookaheadSourceFrames = observed.resamplerLookaheadSourceFrames;
        result.resamplerLookaheadMs = observed.resamplerLookaheadMs;
        result.deviceSampleRate = observed.deviceSampleRate;
        result.deviceRateMismatch = observed.deviceRateMismatch;
        result.deviceBufferFrames = observed.deviceBufferFrames;
        result.deviceBufferMs = observed.deviceBufferMs;
        return result;
    }

    // Only the host opens devices. Overlay its latest observation on a copy
    // for each status response so neither stale nor guessed rates are cached.
    fn withOutputStatus(self: Session, running: bool) Session {
        if (!running) return self.applyOutputObservation(false, null, null);
        var maybe_target = OutputObservationTarget.fromSession(self, 0) catch return self.applyOutputObservation(true, null, null);
        if (maybe_target) |*target| {
            defer target.deinit();
            return self.applyOutputObservation(true, target.read(), target.tracking_source);
        }
        return self.applyOutputObservation(true, null, null);
    }

    fn deviceStartupError(self: Session) ?[]const u8 {
        var report = self.observation("start-error.json", 60000) orelse return null;
        defer report.deinit();
        const err = u.string(u.field(report.value, "errorName")) catch return null;
        for ([_][]const u8{ "AsioSampleRateUnsupported", "AsioBinauralAbiRequired", "WasapiSampleRateUnsupported", "WasapiUnsupportedFormat", "BinauralRendererUnavailable", "BinauralInitializationFailed", "PcmStereoGainUnavailable" }) |name| {
            if (std.mem.eql(u8, err, name)) return name;
        }
        return null;
    }
};

// Value-only projection for the unprivileged Web host. Never forward an
// observation, process identity, window title, path, or arbitrary error text.
// Binding, controller readiness and cumulative frames do not prove audibility.
const InputHealth = struct {
    mediaFoundation: struct {
        enabled: bool,
        state: enum { disabled, pending, stale, @"invalid-config", @"untrusted-controller", unavailable, @"watch-ready", @"error" },
        exitCode: ?u32 = null,
    },
    pcmCapture: struct {
        enabled: bool,
        state: enum { disabled, pending, stale, unavailable, waiting, capturing, ambiguous, stopped },
        sourceCount: ?u8 = null,
        ingressErrors: ?u8 = null,
        capturedFrames: ?u64 = null,
        stereoMode: ?StereoMode = null,
    },
    output: struct {
        state: enum { pending, stale, running, waiting, playing, rebuffering, draining, recovering, faulted, unsupported },
        receivedFrames: ?u64 = null,
        writtenFrames: ?u64 = null,
    },

    const Backend = enum { wasapi, asio, unsupported };
    const StereoMode = enum { direct, padded, other, mixed };

    // Project anonymous mode tags only. An idle ring can retain the last
    // descriptor of a retired source, so its old tag must not participate.
    fn activeStereoMode(sources: u.Value, reports: u.Value) ?StereoMode {
        if (sources != .array or sources.array.items.len > 8 or reports != .array or reports.array.items.len > 8) return null;
        var result: ?StereoMode = null;
        for (sources.array.items, 0..) |entry, index| {
            if (!u.yes(u.field(entry, "active")) or index >= reports.array.items.len) continue;
            const slot = u.field(entry, "slot");
            if (slot != .null and (u.number(slot) catch continue) != index) continue;
            const report = reports.array.items[index];
            const failure = u.field(report, "error");
            if (failure != .null and (u.number(failure) catch continue) != 0) continue;
            const tag = u.string(u.field(report, "stereoMode")) catch continue;
            const mode = std.meta.stringToEnum(StereoMode, tag) orelse continue;
            if (mode == .mixed) continue;
            if (result != null and result != mode) return .mixed;
            result = mode;
        }
        return result;
    }
    const Target = struct {
        backend: Backend,
        sample_rate: f64,
        media: bool,
        pcm: bool,

        fn from(profile: Playback) Target {
            return .{
                .backend = std.meta.stringToEnum(Backend, profile.outputBackend) orelse .unsupported,
                .sample_rate = profile.sampleRate,
                .media = if (profile.mediaFoundation) |settings| settings.enabled else false,
                .pcm = if (profile.pcmCapture) |settings| settings.enabled else false,
            };
        }

        fn initial(self: Target) InputHealth {
            return .{
                .mediaFoundation = .{ .enabled = self.media, .state = if (self.media) .pending else .disabled },
                .pcmCapture = .{ .enabled = self.pcm, .state = if (self.pcm) .pending else .disabled },
                .output = .{ .state = if (self.backend == .unsupported) .unsupported else .pending },
            };
        }
    };

    const Report = struct {
        doc: std.json.Parsed(Document),
        mtime: i128,

        fn read(root: []const u8, directory: []const u8, name: []const u8, limit: usize) ?Report {
            const path = u.join(&.{ directory, name }) catch return null;
            defer a.free(path);
            const win = module_guard.win;
            const report_handle = module_guard.openFileNoReparse(a, path, win.GENERIC_READ, win.FILE_SHARE_READ | win.FILE_SHARE_DELETE, null, win.OPEN_EXISTING, win.FILE_ATTRIBUTE_NORMAL, root) catch return null;
            const file = std.fs.File{ .handle = report_handle };
            defer file.close();
            var info: c.BY_HANDLE_FILE_INFORMATION = undefined;
            if (c.GetFileInformationByHandle(report_handle, &info) == 0 or info.nNumberOfLinks != 1) return null;
            const stat = file.stat() catch return null;
            if (stat.kind != .file or stat.size > limit or stat.mtime > std.time.nanoTimestamp()) return null;
            const bytes = file.readToEndAlloc(a, limit) catch return null;
            defer a.free(bytes);
            // Bound nesting and reject duplicate keys even inside ignored fields.
            const doc = Document.parse(a, bytes) catch return null;
            return .{ .doc = doc, .mtime = stat.mtime };
        }
    };

    const Sample = struct {
        health: InputHealth,
        media_time: ?i128 = null,
        pcm_time: ?i128 = null,
        output_time: ?i128 = null,

        fn read(target: Target, home: []const u8, session_id: [32]u8) Sample {
            var result = Sample{ .health = target.initial() };
            if (target.media) {
                if (Report.read(home, home, "mft-status.json", 4096)) |report| {
                    defer report.doc.deinit();
                    result.media_time = report.mtime;
                    result.health.readMedia(report.doc.value.root);
                }
            }
            // The scheduler creates sessions from a 16-byte random nonce.
            // Derive the path from that ID, never from a report's contents.
            for (session_id) |ch| if (!std.ascii.isHex(ch)) return result;
            const observed = u.join(&.{ home, "sessions", &session_id, "observed" }) catch return result;
            defer a.free(observed);
            if (target.pcm) {
                if (Report.read(home, observed, "pcm-capture.json", 65536)) |report| {
                    defer report.doc.deinit();
                    result.health.readPcm(report.doc.value.root);
                    // Setup failure is written once, only in this session.
                    if (result.health.pcmCapture.state != .unavailable) result.pcm_time = report.mtime;
                }
            }
            const name = switch (target.backend) {
                .wasapi => "wasapi-output.json",
                .asio => "asio-output.json",
                .unsupported => return result,
            };
            if (Report.read(home, observed, name, 32768)) |report| {
                defer report.doc.deinit();
                result.output_time = report.mtime;
                result.health.readOutput(report.doc.value.root, target);
            }
            return result;
        }

        fn expired(now: i128, timestamp: ?i128, seconds: u32) bool {
            const modified = timestamp orelse return false;
            return now < modified or now - modified > @as(i128, seconds) * std.time.ns_per_s;
        }

        // Expire by writer time even if the probe itself stalls. FSA refreshes
        // every 30 seconds, while host observations arrive once a second.
        fn current(self: Sample, now: i128) InputHealth {
            var health = self.health;
            if (expired(now, self.media_time, 45)) health.mediaFoundation = .{ .enabled = true, .state = .stale };
            if (expired(now, self.pcm_time, 2)) health.pcmCapture = .{ .enabled = true, .state = .stale };
            if (expired(now, self.output_time, 2)) health.output = .{ .state = .stale };
            return health;
        }
    };

    fn readMedia(self: *InputHealth, v: u.Value) void {
        const name = u.string(u.field(v, "state")) catch return;
        const enabled = u.field(v, "enabled");
        const media = &self.mediaFoundation;
        if (enabled == .null and std.mem.eql(u8, name, "invalid-config")) {
            media.state = .@"invalid-config";
            return;
        }
        if (!u.yes(enabled)) return;
        const code = u.field(v, "exitCode");
        const exit_code = Session.frameCount(code);
        if (code != .null and exit_code == null) return;
        const state = std.meta.stringToEnum(@TypeOf(media.state), name) orelse return;
        switch (state) {
            .@"watch-ready" => if (exit_code != 0) return,
            .@"error" => if (exit_code == 0) return,
            .@"untrusted-controller", .unavailable => if (exit_code != null) return,
            else => return,
        }
        media.state = state;
        media.exitCode = exit_code;
    }

    fn countSources(values: u.Value, comptime errors: bool) ?u8 {
        if (values != .array or values.array.items.len > 8) return null;
        var count: u8 = 0;
        for (values.array.items) |entry| {
            if (errors) {
                if (entry == .null) continue;
                if (entry != .string) return null;
                count += 1;
            } else {
                const active = u.field(entry, "active");
                if (active != .bool) return null;
                if (active.bool) count += 1;
            }
        }
        return count;
    }

    // JSON counters are consumed by JavaScript. Never round a large integer
    // or turn a missing observation into an apparently measured zero.
    fn frames(v: u.Value) ?u64 {
        const value = u.number(v) catch return null;
        return if (value <= (1 << 53) - 1) value else null;
    }

    fn readPcm(self: *InputHealth, v: u.Value) void {
        const pcm = &self.pcmCapture;
        pcm.stereoMode = null;
        if (u.field(v, "state") != .null) {
            const name = u.string(u.field(v, "state")) catch return;
            if (std.mem.eql(u8, name, "unavailable")) pcm.state = .unavailable;
            return;
        }
        const capture = u.field(v, "capture");
        pcm.state = switch (u.number(u.field(capture, "state")) catch return) {
            0 => .waiting,
            1 => .capturing,
            2 => .ambiguous,
            3 => .stopped,
            else => return,
        };
        pcm.sourceCount = countSources(u.field(capture, "sources"), false);
        if (pcm.state == .capturing and (pcm.sourceCount orelse 0) > 0)
            pcm.stereoMode = activeStereoMode(u.field(capture, "sources"), u.field(v, "ingressSources"));
        pcm.ingressErrors = countSources(u.field(v, "ingressErrors"), true);
        pcm.capturedFrames = frames(u.field(capture, "frames"));
    }

    fn observedRate(value: u.Value) ?f64 {
        // Document retains decimal and exponent tokens as number_string.
        if (value == .number_string) return Session.rate(.{ .float = std.fmt.parseFloat(f64, value.number_string) catch return null });
        return Session.rate(value);
    }

    fn readOutput(self: *InputHealth, v: u.Value, target: Target) void {
        const backend = u.string(u.field(v, "outputBackend")) catch return;
        if (!std.mem.eql(u8, backend, @tagName(target.backend)) or
            observedRate(u.field(v, "configuredDeviceSampleRate")) != target.sample_rate or
            observedRate(u.field(v, "sourceSampleRate")) != output_stream.source_rate) return;
        const name = u.string(u.field(v, "state")) catch return;
        const state = std.meta.stringToEnum(@TypeOf(self.output.state), name) orelse return;
        switch (state) {
            .running, .recovering, .faulted => if (target.backend != .wasapi) return,
            .waiting, .playing, .rebuffering, .draining => if (target.backend != .asio) return,
            else => return,
        }
        self.output.state = if (u.field(v, "failure") != .null) .faulted else state;
        self.output.receivedFrames = frames(u.field(v, "receivedFrames"));
        self.output.writtenFrames = frames(u.field(v, "writtenFrames"));
    }
};

test "input health reports stereo gain modes from active PCM slots only" {
    const target = InputHealth.Target.from(.{ .pcmCapture = .{ .enabled = true } });
    var health = target.initial();
    const Case = struct { state: u32 = 1, first: bool = true, second: bool = true, a: []const u8 = "direct", b: []const u8 = "padded", expected: ?InputHealth.StereoMode };
    for ([_]Case{
        .{ .expected = .mixed },
        .{ .first = false, .expected = .padded },
        .{ .second = false, .expected = .direct },
        .{ .a = "other", .b = "other", .expected = .other },
        .{ .a = "unknown", .b = "PRIVATE", .expected = null },
        .{ .a = "mixed", .b = "unknown", .expected = null },
        .{ .first = false, .second = false, .expected = null },
        .{ .state = 2, .expected = null },
    }) |case| {
        const bytes = try u.json(.{
            .capture = .{ .state = case.state, .sources = .{ .{ .active = case.first }, .{ .active = case.second } } },
            .ingressSources = .{ .{ .stereoMode = case.a }, .{ .stereoMode = case.b } },
        });
        defer a.free(bytes);
        var parsed = try u.parse(bytes);
        defer parsed.deinit();
        health.readPcm(parsed.value);
        try std.testing.expectEqual(case.expected, health.pcmCapture.stereoMode);
    }
}

test "input health survives missing telemetry, redacts observations and cannot cross session generations" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const alloc = arena.allocator();
    const home = try temp.dir.realpathAlloc(alloc, ".");
    const id = "a" ** 32;
    const output = try std.fs.path.join(alloc, &.{ home, "sessions", id });
    const media = try std.fs.path.join(alloc, &.{ home, "mft-status.json" });
    const pcm = try std.fs.path.join(alloc, &.{ output, "observed", "pcm-capture.json" });
    const wasapi = try std.fs.path.join(alloc, &.{ output, "observed", "wasapi-output.json" });
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{ .id = id, .outputDirectory = output, .config = .{}, .ownerPid = 123, .endpoint = "fixture" },
    };
    defer controller.resetTestSignalStatusCache();
    var probe = TelemetryProbe{ .controller = &controller };
    try std.testing.expect(controller.inputHealthLocked(true) == null);
    controller.session.?.playback = .{ .outputBackend = "wasapi", .mediaFoundation = .{ .enabled = true }, .pcmCapture = .{ .enabled = true } };
    const target = controller.telemetryProbeTarget();
    probe.poll(target);
    const empty = controller.inputHealthLocked(true).?;
    try std.testing.expect(empty.mediaFoundation.state == .pending and empty.pcmCapture.state == .pending and empty.output.state == .pending);
    try u.writeJson(media, .{ .enabled = true, .state = "error", .exitCode = 24, .errorName = "PRIVATE" });
    try u.write(pcm,
        \\{"capture":{"state":1,"frames":4800,"sources":[{"active":true,"pid":123456},{"active":false}]},"ingressSources":[{"stereoMode":"padded","sourceKeyHi":"PRIVATE"},{"stereoMode":"direct"}],"ingressErrors":[null,"PRIVATE"],"applicationWindow":{"title":"PRIVATE"}}
    );
    try u.write(wasapi,
        \\{"outputBackend":"wasapi","state":"running","sourceSampleRate":48000,"configuredDeviceSampleRate":4.8e4,"receivedFrames":4800,"writtenFrames":9600,"endpointId":"PRIVATE"}
    );
    // Status uses the probe cache. A status request alone cannot load files
    // into the projection, even if reports appeared since the last sample.
    try std.testing.expect(controller.inputHealthLocked(true).?.mediaFoundation.state == .pending);
    probe.poll(target);
    const bytes = try controller.status();
    defer a.free(bytes);
    var parsed = try u.parse(bytes);
    defer parsed.deinit();
    const health = u.field(parsed.value, "inputHealth");
    const mf = u.field(health, "mediaFoundation");
    const capture = u.field(health, "pcmCapture");
    const device = u.field(health, "output");
    try std.testing.expectEqualStrings("waiting-or-stale", try u.string(u.field(parsed.value, "dataState")));
    try std.testing.expectEqualStrings("error", try u.string(u.field(mf, "state")));
    try std.testing.expectEqual(@as(u64, 24), try u.number(u.field(mf, "exitCode")));
    try std.testing.expectEqualStrings("capturing", try u.string(u.field(capture, "state")));
    try std.testing.expectEqualStrings("padded", try u.string(u.field(capture, "stereoMode")));
    try std.testing.expectEqual(@as(u64, 1), try u.number(u.field(capture, "sourceCount")));
    try std.testing.expectEqual(@as(u64, 1), try u.number(u.field(capture, "ingressErrors")));
    try std.testing.expectEqual(@as(u64, 4800), try u.number(u.field(capture, "capturedFrames")));
    try std.testing.expectEqualStrings("running", try u.string(u.field(device, "state")));
    try std.testing.expectEqual(@as(u64, 4800), try u.number(u.field(device, "receivedFrames")));
    try std.testing.expectEqual(@as(u64, 9600), try u.number(u.field(device, "writtenFrames")));
    try std.testing.expect(std.mem.indexOf(u8, bytes, "PRIVATE") == null);
    try std.testing.expect(u.field(u.field(parsed.value, "session"), "inputHealth") == .null);
    const stale = controller.input_health.?.current(std.time.nanoTimestamp() + 3 * std.time.ns_per_s);
    try std.testing.expect(stale.mediaFoundation.exitCode == 24);
    try std.testing.expect(stale.pcmCapture.state == .stale and stale.pcmCapture.capturedFrames == null and stale.pcmCapture.sourceCount == null and stale.pcmCapture.ingressErrors == null);
    try std.testing.expect(stale.pcmCapture.stereoMode == null);
    try std.testing.expect(stale.output.state == .stale and stale.output.receivedFrames == null and stale.output.writtenFrames == null);
    const expired = controller.input_health.?.current(std.time.nanoTimestamp() + 46 * std.time.ns_per_s);
    try std.testing.expect(expired.mediaFoundation.state == .stale and expired.mediaFoundation.exitCode == null);
    try u.writeJson(pcm, .{ .state = "unavailable", .errorName = "PRIVATE" });
    probe.poll(target);
    const later = controller.input_health.?.current(std.time.nanoTimestamp() + 60 * std.time.ns_per_s);
    try std.testing.expect(later.pcmCapture.state == .unavailable and later.pcmCapture.capturedFrames == null);
    const old_sample = controller.input_health;
    controller.bumpHookProofGenerationLocked();
    controller.updateTelemetry(target.generation, true, old_sample);
    try std.testing.expect(controller.input_health == null and !controller.telemetry_live.load(.acquire));
    try std.testing.expect(controller.inputHealthLocked(true).?.pcmCapture.state == .pending);
    controller.state = "stopped";
    const stopped = try controller.status();
    defer a.free(stopped);
    try std.testing.expect(std.mem.indexOf(u8, stopped, "\"inputHealth\":null") != null);
}

test "input health refuses malformed and oversized observations, future data and unsupported sources" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const media = try u.join(&.{ home, "mft-status.json" });
    defer a.free(media);
    const id = [_]u8{'b'} ** 32;
    const disabled = InputHealth.Target.from(.{ .outputBackend = "aoip" });
    const inactive = InputHealth.Sample.read(disabled, home, id).health;
    try std.testing.expect(inactive.mediaFoundation.state == .disabled and inactive.pcmCapture.state == .disabled and inactive.output.state == .unsupported);
    const target = InputHealth.Target.from(.{ .mediaFoundation = .{ .enabled = true }, .pcmCapture = .{ .enabled = true } });
    for ([_][]const u8{
        "{}",
        " " ** 4097,
        "{\"enabled\":true,\"state\":\"bad-name\"}",
        "{\"enabled\":false,\"state\":\"watch-ready\",\"exitCode\":0}",
        "{\"enabled\":true,\"state\":\"watch-ready\",\"exitCode\":24}",
        "{\"enabled\":true,\"state\":\"error\",\"exitCode\":-1}",
        "{\"enabled\":true,\"state\":\"error\",\"exitCode\":0,\"exitCode\":24}",
    }) |bad| {
        try u.write(media, bad);
        const sample = InputHealth.Sample.read(target, home, id);
        try std.testing.expect(sample.health.mediaFoundation.state == .pending and sample.health.mediaFoundation.exitCode == null);
    }
    try u.writeJson(media, .{ .enabled = true, .state = "watch-ready", .exitCode = 0 });
    try std.testing.expect(InputHealth.Sample.read(target, home, id).health.mediaFoundation.state == .@"watch-ready");
    {
        const file = try std.fs.cwd().openFile(media, .{ .mode = .read_write });
        defer file.close();
        const future = std.time.nanoTimestamp() + 60 * std.time.ns_per_s;
        try file.updateTimes(future, future);
    }
    try std.testing.expect(InputHealth.Sample.read(target, home, id).health.mediaFoundation.state == .pending);
    var health = target.initial();
    var pcm = try u.parse(
        \\{"capture":{"state":2,"frames":9007199254740992,"sources":[{"active":1}]},"ingressErrors":[false]}
    );
    defer pcm.deinit();
    health.readPcm(pcm.value);
    try std.testing.expect(health.pcmCapture.state == .ambiguous and health.pcmCapture.capturedFrames == null and health.pcmCapture.sourceCount == null and health.pcmCapture.ingressErrors == null);
    var asio = try u.parse(
        \\{"outputBackend":"asio","state":"playing","configuredDeviceSampleRate":48000,"sourceSampleRate":48000,"receivedFrames":0,"writtenFrames":-1}
    );
    defer asio.deinit();
    health.readOutput(asio.value, .{ .backend = .asio, .sample_rate = 96000, .media = false, .pcm = false });
    try std.testing.expect(health.output.state == .pending and health.output.receivedFrames == null);
    health.readOutput(asio.value, target);
    try std.testing.expect(health.output.state == .playing and health.output.receivedFrames == 0 and health.output.writtenFrames == null);
}

test "reported frame counts are unsigned integer fields including zero" {
    for ([_]u.Value{ .null, .{ .bool = true }, .{ .integer = -1 }, .{ .integer = 1 << 32 }, .{ .float = 48.5 }, .{ .string = "48" } }) |value| {
        try std.testing.expect(Session.frameCount(value) == null);
    }
    try std.testing.expectEqual(@as(u32, 0), Session.frameCount(.{ .integer = 0 }).?);
    try std.testing.expectEqual(@as(u32, 0xffffffff), Session.frameCount(.{ .integer = 0xffffffff }).?);
}

test "binaural status separates negotiated rates from configuration and expires incompatible observations" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const asio = try u.join(&.{ home, "observed", "asio-output.json" });
    defer a.free(asio);
    const wasapi = try u.join(&.{ home, "observed", "wasapi-output.json" });
    defer a.free(wasapi);
    var session = Session{
        .id = "headphones",
        .outputDirectory = home,
        .config = .{},
        .ownerPid = 123,
        .endpoint = "fixture",
        .playback = .{ .renderer = "binaural", .sampleRate = 96000, .driver = "asio:test" },
    };
    const waiting = session.withOutputStatus(true);
    try std.testing.expectEqualStrings("exact", waiting.deviceRatePolicy.?);
    try std.testing.expectEqual(@as(f64, 96000), waiting.requestedDeviceSampleRate.?);
    try std.testing.expect(waiting.deviceSampleRate == null and waiting.deviceRateMismatch == null);
    try std.testing.expect(waiting.rendererDelayFrames == null and waiting.resamplerLookaheadMs == null);
    try u.writeJson(asio, .{
        .outputBackend = "asio",
        .state = "waiting",
        .configuredDeviceSampleRate = 96000,
        .sourceSampleRate = 48000,
        .deviceSampleRate = null,
        .rendererDelayFrames = 48,
        .resamplerLookaheadSourceFrames = 144,
    });
    const reset = session.withOutputStatus(true);
    try std.testing.expectEqual(@as(f64, 1), reset.rendererDelayMs.?);
    try std.testing.expect(reset.resamplerLookaheadSourceFrames == null and reset.resamplerLookaheadMs == null);
    try u.writeJson(asio, .{
        .outputBackend = "asio",
        .state = "playing",
        .configuredDeviceSampleRate = 96000,
        .sourceSampleRate = 48000,
        .deviceSampleRate = 44100,
        .deviceBufferFrames = 441,
        .rendererDelayFrames = 0,
        .resamplerLookaheadSourceFrames = 0,
    });
    const reopened = session.withOutputStatus(true);
    try std.testing.expectEqual(@as(f64, 44100), reopened.deviceSampleRate.?);
    try std.testing.expectEqual(@as(f64, 10), reopened.deviceBufferMs.?);
    try std.testing.expectEqual(@as(f64, 0), reopened.rendererDelayMs.?);
    try std.testing.expectEqual(@as(f64, 0), reopened.resamplerLookaheadMs.?);
    try std.testing.expect(reopened.deviceRateMismatch.?);
    try std.testing.expect(session.withOutputStatus(false).deviceSampleRate == null);
    session.playback.?.outputBackend = "wasapi";
    session.playback.?.sampleRate = 48000;
    session.playback.?.wasapi = .{ .endpointId = "fixture" };
    try std.testing.expect(session.withOutputStatus(true).deviceSampleRate == null);
    const Report = struct {
        outputBackend: []const u8 = "wasapi",
        state: []const u8 = "running",
        endpointId: []const u8 = "fixture",
        mode: []const u8 = "shared",
        spatialAudio: ?SpatialAudio = .{ .format = .DolbyAtmosForHeadphones, .doubleSpatialization = true, .maxDynamicObjects = 30 },
        configuredDeviceSampleRate: u32 = 48000,
        failure: ?[]const u8 = null,
        sourceSampleRate: u32 = 48000,
        deviceSampleRate: ?u32 = 96000,
        deviceBufferFrames: u32 = 0,
        rendererDelayFrames: u32 = 48,
        resamplerLookaheadSourceFrames: u32 = 144,
    };
    for ([_]Report{ .{ .state = "recovering" }, .{ .state = "faulted" }, .{ .outputBackend = "asio" }, .{ .configuredDeviceSampleRate = 44100 }, .{ .sourceSampleRate = 96000 }, .{ .failure = "WasapiUnsupportedFormat" } }) |bad| {
        try u.writeJson(wasapi, bad);
        const rejected = session.withOutputStatus(true);
        try std.testing.expect(rejected.spatialAudio == null);
        try std.testing.expect(rejected.deviceSampleRate == null and rejected.resamplerLookaheadSourceFrames == null);
        try std.testing.expect(rejected.rendererDelayFrames == null);
    }
    for ([_]Report{
        .{ .endpointId = "retired-device" },
        .{ .mode = "exclusive" },
        .{ .spatialAudio = null },
        .{ .spatialAudio = .{ .format = .off, .doubleSpatialization = true } },
    }) |ignored| {
        try u.writeJson(wasapi, ignored);
        try std.testing.expect(session.withOutputStatus(true).spatialAudio == null);
    }
    for ([_]?u32{ null, 0 }) |missing| {
        try u.writeJson(wasapi, Report{ .deviceSampleRate = missing });
        const no_clock = session.withOutputStatus(true);
        try std.testing.expect(no_clock.deviceSampleRate == null and no_clock.resamplerLookaheadMs == null);
        try std.testing.expectEqual(@as(f64, 1), no_clock.rendererDelayMs.?);
    }
    try u.writeJson(wasapi, Report{});
    const shared = session.withOutputStatus(true);
    try std.testing.expect(shared.spatialAudio.?.format == .DolbyAtmosForHeadphones and shared.spatialAudio.?.doubleSpatialization);
    try std.testing.expect(shared.spatialAudio.?.maxDynamicObjects.? == 30);
    try std.testing.expect(shared.withOutputStatus(false).spatialAudio == null);
    try std.testing.expectEqualStrings("system-mix", shared.deviceRatePolicy.?);
    try std.testing.expectEqual(@as(u32, 48000), shared.sourceSampleRate);
    try std.testing.expectEqual(@as(f64, 48000), shared.configuredDeviceSampleRate.?);
    try std.testing.expectEqual(@as(f64, 96000), shared.deviceSampleRate.?);
    try std.testing.expectEqual(@as(f64, 1), shared.rendererDelayMs.?);
    try std.testing.expectEqual(@as(f64, 3), shared.resamplerLookaheadMs.?);
    try std.testing.expect(shared.deviceBufferFrames == null and shared.deviceBufferMs == null);
    try std.testing.expect(shared.requestedDeviceSampleRate == null and shared.deviceRateMismatch == null);
    {
        const file = try std.fs.cwd().openFile(wasapi, .{ .mode = .read_write });
        defer file.close();
        const old = std.time.nanoTimestamp() - 10 * std.time.ns_per_s;
        try file.updateTimes(old, old);
    }
    const stale = session.withOutputStatus(true);
    try std.testing.expect(stale.spatialAudio == null);
    try std.testing.expect(stale.deviceSampleRate == null and stale.rendererDelayFrames == null and stale.resamplerLookaheadMs == null);
    const startup = try u.join(&.{ home, "observed", "start-error.json" });
    defer a.free(startup);
    for ([_][]const u8{ "WasapiUnsupportedFormat", "AsioSampleRateUnsupported", "BinauralInitializationFailed" }) |failure| {
        try u.writeJson(startup, .{ .errorName = failure });
        try std.testing.expectEqualStrings(failure, session.deviceStartupError().?);
    }
    try u.writeJson(startup, .{ .errorName = "custom text" });
    try std.testing.expect(session.deviceStartupError() == null);
}
// A superseded request can already be rendering while its acknowledgement
// is in transit. Keep the playback and its digest in the same arena until
// the host identifies which request was applied.
const PendingReload = struct {
    request: u64,
    revision: []const u8,
    owner: std.json.Parsed(Playback),
    stereo_gain_db: ?f64 = null,
    pcm_gain_only: bool = false,
    transient_preview: bool = false,
    preview_id: ?[]const u8 = null,
    is_restore: bool = false,
};

const BinauralPreviewState = struct {
    preview_id: []const u8,
    base_revision: []const u8,
    sofa_file: ?[]const u8,
    expires_tick_ms: u64,
    applied: bool = false,
    restoring: bool = false,
    @"error": ?[]const u8 = null,
};
const BinauralPreviewStatus = struct {
    active: bool,
    previewId: []const u8,
    baseRevision: []const u8,
    applied: bool,
    expiresInMs: u64,
    @"error": ?[]const u8,
};

pub const Controller = struct {
    // A stalled host must not accumulate an unbounded number of parsed
    // playback profiles. Never evict a possibly committed request to make room.
    const max_pending_reloads = 64;

    root: []const u8,
    home: []const u8,
    python: []const u8,
    port: u16,
    telemetryPort: u16,
    config: Config = .{},
    playback_owner: ?std.json.Parsed(Playback) = null,
    pending_reloads: std.ArrayListUnmanaged(PendingReload) = .{},
    reload_save_pending: bool = false,
    binaural_preview: ?BinauralPreviewState = null,
    session: ?Session = null,
    process: ?u.Process = null,
    ready_event: c.HANDLE = null,
    state: []const u8 = "idle",
    err: ?[]const u8 = null,
    fault: ?fault_mod.Fault = null,
    fault_arena: ?std.heap.ArenaAllocator = null,
    deadline: u64 = 0,
    exitRequested: bool = false,
    audioPid: *const fn () anyerror!u32 = u.audioPid,
    test_signal_revision: u64 = 0,
    test_signal_pending_stop_revision: ?u64 = null,
    test_signal_active: bool = false,
    test_signal_waveform: []const u8 = "pink",
    test_signal_channel: u32 = 0,
    test_signal_frequency_hz: f64 = 1000.0,
    test_signal_level_dbfs: f64 = -20.0,
    test_signal_expires_at_ms: u64 = 0,
    test_signal_error: ?[]const u8 = null,
    test_signal_status_cache: u.FilePollCache = .{},
    test_signal_status_dir: ?[]u8 = null,
    test_signal_status_loads: u64 = 0,
    tick_count: u64 = 0,
    mutex: std.Thread.Mutex = .{},
    telemetry_live: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    input_health: ?InputHealth.Sample = null,
    hook_proof_generation: u64 = 1,
    hook_proof_observation: HookObservation = .{},
    hook_proof_observed_ms: u64 = 0,
    hook_proof_observed_generation: u64 = 0,
    hook_proof_observed_state: []const u8 = "",
    hook_proof_valid: bool = false,
    hook_proof_probe_active: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    hook_proof_wake_mutex: std.Thread.Mutex = .{},
    hook_proof_wake_cond: std.Thread.Condition = .{},
    hook_proof_commit_cond: std.Thread.Condition = .{},
    hook_proof_wake_seq: u64 = 0,
    hook_proof_latest_generation: u64 = 1,
    hook_proof_completed_generation: u64 = 0,
    hook_proof_observer: *const fn (HookProofInput, ?*anyopaque) HookObservation = defaultObserveStatusProof,
    hook_proof_observer_ctx: ?*anyopaque = null,
    output_observation_cache: OutputObservationCache = .{},
    output_observation_reader: *const fn (OutputObservationTarget, ?*anyopaque) OutputObservation = defaultReadOutputObservation,
    output_observation_reader_ctx: ?*anyopaque = null,
    const TelemetryTarget = struct {
        running: bool,
        port: u16,
        generation: u64,
        health: ?InputHealth.Target = null,
        session_id: [32]u8 = undefined,
    };
    pub const HookProofInput = struct {
        generation: u64,
        state: []const u8,
        root: []const u8,
        home: []const u8,
        has_session: bool,
        observer: *const fn (HookProofInput, ?*anyopaque) HookObservation = defaultObserveStatusProof,
        observer_ctx: ?*anyopaque = null,
    };
    const HookProofSnapshot = union(enum) {
        idle: u64,
        active: struct {
            input: HookProofInput,
            wake_seq: u64,
        },
    };
    const CommandResult = union(enum) {
        immediate: []u8,
        status: void,
        status_after_proof: ?u64,
    };
    const CommandOutcome = struct {
        body: []u8,
        status_code: u16,
        should_exit: bool,
    };
    pub fn deinit(self: *Controller) void {
        self.clearPendingReloads();
        self.clearBinauralPreview();
        self.resetTestSignalStatusCache();
        self.output_observation_cache.deinit();
        if (self.playback_owner) |*parsed| {
            parsed.deinit();
            self.playback_owner = null;
        }
        if (self.ready_event) |event| {
            _ = c.CloseHandle(event);
            self.ready_event = null;
        }
        self.clearFaultLocked();
    }
    fn resetTestSignalStatusCache(self: *Controller) void {
        self.test_signal_status_cache.reset();
        if (self.test_signal_status_dir) |dir| {
            a.free(dir);
            self.test_signal_status_dir = null;
        }
    }
    fn telemetryProbeTarget(self: *Controller) TelemetryTarget {
        self.mutex.lock();
        defer self.mutex.unlock();
        var target = TelemetryTarget{
            .running = std.mem.eql(u8, self.state, "running"),
            .port = self.telemetryPort,
            .generation = self.hook_proof_generation,
        };
        if (!target.running) return target;
        const session = self.session orelse return target;
        const profile = session.playback orelse return target;
        if (session.id.len != target.session_id.len) return target;
        @memcpy(&target.session_id, session.id);
        target.health = InputHealth.Target.from(profile);
        return target;
    }
    fn updateTelemetry(self: *Controller, generation: u64, live: bool, health: ?InputHealth.Sample) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (generation != self.hook_proof_generation or !std.mem.eql(u8, self.state, "running")) return;
        self.telemetry_live.store(live, .release);
        self.input_health = health;
    }
    fn inputHealthLocked(self: *const Controller, running: bool) ?InputHealth {
        if (!running) return null;
        const session = self.session orelse return null;
        const profile = session.playback orelse return null;
        if (self.input_health) |sample| return sample.current(std.time.nanoTimestamp());
        return InputHealth.Target.from(profile).initial();
    }
    fn hasDiskSessionLocked(self: *const Controller) bool {
        const session_path = u.join(&.{ self.home, "session.json" }) catch return true;
        defer a.free(session_path);
        return u.exists(session_path);
    }
    fn isIdleFastPathLocked(self: *const Controller) bool {
        if (self.session != null) return false;
        if (!std.mem.eql(u8, self.state, "idle") and !std.mem.eql(u8, self.state, "stopped")) return false;
        return !self.hasDiskSessionLocked();
    }
    fn wakeHookProofProbe(self: *Controller) void {
        self.hook_proof_wake_mutex.lock();
        self.hook_proof_wake_seq +%= 1;
        self.hook_proof_wake_cond.broadcast();
        self.hook_proof_commit_cond.broadcast();
        self.hook_proof_wake_mutex.unlock();
    }
    fn bumpHookProofGenerationLocked(self: *Controller) void {
        self.hook_proof_generation +%= 1;
        self.input_health = null;
        self.telemetry_live.store(false, .release);
        self.output_observation_cache.clear();
        self.hook_proof_valid = false;
        self.hook_proof_wake_mutex.lock();
        self.hook_proof_latest_generation = self.hook_proof_generation;
        self.hook_proof_wake_seq +%= 1;
        self.hook_proof_wake_cond.broadcast();
        self.hook_proof_commit_cond.broadcast();
        self.hook_proof_wake_mutex.unlock();
    }
    fn waitHookProofWake(self: *Controller, seen_seq: u64, timeout_ms: u64, stop_flag: *const std.atomic.Value(bool)) void {
        self.hook_proof_wake_mutex.lock();
        defer self.hook_proof_wake_mutex.unlock();
        if (stop_flag.load(.acquire) or self.hook_proof_wake_seq != seen_seq) return;
        self.hook_proof_wake_cond.timedWait(&self.hook_proof_wake_mutex, timeout_ms * std.time.ns_per_ms) catch {};
    }
    fn snapshotHookProof(self: *Controller) HookProofSnapshot {
        self.mutex.lock();
        defer self.mutex.unlock();
        const is_idle = self.isIdleFastPathLocked();
        self.hook_proof_wake_mutex.lock();
        const wake_seq = self.hook_proof_wake_seq;
        if (is_idle and self.hook_proof_generation > self.hook_proof_completed_generation) {
            self.hook_proof_completed_generation = self.hook_proof_generation;
            self.hook_proof_commit_cond.broadcast();
        }
        self.hook_proof_wake_mutex.unlock();
        if (is_idle) return .{ .idle = wake_seq };
        return .{ .active = .{
            .input = .{
                .generation = self.hook_proof_generation,
                .state = self.state,
                .root = self.root,
                .home = self.home,
                .has_session = self.session != null,
                .observer = self.hook_proof_observer,
                .observer_ctx = self.hook_proof_observer_ctx,
            },
            .wake_seq = wake_seq,
        } };
    }
    fn commitHookProof(self: *Controller, generation: u64, state: []const u8, observed: HookObservation, observed_ms: u64) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (generation != self.hook_proof_generation or !std.mem.eql(u8, state, self.state)) return;
        self.hook_proof_observation = observed;
        self.hook_proof_observed_ms = observed_ms;
        self.hook_proof_observed_generation = generation;
        self.hook_proof_observed_state = state;
        self.hook_proof_valid = true;
        self.hook_proof_wake_mutex.lock();
        if (generation > self.hook_proof_completed_generation) {
            self.hook_proof_completed_generation = generation;
        }
        self.hook_proof_commit_cond.broadcast();
        self.hook_proof_wake_mutex.unlock();
    }
    fn probeHookProofOnce(self: *Controller) void {
        switch (self.snapshotHookProof()) {
            .idle => return,
            .active => |active| {
                const now = c.GetTickCount64();
                const observed = active.input.observer(active.input, active.input.observer_ctx);
                self.commitHookProof(active.input.generation, active.input.state, observed, now);
            },
        }
    }
    fn syncHookProofOffLock(self: *Controller, target_gen: u64, timeout_ms: u64) void {
        if (!self.hook_proof_probe_active.load(.acquire)) {
            self.probeHookProofOnce();
            return;
        }
        const deadline = c.GetTickCount64() + timeout_ms;
        self.hook_proof_wake_mutex.lock();
        defer self.hook_proof_wake_mutex.unlock();
        while (self.hook_proof_probe_active.load(.acquire) and
            self.hook_proof_completed_generation < target_gen and
            self.hook_proof_latest_generation == target_gen)
        {
            const now = c.GetTickCount64();
            if (now >= deadline) break;
            const remaining = deadline - now;
            self.hook_proof_commit_cond.timedWait(&self.hook_proof_wake_mutex, remaining * std.time.ns_per_ms) catch break;
        }
    }
    fn cachedHookObservationLocked(self: *const Controller, now_ms: u64) HookObservation {
        if (self.isIdleFastPathLocked()) {
            return .{ .verified = true, .code = 10 };
        }
        if (self.hook_proof_valid and
            self.hook_proof_observed_generation == self.hook_proof_generation and
            std.mem.eql(u8, self.hook_proof_observed_state, self.state) and
            now_ms >= self.hook_proof_observed_ms and
            (now_ms - self.hook_proof_observed_ms) <= hook_proof_max_age_ms)
        {
            return self.hook_proof_observation;
        }
        return .{};
    }
    pub fn shouldExit(self: *Controller) bool {
        self.mutex.lock();
        defer self.mutex.unlock();
        return self.exitRequested and (std.mem.eql(u8, self.state, "idle") or std.mem.eql(u8, self.state, "stopped"));
    }
    fn statePath(self: *Controller, name: []const u8) ![]u8 {
        return u.join(&.{ self.home, name });
    }
    fn clearFaultLocked(self: *Controller) void {
        self.fault = null;
        self.err = null;
        if (self.fault_arena) |*arena| {
            arena.deinit();
            self.fault_arena = null;
        }
    }
    fn setFaultLocked(self: *Controller, fallback_code: []const u8, prior_json: ?u.Value) void {
        var next_arena = std.heap.ArenaAllocator.init(a);
        const alloc = next_arena.allocator();
        const output_dir: ?[]const u8 = if (self.session) |session| session.outputDirectory else null;
        const default_log: []const u8 = if (output_dir) |dir|
            (std.fmt.allocPrint(alloc, "{s}.log", .{dir}) catch "")
        else
            (std.fs.path.resolve(alloc, &.{ self.home, "last-error.json" }) catch "");
        const resolved: fault_mod.Fault = blk: {
            if (fault_mod.readSessionFault(alloc, self.home, output_dir) catch null) |from_files| {
                break :blk from_files;
            }
            if (prior_json) |json_val| {
                if (fault_mod.fromJsonValue(alloc, json_val, "session", default_log) catch null) |from_session| {
                    break :blk from_session;
                }
            }
            const fallback = fault_mod.classifyError(fallback_code, "", default_log, std.time.timestamp());
            break :blk fallback.clone(alloc) catch fallback;
        };
        if (self.fault_arena) |*old| old.deinit();
        self.fault_arena = next_arena;
        self.fault = resolved;
        self.err = resolved.summary;
    }
    fn persistSession(self: *Controller, session: Session) !void {
        const path = try self.statePath("session.json");
        defer a.free(path);
        const body = try u.json(session.withOutputStatus(false));
        defer a.free(body);
        try writeControlBytes(path, body);
    }
    fn writeControlBytes(path: []const u8, body: []const u8) !void {
        // Readers may briefly hold the previous session or reload request
        // open during a Windows replacement. Retry the same serialized
        // revision with the normal path checks and durable atomic write.
        var retry_ms: u64 = 1;
        while (true) {
            u.write(path, body) catch |err| {
                if (err != error.AtomicReplaceFailed or retry_ms > 8) return err;
                std.time.sleep(retry_ms * std.time.ns_per_ms);
                retry_ms *= 2;
                continue;
            };
            return;
        }
    }
    const LaunchAttempt = union(enum) { spawned: u.Process, rollback_failed: anyerror };

    // Called under the controller mutex and the backend's exclusive owner lock.
    // No fallible step may follow CreateProcessW in spawnLogUnderRoot. Only a
    // synchronous failure there proves this attempt never owned a child.
    fn spawnWithIntent(self: *Controller, next: Session, args: []const []const u8, log: []const u8) !LaunchAttempt {
        const path = try self.statePath("session.json");
        defer a.free(path);
        const prior = u.read(path) catch |err| switch (err) {
            error.FileNotFound => null,
            else => return err,
        };
        defer if (prior) |bytes| a.free(bytes);
        if ((self.session != null) != (prior != null)) return error.SessionRecordChanged;
        try self.persistSession(next);
        const child = u.spawnLogUnderRoot(args, log, self.home) catch |spawn_error| {
            if (prior) |bytes| {
                writeControlBytes(path, bytes) catch |err| return .{ .rollback_failed = err };
            } else {
                std.fs.cwd().deleteFile(path) catch |err| return .{ .rollback_failed = err };
            }
            return spawn_error;
        };
        return .{ .spawned = child };
    }
    fn save(self: *Controller) !void {
        if (self.session) |*session| {
            session.state = self.state;
            session.@"error" = self.err;
            session.fault = self.fault;
            try self.persistSession(session.*);
            self.reload_save_pending = false;
        }
    }
    pub fn init(root: []const u8, home: []const u8, python: []const u8, port: u16, telemetryPort: u16) !Controller {
        var self = Controller{ .root = root, .home = home, .python = python, .port = port, .telemetryPort = telemetryPort };
        const config = try self.statePath("config.json");
        defer a.free(config);
        self.config = readConfig(config) catch |err| switch (err) {
            error.FileNotFound => blk: {
                const defaults = try u.json(Config{});
                defer a.free(defaults);
                try config_file.publishIfMissing(config, defaults);
                break :blk try readConfig(config);
            },
            else => return err,
        };
        const sessionPath = try self.statePath("session.json");
        defer a.free(sessionPath);
        if (u.exists(sessionPath)) {
            var parsed = try u.load(sessionPath);
            defer parsed.deinit();
            const v = parsed.value;
            const prior = try u.string(u.field(v, "state"));
            self.session = .{
                .id = try a.dupe(u8, try u.string(u.field(v, "id"))),
                .outputDirectory = try a.dupe(u8, try u.string(u.field(v, "outputDirectory"))),
                .config = self.config,
                .ownerPid = @intCast(u.number(u.field(v, "ownerPid")) catch 0),
                .endpoint = try a.dupe(u8, u.string(u.field(v, "endpoint")) catch ""),
                .activeConfigurationRevision = if (u.string(u.field(v, "activeConfigurationRevision"))) |rev| try a.dupe(u8, rev) else |_| null,
                .pendingConfigurationRevision = if (u.string(u.field(v, "pendingConfigurationRevision"))) |rev| try a.dupe(u8, rev) else |_| null,
                .pendingDspRequestRevision = if (u.number(u.field(v, "pendingDspRequestRevision"))) |req_rev| req_rev else |_| null,
                .dspReloadError = if (u.string(u.field(v, "dspReloadError"))) |err_msg| try a.dupe(u8, err_msg) else |_| null,
            };
            self.session.?.orchestratorPid = std.math.cast(u32, u.number(u.field(v, "orchestratorPid")) catch 0) orelse 0;
            if (!std.mem.eql(u8, prior, "stopped") and !std.mem.eql(u8, prior, "idle")) {
                self.state = "recovery-required";
                self.setFaultLocked("RecoveryRequired", v);
            }
        }
        return self;
    }
    fn reportClean(self: *Controller, recovery: bool) bool {
        const session = self.session orelse return false;
        if (recovery) {
            const bytes = u.json(session) catch return false;
            defer a.free(bytes);
            var parsed = u.parse(bytes) catch return false;
            defer parsed.deinit();
            if (@import("orphan_recovery.zig").proveWithAudio(self.root, self.home, parsed.value, self.audioPid) catch false) return true;
        }
        if (session.orchestratorPid != 0 and (u.processIdentity(session.orchestratorPid) catch return false) != null) return false;
        const path = u.join(&.{ session.outputDirectory, "endpoint.json" }) catch return false;
        defer a.free(path);
        var parsed = u.load(path) catch return false;
        defer parsed.deinit();
        const v = parsed.value;
        if (!u.yes(u.field(v, "restored"))) {
            if (!recovery) return false;
            const bytes = u.json(session) catch return false;
            defer a.free(bytes);
            var data = u.parse(bytes) catch return false;
            defer data.deinit();
            return @import("endpoint_retirement.zig").proven(session.outputDirectory, data.value);
        }
        if (!u.yes(u.field(v, "hookCompleted"))) return false;
        if ((u.number(u.field(v, "hookExitCode")) catch 255) == 0) return recovery or u.field(v, "error") == .null;
        if (!recovery) return false;
        const markerPath = u.join(&.{ session.outputDirectory, "observed/hook-session.json" }) catch return false;
        defer a.free(markerPath);
        if (!u.exists(markerPath)) {
            const value = u.json(session) catch return false;
            defer a.free(value);
            var object = u.parse(value) catch return false;
            defer object.deinit();
            return @import("stop_proof.zig").unmarked(self.root, self.home, object.value, session.outputDirectory) catch false;
        }
        var marker = u.load(markerPath) catch return false;
        defer marker.deinit();
        const pid = std.math.cast(u32, u.number(u.field(marker.value, "pid")) catch return false) orelse return false;
        const created = u.number(u.field(marker.value, "created")) catch return false;
        if ((u.inspectProcessIdentity(pid) catch return false) != created) return true;
        u.debugPrivilege() catch return false;
        if ((u.number(u.field(marker.value, "hookGeneration")) catch 0) != 2) return false;
        var hook = n.Hook.init(self.root, self.home, pid, 0, created, false) catch return false;
        defer {
            hook.deinit();
            u.remove(hook.path);
            a.free(hook.path);
        }
        var actual = hook.call("status") catch return false;
        defer actual.deinit();
        if ((u.number(u.field(actual.value, "state")) catch 0) == 2 and u.yes(u.field(actual.value, "hookBytesRestored"))) return true;
        if ((u.number(u.field(actual.value, "state")) catch 0) == 0) {
            var baseline = hook.call("baseline") catch return false;
            defer baseline.deinit();
            return u.yes(u.field(baseline.value, "baselineVerified"));
        }
        return false;
    }
    fn clearPendingReloads(self: *Controller) void {
        for (self.pending_reloads.items) |*item| item.owner.deinit();
        self.pending_reloads.clearAndFree(a);
    }
    fn clearBinauralPreview(self: *Controller) void {
        if (self.binaural_preview) |preview| {
            a.free(preview.preview_id);
            a.free(preview.base_revision);
            if (preview.sofa_file) |path| a.free(path);
            if (preview.@"error") |message| a.free(message);
            self.binaural_preview = null;
        }
    }
    fn promoteReload(self: *Controller, request_id: u64, revision: []const u8, gain: ?f64) bool {
        for (self.pending_reloads.items, 0..) |item, i| {
            if (item.request != request_id or !std.mem.eql(u8, item.revision, revision)) continue;
            // Older hosts ignore unknown request fields. Never report a gain
            // edit as active without confirmation of the actual target.
            if (item.stereo_gain_db != null and item.stereo_gain_db != gain) return false;
            var applied = self.pending_reloads.swapRemove(i);
            if (!applied.transient_preview) {
                if (self.playback_owner) |*prior| prior.deinit();
                self.playback_owner = applied.owner;
                self.session.?.playback = applied.owner.value;
                self.session.?.activeConfigurationRevision = applied.revision;
                self.clearBinauralPreview();
            } else if (self.binaural_preview) |*preview| {
                preview.applied = true;
                if (applied.is_restore) self.clearBinauralPreview();
            }
            if (applied.transient_preview) applied.owner.deinit();
            return true;
        }
        return false;
    }
    fn syncDspReloadStatus(self: *Controller) !void {
        if (!std.mem.eql(u8, self.state, "running")) return;
        const session = if (self.session) |*s| s else return;
        const pending_req = session.pendingDspRequestRevision orelse return;
        const ack_path = try u.join(&.{ session.outputDirectory, "observed", "dsp-reload-status.json" });
        defer a.free(ack_path);
        if (!u.exists(ack_path)) return;
        var ack = u.load(ack_path) catch return;
        defer ack.deinit();
        const ack_rev = u.number(u.field(ack.value, "revision")) catch return;
        if (ack_rev > pending_req) return;
        const ack_applied = u.yes(u.field(ack.value, "applied"));
        const ack_err: ?[]const u8 = u.string(u.field(ack.value, "error")) catch null;
        const ack_cfg_rev: ?[]const u8 = u.string(u.field(ack.value, "configRevision")) catch null;
        const applied_req = u.number(u.field(ack.value, "appliedRevision")) catch null;
        const applied_cfg = u.string(u.field(ack.value, "appliedConfigRevision")) catch null;
        const applied_gain = u.float(u.field(ack.value, "appliedPcmStereoGainDb")) catch null;
        var transient_ack = false;
        for (self.pending_reloads.items) |item| {
            if (item.request == ack_rev) {
                transient_ack = item.transient_preview;
                break;
            }
        }
        if (ack_rev < pending_req) {
            // An older acknowledgement must never complete the newest edit.
            // Once an in-flight commit is confirmed, earlier snapshots cannot
            // be the last applied one, even if the newest request fails.
            const applied = applied_req orelse return;
            if (applied > ack_rev or applied_cfg == null) return;
            for (self.pending_reloads.items) |item| {
                if (item.request == applied and std.mem.eql(u8, item.revision, applied_cfg.?)) break;
            } else return;
            var i = self.pending_reloads.items.len;
            while (i > 0) {
                i -= 1;
                if (self.pending_reloads.items[i].request < applied) {
                    var obsolete = self.pending_reloads.swapRemove(i);
                    obsolete.owner.deinit();
                }
            }
            return;
        }
        const consistent = (applied_req == null and applied_cfg == null) or
            (applied_req == pending_req and applied_cfg != null and ack_cfg_rev != null and std.mem.eql(u8, applied_cfg.?, ack_cfg_rev.?));
        if (transient_ack) {
            if (ack_applied and ack_err == null and consistent) {
                _ = self.promoteReload(ack_rev, ack_cfg_rev orelse "", applied_gain);
            } else {
                if (self.binaural_preview) |*preview| {
                    if (preview.@"error") |old| a.free(old);
                    preview.@"error" = try a.dupe(u8, ack_err orelse "DspReloadFailed");
                    preview.applied = false;
                    if (preview.restoring) preview.restoring = false;
                }
                var i: usize = 0;
                while (i < self.pending_reloads.items.len) : (i += 1) {
                    if (self.pending_reloads.items[i].request == ack_rev) {
                        var failed = self.pending_reloads.swapRemove(i);
                        failed.owner.deinit();
                        break;
                    }
                }
            }
            session.pendingDspRequestRevision = null;
            return;
        }
        if (ack_applied and ack_err == null and consistent and ack_cfg_rev != null and self.promoteReload(ack_rev, ack_cfg_rev.?, applied_gain)) {
            session.dspReloadError = null;
        } else {
            if (session.dspReloadError) |old| a.free(old);
            const fallback_error: []const u8 = if (ack_applied) "DspReloadRevisionMismatch" else "DspReloadFailed";
            session.dspReloadError = try a.dupe(u8, ack_err orelse fallback_error);
            // A failed request can be the first acknowledgement we see after
            // a successful earlier commit. A transient edit may reuse a digest.
            if (!ack_applied and applied_req != null and applied_req.? < pending_req and applied_cfg != null) {
                _ = self.promoteReload(applied_req.?, applied_cfg.?, applied_gain);
            }
        }
        session.pendingConfigurationRevision = null;
        session.pendingDspRequestRevision = null;
        self.clearPendingReloads();
        self.reload_save_pending = true;
    }
    pub fn tick(self: *Controller) !void {
        self.mutex.lock();
        defer self.mutex.unlock();
        try self.tickLocked();
    }
    fn tickLocked(self: *Controller) anyerror!void {
        self.tick_count +%= 1;
        if (self.process) |*process| {
            if (try u.done(process)) |code| {
                const clean = code == 0 and self.reportClean(false);
                process.close();
                self.process = null;
                self.clearBinauralPreview();
                if (self.ready_event) |event| _ = c.CloseHandle(event);
                self.ready_event = null;
                const startup_failure = if (!clean and std.mem.eql(u8, self.state, "starting") and self.session != null)
                    self.session.?.deviceStartupError()
                else
                    null;
                self.state = if (clean) "stopped" else "faulted";
                if (clean) {
                    self.clearFaultLocked();
                } else {
                    self.setFaultLocked(startup_failure orelse "UncleanExit", null);
                }
                self.telemetry_live.store(false, .release);
                self.bumpHookProofGenerationLocked();
                try self.save();
            } else if (std.mem.eql(u8, self.state, "starting")) {
                const event = self.ready_event orelse return error.ReadyEventMissing;
                const wait = c.WaitForSingleObject(event, 0);
                if (wait == c.WAIT_FAILED) return error.ReadyEventWait;
                if (wait == c.WAIT_OBJECT_0) {
                    self.state = "running";
                    self.bumpHookProofGenerationLocked();
                    try self.save();
                }
            } else if (std.mem.eql(u8, self.state, "stopping") and c.GetTickCount64() > self.deadline) {
                self.state = "faulted";
                self.setFaultLocked("StopTimedOut", null);
                self.telemetry_live.store(false, .release);
                self.bumpHookProofGenerationLocked();
                try self.save();
            }
        }
        if (!std.mem.eql(u8, self.state, "running")) {
            self.telemetry_live.store(false, .release);
            self.output_observation_cache.clear();
        }
        const expired_preview_id: ?[]u8 = if (self.binaural_preview) |preview|
            if (c.GetTickCount64() >= preview.expires_tick_ms) a.dupe(u8, preview.preview_id) catch null else null
        else
            null;
        if (expired_preview_id) |preview_id| {
            if (self.binaural_preview) |*preview| {
                if (preview.restoring) return;
                preview.restoring = true;
            }
            defer a.free(preview_id);
            const restore_json = u.fmt("{{\"action\":\"restore\",\"previewId\":\"{s}\"}}", .{preview_id}) catch null;
            if (restore_json) |bytes| {
                defer a.free(bytes);
                if (u.parse(bytes)) |document| {
                    var owned = document;
                    defer owned.deinit();
                    if (self.commandLockedNoTick("preview-binaural-profile", owned.value)) |res| {
                        if (res == .immediate) a.free(res.immediate);
                    } else |err| {
                        if (self.binaural_preview) |*preview| {
                            if (preview.@"error") |old| a.free(old);
                            preview.@"error" = a.dupe(u8, @errorName(err)) catch null;
                            preview.applied = false;
                            preview.restoring = false;
                        }
                    }
                } else |_| if (self.binaural_preview) |*preview| preview.restoring = false;
            } else if (self.binaural_preview) |*preview| preview.restoring = false;
        }
        try self.syncDspReloadStatus();
        // The request file is already live. Retry just the session mirror if
        // an editor or backup utility briefly prevents its atomic replacement.
        if (self.reload_save_pending) self.save() catch {};
        self.syncTestSignalStatus();
    }
    const TestSignalRequestTarget = struct {
        path: []u8,
        revision: u64,

        fn deinit(self: *TestSignalRequestTarget) void {
            a.free(self.path);
        }
    };
    fn prepareTestSignalRequest(self: *const Controller, output_directory: []const u8) !TestSignalRequestTarget {
        const path = try u.join(&.{ output_directory, "observed", "test-signal-request.json" });
        errdefer a.free(path);
        var revision = c.GetTickCount64();
        if (revision == 0) revision = 1;
        if (self.test_signal_revision > 0) {
            revision = @max(revision, self.test_signal_revision + 1);
        }
        if (u.exists(path)) {
            var previous = u.load(path) catch null;
            defer if (previous) |*parsed| parsed.deinit();
            if (previous) |parsed| {
                if (u.number(u.field(parsed.value, "revision"))) |prev_rev| {
                    revision = @max(revision, prev_rev + 1);
                } else |_| {}
            }
        }
        return .{ .path = path, .revision = revision };
    }
    fn syncTestSignalStatus(self: *Controller) void {
        const now = c.GetTickCount64();
        if (!std.mem.eql(u8, self.state, "running")) {
            self.test_signal_active = false;
            self.test_signal_pending_stop_revision = null;
            self.test_signal_expires_at_ms = 0;
            self.test_signal_error = null;
            self.resetTestSignalStatusCache();
            return;
        }
        const session = self.session orelse {
            self.resetTestSignalStatusCache();
            return;
        };
        if (self.test_signal_status_dir == null or !std.mem.eql(u8, self.test_signal_status_dir.?, session.outputDirectory)) {
            self.resetTestSignalStatusCache();
            self.test_signal_status_dir = a.dupe(u8, session.outputDirectory) catch null;
        }
        const status_path = u.join(&.{ session.outputDirectory, "observed", "test-signal-status.json" }) catch return;
        defer a.free(status_path);
        var synced_from_host = false;
        switch (self.test_signal_status_cache.check(status_path, now)) {
            .missing, .unchanged => {},
            .changed => |stamp| {
                if (u.load(status_path)) |parsed_val| {
                    var parsed = parsed_val;
                    defer parsed.deinit();
                    self.test_signal_status_loads += 1;
                    self.test_signal_status_cache.commit(stamp, now);
                    if (u.number(u.field(parsed.value, "revision"))) |rev| {
                        if (rev >= self.test_signal_revision) {
                            synced_from_host = true;
                            const host_active = u.yes(u.field(parsed.value, "active"));
                            self.test_signal_active = host_active;
                            if (host_active) {
                                if (u.number(u.field(parsed.value, "remainingMs"))) |host_rem_ms| {
                                    self.test_signal_expires_at_ms = if (host_rem_ms > 0) now + host_rem_ms else now;
                                } else |_| {}
                                if (u.string(u.field(parsed.value, "waveform"))) |wf| {
                                    if (std.mem.eql(u8, wf, "pink")) {
                                        self.test_signal_waveform = "pink";
                                    } else if (std.mem.eql(u8, wf, "white")) {
                                        self.test_signal_waveform = "white";
                                    } else if (std.mem.eql(u8, wf, "sine")) {
                                        self.test_signal_waveform = "sine";
                                    }
                                } else |_| {}
                                if (u.number(u.field(parsed.value, "channel"))) |ch| {
                                    if (std.math.cast(u32, ch)) |ch32| self.test_signal_channel = ch32;
                                } else |_| {}
                            } else {
                                self.test_signal_expires_at_ms = 0;
                            }
                            if (u.string(u.field(parsed.value, "error"))) |err_msg| {
                                self.test_signal_error = if (std.mem.eql(u8, err_msg, "NoDspPipelineAvailable"))
                                    "NoDspPipelineAvailable"
                                else if (std.mem.eql(u8, err_msg, "TestSignalBlockedByBypass"))
                                    "TestSignalBlockedByBypass"
                                else
                                    "TestSignalUpdateFailed";
                            } else |_| {
                                self.test_signal_error = null;
                            }
                            if (self.test_signal_pending_stop_revision) |pending_rev| {
                                if (rev >= pending_rev) {
                                    self.test_signal_pending_stop_revision = null;
                                }
                            }
                        }
                    } else |_| {}
                } else |_| {}
            },
        }
        if (!synced_from_host and self.test_signal_pending_stop_revision == null and self.test_signal_active and self.test_signal_expires_at_ms > 0 and now >= self.test_signal_expires_at_ms) {
            self.test_signal_active = false;
            self.test_signal_expires_at_ms = 0;
        }
    }
    fn testSignalStatusJson(self: *Controller) ![]u8 {
        const op = @import("output_processing.zig");
        const running = std.mem.eql(u8, self.state, "running");
        const channel_count: u32 = if (self.session) |session|
            if (session.playback) |profile| profile.processingConfig().channels else 0
        else
            0;
        const now = c.GetTickCount64();
        const remaining_ms: u64 = if (running and self.test_signal_active and self.test_signal_expires_at_ms > now)
            self.test_signal_expires_at_ms - now
        else
            0;
        const remaining_seconds: u64 = if (remaining_ms == 0) 0 else (remaining_ms + 999) / 1000;
        const stop_pending = running and self.test_signal_pending_stop_revision != null;
        const active = running and self.test_signal_active and (remaining_ms > 0 or stop_pending or self.test_signal_error != null);
        return u.json(.{
            .active = active,
            .running = running,
            .stopPending = stop_pending,
            .channelCount = channel_count,
            .waveform = self.test_signal_waveform,
            .channel = self.test_signal_channel,
            .frequencyHz = self.test_signal_frequency_hz,
            .levelDbfs = self.test_signal_level_dbfs,
            .remainingSeconds = remaining_seconds,
            .leaseSeconds = op.test_signal_default_lease_seconds,
            .@"error" = self.test_signal_error,
        });
    }
    pub const HookObservation = struct {
        verified: bool = false,
        code: u8 = 20,
    };
    pub fn evaluateObservedStatus(backend_state: []const u8, hook_enabled: bool, hook_off: bool, teardown_complete: bool) HookObservation {
        if (hook_enabled) {
            if (std.mem.eql(u8, backend_state, "running")) return .{ .verified = true, .code = 0 };
            if (std.mem.eql(u8, backend_state, "starting") or std.mem.eql(u8, backend_state, "stopping")) return .{ .verified = true, .code = 11 };
            return .{ .verified = false, .code = 20 };
        }
        if (hook_off) {
            if (std.mem.eql(u8, backend_state, "idle") or std.mem.eql(u8, backend_state, "stopped")) {
                return if (teardown_complete) .{ .verified = true, .code = 10 } else .{ .verified = false, .code = 20 };
            }
            if (std.mem.eql(u8, backend_state, "starting") or std.mem.eql(u8, backend_state, "stopping")) return .{ .verified = true, .code = 11 };
            return .{ .verified = false, .code = 20 };
        }
        return .{ .verified = false, .code = 20 };
    }
    fn teardownCompleteForStatusMeta(orchestrator_pid: ?u32, output: []const u8) bool {
        const pid = orchestrator_pid orelse return false;
        if (pid == 0 or (u.processIdentity(pid) catch return false) != null) return false;
        const path = u.join(&.{ output, "endpoint.json" }) catch return false;
        defer a.free(path);
        var report = u.load(path) catch return false;
        defer report.deinit();
        return u.yes(u.field(report.value, "restored")) and u.yes(u.field(report.value, "hookCompleted"));
    }
    const SessionMeta = struct {
        output_dir: []u8,
        orchestrator_pid: ?u32,
    };
    const MarkerMeta = struct {
        hook_generation: u64,
        pid: u32,
        created: u64,
        host_pid: ?u32,
        host_created: ?u64,
    };
    const HostStatusProof = struct {
        pid: u32,
        created: u64,
        host_pid: u32,
        host_created: ?u64,
        state: u64,
        hook_enabled: bool,
        hook_bytes_restored: bool,
        checked_tick_ms: u64,
    };
    const DirectHookStatus = struct {
        hook_enabled: bool,
        hook_off: bool,
    };
    const StatusProofOps = struct {
        now_ms_fn: *const fn (?*anyopaque) u64 = defaultNowMs,
        inspect_target_fn: *const fn (u32, ?*anyopaque) anyerror!?u64 = defaultInspectTarget,
        inspect_host_fn: *const fn (u32, ?*anyopaque) anyerror!?u64 = defaultInspectHost,
        direct_probe_fn: *const fn (*StatusProofCache, []const u8, []const u8, u32, u64, ?*anyopaque) anyerror!DirectHookStatus = defaultDirectProbe,
        ctx: ?*anyopaque = null,

        fn defaultNowMs(_: ?*anyopaque) u64 {
            return c.GetTickCount64();
        }
        fn defaultInspectTarget(pid: u32, _: ?*anyopaque) anyerror!?u64 {
            return u.inspectProcessIdentity(pid);
        }
        fn defaultInspectHost(pid: u32, _: ?*anyopaque) anyerror!?u64 {
            return u.processIdentity(pid);
        }
        fn defaultDirectProbe(cache: *StatusProofCache, root: []const u8, home: []const u8, pid: u32, created: u64, _: ?*anyopaque) anyerror!DirectHookStatus {
            try u.debugPrivilege();
            var taken = try cache.takeOrInitDirectHook(root, home, pid, created);
            var returned = false;
            defer if (!returned) cache.returnDirectHook(&taken, false);
            var actual = try taken.hook.call("status");
            defer actual.deinit();
            const hook_state = u.number(u.field(actual.value, "state")) catch 0;
            const result = DirectHookStatus{
                .hook_enabled = hook_state == 1 and u.yes(u.field(actual.value, "hookEnabled")),
                .hook_off = hook_state == 2 and u.yes(u.field(actual.value, "hookBytesRestored")),
            };
            cache.returnDirectHook(&taken, !result.hook_off);
            returned = true;
            return result;
        }
    };
    const StatusProofCache = struct {
        mutex: std.Thread.Mutex = .{},
        session_path: ?[]u8 = null,
        session_cache: u.FilePollCache = .{},
        session_meta: ?SessionMeta = null,
        session_parses: usize = 0,
        marker_path: ?[]u8 = null,
        marker_cache: u.FilePollCache = .{},
        marker_meta: ?MarkerMeta = null,
        marker_parses: usize = 0,
        proof_path: ?[]u8 = null,
        proof_cache: u.FilePollCache = .{},
        proof_meta: ?HostStatusProof = null,
        proof_parses: usize = 0,
        direct_probe_in_flight: bool = false,
        direct_probe_generation: u64 = 0,
        direct_hook: ?n.Hook = null,
        direct_hook_root: ?[]u8 = null,
        direct_hook_home: ?[]u8 = null,
        direct_hook_pid: u32 = 0,
        direct_hook_created: u64 = 0,

        const TakenDirectHook = struct {
            hook: n.Hook,
            root: []u8,
            home: []u8,
            pid: u32,
            created: u64,
            generation: u64,

            fn deinit(self: *TakenDirectHook) void {
                self.hook.deinit();
                u.remove(self.hook.path);
                a.free(self.hook.path);
                a.free(self.root);
                a.free(self.home);
            }
        };

        const SessionLookup = union(enum) {
            missing,
            invalid,
            ok: SessionMeta,
        };
        const MarkerLookup = union(enum) {
            missing,
            invalid,
            ok: MarkerMeta,
        };

        fn clearSessionLocked(self: *StatusProofCache) void {
            if (self.session_path) |p| a.free(p);
            self.session_path = null;
            self.session_cache.reset();
            if (self.session_meta) |meta| a.free(meta.output_dir);
            self.session_meta = null;
        }

        fn clearMarkerLocked(self: *StatusProofCache) void {
            if (self.marker_path) |p| a.free(p);
            self.marker_path = null;
            self.marker_cache.reset();
            self.marker_meta = null;
        }

        fn clearProofLocked(self: *StatusProofCache) void {
            if (self.proof_path) |p| a.free(p);
            self.proof_path = null;
            self.proof_cache.reset();
            self.proof_meta = null;
        }

        fn clearDirectHookLocked(self: *StatusProofCache) void {
            self.direct_probe_generation +%= 1;
            if (self.direct_hook) |*hook| {
                hook.deinit();
                u.remove(hook.path);
                a.free(hook.path);
                self.direct_hook = null;
            }
            if (self.direct_hook_root) |p| {
                a.free(p);
                self.direct_hook_root = null;
            }
            if (self.direct_hook_home) |p| {
                a.free(p);
                self.direct_hook_home = null;
            }
            self.direct_hook_pid = 0;
            self.direct_hook_created = 0;
        }

        fn clearDirectHook(self: *StatusProofCache) void {
            self.mutex.lock();
            defer self.mutex.unlock();
            self.clearDirectHookLocked();
        }

        fn deinit(self: *StatusProofCache) void {
            self.mutex.lock();
            defer self.mutex.unlock();
            self.clearSessionLocked();
            self.clearMarkerLocked();
            self.clearProofLocked();
            self.clearDirectHookLocked();
        }

        fn loadSessionMetaLocked(self: *StatusProofCache, home: []const u8, now_ms: u64) SessionLookup {
            const session_path = u.join(&.{ home, "session.json" }) catch return .invalid;
            defer a.free(session_path);
            const path_matches = if (self.session_path) |cached| std.mem.eql(u8, cached, session_path) else false;
            if (!path_matches) {
                self.clearSessionLocked();
                self.clearMarkerLocked();
                self.clearProofLocked();
                self.clearDirectHookLocked();
                self.session_path = a.dupe(u8, session_path) catch return .invalid;
            }
            switch (self.session_cache.check(session_path, now_ms)) {
                .missing => {
                    if (self.session_meta) |meta| a.free(meta.output_dir);
                    self.session_meta = null;
                    return .missing;
                },
                .unchanged => {
                    if (self.session_meta) |meta| return .{ .ok = meta };
                    return .invalid;
                },
                .changed => |stamp| {
                    if (self.session_meta) |meta| a.free(meta.output_dir);
                    self.session_meta = null;
                    var session = u.load(session_path) catch return .invalid;
                    defer session.deinit();
                    self.session_parses += 1;
                    const output = u.string(u.field(session.value, "outputDirectory")) catch return .invalid;
                    const dup_output = a.dupe(u8, output) catch return .invalid;
                    const orch_pid: ?u32 = if (u.number(u.field(session.value, "orchestratorPid"))) |owner|
                        std.math.cast(u32, owner)
                    else |_|
                        null;
                    self.session_meta = .{
                        .output_dir = dup_output,
                        .orchestrator_pid = orch_pid,
                    };
                    self.session_cache.commit(stamp, now_ms);
                    return .{ .ok = self.session_meta.? };
                },
            }
        }

        fn loadMarkerMetaLocked(self: *StatusProofCache, output_dir: []const u8, now_ms: u64) MarkerLookup {
            const marker_path = u.join(&.{ output_dir, "observed/hook-session.json" }) catch return .invalid;
            defer a.free(marker_path);
            const path_matches = if (self.marker_path) |cached| std.mem.eql(u8, cached, marker_path) else false;
            if (!path_matches) {
                self.clearMarkerLocked();
                self.clearProofLocked();
                self.clearDirectHookLocked();
                self.marker_path = a.dupe(u8, marker_path) catch return .invalid;
            }
            switch (self.marker_cache.check(marker_path, now_ms)) {
                .missing => {
                    self.marker_meta = null;
                    return .missing;
                },
                .unchanged => {
                    if (self.marker_meta) |meta| return .{ .ok = meta };
                    return .invalid;
                },
                .changed => |stamp| {
                    self.marker_meta = null;
                    var marker = u.load(marker_path) catch return .invalid;
                    defer marker.deinit();
                    self.marker_parses += 1;
                    const hook_gen = u.number(u.field(marker.value, "hookGeneration")) catch 0;
                    const pid = std.math.cast(u32, u.number(u.field(marker.value, "pid")) catch return .invalid) orelse return .invalid;
                    const created = u.number(u.field(marker.value, "created")) catch return .invalid;
                    const host_pid: ?u32 = if (u.number(u.field(marker.value, "hostPid"))) |hp|
                        std.math.cast(u32, hp)
                    else |_|
                        null;
                    const host_created: ?u64 = if (u.number(u.field(marker.value, "hostCreated"))) |hc|
                        hc
                    else |_|
                        null;
                    self.marker_meta = .{
                        .hook_generation = hook_gen,
                        .pid = pid,
                        .created = created,
                        .host_pid = host_pid,
                        .host_created = host_created,
                    };
                    self.marker_cache.commit(stamp, now_ms);
                    return .{ .ok = self.marker_meta.? };
                },
            }
        }

        fn loadHostProofLocked(self: *StatusProofCache, output_dir: []const u8, now_ms: u64) ?HostStatusProof {
            const proof_path = u.join(&.{ output_dir, "observed/hook-status.json" }) catch return null;
            defer a.free(proof_path);
            const path_matches = if (self.proof_path) |cached| std.mem.eql(u8, cached, proof_path) else false;
            if (!path_matches) {
                self.clearProofLocked();
                self.proof_path = a.dupe(u8, proof_path) catch return null;
            }
            switch (self.proof_cache.check(proof_path, now_ms)) {
                .missing => {
                    self.proof_meta = null;
                    return null;
                },
                .unchanged => return self.proof_meta,
                .changed => |stamp| {
                    self.proof_meta = null;
                    var parsed = u.load(proof_path) catch return null;
                    defer parsed.deinit();
                    self.proof_parses += 1;
                    const pid = std.math.cast(u32, u.number(u.field(parsed.value, "pid")) catch return null) orelse return null;
                    const created = u.number(u.field(parsed.value, "created")) catch return null;
                    const host_pid = std.math.cast(u32, u.number(u.field(parsed.value, "hostPid")) catch return null) orelse return null;
                    const host_created: ?u64 = if (u.number(u.field(parsed.value, "hostCreated"))) |hc|
                        hc
                    else |_|
                        null;
                    const state = u.number(u.field(parsed.value, "state")) catch return null;
                    const checked_tick_ms = u.number(u.field(parsed.value, "checkedTickMs")) catch return null;
                    self.proof_meta = .{
                        .pid = pid,
                        .created = created,
                        .host_pid = host_pid,
                        .host_created = host_created,
                        .state = state,
                        .hook_enabled = u.yes(u.field(parsed.value, "hookEnabled")),
                        .hook_bytes_restored = u.yes(u.field(parsed.value, "hookBytesRestored")),
                        .checked_tick_ms = checked_tick_ms,
                    };
                    self.proof_cache.commit(stamp, now_ms);
                    return self.proof_meta;
                },
            }
        }

        fn tryConsumeFreshHostProofLocked(self: *StatusProofCache, output_dir: []const u8, marker: MarkerMeta, now_ms: u64, ops: StatusProofOps) ?DirectHookStatus {
            const expected_host_pid = marker.host_pid orelse return null;
            if (expected_host_pid == 0) return null;
            const expected_host_created = marker.host_created orelse return null;
            if (expected_host_created == 0) return null;

            const proof = self.loadHostProofLocked(output_dir, now_ms) orelse return null;
            if (proof.pid != marker.pid or proof.created != marker.created) return null;
            if (proof.host_pid != expected_host_pid) return null;
            const proof_host_created = proof.host_created orelse return null;
            if (proof_host_created != expected_host_created) return null;
            if (now_ms < proof.checked_tick_ms or (now_ms - proof.checked_tick_ms) > hook_proof_max_age_ms) return null;
            const actual_host_created = (ops.inspect_host_fn(expected_host_pid, ops.ctx) catch return null) orelse return null;
            if (actual_host_created != expected_host_created) return null;
            return .{
                .hook_enabled = proof.state == 1 and proof.hook_enabled,
                .hook_off = proof.state == 2 and proof.hook_bytes_restored,
            };
        }

        fn takeOrInitDirectHook(self: *StatusProofCache, root: []const u8, home: []const u8, pid: u32, created: u64) !TakenDirectHook {
            self.mutex.lock();
            defer self.mutex.unlock();

            const same_target = self.direct_hook != null and
                self.direct_hook_pid == pid and
                self.direct_hook_created == created and
                (if (self.direct_hook_root) |r| std.mem.eql(u8, r, root) else false) and
                (if (self.direct_hook_home) |h| std.mem.eql(u8, h, home) else false);
            if (same_target) {
                const taken = TakenDirectHook{
                    .hook = self.direct_hook.?,
                    .root = self.direct_hook_root.?,
                    .home = self.direct_hook_home.?,
                    .pid = self.direct_hook_pid,
                    .created = self.direct_hook_created,
                    .generation = self.direct_probe_generation,
                };
                self.direct_hook = null;
                self.direct_hook_root = null;
                self.direct_hook_home = null;
                self.direct_hook_pid = 0;
                self.direct_hook_created = 0;
                return taken;
            }
            self.clearDirectHookLocked();
            const dup_root = try a.dupe(u8, root);
            errdefer a.free(dup_root);
            const dup_home = try a.dupe(u8, home);
            errdefer a.free(dup_home);
            const hook = try n.Hook.init(dup_root, dup_home, pid, 0, created, false);
            return .{
                .hook = hook,
                .root = dup_root,
                .home = dup_home,
                .pid = pid,
                .created = created,
                .generation = self.direct_probe_generation,
            };
        }

        fn returnDirectHook(self: *StatusProofCache, taken: *TakenDirectHook, keep: bool) void {
            self.mutex.lock();
            defer self.mutex.unlock();

            if (keep and self.direct_hook == null and self.direct_probe_generation == taken.generation) {
                self.direct_hook = taken.hook;
                self.direct_hook_root = taken.root;
                self.direct_hook_home = taken.home;
                self.direct_hook_pid = taken.pid;
                self.direct_hook_created = taken.created;
                return;
            }
            taken.deinit();
        }

        fn runDirectProbe(self: *StatusProofCache, root: []const u8, home: []const u8, pid: u32, created: u64, ops: StatusProofOps) anyerror!DirectHookStatus {
            self.mutex.lock();
            if (self.direct_probe_in_flight) {
                self.mutex.unlock();
                return error.RemoteCallInFlight;
            }
            self.direct_probe_in_flight = true;
            self.mutex.unlock();
            defer {
                self.mutex.lock();
                self.direct_probe_in_flight = false;
                self.mutex.unlock();
            }
            return ops.direct_probe_fn(self, root, home, pid, created, ops.ctx);
        }
    };
    var default_status_proof_cache = StatusProofCache{};
    fn observeStatusProofWithOps(cache: *StatusProofCache, input: HookProofInput, ops: StatusProofOps) HookObservation {
        const now_ms = ops.now_ms_fn(ops.ctx);
        var output_dir: []u8 = undefined;
        var orchestrator_pid: ?u32 = null;
        var marker: MarkerMeta = undefined;

        {
            cache.mutex.lock();
            defer cache.mutex.unlock();

            const session_meta = switch (cache.loadSessionMetaLocked(input.home, now_ms)) {
                .missing => {
                    cache.clearMarkerLocked();
                    cache.clearProofLocked();
                    cache.clearDirectHookLocked();
                    if (!input.has_session and (std.mem.eql(u8, input.state, "idle") or std.mem.eql(u8, input.state, "stopped"))) {
                        return .{ .verified = true, .code = 10 };
                    }
                    return .{};
                },
                .invalid => {
                    cache.clearDirectHookLocked();
                    return .{};
                },
                .ok => |meta| meta,
            };
            marker = switch (cache.loadMarkerMetaLocked(session_meta.output_dir, now_ms)) {
                .missing => {
                    cache.clearProofLocked();
                    cache.clearDirectHookLocked();
                    if (std.mem.eql(u8, input.state, "starting") or std.mem.eql(u8, input.state, "stopping")) return .{ .verified = true, .code = 11 };
                    if (std.mem.eql(u8, input.state, "idle") or std.mem.eql(u8, input.state, "stopped")) return .{ .verified = true, .code = 10 };
                    return .{};
                },
                .invalid => {
                    cache.clearDirectHookLocked();
                    return .{};
                },
                .ok => |meta| meta,
            };
            if (marker.hook_generation != 2) {
                cache.clearDirectHookLocked();
                return .{};
            }
            if (cache.direct_hook != null and (cache.direct_hook_pid != marker.pid or cache.direct_hook_created != marker.created)) {
                cache.clearDirectHookLocked();
            }
            output_dir = a.dupe(u8, session_meta.output_dir) catch return .{};
            orchestrator_pid = session_meta.orchestrator_pid;
        }
        defer a.free(output_dir);

        const target_identity = ops.inspect_target_fn(marker.pid, ops.ctx) catch return .{};
        var hook_enabled = false;
        var hook_off = false;
        if (target_identity != marker.created) {
            hook_off = true;
            cache.clearDirectHook();
        } else if (std.mem.eql(u8, input.state, "running")) {
            var from_host_status: ?DirectHookStatus = null;
            {
                cache.mutex.lock();
                defer cache.mutex.unlock();
                from_host_status = cache.tryConsumeFreshHostProofLocked(output_dir, marker, now_ms, ops);
                if (from_host_status != null) {
                    cache.clearDirectHookLocked();
                }
            }
            if (from_host_status) |from_host| {
                hook_enabled = from_host.hook_enabled;
                hook_off = from_host.hook_off;
            } else {
                const direct = cache.runDirectProbe(input.root, input.home, marker.pid, marker.created, ops) catch return .{};
                hook_enabled = direct.hook_enabled;
                hook_off = direct.hook_off;
                if (hook_off) cache.clearDirectHook();
            }
        } else {
            const direct = cache.runDirectProbe(input.root, input.home, marker.pid, marker.created, ops) catch return .{};
            hook_enabled = direct.hook_enabled;
            hook_off = direct.hook_off;
            if (hook_off) cache.clearDirectHook();
        }
        const teardown_complete = if (hook_off) teardownCompleteForStatusMeta(orchestrator_pid, output_dir) else false;
        return evaluateObservedStatus(input.state, hook_enabled, hook_off, teardown_complete);
    }
    fn defaultObserveStatusProof(input: HookProofInput, _: ?*anyopaque) HookObservation {
        return observeStatusProofWithOps(&default_status_proof_cache, input, .{});
    }
    fn defaultReadOutputObservation(target: OutputObservationTarget, _: ?*anyopaque) OutputObservation {
        return target.read();
    }
    pub fn status(self: *Controller) ![]u8 {
        self.mutex.lock();
        var locked = true;
        defer if (locked) self.mutex.unlock();
        try self.tickLocked();
        return self.finishStatusLocked(&locked);
    }
    fn finishStatusLocked(self: *Controller, locked: *bool) anyerror![]u8 {
        var maybe_target: ?OutputObservationTarget = null;
        if (std.mem.eql(u8, self.state, "running")) {
            if (self.session) |s| {
                maybe_target = try OutputObservationTarget.fromSession(s, self.hook_proof_generation);
            }
        }
        defer if (maybe_target) |*target| target.deinit();

        var maybe_obs: ?OutputObservation = null;
        var obs_generation: u64 = 0;
        var obs_session_id: []const u8 = "";
        var obs_tracking_source: ?@import("binaural.zig").Tracker = null;
        if (maybe_target) |target| {
            const reader = self.output_observation_reader;
            const reader_ctx = self.output_observation_reader_ctx;
            const use_cache = reader == defaultReadOutputObservation and reader_ctx == null;
            obs_generation = target.generation;
            obs_session_id = target.session_id;
            obs_tracking_source = target.tracking_source;
            self.mutex.unlock();
            locked.* = false;
            const observed = if (use_cache)
                self.output_observation_cache.read(target)
            else
                reader(target, reader_ctx);
            self.mutex.lock();
            locked.* = true;
            maybe_obs = observed;
        }
        return self.statusJsonLocked(maybe_obs, obs_generation, obs_session_id, obs_tracking_source);
    }
    fn statusJsonLocked(
        self: *Controller,
        maybe_obs: ?OutputObservation,
        obs_generation: u64,
        obs_session_id: []const u8,
        obs_tracking_source: ?@import("binaural.zig").Tracker,
    ) anyerror![]u8 {
        const running = std.mem.eql(u8, self.state, "running");
        if (!running) self.telemetry_live.store(false, .release);
        const observed = self.cachedHookObservationLocked(c.GetTickCount64());
        const session: ?Session = if (self.session) |s| blk: {
            const valid_obs: ?OutputObservation = if (running and
                maybe_obs != null and
                obs_generation == self.hook_proof_generation and
                std.mem.eql(u8, s.id, obs_session_id))
                maybe_obs
            else
                null;
            break :blk s.applyOutputObservation(running, valid_obs, obs_tracking_source);
        } else null;
        const data_state: []const u8 = if (running) (if (self.telemetry_live.load(.acquire)) "live" else "waiting-or-stale") else "disconnected";
        const preview: ?BinauralPreviewStatus = if (self.binaural_preview) |state| .{ .active = true, .previewId = state.preview_id, .baseRevision = state.base_revision, .applied = state.applied, .expiresInMs = state.expires_tick_ms -| c.GetTickCount64(), .@"error" = state.@"error" } else null;
        return u.json(.{ .backend = "ready", .scheduler = "zig", .root = self.root, .capabilities = .{ .desktopPlayback = true, .guardedStop = true, .hotOutputRouting = true, .liveDspReload = true }, .pid = c.GetCurrentProcessId(), .checkedAt = std.time.timestamp(), .sessionState = self.state, .observedCode = observed.code, .hookVerified = observed.verified, .dataState = data_state, .inputHealth = self.inputHealthLocked(running), .@"error" = self.err, .fault = self.fault, .session = session, .config = self.config, .binauralPreview = preview });
    }
    pub fn command(self: *Controller, action: []const u8, value: u.Value) ![]u8 {
        self.mutex.lock();
        var locked = true;
        defer if (locked) self.mutex.unlock();
        const result = try self.commandLocked(action, value);
        switch (result) {
            .immediate => |body| return body,
            .status => return self.finishStatusLocked(&locked),
            .status_after_proof => |maybe_gen| {
                if (maybe_gen) |target_gen| {
                    self.mutex.unlock();
                    locked = false;
                    self.syncHookProofOffLock(target_gen, hook_proof_transition_wait_ms);
                    self.mutex.lock();
                    locked = true;
                    try self.tickLocked();
                }
                return self.finishStatusLocked(&locked);
            },
        }
    }
    pub fn executeRequest(self: *Controller, action: []const u8, value: u.Value) !CommandOutcome {
        self.mutex.lock();
        var locked = true;
        defer if (locked) self.mutex.unlock();
        const exiting = std.mem.eql(u8, action, "exit");
        const result = try self.commandLocked(if (exiting) "stop-session" else action, value);
        if (exiting) self.exitRequested = true;
        const body = switch (result) {
            .immediate => |immediate_body| immediate_body,
            .status => try self.finishStatusLocked(&locked),
            .status_after_proof => |maybe_gen| blk: {
                if (maybe_gen) |target_gen| {
                    self.mutex.unlock();
                    locked = false;
                    self.syncHookProofOffLock(target_gen, hook_proof_transition_wait_ms);
                    self.mutex.lock();
                    locked = true;
                    try self.tickLocked();
                }
                break :blk try self.finishStatusLocked(&locked);
            },
        };
        const clean = std.mem.eql(u8, self.state, "idle") or std.mem.eql(u8, self.state, "stopped");
        return .{
            .body = body,
            .status_code = if (exiting and !clean) 409 else 200,
            .should_exit = exiting and clean,
        };
    }
    fn commandLocked(self: *Controller, action: []const u8, value: u.Value) !CommandResult {
        try self.tickLocked();
        return self.commandLockedNoTick(action, value);
    }
    fn commandLockedNoTick(self: *Controller, action: []const u8, value: u.Value) anyerror!CommandResult {
        if (std.mem.eql(u8, action, "start-session") or std.mem.eql(u8, action, "stop-session") or std.mem.eql(u8, action, "recover") or std.mem.eql(u8, action, "reload-dsp")) {
            if (!std.mem.eql(u8, action, "reload-dsp") or !u.yes(u.field(value, "previewProfileOnly"))) self.clearBinauralPreview();
        }
        if (std.mem.eql(u8, action, "status")) return .status;
        if (std.mem.eql(u8, action, "test-signal-status")) return .{ .immediate = try self.testSignalStatusJson() };
        if (value != .object) return error.ObjectRequired;
        var sync_proof_generation: ?u64 = null;
        if (std.mem.eql(u8, action, "start-session")) {
            const owner = std.math.cast(u32, try u.number(u.field(value, "ownerPid"))) orelse return error.InvalidOwnerPid;
            if (owner == 0) return error.OwnerRequired;
            var fields = value.object.iterator();
            while (fields.next()) |entry| {
                if (!std.mem.eql(u8, entry.key_ptr.*, "ownerPid") and !std.mem.eql(u8, entry.key_ptr.*, "endpoint") and !std.mem.eql(u8, entry.key_ptr.*, "spatialFormat") and !std.mem.eql(u8, entry.key_ptr.*, "playback") and !std.mem.eql(u8, entry.key_ptr.*, "playbackRevision")) return error.UnsupportedSessionField;
            }
            var playback: ?Playback = null;
            var playback_owner: ?std.json.Parsed(Playback) = null;
            defer if (playback_owner) |*parsed| parsed.deinit();
            if (u.field(value, "playback") != .null) {
                playback_owner = try @import("desktop_playback.zig").parseValue(a, u.field(value, "playback"));
                playback = playback_owner.?.value;
            }
            var active_revision: ?[]const u8 = null;
            if (u.field(value, "playbackRevision") != .null) {
                const supplied = try u.string(u.field(value, "playbackRevision"));
                if (!validRevisionHex(supplied)) return error.InvalidConfigurationRevision;
                active_revision = try a.dupe(u8, supplied);
            } else if (playback) |profile| {
                const encoded = try u.json(profile);
                defer a.free(encoded);
                const digest = sha256Hex(encoded);
                active_revision = try a.dupe(u8, &digest);
            }
            defer if (active_revision) |rev| a.free(rev);
            const endpoint = try u.string(u.field(value, "endpoint"));
            if (endpoint.len == 0) return error.EndpointRequired;
            if (playback) |*profile| {
                try profile.resolvePcmInput(playback_owner.?.arena.allocator(), endpoint);
            }
            const frontend = if (u.field(value, "spatialFormat") == .null) "WindowsSonic" else try u.string(u.field(value, "spatialFormat"));
            if (!validFormat(frontend)) return error.InvalidConfig;
            if (playback) |profile| try profile.validateSpatialFormat(frontend);
            if (std.mem.eql(u8, self.state, "running") or std.mem.eql(u8, self.state, "starting")) {
                if (self.session.?.ownerPid != owner or !std.mem.eql(u8, self.session.?.endpoint, endpoint) or !std.mem.eql(u8, self.session.?.config.spatialFormat, frontend)) return error.OwnerConflict;
                const prior = try u.json(self.session.?.playback);
                defer a.free(prior);
                const requested = try u.json(playback);
                defer a.free(requested);
                if (!std.mem.eql(u8, prior, requested)) return error.ActivePlaybackConfiguration;
                return .status;
            }
            if (self.process != null or (!std.mem.eql(u8, self.state, "idle") and !std.mem.eql(u8, self.state, "stopped"))) return error.RecoveryRequired;
            // Prove the installation and prepare all inputs before publishing a
            // session that recovery would otherwise have to treat as live.
            if (playback) |profile| try profile.checkLsacFilter();
            const verified_script = try SessionScript.launch.resolve(self.root);
            defer a.free(verified_script);
            const powershell = try module_guard.systemPowerShellPath(a);
            defer a.free(powershell);
            var nonce: [16]u8 = undefined;
            std.crypto.random.bytes(&nonce);
            var adopted = false;
            const ident = try u.fmt("{s}", .{std.fmt.fmtSliceHexLower(&nonce)});
            defer if (!adopted) a.free(ident);
            const output = try u.join(&.{ self.home, "sessions", ident });
            defer if (!adopted) a.free(output);
            const device = try a.dupe(u8, endpoint);
            defer if (!adopted) a.free(device);
            var next = Session{
                .playback = playback,
                .activeConfigurationRevision = active_revision,
                .id = ident,
                .outputDirectory = output,
                .config = self.config,
                .ownerPid = owner,
                .endpoint = device,
            };
            next.config.spatialFormat = knownFormat(frontend) orelse return error.InvalidConfig;
            const ready_name = try u.fmt("Local\\Merula.Ready.{s}", .{ident});
            defer a.free(ready_name);
            const ready_wide = try u.wide(ready_name);
            defer a.free(ready_wide);
            c.SetLastError(0);
            var ready_event: c.HANDLE = c.CreateEventW(null, c.TRUE, c.FALSE, ready_wide.ptr) orelse return error.ReadyEventCreate;
            defer if (ready_event) |event| {
                _ = c.CloseHandle(event);
            };
            if (c.GetLastError() == c.ERROR_ALREADY_EXISTS) return error.ReadyEventAlreadyExists;
            const exe = try std.fs.selfExePathAlloc(a);
            defer a.free(exe);
            const ownerText = try u.fmt("{d}", .{owner});
            defer a.free(ownerText);
            const tport = try u.fmt("{d}", .{self.telemetryPort});
            defer a.free(tport);
            const origin = try u.fmt("http://127.0.0.1:{d}", .{self.port});
            defer a.free(origin);
            const log = try u.fmt("{s}.log", .{output});
            defer a.free(log);
            var launchArgs = std.ArrayList([]const u8).init(a);
            defer launchArgs.deinit();
            try launchArgs.appendSlice(&.{ powershell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", verified_script, "-OutputDirectory", output, "-SpatialFormat", frontend, "-Managed", "-OwnerPid", ownerText, "-Endpoint", endpoint, "-SchedulerExecutable", exe, "-TelemetryPython", self.python, "-TelemetryPort", tport, "-FrontendOrigin", origin, "-ReadyEvent", ready_name });
            const profile_path = if (playback != null) try u.fmt("{s}.playback.json", .{output}) else null;
            defer if (profile_path) |path| a.free(path);
            if (profile_path) |path| {
                // The orchestrator creates the output directory itself.
                try launchArgs.appendSlice(&.{ "-PlaybackConfig", path });
            }
            if (self.config.fullTiming) try launchArgs.append("-FullTiming");
            if (profile_path) |path| try u.writeJsonUnderRoot(self.home, path, playback.?);
            errdefer if (!adopted) {
                if (profile_path) |path| u.remove(path);
            };
            const attempt = try self.spawnWithIntent(next, launchArgs.items, log);
            adopted = true;
            self.state = next.state;
            self.clearFaultLocked();
            self.resetTestSignalStatusCache();
            self.output_observation_cache.clear();
            self.session = next;
            active_revision = null;
            if (self.playback_owner) |*prior| prior.deinit();
            self.playback_owner = playback_owner;
            playback_owner = null;
            self.clearPendingReloads();
            self.reload_save_pending = false;
            self.bumpHookProofGenerationLocked();
            errdefer {
                // Retain ownership if the durable rollback or a post-spawn
                // write failed. Neither case permits a second concurrent start.
                self.state = "faulted";
                self.setFaultLocked("LaunchFailed", null);
                self.bumpHookProofGenerationLocked();
                self.save() catch {};
            }
            self.process = switch (attempt) {
                .spawned => |child| child,
                .rollback_failed => |err| return err,
            };
            self.ready_event = ready_event;
            ready_event = null;
            self.session.?.orchestratorPid = self.process.?.pid;
            try self.save();
            self.bumpHookProofGenerationLocked();
            sync_proof_generation = self.hook_proof_generation;
        } else if (std.mem.eql(u8, action, "select-output")) {
            const session = self.session orelse return error.NoOwnedSession;
            if (!std.mem.eql(u8, self.state, "running")) return error.SessionNotRunning;
            if (try u.number(u.field(value, "ownerPid")) != session.ownerPid or
                !std.mem.eql(u8, try u.string(u.field(value, "sessionId")), session.id)) return error.OwnerConflict;
            const profile = session.playback orelse return error.OutputRouteUnavailable;
            if (!std.mem.eql(u8, profile.outputBackend, "aoip") or std.mem.eql(u8, profile.sourcePolicy, "unified")) return error.OutputRouteUnavailable;
            const policy = try u.string(u.field(value, "sourcePolicy"));
            if (!std.mem.eql(u8, policy, "active") and !std.mem.eql(u8, policy, "fixed")) return error.InvalidSourcePolicy;
            const v = u.field(value, "sourceStream");
            const source: ?u64 = if (v == .null) null else try u.number(v);
            if (source) |i| {
                if (i > 3) return error.InvalidOutputSource;
            }
            const path = try u.join(&.{ session.outputDirectory, "observed", "output-route-request.json" });
            defer a.free(path);
            var revision = c.GetTickCount64();
            if (u.exists(path)) {
                var previous = try u.load(path);
                defer previous.deinit();
                revision = @max(revision, (try u.number(u.field(previous.value, "revision"))) + 1);
            }
            try u.writeJson(path, .{ .revision = revision, .sourcePolicy = policy, .sourceStream = source });
        } else if (std.mem.eql(u8, action, "preview-binaural-profile")) {
            const session = self.session orelse return error.BinauralPreviewUnavailable;
            if (!std.mem.eql(u8, self.state, "running")) return error.BinauralPreviewUnavailable;
            const active_playback = session.playback orelse return error.BinauralPreviewUnavailable;
            if (!active_playback.binauralEnabled()) return error.BinauralPreviewUnavailable;
            const active_binaural = active_playback.binaural orelse @import("binaural.zig").Settings{};
            if (active_binaural.mode == .crossfeed) return error.BinauralPreviewUnavailable;
            for (self.pending_reloads.items) |pending| if (!pending.transient_preview) return error.DspReloadBusy;
            const operation = u.string(u.field(value, "action")) catch return error.InvalidRequest;
            if (std.mem.eql(u8, operation, "restore")) {
                if (self.binaural_preview == null) return .{ .immediate = try u.json(.{ .ok = true, .active = false }) };
                const supplied = u.string(u.field(value, "previewId")) catch return error.StalePreviewSession;
                if (!std.mem.eql(u8, supplied, self.binaural_preview.?.preview_id)) return error.StalePreviewSession;
            } else if (!std.mem.eql(u8, operation, "preview")) return error.InvalidRequest;
            const preview_id = if (std.mem.eql(u8, operation, "restore")) self.binaural_preview.?.preview_id else blk: {
                const supplied = u.string(u.field(value, "previewId")) catch "";
                var valid = supplied.len >= 1 and supplied.len <= 64;
                if (valid) for (supplied) |byte| {
                    if (byte < 0x20 or byte > 0x7e or byte == '"' or byte == '\\') {
                        valid = false;
                        break;
                    }
                };
                if (valid) break :blk try a.dupe(u8, supplied);
                var nonce: [16]u8 = undefined;
                std.crypto.random.bytes(&nonce);
                var id_buf: [32]u8 = undefined;
                _ = std.fmt.bufPrint(&id_buf, "{s}", .{std.fmt.fmtSliceHexLower(&nonce)}) catch unreachable;
                break :blk try a.dupe(u8, &id_buf);
            };
            defer if (!std.mem.eql(u8, operation, "restore")) a.free(preview_id);
            const encoded = try u.json(active_playback);
            defer a.free(encoded);
            var playback_doc = try u.parse(encoded);
            defer playback_doc.deinit();
            const binaural_ptr = playback_doc.value.object.getPtr("binaural") orelse return error.BinauralPreviewUnavailable;
            if (binaural_ptr.* != .object) return error.BinauralPreviewUnavailable;
            const profile_key: []const u8 = if (active_binaural.mode == .brir) "brirFile" else "sofaFile";
            if (active_binaural.mode == .brir and u.field(value, "brirPath") == .null) return error.BinauralPreviewUnavailable;
            if (std.mem.eql(u8, operation, "preview")) {
                const requested = u.field(value, if (profile_key[0] == 's') "sofaPath" else "brirPath");
                try binaural_ptr.object.put(profile_key, if (requested == .null) .null else .{ .string = try playback_doc.arena.allocator().dupe(u8, u.string(requested) catch return error.InvalidPath) });
            } else {
                const committed = if (profile_key[0] == 's') active_binaural.sofaFile else active_binaural.brirFile;
                try binaural_ptr.object.put(profile_key, if (committed) |path| .{ .string = try playback_doc.arena.allocator().dupe(u8, path) } else .null);
            }
            const ttl = @max(@as(u64, 5_000), @min(@as(u64, 600_000), u.number(u.field(value, "ttlMs")) catch 300_000));
            const request_json = try u.json(.{ .playback = playback_doc.value, .preserveConvolution = true, .previewProfileOnly = true, .previewId = preview_id, .isRestore = std.mem.eql(u8, operation, "restore") });
            defer a.free(request_json);
            var request_doc = try u.parse(request_json);
            defer request_doc.deinit();
            const result = try self.commandLockedNoTick("reload-dsp", request_doc.value);
            if (std.mem.eql(u8, operation, "preview")) {
                self.clearBinauralPreview();
                self.binaural_preview = .{ .preview_id = try a.dupe(u8, preview_id), .base_revision = try a.dupe(u8, session.activeConfigurationRevision orelse ""), .sofa_file = if (binaural_ptr.object.get(profile_key)) |selected| if (selected == .string) try a.dupe(u8, selected.string) else null else null, .expires_tick_ms = c.GetTickCount64() + ttl };
                if (self.pending_reloads.items.len > 0) self.pending_reloads.items[self.pending_reloads.items.len - 1].transient_preview = true;
            }
            return result;
        } else if (std.mem.eql(u8, action, "reload-dsp")) {
            const session = self.session orelse return error.NoOwnedSession;
            if (!std.mem.eql(u8, self.state, "running")) return error.SessionNotRunning;
            if (u.field(value, "ownerPid") != .null or u.field(value, "sessionId") != .null) {
                if ((try u.number(u.field(value, "ownerPid"))) != session.ownerPid or
                    !std.mem.eql(u8, try u.string(u.field(value, "sessionId")), session.id)) return error.OwnerConflict;
            }
            const active_playback = session.playback orelse return error.DspReloadUnavailable;
            if (u.field(value, "playback") == .null) return error.PlaybackRequired;
            if (self.pending_reloads.items.len >= max_pending_reloads) return error.DspReloadBusy;
            var next_owner: ?std.json.Parsed(Playback) = try @import("desktop_playback.zig").parseValue(a, u.field(value, "playback"));
            defer if (next_owner) |*parsed| parsed.deinit();
            const owner_allocator = next_owner.?.arena.allocator();
            try next_owner.?.value.resolvePcmInput(owner_allocator, session.endpoint);
            if (!try onlyLiveDspChanged(active_playback, next_owner.?.value)) return error.RestartRequiredForStructuralChange;
            const preserve_convolution = u.yes(u.field(value, "preserveConvolution"));
            const transient_preview = u.yes(u.field(value, "previewProfileOnly"));
            const active_gain = active_playback.pcmStereoGainDb();
            var gain_pending = false;
            var output_pending = false;
            for (self.pending_reloads.items) |item| {
                gain_pending = gain_pending or item.stereo_gain_db != null;
                output_pending = output_pending or !item.pcm_gain_only;
                if (preserve_convolution and !transient_preview and binauralFilesChanged(active_playback, item.owner.value)) return error.DspReloadBusy;
            }
            if (preserve_convolution) {
                // A transient mask must not supersede an unacknowledged
                // permanent gain or carry a draft target into the session.
                if (gain_pending or (!transient_preview and binauralFilesChanged(active_playback, next_owner.?.value))) return error.DspReloadBusy;
                if (next_owner.?.value.pcmCapture) |*capture| capture.stereoGainDb = active_gain orelse 0;
            }
            const next_gain = next_owner.?.value.pcmStereoGainDb();
            const gain = if (gain_pending or next_gain != active_gain) next_gain else null;
            const gain_only = gain != null and !output_pending and
                try unchangedExceptPcmGain(active_playback, next_owner.?.value);
            const dsp = next_owner.?.value.processingConfig();
            try dsp.validate();
            const config_revision = if (u.field(value, "revision") != .null) blk: {
                const supplied = try u.string(u.field(value, "revision"));
                if (!validRevisionHex(supplied)) return error.InvalidConfigurationRevision;
                break :blk try owner_allocator.dupe(u8, supplied);
            } else blk: {
                const encoded = try u.json(next_owner.?.value);
                defer a.free(encoded);
                const digest = sha256Hex(encoded);
                break :blk try owner_allocator.dupe(u8, &digest);
            };
            const path = try u.join(&.{ session.outputDirectory, "observed", "dsp-reload-request.json" });
            defer a.free(path);
            var revision = c.GetTickCount64();
            if (revision == 0) revision = 1;
            if (session.pendingDspRequestRevision) |prev| {
                revision = @max(revision, prev + 1);
            }
            if (u.exists(path)) {
                var previous = try u.load(path);
                defer previous.deinit();
                revision = @max(revision, (try u.number(u.field(previous.value, "revision"))) + 1);
            }
            var eq_channel_slices: [32][]const @import("output_processing.zig").EqBand = undefined;
            for (0..dsp.channels) |ch| {
                const ccount = @min(@as(usize, dsp.eq_channel_counts[ch]), @import("output_processing.zig").max_eq_bands);
                eq_channel_slices[ch] = dsp.eq_channel_bands[ch][0..ccount];
            }
            const gcount = @min(@as(usize, dsp.eq_global_count), @import("output_processing.zig").max_eq_bands);
            // No fallible ownership transfer after publishing to the host.
            try self.pending_reloads.ensureUnusedCapacity(a, 1);
            const request_body = if (gain_only)
                try u.json(.{ .revision = revision, .configRevision = config_revision, .pcmGainOnly = true, .pcmStereoGainDb = gain })
            else
                try u.json(.{
                    .revision = revision,
                    .configRevision = config_revision,
                    .previewProfileOnly = transient_preview,
                    .pcmStereoGainDb = gain,
                    .binaural = if (next_owner.?.value.binauralEnabled()) next_owner.?.value.binaural orelse @import("binaural.zig").Settings{} else null,
                    .processing = .{
                        .channels = dsp.channels,
                        .sampleRate = dsp.sample_rate,
                        .bypass = dsp.bypass,
                        .master = dsp.master,
                        .limiter = dsp.limiter,
                        .ceiling = dsp.ceiling,
                        .releaseMs = dsp.release_ms,
                        .lookaheadFrames = dsp.lookahead_frames,
                        .trim = dsp.trim[0..dsp.channels],
                        .delayFrames = dsp.delay_frames[0..dsp.channels],
                        .mute = dsp.mute[0..dsp.channels],
                        .invert = dsp.invert[0..dsp.channels],
                        .eq = .{
                            .enabled = dsp.eq_enabled,
                            .preampDb = dsp.eq_preamp_db,
                            .globalBands = dsp.eq_global_bands[0..gcount],
                            .channelBands = eq_channel_slices[0..dsp.channels],
                        },
                        .preserveConvolution = preserve_convolution,
                        .headphoneCalibration = if (!preserve_convolution and !next_owner.?.value.lsacEnabled())
                            (if (next_owner.?.value.outputProcessing) |op| op.headphoneCalibration else null)
                        else
                            null,
                        .convolution = if (!preserve_convolution and !next_owner.?.value.lsacEnabled())
                            (if (next_owner.?.value.outputProcessing) |op| op.convolution else null)
                        else
                            null,
                    },
                });
            defer a.free(request_body);
            try writeControlBytes(path, request_body);
            self.pending_reloads.appendAssumeCapacity(.{
                .request = revision,
                .revision = config_revision,
                .owner = next_owner.?,
                .stereo_gain_db = gain,
                .pcm_gain_only = gain_only,
                .transient_preview = transient_preview,
                .preview_id = if (transient_preview) u.string(u.field(value, "previewId")) catch null else null,
                .is_restore = if (transient_preview) u.yes(u.field(value, "isRestore")) else false,
            });
            next_owner = null;
            if (!transient_preview) self.session.?.pendingConfigurationRevision = config_revision;
            self.session.?.pendingDspRequestRevision = revision;
            self.session.?.dspReloadError = null;
            if (!transient_preview) self.reload_save_pending = true;
        } else if (std.mem.eql(u8, action, "head-recenter")) {
            const session = self.session orelse return error.SessionNotRunning;
            if (!std.mem.eql(u8, self.state, "running")) return error.SessionNotRunning;
            if (value.object.count() != 1 or !std.mem.eql(u8, try u.string(u.field(value, "sessionId")), session.id))
                return error.OwnerConflict;
            if (session.playback) |profile| {
                if (profile.binauralEnabled()) {
                    if (profile.binaural) |hp| {
                        if (hp.mode == .crossfeed) return error.TrackerCrossfeedFixed;
                    }
                }
            }
            const observed = session.trackingStatus() orelse return error.TrackerUnavailable;
            if (!observed.fresh) return error.TrackerUnavailable;
            const path = try u.join(&.{ session.outputDirectory, "observed", "head-recenter-request.json" });
            defer a.free(path);
            const revision = tracker.requestTimeUs();
            try u.writeJsonUnderRoot(session.outputDirectory, path, .{ .revisionUs = revision });
            // The next live frame establishes the new origin. Successful
            // publication is acknowledged separately by headTrackingStatus.
            return .{ .immediate = try u.json(.{ .queued = true, .revisionUs = revision }) };
        } else if (std.mem.eql(u8, action, "test-signal-start")) {
            const op = @import("output_processing.zig");
            const session = self.session orelse return error.SessionNotRunning;
            if (!std.mem.eql(u8, self.state, "running")) return error.SessionNotRunning;
            const active_playback = session.playback orelse return error.TestSignalUnavailable;
            const active_processing = active_playback.processingConfig();
            if (active_processing.bypass) return error.TestSignalBlockedByBypass;
            const parsed_req = try op.parseTestSignalRequest(value, .{
                .max_channels = active_processing.channels,
                .require_waveform = false,
                .require_active_flag = false,
                .parse_lease = false,
            });
            const cfg = parsed_req.config;
            const wf = parsed_req.waveform;
            var target = try self.prepareTestSignalRequest(session.outputDirectory);
            defer target.deinit();
            try u.writeJson(target.path, .{
                .revision = target.revision,
                .active = true,
                .waveform = wf.toName(),
                .channel = cfg.channel,
                .frequencyHz = cfg.frequency_hz,
                .levelDbfs = cfg.level_dbfs,
                .leaseSeconds = op.test_signal_default_lease_seconds,
            });
            self.test_signal_revision = target.revision;
            self.test_signal_pending_stop_revision = null;
            self.test_signal_active = true;
            self.test_signal_waveform = wf.toName();
            self.test_signal_channel = cfg.channel;
            self.test_signal_frequency_hz = cfg.frequency_hz;
            self.test_signal_level_dbfs = cfg.level_dbfs;
            self.test_signal_expires_at_ms = c.GetTickCount64() + op.test_signal_default_lease_seconds * 1000;
            self.test_signal_error = null;
            return .{ .immediate = try self.testSignalStatusJson() };
        } else if (std.mem.eql(u8, action, "test-signal-stop")) {
            if (self.session) |session| {
                if (std.mem.eql(u8, self.state, "running")) {
                    var target = try self.prepareTestSignalRequest(session.outputDirectory);
                    defer target.deinit();
                    try u.writeJson(target.path, .{
                        .revision = target.revision,
                        .active = false,
                    });
                    self.test_signal_revision = target.revision;
                    self.test_signal_pending_stop_revision = target.revision;
                    self.test_signal_error = null;
                    self.syncTestSignalStatus();
                    return .{ .immediate = try self.testSignalStatusJson() };
                }
            }
            self.test_signal_active = false;
            self.test_signal_pending_stop_revision = null;
            self.test_signal_expires_at_ms = 0;
            self.test_signal_error = null;
            return .{ .immediate = try self.testSignalStatusJson() };
        } else if (std.mem.eql(u8, action, "test-signal-status")) {
            return .{ .immediate = try self.testSignalStatusJson() };
        } else if (std.mem.eql(u8, action, "stop-session")) {
            // Additive guarded stop for clients. Existing FSA requests retain
            // their original contract; clients must provide both owner and id.
            if (u.field(value, "ownerPid") != .null or u.field(value, "sessionId") != .null) {
                const session = self.session orelse return error.NoOwnedSession;
                if ((try u.number(u.field(value, "ownerPid"))) != session.ownerPid or
                    !std.mem.eql(u8, try u.string(u.field(value, "sessionId")), session.id)) return error.OwnerConflict;
            }
            if (self.process != null) {
                const stop = try u.fmt("{s}.stop", .{self.session.?.outputDirectory});
                defer a.free(stop);
                try u.write(stop, "stop");
                if (!std.mem.eql(u8, self.state, "stopping")) {
                    self.state = "stopping";
                    self.deadline = c.GetTickCount64() + 45000;
                    self.telemetry_live.store(false, .release);
                    self.bumpHookProofGenerationLocked();
                    sync_proof_generation = self.hook_proof_generation;
                    try self.save();
                }
            } else if (!std.mem.eql(u8, self.state, "idle") and !std.mem.eql(u8, self.state, "stopped")) return error.OwnershipUnknown;
        } else if (std.mem.eql(u8, action, "recover")) {
            // Desktop recovery must not race into a different owner's session.
            // Existing FSA/CLI recovery without identity fields stays compatible.
            if (u.field(value, "ownerPid") != .null or u.field(value, "sessionId") != .null) {
                const session = self.session orelse return error.NoOwnedSession;
                if ((try u.number(u.field(value, "ownerPid"))) != session.ownerPid or
                    !std.mem.eql(u8, try u.string(u.field(value, "sessionId")), session.id)) return error.OwnerConflict;
            }
            if (self.process != null or !self.reportClean(true)) return error.StopEvidenceRequired;
            const prior_state = self.state;
            const prior_error = self.err;
            const prior_fault = self.fault;
            self.state = "stopped";
            self.err = null;
            self.fault = null;
            self.telemetry_live.store(false, .release);
            self.save() catch |err| {
                self.state = prior_state;
                self.err = prior_error;
                self.fault = prior_fault;
                if (self.session) |*session| {
                    session.state = prior_state;
                    session.@"error" = prior_error;
                    session.fault = prior_fault;
                }
                return err;
            };
            if (self.fault_arena) |*arena| {
                arena.deinit();
                self.fault_arena = null;
            }
            self.bumpHookProofGenerationLocked();
            sync_proof_generation = self.hook_proof_generation;
        } else if (std.mem.eql(u8, action, "configure")) {
            if (self.process != null or (!std.mem.eql(u8, self.state, "idle") and !std.mem.eql(u8, self.state, "stopped"))) return error.SessionActive;
            var candidate = self.config;
            var it = value.object.iterator();
            while (it.next()) |entry| {
                if (std.mem.eql(u8, entry.key_ptr.*, "spatialFormat")) {
                    const text = try u.string(entry.value_ptr.*);
                    candidate.spatialFormat = knownFormat(text) orelse return error.InvalidConfig;
                } else if (std.mem.eql(u8, entry.key_ptr.*, "fullTiming")) {
                    if (entry.value_ptr.* != .bool) return error.InvalidConfig;
                    candidate.fullTiming = entry.value_ptr.bool;
                } else return error.InvalidConfig;
            }
            const path = try self.statePath("config.json");
            defer a.free(path);
            const lock = try config_file.WriteLock.acquire(path);
            defer lock.release();
            // A Web save takes effect on restart. Do not overwrite it with a
            // partial command based on the previous in-memory configuration.
            const disk = try readConfig(path);
            if (disk.fullTiming != self.config.fullTiming or
                !std.mem.eql(u8, disk.spatialFormat, self.config.spatialFormat)) return error.RevisionConflict;
            try u.writeJson(path, candidate);
            self.config = candidate;
        } else return error.UnsupportedCommand;
        return .{ .status_after_proof = sync_proof_generation };
    }
};
const backend_worker_threads: u32 = 8;
const backend_max_active_connections: usize = 32;
const telemetry_probe_interval_ms: u64 = 500;
const hook_proof_active_interval_ms: u64 = 1000;
const hook_proof_max_age_ms: u64 = 5000;
const hook_proof_transition_wait_ms: u64 = 2500;

const TelemetryProbe = struct {
    controller: *Controller,
    stop_flag: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    thread: ?std.Thread = null,
    interval_ms: u64 = telemetry_probe_interval_ms,

    fn start(self: *TelemetryProbe) !void {
        self.stop_flag.store(false, .release);
        self.thread = try std.Thread.spawn(.{}, run, .{self});
    }

    fn stop(self: *TelemetryProbe) void {
        self.stop_flag.store(true, .release);
        if (self.thread) |t| {
            t.join();
            self.thread = null;
        }
    }

    fn poll(self: *TelemetryProbe, target: Controller.TelemetryTarget) void {
        // Diagnostics remain available even when telemetry returns 404.
        // Do all file and network work outside the controller lock.
        const live = target.port != 0 and telemetryLive(target.port);
        const health = if (target.health) |capture| InputHealth.Sample.read(capture, self.controller.home, target.session_id) else null;
        self.controller.updateTelemetry(target.generation, live, health);
    }

    fn run(self: *TelemetryProbe) void {
        var next_probe_at: u64 = 0;
        while (!self.stop_flag.load(.acquire)) {
            const target = self.controller.telemetryProbeTarget();
            if (!target.running) {
                self.controller.telemetry_live.store(false, .release);
                next_probe_at = 0;
                c.Sleep(25);
                continue;
            }
            const now = c.GetTickCount64();
            if (now >= next_probe_at) {
                self.poll(target);
                next_probe_at = c.GetTickCount64() + self.interval_ms;
            }
            c.Sleep(25);
        }
    }
};

const HookProofProbe = struct {
    controller: *Controller,
    stop_flag: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    thread: ?std.Thread = null,
    interval_ms: u64 = hook_proof_active_interval_ms,

    fn start(self: *HookProofProbe) !void {
        self.stop_flag.store(false, .release);
        self.controller.hook_proof_probe_active.store(true, .release);
        errdefer self.controller.hook_proof_probe_active.store(false, .release);
        self.thread = try std.Thread.spawn(.{}, run, .{self});
    }

    fn stop(self: *HookProofProbe) void {
        self.stop_flag.store(true, .release);
        self.controller.hook_proof_probe_active.store(false, .release);
        self.controller.wakeHookProofProbe();
        if (self.thread) |t| {
            t.join();
            self.thread = null;
        }
    }

    fn run(self: *HookProofProbe) void {
        var last_probed_seq: u64 = 0;
        var next_probe_at: u64 = 0;
        while (!self.stop_flag.load(.acquire)) {
            switch (self.controller.snapshotHookProof()) {
                .idle => |idle_seq| {
                    next_probe_at = 0;
                    self.controller.waitHookProofWake(idle_seq, 250, &self.stop_flag);
                },
                .active => |active| {
                    const now = c.GetTickCount64();
                    if (active.wake_seq != last_probed_seq or now >= next_probe_at) {
                        const observed = active.input.observer(active.input, active.input.observer_ctx);
                        const finished_at = c.GetTickCount64();
                        self.controller.commitHookProof(active.input.generation, active.input.state, observed, now);
                        last_probed_seq = active.wake_seq;
                        next_probe_at = finished_at + self.interval_ms;
                    } else {
                        const wait_ms = @min(next_probe_at - now, @as(u64, 250));
                        self.controller.waitHookProofWake(active.wake_seq, wait_ms, &self.stop_flag);
                    }
                },
            }
        }
    }
};

fn sendBusy(stream: std.net.Stream) void {
    var io = SocketIO.init(stream, 50) catch return;
    const body = "{\"error\":\"ServerBusy\"}";
    io.writer().writeAll(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 22\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n" ++ body,
    ) catch {};
}
fn telemetryLive(port: u16) bool {
    const address = std.net.Address.parseIp4("127.0.0.1", port) catch return false;
    const stream = std.net.tcpConnectToAddress(address) catch return false;
    defer stream.close();
    var io = SocketIO.init(stream, 300) catch return false;
    const request_head = u.fmt("GET /v1/status HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\nConnection: close\r\n\r\n", .{port}) catch return false;
    defer a.free(request_head);
    io.writer().writeAll(request_head) catch return false;
    var prefix: [12]u8 = undefined;
    io.reader().readNoEof(&prefix) catch return false;
    return std.mem.eql(u8, &prefix, "HTTP/1.1 200") or std.mem.eql(u8, &prefix, "HTTP/1.0 200");
}
pub fn sendResponse(stream: std.net.Stream, code: u16, mime: []const u8, body: []const u8) !void {
    var io = try SocketIO.init(stream, 2000);
    const headers = try u.fmt("HTTP/1.1 {d} Result\r\nContent-Type: {s}\r\nContent-Length: {d}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n", .{ code, mime, body.len });
    defer a.free(headers);
    try io.writer().writeAll(headers);
    try io.writer().writeAll(body);
}
pub fn sendHead(stream: std.net.Stream, code: u16, mime: []const u8, length: usize) !void {
    var io = try SocketIO.init(stream, 2000);
    const headers = try u.fmt("HTTP/1.1 {d} Result\r\nContent-Type: {s}\r\nContent-Length: {d}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n", .{ code, mime, length });
    defer a.free(headers);
    try io.writer().writeAll(headers);
}
pub fn staticFile(root: []const u8, target: []const u8) !struct { body: []u8, mime: []const u8 } {
    // Navigation and replay options are consumed in the browser. API routes
    // are matched against the original request target before reaching here.
    const path = target[0 .. std.mem.indexOfScalar(u8, target, '?') orelse target.len];
    if (path.len == 0 or path[0] != '/' or std.mem.startsWith(u8, path, "//")) return error.InvalidPath;
    if (std.mem.indexOfAny(u8, path, "\\%?#") != null or std.mem.indexOf(u8, path, "..") != null) return error.InvalidPath;
    if (std.mem.startsWith(u8, path, "/notices/")) {
        const notice_name = path["/notices/".len..];
        const notice_allowlist = [_][]const u8{
            "COPYING",
            "LICENSE",
            "NOTICE",
            "LICENSING.md",
            "THIRD_PARTY_NOTICES.md",
            "MODIFICATIONS.md",
        };
        var allowed = false;
        for (notice_allowlist) |entry| {
            if (std.mem.eql(u8, notice_name, entry)) {
                allowed = true;
                break;
            }
        }
        if (!allowed) return error.InvalidPath;
        const file = try u.join(&.{ root, notice_name });
        defer a.free(file);
        const resolved = try std.fs.cwd().realpathAlloc(a, file);
        defer a.free(resolved);
        const resolvedBase = try std.fs.cwd().realpathAlloc(a, root);
        defer a.free(resolvedBase);
        if (!std.mem.startsWith(u8, resolved, resolvedBase) or resolved.len <= resolvedBase.len or (resolved[resolvedBase.len] != '\\' and resolved[resolvedBase.len] != '/')) return error.InvalidPath;
        return .{ .body = try u.read(file), .mime = "text/plain; charset=utf-8" };
    }
    const base = if (std.mem.startsWith(u8, path, "/contracts/")) "contracts" else if (std.mem.startsWith(u8, path, "/replay/")) "build/wwise-visualization-replay" else "build/nsp-product/web";
    const relative = if (std.mem.startsWith(u8, path, "/contracts/")) path[11..] else if (std.mem.startsWith(u8, path, "/replay/")) path[8..] else if (std.mem.eql(u8, path, "/")) "index.html" else path[1..];
    const directory = try u.join(&.{ root, base });
    defer a.free(directory);
    const file = try u.join(&.{ directory, relative });
    defer a.free(file);
    const resolved = try std.fs.cwd().realpathAlloc(a, file);
    defer a.free(resolved);
    const resolvedBase = try std.fs.cwd().realpathAlloc(a, directory);
    defer a.free(resolvedBase);
    if (!std.mem.startsWith(u8, resolved, resolvedBase) or resolved.len <= resolvedBase.len or (resolved[resolvedBase.len] != '\\' and resolved[resolvedBase.len] != '/')) return error.InvalidPath;
    const ext = std.fs.path.extension(file);
    const mime = if (std.mem.eql(u8, ext, ".html"))
        "text/html; charset=utf-8"
    else if (std.mem.eql(u8, ext, ".js"))
        "text/javascript; charset=utf-8"
    else if (std.mem.eql(u8, ext, ".css"))
        "text/css; charset=utf-8"
    else if (std.mem.eql(u8, ext, ".json"))
        "application/json"
    else if (std.mem.eql(u8, ext, ".svg"))
        "image/svg+xml"
    else if (std.mem.eql(u8, ext, ".woff2"))
        "font/woff2"
    else if (std.mem.eql(u8, ext, ".txt"))
        "text/plain; charset=utf-8"
    else
        "application/octet-stream";
    return .{ .body = try u.read(file), .mime = mime };
}
const AuthScope = enum {
    none,
    web,
    admin,
};

pub fn isWebAllowedAction(action: []const u8) bool {
    return std.mem.eql(u8, action, "status") or
        std.mem.eql(u8, action, "reload-dsp") or
        std.mem.eql(u8, action, "preview-binaural-profile") or
        std.mem.eql(u8, action, "head-recenter") or
        std.mem.eql(u8, action, "test-signal-start") or
        std.mem.eql(u8, action, "test-signal-stop") or
        std.mem.eql(u8, action, "test-signal-status");
}

fn timingSafeEql(lhs: []const u8, rhs: []const u8) bool {
    if (lhs.len != rhs.len) return false;
    var diff: u8 = 0;
    for (lhs, rhs) |x, y| diff |= x ^ y;
    return diff == 0;
}

fn sendForbidden(io: *SocketIO, size: usize, prefetched: usize, message: []const u8) !void {
    try sendResponse(io.stream, 403, "application/json", message);
    if (size <= prefetched or size > http_request.max_body_bytes) return;
    // On Windows closing with unread POST data can reset the connection
    // before the client sees the 403. Finish the reply first, then allow
    // in-flight body bytes one short deadline shared across all reads.
    // Never allocate, parse, or dispatch the rejected body.
    _ = c.shutdown(@intFromPtr(io.stream.handle), c.SD_SEND);
    var drain = io.*;
    drain.deadline = @min(io.deadline, c.GetTickCount64() + 8);
    var remaining = size - prefetched;
    var scratch: [4096]u8 = undefined;
    for (0..http_request.max_body_bytes / scratch.len) |_| {
        const count = drain.read(scratch[0..@min(remaining, scratch.len)]) catch return;
        if (count == 0) return;
        remaining -= count;
        if (remaining == 0) return;
    }
}

test "forbidden reply discards only the unread part of a split POST without dispatch" {
    var server = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{});
    defer server.deinit();
    const client = try std.net.tcpConnectToAddress(server.listen_address);
    defer client.close();
    const peer = try server.accept();
    defer peer.stream.close();
    var io = try SocketIO.init(peer.stream, 1000);
    var client_io = try SocketIO.init(client, 1000);
    // One of two body bytes was prefetched. The next byte is not part
    // of this frame and must never be consumed as rejected content.
    try client_io.writer().writeAll("}X");
    try std.testing.expect(try SocketIO.waitReadable(peer.stream, 1000));
    try sendForbidden(&io, 2, 1, "{\"error\":\"forbidden\"}");
    var tail: [1]u8 = undefined;
    try io.reader().readNoEof(&tail);
    try std.testing.expectEqual(@as(u8, 'X'), tail[0]);
    var reply: [512]u8 = undefined;
    const bytes = try client_io.reader().readAll(&reply);
    try std.testing.expect(std.mem.startsWith(u8, reply[0..bytes], "HTTP/1.1 403 "));
    try std.testing.expect(std.mem.endsWith(u8, reply[0..bytes], "{\"error\":\"forbidden\"}"));
}

fn handle(controller: *Controller, stream: std.net.Stream, port: u16, token: []const u8, web_token: ?[]const u8) !bool {
    var io = try SocketIO.init(stream, http_request.default_timeout_ms);
    var buffer: [12288]u8 = undefined;
    const head = try http_request.readHead(&io, &buffer);
    const method = head.method;
    const path = head.path;
    const validated = try http_request.validateLoopbackHeaders(head, port);
    if (!validated.isLoopbackAllowed()) {
        try sendForbidden(&io, validated.content_length, head.prefetched.len, "{\"error\":\"origin-rejected\"}");
        return false;
    }
    if (std.mem.eql(u8, method, "GET")) {
        if (std.mem.eql(u8, path, "/api/backend/status")) {
            const status = try controller.status();
            defer a.free(status);
            try sendResponse(stream, 200, "application/json", status);
        } else {
            try sendResponse(stream, 404, "application/json", "{\"error\":\"not-found\"}");
        }
        return false;
    }
    var auth_scope: AuthScope = .none;
    if (validated.authorization) |auth| {
        const expected_admin = try u.fmt("Bearer {s}", .{token});
        defer a.free(expected_admin);
        if (timingSafeEql(auth, expected_admin)) {
            auth_scope = .admin;
        } else if (web_token) |wt| {
            const expected_web = try u.fmt("Bearer {s}", .{wt});
            defer a.free(expected_web);
            if (timingSafeEql(auth, expected_web)) auth_scope = .web;
        }
    }
    if (!std.mem.eql(u8, method, "POST") or auth_scope == .none or validated.has_origin) {
        try sendForbidden(&io, validated.content_length, head.prefetched.len, "{\"error\":\"unauthorized\"}");
        return false;
    }
    if (!std.mem.startsWith(u8, path, "/api/backend/")) return error.BadRequest;
    const action = path[13..];
    if (auth_scope == .web and !isWebAllowedAction(action)) {
        try sendForbidden(&io, validated.content_length, head.prefetched.len, "{\"error\":\"forbidden\"}");
        return false;
    }
    const size = validated.content_length;
    if (size == 0 or size > http_request.max_body_bytes) return error.BadRequest;
    const body = try http_request.readBodyAlloc(a, &io, head.prefetched, size);
    defer a.free(body);
    var parsed = try Document.parse(a, body);
    defer parsed.deinit();
    const outcome = controller.executeRequest(action, parsed.value.root) catch |err| {
        const failure = try u.json(.{ .@"error" = @errorName(err) });
        defer a.free(failure);
        try sendResponse(stream, 409, "application/json", failure);
        return false;
    };
    defer a.free(outcome.body);
    try sendResponse(stream, outcome.status_code, "application/json", outcome.body);
    return outcome.should_exit;
}
fn handleConnection(controller: *Controller, stream: std.net.Stream, port: u16, token: []const u8, web_token: ?[]const u8, active_connections: *std.atomic.Value(usize)) void {
    defer _ = active_connections.fetchSub(1, .acq_rel);
    defer stream.close();
    _ = handle(controller, stream, port, token, web_token) catch |err| blk: {
        if (err == error.BadRequest) {
            sendResponse(stream, 400, "application/json", "{\"error\":\"bad-request\"}") catch {};
        }
        break :blk false;
    };
}
pub fn serve(args: []const []const u8, root: []const u8, home: []const u8) !void {
    const elevated = module_guard.isProcessElevated();
    if (elevated) {
        const verified_home = try module_guard.ensureAdminOnlyDirectory(a, home);
        defer a.free(verified_home);
        const sessions_dir = try u.join(&.{ verified_home, "sessions" });
        defer a.free(sessions_dir);
        const verified_sessions = try module_guard.ensureAdminOnlyDirectory(a, sessions_dir);
        a.free(verified_sessions);
    } else if (module_guard.isWindowsDriveAbsolute(home)) {
        const clean_home = try module_guard.ensureDirNoReparse(a, home, null);
        a.free(clean_home);
    } else {
        try std.fs.cwd().makePath(home);
    }
    const lockPath = try u.join(&.{ home, "owner.lock" });
    defer a.free(lockPath);
    const required_root: ?[]const u8 = if (elevated) home else null;
    const lock = module_guard.openFileNoReparse(
        a,
        lockPath,
        module_guard.win.GENERIC_READ | module_guard.win.GENERIC_WRITE,
        0,
        null,
        module_guard.win.OPEN_ALWAYS,
        module_guard.win.FILE_ATTRIBUTE_NORMAL,
        required_root,
    ) catch |err| switch (err) {
        error.ReparsePointRejected, error.UntrustedRuntimePath, error.InvalidDesktopPlaybackPath => return err,
        else => return error.BackendAlreadyOwned,
    };
    defer module_guard.closeHandle(lock);
    const port = try std.fmt.parseInt(u16, u.option(args, "--port") orelse "8865", 10);
    var server = try (try std.net.Address.parseIp4("127.0.0.1", port)).listen(.{ .force_nonblocking = true });
    var server_open = true;
    defer if (server_open) server.deinit();
    const python = try module_guard.resolvePythonArg(a, u.option(args, "--python"));
    defer a.free(python);
    var controller = try Controller.init(root, home, python, server.listen_address.getPort(), try std.fmt.parseInt(u16, u.option(args, "--telemetry-port") orelse "8866", 10));
    defer controller.deinit();
    var nonce: [32]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    const token = try u.fmt("{s}", .{std.fmt.fmtSliceHexLower(&nonce)});
    defer a.free(token);
    var web_nonce: [32]u8 = undefined;
    std.crypto.random.bytes(&web_nonce);
    const web_token = try u.fmt("{s}", .{std.fmt.fmtSliceHexLower(&web_nonce)});
    defer a.free(web_token);
    const url = try u.fmt("http://127.0.0.1:{d}", .{controller.port});
    defer a.free(url);
    const runtime = try u.join(&.{ home, "runtime.json" });
    defer a.free(runtime);
    const runtime_payload = .{ .pid = c.GetCurrentProcessId(), .scheduler = "zig", .url = url, .port = controller.port, .token = token };
    if (elevated) {
        try u.writeJsonUnderRoot(home, runtime, runtime_payload);
    } else {
        try u.writeJson(runtime, runtime_payload);
    }
    defer u.remove(runtime);
    var publish_in_programdata_web = false;
    if (elevated) {
        if (module_guard.defaultElevatedRuntimeHome(a)) |default_rt| {
            defer a.free(default_rt);
            if (module_guard.canonicalizeLexical(a, home)) |canon_home| {
                defer a.free(canon_home);
                publish_in_programdata_web = std.ascii.eqlIgnoreCase(canon_home, default_rt);
            } else |_| {}
        } else |_| {}
    }
    const web_runtime_dir = if (publish_in_programdata_web) blk: {
        const default_web = try module_guard.defaultWebRuntimeDir(a);
        defer a.free(default_web);
        break :blk try module_guard.ensureAdminWriteUserReadDirectory(a, default_web);
    } else try a.dupe(u8, home);
    defer a.free(web_runtime_dir);
    const web_runtime = try u.join(&.{ web_runtime_dir, "web-runtime.json" });
    defer a.free(web_runtime);
    if (publish_in_programdata_web) {
        try u.writeJsonUnderRoot(web_runtime_dir, web_runtime, .{ .pid = c.GetCurrentProcessId(), .scheduler = "zig", .url = url, .port = controller.port, .token = web_token, .scope = "web" });
    } else {
        try u.writeJson(web_runtime, .{ .pid = c.GetCurrentProcessId(), .scheduler = "zig", .url = url, .port = controller.port, .token = web_token, .scope = "web" });
    }
    defer u.remove(web_runtime);
    var telemetry_probe = TelemetryProbe{ .controller = &controller };
    try telemetry_probe.start();
    defer telemetry_probe.stop();
    var hook_proof_probe = HookProofProbe{ .controller = &controller };
    try hook_proof_probe.start();
    defer hook_proof_probe.stop();
    var active_connections = std.atomic.Value(usize).init(0);
    var pool: std.Thread.Pool = undefined;
    try pool.init(.{ .allocator = a, .n_jobs = backend_worker_threads });
    defer pool.deinit();
    while (true) {
        try controller.tick();
        if (controller.shouldExit()) break;
        const connection = server.accept() catch |err| {
            if (err != error.WouldBlock) return err;
            _ = try SocketIO.waitReadable(server.stream, 50);
            continue;
        };
        if (active_connections.fetchAdd(1, .acq_rel) >= backend_max_active_connections) {
            _ = active_connections.fetchSub(1, .acq_rel);
            sendBusy(connection.stream);
            connection.stream.close();
            continue;
        }
        pool.spawn(handleConnection, .{ &controller, connection.stream, controller.port, token, web_token, &active_connections }) catch {
            _ = active_connections.fetchSub(1, .acq_rel);
            sendBusy(connection.stream);
            connection.stream.close();
        };
    }
    server.deinit();
    server_open = false;
}
const RuntimeEndpoint = struct {
    port: u16,
    token: []u8,
    from_cache: bool,
    fn deinit(self: RuntimeEndpoint) void {
        a.free(self.token);
    }
};
const RuntimeCache = struct {
    mutex: std.Thread.Mutex = .{},
    path: ?[]u8 = null,
    mtime: i128 = 0,
    port: u16 = 0,
    token: ?[]u8 = null,
    loads: usize = 0,
    fn clearLocked(self: *RuntimeCache) void {
        if (self.path) |p| a.free(p);
        if (self.token) |t| a.free(t);
        self.path = null;
        self.token = null;
        self.mtime = 0;
        self.port = 0;
    }
    fn invalidate(self: *RuntimeCache, path: []const u8) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (self.path) |cached| {
            if (std.mem.eql(u8, cached, path)) self.clearLocked();
        }
    }
    fn get(self: *RuntimeCache, path: []const u8, force_reload: bool) !RuntimeEndpoint {
        self.mutex.lock();
        defer self.mutex.unlock();
        const stat = std.fs.cwd().statFile(path) catch |err| {
            self.clearLocked();
            return err;
        };
        if (!force_reload) {
            if (self.path) |cached_path| {
                if (self.token) |cached_token| {
                    if (std.mem.eql(u8, cached_path, path) and self.mtime == stat.mtime) {
                        return .{ .port = self.port, .token = try a.dupe(u8, cached_token), .from_cache = true };
                    }
                }
            }
        }
        var runtime = u.load(path) catch |err| {
            self.clearLocked();
            return err;
        };
        defer runtime.deinit();
        if (!std.mem.eql(u8, u.string(u.field(runtime.value, "scheduler")) catch "", "zig")) {
            self.clearLocked();
            return error.BackendIsNotZig;
        }
        const port: u16 = std.math.cast(u16, u.number(u.field(runtime.value, "port")) catch |err| {
            self.clearLocked();
            return err;
        }) orelse {
            self.clearLocked();
            return error.InvalidPort;
        };
        const token = u.string(u.field(runtime.value, "token")) catch |err| {
            self.clearLocked();
            return err;
        };
        const cached_path = try a.dupe(u8, path);
        errdefer a.free(cached_path);
        const cached_token = try a.dupe(u8, token);
        errdefer a.free(cached_token);
        const caller_token = try a.dupe(u8, token);
        errdefer a.free(caller_token);
        self.clearLocked();
        self.path = cached_path;
        self.mtime = stat.mtime;
        self.port = port;
        self.token = cached_token;
        self.loads += 1;
        return .{ .port = port, .token = caller_token, .from_cache = false };
    }
};
var runtime_cache = RuntimeCache{};
var web_runtime_cache = RuntimeCache{};
fn sendBackendRequest(port: u16, token: []const u8, action: []const u8, body: []const u8) ![]u8 {
    const stream = try std.net.tcpConnectToAddress(try std.net.Address.parseIp4("127.0.0.1", port));
    defer stream.close();
    var io = try SocketIO.init(stream, 2000);
    const message = try u.fmt("POST /api/backend/{s} HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\nAuthorization: Bearer {s}\r\nContent-Type: application/json\r\nContent-Length: {d}\r\nConnection: close\r\n\r\n{s}", .{ action, port, token, body.len, body });
    defer a.free(message);
    try io.writer().writeAll(message);
    const reply = try io.reader().readAllAlloc(a, 1024 * 1024);
    defer a.free(reply);
    if (std.mem.startsWith(u8, reply, "HTTP/1.1 403 ") or std.mem.startsWith(u8, reply, "HTTP/1.0 403 ")) return error.BackendUnauthorized;
    const start = (std.mem.indexOf(u8, reply, "\r\n\r\n") orelse return error.BadResponse) + 4;
    if (!std.mem.startsWith(u8, reply, "HTTP/1.1 200 ") and !std.mem.startsWith(u8, reply, "HTTP/1.0 200 ")) {
        if (std.mem.startsWith(u8, reply, "HTTP/1.1 409 ") or std.mem.startsWith(u8, reply, "HTTP/1.0 409 ")) {
            if (u.parse(reply[start..])) |document_value| {
                var document = document_value;
                defer document.deinit();
                const code = u.string(u.field(document.value, "error")) catch "";
                if (std.mem.eql(u8, code, "BinauralPreviewUnavailable")) return error.BinauralPreviewUnavailable;
                if (std.mem.eql(u8, code, "StalePreviewSession")) return error.StalePreviewSession;
            } else |_| {}
        }
        if (std.mem.startsWith(u8, reply, "HTTP/1.1 503 ") or std.mem.startsWith(u8, reply, "HTTP/1.0 503 ")) return error.BackendUnavailable;
        return error.BackendRejected;
    }
    return a.dupe(u8, reply[start..]);
}
fn requestWithCache(cache: *RuntimeCache, path: []const u8, action: []const u8, body: []const u8) ![]u8 {
    var retried = false;
    while (true) {
        const endpoint = try cache.get(path, retried);
        defer endpoint.deinit();
        const response = sendBackendRequest(endpoint.port, endpoint.token, action, body) catch |err| {
            const stale_err = err == error.ConnectionRefused or err == error.BackendUnauthorized;
            if (!retried and endpoint.from_cache and stale_err) {
                cache.invalidate(path);
                retried = true;
                continue;
            }
            if (stale_err) cache.invalidate(path);
            return if (err == error.BackendUnauthorized) error.BackendRejected else err;
        };
        return response;
    }
}
pub fn request(home: []const u8, action: []const u8, value: anytype) ![]u8 {
    const path = try u.join(&.{ home, "runtime.json" });
    defer a.free(path);
    const body = try u.json(value);
    defer a.free(body);
    return requestWithCache(&runtime_cache, path, action, body);
}
pub fn requestWeb(runtime_dir: []const u8, fallback_web_dir: ?[]const u8, allow_runtime_fallback: bool, action: []const u8, value: anytype) ![]u8 {
    if (!isWebAllowedAction(action)) return error.BackendRejected;
    const body = try u.json(value);
    defer a.free(body);
    const web_path = try u.join(&.{ runtime_dir, "web-runtime.json" });
    defer a.free(web_path);
    return requestWithCache(&web_runtime_cache, web_path, action, body) catch |err| {
        if (err == error.FileNotFound) {
            if (fallback_web_dir) |fb_dir| {
                const fb_web_path = try u.join(&.{ fb_dir, "web-runtime.json" });
                defer a.free(fb_web_path);
                return requestWithCache(&web_runtime_cache, fb_web_path, action, body);
            }
            if (allow_runtime_fallback) {
                const fallback_path = try u.join(&.{ runtime_dir, "runtime.json" });
                defer a.free(fallback_path);
                return requestWithCache(&runtime_cache, fallback_path, action, body);
            }
        }
        return err;
    };
}

test "replacement backend retires an orphan and repeated recovery has consistent status" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    try temp.dir.makePath("observed");
    const dead: u32 = 0xfffffffc;
    const session_path = try u.join(&.{ home, "session.json" });
    defer a.free(session_path);
    try u.writeJson(session_path, .{ .id = "reboot", .outputDirectory = home, .ownerPid = dead, .orchestratorPid = dead, .endpoint = "fixture", .state = "running" });
    const marker = try u.join(&.{ home, "observed/hook-session.json" });
    defer a.free(marker);
    try u.writeJson(marker, .{ .hookGeneration = 2, .pid = dead, .created = @as(u64, 1) });
    const config_path = try u.join(&.{ home, "observed/hook-config-test.bin" });
    defer a.free(config_path);
    var config = std.mem.zeroes(c.HookConfig);
    config.magic = c.NSP_HOOK_MAGIC;
    config.size = @sizeOf(c.HookConfig);
    config.host_pid = dead;
    config.target_created = 1;
    try u.write(config_path, std.mem.asBytes(&config));
    const runtime = try u.join(&.{ home, "runtime.json" });
    defer a.free(runtime);
    try u.writeJson(runtime, .{ .pid = c.GetCurrentProcessId(), .scheduler = "zig" });
    var controller = try Controller.init(home, home, "unused", 0, 0);
    const Audio = struct {
        fn absent() anyerror!u32 {
            return error.NoAudioHost;
        }
    };
    controller.audioPid = Audio.absent;
    try std.testing.expectEqualStrings("recovery-required", controller.state);
    var empty = try u.parse("{}");
    defer empty.deinit();
    // Stop has no owned child after a restart. Recovery must still work.
    try std.testing.expectError(error.OwnershipUnknown, controller.command("stop-session", empty.value));
    config.host_pid = c.GetCurrentProcessId();
    try u.write(config_path, std.mem.asBytes(&config));
    try std.testing.expectError(error.StopEvidenceRequired, controller.command("recover", empty.value));
    config.host_pid = dead;
    try u.write(config_path, std.mem.asBytes(&config));
    var wrong = try u.parse("{\"ownerPid\":1,\"sessionId\":\"other\"}");
    defer wrong.deinit();
    try std.testing.expectError(error.OwnerConflict, controller.command("recover", wrong.value));
    const started = c.GetTickCount64();
    const recovered = try controller.command("recover", empty.value);
    defer a.free(recovered);
    var readback = try u.parse(recovered);
    defer readback.deinit();
    try std.testing.expectEqualStrings("stopped", try u.string(u.field(readback.value, "sessionState")));
    try std.testing.expect(u.field(readback.value, "error") == .null);
    const repeated = try controller.command("recover", empty.value);
    defer a.free(repeated);
    const status = try controller.command("status", empty.value);
    defer a.free(status);
    var observed = try u.parse(status);
    defer observed.deinit();
    try std.testing.expectEqualStrings("stopped", try u.string(u.field(observed.value, "sessionState")));
    var saved = try u.load(session_path);
    defer saved.deinit();
    try std.testing.expectEqualStrings("stopped", try u.string(u.field(saved.value, "state")));
    const report = try u.join(&.{ home, "endpoint.json" });
    defer a.free(report);
    try std.testing.expect(!u.exists(report));
    const restarted = try Controller.init(home, home, "unused", 0, 0);
    try std.testing.expectEqualStrings("idle", restarted.state);
    std.debug.print("orphan recovery and repeated state readback: {d} ms\n", .{c.GetTickCount64() - started});

    // Exercise the actual control adapter against a replacement HTTP backend.
    // The owned fixture supplies audio-host absence without touching real audio.
    const lock_path = try u.join(&.{ home, "owner.lock" });
    defer a.free(lock_path);
    const wide = try u.wide(lock_path);
    defer a.free(wide);
    const lock = c.CreateFileW(wide.ptr, c.GENERIC_READ | c.GENERIC_WRITE, 0, null, c.OPEN_ALWAYS, c.FILE_ATTRIBUTE_NORMAL, null);
    try std.testing.expect(lock != c.INVALID_HANDLE_VALUE);
    defer _ = c.CloseHandle(lock);
    var server = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    defer server.deinit();
    try u.writeJson(runtime, .{ .pid = c.GetCurrentProcessId(), .scheduler = "zig", .port = server.listen_address.getPort(), .token = "owned-test" });
    const Server = struct {
        fn run(listener: *std.net.Server, manager: *Controller, stop: *std.atomic.Value(bool)) void {
            while (!stop.load(.acquire)) {
                const connection = listener.accept() catch {
                    c.Sleep(1);
                    continue;
                };
                defer connection.stream.close();
                _ = handle(manager, connection.stream, listener.listen_address.getPort(), "owned-test", null) catch {};
            }
        }
    };
    for ([_][]const u8{ "status", "stop", "emergency-stop", "start" }) |mode| {
        controller.state = "recovery-required";
        controller.err = "Previous session requires confirmed stop and endpoint restore";
        try controller.save();
        var stop = std.atomic.Value(bool).init(false);
        const thread = try std.Thread.spawn(.{}, Server.run, .{ &server, &controller, &stop });
        defer {
            stop.store(true, .release);
            thread.join();
        }
        const before = std.time.nanoTimestamp();
        if (std.mem.eql(u8, mode, "start")) {
            // An invalid new format stops before audio effects, after recovery.
            try std.testing.expectEqual(@as(u8, 20), try @import("control.zig").run(&.{ "scheduler", mode, "--owner-pid", "1", "--endpoint", "fixture", "--spatial-format", "InvalidFormat" }, home, home));
            const failure_path = try u.join(&.{ home, "last-error.json" });
            defer a.free(failure_path);
            var failure = try u.load(failure_path);
            defer failure.deinit();
            try std.testing.expectEqualStrings("InvalidConfig", try u.string(u.field(failure.value, "error")));
        } else {
            try std.testing.expectEqual(@as(u8, 10), try @import("control.zig").run(&.{ "scheduler", mode, "--request-id", "owned-recovery" }, home, home));
        }
        for (0..3) |_| try std.testing.expectEqual(@as(u8, 10), try @import("control.zig").run(&.{ "scheduler", "status" }, home, home));
        const latest = try request(home, "status", struct {}{});
        defer a.free(latest);
        var checked = try u.parse(latest);
        defer checked.deinit();
        try std.testing.expectEqualStrings("stopped", try u.string(u.field(checked.value, "sessionState")));
        try std.testing.expect(u.field(checked.value, "error") == .null);
        var disk = try u.load(session_path);
        defer disk.deinit();
        try std.testing.expectEqualStrings("stopped", try u.string(u.field(disk.value, "state")));
        std.debug.print("{s} recovery + 3 adapter reads + backend read: {d} us\n", .{ mode, @divTrunc(std.time.nanoTimestamp() - before, 1000) });
    }
}

test "telemetryLive queries /v1/status and maps 200 and 404" {
    var server = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    defer server.deinit();
    const port = server.listen_address.getPort();
    var saw_status_path = std.atomic.Value(u32).init(0);
    const MockTelemetry = struct {
        fn run(listener: *std.net.Server, seen: *std.atomic.Value(u32)) void {
            const replies = [_][]const u8{
                "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"status\":\"live\"}",
                "HTTP/1.1 404 Not Found\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 34\r\nConnection: close\r\n\r\n{\"error\":\"not-found-or-not-ready\"}",
            };
            for (replies) |reply| {
                const connection = while (true) {
                    const accepted = listener.accept() catch |err| {
                        if (err != error.WouldBlock) return;
                        _ = SocketIO.waitReadable(listener.stream, 50) catch return;
                        continue;
                    };
                    break accepted;
                };
                defer connection.stream.close();
                var io = SocketIO.init(connection.stream, 2000) catch return;
                var req: [256]u8 = undefined;
                const count = io.read(&req) catch return;
                const expected_head = u.fmt("GET /v1/status HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\n", .{listener.listen_address.getPort()}) catch return;
                defer a.free(expected_head);
                if (std.mem.startsWith(u8, req[0..count], expected_head)) {
                    _ = seen.fetchAdd(1, .release);
                }
                io.writer().writeAll(reply) catch return;
            }
        }
    };
    const thread = try std.Thread.spawn(.{}, MockTelemetry.run, .{ &server, &saw_status_path });
    var thread_joined = false;
    defer if (!thread_joined) thread.join();
    try std.testing.expect(telemetryLive(port));
    try std.testing.expect(!telemetryLive(port));
    thread.join();
    thread_joined = true;
    try std.testing.expectEqual(@as(u32, 2), saw_status_path.load(.acquire));
}

test "runtime.json cache parses once and reloads on token or port change" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const runtime = try u.join(&.{ home, "runtime.json" });
    defer a.free(runtime);
    var controller = Controller{ .root = home, .home = home, .python = "unused", .port = 0, .telemetryPort = 0 };
    var server1 = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    var server1_open = true;
    defer if (server1_open) server1.deinit();
    const tokens = [_][]const u8{ "token-1", "token-2", "token-3" };
    var token_index = std.atomic.Value(usize).init(0);
    var stop1 = std.atomic.Value(bool).init(false);
    const MockBackend = struct {
        fn run(listener: *std.net.Server, manager: *Controller, stop: *std.atomic.Value(bool), idx: *std.atomic.Value(usize), all_tokens: *const [3][]const u8) void {
            while (!stop.load(.acquire)) {
                const connection = listener.accept() catch |err| {
                    if (err != error.WouldBlock) break;
                    _ = SocketIO.waitReadable(listener.stream, 20) catch break;
                    continue;
                };
                defer connection.stream.close();
                _ = handle(manager, connection.stream, listener.listen_address.getPort(), all_tokens[idx.load(.acquire)], null) catch {};
            }
        }
    };
    const thread1 = try std.Thread.spawn(.{}, MockBackend.run, .{ &server1, &controller, &stop1, &token_index, &tokens });
    var thread1_joined = false;
    defer if (!thread1_joined) {
        stop1.store(true, .release);
        thread1.join();
    };
    try u.writeJson(runtime, .{ .pid = c.GetCurrentProcessId(), .scheduler = "zig", .port = server1.listen_address.getPort(), .token = "token-1" });
    runtime_cache.invalidate(runtime);
    const loads_before = runtime_cache.loads;
    for (0..3) |_| {
        const reply = try request(home, "status", struct {}{});
        defer a.free(reply);
        var parsed = try u.parse(reply);
        defer parsed.deinit();
        try std.testing.expectEqualStrings("ready", try u.string(u.field(parsed.value, "backend")));
    }
    try std.testing.expectEqual(loads_before + 1, runtime_cache.loads);

    // Rotate token on same port; cache reloads transparently via mtime or 403.
    token_index.store(1, .release);
    try u.writeJson(runtime, .{ .pid = c.GetCurrentProcessId(), .scheduler = "zig", .port = server1.listen_address.getPort(), .token = "token-2" });
    const after_token = try request(home, "status", struct {}{});
    defer a.free(after_token);
    try std.testing.expectEqual(loads_before + 2, runtime_cache.loads);

    // Stop server1 and move backend to a new port and token.
    stop1.store(true, .release);
    thread1.join();
    thread1_joined = true;
    server1.deinit();
    server1_open = false;

    var server2 = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    defer server2.deinit();
    var stop2 = std.atomic.Value(bool).init(false);
    token_index.store(2, .release);
    const thread2 = try std.Thread.spawn(.{}, MockBackend.run, .{ &server2, &controller, &stop2, &token_index, &tokens });
    defer {
        stop2.store(true, .release);
        thread2.join();
    }
    try u.writeJson(runtime, .{ .pid = c.GetCurrentProcessId(), .scheduler = "zig", .port = server2.listen_address.getPort(), .token = "token-3" });
    const after_port = try request(home, "status", struct {}{});
    defer a.free(after_port);
    try std.testing.expectEqual(loads_before + 3, runtime_cache.loads);
}

test "SocketIO.waitReadable wakes immediately on connect and honors timeout" {
    var server = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    defer server.deinit();
    try std.testing.expect(!(try SocketIO.waitReadable(server.stream, 50)));
    const Client = struct {
        fn connect(address: std.net.Address) void {
            c.Sleep(5);
            const stream = std.net.tcpConnectToAddress(address) catch return;
            stream.close();
        }
    };
    const before = std.time.nanoTimestamp();
    const thread = try std.Thread.spawn(.{}, Client.connect, .{server.listen_address});
    defer thread.join();
    try std.testing.expect(try SocketIO.waitReadable(server.stream, 2000));
    const elapsed_ms = @divTrunc(std.time.nanoTimestamp() - before, 1_000_000);
    try std.testing.expect(elapsed_ms < 500);
    const connection = try server.accept();
    connection.stream.close();
}

test "Controller.status reads cached atomic telemetry flag without blocking and resets on non-running state" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    // Open a listening socket that accepts connections and never replies (stalled telemetry).
    var stalled = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    defer stalled.deinit();
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = stalled.listen_address.getPort(),
        .state = "running",
    };
    const before = std.time.nanoTimestamp();
    const initial = try controller.status();
    defer a.free(initial);
    const elapsed_ms = @divTrunc(std.time.nanoTimestamp() - before, 1_000_000);
    try std.testing.expect(elapsed_ms < 100);
    var parsed_initial = try u.parse(initial);
    defer parsed_initial.deinit();
    try std.testing.expectEqualStrings("waiting-or-stale", try u.string(u.field(parsed_initial.value, "dataState")));

    controller.updateTelemetry(controller.hook_proof_generation, true, null);
    const live_json = try controller.status();
    defer a.free(live_json);
    var parsed_live = try u.parse(live_json);
    defer parsed_live.deinit();
    try std.testing.expectEqualStrings("live", try u.string(u.field(parsed_live.value, "dataState")));

    // Leaving running state resets telemetry_live immediately and reports disconnected.
    controller.mutex.lock();
    controller.state = "stopped";
    controller.mutex.unlock();
    const stopped_json = try controller.status();
    defer a.free(stopped_json);
    var parsed_stopped = try u.parse(stopped_json);
    defer parsed_stopped.deinit();
    try std.testing.expectEqualStrings("disconnected", try u.string(u.field(parsed_stopped.value, "dataState")));
    try std.testing.expect(!controller.telemetry_live.load(.acquire));
}

test "TelemetryProbe updates Controller.telemetry_live asynchronously while running" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    var server = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    defer server.deinit();
    var stop_mock = std.atomic.Value(bool).init(false);
    const MockTelemetry = struct {
        fn run(listener: *std.net.Server, stop: *std.atomic.Value(bool)) void {
            const reply = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"status\":\"live\"}";
            while (!stop.load(.acquire)) {
                const connection = listener.accept() catch |err| {
                    if (err != error.WouldBlock) break;
                    _ = SocketIO.waitReadable(listener.stream, 20) catch break;
                    continue;
                };
                defer connection.stream.close();
                var io = SocketIO.init(connection.stream, 500) catch continue;
                var req: [256]u8 = undefined;
                _ = io.read(&req) catch continue;
                io.writer().writeAll(reply) catch continue;
            }
        }
    };
    const mock_thread = try std.Thread.spawn(.{}, MockTelemetry.run, .{ &server, &stop_mock });
    defer {
        stop_mock.store(true, .release);
        mock_thread.join();
    }
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = server.listen_address.getPort(),
        .state = "running",
    };
    var probe = TelemetryProbe{ .controller = &controller, .interval_ms = 50 };
    try probe.start();
    defer probe.stop();
    const deadline = c.GetTickCount64() + 2000;
    while (!controller.telemetry_live.load(.acquire) and c.GetTickCount64() < deadline) {
        c.Sleep(10);
    }
    try std.testing.expect(controller.telemetry_live.load(.acquire));
    controller.mutex.lock();
    controller.state = "stopped";
    controller.mutex.unlock();
    const reset_deadline = c.GetTickCount64() + 1000;
    while (controller.telemetry_live.load(.acquire) and c.GetTickCount64() < reset_deadline) {
        c.Sleep(10);
    }
    try std.testing.expect(!controller.telemetry_live.load(.acquire));
}

test "Controller.status does not block while TelemetryProbe request is stalled in flight" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    var server = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    defer server.deinit();
    var probe_in_flight = std.atomic.Value(bool).init(false);
    var release_probe = std.atomic.Value(bool).init(false);
    var saw_bound_host = std.atomic.Value(bool).init(false);
    const StalledTelemetry = struct {
        fn run(
            listener: *std.net.Server,
            in_flight: *std.atomic.Value(bool),
            release: *std.atomic.Value(bool),
            bound_host: *std.atomic.Value(bool),
        ) void {
            const expected_head = u.fmt("GET /v1/status HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\n", .{listener.listen_address.getPort()}) catch return;
            defer a.free(expected_head);
            while (!release.load(.acquire)) {
                const connection = listener.accept() catch |err| {
                    if (err != error.WouldBlock) break;
                    _ = SocketIO.waitReadable(listener.stream, 20) catch break;
                    continue;
                };
                defer connection.stream.close();
                var io = SocketIO.init(connection.stream, 500) catch continue;
                var req: [256]u8 = undefined;
                const count = io.read(&req) catch continue;
                if (std.mem.startsWith(u8, req[0..count], expected_head)) {
                    bound_host.store(true, .release);
                }
                in_flight.store(true, .release);
                while (!release.load(.acquire)) {
                    c.Sleep(5);
                }
            }
        }
    };
    const mock_thread = try std.Thread.spawn(.{}, StalledTelemetry.run, .{ &server, &probe_in_flight, &release_probe, &saw_bound_host });
    defer {
        release_probe.store(true, .release);
        mock_thread.join();
    }
    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = server.listen_address.getPort(),
        .state = "running",
    };
    var probe = TelemetryProbe{ .controller = &controller, .interval_ms = 50 };
    try probe.start();
    defer probe.stop();
    defer release_probe.store(true, .release);
    const deadline = c.GetTickCount64() + 2000;
    while (!probe_in_flight.load(.acquire) and c.GetTickCount64() < deadline) {
        c.Sleep(5);
    }
    try std.testing.expect(probe_in_flight.load(.acquire));
    try std.testing.expect(saw_bound_host.load(.acquire));
    for (0..5) |_| {
        const before = std.time.nanoTimestamp();
        const status_json = try controller.status();
        defer a.free(status_json);
        const elapsed_ms = @divTrunc(std.time.nanoTimestamp() - before, 1_000_000);
        try std.testing.expect(elapsed_ms < 100);
        var parsed = try u.parse(status_json);
        defer parsed.deinit();
        try std.testing.expectEqualStrings("running", try u.string(u.field(parsed.value, "sessionState")));
        try std.testing.expectEqualStrings("waiting-or-stale", try u.string(u.field(parsed.value, "dataState")));
    }
}

test "handle enforces loopback Host, Origin, and Sec-Fetch-Site validation" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    var server = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    defer server.deinit();
    const port = server.listen_address.getPort();
    var controller = Controller{ .root = home, .home = home, .python = "unused", .port = port, .telemetryPort = 0 };
    const Client = struct {
        fn send(address: std.net.Address, payload: []const u8, out: []u8, out_len: *usize) void {
            const stream = std.net.tcpConnectToAddress(address) catch return;
            defer stream.close();
            var io = SocketIO.init(stream, 2000) catch return;
            io.writer().writeAll(payload) catch return;
            var total: usize = 0;
            while (total < out.len) {
                const count = io.read(out[total..]) catch break;
                if (count == 0) break;
                total += count;
            }
            out_len.* = total;
        }
    };
    const valid_get = try u.fmt("GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\nConnection: close\r\n\r\n", .{port});
    defer a.free(valid_get);
    const rebind_get = try u.fmt("GET /api/backend/status HTTP/1.1\r\nHost: rebind.example:{d}\r\nConnection: close\r\n\r\n", .{port});
    defer a.free(rebind_get);
    const missing_host_get = "GET /api/backend/status HTTP/1.1\r\nConnection: close\r\n\r\n";
    const duplicate_host_get = try u.fmt("GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\nHost: 127.0.0.1:{d}\r\nConnection: close\r\n\r\n", .{ port, port });
    defer a.free(duplicate_host_get);
    const bad_origin_get = try u.fmt("GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\nOrigin: https://evil.example\r\nConnection: close\r\n\r\n", .{port});
    defer a.free(bad_origin_get);
    const cross_site_get = try u.fmt("GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\nSec-Fetch-Site: cross-site\r\nConnection: close\r\n\r\n", .{port});
    defer a.free(cross_site_get);
    const post_with_origin = try u.fmt("POST /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\nOrigin: http://127.0.0.1:{d}\r\nAuthorization: Bearer secret-token\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}", .{ port, port });
    defer a.free(post_with_origin);

    const Case = struct {
        payload: []const u8,
        expect_bad_request: bool,
        expected_prefix: []const u8,
    };
    const cases = [_]Case{
        .{ .payload = valid_get, .expect_bad_request = false, .expected_prefix = "HTTP/1.1 200 " },
        .{ .payload = rebind_get, .expect_bad_request = false, .expected_prefix = "HTTP/1.1 403 " },
        .{ .payload = missing_host_get, .expect_bad_request = false, .expected_prefix = "HTTP/1.1 403 " },
        .{ .payload = duplicate_host_get, .expect_bad_request = true, .expected_prefix = "" },
        .{ .payload = bad_origin_get, .expect_bad_request = false, .expected_prefix = "HTTP/1.1 403 " },
        .{ .payload = cross_site_get, .expect_bad_request = false, .expected_prefix = "HTTP/1.1 403 " },
        .{ .payload = post_with_origin, .expect_bad_request = false, .expected_prefix = "HTTP/1.1 403 " },
    };
    for (cases) |case| {
        var reply_buf: [4096]u8 = undefined;
        var reply_len: usize = 0;
        const thread = try std.Thread.spawn(.{}, Client.send, .{ server.listen_address, case.payload, reply_buf[0..], &reply_len });
        const connection = while (true) {
            const accepted = server.accept() catch |err| {
                if (err != error.WouldBlock) {
                    thread.join();
                    return err;
                }
                _ = try SocketIO.waitReadable(server.stream, 50);
                continue;
            };
            break accepted;
        };
        const result = handle(&controller, connection.stream, port, "secret-token", null);
        connection.stream.close();
        thread.join();
        if (case.expect_bad_request) {
            try std.testing.expectError(error.BadRequest, result);
        } else {
            try std.testing.expectEqual(false, try result);
            try std.testing.expect(std.mem.startsWith(u8, reply_buf[0..reply_len], case.expected_prefix));
        }
    }
}

test "syncTestSignalStatus caches unchanged status file, reloads on change, and resets on session stop" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output1 = try u.join(&.{ home, "sessions", "cache-session-1" });
    defer a.free(output1);
    const output2 = try u.join(&.{ home, "sessions", "cache-session-2" });
    defer a.free(output2);

    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{
            .id = "cache-session-1",
            .outputDirectory = output1,
            .config = .{},
            .ownerPid = 123,
            .endpoint = "fixture",
            .orchestratorPid = 456,
        },
    };
    defer controller.resetTestSignalStatusCache();

    // Missing status file performs zero loads.
    for (0..10) |_| controller.syncTestSignalStatus();
    try std.testing.expectEqual(@as(u64, 0), controller.test_signal_status_loads);

    // Writing test-signal-status.json parses once across repeated 50 ms ticks.
    const status_path1 = try u.join(&.{ output1, "observed", "test-signal-status.json" });
    defer a.free(status_path1);
    try u.writeJson(status_path1, .{
        .revision = @as(u64, 1),
        .active = true,
        .waveform = "pink",
        .channel = @as(u32, 0),
        .remainingMs = @as(u64, 10_000),
        .@"error" = @as(?[]const u8, null),
    });
    for (0..20) |_| controller.syncTestSignalStatus();
    try std.testing.expectEqual(@as(u64, 1), controller.test_signal_status_loads);
    try std.testing.expect(controller.test_signal_active);

    // Local lease-expiry fallback still fires when file is unchanged and lease expires.
    controller.test_signal_expires_at_ms = 1;
    controller.syncTestSignalStatus();
    try std.testing.expectEqual(@as(u64, 1), controller.test_signal_status_loads);
    try std.testing.expect(!controller.test_signal_active);

    // Updating the file triggers an immediate reload.
    try u.writeJson(status_path1, .{
        .revision = @as(u64, 2),
        .active = true,
        .waveform = "sine",
        .channel = @as(u32, 1),
        .remainingMs = @as(u64, 12_345),
        .@"error" = @as(?[]const u8, null),
    });
    controller.syncTestSignalStatus();
    try std.testing.expectEqual(@as(u64, 2), controller.test_signal_status_loads);
    try std.testing.expect(controller.test_signal_active);
    try std.testing.expectEqualStrings("sine", controller.test_signal_waveform);

    // Stopping session resets cache so restarting on the same directory reloads.
    controller.state = "stopped";
    controller.syncTestSignalStatus();
    try std.testing.expect(controller.test_signal_status_dir == null);
    controller.state = "running";
    controller.syncTestSignalStatus();
    try std.testing.expectEqual(@as(u64, 3), controller.test_signal_status_loads);

    // Changing outputDirectory resets cache and loads the new session's status file.
    const status_path2 = try u.join(&.{ output2, "observed", "test-signal-status.json" });
    defer a.free(status_path2);
    try u.writeJson(status_path2, .{
        .revision = @as(u64, 3),
        .active = true,
        .waveform = "white",
        .channel = @as(u32, 2),
        .remainingMs = @as(u64, 15_000),
        .@"error" = @as(?[]const u8, null),
    });
    controller.session.?.outputDirectory = output2;
    controller.syncTestSignalStatus();
    try std.testing.expectEqual(@as(u64, 4), controller.test_signal_status_loads);
    try std.testing.expectEqualStrings("white", controller.test_signal_waveform);
}

test "HTTP status observation returns checkedAt without flushing hook-status markers" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    var controller = Controller{ .root = home, .home = home, .python = "unused", .port = 0, .telemetryPort = 0 };
    const reply = try controller.status();
    defer a.free(reply);
    var parsed = try u.parse(reply);
    defer parsed.deinit();
    try std.testing.expectEqualStrings("idle", try u.string(u.field(parsed.value, "sessionState")));
    try std.testing.expect((try u.number(u.field(parsed.value, "checkedAt"))) > 0);
    try std.testing.expectEqual(@as(u64, 10), try u.number(u.field(parsed.value, "observedCode")));
    try std.testing.expect(u.yes(u.field(parsed.value, "hookVerified")));
    const json_marker = try u.join(&.{ home, "hook-status.json" });
    defer a.free(json_marker);
    const ini_marker = try u.join(&.{ home, "hook-status.ini" });
    defer a.free(ini_marker);
    try std.testing.expect(!u.exists(json_marker));
    try std.testing.expect(!u.exists(ini_marker));

    // Running controller without a session marker must fail closed instead of proving stopped/running.
    controller.state = "running";
    const missing_marker_reply = try controller.status();
    defer a.free(missing_marker_reply);
    var missing_parsed = try u.parse(missing_marker_reply);
    defer missing_parsed.deinit();
    try std.testing.expectEqual(@as(u64, 20), try u.number(u.field(missing_parsed.value, "observedCode")));
    try std.testing.expect(!u.yes(u.field(missing_parsed.value, "hookVerified")));
}

test "evaluateObservedStatus fails closed on backend/hook disagreement and incomplete teardown" {
    // Agreement: running + hook enabled -> verified 0 (NSP_RUNNING).
    const running_ok = Controller.evaluateObservedStatus("running", true, false, false);
    try std.testing.expect(running_ok.verified and running_ok.code == 0);
    // Disagreement: backend says running, hook is off -> fail closed (20).
    const running_hook_off = Controller.evaluateObservedStatus("running", false, true, true);
    try std.testing.expect(!running_hook_off.verified and running_hook_off.code == 20);
    // Disagreement: backend says stopped/idle, hook is still enabled -> fail closed (20).
    const stopped_hook_on = Controller.evaluateObservedStatus("stopped", true, false, true);
    try std.testing.expect(!stopped_hook_on.verified and stopped_hook_on.code == 20);
    const idle_hook_on = Controller.evaluateObservedStatus("idle", true, false, true);
    try std.testing.expect(!idle_hook_on.verified and idle_hook_on.code == 20);
    // Incomplete teardown: backend stopped + hook off, teardown incomplete -> fail closed (20).
    const incomplete_teardown = Controller.evaluateObservedStatus("stopped", false, true, false);
    try std.testing.expect(!incomplete_teardown.verified and incomplete_teardown.code == 20);
    // Complete teardown: backend stopped + hook off + teardown complete -> verified 10 (NSP_STOPPED).
    const stopped_ok = Controller.evaluateObservedStatus("stopped", false, true, true);
    try std.testing.expect(stopped_ok.verified and stopped_ok.code == 10);
    // Faulted/recovery-required must remain unverified so control.zig handles recovery.
    const faulted = Controller.evaluateObservedStatus("faulted", false, true, true);
    try std.testing.expect(!faulted.verified and faulted.code == 20);
    const recovery = Controller.evaluateObservedStatus("recovery-required", false, true, true);
    try std.testing.expect(!recovery.verified and recovery.code == 20);
    // Ambiguous hook state (neither enabled nor off, e.g. state 0) -> fail closed (20).
    const ambiguous = Controller.evaluateObservedStatus("running", false, false, false);
    try std.testing.expect(!ambiguous.verified and ambiguous.code == 20);
    // Transitions: starting/stopping -> verified 11 (NSP_BUSY).
    const starting = Controller.evaluateObservedStatus("starting", true, false, false);
    try std.testing.expect(starting.verified and starting.code == 11);
    const stopping = Controller.evaluateObservedStatus("stopping", false, true, false);
    try std.testing.expect(stopping.verified and stopping.code == 11);
}

test "statusLocked surfaces structured fault from start-error.json and aoip-output-fault.json" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "fault-test" });
    defer a.free(output);
    const start_error_path = try u.join(&.{ output, "observed", "start-error.json" });
    defer a.free(start_error_path);
    try u.writeJson(start_error_path, .{ .errorName = "HookStartTimeout" });
    const session_path = try u.join(&.{ home, "session.json" });
    defer a.free(session_path);
    try u.writeJson(session_path, .{
        .id = "fault-test",
        .outputDirectory = output,
        .ownerPid = 123,
        .endpoint = "fixture",
        .state = "running",
    });

    var controller = try Controller.init(home, home, "unused", 0, 0);
    defer controller.clearFaultLocked();
    try std.testing.expectEqualStrings("recovery-required", controller.state);
    const status_bytes = try controller.status();
    defer a.free(status_bytes);
    var parsed = try u.parse(status_bytes);
    defer parsed.deinit();
    const fault_val = u.field(parsed.value, "fault");
    try std.testing.expectEqualStrings("hook_activation", try u.string(u.field(fault_val, "category")));
    try std.testing.expectEqualStrings("HookStartTimeout", try u.string(u.field(fault_val, "code")));
    try std.testing.expectEqualStrings("Audio hook activation failed", try u.string(u.field(parsed.value, "error")));

    u.remove(start_error_path);
    const aoip_fault_path = try u.join(&.{ output, "observed", "aoip-output-fault.json" });
    defer a.free(aoip_fault_path);
    try u.writeJson(aoip_fault_path, .{ .fault = @as(u32, 4), .captureAction = "unchanged" });
    controller.setFaultLocked("UncleanExit", null);
    const aoip_bytes = try controller.status();
    defer a.free(aoip_bytes);
    var aoip_parsed = try u.parse(aoip_bytes);
    defer aoip_parsed.deinit();
    const aoip_val = u.field(aoip_parsed.value, "fault");
    try std.testing.expectEqualStrings("aoip_output", try u.string(u.field(aoip_val, "category")));
    try std.testing.expectEqualStrings("AoipOutputFault(4)", try u.string(u.field(aoip_val, "code")));
}

test "split-token authorization allows read/DSP web actions and returns 403 for privileged lifecycle actions" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    var controller = Controller{ .root = home, .home = home, .python = "unused", .port = 0, .telemetryPort = 0 };
    var server = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    defer server.deinit();
    const port = server.listen_address.getPort();
    const admin_token = "admin-token-0123456789abcdef0123456789abcdef";
    const web_token = "web-token-fedcba9876543210fedcba9876543210";

    const Client = struct {
        fn send(address: std.net.Address, payload: []const u8, out: []u8, out_len: *usize) void {
            const client = std.net.tcpConnectToAddress(address) catch return;
            defer client.close();
            client.writeAll(payload) catch return;
            var total: usize = 0;
            while (total < out.len) {
                const bytes_read = client.read(out[total..]) catch break;
                if (bytes_read == 0) break;
                total += bytes_read;
            }
            out_len.* = total;
        }
    };

    const Case = struct {
        action: []const u8,
        bearer: []const u8,
        expected_prefix: []const u8,
        expected_exit: bool,
    };
    const cases = [_]Case{
        .{ .action = "status", .bearer = web_token, .expected_prefix = "HTTP/1.1 200 ", .expected_exit = false },
        .{ .action = "test-signal-status", .bearer = web_token, .expected_prefix = "HTTP/1.1 200 ", .expected_exit = false },
        .{ .action = "start-session", .bearer = web_token, .expected_prefix = "HTTP/1.1 403 ", .expected_exit = false },
        .{ .action = "stop-session", .bearer = web_token, .expected_prefix = "HTTP/1.1 403 ", .expected_exit = false },
        .{ .action = "recover", .bearer = web_token, .expected_prefix = "HTTP/1.1 403 ", .expected_exit = false },
        .{ .action = "configure", .bearer = web_token, .expected_prefix = "HTTP/1.1 403 ", .expected_exit = false },
        .{ .action = "select-output", .bearer = web_token, .expected_prefix = "HTTP/1.1 403 ", .expected_exit = false },
        .{ .action = "exit", .bearer = web_token, .expected_prefix = "HTTP/1.1 403 ", .expected_exit = false },
        .{ .action = "status", .bearer = "wrong-token", .expected_prefix = "HTTP/1.1 403 ", .expected_exit = false },
        .{ .action = "status", .bearer = admin_token, .expected_prefix = "HTTP/1.1 200 ", .expected_exit = false },
        .{ .action = "exit", .bearer = admin_token, .expected_prefix = "HTTP/1.1 200 ", .expected_exit = true },
    };

    for (cases) |case| {
        const payload = try std.fmt.allocPrint(
            a,
            "POST /api/backend/{s} HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\nAuthorization: Bearer {s}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            .{ case.action, port, case.bearer },
        );
        defer a.free(payload);
        var reply_buf: [4096]u8 = undefined;
        var reply_len: usize = 0;
        const thread = try std.Thread.spawn(.{}, Client.send, .{ server.listen_address, payload, reply_buf[0..], &reply_len });
        const connection = while (true) {
            const accepted = server.accept() catch |err| {
                if (err != error.WouldBlock) {
                    thread.join();
                    return err;
                }
                _ = try SocketIO.waitReadable(server.stream, 50);
                continue;
            };
            break accepted;
        };
        const result = try handle(&controller, connection.stream, port, admin_token, web_token);
        connection.stream.close();
        thread.join();
        try std.testing.expectEqual(case.expected_exit, result);
        try std.testing.expect(std.mem.startsWith(u8, reply_buf[0..reply_len], case.expected_prefix));
    }

    // Duplicate Authorization headers must be rejected as BadRequest even if one matches admin_token.
    const dup_payload = try std.fmt.allocPrint(
        a,
        "POST /api/backend/exit HTTP/1.1\r\nHost: 127.0.0.1:{d}\r\nAuthorization: Bearer {s}\r\nAuthorization: Bearer bogus\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
        .{ port, admin_token },
    );
    defer a.free(dup_payload);
    var dup_reply: [1024]u8 = undefined;
    var dup_len: usize = 0;
    const dup_thread = try std.Thread.spawn(.{}, Client.send, .{ server.listen_address, dup_payload, dup_reply[0..], &dup_len });
    const dup_conn = while (true) {
        const accepted = server.accept() catch |err| {
            if (err != error.WouldBlock) {
                dup_thread.join();
                return err;
            }
            _ = try SocketIO.waitReadable(server.stream, 50);
            continue;
        };
        break accepted;
    };
    const dup_res = handle(&controller, dup_conn.stream, port, admin_token, web_token);
    dup_conn.stream.close();
    dup_thread.join();
    try std.testing.expectError(error.BadRequest, dup_res);
}

test "delayed HookProofProbe does not block concurrent status, tick, or test-signal-status calls" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "probe-concurrency" });
    defer a.free(output);

    const ProbeStub = struct {
        in_flight: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
        calls: std.atomic.Value(u32) = std.atomic.Value(u32).init(0),
        delay_ms: u32 = 500,

        fn observe(input: Controller.HookProofInput, ctx: ?*anyopaque) Controller.HookObservation {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            _ = self.calls.fetchAdd(1, .acq_rel);
            self.in_flight.store(true, .release);
            c.Sleep(self.delay_ms);
            self.in_flight.store(false, .release);
            return if (std.mem.eql(u8, input.state, "running")) .{ .verified = true, .code = 0 } else .{};
        }
    };
    var stub = ProbeStub{};

    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{
            .id = "probe-concurrency",
            .outputDirectory = output,
            .config = .{},
            .ownerPid = 123,
            .endpoint = "fixture",
            .orchestratorPid = 456,
        },
        .hook_proof_observer = ProbeStub.observe,
        .hook_proof_observer_ctx = &stub,
    };
    defer controller.resetTestSignalStatusCache();

    var probe = HookProofProbe{ .controller = &controller, .interval_ms = 1000 };
    try probe.start();
    defer probe.stop();

    const wait_deadline = c.GetTickCount64() + 2000;
    while (!stub.in_flight.load(.acquire) and c.GetTickCount64() < wait_deadline) {
        c.Sleep(5);
    }
    try std.testing.expect(stub.in_flight.load(.acquire));

    const Worker = struct {
        fn run(ctrl: *Controller, max_ns: *std.atomic.Value(i64), failed: *std.atomic.Value(bool)) void {
            var empty = u.parse("{}") catch {
                failed.store(true, .release);
                return;
            };
            defer empty.deinit();
            for (0..10) |_| {
                const t0 = std.time.nanoTimestamp();
                const status_json = ctrl.status() catch {
                    failed.store(true, .release);
                    return;
                };
                a.free(status_json);
                ctrl.tick() catch {
                    failed.store(true, .release);
                    return;
                };
                const ts_json = ctrl.command("test-signal-status", empty.value) catch {
                    failed.store(true, .release);
                    return;
                };
                a.free(ts_json);
                const elapsed: i64 = @intCast(std.time.nanoTimestamp() - t0);
                var prev = max_ns.load(.acquire);
                while (elapsed > prev) {
                    if (max_ns.cmpxchgWeak(prev, elapsed, .acq_rel, .acquire)) |actual| {
                        prev = actual;
                    } else break;
                }
            }
        }
    };

    var max_ns = std.atomic.Value(i64).init(0);
    var failed = std.atomic.Value(bool).init(false);
    var threads: [8]std.Thread = undefined;
    for (&threads) |*slot| {
        slot.* = try std.Thread.spawn(.{}, Worker.run, .{ &controller, &max_ns, &failed });
    }
    for (&threads) |*slot| slot.join();

    try std.testing.expect(!failed.load(.acquire));
    // All 80 concurrent status + tick + test-signal-status batches must complete well below the 500 ms probe delay.
    try std.testing.expect(@divTrunc(max_ns.load(.acquire), 1_000_000) < 100);
    // Probe frequency is decoupled from the 80 status polls.
    try std.testing.expect(stub.calls.load(.acquire) <= 2);

    // Wait for the in-flight probe to finish and commit verified running proof.
    const commit_deadline = c.GetTickCount64() + 2000;
    while (c.GetTickCount64() < commit_deadline) {
        const reply = try controller.status();
        defer a.free(reply);
        var parsed = try u.parse(reply);
        defer parsed.deinit();
        if (u.yes(u.field(parsed.value, "hookVerified")) and (u.number(u.field(parsed.value, "observedCode")) catch 20) == 0) {
            return;
        }
        c.Sleep(15);
    }
    return error.ExpectedVerifiedRunningProof;
}

test "stale or timed-out hook proof fails closed while idle without marker stays verified" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "stale-proof" });
    defer a.free(output);

    const CountingStub = struct {
        calls: std.atomic.Value(u32) = std.atomic.Value(u32).init(0),
        fn observe(_: Controller.HookProofInput, ctx: ?*anyopaque) Controller.HookObservation {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            _ = self.calls.fetchAdd(1, .acq_rel);
            return .{};
        }
    };
    var stub = CountingStub{};

    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "idle",
        .hook_proof_observer = CountingStub.observe,
        .hook_proof_observer_ctx = &stub,
    };

    // Idle without a session uses the immediate in-memory fast path without waking or invoking HookProofProbe.
    var probe = HookProofProbe{ .controller = &controller, .interval_ms = 50 };
    try probe.start();
    defer probe.stop();
    c.Sleep(80);
    for ([_][]const u8{ "idle", "stopped" }) |idle_state| {
        controller.mutex.lock();
        controller.state = idle_state;
        controller.mutex.unlock();
        const reply = try controller.status();
        defer a.free(reply);
        var parsed = try u.parse(reply);
        defer parsed.deinit();
        try std.testing.expectEqual(@as(u64, 10), try u.number(u.field(parsed.value, "observedCode")));
        try std.testing.expect(u.yes(u.field(parsed.value, "hookVerified")));
    }
    try std.testing.expectEqual(@as(u32, 0), stub.calls.load(.acquire));

    // Stop probe so we can deterministically inspect fresh vs stale cached proofs while running.
    probe.stop();

    controller.mutex.lock();
    controller.state = "running";
    controller.session = .{
        .id = "stale-proof",
        .outputDirectory = output,
        .config = .{},
        .ownerPid = 123,
        .endpoint = "fixture",
        .orchestratorPid = 456,
    };
    controller.bumpHookProofGenerationLocked();
    const gen = controller.hook_proof_generation;
    controller.mutex.unlock();

    // Active running session with no fresh proof fails closed.
    {
        const reply = try controller.status();
        defer a.free(reply);
        var parsed = try u.parse(reply);
        defer parsed.deinit();
        try std.testing.expectEqual(@as(u64, 20), try u.number(u.field(parsed.value, "observedCode")));
        try std.testing.expect(!u.yes(u.field(parsed.value, "hookVerified")));
    }

    // Fresh proof within the 5-second bound succeeds.
    const now = c.GetTickCount64();
    controller.commitHookProof(gen, "running", .{ .verified = true, .code = 0 }, now);
    {
        const reply = try controller.status();
        defer a.free(reply);
        var parsed = try u.parse(reply);
        defer parsed.deinit();
        try std.testing.expectEqual(@as(u64, 0), try u.number(u.field(parsed.value, "observedCode")));
        try std.testing.expect(u.yes(u.field(parsed.value, "hookVerified")));
    }

    // Proof older than hook_proof_max_age_ms (5000 ms) fails closed.
    const stale_ms = if (now > hook_proof_max_age_ms + 1) now - (hook_proof_max_age_ms + 1) else 0;
    controller.commitHookProof(gen, "running", .{ .verified = true, .code = 0 }, stale_ms);
    {
        controller.mutex.lock();
        const stale_obs = controller.cachedHookObservationLocked(stale_ms + hook_proof_max_age_ms + 1);
        controller.mutex.unlock();
        try std.testing.expectEqual(@as(u8, 20), stale_obs.code);
        try std.testing.expect(!stale_obs.verified);
    }
}

test "HookProofProbe discards stale generation commits and wakes immediately on state transitions" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "gen-transition" });
    defer a.free(output);

    const TransitionStub = struct {
        entered_starting: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
        release_starting: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),

        fn observe(input: Controller.HookProofInput, ctx: ?*anyopaque) Controller.HookObservation {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            if (std.mem.eql(u8, input.state, "starting")) {
                self.entered_starting.store(true, .release);
                while (!self.release_starting.load(.acquire)) {
                    c.Sleep(5);
                }
                return .{ .verified = true, .code = 11 };
            }
            if (std.mem.eql(u8, input.state, "running")) {
                return .{ .verified = true, .code = 0 };
            }
            return .{};
        }
    };
    var stub = TransitionStub{};

    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "starting",
        .session = .{
            .id = "gen-transition",
            .outputDirectory = output,
            .config = .{},
            .ownerPid = 123,
            .endpoint = "fixture",
            .orchestratorPid = 456,
        },
        .hook_proof_observer = TransitionStub.observe,
        .hook_proof_observer_ctx = &stub,
    };

    // Long periodic interval ensures the second probe only happens because bumpHookProofGenerationLocked wakes it.
    var probe = HookProofProbe{ .controller = &controller, .interval_ms = 60_000 };
    try probe.start();
    defer probe.stop();
    defer stub.release_starting.store(true, .release);

    const enter_deadline = c.GetTickCount64() + 2000;
    while (!stub.entered_starting.load(.acquire) and c.GetTickCount64() < enter_deadline) {
        c.Sleep(5);
    }
    try std.testing.expect(stub.entered_starting.load(.acquire));

    // Transition state while the "starting" probe is still in flight.
    controller.mutex.lock();
    controller.state = "running";
    controller.bumpHookProofGenerationLocked();
    controller.mutex.unlock();

    // Release the stale "starting" probe; its commit must be dropped and the probe must wake immediately for "running".
    stub.release_starting.store(true, .release);
    const wake_deadline = c.GetTickCount64() + 2000;
    while (c.GetTickCount64() < wake_deadline) {
        const reply = try controller.status();
        defer a.free(reply);
        var parsed = try u.parse(reply);
        defer parsed.deinit();
        const code = try u.number(u.field(parsed.value, "observedCode"));
        const verified = u.yes(u.field(parsed.value, "hookVerified"));
        // Stale "starting" code 11 must never be committed under "running".
        try std.testing.expect(code != 11);
        if (verified and code == 0) return;
        c.Sleep(10);
    }
    return error.ExpectedImmediateWakeForRunningGeneration;
}

test "idle/stopped controller with orphan disk session.json does not bypass HookProofProbe" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const orphan_output = try u.join(&.{ home, "sessions", "orphan-1" });
    defer a.free(orphan_output);
    try std.fs.cwd().makePath(orphan_output);
    const session_path = try u.join(&.{ home, "session.json" });
    defer a.free(session_path);
    try u.writeJson(session_path, .{
        .id = "orphan-1",
        .outputDirectory = orphan_output,
        .state = "stopped",
        .orchestratorPid = @as(u32, 0),
    });

    const OrphanStub = struct {
        calls: std.atomic.Value(u32) = std.atomic.Value(u32).init(0),
        fn observe(_: Controller.HookProofInput, ctx: ?*anyopaque) Controller.HookObservation {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            _ = self.calls.fetchAdd(1, .acq_rel);
            // Simulate an active/unrestored orphan hook -> fail closed.
            return .{ .verified = false, .code = 20 };
        }
    };
    var stub = OrphanStub{};

    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "idle",
        .session = null,
        .hook_proof_observer = OrphanStub.observe,
        .hook_proof_observer_ctx = &stub,
    };

    // With an orphan session.json on disk, idle/stopped must NOT take the fast path.
    for ([_][]const u8{ "idle", "stopped" }) |idle_state| {
        controller.mutex.lock();
        controller.state = idle_state;
        const fast = controller.isIdleFastPathLocked();
        controller.mutex.unlock();
        try std.testing.expect(!fast);

        const reply = try controller.status();
        defer a.free(reply);
        var parsed = try u.parse(reply);
        defer parsed.deinit();
        try std.testing.expectEqual(@as(u64, 20), try u.number(u.field(parsed.value, "observedCode")));
        try std.testing.expect(!u.yes(u.field(parsed.value, "hookVerified")));
    }

    // HookProofProbe must actually run against the orphan session instead of staying idle.
    var probe = HookProofProbe{ .controller = &controller, .interval_ms = 50 };
    try probe.start();
    defer probe.stop();
    const deadline = c.GetTickCount64() + 2000;
    while (stub.calls.load(.acquire) == 0 and c.GetTickCount64() < deadline) {
        c.Sleep(10);
    }
    try std.testing.expect(stub.calls.load(.acquire) >= 1);
}

test "defaultObserveStatusProof fails closed on corrupt session.json missing outputDirectory" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const session_path = try u.join(&.{ home, "session.json" });
    defer a.free(session_path);

    // Missing outputDirectory field in session.json must fail closed even for stopped/starting states.
    try u.write(session_path, "{\"id\":\"corrupt-1\",\"state\":\"stopped\"}");
    for ([_][]const u8{ "idle", "stopped", "starting", "running" }) |state| {
        const obs = Controller.defaultObserveStatusProof(.{
            .generation = 1,
            .state = state,
            .root = home,
            .home = home,
            .has_session = true,
        }, null);
        try std.testing.expect(!obs.verified);
        try std.testing.expectEqual(@as(u8, 20), obs.code);
    }

    // Malformed JSON in session.json must also fail closed.
    try u.write(session_path, "{not-valid-json");
    const corrupt_obs = Controller.defaultObserveStatusProof(.{
        .generation = 1,
        .state = "stopped",
        .root = home,
        .home = home,
        .has_session = true,
    }, null);
    try std.testing.expect(!corrupt_obs.verified);
    try std.testing.expectEqual(@as(u8, 20), corrupt_obs.code);
}

test "recover synchronously returns verified hook proof both with and without HookProofProbe" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "recover-sync" });
    defer a.free(output);
    try std.fs.cwd().makePath(output);
    const endpoint_report = try u.join(&.{ output, "endpoint.json" });
    defer a.free(endpoint_report);
    try u.writeJson(endpoint_report, .{
        .restored = true,
        .hookCompleted = true,
        .hookExitCode = @as(u32, 0),
        .@"error" = @as(?[]const u8, null),
    });

    const RecoverProbeStub = struct {
        calls: std.atomic.Value(u32) = std.atomic.Value(u32).init(0),
        fn observe(input: Controller.HookProofInput, ctx: ?*anyopaque) Controller.HookObservation {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            _ = self.calls.fetchAdd(1, .acq_rel);
            return Controller.defaultObserveStatusProof(input, null);
        }
    };
    var stub = RecoverProbeStub{};

    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "recovery-required",
        .err = "Previous session requires confirmed stop and endpoint restore",
        .session = .{
            .id = "recover-sync",
            .outputDirectory = output,
            .config = .{},
            .ownerPid = 123,
            .endpoint = "fixture",
            .orchestratorPid = 0,
        },
        .hook_proof_observer = RecoverProbeStub.observe,
        .hook_proof_observer_ctx = &stub,
    };

    var empty = try u.parse("{}");
    defer empty.deinit();

    // Case 1: With HookProofProbe running, recover waits off-lock and synchronously returns verified stopped proof (code 10).
    var probe = HookProofProbe{ .controller = &controller, .interval_ms = 60_000 };
    try probe.start();
    defer probe.stop();

    const reply1 = try controller.command("recover", empty.value);
    defer a.free(reply1);
    var parsed1 = try u.parse(reply1);
    defer parsed1.deinit();
    try std.testing.expectEqualStrings("stopped", try u.string(u.field(parsed1.value, "sessionState")));
    try std.testing.expectEqual(@as(u64, 10), try u.number(u.field(parsed1.value, "observedCode")));
    try std.testing.expect(u.yes(u.field(parsed1.value, "hookVerified")));

    // Case 2: Without HookProofProbe running, recover probes off-lock and still returns verified stopped proof (code 10).
    probe.stop();
    controller.mutex.lock();
    controller.state = "faulted";
    controller.err = "Simulated fault";
    controller.bumpHookProofGenerationLocked();
    controller.mutex.unlock();

    const calls_before = stub.calls.load(.acquire);
    const reply2 = try controller.command("recover", empty.value);
    defer a.free(reply2);
    var parsed2 = try u.parse(reply2);
    defer parsed2.deinit();
    try std.testing.expectEqualStrings("stopped", try u.string(u.field(parsed2.value, "sessionState")));
    try std.testing.expectEqual(@as(u64, 10), try u.number(u.field(parsed2.value, "observedCode")));
    try std.testing.expect(u.yes(u.field(parsed2.value, "hookVerified")));
    try std.testing.expect(stub.calls.load(.acquire) > calls_before);
}

test "defaultObserveStatusProof consumes fresh host proof while running, falls back when stale/missing/transitioning, and caches unchanged session files" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "steady-1" });
    defer a.free(output);
    const observed_dir = try u.join(&.{ output, "observed" });
    defer a.free(observed_dir);
    try std.fs.cwd().makePath(observed_dir);

    const session_path = try u.join(&.{ home, "session.json" });
    defer a.free(session_path);
    try u.writeJson(session_path, .{
        .id = "steady-1",
        .outputDirectory = output,
        .orchestratorPid = @as(u32, 888),
        .state = "running",
    });

    const marker_path = try u.join(&.{ observed_dir, "hook-session.json" });
    defer a.free(marker_path);
    try u.writeJson(marker_path, .{
        .pid = @as(u32, 4242),
        .created = @as(u64, 999001),
        .ownerPid = @as(u32, 123),
        .hostPid = @as(u32, 777),
        .hostCreated = @as(u64, 555001),
        .hookGeneration = @as(u64, 2),
        .scheduler = "zig",
    });

    const proof_path = try u.join(&.{ observed_dir, "hook-status.json" });
    defer a.free(proof_path);
    try u.writeJsonNoSync(proof_path, .{
        .pid = @as(u32, 4242),
        .created = @as(u64, 999001),
        .hostPid = @as(u32, 777),
        .hostCreated = @as(u64, 555001),
        .state = @as(u64, 1),
        .hookEnabled = true,
        .hookBytesRestored = false,
        .checkedTickMs = @as(u64, 10_000),
    });

    const MockOps = struct {
        now_ms: u64 = 10_500,
        target_created: ?u64 = 999001,
        host_created: ?u64 = 555001,
        direct_calls: usize = 0,
        direct_enabled: bool = true,
        direct_off: bool = false,

        fn nowMs(ctx: ?*anyopaque) u64 {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            return self.now_ms;
        }
        fn inspectTarget(_: u32, ctx: ?*anyopaque) anyerror!?u64 {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            return self.target_created;
        }
        fn inspectHost(_: u32, ctx: ?*anyopaque) anyerror!?u64 {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            return self.host_created;
        }
        fn directProbe(_: *Controller.StatusProofCache, _: []const u8, _: []const u8, _: u32, _: u64, ctx: ?*anyopaque) anyerror!Controller.DirectHookStatus {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            self.direct_calls += 1;
            return .{ .hook_enabled = self.direct_enabled, .hook_off = self.direct_off };
        }
    };
    var mock = MockOps{};
    const ops = Controller.StatusProofOps{
        .now_ms_fn = MockOps.nowMs,
        .inspect_target_fn = MockOps.inspectTarget,
        .inspect_host_fn = MockOps.inspectHost,
        .direct_probe_fn = MockOps.directProbe,
        .ctx = &mock,
    };

    var cache = Controller.StatusProofCache{};
    defer cache.deinit();

    const running_input = Controller.HookProofInput{
        .generation = 1,
        .state = "running",
        .root = home,
        .home = home,
        .has_session = true,
    };

    // 1. Fresh host proof while running: verified code 0, zero direct probes, session & marker parsed once within default_recheck_interval_ms.
    for (0..5) |i| {
        mock.now_ms = 10_500 + i * 150;
        const obs = Controller.observeStatusProofWithOps(&cache, running_input, ops);
        try std.testing.expect(obs.verified);
        try std.testing.expectEqual(@as(u8, 0), obs.code);
    }
    try std.testing.expectEqual(@as(usize, 0), mock.direct_calls);
    try std.testing.expectEqual(@as(usize, 1), cache.session_parses);
    try std.testing.expectEqual(@as(usize, 1), cache.marker_parses);
    try std.testing.expectEqual(@as(usize, 1), cache.proof_parses);

    // 1b. After default_recheck_interval_ms, FilePollCache periodically re-verifies unchanged files.
    mock.now_ms = 10_500 + u.FilePollCache.default_recheck_interval_ms;
    const rechecked = Controller.observeStatusProofWithOps(&cache, running_input, ops);
    try std.testing.expect(rechecked.verified);
    try std.testing.expectEqual(@as(u8, 0), rechecked.code);
    try std.testing.expectEqual(@as(usize, 0), mock.direct_calls);
    try std.testing.expectEqual(@as(usize, 2), cache.session_parses);
    try std.testing.expectEqual(@as(usize, 2), cache.marker_parses);
    try std.testing.expectEqual(@as(usize, 2), cache.proof_parses);

    // 2. Stale host proof (> hook_proof_max_age_ms): falls back to direct probe.
    mock.now_ms = 10_000 + hook_proof_max_age_ms + 1;
    const stale_fallback = Controller.observeStatusProofWithOps(&cache, running_input, ops);
    try std.testing.expect(stale_fallback.verified);
    try std.testing.expectEqual(@as(u8, 0), stale_fallback.code);
    try std.testing.expectEqual(@as(usize, 1), mock.direct_calls);

    // 3. Dead host process identity or PID reuse: falls back to direct probe even with fresh timestamp.
    mock.now_ms = 10_500;
    mock.host_created = null;
    _ = Controller.observeStatusProofWithOps(&cache, running_input, ops);
    try std.testing.expectEqual(@as(usize, 2), mock.direct_calls);
    mock.host_created = 555002;
    _ = Controller.observeStatusProofWithOps(&cache, running_input, ops);
    try std.testing.expectEqual(@as(usize, 3), mock.direct_calls);
    mock.host_created = 555001;

    // 4. Missing host proof file: falls back to direct probe.
    u.remove(proof_path);
    _ = Controller.observeStatusProofWithOps(&cache, running_input, ops);
    try std.testing.expectEqual(@as(usize, 4), mock.direct_calls);

    // Restore fresh host proof and verify non-running states always probe directly.
    try u.writeJsonNoSync(proof_path, .{
        .pid = @as(u32, 4242),
        .created = @as(u64, 999001),
        .hostPid = @as(u32, 777),
        .hostCreated = @as(u64, 555001),
        .state = @as(u64, 1),
        .hookEnabled = true,
        .hookBytesRestored = false,
        .checkedTickMs = @as(u64, 10_000),
    });
    for ([_][]const u8{ "starting", "stopping", "idle", "stopped", "recovery-required" }) |non_running| {
        const calls_before = mock.direct_calls;
        var input = running_input;
        input.state = non_running;
        _ = Controller.observeStatusProofWithOps(&cache, input, ops);
        try std.testing.expectEqual(calls_before + 1, mock.direct_calls);
    }

    // 5. Fail-closed host identity validation: null/0 marker hostPid or hostCreated must fall back to direct probe.
    try u.writeJson(marker_path, .{
        .pid = @as(u32, 4242),
        .created = @as(u64, 999001),
        .ownerPid = @as(u32, 123),
        .hostPid = @as(u32, 0),
        .hostCreated = @as(u64, 555001),
        .hookGeneration = @as(u64, 2),
        .scheduler = "zig",
    });
    mock.now_ms = 12_000;
    const calls_before_zero_pid = mock.direct_calls;
    _ = Controller.observeStatusProofWithOps(&cache, running_input, ops);
    try std.testing.expectEqual(calls_before_zero_pid + 1, mock.direct_calls);

    try u.writeJson(marker_path, .{
        .pid = @as(u32, 4242),
        .created = @as(u64, 999001),
        .ownerPid = @as(u32, 123),
        .hostPid = @as(u32, 777),
        .hookGeneration = @as(u64, 2),
        .scheduler = "zig",
    });
    mock.now_ms = 13_500;
    const calls_before_missing_created = mock.direct_calls;
    _ = Controller.observeStatusProofWithOps(&cache, running_input, ops);
    try std.testing.expectEqual(calls_before_missing_created + 1, mock.direct_calls);

    // 6. Direct probe releases cache.mutex while executing and rejects concurrent probes with RemoteCallInFlight.
    const InFlightProbe = struct {
        mutex_was_unlocked: bool = false,
        concurrent_rejected: bool = false,

        fn nowMs(_: ?*anyopaque) u64 {
            return 13_500;
        }
        fn inspectTarget(_: u32, _: ?*anyopaque) anyerror!?u64 {
            return 999001;
        }
        fn inspectHost(_: u32, _: ?*anyopaque) anyerror!?u64 {
            return 555001;
        }
        fn directProbe(c_ptr: *Controller.StatusProofCache, root: []const u8, h: []const u8, pid: u32, created: u64, ctx: ?*anyopaque) anyerror!Controller.DirectHookStatus {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            if (c_ptr.mutex.tryLock()) {
                self.mutex_was_unlocked = true;
                c_ptr.mutex.unlock();
            }
            const nested_ops = Controller.StatusProofOps{
                .now_ms_fn = nowMs,
                .inspect_target_fn = inspectTarget,
                .inspect_host_fn = inspectHost,
                .direct_probe_fn = directProbe,
                .ctx = ctx,
            };
            if (c_ptr.runDirectProbe(root, h, pid, created, nested_ops)) |_| {} else |err| {
                if (err == error.RemoteCallInFlight) self.concurrent_rejected = true;
            }
            return .{ .hook_enabled = false, .hook_off = true };
        }
    };
    var in_flight = InFlightProbe{};
    const in_flight_ops = Controller.StatusProofOps{
        .now_ms_fn = InFlightProbe.nowMs,
        .inspect_target_fn = InFlightProbe.inspectTarget,
        .inspect_host_fn = InFlightProbe.inspectHost,
        .direct_probe_fn = InFlightProbe.directProbe,
        .ctx = &in_flight,
    };
    // Seed a cached direct_hook and verify hook_off clears it immediately.
    var taken = try cache.takeOrInitDirectHook(home, home, 4242, 999001);
    cache.returnDirectHook(&taken, true);
    try std.testing.expect(cache.direct_hook != null);
    var stopping_input = running_input;
    stopping_input.state = "stopping";
    _ = Controller.observeStatusProofWithOps(&cache, stopping_input, in_flight_ops);
    try std.testing.expect(in_flight.mutex_was_unlocked);
    try std.testing.expect(in_flight.concurrent_rejected);
    try std.testing.expect(cache.direct_hook == null);
    try std.testing.expect(!cache.direct_probe_in_flight);
}

test "normalizedStructuralJson ignores live DSP fields and detects structural changes" {
    const alloc = std.testing.allocator;
    const base = Playback{
        .bridgeDll = "C:\\fixture\\bridge.dll",
        .asioDll = "C:\\fixture\\asio.dll",
        .driver = "asio:test",
        .master = 1.0,
        .sampleRate = 48000,
        .outputProcessing = .{ .limiter = .{ .enabled = true, .ceiling = 0.95 } },
    };

    var live_dsp_only = base;
    live_dsp_only.master = 0.45;
    live_dsp_only.outputProcessing = .{ .limiter = .{ .enabled = false, .ceiling = 0.75 } };

    var structural_change = base;
    structural_change.sampleRate = 96000;

    const base_json = try normalizedStructuralJson(alloc, base);
    defer alloc.free(base_json);
    const live_json = try normalizedStructuralJson(alloc, live_dsp_only);
    defer alloc.free(live_json);
    const structural_json = try normalizedStructuralJson(alloc, structural_change);
    defer alloc.free(structural_json);

    try std.testing.expectEqualStrings(base_json, live_json);
    try std.testing.expect(try onlyLiveDspChanged(base, live_dsp_only));
    try std.testing.expect(!std.mem.eql(u8, base_json, structural_json));
    try std.testing.expect(!try onlyLiveDspChanged(base, structural_change));
}

test "status observation reads run off-lock without blocking concurrent controller callers" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "offlock-status" });
    defer a.free(output);
    const wasapi_path = try u.join(&.{ output, "observed", "wasapi-output.json" });
    defer a.free(wasapi_path);
    try u.writeJson(wasapi_path, .{
        .outputBackend = "wasapi",
        .state = "running",
        .endpointId = "fixture-ep",
        .mode = "shared",
        .spatialAudio = SpatialAudio{ .format = .DolbyAtmosForHeadphones, .doubleSpatialization = true, .maxDynamicObjects = 30 },
        .configuredDeviceSampleRate = @as(u32, 48000),
        .failure = @as(?[]const u8, null),
        .sourceSampleRate = @as(u32, 48000),
        .deviceSampleRate = @as(u32, 96000),
        .deviceBufferFrames = @as(u32, 480),
        .rendererDelayFrames = @as(u32, 48),
        .resamplerLookaheadSourceFrames = @as(u32, 144),
    });

    const DelayedReader = struct {
        entered: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
        release: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),

        fn read(target: OutputObservationTarget, ctx: ?*anyopaque) OutputObservation {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            const obs = target.read();
            self.entered.store(true, .release);
            const deadline = c.GetTickCount64() + 5000;
            while (!self.release.load(.acquire) and c.GetTickCount64() < deadline) {
                c.Sleep(5);
            }
            return obs;
        }
    };
    var reader = DelayedReader{};

    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{
            .id = "offlock-status",
            .outputDirectory = output,
            .config = .{},
            .ownerPid = 123,
            .endpoint = "fixture-ep",
            .playback = .{
                .outputBackend = "wasapi",
                .renderer = "binaural",
                .sampleRate = 48000,
                .wasapi = .{ .endpointId = "fixture-ep", .mode = "shared" },
            },
        },
        .output_observation_reader = DelayedReader.read,
        .output_observation_reader_ctx = &reader,
    };
    defer controller.resetTestSignalStatusCache();

    const StatusWorker = struct {
        controller: *Controller,
        body: ?[]u8 = null,
        err: ?anyerror = null,

        fn run(self: *@This()) void {
            var empty = u.parse("{}") catch |err| {
                self.err = err;
                return;
            };
            defer empty.deinit();
            const outcome = self.controller.executeRequest("status", empty.value) catch |err| {
                self.err = err;
                return;
            };
            self.body = outcome.body;
        }
    };

    var worker = StatusWorker{ .controller = &controller };
    const thread = try std.Thread.spawn(.{}, StatusWorker.run, .{&worker});
    var joined = false;
    defer {
        reader.release.store(true, .release);
        if (!joined) thread.join();
        if (worker.body) |body| a.free(body);
    }

    const enter_deadline = c.GetTickCount64() + 2000;
    while (!reader.entered.load(.acquire) and c.GetTickCount64() < enter_deadline) {
        c.Sleep(5);
    }
    try std.testing.expect(reader.entered.load(.acquire));

    // Concurrent Controller.mutex callers must proceed while observation I/O is blocked off-lock.
    try controller.tick();
    var empty = try u.parse("{}");
    defer empty.deinit();
    const signal_reply = try controller.command("test-signal-status", empty.value);
    defer a.free(signal_reply);
    try std.testing.expect(signal_reply.len > 0);

    reader.release.store(true, .release);
    thread.join();
    joined = true;
    try std.testing.expect(worker.err == null);
    const body = worker.body.?;
    var parsed = try u.parse(body);
    defer parsed.deinit();
    const session = u.field(parsed.value, "session");
    try std.testing.expectEqual(@as(f64, 96000), try u.float(u.field(session, "deviceSampleRate")));
    const spatial = u.field(session, "spatialAudio");
    try std.testing.expectEqualStrings("DolbyAtmosForHeadphones", try u.string(u.field(spatial, "format")));
    try std.testing.expect(u.yes(u.field(spatial, "doubleSpatialization")));
}

test "status paths invoke tickLocked once and discard stale off-lock observations on stop or generation change" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "single-tick" });
    defer a.free(output);
    const wasapi_path = try u.join(&.{ output, "observed", "wasapi-output.json" });
    defer a.free(wasapi_path);
    const tracking_path = try u.join(&.{ output, "observed", "telemetry-routing.json" });
    defer a.free(tracking_path);
    try u.writeJson(wasapi_path, .{
        .outputBackend = "wasapi",
        .state = "running",
        .endpointId = "fixture-ep",
        .mode = "shared",
        .spatialAudio = SpatialAudio{ .format = .WindowsSonic, .doubleSpatialization = true },
        .configuredDeviceSampleRate = @as(u32, 48000),
        .failure = @as(?[]const u8, null),
        .sourceSampleRate = @as(u32, 48000),
        .deviceSampleRate = @as(u32, 96000),
        .deviceBufferFrames = @as(u32, 480),
        .rendererDelayFrames = @as(u32, 48),
        .resamplerLookaheadSourceFrames = @as(u32, 144),
    });
    try u.writeJson(tracking_path, .{
        .headTracking = .{
            .source = "opentrack",
            .fresh = true,
            .fault = @as(?[]const u8, null),
            .faultDetail = @as(?[]const u8, null),
            .ageUs = @as(u64, 3000),
        },
    });

    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{
            .id = "single-tick",
            .outputDirectory = output,
            .config = .{},
            .ownerPid = 123,
            .endpoint = "fixture-ep",
            .playback = .{
                .outputBackend = "wasapi",
                .renderer = "binaural",
                .sampleRate = 48000,
                .wasapi = .{ .endpointId = "fixture-ep", .mode = "shared" },
                .binaural = .{ .headTracking = .{ .enabled = true, .source = .opentrack } },
            },
        },
    };
    defer controller.deinit();

    // 1. Verify single tickLocked execution across status(), command("status"), and executeRequest("status").
    var empty = try u.parse("{}");
    defer empty.deinit();

    const s1 = try controller.status();
    defer a.free(s1);
    try std.testing.expectEqual(@as(u64, 1), controller.tick_count);

    const s2 = try controller.command("status", empty.value);
    defer a.free(s2);
    try std.testing.expectEqual(@as(u64, 2), controller.tick_count);

    const s3 = try controller.executeRequest("status", empty.value);
    defer a.free(s3.body);
    try std.testing.expectEqual(@as(u64, 3), controller.tick_count);

    // Idempotent start-session on an active session also returns deferred .status with a single tick.
    {
        var idempotent_ctrl = Controller{
            .root = home,
            .home = home,
            .python = "unused",
            .port = 0,
            .telemetryPort = 0,
            .state = "running",
            .session = .{
                .id = "idempotent-start",
                .outputDirectory = output,
                .config = .{},
                .ownerPid = 123,
                .endpoint = "fixture-ep",
            },
        };
        defer idempotent_ctrl.resetTestSignalStatusCache();
        var start_req = try u.parse("{\"ownerPid\":123,\"endpoint\":\"fixture-ep\"}");
        defer start_req.deinit();
        const start_reply = try idempotent_ctrl.command("start-session", start_req.value);
        defer a.free(start_reply);
        try std.testing.expectEqual(@as(u64, 1), idempotent_ctrl.tick_count);
    }

    // 2. Stale-generation discard when the session stops mid-read.
    const MutatingReader = struct {
        controller: *Controller,
        stop_session: bool,
        saw_valid_obs: bool = false,

        fn read(target: OutputObservationTarget, ctx: ?*anyopaque) OutputObservation {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            const obs = target.read();
            self.saw_valid_obs = obs.deviceSampleRate != null and obs.spatialAudio != null and obs.headTrackingStatus != null;
            self.controller.mutex.lock();
            if (self.stop_session) {
                self.controller.state = "stopped";
            }
            self.controller.bumpHookProofGenerationLocked();
            self.controller.mutex.unlock();
            return obs;
        }
    };

    // Case A: generation bumped while still running (e.g. session restarted mid-read).
    var gen_bump = MutatingReader{ .controller = &controller, .stop_session = false };
    controller.output_observation_reader = MutatingReader.read;
    controller.output_observation_reader_ctx = &gen_bump;
    const gen_reply = try controller.status();
    defer a.free(gen_reply);
    try std.testing.expect(gen_bump.saw_valid_obs);
    try std.testing.expectEqual(@as(u64, 4), controller.tick_count);
    {
        var parsed = try u.parse(gen_reply);
        defer parsed.deinit();
        const session = u.field(parsed.value, "session");
        try std.testing.expect(u.field(session, "deviceSampleRate") == .null);
        try std.testing.expect(u.field(session, "spatialAudio") == .null);
        try std.testing.expect(u.field(session, "headTrackingStatus") == .null);
        try std.testing.expect(u.field(session, "rendererDelayFrames") == .null);
    }

    // Case B: session stops mid-read.
    var stop_mid_read = MutatingReader{ .controller = &controller, .stop_session = true };
    controller.output_observation_reader_ctx = &stop_mid_read;
    const stop_reply = try controller.executeRequest("status", empty.value);
    defer a.free(stop_reply.body);
    try std.testing.expect(stop_mid_read.saw_valid_obs);
    try std.testing.expectEqual(@as(u64, 5), controller.tick_count);
    {
        var parsed = try u.parse(stop_reply.body);
        defer parsed.deinit();
        try std.testing.expectEqualStrings("stopped", try u.string(u.field(parsed.value, "sessionState")));
        const session = u.field(parsed.value, "session");
        try std.testing.expect(u.field(session, "deviceSampleRate") == .null);
        try std.testing.expect(u.field(session, "spatialAudio") == .null);
        try std.testing.expect(u.field(session, "headTrackingStatus") == .null);
        try std.testing.expect(u.field(session, "rendererDelayFrames") == .null);
    }
}

test "OutputObservationCache caches unchanged files, invalidates on key or file changes, and expires stale files" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output1 = try u.join(&.{ home, "sessions", "obs-cache-1" });
    defer a.free(output1);
    const output2 = try u.join(&.{ home, "sessions", "obs-cache-2" });
    defer a.free(output2);

    const tracking_path1 = try u.join(&.{ output1, "observed", "telemetry-routing.json" });
    defer a.free(tracking_path1);
    const wasapi_path1 = try u.join(&.{ output1, "observed", "wasapi-output.json" });
    defer a.free(wasapi_path1);
    const asio_path1 = try u.join(&.{ output1, "observed", "asio-output.json" });
    defer a.free(asio_path1);
    const tracking_path2 = try u.join(&.{ output2, "observed", "telemetry-routing.json" });
    defer a.free(tracking_path2);
    const wasapi_path2 = try u.join(&.{ output2, "observed", "wasapi-output.json" });
    defer a.free(wasapi_path2);

    var cache = OutputObservationCache{};
    defer cache.deinit();

    var target = OutputObservationTarget{
        .generation = 1,
        .session_id = @constCast("obs-cache-1"),
        .output_directory = output1,
        .tracking_source = .opentrack,
        .output_backend = .wasapi,
        .binaural_enabled = true,
        .sample_rate = 48000,
        .requested_device_sample_rate = 48000,
        .wasapi_endpoint_id = @constCast("fixture-ep"),
        .wasapi_mode = @constCast("shared"),
    };

    // 1. Missing files perform zero parses and return null/empty fields.
    const base_ns = std.time.nanoTimestamp();
    for (0..5) |i| {
        const missing_obs = cache.readWithClocks(target, 1000 + i * 100, base_ns);
        try std.testing.expect(missing_obs.headTrackingStatus == null);
        try std.testing.expect(missing_obs.spatialAudio == null);
        try std.testing.expect(missing_obs.deviceSampleRate == null);
    }
    try std.testing.expectEqual(@as(usize, 0), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 0), cache.output_parses);

    // 2. Write observation files and verify repeated polls within default_recheck_interval_ms
    // parse each file exactly once while matching uncached OutputObservationTarget.read().
    try u.writeJson(tracking_path1, .{
        .headTracking = .{
            .source = "opentrack",
            .fresh = true,
            .fault = @as(?[]const u8, null),
            .faultDetail = @as(?[]const u8, null),
            .ageUs = @as(u64, 2500),
        },
    });
    try u.writeJson(wasapi_path1, .{
        .outputBackend = "wasapi",
        .state = "running",
        .endpointId = "fixture-ep",
        .mode = "shared",
        .spatialAudio = SpatialAudio{ .format = .WindowsSonic, .doubleSpatialization = true },
        .configuredDeviceSampleRate = @as(u32, 48000),
        .failure = @as(?[]const u8, null),
        .sourceSampleRate = @as(u32, 48000),
        .deviceSampleRate = @as(u32, 96000),
        .deviceBufferFrames = @as(u32, 480),
        .rendererDelayFrames = @as(u32, 48),
        .resamplerLookaheadSourceFrames = @as(u32, 144),
    });

    const uncached = target.read();
    const fresh_ns = std.time.nanoTimestamp();
    for (0..10) |i| {
        const cached = cache.readWithClocks(target, 10_000 + i * 90, fresh_ns);
        try std.testing.expectEqualDeep(uncached, cached);
    }
    try std.testing.expectEqual(@as(usize, 1), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 1), cache.output_parses);

    // 3. Stale expiration past 1500 ms on an unchanged file returns null/empty without re-parsing.
    const tracking_mtime = cache.tracking_cache.last_stamp.?.mtime;
    const output_mtime = cache.output_cache.last_stamp.?.mtime;
    const stale_ns = @max(tracking_mtime, output_mtime) + @as(i128, observation_max_age_ms + 1) * std.time.ns_per_ms;
    const stale_obs = cache.readWithClocks(target, 10_200, stale_ns);
    try std.testing.expect(stale_obs.headTrackingStatus == null);
    try std.testing.expect(stale_obs.spatialAudio == null);
    try std.testing.expect(stale_obs.deviceSampleRate == null);
    try std.testing.expect(stale_obs.rendererDelayFrames == null);
    try std.testing.expectEqual(@as(usize, 1), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 1), cache.output_parses);

    // Negative age (clock before file mtime) also rejects cached observation without re-parsing.
    const neg_ns = @min(tracking_mtime, output_mtime) - std.time.ns_per_ms;
    const neg_obs = cache.readWithClocks(target, 10_250, neg_ns);
    try std.testing.expect(neg_obs.headTrackingStatus == null);
    try std.testing.expect(neg_obs.deviceSampleRate == null);
    try std.testing.expectEqual(@as(usize, 1), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 1), cache.output_parses);

    // 4. Periodic re-parse after default_recheck_interval_ms (1000 ms) restores fresh cached values.
    const rechecked = cache.readWithClocks(target, 10_000 + u.FilePollCache.default_recheck_interval_ms, fresh_ns);
    try std.testing.expectEqualDeep(uncached, rechecked);
    try std.testing.expectEqual(@as(usize, 2), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 2), cache.output_parses);

    // 5. Modifying observation files triggers immediate re-parse even within the recheck interval.
    try u.writeJson(tracking_path1, .{
        .headTracking = .{
            .source = "opentrack",
            .fresh = false,
            .fault = "stale",
            .faultDetail = @as(?[]const u8, null),
        },
    });
    try u.writeJson(wasapi_path1, .{
        .outputBackend = "wasapi",
        .state = "running",
        .endpointId = "fixture-ep",
        .mode = "shared",
        .spatialAudio = SpatialAudio{ .format = .DolbyAtmosForHeadphones, .doubleSpatialization = true },
        .configuredDeviceSampleRate = @as(u32, 48000),
        .failure = @as(?[]const u8, null),
        .sourceSampleRate = @as(u32, 48000),
        .deviceSampleRate = @as(u32, 48000),
        .deviceBufferFrames = @as(u32, 240),
        .rendererDelayFrames = @as(u32, 64),
        .resamplerLookaheadSourceFrames = @as(u32, 0),
    });
    const mod_ns = std.time.nanoTimestamp();
    const modified = cache.readWithClocks(target, 11_050, mod_ns);
    try std.testing.expectEqual(@as(usize, 3), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 3), cache.output_parses);
    try std.testing.expect(modified.headTrackingStatus != null);
    try std.testing.expect(!modified.headTrackingStatus.?.fresh);
    try std.testing.expectEqual(@as(f64, 48000), modified.deviceSampleRate.?);
    try std.testing.expectEqual(SpatialAudio.Format.DolbyAtmosForHeadphones, modified.spatialAudio.?.format);

    // 6. Target key changes invalidate only the affected slot.
    // 6a. Changing binaural_enabled invalidates output slot only (tracking stays cached).
    var key_target = target;
    key_target.binaural_enabled = false;
    const no_binaural = cache.readWithClocks(key_target, 11_100, mod_ns);
    try std.testing.expectEqual(@as(usize, 3), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 4), cache.output_parses);
    try std.testing.expect(no_binaural.spatialAudio == null);
    try std.testing.expectEqual(@as(f64, 48000), no_binaural.deviceSampleRate.?);

    // 6b. Changing requested_device_sample_rate invalidates output slot only.
    key_target.binaural_enabled = true;
    key_target.requested_device_sample_rate = 96000;
    const mismatch_obs = cache.readWithClocks(key_target, 11_120, mod_ns);
    try std.testing.expectEqual(@as(usize, 3), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 5), cache.output_parses);
    try std.testing.expectEqual(true, mismatch_obs.deviceRateMismatch.?);

    // 6c. Changing wasapi_endpoint_id and wasapi_mode each invalidate output slot.
    key_target.requested_device_sample_rate = 48000;
    key_target.wasapi_endpoint_id = @constCast("other-ep");
    const other_ep = cache.readWithClocks(key_target, 11_140, mod_ns);
    try std.testing.expectEqual(@as(usize, 3), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 6), cache.output_parses);
    try std.testing.expect(other_ep.spatialAudio == null);

    key_target.wasapi_endpoint_id = @constCast("fixture-ep");
    key_target.wasapi_mode = @constCast("exclusive");
    const exclusive_obs = cache.readWithClocks(key_target, 11_160, mod_ns);
    try std.testing.expectEqual(@as(usize, 3), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 7), cache.output_parses);
    try std.testing.expect(exclusive_obs.spatialAudio == null);

    // 6d. Changing sample_rate invalidates output slot.
    key_target.wasapi_mode = @constCast("shared");
    key_target.sample_rate = 96000;
    const wrong_rate = cache.readWithClocks(key_target, 11_180, mod_ns);
    try std.testing.expectEqual(@as(usize, 3), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 8), cache.output_parses);
    try std.testing.expect(wrong_rate.deviceSampleRate == null);

    // 6e. Switching output_backend from WASAPI to ASIO invalidates output slot and reads asio-output.json.
    try u.writeJson(asio_path1, .{
        .outputBackend = "asio",
        .state = "playing",
        .configuredDeviceSampleRate = @as(u32, 48000),
        .failure = @as(?[]const u8, null),
        .sourceSampleRate = @as(u32, 48000),
        .deviceSampleRate = @as(u32, 48000),
        .deviceBufferFrames = @as(u32, 128),
        .rendererDelayFrames = @as(u32, 32),
        .resamplerLookaheadSourceFrames = @as(u32, 0),
    });
    key_target.sample_rate = 48000;
    key_target.output_backend = .asio;
    key_target.wasapi_endpoint_id = null;
    key_target.wasapi_mode = null;
    const asio_ns = std.time.nanoTimestamp();
    const asio_obs = cache.readWithClocks(key_target, 11_200, asio_ns);
    try std.testing.expectEqual(@as(usize, 3), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 9), cache.output_parses);
    try std.testing.expect(asio_obs.spatialAudio == null);
    try std.testing.expectEqual(@as(u32, 128), asio_obs.deviceBufferFrames.?);
    try std.testing.expectEqual(@as(u32, 32), asio_obs.rendererDelayFrames.?);

    // 6f. Changing tracking_source invalidates tracking slot only (output stays cached).
    key_target.tracking_source = .midi;
    const midi_obs = cache.readWithClocks(key_target, 11_220, asio_ns);
    try std.testing.expectEqual(@as(usize, 4), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 9), cache.output_parses);
    try std.testing.expect(midi_obs.headTrackingStatus == null);
    try std.testing.expectEqual(@as(u32, 128), midi_obs.deviceBufferFrames.?);

    // 6g. Changing output_directory invalidates both slots.
    try u.writeJson(tracking_path2, .{
        .headTracking = .{
            .source = "opentrack",
            .fresh = true,
            .fault = @as(?[]const u8, null),
            .faultDetail = @as(?[]const u8, null),
            .ageUs = @as(u64, 1000),
        },
    });
    try u.writeJson(wasapi_path2, .{
        .outputBackend = "wasapi",
        .state = "running",
        .endpointId = "fixture-ep",
        .mode = "shared",
        .spatialAudio = SpatialAudio{ .format = .off, .doubleSpatialization = false },
        .configuredDeviceSampleRate = @as(u32, 48000),
        .failure = @as(?[]const u8, null),
        .sourceSampleRate = @as(u32, 48000),
        .deviceSampleRate = @as(u32, 48000),
        .deviceBufferFrames = @as(u32, 480),
    });
    var dir2_target = target;
    dir2_target.output_directory = output2;
    const dir2_ns = std.time.nanoTimestamp();
    const dir2_obs = cache.readWithClocks(dir2_target, 11_240, dir2_ns);
    try std.testing.expectEqual(@as(usize, 5), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 10), cache.output_parses);
    try std.testing.expect(dir2_obs.headTrackingStatus != null and dir2_obs.headTrackingStatus.?.fresh);
    try std.testing.expectEqual(SpatialAudio.Format.off, dir2_obs.spatialAudio.?.format);

    // 7. Deleting a previously cached file clears its cached value immediately.
    u.remove(tracking_path2);
    u.remove(wasapi_path2);
    const deleted_obs = cache.readWithClocks(dir2_target, 11_260, dir2_ns);
    try std.testing.expect(deleted_obs.headTrackingStatus == null);
    try std.testing.expect(deleted_obs.spatialAudio == null);
    try std.testing.expect(deleted_obs.deviceSampleRate == null);
    try std.testing.expectEqual(@as(usize, 5), cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 10), cache.output_parses);
}

test "Controller.status caches observation files across repeated and concurrent polls and clears on stop" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const output = try u.join(&.{ home, "sessions", "ctrl-obs-cache" });
    defer a.free(output);
    const wasapi_path = try u.join(&.{ output, "observed", "wasapi-output.json" });
    defer a.free(wasapi_path);
    const tracking_path = try u.join(&.{ output, "observed", "telemetry-routing.json" });
    defer a.free(tracking_path);

    try u.writeJson(wasapi_path, .{
        .outputBackend = "wasapi",
        .state = "running",
        .endpointId = "fixture-ep",
        .mode = "shared",
        .spatialAudio = SpatialAudio{ .format = .WindowsSonic, .doubleSpatialization = true },
        .configuredDeviceSampleRate = @as(u32, 48000),
        .failure = @as(?[]const u8, null),
        .sourceSampleRate = @as(u32, 48000),
        .deviceSampleRate = @as(u32, 96000),
        .deviceBufferFrames = @as(u32, 480),
        .rendererDelayFrames = @as(u32, 48),
        .resamplerLookaheadSourceFrames = @as(u32, 144),
    });
    try u.writeJson(tracking_path, .{
        .headTracking = .{
            .source = "opentrack",
            .fresh = true,
            .fault = @as(?[]const u8, null),
            .faultDetail = @as(?[]const u8, null),
            .ageUs = @as(u64, 3000),
        },
    });

    var controller = Controller{
        .root = home,
        .home = home,
        .python = "unused",
        .port = 0,
        .telemetryPort = 0,
        .state = "running",
        .session = .{
            .id = "ctrl-obs-cache",
            .outputDirectory = output,
            .config = .{},
            .ownerPid = 123,
            .endpoint = "fixture-ep",
            .playback = .{
                .outputBackend = "wasapi",
                .renderer = "binaural",
                .sampleRate = 48000,
                .wasapi = .{ .endpointId = "fixture-ep", .mode = "shared" },
                .binaural = .{ .headTracking = .{ .enabled = true, .source = .opentrack } },
            },
        },
    };
    defer controller.deinit();

    // 1. Repeated sequential polls within 1000 ms reduce parses from 10 to 1 per file.
    for (0..10) |_| {
        const reply = try controller.status();
        defer a.free(reply);
        var parsed = try u.parse(reply);
        defer parsed.deinit();
        const session = u.field(parsed.value, "session");
        try std.testing.expectEqual(@as(f64, 96000), try u.float(u.field(session, "deviceSampleRate")));
        try std.testing.expectEqual(@as(u64, 48), try u.number(u.field(session, "rendererDelayFrames")));
        const spatial = u.field(session, "spatialAudio");
        try std.testing.expectEqualStrings("WindowsSonic", try u.string(u.field(spatial, "format")));
        const tracking = u.field(session, "headTrackingStatus");
        try std.testing.expect(u.yes(u.field(tracking, "fresh")));
    }
    try std.testing.expectEqual(@as(usize, 1), controller.output_observation_cache.tracking_parses);
    try std.testing.expectEqual(@as(usize, 1), controller.output_observation_cache.output_parses);

    // 2. Concurrent Controller.status reads from multiple threads reuse the cache safely.
    const PollWorker = struct {
        controller: *Controller,
        err: ?anyerror = null,

        fn run(self: *@This()) void {
            for (0..8) |_| {
                const reply = self.controller.status() catch |err| {
                    self.err = err;
                    return;
                };
                defer a.free(reply);
                var parsed = u.parse(reply) catch |err| {
                    self.err = err;
                    return;
                };
                defer parsed.deinit();
                const session = u.field(parsed.value, "session");
                const rate = u.float(u.field(session, "deviceSampleRate")) catch |err| {
                    self.err = err;
                    return;
                };
                if (rate != 96000) {
                    self.err = error.UnexpectedSampleRate;
                    return;
                }
                const tracking = u.field(session, "headTrackingStatus");
                if (!u.yes(u.field(tracking, "fresh"))) {
                    self.err = error.UnexpectedTrackingStatus;
                    return;
                }
            }
        }
    };

    var workers: [4]PollWorker = .{
        .{ .controller = &controller },
        .{ .controller = &controller },
        .{ .controller = &controller },
        .{ .controller = &controller },
    };
    var threads: [4]std.Thread = undefined;
    for (&workers, 0..) |*worker, i| {
        threads[i] = try std.Thread.spawn(.{}, PollWorker.run, .{worker});
    }
    for (&threads) |thread| thread.join();
    for (&workers) |worker| try std.testing.expect(worker.err == null);
    try std.testing.expect(controller.output_observation_cache.tracking_parses <= 2);
    try std.testing.expect(controller.output_observation_cache.output_parses <= 2);

    // 3. Stopping the session clears the cache so restarting on the same directory re-parses.
    const parses_before_stop_tracking = controller.output_observation_cache.tracking_parses;
    const parses_before_stop_output = controller.output_observation_cache.output_parses;
    controller.state = "stopped";
    try controller.tick();
    try std.testing.expect(controller.output_observation_cache.output_directory == null);
    try std.testing.expect(controller.output_observation_cache.tracking_path == null);
    try std.testing.expect(controller.output_observation_cache.output_path == null);

    controller.state = "running";
    const after_restart = try controller.status();
    defer a.free(after_restart);
    try std.testing.expectEqual(parses_before_stop_tracking + 1, controller.output_observation_cache.tracking_parses);
    try std.testing.expectEqual(parses_before_stop_output + 1, controller.output_observation_cache.output_parses);
}
