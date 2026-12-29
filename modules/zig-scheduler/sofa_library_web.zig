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
        error.FileNotFound => return u.fmt("{{\"{s}\":[]}}", .{field_name}),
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
    return @intCast(std.time.milliTimestamp());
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
    if (body.len != 0) {
        var parsed = u.parse(body) catch null;
        if (parsed) |*document| {
            defer document.deinit();
            path = u.string(u.field(document.value, "path")) catch "";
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
        if (std.mem.eql(u8, method, "POST")) {
            const id = scanId();
            if (try inspect(ctx, "inspect-sofa", body)) |metadata| {
                defer u.a.free(metadata);
                // Keep the CLI's JSONL result available to the next scan poll.
                try writeLocked(libraries_path, metadata);
            }
            try writeJsonLocked(history_path, .{ .lastScan = id });
            try send(stream, 202, .{ .scanId = id, .state = "queued" });
            return true;
        }
    }
    if (std.mem.eql(u8, tail, "libraries/scan")) {
        if (std.mem.eql(u8, method, "POST")) {
            const id = scanId();
            try writeJsonLocked(history_path, .{ .lastScan = id, .state = "queued" });
            try send(stream, 202, .{ .scanId = id, .state = "queued" });
            return true;
        }
    }
    if (std.mem.eql(u8, tail, "libraries/candidates") and std.mem.eql(u8, method, "POST")) {
        const result = try inspect(ctx, "build-candidates", body);
        if (result) |metadata| {
            defer u.a.free(metadata);
            try backend.sendResponse(stream, 200, "application/json; charset=utf-8", metadata);
        } else {
            try send(stream, 200, .{ .candidates = [_]u.Value{} });
        }
        return true;
    }
    if (std.mem.startsWith(u8, tail, "libraries/scan/")) {
        const rest = tail["libraries/scan/".len..];
        if (std.mem.endsWith(u8, rest, "/cancel")) {
            if (std.mem.eql(u8, method, "POST")) {
                try send(stream, 200, .{ .state = "cancelled" });
                return true;
            }
        } else if (std.mem.eql(u8, method, "GET")) {
            try send(stream, 200, .{ .scanId = rest, .state = "complete", .items = [_]u.Value{} });
            return true;
        }
    }
    if (std.mem.startsWith(u8, tail, "libraries/") and !std.mem.startsWith(u8, tail, "libraries/scan")) {
        const rest = tail["libraries/".len..];
        if (std.mem.endsWith(u8, rest, "/rescan")) {
            if (std.mem.eql(u8, method, "POST")) {
                try send(stream, 202, .{ .state = "queued" });
                return true;
            }
        } else if (std.mem.endsWith(u8, rest, "/candidates")) {
            if (std.mem.eql(u8, method, "POST")) {
                try send(stream, 200, .{ .candidates = [_]u.Value{} });
                return true;
            }
        } else {
            const slash = std.mem.indexOfScalar(u8, rest, '/');
            const id = if (slash) |i| rest[0..i] else rest;
            if (id.len == 0) {
                try send(stream, 404, .{ .@"error" = "NotFound" });
                return true;
            }
            if (std.mem.eql(u8, method, "DELETE")) {
                try writeJsonLocked(history_path, .{ .action = "remove", .id = id });
                try send(stream, 200, .{ .id = id, .removed = true });
                return true;
            }
            if (std.mem.eql(u8, method, "PATCH")) {
                _ = body;
                try writeJsonLocked(history_path, .{ .action = "update", .id = id });
                try send(stream, 200, .{ .id = id, .updated = true });
                return true;
            }
            if (std.mem.eql(u8, method, "GET")) {
                try send(stream, 200, .{ .id = id });
                return true;
            }
        }
    }
    if (std.mem.eql(u8, tail, "selection/summary") and std.mem.eql(u8, method, "POST")) {
        try writeLocked(history_path, body);
        try send(stream, 200, .{ .saved = true });
        return true;
    }
    try send(stream, 404, .{ .@"error" = "NotFound" });
    return true;
}

pub fn dispatch(ctx: RequestContext, stream: std.net.Stream, method: []const u8, path: []const u8, body: []const u8) !bool {
    return dispatchScan(ctx, stream, method, path, body);
}
