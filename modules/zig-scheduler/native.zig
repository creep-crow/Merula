// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const binaural = @import("binaural.zig");
const signal_levels = @import("signal_levels.zig");
const std = @import("std");
const u = @import("common.zig");
const module_guard = @import("module_guard.zig");
const profile_refresh = @import("profile_refresh.zig");
const a = u.a;
const c = u.c;
pub const default_render_bridge = "build/nsp-product/runtime/release/nsp_croksor.dll";
pub const hook_status_timeout_ms: c.DWORD = 5000;
/// Capture layout resolved from a build profile. The runtime never derives these
/// values itself: it consumes a profile and refuses when none is usable.
const Profile = struct {
    symbolKey: []const u8 = "",
    capture: Capture = .{},
    const Capture = struct {
        entryRva: u32 = 0,
        prologue: []const u8 = "",
        vtableRva: []const u64 = &.{},
        blockSearchStart: i32 = -1536,
        blockSearchEnd: i32 = -1280,
        blockSearchStep: u32 = 8,
        maxBufferIndex: u32 = 1,
        flagOffset: u32 = 0,
        countOffset: u32 = 0,
        indexOffset: u32 = 0,
        descPtrOffset: u32 = 0,
        descPropSizeOffset: u32 = 12,
        descStrideOffset: u32 = 20,
        propsBase: u32 = 0,
        pcmBase: u32 = 0,
        propStride: u32 = 24,
        frameCountOffset: u32 = 4,
    };
};
fn applyProfileBytes(cfg: *c.HookConfig, bytes: []const u8) !void {
    var parsed = try std.json.parseFromSlice(Profile, a, bytes, .{ .ignore_unknown_fields = true });
    defer parsed.deinit();
    const cap = parsed.value.capture;
    if (cap.entryRva == 0 or cap.prologue.len == 0 or cap.prologue.len % 2 != 0 or cap.prologue.len > 64) return error.BadProfile;
    const proLen = cap.prologue.len / 2;
    _ = try std.fmt.hexToBytes(cfg.layout.prologue[0..proLen], cap.prologue);
    if (parsed.value.symbolKey.len == 0 or parsed.value.symbolKey.len >= cfg.layout.symbolKey.len) return error.BadProfile;
    @memset(cfg.layout.symbolKey[0..], 0);
    @memcpy(cfg.layout.symbolKey[0..parsed.value.symbolKey.len], parsed.value.symbolKey);
    cfg.layout.version = c.NSP_LAYOUT_VERSION;
    cfg.layout.entryRva = cap.entryRva;
    cfg.layout.prologueSize = @intCast(proLen);
    cfg.layout.vtableCount = @intCast(@min(cap.vtableRva.len, c.NSP_LAYOUT_VTABLES));
    for (cap.vtableRva[0..cfg.layout.vtableCount], 0..) |value, i| cfg.layout.vtableRva[i] = value;
    cfg.layout.blockSearchStart = cap.blockSearchStart;
    cfg.layout.blockSearchEnd = cap.blockSearchEnd;
    cfg.layout.blockSearchStep = cap.blockSearchStep;
    cfg.layout.maxBufferIndex = cap.maxBufferIndex;
    cfg.layout.flagOffset = cap.flagOffset;
    cfg.layout.countOffset = cap.countOffset;
    cfg.layout.indexOffset = cap.indexOffset;
    cfg.layout.descPtrOffset = cap.descPtrOffset;
    cfg.layout.descPropSizeOffset = cap.descPropSizeOffset;
    cfg.layout.descStrideOffset = cap.descStrideOffset;
    cfg.layout.propsBase = cap.propsBase;
    cfg.layout.pcmBase = cap.pcmBase;
    cfg.layout.propStride = cap.propStride;
    cfg.layout.frameCountOffset = cap.frameCountOffset;
}
fn applyProfile(cfg: *c.HookConfig, path: []const u8) !void {
    const bytes = try u.read(path);
    defer a.free(bytes);
    try applyProfileBytes(cfg, bytes);
}
const ProfileCache = struct {
    pub const default_recheck_interval_ms: u64 = 1000;

    mutex: std.Thread.Mutex = .{},
    path: ?[]u8 = null,
    stamp: ?u.FileStamp = null,
    content_hash: [32]u8 = [_]u8{0} ** 32,
    last_checked_ms: u64 = 0,
    recheck_interval_ms: u64 = default_recheck_interval_ms,
    layout: c.NspCaptureLayout = std.mem.zeroes(c.NspCaptureLayout),
    valid: bool = false,
    loads: usize = 0,

    fn clearLocked(self: *ProfileCache) void {
        if (self.path) |p| a.free(p);
        self.path = null;
        self.stamp = null;
        self.content_hash = [_]u8{0} ** 32;
        self.last_checked_ms = 0;
        self.layout = std.mem.zeroes(c.NspCaptureLayout);
        self.valid = false;
    }

    fn invalidate(self: *ProfileCache) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        self.clearLocked();
    }

    fn apply(self: *ProfileCache, cfg: *c.HookConfig, path: []const u8) !void {
        return self.applyAt(cfg, path, c.GetTickCount64());
    }

    fn applyAt(self: *ProfileCache, cfg: *c.HookConfig, path: []const u8, now_ms: u64) !void {
        self.mutex.lock();
        defer self.mutex.unlock();
        const file = std.fs.cwd().openFile(path, .{}) catch |err| {
            self.clearLocked();
            return err;
        };
        defer file.close();
        const stat = file.stat() catch |err| {
            self.clearLocked();
            return err;
        };
        const current_stamp = u.FileStamp{
            .inode = stat.inode,
            .mtime = stat.mtime,
            .ctime = stat.ctime,
            .size = stat.size,
        };
        const path_matches = if (self.path) |cached_path| std.mem.eql(u8, cached_path, path) else false;
        const stamp_matches = if (self.stamp) |cached_stamp| cached_stamp.eql(current_stamp) else false;
        const within_recheck = now_ms >= self.last_checked_ms and (now_ms - self.last_checked_ms) < self.recheck_interval_ms;
        if (self.valid and path_matches and stamp_matches and within_recheck) {
            cfg.layout = self.layout;
            return;
        }
        const bytes = file.readToEndAlloc(a, 8 * 1024 * 1024) catch |err| {
            self.clearLocked();
            return err;
        };
        defer a.free(bytes);
        var digest: [32]u8 = undefined;
        std.crypto.hash.sha2.Sha256.hash(bytes, &digest, .{});
        if (self.valid and path_matches and std.mem.eql(u8, &self.content_hash, &digest)) {
            self.stamp = current_stamp;
            self.last_checked_ms = now_ms;
            cfg.layout = self.layout;
            return;
        }
        var parsed_cfg = std.mem.zeroes(c.HookConfig);
        applyProfileBytes(&parsed_cfg, bytes) catch |err| {
            self.clearLocked();
            return err;
        };
        const dup_path = try a.dupe(u8, path);
        self.clearLocked();
        self.path = dup_path;
        self.stamp = current_stamp;
        self.content_hash = digest;
        self.last_checked_ms = now_ms;
        self.layout = parsed_cfg.layout;
        self.valid = true;
        self.loads += 1;
        cfg.layout = self.layout;
    }
};
var profile_cache = ProfileCache{};
pub fn resetProfileCacheForTests() void {
    profile_cache.invalidate();
}
const RemoteStatusFlight = struct {
    const Orphan = struct {
        pid: u32,
        target_created: u64,
        process: c.HANDLE,
        thread: c.HANDLE,
        remote: ?*anyopaque,
    };
    const WaitFn = *const fn (c.HANDLE, c.DWORD, ?*anyopaque) c.DWORD;
    const FreeFn = *const fn (c.HANDLE, ?*anyopaque, ?*anyopaque) void;
    const CloseFn = *const fn (c.HANDLE, ?*anyopaque) void;

    mutex: std.Thread.Mutex = .{},
    in_flight: bool = false,
    orphaned: ?Orphan = null,
    wait_fn: WaitFn = defaultWait,
    free_fn: FreeFn = defaultFree,
    close_fn: CloseFn = defaultClose,
    ctx: ?*anyopaque = null,

    fn defaultWait(handle: c.HANDLE, timeout_ms: c.DWORD, _: ?*anyopaque) c.DWORD {
        return c.WaitForSingleObject(handle, timeout_ms);
    }
    fn defaultFree(process: c.HANDLE, remote: ?*anyopaque, _: ?*anyopaque) void {
        if (remote) |ptr| {
            _ = c.VirtualFreeEx(process, ptr, 0, c.MEM_RELEASE);
        }
    }
    fn defaultClose(handle: c.HANDLE, _: ?*anyopaque) void {
        _ = c.CloseHandle(handle);
    }

    const Guard = struct {
        tracker: *RemoteStatusFlight,
        active: bool = true,

        fn release(self: *Guard) void {
            if (!self.active) return;
            self.active = false;
            self.tracker.mutex.lock();
            self.tracker.in_flight = false;
            self.tracker.mutex.unlock();
        }

        fn handoffOrphan(self: *Guard, pid: u32, target_created: u64, process: c.HANDLE, thread: c.HANDLE, remote: ?*anyopaque) void {
            self.active = false;
            self.tracker.mutex.lock();
            self.tracker.orphaned = .{
                .pid = pid,
                .target_created = target_created,
                .process = process,
                .thread = thread,
                .remote = remote,
            };
            self.tracker.in_flight = false;
            self.tracker.mutex.unlock();
        }
    };

    fn begin(self: *RemoteStatusFlight) !Guard {
        self.mutex.lock();
        defer self.mutex.unlock();
        if (self.in_flight) return error.RemoteCallInFlight;
        if (self.orphaned) |orphan| {
            if (self.wait_fn(orphan.thread, 0, self.ctx) == c.WAIT_OBJECT_0) {
                self.free_fn(orphan.process, orphan.remote, self.ctx);
                self.close_fn(orphan.thread, self.ctx);
                self.close_fn(orphan.process, self.ctx);
                self.orphaned = null;
            } else if (self.wait_fn(orphan.process, 0, self.ctx) == c.WAIT_OBJECT_0) {
                self.close_fn(orphan.thread, self.ctx);
                self.close_fn(orphan.process, self.ctx);
                self.orphaned = null;
            } else {
                return error.RemoteCallInFlight;
            }
        }
        self.in_flight = true;
        return .{ .tracker = self };
    }
};
var remote_status_flight = RemoteStatusFlight{};
test "the native host rejects a cached profile with an empty prologue" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const profile_json =
        \\{"symbolKey":"882DC2C4101A0C7A6008528B0BB73AED1","capture":{"entryRva":203056,"vtableRva":[652536],"prologue":""}}
    ;
    try tmp.dir.writeFile(.{ .sub_path = "profile.json", .data = profile_json });
    const path = try tmp.dir.realpathAlloc(std.testing.allocator, "profile.json");
    defer std.testing.allocator.free(path);
    var config = std.mem.zeroes(c.HookConfig);
    try std.testing.expectError(error.BadProfile, applyProfile(&config, path));
    try std.testing.expectEqual(@as(u32, 0), config.layout.version);
}
test "ProfileCache parses unchanged profile once, reloads on change, and fails closed on invalidation" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const valid_profile_1 =
        \\{"symbolKey":"882DC2C4101A0C7A6008528B0BB73AED1","capture":{"entryRva":203056,"vtableRva":[652536],"prologue":"48895C2408"}}
    ;
    const valid_profile_2 =
        \\{"symbolKey":"882DC2C4101A0C7A6008528B0BB73AED2","capture":{"entryRva":2048001,"vtableRva":[652536,652600],"prologue":"48895C2410"}}
    ;
    const invalid_profile =
        \\{"symbolKey":"882DC2C4101A0C7A6008528B0BB73AED1","capture":{"entryRva":203056,"vtableRva":[652536],"prologue":""}}
    ;
    try tmp.dir.writeFile(.{ .sub_path = "profile.json", .data = valid_profile_1 });
    const path = try tmp.dir.realpathAlloc(std.testing.allocator, "profile.json");
    defer std.testing.allocator.free(path);

    var cache = ProfileCache{};
    defer cache.invalidate();

    var cfg1 = std.mem.zeroes(c.HookConfig);
    try cache.apply(&cfg1, path);
    try std.testing.expectEqual(@as(usize, 1), cache.loads);
    try std.testing.expectEqual(@as(u32, c.NSP_LAYOUT_VERSION), cfg1.layout.version);
    try std.testing.expectEqual(@as(u32, 203056), cfg1.layout.entryRva);

    // Repeated calls against unchanged file reuse cached layout without re-parsing.
    var cfg2 = std.mem.zeroes(c.HookConfig);
    try cache.apply(&cfg2, path);
    try std.testing.expectEqual(@as(usize, 1), cache.loads);
    try std.testing.expectEqual(@as(u32, 203056), cfg2.layout.entryRva);

    // Updating the file with same-length in-place overwrite is caught after recheck interval via SHA-256 hash.
    const valid_profile_1_same_len =
        \\{"symbolKey":"882DC2C4101A0C7A6008528B0BB73AED9","capture":{"entryRva":203099,"vtableRva":[652536],"prologue":"48895C2408"}}
    ;
    try std.testing.expectEqual(valid_profile_1.len, valid_profile_1_same_len.len);
    try tmp.dir.writeFile(.{ .sub_path = "profile.json", .data = valid_profile_1_same_len });
    var cfg2_recheck = std.mem.zeroes(c.HookConfig);
    try cache.applyAt(&cfg2_recheck, path, cache.last_checked_ms + ProfileCache.default_recheck_interval_ms + 1);
    try std.testing.expectEqual(@as(usize, 2), cache.loads);
    try std.testing.expectEqual(@as(u32, 203099), cfg2_recheck.layout.entryRva);

    // Updating the file triggers a reload.
    try tmp.dir.writeFile(.{ .sub_path = "profile.json", .data = valid_profile_2 });
    var cfg3 = std.mem.zeroes(c.HookConfig);
    try cache.apply(&cfg3, path);
    try std.testing.expectEqual(@as(usize, 3), cache.loads);
    try std.testing.expectEqual(@as(u32, 2048001), cfg3.layout.entryRva);
    try std.testing.expectEqual(@as(u32, 2), cfg3.layout.vtableCount);

    // Malformed replacement clears the cache and leaves layout zeroed.
    try tmp.dir.writeFile(.{ .sub_path = "profile.json", .data = invalid_profile });
    var cfg4 = std.mem.zeroes(c.HookConfig);
    try std.testing.expectError(error.BadProfile, cache.apply(&cfg4, path));
    try std.testing.expectEqual(@as(u32, 0), cfg4.layout.version);
    try std.testing.expect(!cache.valid);

    // Global test reset helper clears shared profile_cache state.
    try tmp.dir.writeFile(.{ .sub_path = "profile.json", .data = valid_profile_1 });
    var global_cfg = std.mem.zeroes(c.HookConfig);
    try profile_cache.apply(&global_cfg, path);
    try std.testing.expect(profile_cache.valid);
    resetProfileCacheForTests();
    try std.testing.expect(!profile_cache.valid);

    try std.testing.expectEqual(@as(c.DWORD, 5000), hook_status_timeout_ms);
}
test "RemoteStatusFlight gates concurrent/orphaned calls and reclaims remote memory on thread exit" {
    const MockOps = struct {
        thread_done: bool = false,
        process_done: bool = false,
        freed_count: usize = 0,
        closed_count: usize = 0,

        fn wait(handle: c.HANDLE, _: c.DWORD, ctx: ?*anyopaque) c.DWORD {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            const tag = @intFromPtr(handle);
            if (tag == 0x200) return if (self.thread_done) c.WAIT_OBJECT_0 else c.WAIT_TIMEOUT;
            if (tag == 0x100) return if (self.process_done) c.WAIT_OBJECT_0 else c.WAIT_TIMEOUT;
            return c.WAIT_FAILED;
        }
        fn free(_: c.HANDLE, remote: ?*anyopaque, ctx: ?*anyopaque) void {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            if (remote != null) self.freed_count += 1;
        }
        fn close(_: c.HANDLE, ctx: ?*anyopaque) void {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            self.closed_count += 1;
        }
    };
    var mock = MockOps{};
    var flight = RemoteStatusFlight{
        .wait_fn = MockOps.wait,
        .free_fn = MockOps.free,
        .close_fn = MockOps.close,
        .ctx = &mock,
    };

    const proc_handle: c.HANDLE = @ptrFromInt(0x100);
    const thread_handle: c.HANDLE = @ptrFromInt(0x200);
    const remote_ptr: ?*anyopaque = @ptrFromInt(0x300);

    // First call acquires single-flight gate; a second concurrent call is rejected.
    var guard1 = try flight.begin();
    try std.testing.expectError(error.RemoteCallInFlight, flight.begin());

    // Simulate timeout handoff: remote thread is still running, so subsequent calls are rejected.
    guard1.handoffOrphan(42, 99, proc_handle, thread_handle, remote_ptr);
    try std.testing.expectError(error.RemoteCallInFlight, flight.begin());
    try std.testing.expectEqual(@as(usize, 0), mock.freed_count);
    try std.testing.expectEqual(@as(usize, 0), mock.closed_count);

    // Once the timed-out remote thread exits, the next call reclaims remote memory and closes both handles.
    mock.thread_done = true;
    var guard2 = try flight.begin();
    try std.testing.expectEqual(@as(usize, 1), mock.freed_count);
    try std.testing.expectEqual(@as(usize, 2), mock.closed_count);

    // If a subsequent timed-out thread's target process exits, handles are closed without VirtualFreeEx.
    mock.thread_done = false;
    guard2.handoffOrphan(42, 99, proc_handle, thread_handle, remote_ptr);
    try std.testing.expectError(error.RemoteCallInFlight, flight.begin());
    mock.process_done = true;
    var guard3 = try flight.begin();
    defer guard3.release();
    try std.testing.expectEqual(@as(usize, 1), mock.freed_count);
    try std.testing.expectEqual(@as(usize, 4), mock.closed_count);
}
/// Refresh the cached single-profile from the shipped table before the hook
/// reads it. The outcome, including why nothing was refreshed, is recorded in
/// `capture-profile-status.json`; the hook's own assertions still decide whether
/// the cached profile may be used.
pub fn refreshProfile(root: []const u8, python: []const u8) void {
    profile_refresh.refresh(root, python);
    profile_cache.invalidate();
}
pub const CachedLocalDll = struct {
    stamp: u.FileStamp,
    local_dos: c.IMAGE_DOS_HEADER,
    local_nt: c.IMAGE_NT_HEADERS64,
    export_rva: usize,
};
pub const LocalHookDllCache = struct {
    pub const LoaderFn = *const fn ([]const u8, ?*anyopaque) anyerror!LoadedDll;
    pub const LoadedDll = struct {
        local_dos: c.IMAGE_DOS_HEADER,
        local_nt: c.IMAGE_NT_HEADERS64,
        export_rva: usize,
    };

    mutex: std.Thread.Mutex = .{},
    path: ?[]u8 = null,
    stamp: ?u.FileStamp = null,
    local_dos: c.IMAGE_DOS_HEADER = std.mem.zeroes(c.IMAGE_DOS_HEADER),
    local_nt: c.IMAGE_NT_HEADERS64 = std.mem.zeroes(c.IMAGE_NT_HEADERS64),
    export_rva: usize = 0,
    valid: bool = false,
    loads: usize = 0,
    loader_fn: LoaderFn = defaultLoadLocalDll,
    loader_ctx: ?*anyopaque = null,

    fn defaultLoadLocalDll(dll_path: []const u8, _: ?*anyopaque) anyerror!LoadedDll {
        const dll_w = try u.wide(dll_path);
        defer a.free(dll_w);
        const local = c.LoadLibraryExW(dll_w.ptr, null, c.DONT_RESOLVE_DLL_REFERENCES) orelse return error.LocalHookLoadFailed;
        defer _ = c.FreeLibrary(local);

        const local_dos: *const c.IMAGE_DOS_HEADER = @ptrCast(@alignCast(local));
        if (local_dos.e_magic != c.IMAGE_DOS_SIGNATURE or local_dos.e_lfanew < 0 or local_dos.e_lfanew > 4096) return error.ResidentHookBuildMismatch;
        const local_nt: *const c.IMAGE_NT_HEADERS64 = @ptrCast(@alignCast(@as([*]const u8, @ptrCast(local)) + @as(usize, @intCast(local_dos.e_lfanew))));
        if (local_nt.Signature != c.IMAGE_NT_SIGNATURE) return error.ResidentHookBuildMismatch;

        const export_addr = c.GetProcAddress(local, "nsp_hook_status") orelse return error.MissingHookExport;
        const local_addr = @intFromPtr(local);
        const proc_addr = @intFromPtr(export_addr);
        if (proc_addr < local_addr) return error.MissingHookExport;
        return .{
            .local_dos = local_dos.*,
            .local_nt = local_nt.*,
            .export_rva = proc_addr - local_addr,
        };
    }

    fn clearLocked(self: *LocalHookDllCache) void {
        if (self.path) |p| a.free(p);
        self.path = null;
        self.stamp = null;
        self.local_dos = std.mem.zeroes(c.IMAGE_DOS_HEADER);
        self.local_nt = std.mem.zeroes(c.IMAGE_NT_HEADERS64);
        self.export_rva = 0;
        self.valid = false;
    }

    pub fn invalidate(self: *LocalHookDllCache) void {
        self.mutex.lock();
        defer self.mutex.unlock();
        self.clearLocked();
    }

    pub fn get(self: *LocalHookDllCache, dll_path: []const u8) !CachedLocalDll {
        const dllname = std.fs.path.basename(dll_path);
        if (!isAllowedHookDll(dllname)) return error.DisallowedHookDll;

        self.mutex.lock();
        defer self.mutex.unlock();

        const stat = std.fs.cwd().statFile(dll_path) catch {
            self.clearLocked();
            return error.LocalHookLoadFailed;
        };
        const current_stamp = u.FileStamp{
            .inode = stat.inode,
            .mtime = stat.mtime,
            .ctime = stat.ctime,
            .size = stat.size,
        };
        const path_matches = if (self.path) |cached_path| std.mem.eql(u8, cached_path, dll_path) else false;
        const stamp_matches = if (self.stamp) |cached_stamp| cached_stamp.eql(current_stamp) else false;
        if (self.valid and path_matches and stamp_matches) {
            return .{
                .stamp = current_stamp,
                .local_dos = self.local_dos,
                .local_nt = self.local_nt,
                .export_rva = self.export_rva,
            };
        }

        const loaded = self.loader_fn(dll_path, self.loader_ctx) catch |err| {
            self.clearLocked();
            return err;
        };
        const dup_path = try a.dupe(u8, dll_path);
        self.clearLocked();
        self.path = dup_path;
        self.stamp = current_stamp;
        self.local_dos = loaded.local_dos;
        self.local_nt = loaded.local_nt;
        self.export_rva = loaded.export_rva;
        self.valid = true;
        self.loads += 1;
        return .{
            .stamp = current_stamp,
            .local_dos = self.local_dos,
            .local_nt = self.local_nt,
            .export_rva = self.export_rva,
        };
    }
};
var local_hook_dll_cache = LocalHookDllCache{};
const StatusTargetBinding = struct {
    valid: bool = false,
    pid: u32 = 0,
    target_created: u64 = 0,
    fixture: u32 = 0,
    process: c.HANDLE = null,
    dll_stamp: u.FileStamp = .{ .inode = 0, .mtime = 0, .ctime = 0, .size = 0 },
    remote_base: usize = 0,
    remote_fn_addr: usize = 0,
    dll_path: ?[]u8 = null,

    fn matches(self: *const StatusTargetBinding, pid: u32, target_created: u64, fixture: u32, dll_stamp: u.FileStamp) bool {
        return self.valid and
            self.process != null and
            self.pid == pid and
            self.target_created == target_created and
            self.fixture == fixture and
            self.dll_stamp.eql(dll_stamp);
    }

    fn matchesModuleBase(self: *const StatusTargetBinding, current_base: usize) bool {
        return self.valid and current_base != 0 and self.remote_base == current_base;
    }

    fn invalidate(self: *StatusTargetBinding) void {
        if (self.process) |proc| {
            _ = c.CloseHandle(proc);
            self.process = null;
        }
        self.valid = false;
        self.pid = 0;
        self.target_created = 0;
        self.fixture = 0;
        self.dll_stamp = .{ .inode = 0, .mtime = 0, .ctime = 0, .size = 0 };
        self.remote_base = 0;
        self.remote_fn_addr = 0;
    }

    fn detachProcessAndInvalidate(self: *StatusTargetBinding) c.HANDLE {
        const proc = self.process;
        self.process = null;
        self.invalidate();
        return proc;
    }

    fn deinit(self: *StatusTargetBinding) void {
        self.invalidate();
        if (self.dll_path) |p| {
            a.free(p);
            self.dll_path = null;
        }
    }
};
pub const Hook = struct {
    root: []const u8,
    pid: u32,
    config: c.HookConfig,
    path: []const u8,
    status_binding: StatusTargetBinding = .{},
    pub fn init(root: []const u8, out: []const u8, pid: u32, owner: u32, created: u64, fixture: bool) !Hook {
        var nonce: [8]u8 = undefined;
        std.crypto.random.bytes(&nonce);
        var self = Hook{ .root = root, .pid = pid, .config = std.mem.zeroes(c.HookConfig), .path = try u.fmt("{s}/hook-config-{s}.bin", .{ out, std.fmt.fmtSliceHexLower(&nonce) }) };
        self.config.magic = c.NSP_HOOK_MAGIC;
        self.config.size = @sizeOf(c.HookConfig);
        self.config.fixture = @intFromBool(fixture);
        self.config.duration_ms = 0;
        self.config.budget = std.math.maxInt(u64);
        self.config.owner_pid = owner;
        self.config.host_pid = c.GetCurrentProcessId();
        self.config.target_created = created;
        if (fixture) {
            // The owned Capture-Fixture.c has its own synthetic descriptor and
            // vtable marker. The controller checks the fixture host and DLL.
            const layout = &self.config.layout;
            layout.version = c.NSP_LAYOUT_VERSION;
            layout.vtableCount = 1;
            layout.vtableRva[0] = 0x9f4f8;
            layout.blockSearchStart = -0x590;
            layout.blockSearchEnd = -0x588;
            layout.blockSearchStep = 8;
            layout.maxBufferIndex = 1;
            layout.flagOffset = 0x5d8;
            layout.countOffset = 0x5d4;
            layout.indexOffset = 0x5d0;
            layout.descPtrOffset = 0x510;
            layout.descPropSizeOffset = 12;
            layout.descStrideOffset = 20;
            layout.propsBase = 0x28;
            layout.pcmBase = 0x38;
            layout.propStride = 24;
            layout.frameCountOffset = 4;
            return self;
        }
        // A missing or malformed profile leaves the zeroed layout in place, which
        // the hook turns into a hard refusal instead of a guessed capture.
        const profile: ?[]u8 = profile_refresh.profilePath() catch null;
        if (profile) |path| {
            defer a.free(path);
            profile_cache.apply(&self.config, path) catch {};
        }
        return self;
    }
    pub fn deinit(self: *Hook) void {
        self.status_binding.deinit();
    }
    pub fn text(dest: []u16, value: []const u8) !void {
        const w = try u.wide(value);
        defer a.free(w);
        if (w.len >= dest.len) return error.PathTooLong;
        @memset(dest, 0);
        @memcpy(dest[0..w.len], w);
    }
    pub fn call(self: *Hook, action: []const u8) !std.json.Parsed(u.Value) {
        if (std.mem.eql(u8, action, "status")) {
            return self.queryStatusInProcess();
        }
        if (std.mem.eql(u8, action, "stop")) {
            self.status_binding.invalidate();
        }
        try u.write(self.path, std.mem.asBytes(&self.config));
        const exe = try u.join(&.{ self.root, "build/native-hook-managed-v2/nsp_hook_control.exe" });
        defer a.free(exe);
        const dll = try u.join(&.{ self.root, "build/native-hook-managed-v2/nsp_managed_hook_v2.dll" });
        defer a.free(dll);
        const pid = try u.fmt("{d}", .{self.pid});
        defer a.free(pid);
        const bytes = try u.run(&.{ exe, pid, dll, action, self.path });
        defer a.free(bytes);
        return u.parse(bytes);
    }
    fn cachedDllPath(self: *Hook) ![]const u8 {
        if (self.status_binding.dll_path) |path| return path;
        const joined = try u.join(&.{ self.root, "build/native-hook-managed-v2/nsp_managed_hook_v2.dll" });
        self.status_binding.dll_path = joined;
        return joined;
    }
    fn verifyBoundProcessLive(process: c.HANDLE, expected_created: u64) !void {
        if (c.WaitForSingleObject(process, 0) != c.WAIT_TIMEOUT) return error.TargetInstanceChanged;
        if (expected_created != 0) {
            var created: c.FILETIME = undefined;
            var exited: c.FILETIME = undefined;
            var kernel: c.FILETIME = undefined;
            var user: c.FILETIME = undefined;
            if (c.GetProcessTimes(process, &created, &exited, &kernel, &user) == 0) return error.TargetIdentityFailed;
            const actual_created: u64 = (@as(u64, created.dwHighDateTime) << 32) | created.dwLowDateTime;
            if (actual_created != expected_created) return error.TargetInstanceChanged;
        }
    }
    fn ensureStatusBinding(self: *Hook, dll_path: []const u8, local_dll: CachedLocalDll) !void {
        if (self.status_binding.matches(self.pid, self.config.target_created, self.config.fixture, local_dll.stamp)) {
            verifyBoundProcessLive(self.status_binding.process, self.config.target_created) catch {
                self.status_binding.invalidate();
                return self.bindStatusTarget(dll_path, local_dll);
            };
            const dllname = std.fs.path.basename(dll_path);
            const current_base = moduleBase(self.pid, dllname);
            if (current_base == 0) {
                self.status_binding.invalidate();
                return error.HookNotLoaded;
            }
            if (!self.status_binding.matchesModuleBase(current_base)) {
                self.status_binding.invalidate();
                return self.bindStatusTarget(dll_path, local_dll);
            }
            return;
        }
        self.status_binding.invalidate();
        return self.bindStatusTarget(dll_path, local_dll);
    }
    fn bindStatusTarget(self: *Hook, dll_path: []const u8, local_dll: CachedLocalDll) !void {
        const access: c.DWORD = c.PROCESS_QUERY_INFORMATION | c.PROCESS_CREATE_THREAD | c.PROCESS_VM_OPERATION | c.PROCESS_VM_WRITE | c.PROCESS_VM_READ | c.PROCESS_DUP_HANDLE | c.SYNCHRONIZE;
        var process = c.OpenProcess(access, 0, self.pid);
        if (process == null and c.GetLastError() == c.ERROR_ACCESS_DENIED) {
            u.debugPrivilege() catch {};
            process = c.OpenProcess(access, 0, self.pid);
        }
        if (process == null) return error.ProcessOpenFailed;
        errdefer _ = c.CloseHandle(process);

        try verifyBoundProcessLive(process, self.config.target_created);

        var image_buf: [1024]u16 = undefined;
        var image_len: c.DWORD = image_buf.len;
        if (c.QueryFullProcessImageNameW(process, 0, &image_buf, &image_len) == 0) return error.TargetImageFailed;
        var protection: u32 = 0;
        if (c.GetProcessInformation(process, 7, &protection, @sizeOf(u32)) == 0 or protection != 0xfffffffe) return error.ProtectedTarget;
        const image_w = image_buf[0..image_len];
        if (self.config.fixture != 0) {
            const slash = std.mem.lastIndexOfScalar(u16, image_w, '\\') orelse return error.TargetImageFailed;
            const basename_w = image_w[slash + 1 ..];
            if (!utf16EqlAsciiIgnoreCase(basename_w, "nsp_fixture_host.exe")) return error.TargetImageFailed;
            if (moduleBase(self.pid, "nsp_fixture.dll") == 0) return error.TargetImageFailed;
        } else {
            var sys_buf: [1024]u16 = undefined;
            const sys_len = c.GetSystemDirectoryW(&sys_buf, sys_buf.len);
            if (sys_len == 0 or sys_len >= sys_buf.len) return error.TargetImageFailed;
            if (!utf16PathMatchesSystemAudiodg(image_w, sys_buf[0..sys_len])) return error.TargetImageFailed;
        }

        const dllname = std.fs.path.basename(dll_path);
        const base = moduleBase(self.pid, dllname);
        if (base == 0) return error.HookNotLoaded;

        var remote_dos: c.IMAGE_DOS_HEADER = undefined;
        var bytes_read: usize = 0;
        if (c.ReadProcessMemory(process, @ptrFromInt(base), &remote_dos, @sizeOf(c.IMAGE_DOS_HEADER), &bytes_read) == 0 or bytes_read != @sizeOf(c.IMAGE_DOS_HEADER)) return error.ResidentHookBuildMismatch;
        if (remote_dos.e_magic != c.IMAGE_DOS_SIGNATURE or remote_dos.e_lfanew < 0 or remote_dos.e_lfanew > 4096) return error.ResidentHookBuildMismatch;

        var remote_nt: c.IMAGE_NT_HEADERS64 = undefined;
        bytes_read = 0;
        if (c.ReadProcessMemory(process, @ptrFromInt(base + @as(usize, @intCast(remote_dos.e_lfanew))), &remote_nt, @sizeOf(c.IMAGE_NT_HEADERS64), &bytes_read) == 0 or bytes_read != @sizeOf(c.IMAGE_NT_HEADERS64)) return error.ResidentHookBuildMismatch;
        if (!peHeadersMatch(local_dll.local_dos, local_dll.local_nt, remote_dos, remote_nt)) return error.ResidentHookBuildMismatch;

        self.status_binding.valid = true;
        self.status_binding.pid = self.pid;
        self.status_binding.target_created = self.config.target_created;
        self.status_binding.fixture = self.config.fixture;
        self.status_binding.process = process;
        self.status_binding.dll_stamp = local_dll.stamp;
        self.status_binding.remote_base = base;
        self.status_binding.remote_fn_addr = base + local_dll.export_rva;
    }
    fn queryStatusInProcess(self: *Hook) !std.json.Parsed(u.Value) {
        if (!hookConfigValid(&self.config)) return error.InvalidHookConfig;
        var flight_guard = try remote_status_flight.begin();
        defer flight_guard.release();

        const dll_path = try self.cachedDllPath();
        const local_dll = local_hook_dll_cache.get(dll_path) catch |err| {
            self.status_binding.invalidate();
            return err;
        };
        try self.ensureStatusBinding(dll_path, local_dll);

        const process = self.status_binding.process;
        const remote_fn_addr = self.status_binding.remote_fn_addr;
        var cfg = self.config;
        cfg.@"error" = 0;
        cfg.win32 = 0;
        cfg.output[0] = 0;

        const remote = c.VirtualAllocEx(process, null, @sizeOf(c.HookConfig), c.MEM_COMMIT | c.MEM_RESERVE, c.PAGE_READWRITE) orelse {
            self.status_binding.invalidate();
            return error.RemoteAllocFailed;
        };
        var retain_remote = false;
        defer if (!retain_remote) {
            _ = c.VirtualFreeEx(process, remote, 0, c.MEM_RELEASE);
        };

        var bytes_written: usize = 0;
        if (c.WriteProcessMemory(process, remote, &cfg, @sizeOf(c.HookConfig), &bytes_written) == 0 or bytes_written != @sizeOf(c.HookConfig)) {
            self.status_binding.invalidate();
            return error.RemoteWriteFailed;
        }

        const thread = c.CreateRemoteThread(process, null, 0, @as(c.LPTHREAD_START_ROUTINE, @ptrFromInt(remote_fn_addr)), remote, 0, null) orelse {
            self.status_binding.invalidate();
            return error.RemoteCallFailed;
        };
        var thread_owned = true;
        defer if (thread_owned) {
            _ = c.CloseHandle(thread);
        };
        const wait = c.WaitForSingleObject(thread, hook_status_timeout_ms);
        var code: c.DWORD = 0;
        if (wait != c.WAIT_OBJECT_0 or c.GetExitCodeThread(thread, &code) == 0) {
            retain_remote = true;
            if (wait == c.WAIT_TIMEOUT) {
                const handed_process = self.status_binding.detachProcessAndInvalidate();
                flight_guard.handoffOrphan(self.pid, self.config.target_created, handed_process, thread, remote);
                thread_owned = false;
            } else {
                self.status_binding.invalidate();
            }
            return error.RemoteCallFailed;
        }

        var bytes_read: usize = 0;
        if (c.ReadProcessMemory(process, remote, &cfg, @sizeOf(c.HookConfig), &bytes_read) == 0 or bytes_read != @sizeOf(c.HookConfig)) {
            self.status_binding.invalidate();
            return error.RemoteReadFailed;
        }
        if (code != 0 or cfg.@"error" != 0) {
            self.status_binding.invalidate();
            return error.HookStatusError;
        }
        const parsed = try u.parse(std.mem.sliceTo(&cfg.output, 0));
        const hook_state = u.number(u.field(parsed.value, "state")) catch 0;
        if (hook_state == 2) {
            self.status_binding.invalidate();
        }
        return parsed;
    }
};
pub fn hookConfigValid(cfg: *const c.HookConfig) bool {
    return cfg.magic == c.NSP_HOOK_MAGIC and cfg.size == @sizeOf(c.HookConfig);
}
pub fn isAllowedHookDll(name: []const u8) bool {
    return std.ascii.eqlIgnoreCase(name, "nsp_native_hook.dll") or
        std.ascii.eqlIgnoreCase(name, "nsp_managed_hook.dll") or
        std.ascii.eqlIgnoreCase(name, "nsp_managed_hook_v2.dll");
}
pub fn peHeadersMatch(local_dos: c.IMAGE_DOS_HEADER, local_nt: c.IMAGE_NT_HEADERS64, remote_dos: c.IMAGE_DOS_HEADER, remote_nt: c.IMAGE_NT_HEADERS64) bool {
    if (local_dos.e_magic != c.IMAGE_DOS_SIGNATURE or local_dos.e_lfanew < 0 or local_dos.e_lfanew > 4096) return false;
    if (remote_dos.e_magic != c.IMAGE_DOS_SIGNATURE or remote_dos.e_lfanew < 0 or remote_dos.e_lfanew > 4096) return false;
    if (local_nt.Signature != c.IMAGE_NT_SIGNATURE or remote_nt.Signature != c.IMAGE_NT_SIGNATURE) return false;
    return remote_nt.FileHeader.TimeDateStamp == local_nt.FileHeader.TimeDateStamp and
        remote_nt.OptionalHeader.SizeOfImage == local_nt.OptionalHeader.SizeOfImage and
        remote_nt.OptionalHeader.CheckSum == local_nt.OptionalHeader.CheckSum;
}
fn foldAsciiWide(ch: u16) u16 {
    return if (ch >= 'A' and ch <= 'Z') ch + ('a' - 'A') else ch;
}
pub fn utf16EqlAsciiIgnoreCase(wide_slice: []const u16, ascii: []const u8) bool {
    if (wide_slice.len != ascii.len) return false;
    for (wide_slice, ascii) |w, b| {
        if (w > 0x7f) return false;
        if (std.ascii.toLower(@as(u8, @intCast(w))) != std.ascii.toLower(b)) return false;
    }
    return true;
}
pub fn utf16PathMatchesSystemAudiodg(image: []const u16, sys_dir: []const u16) bool {
    var sys_end = sys_dir.len;
    while (sys_end > 0 and (sys_dir[sys_end - 1] == '\\' or sys_dir[sys_end - 1] == '/')) {
        sys_end -= 1;
    }
    const trimmed_sys = sys_dir[0..sys_end];
    const target = "audiodg.exe";
    if (trimmed_sys.len == 0) return false;
    if (image.len != trimmed_sys.len + 1 + target.len) return false;
    for (image[0..trimmed_sys.len], trimmed_sys) |img_ch, sys_ch| {
        const norm_img = if (img_ch == '/') @as(u16, '\\') else foldAsciiWide(img_ch);
        const norm_sys = if (sys_ch == '/') @as(u16, '\\') else foldAsciiWide(sys_ch);
        if (norm_img != norm_sys) return false;
    }
    if (image[trimmed_sys.len] != '\\' and image[trimmed_sys.len] != '/') return false;
    return utf16EqlAsciiIgnoreCase(image[trimmed_sys.len + 1 ..], target);
}
fn moduleBase(pid: u32, target_name: []const u8) usize {
    const snap = c.CreateToolhelp32Snapshot(c.TH32CS_SNAPMODULE | c.TH32CS_SNAPMODULE32, pid);
    if (snap == c.INVALID_HANDLE_VALUE) return 0;
    defer _ = c.CloseHandle(snap);
    var entry = std.mem.zeroes(c.MODULEENTRY32W);
    entry.dwSize = @sizeOf(c.MODULEENTRY32W);
    var more = c.Module32FirstW(snap, &entry);
    while (more != 0) : (more = c.Module32NextW(snap, &entry)) {
        if (utf16EqlAsciiIgnoreCase(std.mem.sliceTo(&entry.szModule, 0), target_name)) {
            return @intFromPtr(entry.modBaseAddr);
        }
    }
    return 0;
}

test "in-process hook status validates HookConfig, PE headers, DLL allowlist, and avoids writing hook-config.bin" {
    var cfg = std.mem.zeroes(c.HookConfig);
    try std.testing.expect(!hookConfigValid(&cfg));
    cfg.magic = c.NSP_HOOK_MAGIC;
    try std.testing.expect(!hookConfigValid(&cfg));
    cfg.size = @sizeOf(c.HookConfig);
    try std.testing.expect(hookConfigValid(&cfg));

    try std.testing.expect(isAllowedHookDll("nsp_managed_hook_v2.dll"));
    try std.testing.expect(isAllowedHookDll("NSP_NATIVE_HOOK.DLL"));
    try std.testing.expect(!isAllowedHookDll("evil.dll"));

    var local_dos = std.mem.zeroes(c.IMAGE_DOS_HEADER);
    var remote_dos = std.mem.zeroes(c.IMAGE_DOS_HEADER);
    var local_nt = std.mem.zeroes(c.IMAGE_NT_HEADERS64);
    var remote_nt = std.mem.zeroes(c.IMAGE_NT_HEADERS64);
    local_dos.e_magic = c.IMAGE_DOS_SIGNATURE;
    local_dos.e_lfanew = 128;
    remote_dos = local_dos;
    local_nt.Signature = c.IMAGE_NT_SIGNATURE;
    local_nt.FileHeader.TimeDateStamp = 0x12345678;
    local_nt.OptionalHeader.SizeOfImage = 0x20000;
    local_nt.OptionalHeader.CheckSum = 0xabcdef01;
    remote_nt = local_nt;
    try std.testing.expect(peHeadersMatch(local_dos, local_nt, remote_dos, remote_nt));
    remote_nt.FileHeader.TimeDateStamp += 1;
    try std.testing.expect(!peHeadersMatch(local_dos, local_nt, remote_dos, remote_nt));
    remote_nt.FileHeader.TimeDateStamp = local_nt.FileHeader.TimeDateStamp;
    remote_nt.OptionalHeader.SizeOfImage += 4096;
    try std.testing.expect(!peHeadersMatch(local_dos, local_nt, remote_dos, remote_nt));
    remote_nt.OptionalHeader.SizeOfImage = local_nt.OptionalHeader.SizeOfImage;
    remote_nt.OptionalHeader.CheckSum ^= 1;
    try std.testing.expect(!peHeadersMatch(local_dos, local_nt, remote_dos, remote_nt));
    remote_nt.OptionalHeader.CheckSum = local_nt.OptionalHeader.CheckSum;
    remote_dos.e_lfanew = 8192;
    try std.testing.expect(!peHeadersMatch(local_dos, local_nt, remote_dos, remote_nt));

    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const out = try temp.dir.realpathAlloc(a, ".");
    defer a.free(out);
    var hook = try Hook.init(out, out, 0xfffffffc, 0, 1, false);
    defer {
        hook.deinit();
        a.free(hook.path);
    }
    hook.config.magic = 0;
    try std.testing.expectError(error.InvalidHookConfig, hook.call("status"));
    try std.testing.expect(!u.exists(hook.path));
}

test "LocalHookDllCache reuses PE metadata and export RVA across probes and invalidates on file stamp or path change" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    try temp.dir.writeFile(.{ .sub_path = "nsp_managed_hook_v2.dll", .data = "dll-v1" });
    const dll_path = try temp.dir.realpathAlloc(std.testing.allocator, "nsp_managed_hook_v2.dll");
    defer std.testing.allocator.free(dll_path);

    const MockLoader = struct {
        calls: usize = 0,
        stamp_seed: u32 = 0x11111111,
        rva: usize = 0x4200,
        fail_next: bool = false,

        fn load(_: []const u8, ctx: ?*anyopaque) anyerror!LocalHookDllCache.LoadedDll {
            const self: *@This() = @ptrCast(@alignCast(ctx.?));
            self.calls += 1;
            if (self.fail_next) return error.LocalHookLoadFailed;
            var dos = std.mem.zeroes(c.IMAGE_DOS_HEADER);
            dos.e_magic = c.IMAGE_DOS_SIGNATURE;
            dos.e_lfanew = 128;
            var nt = std.mem.zeroes(c.IMAGE_NT_HEADERS64);
            nt.Signature = c.IMAGE_NT_SIGNATURE;
            nt.FileHeader.TimeDateStamp = self.stamp_seed;
            nt.OptionalHeader.SizeOfImage = 0x10000;
            nt.OptionalHeader.CheckSum = 0xfeedface;
            return .{
                .local_dos = dos,
                .local_nt = nt,
                .export_rva = self.rva,
            };
        }
    };
    var mock = MockLoader{};
    var cache = LocalHookDllCache{
        .loader_fn = MockLoader.load,
        .loader_ctx = &mock,
    };
    defer cache.invalidate();

    const first = try cache.get(dll_path);
    try std.testing.expectEqual(@as(usize, 1), mock.calls);
    try std.testing.expectEqual(@as(usize, 1), cache.loads);
    try std.testing.expectEqual(@as(u32, 0x11111111), first.local_nt.FileHeader.TimeDateStamp);
    try std.testing.expectEqual(@as(usize, 0x4200), first.export_rva);

    // Repeated calls against unchanged DLL reuse cached PE headers and export RVA.
    const second = try cache.get(dll_path);
    try std.testing.expectEqual(@as(usize, 1), mock.calls);
    try std.testing.expectEqual(@as(usize, 1), cache.loads);
    try std.testing.expectEqual(first.export_rva, second.export_rva);
    try std.testing.expectEqual(first.local_nt.FileHeader.TimeDateStamp, second.local_nt.FileHeader.TimeDateStamp);

    // Updating the DLL file stamp invalidates cache and reloads metadata.
    mock.stamp_seed = 0x22222222;
    mock.rva = 0x4800;
    try temp.dir.writeFile(.{ .sub_path = "nsp_managed_hook_v2.dll", .data = "dll-v2-updated" });
    const third = try cache.get(dll_path);
    try std.testing.expectEqual(@as(usize, 2), mock.calls);
    try std.testing.expectEqual(@as(usize, 2), cache.loads);
    try std.testing.expectEqual(@as(u32, 0x22222222), third.local_nt.FileHeader.TimeDateStamp);
    try std.testing.expectEqual(@as(usize, 0x4800), third.export_rva);

    // Disallowed DLL names are rejected without loading.
    try temp.dir.writeFile(.{ .sub_path = "evil.dll", .data = "bad" });
    const evil_path = try temp.dir.realpathAlloc(std.testing.allocator, "evil.dll");
    defer std.testing.allocator.free(evil_path);
    try std.testing.expectError(error.DisallowedHookDll, cache.get(evil_path));
    try std.testing.expectEqual(@as(usize, 2), mock.calls);

    // Deleting the DLL clears cache and fails closed.
    try temp.dir.deleteFile("nsp_managed_hook_v2.dll");
    try std.testing.expectError(error.LocalHookLoadFailed, cache.get(dll_path));
    try std.testing.expect(!cache.valid);
}

test "UTF-16 module name and audiodg path matching perform zero page_allocator allocations" {
    const mod_name = std.unicode.utf8ToUtf16LeStringLiteral("NSP_Managed_Hook_V2.DLL");
    try std.testing.expect(utf16EqlAsciiIgnoreCase(mod_name, "nsp_managed_hook_v2.dll"));
    try std.testing.expect(!utf16EqlAsciiIgnoreCase(mod_name, "nsp_native_hook.dll"));
    try std.testing.expect(!utf16EqlAsciiIgnoreCase(mod_name, "nsp_managed_hook_v2.dl"));

    const non_ascii = [_]u16{ 'n', 's', 'p', 0x00e9 };
    try std.testing.expect(!utf16EqlAsciiIgnoreCase(&non_ascii, "nspe"));

    const sys_dir = std.unicode.utf8ToUtf16LeStringLiteral("C:\\Windows\\System32");
    const sys_dir_slash = std.unicode.utf8ToUtf16LeStringLiteral("C:\\Windows\\System32\\");
    const good_img = std.unicode.utf8ToUtf16LeStringLiteral("c:\\windows\\system32\\AUDIODG.EXE");
    const bad_img = std.unicode.utf8ToUtf16LeStringLiteral("C:\\Temp\\audiodg.exe");
    const bad_name = std.unicode.utf8ToUtf16LeStringLiteral("C:\\Windows\\System32\\other.exe");
    try std.testing.expect(utf16PathMatchesSystemAudiodg(good_img, sys_dir));
    try std.testing.expect(utf16PathMatchesSystemAudiodg(good_img, sys_dir_slash));
    try std.testing.expect(!utf16PathMatchesSystemAudiodg(bad_img, sys_dir));
    try std.testing.expect(!utf16PathMatchesSystemAudiodg(bad_name, sys_dir));
}

test "StatusTargetBinding matches target identity and invalidates cleanly on change or handoff" {
    const stamp1 = u.FileStamp{ .inode = 1, .mtime = 100, .ctime = 100, .size = 4096 };
    const stamp2 = u.FileStamp{ .inode = 2, .mtime = 200, .ctime = 200, .size = 8192 };
    var binding = StatusTargetBinding{
        .valid = true,
        .pid = 4242,
        .target_created = 999999,
        .fixture = 0,
        .process = @ptrFromInt(0x1234),
        .dll_stamp = stamp1,
        .remote_base = 0x7ff000000000,
        .remote_fn_addr = 0x7ff000004200,
    };

    try std.testing.expect(binding.matches(4242, 999999, 0, stamp1));
    try std.testing.expect(!binding.matches(4243, 999999, 0, stamp1));
    try std.testing.expect(!binding.matches(4242, 888888, 0, stamp1));
    try std.testing.expect(!binding.matches(4242, 999999, 1, stamp1));
    try std.testing.expect(!binding.matches(4242, 999999, 0, stamp2));
    try std.testing.expect(binding.matchesModuleBase(0x7ff000000000));
    try std.testing.expect(!binding.matchesModuleBase(0));
    try std.testing.expect(!binding.matchesModuleBase(0x7ff000010000));

    // Detaching transfers ownership without calling CloseHandle on the synthetic handle.
    const handed = binding.detachProcessAndInvalidate();
    try std.testing.expectEqual(@as(usize, 0x1234), @intFromPtr(handed));
    try std.testing.expect(!binding.valid);
    try std.testing.expect(binding.process == null);
    try std.testing.expectEqual(@as(usize, 0), binding.remote_base);
    try std.testing.expectEqual(@as(usize, 0), binding.remote_fn_addr);
}
pub const Pipeline = struct {
    finished: bool,
    lib: std.DynLib,
    dll_path: []const u8,
    handle: ?*anyopaque,
    progressFn: ?*const fn (?*anyopaque) callconv(.C) u64 = null,
    create: *const fn (u32, u32, u32, u32, [*:0]const u8) callconv(.C) ?*anyopaque,
    finishFn: *const fn (?*anyopaque, ?[*]u8, usize) callconv(.C) usize,
    destroy: *const fn (?*anyopaque) callconv(.C) void,
    enableFn: *const fn (?*anyopaque, u32) callconv(.C) c_int,
    tap: *const fn (?*anyopaque, [*]u8, usize) callconv(.C) usize,
    objects: *const fn (?*anyopaque, [*]u8, usize) callconv(.C) usize,
    submit: *const fn (?*anyopaque, u64, u32, [*]const u8, usize) callconv(.C) c_int,
    pub fn init(dll: []const u8, path: []const u8, capacity: u32) !Pipeline {
        return initMapping(dll, path, capacity, false, 1.0);
    }
    /// ROAR/OLR-only entry. Explicit radius mode requires the additive DLL entry; never silently
    /// fall back to direction when an older library is selected.
    pub fn initMapping(dll: []const u8, path: []const u8, capacity: u32, scaled: bool, reference: f64) !Pipeline {
        return initBackend(dll, path, capacity, scaled, reference, null);
    }
    pub fn initBackend(dll: []const u8, path: []const u8, capacity: u32, scaled: bool, reference: f64, lira_dll: ?[]const u8) !Pipeline {
        return initOptions(dll, path, capacity, scaled, reference, lira_dll, 714, null, null);
    }
    pub fn initLive(dll: []const u8, path: []const u8, capacity: u32, scaled: bool, reference: f64, lira_dll: ?[]const u8, code: u32, record: bool) !Pipeline {
        return initOptions(dll, path, capacity, scaled, reference, lira_dll, code, record, null);
    }
    pub fn initNotebookLive(dll: []const u8, path: []const u8, capacity: u32, scaled: bool, reference: f64, filter_file: []const u8, record: bool, bass: ?@import("desktop_playback.zig").NotebookBass, lira_dll: ?[]const u8) !Pipeline {
        return initOptionsBass(dll, path, capacity, scaled, reference, lira_dll, 200, record, filter_file, bass, false, null, .standard, null);
    }
    pub fn initBinaural(dll: []const u8, path: []const u8, capacity: u32, config: @import("desktop_playback.zig").Config, record: bool) !Pipeline {
        const unified = std.mem.eql(u8, config.sourcePolicy, "unified");
        return initOptionsBass(dll, path, capacity, false, 1, null, 714, record, null, null, unified, config.wasapiUpmix, config.unifiedSlotProfile, &config);
    }
    pub fn setHeadPose(self: *Pipeline, pose: *const binaural.HeadPose) !void {
        const apply = try u.symbol(*const fn (?*anyopaque, *const binaural.HeadPose) callconv(.C) c_int, &self.lib, "nsp_pipeline_set_head_pose");
        if (apply(self.handle, pose) != 0) return error.InvalidHeadPose;
    }
    pub fn binauralMetrics(self: *Pipeline) !binaural.Metrics {
        const query = try u.symbol(*const fn (?*anyopaque, *binaural.Metrics) callconv(.C) c_int, &self.lib, "nsp_pipeline_binaural_metrics");
        var m: binaural.Metrics = undefined;
        if (query(self.handle, &m) != 0) return error.BinauralMetricsUnavailable;
        return m;
    }
    pub fn binauralCapabilities(self: *Pipeline) !u32 {
        const query = try u.symbol(*const fn () callconv(.C) u32, &self.lib, "nsp_pipeline_binaural_capabilities");
        return query();
    }
    pub fn prepareBinauralExtension(self: *Pipeline, entries: []const binaural.TlvEntry) !*anyopaque {
        if (entries.len > 64) return error.BinauralExtensionUnavailable;
        const prepare = try u.symbol(*const fn (?*anyopaque, [*]const binaural.TlvEntry, u32, *?*anyopaque) callconv(.C) c_int, &self.lib, "nsp_pipeline_prepare_binaural_ext_v1");
        var out: ?*anyopaque = null;
        if (prepare(self.handle, entries.ptr, @intCast(entries.len), &out) != 0) return error.BinauralExtensionUnavailable;
        return out orelse error.BinauralExtensionUnavailable;
    }
    pub fn commitBinauralExtension(self: *Pipeline, prepared: *anyopaque) !void {
        const commit = try u.symbol(*const fn (*anyopaque) callconv(.C) c_int, &self.lib, "nsp_pipeline_commit_binaural_ext_v1");
        if (commit(prepared) != 0) return error.BinauralExtensionUnavailable;
    }
    pub fn discardBinauralExtension(self: *Pipeline, prepared: *anyopaque) void {
        if (u.symbol(*const fn (*anyopaque) callconv(.C) void, &self.lib, "nsp_pipeline_discard_binaural_ext_v1") catch null) |discard| discard(prepared);
    }
    pub fn hptfSnapshotCreate(self: *Pipeline, left: ?[*]const f32, right: ?[*]const f32, taps: u32, out: *?*anyopaque) !void {
        const create = try u.symbol(*const fn (?[*]const f32, ?[*]const f32, u32, u32, u32, *?*anyopaque) callconv(.C) c_int, &self.lib, "nsp_hptf_snapshot_create");
        if (create(left, right, taps, 48_000, 0, out) != 0) return error.HptfUnavailable;
    }
    pub fn hptfSnapshotPrepare(self: *Pipeline, snapshot: *anyopaque, out: *?*anyopaque) !void {
        const prepare = try u.symbol(*const fn (?*anyopaque, *const anyopaque, *?*anyopaque) callconv(.C) c_int, &self.lib, "nsp_hptf_snapshot_prepare");
        if (prepare(self.handle, snapshot, out) != 0) return error.HptfUnavailable;
    }
    pub fn hptfSnapshotCommit(self: *Pipeline, prepared: *anyopaque) !void {
        const commit = try u.symbol(*const fn (*anyopaque) callconv(.C) c_int, &self.lib, "nsp_hptf_snapshot_commit");
        if (commit(prepared) != 0) return error.HptfUnavailable;
    }
    pub fn hptfSnapshotDiscard(self: *Pipeline, prepared: *anyopaque) void {
        if (u.symbol(*const fn (*anyopaque) callconv(.C) void, &self.lib, "nsp_hptf_snapshot_discard") catch null) |discard| discard(prepared);
    }
    pub fn hptfSnapshotDestroy(self: *Pipeline, snapshot: *anyopaque) void {
        if (u.symbol(*const fn (*anyopaque) callconv(.C) void, &self.lib, "nsp_hptf_snapshot_destroy") catch null) |destroy| destroy(snapshot);
    }
    pub fn binaspectRead(self: *Pipeline, out: *signal_levels.BinaspectSnapshot) !c_int {
        const read = try u.symbol(*const fn (?*anyopaque, *signal_levels.BinaspectSnapshot) callconv(.C) c_int, &self.lib, "nsp_pipeline_binaspect_read_v1");
        return read(self.handle, out);
    }
    pub fn binaspectReadV2(self: *Pipeline, out: *signal_levels.BinaspectSnapshotV2) !c_int {
        const read = try u.symbol(*const fn (?*anyopaque, *signal_levels.BinaspectSnapshotV2) callconv(.C) c_int, &self.lib, "nsp_pipeline_binaspect_read_v2");
        return read(self.handle, out);
    }
    pub fn initUnified(dll: []const u8, path: []const u8, scaled: bool, reference: f64, config: @import("desktop_playback.zig").Config) !Pipeline {
        return initOptionsBass(dll, path, 64, scaled, reference, null, (try config.preset()).code, config.recording.pcm, config.filterFile(), config.virtualBass(), true, config.wasapiUpmix, config.unifiedSlotProfile, null);
    }
    pub fn input(self: *Pipeline, lane: u32) !?*anyopaque {
        const get = try u.symbol(*const fn (?*anyopaque, u32) callconv(.C) ?*anyopaque, &self.lib, "nsp_pipeline_input");
        return get(self.handle, lane) orelse error.UnifiedInputUnavailable;
    }
    pub fn unifiedStats(self: *Pipeline, buffer: []u8) !std.json.Parsed(u.Value) {
        const query = try u.symbol(*const fn (?*anyopaque, [*]u8, usize) callconv(.C) usize, &self.lib, "nsp_pipeline_unified_stats");
        const len = query(self.handle, buffer.ptr, buffer.len);
        if (len == 0 or len > buffer.len) return error.UnifiedStatsUnavailable;
        return u.parse(buffer[0..len]);
    }
    pub fn progress(self: *Pipeline) u64 {
        return if (self.progressFn) |query| query(self.handle) else 0;
    }
    fn initOptions(dll: []const u8, path: []const u8, capacity: u32, scaled: bool, reference: f64, lira_dll: ?[]const u8, code: u32, record: ?bool, notebook: ?[]const u8) !Pipeline {
        return initOptionsBass(dll, path, capacity, scaled, reference, lira_dll, code, record, notebook, null, false, null, .standard, null);
    }
    fn initOptionsBass(dll: []const u8, path: []const u8, capacity: u32, scaled: bool, reference: f64, lira_dll: ?[]const u8, code: u32, record: ?bool, notebook: ?[]const u8, bass: ?@import("desktop_playback.zig").NotebookBass, unified: bool, upmix: ?@import("desktop_playback.zig").Upmix, slot_profile: @import("desktop_playback.zig").UnifiedSlotProfile, headphones: ?*const @import("desktop_playback.zig").Config) !Pipeline {
        // scaled/reference belong to ROAR's OLR adapter, not shared input or LIRA.
        if (lira_dll == null) {
            if (!std.math.isFinite(reference) or reference <= 0) return error.InvalidPositionReference;
            if (!scaled and reference != 1.0) return error.ReferenceRequiresScaledMode;
        }
        const verified_lira: ?[]u8 = if (lira_dll) |renderer_path| try module_guard.verifyModulePath(a, renderer_path) else null;
        defer if (verified_lira) |value| a.free(value);
        const effective_lira: ?[]const u8 = verified_lira;
        var lib = try u.library(dll);
        errdefer |err| std.debug.print("Render bridge initialization failed: {s}: {s}\n", .{ dll, @errorName(err) });
        errdefer lib.close();
        var p: Pipeline = undefined;
        p.finished = false;
        p.create = try u.symbol(@TypeOf(p.create), &lib, "nsp_pipeline_create");
        p.finishFn = try u.symbol(@TypeOf(p.finishFn), &lib, "nsp_pipeline_finish");
        p.destroy = try u.symbol(@TypeOf(p.destroy), &lib, "nsp_pipeline_destroy");
        p.enableFn = try u.symbol(@TypeOf(p.enableFn), &lib, "nsp_pipeline_telemetry_enable");
        p.tap = try u.symbol(@TypeOf(p.tap), &lib, "nsp_pipeline_tap_read");
        p.objects = try u.symbol(@TypeOf(p.objects), &lib, "nsp_pipeline_object_tap_read");
        p.submit = try u.symbol(@TypeOf(p.submit), &lib, "nsp_pipeline_submit");
        const z = try a.dupeZ(u8, path);
        defer a.free(z);
        p.progressFn = null;
        if (unified or headphones != null) {
            const UpmixAbi = extern struct { dll: ?[*:0]const u8, cpu: ?[*:0]const u8, model: ?[*:0]const u8, fs: ?[*:0]const u8 };
            const Create = *const fn (u32, u32, f64, ?[*:0]const u8, [*:0]const u8, u32, u32, f64, f64, u32, ?*const UpmixAbi) callconv(.C) ?*anyopaque;

            var upmix_abi: ?UpmixAbi = null;
            var paths = [_]?[:0]u8{null} ** 4;
            defer for (paths) |entry| {
                if (entry) |value| a.free(value);
            };
            if (upmix) |cfg| if (cfg.enabled) {
                for ([_]?[]const u8{ cfg.dllPath, cfg.cpuFallbackDll, cfg.modelPath, cfg.freeSurroundDll }, &paths, 0..) |src, *dest, idx| {
                    if (src) |value| {
                        // Indexes 0, 1, 3 are native DLLs; index 2 is the ONNX model under the install root.
                        _ = idx;
                        const verified = try module_guard.verifyModulePath(a, value);
                        defer a.free(verified);
                        dest.* = try a.dupeZ(u8, verified);
                    }
                }
                upmix_abi = .{ .dll = paths[0].?.ptr, .cpu = if (paths[1]) |value| value.ptr else null, .model = paths[2].?.ptr, .fs = paths[3].?.ptr };
            };
            const filter = if (notebook) |file| try a.dupeZ(u8, file) else null;
            defer if (filter) |value| a.free(value);
            const settings = bass orelse @import("desktop_playback.zig").NotebookBass{};
            p.progressFn = try u.symbol(@TypeOf(p.progressFn.?), &lib, "nsp_pipeline_progress");
            const filter_ptr = if (filter) |value| value.ptr else null;
            const upmix_ptr = if (upmix_abi) |*value| value else null;
            if (headphones) |desktop| {
                const params = desktop.binaural orelse binaural.Settings{};
                var cfg = try binauralCreationConfig(lib.lookup(Capabilities, "nsp_pipeline_binaural_capabilities"), desktop);
                const sofa = if (params.sofaFile) |file| try a.dupeZ(u8, file) else null;
                defer if (sofa) |file| a.free(file);
                const brir = if (params.brirFile) |file| try a.dupeZ(u8, file) else null;
                defer if (brir) |file| a.free(file);
                cfg.base.base.sofa = if (sofa) |file| file.ptr else null;
                cfg.base.base.brir = if (brir) |file| file.ptr else null;
                const create = try u.symbol(*const fn (u32, [*:0]const u8, u32, *const binaural.Native, u32, u32, ?*const UpmixAbi) callconv(.C) ?*anyopaque, &lib, "nsp_pipeline_create_binaural_live");
                // A null handle alone cannot distinguish profile, upmix and
                // other creation failures. The native log has the cause.
                p.handle = create(capacity, z.ptr, @intFromBool(record orelse false), &cfg.base.base, @intFromBool(unified), @intFromEnum(slot_profile), upmix_ptr) orelse
                    return error.BinauralInitializationFailed;
            } else if (slot_profile == .standard) {
                const create = try u.symbol(Create, &lib, "nsp_pipeline_create_unified_v2");
                p.handle = create(capacity, @intFromBool(scaled), reference, filter_ptr, z.ptr, @intFromBool(record orelse false), @intFromBool(settings.enabled), settings.amount, settings.highpassHz, code, upmix_ptr);
            } else {
                const CreateProfile = *const fn (u32, u32, f64, ?[*:0]const u8, [*:0]const u8, u32, u32, f64, f64, u32, ?*const UpmixAbi, u32) callconv(.C) ?*anyopaque;
                const create = u.symbol(CreateProfile, &lib, "nsp_pipeline_create_unified_v3") catch return error.CompactSlotsUnavailable;
                p.handle = create(capacity, @intFromBool(scaled), reference, filter_ptr, z.ptr, @intFromBool(record orelse false), @intFromBool(settings.enabled), settings.amount, settings.highpassHz, code, upmix_ptr, @intFromEnum(slot_profile));
            }
        } else if (notebook) |filter_file| {
            const Create = *const fn (u32, u32, u32, f64, ?[*:0]const u8, [*:0]const u8, [*:0]const u8, u32, u32, f64, f64) callconv(.C) ?*anyopaque;
            const create_lsac = try u.symbol(Create, &lib, "nsp_pipeline_create_lsac_live");
            p.progressFn = try u.symbol(@TypeOf(p.progressFn.?), &lib, "nsp_pipeline_progress");
            const filter = try a.dupeZ(u8, filter_file);
            defer a.free(filter);
            const renderer = if (effective_lira) |value| try a.dupeZ(u8, value) else null;
            defer if (renderer) |value| a.free(value);
            const settings = bass orelse @import("desktop_playback.zig").NotebookBass{};
            p.handle = create_lsac(480, capacity, @intFromBool(scaled), reference, if (renderer) |value| value.ptr else null, filter.ptr, z.ptr, @intFromBool(record orelse false), @intFromBool(settings.enabled), settings.amount, settings.highpassHz);
        } else if (record) |enabled| {
            const CreateLive = *const fn (u32, u32, u32, u32, f64, ?[*:0]const u8, [*:0]const u8, u32) callconv(.C) ?*anyopaque;
            const create_live = try u.symbol(CreateLive, &lib, "nsp_pipeline_create_live");
            p.progressFn = try u.symbol(@TypeOf(p.progressFn.?), &lib, "nsp_pipeline_progress");
            const renderer_z = if (effective_lira) |value| try a.dupeZ(u8, value) else null;
            defer if (renderer_z) |value| a.free(value);
            p.handle = create_live(480, capacity, code, @intFromBool(scaled), reference, if (renderer_z) |value| value.ptr else null, z.ptr, @intFromBool(enabled));
        } else if (effective_lira) |renderer_dll| {
            const CreateSpatial = *const fn (u32, u32, [*:0]const u8, [*:0]const u8) callconv(.C) ?*anyopaque;
            const create_spatial = try u.symbol(CreateSpatial, &lib, "nsp_pipeline_create_spatial");
            const renderer_z = try a.dupeZ(u8, renderer_dll);
            defer a.free(renderer_z);
            p.handle = create_spatial(480, capacity, renderer_z.ptr, z.ptr);
        } else if (scaled) {
            const CreateMapping = *const fn (u32, u32, u32, u32, u32, f64, [*:0]const u8) callconv(.C) ?*anyopaque;
            const create_mapping = try u.symbol(CreateMapping, &lib, "nsp_pipeline_create_with_position_mapping");
            p.handle = create_mapping(480, capacity, 0, 0, 1, reference, z.ptr);
        } else {
            p.handle = p.create(480, capacity, 0, 0, z.ptr);
        }
        if (p.handle == null) return error.PipelineCreate;
        errdefer p.destroy(p.handle);
        p.lib = lib;
        p.dll_path = try a.dupe(u8, dll);
        return p;
    }
    pub fn enable(self: *Pipeline, value: bool) !void {
        if (self.enableFn(self.handle, @intFromBool(value)) != 0) return error.TelemetryEnable;
    }
    pub fn bindOutput(self: *Pipeline, stream: *@import("output_stream.zig").Stream) !void {
        const pool = @import("output_stream.zig");
        const Publish = *const @TypeOf(pool.publishPool);
        const Config = @import("output_processing.zig").NativeConfig;
        const Bind = *const fn (?*anyopaque, *const Config, Publish, ?*anyopaque) callconv(.C) c_int;
        const bind = try u.symbol(Bind, &self.lib, "nsp_pipeline_set_native_pool_output");
        const config = Config.from(stream.processing_config orelse return error.OutputNotConfigured);
        try stream.holdLibrary(self.dll_path);
        if (bind(self.handle, &config, pool.publishPool, stream) != 0) return error.OutputPoolBind;
    }
    pub fn aoipFault(self: *Pipeline) !u32 {
        const Fault = *const fn (?*anyopaque) callconv(.C) u32;
        const fault = try u.symbol(Fault, &self.lib, "nsp_pipeline_aoip_fault");
        return fault(self.handle);
    }
    pub fn bindAoipRoute(self: *Pipeline, processing: @import("output_processing.zig").Config, route: ?*anyopaque, source: u32) !void {
        const Config = @import("output_processing.zig").NativeConfig;
        const Bind = *const fn (?*anyopaque, *const Config, ?*anyopaque, u32) callconv(.C) c_int;
        const bind = try u.symbol(Bind, &self.lib, "nsp_pipeline_set_aoip_route");
        const config = Config.from(processing);
        if (bind(self.handle, &config, route, source) != 0) return error.OutputRouteBind;
    }
    pub const NativeConvolutionConfig = extern struct {
        size: u32 = @sizeOf(NativeConvolutionConfig),
        version: u32 = 1,
        enabled: u32,
        channel_file_count: u32,
        gain_db: f64,
        global_file: ?[*:0]const u8,
        channel_files: ?[*]const ?[*:0]const u8,
    };
    pub fn mapConvolutionError(rc: c_int) anyerror {
        return switch (rc) {
            -101 => error.ConvolutionFileReadFailed,
            -102 => error.InvalidConvolutionWav,
            -103 => error.UnsupportedConvolutionSampleRate,
            -104 => error.UnsupportedConvolutionFormat,
            -105 => error.ConvolutionChannelMismatch,
            -106 => error.InvalidConvolutionTapCount,
            -107 => error.NonFiniteConvolutionSample,
            -108 => error.ExcessiveConvolutionGain,
            -109 => error.InvalidBinauralConfig,
            -112 => error.BinauralSofaReadFailed,
            -113 => error.BinauralSofaTooLarge,
            -114 => error.BinauralSofaParseFailed,
            -115 => error.BinauralBrirReadFailed,
            -116 => error.BinauralBrirTooLarge,
            -117 => error.BinauralBrirDecayTrimUnsupported,
            -118 => error.BinauralBrirInvalidChannels,
            -119 => error.BinauralBrirParseFailed,
            else => error.OutputConvolutionUpdate,
        };
    }
    pub const ConvolutionSnapshot = struct {
        handle: ?*anyopaque,
        destroy_fn: *const fn (?*anyopaque) callconv(.C) void,
        max_taps: u32,

        pub fn deinit(self: *ConvolutionSnapshot) void {
            if (self.handle) |h| {
                self.handle = null;
                self.destroy_fn(h);
            }
        }
    };
    pub const PreparedLiveReload = struct {
        handle: ?*anyopaque,
        commit_fn: *const fn (?*anyopaque) callconv(.C) c_int,
        discard_fn: *const fn (?*anyopaque) callconv(.C) void,

        pub fn commit(self: *PreparedLiveReload) !void {
            const h = self.handle orelse return error.OutputDspUpdate;
            self.handle = null;
            const rc = self.commit_fn(h);
            if (rc != 0) return mapConvolutionError(rc);
        }

        pub fn discard(self: *PreparedLiveReload) void {
            if (self.handle) |h| {
                self.handle = null;
                self.discard_fn(h);
            }
        }
    };
    const MarshaledConvolutionConfig = struct {
        enabled: bool,
        gain_db: f64,
        count: usize,
        global_z: ?[:0]u8 = null,
        ch_z_owned: [32]?[:0]u8 = [_]?[:0]u8{null} ** 32,
        ch_ptrs: [32]?[*:0]const u8 = [_]?[*:0]const u8{null} ** 32,

        fn init(
            conv: @import("desktop_playback.zig").ConvolutionConfig,
            labels: []const []const u8,
        ) !MarshaledConvolutionConfig {
            var self = MarshaledConvolutionConfig{
                .enabled = conv.enabled,
                .gain_db = conv.gainDb,
                .count = @min(labels.len, 32),
            };
            errdefer self.deinit();

            if (conv.globalFile) |path| {
                if (path.len > 0) self.global_z = try a.dupeZ(u8, path);
            }
            if (conv.channelFiles) |ch_files| {
                for (0..self.count) |i| {
                    if (ch_files.get(labels[i])) |path| {
                        if (path.len > 0) {
                            const z = try a.dupeZ(u8, path);
                            self.ch_z_owned[i] = z;
                            self.ch_ptrs[i] = z.ptr;
                        }
                    }
                }
            }
            return self;
        }

        fn deinit(self: *MarshaledConvolutionConfig) void {
            if (self.global_z) |z| a.free(z);
            for (self.ch_z_owned) |maybe_z| {
                if (maybe_z) |z| a.free(z);
            }
        }

        fn nativeConfig(self: *const MarshaledConvolutionConfig) NativeConvolutionConfig {
            return .{
                .enabled = @intFromBool(self.enabled),
                .channel_file_count = @intCast(self.count),
                .gain_db = self.gain_db,
                .global_file = if (self.global_z) |z| z.ptr else null,
                .channel_files = if (self.count > 0) &self.ch_ptrs else null,
            };
        }
    };
    // Only mixed reloads use this envelope. Keep ordinary DSP callers on v3.
    const NativeOutputReloadConfig = extern struct {
        size: u32 = @sizeOf(NativeOutputReloadConfig),
        version: u32 = 4,
        dsp: *const @import("output_processing.zig").NativeConfig,
        headphones: *const binaural.Native,
    };
    const Capabilities = *const fn () callconv(.C) u32;
    const mixed_reload: u32 = 1 << 1;
    const binaural_v2: u32 = 1 << 2;
    const timed_tracking: u32 = 1 << 3;
    const multichannel_brir: u32 = 1 << 4;
    const profile_reload: u32 = 1 << 5;
    const brir_decay: u32 = 1 << 6;

    /// This is an initial prediction horizon, not a latency reading. Device
    /// negotiation follows pipeline creation. Include one requested period only
    /// if its frame count and rate are known. Croksor adds the sub-block offset.
    fn predictionUs(desktop: *const @import("desktop_playback.zig").Config) u32 {
        const stream = @import("output_stream.zig");
        const dsp = desktop.outputProcessing orelse @import("desktop_playback.zig").OutputProcessing{};
        const limiter_frames = if (!dsp.bypass and dsp.limiter.enabled) dsp.limiter.lookaheadFrames else 0;
        var seconds = stream.sourceSeconds(@as(u64, stream.binaural_delay_frames) + limiter_frames);
        const frames = if (std.mem.eql(u8, desktop.outputBackend, "wasapi"))
            if (desktop.wasapi) |device| device.periodFrames else 0
        else
            desktop.bufferFrames;
        // Shared WASAPI follows the system mix and therefore has no requested
        // rate. Its negotiated period is still part of the prediction horizon,
        // so use the renderer's source rate as the conservative conversion
        // basis until the device clock snapshot is available.
        const rate = desktop.requestedDeviceSampleRate() orelse @as(f64, stream.source_rate);
        if (std.math.isFinite(rate) and rate > 0) seconds += @as(f64, @floatFromInt(frames)) / rate;
        return @intFromFloat(@round(@min(seconds * std.time.us_per_s, 15_000)));
    }

    /// Keep full storage alive until the bridge returns. Preserve the v2 header
    /// unless tracking (v3) or measured-room shortening (v4) needs an extension.
    pub fn binauralCreationConfig(capabilities: ?Capabilities, desktop: *const @import("desktop_playback.zig").Config) !binaural.NativeV4 {
        const get = capabilities orelse return error.BinauralRendererUnavailable;
        const params = desktop.binaural orelse binaural.Settings{};
        try params.validate();
        var required = binaural_v2;
        if (params.headTracking.enabled) required |= timed_tracking;
        if (params.decayTrimS != null) required |= multichannel_brir | brir_decay;
        // Legacy matrices and Impulcifer both use WAV. The native loader
        // checks the channel layout on the same file handle used for import.
        if (params.brirFile) |path| {
            if (std.ascii.endsWithIgnoreCase(path, ".sofa")) required |= multichannel_brir;
        }
        if (get() & required != required) return error.BinauralRendererUnavailable;
        var cfg = binaural.NativeV3{ .base = params.native(), .prediction_us = 0 };
        if (params.headTracking.enabled) {
            cfg = params.nativeV3();
            cfg.prediction_us = predictionUs(desktop);
        }
        return binaural.NativeV4.init(cfg, params.decayTrimS);
    }

    pub fn binauralReloadConfig(capabilities: ?Capabilities, params: binaural.Native, trim: ?f32) !binaural.NativeV4 {
        // prepareLiveReload receives the v2 prefix by value. Forwarding a v3
        // header here would invite a read past the end of that copy.
        if (params.version != 2 or params.size != @sizeOf(binaural.Native)) return error.InvalidBinauralConfig;
        const get = capabilities orelse return error.BinauralReloadUnavailable;
        var required = mixed_reload | binaural_v2;
        var cfg = binaural.NativeV3{ .base = params, .prediction_us = 0 };
        if (params.sofa != null or params.brir != null) {
            required |= profile_reload;
            cfg.base.version = 3;
            cfg.base.size = @sizeOf(binaural.NativeV3);
            cfg.flags = 2; // Replace both profiles, preserve the tracking clock.
            // Empty strings are explicit removals inside the scheduler only.
            if (params.sofa) |path| {
                if (path[0] == 0) cfg.base.sofa = null;
            }
            if (params.brir) |path| {
                if (path[0] == 0) cfg.base.brir = null;
                if (std.ascii.endsWithIgnoreCase(std.mem.span(path), ".sofa")) required |= multichannel_brir;
            }
        }
        if (trim) |seconds| {
            if (cfg.base.brir == null or !std.math.isFinite(seconds) or seconds < 0) return error.InvalidBinauralConfig;
            required |= multichannel_brir | brir_decay;
        }
        if (get() & required != required) return error.BinauralReloadUnavailable;
        return binaural.NativeV4.init(cfg, trim);
    }
    pub fn loadConvolutionSnapshot(
        self: *Pipeline,
        conv: @import("desktop_playback.zig").ConvolutionConfig,
        labels: []const []const u8,
    ) !ConvolutionSnapshot {
        const CreateSnap = *const fn (*const NativeConvolutionConfig, u32, ?*u32, *?*anyopaque) callconv(.C) c_int;
        const DestroySnap = *const fn (?*anyopaque) callconv(.C) void;
        const create_snap = try u.symbol(CreateSnap, &self.lib, "nsp_convolution_snapshot_create");
        const destroy_snap = try u.symbol(DestroySnap, &self.lib, "nsp_convolution_snapshot_destroy");
        var marshaled = try MarshaledConvolutionConfig.init(conv, labels);
        defer marshaled.deinit();
        const native_cfg = marshaled.nativeConfig();
        var max_taps: u32 = 0;
        var handle: ?*anyopaque = null;
        const rc = create_snap(&native_cfg, @intCast(marshaled.count), &max_taps, &handle);
        if (rc != 0) return mapConvolutionError(rc);
        if (handle == null) return error.OutputConvolutionUpdate;
        return .{
            .handle = handle,
            .destroy_fn = destroy_snap,
            .max_taps = max_taps,
        };
    }
    pub fn prepareLiveReload(
        self: *Pipeline,
        processing: @import("output_processing.zig").Config,
        conv_snapshot: ?*const ConvolutionSnapshot,
        headphones: ?binaural.Native,
    ) !PreparedLiveReload {
        return self.prepareLiveReloadWithDecay(processing, conv_snapshot, headphones, null);
    }
    pub fn prepareLiveReloadWithDecay(
        self: *Pipeline,
        processing: @import("output_processing.zig").Config,
        conv_snapshot: ?*const ConvolutionSnapshot,
        headphones: ?binaural.Native,
        trim: ?f32,
    ) !PreparedLiveReload {
        const Config = @import("output_processing.zig").NativeConfig;
        const Prepare = *const fn (?*anyopaque, *const anyopaque, ?*const anyopaque, *?*anyopaque) callconv(.C) c_int;
        const Commit = *const fn (?*anyopaque) callconv(.C) c_int;
        const Discard = *const fn (?*anyopaque) callconv(.C) void;
        if (self.handle == null) return error.NoDspPipelineAvailable;
        if (trim != null and headphones == null) return error.InvalidBinauralConfig;
        const native: ?binaural.NativeV4 = if (headphones) |params|
            try binauralReloadConfig(self.lib.lookup(Capabilities, "nsp_pipeline_binaural_capabilities"), params, trim)
        else
            null;
        const prepare_fn = try u.symbol(Prepare, &self.lib, "nsp_pipeline_prepare_output_reload");
        const commit_fn = try u.symbol(Commit, &self.lib, "nsp_pipeline_commit_output_reload");
        const discard_fn = try u.symbol(Discard, &self.lib, "nsp_pipeline_discard_output_reload");
        const config = Config.from(processing);
        const snap_handle: ?*const anyopaque = if (conv_snapshot) |snap| snap.handle orelse return error.OutputConvolutionUpdate else null;
        var prepared_handle: ?*anyopaque = null;
        // The v4 envelope borrows the full allocation until prepare returns.
        const rc = if (native) |*cfg| blk: {
            const mixed = NativeOutputReloadConfig{ .dsp = &config, .headphones = &cfg.base.base };
            break :blk prepare_fn(self.handle, &mixed, snap_handle, &prepared_handle);
        } else prepare_fn(self.handle, &config, snap_handle, &prepared_handle);
        if (rc != 0) return mapConvolutionError(rc);
        if (prepared_handle == null) return error.OutputDspUpdate;
        return .{
            .handle = prepared_handle,
            .commit_fn = commit_fn,
            .discard_fn = discard_fn,
        };
    }
    pub fn setOutputConvolution(
        self: *Pipeline,
        conv: @import("desktop_playback.zig").ConvolutionConfig,
        labels: []const []const u8,
    ) !u32 {
        const SetConv = *const fn (?*anyopaque, *const NativeConvolutionConfig, ?*u32) callconv(.C) c_int;
        const set_conv = try u.symbol(SetConv, &self.lib, "nsp_pipeline_set_output_convolution");
        var marshaled = try MarshaledConvolutionConfig.init(conv, labels);
        defer marshaled.deinit();
        const native_cfg = marshaled.nativeConfig();
        var max_taps: u32 = 0;
        const rc = set_conv(self.handle, &native_cfg, &max_taps);
        if (rc != 0) return mapConvolutionError(rc);
        return max_taps;
    }
    pub fn setTestSignal(self: *Pipeline, config: @import("output_processing.zig").TestSignalConfig) !void {
        const TestSignalConfig = @import("output_processing.zig").TestSignalConfig;
        const SetTestSignal = *const fn (?*anyopaque, *const TestSignalConfig) callconv(.C) c_int;
        const set_fn = try u.symbol(SetTestSignal, &self.lib, "nsp_pipeline_set_test_signal");
        if (set_fn(self.handle, &config) != 0) return error.TestSignalUpdate;
    }
    pub fn finish(self: *Pipeline) !std.json.Parsed(u.Value) {
        const size = self.finishFn(self.handle, null, 0);
        if (size == 0 or size > 1024 * 1024) return error.PipelineFinish;
        self.finished = true; // native finish has joined renderer and sink/writer
        const bytes = try a.alloc(u8, size);
        defer a.free(bytes);
        if (self.finishFn(self.handle, bytes.ptr, size) != size) return error.PipelineFinish;
        return u.parse(std.mem.sliceTo(bytes, 0));
    }
    pub fn close(self: *Pipeline) void {
        self.destroy(self.handle);
        self.handle = null;
        self.lib.close();
        a.free(self.dll_path);
    }
};

test "mixed reload ABI requires explicit support from the loaded bridge" {
    const Fake = struct {
        fn legacy() callconv(.C) u32 {
            return 3;
        }
        fn v2Only() callconv(.C) u32 {
            return 4;
        }
        fn mixed() callconv(.C) u32 {
            return 0x86;
        }
    };
    try std.testing.expectEqual(@as(usize, 24), @sizeOf(Pipeline.NativeOutputReloadConfig));
    try std.testing.expectEqual(@as(usize, 8), @offsetOf(Pipeline.NativeOutputReloadConfig, "dsp"));
    try std.testing.expectEqual(@as(usize, 16), @offsetOf(Pipeline.NativeOutputReloadConfig, "headphones"));
    try std.testing.expectError(error.BinauralRendererUnavailable, Pipeline.binauralCreationConfig(null, &.{}));
    try std.testing.expectError(error.BinauralRendererUnavailable, Pipeline.binauralCreationConfig(&Fake.legacy, &.{}));
    _ = try Pipeline.binauralCreationConfig(&Fake.v2Only, &.{});
    _ = try Pipeline.binauralCreationConfig(&Fake.mixed, &.{});
    const params = (binaural.Settings{}).native();
    try std.testing.expectError(error.BinauralReloadUnavailable, Pipeline.binauralReloadConfig(null, params, null));
    try std.testing.expectError(error.BinauralReloadUnavailable, Pipeline.binauralReloadConfig(&Fake.legacy, params, null));
    try std.testing.expectError(error.BinauralReloadUnavailable, Pipeline.binauralReloadConfig(&Fake.v2Only, params, null));
    _ = try Pipeline.binauralReloadConfig(&Fake.mixed, params, null);
}

test "mapConvolutionError maps binaural reload error codes to dedicated Zig errors" {
    const cases = .{
        .{ @as(c_int, -109), error.InvalidBinauralConfig, "InvalidBinauralConfig" },
        .{ @as(c_int, -112), error.BinauralSofaReadFailed, "BinauralSofaReadFailed" },
        .{ @as(c_int, -113), error.BinauralSofaTooLarge, "BinauralSofaTooLarge" },
        .{ @as(c_int, -114), error.BinauralSofaParseFailed, "BinauralSofaParseFailed" },
        .{ @as(c_int, -115), error.BinauralBrirReadFailed, "BinauralBrirReadFailed" },
        .{ @as(c_int, -116), error.BinauralBrirTooLarge, "BinauralBrirTooLarge" },
        .{ @as(c_int, -117), error.BinauralBrirDecayTrimUnsupported, "BinauralBrirDecayTrimUnsupported" },
        .{ @as(c_int, -118), error.BinauralBrirInvalidChannels, "BinauralBrirInvalidChannels" },
        .{ @as(c_int, -119), error.BinauralBrirParseFailed, "BinauralBrirParseFailed" },
    };
    inline for (cases) |entry| {
        const mapped = Pipeline.mapConvolutionError(entry[0]);
        try std.testing.expectEqual(@as(anyerror, entry[1]), mapped);
        try std.testing.expectEqualStrings(entry[2], @errorName(mapped));
    }
}

pub const Receiver = struct {
    send: std.DynLib,
    lib: std.DynLib,
    link: ?*anyopaque,
    handle: ?*anyopaque,
    closeLink: *const fn (?*anyopaque) callconv(.C) void,
    finishFn: *const fn (?*anyopaque, ?[*]u8, usize) callconv(.C) usize,
    destroy: *const fn (?*anyopaque) callconv(.C) c_int,
    received: *const fn (?*anyopaque) callconv(.C) u64,
    failed: *const fn (?*anyopaque) callconv(.C) c_int,
    mapping: []const u8,
    event: []const u8,
    pub fn init(root: []const u8, pid: u32, pipelines: []Pipeline, fullTiming: bool, unified: bool, autoPrimary: bool, rawStreamStats: bool) !Receiver {
        const sendPath = try u.join(&.{ root, "build/native-send/nsp_native_send.dll" });
        defer a.free(sendPath);
        const receiverPath = try u.join(&.{ root, "build/nsp-product/receiver/release/nsp_native_receiver.dll" });
        defer a.free(receiverPath);
        var send = try u.library(sendPath);
        errdefer send.close();
        var lib = try u.library(receiverPath);
        errdefer lib.close();
        var self: Receiver = undefined;
        const open = try u.symbol(*const fn ([*:0]const u16, [*:0]const u16, c_int) callconv(.C) ?*anyopaque, &send, "nsp_link_open");
        self.closeLink = try u.symbol(@TypeOf(self.closeLink), &send, "nsp_link_close");
        self.finishFn = try u.symbol(@TypeOf(self.finishFn), &lib, "nsp_receiver_finish");
        self.destroy = try u.symbol(@TypeOf(self.destroy), &lib, "nsp_receiver_destroy");
        self.received = try u.symbol(@TypeOf(self.received), &lib, "nsp_receiver_received");
        self.failed = try u.symbol(@TypeOf(self.failed), &lib, "nsp_receiver_failed");
        const start = try u.symbol(*const fn ([*:0]const u16, [*:0]const u16, [*]?*anyopaque, u32, *const anyopaque, u32, u32, u32) callconv(.C) ?*anyopaque, &lib, if (unified) "nsp_receiver_start_priority_leased" else if (fullTiming) "nsp_receiver_start_priority_full" else "nsp_receiver_start_priority");
        const submit = if (unified)
            try u.symbol(*const anyopaque, &pipelines[0].lib, "nsp_pipeline_submit_input_leased")
        else if (fullTiming)
            try u.symbol(*const anyopaque, &pipelines[0].lib, "nsp_pipeline_submit_timed")
        else
            @as(*const anyopaque, @ptrCast(pipelines[0].submit));
        var ownSession: u32 = 0;
        var targetSession: u32 = 0;
        if (c.ProcessIdToSessionId(c.GetCurrentProcessId(), &ownSession) == 0 or c.ProcessIdToSessionId(pid, &targetSession) == 0) return error.ProcessSession;
        const prefix = if (ownSession == targetSession) "Local" else "Global";
        var nonce: [16]u8 = undefined;
        std.crypto.random.bytes(&nonce);
        self.mapping = try u.fmt("{s}\\NSP-{s}", .{ prefix, std.fmt.fmtSliceHexLower(&nonce) });
        self.event = try u.fmt("{s}\\NSP-event-{s}", .{ prefix, std.fmt.fmtSliceHexLower(&nonce) });
        const name = try u.wide(self.mapping);
        defer a.free(name);
        const event = try u.wide(self.event);
        defer a.free(event);
        self.link = open(name.ptr, event.ptr, 1);
        if (self.link == null) return error.MappingCreate;
        errdefer self.closeLink(self.link);
        var handles: [8]?*anyopaque = undefined;
        const route_count: usize = if (unified) 8 else 4;
        for (handles[0..route_count], 0..) |*handle, i| handle.* = if (unified) try pipelines[0].input(@intCast(i)) else pipelines[i].handle;
        self.handle = start(name.ptr, event.ptr, &handles, @intCast(route_count), submit, 480, (if (fullTiming) @as(u32, 3) else 2) | (if (unified) @as(u32, 4) else 0) | (if (autoPrimary) @as(u32, 8) else 0) | (if (rawStreamStats) @as(u32, 16) else 0), 500);
        if (self.handle == null) return error.ReceiverStart;
        self.send = send;
        self.lib = lib;
        return self;
    }
    pub fn finish(self: *Receiver) !std.json.Parsed(u.Value) {
        const size = self.finishFn(self.handle, null, 0);
        if (size == 0 or size > 1024 * 1024) return error.ReceiverStillRunning;
        const bytes = try a.alloc(u8, size);
        defer a.free(bytes);
        if (self.finishFn(self.handle, bytes.ptr, size) != size) return error.ReceiverReport;
        return u.parse(std.mem.sliceTo(bytes, 0));
    }
    pub fn routeStatus(self: *Receiver, buffer: []u8) !std.json.Parsed(u.Value) {
        const Query = *const fn (?*anyopaque, [*]u8, usize) callconv(.C) usize;
        const query = try u.symbol(Query, &self.lib, "nsp_receiver_route_status");
        const size = query(self.handle, buffer.ptr, buffer.len);
        if (size == 0 or size > buffer.len) return error.ReceiverStatusUnavailable;
        return u.parse(buffer[0..size]);
    }
    pub fn close(self: *Receiver) !void {
        if (self.destroy(self.handle) != 0) return error.ReceiverStillRunning;
        self.closeLink(self.link);
        self.lib.close();
        self.send.close();
        self.handle = null;
    }
};
