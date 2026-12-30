// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const std = @import("std");
const u = @import("common.zig");
const module_guard = @import("module_guard.zig");
const n = @import("native.zig");
const ProfileQueue = @import("profile_worker.zig").Queue(n.Pipeline);
const binaural = @import("binaural.zig");
const tracker = @import("tracker.zig");
const output_processing = @import("output_processing.zig");
const routing = @import("routing.zig");
const signal_levels = @import("signal_levels.zig");
const primary_election = @import("primary_election.zig");
const playback = @import("output_playback.zig");
const asio = @import("asio_control.zig");
const output_stream = @import("output_stream.zig");
const wasapi_control = @import("wasapi_control.zig");
const teardown = @import("host_teardown.zig");
const hptf_loader = @import("hptf_loader.zig");
const fault_mod = @import("fault.zig");
const PcmSession = @import("pcm_capture.zig").Session;
const SocketIO = @import("socket_io.zig").SocketIO;
const a = u.a;
const c = u.c;

// Common non-LFE reference in 48 kHz scene frames. Intentional room
// predelay and output limiter lookahead are separate from renderer latency.
fn rendererDelayFrames(headphones: bool, lira: bool) u32 {
    return if (headphones) output_stream.binaural_delay_frames else if (lira) 512 else 0;
}

test {
    _ = wasapi_control;
}

test "binaural centre latency is separate from the output limiter" {
    try std.testing.expectEqual(@as(u32, 48), rendererDelayFrames(true, false));
    try std.testing.expectEqual(@as(u32, 512), rendererDelayFrames(false, true));
    try std.testing.expectEqual(@as(u32, 0), rendererDelayFrames(false, false));
}

fn pcmRecordingName(headphones: bool) []const u8 {
    return if (headphones) "binaural-stereo.f32" else "roar-714.f32";
}

fn tickMs() u64 {
    return c.GetTickCount64();
}

fn sleepMs(ms: u64) void {
    c.Sleep(@intCast(ms));
}
const Telemetry = struct {
    process: u.Process,
    control: std.net.Stream,
    secret: [32]u8,
    udp: std.net.Address,
    healthy: bool = true,
    info: []u8,
    pub fn start(root: []const u8, python: []const u8, port: []const u8, origin: []const u8, output_layout: []const u8, observed: []const u8) !Telemetry {
        var listener = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{ .force_nonblocking = true });
        defer listener.deinit();
        var secret: [32]u8 = undefined;
        std.crypto.random.bytes(&secret);
        const secretHex = try u.fmt("{s}", .{std.fmt.fmtSliceHexLower(&secret)});
        defer a.free(secretHex);
        const controlPort = try u.fmt("{d}", .{listener.listen_address.getPort()});
        defer a.free(controlPort);
        var verified_python_owned: ?[]u8 = null;
        defer if (verified_python_owned) |p| a.free(p);
        const effective_python = if (module_guard.isProcessElevated() or !std.ascii.eqlIgnoreCase(python, "python.exe")) blk: {
            const verified = try module_guard.verifyPythonExecutable(a, python);
            verified_python_owned = verified;
            break :blk verified;
        } else python;
        const script = try u.join(&.{ root, "modules/telemetry/standalone.py" });
        defer a.free(script);
        const verified_script = try module_guard.verifyModulePathWithRoot(a, root, script);
        defer a.free(verified_script);
        var process = try u.spawnLogDeElevated(&.{ effective_python, verified_script, "--control-port", controlPort, "--secret", secretHex, "--http-port", port, "--origin", origin, "--output-layout", output_layout, "--observed-dir", observed }, null);
        errdefer process.terminateAndClose(0);
        const deadline = c.GetTickCount64() + 10000;
        var stream: ?std.net.Stream = null;
        while (c.GetTickCount64() < deadline) {
            const connection = listener.accept() catch |err| {
                if (err != error.WouldBlock) return err;
                if (try u.done(&process)) |exit_code| {
                    std.debug.print("Telemetry child exited early (exit_code=0x{x} / {d})\n", .{ exit_code, exit_code });
                    return error.TelemetryExited;
                }
                c.Sleep(10);
                continue;
            };
            stream = connection.stream;
            break;
        }
        const control = stream orelse return error.TelemetryTimeout;
        errdefer control.close();
        var io = try SocketIO.init(control, 10000);
        var buffered = std.io.bufferedReader(io.reader());
        const auth = try buffered.reader().readUntilDelimiterAlloc(a, '\n', 4096);
        defer a.free(auth);
        var parsed = try u.parse(auth);
        defer parsed.deinit();
        if (!std.mem.eql(u8, try u.string(u.field(parsed.value, "secret")), secretHex)) return error.TelemetryAuthentication;
        const info = try buffered.reader().readUntilDelimiterAlloc(a, '\n', 4096);
        defer a.free(info);
        var details = try u.parse(info);
        defer details.deinit();
        if (u.field(details.value, "error") != .null) return error.TelemetryStart;
        const address = u.field(details.value, "udp");
        if (address != .array or address.array.items.len != 2) return error.TelemetryAddress;
        const udp = try std.net.Address.parseIp4(try u.string(address.array.items[0]), @intCast(try u.number(address.array.items[1])));
        return .{ .process = process, .control = control, .secret = secret, .udp = udp, .info = try a.dupe(u8, info) };
    }
    pub fn query(self: *Telemetry, command: []const u8) ![]u8 {
        if (!self.healthy) return error.TelemetryUnavailable;
        errdefer self.healthy = false;
        const msg = try u.json(command);
        defer a.free(msg);
        var io = try SocketIO.init(self.control, 2000);
        try io.writer().writeAll(msg);
        try io.writer().writeAll("\n");
        var buffered = std.io.bufferedReader(io.reader());
        return buffered.reader().readUntilDelimiterAlloc(a, '\n', 8 * 1024 * 1024);
    }
    pub fn close(self: *Telemetry) void {
        const result = self.query("stop") catch null;
        if (result) |bytes| a.free(bytes);
        self.control.close();
        self.process.terminateAndClose(3000);
        a.free(self.info);
    }
};
const Recorder = struct {
    telemetry: *Telemetry,
    out: []const u8,
    stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    failure: ?[]const u8 = null,
    pub fn run(self: *Recorder) void {
        self.loop() catch |err| {
            self.failure = @errorName(err);
        };
    }
    fn headerNumber(bytes: []const u8, key: []const u8) ?u64 {
        const start = (std.mem.indexOf(u8, bytes[0..@min(bytes.len, 2048)], key) orelse return null) + key.len;
        var end = start;
        while (end < bytes.len and std.ascii.isDigit(bytes[end])) : (end += 1) {}
        return std.fmt.parseInt(u64, bytes[start..end], 10) catch null;
    }
    fn loop(self: *Recorder) !void {
        const path = try u.join(&.{ self.out, "telemetry-snapshots.jsonl" });
        defer a.free(path);
        const file = try std.fs.cwd().createFile(path, .{ .exclusive = true });
        defer file.close();
        var lastEpoch: ?u64 = null;
        var lastSeq: ?u64 = null;
        while (!self.stop.load(.acquire)) {
            const bytes = try self.telemetry.query("snapshot");
            defer a.free(bytes);
            const epoch = headerNumber(bytes, "\"streamEpoch\": ");
            const seq = headerNumber(bytes, "\"telemetrySeq\": ");
            if (epoch != null and seq != null and (epoch != lastEpoch or seq != lastSeq)) {
                try file.writeAll(bytes);
                try file.writeAll("\n");
                lastEpoch = epoch;
                lastSeq = seq;
            }
            c.Sleep(100);
        }
    }
};
const BinauralSettingsReport = signal_levels.Headphones;

// Retain only validated paths, without borrowing from a request arena after
// the commit. Unknown means unchanged since launch, zero means removed.
const CommittedProfile = struct {
    bytes: [1024]u8 = undefined,
    len: ?usize = null,

    fn record(self: *CommittedProfile, field: ?u.Value) void {
        const value = field orelse return;
        if (value == .null) {
            self.len = 0;
        } else if (value == .string and value.string.len <= self.bytes.len) {
            @memcpy(self.bytes[0..value.string.len], value.string);
            self.len = value.string.len;
        }
    }

    fn current(self: *const CommittedProfile, initial: ?[]const u8) ?[]const u8 {
        const len = self.len orelse return initial;
        return if (len == 0) null else self.bytes[0..len];
    }
};

const Bridge = struct {
    pipelines: []n.Pipeline,
    receiver: *n.Receiver,
    telemetry: *Telemetry,
    out: []const u8,
    stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    routes: routing.Routes = .{},
    selected: ?usize = null,
    audioRoute: ?*@import("output_route.zig").Route = null,
    audioAutomatic: bool = false,
    unified: bool = false,
    unified_slot_profile: ?[]const u8 = null,
    unified_primary_policy: ?[]const u8 = null,
    renderer_layout: []const u8,
    device_layout: []const u8,
    lsac_enabled: bool,
    tracking: tracker.Session = .{},
    startup_binaural: ?binaural.Settings = null,
    startup_headphone_calibration: binaural.HeadphoneCalibration = .{},
    committed_hptf_calibration: binaural.HeadphoneCalibration = .{},
    committed_hptf_snapshot: ?*anyopaque = null,
    committed_low_latency_mode: ?binaural.LowLatencyMode = null,
    committed_sofa: CommittedProfile = .{},
    committed_brir: CommittedProfile = .{},
    // Outer null means no edit yet. An explicit inner null restores the room's decay.
    committed_decay_trim: ??f32 = null,
    committed_dvf: ?bool = null,
    output_backend: ?[]const u8 = null,
    asio_dsp: ?*output_processing.Config = null,
    pcm_session: ?*PcmSession = null,
    dspStatusPending: bool = false,
    audioSelected: ?usize = null,
    routeRevision: u64 = 0,
    routeError: ?[]const u8 = null,
    dspPipelines: [4]?*n.Pipeline = .{ null, null, null, null },
    dspPipelineCount: usize = 0,
    dspChannels: u32 = 0,
    dspConvolutionSupported: bool = false,
    dspLabels: [16][]const u8 = [_][]const u8{""} ** 16,
    dspRevision: u64 = 0,
    dspAppliedRevision: u64 = 0,
    dspRequestedConfigRevision: ?[64]u8 = null,
    dspAppliedConfigRevision: ?[64]u8 = null,
    dspError: ?[]const u8 = null,
    dspBypassed: bool = false,
    testSignalRevision: u64 = 0,
    testSignalActive: bool = false,
    testSignalWaveform: u32 = 0,
    testSignalChannel: u32 = 0,
    testSignalFrequencyHz: f64 = 1000.0,
    testSignalLevelDbfs: f64 = -20.0,
    testSignalExpiresAtMs: u64 = 0,
    testSignalError: ?[]const u8 = null,
    epoch: u64 = 0,
    attached: bool = false,
    forwarded: u64 = 0,
    dropped: u64 = 0,
    frame: u64 = 0,
    failure: ?[]const u8 = null,
    socket: c.SOCKET = c.INVALID_SOCKET,
    packet: [32 + 160 * 1968 + 64]u8 = undefined,
    objectBuffer: [32 + 160 * 1968]u8 = undefined,
    pub fn run(self: *Bridge) void {
        self.loop() catch |err| {
            self.failure = @errorName(err);
        };
    }
    fn loop(self: *Bridge) !void {
        self.socket = c.socket(c.AF_INET, c.SOCK_DGRAM, c.IPPROTO_UDP);
        if (self.socket == c.INVALID_SOCKET) return error.UdpSocket;
        defer {
            _ = c.closesocket(self.socket);
            self.socket = c.INVALID_SOCKET;
        }
        var nonblock: c_ulong = 1;
        _ = c.ioctlsocket(self.socket, @as(c_long, @bitCast(@as(u32, 0x8004667e))), &nonblock);
        const sendBuffer: c_int = 1024 * 1024;
        _ = c.setsockopt(self.socket, c.SOL_SOCKET, c.SO_SNDBUF, @ptrCast(&sendBuffer), 4);
        const route_request_path = try u.join(&.{ self.out, "output-route-request.json" });
        defer a.free(route_request_path);
        const dsp_request_path = try u.join(&.{ self.out, "dsp-reload-request.json" });
        defer a.free(dsp_request_path);
        const test_request_path = try u.join(&.{ self.out, "test-signal-request.json" });
        defer a.free(test_request_path);
        const recenter_path = if (self.tracking.config.enabled) try u.join(&.{ self.out, "head-recenter-request.json" }) else null;
        defer if (recenter_path) |path| a.free(path);
        var recenter_cache = u.FilePollCache{};
        var recentered: ?u64 = null;
        var tracker_fault: ?[]const u8 = null;
        var route_cache = u.FilePollCache{};
        var dsp_cache = u.FilePollCache{};
        var profiles = ProfileQueue{};
        defer profiles.deinit(); // Join and discard before any pipeline can close.
        var test_cache = u.FilePollCache{};
        var nextPoll: u64 = 0;
        var nextReport: u64 = 0;
        // The bound device pipeline, unlike the display's selected source,
        // is stable for the lifetime of this bridge. Old DLLs have no meter.
        var levels = signal_levels.Meter{};
        var binaspect = signal_levels.Binaspect{};
        if (self.dspPipelineCount == 1) {
            if (self.dspPipelines[0]) |sink| {
                levels.query = sink.lib.lookup(signal_levels.Query, "nsp_pipeline_post_dsp_levels_v1");
                levels.pipeline = sink.handle;
            }
        }
        if (self.startup_binaural != null and self.dspPipelineCount >= 1) {
            if (self.dspPipelines[0]) |sink| {
                // Prefer the extended v2 snapshot while retaining a clean v1
                // fallback for older render bridges.
                const capabilities = sink.binauralCapabilities() catch 0;
                if ((capabilities & (@as(u32, 1) << 11)) != 0)
                    binaspect.query_v2 = sink.lib.lookup(signal_levels.BinaspectQueryV2, "nsp_pipeline_binaspect_read_v2");
                if (binaspect.query_v2 == null and (capabilities & (@as(u32, 1) << 9)) != 0) {
                    binaspect.query = sink.lib.lookup(signal_levels.BinaspectQuery, "nsp_pipeline_binaspect_read_v1");
                }
                binaspect.pipeline = sink.handle;
            }
        }
        while (!self.stop.load(.acquire)) {
            const now = c.GetTickCount64();
            if (now >= nextPoll) {
                nextPoll = now + 100;
                var sizes: [4]?u64 = .{ null, null, null, null };
                for (self.pipelines, 0..) |*pipeline, i| sizes[i] = pipeline.progress();
                const next = self.routes.update(now, sizes);
                if (recenter_path) |path| {
                    switch (recenter_cache.check(path, now)) {
                        .missing, .unchanged => {},
                        .changed => |stamp| {
                            if (u.load(path)) |request| {
                                defer request.deinit();
                                recenter_cache.commit(stamp, now);
                                self.tracking.requestRecenter(u.number(u.field(request.value, "revisionUs")) catch 0);
                            } else |_| {}
                        },
                    }
                    // Acknowledge only an actual FFI publication. Never wait
                    // for a sensor frame on the bridge or the controller.
                    const current = self.tracking.recentered();
                    if (current != recentered) nextReport = 0;
                    recentered = current;
                    if (self.tracking.report()) |observation| {
                        if (!std.mem.eql(u8, observation.fault orelse "", tracker_fault orelse "")) nextReport = 0;
                        tracker_fault = observation.fault;
                    }
                }
                if (if (self.unified) null else self.audioRoute) |route| {
                    switch (route_cache.check(route_request_path, now)) {
                        .missing, .unchanged => {},
                        .changed => |stamp| {
                            var request = try u.load(route_request_path);
                            defer request.deinit();
                            const revision = try u.number(u.field(request.value, "revision"));
                            if (revision > self.routeRevision) {
                                const policy = try u.string(u.field(request.value, "sourcePolicy"));
                                self.audioAutomatic = std.mem.eql(u8, policy, "active");
                                const source = u.field(request.value, "sourceStream");
                                const target = if (self.audioAutomatic) next else if (source == .null) null else @as(?usize, @intCast(try u.number(source)));
                                if (route.select(target)) |_| {
                                    self.audioSelected = target;
                                    self.routeRevision = revision;
                                    self.routeError = null;
                                    route_cache.commit(stamp, now);
                                } else |err| {
                                    self.routeError = @errorName(err);
                                }
                                nextReport = 0;
                            } else {
                                route_cache.commit(stamp, now);
                            }
                        },
                    }
                    if (self.audioAutomatic and self.audioSelected != next) {
                        if (route.select(next)) |_| {
                            self.audioSelected = next;
                            self.routeError = null;
                            nextReport = 0;
                        } else |err| {
                            self.routeError = @errorName(err);
                        }
                    }
                }
                {
                    switch (dsp_cache.check(dsp_request_path, now)) {
                        .missing, .unchanged => {},
                        .changed => |stamp| {
                            if (u.load(dsp_request_path)) |parsed| {
                                dsp_cache.commit(stamp, now);
                                const revision = u.number(u.field(parsed.value, "revision")) catch 0;
                                if (revision > self.dspRevision) {
                                    profiles.offer(.{ .revision = revision, .parsed = parsed });
                                } else parsed.deinit();
                            } else |_| {}
                        },
                    }
                    if (self.pollDspReload(&profiles, now)) nextReport = 0;
                    // Retry a failed atomic status write from the captured request.
                    // A retry must never reapply the configuration.
                    if (self.dspStatusPending) self.writeDspStatus() catch {};
                }
                {
                    switch (test_cache.check(test_request_path, now)) {
                        .missing, .unchanged => {},
                        .changed => |stamp| {
                            var request = u.load(test_request_path) catch null;
                            defer if (request) |*parsed| parsed.deinit();
                            if (request) |parsed| {
                                test_cache.commit(stamp, now);
                                if (u.number(u.field(parsed.value, "revision"))) |revision| {
                                    if (revision > self.testSignalRevision) {
                                        var apply_err: ?anyerror = null;
                                        var next_cfg = @import("output_processing.zig").TestSignalConfig{};
                                        var lease_seconds: u64 = @import("output_processing.zig").test_signal_default_lease_seconds;
                                        if (self.dspPipelineCount == 0) {
                                            apply_err = error.NoDspPipelineAvailable;
                                        } else if (parseTestSignalRequest(parsed.value)) |req_parsed| {
                                            next_cfg = req_parsed.config;
                                            lease_seconds = req_parsed.lease_seconds;
                                            if (next_cfg.active != 0 and self.dspBypassed) {
                                                apply_err = error.TestSignalBlockedByBypass;
                                            } else {
                                                var applied_count: usize = 0;
                                                for (self.dspPipelines[0..self.dspPipelineCount]) |maybe_pipeline| {
                                                    if (maybe_pipeline) |pipeline| {
                                                        pipeline.setTestSignal(next_cfg) catch |err| {
                                                            apply_err = err;
                                                            continue;
                                                        };
                                                        applied_count += 1;
                                                    }
                                                }
                                                if (apply_err == null and applied_count == 0) {
                                                    apply_err = error.NoDspPipelineAvailable;
                                                }
                                            }
                                        } else |err| {
                                            apply_err = err;
                                        }
                                        self.testSignalRevision = revision;
                                        self.testSignalError = if (apply_err) |err| @errorName(err) else null;
                                        if (apply_err == null) {
                                            self.testSignalActive = next_cfg.active != 0;
                                            if (self.testSignalActive) {
                                                self.testSignalWaveform = next_cfg.waveform;
                                                self.testSignalChannel = next_cfg.channel;
                                                self.testSignalFrequencyHz = next_cfg.frequency_hz;
                                                self.testSignalLevelDbfs = next_cfg.level_dbfs;
                                                self.testSignalExpiresAtMs = now + lease_seconds * 1000;
                                            } else {
                                                self.testSignalExpiresAtMs = 0;
                                            }
                                        }
                                        self.writeTestSignalStatus(now);
                                    }
                                } else |_| {}
                            }
                        },
                    }
                    if (self.testSignalActive and now >= self.testSignalExpiresAtMs) {
                        const stop_cfg = @import("output_processing.zig").TestSignalConfig{ .active = 0 };
                        for (self.dspPipelines[0..self.dspPipelineCount]) |maybe_pipeline| {
                            if (maybe_pipeline) |pipeline| {
                                pipeline.setTestSignal(stop_cfg) catch {};
                            }
                        }
                        self.testSignalActive = false;
                        self.testSignalExpiresAtMs = 0;
                        self.testSignalError = null;
                        self.writeTestSignalStatus(now);
                    }
                }
                if (next != self.selected) {
                    if (self.selected) |i| try self.pipelines[i].enable(false);
                    if (next) |i| {
                        try self.pipelines[i].enable(false);
                        try self.pipelines[i].enable(true);
                        self.epoch = if (self.attached) self.epoch + 2 else 1;
                        self.attached = true;
                    }
                    self.selected = next;
                    nextReport = 0;
                }
                if (levels.read(self.packet[32..])) |payload| self.sendSummary(payload.len);
                if (binaspect.read(self.packet[32..])) |payload| self.sendSummary(payload.len);
                if (now >= nextReport) {
                    self.report(now) catch {};
                    nextReport = now + 1000;
                }
            }
            if (self.selected) |i| try self.pump(&self.pipelines[i]);
            c.Sleep(5);
        }
    }
    fn pollDspReload(self: *Bridge, profiles: *ProfileQueue, now: u64) bool {
        if (self.stop.load(.acquire)) return false;
        switch (profiles.poll()) {
            .idle => return false,
            .dispatch => |request| {
                if (self.currentBinauralConfig()) |current| {
                    if (@import("desktop_playback.zig").liveBinauralNeedsPreparation(request.parsed.value, current)) {
                        profiles.startWithPrevious(
                            request,
                            current,
                            self.committed_hptf_snapshot,
                            self.committed_hptf_calibration,
                            self.dspPipelines[0..self.dspPipelineCount],
                            self.dspLabels[0..self.dspChannels],
                            self.dspChannels,
                            self.dspConvolutionSupported,
                        ) catch |err| {
                            defer request.deinit();
                            self.completeDspReload(request.parsed.value, request.revision, now, err);
                            return true;
                        };
                        return false;
                    }
                }
                defer request.deinit();
                self.applyDspReload(request.parsed.value, request.revision, now);
            },
            .complete => |job| {
                defer job.destroy();
                if (self.stop.load(.acquire)) return false;
                self.completeDspReload(job.request.parsed.value, job.request.revision, now, job.result());
            },
        }
        return true;
    }
    fn prepareAndCommit(self: *Bridge, request: u.Value, background: ?ProfileQueue.Outcome) !?output_processing.Config {
        self.dspRequestedConfigRevision = null;
        const revision = u.field(request, "configRevision");
        if (revision != .null) {
            if (revision != .string or revision.string.len != 64) return error.InvalidConfigurationRevision;
            for (revision.string) |ch| if (!std.ascii.isHex(ch)) return error.InvalidConfigurationRevision;
            self.dspRequestedConfigRevision = revision.string[0..64].*;
        }
        const desktop = @import("desktop_playback.zig");
        const raw_gain = u.field(request, "pcmStereoGainDb");
        const gain: ?desktop.PcmGainChange = if (raw_gain != .null) blk: {
            const db = jsonFloat(raw_gain) catch return error.InvalidStereoGainDb;
            try desktop.PcmCapture.validateGain(db);
            if (u.yes(u.field(u.field(request, "processing"), "preserveConvolution"))) return error.InvalidStereoGainDb;
            break :blk .{ .db = db, .session = self.pcm_session orelse return error.PcmStereoGainUnavailable };
        } else null;
        if (u.yes(u.field(request, "pcmGainOnly"))) {
            // Pure input edits do not touch output history, test signals,
            // convolution files or the binaural renderer.
            if (u.field(request, "processing") != .null or u.field(request, "binaural") != .null) return error.InvalidOutputConfig;
            const change = gain orelse return error.InvalidStereoGainDb;
            var none: [0]n.Pipeline.PreparedLiveReload = .{};
            try change.session.commitWithGain(change.db, &none);
            return null;
        }
        if (background) |result| {
            const batch = try result;
            const applied = try batch.commit(gain);
            if (batch.takeCommittedHptfSnapshot()) |snapshot| {
                if (self.committed_hptf_snapshot) |old| if (self.dspPipelines[0]) |pipeline| pipeline.hptfSnapshotDestroy(old);
                self.committed_hptf_snapshot = snapshot;
                self.rememberCommittedCalibration(request);
            }
            return applied;
        }
        var new_hptf_snapshot: ?*anyopaque = null;
        const applied = try desktop.applyLiveOutputReloadWithPcmAndHptf(
            self.dspPipelines[0..self.dspPipelineCount],
            request,
            self.dspLabels[0..self.dspChannels],
            self.dspChannels,
            self.dspConvolutionSupported,
            self.currentBinauralConfig(),
            gain,
            self.committed_hptf_snapshot,
            self.committed_hptf_calibration,
            &new_hptf_snapshot,
        );
        if (new_hptf_snapshot) |snapshot| {
            if (self.committed_hptf_snapshot) |old| if (self.dspPipelines[0]) |pipeline| pipeline.hptfSnapshotDestroy(old);
            self.committed_hptf_snapshot = snapshot;
            self.rememberCommittedCalibration(request);
        }
        return applied;
    }
    fn freeCalibration(value: *binaural.HeadphoneCalibration) void {
        if (value.firFile) |v| a.free(v);
        if (value.digest) |v| a.free(v);
        if (value.reference) |v| a.free(v);
        value.* = .{};
    }
    fn rememberCommittedCalibration(self: *Bridge, request: u.Value) void {
        const processing = u.field(request, "processing");
        const value = if (processing == .object) u.field(processing, "headphoneCalibration") else .null;
        freeCalibration(&self.committed_hptf_calibration);
        if (std.json.parseFromValue(binaural.HeadphoneCalibration, a, value, .{})) |parsed_value| {
            var parsed = parsed_value;
            defer parsed.deinit();
            self.committed_hptf_calibration = ownCalibration(parsed.value);
        } else |_| self.committed_hptf_calibration = .{};
        const raw_binaural = u.field(request, "binaural");
        if (raw_binaural == .object) {
            if (std.json.parseFromValue(binaural.Settings, a, raw_binaural, .{})) |parsed_value| {
                var parsed = parsed_value;
                defer parsed.deinit();
                self.committed_low_latency_mode = parsed.value.lowLatencyMode;
            } else |_| {}
        }
    }
    fn ownCalibration(value: binaural.HeadphoneCalibration) binaural.HeadphoneCalibration {
        var owned = value;
        if (value.firFile) |path| owned.firFile = a.dupe(u8, path) catch null;
        if (value.digest) |digest| owned.digest = a.dupe(u8, digest) catch null;
        if (value.reference) |reference| owned.reference = a.dupe(u8, reference) catch null;
        return owned;
    }
    fn applyDspReload(self: *Bridge, request: u.Value, revision: u64, now: u64) void {
        self.completeDspReload(request, revision, now, null);
    }
    fn completeDspReload(self: *Bridge, request: u.Value, revision: u64, now: u64, background: ?ProfileQueue.Outcome) void {
        self.dspRevision = revision;
        self.dspStatusPending = true;
        const output = self.prepareAndCommit(request, background) catch |err| {
            self.dspError = @errorName(err);
            return;
        };
        self.dspError = null;
        self.dspAppliedRevision = revision;
        self.dspAppliedConfigRevision = self.dspRequestedConfigRevision;
        const applied = output orelse return;
        self.recordBinauralCommit(request);
        if (self.asio_dsp) |processing| {
            const previous_ir = processing.conv_enabled;
            processing.* = applied;
            if (u.yes(u.field(u.field(request, "processing"), "preserveConvolution"))) processing.conv_enabled = previous_ir;
        }
        self.dspBypassed = applied.bypass;
        if (applied.bypass and self.testSignalActive) {
            const stop_cfg = output_processing.TestSignalConfig{ .active = 0 };
            for (self.dspPipelines[0..self.dspPipelineCount]) |maybe_pipeline| {
                if (maybe_pipeline) |pipeline| pipeline.setTestSignal(stop_cfg) catch {};
            }
            self.testSignalActive = false;
            self.testSignalExpiresAtMs = 0;
            self.testSignalError = null;
            self.writeTestSignalStatus(now);
        }
    }
    fn appliedConfigRevision(self: *const Bridge) ?[]const u8 {
        return if (self.dspAppliedConfigRevision) |*revision| revision else null;
    }
    fn writeDspStatus(self: *Bridge) !void {
        const path = try u.join(&.{ self.out, "dsp-reload-status.json" });
        defer a.free(path);
        try u.writeJson(path, .{
            .revision = self.dspRevision,
            .configRevision = if (self.dspRequestedConfigRevision) |*revision| @as(?[]const u8, revision) else null,
            .applied = self.dspError == null,
            .@"error" = self.dspError,
            .appliedRevision = if (self.dspAppliedRevision > 0) @as(?u64, self.dspAppliedRevision) else null,
            .appliedConfigRevision = self.appliedConfigRevision(),
            .appliedPcmStereoGainDb = if (self.pcm_session) |session| session.gainTarget() else null,
        });
        self.dspStatusPending = false;
    }
    fn recordBinauralCommit(self: *Bridge, request: u.Value) void {
        const profile = u.field(request, "binaural");
        if (profile != .object) return; // A DSP-only edit preserves the previous value.
        self.committed_sofa.record(profile.object.get("sofaFile"));
        self.committed_brir.record(profile.object.get("brirFile"));
        if (profile.object.get("decayTrimS")) |raw| {
            self.committed_decay_trim = binaural.decodeDecayTrim(raw) catch return;
        } else if (profile.object.get("brirFile")) |room| {
            if (room == .null) self.committed_decay_trim = @as(?f32, null);
        }
        // Omitted scalar fields preserve the last committed value. A live
        // profile edit commonly changes only the room file or decay trim.
        if (profile.object.get("nearFieldDvf")) |dvf| {
            if (dvf == .bool) self.committed_dvf = dvf.bool;
        }
    }
    fn currentBinauralConfig(self: *const Bridge) ?binaural.Settings {
        var settings = self.startup_binaural orelse return null;
        settings.sofaFile = self.committed_sofa.current(settings.sofaFile);
        settings.brirFile = self.committed_brir.current(settings.brirFile);
        if (self.committed_decay_trim) |trim| settings.decayTrimS = trim;
        if (self.committed_dvf) |dvf| settings.nearFieldDvf = dvf;
        return settings;
    }
    fn currentBinauralSettings(self: *const Bridge) ?BinauralSettingsReport {
        const settings = self.currentBinauralConfig() orelse return null;
        // Report the committed profile category. Never publish a local path.
        const calibration = self.committed_hptf_calibration;
        return .{
            .decoder = @tagName(settings.decoder),
            .nearFieldDvf = settings.nearFieldDvf,
            .profile = if (settings.sofaFile == null) "sadie-h7" else "user-sofa",
            .headphoneCalibration = if (calibration.source == .bypass) null else .{
                .source = @tagName(calibration.source),
                .compensationPolicy = @tagName(calibration.compensationPolicy),
                .active = calibration.source != .bypass and !(settings.mode == .brir and calibration.compensationPolicy == .@"bypass-on-brir"),
            },
        };
    }
    fn currentBinauralMetrics(self: *Bridge) ?binaural.Metrics {
        if (self.startup_binaural == null) return null;
        for (self.dspPipelines[0..self.dspPipelineCount]) |maybe_pipeline| {
            if (maybe_pipeline) |pipeline| return pipeline.binauralMetrics() catch null;
        }
        return null;
    }
    fn sendSummary(self: *Bridge, len: usize) void {
        @memcpy(self.packet[0..32], &self.telemetry.secret);
        self.send(self.packet[0 .. len + 32]);
    }
    fn report(self: *Bridge, now: u64) !void {
        const Row = struct { pipeline: usize, outputBytes: ?u64, ageSeconds: ?f64, progressUpdates: u64, @"error": ?[]const u8 };
        var rows: [4]Row = undefined;
        for (self.routes.rows[0..self.pipelines.len], 0..) |row, i| rows[i] = .{ .pipeline = i, .outputBytes = row.size, .ageSeconds = if (row.last) |v| @as(f64, @floatFromInt(now - v)) / 1000 else null, .progressUpdates = row.updates, .@"error" = if (row.failed) "read-error" else null };
        const path = try u.join(&.{ self.out, "telemetry-routing.json" });
        defer a.free(path);
        var buffer: [4096]u8 = undefined;
        var ingress = if (self.unified) self.pipelines[0].unifiedStats(&buffer) catch null else null;
        defer if (ingress) |*parsed| parsed.deinit();
        var receiver_buffer: [2048]u8 = undefined;
        var receiver_status = self.receiver.routeStatus(&receiver_buffer) catch null;
        defer if (receiver_status) |*parsed| parsed.deinit();
        const route = signal_levels.Route{
            .sequence = now,
            .rendererLayout = self.renderer_layout,
            .deviceLayout = self.device_layout,
            .adapter = if (self.startup_binaural != null) "Binaural" else if (self.lsac_enabled) "LSAC" else null,
            .outputBackend = self.output_backend,
            .rendererInstances = self.pipelines.len,
            .unifiedSlotProfile = self.unified_slot_profile,
            .unifiedPrimaryPolicy = self.unified_primary_policy,
            .binauralSettings = self.currentBinauralSettings(),
            .binauralMetrics = self.currentBinauralMetrics(),
            .headTracking = self.tracking.report(),
            .unifiedInput = if (ingress) |parsed| signal_levels.Input.project(parsed.value) else null,
        };
        if (route.encode(self.packet[32..])) |payload| self.sendSummary(payload.len);
        try u.writeJsonNoSync(path, .{ .policy = "latest-active-render-output", .progressSource = "renderer-memory-counter", .pollSeconds = @as(f64, 0.1), .staleAfterSeconds = @as(f64, 1), .selectedPipeline = self.selected, .selectionChanges = self.routes.changes, .routes = rows[0..self.pipelines.len], .audioSourcePolicy = if (self.unified) "unified" else if (self.audioRoute == null) "external" else if (self.audioAutomatic) "active" else "fixed", .audioSourcePipeline = if (self.unified) @as(?usize, 0) else self.audioSelected, .rendererInstances = self.pipelines.len, .unifiedInput = if (ingress) |parsed| parsed.value else @as(u.Value, .null), .routeRevision = self.routeRevision, .routeError = self.routeError, .dspRevision = self.dspRevision, .dspAppliedRevision = self.dspAppliedRevision, .dspAppliedConfigRevision = self.appliedConfigRevision(), .dspError = self.dspError, .unifiedSlotProfile = self.unified_slot_profile, .unifiedPrimaryPolicy = self.unified_primary_policy, .receiverRoutes = if (receiver_status) |parsed| parsed.value else @as(u.Value, .null), .rendererLayout = self.renderer_layout, .deviceLayout = self.device_layout, .outputBackend = self.output_backend, .binauralSettings = route.binauralSettings, .binauralMetrics = route.binauralMetrics, .headTracking = route.headTracking, .recenteredUs = self.tracking.recentered(), .adapter = route.adapter });
    }
    fn jsonFloat(v: u.Value) !f64 {
        return switch (v) {
            .float => v.float,
            .integer => @floatFromInt(v.integer),
            else => error.ExpectedNumber,
        };
    }
    const ParsedTestSignalRequest = struct {
        config: @import("output_processing.zig").TestSignalConfig,
        lease_seconds: u64,
    };
    fn parseTestSignalRequest(v: u.Value) !ParsedTestSignalRequest {
        const op = @import("output_processing.zig");
        if (v != .object) return error.InvalidTestSignalConfig;
        const active = u.yes(u.field(v, "active"));
        if (!active) {
            return .{
                .config = .{ .active = 0 },
                .lease_seconds = op.test_signal_default_lease_seconds,
            };
        }
        const wf_str = try u.string(u.field(v, "waveform"));
        const wf = op.TestSignalWaveform.fromName(wf_str) orelse return error.InvalidTestSignalWaveform;
        const channel = std.math.cast(u32, try u.number(u.field(v, "channel"))) orelse return error.InvalidTestSignalChannel;
        const freq_val = u.field(v, "frequencyHz");
        const freq = if (freq_val == .null) 1000.0 else try jsonFloat(freq_val);
        const level_val = u.field(v, "levelDbfs");
        const level = if (level_val == .null) op.test_signal_default_level_dbfs else try jsonFloat(level_val);
        const lease_val = u.field(v, "leaseSeconds");
        const raw_lease = if (lease_val == .null) op.test_signal_default_lease_seconds else try u.number(lease_val);
        const lease_seconds = std.math.clamp(raw_lease, 1, op.test_signal_default_lease_seconds);
        const cfg = op.TestSignalConfig{
            .active = 1,
            .waveform = @intFromEnum(wf),
            .channel = channel,
            .frequency_hz = freq,
            .level_dbfs = level,
        };
        try cfg.validate(32);
        return .{ .config = cfg, .lease_seconds = lease_seconds };
    }
    fn writeTestSignalStatus(self: *Bridge, now: u64) void {
        const op = @import("output_processing.zig");
        const status_path = u.join(&.{ self.out, "test-signal-status.json" }) catch return;
        defer a.free(status_path);
        const wf_name: []const u8 = switch (self.testSignalWaveform) {
            @intFromEnum(op.TestSignalWaveform.white) => "white",
            @intFromEnum(op.TestSignalWaveform.sine) => "sine",
            else => "pink",
        };
        const remaining_ms: u64 = if (self.testSignalActive and self.testSignalExpiresAtMs > now) self.testSignalExpiresAtMs - now else 0;
        u.writeJson(status_path, .{
            .revision = self.testSignalRevision,
            .active = self.testSignalActive,
            .waveform = wf_name,
            .channel = self.testSignalChannel,
            .frequencyHz = self.testSignalFrequencyHz,
            .levelDbfs = self.testSignalLevelDbfs,
            .remainingMs = remaining_ms,
            .@"error" = self.testSignalError,
        }) catch {};
    }
    fn send(self: *Bridge, bytes: []const u8) void {
        const result = c.sendto(self.socket, @ptrCast(bytes.ptr), @intCast(bytes.len), 0, @ptrCast(&self.telemetry.udp.any), @intCast(self.telemetry.udp.getOsSockLen()));
        if (result != bytes.len) self.dropped += 1;
    }
    fn pump(self: *Bridge, pipeline: *n.Pipeline) !void {
        const max = 32 + 160 * 1968;
        const packet = &self.packet;
        @memcpy(packet[0..32], &self.telemetry.secret);
        const upmix_meter_bytes = 8 * 16;
        var raw: [32 + 16 * 480 * 4 + upmix_meter_bytes]u8 = undefined;
        for (0..16) |_| {
            const size = pipeline.tap(pipeline.handle, &raw, raw.len);
            if (size == 0) break;
            if (size < 32 or size > raw.len or !std.mem.eql(u8, raw[0..4], "NSPT")) return error.RawTapFormat;
            const trailer: usize = switch (std.mem.readInt(u16, raw[4..6], .little)) {
                1 => 0,
                2 => upmix_meter_bytes,
                else => return error.RawTapFormat,
            };
            if (size != 32 + @as(usize, std.mem.readInt(u16, raw[6..8], .little)) * 480 * 4 + trailer) return error.RawTapFormat;
            self.epoch = @max(self.epoch, std.mem.readInt(u64, raw[16..24], .little));
            std.mem.writeInt(u64, raw[16..24], self.epoch, .little);
            @memcpy(packet[32 .. 32 + size], raw[0..size]);
            self.send(packet[0 .. 32 + size]);
            self.forwarded += 1;
        }
        const objects = &self.objectBuffer;
        for (0..16) |_| {
            const size = pipeline.objects(pipeline.handle, objects.ptr, objects.len);
            if (size == 0) break;
            if (size < 32 or size > max) return error.ObjectTapFormat;
            self.epoch = @max(self.epoch, std.mem.readInt(u64, objects[16..24], .little));
            std.mem.writeInt(u64, objects[16..24], self.epoch, .little);
            self.frame += 1;
            const count = (size + 47999) / 48000;
            for (0..count) |i| {
                @memcpy(packet[32..36], "NSPF");
                std.mem.writeInt(u64, packet[36..44], self.frame, .little);
                std.mem.writeInt(u16, packet[44..46], @intCast(i), .little);
                std.mem.writeInt(u16, packet[46..48], @intCast(count), .little);
                const chunk = objects[i * 48000 .. @min(size, (i + 1) * 48000)];
                @memcpy(packet[48 .. 48 + chunk.len], chunk);
                self.send(packet[0 .. 48 + chunk.len]);
            }
        }
    }
};
fn reportPcmUnavailable(out: []const u8, err: anyerror) !void {
    const path = try u.join(&.{ out, "pcm-capture.json" });
    defer a.free(path);
    try u.writeJson(path, .{ .state = "unavailable", .errorName = @errorName(err), .spatialCaptureAction = "unchanged" });
}

fn reportStartupFailure(out: []const u8, err: anyerror, stage: enum { setup, hook }) !void {
    const path = try u.join(&.{ out, "start-error.json" });
    defer a.free(path);
    const source: []const u8 = if (stage == .hook) "start-error" else "session-start";
    const info = fault_mod.classifyError(@errorName(err), source, path, std.time.timestamp());
    try u.writeJson(path, .{
        .errorName = @errorName(err),
        .code = info.code,
        .category = info.category,
        .summary = info.summary,
        .detail = info.detail,
        .recoverable = info.recoverable,
        .logPath = info.logPath,
        .occurredAt = info.occurredAt,
    });
}

test "device and decoder startup faults keep their code and differ from hook activation" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const out = try u.join(&.{ root, "observed" });
    defer a.free(out);
    const path = try u.join(&.{ out, "start-error.json" });
    defer a.free(path);
    var arena = std.heap.ArenaAllocator.init(a);
    defer arena.deinit();
    const cases = [_]struct { err: anyerror, category: []const u8 }{
        .{ .err = error.AsioSampleRateUnsupported, .category = "device_unavailable" },
        .{ .err = error.WasapiUnsupportedFormat, .category = "device_unavailable" },
        .{ .err = error.BinauralInitializationFailed, .category = "launch_failed" },
        .{ .err = error.InvalidBinauralConfig, .category = "config_invalid" },
        .{ .err = error.LsacFilterInvalid, .category = "config_invalid" },
        .{ .err = error.LsacFilterUnavailable, .category = "config_invalid" },
        .{ .err = error.AccessDenied, .category = "hook_activation" },
    };
    for (cases) |case| {
        try reportStartupFailure(out, case.err, if (case.err == error.AccessDenied) .hook else .setup);
        const fault = (try fault_mod.readSessionFault(arena.allocator(), root, root)).?;
        try std.testing.expectEqualStrings(@errorName(case.err), fault.code);
        try std.testing.expectEqualStrings(case.category, fault.category);
        try std.testing.expectEqualStrings(path, fault.logPath);
        try std.testing.expect(fault.occurredAt > 0);
        var json = try u.load(path);
        defer json.deinit();
        try std.testing.expectEqualStrings(fault.code, try u.string(u.field(json.value, "errorName")));
    }
}

fn publishReady(out: []const u8, event: c.HANDLE) !void {
    if (event) |handle| {
        if (c.SetEvent(handle) == 0) return error.ReadyEventSignal;
        return;
    }
    // Diagnostic host invocations without an orchestrator use the file marker.
    const path = try u.join(&.{ out, "ready.txt" });
    defer a.free(path);
    try u.write(path, "ready");
}

/// Only immutable session metadata is borrowed in the control loop. The
/// bridge can replace output_processing.Config concurrently until its join.
const AsioReport = struct {
    device_layout: []const u8,
    renderer: []const u8,
    renderer_mode: ?[]const u8,
    renderer_delay: u32,
    order: []const u8,
    labels: []const []const u8,
    sources: []const u32,
    physical: []const u32,
    source: usize,
    requested: f64,
    clock_sync: bool,
    prebuffer: u32,
    drain_timeout: u32,

    const Final = struct { processing: *const output_processing.Config, detail: []const u8 };

    fn write(self: *const AsioReport, path: []const u8, status: output_stream.Status, final: ?Final) !void {
        const channels = self.labels.len;
        const clock = status.deviceClock(self.requested, std.time.Instant.now() catch null);
        const source_frames = status.received_frames + status.dsp_tail_frames;
        const lookahead = if (clock.rate != null) status.resampler_lookahead else null;
        const timing = if (final) |last| last.processing.timing() else null;
        const payload = .{
            .outputBackend = "asio",
            .outputLayout = self.device_layout,
            .outputChannels = channels,
            .renderer = self.renderer,
            .rendererMode = self.renderer_mode,
            .rendererDelayFrames = self.renderer_delay,
            .state = @tagName(status.state),
            .sourceStream = self.source,
            .sourceSampleRate = output_stream.source_rate,
            .configuredDeviceSampleRate = self.requested,
            .requestedDeviceSampleRate = self.requested,
            .deviceRatePolicy = "exact",
            .deviceRateMismatch = clock.mismatch,
            .deviceSampleRate = clock.rate,
            .deviceBufferFrames = clock.buffer_frames,
            .deviceBufferMs = clock.buffer_ms,
            .resamplerLookaheadSourceFrames = lookahead,
            .resamplerLookaheadMs = if (lookahead) |frames| output_stream.sourceSeconds(frames) * 1000 else null,
            .receivedFrames = status.received_frames,
            .sourceFrames = source_frames,
            .sourceSeconds = output_stream.sourceSeconds(source_frames),
            .writtenFrames = status.written_frames,
            .writtenSeconds = status.written_seconds,
            .outputOrder = self.order,
            .outputChannelLabels = self.labels,
            .sourceChannelIndices = self.sources,
            .physicalChannelIndices = self.physical,
            .outputHandoff = .{
                .mode = "rust-pool-lease",
                .pcmCopiesBeforeAsioSubmit = @as(u32, 0),
                .poolBlocksReceived = status.pool_blocks_received,
                .poolBlocksReleased = status.pool_blocks_released,
                .dspTailFrames = status.dsp_tail_frames,
            },
            .outputProcessing = if (final) |last| .{
                .bypass = last.processing.bypass,
                .effectiveBypass = last.processing.bypass or last.processing.neutral(),
                .placement = "rust-output-pool",
                .master = last.processing.master,
                .trim = last.processing.trim[0..channels],
                .delayFrames = last.processing.delay_frames[0..channels],
                .limiter = .{
                    .enabled = last.processing.limiter,
                    .ceiling = last.processing.ceiling,
                    .releaseMs = last.processing.release_ms,
                    .lookaheadFrames = last.processing.lookahead_frames,
                },
            } else null,
            .playbackPolicy = .{
                .lifetime = "session",
                .noInput = "silence",
                .clockSync = self.clock_sync,
                .prebufferFrames = self.prebuffer,
                .startupTimeoutMs = @as(u32, 0),
                .rebufferTimeoutMs = @as(u32, 0),
                .maxRebuffers = @as(u32, 0),
                .drainTimeoutMs = self.drain_timeout,
            },
            .submittedFrames = status.submitted_frames,
            .callbacks = status.callbacks,
            .starvationFrames = status.starvation_frames,
            .rebuffers = status.rebuffers,
            .bufferedSourceFrames = status.buffered_source_frames,
            .sourceFrame = status.source_frame,
            .calibrationMaxFrames = if (timing) |t| t.calibration_max_frames else null,
            .lookaheadFrames = if (timing) |t| t.lookahead_frames else null,
            .prebufferFrames = status.prebuffer_frames,
            .rebufferWaitNs = status.rebuffer_wait_ns,
            .errorDetail = if (final) |last| last.detail else null,
            .failure = if (status.failure) |err| @errorName(err) else null,
        };
        if (final != null) {
            try u.writeJson(path, payload);
        } else {
            try u.writeJsonNoSync(path, payload);
        }
    }
};

fn finishBoundAsio(pipeline: anytype, session: anytype, can_retry: bool) bool {
    if (!teardown.ensurePipelineFinished(
        pipeline,
        can_retry,
        teardown.default_finish_timeout_ms,
        teardown.default_finish_poll_ms,
        tickMs,
        sleepMs,
    )) {
        std.debug.print("host teardown fault: asio pipeline did not finish within {d}ms; retaining session context\n", .{teardown.default_finish_timeout_ms});
        return false;
    }
    session.finish();
    return true;
}

/// Own the session through startup. A bound pipeline can call publishPool
/// during finish even if the first input block never arrived.
fn bindAsioSession(pipeline: anytype, session: anytype, processing: ?@import("desktop_playback.zig").OutputProcessing, labels: []const []const u8) !void {
    errdefer if (finishBoundAsio(pipeline, session, true)) session.destroy();
    try pipeline.bindOutput(session.stream);
    if (processing) |op| if (op.convolution) |conv| {
        if (conv.enabled and conv.hasAnyFile()) _ = try pipeline.setOutputConvolution(conv, labels);
    };
}

/// The pose and telemetry workers can each borrow a fixed PCM renderer.
/// Both must join before native finish, even if the second spawn fails.
fn stopBridgeAndPcm(bridge: anytype, thread: *?std.Thread, pcm: anytype) void {
    bridge.tracking.stop();
    if (thread.*) |worker| {
        bridge.stop.store(true, .release);
        worker.join();
        thread.* = null;
        if (pcm.*) |*session| session.stopAndFinish();
    }
    if (@hasField(@TypeOf(bridge.*), "committed_hptf_snapshot")) {
        if (bridge.committed_hptf_snapshot) |snapshot| {
            if (bridge.dspPipelines[0]) |pipeline| pipeline.hptfSnapshotDestroy(snapshot);
            bridge.committed_hptf_snapshot = null;
        }
    }
}

pub fn run(args: []const []const u8, root: []const u8) !void {
    var starting: ?[]const u8 = null;
    runSession(args, root, &starting) catch |err| {
        if (starting) |out| reportStartupFailure(out, err, .setup) catch {};
        return err;
    };
}

fn runSession(args: []const []const u8, root: []const u8, starting: *?[]const u8) !void {
    const out = u.option(args, "--out") orelse return error.OutputRequired;
    const pid = try std.fmt.parseInt(u32, u.option(args, "--pid") orelse return error.PidRequired, 10);
    const owner = try std.fmt.parseInt(u32, u.option(args, "--owner-pid") orelse return error.OwnerRequired, 10);
    const stopFile = u.option(args, "--stop-file") orelse return error.StopFileRequired;
    const fixture = u.flag(args, "--fixture");
    const created = if (fixture) (try u.processIdentity(pid)) orelse return error.TargetExited else try u.checkTarget(pid);
    if (try u.processIdentity(owner) == null) return error.OwnerExited;
    const ready_event: c.HANDLE = if (u.option(args, "--ready-event")) |name| blk: {
        const wide = try u.wide(name);
        defer a.free(wide);
        break :blk c.OpenEventW(c.EVENT_MODIFY_STATE, c.FALSE, wide.ptr) orelse return error.ReadyEventOpen;
    } else null;
    defer if (ready_event) |event| {
        _ = c.CloseHandle(event);
    };
    if (u.exists(out)) return error.OutputExists;
    try std.fs.cwd().makePath(out);
    // Publish failures only in a newly created session directory and only
    // before the orchestrator has observed a ready endpoint.
    starting.* = out;
    // The scheduler owns setup only; all audio submission stays inside native DLLs.
    if (c.SetEnvironmentVariableW((try u.wide("NSP_RENDER_MMCSS")).ptr, (try u.wide("1")).ptr) == 0) return error.RendererMmcssEnvironment;
    const Playback = @import("desktop_playback.zig").Config;
    var desktop: ?std.json.Parsed(Playback) = null;
    defer if (desktop) |*parsed| parsed.deinit();
    if (u.option(args, "--playback-config")) |path| {
        const bytes = try u.read(path);
        defer a.free(bytes);
        desktop = try @import("desktop_playback.zig").parseConfined(a, bytes, root);
        if (u.flag(args, "--record-pcm") or u.flag(args, "--archive-telemetry")) return error.DuplicatePlaybackConfiguration;
        for ([_][]const u8{ "--output-layout", "--renderer", "--renderer-mode", "--render-bridge-dll", "--lira-renderer-dll", "--spatial-renderer-dll", "--asio-driver", "--asio-dll", "--asio-stream", "--asio-channel-order" }) |key| {
            if (u.option(args, key) != null) return error.DuplicatePlaybackConfiguration;
        }
    }
    const output_layout = if (desktop) |settings| (try settings.value.preset()).id else u.option(args, "--output-layout") orelse "7.1.4";
    const preset = @import("layout_presets.zig").get(output_layout) orelse return error.UnsupportedOutputLayout;
    const headphones = if (desktop) |settings| settings.value.binauralEnabled() else false;
    const device_layout = if (desktop) |settings| settings.value.deviceLayout() else output_layout;
    const recording_name = pcmRecordingName(headphones);
    const stereo = [_][]const u8{ "L", "R" };
    const render_labels: []const []const u8 = if (headphones) &stereo else preset.labels;
    const output_channels = render_labels.len;
    const recording = if (desktop) |settings| settings.value.recording else @import("desktop_playback.zig").Recording{ .pcm = u.flag(args, "--record-pcm"), .telemetrySnapshots = u.flag(args, "--archive-telemetry") };
    const dll = if (desktop) |settings| try a.dupe(u8, settings.value.bridgeDll) else if (u.option(args, "--render-bridge-dll")) |path| try a.dupe(u8, path) else try u.join(&.{ root, n.default_render_bridge });
    defer a.free(dll);
    var filter_guard: ?std.fs.File = null;
    defer if (filter_guard) |file| file.close();
    if (desktop) |settings| {
        try settings.value.validateSpatialFormat(u.option(args, "--active-spatial-format"));
        try settings.value.validateRuntime();
        if (settings.value.filterFile()) |path| filter_guard = try @import("lsac_filter.zig").openChecked(path);
    }
    const unified = if (desktop) |settings| std.mem.eql(u8, settings.value.sourcePolicy, "unified") else false;
    var pipeline_storage: [4]n.Pipeline = undefined;
    const pipelines = pipeline_storage[0..if (unified) @as(usize, 1) else 4];
    var initialized_pipelines: usize = 0;
    var capture_may_have_started = false;
    var producer_stopped = false;
    errdefer if (!capture_may_have_started) {
        for (pipelines[0..initialized_pipelines]) |*pipeline| pipeline.close();
    };
    const requested_renderer = if (desktop) |settings| settings.value.renderer else u.option(args, "--renderer") orelse "roar";
    const selection = try @import("desktop_playback.zig").select(if (std.mem.eql(u8, requested_renderer, "spatial")) "lira" else requested_renderer, if (desktop) |settings| settings.value.mode else u.option(args, "--renderer-mode"));
    const renderer = selection.backend;
    if (!headphones and std.mem.eql(u8, renderer, "binaural")) return error.BinauralRequiresDesktopConfig;
    const lira_dll = if (desktop != null and std.mem.eql(u8, renderer, "lira")) desktop.?.value.rendererDll else if (std.mem.eql(u8, renderer, "lira")) u.option(args, "--lira-renderer-dll") orelse u.option(args, "--spatial-renderer-dll") orelse return error.LiraRendererDllRequired else null;
    if (lira_dll != null and (u.option(args, "--position-mode") != null or u.option(args, "--position-reference") != null)) return error.OlrOptionsWithLiraBackend;
    const mapping = if (desktop) |settings| settings.value.positionMapping else null;
    if (mapping != null and (u.option(args, "--position-mode") != null or u.option(args, "--position-reference") != null)) return error.DuplicatePositionConfiguration;
    const position_mode = if (mapping) |value| value.mode else u.option(args, "--position-mode") orelse "scaled";
    if (!std.mem.eql(u8, position_mode, "direction") and !std.mem.eql(u8, position_mode, "scaled")) return error.InvalidPositionMode;
    const radius_scaled = std.mem.eql(u8, position_mode, "scaled");
    const radius_reference = if (mapping) |value| value.reference else if (u.option(args, "--position-reference")) |v| try std.fmt.parseFloat(f64, v) else 1.0;
    if (!std.math.isFinite(radius_reference) or radius_reference <= 0) return error.InvalidPositionReference;
    if (!radius_scaled and radius_reference != 1.0) return error.ReferenceRequiresScaledMode;
    const first = try u.fmt("{s}/stream-0", .{out});
    defer a.free(first);
    try std.fs.cwd().makePath(first);
    const firstPath = try u.join(&.{ first, recording_name });
    defer a.free(firstPath);
    const notebook_file = if (desktop) |settings| settings.value.filterFile() else null;
    const notebook_bass = if (desktop) |settings| settings.value.virtualBass() else null;
    pipelines[0] = if (headphones) try n.Pipeline.initBinaural(dll, firstPath, 64, desktop.?.value, recording.pcm) else if (unified) try n.Pipeline.initUnified(dll, firstPath, radius_scaled, radius_reference, desktop.?.value) else if (notebook_file) |file| try n.Pipeline.initNotebookLive(dll, firstPath, 128, radius_scaled, radius_reference, file, recording.pcm, notebook_bass, lira_dll) else try n.Pipeline.initLive(dll, firstPath, 64, radius_scaled, radius_reference, lira_dll, preset.code, recording.pcm);
    initialized_pipelines = 1;
    const python = try module_guard.resolvePythonArg(a, u.option(args, "--python"));
    defer a.free(python);
    var telemetry = try Telemetry.start(root, python, u.option(args, "--telemetry-port") orelse "8866", u.option(args, "--origin") orelse "http://127.0.0.1:8865", device_layout, out);
    defer telemetry.close();
    const infoPath = try u.join(&.{ out, "telemetry-service.json" });
    defer a.free(infoPath);
    try u.write(infoPath, telemetry.info);
    for (1..pipelines.len) |i| {
        const directory = try u.fmt("{s}/stream-{d}", .{ out, i });
        defer a.free(directory);
        try std.fs.cwd().makePath(directory);
        const path = try u.join(&.{ directory, recording_name });
        defer a.free(path);
        pipelines[i] = if (headphones) try n.Pipeline.initBinaural(dll, path, 8, desktop.?.value, recording.pcm) else if (notebook_file) |file| try n.Pipeline.initNotebookLive(dll, path, 32, radius_scaled, radius_reference, file, recording.pcm, notebook_bass, lira_dll) else try n.Pipeline.initLive(dll, path, 8, radius_scaled, radius_reference, lira_dll, preset.code, recording.pcm);
        initialized_pipelines += 1;
    }
    const pcm_settings = if (desktop) |settings| settings.value.pcmCapture else null;
    var pcm: ?PcmSession = null;
    if (pcm_settings) |settings| {
        if (settings.enabled) {
            if (@import("pcm_capture.zig").Session.init(settings, desktop.?.value, pid, out, radius_scaled, radius_reference, lira_dll, preset.code, if (unified) &pipelines[0] else null)) |session| {
                pcm = session;
            } else |err| {
                reportPcmUnavailable(out, err) catch {};
                if (settings.routeToOutput or settings.stereoGainDb != 0) return err;
            }
        }
    }
    defer if (pcm) |*session| session.deinit();
    if (filter_guard) |file| {
        file.close();
        filter_guard = null;
    }
    // Explicit opt-in, fixed selected source; no automatic switching/merging.
    var audio: ?*playback.Session = null;
    var audio_source: usize = 0;
    var audio_order: []const u8 = "olr";
    var audio_sources = @import("output_layout.zig").identity;
    var audio_physical = audio_sources;
    var audio_labels: [16][]const u8 = [_][]const u8{""} ** 16;
    @memcpy(audio_labels[0..output_channels], render_labels);
    var audio_config: ?asio.Backend.Config = null;
    const asio_report = try u.join(&.{ out, "asio-output.json" });
    defer a.free(asio_report);
    var audio_report: ?AsioReport = null;
    const aoip_path = u.option(args, "--aoip-config");
    const aoip_profile = if (desktop) |settings| (if (std.mem.eql(u8, settings.value.outputBackend, "aoip")) settings.value.aoip else null) else null;
    const aoip_enabled = aoip_path != null or aoip_profile != null;
    const wasapi_profile = if (desktop) |settings| (if (std.mem.eql(u8, settings.value.outputBackend, "wasapi")) settings.value.wasapi else null) else null;
    var wasapi: ?wasapi_control.Session = null;
    const wasapi_source: usize = if (wasapi_profile != null) @intCast(desktop.?.value.sourceStream) else 0;
    if (wasapi_source >= pipelines.len) return error.InvalidWasapiStream;
    const wasapi_pipeline = if (wasapi_profile != null and pcm_settings != null and pcm_settings.?.enabled and pcm_settings.?.routeToOutput) blk: {
        if (pcm) |*session| {
            if (session.pipeline) |*pipeline| break :blk pipeline;
        }
        return error.NoDspPipelineAvailable;
    } else &pipelines[wasapi_source];
    const wasapi_report = try u.join(&.{ out, "wasapi-output.json" });
    defer a.free(wasapi_report);
    if (wasapi_profile != null) {
        if (aoip_enabled) return error.DuplicateOutputBackend;
        for ([_][]const u8{ "--asio-driver", "--asio-dll", "--asio-stream", "--asio-channel-order" }) |key| {
            if (u.option(args, key) != null) return error.DuplicateOutputBackend;
        }
        wasapi = try wasapi_control.Session.init(&desktop.?.value);
        wasapi.?.bind(&wasapi_pipeline.lib, wasapi_pipeline.handle, desktop.?.value.processingConfig(), desktop.?.value.loudness()) catch |err| {
            wasapi.?.deinit();
            wasapi = null;
            return err;
        };
    }
    defer if (wasapi) |*session| {
        const pcm_routed = pcm_settings != null and pcm_settings.?.enabled and pcm_settings.?.routeToOutput;
        const can_retry = if (pcm_routed)
            (!capture_may_have_started or (pcm != null and pcm.?.stopped))
        else
            (!capture_may_have_started or producer_stopped);
        if (teardown.ensurePipelineFinished(
            wasapi_pipeline,
            can_retry,
            teardown.default_finish_timeout_ms,
            teardown.default_finish_poll_ms,
            tickMs,
            sleepMs,
        )) {
            session.drain() catch {};
            session.report(wasapi_report, wasapi_profile.?.endpointId, @intCast(wasapi_source)) catch {};
            session.deinit();
        } else {
            std.debug.print("host teardown fault: wasapi pipeline did not finish within {d}ms; retaining session context\n", .{teardown.default_finish_timeout_ms});
        }
    };
    var aoip_source: ?usize = null;
    var aoip_selected: ?usize = null;
    const aoip_automatic = if (desktop) |settings| std.mem.eql(u8, settings.value.sourcePolicy, "active") else false;
    var outputRoute: ?@import("output_route.zig").Route = null;
    defer if (outputRoute) |*route| route.deinit();
    if (aoip_enabled) {
        if (aoip_path != null and aoip_profile != null) return error.DuplicateOutputBackend;
        for ([_][]const u8{ "--asio-driver", "--asio-dll", "--asio-stream", "--asio-channel-order" }) |key| {
            if (u.option(args, key) != null) return error.DuplicateOutputBackend;
        }
        const source = if (u.option(args, "--aoip-stream")) |v| try std.fmt.parseInt(usize, v, 10) else if (desktop) |settings| @as(usize, settings.value.sourceStream) else 0;
        if (source >= pipelines.len) return error.InvalidAoipStream;
        const json = if (aoip_path) |path| try u.read(path) else try u.json(aoip_profile.?);
        defer a.free(json);
        const processing = if (desktop) |settings| settings.value.processingConfig() else @import("output_processing.zig").Config{ .channels = @intCast(output_channels) };
        const network = try @import("aoip_config.zig").parse(a, json);
        outputRoute = try @import("output_route.zig").Route.init(dll, network, @intCast(output_channels));
        for (pipelines, 0..) |*pipeline, i| {
            try pipeline.bindAoipRoute(processing, outputRoute.?.handle, @intCast(i));
            if (desktop) |settings| {
                if (settings.value.outputProcessing) |op| {
                    if (op.convolution) |conv| {
                        if (conv.enabled and conv.hasAnyFile()) {
                            _ = try pipeline.setOutputConvolution(conv, render_labels);
                        }
                    }
                }
            }
        }
        if (!aoip_automatic) {
            try outputRoute.?.select(source);
            aoip_selected = source;
        }
        aoip_source = 0; // all source slots share the same network fault status.
    }
    if (if (aoip_enabled or wasapi_profile != null) @as(?[]const u8, null) else if (desktop) |settings| @as(?[]const u8, settings.value.driver) else u.option(args, "--asio-driver")) |driver| {
        const device_dll = if (desktop) |settings| settings.value.asioDll else u.option(args, "--asio-dll") orelse return error.AsioDllRequired;
        var config = try asio.Backend.Config.init(device_dll, driver);
        audio_order = if (desktop) |settings| settings.value.channelOrder else u.option(args, "--asio-channel-order") orelse "olr";
        if (desktop) |settings| {
            try settings.value.applyOutput(&config);
            @memcpy(audio_sources[0..output_channels], try settings.value.sources());
            @memcpy(audio_physical[0..output_channels], try settings.value.physical());
            audio_labels = try settings.value.labels();
        } else {
            const options = @import("desktop_playback.zig").Config{ .bridgeDll = dll, .asioDll = device_dll, .driver = driver, .outputLayout = output_layout, .channelOrder = audio_order };
            try options.applyOutput(&config);
            @memcpy(audio_sources[0..output_channels], try options.sources());
            audio_labels = try options.labels();
        }
        if (u.flag(args, "--asio-fixed-clock")) config.clock_sync = false;
        if (u.option(args, "--asio-startup-timeout-ms")) |v| config.startup_timeout_ms = try std.fmt.parseInt(u32, v, 10);
        const source = if (desktop) |settings| @as(usize, settings.value.sourceStream) else if (u.option(args, "--asio-stream")) |v| try std.fmt.parseInt(usize, v, 10) else 0;
        if (source >= pipelines.len) return error.InvalidAsioStream;
        audio_source = source;
        config.binaural = headphones;
        config.low_latency_jit = headphones and config.sample_rate == 48000 and (if (desktop) |settings|
            if (settings.value.binaural) |b| b.lowLatencyMode == .jit and b.headTracking.enabled else false
        else
            false);
        audio_config = config;
        audio_report = .{
            .device_layout = device_layout,
            .renderer = renderer,
            .renderer_mode = selection.mode,
            .renderer_delay = rendererDelayFrames(headphones, lira_dll != null),
            .order = audio_order,
            .labels = audio_labels[0..output_channels],
            .sources = audio_sources[0..output_channels],
            .physical = audio_physical[0..output_channels],
            .source = source,
            .requested = config.sample_rate,
            .clock_sync = config.clock_sync,
            .prebuffer = config.prebuffer_frames,
            .drain_timeout = config.drain_timeout_ms,
        };
        const session = try playback.Session.create(a, config);
        try bindAsioSession(&pipelines[source], session, if (desktop) |settings| settings.value.outputProcessing else null, render_labels);
        audio = session;
    }
    defer if (audio) |session| {
        const can_retry = !capture_may_have_started or producer_stopped;
        if (finishBoundAsio(&pipelines[audio_source], session, can_retry)) {
            // The bridge is joined, so the last committed DSP settings are
            // stable and the worker has finished collecting driver errors.
            audio_report.?.write(asio_report, session.stream.snapshot(), .{
                .processing = &audio_config.?.processing,
                .detail = std.mem.sliceTo(&session.detail, 0),
            }) catch {};
            session.destroy();
        }
    };
    // On early unwind stop PCM ingress before either output guard joins a
    // shared renderer. The bridge, if started, is joined by its later defer.
    defer if (pcm) |*session| session.stopAndFinish();
    if (headphones and wasapi_profile != null) {
        if (desktop.?.value.outputProcessing) |op| if (op.convolution) |conv| {
            if (conv.enabled and conv.hasAnyFile()) _ = try wasapi_pipeline.setOutputConvolution(conv, render_labels);
        };
    }
    const auto_primary = unified and (desktop.?.value.unifiedPrimaryPolicy == .objectCount or
        u.flag(args, "--experimental-auto-primary"));
    var receiver = try n.Receiver.init(root, pid, pipelines, u.flag(args, "--full-timing"), unified, auto_primary, recording.rawStreamStats);
    errdefer if (!capture_may_have_started) {
        // Hook has not started, so no producer can publish into this mapping.
        // Join the receiver before releasing its borrowed pipeline handles.
        while (receiver.finishFn(receiver.handle, null, 0) == 0) c.Sleep(5);
        while (true) {
            receiver.close() catch {
                c.Sleep(5);
                continue;
            };
            break;
        }
    };
    const snapshot = if (auto_primary) try u.symbol(
        *const fn (?*const anyopaque, u32, *u32, *u64) callconv(.C) c_int,
        &receiver.lib,
        "nsp_receiver_route_snapshot",
    ) else null;
    const set_primary = if (auto_primary) try u.symbol(
        *const fn (?*anyopaque, i32) callconv(.C) c_int,
        &pipelines[0].lib,
        "nsp_pipeline_request_primary_lane",
    ) else null;
    var election = primary_election.Election.init(.{});
    var candidates: [8]primary_election.Candidate = undefined;
    var last_capture = [_]u64{0} ** candidates.len;
    for (&candidates, 0..) |*candidate, slot| candidate.* = .{
        .pipeline = slot,
        .dynamic_objects = 0,
        .last_progress_ms = 0,
        .eligible = false,
    };
    // PCM ingress begins only after every output callback has been configured.
    if (pcm) |*session| {
        session.startIngress() catch |err| {
            reportPcmUnavailable(out, err) catch {};
            if (pcm_settings.?.routeToOutput or pcm_settings.?.stereoGainDb != 0) return err;
            session.stopAndFinish();
        };
    }
    // Resolve the current layout before checking the live Hook baseline.
    if (!fixture) n.refreshProfile(root, python);
    var hook = try n.Hook.init(root, out, pid, owner, created, fixture);
    defer {
        hook.deinit();
        u.remove(hook.path);
        a.free(hook.path);
    }
    if (!fixture) {
        const legacy = try u.checkModules(pid);
        var baseline = try hook.call("baseline");
        defer baseline.deinit();
        if (!u.yes(u.field(baseline.value, "baselineVerified"))) return error.BaselineNotVerified;
        hook.config.legacy_stopped = @intFromBool(legacy);
    }
    const capture = try u.join(&.{ root, "build/capture-scheduler-mmcss/nsp_native_capture.dll" });
    defer a.free(capture);
    const send = try u.join(&.{ root, "build/native-send/nsp_native_send.dll" });
    defer a.free(send);
    try n.Hook.text(&hook.config.capture, capture);
    try n.Hook.text(&hook.config.send, send);
    try n.Hook.text(&hook.config.mapping, receiver.mapping);
    try n.Hook.text(&hook.config.event, receiver.event);
    const host_pid = c.GetCurrentProcessId();
    const host_created: ?u64 = u.processIdentity(host_pid) catch null;
    const marker = try u.join(&.{ out, "hook-session.json" });
    defer a.free(marker);
    try u.writeJson(marker, .{ .pid = pid, .created = created, .ownerPid = owner, .hostPid = host_pid, .hostCreated = host_created, .hookGeneration = 2, .scheduler = "zig" });
    var bridge = Bridge{ .pipelines = pipelines, .receiver = &receiver, .telemetry = &telemetry, .out = out, .unified = unified, .unified_slot_profile = if (unified) @tagName(desktop.?.value.unifiedSlotProfile) else null, .unified_primary_policy = if (unified) (if (auto_primary) "objectCount" else "legacy") else null, .renderer_layout = output_layout, .device_layout = device_layout, .lsac_enabled = notebook_file != null, .startup_binaural = if (headphones) desktop.?.value.binaural orelse binaural.Settings{} else null, .startup_headphone_calibration = if (desktop) |settings| if (settings.value.outputProcessing) |processing| processing.headphoneCalibration orelse .{} else .{} else .{}, .audioRoute = if (outputRoute) |*route| route else null, .audioAutomatic = aoip_automatic, .audioSelected = aoip_selected, .dspBypassed = if (desktop) |settings| settings.value.processingConfig().bypass else false };
    if (desktop) |settings| {
        const dsp_target = try settings.value.liveDspTarget();
        bridge.dspLabels = dsp_target.labels;
        bridge.dspChannels = dsp_target.channels;
    } else {
        @memcpy(bridge.dspLabels[0..output_channels], render_labels);
        bridge.dspChannels = @intCast(output_channels);
    }
    // stopBridgeAndPcm always joins this borrower before closing ingress.
    if (pcm) |*session| {
        if (!session.stopped) bridge.pcm_session = session;
    }
    if (aoip_enabled) {
        for (pipelines, 0..) |*pipeline, i| {
            bridge.dspPipelines[i] = pipeline;
        }
        bridge.dspPipelineCount = pipelines.len;
        bridge.dspConvolutionSupported = true;
        bridge.output_backend = "aoip";
    } else if (wasapi_profile != null) {
        bridge.output_backend = "wasapi";
        bridge.dspPipelines[0] = wasapi_pipeline;
        bridge.dspPipelineCount = 1;
        bridge.dspConvolutionSupported = headphones;
    } else if (audio != null) {
        bridge.output_backend = "asio";
        bridge.asio_dsp = &audio_config.?.processing;
        bridge.dspPipelines[0] = &pipelines[audio_source];
        bridge.dspPipelineCount = 1;
        bridge.dspConvolutionSupported = true;
    }
    var thread: ?std.Thread = null;
    defer stopBridgeAndPcm(&bridge, &thread, &pcm);
    if (bridge.startup_binaural) |params| {
        var startup_wave: ?hptf_loader.HptfWave = null;
        defer if (startup_wave) |*wave| wave.deinit();
        if (bridge.startup_headphone_calibration.source != .bypass) {
            if (bridge.dspPipelineCount == 0) return error.BinauralPipelineMissing;
            const calibration = bridge.startup_headphone_calibration;
            const fir_path = calibration.firFile orelse return error.HptfFirRequired;
            for (bridge.dspPipelines[0..bridge.dspPipelineCount]) |maybe_pipeline| {
                const pipeline = maybe_pipeline orelse return error.BinauralPipelineMissing;
                const capabilities = pipeline.binauralCapabilities() catch 0;
                if ((capabilities & (@as(u32, 1) << 8)) == 0) return error.HptfUnsupported;
            }
            startup_wave = try hptf_loader.loadWavSecure(a, fir_path, calibration.digest);
        }
        var extension_values: [4][5]u32 = undefined;
        var extension_entries: [4][5]binaural.TlvEntry = undefined;
        var extension_counts: [4]usize = [_]usize{0} ** 4;
        var extension_prepared: [4]?*anyopaque = [_]?*anyopaque{null} ** 4;
        for (bridge.dspPipelines[0..bridge.dspPipelineCount], 0..) |maybe_pipeline, index| {
            const pipeline = maybe_pipeline orelse return error.BinauralPipelineMissing;
            const capabilities = pipeline.binauralCapabilities() catch 0;
            if ((capabilities & (@as(u32, 1) << 12)) == 0 and (params.drrFrComp != 0 or params.preferenceTiltDbPerOct != 0)) {
                for (extension_prepared[0..index], 0..) |prepared, previous| if (prepared) |value| bridge.dspPipelines[previous].?.discardBinauralExtension(value);
                return error.BinauralExtensionUnavailable;
            }
            extension_counts[index] = try binaural.buildStartupExtensionEntries(params, bridge.startup_headphone_calibration, capabilities, extension_values[index][0..], extension_entries[index][0..]);
            if (extension_counts[index] != 0) {
                extension_prepared[index] = pipeline.prepareBinauralExtension(extension_entries[index][0..extension_counts[index]]) catch |err| {
                    for (extension_prepared[0..index], 0..) |prepared, previous| if (prepared) |value| bridge.dspPipelines[previous].?.discardBinauralExtension(value);
                    return err;
                };
            }
        }
        for (bridge.dspPipelines[0..bridge.dspPipelineCount], 0..) |maybe_pipeline, index| {
            if (extension_prepared[index]) |prepared| {
                const pipeline = maybe_pipeline.?;
                pipeline.commitBinauralExtension(prepared) catch |err| {
                    for (extension_prepared[index + 1 .. bridge.dspPipelineCount], index + 1..) |remaining, next| if (remaining) |value| bridge.dspPipelines[next].?.discardBinauralExtension(value);
                    return err;
                };
                extension_prepared[index] = null;
            }
        }
        bridge.committed_low_latency_mode = params.lowLatencyMode;
        if (bridge.startup_headphone_calibration.source != .bypass) {
            const calibration = bridge.startup_headphone_calibration;
            const wave = startup_wave orelse return error.HptfFirRequired;
            var hptf_snapshot: ?*anyopaque = null;
            try bridge.dspPipelines[0].?.hptfSnapshotCreate(wave.left.ptr, wave.right.ptr, wave.taps, &hptf_snapshot);
            errdefer if (hptf_snapshot) |value| bridge.dspPipelines[0].?.hptfSnapshotDestroy(value);
            var prepared: [4]?*anyopaque = [_]?*anyopaque{null} ** 4;
            var rollback_snapshot: ?*anyopaque = null;
            try bridge.dspPipelines[0].?.hptfSnapshotCreate(null, null, 0, &rollback_snapshot);
            errdefer if (rollback_snapshot) |value| bridge.dspPipelines[0].?.hptfSnapshotDestroy(value);
            var rollback_prepared: [4]?*anyopaque = [_]?*anyopaque{null} ** 4;
            for (bridge.dspPipelines[0..bridge.dspPipelineCount], 0..) |maybe_pipeline, index| {
                const pipeline = maybe_pipeline.?;
                pipeline.hptfSnapshotPrepare(hptf_snapshot.?, &prepared[index]) catch |err| {
                    for (prepared[0..index], 0..) |handle, previous| if (handle) |value| bridge.dspPipelines[previous].?.hptfSnapshotDiscard(value);
                    return err;
                };
                pipeline.hptfSnapshotPrepare(rollback_snapshot.?, &rollback_prepared[index]) catch |err| {
                    for (prepared[0 .. index + 1], 0..) |handle, previous| if (handle) |value| bridge.dspPipelines[previous].?.hptfSnapshotDiscard(value);
                    for (rollback_prepared[0..index], 0..) |handle, previous| if (handle) |value| bridge.dspPipelines[previous].?.hptfSnapshotDiscard(value);
                    return err;
                };
            }
            for (bridge.dspPipelines[0..bridge.dspPipelineCount], 0..) |maybe_pipeline, index| {
                maybe_pipeline.?.hptfSnapshotCommit(prepared[index].?) catch |err| {
                    for (prepared[index + 1 .. bridge.dspPipelineCount], index + 1..) |handle, next| if (handle) |value| bridge.dspPipelines[next].?.hptfSnapshotDiscard(value);
                    for (rollback_prepared[0 .. index + 1], 0..) |*handle, previous| if (handle.*) |value| {
                        bridge.dspPipelines[previous].?.hptfSnapshotCommit(value) catch {};
                        handle.* = null;
                    };
                    for (rollback_prepared[index + 1 .. bridge.dspPipelineCount], index + 1..) |*handle, next| if (handle.*) |value| {
                        bridge.dspPipelines[next].?.hptfSnapshotDiscard(value);
                        handle.* = null;
                    };
                    return err;
                };
                prepared[index] = null;
            }
            for (rollback_prepared[0..bridge.dspPipelineCount], 0..) |*handle, index| if (handle.*) |value| {
                bridge.dspPipelines[index].?.hptfSnapshotDiscard(value);
                handle.* = null;
            };
            bridge.dspPipelines[0].?.hptfSnapshotDestroy(rollback_snapshot.?);
            rollback_snapshot = null;
            bridge.committed_hptf_snapshot = hptf_snapshot;
            bridge.committed_hptf_calibration = Bridge.ownCalibration(calibration);
        }
        if (params.headTracking.enabled) {
            for (pipelines) |*pipeline| try bridge.tracking.attach(&pipeline.lib, pipeline.handle);
            // In unified mode PCM shares pipelines[0]. Only a separately
            // owned, active PCM path needs an additional pose publication.
            if (bridge.pcm_session) |session| {
                if (session.pipeline) |*pipeline| try bridge.tracking.attach(&pipeline.lib, pipeline.handle);
            }
            try bridge.tracking.start(params.headTracking);
        }
    }
    thread = try std.Thread.spawn(.{}, Bridge.run, .{&bridge});
    var recorder = Recorder{ .telemetry = &telemetry, .out = out };
    var recordThread: ?std.Thread = if (recording.telemetrySnapshots) try std.Thread.spawn(.{}, Recorder.run, .{&recorder}) else null;
    defer teardown.joinRecordThread(&recorder, &recordThread);
    // Establish cleanup before the first Hook activation attempt, including timeouts.
    capture_may_have_started = true;
    var activation = hook.call("start") catch |err| {
        reportStartupFailure(out, err, .hook) catch {};
        starting.* = null;
        try shutdown(&hook, &receiver, pipelines, &bridge, &thread, &pcm, &recorder, &recordThread, out, &producer_stopped);
        return err;
    };
    activation.deinit();
    publishReady(out, ready_event) catch |err| {
        try shutdown(&hook, &receiver, pipelines, &bridge, &thread, &pcm, &recorder, &recordThread, out, &producer_stopped);
        return err;
    };
    starting.* = null;
    const deadline = if (u.option(args, "--duration-ms")) |v| c.GetTickCount64() + try std.fmt.parseInt(u64, v, 10) else std.math.maxInt(u64);
    var nextCheck: u64 = 0;
    var reportedAoipFault: u32 = 0;
    var asio_throttle = ReportThrottle(AsioReportKey, AsioReportKey.eql){};
    var wasapi_throttle = ReportThrottle(WasapiReportKey, WasapiReportKey.eql){};
    var pcm_throttle = ReportThrottle(u32, eqlU32){};
    while (c.GetTickCount64() < deadline and !u.exists(stopFile)) {
        const loop_now = c.GetTickCount64();
        if (aoip_source) |source| {
            const fault = try pipelines[source].aoipFault();
            if (fault != reportedAoipFault) {
                const path = try u.join(&.{ out, "aoip-output-fault.json" });
                defer a.free(path);
                if (fault != 0) {
                    var fault_arena = std.heap.ArenaAllocator.init(a);
                    defer fault_arena.deinit();
                    const info = try fault_mod.classifyAoipFault(fault_arena.allocator(), fault, path, std.time.timestamp());
                    try u.writeJson(path, .{
                        .fault = fault,
                        .captureAction = "unchanged",
                        .code = info.code,
                        .category = info.category,
                        .summary = info.summary,
                        .detail = info.detail,
                        .recoverable = info.recoverable,
                        .logPath = info.logPath,
                        .occurredAt = info.occurredAt,
                    });
                } else {
                    try u.writeJson(path, .{ .fault = fault, .captureAction = "unchanged" });
                }
                reportedAoipFault = fault;
            }
        }
        if (audio) |session| {
            const status = session.stream.snapshot();
            const key = AsioReportKey.fromStatus(status);
            if (asio_throttle.shouldReport(loop_now, key)) {
                if (audio_report.?.write(asio_report, status, null)) |_| {
                    asio_throttle.record(loop_now, key);
                } else |_| {}
            }
            if (status.failure != null) break;
        }
        if (wasapi) |*session| {
            session.pollVolume();
            const state = session.stateName();
            session.pollSpatial(state);
            const key = WasapiReportKey{ .state = state, .attenuation = session.hardwareAttenuation(), .spatial_audio = session.spatial_audio };
            if (wasapi_throttle.shouldReport(loop_now, key)) {
                if (session.report(wasapi_report, wasapi_profile.?.endpointId, @intCast(wasapi_source))) |_| {
                    wasapi_throttle.record(loop_now, key);
                } else |_| {}
            }
            if (session.failed()) break;
        }
        if (pcm) |*session| {
            session.syncSources() catch {};
            const mask = session.attachedSourceMask();
            if (pcm_throttle.shouldReport(loop_now, mask)) {
                if (session.report(out, pcm_settings.?)) |_| {
                    pcm_throttle.record(loop_now, mask);
                } else |_| {}
            }
        }
        if (receiver.failed(receiver.handle) != 0) break;
        if (snapshot) |read| {
            const now = c.GetTickCount64();
            for (&candidates, 0..) |*candidate, slot| {
                var count: u32 = 0;
                var capture_ns: u64 = 0;
                if (read(receiver.handle, @intCast(slot), &count, &capture_ns) == 1 and capture_ns != last_capture[slot]) {
                    last_capture[slot] = capture_ns;
                    candidate.dynamic_objects = count;
                    candidate.last_progress_ms = now;
                    candidate.eligible = true;
                }
            }
            const decision = election.update(now, &candidates, null);
            if (decision.changed) {
                const lane: i32 = if (decision.selected) |slot| @intCast(slot) else -1;
                if (set_primary.?(pipelines[0].handle, lane) != 0) break;
            }
        }
        if (c.GetTickCount64() >= nextCheck) {
            nextCheck = c.GetTickCount64() + 1000;
            var status = hook.call("status") catch {
                break;
            };
            const checked_at = c.GetTickCount64();
            publishHookStatusProof(out, hook.pid, hook.config.target_created, host_pid, host_created, status.value, checked_at) catch {};
            const active = (u.number(u.field(status.value, "state")) catch 0) == 1;
            status.deinit();
            if (!active) break;
        }
        c.Sleep(100);
    }
    try shutdown(&hook, &receiver, pipelines, &bridge, &thread, &pcm, &recorder, &recordThread, out, &producer_stopped);
    if (wasapi) |*session| {
        try session.drain();
        if (session.failed()) return error.WasapiOutputFailed;
    }
    if (audio) |session| {
        session.finish();
        if (session.stream.snapshot().failure) |failure| {
            if (failure == error.AsioSampleRateUnsupported) return failure;
            return error.AsioOutputFailed;
        }
    }
}
fn publishHookStatusProof(
    out: []const u8,
    pid: u32,
    created: u64,
    host_pid: u32,
    host_created: ?u64,
    status_value: u.Value,
    checked_tick_ms: u64,
) !void {
    const path = try u.join(&.{ out, "hook-status.json" });
    defer a.free(path);
    const state = u.number(u.field(status_value, "state")) catch 0;
    const hook_enabled = u.yes(u.field(status_value, "hookEnabled"));
    const hook_bytes_restored = u.yes(u.field(status_value, "hookBytesRestored"));
    try u.writeJsonNoSync(path, .{
        .pid = pid,
        .created = created,
        .hostPid = host_pid,
        .hostCreated = host_created,
        .state = state,
        .hookEnabled = hook_enabled,
        .hookBytesRestored = hook_bytes_restored,
        .checkedTickMs = checked_tick_ms,
    });
}
fn shutdown(hook: *n.Hook, receiver: *n.Receiver, pipelines: []n.Pipeline, bridge: *Bridge, thread: *?std.Thread, pcm: *?PcmSession, recorder: *Recorder, recordThread: *?std.Thread, out: []const u8, producer_stopped: *bool) !void {
    stopBridgeAndPcm(bridge, thread, pcm);
    // Never free a mapping/renderer until Hook stop and receiver join are proven.
    var first_err: ?anyerror = null;
    var stats: ?std.json.Parsed(u.Value) = null;
    while (stats == null) {
        const identity = u.processIdentity(hook.pid) catch |err| {
            teardown.recordError(&first_err, err);
            break;
        };
        if (identity != hook.config.target_created) break;
        var result = hook.call("stop") catch {
            var inventory = u.modules(hook.pid) catch {
                c.Sleep(1000);
                continue;
            };
            defer inventory.deinit();
            if (!inventory.has("nsp_managed_hook_v2.dll")) break;
            if (hook.config.fixture == 0) {
                var baseline = hook.call("baseline") catch {
                    c.Sleep(1000);
                    continue;
                };
                defer baseline.deinit();
                if (u.yes(u.field(baseline.value, "baselineVerified"))) break;
            }
            c.Sleep(1000);
            continue;
        };
        if (!u.yes(u.field(result.value, "hookBytesRestored"))) {
            result.deinit();
            c.Sleep(1000);
            continue;
        }
        stats = result;
    }
    defer if (stats) |*v| v.deinit();
    var expected: u64 = receiver.received(receiver.handle);
    if (stats) |v| expected = u.number(u.field(v.value, "copies")) catch expected;
    const deadline = c.GetTickCount64() + 5000;
    while (receiver.received(receiver.handle) < expected and c.GetTickCount64() < deadline) c.Sleep(5);
    var report = while (true) {
        const r = receiver.finish() catch {
            c.Sleep(1000);
            continue;
        };
        break r;
    };
    defer report.deinit();
    producer_stopped.* = true;
    receiver.close() catch |err| {
        teardown.recordError(&first_err, err);
    };
    teardown.joinRecordThread(recorder, recordThread);
    // Renderer finish joins its producer; drain EOS from still-live tap handles
    // only after the bridge thread has joined, before destroying each pipeline.
    bridge.socket = c.socket(c.AF_INET, c.SOCK_DGRAM, c.IPPROTO_UDP);
    defer {
        if (bridge.socket != c.INVALID_SOCKET) _ = c.closesocket(bridge.socket);
    }
    if (bridge.socket != c.INVALID_SOCKET) {
        var nonblock: c_ulong = 1;
        _ = c.ioctlsocket(bridge.socket, @as(c_long, @bitCast(@as(u32, 0x8004667e))), &nonblock);
    }
    var passed = u.yes(u.field(report.value, "passed")) and (u.number(u.field(report.value, "received")) catch 0) == expected;
    if (stats) |v| {
        passed = passed and u.yes(u.field(v.value, "captureLibraryReleased")) and u.yes(u.field(v.value, "transportLibraryReleased"));
        for ([_][]const u8{ "queueDropped", "budgetRejected", "queueRemaining", "concurrentRejected", "faults", "sendErrors" }) |key| passed = passed and (u.number(u.field(v.value, key)) catch 1) == 0;
    }
    const SummaryCtx = struct {
        bridge: *Bridge,
        out: []const u8,
    };
    var summary_ctx = SummaryCtx{ .bridge = bridge, .out = out };
    const handleSummary = struct {
        fn run(ctx: *SummaryCtx, pipeline: *n.Pipeline, i: usize, summary_value: u.Value, err_slot: *?anyerror, ok: *bool) void {
            if (ctx.bridge.selected == i and ctx.bridge.socket != c.INVALID_SOCKET) {
                for (0..16) |_| {
                    ctx.bridge.pump(pipeline) catch |err| {
                        teardown.recordError(err_slot, err);
                        break;
                    };
                }
            }
            const enqueued = u.number(u.field(summary_value, "enqueued")) catch 0;
            ok.* = ok.* and (u.yes(u.field(summary_value, "passed")) or (enqueued == 0 and u.field(summary_value, "error") == .null and u.yes(u.field(summary_value, "threadStopped")) and (u.number(u.field(summary_value, "queueDropped")) catch 1) == 0));
            if (u.fmt("{s}/stream-{d}/native-summary.json", .{ ctx.out, i })) |path| {
                defer a.free(path);
                u.writeJson(path, summary_value) catch |err| {
                    teardown.recordError(err_slot, err);
                };
            } else |err| {
                teardown.recordError(err_slot, err);
            }
        }
    }.run;
    teardown.runPipelineShutdown(pipelines, &first_err, &passed, &summary_ctx, handleSummary);
    if (u.join(&.{ out, "observer.json" })) |reportPath| {
        defer a.free(reportPath);
        u.writeJson(reportPath, .{ .scheduler = "zig", .finalStats = if (stats) |v| v.value else @as(u.Value, .null), .nativeTransport = report.value, .streamSummary = .{ .passed = passed }, .telemetryBridgeError = bridge.failure, .telemetryRecordError = recorder.failure, .bridgeForwardedOutputBlocks = bridge.forwarded, .bridgeSendErrors = bridge.dropped }) catch |err| {
            teardown.recordError(&first_err, err);
        };
    } else |err| {
        teardown.recordError(&first_err, err);
    }
    c.Sleep(200);
    const final = finalTelemetry(bridge) catch null;
    if (final) |bytes| {
        defer a.free(bytes);
        if (u.join(&.{ out, "telemetry-summary.json" })) |path| {
            defer a.free(path);
            u.write(path, bytes) catch |err| {
                teardown.recordError(&first_err, err);
            };
        } else |err| {
            teardown.recordError(&first_err, err);
        }
    }
    try teardown.finalizeShutdown(first_err, passed);
}
fn finalTelemetry(bridge: *Bridge) ![]u8 {
    const status = try bridge.telemetry.query("status");
    defer a.free(status);
    const snapshot = try bridge.telemetry.query("snapshot");
    defer a.free(snapshot);
    const history600 = try bridge.telemetry.query("history600");
    defer a.free(history600);
    const history3600 = try bridge.telemetry.query("history3600");
    defer a.free(history3600);
    return u.fmt("{{\"status\":{s},\"snapshot\":{s},\"history600\":{s},\"history3600\":{s},\"bridgeForwardedOutputBlocks\":{d},\"bridgeSendErrors\":{d}}}", .{ status, snapshot, history600, history3600, bridge.forwarded, bridge.dropped });
}

const status_report_interval_ms: u64 = 1000;

const AsioReportKey = struct {
    state: output_stream.State,
    failure: ?anyerror,
    device_sample_rate: f64,
    device_buffer_frames: u32,

    fn fromStatus(status: output_stream.Status) AsioReportKey {
        return .{
            .state = status.state,
            .failure = status.failure,
            .device_sample_rate = status.device_sample_rate,
            .device_buffer_frames = status.device_buffer_frames,
        };
    }

    fn eql(lhs: AsioReportKey, rhs: AsioReportKey) bool {
        const rate_eql = lhs.device_sample_rate == rhs.device_sample_rate or
            (std.math.isNan(lhs.device_sample_rate) and std.math.isNan(rhs.device_sample_rate));
        return lhs.state == rhs.state and
            lhs.failure == rhs.failure and
            rate_eql and
            lhs.device_buffer_frames == rhs.device_buffer_frames;
    }
};

const WasapiReportKey = struct {
    state: []const u8,
    attenuation: ?f64,
    spatial_audio: ?wasapi_control.SpatialAudio = null,

    fn eql(lhs: WasapiReportKey, rhs: WasapiReportKey) bool {
        return std.mem.eql(u8, lhs.state, rhs.state) and lhs.attenuation == rhs.attenuation and std.meta.eql(lhs.spatial_audio, rhs.spatial_audio);
    }
};

fn eqlU32(lhs: u32, rhs: u32) bool {
    return lhs == rhs;
}

fn ReportThrottle(comptime Key: type, comptime eqlFn: fn (Key, Key) bool) type {
    return struct {
        next_report_ms: u64 = 0,
        last_key: ?Key = null,

        pub fn shouldReport(self: *const @This(), now: u64, key: Key) bool {
            const last = self.last_key orelse return true;
            if (!eqlFn(last, key)) return true;
            return now >= self.next_report_ms;
        }

        pub fn record(self: *@This(), now: u64, key: Key) void {
            self.last_key = key;
            self.next_report_ms = now + status_report_interval_ms;
        }
    };
}

test "ReportThrottle reports on first tick, every 1000 ms steady-state, and immediately on key change" {
    var asio_throttle = ReportThrottle(AsioReportKey, AsioReportKey.eql){};
    var wasapi_throttle = ReportThrottle(WasapiReportKey, WasapiReportKey.eql){};
    var pcm_throttle = ReportThrottle(u32, eqlU32){};

    const asio_steady = AsioReportKey{
        .state = .playing,
        .failure = null,
        .device_sample_rate = 48000,
        .device_buffer_frames = 256,
    };
    const steady = WasapiReportKey{ .state = "running", .attenuation = -6.0 };
    var asio_writes: usize = 0;
    var wasapi_writes: usize = 0;
    var pcm_writes: usize = 0;
    var tick_ms: u64 = 10_000;
    for (0..100) |_| {
        if (asio_throttle.shouldReport(tick_ms, asio_steady)) {
            asio_throttle.record(tick_ms, asio_steady);
            asio_writes += 1;
        }
        if (wasapi_throttle.shouldReport(tick_ms, steady)) {
            wasapi_throttle.record(tick_ms, steady);
            wasapi_writes += 1;
        }
        if (pcm_throttle.shouldReport(tick_ms, 0x03)) {
            pcm_throttle.record(tick_ms, 0x03);
            pcm_writes += 1;
        }
        tick_ms += 100;
    }
    // Over 10 seconds (100 ticks at 100 ms), each reporter writes once per second (10 writes).
    try std.testing.expectEqual(@as(usize, 10), asio_writes);
    try std.testing.expectEqual(@as(usize, 10), wasapi_writes);
    try std.testing.expectEqual(@as(usize, 10), pcm_writes);

    // ASIO state, clock, and failure transitions flush immediately without waiting for 1000 ms.
    const asio_rebuffer = AsioReportKey{
        .state = .rebuffering,
        .failure = null,
        .device_sample_rate = 48000,
        .device_buffer_frames = 256,
    };
    try std.testing.expect(asio_throttle.shouldReport(tick_ms, asio_rebuffer));
    // Skipping record on a write error forces an immediate retry on the next 100 ms tick.
    try std.testing.expect(asio_throttle.shouldReport(tick_ms + 100, asio_rebuffer));
    asio_throttle.record(tick_ms + 100, asio_rebuffer);
    try std.testing.expect(!asio_throttle.shouldReport(tick_ms + 200, asio_rebuffer));

    const asio_rate_change = AsioReportKey{
        .state = .rebuffering,
        .failure = null,
        .device_sample_rate = 96000,
        .device_buffer_frames = 256,
    };
    try std.testing.expect(asio_throttle.shouldReport(tick_ms + 200, asio_rate_change));
    asio_throttle.record(tick_ms + 200, asio_rate_change);
    try std.testing.expect(!asio_throttle.shouldReport(tick_ms + 300, asio_rate_change));

    const asio_buffer_change = AsioReportKey{
        .state = .rebuffering,
        .failure = null,
        .device_sample_rate = 96000,
        .device_buffer_frames = 512,
    };
    try std.testing.expect(asio_throttle.shouldReport(tick_ms + 300, asio_buffer_change));
    asio_throttle.record(tick_ms + 300, asio_buffer_change);
    try std.testing.expect(!asio_throttle.shouldReport(tick_ms + 400, asio_buffer_change));

    const asio_failed = AsioReportKey{
        .state = .rebuffering,
        .failure = error.AsioOutputFailed,
        .device_sample_rate = 96000,
        .device_buffer_frames = 512,
    };
    try std.testing.expect(asio_throttle.shouldReport(tick_ms + 400, asio_failed));
    asio_throttle.record(tick_ms + 400, asio_failed);

    // Hardware attenuation change flushes immediately without waiting for the 1000 ms timer.
    const louder = WasapiReportKey{ .state = "running", .attenuation = -3.0 };
    try std.testing.expect(wasapi_throttle.shouldReport(tick_ms, louder));
    wasapi_throttle.record(tick_ms, louder);
    try std.testing.expect(!wasapi_throttle.shouldReport(tick_ms + 100, louder));

    var changed = louder;
    changed.spatial_audio = .{ .format = .WindowsSonic, .doubleSpatialization = true };
    try std.testing.expect(wasapi_throttle.shouldReport(tick_ms + 100, changed));
    wasapi_throttle.record(tick_ms + 100, changed);
    try std.testing.expect(!wasapi_throttle.shouldReport(tick_ms + 200, changed));
    try std.testing.expect(wasapi_throttle.shouldReport(tick_ms + 200, louder));
    wasapi_throttle.record(tick_ms + 200, louder);

    // WASAPI state transition flushes immediately.
    const recovering = WasapiReportKey{ .state = "recovering", .attenuation = -3.0 };
    try std.testing.expect(wasapi_throttle.shouldReport(tick_ms + 300, recovering));
    wasapi_throttle.record(tick_ms + 300, recovering);

    // Attached PCM source mask change flushes immediately.
    try std.testing.expect(pcm_throttle.shouldReport(tick_ms, 0x07));
    pcm_throttle.record(tick_ms, 0x07);
    try std.testing.expect(!pcm_throttle.shouldReport(tick_ms + 100, 0x07));
}

test "FilePollCache detects same-length mtime-preserved atomic replacements, bounds rechecks, and resets on delete" {
    // Distinct file identity (inode) must invalidate equality even when mtime, ctime, and size match.
    const stamp_a = u.FileStamp{ .inode = 100, .mtime = 12345, .ctime = 12345, .size = 14 };
    const stamp_b = u.FileStamp{ .inode = 101, .mtime = 12345, .ctime = 12345, .size = 14 };
    try std.testing.expect(!stamp_a.eql(stamp_b));

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(dir);
    const req_path = try u.join(&.{ dir, "dsp-reload-request.json" });
    defer a.free(req_path);

    var cache = u.FilePollCache{};
    try std.testing.expect(cache.check(req_path, 1_000) == .missing);

    // Commit first 14-byte JSON file (revision 1).
    try u.writeJsonNoSync(req_path, .{ .revision = @as(u64, 1) });
    const initial_stat = try std.fs.cwd().statFile(req_path);
    var parses: usize = 0;
    var now_ms: u64 = 1_000;
    for (0..9) |_| {
        switch (cache.check(req_path, now_ms)) {
            .missing, .unchanged => {},
            .changed => |stamp| {
                var parsed = try u.load(req_path);
                defer parsed.deinit();
                try std.testing.expectEqual(@as(u64, 1), try u.number(u.field(parsed.value, "revision")));
                cache.commit(stamp, now_ms);
                parses += 1;
            },
        }
        now_ms += 100;
    }
    try std.testing.expectEqual(@as(usize, 1), parses);

    // Atomically replace with a different 14-byte JSON file (revision 2) and explicitly preserve mtime.
    try u.writeJsonNoSync(req_path, .{ .revision = @as(u64, 2) });
    {
        const file = try std.fs.cwd().openFile(req_path, .{ .mode = .read_write });
        defer file.close();
        try file.updateTimes(initial_stat.atime, initial_stat.mtime);
    }
    const replaced_stat = try std.fs.cwd().statFile(req_path);
    try std.testing.expectEqual(initial_stat.size, replaced_stat.size);
    try std.testing.expectEqual(initial_stat.mtime, replaced_stat.mtime);
    try std.testing.expect(initial_stat.inode != replaced_stat.inode);

    // Even within the bounded recheck window, file identity change triggers an immediate reload.
    switch (cache.check(req_path, 1_200)) {
        .changed => |stamp| {
            var parsed = try u.load(req_path);
            defer parsed.deinit();
            try std.testing.expectEqual(@as(u64, 2), try u.number(u.field(parsed.value, "revision")));
            cache.commit(stamp, 1_200);
            parses += 1;
        },
        else => return error.ExpectedFileChange,
    }
    try std.testing.expectEqual(@as(usize, 2), parses);

    // Bounded recheck: unchanged metadata skips reads until recheck_interval_ms elapses, then rechecks.
    try std.testing.expect(cache.check(req_path, 1_200 + u.FilePollCache.default_recheck_interval_ms - 1) == .unchanged);
    switch (cache.check(req_path, 1_200 + u.FilePollCache.default_recheck_interval_ms)) {
        .changed => |stamp| {
            var parsed = try u.load(req_path);
            defer parsed.deinit();
            try std.testing.expectEqual(@as(u64, 2), try u.number(u.field(parsed.value, "revision")));
            cache.commit(stamp, 1_200 + u.FilePollCache.default_recheck_interval_ms);
            parses += 1;
        },
        else => return error.ExpectedBoundedRecheck,
    }
    try std.testing.expectEqual(@as(usize, 3), parses);
    try std.testing.expect(cache.check(req_path, 1_200 + u.FilePollCache.default_recheck_interval_ms + 100) == .unchanged);

    // Delete and recreate -> missing clears cached metadata so recreated file loads immediately.
    u.remove(req_path);
    try std.testing.expect(cache.check(req_path, 2_300) == .missing);
    try u.writeJsonNoSync(req_path, .{ .revision = @as(u64, 2) });
    try std.testing.expect(cache.check(req_path, 2_300) == .changed);
}

test "ASIO missing startup IR joins the empty renderer before draining and destroying its callback stream" {
    const pool = @import("output_stream.zig");
    const Phase = enum { bound, missing_ir, tail, joined, drain, released, destroyed };
    const FakeAsio = struct {
        stream: *pool.Stream,
        phases: [7]Phase = undefined,
        count: usize = 0,
        status: pool.Status = .{},

        fn mark(self: *@This(), phase: Phase) void {
            self.phases[self.count] = phase;
            self.count += 1;
        }
        fn released(token: ?*anyopaque) callconv(.C) void {
            const self: *@This() = @ptrCast(@alignCast(token.?));
            self.mark(.released);
        }
        fn finish(self: *@This()) void {
            self.mark(.drain);
            self.stream.finish();
            while (self.stream.popLease()) |lease| self.stream.releaseLease(lease);
            self.status = self.stream.snapshot();
        }
        fn destroy(self: *@This()) void {
            self.mark(.destroyed);
            self.stream.destroy();
        }
    };
    const Pipeline = struct {
        const Summary = struct {
            pub fn deinit(_: *@This()) void {}
        };
        device: *FakeAsio,
        legacy_tail: bool,
        finished: bool = false,
        silent: [128 * 2]f32 = [_]f32{0} ** (128 * 2),

        fn bindOutput(self: *@This(), stream: *pool.Stream) !void {
            try std.testing.expect(stream == self.device.stream);
            self.device.mark(.bound);
        }
        fn setOutputConvolution(self: *@This(), conv: @import("desktop_playback.zig").ConvolutionConfig, labels: []const []const u8) !u32 {
            try std.testing.expect(conv.enabled and labels.len == 2);
            try std.testing.expectEqualStrings("C:/missing.wav", conv.globalFile.?);
            self.device.mark(.missing_ir);
            return error.ConvolutionFileReadFailed;
        }
        pub fn finish(self: *@This()) !Summary {
            if (self.legacy_tail) {
                // Older renderers can send a silent tail even with no ingress.
                self.device.mark(.tail);
                _ = pool.publishPool(self.device.stream, 0, &self.silent, 128, 2, 0, self.device, FakeAsio.released);
            }
            self.finished = true;
            self.device.mark(.joined);
            return .{};
        }
    };
    for ([_]bool{ false, true }) |legacy_tail| {
        var device = FakeAsio{ .stream = try pool.Stream.create(std.testing.allocator) };
        try device.stream.configure(.{ .channels = 2 });
        var pipeline = Pipeline{ .device = &device, .legacy_tail = legacy_tail };
        try std.testing.expectError(error.ConvolutionFileReadFailed, bindAsioSession(
            &pipeline,
            &device,
            .{ .convolution = .{ .enabled = true, .globalFile = "C:/missing.wav" } },
            &.{ "L", "R" },
        ));
        const expected: []const Phase = if (legacy_tail)
            &.{ .bound, .missing_ir, .tail, .joined, .drain, .released, .destroyed }
        else
            &.{ .bound, .missing_ir, .joined, .drain, .destroyed };
        try std.testing.expectEqualSlices(Phase, expected, device.phases[0..device.count]);
        try std.testing.expect(pipeline.finished and device.status.failure == null);
        try std.testing.expectEqual(@as(u64, @intFromBool(legacy_tail)), device.status.pool_blocks_received);
        try std.testing.expectEqual(device.status.pool_blocks_received, device.status.pool_blocks_released);
    }
}

test "fixed WASAPI PCM ownership returns from the bridge before finish on normal and early exits" {
    const FakeBridge = struct {
        tracking: struct {
            joined: bool = false,
            fn stop(self: *@This()) void {
                self.joined = true;
            }
        } = .{},
        stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
        borrowed: std.Thread.ResetEvent = .{},
        returned: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),

        fn run(self: *@This()) void {
            self.borrowed.set();
            while (!self.stop.load(.acquire)) sleepMs(1);
            self.returned.store(true, .release);
        }
    };
    const FakePcm = struct {
        borrower: *FakeBridge,
        safe: bool = false,
        finish_calls: usize = 0,

        fn stopAndFinish(self: *@This()) void {
            self.safe = self.borrower.tracking.joined and self.borrower.returned.load(.acquire);
            self.finish_calls += 1;
        }
    };
    const exercise = struct {
        fn run(bridge: *FakeBridge, pcm: *?FakePcm, abort: bool) !void {
            var worker: ?std.Thread = try std.Thread.spawn(.{}, FakeBridge.run, .{bridge});
            defer stopBridgeAndPcm(bridge, &worker, pcm);
            try bridge.borrowed.timedWait(std.time.ns_per_s);
            if (abort) return error.StartupFailed;
            stopBridgeAndPcm(bridge, &worker, pcm);
            try std.testing.expect(worker == null);
        }
    }.run;
    for ([_]bool{ false, true }) |abort| {
        var bridge = FakeBridge{};
        var pcm: ?FakePcm = .{ .borrower = &bridge };
        if (abort) {
            try std.testing.expectError(error.StartupFailed, exercise(&bridge, &pcm, abort));
        } else {
            try exercise(&bridge, &pcm, abort);
        }
        try std.testing.expect(pcm.?.safe);
        try std.testing.expectEqual(@as(usize, 1), pcm.?.finish_calls);
    }
}

test "headphone reload failure reports the last applied revision without changing ASIO or test signals" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const out = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(out);
    var asio_dsp = output_processing.Config{ .channels = 2, .master = 0.75 };
    const bridge = try a.create(Bridge);
    defer a.destroy(bridge);
    bridge.* = .{
        .pipelines = &.{},
        .receiver = undefined,
        .telemetry = undefined,
        .out = out,
        .renderer_layout = "7.1.4",
        .device_layout = "2.0",
        .lsac_enabled = false,
        .startup_binaural = .{},
        .output_backend = "asio",
        .asio_dsp = &asio_dsp,
        .dspPipelineCount = 1,
        .dspChannels = 2,
        .dspAppliedRevision = 41,
        .dspAppliedConfigRevision = [_]u8{'a'} ** 64,
        .testSignalActive = true,
        .testSignalExpiresAtMs = 5000,
    };
    try std.testing.expect(bridge.currentBinauralMetrics() == null);
    const initial = bridge.currentBinauralSettings().?;
    try std.testing.expect(initial.nearFieldDvf);
    try std.testing.expectEqualStrings("bimagls", initial.decoder);
    try std.testing.expectEqualStrings("sadie-h7", initial.profile);
    const req = try u.parse(
        \\{"configRevision":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        \\ "binaural":{"mode":"crossfeed","nearFieldDvf":false},"processing":{"bypass":true,"master":0.5}}
    );
    defer req.deinit();
    bridge.applyDspReload(req.value, 42, 2000);
    try std.testing.expect(bridge.dspStatusPending);
    req.value.object.getPtr("configRevision").?.* = .{ .string = "c" ** 65 };
    try bridge.writeDspStatus();
    try std.testing.expect(!bridge.dspStatusPending);
    try std.testing.expect(!bridge.dspBypassed and bridge.testSignalActive and bridge.testSignalExpiresAtMs == 5000);
    try std.testing.expect(!asio_dsp.bypass and asio_dsp.master == 0.75);
    try std.testing.expect(bridge.currentBinauralSettings().?.nearFieldDvf);
    const status_path = try u.join(&.{ out, "dsp-reload-status.json" });
    defer a.free(status_path);
    const status = try u.load(status_path);
    defer status.deinit();
    try std.testing.expect(!u.yes(u.field(status.value, "applied")));
    try std.testing.expectEqualStrings("NoDspPipelineAvailable", try u.string(u.field(status.value, "error")));
    try std.testing.expectEqual(@as(u64, 42), try u.number(u.field(status.value, "revision")));
    try std.testing.expectEqual(@as(u64, 41), try u.number(u.field(status.value, "appliedRevision")));
    try std.testing.expectEqualStrings("b" ** 64, try u.string(u.field(status.value, "configRevision")));
    try std.testing.expectEqualStrings("a" ** 64, try u.string(u.field(status.value, "appliedConfigRevision")));
    bridge.applyDspReload(req.value, 43, 2001);
    try std.testing.expectEqualStrings("InvalidConfigurationRevision", bridge.dspError.?);
    try std.testing.expectEqualStrings("a" ** 64, bridge.appliedConfigRevision().?);
}

test "profile preparation through the live DLL keeps the audible room after a rejected replacement" {
    const dll = std.process.getEnvVarOwned(a, "NSP_RENDER_BRIDGE_TEST_DLL") catch |err| switch (err) {
        error.EnvironmentVariableNotFound => return error.SkipZigTest,
        else => return err,
    };
    defer a.free(dll);
    const Sink = struct {
        ready: std.Thread.ResetEvent = .{},
        frame: [2]f32 = undefined,

        fn publish(context: ?*anyopaque, _: u64, pcm: [*]const f32, frames: u32, channels: u32, tail: u32, token: ?*anyopaque, release: output_stream.Stream.Release) callconv(.C) c_int {
            const self: *@This() = @ptrCast(@alignCast(context.?));
            if (tail == 0 and frames == 480 and channels == 2) {
                self.frame = pcm[96..98].*;
                self.ready.set();
            }
            release(token);
            return 0;
        }

        fn impulse(self: *@This(), pipeline: *n.Pipeline, sequence: u64) !void {
            var packet = [_]u32{0} ** (8 + 480);
            packet[0..4].* = .{ 1, 480, 2, 4 }; // One FrontLeft bed.
            packet[7] = @bitCast(@as(f32, 1));
            packet[8] = @bitCast(@as(f32, 0.25));
            self.ready.reset();
            const bytes = std.mem.asBytes(&packet);
            try std.testing.expect(pipeline.submit(pipeline.handle, sequence, 1, bytes, bytes.len) == 0);
            try self.ready.timedWait(5 * std.time.ns_per_s);
        }
    };
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const out = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(out);
    // One 48 kHz float matrix sample, LL=0.5 and LR=0.25.
    const wave = "RIFF\x34\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x03\x00\x04\x00" ++
        "\x80\xbb\x00\x00\x00\xb8\x0b\x00\x10\x00\x20\x00data\x10\x00\x00\x00" ++
        "\x00\x00\x00\x3f\x00\x00\x80\x3e" ++ "\x00" ** 8;
    try tmp.dir.writeFile(.{ .sub_path = "room.wav", .data = wave });
    const room = try u.join(&.{ out, "room.wav" });
    defer a.free(room);
    const missing = try u.join(&.{ out, "missing.wav" });
    defer a.free(missing);
    var sink = Sink{};
    var pipe = try n.Pipeline.initBinaural(dll, "", 8, .{ .renderer = "binaural", .binaural = .{} }, false);
    defer pipe.close();
    const Bind = *const fn (?*anyopaque, *const output_processing.NativeConfig, *const @TypeOf(Sink.publish), ?*anyopaque) callconv(.C) c_int;
    const bind = try u.symbol(Bind, &pipe.lib, "nsp_pipeline_set_native_pool_output");
    const config = output_processing.NativeConfig.from(.{ .channels = 2, .limiter = false, .lookahead_frames = 0 });
    try std.testing.expect(bind(pipe.handle, &config, Sink.publish, &sink) == 0);
    const bridge = try a.create(Bridge);
    defer a.destroy(bridge);
    bridge.* = .{
        .pipelines = &.{},
        .receiver = undefined,
        .telemetry = undefined,
        .out = out,
        .renderer_layout = "7.1.4",
        .device_layout = "2.0",
        .lsac_enabled = false,
        .startup_binaural = .{},
        .dspPipelineCount = 1,
        .dspChannels = 2,
        .dspConvolutionSupported = true,
    };
    bridge.dspLabels[0..2].* = .{ "L", "R" };
    bridge.dspPipelines[0] = &pipe;
    var profiles = ProfileQueue{ .allocator = std.testing.allocator };
    defer profiles.deinit();
    for ([_][]const u8{ room, missing }, 1..) |path, revision| {
        const bytes = try u.json(.{
            .configRevision = if (revision == 1) "a" ** 64 else "b" ** 64,
            .binaural = .{ .mode = "brir", .brirFile = path, .equalLoudnessMatch = false },
            .processing = .{
                .channels = 2,
                .sampleRate = 48000,
                .master = @as(f64, if (revision == 1) 1 else 0.25),
                .limiter = false,
                .ceiling = 0.89,
                .releaseMs = 50,
                .lookaheadFrames = 0,
                .trim = .{ 1, 1 },
                .delayFrames = .{ 0, 0 },
            },
        });
        defer a.free(bytes);
        profiles.offer(.{ .revision = revision, .parsed = try u.parse(bytes) });
        try std.testing.expect(!bridge.pollDspReload(&profiles, tickMs()));
        try std.testing.expect(!bridge.dspStatusPending and bridge.dspRevision < revision);
        const deadline = tickMs() + 15000;
        while (!bridge.pollDspReload(&profiles, tickMs())) {
            if (tickMs() >= deadline) return error.Timeout;
            sleepMs(1);
        }
        try std.testing.expect(bridge.dspStatusPending and bridge.dspRevision == revision);
        if (revision == 1) {
            try std.testing.expect(bridge.dspError == null);
            try tmp.dir.deleteFile("room.wav");
        } else {
            try std.testing.expectEqualStrings("BinauralBrirReadFailed", bridge.dspError.?);
        }
        try bridge.writeDspStatus();
        try std.testing.expectEqualStrings(room, bridge.currentBinauralConfig().?.brirFile.?);
        try std.testing.expectEqualStrings("a" ** 64, bridge.appliedConfigRevision().?);
        for (0..4) |i| try sink.impulse(&pipe, (revision - 1) * 4 + i);
        try std.testing.expectEqualSlices(f32, &.{ 0.125, 0.0625 }, &sink.frame);
    }
    var result = try pipe.finish();
    defer result.deinit();
    try std.testing.expect(u.yes(u.field(result.value, "passed")));
}

test "routing exposes only committed DVF and the profile identifier" {
    const bridge = try a.create(Bridge);
    defer a.destroy(bridge);
    bridge.* = .{
        .pipelines = &.{},
        .receiver = undefined,
        .telemetry = undefined,
        .out = "",
        .renderer_layout = "7.1.4",
        .device_layout = "2.0",
        .lsac_enabled = false,
    };
    try std.testing.expect(bridge.currentBinauralSettings() == null);
    bridge.startup_binaural = .{ .sofaFile = "C:/private/example.sofa", .decoder = .@"magls-pc" };
    const edit = try u.parse(
        \\{"binaural":{"nearFieldDvf":false}}
    );
    defer edit.deinit();
    bridge.recordBinauralCommit(edit.value);
    const dsp_only = try u.parse(
        \\{"processing":{}}
    );
    defer dsp_only.deinit();
    bridge.recordBinauralCommit(dsp_only.value);
    const report = bridge.currentBinauralSettings().?;
    try std.testing.expect(!report.nearFieldDvf);
    try std.testing.expectEqualStrings("magls-pc", report.decoder);
    try std.testing.expectEqualStrings("user-sofa", report.profile);
    const raw = try u.json(report);
    defer a.free(raw);
    try std.testing.expect(std.mem.indexOf(u8, raw, "private") == null);
    const defaults = try u.parse(
        \\{"binaural":{}}
    );
    defer defaults.deinit();
    bridge.recordBinauralCommit(defaults.value);
    try std.testing.expect(!bridge.currentBinauralSettings().?.nearFieldDvf);
    try std.testing.expect(!bridge.currentBinauralConfig().?.nearFieldDvf);
    {
        const replacement = try u.parse(
            \\{"binaural":{"sofaFile":"D:/second.sofa","brirFile":"D:/hall.sofa","decayTrimS":0.25}}
        );
        defer replacement.deinit();
        bridge.recordBinauralCommit(replacement.value);
    }
    // A successful request must own both path strings after the JSON is freed.
    bridge.recordBinauralCommit(dsp_only.value);
    try std.testing.expectEqualStrings("D:/second.sofa", bridge.currentBinauralConfig().?.sofaFile.?);
    try std.testing.expectEqualStrings("D:/hall.sofa", bridge.currentBinauralConfig().?.brirFile.?);
    try std.testing.expect(bridge.currentBinauralConfig().?.decayTrimS == 0.25);
    const restore = try u.parse(
        \\{"binaural":{"decayTrimS":null}}
    );
    defer restore.deinit();
    bridge.recordBinauralCommit(restore.value);
    try std.testing.expect(bridge.currentBinauralConfig().?.decayTrimS == null);
    const shortest = try u.parse(
        \\{"binaural":{"decayTrimS":0}}
    );
    defer shortest.deinit();
    bridge.recordBinauralCommit(shortest.value);
    bridge.recordBinauralCommit(edit.value);
    try std.testing.expect(bridge.currentBinauralConfig().?.decayTrimS == 0);
    const clear = try u.parse(
        \\{"binaural":{"sofaFile":null,"brirFile":null}}
    );
    defer clear.deinit();
    bridge.recordBinauralCommit(clear.value);
    const cleared = bridge.currentBinauralConfig().?;
    try std.testing.expect(cleared.sofaFile == null and cleared.brirFile == null and cleared.decayTrimS == null);
    try std.testing.expectEqualStrings("sadie-h7", bridge.currentBinauralSettings().?.profile);
}

test "ASIO live and final reports distinguish source duration, driver writes and missing observations" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const dir = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(dir);
    const path = try u.join(&.{ dir, "asio-output.json" });
    defer a.free(path);
    const report = AsioReport{
        .device_layout = "2.0",
        .renderer = "binaural",
        .renderer_mode = null,
        .renderer_delay = 48,
        .order = "custom",
        .labels = &.{ "R", "L" },
        .sources = &.{ 1, 0 },
        .physical = &.{ 7, 3 },
        .source = 1,
        .requested = 44100,
        .clock_sync = true,
        .prebuffer = 0,
        .drain_timeout = 5000,
    };
    var observation = output_stream.Status{};
    try report.write(path, observation, null);
    const missing = try u.load(path);
    defer missing.deinit();
    for ([_][]const u8{ "deviceSampleRate", "deviceBufferFrames", "deviceBufferMs", "deviceRateMismatch", "resamplerLookaheadMs", "writtenFrames", "writtenSeconds", "outputProcessing" }) |key| {
        try std.testing.expect(missing.value.object.get(key).? == .null);
    }
    observation = .{
        .state = .playing,
        .received_frames = 912,
        .dsp_tail_frames = 48,
        .submitted_frames = 960,
        .device_sample_rate = 96000,
        .device_buffer_frames = 256,
        .device_observed_at = try std.time.Instant.now(),
        .written_frames = 1401,
        .written_seconds = 0.02,
        .resampler_lookahead = 144,
    };
    try report.write(path, observation, null);
    const live = try u.load(path);
    defer live.deinit();
    try std.testing.expectEqualStrings("asio", try u.string(u.field(live.value, "outputBackend")));
    try std.testing.expectEqualStrings("playing", try u.string(u.field(live.value, "state")));
    try std.testing.expectEqual(@as(u64, 48000), try u.number(u.field(live.value, "sourceSampleRate")));
    try std.testing.expectEqual(@as(f64, 44100), u.field(live.value, "requestedDeviceSampleRate").float);
    try std.testing.expectEqual(@as(f64, 96000), u.field(live.value, "deviceSampleRate").float);
    try std.testing.expect(u.yes(u.field(live.value, "deviceRateMismatch")));
    try std.testing.expectEqual(@as(u64, 144), try u.number(u.field(live.value, "resamplerLookaheadSourceFrames")));
    try std.testing.expectEqual(@as(f64, 3), u.field(live.value, "resamplerLookaheadMs").float);
    try std.testing.expectEqual(@as(u64, 960), try u.number(u.field(live.value, "sourceFrames")));
    try std.testing.expectEqual(@as(u64, 1401), try u.number(u.field(live.value, "writtenFrames")));
    try std.testing.expectEqual(@as(f64, 0.02), u.field(live.value, "sourceSeconds").float);
    try std.testing.expectEqual(@as(f64, 0.02), u.field(live.value, "writtenSeconds").float);
    try std.testing.expect(u.field(live.value, "outputProcessing") == .null);
    const processing = output_processing.Config{ .channels = 2, .master = 0.625 };
    observation.state = .done;
    try report.write(path, observation, .{ .processing = &processing, .detail = "" });
    const final = try u.load(path);
    defer final.deinit();
    try std.testing.expectEqualStrings("done", try u.string(u.field(final.value, "state")));
    try std.testing.expectEqual(@as(f64, 0.625), u.field(u.field(final.value, "outputProcessing"), "master").float);
    try std.testing.expectEqual(@as(u64, 48), try u.number(u.field(final.value, "rendererDelayFrames")));
    try std.testing.expectEqual(@as(u64, 48), try u.number(u.field(final.value, "lookaheadFrames")));
    try std.testing.expectEqual(@as(u64, 48), try u.number(u.field(u.field(final.value, "outputHandoff"), "dspTailFrames")));
    try std.testing.expectEqual(@as(u64, 7), try u.number(u.field(final.value, "physicalChannelIndices").array.items[0]));
}

test "headphones and legacy renderers use distinct PCM recording names" {
    try std.testing.expectEqualStrings("binaural-stereo.f32", pcmRecordingName(true));
    try std.testing.expectEqualStrings("roar-714.f32", pcmRecordingName(false));
}

test "Process.terminateAndClose terminates hung child and clears handle" {
    var child = try u.spawn(&.{ "C:\\Windows\\System32\\PING.EXE", "-n", "30", "127.0.0.1" });
    const pid = child.pid;
    try std.testing.expect((try u.processIdentity(pid)) != null);
    child.terminateAndClose(0);
    try std.testing.expect(child.handle == null);
    try std.testing.expect((try u.processIdentity(pid)) == null);
}

fn expectTelemetryPortReleased(port: u16) !void {
    // Winsock can briefly retain an exclusive listener after the terminated
    // child has been reaped. Require an actual bind, with no SO_REUSEADDR.
    const address = try std.net.Address.parseIp4("127.0.0.1", port);
    const deadline = tickMs() + 500;
    while (true) {
        var rebound = address.listen(.{}) catch |err| {
            if (err != error.AddressInUse or tickMs() >= deadline) return err;
            sleepMs(10);
            continue;
        };
        rebound.deinit();
        return;
    }
}

fn runToolForHostTest(argv: []const []const u8) ![]u8 {
    const result = try std.process.Child.run(.{
        .allocator = a,
        .argv = argv,
    });
    defer a.free(result.stderr);
    errdefer a.free(result.stdout);
    switch (result.term) {
        .Exited => |code| if (code != 0) return error.TestToolFailed,
        else => return error.TestToolFailed,
    }
    return result.stdout;
}

fn resolveTelemetryTestPython() !?[]u8 {
    if (!module_guard.isProcessElevated()) return try a.dupe(u8, "python.exe");
    const stdout = runToolForHostTest(&.{ "C:\\Windows\\System32\\where.exe", "python.exe" }) catch return null;
    defer a.free(stdout);
    var lines = std.mem.tokenizeAny(u8, stdout, "\r\n");
    while (lines.next()) |line| {
        const trimmed = std.mem.trim(u8, line, " \t");
        if (trimmed.len == 0) continue;
        if (module_guard.verifyPythonExecutable(a, trimmed)) |verified| {
            return verified;
        } else |_| {}
    }
    // No machine-wide Administrator-owned Python interpreter is installed on this host.
    return null;
}

fn lockRootForElevatedTelemetryTest(root_dir: []const u8, observed_dir: []const u8) !void {
    if (!module_guard.isProcessElevated()) return;
    const modules_dir = try u.join(&.{ root_dir, "modules" });
    defer a.free(modules_dir);
    for ([_][]const []const u8{
        &.{ "C:\\Windows\\System32\\icacls.exe", root_dir, "/setowner", "*S-1-5-32-544", "/T", "/Q" },
        &.{ "C:\\Windows\\System32\\icacls.exe", root_dir, "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*S-1-5-32-545:(OI)(CI)RX", "*S-1-5-11:(OI)(CI)RX", "/Q" },
        &.{ "C:\\Windows\\System32\\icacls.exe", modules_dir, "/reset", "/T", "/Q" },
        &.{ "C:\\Windows\\System32\\icacls.exe", observed_dir, "/grant", "*S-1-5-32-545:(OI)(CI)M", "*S-1-5-11:(OI)(CI)M", "/Q" },
    }) |cmd| {
        const out = try runToolForHostTest(cmd);
        a.free(out);
    }
}

test "Telemetry.start terminates child and releases port on authentication failure" {
    const test_python = (try resolveTelemetryTestPython()) orelse return;
    defer a.free(test_python);
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.makePath("root");
    try tmp.dir.makePath("observed");
    const root_dir = try tmp.dir.realpathAlloc(a, "root");
    defer a.free(root_dir);
    const observed_dir = try tmp.dir.realpathAlloc(a, "observed");
    defer a.free(observed_dir);
    const script_path = try u.join(&.{ root_dir, "modules/telemetry/standalone.py" });
    defer a.free(script_path);
    const pid_path = try u.join(&.{ observed_dir, "child.pid" });
    defer a.free(pid_path);
    try u.write(
        script_path,
        "import argparse, json, os, socket, time\n" ++
            "p = argparse.ArgumentParser()\n" ++
            "p.add_argument('--control-port', type=int, required=True)\n" ++
            "p.add_argument('--secret', required=True)\n" ++
            "p.add_argument('--http-port', type=int, required=True)\n" ++
            "p.add_argument('--origin', default='')\n" ++
            "p.add_argument('--output-layout', default='7.1.4')\n" ++
            "p.add_argument('--observed-dir', required=True)\n" ++
            "args = p.parse_args()\n" ++
            "srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)\n" ++
            "if hasattr(socket, 'SO_EXCLUSIVEADDRUSE'):\n" ++
            "    srv.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)\n" ++
            "srv.bind(('127.0.0.1', args.http_port))\n" ++
            "srv.listen(1)\n" ++
            "with open(os.path.join(args.observed_dir, 'child.pid'), 'w', encoding='utf-8') as f:\n" ++
            "    f.write(str(os.getpid()))\n" ++
            "ctrl = socket.create_connection(('127.0.0.1', args.control_port), timeout=5)\n" ++
            "ctrl.sendall((json.dumps({'secret': 'wrong'}) + '\\n').encode('utf-8'))\n" ++
            "time.sleep(30)\n",
    );
    try lockRootForElevatedTelemetryTest(root_dir, observed_dir);
    var probe = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{});
    const port = probe.listen_address.getPort();
    probe.deinit();
    const port_str = try u.fmt("{d}", .{port});
    defer a.free(port_str);
    try std.testing.expectError(
        error.TelemetryAuthentication,
        Telemetry.start(root_dir, test_python, port_str, "http://127.0.0.1:8865", "7.1.4", observed_dir),
    );
    const pid_bytes = try u.read(pid_path);
    defer a.free(pid_bytes);
    const child_pid = try std.fmt.parseInt(u32, std.mem.trim(u8, pid_bytes, " \r\n\t"), 10);
    // WindowsApps and virtual-environment launchers can exit just ahead
    // of their child interpreter. Check the script's own PID and port.
    const deadline = tickMs() + 500;
    while ((try u.processIdentity(child_pid)) != null) {
        if (tickMs() >= deadline) return error.TelemetryChildStillRunning;
        sleepMs(10);
    }
    try expectTelemetryPortReleased(port);
}

test "Telemetry.close terminates hung child and releases port after timeout" {
    const test_python = (try resolveTelemetryTestPython()) orelse return;
    defer a.free(test_python);
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.makePath("root");
    try tmp.dir.makePath("observed");
    const root_dir = try tmp.dir.realpathAlloc(a, "root");
    defer a.free(root_dir);
    const observed_dir = try tmp.dir.realpathAlloc(a, "observed");
    defer a.free(observed_dir);
    const script_path = try u.join(&.{ root_dir, "modules/telemetry/standalone.py" });
    defer a.free(script_path);
    try u.write(
        script_path,
        "import argparse, json, socket, time\n" ++
            "p = argparse.ArgumentParser()\n" ++
            "p.add_argument('--control-port', type=int, required=True)\n" ++
            "p.add_argument('--secret', required=True)\n" ++
            "p.add_argument('--http-port', type=int, required=True)\n" ++
            "p.add_argument('--origin', default='')\n" ++
            "p.add_argument('--output-layout', default='7.1.4')\n" ++
            "p.add_argument('--observed-dir', required=True)\n" ++
            "args = p.parse_args()\n" ++
            "srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)\n" ++
            "if hasattr(socket, 'SO_EXCLUSIVEADDRUSE'):\n" ++
            "    srv.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)\n" ++
            "srv.bind(('127.0.0.1', args.http_port))\n" ++
            "srv.listen(1)\n" ++
            "ctrl = socket.create_connection(('127.0.0.1', args.control_port), timeout=5)\n" ++
            "ctrl.sendall((json.dumps({'secret': args.secret}) + '\\n').encode('utf-8'))\n" ++
            "ctrl.sendall((json.dumps({'udp': ['127.0.0.1', 9999]}) + '\\n').encode('utf-8'))\n" ++
            "time.sleep(30)\n",
    );
    try lockRootForElevatedTelemetryTest(root_dir, observed_dir);
    var probe = try (try std.net.Address.parseIp4("127.0.0.1", 0)).listen(.{});
    const port = probe.listen_address.getPort();
    probe.deinit();
    const port_str = try u.fmt("{d}", .{port});
    defer a.free(port_str);
    var telemetry = try Telemetry.start(root_dir, test_python, port_str, "http://127.0.0.1:8865", "7.1.4", observed_dir);
    const child_pid = telemetry.process.pid;
    try std.testing.expect((try u.processIdentity(child_pid)) != null);
    const started_ms = c.GetTickCount64();
    telemetry.close();
    const elapsed_ms = c.GetTickCount64() - started_ms;
    try std.testing.expect(!telemetry.healthy);
    try std.testing.expect(elapsed_ms >= 4_000 and elapsed_ms < 15_000);
    try std.testing.expect(telemetry.process.handle == null);
    try std.testing.expect((try u.processIdentity(child_pid)) == null);
    try expectTelemetryPortReleased(port);
}

test "Telemetry.start rejects bare python.exe when elevated" {
    if (!module_guard.isProcessElevated()) return;
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root_dir = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root_dir);
    try std.testing.expectError(
        error.UntrustedPythonPath,
        Telemetry.start(root_dir, "python.exe", "8866", "http://127.0.0.1:8865", "7.1.4", root_dir),
    );
}

test "publishHookStatusProof writes atomic hook-status.json with identity and monotonic timestamp" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const out = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(out);
    var status = try u.parse("{\"state\":1,\"activeOriginalCalls\":0,\"stopError\":0,\"hookBytesRestored\":false,\"hookEnabled\":true}");
    defer status.deinit();
    try publishHookStatusProof(out, 4242, 987654321, 1337, 555666777, status.value, 123456);
    const path = try u.join(&.{ out, "hook-status.json" });
    defer a.free(path);
    var saved = try u.load(path);
    defer saved.deinit();
    try std.testing.expectEqual(@as(u64, 4242), try u.number(u.field(saved.value, "pid")));
    try std.testing.expectEqual(@as(u64, 987654321), try u.number(u.field(saved.value, "created")));
    try std.testing.expectEqual(@as(u64, 1337), try u.number(u.field(saved.value, "hostPid")));
    try std.testing.expectEqual(@as(u64, 555666777), try u.number(u.field(saved.value, "hostCreated")));
    try std.testing.expectEqual(@as(u64, 1), try u.number(u.field(saved.value, "state")));
    try std.testing.expect(u.yes(u.field(saved.value, "hookEnabled")));
    try std.testing.expect(!u.yes(u.field(saved.value, "hookBytesRestored")));
    try std.testing.expectEqual(@as(u64, 123456), try u.number(u.field(saved.value, "checkedTickMs")));
}
