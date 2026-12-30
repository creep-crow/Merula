//! File-backed headphone changes can take seconds. The bridge keeps polling
//! test-signal leases, tracker requests and telemetry during that work.
//! Only the bridge may publish or acknowledge a prepared transaction.
const std = @import("std");
const u = @import("common.zig");
const hp = @import("binaural.zig");
const desktop = @import("desktop_playback.zig");

pub const Request = struct {
    revision: u64,
    parsed: std.json.Parsed(u.Value),

    pub fn deinit(self: Request) void {
        self.parsed.deinit();
    }
};

/// Bound memory to one active preparation and the newest queued edit.
/// The producer is the bridge. The worker only writes its own batch and
/// outcome, published by the release store to done after its last access.
pub fn Queue(comptime Pipeline: type) type {
    return struct {
        const Self = @This();
        const Batch = desktop.PreparedOutput(Pipeline);
        pub const Outcome = anyerror!*Batch;
        pub const Event = union(enum) { idle, dispatch: Request, complete: *Job };

        const Job = struct {
            allocator: std.mem.Allocator,
            request: Request,
            batch: Batch = .{},
            current: hp.Settings,
            previous_hptf_snapshot: ?*anyopaque = null,
            previous_calibration: hp.HeadphoneCalibration = .{},
            pipelines: []const ?*Pipeline = &.{},
            labels: []const []const u8 = &.{},
            channels: u32,
            convolution: bool,
            thread: std.Thread = undefined,
            failure: ?anyerror = null,
            done: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),

            fn run(self: *Job) void {
                self.batch.prepareWithPrevious(self.pipelines, self.request.parsed.value, self.labels, self.channels, self.convolution, self.current, self.previous_hptf_snapshot, self.previous_calibration) catch |err| {
                    self.failure = err;
                };
                self.done.store(true, .release);
            }

            pub fn result(self: *Job) Outcome {
                if (self.failure) |err| return err;
                return &self.batch;
            }

            pub fn destroy(self: *Job) void {
                self.batch.deinit();
                self.request.deinit();
                self.allocator.destroy(self);
            }
        };

        allocator: std.mem.Allocator = u.a,
        active: ?*Job = null,
        pending: ?Request = null,

        // Always takes ownership, including duplicate file polls. An older
        // request cannot replace a job already under way or waiting to start.
        pub fn offer(self: *Self, request: Request) void {
            if ((self.active != null and request.revision <= self.active.?.request.revision) or
                (self.pending != null and request.revision <= self.pending.?.revision))
            {
                request.deinit();
                return;
            }
            if (self.pending) |old| old.deinit();
            self.pending = request;
        }

        // Transfers the request only on successful launch. The pipeline
        // handles live until shutdown joins this worker. Copy all other
        // pointers that might otherwise refer to the bridge's mutable state.
        pub fn start(
            self: *Self,
            request: Request,
            current: hp.Settings,
            pipelines: []const ?*Pipeline,
            labels: []const []const u8,
            channels: u32,
            convolution: bool,
        ) !void {
            return self.startWithPrevious(request, current, null, .{}, pipelines, labels, channels, convolution);
        }

        pub fn startWithPrevious(
            self: *Self,
            request: Request,
            current: hp.Settings,
            previous_hptf_snapshot: ?*anyopaque,
            previous_calibration: hp.HeadphoneCalibration,
            pipelines: []const ?*Pipeline,
            labels: []const []const u8,
            channels: u32,
            convolution: bool,
        ) !void {
            if (self.active != null) return error.DspReloadBusy;
            const job = try self.allocator.create(Job);
            errdefer self.allocator.destroy(job);
            job.* = .{
                .allocator = self.allocator,
                .request = request,
                .current = current,
                .previous_hptf_snapshot = previous_hptf_snapshot,
                .previous_calibration = previous_calibration,
                .channels = channels,
                .convolution = convolution,
                .batch = .{ .arena = std.heap.ArenaAllocator.init(self.allocator) },
            };
            errdefer job.batch.deinit();
            const storage = job.batch.arena.allocator();
            job.pipelines = try storage.dupe(?*Pipeline, pipelines);
            const owned_labels = try storage.alloc([]const u8, labels.len);
            for (owned_labels, labels) |*dest, label| dest.* = try storage.dupe(u8, label);
            job.labels = owned_labels;
            if (current.sofaFile) |path| job.current.sofaFile = try storage.dupe(u8, path);
            if (current.brirFile) |path| job.current.brirFile = try storage.dupe(u8, path);
            job.current.headTracking.oscPath = try storage.dupe(u8, current.headTracking.oscPath);
            if (current.headTracking.midiDevice) |device| job.current.headTracking.midiDevice = try storage.dupe(u8, device);
            if (previous_calibration.firFile) |path| job.previous_calibration.firFile = try storage.dupe(u8, path);
            if (previous_calibration.digest) |digest| job.previous_calibration.digest = try storage.dupe(u8, digest);
            if (previous_calibration.reference) |reference| job.previous_calibration.reference = try storage.dupe(u8, reference);
            job.thread = try std.Thread.spawn(.{}, Job.run, .{job});
            self.active = job;
        }

        // Poll after taking the newest control-file revision, so an obsolete
        // preparation cannot briefly replace the active room or its gain.
        pub fn poll(self: *Self) Event {
            if (self.active) |job| {
                if (!job.done.load(.acquire)) return .idle;
                job.thread.join();
                self.active = null;
                if (self.pending == null) return .{ .complete = job };
                job.destroy();
            }
            if (self.pending) |next| {
                self.pending = null;
                return .{ .dispatch = next };
            }
            return .idle;
        }

        pub fn deinit(self: *Self) void {
            if (self.active) |job| {
                job.thread.join();
                job.destroy();
            }
            if (self.pending) |request| request.deinit();
            self.* = .{};
        }
    };
}

const Fake = struct {
    entered: std.Thread.ResetEvent = .{},
    resume_prepare: std.Thread.ResetEvent = .{},
    fail: bool = false,
    prepared: usize = 0,
    discarded: usize = 0,
    committed: usize = 0,

    pub const ConvolutionSnapshot = struct {
        pub fn deinit(_: *ConvolutionSnapshot) void {}
    };

    pub const PreparedLiveReload = struct {
        pipeline: *Fake,
        // Deliberately read the NUL-terminated paths only at commit.
        params: hp.Native,
        consumed: bool = false,

        pub fn commit(self: *PreparedLiveReload) !void {
            try std.testing.expect(!self.consumed);
            try std.testing.expectEqualStrings("D:/head.sofa", std.mem.span(self.params.sofa.?));
            try std.testing.expectEqualStrings("D:/new.wav", std.mem.span(self.params.brir.?));
            self.pipeline.committed += 1;
            self.consumed = true;
        }

        pub fn discard(self: *PreparedLiveReload) void {
            std.debug.assert(!self.consumed);
            self.pipeline.discarded += 1;
            self.consumed = true;
        }
    };

    pub fn loadConvolutionSnapshot(_: *Fake, _: desktop.ConvolutionConfig, labels: []const []const u8) !ConvolutionSnapshot {
        try std.testing.expectEqualStrings("L", labels[0]);
        return .{};
    }

    pub fn prepareLiveReload(
        self: *Fake,
        _: @import("output_processing.zig").Config,
        _: ?*const ConvolutionSnapshot,
        params: ?hp.Native,
    ) !PreparedLiveReload {
        self.entered.set();
        try self.resume_prepare.timedWait(5 * std.time.ns_per_s);
        if (self.fail) return error.InvalidBinauralConfig;
        self.prepared += 1;
        return .{ .pipeline = self, .params = params.? };
    }
};

const TestQueue = Queue(Fake);

fn testRequest(revision: u64) !Request {
    const document =
        \\{"binaural":{"mode":"brir","brirFile":"D:/new.wav"},"processing":{
        \\ "channels":2,"sampleRate":48000,"bypass":false,"master":0.5,"limiter":true,
        \\ "ceiling":0.89,"releaseMs":50,"lookaheadFrames":48,"trim":[1,1],"delayFrames":[0,0]}}
    ;
    return .{
        .revision = revision,
        .parsed = try std.json.parseFromSlice(u.Value, std.testing.allocator, document, .{ .allocate = .alloc_always }),
    };
}

fn startTest(queue: *TestQueue, pipes: []const ?*Fake) !void {
    var head = "D:/head.sofa".*;
    var left = "L".*;
    const names = [_][]const u8{ &left, "R" };
    const request = try testRequest(10);
    errdefer request.deinit();
    try queue.start(request, .{ .sofaFile = &head }, pipes, &names, 2, true);
    @memset(&head, '!');
    left[0] = 'X';
}

fn waitReady(queue: *TestQueue) !void {
    var timer = try std.time.Timer.start();
    while (!queue.active.?.done.load(.acquire)) {
        if (timer.read() > 5 * std.time.ns_per_s) return error.Timeout;
        std.time.sleep(std.time.ns_per_ms);
    }
}

test "profile preparation keeps path snapshots and publishes only on the requesting thread" {
    var queue = TestQueue{ .allocator = std.testing.allocator };
    defer queue.deinit();
    var pipe = Fake{};
    defer pipe.resume_prepare.set();
    try startTest(&queue, &.{&pipe});
    try pipe.entered.timedWait(5 * std.time.ns_per_s);
    // A stalled native prepare must never stall the bridge poll.
    for (0..32) |_| try std.testing.expect(queue.poll() == .idle);
    try std.testing.expect(pipe.committed == 0);
    pipe.resume_prepare.set();
    try waitReady(&queue);
    const job = queue.poll().complete;
    defer job.destroy();
    try std.testing.expect(pipe.committed == 0 and pipe.prepared == 1);
    const batch = try job.result();
    const cfg = try batch.commit(null);
    try std.testing.expect(cfg.master == 0.5 and pipe.committed == 1 and pipe.discarded == 0);
}

test "profile preparation discards an overtaken result and keeps just the newest request" {
    var queue = TestQueue{ .allocator = std.testing.allocator };
    defer queue.deinit();
    var pipe = Fake{};
    defer pipe.resume_prepare.set();
    try startTest(&queue, &.{&pipe});
    try pipe.entered.timedWait(5 * std.time.ns_per_s);
    for ([_]u64{ 10, 9, 11, 13, 12, 13 }) |revision| queue.offer(try testRequest(revision));
    try std.testing.expect(queue.poll() == .idle);
    pipe.resume_prepare.set();
    try waitReady(&queue);
    const newest = queue.poll().dispatch;
    defer newest.deinit();
    try std.testing.expectEqual(@as(u64, 13), newest.revision);
    try std.testing.expect(pipe.prepared == 1 and pipe.discarded == 1 and pipe.committed == 0);
    try std.testing.expect(queue.poll() == .idle);
}

test "profile preparation failure discards every previously prepared pipeline" {
    var queue = TestQueue{ .allocator = std.testing.allocator };
    defer queue.deinit();
    var first = Fake{};
    var second = Fake{ .fail = true };
    first.resume_prepare.set();
    second.resume_prepare.set();
    try startTest(&queue, &.{ &first, &second });
    try waitReady(&queue);
    const job = queue.poll().complete;
    try std.testing.expectError(error.InvalidBinauralConfig, job.result());
    job.destroy();
    try std.testing.expect(first.prepared == 1 and first.discarded == 1 and first.committed == 0);
    try std.testing.expect(second.prepared == 0 and second.discarded == 0 and second.committed == 0);
}

test "profile preparation shutdown joins and discards both active and queued work" {
    var pipe = Fake{};
    {
        var queue = TestQueue{ .allocator = std.testing.allocator };
        defer queue.deinit();
        defer pipe.resume_prepare.set();
        try startTest(&queue, &.{&pipe});
        try pipe.entered.timedWait(5 * std.time.ns_per_s);
        queue.offer(try testRequest(11));
    }
    try std.testing.expect(pipe.prepared == 1 and pipe.discarded == 1 and pipe.committed == 0);
}

test "profile preparation is selected for explicit changes and removals only" {
    const request = try testRequest(10);
    defer request.deinit();
    const current = hp.Settings{ .sofaFile = "D:/head.sofa", .brirFile = "D:/new.wav" };
    try std.testing.expect(!desktop.liveBinauralNeedsPreparation(request.parsed.value, current));
    try std.testing.expect(desktop.liveBinauralNeedsPreparation(request.parsed.value, .{}));
    request.parsed.value.object.getPtr("binaural").?.object.getPtr("brirFile").?.* = .null;
    try std.testing.expect(desktop.liveBinauralNeedsPreparation(request.parsed.value, current));
    try std.testing.expect(!desktop.liveBinauralNeedsPreparation(request.parsed.value, .{}));
}
