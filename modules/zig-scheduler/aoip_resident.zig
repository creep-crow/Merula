// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Adapted from BestGreed/NativeSpatialPipe (commits 3ff0250, 64bf268).
//! FSA-owned audio host. Only control messages cross process boundaries.
//! Renderer pools and Inferno live in this process across Hook sessions.
const std = @import("std");
const builtin = @import("builtin");
const u = @import("common.zig");
const a = u.a;
const c = u.c;
const Request = struct { id: []const u8, argv: [][]const u8 };
const Ready = struct {
    pid: u32,
    created: u64,
    owner: u32,
    ownerCreated: u64,
    configFingerprint: []const u8 = "",
};
const StatusV1 = *const fn (?*anyopaque, *[8]u64) callconv(.C) c_int;
const StatusV2 = *const fn (?*anyopaque, [*]u64, usize, ?*usize) callconv(.C) c_int;
const Levels = *const fn (?*anyopaque, *f32, *u64) callconv(.C) c_int;
const FirstError = *const fn (?*anyopaque, [*]u64, usize) callconv(.C) c_int;
const SlowFlows = *const fn (?*anyopaque, [*]u64, u32) callconv(.C) c_int;
const LevelSnapshot = struct {
    peak: f32,
    clipped: u64,

    fn eql(lhs: LevelSnapshot, rhs: LevelSnapshot) bool {
        return @as(u32, @bitCast(lhs.peak)) == @as(u32, @bitCast(rhs.peak)) and lhs.clipped == rhs.clipped;
    }

    fn read(query: ?Levels, service: ?*anyopaque) ?LevelSnapshot {
        const get = query orelse return null;
        var peak: f32 = 0;
        var clipped: u64 = 0;
        if (get(service, &peak, &clipped) != 0) return null;
        if (!std.math.isFinite(peak)) return null;
        return .{ .peak = peak, .clipped = clipped };
    }
};
const FlowRecovery = struct {
    events: u64,
    skippedFrames: u64,
    skippedFramesByFlow: [32]u64,

    fn eql(lhs: FlowRecovery, rhs: FlowRecovery) bool {
        return lhs.events == rhs.events and
            lhs.skippedFrames == rhs.skippedFrames and
            std.mem.eql(u64, &lhs.skippedFramesByFlow, &rhs.skippedFramesByFlow);
    }

    fn read(query: ?SlowFlows, service: ?*anyopaque) ?FlowRecovery {
        const get = query orelse return null;
        var v: [34]u64 = undefined;
        if (get(service, &v, v.len) != 0) return null;
        return .{ .events = v[0], .skippedFrames = v[1], .skippedFramesByFlow = v[2..34].* };
    }
};
const PoolError = struct {
    operation: []const u8,
    reason: []const u8,
    firstFrame: ?u64,
    expectedNextFrame: u64,
    frames: u64,
    queuedBlocks: u64,
    capacityBlocks: u64,
    flowIndex: ?u64,
    epoch: u64,
    oldestFrame: ?u64,
    minimumFlowCursor: ?u64,
    flags: u64,
    slowestFlowIndex: ?u64,
    maximumFlowCursor: ?u64,
    flowCount: u64,
    faultCode: u64,

    fn eql(lhs: PoolError, rhs: PoolError) bool {
        return std.mem.eql(u8, lhs.operation, rhs.operation) and
            std.mem.eql(u8, lhs.reason, rhs.reason) and
            lhs.firstFrame == rhs.firstFrame and
            lhs.expectedNextFrame == rhs.expectedNextFrame and
            lhs.frames == rhs.frames and
            lhs.queuedBlocks == rhs.queuedBlocks and
            lhs.capacityBlocks == rhs.capacityBlocks and
            lhs.flowIndex == rhs.flowIndex and
            lhs.epoch == rhs.epoch and
            lhs.oldestFrame == rhs.oldestFrame and
            lhs.minimumFlowCursor == rhs.minimumFlowCursor and
            lhs.flags == rhs.flags and
            lhs.slowestFlowIndex == rhs.slowestFlowIndex and
            lhs.maximumFlowCursor == rhs.maximumFlowCursor and
            lhs.flowCount == rhs.flowCount and
            lhs.faultCode == rhs.faultCode;
    }

    fn optional(value: u64) ?u64 {
        return if (value == std.math.maxInt(u64)) null else value;
    }

    fn read(query: ?FirstError, service: ?*anyopaque) ?PoolError {
        const get = query orelse return null;
        var words: [16]u64 = undefined;
        if (get(service, &words, words.len) != 0) return null;
        const reasons = [_][]const u8{
            "unknown",
            "invalidConfig",
            "closed",
            "discontinuity",
            "queueFull",
            "invalidBlock",
            "invalidFlow",
            "tooManyFlows",
            "sourceUnavailable",
            "invalidPacket",
            "nonFinite",
            "stalePacket",
        };
        return .{
            .operation = switch (words[0]) {
                1 => "push",
                2 => "prepare",
                3 => "commit",
                else => "unknown",
            },
            .reason = if (words[1] < reasons.len) reasons[@intCast(words[1])] else "unknown",
            .firstFrame = optional(words[2]),
            .expectedNextFrame = words[3],
            .frames = words[4],
            .queuedBlocks = words[5],
            .capacityBlocks = words[6],
            .flowIndex = optional(words[7]),
            .epoch = words[8],
            .oldestFrame = optional(words[9]),
            .minimumFlowCursor = optional(words[10]),
            .flags = words[11],
            .slowestFlowIndex = optional(words[12]),
            .maximumFlowCursor = optional(words[13]),
            .flowCount = words[14],
            .faultCode = words[15],
        };
    }
};
const StatusSnapshot = struct {
    fault: u64 = 0,
    sentPackets: u64 = 0,
    acceptedBlocks: u64 = 0,
    recycledBlocks: u64 = 0,
    silencePackets: u64 = 0,
    sourceUnderflows: u64 = 0,
    clockDiscontinuities: u64 = 0,
    pcmAttached: bool = false,
    overflows: u64 = 0,
    mmcssRegistered: bool = false,
    mmcssReverted: bool = false,
    clockMatching: []const u8 = "none",

    fn eql(lhs: StatusSnapshot, rhs: StatusSnapshot) bool {
        return lhs.fault == rhs.fault and
            lhs.sentPackets == rhs.sentPackets and
            lhs.acceptedBlocks == rhs.acceptedBlocks and
            lhs.recycledBlocks == rhs.recycledBlocks and
            lhs.silencePackets == rhs.silencePackets and
            lhs.sourceUnderflows == rhs.sourceUnderflows and
            lhs.clockDiscontinuities == rhs.clockDiscontinuities and
            lhs.pcmAttached == rhs.pcmAttached and
            lhs.overflows == rhs.overflows and
            lhs.mmcssRegistered == rhs.mmcssRegistered and
            lhs.mmcssReverted == rhs.mmcssReverted and
            std.mem.eql(u8, lhs.clockMatching, rhs.clockMatching);
    }
};
fn decodeStatus(values: []const u64) ?StatusSnapshot {
    if (values.len < 8) return null;
    return .{
        .fault = values[0],
        .sentPackets = values[1],
        .acceptedBlocks = values[2],
        .recycledBlocks = values[3],
        .silencePackets = values[4],
        .sourceUnderflows = values[5],
        .clockDiscontinuities = values[6],
        .pcmAttached = values[7] != 0,
        .overflows = if (values.len > 8) values[8] else 0,
        .mmcssRegistered = if (values.len > 9) values[9] != 0 else false,
        .mmcssReverted = if (values.len > 10) values[10] != 0 else false,
        .clockMatching = if (values.len > 11 and values[11] == 1) "asrc-pi" else "none",
    };
}
fn readStatus(status_v2: ?StatusV2, status_v1: ?StatusV1, service: ?*anyopaque) ?StatusSnapshot {
    if (status_v2) |f| {
        var v = [_]u64{0} ** 12;
        var written: usize = 0;
        if (f(service, &v, v.len, &written) != 0) return null;
        return decodeStatus(v[0..@min(written, v.len)]);
    }
    if (status_v1) |f| {
        var v = [_]u64{0} ** 8;
        if (f(service, &v) != 0) return null;
        return decodeStatus(&v);
    }
    return null;
}
fn eqlOptional(comptime T: type, lhs: ?T, rhs: ?T) bool {
    if (lhs) |l| {
        const r = rhs orelse return false;
        return l.eql(r);
    }
    return rhs == null;
}
const HealthSample = struct {
    status: StatusSnapshot,
    levels: ?LevelSnapshot = null,
    first_error: ?PoolError = null,
    flow_recovery: ?FlowRecovery = null,

    fn eql(lhs: HealthSample, rhs: HealthSample) bool {
        return lhs.status.eql(rhs.status) and
            eqlOptional(LevelSnapshot, lhs.levels, rhs.levels) and
            eqlOptional(PoolError, lhs.first_error, rhs.first_error) and
            eqlOptional(FlowRecovery, lhs.flow_recovery, rhs.flow_recovery);
    }
};
const HealthThrottle = struct {
    pub const heartbeat_interval_ms: u64 = 5000;

    last_sample: ?HealthSample = null,
    last_write_ms: u64 = 0,

    fn shouldWrite(self: *const HealthThrottle, now_ms: u64, sample: HealthSample) bool {
        const last = self.last_sample orelse return true;
        if (!last.eql(sample)) return true;
        return now_ms < self.last_write_ms or (now_ms - self.last_write_ms) >= heartbeat_interval_ms;
    }

    fn record(self: *HealthThrottle, now_ms: u64, sample: HealthSample) void {
        self.last_sample = sample;
        self.last_write_ms = now_ms;
    }
};
const Health = struct {
    stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    service: ?*anyopaque,
    status_v2: ?StatusV2 = null,
    status_v1: ?StatusV1 = null,
    levels: ?Levels = null,
    first_error: ?FirstError = null,
    slow_flows: ?SlowFlows = null,
    path: []const u8,
    fn run(self: *Health) void {
        var throttle = HealthThrottle{};
        while (!self.stop.load(.acquire)) {
            if (readStatus(self.status_v2, self.status_v1, self.service)) |s| {
                const sample = HealthSample{
                    .status = s,
                    .levels = LevelSnapshot.read(self.levels, self.service),
                    .first_error = PoolError.read(self.first_error, self.service),
                    .flow_recovery = FlowRecovery.read(self.slow_flows, self.service),
                };
                const now = c.GetTickCount64();
                if (throttle.shouldWrite(now, sample)) {
                    // Volatile status file only: writeJsonNoSync omits file.sync() and
                    // MOVEFILE_WRITE_THROUGH, so it must NOT be used for durable control
                    // or handoff files (ready.json, request.json, result.json).
                    if (u.writeJsonNoSync(self.path, .{
                        .pid = c.GetCurrentProcessId(),
                        .fault = sample.status.fault,
                        .sentPackets = sample.status.sentPackets,
                        .acceptedBlocks = sample.status.acceptedBlocks,
                        .recycledBlocks = sample.status.recycledBlocks,
                        .silencePackets = sample.status.silencePackets,
                        .sourceUnderflows = sample.status.sourceUnderflows,
                        .clockDiscontinuities = sample.status.clockDiscontinuities,
                        .pcmAttached = sample.status.pcmAttached,
                        .overflows = sample.status.overflows,
                        .mmcssRegistered = sample.status.mmcssRegistered,
                        .mmcssReverted = sample.status.mmcssReverted,
                        .clockMatching = sample.status.clockMatching,
                        .preS24Peak = if (sample.levels) |m| @as(?f32, m.peak) else null,
                        .clippedSamples = if (sample.levels) |m| @as(?u64, m.clipped) else null,
                        .firstPoolError = sample.first_error,
                        .flowRecovery = sample.flow_recovery,
                    })) |_| {
                        throttle.record(now, sample);
                    } else |_| {}
                }
            }
            c.Sleep(500);
        }
    }
};
fn directory(home: []const u8) ![]u8 {
    return u.join(&.{ home, "aoip-resident" });
}
fn configFingerprint(profile: @import("desktop_playback.zig").Config) ![]u8 {
    const aoip = profile.aoip orelse return error.AoipConfigRequired;
    const net = try @import("aoip_config.zig").native(aoip);
    const canonical = try u.fmt(
        "layout={s}|channels={d}|iface={d}.{d}.{d}.{d}|master={d}.{d}.{d}.{d}|mac={s}|name={s}|prebuffer={d}|txLatencyUs={d}|fpp={d}",
        .{
            profile.outputLayout,
            profile.channelCount(),
            net.interface_ip[0],
            net.interface_ip[1],
            net.interface_ip[2],
            net.interface_ip[3],
            net.master_ip[0],
            net.master_ip[1],
            net.master_ip[2],
            net.master_ip[3],
            net.mac[0..],
            std.mem.sliceTo(&net.name, 0),
            net.prebuffer_frames,
            net.tx_latency_us,
            net.frames_per_packet,
        },
    );
    defer a.free(canonical);
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(canonical, &digest, .{});
    return u.fmt("{s}", .{std.fmt.fmtSliceHexLower(&digest)});
}
fn openProcessForObservation(pid: u32) !?c.HANDLE {
    const h = c.OpenProcess(c.PROCESS_QUERY_LIMITED_INFORMATION | c.SYNCHRONIZE, 0, pid);
    if (h == null) {
        if (c.GetLastError() == c.ERROR_INVALID_PARAMETER) return null;
        return error.ProcessAccessDenied;
    }
    return h;
}
fn processCreationTime(h: c.HANDLE) !u64 {
    var created: c.FILETIME = undefined;
    var exited: c.FILETIME = undefined;
    var kernel: c.FILETIME = undefined;
    var user: c.FILETIME = undefined;
    if (c.GetProcessTimes(h, &created, &exited, &kernel, &user) == 0) return error.ProcessIdentityFailed;
    return (@as(u64, created.dwHighDateTime) << 32) | created.dwLowDateTime;
}
fn waitForProcessExit(pid: u32, created: u64, timeout_ms: u32) !bool {
    const h = (try openProcessForObservation(pid)) orelse return true;
    defer _ = c.CloseHandle(h);
    // Compare creation time and wait on the same handle so PID reuse cannot
    // make the caller wait on a different process.
    if (try processCreationTime(h) != created) return true;
    return switch (c.WaitForSingleObject(h, timeout_ms)) {
        c.WAIT_OBJECT_0 => true,
        c.WAIT_TIMEOUT => false,
        else => error.ProcessWaitFailed,
    };
}
fn remaining(deadline: u64) u32 {
    return @intCast(deadline -| c.GetTickCount64());
}
fn acquireLock(dir: []const u8, name: []const u8, deadline: u64) !c.HANDLE {
    const path = try u.join(&.{ dir, name });
    defer a.free(path);
    const wide = try u.wide(path);
    defer a.free(wide);
    while (true) {
        const lock = c.CreateFileW(wide.ptr, c.GENERIC_READ | c.GENERIC_WRITE, 0, null, c.OPEN_ALWAYS, c.FILE_ATTRIBUTE_NORMAL, null);
        if (lock != c.INVALID_HANDLE_VALUE) return lock;
        if (c.GetLastError() != c.ERROR_SHARING_VIOLATION) return error.AoipResidentLockUnavailable;
        const timeout = remaining(deadline);
        if (timeout == 0) return error.AoipResidentBusy;
        c.Sleep(@min(timeout, 50));
    }
}
fn readReady(path: []const u8) !?std.json.Parsed(Ready) {
    const bytes = u.read(path) catch |err| switch (err) {
        error.FileNotFound => return null,
        else => return err,
    };
    defer a.free(bytes);
    const parsed = try std.json.parseFromSlice(Ready, a, bytes, .{
        .allocate = .alloc_always,
        .ignore_unknown_fields = true,
    });
    const r = parsed.value;
    if (r.pid == 0 or r.created == 0 or r.owner == 0 or r.ownerCreated == 0) {
        parsed.deinit();
        return error.InvalidAoipResidentIdentity;
    }
    return parsed;
}
fn aliveWithFingerprint(home: []const u8, owner: u32, owner_created: u64, expected: ?[]const u8) bool {
    const path = u.join(&.{ home, "aoip-resident", "ready.json" }) catch return false;
    defer a.free(path);
    const parsed = (readReady(path) catch return false) orelse return false;
    defer parsed.deinit();
    const r = parsed.value;
    if (r.owner != owner or r.ownerCreated != owner_created) return false;
    if ((u.processIdentity(owner) catch return false) != owner_created) return false;
    if ((u.processIdentity(r.pid) catch return false) != r.created) return false;
    if (expected) |fp| {
        if (!std.mem.eql(u8, r.configFingerprint, fp)) return false;
    }
    return true;
}
// Bounds owner/resident process-exit detection lag in serve() and session() to
// <= 500 ms (well inside the 3,000 ms graceful stop timeout and 20,000 ms handoff
// deadline in stopResident()/startFor()); stop-file and result-file checks stay
// unthrottled at 50 ms / 100 ms.
const identity_check_interval_ms: u64 = 500;
const ProcessIdentityGate = struct {
    interval_ms: u64 = identity_check_interval_ms,
    last_check_ms: ?u64 = null,

    fn shouldCheck(self: *const ProcessIdentityGate, now_ms: u64) bool {
        const last = self.last_check_ms orelse return true;
        return now_ms < last or (now_ms - last) >= self.interval_ms;
    }

    fn record(self: *ProcessIdentityGate, now_ms: u64) void {
        self.last_check_ms = now_ms;
    }

    fn invalidate(self: *ProcessIdentityGate) void {
        self.last_check_ms = null;
    }
};
const RequestPollResult = union(enum) {
    skip,
    parsed: std.json.Parsed(Request),
};
// FilePollCache detects atomic replacements (new inode/mtime/ctime) on the next
// tick and bounds equal-length in-place overwrites within the same timestamp
// granularity to FilePollCache.default_recheck_interval_ms (1,000 ms).
fn pollRequest(cache: *u.FilePollCache, path: []const u8, now_ms: u64) !RequestPollResult {
    return pollRequestWithRead(cache, path, now_ms, u.read);
}
fn pollRequestWithRead(
    cache: *u.FilePollCache,
    path: []const u8,
    now_ms: u64,
    comptime readFn: anytype,
) !RequestPollResult {
    const stamp = switch (cache.check(path, now_ms)) {
        .missing, .unchanged => return .skip,
        .changed => |s| s,
    };
    const raw = readFn(path) catch |err| switch (err) {
        // Handle statFile -> read TOCTOU if request.json was deleted or renamed concurrently.
        error.FileNotFound => {
            cache.reset();
            return .skip;
        },
        else => return err,
    };
    defer a.free(raw);
    const parsed = try std.json.parseFromSlice(Request, a, raw, .{ .allocate = .alloc_always });
    cache.commit(stamp, now_ms);
    return .{ .parsed = parsed };
}
const ResidentIdentity = struct {
    pid: u32,
    created: u64,
};
// Uses FilePollCache (1,000 ms forced recheck ceiling for equal-length in-place
// overwrites; immediate detection on atomic replace/delete) and ProcessIdentityGate
// (<= 500 ms process-exit detection lag, matching the resident handoff contract).
const ResidentLivenessMonitor = struct {
    ready_cache: u.FilePollCache = .{},
    identity_gate: ProcessIdentityGate = .{},
    resident: ?ResidentIdentity = null,
    ready_parses: if (builtin.is_test) u64 else void = if (builtin.is_test) 0 else {},

    fn reset(self: *ResidentLivenessMonitor) void {
        self.ready_cache.reset();
        self.resident = null;
        self.identity_gate.invalidate();
    }

    fn check(
        self: *ResidentLivenessMonitor,
        ready_path: []const u8,
        owner: u32,
        owner_created: u64,
        expected_fingerprint: ?[]const u8,
        now_ms: u64,
        comptime identityFn: anytype,
    ) bool {
        var ready_changed = false;
        switch (self.ready_cache.check(ready_path, now_ms)) {
            .missing => {
                self.reset();
                return false;
            },
            .unchanged => {},
            .changed => |stamp| {
                if (builtin.is_test) self.ready_parses += 1;
                const parsed = (readReady(ready_path) catch {
                    self.reset();
                    return false;
                }) orelse {
                    self.reset();
                    return false;
                };
                defer parsed.deinit();
                const r = parsed.value;
                if (r.owner != owner or r.ownerCreated != owner_created) {
                    self.reset();
                    return false;
                }
                if (expected_fingerprint) |fp| {
                    if (!std.mem.eql(u8, r.configFingerprint, fp)) {
                        self.reset();
                        return false;
                    }
                }
                self.ready_cache.commit(stamp, now_ms);
                self.resident = .{ .pid = r.pid, .created = r.created };
                ready_changed = true;
            },
        }
        const resident = self.resident orelse return false;
        if (ready_changed or self.identity_gate.shouldCheck(now_ms)) {
            if ((identityFn(owner) catch {
                self.reset();
                return false;
            }) != owner_created) {
                self.reset();
                return false;
            }
            if ((identityFn(resident.pid) catch {
                self.reset();
                return false;
            }) != resident.created) {
                self.reset();
                return false;
            }
            self.identity_gate.record(now_ms);
        }
        return true;
    }
};
fn stopResident(home: []const u8, r: Ready, deadline: u64) !void {
    const dir = try directory(home);
    defer a.free(dir);
    const ready = try u.join(&.{ dir, "ready.json" });
    defer a.free(ready);
    if ((try u.processIdentity(r.pid)) != r.created) {
        u.remove(ready);
        return;
    }
    const stopPath = try u.fmt("{s}/stop-{d}-{d}", .{ dir, r.pid, r.created });
    defer a.free(stopPath);
    defer u.remove(stopPath);
    try u.write(stopPath, "stop");
    if (try waitForProcessExit(r.pid, r.created, @min(remaining(deadline), 3000))) {
        u.remove(ready);
        return;
    }
    if (c.OpenProcess(c.PROCESS_QUERY_LIMITED_INFORMATION | c.PROCESS_TERMINATE | c.SYNCHRONIZE, 0, r.pid)) |h| {
        defer _ = c.CloseHandle(h);
        if ((processCreationTime(h) catch 0) == r.created) {
            _ = c.TerminateProcess(h, 0);
            _ = c.WaitForSingleObject(h, @min(remaining(deadline), 2000));
        }
    }
    if (!(try waitForProcessExit(r.pid, r.created, remaining(deadline)))) return error.AoipResidentHandoffTimeout;
    u.remove(ready);
}
fn reuseOrRetire(home: []const u8, prior: Ready, owner: u32, owner_created: u64, expected_fingerprint: ?[]const u8, deadline: u64) !bool {
    if ((try u.processIdentity(prior.pid)) != prior.created) return false;
    if (prior.owner == owner and prior.ownerCreated == owner_created) {
        if (expected_fingerprint) |fp| {
            if (!std.mem.eql(u8, prior.configFingerprint, fp)) {
                try stopResident(home, prior, deadline);
                return false;
            }
        }
        return true;
    }
    if ((try u.processIdentity(prior.owner)) == prior.ownerCreated) return error.AoipResidentOwnerBusy;
    // The old owner has gone, but its resident may still be releasing sockets.
    // Continue only after the exact resident process has exited.
    if (!(try waitForProcessExit(prior.pid, prior.created, remaining(deadline)))) return error.AoipResidentHandoffTimeout;
    return false;
}
pub fn start(args: []const []const u8, root: []const u8, home: []const u8) !void {
    try startFor(args, root, home, null);
}
fn startFor(args: []const []const u8, root: []const u8, home: []const u8, expected_owner_created: ?u64) !void {
    const path = u.option(args, "--playback-config") orelse return;
    const bytes = try u.read(path);
    defer a.free(bytes);
    const playback = @import("desktop_playback.zig");
    if (!try playback.wantsAoip(a, bytes)) return;
    var profile = try playback.parseConfined(a, bytes, root);
    defer profile.deinit();
    if (!std.mem.eql(u8, profile.value.outputBackend, "aoip")) return;
    const ownerText = u.option(args, "--owner-pid") orelse return error.OwnerRequired;
    const owner = try std.fmt.parseInt(u32, ownerText, 10);
    const owner_created = (try u.processIdentity(owner)) orelse return error.OwnerExited;
    if (expected_owner_created) |created| {
        if (owner_created != created) return error.OwnerExited;
    }
    const fingerprint = try configFingerprint(profile.value);
    defer a.free(fingerprint);
    const dir = try directory(home);
    defer a.free(dir);
    try std.fs.cwd().makePath(dir);
    const deadline = c.GetTickCount64() + 20000;
    // FSA's standby launch and its first renderer session can request the
    // same resident concurrently. Both use the same ready marker and log.
    const startup_lock = try acquireLock(dir, "startup.lock", deadline);
    defer _ = c.CloseHandle(startup_lock);
    const ready = try u.join(&.{ dir, "ready.json" });
    defer a.free(ready);
    if (try readReady(ready)) |prior| {
        defer prior.deinit();
        if (try reuseOrRetire(home, prior.value, owner, owner_created, fingerprint, deadline)) return;
    }
    if ((try u.processIdentity(owner)) != owner_created) return error.OwnerExited;
    if (remaining(deadline) == 0) return error.AoipResidentTimeout;
    const exe = try std.fs.selfExePathAlloc(a);
    defer a.free(exe);
    const log = try u.join(&.{ dir, "resident.log" });
    defer a.free(log);
    const created_text = try u.fmt("{d}", .{owner_created});
    defer a.free(created_text);
    var child = try u.spawnLog(&.{
        exe,
        "aoip-resident",
        "--root",
        root,
        "--home",
        home,
        "--owner-pid",
        ownerText,
        "--owner-created",
        created_text,
        "--playback-config",
        path,
    }, log);
    defer child.close();
    while (c.GetTickCount64() < deadline) {
        if (aliveWithFingerprint(home, owner, owner_created, fingerprint)) return;
        if (try u.done(&child)) |_| return error.AoipResidentStartup;
        c.Sleep(@min(remaining(deadline), 50));
    }
    return error.AoipResidentTimeout;
}
pub fn serve(args: []const []const u8, root: []const u8, home: []const u8) !void {
    const owner = try std.fmt.parseInt(u32, u.option(args, "--owner-pid") orelse return error.OwnerRequired, 10);
    const ownerCreated = (try u.processIdentity(owner)) orelse return error.OwnerExited;
    if (u.option(args, "--owner-created")) |created| {
        if ((try std.fmt.parseInt(u64, created, 10)) != ownerCreated) return error.OwnerExited;
    }
    const mutexName = try u.fmt("Local\\Merula.AoipResident.{d}.{d}", .{ owner, ownerCreated });
    defer a.free(mutexName);
    const mutexNameW = try u.wide(mutexName);
    defer a.free(mutexNameW);
    const mutex = c.CreateMutexW(null, 0, mutexNameW.ptr) orelse return error.ResidentMutex;
    defer _ = c.CloseHandle(mutex);
    if (c.GetLastError() == c.ERROR_ALREADY_EXISTS) return;
    const dir = try directory(home);
    defer a.free(dir);
    try std.fs.cwd().makePath(dir);
    // Also exclude a child that has not yet published ready or was invoked
    // directly. Keep this handle until after the network service is destroyed.
    const resident_lock = try acquireLock(dir, "resident.lock", c.GetTickCount64());
    defer _ = c.CloseHandle(resident_lock);
    const bytes = try u.read(u.option(args, "--playback-config") orelse return error.PlaybackConfigRequired);
    defer a.free(bytes);
    var profile = try @import("desktop_playback.zig").parseConfined(a, bytes, root);
    defer profile.deinit();
    const fingerprint = try configFingerprint(profile.value);
    defer a.free(fingerprint);
    const network = try @import("aoip_config.zig").native(profile.value.aoip orelse return error.AoipConfigRequired);
    var lib = try u.library(profile.value.bridgeDll);
    defer lib.close();
    const Create = *const fn (*const @import("aoip_config.zig").Native, u32) callconv(.C) ?*anyopaque;
    const Destroy = *const fn (?*anyopaque) callconv(.C) void;
    const create = try u.symbol(Create, &lib, "nsp_aoip_standby_create");
    const destroy = try u.symbol(Destroy, &lib, "nsp_aoip_standby_destroy");
    const service = create(&network, @intCast(profile.value.channelCount())) orelse return error.AoipStandbyCreate;
    defer destroy(service);
    const ready = try u.join(&.{ dir, "ready.json" });
    defer a.free(ready);
    const healthPath = try u.join(&.{ dir, "health.json" });
    defer a.free(healthPath);
    const status_v2 = lib.lookup(StatusV2, "nsp_aoip_standby_status_v2");
    const status_v1: ?StatusV1 = if (status_v2 == null) try u.symbol(StatusV1, &lib, "nsp_aoip_standby_status") else null;
    var health = Health{
        .service = service,
        .status_v2 = status_v2,
        .status_v1 = status_v1,
        .levels = lib.lookup(Levels, "nsp_aoip_standby_levels_v1"),
        .first_error = lib.lookup(FirstError, "nsp_aoip_standby_first_error_v1"),
        .slow_flows = lib.lookup(SlowFlows, "nsp_aoip_standby_slow_flows_v1"),
        .path = healthPath,
    };
    const healthThread = try std.Thread.spawn(.{}, Health.run, .{&health});
    defer {
        health.stop.store(true, .release);
        healthThread.join();
    }
    const selfPid = c.GetCurrentProcessId();
    const selfCreated = (try u.processIdentity(selfPid)).?;
    const stopPath = try u.fmt("{s}/stop-{d}-{d}", .{ dir, selfPid, selfCreated });
    defer a.free(stopPath);
    const request = try u.join(&.{ dir, "request.json" });
    defer a.free(request);
    if (u.exists(request)) {
        const previous = try u.fmt("{s}/request-before-{d}-{d}.json", .{ dir, selfPid, selfCreated });
        defer a.free(previous);
        try std.fs.cwd().rename(request, previous);
    }
    try u.writeJson(ready, Ready{
        .pid = selfPid,
        .created = selfCreated,
        .owner = owner,
        .ownerCreated = ownerCreated,
        .configFingerprint = fingerprint,
    });
    var last: []const u8 = "";
    defer if (last.len != 0) a.free(last);
    var request_cache = u.FilePollCache{};
    var owner_gate = ProcessIdentityGate{};
    while (true) {
        const now = c.GetTickCount64();
        if (owner_gate.shouldCheck(now)) {
            if ((try u.processIdentity(owner)) != ownerCreated) break;
            owner_gate.record(now);
        }
        if (u.exists(stopPath)) {
            u.remove(stopPath);
            u.remove(ready);
            break;
        }
        var parsed = switch (try pollRequest(&request_cache, request, now)) {
            .skip => {
                c.Sleep(50);
                continue;
            },
            .parsed => |p| p,
        };
        defer parsed.deinit();
        const r = parsed.value;
        if (std.mem.eql(u8, last, r.id)) {
            c.Sleep(50);
            continue;
        }
        if (r.id.len != 32) return error.InvalidResidentRequest;
        for (r.id) |b| if (!std.ascii.isHex(b)) return error.InvalidResidentRequest;
        if ((try std.fmt.parseInt(u32, u.option(r.argv, "--owner-pid") orelse return error.OwnerRequired, 10)) != owner) return error.OwnerConflict;
        const out = try std.fs.path.resolve(a, &.{u.option(r.argv, "--out") orelse return error.OutputRequired});
        defer a.free(out);
        const allowed = try u.join(&.{ home, "sessions" });
        defer a.free(allowed);
        if (!std.mem.startsWith(u8, out, allowed) or out.len <= allowed.len or out[allowed.len] != '\\') return error.InvalidResidentRequest;
        if (last.len != 0) a.free(last);
        last = try a.dupe(u8, r.id);
        const result = try u.fmt("{s}/{s}.result.json", .{ dir, r.id });
        defer a.free(result);
        var code: u32 = 0;
        var failure: ?[]const u8 = null;
        @import("host.zig").run(r.argv, root) catch |err| {
            code = 20;
            failure = @errorName(err);
        };
        try u.writeJson(result, .{ .id = r.id, .code = code, .errorName = failure });
    }
}
pub fn session(args: []const []const u8, root: []const u8, home: []const u8) !u8 {
    const owner = try std.fmt.parseInt(u32, u.option(args, "--owner-pid") orelse return error.OwnerRequired, 10);
    const owner_created = (try u.processIdentity(owner)) orelse return error.OwnerExited;
    try startFor(args, root, home, owner_created);
    const path = u.option(args, "--playback-config") orelse return error.PlaybackConfigRequired;
    const bytes = try u.read(path);
    defer a.free(bytes);
    var profile = try @import("desktop_playback.zig").parse(a, bytes);
    defer profile.deinit();
    const fingerprint = try configFingerprint(profile.value);
    defer a.free(fingerprint);
    if (!aliveWithFingerprint(home, owner, owner_created, fingerprint)) return error.AoipResidentExited;
    const dir = try directory(home);
    defer a.free(dir);
    const request = try u.join(&.{ dir, "request.json" });
    defer a.free(request);
    if (u.exists(request)) {
        var prior = try u.load(request);
        defer prior.deinit();
        const id = try u.string(u.field(prior.value, "id"));
        const result = try u.fmt("{s}/{s}.result.json", .{ dir, id });
        defer a.free(result);
        if (!u.exists(result)) return error.AoipResidentBusy;
    }
    var nonce: [16]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    const id = try u.fmt("{s}", .{std.fmt.fmtSliceHexLower(&nonce)});
    defer a.free(id);
    const result = try u.fmt("{s}/{s}.result.json", .{ dir, id });
    defer a.free(result);
    const ready = try u.join(&.{ dir, "ready.json" });
    defer a.free(ready);
    try u.writeJson(request, .{ .id = id, .argv = args });
    var liveness = ResidentLivenessMonitor{};
    while (liveness.check(ready, owner, owner_created, fingerprint, c.GetTickCount64(), u.processIdentity)) {
        if (u.exists(result)) {
            var parsed = try u.load(result);
            defer parsed.deinit();
            return @intCast(try u.number(u.field(parsed.value, "code")));
        }
        c.Sleep(100);
    }
    return error.AoipResidentExited;
}

test "standby status prefers v2 full 12-field layout" {
    const Mock = struct {
        fn v2(_: ?*anyopaque, out: [*]u64, capacity: usize, written: ?*usize) callconv(.C) c_int {
            const values = [_]u64{ 0, 100, 90, 88, 1, 2, 3, 1, 7, 1, 0, 1 };
            const count = @min(values.len, capacity);
            @memcpy(out[0..count], values[0..count]);
            if (written) |w| w.* = count;
            return 0;
        }
        fn v1(_: ?*anyopaque, _: *[8]u64) callconv(.C) c_int {
            return -1;
        }
    };
    const s = readStatus(&Mock.v2, &Mock.v1, null) orelse return error.TestUnexpectedResult;
    try std.testing.expectEqual(@as(u64, 0), s.fault);
    try std.testing.expectEqual(@as(u64, 100), s.sentPackets);
    try std.testing.expectEqual(@as(u64, 90), s.acceptedBlocks);
    try std.testing.expectEqual(@as(u64, 88), s.recycledBlocks);
    try std.testing.expectEqual(@as(u64, 1), s.silencePackets);
    try std.testing.expectEqual(@as(u64, 2), s.sourceUnderflows);
    try std.testing.expectEqual(@as(u64, 3), s.clockDiscontinuities);
    try std.testing.expect(s.pcmAttached);
    try std.testing.expectEqual(@as(u64, 7), s.overflows);
    try std.testing.expect(s.mmcssRegistered);
    try std.testing.expect(!s.mmcssReverted);
    try std.testing.expectEqualStrings("asrc-pi", s.clockMatching);
}

test "standby status falls back to legacy 8-field v1 DLL with explicit defaults" {
    const Mock = struct {
        fn v1(_: ?*anyopaque, out: *[8]u64) callconv(.C) c_int {
            out.* = .{ 2, 11, 22, 20, 3, 4, 5, 1 };
            return 0;
        }
    };
    const s = readStatus(null, &Mock.v1, null) orelse return error.TestUnexpectedResult;
    try std.testing.expectEqual(@as(u64, 2), s.fault);
    try std.testing.expectEqual(@as(u64, 11), s.sentPackets);
    try std.testing.expectEqual(@as(u64, 22), s.acceptedBlocks);
    try std.testing.expectEqual(@as(u64, 20), s.recycledBlocks);
    try std.testing.expectEqual(@as(u64, 3), s.silencePackets);
    try std.testing.expectEqual(@as(u64, 4), s.sourceUnderflows);
    try std.testing.expectEqual(@as(u64, 5), s.clockDiscontinuities);
    try std.testing.expect(s.pcmAttached);
    try std.testing.expectEqual(@as(u64, 0), s.overflows);
    try std.testing.expect(!s.mmcssRegistered);
    try std.testing.expect(!s.mmcssReverted);
    try std.testing.expectEqualStrings("none", s.clockMatching);
}

test "standby status v2 defaults unwritten extended fields and rejects truncated output" {
    const Mock = struct {
        fn partial(_: ?*anyopaque, out: [*]u64, capacity: usize, written: ?*usize) callconv(.C) c_int {
            if (capacity >= 12) {
                // Fill tail beyond written with non-zero garbage to prove it is ignored.
                out[9] = 99;
                out[10] = 99;
                out[11] = 1;
            }
            const values = [_]u64{ 0, 1, 2, 3, 4, 5, 6, 0, 9 };
            const count = @min(values.len, capacity);
            @memcpy(out[0..count], values[0..count]);
            if (written) |w| w.* = count;
            return 0;
        }
        fn truncated(_: ?*anyopaque, out: [*]u64, capacity: usize, written: ?*usize) callconv(.C) c_int {
            if (capacity > 0) out[0] = 0;
            if (written) |w| w.* = 7;
            return 0;
        }
        fn failed(_: ?*anyopaque, _: [*]u64, _: usize, _: ?*usize) callconv(.C) c_int {
            return -1;
        }
    };
    const partial = readStatus(&Mock.partial, null, null) orelse return error.TestUnexpectedResult;
    try std.testing.expect(!partial.pcmAttached);
    try std.testing.expectEqual(@as(u64, 9), partial.overflows);
    try std.testing.expect(!partial.mmcssRegistered);
    try std.testing.expect(!partial.mmcssReverted);
    try std.testing.expectEqualStrings("none", partial.clockMatching);

    try std.testing.expect(readStatus(&Mock.truncated, null, null) == null);
    try std.testing.expect(readStatus(&Mock.failed, null, null) == null);
}

test "forensic level, first error, and flow recovery readers decode and degrade cleanly" {
    const Mock = struct {
        fn levelsOk(_: ?*anyopaque, peak: *f32, clipped: *u64) callconv(.C) c_int {
            peak.* = 1.25;
            clipped.* = 9;
            return 0;
        }
        fn levelsNan(_: ?*anyopaque, peak: *f32, clipped: *u64) callconv(.C) c_int {
            peak.* = std.math.nan(f32);
            clipped.* = 1;
            return 0;
        }
        fn firstErrNone(_: ?*anyopaque, _: [*]u64, _: usize) callconv(.C) c_int {
            return 1;
        }
        fn firstErrSome(_: ?*anyopaque, out: [*]u64, words: usize) callconv(.C) c_int {
            const snap = [_]u64{
                1,
                3,
                17,
                128,
                32,
                4,
                8,
                std.math.maxInt(u64),
                2,
                0,
                0,
                1,
                7,
                16,
                2,
                2,
            };
            const count = @min(words, snap.len);
            @memcpy(out[0..count], snap[0..count]);
            return 0;
        }
        fn slowFlowsOk(_: ?*anyopaque, out: [*]u64, words: u32) callconv(.C) c_int {
            if (words < 34) return -1;
            @memset(out[0..34], 0);
            out[0] = 2;
            out[1] = 512;
            out[2 + 1] = 480;
            out[2 + 3] = 32;
            return 0;
        }
    };

    try std.testing.expect(LevelSnapshot.read(null, null) == null);
    try std.testing.expect(LevelSnapshot.read(&Mock.levelsNan, null) == null);
    const lv = LevelSnapshot.read(&Mock.levelsOk, null) orelse return error.TestUnexpectedResult;
    try std.testing.expectEqual(@as(f32, 1.25), lv.peak);
    try std.testing.expectEqual(@as(u64, 9), lv.clipped);

    try std.testing.expect(PoolError.read(null, null) == null);
    try std.testing.expect(PoolError.read(&Mock.firstErrNone, null) == null);
    const pe = PoolError.read(&Mock.firstErrSome, null) orelse return error.TestUnexpectedResult;
    try std.testing.expectEqualStrings("push", pe.operation);
    try std.testing.expectEqualStrings("discontinuity", pe.reason);
    try std.testing.expectEqual(@as(?u64, 17), pe.firstFrame);
    try std.testing.expectEqual(@as(u64, 128), pe.expectedNextFrame);
    try std.testing.expectEqual(@as(?u64, null), pe.flowIndex);
    try std.testing.expectEqual(@as(?u64, 7), pe.slowestFlowIndex);
    try std.testing.expectEqual(@as(?u64, 16), pe.maximumFlowCursor);
    try std.testing.expectEqual(@as(u64, 2), pe.flowCount);
    try std.testing.expectEqual(@as(u64, 2), pe.faultCode);

    try std.testing.expect(FlowRecovery.read(null, null) == null);
    const fr = FlowRecovery.read(&Mock.slowFlowsOk, null) orelse return error.TestUnexpectedResult;
    try std.testing.expectEqual(@as(u64, 2), fr.events);
    try std.testing.expectEqual(@as(u64, 512), fr.skippedFrames);
    try std.testing.expectEqual(@as(u64, 480), fr.skippedFramesByFlow[1]);
    try std.testing.expectEqual(@as(u64, 32), fr.skippedFramesByFlow[3]);
}

test "matching FSA identity and fingerprint reuses a live resident" {
    const pid = c.GetCurrentProcessId();
    const created = (try u.processIdentity(pid)).?;
    const prior = Ready{
        .pid = pid,
        .created = created,
        .owner = pid,
        .ownerCreated = created,
        .configFingerprint = "abc123",
    };
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    try std.testing.expect(try reuseOrRetire(home, prior, pid, created, "abc123", c.GetTickCount64()));
    try std.testing.expect(try reuseOrRetire(home, prior, pid, created, null, c.GetTickCount64()));
    try std.testing.expectError(error.AoipResidentOwnerBusy, reuseOrRetire(home, prior, 0, 0, "abc123", c.GetTickCount64()));
}

test "handoff waits only for the exact resident after its owner has left" {
    const pid = c.GetCurrentProcessId();
    const created = (try u.processIdentity(pid)).?;
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    // A mismatched creation time simulates an old owner PID now in use again.
    var prior = Ready{ .pid = pid, .created = created, .owner = pid, .ownerCreated = created - 1 };
    try std.testing.expectError(error.AoipResidentHandoffTimeout, reuseOrRetire(home, prior, pid, created, "fp", c.GetTickCount64()));
    prior.created -= 1;
    try std.testing.expect(!(try reuseOrRetire(home, prior, pid, created, "fp", c.GetTickCount64())));
    try std.testing.expect(try waitForProcessExit(pid, prior.created, 0));
    try std.testing.expect(!(try waitForProcessExit(pid, created, 0)));
}

test "startup and resident locks exclude overlap and can be reacquired after release" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(dir);
    const startup = try acquireLock(dir, "startup.lock", c.GetTickCount64());
    try std.testing.expectError(error.AoipResidentBusy, acquireLock(dir, "startup.lock", c.GetTickCount64()));
    _ = c.CloseHandle(startup);
    const startup_next = try acquireLock(dir, "startup.lock", c.GetTickCount64());
    _ = c.CloseHandle(startup_next);

    const resident = try acquireLock(dir, "resident.lock", c.GetTickCount64());
    try std.testing.expectError(error.AoipResidentBusy, acquireLock(dir, "resident.lock", c.GetTickCount64()));
    _ = c.CloseHandle(resident);
    const resident_next = try acquireLock(dir, "resident.lock", c.GetTickCount64());
    _ = c.CloseHandle(resident_next);
}

test "readReady rejects zero identity fields and handles missing marker" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(dir);
    const missing = try u.join(&.{ dir, "missing.json" });
    defer a.free(missing);
    try std.testing.expect((try readReady(missing)) == null);

    const bad = try u.join(&.{ dir, "bad.json" });
    defer a.free(bad);
    try u.write(bad, "{\"pid\":0,\"created\":1,\"owner\":2,\"ownerCreated\":3}");
    try std.testing.expectError(error.InvalidAoipResidentIdentity, readReady(bad));
}

test "configFingerprint mismatch retires live same-owner resident cleanly" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(home);
    const dir = try directory(home);
    defer a.free(dir);
    try std.fs.cwd().makePath(dir);
    const ready = try u.join(&.{ dir, "ready.json" });
    defer a.free(ready);
    var child = try u.spawn(&.{ "C:\\Windows\\System32\\PING.EXE", "-n", "2", "127.0.0.1" });
    defer child.close();
    const child_created = (try u.processIdentity(child.pid)) orelse return error.TestUnexpectedResult;
    const self_pid = c.GetCurrentProcessId();
    const self_created = (try u.processIdentity(self_pid)).?;
    const prior = Ready{
        .pid = child.pid,
        .created = child_created,
        .owner = self_pid,
        .ownerCreated = self_created,
        .configFingerprint = "old-fp",
    };
    try u.writeJson(ready, prior);
    try std.testing.expect(!(try reuseOrRetire(home, prior, self_pid, self_created, "new-fp", c.GetTickCount64() + 5000)));
    try std.testing.expect(!u.exists(ready));
    try std.testing.expect(try waitForProcessExit(child.pid, child_created, 0));
}

test "start short-circuits non-AoIP configs even with invalid dormant fields" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const wasapi_cfg = try u.join(&.{ root, "wasapi-with-bad-dormant.json" });
    defer a.free(wasapi_cfg);
    try u.write(wasapi_cfg,
        \\{"outputBackend":"wasapi","wasapi":{"endpointId":"not-a-guid","dllPath":"C:\\evil\\wasapi.dll"},"aoip":{"interfaceIp":"999.0.0.1","masterIp":"bad","mac":"zz"}}
    );
    try start(&.{ "merula-scheduler.exe", "standby-start", "--playback-config", wasapi_cfg }, root, root);

    const default_asio_cfg = try u.join(&.{ root, "default-asio-with-bad-dormant.json" });
    defer a.free(default_asio_cfg);
    try u.write(default_asio_cfg,
        \\{"driver":"invalid-driver","aoip":{"interfaceIp":"not-an-ip","framesPerPacket":1}}
    );
    try start(&.{ "merula-scheduler.exe", "standby-start", "--playback-config", default_asio_cfg }, root, root);

    const dup_selector_cfg = try u.join(&.{ root, "dup-selector.json" });
    defer a.free(dup_selector_cfg);
    try u.write(dup_selector_cfg,
        \\{"outputBackend":"wasapi","outputBackend":"aoip"}
    );
    try std.testing.expectError(
        error.DuplicateField,
        start(&.{ "merula-scheduler.exe", "standby-start", "--playback-config", dup_selector_cfg }, root, root),
    );

    const bad_aoip_cfg = try u.join(&.{ root, "bad-aoip.json" });
    defer a.free(bad_aoip_cfg);
    try u.write(bad_aoip_cfg,
        \\{"outputBackend":"aoip","bridgeDll":"C:\\evil\\nsp_croksor.dll","aoip":{"interfaceIp":"10.0.0.2","masterIp":"10.0.0.1","mac":"02:00:00:00:00:01"}}
    );
    try std.testing.expectError(
        error.UntrustedModulePath,
        start(&.{ "merula-scheduler.exe", "standby-start", "--playback-config", bad_aoip_cfg }, root, root),
    );
}

test "HealthThrottle writes on first sample, on field changes, and on 5000 ms heartbeat" {
    var throttle = HealthThrottle{};
    const base = HealthSample{
        .status = .{
            .sentPackets = 100,
            .pcmAttached = true,
            .clockMatching = "asrc-pi",
        },
        .levels = .{ .peak = 0.25, .clipped = 0 },
        .first_error = null,
        .flow_recovery = .{
            .events = 1,
            .skippedFrames = 48,
            .skippedFramesByFlow = [_]u64{0} ** 32,
        },
    };

    // Over 10 seconds at 500 ms ticks (20 ticks) with steady state, only 2 writes occur (t=0 and t=5000): 0.2 writes/sec.
    var writes: usize = 0;
    var now_ms: u64 = 10_000;
    for (0..20) |_| {
        if (throttle.shouldWrite(now_ms, base)) {
            throttle.record(now_ms, base);
            writes += 1;
        }
        now_ms += 500;
    }
    try std.testing.expectEqual(@as(usize, 2), writes);

    // Heartbeat boundary: 4999 ms after last write does not write; 5000 ms does.
    const last_write = throttle.last_write_ms;
    try std.testing.expect(!throttle.shouldWrite(last_write + HealthThrottle.heartbeat_interval_ms - 1, base));
    try std.testing.expect(throttle.shouldWrite(last_write + HealthThrottle.heartbeat_interval_ms, base));

    // Changing any StatusSnapshot field flushes immediately.
    var status_changed = base;
    status_changed.status.sentPackets += 1;
    try std.testing.expect(throttle.shouldWrite(last_write + 500, status_changed));
    throttle.record(last_write + 500, status_changed);
    try std.testing.expect(!throttle.shouldWrite(last_write + 1000, status_changed));

    // Bit-pattern float comparison detects -0.0 vs +0.0 and distinct peak values.
    var neg_zero = status_changed;
    neg_zero.levels = .{ .peak = -0.0, .clipped = 0 };
    try std.testing.expect(throttle.shouldWrite(last_write + 1000, neg_zero));
    throttle.record(last_write + 1000, neg_zero);
    var pos_zero = neg_zero;
    pos_zero.levels = .{ .peak = 0.0, .clipped = 0 };
    try std.testing.expect(throttle.shouldWrite(last_write + 1500, pos_zero));
    throttle.record(last_write + 1500, pos_zero);

    // PoolError appearance and FlowRecovery per-flow counter changes flush immediately.
    var with_err = pos_zero;
    with_err.first_error = .{
        .operation = "push",
        .reason = "queueFull",
        .firstFrame = 10,
        .expectedNextFrame = 20,
        .frames = 32,
        .queuedBlocks = 4,
        .capacityBlocks = 4,
        .flowIndex = 0,
        .epoch = 1,
        .oldestFrame = 0,
        .minimumFlowCursor = 0,
        .flags = 0,
        .slowestFlowIndex = 0,
        .maximumFlowCursor = 10,
        .flowCount = 1,
        .faultCode = 2,
    };
    try std.testing.expect(throttle.shouldWrite(last_write + 2000, with_err));
    throttle.record(last_write + 2000, with_err);
    try std.testing.expect(!throttle.shouldWrite(last_write + 2500, with_err));

    var flow_changed = with_err;
    flow_changed.flow_recovery.?.skippedFramesByFlow[3] = 16;
    try std.testing.expect(throttle.shouldWrite(last_write + 2500, flow_changed));
}

test "pollRequest caches unchanged request.json, retries parse errors, and ProcessIdentityGate throttles owner checks" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(dir);
    const req_path = try u.join(&.{ dir, "request.json" });
    defer a.free(req_path);

    var request_cache = u.FilePollCache{};
    var owner_gate = ProcessIdentityGate{};

    // Missing file skips without reading.
    try std.testing.expect((try pollRequest(&request_cache, req_path, 1_000)) == .skip);

    // Invalid JSON must not commit FilePollCache so the next tick retries.
    try u.write(req_path, "{broken");
    try std.testing.expectError(error.SyntaxError, pollRequest(&request_cache, req_path, 1_000));
    try std.testing.expect(request_cache.last_stamp == null);
    try std.testing.expectError(error.SyntaxError, pollRequest(&request_cache, req_path, 1_050));

    // Valid request.json parses once, then skips until 1000 ms recheck expires.
    const argv1 = [_][]const u8{ "merula-scheduler.exe", "--owner-pid", "42" };
    try u.writeJsonNoSync(req_path, .{ .id = "0123456789abcdef0123456789abcdef", .argv = argv1[0..] });

    // Simulate 10 seconds at 50 ms ticks (200 ticks).
    var parses: usize = 0;
    var owner_checks: usize = 0;
    var now_ms: u64 = 10_000;
    for (0..200) |_| {
        if (owner_gate.shouldCheck(now_ms)) {
            owner_gate.record(now_ms);
            owner_checks += 1;
        }
        switch (try pollRequest(&request_cache, req_path, now_ms)) {
            .skip => {},
            .parsed => |p| {
                defer p.deinit();
                try std.testing.expectEqualStrings("0123456789abcdef0123456789abcdef", p.value.id);
                parses += 1;
            },
        }
        now_ms += 50;
    }
    // <= 1.0 recheck/sec (10 parses in 10 s) and 2.0 owner checks/sec (20 checks in 10 s).
    try std.testing.expectEqual(@as(usize, 10), parses);
    try std.testing.expectEqual(@as(usize, 20), owner_checks);

    // Replacing request.json triggers an immediate parse even within the 1000 ms window.
    const replace_ms = now_ms - 50;
    try u.writeJsonNoSync(req_path, .{ .id = "fedcba9876543210fedcba9876543210", .argv = argv1[0..] });
    switch (try pollRequest(&request_cache, req_path, replace_ms)) {
        .skip => return error.TestUnexpectedResult,
        .parsed => |p| {
            defer p.deinit();
            try std.testing.expectEqualStrings("fedcba9876543210fedcba9876543210", p.value.id);
        },
    }

    // Invalidating ProcessIdentityGate forces an immediate re-check inside the 500 ms window.
    try std.testing.expect(!owner_gate.shouldCheck(replace_ms));
    owner_gate.invalidate();
    try std.testing.expect(owner_gate.shouldCheck(replace_ms));
}

test "ResidentLivenessMonitor caches ready.json, throttles processIdentity, and invalidates on change or delete" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(dir);
    const ready_path = try u.join(&.{ dir, "ready.json" });
    defer a.free(ready_path);

    const MockIdentity = struct {
        var calls: u64 = 0;
        var owner_pid: u32 = 100;
        var owner_created: u64 = 1000;
        var resident_pid: u32 = 200;
        var resident_created: u64 = 2000;

        fn lookup(pid: u32) !?u64 {
            calls += 1;
            if (pid == owner_pid) return owner_created;
            if (pid == resident_pid) return resident_created;
            return null;
        }
    };
    MockIdentity.calls = 0;

    try u.writeJsonNoSync(ready_path, Ready{
        .pid = 200,
        .created = 2000,
        .owner = 100,
        .ownerCreated = 1000,
        .configFingerprint = "fp-v1",
    });

    var monitor = ResidentLivenessMonitor{};
    // Simulate 10 seconds at 100 ms ticks (100 ticks).
    var now_ms: u64 = 20_000;
    for (0..100) |_| {
        try std.testing.expect(monitor.check(ready_path, 100, 1000, "fp-v1", now_ms, MockIdentity.lookup));
        now_ms += 100;
    }
    // 1.0 ready.json recheck/sec (10 parses in 10 s) and 4.0 processIdentity calls/sec (20 check points * 2 calls in 10 s).
    try std.testing.expectEqual(@as(u64, 10), monitor.ready_parses);
    try std.testing.expectEqual(@as(u64, 40), MockIdentity.calls);

    // Replacing ready.json with a new resident triggers immediate re-parse and immediate processIdentity checks
    // even inside both the 1000 ms FilePollCache window and the 500 ms ProcessIdentityGate window.
    const replace_ms = now_ms - 400;
    try std.testing.expect(!monitor.identity_gate.shouldCheck(replace_ms));
    MockIdentity.resident_pid = 201;
    MockIdentity.resident_created = 2001;
    try u.writeJsonNoSync(ready_path, Ready{
        .pid = 201,
        .created = 2001,
        .owner = 100,
        .ownerCreated = 1000,
        .configFingerprint = "fp-v1",
    });
    const calls_before_replace = MockIdentity.calls;
    const parses_before_replace = monitor.ready_parses;
    try std.testing.expect(monitor.check(ready_path, 100, 1000, "fp-v1", replace_ms, MockIdentity.lookup));
    try std.testing.expectEqual(parses_before_replace + 1, monitor.ready_parses);
    try std.testing.expectEqual(calls_before_replace + 2, MockIdentity.calls);
    try std.testing.expectEqual(@as(u32, 201), monitor.resident.?.pid);

    // Deleting ready.json returns false immediately even inside the throttle window.
    u.remove(ready_path);
    try std.testing.expect(!monitor.check(ready_path, 100, 1000, "fp-v1", replace_ms + 100, MockIdentity.lookup));
    try std.testing.expect(monitor.resident == null);
    try std.testing.expect(monitor.identity_gate.last_check_ms == null);

    // Invalid ready.json fails closed without committing ready_cache, so recreating valid ready.json recovers.
    try u.write(ready_path, "{broken");
    try std.testing.expect(!monitor.check(ready_path, 100, 1000, "fp-v1", replace_ms + 200, MockIdentity.lookup));
    try std.testing.expect(monitor.ready_cache.last_stamp == null);

    try u.writeJsonNoSync(ready_path, Ready{
        .pid = 201,
        .created = 2001,
        .owner = 100,
        .ownerCreated = 1000,
        .configFingerprint = "fp-v1",
    });
    try std.testing.expect(monitor.check(ready_path, 100, 1000, "fp-v1", replace_ms + 300, MockIdentity.lookup));
}

test "pollRequest resets cache and skips on stat-to-read FileNotFound race" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(dir);
    const req_path = try u.join(&.{ dir, "request.json" });
    defer a.free(req_path);

    const argv = [_][]const u8{ "merula-scheduler.exe", "--owner-pid", "42" };
    try u.writeJsonNoSync(req_path, .{ .id = "0123456789abcdef0123456789abcdef", .argv = argv[0..] });

    var request_cache = u.FilePollCache{};
    switch (try pollRequest(&request_cache, req_path, 1_000)) {
        .skip => return error.TestUnexpectedResult,
        .parsed => |p| p.deinit(),
    }
    try std.testing.expect(request_cache.last_stamp != null);

    // Simulate concurrent deletion between FilePollCache.check() (statFile) and read().
    const RacingRead = struct {
        fn read(path: []const u8) ![]u8 {
            u.remove(path);
            return error.FileNotFound;
        }
    };
    const raced = try pollRequestWithRead(&request_cache, req_path, 2_500, RacingRead.read);
    try std.testing.expect(raced == .skip);
    try std.testing.expect(request_cache.last_stamp == null);
    try std.testing.expectEqual(@as(u64, 0), request_cache.last_checked_ms);

    // Recreating request.json parses cleanly after the cache reset.
    try u.writeJsonNoSync(req_path, .{ .id = "fedcba9876543210fedcba9876543210", .argv = argv[0..] });
    switch (try pollRequest(&request_cache, req_path, 2_550)) {
        .skip => return error.TestUnexpectedResult,
        .parsed => |p| {
            defer p.deinit();
            try std.testing.expectEqualStrings("fedcba9876543210fedcba9876543210", p.value.id);
        },
    }
}

test "ResidentLivenessMonitor resets ready_cache and resident on identity failure and mismatch branches" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(dir);
    const ready_path = try u.join(&.{ dir, "ready.json" });
    defer a.free(ready_path);

    const MockIdentity = struct {
        var fail_owner: bool = false;
        var resident_created: u64 = 2000;

        fn lookup(pid: u32) !?u64 {
            if (pid == 100) {
                if (fail_owner) return error.ProcessAccessDenied;
                return 1000;
            }
            if (pid == 200) return resident_created;
            return null;
        }
    };
    MockIdentity.fail_owner = false;
    MockIdentity.resident_created = 2000;

    const valid_ready = Ready{
        .pid = 200,
        .created = 2000,
        .owner = 100,
        .ownerCreated = 1000,
        .configFingerprint = "fp-v1",
    };
    try u.writeJsonNoSync(ready_path, valid_ready);

    var monitor = ResidentLivenessMonitor{};
    try std.testing.expect(monitor.check(ready_path, 100, 1000, "fp-v1", 10_000, MockIdentity.lookup));
    try std.testing.expect(monitor.ready_cache.last_stamp != null);
    try std.testing.expect(monitor.resident != null);

    // identityFn error clears resident, ready_cache, and identity_gate.
    MockIdentity.fail_owner = true;
    try std.testing.expect(!monitor.check(ready_path, 100, 1000, "fp-v1", 10_500, MockIdentity.lookup));
    try std.testing.expect(monitor.resident == null);
    try std.testing.expect(monitor.ready_cache.last_stamp == null);
    try std.testing.expect(monitor.identity_gate.last_check_ms == null);

    // Recover once identityFn succeeds again.
    MockIdentity.fail_owner = false;
    try std.testing.expect(monitor.check(ready_path, 100, 1000, "fp-v1", 10_600, MockIdentity.lookup));
    try std.testing.expect(monitor.resident != null);

    // identityFn mismatch clears resident, ready_cache, and identity_gate.
    MockIdentity.resident_created = 9999;
    try std.testing.expect(!monitor.check(ready_path, 100, 1000, "fp-v1", 11_100, MockIdentity.lookup));
    try std.testing.expect(monitor.resident == null);
    try std.testing.expect(monitor.ready_cache.last_stamp == null);
    try std.testing.expect(monitor.identity_gate.last_check_ms == null);

    // Recover, then verify owner mismatch resets ready_cache as well as resident/identity_gate.
    MockIdentity.resident_created = 2000;
    try std.testing.expect(monitor.check(ready_path, 100, 1000, "fp-v1", 11_200, MockIdentity.lookup));
    try std.testing.expect(monitor.ready_cache.last_stamp != null);

    try u.writeJsonNoSync(ready_path, Ready{
        .pid = 200,
        .created = 2000,
        .owner = 101,
        .ownerCreated = 1000,
        .configFingerprint = "fp-v1",
    });
    try std.testing.expect(!monitor.check(ready_path, 100, 1000, "fp-v1", 11_300, MockIdentity.lookup));
    try std.testing.expect(monitor.resident == null);
    try std.testing.expect(monitor.ready_cache.last_stamp == null);
    try std.testing.expect(monitor.identity_gate.last_check_ms == null);

    // Recover, then verify fingerprint mismatch resets ready_cache as well as resident/identity_gate.
    try u.writeJsonNoSync(ready_path, valid_ready);
    try std.testing.expect(monitor.check(ready_path, 100, 1000, "fp-v1", 11_400, MockIdentity.lookup));
    try std.testing.expect(monitor.ready_cache.last_stamp != null);

    try u.writeJsonNoSync(ready_path, Ready{
        .pid = 200,
        .created = 2000,
        .owner = 100,
        .ownerCreated = 1000,
        .configFingerprint = "fp-v2",
    });
    try std.testing.expect(!monitor.check(ready_path, 100, 1000, "fp-v1", 11_500, MockIdentity.lookup));
    try std.testing.expect(monitor.resident == null);
    try std.testing.expect(monitor.ready_cache.last_stamp == null);
    try std.testing.expect(monitor.identity_gate.last_check_ms == null);

    // Recover, then verify invalid JSON resets previously committed ready_cache.
    try u.writeJsonNoSync(ready_path, valid_ready);
    try std.testing.expect(monitor.check(ready_path, 100, 1000, "fp-v1", 11_600, MockIdentity.lookup));
    try std.testing.expect(monitor.ready_cache.last_stamp != null);

    try u.write(ready_path, "{broken");
    try std.testing.expect(!monitor.check(ready_path, 100, 1000, "fp-v1", 11_700, MockIdentity.lookup));
    try std.testing.expect(monitor.resident == null);
    try std.testing.expect(monitor.ready_cache.last_stamp == null);
    try std.testing.expect(monitor.identity_gate.last_check_ms == null);
}
