//! Supperware MIDI input. Use a stable device interface path, never an
//! ordinal or the truncated WinMM display name. Only the tracker thread owns
//! the input port. The list command queries metadata and never opens a port.
const std = @import("std");
const u = @import("common.zig");
const c = u.c;
const protocols = @import("tracker_protocols.zig");
const HeadPose = @import("binaural.zig").HeadPose;
const WINAPI = std.os.windows.WINAPI;

// mmsystem.h includes mmeapi.h under #pragma pack(1). Keep Win64 offsets
// explicit: translate-c can emit aligned pointers after the dwFlags field.
const Header = extern struct {
    data: [*]u8 align(1),
    length: u32 align(1),
    recorded: u32 align(1) = 0,
    user: usize align(1) = 0,
    flags: u32 align(1) = 0,
    next: ?*Header align(1) = null,
    reserved: usize align(1) = 0,
    offset: u32 align(1) = 0,
    driver: [8]usize align(1) = .{0} ** 8,
};
const Caps = extern struct {
    manufacturer: u16,
    product: u16,
    version: u32,
    name: [32]u16,
    support: u32,
};
comptime {
    if (@sizeOf(Header) != 112 or @offsetOf(Header, "next") != 28 or @offsetOf(Header, "driver") != 48 or @sizeOf(Caps) != 76)
        @compileError("WinMM requires the packed Windows x64 MIDIHDR and MIDIINCAPSW layouts.");
}

// mmddk.h and mmsyscom.h. Both DRV_QUERY messages take a numeric input ID,
// not an open handle. The returned path length includes its UTF-16 terminator.
const query_interface = 0x0800 + 12;
const query_interface_size = 0x0800 + 13;
const callback_thread = 0x00020000;
const mim_open = 0x3c1;
const mim_close = 0x3c2;
const mim_long_data = 0x3c4;
const mim_long_error = 0x3c6;
const mhdr_done = 1;
const mhdr_inqueue = 4;
const midi_out_default: u32 = 0xffff_ffff;

const Operation = *const fn (usize) callconv(WINAPI) u32;
const BufferOperation = *const fn (usize, *Header, u32) callconv(WINAPI) u32;
const OutHeader = extern struct {
    data: [*]u8 align(1),
    length: u32 align(1),
    recorded: u32 align(1) = 0,
    user: usize align(1) = 0,
    flags: u32 align(1) = 0,
    next: ?*OutHeader align(1) = null,
    reserved: usize align(1) = 0,
};
const OutBufferOperation = *const fn (usize, *OutHeader, u32) callconv(WINAPI) u32;
const Api = struct {
    midiInGetNumDevs: *const fn () callconv(WINAPI) u32,
    midiInGetDevCapsW: *const fn (usize, *Caps, u32) callconv(WINAPI) u32,
    midiInMessage: *const fn (usize, u32, usize, usize) callconv(WINAPI) u32,
    midiInOpen: *const fn (*usize, u32, usize, usize, u32) callconv(WINAPI) u32,
    midiInGetID: *const fn (usize, *u32) callconv(WINAPI) u32,
    midiInPrepareHeader: BufferOperation,
    midiInUnprepareHeader: BufferOperation,
    midiInAddBuffer: BufferOperation,
    midiInStart: Operation,
    midiInStop: Operation,
    midiInReset: Operation,
    midiInClose: Operation,
    // Optional because some minimal WinMM shims expose input only. Sensor
    // enable is best effort and never prevents opening the selected input.
    midiOutOpen: ?*const fn (*usize, u32, usize, usize, u32) callconv(WINAPI) u32 = null,
    midiOutPrepareHeader: ?OutBufferOperation = null,
    midiOutUnprepareHeader: ?OutBufferOperation = null,
    midiOutLongMsg: ?OutBufferOperation = null,
    midiOutReset: ?Operation = null,
    midiOutClose: ?Operation = null,
};

const Library = struct {
    dll: ?std.DynLib,
    api: Api,

    fn load() !Library {
        const handle = c.LoadLibraryExW(std.unicode.utf8ToUtf16LeStringLiteral("winmm.dll"), null, c.LOAD_LIBRARY_SEARCH_SYSTEM32) orelse return error.MidiLibrary;
        var dll = std.DynLib{ .inner = .{ .dll = @ptrCast(handle) } };
        errdefer dll.close();
        var api: Api = undefined;
        inline for (std.meta.fields(Api)) |field| {
            if (comptime std.mem.startsWith(u8, field.name, "midiOut")) {
                const optional = @typeInfo(field.type).Optional;
                @field(api, field.name) = u.symbol(optional.child, &dll, field.name) catch null;
            } else {
                @field(api, field.name) = try u.symbol(field.type, &dll, field.name);
            }
        }
        return .{ .dll = dll, .api = api };
    }

    fn close(self: *Library) void {
        if (self.dll) |*dll| dll.close();
        self.dll = null;
    }
};

const max_path = @import("binaural.zig").HeadTracking.max_midi_path;
const validPath = @import("binaural.zig").HeadTracking.validMidiDevice;

/// Drivers without a readable interface ID cannot be selected safely.
fn pathAt(api: Api, id: u32, out: *[3 * max_path]u8) ?[]const u8 {
    var wide: [max_path + 1]u16 = undefined;
    var bytes: u32 = 0;
    if (api.midiInMessage(id, query_interface_size, @intFromPtr(&bytes), 0) != 0 or
        bytes < 2 or bytes > @sizeOf(@TypeOf(wide)) or bytes % 2 != 0) return null;
    const path = wide[0 .. bytes / 2];
    @memset(path, 0xffff);
    if (api.midiInMessage(id, query_interface, @intFromPtr(&wide), bytes) != 0 or path[path.len - 1] != 0) return null;
    const n = std.unicode.utf16LeToUtf8(out, path[0 .. path.len - 1]) catch return null;
    return if (validPath(out[0..n])) out[0..n] else null;
}

fn find(api: Api, wanted: []const u8) !u32 {
    if (!validPath(wanted)) return error.InvalidMidiDevice;
    var match: ?u32 = null;
    var scratch: [3 * max_path]u8 = undefined;
    for (0..api.midiInGetNumDevs()) |index| {
        const path = pathAt(api, @intCast(index), &scratch) orelse continue;
        if (!std.ascii.eqlIgnoreCase(wanted, path)) continue;
        if (match != null) return error.AmbiguousMidiDevice;
        match = @intCast(index);
    }
    return match orelse error.MidiDeviceUnavailable;
}

fn describe(api: Api, allocator: std.mem.Allocator) ![]u8 {
    var arena = std.heap.ArenaAllocator.init(allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const Device = struct { name: []const u8, midiDevice: ?[]const u8, selectable: bool };
    const devices = try a.alloc(Device, api.midiInGetNumDevs());
    for (devices, 0..) |*device, index| {
        var caps = std.mem.zeroes(Caps);
        const has_name = api.midiInGetDevCapsW(index, &caps, @sizeOf(Caps)) == 0;
        var scratch: [3 * max_path]u8 = undefined;
        const id = pathAt(api, @intCast(index), &scratch);
        device.* = .{
            .name = if (has_name) std.unicode.utf16LeToUtf8Alloc(a, std.mem.sliceTo(&caps.name, 0)) catch |err| switch (err) {
                error.OutOfMemory => return err,
                else => "",
            } else "",
            .midiDevice = if (id) |path| try a.dupe(u8, path) else null,
            .selectable = id != null,
        };
        if (id) |path| for (devices[0..index]) |*previous| {
            if (std.ascii.eqlIgnoreCase(path, previous.midiDevice orelse continue)) {
                previous.selectable = false;
                device.selectable = false;
            }
        };
    }
    return std.json.stringifyAlloc(allocator, .{ .devices = devices, .inputsOpened = false }, .{});
}

/// Shared by the explicit CLI and Web picker actions. Only read metadata.
pub fn listInputs(allocator: std.mem.Allocator) ![]u8 {
    var library = try Library.load();
    defer library.close();
    return describe(library.api, allocator);
}

pub fn listCommand(args: []const []const u8) !void {
    const out = std.io.getStdOut().writer();
    if (args.len == 3 and std.mem.eql(u8, args[2], "--help")) {
        try out.writeAll(
            \\merula-scheduler list-tracker-midi
            \\List WinMM inputs as JSON without opening a device. Use the midiDevice
            \\of a selectable Supperware input with binaural.headTracking.source "midi".
            \\The input must already transmit quaternion SysEx (40/01).
            \\
        );
        return;
    }
    if (args.len != 2) return error.UnexpectedMidiListOption;
    const bytes = try listInputs(u.a);
    defer u.a.free(bytes);
    try out.print("{s}\n", .{bytes});
}

// SysEx can cross input buffers. A fresh F0 starts a new packet and an
// invalid status byte aborts the unfinished one. Real-time MIDI bytes do
// not count towards the payload.
const Framer = struct {
    packet: [15]u8 = undefined,
    used: usize = 0,
    began_ns: u64 = 0,

    fn reject(self: *Framer, stats: *protocols.ProtocolStats) void {
        stats.received +|= 1;
        stats.rejected +|= 1;
        self.used = 0;
    }

    fn feed(self: *Framer, data: []const u8, now: u64, stats: *protocols.ProtocolStats) ?HeadPose {
        var latest: ?HeadPose = null;
        if (self.used != 0 and now -| self.began_ns > 100 * std.time.ns_per_ms) {
            stats.received +|= 1;
            stats.stale +|= 1;
            self.used = 0;
        }
        for (data) |byte| {
            if (byte >= 0xf8) continue;
            if (byte == 0xf0) {
                if (self.used != 0) self.reject(stats);
                self.packet[0] = byte;
                self.used = 1;
                self.began_ns = now;
                continue;
            }
            if (self.used == 0) continue;
            if ((byte >= 0x80 and byte != 0xf7) or self.used == self.packet.len) {
                self.reject(stats);
                continue;
            }
            self.packet[self.used] = byte;
            self.used += 1;
            if (byte != 0xf7) continue;
            if (protocols.parseSupperwareSysEx(self.packet[0..self.used], now)) |pose| {
                stats.received +|= 1;
                latest = pose;
                self.used = 0;
            } else {
                self.reject(stats);
            }
        }
        return latest;
    }
};

const Buffer = struct {
    header: Header align(8),
    bytes: [64]u8,
};
const buffer_count = 8;

// CALLBACK_THREAD posts to the dedicated tracker thread. No WinMM callback
// ever points into Zig code or accesses a session after shutdown.
fn nextMessage() ?c.MSG {
    var msg: c.MSG = undefined;
    // This worker has no windows. Keep unrelated messages queued.
    return if (c.PeekMessageW(&msg, null, mim_open, mim_long_error, c.PM_REMOVE) != 0) msg else null;
}

const Port = struct {
    library: Library,
    handle: usize = 0,
    buffers: [buffer_count]Buffer = undefined,
    prepared: usize = 0,
    path: [max_path]u8 = undefined,
    path_len: usize = 0,
    next_retired: ?*Port = null,

    fn checkIdentity(self: *Port, path: []const u8) !void {
        var id: u32 = undefined;
        const api = self.library.api;
        if (api.midiInGetID(self.handle, &id) != 0) return error.MidiDeviceRemoved;
        var scratch: [3 * max_path]u8 = undefined;
        const current = pathAt(api, id, &scratch) orelse return error.MidiDeviceRemoved;
        if (!std.ascii.eqlIgnoreCase(path, current)) return error.MidiDeviceChanged;
    }

    fn queue(self: *Port, header: *Header) !void {
        header.recorded = 0;
        if (self.library.api.midiInAddBuffer(self.handle, header, @sizeOf(Header)) != 0) return error.MidiQueue;
    }

    fn start(self: *Port, path: []const u8) !void {
        const api = self.library.api;
        const id = try find(api, path);
        self.path_len = path.len;
        @memcpy(self.path[0..path.len], path);
        // Peek creates the thread queue before the driver posts MM_MIM_OPEN.
        // Discard notifications left by a recently disconnected port.
        for (0..128) |_| {
            if (nextMessage() == null) break;
        } else return error.MidiBacklog;
        var handle: usize = 0;
        if (api.midiInOpen(&handle, id, c.GetCurrentThreadId(), 0, callback_thread) != 0 or handle == 0) return error.MidiOpen;
        self.handle = handle;
        // Recheck after open: the device index may have changed since find().
        try self.checkIdentity(path);
        for (&self.buffers) |*buffer| {
            buffer.header = .{ .data = &buffer.bytes, .length = buffer.bytes.len };
            if (api.midiInPrepareHeader(handle, &buffer.header, @sizeOf(Header)) != 0) return error.MidiPrepare;
            self.prepared += 1;
            try self.queue(&buffer.header);
        }
        if (api.midiInStart(handle) != 0) return error.MidiStart;
        sendSensorEnable(api);
    }

    fn release(self: *Port) bool {
        const api = self.library.api;
        if (self.handle != 0) {
            _ = api.midiInStop(self.handle);
            _ = api.midiInReset(self.handle);
            // Reset returns all queued headers. Do not free pinned storage
            // while a failing driver may still own a buffer.
            while (self.prepared > 0) {
                const header = &self.buffers[self.prepared - 1].header;
                if (api.midiInUnprepareHeader(self.handle, header, @sizeOf(Header)) == 65) return false; // MIDIERR_STILLPLAYING
                self.prepared -= 1;
            }
            const rc = api.midiInClose(self.handle);
            if (rc != 0 and rc != 5) return false; // MMSYSERR_INVALHANDLE on unplug
        }
        self.library.close();
        u.a.destroy(self);
        return true;
    }
};

fn sendSensorEnable(api: Api) void {
    const open = api.midiOutOpen orelse return;
    const prepare = api.midiOutPrepareHeader orelse return;
    const send = api.midiOutLongMsg orelse return;
    const unprepare = api.midiOutUnprepareHeader orelse return;
    const close = api.midiOutClose orelse return;
    var handle: usize = 0;
    if (open(&handle, midi_out_default, 0, 0, 0) != 0 or handle == 0) return;
    defer _ = close(handle);
    var bytes = [_]u8{ 0xf0, 0x00, 0x21, 0x42, 0x00, 0x00, 0x48, 0x01, 0x05, 0xf7 };
    var header = OutHeader{ .data = &bytes, .length = bytes.len };
    if (prepare(handle, &header, @sizeOf(OutHeader)) != 0) return;
    defer _ = unprepare(handle, &header, @sizeOf(OutHeader));
    if (send(handle, &header, @sizeOf(OutHeader)) != 0) return;
    // This is an optional device hint. Give WinMM a short bounded window to
    // complete the transfer, then close even when the output is busy.
    const deadline = c.GetTickCount64() + 50;
    const flags: *volatile u32 = @ptrCast(@alignCast(&header.flags));
    while (flags.* & mhdr_done == 0 and c.GetTickCount64() < deadline) c.Sleep(1);
    if (api.midiOutReset) |reset| _ = reset(handle);
}

// A failed reset or close must not cause a use-after-free or an unbounded
// allocation on every reconnect. Retry that cleanup before the next open.
var retired: ?*Port = null;
var retire_lock = std.Thread.Mutex{};

fn retire(port: *Port) void {
    if (port.release()) return;
    retire_lock.lock();
    defer retire_lock.unlock();
    port.next_retired = retired;
    retired = port;
}

fn finishRetirement() !void {
    retire_lock.lock();
    defer retire_lock.unlock();
    while (retired) |old| {
        const next = old.next_retired;
        if (!old.release()) return error.MidiBusy;
        retired = next;
    }
}

pub const Reader = struct {
    port: *Port,
    framer: Framer = .{},
    stats: protocols.ProtocolStats = .{},
    checked_ns: u64 = 0,

    pub fn init(midi_device: []const u8) !Reader {
        if (!validPath(midi_device)) return error.InvalidMidiDevice;
        try finishRetirement();
        return open(try Library.load(), midi_device);
    }

    fn open(library: Library, path: []const u8) !Reader {
        const port = u.a.create(Port) catch |err| {
            var dll = library;
            dll.close();
            return err;
        };
        port.* = .{ .library = library };
        errdefer retire(port);
        try port.start(path);
        return .{ .port = port };
    }

    pub fn deinit(self: *Reader) void {
        retire(self.port);
    }

    fn complete(self: *Reader, msg: c.MSG, now_ms: u32, timestamp_ns: u64) !?HeadPose {
        // Never dereference a pointer taken from the public message queue.
        for (&self.port.buffers) |*buffer| {
            const header = &buffer.header;
            if (@intFromPtr(header) != @as(usize, @bitCast(msg.lParam))) continue;
            const flags = @as(*volatile u32, @alignCast(&header.flags)).*;
            if (flags & (mhdr_done | mhdr_inqueue) != mhdr_done) return null;
            var pose: ?HeadPose = null;
            // MSG.time and GetTickCount share a wrapping millisecond clock.
            // Use it only to discard stale backlog, never as a QPC timestamp.
            const delay_ms = now_ms -% msg.time;
            if (msg.message == mim_long_error or header.recorded > buffer.bytes.len or header.recorded == 0) {
                self.framer.reject(&self.stats);
            } else if (delay_ms > 100 and delay_ms < 0x8000_0000) {
                self.framer.used = 0;
                self.stats.received +|= 1;
                self.stats.stale +|= 1;
            } else {
                pose = self.framer.feed(buffer.bytes[0..header.recorded], timestamp_ns, &self.stats);
            }
            try self.port.queue(header);
            return pose;
        }
        return null;
    }

    /// WinMM posts completion messages to this thread because the input was
    /// opened with CALLBACK_THREAD. Let the scheduler sleep until either a
    /// message arrives or the bounded 20 ms cadence expires.
    pub fn wait(self: *Reader) !bool {
        _ = self;
        const result = c.MsgWaitForMultipleObjectsEx(0, null, 20, c.QS_POSTMESSAGE, c.MWMO_INPUTAVAILABLE);
        if (result == c.WAIT_TIMEOUT) return false;
        if (result == c.WAIT_OBJECT_0) return true;
        return error.MidiWait;
    }

    pub fn read(self: *Reader, timestamp_ns: u64) !?HeadPose {
        if (timestamp_ns -| self.checked_ns >= std.time.ns_per_s) {
            try self.port.checkIdentity(self.port.path[0..self.port.path_len]);
            self.checked_ns = timestamp_ns;
        }
        var newest: ?HeadPose = null;
        for (0..128) |_| {
            const msg = nextMessage() orelse return newest;
            if (msg.wParam != self.port.handle) continue;
            if (msg.message == mim_close) return error.MidiDeviceRemoved;
            if (msg.message != mim_long_data and msg.message != mim_long_error) continue;
            if (try self.complete(msg, c.GetTickCount(), timestamp_ns)) |pose| newest = pose;
        }
        // Timeout and shutdown remain bounded even on a flooded queue. A
        // saturated queue still returns the newest valid pose seen in this
        // bounded batch instead of discarding it at the 128-message limit.
        return newest;
    }
};

// Fake driver. It posts real Win32 completion messages to the test's own
// thread, without calling WinMM to enumerate, open or change any device.
const Fake = struct {
    const wanted = "\\\\?\\usb#vid_0123&pid_4567#测试";
    const other = "\\\\?\\usb#other";
    const port = 0x1357;
    const device_name = "Supperware fixture";
    const identity = [_]u8{ 0xf0, 0, 0x21, 0x42, 0x40, 1, 16, 0, 0, 0, 0, 0, 0, 0, 0xf7 };
    const rotated = [_]u8{ 0xf0, 0, 0x21, 0x42, 0x40, 1, 8, 0, 0x78, 0, 8, 0, 8, 0, 0xf7 };
    const Mode = enum { normal, duplicate, wrong_size, missing_terminator, change_after_open, removed, queue_failure, start_failure, busy_release };
    threadlocal var state: Fake = .{};

    mode: Mode = .normal,
    opens: usize = 0,
    closes: usize = 0,
    starts: usize = 0,
    resets: usize = 0,
    prepared: usize = 0,
    queue_calls: usize = 0,

    fn library(mode: Mode) Library {
        state = .{ .mode = mode };
        return .{ .dll = null, .api = .{
            .midiInGetNumDevs = count,
            .midiInGetDevCapsW = caps,
            .midiInMessage = query,
            .midiInOpen = open,
            .midiInGetID = getId,
            .midiInPrepareHeader = prepare,
            .midiInUnprepareHeader = unprepare,
            .midiInAddBuffer = add,
            .midiInStart = start,
            .midiInStop = stop,
            .midiInReset = reset,
            .midiInClose = close,
        } };
    }

    fn count() callconv(WINAPI) u32 {
        return 3;
    }
    fn caps(_: usize, out: *Caps, size: u32) callconv(WINAPI) u32 {
        if (size != @sizeOf(Caps)) return 1;
        const name = std.unicode.utf8ToUtf16LeStringLiteral(device_name);
        @memcpy(out.name[0..name.len], name);
        return 0;
    }
    fn query(id: usize, req: u32, ptr: usize, size: usize) callconv(WINAPI) u32 {
        if (id == 2) return 8; // Driver without a stable ID.
        const path: [:0]const u16 = if (id == 1 or state.mode == .duplicate)
            std.unicode.utf8ToUtf16LeStringLiteral(wanted)
        else
            std.unicode.utf8ToUtf16LeStringLiteral(other);
        const bytes = (path.len + 1) * 2;
        switch (req) {
            query_interface_size => {
                const out: *u32 = @ptrFromInt(ptr);
                out.* = if (state.mode == .wrong_size) 4095 else @intCast(bytes);
            },
            query_interface => {
                if (size != bytes) return 1;
                const out: [*]u16 = @ptrFromInt(ptr);
                @memcpy(out[0..path.len], path);
                if (state.mode != .missing_terminator) out[path.len] = 0;
            },
            else => return 1,
        }
        return 0;
    }
    fn open(handle: *usize, id: u32, callback: usize, instance: usize, kind: u32) callconv(WINAPI) u32 {
        state.opens += 1;
        if (id != 1 or callback != c.GetCurrentThreadId() or instance != 0 or kind != callback_thread) return 1;
        handle.* = port;
        return 0;
    }
    fn getId(handle: usize, id: *u32) callconv(WINAPI) u32 {
        if (handle != port or state.mode == .removed) return 5;
        id.* = if (state.mode == .change_after_open) 0 else 1;
        return 0;
    }
    fn prepare(_: usize, header: *Header, size: u32) callconv(WINAPI) u32 {
        if (size != 112 or header.flags != 0) return 1;
        state.prepared += 1;
        header.flags = 2;
        return 0;
    }
    fn unprepare(_: usize, header: *Header, _: u32) callconv(WINAPI) u32 {
        if (state.mode == .busy_release) return 65;
        state.prepared -= 1;
        header.flags = 0;
        return 0;
    }
    fn add(_: usize, header: *Header, _: u32) callconv(WINAPI) u32 {
        if (state.mode == .queue_failure and state.queue_calls == 3) return 1;
        if (header.recorded != 0 or header.flags & mhdr_inqueue != 0) return 1;
        state.queue_calls += 1;
        header.flags = 2 | mhdr_inqueue;
        return 0;
    }
    fn start(_: usize) callconv(WINAPI) u32 {
        state.starts += 1;
        return if (state.mode == .start_failure) 1 else 0;
    }
    fn stop(_: usize) callconv(WINAPI) u32 {
        return 0;
    }
    fn reset(_: usize) callconv(WINAPI) u32 {
        state.resets += 1;
        return 0;
    }
    fn close(_: usize) callconv(WINAPI) u32 {
        state.closes += 1;
        return 0;
    }
    fn post(msg: u32, address: usize) !void {
        if (c.PostThreadMessageW(c.GetCurrentThreadId(), msg, port, @bitCast(address)) == 0) return error.PostMidiMessage;
    }
    fn complete(reader: *Reader, index: usize, data: []const u8, msg: u32) !void {
        const header = &reader.port.buffers[index].header;
        try std.testing.expect(header.flags & mhdr_inqueue != 0);
        @memcpy(header.data[0..data.len], data);
        header.recorded = @intCast(data.len);
        header.flags = 2 | mhdr_done;
        try post(msg, @intFromPtr(header));
    }
};

test "WinMM resolves only system exports without calling any MIDI endpoint" {
    var lib = try Library.load();
    defer lib.close();
    try std.testing.expect(lib.dll != null);
}

test "WinMM list and exact UTF-8 selection never use an ordinal or display name as a fallback" {
    const allocator = std.testing.allocator;
    const api = Fake.library(.normal).api;
    const result = try describe(api, allocator);
    defer allocator.free(result);
    var parsed = try std.json.parseFromSlice(std.json.Value, allocator, result, .{});
    defer parsed.deinit();
    const entries = parsed.value.object.get("devices").?.array.items;
    try std.testing.expect(!parsed.value.object.get("inputsOpened").?.bool);
    try std.testing.expectEqual(@as(usize, 3), entries.len);
    try std.testing.expectEqualStrings(Fake.wanted, entries[1].object.get("midiDevice").?.string);
    try std.testing.expect(entries[1].object.get("selectable").?.bool);
    try std.testing.expect(!entries[2].object.get("selectable").?.bool);
    try std.testing.expectEqual(@as(u32, 1), try find(api, Fake.wanted));
    try std.testing.expectEqual(@as(u32, 0), try find(api, "\\\\?\\USB#OTHER"));
    try std.testing.expectError(error.InvalidMidiDevice, Reader.open(.{ .dll = null, .api = api }, "1"));
    try std.testing.expectError(error.InvalidMidiDevice, Reader.open(.{ .dll = null, .api = api }, Fake.device_name));
    try std.testing.expectEqual(@as(usize, 0), Fake.state.opens);
    try std.testing.expectError(error.AmbiguousMidiDevice, Reader.open(Fake.library(.duplicate), Fake.wanted));
    try std.testing.expectEqual(@as(usize, 0), Fake.state.opens);
    for ([_]Fake.Mode{ .wrong_size, .missing_terminator }) |mode| {
        try std.testing.expectError(error.MidiDeviceUnavailable, Reader.open(Fake.library(mode), Fake.wanted));
        try std.testing.expectEqual(@as(usize, 0), Fake.state.opens);
    }
}

test "WinMM rechecks identity and releases all prepared slots on partial setup failure" {
    try std.testing.expectError(error.MidiDeviceChanged, Reader.open(Fake.library(.change_after_open), Fake.wanted));
    try std.testing.expectEqual(@as(usize, 0), Fake.state.starts);
    try std.testing.expectEqual(@as(usize, 1), Fake.state.closes);
    try std.testing.expectError(error.MidiQueue, Reader.open(Fake.library(.queue_failure), Fake.wanted));
    try std.testing.expectEqual(@as(usize, 3), Fake.state.queue_calls);
    try std.testing.expectEqual(@as(usize, 0), Fake.state.prepared);
    try std.testing.expectEqual(@as(usize, 1), Fake.state.closes);
    try std.testing.expectError(error.MidiStart, Reader.open(Fake.library(.start_failure), Fake.wanted));
    try std.testing.expectEqual(@as(usize, 0), Fake.state.prepared);
    try std.testing.expectEqual(@as(usize, 1), Fake.state.resets);
    try std.testing.expectEqual(@as(usize, 1), Fake.state.closes);
}

test "WinMM posts real thread messages for split, invalid and batched Supperware SysEx" {
    var reader = try Reader.open(Fake.library(.normal), Fake.wanted);
    defer reader.deinit();
    try Fake.post(mim_long_data, 1); // Never dereference an unregistered address.
    try Fake.post(mim_long_data, @intFromPtr(&reader.port.buffers[1].header)); // Still in queue.
    try Fake.complete(&reader, 0, Fake.identity[0..5], mim_long_data);
    try std.testing.expect(try reader.read(100) == null);
    try Fake.complete(&reader, 1, Fake.identity[5..], mim_long_data);
    try Fake.complete(&reader, 2, &Fake.identity, mim_long_error);
    try Fake.complete(&reader, 3, &Fake.rotated, mim_long_data);
    const got = (try reader.read(200)).?;
    try std.testing.expectEqual([4]f32{ -0.5, -0.5, 0.5, 0.5 }, got.quat_xyzw);
    try std.testing.expectEqual(@as(u64, 200), got.timestamp_ns);
    try std.testing.expectEqual(@as(usize, buffer_count + 4), Fake.state.queue_calls);
    try std.testing.expectEqual(protocols.ProtocolStats{ .received = 3, .rejected = 1 }, reader.stats);
    try std.testing.expect(try reader.read(300) == null);
    Fake.state.mode = .removed;
    try std.testing.expectError(error.MidiDeviceRemoved, reader.read(std.time.ns_per_s));
}

test "WinMM retries a busy driver's retirement before opening a new input" {
    var reader = try Reader.open(Fake.library(.busy_release), Fake.wanted);
    reader.deinit();
    try std.testing.expectError(error.MidiBusy, finishRetirement());
    try std.testing.expectEqual(@as(usize, buffer_count), Fake.state.prepared);
    try std.testing.expectEqual(@as(usize, 0), Fake.state.closes);
    Fake.state.mode = .normal;
    try finishRetirement();
    try std.testing.expectEqual(@as(usize, 0), Fake.state.prepared);
    try std.testing.expectEqual(@as(usize, 1), Fake.state.closes);
}

test "WinMM rejects stale completions and does not join SysEx fragments across a long gap" {
    var reader = try Reader.open(Fake.library(.normal), Fake.wanted);
    defer reader.deinit();
    try Fake.complete(&reader, 0, &Fake.identity, mim_long_data);
    var msg = nextMessage().?;
    msg.time = 0xffff_ffc0;
    try std.testing.expect(try reader.complete(msg, 100, 1000) == null);
    try Fake.complete(&reader, 1, Fake.identity[0..6], mim_long_data);
    msg = nextMessage().?;
    msg.time = 0xffff_fff0;
    try std.testing.expect(try reader.complete(msg, 20, 2000) == null);
    try Fake.complete(&reader, 2, Fake.identity[6..], mim_long_data);
    msg = nextMessage().?;
    try std.testing.expect(try reader.complete(msg, msg.time, 200_000_000) == null);
    try Fake.complete(&reader, 3, &Fake.identity, mim_long_data);
    msg = nextMessage().?;
    const valid = (try reader.complete(msg, msg.time, 201_000_000)).?;
    try std.testing.expectEqual(@as(u64, 201_000_000), valid.timestamp_ns);
    try std.testing.expectEqual(protocols.ProtocolStats{ .received = 3, .stale = 2 }, reader.stats);
}

test "WinMM wait wakes immediately on posted thread messages and times out at 20 ms when idle" {
    var reader = try Reader.open(Fake.library(.normal), Fake.wanted);
    defer reader.deinit();

    // Posted thread message wakes MsgWaitForMultipleObjectsEx immediately.
    try Fake.complete(&reader, 0, &Fake.identity, mim_long_data);
    try std.testing.expect(try reader.wait());
    const pose = (try reader.read(100)).?;
    try std.testing.expectEqual(@as(u64, 100), pose.timestamp_ns);

    // Idle queue sleeps in 20 ms intervals (<= 12 iterations in 200 ms) rather than 1,000 Hz polling.
    const start_ms = c.GetTickCount64();
    var idle_iterations: usize = 0;
    while (c.GetTickCount64() - start_ms < 200) {
        try std.testing.expect(!try reader.wait());
        idle_iterations += 1;
    }
    try std.testing.expect(idle_iterations >= 1 and idle_iterations <= 12);

    // Idle read after 1 second still runs checkIdentity and detects silent unplugs.
    Fake.state.mode = .removed;
    try std.testing.expectError(error.MidiDeviceRemoved, reader.read(100 + std.time.ns_per_s));
}
