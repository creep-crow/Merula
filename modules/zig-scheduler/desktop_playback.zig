// Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Shared immutable per-session playback settings; also used by FSA/CLI clients.
const std = @import("std");
const Document = @import("config_document.zig");
const processing = @import("output_processing.zig");
const layout = @import("output_layout.zig");
const module_guard = @import("module_guard.zig");
// Resolve the ceiling only after selecting the renderer. Omitted fields on a
// partially edited limiter must behave like an entirely omitted limiter.
pub const Limiter = struct { enabled: bool = true, ceiling: ?f64 = null, releaseMs: f64 = 50, lookaheadFrames: u32 = 48 };
pub const binaural_limiter_ceiling: f64 = 0.8912509381337456; // -1 dBTP
pub const LoudnessLevel = extern struct { splDb: f64, lowDb: f64, highDb: f64 };
pub const Loudness = struct {
    referenceSplDb: f64,
    levels: []const LoudnessLevel,

    fn validate(self: Loudness) !void {
        if (!std.math.isFinite(self.referenceSplDb) or self.referenceSplDb < 20 or self.referenceSplDb > 100 or
            self.levels.len < 2 or self.levels.len > 16) return error.InvalidLoudnessProfile;
        var prior: f64 = 19;
        for (self.levels) |level| {
            if (!std.math.isFinite(level.splDb) or level.splDb <= prior or level.splDb < 20 or
                !std.math.isFinite(level.lowDb) or level.lowDb < 0 or level.lowDb > 4 or
                !std.math.isFinite(level.highDb) or level.highDb < 0 or level.highDb > 1)
                return error.InvalidLoudnessProfile;
            prior = level.splDb;
        }
        const reference = self.levels[self.levels.len - 1];
        if (reference.splDb != self.referenceSplDb or reference.lowDb != 0 or reference.highDb != 0)
            return error.InvalidLoudnessProfile;
    }
};
pub const EqBand = struct {
    enabled: bool = true,
    type: []const u8 = "PK",
    frequencyHz: f64 = 1000,
    gainDb: f64 = 0,
    q: f64 = 1.41,

    pub fn toNative(self: EqBand) !processing.EqBand {
        const filter_type = processing.EqFilterType.fromName(self.type) orelse return error.InvalidOutputConfig;
        const band = processing.EqBand{
            .enabled = @intFromBool(self.enabled),
            .filter_type = @intFromEnum(filter_type),
            .frequency_hz = self.frequencyHz,
            .gain_db = self.gainDb,
            .q = self.q,
        };
        try band.validate();
        return band;
    }
};

pub fn SpeakerChannelMap(comptime T: type) type {
    return struct {
        L: ?T = null,
        R: ?T = null,
        C: ?T = null,
        LFE: ?T = null,
        Ls: ?T = null,
        Rs: ?T = null,
        Lrs: ?T = null,
        Rrs: ?T = null,
        Ltf: ?T = null,
        Rtf: ?T = null,
        Ltr: ?T = null,
        Rtr: ?T = null,
        Lw: ?T = null,
        Rw: ?T = null,
        Ltm: ?T = null,
        Rtm: ?T = null,

        const Self = @This();

        pub fn get(self: Self, label: []const u8) ?T {
            inline for (std.meta.fields(Self)) |field| {
                if (std.mem.eql(u8, label, field.name)) return @field(self, field.name);
            }
            return null;
        }

        pub fn values(self: Self) [std.meta.fields(Self).len]?T {
            var all: [std.meta.fields(Self).len]?T = undefined;
            inline for (std.meta.fields(Self), 0..) |field, i| {
                all[i] = @field(self, field.name);
            }
            return all;
        }

        pub usingnamespace if (T == []const EqBand) struct {
            pub fn validate(self: Self) !void {
                for (self.values()) |maybe_bands| {
                    if (maybe_bands) |bands| {
                        if (bands.len > processing.max_eq_bands) return error.InvalidOutputConfig;
                        for (bands) |band| _ = try band.toNative();
                    }
                }
            }
        } else if (T == []const u8) struct {
            pub fn hasAnyFile(self: Self) bool {
                for (self.values()) |maybe_path| {
                    if (maybe_path) |path| if (path.len != 0) return true;
                }
                return false;
            }

            pub fn validate(self: Self) !void {
                for (self.values()) |maybe_path| {
                    if (maybe_path) |path| {
                        if (path.len != 0) try module_guard.validateSafeDrivePath(path);
                    }
                }
            }
        } else struct {};
    };
}

pub const speaker_channel_names: [std.meta.fields(SpeakerChannelMap(void)).len][]const u8 = blk: {
    const fields = std.meta.fields(SpeakerChannelMap(void));
    var names: [fields.len][]const u8 = undefined;
    for (fields, 0..) |field, i| names[i] = field.name;
    break :blk names;
};

pub const EqChannelBands = SpeakerChannelMap([]const EqBand);

pub const EqConfig = struct {
    enabled: bool = false,
    preampDb: f64 = 0,
    globalBands: ?[]const EqBand = null,
    channelBands: ?EqChannelBands = null,

    pub fn validate(self: EqConfig) !void {
        if (!std.math.isFinite(self.preampDb) or self.preampDb < -24 or self.preampDb > 24)
            return error.InvalidOutputConfig;
        if (self.globalBands) |bands| {
            if (bands.len > processing.max_eq_bands) return error.InvalidOutputConfig;
            for (bands) |band| _ = try band.toNative();
        }
        if (self.channelBands) |channels| try channels.validate();
    }
};

pub const ConvolutionChannelFiles = SpeakerChannelMap([]const u8);

pub const ConvolutionConfig = struct {
    enabled: bool = false,
    gainDb: f64 = 0,
    globalFile: ?[]const u8 = null,
    channelFiles: ?ConvolutionChannelFiles = null,

    pub fn hasAnyFile(self: ConvolutionConfig) bool {
        if (self.globalFile) |path| if (path.len != 0) return true;
        if (self.channelFiles) |channels| if (channels.hasAnyFile()) return true;
        return false;
    }

    pub fn validate(self: ConvolutionConfig) !void {
        if (!std.math.isFinite(self.gainDb) or self.gainDb < -24 or self.gainDb > 24)
            return error.InvalidOutputConfig;
        if (self.globalFile) |path| {
            if (path.len != 0) try module_guard.validateSafeDrivePath(path);
        }
        if (self.channelFiles) |channels| try channels.validate();
    }
};

pub const OutputProcessing = struct {
    /// Per-output headphone calibration. This stays outside binaural profile selection.
    headphoneCalibration: ?@import("binaural.zig").HeadphoneCalibration = null,
    bypass: bool = false,
    // Always renderer-standard order, before device routing; source is 48 kHz.
    trim: ?[]const f64 = null,
    delayFrames: ?[]const u32 = null,
    mute: ?[]const bool = null,
    invert: ?[]const bool = null,
    limiter: Limiter = .{},
    loudness: ?Loudness = null,
    eq: ?EqConfig = null,
    convolution: ?ConvolutionConfig = null,
};
pub const PositionMapping = struct { mode: []const u8 = "scaled", reference: f64 = 1 };
pub const Routing = struct { sourceChannelIndices: ?[]const u32 = null, physicalChannels: ?[]const u32 = null };
pub const RoarCustomLayout = struct { version: u32 = 1, measurementFile: ?[]const u8 = null };
pub const Recording = struct { pcm: bool = false, telemetrySnapshots: bool = false, rawStreamStats: bool = false };
pub const Wasapi = struct { dllPath: []const u8 = "", endpointId: []const u8, mode: []const u8 = "shared", periodFrames: u32 = 480 };
pub const BrowserIdentity = struct { enabled: bool = false, nodeExe: []const u8 = "", agentScript: []const u8 = "", backendExe: []const u8 = "", identityFile: []const u8 = "", devtoolsUrl: []const u8 = "http://127.0.0.1:9229", devtoolsActivePortFile: ?[]const u8 = null, metadataPort: u16 = 8884, extensionId: []const u8 = "", leaseMs: u32 = 500, sourceTabId: u32 = 0 };
pub const PcmCapture = struct {
    enabled: bool = false,
    captureDll: []const u8 = "",
    ingressDll: []const u8 = "",
    inputEndpointId: []const u8 = "",
    sourcePid: u32 = 0,
    routeToOutput: bool = false,
    browserIdentity: ?BrowserIdentity = null,
    stereoGainDb: f64 = 0,
    allowPaddedStereo: bool = true,

    pub fn validateGain(db: f64) !void {
        if (!std.math.isFinite(db) or db < -60 or db > 0) return error.InvalidStereoGainDb;
    }

    pub fn linearGain(db: f64) !f32 {
        try validateGain(db);
        return @floatCast(std.math.pow(f64, 10, db / 20));
    }
};
pub const MediaFoundation = struct { enabled: bool = false };
pub const Upmix = struct {
    enabled: bool = false,
    dllPath: ?[]const u8 = null,
    cpuFallbackDll: ?[]const u8 = null,
    modelPath: ?[]const u8 = null,
    freeSurroundDll: ?[]const u8 = null,
};
pub const Lsac = struct {
    enabled: bool = false,
    filterFile: ?[]const u8 = null,
    virtualBass: ?NotebookBass = null,
    loudness: ?Loudness = null,
    gain: ?f64 = null,
    limiter: ?Limiter = null,
    trim: ?[]const f64 = null,
    delayFrames: ?[]const u32 = null,
    mute: ?[]const bool = null,
    invert: ?[]const bool = null,
};
pub const NotebookBass = struct { enabled: bool = false, amount: f64 = 0.18, highpassHz: f64 = 130 };
// Backend identity and backend-specific mode are separate. Legacy `olr` is
// accepted only as shorthand for ROAR's OLR mode, never as another backend.
pub const Selection = struct { backend: []const u8, mode: ?[]const u8 };
pub fn select(renderer: []const u8, mode: ?[]const u8) !Selection {
    if (std.mem.eql(u8, renderer, "roar") or std.mem.eql(u8, renderer, "olr")) {
        if (mode) |value| if (!std.mem.eql(u8, value, "olr")) return error.InvalidRendererMode;
        return .{ .backend = "roar", .mode = "olr" };
    }
    if (std.mem.eql(u8, renderer, "binaural")) {
        if (mode != null) return error.InvalidRendererMode;
        return .{ .backend = "binaural", .mode = null };
    }
    if (std.mem.eql(u8, renderer, "lira")) {
        if (mode != null) return error.InvalidRendererMode;
        return .{ .backend = "lira", .mode = null };
    }
    return error.InvalidDesktopPlayback;
}
pub const UnifiedSlotProfile = enum(u32) { standard = 0, dtsxHtCompact = 1 };
pub const UnifiedPrimaryPolicy = enum { legacy, objectCount };

pub const Config = struct {
    outputBackend: []const u8 = "asio",
    sourcePolicy: []const u8 = "fixed",
    unifiedSlotProfile: UnifiedSlotProfile = .standard,
    unifiedPrimaryPolicy: UnifiedPrimaryPolicy = .legacy,
    aoip: ?@import("aoip_config.zig").File = null,
    wasapi: ?Wasapi = null,
    pcmCapture: ?PcmCapture = null,
    mediaFoundation: ?MediaFoundation = null,
    wasapiUpmix: ?Upmix = null,
    lsac: ?Lsac = null,
    binaural: ?@import("binaural.zig").Settings = null,
    browserIdentity: ?BrowserIdentity = null,
    recording: Recording = .{},
    outputLayout: []const u8 = "7.1.4",
    preservedOutputLayout: ?[]const u8 = null,
    roarCustomLayout: ?RoarCustomLayout = null,
    renderer: []const u8 = "roar",
    mode: ?[]const u8 = null,
    bridgeDll: []const u8 = "",
    notebookFilterFile: ?[]const u8 = null,
    notebookVirtualBass: ?NotebookBass = null,
    rendererDll: []const u8 = "",
    asioDll: []const u8 = "",
    driver: []const u8 = "",
    sourceStream: u32 = 0,
    channelOrder: []const u8 = "olr",
    sampleRate: f64 = 48000,
    bufferFrames: u32 = 0,
    master: f64 = 1,
    outputProcessing: ?OutputProcessing = null,
    positionMapping: ?PositionMapping = null,
    routing: ?Routing = null,
    clockSync: bool = true,
    prebufferFrames: u32 = 0,
    // Deprecated compatibility fields: no-input output is always resident.
    startupTimeoutMs: u32 = 0,
    rebufferTimeoutMs: u32 = 0,
    maxRebuffers: u32 = 0,
    drainTimeoutMs: u32 = 5000,
    pub fn browserBinding(self: Config) ?BrowserIdentity {
        return self.browserIdentity orelse if (self.pcmCapture) |capture| capture.browserIdentity else null;
    }
    pub fn pcmStereoGainDb(self: Config) ?f64 {
        const pcm = self.pcmCapture orelse return null;
        return if (pcm.enabled) pcm.stereoGainDb else null;
    }
    pub fn binauralEnabled(self: Config) bool {
        return std.mem.eql(u8, self.renderer, "binaural");
    }
    pub fn followsSystemMix(self: Config) bool {
        const sink = self.wasapi orelse return false;
        return std.mem.eql(u8, self.outputBackend, "wasapi") and
            std.mem.eql(u8, sink.mode, "shared") and self.sampleRate == 48000;
    }
    pub fn requestedDeviceSampleRate(self: Config) ?f64 {
        return if (self.followsSystemMix()) null else self.sampleRate;
    }
    pub fn deviceRatePolicy(self: Config) []const u8 {
        return if (self.followsSystemMix()) "system-mix" else "exact";
    }
    pub fn isStereoDevice(self: Config) bool {
        return self.lsacEnabled() or self.binauralEnabled();
    }
    pub fn lsacEnabled(self: Config) bool {
        return if (self.lsac) |adapter| adapter.enabled else self.notebookFilterFile != null;
    }
    pub fn filterFile(self: Config) ?[]const u8 {
        if (!self.lsacEnabled()) return null;
        return if (self.lsac) |adapter| adapter.filterFile else self.notebookFilterFile;
    }
    /// Runtime preflight only. Parsing, editing and saving profiles stay offline.
    pub fn checkLsacFilter(self: Config) !void {
        if (self.filterFile()) |path| try @import("lsac_filter.zig").check(path);
    }
    pub fn virtualBass(self: Config) ?NotebookBass {
        if (!self.lsacEnabled()) return null;
        return if (self.lsac) |adapter| adapter.virtualBass else self.notebookVirtualBass;
    }
    pub fn preset(self: Config) !layout.presets.Preset {
        if (std.mem.eql(u8, self.outputLayout, "roar-custom-6dof")) return error.ReservedCustomLayoutNotReady;
        // Legacy stereo profiles described the device output, not the renderer.
        if (self.lsac == null and self.notebookFilterFile != null and std.mem.eql(u8, self.outputLayout, "2.0"))
            return layout.presets.get("7.1.4").?;
        return layout.presets.get(self.outputLayout) orelse error.UnsupportedOutputLayout;
    }
    pub fn deviceLayout(self: Config) []const u8 {
        return if (self.isStereoDevice()) "2.0" else self.outputLayout;
    }
    pub fn channelCount(self: Config) usize {
        return if (self.isStereoDevice()) 2 else (self.preset() catch unreachable).labels.len;
    }
    pub fn processingConfig(self: Config) processing.Config {
        const supplied = self.outputProcessing orelse OutputProcessing{};
        const lsac_enabled = self.lsacEnabled();
        const adapter = if (lsac_enabled) self.lsac else null;
        const gain = if (adapter) |profile| profile.gain orelse self.master else self.master;
        const limiter = if (adapter) |profile| profile.limiter orelse supplied.limiter else supplied.limiter;
        const count = self.channelCount();
        const ceiling = limiter.ceiling orelse if (self.binauralEnabled()) binaural_limiter_ceiling else @as(f64, 0.99);
        var result = processing.Config{ .channels = @intCast(count), .bypass = supplied.bypass, .master = gain, .limiter = limiter.enabled, .ceiling = ceiling, .release_ms = limiter.releaseMs, .lookahead_frames = limiter.lookaheadFrames };
        if (lsac_enabled) {
            const trim = if (adapter) |profile| profile.trim else null;
            const delay_frames = if (adapter) |profile| profile.delayFrames else null;
            const mute = if (adapter) |profile| profile.mute else null;
            const invert = if (adapter) |profile| profile.invert else null;
            if (trim) |values| {
                @memcpy(result.trim[0..count], values);
            } else if (supplied.trim) |values| {
                if (values.len == count) @memcpy(result.trim[0..count], values);
            }
            if (delay_frames) |values| {
                @memcpy(result.delay_frames[0..count], values);
            } else if (supplied.delayFrames) |values| {
                if (values.len == count) @memcpy(result.delay_frames[0..count], values);
            }
            if (mute) |values| {
                @memcpy(result.mute[0..count], values);
            } else if (supplied.mute) |values| {
                if (values.len == count) @memcpy(result.mute[0..count], values);
            }
            if (invert) |values| {
                @memcpy(result.invert[0..count], values);
            } else if (supplied.invert) |values| {
                if (values.len == count) @memcpy(result.invert[0..count], values);
            }
        } else {
            if (supplied.trim) |values| @memcpy(result.trim[0..count], values);
            if (supplied.delayFrames) |values| @memcpy(result.delay_frames[0..count], values);
            if (supplied.mute) |values| @memcpy(result.mute[0..count], values);
            if (supplied.invert) |values| @memcpy(result.invert[0..count], values);
        }
        if (supplied.eq) |eq| {
            result.eq_enabled = eq.enabled;
            result.eq_preamp_db = eq.preampDb;
            if (eq.globalBands) |bands| {
                const n = @min(bands.len, processing.max_eq_bands);
                result.eq_global_count = @intCast(n);
                for (bands[0..n], 0..) |band, i| {
                    result.eq_global_bands[i] = band.toNative() catch .{
                        .enabled = @intFromBool(band.enabled),
                        .filter_type = @intFromEnum(processing.EqFilterType.fromName(band.type) orelse .pk),
                        .frequency_hz = band.frequencyHz,
                        .gain_db = band.gainDb,
                        .q = band.q,
                    };
                }
            }
            if (eq.channelBands) |channel_bands| {
                const stereo = [_][]const u8{ "L", "R" };
                const device_labels = if (self.isStereoDevice()) &stereo else (self.preset() catch unreachable).labels;
                for (0..count) |ch| {
                    if (channel_bands.get(device_labels[ch])) |bands| {
                        const n = @min(bands.len, processing.max_eq_bands);
                        result.eq_channel_counts[ch] = @intCast(n);
                        for (bands[0..n], 0..) |band, i| {
                            result.eq_channel_bands[ch][i] = band.toNative() catch .{
                                .enabled = @intFromBool(band.enabled),
                                .filter_type = @intFromEnum(processing.EqFilterType.fromName(band.type) orelse .pk),
                                .frequency_hz = band.frequencyHz,
                                .gain_db = band.gainDb,
                                .q = band.q,
                            };
                        }
                    }
                }
            }
        }
        if (!lsac_enabled) {
            if (supplied.convolution) |conv| {
                result.conv_enabled = conv.enabled and conv.hasAnyFile();
            }
        }
        return result;
    }
    pub fn loudness(self: Config) ?Loudness {
        if (self.binauralEnabled()) return if (self.outputProcessing) |op| op.loudness else null;
        if (!self.lsacEnabled()) return null;
        return if (self.lsac) |adapter| adapter.loudness else if (self.outputProcessing) |output| output.loudness else null;
    }
    pub fn sources(self: Config) ![]const u32 {
        const count = self.channelCount();
        const wasapi = std.mem.eql(u8, self.outputBackend, "wasapi");
        if (std.mem.eql(u8, self.outputBackend, "aoip") or (wasapi and !self.binauralEnabled())) return layout.identity[0..count];
        if (std.mem.eql(u8, self.channelOrder, "custom")) {
            const route = self.routing orelse return error.CustomRoutingRequired;
            const indices = route.sourceChannelIndices orelse return error.CustomRoutingRequired;
            if (indices.len != count) return error.InvalidSourceChannelCount;
            for (indices) |index| if (index >= count) return error.InvalidSourceChannel;
            // A saved ASIO map must still fit the stereo profile. WASAPI has
            // fixed L/R routing and does not consume that map.
            return if (wasapi) layout.identity[0..count] else indices;
        }
        if (self.routing) |route| if (route.sourceChannelIndices != null) return error.CustomRoutingNeedsCustomOrder;
        if (std.mem.eql(u8, self.channelOrder, "olr")) return layout.identity[0..count];
        if (std.mem.eql(u8, self.channelOrder, "dvs-speakers")) {
            if (!std.mem.eql(u8, self.outputLayout, "7.1.4")) return error.DvsOrderRequires714;
            return &layout.dvs_sources;
        }
        return error.UnknownOutputOrder;
    }
    pub fn physical(self: Config) ![]const u32 {
        const count = self.channelCount();
        const wasapi = std.mem.eql(u8, self.outputBackend, "wasapi");
        if (std.mem.eql(u8, self.outputBackend, "aoip") or (wasapi and !self.binauralEnabled())) return layout.identity[0..count];
        const indices = if (self.routing) |route| route.physicalChannels orelse layout.identity[0..count] else layout.identity[0..count];
        if (indices.len != count) return error.InvalidPhysicalChannelCount;
        for (indices, 0..) |index, i| {
            if (index > 255) return error.InvalidPhysicalChannel;
            for (indices[0..i]) |previous| if (previous == index) return error.DuplicatePhysicalChannel;
        }
        return if (wasapi) layout.identity[0..count] else indices;
    }
    pub const LiveDspTarget = struct {
        channels: u32,
        labels: [16][]const u8 = [_][]const u8{""} ** 16,
        convolution_supported: bool,
    };
    pub fn liveDspTarget(self: Config) !LiveDspTarget {
        const stereo = [_][]const u8{ "L", "R" };
        const definition = try self.preset();
        const device_labels: []const []const u8 = if (self.isStereoDevice()) &stereo else definition.labels;
        var target = LiveDspTarget{
            .channels = @intCast(device_labels.len),
            .convolution_supported = !self.lsacEnabled(),
        };
        @memcpy(target.labels[0..device_labels.len], device_labels);
        return target;
    }
    pub fn labels(self: Config) ![16][]const u8 {
        var result: [16][]const u8 = [_][]const u8{""} ** 16;
        const definition = try self.preset();
        const stereo = [_][]const u8{ "L", "R" };
        const labels_for_device = if (self.isStereoDevice()) &stereo else definition.labels;
        for (try self.sources(), 0..) |source, i| result[i] = labels_for_device[source];
        return result;
    }
    /// Apply existing controls only; no driver operation or scheduling here.
    pub fn applyOutput(self: Config, target: anytype) !void {
        const source = try self.sources();
        const physical_channels = try self.physical();
        target.source_channels = @intCast(self.channelCount());
        target.output_channels = @intCast(self.channelCount());
        for (0..self.channelCount()) |i| {
            target.sources[i] = source[i];
            target.physical[i] = @intCast(physical_channels[i]);
        }
        target.sample_rate = self.sampleRate;
        target.buffer_frames = @intCast(self.bufferFrames);
        target.processing = self.processingConfig();
        target.clock_sync = self.clockSync;
        target.prebuffer_frames = self.prebufferFrames;
        target.startup_timeout_ms = 0;
        target.rebuffer_timeout_ms = 0;
        target.max_rebuffers = 0;
        target.drain_timeout_ms = self.drainTimeoutMs;
    }
    pub fn validateSpatialFormat(self: Config, active_format: ?[]const u8) !void {
        if (self.unifiedSlotProfile == .dtsxHtCompact and
            !std.mem.eql(u8, active_format orelse "", "DTSXForHomeTheater"))
            return error.CompactSlotsRequireActiveDtsxHt;
    }

    /// Saved Unified profiles follow the session endpoint. Resolve it before
    /// loading capture or output modules.
    pub fn resolvePcmInput(self: *Config, allocator: std.mem.Allocator, endpoint: []const u8) !void {
        if (std.mem.eql(u8, self.sourcePolicy, "unified")) {
            if (self.pcmCapture) |*capture| {
                if (capture.enabled) {
                    if (!validRenderEndpoint(endpoint)) return error.InvalidPcmInputEndpoint;
                    capture.inputEndpointId = try allocator.dupe(u8, endpoint);
                }
            }
        }
        try self.validateRuntime();
    }

    pub fn validateRuntime(self: Config) !void {
        try self.validate();
        if (self.pcmCapture) |capture| {
            if (capture.enabled) {
                if (!validRenderEndpoint(capture.inputEndpointId)) return error.InvalidPcmInputEndpoint;
                if (self.wasapi) |sink| {
                    if (std.mem.eql(u8, self.outputBackend, "wasapi") and std.ascii.eqlIgnoreCase(sink.endpointId, capture.inputEndpointId))
                        return error.PcmInputEqualsOutput;
                }
            }
        }
    }

    pub fn invalidStereoDspField(self: Config) ?[]const u8 {
        const dsp = self.outputProcessing orelse return null;
        inline for (comptime std.meta.fieldNames(EqChannelBands)) |name| {
            if (comptime !std.mem.eql(u8, name, "L") and !std.mem.eql(u8, name, "R")) {
                if (dsp.eq) |eq| if (eq.channelBands) |bands| if (@field(bands, name) != null)
                    return "outputProcessing.eq.channelBands." ++ name;
                if (dsp.convolution) |conv| if (conv.channelFiles) |files| if (@field(files, name) != null)
                    return "outputProcessing.convolution.channelFiles." ++ name;
            }
        }
        return null;
    }

    /// LSAC uses two device channels. Modern profiles may also keep a complete
    /// inactive speaker calibration in outputProcessing for switching back to ASIO.
    pub fn invalidCalibrationField(self: Config) ?[]const u8 {
        const keys = .{ "trim", "delayFrames", "mute", "invert" };
        if (self.lsac) |adapter| {
            inline for (keys) |key| {
                if (@field(adapter, key)) |arr| if (arr.len != 2) return "lsac." ++ key ++ ".0";
            }
        }
        if (self.outputProcessing) |dsp| {
            const count = self.channelCount();
            const saved = if (self.lsac != null and self.lsacEnabled())
                layout.presets.get(self.preservedOutputLayout orelse self.outputLayout)
            else
                null;
            inline for (keys) |key| {
                if (@field(dsp, key)) |arr| {
                    if (arr.len != count and (saved == null or arr.len != saved.?.labels.len))
                        return "outputProcessing." ++ key ++ ".0";
                }
            }
        }
        return null;
    }

    pub fn validate(self: Config) !void {
        const network = std.mem.eql(u8, self.outputBackend, "aoip");
        const wasapi = std.mem.eql(u8, self.outputBackend, "wasapi");
        const unified = std.mem.eql(u8, self.sourcePolicy, "unified");
        if (!unified and (self.unifiedSlotProfile != .standard or self.unifiedPrimaryPolicy != .legacy))
            return error.UnifiedInputRequired;
        if (self.binauralEnabled() and (self.lsacEnabled() or self.notebookFilterFile != null or self.notebookVirtualBass != null))
            return error.BinauralConflictsWithLsac;
        const core = try self.preset();
        if (self.preservedOutputLayout) |saved_layout| {
            if (layout.presets.get(saved_layout) == null) return error.UnsupportedOutputLayout;
        }
        const renderer = try select(self.renderer, self.mode);
        if (self.outputProcessing) |op| if (op.headphoneCalibration) |calibration| {
            if (calibration.validationIssue()) |issue| return issue.err;
            if (!self.binauralEnabled() and calibration.source != .bypass) {
                return error.InvalidBinauralConfig;
            }
        };
        if (self.binauralEnabled()) {
            // The 7.1.4 preset identifies the compatible core, not an ingress
            // channel cap. Native spatial packets can carry the full 8.1.4.4 bed.
            if (network or core.code != 714 or std.mem.eql(u8, self.channelOrder, "dvs-speakers")) return error.BinauralRequiresStereo;
            if (self.sampleRate != 44100 and self.sampleRate != 48000 and self.sampleRate != 88200 and self.sampleRate != 96000 and self.sampleRate != 176400 and self.sampleRate != 192000)
                return error.InvalidBinauralSampleRate;
            if (!unified and !std.mem.eql(u8, self.sourcePolicy, "fixed")) return error.InvalidSourcePolicy;
            const params = self.binaural orelse @import("binaural.zig").Settings{};
            try params.validate();
            if (self.invalidStereoDspField() != null) return error.BinauralRequiresStereoDsp;
            if (self.loudness()) |profile| {
                if (!wasapi) return error.LoudnessRequiresWasapi;
                try profile.validate();
            }
        } else if (self.binaural) |params| {
            if (params.validationIssue(false)) |issue| return issue.err;
        }
        if (!self.binauralEnabled() and self.lsac != null and (self.notebookFilterFile != null or self.notebookVirtualBass != null or
            (self.outputProcessing != null and self.outputProcessing.?.loudness != null))) return error.ConflictingLsacConfig;
        if (self.lsacEnabled()) {
            if (!wasapi or core.code != 714) return error.LsacRequires714Wasapi;
            try absolute(self.filterFile() orelse return error.LsacFilterRequired);
            if (self.virtualBass()) |bass| {
                if (!std.math.isFinite(bass.amount) or bass.amount < 0 or bass.amount > 0.5 or !std.math.isFinite(bass.highpassHz) or (bass.highpassHz != 0 and (bass.highpassHz < 80 or bass.highpassHz > 180))) return error.InvalidVirtualBass;
            }
            if (self.loudness()) |profile| try profile.validate();
        } else if (!self.binauralEnabled() and (self.notebookVirtualBass != null or (self.outputProcessing != null and self.outputProcessing.?.loudness != null))) {
            return error.LsacAdapterRequired;
        }
        if (self.wasapiUpmix) |upmix| if (upmix.enabled) {
            if (!unified or core.code != 714 or self.pcmCapture == null or !self.pcmCapture.?.enabled)
                return error.UpmixRequiresUnifiedPcm714;
            try absolute(upmix.dllPath orelse return error.UpmixPathRequired);
            try absolute(upmix.modelPath orelse return error.UpmixPathRequired);
            try absolute(upmix.freeSurroundDll orelse return error.UpmixPathRequired);
            if (upmix.cpuFallbackDll) |fallback| try absolute(fallback);
        };
        if (!unified and !std.mem.eql(u8, self.sourcePolicy, "fixed") and !std.mem.eql(u8, self.sourcePolicy, "active")) return error.InvalidSourcePolicy;
        if (unified and ((!std.mem.eql(u8, renderer.backend, "roar") and !self.binauralEnabled()) or self.sourceStream != 0))
            return error.UnifiedInputRequiresRoarStreamZero;
        if (unified and self.pcmCapture != null and self.pcmCapture.?.routeToOutput)
            return error.UnifiedInputConflictsWithDedicatedPcm;

        if (!network and !wasapi and !std.mem.eql(u8, self.outputBackend, "asio")) return error.InvalidOutputBackend;
        if (network) {
            _ = try @import("aoip_config.zig").native(self.aoip orelse return error.AoipConfigRequired);
            // Keep inactive ASIO settings for switching back; native AoIP uses
            // standard renderer channels and its own buffering configuration.
            if (self.sampleRate != 48000) return error.AoipRequires48000;
        } else if (wasapi) {
            const settings = self.wasapi orelse return error.WasapiConfigRequired;
            if (!std.mem.eql(u8, settings.mode, "shared") and !std.mem.eql(u8, settings.mode, "exclusive")) return error.InvalidWasapiMode;
            if (settings.periodFrames < 128 or settings.periodFrames > 1920) return error.InvalidWasapiPeriod;
            try absolute(settings.dllPath);
            if (!validRenderEndpoint(settings.endpointId)) return error.InvalidWasapiEndpoint;
            if (!self.binauralEnabled() and (self.sampleRate != 48000 or !self.lsacEnabled())) return error.WasapiRequiresLsac48000;
            if (!unified and !std.mem.eql(u8, self.sourcePolicy, "fixed")) return error.WasapiRequiresFixedSource;
            // Keep inactive ASIO channelOrder, routing, and multi-channel
            // outputProcessing settings for switching back; WASAPI always
            // outputs stereo L/R through LSAC or the binaural renderer.
        } else {
            if (!std.mem.startsWith(u8, self.driver, "asio:") or self.driver.len > 4095 or std.mem.indexOfScalar(u8, self.driver, 0) != null) return error.InvalidDesktopPlayback;
            try absolute(self.asioDll);
            if (self.bufferFrames > 65536 or self.prebufferFrames > 48000) return error.InvalidDesktopPlayback;
        }
        if (self.browserIdentity != null and self.pcmCapture != null and self.pcmCapture.?.browserIdentity != null)
            return error.ConflictingBrowserIdentityConfig;
        if (self.browserBinding()) |identity| {
            if (identity.enabled) {
                if (self.pcmCapture == null or !self.pcmCapture.?.enabled) return error.BrowserIdentityRequiresPcm;
                try absolute(identity.nodeExe);
                try absolute(identity.agentScript);
                try absolute(identity.backendExe);
                try absolute(identity.identityFile);
                if (identity.devtoolsActivePortFile) |file| try absolute(file);
                if (identity.leaseMs < 100 or identity.leaseMs > 5000 or identity.metadataPort == 0 or identity.extensionId.len != 32) return error.InvalidBrowserIdentity;
                for (identity.extensionId) |ch| {
                    if (ch < 'a' or ch > 'p') return error.InvalidBrowserIdentity;
                }
                if (!std.mem.startsWith(u8, identity.devtoolsUrl, "http://127.0.0.1:") and !std.mem.startsWith(u8, identity.devtoolsUrl, "http://localhost:")) return error.InvalidBrowserIdentity;
            }
        }
        if (self.pcmCapture) |capture| {
            if (capture.routeToOutput and !capture.enabled) return error.PcmCaptureDisabled;
            if (capture.enabled) {
                try PcmCapture.validateGain(capture.stereoGainDb);
                try absolute(capture.captureDll);
                try absolute(capture.ingressDll);
                if (!unified) {
                    if (!validRenderEndpoint(capture.inputEndpointId)) return error.InvalidPcmInputEndpoint;
                    if (self.wasapi) |sink| {
                        if (wasapi and std.ascii.eqlIgnoreCase(sink.endpointId, capture.inputEndpointId))
                            return error.PcmInputEqualsOutput;
                    }
                }
                if (capture.routeToOutput and !wasapi) return error.PcmOutputRequiresWasapi;
            }
        }
        if (self.roarCustomLayout) |custom| {
            if (std.mem.eql(u8, self.renderer, "lira")) return error.RoarOptionsWithLiraBackend;
            if (custom.version != 1) return error.InvalidCustomLayoutSlot;
            if (custom.measurementFile) |path| try absolute(path);
        }
        if (self.invalidCalibrationField() != null) return error.InvalidCalibrationChannelCount;
        if (self.sourceStream > 3 or !std.math.isFinite(self.sampleRate) or self.sampleRate < 8000 or self.sampleRate > 384000 or
            !std.math.isFinite(self.master) or self.master < 0 or self.master > 16 or
            self.drainTimeoutMs == 0 or
            (!std.mem.eql(u8, self.channelOrder, "olr") and !std.mem.eql(u8, self.channelOrder, "dvs-speakers") and !std.mem.eql(u8, self.channelOrder, "custom"))) return error.InvalidDesktopPlayback;
        try absolute(self.bridgeDll);
        if (std.mem.eql(u8, self.renderer, "lira")) try absolute(self.rendererDll);
        _ = try self.sources();
        _ = try self.physical();
        if (self.outputProcessing) |dsp| {
            if (dsp.eq) |eq| try eq.validate();
            if (dsp.convolution) |conv| try conv.validate();
        }
        try self.processingConfig().validate();
        if (self.positionMapping) |mapping| {
            if (std.mem.eql(u8, self.renderer, "lira")) return error.OlrOptionsWithLiraBackend;
            if ((!std.mem.eql(u8, mapping.mode, "scaled") and !std.mem.eql(u8, mapping.mode, "direction")) or
                !std.math.isFinite(mapping.reference) or mapping.reference <= 0 or
                (std.mem.eql(u8, mapping.mode, "direction") and mapping.reference != 1)) return error.InvalidPositionMapping;
        }
    }
    /// Resolves omitted executable/DLL paths to allowlisted install-root defaults
    /// and rejects any legacy path pointing outside the allowlisted install module.
    pub fn confineToInstallRoot(self: *Config, allocator: std.mem.Allocator, root: []const u8) !void {
        self.bridgeDll = try confineRequired(allocator, root, .bridge_dll, self.bridgeDll);
        if (std.mem.eql(u8, self.renderer, "lira")) {
            self.rendererDll = try confineRequired(allocator, root, .renderer_dll, self.rendererDll);
        } else if (self.rendererDll.len != 0) {
            self.rendererDll = try module_guard.validateAllowlistedPath(allocator, root, .renderer_dll, self.rendererDll);
        }
        if (std.mem.eql(u8, self.outputBackend, "asio")) {
            self.asioDll = try confineRequired(allocator, root, .asio_dll, self.asioDll);
        } else if (self.asioDll.len != 0) {
            self.asioDll = try module_guard.validateAllowlistedPath(allocator, root, .asio_dll, self.asioDll);
        }
        if (self.wasapi) |*sink| {
            if (std.mem.eql(u8, self.outputBackend, "wasapi") or sink.dllPath.len != 0) {
                sink.dllPath = try confineRequired(allocator, root, .wasapi_dll, sink.dllPath);
            }
        }
        if (self.pcmCapture) |*capture| {
            if (capture.enabled) {
                capture.captureDll = try confineRequired(allocator, root, .pcm_capture_dll, capture.captureDll);
                capture.ingressDll = try confineRequired(allocator, root, .pcm_ingress_dll, capture.ingressDll);
            } else {
                if (capture.captureDll.len != 0) capture.captureDll = try module_guard.validateAllowlistedPath(allocator, root, .pcm_capture_dll, capture.captureDll);
                if (capture.ingressDll.len != 0) capture.ingressDll = try module_guard.validateAllowlistedPath(allocator, root, .pcm_ingress_dll, capture.ingressDll);
            }
            if (capture.browserIdentity) |*identity| {
                try confineBrowserIdentity(allocator, root, identity);
            }
        }
        if (self.browserIdentity) |*identity| {
            try confineBrowserIdentity(allocator, root, identity);
        }
        if (self.wasapiUpmix) |*upmix| {
            if (upmix.enabled) {
                upmix.dllPath = try confineOptionalRequired(allocator, root, .upmix_dll, upmix.dllPath);
                upmix.modelPath = try confineOptionalRequired(allocator, root, .upmix_model, upmix.modelPath);
                upmix.freeSurroundDll = try confineOptionalRequired(allocator, root, .upmix_free_surround_dll, upmix.freeSurroundDll);
                if (upmix.cpuFallbackDll) |fallback| {
                    if (fallback.len != 0) upmix.cpuFallbackDll = try module_guard.validateAllowlistedPath(allocator, root, .upmix_cpu_fallback_dll, fallback);
                }
            } else {
                if (upmix.dllPath) |p| if (p.len != 0) {
                    upmix.dllPath = try module_guard.validateAllowlistedPath(allocator, root, .upmix_dll, p);
                };
                if (upmix.modelPath) |p| if (p.len != 0) {
                    upmix.modelPath = try module_guard.validateAllowlistedPath(allocator, root, .upmix_model, p);
                };
                if (upmix.freeSurroundDll) |p| if (p.len != 0) {
                    upmix.freeSurroundDll = try module_guard.validateAllowlistedPath(allocator, root, .upmix_free_surround_dll, p);
                };
                if (upmix.cpuFallbackDll) |p| if (p.len != 0) {
                    upmix.cpuFallbackDll = try module_guard.validateAllowlistedPath(allocator, root, .upmix_cpu_fallback_dll, p);
                };
            }
        }
    }

    fn confineBrowserIdentity(allocator: std.mem.Allocator, root: []const u8, identity: *BrowserIdentity) !void {
        if (identity.enabled) {
            identity.nodeExe = try confineRequired(allocator, root, .browser_node_exe, identity.nodeExe);
            identity.agentScript = try confineRequired(allocator, root, .browser_agent_script, identity.agentScript);
            identity.backendExe = try confineRequired(allocator, root, .browser_backend_exe, identity.backendExe);
        } else {
            if (identity.nodeExe.len != 0) identity.nodeExe = try module_guard.validateAllowlistedPath(allocator, root, .browser_node_exe, identity.nodeExe);
            if (identity.agentScript.len != 0) identity.agentScript = try module_guard.validateAllowlistedPath(allocator, root, .browser_agent_script, identity.agentScript);
            if (identity.backendExe.len != 0) identity.backendExe = try module_guard.validateAllowlistedPath(allocator, root, .browser_backend_exe, identity.backendExe);
        }
    }

    fn confineRequired(allocator: std.mem.Allocator, root: []const u8, kind: module_guard.ModuleKind, supplied: []const u8) ![]u8 {
        if (supplied.len == 0) return module_guard.resolveInstallModule(allocator, root, kind);
        return module_guard.validateAllowlistedPath(allocator, root, kind, supplied);
    }

    fn confineOptionalRequired(allocator: std.mem.Allocator, root: []const u8, kind: module_guard.ModuleKind, supplied: ?[]const u8) ![]u8 {
        if (supplied) |value| {
            if (value.len != 0) return module_guard.validateAllowlistedPath(allocator, root, kind, value);
        }
        return module_guard.resolveInstallModule(allocator, root, kind);
    }

    fn absolute(path: []const u8) !void {
        try module_guard.validateSafeDrivePath(path);
    }
};
pub fn validRenderEndpoint(id: []const u8) bool {
    const prefix = "{0.0.0.00000000}.";
    if (!std.mem.startsWith(u8, id, prefix) or id.len != prefix.len + 38) return false;
    const guid = id[prefix.len..];
    if (guid[0] != '{' or guid[37] != '}') return false;
    for (guid[1..37], 1..) |ch, i| {
        if (i == 9 or i == 14 or i == 19 or i == 24) {
            if (ch != '-') return false;
        } else if (!std.ascii.isHex(ch)) return false;
    }
    return true;
}

fn withoutBom(bytes: []const u8) []const u8 {
    return if (std.mem.startsWith(u8, bytes, "\xef\xbb\xbf")) bytes[3..] else bytes;
}

const OutputSelector = struct { outputBackend: []const u8 = "asio" };
// Only runtime projection needs the renderer name. The independent AoIP
// and media selectors must remain usable when another profile is unfinished.
const RuntimeSelector = struct { outputBackend: []const u8 = "asio", renderer: []const u8 = "roar" };
const MediaSelector = struct { mediaFoundation: ?MediaFoundation = null };

/// Selector-only checks still consume the entire JSON document. Unknown fields
/// are skipped only on the outer selector, never inside the requested block.
fn readSelector(comptime T: type, a: std.mem.Allocator, json: []const u8) !T {
    var scan = std.json.Scanner.initCompleteInput(a, json);
    defer scan.deinit();
    const value = try project(T, a, &scan, .{});
    if (try scan.next() != .end_of_document) return error.UnexpectedToken;
    return std.json.parseFromValueLeaky(T, a, value, .{});
}

pub fn wantsAoip(allocator: std.mem.Allocator, bytes: []const u8) !bool {
    var temp = std.heap.ArenaAllocator.init(allocator);
    defer temp.deinit();
    const selected = try readSelector(OutputSelector, temp.allocator(), withoutBom(bytes));
    return std.mem.eql(u8, selected.outputBackend, "aoip");
}

pub fn mediaEnabled(allocator: std.mem.Allocator, bytes: []const u8) !bool {
    var temp = std.heap.ArenaAllocator.init(allocator);
    defer temp.deinit();
    const selected = try readSelector(MediaSelector, temp.allocator(), withoutBom(bytes));
    return if (selected.mediaFoundation) |settings| settings.enabled else false;
}

fn inactive(name: []const u8, backend: []const u8) bool {
    for ([_][]const u8{ "aoip", "wasapi" }) |id| {
        if (std.mem.eql(u8, name, id)) return !std.mem.eql(u8, backend, id);
    }
    for ([_][]const u8{ "driver", "asioDll", "clockSync", "bufferFrames", "prebufferFrames" }) |id| {
        if (std.mem.eql(u8, name, id)) return !std.mem.eql(u8, backend, "asio");
    }
    return false;
}

/// Look ahead without advancing the main scanner. "enabled" may follow draft
/// fields. The normal pass still checks every key and all control conflicts.
fn disabledModule(comptime T: type, a: std.mem.Allocator, scan: *std.json.Scanner) !bool {
    const Binaural = @import("binaural.zig").Settings;
    if (T != PcmCapture and T != Lsac and T != Upmix and T != BrowserIdentity and T != Binaural) return false;
    var probe = std.json.Scanner.initCompleteInput(a, scan.input[scan.cursor..]);
    defer probe.deinit();
    const Switch = if (T == Binaural) struct { enabled: bool = true } else struct { enabled: bool = false };
    const flag = try std.json.innerParse(Switch, a, &probe, .{
        .allocate = .alloc_if_needed,
        .max_value_len = probe.input.len,
        .ignore_unknown_fields = true,
    });
    return !flag.enabled;
}

fn isControl(name: []const u8) bool {
    return std.mem.eql(u8, name, "enabled") or std.mem.eql(u8, name, "routeToOutput") or
        std.mem.eql(u8, name, "browserIdentity");
}

/// Project only the active transport into the immutable runtime configuration.
/// Read keys before conversion to Value so duplicate fields still fail. Zig's
/// typed parser accepts numeric strings and byte arrays as strings, whereas
/// playback JSON distinguishes these types. Bound traversal by Config's shape.
fn project(comptime T: type, a: std.mem.Allocator, scan: *std.json.Scanner, selection: RuntimeSelector) !std.json.Value {
    const token = try scan.peekNextTokenType();
    switch (@typeInfo(T)) {
        .Optional => |opt| if (token != .null) return project(opt.child, a, scan, selection),
        .Struct => |info| {
            if (token != .object_begin) return error.UnexpectedToken;
            const disabled = try disabledModule(T, a, scan);
            _ = try scan.next();
            var map = std.json.ObjectMap.init(a);
            var seen = [_]bool{false} ** info.fields.len;
            while (true) {
                const key = switch (try scan.nextAllocMax(a, .alloc_if_needed, scan.input.len)) {
                    inline .string, .allocated_string => |s| s,
                    .object_end => break,
                    else => return error.UnexpectedToken,
                };
                inline for (info.fields, 0..) |field, index| {
                    if (std.mem.eql(u8, key, field.name)) {
                        if (seen[index]) return error.DuplicateField;
                        seen[index] = true;
                        if ((T == Config and inactive(key, selection.outputBackend)) or (disabled and !isControl(key))) {
                            try Document.discardValue(a, scan);
                        } else {
                            const Type = if (@hasDecl(T, "jsonFieldType")) T.jsonFieldType(field) else field.type;
                            // A headphone device clock is integral. Parse before f64
                            // rounding so near-integers cannot select a supported rate.
                            const headphones = T == Config and std.mem.eql(u8, selection.renderer, "binaural");
                            if (T == PcmCapture and std.mem.eql(u8, key, "allowPaddedStereo")) {
                                const kind = try scan.peekNextTokenType();
                                if (kind != .true and kind != .false) return error.InvalidPaddedStereo;
                            }
                            const projected = if (T == PcmCapture and std.mem.eql(u8, key, "stereoGainDb")) gain: {
                                if (try scan.peekNextTokenType() != .number) return error.InvalidStereoGainDb;
                                const db = std.json.innerParse(f64, a, scan, .{ .max_value_len = scan.input.len }) catch |err| switch (err) {
                                    error.UnexpectedToken, error.InvalidNumber, error.Overflow => return error.InvalidStereoGainDb,
                                    else => return err,
                                };
                                try PcmCapture.validateGain(db);
                                break :gain std.json.Value{ .float = db };
                            } else if (headphones and std.mem.eql(u8, key, "sampleRate"))
                                project(u32, a, scan, selection) catch |err| switch (err) {
                                    error.UnexpectedToken, error.InvalidNumber, error.Overflow => return error.InvalidBinauralSampleRate,
                                    else => return err,
                                }
                            else
                                project(Type, a, scan, selection) catch |err| {
                                    if ((headphones and std.mem.eql(u8, key, "binaural")) or
                                        (T == OutputProcessing and std.mem.eql(u8, key, "headphoneCalibration"))) switch (err) {
                                        error.UnexpectedToken, error.InvalidNumber, error.Overflow => return error.InvalidBinauralConfig,
                                        else => {},
                                    };
                                    return err;
                                };
                            try map.put(field.name, projected);
                        }
                        break;
                    }
                } else {
                    if (T != OutputSelector and T != MediaSelector and T != RuntimeSelector) return error.UnknownField;
                    try scan.skipValue();
                }
            }
            return .{ .object = map };
        },
        .Array => |arr| {
            if (token != .array_begin) return error.UnexpectedToken;
            _ = try scan.next();
            var values = std.json.Array.init(a);
            while (try scan.peekNextTokenType() != .array_end) {
                try values.append(try project(arr.child, a, scan, selection));
            }
            _ = try scan.next();
            return .{ .array = values };
        },
        .Pointer => |ptr| if (ptr.child == u8) {
            if (token != .string) return error.UnexpectedToken;
        } else {
            if (token != .array_begin) return error.UnexpectedToken;
            _ = try scan.next();
            var values = std.json.Array.init(a);
            while (try scan.peekNextTokenType() != .array_end) {
                try values.append(try project(ptr.child, a, scan, selection));
            }
            _ = try scan.next();
            return .{ .array = values };
        },
        .Bool => if (token != .true and token != .false) return error.UnexpectedToken,
        .Enum => if (token != .string) return error.UnexpectedToken,
        .Int => {
            if (token != .number) return error.UnexpectedToken;
            // Parse the original spelling with Zig's integer reader (f128 for
            // decimals/exponents), before a dynamic Value could round to f64.
            const n = try std.json.innerParse(T, a, scan, .{ .allocate = .alloc_if_needed, .max_value_len = scan.input.len });
            return .{ .integer = n };
        },
        .Float => if (token != .number) return error.UnexpectedToken,
        else => @compileError("unsupported playback type"),
    }
    return std.json.innerParse(std.json.Value, a, scan, .{ .allocate = .alloc_always, .max_value_len = scan.input.len });
}

/// Projects the active runtime configuration without running semantic validation.
/// Shared by parse(), parseConfined(), and WebHost validation-error attribution.
pub fn parseProjected(allocator: std.mem.Allocator, bytes: []const u8) !std.json.Parsed(Config) {
    const json = withoutBom(bytes);
    var temp = std.heap.ArenaAllocator.init(allocator);
    defer temp.deinit();
    const a = temp.allocator();
    const selection = try readSelector(RuntimeSelector, a, json);
    var scan = std.json.Scanner.initCompleteInput(a, json);
    defer scan.deinit();
    const active = try project(Config, a, &scan, selection);
    if (try scan.next() != .end_of_document) return error.UnexpectedToken;
    // Check the projected value, never the dormant source draft. Zig's
    // enum decoder also accepts numeric strings, which the schema forbids.
    const settings = jsonField(active, "binaural");
    if (settings != .null) {
        if (live_binaural.Settings.jsonIssue(settings)) |issue| return issue.err;
    }
    const processing_value = jsonField(active, "outputProcessing");
    if (processing_value != .null and processing_value == .object) {
        if (processing_value.object.get("headphoneCalibration")) |calibration| {
            if (calibration != .null) if (live_binaural.HeadphoneCalibration.jsonIssue(calibration)) |issue| return issue.err;
        }
    }
    var result = try std.json.parseFromValue(Config, allocator, active, .{});
    if (result.value.binauralEnabled() and result.value.binaural == null) result.value.binaural = .{};
    return result;
}

/// Windows editors may write a UTF-8 BOM; it is not part of the JSON document.
/// The same typed validation is used before endpoint/session side effects.
pub fn parse(allocator: std.mem.Allocator, bytes: []const u8) !std.json.Parsed(Config) {
    var result = try parseProjected(allocator, bytes);
    errdefer result.deinit();
    try result.value.validate();
    return result;
}

/// The controller receives a borrowed JSON tree. Never alter the source or
/// retain pointers into the request after the controller returns.
pub fn parseValue(allocator: std.mem.Allocator, value: std.json.Value) !std.json.Parsed(Config) {
    const bytes = try std.json.stringifyAlloc(allocator, value, .{});
    defer allocator.free(bytes);
    return parse(allocator, bytes);
}

/// Parses playback.json and confines every executable/DLL path to the allowlisted
/// install root before running full validation. Omitted module paths are resolved
/// from `root`; legacy paths outside the allowlisted install module are rejected.
pub fn parseConfined(allocator: std.mem.Allocator, bytes: []const u8, root: []const u8) !std.json.Parsed(Config) {
    var result = try parseProjected(allocator, bytes);
    errdefer result.deinit();
    try result.value.confineToInstallRoot(result.arena.allocator(), root);
    try result.value.validate();
    return result;
}

fn jsonField(v: std.json.Value, key: []const u8) std.json.Value {
    return if (v == .object) v.object.get(key) orelse .null else .null;
}

fn optionalBool(object: std.json.Value, key: []const u8) !bool {
    const value = object.object.get(key) orelse return false;
    return if (value == .bool) value.bool else error.InvalidOutputConfig;
}

fn jsonInt(v: std.json.Value) !u64 {
    return if (v == .integer and v.integer >= 0) @intCast(v.integer) else error.ExpectedInteger;
}

fn jsonString(v: std.json.Value) ![]const u8 {
    return if (v == .string) v.string else error.ExpectedString;
}

fn jsonFloat(v: std.json.Value) !f64 {
    return switch (v) {
        .float => v.float,
        .integer => @floatFromInt(v.integer),
        .number_string => |s| std.fmt.parseFloat(f64, s) catch error.ExpectedNumber,
        else => error.ExpectedNumber,
    };
}

fn parseLiveEqBand(v: std.json.Value) !processing.EqBand {
    if (v != .object) return error.InvalidOutputConfig;
    const enabled_val = jsonField(v, "enabled");
    const enabled: u32 = switch (enabled_val) {
        .bool => |b| @intFromBool(b),
        .integer => |enabled_int| if (enabled_int == 0 or enabled_int == 1) @intCast(enabled_int) else return error.InvalidOutputConfig,
        else => return error.InvalidOutputConfig,
    };
    const filter_type: u32 = blk: {
        const ft_num = jsonField(v, "filter_type");
        if (ft_num != .null) {
            break :blk std.math.cast(u32, try jsonInt(ft_num)) orelse return error.InvalidOutputConfig;
        }
        const ft_str = try jsonString(jsonField(v, "type"));
        const parsed_type = processing.EqFilterType.fromName(ft_str) orelse return error.InvalidOutputConfig;
        break :blk @intFromEnum(parsed_type);
    };
    const freq_val = if (jsonField(v, "frequency_hz") != .null) jsonField(v, "frequency_hz") else jsonField(v, "frequencyHz");
    const gain_val = if (jsonField(v, "gain_db") != .null) jsonField(v, "gain_db") else jsonField(v, "gainDb");
    const band = processing.EqBand{
        .enabled = enabled,
        .filter_type = filter_type,
        .frequency_hz = try jsonFloat(freq_val),
        .gain_db = try jsonFloat(gain_val),
        .q = try jsonFloat(jsonField(v, "q")),
    };
    try band.validate();
    return band;
}

pub fn parseLiveDspConfig(v: std.json.Value) !processing.Config {
    const proc_val = jsonField(v, "processing");
    if (proc_val != .object) return error.InvalidDspReloadRequest;
    var cfg = processing.Config{
        .channels = std.math.cast(u32, try jsonInt(jsonField(proc_val, "channels"))) orelse return error.InvalidOutputConfig,
        .sample_rate = std.math.cast(u32, try jsonInt(jsonField(proc_val, "sampleRate"))) orelse return error.InvalidOutputConfig,
        .bypass = try optionalBool(proc_val, "bypass"),
        .master = try jsonFloat(jsonField(proc_val, "master")),
        .limiter = try optionalBool(proc_val, "limiter"),
        .ceiling = try jsonFloat(jsonField(proc_val, "ceiling")),
        .release_ms = try jsonFloat(jsonField(proc_val, "releaseMs")),
        .lookahead_frames = std.math.cast(u32, try jsonInt(jsonField(proc_val, "lookaheadFrames"))) orelse return error.InvalidOutputConfig,
    };
    if (cfg.channels == 0 or cfg.channels > 32) return error.InvalidOutputConfig;
    const trims = jsonField(proc_val, "trim");
    if (trims != .array or trims.array.items.len != cfg.channels) return error.InvalidOutputConfig;
    for (0..cfg.channels) |ch| cfg.trim[ch] = try jsonFloat(trims.array.items[ch]);
    const delays = jsonField(proc_val, "delayFrames");
    if (delays != .array or delays.array.items.len != cfg.channels) return error.InvalidOutputConfig;
    for (0..cfg.channels) |ch| cfg.delay_frames[ch] = std.math.cast(u32, try jsonInt(delays.array.items[ch])) orelse return error.InvalidOutputConfig;
    const mutes = jsonField(proc_val, "mute");
    if (mutes != .null) {
        if (mutes != .array or mutes.array.items.len != cfg.channels) return error.InvalidOutputConfig;
        for (0..cfg.channels) |ch| {
            if (mutes.array.items[ch] != .bool) return error.InvalidOutputConfig;
            cfg.mute[ch] = mutes.array.items[ch].bool;
        }
    }
    const inverts = jsonField(proc_val, "invert");
    if (inverts != .null) {
        if (inverts != .array or inverts.array.items.len != cfg.channels) return error.InvalidOutputConfig;
        for (0..cfg.channels) |ch| {
            if (inverts.array.items[ch] != .bool) return error.InvalidOutputConfig;
            cfg.invert[ch] = inverts.array.items[ch].bool;
        }
    }
    const eq_val = jsonField(proc_val, "eq");
    if (eq_val != .null) {
        if (eq_val != .object) return error.InvalidOutputConfig;
        cfg.eq_enabled = try optionalBool(eq_val, "enabled");
        const preamp_val = jsonField(eq_val, "preampDb");
        if (preamp_val != .null) cfg.eq_preamp_db = try jsonFloat(preamp_val);
        const gbands = jsonField(eq_val, "globalBands");
        if (gbands != .null) {
            if (gbands != .array or gbands.array.items.len > processing.max_eq_bands) return error.InvalidOutputConfig;
            cfg.eq_global_count = @intCast(gbands.array.items.len);
            for (gbands.array.items, 0..) |item, i| {
                cfg.eq_global_bands[i] = try parseLiveEqBand(item);
            }
        }
        const cbands = jsonField(eq_val, "channelBands");
        if (cbands != .null) {
            if (cbands != .array or cbands.array.items.len > cfg.channels) return error.InvalidOutputConfig;
            for (cbands.array.items, 0..) |ch_arr, ch| {
                if (ch_arr != .array or ch_arr.array.items.len > processing.max_eq_bands) return error.InvalidOutputConfig;
                cfg.eq_channel_counts[ch] = @intCast(ch_arr.array.items.len);
                for (ch_arr.array.items, 0..) |item, i| {
                    cfg.eq_channel_bands[ch][i] = try parseLiveEqBand(item);
                }
            }
        }
    }
    try cfg.validate();
    return cfg;
}

pub fn parseLiveConvolutionConfig(root_val: std.json.Value) !?ConvolutionConfig {
    const proc_val = jsonField(root_val, "processing");
    if (proc_val != .object) return null;
    const conv_val = jsonField(proc_val, "convolution");
    if (conv_val == .null) return null;
    if (conv_val != .object) return error.InvalidOutputConfig;
    var conv = ConvolutionConfig{
        .enabled = try optionalBool(conv_val, "enabled"),
    };
    const gain_val = jsonField(conv_val, "gainDb");
    if (gain_val != .null) conv.gainDb = try jsonFloat(gain_val);
    const global_val = jsonField(conv_val, "globalFile");
    if (global_val != .null and global_val != .string) return error.InvalidOutputConfig;
    if (global_val == .string and global_val.string.len > 0) conv.globalFile = global_val.string;
    const ch_val = jsonField(conv_val, "channelFiles");
    if (ch_val != .null and ch_val != .object) return error.InvalidOutputConfig;
    if (ch_val == .object) {
        const channels = jsonField(proc_val, "channels");
        const stereo = channels == .integer and channels.integer == 2;
        var files = ConvolutionChannelFiles{};
        var iter = ch_val.object.iterator();
        while (iter.next()) |entry| {
            const key = entry.key_ptr.*;
            const value = entry.value_ptr.*;
            inline for (comptime std.meta.fieldNames(ConvolutionChannelFiles)) |name| {
                if (std.mem.eql(u8, key, name)) {
                    // Native serializers include null placeholders for unused channels.
                    if (value == .null) break;
                    if (value != .string) return error.InvalidOutputConfig;
                    if (stereo and !std.mem.eql(u8, key, "L") and !std.mem.eql(u8, key, "R"))
                        return error.BinauralRequiresStereoDsp;
                    @field(files, name) = value.string;
                    break;
                }
            } else return error.InvalidOutputConfig;
        }
        conv.channelFiles = files;
    }
    try conv.validate();
    return conv;
}

pub fn parseLivePreserveConvolution(root_val: std.json.Value) !bool {
    const proc_val = jsonField(root_val, "processing");
    if (proc_val != .object) return false;
    return optionalBool(proc_val, "preserveConvolution");
}

fn parsePreviewProfileOnly(root_val: std.json.Value) !bool {
    if (root_val != .object) return false;
    return optionalBool(root_val, "previewProfileOnly");
}

const live_binaural = @import("binaural.zig");
const hptf_loader = @import("hptf_loader.zig");

fn sameProfile(a: ?[]const u8, b: ?[]const u8) bool {
    if (a == null or b == null) return a == null and b == null;
    return std.mem.eql(u8, a.?, b.?);
}

pub fn sameBinauralFiles(a: live_binaural.Settings, b: live_binaural.Settings) bool {
    return sameProfile(a.sofaFile, b.sofaFile) and sameProfile(a.brirFile, b.brirFile) and a.decayTrimS == b.decayTrimS;
}

pub fn sameHeadphoneCalibration(a: ?live_binaural.HeadphoneCalibration, b: ?live_binaural.HeadphoneCalibration) bool {
    const left = a orelse live_binaural.HeadphoneCalibration{};
    const right = b orelse live_binaural.HeadphoneCalibration{};
    return left.source == right.source and left.compensationPolicy == right.compensationPolicy and
        sameProfile(left.firFile, right.firFile) and sameProfile(left.digest, right.digest) and
        sameProfile(left.reference, right.reference);
}

// Fast check for routing a potentially expensive prepare to a worker. Missing
// keys preserve committed paths. The full parser still validates every edit.
pub fn liveBinauralNeedsPreparation(request: std.json.Value, current: live_binaural.Settings) bool {
    if (jsonField(request, "processing") == .object and
        jsonField(jsonField(request, "processing"), "headphoneCalibration") != .null)
    {
        return true;
    }
    const profile = jsonField(request, "binaural");
    if (profile != .object) return false;
    inline for (.{ "sofaFile", "brirFile" }) |key| {
        if (profile.object.get(key)) |next| {
            const previous = @field(current, key);
            switch (next) {
                .null => if (previous != null) return true,
                .string => |path| if (!sameProfile(previous, path)) return true,
                else => {},
            }
        }
    }
    if (profile.object.get("decayTrimS")) |v| {
        const trim = live_binaural.decodeDecayTrim(v) catch return false;
        if (trim != current.decayTrimS) return true;
    }
    return false;
}

const LiveBinauralUpdate = struct {
    settings: ?live_binaural.Settings = null,
    params: ?live_binaural.Native = null,
    // This value is consumed only when preparing a replacement file set.
    decay_trim_s: ?f32 = null,
};

fn parseLiveBinaural(arena: std.mem.Allocator, request: std.json.Value, current: ?live_binaural.Settings) !LiveBinauralUpdate {
    const value = jsonField(request, "binaural");
    if (value == .null) return .{}; // Legacy DSP-only request.
    if (live_binaural.Settings.jsonIssue(value)) |issue| return issue.err;
    const active = current orelse return error.RestartRequiredForStructuralChange;
    var next = std.json.parseFromValueLeaky(live_binaural.Settings, arena, value, .{}) catch return error.InvalidBinauralConfig;
    // Older host requests may omit optional file and extension fields for a
    // partial scalar edit while still supplying structural mode/tracking state.
    // A null file field in the full controller snapshot explicitly clears it.
    if (!value.object.contains("sofaFile")) next.sofaFile = active.sofaFile;
    if (!value.object.contains("brirFile")) next.brirFile = active.brirFile;
    if (!value.object.contains("nearFieldDvf")) next.nearFieldDvf = active.nearFieldDvf;
    if (!value.object.contains("drrFrComp")) next.drrFrComp = active.drrFrComp;
    if (!value.object.contains("preferenceTiltDbPerOct")) next.preferenceTiltDbPerOct = active.preferenceTiltDbPerOct;
    if (!value.object.contains("lowLatencyMode")) next.lowLatencyMode = active.lowLatencyMode;
    if (!value.object.contains("decayTrimS") and next.brirFile != null) next.decayTrimS = active.decayTrimS;
    try next.validate();
    if (active.decoder != next.decoder or !active.headTracking.eql(next.headTracking))
        return error.RestartRequiredForStructuralChange;
    var native = next.native();
    if (!sameBinauralFiles(active, next)) {
        if ((try parseLivePreserveConvolution(request)) and !(try parsePreviewProfileOnly(request))) return error.DspReloadBusy;
        // Null pointers retain the active pair. A replacement supplies both
        // NUL-terminated strings, including "" to remove a profile. The caller
        // owns their storage through every pipeline's commit or discard.
        native.sofa = (try arena.dupeZ(u8, next.sofaFile orelse "")).ptr;
        native.brir = (try arena.dupeZ(u8, next.brirFile orelse "")).ptr;
        return .{ .settings = next, .params = native, .decay_trim_s = next.decayTrimS };
    }
    return .{ .settings = next, .params = native };
}

pub fn applyLiveDspReload(
    pipelines: anytype,
    request_val: std.json.Value,
    labels: []const []const u8,
    expected_channels: u32,
    convolution_supported: bool,
) !void {
    _ = try applyLiveOutputReload(pipelines, request_val, labels, expected_channels, convolution_supported, null);
}

/// Prepares all pipelines from a single convolution snapshot before committing any
/// change. If loading the snapshot or preparing any pipeline fails, all prepared
/// updates are discarded and every pipeline remains unchanged. On convolution-capable
/// backends, transient mask-only requests with `preserveConvolution: true`
/// skip snapshot loading so the currently loaded IR is preserved without re-reading
/// disk files, while persistent requests with an omitted or disabled `convolution`
/// section still apply an explicit bypass for legacy presets.
pub fn applyLiveOutputReload(
    pipelines: anytype,
    request_val: std.json.Value,
    labels: []const []const u8,
    expected_channels: u32,
    convolution_supported: bool,
    startup: ?live_binaural.Settings,
) !processing.Config {
    return applyLiveOutputReloadWithPcm(pipelines, request_val, labels, expected_channels, convolution_supported, startup, null);
}

pub const PcmGainChange = struct {
    session: *@import("pcm_capture.zig").Session,
    db: f64,
};

pub fn applyLiveOutputReloadWithPcm(
    pipelines: anytype,
    request_val: std.json.Value,
    labels: []const []const u8,
    expected_channels: u32,
    convolution_supported: bool,
    startup: ?live_binaural.Settings,
    gain: ?PcmGainChange,
) !processing.Config {
    var ignored_snapshot: ?*anyopaque = null;
    const config = try applyLiveOutputReloadWithPcmAndHptf(pipelines, request_val, labels, expected_channels, convolution_supported, startup, gain, null, .{}, &ignored_snapshot);
    if (ignored_snapshot) |snapshot| {
        const Pipeline = @typeInfo(@TypeOf(pipelines[0].?)).Pointer.child;
        if (@hasDecl(Pipeline, "hptfSnapshotDestroy")) pipelines[0].?.hptfSnapshotDestroy(snapshot);
    }
    return config;
}

pub fn applyLiveOutputReloadWithPcmAndHptf(
    pipelines: anytype,
    request_val: std.json.Value,
    labels: []const []const u8,
    expected_channels: u32,
    convolution_supported: bool,
    startup: ?live_binaural.Settings,
    gain: ?PcmGainChange,
    previous_hptf_snapshot: ?*anyopaque,
    previous_calibration: live_binaural.HeadphoneCalibration,
    out_hptf_snapshot: *?*anyopaque,
) !processing.Config {
    const Pipeline = @typeInfo(@TypeOf(pipelines[0].?)).Pointer.child;
    var batch = PreparedOutput(Pipeline){};
    defer batch.deinit();
    try batch.prepareWithPrevious(pipelines, request_val, labels, expected_channels, convolution_supported, startup, previous_hptf_snapshot, previous_calibration);
    const config = try batch.commit(gain);
    out_hptf_snapshot.* = batch.takeCommittedHptfSnapshot();
    return config;
}

/// One transaction, shared by synchronous scalar edits and the profile worker.
/// The caller retains its request JSON until deinit. NUL-terminated paths and
/// prepared handles must likewise survive until the bridge commits or discards.
pub fn PreparedOutput(comptime Pipeline: type) type {
    return struct {
        const Self = @This();
        const Entry = Pipeline.PreparedLiveReload;
        arena: std.heap.ArenaAllocator = std.heap.ArenaAllocator.init(std.heap.page_allocator),
        config: processing.Config = undefined,
        entries: []Entry = &.{},
        count: usize = 0,
        hptf_snapshot: ?*anyopaque = null,
        hptf_owner: ?*Pipeline = null,
        hptf_pipelines: []?*Pipeline = &.{},
        hptf_prepared: []?*anyopaque = &.{},
        hptf_rollback_snapshot: ?*anyopaque = null,
        hptf_rollback_prepared: []?*anyopaque = &.{},
        hptf_rollback_owns_snapshot: bool = false,
        hptf_committed: bool = false,
        tlv_pipelines: []?*Pipeline = &.{},
        tlv_prepared: []?*anyopaque = &.{},
        tlv_rollback_pipelines: []?*Pipeline = &.{},
        tlv_rollback_prepared: []?*anyopaque = &.{},

        pub fn deinit(self: *Self) void {
            for (self.entries[0..self.count]) |*entry| entry.discard();
            if (@hasDecl(Pipeline, "discardBinauralExtension")) {
                for (self.tlv_prepared, 0..) |prepared, index| {
                    if (prepared) |handle| if (self.tlv_pipelines[index]) |pipeline| pipeline.discardBinauralExtension(handle);
                }
                for (self.tlv_rollback_prepared, 0..) |prepared, index| {
                    if (prepared) |handle| if (self.tlv_rollback_pipelines[index]) |pipeline| pipeline.discardBinauralExtension(handle);
                }
            }
            if (@hasDecl(Pipeline, "hptfSnapshotDiscard")) {
                for (self.hptf_prepared, 0..) |prepared, index| {
                    if (prepared) |handle| if (self.hptf_pipelines[index]) |pipeline| pipeline.hptfSnapshotDiscard(handle);
                }
                for (self.hptf_rollback_prepared, 0..) |prepared, index| {
                    if (prepared) |handle| if (self.hptf_pipelines[index]) |pipeline| pipeline.hptfSnapshotDiscard(handle);
                }
                if (self.hptf_snapshot) |snapshot| if (self.hptf_owner) |owner| owner.hptfSnapshotDestroy(snapshot);
                if (self.hptf_rollback_owns_snapshot) {
                    if (self.hptf_rollback_snapshot) |snapshot| if (self.hptf_owner) |owner| owner.hptfSnapshotDestroy(snapshot);
                }
            }
            self.arena.deinit();
        }

        pub fn prepare(
            self: *Self,
            pipelines: []const ?*Pipeline,
            request: std.json.Value,
            labels: []const []const u8,
            expected_channels: u32,
            convolution_supported: bool,
            current: ?live_binaural.Settings,
        ) !void {
            return self.prepareWithPrevious(pipelines, request, labels, expected_channels, convolution_supported, current, null, .{});
        }

        pub fn prepareWithPrevious(
            self: *Self,
            pipelines: []const ?*Pipeline,
            request: std.json.Value,
            labels: []const []const u8,
            expected_channels: u32,
            convolution_supported: bool,
            current: ?live_binaural.Settings,
            previous_hptf_snapshot: ?*anyopaque,
            previous_calibration: live_binaural.HeadphoneCalibration,
        ) !void {
            const allocator = self.arena.allocator();
            const headphones = try parseLiveBinaural(allocator, request, current);
            var first: ?*Pipeline = null;
            for (pipelines) |pipeline| {
                if (pipeline == null and current != null) return error.NoDspPipelineAvailable;
                if (first == null) first = pipeline;
            }
            const loader = first orelse return error.NoDspPipelineAvailable;
            var cfg = try parseLiveDspConfig(request);
            if (expected_channels > 0 and cfg.channels != expected_channels) return error.OutputDspChannelMismatch;
            if (current != null and cfg.channels != 2) return error.OutputDspChannelMismatch;
            if (cfg.channels > labels.len) return error.InvalidOutputConfig;

            var snapshot: ?Pipeline.ConvolutionSnapshot = null;
            defer if (snapshot) |*snap| snap.deinit();
            const preserve_convolution = try parseLivePreserveConvolution(request);
            if (current == null) {
                if (request.object.get("processing")) |processing_value| if (processing_value == .object) {
                    if (processing_value.object.get("headphoneCalibration")) |calibration_value| {
                        if (calibration_value != .null) {
                            if (live_binaural.HeadphoneCalibration.jsonIssue(calibration_value)) |issue| return issue.err;
                            const calibration = std.json.parseFromValueLeaky(live_binaural.HeadphoneCalibration, allocator, calibration_value, .{}) catch return error.InvalidBinauralConfig;
                            if (calibration.validationIssue()) |issue| return issue.err;
                            if (calibration.source != .bypass) return error.InvalidBinauralConfig;
                        }
                    }
                };
            }
            if (current != null and @hasDecl(Pipeline, "prepareBinauralExtension")) {
                const processing_has_calibration = request.object.get("processing") != null and jsonField(jsonField(request, "processing"), "headphoneCalibration") != .null;
                if (headphones.settings != null or processing_has_calibration or previous_calibration.source != .bypass or previous_calibration.compensationPolicy != .auto) {
                    const next = headphones.settings orelse current.?;
                    var calibration: ?live_binaural.HeadphoneCalibration = if (preserve_convolution) previous_calibration else null;
                    if (request.object.get("processing")) |processing_value| if (processing_value == .object) {
                        if (processing_value.object.get("headphoneCalibration")) |calibration_value| {
                            if (calibration_value != .null) {
                                if (live_binaural.HeadphoneCalibration.jsonIssue(calibration_value)) |issue| return issue.err;
                                calibration = std.json.parseFromValueLeaky(live_binaural.HeadphoneCalibration, allocator, calibration_value, .{}) catch return error.InvalidBinauralConfig;
                                if (calibration.?.validationIssue()) |issue| return issue.err;
                            }
                        }
                    };
                    self.tlv_pipelines = try allocator.alloc(?*Pipeline, pipelines.len);
                    self.tlv_prepared = try allocator.alloc(?*anyopaque, pipelines.len);
                    self.tlv_rollback_pipelines = try allocator.alloc(?*Pipeline, pipelines.len);
                    self.tlv_rollback_prepared = try allocator.alloc(?*anyopaque, pipelines.len);
                    @memset(self.tlv_pipelines, null);
                    @memset(self.tlv_prepared, null);
                    @memset(self.tlv_rollback_pipelines, null);
                    @memset(self.tlv_rollback_prepared, null);
                    for (pipelines, 0..) |maybe_pipeline, index| if (maybe_pipeline) |pipeline| {
                        self.tlv_pipelines[index] = pipeline;
                        self.tlv_rollback_pipelines[index] = pipeline;
                        var values: [5]u32 = undefined;
                        var entries: [5]live_binaural.TlvEntry = undefined;
                        var rollback_values: [5]u32 = undefined;
                        var rollback_entries: [5]live_binaural.TlvEntry = undefined;
                        const capabilities = pipeline.binauralCapabilities() catch 0;
                        if ((capabilities & (@as(u32, 1) << 12)) == 0 and (next.drrFrComp != 0 or next.preferenceTiltDbPerOct != 0)) {
                            return error.BinauralReloadUnavailable;
                        }
                        const count = try live_binaural.buildStartupExtensionEntries(next, calibration, capabilities, values[0..], entries[0..]);
                        if (count != 0) self.tlv_prepared[index] = try pipeline.prepareBinauralExtension(entries[0..count]);
                        const rollback_settings = current orelse next;
                        const rollback_count = try live_binaural.buildStartupExtensionEntries(rollback_settings, previous_calibration, capabilities, rollback_values[0..], rollback_entries[0..]);
                        if (rollback_count != 0) self.tlv_rollback_prepared[index] = try pipeline.prepareBinauralExtension(rollback_entries[0..rollback_count]);
                    };
                }
            }
            if (!preserve_convolution) {
                if (@hasDecl(Pipeline, "hptfSnapshotCreate")) {
                    var calibration: live_binaural.HeadphoneCalibration = .{};
                    if (request.object.get("processing")) |processing_value| if (processing_value == .object) {
                        if (processing_value.object.get("headphoneCalibration")) |calibration_value| {
                            if (live_binaural.HeadphoneCalibration.jsonIssue(calibration_value)) |issue| return issue.err;
                            calibration = std.json.parseFromValueLeaky(live_binaural.HeadphoneCalibration, allocator, calibration_value, .{}) catch return error.InvalidBinauralConfig;
                            if (calibration.validationIssue()) |issue| return issue.err;
                        }
                    };
                    var supports_hptf = true;
                    for (pipelines) |maybe_pipeline| if (maybe_pipeline) |pipeline| {
                        const capabilities = pipeline.binauralCapabilities() catch 0;
                        if ((capabilities & (@as(u32, 1) << 8)) == 0) supports_hptf = false;
                    };
                    if (calibration.source != .bypass and !supports_hptf) return error.BinauralReloadUnavailable;
                    if (current != null and supports_hptf and pipelines.len != 0) {
                        var wave: ?hptf_loader.HptfWave = null;
                        defer if (wave) |*loaded| loaded.deinit();
                        if (calibration.source != .bypass) {
                            const fir_path = calibration.firFile orelse return error.InvalidBinauralConfig;
                            wave = try hptf_loader.loadWavSecure(std.heap.page_allocator, fir_path, calibration.digest);
                        }
                        var hptf_snapshot: ?*anyopaque = null;
                        if (wave) |loaded| {
                            try loader.hptfSnapshotCreate(loaded.left.ptr, loaded.right.ptr, loaded.taps, &hptf_snapshot);
                        } else {
                            try loader.hptfSnapshotCreate(null, null, 0, &hptf_snapshot);
                        }
                        self.hptf_snapshot = hptf_snapshot;
                        self.hptf_owner = loader;
                        self.hptf_pipelines = try allocator.alloc(?*Pipeline, pipelines.len);
                        self.hptf_prepared = try allocator.alloc(?*anyopaque, pipelines.len);
                        @memset(self.hptf_pipelines, null);
                        @memset(self.hptf_prepared, null);
                        for (pipelines, 0..) |maybe_pipeline, index| if (maybe_pipeline) |pipeline| {
                            self.hptf_pipelines[index] = pipeline;
                            self.hptfSnapshotPrepareForPipeline(pipeline, hptf_snapshot orelse return error.BinauralReloadUnavailable, index) catch |err| {
                                return err;
                            };
                        };
                        if (pipelines.len > 1) {
                            var rollback: ?*anyopaque = previous_hptf_snapshot;
                            if (rollback == null) {
                                try loader.hptfSnapshotCreate(null, null, 0, &rollback);
                                self.hptf_rollback_owns_snapshot = true;
                            }
                            self.hptf_rollback_snapshot = rollback;
                            self.hptf_rollback_prepared = try allocator.alloc(?*anyopaque, pipelines.len);
                            @memset(self.hptf_rollback_prepared, null);
                            for (pipelines, 0..) |maybe_pipeline, index| if (maybe_pipeline) |pipeline| {
                                try pipeline.hptfSnapshotPrepare(rollback orelse return error.BinauralReloadUnavailable, &self.hptf_rollback_prepared[index]);
                            };
                        }
                    }
                }
            }
            if (convolution_supported and !preserve_convolution) {
                const parsed = try parseLiveConvolutionConfig(request);
                const conv = if (parsed) |c|
                    (if (c.enabled) c else ConvolutionConfig{ .enabled = false })
                else
                    ConvolutionConfig{ .enabled = false };
                snapshot = try loader.loadConvolutionSnapshot(conv, labels[0..cfg.channels]);
                cfg.conv_enabled = conv.enabled and conv.hasAnyFile();
            }
            const snap_ptr: ?*const Pipeline.ConvolutionSnapshot = if (snapshot) |*snap| snap else null;
            self.entries = try allocator.alloc(Entry, @min(pipelines.len, 32));
            for (pipelines) |maybe_pipeline| {
                if (maybe_pipeline) |pipeline| {
                    if (self.count >= self.entries.len) return error.InvalidOutputConfig;
                    self.entries[self.count] = if (headphones.decay_trim_s) |seconds| blk: {
                        if (!@hasDecl(Pipeline, "prepareLiveReloadWithDecay")) return error.BinauralReloadUnavailable;
                        break :blk try pipeline.prepareLiveReloadWithDecay(cfg, snap_ptr, headphones.params, seconds);
                    } else try pipeline.prepareLiveReload(cfg, snap_ptr, headphones.params);
                    self.count += 1;
                }
            }
            self.config = cfg;
        }

        fn hptfSnapshotPrepareForPipeline(self: *Self, pipeline: *Pipeline, snapshot: *anyopaque, index: usize) !void {
            try pipeline.hptfSnapshotPrepare(snapshot, &self.hptf_prepared[index]);
        }

        pub fn commit(self: *Self, gain: ?PcmGainChange) !processing.Config {
            if (@hasDecl(Pipeline, "hptfSnapshotCommit")) {
                for (self.hptf_prepared, 0..) |*prepared_hptf, index| {
                    if (prepared_hptf.*) |handle| if (self.hptf_pipelines[index]) |pipeline| {
                        pipeline.hptfSnapshotCommit(handle) catch |err| {
                            prepared_hptf.* = null;
                            for (self.hptf_prepared[index + 1 ..], index + 1..) |*remaining, next_index| {
                                if (remaining.*) |forward| {
                                    remaining.* = null;
                                    if (self.hptf_pipelines[next_index]) |next_pipeline| next_pipeline.hptfSnapshotDiscard(forward);
                                }
                            }
                            self.rollbackHptf();
                            return err;
                        };
                        prepared_hptf.* = null;
                    };
                }
            }
            if (@hasDecl(Pipeline, "commitBinauralExtension")) {
                for (self.tlv_prepared, 0..) |*prepared_tlv, index| if (prepared_tlv.*) |handle| if (self.tlv_pipelines[index]) |pipeline| {
                    pipeline.commitBinauralExtension(handle) catch |err| {
                        prepared_tlv.* = null;
                        for (self.tlv_prepared[index + 1 ..], index + 1..) |*remaining, next_index| {
                            if (remaining.*) |forward| {
                                remaining.* = null;
                                if (self.tlv_pipelines[next_index]) |next_pipeline| next_pipeline.discardBinauralExtension(forward);
                            }
                        }
                        self.rollbackTlv();
                        self.rollbackHptf();
                        return err;
                    };
                    prepared_tlv.* = null;
                };
            }
            const prepared = self.entries[0..self.count];
            if (gain) |change| {
                change.session.commitWithGain(change.db, prepared) catch |err| {
                    self.rollbackTlv();
                    self.rollbackHptf();
                    return err;
                };
            } else {
                for (prepared) |*entry| {
                    entry.commit() catch |err| {
                        self.rollbackTlv();
                        self.rollbackHptf();
                        return err;
                    };
                }
            }
            self.discardRollbackTlv();
            self.discardRollbackHptf();
            self.hptf_committed = self.hptf_snapshot != null;
            self.count = 0;
            return self.config;
        }

        fn rollbackHptf(self: *Self) void {
            if (!@hasDecl(Pipeline, "hptfSnapshotCommit")) return;
            for (self.hptf_rollback_prepared, 0..) |*rollback, index| if (rollback.*) |value| if (self.hptf_pipelines[index]) |pipeline| {
                rollback.* = null;
                pipeline.hptfSnapshotCommit(value) catch {};
            };
        }

        fn discardRollbackHptf(self: *Self) void {
            if (!@hasDecl(Pipeline, "hptfSnapshotDiscard")) return;
            for (self.hptf_rollback_prepared, 0..) |*rollback, index| if (rollback.*) |value| if (self.hptf_pipelines[index]) |pipeline| {
                rollback.* = null;
                pipeline.hptfSnapshotDiscard(value);
            };
        }

        fn rollbackTlv(self: *Self) void {
            if (!@hasDecl(Pipeline, "commitBinauralExtension")) return;
            for (self.tlv_rollback_prepared, 0..) |*rollback, index| if (rollback.*) |value| if (self.tlv_rollback_pipelines[index]) |pipeline| {
                rollback.* = null;
                pipeline.commitBinauralExtension(value) catch {};
            };
        }

        fn discardRollbackTlv(self: *Self) void {
            if (!@hasDecl(Pipeline, "discardBinauralExtension")) return;
            for (self.tlv_rollback_prepared, 0..) |*rollback, index| if (rollback.*) |value| if (self.tlv_rollback_pipelines[index]) |pipeline| {
                rollback.* = null;
                pipeline.discardBinauralExtension(value);
            };
        }

        pub fn takeCommittedHptfSnapshot(self: *Self) ?*anyopaque {
            if (!self.hptf_committed) return null;
            const snapshot = self.hptf_snapshot;
            self.hptf_snapshot = null;
            return snapshot;
        }
    };
}
