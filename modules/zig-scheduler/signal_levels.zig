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

/// Output-only snapshot returned by the optional 10 Hz Binaspect ABI.
/// Arrays are kept in the native layout so the bridge can copy them without
/// allocating or taking a lock on the audio thread.
pub const BinaspectSnapshot = extern struct {
    size: u32,
    version: u32,
    sequence: u64,
    mode: u32,
    tap_point: u32,
    flags: u32,
    valid_ratio_q16: u32,
    frames_analyzed: u64,
    dropped_blocks: u64,
    itd_hist: [400]u16,
    ilr_hist: [400]u16,
    itd_spect_diff_q8: [400]i16,
    direct_pose_quat_xyzw: [4]f32,
    direct_pose_pos_xyz_m: [3]f32,
    reserved: u32,
    pose_age_us: u64,
};
pub const BinaspectQuery = *const fn (?*anyopaque, *BinaspectSnapshot) callconv(.C) c_int;

/// Version two keeps the complete v1 prefix byte-for-byte and appends the
/// extended correlation/entropy metrics after the three histograms.
pub const BinaspectSnapshotV2 = extern struct {
    size: u32,
    version: u32,
    sequence: u64,
    mode: u32,
    tap_point: u32,
    flags: u32,
    valid_ratio_q16: u32,
    frames_analyzed: u64,
    dropped_blocks: u64,
    itd_hist: [400]u16,
    ilr_hist: [400]u16,
    itd_spect_diff_q8: [400]i16,
    direct_pose_quat_xyzw: [4]f32,
    direct_pose_pos_xyz_m: [3]f32,
    reserved: u32,
    pose_age_us: u64,
    band_ic_low_q15: i16,
    band_ic_high_q15: i16,
    spectral_entropy_q16: u16,
    zero_lag_ic_q15: i16,
};
pub const BinaspectQueryV2 = *const fn (?*anyopaque, *BinaspectSnapshotV2) callconv(.C) c_int;
pub const FLAG_POSE_VALID: u32 = 0x01;
pub const FLAG_POSE_STALE: u32 = 0x02;
pub const FLAG_EXT_METRICS: u32 = 0x20;
const KNOWN_BINASPECT_FLAGS: u32 = FLAG_POSE_VALID | FLAG_POSE_STALE | FLAG_EXT_METRICS;

comptime {
    if (@sizeOf(BinaspectSnapshot) != 2488) @compileError("unexpected Binaspect snapshot size");
    if (@offsetOf(BinaspectSnapshot, "pose_age_us") != 2480) @compileError("unexpected pose age offset");
    if (@sizeOf(BinaspectSnapshotV2) != 2496) @compileError("unexpected Binaspect v2 snapshot size");
    if (@offsetOf(BinaspectSnapshotV2, "band_ic_low_q15") != 2488) @compileError("unexpected Binaspect v2 metrics offset");
}

pub const Binaspect = struct {
    query: ?BinaspectQuery = null,
    query_v2: ?BinaspectQueryV2 = null,
    pipeline: ?*anyopaque = null,
    last_sequence: u64 = 0,
    last_pose_state: u8 = 0,

    pub const wire_size = 2492;
    pub const wire_size_v2 = 2500;
    pub fn read(self: *Binaspect, dest: []u8) ?[]const u8 {
        if (self.query_v2) |query| {
            if (dest.len < wire_size_v2) return null;
            var sample: BinaspectSnapshotV2 = undefined;
            if (query(self.pipeline, &sample) != 0 or sample.size != @sizeOf(BinaspectSnapshotV2) or
                sample.version != 2 or (sample.flags & FLAG_EXT_METRICS) == 0 or !self.acceptSnapshot(sample)) return null;
            if ((sample.flags & FLAG_POSE_VALID) == 0 and !validPose(sample.direct_pose_quat_xyzw, sample.direct_pose_pos_xyz_m)) {
                sample.direct_pose_quat_xyzw = .{ 0, 0, 0, 1 };
                sample.direct_pose_pos_xyz_m = .{ 0, 0, 0 };
            }
            const packet = self.encodeV2(dest, sample) orelse return null;
            self.commit(sample.sequence, sample.flags);
            return packet;
        }
        const query = self.query orelse return null;
        if (dest.len < wire_size) return null;
        var sample: BinaspectSnapshot = undefined;
        if (query(self.pipeline, &sample) != 0 or sample.size != @sizeOf(BinaspectSnapshot) or
            sample.version != 1 or !self.acceptSnapshot(sample)) return null;
        const packet = self.encodeV1(dest, sample) orelse return null;
        self.commit(sample.sequence, sample.flags);
        return packet;
    }

    fn acceptSnapshot(self: *const Binaspect, sample: anytype) bool {
        return self.accept(
            sample.sequence,
            sample.flags,
            sample.frames_analyzed,
            sample.dropped_blocks,
            sample.pose_age_us,
            sample.reserved,
            sample.valid_ratio_q16,
            sample.mode,
            sample.tap_point,
            sample.direct_pose_quat_xyzw,
            sample.direct_pose_pos_xyz_m,
        );
    }

    fn accept(self: *const Binaspect, sequence: u64, flags: u32, frames_analyzed: u64, dropped_blocks: u64, pose_age_us: u64, reserved: u32, valid_ratio_q16: u32, mode: u32, tap_point: u32, quat: [4]f32, pos: [3]f32) bool {
        if ((flags & ~KNOWN_BINASPECT_FLAGS) != 0 or sequence >= (1 << 53) or frames_analyzed >= (1 << 53) or
            dropped_blocks >= (1 << 53) or pose_age_us >= (1 << 53) or reserved != 0 or
            valid_ratio_q16 > 65_535 or mode > 2 or tap_point > 8) return false;
        const pose_state: u8 = @truncate(flags & (FLAG_POSE_VALID | FLAG_POSE_STALE));
        if (!(sequence > self.last_sequence or
            (sequence == self.last_sequence and self.last_sequence > 0 and pose_state != self.last_pose_state))) return false;
        // Invalid poses are intentionally retained when the producer cleared
        // FLAG_POSE_VALID. This permits stale/invalid transitions to publish
        // even while the audio sequence is paused.
        if ((flags & FLAG_POSE_VALID) != 0 and !validPose(quat, pos)) return false;
        return true;
    }

    fn commit(self: *Binaspect, sequence: u64, flags: u32) void {
        self.last_sequence = sequence;
        self.last_pose_state = @truncate(flags & (FLAG_POSE_VALID | FLAG_POSE_STALE));
    }

    fn encodePrefix(dest: []u8, version: u32, sample: anytype) void {
        @memcpy(dest[0..4], "NSPB");
        std.mem.writeInt(u32, dest[4..][0..4], version, .little);
        var at: usize = 8;
        std.mem.writeInt(u64, dest[at..][0..8], sample.sequence, .little);
        at += 8;
        std.mem.writeInt(u64, dest[at..][0..8], sample.frames_analyzed, .little);
        at += 8;
        std.mem.writeInt(u64, dest[at..][0..8], sample.dropped_blocks, .little);
        at += 8;
        for ([_]u32{ sample.mode, sample.tap_point, sample.flags, sample.valid_ratio_q16 }) |value| {
            std.mem.writeInt(u32, dest[at..][0..4], value, .little);
            at += 4;
        }
        std.mem.writeInt(u64, dest[at..][0..8], sample.pose_age_us, .little);
        at += 8;
        for (sample.direct_pose_quat_xyzw) |value| {
            std.mem.writeInt(u32, dest[at..][0..4], @bitCast(value), .little);
            at += 4;
        }
        for (sample.direct_pose_pos_xyz_m) |value| {
            std.mem.writeInt(u32, dest[at..][0..4], @bitCast(value), .little);
            at += 4;
        }
        for (sample.itd_hist) |value| {
            std.mem.writeInt(u16, dest[at..][0..2], value, .little);
            at += 2;
        }
        for (sample.ilr_hist) |value| {
            std.mem.writeInt(u16, dest[at..][0..2], value, .little);
            at += 2;
        }
        for (sample.itd_spect_diff_q8) |value| {
            std.mem.writeInt(i16, dest[at..][0..2], value, .little);
            at += 2;
        }
        // Preserve the strict v1 trailer at the same offset. Version two
        // appends its eight metric bytes after the complete 2,492-byte v1
        // projection so existing framing readers can still inspect the
        // prefix safely.
        std.mem.writeInt(u64, dest[at..][0..8], 0, .little);
        at += 8;
        std.debug.assert(at == wire_size);
    }

    fn encodeV1(self: *Binaspect, dest: []u8, sample: BinaspectSnapshot) ?[]const u8 {
        _ = self;
        encodePrefix(dest, 1, sample);
        return dest[0..wire_size];
    }

    fn encodeV2(self: *Binaspect, dest: []u8, sample: BinaspectSnapshotV2) ?[]const u8 {
        _ = self;
        encodePrefix(dest, 2, sample);
        var at: usize = wire_size;
        std.mem.writeInt(i16, dest[at..][0..2], sample.band_ic_low_q15, .little);
        at += 2;
        std.mem.writeInt(i16, dest[at..][0..2], sample.band_ic_high_q15, .little);
        at += 2;
        std.mem.writeInt(u16, dest[at..][0..2], sample.spectral_entropy_q16, .little);
        at += 2;
        std.mem.writeInt(i16, dest[at..][0..2], sample.zero_lag_ic_q15, .little);
        at += 2;
        std.debug.assert(at == wire_size_v2);
        return dest[0..wire_size_v2];
    }

    fn validPose(quat: [4]f32, pos: [3]f32) bool {
        var norm: f32 = 0;
        for (quat) |value| {
            if (!std.math.isFinite(value)) return false;
            norm += value * value;
        }
        if (!std.math.isFinite(norm) or norm < 0.5 or norm > 1.5) return false;
        for (pos) |value| if (!std.math.isFinite(value) or @abs(value) > 1e6) return false;
        return true;
    }
};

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
        std.mem.writeInt(u32, dest[4..][0..4], 1, .little);
        std.mem.writeInt(u64, dest[8..][0..8], sample.frames, .little);
        std.mem.writeInt(u64, dest[16..][0..8], sample.over_frames, .little);
        std.mem.writeInt(u32, dest[24..][0..4], @bitCast(sample.peak), .little);
        std.mem.writeInt(u32, dest[28..][0..4], @bitCast(sample.max_peak), .little);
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
    headphoneCalibration: ?HeadphoneCalibrationReport = null,

    pub fn jsonStringify(self: Headphones, stream: anytype) !void {
        try stream.beginObject();
        try stream.objectField("decoder");
        try stream.write(self.decoder);
        try stream.objectField("nearFieldDvf");
        try stream.write(self.nearFieldDvf);
        try stream.objectField("profile");
        try stream.write(self.profile);
        if (self.headphoneCalibration) |calibration| {
            try stream.objectField("headphoneCalibration");
            try stream.write(calibration);
        }
        try stream.endObject();
    }
};
pub const HeadphoneCalibrationReport = struct {
    source: []const u8,
    compensationPolicy: []const u8,
    active: bool,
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
    try std.testing.expect(!status.object.contains("faultDetail"));
    try std.testing.expectEqual(@as(u64, 120_000), try u.number(u.field(status, "ageUs")));
    try std.testing.expectEqualStrings("stale", try u.string(u.field(status, "fault")));
    tracked.headTracking.?.fault = "socket";
    tracked.headTracking.?.faultDetail = "udpPortInUse";
    var detailed = try u.parse(tracked.encode(&packet).?[4..]);
    defer detailed.deinit();
    const detailed_status = u.field(detailed.value, "headTracking");
    try std.testing.expectEqual(@as(usize, 9), detailed_status.object.count());
    try std.testing.expectEqualStrings("udpPortInUse", try u.string(u.field(detailed_status, "faultDetail")));
}

test "headphone calibration serialization omits bypass and emits active calibration" {
    const base = Headphones{ .decoder = "bimagls", .nearFieldDvf = false, .profile = "sadie-h7" };
    const rendered_base = try std.json.stringifyAlloc(std.testing.allocator, base, .{});
    defer std.testing.allocator.free(rendered_base);
    var parsed = try u.parse(rendered_base);
    defer parsed.deinit();
    try std.testing.expect(u.field(parsed.value, "headphoneCalibration") == .null);
    const active = Headphones{ .decoder = "bimagls", .nearFieldDvf = true, .profile = "user-sofa", .headphoneCalibration = .{ .source = "personal", .compensationPolicy = "force-apply", .active = true } };
    const rendered = try std.json.stringifyAlloc(std.testing.allocator, active, .{});
    defer std.testing.allocator.free(rendered);
    var active_doc = try u.parse(rendered);
    defer active_doc.deinit();
    try std.testing.expect(u.field(active_doc.value, "headphoneCalibration") == .object);
}

test "binaspect wire framing validates pose and sequence watermark" {
    const Stub = struct {
        fn query(ctx: ?*anyopaque, out: *BinaspectSnapshot) callconv(.C) c_int {
            const src: *const BinaspectSnapshot = @ptrCast(@alignCast(ctx orelse return -1));
            out.* = src.*;
            return 0;
        }
    };
    try std.testing.expectEqual(@as(usize, 2488), @sizeOf(BinaspectSnapshot));
    try std.testing.expectEqual(@as(usize, 2480), @offsetOf(BinaspectSnapshot, "pose_age_us"));
    var sample: BinaspectSnapshot = std.mem.zeroes(BinaspectSnapshot);
    sample.size = @sizeOf(BinaspectSnapshot);
    sample.version = 1;
    sample.sequence = 1;
    sample.mode = 2;
    sample.flags = FLAG_POSE_VALID;
    sample.valid_ratio_q16 = 65_535;
    sample.direct_pose_quat_xyzw = .{ 0, 0, 0, 1 };
    var reader = Binaspect{ .query = Stub.query, .pipeline = &sample };
    var wire: [2492]u8 = undefined;
    const packet = reader.read(&wire).?;
    try std.testing.expectEqualStrings("NSPB", packet[0..4]);
    try std.testing.expectEqual(@as(u64, 1), std.mem.readInt(u64, packet[8..][0..8], .little));
    try std.testing.expect(reader.read(&wire) == null);
    sample.sequence = 2;
    sample.direct_pose_quat_xyzw = .{ 0, 0, 0, 0 };
    try std.testing.expect(reader.read(&wire) == null);
    sample.sequence = 3;
    sample.direct_pose_quat_xyzw = .{ 0, 0, 0, 1 };
    try std.testing.expect(reader.read(&wire) != null);
}

test "binaspect v2 carries metrics and publishes same-sequence pose transitions" {
    const Stub = struct {
        fn query(ctx: ?*anyopaque, out: *BinaspectSnapshotV2) callconv(.C) c_int {
            const src: *const BinaspectSnapshotV2 = @ptrCast(@alignCast(ctx orelse return -1));
            out.* = src.*;
            return 0;
        }
    };
    try std.testing.expectEqual(@as(usize, 2496), @sizeOf(BinaspectSnapshotV2));
    try std.testing.expectEqual(@as(usize, 2488), @offsetOf(BinaspectSnapshotV2, "band_ic_low_q15"));
    var sample: BinaspectSnapshotV2 = std.mem.zeroes(BinaspectSnapshotV2);
    sample.size = @sizeOf(BinaspectSnapshotV2);
    sample.version = 2;
    sample.sequence = 7;
    sample.flags = FLAG_POSE_VALID;
    sample.direct_pose_quat_xyzw = .{ 0, 0, 0, 1 };
    sample.band_ic_low_q15 = 123;
    sample.band_ic_high_q15 = -45;
    sample.spectral_entropy_q16 = 456;
    sample.zero_lag_ic_q15 = 789;
    var reader = Binaspect{ .query_v2 = Stub.query, .pipeline = &sample };
    var wire: [2500]u8 = undefined;
    sample.flags = FLAG_POSE_VALID;
    try std.testing.expect(reader.read(&wire) == null);
    sample.flags = FLAG_POSE_VALID | FLAG_EXT_METRICS;
    const first = reader.read(&wire).?;
    try std.testing.expectEqual(@as(usize, 2500), first.len);
    try std.testing.expectEqual(@as(u32, 2), std.mem.readInt(u32, first[4..][0..4], .little));
    try std.testing.expectEqual(@as(i16, 123), std.mem.readInt(i16, first[2492..][0..2], .little));
    sample.flags = FLAG_POSE_STALE | FLAG_EXT_METRICS;
    sample.direct_pose_quat_xyzw = .{ 0, 0, 0, 0 };
    try std.testing.expect(reader.read(&wire) != null);
    try std.testing.expect(reader.read(&wire) == null);
}

test "binaspect rejects reserved flag bits" {
    var reader = Binaspect{};
    try std.testing.expect(!reader.accept(1, 0x04, 4096, 0, 0, 0, 65_535, 0, 0, .{ 0, 0, 0, 1 }, .{ 0, 0, 0 }));
}

test "binaspect v1 and v2 share wire prefix parity with v2-only pose sanitization" {
    const Stub = struct {
        fn queryV1(ctx: ?*anyopaque, out: *BinaspectSnapshot) callconv(.C) c_int {
            const src: *const BinaspectSnapshot = @ptrCast(@alignCast(ctx orelse return -1));
            out.* = src.*;
            return 0;
        }
        fn queryV2(ctx: ?*anyopaque, out: *BinaspectSnapshotV2) callconv(.C) c_int {
            const src: *const BinaspectSnapshotV2 = @ptrCast(@alignCast(ctx orelse return -1));
            out.* = src.*;
            return 0;
        }
        fn readF32(bytes: []const u8) f32 {
            return @bitCast(std.mem.readInt(u32, bytes[0..4], .little));
        }
    };

    var sample_v1: BinaspectSnapshot = std.mem.zeroes(BinaspectSnapshot);
    sample_v1.size = @sizeOf(BinaspectSnapshot);
    sample_v1.version = 1;
    sample_v1.sequence = 19;
    sample_v1.mode = 2;
    sample_v1.tap_point = 5;
    sample_v1.flags = FLAG_POSE_VALID | FLAG_EXT_METRICS;
    sample_v1.valid_ratio_q16 = 48_123;
    sample_v1.frames_analyzed = 96_000;
    sample_v1.dropped_blocks = 3;
    sample_v1.direct_pose_quat_xyzw = .{ 0.5, -0.5, 0.5, 0.5 };
    sample_v1.direct_pose_pos_xyz_m = .{ 0.25, -0.5, 1.25 };
    sample_v1.pose_age_us = 12_345;
    for (0..400) |i| {
        sample_v1.itd_hist[i] = @intCast((i * 17 + 3) & 0xFFFF);
        sample_v1.ilr_hist[i] = @intCast((i * 31 + 7) & 0xFFFF);
        sample_v1.itd_spect_diff_q8[i] = @as(i16, @intCast(i)) - 200;
    }

    var sample_v2: BinaspectSnapshotV2 = std.mem.zeroes(BinaspectSnapshotV2);
    sample_v2.size = @sizeOf(BinaspectSnapshotV2);
    sample_v2.version = 2;
    sample_v2.sequence = sample_v1.sequence;
    sample_v2.mode = sample_v1.mode;
    sample_v2.tap_point = sample_v1.tap_point;
    sample_v2.flags = sample_v1.flags;
    sample_v2.valid_ratio_q16 = sample_v1.valid_ratio_q16;
    sample_v2.frames_analyzed = sample_v1.frames_analyzed;
    sample_v2.dropped_blocks = sample_v1.dropped_blocks;
    sample_v2.itd_hist = sample_v1.itd_hist;
    sample_v2.ilr_hist = sample_v1.ilr_hist;
    sample_v2.itd_spect_diff_q8 = sample_v1.itd_spect_diff_q8;
    sample_v2.direct_pose_quat_xyzw = sample_v1.direct_pose_quat_xyzw;
    sample_v2.direct_pose_pos_xyz_m = sample_v1.direct_pose_pos_xyz_m;
    sample_v2.pose_age_us = sample_v1.pose_age_us;
    sample_v2.band_ic_low_q15 = -1024;
    sample_v2.band_ic_high_q15 = 2048;
    sample_v2.spectral_entropy_q16 = 55_000;
    sample_v2.zero_lag_ic_q15 = -321;

    var reader_v1 = Binaspect{ .query = Stub.queryV1, .pipeline = &sample_v1 };
    var reader_v2 = Binaspect{ .query_v2 = Stub.queryV2, .pipeline = &sample_v2 };
    var wire_v1: [Binaspect.wire_size]u8 = undefined;
    var wire_v2: [Binaspect.wire_size_v2]u8 = undefined;
    const packet_v1 = reader_v1.read(&wire_v1).?;
    const packet_v2 = reader_v2.read(&wire_v2).?;

    try std.testing.expectEqual(@as(usize, Binaspect.wire_size), packet_v1.len);
    try std.testing.expectEqual(@as(usize, Binaspect.wire_size_v2), packet_v2.len);
    try std.testing.expectEqualSlices(u8, packet_v1[0..4], packet_v2[0..4]);
    try std.testing.expectEqual(@as(u32, 1), std.mem.readInt(u32, packet_v1[4..8], .little));
    try std.testing.expectEqual(@as(u32, 2), std.mem.readInt(u32, packet_v2[4..8], .little));
    try std.testing.expectEqualSlices(u8, packet_v1[8..Binaspect.wire_size], packet_v2[8..Binaspect.wire_size]);
    try std.testing.expectEqual(@as(u64, 0), std.mem.readInt(u64, packet_v1[2484..2492], .little));
    try std.testing.expectEqual(@as(i16, -1024), std.mem.readInt(i16, packet_v2[2492..2494], .little));
    try std.testing.expectEqual(@as(i16, 2048), std.mem.readInt(i16, packet_v2[2494..2496], .little));
    try std.testing.expectEqual(@as(u16, 55_000), std.mem.readInt(u16, packet_v2[2496..2498], .little));
    try std.testing.expectEqual(@as(i16, -321), std.mem.readInt(i16, packet_v2[2498..2500], .little));

    // When FLAG_POSE_VALID is clear and the pose is invalid, v2 sanitizes it to
    // identity while v1 preserves the raw pose so downstream v1 decoders reject it.
    sample_v1.sequence = 20;
    sample_v1.flags = FLAG_POSE_STALE;
    sample_v1.direct_pose_quat_xyzw = .{ 0, 0, 0, 0 };
    sample_v1.direct_pose_pos_xyz_m = .{ 2e6, -2e6, 0 };

    sample_v2.sequence = 20;
    sample_v2.flags = FLAG_POSE_STALE | FLAG_EXT_METRICS;
    sample_v2.direct_pose_quat_xyzw = .{ 0, 0, 0, 0 };
    sample_v2.direct_pose_pos_xyz_m = .{ 2e6, -2e6, 0 };

    const raw_v1 = reader_v1.read(&wire_v1).?;
    const sanitized_v2 = reader_v2.read(&wire_v2).?;

    try std.testing.expectEqual(@as(f32, 0), Stub.readF32(raw_v1[56..60]));
    try std.testing.expectEqual(@as(f32, 0), Stub.readF32(raw_v1[68..72]));
    try std.testing.expectEqual(@as(f32, 2e6), Stub.readF32(raw_v1[72..76]));
    try std.testing.expectEqual(@as(f32, -2e6), Stub.readF32(raw_v1[76..80]));

    try std.testing.expectEqual(@as(f32, 0), Stub.readF32(sanitized_v2[56..60]));
    try std.testing.expectEqual(@as(f32, 0), Stub.readF32(sanitized_v2[60..64]));
    try std.testing.expectEqual(@as(f32, 0), Stub.readF32(sanitized_v2[64..68]));
    try std.testing.expectEqual(@as(f32, 1), Stub.readF32(sanitized_v2[68..72]));
    try std.testing.expectEqual(@as(f32, 0), Stub.readF32(sanitized_v2[72..76]));
    try std.testing.expectEqual(@as(f32, 0), Stub.readF32(sanitized_v2[76..80]));
    try std.testing.expectEqual(@as(f32, 0), Stub.readF32(sanitized_v2[80..84]));
}
