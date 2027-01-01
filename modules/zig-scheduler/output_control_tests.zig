// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const std = @import("std");
const ctl = @import("output_control.zig");
const asio = @import("asio_control.zig");
const playback = @import("output_playback.zig");
const expect = std.testing.expect;
const expectEqual = std.testing.expectEqual;
const Context = struct {
    entered: std.Thread.ResetEvent = .{},
    release: std.Thread.ResetEvent = .{},
    owner: ?std.Thread.Id = null,
    opens: usize = 0,
    closes: usize = 0,
    fail_stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    fail_close: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    block_stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    wake_calls: std.atomic.Value(usize) = std.atomic.Value(usize).init(0),
    fail_start: bool = false,
    fn check(self: *Context) !void {
        const id = std.Thread.getCurrentId();
        if (self.owner) |owner| {
            if (owner != id) return error.WrongThread;
        } else self.owner = id;
    }
};
const Fake = struct {
    pub const Config = struct { block: bool = false, value: u32 = 123 };
    context: *Context,
    pub fn open(self: *Fake, config: Config) !void {
        try self.context.check();
        if (config.value != 123) return error.BorrowedConfig;
        if (config.block) {
            self.context.entered.set();
            self.context.release.wait();
        }
        self.context.opens += 1;
    }
    pub fn start(self: *Fake) !void {
        try self.context.check();
        if (self.context.fail_start) return error.DriverStart;
    }
    pub fn stop(self: *Fake) !void {
        try self.context.check();
        if (self.context.block_stop.load(.acquire)) {
            self.context.entered.set();
            self.context.release.wait();
        }
        if (self.context.fail_stop.load(.acquire)) return error.DriverStop;
    }
    pub fn close(self: *Fake) !void {
        try self.context.check();
        if (self.context.fail_close.load(.acquire)) return error.DriverClose;
        self.context.closes += 1;
    }
    pub fn signalWake(self: *Fake) void {
        _ = self.context.wake_calls.fetchAdd(1, .acq_rel);
    }
    pub fn errorDetail(_: *Fake, failure: anyerror) []const u8 {
        return switch (failure) {
            error.DriverStop => "ASIO stop failed (-999).",
            error.DriverClose => "ASIO close failed (-998).",
            else => @errorName(failure),
        };
    }
};
const Worker = ctl.Worker(Fake);
fn result(worker: *Worker) !ctl.Result {
    var timer = try std.time.Timer.start();
    while (timer.read() < 3 * std.time.ns_per_s) {
        if (worker.poll()) |r| return r;
        std.time.sleep(std.time.ns_per_ms);
    }
    return error.ResultTimeout;
}
fn finish(worker: *Worker) !void {
    worker.requestExit();
    var timer = try std.time.Timer.start();
    while (timer.read() < 3 * std.time.ns_per_s) {
        if (worker.tryDestroy()) return;
        std.time.sleep(std.time.ns_per_ms);
    }
    return error.ExitTimeout;
}
test "blocking open keeps coordinator responsive; config copied and lifecycle same thread" {
    var context = Context{};
    const worker = try Worker.create(std.testing.allocator, .{ .context = &context });
    var config = Fake.Config{ .block = true };
    const id = try worker.submit(1, .open, config, null);
    config.value = 999;
    try context.entered.timedWait(std.time.ns_per_s);
    try expect(worker.snapshot().phase == .executing);
    const start_id = try worker.submit(1, .start, null, null);
    try expect(!worker.tryDestroy());
    context.release.set();
    const opened = try result(worker);
    try expect(opened.id == id and opened.outcome == .ok);
    try expect((try result(worker)).id == start_id);
    _ = try worker.submit(1, .close, null, null);
    try std.testing.expectEqual(@as(?anyerror, error.StopBeforeClose), (try result(worker)).failure);
    _ = try worker.submit(1, .stop, null, null);
    try expect((try result(worker)).outcome == .ok);
    _ = try worker.submit(1, .close, null, null);
    try expect((try result(worker)).outcome == .ok);
    try finish(worker);
    try expect(context.opens == 1 and context.closes == 1 and context.owner.? != std.Thread.getCurrentId());
}
test "generation change cleans stale open and rejects queued old commands" {
    var context = Context{};
    const worker = try Worker.create(std.testing.allocator, .{ .context = &context });
    _ = try worker.submit(1, .open, .{ .block = true }, null);
    try context.entered.timedWait(std.time.ns_per_s);
    _ = try worker.submit(1, .start, null, null);
    try worker.setGeneration(2);
    try std.testing.expectError(error.StaleGeneration, worker.submit(1, .open, .{}, null));
    _ = try worker.submit(2, .open, .{}, null);
    context.release.set();
    try expect((try result(worker)).outcome == .stale);
    try expect((try result(worker)).outcome == .stale);
    try expect((try result(worker)).outcome == .ok);
    try finish(worker);
    try expect(context.opens == 2 and context.closes == 2);
}
test "bounded reservations include unread results; expired commands never execute" {
    var context = Context{};
    const worker = try Worker.create(std.testing.allocator, .{ .context = &context });
    _ = try worker.submit(1, .open, .{ .block = true }, null);
    try context.entered.timedWait(std.time.ns_per_s);
    for (0..7) |_| _ = try worker.submit(1, .start, null, 0);
    try std.testing.expectError(error.QueueFull, worker.submit(1, .start, null, null));
    context.release.set();
    try expect((try result(worker)).outcome == .ok);
    for (0..7) |_| try expect((try result(worker)).outcome == .expired);
    try finish(worker);
}
test "exit cancels queued work; failed cleanup retains worker until explicit retry" {
    var context = Context{};
    context.fail_close.store(true, .release);
    const worker = try Worker.create(std.testing.allocator, .{ .context = &context });
    _ = try worker.submit(1, .open, .{ .block = true }, null);
    try context.entered.timedWait(std.time.ns_per_s);
    _ = try worker.submit(1, .start, null, null);
    worker.requestExit();
    try std.testing.expectError(error.Closing, worker.submit(1, .open, .{}, null));
    context.release.set();
    try expect((try result(worker)).outcome == .cancelled);
    try expect((try result(worker)).outcome == .cancelled);
    var timer = try std.time.Timer.start();
    while (worker.snapshot().phase != .cleanup_failed and timer.read() < std.time.ns_per_s) std.time.sleep(std.time.ns_per_ms);
    try std.testing.expectEqual(@as(?anyerror, error.DriverClose), worker.snapshot().failure);
    try expect(!worker.tryDestroy() and context.closes == 0);
    context.fail_close.store(false, .release);
    try finish(worker);
    try expect(context.closes == 1);
}
test "session retire bounds failed close within timeout and retains worker" {
    const TestSession = playback.SessionFor(Worker);
    var context = Context{};
    context.fail_stop.store(true, .release);
    context.fail_close.store(true, .release);
    const stream = try playback.Stream.create(std.testing.allocator);
    const worker = try Worker.create(std.testing.allocator, .{ .context = &context });
    const session = try std.testing.allocator.create(TestSession);
    session.* = .{ .allocator = std.testing.allocator, .stream = stream, .worker = worker, .wait_ms = 50, .retire_timeout_ms = 60 };
    _ = try worker.submit(1, .open, .{}, null);
    try expect((try result(worker)).outcome == .ok);
    var timer = try std.time.Timer.start();
    session.retire();
    const elapsed_ms = timer.read() / std.time.ns_per_ms;
    try expect(elapsed_ms >= 50 and elapsed_ms < 500);
    try expect(session.retired and session.retire_timed_out);
    try expect(session.worker != null and context.closes == 0);
    try std.testing.expectEqual(@as(?anyerror, error.DriverStop), session.stream.snapshot().failure);
    try std.testing.expectEqualStrings("ASIO stop failed (-999).", std.mem.sliceTo(&session.detail, 0));
    // Repeated retire must remain idempotent and keep protecting the live worker reference.
    session.retire();
    try expect(session.worker != null);
    // Once close recovers, explicit retry frees the worker cleanly with zero leaks.
    context.fail_close.store(false, .release);
    try finish(worker);
    try expect(context.closes == 1);
    session.worker = null;
    session.destroy();
}
test "faulted stop closes backend, records error detail, and reaches exited" {
    var context = Context{};
    const worker = try Worker.create(std.testing.allocator, .{ .context = &context });
    _ = try worker.submit(1, .open, .{}, null);
    try expect((try result(worker)).outcome == .ok);
    _ = try worker.submit(1, .start, null, null);
    try expect((try result(worker)).outcome == .ok);
    context.fail_stop.store(true, .release);
    worker.requestExit();
    var timer = try std.time.Timer.start();
    while (worker.snapshot().phase != .exited and timer.read() < 3 * std.time.ns_per_s) std.time.sleep(std.time.ns_per_ms);
    const snap = worker.snapshot();
    try std.testing.expectEqual(ctl.Phase.exited, snap.phase);
    try std.testing.expectEqual(@as(?anyerror, error.DriverStop), snap.failure);
    try std.testing.expectEqualStrings("ASIO stop failed (-999).", std.mem.sliceTo(&snap.detail, 0));
    try expect(context.closes == 1);
    try expect(worker.tryDestroy());
}
test "session retire captures faulted stop detail and closes backend" {
    const TestSession = playback.SessionFor(Worker);
    var context = Context{};
    const stream = try playback.Stream.create(std.testing.allocator);
    const worker = try Worker.create(std.testing.allocator, .{ .context = &context });
    const session = try std.testing.allocator.create(TestSession);
    session.* = .{ .allocator = std.testing.allocator, .stream = stream, .worker = worker, .wait_ms = 50, .retire_timeout_ms = 500 };
    _ = try worker.submit(1, .open, .{}, null);
    try expect((try result(worker)).outcome == .ok);
    _ = try worker.submit(1, .start, null, null);
    try expect((try result(worker)).outcome == .ok);
    context.fail_stop.store(true, .release);
    session.retire();
    try expect(session.retired and !session.retire_timed_out);
    try expect(session.worker == null and context.closes == 1);
    try std.testing.expectEqual(@as(?anyerror, error.DriverStop), session.stream.snapshot().failure);
    try std.testing.expectEqualStrings("ASIO stop failed (-999).", std.mem.sliceTo(&session.detail, 0));
    session.destroy();
}
test "stalled worker retirement exits within configured timeout" {
    const TestSession = playback.SessionFor(Worker);
    var context = Context{};
    const stream = try playback.Stream.create(std.testing.allocator);
    const worker = try Worker.create(std.testing.allocator, .{ .context = &context });
    const session = try std.testing.allocator.create(TestSession);
    session.* = .{ .allocator = std.testing.allocator, .stream = stream, .worker = worker, .wait_ms = 50, .retire_timeout_ms = 60 };
    _ = try worker.submit(1, .open, .{}, null);
    try expect((try result(worker)).outcome == .ok);
    _ = try worker.submit(1, .start, null, null);
    try expect((try result(worker)).outcome == .ok);
    context.block_stop.store(true, .release);
    var timer = try std.time.Timer.start();
    session.retire();
    const elapsed_ms = timer.read() / std.time.ns_per_ms;
    try expect(elapsed_ms >= 50 and elapsed_ms < 1000);
    try expect(session.retired and session.retire_timed_out);
    try expect(session.worker != null);
    try std.testing.expectEqual(@as(?anyerror, error.OutputRetireTimeout), session.stream.snapshot().failure);
    try expect(std.mem.sliceTo(&session.detail, 0).len > 0);
    // Unblock fake driver after timeout assertion so test allocator verifies zero leaks.
    context.release.set();
    var cleanup_timer = try std.time.Timer.start();
    while (!worker.tryDestroy()) {
        if (cleanup_timer.read() > 3 * std.time.ns_per_s) return error.ExitTimeout;
        std.time.sleep(std.time.ns_per_ms);
    }
    session.worker = null;
    session.destroy();
}
test "in-flight deadline returns expired and cleans acquired resources" {
    var context = Context{};
    const worker = try Worker.create(std.testing.allocator, .{ .context = &context });
    _ = try worker.submit(1, .open, .{ .block = true }, 100);
    try context.entered.timedWait(std.time.ns_per_s);
    std.time.sleep(120 * std.time.ns_per_ms);
    try expect(!worker.tryDestroy());
    context.release.set();
    try expect((try result(worker)).outcome == .expired);
    try finish(worker);
    try expect(context.opens == 1 and context.closes == 1);
}
test "ASIO production adapter compiles with worker-owned config" {
    std.testing.refAllDeclsRecursive(asio);
    var config = try asio.Backend.Config.init("C:/isolated/NSP.AsioOutput.dll", "asio:test");
    try expect(config.source_channels == 12 and config.sources[11] == 11);
    try config.setOutputOrder("dvs-speakers");
    try expect(config.sources[7] == 3 and config.sources[8] == 10);
    try config.setOutputOrder("olr");
    try expect(config.sources[7] == 7 and config.sources[8] == 8);
}
test "actual ASIO ABI lifecycle stays on owner worker (fake DLL only)" {
    const path = std.process.getEnvVarOwned(std.testing.allocator, "NSP_ASIO_CONTROL_TEST_DLL") catch return error.SkipZigTest;
    defer std.testing.allocator.free(path);
    const worker = try asio.Worker.create(std.testing.allocator, .{});
    var worker_destroyed = false;
    errdefer if (!worker_destroyed) {
        worker.requestExit();
        var cleanup_timer = std.time.Timer.start() catch null;
        while (!worker.tryDestroy()) {
            if (cleanup_timer) |*t| {
                if (t.read() > 3 * std.time.ns_per_s) break;
            }
            std.time.sleep(std.time.ns_per_ms);
        }
    };
    var config = try asio.Backend.Config.init(path, "asio:test");
    // Keep API flags compatible with the fixture; no PCM is submitted in N05.
    config.clock_sync = false;
    const ops = [_]ctl.Operation{ .open, .start, .stop, .close };
    for (ops) |op| {
        const id = try worker.submit(1, op, if (op == .open) config else null, null);
        var timer = try std.time.Timer.start();
        const r = while (true) {
            if (worker.poll()) |r| break r;
            if (timer.read() > 3 * std.time.ns_per_s) return error.AsioCommandTimeout;
            std.time.sleep(std.time.ns_per_ms);
        };
        try expect(r.id == id and r.outcome == .ok);
    }
    config.source_channels = 0;
    _ = try worker.submit(1, .open, config, null);
    var error_timer = try std.time.Timer.start();
    const failed = while (true) {
        if (worker.poll()) |r| break r;
        if (error_timer.read() > 3 * std.time.ns_per_s) return error.AsioCommandTimeout;
        std.time.sleep(std.time.ns_per_ms);
    };
    try expect(failed.outcome == .failed);
    try std.testing.expectEqual(@as(?anyerror, error.InvalidAsioInput), failed.failure);
    try expect(std.mem.sliceTo(&failed.detail, 0).len > 0);
    worker.requestExit();
    var timer = try std.time.Timer.start();
    while (!worker.tryDestroy()) {
        if (timer.read() > 3 * std.time.ns_per_s) return error.AsioExitTimeout;
        std.time.sleep(std.time.ns_per_ms);
    }
    worker_destroyed = true;
    // Verify Session.retire completes within 500 ms and allows a clean subsequent open.
    var session_config = try asio.Backend.Config.init(path, "asio:test");
    session_config.clock_sync = false;
    const first = try playback.Session.create(std.testing.allocator, session_config);
    var first_destroyed = false;
    errdefer if (!first_destroyed) {
        first.retire();
        first.destroy();
    };
    var retire_timer = try std.time.Timer.start();
    first.retire();
    const retire_ns = retire_timer.read();
    try expect(first.worker == null);
    try expect(retire_ns < 500 * std.time.ns_per_ms);
    first.destroy();
    first_destroyed = true;
    const second = try playback.Session.create(std.testing.allocator, session_config);
    var second_destroyed = false;
    errdefer if (!second_destroyed) {
        second.retire();
        second.destroy();
    };
    second.retire();
    try expect(second.worker == null);
    second.destroy();
    second_destroyed = true;
}

const AsioHandle = @TypeOf(@as(asio.Backend, .{}).handle);
const AsioStatsPtr = @typeInfo(@typeInfo(@TypeOf(@as(asio.Backend, .{}).stats_fn)).Pointer.child).Fn.params[1].type.?;

const FakeAsio = struct {
    starvation_frames: u64 = 0,
    buffered_source_frames: u64 = 0,
    minimum_prime_frames: u32 = 256,
    callbacks: u64 = 0,
    held: bool = false,
    hold_calls: usize = 0,
    stats_calls: usize = 0,
    starve_on_hold: u64 = 0,
    starve_on_held_service: u64 = 0,
    starve_on_second_stats: u64 = 0,
    buffered_after_second_stats: ?u64 = null,
    rate: f64 = 48000,
    buffer: u32 = 256,
    written_frames: u64 = 0,
    written_seconds: f64 = 0,
    lookahead: u32 = 0,
    service_failure: i32 = 0,
    service_calls: usize = 0,
    wait_calls: usize = 0,
    wake_calls: usize = 0,
    last_wait_ms: u32 = 0,
    drained: bool = false,
    finish_calls: u32 = 0,
    submitted: u64 = 0,

    fn fromHandle(handle: AsioHandle) *FakeAsio {
        return @ptrCast(@alignCast(handle.?));
    }

    fn service(handle: AsioHandle) callconv(.C) i32 {
        const self = fromHandle(handle);
        self.service_calls += 1;
        if (self.service_failure != 0) return self.service_failure;
        if (self.held and self.starve_on_held_service > 0) {
            self.starvation_frames += self.starve_on_held_service;
            self.starve_on_held_service = 0;
        }
        return 0;
    }

    fn serviceWait(handle: AsioHandle, timeout_ms: u32) callconv(.C) i32 {
        const self = fromHandle(handle);
        self.wait_calls += 1;
        self.last_wait_ms = timeout_ms;
        return self.service_failure;
    }

    fn signalWake(handle: AsioHandle) callconv(.C) i32 {
        const self = fromHandle(handle);
        self.wake_calls += 1;
        return 0;
    }

    fn stats(handle: AsioHandle, out: AsioStatsPtr) callconv(.C) i32 {
        const self = fromHandle(handle);
        self.stats_calls += 1;
        if (self.stats_calls == 2 and self.starve_on_second_stats > 0) {
            self.starvation_frames += self.starve_on_second_stats;
            self.starve_on_second_stats = 0;
            if (self.buffered_after_second_stats) |buffered| {
                self.buffered_source_frames = buffered;
            }
        }
        out.*.callbacks = self.callbacks;
        out.*.starvation_frames = self.starvation_frames;
        out.*.buffered_source_frames = self.buffered_source_frames;
        out.*.minimum_prime_frames = self.minimum_prime_frames;
        out.*.device_sample_rate = self.rate;
        out.*.device_buffer_frames = self.buffer;
        out.*.drained = @intFromBool(self.drained);
        return 0;
    }

    fn hold(handle: AsioHandle, enabled: u32) callconv(.C) i32 {
        const self = fromHandle(handle);
        self.hold_calls += 1;
        self.held = enabled != 0;
        if (self.held and self.starve_on_hold > 0) {
            self.starvation_frames += self.starve_on_hold;
            self.starve_on_hold = 0;
        }
        return 0;
    }

    fn submit(handle: AsioHandle, first: u64, _: [*c]const f32, frames: u32) callconv(.C) i32 {
        const self = fromHandle(handle);
        if (first != self.submitted or self.finish_calls != 0) return -22;
        if (self.buffered_source_frames + frames > 192_000) return -5;
        self.buffered_source_frames += frames;
        self.submitted += frames;
        return 0;
    }

    fn deviceFrames(handle: AsioHandle, frames: [*c]u64, seconds: [*c]f64, lookahead: [*c]u32) callconv(.C) i32 {
        const self = fromHandle(handle);
        frames.* = self.written_frames;
        seconds.* = self.written_seconds;
        lookahead.* = self.lookahead;
        return 0;
    }

    fn prime(_: AsioHandle) callconv(.C) i32 {
        return 0;
    }

    fn finishInput(handle: AsioHandle) callconv(.C) i32 {
        fromHandle(handle).finish_calls += 1;
        return 0;
    }

    fn lastError(_: [*c]u8, _: u32) callconv(.C) u32 {
        return 0;
    }

    fn initBackend(self: *FakeAsio, stream: *asio.Stream) !asio.Backend {
        return .{
            .handle = @ptrCast(self),
            .wake_handle = @ptrCast(self),
            .error_fn = lastError,
            .submit_fn = submit,
            .prime_fn = prime,
            .service_fn = service,
            .finish_fn = finishInput,
            .stats_fn = stats,
            .hold_fn = hold,
            .stream = stream,
            .timer = try std.time.Timer.start(),
            .state = .playing,
        };
    }
};

test "ASIO event wait is bounded, uses one wait per live pump and stops at EOF" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    var fake = FakeAsio{ .buffered_source_frames = 1000 };
    var backend = try fake.initBackend(stream);
    // Older ABI v1 drivers have no wait export.
    try expect(!backend.usesCallbackWait());
    try backend.pump();
    try expect(fake.service_calls == 1 and fake.wait_calls == 0);
    // Idle tick with zero leases and no finish_fn only calls stats_fn once.
    try expectEqual(@as(usize, 1), fake.stats_calls);
    backend.service_wait_fn = FakeAsio.serviceWait;
    backend.stream = null;
    try expect(!backend.usesCallbackWait());
    try backend.pump();
    backend.stream = stream;
    try expect(backend.usesCallbackWait());
    // Older wait-capable DLLs without nsp_asio_signal_wake keep the 1 ms fallback.
    try backend.pump();
    try expect(fake.service_calls == 1 and fake.wait_calls == 1 and fake.last_wait_ms == 1);
    // DLLs exporting nsp_asio_signal_wake use the 50 ms event wait.
    backend.signal_wake_fn = FakeAsio.signalWake;
    try backend.pump();
    try expect(fake.service_calls == 1 and fake.wait_calls == 2 and fake.last_wait_ms == 50);
    // Refill on a held device is nonblocking, even on a wait-capable DLL.
    fake.starvation_frames = 256;
    try backend.pump();
    try expect(fake.wait_calls == 3 and fake.service_calls == 2);
    try expect(!fake.held and fake.hold_calls == 2 and backend.state == .playing);
    stream.finish();
    fake.drained = true;
    try backend.pump();
    try expect(!backend.usesCallbackWait() and backend.state == .done);
    try backend.pump();
    try expect(fake.wait_calls == 4 and fake.service_calls == 2);
}

test "Stream pushLease/finish and Worker submit/setGeneration/requestExit trigger wake callbacks without deadlock" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    try stream.configure(.{ .channels = 2 });
    const WakeRecorder = struct {
        stream: *asio.Stream,
        calls: usize = 0,
        fn onWake(ctx: ?*anyopaque) void {
            const rec: *@This() = @ptrCast(@alignCast(ctx.?));
            // Re-acquiring Stream.mutex via snapshot() proves Stream.mutex was
            // released before invoking the wake callback (no self-deadlock).
            _ = rec.stream.snapshot();
            rec.calls += 1;
        }
    };
    var recorder = WakeRecorder{ .stream = stream };
    stream.setWakeCallback(WakeRecorder.onWake, &recorder);
    var leases = StereoLeases{};
    try leases.push(stream, 0, 480, false);
    try expectEqual(@as(usize, 1), recorder.calls);
    stream.finish();
    try expectEqual(@as(usize, 2), recorder.calls);
    stream.setWakeCallback(null, null);

    var context = Context{};
    const worker = try Worker.create(std.testing.allocator, .{ .context = &context });
    _ = try worker.submit(1, .open, .{}, null);
    try expect((try result(worker)).outcome == .ok);
    const after_submit = context.wake_calls.load(.acquire);
    try expect(after_submit >= 1);
    try worker.setGeneration(2);
    const after_gen = context.wake_calls.load(.acquire);
    try expect(after_gen > after_submit);
    try finish(worker);
    try expect(context.wake_calls.load(.acquire) > after_gen);
}

test "ASIO auto prebuffer reserves native minimum plus one source block" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    try stream.configure(.{ .channels = 2 });
    var leases = StereoLeases{};
    var fake = FakeAsio{ .minimum_prime_frames = 256 };
    var backend = try fake.initBackend(stream);
    backend.state = .waiting;
    try leases.push(stream, 0, 480, false);
    try leases.push(stream, 480, 480, false);
    try backend.pump();
    const snapshot = stream.snapshot();
    try expectEqual(@as(u32, 256 + 480), snapshot.prebuffer_frames);
    try expect(backend.state == .playing);
}

test "ASIO low-latency JIT opts out of the extra source-block reserve" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    try stream.configure(.{ .channels = 2 });
    var leases = StereoLeases{};
    var fake = FakeAsio{ .minimum_prime_frames = 256 };
    var backend = try fake.initBackend(stream);
    backend.limits.low_latency_jit = true;
    backend.state = .waiting;
    try leases.push(stream, 0, 120, false);
    try backend.pump();
    const snapshot = stream.snapshot();
    try expectEqual(@as(u32, 256), snapshot.prebuffer_frames);
}

test "ASIO event service failure releases queued leases and never falls back to a second call" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    try stream.configure(.{ .channels = 2 });
    var fake = FakeAsio{ .service_failure = -95 };
    var backend = try fake.initBackend(stream);
    backend.service_wait_fn = FakeAsio.serviceWait;
    var leases = StereoLeases{};
    try leases.push(stream, 0, 480, false);
    try std.testing.expectError(error.AsioSampleRateUnsupported, backend.pump());
    try expect(stream.snapshot().state == .faulted and leases.released == 1);
    try expect(fake.wait_calls == 1 and fake.service_calls == 0 and fake.stats_calls == 0);
}

test "same-pass rebuffer recovery refreshes last_starved before unhold" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    var fake = FakeAsio{
        .starvation_frames = 128,
        .buffered_source_frames = 1000,
        .starve_on_hold = 64,
        .starve_on_held_service = 32,
    };
    var backend = try fake.initBackend(stream);

    // Pass 1: enters .rebuffering, in-flight callbacks increment starvation_frames
    // after hold_fn(1) and during held service_fn, then recovers in the same pass.
    try backend.pump();
    try std.testing.expectEqual(@import("output_stream.zig").State.playing, backend.state);
    try std.testing.expectEqual(@as(u32, 1), backend.rebuffers);
    try std.testing.expectEqual(@as(u64, 224), backend.last_starved);
    try std.testing.expect(!fake.held);
    try std.testing.expectEqual(@as(usize, 2), fake.hold_calls);

    // Pass 2: no new starvation; must stay .playing without a second rebuffer.
    try backend.pump();
    try std.testing.expectEqual(@import("output_stream.zig").State.playing, backend.state);
    try std.testing.expectEqual(@as(u32, 1), backend.rebuffers);
    try std.testing.expectEqual(@as(usize, 2), fake.hold_calls);
    try std.testing.expectEqual(@import("output_stream.zig").State.playing, stream.snapshot().state);
    try std.testing.expectEqual(@as(u32, 1), stream.snapshot().rebuffers);

    // Pass 3: genuine post-recovery starvation must still trigger a new rebuffer.
    fake.starvation_frames += 64;
    fake.buffered_source_frames = 0;
    try backend.pump();
    try std.testing.expectEqual(@import("output_stream.zig").State.rebuffering, backend.state);
    try std.testing.expectEqual(@as(u32, 2), backend.rebuffers);
    try std.testing.expect(fake.held);
}

test "playing starvation between first and second stats_fn triggers rebuffer on next pass" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    var fake = FakeAsio{
        .starvation_frames = 0,
        .buffered_source_frames = 1000,
        .starve_on_second_stats = 128,
        .buffered_after_second_stats = 0,
    };
    var backend = try fake.initBackend(stream);

    // Pass 1: starvation occurs between the first and second stats_fn calls while .playing.
    // last_starved must remain 0 so the next pass detects it.
    try backend.pump();
    try std.testing.expectEqual(@import("output_stream.zig").State.playing, backend.state);
    try std.testing.expectEqual(@as(u32, 0), backend.rebuffers);
    try std.testing.expectEqual(@as(u64, 0), backend.last_starved);
    try std.testing.expect(!fake.held);

    // Pass 2: detects the underrun and enters .rebuffering.
    try backend.pump();
    try std.testing.expectEqual(@import("output_stream.zig").State.rebuffering, backend.state);
    try std.testing.expectEqual(@as(u32, 1), backend.rebuffers);
    try std.testing.expect(fake.held);
    try std.testing.expectEqual(@import("output_stream.zig").State.rebuffering, stream.snapshot().state);
    try std.testing.expectEqual(@as(u32, 1), stream.snapshot().rebuffers);
}

const StereoLeases = struct {
    const pcm = [_]f32{0.25} ** (asio.Stream.frames * 2);
    released: usize = 0,

    fn release(token: ?*anyopaque) callconv(.C) void {
        const self: *@This() = @ptrCast(@alignCast(token.?));
        self.released += 1;
    }

    fn push(self: *@This(), stream: *asio.Stream, first: u64, frames: u32, tail: bool) !void {
        try stream.pushLease(first, .{ .pcm = &pcm, .frames = frames, .token = self, .release_fn = release }, tail);
    }
};

test "ASIO owner paces a full DSP tail and services a rate change while the native queue is full" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    var config = @import("output_processing.zig").Config{
        .channels = 2,
        .lookahead_frames = 4800,
        .eq_enabled = true,
        .eq_global_count = 1,
        .conv_enabled = true,
        .conv_tail_frames = 65535,
    };
    config.delay_frames[0] = 48000;
    config.eq_global_bands[0] = .{ .enabled = 1, .frequency_hz = 10, .gain_db = 6, .q = 30 };
    try stream.configure(config);
    const tail = stream.timing().tail_frames;
    try expect(tail == 214335);
    const live = 4800;
    var leases = StereoLeases{};
    var fake = FakeAsio{ .rate = 44100 };
    var backend = try fake.initBackend(stream);
    backend.state = .waiting;
    var first: u32 = 0;
    var paused = false;
    for (0..2000) |_| {
        // Model the Rust pool. The producer can refill each returned lease
        // immediately, but can never have more than 32 outstanding.
        while (first < live + tail and stream.count < asio.Stream.slots) {
            const frames = @min(live + tail - first, asio.Stream.frames);
            try leases.push(stream, first, frames, first >= live);
            first += frames;
            if (first == live + tail) stream.finish();
        }
        const released = leases.released;
        try backend.pump();
        try expect(fake.buffered_source_frames + 4096 + 1024 <= 192_000);
        if (backend.state == .done) break;
        if (!paused and stream.count != 0 and leases.released == released) {
            paused = true;
            fake.rate = 96000;
            fake.minimum_prime_frames = 512;
            try backend.pump();
            try expect(stream.snapshot().device_sample_rate == 96000);
            try expect(leases.released == released and fake.finish_calls == 0);
            // A callback after native discard can lower the stats before
            // the consumed queue storage is reclaimed by the next service.
            fake.buffered_source_frames -= 4096;
            try backend.pump();
            try expect(leases.released == released);
        }
        // Keep the callback frozen until backpressure takes effect. Once it
        // resumes, drain slower than the producer to exercise repeated holds.
        if (paused) fake.buffered_source_frames -|= 240;
        fake.drained = fake.finish_calls == 1 and fake.buffered_source_frames == 0;
    }
    const done = stream.snapshot();
    try expect(paused and done.state == .done and fake.finish_calls == 1);
    try expect(done.received_frames == live and done.dsp_tail_frames == tail and done.submitted_frames == live + tail);
    try expect(done.pool_blocks_received == leases.released and done.pool_blocks_released == leases.released);
}

test "ASIO live source crosses queue capacity and resumes after a gap with a larger device minimum" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    try stream.configure(.{ .channels = 2 });
    var leases = StereoLeases{};
    var fake = FakeAsio{};
    var backend = try fake.initBackend(stream);
    backend.state = .waiting;
    backend.limits.prebuffer_frames = 48000;
    for (0..1200) |i| {
        if (i == 500) {
            fake.buffered_source_frames = 0;
            fake.starvation_frames += 128;
            try backend.pump();
            try expect(backend.state == .rebuffering and fake.held);
            fake.rate = 44100;
            fake.minimum_prime_frames = 52800;
        }
        try leases.push(stream, i * 480, 480, false);
        try backend.pump();
        if (i < 99) {
            try expect(backend.state == .waiting);
        } else if (i >= 500 and i < 609) {
            try expect(backend.state == .rebuffering and fake.held);
        } else {
            try expect(backend.state == .playing and !fake.held);
            fake.buffered_source_frames -= 480;
        }
    }
    try expect(leases.released == 1200 and fake.submitted == 1200 * 480);
    try expect(fake.finish_calls == 0 and fake.hold_calls == 2);
}

test "ASIO unreachable prime minimum fails without holding leases at startup or recovery" {
    for ([_]bool{ false, true }) |recovery| {
        const stream = try asio.Stream.create(std.testing.allocator);
        defer stream.destroy();
        try stream.configure(.{ .channels = 2 });
        var fake = FakeAsio{ .minimum_prime_frames = 192001 };
        var backend = try fake.initBackend(stream);
        if (recovery) fake.starvation_frames = 1 else backend.state = .waiting;
        var leases = StereoLeases{};
        for (0..8) |i| try leases.push(stream, i * 480, 480, false);
        try std.testing.expectError(error.AsioPrebufferTooLarge, backend.pump());
        try expect(stream.snapshot().state == .faulted and leases.released == 8);
    }
}

test "ASIO owner reports the active clock and cumulative device duration across a reset" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    try stream.configure(.{ .channels = 2 });
    var fake = FakeAsio{ .rate = 44100, .buffer = 128, .lookahead = 156 };
    var backend = try fake.initBackend(stream);
    backend.state = .waiting;
    try backend.pump();
    const legacy = stream.snapshot();
    try expect(legacy.written_frames == null and legacy.written_seconds == null and legacy.resampler_lookahead == null);
    backend.device_frames_fn = FakeAsio.deviceFrames;
    try backend.pump();
    const waiting = stream.snapshot();
    try expect(waiting.state == .waiting and waiting.device_sample_rate == 44100);
    try expect(waiting.written_frames == 0 and waiting.written_seconds == 0 and waiting.resampler_lookahead == 156);
    try expect(waiting.deviceClock(44100, waiting.device_observed_at).mismatch == false);
    // The host can continue polling a stream while its owner blocks in a
    // vendor call. A fresh file must not keep the old device reading alive.
    var later = waiting.device_observed_at.?;
    later.timestamp += 2 * std.os.windows.QueryPerformanceFrequency();
    const expired = waiting.deviceClock(44100, later);
    try expect(expired.rate == null and expired.buffer_ms == null and expired.mismatch == null);
    try expect(waiting.deviceClock(44100, null).rate == null);

    var token = StereoLeases{};
    const publish = @import("output_stream.zig").publishPool;
    try expect(publish(stream, 0, &StereoLeases.pcm, 480, 2, 0, &token, StereoLeases.release) == 0);
    try expect(publish(stream, 480, &StereoLeases.pcm, 432, 2, 0, &token, StereoLeases.release) == 0);
    try expect(publish(stream, 912, &StereoLeases.pcm, 48, 2, 1, &token, StereoLeases.release) == 0);
    try backend.pump();
    try expect(stream.snapshot().state == .playing and token.released == 3);
    fake.written_frames = 441;
    fake.written_seconds = 0.010;
    fake.buffered_source_frames = 480;
    fake.rate = 0;
    fake.buffer = 0;
    try backend.pump();
    const pending = stream.snapshot();
    try expect(pending.deviceClock(44100, pending.device_observed_at).rate == null and pending.resampler_lookahead == null);
    stream.finish();
    fake.rate = 96000;
    fake.buffer = 256;
    fake.lookahead = 143;
    try backend.pump();
    const draining = stream.snapshot();
    try expect(draining.state == .draining and fake.finish_calls == 1 and draining.resampler_lookahead == 143);
    const clock = draining.deviceClock(44100, draining.device_observed_at);
    try expect(clock.rate == 96000 and clock.mismatch == true and clock.buffer_frames == 256);
    try std.testing.expectApproxEqAbs(@as(f64, 8.0 / 3.0), clock.buffer_ms.?, 1e-10);
    fake.written_frames += 960;
    fake.written_seconds += 0.010;
    fake.buffered_source_frames = 0;
    fake.drained = true;
    try backend.pump();
    try backend.pump();
    const done = stream.snapshot();
    try expect(done.state == .done and done.failure == null and fake.finish_calls == 1);
    try expect(done.received_frames == 912 and done.dsp_tail_frames == 48 and done.submitted_frames == 960);
    try expect(done.pool_blocks_received == 3 and done.pool_blocks_released == 3);
    try expect(done.written_frames == 1401 and done.written_seconds == 0.020);
    try expect(done.deviceClock(44100, null).rate == 96000);
}

test "unsupported ASIO reset faults the stream without publishing the previous clock" {
    const stream = try asio.Stream.create(std.testing.allocator);
    defer stream.destroy();
    var fake = FakeAsio{ .rate = 96000 };
    var backend = try fake.initBackend(stream);
    try backend.pump();
    fake.service_failure = -95;
    try std.testing.expectError(error.AsioSampleRateUnsupported, backend.pump());
    const failure = stream.snapshot();
    try expect(failure.state == .faulted);
    try std.testing.expectEqual(@as(?anyerror, error.AsioSampleRateUnsupported), failure.failure);
    const clock = failure.deviceClock(96000, failure.device_observed_at);
    try expect(clock.rate == null and clock.mismatch == null and clock.buffer_frames == null);
}
