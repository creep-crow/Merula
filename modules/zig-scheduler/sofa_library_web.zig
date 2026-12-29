//! Read-only SOFA inventory and guarded library editing routes.
//!
//! The web host owns authentication and loopback checks.  This module only
//! handles the `/api/web/binaural/*` namespace and uses the same lock/atomic
//! writer as the playback configuration editor.
const std = @import("std");
const u = @import("common.zig");
const config_file = @import("config_file.zig");
const backend = @import("backend.zig");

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
};
var scan_counter = std.atomic.Value(u64).init(0);
var scan_states: [16]?ScanState = [_]?ScanState{null} ** 16;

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
    if (scan_states[slot]) |old| if (old.owned) {
        u.a.free(old.status);
        u.a.free(old.results);
        u.a.free(old.summary);
    };
    scan_states[slot] = .{ .id = id, .status = owned_status, .results = owned_results, .summary = owned_summary };
}

fn knownScan(id_text: []const u8) ?ScanState {
    const id = std.fmt.parseInt(u64, id_text, 10) catch return null;
    for (scan_states) |entry| if (entry) |state| if (state.id == id) return state;
    return null;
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
                    .string => |text| try entry.*.object.put(field_name, .{ .string = try u.a.dupe(u8, text) }),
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
    if (std.process.getEnvVarOwned(u.a, "MERULA_BINAURAL_INSPECT")) |override| {
        return override;
    } else |_| {
        return u.join(&.{ ctx.root, "merula-binaural-inspect.exe" });
    }
}

fn inspect(ctx: RequestContext, command: []const u8, body: []const u8) !?[]u8 {
    const executable = inspectExecutable(ctx) catch return null;
    defer u.a.free(executable);
    var path: []const u8 = "";
    var owned_path: ?[]u8 = null;
    defer if (owned_path) |value| u.a.free(value);
    if (body.len != 0) {
        var parsed = u.parse(body) catch null;
        if (parsed) |*document| {
            defer document.deinit();
            var source = u.string(u.field(document.value, "path")) catch "";
            if (source.len == 0 and u.field(document.value, "inputs") == .array and u.field(document.value, "inputs").array.items.len > 0)
                source = u.string(u.field(document.value, "inputs").array.items[0]) catch "";
            owned_path = try u.a.dupe(u8, source);
            path = owned_path.?;
        }
    }
    var argv = [_][]const u8{ executable, command, path };
    const result = std.process.Child.run(.{
        .allocator = u.a,
        .argv = argv[0..if (path.len == 0) @as(usize, 2) else @as(usize, 3)],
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
    return result.stdout;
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
                try writeLocked(libraries_path, metadata);
                try rememberScan(id, "complete", "[]", "{}");
                try send(stream, 200, .{ .scanId = id, .status = "complete", .results = [_]u.Value{}, .summary = .{}, .library = .{} });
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
                const state = knownScan(id_text) orelse return send(stream, 404, .{ .@"error" = "NotFound" });
                try rememberScan(state.id, "cancelled", state.results, state.summary);
                try send(stream, 200, .{ .scanId = id_text, .status = "cancelled" });
                return true;
            }
        } else if (std.mem.eql(u8, method, "GET")) {
            const state = knownScan(rest) orelse return send(stream, 404, .{ .@"error" = "NotFound" });
            try send(stream, 200, .{ .scanId = state.id, .status = state.status, .results = [_]u.Value{}, .summary = .{} });
            return true;
        }
    }
    if (std.mem.startsWith(u8, tail, "libraries/") and !std.mem.startsWith(u8, tail, "libraries/scan")) {
        const rest = tail["libraries/".len..];
        if (std.mem.endsWith(u8, rest, "/rescan") and std.mem.count(u8, rest, "/") == 1) {
            if (std.mem.eql(u8, method, "POST")) {
                const id = rest[0 .. rest.len - "/rescan".len];
                if (id.len == 0 or !libraryExists(libraries_path, id)) return send(stream, 404, .{ .@"error" = "NotFound" });
                const scan_id = scanId();
                const inspected = try inspect(ctx, "inspect-sofa", body) orelse return send(stream, 502, .{ .@"error" = "BinauralInspectFailed", .scanId = scan_id, .status = "failed" });
                defer u.a.free(inspected);
                try rememberScan(scan_id, "complete", "[]", "{}");
                try writeLocked(libraries_path, inspected);
                try send(stream, 200, .{ .scanId = scan_id, .status = "complete", .library = .{ .id = id }, .changed = true, .results = [_]u.Value{} });
                return true;
            }
        } else if (std.mem.indexOfScalar(u8, rest, '/') == null) {
            const slash = std.mem.indexOfScalar(u8, rest, '/');
            const id = if (slash) |i| rest[0..i] else rest;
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
                    error.RevisionConflict => return send(stream, 409, .{ .@"error" = "RevisionConflict" }),
                    error.InvalidLibraryPatch => return send(stream, 400, .{ .@"error" = "InvalidLibraryPatch" }),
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
        if (std.mem.indexOf(u8, body, "\"path\"") != null or std.mem.indexOf(u8, body, "\"paths\"") != null or std.mem.indexOf(u8, body, "\"subjectId\"") != null or std.mem.indexOf(u8, body, "\"filePath\"") != null) return send(stream, 400, .{ .@"error" = "PiiNotAllowed" });
        var existing: []const u8 = "[]";
        var owns_existing = false;
        if (u.read(history_path)) |bytes| {
            existing = bytes;
            owns_existing = true;
        } else |_| {}
        defer if (owns_existing) u.a.free(@constCast(existing));
        const trimmed = std.mem.trim(u8, existing, " \r\n\t");
        var combined = if (trimmed.len >= 2 and trimmed[0] == '[' and trimmed[trimmed.len - 1] == ']')
            try u.fmt("{s}{s}{s}", .{ trimmed[0 .. trimmed.len - 1], if (trimmed.len > 2) "," else "", body })
        else
            try u.fmt("[{s}]", .{body});
        defer u.a.free(combined);
        var count: usize = 1;
        if (u.parse(combined)) |document| {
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
        } else |_| return send(stream, 400, .{ .@"error" = "InvalidSummary" });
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
