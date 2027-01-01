// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Reliable Rust pool leases -> device owner. Descriptor-only; no PCM storage.
const std = @import("std");
pub const source_rate: u32 = 48000;
// Common non-LFE reference. Independent of SRC and limiter lookahead.
pub const binaural_delay_frames: u32 = 48;
pub fn sourceSeconds(frames: u64) f64 {
    return @as(f64, @floatFromInt(frames)) / source_rate;
}

/// A snapshot of the negotiated endpoint clock. The current rate can convert
/// the current buffer, but cannot convert cumulative writes across reopens.
pub const DeviceClock = struct {
    rate: ?f64 = null,
    buffer_frames: ?u32 = null,
    buffer_ms: ?f64 = null,
    mismatch: ?bool = null,

    pub fn read(request: ?f64, actual: f64, frames: u32, available: bool) DeviceClock {
        if (!available or !std.math.isFinite(actual) or actual < 8000 or actual > 384000) return .{};
        return .{
            .rate = actual,
            .buffer_frames = if (frames > 0) frames else null,
            .buffer_ms = if (frames > 0) @as(f64, @floatFromInt(frames)) * 1000 / actual else null,
            .mismatch = if (request) |rate| rate != actual else null,
        };
    }
};

pub const State = enum { waiting, playing, rebuffering, draining, done, faulted };
pub const Status = struct {
    state: State = .waiting,
    received_frames: u64 = 0,
    submitted_frames: u64 = 0,
    callbacks: u64 = 0,
    starvation_frames: u64 = 0,
    rebuffers: u32 = 0,
    device_sample_rate: f64 = 0,
    device_buffer_frames: u32 = 0,
    written_frames: ?u64 = null,
    written_seconds: ?f64 = null,
    resampler_lookahead: ?u32 = null,
    device_observed_at: ?std.time.Instant = null,
    buffered_source_frames: u64 = 0,
    source_frame: f64 = 0,
    calibration_max_frames: u32 = 0,
    lookahead_frames: u32 = 0,
    prebuffer_frames: u32 = 0,
    rebuffer_wait_ns: u64 = 0,
    failure: ?anyerror = null,
    dsp_bypassed: bool = true,
    dsp_tail_frames: u64 = 0,
    pool_blocks_received: u64 = 0,
    pool_blocks_released: u64 = 0,

    pub fn deviceClock(self: *const Status, requested: f64, now: ?std.time.Instant) DeviceClock {
        // A stalled ASIO driver can block the owner thread while the host
        // keeps writing reports. Expire its reading even in a fresh file.
        if (self.state != .done) {
            const observed = self.device_observed_at orelse return .{};
            const current = now orelse return .{};
            if (current.order(observed) == .lt or current.since(observed) >= std.time.ns_per_s) return .{};
        }
        return DeviceClock.read(requested, self.device_sample_rate, self.device_buffer_frames, self.state != .faulted);
    }
};
pub const Stream = struct {
    pub const frames = 480;
    pub const channels = 12;
    pub const slots = 32;
    pub const samples = frames * channels;
    pub const Release = *const fn (?*anyopaque) callconv(.C) void;
    pub const WakeCallback = *const fn (?*anyopaque) void;
    pub const Lease = struct {
        pcm: [*]const f32,
        frames: u32,
        token: ?*anyopaque,
        release_fn: Release,
    };
    channel_count: u32 = 12,
    allocator: std.mem.Allocator,
    mutex: std.Thread.Mutex = .{},
    wake_mutex: std.Thread.Mutex = .{},
    wake_callback: ?WakeCallback = null,
    wake_context: ?*anyopaque = null,
    leases: [slots]Lease = undefined,
    head: usize = 0,
    count: usize = 0,
    eof: bool = false,
    status: Status = .{},
    processing_config: ?@import("output_processing.zig").Config = null,
    pool_library: ?std.DynLib = null,
    tail_started: ?std.time.Instant = null,
    tail_timeout_ms: u32 = 5000,
    pub fn create(allocator: std.mem.Allocator) !*Stream {
        const self = try allocator.create(Stream);
        self.* = .{ .allocator = allocator };
        return self;
    }
    pub fn configure(self: *Stream, config: @import("output_processing.zig").Config) !void {
        if (self.processing_config != null) return error.OutputAlreadyConfigured;
        try config.validate();
        self.channel_count = config.channels;
        self.processing_config = config;
        self.status.dsp_bypassed = config.bypass or config.neutral();
    }
    pub fn timing(self: *const Stream) @import("output_processing.zig").Timing {
        return (self.processing_config orelse return .{ .calibration_max_frames = 0, .lookahead_frames = 0, .tail_frames = 0 }).timing();
    }
    /// Pin release callback code until the last outstanding pool lease is returned.
    /// Pipeline teardown may precede device drain; leases never retain Pipeline.
    pub fn holdLibrary(self: *Stream, path: []const u8) !void {
        if (self.pool_library != null) return error.OutputAlreadyBound;
        self.pool_library = try @import("native_library.zig").open(path);
    }
    /// Only after renderer finish and output worker join.
    pub fn destroy(self: *Stream) void {
        self.clearLeases();
        if (self.pool_library) |*lib| lib.close();
        const allocator = self.allocator;
        allocator.destroy(self);
    }
    pub fn setWakeCallback(self: *Stream, callback: ?WakeCallback, context: ?*anyopaque) void {
        self.wake_mutex.lock();
        defer self.wake_mutex.unlock();
        self.wake_callback = callback;
        self.wake_context = context;
    }
    fn notifyWake(self: *Stream) void {
        self.wake_mutex.lock();
        defer self.wake_mutex.unlock();
        if (self.wake_callback) |cb| cb(self.wake_context);
    }
    pub fn pushLease(self: *Stream, first: u64, lease: Lease, tail: bool) !void {
        {
            self.mutex.lock();
            defer self.mutex.unlock();
            if (self.eof or self.status.state == .faulted or self.status.state == .done) return error.OutputClosed;
            if (lease.frames == 0 or lease.frames > frames or first != self.status.received_frames + self.status.dsp_tail_frames or
                (!tail and self.status.dsp_tail_frames != 0) or first > std.math.maxInt(u64) - @as(u64, lease.frames)) return error.OutputDiscontinuity;
            if (self.count == slots) return error.OutputQueueFull;
            self.leases[(self.head + self.count) % slots] = lease;
            self.count += 1;
            if (tail) self.status.dsp_tail_frames += lease.frames else self.status.received_frames += lease.frames;
            self.status.pool_blocks_received += 1;
        }
        self.notifyWake();
    }
    pub fn popLease(self: *Stream) ?Lease {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (self.count == 0) return null;
        const lease = self.leases[self.head];
        self.head = (self.head + 1) % slots;
        self.count -= 1;
        return lease;
    }
    pub fn releaseLease(self: *Stream, lease: Lease) void {
        lease.release_fn(lease.token);
        self.mutex.lock();
        defer self.mutex.unlock();
        self.status.pool_blocks_released += 1;
    }
    fn clearLeases(self: *Stream) void {
        while (self.popLease()) |lease| self.releaseLease(lease);
    }
    /// Diagnostic consumer only. Live ASIO uses popLease, without copying PCM.
    pub fn pop(self: *Stream, dest: []f32) bool {
        if (dest.len < frames * self.channel_count) return false;
        const lease = self.popLease() orelse return false;
        defer self.releaseLease(lease);
        @memcpy(dest[0 .. lease.frames * self.channel_count], lease.pcm[0 .. lease.frames * self.channel_count]);
        return true;
    }
    pub fn finish(self: *Stream) void {
        {
            self.mutex.lock();
            defer self.mutex.unlock();
            self.eof = true;
        }
        self.notifyWake();
    }
    pub fn ended(self: *Stream) bool {
        self.mutex.lock();
        defer self.mutex.unlock();
        return self.eof and self.count == 0;
    }
    pub fn snapshot(self: *Stream) Status {
        self.mutex.lock();
        defer self.mutex.unlock();
        return self.status;
    }
    /// Publish all owner observations under one lock. Producer counters and
    /// terminal failure belong to the queue and must survive this update.
    pub fn update(self: *Stream, owner: Status) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (self.status.state == .faulted) return;
        self.status.state = owner.state;
        self.status.submitted_frames = owner.submitted_frames;
        self.status.callbacks = owner.callbacks;
        self.status.starvation_frames = owner.starvation_frames;
        self.status.rebuffers = owner.rebuffers;
        self.status.device_sample_rate = owner.device_sample_rate;
        self.status.device_buffer_frames = owner.device_buffer_frames;
        self.status.device_observed_at = owner.device_observed_at;
        self.status.written_frames = owner.written_frames;
        self.status.written_seconds = owner.written_seconds;
        self.status.resampler_lookahead = owner.resampler_lookahead;
        self.status.buffered_source_frames = owner.buffered_source_frames;
        self.status.source_frame = owner.source_frame;
        self.status.calibration_max_frames = owner.calibration_max_frames;
        self.status.lookahead_frames = owner.lookahead_frames;
        self.status.prebuffer_frames = owner.prebuffer_frames;
        self.status.rebuffer_wait_ns = owner.rebuffer_wait_ns;
    }
    pub fn fail(self: *Stream, failure: anyerror) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        self.status.state = .faulted;
        if (self.status.failure == null) self.status.failure = failure;
        // Return all queued pool blocks immediately on abort. The owner returns
        // any block currently in submit separately, exactly once.
        while (self.count > 0) {
            const lease = self.leases[self.head];
            self.head = (self.head + 1) % slots;
            self.count -= 1;
            lease.release_fn(lease.token);
            self.status.pool_blocks_released += 1;
        }
    }
};
/// On success ownership transfers to Stream. On failure Rust retains the token.
pub fn publishPool(context: ?*anyopaque, first: u64, pcm: [*]const f32, frames: u32, channels: u32, tail: u32, token: ?*anyopaque, release_fn: Stream.Release) callconv(.C) c_int {
    const stream: *Stream = @ptrCast(@alignCast(context orelse return -22));
    if (channels != stream.channel_count or tail > 1 or token == null) {
        stream.fail(error.OutputFormat);
        return -22;
    }
    if (tail == 1 and stream.tail_started == null) stream.tail_started = std.time.Instant.now() catch {
        stream.fail(error.OutputTailClock);
        return -1;
    };
    while (true) {
        stream.pushLease(first, .{ .pcm = pcm, .frames = frames, .token = token, .release_fn = release_fn }, tail == 1) catch |err| {
            // Only EOF drain may wait: a long calibration/lookahead tail can
            // exceed the descriptor ring. Live queue overflow remains fatal.
            if (err == error.OutputQueueFull and tail == 1) {
                const now = std.time.Instant.now() catch {
                    stream.fail(error.OutputTailClock);
                    return -1;
                };
                const start = stream.tail_started orelse now;
                if (now.since(start) >= @as(u64, stream.tail_timeout_ms) * std.time.ns_per_ms) {
                    stream.fail(error.OutputTailTimeout);
                    return -1;
                }
                std.time.sleep(std.time.ns_per_ms);
                continue;
            }
            stream.fail(err);
            return -22;
        };
        return 0;
    }
}
