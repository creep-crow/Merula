//! Restore the last confirmed playback document if a live profile import
//! fails. The WebHost owns the original bytes, including inactive drafts.
//! Only the non-elevated writer may restore them, under its usual file lock.
const std = @import("std");
const u = @import("common.zig");
const Journal = @This();
const Digest = [64]u8;
const Snapshot = struct { bytes: ?[]u8, digest: Digest };
const Rollback = struct { failed: Digest, restored: Digest };

pub fn revision(bytes: ?[]const u8) Digest {
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(bytes orelse "<missing>", &digest, .{});
    return std.fmt.bytesToHex(digest, .lower);
}

fn matches(needle: ?[]const u8, expected: *const Digest) bool {
    return if (needle) |value| std.mem.eql(u8, value, expected) else false;
}

mutex: std.Thread.Mutex = .{},
pending: std.atomic.Value(u64) = std.atomic.Value(u64).init(0),
polling: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
sequence: u64 = 0,
path_id: Digest = undefined,
session_id: Digest = undefined,
initial: ?Digest = null,
expected: Digest = undefined,
rollback: ?Rollback = null,
// Match the controller's cap. Retain intermediates because the latest
// rejection can be the first acknowledgement of an earlier successful edit.
history: [64]Snapshot = undefined,
count: usize = 0,

fn clear(self: *Journal) void {
    for (self.history[0..self.count]) |entry| if (entry.bytes) |bytes| u.a.free(bytes);
    self.count = 0;
    self.pending.store(0, .release);
}

pub fn deinit(self: *Journal) void {
    self.clear();
}

fn advance(self: *Journal) void {
    self.sequence +%= 1;
    if (self.sequence == 0) self.sequence = 1;
}

pub fn lastRollback(self: *Journal, session: []const u8) ?Rollback {
    self.mutex.lock();
    defer self.mutex.unlock();
    if (self.rollback == null or !std.mem.eql(u8, &self.session_id, &revision(session))) return null;
    return self.rollback;
}

pub fn targets(self: *Journal, ticket: u64, path: []const u8, session: []const u8) bool {
    self.mutex.lock();
    defer self.mutex.unlock();
    if (ticket == 0 or self.pending.load(.acquire) != ticket) return false;
    if (std.mem.eql(u8, &self.path_id, &revision(path)) and std.mem.eql(u8, &self.session_id, &revision(session))) return true;
    self.clear();
    return false;
}

/// Call with the playback write lock held before publishing a new document.
/// A later scalar save while a profile is pending belongs to the same chain.
pub fn stage(
    self: *Journal,
    path: []const u8,
    session: []const u8,
    previous: ?[]const u8,
    next: Digest,
    active: ?[]const u8,
    replacing_files: bool,
) !u64 {
    self.mutex.lock();
    defer self.mutex.unlock();
    const before = revision(previous);
    const path_id = revision(path);
    const session_id = revision(session);
    if (self.count != 0 and (!std.mem.eql(u8, &path_id, &self.path_id) or
        !std.mem.eql(u8, &session_id, &self.session_id) or !std.mem.eql(u8, &before, &self.expected)))
        self.clear();
    if (self.count == 0) {
        if (!replacing_files) return 0;
        self.path_id = path_id;
        self.session_id = session_id;
        self.initial = if (active) |rev| if (rev.len == 64) rev[0..64].* else null else null;
        self.rollback = null;
    }
    if (self.count == self.history.len) return error.DspReloadBusy;
    const copy = if (previous) |bytes| try u.a.dupe(u8, bytes) else null;
    self.history[self.count] = .{ .bytes = copy, .digest = before };
    self.count += 1;
    self.expected = next;
    // Do not make this edit pollable yet. A status response obtained before
    // the controller accepts the request still refers to the previous edit.
    self.pending.store(0, .release);
    self.advance();
    return self.sequence;
}

pub fn submitted(self: *Journal, ticket: u64) void {
    if (ticket == 0) return;
    self.mutex.lock();
    defer self.mutex.unlock();
    if (ticket == self.sequence and self.count > 0) self.pending.store(ticket, .release);
}

/// Cancel a stage that could not be published. Prior requests may still be
/// in flight, so their recovery data and a fresh polling generation survive.
pub fn unstage(self: *Journal, ticket: u64) void {
    if (ticket == 0) return;
    self.mutex.lock();
    defer self.mutex.unlock();
    if (self.sequence != ticket or self.count == 0) return;
    self.pop();
}

fn pop(self: *Journal) void {
    self.count -= 1;
    const last = self.history[self.count];
    if (last.bytes) |bytes| u.a.free(bytes);
    if (self.count == 0) return self.clear();
    self.expected = last.digest;
    self.advance();
    self.pending.store(self.sequence, .release);
}

fn restoreIfUnchanged(self: *Journal, path: []const u8, snapshot: Snapshot) !bool {
    const current = u.read(path) catch |err| switch (err) {
        error.FileNotFound => return false,
        else => return err,
    };
    defer u.a.free(current);
    if (!std.mem.eql(u8, &revision(current), &self.expected)) return false;
    if (snapshot.bytes) |bytes| {
        try u.write(path, bytes);
    } else {
        // The missing file was created by this exact request.
        try std.fs.cwd().deleteFile(path);
    }
    return true;
}

/// An older edit is still pending after a rejected save. Reinstate just
/// that prior document, retaining the rest of the chain for its eventual ACK.
pub fn rejectLatest(self: *Journal, ticket: u64, path: []const u8) !void {
    if (ticket == 0) return;
    self.mutex.lock();
    defer self.mutex.unlock();
    if (self.pending.load(.acquire) != ticket) return;
    if (!std.mem.eql(u8, &self.path_id, &revision(path))) return self.clear();
    if (!try self.restoreIfUnchanged(path, self.history[self.count - 1])) return self.clear();
    self.pop();
}

pub fn forget(self: *Journal, ticket: u64) void {
    if (ticket == 0) return;
    self.mutex.lock();
    defer self.mutex.unlock();
    if (self.pending.load(.acquire) == ticket) self.clear();
}

/// Resolve only a completed request from the same session. The caller holds
/// the playback write lock. A delayed poll cannot undo a newer live request,
/// a separate editor's save, a different INI target or a replacement session.
pub fn settle(
    self: *Journal,
    ticket: u64,
    path: []const u8,
    session: []const u8,
    active: ?[]const u8,
    failed: bool,
) !void {
    if (ticket == 0) return;
    self.mutex.lock();
    defer self.mutex.unlock();
    if (self.pending.load(.acquire) != ticket) return;
    if (!std.mem.eql(u8, &self.path_id, &revision(path)) or !std.mem.eql(u8, &self.session_id, &revision(session))) return self.clear();
    if (matches(active, &self.expected) or !failed) return self.clear();
    // Prefer an acknowledged intermediate document. If the renderer never
    // changed, keep the editor's original bytes, even for a saved-only draft.
    const original = if (self.initial) |id| matches(active, &id) else active == null;
    var restore: ?usize = if (original) 0 else null;
    for (self.history[0..self.count], 0..) |entry, index| {
        if (matches(active, &entry.digest)) restore = index;
    }
    const index = restore orelse return self.clear();
    if (!try self.restoreIfUnchanged(path, self.history[index])) return self.clear();
    self.rollback = .{ .failed = self.expected, .restored = self.history[index].digest };
    self.clear();
}

test "profile rollback uses the actual intermediate commit and refuses stale or foreign writes" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(std.testing.allocator, ".");
    defer std.testing.allocator.free(root);
    const path = try std.fs.path.join(std.testing.allocator, &.{ root, "playback.json" });
    defer std.testing.allocator.free(path);
    var journal = Journal{};
    defer journal.deinit();
    const initial = "{ \"old\" : 1.0000000000000001 }";
    const first = "{\"first\":true}";
    const second = "{\"second\":true}";
    const stale = try journal.stage(path, "a", initial, revision(first), &revision(initial), true);
    journal.submitted(stale);
    const current = try journal.stage(path, "a", first, revision(second), &revision(initial), true);
    try std.testing.expectEqual(@as(u64, 0), journal.pending.load(.acquire));
    journal.submitted(current);
    try u.write(path, second);
    try journal.settle(stale, path, "a", &revision(initial), true);
    try std.testing.expectEqual(current, journal.pending.load(.acquire));
    try journal.settle(current, path, "a", &revision(first), true);
    const report = journal.lastRollback("a").?;
    try std.testing.expectEqual(revision(second), report.failed);
    try std.testing.expectEqual(revision(first), report.restored);
    try std.testing.expect(journal.lastRollback("other session") == null);
    {
        const actual = try u.read(path);
        defer u.a.free(actual);
        try std.testing.expectEqualStrings(first, actual);
    }
    const retry = try journal.stage(path, "a", first, revision(second), &revision(first), true);
    journal.submitted(retry);
    try u.write(path, initial);
    try journal.settle(retry, path, "a", &revision(first), true);
    const actual = try u.read(path);
    defer u.a.free(actual);
    try std.testing.expectEqualStrings(initial, actual);
    try std.testing.expectEqual(@as(u64, 0), journal.pending.load(.acquire));
}

test "profile rollback preserves saved drafts, cancellation and session ownership" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(std.testing.allocator, ".");
    defer std.testing.allocator.free(root);
    const path = try std.fs.path.join(std.testing.allocator, &.{ root, "playback.json" });
    defer std.testing.allocator.free(path);
    var journal = Journal{};
    defer journal.deinit();
    const active = revision("active configuration");
    const draft = "{ \"saved\" : 1.0000000000000001 }\r\n";
    const first = "{\"first\":true}";
    const second = "{\"second\":true}";
    try std.testing.expectEqual(@as(u64, 0), try journal.stage(path, "owner", draft, revision(first), &active, false));
    const pending = try journal.stage(path, "owner", draft, revision(first), &active, true);
    journal.submitted(pending);
    try u.write(path, first);
    const other = try journal.stage(path, "owner", first, revision(second), &active, false);
    journal.unstage(other);
    const latest = journal.pending.load(.acquire);
    try std.testing.expect(latest != pending and latest != other and latest != 0);
    const busy = try journal.stage(path, "owner", first, revision(second), &active, false);
    journal.submitted(busy);
    try u.write(path, second);
    try journal.rejectLatest(busy, path);
    {
        const pending_bytes = try u.read(path);
        defer u.a.free(pending_bytes);
        try std.testing.expectEqualStrings(first, pending_bytes);
    }
    try journal.settle(journal.pending.load(.acquire), path, "owner", &active, true);
    const document = try u.read(path);
    defer u.a.free(document);
    try std.testing.expectEqualStrings(draft, document);
    const replaced = try journal.stage(path, "owner", draft, revision(first), &active, true);
    journal.submitted(replaced);
    try u.write(path, first);
    try std.testing.expect(!journal.targets(replaced, path, "replacement"));
    try journal.settle(replaced, path, "owner", &active, true);
    const untouched = try u.read(path);
    defer u.a.free(untouched);
    try std.testing.expectEqualStrings(first, untouched);
}
