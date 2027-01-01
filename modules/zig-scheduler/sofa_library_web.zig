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
const c = u.c;

const child_timeout_ms: u32 = 30_000;
const child_reap_timeout_ms: c.DWORD = 5_000;
const scan_timeout_ms: c.DWORD = 120_000;

fn inspectTimeoutMs(command: []const u8) c.DWORD {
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

const ScanState = struct {
    id: u64,
    status: []const u8,
    results: []const u8,
    summary: []const u8,
    owned: bool = true,

    fn deinit(self: *ScanState) void {
        if (self.owned) {
            u.a.free(self.status);
            u.a.free(self.results);
            u.a.free(self.summary);
        }
        self.* = undefined;
    }
};
var scan_counter = std.atomic.Value(u64).init(0);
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
        u.write(self.status_path, payload) catch {};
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
        const inspected = inspect(req_ctx, "inspect-sofa", scan_body) catch |err| switch (err) {
            error.BinauralInspectTimeout => {
                self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "BinauralInspectTimeout");
                return;
            },
            else => null,
        };
        if (inspected) |metadata| {
            defer u.a.free(metadata);
            dest_pin.verifyStillConfined(u.a, resolved_home) catch {
                self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "InvalidPath");
                return;
            };
            const verified_dest_commit = resolveCatalogDestination(self.home, dest_pin.canonical_path) catch {
                self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "InvalidPath");
                return;
            };
            defer u.a.free(verified_dest_commit);
            _ = upsertLibrary(self.libraries_path, metadata) catch {
                self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "LibrarySaveFailed");
                return;
            };
            var lib_id: ?[]const u8 = self.library_name;
            if (u.parse(metadata)) |parsed_const| {
                var parsed = parsed_const;
                defer parsed.deinit();
                if (u.string(u.field(parsed.value, "id"))) |found_id| {
                    lib_id = found_id;
                    self.writeStatus("complete", file_count, file_count, "", downloaded_bytes, lib_id, null);
                    return;
                } else |_| {}
            } else |_| {}
            self.writeStatus("complete", file_count, file_count, "", downloaded_bytes, lib_id, null);
        } else {
            self.writeStatus("failed", file_count, file_count, "", downloaded_bytes, null, "BinauralInspectFailed");
        }
    }
};
var scan_states: [16]?ScanState = [_]?ScanState{null} ** 16;
var scan_mutex: std.Thread.Mutex = .{};
var audition_inflight = std.atomic.Value(usize).init(0);

fn jsonPath(ctx: RequestContext, name: []const u8) ![]u8 {
    return u.join(&.{ ctx.home, name });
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
            const base = if (in_home) home else if (in_root) root else managed_root.?;
            const verified = module_guard.resolveConfinedFileNoReparse(u.a, base, resolved) catch return error.InvalidPath;
            if (managed_root) |owned| u.a.free(owned);
            u.a.free(resolved);
            return verified;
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
    try backend.sendResponse(stream, code, "application/json; charset=utf-8", bytes);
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
    const result = inspect(ctx, command, body) catch |err| {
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
    const revision = try upsertLibrary(libraries_path, metadata);
    var parsed = try u.parse(metadata);
    errdefer parsed.deinit();
    if (parsed.value != .object) return error.InvalidLibraryPatch;
    const results = try u.json(u.field(parsed.value, "results"));
    defer u.a.free(results);
    const summary = try u.json(u.field(parsed.value, "summary"));
    defer u.a.free(summary);
    try rememberScan(scan_id, "complete", results, summary);
    try parsed.value.object.put("revision", .{ .integer = @intCast(revision) });
    return .{ .revision = revision, .parsed = parsed };
}

fn finalizeScanResponse(
    stream: std.net.Stream,
    libraries_path: []const u8,
    scan_id: u64,
    metadata: []const u8,
    include_changed: bool,
) !void {
    var finalized = try persistAndRememberScan(libraries_path, scan_id, metadata);
    defer finalized.deinit();
    const results = u.field(finalized.parsed.value, "results");
    const summary = u.field(finalized.parsed.value, "summary");
    if (include_changed) {
        try send(stream, 200, .{
            .scanId = scan_id,
            .status = "complete",
            .revision = finalized.revision,
            .library = finalized.parsed.value,
            .changed = true,
            .results = results,
            .summary = summary,
        });
    } else {
        try send(stream, 200, .{
            .scanId = scan_id,
            .status = "complete",
            .revision = finalized.revision,
            .results = results,
            .summary = summary,
            .library = finalized.parsed.value,
        });
    }
}

fn readOrEmpty(path: []const u8, field_name: []const u8) ![]u8 {
    const bytes = u.read(path) catch |err| switch (err) {
        error.FileNotFound => return u.fmt("{{\"revision\":0,\"{s}\":[]}}", .{field_name}),
        else => return err,
    };
    return bytes;
}

fn writeLocked(path: []const u8, bytes: []const u8) !void {
    var lock = try config_file.WriteLock.acquire(path);
    defer lock.release();
    try u.write(path, bytes);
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

fn rememberScan(id: u64, status: []const u8, results: []const u8, summary: []const u8) !void {
    const slot = @as(usize, @intCast(id % scan_states.len));
    const owned_status = try u.a.dupe(u8, status);
    errdefer u.a.free(owned_status);
    const owned_results = try u.a.dupe(u8, results);
    errdefer u.a.free(owned_results);
    const owned_summary = try u.a.dupe(u8, summary);
    errdefer u.a.free(owned_summary);
    scan_mutex.lock();
    defer scan_mutex.unlock();
    if (scan_states[slot]) |*old| old.deinit();
    scan_states[slot] = .{ .id = id, .status = owned_status, .results = owned_results, .summary = owned_summary };
}

fn knownScan(id_text: []const u8) !?ScanState {
    const id = std.fmt.parseInt(u64, id_text, 10) catch return null;
    scan_mutex.lock();
    defer scan_mutex.unlock();
    for (scan_states) |entry| {
        if (entry) |state| {
            if (state.id == id) {
                const status = try u.a.dupe(u8, state.status);
                errdefer u.a.free(status);
                const results = try u.a.dupe(u8, state.results);
                errdefer u.a.free(results);
                const summary = try u.a.dupe(u8, state.summary);
                return .{ .id = state.id, .status = status, .results = results, .summary = summary };
            }
        }
    }
    return null;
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
    var lock = try config_file.WriteLock.acquire(path);
    defer lock.release();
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
    try u.write(path, output);
    return revision;
}

fn patchLibrary(path: []const u8, id: []const u8, body: []const u8) !u64 {
    var lock = try config_file.WriteLock.acquire(path);
    defer lock.release();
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
    try u.write(path, output);
    return revision;
}

fn inspectExecutable(ctx: RequestContext) ![]u8 {
    return validate_binaural.resolveInspectExecutable(null, ctx.root);
}

fn runInspectWithTimeout(argv: []const []const u8, timeout_ms: c.DWORD) !std.process.Child.RunResult {
    var child = std.process.Child.init(argv, u.a);
    child.stdin_behavior = .Ignore;
    child.stdout_behavior = .Pipe;
    child.stderr_behavior = .Pipe;
    try child.spawn();
    const PipeReader = struct {
        file: std.fs.File,
        max_bytes: usize,
        stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
        finished: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
        bytes: ?[]u8 = null,
        failed: bool = false,

        fn run(self: *@This()) void {
            defer self.finished.store(true, .release);
            var list = std.ArrayList(u8).init(u.a);
            defer list.deinit();
            var scratch: [4096]u8 = undefined;
            while (true) {
                if (self.stop.load(.acquire)) {
                    self.failed = true;
                    return;
                }
                const n = readPipeChunk(self.file, &scratch, &self.stop) catch {
                    self.failed = true;
                    return;
                };
                if (n == 0) break;
                if (list.items.len + n > self.max_bytes) {
                    self.failed = true;
                    return;
                }
                list.appendSlice(scratch[0..n]) catch {
                    self.failed = true;
                    return;
                };
            }
            self.bytes = list.toOwnedSlice() catch {
                self.failed = true;
                return;
            };
        }
    };

    const job_handle = attachWindowsChildToJobObject(@ptrCast(child.id));
    var stdout_reader = PipeReader{ .file = child.stdout orelse {
        var cleanup_ctx = WindowsChildCleanupContext{
            .child = &child,
            .job_handle = job_handle,
        };
        cleanup_ctx.terminateAndReapBounded();
        return error.BinauralInspectFailed;
    }, .max_bytes = 4 * 1024 * 1024 };
    var stderr_reader = PipeReader{ .file = child.stderr orelse {
        var cleanup_ctx = WindowsChildCleanupContext{
            .child = &child,
            .job_handle = job_handle,
        };
        cleanup_ctx.terminateAndReapBounded();
        return error.BinauralInspectFailed;
    }, .max_bytes = 1024 * 1024 };
    var wait_ctx = WindowsChildCleanupContext{
        .child = &child,
        .job_handle = job_handle,
        .stdout_stop = &stdout_reader.stop,
        .stderr_stop = &stderr_reader.stop,
        .stdout_done = &stdout_reader.finished,
        .stderr_done = &stderr_reader.finished,
    };
    defer wait_ctx.closeJob();
    const InspectSpawnContext = struct {
        wait_ctx: *WindowsChildCleanupContext,
        stdout_reader: *PipeReader,
        stderr_reader: *PipeReader,

        fn spawnStdout(self: *@This()) anyerror!void {
            self.wait_ctx.stdout_thread = try std.Thread.spawn(.{}, PipeReader.run, .{self.stdout_reader});
        }

        fn spawnStderr(self: *@This()) anyerror!void {
            self.wait_ctx.stderr_thread = try std.Thread.spawn(.{}, PipeReader.run, .{self.stderr_reader});
        }

        fn terminate(self: *@This()) bool {
            return self.wait_ctx.terminate();
        }

        fn closePipes(self: *@This()) void {
            self.wait_ctx.closePipes();
        }

        fn joinPipes(self: *@This()) void {
            self.wait_ctx.joinPipes();
        }

        fn boundedWaitReap(self: *@This(), timeout: c.DWORD) c.DWORD {
            return self.wait_ctx.boundedWaitReap(timeout);
        }

        fn closeProcessHandles(self: *@This()) void {
            self.wait_ctx.closeProcessHandles();
        }
    };
    var spawn_ctx = InspectSpawnContext{
        .wait_ctx = &wait_ctx,
        .stdout_reader = &stdout_reader,
        .stderr_reader = &stderr_reader,
    };
    spawnBoundedPipeReaders(
        &spawn_ctx,
        InspectSpawnContext.spawnStdout,
        InspectSpawnContext.spawnStderr,
        InspectSpawnContext.terminate,
        InspectSpawnContext.closePipes,
        InspectSpawnContext.joinPipes,
        InspectSpawnContext.boundedWaitReap,
        InspectSpawnContext.closeProcessHandles,
    ) catch {
        if (stdout_reader.bytes) |bytes| u.a.free(bytes);
        return error.BinauralInspectFailed;
    };
    const wait_start_ms = monotonicNowMs();
    const wait_result = c.WaitForSingleObject(@ptrCast(child.id), timeout_ms);
    const remaining_pipe_timeout_ms = remainingTimeoutMs(wait_start_ms, timeout_ms);
    awaitWindowsChildOutcome(
        wait_result,
        remaining_pipe_timeout_ms,
        &wait_ctx,
        WindowsChildCleanupContext.pipesFinished,
        WindowsChildCleanupContext.nowMs,
        WindowsChildCleanupContext.sleepMs,
        WindowsChildCleanupContext.terminate,
        WindowsChildCleanupContext.closePipes,
        WindowsChildCleanupContext.joinPipes,
        WindowsChildCleanupContext.boundedWaitReap,
        WindowsChildCleanupContext.closeProcessHandles,
    ) catch |err| {
        if (stdout_reader.bytes) |bytes| u.a.free(bytes);
        if (stderr_reader.bytes) |bytes| u.a.free(bytes);
        return switch (err) {
            error.ChildTimedOut => error.BinauralInspectTimeout,
            error.ChildWaitFailed => error.BinauralInspectFailed,
        };
    };
    const term = child.wait() catch {
        if (stdout_reader.bytes) |bytes| u.a.free(bytes);
        if (stderr_reader.bytes) |bytes| u.a.free(bytes);
        return error.BinauralInspectFailed;
    };
    if (stdout_reader.failed or stderr_reader.failed or stdout_reader.bytes == null or stderr_reader.bytes == null) {
        if (stdout_reader.bytes) |bytes| u.a.free(bytes);
        if (stderr_reader.bytes) |bytes| u.a.free(bytes);
        return error.BinauralInspectFailed;
    }
    return .{ .term = term, .stdout = stdout_reader.bytes.?, .stderr = stderr_reader.bytes.? };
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

fn readPipeChunk(file: std.fs.File, buf: []u8, stop: *const std.atomic.Value(bool)) !usize {
    if (builtin.os.tag == .windows) {
        var amt_read: c.DWORD = 0;
        const want: c.DWORD = @intCast(@min(buf.len, std.math.maxInt(c.DWORD)));
        if (u.c.ReadFile(@ptrCast(file.handle), buf.ptr, want, &amt_read, null) == 0) {
            return switch (u.c.GetLastError()) {
                c.ERROR_BROKEN_PIPE, c.ERROR_HANDLE_EOF => 0,
                else => error.PipeReadAborted,
            };
        }
        return @intCast(amt_read);
    }
    while (true) {
        if (stop.load(.acquire)) return error.PipeReadAborted;
        var fds = [_]std.posix.pollfd{.{
            .fd = file.handle,
            .events = std.posix.POLL.IN,
            .revents = 0,
        }};
        const ready = std.posix.poll(&fds, 50) catch return error.PipeReadAborted;
        if (ready == 0) continue;
        if ((fds[0].revents & std.posix.POLL.NVAL) != 0) return error.PipeReadAborted;
        if (stop.load(.acquire)) return error.PipeReadAborted;
        return file.read(buf);
    }
}

const PipeCollector = struct {
    file: std.fs.File,
    allocator: std.mem.Allocator,
    max_bytes: usize,
    stop: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    finished: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    output: []u8 = &.{},
    failed: bool = false,

    fn run(self: *PipeCollector) void {
        defer self.finished.store(true, .release);
        var list = std.ArrayList(u8).init(self.allocator);
        defer list.deinit();
        var scratch: [4096]u8 = undefined;
        while (true) {
            if (self.stop.load(.acquire)) {
                self.failed = true;
                return;
            }
            const n = readPipeChunk(self.file, &scratch, &self.stop) catch {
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

const WindowsChildWaitAction = enum {
    exited,
    timed_out,
    wait_failed,
};

fn classifyWindowsChildWait(wait_res: c.DWORD) WindowsChildWaitAction {
    if (wait_res == c.WAIT_OBJECT_0) return .exited;
    if (wait_res == c.WAIT_TIMEOUT) return .timed_out;
    return .wait_failed;
}

fn runBoundedTerminateAndReap(
    ctx: anytype,
    comptime terminate_fn: fn (@TypeOf(ctx)) bool,
    comptime close_pipes_fn: fn (@TypeOf(ctx)) void,
    comptime join_pipes_fn: fn (@TypeOf(ctx)) void,
    comptime bounded_wait_reap_fn: fn (@TypeOf(ctx), c.DWORD) c.DWORD,
    comptime close_process_handles_fn: fn (@TypeOf(ctx)) void,
) void {
    const terminated = terminate_fn(ctx);
    close_pipes_fn(ctx);
    join_pipes_fn(ctx);
    if (terminated) {
        _ = bounded_wait_reap_fn(ctx, child_reap_timeout_ms);
    }
    close_process_handles_fn(ctx);
}

fn spawnBoundedPipeReaders(
    ctx: anytype,
    comptime spawn_stdout_fn: fn (@TypeOf(ctx)) anyerror!void,
    comptime spawn_stderr_fn: fn (@TypeOf(ctx)) anyerror!void,
    comptime terminate_fn: fn (@TypeOf(ctx)) bool,
    comptime close_pipes_fn: fn (@TypeOf(ctx)) void,
    comptime join_pipes_fn: fn (@TypeOf(ctx)) void,
    comptime bounded_wait_reap_fn: fn (@TypeOf(ctx), c.DWORD) c.DWORD,
    comptime close_process_handles_fn: fn (@TypeOf(ctx)) void,
) anyerror!void {
    spawn_stdout_fn(ctx) catch |err| {
        runBoundedTerminateAndReap(
            ctx,
            terminate_fn,
            close_pipes_fn,
            join_pipes_fn,
            bounded_wait_reap_fn,
            close_process_handles_fn,
        );
        return err;
    };
    spawn_stderr_fn(ctx) catch |err| {
        runBoundedTerminateAndReap(
            ctx,
            terminate_fn,
            close_pipes_fn,
            join_pipes_fn,
            bounded_wait_reap_fn,
            close_process_handles_fn,
        );
        return err;
    };
}

fn remainingTimeoutMs(start_ms: i64, timeout_ms: u32) u32 {
    const elapsed_ms = monotonicNowMs() - start_ms;
    const timeout_i64: i64 = @intCast(timeout_ms);
    if (elapsed_ms <= 0) return timeout_ms;
    if (elapsed_ms >= timeout_i64) return 0;
    return @intCast(timeout_i64 - elapsed_ms);
}

fn attachWindowsChildToJobObject(process_handle: c.HANDLE) ?c.HANDLE {
    if (builtin.os.tag != .windows) return null;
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
    if (u.c.AssignProcessToJobObject(job, process_handle) == 0) {
        _ = u.c.CloseHandle(job);
        return null;
    }
    return job;
}

fn awaitWindowsChildOutcome(
    wait_res: c.DWORD,
    remaining_pipe_timeout_ms: u32,
    ctx: anytype,
    comptime pipes_finished_fn: fn (@TypeOf(ctx)) bool,
    comptime now_ms_fn: fn (@TypeOf(ctx)) i64,
    comptime sleep_ms_fn: fn (@TypeOf(ctx), u32) void,
    comptime terminate_fn: fn (@TypeOf(ctx)) bool,
    comptime close_pipes_fn: fn (@TypeOf(ctx)) void,
    comptime join_pipes_fn: fn (@TypeOf(ctx)) void,
    comptime bounded_wait_reap_fn: fn (@TypeOf(ctx), c.DWORD) c.DWORD,
    comptime close_process_handles_fn: fn (@TypeOf(ctx)) void,
) error{ ChildTimedOut, ChildWaitFailed }!void {
    switch (classifyWindowsChildWait(wait_res)) {
        .exited => {
            if (pipes_finished_fn(ctx)) {
                join_pipes_fn(ctx);
                return;
            }
            const start_ms = now_ms_fn(ctx);
            const timeout_i64: i64 = @intCast(remaining_pipe_timeout_ms);
            while (true) {
                const elapsed_ms = now_ms_fn(ctx) - start_ms;
                if (elapsed_ms >= timeout_i64) {
                    runBoundedTerminateAndReap(
                        ctx,
                        terminate_fn,
                        close_pipes_fn,
                        join_pipes_fn,
                        bounded_wait_reap_fn,
                        close_process_handles_fn,
                    );
                    return error.ChildTimedOut;
                }
                const remaining_ms: u32 = @intCast(timeout_i64 - elapsed_ms);
                sleep_ms_fn(ctx, @min(posix_child_poll_interval_ms, remaining_ms));
                if (pipes_finished_fn(ctx)) {
                    join_pipes_fn(ctx);
                    return;
                }
            }
        },
        .timed_out => {
            runBoundedTerminateAndReap(
                ctx,
                terminate_fn,
                close_pipes_fn,
                join_pipes_fn,
                bounded_wait_reap_fn,
                close_process_handles_fn,
            );
            return error.ChildTimedOut;
        },
        .wait_failed => {
            runBoundedTerminateAndReap(
                ctx,
                terminate_fn,
                close_pipes_fn,
                join_pipes_fn,
                bounded_wait_reap_fn,
                close_process_handles_fn,
            );
            return error.ChildWaitFailed;
        },
    }
}

const WindowsChildCleanupContext = struct {
    child: *std.process.Child,
    job_handle: ?c.HANDLE = null,
    stdout_stop: ?*std.atomic.Value(bool) = null,
    stderr_stop: ?*std.atomic.Value(bool) = null,
    stdout_done: ?*const std.atomic.Value(bool) = null,
    stderr_done: ?*const std.atomic.Value(bool) = null,
    stdout_thread: ?std.Thread = null,
    stderr_thread: ?std.Thread = null,

    fn pipesFinished(self: *@This()) bool {
        const stdout_ok = if (self.stdout_thread != null)
            if (self.stdout_done) |done| done.load(.acquire) else true
        else
            true;
        const stderr_ok = if (self.stderr_thread != null)
            if (self.stderr_done) |done| done.load(.acquire) else true
        else
            true;
        return stdout_ok and stderr_ok;
    }

    fn nowMs(_: *@This()) i64 {
        return monotonicNowMs();
    }

    fn sleepMs(_: *@This(), ms: u32) void {
        std.time.sleep(@as(u64, ms) * std.time.ns_per_ms);
    }

    fn terminate(self: *@This()) bool {
        var job_terminated = false;
        if (self.job_handle) |job| {
            job_terminated = u.c.TerminateJobObject(job, 1) != 0;
        }
        const proc_terminated = u.c.TerminateProcess(@ptrCast(self.child.id), 1) != 0;
        return job_terminated or proc_terminated;
    }

    fn closeJob(self: *@This()) void {
        if (self.job_handle) |job| {
            _ = u.c.CloseHandle(job);
            self.job_handle = null;
        }
    }

    fn closePipes(self: *@This()) void {
        if (self.stdout_stop) |stop| stop.store(true, .release);
        if (self.stderr_stop) |stop| stop.store(true, .release);
        if (self.child.stdout) |*stdout_file| {
            _ = u.c.CancelIoEx(@ptrCast(stdout_file.handle), null);
            stdout_file.close();
            self.child.stdout = null;
        }
        if (self.child.stderr) |*stderr_file| {
            _ = u.c.CancelIoEx(@ptrCast(stderr_file.handle), null);
            stderr_file.close();
            self.child.stderr = null;
        }
        if (self.child.stdin) |*stdin_file| {
            stdin_file.close();
            self.child.stdin = null;
        }
    }

    fn joinPipes(self: *@This()) void {
        if (self.stdout_thread) |thread| {
            thread.join();
            self.stdout_thread = null;
        }
        if (self.stderr_thread) |thread| {
            thread.join();
            self.stderr_thread = null;
        }
    }

    fn boundedWaitReap(self: *@This(), timeout_ms: c.DWORD) c.DWORD {
        return u.c.WaitForSingleObject(@ptrCast(self.child.id), timeout_ms);
    }

    fn closeProcessHandles(self: *@This()) void {
        self.closeJob();
        _ = u.c.CloseHandle(@ptrCast(self.child.id));
        _ = u.c.CloseHandle(@ptrCast(self.child.thread_handle));
        self.child.id = undefined;
        self.child.thread_handle = undefined;
    }

    fn terminateAndReapBounded(self: *@This()) void {
        runBoundedTerminateAndReap(
            self,
            terminate,
            closePipes,
            joinPipes,
            boundedWaitReap,
            closeProcessHandles,
        );
    }
};

const posix_child_poll_interval_ms: u32 = 10;

const PosixChildPollResult = union(enum) {
    running,
    exited: std.process.Child.Term,
    wait_failed,
};

fn monotonicNowMs() i64 {
    if (builtin.os.tag == .windows) {
        return @intCast(u.c.GetTickCount64());
    }
    if (std.time.Instant.now()) |instant| {
        return @as(i64, @intCast(instant.timestamp.tv_sec)) * 1000 +
            @divTrunc(@as(i64, @intCast(instant.timestamp.tv_nsec)), std.time.ns_per_ms);
    } else |_| {}
    return std.time.milliTimestamp();
}

fn posixStatusToTerm(status: u32) std.process.Child.Term {
    if (builtin.os.tag == .windows) unreachable;
    return if (std.posix.W.IFEXITED(status))
        .{ .Exited = std.posix.W.EXITSTATUS(status) }
    else if (std.posix.W.IFSIGNALED(status))
        .{ .Signal = std.posix.W.TERMSIG(status) }
    else if (std.posix.W.IFSTOPPED(status))
        .{ .Stopped = std.posix.W.STOPSIG(status) }
    else
        .{ .Unknown = status };
}

fn posixPollChildNoHang(pid: std.posix.pid_t) PosixChildPollResult {
    if (builtin.os.tag == .windows) unreachable;
    var status: if (builtin.link_libc) c_int else u32 = 0;
    while (true) {
        const rc = std.posix.system.waitpid(pid, &status, @intCast(std.posix.W.NOHANG));
        switch (std.posix.errno(rc)) {
            .SUCCESS => {
                if (rc == 0) return .running;
                return .{ .exited = posixStatusToTerm(@bitCast(status)) };
            },
            .INTR => continue,
            else => return .wait_failed,
        }
    }
}

fn posixSetPgid(pid: std.posix.pid_t, pgid: std.posix.pid_t) void {
    if (builtin.os.tag == .windows) unreachable;
    if (builtin.link_libc) {
        const extern_c = struct {
            extern "c" fn setpgid(p: std.posix.pid_t, g: std.posix.pid_t) c_int;
        };
        _ = extern_c.setpgid(pid, pgid);
    } else if (builtin.os.tag == .linux) {
        _ = std.os.linux.syscall2(.setpgid, @bitCast(@as(isize, pid)), @bitCast(@as(isize, pgid)));
    }
}

fn spawnPosixChildInNewProcessGroup(
    allocator: std.mem.Allocator,
    argv: []const []const u8,
) !std.process.Child {
    if (builtin.os.tag == .windows) unreachable;
    if (argv.len == 0) return error.InvalidArgument;

    const stdout_pipe = try std.posix.pipe2(.{ .CLOEXEC = true });
    var stdout_read_open = true;
    var stdout_write_open = true;
    errdefer {
        if (stdout_read_open) std.posix.close(stdout_pipe[0]);
        if (stdout_write_open) std.posix.close(stdout_pipe[1]);
    }

    const stderr_pipe = try std.posix.pipe2(.{ .CLOEXEC = true });
    var stderr_read_open = true;
    var stderr_write_open = true;
    errdefer {
        if (stderr_read_open) std.posix.close(stderr_pipe[0]);
        if (stderr_write_open) std.posix.close(stderr_pipe[1]);
    }

    const err_pipe = try std.posix.pipe2(.{ .CLOEXEC = true });
    var err_read_open = true;
    var err_write_open = true;
    errdefer {
        if (err_read_open) std.posix.close(err_pipe[0]);
        if (err_write_open) std.posix.close(err_pipe[1]);
    }

    const dev_null_fd = try std.posix.openZ("/dev/null", .{ .ACCMODE = .RDWR, .CLOEXEC = true }, 0);
    defer std.posix.close(dev_null_fd);

    var arena_allocator = std.heap.ArenaAllocator.init(allocator);
    defer arena_allocator.deinit();
    const arena = arena_allocator.allocator();
    const argv_buf = try arena.allocSentinel(?[*:0]const u8, argv.len, null);
    for (argv, 0..) |arg, i| {
        argv_buf[i] = (try arena.dupeZ(u8, arg)).ptr;
    }
    const envp: [*:null]const ?[*:0]const u8 = if (builtin.link_libc)
        std.c.environ
    else
        @ptrCast(std.os.environ.ptr);

    const pid = try std.posix.fork();
    if (pid == 0) {
        posixSetPgid(0, 0);
        std.posix.dup2(dev_null_fd, std.posix.STDIN_FILENO) catch std.posix.exit(127);
        std.posix.dup2(stdout_pipe[1], std.posix.STDOUT_FILENO) catch std.posix.exit(127);
        std.posix.dup2(stderr_pipe[1], std.posix.STDERR_FILENO) catch std.posix.exit(127);
        switch (std.posix.execvpeZ(argv_buf.ptr[0].?, argv_buf.ptr, envp)) {
            else => {},
        }
        _ = std.posix.write(err_pipe[1], &.{1}) catch {};
        std.posix.exit(127);
    }

    posixSetPgid(pid, pid);
    std.posix.close(stdout_pipe[1]);
    stdout_write_open = false;
    std.posix.close(stderr_pipe[1]);
    stderr_write_open = false;
    std.posix.close(err_pipe[1]);
    err_write_open = false;

    var exec_err_byte: [1]u8 = undefined;
    const err_n = std.posix.read(err_pipe[0], &exec_err_byte) catch 1;
    std.posix.close(err_pipe[0]);
    err_read_open = false;
    if (err_n != 0) {
        _ = std.posix.waitpid(pid, 0);
        return error.FileNotFound;
    }

    stdout_read_open = false;
    stderr_read_open = false;
    var child = std.process.Child.init(argv, allocator);
    child.stdin_behavior = .Ignore;
    child.stdout_behavior = .Pipe;
    child.stderr_behavior = .Pipe;
    child.id = pid;
    child.stdin = null;
    child.stdout = .{ .handle = stdout_pipe[0] };
    child.stderr = .{ .handle = stderr_pipe[0] };
    child.term = null;
    child.err_pipe = null;
    return child;
}

fn awaitPosixChildOutcome(
    timeout_ms: u32,
    ctx: anytype,
    comptime poll_fn: fn (@TypeOf(ctx)) PosixChildPollResult,
    comptime pipes_finished_fn: fn (@TypeOf(ctx)) bool,
    comptime now_ms_fn: fn (@TypeOf(ctx)) i64,
    comptime sleep_ms_fn: fn (@TypeOf(ctx), u32) void,
    comptime terminate_fn: fn (@TypeOf(ctx)) bool,
    comptime close_pipes_fn: fn (@TypeOf(ctx)) void,
    comptime join_pipes_fn: fn (@TypeOf(ctx)) void,
    comptime bounded_wait_reap_fn: fn (@TypeOf(ctx), c.DWORD) c.DWORD,
    comptime close_process_handles_fn: fn (@TypeOf(ctx)) void,
) error{ ChildTimedOut, ChildWaitFailed }!std.process.Child.Term {
    const start_ms = now_ms_fn(ctx);
    const timeout_i64: i64 = @intCast(timeout_ms);
    var exited_term: ?std.process.Child.Term = null;
    while (true) {
        if (exited_term) |term| {
            if (pipes_finished_fn(ctx)) {
                join_pipes_fn(ctx);
                return term;
            }
        } else {
            switch (poll_fn(ctx)) {
                .exited => |term| {
                    exited_term = term;
                    if (pipes_finished_fn(ctx)) {
                        join_pipes_fn(ctx);
                        return term;
                    }
                },
                .wait_failed => {
                    runBoundedTerminateAndReap(
                        ctx,
                        terminate_fn,
                        close_pipes_fn,
                        join_pipes_fn,
                        bounded_wait_reap_fn,
                        close_process_handles_fn,
                    );
                    return error.ChildWaitFailed;
                },
                .running => {},
            }
        }
        const elapsed_ms = now_ms_fn(ctx) - start_ms;
        if (elapsed_ms >= timeout_i64) {
            runBoundedTerminateAndReap(
                ctx,
                terminate_fn,
                close_pipes_fn,
                join_pipes_fn,
                bounded_wait_reap_fn,
                close_process_handles_fn,
            );
            return error.ChildTimedOut;
        }
        const remaining_ms: u32 = @intCast(timeout_i64 - elapsed_ms);
        sleep_ms_fn(ctx, @min(posix_child_poll_interval_ms, remaining_ms));
    }
}

fn PosixChildCleanupContext(comptime ChildType: type, comptime ThreadType: type) type {
    return struct {
        child: *ChildType,
        process_group_leader: bool = false,
        stdout_stop: ?*std.atomic.Value(bool) = null,
        stderr_stop: ?*std.atomic.Value(bool) = null,
        stdout_done: ?*const std.atomic.Value(bool) = null,
        stderr_done: ?*const std.atomic.Value(bool) = null,
        stdout_thread: ?ThreadType = null,
        stderr_thread: ?ThreadType = null,

        fn pollNoHang(self: *@This()) PosixChildPollResult {
            if (ChildType == std.process.Child) {
                if (builtin.os.tag == .windows) unreachable;
                return posixPollChildNoHang(self.child.id);
            }
            return self.child.pollNoHang();
        }

        fn pipesFinished(self: *@This()) bool {
            const stdout_ok = if (self.stdout_thread != null)
                if (self.stdout_done) |done| done.load(.acquire) else true
            else
                true;
            const stderr_ok = if (self.stderr_thread != null)
                if (self.stderr_done) |done| done.load(.acquire) else true
            else
                true;
            return stdout_ok and stderr_ok;
        }

        fn nowMs(_: *@This()) i64 {
            return monotonicNowMs();
        }

        fn sleepMs(_: *@This(), ms: u32) void {
            std.time.sleep(@as(u64, ms) * std.time.ns_per_ms);
        }

        fn terminate(self: *@This()) bool {
            if (ChildType == std.process.Child) {
                if (builtin.os.tag == .windows) unreachable;
                if (self.process_group_leader and self.child.id > 0) {
                    std.posix.kill(-self.child.id, std.posix.SIG.KILL) catch {};
                }
                std.posix.kill(self.child.id, std.posix.SIG.KILL) catch {};
            } else {
                self.child.killSigkill();
            }
            return true;
        }

        fn closePipes(self: *@This()) void {
            if (self.stdout_stop) |stop| stop.store(true, .release);
            if (self.stderr_stop) |stop| stop.store(true, .release);
            if (self.child.stdout) |*stdout_file| {
                stdout_file.close();
                self.child.stdout = null;
            }
            if (self.child.stderr) |*stderr_file| {
                stderr_file.close();
                self.child.stderr = null;
            }
            if (self.child.stdin) |*stdin_file| {
                stdin_file.close();
                self.child.stdin = null;
            }
        }

        fn joinPipes(self: *@This()) void {
            if (self.stdout_thread) |*thread| {
                thread.join();
                self.stdout_thread = null;
            }
            if (self.stderr_thread) |*thread| {
                thread.join();
                self.stderr_thread = null;
            }
        }

        fn boundedWaitReap(self: *@This(), timeout_ms: c.DWORD) c.DWORD {
            if (ChildType == std.process.Child) {
                if (builtin.os.tag == .windows) unreachable;
                const start_ms = monotonicNowMs();
                const timeout_i64: i64 = @intCast(timeout_ms);
                while (true) {
                    switch (posixPollChildNoHang(self.child.id)) {
                        .exited => |term| {
                            self.child.term = term;
                            return c.WAIT_OBJECT_0;
                        },
                        .wait_failed => return c.WAIT_FAILED,
                        .running => {},
                    }
                    const elapsed_ms = monotonicNowMs() - start_ms;
                    if (elapsed_ms >= timeout_i64) return c.WAIT_TIMEOUT;
                    const remaining_ms: u32 = @intCast(timeout_i64 - elapsed_ms);
                    std.time.sleep(@as(u64, @min(posix_child_poll_interval_ms, remaining_ms)) * std.time.ns_per_ms);
                }
            }
            _ = self.child.wait() catch {};
            return c.WAIT_OBJECT_0;
        }

        fn closeProcessHandles(_: *@This()) void {}
    };
}

fn runChildBounded(
    allocator: std.mem.Allocator,
    argv: []const []const u8,
    max_output_bytes: usize,
    timeout_ms: u32,
) !BoundedChildResult {
    var child = if (builtin.os.tag == .windows) blk: {
        var c_child = std.process.Child.init(argv, allocator);
        c_child.stdin_behavior = .Ignore;
        c_child.stdout_behavior = .Pipe;
        c_child.stderr_behavior = .Pipe;
        try c_child.spawn();
        break :blk c_child;
    } else try spawnPosixChildInNewProcessGroup(allocator, argv);

    var stdout_collector = PipeCollector{
        .file = child.stdout.?,
        .allocator = allocator,
        .max_bytes = max_output_bytes,
    };
    var stderr_collector = PipeCollector{
        .file = child.stderr.?,
        .allocator = allocator,
        .max_bytes = max_output_bytes,
    };
    if (builtin.os.tag == .windows) {
        var wait_ctx = WindowsChildCleanupContext{
            .child = &child,
            .job_handle = attachWindowsChildToJobObject(@ptrCast(child.id)),
            .stdout_stop = &stdout_collector.stop,
            .stderr_stop = &stderr_collector.stop,
            .stdout_done = &stdout_collector.finished,
            .stderr_done = &stderr_collector.finished,
        };
        defer wait_ctx.closeJob();
        const BoundedSpawnContext = struct {
            wait_ctx: *WindowsChildCleanupContext,
            stdout_collector: *PipeCollector,
            stderr_collector: *PipeCollector,

            fn spawnStdout(self: *@This()) anyerror!void {
                self.wait_ctx.stdout_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{self.stdout_collector});
            }

            fn spawnStderr(self: *@This()) anyerror!void {
                self.wait_ctx.stderr_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{self.stderr_collector});
            }

            fn terminate(self: *@This()) bool {
                return self.wait_ctx.terminate();
            }

            fn closePipes(self: *@This()) void {
                self.wait_ctx.closePipes();
            }

            fn joinPipes(self: *@This()) void {
                self.wait_ctx.joinPipes();
            }

            fn boundedWaitReap(self: *@This(), timeout: c.DWORD) c.DWORD {
                return self.wait_ctx.boundedWaitReap(timeout);
            }

            fn closeProcessHandles(self: *@This()) void {
                self.wait_ctx.closeProcessHandles();
            }
        };
        var spawn_ctx = BoundedSpawnContext{
            .wait_ctx = &wait_ctx,
            .stdout_collector = &stdout_collector,
            .stderr_collector = &stderr_collector,
        };
        spawnBoundedPipeReaders(
            &spawn_ctx,
            BoundedSpawnContext.spawnStdout,
            BoundedSpawnContext.spawnStderr,
            BoundedSpawnContext.terminate,
            BoundedSpawnContext.closePipes,
            BoundedSpawnContext.joinPipes,
            BoundedSpawnContext.boundedWaitReap,
            BoundedSpawnContext.closeProcessHandles,
        ) catch |err| {
            if (stdout_collector.output.len != 0) allocator.free(stdout_collector.output);
            return err;
        };
        const wait_start_ms = monotonicNowMs();
        const wait_res = u.c.WaitForSingleObject(@ptrCast(child.id), timeout_ms);
        const remaining_pipe_timeout_ms = remainingTimeoutMs(wait_start_ms, timeout_ms);
        awaitWindowsChildOutcome(
            wait_res,
            remaining_pipe_timeout_ms,
            &wait_ctx,
            WindowsChildCleanupContext.pipesFinished,
            WindowsChildCleanupContext.nowMs,
            WindowsChildCleanupContext.sleepMs,
            WindowsChildCleanupContext.terminate,
            WindowsChildCleanupContext.closePipes,
            WindowsChildCleanupContext.joinPipes,
            WindowsChildCleanupContext.boundedWaitReap,
            WindowsChildCleanupContext.closeProcessHandles,
        ) catch |err| {
            if (stdout_collector.output.len != 0) allocator.free(stdout_collector.output);
            if (stderr_collector.output.len != 0) allocator.free(stderr_collector.output);
            return err;
        };
    } else {
        const PosixCleanup = PosixChildCleanupContext(std.process.Child, std.Thread);
        var wait_ctx = PosixCleanup{
            .child = &child,
            .process_group_leader = true,
            .stdout_stop = &stdout_collector.stop,
            .stderr_stop = &stderr_collector.stop,
            .stdout_done = &stdout_collector.finished,
            .stderr_done = &stderr_collector.finished,
        };
        const PosixSpawnContext = struct {
            wait_ctx: *PosixCleanup,
            stdout_collector: *PipeCollector,
            stderr_collector: *PipeCollector,

            fn spawnStdout(self: *@This()) anyerror!void {
                self.wait_ctx.stdout_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{self.stdout_collector});
            }

            fn spawnStderr(self: *@This()) anyerror!void {
                self.wait_ctx.stderr_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{self.stderr_collector});
            }

            fn terminate(self: *@This()) bool {
                return self.wait_ctx.terminate();
            }

            fn closePipes(self: *@This()) void {
                self.wait_ctx.closePipes();
            }

            fn joinPipes(self: *@This()) void {
                self.wait_ctx.joinPipes();
            }

            fn boundedWaitReap(self: *@This(), timeout: c.DWORD) c.DWORD {
                return self.wait_ctx.boundedWaitReap(timeout);
            }

            fn closeProcessHandles(self: *@This()) void {
                self.wait_ctx.closeProcessHandles();
            }
        };
        var posix_ctx = PosixSpawnContext{
            .wait_ctx = &wait_ctx,
            .stdout_collector = &stdout_collector,
            .stderr_collector = &stderr_collector,
        };
        spawnBoundedPipeReaders(
            &posix_ctx,
            PosixSpawnContext.spawnStdout,
            PosixSpawnContext.spawnStderr,
            PosixSpawnContext.terminate,
            PosixSpawnContext.closePipes,
            PosixSpawnContext.joinPipes,
            PosixSpawnContext.boundedWaitReap,
            PosixSpawnContext.closeProcessHandles,
        ) catch |err| {
            if (stdout_collector.output.len != 0) allocator.free(stdout_collector.output);
            if (stderr_collector.output.len != 0) allocator.free(stderr_collector.output);
            return err;
        };
        const term = awaitPosixChildOutcome(
            timeout_ms,
            &wait_ctx,
            PosixCleanup.pollNoHang,
            PosixCleanup.pipesFinished,
            PosixCleanup.nowMs,
            PosixCleanup.sleepMs,
            PosixCleanup.terminate,
            PosixCleanup.closePipes,
            PosixCleanup.joinPipes,
            PosixCleanup.boundedWaitReap,
            PosixCleanup.closeProcessHandles,
        ) catch |err| {
            if (stdout_collector.output.len != 0) allocator.free(stdout_collector.output);
            if (stderr_collector.output.len != 0) allocator.free(stderr_collector.output);
            return err;
        };
        child.term = term;
    }

    const term = child.wait() catch |err| {
        if (stdout_collector.output.len != 0) allocator.free(stdout_collector.output);
        if (stderr_collector.output.len != 0) allocator.free(stderr_collector.output);
        return err;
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

fn classifyCompileResponse(exit_code: ?u8, stdout: []const u8) CompileResponseClass {
    const parsed = u.parse(std.mem.trim(u8, stdout, " \r\n\t")) catch {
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
        0 => return if (u.field(parsed.value, "ok") == .bool and u.field(parsed.value, "ok").bool)
            .success
        else
            .protocol_error,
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
        0 => return if (u.field(parsed.value, "firFile") == .string and
            u.field(parsed.value, "digest") == .string)
            .success
        else
            .protocol_error,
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

fn compileFr(ctx: RequestContext, stream: std.net.Stream, method: []const u8, body: []const u8) !void {
    if (!std.mem.eql(u8, method, "POST")) {
        try send(stream, 405, .{ .@"error" = "MethodNotAllowed" });
        return;
    }
    var request_document = parseJsonObject(body) catch {
        try send(stream, 400, .{ .ok = false, .@"error" = "InvalidRequest", .detail = "Expected a JSON object" });
        return;
    };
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

    const executable = inspectExecutable(ctx) catch {
        try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Failed to execute calibration compiler" });
        return;
    };
    defer u.a.free(executable);
    var argv = std.ArrayList([]const u8).init(u.a);
    defer argv.deinit();
    const is_batch = isBatchWrapper(executable);
    if (is_batch) {
        if (hasShellMetacharacters(executable) or hasShellMetacharacters(req_path) or hasShellMetacharacters(output_dir) or hasShellMetacharacters(allowed_root)) {
            try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Unsafe batch wrapper argument" });
            return;
        }
        try argv.append("cmd.exe");
        try argv.append("/c");
    }
    try argv.append(executable);
    try argv.append("compile-hptf-fr");
    try argv.append("--request-file");
    try argv.append(req_path);
    try argv.append("--output-dir");
    try argv.append(output_dir);
    try argv.append("--allowed-root");
    try argv.append(allowed_root);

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
    const response_class = switch (result.term) {
        .Exited => |code| classifyCompileResponse(code, trimmed),
        else => classifyCompileResponse(null, trimmed),
    };
    switch (response_class) {
        .success => try backend.sendResponse(stream, 200, "application/json; charset=utf-8", trimmed),
        .rejected_json => try backend.sendResponse(stream, 400, "application/json; charset=utf-8", trimmed),
        .rejected_fallback => try send(stream, 400, .{ .ok = false, .@"error" = "CalibrationCompileFailed", .detail = "FR curve compilation rejected" }),
        .protocol_error => try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerProtocolError", .detail = "Compiler returned unexpected payload" }),
        .unavailable => try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Failed to execute calibration compiler" }),
    }
}

fn inspect(ctx: RequestContext, command: []const u8, body: []const u8) !?[]u8 {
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
    const result = runInspectWithTimeout(argv.items, inspectTimeoutMs(command)) catch |err| switch (err) {
        error.BinauralInspectTimeout => return error.BinauralInspectTimeout,
        else => return null,
    };
    defer u.a.free(result.stderr);

    const success = switch (result.term) {
        .Exited => |code| code == 0,
        else => false,
    };
    if (!success) {
        if (result.stdout.len != 0) u.a.free(result.stdout);
        return null;
    }
    if (!std.mem.eql(u8, command, "inspect-sofa")) return result.stdout;
    var entries = std.ArrayList([]u8).init(u.a);
    defer for (entries.items) |entry| u.a.free(entry);
    var summary: []const u8 = "{}";
    var lines = std.mem.splitScalar(u8, result.stdout, '\n');
    while (lines.next()) |line| {
        const trimmed = std.mem.trim(u8, line, " \r\t");
        if (trimmed.len == 0) continue;
        var parsed = u.parse(trimmed) catch {
            u.a.free(result.stdout);
            return null;
        };
        defer parsed.deinit();
        const record = u.string(u.field(parsed.value, "type")) catch u.string(u.field(parsed.value, "record")) catch "";
        if (std.mem.eql(u8, record, "summary")) {
            const next_summary = try u.a.dupe(u8, trimmed);
            if (!std.mem.eql(u8, summary, "{}")) u.a.free(@constCast(summary));
            summary = next_summary;
        } else {
            try entries.append(try u.a.dupe(u8, trimmed));
        }
    }
    defer if (!std.mem.eql(u8, summary, "{}")) u.a.free(@constCast(summary));
    var generated_name: ?[]u8 = null;
    var input_name: []const u8 = if (body_document) |*document|
        u.string(u.field(document.value, "name")) catch u.string(u.field(document.value, "id")) catch ""
    else
        "";
    if (input_name.len == 0) {
        const serial = scan_counter.fetchAdd(1, .monotonic) + 1;
        generated_name = try std.fmt.allocPrint(u.a, "sofa-library-{d}", .{serial});
        input_name = generated_name.?;
    }
    defer if (generated_name) |name| u.a.free(name);
    const id_json = try u.json(input_name);
    defer u.a.free(id_json);
    const mode = if (body_document) |*document| u.string(u.field(document.value, "mode")) catch "files" else "files";
    const mode_json = try u.json(mode);
    defer u.a.free(mode_json);
    const root = if (body_document) |*document| u.string(u.field(document.value, "root")) catch "" else "";
    const root_json = try u.json(root);
    defer u.a.free(root_json);
    const now = std.time.milliTimestamp();
    var output = std.ArrayList(u8).init(u.a);
    errdefer output.deinit();
    try output.appendSlice("{\"id\":");
    try output.appendSlice(id_json);
    try output.appendSlice(",\"name\":");
    try output.appendSlice(id_json);
    try output.appendSlice(",\"mode\":");
    try output.appendSlice(mode_json);
    try output.appendSlice(",\"root\":");
    try output.appendSlice(root_json);
    try output.appendSlice(",\"revision\":1,\"enabled\":true,\"inputs\":[");
    if (body_document) |*document| {
        if (u.field(document.value, "inputs") == .array) {
            for (u.field(document.value, "inputs").array.items, 0..) |input, index| {
                if (index != 0) try output.append(',');
                const encoded = try u.json(input);
                defer u.a.free(encoded);
                try output.appendSlice(encoded);
            }
        }
    }
    try output.appendSlice("],\"results\":[");
    for (entries.items, 0..) |entry, index| {
        if (index != 0) try output.append(',');
        try output.appendSlice(entry);
    }
    try output.appendSlice("],\"summary\":");
    try output.appendSlice(summary);
    try output.writer().print(",\"updatedAt\":{d}}}", .{now});
    u.a.free(result.stdout);
    return try output.toOwnedSlice();
}

fn upsertLibrary(path: []const u8, metadata: []const u8) !u64 {
    var lock = try config_file.WriteLock.acquire(path);
    defer lock.release();
    const bytes = try readOrEmpty(path, "libraries");
    defer u.a.free(bytes);
    var existing = try u.parse(bytes);
    defer existing.deinit();
    var library = try u.parse(metadata);
    defer library.deinit();
    const old_revision = u.number(u.field(existing.value, "revision")) catch 0;
    var libraries = std.ArrayList(u.Value).init(u.a);
    defer libraries.deinit();
    const old = u.field(existing.value, "libraries");
    if (old == .array) for (old.array.items) |entry| try libraries.append(entry);
    const incoming_id = u.string(u.field(library.value, "id")) catch return error.InvalidLibraryPatch;
    const revision = old_revision + 1;
    if (library.value == .object) try library.value.object.put("revision", .{ .integer = @intCast(revision) });
    var replaced = false;
    for (libraries.items) |*entry| {
        if (std.mem.eql(u8, u.string(u.field(entry.*, "id")) catch "", incoming_id)) {
            entry.* = library.value;
            replaced = true;
            break;
        }
    }
    if (!replaced) try libraries.append(library.value);
    for (libraries.items) |*entry| {
        if (entry.* == .object) try entry.*.object.put("revision", .{ .integer = @intCast(revision) });
    }
    const output = try u.json(.{ .revision = revision, .libraries = libraries.items });
    defer u.a.free(output);
    try u.write(path, output);
    return revision;
}

fn normalizeScannedLibrary(metadata: []const u8, forced_id: ?[]const u8, existing_path: []const u8) ![]u8 {
    var document = try u.parse(metadata);
    defer document.deinit();
    var copied_docs = std.ArrayList(std.json.Parsed(u.Value)).init(u.a);
    defer {
        for (copied_docs.items) |*owned| owned.deinit();
        copied_docs.deinit();
    }
    if (document.value != .object) return error.InvalidLibraryPatch;
    if (forced_id) |id| try document.value.object.put("id", .{ .string = try document.arena.allocator().dupe(u8, id) });
    if (document.value.object.get("inputs") == null) {
        if (u.read(existing_path)) |bytes| {
            defer u.a.free(bytes);
            var old = u.parse(bytes) catch return try u.json(document.value);
            defer old.deinit();
            const id = u.string(u.field(document.value, "id")) catch "";
            const old_libraries = u.field(old.value, "libraries");
            if (old_libraries == .array) {
                for (old_libraries.array.items) |entry| {
                    if (std.mem.eql(u8, u.string(u.field(entry, "id")) catch "", id)) {
                        for ([_][]const u8{ "inputs", "root", "mode", "name", "enabled", "notes" }) |field_name| {
                            if (u.field(entry, field_name) != .null and u.field(document.value, field_name) == .null) {
                                const encoded = try u.json(u.field(entry, field_name));
                                defer u.a.free(encoded);
                                const copied = try u.parse(encoded);
                                try copied_docs.append(copied);
                                try document.value.object.put(field_name, copied.value);
                            }
                        }
                        break;
                    }
                }
            }
        } else |_| {}
    }
    return u.json(document.value);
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
            try u.write(cancel_path, "cancel");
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
            try backend.sendResponse(stream, 200, "application/json; charset=utf-8", bytes);
            return true;
        }
    }

    if (std.mem.eql(u8, tail, "libraries")) {
        if (std.mem.eql(u8, method, "GET")) {
            const bytes = try readOrEmpty(libraries_path, "libraries");
            defer u.a.free(bytes);
            try backend.sendResponse(stream, 200, "application/json; charset=utf-8", bytes);
            return true;
        }
    }
    if (std.mem.eql(u8, tail, "libraries/scan")) {
        if (std.mem.eql(u8, method, "POST")) {
            const id = scanId();
            const metadata = (try dispatchInspect(ctx, stream, "inspect-sofa", body, .{ .scan_id = id })) orelse return true;
            defer u.a.free(metadata);
            try finalizeScanResponse(stream, libraries_path, id, metadata, false);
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
        const metadata = (try dispatchInspect(ctx, stream, "build-candidates", normalized, .{})) orelse return true;
        defer u.a.free(metadata);
        try backend.sendResponse(stream, 200, "application/json; charset=utf-8", metadata);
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
        const reply = backend.requestWeb(ctx.backend_runtime_dir, ctx.fallback_web_dir, ctx.allow_runtime_fallback, "preview-binaural-profile", request.value) catch |err| {
            const code: u16 = if (err == error.StalePreviewSession or err == error.BinauralPreviewUnavailable) 409 else if (err == error.BackendUnavailable) 503 else 400;
            try send(stream, code, .{ .@"error" = @errorName(err) });
            return true;
        };
        defer u.a.free(reply);
        try backend.sendResponse(stream, 200, "application/json; charset=utf-8", reply);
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
        try u.write(request_path, sanitized);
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
        try backend.sendResponse(stream, 200, "audio/wav", audio);
        return true;
    }
    if (std.mem.eql(u8, tail, "calibration/compile-personal-l1") and std.mem.eql(u8, method, "POST")) {
        var request = (try parseRequestObject(stream, body)) orelse return true;
        defer request.deinit();
        for ([_][]const u8{ "leftFiles", "rightFiles" }) |key| if (request.value.object.getPtr(key)) |files_ptr| if (files_ptr.* == .array) {
            for (files_ptr.array.items, 0..) |item, index| {
                const safe = pathUnderHome(ctx, u.string(item) catch "", false) catch {
                    try send(stream, 400, .{ .@"error" = "InvalidPath" });
                    return true;
                };
                defer u.a.free(safe);
                files_ptr.array.items[index] = .{ .string = try request.arena.allocator().dupe(u8, safe) };
            }
        };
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
        try u.write(request_path, sanitized);
        defer u.remove(request_path);
        var keep_output = false;
        defer if (!keep_output) u.remove(output_path);
        const executable = inspectExecutable(ctx) catch {
            try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Failed to execute calibration compiler" });
            return true;
        };
        defer u.a.free(executable);
        var argv = std.ArrayList([]const u8).init(u.a);
        defer argv.deinit();
        const is_batch = isBatchWrapper(executable);
        if (is_batch) {
            if (hasShellMetacharacters(executable) or hasShellMetacharacters(request_path) or hasShellMetacharacters(output_path)) {
                try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Unsafe batch wrapper argument" });
                return true;
            }
            try argv.append("cmd.exe");
            try argv.append("/c");
        }
        try argv.append(executable);
        try argv.append("compile-personal-l1");
        try argv.append("--request");
        try argv.append(request_path);
        try argv.append("--output");
        try argv.append(output_path);

        const result = runChildBounded(u.a, argv.items, 4 * 1024 * 1024, child_timeout_ms) catch |err| switch (err) {
            error.ChildTimedOut => {
                try send(stream, 504, .{ .ok = false, .@"error" = "CalibrationCompilerTimeout", .detail = "Calibration compiler timed out" });
                return true;
            },
            else => {
                try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Failed to execute calibration compiler" });
                return true;
            },
        };
        defer if (result.stdout.len != 0) u.a.free(result.stdout);
        defer if (result.stderr.len != 0) u.a.free(result.stderr);
        const trimmed = std.mem.trim(u8, result.stdout, " \r\n\t");
        const response_class = switch (result.term) {
            .Exited => |code| classifyPersonalL1Response(code, trimmed),
            else => classifyPersonalL1Response(null, trimmed),
        };
        switch (response_class) {
            .success => {
                keep_output = true;
                try backend.sendResponse(stream, 200, "application/json; charset=utf-8", trimmed);
            },
            .rejected_json => try backend.sendResponse(stream, 400, "application/json; charset=utf-8", trimmed),
            .rejected_fallback => {
                const detail = extractPersonalL1ErrorDetail(trimmed);
                defer if (detail) |text| u.a.free(text);
                try send(stream, 400, .{
                    .ok = false,
                    .@"error" = "CalibrationCompileFailed",
                    .detail = detail orelse "Personal L1 calibration compilation rejected",
                });
            },
            .protocol_error => try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerProtocolError", .detail = "Compiler returned unexpected payload" }),
            .unavailable => try send(stream, 502, .{ .ok = false, .@"error" = "CalibrationCompilerUnavailable", .detail = "Failed to execute calibration compiler" }),
        }
        return true;
    }
    if (std.mem.startsWith(u8, tail, "libraries/scan/")) {
        const rest = tail["libraries/scan/".len..];
        if (std.mem.endsWith(u8, rest, "/cancel")) {
            if (std.mem.eql(u8, method, "POST")) {
                const id_text = rest[0 .. rest.len - "/cancel".len];
                var state = (knownScan(id_text) catch null) orelse {
                    try send(stream, 404, .{ .@"error" = "NotFound" });
                    return true;
                };
                defer state.deinit();
                try rememberScan(state.id, "cancelled", state.results, state.summary);
                try send(stream, 200, .{ .scanId = id_text, .status = "cancelled" });
                return true;
            }
        } else if (std.mem.eql(u8, method, "GET")) {
            var state = (knownScan(rest) catch null) orelse {
                try send(stream, 404, .{ .@"error" = "NotFound" });
                return true;
            };
            defer state.deinit();
            var results = u.parse(state.results) catch null;
            defer if (results) |*parsed| parsed.deinit();
            var summary = u.parse(state.summary) catch null;
            defer if (summary) |*parsed| parsed.deinit();
            try send(stream, 200, .{ .scanId = state.id, .status = state.status, .results = if (results) |parsed| parsed.value else @as(u.Value, .null), .summary = if (summary) |parsed| parsed.value else @as(u.Value, .null) });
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
                const scan_id = scanId();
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
                const inspected = (try dispatchInspect(ctx, stream, "inspect-sofa", scan_body, .{ .scan_id = scan_id })) orelse return true;
                defer u.a.free(inspected);
                const normalized = try normalizeScannedLibrary(inspected, id, libraries_path);
                defer u.a.free(normalized);
                try finalizeScanResponse(stream, libraries_path, scan_id, normalized, true);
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
                        try backend.sendResponse(stream, 200, "application/json; charset=utf-8", encoded);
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
        var history_lock = try config_file.WriteLock.acquire(history_path);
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
        try u.write(history_path, combined);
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
    try std.testing.expectEqual(.rejected_fallback, classifyCompileResponse(2, "{\"ok\":false}"));
    try std.testing.expectEqual(.rejected_fallback, classifyCompileResponse(20, "{\"ok\":true,\"error\":\"Bad\"}"));
    try std.testing.expectEqual(.rejected_fallback, classifyCompileResponse(20, "not-json"));
    try std.testing.expectEqual(.unavailable, classifyCompileResponse(1, "{\"ok\":false}"));
    try std.testing.expectEqual(.unavailable, classifyCompileResponse(null, "{\"ok\":true}"));
    try std.testing.expect(hasShellMetacharacters("x\" & whoami & \""));
    try std.testing.expect(!hasShellMetacharacters("D:\\merula\\build\\headphone-calibrations\\req.json"));
    try std.testing.expectEqual(@as(c.DWORD, 120_000), inspectTimeoutMs("inspect-sofa"));
    try std.testing.expectEqual(@as(c.DWORD, 120_000), inspectTimeoutMs("build-candidates"));
    try std.testing.expectEqual(@as(c.DWORD, 30_000), inspectTimeoutMs("render-audition"));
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
    try std.testing.expectEqual(.success, classifyPersonalL1Response(0, " {\"firFile\":\"/tmp/l1.wav\",\"digest\":\"abc\",\"taps\":2048}\n"));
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

test "Windows bounded child wait closes pipes before join and reaps boundedly on WAIT_FAILED and TerminateProcess failure" {
    try std.testing.expectEqual(WindowsChildWaitAction.exited, classifyWindowsChildWait(c.WAIT_OBJECT_0));
    try std.testing.expectEqual(WindowsChildWaitAction.timed_out, classifyWindowsChildWait(c.WAIT_TIMEOUT));
    try std.testing.expectEqual(WindowsChildWaitAction.wait_failed, classifyWindowsChildWait(c.WAIT_FAILED));
    try std.testing.expectEqual(WindowsChildWaitAction.wait_failed, classifyWindowsChildWait(c.WAIT_ABANDONED));
    try std.testing.expectEqual(WindowsChildWaitAction.wait_failed, classifyWindowsChildWait(0x1234));

    const Step = enum { sleep, terminate, close_pipes, join_pipes, bounded_wait_reap, close_process_handles };
    const MockWaitContext = struct {
        terminate_ok: bool = true,
        reap_wait_result: c.DWORD = c.WAIT_OBJECT_0,
        last_reap_timeout_ms: ?c.DWORD = null,
        pipes_done: bool = true,
        sleeps_before_pipes_done: ?usize = null,
        sleep_count: usize = 0,
        now_ms: i64 = 1000,
        steps: [16]Step = undefined,
        len: usize = 0,

        fn record(self: *@This(), step: Step) void {
            if (self.len < self.steps.len) {
                self.steps[self.len] = step;
                self.len += 1;
            }
        }

        fn pipesFinished(self: *@This()) bool {
            return self.pipes_done;
        }

        fn nowMs(self: *@This()) i64 {
            return self.now_ms;
        }

        fn sleepMs(self: *@This(), ms: u32) void {
            self.record(.sleep);
            self.now_ms += @intCast(ms);
            self.sleep_count += 1;
            if (self.sleeps_before_pipes_done) |target| {
                if (self.sleep_count >= target) {
                    self.pipes_done = true;
                }
            }
        }

        fn terminate(self: *@This()) bool {
            self.record(.terminate);
            return self.terminate_ok;
        }

        fn closePipes(self: *@This()) void {
            self.record(.close_pipes);
        }

        fn joinPipes(self: *@This()) void {
            self.record(.join_pipes);
        }

        fn boundedWaitReap(self: *@This(), timeout_ms: c.DWORD) c.DWORD {
            self.record(.bounded_wait_reap);
            self.last_reap_timeout_ms = timeout_ms;
            return self.reap_wait_result;
        }

        fn closeProcessHandles(self: *@This()) void {
            self.record(.close_process_handles);
        }

        fn slice(self: *const @This()) []const Step {
            return self.steps[0..self.len];
        }
    };

    var ok_ctx = MockWaitContext{};
    try awaitWindowsChildOutcome(
        c.WAIT_OBJECT_0,
        50,
        &ok_ctx,
        MockWaitContext.pipesFinished,
        MockWaitContext.nowMs,
        MockWaitContext.sleepMs,
        MockWaitContext.terminate,
        MockWaitContext.closePipes,
        MockWaitContext.joinPipes,
        MockWaitContext.boundedWaitReap,
        MockWaitContext.closeProcessHandles,
    );
    try std.testing.expectEqualSlices(Step, &.{.join_pipes}, ok_ctx.slice());

    // Child-exits-first: readers finish draining before remaining deadline -> joins pipes without terminating.
    var drain_ok_ctx = MockWaitContext{
        .pipes_done = false,
        .sleeps_before_pipes_done = 1,
    };
    try awaitWindowsChildOutcome(
        c.WAIT_OBJECT_0,
        50,
        &drain_ok_ctx,
        MockWaitContext.pipesFinished,
        MockWaitContext.nowMs,
        MockWaitContext.sleepMs,
        MockWaitContext.terminate,
        MockWaitContext.closePipes,
        MockWaitContext.joinPipes,
        MockWaitContext.boundedWaitReap,
        MockWaitContext.closeProcessHandles,
    );
    try std.testing.expectEqualSlices(Step, &.{ .sleep, .join_pipes }, drain_ok_ctx.slice());

    // Child-exits-first: descendant keeps pipe open past remaining deadline -> terminates job/process, closes pipes, joins, reaps, returns ChildTimedOut.
    var child_exited_pipe_hang_ctx = MockWaitContext{
        .pipes_done = false,
    };
    try std.testing.expectError(
        error.ChildTimedOut,
        awaitWindowsChildOutcome(
            c.WAIT_OBJECT_0,
            25,
            &child_exited_pipe_hang_ctx,
            MockWaitContext.pipesFinished,
            MockWaitContext.nowMs,
            MockWaitContext.sleepMs,
            MockWaitContext.terminate,
            MockWaitContext.closePipes,
            MockWaitContext.joinPipes,
            MockWaitContext.boundedWaitReap,
            MockWaitContext.closeProcessHandles,
        ),
    );
    try std.testing.expectEqual(@as(i64, 1025), child_exited_pipe_hang_ctx.now_ms);
    try std.testing.expectEqual(@as(?c.DWORD, child_reap_timeout_ms), child_exited_pipe_hang_ctx.last_reap_timeout_ms);
    try std.testing.expectEqualSlices(
        Step,
        &.{ .sleep, .sleep, .sleep, .terminate, .close_pipes, .join_pipes, .bounded_wait_reap, .close_process_handles },
        child_exited_pipe_hang_ctx.slice(),
    );

    var timeout_ctx = MockWaitContext{};
    try std.testing.expectError(
        error.ChildTimedOut,
        awaitWindowsChildOutcome(
            c.WAIT_TIMEOUT,
            0,
            &timeout_ctx,
            MockWaitContext.pipesFinished,
            MockWaitContext.nowMs,
            MockWaitContext.sleepMs,
            MockWaitContext.terminate,
            MockWaitContext.closePipes,
            MockWaitContext.joinPipes,
            MockWaitContext.boundedWaitReap,
            MockWaitContext.closeProcessHandles,
        ),
    );
    try std.testing.expectEqualSlices(
        Step,
        &.{ .terminate, .close_pipes, .join_pipes, .bounded_wait_reap, .close_process_handles },
        timeout_ctx.slice(),
    );
    try std.testing.expectEqual(@as(?c.DWORD, child_reap_timeout_ms), timeout_ctx.last_reap_timeout_ms);

    var failed_reap_timeout_ctx = MockWaitContext{ .reap_wait_result = c.WAIT_TIMEOUT };
    try std.testing.expectError(
        error.ChildWaitFailed,
        awaitWindowsChildOutcome(
            c.WAIT_FAILED,
            0,
            &failed_reap_timeout_ctx,
            MockWaitContext.pipesFinished,
            MockWaitContext.nowMs,
            MockWaitContext.sleepMs,
            MockWaitContext.terminate,
            MockWaitContext.closePipes,
            MockWaitContext.joinPipes,
            MockWaitContext.boundedWaitReap,
            MockWaitContext.closeProcessHandles,
        ),
    );
    try std.testing.expectEqualSlices(
        Step,
        &.{ .terminate, .close_pipes, .join_pipes, .bounded_wait_reap, .close_process_handles },
        failed_reap_timeout_ctx.slice(),
    );
    try std.testing.expectEqual(@as(?c.DWORD, child_reap_timeout_ms), failed_reap_timeout_ctx.last_reap_timeout_ms);

    var failed_terminate_ctx = MockWaitContext{ .terminate_ok = false };
    try std.testing.expectError(
        error.ChildWaitFailed,
        awaitWindowsChildOutcome(
            c.WAIT_FAILED,
            0,
            &failed_terminate_ctx,
            MockWaitContext.pipesFinished,
            MockWaitContext.nowMs,
            MockWaitContext.sleepMs,
            MockWaitContext.terminate,
            MockWaitContext.closePipes,
            MockWaitContext.joinPipes,
            MockWaitContext.boundedWaitReap,
            MockWaitContext.closeProcessHandles,
        ),
    );
    try std.testing.expectEqualSlices(
        Step,
        &.{ .terminate, .close_pipes, .join_pipes, .close_process_handles },
        failed_terminate_ctx.slice(),
    );
    try std.testing.expectEqual(@as(?c.DWORD, null), failed_terminate_ctx.last_reap_timeout_ms);

    var unexpected_terminate_fail_ctx = MockWaitContext{ .terminate_ok = false };
    try std.testing.expectError(
        error.ChildWaitFailed,
        awaitWindowsChildOutcome(
            c.WAIT_ABANDONED,
            0,
            &unexpected_terminate_fail_ctx,
            MockWaitContext.pipesFinished,
            MockWaitContext.nowMs,
            MockWaitContext.sleepMs,
            MockWaitContext.terminate,
            MockWaitContext.closePipes,
            MockWaitContext.joinPipes,
            MockWaitContext.boundedWaitReap,
            MockWaitContext.closeProcessHandles,
        ),
    );
    try std.testing.expectEqualSlices(
        Step,
        &.{ .terminate, .close_pipes, .join_pipes, .close_process_handles },
        unexpected_terminate_fail_ctx.slice(),
    );

    if (builtin.os.tag == .windows) {
        var read_handle: c.HANDLE = null;
        var write_handle: c.HANDLE = null;
        try std.testing.expect(u.c.CreatePipe(&read_handle, &write_handle, null, 0) != 0);
        defer _ = u.c.CloseHandle(write_handle);

        const dummy_proc = u.c.CreateEventW(null, 1, 0, null);
        try std.testing.expect(dummy_proc != null);
        const dummy_thread = u.c.CreateEventW(null, 1, 0, null);
        try std.testing.expect(dummy_thread != null);

        var child = std.process.Child.init(&.{"dummy"}, std.testing.allocator);
        child.id = @ptrCast(dummy_proc.?);
        child.thread_handle = @ptrCast(dummy_thread.?);
        child.stdout = .{ .handle = @ptrCast(read_handle.?) };

        var collector = PipeCollector{
            .file = child.stdout.?,
            .allocator = std.testing.allocator,
            .max_bytes = 1024,
        };
        const stdout_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{&collector});
        std.time.sleep(20 * std.time.ns_per_ms);

        var wait_ctx = WindowsChildCleanupContext{
            .child = &child,
            .stdout_stop = &collector.stop,
            .stdout_done = &collector.finished,
            .stdout_thread = stdout_thread,
        };
        try std.testing.expectError(
            error.ChildWaitFailed,
            awaitWindowsChildOutcome(
                c.WAIT_FAILED,
                0,
                &wait_ctx,
                WindowsChildCleanupContext.pipesFinished,
                WindowsChildCleanupContext.nowMs,
                WindowsChildCleanupContext.sleepMs,
                WindowsChildCleanupContext.terminate,
                WindowsChildCleanupContext.closePipes,
                WindowsChildCleanupContext.joinPipes,
                WindowsChildCleanupContext.boundedWaitReap,
                WindowsChildCleanupContext.closeProcessHandles,
            ),
        );
        try std.testing.expect(child.stdout == null);
        try std.testing.expect(wait_ctx.stdout_thread == null);
        if (collector.output.len != 0) std.testing.allocator.free(collector.output);

        // Real Windows child-exits-first with pipe write end kept open (simulating descendant holding pipe):
        // awaitWindowsChildOutcome(WAIT_OBJECT_0, 100, ...) must enforce deadline-bound reader shutdown.
        {
            var r_handle: c.HANDLE = null;
            var w_handle: c.HANDLE = null;
            try std.testing.expect(u.c.CreatePipe(&r_handle, &w_handle, null, 0) != 0);
            defer _ = u.c.CloseHandle(w_handle);

            const signaled_proc = u.c.CreateEventW(null, 1, 1, null);
            try std.testing.expect(signaled_proc != null);
            const signaled_thread = u.c.CreateEventW(null, 1, 1, null);
            try std.testing.expect(signaled_thread != null);

            var exited_child = std.process.Child.init(&.{"dummy"}, std.testing.allocator);
            exited_child.id = @ptrCast(signaled_proc.?);
            exited_child.thread_handle = @ptrCast(signaled_thread.?);
            exited_child.stdout = .{ .handle = @ptrCast(r_handle.?) };

            var exited_collector = PipeCollector{
                .file = exited_child.stdout.?,
                .allocator = std.testing.allocator,
                .max_bytes = 1024,
            };
            const exited_stdout_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{&exited_collector});
            std.time.sleep(20 * std.time.ns_per_ms);

            var exited_wait_ctx = WindowsChildCleanupContext{
                .child = &exited_child,
                .stdout_stop = &exited_collector.stop,
                .stdout_done = &exited_collector.finished,
                .stdout_thread = exited_stdout_thread,
            };
            const start_ms = monotonicNowMs();
            try std.testing.expectError(
                error.ChildTimedOut,
                awaitWindowsChildOutcome(
                    c.WAIT_OBJECT_0,
                    100,
                    &exited_wait_ctx,
                    WindowsChildCleanupContext.pipesFinished,
                    WindowsChildCleanupContext.nowMs,
                    WindowsChildCleanupContext.sleepMs,
                    WindowsChildCleanupContext.terminate,
                    WindowsChildCleanupContext.closePipes,
                    WindowsChildCleanupContext.joinPipes,
                    WindowsChildCleanupContext.boundedWaitReap,
                    WindowsChildCleanupContext.closeProcessHandles,
                ),
            );
            const elapsed_ms = monotonicNowMs() - start_ms;
            try std.testing.expect(elapsed_ms < 5_000);
            try std.testing.expect(exited_child.stdout == null);
            try std.testing.expect(exited_wait_ctx.stdout_thread == null);
            if (exited_collector.output.len != 0) std.testing.allocator.free(exited_collector.output);
        }

        // Real Windows child-exits-first process-tree test via runChildBounded:
        // wrapper cmd.exe exits immediately while background ping keeps stdout/stderr open;
        // Job Object + deadline-bound reader cleanup must terminate descendant and return ChildTimedOut promptly.
        {
            const start_ms = monotonicNowMs();
            try std.testing.expectError(
                error.ChildTimedOut,
                runChildBounded(
                    std.testing.allocator,
                    &.{ "cmd.exe", "/c", "start /b ping -n 30 127.0.0.1 & exit 0" },
                    4096,
                    200,
                ),
            );
            const elapsed_ms = monotonicNowMs() - start_ms;
            try std.testing.expect(elapsed_ms < 5_000);
        }
    }
}

test "Windows bounded child reader spawn failure terminates and reaps process handles" {
    const Step = enum {
        spawn_stdout,
        spawn_stderr,
        terminate,
        close_pipes,
        join_pipes,
        bounded_wait_reap,
        close_process_handles,
    };
    const MockSpawnContext = struct {
        fail_stdout: bool = false,
        fail_stderr: bool = false,
        terminate_ok: bool = true,
        stdout_started: bool = false,
        stdout_joined: bool = false,
        last_reap_timeout_ms: ?c.DWORD = null,
        steps: [8]Step = undefined,
        len: usize = 0,

        fn record(self: *@This(), step: Step) void {
            self.steps[self.len] = step;
            self.len += 1;
        }

        fn spawnStdout(self: *@This()) anyerror!void {
            self.record(.spawn_stdout);
            if (self.fail_stdout) return error.SystemResources;
            self.stdout_started = true;
        }

        fn spawnStderr(self: *@This()) anyerror!void {
            self.record(.spawn_stderr);
            if (self.fail_stderr) return error.SystemResources;
        }

        fn terminate(self: *@This()) bool {
            self.record(.terminate);
            return self.terminate_ok;
        }

        fn closePipes(self: *@This()) void {
            self.record(.close_pipes);
        }

        fn joinPipes(self: *@This()) void {
            self.record(.join_pipes);
            if (self.stdout_started) self.stdout_joined = true;
        }

        fn boundedWaitReap(self: *@This(), timeout_ms: c.DWORD) c.DWORD {
            self.record(.bounded_wait_reap);
            self.last_reap_timeout_ms = timeout_ms;
            return c.WAIT_OBJECT_0;
        }

        fn closeProcessHandles(self: *@This()) void {
            self.record(.close_process_handles);
        }

        fn slice(self: *const @This()) []const Step {
            return self.steps[0..self.len];
        }
    };

    var stdout_fail_ctx = MockSpawnContext{ .fail_stdout = true };
    try std.testing.expectError(
        error.SystemResources,
        spawnBoundedPipeReaders(
            &stdout_fail_ctx,
            MockSpawnContext.spawnStdout,
            MockSpawnContext.spawnStderr,
            MockSpawnContext.terminate,
            MockSpawnContext.closePipes,
            MockSpawnContext.joinPipes,
            MockSpawnContext.boundedWaitReap,
            MockSpawnContext.closeProcessHandles,
        ),
    );
    try std.testing.expect(!stdout_fail_ctx.stdout_started);
    try std.testing.expectEqual(@as(?c.DWORD, child_reap_timeout_ms), stdout_fail_ctx.last_reap_timeout_ms);
    try std.testing.expectEqualSlices(
        Step,
        &.{ .spawn_stdout, .terminate, .close_pipes, .join_pipes, .bounded_wait_reap, .close_process_handles },
        stdout_fail_ctx.slice(),
    );

    var stderr_fail_ctx = MockSpawnContext{ .fail_stderr = true };
    try std.testing.expectError(
        error.SystemResources,
        spawnBoundedPipeReaders(
            &stderr_fail_ctx,
            MockSpawnContext.spawnStdout,
            MockSpawnContext.spawnStderr,
            MockSpawnContext.terminate,
            MockSpawnContext.closePipes,
            MockSpawnContext.joinPipes,
            MockSpawnContext.boundedWaitReap,
            MockSpawnContext.closeProcessHandles,
        ),
    );
    try std.testing.expect(stderr_fail_ctx.stdout_started);
    try std.testing.expect(stderr_fail_ctx.stdout_joined);
    try std.testing.expectEqual(@as(?c.DWORD, child_reap_timeout_ms), stderr_fail_ctx.last_reap_timeout_ms);
    try std.testing.expectEqualSlices(
        Step,
        &.{ .spawn_stdout, .spawn_stderr, .terminate, .close_pipes, .join_pipes, .bounded_wait_reap, .close_process_handles },
        stderr_fail_ctx.slice(),
    );

    var stderr_fail_term_fail_ctx = MockSpawnContext{ .fail_stderr = true, .terminate_ok = false };
    try std.testing.expectError(
        error.SystemResources,
        spawnBoundedPipeReaders(
            &stderr_fail_term_fail_ctx,
            MockSpawnContext.spawnStdout,
            MockSpawnContext.spawnStderr,
            MockSpawnContext.terminate,
            MockSpawnContext.closePipes,
            MockSpawnContext.joinPipes,
            MockSpawnContext.boundedWaitReap,
            MockSpawnContext.closeProcessHandles,
        ),
    );
    try std.testing.expect(stderr_fail_term_fail_ctx.stdout_joined);
    try std.testing.expectEqual(@as(?c.DWORD, null), stderr_fail_term_fail_ctx.last_reap_timeout_ms);
    try std.testing.expectEqualSlices(
        Step,
        &.{ .spawn_stdout, .spawn_stderr, .terminate, .close_pipes, .join_pipes, .close_process_handles },
        stderr_fail_term_fail_ctx.slice(),
    );

    if (builtin.os.tag == .windows) {
        var read_handle: c.HANDLE = null;
        var write_handle: c.HANDLE = null;
        try std.testing.expect(u.c.CreatePipe(&read_handle, &write_handle, null, 0) != 0);
        defer _ = u.c.CloseHandle(write_handle);

        const dummy_proc = u.c.CreateEventW(null, 1, 0, null);
        try std.testing.expect(dummy_proc != null);
        const dummy_thread = u.c.CreateEventW(null, 1, 0, null);
        try std.testing.expect(dummy_thread != null);

        var child = std.process.Child.init(&.{"dummy"}, std.testing.allocator);
        child.id = @ptrCast(dummy_proc.?);
        child.thread_handle = @ptrCast(dummy_thread.?);
        child.stdout = .{ .handle = @ptrCast(read_handle.?) };

        var collector = PipeCollector{
            .file = child.stdout.?,
            .allocator = std.testing.allocator,
            .max_bytes = 1024,
        };
        var wait_ctx = WindowsChildCleanupContext{
            .child = &child,
            .stdout_stop = &collector.stop,
        };
        const RealSpawnFailContext = struct {
            wait_ctx: *WindowsChildCleanupContext,
            collector: *PipeCollector,

            fn spawnStdout(self: *@This()) anyerror!void {
                self.wait_ctx.stdout_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{self.collector});
                std.time.sleep(20 * std.time.ns_per_ms);
            }

            fn spawnStderr(_: *@This()) anyerror!void {
                return error.SystemResources;
            }

            fn terminate(self: *@This()) bool {
                return self.wait_ctx.terminate();
            }

            fn closePipes(self: *@This()) void {
                self.wait_ctx.closePipes();
            }

            fn joinPipes(self: *@This()) void {
                self.wait_ctx.joinPipes();
            }

            fn boundedWaitReap(self: *@This(), timeout: c.DWORD) c.DWORD {
                return self.wait_ctx.boundedWaitReap(timeout);
            }

            fn closeProcessHandles(self: *@This()) void {
                self.wait_ctx.closeProcessHandles();
            }
        };
        var real_ctx = RealSpawnFailContext{
            .wait_ctx = &wait_ctx,
            .collector = &collector,
        };
        try std.testing.expectError(
            error.SystemResources,
            spawnBoundedPipeReaders(
                &real_ctx,
                RealSpawnFailContext.spawnStdout,
                RealSpawnFailContext.spawnStderr,
                RealSpawnFailContext.terminate,
                RealSpawnFailContext.closePipes,
                RealSpawnFailContext.joinPipes,
                RealSpawnFailContext.boundedWaitReap,
                RealSpawnFailContext.closeProcessHandles,
            ),
        );
        try std.testing.expect(child.stdout == null);
        try std.testing.expect(wait_ctx.stdout_thread == null);
        if (collector.output.len != 0) std.testing.allocator.free(collector.output);
    }
}

test "POSIX bounded child reader spawn failure kills closes pipes joins and waits to reap" {
    const Step = enum {
        spawn_stdout,
        spawn_stderr,
        kill_sigkill,
        close_stdout,
        close_stderr,
        close_stdin,
        join_stdout,
        child_wait,
    };
    const StepLog = struct {
        steps: [12]Step = undefined,
        len: usize = 0,

        fn record(self: *@This(), step: Step) void {
            self.steps[self.len] = step;
            self.len += 1;
        }

        fn slice(self: *const @This()) []const Step {
            return self.steps[0..self.len];
        }
    };
    const MockPipe = struct {
        log: *StepLog,
        step: Step,

        fn close(self: *@This()) void {
            self.log.record(self.step);
        }
    };
    const MockThread = struct {
        log: *StepLog,

        fn join(self: *@This()) void {
            self.log.record(.join_stdout);
        }
    };
    const MockPosixChild = struct {
        log: *StepLog,
        stdout: ?MockPipe = null,
        stderr: ?MockPipe = null,
        stdin: ?MockPipe = null,
        waited: bool = false,

        fn killSigkill(self: *@This()) void {
            self.log.record(.kill_sigkill);
        }

        fn wait(self: *@This()) !void {
            self.log.record(.child_wait);
            self.waited = true;
        }
    };
    const MockCleanup = PosixChildCleanupContext(MockPosixChild, MockThread);
    const MockPosixSpawnContext = struct {
        cleanup: *MockCleanup,
        log: *StepLog,
        fail_stdout: bool = false,
        fail_stderr: bool = false,

        fn spawnStdout(self: *@This()) anyerror!void {
            self.log.record(.spawn_stdout);
            if (self.fail_stdout) return error.SystemResources;
            self.cleanup.stdout_thread = .{ .log = self.log };
        }

        fn spawnStderr(self: *@This()) anyerror!void {
            self.log.record(.spawn_stderr);
            if (self.fail_stderr) return error.SystemResources;
        }

        fn terminate(self: *@This()) bool {
            return self.cleanup.terminate();
        }

        fn closePipes(self: *@This()) void {
            self.cleanup.closePipes();
        }

        fn joinPipes(self: *@This()) void {
            self.cleanup.joinPipes();
        }

        fn boundedWaitReap(self: *@This(), timeout: c.DWORD) c.DWORD {
            return self.cleanup.boundedWaitReap(timeout);
        }

        fn closeProcessHandles(self: *@This()) void {
            self.cleanup.closeProcessHandles();
        }
    };

    // Case 1: stdout reader spawn failure kills child, closes pipes, and reaps via child.wait().
    {
        var log = StepLog{};
        var stdout_stop = std.atomic.Value(bool).init(false);
        var stderr_stop = std.atomic.Value(bool).init(false);
        var child = MockPosixChild{
            .log = &log,
            .stdout = .{ .log = &log, .step = .close_stdout },
            .stderr = .{ .log = &log, .step = .close_stderr },
            .stdin = .{ .log = &log, .step = .close_stdin },
        };
        var cleanup = MockCleanup{
            .child = &child,
            .stdout_stop = &stdout_stop,
            .stderr_stop = &stderr_stop,
        };
        var spawn_ctx = MockPosixSpawnContext{
            .cleanup = &cleanup,
            .log = &log,
            .fail_stdout = true,
        };
        try std.testing.expectError(
            error.SystemResources,
            spawnBoundedPipeReaders(
                &spawn_ctx,
                MockPosixSpawnContext.spawnStdout,
                MockPosixSpawnContext.spawnStderr,
                MockPosixSpawnContext.terminate,
                MockPosixSpawnContext.closePipes,
                MockPosixSpawnContext.joinPipes,
                MockPosixSpawnContext.boundedWaitReap,
                MockPosixSpawnContext.closeProcessHandles,
            ),
        );
        try std.testing.expect(stdout_stop.load(.acquire));
        try std.testing.expect(stderr_stop.load(.acquire));
        try std.testing.expect(child.stdout == null);
        try std.testing.expect(child.stderr == null);
        try std.testing.expect(child.stdin == null);
        try std.testing.expect(cleanup.stdout_thread == null);
        try std.testing.expect(child.waited);
        try std.testing.expectEqualSlices(
            Step,
            &.{ .spawn_stdout, .kill_sigkill, .close_stdout, .close_stderr, .close_stdin, .child_wait },
            log.slice(),
        );
    }

    // Case 2: stderr reader spawn failure kills child, closes pipes, joins stdout thread, and reaps via child.wait().
    {
        var log = StepLog{};
        var stdout_stop = std.atomic.Value(bool).init(false);
        var stderr_stop = std.atomic.Value(bool).init(false);
        var child = MockPosixChild{
            .log = &log,
            .stdout = .{ .log = &log, .step = .close_stdout },
            .stderr = .{ .log = &log, .step = .close_stderr },
            .stdin = .{ .log = &log, .step = .close_stdin },
        };
        var cleanup = MockCleanup{
            .child = &child,
            .stdout_stop = &stdout_stop,
            .stderr_stop = &stderr_stop,
        };
        var spawn_ctx = MockPosixSpawnContext{
            .cleanup = &cleanup,
            .log = &log,
            .fail_stderr = true,
        };
        try std.testing.expectError(
            error.SystemResources,
            spawnBoundedPipeReaders(
                &spawn_ctx,
                MockPosixSpawnContext.spawnStdout,
                MockPosixSpawnContext.spawnStderr,
                MockPosixSpawnContext.terminate,
                MockPosixSpawnContext.closePipes,
                MockPosixSpawnContext.joinPipes,
                MockPosixSpawnContext.boundedWaitReap,
                MockPosixSpawnContext.closeProcessHandles,
            ),
        );
        try std.testing.expect(stdout_stop.load(.acquire));
        try std.testing.expect(stderr_stop.load(.acquire));
        try std.testing.expect(child.stdout == null);
        try std.testing.expect(child.stderr == null);
        try std.testing.expect(child.stdin == null);
        try std.testing.expect(cleanup.stdout_thread == null);
        try std.testing.expect(child.waited);
        try std.testing.expectEqualSlices(
            Step,
            &.{ .spawn_stdout, .spawn_stderr, .kill_sigkill, .close_stdout, .close_stderr, .close_stdin, .join_stdout, .child_wait },
            log.slice(),
        );
    }

    if (builtin.os.tag != .windows) {
        var child = std.process.Child.init(&.{ "/bin/sleep", "60" }, std.testing.allocator);
        child.stdin_behavior = .Ignore;
        child.stdout_behavior = .Pipe;
        child.stderr_behavior = .Pipe;
        try child.spawn();
        const pid = child.id;

        var stdout_collector = PipeCollector{
            .file = child.stdout.?,
            .allocator = std.testing.allocator,
            .max_bytes = 1024,
        };
        var stderr_collector = PipeCollector{
            .file = child.stderr.?,
            .allocator = std.testing.allocator,
            .max_bytes = 1024,
        };
        const RealPosixCleanup = PosixChildCleanupContext(std.process.Child, std.Thread);
        var wait_ctx = RealPosixCleanup{
            .child = &child,
            .stdout_stop = &stdout_collector.stop,
            .stderr_stop = &stderr_collector.stop,
        };
        const RealPosixSpawnFail = struct {
            wait_ctx: *RealPosixCleanup,
            stdout_collector: *PipeCollector,

            fn spawnStdout(self: *@This()) anyerror!void {
                self.wait_ctx.stdout_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{self.stdout_collector});
                std.time.sleep(20 * std.time.ns_per_ms);
            }

            fn spawnStderr(_: *@This()) anyerror!void {
                return error.SystemResources;
            }

            fn terminate(self: *@This()) bool {
                return self.wait_ctx.terminate();
            }

            fn closePipes(self: *@This()) void {
                self.wait_ctx.closePipes();
            }

            fn joinPipes(self: *@This()) void {
                self.wait_ctx.joinPipes();
            }

            fn boundedWaitReap(self: *@This(), timeout: c.DWORD) c.DWORD {
                return self.wait_ctx.boundedWaitReap(timeout);
            }

            fn closeProcessHandles(self: *@This()) void {
                self.wait_ctx.closeProcessHandles();
            }
        };
        var real_ctx = RealPosixSpawnFail{
            .wait_ctx = &wait_ctx,
            .stdout_collector = &stdout_collector,
        };
        try std.testing.expectError(
            error.SystemResources,
            spawnBoundedPipeReaders(
                &real_ctx,
                RealPosixSpawnFail.spawnStdout,
                RealPosixSpawnFail.spawnStderr,
                RealPosixSpawnFail.terminate,
                RealPosixSpawnFail.closePipes,
                RealPosixSpawnFail.joinPipes,
                RealPosixSpawnFail.boundedWaitReap,
                RealPosixSpawnFail.closeProcessHandles,
            ),
        );
        try std.testing.expect(child.stdout == null);
        try std.testing.expect(child.stderr == null);
        try std.testing.expect(wait_ctx.stdout_thread == null);
        try std.testing.expectError(error.ProcessNotFound, std.posix.kill(pid, 0));
        if (stdout_collector.output.len != 0) std.testing.allocator.free(stdout_collector.output);
        if (stderr_collector.output.len != 0) std.testing.allocator.free(stderr_collector.output);
    }
}

test "POSIX bounded child wait enforces timeout terminates and reaps" {
    const Step = enum {
        poll,
        sleep,
        kill_sigkill,
        close_stdout,
        close_stderr,
        close_stdin,
        join_stdout,
        join_stderr,
        child_wait,
    };
    const StepLog = struct {
        items: [32]Step = undefined,
        len: usize = 0,

        fn record(self: *@This(), step: Step) void {
            if (self.len < self.items.len) {
                self.items[self.len] = step;
                self.len += 1;
            }
        }

        fn slice(self: *const @This()) []const Step {
            return self.items[0..self.len];
        }
    };
    const MockPipe = struct {
        log: *StepLog,
        step: Step,

        fn close(self: *@This()) void {
            self.log.record(self.step);
        }
    };
    const MockThread = struct {
        log: *StepLog,
        step: Step,

        fn join(self: *@This()) void {
            self.log.record(self.step);
        }
    };
    const MockPosixChild = struct {
        log: *StepLog,
        stdout: ?MockPipe = null,
        stderr: ?MockPipe = null,
        stdin: ?MockPipe = null,
        polls_before_exit: ?usize = null,
        fail_poll: bool = false,
        poll_count: usize = 0,
        waited: bool = false,

        fn pollNoHang(self: *@This()) PosixChildPollResult {
            self.log.record(.poll);
            self.poll_count += 1;
            if (self.fail_poll) return .wait_failed;
            if (self.polls_before_exit) |target| {
                if (self.poll_count >= target) return .{ .exited = .{ .Exited = 0 } };
            }
            return .running;
        }

        fn killSigkill(self: *@This()) void {
            self.log.record(.kill_sigkill);
        }

        fn wait(self: *@This()) !void {
            self.log.record(.child_wait);
            self.waited = true;
        }
    };
    const MockCleanup = PosixChildCleanupContext(MockPosixChild, MockThread);
    const MockWaitContext = struct {
        cleanup: *MockCleanup,
        log: *StepLog,
        now_ms: i64 = 1000,
        sleeps_before_pipes_done: ?usize = null,
        sleep_count: usize = 0,
        stdout_done_flag: ?*std.atomic.Value(bool) = null,
        stderr_done_flag: ?*std.atomic.Value(bool) = null,

        fn pollNoHang(self: *@This()) PosixChildPollResult {
            return self.cleanup.pollNoHang();
        }

        fn pipesFinished(self: *@This()) bool {
            return self.cleanup.pipesFinished();
        }

        fn nowMs(self: *@This()) i64 {
            return self.now_ms;
        }

        fn sleepMs(self: *@This(), ms: u32) void {
            self.log.record(.sleep);
            self.now_ms += @intCast(ms);
            self.sleep_count += 1;
            if (self.sleeps_before_pipes_done) |target| {
                if (self.sleep_count >= target) {
                    if (self.stdout_done_flag) |done| done.store(true, .release);
                    if (self.stderr_done_flag) |done| done.store(true, .release);
                }
            }
        }

        fn terminate(self: *@This()) bool {
            return self.cleanup.terminate();
        }

        fn closePipes(self: *@This()) void {
            self.cleanup.closePipes();
        }

        fn joinPipes(self: *@This()) void {
            self.cleanup.joinPipes();
        }

        fn boundedWaitReap(self: *@This(), timeout: c.DWORD) c.DWORD {
            return self.cleanup.boundedWaitReap(timeout);
        }

        fn closeProcessHandles(self: *@This()) void {
            self.cleanup.closeProcessHandles();
        }
    };

    // Case 1: child exits before timeout and readers finish -> joins pipes and returns term without killing or re-reaping.
    {
        var log = StepLog{};
        var stdout_stop = std.atomic.Value(bool).init(false);
        var stderr_stop = std.atomic.Value(bool).init(false);
        var stdout_done = std.atomic.Value(bool).init(true);
        var stderr_done = std.atomic.Value(bool).init(true);
        var child = MockPosixChild{
            .log = &log,
            .stdout = .{ .log = &log, .step = .close_stdout },
            .stderr = .{ .log = &log, .step = .close_stderr },
            .stdin = .{ .log = &log, .step = .close_stdin },
            .polls_before_exit = 2,
        };
        var cleanup = MockCleanup{
            .child = &child,
            .stdout_stop = &stdout_stop,
            .stderr_stop = &stderr_stop,
            .stdout_done = &stdout_done,
            .stderr_done = &stderr_done,
            .stdout_thread = .{ .log = &log, .step = .join_stdout },
            .stderr_thread = .{ .log = &log, .step = .join_stderr },
        };
        var ctx = MockWaitContext{ .cleanup = &cleanup, .log = &log };
        const term = try awaitPosixChildOutcome(
            50,
            &ctx,
            MockWaitContext.pollNoHang,
            MockWaitContext.pipesFinished,
            MockWaitContext.nowMs,
            MockWaitContext.sleepMs,
            MockWaitContext.terminate,
            MockWaitContext.closePipes,
            MockWaitContext.joinPipes,
            MockWaitContext.boundedWaitReap,
            MockWaitContext.closeProcessHandles,
        );
        try std.testing.expectEqual(std.process.Child.Term{ .Exited = 0 }, term);
        try std.testing.expect(!stdout_stop.load(.acquire));
        try std.testing.expect(!stderr_stop.load(.acquire));
        try std.testing.expect(!child.waited);
        try std.testing.expectEqualSlices(
            Step,
            &.{ .poll, .sleep, .poll, .join_stdout, .join_stderr },
            log.slice(),
        );
    }

    // Case 2: child exceeds timeout -> kills with SIGKILL, closes pipes, joins readers, reaps, returns ChildTimedOut.
    {
        var log = StepLog{};
        var stdout_stop = std.atomic.Value(bool).init(false);
        var stderr_stop = std.atomic.Value(bool).init(false);
        var child = MockPosixChild{
            .log = &log,
            .stdout = .{ .log = &log, .step = .close_stdout },
            .stderr = .{ .log = &log, .step = .close_stderr },
            .stdin = .{ .log = &log, .step = .close_stdin },
        };
        var cleanup = MockCleanup{
            .child = &child,
            .stdout_stop = &stdout_stop,
            .stderr_stop = &stderr_stop,
            .stdout_thread = .{ .log = &log, .step = .join_stdout },
            .stderr_thread = .{ .log = &log, .step = .join_stderr },
        };
        var ctx = MockWaitContext{ .cleanup = &cleanup, .log = &log };
        try std.testing.expectError(
            error.ChildTimedOut,
            awaitPosixChildOutcome(
                25,
                &ctx,
                MockWaitContext.pollNoHang,
                MockWaitContext.pipesFinished,
                MockWaitContext.nowMs,
                MockWaitContext.sleepMs,
                MockWaitContext.terminate,
                MockWaitContext.closePipes,
                MockWaitContext.joinPipes,
                MockWaitContext.boundedWaitReap,
                MockWaitContext.closeProcessHandles,
            ),
        );
        try std.testing.expect(stdout_stop.load(.acquire));
        try std.testing.expect(stderr_stop.load(.acquire));
        try std.testing.expect(child.stdout == null);
        try std.testing.expect(child.stderr == null);
        try std.testing.expect(child.stdin == null);
        try std.testing.expect(cleanup.stdout_thread == null);
        try std.testing.expect(cleanup.stderr_thread == null);
        try std.testing.expect(child.waited);
        try std.testing.expectEqual(@as(i64, 1025), ctx.now_ms);
        try std.testing.expectEqualSlices(
            Step,
            &.{
                .poll,
                .sleep,
                .poll,
                .sleep,
                .poll,
                .sleep,
                .poll,
                .kill_sigkill,
                .close_stdout,
                .close_stderr,
                .close_stdin,
                .join_stdout,
                .join_stderr,
                .child_wait,
            },
            log.slice(),
        );
    }

    // Case 3: waitpid failure -> kills, closes pipes, joins readers, reaps, returns ChildWaitFailed.
    {
        var log = StepLog{};
        var stdout_stop = std.atomic.Value(bool).init(false);
        var stderr_stop = std.atomic.Value(bool).init(false);
        var child = MockPosixChild{
            .log = &log,
            .stdout = .{ .log = &log, .step = .close_stdout },
            .stderr = .{ .log = &log, .step = .close_stderr },
            .stdin = .{ .log = &log, .step = .close_stdin },
            .fail_poll = true,
        };
        var cleanup = MockCleanup{
            .child = &child,
            .stdout_stop = &stdout_stop,
            .stderr_stop = &stderr_stop,
            .stdout_thread = .{ .log = &log, .step = .join_stdout },
            .stderr_thread = .{ .log = &log, .step = .join_stderr },
        };
        var ctx = MockWaitContext{ .cleanup = &cleanup, .log = &log };
        try std.testing.expectError(
            error.ChildWaitFailed,
            awaitPosixChildOutcome(
                50,
                &ctx,
                MockWaitContext.pollNoHang,
                MockWaitContext.pipesFinished,
                MockWaitContext.nowMs,
                MockWaitContext.sleepMs,
                MockWaitContext.terminate,
                MockWaitContext.closePipes,
                MockWaitContext.joinPipes,
                MockWaitContext.boundedWaitReap,
                MockWaitContext.closeProcessHandles,
            ),
        );
        try std.testing.expect(child.waited);
        try std.testing.expectEqualSlices(
            Step,
            &.{
                .poll,
                .kill_sigkill,
                .close_stdout,
                .close_stderr,
                .close_stdin,
                .join_stdout,
                .join_stderr,
                .child_wait,
            },
            log.slice(),
        );
    }

    // Case 4: child exits first, but descendant keeps stdout pipe open past deadline ->
    // bounded reader wait expires, kills process group, stops/closes pipes, joins, reaps, returns ChildTimedOut.
    {
        var log = StepLog{};
        var stdout_stop = std.atomic.Value(bool).init(false);
        var stderr_stop = std.atomic.Value(bool).init(false);
        var stdout_done = std.atomic.Value(bool).init(false);
        var stderr_done = std.atomic.Value(bool).init(true);
        var child = MockPosixChild{
            .log = &log,
            .stdout = .{ .log = &log, .step = .close_stdout },
            .stderr = .{ .log = &log, .step = .close_stderr },
            .stdin = .{ .log = &log, .step = .close_stdin },
            .polls_before_exit = 1,
        };
        var cleanup = MockCleanup{
            .child = &child,
            .process_group_leader = true,
            .stdout_stop = &stdout_stop,
            .stderr_stop = &stderr_stop,
            .stdout_done = &stdout_done,
            .stderr_done = &stderr_done,
            .stdout_thread = .{ .log = &log, .step = .join_stdout },
            .stderr_thread = .{ .log = &log, .step = .join_stderr },
        };
        var ctx = MockWaitContext{ .cleanup = &cleanup, .log = &log };
        try std.testing.expectError(
            error.ChildTimedOut,
            awaitPosixChildOutcome(
                25,
                &ctx,
                MockWaitContext.pollNoHang,
                MockWaitContext.pipesFinished,
                MockWaitContext.nowMs,
                MockWaitContext.sleepMs,
                MockWaitContext.terminate,
                MockWaitContext.closePipes,
                MockWaitContext.joinPipes,
                MockWaitContext.boundedWaitReap,
                MockWaitContext.closeProcessHandles,
            ),
        );
        try std.testing.expect(stdout_stop.load(.acquire));
        try std.testing.expect(stderr_stop.load(.acquire));
        try std.testing.expect(child.stdout == null);
        try std.testing.expect(child.stderr == null);
        try std.testing.expect(child.stdin == null);
        try std.testing.expect(cleanup.stdout_thread == null);
        try std.testing.expect(cleanup.stderr_thread == null);
        try std.testing.expect(child.waited);
        try std.testing.expectEqual(@as(i64, 1025), ctx.now_ms);
        try std.testing.expectEqualSlices(
            Step,
            &.{
                .poll,
                .sleep,
                .sleep,
                .sleep,
                .kill_sigkill,
                .close_stdout,
                .close_stderr,
                .close_stdin,
                .join_stdout,
                .join_stderr,
                .child_wait,
            },
            log.slice(),
        );
    }

    // Case 5: child exits first and readers finish draining before deadline -> returns term without killing.
    {
        var log = StepLog{};
        var stdout_stop = std.atomic.Value(bool).init(false);
        var stderr_stop = std.atomic.Value(bool).init(false);
        var stdout_done = std.atomic.Value(bool).init(false);
        var stderr_done = std.atomic.Value(bool).init(false);
        var child = MockPosixChild{
            .log = &log,
            .stdout = .{ .log = &log, .step = .close_stdout },
            .stderr = .{ .log = &log, .step = .close_stderr },
            .stdin = .{ .log = &log, .step = .close_stdin },
            .polls_before_exit = 1,
        };
        var cleanup = MockCleanup{
            .child = &child,
            .process_group_leader = true,
            .stdout_stop = &stdout_stop,
            .stderr_stop = &stderr_stop,
            .stdout_done = &stdout_done,
            .stderr_done = &stderr_done,
            .stdout_thread = .{ .log = &log, .step = .join_stdout },
            .stderr_thread = .{ .log = &log, .step = .join_stderr },
        };
        var ctx = MockWaitContext{
            .cleanup = &cleanup,
            .log = &log,
            .sleeps_before_pipes_done = 1,
            .stdout_done_flag = &stdout_done,
            .stderr_done_flag = &stderr_done,
        };
        const term = try awaitPosixChildOutcome(
            50,
            &ctx,
            MockWaitContext.pollNoHang,
            MockWaitContext.pipesFinished,
            MockWaitContext.nowMs,
            MockWaitContext.sleepMs,
            MockWaitContext.terminate,
            MockWaitContext.closePipes,
            MockWaitContext.joinPipes,
            MockWaitContext.boundedWaitReap,
            MockWaitContext.closeProcessHandles,
        );
        try std.testing.expectEqual(std.process.Child.Term{ .Exited = 0 }, term);
        try std.testing.expect(!stdout_stop.load(.acquire));
        try std.testing.expect(!stderr_stop.load(.acquire));
        try std.testing.expect(!child.waited);
        try std.testing.expectEqualSlices(
            Step,
            &.{ .poll, .sleep, .join_stdout, .join_stderr },
            log.slice(),
        );
    }

    if (builtin.os.tag != .windows) {
        // Real POSIX child timeout through runChildBounded returns ChildTimedOut promptly.
        const start_ms = monotonicNowMs();
        try std.testing.expectError(
            error.ChildTimedOut,
            runChildBounded(std.testing.allocator, &.{ "/bin/sleep", "60" }, 4096, 100),
        );
        const elapsed_ms = monotonicNowMs() - start_ms;
        try std.testing.expect(elapsed_ms < 5_000);

        // Real POSIX child-exits-first with same-group descendant holding stdout/stderr pipe open:
        // wrapper exits immediately while `/bin/sleep 30` keeps pipes open; runChildBounded must
        // enforce bounded reader shutdown, kill the process group, and return ChildTimedOut promptly.
        {
            const pg_start_ms = monotonicNowMs();
            try std.testing.expectError(
                error.ChildTimedOut,
                runChildBounded(
                    std.testing.allocator,
                    &.{ "/bin/sh", "-c", "/bin/sleep 30 & exit 0" },
                    4096,
                    150,
                ),
            );
            const pg_elapsed_ms = monotonicNowMs() - pg_start_ms;
            try std.testing.expect(pg_elapsed_ms < 5_000);
        }

        // Verify process-group SIGKILL actually terminates same-group grandchild holding pipes open.
        {
            var child = try spawnPosixChildInNewProcessGroup(
                std.testing.allocator,
                &.{ "/bin/sh", "-c", "/bin/sleep 30 & exit 0" },
            );
            const pgid = child.id;

            var stdout_collector = PipeCollector{
                .file = child.stdout.?,
                .allocator = std.testing.allocator,
                .max_bytes = 1024,
            };
            var stderr_collector = PipeCollector{
                .file = child.stderr.?,
                .allocator = std.testing.allocator,
                .max_bytes = 1024,
            };
            const RealPosixCleanup = PosixChildCleanupContext(std.process.Child, std.Thread);
            var wait_ctx = RealPosixCleanup{
                .child = &child,
                .process_group_leader = true,
                .stdout_stop = &stdout_collector.stop,
                .stderr_stop = &stderr_collector.stop,
                .stdout_done = &stdout_collector.finished,
                .stderr_done = &stderr_collector.finished,
            };
            wait_ctx.stdout_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{&stdout_collector});
            wait_ctx.stderr_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{&stderr_collector});

            const pg_start_ms = monotonicNowMs();
            try std.testing.expectError(
                error.ChildTimedOut,
                awaitPosixChildOutcome(
                    150,
                    &wait_ctx,
                    RealPosixCleanup.pollNoHang,
                    RealPosixCleanup.pipesFinished,
                    RealPosixCleanup.nowMs,
                    RealPosixCleanup.sleepMs,
                    RealPosixCleanup.terminate,
                    RealPosixCleanup.closePipes,
                    RealPosixCleanup.joinPipes,
                    RealPosixCleanup.boundedWaitReap,
                    RealPosixCleanup.closeProcessHandles,
                ),
            );
            const pg_elapsed_ms = monotonicNowMs() - pg_start_ms;
            try std.testing.expect(pg_elapsed_ms < 5_000);
            try std.testing.expect(child.stdout == null);
            try std.testing.expect(child.stderr == null);
            try std.testing.expect(wait_ctx.stdout_thread == null);
            try std.testing.expect(wait_ctx.stderr_thread == null);

            // Wait briefly for kernel teardown of the SIGKILL'd grandchild in -pgid.
            var pgrp_gone = false;
            var attempt: usize = 0;
            while (attempt < 50) : (attempt += 1) {
                if (std.posix.kill(-pgid, 0)) |_| {
                    std.time.sleep(20 * std.time.ns_per_ms);
                } else |err| {
                    if (err == error.ProcessNotFound) {
                        pgrp_gone = true;
                        break;
                    }
                    return err;
                }
            }
            try std.testing.expect(pgrp_gone);
            if (stdout_collector.output.len != 0) std.testing.allocator.free(stdout_collector.output);
            if (stderr_collector.output.len != 0) std.testing.allocator.free(stderr_collector.output);
        }

        // Real POSIX child completing before timeout returns exit status and captured output.
        const ok_res = try runChildBounded(
            std.testing.allocator,
            &.{ "/bin/sh", "-c", "printf 'ok-out'; printf 'ok-err' >&2" },
            4096,
            5_000,
        );
        defer std.testing.allocator.free(ok_res.stdout);
        defer std.testing.allocator.free(ok_res.stderr);
        try std.testing.expectEqual(std.process.Child.Term{ .Exited = 0 }, ok_res.term);
        try std.testing.expectEqualStrings("ok-out", ok_res.stdout);
        try std.testing.expectEqualStrings("ok-err", ok_res.stderr);

        // Real POSIX child timed out via awaitPosixChildOutcome is killed and reaped (no zombie).
        var child = std.process.Child.init(&.{ "/bin/sleep", "60" }, std.testing.allocator);
        child.stdin_behavior = .Ignore;
        child.stdout_behavior = .Pipe;
        child.stderr_behavior = .Pipe;
        try child.spawn();
        const pid = child.id;

        var stdout_collector = PipeCollector{
            .file = child.stdout.?,
            .allocator = std.testing.allocator,
            .max_bytes = 1024,
        };
        var stderr_collector = PipeCollector{
            .file = child.stderr.?,
            .allocator = std.testing.allocator,
            .max_bytes = 1024,
        };
        const RealPosixCleanup = PosixChildCleanupContext(std.process.Child, std.Thread);
        var wait_ctx = RealPosixCleanup{
            .child = &child,
            .stdout_stop = &stdout_collector.stop,
            .stderr_stop = &stderr_collector.stop,
            .stdout_done = &stdout_collector.finished,
            .stderr_done = &stderr_collector.finished,
        };
        wait_ctx.stdout_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{&stdout_collector});
        wait_ctx.stderr_thread = try std.Thread.spawn(.{}, PipeCollector.run, .{&stderr_collector});
        try std.testing.expectError(
            error.ChildTimedOut,
            awaitPosixChildOutcome(
                100,
                &wait_ctx,
                RealPosixCleanup.pollNoHang,
                RealPosixCleanup.pipesFinished,
                RealPosixCleanup.nowMs,
                RealPosixCleanup.sleepMs,
                RealPosixCleanup.terminate,
                RealPosixCleanup.closePipes,
                RealPosixCleanup.joinPipes,
                RealPosixCleanup.boundedWaitReap,
                RealPosixCleanup.closeProcessHandles,
            ),
        );
        try std.testing.expect(child.stdout == null);
        try std.testing.expect(child.stderr == null);
        try std.testing.expect(wait_ctx.stdout_thread == null);
        try std.testing.expect(wait_ctx.stderr_thread == null);
        try std.testing.expectError(error.ProcessNotFound, std.posix.kill(pid, 0));
        if (stdout_collector.output.len != 0) std.testing.allocator.free(stdout_collector.output);
        if (stderr_collector.output.len != 0) std.testing.allocator.free(stderr_collector.output);
    }
}

test "SOFA library manifest and entry revisions stay synchronized across multi-library mutations" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(u.a, ".");
    defer u.a.free(home);
    const path = try u.join(&.{ home, "sofa-libraries.json" });
    defer u.a.free(path);

    const rev1 = try upsertLibrary(path, "{\"id\":\"lib-a\",\"name\":\"Alpha\",\"enabled\":true,\"results\":[]}");
    try std.testing.expectEqual(@as(u64, 1), rev1);
    const rev2 = try upsertLibrary(path, "{\"id\":\"lib-b\",\"name\":\"Beta\",\"enabled\":true,\"results\":[]}");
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
