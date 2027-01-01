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
pub const Tracker = enum { none, osc, opentrack, @"usb-imu", midi };

/// The source of the two-channel headphone correction. The model source is
/// an estimate derived from a 5128 headphone response and is kept separate
/// from the listener SOFA profile. `bypass` deliberately permits draft files
/// to remain in the document so cancelling an edit never destroys a working
/// configuration.
pub const CalibrationSource = enum { bypass, @"model-5128", personal };
pub const HptfCompensationPolicy = enum(u32) { auto = 0, @"bypass-on-brir" = 1, @"force-apply" = 2 };
pub const LowLatencyMode = enum(u32) { auto = 0, standard = 1, jit = 2 };

const HeadphoneCalibrationValue = struct {
    source: CalibrationSource = .bypass,
    firFile: ?[]const u8 = null,
    digest: ?[]const u8 = null,
    reference: ?[]const u8 = null,
    compensationPolicy: HptfCompensationPolicy = .auto,
};
pub const HeadphoneCalibration = struct {
    source: CalibrationSource = .bypass,
    firFile: ?[]const u8 = null,
    digest: ?[]const u8 = null,
    reference: ?[]const u8 = null,
    compensationPolicy: HptfCompensationPolicy = .auto,

    /// Normalize JSON null to the bypass value so optional persisted fields remain compatible.
    pub fn jsonParseFromValue(allocator: std.mem.Allocator, value: std.json.Value, options: std.json.ParseOptions) std.json.ParseFromValueError!HeadphoneCalibration {
        if (value == .null) return .{};
        const parsed = try std.json.innerParseFromValue(HeadphoneCalibrationValue, allocator, value, options);
        return .{ .source = parsed.source, .firFile = parsed.firFile, .digest = parsed.digest, .reference = parsed.reference, .compensationPolicy = parsed.compensationPolicy };
    }

    pub fn jsonParse(allocator: std.mem.Allocator, source: anytype, options: std.json.ParseOptions) !HeadphoneCalibration {
        if (try source.peekNextTokenType() == .null) {
            _ = try source.next();
            return .{};
        }
        const parsed = try std.json.innerParse(HeadphoneCalibrationValue, allocator, source, options);
        return .{ .source = parsed.source, .firFile = parsed.firFile, .digest = parsed.digest, .reference = parsed.reference, .compensationPolicy = parsed.compensationPolicy };
    }

    fn isHex(ch: u8) bool {
        return std.ascii.isHex(ch);
    }

    fn validDigest(value: []const u8) bool {
        // SHA-256 is the persisted digest today. Keep the parser strict so a
        // typo cannot make a different FIR look like the selected revision.
        if (value.len != 64) return false;
        for (value) |ch| if (!isHex(ch)) return false;
        return true;
    }

    fn validLabel(value: []const u8) bool {
        if (value.len == 0 or value.len > 128) return false;
        for (value) |ch| if (ch < 0x20 or ch == 0x7f) return false;
        return true;
    }

    pub fn jsonIssue(value: std.json.Value) ?ValidationIssue {
        if (value == .null) return null;
        if (value != .object) return .{ .field = "outputProcessing.headphoneCalibration", .expected = "object or null" };
        if (value.object.get("source")) |v| {
            if (v != .string or std.meta.stringToEnum(CalibrationSource, v.string) == null)
                return .{ .field = "outputProcessing.headphoneCalibration.source", .expected = "bypass | model-5128 | personal" };
        }
        inline for (.{ "firFile", "digest", "reference" }) |key| {
            if (value.object.get(key)) |v| if (v != .null and v != .string)
                return .{ .field = "outputProcessing.headphoneCalibration." ++ key, .expected = "string or null" };
        }
        if (value.object.get("compensationPolicy")) |v| {
            if (v != .string or std.meta.stringToEnum(HptfCompensationPolicy, v.string) == null)
                return .{ .field = "outputProcessing.headphoneCalibration.compensationPolicy", .expected = "auto | bypass-on-brir | force-apply" };
        }
        return null;
    }

    pub fn validationIssue(self: HeadphoneCalibration) ?ValidationIssue {
        if (self.firFile) |path| if (!validProfilePath(path, ".wav"))
            return .{ .err = error.InvalidDesktopPlaybackPath, .field = "outputProcessing.headphoneCalibration.firFile", .expected = "Local absolute .wav FIR file" };
        if (self.digest) |digest| if (!validDigest(digest))
            return .{ .field = "outputProcessing.headphoneCalibration.digest", .expected = "64 hexadecimal characters" };
        if (self.reference) |reference| if (!validLabel(reference))
            return .{ .field = "outputProcessing.headphoneCalibration.reference", .expected = "1..128 printable characters" };
        if (self.source != .bypass and self.firFile == null)
            return .{ .field = "outputProcessing.headphoneCalibration.firFile", .expected = "Required for model-5128 or personal calibration" };
        return null;
    }
};

pub const SofaLibraryRole = enum { listener, @"reference-5128", @"reference-711", room, simulation, unknown };

pub const SofaLibraryEntry = struct {
    path: []const u8,
    role: SofaLibraryRole,
    subjectId: ?[]const u8 = null,
    dataset: ?[]const u8 = null,
    license: ?[]const u8 = null,

    fn validLabel(value: []const u8) bool {
        if (value.len == 0 or value.len > 128) return false;
        for (value) |ch| if (ch < 0x20 or ch == 0x7f) return false;
        return true;
    }

    fn jsonIssue(value: std.json.Value, index: usize) ?ValidationIssue {
        _ = index;
        if (value != .object) return .{ .field = "binaural.sofaLibrary", .expected = "object" };
        if (value.object.get("path")) |v| {
            if (v != .string) return .{ .field = "binaural.sofaLibrary.path", .expected = "Local absolute .sofa path" };
        } else return .{ .field = "binaural.sofaLibrary.path", .expected = "Required local absolute .sofa path" };
        if (value.object.get("role")) |v| {
            if (v != .string or std.meta.stringToEnum(SofaLibraryRole, v.string) == null)
                return .{ .field = "binaural.sofaLibrary.role", .expected = "listener | reference-5128 | reference-711 | room | simulation | unknown" };
        } else return .{ .field = "binaural.sofaLibrary.role", .expected = "Required library role" };
        if (value.object.get("subjectId")) |v| if (v != .null and v != .string)
            return .{ .field = "binaural.sofaLibrary.subjectId", .expected = "string or null" };
        if (value.object.get("dataset")) |v| if (v != .null and v != .string)
            return .{ .field = "binaural.sofaLibrary.dataset", .expected = "string or null" };
        if (value.object.get("license")) |v| if (v != .null and v != .string)
            return .{ .field = "binaural.sofaLibrary.license", .expected = "string or null" };
        return null;
    }

    fn validationIssue(self: SofaLibraryEntry, index: usize) ?ValidationIssue {
        _ = index;
        if (!validProfilePath(self.path, ".sofa")) return .{ .err = error.InvalidDesktopPlaybackPath, .field = "binaural.sofaLibrary.path", .expected = "Local absolute .sofa path" };
        if (self.subjectId) |value| if (!validLabel(value)) return .{ .field = "binaural.sofaLibrary.subjectId", .expected = "1..128 printable characters" };
        if (self.dataset) |value| if (!validLabel(value)) return .{ .field = "binaural.sofaLibrary.dataset", .expected = "1..128 printable characters" };
        if (self.license) |value| if (!validLabel(value)) return .{ .field = "binaural.sofaLibrary.license", .expected = "1..128 printable characters" };
        return null;
    }
};

/// Parse before narrowing to f32 so that a negative JSON value cannot
/// underflow to zero. Zero explicitly requests the shortest available tail.
pub fn decodeDecayTrim(value: std.json.Value) error{InvalidBinauralConfig}!?f32 {
    const seconds: f64 = switch (value) {
        .null => return null,
        .integer => |n| @floatFromInt(n),
        .float => |n| n,
        .number_string => |text| std.fmt.parseFloat(f64, text) catch return error.InvalidBinauralConfig,
        else => return error.InvalidBinauralConfig,
    };
    if (!std.math.isFinite(seconds) or seconds < 0 or seconds > std.math.floatMax(f32))
        return error.InvalidBinauralConfig;
    return @as(f32, @floatCast(seconds));
}

pub const HeadTracking = struct {
    pub const max_midi_path = 1024;

    enabled: bool = false,
    source: Tracker = .none,
    port: u16 = 4242,
    invertAxes: u8 = 0,
    serialPort: ?u16 = null,
    midiDevice: ?[]const u8 = null,
    oscPath: []const u8 = "/SceneRotator/quaternions",

    pub fn eql(self: HeadTracking, other: HeadTracking) bool {
        return self.enabled == other.enabled and self.source == other.source and self.port == other.port and
            self.invertAxes == other.invertAxes and self.serialPort == other.serialPort and
            std.mem.eql(u8, self.midiDevice orelse "", other.midiDevice orelse "") and
            std.mem.eql(u8, self.oscPath, other.oscPath);
    }

    /// A stable WinMM interface identifier is matched against enumerated
    /// inputs. It is never opened as a file or interpreted as an ordinal.
    pub fn validMidiDevice(name: []const u8) bool {
        if (name.len <= 4 or name.len > max_midi_path or !std.mem.startsWith(u8, name, "\\\\?\\")) return false;
        const view = std.unicode.Utf8View.init(name) catch return false;
        var chars = view.iterator();
        while (chars.nextCodepoint()) |ch| if (ch < 32 or (ch >= 127 and ch <= 159)) return false;
        return true;
    }

    // Raw WebHost errors also pass through here when the projected integer
    // does not fit u8/u16. Keep field attribution even for those cases.
    fn integer(v: std.json.Value, min: u16, max: u16) bool {
        return switch (v) {
            .integer => |n| n >= min and n <= max,
            .float => |n| n == @trunc(n) and n >= @as(f64, @floatFromInt(min)) and n <= @as(f64, @floatFromInt(max)),
            else => false,
        };
    }

    fn jsonIssue(value: std.json.Value) ?ValidationIssue {
        if (value != .object) return .{ .field = "binaural.headTracking", .expected = "object" };
        if (value.object.get("source")) |v| {
            if (v != .string or std.meta.stringToEnum(Tracker, v.string) == null)
                return .{ .field = "binaural.headTracking.source", .expected = "none | osc | opentrack | usb-imu | midi" };
        }
        if (value.object.get("enabled")) |v| if (v != .bool)
            return .{ .field = "binaural.headTracking.enabled", .expected = "true | false" };
        if (value.object.get("port")) |v| if (!integer(v, 1, 65535))
            return .{ .field = "binaural.headTracking.port", .expected = "1..65535" };
        if (value.object.get("invertAxes")) |v| if (!integer(v, 0, 7))
            return .{ .field = "binaural.headTracking.invertAxes", .expected = "0..7" };
        if (value.object.get("serialPort")) |v| if (v != .null and !integer(v, 1, 4096))
            return .{ .field = "binaural.headTracking.serialPort", .expected = "1..4096 or null" };
        if (value.object.get("midiDevice")) |v| if (v != .null and v != .string)
            return .{ .field = "binaural.headTracking.midiDevice", .expected = "WinMM MIDI device interface or null" };
        if (value.object.get("oscPath")) |v| if (v != .string)
            return .{ .field = "binaural.headTracking.oscPath", .expected = "OSC path" };
        return null;
    }

    fn validationIssue(self: HeadTracking) ?ValidationIssue {
        if (self.port == 0) return .{ .field = "binaural.headTracking.port", .expected = "1..65535" };
        if (self.invertAxes > 7) return .{ .field = "binaural.headTracking.invertAxes", .expected = "0..7" };
        if (self.serialPort) |port| if (port == 0 or port > 4096)
            return .{ .field = "binaural.headTracking.serialPort", .expected = "1..4096" };
        if (self.midiDevice) |name| if (!validMidiDevice(name))
            return .{ .field = "binaural.headTracking.midiDevice", .expected = "WinMM MIDI device interface up to 1024 UTF-8 bytes" };
        const path = self.oscPath;
        if (path.len < 2 or path.len > 128 or path[0] != '/' or path[path.len - 1] == '/' or std.mem.indexOf(u8, path, "//") != null)
            return .{ .field = "binaural.headTracking.oscPath", .expected = "OSC path with nonempty segments, up to 128 bytes" };
        for (path) |ch| if (ch < 33 or ch > 126 or std.mem.indexOfScalar(u8, "*?[]{}#,", ch) != null)
            return .{ .field = "binaural.headTracking.oscPath", .expected = "Printable ASCII OSC path without wildcards" };

        // Older disabled profiles may retain a draft source with port 9000.
        if (!self.enabled) return null;
        if (self.source == .none) return .{ .err = error.ExternalTrackerUnavailable, .field = "binaural.headTracking.enabled", .expected = "Select an external tracker source" };
        if (self.source == .opentrack and self.port != 4242)
            return .{ .field = "binaural.headTracking.port", .expected = "4242 for OpenTrack loopback" };
        if (self.source == .@"usb-imu" and self.serialPort == null)
            return .{ .field = "binaural.headTracking.serialPort", .expected = "1..4096 for USB-IMU" };
        if (self.source == .midi and self.midiDevice == null)
            return .{ .field = "binaural.headTracking.midiDevice", .expected = "Select a WinMM MIDI device interface" };
        return null;
    }
};
/// P3.3 runtime handoff uses 48 kHz mono/stereo float32, int24, or int32 WAV
/// FIRs with 2..=65,536 taps. A supplied SHA-256 digest is verified before
/// `nsp_hptf_snapshot_create/prepare/commit`. Bypass clears to an empty FIR,
/// and all failures roll back atomically to the previous committed snapshot.
pub const Settings = struct {
    enabled: bool = true,
    mode: Mode = .hybrid,
    equalLoudnessMatch: bool = true,
    sofaFile: ?[]const u8 = null,
    brirFile: ?[]const u8 = null,
    decayTrimS: ?f32 = null,
    headRadiusMm: f32 = 87.5,
    maxDirectObjects: u32 = 16,
    hoaOrder: u32 = 3,
    decoder: Decoder = .bimagls,
    nearFieldDvf: bool = true,
    externalization: f32 = 0.65,
    rt60MidS: f32 = 0.28,
    roomDimsM: [3]f32 = .{ 4.2, 5, 2.8 },
    drrFrontProtectDb: f32 = 3,
    drrFrComp: f32 = 0,
    preferenceTiltDbPerOct: f32 = 0,
    lfeGainDb: f32 = 0,
    crossfeed: struct { angleDeg: f32 = 30, feedDb: f32 = -4.5, lowpassHz: f32 = 700, itdUs: f32 = 220 } = .{},
    headTracking: HeadTracking = .{},
    lowLatencyMode: LowLatencyMode = .auto,
    sofaLibrary: []const SofaLibraryEntry = &.{},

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
        if (value.object.get("mode")) |v| {
            if (v != .string or std.meta.stringToEnum(Mode, v.string) == null)
                return .{ .field = "binaural.mode", .expected = "crossfeed | hybrid | brir" };
        }
        if (value.object.get("lowLatencyMode")) |v| {
            if (v != .string or std.meta.stringToEnum(LowLatencyMode, v.string) == null)
                return .{ .field = "binaural.lowLatencyMode", .expected = "auto | standard | jit" };
        }
        if (value.object.get("headTracking")) |tracking| if (HeadTracking.jsonIssue(tracking)) |issue| return issue;
        if (value.object.get("sofaLibrary")) |library| {
            if (library != .array) return .{ .field = "binaural.sofaLibrary", .expected = "array" };
            if (library.array.items.len > 256) return .{ .field = "binaural.sofaLibrary", .expected = "at most 256 entries" };
            for (library.array.items, 0..) |entry, index| {
                if (SofaLibraryEntry.jsonIssue(entry, index)) |issue| return issue;
            }
        }
        inline for (.{ "sofaFile", "brirFile" }) |key| {
            if (value.object.get(key)) |v| if (v != .null and v != .string)
                return .{ .field = "binaural." ++ key, .expected = "local path or null" };
        }
        if (value.object.get("decayTrimS")) |v| {
            _ = decodeDecayTrim(v) catch return .{ .field = "binaural.decayTrimS", .expected = "Finite nonnegative seconds or null" };
        }
        inline for (.{ "hoaOrder", "headRadiusMm", "maxDirectObjects", "externalization", "rt60MidS", "drrFrontProtectDb", "drrFrComp", "preferenceTiltDbPerOct", "lfeGainDb" }) |key| {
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
        if (!range(self.drrFrComp, 0, 1)) return .{ .field = "binaural.drrFrComp", .expected = "0..1" };
        if (!range(self.preferenceTiltDbPerOct, -1.2, 0.6)) return .{ .field = "binaural.preferenceTiltDbPerOct", .expected = "-1.2..0.6" };
        if (!range(self.lfeGainDb, -24, 10)) return .{ .field = "binaural.lfeGainDb", .expected = "-24..10" };
        if (!range(self.crossfeed.angleDeg, 15, 45)) return .{ .field = "binaural.crossfeed.angleDeg", .expected = "15..45" };
        if (!range(self.crossfeed.feedDb, -12, 0)) return .{ .field = "binaural.crossfeed.feedDb", .expected = "-12..0" };
        if (!range(self.crossfeed.lowpassHz, 400, 1500)) return .{ .field = "binaural.crossfeed.lowpassHz", .expected = "400..1500" };
        if (!range(self.crossfeed.itdUs, 0, 400)) return .{ .field = "binaural.crossfeed.itdUs", .expected = "0..400" };
        inline for (self.roomDimsM, 0..) |dim, index| {
            if (!range(dim, 2.5, 12)) return .{ .field = std.fmt.comptimePrint("binaural.roomDimsM.{d}", .{index}), .expected = "2.5..12" };
        }
        const room_volume = self.roomDimsM[0] * self.roomDimsM[1] * self.roomDimsM[2];
        if (!range(room_volume, 30, 250)) return .{ .field = "binaural.roomDimsM", .expected = "volume 30..250 m3" };
        if (self.mode == .brir and self.brirFile == null) return .{ .err = error.BinauralBrirRequired, .field = "binaural.brirFile", .expected = "Local absolute .wav or .sofa BRIR file" };
        if (self.decayTrimS) |seconds| {
            if (!std.math.isFinite(seconds) or seconds < 0) return .{ .field = "binaural.decayTrimS", .expected = "Finite nonnegative seconds or null" };
            if (self.brirFile == null) return .{ .field = "binaural.decayTrimS", .expected = "A multichannel BRIR WAV or room SOFA file" };
        }
        if (self.lowLatencyMode == .jit and !self.headTracking.enabled)
            return .{ .field = "binaural.lowLatencyMode", .expected = "auto | standard when headTracking.enabled is false" };
        if (self.headTracking.validationIssue()) |issue| return issue;
        if (self.sofaLibrary.len > 256) return .{ .field = "binaural.sofaLibrary", .expected = "at most 256 entries" };
        for (self.sofaLibrary, 0..) |entry, index| {
            if (entry.validationIssue(index)) |issue| return issue;
        }
        if (self.sofaFile) |file| if (!validProfilePath(file, ".sofa")) return .{ .err = error.InvalidDesktopPlaybackPath, .field = "binaural.sofaFile", .expected = "Local absolute path to a .sofa file" };
        if (self.brirFile) |file| if (!validProfilePath(file, ".wav") and !validProfilePath(file, ".sofa")) return .{ .err = error.InvalidDesktopPlaybackPath, .field = "binaural.brirFile", .expected = "Local absolute .wav or .sofa BRIR file" };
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
    /// Extended live ABI used when external tracking is enabled. The v1/v2
    /// prefix remains byte-for-byte compatible with `Native`.
    pub fn nativeV3(self: Settings) NativeV3 {
        var base = self.native();
        if (!self.headTracking.enabled) {
            // Keep the v2 prefix valid when this helper is used by callers
            // that do not negotiate timed tracking. The enclosing storage is
            // still NativeV3, but no consumer may inspect its extension.
            return .{ .base = base, .flags = 0, .prediction_us = 0 };
        }
        base.size = @sizeOf(NativeV3);
        base.version = 3;
        return .{ .base = base, .flags = 1, .prediction_us = 15_000 };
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
pub const NativeV3 = extern struct {
    base: Native,
    flags: u32 = 0,
    prediction_us: u32 = 0,
};
/// Inner headphone ABI only. The coordinated output envelope keeps its
/// independent version number and points to the same prefix as before.
pub const NativeV4 = extern struct {
    base: NativeV3,
    decay_trim_s: f32 = 0,
    reserved: u32 = 0,

    pub fn init(prefix: NativeV3, trim: ?f32) NativeV4 {
        var cfg = NativeV4{ .base = prefix };
        if (trim) |seconds| {
            cfg.base.base.size = @sizeOf(NativeV4);
            cfg.base.base.version = 4;
            cfg.decay_trim_s = seconds;
        }
        return cfg;
    }
};
pub const TlvEntry = extern struct {
    tag: u32,
    len: u32,
    payload: ?[*]const u8,
};
pub const TlvTags = struct {
    pub const base_config_v4: u32 = 0x80000001;
    pub const binaspect_enabled: u32 = 0x00000002;
    pub const hptf_compensation_policy: u32 = 0x80000003;
    pub const low_latency_mode: u32 = 0x80000004;
    pub const drr_fr_comp: u32 = 0x80000005;
    pub const preference_tilt: u32 = 0x80000006;
};

/// Build optional extension entries without changing the frozen Native ABI.
pub fn buildExtensionEntries(settings: Settings, calibration: ?HeadphoneCalibration, values: []u32, entries: []TlvEntry) !usize {
    return buildStartupExtensionEntries(settings, calibration, 0x1fff, values, entries);
}

pub fn buildStartupExtensionEntries(settings: Settings, calibration: ?HeadphoneCalibration, capabilities: u32, values: []u32, entries: []TlvEntry) !usize {
    if ((capabilities & (1 << 7)) == 0) return 0;
    var count: usize = 0;
    if ((capabilities & (1 << 10)) != 0) {
        if (values.len <= count or entries.len <= count) return error.BufferTooSmall;
        values[count] = @intFromEnum(settings.lowLatencyMode);
        entries[count] = .{ .tag = TlvTags.low_latency_mode, .len = @sizeOf(u32), .payload = std.mem.asBytes(&values[count]) };
        count += 1;
    }
    if ((capabilities & (1 << 8)) != 0) {
        if (values.len <= count or entries.len <= count) return error.BufferTooSmall;
        values[count] = @intFromEnum(if (calibration) |value| value.compensationPolicy else HptfCompensationPolicy.auto);
        entries[count] = .{ .tag = TlvTags.hptf_compensation_policy, .len = @sizeOf(u32), .payload = std.mem.asBytes(&values[count]) };
        count += 1;
    }
    if ((capabilities & ((1 << 9) | (1 << 11))) != 0) {
        if (values.len <= count or entries.len <= count) return error.BufferTooSmall;
        values[count] = 1;
        entries[count] = .{ .tag = TlvTags.binaspect_enabled, .len = @sizeOf(u32), .payload = std.mem.asBytes(&values[count]) };
        count += 1;
    }
    if ((capabilities & (1 << 12)) != 0) {
        if (values.len <= count or entries.len <= count) return error.BufferTooSmall;
        values[count] = @bitCast(settings.drrFrComp);
        entries[count] = .{ .tag = TlvTags.drr_fr_comp, .len = @sizeOf(u32), .payload = std.mem.asBytes(&values[count]) };
        count += 1;
        if (values.len <= count or entries.len <= count) return error.BufferTooSmall;
        values[count] = @bitCast(settings.preferenceTiltDbPerOct);
        entries[count] = .{ .tag = TlvTags.preference_tilt, .len = @sizeOf(u32), .payload = std.mem.asBytes(&values[count]) };
        count += 1;
    }
    return count;
}
/// timestamp_ns uses QueryPerformanceCounter ticks converted to nanoseconds,
/// in the same monotonic clock domain as Croksor's qpc_ns().
pub const HeadPose = extern struct { quat_xyzw: [4]f32, pos_xyz_m: [3]f32, timestamp_ns: u64, flags: u32 };
pub const Metrics = extern struct { direct: u32, overflow: u32, beds: u32, fading: u32, age_us: u64, ild_db: f32, ic: f32, mode: u32 };

test "phase 3 calibration and SOFA library contracts preserve legacy defaults" {
    const testing = std.testing;
    const legacy = try std.json.parseFromSlice(std.json.Value, testing.allocator, "{}", .{});
    defer legacy.deinit();
    try testing.expect(Settings.jsonIssue(legacy.value) == null);
    try (Settings{}).validate();

    const model_without_fir = HeadphoneCalibration{ .source = .@"model-5128" };
    try testing.expectEqualStrings("outputProcessing.headphoneCalibration.firFile", model_without_fir.validationIssue().?.field);

    const bad_digest = HeadphoneCalibration{
        .source = .personal,
        .firFile = "C:/Merula/calibration.wav",
        .digest = "not-a-sha256",
    };
    try testing.expectEqualStrings("outputProcessing.headphoneCalibration.digest", bad_digest.validationIssue().?.field);

    const invalid_role = std.json.parseFromSlice(std.json.Value, testing.allocator, "{\"path\":\"C:/Merula/ears.sofa\",\"role\":\"invalid\"}", .{}) catch unreachable;
    defer invalid_role.deinit();
    try testing.expectEqualStrings("binaural.sofaLibrary.role", SofaLibraryEntry.jsonIssue(invalid_role.value, 0).?.field);

    var entries: [257]SofaLibraryEntry = undefined;
    for (&entries) |*entry| entry.* = .{ .path = "C:/Merula/ears.sofa", .role = .listener };
    const oversized = Settings{ .sofaLibrary = entries[0..] };
    try testing.expectEqualStrings("binaural.sofaLibrary", oversized.validationIssue(true).?.field);

    var valid_entries = [_]SofaLibraryEntry{.{ .path = "C:/Merula/ears.sofa", .role = .listener, .dataset = "custom" }};
    const valid = Settings{
        .sofaLibrary = valid_entries[0..],
    };
    try valid.validate();
}

test "drrFrComp defaults, validates boundaries, and rejects non-numeric JSON" {
    const testing = std.testing;
    try testing.expectEqual(@as(f32, 0), (Settings{}).drrFrComp);

    const legacy = try std.json.parseFromSlice(std.json.Value, testing.allocator, "{}", .{});
    defer legacy.deinit();
    try testing.expect(Settings.jsonIssue(legacy.value) == null);
    try (Settings{}).validate();

    for ([_]f32{ 0, 0.5, 1 }) |value| {
        try testing.expect((Settings{ .drrFrComp = value }).validationIssue(true) == null);
    }
    for ([_]f32{ -0.01, 1.01, std.math.nan(f32) }) |value| {
        const issue = (Settings{ .drrFrComp = value }).validationIssue(true) orelse unreachable;
        try testing.expectEqualStrings("binaural.drrFrComp", issue.field);
    }

    const string_value = try std.json.parseFromSlice(std.json.Value, testing.allocator, "{\"drrFrComp\":\"0.5\"}", .{});
    defer string_value.deinit();
    try testing.expectEqualStrings("binaural.drrFrComp", Settings.jsonIssue(string_value.value).?.field);
    const bool_value = try std.json.parseFromSlice(std.json.Value, testing.allocator, "{\"drrFrComp\":true}", .{});
    defer bool_value.deinit();
    try testing.expectEqualStrings("binaural.drrFrComp", Settings.jsonIssue(bool_value.value).?.field);
}

test "preference tilt defaults, validates boundaries, and preserves legacy JSON" {
    const testing = std.testing;
    try testing.expectEqual(@as(f32, 0), (Settings{}).preferenceTiltDbPerOct);

    const legacy = try std.json.parseFromSlice(std.json.Value, testing.allocator, "{}", .{});
    defer legacy.deinit();
    try testing.expect(Settings.jsonIssue(legacy.value) == null);
    try (Settings{}).validate();

    for ([_]f32{ -1.2, 0, 0.6 }) |value| {
        try testing.expect((Settings{ .preferenceTiltDbPerOct = value }).validationIssue(true) == null);
    }
    for ([_]f32{ -1.21, 0.61, std.math.nan(f32), std.math.inf(f32), -std.math.inf(f32) }) |value| {
        const issue = (Settings{ .preferenceTiltDbPerOct = value }).validationIssue(true) orelse unreachable;
        try testing.expectEqualStrings("binaural.preferenceTiltDbPerOct", issue.field);
    }

    const string_value = try std.json.parseFromSlice(std.json.Value, testing.allocator, "{\"preferenceTiltDbPerOct\":\"0.2\"}", .{});
    defer string_value.deinit();
    try testing.expectEqualStrings("binaural.preferenceTiltDbPerOct", Settings.jsonIssue(string_value.value).?.field);
    const bool_value = try std.json.parseFromSlice(std.json.Value, testing.allocator, "{\"preferenceTiltDbPerOct\":true}", .{});
    defer bool_value.deinit();
    try testing.expectEqualStrings("binaural.preferenceTiltDbPerOct", Settings.jsonIssue(bool_value.value).?.field);
}

test "jit low latency requires head tracking" {
    const invalid = Settings{ .lowLatencyMode = .jit };
    try std.testing.expectEqualStrings("binaural.lowLatencyMode", invalid.validationIssue(true).?.field);
    const valid = Settings{ .lowLatencyMode = .jit, .headTracking = .{ .enabled = true, .source = .opentrack } };
    try std.testing.expect(valid.validationIssue(true) == null);
}

test "room dimensions enforce native per-axis and volume domain" {
    const testing = std.testing;
    const axis_too_small = Settings{ .roomDimsM = .{ 1, 5, 2.8 } };
    try testing.expectEqualStrings("binaural.roomDimsM.0", axis_too_small.validationIssue(true).?.field);
    const axis_too_large = Settings{ .roomDimsM = .{ 4.2, 12.01, 2.8 } };
    try testing.expectEqualStrings("binaural.roomDimsM.1", axis_too_large.validationIssue(true).?.field);
    const volume_too_small = Settings{ .roomDimsM = .{ 3, 3, 3 } };
    try testing.expectEqualStrings("binaural.roomDimsM", volume_too_small.validationIssue(true).?.field);
    const volume_too_large = Settings{ .roomDimsM = .{ 10, 10, 3 } };
    try testing.expectEqualStrings("binaural.roomDimsM", volume_too_large.validationIssue(true).?.field);
    const min_boundary = Settings{ .roomDimsM = .{ 2.5, 4, 3 } };
    try testing.expect(min_boundary.validationIssue(true) == null);
    const max_boundary = Settings{ .roomDimsM = .{ 10, 5, 5 } };
    try testing.expect(max_boundary.validationIssue(true) == null);
}

test "shared binaural validation parity fixtures match binaural.zig and playback.schema.json" {
    const testing = std.testing;
    const fixtures_json = @embedFile("binaural_validation_parity_fixtures.json");
    var fixtures = try std.json.parseFromSlice(std.json.Value, testing.allocator, fixtures_json, .{});
    defer fixtures.deinit();

    const cases = fixtures.value.object.get("cases").?.array.items;
    try testing.expect(cases.len > 0);
    for (cases) |item| {
        const obj = item.object;
        const valid = obj.get("valid").?.bool;
        const expected_field: ?[]const u8 = if (obj.get("expectedField")) |v| (if (v == .string) v.string else null) else null;
        const cfg = obj.get("config").?.object;

        var actual_field: ?[]const u8 = null;
        if (cfg.get("binaural")) |binaural_val| {
            if (binaural_val != .null) {
                if (Settings.jsonIssue(binaural_val)) |issue| {
                    actual_field = issue.field;
                } else {
                    var parsed_settings = try std.json.parseFromValue(Settings, testing.allocator, binaural_val, .{});
                    defer parsed_settings.deinit();
                    if (parsed_settings.value.validationIssue(true)) |issue| {
                        actual_field = issue.field;
                    }
                }
            }
        }
        if (actual_field == null) {
            if (cfg.get("outputProcessing")) |processing_val| {
                if (processing_val == .object) {
                    if (processing_val.object.get("headphoneCalibration")) |cal_val| {
                        if (HeadphoneCalibration.jsonIssue(cal_val)) |issue| {
                            actual_field = issue.field;
                        } else {
                            var parsed_cal = try std.json.parseFromValue(HeadphoneCalibration, testing.allocator, cal_val, .{});
                            defer parsed_cal.deinit();
                            if (parsed_cal.value.validationIssue()) |issue| {
                                actual_field = issue.field;
                            }
                        }
                    }
                }
            }
        }

        if (valid) {
            try testing.expect(actual_field == null);
        } else {
            try testing.expect(actual_field != null);
            try testing.expectEqualStrings(expected_field.?, actual_field.?);
        }
    }

    const schema_json = @embedFile("playback.schema.json");
    var schema = try std.json.parseFromSlice(std.json.Value, testing.allocator, schema_json, .{});
    defer schema.deinit();
    const defs = schema.value.object.get("$defs").?.object;
    const cal_props = defs.get("headphoneCalibration").?.object.get("properties").?.object;
    try testing.expectEqualStrings("#/$defs/localProfilePath", cal_props.get("firFile").?.object.get("$ref").?.string);
    const ref_schema = cal_props.get("reference").?.object;
    try testing.expectEqual(@as(i64, 1), ref_schema.get("minLength").?.integer);
    try testing.expectEqual(@as(i64, 128), ref_schema.get("maxLength").?.integer);

    const binaural_schema = schema.value.object.get("properties").?.object.get("binaural").?.object;
    const jit_rule = binaural_schema.get("allOf").?.array.items[0].object;
    try testing.expectEqualStrings("jit", jit_rule.get("if").?.object.get("properties").?.object.get("lowLatencyMode").?.object.get("const").?.string);
    try testing.expect(jit_rule.get("then").?.object.get("properties").?.object.get("headTracking").?.object.get("properties").?.object.get("enabled").?.object.get("const").?.bool);
    const sofa_lib = binaural_schema.get("properties").?.object.get("sofaLibrary").?.object;
    try testing.expectEqual(@as(i64, 256), sofa_lib.get("maxItems").?.integer);
}
