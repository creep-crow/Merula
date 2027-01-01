// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! ASIO owner adapter. Submits borrowed Rust pool blocks; no PCM staging copy.
const std = @import("std");
const processing = @import("output_processing.zig");
pub const Stream = @import("output_stream.zig").Stream;
const c = @cImport({
    @cDefine("NSP_ASIO_STATIC", "1");
    @cInclude("asio_output_c.h");
});
pub const Backend = struct {
    // InterleavedPcmQueue holds 192000 source frames. DiscardBefore erases
    // in 4096-frame batches and retains the sinc history (at most 862 frames
    // even at 8 kHz). Leave space for all submissions in one owner pass.
    const submit_budget = 4;
    const source_high_water = 192_000 - 4096 - 1024 - submit_budget * Stream.frames;

    pub const Config = struct {
        dll_path: [1024:0]u8 = std.mem.zeroes([1024:0]u8),
        driver_id: [4095:0]u8 = std.mem.zeroes([4095:0]u8),
        source_channels: u32 = 12,
        output_channels: u32 = 12,
        sources: [32]u32 = [_]u32{0} ** 32,
        physical: [32]i32 = [_]i32{0} ** 32,
        buffer_frames: i32 = 0,
        sample_rate: f64 = 48000,
        binaural: bool = false,
        // Explicit opt-in for 120/128-frame packet pacing. The legacy
        // reserve and 256/480-frame path remain the default.
        low_latency_jit: bool = false,
        clock_sync: bool = true,
        reopen_on_reset: bool = true,
        stream: ?*Stream = null,
        processing: processing.Config = .{},
        prebuffer_frames: u32 = 0,
        // Legacy playback-file controls, accepted but inactive for session output.
        startup_timeout_ms: u32 = 0,
        rebuffer_timeout_ms: u32 = 0,
        max_rebuffers: u32 = 0,
        drain_timeout_ms: u32 = 5000,
        pub fn setOutputOrder(self: *Config, name: []const u8) !void {
            if (self.source_channels != 12 or self.output_channels != 12) return error.OutputOrderRequiresTwelveChannels;
            const indices = try @import("output_layout.zig").sources(name);
            @memcpy(self.sources[0..12], &indices);
        }
        pub fn init(path: []const u8, driver: []const u8) !Config {
            if (path.len == 0 or path.len > 1024 or driver.len == 0 or driver.len > 4095 or
                std.mem.indexOfScalar(u8, path, 0) != null or std.mem.indexOfScalar(u8, driver, 0) != null) return error.InvalidPathOrDriver;
            var config = Config{};
            @memcpy(config.dll_path[0..path.len], path);
            @memcpy(config.driver_id[0..driver.len], driver);
            for (0..32) |i| {
                config.sources[i] = @intCast(i);
                config.physical[i] = @intCast(i);
            }
            return config;
        }
    };
    dll: ?std.DynLib = null,
    handle: c.nsp_asio_handle = null,
    open_fn: *const @TypeOf(c.nsp_asio_open) = undefined,
    start_fn: *const @TypeOf(c.nsp_asio_start) = undefined,
    stop_fn: *const @TypeOf(c.nsp_asio_stop) = undefined,
    close_fn: *const @TypeOf(c.nsp_asio_close) = undefined,
    error_fn: *const @TypeOf(c.nsp_asio_last_error) = undefined,
    submit_fn: *const @TypeOf(c.nsp_asio_submit) = undefined,
    prime_fn: *const @TypeOf(c.nsp_asio_prime) = undefined,
    service_fn: *const @TypeOf(c.nsp_asio_service) = undefined,
    service_wait_fn: ?*const @TypeOf(c.nsp_asio_service_wait) = null,
    signal_wake_fn: ?*const @TypeOf(c.nsp_asio_signal_wake) = null,
    finish_fn: *const @TypeOf(c.nsp_asio_finish_input) = undefined,
    stats_fn: *const @TypeOf(c.nsp_asio_get_stats) = undefined,
    device_frames_fn: ?*const @TypeOf(c.nsp_asio_get_device_frames) = null,
    hold_fn: *const @TypeOf(c.nsp_asio_hold) = undefined,
    wake_mutex: std.Thread.Mutex = .{},
    wake_handle: c.nsp_asio_handle = null,
    stream: ?*Stream = null,
    limits: Config = .{},
    timer: ?std.time.Timer = null,
    since: u64 = 0,
    state: @import("output_stream.zig").State = .waiting,
    next_frame: u64 = 0,
    last_starved: u64 = 0,
    rebuffers: u32 = 0,
    rebuffer_wait_ns: u64 = 0,
    device_eof: bool = false,
    last_code: i32 = 0,
    message: [1024]u8 = [_]u8{0} ** 1024,
    fn check(self: *Backend, code: i32) !void {
        self.last_code = code;
        if (code == 0) return;
        _ = self.error_fn(&self.message, self.message.len);
        return switch (code) {
            c.NSP_ASIO_INVALID => error.InvalidAsioInput,
            c.NSP_ASIO_STATE => error.AsioState,
            c.NSP_ASIO_NO_MEMORY => error.OutOfMemory,
            c.NSP_ASIO_RATE_UNSUPPORTED => error.AsioSampleRateUnsupported,
            else => error.AsioDeviceFailure,
        };
    }
    pub fn errorDetail(self: *Backend, failure: anyerror) []const u8 {
        return switch (failure) {
            error.InvalidAsioInput, error.AsioState, error.OutOfMemory, error.AsioDeviceFailure, error.AsioSampleRateUnsupported => std.mem.sliceTo(&self.message, 0),
            else => @errorName(failure),
        };
    }
    fn nativeFlags(config: *const Config, supports_binaural: bool) !u32 {
        var flags: u32 = 0;
        if (config.clock_sync) flags |= c.NSP_ASIO_CLOCK_SYNC;
        if (config.reopen_on_reset) flags |= c.NSP_ASIO_REOPEN_ON_RESET;
        if (config.binaural) {
            if (config.source_channels != 2 or config.output_channels != 2) return error.BinauralRequiresStereo;
            if (config.sample_rate != 44100 and config.sample_rate != 48000 and
                config.sample_rate != 88200 and config.sample_rate != 96000 and
                config.sample_rate != 176400 and config.sample_rate != 192000)
                return error.InvalidBinauralSampleRate;
            // ABI v1 DLLs without the additive counter export cannot enforce
            // the binaural clock policy across a driver reset.
            if (!supports_binaural) return error.AsioBinauralAbiRequired;
            flags |= c.NSP_ASIO_BINAURAL_RATE;
        }
        if (config.low_latency_jit) flags |= c.NSP_ASIO_LOW_LATENCY_JIT;
        return flags;
    }
    pub fn open(self: *Backend, config: Config) !void {
        if (self.dll != null) return error.AsioAlreadyOpen;
        if (config.stream != null and (config.source_channels != config.stream.?.channel_count or config.processing.channels != config.source_channels or
            config.drain_timeout_ms == 0 or config.prebuffer_frames > 48000)) return error.InvalidPlaybackConfig;
        var dll = try @import("native_library.zig").open(std.mem.sliceTo(&config.dll_path, 0));
        errdefer dll.close();
        const version = dll.lookup(*const @TypeOf(c.nsp_asio_abi_version), "nsp_asio_abi_version") orelse return error.MissingAsioExport;
        if (version() != c.NSP_ASIO_ABI_VERSION) return error.AsioAbiMismatch;
        inline for (.{ "open", "start", "stop", "close" }) |name| {
            @field(self, name ++ "_fn") = dll.lookup(*const @TypeOf(@field(c, "nsp_asio_" ++ name)), "nsp_asio_" ++ name) orelse return error.MissingAsioExport;
        }
        self.error_fn = dll.lookup(*const @TypeOf(c.nsp_asio_last_error), "nsp_asio_last_error") orelse return error.MissingAsioExport;
        self.service_wait_fn = dll.lookup(*const @TypeOf(c.nsp_asio_service_wait), "nsp_asio_service_wait");
        self.signal_wake_fn = dll.lookup(*const @TypeOf(c.nsp_asio_signal_wake), "nsp_asio_signal_wake");
        if (config.stream != null) {
            inline for (.{ .{ "submit_fn", "submit" }, .{ "prime_fn", "prime" }, .{ "service_fn", "service" }, .{ "finish_fn", "finish_input" }, .{ "stats_fn", "get_stats" }, .{ "hold_fn", "hold" } }) |names| {
                @field(self, names[0]) = dll.lookup(*const @TypeOf(@field(c, "nsp_asio_" ++ names[1])), "nsp_asio_" ++ names[1]) orelse return error.MissingAsioExport;
            }
        }
        var input = std.mem.zeroes(c.nsp_asio_config);
        input.struct_size = @sizeOf(c.nsp_asio_config);
        input.abi_version = c.NSP_ASIO_ABI_VERSION;
        input.driver_id_utf8 = &config.driver_id;
        input.source_channels = config.source_channels;
        input.output_channels = config.output_channels;
        input.source_channel_indices = &config.sources;
        input.physical_channels = &config.physical;
        input.device_buffer_frames = config.buffer_frames;
        input.device_sample_rate = config.sample_rate;
        self.device_frames_fn = dll.lookup(*const @TypeOf(c.nsp_asio_get_device_frames), "nsp_asio_get_device_frames");
        input.flags = try nativeFlags(&config, self.device_frames_fn != null);
        try self.check(self.open_fn(&input, &self.handle));
        {
            self.wake_mutex.lock();
            defer self.wake_mutex.unlock();
            self.wake_handle = self.handle;
        }
        self.dll = dll;
        self.stream = config.stream;
        if (config.stream) |stream| {
            if (self.signal_wake_fn != null) stream.setWakeCallback(wakeStream, self);
        }
        self.limits = config;
        self.next_frame = 0;
        self.rebuffers = 0;
        self.rebuffer_wait_ns = 0;
        self.last_starved = 0;
        self.device_eof = false;
        self.state = .waiting;
    }
    pub fn start(self: *Backend) !void {
        if (self.handle == null) return error.AsioNotOpen;
        try self.check(self.start_fn(self.handle));
        self.timer = try std.time.Timer.start();
        self.since = 0;
    }
    pub fn stop(self: *Backend) !void {
        if (self.handle != null) try self.check(self.stop_fn(self.handle));
    }
    fn wakeStream(context: ?*anyopaque) void {
        const self: *Backend = @ptrCast(@alignCast(context orelse return));
        self.signalWake();
    }
    pub fn signalWake(self: *Backend) void {
        self.wake_mutex.lock();
        defer self.wake_mutex.unlock();
        const signal = self.signal_wake_fn orelse return;
        const handle = self.wake_handle orelse return;
        _ = signal(handle);
    }
    pub fn close(self: *Backend) !void {
        if (self.stream) |stream| stream.setWakeCallback(null, null);
        {
            self.wake_mutex.lock();
            defer self.wake_mutex.unlock();
            self.wake_handle = null;
        }
        if (self.handle != null) try self.check(self.close_fn(&self.handle));
        if (self.dll) |*dll| dll.close();
        self.dll = null;
        self.service_wait_fn = null;
        self.signal_wake_fn = null;
        self.stream = null;
    }
    pub fn usesCallbackWait(self: *const Backend) bool {
        // Configuration-only and drained workers have no callbacks to wait
        // for. Their pump returns immediately, so retain the worker sleep.
        return self.service_wait_fn != null and self.handle != null and self.stream != null and self.state != .done;
    }
    pub fn pump(self: *Backend) !void {
        const stream = self.stream orelse return;
        self.pumpInner(stream) catch |err| {
            stream.fail(err);
            return err;
        };
    }
    fn pumpInner(self: *Backend, stream: *Stream) !void {
        if (self.state == .done) return;
        const previous = stream.snapshot();
        if (previous.failure) |err| return err;
        // Service/get_stats ALWAYS stay on the lifecycle owner thread.
        // Newer drivers block here until a callback/message/wake event or
        // timeout. Old DLLs without signal_wake keep the 1 ms polling wait,
        // and pre-wait DLLs retain the original non-blocking service call.
        const wait_ms: u32 = if (self.signal_wake_fn != null) 50 else 1;
        if (self.service_wait_fn) |wait| {
            try self.check(wait(self.handle, wait_ms));
        } else {
            try self.check(self.service_fn(self.handle));
        }
        var stats = std.mem.zeroes(c.nsp_asio_stats);
        stats.struct_size = @sizeOf(c.nsp_asio_stats);
        try self.check(self.stats_fn(self.handle, &stats));
        const now = self.timer.?.read();
        if (self.state == .playing and !self.device_eof and stats.starvation_frames > self.last_starved) {
            // Source absence is normal for a resident endpoint. Device callbacks
            // keep writing silence while hold prevents consuming absent source.
            // Count gaps diagnostically; they do not terminate the session.
            self.rebuffers +|= 1;
            try self.check(self.hold_fn(self.handle, 1));
            self.state = .rebuffering;
            self.since = now;
        }
        self.last_starved = stats.starvation_frames;
        // The renderer can deliver several seconds of tail faster than the
        // device consumes it. Keep leases upstream while the native queue is
        // full, but continue servicing callbacks, resets and status. A callback
        // between service (discard) and stats can lower the reported depth
        // before storage is freed, so also bound it by the previous reading.
        var submitted_any = false;
        if (@max(previous.buffered_source_frames, stats.buffered_source_frames) < source_high_water) {
            for (0..submit_budget) |_| {
                const lease = stream.popLease() orelse break;
                defer stream.releaseLease(lease);
                try self.check(self.submit_fn(self.handle, self.next_frame, lease.pcm, lease.frames));
                self.next_frame += lease.frames;
                submitted_any = true;
            }
        }
        var finished_now = false;
        if (stream.ended() and !self.device_eof) {
            try self.check(self.finish_fn(self.handle));
            self.device_eof = true;
            finished_now = true;
        }
        if (submitted_any or finished_now) {
            try self.check(self.stats_fn(self.handle, &stats));
        }
        const timing = stream.timing();
        // Device minimum covers ring/SRC needs. Reserve the next 480-frame
        // source delivery too, so a packet-paced 10 ms producer need not
        // arrive ahead of the first ASIO callback. Wave 2 JIT 128f decoupling
        // will revisit this reserve once source packets shrink below 480f.
        // Waiting and held callbacks cannot free queue space. A driver reset
        // may change the minimum, so reject an unreachable target explicitly.
        if (!self.device_eof and stats.minimum_prime_frames > source_high_water) return error.AsioPrebufferTooLarge;
        const reserve = if (self.limits.low_latency_jit) @as(u32, 0) else Stream.frames;
        const prebuffer = if (self.limits.prebuffer_frames == 0)
            @min(stats.minimum_prime_frames +| reserve, source_high_water)
        else
            @max(stats.minimum_prime_frames, self.limits.prebuffer_frames);
        const ready = stats.buffered_source_frames >= prebuffer or self.device_eof;
        if (self.state == .waiting and ready) {
            if (self.next_frame > 0) try self.check(self.prime_fn(self.handle));
            self.state = if (self.device_eof) .draining else .playing;
            self.since = now;
        } else if (self.state == .rebuffering and ready) {
            // Fill the ring while callbacks are still held. Releasing hold on
            // an empty ring would manufacture another starvation before the
            // next owner service pass.
            try self.check(self.service_fn(self.handle));
            try self.check(self.stats_fn(self.handle, &stats));
            self.last_starved = stats.starvation_frames;
            try self.check(self.hold_fn(self.handle, 0));
            self.rebuffer_wait_ns += self.timer.?.read() - self.since;
            self.state = if (self.device_eof) .draining else .playing;
            self.since = now;
        } else if (self.device_eof and self.state == .playing) {
            self.state = .draining;
            self.since = now;
        }
        if (self.device_eof and self.state == .draining and stats.drained != 0) self.state = .done;
        const wait_ns = self.rebuffer_wait_ns + if (self.state == .rebuffering) now - self.since else @as(u64, 0);
        // Query cumulative valid PCM on the lifecycle owner. Callback counts
        // include silence, and the current rate need not be the startup rate.
        var written_frames: u64 = 0;
        var written_seconds: f64 = 0;
        var resampler_lookahead: u32 = 0;
        if (self.device_frames_fn) |read| try self.check(read(self.handle, &written_frames, &written_seconds, &resampler_lookahead));
        stream.update(.{
            .state = self.state,
            .submitted_frames = self.next_frame,
            .callbacks = stats.callbacks,
            .starvation_frames = stats.starvation_frames,
            .rebuffers = self.rebuffers,
            .device_sample_rate = stats.device_sample_rate,
            .device_buffer_frames = stats.device_buffer_frames,
            .device_observed_at = std.time.Instant.now() catch null,
            .written_frames = if (self.device_frames_fn != null) written_frames else null,
            .written_seconds = if (self.device_frames_fn != null) written_seconds else null,
            .resampler_lookahead = if (self.device_frames_fn != null and stats.device_sample_rate > 0) resampler_lookahead else null,
            .buffered_source_frames = stats.buffered_source_frames,
            .source_frame = stats.source_frame,
            .calibration_max_frames = timing.calibration_max_frames,
            .lookahead_frames = timing.lookahead_frames,
            .prebuffer_frames = prebuffer,
            .rebuffer_wait_ns = wait_ns,
        });
        // Only explicit session termination drains and has a bounded deadline.
        // Initial wait and later gaps never mean EOF or device stop.
        if (self.state == .draining and now - self.since >= @as(u64, self.limits.drain_timeout_ms) * std.time.ns_per_ms) return error.OutputTimeout;
    }
};
pub const Worker = @import("output_control.zig").Worker(Backend);

test "ASIO binaural rates require the additive v1 interface and preserve speaker flags" {
    const expectEqual = std.testing.expectEqual;
    try expectEqual(@as(usize, 64), @sizeOf(c.nsp_asio_config));
    try expectEqual(@as(usize, 96), @sizeOf(c.nsp_asio_stats));
    try expectEqual(@as(usize, 48), @offsetOf(c.nsp_asio_config, "device_sample_rate"));
    try expectEqual(@as(usize, 56), @offsetOf(c.nsp_asio_config, "flags"));
    try expectEqual(@as(usize, 88), @offsetOf(c.nsp_asio_stats, "device_sample_rate"));
    var cfg = Backend.Config{ .sample_rate = 88200 };
    try expectEqual(@as(u32, 3), try Backend.nativeFlags(&cfg, false));
    cfg.binaural = true;
    try std.testing.expectError(error.BinauralRequiresStereo, Backend.nativeFlags(&cfg, true));
    cfg.output_channels = 2;
    cfg.source_channels = 2;
    for ([_]f64{ 0, 32000, 48000.5, 384000, std.math.inf(f64), std.math.nan(f64) }) |rate| {
        cfg.sample_rate = rate;
        try std.testing.expectError(error.InvalidBinauralSampleRate, Backend.nativeFlags(&cfg, true));
    }
    for ([_]f64{ 44100, 48000, 88200, 96000, 176400, 192000 }) |rate| {
        cfg.sample_rate = rate;
        try std.testing.expectError(error.AsioBinauralAbiRequired, Backend.nativeFlags(&cfg, false));
        try expectEqual(@as(u32, 7), try Backend.nativeFlags(&cfg, true));
    }
}
