//! Headphone bridge negotiation and temporary storage used by the native calls.
const std = @import("std");
const hp = @import("binaural.zig");
const Desktop = @import("desktop_playback.zig").Config;
const Pipeline = @import("native.zig").Pipeline;
const expect = std.testing.expect;
const expectError = std.testing.expectError;

fn bridge(comptime mask: u32) *const fn () callconv(.C) u32 {
    return &struct {
        fn capabilities() callconv(.C) u32 {
            return mask;
        }
    }.capabilities;
}

fn trackedDesktop() Desktop {
    return .{
        .renderer = "binaural",
        .outputBackend = "wasapi",
        .wasapi = .{ .endpointId = "fixture", .mode = "exclusive", .periodFrames = 128 },
        .binaural = .{ .headTracking = .{ .enabled = true, .source = .opentrack } },
    };
}

// Read through the same prefix the bridge receives. Do not touch an extension
// until the advertised size and version match its layout.
fn checkV3(prefix: *const hp.Native, flags: u32, prediction_us: u32) callconv(.C) bool {
    if (prefix.version != 3 or prefix.size != 104) return false;
    const full: *const hp.NativeV3 = @fieldParentPtr("base", prefix);
    return full.flags == flags and full.prediction_us == prediction_us;
}

test "P2 native creation preserves the v2 layout until tracking is requested" {
    try expect(@sizeOf(hp.NativeV3) == 104 and @offsetOf(hp.NativeV3, "base") == 0);
    try expect(@offsetOf(hp.NativeV3, "flags") == 96 and @offsetOf(hp.NativeV3, "prediction_us") == 100);
    var desktop = trackedDesktop();
    desktop.binaural.?.headTracking.enabled = false;
    const disabled = desktop.binaural.?.nativeV3();
    try expect(disabled.base.version == 2 and disabled.base.size == @sizeOf(hp.Native));
    try expect(disabled.flags == 0 and disabled.prediction_us == 0);
    desktop.binaural.?.decoder = .@"magls-pc";
    desktop.binaural.?.nearFieldDvf = false;
    desktop.binaural.?.sofaFile = "C:/room/ears.sofa";
    desktop.binaural.?.brirFile = "C:/room/matrix.wav";
    const legacy = try Pipeline.binauralCreationConfig(bridge(0x87), &desktop);
    try expect(legacy.base.base.version == 2 and legacy.base.base.size == 96);
    try expect(legacy.base.base.decoder == 0 and legacy.base.base.near_field_dvf == 0);
    desktop.binaural.?.headTracking.enabled = true;
    try expectError(error.BinauralRendererUnavailable, Pipeline.binauralCreationConfig(bridge(0x87), &desktop));
    try expectError(error.BinauralRendererUnavailable, Pipeline.binauralCreationConfig(bridge(0x08), &desktop));
    const tracked = try Pipeline.binauralCreationConfig(bridge(0x0c), &desktop);
    try expect(checkV3(&tracked.base.base, 1, 4667));
    try expect(tracked.base.base.decoder == 0 and tracked.base.base.near_field_dvf == 0);
}

test "P2 native creation distinguishes free-field SOFA from measured room SOFA" {
    var desktop = trackedDesktop();
    desktop.binaural.?.sofaFile = "C:/room/ears.sofa";
    _ = try Pipeline.binauralCreationConfig(bridge(0x0c), &desktop);
    desktop.binaural.?.brirFile = "C:/room/measured.SoFa";
    try expectError(error.BinauralRendererUnavailable, Pipeline.binauralCreationConfig(bridge(0x0c), &desktop));
    try expectError(error.BinauralRendererUnavailable, Pipeline.binauralCreationConfig(bridge(0x14), &desktop));
    _ = try Pipeline.binauralCreationConfig(bridge(0x1c), &desktop);
    desktop.binaural.?.headTracking.enabled = false;
    const room = try Pipeline.binauralCreationConfig(bridge(0x14), &desktop);
    try expect(room.base.base.version == 2 and room.base.base.size == 96);
}

test "P2 native prediction uses source and device clocks separately and caps long periods" {
    var desktop = trackedDesktop();
    const caps = bridge(0x3f);
    desktop.sampleRate = 96000;
    desktop.wasapi.?.periodFrames = 192;
    const high_rate = try Pipeline.binauralCreationConfig(caps, &desktop);
    try expect(checkV3(&high_rate.base.base, 1, 4000));
    desktop.outputProcessing = .{ .bypass = true };
    const bypass = try Pipeline.binauralCreationConfig(caps, &desktop);
    try expect(checkV3(&bypass.base.base, 1, 3000));
    desktop.wasapi.?.mode = "shared";
    desktop.sampleRate = 48000;
    const system_mix = try Pipeline.binauralCreationConfig(caps, &desktop);
    try expect(checkV3(&system_mix.base.base, 1, 5000));
    desktop.outputBackend = "asio";
    desktop.outputProcessing = .{ .limiter = .{ .enabled = false } };
    desktop.sampleRate = 44100;
    desktop.bufferFrames = 441;
    const asio = try Pipeline.binauralCreationConfig(caps, &desktop);
    try expect(checkV3(&asio.base.base, 1, 11000));
    desktop.bufferFrames = 0;
    const automatic = try Pipeline.binauralCreationConfig(caps, &desktop);
    try expect(checkV3(&automatic.base.base, 1, 1000));
    desktop.bufferFrames = 2048;
    const capped = try Pipeline.binauralCreationConfig(caps, &desktop);
    try expect(checkV3(&capped.base.base, 1, 15000));
}

test "P2 native scalar reload preserves the session and rejects a truncated extension" {
    const params = trackedDesktop().binaural.?.native();
    const scalar = try Pipeline.binauralReloadConfig(bridge(0x06), params, null);
    try expect(scalar.base.base.version == 2 and scalar.base.base.size == 96);
    try expect(scalar.base.base.sofa == null and scalar.base.base.brir == null and scalar.base.flags == 0);
    var bad = params;
    bad.size = 104;
    try expectError(error.InvalidBinauralConfig, Pipeline.binauralReloadConfig(bridge(0x3f), bad, null));
    bad.version = 3;
    try expectError(error.InvalidBinauralConfig, Pipeline.binauralReloadConfig(bridge(0x3f), bad, null));
    bad.size = 96;
    try expectError(error.InvalidBinauralConfig, Pipeline.binauralReloadConfig(bridge(0x3f), bad, null));
}

test "P2 native profile replacement requires its own capability and normalizes removal markers" {
    var params = (hp.Settings{ .headRadiusMm = 91 }).native();
    params.sofa = "C:/room/ears.sofa";
    params.brir = "";
    try expectError(error.BinauralReloadUnavailable, Pipeline.binauralReloadConfig(bridge(0x1f), params, null));
    try expectError(error.BinauralReloadUnavailable, Pipeline.binauralReloadConfig(bridge(0x24), params, null));
    const ears = try Pipeline.binauralReloadConfig(bridge(0x26), params, null);
    try expect(checkV3(&ears.base.base, 2, 0));
    try expect(ears.base.base.radius == 91 and ears.base.base.sofa == params.sofa and ears.base.base.brir == null);
    params.sofa = "";
    params.brir = "C:/room/room.SOFA";
    try expectError(error.BinauralReloadUnavailable, Pipeline.binauralReloadConfig(bridge(0x26), params, null));
    const room = try Pipeline.binauralReloadConfig(bridge(0x36), params, null);
    try expect(checkV3(&room.base.base, 2, 0));
    try expect(room.base.base.sofa == null and room.base.base.brir == params.brir);
    params.brir = "";
    const cleared = try Pipeline.binauralReloadConfig(bridge(0x26), params, null);
    try expect(checkV3(&cleared.base.base, 2, 0));
    try expect(cleared.base.base.sofa == null and cleared.base.base.brir == null);
}

fn verifyTrim(prefix: *const hp.Native, flags: u32, prediction: u32, seconds: f32) callconv(.C) bool {
    if (prefix.version != 4 or prefix.size != 112) return false;
    const v3: *const hp.NativeV3 = @fieldParentPtr("base", prefix);
    const v4: *const hp.NativeV4 = @fieldParentPtr("base", v3);
    return v3.flags == flags and v3.prediction_us == prediction and v4.decay_trim_s == seconds and v4.reserved == 0;
}

test "P2 native measured decay uses v4 only when set and retains tracking at creation" {
    try expect(@sizeOf(hp.NativeV4) == 112 and @offsetOf(hp.NativeV4, "base") == 0);
    try expect(@offsetOf(hp.NativeV4, "decay_trim_s") == 104 and @offsetOf(hp.NativeV4, "reserved") == 108);
    var desktop = trackedDesktop();
    desktop.binaural.?.decayTrimS = 0;
    try expectError(error.InvalidBinauralConfig, Pipeline.binauralCreationConfig(bridge(0x7f), &desktop));
    desktop.binaural.?.brirFile = "C:/room/measured.wav";
    try expectError(error.BinauralRendererUnavailable, Pipeline.binauralCreationConfig(bridge(0x3f), &desktop));
    try expectError(error.BinauralRendererUnavailable, Pipeline.binauralCreationConfig(bridge(0x4c), &desktop));
    const zero = try Pipeline.binauralCreationConfig(bridge(0x5c), &desktop);
    try expect(verifyTrim(&zero.base.base, 1, 4667, 0));
    desktop.binaural.?.headTracking.enabled = false;
    desktop.binaural.?.brirFile = "C:/room/measured.sofa";
    desktop.binaural.?.decayTrimS = 0.375;
    const fixed = try Pipeline.binauralCreationConfig(bridge(0x54), &desktop);
    try expect(verifyTrim(&fixed.base.base, 0, 0, 0.375));
    var params = desktop.binaural.?.native();
    params.brir = "C:/room/measured.sofa";
    try expectError(error.BinauralReloadUnavailable, Pipeline.binauralReloadConfig(bridge(0x3f), params, 0.375));
    try expectError(error.BinauralReloadUnavailable, Pipeline.binauralReloadConfig(bridge(0x56), params, 0.375));
    const changed = try Pipeline.binauralReloadConfig(bridge(0x76), params, 0.375);
    try expect(verifyTrim(&changed.base.base, 2, 0, 0.375));
    try expect(changed.base.base.brir == params.brir);
    const cleared = try Pipeline.binauralReloadConfig(bridge(0x36), params, null);
    try expect(checkV3(&cleared.base.base, 2, 0));
    try expect(cleared.base.base.brir == params.brir);
    for ([_]f32{ -0.01, std.math.nan(f32), std.math.inf(f32) }) |bad| {
        desktop.binaural.?.decayTrimS = bad;
        try expectError(error.InvalidBinauralConfig, Pipeline.binauralCreationConfig(bridge(0x7f), &desktop));
        try expectError(error.InvalidBinauralConfig, Pipeline.binauralReloadConfig(bridge(0x7f), params, bad));
    }
    params.brir = "";
    try expectError(error.InvalidBinauralConfig, Pipeline.binauralReloadConfig(bridge(0x7f), params, 0));
}

test "P2 native decay rejects invalid JSON before narrowing and preserves optional limits" {
    for ([_]std.json.Value{
        .{ .bool = true },
        .{ .string = "1" },
        .{ .integer = -1 },
        .{ .float = -1e-60 },
        .{ .float = 1e60 },
        .{ .float = std.math.nan(f64) },
    }) |bad| try expectError(error.InvalidBinauralConfig, hp.decodeDecayTrim(bad));
    try expect(try hp.decodeDecayTrim(.null) == null);
    try expect(try hp.decodeDecayTrim(.{ .integer = 0 }) == 0);
    try expect(try hp.decodeDecayTrim(.{ .float = 0.125 }) == 0.125);
    try expect(try hp.decodeDecayTrim(.{ .number_string = "0.25" }) == 0.25);
    try expectError(error.InvalidBinauralConfig, hp.decodeDecayTrim(.{ .number_string = "nan" }));
    try expectError(error.InvalidBinauralConfig, hp.decodeDecayTrim(.{ .number_string = "-1e-60" }));
    try expectError(error.InvalidBinauralConfig, hp.decodeDecayTrim(.{ .number_string = "1e60" }));
}

// A half-second impulse response with 0.4 s decay and a low stationary
// background. The two ears have different gains. No captured audio is needed.
fn writeRoom(dir: std.fs.Dir, name: []const u8, channels: u16) !void {
    const frames: u32 = if (channels == 4) 1 else 24_000;
    const bytes: u32 = frames * channels * 4;
    const file = try dir.createFile(name, .{});
    defer file.close();
    var buffer = std.io.bufferedWriter(file.writer());
    const writer = buffer.writer();
    try writer.writeAll("RIFF");
    try writer.writeInt(u32, 36 + bytes, .little);
    try writer.writeAll("WAVEfmt ");
    try writer.writeInt(u32, 16, .little);
    try writer.writeInt(u16, 3, .little);
    try writer.writeInt(u16, channels, .little);
    try writer.writeInt(u32, 48_000, .little);
    try writer.writeInt(u32, 48_000 * @as(u32, channels) * 4, .little);
    try writer.writeInt(u16, 4 * channels, .little);
    try writer.writeInt(u16, 32, .little);
    try writer.writeAll("data");
    try writer.writeInt(u32, bytes, .little);
    for (0..frames) |i| {
        const noise: f32 = if (i % 2 == 0) 0.0001 else -0.0001;
        const level = if (channels == 4) 0.5 else @exp(@as(f32, @floatFromInt(i)) * (-3 * @log(10.0) / 19_200.0)) + noise;
        var samples = [_]f32{ level, level * 0.5 } ** 8;
        samples[6..8].* = .{ 0, 0 }; // Impulcifer's reserved LFE pair.
        try writer.writeAll(std.mem.sliceAsBytes(samples[0..channels]));
    }
    try buffer.flush();
}

test "P2 native release bridge applies, clears and rolls back measured decay in memory" {
    const a = std.testing.allocator;
    const dll = std.process.getEnvVarOwned(a, "NSP_RENDER_BRIDGE_TEST_DLL") catch |err| switch (err) {
        error.EnvironmentVariableNotFound => return error.SkipZigTest,
        else => return err,
    };
    defer a.free(dll);
    const dsp = @import("output_processing.zig");
    const Sink = struct {
        ready: std.Thread.ResetEvent = .{},
        sequence: u64 = 0,
        energy: f64 = 0,

        fn publish(context: ?*anyopaque, _: u64, pcm: [*]const f32, frames: u32, channels: u32, tail: u32, token: ?*anyopaque, release: @import("output_stream.zig").Stream.Release) callconv(.C) c_int {
            defer release(token);
            if (tail != 0) return 0;
            const self: *@This() = @ptrCast(@alignCast(context.?));
            self.energy = 0;
            if (frames == 480 and channels == 2) {
                for (pcm[0..960]) |v| self.energy += @as(f64, v) * v;
            }
            self.ready.set();
            return 0;
        }

        fn lateEnergy(self: *@This(), pipe: *Pipeline) !f64 {
            // Four silent blocks cover the profile fade. Leave a full room
            // response between probes and measure 100–200 ms after each pulse.
            var packet = [_]u32{0} ** (8 + 480);
            packet[0..4].* = .{ 1, 480, 2, 4 };
            packet[7] = @bitCast(@as(f32, 1));
            var total: f64 = 0;
            for (0..60) |block| {
                packet[8] = @bitCast(@as(f32, if (block == 4) 0.25 else 0));
                self.ready.reset();
                const bytes = std.mem.asBytes(&packet);
                try expect(pipe.submit(pipe.handle, self.sequence, 1, bytes, bytes.len) == 0);
                self.sequence += 1;
                try self.ready.timedWait(5 * std.time.ns_per_s);
                if (block >= 14 and block < 24) total += self.energy;
            }
            try expect(total > 0 and std.math.isFinite(total));
            return total;
        }
    };
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try writeRoom(tmp.dir, "room.wav", 16);
    try writeRoom(tmp.dir, "matrix.wav", 4);
    const path = try tmp.dir.realpathAlloc(a, "room.wav");
    defer a.free(path);
    const room = try a.dupeZ(u8, path);
    defer a.free(room);
    const matrix_path = try tmp.dir.realpathAlloc(a, "matrix.wav");
    defer a.free(matrix_path);
    const matrix = try a.dupeZ(u8, matrix_path);
    defer a.free(matrix);

    var sink = Sink{};
    var desktop = trackedDesktop();
    desktop.binaural.?.mode = .brir;
    desktop.binaural.?.equalLoudnessMatch = false;
    desktop.binaural.?.brirFile = room;
    desktop.binaural.?.decayTrimS = 0.2;
    var pipe = try Pipeline.initBinaural(dll, "", 8, desktop, false);
    defer pipe.close();
    const Bind = *const fn (?*anyopaque, *const dsp.NativeConfig, *const @TypeOf(Sink.publish), ?*anyopaque) callconv(.C) c_int;
    const bind = try @import("common.zig").symbol(Bind, &pipe.lib, "nsp_pipeline_set_native_pool_output");
    const settings = dsp.Config{ .channels = 2, .limiter = false, .lookahead_frames = 0 };
    const native = dsp.NativeConfig.from(settings);
    try expect(bind(pipe.handle, &native, Sink.publish, &sink) == 0);
    const short = try sink.lateEnergy(&pipe);
    var params = desktop.binaural.?.native();
    params.sofa = "";
    params.brir = room.ptr;
    var stale = try pipe.prepareLiveReloadWithDecay(settings, null, params, 0.1);
    defer stale.discard();
    var clear = try pipe.prepareLiveReload(settings, null, params);
    try clear.commit();
    try expectError(error.InvalidBinauralConfig, stale.commit());
    const full = try sink.lateEnergy(&pipe);
    try expect(short < 0.1 * full);
    params.brir = matrix.ptr;
    // Confirm the very same legacy matrix is accepted without trimming.
    var legacy = try pipe.prepareLiveReload(settings, null, params);
    legacy.discard();
    try expectError(error.BinauralBrirDecayTrimUnsupported, pipe.prepareLiveReloadWithDecay(settings, null, params, 0.2));
    try std.testing.expectApproxEqRel(full, try sink.lateEnergy(&pipe), 1e-5);
    params.brir = room.ptr;
    var restore = try pipe.prepareLiveReloadWithDecay(settings, null, params, 0.2);
    try restore.commit();
    try std.testing.expectApproxEqRel(short, try sink.lateEnergy(&pipe), 1e-5);
    var result = try pipe.finish();
    defer result.deinit();
    try expect(result.value.object.get("passed").?.bool);
}
