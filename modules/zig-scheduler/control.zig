// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const std = @import("std");
const u = @import("common.zig");
const module_guard = @import("module_guard.zig");
const backend = @import("backend.zig");
const n = @import("native.zig");
const endpoint_retirement = @import("endpoint_retirement.zig");
const endpoint_presence = @import("endpoint_presence.zig");
const fault_mod = @import("fault.zig");
const a = u.a;
const c = u.c;
// Anonymous .{} is an empty tuple and encodes as [], not the HTTP API's {}.
const empty_request = struct {}{};
pub fn ensure(args: []const []const u8, root: []const u8, home: []const u8) !void {
    const status = backend.request(home, "status", empty_request) catch null;
    if (status) |bytes| {
        a.free(bytes);
        return;
    }
    const runtime = try u.join(&.{ home, "runtime.json" });
    defer a.free(runtime);
    // Never silently take over an existing Python host or another backend.
    if (u.exists(runtime)) {
        var previous = try u.load(runtime);
        defer previous.deinit();
        const pid: u32 = @intCast(try u.number(u.field(previous.value, "pid")));
        if (try u.processIdentity(pid) != null) return error.ExistingBackendMustBeStoppedExplicitly;
    }
    if (module_guard.isProcessElevated()) {
        const verified_home = try module_guard.ensureAdminOnlyDirectory(a, home);
        defer a.free(verified_home);
    } else {
        const clean_home = try module_guard.ensureDirNoReparse(a, home, null);
        defer a.free(clean_home);
    }
    const exe = try std.fs.selfExePathAlloc(a);
    defer a.free(exe);
    const log = try u.join(&.{ home, "backend.log" });
    defer a.free(log);
    const python = try module_guard.resolvePythonArg(a, u.option(args, "--python"));
    defer a.free(python);
    const required_root: ?[]const u8 = if (module_guard.isProcessElevated()) home else null;
    var child = try u.spawnLogUnderRoot(&.{ exe, "serve", "--root", root, "--home", home, "--port", u.option(args, "--port") orelse "8865", "--telemetry-port", u.option(args, "--telemetry-port") orelse "8866", "--python", python }, log, required_root);
    defer child.close();
    const deadline = c.GetTickCount64() + 10000;
    while (c.GetTickCount64() < deadline) {
        if (try u.done(&child) != null) return error.BackendStart;
        const reply = backend.request(home, "status", empty_request) catch {
            c.Sleep(50);
            continue;
        };
        defer a.free(reply);
        var parsed = try u.parse(reply);
        defer parsed.deinit();
        if ((try u.number(u.field(parsed.value, "pid"))) == child.pid) return;
    }
    return error.BackendTimeout;
}
fn inspect(root: []const u8, home: []const u8, output: []const u8, operation: []const u8) !std.json.Parsed(u.Value) {
    const path = try u.join(&.{ output, "observed/hook-session.json" });
    defer a.free(path);
    var marker = try u.load(path);
    defer marker.deinit();
    if ((try u.number(u.field(marker.value, "hookGeneration"))) != 2) return error.LegacyHookNeedsPythonRecovery;
    const pid: u32 = @intCast(try u.number(u.field(marker.value, "pid")));
    const created = try u.number(u.field(marker.value, "created"));
    if ((try u.inspectProcessIdentity(pid)) != created) return u.parse("{\"state\":2,\"targetExited\":true}");
    try u.debugPrivilege();
    var hook = try n.Hook.init(root, home, pid, 0, created, false);
    defer {
        hook.deinit();
        u.remove(hook.path);
        a.free(hook.path);
    }
    var actual = try hook.call(operation);
    if (std.mem.eql(u8, operation, "status") and (u.number(u.field(actual.value, "state")) catch 0) == 0) {
        actual.deinit();
        return hook.call("baseline");
    }
    return actual;
}
pub fn observe(root: []const u8, home: []const u8) !u8 {
    const path = try u.join(&.{ home, "session.json" });
    defer a.free(path);
    if (!u.exists(path)) return 10;
    var session = try u.load(path);
    defer session.deinit();
    const output = try u.string(u.field(session.value, "outputDirectory"));
    const marker = try u.join(&.{ output, "observed/hook-session.json" });
    defer a.free(marker);
    const reply = backend.request(home, "status", empty_request) catch null;
    defer if (reply) |bytes| a.free(bytes);
    var status = if (reply) |bytes| try u.parse(bytes) else null;
    defer if (status) |*value| value.deinit();
    const state = if (status) |value| try u.string(u.field(value.value, "sessionState")) else "unreachable";
    if (!u.exists(marker)) {
        if (std.mem.eql(u8, state, "starting") or std.mem.eql(u8, state, "stopping")) return 11;
        if (!std.mem.eql(u8, state, "idle") and !std.mem.eql(u8, state, "stopped") and
            (try @import("stop_proof.zig").unmarked(root, home, session.value, output))) return 10;
        return if (std.mem.eql(u8, state, "idle") or std.mem.eql(u8, state, "stopped")) 10 else 20;
    }
    var actual = try inspect(root, home, output, "status");
    defer actual.deinit();
    const v = actual.value;
    if ((u.number(u.field(v, "state")) catch 0) == 1 and u.yes(u.field(v, "hookEnabled"))) return if (std.mem.eql(u8, state, "running")) 0 else if (std.mem.eql(u8, state, "starting") or std.mem.eql(u8, state, "stopping")) 11 else 20;
    const off = u.yes(u.field(v, "targetExited")) or u.yes(u.field(v, "baselineVerified")) or ((u.number(u.field(v, "state")) catch 0) == 2 and u.yes(u.field(v, "hookBytesRestored")));
    if (off) {
        const recovering = std.mem.eql(u8, state, "faulted") or std.mem.eql(u8, state, "recovery-required");
        if (recovering) {
            // The serving controller owns the recovery transaction and updates
            // its in-memory state together with session.json.
            const recovered = backend.request(home, "recover", .{
                .ownerPid = try u.number(u.field(session.value, "ownerPid")),
                .sessionId = try u.string(u.field(session.value, "id")),
            }) catch null;
            if (recovered) |bytes| {
                defer a.free(bytes);
                var readback = try u.parse(bytes);
                defer readback.deinit();
                if (std.mem.eql(u8, u.string(u.field(readback.value, "sessionState")) catch "", "stopped")) return 10;
            }
            const endpoint = u.string(u.field(session.value, "endpoint")) catch "";
            const absent = endpoint_presence.absent(endpoint) catch false;
            if (!absent) reconfirmEndpoint(root, home, session.value, output) catch {};
            _ = endpoint_retirement.observe(output, session.value, c.GetTickCount64(), absent, endpoint_presence.absent) catch false;
        }
        // Session validation failure is not the same as a live Hook. Release
        // UI/mode interlocks only with current Hook-off AND completed teardown.
        if (try teardownComplete(session.value, output) or (recovering and endpoint_retirement.proven(output, session.value))) {
            if (recovering) {
                const recovered = try backend.request(home, "recover", empty_request);
                a.free(recovered);
            }
            return 10;
        }
        if (std.mem.eql(u8, state, "idle") or std.mem.eql(u8, state, "stopped")) return 10;
        if (std.mem.eql(u8, state, "starting") or std.mem.eql(u8, state, "stopping")) return 11;
        const orphan_proof = try u.join(&.{ output, "orphan-recovery.json" });
        defer a.free(orphan_proof);
        if (std.mem.eql(u8, state, "unreachable") and u.exists(orphan_proof) and
            std.mem.eql(u8, u.string(u.field(session.value, "state")) catch "", "stopped") and
            (retireOrphan(root, home) catch false)) return 10;
        const userStop = try u.fmt("{s}.user-stop", .{output});
        defer a.free(userStop);
        if (u.exists(userStop)) {
            const recovered = backend.request(home, "recover", empty_request) catch return 20;
            a.free(recovered);
            return 10;
        }
    }
    return 20;
}
// Sleep can invalidate an endpoint temporarily while capture shuts down cleanly.
// Reconfirm against the original snapshot; never turn a failed restore into a
// success unless current native Hook baseline and endpoint queries both agree.
fn reconfirmEndpoint(root: []const u8, home: []const u8, session: u.Value, output: []const u8) !void {
    const owner = std.math.cast(u32, u.number(u.field(session, "orchestratorPid")) catch return) orelse return;
    if (owner == 0 or try u.inspectProcessIdentity(owner) != null) return;
    const report_path = try u.join(&.{ output, "endpoint.json" });
    defer a.free(report_path);
    var report = try u.load(report_path);
    defer report.deinit();
    if (u.yes(u.field(report.value, "restored")) or !u.yes(u.field(report.value, "hookCompleted")) or
        (u.number(u.field(report.value, "hookExitCode")) catch 255) != 0) return;
    const attempt_path = try u.join(&.{ output, "endpoint-reconfirmation-attempt.json" });
    defer a.free(attempt_path);
    if (u.exists(attempt_path)) {
        var previous = try u.load(attempt_path);
        defer previous.deinit();
        const now: u64 = @intCast(@max(0, std.time.timestamp()));
        if (now -| (u.number(u.field(previous.value, "checkedAt")) catch 0) < 15) return;
    }
    const helper = try backend.SessionScript.restore.resolve(root);
    defer a.free(helper);
    const query = try backend.SessionScript.query.resolve(root);
    defer a.free(query);
    try u.writeJson(attempt_path, .{ .checkedAt = std.time.timestamp() });
    const session_path = try u.join(&.{ home, "session.json" });
    defer a.free(session_path);
    const executable = try std.fs.selfExePathAlloc(a);
    defer a.free(executable);
    const powershell = try module_guard.systemPowerShellPath(a);
    defer a.free(powershell);
    const result = try u.run(&.{ powershell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", helper, "-SessionFile", session_path, "-Scheduler", executable, "-Root", root });
    a.free(result);
}
fn teardownComplete(session: u.Value, output: []const u8) !bool {
    const owner = u.number(u.field(session, "orchestratorPid")) catch return false;
    const pid = std.math.cast(u32, owner) orelse return false;
    if (pid == 0 or try u.processIdentity(pid) != null) return false;
    const path = try u.join(&.{ output, "endpoint.json" });
    defer a.free(path);
    var report = u.load(path) catch return false;
    defer report.deinit();
    return u.yes(u.field(report.value, "restored")) and u.yes(u.field(report.value, "hookCompleted"));
}
const orphan = @import("orphan_recovery.zig");
const orphanRetirable = orphan.retirable;
fn retireOrphan(root: []const u8, home: []const u8) !bool {
    return retireOrphanWithAudio(root, home, u.audioPid);
}
fn retireOrphanWithAudio(root: []const u8, home: []const u8, audio_pid: *const fn () anyerror!u32) !bool {
    const lock_path = try u.join(&.{ home, "owner.lock" });
    defer a.free(lock_path);
    const required_root: ?[]const u8 = if (module_guard.isProcessElevated()) home else null;
    const lock = module_guard.openFileNoReparse(
        a,
        lock_path,
        module_guard.win.GENERIC_READ | module_guard.win.GENERIC_WRITE,
        0,
        null,
        module_guard.win.OPEN_ALWAYS,
        module_guard.win.FILE_ATTRIBUTE_NORMAL,
        required_root,
    ) catch return false;
    defer module_guard.closeHandle(lock);
    const path = try u.join(&.{ home, "session.json" });
    defer a.free(path);
    var session = try u.load(path);
    defer session.deinit();
    if (!try orphan.proveWithAudio(root, home, session.value, audio_pid)) return false;
    try session.value.object.put("state", .{ .string = "stopped" });
    try session.value.object.put("error", .null);
    if (required_root) |rt| {
        try u.writeJsonUnderRoot(rt, path, session.value);
    } else {
        try u.writeJson(path, session.value);
    }
    return true;
}
fn hasNonEmptyStringField(obj: std.json.ObjectMap, key: []const u8) bool {
    const val = obj.get(key) orelse return false;
    return switch (val) {
        .string => |s| std.mem.trim(u8, s, " \t\r\n").len > 0,
        else => false,
    };
}
pub fn isOutputConfiguredJson(bytes: []const u8) bool {
    var parsed = std.json.parseFromSlice(u.Value, a, bytes, .{}) catch return false;
    defer parsed.deinit();
    if (parsed.value != .object) return false;
    const backend_val = parsed.value.object.get("outputBackend");
    const output_backend: []const u8 = if (backend_val) |val| switch (val) {
        .string => |s| s,
        else => return false,
    } else "asio";
    if (std.mem.eql(u8, output_backend, "asio")) {
        const driver_val = parsed.value.object.get("driver") orelse return false;
        return switch (driver_val) {
            .string => |s| std.mem.startsWith(u8, s, "asio:") and std.mem.trim(u8, s[5..], " \t\r\n").len > 0,
            else => false,
        };
    }
    if (std.mem.eql(u8, output_backend, "wasapi")) {
        const wasapi_val = parsed.value.object.get("wasapi") orelse return false;
        return switch (wasapi_val) {
            .object => |obj| hasNonEmptyStringField(obj, "endpointId"),
            else => false,
        };
    }
    if (std.mem.eql(u8, output_backend, "aoip")) {
        const aoip_val = parsed.value.object.get("aoip") orelse return false;
        return switch (aoip_val) {
            .object => |obj| hasNonEmptyStringField(obj, "interfaceIp") and hasNonEmptyStringField(obj, "mac"),
            else => false,
        };
    }
    return false;
}
fn action(args: []const []const u8, root: []const u8, home: []const u8) !u8 {
    const command = args[1];
    if (std.mem.eql(u8, command, "preflight")) {
        if (u.option(args, "--playback-config")) |path| {
            const bytes = try @import("lsac_filter.zig").readPlayback(path);
            defer a.free(bytes);
            var playback = try @import("desktop_playback.zig").parseConfined(a, bytes, root);
            defer playback.deinit();
            try playback.value.checkLsacFilter();
        }
        // The tray prepares the endpoint as soon as preflight succeeds.
        // Reject an incomplete install before any audio or pipeline work.
        for ([_]backend.SessionScript{ .launch, .restore, .query }) |script| {
            const verified = try script.resolve(root);
            a.free(verified);
        }
        const powershell = try module_guard.systemPowerShellPath(a);
        a.free(powershell);
        const pid = try u.audioPid();
        _ = try u.checkTarget(pid);
        _ = try u.checkModules(pid);
        for ([_][]const u8{ "build/native-hook-managed-v2/nsp_hook_control.exe", "build/native-hook-managed-v2/nsp_managed_hook_v2.dll", "build/native-send/nsp_native_send.dll", "build/capture-scheduler-mmcss/nsp_native_capture.dll", "build/nsp-product/receiver/release/nsp_native_receiver.dll", n.default_render_bridge }) |relative| {
            const path = try u.join(&.{ root, relative });
            defer a.free(path);
            if (!u.exists(path)) return error.MissingRuntimeDependency;
        }
        // The host resolves the current profile before proving the live Hook
        // baseline. FSA must be able to reach that step with an empty cache.
        return 12;
    }
    if (std.mem.eql(u8, command, "start")) {
        const owner = try std.fmt.parseInt(u32, u.option(args, "--owner-pid") orelse return error.OwnerRequired, 10);
        const endpoint = u.option(args, "--endpoint") orelse return error.EndpointRequired;
        const Playback = @import("desktop_playback.zig").Config;
        var playback: ?std.json.Parsed(Playback) = null;
        defer if (playback) |*settings| settings.deinit();
        var playback_revision: ?[64]u8 = null;
        if (u.option(args, "--playback-config")) |path| {
            if (!std.fs.path.isAbsolute(path)) return error.PlaybackProfileRequiresAbsolutePath;
            const bytes = try @import("lsac_filter.zig").readPlayback(path);
            defer a.free(bytes);
            if (!isOutputConfiguredJson(bytes)) return error.OutputConfigurationRequired;
            playback = try @import("desktop_playback.zig").parseConfined(a, bytes, root);
            try playback.?.value.checkLsacFilter();
            var digest: [32]u8 = undefined;
            std.crypto.hash.sha2.Sha256.hash(bytes, &digest, .{});
            playback_revision = std.fmt.bytesToHex(digest, .lower);
        }
        try ensure(args, root, home);
        const prior = try backend.request(home, "status", empty_request);
        defer a.free(prior);
        var prior_status = try u.parse(prior);
        defer prior_status.deinit();
        const prior_state = try u.string(u.field(prior_status.value, "sessionState"));
        if (std.mem.eql(u8, prior_state, "recovery-required") or std.mem.eql(u8, prior_state, "faulted")) {
            // A user-requested start may acknowledge a fully retired session,
            // but cannot bypass current Hook-off and teardown verification.
            if (try observe(root, home) != 10) return error.StopEvidenceRequired;
            const recovered = try backend.request(home, "recover", empty_request);
            a.free(recovered);
        }
        const frontend = u.option(args, "--spatial-format") orelse "WindowsSonic";
        if (!backend.validFormat(frontend)) return error.InvalidConfig;
        if (playback == null and owner != 0) return error.OutputConfigurationRequired;
        const reply = try backend.request(home, "start-session", .{ .ownerPid = owner, .endpoint = endpoint, .spatialFormat = frontend, .playback = if (playback) |settings| @as(?Playback, settings.value) else null, .playbackRevision = if (playback_revision) |*rev| @as(?[]const u8, rev) else null });
        a.free(reply);
        return 11;
    }
    if (std.mem.eql(u8, command, "stop") or std.mem.eql(u8, command, "emergency-stop") or std.mem.eql(u8, command, "shutdown")) {
        const path = try u.join(&.{ home, "session.json" });
        defer a.free(path);
        if (!u.exists(path)) {
            if (std.mem.eql(u8, command, "shutdown")) {
                const exiting = backend.request(home, "exit", empty_request) catch null;
                if (exiting) |bytes| a.free(bytes);
            }
            return 10;
        }
        var session = try u.load(path);
        defer session.deinit();
        const output = try u.string(u.field(session.value, "outputDirectory"));
        const stop = try u.fmt("{s}.stop", .{output});
        defer a.free(stop);
        try u.write(stop, "stop");
        const userStop = try u.fmt("{s}.user-stop", .{output});
        defer a.free(userStop);
        try u.write(userStop, "stop");
        if (std.mem.eql(u8, command, "emergency-stop")) {
            const hook_marker = try u.join(&.{ output, "observed/hook-session.json" });
            defer a.free(hook_marker);
            if (u.exists(hook_marker)) {
                var actual = try inspect(root, home, output, "status");
                defer actual.deinit();
                if ((u.number(u.field(actual.value, "state")) catch 0) == 1) {
                    var result = try inspect(root, home, output, "stop");
                    result.deinit();
                }
            } else if (!try @import("stop_proof.zig").unmarked(root, home, session.value, output)) {
                return error.StopEvidenceRequired;
            }
        }
        const result = backend.request(home, "stop-session", empty_request) catch null;
        if (result) |reply| a.free(reply);
        var code = try observe(root, home);
        if (code == 20 and (retireOrphan(root, home) catch false)) code = 10;
        if (code == 10 and std.mem.eql(u8, command, "shutdown")) {
            // Best-effort normal manager exit. Never force-kill an unresponsive
            // manager; verified audio teardown is sufficient to release FSA.
            const recovery = backend.request(home, "recover", empty_request) catch null;
            if (recovery) |bytes| a.free(bytes);
            const exiting = backend.request(home, "exit", empty_request) catch null;
            if (exiting) |bytes| a.free(bytes);
        }
        return code;
    }
    if (std.mem.eql(u8, command, "status")) return observe(root, home);
    return error.UnsupportedCommand;
}
pub fn shouldWriteMarkers(command: []const u8, read_only_http: bool) bool {
    if (read_only_http and std.mem.eql(u8, command, "status")) return false;
    return true;
}
pub fn exitCodeForError(err: anyerror) u8 {
    if (err == error.OutputConfigurationRequired) return 10;
    return 20;
}
pub fn runObserved(args: []const []const u8, root: []const u8, home: []const u8, read_only_http: bool) !u8 {
    var failure: ?[]const u8 = null;
    const code = action(args, root, home) catch |err| blk: {
        failure = @errorName(err);
        break :blk exitCodeForError(err);
    };
    const checked = std.time.timestamp();
    var fault_arena = std.heap.ArenaAllocator.init(a);
    defer fault_arena.deinit();
    const structured_fault: ?fault_mod.Fault = if (code == 20) blk: {
        const last_error_path = try u.join(&.{ home, "last-error.json" });
        defer a.free(last_error_path);
        if (failure) |err_name| {
            break :blk try fault_mod.classifyError(err_name, "last-error", last_error_path, checked).clone(fault_arena.allocator());
        }
        var output_dir: ?[]const u8 = null;
        var session_parsed: ?std.json.Parsed(u.Value) = null;
        defer if (session_parsed) |*parsed| parsed.deinit();
        const session_path = try u.join(&.{ home, "session.json" });
        defer a.free(session_path);
        if (u.exists(session_path)) {
            session_parsed = u.load(session_path) catch null;
            if (session_parsed) |parsed| {
                output_dir = u.string(u.field(parsed.value, "outputDirectory")) catch null;
            }
        }
        if (fault_mod.readSessionFault(fault_arena.allocator(), home, output_dir) catch null) |found| {
            break :blk found;
        }
        break :blk try fault_mod.classifyError("SessionFaulted", "last-error", last_error_path, checked).clone(fault_arena.allocator());
    } else null;
    const value = .{ .code = code, .checkedAt = checked, .action = args[1], .scheduler = "zig", .@"error" = failure, .fault = structured_fault };
    if (shouldWriteMarkers(args[1], read_only_http)) {
        const marker = try u.join(&.{ home, "hook-status.json" });
        defer a.free(marker);
        try u.writeJson(marker, value);
        if (code == 20) {
            const path = try u.join(&.{ home, "last-error.json" });
            defer a.free(path);
            try u.writeJson(path, value);
        }
        const ident = u.option(args, "--request-id") orelse "manual";
        if (std.mem.indexOfAny(u8, ident, "\r\n") != null) return error.InvalidRequestId;
        const text = if (structured_fault) |info|
            try u.fmt("[NSP]\nCode={d}\nCheckedAt={d}\nRequestId={s}\nFaultCategory={s}\nFaultCode={s}\n", .{ code, checked, ident, info.category, info.code })
        else
            try u.fmt("[NSP]\nCode={d}\nCheckedAt={d}\nRequestId={s}\n", .{ code, checked, ident });
        defer a.free(text);
        const disk = try u.join(&.{ home, "hook-status.ini" });
        defer a.free(disk);
        try u.write(disk, text);
    }
    const bytes = try u.json(value);
    defer a.free(bytes);
    try std.io.getStdOut().writer().print("{s}\n", .{bytes});
    return code;
}
pub fn run(args: []const []const u8, root: []const u8, home: []const u8) !u8 {
    return runObserved(args, root, home, false);
}

test "preflight reports a missing session script without touching the audio host" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    try std.testing.expectEqual(@as(u8, 20), try run(&.{ "scheduler", "preflight" }, home, home));
    const failure_path = try u.join(&.{ home, "last-error.json" });
    defer a.free(failure_path);
    var failure = try u.load(failure_path);
    defer failure.deinit();
    try std.testing.expectEqualStrings("SessionScriptUnavailable", try u.string(u.field(failure.value, "error")));
    try std.testing.expectEqualStrings("installation_incomplete", try u.string(u.field(u.field(failure.value, "fault"), "category")));
    try std.testing.expectEqual(@as(u8, 10), try observe(home, home));
}

test "pre-start output guard rejects empty asio driver without fault exit code 20" {
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"asio\",\"driver\":\"\"}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"asio\"}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"asio\",\"driver\":\"asio:\"}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"asio\",\"driver\":\"asio:   \"}"));
    try std.testing.expect(isOutputConfiguredJson("{\"outputBackend\":\"asio\",\"driver\":\"asio:test\"}"));
    try std.testing.expect(isOutputConfiguredJson("{\"outputBackend\":\"wasapi\",\"wasapi\":{\"endpointId\":\"{0.0.0.00000000}.{1111}\"}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"wasapi\",\"wasapi\":null}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"wasapi\",\"wasapi\":{}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"wasapi\",\"wasapi\":{\"endpointId\":\"\"}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"wasapi\",\"wasapi\":{\"endpointId\":\"   \\t\\n\"}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"wasapi\",\"wasapi\":{\"endpointId\":123}}"));
    try std.testing.expect(isOutputConfiguredJson("{\"outputBackend\":\"aoip\",\"aoip\":{\"interfaceIp\":\"192.168.1.10\",\"mac\":\"f0d7afd04b1d\"}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"aoip\",\"aoip\":{}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"aoip\",\"aoip\":{\"interfaceIp\":\"192.168.1.10\"}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"aoip\",\"aoip\":{\"mac\":\"f0d7afd04b1d\"}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"aoip\",\"aoip\":{\"interfaceIp\":\"\",\"mac\":\"f0d7afd04b1d\"}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"aoip\",\"aoip\":{\"interfaceIp\":\"   \",\"mac\":\"f0d7afd04b1d\"}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"aoip\",\"aoip\":{\"interfaceIp\":\"192.168.1.10\",\"mac\":\"\"}}"));
    try std.testing.expect(!isOutputConfiguredJson("{\"outputBackend\":\"aoip\",\"aoip\":{\"interfaceIp\":\"192.168.1.10\",\"mac\":\"  \\t \"}}"));
    try std.testing.expectEqual(@as(u8, 10), exitCodeForError(error.OutputConfigurationRequired));
    try std.testing.expectEqual(@as(u8, 20), exitCodeForError(error.InvalidDesktopPlayback));
}

test "orphan retirement ignores replacement runtime and requires dead session processes" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    try temp.dir.makePath("observed");
    const dead: u32 = 0xfffffffc;
    const live = c.GetCurrentProcessId();
    var session = try u.parse("{\"orchestratorPid\":4294967292}");
    defer session.deinit();
    const marker = try u.join(&.{ home, "observed/hook-session.json" });
    defer a.free(marker);
    const config_path = try u.join(&.{ home, "observed/hook-config-test.bin" });
    defer a.free(config_path);
    const runtime = try u.join(&.{ home, "runtime.json" });
    defer a.free(runtime);
    const telemetry = try u.join(&.{ home, "observed/telemetry-service.json" });
    defer a.free(telemetry);
    try u.writeJson(marker, .{ .hookGeneration = 2, .pid = dead, .created = @as(u64, 1) });
    // Missing host identity cannot establish that teardown has finished.
    try std.testing.expect(!try orphanRetirable(home, session.value, home));
    var config = std.mem.zeroes(c.HookConfig);
    config.magic = c.NSP_HOOK_MAGIC;
    config.size = @sizeOf(c.HookConfig);
    config.host_pid = dead;
    config.target_created = 1;
    try u.write(config_path, std.mem.asBytes(&config));
    try std.testing.expect(try orphanRetirable(home, session.value, home));
    try session.value.object.put("orchestratorPid", .{ .integer = live });
    try std.testing.expect(!try orphanRetirable(home, session.value, home));
    try session.value.object.put("orchestratorPid", .{ .integer = dead });
    try u.writeJson(runtime, .{ .pid = live });
    try std.testing.expect(try orphanRetirable(home, session.value, home));
    try u.writeJson(runtime, .{ .pid = dead });
    config.host_pid = live;
    try u.write(config_path, std.mem.asBytes(&config));
    try std.testing.expect(!try orphanRetirable(home, session.value, home));
    config.host_pid = dead;
    try u.write(config_path, std.mem.asBytes(&config));
    try u.writeJson(telemetry, .{ .pid = live });
    try std.testing.expect(!try orphanRetirable(home, session.value, home));
    try u.writeJson(telemetry, .{ .pid = dead });
    try u.writeJson(marker, .{ .hookGeneration = 2, .pid = live, .created = (try u.processIdentity(live)).? });
    try std.testing.expect(!try orphanRetirable(home, session.value, home));
    try u.writeJson(marker, .{ .hookGeneration = 2, .pid = dead, .created = @as(u64, 1) });
    try std.testing.expect(try orphanRetirable(home, session.value, home));
    config.target_created = 2;
    try u.write(config_path, std.mem.asBytes(&config));
    try std.testing.expect(!try orphanRetirable(home, session.value, home));
    config.target_created = 1;
    try u.write(config_path, std.mem.asBytes(&config));
    try session.value.object.put("id", .{ .string = "orphan-test" });
    try session.value.object.put("outputDirectory", .{ .string = home });
    try session.value.object.put("state", .{ .string = "running" });
    const session_path = try u.join(&.{ home, "session.json" });
    defer a.free(session_path);
    try u.writeJson(session_path, session.value);
    const Audio = struct {
        var calls: usize = 0;
        fn absent() anyerror!u32 {
            return error.NoAudioHost;
        }
        fn inventory_error() anyerror!u32 {
            return error.ProcessInventory;
        }
        fn multiple() anyerror!u32 {
            return error.MultipleAudioHosts;
        }
        fn appears() anyerror!u32 {
            calls += 1;
            if (calls == 1) return error.NoAudioHost;
            return 1234;
        }
    };
    try std.testing.expectError(error.ProcessInventory, retireOrphanWithAudio(home, home, Audio.inventory_error));
    try std.testing.expectError(error.MultipleAudioHosts, retireOrphanWithAudio(home, home, Audio.multiple));
    try std.testing.expect(!try retireOrphanWithAudio(home, home, Audio.appears));
    // Full retirement and subsequent status revalidation must both work when
    // Windows has no audio host. No native Hook API is called in this case.
    try std.testing.expect(try retireOrphanWithAudio(home, home, Audio.absent));
    try std.testing.expect(try retireOrphanWithAudio(home, home, Audio.absent));
    var saved = try u.load(session_path);
    defer saved.deinit();
    try std.testing.expectEqualStrings("stopped", try u.string(u.field(saved.value, "state")));
    const proof_path = try u.join(&.{ home, "orphan-recovery.json" });
    defer a.free(proof_path);
    var proof = try u.load(proof_path);
    defer proof.deinit();
    try std.testing.expect(u.yes(u.field(proof.value, "audioHostAbsent")));
    try std.testing.expect(!u.yes(u.field(proof.value, "baselineVerified")));
}

test "start with omitted module paths confines paths under root and reports raw-bytes playbackRevision" {
    const SocketIO = @import("socket_io.zig").SocketIO;
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const root = try temp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const home = try u.join(&.{ root, "home" });
    defer a.free(home);
    try std.fs.cwd().makePath(home);

    const minimal_bytes = "{\n  \"outputBackend\": \"asio\",\n  \"driver\": \"asio:test\",\n  \"master\": 0.5\n}\n";
    const expected_rev = backend.sha256Hex(minimal_bytes);
    const cfg_path = try u.join(&.{ home, "playback.json" });
    defer a.free(cfg_path);
    try u.write(cfg_path, minimal_bytes);

    var server = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
    defer server.deinit();
    const runtime_path = try u.join(&.{ home, "runtime.json" });
    defer a.free(runtime_path);
    try u.writeJson(runtime_path, .{ .pid = c.GetCurrentProcessId(), .scheduler = "zig", .port = server.listen_address.getPort(), .token = "start-rev-test" });

    const State = struct {
        stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
        start_calls: std.atomic.Value(u32) = std.atomic.Value(u32).init(0),
        mutex: std.Thread.Mutex = .{},
        start_body: ?[]u8 = null,

        fn run(listener: *std.net.Server, state: *@This()) void {
            while (!state.stop.load(.acquire)) {
                const connection = listener.accept() catch |err| {
                    if (err != error.WouldBlock) break;
                    _ = SocketIO.waitReadable(listener.stream, 20) catch break;
                    continue;
                };
                defer connection.stream.close();
                var io = SocketIO.init(connection.stream, 2000) catch continue;
                var buf: [16384]u8 = undefined;
                var used: usize = 0;
                var header_end: ?usize = null;
                var content_length: usize = 0;
                while (used < buf.len) {
                    const nread = io.read(buf[used..]) catch break;
                    if (nread == 0) break;
                    used += nread;
                    if (header_end == null) {
                        if (std.mem.indexOf(u8, buf[0..used], "\r\n\r\n")) |idx| {
                            header_end = idx + 4;
                            const headers = buf[0..idx];
                            if (std.mem.indexOf(u8, headers, "Content-Length:")) |cl_idx| {
                                const rest = std.mem.trimLeft(u8, headers[cl_idx + "Content-Length:".len ..], " \t");
                                const line_end = std.mem.indexOf(u8, rest, "\r\n") orelse rest.len;
                                content_length = std.fmt.parseInt(usize, std.mem.trim(u8, rest[0..line_end], " \t"), 10) catch 0;
                            }
                        }
                    }
                    if (header_end) |hend| {
                        if (used >= hend + content_length) break;
                    }
                }
                const hend = header_end orelse continue;
                const req = buf[0..used];
                const body = if (hend + content_length <= used) buf[hend .. hend + content_length] else buf[hend..used];
                if (std.mem.startsWith(u8, req, "POST /api/backend/status ")) {
                    const reply_body = "{\"backend\":\"ready\",\"scheduler\":\"zig\",\"sessionState\":\"idle\"}";
                    const resp = u.fmt("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {d}\r\nConnection: close\r\n\r\n{s}", .{ reply_body.len, reply_body }) catch continue;
                    defer a.free(resp);
                    io.writer().writeAll(resp) catch {};
                } else if (std.mem.startsWith(u8, req, "POST /api/backend/start-session ")) {
                    state.mutex.lock();
                    if (state.start_body) |prev| a.free(prev);
                    state.start_body = a.dupe(u8, body) catch null;
                    state.mutex.unlock();
                    _ = state.start_calls.fetchAdd(1, .release);
                    const reply_body = "{\"backend\":\"ready\",\"scheduler\":\"zig\",\"sessionState\":\"starting\"}";
                    const resp = u.fmt("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {d}\r\nConnection: close\r\n\r\n{s}", .{ reply_body.len, reply_body }) catch continue;
                    defer a.free(resp);
                    io.writer().writeAll(resp) catch {};
                }
            }
        }
    };

    var state = State{};
    defer if (state.start_body) |body| a.free(body);
    const thread = try std.Thread.spawn(.{}, State.run, .{ &server, &state });
    defer {
        state.stop.store(true, .release);
        thread.join();
    }

    const code = try run(&.{ "scheduler", "start", "--owner-pid", "1", "--endpoint", "fixture", "--playback-config", cfg_path }, root, home);
    try std.testing.expectEqual(@as(u8, 11), code);
    try std.testing.expectEqual(@as(u32, 1), state.start_calls.load(.acquire));

    state.mutex.lock();
    const captured = try a.dupe(u8, state.start_body.?);
    state.mutex.unlock();
    defer a.free(captured);

    var parsed = try u.parse(captured);
    defer parsed.deinit();
    try std.testing.expectEqualStrings(&expected_rev, try u.string(u.field(parsed.value, "playbackRevision")));
    const pb = u.field(parsed.value, "playback");
    const expected_bridge = try module_guard.resolveInstallModule(a, root, .bridge_dll);
    defer a.free(expected_bridge);
    const expected_asio = try module_guard.resolveInstallModule(a, root, .asio_dll);
    defer a.free(expected_asio);
    try std.testing.expectEqualStrings(expected_bridge, try u.string(u.field(pb, "bridgeDll")));
    try std.testing.expectEqualStrings(expected_asio, try u.string(u.field(pb, "asioDll")));

    // Untrusted module path must fail before contacting start-session.
    const untrusted_path = try u.join(&.{ home, "untrusted.json" });
    defer a.free(untrusted_path);
    try u.write(untrusted_path, "{\"outputBackend\":\"asio\",\"bridgeDll\":\"C:/fixture/evil.dll\",\"driver\":\"asio:test\"}");
    try std.testing.expectEqual(@as(u8, 20), try run(&.{ "scheduler", "start", "--owner-pid", "1", "--endpoint", "fixture", "--playback-config", untrusted_path }, root, home));
    try std.testing.expectEqual(@as(u32, 1), state.start_calls.load(.acquire));
    const failure_path = try u.join(&.{ home, "last-error.json" });
    defer a.free(failure_path);
    var failure = try u.load(failure_path);
    defer failure.deinit();
    try std.testing.expectEqualStrings("UntrustedModulePath", try u.string(u.field(failure.value, "error")));
}

test "read-only HTTP status observation skips hook-status marker flushes while CLI status writes them" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const json_marker = try u.join(&.{ home, "hook-status.json" });
    defer a.free(json_marker);
    const ini_marker = try u.join(&.{ home, "hook-status.ini" });
    defer a.free(ini_marker);

    try std.testing.expect(!shouldWriteMarkers("status", true));
    try std.testing.expect(shouldWriteMarkers("status", false));
    try std.testing.expect(shouldWriteMarkers("stop", true));
    try std.testing.expect(shouldWriteMarkers("start", true));

    const observed = try runObserved(&.{ "scheduler", "status" }, home, home, true);
    try std.testing.expectEqual(@as(u8, 10), observed);
    try std.testing.expect(!u.exists(json_marker));
    try std.testing.expect(!u.exists(ini_marker));

    const cli_code = try run(&.{ "scheduler", "status", "--request-id", "cli-check" }, home, home);
    try std.testing.expectEqual(@as(u8, 10), cli_code);
    try std.testing.expect(u.exists(json_marker));
    try std.testing.expect(u.exists(ini_marker));
}
