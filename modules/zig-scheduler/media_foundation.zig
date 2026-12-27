// Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! FSA invokes this control path. No media-controller work runs on audio threads.
const std = @import("std");
const u = @import("common.zig");
const profile = @import("desktop_playback.zig");
const module_guard = @import("module_guard.zig");

pub fn update(args: []const []const u8, home: []const u8) !void {
    try std.fs.cwd().makePath(home);
    const status = try u.join(&.{ home, "mft-status.json" });
    defer u.a.free(status);
    const controller_arg = u.option(args, "--mft-controller") orelse return error.MftControllerRequired;
    const enabled = desired(args) catch |err| {
        try u.writeJson(status, .{ .enabled = @as(?bool, null), .state = "invalid-config", .errorName = @errorName(err) });
        return err;
    };
    const controller = module_guard.verifyModulePath(u.a, controller_arg) catch |err| {
        if (!enabled and err == error.ModulePathOpenFailed) {
            std.fs.cwd().access(controller_arg, .{}) catch |access_err| {
                if (access_err == error.FileNotFound) {
                    try u.writeJson(status, .{ .enabled = false, .state = "disabled" });
                    return;
                }
            };
        }
        try u.writeJson(status, .{ .enabled = enabled, .state = "untrusted-controller", .errorName = @errorName(err) });
        return err;
    };
    defer u.a.free(controller);
    var child = std.process.Child.init(&.{ controller, if (enabled) "ensure" else "disable" }, u.a);
    child.stdin_behavior = .Ignore;
    child.stdout_behavior = .Ignore;
    child.stderr_behavior = .Ignore;
    const result = child.spawnAndWait() catch |err| {
        try u.writeJson(status, .{ .enabled = enabled, .state = "unavailable", .errorName = @errorName(err) });
        return err;
    };
    const exit_code: ?u32 = switch (result) {
        .Exited => |code| code,
        else => null,
    };
    const ok = exit_code != null and exit_code.? == 0;
    try u.writeJson(status, .{ .enabled = enabled, .state = if (!ok) "error" else if (enabled) "watch-ready" else "disabled", .exitCode = exit_code });
    if (!ok) return error.MftControllerFailed;
}

fn resolveControllerPath(allocator: std.mem.Allocator, root: []const u8, controller_arg: []const u8) ![]u8 {
    return module_guard.verifyModulePathWithRoot(allocator, root, controller_arg);
}

fn desired(args: []const []const u8) !bool {
    if (u.flag(args, "--disable")) return false;
    const path = u.option(args, "--playback-config") orelse return false;
    const bytes = try u.read(path);
    defer u.a.free(bytes);
    return profile.mediaEnabled(u.a, bytes);
}

test "media_foundation desired selector ignores dormant backend drafts" {
    var temp = std.testing.tmpDir(.{});
    defer temp.cleanup();
    const home = try temp.dir.realpathAlloc(std.testing.allocator, ".");
    defer std.testing.allocator.free(home);
    const cfg = try std.fs.path.join(std.testing.allocator, &.{ home, "playback.json" });
    defer std.testing.allocator.free(cfg);
    try u.write(cfg, "{\"outputBackend\":\"asio\",\"driver\":0,\"aoip\":{\"mac\":\"bad\"},\"mediaFoundation\":{\"enabled\":true}}");
    try std.testing.expect(try desired(&.{ "merula-scheduler", "--playback-config", cfg }));
    try std.testing.expect(!try desired(&.{ "merula-scheduler", "--disable", "--playback-config", cfg }));
    try u.write(cfg, "{\"outputBackend\":\"asio\",\"mediaFoundation\":{\"typo\":true}}");
    try std.testing.expectError(error.UnknownField, desired(&.{ "merula-scheduler", "--playback-config", cfg }));
}

test "media_foundation rejects untrusted controller paths" {
    const alloc = std.testing.allocator;
    const root = "C:\\Program Files\\Merula";
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, resolveControllerPath(alloc, root, "\\\\attacker\\share\\MerulaMftRouteControl.exe"));
    try std.testing.expectError(error.InvalidDesktopPlaybackPath, resolveControllerPath(alloc, root, "C:\\Program Files\\Merula\\..\\evil.exe"));
    try std.testing.expectError(error.UntrustedModulePath, resolveControllerPath(alloc, root, "C:\\Users\\alice\\AppData\\Local\\Temp\\MerulaMftRouteControl.exe"));
}
