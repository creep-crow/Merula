const std = @import("std");
const module_guard = @import("module_guard.zig");

pub const ValidationIssue = struct {
    err: error{ InvalidBinauralConfig, BinauralBrirRequired, ExternalTrackerUnavailable, InvalidDesktopPlaybackPath } = error.InvalidBinauralConfig,
    field: []const u8,
    expected: []const u8,
};

fn reservedDevice(segment: []const u8) bool {
    const name = std.mem.trimRight(u8, segment[0 .. std.mem.indexOfScalar(u8, segment, '.') orelse segment.len], " ");
    for ([_][]const u8{ "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$" }) |device| {
        if (std.ascii.eqlIgnoreCase(name, device)) return true;
    }
    if (name.len <= 3 or (!std.ascii.eqlIgnoreCase(name[0..3], "COM") and !std.ascii.eqlIgnoreCase(name[0..3], "LPT"))) return false;
    const n = name[3..];
    return (n.len == 1 and n[0] >= '1' and n[0] <= '9') or
        std.mem.eql(u8, n, "¹") or std.mem.eql(u8, n, "²") or std.mem.eql(u8, n, "³");
}

/// Lexical check only. The native loader checks the local volume, file type,
/// resolved path and size on the same handle it uses to read the data.
pub fn validProfilePath(path: []const u8, extension: []const u8) bool {
    module_guard.validateSafeDrivePath(path) catch return false;
    var segments = std.mem.tokenizeAny(u8, path[2..], "\\/");
    while (segments.next()) |segment| {
        if (std.mem.trimRight(u8, segment, " .").len != segment.len or reservedDevice(segment)) return false;
        for (segment) |ch| if (ch < 32 or std.mem.indexOfScalar(u8, "<>\"|?*", ch) != null) return false;
    }
    const leaf = path[(std.mem.lastIndexOfAny(u8, path, "\\/") orelse return false) + 1 ..];
    return std.ascii.endsWithIgnoreCase(leaf, extension) and
        std.mem.trim(u8, leaf[0 .. leaf.len - extension.len], " .").len != 0;
}

pub const Mode = enum(u32) { crossfeed, hybrid, brir };
pub const Decoder = enum(u32) { @"magls-pc" = 0, bimagls = 1 };
const Tracker = enum { none, osc, opentrack, @"usb-imu" };
pub const Settings = struct {
    enabled: bool = true,
    mode: Mode = .hybrid,
    equalLoudnessMatch: bool = true,
    sofaFile: ?[]const u8 = null,
    brirFile: ?[]const u8 = null,
    headRadiusMm: f32 = 87.5,
    maxDirectObjects: u32 = 16,
    hoaOrder: u32 = 3,
    decoder: Decoder = .bimagls,
    nearFieldDvf: bool = true,
    autoPassthroughOnSpatialConflict: bool = false,
    externalization: f32 = 0.65,
    rt60MidS: f32 = 0.28,
    roomDimsM: [3]f32 = .{ 4.2, 5, 2.8 },
    drrFrontProtectDb: f32 = 3,
    lfeGainDb: f32 = 0,
    crossfeed: struct { angleDeg: f32 = 30, feedDb: f32 = -4.5, lowpassHz: f32 = 700, itdUs: f32 = 220 } = .{},
    headTracking: struct { enabled: bool = false, source: Tracker = .none, port: u16 = 9000 } = .{},

    fn range(x: f32, min: f32, max: f32) bool {
        return x >= min and x <= max;
    }
    // Zig's standard JSON enum parser also accepts numeric tags and numeric
    // strings. The public format uses names only. Check before typed decoding.
    pub fn jsonIssue(value: std.json.Value) ?ValidationIssue {
        if (value != .object) return .{ .field = "binaural", .expected = "object" };
        if (value.object.get("decoder")) |v| {
            if (v != .string or std.meta.stringToEnum(Decoder, v.string) == null)
                return .{ .field = "binaural.decoder", .expected = "bimagls | magls-pc" };
        }
        if (value.object.get("nearFieldDvf")) |v| {
            if (v != .bool) return .{ .field = "binaural.nearFieldDvf", .expected = "true | false" };
        }
        if (value.object.get("autoPassthroughOnSpatialConflict")) |v| {
            if (v != .bool) return .{ .field = "binaural.autoPassthroughOnSpatialConflict", .expected = "true | false" };
        }
        if (value.object.get("mode")) |v| {
            if (v != .string or std.meta.stringToEnum(Mode, v.string) == null)
                return .{ .field = "binaural.mode", .expected = "crossfeed | hybrid | brir" };
        }
        if (value.object.get("headTracking")) |tracking| {
            if (tracking != .object) return .{ .field = "binaural.headTracking", .expected = "object" };
            if (tracking.object.get("source")) |v| {
                if (v != .string or std.meta.stringToEnum(Tracker, v.string) == null)
                    return .{ .field = "binaural.headTracking.source", .expected = "none | osc | opentrack | usb-imu" };
            }
        }
        inline for (.{ "sofaFile", "brirFile" }) |key| {
            if (value.object.get(key)) |v| if (v != .null and v != .string)
                return .{ .field = "binaural." ++ key, .expected = "local path or null" };
        }
        inline for (.{ "hoaOrder", "headRadiusMm", "maxDirectObjects", "externalization", "rt60MidS", "drrFrontProtectDb", "lfeGainDb" }) |key| {
            if (value.object.get(key)) |v| if (v != .integer and v != .float)
                return .{ .field = "binaural." ++ key, .expected = "number" };
        }
        return null;
    }
    /// Shared by CLI/runtime validation and WebHost error reporting.
    pub fn validationIssue(self: Settings, active: bool) ?ValidationIssue {
        if (self.enabled != active) return .{ .field = "binaural.enabled", .expected = if (active) "true" else "false" };
        if (self.maxDirectObjects > 64) return .{ .field = "binaural.maxDirectObjects", .expected = "0..64" };
        if (self.hoaOrder != 3 and self.hoaOrder != 4) return .{ .field = "binaural.hoaOrder", .expected = "3 | 4" };
        if (!range(self.headRadiusMm, 70, 110)) return .{ .field = "binaural.headRadiusMm", .expected = "70..110" };
        if (!range(self.externalization, 0, 1)) return .{ .field = "binaural.externalization", .expected = "0..1" };
        if (!range(self.rt60MidS, 0.1, 0.8)) return .{ .field = "binaural.rt60MidS", .expected = "0.1..0.8" };
        if (!range(self.drrFrontProtectDb, 0, 24)) return .{ .field = "binaural.drrFrontProtectDb", .expected = "0..24" };
        if (!range(self.lfeGainDb, -24, 10)) return .{ .field = "binaural.lfeGainDb", .expected = "-24..10" };
        if (!range(self.crossfeed.angleDeg, 15, 45)) return .{ .field = "binaural.crossfeed.angleDeg", .expected = "15..45" };
        if (!range(self.crossfeed.feedDb, -12, 0)) return .{ .field = "binaural.crossfeed.feedDb", .expected = "-12..0" };
        if (!range(self.crossfeed.lowpassHz, 400, 1500)) return .{ .field = "binaural.crossfeed.lowpassHz", .expected = "400..1500" };
        if (!range(self.crossfeed.itdUs, 0, 400)) return .{ .field = "binaural.crossfeed.itdUs", .expected = "0..400" };
        inline for (self.roomDimsM, 0..) |dim, index| {
            if (!range(dim, 1, 30)) return .{ .field = std.fmt.comptimePrint("binaural.roomDimsM.{d}", .{index}), .expected = "1..30" };
        }
        if (self.mode == .brir and self.brirFile == null) return .{ .err = error.BinauralBrirRequired, .field = "binaural.brirFile", .expected = "Local absolute path to a four-channel .wav file" };
        if (self.headTracking.enabled) return .{ .err = error.ExternalTrackerUnavailable, .field = "binaural.headTracking.enabled", .expected = "false" };
        if (self.headTracking.port == 0) return .{ .field = "binaural.headTracking.port", .expected = "1..65535" };
        if (self.sofaFile) |file| if (!validProfilePath(file, ".sofa")) return .{ .err = error.InvalidDesktopPlaybackPath, .field = "binaural.sofaFile", .expected = "Local absolute path to a .sofa file" };
        if (self.brirFile) |file| if (!validProfilePath(file, ".wav")) return .{ .err = error.InvalidDesktopPlaybackPath, .field = "binaural.brirFile", .expected = "Local absolute path to a .wav file" };
        return null;
    }
    pub fn validate(self: Settings) !void {
        if (self.validationIssue(true)) |issue| return issue.err;
    }
    pub fn native(self: Settings) Native {
        return .{
            .mode = @intFromEnum(self.mode),
            .match = @intFromBool(self.equalLoudnessMatch),
            .max = self.maxDirectObjects,
            .order = self.hoaOrder,
            .radius = self.headRadiusMm,
            .externalization = self.externalization,
            .rt60 = self.rt60MidS,
            .dimensions = self.roomDimsM,
            .front = self.drrFrontProtectDb,
            .lfe = self.lfeGainDb,
            .angle = self.crossfeed.angleDeg,
            .feed = self.crossfeed.feedDb,
            .cutoff = self.crossfeed.lowpassHz,
            .delay = self.crossfeed.itdUs,
            .decoder = @intFromEnum(self.decoder),
            .near_field_dvf = @intFromBool(self.nearFieldDvf),
        };
    }
};

pub const Native = extern struct {
    size: u32 = @sizeOf(Native),
    version: u32 = 2,
    mode: u32,
    match: u32,
    max: u32,
    order: u32,
    radius: f32,
    externalization: f32,
    rt60: f32,
    dimensions: [3]f32,
    front: f32,
    lfe: f32,
    angle: f32,
    feed: f32,
    cutoff: f32,
    delay: f32,
    sofa: ?[*:0]const u8 = null,
    brir: ?[*:0]const u8 = null,
    // v2 appends two 32-bit choices to the unmodified 88-byte v1 prefix.
    decoder: u32,
    near_field_dvf: u32,
};
/// timestamp_ns uses QueryPerformanceCounter ticks converted to nanoseconds,
/// in the same monotonic clock domain as Croksor's qpc_ns().
pub const HeadPose = extern struct { quat_xyzw: [4]f32, pos_xyz_m: [3]f32, timestamp_ns: u64, flags: u32 };
pub const Metrics = extern struct { direct: u32, overflow: u32, beds: u32, fading: u32, age_us: u64, ild_db: f32, ic: f32, mode: u32 };
