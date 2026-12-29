// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
const std = @import("std");

fn hasNonEmptyStringField(obj: std.json.ObjectMap, key: []const u8) bool {
    const val = obj.get(key) orelse return false;
    return switch (val) {
        .string => |s| std.mem.indexOfScalar(u8, s, 0) == null and std.mem.trim(u8, s, " \t\r\n").len > 0,
        else => false,
    };
}

fn validateValueNoDuplicates(arena: std.mem.Allocator, scan: *std.json.Scanner, depth: usize) !void {
    if (depth > 32) return error.TooDeep;
    switch (try scan.nextAllocMax(arena, .alloc_if_needed, scan.input.len)) {
        .object_begin => {
            var seen = std.StringHashMap(void).init(arena);
            while (true) {
                const tok = try scan.nextAllocMax(arena, .alloc_if_needed, scan.input.len);
                const key = switch (tok) {
                    .object_end => break,
                    inline .string, .allocated_string => |s| s,
                    else => return error.UnexpectedToken,
                };
                const entry = try seen.getOrPut(key);
                if (entry.found_existing) return error.DuplicateField;
                try validateValueNoDuplicates(arena, scan, depth + 1);
            }
        },
        .array_begin => {
            while (true) {
                switch (try scan.peekNextTokenType()) {
                    .array_end => {
                        _ = try scan.next();
                        break;
                    },
                    else => try validateValueNoDuplicates(arena, scan, depth + 1),
                }
            }
        },
        .string, .allocated_string, .number, .allocated_number, .true, .false, .null => {},
        else => return error.UnexpectedToken,
    }
}

pub fn isOutputConfiguredJson(allocator: std.mem.Allocator, bytes: []const u8) bool {
    const json_bytes = if (std.mem.startsWith(u8, bytes, "\xef\xbb\xbf")) bytes[3..] else bytes;
    var temp = std.heap.ArenaAllocator.init(allocator);
    defer temp.deinit();
    var scan = std.json.Scanner.initCompleteInput(temp.allocator(), json_bytes);
    defer scan.deinit();
    validateValueNoDuplicates(temp.allocator(), &scan, 0) catch return false;
    const tail = scan.next() catch return false;
    if (tail != .end_of_document) return false;
    var parsed = std.json.parseFromSlice(std.json.Value, allocator, json_bytes, .{}) catch return false;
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
            .string => |s| std.mem.startsWith(u8, s, "asio:") and
                s.len <= 4095 and
                std.mem.indexOfScalar(u8, s, 0) == null and
                std.mem.trim(u8, s[5..], " \t\r\n").len > 0,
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

test "output readiness matches shared fixture matrix and parseConfined boundaries" {
    const dp = @import("desktop_playback.zig");
    const FixtureCase = struct {
        name: []const u8,
        ready: bool,
        raw: []const u8,
        runtimeValid: ?bool = null,
    };
    var parsed = try std.json.parseFromSlice([]const FixtureCase, std.testing.allocator, @embedFile("output_readiness_fixtures.json"), .{});
    defer parsed.deinit();
    try std.testing.expect(parsed.value.len >= 40);
    var runtime_checked: usize = 0;
    for (parsed.value) |entry| {
        const actual = isOutputConfiguredJson(std.testing.allocator, entry.raw);
        if (actual != entry.ready) {
            std.debug.print("output readiness mismatch for {s}: expected={} actual={}\n", .{ entry.name, entry.ready, actual });
        }
        try std.testing.expectEqual(entry.ready, actual);
        if (entry.runtimeValid) |expected_runtime| {
            runtime_checked += 1;
            const confined = dp.parseConfined(std.testing.allocator, entry.raw, "C:\\Program Files\\Merula");
            if (expected_runtime) {
                var ok = try confined;
                defer ok.deinit();
            } else {
                try std.testing.expectError(error.InvalidDesktopPlayback, confined);
            }
        }
    }
    try std.testing.expect(runtime_checked >= 8);
}

test "output readiness aligns duplicate key, UTF-8 BOM, and surrogate handling" {
    const alloc = std.testing.allocator;
    try std.testing.expect(!isOutputConfiguredJson(alloc, "{\"driver\":\"asio:test\",\"driver\":\"\"}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "{\"driver\":\"\",\"driver\":\"asio:test\"}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "{\"driver\":\"asio:test\",\"\\u0064river\":\"asio:other\"}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "{\"outputBackend\":\"asio\",\"outputBackend\":\"wasapi\",\"driver\":\"asio:test\"}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "{\"outputBackend\":\"wasapi\",\"wasapi\":{\"endpointId\":\"a\",\"endpointId\":\"\"}}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "{\"outputBackend\":\"aoip\",\"aoip\":{\"interfaceIp\":\"192.168.1.10\",\"mac\":\"aa\",\"mac\":\"bb\"}}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "{\"driver\":\"asio:test\",\"extra\":1,\"extra\":2}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "{\"driver\":\"asio:example\",\"a\\u0000b\":1,\"a\\u0000b\":2}"));
    try std.testing.expect(isOutputConfiguredJson(alloc, "{\"driver\":\"asio:example\",\"a\\u0000b\":1,\"a\\u0000c\":2}"));
    try std.testing.expect(isOutputConfiguredJson(alloc, "{\"driver\":\"asio:example\",\"wasapi\":{\"endpointId\":\"\\u0000\"}}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "{\"driver\":\"asio:test\",\"bad\":\"\\uD800\"}"));
    try std.testing.expect(isOutputConfiguredJson(alloc, "\xef\xbb\xbf{\"outputBackend\":\"asio\",\"driver\":\"asio:test\"}"));
    try std.testing.expect(isOutputConfiguredJson(alloc, "\xef\xbb\xbf{\"outputBackend\":\"wasapi\",\"wasapi\":{\"endpointId\":\"{1}\"}}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "\xef\xbb\xbf{\"outputBackend\":\"asio\",\"driver\":\"\"}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "\xef\xbb\xbf\xef\xbb\xbf{\"outputBackend\":\"asio\",\"driver\":\"asio:test\"}"));
    try std.testing.expect(!isOutputConfiguredJson(alloc, "\xef\xbb\xbf{\"driver\":\"asio:test\",\"driver\":\"\"}"));
}
