// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const std = @import("std");
const u = @import("common.zig");
const module_guard = @import("module_guard.zig");
const host = @import("host.zig");
const backend = @import("backend.zig");
const control = @import("control.zig");
pub fn main() void {
    execute() catch |err| {
        std.debug.print("Merula Zig scheduler: {s}\n", .{@errorName(err)});
        std.process.exit(20);
    };
}
fn execute() !void {
    const args = try std.process.argsAlloc(u.a);
    defer std.process.argsFree(u.a, args);
    if (args.len < 2) return error.CommandRequired;
    if (std.mem.eql(u8, args[1], "list-tracker-midi")) return @import("tracker_midi.zig").listCommand(args);
    const exe = try std.fs.selfExePathAlloc(u.a);
    defer u.a.free(exe);
    const inferred = std.fs.path.dirname(std.fs.path.dirname(std.fs.path.dirname(exe) orelse return error.RootRequired) orelse return error.RootRequired) orelse return error.RootRequired;
    const root = u.option(args, "--root") orelse inferred;
    const runtime_root = if (module_guard.isProcessElevated()) inferred else root;
    if (std.mem.eql(u8, args[1], "validate-playback")) {
        const profile = @import("desktop_playback.zig");
        const path = u.option(args, "--playback-config") orelse return error.PlaybackConfigRequired;
        const check_filter = u.flag(args, "--check-lsac-filter");
        const bytes = if (check_filter) try @import("lsac_filter.zig").readPlayback(path) else try u.read(path);
        defer u.a.free(bytes);
        var parsed = try profile.parseConfined(u.a, bytes, root);
        defer parsed.deinit();
        if (check_filter) {
            parsed.value.checkLsacFilter() catch |err| {
                const fault = @import("fault.zig").classifyError(@errorName(err), "preflight", "", 0);
                std.debug.print("{s}\n", .{fault.detail});
                return err;
            };
            // The targeted check never echoes user paths or file contents.
            const report = try u.json(.{ .valid = true, .lsacFilterChecked = parsed.value.lsacEnabled(), .audioDevicesOpened = false });
            defer u.a.free(report);
            try std.io.getStdOut().writer().print("{s}\n", .{report});
            return;
        }
        const processing = parsed.value.processingConfig();
        const channels = parsed.value.channelCount();
        const labels = try parsed.value.labels();
        const selection = try profile.select(parsed.value.renderer, parsed.value.mode);
        const aoip = std.mem.eql(u8, parsed.value.outputBackend, "aoip");
        const active = std.mem.eql(u8, parsed.value.sourcePolicy, "active");
        const unified = std.mem.eql(u8, parsed.value.sourcePolicy, "unified");
        // Offline validation has no device observation. Keep a configured value,
        // an exact request and the 48 kHz source clock distinct in the response.
        const result = try u.json(.{
            .valid = true,
            .renderer = selection.backend,
            .rendererMode = selection.mode,
            .playback = parsed.value,
            .effectiveOutputSelection = .{
                .sourcePolicy = parsed.value.sourcePolicy,
                .sourceStream = if (aoip and active) null else @as(?u32, parsed.value.sourceStream),
                .hotSwitch = aoip and !unified,
            },
            .sourceChannels = channels,
            .outputLayout = (try parsed.value.preset()).id,
            .deviceOutputLayout = parsed.value.deviceLayout(),
            .sourceSampleRate = processing.sample_rate,
            .configuredDeviceSampleRate = parsed.value.sampleRate,
            .requestedDeviceSampleRate = parsed.value.requestedDeviceSampleRate(),
            .deviceRatePolicy = parsed.value.deviceRatePolicy(),
            .deviceSampleRate = @as(?f64, null),
            .deviceBufferFrames = @as(?u32, null),
            .deviceBufferMs = @as(?f64, null),
            .deviceRateMismatch = @as(?bool, null),
            .sourceChannelIndices = try parsed.value.sources(),
            .physicalChannelIndices = try parsed.value.physical(),
            .outputChannelLabels = labels[0..channels],
            .effectiveOutputLifecycle = .{
                .lifetime = if (aoip) "fsa" else "session",
                .noInput = "silence",
                .startupTimeoutMs = @as(u32, 0),
                .rebufferTimeoutMs = @as(u32, 0),
                .maxRebuffers = @as(u32, 0),
                .drainTimeoutMs = parsed.value.drainTimeoutMs,
            },
            .effectiveOutputProcessing = .{
                .bypass = processing.bypass,
                .effectiveBypass = processing.bypass or processing.neutral(),
                .placement = "rust-output-pool",
                .master = processing.master,
                .trim = processing.trim[0..channels],
                .delayFrames = processing.delay_frames[0..channels],
                .mute = processing.mute[0..channels],
                .invert = processing.invert[0..channels],
                .limiter = .{
                    .enabled = processing.limiter,
                    .ceiling = processing.ceiling,
                    .releaseMs = processing.release_ms,
                    .configuredLookaheadFrames = processing.lookahead_frames,
                    .effectiveLookaheadFrames = if (processing.limiter and !processing.bypass) processing.lookahead_frames else @as(u32, 0),
                    .detector = processing.limiterDetector(),
                },
            },
        });
        defer u.a.free(result);
        try std.io.getStdOut().writer().print("{s}\n", .{result});
        return;
    }
    if (std.mem.eql(u8, args[1], "validate-binaural")) {
        return @import("validate_binaural.zig").run(args, root);
    }
    if (std.mem.eql(u8, args[1], "host")) return host.run(args, runtime_root);
    // Capture-profile work requested by a UI action or an offline import. It
    // never needs the session home; the cached profile path is fixed.
    if (std.mem.eql(u8, args[1], "profile-resolve")) std.process.exit(try @import("profile_cli.zig").resolve(args, root));
    if (std.mem.eql(u8, args[1], "profile-import")) std.process.exit(try @import("profile_cli.zig").importProfile(args, root));
    const requested_home = u.option(args, "--home");
    if (std.mem.eql(u8, args[1], "web-host")) {
        const local = try std.process.getEnvVarOwned(u.a, "LOCALAPPDATA");
        defer u.a.free(local);
        const defaultUserHome = try u.join(&.{ local, "Merula" });
        defer u.a.free(defaultUserHome);
        const userHome = requested_home orelse defaultUserHome;
        return @import("web_host.zig").serve(args, root, userHome);
    }
    const elevated = module_guard.isProcessElevated();
    const resolved_home = if (elevated)
        try module_guard.resolveElevatedRuntimeHome(u.a, requested_home)
    else blk: {
        if (requested_home) |override| break :blk try u.a.dupe(u8, override);
        const local = try std.process.getEnvVarOwned(u.a, "LOCALAPPDATA");
        defer u.a.free(local);
        break :blk try u.join(&.{ local, "Merula" });
    };
    defer u.a.free(resolved_home);
    const home = resolved_home;
    if (std.mem.eql(u8, args[1], "verify-hook-baseline")) return @import("stop_proof.zig").printBaseline(root, home);
    if (std.mem.eql(u8, args[1], "media-foundation")) return @import("media_foundation.zig").update(args, home);
    if (std.mem.eql(u8, args[1], "standby-start")) return @import("aoip_resident.zig").start(args, runtime_root, home);
    if (std.mem.eql(u8, args[1], "aoip-resident")) return @import("aoip_resident.zig").serve(args, runtime_root, home);
    if (std.mem.eql(u8, args[1], "resident-session")) std.process.exit(try @import("aoip_resident.zig").session(args, runtime_root, home));
    if (std.mem.eql(u8, args[1], "serve")) return backend.serve(args, root, home);
    if (std.mem.eql(u8, args[1], "backend-start")) return control.ensure(args, root, home);
    if (std.mem.eql(u8, args[1], "request")) {
        const action = u.option(args, "--action") orelse "status";
        var value = try u.parse(u.option(args, "--json") orelse "{}");
        defer value.deinit();
        const reply = try backend.request(home, action, value.value);
        defer u.a.free(reply);
        try std.io.getStdOut().writer().print("{s}\n", .{reply});
        return;
    }
    std.process.exit(try control.run(args, runtime_root, home));
}
