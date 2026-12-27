// Copyright (c) 2026 Merula Project.
//! Lossless parser, validator, and serializer for merula.ini [Manager] and [Rule:*] sections.
const std = @import("std");

pub const max_rules: usize = 64;
pub const min_debounce_ms: u32 = 100;
pub const max_debounce_ms: u32 = 5000;
pub const min_priority: i32 = -10000;
pub const max_priority: i32 = 10000;

pub const valid_profiles = [_][]const u8{
    "Stereo",
    "5.1",
    "7.1",
    "Dolby Atmos",
    "DTS:X",
    "Windows Sonic",
    "Merula",
    "Dolby Atmos Headphones",
    "Dolby Atmos Speakers",
    "DTS Headphone:X",
    "DTS:X Ultra",
};

pub const Rule = struct {
    name: []const u8,
    enabled: bool = true,
    exe: []const u8,
    scope: []const u8 = "Running",
    profile: []const u8 = "Stereo",
    priority: i32 = 0,
};

pub const RulesDocument = struct {
    fallback: []const u8 = "Stereo",
    debounceMs: u32 = 500,
    language: []const u8 = "auto",
    rules: []Rule = &.{},

    pub fn deinit(self: *RulesDocument, allocator: std.mem.Allocator) void {
        allocator.free(self.fallback);
        allocator.free(self.language);
        for (self.rules) |rule| {
            allocator.free(rule.name);
            allocator.free(rule.exe);
            allocator.free(rule.scope);
            allocator.free(rule.profile);
        }
        allocator.free(self.rules);
        self.* = .{};
    }
};

pub const ValidationIssue = struct {
    code: []const u8,
    field: []const u8,
    expected: []const u8,
};

pub fn canonicalProfile(raw: []const u8) ?[]const u8 {
    const trimmed = std.mem.trim(u8, raw, " \t\r\n");
    for (valid_profiles) |profile| {
        if (std.ascii.eqlIgnoreCase(trimmed, profile)) return profile;
    }
    if (std.ascii.eqlIgnoreCase(trimmed, "Atmos")) return "Dolby Atmos";
    if (std.ascii.eqlIgnoreCase(trimmed, "DTS-X")) return "DTS:X";
    return null;
}

pub fn canonicalScope(raw: []const u8) ?[]const u8 {
    const trimmed = std.mem.trim(u8, raw, " \t\r\n");
    if (std.ascii.eqlIgnoreCase(trimmed, "Foreground")) return "Foreground";
    if (std.ascii.eqlIgnoreCase(trimmed, "Running")) return "Running";
    return null;
}

pub fn canonicalLanguage(raw: []const u8) ?[]const u8 {
    const trimmed = std.mem.trim(u8, raw, " \t\r\n");
    if (std.ascii.eqlIgnoreCase(trimmed, "en") or std.ascii.eqlIgnoreCase(trimmed, "en-US")) return "en";
    if (std.ascii.eqlIgnoreCase(trimmed, "zh") or std.ascii.eqlIgnoreCase(trimmed, "zh-CN")) return "zh";
    return null;
}

fn validRuleName(name: []const u8) bool {
    if (name.len == 0 or name.len > 64) return false;
    if (name[0] == ' ' or name[0] == '\t' or name[name.len - 1] == ' ' or name[name.len - 1] == '\t') return false;
    for (name) |ch| {
        if (ch < 0x20 or ch == 0x7f) return false;
        if (ch == '[' or ch == ']' or ch == '=' or ch == ';') return false;
    }
    return true;
}

fn validExeName(exe: []const u8) bool {
    if (exe.len == 0 or exe.len > 255) return false;
    if (exe[0] == ' ' or exe[0] == '\t' or exe[exe.len - 1] == ' ' or exe[exe.len - 1] == '\t') return false;
    for (exe) |ch| {
        if (ch < 0x20 or ch == 0x7f) return false;
        switch (ch) {
            '/', '\\', ':', '*', '?', '"', '<', '>', '|' => return false,
            else => {},
        }
    }
    return true;
}

pub fn validateRules(allocator: std.mem.Allocator, fallback: []const u8, debounce_ms: u32, rules: []const Rule) ?ValidationIssue {
    if (canonicalProfile(fallback) == null) {
        return .{ .code = "InvalidFallbackProfile", .field = "fallback", .expected = "Supported profile name (e.g. Stereo, 7.1, Dolby Atmos, Merula)" };
    }
    if (debounce_ms < min_debounce_ms or debounce_ms > max_debounce_ms) {
        return .{ .code = "InvalidDebounceMs", .field = "debounceMs", .expected = "100..5000" };
    }
    if (rules.len > max_rules) {
        return .{ .code = "TooManyRules", .field = "rules", .expected = "0..64 rules" };
    }
    for (rules, 0..) |rule, idx| {
        if (!validRuleName(rule.name)) {
            const field = std.fmt.allocPrint(allocator, "rules.{d}.name", .{idx}) catch "rules";
            return .{ .code = "InvalidRuleName", .field = field, .expected = "1..64 printable characters without '[', ']', '=', or ';'" };
        }
        for (rules[0..idx]) |prev| {
            if (std.ascii.eqlIgnoreCase(prev.name, rule.name)) {
                const field = std.fmt.allocPrint(allocator, "rules.{d}.name", .{idx}) catch "rules";
                return .{ .code = "DuplicateRuleName", .field = field, .expected = "Unique rule name (case-insensitive)" };
            }
        }
        if (!validExeName(rule.exe)) {
            const field = std.fmt.allocPrint(allocator, "rules.{d}.exe", .{idx}) catch "rules";
            return .{ .code = "InvalidRuleExe", .field = field, .expected = "Executable filename (e.g. Game.exe) without path separators" };
        }
        if (canonicalScope(rule.scope) == null) {
            const field = std.fmt.allocPrint(allocator, "rules.{d}.scope", .{idx}) catch "rules";
            return .{ .code = "InvalidRuleScope", .field = field, .expected = "Foreground | Running" };
        }
        if (canonicalProfile(rule.profile) == null) {
            const field = std.fmt.allocPrint(allocator, "rules.{d}.profile", .{idx}) catch "rules";
            return .{ .code = "InvalidRuleProfile", .field = field, .expected = "Supported profile name" };
        }
        if (rule.priority < min_priority or rule.priority > max_priority) {
            const field = std.fmt.allocPrint(allocator, "rules.{d}.priority", .{idx}) catch "rules";
            return .{ .code = "InvalidRulePriority", .field = field, .expected = "-10000..10000" };
        }
    }
    return null;
}

const MutableRule = struct {
    name: []u8,
    enabled: bool = true,
    exe: []u8,
    scope: []u8,
    profile: []u8,
    priority: i32 = 0,
};

fn stripBom(bytes: []const u8) []const u8 {
    if (bytes.len >= 3 and bytes[0] == 0xEF and bytes[1] == 0xBB and bytes[2] == 0xBF) {
        return bytes[3..];
    }
    return bytes;
}

pub fn parseIni(allocator: std.mem.Allocator, raw_bytes: []const u8) !RulesDocument {
    const content = stripBom(raw_bytes);
    var fallback: []u8 = try allocator.dupe(u8, "Stereo");
    errdefer allocator.free(fallback);
    var language: []u8 = try allocator.dupe(u8, "auto");
    errdefer allocator.free(language);
    var debounce_ms: u32 = 500;

    var list = std.ArrayList(MutableRule).init(allocator);
    errdefer {
        for (list.items) |item| {
            allocator.free(item.name);
            allocator.free(item.exe);
            allocator.free(item.scope);
            allocator.free(item.profile);
        }
        list.deinit();
    }

    var in_manager = false;
    var current_rule: ?usize = null;

    var lines = std.mem.splitScalar(u8, content, '\n');
    while (lines.next()) |raw_line| {
        const line = std.mem.trim(u8, raw_line, " \t\r");
        if (line.len == 0 or line[0] == ';' or line[0] == '#') continue;
        if (line[0] == '[' and line[line.len - 1] == ']') {
            const section = std.mem.trim(u8, line[1 .. line.len - 1], " \t");
            in_manager = std.ascii.eqlIgnoreCase(section, "Manager");
            current_rule = null;
            if (section.len > 5 and std.mem.startsWith(u8, section, "Rule:")) {
                const name = std.mem.trim(u8, section[5..], " \t");
                if (name.len > 0 and list.items.len < max_rules) {
                    const rule_name = try allocator.dupe(u8, name);
                    errdefer allocator.free(rule_name);
                    const empty_exe = try allocator.dupe(u8, "");
                    errdefer allocator.free(empty_exe);
                    const def_scope = try allocator.dupe(u8, "Running");
                    errdefer allocator.free(def_scope);
                    const def_profile = try allocator.dupe(u8, "Stereo");
                    errdefer allocator.free(def_profile);
                    try list.append(.{
                        .name = rule_name,
                        .enabled = true,
                        .exe = empty_exe,
                        .scope = def_scope,
                        .profile = def_profile,
                        .priority = 0,
                    });
                    current_rule = list.items.len - 1;
                }
            }
            continue;
        }
        const eq = std.mem.indexOfScalar(u8, line, '=') orelse continue;
        const key = std.mem.trim(u8, line[0..eq], " \t");
        const val = std.mem.trim(u8, line[eq + 1 ..], " \t");
        if (in_manager) {
            if (std.ascii.eqlIgnoreCase(key, "Fallback")) {
                const canon = canonicalProfile(val) orelse "Stereo";
                allocator.free(fallback);
                fallback = try allocator.dupe(u8, canon);
            } else if (std.ascii.eqlIgnoreCase(key, "DebounceMs")) {
                if (std.fmt.parseInt(u32, val, 10)) |parsed| {
                    debounce_ms = std.math.clamp(parsed, min_debounce_ms, max_debounce_ms);
                } else |_| {}
            } else if (std.ascii.eqlIgnoreCase(key, "Language")) {
                const next_lang = if (canonicalLanguage(val)) |l| l else "auto";
                allocator.free(language);
                language = try allocator.dupe(u8, next_lang);
            }
        } else if (current_rule) |idx| {
            var item = &list.items[idx];
            if (std.ascii.eqlIgnoreCase(key, "Enabled")) {
                item.enabled = !std.mem.eql(u8, val, "0") and !std.ascii.eqlIgnoreCase(val, "false");
            } else if (std.ascii.eqlIgnoreCase(key, "Exe")) {
                allocator.free(item.exe);
                item.exe = try allocator.dupe(u8, val);
            } else if (std.ascii.eqlIgnoreCase(key, "Scope")) {
                if (canonicalScope(val)) |canon| {
                    allocator.free(item.scope);
                    item.scope = try allocator.dupe(u8, canon);
                }
            } else if (std.ascii.eqlIgnoreCase(key, "Profile")) {
                if (canonicalProfile(val)) |canon| {
                    allocator.free(item.profile);
                    item.profile = try allocator.dupe(u8, canon);
                }
            } else if (std.ascii.eqlIgnoreCase(key, "Priority")) {
                if (std.fmt.parseInt(i32, val, 10)) |parsed| {
                    item.priority = std.math.clamp(parsed, min_priority, max_priority);
                } else |_| {}
            }
        }
    }

    var rules_out = try allocator.alloc(Rule, list.items.len);
    for (list.items, 0..) |item, i| {
        rules_out[i] = .{
            .name = item.name,
            .enabled = item.enabled,
            .exe = item.exe,
            .scope = item.scope,
            .profile = item.profile,
            .priority = item.priority,
        };
    }
    list.deinit();

    return .{
        .fallback = fallback,
        .debounceMs = debounce_ms,
        .language = language,
        .rules = rules_out,
    };
}

fn detectLineEnding(bytes: []const u8) []const u8 {
    if (std.mem.indexOf(u8, bytes, "\r\n") != null) return "\r\n";
    if (std.mem.indexOfScalar(u8, bytes, '\n') != null) return "\n";
    return "\r\n";
}

fn parseSectionHeader(line: []const u8) ?[]const u8 {
    const trimmed = std.mem.trim(u8, line, " \t\r");
    if (trimmed.len >= 2 and trimmed[0] == '[' and trimmed[trimmed.len - 1] == ']') {
        return std.mem.trim(u8, trimmed[1 .. trimmed.len - 1], " \t");
    }
    return null;
}

pub fn updateRulesIni(allocator: std.mem.Allocator, existing_bytes: []const u8, fallback: []const u8, debounce_ms: u32, rules: []const Rule) ![]u8 {
    const eol = detectLineEnding(existing_bytes);
    const content = stripBom(existing_bytes);
    const canon_fallback = canonicalProfile(fallback) orelse "Stereo";

    var out = std.ArrayList(u8).init(allocator);
    errdefer out.deinit();
    const writer = out.writer();

    var has_manager = false;
    var in_manager = false;
    var in_rule = false;
    var wrote_fallback = false;
    var wrote_debounce = false;

    var lines = std.mem.splitScalar(u8, content, '\n');
    const had_content = content.len > 0;
    while (lines.next()) |raw_line| {
        if (!had_content) break;
        const line = std.mem.trimRight(u8, raw_line, "\r");
        if (parseSectionHeader(line)) |section| {
            if (in_manager) {
                if (!wrote_fallback) {
                    try writer.print("Fallback={s}{s}", .{ canon_fallback, eol });
                    wrote_fallback = true;
                }
                if (!wrote_debounce) {
                    try writer.print("DebounceMs={d}{s}", .{ debounce_ms, eol });
                    wrote_debounce = true;
                }
            }
            in_manager = std.ascii.eqlIgnoreCase(section, "Manager");
            if (in_manager) has_manager = true;
            in_rule = section.len > 5 and std.mem.startsWith(u8, section, "Rule:");
            if (!in_rule) {
                try writer.writeAll(line);
                try writer.writeAll(eol);
            }
            continue;
        }
        if (in_rule) continue;
        if (in_manager) {
            const trimmed = std.mem.trim(u8, line, " \t");
            if (trimmed.len > 0 and trimmed[0] != ';' and trimmed[0] != '#') {
                if (std.mem.indexOfScalar(u8, trimmed, '=')) |eq| {
                    const key = std.mem.trim(u8, trimmed[0..eq], " \t");
                    if (std.ascii.eqlIgnoreCase(key, "Fallback")) {
                        if (!wrote_fallback) {
                            try writer.print("Fallback={s}{s}", .{ canon_fallback, eol });
                            wrote_fallback = true;
                        }
                        continue;
                    }
                    if (std.ascii.eqlIgnoreCase(key, "DebounceMs")) {
                        if (!wrote_debounce) {
                            try writer.print("DebounceMs={d}{s}", .{ debounce_ms, eol });
                            wrote_debounce = true;
                        }
                        continue;
                    }
                }
            }
        }
        try writer.writeAll(line);
        try writer.writeAll(eol);
    }

    if (in_manager) {
        if (!wrote_fallback) try writer.print("Fallback={s}{s}", .{ canon_fallback, eol });
        if (!wrote_debounce) try writer.print("DebounceMs={d}{s}", .{ debounce_ms, eol });
    }

    if (!has_manager) {
        var prefix = std.ArrayList(u8).init(allocator);
        errdefer prefix.deinit();
        const pw = prefix.writer();
        try pw.print("[Manager]{s}Fallback={s}{s}DebounceMs={d}{s}", .{ eol, canon_fallback, eol, debounce_ms, eol });
        if (out.items.len > 0) try pw.writeAll(eol);
        try pw.writeAll(out.items);
        out.deinit();
        out = prefix;
    }

    // Trim trailing blank lines before appending rules cleanly.
    while (out.items.len > 0 and (out.items[out.items.len - 1] == '\n' or out.items[out.items.len - 1] == '\r')) {
        _ = out.pop();
    }
    if (out.items.len > 0) try out.writer().writeAll(eol);

    for (rules) |rule| {
        const scope = canonicalScope(rule.scope) orelse "Running";
        const profile = canonicalProfile(rule.profile) orelse "Stereo";
        try out.writer().print(
            "{s}[Rule:{s}]{s}Enabled={d}{s}Exe={s}{s}Scope={s}{s}Profile={s}{s}Priority={d}{s}",
            .{
                eol,
                rule.name,
                eol,
                @as(u8, if (rule.enabled) 1 else 0),
                eol,
                rule.exe,
                eol,
                scope,
                eol,
                profile,
                eol,
                rule.priority,
                eol,
            },
        );
    }

    return out.toOwnedSlice();
}

pub fn updateLanguageIni(allocator: std.mem.Allocator, existing_bytes: []const u8, language: []const u8) ![]u8 {
    const eol = detectLineEnding(existing_bytes);
    const content = stripBom(existing_bytes);
    const canon_lang = canonicalLanguage(language) orelse "en";

    var out = std.ArrayList(u8).init(allocator);
    errdefer out.deinit();
    const writer = out.writer();

    var has_manager = false;
    var in_manager = false;
    var wrote_lang = false;

    var lines = std.mem.splitScalar(u8, content, '\n');
    const had_content = content.len > 0;
    while (lines.next()) |raw_line| {
        if (!had_content) break;
        const line = std.mem.trimRight(u8, raw_line, "\r");
        if (parseSectionHeader(line)) |section| {
            if (in_manager and !wrote_lang) {
                try writer.print("Language={s}{s}", .{ canon_lang, eol });
                wrote_lang = true;
            }
            in_manager = std.ascii.eqlIgnoreCase(section, "Manager");
            if (in_manager) has_manager = true;
            try writer.writeAll(line);
            try writer.writeAll(eol);
            continue;
        }
        if (in_manager) {
            const trimmed = std.mem.trim(u8, line, " \t");
            if (trimmed.len > 0 and trimmed[0] != ';' and trimmed[0] != '#') {
                if (std.mem.indexOfScalar(u8, trimmed, '=')) |eq| {
                    const key = std.mem.trim(u8, trimmed[0..eq], " \t");
                    if (std.ascii.eqlIgnoreCase(key, "Language")) {
                        if (!wrote_lang) {
                            try writer.print("Language={s}{s}", .{ canon_lang, eol });
                            wrote_lang = true;
                        }
                        continue;
                    }
                }
            }
        }
        try writer.writeAll(line);
        try writer.writeAll(eol);
    }

    if (in_manager and !wrote_lang) {
        try writer.print("Language={s}{s}", .{ canon_lang, eol });
    }

    if (!has_manager) {
        var prefix = std.ArrayList(u8).init(allocator);
        errdefer prefix.deinit();
        const pw = prefix.writer();
        try pw.print("[Manager]{s}Language={s}{s}", .{ eol, canon_lang, eol });
        if (out.items.len > 0) try pw.writeAll(eol);
        try pw.writeAll(out.items);
        out.deinit();
        out = prefix;
    }

    return out.toOwnedSlice();
}

test "parseIni reads Manager and Rule sections" {
    const sample =
        "; Public defaults\r\n" ++
        "[Manager]\r\n" ++
        "Language=zh\r\n" ++
        "Fallback=Atmos\r\n" ++
        "DebounceMs=750\r\n" ++
        "\r\n" ++
        "[Rule:Cyberpunk]\r\n" ++
        "Enabled=1\r\n" ++
        "Exe=Cyberpunk2077.exe\r\n" ++
        "Scope=Foreground\r\n" ++
        "Profile=Merula\r\n" ++
        "Priority=200\r\n" ++
        "\r\n" ++
        "[NSP]\r\n" ++
        "Scheduler=Zig\r\n";

    var doc = try parseIni(std.testing.allocator, sample);
    defer doc.deinit(std.testing.allocator);

    try std.testing.expectEqualStrings("zh", doc.language);
    try std.testing.expectEqualStrings("Dolby Atmos", doc.fallback);
    try std.testing.expectEqual(@as(u32, 750), doc.debounceMs);
    try std.testing.expectEqual(@as(usize, 1), doc.rules.len);
    try std.testing.expectEqualStrings("Cyberpunk", doc.rules[0].name);
    try std.testing.expect(doc.rules[0].enabled);
    try std.testing.expectEqualStrings("Cyberpunk2077.exe", doc.rules[0].exe);
    try std.testing.expectEqualStrings("Foreground", doc.rules[0].scope);
    try std.testing.expectEqualStrings("Merula", doc.rules[0].profile);
    try std.testing.expectEqual(@as(i32, 200), doc.rules[0].priority);
}

test "updateRulesIni preserves NSP section, comments, and Language" {
    const sample =
        "; Header comment\n" ++
        "[Manager]\n" ++
        "Language=zh\n" ++
        "Fallback=Stereo\n" ++
        "DebounceMs=500\n" ++
        "\n" ++
        "[Rule:OldRule]\n" ++
        "Enabled=0\n" ++
        "Exe=old.exe\n" ++
        "Scope=Running\n" ++
        "Profile=7.1\n" ++
        "Priority=10\n" ++
        "\n" ++
        "[NSP]\n" ++
        "; Keep NSP comment\n" ++
        "Scheduler=Zig\n" ++
        "NSpLock=1\n";

    const next_rules = [_]Rule{
        .{ .name = "Cinema", .enabled = true, .exe = "mpv.exe", .scope = "Running", .profile = "Dolby Atmos", .priority = 100 },
    };
    const updated = try updateRulesIni(std.testing.allocator, sample, "Windows Sonic", 350, &next_rules);
    defer std.testing.allocator.free(updated);

    try std.testing.expect(std.mem.indexOf(u8, updated, "; Header comment") != null);
    try std.testing.expect(std.mem.indexOf(u8, updated, "Language=zh") != null);
    try std.testing.expect(std.mem.indexOf(u8, updated, "Fallback=Windows Sonic") != null);
    try std.testing.expect(std.mem.indexOf(u8, updated, "DebounceMs=350") != null);
    try std.testing.expect(std.mem.indexOf(u8, updated, "[Rule:OldRule]") == null);
    try std.testing.expect(std.mem.indexOf(u8, updated, "[Rule:Cinema]") != null);
    try std.testing.expect(std.mem.indexOf(u8, updated, "; Keep NSP comment") != null);
    try std.testing.expect(std.mem.indexOf(u8, updated, "NSpLock=1") != null);
}

test "updateLanguageIni updates Language without altering rules or NSP" {
    const sample =
        "[Manager]\r\n" ++
        "Language=auto\r\n" ++
        "Fallback=Stereo\r\n" ++
        "\r\n" ++
        "[Rule:Game]\r\n" ++
        "Exe=game.exe\r\n" ++
        "\r\n" ++
        "[NSP]\r\n" ++
        "Scheduler=Zig\r\n";

    const updated = try updateLanguageIni(std.testing.allocator, sample, "zh");
    defer std.testing.allocator.free(updated);

    try std.testing.expect(std.mem.indexOf(u8, updated, "Language=zh\r\n") != null);
    try std.testing.expect(std.mem.indexOf(u8, updated, "Language=auto") == null);
    try std.testing.expect(std.mem.indexOf(u8, updated, "[Rule:Game]") != null);
    try std.testing.expect(std.mem.indexOf(u8, updated, "Scheduler=Zig") != null);
}

test "validateRules rejects invalid inputs" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const alloc = arena.allocator();

    try std.testing.expect(validateRules(alloc, "UnknownMode", 500, &.{}) != null);
    try std.testing.expect(validateRules(alloc, "Stereo", 50, &.{}) != null);
    try std.testing.expect(validateRules(alloc, "Stereo", 500, &.{
        .{ .name = "Bad[Name]", .exe = "game.exe", .scope = "Running", .profile = "7.1", .priority = 0 },
    }) != null);
    try std.testing.expect(validateRules(alloc, "Stereo", 500, &.{
        .{ .name = "Dup", .exe = "a.exe", .scope = "Running", .profile = "7.1", .priority = 0 },
        .{ .name = "dup", .exe = "b.exe", .scope = "Running", .profile = "7.1", .priority = 0 },
    }) != null);
    try std.testing.expect(validateRules(alloc, "Stereo", 500, &.{
        .{ .name = "PathExe", .exe = "C:\\game.exe", .scope = "Running", .profile = "7.1", .priority = 0 },
    }) != null);
    try std.testing.expect(validateRules(alloc, "Stereo", 500, &.{
        .{ .name = "Valid", .exe = "game.exe", .scope = "Foreground", .profile = "Merula", .priority = 100 },
    }) == null);
}
