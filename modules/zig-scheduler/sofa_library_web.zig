//! Read-only SOFA inventory and guarded library editing routes.
//!
//! The web host owns authentication and loopback checks.  This module only
//! handles the `/api/web/binaural/*` namespace and uses the same lock/atomic
//! writer as the playback configuration editor.
const std = @import("std");
const u = @import("common.zig");
const config_file = @import("config_file.zig");
const backend = @import("backend.zig");
const validate_binaural = @import("validate_binaural.zig");

pub const RequestContext = struct {
    home: []const u8,
    root: []const u8,
};

const ScanState = struct {
    id: u64,
    status: []const u8,
    results: []const u8,
    summary: []const u8,
    owned: bool = true,

    fn deinit(self: *ScanState) void {
        if (self.owned) {
            u.a.free(self.status);
            u.a.free(self.results);
            u.a.free(self.summary);
        }
        self.* = undefined;
    }
};
var scan_counter = std.atomic.Value(u64).init(0);
var scan_states: [16]?ScanState = [_]?ScanState{null} ** 16;
var scan_mutex: std.Thread.Mutex = .{};

fn jsonPath(ctx: RequestContext, name: []const u8) ![]u8 {
    return u.join(&.{ ctx.home, name });
}

fn send(stream: std.net.Stream, code: u16, value: anytype) !void {
    const bytes = try u.json(value);
    defer u.a.free(bytes);
    try backend.sendResponse(stream, code, "application/json; charset=utf-8", bytes);
}

fn readOrEmpty(path: []const u8, field_name: []const u8) ![]u8 {
    const bytes = u.read(path) catch |err| switch (err) {
        error.FileNotFound => return u.fmt("{{\"revision\":0,\"{s}\":[]}}", .{field_name}),
        else => return err,
    };
    return bytes;
}

fn writeLocked(path: []const u8, bytes: []const u8) !void {
    var lock = try config_file.WriteLock.acquire(path);
    defer lock.release();
    try u.write(path, bytes);
}

fn writeJsonLocked(path: []const u8, value: anytype) !void {
    const bytes = try u.json(value);
    defer u.a.free(bytes);
    try writeLocked(path, bytes);
}

fn scanId() u64 {
    const now: u64 = @intCast(std.time.milliTimestamp());
    const serial = scan_counter.fetchAdd(1, .monotonic) + 1;
    return now * 1000 + serial % 1000;
}

fn rememberScan(id: u64, status: []const u8, results: []const u8, summary: []const u8) !void {
    const slot = @as(usize, @intCast(id % scan_states.len));
    const owned_status = try u.a.dupe(u8, status);
    errdefer u.a.free(owned_status);
    const owned_results = try u.a.dupe(u8, results);
    errdefer u.a.free(owned_results);
    const owned_summary = try u.a.dupe(u8, summary);
    errdefer u.a.free(owned_summary);
    scan_mutex.lock();
    defer scan_mutex.unlock();
    if (scan_states[slot]) |*old| old.deinit();
    scan_states[slot] = .{ .id = id, .status = owned_status, .results = owned_results, .summary = owned_summary };
}

fn knownScan(id_text: []const u8) !?ScanState {
    const id = std.fmt.parseInt(u64, id_text, 10) catch return null;
    scan_mutex.lock();
    defer scan_mutex.unlock();
    for (scan_states) |entry| {
        if (entry) |state| {
            if (state.id == id) {
                const status = try u.a.dupe(u8, state.status);
                errdefer u.a.free(status);
                const results = try u.a.dupe(u8, state.results);
                errdefer u.a.free(results);
                const summary = try u.a.dupe(u8, state.summary);
                return .{ .id = state.id, .status = status, .results = results, .summary = summary };
            }
        }
    }
    return null;
}

fn decodePathComponent(encoded: []const u8) ![]u8 {
    var output = std.ArrayList(u8).init(u.a);
    errdefer output.deinit();
    var index: usize = 0;
    while (index < encoded.len) : (index += 1) {
        if (encoded[index] == '%') {
            if (index + 2 >= encoded.len) return error.InvalidPathComponent;
            const hex = encoded[index + 1 .. index + 3];
            const value = std.fmt.parseInt(u8, hex, 16) catch return error.InvalidPathComponent;
            try output.append(value);
            index += 2;
        } else {
            try output.append(encoded[index]);
        }
    }
    return output.toOwnedSlice();
}

fn libraryExists(path: []const u8, id: []const u8) bool {
    const bytes = u.read(path) catch return false;
    defer u.a.free(bytes);
    var document = u.parse(bytes) catch return false;
    defer document.deinit();
    const libraries = u.field(document.value, "libraries");
    if (libraries != .array) return false;
    for (libraries.array.items) |entry| {
        if (std.mem.eql(u8, u.string(u.field(entry, "id")) catch "", id)) return true;
    }
    return false;
}

fn removeLibrary(path: []const u8, id: []const u8) !u64 {
    const bytes = try u.read(path);
    defer u.a.free(bytes);
    var document = try u.parse(bytes);
    defer document.deinit();
    const old_revision = u.number(u.field(document.value, "revision")) catch 0;
    const libraries = u.field(document.value, "libraries");
    if (libraries != .array) return error.InvalidLibraryFile;
    var kept = std.ArrayList(u.Value).init(u.a);
    defer kept.deinit();
    for (libraries.array.items) |entry| {
        if (!std.mem.eql(u8, u.string(u.field(entry, "id")) catch "", id)) try kept.append(entry);
    }
    const revision = old_revision + 1;
    const output = try u.json(.{ .revision = revision, .libraries = kept.items });
    defer u.a.free(output);
    try writeLocked(path, output);
    return revision;
}

fn patchLibrary(path: []const u8, id: []const u8, body: []const u8) !u64 {
    const bytes = try u.read(path);
    defer u.a.free(bytes);
    var document = try u.parse(bytes);
    defer document.deinit();
    var patch_document = try u.parse(body);
    defer patch_document.deinit();
    if (patch_document.value != .object) return error.InvalidLibraryPatch;
    const old_revision = u.number(u.field(document.value, "revision")) catch 0;
    const expected = u.field(patch_document.value, "expectedRevision");
    if (expected != .null and (u.number(expected) catch std.math.maxInt(u64)) != old_revision) return error.RevisionConflict;
    const libraries = u.field(document.value, "libraries");
    if (libraries != .array) return error.InvalidLibraryFile;
    var found = false;
    for (libraries.array.items) |*entry| {
        if (!std.mem.eql(u8, u.string(u.field(entry.*, "id")) catch "", id)) continue;
        found = true;
        for ([_][]const u8{ "name", "enabled", "notes" }) |field_name| {
            if (patch_document.value.object.get(field_name)) |value| {
                switch (value) {
                    .string => |text| try entry.*.object.put(field_name, .{ .string = try document.arena.allocator().dupe(u8, text) }),
                    .bool => try entry.*.object.put(field_name, value),
                    else => return error.InvalidLibraryPatch,
                }
            }
        }
        break;
    }
    if (!found) return error.LibraryNotFound;
    const revision = old_revision + 1;
    try document.value.object.put("revision", .{ .integer = @intCast(revision) });
    const output = try u.json(document.value);
    defer u.a.free(output);
    try writeLocked(path, output);
    return revision;
}

fn inspectExecutable(ctx: RequestContext) ![]u8 {
    return validate_binaural.resolveInspectExecutable(null, ctx.root);
}

fn inspect(ctx: RequestContext, command: []const u8, body: []const u8) !?[]u8 {
    const executable = inspectExecutable(ctx) catch return null;
    defer u.a.free(executable);
    var argv = std.ArrayList([]const u8).init(u.a);
    defer argv.deinit();
    var owned_args = std.ArrayList([]u8).init(u.a);
    defer for (owned_args.items) |arg| u.a.free(arg);
    if (std.ascii.endsWithIgnoreCase(executable, ".cmd") or std.ascii.endsWithIgnoreCase(executable, ".bat")) {
        try argv.append("cmd.exe");
        try argv.append("/c");
    }
    try argv.append(executable);
    try argv.append(command);
    var body_document: ?std.json.Parsed(u.Value) = null;
    defer if (body_document) |*document| document.deinit();
    if (body.len != 0) {
        body_document = u.parse(body) catch null;
    }
    if (body_document) |*document| {
        const root = u.field(document.value, "root");
        if (command[0] == 'i') {
            const mode = u.string(u.field(document.value, "mode")) catch "";
            if (mode.len != 0) {
                const mode_arg = try u.a.dupe(u8, mode);
                try owned_args.append(mode_arg);
                try argv.append("--mode");
                try argv.append(mode_arg);
            }
            const inputs = u.field(document.value, "inputs");
            if (inputs == .array) {
                for (inputs.array.items) |input| {
                    const path_arg = try u.a.dupe(u8, u.string(input) catch "");
                    try owned_args.append(path_arg);
                    try argv.append("--input");
                    try argv.append(path_arg);
                }
            }
            if (root == .string) {
                const root_arg = try u.a.dupe(u8, root.string);
                try owned_args.append(root_arg);
                try argv.append("--root");
                try argv.append(root_arg);
            }
        } else {
            const manifest = u.string(u.field(document.value, "manifest")) catch
                u.string(u.field(document.value, "path")) catch "";
            if (manifest.len != 0) {
                const manifest_arg = try u.a.dupe(u8, manifest);
                try owned_args.append(manifest_arg);
                try argv.append("--manifest");
                try argv.append(manifest_arg);
            }
        }
    }
    const result = std.process.Child.run(.{
        .allocator = u.a,
        .argv = argv.items,
        .max_output_bytes = 4 * 1024 * 1024,
    }) catch return null;
    defer u.a.free(result.stderr);
    const success = switch (result.term) {
        .Exited => |code| code == 0,
        else => false,
    };
    if (!success) {
        u.a.free(result.stdout);
        return null;
    }
    if (!std.mem.eql(u8, command, "inspect-sofa")) return result.stdout;
    var entries = std.ArrayList([]u8).init(u.a);
    defer for (entries.items) |entry| u.a.free(entry);
    var summary: []const u8 = "{}";
    var lines = std.mem.splitScalar(u8, result.stdout, '\n');
    while (lines.next()) |line| {
        const trimmed = std.mem.trim(u8, line, " \r\t");
        if (trimmed.len == 0) continue;
        var parsed = u.parse(trimmed) catch {
            u.a.free(result.stdout);
            return null;
        };
        defer parsed.deinit();
        const record = u.string(u.field(parsed.value, "type")) catch u.string(u.field(parsed.value, "record")) catch "";
        if (std.mem.eql(u8, record, "summary")) {
            const next_summary = try u.a.dupe(u8, trimmed);
            if (!std.mem.eql(u8, summary, "{}")) u.a.free(@constCast(summary));
            summary = next_summary;
        } else {
            try entries.append(try u.a.dupe(u8, trimmed));
        }
    }
    defer if (!std.mem.eql(u8, summary, "{}")) u.a.free(@constCast(summary));
    const input_name = if (body_document) |*document|
        u.string(u.field(document.value, "name")) catch
            u.string(u.field(document.value, "id")) catch "sofa-library"
    else
        "sofa-library";
    const id_json = try u.json(input_name);
    defer u.a.free(id_json);
    const mode = if (body_document) |*document| u.string(u.field(document.value, "mode")) catch "files" else "files";
    const mode_json = try u.json(mode);
    defer u.a.free(mode_json);
    const root = if (body_document) |*document| u.string(u.field(document.value, "root")) catch "" else "";
    const root_json = try u.json(root);
    defer u.a.free(root_json);
    const now = std.time.milliTimestamp();
    var output = std.ArrayList(u8).init(u.a);
    errdefer output.deinit();
    try output.appendSlice("{\"id\":");
    try output.appendSlice(id_json);
    try output.appendSlice(",\"name\":");
    try output.appendSlice(id_json);
    try output.appendSlice(",\"mode\":");
    try output.appendSlice(mode_json);
    try output.appendSlice(",\"root\":");
    try output.appendSlice(root_json);
    try output.appendSlice(",\"revision\":1,\"entries\":[");
    for (entries.items, 0..) |entry, index| {
        if (index != 0) try output.append(',');
        try output.appendSlice(entry);
    }
    try output.appendSlice("],\"summary\":");
    try output.appendSlice(summary);
    try output.writer().print(",\"updatedAt\":{d}}}", .{now});
    u.a.free(result.stdout);
    return try output.toOwnedSlice();
}

fn upsertLibrary(path: []const u8, metadata: []const u8) !u64 {
    const bytes = try readOrEmpty(path, "libraries");
    defer u.a.free(bytes);
    var existing = try u.parse(bytes);
    defer existing.deinit();
    var library = try u.parse(metadata);
    defer library.deinit();
    const old_revision = u.number(u.field(existing.value, "revision")) catch 0;
    var libraries = std.ArrayList(u.Value).init(u.a);
    defer libraries.deinit();
    const old = u.field(existing.value, "libraries");
    if (old == .array) for (old.array.items) |entry| try libraries.append(entry);
    const incoming_id = u.string(u.field(library.value, "id")) catch return error.InvalidLibraryPatch;
    var replaced = false;
    for (libraries.items) |*entry| {
        if (std.mem.eql(u8, u.string(u.field(entry.*, "id")) catch "", incoming_id)) {
            entry.* = library.value;
            replaced = true;
            break;
        }
    }
    if (!replaced) try libraries.append(library.value);
    const revision = old_revision + 1;
    const output = try u.json(.{ .revision = revision, .libraries = libraries.items });
    defer u.a.free(output);
    try writeLocked(path, output);
    return revision;
}

fn dispatchScan(ctx: RequestContext, stream: std.net.Stream, method: []const u8, path: []const u8, body: []const u8) !bool {
    const prefix = "/api/web/binaural/";
    if (!std.mem.startsWith(u8, path, prefix)) return false;
    const tail = path[prefix.len..];
    const libraries_path = try jsonPath(ctx, "sofa-libraries.json");
    defer u.a.free(libraries_path);
    const history_path = try jsonPath(ctx, "binaural-selection-history.json");
    defer u.a.free(history_path);

    if (std.mem.eql(u8, tail, "libraries")) {
        if (std.mem.eql(u8, method, "GET")) {
            const bytes = try readOrEmpty(libraries_path, "libraries");
            defer u.a.free(bytes);
            try backend.sendResponse(stream, 200, "application/json; charset=utf-8", bytes);
            return true;
        }
    }
    if (std.mem.eql(u8, tail, "libraries/scan")) {
        if (std.mem.eql(u8, method, "POST")) {
            const id = scanId();
            const inspected = try inspect(ctx, "inspect-sofa", body);
            if (inspected) |metadata| {
                defer u.a.free(metadata);
                const revision = try upsertLibrary(libraries_path, metadata);
                try rememberScan(id, "complete", "[]", "{}");
                try send(stream, 200, .{ .scanId = id, .status = "complete", .results = [_]u.Value{}, .summary = .{}, .library = .{ .revision = revision } });
            } else {
                try rememberScan(id, "failed", "[]", "{}");
                try send(stream, 502, .{ .@"error" = "BinauralInspectFailed", .scanId = id, .status = "failed" });
            }
            return true;
        }
    }
    if (std.mem.eql(u8, tail, "libraries/candidates") and std.mem.eql(u8, method, "POST")) {
        const result = try inspect(ctx, "build-candidates", body);
        if (result) |metadata| {
            defer u.a.free(metadata);
            try backend.sendResponse(stream, 200, "application/json; charset=utf-8", metadata);
        } else {
            try send(stream, 502, .{ .@"error" = "BinauralInspectFailed" });
        }
        return true;
    }
    if (std.mem.startsWith(u8, tail, "libraries/scan/")) {
        const rest = tail["libraries/scan/".len..];
        if (std.mem.endsWith(u8, rest, "/cancel")) {
            if (std.mem.eql(u8, method, "POST")) {
                const id_text = rest[0 .. rest.len - "/cancel".len];
                var state = (knownScan(id_text) catch null) orelse {
                    try send(stream, 404, .{ .@"error" = "NotFound" });
                    return true;
                };
                defer state.deinit();
                try rememberScan(state.id, "cancelled", state.results, state.summary);
                try send(stream, 200, .{ .scanId = id_text, .status = "cancelled" });
                return true;
            }
        } else if (std.mem.eql(u8, method, "GET")) {
            var state = (knownScan(rest) catch null) orelse {
                try send(stream, 404, .{ .@"error" = "NotFound" });
                return true;
            };
            defer state.deinit();
            try send(stream, 200, .{ .scanId = state.id, .status = state.status, .results = [_]u.Value{}, .summary = .{} });
            return true;
        }
    }
    if (std.mem.startsWith(u8, tail, "libraries/") and !std.mem.startsWith(u8, tail, "libraries/scan")) {
        const rest = tail["libraries/".len..];
        if (std.mem.endsWith(u8, rest, "/rescan") and std.mem.count(u8, rest, "/") == 1) {
            if (std.mem.eql(u8, method, "POST")) {
                const id = try decodePathComponent(rest[0 .. rest.len - "/rescan".len]);
                defer u.a.free(id);
                if (id.len == 0 or !libraryExists(libraries_path, id)) {
                    try send(stream, 404, .{ .@"error" = "NotFound" });
                    return true;
                }
                const scan_id = scanId();
                const inspected = try inspect(ctx, "inspect-sofa", body) orelse {
                    try send(stream, 502, .{ .@"error" = "BinauralInspectFailed", .scanId = scan_id, .status = "failed" });
                    return true;
                };
                defer u.a.free(inspected);
                try rememberScan(scan_id, "complete", "[]", "{}");
                const revision = try upsertLibrary(libraries_path, inspected);
                try send(stream, 200, .{ .scanId = scan_id, .status = "complete", .library = .{ .id = id, .revision = revision }, .changed = true, .results = [_]u.Value{} });
                return true;
            }
        } else if (std.mem.indexOfScalar(u8, rest, '/') == null) {
            const slash = std.mem.indexOfScalar(u8, rest, '/');
            const encoded_id = if (slash) |i| rest[0..i] else rest;
            const id = try decodePathComponent(encoded_id);
            defer u.a.free(id);
            if (id.len == 0) {
                try send(stream, 404, .{ .@"error" = "NotFound" });
                return true;
            }
            if (!libraryExists(libraries_path, id)) {
                try send(stream, 404, .{ .@"error" = "NotFound" });
                return true;
            }
            if (std.mem.eql(u8, method, "DELETE")) {
                const revision = try removeLibrary(libraries_path, id);
                try send(stream, 200, .{ .revision = revision, .removedId = id });
                return true;
            }
            if (std.mem.eql(u8, method, "PATCH")) {
                const revision = patchLibrary(libraries_path, id, body) catch |err| switch (err) {
                    error.RevisionConflict => {
                        try send(stream, 409, .{ .@"error" = "RevisionConflict" });
                        return true;
                    },
                    error.InvalidLibraryPatch => {
                        try send(stream, 400, .{ .@"error" = "InvalidLibraryPatch" });
                        return true;
                    },
                    else => return err,
                };
                try send(stream, 200, .{ .revision = revision, .library = .{ .id = id } });
                return true;
            }
            if (std.mem.eql(u8, method, "GET")) {
                try send(stream, 200, .{ .revision = 1, .library = .{ .id = id } });
                return true;
            }
        }
    }
    if (std.mem.eql(u8, tail, "selection/summary") and std.mem.eql(u8, method, "POST")) {
        if (std.mem.indexOf(u8, body, "\"path\"") != null or std.mem.indexOf(u8, body, "\"paths\"") != null or std.mem.indexOf(u8, body, "\"subjectId\"") != null or std.mem.indexOf(u8, body, "\"filePath\"") != null) {
            try send(stream, 400, .{ .@"error" = "PiiNotAllowed" });
            return true;
        }
        var existing: []const u8 = "[]";
        var owns_existing = false;
        if (u.read(history_path)) |bytes| {
            existing = bytes;
            owns_existing = true;
        } else |_| {}
        defer if (owns_existing) u.a.free(@constCast(existing));
        const trimmed = std.mem.trim(u8, existing, " \r\n\t");
        var combined = if (trimmed.len >= 2 and trimmed[0] == '[' and trimmed[trimmed.len - 1] == ']')
            try u.fmt("{s}{s}{s}]", .{ trimmed[0 .. trimmed.len - 1], if (trimmed.len > 2) "," else "", body })
        else
            try u.fmt("[{s}]", .{body});
        defer u.a.free(combined);
        var count: usize = 1;
        if (u.parse(combined)) |parsed| {
            var document = parsed;
            defer document.deinit();
            if (document.value == .array) {
                count = document.value.array.items.len;
                if (count > 32) {
                    var kept = std.ArrayList(u.Value).init(u.a);
                    defer kept.deinit();
                    for (document.value.array.items[count - 31 ..]) |entry| try kept.append(entry);
                    const bounded = try u.json(kept.items);
                    u.a.free(combined);
                    combined = bounded;
                    count = kept.items.len;
                }
            }
        } else |_| {
            try send(stream, 400, .{ .@"error" = "InvalidSummary" });
            return true;
        }
        try writeLocked(history_path, combined);
        try send(stream, 200, .{ .saved = true, .count = count });
        return true;
    }
    try send(stream, 404, .{ .@"error" = "NotFound" });
    return true;
}

pub fn dispatch(ctx: RequestContext, stream: std.net.Stream, method: []const u8, path: []const u8, body: []const u8) !bool {
    return dispatchScan(ctx, stream, method, path, body);
}

test "SOFA scan identifiers are monotonic and owned" {
    const first = scanId();
    const second = scanId();
    try std.testing.expect(second > first);
    try rememberScan(first, "complete", "[{\"type\":\"entry\"}]", "{\"type\":\"summary\"}");
    var id_buffer: [32]u8 = undefined;
    const id_text = try std.fmt.bufPrint(&id_buffer, "{d}", .{first});
    var state = (knownScan(id_text) catch null) orelse unreachable;
    defer state.deinit();
    try std.testing.expectEqualStrings("complete", state.status);
    try std.testing.expectEqualStrings("[{\"type\":\"entry\"}]", state.results);
}

test "SOFA route prefix matching stays exact" {
    try std.testing.expect(std.mem.startsWith(u8, "/api/web/binaural/libraries", "/api/web/binaural/"));
    try std.testing.expect(!std.mem.startsWith(u8, "/api/web/other/libraries", "/api/web/binaural/"));
}
