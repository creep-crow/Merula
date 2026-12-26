const std = @import("std");

pub const Mode = enum(u32) { crossfeed, hybrid, brir };
pub const Settings = struct {
    enabled: bool = true,
    mode: Mode = .hybrid,
    equalLoudnessMatch: bool = true,
    sofaFile: ?[]const u8 = null,
    brirFile: ?[]const u8 = null,
    headRadiusMm: f32 = 87.5,
    maxDirectObjects: u32 = 16,
    hoaOrder: u32 = 3,
    externalization: f32 = 0.65,
    rt60MidS: f32 = 0.28,
    roomDimsM: [3]f32 = .{ 4.2, 5, 2.8 },
    drrFrontProtectDb: f32 = 3,
    lfeGainDb: f32 = 0,
    crossfeed: struct { angleDeg: f32 = 30, feedDb: f32 = -4.5, lowpassHz: f32 = 700, itdUs: f32 = 220 } = .{},
    headTracking: struct { enabled: bool = false, source: enum { none, osc, opentrack, @"usb-imu" } = .none, port: u16 = 9000 } = .{},

    fn range(x: f32, min: f32, max: f32) bool {
        return x >= min and x <= max;
    }
    pub fn validate(self: Settings) !void {
        if (!self.enabled or self.maxDirectObjects > 64 or (self.hoaOrder != 3 and self.hoaOrder != 4) or
            !range(self.headRadiusMm, 70, 110) or !range(self.externalization, 0, 1) or !range(self.rt60MidS, 0.1, 0.8) or
            !range(self.drrFrontProtectDb, 0, 24) or !range(self.lfeGainDb, -24, 10) or !range(self.crossfeed.angleDeg, 15, 45) or
            !range(self.crossfeed.feedDb, -12, 0) or !range(self.crossfeed.lowpassHz, 400, 1500) or !range(self.crossfeed.itdUs, 0, 400))
            return error.InvalidBinauralConfig;
        for (self.roomDimsM) |dim| if (!range(dim, 1, 30)) return error.InvalidBinauralConfig;
        if (self.mode == .brir and self.brirFile == null) return error.BinauralBrirRequired;
        if (self.headTracking.enabled) return error.ExternalTrackerUnavailable;
    }
    pub fn native(self: Settings) Native {
        return .{ .mode = @intFromEnum(self.mode), .match = @intFromBool(self.equalLoudnessMatch), .max = self.maxDirectObjects, .order = self.hoaOrder, .radius = self.headRadiusMm, .externalization = self.externalization, .rt60 = self.rt60MidS, .dimensions = self.roomDimsM, .front = self.drrFrontProtectDb, .lfe = self.lfeGainDb, .angle = self.crossfeed.angleDeg, .feed = self.crossfeed.feedDb, .cutoff = self.crossfeed.lowpassHz, .delay = self.crossfeed.itdUs };
    }
};

pub const Native = extern struct {
    size: u32 = @sizeOf(Native),
    version: u32 = 1,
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
};
pub const HeadPose = extern struct { quat_xyzw: [4]f32, pos_xyz_m: [3]f32, timestamp_ns: u64, flags: u32 };
pub const Metrics = extern struct { direct: u32, overflow: u32, beds: u32, fading: u32, age_us: u64, ild_db: f32, ic: f32, mode: u32 };
