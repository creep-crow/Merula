//! Read-only SOFA inventory and guarded library editing routes.
//!
//! The web host owns authentication and loopback checks.  This module only
//! handles the `/api/web/binaural/*` namespace and uses the same lock/atomic
//! writer as the playback configuration editor.
const std = @import("std");
const builtin = @import("builtin");
const u = @import("common.zig");
const config_file = @import("config_file.zig");
const backend = @import("backend.zig");
const validate_binaural = @import("validate_binaural.zig");
const module_guard = @import("module_guard.zig");

const child_timeout_ms: u32 = 30_000;
const scan_timeout_ms: u32 = 120_000;
const terminate_reap_timeout_ms: u32 = 2_000;
const max_scan_workers: u32 = 2;
const max_sync_subprocesses: usize = 2;
const max_scan_states: usize = 16;

const win_wait_object_0: u32 = 0x0000_0000;
const win_wait_object_1: u32 = win_wait_object_0 + 1;
const win_wait_abandoned: u32 = 0x0000_0080;
const win_wait_timeout: u32 = 0x0000_0102;
const win_wait_failed: u32 = 0xFFFF_FFFF;
const win_wait_slice_ms: u32 = 25;

const ChildWaitOutcome = enum {
    exited,
    cancelled,
    timed_out,
    wait_failed,
};

fn classifyWindowsWaitResult(wait_res: u32) ChildWaitOutcome {
    return switch (wait_res) {
        win_wait_object_0 => .exited,
        win_wait_timeout => .timed_out,
        else => .wait_failed,
    };
}

fn classifyWindowsMultiWaitResult(wait_res: u32, has_cancel_event: bool) ChildWaitOutcome {
    if (has_cancel_event and wait_res == win_wait_object_1) return .cancelled;
    return classifyWindowsWaitResult(wait_res);
}

fn inspectTimeoutMs(command: []const u8) u32 {
    if (std.mem.eql(u8, command, "inspect-sofa") or std.mem.eql(u8, command, "build-candidates")) {
        return scan_timeout_ms;
    }
    return child_timeout_ms;
}

pub const RequestContext = struct {
    home: []const u8,
    root: []const u8,
    backend_runtime_dir: []const u8 = "",
    fallback_web_dir: ?[]const u8 = null,
    allow_runtime_fallback: bool = false,
};

const SubprocessLimiter = struct {
    mutex: std.Thread.Mutex = .{},
    active: usize = 0,
    max_concurrent: usize = max_sync_subprocesses,

    fn tryAcquire(self: *SubprocessLimiter) bool {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (self.active >= self.max_concurrent) return false;
        self.active += 1;
        return true;
    }

    fn release(self: *SubprocessLimiter) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (self.active > 0) self.active -= 1;
    }

    fn currentActive(self: *SubprocessLimiter) usize {
        self.mutex.lock();
        defer self.mutex.unlock();
        return self.active;
    }
};

const ScanState = struct {
    id: u64,
    status: []const u8,
    results: []const u8,
    summary: []const u8,
    library_id: ?[]const u8 = null,
    library_revision: ?u64 = null,
    changed: bool = false,
    error_code: ?[]const u8 = null,
    owned: bool = true,

    fn deinit(self: *ScanState) void {
        if (self.owned) {
            u.a.free(self.status);
            u.a.free(self.results);
            u.a.free(self.summary);
            if (self.library_id) |lib_id| u.a.free(lib_id);
            if (self.error_code) |err_code| u.a.free(err_code);
        }
        self.* = undefined;
    }
};

const ActiveChild = struct {
    id: std.process.Child.Id,
    job: if (builtin.os.tag == .windows) ?u.c.HANDLE else void = if (builtin.os.tag == .windows) null else {},
    cancel_event: if (builtin.os.tag == .windows) ?u.c.HANDLE else void = if (builtin.os.tag == .windows) null else {},
};

const ScanRecord = struct {
    id: u64,
    status: []u8,
    results: []u8,
    summary: []u8,
    library_id: ?[]u8 = null,
    library_revision: ?u64 = null,
    changed: bool = false,
    error_code: ?[]u8 = null,
    cancel_requested: bool = false,
    committing: bool = false,
    active_child: ?ActiveChild = null,
    created_seq: u64 = 0,

    fn deinit(self: *ScanRecord) void {
        u.a.free(self.status);
        u.a.free(self.results);
        u.a.free(self.summary);
        if (self.library_id) |lib_id| u.a.free(lib_id);
        if (self.error_code) |err_code| u.a.free(err_code);
        self.* = undefined;
    }

    fn isRunning(self: *const ScanRecord) bool {
        return std.mem.eql(u8, self.status, "running");
    }
};

var scan_counter = std.atomic.Value(u64).init(0);
var scan_seq_counter = std.atomic.Value(u64).init(0);
var download_counter = std.atomic.Value(u64).init(0);
var compile_request_counter = std.atomic.Value(u64).init(0);

const CatalogPack = struct {
    id: []const u8,
    name: []const u8,
    region: []const u8,
    subject_count: u32,
    sample_rate_hz: u32,
    approx_size_mb: u32,
    license: []const u8,
    commercial_safe: bool,
    recommended_for_chinese: bool,
    source_url: []const u8,
};

const catalog_packs = [_]CatalogPack{
    .{
        .id = "sonicom-chinese-east-asian-48k",
        .name = "Extended SONICOM (Chinese & East Asian 48 kHz)",
        .region = "Chinese / East Asian",
        .subject_count = 51,
        .sample_rate_hz = 48_000,
        .approx_size_mb = 137,
        .license = "Research / mixed upstream notice (MIT in paper; All rights reserved in catalog; CC BY-SA 3.0 in SOFA header)",
        .commercial_safe = false,
        .recommended_for_chinese = true,
        .source_url = "https://transfer.ic.ac.uk:9090/#/2022_SONICOM-HRTF-DATASET/",
    },
    .{
        .id = "sadie2-v2-2-human-48k",
        .name = "SADIE II v2-2 (18 Human 48 kHz)",
        .region = "UK / High-Density Reference",
        .subject_count = 18,
        .sample_rate_hz = 48_000,
        .approx_size_mb = 170,
        .license = "Apache-2.0",
        .commercial_safe = true,
        .recommended_for_chinese = false,
        .source_url = "https://doi.org/10.5281/zenodo.12092466",
    },
    .{
        .id = "riec-east-asian-human-48k",
        .name = "RIEC (103 Japanese Human 48 kHz)",
        .region = "East Asian (Tohoku Univ., excl. dummy heads)",
        .subject_count = 103,
        .sample_rate_hz = 48_000,
        .approx_size_mb = 472,
        .license = "Non-profit academic / educational only (no commercial use or modified redistribution)",
        .commercial_safe = false,
        .recommended_for_chinese = true,
        .source_url = "https://www.riec.tohoku.ac.jp/pub/hrtf/index.html",
    },
    .{
        .id = "hutubs-measured-44k",
        .name = "HUTUBS (96 Subjects Measured 44.1 kHz)",
        .region = "Germany / Multi-Subject with Anthropometry",
        .subject_count = 96,
        .sample_rate_hz = 44_100,
        .approx_size_mb = 180,
        .license = "CC BY 4.0",
        .commercial_safe = true,
        .recommended_for_chinese = false,
        .source_url = "https://doi.org/10.14279/depositonce-8487",
    },
};

fn findCatalogPack(id: []const u8) ?CatalogPack {
    for (catalog_packs) |pack| {
        if (std.mem.eql(u8, pack.id, id)) return pack;
    }
    return null;
}

fn isDigitsOnly(text: []const u8) bool {
    if (text.len == 0 or text.len > 24) return false;
    for (text) |ch| {
        if (ch < '0' or ch > '9') return false;
    }
    return true;
}

fn resolveCatalogDestination(home: []const u8, raw: []const u8) ![]u8 {
    const trimmed = std.mem.trim(u8, raw, " \t\r\n");
    if (trimmed.len == 0) return error.InvalidPath;
    if (std.mem.startsWith(u8, trimmed, "\\") or std.mem.startsWith(u8, trimmed, "//")) return error.InvalidPath;
    if (hasShellMetacharacters(trimmed)) return error.InvalidPath;
    for (trimmed) |ch| {
        if (ch < 0x20) return error.InvalidPath;
    }
    if (std.mem.indexOfScalar(u8, trimmed, ':')) |colon_idx| {
        if (colon_idx != 1 or !module_guard.isWindowsDriveAbsolute(trimmed)) return error.InvalidPath;
    }
    var iter = std.mem.tokenizeAny(u8, trimmed, "\\/");
    while (iter.next()) |seg| {
        if (std.mem.eql(u8, seg, ".") or std.mem.eql(u8, seg, "..")) return error.InvalidPath;
    }

    const resolved_home = if (module_guard.isWindowsDriveAbsolute(home))
        try u.a.dupe(u8, home)
    else
        std.fs.path.resolve(u.a, &.{home}) catch return error.InvalidPath;
    defer u.a.free(resolved_home);

    const is_abs = if (builtin.os.tag == .windows)
        module_guard.isWindowsDriveAbsolute(trimmed)
    else
        module_guard.isPosixAbsolute(trimmed);
    const candidate = if (is_abs)
        try u.a.dupe(u8, trimmed)
    else
        try u.join(&.{ resolved_home, trimmed });
    defer u.a.free(candidate);

    const verified = module_guard.resolveConfinedDirectoryNoReparse(u.a, resolved_home, candidate) catch return error.InvalidPath;
    errdefer u.a.free(verified);
    if (hasShellMetacharacters(verified)) return error.InvalidPath;
    return verified;
}

fn countSofaFiles(dir_path: []const u8) usize {
    var dir = std.fs.cwd().openDir(dir_path, .{ .iterate = true }) catch return 0;
    defer dir.close();
    var count: usize = 0;
    var iter = dir.iterate();
    while (iter.next() catch null) |entry| {
        if (entry.kind == .file and std.ascii.endsWithIgnoreCase(entry.name, ".sofa")) {
            count += 1;
        }
    }
    return count;
}

fn nextDownloadId() u64 {
    const now: u64 = @intCast(std.time.milliTimestamp());
    const serial = download_counter.fetchAdd(1, .monotonic) + 1;
    return now * 1000 + serial % 1000;
}

fn resolveCatalogScript(ctx: RequestContext) ![]u8 {
    const candidates = [_][]const []const u8{
        &.{ ctx.root, "modules", "zig-scheduler", "Download-SofaCatalog.ps1" },
        &.{ ctx.root, "Download-SofaCatalog.ps1" },
        &.{ ctx.root, "build", "nsp-product", "Download-SofaCatalog.ps1" },
    };
    for (candidates) |parts| {
        const joined = try u.join(parts);
        defer u.a.free(joined);
        if (module_guard.resolveConfinedFileNoReparse(u.a, ctx.root, joined)) |verified| {
            return verified;
        } else |_| {}
    }
    var exe_dir_buf: [std.fs.max_path_bytes]u8 = undefined;
    if (std.fs.selfExeDirPath(&exe_dir_buf)) |exe_dir| {
        const joined = try u.join(&.{ exe_dir, "Download-SofaCatalog.ps1" });
        defer u.a.free(joined);
        if (module_guard.resolveConfinedFileNoReparse(u.a, exe_dir, joined)) |verified| {
            return verified;
        } else |_| {}
    } else |_| {}
    return error.CatalogDownloaderMissing;
}

const CatalogDownloadJob = struct {
    home: []u8,
    root: []u8,
    backend_runtime_dir: []u8,
    script_path: []u8,
    pack_id: []u8,
    library_name: []u8,
    destination: []u8,
    status_path: []u8,
    cancel_path: []u8,
    libraries_path: []u8,
    download_id: u64,
    auto_scan: bool,

    fn deinit(self: *CatalogDownloadJob) void {
        u.a.free(self.home);
        u.a.free(self.root);
        u.a.free(self.backend_runtime_dir);
        u.a.free(self.script_path);
        u.a.free(self.pack_id);
        u.a.free(self.library_name);
        u.a.free(self.destination);
        u.a.free(self.status_path);
        u.a.free(self.cancel_path);
        u.a.free(self.libraries_path);
        u.a.destroy(self);
    }

    fn writeStatus(
        self: *const CatalogDownloadJob,
        status: []const u8,
        completed: usize,
        total: usize,
        current_file: []const u8,
        downloaded_bytes: u64,
        library_id: ?[]const u8,
        err_msg: ?[]const u8,
    ) void {
        const payload = u.json(.{
            .downloadId = self.download_id,
            .packId = self.pack_id,
            .status = status,
            .completed = completed,
            .total = total,
            .currentFile = current_file,
            .downloadedBytes = downloaded_bytes,
            .destination = self.destination,
            .libraryId = library_id,
            .@"error" = err_msg,
        }) catch return;
        defer u.a.free(payload);
        writeUnlockedAtomic(self.status_path, payload) catch {};
    }

    fn run(self: *CatalogDownloadJob) void {
        defer self.deinit();
        const verified_dest_pre = resolveCatalogDestination(self.home, self.destination) catch {
            self.writeStatus("failed", 0, 0, "", 0, null, "InvalidPath");
            return;
        };
        defer u.a.free(verified_dest_pre);

        const resolved_home = (if (module_guard.isWindowsDriveAbsolute(self.home))
            u.a.dupe(u8, self.home)
        else
            std.fs.path.resolve(u.a, &.{self.home})) catch {
            self.writeStatus("failed", 0, 0, "", 0, null, "InvalidPath");
            return;
        };
        defer u.a.free(resolved_home);

        // Create (step-by-step without reparse) and pin the destination directory handle
        // for the full download -> scan -> upsert lifecycle to block delete/rename-to-junction TOCTOU.
        var dest_pin = module_guard.pinConfinedDirectoryNoReparse(u.a, resolved_home, verified_dest_pre) catch {
            self.writeStatus("failed", 0, 0, "", 0, null, "InvalidPath");
            return;
        };
        defer dest_pin.deinit();

        const ps = module_guard.systemPowerShellPath(u.a) catch {
            self.writeStatus("failed", 0, 0, "", 0, null, "PowerShellUnavailable");
            return;
        };
        defer u.a.free(ps);

        var argv = [_][]const u8{
            ps,
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            self.script_path,
            "-PackId",
            self.pack_id,
            "-Destination",
            dest_pin.canonical_path,
            "-AllowedRoot",
            resolved_home,
            "-StatusFile",
            self.status_path,
            "-CancelFile",
            self.cancel_path,
        };
        var child = std.process.Child.init(&argv, u.a);
        child.stdin_behavior = .Ignore;
        child.stdout_behavior = .Ignore;
        child.stderr_behavior = .Ignore;
        const term = child.spawnAndWait() catch {
            self.writeStatus("failed", 0, 0, "", 0, null, "DownloadSpawnFailed");
            return;
        };
        const exit_code: ?u32 = switch (term) {
            .Exited => |code| code,
            else => null,
        };
        const was_cancelled = blk: {
            std.fs.cwd().access(self.cancel_path, .{}) catch break :blk false;
            break :blk true;
        };
        if (was_cancelled or exit_code == 2) {
            self.writeStatus("cancelled", 0, 0, "", 0, null, null);
            return;
        }
        if (exit_code != 0) {
            if (u.read(self.status_path)) |existing| {
                defer u.a.free(existing);
                if (std.mem.indexOf(u8, existing, "\"failed\"") != null) return;
            } else |_| {}
            self.writeStatus("failed", 0, 0, "", 0, null, "CatalogDownloadFailed");
            return;
        }

        dest_pin.verifyStillConfined(u.a, resolved_home) catch {
            self.writeStatus("failed", 0, 0, "", 0, null, "InvalidPath");
            return;
        };
        const verified_dest_post = resolveCatalogDestination(self.home, dest_pin.canonical_path) catch {
            self.writeStatus("failed", 0, 0, "", 0, null, "InvalidPath");
            return;
        };
        defer u.a.free(verified_dest_post);

        const file_count = countSofaFiles(verified_dest_post);
        var downloaded_bytes: u64 = 0;
        if (u.read(self.status_path)) |existing| {
            defer u.a.free(existing);
            if (u.parse(existing)) |parsed_const| {
                var parsed = parsed_const;
                defer parsed.deinit();
                downloaded_bytes = u.number(u.field(parsed.value, "downloadedBytes")) catch 0;
            } else |_| {}
        } else |_| {}

        if (!self.auto_scan) {
            self.writeStatus("complete", file_count, file_count, "", downloaded_bytes, null, null);
            return;
        }

        self.writeStatus("scanning", file_count, file_count, "inspect-sofa", downloaded_bytes, null, null);
        const scan_body = u.json(.{
            .mode = "directory",
            .inputs = [_][]const u8{verified_dest_post},
            .root = verified_dest_post,
            .name = self.library_name,
            .enabled = true,
        }) catch {
            self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "ScanRequestBuildFailed");
            return;
        };
        defer u.a.free(scan_body);

        const req_ctx = RequestContext{
            .home = self.home,
            .root = self.root,
            .backend_runtime_dir = self.backend_runtime_dir,
        };
        const ndjson_stdout = runInspectSubprocess(req_ctx, "inspect-sofa", scan_body, null) catch |err| switch (err) {
            error.BinauralInspectTimeout => {
                self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "BinauralInspectTimeout");
                return;
            },
            else => null,
        };
        if (ndjson_stdout) |stdout| {
            defer u.a.free(stdout);
            var inspected = parseInspectedLibrary(stdout, scan_body, null) catch {
                self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "BinauralInspectFailed");
                return;
            } orelse {
                self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "BinauralInspectFailed");
                return;
            };
            defer inspected.deinit();
            dest_pin.verifyStillConfined(u.a, resolved_home) catch {
                self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "InvalidPath");
                return;
            };
            const verified_dest_commit = resolveCatalogDestination(self.home, dest_pin.canonical_path) catch {
                self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "InvalidPath");
                return;
            };
            defer u.a.free(verified_dest_commit);
            _ = upsertLibrary(self.libraries_path, &inspected.library_value) catch {
                self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "LibrarySaveFailed");
                return;
            };
            const lib_id: ?[]const u8 = if (inspected.id.len != 0) inspected.id else self.library_name;
            self.writeStatus("complete", file_count, file_count, "", downloaded_bytes, lib_id, null);
        } else {
            self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "BinauralInspectFailed");
        }
    }
};
var scan_states: [max_scan_states]?ScanRecord = [_]?ScanRecord{null} ** max_scan_states;
var scan_mutex: std.Thread.Mutex = .{};
var scan_commit_cond: std.Thread.Condition = .{};
var posix_write_mutex: std.Thread.Mutex = .{};
var sync_subprocess_limiter: SubprocessLimiter = .{};
var scan_pool_mutex: std.Thread.Mutex = .{};
var scan_pool: std.Thread.Pool = undefined;
var scan_pool_initialized: bool = false;
var audition_inflight = std.atomic.Value(usize).init(0);

fn ensureScanPool() !*std.Thread.Pool {
    scan_pool_mutex.lock();
    defer scan_pool_mutex.unlock();
    if (!scan_pool_initialized) {
        try scan_pool.init(.{ .allocator = u.a, .n_jobs = max_scan_workers });
        scan_pool_initialized = true;
    }
    return &scan_pool;
}

/// Cancels any active background SOFA scans and cleanly drains the dedicated
/// scan worker pool. Safe to call even if no scan was ever started.
pub fn shutdown() void {
    {
        scan_mutex.lock();
        defer scan_mutex.unlock();
        for (&scan_states) |*slot| {
            if (slot.*) |*record| {
                if (record.isRunning() and !record.committing) {
                    record.cancel_requested = true;
                    if (u.a.dupe(u8, "cancelled")) |cancelled_status| {
                        u.a.free(record.status);
                        record.status = cancelled_status;
                    } else |_| {}
                    if (record.active_child) |child_id| {
                        terminateChildProcess(child_id);
                    }
                }
            }
        }
    }
    scan_pool_mutex.lock();
    defer scan_pool_mutex.unlock();
    if (scan_pool_initialized) {
        scan_pool.deinit();
        scan_pool_initialized = false;
    }
}

fn jsonPath(ctx: RequestContext, name: []const u8) ![]u8 {
    return u.join(&.{ ctx.home, name });
}

fn sendRawResponse(stream: std.net.Stream, code: u16, content_type: []const u8, bytes: []const u8) !void {
    if (builtin.os.tag == .windows) {
        try backend.sendResponse(stream, code, content_type, bytes);
    } else {
        const headers = try u.fmt(
            "HTTP/1.1 {d} Result\r\nContent-Type: {s}\r\nContent-Length: {d}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n",
            .{ code, content_type, bytes.len },
        );
        defer u.a.free(headers);
        try stream.writer().writeAll(headers);
        try stream.writer().writeAll(bytes);
    }
}

fn sendRawJson(stream: std.net.Stream, code: u16, bytes: []const u8) !void {
    try sendRawResponse(stream, code, "application/json; charset=utf-8", bytes);
}

fn pathIsUnder(path: []const u8, base: []const u8) bool {
    if (path.len < base.len) return false;
    const prefix_matches = if (builtin.os.tag == .windows)
        std.ascii.eqlIgnoreCase(path[0..base.len], base)
    else
        std.mem.eql(u8, path[0..base.len], base);
    if (!prefix_matches) return false;
    if (path.len == base.len) return true;
    if (base.len > 0 and (base[base.len - 1] == '/' or (builtin.os.tag == .windows and base[base.len - 1] == '\\'))) {
        return true;
    }
    return path[base.len] == '/' or (builtin.os.tag == .windows and path[base.len] == '\\');
}

/// Return the registered SOFA library root containing an external profile.
/// Scanning deliberately permits a user-selected directory, so playback and
/// audition must consult the persisted library rather than limiting files to
/// the install/runtime roots. The caller owns the returned path.
fn managedSofaRoot(ctx: RequestContext, resolved: []const u8) !?[]u8 {
    const manifest = jsonPath(ctx, "sofa-libraries.json") catch return null;
    defer u.a.free(manifest);
    const bytes = u.read(manifest) catch return null;
    defer u.a.free(bytes);
    var document = u.parse(bytes) catch return null;
    defer document.deinit();
    const libraries = u.field(document.value, "libraries");
    if (libraries != .array) return null;
    for (libraries.array.items) |library| {
        if (u.field(library, "enabled") == .bool and !u.yes(u.field(library, "enabled"))) continue;
        for ([_][]const u8{ "root", "path" }) |field_name| {
            const raw = u.string(u.field(library, field_name)) catch "";
            if (raw.len == 0) continue;
            const base = std.fs.path.resolve(u.a, &.{ ctx.home, raw }) catch continue;
            if (pathIsUnder(resolved, base)) return base;
            u.a.free(base);
        }
        if (u.field(library, "inputs") == .array) for (u.field(library, "inputs").array.items) |input| {
            const raw = u.string(input) catch continue;
            if (raw.len == 0) continue;
            const input_path = std.fs.path.resolve(u.a, &.{ ctx.home, raw }) catch continue;
            const parent = std.fs.path.dirname(input_path) orelse {
                u.a.free(input_path);
                continue;
            };
            if (pathIsUnder(resolved, parent)) {
                const owned_parent = u.a.dupe(u8, parent) catch {
                    u.a.free(input_path);
                    return null;
                };
                u.a.free(input_path);
                return owned_parent;
            }
            u.a.free(input_path);
        };
    }
    return null;
}

fn pathUnderHome(ctx: RequestContext, raw: []const u8, allow_managed_sofa: bool) ![]u8 {
    if (raw.len == 0 or std.mem.startsWith(u8, raw, "\\") or std.mem.startsWith(u8, raw, "//")) return error.InvalidPath;
    const resolved = try std.fs.path.resolve(u.a, &.{ ctx.home, raw });
    errdefer u.a.free(resolved);
    const home = try std.fs.path.resolve(u.a, &.{ctx.home});
    defer u.a.free(home);
    const root = try std.fs.path.resolve(u.a, &.{ctx.root});
    defer u.a.free(root);
    const in_home = pathIsUnder(resolved, home);
    const in_root = pathIsUnder(resolved, root);
    const managed_root = if (allow_managed_sofa and !in_home and !in_root) try managedSofaRoot(ctx, resolved) else null;
    errdefer if (managed_root) |base| u.a.free(base);
    if (!in_home and !in_root and managed_root == null) return error.InvalidPath;
    if (std.fs.cwd().statFile(resolved)) |stat| {
        if (stat.kind == .file) {
            if (builtin.os.tag == .windows) {
                const base = if (in_home) home else if (in_root) root else managed_root.?;
                const verified = module_guard.resolveConfinedFileNoReparse(u.a, base, resolved) catch return error.InvalidPath;
                if (managed_root) |owned| u.a.free(owned);
                u.a.free(resolved);
                return verified;
            }
            if (managed_root) |owned| u.a.free(owned);
            return resolved;
        }
    } else |_| {}
    if (managed_root) |owned| u.a.free(owned);
    if (!in_home and !in_root) return error.InvalidPath;
    return resolved;
}

fn forbiddenPiiKey(key: []const u8) bool {
    const forbidden = [_][]const u8{ "path", "sofapath", "brirpath", "sofafile", "brirfile", "sofa_path", "brir_path", "file", "firfile", "fir_file", "filepath", "fullpath", "filename", "root", "inputs", "name", "label", "email", "user", "username", "hostname", "devicename", "directory", "folder", "manifest", "home", "dir", "uri", "url" };
    for (forbidden) |item| if (std.ascii.eqlIgnoreCase(key, item)) return true;
    return false;
}

fn pathLike(value: []const u8) bool {
    const lower = std.ascii.allocLowerString(u.a, value) catch return true;
    defer u.a.free(lower);
    return std.mem.indexOf(u8, lower, ":\\") != null or std.mem.indexOf(u8, lower, ":/") != null or std.mem.indexOf(u8, lower, "\\") != null or std.mem.indexOf(u8, lower, "/users/") != null or std.mem.indexOf(u8, lower, "/home/") != null or std.mem.indexOf(u8, lower, "/tmp/") != null or std.mem.indexOf(u8, lower, "/var/") != null or std.mem.indexOf(u8, lower, "/etc/") != null or std.mem.startsWith(u8, lower, "~/") or std.mem.startsWith(u8, lower, "file://") or std.mem.indexOf(u8, lower, "..\\") != null or std.mem.indexOf(u8, lower, "../") != null or std.mem.endsWith(u8, lower, ".sofa") or std.mem.endsWith(u8, lower, ".wav");
}

fn containsPii(value: u.Value) bool {
    return switch (value) {
        .string => |text| pathLike(text),
        .array => |items| for (items.items) |item| {
            if (containsPii(item)) break true;
        } else false,
        .object => |object| blk: {
            var iterator = object.iterator();
            while (iterator.next()) |entry| {
                if (forbiddenPiiKey(entry.key_ptr.*) or containsPii(entry.value_ptr.*)) break :blk true;
            }
            break :blk false;
        },
        else => false,
    };
}

fn send(stream: std.net.Stream, code: u16, value: anytype) !void {
    const bytes = try u.json(value);
    defer u.a.free(bytes);
    try sendRawJson(stream, code, bytes);
}

fn parseJsonObject(body: []const u8) !std.json.Parsed(u.Value) {
    if (body.len == 0) return error.InvalidRequest;
    var parsed = u.parse(body) catch return error.InvalidRequest;
    if (parsed.value != .object) {
        parsed.deinit();
        return error.InvalidRequest;
    }
    return parsed;
}

fn parseRequestObject(stream: std.net.Stream, body: []const u8) !?std.json.Parsed(u.Value) {
    return parseJsonObject(body) catch {
        try send(stream, 400, .{ .@"error" = "InvalidRequest" });
        return null;
    };
}

const InspectDispatchOptions = struct {
    failure_error_code: []const u8 = "BinauralInspectFailed",
    scan_id: ?u64 = null,
};

const InspectFailure = struct {
    status_code: u16,
    error_code: []const u8,
    remember_failed_scan: bool,
};

fn classifyInspectFailure(err: ?anyerror, options: InspectDispatchOptions) InspectFailure {
    if (err) |e| {
        if (e == error.BinauralInspectTimeout) {
            return .{
                .status_code = 504,
                .error_code = "BinauralInspectTimeout",
                .remember_failed_scan = false,
            };
        }
    }
    return .{
        .status_code = 502,
        .error_code = options.failure_error_code,
        .remember_failed_scan = options.scan_id != null,
    };
}

fn sendInspectFailure(stream: std.net.Stream, err: ?anyerror, options: InspectDispatchOptions) !void {
    const failure = classifyInspectFailure(err, options);
    if (options.scan_id) |scan_id| {
        if (failure.remember_failed_scan) {
            try rememberScan(scan_id, "failed", "[]", "{}");
        }
        try send(stream, failure.status_code, .{
            .@"error" = failure.error_code,
            .scanId = scan_id,
            .status = "failed",
        });
    } else {
        try send(stream, failure.status_code, .{ .@"error" = failure.error_code });
    }
}

fn dispatchInspect(
    ctx: RequestContext,
    stream: std.net.Stream,
    command: []const u8,
    body: []const u8,
    options: InspectDispatchOptions,
) !?[]u8 {
    const result = runInspectSubprocess(ctx, command, body, null) catch |err| {
        try sendInspectFailure(stream, err, options);
        return null;
    };
    if (result) |payload| return payload;
    try sendInspectFailure(stream, null, options);
    return null;
}

const FinalizedScan = struct {
    revision: u64,
    parsed: std.json.Parsed(u.Value),

    fn deinit(self: *FinalizedScan) void {
        self.parsed.deinit();
        self.* = undefined;
    }
};

fn persistAndRememberScan(libraries_path: []const u8, scan_id: u64, metadata: []const u8) !FinalizedScan {
    var parsed = try u.parse(metadata);
    errdefer parsed.deinit();
    if (parsed.value != .object) return error.InvalidLibraryPatch;
    const revision = try upsertLibrary(libraries_path, &parsed.value);
    const results = try u.json(u.field(parsed.value, "results"));
    defer u.a.free(results);
    const summary = try u.json(u.field(parsed.value, "summary"));
    defer u.a.free(summary);
    try rememberScan(scan_id, "complete", results, summary);
    try parsed.value.object.put("revision", .{ .integer = @intCast(revision) });
    return .{ .revision = revision, .parsed = parsed };
}

fn readOrEmpty(path: []const u8, field_name: []const u8) ![]u8 {
    const bytes = u.read(path) catch |err| switch (err) {
        error.FileNotFound => return u.fmt("{{\"revision\":0,\"{s}\":[]}}", .{field_name}),
        else => return err,
    };
    return bytes;
}

fn writeAtomicPosix(path: []const u8, bytes: []const u8) !void {
    if (std.fs.path.dirname(path)) |parent| {
        try std.fs.cwd().makePath(parent);
    }
    var nonce: [8]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    const tmp = try u.fmt("{s}.{s}.tmp", .{ path, std.fmt.fmtSliceHexLower(&nonce) });
    defer u.a.free(tmp);
    const file = try std.fs.cwd().createFile(tmp, .{});
    {
        errdefer file.close();
        try file.writeAll(bytes);
    }
    file.close();
    errdefer std.fs.cwd().deleteFile(tmp) catch {};
    try std.fs.cwd().rename(tmp, path);
}

const FileWriteGuard = if (builtin.os.tag == .windows) struct {
    lock: config_file.WriteLock,

    fn acquire(path: []const u8) !@This() {
        return .{ .lock = try config_file.WriteLock.acquire(path) };
    }

    fn release(self: *@This()) void {
        self.lock.release();
    }
} else struct {
    fn acquire(_: []const u8) !@This() {
        posix_write_mutex.lock();
        return .{};
    }

    fn release(_: *@This()) void {
        posix_write_mutex.unlock();
    }
};

fn writeUnlockedAtomic(path: []const u8, bytes: []const u8) !void {
    if (builtin.os.tag == .windows) {
        try u.write(path, bytes);
    } else {
        try writeAtomicPosix(path, bytes);
    }
}

fn writeLocked(path: []const u8, bytes: []const u8) !void {
    var guard = try FileWriteGuard.acquire(path);
    defer guard.release();
    try writeUnlockedAtomic(path, bytes);
}

fn writeTempRequestFile(path: []const u8, bytes: []const u8) !void {
    if (builtin.os.tag == .windows) {
        try u.writeAtomicNoSync(path, bytes);
    } else {
        try writeAtomicPosix(path, bytes);
    }
}

fn writeJsonLocked(path: []const u8, value: anytype) !void {
    const bytes = try u.json(value);
    defer u.a.free(bytes);
    try writeLocked(path, bytes);
}

fn scanId() u64 {
    const now: u64 = @intCast(std.time.milliTimestamp());
    const serial = scan_counter.fetchAdd(1, .monotonic) + 1;
    return now * 1000 + serial % 1000;
}

fn findScanSlotLocked(id: u64) ?usize {
    for (scan_states, 0..) |entry, idx| {
        if (entry) |state| {
            if (state.id == id) return idx;
        }
    }
    return null;
}

fn allocateScanSlotLocked() ?usize {
    for (scan_states, 0..) |entry, idx| {
        if (entry == null) return idx;
    }
    var oldest_idx: ?usize = null;
    var oldest_seq: u64 = std.math.maxInt(u64);
    for (scan_states, 0..) |entry, idx| {
        if (entry) |state| {
            if (!state.isRunning() and state.created_seq < oldest_seq) {
                oldest_seq = state.created_seq;
                oldest_idx = idx;
            }
        }
    }
    return oldest_idx;
}

fn registerRunningScan(id: u64, rescan_library_id: ?[]const u8) !void {
    const owned_status = try u.a.dupe(u8, "running");
    errdefer u.a.free(owned_status);
    const owned_results = try u.a.dupe(u8, "[]");
    errdefer u.a.free(owned_results);
    const owned_summary = try u.a.dupe(u8, "{}");
    errdefer u.a.free(owned_summary);
    const owned_lib_id: ?[]u8 = if (rescan_library_id) |lib_id| try u.a.dupe(u8, lib_id) else null;
    errdefer if (owned_lib_id) |lib_id| u.a.free(lib_id);

    scan_mutex.lock();
    defer scan_mutex.unlock();
    const slot = allocateScanSlotLocked() orelse return error.ScanQueueFull;
    if (scan_states[slot]) |*old| old.deinit();
    scan_states[slot] = .{
        .id = id,
        .status = owned_status,
        .results = owned_results,
        .summary = owned_summary,
        .library_id = owned_lib_id,
        .created_seq = scan_seq_counter.fetchAdd(1, .monotonic) + 1,
    };
}

fn rememberScan(id: u64, status: []const u8, results: []const u8, summary: []const u8) !void {
    const owned_status = try u.a.dupe(u8, status);
    errdefer u.a.free(owned_status);
    const owned_results = try u.a.dupe(u8, results);
    errdefer u.a.free(owned_results);
    const owned_summary = try u.a.dupe(u8, summary);
    errdefer u.a.free(owned_summary);
    scan_mutex.lock();
    defer scan_mutex.unlock();
    const slot = findScanSlotLocked(id) orelse allocateScanSlotLocked() orelse @as(usize, @intCast(id % scan_states.len));
    if (scan_states[slot]) |*old| old.deinit();
    scan_states[slot] = .{
        .id = id,
        .status = owned_status,
        .results = owned_results,
        .summary = owned_summary,
        .created_seq = scan_seq_counter.fetchAdd(1, .monotonic) + 1,
    };
}

fn beginScanCommit(id: u64) bool {
    scan_mutex.lock();
    defer scan_mutex.unlock();
    const slot = findScanSlotLocked(id) orelse return false;
    const record = &scan_states[slot].?;
    if (record.cancel_requested or !record.isRunning()) return false;
    record.committing = true;
    return true;
}

fn completeScan(
    id: u64,
    results: []const u8,
    summary: []const u8,
    library_id: ?[]const u8,
    library_revision: u64,
    changed: bool,
) !void {
    const owned_status = try u.a.dupe(u8, "complete");
    errdefer u.a.free(owned_status);
    const owned_results = try u.a.dupe(u8, results);
    errdefer u.a.free(owned_results);
    const owned_summary = try u.a.dupe(u8, summary);
    errdefer u.a.free(owned_summary);
    const owned_lib_id: ?[]u8 = if (library_id) |lib_id| try u.a.dupe(u8, lib_id) else null;
    errdefer if (owned_lib_id) |lib_id| u.a.free(lib_id);

    var notify_commit = false;
    defer if (notify_commit) scan_commit_cond.broadcast();

    scan_mutex.lock();
    defer scan_mutex.unlock();
    const slot = findScanSlotLocked(id) orelse {
        u.a.free(owned_status);
        u.a.free(owned_results);
        u.a.free(owned_summary);
        if (owned_lib_id) |lib_id| u.a.free(lib_id);
        return;
    };
    const record = &scan_states[slot].?;
    if (record.committing) {
        record.committing = false;
        notify_commit = true;
    }
    if (record.cancel_requested) {
        u.a.free(owned_status);
        u.a.free(owned_results);
        u.a.free(owned_summary);
        if (owned_lib_id) |lib_id| u.a.free(lib_id);
        return;
    }
    u.a.free(record.status);
    u.a.free(record.results);
    u.a.free(record.summary);
    if (record.library_id) |old_id| u.a.free(old_id);
    if (record.error_code) |old_err| u.a.free(old_err);
    record.status = owned_status;
    record.results = owned_results;
    record.summary = owned_summary;
    record.library_id = owned_lib_id;
    record.library_revision = library_revision;
    record.changed = changed;
    record.error_code = null;
}

fn failScan(id: u64, error_code: []const u8) void {
    const owned_status = u.a.dupe(u8, "failed") catch null;
    const owned_error = if (owned_status != null) u.a.dupe(u8, error_code) catch null else null;
    var notify_commit = false;
    defer if (notify_commit) scan_commit_cond.broadcast();

    scan_mutex.lock();
    defer scan_mutex.unlock();
    const slot = findScanSlotLocked(id) orelse {
        if (owned_status) |s| u.a.free(s);
        if (owned_error) |e| u.a.free(e);
        return;
    };
    const record = &scan_states[slot].?;
    if (record.committing) {
        record.committing = false;
        notify_commit = true;
    }
    if (record.cancel_requested or owned_status == null or owned_error == null) {
        if (owned_status) |s| u.a.free(s);
        if (owned_error) |e| u.a.free(e);
        return;
    }
    u.a.free(record.status);
    if (record.error_code) |old_err| u.a.free(old_err);
    record.status = owned_status.?;
    record.error_code = owned_error.?;
}

fn isScanCancelled(id: u64) bool {
    scan_mutex.lock();
    defer scan_mutex.unlock();
    const slot = findScanSlotLocked(id) orelse return true;
    return scan_states[slot].?.cancel_requested;
}

fn createKillOnCloseJob(child_id: std.process.Child.Id) if (builtin.os.tag == .windows) ?u.c.HANDLE else void {
    if (builtin.os.tag != .windows) return {};
    if (builtin.is_test and test_disable_windows_job) return null;
    const job = u.c.CreateJobObjectW(null, null) orelse return null;
    var info = std.mem.zeroes(u.c.JOBOBJECT_EXTENDED_LIMIT_INFORMATION);
    info.BasicLimitInformation.LimitFlags = u.c.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if (u.c.SetInformationJobObject(
        job,
        u.c.JobObjectExtendedLimitInformation,
        &info,
        @sizeOf(u.c.JOBOBJECT_EXTENDED_LIMIT_INFORMATION),
    ) == 0) {
        _ = u.c.CloseHandle(job);
        return null;
    }
    if (u.c.AssignProcessToJobObject(job, @ptrCast(child_id)) == 0) {
        _ = u.c.CloseHandle(job);
        return null;
    }
    return job;
}

fn closeWindowsJob(job_ptr: *if (builtin.os.tag == .windows) ?u.c.HANDLE else void) void {
    if (builtin.os.tag != .windows) return;
    if (job_ptr.*) |job| {
        _ = u.c.TerminateJobObject(job, 1);
        _ = u.c.CloseHandle(job);
        job_ptr.* = null;
    }
}

fn posixSetPgid(pid: std.posix.pid_t, pgid: std.posix.pid_t) void {
    if (builtin.os.tag == .linux) {
        _ = std.os.linux.syscall2(.setpgid, @bitCast(@as(isize, pid)), @bitCast(@as(isize, pgid)));
    } else if (builtin.os.tag != .windows and builtin.link_libc) {
        const c_pgid = struct {
            extern "c" fn setpgid(p: std.posix.pid_t, g: std.posix.pid_t) c_int;
        };
        _ = c_pgid.setpgid(pid, pgid);
    }
}

fn setPosixFdNonBlocking(fd: std.posix.fd_t) void {
    if (builtin.os.tag == .windows) return;
    const flags = std.posix.fcntl(fd, std.posix.F.GETFL, 0) catch return;
    var o_flags: std.posix.O = @bitCast(@as(u32, @truncate(flags)));
    o_flags.NONBLOCK = true;
    const updated: u32 = @bitCast(o_flags);
    _ = std.posix.fcntl(fd, std.posix.F.SETFL, @as(usize, updated)) catch {};
}

fn spawnPosixInNewProcessGroup(
    allocator: std.mem.Allocator,
    argv: []const []const u8,
    child: *std.process.Child,
) !void {
    if (builtin.os.tag == .windows) unreachable;
    if (argv.len == 0) return error.InvalidArgv;

    var arena_state = std.heap.ArenaAllocator.init(allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();

    const argv_buf = try arena.allocSentinel(?[*:0]const u8, argv.len, null);
    for (argv, 0..) |arg, i| {
        argv_buf[i] = (try arena.dupeZ(u8, arg)).ptr;
    }

    const envp: [*:null]const ?[*:0]const u8 = blk: {
        if (builtin.link_libc) {
            break :blk (try std.process.createEnvironFromExisting(arena, std.c.environ, .{})).ptr;
        } else {
            break :blk (try std.process.createEnvironFromExisting(arena, @ptrCast(std.os.environ.ptr), .{})).ptr;
        }
    };

    const stdout_pipe = try std.posix.pipe2(.{ .CLOEXEC = true });
    errdefer {
        std.posix.close(stdout_pipe[0]);
        std.posix.close(stdout_pipe[1]);
    }
    const stderr_pipe = try std.posix.pipe2(.{ .CLOEXEC = true });
    errdefer {
        std.posix.close(stderr_pipe[0]);
        std.posix.close(stderr_pipe[1]);
    }
    const exec_pipe = try std.posix.pipe2(.{ .CLOEXEC = true });
    errdefer {
        std.posix.close(exec_pipe[0]);
        std.posix.close(exec_pipe[1]);
    }
    const dev_null_fd = try std.posix.openZ("/dev/null", .{ .ACCMODE = .RDONLY, .CLOEXEC = true }, 0);
    errdefer std.posix.close(dev_null_fd);

    const pid_result = try std.posix.fork();
    if (pid_result == 0) {
        // Put the child into its own process group (pgid == child pid) before exec
        // so killing -pgid terminates shell-wrapped grandchildren as well.
        posixSetPgid(0, 0);
        std.posix.dup2(dev_null_fd, std.posix.STDIN_FILENO) catch {
            _ = std.posix.write(exec_pipe[1], "1") catch {};
            std.posix.exit(127);
        };
        std.posix.dup2(stdout_pipe[1], std.posix.STDOUT_FILENO) catch {
            _ = std.posix.write(exec_pipe[1], "1") catch {};
            std.posix.exit(127);
        };
        std.posix.dup2(stderr_pipe[1], std.posix.STDERR_FILENO) catch {
            _ = std.posix.write(exec_pipe[1], "1") catch {};
            std.posix.exit(127);
        };
        std.posix.close(stdout_pipe[0]);
        std.posix.close(stderr_pipe[0]);
        std.posix.close(exec_pipe[0]);

        const exec_err = std.posix.execvpeZ_expandArg0(.no_expand, argv_buf.ptr[0].?, argv_buf.ptr, envp);
        const marker = [_]u8{@max(@as(u8, @truncate(@intFromError(exec_err))), 1)};
        _ = std.posix.write(exec_pipe[1], &marker) catch {};
        std.posix.exit(127);
    }

    const pid: std.posix.pid_t = @intCast(pid_result);
    // Race-free POSIX pattern: also setpgid from parent so the process group exists
    // immediately even if the child has not executed its setpgid yet.
    posixSetPgid(pid, pid);

    std.posix.close(dev_null_fd);
    std.posix.close(stdout_pipe[1]);
    std.posix.close(stderr_pipe[1]);
    std.posix.close(exec_pipe[1]);

    var exec_err_byte: [1]u8 = undefined;
    const n = std.posix.read(exec_pipe[0], &exec_err_byte) catch 1;
    std.posix.close(exec_pipe[0]);
    if (n != 0) {
        std.posix.close(stdout_pipe[0]);
        std.posix.close(stderr_pipe[0]);
        _ = std.posix.waitpid(pid, 0);
        return error.ChildSpawnFailed;
    }

    child.id = pid;
    child.stdin = null;
    setPosixFdNonBlocking(stdout_pipe[0]);
    setPosixFdNonBlocking(stderr_pipe[0]);
    child.stdout = .{ .handle = stdout_pipe[0] };
    child.stderr = .{ .handle = stderr_pipe[0] };
    child.err_pipe = null;
}

fn terminatePosixProcessGroup(active: ActiveChild) void {
    if (builtin.os.tag == .windows) return;
    if (active.id > 1) {
        std.posix.kill(-active.id, std.posix.SIG.KILL) catch {};
    }
}

fn terminateChildProcess(active: ActiveChild) void {
    if (builtin.os.tag == .windows) {
        if (active.cancel_event) |ev| {
            _ = u.c.SetEvent(ev);
        }
        if (active.job) |job| {
            _ = u.c.TerminateJobObject(job, 1);
        }
        _ = u.c.TerminateProcess(@ptrCast(active.id), 1);
    } else {
        terminatePosixProcessGroup(active);
        if (active.id > 0) {
            std.posix.kill(active.id, std.posix.SIG.KILL) catch {};
        }
    }
}

fn cancelScan(id_text: []const u8) !?[]u8 {
    const id = std.fmt.parseInt(u64, id_text, 10) catch return null;
    scan_mutex.lock();
    defer scan_mutex.unlock();
    while (true) {
        const slot = findScanSlotLocked(id) orelse return null;
        const record = &scan_states[slot].?;
        if (record.committing) {
            // Wait for the in-flight upsertLibrary commit to settle so cancel
            // never reports "cancelled" for a scan that already wrote library state.
            scan_commit_cond.wait(&scan_mutex);
            continue;
        }
        if (record.isRunning()) {
            const cancelled_status = try u.a.dupe(u8, "cancelled");
            record.cancel_requested = true;
            u.a.free(record.status);
            record.status = cancelled_status;
            if (record.active_child) |child_id| {
                terminateChildProcess(child_id);
            }
        }
        return try u.a.dupe(u8, record.status);
    }
}

fn knownScan(id_text: []const u8) !?ScanState {
    const id = std.fmt.parseInt(u64, id_text, 10) catch return null;
    scan_mutex.lock();
    defer scan_mutex.unlock();
    const slot = findScanSlotLocked(id) orelse return null;
    const state = scan_states[slot].?;
    const status = try u.a.dupe(u8, state.status);
    errdefer u.a.free(status);
    const results = try u.a.dupe(u8, state.results);
    errdefer u.a.free(results);
    const summary = try u.a.dupe(u8, state.summary);
    errdefer u.a.free(summary);
    const library_id: ?[]const u8 = if (state.library_id) |lib_id| try u.a.dupe(u8, lib_id) else null;
    errdefer if (library_id) |lib_id| u.a.free(lib_id);
    const error_code: ?[]const u8 = if (state.error_code) |err_code| try u.a.dupe(u8, err_code) else null;
    return .{
        .id = state.id,
        .status = status,
        .results = results,
        .summary = summary,
        .library_id = library_id,
        .library_revision = state.library_revision,
        .changed = state.changed,
        .error_code = error_code,
    };
}

fn serializeScanState(state: *const ScanState) ![]u8 {
    var out = std.ArrayList(u8).init(u.a);
    errdefer out.deinit();
    const status_json = try u.json(state.status);
    defer u.a.free(status_json);
    try out.writer().print("{{\"scanId\":{d},\"status\":{s},\"results\":{s},\"summary\":{s}", .{
        state.id,
        status_json,
        state.results,
        state.summary,
    });
    if (state.library_revision) |rev| {
        try out.writer().print(",\"revision\":{d}", .{rev});
    }
    if (state.library_revision != null or state.library_id != null) {
        try out.appendSlice(",\"library\":{");
        var wrote_field = false;
        if (state.library_id) |lib_id| {
            const lib_id_json = try u.json(lib_id);
            defer u.a.free(lib_id_json);
            try out.appendSlice("\"id\":");
            try out.appendSlice(lib_id_json);
            wrote_field = true;
        }
        if (state.library_revision) |rev| {
            if (wrote_field) try out.append(',');
            try out.writer().print("\"revision\":{d}", .{rev});
        }
        try out.append('}');
    }
    if (state.changed) {
        try out.appendSlice(",\"changed\":true");
    }
    if (state.error_code) |err_code| {
        const err_json = try u.json(err_code);
        defer u.a.free(err_json);
        try out.appendSlice(",\"error\":");
        try out.appendSlice(err_json);
    }
    try out.append('}');
    return try out.toOwnedSlice();
}

fn decodePathComponent(encoded: []const u8) ![]u8 {
    var output = std.ArrayList(u8).init(u.a);
    errdefer output.deinit();
    var index: usize = 0;
    while (index < encoded.len) : (index += 1) {
        if (encoded[index] == '%') {
            if (index + 2 >= encoded.len) return error.InvalidPathComponent;
            const hex = encoded[index + 1 .. index + 3];
            const value = std.fmt.parseInt(u8, hex, 16) catch return error.InvalidPathComponent;
            try output.append(value);
            index += 2;
        } else {
            try output.append(encoded[index]);
        }
    }
    return output.toOwnedSlice();
}

fn libraryExists(path: []const u8, id: []const u8) bool {
    const bytes = u.read(path) catch return false;
    defer u.a.free(bytes);
    var document = u.parse(bytes) catch return false;
    defer document.deinit();
    const libraries = u.field(document.value, "libraries");
    if (libraries != .array) return false;
    for (libraries.array.items) |entry| {
        if (std.mem.eql(u8, u.string(u.field(entry, "id")) catch "", id)) return true;
    }
    return false;
}

/// The top-level manifest `revision` is the sole optimistic-lock token for
/// library mutations; all library entries keep their `revision` aligned with it.
fn removeLibrary(path: []const u8, id: []const u8, expected_revision: ?u64) !u64 {
    var guard = try FileWriteGuard.acquire(path);
    defer guard.release();
    const bytes = try u.read(path);
    defer u.a.free(bytes);
    var document = try u.parse(bytes);
    defer document.deinit();
    const old_revision = u.number(u.field(document.value, "revision")) catch 0;
    if (expected_revision) |expected| if (expected != old_revision) return error.RevisionConflict;
    const libraries = u.field(document.value, "libraries");
    if (libraries != .array) return error.InvalidLibraryFile;
    var kept = std.ArrayList(u.Value).init(u.a);
    defer kept.deinit();
    for (libraries.array.items) |entry| {
        if (!std.mem.eql(u8, u.string(u.field(entry, "id")) catch "", id)) try kept.append(entry);
    }
    const revision = old_revision + 1;
    for (kept.items) |*entry| {
        if (entry.* == .object) try entry.*.object.put("revision", .{ .integer = @intCast(revision) });
    }
    const output = try u.json(.{ .revision = revision, .libraries = kept.items });
    defer u.a.free(output);
    try writeUnlockedAtomic(path, output);
    return revision;
}

fn patchLibrary(path: []const u8, id: []const u8, body: []const u8) !u64 {
    var guard = try FileWriteGuard.acquire(path);
    defer guard.release();
    const bytes = try u.read(path);
    defer u.a.free(bytes);
    var document = try u.parse(bytes);
    defer document.deinit();
    var patch_document = try u.parse(body);
    defer patch_document.deinit();
    if (patch_document.value != .object) return error.InvalidLibraryPatch;
    const old_revision = u.number(u.field(document.value, "revision")) catch 0;
    const expected = if (u.field(patch_document.value, "expectedRevision") != .null) u.field(patch_document.value, "expectedRevision") else u.field(patch_document.value, "revision");
    if (expected != .null and (u.number(expected) catch return error.InvalidLibraryPatch) != old_revision) return error.RevisionConflict;
    const libraries = u.field(document.value, "libraries");
    if (libraries != .array) return error.InvalidLibraryFile;
    var found = false;
    for (libraries.array.items) |*entry| {
        if (!std.mem.eql(u8, u.string(u.field(entry.*, "id")) catch "", id)) continue;
        found = true;
        for ([_][]const u8{ "name", "enabled", "notes" }) |field_name| {
            if (patch_document.value.object.get(field_name)) |value| {
                switch (value) {
                    .string => |text| try entry.*.object.put(field_name, .{ .string = try document.arena.allocator().dupe(u8, text) }),
                    .bool => try entry.*.object.put(field_name, value),
                    else => return error.InvalidLibraryPatch,
                }
            }
        }
        break;
    }
    if (!found) return error.LibraryNotFound;
    const revision = old_revision + 1;
    for (libraries.array.items) |*entry| {
        if (entry.* == .object) try entry.*.object.put("revision", .{ .integer = @intCast(revision) });
    }
    try document.value.object.put("revision", .{ .integer = @intCast(revision) });
    const output = try u.json(document.value);
    defer u.a.free(output);
    try writeUnlockedAtomic(path, output);
    return revision;
}

var test_inspect_executable_override: ?[]const u8 = null;
var test_wait_result_override: ?u32 = null;
var test_fail_stderr_thread_spawn: bool = false;
var test_disable_windows_job: bool = false;

fn inspectExecutable(ctx: RequestContext) ![]u8 {
    if (test_inspect_executable_override) |override| {
        return u.a.dupe(u8, override);
    }
    return validate_binaural.resolveInspectExecutable(null, ctx.root);
}

const CompileResponseClass = enum {
    success,
    rejected_json,
    rejected_fallback,
    protocol_error,
    unavailable,
};

fn isBatchWrapper(path: []const u8) bool {
    return std.ascii.endsWithIgnoreCase(path, ".cmd") or std.ascii.endsWithIgnoreCase(path, ".bat");
}

fn hasShellMetacharacters(arg: []const u8) bool {
    for (arg) |ch| {
        if (ch == 0 or ch == '\r' or ch == '\n' or std.mem.indexOfScalar(u8, "&|<>^%\"!", ch) != null) {
            return true;
        }
    }
    return false;
}

const BoundedChildResult = struct {
    stdout: []u8,
    stderr: []u8,
    term: std.process.Child.Term,
};

const PipeCollector = struct {
    file: std.fs.File,
    allocator: std.mem.Allocator,
    max_bytes: usize,
    deadline_ns: ?i128 = null,
    stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    done: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    timed_out: bool = false,
    output: []u8 = &.{},
    failed: bool = false,

    fn runWindows(self: *PipeCollector, list: *std.ArrayList(u8)) void {
        if (builtin.os.tag != .windows) unreachable;
        const io_event = u.c.CreateEventW(null, 1, 0, null) orelse {
            self.failed = true;
            return;
        };
        defer _ = u.c.CloseHandle(io_event);

        var scratch: [4096]u8 = undefined;
        while (true) {
            if (self.stop.load(.acquire)) break;
            if (self.deadline_ns) |dl| {
                if (std.time.nanoTimestamp() >= dl) {
                    self.timed_out = true;
                    break;
                }
            }

            _ = u.c.ResetEvent(io_event);
            var overlapped = std.mem.zeroes(u.c.OVERLAPPED);
            overlapped.hEvent = io_event;
            var bytes_read: u.c.DWORD = 0;

            const ok = u.c.ReadFile(
                @ptrCast(self.file.handle),
                &scratch,
                @intCast(scratch.len),
                &bytes_read,
                &overlapped,
            );
            if (ok != 0) {
                if (bytes_read == 0) break;
                const n: usize = @intCast(bytes_read);
                if (list.items.len < self.max_bytes) {
                    const take = @min(n, self.max_bytes - list.items.len);
                    list.appendSlice(scratch[0..take]) catch {
                        self.failed = true;
                        return;
                    };
                }
                continue;
            }

            const err_code = u.c.GetLastError();
            if (err_code == u.c.ERROR_BROKEN_PIPE or err_code == u.c.ERROR_HANDLE_EOF) break;
            if (err_code == u.c.ERROR_OPERATION_ABORTED) {
                if (self.stop.load(.acquire)) break;
                self.failed = true;
                return;
            }
            if (err_code != u.c.ERROR_IO_PENDING) {
                if (self.stop.load(.acquire)) break;
                self.failed = true;
                return;
            }

            var pending_done = false;
            var cancel_and_break = false;
            while (true) {
                if (self.stop.load(.acquire)) {
                    cancel_and_break = true;
                    break;
                }
                var wait_ms: u32 = 20;
                if (self.deadline_ns) |dl| {
                    const now_ns = std.time.nanoTimestamp();
                    if (now_ns >= dl) {
                        self.timed_out = true;
                        cancel_and_break = true;
                        break;
                    }
                    const remaining_ms = @divTrunc(dl - now_ns, std.time.ns_per_ms);
                    wait_ms = @intCast(@min(@as(i128, 20), @max(@as(i128, 1), remaining_ms)));
                }
                const wait_res = u.c.WaitForSingleObject(io_event, wait_ms);
                if (wait_res == u.c.WAIT_OBJECT_0) {
                    pending_done = true;
                    break;
                }
                if (wait_res == u.c.WAIT_TIMEOUT) continue;

                _ = u.c.CancelIoEx(@ptrCast(self.file.handle), &overlapped);
                var discarded: u.c.DWORD = 0;
                _ = u.c.GetOverlappedResult(@ptrCast(self.file.handle), &overlapped, &discarded, 1);
                self.failed = true;
                return;
            }

            if (cancel_and_break) {
                _ = u.c.CancelIoEx(@ptrCast(self.file.handle), &overlapped);
                var discarded: u.c.DWORD = 0;
                _ = u.c.GetOverlappedResult(@ptrCast(self.file.handle), &overlapped, &discarded, 1);
                break;
            }

            if (pending_done) {
                bytes_read = 0;
                if (u.c.GetOverlappedResult(@ptrCast(self.file.handle), &overlapped, &bytes_read, 0) == 0) {
                    const ov_err = u.c.GetLastError();
                    if (ov_err == u.c.ERROR_BROKEN_PIPE or ov_err == u.c.ERROR_HANDLE_EOF) break;
                    if (ov_err == u.c.ERROR_OPERATION_ABORTED and self.stop.load(.acquire)) break;
                    self.failed = true;
                    return;
                }
                if (bytes_read == 0) break;
                const n: usize = @intCast(bytes_read);
                if (list.items.len < self.max_bytes) {
                    const take = @min(n, self.max_bytes - list.items.len);
                    list.appendSlice(scratch[0..take]) catch {
                        self.failed = true;
                        return;
                    };
                }
            }
        }
    }

    fn run(self: *PipeCollector) void {
        defer self.done.store(true, .release);
        var list = std.ArrayList(u8).init(self.allocator);
        defer list.deinit();
        if (builtin.os.tag == .windows) {
            self.runWindows(&list);
            if (self.failed) return;
            self.output = list.toOwnedSlice() catch {
                self.failed = true;
                return;
            };
            return;
        }
        var scratch: [4096]u8 = undefined;
        while (true) {
            if (self.stop.load(.acquire)) break;
            var poll_timeout_ms: i32 = 20;
            if (self.deadline_ns) |dl| {
                const now_ns = std.time.nanoTimestamp();
                if (now_ns >= dl) {
                    self.timed_out = true;
                    break;
                }
                const remaining_ms = @divTrunc(dl - now_ns, std.time.ns_per_ms);
                poll_timeout_ms = @intCast(@min(@as(i128, 20), @max(@as(i128, 1), remaining_ms)));
            }
            var fds = [_]std.posix.pollfd{.{
                .fd = self.file.handle,
                .events = std.posix.POLL.IN,
                .revents = 0,
            }};
            const ready = std.posix.poll(&fds, poll_timeout_ms) catch {
                if (self.stop.load(.acquire)) break;
                self.failed = true;
                return;
            };
            if (ready == 0) continue;
            const n = self.file.read(&scratch) catch |err| {
                if (err == error.WouldBlock) {
                    if (self.stop.load(.acquire)) break;
                    continue;
                }
                if (self.stop.load(.acquire)) break;
                self.failed = true;
                return;
            };
            if (n == 0) break;
            if (list.items.len < self.max_bytes) {
                const take = @min(n, self.max_bytes - list.items.len);
                list.appendSlice(scratch[0..take]) catch {
                    self.failed = true;
                    return;
                };
            }
        }
        self.output = list.toOwnedSlice() catch {
            self.failed = true;
            return;
        };
    }
};

fn cancelWindowsPipeCollector(collector: *PipeCollector, file: std.fs.File) void {
    if (builtin.os.tag != .windows) return;
    while (!collector.done.load(.acquire)) {
        _ = u.c.CancelIoEx(@ptrCast(file.handle), null);
        if (collector.done.load(.acquire)) break;
        std.time.sleep(5 * std.time.ns_per_ms);
    }
}

fn cancelWindowsPipeCollectors(
    stdout_collector: *PipeCollector,
    stderr_collector: *PipeCollector,
    stdout_file: std.fs.File,
    stderr_file: std.fs.File,
) void {
    if (builtin.os.tag != .windows) return;
    while (!stdout_collector.done.load(.acquire) or !stderr_collector.done.load(.acquire)) {
        if (!stdout_collector.done.load(.acquire)) {
            _ = u.c.CancelIoEx(@ptrCast(stdout_file.handle), null);
        }
        if (!stderr_collector.done.load(.acquire)) {
            _ = u.c.CancelIoEx(@ptrCast(stderr_file.handle), null);
        }
        if (stdout_collector.done.load(.acquire) and stderr_collector.done.load(.acquire)) break;
        std.time.sleep(5 * std.time.ns_per_ms);
    }
}

fn attachScanChild(scan_id: u64, active: ActiveChild) bool {
    scan_mutex.lock();
    defer scan_mutex.unlock();
    const slot = findScanSlotLocked(scan_id) orelse return false;
    const record = &scan_states[slot].?;
    if (record.cancel_requested) return false;
    record.active_child = active;
    return true;
}

fn clearScanChildAndCheckCancelled(scan_id: u64) bool {
    scan_mutex.lock();
    defer scan_mutex.unlock();
    const slot = findScanSlotLocked(scan_id) orelse return true;
    const record = &scan_states[slot].?;
    record.active_child = null;
    return record.cancel_requested;
}

fn statusToPosixTerm(status: u32) std.process.Child.Term {
    if (builtin.os.tag == .windows) unreachable;
    if (std.posix.W.IFEXITED(status)) return .{ .Exited = std.posix.W.EXITSTATUS(status) };
    if (std.posix.W.IFSIGNALED(status)) return .{ .Signal = std.posix.W.TERMSIG(status) };
    if (std.posix.W.IFSTOPPED(status)) return .{ .Stopped = std.posix.W.STOPSIG(status) };
    return .{ .Unknown = status };
}

fn closeChildStreams(child: *std.process.Child) void {
    if (child.stdin) |*stdin_file| {
        stdin_file.close();
        child.stdin = null;
    }
    if (child.stdout) |*stdout_file| {
        stdout_file.close();
        child.stdout = null;
    }
    if (child.stderr) |*stderr_file| {
        stderr_file.close();
        child.stderr = null;
    }
}

fn closePosixChildHandles(child: *std.process.Child) void {
    if (builtin.os.tag == .windows) return;
    closeChildStreams(child);
    if (child.err_pipe) |err_pipe| {
        if (builtin.os.tag == .linux) {
            std.posix.close(err_pipe[0]);
        } else {
            std.posix.close(err_pipe[0]);
            std.posix.close(err_pipe[1]);
        }
        child.err_pipe = null;
    }
}

fn reapWindowsChildBounded(child: *std.process.Child, active: ActiveChild, reap_timeout_ms: u32) void {
    if (builtin.os.tag != .windows) return;
    terminateChildProcess(active);
    _ = u.c.WaitForSingleObject(@ptrCast(child.id), reap_timeout_ms);
    _ = u.c.CloseHandle(@ptrCast(child.id));
    _ = u.c.CloseHandle(@ptrCast(child.thread_handle));
    closeChildStreams(child);
    child.id = undefined;
    child.thread_handle = undefined;
}

fn finishWindowsChildSignaled(child: *std.process.Child) std.process.Child.Term {
    if (builtin.os.tag != .windows) unreachable;
    var exit_code: u.c.DWORD = 0;
    const term: std.process.Child.Term = if (u.c.GetExitCodeProcess(@ptrCast(child.id), &exit_code) == 0)
        .{ .Unknown = 0 }
    else
        .{ .Exited = @as(u8, @truncate(exit_code)) };
    _ = u.c.CloseHandle(@ptrCast(child.id));
    _ = u.c.CloseHandle(@ptrCast(child.thread_handle));
    closeChildStreams(child);
    child.id = undefined;
    child.thread_handle = undefined;
    return term;
}

fn reapPosixProcessBounded(child: *std.process.Child, active: ActiveChild, already_reaped: bool, reap_timeout_ms: u32) void {
    if (builtin.os.tag == .windows) return;
    if (!already_reaped) {
        terminateChildProcess(active);
        const deadline_ns: i128 = std.time.nanoTimestamp() + @as(i128, reap_timeout_ms) * std.time.ns_per_ms;
        while (true) {
            const res = std.posix.waitpid(child.id, std.posix.W.NOHANG);
            if (res.pid == child.id) break;
            const now_ns = std.time.nanoTimestamp();
            if (now_ns >= deadline_ns) break;
            const remaining_ns = deadline_ns - now_ns;
            const sleep_ns: u64 = @intCast(@min(remaining_ns, 5 * std.time.ns_per_ms));
            if (sleep_ns > 0) std.time.sleep(sleep_ns);
        }
    } else {
        // Direct child was already reaped, but same-process-group grandchildren
        // may still be running and holding inherited pipes open.
        terminatePosixProcessGroup(active);
    }
    child.id = undefined;
}

fn reapPosixChildBounded(child: *std.process.Child, active: ActiveChild, already_reaped: bool, reap_timeout_ms: u32) void {
    if (builtin.os.tag == .windows) return;
    reapPosixProcessBounded(child, active, already_reaped, reap_timeout_ms);
    closePosixChildHandles(child);
}

fn reapChildBounded(child: *std.process.Child, active: ActiveChild, posix_already_reaped: bool) void {
    if (builtin.os.tag == .windows) {
        reapWindowsChildBounded(child, active, terminate_reap_timeout_ms);
    } else {
        reapPosixChildBounded(child, active, posix_already_reaped, terminate_reap_timeout_ms);
    }
}

fn runChildBounded(
    allocator: std.mem.Allocator,
    argv: []const []const u8,
    max_output_bytes: usize,
    timeout_ms: u32,
) !BoundedChildResult {
    return runChildBoundedWithCancel(allocator, argv, max_output_bytes, timeout_ms, null);
}

fn runChildBoundedWithCancel(
    allocator: std.mem.Allocator,
    argv: []const []const u8,
    max_output_bytes: usize,
    timeout_ms: u32,
    cancel_scan_id: ?u64,
) !BoundedChildResult {
    if (cancel_scan_id) |scan_id_val| {
        if (isScanCancelled(scan_id_val)) return error.ChildCancelled;
    }

    var child = std.process.Child.init(argv, allocator);
    child.stdin_behavior = .Ignore;
    child.stdout_behavior = .Pipe;
    child.stderr_behavior = .Pipe;
    if (builtin.os.tag == .windows) {
        try child.spawn();
    } else {
        try spawnPosixInNewProcessGroup(allocator, argv, &child);
    }
    var child_job = createKillOnCloseJob(child.id);
    defer if (builtin.os.tag == .windows) {
        if (child_job) |job| _ = u.c.CloseHandle(job);
    };
    const cancel_event: if (builtin.os.tag == .windows) ?u.c.HANDLE else void = if (builtin.os.tag == .windows)
        (if (cancel_scan_id != null) u.c.CreateEventW(null, 1, 0, null) else null)
    else {};
    defer if (builtin.os.tag == .windows) {
        if (cancel_event) |ev| _ = u.c.CloseHandle(ev);
    };
    const active_child = ActiveChild{ .id = child.id, .job = child_job, .cancel_event = cancel_event };

    if (cancel_scan_id) |scan_id_val| {
        if (!attachScanChild(scan_id_val, active_child)) {
            reapChildBounded(&child, active_child, false);
            return error.ChildCancelled;
        }
    }

    const deadline_ns: i128 = std.time.nanoTimestamp() + @as(i128, timeout_ms) * std.time.ns_per_ms;

    var stdout_collector = PipeCollector{
        .file = child.stdout.?,
        .allocator = allocator,
        .max_bytes = max_output_bytes,
        .deadline_ns = deadline_ns,
    };
    var stderr_collector = PipeCollector{
        .file = child.stderr.?,
        .allocator = allocator,
        .max_bytes = max_output_bytes,
        .deadline_ns = deadline_ns,
    };
    const stdout_thread = std.Thread.spawn(.{}, PipeCollector.run, .{&stdout_collector}) catch |err| {
        if (cancel_scan_id) |scan_id_val| _ = clearScanChildAndCheckCancelled(scan_id_val);
        reapChildBounded(&child, active_child, false);
        return err;
    };
    const stderr_thread = (if (builtin.is_test and test_fail_stderr_thread_spawn)
        @as(std.Thread.SpawnError!std.Thread, error.SystemResources)
    else
        std.Thread.spawn(.{}, PipeCollector.run, .{&stderr_collector})) catch |err| {
        if (cancel_scan_id) |scan_id_val| _ = clearScanChildAndCheckCancelled(scan_id_val);
        stdout_collector.stop.store(true, .release);
        if (builtin.os.tag == .windows) {
            closeWindowsJob(&child_job);
            _ = u.c.TerminateProcess(@ptrCast(child.id), 1);
            cancelWindowsPipeCollector(&stdout_collector, child.stdout.?);
            stdout_thread.join();
            reapChildBounded(&child, .{ .id = child.id, .job = child_job }, false);
        } else {
            // Terminate the full POSIX process group and reap the child before
            // joining pipe readers so grandchildren cannot hold pipe write ends open.
            reapPosixProcessBounded(&child, active_child, false, terminate_reap_timeout_ms);
            stdout_thread.join();
            closePosixChildHandles(&child);
        }
        if (stdout_collector.output.len != 0) allocator.free(stdout_collector.output);
        return err;
    };

    var timed_out = false;
    var cancelled = false;
    var wait_failed = false;
    var posix_reaped_term: ?std.process.Child.Term = null;

    if (builtin.os.tag == .windows) {
        var wait_outcome: ChildWaitOutcome = .timed_out;
        if (builtin.is_test and test_wait_result_override != null) {
            wait_outcome = classifyWindowsMultiWaitResult(test_wait_result_override.?, cancel_event != null);
        } else {
            while (true) {
                if (cancel_scan_id) |scan_id_val| {
                    if (isScanCancelled(scan_id_val)) {
                        wait_outcome = .cancelled;
                        break;
                    }
                }
                const now_ns = std.time.nanoTimestamp();
                if (now_ns >= deadline_ns) {
                    wait_outcome = .timed_out;
                    break;
                }
                const rem_ns = deadline_ns - now_ns;
                const rem_ms_i128 = @divTrunc(rem_ns + std.time.ns_per_ms - 1, std.time.ns_per_ms);
                const slice_ms: u32 = @intCast(@min(@max(rem_ms_i128, 1), @as(i128, win_wait_slice_ms)));
                const wait_res: u32 = if (cancel_event) |ev| blk: {
                    var handles = [_]u.c.HANDLE{ @ptrCast(child.id), ev };
                    break :blk u.c.WaitForMultipleObjects(2, &handles, 0, slice_ms);
                } else u.c.WaitForSingleObject(@ptrCast(child.id), slice_ms);
                const slice_outcome = classifyWindowsMultiWaitResult(wait_res, cancel_event != null);
                if (slice_outcome == .timed_out) continue;
                wait_outcome = slice_outcome;
                break;
            }
        }
        if (cancel_scan_id) |scan_id_val| {
            scan_mutex.lock();
            defer scan_mutex.unlock();
            if (findScanSlotLocked(scan_id_val)) |slot| {
                const record = &scan_states[slot].?;
                record.active_child = null;
                cancelled = record.cancel_requested or wait_outcome == .cancelled;
            } else {
                cancelled = true;
            }
            if (!cancelled) {
                switch (wait_outcome) {
                    .exited => {},
                    .cancelled => unreachable,
                    .timed_out => {
                        timed_out = true;
                        terminateChildProcess(active_child);
                    },
                    .wait_failed => {
                        wait_failed = true;
                        terminateChildProcess(active_child);
                    },
                }
            } else if (wait_outcome != .exited) {
                terminateChildProcess(active_child);
            }
        } else {
            switch (wait_outcome) {
                .exited => {},
                .cancelled => {
                    cancelled = true;
                    terminateChildProcess(active_child);
                },
                .timed_out => {
                    timed_out = true;
                    terminateChildProcess(active_child);
                },
                .wait_failed => {
                    wait_failed = true;
                    terminateChildProcess(active_child);
                },
            }
        }
    } else {
        const forced_wait_outcome: ?ChildWaitOutcome = if (builtin.is_test and test_wait_result_override != null)
            classifyWindowsWaitResult(test_wait_result_override.?)
        else
            null;
        if (forced_wait_outcome == .wait_failed) {
            if (cancel_scan_id) |scan_id_val| {
                scan_mutex.lock();
                if (findScanSlotLocked(scan_id_val)) |slot| {
                    const record = &scan_states[slot].?;
                    cancelled = record.cancel_requested;
                    record.active_child = null;
                } else {
                    cancelled = true;
                }
                scan_mutex.unlock();
            }
            if (!cancelled) wait_failed = true;
            terminateChildProcess(active_child);
        } else {
            while (true) {
                if (cancel_scan_id) |scan_id_val| {
                    scan_mutex.lock();
                    const res = std.posix.waitpid(child.id, std.posix.W.NOHANG);
                    if (res.pid == child.id) {
                        if (findScanSlotLocked(scan_id_val)) |slot| {
                            const record = &scan_states[slot].?;
                            record.active_child = null;
                            cancelled = record.cancel_requested;
                        } else {
                            cancelled = true;
                        }
                        scan_mutex.unlock();
                        posix_reaped_term = statusToPosixTerm(res.status);
                        break;
                    }
                    const now_ns = std.time.nanoTimestamp();
                    if (now_ns >= deadline_ns) {
                        if (findScanSlotLocked(scan_id_val)) |slot| {
                            const record = &scan_states[slot].?;
                            cancelled = record.cancel_requested;
                            record.active_child = null;
                        }
                        if (!cancelled) timed_out = true;
                        terminateChildProcess(active_child);
                        scan_mutex.unlock();
                        break;
                    }
                    scan_mutex.unlock();
                    const remaining_ns = deadline_ns - now_ns;
                    const sleep_ns: u64 = @intCast(@min(remaining_ns, 5 * std.time.ns_per_ms));
                    if (sleep_ns > 0) std.time.sleep(sleep_ns);
                } else {
                    const res = std.posix.waitpid(child.id, std.posix.W.NOHANG);
                    if (res.pid == child.id) {
                        posix_reaped_term = statusToPosixTerm(res.status);
                        break;
                    }
                    const now_ns = std.time.nanoTimestamp();
                    if (now_ns >= deadline_ns) {
                        timed_out = true;
                        terminateChildProcess(active_child);
                        break;
                    }
                    const remaining_ns = deadline_ns - now_ns;
                    const sleep_ns: u64 = @intCast(@min(remaining_ns, 5 * std.time.ns_per_ms));
                    if (sleep_ns > 0) std.time.sleep(sleep_ns);
                }
            }
        }
    }

    if (timed_out or cancelled or wait_failed) {
        stdout_collector.stop.store(true, .release);
        stderr_collector.stop.store(true, .release);
        if (builtin.os.tag == .windows) {
            closeWindowsJob(&child_job);
            _ = u.c.TerminateProcess(@ptrCast(child.id), 1);
            cancelWindowsPipeCollectors(&stdout_collector, &stderr_collector, child.stdout.?, child.stderr.?);
            stdout_thread.join();
            stderr_thread.join();
            reapChildBounded(&child, .{ .id = child.id, .job = child_job }, posix_reaped_term != null);
        } else {
            // Terminate the full POSIX process group and reap the child before
            // joining pipe readers, then close POSIX pipe handles after join.
            reapPosixProcessBounded(&child, active_child, posix_reaped_term != null, terminate_reap_timeout_ms);
            stdout_thread.join();
            stderr_thread.join();
            closePosixChildHandles(&child);
        }
        if (stdout_collector.output.len != 0) allocator.free(stdout_collector.output);
        if (stderr_collector.output.len != 0) allocator.free(stderr_collector.output);
        if (cancelled) return error.ChildCancelled;
        if (timed_out) return error.ChildTimedOut;
        return error.ChildWaitFailed;
    }

    if (builtin.os.tag == .windows) {
        // Direct child has exited; terminate and close its Job Object before
        // draining/joining pipe readers so in-job grandchildren cannot hold
        // inherited stdout/stderr pipe write handles open.
        closeWindowsJob(&child_job);
    }

    // Direct child has exited, but a detached/out-of-job grandchild (or a
    // Windows grandchild when Job Object assignment was unavailable) may still
    // hold stdout/stderr pipe write ends open. Bound reader shutdown by
    // deadline_ns and scan cancellation on all platforms.
    while (!stdout_collector.done.load(.acquire) or !stderr_collector.done.load(.acquire)) {
        if (cancel_scan_id) |scan_id_val| {
            if (isScanCancelled(scan_id_val)) {
                cancelled = true;
                break;
            }
        }
        const now_ns = std.time.nanoTimestamp();
        if (now_ns >= deadline_ns) {
            timed_out = true;
            break;
        }
        const remaining_ns = deadline_ns - now_ns;
        const sleep_ns: u64 = @intCast(@min(remaining_ns, 5 * std.time.ns_per_ms));
        if (sleep_ns > 0) std.time.sleep(sleep_ns);
    }
    if (cancelled or timed_out) {
        stdout_collector.stop.store(true, .release);
        stderr_collector.stop.store(true, .release);
        if (builtin.os.tag == .windows) {
            cancelWindowsPipeCollectors(&stdout_collector, &stderr_collector, child.stdout.?, child.stderr.?);
        } else if (posix_reaped_term != null) {
            // Direct child has already been reaped, so terminate any remaining
            // same-process-group grandchildren by -pgid before joining readers.
            terminatePosixProcessGroup(active_child);
        }
    }

    stdout_thread.join();
    stderr_thread.join();

    if (cancelled or timed_out or stdout_collector.timed_out or stderr_collector.timed_out) {
        if (builtin.os.tag == .windows) {
            _ = finishWindowsChildSignaled(&child);
        } else {
            if (posix_reaped_term != null) {
                terminatePosixProcessGroup(active_child);
            }
            closePosixChildHandles(&child);
        }
        if (stdout_collector.output.len != 0) allocator.free(stdout_collector.output);
        if (stderr_collector.output.len != 0) allocator.free(stderr_collector.output);
        if (cancelled) return error.ChildCancelled;
        return error.ChildTimedOut;
    }

    const term: std.process.Child.Term = if (builtin.os.tag == .windows)
        finishWindowsChildSignaled(&child)
    else blk: {
        closePosixChildHandles(&child);
        break :blk posix_reaped_term.?;
    };

    if (stdout_collector.failed or stderr_collector.failed) {
        if (stdout_collector.output.len != 0) allocator.free(stdout_collector.output);
        if (stderr_collector.output.len != 0) allocator.free(stderr_collector.output);
        return error.ChildOutputReadFailed;
    }
    return .{
        .stdout = stdout_collector.output,
        .stderr = stderr_collector.output,
        .term = term,
    };
}

fn isCompileFrRoute(path: []const u8) bool {
    const prefix = "/api/web/binaural/";
    return std.mem.startsWith(u8, path, prefix) and
        std.mem.eql(u8, path[prefix.len..], "calibration/compile-fr");
}

fn compileOutputDir(ctx: RequestContext) ![]u8 {
    return u.join(&.{ ctx.home, "headphone-calibrations" });
}

fn compileRequestPath(output_dir: []const u8) ![]u8 {
    const timestamp: u64 = @intCast(@max(std.time.milliTimestamp(), 0));
    const serial = compile_request_counter.fetchAdd(1, .monotonic) + 1;
    const pid = if (builtin.os.tag == .windows) u.c.GetCurrentProcessId() else 0;
    const filename = try u.fmt(".compile-req-{d}-{d}-{d}.json", .{ pid, timestamp, serial });
    defer u.a.free(filename);
    return u.join(&.{ output_dir, filename });
}

fn classifyCalibrationResponse(
    exit_code: ?u8,
    stdout: []const u8,
    required_success_fields: []const []const u8,
) CompileResponseClass {
    const trimmed = std.mem.trim(u8, stdout, " \r\n\t");
    const parsed = u.parse(trimmed) catch {
        return if (exit_code != null and (exit_code.? == 2 or exit_code.? == 20))
            .rejected_fallback
        else if (exit_code != null and exit_code.? == 0)
            .protocol_error
        else
            .unavailable;
    };
    defer parsed.deinit();
    if (parsed.value != .object) {
        return if (exit_code != null and (exit_code.? == 2 or exit_code.? == 20))
            .rejected_fallback
        else if (exit_code != null and exit_code.? == 0)
            .protocol_error
        else
            .unavailable;
    }
    if (exit_code) |code| switch (code) {
        0 => {
            if (u.field(parsed.value, "ok") != .bool or !u.field(parsed.value, "ok").bool) {
                return .protocol_error;
            }
            for (required_success_fields) |field_name| {
                if (u.field(parsed.value, field_name) != .string) {
                    return .protocol_error;
                }
            }
            return .success;
        },
        2, 20 => return if (u.field(parsed.value, "ok") == .bool and
            !u.field(parsed.value, "ok").bool and
            u.field(parsed.value, "error") == .string)
            .rejected_json
        else
            .rejected_fallback,
        else => return .unavailable,
    };
    return .unavailable;
}

fn classifyCompileResponse(exit_code: ?u8, stdout: []const u8) CompileResponseClass {
    return classifyCalibrationResponse(exit_code, stdout, &.{});
}

fn resolveCompileFrPath(ctx: RequestContext, raw: []const u8) ![]u8 {
    const trimmed = std.mem.trim(u8, raw, " \t\r\n");
    if (trimmed.len == 0 or std.mem.startsWith(u8, trimmed, "\\") or std.mem.startsWith(u8, trimmed, "//")) {
        return error.InvalidPath;
    }
    for (trimmed) |ch| {
        if (ch < 0x20) return error.InvalidPath;
    }
    if (std.mem.indexOfScalar(u8, trimmed, ':')) |colon_idx| {
        if (colon_idx != 1 or !module_guard.isWindowsDriveAbsolute(trimmed)) return error.InvalidPath;
    }
    var seg_iter = std.mem.tokenizeAny(u8, trimmed, "\\/");
    while (seg_iter.next()) |seg| {
        if (std.mem.eql(u8, seg, ".") or std.mem.eql(u8, seg, "..")) return error.InvalidPath;
    }
    const under = pathUnderHome(ctx, trimmed, false) catch return error.InvalidPath;
    defer u.a.free(under);
    const home = std.fs.path.resolve(u.a, &.{ctx.home}) catch return error.InvalidPath;
    defer u.a.free(home);
    return module_guard.resolveConfinedFileNoReparse(u.a, home, under) catch return error.InvalidPath;
}

fn sanitizeCompileFrRequest(ctx: RequestContext, request_document: *std.json.Parsed(u.Value)) ![]u8 {
    if (request_document.value != .object) return error.InvalidRequest;
    for ([_][]const u8{ "leftPath", "rightPath", "targetPath" }) |key| {
        if (request_document.value.object.get(key)) |value| {
            switch (value) {
                .null => continue,
                .string => |raw| {
                    const verified = try resolveCompileFrPath(ctx, raw);
                    defer u.a.free(verified);
                    try request_document.value.object.put(
                        key,
                        .{ .string = try request_document.arena.allocator().dupe(u8, verified) },
                    );
                },
                else => return error.InvalidPath,
            }
        }
    }
    return u.json(request_document.value);
}

fn compilePersonalL1OutputPath(output_dir: []const u8, nonce: [16]u8) ![]u8 {
    const filename = try u.fmt("personal-l1-{s}.wav", .{std.fmt.fmtSliceHexLower(&nonce)});
    defer u.a.free(filename);
    return std.fs.path.join(u.a, &.{ output_dir, filename });
}

fn classifyPersonalL1Response(exit_code: ?u8, stdout: []const u8) CompileResponseClass {
    return classifyCalibrationResponse(exit_code, stdout, &.{ "firFile", "digest" });
}

fn extractPersonalL1ErrorDetail(stdout: []const u8) ?[]u8 {
    const trimmed = std.mem.trim(u8, stdout, " \r\n\t");
    if (trimmed.len == 0) return null;
    const parsed = u.parse(trimmed) catch return null;
    defer parsed.deinit();
    if (parsed.value != .object) return null;
    if (u.field(parsed.value, "detail") == .string) {
        return u.a.dupe(u8, u.field(parsed.value, "detail").string) catch null;
    }
    if (u.field(parsed.value, "reason") == .string) {
        return u.a.dupe(u8, u.field(parsed.value, "reason").string) catch null;
    }
    return null;
}

const CalibrationCompileGuard = struct {
    fn acquire(stream: std.net.Stream) !?CalibrationCompileGuard {
        if (!sync_subprocess_limiter.tryAcquire()) {
            try send(stream, 503, .{ .ok = false, .@"error" = "ServerBusy", .detail = "Calibration compiler concurrency limit reached" });
            return null;
        }
        return .{};
    }

    fn release(_: CalibrationCompileGuard) void {
        sync_subprocess_limiter.release();
    }
};

const CalibrationCompileSpec = struct {
    args: []const []const u8,
    required_success_fields: []const []const u8 = &.{},
    fallback_detail: []const u8,
    fallback_detail_extractor: ?*const fn ([]const u8) ?[]u8 = null,
    keep_output: ?*bool = null,
};

fn parseCalibrationPostRequest(stream: std.net.Stream, method: []const u8, body: []const u8) !?std.json.Parsed(u.Value) {
    if (!std.mem.eql(u8, method, "POST")) {
        try send(stream, 405, .{ .@"error" = "MethodNotAllowed" });
        return null;
    }
    return parseJsonObject(body) catch {
        try send(stream, 400, .{ .ok = false, .@"error" = "InvalidRequest", .detail = "Expected a JSON object" });
        return null;
    };
}

fn runCalibrationCompile(ctx: RequestContext, stream: std.net.Stream, spec: CalibrationCompileSpec) !void {
    const executable = inspectExecutable(ctx) catch {
        try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Failed to execute calibration compiler" });
        return;
    };
    defer u.a.free(executable);

    var argv = std.ArrayList([]const u8).init(u.a);
    defer argv.deinit();
    if (isBatchWrapper(executable)) {
        var unsafe = hasShellMetacharacters(executable);
        if (!unsafe) {
            for (spec.args) |arg| {
                if (hasShellMetacharacters(arg)) {
                    unsafe = true;
                    break;
                }
            }
        }
        if (unsafe) {
            try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Unsafe batch wrapper argument" });
            return;
        }
        try argv.append("cmd.exe");
        try argv.append("/c");
    }
    try argv.append(executable);
    try argv.appendSlice(spec.args);

    const result = runChildBounded(u.a, argv.items, 4 * 1024 * 1024, child_timeout_ms) catch |err| switch (err) {
        error.ChildTimedOut => {
            try send(stream, 504, .{ .ok = false, .@"error" = "CalibrationCompilerTimeout", .detail = "Calibration compiler timed out" });
            return;
        },
        else => {
            try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Failed to execute calibration compiler" });
            return;
        },
    };
    defer if (result.stdout.len != 0) u.a.free(result.stdout);
    defer if (result.stderr.len != 0) u.a.free(result.stderr);

    const trimmed = std.mem.trim(u8, result.stdout, " \r\n\t");
    const exit_code: ?u8 = switch (result.term) {
        .Exited => |code| code,
        else => null,
    };
    const response_class = classifyCalibrationResponse(exit_code, trimmed, spec.required_success_fields);
    switch (response_class) {
        .success => {
            if (spec.keep_output) |keep| keep.* = true;
            try sendRawJson(stream, 200, trimmed);
        },
        .rejected_json => try sendRawJson(stream, 400, trimmed),
        .rejected_fallback => {
            const extracted_detail = if (spec.fallback_detail_extractor) |extract| extract(trimmed) else null;
            defer if (extracted_detail) |text| u.a.free(text);
            try send(stream, 400, .{
                .ok = false,
                .@"error" = "CalibrationCompileFailed",
                .detail = extracted_detail orelse spec.fallback_detail,
            });
        },
        .protocol_error => try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerProtocolError", .detail = "Compiler returned unexpected payload" }),
        .unavailable => try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Failed to execute calibration compiler" }),
    }
}

fn compileFr(ctx: RequestContext, stream: std.net.Stream, method: []const u8, body: []const u8) !void {
    var request_document = (try parseCalibrationPostRequest(stream, method, body)) orelse return;
    defer request_document.deinit();

    const sanitized_body = sanitizeCompileFrRequest(ctx, &request_document) catch |err| switch (err) {
        error.InvalidRequest => {
            try send(stream, 400, .{ .ok = false, .@"error" = "InvalidRequest", .detail = "Expected a JSON object" });
            return;
        },
        error.InvalidPath => {
            try send(stream, 400, .{ .ok = false, .@"error" = "InvalidPath" });
            return;
        },
        else => return err,
    };
    defer u.a.free(sanitized_body);

    const slot = (try CalibrationCompileGuard.acquire(stream)) orelse return;
    defer slot.release();

    const allowed_root = if (module_guard.isWindowsDriveAbsolute(ctx.home))
        try u.a.dupe(u8, ctx.home)
    else
        try std.fs.path.resolve(u.a, &.{ctx.home});
    defer u.a.free(allowed_root);

    const output_dir = try compileOutputDir(ctx);
    defer u.a.free(output_dir);

    const req_path = try compileRequestPath(output_dir);
    defer u.a.free(req_path);
    defer std.fs.cwd().deleteFile(req_path) catch {};
    try u.writeAtomicNoSyncUnderRoot(allowed_root, req_path, sanitized_body);

    try runCalibrationCompile(ctx, stream, .{
        .args = &.{ "compile-hptf-fr", "--request-file", req_path, "--output-dir", output_dir, "--allowed-root", allowed_root },
        .fallback_detail = "FR curve compilation rejected",
    });
}

fn compilePersonalL1(ctx: RequestContext, stream: std.net.Stream, method: []const u8, body: []const u8) !void {
    var request = (try parseCalibrationPostRequest(stream, method, body)) orelse return;
    defer request.deinit();
    for ([_][]const u8{ "leftFiles", "rightFiles" }) |key| if (request.value.object.getPtr(key)) |files_ptr| if (files_ptr.* == .array) {
        for (files_ptr.array.items, 0..) |item, index| {
            const safe = pathUnderHome(ctx, u.string(item) catch "", false) catch {
                try send(stream, 400, .{ .ok = false, .@"error" = "InvalidPath", .detail = "Measurement path must stay inside the allowed root" });
                return;
            };
            defer u.a.free(safe);
            files_ptr.array.items[index] = .{ .string = try request.arena.allocator().dupe(u8, safe) };
        }
    };
    const slot = (try CalibrationCompileGuard.acquire(stream)) orelse return;
    defer slot.release();
    const output_dir = try jsonPath(ctx, "calibrations");
    defer u.a.free(output_dir);
    try std.fs.cwd().makePath(output_dir);
    var nonce_bytes: [16]u8 = undefined;
    std.crypto.random.bytes(&nonce_bytes);
    const output_path = try compilePersonalL1OutputPath(output_dir, nonce_bytes);
    defer u.a.free(output_path);
    const request_path = try u.fmt("{s}.json", .{output_path});
    defer u.a.free(request_path);
    const sanitized = try u.json(request.value);
    defer u.a.free(sanitized);
    try writeUnlockedAtomic(request_path, sanitized);
    defer u.remove(request_path);
    var keep_output = false;
    defer if (!keep_output) u.remove(output_path);

    try runCalibrationCompile(ctx, stream, .{
        .args = &.{ "compile-personal-l1", "--request", request_path, "--output", output_path },
        .required_success_fields = &.{ "firFile", "digest" },
        .fallback_detail = "Personal L1 calibration compilation rejected",
        .fallback_detail_extractor = extractPersonalL1ErrorDetail,
        .keep_output = &keep_output,
    });
}

const InspectedLibrary = struct {
    arena: std.heap.ArenaAllocator,
    library_value: u.Value,
    results_json: []u8,
    summary_json: []u8,
    id: []const u8,

    fn deinit(self: *InspectedLibrary) void {
        u.a.free(self.results_json);
        u.a.free(self.summary_json);
        self.arena.deinit();
    }
};

fn runInspectSubprocess(
    ctx: RequestContext,
    command: []const u8,
    body: []const u8,
    cancel_scan_id: ?u64,
) !?[]u8 {
    const executable = inspectExecutable(ctx) catch return null;
    defer u.a.free(executable);
    var argv = std.ArrayList([]const u8).init(u.a);
    defer argv.deinit();
    var owned_args = std.ArrayList([]u8).init(u.a);
    defer owned_args.deinit();
    defer for (owned_args.items) |arg| u.a.free(arg);
    const is_batch = isBatchWrapper(executable);
    if (is_batch) {
        if (hasShellMetacharacters(executable)) return null;
        try argv.append("cmd.exe");
        try argv.append("/c");
    }
    try argv.append(executable);
    try argv.append(command);
    var body_document: ?std.json.Parsed(u.Value) = null;
    defer if (body_document) |*document| document.deinit();
    if (body.len != 0) {
        body_document = u.parse(body) catch return error.InvalidRequest;
    } else if (!std.mem.eql(u8, command, "inspect-sofa")) {
        return error.InvalidRequest;
    }
    if (body_document) |*document| {
        const root = u.field(document.value, "root");
        if (command[0] == 'i') {
            const mode = u.string(u.field(document.value, "mode")) catch "";
            if (mode.len != 0) {
                const mode_arg = try u.a.dupe(u8, mode);
                try owned_args.append(mode_arg);
                try argv.append("--mode");
                try argv.append(mode_arg);
            }
            const inputs = u.field(document.value, "inputs");
            if (inputs == .array) {
                for (inputs.array.items) |input| {
                    const path_arg = try u.a.dupe(u8, u.string(input) catch "");
                    try owned_args.append(path_arg);
                    try argv.append("--input");
                    try argv.append(path_arg);
                }
            }
            if (root == .string and root.string.len != 0) {
                const root_arg = try u.a.dupe(u8, root.string);
                try owned_args.append(root_arg);
                try argv.append("--root");
                try argv.append(root_arg);
            }
        } else {
            const manifest = u.string(u.field(document.value, "manifest")) catch
                u.string(u.field(document.value, "path")) catch "";
            if (manifest.len != 0) {
                const manifest_arg = try u.a.dupe(u8, manifest);
                try owned_args.append(manifest_arg);
                try argv.append("--manifest");
                try argv.append(manifest_arg);
            }
            for ([_][]const u8{ "request", "output" }) |field_name| {
                if (u.string(u.field(document.value, field_name)) catch null) |text| {
                    const arg = try u.a.dupe(u8, text);
                    try owned_args.append(arg);
                    try argv.append(if (std.mem.eql(u8, field_name, "request")) "--request" else "--output");
                    try argv.append(arg);
                }
            }
            const max_candidates = u.number(u.field(document.value, "maxCandidates")) catch 0;
            if (max_candidates != 0) {
                const max_arg = try std.fmt.allocPrint(u.a, "{d}", .{max_candidates});
                try owned_args.append(max_arg);
                try argv.append("--max-candidates");
                try argv.append(max_arg);
            }
            for ([_][]const u8{ "current", "libraryId" }) |field_name| {
                if (u.string(u.field(document.value, field_name)) catch null) |text| {
                    const arg = try u.a.dupe(u8, text);
                    try owned_args.append(arg);
                    try argv.append(if (std.mem.eql(u8, field_name, "current")) "--current" else "--library-id");
                    try argv.append(arg);
                }
            }
            if (u.field(document.value, "approvedRoots") == .array) {
                for (u.field(document.value, "approvedRoots").array.items) |root_value| {
                    const root_text = u.string(root_value) catch continue;
                    const root_arg = try u.a.dupe(u8, root_text);
                    try owned_args.append(root_arg);
                    try argv.append("--approved-root");
                    try argv.append(root_arg);
                }
            }
        }
    }
    if (is_batch) {
        for (argv.items[2..]) |arg| {
            if (hasShellMetacharacters(arg)) return null;
        }
    }
    const result = runChildBoundedWithCancel(u.a, argv.items, 4 * 1024 * 1024, inspectTimeoutMs(command), cancel_scan_id) catch |err| switch (err) {
        error.ChildCancelled => return error.ChildCancelled,
        error.ChildTimedOut => return error.BinauralInspectTimeout,
        else => return null,
    };
    defer if (result.stderr.len != 0) u.a.free(result.stderr);
    const success = switch (result.term) {
        .Exited => |code| code == 0,
        else => false,
    };
    if (!success) {
        if (result.stdout.len != 0) u.a.free(result.stdout);
        return null;
    }
    return result.stdout;
}

/// Parses each NDJSON line from `inspect-sofa` exactly once into an arena-owned
/// structured `std.json.Value` object plus serialized `results`/`summary` JSON
/// strings for scan status polling, avoiding double JSON parsing in `upsertLibrary`.
fn parseInspectedLibrary(
    ndjson_stdout: []const u8,
    body: []const u8,
    fallback_library_id: ?[]const u8,
) !?InspectedLibrary {
    var arena = std.heap.ArenaAllocator.init(u.a);
    errdefer arena.deinit();
    const alloc = arena.allocator();

    var body_document: ?std.json.Parsed(u.Value) = null;
    defer if (body_document) |*document| document.deinit();
    if (body.len != 0) {
        body_document = u.parse(body) catch null;
    }

    var entries_arr = std.json.Array.init(alloc);
    var summary_val: u.Value = .{ .object = std.json.ObjectMap.init(alloc) };
    var results_buf = std.ArrayList(u8).init(u.a);
    errdefer results_buf.deinit();
    try results_buf.append('[');
    var summary_slice: []const u8 = "{}";
    var entry_count: usize = 0;

    var lines = std.mem.splitScalar(u8, ndjson_stdout, '\n');
    while (lines.next()) |line| {
        const trimmed = std.mem.trim(u8, line, " \r\t");
        if (trimmed.len == 0) continue;
        const parsed_val = std.json.parseFromSliceLeaky(u.Value, alloc, trimmed, .{ .allocate = .alloc_always }) catch {
            results_buf.deinit();
            arena.deinit();
            return null;
        };
        const record = u.string(u.field(parsed_val, "type")) catch u.string(u.field(parsed_val, "record")) catch "";
        if (std.mem.eql(u8, record, "summary")) {
            summary_val = parsed_val;
            summary_slice = trimmed;
        } else {
            try entries_arr.append(parsed_val);
            if (entry_count != 0) try results_buf.append(',');
            try results_buf.appendSlice(trimmed);
            entry_count += 1;
        }
    }
    try results_buf.append(']');

    var generated_name: ?[]u8 = null;
    defer if (generated_name) |name| u.a.free(name);
    var input_name: []const u8 = if (body_document) |*document|
        u.string(u.field(document.value, "name")) catch
            u.string(u.field(document.value, "id")) catch ""
    else
        "";
    if (input_name.len == 0) {
        if (fallback_library_id) |lib_id| {
            input_name = lib_id;
        } else {
            const serial = scan_counter.fetchAdd(1, .monotonic) + 1;
            generated_name = try std.fmt.allocPrint(u.a, "sofa-library-{d}", .{serial});
            input_name = generated_name.?;
        }
    }
    const owned_id = try alloc.dupe(u8, fallback_library_id orelse input_name);
    const owned_name = try alloc.dupe(u8, input_name);
    const mode_str = if (body_document) |*document| u.string(u.field(document.value, "mode")) catch "files" else "files";
    const owned_mode = try alloc.dupe(u8, mode_str);
    const root_str = if (body_document) |*document| u.string(u.field(document.value, "root")) catch "" else "";
    const owned_root = try alloc.dupe(u8, root_str);
    const enabled = if (body_document) |*document|
        (if (u.field(document.value, "enabled") == .bool) u.yes(u.field(document.value, "enabled")) else true)
    else
        true;

    var inputs_arr = std.json.Array.init(alloc);
    if (body_document) |*document| {
        if (u.field(document.value, "inputs") == .array) {
            for (u.field(document.value, "inputs").array.items) |input| {
                if (input == .string) {
                    try inputs_arr.append(.{ .string = try alloc.dupe(u8, input.string) });
                }
            }
        }
    }

    var lib_obj = std.json.ObjectMap.init(alloc);
    try lib_obj.put("id", .{ .string = owned_id });
    try lib_obj.put("name", .{ .string = owned_name });
    try lib_obj.put("mode", .{ .string = owned_mode });
    try lib_obj.put("root", .{ .string = owned_root });
    try lib_obj.put("revision", .{ .integer = 1 });
    try lib_obj.put("enabled", .{ .bool = enabled });
    try lib_obj.put("inputs", .{ .array = inputs_arr });
    if (body_document) |*document| {
        if (u.string(u.field(document.value, "notes")) catch null) |notes_str| {
            try lib_obj.put("notes", .{ .string = try alloc.dupe(u8, notes_str) });
        }
    }
    try lib_obj.put("results", .{ .array = entries_arr });
    try lib_obj.put("summary", summary_val);
    try lib_obj.put("updatedAt", .{ .integer = std.time.milliTimestamp() });

    const summary_json = try u.a.dupe(u8, summary_slice);
    errdefer u.a.free(summary_json);
    const results_json = try results_buf.toOwnedSlice();

    return .{
        .arena = arena,
        .library_value = .{ .object = lib_obj },
        .results_json = results_json,
        .summary_json = summary_json,
        .id = owned_id,
    };
}

fn upsertLibrary(path: []const u8, library_value: *u.Value) !u64 {
    var guard = try FileWriteGuard.acquire(path);
    defer guard.release();
    const bytes = try readOrEmpty(path, "libraries");
    defer u.a.free(bytes);
    var existing = try u.parse(bytes);
    defer existing.deinit();
    const old_revision = u.number(u.field(existing.value, "revision")) catch 0;
    var libraries = std.ArrayList(u.Value).init(u.a);
    defer libraries.deinit();
    const old = u.field(existing.value, "libraries");
    if (old == .array) for (old.array.items) |entry| try libraries.append(entry);
    const incoming_id = u.string(u.field(library_value.*, "id")) catch return error.InvalidLibraryPatch;
    const revision = old_revision + 1;
    if (library_value.* == .object) try library_value.object.put("revision", .{ .integer = @intCast(revision) });
    var replaced = false;
    for (libraries.items) |*entry| {
        if (std.mem.eql(u8, u.string(u.field(entry.*, "id")) catch "", incoming_id)) {
            entry.* = library_value.*;
            replaced = true;
            break;
        }
    }
    if (!replaced) try libraries.append(library_value.*);
    for (libraries.items) |*entry| {
        if (entry.* == .object) try entry.*.object.put("revision", .{ .integer = @intCast(revision) });
    }
    const output = try u.json(.{ .revision = revision, .libraries = libraries.items });
    defer u.a.free(output);
    try writeUnlockedAtomic(path, output);
    return revision;
}

const AsyncScanJob = struct {
    scan_id: u64,
    home: []u8,
    root: []u8,
    body: []u8,
    libraries_path: []u8,
    rescan_library_id: ?[]u8,

    fn deinit(self: *AsyncScanJob) void {
        u.a.free(self.home);
        u.a.free(self.root);
        u.a.free(self.body);
        u.a.free(self.libraries_path);
        if (self.rescan_library_id) |lib_id| u.a.free(lib_id);
        u.a.destroy(self);
    }
};

fn runAsyncScanJob(job: *AsyncScanJob) void {
    defer job.deinit();
    if (isScanCancelled(job.scan_id)) return;

    const ctx = RequestContext{ .home = job.home, .root = job.root };
    const raw_stdout = runInspectSubprocess(ctx, "inspect-sofa", job.body, job.scan_id) catch |err| switch (err) {
        error.ChildCancelled => return,
        error.BinauralInspectTimeout => {
            failScan(job.scan_id, "BinauralInspectTimeout");
            return;
        },
        else => {
            failScan(job.scan_id, "BinauralInspectFailed");
            return;
        },
    } orelse {
        failScan(job.scan_id, "BinauralInspectFailed");
        return;
    };
    defer u.a.free(raw_stdout);

    if (isScanCancelled(job.scan_id)) return;

    var inspected = (parseInspectedLibrary(raw_stdout, job.body, job.rescan_library_id) catch {
        failScan(job.scan_id, "BinauralInspectFailed");
        return;
    }) orelse {
        failScan(job.scan_id, "BinauralInspectFailed");
        return;
    };
    defer inspected.deinit();

    // Atomically check cancellation and enter the non-cancellable commit phase
    // before mutating sofa-libraries.json so cancelScan cannot race before or
    // after upsertLibrary.
    if (!beginScanCommit(job.scan_id)) return;

    const revision = upsertLibrary(job.libraries_path, &inspected.library_value) catch {
        failScan(job.scan_id, "LibraryWriteFailed");
        return;
    };

    const reported_lib_id = job.rescan_library_id orelse inspected.id;
    completeScan(
        job.scan_id,
        inspected.results_json,
        inspected.summary_json,
        reported_lib_id,
        revision,
        job.rescan_library_id != null,
    ) catch {
        failScan(job.scan_id, "ScanStateUpdateFailed");
    };
}

fn enqueueAsyncScan(
    ctx: RequestContext,
    libraries_path: []const u8,
    body: []const u8,
    rescan_library_id: ?[]const u8,
) !u64 {
    const id = scanId();
    try registerRunningScan(id, rescan_library_id);
    errdefer failScan(id, "ScanDispatchFailed");

    const job = try u.a.create(AsyncScanJob);
    errdefer u.a.destroy(job);
    const home_copy = try u.a.dupe(u8, ctx.home);
    errdefer u.a.free(home_copy);
    const root_copy = try u.a.dupe(u8, ctx.root);
    errdefer u.a.free(root_copy);
    const body_copy = try u.a.dupe(u8, body);
    errdefer u.a.free(body_copy);
    const libs_copy = try u.a.dupe(u8, libraries_path);
    errdefer u.a.free(libs_copy);
    const rescan_copy: ?[]u8 = if (rescan_library_id) |lib_id| try u.a.dupe(u8, lib_id) else null;
    errdefer if (rescan_copy) |lib_id| u.a.free(lib_id);

    job.* = .{
        .scan_id = id,
        .home = home_copy,
        .root = root_copy,
        .body = body_copy,
        .libraries_path = libs_copy,
        .rescan_library_id = rescan_copy,
    };

    const pool = try ensureScanPool();
    try pool.spawn(runAsyncScanJob, .{job});
    return id;
}

fn dispatchScan(ctx: RequestContext, stream: std.net.Stream, method: []const u8, path: []const u8, body: []const u8) !bool {
    const prefix = "/api/web/binaural/";
    if (!std.mem.startsWith(u8, path, prefix)) return false;
    const tail = path[prefix.len..];
    const libraries_path = try jsonPath(ctx, "sofa-libraries.json");
    defer u.a.free(libraries_path);
    const history_path = try jsonPath(ctx, "binaural-selection-history.json");
    defer u.a.free(history_path);

    if (std.mem.eql(u8, tail, "calibration/compile-fr")) {
        try compileFr(ctx, stream, method, body);
        return true;
    }

    if (std.mem.eql(u8, tail, "catalog") and std.mem.eql(u8, method, "GET")) {
        const default_root = try u.join(&.{ ctx.home, "sofa-libraries" });
        defer u.a.free(default_root);
        const PackView = struct {
            id: []const u8,
            name: []const u8,
            region: []const u8,
            subjectCount: u32,
            sampleRateHz: u32,
            approxSizeMb: u32,
            license: []const u8,
            commercialSafe: bool,
            recommendedForChinese: bool,
            sourceUrl: []const u8,
            defaultDir: []const u8,
            installed: bool,
            installedFiles: usize,
        };
        var owned_dirs = std.ArrayList([]u8).init(u.a);
        defer {
            for (owned_dirs.items) |d| u.a.free(d);
            owned_dirs.deinit();
        }
        var views: [catalog_packs.len]PackView = undefined;
        for (catalog_packs, 0..) |pack, idx| {
            const dir = try u.join(&.{ default_root, pack.id });
            try owned_dirs.append(dir);
            const count = countSofaFiles(dir);
            views[idx] = .{
                .id = pack.id,
                .name = pack.name,
                .region = pack.region,
                .subjectCount = pack.subject_count,
                .sampleRateHz = pack.sample_rate_hz,
                .approxSizeMb = pack.approx_size_mb,
                .license = pack.license,
                .commercialSafe = pack.commercial_safe,
                .recommendedForChinese = pack.recommended_for_chinese,
                .sourceUrl = pack.source_url,
                .defaultDir = dir,
                .installed = count > 0,
                .installedFiles = count,
            };
        }
        try send(stream, 200, .{ .defaultRoot = default_root, .packs = views });
        return true;
    }

    if (std.mem.eql(u8, tail, "catalog/download") and std.mem.eql(u8, method, "POST")) {
        var req = (try parseRequestObject(stream, body)) orelse return true;
        defer req.deinit();
        const pack_id = u.string(u.field(req.value, "packId")) catch {
            try send(stream, 400, .{ .@"error" = "InvalidPack" });
            return true;
        };
        const pack = findCatalogPack(pack_id) orelse {
            try send(stream, 400, .{ .@"error" = "InvalidPack" });
            return true;
        };
        const ack = switch (u.field(req.value, "acknowledgeLicense")) {
            .bool => |v| v,
            else => false,
        };
        if (!ack) {
            try send(stream, 400, .{ .@"error" = "LicenseAcknowledgementRequired" });
            return true;
        }
        const auto_scan = switch (u.field(req.value, "autoScan")) {
            .bool => |v| v,
            else => true,
        };
        const custom_dest = u.string(u.field(req.value, "destination")) catch "";
        const trimmed_dest = std.mem.trim(u8, custom_dest, " \t\r\n");
        const raw_dest = if (trimmed_dest.len != 0)
            try u.a.dupe(u8, trimmed_dest)
        else
            try u.join(&.{ ctx.home, "sofa-libraries", pack.id });
        defer u.a.free(raw_dest);
        const dest = resolveCatalogDestination(ctx.home, raw_dest) catch {
            try send(stream, 400, .{ .@"error" = "InvalidPath" });
            return true;
        };
        errdefer u.a.free(dest);

        const custom_name = u.string(u.field(req.value, "name")) catch "";
        const trimmed_name = std.mem.trim(u8, custom_name, " \t\r\n");
        const lib_name = try u.a.dupe(u8, if (trimmed_name.len != 0) trimmed_name else pack.name);
        errdefer u.a.free(lib_name);

        const script_path = resolveCatalogScript(ctx) catch {
            u.a.free(dest);
            u.a.free(lib_name);
            try send(stream, 500, .{ .@"error" = "CatalogDownloaderMissing" });
            return true;
        };
        errdefer u.a.free(script_path);

        const downloads_dir = try u.join(&.{ ctx.home, "sofa-downloads" });
        defer u.a.free(downloads_dir);
        std.fs.cwd().makePath(downloads_dir) catch {};

        const id = nextDownloadId();
        var id_buf: [32]u8 = undefined;
        const id_text = try std.fmt.bufPrint(&id_buf, "{d}", .{id});
        const status_name = try std.fmt.allocPrint(u.a, "download-{s}.json", .{id_text});
        defer u.a.free(status_name);
        const cancel_name = try std.fmt.allocPrint(u.a, "download-{s}.cancel", .{id_text});
        defer u.a.free(cancel_name);
        const status_path = try u.join(&.{ downloads_dir, status_name });
        errdefer u.a.free(status_path);
        const cancel_path = try u.join(&.{ downloads_dir, cancel_name });
        errdefer u.a.free(cancel_path);

        const job = try u.a.create(CatalogDownloadJob);
        job.* = .{
            .home = try u.a.dupe(u8, ctx.home),
            .root = try u.a.dupe(u8, ctx.root),
            .backend_runtime_dir = try u.a.dupe(u8, ctx.backend_runtime_dir),
            .script_path = script_path,
            .pack_id = try u.a.dupe(u8, pack.id),
            .library_name = lib_name,
            .destination = dest,
            .status_path = status_path,
            .cancel_path = cancel_path,
            .libraries_path = try u.a.dupe(u8, libraries_path),
            .download_id = id,
            .auto_scan = auto_scan,
        };
        const reply_dest = try u.a.dupe(u8, job.destination);
        defer u.a.free(reply_dest);
        job.writeStatus("downloading", 0, pack.subject_count, "Starting...", 0, null, null);
        const thread = std.Thread.spawn(.{}, CatalogDownloadJob.run, .{job}) catch {
            job.deinit();
            try send(stream, 500, .{ .@"error" = "DownloadThreadFailed" });
            return true;
        };
        thread.detach();
        try send(stream, 200, .{
            .downloadId = id_text,
            .packId = pack.id,
            .status = "downloading",
            .destination = reply_dest,
            .autoScan = auto_scan,
        });
        return true;
    }

    if (std.mem.startsWith(u8, tail, "catalog/download/")) {
        const rest = tail["catalog/download/".len..];
        const downloads_dir = try u.join(&.{ ctx.home, "sofa-downloads" });
        defer u.a.free(downloads_dir);
        if (std.mem.endsWith(u8, rest, "/cancel") and std.mem.eql(u8, method, "POST")) {
            const id_text = rest[0 .. rest.len - "/cancel".len];
            if (!isDigitsOnly(id_text)) {
                try send(stream, 400, .{ .@"error" = "InvalidDownloadId" });
                return true;
            }
            const cancel_name = try std.fmt.allocPrint(u.a, "download-{s}.cancel", .{id_text});
            defer u.a.free(cancel_name);
            const cancel_path = try u.join(&.{ downloads_dir, cancel_name });
            defer u.a.free(cancel_path);
            std.fs.cwd().makePath(downloads_dir) catch {};
            try writeUnlockedAtomic(cancel_path, "cancel");
            try send(stream, 200, .{ .downloadId = id_text, .status = "cancelling" });
            return true;
        }
        if (std.mem.eql(u8, method, "GET") and isDigitsOnly(rest)) {
            const status_name = try std.fmt.allocPrint(u.a, "download-{s}.json", .{rest});
            defer u.a.free(status_name);
            const status_path = try u.join(&.{ downloads_dir, status_name });
            defer u.a.free(status_path);
            const bytes = u.read(status_path) catch |err| switch (err) {
                error.FileNotFound => {
                    try send(stream, 404, .{ .@"error" = "NotFound" });
                    return true;
                },
                else => return err,
            };
            defer u.a.free(bytes);
            try sendRawJson(stream, 200, bytes);
            return true;
        }
    }

    if (std.mem.eql(u8, tail, "libraries")) {
        if (std.mem.eql(u8, method, "GET")) {
            const bytes = try readOrEmpty(libraries_path, "libraries");
            defer u.a.free(bytes);
            try sendRawJson(stream, 200, bytes);
            return true;
        }
    }
    if (std.mem.eql(u8, tail, "libraries/scan")) {
        if (std.mem.eql(u8, method, "POST")) {
            const id = enqueueAsyncScan(ctx, libraries_path, body, null) catch |err| switch (err) {
                error.ScanQueueFull => {
                    try send(stream, 503, .{ .@"error" = "ServerBusy" });
                    return true;
                },
                else => return err,
            };
            try send(stream, 200, .{ .scanId = id, .status = "running", .results = [_]u.Value{}, .summary = .{} });
            return true;
        }
    }
    if ((std.mem.eql(u8, tail, "libraries/candidates") or std.mem.eql(u8, tail, "selection/candidates")) and std.mem.eql(u8, method, "POST")) {
        var request = (try parseRequestObject(stream, body)) orelse return true;
        defer request.deinit();
        const manifest_value = u.field(request.value, "manifest");
        const manifest = if (manifest_value == .string) pathUnderHome(ctx, manifest_value.string, false) catch {
            try send(stream, 400, .{ .@"error" = "InvalidPath" });
            return true;
        } else try jsonPath(ctx, "sofa-libraries.json");
        defer u.a.free(manifest);
        try request.value.object.put("manifest", .{ .string = try request.arena.allocator().dupe(u8, manifest) });
        var approved = std.json.Array.init(request.arena.allocator());
        try approved.append(.{ .string = try request.arena.allocator().dupe(u8, ctx.home) });
        try approved.append(.{ .string = try request.arena.allocator().dupe(u8, ctx.root) });
        if (u.read(libraries_path)) |library_bytes| {
            defer u.a.free(library_bytes);
            if (u.parse(library_bytes)) |library_doc_value| {
                var library_doc = library_doc_value;
                defer library_doc.deinit();
                if (u.field(library_doc.value, "libraries") == .array) for (u.field(library_doc.value, "libraries").array.items) |library| {
                    if (u.field(library, "enabled") == .bool and !u.yes(u.field(library, "enabled"))) continue;
                    for ([_][]const u8{ "root", "path" }) |field_name| if (u.string(u.field(library, field_name)) catch null) |text| try approved.append(.{ .string = try request.arena.allocator().dupe(u8, text) });
                    if (u.field(library, "inputs") == .array) for (u.field(library, "inputs").array.items) |input| if (input == .string) try approved.append(.{ .string = try request.arena.allocator().dupe(u8, input.string) });
                };
            } else |_| {}
        } else |_| {}
        try request.value.object.put("approvedRoots", .{ .array = approved });
        const normalized = try u.json(request.value);
        defer u.a.free(normalized);
        if (!sync_subprocess_limiter.tryAcquire()) {
            try send(stream, 503, .{ .@"error" = "ServerBusy" });
            return true;
        }
        defer sync_subprocess_limiter.release();
        const metadata = (try dispatchInspect(ctx, stream, "build-candidates", normalized, .{})) orelse return true;
        defer u.a.free(metadata);
        try sendRawJson(stream, 200, metadata);
        return true;
    }
    if (std.mem.eql(u8, tail, "selection/preview") and std.mem.eql(u8, method, "POST")) {
        var request = (try parseRequestObject(stream, body)) orelse return true;
        defer request.deinit();
        if (std.mem.eql(u8, u.string(u.field(request.value, "action")) catch "", "preview")) {
            if (u.field(request.value, "sofaPath") != .null) {
                const safe = pathUnderHome(ctx, u.string(u.field(request.value, "sofaPath")) catch "", true) catch {
                    try send(stream, 400, .{ .@"error" = "InvalidPath" });
                    return true;
                };
                defer u.a.free(safe);
                try request.value.object.put("sofaPath", .{ .string = try request.arena.allocator().dupe(u8, safe) });
            }
        }
        if (builtin.os.tag != .windows) {
            try send(stream, 503, .{ .@"error" = "BackendUnavailable" });
            return true;
        }
        const reply = backend.requestWeb(ctx.backend_runtime_dir, ctx.fallback_web_dir, ctx.allow_runtime_fallback, "preview-binaural-profile", request.value) catch |err| {
            const code: u16 = if (err == error.StalePreviewSession or err == error.BinauralPreviewUnavailable) 409 else if (err == error.BackendUnavailable) 503 else 400;
            try send(stream, code, .{ .@"error" = @errorName(err) });
            return true;
        };
        defer u.a.free(reply);
        try sendRawJson(stream, 200, reply);
        return true;
    }
    if (std.mem.eql(u8, tail, "selection/audition-audio") and std.mem.eql(u8, method, "POST")) {
        const inflight = audition_inflight.fetchAdd(1, .acq_rel);
        if (inflight >= 2) {
            _ = audition_inflight.fetchSub(1, .acq_rel);
            try send(stream, 503, .{ .@"error" = "AuditionBusy" });
            return true;
        }
        defer _ = audition_inflight.fetchSub(1, .acq_rel);
        var request = (try parseRequestObject(stream, body)) orelse return true;
        defer request.deinit();
        for ([_][]const u8{ "sofaPath", "brirPath" }) |key| if (u.field(request.value, key) != .null) {
            const safe = pathUnderHome(ctx, u.string(u.field(request.value, key)) catch "", true) catch {
                try send(stream, 400, .{ .@"error" = "InvalidPath" });
                return true;
            };
            defer u.a.free(safe);
            try request.value.object.put(key, .{ .string = try request.arena.allocator().dupe(u8, safe) });
        };
        if (request.value.object.getPtr("hptf")) |hptf_ptr| if (hptf_ptr.* == .object and hptf_ptr.object.get("firFile") != null) {
            const safe = pathUnderHome(ctx, u.string(hptf_ptr.object.get("firFile").?) catch "", false) catch {
                try send(stream, 400, .{ .@"error" = "InvalidPath" });
                return true;
            };
            defer u.a.free(safe);
            try hptf_ptr.object.put("firFile", .{ .string = try request.arena.allocator().dupe(u8, safe) });
        };
        const tmp_dir = try jsonPath(ctx, "tmp-audition");
        defer u.a.free(tmp_dir);
        try std.fs.cwd().makePath(tmp_dir);
        var nonce_bytes: [16]u8 = undefined;
        std.crypto.random.bytes(&nonce_bytes);
        const nonce = std.fmt.fmtSliceHexLower(&nonce_bytes);
        const request_path = try u.fmt("{s}\\request-{s}.json", .{ tmp_dir, nonce });
        defer u.a.free(request_path);
        const output_path = try u.fmt("{s}\\output-{s}.wav", .{ tmp_dir, nonce });
        defer u.a.free(output_path);
        const sanitized = try u.json(request.value);
        defer u.a.free(sanitized);
        try writeUnlockedAtomic(request_path, sanitized);
        defer u.remove(request_path);
        try request.value.object.put("request", .{ .string = try request.arena.allocator().dupe(u8, request_path) });
        try request.value.object.put("output", .{ .string = try request.arena.allocator().dupe(u8, output_path) });
        const request_json = try u.json(request.value);
        defer u.a.free(request_json);
        const inspected = (try dispatchInspect(ctx, stream, "render-audition", request_json, .{})) orelse return true;
        u.a.free(inspected);
        defer u.remove(output_path);
        const audio = u.read(output_path) catch {
            try send(stream, 502, .{ .@"error" = "BinauralInspectFailed" });
            return true;
        };
        defer u.a.free(audio);
        const riff_valid = audio.len >= 44 and std.mem.eql(u8, audio[0..4], "RIFF") and std.mem.eql(u8, audio[8..12], "WAVE") and (@as(u64, std.mem.readInt(u32, audio[4..8], .little)) + 8 == audio.len);
        if (audio.len > 4 * 1024 * 1024 or !riff_valid) {
            try send(stream, 502, .{ .@"error" = "InvalidWave" });
            return true;
        }
        try sendRawResponse(stream, 200, "audio/wav", audio);
        return true;
    }
    if (std.mem.eql(u8, tail, "calibration/compile-personal-l1")) {
        try compilePersonalL1(ctx, stream, method, body);
        return true;
    }
    if (std.mem.startsWith(u8, tail, "libraries/scan/")) {
        const rest = tail["libraries/scan/".len..];
        if (std.mem.endsWith(u8, rest, "/cancel")) {
            if (std.mem.eql(u8, method, "POST")) {
                const id_text = rest[0 .. rest.len - "/cancel".len];
                const final_status = (cancelScan(id_text) catch null) orelse {
                    try send(stream, 404, .{ .@"error" = "NotFound" });
                    return true;
                };
                defer u.a.free(final_status);
                try send(stream, 200, .{ .scanId = id_text, .status = final_status });
                return true;
            }
        } else if (std.mem.eql(u8, method, "GET")) {
            var state = (knownScan(rest) catch null) orelse {
                try send(stream, 404, .{ .@"error" = "NotFound" });
                return true;
            };
            defer state.deinit();
            const payload = try serializeScanState(&state);
            defer u.a.free(payload);
            try sendRawJson(stream, 200, payload);
            return true;
        }
    }
    if (std.mem.startsWith(u8, tail, "libraries/") and !std.mem.eql(u8, tail, "libraries/scan") and !std.mem.startsWith(u8, tail, "libraries/scan/")) {
        const rest = tail["libraries/".len..];
        if (std.mem.endsWith(u8, rest, "/rescan") and std.mem.count(u8, rest, "/") == 1) {
            if (std.mem.eql(u8, method, "POST")) {
                const id = try decodePathComponent(rest[0 .. rest.len - "/rescan".len]);
                defer u.a.free(id);
                if (id.len == 0 or !libraryExists(libraries_path, id)) {
                    try send(stream, 404, .{ .@"error" = "NotFound" });
                    return true;
                }
                var scan_body: []u8 = try u.a.dupe(u8, body);
                defer u.a.free(scan_body);
                if (body.len == 0 or std.mem.eql(u8, std.mem.trim(u8, body, " \r\n\t"), "{}")) {
                    const stored = try u.read(libraries_path);
                    defer u.a.free(stored);
                    var stored_doc = try u.parse(stored);
                    defer stored_doc.deinit();
                    const stored_libraries = u.field(stored_doc.value, "libraries");
                    if (stored_libraries != .array) return error.InvalidLibraryFile;
                    for (stored_libraries.array.items) |entry| if (std.mem.eql(u8, u.string(u.field(entry, "id")) catch "", id)) {
                        const inputs = u.field(entry, "inputs");
                        const mode = u.field(entry, "mode");
                        const root = u.field(entry, "root");
                        const encoded = try u.json(.{ .mode = mode, .root = root, .inputs = inputs, .name = u.field(entry, "name"), .enabled = u.field(entry, "enabled"), .notes = u.field(entry, "notes") });
                        u.a.free(scan_body);
                        scan_body = encoded;
                        break;
                    };
                }
                const scan_id = enqueueAsyncScan(ctx, libraries_path, scan_body, id) catch |err| switch (err) {
                    error.ScanQueueFull => {
                        try send(stream, 503, .{ .@"error" = "ServerBusy" });
                        return true;
                    },
                    else => return err,
                };
                try send(stream, 200, .{ .scanId = scan_id, .status = "running", .library = .{ .id = id }, .results = [_]u.Value{}, .summary = .{} });
                return true;
            }
        } else if (std.mem.indexOfScalar(u8, rest, '/') == null) {
            const slash = std.mem.indexOfScalar(u8, rest, '/');
            const encoded_id = if (slash) |i| rest[0..i] else rest;
            const id = try decodePathComponent(encoded_id);
            defer u.a.free(id);
            if (id.len == 0) {
                try send(stream, 404, .{ .@"error" = "NotFound" });
                return true;
            }
            if (!libraryExists(libraries_path, id)) {
                try send(stream, 404, .{ .@"error" = "NotFound" });
                return true;
            }
            if (std.mem.eql(u8, method, "DELETE")) {
                var expected_revision: ?u64 = null;
                if (body.len != 0) {
                    var delete_document = (try parseRequestObject(stream, body)) orelse return true;
                    defer delete_document.deinit();
                    const supplied = u.field(delete_document.value, "revision");
                    const supplied_expected = u.field(delete_document.value, "expectedRevision");
                    if (supplied != .null) expected_revision = u.number(supplied) catch {
                        try send(stream, 400, .{ .@"error" = "InvalidRequest" });
                        return true;
                    };
                    if (supplied_expected != .null) expected_revision = u.number(supplied_expected) catch {
                        try send(stream, 400, .{ .@"error" = "InvalidRequest" });
                        return true;
                    };
                }
                const revision = removeLibrary(libraries_path, id, expected_revision) catch |err| switch (err) {
                    error.RevisionConflict => {
                        try send(stream, 409, .{ .@"error" = "RevisionConflict" });
                        return true;
                    },
                    else => return err,
                };
                try send(stream, 200, .{ .revision = revision, .removedId = id });
                return true;
            }
            if (std.mem.eql(u8, method, "PATCH")) {
                const revision = patchLibrary(libraries_path, id, body) catch |err| switch (err) {
                    error.RevisionConflict => {
                        try send(stream, 409, .{ .@"error" = "RevisionConflict" });
                        return true;
                    },
                    error.InvalidLibraryPatch => {
                        try send(stream, 400, .{ .@"error" = "InvalidLibraryPatch" });
                        return true;
                    },
                    else => return err,
                };
                try send(stream, 200, .{ .revision = revision, .library = .{ .id = id, .revision = revision } });
                return true;
            }
            if (std.mem.eql(u8, method, "GET")) {
                const bytes = try u.read(libraries_path);
                defer u.a.free(bytes);
                var document = try u.parse(bytes);
                defer document.deinit();
                const libraries = u.field(document.value, "libraries");
                if (libraries != .array) {
                    try send(stream, 500, .{ .@"error" = "InvalidLibraryFile" });
                    return true;
                }
                for (libraries.array.items) |entry| {
                    if (std.mem.eql(u8, u.string(u.field(entry, "id")) catch "", id)) {
                        const encoded = try u.json(entry);
                        defer u.a.free(encoded);
                        try sendRawJson(stream, 200, encoded);
                        return true;
                    }
                }
                try send(stream, 404, .{ .@"error" = "NotFound" });
                return true;
            }
        }
    }
    if (std.mem.eql(u8, tail, "selection/summary") and std.mem.eql(u8, method, "POST")) {
        var incoming = (try parseRequestObject(stream, body)) orelse return true;
        defer incoming.deinit();
        if (containsPii(incoming.value)) {
            try send(stream, 400, .{ .@"error" = "PiiNotAllowed" });
            return true;
        }
        const allowed = [_][]const u8{ "sessionId", "mode", "rounds", "roundCount", "localizationScore", "timbreScore", "holdoutConsistent", "decision", "winnerClusterId", "completedAt", "aborted", "auditionMode", "candidateCount", "choice" };
        var iterator = incoming.value.object.iterator();
        while (iterator.next()) |entry| {
            var known = false;
            for (allowed) |key| if (std.mem.eql(u8, entry.key_ptr.*, key)) {
                known = true;
                break;
            };
            if (!known) {
                try send(stream, 400, .{ .@"error" = "InvalidSummary" });
                return true;
            }
        }
        var history_lock = try FileWriteGuard.acquire(history_path);
        defer history_lock.release();
        var existing: []const u8 = "[]";
        var owns_existing = false;
        if (u.read(history_path)) |bytes| {
            existing = bytes;
            owns_existing = true;
        } else |_| {}
        defer if (owns_existing) u.a.free(@constCast(existing));
        var history = u.parse(existing) catch {
            try send(stream, 400, .{ .@"error" = "InvalidSummary" });
            return true;
        };
        defer history.deinit();
        if (history.value != .array) {
            try send(stream, 400, .{ .@"error" = "InvalidSummary" });
            return true;
        }
        var entries = std.ArrayList(u.Value).init(u.a);
        defer entries.deinit();
        for (history.value.array.items) |entry| try entries.append(entry);
        try entries.append(incoming.value);
        if (entries.items.len > 32) {
            const drop = entries.items.len - 32;
            std.mem.copyForwards(u.Value, entries.items[0..32], entries.items[drop..]);
            entries.items.len = 32;
        }
        const combined = try u.json(entries.items);
        defer u.a.free(combined);
        const count = entries.items.len;
        try writeUnlockedAtomic(history_path, combined);
        try send(stream, 200, .{ .saved = true, .count = count });
        return true;
    }
    try send(stream, 404, .{ .@"error" = "NotFound" });
    return true;
}

pub fn dispatch(ctx: RequestContext, stream: std.net.Stream, method: []const u8, path: []const u8, body: []const u8) !bool {
    return dispatchScan(ctx, stream, method, path, body);
}

test "SOFA scan identifiers are monotonic and owned" {
    const first = scanId();
    const second = scanId();
    try std.testing.expect(second > first);
    try rememberScan(first, "complete", "[{\"type\":\"entry\"}]", "{\"type\":\"summary\"}");
    var id_buffer: [32]u8 = undefined;
    const id_text = try std.fmt.bufPrint(&id_buffer, "{d}", .{first});
    var state = (knownScan(id_text) catch null) orelse unreachable;
    defer state.deinit();
    try std.testing.expectEqualStrings("complete", state.status);
    try std.testing.expectEqualStrings("[{\"type\":\"entry\"}]", state.results);
}

test "SOFA route prefix matching stays exact" {
    try std.testing.expect(std.mem.startsWith(u8, "/api/web/binaural/libraries", "/api/web/binaural/"));
    try std.testing.expect(!std.mem.startsWith(u8, "/api/web/other/libraries", "/api/web/binaural/"));
}

test "compile FR route and output directory helpers stay scoped" {
    try std.testing.expect(isCompileFrRoute("/api/web/binaural/calibration/compile-fr"));
    try std.testing.expect(!isCompileFrRoute("/api/web/binaural/calibration/compile-fr/extra"));
    try std.testing.expect(!isCompileFrRoute("/api/web/other/calibration/compile-fr"));

    const output_dir = try compileOutputDir(.{ .home = "compile-fr-test-home", .root = "root" });
    defer u.a.free(output_dir);
    try std.testing.expect(std.mem.endsWith(u8, output_dir, "headphone-calibrations"));
}

test "compile FR response classification maps compiler contracts" {
    try std.testing.expectEqual(.success, classifyCompileResponse(0, " \r\n{\"ok\":true,\"firFile\":\"x\"}\n"));
    try std.testing.expectEqual(.protocol_error, classifyCompileResponse(0, "{\"ok\":false}"));
    try std.testing.expectEqual(.protocol_error, classifyCompileResponse(0, "not-json"));
    try std.testing.expectEqual(.rejected_json, classifyCompileResponse(20, "{\"ok\":false,\"error\":\"InvalidFR\"}"));
    try std.testing.expectEqual(.rejected_json, classifyCompileResponse(2, "{\"ok\":false,\"error\":\"InsufficientMeasurements\",\"detail\":\"exactly five reseatings are required per ear\"}"));
    try std.testing.expectEqual(.rejected_json, classifyCompileResponse(20, "{\"ok\":false,\"error\":\"CalibrationCompileFailed\",\"detail\":\"singular curve\"}"));
    try std.testing.expectEqual(.rejected_fallback, classifyCompileResponse(2, "{\"ok\":false}"));
    try std.testing.expectEqual(.rejected_fallback, classifyCompileResponse(20, "{\"ok\":true,\"error\":\"Bad\"}"));
    try std.testing.expectEqual(.rejected_fallback, classifyCompileResponse(20, "not-json"));
    try std.testing.expectEqual(.unavailable, classifyCompileResponse(1, "{\"ok\":false}"));
    try std.testing.expectEqual(.unavailable, classifyCompileResponse(null, "{\"ok\":true}"));
    try std.testing.expect(hasShellMetacharacters("x\" & whoami & \""));
    try std.testing.expect(!hasShellMetacharacters("D:\\merula\\build\\headphone-calibrations\\req.json"));
    try std.testing.expectEqual(@as(u32, 120_000), inspectTimeoutMs("inspect-sofa"));
    try std.testing.expectEqual(@as(u32, 120_000), inspectTimeoutMs("build-candidates"));
    try std.testing.expectEqual(@as(u32, 30_000), inspectTimeoutMs("render-audition"));
    try std.testing.expect(findCatalogPack("sonicom-chinese-east-asian-48k") != null);
    try std.testing.expect(findCatalogPack("sadie2-v2-2-human-48k") != null);
    try std.testing.expect(findCatalogPack("riec-east-asian-human-48k") != null);
    try std.testing.expect(findCatalogPack("hutubs-measured-44k") != null);
    try std.testing.expect(findCatalogPack("unknown-pack") == null);
    try std.testing.expect(isDigitsOnly("1798658000001"));
    try std.testing.expect(!isDigitsOnly("../etc"));
}

test "catalog destination confinement enforces home boundary and rejects traversal and junctions" {
    try std.testing.expectError(error.InvalidPath, resolveCatalogDestination("D:\\merula\\home", ""));
    try std.testing.expectError(error.InvalidPath, resolveCatalogDestination("D:\\merula\\home", "\\\\server\\share\\sofa"));
    try std.testing.expectError(error.InvalidPath, resolveCatalogDestination("D:\\merula\\home", "D:\\merula\\home\\..\\escape"));
    try std.testing.expectError(error.InvalidPath, resolveCatalogDestination("D:\\merula\\home", "D:\\merula\\home\\sofa & whoami"));
    try std.testing.expectError(error.InvalidPath, resolveCatalogDestination("D:\\merula\\home", "D:\\outside\\sofa"));
    try std.testing.expectError(error.InvalidPath, resolveCatalogDestination("D:\\merula\\home", "D:\\"));
    try std.testing.expectError(error.InvalidPath, resolveCatalogDestination("D:\\merula\\home", "D:\\merula\\home"));

    if (builtin.os.tag != .windows) {
        // Windows drive paths cannot be verified on non-Windows and must fail closed.
        try std.testing.expectError(
            error.InvalidPath,
            resolveCatalogDestination("D:\\merula\\home", "D:\\merula\\home\\sofa-libraries\\custom"),
        );

        var tmp = std.testing.tmpDir(.{});
        defer tmp.cleanup();
        try tmp.dir.makePath("Home/sofa-libraries");
        try tmp.dir.makePath("home");
        try tmp.dir.makePath("outside");

        const home_path = try tmp.dir.realpathAlloc(u.a, "Home");
        defer u.a.free(home_path);
        const lower_home = try tmp.dir.realpathAlloc(u.a, "home");
        defer u.a.free(lower_home);
        const outside_path = try tmp.dir.realpathAlloc(u.a, "outside");
        defer u.a.free(outside_path);

        const default_pack = try u.join(&.{ home_path, "sofa-libraries", "sadie2-v2-2-human-48k" });
        defer u.a.free(default_pack);
        const resolved_default = try resolveCatalogDestination(home_path, default_pack);
        defer u.a.free(resolved_default);
        try std.testing.expectEqualStrings(default_pack, resolved_default);

        const relative_custom = try resolveCatalogDestination(home_path, "sofa-libraries/custom-pack");
        defer u.a.free(relative_custom);
        try std.testing.expect(std.mem.endsWith(u8, relative_custom, "/sofa-libraries/custom-pack"));

        const wrong_case = try u.join(&.{ lower_home, "pack" });
        defer u.a.free(wrong_case);
        try std.testing.expectError(error.InvalidPath, resolveCatalogDestination(home_path, wrong_case));
        try std.testing.expectError(error.InvalidPath, resolveCatalogDestination(home_path, outside_path));

        const link_dir = try u.join(&.{ home_path, "link-outside" });
        defer u.a.free(link_dir);
        try std.fs.cwd().symLink(outside_path, link_dir, .{ .is_directory = true });
        try std.testing.expectError(error.InvalidPath, resolveCatalogDestination(home_path, link_dir));
        const under_link = try u.join(&.{ link_dir, "nested-pack" });
        defer u.a.free(under_link);
        try std.testing.expectError(error.InvalidPath, resolveCatalogDestination(home_path, under_link));
        try std.testing.expectError(error.InvalidPath, resolveCatalogDestination(home_path, "link-outside/nested-pack"));
        return;
    }

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.makePath("home/sofa-libraries");
    try tmp.dir.makePath("outside");

    const home_path = try tmp.dir.realpathAlloc(u.a, "home");
    defer u.a.free(home_path);
    const outside_path = try tmp.dir.realpathAlloc(u.a, "outside");
    defer u.a.free(outside_path);

    const default_pack = try u.join(&.{ home_path, "sofa-libraries", "sadie2-v2-2-human-48k" });
    defer u.a.free(default_pack);
    const resolved_default = try resolveCatalogDestination(home_path, default_pack);
    defer u.a.free(resolved_default);
    try std.testing.expect(std.mem.endsWith(u8, resolved_default, "sadie2-v2-2-human-48k"));

    const relative_custom = try resolveCatalogDestination(home_path, "sofa-libraries\\custom-pack");
    defer u.a.free(relative_custom);
    try std.testing.expect(std.mem.endsWith(u8, relative_custom, "custom-pack"));

    try std.testing.expectError(error.InvalidPath, resolveCatalogDestination(home_path, outside_path));

    const junction_dir = try u.join(&.{ home_path, "junction-dest" });
    defer u.a.free(junction_dir);
    var mklink = std.process.Child.init(&.{ "cmd.exe", "/c", "mklink", "/J", junction_dir, outside_path }, u.a);
    mklink.stdin_behavior = .Ignore;
    mklink.stdout_behavior = .Ignore;
    mklink.stderr_behavior = .Ignore;
    const term = try mklink.spawnAndWait();
    try std.testing.expectEqual(std.process.Child.Term{ .Exited = 0 }, term);
    try std.testing.expectError(error.InvalidPath, resolveCatalogDestination(home_path, junction_dir));
}

test "compileFr request sanitizer confines FR file paths to home and preserves inline requests" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.makePath("home/curves");
    try tmp.dir.makePath("root/curves");
    try tmp.dir.makePath("outside");
    try tmp.dir.writeFile(.{ .sub_path = "home/curves/left.csv", .data = "frequency,raw\n20,0\n1000,0\n20000,0\n" });
    try tmp.dir.writeFile(.{ .sub_path = "home/curves/right.txt", .data = "20 0\n1000 0\n20000 0\n" });
    try tmp.dir.writeFile(.{ .sub_path = "home/curves/target.csv", .data = "frequency,raw\n20,0\n1000,0\n20000,0\n" });
    try tmp.dir.writeFile(.{ .sub_path = "root/curves/in-root.csv", .data = "frequency,raw\n20,0\n1000,0\n20000,0\n" });
    try tmp.dir.writeFile(.{ .sub_path = "outside/secret.csv", .data = "frequency,raw\n20,0\n1000,0\n20000,0\n" });

    const home_path = try tmp.dir.realpathAlloc(u.a, "home");
    defer u.a.free(home_path);
    const root_path = try tmp.dir.realpathAlloc(u.a, "root");
    defer u.a.free(root_path);
    const left_file = try tmp.dir.realpathAlloc(u.a, "home/curves/left.csv");
    defer u.a.free(left_file);
    const right_file = try tmp.dir.realpathAlloc(u.a, "home/curves/right.txt");
    defer u.a.free(right_file);
    const target_file = try tmp.dir.realpathAlloc(u.a, "home/curves/target.csv");
    defer u.a.free(target_file);
    const in_root_file = try tmp.dir.realpathAlloc(u.a, "root/curves/in-root.csv");
    defer u.a.free(in_root_file);
    const outside_file = try tmp.dir.realpathAlloc(u.a, "outside/secret.csv");
    defer u.a.free(outside_file);
    const curves_dir = try tmp.dir.realpathAlloc(u.a, "home/curves");
    defer u.a.free(curves_dir);

    const ctx = RequestContext{ .home = home_path, .root = root_path };

    // Inline FR compilation without paths continues to work.
    {
        var doc = try u.parse("{\"leftText\":\"frequency,raw\\n20,0\\n1000,0\\n20000,0\\n\",\"taps\":256}");
        defer doc.deinit();
        const sanitized = try sanitizeCompileFrRequest(ctx, &doc);
        defer u.a.free(sanitized);
        try std.testing.expect(std.mem.indexOf(u8, sanitized, "leftText") != null);
    }

    // Valid in-home leftPath, rightPath, and targetPath succeed and are canonicalized.
    {
        const raw_json = try u.json(.{
            .leftPath = left_file,
            .rightPath = right_file,
            .targetPath = target_file,
            .curveMode = "raw-custom-target",
        });
        defer u.a.free(raw_json);
        var doc = try u.parse(raw_json);
        defer doc.deinit();
        const sanitized = try sanitizeCompileFrRequest(ctx, &doc);
        defer u.a.free(sanitized);
        try std.testing.expect(std.mem.indexOf(u8, sanitized, "left.csv") != null);
        try std.testing.expect(std.mem.indexOf(u8, sanitized, "right.txt") != null);
        try std.testing.expect(std.mem.indexOf(u8, sanitized, "target.csv") != null);
    }

    // Outside-home, root-only, directory, UNC, and traversal paths are rejected.
    const bad_cases = [_][]const u8{
        outside_file,
        in_root_file,
        curves_dir,
        "\\\\server\\share\\fr.csv",
        "..\\outside\\secret.csv",
    };
    for ([_][]const u8{ "leftPath", "rightPath", "targetPath" }) |field_key| {
        for (bad_cases) |bad_path| {
            const raw_json = try std.fmt.allocPrint(u.a, "{{\"{s}\":{}}}", .{ field_key, std.json.fmt(bad_path, .{}) });
            defer u.a.free(raw_json);
            var doc = try u.parse(raw_json);
            defer doc.deinit();
            try std.testing.expectError(error.InvalidPath, sanitizeCompileFrRequest(ctx, &doc));
        }
    }

    if (builtin.os.tag == .windows) {
        const outside_dir = try tmp.dir.realpathAlloc(u.a, "outside");
        defer u.a.free(outside_dir);
        const junction_dir = try u.join(&.{ home_path, "fr-junction" });
        defer u.a.free(junction_dir);
        var mklink = std.process.Child.init(&.{ "cmd.exe", "/c", "mklink", "/J", junction_dir, outside_dir }, u.a);
        mklink.stdin_behavior = .Ignore;
        mklink.stdout_behavior = .Ignore;
        mklink.stderr_behavior = .Ignore;
        const term = try mklink.spawnAndWait();
        try std.testing.expectEqual(std.process.Child.Term{ .Exited = 0 }, term);

        const through_junction = try u.join(&.{ junction_dir, "secret.csv" });
        defer u.a.free(through_junction);
        const raw_json = try u.json(.{ .leftPath = through_junction });
        defer u.a.free(raw_json);
        var doc = try u.parse(raw_json);
        defer doc.deinit();
        try std.testing.expectError(error.InvalidPath, sanitizeCompileFrRequest(ctx, &doc));
    } else {
        try std.testing.expect(!pathIsUnder("/tmp/home/secret.csv", "/tmp/Home"));
        try std.testing.expect(pathIsUnder("/tmp/Home/secret.csv", "/tmp/Home"));

        const outside_dir = try tmp.dir.realpathAlloc(u.a, "outside");
        defer u.a.free(outside_dir);
        const link_dir = try u.join(&.{ home_path, "fr-symlink" });
        defer u.a.free(link_dir);
        try std.fs.cwd().symLink(outside_dir, link_dir, .{ .is_directory = true });

        const through_link = try u.join(&.{ link_dir, "secret.csv" });
        defer u.a.free(through_link);
        const raw_json = try u.json(.{ .leftPath = through_link });
        defer u.a.free(raw_json);
        var doc = try u.parse(raw_json);
        defer doc.deinit();
        try std.testing.expectError(error.InvalidPath, sanitizeCompileFrRequest(ctx, &doc));
    }
}

test "compileFr request sanitizer rejects non-object JSON roots with InvalidRequest" {
    const ctx = RequestContext{ .home = "compile-fr-test-home", .root = "compile-fr-test-root" };
    for ([_][]const u8{ "[]", "null", "1", "\"text\"", "true" }) |non_object_json| {
        var doc = try u.parse(non_object_json);
        defer doc.deinit();
        try std.testing.expectError(error.InvalidRequest, sanitizeCompileFrRequest(ctx, &doc));
    }
}

const TestHttpReply = struct {
    status: u16,
    body: []u8,

    fn deinit(self: *TestHttpReply) void {
        u.a.free(self.body);
    }
};

fn dispatchForTest(ctx: RequestContext, method: []const u8, path: []const u8, body: []const u8) !TestHttpReply {
    const addr = try std.net.Address.parseIp4("127.0.0.1", 0);
    var server = try addr.listen(.{ .reuse_address = true });
    defer server.deinit();

    const ClientState = struct {
        listen_addr: std.net.Address,
        raw: []u8 = &.{},
        err: ?anyerror = null,

        fn run(self: *@This()) void {
            const client = std.net.tcpConnectToAddress(self.listen_addr) catch |e| {
                self.err = e;
                return;
            };
            defer client.close();
            self.raw = client.reader().readAllAlloc(u.a, 1024 * 1024) catch |e| {
                self.err = e;
                return;
            };
        }
    };

    var client_state = ClientState{ .listen_addr = server.listen_address };
    const client_thread = try std.Thread.spawn(.{}, ClientState.run, .{&client_state});
    const conn = try server.accept();
    const dispatch_err: ?anyerror = blk: {
        _ = dispatch(ctx, conn.stream, method, path, body) catch |e| break :blk e;
        break :blk null;
    };
    conn.stream.close();
    client_thread.join();
    if (dispatch_err) |e| {
        if (client_state.raw.len != 0) u.a.free(client_state.raw);
        return e;
    }
    if (client_state.err) |e| return e;
    defer u.a.free(client_state.raw);

    const header_end = std.mem.indexOf(u8, client_state.raw, "\r\n\r\n") orelse return error.InvalidHttpResponse;
    const first_line_end = std.mem.indexOf(u8, client_state.raw[0..header_end], "\r\n") orelse header_end;
    const first_line = client_state.raw[0..first_line_end];
    var parts = std.mem.splitScalar(u8, first_line, ' ');
    _ = parts.next() orelse return error.InvalidHttpResponse;
    const status_str = parts.next() orelse return error.InvalidHttpResponse;
    const status = try std.fmt.parseInt(u16, status_str, 10);
    const resp_body = try u.a.dupe(u8, client_state.raw[header_end + 4 ..]);
    return .{ .status = status, .body = resp_body };
}

fn writeMockScript(dir: std.fs.Dir, name: []const u8, content: []const u8) ![]u8 {
    const file = try dir.createFile(name, .{});
    defer file.close();
    try file.writeAll(content);
    if (builtin.os.tag != .windows) {
        try file.chmod(0o755);
    }
    const resolved = try dir.realpathAlloc(u.a, name);
    if (builtin.os.tag == .windows and std.mem.startsWith(u8, resolved, "\\\\?\\")) {
        defer u.a.free(resolved);
        return try u.a.dupe(u8, resolved[4..]);
    }
    return resolved;
}

test "runChildBounded terminates stalled subprocess after timeout_ms" {
    const start_ms = std.time.milliTimestamp();
    const argv: []const []const u8 = if (builtin.os.tag == .windows)
        &.{ "ping.exe", "-n", "15", "127.0.0.1" }
    else
        &.{ "/bin/sleep", "15" };
    const result = runChildBounded(u.a, argv, 64 * 1024, 150);
    const elapsed_ms = std.time.milliTimestamp() - start_ms;
    try std.testing.expectError(error.ChildTimedOut, result);
    try std.testing.expect(elapsed_ms >= 100 and elapsed_ms < 5000);
}

test "runChildBounded terminates shell-wrapped grandchild subprocess without pipe hang" {
    const start_ms = std.time.milliTimestamp();
    const argv: []const []const u8 = if (builtin.os.tag == .windows)
        &.{ "cmd.exe", "/c", "ping", "-n", "8", "127.0.0.1" }
    else
        &.{ "/bin/sh", "-c", "/bin/sleep 6" };
    const result = runChildBounded(u.a, argv, 64 * 1024, 150);
    const elapsed_ms = std.time.milliTimestamp() - start_ms;
    try std.testing.expectError(error.ChildTimedOut, result);
    try std.testing.expect(elapsed_ms >= 100 and elapsed_ms < 5000);
}

test "runChildBounded kills POSIX process group including shell-wrapped grandchild" {
    if (builtin.os.tag == .windows) return;

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);
    const pid_file = try u.join(&.{ home, "grandchild.pid" });
    defer u.a.free(pid_file);

    const cmd = try u.fmt("/bin/sleep 30 & echo $! > \"{s}\"; wait", .{pid_file});
    defer u.a.free(cmd);
    const argv = [_][]const u8{ "/bin/sh", "-c", cmd };

    const start_ms = std.time.milliTimestamp();
    const result = runChildBounded(u.a, &argv, 64 * 1024, 250);
    const elapsed_ms = std.time.milliTimestamp() - start_ms;
    try std.testing.expectError(error.ChildTimedOut, result);
    try std.testing.expect(elapsed_ms >= 200 and elapsed_ms < 5000);

    const pid_text_raw = try u.read(pid_file);
    defer u.a.free(pid_text_raw);
    const grandchild_pid = try std.fmt.parseInt(std.posix.pid_t, std.mem.trim(u8, pid_text_raw, " \r\n\t"), 10);
    try std.testing.expect(grandchild_pid > 1);

    // Wait briefly for the OS to finalize grandchild termination after SIGKILL to -pgid.
    var dead = false;
    var iter: usize = 0;
    while (iter < 40) : (iter += 1) {
        if (std.posix.kill(grandchild_pid, 0)) |_| {
            std.time.sleep(10 * std.time.ns_per_ms);
        } else |err| switch (err) {
            error.ProcessNotFound => {
                dead = true;
                break;
            },
            else => return err,
        }
    }
    try std.testing.expect(dead);
}

test "classifyWindowsWaitResult treats WAIT_FAILED and abnormal values as wait_failed" {
    if (builtin.os.tag == .windows) {
        try std.testing.expectEqual(@as(u32, u.c.WAIT_OBJECT_0), win_wait_object_0);
        try std.testing.expectEqual(@as(u32, u.c.WAIT_TIMEOUT), win_wait_timeout);
        try std.testing.expectEqual(@as(u32, u.c.WAIT_FAILED), win_wait_failed);
    }
    try std.testing.expectEqual(ChildWaitOutcome.exited, classifyWindowsWaitResult(win_wait_object_0));
    try std.testing.expectEqual(ChildWaitOutcome.timed_out, classifyWindowsWaitResult(win_wait_timeout));
    try std.testing.expectEqual(ChildWaitOutcome.wait_failed, classifyWindowsWaitResult(win_wait_failed));
    try std.testing.expectEqual(ChildWaitOutcome.wait_failed, classifyWindowsWaitResult(win_wait_abandoned));
    try std.testing.expectEqual(ChildWaitOutcome.wait_failed, classifyWindowsWaitResult(0x0000_0042));
    try std.testing.expectEqual(ChildWaitOutcome.cancelled, classifyWindowsMultiWaitResult(win_wait_object_1, true));
    try std.testing.expectEqual(ChildWaitOutcome.wait_failed, classifyWindowsMultiWaitResult(win_wait_object_1, false));
    try std.testing.expectEqual(ChildWaitOutcome.exited, classifyWindowsMultiWaitResult(win_wait_object_0, true));
    try std.testing.expectEqual(ChildWaitOutcome.timed_out, classifyWindowsMultiWaitResult(win_wait_timeout, true));
    try std.testing.expectEqual(ChildWaitOutcome.wait_failed, classifyWindowsMultiWaitResult(win_wait_failed, true));
}

test "runChildBounded terminates and reaps boundedly on WAIT_FAILED and abnormal wait results" {
    defer test_wait_result_override = null;
    const argv: []const []const u8 = if (builtin.os.tag == .windows)
        &.{ "ping.exe", "-n", "15", "127.0.0.1" }
    else
        &.{ "/bin/sleep", "15" };

    for ([_]u32{ win_wait_failed, win_wait_abandoned, 0x0000_0042 }) |abnormal_res| {
        test_wait_result_override = abnormal_res;
        const start_ms = std.time.milliTimestamp();
        const result = runChildBounded(u.a, argv, 64 * 1024, 15_000);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;
        try std.testing.expectError(error.ChildWaitFailed, result);
        try std.testing.expect(elapsed_ms < 5000);
    }
}

test "cancelScan does not race before or during upsertLibrary commit" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);
    const libraries_path = try u.join(&.{ home, "sofa-libraries.json" });
    defer u.a.free(libraries_path);

    // Case A: cancel arrives before beginScanCommit -> commit is rejected and file is untouched.
    const cancel_first_id = scanId();
    try registerRunningScan(cancel_first_id, null);
    var id_buf_a: [32]u8 = undefined;
    const id_text_a = try std.fmt.bufPrint(&id_buf_a, "{d}", .{cancel_first_id});
    const status_a = (try cancelScan(id_text_a)) orelse unreachable;
    defer u.a.free(status_a);
    try std.testing.expectEqualStrings("cancelled", status_a);
    try std.testing.expect(!beginScanCommit(cancel_first_id));
    try std.testing.expect(!u.exists(libraries_path));

    // Case B: cancel arrives while upsertLibrary commit is in flight -> cancel waits and observes "complete".
    const commit_first_id = scanId();
    try registerRunningScan(commit_first_id, null);
    try std.testing.expect(beginScanCommit(commit_first_id));

    const CancelWaiter = struct {
        id: u64,
        started: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
        finished: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
        result_status: ?[]u8 = null,

        fn run(self: *@This()) void {
            var buf: [32]u8 = undefined;
            const text = std.fmt.bufPrint(&buf, "{d}", .{self.id}) catch return;
            self.started.store(true, .release);
            self.result_status = (cancelScan(text) catch null);
            self.finished.store(true, .release);
        }
    };

    var waiter_b = CancelWaiter{ .id = commit_first_id };
    const thread_b = try std.Thread.spawn(.{}, CancelWaiter.run, .{&waiter_b});
    while (!waiter_b.started.load(.acquire)) std.time.sleep(1 * std.time.ns_per_ms);
    std.time.sleep(20 * std.time.ns_per_ms);
    // Cancel must still be blocked while committing is true.
    try std.testing.expect(!waiter_b.finished.load(.acquire));

    const ndjson =
        \\{"type":"entry","path":"commit-race.sofa","status":"ok"}
        \\{"type":"summary","total":1,"valid":1}
        \\
    ;
    var inspected = (try parseInspectedLibrary(ndjson, "{\"name\":\"commit-race-lib\",\"mode\":\"files\"}", null)) orelse unreachable;
    defer inspected.deinit();
    const rev = try upsertLibrary(libraries_path, &inspected.library_value);
    try std.testing.expectEqual(@as(u64, 1), rev);
    try completeScan(commit_first_id, inspected.results_json, inspected.summary_json, inspected.id, rev, false);

    thread_b.join();
    try std.testing.expect(waiter_b.result_status != null);
    defer u.a.free(waiter_b.result_status.?);
    try std.testing.expectEqualStrings("complete", waiter_b.result_status.?);

    var id_buf_b: [32]u8 = undefined;
    const id_text_b = try std.fmt.bufPrint(&id_buf_b, "{d}", .{commit_first_id});
    var final_state_b = (try knownScan(id_text_b)) orelse unreachable;
    defer final_state_b.deinit();
    try std.testing.expectEqualStrings("complete", final_state_b.status);
    try std.testing.expectEqual(@as(?u64, 1), final_state_b.library_revision);

    // Case C: cancel arrives while committing, and commit fails -> cancel unblocks and observes "failed".
    const commit_fail_id = scanId();
    try registerRunningScan(commit_fail_id, null);
    try std.testing.expect(beginScanCommit(commit_fail_id));

    var waiter_c = CancelWaiter{ .id = commit_fail_id };
    const thread_c = try std.Thread.spawn(.{}, CancelWaiter.run, .{&waiter_c});
    while (!waiter_c.started.load(.acquire)) std.time.sleep(1 * std.time.ns_per_ms);
    std.time.sleep(20 * std.time.ns_per_ms);
    try std.testing.expect(!waiter_c.finished.load(.acquire));

    failScan(commit_fail_id, "LibraryWriteFailed");
    thread_c.join();
    try std.testing.expect(waiter_c.result_status != null);
    defer u.a.free(waiter_c.result_status.?);
    try std.testing.expectEqualStrings("failed", waiter_c.result_status.?);
}

test "parseInspectedLibrary parses NDJSON once and upserts structured library" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);
    const libraries_path = try u.join(&.{ home, "sofa-libraries.json" });
    defer u.a.free(libraries_path);

    const ndjson =
        \\{"type":"entry","path":"room-a.sofa","status":"ok"}
        \\{"type":"entry","path":"room-b.sofa","status":"ok"}
        \\{"type":"summary","total":2,"valid":2}
        \\
    ;
    var inspected = (try parseInspectedLibrary(ndjson, "{\"name\":\"studio-lib\",\"mode\":\"directory\",\"root\":\"/sofa\"}", null)) orelse unreachable;
    defer inspected.deinit();

    try std.testing.expectEqualStrings("studio-lib", inspected.id);
    try std.testing.expect(inspected.library_value == .object);
    const results = u.field(inspected.library_value, "results");
    try std.testing.expect(results == .array and results.array.items.len == 2);
    try std.testing.expect(std.mem.indexOf(u8, inspected.results_json, "room-a.sofa") != null);
    try std.testing.expect(std.mem.indexOf(u8, inspected.summary_json, "\"valid\":2") != null);

    const rev1 = try upsertLibrary(libraries_path, &inspected.library_value);
    try std.testing.expectEqual(@as(u64, 1), rev1);
    const rev2 = try upsertLibrary(libraries_path, &inspected.library_value);
    try std.testing.expectEqual(@as(u64, 2), rev2);

    const saved_bytes = try u.read(libraries_path);
    defer u.a.free(saved_bytes);
    var saved = try u.parse(saved_bytes);
    defer saved.deinit();
    try std.testing.expectEqual(@as(u64, 2), try u.number(u.field(saved.value, "revision")));
    const saved_libs = u.field(saved.value, "libraries");
    try std.testing.expect(saved_libs == .array and saved_libs.array.items.len == 1);
}

test "sync subprocess admission cap returns HTTP 503 when saturated" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);
    const ctx = RequestContext{ .home = home, .root = home };

    try std.testing.expect(sync_subprocess_limiter.tryAcquire());
    defer sync_subprocess_limiter.release();
    try std.testing.expect(sync_subprocess_limiter.tryAcquire());
    defer sync_subprocess_limiter.release();
    try std.testing.expect(!sync_subprocess_limiter.tryAcquire());

    var compile_reply = try dispatchForTest(ctx, "POST", "/api/web/binaural/calibration/compile-fr", "{\"format\":\"rew\",\"curve\":\"100,0\"}");
    defer compile_reply.deinit();
    try std.testing.expectEqual(@as(u16, 503), compile_reply.status);
    try std.testing.expect(std.mem.indexOf(u8, compile_reply.body, "ServerBusy") != null);

    var cand_reply = try dispatchForTest(ctx, "POST", "/api/web/binaural/libraries/candidates", "{\"manifest\":\"m.json\"}");
    defer cand_reply.deinit();
    try std.testing.expectEqual(@as(u16, 503), cand_reply.status);
    try std.testing.expect(std.mem.indexOf(u8, cand_reply.body, "ServerBusy") != null);
}

test "runChildBoundedWithCancel interrupts long timeout wait immediately on cancelScan" {
    const cancel_id = scanId();
    try registerRunningScan(cancel_id, null);
    const id_text = try std.fmt.allocPrint(u.a, "{d}", .{cancel_id});
    defer u.a.free(id_text);

    const Canceller = struct {
        id_text: []const u8,
        fn run(self: *@This()) void {
            std.time.sleep(100 * std.time.ns_per_ms);
            if (cancelScan(self.id_text) catch null) |status| u.a.free(status);
        }
    };
    var canceller = Canceller{ .id_text = id_text };
    const cancel_thread = try std.Thread.spawn(.{}, Canceller.run, .{&canceller});
    defer cancel_thread.join();

    const argv: []const []const u8 = if (builtin.os.tag == .windows)
        &.{ "ping.exe", "-n", "30", "127.0.0.1" }
    else
        &.{ "/bin/sleep", "30" };

    const start_ms = std.time.milliTimestamp();
    const result = runChildBoundedWithCancel(u.a, argv, 64 * 1024, scan_timeout_ms, cancel_id);
    const elapsed_ms = std.time.milliTimestamp() - start_ms;
    try std.testing.expectError(error.ChildCancelled, result);
    try std.testing.expect(elapsed_ms < 3000);
}

test "async scan returns scanId immediately and cancel terminates running child without modifying sofa-libraries.json" {
    defer shutdown();

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const raw_home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(raw_home);
    const home = if (builtin.os.tag == .windows and std.mem.startsWith(u8, raw_home, "\\\\?\\"))
        raw_home[4..]
    else
        raw_home;
    const started_marker = try u.join(&.{ home, "child-started.txt" });
    defer u.a.free(started_marker);
    const libraries_path = try u.join(&.{ home, "sofa-libraries.json" });
    defer u.a.free(libraries_path);

    const script_body = if (builtin.os.tag == .windows)
        try u.fmt(
            "@echo off\r\necho started > \"{s}\"\r\nping.exe -n 30 127.0.0.1 > nul\r\n",
            .{started_marker},
        )
    else
        try u.fmt(
            "#!/bin/sh\necho $$ > \"{s}\"\nexec /bin/sleep 30\n",
            .{started_marker},
        );
    defer u.a.free(script_body);
    const script_name = if (builtin.os.tag == .windows) "mock-slow-inspect.cmd" else "mock-slow-inspect.sh";
    const script_path = try writeMockScript(tmp.dir, script_name, script_body);
    defer u.a.free(script_path);

    test_inspect_executable_override = script_path;
    defer test_inspect_executable_override = null;

    const ctx = RequestContext{ .home = home, .root = home };
    const t0 = std.time.milliTimestamp();
    var start_reply = try dispatchForTest(ctx, "POST", "/api/web/binaural/libraries/scan", "{\"mode\":\"files\",\"inputs\":[\"slow.sofa\"]}");
    defer start_reply.deinit();
    const post_ms = std.time.milliTimestamp() - t0;

    try std.testing.expectEqual(@as(u16, 200), start_reply.status);
    try std.testing.expect(post_ms < 500);
    var start_doc = try u.parse(start_reply.body);
    defer start_doc.deinit();
    try std.testing.expectEqualStrings("running", try u.string(u.field(start_doc.value, "status")));
    const id = try u.number(u.field(start_doc.value, "scanId"));

    // Wait until the child subprocess is actually running.
    var started = false;
    var wait_iter: usize = 0;
    while (wait_iter < 200) : (wait_iter += 1) {
        if (u.exists(started_marker)) {
            started = true;
            break;
        }
        std.time.sleep(10 * std.time.ns_per_ms);
    }
    try std.testing.expect(started);

    const cancel_path = try u.fmt("/api/web/binaural/libraries/scan/{d}/cancel", .{id});
    defer u.a.free(cancel_path);
    const cancel_t0 = std.time.milliTimestamp();
    var cancel_reply = try dispatchForTest(ctx, "POST", cancel_path, "");
    defer cancel_reply.deinit();
    try std.testing.expectEqual(@as(u16, 200), cancel_reply.status);
    try std.testing.expect(std.mem.indexOf(u8, cancel_reply.body, "\"cancelled\"") != null);

    // Wait for child handle to clear (proving child exited and was reaped).
    var child_exited = false;
    var reap_iter: usize = 0;
    while (reap_iter < 200) : (reap_iter += 1) {
        scan_mutex.lock();
        const active = if (findScanSlotLocked(id)) |slot| scan_states[slot].?.active_child != null else false;
        scan_mutex.unlock();
        if (!active) {
            child_exited = true;
            break;
        }
        std.time.sleep(5 * std.time.ns_per_ms);
    }
    const cancel_elapsed_ms = std.time.milliTimestamp() - cancel_t0;
    try std.testing.expect(child_exited);
    try std.testing.expect(cancel_elapsed_ms < (if (builtin.os.tag == .windows) @as(i64, 2000) else @as(i64, 500)));

    // Status remains cancelled and sofa-libraries.json was never written.
    const status_path = try u.fmt("/api/web/binaural/libraries/scan/{d}", .{id});
    defer u.a.free(status_path);
    var status_reply = try dispatchForTest(ctx, "GET", status_path, "");
    defer status_reply.deinit();
    try std.testing.expectEqual(@as(u16, 200), status_reply.status);
    try std.testing.expect(std.mem.indexOf(u8, status_reply.body, "\"cancelled\"") != null);
    try std.testing.expect(!u.exists(libraries_path));
}

test "8 concurrent scans leave HTTP worker pool responsive with low status-poll latency" {
    if (builtin.os.tag == .windows) return;
    defer shutdown();

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);

    const script_body =
        "#!/bin/sh\n" ++
        "/bin/sleep 0.2\n" ++
        "printf '{\"type\":\"entry\",\"path\":\"room.sofa\",\"status\":\"ok\"}\\n'\n" ++
        "printf '{\"type\":\"summary\",\"total\":1,\"valid\":1}\\n'\n";
    const script_path = try writeMockScript(tmp.dir, "mock-200ms-inspect.sh", script_body);
    defer u.a.free(script_path);

    test_inspect_executable_override = script_path;
    defer test_inspect_executable_override = null;

    const ctx = RequestContext{ .home = home, .root = home };
    var http_pool: std.Thread.Pool = undefined;
    try http_pool.init(.{ .allocator = u.a, .n_jobs = 8 });
    defer http_pool.deinit();

    var wg = std.Thread.WaitGroup{};
    var scan_latencies: [8]i64 = [_]i64{0} ** 8;
    var scan_statuses: [8]u16 = [_]u16{0} ** 8;
    var scan_ids: [8]u64 = [_]u64{0} ** 8;
    var poll_latencies: [8]i64 = [_]i64{0} ** 8;
    var poll_statuses: [8]u16 = [_]u16{0} ** 8;

    const ScanTask = struct {
        fn run(req_ctx: RequestContext, lat_out: *i64, status_out: *u16, id_out: *u64) void {
            const t0 = std.time.milliTimestamp();
            var reply = dispatchForTest(req_ctx, "POST", "/api/web/binaural/libraries/scan", "{\"mode\":\"files\",\"inputs\":[\"room.sofa\"]}") catch return;
            defer reply.deinit();
            lat_out.* = std.time.milliTimestamp() - t0;
            status_out.* = reply.status;
            if (u.parse(reply.body)) |parsed| {
                var doc = parsed;
                defer doc.deinit();
                id_out.* = u.number(u.field(doc.value, "scanId")) catch 0;
            } else |_| {}
        }
    };
    const PollTask = struct {
        fn run(req_ctx: RequestContext, lat_out: *i64, status_out: *u16) void {
            const t0 = std.time.milliTimestamp();
            var reply = dispatchForTest(req_ctx, "GET", "/api/web/binaural/libraries", "") catch return;
            defer reply.deinit();
            lat_out.* = std.time.milliTimestamp() - t0;
            status_out.* = reply.status;
        }
    };

    for (0..8) |i| {
        http_pool.spawnWg(&wg, ScanTask.run, .{ ctx, &scan_latencies[i], &scan_statuses[i], &scan_ids[i] });
    }
    for (0..8) |i| {
        http_pool.spawnWg(&wg, PollTask.run, .{ ctx, &poll_latencies[i], &poll_statuses[i] });
    }
    wg.wait();

    for (0..8) |i| {
        try std.testing.expectEqual(@as(u16, 200), scan_statuses[i]);
        try std.testing.expect(scan_ids[i] != 0);
        // Must return asynchronously well before the 200ms mock subprocess exits.
        try std.testing.expect(scan_latencies[i] < 100);
        try std.testing.expectEqual(@as(u16, 200), poll_statuses[i]);
        try std.testing.expect(poll_latencies[i] < 100);
    }

    // Wait for the first scan to reach "complete" and verify populated schema.
    const status_path = try u.fmt("/api/web/binaural/libraries/scan/{d}", .{scan_ids[0]});
    defer u.a.free(status_path);
    var completed = false;
    var iter: usize = 0;
    while (iter < 100) : (iter += 1) {
        var reply = try dispatchForTest(ctx, "GET", status_path, "");
        defer reply.deinit();
        if (std.mem.indexOf(u8, reply.body, "\"complete\"") != null) {
            try std.testing.expect(std.mem.indexOf(u8, reply.body, "room.sofa") != null);
            try std.testing.expect(std.mem.indexOf(u8, reply.body, "\"revision\":") != null);
            completed = true;
            break;
        }
        std.time.sleep(25 * std.time.ns_per_ms);
    }
    try std.testing.expect(completed);
}

test "async rescan returns scanId immediately and completes with changed=true" {
    if (builtin.os.tag == .windows) return;
    defer shutdown();

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);
    const libraries_path = try u.join(&.{ home, "sofa-libraries.json" });
    defer u.a.free(libraries_path);

    // Seed an existing library entry so rescan finds it.
    try writeLocked(libraries_path, "{\"revision\":1,\"libraries\":[{\"id\":\"my-lib\",\"name\":\"my-lib\",\"mode\":\"files\",\"root\":\"\",\"revision\":1,\"entries\":[],\"summary\":{}}]}");

    const script_body =
        "#!/bin/sh\n" ++
        "/bin/sleep 0.1\n" ++
        "printf '{\"type\":\"entry\",\"path\":\"updated.sofa\",\"status\":\"ok\"}\\n'\n" ++
        "printf '{\"type\":\"summary\",\"total\":1,\"valid\":1}\\n'\n";
    const script_path = try writeMockScript(tmp.dir, "mock-rescan.sh", script_body);
    defer u.a.free(script_path);

    test_inspect_executable_override = script_path;
    defer test_inspect_executable_override = null;

    const ctx = RequestContext{ .home = home, .root = home };
    const t0 = std.time.milliTimestamp();
    var rescan_reply = try dispatchForTest(ctx, "POST", "/api/web/binaural/libraries/my-lib/rescan", "{}");
    defer rescan_reply.deinit();
    const elapsed_ms = std.time.milliTimestamp() - t0;

    try std.testing.expectEqual(@as(u16, 200), rescan_reply.status);
    try std.testing.expect(elapsed_ms < 50);
    var rescan_doc = try u.parse(rescan_reply.body);
    defer rescan_doc.deinit();
    try std.testing.expectEqualStrings("running", try u.string(u.field(rescan_doc.value, "status")));
    const id = try u.number(u.field(rescan_doc.value, "scanId"));

    const status_path = try u.fmt("/api/web/binaural/libraries/scan/{d}", .{id});
    defer u.a.free(status_path);
    var completed = false;
    var iter: usize = 0;
    while (iter < 100) : (iter += 1) {
        var reply = try dispatchForTest(ctx, "GET", status_path, "");
        defer reply.deinit();
        if (std.mem.indexOf(u8, reply.body, "\"complete\"") != null) {
            try std.testing.expect(std.mem.indexOf(u8, reply.body, "\"changed\":true") != null);
            try std.testing.expect(std.mem.indexOf(u8, reply.body, "\"revision\":2") != null);
            try std.testing.expect(std.mem.indexOf(u8, reply.body, "updated.sofa") != null);
            completed = true;
            break;
        }
        std.time.sleep(20 * std.time.ns_per_ms);
    }
    try std.testing.expect(completed);
}

test "8 concurrent compile-fr requests leave at least 6 HTTP workers free" {
    if (builtin.os.tag == .windows) return;

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);

    const script_body =
        "#!/bin/sh\n" ++
        "/bin/sleep 0.25\n" ++
        "printf '{\"ok\":true,\"firFile\":\"out.wav\"}\\n'\n";
    const script_path = try writeMockScript(tmp.dir, "mock-compile-250ms.sh", script_body);
    defer u.a.free(script_path);

    test_inspect_executable_override = script_path;
    defer test_inspect_executable_override = null;

    const ctx = RequestContext{ .home = home, .root = home };
    var http_pool: std.Thread.Pool = undefined;
    try http_pool.init(.{ .allocator = u.a, .n_jobs = 8 });
    defer http_pool.deinit();

    var wg = std.Thread.WaitGroup{};
    var compile_statuses: [8]u16 = [_]u16{0} ** 8;
    var poll_latencies: [8]i64 = [_]i64{0} ** 8;
    var poll_statuses: [8]u16 = [_]u16{0} ** 8;

    const CompileTask = struct {
        fn run(req_ctx: RequestContext, status_out: *u16) void {
            var reply = dispatchForTest(req_ctx, "POST", "/api/web/binaural/calibration/compile-fr", "{\"format\":\"rew\",\"curve\":\"100,0\"}") catch return;
            defer reply.deinit();
            status_out.* = reply.status;
        }
    };
    const PollTask = struct {
        fn run(req_ctx: RequestContext, lat_out: *i64, status_out: *u16) void {
            const t0 = std.time.milliTimestamp();
            var reply = dispatchForTest(req_ctx, "GET", "/api/web/binaural/libraries", "") catch return;
            defer reply.deinit();
            lat_out.* = std.time.milliTimestamp() - t0;
            status_out.* = reply.status;
        }
    };

    for (0..8) |i| {
        http_pool.spawnWg(&wg, CompileTask.run, .{ ctx, &compile_statuses[i] });
    }
    // Brief stagger so the first 2 compiles enter the subprocess while excess 6 reject immediately.
    std.time.sleep(20 * std.time.ns_per_ms);
    for (0..8) |i| {
        http_pool.spawnWg(&wg, PollTask.run, .{ ctx, &poll_latencies[i], &poll_statuses[i] });
    }
    wg.wait();

    var ok_count: usize = 0;
    var busy_count: usize = 0;
    for (compile_statuses) |st| {
        if (st == 200) ok_count += 1 else if (st == 503) busy_count += 1;
    }
    try std.testing.expect(ok_count <= max_sync_subprocesses);
    try std.testing.expect(ok_count >= 1);
    try std.testing.expectEqual(@as(usize, 8), ok_count + busy_count);

    for (0..8) |i| {
        try std.testing.expectEqual(@as(u16, 200), poll_statuses[i]);
        try std.testing.expect(poll_latencies[i] < 100);
    }
}

test "runChildBounded reaps POSIX grandchild holding pipes on cancel, WAIT_FAILED, and stderr-reader spawn failure" {
    if (builtin.os.tag == .windows) return;

    const assertPidDead = struct {
        fn check(pid: std.posix.pid_t) !void {
            var dead = false;
            var iter: usize = 0;
            while (iter < 50) : (iter += 1) {
                if (std.posix.kill(pid, 0)) |_| {
                    std.time.sleep(10 * std.time.ns_per_ms);
                } else |err| switch (err) {
                    error.ProcessNotFound => {
                        dead = true;
                        break;
                    },
                    else => return err,
                }
            }
            try std.testing.expect(dead);
        }
    }.check;

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);

    // 1) Cancel path with shell grandchild actively holding stdout/stderr pipes.
    {
        const pid_file = try u.join(&.{ home, "cancel-gc.pid" });
        defer u.a.free(pid_file);
        const cmd = try u.fmt("(/bin/sleep 30) & echo $! > \"{s}\"; echo ready; echo err-ready >&2; wait", .{pid_file});
        defer u.a.free(cmd);
        const argv = [_][]const u8{ "/bin/sh", "-c", cmd };

        const cancel_id = scanId();
        try registerRunningScan(cancel_id, null);

        const CancelThread = struct {
            id: u64,
            pid_file: []const u8,
            fn run(self: *@This()) void {
                var iter: usize = 0;
                while (iter < 100) : (iter += 1) {
                    if (std.fs.openFileAbsolute(self.pid_file, .{})) |f| {
                        f.close();
                        break;
                    } else |_| {
                        std.time.sleep(10 * std.time.ns_per_ms);
                    }
                }
                const id_text = std.fmt.allocPrint(u.a, "{d}", .{self.id}) catch return;
                defer u.a.free(id_text);
                if (cancelScan(id_text) catch null) |status| u.a.free(status);
            }
        };
        var cancel_ctx = CancelThread{ .id = cancel_id, .pid_file = pid_file };
        const cancel_thread = try std.Thread.spawn(.{}, CancelThread.run, .{&cancel_ctx});
        defer cancel_thread.join();

        const start_ms = std.time.milliTimestamp();
        const result = runChildBoundedWithCancel(u.a, &argv, 64 * 1024, 10_000, cancel_id);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;
        try std.testing.expectError(error.ChildCancelled, result);
        try std.testing.expect(elapsed_ms < 5000);

        const pid_text = try u.read(pid_file);
        defer u.a.free(pid_text);
        const gc_pid = try std.fmt.parseInt(std.posix.pid_t, std.mem.trim(u8, pid_text, " \r\n\t"), 10);
        try assertPidDead(gc_pid);
    }

    // 2) WAIT_FAILED path with shell grandchild holding stdout/stderr pipes.
    {
        defer test_wait_result_override = null;
        const pid_file = try u.join(&.{ home, "waitfail-gc.pid" });
        defer u.a.free(pid_file);
        const cmd = try u.fmt("/bin/sleep 30 & echo $! > \"{s}\"; wait", .{pid_file});
        defer u.a.free(cmd);
        const argv = [_][]const u8{ "/bin/sh", "-c", cmd };

        test_wait_result_override = win_wait_failed;
        const start_ms = std.time.milliTimestamp();
        const result = runChildBounded(u.a, &argv, 64 * 1024, 10_000);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;
        try std.testing.expectError(error.ChildWaitFailed, result);
        try std.testing.expect(elapsed_ms < 5000);

        if (u.read(pid_file)) |pid_text| {
            defer u.a.free(pid_text);
            const trimmed = std.mem.trim(u8, pid_text, " \r\n\t");
            if (trimmed.len > 0) {
                const gc_pid = try std.fmt.parseInt(std.posix.pid_t, trimmed, 10);
                try assertPidDead(gc_pid);
            }
        } else |_| {}
    }

    // 3) stderr-reader thread spawn failure path with shell grandchild holding pipes.
    {
        defer test_fail_stderr_thread_spawn = false;
        const pid_file = try u.join(&.{ home, "stderrfail-gc.pid" });
        defer u.a.free(pid_file);
        const cmd = try u.fmt("/bin/sleep 30 & echo $! > \"{s}\"; wait", .{pid_file});
        defer u.a.free(cmd);
        const argv = [_][]const u8{ "/bin/sh", "-c", cmd };

        test_fail_stderr_thread_spawn = true;
        const start_ms = std.time.milliTimestamp();
        const result = runChildBounded(u.a, &argv, 64 * 1024, 10_000);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;
        try std.testing.expectError(error.SystemResources, result);
        try std.testing.expect(elapsed_ms < 5000);

        if (u.read(pid_file)) |pid_text| {
            defer u.a.free(pid_text);
            const trimmed = std.mem.trim(u8, pid_text, " \r\n\t");
            if (trimmed.len > 0) {
                const gc_pid = try std.fmt.parseInt(std.posix.pid_t, trimmed, 10);
                try assertPidDead(gc_pid);
            }
        } else |_| {}
    }
}

test "runChildBounded does not hang if detached POSIX grandchild keeps pipe open" {
    if (builtin.os.tag == .windows) return;

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);
    const pid_file = try u.join(&.{ home, "detached-gc.pid" });
    defer u.a.free(pid_file);

    // Spawn a grandchild in a new session so it survives -pgid SIGKILL while
    // inheriting stdout/stderr pipe write descriptors.
    const cmd = try u.fmt("setsid /bin/sleep 15 & echo $! > \"{s}\"; /bin/sleep 15", .{pid_file});
    defer u.a.free(cmd);
    const argv = [_][]const u8{ "/bin/sh", "-c", cmd };

    const start_ms = std.time.milliTimestamp();
    const result = runChildBounded(u.a, &argv, 64 * 1024, 250);
    const elapsed_ms = std.time.milliTimestamp() - start_ms;

    // Clean up the detached sleep process after measuring bounded return.
    if (u.read(pid_file)) |pid_text| {
        defer u.a.free(pid_text);
        const trimmed = std.mem.trim(u8, pid_text, " \r\n\t");
        if (std.fmt.parseInt(std.posix.pid_t, trimmed, 10)) |gc_pid| {
            if (gc_pid > 1) std.posix.kill(gc_pid, std.posix.SIG.KILL) catch {};
        } else |_| {}
    } else |_| {}

    try std.testing.expectError(error.ChildTimedOut, result);
    try std.testing.expect(elapsed_ms >= 200 and elapsed_ms < 5000);
}

test "runChildBounded does not hang when POSIX child exits immediately and detached grandchild keeps pipe open" {
    if (builtin.os.tag == .windows) return;

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);

    // 1. Timeout path: direct child exits 0 immediately while a setsid grandchild
    // keeps stdout/stderr pipe write ends open.
    {
        const pid_file = try u.join(&.{ home, "detached-exit0-timeout.pid" });
        defer u.a.free(pid_file);
        const cmd = try u.fmt("setsid /bin/sleep 15 & echo $! > \"{s}\"; exit 0", .{pid_file});
        defer u.a.free(cmd);
        const argv = [_][]const u8{ "/bin/sh", "-c", cmd };

        const start_ms = std.time.milliTimestamp();
        const result = runChildBounded(u.a, &argv, 64 * 1024, 250);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;

        if (u.read(pid_file)) |pid_text| {
            defer u.a.free(pid_text);
            const trimmed = std.mem.trim(u8, pid_text, " \r\n\t");
            if (std.fmt.parseInt(std.posix.pid_t, trimmed, 10)) |gc_pid| {
                if (gc_pid > 1) std.posix.kill(gc_pid, std.posix.SIG.KILL) catch {};
            } else |_| {}
        } else |_| {}

        try std.testing.expectError(error.ChildTimedOut, result);
        try std.testing.expect(elapsed_ms >= 200 and elapsed_ms < 5000);
    }

    // 2. Cancel path: direct child exits 0 immediately while a setsid grandchild
    // keeps pipes open, and cancelScan stops the pipe readers promptly.
    {
        const pid_file = try u.join(&.{ home, "detached-exit0-cancel.pid" });
        defer u.a.free(pid_file);
        const cmd = try u.fmt("setsid /bin/sleep 15 & echo $! > \"{s}\"; exit 0", .{pid_file});
        defer u.a.free(cmd);
        const argv = [_][]const u8{ "/bin/sh", "-c", cmd };

        const cancel_id = scanId();
        try registerRunningScan(cancel_id, null);
        const CancelRunner = struct {
            id: u64,
            pid_file: []const u8,
            fn run(self: *@This()) void {
                var iter: usize = 0;
                while (iter < 100) : (iter += 1) {
                    if (std.fs.openFileAbsolute(self.pid_file, .{})) |f| {
                        f.close();
                        break;
                    } else |_| {
                        std.time.sleep(10 * std.time.ns_per_ms);
                    }
                }
                std.time.sleep(50 * std.time.ns_per_ms);
                const id_text = std.fmt.allocPrint(u.a, "{d}", .{self.id}) catch return;
                defer u.a.free(id_text);
                if (cancelScan(id_text) catch null) |status| u.a.free(status);
            }
        };
        var cancel_ctx = CancelRunner{ .id = cancel_id, .pid_file = pid_file };
        const cancel_thread = try std.Thread.spawn(.{}, CancelRunner.run, .{&cancel_ctx});
        defer cancel_thread.join();

        const start_ms = std.time.milliTimestamp();
        const result = runChildBoundedWithCancel(u.a, &argv, 64 * 1024, 10_000, cancel_id);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;

        if (u.read(pid_file)) |pid_text| {
            defer u.a.free(pid_text);
            const trimmed = std.mem.trim(u8, pid_text, " \r\n\t");
            if (std.fmt.parseInt(std.posix.pid_t, trimmed, 10)) |gc_pid| {
                if (gc_pid > 1) std.posix.kill(gc_pid, std.posix.SIG.KILL) catch {};
            } else |_| {}
        } else |_| {}

        try std.testing.expectError(error.ChildCancelled, result);
        try std.testing.expect(elapsed_ms < 5000);
    }
}

test "runChildBounded kills same-pgid POSIX grandchild when direct child exits first" {
    if (builtin.os.tag == .windows) return;

    const assertPidDead = struct {
        fn check(pid: std.posix.pid_t) !void {
            errdefer if (pid > 1) std.posix.kill(pid, std.posix.SIG.KILL) catch {};
            var dead = false;
            var iter: usize = 0;
            while (iter < 50) : (iter += 1) {
                if (std.posix.kill(pid, 0)) |_| {
                    std.time.sleep(10 * std.time.ns_per_ms);
                } else |err| switch (err) {
                    error.ProcessNotFound => {
                        dead = true;
                        break;
                    },
                    else => return err,
                }
            }
            try std.testing.expect(dead);
        }
    }.check;

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);

    // 1. Timeout path: direct child exits 0 immediately while a same-pgid
    // grandchild inherits stdout/stderr pipes. On reader timeout with
    // posix_reaped_term != null, the process group must be killed so sleep exits.
    {
        const pid_file = try u.join(&.{ home, "samepgid-exit0-timeout.pid" });
        defer u.a.free(pid_file);
        const cmd = try u.fmt("/bin/sleep 30 & echo $! > \"{s}\"; exit 0", .{pid_file});
        defer u.a.free(cmd);
        const argv = [_][]const u8{ "/bin/sh", "-c", cmd };

        const start_ms = std.time.milliTimestamp();
        const result = runChildBounded(u.a, &argv, 64 * 1024, 250);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;

        try std.testing.expectError(error.ChildTimedOut, result);
        try std.testing.expect(elapsed_ms >= 200 and elapsed_ms < 5000);

        const pid_text = try u.read(pid_file);
        defer u.a.free(pid_text);
        const gc_pid = try std.fmt.parseInt(std.posix.pid_t, std.mem.trim(u8, pid_text, " \r\n\t"), 10);
        try assertPidDead(gc_pid);
    }

    // 2. Cancel path: direct child exits 0 immediately while a same-pgid
    // grandchild keeps stdout/stderr pipes open, and cancelScan cancels after
    // waitpid has already reaped the shell. The process group must still be killed.
    {
        const pid_file = try u.join(&.{ home, "samepgid-exit0-cancel.pid" });
        defer u.a.free(pid_file);
        const cmd = try u.fmt("/bin/sleep 30 & echo $! > \"{s}\"; exit 0", .{pid_file});
        defer u.a.free(cmd);
        const argv = [_][]const u8{ "/bin/sh", "-c", cmd };

        const cancel_id = scanId();
        try registerRunningScan(cancel_id, null);
        const CancelRunner = struct {
            id: u64,
            pid_file: []const u8,
            fn run(self: *@This()) void {
                var iter: usize = 0;
                while (iter < 100) : (iter += 1) {
                    if (std.fs.openFileAbsolute(self.pid_file, .{})) |f| {
                        f.close();
                        break;
                    } else |_| {
                        std.time.sleep(10 * std.time.ns_per_ms);
                    }
                }
                std.time.sleep(50 * std.time.ns_per_ms);
                const id_text = std.fmt.allocPrint(u.a, "{d}", .{self.id}) catch return;
                defer u.a.free(id_text);
                if (cancelScan(id_text) catch null) |status| u.a.free(status);
            }
        };
        var cancel_ctx = CancelRunner{ .id = cancel_id, .pid_file = pid_file };
        const cancel_thread = try std.Thread.spawn(.{}, CancelRunner.run, .{&cancel_ctx});
        defer cancel_thread.join();

        const start_ms = std.time.milliTimestamp();
        const result = runChildBoundedWithCancel(u.a, &argv, 64 * 1024, 10_000, cancel_id);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;

        try std.testing.expectError(error.ChildCancelled, result);
        try std.testing.expect(elapsed_ms < 5000);

        const pid_text = try u.read(pid_file);
        defer u.a.free(pid_text);
        const gc_pid = try std.fmt.parseInt(std.posix.pid_t, std.mem.trim(u8, pid_text, " \r\n\t"), 10);
        try assertPidDead(gc_pid);
    }
}

test "runChildBounded does not hang when Windows child exits immediately and grandchild keeps pipe open" {
    if (builtin.os.tag != .windows) return;

    // 1. Default Job Object path: cmd.exe spawns a background ping.exe that
    // inherits stdout/stderr pipes and exits 0 immediately. Terminating/closing
    // the Job Object before joining pipe readers must kill the grandchild and
    // return promptly without waiting for ping.exe (~14s).
    {
        const argv = [_][]const u8{ "cmd.exe", "/c", "start", "/b", "ping.exe", "-n", "15", "127.0.0.1" };
        const start_ms = std.time.milliTimestamp();
        const result = try runChildBounded(u.a, &argv, 64 * 1024, 10_000);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;
        defer u.a.free(result.stdout);
        defer u.a.free(result.stderr);
        try std.testing.expectEqual(std.process.Child.Term{ .Exited = 0 }, result.term);
        try std.testing.expect(elapsed_ms < 5000);
    }

    // 2. Fallback timeout path when Job Object is unavailable: cmd.exe exits 0
    // immediately while ping.exe keeps stdout/stderr pipes open (~7s). The
    // bounded reader loop + CancelIoEx must fail with error.ChildTimedOut.
    {
        test_disable_windows_job = true;
        defer test_disable_windows_job = false;

        const argv = [_][]const u8{ "cmd.exe", "/c", "start", "/b", "ping.exe", "-n", "8", "127.0.0.1" };
        const start_ms = std.time.milliTimestamp();
        const result = runChildBounded(u.a, &argv, 64 * 1024, 250);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;
        try std.testing.expectError(error.ChildTimedOut, result);
        try std.testing.expect(elapsed_ms >= 200 and elapsed_ms < 4000);
    }

    // 3. Fallback cancel path when Job Object is unavailable: cancelScan must
    // abort blocked Windows pipe readers via CancelIoEx promptly.
    {
        test_disable_windows_job = true;
        defer test_disable_windows_job = false;

        const argv = [_][]const u8{ "cmd.exe", "/c", "start", "/b", "ping.exe", "-n", "8", "127.0.0.1" };
        const cancel_id = scanId();
        try registerRunningScan(cancel_id, null);

        const CancelRunner = struct {
            id: u64,
            fn run(self: *@This()) void {
                std.time.sleep(100 * std.time.ns_per_ms);
                const id_text = std.fmt.allocPrint(u.a, "{d}", .{self.id}) catch return;
                defer u.a.free(id_text);
                if (cancelScan(id_text) catch null) |status| u.a.free(status);
            }
        };
        var cancel_ctx = CancelRunner{ .id = cancel_id };
        const cancel_thread = try std.Thread.spawn(.{}, CancelRunner.run, .{&cancel_ctx});
        defer cancel_thread.join();

        const start_ms = std.time.milliTimestamp();
        const result = runChildBoundedWithCancel(u.a, &argv, 64 * 1024, 10_000, cancel_id);
        const elapsed_ms = std.time.milliTimestamp() - start_ms;
        try std.testing.expectError(error.ChildCancelled, result);
        try std.testing.expect(elapsed_ms < 4000);
    }
}

test "compile personal L1 output path uses platform-native join without hardcoded backslashes" {
    const nonce = [_]u8{ 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32, 0x10 };
    const output_path = try compilePersonalL1OutputPath("calibrations-dir", nonce);
    defer u.a.free(output_path);
    const expected = try std.fs.path.join(u.a, &.{ "calibrations-dir", "personal-l1-0123456789abcdeffedcba9876543210.wav" });
    defer u.a.free(expected);
    try std.testing.expectEqualStrings(expected, output_path);
    if (builtin.os.tag != .windows) {
        try std.testing.expect(std.mem.indexOfScalar(u8, output_path, '\\') == null);
    }
}

test "compile personal L1 response classification maps exit codes 2 and 20 to HTTP 400" {
    try std.testing.expectEqual(.success, classifyPersonalL1Response(0, " {\"ok\":true,\"firFile\":\"/tmp/l1.wav\",\"digest\":\"abc\",\"taps\":2048}\n"));
    try std.testing.expectEqual(.protocol_error, classifyPersonalL1Response(0, "{\"ok\":false,\"firFile\":\"/tmp/l1.wav\",\"digest\":\"abc\"}"));
    try std.testing.expectEqual(.protocol_error, classifyPersonalL1Response(0, "{\"firFile\":\"/tmp/l1.wav\",\"digest\":\"abc\",\"taps\":2048}"));
    try std.testing.expectEqual(.protocol_error, classifyPersonalL1Response(0, "{\"ok\":true}"));
    try std.testing.expectEqual(.protocol_error, classifyPersonalL1Response(0, "{\"ok\":false}"));
    try std.testing.expectEqual(.protocol_error, classifyPersonalL1Response(0, "not-json"));
    try std.testing.expectEqual(.rejected_json, classifyPersonalL1Response(2, "{\"ok\":false,\"error\":\"InvalidRequest\",\"detail\":\"too large\"}"));
    try std.testing.expectEqual(.rejected_json, classifyPersonalL1Response(20, "{\"ok\":false,\"error\":\"T7GateFailed\",\"detail\":\"peak > 0\"}"));
    try std.testing.expectEqual(.rejected_fallback, classifyPersonalL1Response(2, "{\"type\":\"error\",\"reason\":\"exactly five reseatings are required per ear\"}"));
    try std.testing.expectEqual(.rejected_fallback, classifyPersonalL1Response(20, "{\"type\":\"error\",\"reason\":\"minimum-phase FIR failed the T7 pre-onset, gain, anchor, or phase gate\"}"));
    try std.testing.expectEqual(.rejected_fallback, classifyPersonalL1Response(20, "not-json"));
    try std.testing.expectEqual(.unavailable, classifyPersonalL1Response(1, "{\"type\":\"error\",\"reason\":\"crash\"}"));
    try std.testing.expectEqual(.unavailable, classifyPersonalL1Response(null, "{\"firFile\":\"x\",\"digest\":\"y\"}"));

    const detail_reason = extractPersonalL1ErrorDetail("{\"type\":\"error\",\"reason\":\"exactly five reseatings are required per ear\"}");
    defer if (detail_reason) |text| u.a.free(text);
    try std.testing.expect(detail_reason != null);
    try std.testing.expectEqualStrings("exactly five reseatings are required per ear", detail_reason.?);

    const detail_field = extractPersonalL1ErrorDetail("{\"ok\":false,\"detail\":\"T7 gate failed\"}");
    defer if (detail_field) |text| u.a.free(text);
    try std.testing.expect(detail_field != null);
    try std.testing.expectEqualStrings("T7 gate failed", detail_field.?);

    try std.testing.expect(extractPersonalL1ErrorDetail("not-json") == null);
}

test "compile-personal-l1 dispatch enforces request gating, output retention, and fallback detail" {
    if (builtin.os.tag == .windows) return;

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const home = try tmp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);
    const ctx = RequestContext{ .home = home, .root = home };

    var method_reply = try dispatchForTest(ctx, "GET", "/api/web/binaural/calibration/compile-personal-l1", "{}");
    defer method_reply.deinit();
    try std.testing.expectEqual(@as(u16, 405), method_reply.status);
    try std.testing.expect(std.mem.indexOf(u8, method_reply.body, "MethodNotAllowed") != null);

    var bad_json = try dispatchForTest(ctx, "POST", "/api/web/binaural/calibration/compile-personal-l1", "[]");
    defer bad_json.deinit();
    try std.testing.expectEqual(@as(u16, 400), bad_json.status);
    try std.testing.expect(std.mem.indexOf(u8, bad_json.body, "InvalidRequest") != null);

    const ok_script =
        "#!/bin/sh\n" ++
        "out=\"\"\n" ++
        "while [ $# -gt 0 ]; do\n" ++
        "  if [ \"$1\" = \"--output\" ]; then out=\"$2\"; shift 2; else shift; fi\n" ++
        "done\n" ++
        "printf 'wav' > \"$out\"\n" ++
        "printf '{\"ok\":true,\"firFile\":\"%s\",\"digest\":\"deadbeef\"}\\n' \"$out\"\n";
    const ok_path = try writeMockScript(tmp.dir, "mock-l1-ok.sh", ok_script);
    defer u.a.free(ok_path);

    test_inspect_executable_override = ok_path;
    defer test_inspect_executable_override = null;

    var ok_reply = try dispatchForTest(ctx, "POST", "/api/web/binaural/calibration/compile-personal-l1", "{}");
    defer ok_reply.deinit();
    try std.testing.expectEqual(@as(u16, 200), ok_reply.status);
    var ok_doc = try u.parse(ok_reply.body);
    defer ok_doc.deinit();
    const kept_file = try u.string(u.field(ok_doc.value, "firFile"));
    try std.testing.expect(u.exists(kept_file));

    const fail_script =
        "#!/bin/sh\n" ++
        "out=\"\"\n" ++
        "while [ $# -gt 0 ]; do\n" ++
        "  if [ \"$1\" = \"--output\" ]; then out=\"$2\"; shift 2; else shift; fi\n" ++
        "done\n" ++
        "printf 'partial' > \"$out\"\n" ++
        "printf '{\"type\":\"error\",\"reason\":\"T7 gate failed\",\"output\":\"%s\"}\\n' \"$out\"\n" ++
        "exit 20\n";
    const fail_path = try writeMockScript(tmp.dir, "mock-l1-fail.sh", fail_script);
    defer u.a.free(fail_path);

    test_inspect_executable_override = fail_path;
    var fail_reply = try dispatchForTest(ctx, "POST", "/api/web/binaural/calibration/compile-personal-l1", "{}");
    defer fail_reply.deinit();
    try std.testing.expectEqual(@as(u16, 400), fail_reply.status);
    try std.testing.expect(std.mem.indexOf(u8, fail_reply.body, "CalibrationCompileFailed") != null);
    try std.testing.expect(std.mem.indexOf(u8, fail_reply.body, "T7 gate failed") != null);

    // Ensure the failed run's partial output was deleted and only the kept success WAV remains.
    const cal_dir = try jsonPath(ctx, "calibrations");
    defer u.a.free(cal_dir);
    var dir = try std.fs.cwd().openDir(cal_dir, .{ .iterate = true });
    defer dir.close();
    var wav_count: usize = 0;
    var it = dir.iterate();
    while (try it.next()) |entry| {
        if (std.mem.endsWith(u8, entry.name, ".wav")) wav_count += 1;
    }
    try std.testing.expectEqual(@as(usize, 1), wav_count);
}

test "SOFA library manifest and entry revisions stay synchronized across multi-library mutations" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);
    const path = try u.join(&.{ home, "sofa-libraries.json" });
    defer u.a.free(path);

    var lib_a = try u.parse("{\"id\":\"lib-a\",\"name\":\"Alpha\",\"enabled\":true,\"results\":[]}");
    defer lib_a.deinit();
    const rev1 = try upsertLibrary(path, &lib_a.value);
    try std.testing.expectEqual(@as(u64, 1), rev1);

    var lib_b = try u.parse("{\"id\":\"lib-b\",\"name\":\"Beta\",\"enabled\":true,\"results\":[]}");
    defer lib_b.deinit();
    const rev2 = try upsertLibrary(path, &lib_b.value);
    try std.testing.expectEqual(@as(u64, 2), rev2);

    try std.testing.expectError(error.RevisionConflict, patchLibrary(path, "lib-a", "{\"revision\":1,\"enabled\":false}"));
    const rev3 = try patchLibrary(path, "lib-a", "{\"revision\":2,\"enabled\":false}");
    try std.testing.expectEqual(@as(u64, 3), rev3);

    const rev4 = try patchLibrary(path, "lib-a", "{\"revision\":3,\"enabled\":true}");
    try std.testing.expectEqual(@as(u64, 4), rev4);

    {
        const saved = try u.read(path);
        defer u.a.free(saved);
        var doc = try u.parse(saved);
        defer doc.deinit();
        try std.testing.expectEqual(@as(u64, 4), try u.number(u.field(doc.value, "revision")));
        const libraries = u.field(doc.value, "libraries");
        try std.testing.expect(libraries == .array);
        try std.testing.expectEqual(@as(usize, 2), libraries.array.items.len);
        for (libraries.array.items) |entry| {
            try std.testing.expectEqual(@as(u64, 4), try u.number(u.field(entry, "revision")));
        }
    }

    try std.testing.expectError(error.RevisionConflict, removeLibrary(path, "lib-a", 3));
    const rev5 = try removeLibrary(path, "lib-a", 4);
    try std.testing.expectEqual(@as(u64, 5), rev5);

    {
        const saved = try u.read(path);
        defer u.a.free(saved);
        var doc = try u.parse(saved);
        defer doc.deinit();
        try std.testing.expectEqual(@as(u64, 5), try u.number(u.field(doc.value, "revision")));
        const libraries = u.field(doc.value, "libraries");
        try std.testing.expect(libraries == .array);
        try std.testing.expectEqual(@as(usize, 1), libraries.array.items.len);
        try std.testing.expectEqualStrings("lib-b", try u.string(u.field(libraries.array.items[0], "id")));
        try std.testing.expectEqual(@as(u64, 5), try u.number(u.field(libraries.array.items[0], "revision")));
    }
}

test "parseJsonObject accepts JSON objects and rejects empty, malformed, or non-object payloads" {
    var valid = try parseJsonObject("{\"choice\":\"room\",\"rounds\":4}");
    defer valid.deinit();
    try std.testing.expect(valid.value == .object);
    try std.testing.expectEqualStrings("room", try u.string(u.field(valid.value, "choice")));

    try std.testing.expectError(error.InvalidRequest, parseJsonObject(""));
    try std.testing.expectError(error.InvalidRequest, parseJsonObject("{bad"));
    try std.testing.expectError(error.InvalidRequest, parseJsonObject("[]"));
    try std.testing.expectError(error.InvalidRequest, parseJsonObject("\"text\""));
    try std.testing.expectError(error.InvalidRequest, parseJsonObject("42"));
    try std.testing.expectError(error.InvalidRequest, parseJsonObject("null"));
}

test "classifyInspectFailure maps timeout, default 502, custom error code, and scan tracking" {
    const default_timeout = classifyInspectFailure(error.BinauralInspectTimeout, .{});
    try std.testing.expectEqual(@as(u16, 504), default_timeout.status_code);
    try std.testing.expectEqualStrings("BinauralInspectTimeout", default_timeout.error_code);
    try std.testing.expect(!default_timeout.remember_failed_scan);

    const scan_timeout = classifyInspectFailure(error.BinauralInspectTimeout, .{ .scan_id = 77 });
    try std.testing.expectEqual(@as(u16, 504), scan_timeout.status_code);
    try std.testing.expectEqualStrings("BinauralInspectTimeout", scan_timeout.error_code);
    try std.testing.expect(!scan_timeout.remember_failed_scan);

    const default_fail = classifyInspectFailure(null, .{});
    try std.testing.expectEqual(@as(u16, 502), default_fail.status_code);
    try std.testing.expectEqualStrings("BinauralInspectFailed", default_fail.error_code);
    try std.testing.expect(!default_fail.remember_failed_scan);

    const personal_l1_fail = classifyInspectFailure(error.InvalidRequest, .{
        .failure_error_code = "CalibrationCompilerUnavailable",
    });
    try std.testing.expectEqual(@as(u16, 502), personal_l1_fail.status_code);
    try std.testing.expectEqualStrings("CalibrationCompilerUnavailable", personal_l1_fail.error_code);
    try std.testing.expect(!personal_l1_fail.remember_failed_scan);

    const scan_fail = classifyInspectFailure(null, .{ .scan_id = 88 });
    try std.testing.expectEqual(@as(u16, 502), scan_fail.status_code);
    try std.testing.expectEqualStrings("BinauralInspectFailed", scan_fail.error_code);
    try std.testing.expect(scan_fail.remember_failed_scan);
}

test "persistAndRememberScan persists library before marking scan complete" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);
    const path = try u.join(&.{ home, "sofa-libraries.json" });
    defer u.a.free(path);

    const failed_scan_id = scanId();
    try std.testing.expectError(
        error.InvalidLibraryPatch,
        persistAndRememberScan(path, failed_scan_id, "{\"results\":[],\"summary\":{}}"),
    );
    var failed_id_buf: [32]u8 = undefined;
    const failed_id_text = try std.fmt.bufPrint(&failed_id_buf, "{d}", .{failed_scan_id});
    try std.testing.expect((try knownScan(failed_id_text)) == null);

    const ok_scan_id = scanId();
    var finalized = try persistAndRememberScan(
        path,
        ok_scan_id,
        "{\"id\":\"lib-scan\",\"name\":\"Scan Lib\",\"enabled\":true,\"results\":[{\"file\":\"a.sofa\"}],\"summary\":{\"count\":1}}",
    );
    defer finalized.deinit();
    try std.testing.expectEqual(@as(u64, 1), finalized.revision);
    try std.testing.expectEqual(@as(u64, 1), try u.number(u.field(finalized.parsed.value, "revision")));

    var ok_id_buf: [32]u8 = undefined;
    const ok_id_text = try std.fmt.bufPrint(&ok_id_buf, "{d}", .{ok_scan_id});
    var state = (try knownScan(ok_id_text)) orelse unreachable;
    defer state.deinit();
    try std.testing.expectEqualStrings("complete", state.status);
    try std.testing.expectEqualStrings("[{\"file\":\"a.sofa\"}]", state.results);
    try std.testing.expectEqualStrings("{\"count\":1}", state.summary);

    const saved = try u.read(path);
    defer u.a.free(saved);
    var doc = try u.parse(saved);
    defer doc.deinit();
    try std.testing.expectEqual(@as(u64, 1), try u.number(u.field(doc.value, "revision")));
}
