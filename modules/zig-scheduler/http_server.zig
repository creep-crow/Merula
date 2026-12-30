// Modified by the Merula project, 2026-12-29. See MODIFICATIONS.md.
//! Shared loopback HTTP/1.1 server transport primitives (response writers,
//! busy-503 fallback, Windows half-close draining, and accept throttling).
const std = @import("std");
const u = @import("common.zig");
const SocketIO = @import("socket_io.zig").SocketIO;
const c = u.c;

pub const default_worker_threads: u32 = 8;
pub const default_max_active_connections: usize = 32;

const header_format =
    "HTTP/1.1 {d} {s}\r\nContent-Type: {s}\r\nContent-Length: {d}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n";

pub fn formatHeadersBuf(
    buffer: []u8,
    code: u16,
    reason: []const u8,
    content_type: []const u8,
    content_length: usize,
) std.fmt.BufPrintError![]const u8 {
    return std.fmt.bufPrint(buffer, header_format, .{ code, reason, content_type, content_length });
}

pub fn writeResponseHead(
    writer: anytype,
    code: u16,
    reason: []const u8,
    content_type: []const u8,
    content_length: usize,
) !void {
    var stack_buf: [512]u8 = undefined;
    if (formatHeadersBuf(&stack_buf, code, reason, content_type, content_length)) |headers| {
        try writer.writeAll(headers);
        return;
    } else |_| {}
    const headers = try u.fmt(header_format, .{ code, reason, content_type, content_length });
    defer u.a.free(headers);
    try writer.writeAll(headers);
}

pub fn sendResponse(stream: std.net.Stream, code: u16, mime: []const u8, body: []const u8) !void {
    var io = try SocketIO.init(stream, 2000);
    try writeResponseHead(io.writer(), code, "Result", mime, body.len);
    try io.writer().writeAll(body);
}

pub fn sendHead(stream: std.net.Stream, code: u16, mime: []const u8, length: usize) !void {
    var io = try SocketIO.init(stream, 2000);
    try writeResponseHead(io.writer(), code, "Result", mime, length);
}

pub fn sendBusy(stream: std.net.Stream, content_type: []const u8) void {
    var io = SocketIO.init(stream, 50) catch return;
    const body = "{\"error\":\"ServerBusy\"}";
    var stack_buf: [512]u8 = undefined;
    if (formatHeadersBuf(&stack_buf, 503, "Service Unavailable", content_type, body.len)) |headers| {
        if (headers.len + body.len <= stack_buf.len) {
            @memcpy(stack_buf[headers.len .. headers.len + body.len], body);
            io.writer().writeAll(stack_buf[0 .. headers.len + body.len]) catch {};
            return;
        }
    } else |_| {}
    writeResponseHead(io.writer(), 503, "Service Unavailable", content_type, body.len) catch return;
    io.writer().writeAll(body) catch {};
}

pub fn halfCloseAndDrain(stream: std.net.Stream, max_bytes: usize, deadline: u64) void {
    _ = c.shutdown(@intFromPtr(stream.handle), c.SD_SEND);
    if (max_bytes == 0) return;
    var drain = SocketIO.init(stream, 0) catch return;
    drain.deadline = deadline;
    var remaining = max_bytes;
    var scratch: [4096]u8 = undefined;
    while (remaining > 0) {
        const count = drain.read(scratch[0..@min(remaining, scratch.len)]) catch return;
        if (count == 0) return;
        remaining -= count;
    }
}

pub fn tryAcquireSlot(active_connections: *std.atomic.Value(usize), max_active_connections: usize) bool {
    if (active_connections.fetchAdd(1, .acq_rel) >= max_active_connections) {
        _ = active_connections.fetchSub(1, .acq_rel);
        return false;
    }
    return true;
}

pub fn dispatchConnection(
    pool: *std.Thread.Pool,
    stream: std.net.Stream,
    active_connections: *std.atomic.Value(usize),
    max_active_connections: usize,
    busy_content_type: []const u8,
    comptime handler: anytype,
    context: anytype,
) void {
    if (!tryAcquireSlot(active_connections, max_active_connections)) {
        sendBusy(stream, busy_content_type);
        stream.close();
        return;
    }
    pool.spawn(handler, .{ context, stream, active_connections }) catch {
        _ = active_connections.fetchSub(1, .acq_rel);
        sendBusy(stream, busy_content_type);
        stream.close();
    };
}

pub fn acceptAndDispatch(
    server: *std.net.Server,
    pool: *std.Thread.Pool,
    active_connections: *std.atomic.Value(usize),
    max_active_connections: usize,
    busy_content_type: []const u8,
    comptime handler: anytype,
    context: anytype,
) !void {
    const connection = server.accept() catch |err| {
        if (err != error.WouldBlock) return err;
        _ = try SocketIO.waitReadable(server.stream, 50);
        return;
    };
    dispatchConnection(pool, connection.stream, active_connections, max_active_connections, busy_content_type, handler, context);
}

test "formatHeadersBuf preserves exact response and busy headers" {
    var buf: [512]u8 = undefined;
    const ok_headers = try formatHeadersBuf(&buf, 200, "Result", "application/json", 17);
    try std.testing.expectEqualStrings(
        "HTTP/1.1 200 Result\r\nContent-Type: application/json\r\nContent-Length: 17\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n",
        ok_headers,
    );

    const backend_busy = try formatHeadersBuf(&buf, 503, "Service Unavailable", "application/json", 22);
    try std.testing.expectEqualStrings(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 22\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n",
        backend_busy,
    );

    const web_busy = try formatHeadersBuf(&buf, 503, "Service Unavailable", "application/json; charset=utf-8", 22);
    try std.testing.expectEqualStrings(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 22\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n",
        web_busy,
    );
}

test "tryAcquireSlot enforces active connection cap and rolls back on saturation" {
    var active = std.atomic.Value(usize).init(0);
    try std.testing.expect(tryAcquireSlot(&active, 2));
    try std.testing.expectEqual(@as(usize, 1), active.load(.acquire));
    try std.testing.expect(tryAcquireSlot(&active, 2));
    try std.testing.expectEqual(@as(usize, 2), active.load(.acquire));
    try std.testing.expect(!tryAcquireSlot(&active, 2));
    try std.testing.expectEqual(@as(usize, 2), active.load(.acquire));
}
