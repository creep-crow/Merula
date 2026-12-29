// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const std = @import("std");
const u = @import("common.zig");

pub const mirrored_fault_log_name = "last-fault.log";
pub const max_fault_summary_bytes: usize = 8 * 1024;
pub const fault_summary_truncation_marker = "\n[... truncated ...]\n";
const fault_summary_header = "Merula Fault Summary";

pub const FaultSummaryIdentity = struct {
    backend_pid: u32,
    session_state: []const u8,
    session_id: []const u8,
    code: []const u8,
    category: []const u8,
    occurred_at: i64,
};

pub const Fault = struct {
    code: []const u8,
    category: []const u8,
    summary: []const u8,
    detail: []const u8,
    recoverable: bool = true,
    logPath: []const u8 = "",
    occurredAt: i64 = 0,

    pub fn clone(self: Fault, alloc: std.mem.Allocator) !Fault {
        return .{
            .code = try alloc.dupe(u8, self.code),
            .category = try alloc.dupe(u8, self.category),
            .summary = try alloc.dupe(u8, self.summary),
            .detail = try alloc.dupe(u8, self.detail),
            .recoverable = self.recoverable,
            .logPath = try alloc.dupe(u8, self.logPath),
            .occurredAt = self.occurredAt,
        };
    }
};

pub fn classifyError(err_name: []const u8, source: []const u8, log_path: []const u8, occurred_at: i64) Fault {
    const code = if (err_name.len > 0) err_name else "UnknownFault";
    if (std.mem.eql(u8, code, "PcmStereoGainUnavailable")) {
        return .{
            .code = code,
            .category = "installation_incomplete",
            .summary = "Stereo PCM gain unavailable",
            .detail = "Use the matching PCM ingress module or set the stereo PCM input gain to 0 dB before starting.",
            .recoverable = false,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    const invalid_filter = std.mem.eql(u8, code, "LsacFilterInvalid");
    if (invalid_filter or std.mem.eql(u8, code, "LsacFilterUnavailable")) {
        return .{
            .code = code,
            .category = "config_invalid",
            .summary = if (invalid_filter) "Invalid LSAC filter" else "LSAC filter unavailable",
            .detail = if (invalid_filter)
                "Choose a 48 kHz, 12-input NSPNBF01 measurement filter (.nbf) in LSAC. A reverb WAV cannot be used as an LSAC filter."
            else
                "Check the LSAC filter path and read permissions. Choose a readable local .nbf file outside linked folders.",
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    if (std.mem.eql(u8, code, "SessionScriptUnavailable") or
        std.mem.eql(u8, code, "RestoreScriptUnavailable") or
        std.mem.eql(u8, code, "SpatialQueryUnavailable") or
        std.mem.eql(u8, code, "MissingRuntimeDependency"))
    {
        return .{
            .code = code,
            .category = "installation_incomplete",
            .summary = "Required Merula files unavailable",
            .detail = "Check the installation and file permissions before trying to start again.",
            .recoverable = false,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    // A legacy start-error file always indicated a hook failure. New
    // pre-hook failures carry a distinct source and a structured category.
    if (std.mem.eql(u8, source, "start-error") or
        std.mem.eql(u8, code, "BaselineNotVerified") or
        std.mem.eql(u8, code, "LegacyHookNeedsPythonRecovery") or
        std.mem.startsWith(u8, code, "Hook"))
    {
        return .{
            .code = code,
            .category = "hook_activation",
            .summary = "Audio hook activation failed",
            .detail = "Merula locked the active session after the Windows audio hook failed to start. Stop and recover to restore your output endpoint.",
            .recoverable = true,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    if (std.mem.eql(u8, source, "aoip-output-fault") or
        std.mem.startsWith(u8, code, "Aoip"))
    {
        return .{
            .code = code,
            .category = "aoip_output",
            .summary = "AoIP output stream fault",
            .detail = "The Inferno AoIP output stream reported a transport or synchronization fault. Stop and recover to reset the output.",
            .recoverable = true,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    if (std.mem.eql(u8, code, "InvalidConfig") or
        std.mem.eql(u8, code, "InvalidStereoGainDb") or
        std.mem.eql(u8, code, "InvalidPaddedStereo") or
        std.mem.eql(u8, code, "BinauralBrirRequired") or
        std.mem.eql(u8, code, "ExternalTrackerUnavailable") or
        std.mem.eql(u8, code, "InvalidDesktopPlaybackPath") or
        std.mem.eql(u8, code, "LsacFilterRequired") or
        std.mem.eql(u8, code, "LsacAdapterRequired") or
        std.mem.eql(u8, code, "ConflictingLsacConfig") or
        std.mem.eql(u8, code, "LsacRequires714Wasapi") or
        std.mem.eql(u8, code, "WasapiRequiresLsac48000") or
        std.mem.eql(u8, code, "OutputConfigurationRequired") or
        std.mem.startsWith(u8, code, "BinauralRequires") or
        std.mem.startsWith(u8, code, "BinauralConflicts") or
        std.mem.startsWith(u8, code, "InvalidBinaural") or
        std.mem.eql(u8, code, "UntrustedModulePath") or
        std.mem.eql(u8, code, "ActivePlaybackConfiguration") or
        std.mem.eql(u8, code, "InvalidConfigurationRevision"))
    {
        return .{
            .code = code,
            .category = "config_invalid",
            .summary = "Session configuration invalid",
            .detail = "Merula rejected the session configuration or module path. Inspect the log, correct the settings, and recover.",
            .recoverable = true,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    if (std.mem.eql(u8, code, "NoAudioHost") or
        std.mem.eql(u8, code, "MultipleAudioHosts") or
        std.mem.eql(u8, code, "EndpointRequired") or
        std.mem.startsWith(u8, code, "Wasapi") or
        std.mem.startsWith(u8, code, "Asio"))
    {
        return .{
            .code = code,
            .category = "device_unavailable",
            .summary = "Audio device or host unavailable",
            .detail = "The configured audio endpoint or Windows audio host could not be accessed. Verify the device connection and recover the session.",
            .recoverable = true,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    if (std.mem.eql(u8, code, "StopEvidenceRequired") or
        std.mem.eql(u8, code, "OwnershipUnknown") or
        std.mem.eql(u8, code, "OwnerConflict") or
        std.mem.eql(u8, code, "ExistingBackendMustBeStoppedExplicitly"))
    {
        return .{
            .code = code,
            .category = "process_lock",
            .summary = "Audio session lock could not be released",
            .detail = "A locked audio driver or active session process prevented verified teardown. Open the session log for diagnostics before retrying.",
            .recoverable = false,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    if (std.mem.eql(u8, code, "StopTimedOut")) {
        return .{
            .code = code,
            .category = "stop_timeout",
            .summary = "Session stop timed out",
            .detail = "Merula did not receive clean teardown confirmation before the stop deadline; resources were retained. Run Stop & Recover to verify restoration.",
            .recoverable = true,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    if (std.mem.eql(u8, code, "UncleanExit")) {
        return .{
            .code = code,
            .category = "unclean_exit",
            .summary = "Session ended unexpectedly",
            .detail = "The session exited without confirmed clean stop and endpoint restore. Run Stop & Recover to restore your Windows audio endpoint.",
            .recoverable = true,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    if (std.mem.eql(u8, code, "RecoveryRequired")) {
        return .{
            .code = code,
            .category = "recovery_required",
            .summary = "Previous session requires recovery",
            .detail = "Merula detected an unclosed prior session. Run Stop & Recover to verify teardown and restore the Windows audio endpoint.",
            .recoverable = true,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    if (std.mem.eql(u8, source, "session-start") or
        std.mem.eql(u8, code, "LaunchFailed") or
        std.mem.eql(u8, code, "BackendStart") or
        std.mem.eql(u8, code, "BackendTimeout") or
        std.mem.startsWith(u8, code, "ReadyEvent"))
    {
        return .{
            .code = code,
            .category = "launch_failed",
            .summary = "Session launch failed",
            .detail = "Merula could not start the audio session host. Inspect the session log and run Stop & Recover to clear the lock.",
            .recoverable = true,
            .logPath = log_path,
            .occurredAt = occurred_at,
        };
    }
    return .{
        .code = code,
        .category = "unknown",
        .summary = "Session faulted",
        .detail = "Merula locked the session after an unexpected runtime error. Run Stop & Recover or open the session log for details.",
        .recoverable = true,
        .logPath = log_path,
        .occurredAt = occurred_at,
    };
}

pub fn classifyAoipFault(alloc: std.mem.Allocator, fault_code: u32, log_path: []const u8, occurred_at: i64) !Fault {
    const code = try std.fmt.allocPrint(alloc, "AoipOutputFault({d})", .{fault_code});
    const detail = try std.fmt.allocPrint(
        alloc,
        "The Inferno AoIP output stream reported fault code {d}. Stop and recover to release the lock and reset output routing.",
        .{fault_code},
    );
    return .{
        .code = code,
        .category = try alloc.dupe(u8, "aoip_output"),
        .summary = try alloc.dupe(u8, "AoIP output stream fault"),
        .detail = detail,
        .recoverable = true,
        .logPath = try alloc.dupe(u8, log_path),
        .occurredAt = occurred_at,
    };
}

fn parseTimestamp(value: u.Value) i64 {
    return switch (value) {
        .integer => |n| n,
        else => 0,
    };
}

fn parseStructuredObject(alloc: std.mem.Allocator, obj: u.Value, fallback_log_path: []const u8) !?Fault {
    if (obj != .object) return null;
    const code = u.string(u.field(obj, "code")) catch return null;
    const category = u.string(u.field(obj, "category")) catch return null;
    if (code.len == 0 or category.len == 0) return null;
    const defaults = classifyError(code, "", fallback_log_path, 0);
    const summary_raw = u.string(u.field(obj, "summary")) catch defaults.summary;
    const detail_raw = u.string(u.field(obj, "detail")) catch defaults.detail;
    const log_raw = u.string(u.field(obj, "logPath")) catch "";
    const effective_log = if (log_raw.len > 0) log_raw else fallback_log_path;
    const rec_val = u.field(obj, "recoverable");
    const recoverable = if (rec_val == .bool) rec_val.bool else defaults.recoverable;
    const ts = parseTimestamp(u.field(obj, "occurredAt"));
    return .{
        .code = try alloc.dupe(u8, code),
        .category = try alloc.dupe(u8, category),
        .summary = try alloc.dupe(u8, if (summary_raw.len > 0) summary_raw else defaults.summary),
        .detail = try alloc.dupe(u8, if (detail_raw.len > 0) detail_raw else defaults.detail),
        .recoverable = recoverable,
        .logPath = try alloc.dupe(u8, effective_log),
        .occurredAt = ts,
    };
}

pub fn fromJsonValue(alloc: std.mem.Allocator, value: u.Value, source_hint: []const u8, fallback_log_path: []const u8) !?Fault {
    if (value != .object) return null;
    const nested = u.field(value, "fault");
    if (nested == .object) {
        if (try parseStructuredObject(alloc, nested, fallback_log_path)) |parsed| return parsed;
    }
    if (try parseStructuredObject(alloc, value, fallback_log_path)) |parsed| return parsed;
    if (nested == .integer and nested.integer > 0) {
        const ts = parseTimestamp(u.field(value, "occurredAt"));
        return try classifyAoipFault(alloc, @intCast(nested.integer), fallback_log_path, ts);
    }
    if (u.string(u.field(value, "errorName"))) |err_name| {
        if (err_name.len > 0) {
            const ts = parseTimestamp(u.field(value, "occurredAt"));
            return try classifyError(err_name, source_hint, fallback_log_path, ts).clone(alloc);
        }
    } else |_| {}
    if (u.string(u.field(value, "error"))) |err_name| {
        if (err_name.len > 0) {
            const ts = blk: {
                const occurred = parseTimestamp(u.field(value, "occurredAt"));
                if (occurred != 0) break :blk occurred;
                break :blk parseTimestamp(u.field(value, "checkedAt"));
            };
            return try classifyError(err_name, source_hint, fallback_log_path, ts).clone(alloc);
        }
    } else |_| {}
    return null;
}

fn readFaultFile(alloc: std.mem.Allocator, path: []const u8, source_hint: []const u8) !?Fault {
    if (!u.exists(path)) return null;
    var parsed = u.load(path) catch return null;
    defer parsed.deinit();
    return try fromJsonValue(alloc, parsed.value, source_hint, path);
}

pub fn readSessionFault(alloc: std.mem.Allocator, home: []const u8, output_dir: ?[]const u8) !?Fault {
    if (output_dir) |dir| {
        if (dir.len > 0) {
            const candidates = [_]struct { sub: []const u8, leaf: []const u8, hint: []const u8 }{
                .{ .sub = "observed", .leaf = "start-error.json", .hint = "start-error" },
                .{ .sub = "observed", .leaf = "aoip-output-fault.json", .hint = "aoip-output-fault" },
                .{ .sub = "", .leaf = "start-error.json", .hint = "start-error" },
                .{ .sub = "", .leaf = "aoip-output-fault.json", .hint = "aoip-output-fault" },
            };
            for (candidates) |candidate| {
                const path = if (candidate.sub.len > 0)
                    try u.join(&.{ dir, candidate.sub, candidate.leaf })
                else
                    try u.join(&.{ dir, candidate.leaf });
                defer u.a.free(path);
                if (try readFaultFile(alloc, path, candidate.hint)) |found| return found;
            }
            // A control error in the shared home may belong to a previous
            // start or a later stop. Never present it as this session's cause.
            return null;
        }
    }
    const last_error = try u.join(&.{ home, "last-error.json" });
    defer u.a.free(last_error);
    return try readFaultFile(alloc, last_error, "last-error");
}

fn appendSanitizedSingleLine(out: *std.ArrayList(u8), raw: []const u8) !void {
    var i: usize = 0;
    while (i < raw.len) {
        const b = raw[i];
        // Strip ANSI CSI escape sequences (ESC '[' ... final byte 0x40..0x7E).
        if (b == 0x1b) {
            i += 1;
            if (i < raw.len and raw[i] == '[') {
                i += 1;
                while (i < raw.len) : (i += 1) {
                    if (raw[i] >= 0x40 and raw[i] <= 0x7e) {
                        i += 1;
                        break;
                    }
                }
            }
            continue;
        }
        if (b == '\r' or b == '\n' or b == '\t') {
            try out.append(' ');
        } else if (b >= 0x20 and b != 0x7f) {
            try out.append(b);
        }
        i += 1;
    }
}

fn appendStructuredField(out: *std.ArrayList(u8), key: []const u8, value: []const u8) !void {
    try out.appendSlice(key);
    try out.appendSlice(": ");
    try appendSanitizedSingleLine(out, value);
    try out.append('\n');
}

/// Formats a strictly allowlisted, structured fault summary bound to the
/// current backend, session, and fault. Output is bounded to
/// `max_fault_summary_bytes`, releasing the working buffer and preserving
/// `fault_summary_truncation_marker` when oversized.
pub fn formatStructuredFaultSummary(alloc: std.mem.Allocator, identity: FaultSummaryIdentity, fault: Fault) ![]u8 {
    var out = std.ArrayList(u8).init(alloc);
    defer out.deinit();

    try out.appendSlice(fault_summary_header);
    try out.append('\n');
    try out.appendSlice("formatVersion: 1\n");
    try out.writer().print("backendPid: {d}\n", .{identity.backend_pid});
    try appendStructuredField(&out, "sessionState", identity.session_state);
    try appendStructuredField(&out, "sessionId", identity.session_id);
    try appendStructuredField(&out, "code", identity.code);
    try appendStructuredField(&out, "category", identity.category);
    try out.writer().print("recoverable: {s}\n", .{if (fault.recoverable) "true" else "false"});
    try out.writer().print("occurredAt: {d}\n", .{identity.occurred_at});
    try appendStructuredField(&out, "summary", fault.summary);
    try appendStructuredField(&out, "detail", fault.detail);

    if (out.items.len > max_fault_summary_bytes) {
        const marker = fault_summary_truncation_marker;
        var keep = max_fault_summary_bytes - marker.len;
        // Back up to a valid UTF-8 codepoint boundary.
        while (keep > 0 and (out.items[keep] & 0xC0) == 0x80) : (keep -= 1) {}
        const bounded = try alloc.alloc(u8, keep + marker.len);
        @memcpy(bounded[0..keep], out.items[0..keep]);
        @memcpy(bounded[keep..], marker);
        return bounded;
    }
    return try out.toOwnedSlice();
}

fn eqlSanitizedSingleLine(actual: []const u8, expected_raw: []const u8) bool {
    var ai: usize = 0;
    var ei: usize = 0;
    while (ei < expected_raw.len) {
        const b = expected_raw[ei];
        if (b == 0x1b) {
            ei += 1;
            if (ei < expected_raw.len and expected_raw[ei] == '[') {
                ei += 1;
                while (ei < expected_raw.len) : (ei += 1) {
                    if (expected_raw[ei] >= 0x40 and expected_raw[ei] <= 0x7e) {
                        ei += 1;
                        break;
                    }
                }
            }
            continue;
        }
        const expected_ch: ?u8 = if (b == '\r' or b == '\n' or b == '\t')
            ' '
        else if (b >= 0x20 and b != 0x7f)
            b
        else
            null;
        ei += 1;
        if (expected_ch) |ch| {
            if (ai >= actual.len or actual[ai] != ch) return false;
            ai += 1;
        }
    }
    return ai == actual.len;
}

/// Verifies that `bytes` is a v1 structured fault summary whose bound
/// backend, session, and fault identity matches `expected`.
pub fn matchesStructuredFaultSummary(bytes: []const u8, expected: FaultSummaryIdentity) bool {
    if (expected.backend_pid == 0 or expected.session_state.len == 0 or expected.code.len == 0 or expected.category.len == 0) {
        return false;
    }
    if (bytes.len == 0 or bytes.len > max_fault_summary_bytes) return false;

    var lines = std.mem.splitScalar(u8, bytes, '\n');
    const first_raw = lines.next() orelse return false;
    const first = std.mem.trimRight(u8, first_raw, "\r");
    if (!std.mem.eql(u8, first, fault_summary_header)) return false;

    var seen_version = false;
    var seen_pid = false;
    var seen_state = false;
    var seen_session = false;
    var seen_code = false;
    var seen_category = false;
    var seen_occurred_at = false;

    while (lines.next()) |raw_line| {
        const line = std.mem.trimRight(u8, raw_line, "\r");
        if (line.len == 0) continue;
        if (std.mem.startsWith(u8, line, "formatVersion: ")) {
            if (seen_version) return false;
            seen_version = true;
            if (!std.mem.eql(u8, line["formatVersion: ".len..], "1")) return false;
        } else if (std.mem.startsWith(u8, line, "backendPid: ")) {
            if (seen_pid) return false;
            seen_pid = true;
            const pid = std.fmt.parseInt(u32, line["backendPid: ".len..], 10) catch return false;
            if (pid != expected.backend_pid) return false;
        } else if (std.mem.startsWith(u8, line, "sessionState: ")) {
            if (seen_state) return false;
            seen_state = true;
            if (!eqlSanitizedSingleLine(line["sessionState: ".len..], expected.session_state)) return false;
        } else if (std.mem.startsWith(u8, line, "sessionId: ")) {
            if (seen_session) return false;
            seen_session = true;
            if (!eqlSanitizedSingleLine(line["sessionId: ".len..], expected.session_id)) return false;
        } else if (std.mem.startsWith(u8, line, "code: ")) {
            if (seen_code) return false;
            seen_code = true;
            if (!eqlSanitizedSingleLine(line["code: ".len..], expected.code)) return false;
        } else if (std.mem.startsWith(u8, line, "category: ")) {
            if (seen_category) return false;
            seen_category = true;
            if (!eqlSanitizedSingleLine(line["category: ".len..], expected.category)) return false;
        } else if (std.mem.startsWith(u8, line, "occurredAt: ")) {
            if (seen_occurred_at) return false;
            seen_occurred_at = true;
            const ts = std.fmt.parseInt(i64, line["occurredAt: ".len..], 10) catch return false;
            if (ts != expected.occurred_at) return false;
        }
    }

    return seen_version and seen_pid and seen_state and seen_session and seen_code and seen_category and seen_occurred_at;
}

test "a previous control failure cannot replace the next session's fault" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const alloc = arena.allocator();
    const home = try tmp.dir.realpathAlloc(alloc, ".");
    const last_error = try std.fs.path.join(alloc, &.{ home, "last-error.json" });
    try u.writeJson(last_error, .{ .@"error" = "SessionScriptUnavailable" });
    const prior = (try readSessionFault(alloc, home, null)).?;
    try std.testing.expectEqualStrings("installation_incomplete", prior.category);
    try std.testing.expect(!prior.recoverable);
    const next = try std.fs.path.join(alloc, &.{ home, "sessions", "next" });
    try std.testing.expect(try readSessionFault(alloc, home, next) == null);
}

test "classifies legacy start-error, aoip-output-fault, and last-error files into structured faults" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const alloc = arena.allocator();

    var start_json = try u.parse("{\"errorName\":\"HookStartTimeout\"}");
    defer start_json.deinit();
    const start_fault = (try fromJsonValue(alloc, start_json.value, "start-error", "C:/sessions/s1/observed/start-error.json")).?;
    try std.testing.expectEqualStrings("HookStartTimeout", start_fault.code);
    try std.testing.expectEqualStrings("hook_activation", start_fault.category);
    try std.testing.expect(start_fault.recoverable);
    try std.testing.expectEqualStrings("C:/sessions/s1/observed/start-error.json", start_fault.logPath);

    var aoip_json = try u.parse("{\"fault\":3,\"captureAction\":\"unchanged\"}");
    defer aoip_json.deinit();
    const aoip_fault = (try fromJsonValue(alloc, aoip_json.value, "aoip-output-fault", "C:/sessions/s1/observed/aoip-output-fault.json")).?;
    try std.testing.expectEqualStrings("AoipOutputFault(3)", aoip_fault.code);
    try std.testing.expectEqualStrings("aoip_output", aoip_fault.category);
    try std.testing.expect(aoip_fault.recoverable);

    var last_json = try u.parse("{\"code\":20,\"checkedAt\":1700000000,\"action\":\"stop\",\"error\":\"StopEvidenceRequired\"}");
    defer last_json.deinit();
    const lock_fault = (try fromJsonValue(alloc, last_json.value, "last-error", "C:/home/last-error.json")).?;
    try std.testing.expectEqualStrings("StopEvidenceRequired", lock_fault.code);
    try std.testing.expectEqualStrings("process_lock", lock_fault.category);
    try std.testing.expect(!lock_fault.recoverable);
    try std.testing.expectEqual(@as(i64, 1700000000), lock_fault.occurredAt);
}

test "classifies all nine validation codes under config_invalid before Wasapi prefix" {
    const config_codes = [_][]const u8{
        "BinauralBrirRequired",
        "ExternalTrackerUnavailable",
        "InvalidDesktopPlaybackPath",
        "LsacFilterRequired",
        "LsacAdapterRequired",
        "ConflictingLsacConfig",
        "LsacRequires714Wasapi",
        "WasapiRequiresLsac48000",
        "OutputConfigurationRequired",
    };
    for (config_codes) |code| {
        const fault = classifyError(code, "status", "C:/ProgramData/Merula/Runtime/last-error.json", 1700000001);
        try std.testing.expectEqualStrings("config_invalid", fault.category);
        try std.testing.expectEqualStrings(code, fault.code);
        try std.testing.expect(fault.recoverable);
    }
    const wasapi_device = classifyError("WasapiUnsupportedFormat", "status", "", 0);
    try std.testing.expectEqualStrings("device_unavailable", wasapi_device.category);
}

test "formatStructuredFaultSummary binds identity, sanitizes fields, and bounds oversized output without leaking" {
    const alloc = std.testing.allocator;
    const base_fault = classifyError("WasapiRequiresLsac48000", "status", "C:/ProgramData/Merula/Runtime/last-error.json", 1700000042);
    const identity = FaultSummaryIdentity{
        .backend_pid = 4242,
        .session_state = "faulted",
        .session_id = "sess-001",
        .code = base_fault.code,
        .category = base_fault.category,
        .occurred_at = base_fault.occurredAt,
    };

    const summary = try formatStructuredFaultSummary(alloc, identity, base_fault);
    defer alloc.free(summary);

    try std.testing.expect(matchesStructuredFaultSummary(summary, identity));
    // Must not leak elevated runtime logPath across the boundary.
    try std.testing.expect(std.mem.indexOf(u8, summary, "ProgramData") == null);
    try std.testing.expect(std.mem.indexOf(u8, summary, "last-error.json") == null);

    // Identity mismatches must be rejected.
    var wrong_pid = identity;
    wrong_pid.backend_pid = 9999;
    try std.testing.expect(!matchesStructuredFaultSummary(summary, wrong_pid));

    var wrong_session = identity;
    wrong_session.session_id = "sess-002";
    try std.testing.expect(!matchesStructuredFaultSummary(summary, wrong_session));

    var wrong_state = identity;
    wrong_state.session_state = "recovery-required";
    try std.testing.expect(!matchesStructuredFaultSummary(summary, wrong_state));

    var wrong_code = identity;
    wrong_code.code = "HookStartTimeout";
    try std.testing.expect(!matchesStructuredFaultSummary(summary, wrong_code));

    var wrong_ts = identity;
    wrong_ts.occurred_at = 1700000099;
    try std.testing.expect(!matchesStructuredFaultSummary(summary, wrong_ts));

    // Control characters and newlines in fields cannot inject spoofed headers.
    var injected_fault = base_fault;
    injected_fault.detail = "\x1b[31mBad\x1b[0m\x07\nbackendPid: 9999\nsessionId: spoofed";
    const cleaned = try formatStructuredFaultSummary(alloc, identity, injected_fault);
    defer alloc.free(cleaned);
    try std.testing.expect(std.mem.indexOf(u8, cleaned, "\x1b") == null);
    try std.testing.expect(std.mem.indexOf(u8, cleaned, "\x07") == null);
    try std.testing.expect(matchesStructuredFaultSummary(cleaned, identity));
    try std.testing.expect(!matchesStructuredFaultSummary(cleaned, wrong_pid));

    // Oversized output must release its working buffer (checked by std.testing.allocator),
    // preserve the truncation marker, stay within max_fault_summary_bytes, and keep identity intact.
    const huge_detail = try alloc.alloc(u8, max_fault_summary_bytes + 2048);
    defer alloc.free(huge_detail);
    @memset(huge_detail, 'X');
    var oversized_fault = base_fault;
    oversized_fault.detail = huge_detail;
    const bounded = try formatStructuredFaultSummary(alloc, identity, oversized_fault);
    defer alloc.free(bounded);
    try std.testing.expect(bounded.len <= max_fault_summary_bytes);
    try std.testing.expect(std.mem.endsWith(u8, bounded, fault_summary_truncation_marker));
    try std.testing.expect(matchesStructuredFaultSummary(bounded, identity));
}
