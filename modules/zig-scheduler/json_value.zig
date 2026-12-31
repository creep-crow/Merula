//! Platform-independent std.json.Value accessors shared across the Zig scheduler.
const std = @import("std");

pub const Value = std.json.Value;

pub fn field(v: Value, key: []const u8) Value {
    return if (v == .object) v.object.get(key) orelse .null else .null;
}

pub fn string(v: Value) ![]const u8 {
    return if (v == .string) v.string else error.ExpectedString;
}

pub fn number(v: Value) !u64 {
    return if (v == .integer and v.integer >= 0) @intCast(v.integer) else error.ExpectedInteger;
}

pub fn float(v: Value) !f64 {
    return switch (v) {
        .float => v.float,
        .integer => @floatFromInt(v.integer),
        .number_string => |s| std.fmt.parseFloat(f64, s) catch error.ExpectedNumber,
        else => error.ExpectedNumber,
    };
}

pub fn yes(v: Value) bool {
    return v == .bool and v.bool;
}

test "json_value.float accepts float, integer, and valid number_string values" {
    try std.testing.expectEqual(@as(f64, -12.5), try float(.{ .float = -12.5 }));
    try std.testing.expectEqual(@as(f64, 48.0), try float(.{ .integer = 48 }));
    try std.testing.expectEqual(@as(f64, -48.0), try float(.{ .integer = -48 }));
    try std.testing.expectEqual(@as(f64, 1000.25), try float(.{ .number_string = "1000.25" }));
    try std.testing.expectEqual(@as(f64, -20.5), try float(.{ .number_string = "-20.5" }));
    try std.testing.expectEqual(@as(f64, 1.5e3), try float(.{ .number_string = "1.5e3" }));
}

test "json_value.float rejects invalid number_string and non-numeric values" {
    try std.testing.expectError(error.ExpectedNumber, float(.{ .number_string = "" }));
    try std.testing.expectError(error.ExpectedNumber, float(.{ .number_string = "not-a-number" }));
    try std.testing.expectError(error.ExpectedNumber, float(.{ .string = "12.5" }));
    try std.testing.expectError(error.ExpectedNumber, float(.{ .bool = true }));
    try std.testing.expectError(error.ExpectedNumber, float(.null));
}

test "json_value accessors handle field, string, number, and yes" {
    var parsed = try std.json.parseFromSlice(
        Value,
        std.testing.allocator,
        "{\"name\":\"pink\",\"count\":3,\"neg\":-1,\"ok\":true,\"off\":false,\"gain\":-18.5}",
        .{},
    );
    defer parsed.deinit();

    try std.testing.expectEqualStrings("pink", try string(field(parsed.value, "name")));
    try std.testing.expectError(error.ExpectedString, string(field(parsed.value, "missing")));
    try std.testing.expectEqual(@as(u64, 3), try number(field(parsed.value, "count")));
    try std.testing.expectError(error.ExpectedInteger, number(field(parsed.value, "neg")));
    try std.testing.expectEqual(@as(f64, -18.5), try float(field(parsed.value, "gain")));
    try std.testing.expect(yes(field(parsed.value, "ok")));
    try std.testing.expect(!yes(field(parsed.value, "off")));
    try std.testing.expect(!yes(field(parsed.value, "missing")));
    try std.testing.expectEqual(Value.null, field(.null, "name"));

    try std.testing.expectError(error.ExpectedInteger, number(.{ .float = 3.0 }));
}
