//! Read-only meters on the existing authenticated telemetry connection.
//! The service runs without access to the scheduler's private session tree.
const std = @import("std");
const u = @import("common.zig");
const binaural = @import("binaural.zig");

pub const Levels = extern struct {
    frames: u64,
    over_frames: u64,
    peak: f32,
    max_peak: f32,
};
pub const Query = *const fn (?*anyopaque, *Levels) callconv(.C) c_int;

/// A dedicated device sink has one writer. Never attribute a process-wide
/// limiter observation to an arbitrary pipeline in a multi-source route.
pub const Meter = struct {
    query: ?Query = null,
    pipeline: ?*anyopaque = null,
    last_frames: u64 = 0,

    pub fn read(self: *Meter, dest: []u8) ?[]const u8 {
        const query = self.query orelse return null;
        var sample: Levels = undefined;
        if (query(self.pipeline, &sample) != 0) return null;
        if (dest.len < 32 or sample.frames <= self.last_frames or
            sample.over_frames > sample.frames or !std.math.isFinite(sample.peak) or
            !std.math.isFinite(sample.max_peak) or sample.peak < 0 or
            sample.max_peak < sample.peak or (sample.max_peak > 1) != (sample.over_frames > 0)) return null;
        // Explicit wire order: Python struct <4sIQQff. No PCM or native pointers.
        @memcpy(dest[0..4], "NSPL");
        std.mem.writeInt(u32, dest[4..8], 1, .little);
        std.mem.writeInt(u64, dest[8..16], sample.frames, .little);
        std.mem.writeInt(u64, dest[16..24], sample.over_frames, .little);
        std.mem.writeInt(u32, dest[24..28], @bitCast(sample.peak), .little);
        std.mem.writeInt(u32, dest[28..32], @bitCast(sample.max_peak), .little);
        self.last_frames = sample.frames;
        return dest[0..32];
    }
};

/// This is intentionally a projection, not the private telemetry-routing
/// document. No paths, endpoint ids, application identities, or error text.
pub const Input = struct {
    spatialBlocks: [8]u64,
    pcmBlocks: u64,
    pcmUpmixLoaded: bool,
    upmixedPcmBlocks: u64,
    upmixedWithSpatialBlocks: u64,
    pcmUpmixFallbackBlocks: u64,
    discardedBlocks: u64,
    queueRejected: u64,

    pub fn project(v: u.Value) ?Input {
        const spatial = u.field(v, "spatialBlocks");
        const loaded = u.field(v, "pcmUpmixLoaded");
        var result: Input = undefined;
        if (loaded != .bool or spatial != .array or spatial.array.items.len != result.spatialBlocks.len) return null;
        result.pcmUpmixLoaded = loaded.bool;
        for (spatial.array.items, &result.spatialBlocks) |count, *slot| slot.* = u.number(count) catch return null;
        inline for (std.meta.fields(Input)) |field| {
            if (field.type == u64) @field(result, field.name) = u.number(u.field(v, field.name)) catch return null;
        }
        return result;
    }
};

pub const Headphones = struct {
    decoder: []const u8,
    nearFieldDvf: bool,
    profile: []const u8,
};
pub const Route = struct {
    version: u32 = 1,
    sequence: u64,
    rendererLayout: []const u8,
    deviceLayout: []const u8,
    adapter: ?[]const u8,
    outputBackend: ?[]const u8,
    rendererInstances: usize,
    unifiedSlotProfile: ?[]const u8,
    unifiedPrimaryPolicy: ?[]const u8,
    binauralSettings: ?Headphones,
    binauralMetrics: ?binaural.Metrics,
    headTracking: ?@import("tracker.zig").Report = null,
    unifiedInput: ?Input,

    // Old NSPR readers require the exact v1 key set. Preserve that wire
    // shape when tracking is off, including the other mandatory nulls.
    pub fn jsonStringify(self: Route, stream: anytype) !void {
        try stream.beginObject();
        inline for (std.meta.fields(Route)) |field| {
            if (!std.mem.eql(u8, field.name, "headTracking") or self.headTracking != null) {
                try stream.objectField(field.name);
                try stream.write(@field(self, field.name));
            }
        }
        try stream.endObject();
    }

    pub fn encode(self: Route, dest: []u8) ?[]const u8 {
        var stream = std.io.fixedBufferStream(dest[0..@min(dest.len, 8192)]);
        stream.writer().writeAll("NSPR") catch return null;
        std.json.stringify(self, .{}, stream.writer()) catch return null;
        return stream.getWritten();
    }
};

test "post DSP telemetry rejects stale or invalid levels without updating the frame watermark" {
    const Stub = struct {
        fn query(ctx: ?*anyopaque, out: *Levels) callconv(.C) c_int {
            const src: *const Levels = @ptrCast(@alignCast(ctx orelse return -1));
            out.* = src.*;
            return 0;
        }
    };
    var sample = Levels{ .frames = 4800, .over_frames = 2, .peak = 0.5, .max_peak = 1.25 };
    var meter = Meter{};
    var buf: [32]u8 = undefined;
    try std.testing.expectEqual(@as(usize, 24), @sizeOf(Levels));
    try std.testing.expect(meter.read(&buf) == null);
    meter.query = Stub.query;
    try std.testing.expect(meter.read(&buf) == null);
    meter.pipeline = &sample;
    try std.testing.expect(meter.read(buf[0..31]) == null);
    try std.testing.expectEqualSlices(u8, "NSPL\x01\x00\x00\x00\xc0\x12\x00\x00\x00\x00\x00\x00" ++
        "\x02\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x3f\x00\x00\xa0\x3f", meter.read(&buf).?);
    try std.testing.expect(meter.read(&buf) == null);
    sample.frames = 9600;
    for ([_]f32{ -1, 1.5, std.math.inf(f32), std.math.nan(f32) }) |bad| {
        sample.peak = bad;
        try std.testing.expect(meter.read(&buf) == null);
    }
    sample.peak = 0;
    try std.testing.expect(meter.read(&buf) != null);
}

test "public signal route carries bounded source counters only" {
    var stats = try u.parse(
        \\{"spatialBlocks":[1,2,3,4,5,6,7,8],"pcmBlocks":7,"pcmUpmixLoaded":false,
        \\"upmixedPcmBlocks":0,"upmixedWithSpatialBlocks":0,"pcmUpmixFallbackBlocks":0,
        \\"discardedBlocks":0,"queueRejected":1,"privatePath":"PRIVATE","limiter":{"postPeakDbfs":3}}
    );
    defer stats.deinit();
    const summary = Route{
        .sequence = 42,
        .rendererLayout = "7.1.4",
        .deviceLayout = "2.0",
        .outputBackend = "wasapi",
        .rendererInstances = 1,
        .adapter = "Binaural",
        .unifiedSlotProfile = "standard",
        .unifiedPrimaryPolicy = "legacy",
        .binauralSettings = .{ .profile = "sadie-h7", .decoder = "bimagls", .nearFieldDvf = true },
        .binauralMetrics = null,
        .unifiedInput = Input.project(stats.value),
    };
    var packet: [8192]u8 = undefined;
    try std.testing.expect(summary.encode(packet[0..64]) == null);
    const bytes = summary.encode(&packet).?;
    try std.testing.expectEqualStrings("NSPR", bytes[0..4]);
    try std.testing.expect(std.mem.indexOf(u8, bytes, "PRIVATE") == null);
    try std.testing.expect(std.mem.indexOf(u8, bytes, "limiter") == null);
    var parsed = try u.parse(bytes[4..]);
    defer parsed.deinit();
    try std.testing.expect(!parsed.value.object.contains("headTracking"));
    try std.testing.expect(parsed.value.object.contains("binauralMetrics"));
    const active = Input.project(u.field(parsed.value, "unifiedInput")).?;
    try std.testing.expectEqual(@as(u64, 8), active.spatialBlocks[7]);
    try std.testing.expectEqual(@as(u64, 7), active.pcmBlocks);
    try std.testing.expect(Input.project(.null) == null);
    var tracked = summary;
    tracked.headTracking = .{
        .source = "osc",
        .fresh = false,
        .fault = "stale",
        .received = 103,
        .rejected = 2,
        .published = 100,
        .dropped = 1,
        .ageUs = 120_000,
    };
    var updated = try u.parse(tracked.encode(&packet).?[4..]);
    defer updated.deinit();
    const status = u.field(updated.value, "headTracking");
    try std.testing.expectEqual(@as(usize, 8), status.object.count());
    try std.testing.expectEqual(@as(u64, 120_000), try u.number(u.field(status, "ageUs")));
    try std.testing.expectEqualStrings("stale", try u.string(u.field(status, "fault")));
}
