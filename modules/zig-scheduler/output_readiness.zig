// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
const std = @import("std");

fn hasNonEmptyStringField(obj: std.json.ObjectMap, key: []const u8) bool {
    const val = obj.get(key) orelse return false;
    return switch (val) {
        .string => |s| std.mem.trim(u8, s, " \t\r\n").len > 0,
        else => false,
    };
}

pub fn isOutputConfiguredJson(allocator: std.mem.Allocator, bytes: []const u8) bool {
    var parsed = std.json.parseFromSlice(std.json.Value, allocator, bytes, .{}) catch return false;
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

test "output readiness matches shared fixture matrix" {
    const FixtureCase = struct {
        name: []const u8,
        ready: bool,
        raw: []const u8,
    };
    var parsed = try std.json.parseFromSlice([]const FixtureCase, std.testing.allocator, @embedFile("output_readiness_fixtures.json"), .{});
    defer parsed.deinit();
    try std.testing.expect(parsed.value.len >= 40);
    for (parsed.value) |entry| {
        const actual = isOutputConfiguredJson(std.testing.allocator, entry.raw);
        if (actual != entry.ready) {
            std.debug.print("output readiness mismatch for {s}: expected={} actual={} raw={s}\n", .{ entry.name, entry.ready, actual, entry.raw });
        }
        try std.testing.expectEqual(entry.ready, actual);
    }
}
