// Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! HTTP configuration, status, and live DSP reload. Never starts/stops sessions.
const std = @import("std");
const builtin = @import("builtin");
const Document = @import("config_document.zig");
const config_file = @import("config_file.zig");
const ProfileReload = @import("profile_reload.zig");
const u = @import("common.zig");
const backend = @import("backend.zig");
const fault_mod = @import("fault.zig");
const playback = @import("desktop_playback.zig");
const presets = @import("presets.zig");
const http_request = @import("http_request.zig");
const module_guard = @import("module_guard.zig");
const sofa_library_web = @import("sofa_library_web.zig");
const SocketIO = @import("socket_io.zig").SocketIO;
const c = @cImport({
    @cDefine("_WIN32_WINNT", "0x0A00");
    @cDefine("UNICODE", "1");
    @cDefine("_UNICODE", "1");
    @cInclude("../fsa-integration/native/web_contract.h");
});
const a = u.a;
// Predefined registry handles are tagged integers, not aligned HKEY objects.
extern "advapi32" fn RegOpenKeyExW(key: ?*anyopaque, subkey: [*:0]const u16, options: u32, access: u32, result: *c.HKEY) callconv(std.os.windows.WINAPI) c_long;

const ComGuid = extern struct {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [8]u8,
};
const PropertyKey = extern struct {
    fmtid: ComGuid,
    pid: u32,
};
const PropVariant = extern struct {
    vt: u16 = 0,
    wReserved1: u16 = 0,
    wReserved2: u16 = 0,
    wReserved3: u16 = 0,
    pwszVal: ?[*:0]u16 = null,
    _pad: u64 = 0,
};
const IPropertyStore = extern struct {
    vtbl: *const Vtbl,
    const Vtbl = extern struct {
        queryInterface: *const anyopaque,
        addRef: *const anyopaque,
        release: *const fn (*IPropertyStore) callconv(std.os.windows.WINAPI) u32,
        getCount: *const anyopaque,
        getAt: *const anyopaque,
        getValue: *const fn (*IPropertyStore, *const PropertyKey, *PropVariant) callconv(std.os.windows.WINAPI) i32,
    };
};
const IMMDevice = extern struct {
    vtbl: *const Vtbl,
    const Vtbl = extern struct {
        queryInterface: *const anyopaque,
        addRef: *const anyopaque,
        release: *const fn (*IMMDevice) callconv(std.os.windows.WINAPI) u32,
        // Activate is intentionally opaque: /api/web/endpoints is strictly read-only
        // and must never activate IAudioClient or disturb running playback.
        activate: *const anyopaque,
        openPropertyStore: *const fn (*IMMDevice, u32, *?*IPropertyStore) callconv(std.os.windows.WINAPI) i32,
        getId: *const fn (*IMMDevice, *?[*:0]u16) callconv(std.os.windows.WINAPI) i32,
    };
};
const IMMDeviceCollection = extern struct {
    vtbl: *const Vtbl,
    const Vtbl = extern struct {
        queryInterface: *const anyopaque,
        addRef: *const anyopaque,
        release: *const fn (*IMMDeviceCollection) callconv(std.os.windows.WINAPI) u32,
        getCount: *const fn (*IMMDeviceCollection, *u32) callconv(std.os.windows.WINAPI) i32,
        item: *const fn (*IMMDeviceCollection, u32, *?*IMMDevice) callconv(std.os.windows.WINAPI) i32,
    };
};
const IMMDeviceEnumerator = extern struct {
    vtbl: *const Vtbl,
    const Vtbl = extern struct {
        queryInterface: *const anyopaque,
        addRef: *const anyopaque,
        release: *const fn (*IMMDeviceEnumerator) callconv(std.os.windows.WINAPI) u32,
        enumAudioEndpoints: *const fn (*IMMDeviceEnumerator, u32, u32, *?*IMMDeviceCollection) callconv(std.os.windows.WINAPI) i32,
        getDefaultAudioEndpoint: *const fn (*IMMDeviceEnumerator, u32, u32, *?*IMMDevice) callconv(std.os.windows.WINAPI) i32,
    };
};
const CLSID_MMDeviceEnumerator = ComGuid{
    .data1 = 0xbcde0395,
    .data2 = 0xe52f,
    .data3 = 0x467c,
    .data4 = .{ 0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e },
};
const IID_IMMDeviceEnumerator = ComGuid{
    .data1 = 0xa95664d2,
    .data2 = 0x9614,
    .data3 = 0x4f35,
    .data4 = .{ 0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6 },
};
const PKEY_Device_FriendlyName = PropertyKey{
    .fmtid = .{
        .data1 = 0xa45c254e,
        .data2 = 0xdf1c,
        .data3 = 0x4efd,
        .data4 = .{ 0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0 },
    },
    .pid = 14,
};
extern "ole32" fn CoInitializeEx(pvReserved: ?*anyopaque, dwCoInit: u32) callconv(std.os.windows.WINAPI) i32;
extern "ole32" fn CoUninitialize() callconv(std.os.windows.WINAPI) void;
extern "ole32" fn CoCreateInstance(rclsid: *const ComGuid, pUnkOuter: ?*anyopaque, dwClsContext: u32, riid: *const ComGuid, ppv: *?*anyopaque) callconv(std.os.windows.WINAPI) i32;
extern "ole32" fn CoTaskMemFree(pv: ?*anyopaque) callconv(std.os.windows.WINAPI) void;
extern "ole32" fn PropVariantClear(pvar: *PropVariant) callconv(std.os.windows.WINAPI) i32;
const Context = struct { root: []const u8, home: []const u8, backend_runtime_dir: []const u8, fallback_web_dir: ?[]const u8 = null, allow_runtime_fallback: bool = false, ini: []const u8, port: u16, token: []const u8, owner: u32, language: []const u8 = "en", isolated_preview: bool = false, profiles: *ProfileReload, preset_cache: *PresetMetadataCache };

fn send(stream: std.net.Stream, code: u16, value: anytype) !void {
    const bytes = try u.json(value);
    defer a.free(bytes);
    try backend.sendResponse(stream, code, "application/json; charset=utf-8", bytes);
}
const revision = ProfileReload.revision;
fn iniPlayback(ctx: Context) ![]u8 {
    const path = try u.wide(ctx.ini);
    defer a.free(path);
    var result: [32768]u16 = undefined;
    const count = c.GetPrivateProfileStringW(std.unicode.utf8ToUtf16LeStringLiteral("NSP"), std.unicode.utf8ToUtf16LeStringLiteral("PlaybackConfig"), std.unicode.utf8ToUtf16LeStringLiteral(""), &result, result.len, path.ptr);
    if (count == result.len - 1) return error.ConfigPathTooLong;
    if (count > 0) {
        const text = try std.unicode.utf16LeToUtf8Alloc(a, result[0..count]);
        errdefer a.free(text);
        if (!std.fs.path.isAbsolute(text)) return error.InvalidConfigPath;
        const legacy = try u.join(&.{ std.fs.path.dirname(ctx.ini) orelse return error.InvalidConfigPath, "playback.json" });
        defer a.free(legacy);
        const normalized = try std.fs.path.resolve(a, &.{text});
        defer a.free(normalized);
        const old = try std.fs.path.resolve(a, &.{legacy});
        defer a.free(old);
        if (!std.ascii.eqlIgnoreCase(normalized, old)) return text;
        a.free(text);
    }
    return u.join(&.{ ctx.home, "playback.json" });
}
fn migratePlayback(ctx: Context) !void {
    const target = try iniPlayback(ctx);
    defer a.free(target);
    const default = try u.join(&.{ ctx.home, "playback.json" });
    defer a.free(default);
    if (!std.mem.eql(u8, target, default) or u.exists(target)) return;
    const legacy = try u.join(&.{ std.fs.path.dirname(ctx.ini) orelse return error.InvalidConfigPath, "playback.json" });
    defer a.free(legacy);
    const bytes = u.read(legacy) catch |err| switch (err) {
        error.FileNotFound => return,
        else => return err,
    };
    defer a.free(bytes);
    if (playback.parseConfined(a, bytes, ctx.root)) |parsed| {
        parsed.deinit();
    } else |err| if (err == error.UntrustedModulePath) {
        std.debug.print("Warning: legacy playback.json contains module paths outside the install root; elevated runtime will reject untrusted module paths\n", .{});
    }
    // Preserve even malformed JSON for repair through the existing API. Never
    // delete the source or replace an existing user configuration.
    try config_file.publishIfMissing(target, bytes);
}
fn configPath(ctx: Context, id: []const u8) ![]u8 {
    if (std.mem.eql(u8, id, "playback")) return iniPlayback(ctx);
    if (std.mem.eql(u8, id, "backend")) return u.join(&.{ ctx.home, "config.json" });
    return error.UnknownConfiguration;
}
fn validate(ctx: Context, id: []const u8, bytes: []const u8) !void {
    if (std.mem.eql(u8, id, "playback")) {
        var parsed = try playback.parseConfined(a, bytes, ctx.root);
        parsed.deinit();
    } else if (std.mem.eql(u8, id, "backend")) {
        _ = try backend.parseConfig(bytes);
    } else return error.UnknownConfiguration;
}
fn defaultPlayback(ctx: Context) ![]u8 {
    const bridge = try u.join(&.{ ctx.root, module_guard.defaultRelativePath(.bridge_dll) });
    defer a.free(bridge);
    const asio = try u.join(&.{ ctx.root, module_guard.defaultRelativePath(.asio_dll) });
    defer a.free(asio);
    const lira = try u.join(&.{ ctx.root, module_guard.defaultRelativePath(.renderer_dll) });
    defer a.free(lira);
    // Avoid adding absent optional backends to a newly created file.
    const defaults = playback.Config{ .bridgeDll = bridge, .asioDll = asio, .rendererDll = lira, .driver = "" };
    return std.json.stringifyAlloc(a, defaults, .{ .emit_null_optional_fields = false });
}
fn installedFile(allocator: std.mem.Allocator, root: []const u8, relative: []const u8) !?[]const u8 {
    const path = try std.fs.path.join(allocator, &.{ root, relative });
    const file = std.fs.cwd().openFile(path, .{}) catch return null;
    defer file.close();
    return if ((try file.stat()).kind == .file) path else null;
}
const FormDefaults = struct {
    stereoDownmixFilter: ?[]const u8,
    pcmCapture: struct { captureDll: ?[]const u8, ingressDll: ?[]const u8, inputEndpointId: ?[]const u8 },
    wasapiUpmix: struct { dllPath: ?[]const u8, modelPath: ?[]const u8, freeSurroundDll: ?[]const u8, cpuFallbackDll: ?[]const u8 },
};
fn formDefaults(ctx: Context, allocator: std.mem.Allocator) !FormDefaults {
    var endpoint: ?[]const u8 = null;
    if (fsaSnapshot(ctx)) |snapshot| {
        if (c.GetTickCount64() -| snapshot.observedMs <= 10000) {
            const id = try std.unicode.utf16LeToUtf8Alloc(allocator, std.mem.sliceTo(&snapshot.endpoint, 0));
            if (playback.validRenderEndpoint(id)) endpoint = id;
        }
    }
    const stereo = try std.fs.path.join(allocator, &.{ ctx.root, "build/nsp-product/profiles/Merula-Stereo-48k.nbf" });
    // Offer an installed profile only. Never rewrite a user's calibration
    // when selecting a renderer, changing devices, or loading old presets.
    const matrix = module_guard.resolveConfinedFileNoReparse(allocator, ctx.root, stereo) catch null;
    return .{
        .stereoDownmixFilter = matrix,
        .pcmCapture = .{
            .captureDll = try installedFile(allocator, ctx.root, module_guard.defaultRelativePath(.pcm_capture_dll)),
            .ingressDll = try installedFile(allocator, ctx.root, module_guard.defaultRelativePath(.pcm_ingress_dll)),
            .inputEndpointId = endpoint,
        },
        .wasapiUpmix = .{
            .dllPath = try installedFile(allocator, ctx.root, module_guard.defaultRelativePath(.upmix_dll)),
            .modelPath = try installedFile(allocator, ctx.root, module_guard.defaultRelativePath(.upmix_model)),
            .freeSurroundDll = try installedFile(allocator, ctx.root, module_guard.defaultRelativePath(.upmix_free_surround_dll)),
            .cpuFallbackDll = null,
        },
    };
}
const ValidationErrorDetail = struct {
    code: []const u8,
    field: ?[]const u8 = null,
    expected: ?[]const u8 = null,
};
fn validIpv4(text: []const u8, allow_loopback: bool) bool {
    var parts = std.mem.splitScalar(u8, text, '.');
    var octets: [4]u8 = undefined;
    for (&octets) |*v| {
        const part = parts.next() orelse return false;
        v.* = std.fmt.parseInt(u8, part, 10) catch return false;
    }
    if (parts.next() != null) return false;
    if (octets[0] == 0 or octets[0] >= 224) return false;
    if (!allow_loopback and octets[0] == 127) return false;
    return true;
}
fn validAbsPath(path: []const u8) bool {
    module_guard.validateSafeDrivePath(path) catch return false;
    return true;
}
fn describePlaybackError(allocator: std.mem.Allocator, err: anyerror, bytes: ?[]const u8) ValidationErrorDetail {
    const code = @errorName(err);
    if (err == error.DuplicateField) return .{ .code = code, .field = null, .expected = "Unique keys in every JSON object" };
    if (err == error.InvalidBinauralSampleRate) return .{ .code = code, .field = "sampleRate", .expected = "44100 | 48000 | 88200 | 96000 | 176400 | 192000" };
    var parsed_cfg: ?std.json.Parsed(playback.Config) = if (bytes) |raw| playback.parseProjected(allocator, raw) catch null else null;
    if (err == error.InvalidBinauralConfig and parsed_cfg == null and bytes != null) {
        var raw = u.parse(bytes.?) catch null;
        defer if (raw) |*p| p.deinit();
        if (raw) |p| {
            const raw_binaural = u.field(p.value, "binaural");
            if (raw_binaural != .null) {
                if (@import("binaural.zig").Settings.jsonIssue(raw_binaural)) |issue|
                    return .{ .code = code, .field = issue.field, .expected = issue.expected };
            }
            if (u.field(p.value, "outputProcessing") == .object) {
                if (@import("binaural.zig").HeadphoneCalibration.jsonIssue(u.field(u.field(p.value, "outputProcessing"), "headphoneCalibration"))) |issue|
                    return .{ .code = code, .field = issue.field, .expected = issue.expected };
            }
        }
    }
    defer if (parsed_cfg) |*p| p.deinit();

    if (err == error.InvalidBinauralConfig or err == error.BinauralBrirRequired or err == error.ExternalTrackerUnavailable or err == error.InvalidDesktopPlaybackPath) {
        if (parsed_cfg) |p| {
            if (p.value.outputProcessing) |processing| if (processing.headphoneCalibration) |calibration| {
                if (calibration.validationIssue()) |issue| if (issue.err == err)
                    return .{ .code = code, .field = issue.field, .expected = issue.expected };
            };
            if (p.value.binaural) |params| {
                if (params.validationIssue(p.value.binauralEnabled())) |issue| {
                    if (issue.err == err) return .{ .code = code, .field = issue.field, .expected = issue.expected };
                }
            }
        }
        if (err != error.InvalidDesktopPlaybackPath) return .{ .code = code, .field = "binaural", .expected = "Valid binaural settings" };
    }
    if (err == error.BinauralConflictsWithLsac) {
        if (parsed_cfg) |p| {
            if (p.value.notebookFilterFile != null) return .{ .code = code, .field = "notebookFilterFile" };
            if (p.value.notebookVirtualBass != null) return .{ .code = code, .field = "notebookVirtualBass" };
        }
        return .{ .code = code, .field = "lsac.enabled" };
    }
    if (err == error.BinauralRequiresStereo) {
        if (parsed_cfg) |p| {
            if (std.mem.eql(u8, p.value.outputBackend, "aoip")) return .{ .code = code, .field = "outputBackend" };
            if (!std.mem.eql(u8, p.value.outputLayout, "7.1.4")) return .{ .code = code, .field = "outputLayout" };
        }
        return .{ .code = code, .field = "channelOrder" };
    }
    if (err == error.LoudnessRequiresWasapi) return .{ .code = code, .field = "outputProcessing.loudness" };
    if (err == error.BinauralRequiresStereoDsp) {
        const field = if (parsed_cfg) |p| p.value.invalidStereoDspField() else null;
        return .{ .code = code, .field = field };
    }
    if (err == error.InvalidLoudnessProfile) {
        const field = if (parsed_cfg != null and parsed_cfg.?.value.lsacEnabled() and parsed_cfg.?.value.lsac != null) "lsac.loudness" else "outputProcessing.loudness";
        return .{ .code = code, .field = field };
    }
    if (err == error.UnifiedInputRequired) return .{ .code = code, .field = "sourcePolicy" };
    if (err == error.ReservedCustomLayoutNotReady or err == error.UnsupportedOutputLayout) return .{ .code = code, .field = "outputLayout" };
    if (err == error.InvalidRendererMode or err == error.RoarOptionsWithLiraBackend) return .{ .code = code, .field = "renderer" };
    if (err == error.ConflictingLsacConfig or err == error.LsacFilterRequired or err == error.LsacAdapterRequired) return .{ .code = code, .field = "lsac.filterFile" };
    if (err == error.LsacRequires714Wasapi) return .{ .code = code, .field = "outputLayout" };
    if (err == error.UpmixRequiresUnifiedPcm714) return .{ .code = code, .field = "wasapiUpmix.enabled" };
    if (err == error.UpmixPathRequired) {
        if (parsed_cfg) |p| {
            if (p.value.wasapiUpmix) |upmix| {
                if (upmix.dllPath == null) return .{ .code = code, .field = "wasapiUpmix.dllPath" };
                if (upmix.modelPath == null) return .{ .code = code, .field = "wasapiUpmix.modelPath" };
                if (upmix.freeSurroundDll == null) return .{ .code = code, .field = "wasapiUpmix.freeSurroundDll" };
            }
        }
        return .{ .code = code, .field = "wasapiUpmix.dllPath" };
    }
    if (err == error.UnifiedInputRequiresRoarStreamZero) {
        if (parsed_cfg) |p| if (p.value.sourceStream != 0) return .{ .code = code, .field = "sourceStream", .expected = "0" };
        return .{ .code = code, .field = "renderer" };
    }
    if (err == error.InvalidSourcePolicy or err == error.UnifiedInputConflictsWithDedicatedPcm or err == error.WasapiRequiresFixedSource) {
        return .{ .code = code, .field = "sourcePolicy" };
    }
    if (err == error.InvalidOutputBackend or err == error.PcmOutputRequiresWasapi) return .{ .code = code, .field = "outputBackend" };
    if (err == error.AoipConfigRequired) return .{ .code = code, .field = "aoip.interfaceIp" };
    if (err == error.AoipRequires48000) return .{ .code = code, .field = "sampleRate", .expected = "48000" };
    if (err == error.WasapiConfigRequired or err == error.InvalidWasapiEndpoint) return .{ .code = code, .field = "wasapi.endpointId" };
    if (err == error.InvalidWasapiMode) return .{ .code = code, .field = "wasapi.mode" };
    if (err == error.InvalidWasapiPeriod) return .{ .code = code, .field = "wasapi.periodFrames", .expected = "128..1920" };
    if (err == error.WasapiRequiresLsac48000) {
        if (parsed_cfg) |p| if (p.value.sampleRate != 48000) return .{ .code = code, .field = "sampleRate", .expected = "48000" };
        return .{ .code = code, .field = "renderer" };
    }
    if (err == error.InvalidPcmInputEndpoint or err == error.PcmInputEqualsOutput) return .{ .code = code, .field = "pcmCapture.inputEndpointId" };
    if (err == error.InvalidStereoGainDb) return .{ .code = code, .field = "pcmCapture.stereoGainDb", .expected = "-60..0 dB" };
    if (err == error.InvalidPaddedStereo) return .{ .code = code, .field = "pcmCapture.allowPaddedStereo", .expected = "Boolean" };
    if (err == error.PcmCaptureDisabled or err == error.BrowserIdentityRequiresPcm) return .{ .code = code, .field = "pcmCapture.enabled" };
    if (err == error.CustomRoutingRequired or err == error.InvalidSourceChannelCount) return .{ .code = code, .field = "routing.sourceChannelIndices.0" };
    if (err == error.CustomRoutingNeedsCustomOrder or err == error.DvsOrderRequires714 or err == error.UnknownOutputOrder) {
        return .{ .code = code, .field = "channelOrder" };
    }
    if (err == error.InvalidSourceChannel) {
        if (parsed_cfg) |p| {
            const count: usize = if (p.value.isStereoDevice()) 2 else if (p.value.preset()) |pr| pr.labels.len else |_| 12;
            if (p.value.routing) |route| {
                if (route.sourceChannelIndices) |indices| {
                    for (indices, 0..) |idx, i| {
                        if (idx >= count) {
                            const field = std.fmt.allocPrint(allocator, "routing.sourceChannelIndices.{d}", .{i}) catch "channelOrder";
                            return .{ .code = code, .field = field, .expected = "0..(channelCount-1)" };
                        }
                    }
                }
            }
        }
        return .{ .code = code, .field = "channelOrder", .expected = "0..(channelCount-1)" };
    }
    if (err == error.InvalidPhysicalChannelCount) return .{ .code = code, .field = "routing.physicalChannels.0", .expected = "One physical channel per layout channel" };
    if (err == error.InvalidPhysicalChannel) {
        if (parsed_cfg) |p| {
            if (p.value.routing) |route| {
                if (route.physicalChannels) |indices| {
                    for (indices, 0..) |idx, i| {
                        if (idx > 255) {
                            const field = std.fmt.allocPrint(allocator, "routing.physicalChannels.{d}", .{i}) catch "routing.physicalChannels.0";
                            return .{ .code = code, .field = field, .expected = "1..256" };
                        }
                    }
                }
            }
        }
        return .{ .code = code, .field = "routing.physicalChannels.0", .expected = "1..256" };
    }
    if (err == error.DuplicatePhysicalChannel) {
        if (parsed_cfg) |p| {
            if (p.value.routing) |route| {
                if (route.physicalChannels) |indices| {
                    for (indices, 0..) |idx, i| {
                        for (indices[0..i]) |prev| {
                            if (prev == idx) {
                                const field = std.fmt.allocPrint(allocator, "routing.physicalChannels.{d}", .{i}) catch "routing.physicalChannels.0";
                                return .{ .code = code, .field = field, .expected = "Unique 1-based physical channel per output slot" };
                            }
                        }
                    }
                }
            }
        }
        return .{ .code = code, .field = "routing.physicalChannels.0", .expected = "Unique 1-based physical channel per output slot" };
    }
    if (err == error.InvalidCalibrationChannelCount) {
        const field = if (parsed_cfg) |p| p.value.invalidCalibrationField() else null;
        return .{ .code = code, .field = field, .expected = "Calibration channel count must match output layout" };
    }
    if (err == error.OlrOptionsWithLiraBackend) return .{ .code = code, .field = "positionMapping.mode" };
    if (err == error.InvalidPositionMapping) {
        if (parsed_cfg) |p| {
            if (p.value.positionMapping) |mapping| {
                if (!std.mem.eql(u8, mapping.mode, "scaled") and !std.mem.eql(u8, mapping.mode, "direction")) {
                    return .{ .code = code, .field = "positionMapping.mode" };
                }
            }
        }
        return .{ .code = code, .field = "positionMapping.reference" };
    }
    if (err == error.InvalidVirtualBass) {
        if (parsed_cfg) |p| {
            if (p.value.virtualBass()) |bass| {
                if (!std.math.isFinite(bass.amount) or bass.amount < 0 or bass.amount > 0.5) {
                    return .{ .code = code, .field = "lsac.virtualBass.amount", .expected = "0..0.5" };
                }
            }
        }
        return .{ .code = code, .field = "lsac.virtualBass.highpassHz", .expected = "0 or 80..180" };
    }
    if (err == error.InvalidAoipIp) {
        if (parsed_cfg) |p| {
            if (p.value.aoip) |aoip| {
                const master = std.mem.trim(u8, aoip.masterIp, " \t\r\n");
                if (master.len != 0 and !validIpv4(master, true)) {
                    return .{ .code = code, .field = "aoip.masterIp", .expected = "Valid unicast IPv4 or empty" };
                }
            }
        }
        return .{ .code = code, .field = "aoip.interfaceIp", .expected = "Valid non-loopback unicast IPv4" };
    }
    if (err == error.InvalidAoipConfig) {
        if (parsed_cfg) |p| {
            if (p.value.aoip) |aoip| {
                if (aoip.txLatencyUs < 250 or aoip.txLatencyUs > 100000) return .{ .code = code, .field = "aoip.txLatencyUs", .expected = "250..100000" };
                if (aoip.framesPerPacket != 0 and (aoip.framesPerPacket < 2 or aoip.framesPerPacket > 256)) return .{ .code = code, .field = "aoip.framesPerPacket", .expected = "0 or 2..256" };
                var mac_ok = aoip.mac.len == 12;
                if (mac_ok) {
                    for (aoip.mac) |ch| {
                        if (!std.ascii.isHex(ch)) {
                            mac_ok = false;
                            break;
                        }
                    }
                }
                if (!mac_ok) return .{ .code = code, .field = "aoip.mac", .expected = "12 hexadecimal characters" };
                var name_ok = aoip.name.len > 0 and aoip.name.len <= 31;
                if (name_ok) {
                    for (aoip.name) |ch| {
                        if (ch < 32 or ch > 126) {
                            name_ok = false;
                            break;
                        }
                    }
                }
                if (!name_ok) return .{ .code = code, .field = "aoip.name", .expected = "1..31 printable ASCII characters" };
                if (aoip.prebufferFrames < 32 or aoip.prebufferFrames > 4800) return .{ .code = code, .field = "aoip.prebufferFrames", .expected = "32..4800" };
            }
        }
        return .{ .code = code, .field = "aoip.interfaceIp", .expected = "Valid AoIP network parameters" };
    }
    if (err == error.InvalidDesktopPlayback) {
        if (parsed_cfg) |p| {
            const v = p.value;
            if (!std.mem.eql(u8, v.renderer, "roar") and !std.mem.eql(u8, v.renderer, "olr") and !std.mem.eql(u8, v.renderer, "lira") and !v.binauralEnabled()) {
                return .{ .code = code, .field = "renderer" };
            }
            if (std.mem.eql(u8, v.outputBackend, "asio")) {
                if (!std.mem.startsWith(u8, v.driver, "asio:") or v.driver.len > 4095 or std.mem.indexOfScalar(u8, v.driver, 0) != null) {
                    return .{ .code = code, .field = "driver", .expected = "asio:{CLSID}" };
                }
                if (v.bufferFrames > 65536) return .{ .code = code, .field = "bufferFrames", .expected = "0..65536" };
                if (v.prebufferFrames > 48000) return .{ .code = code, .field = "prebufferFrames", .expected = "0..48000" };
            }
            if (v.sourceStream > 3) return .{ .code = code, .field = "sourceStream", .expected = "0..3" };
            if (!std.math.isFinite(v.sampleRate) or v.sampleRate < 8000 or v.sampleRate > 384000) return .{ .code = code, .field = "sampleRate", .expected = "8000..384000" };
            if (!std.math.isFinite(v.master) or v.master < 0 or v.master > 16) return .{ .code = code, .field = "master", .expected = "0..16" };
            if (v.drainTimeoutMs == 0) return .{ .code = code, .field = "drainTimeoutMs", .expected = ">= 1" };
            if (!std.mem.eql(u8, v.channelOrder, "olr") and !std.mem.eql(u8, v.channelOrder, "dvs-speakers") and !std.mem.eql(u8, v.channelOrder, "custom")) {
                return .{ .code = code, .field = "channelOrder" };
            }
        }
        return .{ .code = code, .field = "driver", .expected = "Valid playback settings" };
    }
    if (err == error.InvalidDesktopPlaybackPath) {
        if (parsed_cfg) |p| {
            const v = p.value;
            if (v.lsacEnabled()) {
                if (v.filterFile()) |f| if (!validAbsPath(f)) return .{ .code = code, .field = if (v.lsac == null) "notebookFilterFile" else "lsac.filterFile", .expected = "Absolute file path" };
            }
            // parseConfined resolves omitted installation paths before validation.
            // Never blame an empty DLL override for a path supplied by the user.
            if (v.outputProcessing) |op| if (op.convolution) |conv| {
                if (conv.globalFile) |f| if (f.len != 0 and !validAbsPath(f))
                    return .{ .code = code, .field = "outputProcessing.convolution.globalFile", .expected = "Absolute file path" };
                if (conv.channelFiles) |files| {
                    inline for (comptime std.meta.fieldNames(playback.ConvolutionChannelFiles)) |name| {
                        if (@field(files, name)) |f| if (f.len != 0 and !validAbsPath(f))
                            return .{ .code = code, .field = "outputProcessing.convolution.channelFiles." ++ name, .expected = "Absolute file path" };
                    }
                }
            };
            if (v.wasapiUpmix) |upmix| if (upmix.enabled) {
                if (upmix.dllPath) |f| if (f.len != 0 and !validAbsPath(f)) return .{ .code = code, .field = "wasapiUpmix.dllPath", .expected = "Absolute file path" };
                if (upmix.modelPath) |f| if (f.len != 0 and !validAbsPath(f)) return .{ .code = code, .field = "wasapiUpmix.modelPath", .expected = "Absolute file path" };
                if (upmix.freeSurroundDll) |f| if (f.len != 0 and !validAbsPath(f)) return .{ .code = code, .field = "wasapiUpmix.freeSurroundDll", .expected = "Absolute file path" };
                if (upmix.cpuFallbackDll) |f| if (!validAbsPath(f)) return .{ .code = code, .field = "wasapiUpmix.cpuFallbackDll", .expected = "Absolute file path" };
            };
            if (std.mem.eql(u8, v.outputBackend, "wasapi")) {
                if (v.wasapi) |w| if (w.dllPath.len != 0 and !validAbsPath(w.dllPath)) return .{ .code = code, .field = "wasapi.dllPath", .expected = "Absolute file path" };
            } else if (std.mem.eql(u8, v.outputBackend, "asio")) {
                if (v.asioDll.len != 0 and !validAbsPath(v.asioDll)) return .{ .code = code, .field = "asioDll", .expected = "Absolute file path" };
            }
            if (v.pcmCapture) |capture| if (capture.enabled) {
                if (capture.captureDll.len != 0 and !validAbsPath(capture.captureDll)) return .{ .code = code, .field = "pcmCapture.captureDll", .expected = "Absolute file path" };
                if (capture.ingressDll.len != 0 and !validAbsPath(capture.ingressDll)) return .{ .code = code, .field = "pcmCapture.ingressDll", .expected = "Absolute file path" };
            };
            if (v.bridgeDll.len != 0 and !validAbsPath(v.bridgeDll)) return .{ .code = code, .field = "bridgeDll", .expected = "Absolute file path" };
            if (v.rendererDll.len != 0 and !validAbsPath(v.rendererDll)) return .{ .code = code, .field = "rendererDll", .expected = "Absolute file path" };
        }
        return .{ .code = code, .field = null, .expected = "Absolute local path (at most 1024 UTF-8 bytes)" };
    }
    if (err == error.InvalidOutputConfig) {
        if (parsed_cfg) |p| {
            const v = p.value;
            const proc = v.processingConfig();
            const use_lsac = v.lsacEnabled();
            const limiter_prefix = if (use_lsac and v.lsac != null and v.lsac.?.limiter != null) "lsac.limiter" else "outputProcessing.limiter";
            const gain_field = if (use_lsac and v.lsac != null and v.lsac.?.gain != null) "lsac.gain" else "master";
            const adapter = if (use_lsac) v.lsac else null;
            if (!std.math.isFinite(proc.master) or proc.master < 0 or proc.master > 16) return .{ .code = code, .field = gain_field, .expected = "0..16" };
            if (!std.math.isFinite(proc.ceiling) or proc.ceiling <= 0 or proc.ceiling > 1) {
                const f = std.fmt.allocPrint(allocator, "{s}.ceiling", .{limiter_prefix}) catch "outputProcessing.limiter.ceiling";
                return .{ .code = code, .field = f, .expected = "(0, 1]" };
            }
            if (!std.math.isFinite(proc.release_ms) or proc.release_ms < 0 or proc.release_ms > 10000) {
                const f = std.fmt.allocPrint(allocator, "{s}.releaseMs", .{limiter_prefix}) catch "outputProcessing.limiter.releaseMs";
                return .{ .code = code, .field = f, .expected = "0..10000" };
            }
            if (proc.lookahead_frames > 4800) {
                const f = std.fmt.allocPrint(allocator, "{s}.lookaheadFrames", .{limiter_prefix}) catch "outputProcessing.limiter.lookaheadFrames";
                return .{ .code = code, .field = f, .expected = "0..4800" };
            }
            for (0..proc.channels) |ch| {
                if (!std.math.isFinite(proc.trim[ch]) or proc.trim[ch] < 0 or proc.trim[ch] > 16) {
                    const prefix = if (adapter != null and adapter.?.trim != null) "lsac" else "outputProcessing";
                    const f = std.fmt.allocPrint(allocator, "{s}.trim.{d}", .{ prefix, ch }) catch "outputProcessing.trim.0";
                    return .{ .code = code, .field = f, .expected = "0..16" };
                }
                if (proc.delay_frames[ch] > 48000) {
                    const prefix = if (adapter != null and adapter.?.delayFrames != null) "lsac" else "outputProcessing";
                    const f = std.fmt.allocPrint(allocator, "{s}.delayFrames.{d}", .{ prefix, ch }) catch "outputProcessing.delayFrames.0";
                    return .{ .code = code, .field = f, .expected = "0..48000" };
                }
            }
            if (v.outputProcessing) |op| {
                if (op.convolution) |conv| {
                    if (!std.math.isFinite(conv.gainDb) or conv.gainDb < -24 or conv.gainDb > 24) {
                        return .{ .code = code, .field = "outputProcessing.convolution.gainDb", .expected = "-24..24" };
                    }
                }
                if (op.eq) |eq| {
                    if (!std.math.isFinite(eq.preampDb) or eq.preampDb < -24 or eq.preampDb > 24) {
                        return .{ .code = code, .field = "outputProcessing.eq.preampDb", .expected = "-24..24" };
                    }
                    if (eq.globalBands) |bands| {
                        if (bands.len > @import("output_processing.zig").max_eq_bands) {
                            return .{ .code = code, .field = "outputProcessing.eq.globalBands", .expected = "0..16 bands" };
                        }
                        for (bands, 0..) |band, i| {
                            if (@import("output_processing.zig").EqFilterType.fromName(band.type) == null) {
                                const f = std.fmt.allocPrint(allocator, "outputProcessing.eq.globalBands.{d}.type", .{i}) catch "outputProcessing.eq.globalBands.0.type";
                                return .{ .code = code, .field = f, .expected = "PK, LS, HS, LP, HP, NO, or AP" };
                            }
                            if (!std.math.isFinite(band.frequencyHz) or band.frequencyHz < 10 or band.frequencyHz > 23900) {
                                const f = std.fmt.allocPrint(allocator, "outputProcessing.eq.globalBands.{d}.frequencyHz", .{i}) catch "outputProcessing.eq.globalBands.0.frequencyHz";
                                return .{ .code = code, .field = f, .expected = "10..23900" };
                            }
                            if (!std.math.isFinite(band.gainDb) or band.gainDb < -24 or band.gainDb > 24) {
                                const f = std.fmt.allocPrint(allocator, "outputProcessing.eq.globalBands.{d}.gainDb", .{i}) catch "outputProcessing.eq.globalBands.0.gainDb";
                                return .{ .code = code, .field = f, .expected = "-24..24" };
                            }
                            if (!std.math.isFinite(band.q) or band.q < 0.1 or band.q > 30) {
                                const f = std.fmt.allocPrint(allocator, "outputProcessing.eq.globalBands.{d}.q", .{i}) catch "outputProcessing.eq.globalBands.0.q";
                                return .{ .code = code, .field = f, .expected = "0.1..30" };
                            }
                        }
                    }
                    if (eq.channelBands) |cb| {
                        for (playback.speaker_channel_names) |ch_name| {
                            if (cb.get(ch_name)) |bands| {
                                if (bands.len > @import("output_processing.zig").max_eq_bands) {
                                    const f = std.fmt.allocPrint(allocator, "outputProcessing.eq.channelBands.{s}", .{ch_name}) catch "outputProcessing.eq.channelBands";
                                    return .{ .code = code, .field = f, .expected = "0..16 bands" };
                                }
                                for (bands, 0..) |band, i| {
                                    if (@import("output_processing.zig").EqFilterType.fromName(band.type) == null) {
                                        const f = std.fmt.allocPrint(allocator, "outputProcessing.eq.channelBands.{s}.{d}.type", .{ ch_name, i }) catch "outputProcessing.eq.channelBands";
                                        return .{ .code = code, .field = f, .expected = "PK, LS, HS, LP, HP, NO, or AP" };
                                    }
                                    if (!std.math.isFinite(band.frequencyHz) or band.frequencyHz < 10 or band.frequencyHz > 23900) {
                                        const f = std.fmt.allocPrint(allocator, "outputProcessing.eq.channelBands.{s}.{d}.frequencyHz", .{ ch_name, i }) catch "outputProcessing.eq.channelBands";
                                        return .{ .code = code, .field = f, .expected = "10..23900" };
                                    }
                                    if (!std.math.isFinite(band.gainDb) or band.gainDb < -24 or band.gainDb > 24) {
                                        const f = std.fmt.allocPrint(allocator, "outputProcessing.eq.channelBands.{s}.{d}.gainDb", .{ ch_name, i }) catch "outputProcessing.eq.channelBands";
                                        return .{ .code = code, .field = f, .expected = "-24..24" };
                                    }
                                    if (!std.math.isFinite(band.q) or band.q < 0.1 or band.q > 30) {
                                        const f = std.fmt.allocPrint(allocator, "outputProcessing.eq.channelBands.{s}.{d}.q", .{ ch_name, i }) catch "outputProcessing.eq.channelBands";
                                        return .{ .code = code, .field = f, .expected = "0.1..30" };
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        return .{ .code = code, .field = "master", .expected = "Valid DSP processing parameters" };
    }
    if (err == error.UntrustedModulePath) return .{ .code = code, .field = null, .expected = "Allowlisted module path inside installation root" };
    if (err == error.InvalidPresetName) return .{ .code = code, .field = "name", .expected = "1..64 safe filename characters without path separators, '..', control characters, or reserved Windows names" };
    if (err == error.PresetNotFound) return .{ .code = code, .field = "name", .expected = "Existing preset name" };
    if (err == error.PresetAlreadyExists) return .{ .code = code, .field = "name", .expected = "Unique preset name or explicit overwrite=true" };
    return .{ .code = code, .field = null, .expected = "Valid JSON matching playback configuration schema" };
}
fn describeValidationError(allocator: std.mem.Allocator, id: []const u8, err: anyerror, bytes: ?[]const u8) ValidationErrorDetail {
    if (std.mem.eql(u8, id, "backend")) {
        if (err == error.DuplicateField) return .{ .code = "DuplicateField", .field = null, .expected = "Unique keys in every JSON object" };
        if (err == error.InvalidConfig) {
            if (bytes) |raw| {
                var parsed = std.json.parseFromSlice(backend.Config, allocator, raw, .{ .allocate = .alloc_always }) catch null;
                defer if (parsed) |*p| p.deinit();
                if (parsed) |p| {
                    if (p.value.version != 1) return .{ .code = "InvalidConfig", .field = "version", .expected = "1" };
                    if (!backend.validFormat(p.value.spatialFormat)) return .{ .code = "InvalidConfig", .field = "spatialFormat", .expected = "Supported Windows spatial format" };
                }
            }
        }
        return .{ .code = @errorName(err), .field = null, .expected = "Valid backend defaults configuration" };
    }
    return describePlaybackError(allocator, err, bytes);
}
fn sendValidationError(stream: std.net.Stream, detail: ValidationErrorDetail) !void {
    try send(stream, 400, .{ .@"error" = detail.code, .field = detail.field, .expected = detail.expected });
}
fn getConfig(ctx: Context, id: []const u8, stream: std.net.Stream) !void {
    const path = try configPath(ctx, id);
    defer a.free(path);
    const saved = u.read(path) catch |err| switch (err) {
        error.FileNotFound => null,
        else => return err,
    };
    defer if (saved) |bytes| a.free(bytes);
    const defaults = if (saved == null) (if (std.mem.eql(u8, id, "playback")) try defaultPlayback(ctx) else try u.json(backend.Config{})) else null;
    defer if (defaults) |bytes| a.free(bytes);
    const bytes = saved orelse defaults.?;
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const suggestions = if (std.mem.eql(u8, id, "playback")) try formDefaults(ctx, arena.allocator()) else null;
    // Preserve malformed files for repair rather than replacing them with defaults.
    var parsed = Document.parse(a, bytes) catch |err| {
        const code: []const u8 = if (err == error.DuplicateField) "DuplicateField" else "InvalidJson";
        const expected: []const u8 = if (err == error.DuplicateField) "Unique keys in every JSON object" else "Valid JSON object";
        const detail = ValidationErrorDetail{ .code = code, .field = null, .expected = expected };
        return send(stream, 200, .{ .id = id, .path = path, .exists = saved != null, .revision = &revision(saved), .config = @as(?u.Value, null), .raw = bytes, .validationError = code, .validationErrorDetail = detail, .formDefaults = suggestions, .apply = "saved-only" });
    };
    defer parsed.deinit();
    var validation_error: ?[]const u8 = null;
    var validation_detail: ?ValidationErrorDetail = null;
    validate(ctx, id, bytes) catch |err| {
        validation_error = @errorName(err);
        validation_detail = describeValidationError(arena.allocator(), id, err, bytes);
    };
    // The browser needs original number tokens before it can safely edit a
    // file. JSON.parse alone may round an inactive draft on an unrelated save.
    try send(stream, 200, .{ .id = id, .path = path, .exists = saved != null, .revision = &revision(saved), .config = parsed.value.root, .raw = saved, .validationError = validation_error, .validationErrorDetail = validation_detail, .formDefaults = suggestions, .apply = if (std.mem.eql(u8, id, "playback")) "fsa-restart-for-output" else "backend-restart" });
}
const TestHooks = struct {
    active_write_locks: std.atomic.Value(usize) = std.atomic.Value(usize).init(0),
    total_lock_acquires: std.atomic.Value(usize) = std.atomic.Value(usize).init(0),
    ipc_saw_lock_held: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    resolve_log_path_calls: std.atomic.Value(usize) = std.atomic.Value(usize).init(0),
    status_fn: ?*const fn (Context) ?[]u8 = null,
    reload_fn: ?*const fn (Context, playback.Config, []const u8, bool) anyerror![]u8 = null,

    fn reset(self: *TestHooks) void {
        self.active_write_locks.store(0, .release);
        self.total_lock_acquires.store(0, .release);
        self.ipc_saw_lock_held.store(false, .release);
        self.resolve_log_path_calls.store(0, .release);
        self.status_fn = null;
        self.reload_fn = null;
    }

    fn noteIpc(self: *TestHooks) void {
        if (self.active_write_locks.load(.acquire) != 0) {
            self.ipc_saw_lock_held.store(true, .release);
        }
    }
};

var test_hooks: if (builtin.is_test) TestHooks else void = if (builtin.is_test) .{} else {};

const PlaybackLock = struct {
    inner: config_file.WriteLock,

    fn acquire(path: []const u8) !PlaybackLock {
        const inner = try config_file.WriteLock.acquire(path);
        if (builtin.is_test) {
            _ = test_hooks.active_write_locks.fetchAdd(1, .acq_rel);
            _ = test_hooks.total_lock_acquires.fetchAdd(1, .acq_rel);
        }
        return .{ .inner = inner };
    }

    fn release(self: PlaybackLock) void {
        if (builtin.is_test) {
            _ = test_hooks.active_write_locks.fetchSub(1, .acq_rel);
        }
        self.inner.release();
    }
};

const PriorConfig = struct {
    bytes: ?[]u8,
    fn deinit(self: PriorConfig) void {
        if (self.bytes) |value| a.free(value);
    }
    fn writeBackup(self: PriorConfig, path: []const u8) !void {
        if (self.bytes) |value| {
            const backup = try u.fmt("{s}.bak", .{path});
            defer a.free(backup);
            try u.write(backup, value);
        }
    }
};
fn checkRevision(path: []const u8, expected_revision: []const u8) !PriorConfig {
    const prior = u.read(path) catch |err| if (err == error.FileNotFound) null else return err;
    if (!std.mem.eql(u8, expected_revision, &revision(prior))) {
        if (prior) |value| a.free(value);
        return error.RevisionConflict;
    }
    return .{ .bytes = prior };
}
fn writeWithRevisionCheck(path: []const u8, expected_revision: []const u8, write_backup: bool, bytes: []const u8) !void {
    const lock = try PlaybackLock.acquire(path);
    defer lock.release();
    const prior = try checkRevision(path, expected_revision);
    defer prior.deinit();
    if (write_backup) try prior.writeBackup(path);
    try u.write(path, bytes);
}
const BackendStatus = struct {
    observed: ?std.json.Parsed(u.Value) = null,
    running: bool = false,
    active_revision: ?[]const u8 = null,
    active_playback: ?std.json.Parsed(playback.Config) = null,
    fn query(ctx: Context) BackendStatus {
        const reply = queryBackendStatusRaw(ctx) orelse return .{};
        defer a.free(reply);
        var observed = u.parse(reply) catch return .{};
        if (!std.mem.eql(u8, u.string(u.field(observed.value, "sessionState")) catch "", "running")) {
            observed.deinit();
            return .{};
        }
        const session_val = u.field(observed.value, "session");
        const active_val = u.field(session_val, "playback");
        const active_playback = if (active_val != .null) playback.parseValue(a, active_val) catch null else null;
        return .{ .observed = observed, .running = true, .active_revision = u.string(u.field(session_val, "activeConfigurationRevision")) catch null, .active_playback = active_playback };
    }
    fn deinit(self: *BackendStatus) void {
        if (self.active_playback) |*parsed| parsed.deinit();
        if (self.observed) |*parsed| parsed.deinit();
    }
};
const LiveReloadResult = struct {
    parsed: ?std.json.Parsed(u.Value) = null,
    active_rev: ?[]const u8 = null,
    pending_rev: ?[]const u8 = null,
    dsp_err: ?[]const u8 = null,
    applied_live: bool = false,
    pending_live: bool = false,
    rolled_back: bool = false,
    apply_state: []const u8 = "next-session",
    fn request(ctx: Context, next_playback: playback.Config, new_rev: []const u8, preserve_convolution: bool) !LiveReloadResult {
        if (builtin.is_test) {
            test_hooks.noteIpc();
            if (test_hooks.reload_fn) |hook| {
                const mocked = try hook(ctx, next_playback, new_rev, preserve_convolution);
                defer a.free(mocked);
                return fromReply(mocked, new_rev);
            }
        }
        const reloaded = try backend.requestWeb(ctx.backend_runtime_dir, ctx.fallback_web_dir, ctx.allow_runtime_fallback, "reload-dsp", .{
            .playback = next_playback,
            .revision = new_rev,
            .preserveConvolution = preserve_convolution,
        });
        defer a.free(reloaded);
        return fromReply(reloaded, new_rev);
    }
    fn fromReply(reply: []const u8, new_rev: []const u8) !LiveReloadResult {
        const parsed = try u.parse(reply);
        errdefer parsed.deinit();
        const session = u.field(parsed.value, "session");
        if (session != .object) return error.DspReloadFailed;
        const active_rev: ?[]const u8 = u.string(u.field(session, "activeConfigurationRevision")) catch null;
        const pending_rev: ?[]const u8 = u.string(u.field(session, "pendingConfigurationRevision")) catch null;
        const dsp_err: ?[]const u8 = u.string(u.field(session, "dspReloadError")) catch null;
        const pending_live = dsp_err == null and (if (pending_rev) |rev| std.mem.eql(u8, rev, new_rev) else false);
        const applied_live = dsp_err == null and !pending_live and (if (active_rev) |rev| std.mem.eql(u8, rev, new_rev) else false);
        const apply_state: []const u8 = if (dsp_err != null) "live-failed" else if (pending_live) "live-pending" else if (applied_live) "live-applied" else "next-session";
        return .{ .parsed = parsed, .active_rev = active_rev, .pending_rev = pending_rev, .dsp_err = dsp_err, .applied_live = applied_live, .pending_live = pending_live, .apply_state = apply_state };
    }
    fn deinit(self: *LiveReloadResult) void {
        if (self.parsed) |*value| value.deinit();
    }
};

/// Persistent updates share the write lock with ordinary saves and preset
/// activation only for local disk operations; never hold the file lock across
/// network I/O. Only a profile change begins a rollback chain. Other live DSP
/// edits preserve their existing saved-draft semantics.
fn publishLive(ctx: Context, path: []const u8, expected_revision: []const u8, write_backup: bool, bytes: []const u8, next: playback.Config, baseline: BackendStatus) !LiveReloadResult {
    const active = baseline.active_playback.?.value;
    const digest = revision(bytes);
    const replacing = backend.binauralFilesChanged(active, next);
    var ticket: u64 = 0;
    var session: []const u8 = "";
    {
        const lock = try PlaybackLock.acquire(path);
        defer lock.release();
        const prior = try checkRevision(path, expected_revision);
        defer prior.deinit();
        if (write_backup) try prior.writeBackup(path);
        if (replacing or ctx.profiles.pending.load(.acquire) != 0) {
            session = try u.string(u.field(u.field(baseline.observed.?.value, "session"), "id"));
            ticket = try ctx.profiles.stage(path, session, prior.bytes, digest, baseline.active_revision, replacing);
            errdefer ctx.profiles.unstage(ticket);
            try u.write(path, bytes);
        } else {
            try u.write(path, bytes);
        }
    }
    if (ticket == 0) {
        return LiveReloadResult.request(ctx, next, &digest, false) catch error.DspReloadFailed;
    }
    var result = LiveReloadResult.request(ctx, next, &digest, false) catch recover: {
        // A lost HTTP reply is not proof that the controller rejected the
        // request. Check the revision without resubmitting the file import.
        if (queryBackendStatusRaw(ctx)) |raw| {
            defer a.free(raw);
            if (LiveReloadResult.fromReply(raw, &digest)) |status_reply| {
                var candidate = status_reply;
                const id = u.string(u.field(u.field(candidate.parsed.?.value, "session"), "id")) catch "";
                if (std.mem.eql(u8, id, session)) break :recover candidate;
                candidate.deinit();
            } else |_| {}
        }
        break :recover LiveReloadResult{};
    };
    ctx.profiles.submitted(ticket);
    if (!result.pending_live) {
        if (!result.applied_live) {
            if (result.pending_rev != null) {
                defer result.deinit();
                // An earlier request is still in flight. Keep monitoring its
                // outcome instead of discarding its rollback snapshots.
                if (ctx.profiles.targets(ticket, path, session)) {
                    const lock = try PlaybackLock.acquire(path);
                    defer lock.release();
                    try ctx.profiles.rejectLatest(ticket, path);
                }
                return error.DspReloadBusy;
            }
            errdefer result.deinit();
            if (ctx.profiles.targets(ticket, path, session)) {
                const lock = try PlaybackLock.acquire(path);
                defer lock.release();
                try ctx.profiles.settle(ticket, path, session, result.active_rev orelse baseline.active_revision, true);
            }
            result.rolled_back = true;
            return result;
        }
        ctx.profiles.forget(ticket);
    }
    return result;
}

/// A poll is tied to the generation captured before requesting status. It
/// cannot settle a later edit. Never keep a file lock across network I/O.
fn settleProfiles(ctx: Context, ticket: u64, observed: u.Value) !void {
    if (ticket == 0) return;
    const state = try u.string(u.field(observed, "sessionState"));
    if (!std.mem.eql(u8, state, "running")) return ctx.profiles.forget(ticket);
    const session = u.field(observed, "session");
    if (u.field(session, "pendingConfigurationRevision") != .null) return;
    const id = try u.string(u.field(session, "id"));
    const active = u.string(u.field(session, "activeConfigurationRevision")) catch null;
    const failed = u.field(session, "dspReloadError") == .string;
    const path = try configPath(ctx, "playback");
    defer a.free(path);
    if (!ctx.profiles.targets(ticket, path, id)) return;
    const lock = try PlaybackLock.acquire(path);
    defer lock.release();
    try ctx.profiles.settle(ticket, path, id, active, failed);
}

fn pollProfiles(ctx: Context, ticket: u64) void {
    defer ctx.profiles.polling.store(false, .release);
    const reply = queryBackendStatusRaw(ctx) orelse return;
    defer a.free(reply);
    var observed = u.parse(reply) catch return;
    defer observed.deinit();
    settleProfiles(ctx, ticket, observed.value) catch {};
}

const PlaybackApplyBase = struct {
    id: []const u8 = "playback",
    path: []const u8,
    exists: bool = true,
    revision: []const u8,
    config: u.Value,
    validationError: ?[]const u8 = null,
    validationErrorDetail: ?ValidationErrorDetail = null,
    formDefaults: FormDefaults,
    apply: []const u8 = "next-session",
    appliedLive: bool = false,
    pendingLive: bool = false,
    activeConfigurationRevision: ?[]const u8 = null,
    pendingConfigurationRevision: ?[]const u8 = null,
    dspReloadError: ?[]const u8 = null,
};

const DspApplyExtra = struct {
    soloActive: bool = false,
};

const TransientDspApplyExtra = struct {
    transient: bool = true,
    soloActive: bool = false,
};

const PresetActivationExtra = struct {
    preset: []const u8,
    requiresRestart: bool = false,
    liveCompatible: ?bool = null,
};

fn PlaybackApplyResponse(comptime Extra: type) type {
    comptime {
        if (@typeInfo(Extra) != .Struct) {
            @compileError("PlaybackApplyResponse Extra type must be a struct");
        }
        for (std.meta.fields(Extra)) |extra_field| {
            if (@hasField(PlaybackApplyBase, extra_field.name)) {
                @compileError("PlaybackApplyResponse extra field collides with PlaybackApplyBase: " ++ extra_field.name);
            }
        }
    }
    return struct {
        base: PlaybackApplyBase,
        extra: Extra,

        pub fn jsonStringify(self: @This(), stream: anytype) !void {
            try stream.beginObject();
            inline for (std.meta.fields(PlaybackApplyBase)) |field| {
                try stream.objectField(field.name);
                try stream.write(@field(self.base, field.name));
            }
            inline for (std.meta.fields(Extra)) |field| {
                try stream.objectField(field.name);
                try stream.write(@field(self.extra, field.name));
            }
            try stream.endObject();
        }
    };
}

fn buildPlaybackApplyResponse(
    comptime Extra: type,
    path: []const u8,
    exists: bool,
    rev: []const u8,
    config: u.Value,
    suggestions: FormDefaults,
    reload: LiveReloadResult,
    extra: Extra,
) PlaybackApplyResponse(Extra) {
    return .{
        .base = .{
            .path = path,
            .exists = exists,
            .revision = rev,
            .config = config,
            .formDefaults = suggestions,
            .apply = reload.apply_state,
            .appliedLive = reload.applied_live,
            .pendingLive = reload.pending_live,
            .activeConfigurationRevision = reload.active_rev,
            .pendingConfigurationRevision = reload.pending_rev,
            .dspReloadError = reload.dsp_err,
        },
        .extra = extra,
    };
}
fn putConfig(ctx: Context, id: []const u8, bytes: []const u8, stream: std.net.Stream) !void {
    const Request = struct { revision: []const u8, config: Document };
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    var parsed = std.json.parseFromSlice(Request, a, bytes, .{ .allocate = .alloc_always }) catch |err| {
        return sendValidationError(stream, describeValidationError(arena.allocator(), id, err, null));
    };
    defer parsed.deinit();
    // Validate the runtime projection, but persist the user's document. Inactive
    // drafts and inherited values must survive an unrelated Web save.
    const encoded = try u.json(parsed.value.config.root);
    defer a.free(encoded);
    validate(ctx, id, encoded) catch |err| {
        return sendValidationError(stream, describeValidationError(arena.allocator(), id, err, encoded));
    };
    const path = try configPath(ctx, id);
    defer a.free(path);
    // Serialize Web saves and require external editors to respect revisions.
    writeWithRevisionCheck(path, parsed.value.revision, true, encoded) catch |err| switch (err) {
        error.RevisionConflict => return send(stream, 409, .{ .@"error" = "RevisionConflict" }),
        else => return err,
    };
    // FSA resolves the same user default; default saves do not require write
    // access to the installation INI. Explicit custom paths are already set.
    try getConfig(ctx, id, stream);
}
fn applyDsp(ctx: Context, bytes: []const u8, stream: std.net.Stream) !void {
    const Request = struct {
        revision: []const u8,
        config: Document,
        solo: ?[]const bool = null,
        persist: bool = true,
    };
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    var parsed = std.json.parseFromSlice(Request, a, bytes, .{ .allocate = .alloc_always }) catch |err| {
        return sendValidationError(stream, describeValidationError(arena.allocator(), "playback", err, null));
    };
    defer parsed.deinit();
    const encoded = try u.json(parsed.value.config.root);
    defer a.free(encoded);
    var next_playback = playback.parseConfined(a, encoded, ctx.root) catch |err| {
        return sendValidationError(stream, describeValidationError(arena.allocator(), "playback", err, encoded));
    };
    defer next_playback.deinit();
    const ch_count = next_playback.value.channelCount();
    var any_solo = false;
    var live_mute_buf: [32]bool = [_]bool{false} ** 32;
    if (parsed.value.solo) |solo| {
        if (solo.len != ch_count) {
            return sendValidationError(stream, .{ .code = "InvalidCalibrationChannelCount", .field = "solo.0", .expected = "One solo flag per output channel" });
        }
        for (solo) |flag| {
            if (flag) {
                any_solo = true;
                break;
            }
        }
        if (any_solo) {
            for (0..ch_count) |ch| {
                live_mute_buf[ch] = !solo[ch];
            }
        }
    }
    const path = try configPath(ctx, "playback");
    defer a.free(path);
    var backend_status = BackendStatus.query(ctx);
    defer backend_status.deinit();
    var active_matches_live = false;
    if (backend_status.running) {
        const active_parsed = backend_status.active_playback orelse return send(stream, 409, .{ .@"error" = "DspReloadUnavailable" });
        if (!try backend.onlyLiveDspChanged(active_parsed.value, next_playback.value)) return send(stream, 409, .{ .@"error" = "RestartRequiredForStructuralChange" });
        active_matches_live = true;
    }
    var live_playback = next_playback.value;
    if (any_solo) {
        if (live_playback.lsacEnabled()) {
            if (live_playback.lsac) |*adapter| {
                adapter.mute = live_mute_buf[0..ch_count];
            } else {
                var op = live_playback.outputProcessing orelse playback.OutputProcessing{};
                op.mute = live_mute_buf[0..ch_count];
                live_playback.outputProcessing = op;
            }
        } else {
            var op = live_playback.outputProcessing orelse playback.OutputProcessing{};
            op.mute = live_mute_buf[0..ch_count];
            live_playback.outputProcessing = op;
        }
    }
    const suggestions = try formDefaults(ctx, arena.allocator());
    if (!parsed.value.persist) {
        const prior = checkRevision(path, parsed.value.revision) catch |err| switch (err) {
            error.RevisionConflict => return send(stream, 409, .{ .@"error" = "RevisionConflict" }),
            else => return err,
        };
        defer prior.deinit();
        if (active_matches_live) {
            // The solo mask is transient. A gain edit in the form may still
            // be unsaved, so keep the active input target on the wire.
            if (live_playback.pcmCapture) |*capture| {
                capture.stereoGainDb = backend_status.active_playback.?.value.pcmStereoGainDb() orelse 0;
            }
            // Temporary solo changes only the mask. It must never load an
            // unsaved room or drop the profile of an active BRIR session.
            if (live_playback.binauralEnabled()) live_playback.binaural = backend_status.active_playback.?.value.binaural;
            const live_rev = backend_status.active_revision orelse parsed.value.revision;
            var reload = LiveReloadResult.request(ctx, live_playback, live_rev, true) catch return send(stream, 409, .{ .@"error" = "DspReloadFailed" });
            defer reload.deinit();
            return send(stream, 200, buildPlaybackApplyResponse(TransientDspApplyExtra, path, prior.bytes != null, parsed.value.revision, parsed.value.config.root, suggestions, reload, .{ .soloActive = any_solo }));
        }
        return send(stream, 200, buildPlaybackApplyResponse(TransientDspApplyExtra, path, prior.bytes != null, parsed.value.revision, parsed.value.config.root, suggestions, .{}, .{ .soloActive = any_solo }));
    }
    const new_rev = revision(encoded);
    if (active_matches_live) {
        var reload = publishLive(ctx, path, parsed.value.revision, false, encoded, live_playback, backend_status) catch |err| switch (err) {
            error.RevisionConflict => return send(stream, 409, .{ .@"error" = "RevisionConflict" }),
            error.DspReloadFailed, error.DspReloadBusy => return send(stream, 409, .{ .@"error" = @errorName(err) }),
            else => return err,
        };
        defer reload.deinit();
        if (reload.rolled_back) {
            return send(stream, 409, .{
                .@"error" = "BinauralProfileReloadFailed",
                .dspReloadError = reload.dsp_err,
            });
        }
        return send(stream, 200, buildPlaybackApplyResponse(DspApplyExtra, path, true, &new_rev, parsed.value.config.root, suggestions, reload, .{ .soloActive = any_solo }));
    }
    writeWithRevisionCheck(path, parsed.value.revision, false, encoded) catch |err| switch (err) {
        error.RevisionConflict => return send(stream, 409, .{ .@"error" = "RevisionConflict" }),
        else => return err,
    };
    try send(stream, 200, buildPlaybackApplyResponse(DspApplyExtra, path, true, &new_rev, parsed.value.config.root, suggestions, .{}, .{ .soloActive = any_solo }));
}
const RecenterError = struct {
    code: []const u8,
    fault: ?[]const u8 = null,
    faultDetail: ?[]const u8 = null,
};

fn classifyRecenterFailure(err: anyerror, status_json: ?u.Value, requested_session_id: []const u8) RecenterError {
    if (err == error.FileNotFound or err == error.ConnectionRefused or err == error.BackendIsNotZig or err == error.BadResponse) {
        return .{ .code = "BackendUnavailable" };
    }
    const root = status_json orelse return .{ .code = "BackendUnavailable" };
    const session_state = u.string(u.field(root, "sessionState")) catch "";
    const session_val = u.field(root, "session");
    if (!std.mem.eql(u8, session_state, "running") or session_val != .object) {
        return .{ .code = "SessionNotRunning" };
    }
    const session_id = u.string(u.field(session_val, "id")) catch "";
    if (!std.mem.eql(u8, session_id, requested_session_id)) {
        return .{ .code = "SessionNotRunning" };
    }
    const playback_val = u.field(session_val, "playback");
    if (playback_val == .object) {
        const renderer = u.string(u.field(playback_val, "renderer")) catch "";
        if (std.mem.eql(u8, renderer, "binaural")) {
            const binaural_val = u.field(playback_val, "binaural");
            if (binaural_val == .object) {
                const mode = u.string(u.field(binaural_val, "mode")) catch "";
                if (std.mem.eql(u8, mode, "crossfeed")) {
                    return .{ .code = "TrackerCrossfeedFixed" };
                }
            }
        }
    }
    const tracking = u.field(session_val, "headTrackingStatus");
    if (tracking == .object) {
        const fault = u.string(u.field(tracking, "fault")) catch null;
        const fault_detail = u.string(u.field(tracking, "faultDetail")) catch null;
        if (fault) |f| {
            if (std.mem.eql(u8, f, "stale")) return .{ .code = "TrackerStale", .fault = "stale" };
            if (std.mem.eql(u8, f, "noData")) return .{ .code = "TrackerWaiting", .fault = "noData" };
            if (std.mem.eql(u8, f, "socket") or std.mem.eql(u8, f, "device") or std.mem.eql(u8, f, "publish")) {
                return .{ .code = "TrackerFaulted", .fault = f, .faultDetail = fault_detail };
            }
        }
    }
    return .{ .code = "TrackerUnavailable" };
}

fn recenterHead(ctx: Context, bytes: []const u8, stream: std.net.Stream) !void {
    var parsed = std.json.parseFromSlice(struct { sessionId: []const u8 }, a, bytes, .{}) catch
        return send(stream, 400, .{ .@"error" = "InvalidRecenterRequest" });
    defer parsed.deinit();
    if (parsed.value.sessionId.len == 0 or parsed.value.sessionId.len > 128)
        return send(stream, 400, .{ .@"error" = "InvalidRecenterRequest" });
    const reply = backend.requestWeb(ctx.backend_runtime_dir, ctx.fallback_web_dir, ctx.allow_runtime_fallback, "head-recenter", parsed.value) catch |err| {
        const raw_status = if (err == error.FileNotFound or err == error.ConnectionRefused or err == error.BackendIsNotZig or err == error.BadResponse)
            null
        else
            queryBackendStatusRaw(ctx);
        defer if (raw_status) |buf| a.free(buf);
        var parsed_status: ?std.json.Parsed(u.Value) = if (raw_status) |buf| u.parse(buf) catch null else null;
        defer if (parsed_status) |*st| st.deinit();
        const failure = classifyRecenterFailure(err, if (parsed_status) |st| st.value else null, parsed.value.sessionId);
        return send(stream, 409, .{ .@"error" = failure.code, .fault = failure.fault, .faultDetail = failure.faultDetail });
    };
    defer a.free(reply);
    try backend.sendResponse(stream, 200, "application/json; charset=utf-8", reply);
}

fn testSignalStart(ctx: Context, bytes: []const u8, stream: std.net.Stream) !void {
    const op = @import("output_processing.zig");
    const Request = struct {
        waveform: []const u8 = "pink",
        channel: u32,
        frequencyHz: f64 = 1000.0,
        levelDbfs: f64 = op.test_signal_default_level_dbfs,
    };
    var parsed = std.json.parseFromSlice(Request, a, bytes, .{ .allocate = .alloc_always }) catch {
        return send(stream, 400, .{
            .@"error" = "InvalidTestSignalConfig",
            .field = @as(?[]const u8, null),
            .expected = "JSON object with waveform (pink|white|sine), channel (0..31), frequencyHz (20..20000), levelDbfs (-60..-6)",
        });
    };
    defer parsed.deinit();
    const wf = op.TestSignalWaveform.fromName(parsed.value.waveform) orelse {
        return send(stream, 400, .{
            .@"error" = "InvalidTestSignalWaveform",
            .field = "waveform",
            .expected = "pink | white | sine",
        });
    };
    if (!std.math.isFinite(parsed.value.frequencyHz) or parsed.value.frequencyHz < op.test_signal_min_freq_hz or parsed.value.frequencyHz > op.test_signal_max_freq_hz) {
        return send(stream, 400, .{
            .@"error" = "InvalidTestSignalFrequency",
            .field = "frequencyHz",
            .expected = "20..20000",
        });
    }
    if (!std.math.isFinite(parsed.value.levelDbfs) or parsed.value.levelDbfs < op.test_signal_min_level_dbfs or parsed.value.levelDbfs > op.test_signal_max_level_dbfs) {
        return send(stream, 400, .{
            .@"error" = "InvalidTestSignalLevel",
            .field = "levelDbfs",
            .expected = "-60..-6",
        });
    }
    var backend_status = BackendStatus.query(ctx);
    defer backend_status.deinit();
    if (!backend_status.running) {
        return send(stream, 409, .{ .@"error" = "SessionNotRunning" });
    }
    if (backend_status.active_playback) |active| {
        if (active.value.processingConfig().bypass) {
            return send(stream, 409, .{ .@"error" = "TestSignalBlockedByBypass" });
        }
    }
    const max_channels: u32 = if (backend_status.active_playback) |active| active.value.processingConfig().channels else 32;
    if (parsed.value.channel >= max_channels or parsed.value.channel >= 32) {
        return send(stream, 400, .{
            .@"error" = "InvalidTestSignalChannel",
            .field = "channel",
            .expected = "0..(channelCount-1)",
        });
    }
    const reply = backend.requestWeb(ctx.backend_runtime_dir, ctx.fallback_web_dir, ctx.allow_runtime_fallback, "test-signal-start", .{
        .waveform = wf.toName(),
        .channel = parsed.value.channel,
        .frequencyHz = parsed.value.frequencyHz,
        .levelDbfs = parsed.value.levelDbfs,
    }) catch return send(stream, 409, .{ .@"error" = "TestSignalUnavailable" });
    defer a.free(reply);
    try backend.sendResponse(stream, 200, "application/json; charset=utf-8", reply);
}
fn sendInactiveTestSignal(stream: std.net.Stream) !void {
    const op = @import("output_processing.zig");
    return send(stream, 200, .{
        .active = false,
        .running = false,
        .stopPending = false,
        .channelCount = @as(u32, 0),
        .waveform = "pink",
        .channel = @as(u32, 0),
        .frequencyHz = @as(f64, 1000.0),
        .levelDbfs = op.test_signal_default_level_dbfs,
        .remainingSeconds = @as(u64, 0),
        .leaseSeconds = op.test_signal_default_lease_seconds,
        .@"error" = @as(?[]const u8, null),
    });
}
fn sessionConfirmedAbsent(ctx: Context) bool {
    const reply = backend.requestWeb(ctx.backend_runtime_dir, ctx.fallback_web_dir, ctx.allow_runtime_fallback, "status", .{}) catch |err| {
        return err == error.FileNotFound;
    };
    defer a.free(reply);
    var observed = u.parse(reply) catch return false;
    defer observed.deinit();
    const state = u.string(u.field(observed.value, "sessionState")) catch return false;
    if (state.len == 0) return false;
    return !std.mem.eql(u8, state, "running") and !std.mem.eql(u8, state, "starting");
}
fn testSignalStop(ctx: Context, stream: std.net.Stream) !void {
    const reply = backend.requestWeb(ctx.backend_runtime_dir, ctx.fallback_web_dir, ctx.allow_runtime_fallback, "test-signal-stop", .{}) catch |err| {
        if (err == error.FileNotFound or sessionConfirmedAbsent(ctx)) {
            return sendInactiveTestSignal(stream);
        }
        return send(stream, 503, .{ .@"error" = "TestSignalStopFailed" });
    };
    defer a.free(reply);
    try backend.sendResponse(stream, 200, "application/json; charset=utf-8", reply);
}
fn testSignalStatus(ctx: Context, stream: std.net.Stream) !void {
    const reply = backend.requestWeb(ctx.backend_runtime_dir, ctx.fallback_web_dir, ctx.allow_runtime_fallback, "test-signal-status", .{}) catch |err| {
        if (err == error.FileNotFound) {
            return sendInactiveTestSignal(stream);
        }
        return send(stream, 503, .{ .@"error" = "TestSignalUnavailable" });
    };
    defer a.free(reply);
    try backend.sendResponse(stream, 200, "application/json; charset=utf-8", reply);
}
fn presetsDir(ctx: Context) ![]u8 {
    return u.join(&.{ ctx.home, "presets" });
}
fn presetPath(ctx: Context, name: []const u8) ![]u8 {
    const dir = try presetsDir(ctx);
    defer a.free(dir);
    const filename = try u.fmt("{s}.json", .{name});
    defer a.free(filename);
    return u.join(&.{ dir, filename });
}
fn statModifiedMs(mtime: i128) i64 {
    const ms = @divFloor(mtime, std.time.ns_per_ms);
    return if (ms < 0) 0 else @intCast(ms);
}
fn fileModifiedMs(path: []const u8) i64 {
    const file = std.fs.cwd().openFile(path, .{}) catch return 0;
    defer file.close();
    const stat = file.stat() catch return 0;
    return statModifiedMs(stat.mtime);
}
fn openPresetFile(path: []const u8) !std.fs.File {
    if (@import("builtin").os.tag == .windows and module_guard.isWindowsDriveAbsolute(path)) {
        const file_handle = try module_guard.openFileNoReparse(
            a,
            path,
            module_guard.win.GENERIC_READ,
            module_guard.win.FILE_SHARE_READ | module_guard.win.FILE_SHARE_WRITE | module_guard.win.FILE_SHARE_DELETE,
            null,
            module_guard.win.OPEN_EXISTING,
            module_guard.win.FILE_ATTRIBUTE_NORMAL,
            null,
        );
        return .{ .handle = file_handle };
    }
    return std.fs.cwd().openFile(path, .{});
}
const PresetMetadataCache = struct {
    const Entry = struct {
        mtime: i128,
        size: u64,
        revision: [64]u8,
        valid: bool,
        structural_json: ?[]u8,
    };

    const Hit = struct {
        revision: [64]u8,
        valid: bool,
        matches_active_structure: bool,
    };

    allocator: std.mem.Allocator,
    mutex: std.Thread.Mutex = .{},
    scope_dir: ?[]u8 = null,
    scope_root: ?[]u8 = null,
    entries: std.StringHashMapUnmanaged(Entry) = .{},

    fn init(allocator: std.mem.Allocator) PresetMetadataCache {
        return .{ .allocator = allocator };
    }

    fn clearEntriesLocked(self: *PresetMetadataCache) void {
        var it = self.entries.iterator();
        while (it.next()) |kv| {
            self.allocator.free(kv.key_ptr.*);
            if (kv.value_ptr.structural_json) |s| self.allocator.free(s);
        }
        self.entries.clearRetainingCapacity();
    }

    fn deinit(self: *PresetMetadataCache) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        self.clearEntriesLocked();
        self.entries.deinit(self.allocator);
        if (self.scope_dir) |d| self.allocator.free(d);
        if (self.scope_root) |r| self.allocator.free(r);
        self.scope_dir = null;
        self.scope_root = null;
    }

    fn matchesScopeLocked(self: *const PresetMetadataCache, dir_path: []const u8, root: []const u8) bool {
        const sd = self.scope_dir orelse return false;
        const sr = self.scope_root orelse return false;
        return std.mem.eql(u8, sd, dir_path) and std.mem.eql(u8, sr, root);
    }

    fn ensureScopeLocked(self: *PresetMetadataCache, dir_path: []const u8, root: []const u8) !void {
        if (self.matchesScopeLocked(dir_path, root)) return;
        const new_dir = try self.allocator.dupe(u8, dir_path);
        errdefer self.allocator.free(new_dir);
        const new_root = try self.allocator.dupe(u8, root);
        self.clearEntriesLocked();
        if (self.scope_dir) |d| self.allocator.free(d);
        if (self.scope_root) |r| self.allocator.free(r);
        self.scope_dir = new_dir;
        self.scope_root = new_root;
    }

    fn lookup(
        self: *PresetMetadataCache,
        dir_path: []const u8,
        root: []const u8,
        filename: []const u8,
        mtime: i128,
        size: u64,
        active_structural_json: ?[]const u8,
    ) ?Hit {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (!self.matchesScopeLocked(dir_path, root)) return null;
        const entry = self.entries.get(filename) orelse return null;
        if (entry.mtime != mtime or entry.size != size) return null;
        const matches_active = if (active_structural_json) |active_json|
            (if (entry.structural_json) |s| std.mem.eql(u8, active_json, s) else false)
        else
            false;
        return .{
            .revision = entry.revision,
            .valid = entry.valid,
            .matches_active_structure = matches_active,
        };
    }

    fn put(
        self: *PresetMetadataCache,
        dir_path: []const u8,
        root: []const u8,
        filename: []const u8,
        mtime: i128,
        size: u64,
        rev: [64]u8,
        valid: bool,
        structural_json: ?[]const u8,
    ) !void {
        self.mutex.lock();
        defer self.mutex.unlock();
        try self.ensureScopeLocked(dir_path, root);
        const owned_json = if (structural_json) |s| try self.allocator.dupe(u8, s) else null;
        errdefer if (owned_json) |s| self.allocator.free(s);
        if (self.entries.getPtr(filename)) |existing| {
            if (existing.structural_json) |old| self.allocator.free(old);
            existing.* = .{
                .mtime = mtime,
                .size = size,
                .revision = rev,
                .valid = valid,
                .structural_json = owned_json,
            };
            return;
        }
        const owned_key = try self.allocator.dupe(u8, filename);
        errdefer self.allocator.free(owned_key);
        try self.entries.put(self.allocator, owned_key, .{
            .mtime = mtime,
            .size = size,
            .revision = rev,
            .valid = valid,
            .structural_json = owned_json,
        });
    }

    fn pruneMissing(
        self: *PresetMetadataCache,
        dir_path: []const u8,
        root: []const u8,
        seen: *const std.StringHashMapUnmanaged(void),
    ) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (!self.matchesScopeLocked(dir_path, root)) return;
        var to_remove = std.ArrayListUnmanaged([]const u8){};
        defer to_remove.deinit(self.allocator);
        var it = self.entries.keyIterator();
        while (it.next()) |key_ptr| {
            if (!seen.contains(key_ptr.*)) {
                to_remove.append(self.allocator, key_ptr.*) catch return;
            }
        }
        for (to_remove.items) |key| {
            if (self.entries.fetchRemove(key)) |removed| {
                self.allocator.free(removed.key);
                if (removed.value.structural_json) |s| self.allocator.free(s);
            }
        }
    }

    fn clearScope(self: *PresetMetadataCache, dir_path: []const u8, root: []const u8) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (!self.matchesScopeLocked(dir_path, root)) return;
        self.clearEntriesLocked();
    }

    fn invalidateName(self: *PresetMetadataCache, dir_path: []const u8, root: []const u8, name: []const u8) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (!self.matchesScopeLocked(dir_path, root)) return;
        var buf: [presets.max_name_len + 5]u8 = undefined;
        const filename = std.fmt.bufPrint(&buf, "{s}.json", .{name}) catch return;
        var to_remove = std.ArrayListUnmanaged([]const u8){};
        defer to_remove.deinit(self.allocator);
        var it = self.entries.keyIterator();
        while (it.next()) |key_ptr| {
            if (std.ascii.eqlIgnoreCase(key_ptr.*, filename)) {
                to_remove.append(self.allocator, key_ptr.*) catch return;
            }
        }
        for (to_remove.items) |key| {
            if (self.entries.fetchRemove(key)) |removed| {
                self.allocator.free(removed.key);
                if (removed.value.structural_json) |s| self.allocator.free(s);
            }
        }
    }

    fn count(self: *PresetMetadataCache) usize {
        self.mutex.lock();
        defer self.mutex.unlock();
        return self.entries.count();
    }
};
const PresetListMetrics = struct {
    file_opens: usize = 0,
    cache_hits: usize = 0,
    cache_misses: usize = 0,
};
const PresetSummary = struct {
    name: []const u8,
    revision: []const u8,
    modifiedMs: i64,
    active: bool,
    liveCompatible: ?bool,
    valid: bool,
};
fn presetSummaryLessThan(_: void, lhs: PresetSummary, rhs: PresetSummary) bool {
    return std.mem.lessThan(u8, lhs.name, rhs.name);
}
fn collectPresetSummaries(
    alloc: std.mem.Allocator,
    cache: *PresetMetadataCache,
    dir_path: []const u8,
    root: []const u8,
    session_running: bool,
    effective_active_rev: ?[]const u8,
    active_playback: ?playback.Config,
    metrics: ?*PresetListMetrics,
) ![]PresetSummary {
    var dir = std.fs.cwd().openDir(dir_path, .{ .iterate = true }) catch |err| switch (err) {
        error.FileNotFound => {
            cache.clearScope(dir_path, root);
            return &[_]PresetSummary{};
        },
        else => return err,
    };
    defer dir.close();

    const active_structural_json: ?[]u8 = if (session_running)
        if (active_playback) |ap| backend.normalizedStructuralJson(alloc, ap) catch null else null
    else
        null;

    var items = std.ArrayList(PresetSummary).init(alloc);
    var seen = std.StringHashMapUnmanaged(void){};
    var iter = dir.iterate();
    while (try iter.next()) |entry| {
        if (entry.kind != .file) continue;
        if (!std.mem.endsWith(u8, entry.name, ".json")) continue;
        const name = entry.name[0 .. entry.name.len - ".json".len];
        if (!presets.isValidName(name)) continue;
        const file_path = try std.fs.path.join(alloc, &.{ dir_path, entry.name });
        const file = openPresetFile(file_path) catch continue;
        defer file.close();
        if (metrics) |m| m.file_opens += 1;
        const stat = file.stat() catch continue;
        const modified_ms = statModifiedMs(stat.mtime);

        var rev_buf: [64]u8 = undefined;
        var valid = false;
        var live_compatible: ?bool = if (session_running) false else null;

        if (cache.lookup(dir_path, root, entry.name, stat.mtime, stat.size, active_structural_json)) |hit| {
            if (metrics) |m| m.cache_hits += 1;
            rev_buf = hit.revision;
            valid = hit.valid;
            if (session_running) {
                live_compatible = hit.valid and hit.matches_active_structure;
            }
        } else {
            if (metrics) |m| m.cache_misses += 1;
            const bytes = file.readToEndAlloc(a, 8 * 1024 * 1024) catch continue;
            defer a.free(bytes);
            rev_buf = revision(bytes);
            var structural_json: ?[]u8 = null;
            defer if (structural_json) |s| a.free(s);
            if (playback.parseConfined(a, bytes, root)) |parsed| {
                defer parsed.deinit();
                valid = true;
                structural_json = backend.normalizedStructuralJson(a, parsed.value) catch null;
                if (session_running) {
                    live_compatible = if (active_structural_json) |active_json|
                        (if (structural_json) |s| std.mem.eql(u8, active_json, s) else false)
                    else
                        false;
                }
            } else |_| {}
            cache.put(dir_path, root, entry.name, stat.mtime, stat.size, rev_buf, valid, structural_json) catch {};
        }

        const rev_copy = try alloc.dupe(u8, &rev_buf);
        const name_copy = try alloc.dupe(u8, name);
        const seen_key = try alloc.dupe(u8, entry.name);
        try seen.put(alloc, seen_key, {});
        const active = if (effective_active_rev) |ar| std.mem.eql(u8, rev_copy, ar) else false;
        try items.append(.{
            .name = name_copy,
            .revision = rev_copy,
            .modifiedMs = modified_ms,
            .active = active,
            .liveCompatible = live_compatible,
            .valid = valid,
        });
    }
    cache.pruneMissing(dir_path, root, &seen);
    std.mem.sort(PresetSummary, items.items, {}, presetSummaryLessThan);
    return items.items;
}
fn listPresets(ctx: Context, stream: std.net.Stream) !void {
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const alloc = arena.allocator();

    var backend_status = BackendStatus.query(ctx);
    defer backend_status.deinit();

    const playback_path = try configPath(ctx, "playback");
    defer a.free(playback_path);
    const playback_bytes = u.read(playback_path) catch null;
    defer if (playback_bytes) |bytes| a.free(bytes);
    const playback_rev = if (playback_bytes != null) revision(playback_bytes) else undefined;
    const effective_active_rev: ?[]const u8 = if (backend_status.running)
        backend_status.active_revision
    else if (playback_bytes != null)
        &playback_rev
    else
        null;

    const dir_path = try presetsDir(ctx);
    defer a.free(dir_path);
    const active_playback: ?playback.Config = if (backend_status.active_playback) |ap| ap.value else null;
    const items = try collectPresetSummaries(
        alloc,
        ctx.preset_cache,
        dir_path,
        ctx.root,
        backend_status.running,
        effective_active_rev,
        active_playback,
        null,
    );
    try send(stream, 200, .{
        .presets = items,
        .sessionRunning = backend_status.running,
        .activeRevision = effective_active_rev,
    });
}
fn getPreset(ctx: Context, raw_name: []const u8, stream: std.net.Stream) !void {
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const name = presets.decodeAndValidateName(a, raw_name) catch |err| {
        return sendValidationError(stream, describePlaybackError(arena.allocator(), err, null));
    };
    defer a.free(name);
    const path = try presetPath(ctx, name);
    defer a.free(path);
    const bytes = u.read(path) catch |err| switch (err) {
        error.FileNotFound => return send(stream, 404, .{ .@"error" = "PresetNotFound", .field = "name", .expected = "Existing preset name" }),
        else => return err,
    };
    defer a.free(bytes);
    const rev = revision(bytes);
    const modified_ms = fileModifiedMs(path);
    var parsed = Document.parse(a, bytes) catch |err| {
        const code: []const u8 = if (err == error.DuplicateField) "DuplicateField" else "InvalidJson";
        const expected: []const u8 = if (err == error.DuplicateField) "Unique keys in every JSON object" else "Valid JSON object";
        const detail = ValidationErrorDetail{ .code = code, .field = null, .expected = expected };
        return send(stream, 200, .{
            .name = name,
            .path = path,
            .revision = &rev,
            .modifiedMs = modified_ms,
            .config = @as(?u.Value, null),
            .raw = bytes,
            .validationError = code,
            .validationErrorDetail = detail,
        });
    };
    defer parsed.deinit();
    var validation_error: ?[]const u8 = null;
    var validation_detail: ?ValidationErrorDetail = null;
    if (playback.parseConfined(a, bytes, ctx.root)) |validated| {
        validated.deinit();
    } else |err| {
        validation_error = @errorName(err);
        validation_detail = describePlaybackError(arena.allocator(), err, bytes);
    }
    try send(stream, 200, .{
        .name = name,
        .path = path,
        .revision = &rev,
        .modifiedMs = modified_ms,
        .config = parsed.value.root,
        .raw = bytes,
        .validationError = validation_error,
        .validationErrorDetail = validation_detail,
    });
}
fn findCollidingPreset(dir_path: []const u8, name: []const u8) !bool {
    var dir = std.fs.cwd().openDir(dir_path, .{ .iterate = true }) catch |err| switch (err) {
        error.FileNotFound => return false,
        else => return err,
    };
    defer dir.close();
    var iter = dir.iterate();
    while (try iter.next()) |entry| {
        if (entry.kind != .file) continue;
        if (!std.ascii.endsWithIgnoreCase(entry.name, ".json")) continue;
        const stem = entry.name[0 .. entry.name.len - ".json".len];
        if (presets.namesCollide(stem, name)) return true;
    }
    return false;
}
fn writeCreateOnly(path: []const u8, bytes: []const u8) !bool {
    if (std.fs.path.dirname(path)) |parent| try std.fs.cwd().makePath(parent);
    var nonce: [8]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    const tmp = try u.fmt("{s}.{s}.tmp", .{ path, std.fmt.fmtSliceHexLower(&nonce) });
    defer a.free(tmp);
    const file = try std.fs.cwd().createFile(tmp, .{});
    {
        errdefer file.close();
        try file.writeAll(bytes);
        try file.sync();
    }
    file.close();
    defer u.remove(tmp);
    const from = try u.wide(tmp);
    defer a.free(from);
    const to = try u.wide(path);
    defer a.free(to);
    if (c.MoveFileExW(from.ptr, to.ptr, c.MOVEFILE_WRITE_THROUGH) == 0) {
        const code = c.GetLastError();
        if (code == c.ERROR_FILE_EXISTS or code == c.ERROR_ALREADY_EXISTS) return false;
        return error.AtomicReplaceFailed;
    }
    return true;
}
fn putPreset(ctx: Context, raw_name: []const u8, bytes: []const u8, stream: std.net.Stream) !void {
    const Request = struct { config: Document, overwrite: bool = false };
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const name = presets.decodeAndValidateName(a, raw_name) catch |err| {
        return sendValidationError(stream, describePlaybackError(arena.allocator(), err, null));
    };
    defer a.free(name);
    var parsed = std.json.parseFromSlice(Request, a, bytes, .{ .allocate = .alloc_always }) catch |err| {
        return sendValidationError(stream, describePlaybackError(arena.allocator(), err, null));
    };
    defer parsed.deinit();
    const encoded = try u.json(parsed.value.config.root);
    defer a.free(encoded);
    var validated = playback.parseConfined(a, encoded, ctx.root) catch |err| {
        return sendValidationError(stream, describePlaybackError(arena.allocator(), err, encoded));
    };
    validated.deinit();
    const dir_path = try presetsDir(ctx);
    defer a.free(dir_path);
    const lockpath = try u.join(&.{ dir_path, ".presets.web.lock" });
    defer a.free(lockpath);
    const lock = try config_file.WriteLock.acquirePath(lockpath);
    defer lock.release();
    const path = try presetPath(ctx, name);
    defer a.free(path);
    if (!parsed.value.overwrite) {
        if (try findCollidingPreset(dir_path, name)) {
            return send(stream, 409, .{ .@"error" = "PresetAlreadyExists", .field = "name", .expected = "Unique preset name or explicit overwrite=true" });
        }
        if (!try writeCreateOnly(path, encoded)) {
            return send(stream, 409, .{ .@"error" = "PresetAlreadyExists", .field = "name", .expected = "Unique preset name or explicit overwrite=true" });
        }
    } else {
        try u.write(path, encoded);
    }
    ctx.preset_cache.invalidateName(dir_path, ctx.root, name);
    const rev = revision(encoded);
    const modified_ms = fileModifiedMs(path);
    try send(stream, 200, .{
        .name = name,
        .path = path,
        .revision = &rev,
        .modifiedMs = modified_ms,
        .config = parsed.value.config.root,
    });
}
fn deletePreset(ctx: Context, raw_name: []const u8, stream: std.net.Stream) !void {
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const name = presets.decodeAndValidateName(a, raw_name) catch |err| {
        return sendValidationError(stream, describePlaybackError(arena.allocator(), err, null));
    };
    defer a.free(name);
    const dir_path = try presetsDir(ctx);
    defer a.free(dir_path);
    const path = try presetPath(ctx, name);
    defer a.free(path);
    std.fs.cwd().deleteFile(path) catch |err| switch (err) {
        error.FileNotFound => return send(stream, 404, .{ .@"error" = "PresetNotFound", .field = "name", .expected = "Existing preset name" }),
        else => return err,
    };
    ctx.preset_cache.invalidateName(dir_path, ctx.root, name);
    try send(stream, 200, .{ .deleted = true, .name = name });
}
fn activatePreset(ctx: Context, raw_name: []const u8, bytes: []const u8, stream: std.net.Stream) !void {
    const Request = struct { revision: []const u8 };
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const name = presets.decodeAndValidateName(a, raw_name) catch |err| {
        return sendValidationError(stream, describePlaybackError(arena.allocator(), err, null));
    };
    defer a.free(name);
    var parsed_req = std.json.parseFromSlice(Request, a, bytes, .{ .allocate = .alloc_always }) catch |err| {
        return sendValidationError(stream, describeValidationError(arena.allocator(), "playback", err, null));
    };
    defer parsed_req.deinit();
    const preset_path = try presetPath(ctx, name);
    defer a.free(preset_path);
    const preset_bytes = u.read(preset_path) catch |err| switch (err) {
        error.FileNotFound => return send(stream, 404, .{ .@"error" = "PresetNotFound", .field = "name", .expected = "Existing preset name" }),
        else => return err,
    };
    defer a.free(preset_bytes);
    var next_playback = playback.parseConfined(a, preset_bytes, ctx.root) catch |err| {
        return sendValidationError(stream, describePlaybackError(arena.allocator(), err, preset_bytes));
    };
    defer next_playback.deinit();
    var preset_json = Document.parse(a, preset_bytes) catch |err| {
        return sendValidationError(stream, describePlaybackError(arena.allocator(), err, preset_bytes));
    };
    defer preset_json.deinit();

    const path = try configPath(ctx, "playback");
    defer a.free(path);
    const new_rev = revision(preset_bytes);
    const suggestions = try formDefaults(ctx, arena.allocator());

    var backend_status = BackendStatus.query(ctx);
    defer backend_status.deinit();
    if (backend_status.running) {
        const live_compatible = if (backend_status.active_playback) |active_parsed| try backend.onlyLiveDspChanged(active_parsed.value, next_playback.value) else false;
        if (live_compatible) {
            var reload = publishLive(ctx, path, parsed_req.value.revision, true, preset_bytes, next_playback.value, backend_status) catch |err| {
                if (err == error.RevisionConflict)
                    return send(stream, 409, .{ .@"error" = "RevisionConflict" });
                if (err == error.DspReloadBusy)
                    return send(stream, 409, .{ .@"error" = @errorName(err) });
                if (err != error.DspReloadFailed) return err;
                const failed_reload = LiveReloadResult{ .apply_state = "live-failed", .active_rev = backend_status.active_revision, .dsp_err = "DspReloadFailed" };
                return send(stream, 200, buildPlaybackApplyResponse(PresetActivationExtra, path, true, &new_rev, preset_json.value.root, suggestions, failed_reload, .{ .preset = name, .requiresRestart = false, .liveCompatible = true }));
            };
            defer reload.deinit();
            if (reload.rolled_back) {
                return send(stream, 409, .{
                    .@"error" = "BinauralProfileReloadFailed",
                    .dspReloadError = reload.dsp_err,
                });
            }
            return send(stream, 200, buildPlaybackApplyResponse(PresetActivationExtra, path, true, &new_rev, preset_json.value.root, suggestions, reload, .{ .preset = name, .requiresRestart = false, .liveCompatible = true }));
        }
        writeWithRevisionCheck(path, parsed_req.value.revision, true, preset_bytes) catch |err| switch (err) {
            error.RevisionConflict => return send(stream, 409, .{ .@"error" = "RevisionConflict" }),
            else => return err,
        };
        const restart_reload = LiveReloadResult{ .apply_state = "restart-required", .active_rev = backend_status.active_revision };
        return send(stream, 200, buildPlaybackApplyResponse(PresetActivationExtra, path, true, &new_rev, preset_json.value.root, suggestions, restart_reload, .{ .preset = name, .requiresRestart = true, .liveCompatible = false }));
    }
    writeWithRevisionCheck(path, parsed_req.value.revision, true, preset_bytes) catch |err| switch (err) {
        error.RevisionConflict => return send(stream, 409, .{ .@"error" = "RevisionConflict" }),
        else => return err,
    };
    try send(stream, 200, buildPlaybackApplyResponse(PresetActivationExtra, path, true, &new_rev, preset_json.value.root, suggestions, .{}, .{ .preset = name, .requiresRestart = false, .liveCompatible = null }));
}
fn fsaSnapshot(ctx: Context) ?c.FSA_WebSnapshot {
    if (ctx.isolated_preview) return null;
    const mapping = c.OpenFileMappingW(c.FILE_MAP_READ, 0, std.unicode.utf8ToUtf16LeStringLiteral("Local\\Merula-FSA-Web-v1"));
    if (mapping != null) {
        defer _ = c.CloseHandle(mapping);
        const view = c.MapViewOfFile(mapping, c.FILE_MAP_READ, 0, 0, @sizeOf(c.FSA_WebSnapshot));
        if (view != null) {
            defer _ = c.UnmapViewOfFile(view);
            const src: *volatile c.FSA_WebSnapshot = @ptrCast(@alignCast(view.?));
            for (0..4) |_| {
                const seq = src.sequence;
                if (seq & 1 != 0) continue;
                @fence(.acquire);
                const snapshot = src.*;
                @fence(.acquire);
                if (src.sequence == seq and snapshot.magic == c.FSA_WEB_MAGIC and snapshot.version == 1 and snapshot.size == @sizeOf(c.FSA_WebSnapshot) and (ctx.owner == 0 or snapshot.pid == ctx.owner)) return snapshot;
            }
        }
    }
    return null;
}
fn queryBackendStatusRaw(ctx: Context) ?[]u8 {
    if (builtin.is_test) {
        test_hooks.noteIpc();
        if (test_hooks.status_fn) |hook| return hook(ctx);
    }
    return backend.requestWeb(ctx.backend_runtime_dir, ctx.fallback_web_dir, ctx.allow_runtime_fallback, "status", .{}) catch null;
}

fn resolveBootstrapFault(alloc: std.mem.Allocator, ctx: Context) ?fault_mod.Fault {
    // Keep /api/web/bootstrap strictly local and non-blocking so a stalled
    // backend cannot delay bootstrap beyond the concurrency budget; live
    // elevated runtime faults are surfaced via read-only backend status IPC
    // in /api/web/status, /api/web/session/recover, and /api/web/session/open-log.
    const raw_session_path = std.fs.path.resolve(alloc, &.{ ctx.home, "session.json" }) catch return null;
    const session_path = (module_guard.resolveConfinedFileNoReparse(alloc, ctx.home, raw_session_path) catch null) orelse return null;
    var parsed = u.load(session_path) catch return null;
    defer parsed.deinit();
    const state = u.string(u.field(parsed.value, "state")) catch "";
    if (!std.mem.eql(u8, state, "faulted") and !std.mem.eql(u8, state, "recovery-required")) return null;
    if (fault_mod.fromJsonValue(alloc, parsed.value, "session", session_path) catch null) |found| return found;
    const raw_last_error = std.fs.path.resolve(alloc, &.{ ctx.home, "last-error.json" }) catch return null;
    if (module_guard.resolveConfinedFileNoReparse(alloc, ctx.home, raw_last_error) catch null) |last_error_path| {
        var last_parsed = u.load(last_error_path) catch null;
        if (last_parsed) |*lp| {
            defer lp.deinit();
            if (fault_mod.fromJsonValue(alloc, lp.value, "last-error", last_error_path) catch null) |found| return found;
        }
    }
    return null;
}

fn resolveStatusFault(alloc: std.mem.Allocator, ctx: Context, observed: ?u.Value) ?fault_mod.Fault {
    if (observed) |value| {
        const state = u.string(u.field(value, "sessionState")) catch "";
        const is_faulted = std.mem.eql(u8, state, "faulted") or std.mem.eql(u8, state, "recovery-required");
        const session_val = u.field(value, "session");
        const output_dir: ?[]const u8 = u.string(u.field(session_val, "outputDirectory")) catch null;
        const default_log = if (output_dir) |dir|
            (std.fmt.allocPrint(alloc, "{s}.log", .{dir}) catch "")
        else
            (std.fs.path.resolve(alloc, &.{ ctx.home, "last-error.json" }) catch "");
        if (u.field(value, "fault") == .object) {
            if (fault_mod.fromJsonValue(alloc, value, "status", default_log) catch null) |parsed| return parsed;
        }
        if (is_faulted) {
            const raw_last_error = std.fs.path.resolve(alloc, &.{ ctx.home, "last-error.json" }) catch "";
            if (raw_last_error.len > 0) {
                if (module_guard.resolveConfinedFileNoReparse(alloc, ctx.home, raw_last_error) catch null) |last_error_path| {
                    var last_parsed = u.load(last_error_path) catch null;
                    if (last_parsed) |*lp| {
                        defer lp.deinit();
                        if (fault_mod.fromJsonValue(alloc, lp.value, "last-error", last_error_path) catch null) |from_file| return from_file;
                    }
                }
            }
            const err_text = u.string(u.field(value, "error")) catch "";
            const fallback_code = if (std.mem.eql(u8, state, "recovery-required")) "RecoveryRequired" else if (err_text.len > 0) err_text else "SessionFaulted";
            return fault_mod.classifyError(fallback_code, "status", default_log, std.time.timestamp()).clone(alloc) catch null;
        }
        return null;
    }
    return resolveBootstrapFault(alloc, ctx);
}

fn resolveLogPath(alloc: std.mem.Allocator, ctx: Context, observed: ?u.Value, active_fault: ?fault_mod.Fault) ?[]const u8 {
    if (builtin.is_test) {
        _ = test_hooks.resolve_log_path_calls.fetchAdd(1, .acq_rel);
    }
    if (active_fault) |info| {
        if (info.logPath.len > 0) {
            if (module_guard.resolveConfinedFileNoReparse(alloc, ctx.home, info.logPath) catch null) |verified| return verified;
        }
    }
    if (observed) |value| {
        const output_dir = u.string(u.field(u.field(value, "session"), "outputDirectory")) catch "";
        if (output_dir.len > 0) {
            const session_log = std.fmt.allocPrint(alloc, "{s}.log", .{output_dir}) catch "";
            if (session_log.len > 0) {
                if (module_guard.resolveConfinedFileNoReparse(alloc, ctx.home, session_log) catch null) |verified| return verified;
            }
        }
    }
    const last_error = std.fs.path.resolve(alloc, &.{ ctx.home, "last-error.json" }) catch "";
    if (last_error.len > 0) {
        if (module_guard.resolveConfinedFileNoReparse(alloc, ctx.home, last_error) catch null) |verified| return verified;
    }
    const backend_log = std.fs.path.resolve(alloc, &.{ ctx.home, "backend.log" }) catch "";
    if (backend_log.len > 0) {
        if (module_guard.resolveConfinedFileNoReparse(alloc, ctx.home, backend_log) catch null) |verified| return verified;
    }
    return null;
}

fn systemNotepadPath(alloc: std.mem.Allocator) ![]u8 {
    var buf: [4096]u16 = undefined;
    const len = u.c.GetSystemDirectoryW(&buf, @intCast(buf.len));
    if (len == 0 or len >= buf.len) return error.LogViewerUnavailable;
    const sys_dir = try std.unicode.utf16LeToUtf8Alloc(alloc, buf[0..len]);
    defer alloc.free(sys_dir);
    const joined = try std.fs.path.join(alloc, &.{ sys_dir, "notepad.exe" });
    defer alloc.free(joined);
    const clean = module_guard.canonicalizeLexical(alloc, joined) catch return error.LogViewerUnavailable;
    errdefer alloc.free(clean);
    const wide_path = try std.unicode.utf8ToUtf16LeAllocZ(alloc, clean);
    defer alloc.free(wide_path);
    const share = u.c.FILE_SHARE_READ | u.c.FILE_SHARE_WRITE | u.c.FILE_SHARE_DELETE;
    const file_handle = u.c.CreateFileW(
        wide_path.ptr,
        module_guard.win.FILE_READ_ATTRIBUTES,
        share,
        null,
        u.c.OPEN_EXISTING,
        module_guard.win.FILE_FLAG_OPEN_REPARSE_POINT,
        null,
    );
    if (file_handle == u.c.INVALID_HANDLE_VALUE) return error.LogViewerUnavailable;
    defer _ = u.c.CloseHandle(file_handle);
    var info = std.mem.zeroes(u.c.BY_HANDLE_FILE_INFORMATION);
    if (u.c.GetFileInformationByHandle(file_handle, &info) == 0) return error.LogViewerUnavailable;
    if ((info.dwFileAttributes & module_guard.win.FILE_ATTRIBUTE_DIRECTORY) != 0) return error.LogViewerUnavailable;
    if ((info.dwFileAttributes & module_guard.win.FILE_ATTRIBUTE_REPARSE_POINT) != 0) return error.LogViewerUnavailable;
    return clean;
}

fn launchLogViewer(path: []const u8) !void {
    const notepad = try systemNotepadPath(a);
    defer a.free(notepad);
    const wide_exe = try u.wide(notepad);
    defer a.free(wide_exe);
    const command = try u.quote(&.{ notepad, path });
    defer a.free(command);
    const wide_cmd = try u.wide(command);
    defer a.free(wide_cmd);
    var startup = std.mem.zeroes(u.c.STARTUPINFOW);
    startup.cb = @sizeOf(u.c.STARTUPINFOW);
    var info = std.mem.zeroes(u.c.PROCESS_INFORMATION);
    if (u.c.CreateProcessW(wide_exe.ptr, wide_cmd.ptr, null, null, 0, 0, null, null, &startup, &info) == 0) {
        return error.LogViewerLaunchFailed;
    }
    _ = u.c.CloseHandle(info.hThread);
    _ = u.c.CloseHandle(info.hProcess);
}

fn sessionRecover(ctx: Context, stream: std.net.Stream) !void {
    // De-elevated web_host must never invoke privileged session lifecycle
    // actions (stop-session / recover) on the elevated backend. Inspect
    // read-only status and direct recovery to the desktop tray controller.
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const alloc = arena.allocator();
    const reply = queryBackendStatusRaw(ctx) orelse {
        return send(stream, 503, .{ .@"error" = "BackendUnavailable", .recovered = false });
    };
    defer a.free(reply);
    var observed = u.parse(reply) catch {
        return send(stream, 502, .{ .@"error" = "BackendStatusInvalid", .recovered = false });
    };
    defer observed.deinit();
    const state = u.string(u.field(observed.value, "sessionState")) catch "";
    if (std.mem.eql(u8, state, "stopped") or std.mem.eql(u8, state, "idle")) {
        return send(stream, 200, .{ .recovered = true, .alreadyClean = true, .sessionState = state });
    }
    if (!std.mem.eql(u8, state, "faulted") and !std.mem.eql(u8, state, "recovery-required")) {
        return send(stream, 409, .{ .@"error" = "SessionNotFaulted", .recovered = false, .sessionState = state });
    }
    const active_fault = resolveStatusFault(alloc, ctx, observed.value);
    return send(stream, 403, .{
        .@"error" = "DesktopControlRequired",
        .recovered = false,
        .requiresDesktopControl = true,
        .sessionState = state,
        .fault = active_fault,
    });
}

fn sessionOpenLog(ctx: Context, stream: std.net.Stream) !void {
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const alloc = arena.allocator();
    const reply = queryBackendStatusRaw(ctx);
    defer if (reply) |bytes| a.free(bytes);
    var observed: ?std.json.Parsed(u.Value) = if (reply) |bytes| u.parse(bytes) catch null else null;
    defer if (observed) |*value| value.deinit();
    const obs_val: ?u.Value = if (observed) |value| value.value else null;
    const active_fault = resolveStatusFault(alloc, ctx, obs_val);
    const log_path = resolveLogPath(alloc, ctx, obs_val, active_fault) orelse {
        return send(stream, 404, .{ .@"error" = "LogFileNotFound", .opened = false });
    };
    if (!ctx.isolated_preview) {
        launchLogViewer(log_path) catch {
            return send(stream, 500, .{ .@"error" = "LogViewerLaunchFailed", .opened = false, .path = log_path, .logPath = log_path });
        };
    }
    try send(stream, 200, .{ .opened = true, .path = log_path, .logPath = log_path });
}

fn status(ctx: Context, stream: std.net.Stream) !void {
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const alloc = arena.allocator();
    const observed_snapshot = fsaSnapshot(ctx);
    const known = observed_snapshot != null;
    const snapshot = observed_snapshot orelse std.mem.zeroes(c.FSA_WebSnapshot);
    const endpoint = try std.unicode.utf16LeToUtf8Alloc(a, std.mem.sliceTo(&snapshot.endpoint, 0));
    defer a.free(endpoint);
    const message = try std.unicode.utf16LeToUtf8Alloc(a, std.mem.sliceTo(&snapshot.status, 0));
    defer a.free(message);
    const reply = queryBackendStatusRaw(ctx);
    defer if (reply) |bytes| a.free(bytes);
    var observed: ?std.json.Parsed(u.Value) = if (reply) |bytes| u.parse(bytes) catch null else null;
    defer if (observed) |*value| value.deinit();
    const obs_val: ?u.Value = if (observed) |value| value.value else null;
    const session_state = if (obs_val) |value| (u.string(u.field(value, "sessionState")) catch "") else "";
    const session_active = std.mem.eql(u8, session_state, "running") or std.mem.eql(u8, session_state, "starting");
    const active_revision: ?[]const u8 = if (session_active) u.string(u.field(u.field(observed.?.value, "session"), "activeConfigurationRevision")) catch null else null;
    const pending_revision: ?[]const u8 = if (session_active) u.string(u.field(u.field(observed.?.value, "session"), "pendingConfigurationRevision")) catch null else null;
    const dsp_reload_error: ?[]const u8 = if (session_active) u.string(u.field(u.field(observed.?.value, "session"), "dspReloadError")) catch null else null;
    const active_fault = resolveStatusFault(alloc, ctx, obs_val);
    const is_faulted = std.mem.eql(u8, session_state, "faulted") or std.mem.eql(u8, session_state, "recovery-required") or active_fault != null;
    const log_path = if (is_faulted) resolveLogPath(alloc, ctx, obs_val, active_fault) else null;
    const rollback = if (dsp_reload_error != null and pending_revision == null)
        ctx.profiles.lastRollback(u.string(u.field(u.field(observed.?.value, "session"), "id")) catch "")
    else
        null;
    const Revisions = struct { failed: []const u8, restored: []const u8 };
    try send(stream, 200, .{
        .control = false,
        .fault = active_fault,
        .recovery = .{ .available = is_faulted, .canRecover = false, .requiresDesktopControl = is_faulted, .canOpenLog = log_path != null },
        .fsa = .{ .known = known, .stale = !known or c.GetTickCount64() -| snapshot.observedMs > 10000, .pid = snapshot.pid, .mode = snapshot.mode, .availableModes = snapshot.available, .locked = snapshot.locked != 0, .starting = snapshot.starting != 0, .nspCode = snapshot.nspCode, .endpoint = endpoint, .message = message },
        .backend = if (observed) |value| value.value else @as(u.Value, .null),
        .activeConfigurationRevision = active_revision,
        .binauralPreview = if (obs_val) |value| u.field(value, "binauralPreview") else @as(u.Value, .null),
        .pendingConfigurationRevision = pending_revision,
        .dspReloadError = dsp_reload_error,
        .profileRollback = if (rollback) |*r| Revisions{ .failed = &r.failed, .restored = &r.restored } else null,
    });
}
fn drivers(stream: std.net.Stream) !void {
    var result = std.ArrayList(struct { name: []const u8, driver: []const u8 }).init(a);
    defer {
        for (result.items) |item| {
            a.free(item.name);
            a.free(item.driver);
        }
        result.deinit();
    }
    var key: c.HKEY = null;
    if (RegOpenKeyExW(@ptrFromInt(@as(usize, 0xffffffff80000002)), std.unicode.utf8ToUtf16LeStringLiteral("SOFTWARE\\ASIO"), 0, c.KEY_READ, &key) == 0) {
        defer _ = c.RegCloseKey(key);
        var index: u32 = 0;
        while (index < 256) : (index += 1) {
            var name: [256]u16 = undefined;
            var length: u32 = name.len;
            const rc = c.RegEnumKeyExW(key, index, &name, &length, null, null, null, null);
            if (rc == c.ERROR_NO_MORE_ITEMS) break;
            if (rc != 0) continue;
            name[length] = 0;
            var child: c.HKEY = null;
            if (c.RegOpenKeyExW(key, &name, 0, c.KEY_READ, &child) != 0) continue;
            defer _ = c.RegCloseKey(child);
            var clsid: [128]u16 = std.mem.zeroes([128]u16);
            var size: u32 = @sizeOf(@TypeOf(clsid));
            var kind: u32 = 0;
            if (c.RegQueryValueExW(child, std.unicode.utf8ToUtf16LeStringLiteral("CLSID"), null, &kind, @ptrCast(&clsid), &size) != 0 or kind != c.REG_SZ or size < 4 or size > @sizeOf(@TypeOf(clsid))) continue;
            clsid[127] = 0;
            const label = try std.unicode.utf16LeToUtf8Alloc(a, name[0..length]);
            errdefer a.free(label);
            const guid = try std.unicode.utf16LeToUtf8Alloc(a, std.mem.sliceTo(&clsid, 0));
            defer a.free(guid);
            const driver = try u.fmt("asio:{s}", .{guid});
            errdefer a.free(driver);
            try result.append(.{ .name = label, .driver = driver });
        }
    }
    try send(stream, 200, .{ .drivers = result.items });
}
const RenderEndpoint = struct {
    id: []const u8,
    name: []const u8,
    isDefault: bool,
};
fn endpointLessThan(_: void, lhs: RenderEndpoint, rhs: RenderEndpoint) bool {
    if (lhs.isDefault != rhs.isDefault) return lhs.isDefault;
    const min_len = @min(lhs.name.len, rhs.name.len);
    for (0..min_len) |i| {
        const a_ch = std.ascii.toLower(lhs.name[i]);
        const b_ch = std.ascii.toLower(rhs.name[i]);
        if (a_ch != b_ch) return a_ch < b_ch;
    }
    if (lhs.name.len != rhs.name.len) return lhs.name.len < rhs.name.len;
    return std.mem.lessThan(u8, lhs.id, rhs.id);
}
fn endpoints(stream: std.net.Stream) !void {
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const alloc = arena.allocator();

    var result = std.ArrayList(RenderEndpoint).init(alloc);
    const COINIT_MULTITHREADED: u32 = 0x0;
    const RPC_E_CHANGED_MODE: i32 = @bitCast(@as(u32, 0x80010106));
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const eRender: u32 = 0;
    const eConsole: u32 = 0;
    const DEVICE_STATE_ACTIVE: u32 = 0x1;
    const STGM_READ: u32 = 0x0;
    const VT_LPWSTR: u16 = 31;

    const com_hr = CoInitializeEx(null, COINIT_MULTITHREADED);
    const should_uninit = com_hr >= 0;
    if (!should_uninit and com_hr != RPC_E_CHANGED_MODE) {
        return send(stream, 200, .{ .endpoints = result.items });
    }
    defer if (should_uninit) CoUninitialize();

    var raw_enum: ?*anyopaque = null;
    if (CoCreateInstance(&CLSID_MMDeviceEnumerator, null, CLSCTX_INPROC_SERVER, &IID_IMMDeviceEnumerator, &raw_enum) < 0 or raw_enum == null) {
        return send(stream, 200, .{ .endpoints = result.items });
    }
    const enumerator: *IMMDeviceEnumerator = @ptrCast(@alignCast(raw_enum.?));
    defer _ = enumerator.vtbl.release(enumerator);

    var default_id: ?[]u8 = null;
    var default_dev: ?*IMMDevice = null;
    if (enumerator.vtbl.getDefaultAudioEndpoint(enumerator, eRender, eConsole, &default_dev) >= 0 and default_dev != null) {
        defer _ = default_dev.?.vtbl.release(default_dev.?);
        var default_id_w: ?[*:0]u16 = null;
        if (default_dev.?.vtbl.getId(default_dev.?, &default_id_w) >= 0 and default_id_w != null) {
            defer CoTaskMemFree(default_id_w.?);
            default_id = std.unicode.utf16LeToUtf8Alloc(alloc, std.mem.span(default_id_w.?)) catch null;
        }
    }

    var collection: ?*IMMDeviceCollection = null;
    if (enumerator.vtbl.enumAudioEndpoints(enumerator, eRender, DEVICE_STATE_ACTIVE, &collection) < 0 or collection == null) {
        return send(stream, 200, .{ .endpoints = result.items });
    }
    defer _ = collection.?.vtbl.release(collection.?);

    var count: u32 = 0;
    if (collection.?.vtbl.getCount(collection.?, &count) < 0) {
        return send(stream, 200, .{ .endpoints = result.items });
    }
    const limit: u32 = @min(count, 256);
    var idx: u32 = 0;
    while (idx < limit) : (idx += 1) {
        var dev: ?*IMMDevice = null;
        if (collection.?.vtbl.item(collection.?, idx, &dev) < 0 or dev == null) continue;
        defer _ = dev.?.vtbl.release(dev.?);

        var id_w: ?[*:0]u16 = null;
        if (dev.?.vtbl.getId(dev.?, &id_w) < 0 or id_w == null) continue;
        defer CoTaskMemFree(id_w.?);

        const id = std.unicode.utf16LeToUtf8Alloc(alloc, std.mem.span(id_w.?)) catch continue;
        if (!playback.validRenderEndpoint(id)) continue;

        var friendly: []const u8 = id;
        var store: ?*IPropertyStore = null;
        if (dev.?.vtbl.openPropertyStore(dev.?, STGM_READ, &store) >= 0 and store != null) {
            defer _ = store.?.vtbl.release(store.?);
            var pv = PropVariant{};
            if (store.?.vtbl.getValue(store.?, &PKEY_Device_FriendlyName, &pv) >= 0) {
                defer _ = PropVariantClear(&pv);
                if (pv.vt == VT_LPWSTR and pv.pwszVal != null) {
                    if (std.unicode.utf16LeToUtf8Alloc(alloc, std.mem.span(pv.pwszVal.?))) |label| {
                        if (label.len > 0) friendly = label;
                    } else |_| {}
                }
            }
        }
        const is_default = if (default_id) |def| std.ascii.eqlIgnoreCase(id, def) else false;
        try result.append(.{
            .id = id,
            .name = friendly,
            .isDefault = is_default,
        });
    }
    std.mem.sort(RenderEndpoint, result.items, {}, endpointLessThan);
    try send(stream, 200, .{ .endpoints = result.items });
}
fn staticRoutePath(path: []const u8) []const u8 {
    return if (std.mem.indexOfScalar(u8, path, '?')) |query| path[0..query] else path;
}
const max_discard_body_bytes: usize = http_request.max_large_body_bytes + 256 * 1024;
const max_discard_duration_ms: i64 = 500;
fn isJsonContentType(value: ?[]const u8) bool {
    const ct = value orelse return false;
    const media = std.mem.trim(u8, if (std.mem.indexOfScalar(u8, ct, ';')) |semi| ct[0..semi] else ct, " \t");
    return std.ascii.eqlIgnoreCase(media, "application/json");
}
fn discardRequestBodyBounded(io: *SocketIO, prefetched: []const u8, size: usize) void {
    if (size > max_discard_body_bytes) return;
    var received = @min(prefetched.len, size);
    var scratch: [4096]u8 = undefined;
    const deadline_ms = std.time.milliTimestamp() + max_discard_duration_ms;
    while (received < size) {
        if (std.time.milliTimestamp() >= deadline_ms) return;
        const count = io.read(scratch[0..@min(scratch.len, size - received)]) catch return;
        if (count == 0) return;
        received += count;
    }
}
fn handle(ctx: Context, stream: std.net.Stream) !void {
    var io = try SocketIO.init(stream, http_request.default_timeout_ms);
    var buffer: [http_request.max_header_bytes + http_request.max_body_bytes]u8 = undefined;
    const head = try http_request.readHead(&io, &buffer);
    const method = head.method;
    const path = head.path;
    const validated = try http_request.validateLoopbackHeaders(head, ctx.port);
    if (!validated.isLoopbackAllowed()) return send(stream, 403, .{ .@"error" = "OriginRejected" });
    const authorized = if (validated.nsp_token) |tok| std.mem.eql(u8, tok, ctx.token) else false;
    const json_type = isJsonContentType(validated.content_type);
    const size = validated.content_length;
    const is_get = std.mem.eql(u8, method, "GET");
    const is_head = std.mem.eql(u8, method, "HEAD");
    // Binaural library routes are dispatched before the static-file fallback.
    // They are always loopback and token protected, including reads, because
    // library metadata can reveal user-selected paths.
    const route_path = staticRoutePath(path);
    if (std.mem.startsWith(u8, route_path, "/api/web/binaural/")) {
        if (!authorized) return send(stream, 403, .{ .@"error" = "WriteAuthorizationRequired" });
        if (is_head) return backend.sendHead(stream, 405, "application/json; charset=utf-8", 0);
        if (!is_get and size != 0 and !json_type) return send(stream, 415, .{ .@"error" = "ContentTypeRequired" });
        const is_compile_fr = std.mem.eql(u8, method, "POST") and
            std.mem.eql(u8, route_path, "/api/web/binaural/calibration/compile-fr");
        const is_compile_personal_l1 = std.mem.eql(u8, method, "POST") and
            std.mem.eql(u8, route_path, "/api/web/binaural/calibration/compile-personal-l1");
        const is_large_compile = is_compile_fr or is_compile_personal_l1;
        if (is_large_compile and size > http_request.max_large_body_bytes) {
            discardRequestBodyBounded(&io, head.prefetched, size);
            return send(stream, 413, .{ .@"error" = "BodyTooLarge" });
        }
        if (size > http_request.max_body_bytes and !is_large_compile)
            return send(stream, 413, .{ .@"error" = "BodyTooLarge" });
        var large_body: ?[]u8 = null;
        defer if (large_body) |bytes| a.free(bytes);
        const body: []const u8 = if (size == 0) "" else if (is_large_compile and size > http_request.max_body_bytes) blk: {
            large_body = try http_request.readBodyAllocBounded(a, &io, head.prefetched, size, http_request.max_large_body_bytes);
            break :blk large_body.?;
        } else try http_request.readBodyInto(&io, &buffer, head, size);
        const routed = sofa_library_web.dispatch(.{ .home = ctx.home, .root = ctx.root, .backend_runtime_dir = ctx.backend_runtime_dir, .fallback_web_dir = ctx.fallback_web_dir, .allow_runtime_fallback = ctx.allow_runtime_fallback }, stream, method, route_path, body) catch |err| {
            return send(stream, 500, .{ .@"error" = @errorName(err), .domain = "binaural-library" });
        };
        if (routed) return;
    }
    if (is_get or is_head) {
        if (std.mem.eql(u8, path, "/ui-language.js")) {
            const body = if (std.mem.eql(u8, ctx.language, "zh")) "document.documentElement.lang=\"zh-CN\";" else "document.documentElement.lang=\"en\";";
            if (is_head) return backend.sendHead(stream, 200, "text/javascript; charset=utf-8", body.len);
            return backend.sendResponse(stream, 200, "text/javascript; charset=utf-8", body);
        }
        if (is_get) {
            if (std.mem.eql(u8, path, "/api/web/bootstrap")) {
                var boot_arena = std.heap.ArenaAllocator.init(a);
                defer boot_arena.deinit();
                const boot_fault = resolveBootstrapFault(boot_arena.allocator(), ctx);
                return send(stream, 200, .{ .token = ctx.token, .language = ctx.language, .control = false, .recoveryControl = false, .fault = boot_fault, .pid = c.GetCurrentProcessId(), .ownerPid = ctx.owner, .elevated = false, .configs = .{ "playback", "backend" } });
            }
            if (std.mem.eql(u8, path, "/api/web/status")) return status(ctx, stream);
            if (std.mem.eql(u8, path, "/api/web/drivers")) return drivers(stream);
            if (std.mem.eql(u8, path, "/api/web/endpoints")) return endpoints(stream);
            if (std.mem.eql(u8, path, "/api/web/head-tracking/midi-inputs")) {
                if (!authorized) return send(stream, 403, .{ .@"error" = "WriteAuthorizationRequired" });
                if (ctx.isolated_preview) return send(stream, 200, .{ .devices = [_]u.Value{}, .inputsOpened = false });
                const inputs = @import("tracker_midi.zig").listInputs(a) catch
                    return send(stream, 503, .{ .@"error" = "MidiInputsUnavailable" });
                defer a.free(inputs);
                return backend.sendResponse(stream, 200, "application/json; charset=utf-8", inputs);
            }
            if (std.mem.eql(u8, path, "/api/web/test-signal/status")) {
                if (!authorized) return send(stream, 403, .{ .@"error" = "WriteAuthorizationRequired" });
                return testSignalStatus(ctx, stream);
            }
            if (std.mem.startsWith(u8, path, "/api/web/config/")) return getConfig(ctx, path[16..], stream);
            if (presets.parseRoute(path)) |preset_route| {
                switch (preset_route) {
                    .list => return listPresets(ctx, stream),
                    .item => |raw_name| return getPreset(ctx, raw_name, stream),
                    .activate => return send(stream, 404, .{ .@"error" = "NotFound" }),
                }
            }
        }
        if (std.mem.startsWith(u8, path, "/api/")) {
            if (is_head) return backend.sendHead(stream, 405, "application/json; charset=utf-8", 0);
            return send(stream, 404, .{ .@"error" = "NotFound" });
        }
        const file = backend.staticFile(ctx.root, staticRoutePath(path)) catch {
            if (is_head) return backend.sendHead(stream, 404, "application/json; charset=utf-8", 0);
            return send(stream, 404, .{ .@"error" = "NotFound" });
        };
        defer a.free(file.body);
        if (is_head) return backend.sendHead(stream, 200, file.mime, file.body.len);
        return backend.sendResponse(stream, 200, file.mime, file.body);
    }
    const preset_route = presets.parseRoute(path);
    const is_put_config = std.mem.eql(u8, method, "PUT") and std.mem.startsWith(u8, path, "/api/web/config/");
    const is_apply_dsp = std.mem.eql(u8, method, "POST") and std.mem.eql(u8, path, "/api/web/dsp/apply");
    const is_test_signal_start = std.mem.eql(u8, method, "POST") and std.mem.eql(u8, path, "/api/web/test-signal/start");
    const is_test_signal_stop = std.mem.eql(u8, method, "POST") and std.mem.eql(u8, path, "/api/web/test-signal/stop");
    const is_head_recenter = std.mem.eql(u8, method, "POST") and std.mem.eql(u8, path, "/api/web/head-tracking/recenter");
    const is_session_recover = std.mem.eql(u8, method, "POST") and std.mem.eql(u8, path, "/api/web/session/recover");
    const is_session_open_log = std.mem.eql(u8, method, "POST") and std.mem.eql(u8, path, "/api/web/session/open-log");
    const is_put_preset = std.mem.eql(u8, method, "PUT") and preset_route != null and preset_route.? == .item;
    const is_delete_preset = std.mem.eql(u8, method, "DELETE") and preset_route != null and preset_route.? == .item;
    const is_activate_preset = std.mem.eql(u8, method, "POST") and preset_route != null and preset_route.? == .activate;
    if (!is_put_config and !is_apply_dsp and !is_test_signal_start and !is_test_signal_stop and !is_head_recenter and !is_session_recover and !is_session_open_log and !is_put_preset and !is_delete_preset and !is_activate_preset) return send(stream, 405, .{ .@"error" = "ControlNotExposed" });
    if (!authorized or !json_type) return send(stream, 403, .{ .@"error" = "WriteAuthorizationRequired" });
    const allow_empty_body = is_delete_preset or is_test_signal_stop or is_session_recover or is_session_open_log;
    if ((!allow_empty_body and size == 0) or size > http_request.max_body_bytes) return send(stream, 413, .{ .@"error" = "BodyTooLarge" });
    const body = try http_request.readBodyInto(&io, &buffer, head, size);
    if (is_apply_dsp) {
        try applyDsp(ctx, body, stream);
    } else if (is_test_signal_start) {
        try testSignalStart(ctx, body, stream);
    } else if (is_test_signal_stop) {
        try testSignalStop(ctx, stream);
    } else if (is_head_recenter) {
        try recenterHead(ctx, body, stream);
    } else if (is_session_recover) {
        try sessionRecover(ctx, stream);
    } else if (is_session_open_log) {
        try sessionOpenLog(ctx, stream);
    } else if (is_put_preset) {
        try putPreset(ctx, preset_route.?.item, body, stream);
    } else if (is_delete_preset) {
        try deletePreset(ctx, preset_route.?.item, stream);
    } else if (is_activate_preset) {
        try activatePreset(ctx, preset_route.?.activate, body, stream);
    } else {
        try putConfig(ctx, path[16..], body, stream);
    }
}
const web_worker_threads: u32 = 8;
const web_max_active_connections: usize = 32;

fn sendBusy(stream: std.net.Stream) void {
    var io = SocketIO.init(stream, 50) catch return;
    const body = "{\"error\":\"ServerBusy\"}";
    io.writer().writeAll(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 22\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n" ++ body,
    ) catch {};
}

fn handleConnection(ctx: Context, stream: std.net.Stream, active_connections: *std.atomic.Value(usize)) void {
    defer _ = active_connections.fetchSub(1, .acq_rel);
    defer stream.close();
    handle(ctx, stream) catch |err| {
        var arena = std.heap.ArenaAllocator.init(a);
        defer arena.deinit();
        sendValidationError(stream, describeValidationError(arena.allocator(), "playback", err, null)) catch {};
    };
    // An unread rejected body followed by closesocket can turn the reply
    // into a TCP reset on Windows. Half-close and drain within fixed bounds.
    _ = u.c.shutdown(@intFromPtr(stream.handle), u.c.SD_SEND);
    var drain = SocketIO.init(stream, 100) catch return;
    var discarded: usize = 0;
    var discard: [4096]u8 = undefined;
    while (discarded < 131072) {
        const count = drain.read(&discard) catch break;
        if (count == 0) break;
        discarded += count;
    }
}

pub fn serve(args: []const []const u8, root: []const u8, home: []const u8) !void {
    if (try module_guard.queryProcessElevation()) return error.WebHostRequiresUserToken;
    const ini = u.option(args, "--fsa-config") orelse return error.FsaConfigRequired;
    const port = try std.fmt.parseInt(u16, u.option(args, "--port") orelse "8867", 10);
    const owner = try std.fmt.parseInt(u32, u.option(args, "--owner-pid") orelse "0", 10);
    var nonce: [32]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    const token = std.fmt.bytesToHex(nonce, .lower);
    const requested_language = u.option(args, "--ui-language") orelse "en";
    const language: []const u8 = if (std.mem.eql(u8, requested_language, "zh")) "zh" else "en";
    const explicit_home = u.option(args, "--home") != null;
    const backend_runtime_dir = if (explicit_home)
        try a.dupe(u8, home)
    else
        module_guard.defaultWebRuntimeDir(a) catch try a.dupe(u8, home);
    defer a.free(backend_runtime_dir);
    const fallback_web_dir: ?[]const u8 = if (explicit_home or std.ascii.eqlIgnoreCase(backend_runtime_dir, home)) null else home;
    var profiles = ProfileReload{};
    defer profiles.deinit();
    var preset_cache = PresetMetadataCache.init(a);
    defer preset_cache.deinit();
    const ctx = Context{
        .profiles = &profiles,
        .preset_cache = &preset_cache,
        .root = root,
        .home = home,
        .backend_runtime_dir = backend_runtime_dir,
        .fallback_web_dir = fallback_web_dir,
        .allow_runtime_fallback = explicit_home,
        .ini = ini,
        .port = port,
        .token = &token,
        .owner = owner,
        .language = language,
        .isolated_preview = u.flag(args, "--isolated-preview"),
    };
    try migratePlayback(ctx);
    const process = if (owner != 0) c.OpenProcess(c.PROCESS_QUERY_LIMITED_INFORMATION, 0, owner) else null;
    if (owner != 0 and process == null) return error.OwnerUnavailable;
    defer if (process != null) {
        _ = c.CloseHandle(process);
    };
    var active_connections = std.atomic.Value(usize).init(0);
    var pool: std.Thread.Pool = undefined;
    try pool.init(.{ .allocator = a, .n_jobs = web_worker_threads });
    defer sofa_library_web.shutdown();
    defer pool.deinit();
    const address = try std.net.Address.parseIp4("127.0.0.1", port);
    const bind_deadline = c.GetTickCount64() + 3000;
    var server = while (true) {
        const opened = address.listen(.{ .force_nonblocking = true }) catch |err| {
            if (err != error.AddressInUse or owner == 0 or c.GetTickCount64() >= bind_deadline) return err;
            c.Sleep(100); // Previous owner's host may still be observing FSA exit.
            continue;
        };
        break opened;
    };
    defer server.deinit();
    var next_profile_poll: u64 = 0;
    while (true) {
        if (process != null) {
            var code: u32 = 0;
            if (c.GetExitCodeProcess(process, &code) == 0 or code != c.STILL_ACTIVE) break;
        }
        // Finish pending profile requests even if the browser closes. At most
        // one background status request occupies a WebHost worker.
        const ticket = profiles.pending.load(.acquire);
        if (ticket != 0 and c.GetTickCount64() >= next_profile_poll and !profiles.polling.swap(true, .acq_rel)) {
            next_profile_poll = c.GetTickCount64() + 250;
            pool.spawn(pollProfiles, .{ ctx, ticket }) catch profiles.polling.store(false, .release);
        }
        const connection = server.accept() catch |err| {
            if (err != error.WouldBlock) return err;
            _ = try SocketIO.waitReadable(server.stream, 50);
            continue;
        };
        if (active_connections.fetchAdd(1, .acq_rel) >= web_max_active_connections) {
            _ = active_connections.fetchSub(1, .acq_rel);
            sendBusy(connection.stream);
            connection.stream.close();
            continue;
        }
        pool.spawn(handleConnection, .{ ctx, connection.stream, &active_connections }) catch {
            _ = active_connections.fetchSub(1, .acq_rel);
            sendBusy(connection.stream);
            connection.stream.close();
        };
    }
}

test "classifyRecenterFailure maps missing session, crossfeed, stale, faulted, and unavailable backend" {
    const unavailable = classifyRecenterFailure(error.ConnectionRefused, null, "s1");
    try std.testing.expectEqualStrings("BackendUnavailable", unavailable.code);

    const no_status = classifyRecenterFailure(error.BackendRejected, null, "s1");
    try std.testing.expectEqualStrings("BackendUnavailable", no_status.code);

    var idle = try u.parse("{\"sessionState\":\"idle\",\"session\":null}");
    defer idle.deinit();
    try std.testing.expectEqualStrings("SessionNotRunning", classifyRecenterFailure(error.BackendRejected, idle.value, "s1").code);

    var wrong_id = try u.parse("{\"sessionState\":\"running\",\"session\":{\"id\":\"s2\"}}");
    defer wrong_id.deinit();
    try std.testing.expectEqualStrings("SessionNotRunning", classifyRecenterFailure(error.BackendRejected, wrong_id.value, "s1").code);

    var crossfeed = try u.parse("{\"sessionState\":\"running\",\"session\":{\"id\":\"s1\",\"playback\":{\"renderer\":\"binaural\",\"binaural\":{\"mode\":\"crossfeed\"}}}}");
    defer crossfeed.deinit();
    try std.testing.expectEqualStrings("TrackerCrossfeedFixed", classifyRecenterFailure(error.BackendRejected, crossfeed.value, "s1").code);

    var stale = try u.parse("{\"sessionState\":\"running\",\"session\":{\"id\":\"s1\",\"playback\":{\"renderer\":\"binaural\",\"binaural\":{\"mode\":\"hybrid\"}},\"headTrackingStatus\":{\"fresh\":false,\"fault\":\"stale\"}}}");
    defer stale.deinit();
    const stale_res = classifyRecenterFailure(error.BackendRejected, stale.value, "s1");
    try std.testing.expectEqualStrings("TrackerStale", stale_res.code);
    try std.testing.expectEqualStrings("stale", stale_res.fault.?);

    var waiting = try u.parse("{\"sessionState\":\"running\",\"session\":{\"id\":\"s1\",\"playback\":{\"renderer\":\"binaural\",\"binaural\":{\"mode\":\"hybrid\"}},\"headTrackingStatus\":{\"fresh\":false,\"fault\":\"noData\"}}}");
    defer waiting.deinit();
    try std.testing.expectEqualStrings("TrackerWaiting", classifyRecenterFailure(error.BackendRejected, waiting.value, "s1").code);

    var faulted = try u.parse("{\"sessionState\":\"running\",\"session\":{\"id\":\"s1\",\"playback\":{\"renderer\":\"binaural\",\"binaural\":{\"mode\":\"hybrid\"}},\"headTrackingStatus\":{\"fresh\":false,\"fault\":\"socket\",\"faultDetail\":\"udpPortInUse\"}}}");
    defer faulted.deinit();
    const faulted_res = classifyRecenterFailure(error.BackendRejected, faulted.value, "s1");
    try std.testing.expectEqualStrings("TrackerFaulted", faulted_res.code);
    try std.testing.expectEqualStrings("socket", faulted_res.fault.?);
    try std.testing.expectEqualStrings("udpPortInUse", faulted_res.faultDetail.?);
}

test "collectPresetSummaries caches metadata by mtime and size, handles invalid/modified/deleted presets, and resets on root change" {
    const testing_alloc = std.testing.allocator;
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir_path = try tmp.dir.realpathAlloc(testing_alloc, ".");
    defer testing_alloc.free(dir_path);
    const root_a = "C:\\fixture\\root-a";
    const root_b = "C:\\fixture\\root-b";

    const live_json = "{\"driver\":\"asio:test\",\"master\":0.75,\"sampleRate\":48000}";
    const structural_json = "{\"driver\":\"asio:test\",\"master\":1.0,\"sampleRate\":96000}";
    const invalid_json = "{not valid json";

    try tmp.dir.writeFile(.{ .sub_path = "Alpha.json", .data = live_json });
    try tmp.dir.writeFile(.{ .sub_path = "Beta.json", .data = structural_json });
    try tmp.dir.writeFile(.{ .sub_path = "Broken.json", .data = invalid_json });

    var active_parsed = try playback.parseConfined(testing_alloc, "{\"driver\":\"asio:test\",\"master\":1.0,\"sampleRate\":48000}", root_a);
    defer active_parsed.deinit();
    const alpha_rev = revision(live_json);

    var cache = PresetMetadataCache.init(testing_alloc);
    defer cache.deinit();

    // 1. Cold scan while session is running: P opens, P misses, 0 hits.
    var arena1 = std.heap.ArenaAllocator.init(testing_alloc);
    defer arena1.deinit();
    var m1 = PresetListMetrics{};
    const first = try collectPresetSummaries(arena1.allocator(), &cache, dir_path, root_a, true, &alpha_rev, active_parsed.value, &m1);
    try std.testing.expectEqual(@as(usize, 3), first.len);
    try std.testing.expectEqual(@as(usize, 3), m1.file_opens);
    try std.testing.expectEqual(@as(usize, 3), m1.cache_misses);
    try std.testing.expectEqual(@as(usize, 0), m1.cache_hits);

    try std.testing.expectEqualStrings("Alpha", first[0].name);
    try std.testing.expectEqualStrings(&alpha_rev, first[0].revision);
    try std.testing.expect(first[0].active);
    try std.testing.expectEqual(@as(?bool, true), first[0].liveCompatible);
    try std.testing.expect(first[0].valid);
    try std.testing.expect(first[0].modifiedMs >= 0);

    try std.testing.expectEqualStrings("Beta", first[1].name);
    try std.testing.expect(!first[1].active);
    try std.testing.expectEqual(@as(?bool, false), first[1].liveCompatible);
    try std.testing.expect(first[1].valid);

    try std.testing.expectEqualStrings("Broken", first[2].name);
    try std.testing.expect(!first[2].active);
    try std.testing.expectEqual(@as(?bool, false), first[2].liveCompatible);
    try std.testing.expect(!first[2].valid);

    // 2. Warm refresh: P opens, 0 misses, P hits, identical summary fields.
    var arena2 = std.heap.ArenaAllocator.init(testing_alloc);
    defer arena2.deinit();
    var m2 = PresetListMetrics{};
    const second = try collectPresetSummaries(arena2.allocator(), &cache, dir_path, root_a, true, &alpha_rev, active_parsed.value, &m2);
    try std.testing.expectEqual(first.len, second.len);
    try std.testing.expectEqual(@as(usize, 3), m2.file_opens);
    try std.testing.expectEqual(@as(usize, 0), m2.cache_misses);
    try std.testing.expectEqual(@as(usize, 3), m2.cache_hits);
    for (first, second) |lhs, rhs| {
        try std.testing.expectEqualStrings(lhs.name, rhs.name);
        try std.testing.expectEqualStrings(lhs.revision, rhs.revision);
        try std.testing.expectEqual(lhs.modifiedMs, rhs.modifiedMs);
        try std.testing.expectEqual(lhs.active, rhs.active);
        try std.testing.expectEqual(lhs.liveCompatible, rhs.liveCompatible);
        try std.testing.expectEqual(lhs.valid, rhs.valid);
    }

    // 3. Idle session returns liveCompatible = null while still hitting the cache.
    var arena_idle = std.heap.ArenaAllocator.init(testing_alloc);
    defer arena_idle.deinit();
    var m_idle = PresetListMetrics{};
    const idle = try collectPresetSummaries(arena_idle.allocator(), &cache, dir_path, root_a, false, &alpha_rev, null, &m_idle);
    try std.testing.expectEqual(@as(usize, 3), m_idle.cache_hits);
    for (idle) |item| {
        try std.testing.expectEqual(@as(?bool, null), item.liveCompatible);
    }

    // 4. Modifying a file (different size/content) invalidates only that preset.
    const beta_now_live = "{\"driver\":\"asio:test\",\"master\":0.50,\"sampleRate\":48000,\"outputProcessing\":{\"limiter\":{\"enabled\":true,\"ceiling\":0.85}}}";
    try tmp.dir.writeFile(.{ .sub_path = "Beta.json", .data = beta_now_live });
    var arena3 = std.heap.ArenaAllocator.init(testing_alloc);
    defer arena3.deinit();
    var m3 = PresetListMetrics{};
    const third = try collectPresetSummaries(arena3.allocator(), &cache, dir_path, root_a, true, &alpha_rev, active_parsed.value, &m3);
    try std.testing.expectEqual(@as(usize, 1), m3.cache_misses);
    try std.testing.expectEqual(@as(usize, 2), m3.cache_hits);
    const beta_new_rev = revision(beta_now_live);
    try std.testing.expectEqualStrings(&beta_new_rev, third[1].revision);
    try std.testing.expectEqual(@as(?bool, true), third[1].liveCompatible);

    // 5. Explicit invalidation handles same-size/same-mtime overwrites safely.
    cache.invalidateName(dir_path, root_a, "Alpha");
    var arena4 = std.heap.ArenaAllocator.init(testing_alloc);
    defer arena4.deinit();
    var m4 = PresetListMetrics{};
    _ = try collectPresetSummaries(arena4.allocator(), &cache, dir_path, root_a, true, &alpha_rev, active_parsed.value, &m4);
    try std.testing.expectEqual(@as(usize, 1), m4.cache_misses);
    try std.testing.expectEqual(@as(usize, 2), m4.cache_hits);

    // 6. Deleting a preset prunes its cached entry on refresh.
    try tmp.dir.deleteFile("Broken.json");
    var arena5 = std.heap.ArenaAllocator.init(testing_alloc);
    defer arena5.deinit();
    var m5 = PresetListMetrics{};
    const fifth = try collectPresetSummaries(arena5.allocator(), &cache, dir_path, root_a, true, &alpha_rev, active_parsed.value, &m5);
    try std.testing.expectEqual(@as(usize, 2), fifth.len);
    try std.testing.expectEqual(@as(usize, 2), cache.count());
    try std.testing.expectEqual(@as(usize, 2), m5.cache_hits);

    // 7. Changing ctx.root resets cache scope and forces re-parsing.
    var arena6 = std.heap.ArenaAllocator.init(testing_alloc);
    defer arena6.deinit();
    var m6 = PresetListMetrics{};
    _ = try collectPresetSummaries(arena6.allocator(), &cache, dir_path, root_b, true, &alpha_rev, active_parsed.value, &m6);
    try std.testing.expectEqual(@as(usize, 2), m6.cache_misses);
    try std.testing.expectEqual(@as(usize, 0), m6.cache_hits);
}

test "collectPresetSummaries scaling benchmark for 10, 50, and 200 presets" {
    const testing_alloc = std.testing.allocator;
    const counts = [_]usize{ 10, 50, 200 };
    const root = "C:\\fixture\\bench-root";
    var active_parsed = try playback.parseConfined(testing_alloc, "{\"driver\":\"asio:test\",\"master\":1.0,\"sampleRate\":48000}", root);
    defer active_parsed.deinit();

    for (counts) |preset_count| {
        var tmp = std.testing.tmpDir(.{});
        defer tmp.cleanup();
        const dir_path = try tmp.dir.realpathAlloc(testing_alloc, ".");
        defer testing_alloc.free(dir_path);

        for (0..preset_count) |i| {
            var name_buf: [32]u8 = undefined;
            const filename = try std.fmt.bufPrint(&name_buf, "Preset-{d:0>3}.json", .{i});
            var body_buf: [128]u8 = undefined;
            const sr: u32 = if (i % 2 == 0) 48000 else 96000;
            const body = try std.fmt.bufPrint(&body_buf, "{{\"driver\":\"asio:test\",\"master\":0.{d:0>2},\"sampleRate\":{d}}}", .{ (i % 90) + 10, sr });
            try tmp.dir.writeFile(.{ .sub_path = filename, .data = body });
        }

        var cache = PresetMetadataCache.init(testing_alloc);
        defer cache.deinit();

        var cold_arena = std.heap.ArenaAllocator.init(testing_alloc);
        defer cold_arena.deinit();
        var cold_metrics = PresetListMetrics{};
        const cold_start = std.time.nanoTimestamp();
        const cold_items = try collectPresetSummaries(cold_arena.allocator(), &cache, dir_path, root, true, null, active_parsed.value, &cold_metrics);
        const cold_ns = std.time.nanoTimestamp() - cold_start;

        var warm_arena = std.heap.ArenaAllocator.init(testing_alloc);
        defer warm_arena.deinit();
        var warm_metrics = PresetListMetrics{};
        const warm_start = std.time.nanoTimestamp();
        const warm_items = try collectPresetSummaries(warm_arena.allocator(), &cache, dir_path, root, true, null, active_parsed.value, &warm_metrics);
        const warm_ns = std.time.nanoTimestamp() - warm_start;

        try std.testing.expectEqual(preset_count, cold_items.len);
        try std.testing.expectEqual(preset_count, warm_items.len);
        try std.testing.expectEqual(preset_count, cold_metrics.file_opens);
        try std.testing.expectEqual(preset_count, cold_metrics.cache_misses);
        try std.testing.expectEqual(@as(usize, 0), cold_metrics.cache_hits);
        try std.testing.expectEqual(preset_count, warm_metrics.file_opens);
        try std.testing.expectEqual(@as(usize, 0), warm_metrics.cache_misses);
        try std.testing.expectEqual(preset_count, warm_metrics.cache_hits);
        try std.testing.expect(cold_ns >= 0 and warm_ns >= 0);
    }
}

fn testPlaybackJson(master: []const u8, brir_file: ?[]const u8) ![]u8 {
    if (brir_file) |brir| {
        return u.fmt(
            "{{\"renderer\":\"binaural\",\"outputBackend\":\"wasapi\",\"wasapi\":{{\"endpointId\":\"{{0.0.0.00000000}}.{{77b2c5f3-cf42-4d93-8770-8528e102135e}}\"}},\"master\":{s},\"binaural\":{{\"mode\":\"brir\",\"brirFile\":\"{s}\"}}}}",
            .{ master, brir },
        );
    }
    return u.fmt(
        "{{\"renderer\":\"binaural\",\"outputBackend\":\"wasapi\",\"wasapi\":{{\"endpointId\":\"{{0.0.0.00000000}}.{{77b2c5f3-cf42-4d93-8770-8528e102135e}}\"}},\"master\":{s},\"binaural\":{{\"mode\":\"hybrid\"}}}}",
        .{master},
    );
}

fn testRunningStatusJson(root: []const u8, active_rev: []const u8, playback_json: []const u8, pending_rev: ?[]const u8, dsp_err: ?[]const u8) ![]u8 {
    var confined = try playback.parseConfined(a, playback_json, root);
    defer confined.deinit();
    const active_playback_json = try u.json(confined.value);
    defer a.free(active_playback_json);
    const pending_json = if (pending_rev) |rev| try u.fmt("\"{s}\"", .{rev}) else try a.dupe(u8, "null");
    defer a.free(pending_json);
    const err_json = if (dsp_err) |msg| try u.fmt("\"{s}\"", .{msg}) else try a.dupe(u8, "null");
    defer a.free(err_json);
    return u.fmt(
        "{{\"sessionState\":\"running\",\"session\":{{\"id\":\"test-session\",\"playback\":{s},\"activeConfigurationRevision\":\"{s}\",\"pendingConfigurationRevision\":{s},\"dspReloadError\":{s}}}}}",
        .{ active_playback_json, active_rev, pending_json, err_json },
    );
}

fn makeTestContext(root: []const u8, home: []const u8, ini: []const u8, profiles: *ProfileReload, preset_cache: *PresetMetadataCache) Context {
    return .{
        .root = root,
        .home = home,
        .backend_runtime_dir = home,
        .ini = ini,
        .port = 0,
        .token = "test-token",
        .owner = 0,
        .isolated_preview = true,
        .profiles = profiles,
        .preset_cache = preset_cache,
    };
}

fn testLoopbackPair() !struct { server_stream: std.net.Stream, client_stream: std.net.Stream } {
    const addr = try std.net.Address.parseIp4("127.0.0.1", 0);
    var listener = try addr.listen(.{});
    defer listener.deinit();
    const port = listener.listen_address.getPort();
    const connect_addr = try std.net.Address.parseIp4("127.0.0.1", port);
    const client_stream = try std.net.tcpConnectToAddress(connect_addr);
    errdefer client_stream.close();
    const accepted = try listener.accept();
    return .{ .server_stream = accepted.stream, .client_stream = client_stream };
}

fn readHttpResponseAlloc(stream: std.net.Stream) ![]u8 {
    var io = try SocketIO.init(stream, 5000);
    var out = std.ArrayList(u8).init(a);
    errdefer out.deinit();
    var buf: [4096]u8 = undefined;
    while (true) {
        const n = try io.read(&buf);
        if (n == 0) break;
        try out.appendSlice(buf[0..n]);
    }
    return out.toOwnedSlice();
}

test "publishLive releases WriteLock before reload-dsp IPC and preserves optimistic concurrency" {
    test_hooks.reset();
    defer test_hooks.reset();

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const home = try u.join(&.{ root, "home" });
    defer a.free(home);
    try std.fs.cwd().makePath(home);
    const ini = try u.join(&.{ root, "fsa.ini" });
    defer a.free(ini);
    try u.write(ini, "[NSP]\nScheduler=Zig\n");
    const path = try u.join(&.{ home, "playback.json" });
    defer a.free(path);

    const initial_json = try testPlaybackJson("1.0", null);
    defer a.free(initial_json);
    const next_json = try testPlaybackJson("0.8", null);
    defer a.free(next_json);
    try u.write(path, initial_json);

    const initial_rev = revision(initial_json);
    const status_json = try testRunningStatusJson(root, &initial_rev, initial_json, null, null);
    defer a.free(status_json);

    const HookState = struct {
        var status_body: []const u8 = "";
        var playback_path: []const u8 = "";
        var lock_free_during_ipc: bool = false;

        fn statusHook(_: Context) ?[]u8 {
            return a.dupe(u8, status_body) catch null;
        }

        fn reloadHook(_: Context, _: playback.Config, new_rev: []const u8, _: bool) anyerror![]u8 {
            // Proves the OS file lock is actually released during reload-dsp IPC.
            const probe_lock = try config_file.WriteLock.acquire(playback_path);
            probe_lock.release();
            lock_free_during_ipc = true;
            return u.fmt(
                "{{\"sessionState\":\"running\",\"session\":{{\"id\":\"test-session\",\"activeConfigurationRevision\":\"{s}\",\"pendingConfigurationRevision\":null,\"dspReloadError\":null}}}}",
                .{new_rev},
            );
        }
    };
    HookState.status_body = status_json;
    HookState.playback_path = path;
    HookState.lock_free_during_ipc = false;
    test_hooks.status_fn = HookState.statusHook;
    test_hooks.reload_fn = HookState.reloadHook;

    var profiles = ProfileReload{};
    defer profiles.deinit();
    var preset_cache = PresetMetadataCache.init(a);
    defer preset_cache.deinit();
    const ctx = makeTestContext(root, home, ini, &profiles, &preset_cache);

    var baseline = BackendStatus.query(ctx);
    defer baseline.deinit();
    try std.testing.expect(baseline.running);
    try std.testing.expect(baseline.active_playback != null);
    try std.testing.expect(!test_hooks.ipc_saw_lock_held.load(.acquire));

    var next_parsed = try playback.parseConfined(a, next_json, root);
    defer next_parsed.deinit();

    var reload = try publishLive(ctx, path, &initial_rev, false, next_json, next_parsed.value, baseline);
    defer reload.deinit();
    try std.testing.expect(reload.applied_live);
    try std.testing.expect(HookState.lock_free_during_ipc);
    try std.testing.expect(!test_hooks.ipc_saw_lock_held.load(.acquire));
    try std.testing.expectEqual(@as(usize, 0), test_hooks.active_write_locks.load(.acquire));

    // A racing save on the stale base revision must still fail with RevisionConflict.
    try std.testing.expectError(error.RevisionConflict, publishLive(ctx, path, &initial_rev, false, next_json, next_parsed.value, baseline));
}

test "publishLive rollback restores prior playback.json on failure and skips rollback if newer revision replaced it" {
    test_hooks.reset();
    defer test_hooks.reset();

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const home = try u.join(&.{ root, "home" });
    defer a.free(home);
    try std.fs.cwd().makePath(home);
    const ini = try u.join(&.{ root, "fsa.ini" });
    defer a.free(ini);
    try u.write(ini, "[NSP]\nScheduler=Zig\n");
    const path = try u.join(&.{ home, "playback.json" });
    defer a.free(path);

    const initial_json = try testPlaybackJson("1.0", null);
    defer a.free(initial_json);
    const bad_brir_json = try testPlaybackJson("1.0", "C:/draft.sofa");
    defer a.free(bad_brir_json);
    const newer_json = try testPlaybackJson("0.65", null);
    defer a.free(newer_json);
    try u.write(path, initial_json);

    const initial_rev = revision(initial_json);
    const status_json = try testRunningStatusJson(root, &initial_rev, initial_json, null, null);
    defer a.free(status_json);

    const RollbackHook = struct {
        var status_body: []const u8 = "";
        var active_rev: []const u8 = "";
        var playback_path: []const u8 = "";
        var intervening_bytes: ?[]const u8 = null;

        fn statusHook(_: Context) ?[]u8 {
            return a.dupe(u8, status_body) catch null;
        }

        fn reloadFailHook(_: Context, _: playback.Config, _: []const u8, _: bool) anyerror![]u8 {
            // Simulate a concurrent persisted save arriving while reload-dsp is in flight.
            if (intervening_bytes) |replacement| {
                const lock = try config_file.WriteLock.acquire(playback_path);
                defer lock.release();
                try u.write(playback_path, replacement);
            }
            return u.fmt(
                "{{\"sessionState\":\"running\",\"session\":{{\"id\":\"test-session\",\"activeConfigurationRevision\":\"{s}\",\"pendingConfigurationRevision\":null,\"dspReloadError\":\"NoDspPipelineAvailable\"}}}}",
                .{active_rev},
            );
        }
    };
    RollbackHook.status_body = status_json;
    RollbackHook.active_rev = &initial_rev;
    RollbackHook.playback_path = path;
    RollbackHook.intervening_bytes = null;
    test_hooks.status_fn = RollbackHook.statusHook;
    test_hooks.reload_fn = RollbackHook.reloadFailHook;

    var profiles = ProfileReload{};
    defer profiles.deinit();
    var preset_cache = PresetMetadataCache.init(a);
    defer preset_cache.deinit();
    const ctx = makeTestContext(root, home, ini, &profiles, &preset_cache);

    var baseline = BackendStatus.query(ctx);
    defer baseline.deinit();
    try std.testing.expect(baseline.running);
    try std.testing.expect(baseline.active_playback != null);
    var bad_parsed = try playback.parseConfined(a, bad_brir_json, root);
    defer bad_parsed.deinit();

    // Case 1: No newer edit intervened -> rollback restores prior playback.json cleanly.
    {
        var reload = try publishLive(ctx, path, &initial_rev, false, bad_brir_json, bad_parsed.value, baseline);
        defer reload.deinit();
        try std.testing.expect(reload.rolled_back);
        try std.testing.expect(!test_hooks.ipc_saw_lock_held.load(.acquire));
        const on_disk = try u.read(path);
        defer a.free(on_disk);
        try std.testing.expectEqualStrings(initial_json, on_disk);
    }

    // Case 2: Newer persisted revision replaced playback.json while IPC was in flight -> skip rollback.
    RollbackHook.intervening_bytes = newer_json;
    {
        var reload = try publishLive(ctx, path, &initial_rev, false, bad_brir_json, bad_parsed.value, baseline);
        defer reload.deinit();
        try std.testing.expect(reload.rolled_back);
        try std.testing.expect(!test_hooks.ipc_saw_lock_held.load(.acquire));
        const on_disk = try u.read(path);
        defer a.free(on_disk);
        try std.testing.expectEqualStrings(newer_json, on_disk);
    }
}

test "applyDsp transient solo skips WriteLock and delayed reload-dsp allows concurrent writes" {
    test_hooks.reset();
    defer test_hooks.reset();

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const home = try u.join(&.{ root, "home" });
    defer a.free(home);
    try std.fs.cwd().makePath(home);
    const ini = try u.join(&.{ root, "fsa.ini" });
    defer a.free(ini);
    try u.write(ini, "[NSP]\nScheduler=Zig\n");
    const path = try u.join(&.{ home, "playback.json" });
    defer a.free(path);

    const initial_json = try testPlaybackJson("1.0", null);
    defer a.free(initial_json);
    const next_json = try testPlaybackJson("0.75", null);
    defer a.free(next_json);
    try u.write(path, initial_json);

    const initial_rev = revision(initial_json);
    const status_json = try testRunningStatusJson(root, &initial_rev, initial_json, null, null);
    defer a.free(status_json);

    const SlowHook = struct {
        var status_body: []const u8 = "";
        var delay_ns: u64 = 0;
        var entered = std.atomic.Value(bool).init(false);

        fn statusHook(_: Context) ?[]u8 {
            return a.dupe(u8, status_body) catch null;
        }

        fn reloadHook(_: Context, _: playback.Config, new_rev: []const u8, preserve_convolution: bool) anyerror![]u8 {
            if (!preserve_convolution and delay_ns > 0) {
                entered.store(true, .release);
                std.time.sleep(delay_ns);
            }
            return u.fmt(
                "{{\"sessionState\":\"running\",\"session\":{{\"id\":\"test-session\",\"activeConfigurationRevision\":\"{s}\",\"pendingConfigurationRevision\":null,\"dspReloadError\":null}}}}",
                .{new_rev},
            );
        }
    };
    SlowHook.status_body = status_json;
    SlowHook.delay_ns = 0;
    SlowHook.entered.store(false, .release);
    test_hooks.status_fn = SlowHook.statusHook;
    test_hooks.reload_fn = SlowHook.reloadHook;

    var profiles = ProfileReload{};
    defer profiles.deinit();
    var preset_cache = PresetMetadataCache.init(a);
    defer preset_cache.deinit();
    const ctx = makeTestContext(root, home, ini, &profiles, &preset_cache);

    // 1. Transient solo toggle (persist == false) must acquire zero file locks.
    {
        const solo_req = try u.fmt(
            "{{\"revision\":\"{s}\",\"config\":{s},\"solo\":[true,false],\"persist\":false}}",
            .{ initial_rev, initial_json },
        );
        defer a.free(solo_req);
        const pair = try testLoopbackPair();
        defer pair.client_stream.close();
        {
            defer pair.server_stream.close();
            try applyDsp(ctx, solo_req, pair.server_stream);
        }
        const resp = try readHttpResponseAlloc(pair.client_stream);
        defer a.free(resp);
        try std.testing.expect(std.mem.startsWith(u8, resp, "HTTP/1.1 200 "));
        try std.testing.expect(std.mem.indexOf(u8, resp, "\"transient\":true") != null);
        try std.testing.expectEqual(@as(usize, 0), test_hooks.total_lock_acquires.load(.acquire));
        try std.testing.expect(!test_hooks.ipc_saw_lock_held.load(.acquire));
    }

    // 2. While a persisted applyDsp spends 500 ms inside reload-dsp IPC, a
    // concurrent putConfig and transient solo toggle succeed without ConfigurationBusy.
    SlowHook.delay_ns = 500 * std.time.ns_per_ms;
    SlowHook.entered.store(false, .release);
    const persist_req = try u.fmt(
        "{{\"revision\":\"{s}\",\"config\":{s},\"persist\":true}}",
        .{ initial_rev, next_json },
    );
    defer a.free(persist_req);

    const Worker = struct {
        ctx: Context,
        req: []const u8,
        ok: bool = false,
        done: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
        fn run(self: *@This()) void {
            defer self.done.store(true, .release);
            const pair = testLoopbackPair() catch return;
            defer pair.client_stream.close();
            {
                defer pair.server_stream.close();
                applyDsp(self.ctx, self.req, pair.server_stream) catch return;
            }
            const resp = readHttpResponseAlloc(pair.client_stream) catch return;
            defer a.free(resp);
            self.ok = std.mem.startsWith(u8, resp, "HTTP/1.1 200 ");
        }
    };
    var worker = Worker{ .ctx = ctx, .req = persist_req };
    const thread = try std.Thread.spawn(.{}, Worker.run, .{&worker});
    var joined = false;
    defer if (!joined) thread.join();

    while (!SlowHook.entered.load(.acquire) and !worker.done.load(.acquire)) {
        std.time.sleep(5 * std.time.ns_per_ms);
    }
    try std.testing.expect(SlowHook.entered.load(.acquire));

    // Concurrent transient solo during 500 ms reload-dsp delay succeeds.
    const staged_rev = revision(next_json);
    {
        const solo_req = try u.fmt(
            "{{\"revision\":\"{s}\",\"config\":{s},\"solo\":[false,true],\"persist\":false}}",
            .{ staged_rev, next_json },
        );
        defer a.free(solo_req);
        const pair = try testLoopbackPair();
        defer pair.client_stream.close();
        {
            defer pair.server_stream.close();
            try applyDsp(ctx, solo_req, pair.server_stream);
        }
        const resp = try readHttpResponseAlloc(pair.client_stream);
        defer a.free(resp);
        try std.testing.expect(std.mem.startsWith(u8, resp, "HTTP/1.1 200 "));
    }

    // Concurrent putConfig during 500 ms reload-dsp delay succeeds without ConfigurationBusy.
    {
        const put_json = try testPlaybackJson("0.9", null);
        defer a.free(put_json);
        const put_req = try u.fmt("{{\"revision\":\"{s}\",\"config\":{s}}}", .{ staged_rev, put_json });
        defer a.free(put_req);
        const pair = try testLoopbackPair();
        defer pair.client_stream.close();
        {
            defer pair.server_stream.close();
            try putConfig(ctx, "playback", put_req, pair.server_stream);
        }
        const resp = try readHttpResponseAlloc(pair.client_stream);
        defer a.free(resp);
        try std.testing.expect(std.mem.startsWith(u8, resp, "HTTP/1.1 200 "));
    }

    joined = true;
    thread.join();
    try std.testing.expect(worker.ok);
    try std.testing.expect(!test_hooks.ipc_saw_lock_held.load(.acquire));
}

test "activatePreset releases WriteLock before BackendStatus.query and publishLive IPC" {
    test_hooks.reset();
    defer test_hooks.reset();

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const home = try u.join(&.{ root, "home" });
    defer a.free(home);
    const presets_dir = try u.join(&.{ home, "presets" });
    defer a.free(presets_dir);
    try std.fs.cwd().makePath(presets_dir);
    const ini = try u.join(&.{ root, "fsa.ini" });
    defer a.free(ini);
    try u.write(ini, "[NSP]\nScheduler=Zig\n");
    const path = try u.join(&.{ home, "playback.json" });
    defer a.free(path);
    const preset_file = try u.join(&.{ presets_dir, "LivePreset.json" });
    defer a.free(preset_file);

    const initial_json = try testPlaybackJson("1.0", null);
    defer a.free(initial_json);
    const preset_json = try testPlaybackJson("0.85", null);
    defer a.free(preset_json);
    try u.write(path, initial_json);
    try u.write(preset_file, preset_json);

    const initial_rev = revision(initial_json);
    const status_json = try testRunningStatusJson(root, &initial_rev, initial_json, null, null);
    defer a.free(status_json);

    const PresetHook = struct {
        var status_body: []const u8 = "";
        fn statusHook(_: Context) ?[]u8 {
            return a.dupe(u8, status_body) catch null;
        }
        fn reloadHook(_: Context, _: playback.Config, new_rev: []const u8, _: bool) anyerror![]u8 {
            return u.fmt(
                "{{\"sessionState\":\"running\",\"session\":{{\"id\":\"test-session\",\"activeConfigurationRevision\":\"{s}\",\"pendingConfigurationRevision\":null,\"dspReloadError\":null}}}}",
                .{new_rev},
            );
        }
    };
    PresetHook.status_body = status_json;
    test_hooks.status_fn = PresetHook.statusHook;
    test_hooks.reload_fn = PresetHook.reloadHook;

    var profiles = ProfileReload{};
    defer profiles.deinit();
    var preset_cache = PresetMetadataCache.init(a);
    defer preset_cache.deinit();
    const ctx = makeTestContext(root, home, ini, &profiles, &preset_cache);

    const req = try u.fmt("{{\"revision\":\"{s}\"}}", .{initial_rev});
    defer a.free(req);
    const pair = try testLoopbackPair();
    defer pair.client_stream.close();
    {
        defer pair.server_stream.close();
        try activatePreset(ctx, "LivePreset", req, pair.server_stream);
    }
    const resp = try readHttpResponseAlloc(pair.client_stream);
    defer a.free(resp);
    try std.testing.expect(std.mem.startsWith(u8, resp, "HTTP/1.1 200 "));
    try std.testing.expect(std.mem.indexOf(u8, resp, "\"appliedLive\":true") != null);
    try std.testing.expect(!test_hooks.ipc_saw_lock_held.load(.acquire));
    try std.testing.expectEqual(@as(usize, 0), test_hooks.active_write_locks.load(.acquire));
}

fn expectExactObjectKeys(obj: std.json.ObjectMap, expected: []const []const u8) !void {
    try std.testing.expectEqual(expected.len, obj.count());
    for (expected) |key| {
        try std.testing.expect(obj.contains(key));
    }
}

test "PlaybackApplyResponse serializes flat JSON keys and explicit nulls for all variants" {
    const base_keys = [_][]const u8{
        "id",
        "path",
        "exists",
        "revision",
        "config",
        "validationError",
        "validationErrorDetail",
        "formDefaults",
        "apply",
        "appliedLive",
        "pendingLive",
        "activeConfigurationRevision",
        "pendingConfigurationRevision",
        "dspReloadError",
    };
    const dsp_keys = base_keys ++ [_][]const u8{"soloActive"};
    const transient_keys = dsp_keys ++ [_][]const u8{"transient"};
    const preset_keys = base_keys ++ [_][]const u8{ "preset", "requiresRestart", "liveCompatible" };

    var cfg = try u.parse("{\"renderer\":\"binaural\"}");
    defer cfg.deinit();

    const suggestions = FormDefaults{
        .stereoDownmixFilter = null,
        .pcmCapture = .{ .captureDll = null, .ingressDll = null, .inputEndpointId = null },
        .wasapiUpmix = .{ .dllPath = null, .modelPath = null, .freeSurroundDll = null, .cpuFallbackDll = null },
    };

    // 1. Persisted DSP apply response: exact 15 keys, exists: true, explicit nulls.
    {
        const resp = buildPlaybackApplyResponse(
            DspApplyExtra,
            "C:\\merula\\playback.json",
            true,
            "rev-1",
            cfg.value,
            suggestions,
            .{
                .apply_state = "live-applied",
                .applied_live = true,
                .active_rev = "rev-1",
            },
            .{ .soloActive = true },
        );
        const encoded = try u.json(resp);
        defer a.free(encoded);
        var parsed = try u.parse(encoded);
        defer parsed.deinit();
        const obj = parsed.value.object;
        try expectExactObjectKeys(obj, &dsp_keys);
        try std.testing.expect(!obj.contains("base"));
        try std.testing.expect(!obj.contains("extra"));
        try std.testing.expect(!obj.contains("transient"));
        try std.testing.expect(!obj.contains("preset"));
        try std.testing.expectEqualStrings("playback", obj.get("id").?.string);
        try std.testing.expectEqual(true, obj.get("exists").?.bool);
        try std.testing.expectEqual(true, obj.get("appliedLive").?.bool);
        try std.testing.expectEqual(false, obj.get("pendingLive").?.bool);
        try std.testing.expectEqual(true, obj.get("soloActive").?.bool);
        try std.testing.expect(obj.get("validationError").? == .null);
        try std.testing.expect(obj.get("validationErrorDetail").? == .null);
        try std.testing.expectEqualStrings("rev-1", obj.get("activeConfigurationRevision").?.string);
        try std.testing.expect(obj.get("pendingConfigurationRevision").? == .null);
        try std.testing.expect(obj.get("dspReloadError").? == .null);
    }

    // 2. Transient DSP apply response: exact 16 keys, exists: false preserved, transient: true.
    {
        const resp = buildPlaybackApplyResponse(
            TransientDspApplyExtra,
            "C:\\merula\\playback.json",
            false,
            "rev-missing",
            cfg.value,
            suggestions,
            .{},
            .{ .soloActive = false },
        );
        const encoded = try u.json(resp);
        defer a.free(encoded);
        var parsed = try u.parse(encoded);
        defer parsed.deinit();
        const obj = parsed.value.object;
        try expectExactObjectKeys(obj, &transient_keys);
        try std.testing.expect(!obj.contains("preset"));
        try std.testing.expectEqual(false, obj.get("exists").?.bool);
        try std.testing.expectEqual(true, obj.get("transient").?.bool);
        try std.testing.expectEqual(false, obj.get("soloActive").?.bool);
        try std.testing.expectEqualStrings("next-session", obj.get("apply").?.string);
        try std.testing.expect(obj.get("activeConfigurationRevision").? == .null);
        try std.testing.expect(obj.get("pendingConfigurationRevision").? == .null);
        try std.testing.expect(obj.get("dspReloadError").? == .null);
    }

    // 3. Preset activation response: exact 17 keys, exists: true, liveCompatible: null emitted explicitly.
    {
        const resp = buildPlaybackApplyResponse(
            PresetActivationExtra,
            "C:\\merula\\playback.json",
            true,
            "rev-2",
            cfg.value,
            suggestions,
            .{},
            .{ .preset = "Studio", .requiresRestart = false, .liveCompatible = null },
        );
        const encoded = try u.json(resp);
        defer a.free(encoded);
        var parsed = try u.parse(encoded);
        defer parsed.deinit();
        const obj = parsed.value.object;
        try expectExactObjectKeys(obj, &preset_keys);
        try std.testing.expect(!obj.contains("soloActive"));
        try std.testing.expect(!obj.contains("transient"));
        try std.testing.expectEqual(true, obj.get("exists").?.bool);
        try std.testing.expectEqualStrings("Studio", obj.get("preset").?.string);
        try std.testing.expectEqual(false, obj.get("requiresRestart").?.bool);
        try std.testing.expect(obj.get("liveCompatible").? == .null);
        try std.testing.expect(obj.get("validationError").? == .null);
        try std.testing.expect(obj.get("validationErrorDetail").? == .null);
        try std.testing.expect(obj.get("activeConfigurationRevision").? == .null);
        try std.testing.expect(obj.get("pendingConfigurationRevision").? == .null);
        try std.testing.expect(obj.get("dspReloadError").? == .null);
    }

    // 4. Preset activation response with populated optional fields and liveCompatible: false.
    {
        const resp = buildPlaybackApplyResponse(
            PresetActivationExtra,
            "C:\\merula\\playback.json",
            true,
            "rev-3",
            cfg.value,
            suggestions,
            .{
                .apply_state = "live-failed",
                .active_rev = "rev-2",
                .pending_rev = "rev-3",
                .dsp_err = "DspReloadFailed",
            },
            .{ .preset = "Cinema", .requiresRestart = true, .liveCompatible = false },
        );
        const encoded = try u.json(resp);
        defer a.free(encoded);
        var parsed = try u.parse(encoded);
        defer parsed.deinit();
        const obj = parsed.value.object;
        try expectExactObjectKeys(obj, &preset_keys);
        try std.testing.expectEqualStrings("Cinema", obj.get("preset").?.string);
        try std.testing.expectEqual(true, obj.get("requiresRestart").?.bool);
        try std.testing.expectEqual(false, obj.get("liveCompatible").?.bool);
        try std.testing.expectEqualStrings("live-failed", obj.get("apply").?.string);
        try std.testing.expectEqualStrings("rev-2", obj.get("activeConfigurationRevision").?.string);
        try std.testing.expectEqualStrings("rev-3", obj.get("pendingConfigurationRevision").?.string);
        try std.testing.expectEqualStrings("DspReloadFailed", obj.get("dspReloadError").?.string);
    }
}

fn invokeStatusJson(ctx: Context) !std.json.Parsed(u.Value) {
    const pair = try testLoopbackPair();
    defer pair.client_stream.close();
    {
        defer pair.server_stream.close();
        try status(ctx, pair.server_stream);
    }
    const resp = try readHttpResponseAlloc(pair.client_stream);
    defer a.free(resp);
    try std.testing.expect(std.mem.startsWith(u8, resp, "HTTP/1.1 200 "));
    const split = std.mem.indexOf(u8, resp, "\r\n\r\n") orelse return error.InvalidHttpResponse;
    return u.parse(resp[split + 4 ..]);
}

test "status skips resolveLogPath on healthy polls even when stale logs exist" {
    test_hooks.reset();
    defer test_hooks.reset();

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const home = try u.join(&.{ root, "home" });
    defer a.free(home);
    try std.fs.cwd().makePath(home);
    const ini = try u.join(&.{ root, "fsa.ini" });
    defer a.free(ini);
    try u.write(ini, "[NSP]\nScheduler=Zig\n");

    // Seed stale log artifacts in ctx.home to prove healthy polls do not probe them.
    const backend_log = try u.join(&.{ home, "backend.log" });
    defer a.free(backend_log);
    try u.write(backend_log, "stale backend log\n");
    const last_error = try u.join(&.{ home, "last-error.json" });
    defer a.free(last_error);
    try u.write(last_error, "{\"error\":\"PreviousFault\"}");

    const HealthyHook = struct {
        var status_body: ?[]const u8 = null;

        fn statusHook(_: Context) ?[]u8 {
            const body = status_body orelse return null;
            return a.dupe(u8, body) catch null;
        }
    };
    test_hooks.status_fn = HealthyHook.statusHook;

    var profiles = ProfileReload{};
    defer profiles.deinit();
    var preset_cache = PresetMetadataCache.init(a);
    defer preset_cache.deinit();
    const ctx = makeTestContext(root, home, ini, &profiles, &preset_cache);

    const healthy_payloads = [_]?[]const u8{
        "{\"sessionState\":\"running\",\"session\":{\"id\":\"s1\",\"outputDirectory\":\"C:/merula/sessions/s1\"}}",
        "{\"sessionState\":\"idle\"}",
        "{\"sessionState\":\"stopped\"}",
        null,
    };

    for (healthy_payloads) |payload| {
        HealthyHook.status_body = payload;
        test_hooks.resolve_log_path_calls.store(0, .release);

        var parsed = try invokeStatusJson(ctx);
        defer parsed.deinit();
        const obj = parsed.value.object;
        const recovery = obj.get("recovery").?.object;
        try std.testing.expectEqual(@as(usize, 0), test_hooks.resolve_log_path_calls.load(.acquire));
        try std.testing.expectEqual(false, recovery.get("available").?.bool);
        try std.testing.expectEqual(false, recovery.get("requiresDesktopControl").?.bool);
        try std.testing.expectEqual(false, recovery.get("canOpenLog").?.bool);
        try std.testing.expect(obj.get("fault").? == .null);
    }

    // On-demand POST /api/web/session/open-log must still resolve log files when healthy.
    HealthyHook.status_body = healthy_payloads[0];
    test_hooks.resolve_log_path_calls.store(0, .release);
    {
        const pair = try testLoopbackPair();
        defer pair.client_stream.close();
        {
            defer pair.server_stream.close();
            try sessionOpenLog(ctx, pair.server_stream);
        }
        const resp = try readHttpResponseAlloc(pair.client_stream);
        defer a.free(resp);
        try std.testing.expect(std.mem.startsWith(u8, resp, "HTTP/1.1 200 "));
        const split = std.mem.indexOf(u8, resp, "\r\n\r\n") orelse return error.InvalidHttpResponse;
        var parsed = try u.parse(resp[split + 4 ..]);
        defer parsed.deinit();
        try std.testing.expectEqual(@as(usize, 1), test_hooks.resolve_log_path_calls.load(.acquire));
        try std.testing.expectEqual(true, parsed.value.object.get("opened").?.bool);
    }
}

test "status probes resolveLogPath on faulted sessions and reports canOpenLog accurately" {
    test_hooks.reset();
    defer test_hooks.reset();

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const home = try u.join(&.{ root, "home" });
    defer a.free(home);
    try std.fs.cwd().makePath(home);
    const ini = try u.join(&.{ root, "fsa.ini" });
    defer a.free(ini);
    try u.write(ini, "[NSP]\nScheduler=Zig\n");

    const FaultHook = struct {
        var status_body: ?[]const u8 = null;

        fn statusHook(_: Context) ?[]u8 {
            const body = status_body orelse return null;
            return a.dupe(u8, body) catch null;
        }
    };
    test_hooks.status_fn = FaultHook.statusHook;

    var profiles = ProfileReload{};
    defer profiles.deinit();
    var preset_cache = PresetMetadataCache.init(a);
    defer preset_cache.deinit();
    const ctx = makeTestContext(root, home, ini, &profiles, &preset_cache);

    // 1. Faulted session without any log file: probes once, reports canOpenLog == false.
    FaultHook.status_body = "{\"sessionState\":\"faulted\",\"error\":\"SessionFaulted\"}";
    test_hooks.resolve_log_path_calls.store(0, .release);
    {
        var parsed = try invokeStatusJson(ctx);
        defer parsed.deinit();
        const obj = parsed.value.object;
        const recovery = obj.get("recovery").?.object;
        try std.testing.expectEqual(@as(usize, 1), test_hooks.resolve_log_path_calls.load(.acquire));
        try std.testing.expectEqual(true, recovery.get("available").?.bool);
        try std.testing.expectEqual(true, recovery.get("requiresDesktopControl").?.bool);
        try std.testing.expectEqual(false, recovery.get("canOpenLog").?.bool);
        try std.testing.expect(obj.get("fault").? == .object);
    }

    // Create backend.log inside ctx.home so subsequent faulted polls find a confined log file.
    const backend_log = try u.join(&.{ home, "backend.log" });
    defer a.free(backend_log);
    try u.write(backend_log, "fault details\n");

    // 2. Faulted, recovery-required, and non-null active_fault payloads probe once and report canOpenLog == true.
    const faulted_payloads = [_][]const u8{
        "{\"sessionState\":\"faulted\",\"error\":\"SessionFaulted\"}",
        "{\"sessionState\":\"recovery-required\"}",
        "{\"sessionState\":\"running\",\"fault\":{\"code\":\"AoipClockLost\",\"category\":\"aoip_output\",\"summary\":\"Clock lost\",\"detail\":\"Sync lost\",\"recoverable\":true,\"logPath\":\"\",\"occurredAt\":1}}",
    };
    for (faulted_payloads) |payload| {
        FaultHook.status_body = payload;
        test_hooks.resolve_log_path_calls.store(0, .release);

        var parsed = try invokeStatusJson(ctx);
        defer parsed.deinit();
        const obj = parsed.value.object;
        const recovery = obj.get("recovery").?.object;
        try std.testing.expectEqual(@as(usize, 1), test_hooks.resolve_log_path_calls.load(.acquire));
        try std.testing.expectEqual(true, recovery.get("available").?.bool);
        try std.testing.expectEqual(true, recovery.get("requiresDesktopControl").?.bool);
        try std.testing.expectEqual(true, recovery.get("canOpenLog").?.bool);
        try std.testing.expect(obj.get("fault").? == .object);
    }

    // 3. Backend IPC unavailable (obs_val == null) with persisted fault in session.json still probes.
    const session_json = try u.join(&.{ home, "session.json" });
    defer a.free(session_json);
    try u.write(
        session_json,
        "{\"state\":\"faulted\",\"fault\":{\"code\":\"HookStartTimeout\",\"category\":\"hook_activation\",\"summary\":\"Hook failed\",\"detail\":\"Timed out\",\"recoverable\":true,\"logPath\":\"\",\"occurredAt\":1}}",
    );
    FaultHook.status_body = null;
    test_hooks.resolve_log_path_calls.store(0, .release);
    {
        var parsed = try invokeStatusJson(ctx);
        defer parsed.deinit();
        const obj = parsed.value.object;
        const recovery = obj.get("recovery").?.object;
        try std.testing.expectEqual(@as(usize, 1), test_hooks.resolve_log_path_calls.load(.acquire));
        try std.testing.expectEqual(true, recovery.get("available").?.bool);
        try std.testing.expectEqual(true, recovery.get("requiresDesktopControl").?.bool);
        try std.testing.expectEqual(true, recovery.get("canOpenLog").?.bool);
        try std.testing.expect(obj.get("fault").? == .object);
    }
}
