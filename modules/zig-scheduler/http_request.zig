//! Cross-platform HTTP/1.1 request framing, header iteration, and bounded body reading.
const std = @import("std");

pub const max_header_bytes: usize = 8192;
pub const max_body_bytes: usize = 65536;
pub const max_large_body_bytes: usize = 1024 * 1024;
pub const default_timeout_ms: u32 = 2000;

pub const Header = struct {
    name: []const u8,
    value: []const u8,

    pub fn is(self: Header, target: []const u8) bool {
        return std.ascii.eqlIgnoreCase(self.name, target);
    }
};

pub const HeaderIterator = struct {
    lines: std.mem.SplitIterator(u8, .sequence),

    pub fn next(self: *HeaderIterator) error{BadRequest}!?Header {
        const line = self.lines.next() orelse return null;
        if (line.len == 0) return null;
        if (std.mem.indexOfAny(u8, line, "\r\n") != null) return error.BadRequest;
        if (line[0] == ' ' or line[0] == '\t') return error.BadRequest;
        const colon = std.mem.indexOfScalar(u8, line, ':') orelse return error.BadRequest;
        if (colon == 0) return error.BadRequest;
        const name = line[0..colon];
        if (std.mem.indexOfAny(u8, name, " \t") != null) return error.BadRequest;
        return .{
            .name = name,
            .value = std.mem.trim(u8, line[colon + 1 ..], " \t"),
        };
    }
};

pub const Head = struct {
    method: []const u8,
    path: []const u8,
    header_block: []const u8,
    header_end: usize,
    bytes_read: usize,
    prefetched: []const u8,

    pub fn headers(self: Head) HeaderIterator {
        return .{ .lines = std.mem.splitSequence(u8, self.header_block, "\r\n") };
    }
};

pub fn readHead(reader: anytype, buffer: []u8) !Head {
    const limit = @min(buffer.len, max_header_bytes);
    var used: usize = 0;
    var end: usize = 0;
    while (used < limit) {
        const count = try reader.read(buffer[used..limit]);
        if (count == 0) return error.TruncatedRequest;
        used += count;
        if (std.mem.indexOf(u8, buffer[0..used], "\r\n\r\n")) |i| {
            end = i + 4;
            break;
        }
    }
    if (end == 0) return error.RequestTooLarge;
    var lines = std.mem.splitSequence(u8, buffer[0..end], "\r\n");
    const request_line = lines.next() orelse return error.BadRequest;
    if (std.mem.indexOfAny(u8, request_line, "\r\n") != null) return error.BadRequest;
    var words = std.mem.splitScalar(u8, request_line, ' ');
    const method = words.next() orelse return error.BadRequest;
    const path = words.next() orelse return error.BadRequest;
    return .{
        .method = method,
        .path = path,
        .header_block = lines.rest(),
        .header_end = end,
        .bytes_read = used,
        .prefetched = buffer[end..used],
    };
}

pub const LoopbackHeaders = struct {
    host_ok: bool = false,
    origin_ok: bool = true,
    has_origin: bool = false,
    content_length: usize = 0,
    authorization: ?[]const u8 = null,
    nsp_token: ?[]const u8 = null,
    content_type: ?[]const u8 = null,

    pub fn isLoopbackAllowed(self: LoopbackHeaders) bool {
        return self.host_ok and self.origin_ok;
    }
};

fn parseContentLength(value: []const u8) error{BadRequest}!usize {
    if (value.len == 0) return error.BadRequest;
    var total: usize = 0;
    for (value) |ch| {
        if (ch < '0' or ch > '9') return error.BadRequest;
        const mul = @mulWithOverflow(total, 10);
        if (mul[1] != 0) return error.BadRequest;
        const add = @addWithOverflow(mul[0], @as(usize, ch - '0'));
        if (add[1] != 0) return error.BadRequest;
        total = add[0];
    }
    return total;
}

pub fn validateLoopbackHeaders(head: Head, port: u16) error{BadRequest}!LoopbackHeaders {
    if (head.path.len == 0 or head.path[0] != '/') return error.BadRequest;

    var authority_buf: [24]u8 = undefined;
    const authority = std.fmt.bufPrint(&authority_buf, "127.0.0.1:{d}", .{port}) catch unreachable;

    var origin_buf: [32]u8 = undefined;
    const origin_expected = std.fmt.bufPrint(&origin_buf, "http://{s}", .{authority}) catch unreachable;

    var result = LoopbackHeaders{};
    var host_seen = false;
    var origin_seen = false;
    var sec_fetch_site_seen = false;
    var length_seen = false;
    var authorization_seen = false;
    var nsp_token_seen = false;
    var content_type_seen = false;

    var headers = head.headers();
    while (try headers.next()) |header| {
        if (header.is("Host")) {
            if (host_seen) return error.BadRequest;
            host_seen = true;
            result.host_ok = std.mem.eql(u8, header.value, authority);
        } else if (header.is("Origin")) {
            if (origin_seen) return error.BadRequest;
            origin_seen = true;
            result.has_origin = true;
            result.origin_ok = result.origin_ok and std.mem.eql(u8, header.value, origin_expected);
        } else if (header.is("Sec-Fetch-Site")) {
            if (sec_fetch_site_seen) return error.BadRequest;
            sec_fetch_site_seen = true;
            if (std.ascii.eqlIgnoreCase(header.value, "cross-site") or std.ascii.eqlIgnoreCase(header.value, "same-site")) {
                result.origin_ok = false;
            }
        } else if (header.is("Transfer-Encoding")) {
            return error.BadRequest;
        } else if (header.is("Content-Length")) {
            if (length_seen) return error.BadRequest;
            length_seen = true;
            result.content_length = try parseContentLength(header.value);
        } else if (header.is("Authorization")) {
            if (authorization_seen) return error.BadRequest;
            authorization_seen = true;
            result.authorization = header.value;
        } else if (header.is("X-NSP-Token")) {
            if (nsp_token_seen) return error.BadRequest;
            nsp_token_seen = true;
            result.nsp_token = header.value;
        } else if (header.is("Content-Type")) {
            if (content_type_seen) return error.BadRequest;
            content_type_seen = true;
            result.content_type = header.value;
        }
    }

    return result;
}

pub fn readBodyInto(reader: anytype, buffer: []u8, head: Head, size: usize) ![]const u8 {
    if (size > max_body_bytes or size > buffer.len - head.header_end) return error.RequestTooLarge;
    const target = head.header_end + size;
    var used = head.bytes_read;
    while (used < target) {
        const count = try reader.read(buffer[used..target]);
        if (count == 0) return error.TruncatedRequest;
        used += count;
    }
    return buffer[head.header_end..target];
}

pub fn readBodyAlloc(allocator: std.mem.Allocator, reader: anytype, prefetched: []const u8, size: usize) ![]u8 {
    return readBodyAllocBounded(allocator, reader, prefetched, size, max_body_bytes);
}

pub fn readBodyAllocBounded(
    allocator: std.mem.Allocator,
    reader: anytype,
    prefetched: []const u8,
    size: usize,
    max_bytes: usize,
) ![]u8 {
    if (size > max_bytes) return error.RequestTooLarge;
    const body = try allocator.alloc(u8, size);
    errdefer allocator.free(body);
    const have = @min(prefetched.len, size);
    @memcpy(body[0..have], prefetched[0..have]);
    var received: usize = have;
    while (received < size) {
        const count = try reader.read(body[received..size]);
        if (count == 0) return error.TruncatedRequest;
        received += count;
    }
    return body;
}

const ChunkedReader = struct {
    chunks: []const []const u8,
    chunk_index: usize = 0,
    offset: usize = 0,

    fn read(self: *ChunkedReader, out: []u8) error{}!usize {
        if (out.len == 0) return 0;
        while (self.chunk_index < self.chunks.len) {
            const chunk = self.chunks[self.chunk_index];
            if (self.offset < chunk.len) {
                const count = @min(out.len, chunk.len - self.offset);
                @memcpy(out[0..count], chunk[self.offset .. self.offset + count]);
                self.offset += count;
                if (self.offset == chunk.len) {
                    self.chunk_index += 1;
                    self.offset = 0;
                }
                return count;
            }
            self.chunk_index += 1;
            self.offset = 0;
        }
        return 0;
    }
};

test "readHead handles fragmented header reads and prefetched body bytes" {
    var reader = ChunkedReader{
        .chunks = &.{
            "POST /api/backend/start ",
            "HTTP/1.1\r\nHost: 127.0.0.1:8865\r\n",
            "Authorization: \t Bearer secret \t\r\n",
            "Content-Length: 11\r",
            "\n\r",
            "\n{\"ok\":",
            "true}",
        },
    };
    var buffer: [max_header_bytes + max_body_bytes]u8 = undefined;
    const head = try readHead(&reader, &buffer);

    try std.testing.expectEqualStrings("POST", head.method);
    try std.testing.expectEqualStrings("/api/backend/start", head.path);
    try std.testing.expectEqualStrings("{\"ok\":", head.prefetched);

    var it = head.headers();
    const h1 = (try it.next()) orelse return error.TestUnexpectedResult;
    try std.testing.expect(h1.is("host"));
    try std.testing.expectEqualStrings("127.0.0.1:8865", h1.value);

    const h2 = (try it.next()) orelse return error.TestUnexpectedResult;
    try std.testing.expect(h2.is("AUTHORIZATION"));
    try std.testing.expectEqualStrings("Bearer secret", h2.value);

    const h3 = (try it.next()) orelse return error.TestUnexpectedResult;
    try std.testing.expect(h3.is("Content-Length"));
    try std.testing.expectEqualStrings("11", h3.value);

    try std.testing.expect((try it.next()) == null);

    const body = try readBodyInto(&reader, &buffer, head, 11);
    try std.testing.expectEqualStrings("{\"ok\":true}", body);
}

test "readHead returns TruncatedRequest on premature EOF" {
    var reader = ChunkedReader{
        .chunks = &.{"GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\n"},
    };
    var buffer: [max_header_bytes]u8 = undefined;
    try std.testing.expectError(error.TruncatedRequest, readHead(&reader, &buffer));
}

test "readHead returns RequestTooLarge when 8192 bytes contain no terminator" {
    const chunk = [_]u8{'A'} ** 1024;
    var reader = ChunkedReader{
        .chunks = &.{ &chunk, &chunk, &chunk, &chunk, &chunk, &chunk, &chunk, &chunk, &chunk },
    };
    var buffer: [max_header_bytes + 64]u8 = undefined;
    try std.testing.expectError(error.RequestTooLarge, readHead(&reader, &buffer));
}

test "readHead returns BadRequest when method or path is missing" {
    var empty_line_reader = ChunkedReader{ .chunks = &.{"\r\n\r\n"} };
    var buffer: [max_header_bytes]u8 = undefined;
    try std.testing.expectError(error.BadRequest, readHead(&empty_line_reader, &buffer));

    var method_only_reader = ChunkedReader{ .chunks = &.{"GET\r\n\r\n"} };
    try std.testing.expectError(error.BadRequest, readHead(&method_only_reader, &buffer));
}

test "readBodyAlloc reads prefetched and fragmented bytes and detects EOF" {
    var reader = ChunkedReader{
        .chunks = &.{
            "POST /api/backend/exit HTTP/1.1\r\nContent-Length: 10\r\n\r\n1234",
            "567",
            "890",
        },
    };
    var buffer: [max_header_bytes]u8 = undefined;
    const head = try readHead(&reader, &buffer);
    const body = try readBodyAlloc(std.testing.allocator, &reader, head.prefetched, 10);
    defer std.testing.allocator.free(body);
    try std.testing.expectEqualStrings("1234567890", body);

    var truncated_reader = ChunkedReader{
        .chunks = &.{
            "POST /api/backend/exit HTTP/1.1\r\nContent-Length: 10\r\n\r\n1234",
            "56",
        },
    };
    const truncated_head = try readHead(&truncated_reader, &buffer);
    try std.testing.expectError(
        error.TruncatedRequest,
        readBodyAlloc(std.testing.allocator, &truncated_reader, truncated_head.prefetched, 10),
    );
}

test "readBodyAllocBounded accepts a body above the standard limit up to its custom limit" {
    const size = max_body_bytes + 1024;
    const custom_limit = max_body_bytes + 2048;
    const body_bytes = try std.testing.allocator.alloc(u8, size);
    defer std.testing.allocator.free(body_bytes);
    @memset(body_bytes, 'x');
    var reader = ChunkedReader{ .chunks = &.{body_bytes} };
    const body = try readBodyAllocBounded(std.testing.allocator, &reader, "", size, custom_limit);
    defer std.testing.allocator.free(body);
    try std.testing.expectEqual(size, body.len);
    try std.testing.expectEqual(@as(u8, 'x'), body[0]);
    try std.testing.expectEqual(@as(u8, 'x'), body[body.len - 1]);
}

test "readBodyAllocBounded rejects a body above its custom limit" {
    const limit = max_body_bytes + 1024;
    var reader = ChunkedReader{ .chunks = &.{} };
    try std.testing.expectError(
        error.RequestTooLarge,
        readBodyAllocBounded(std.testing.allocator, &reader, "", limit + 1, limit),
    );
}

test "readBodyInto supports empty body, max boundary, and rejects oversized or truncated bodies" {
    var empty_reader = ChunkedReader{
        .chunks = &.{"DELETE /api/web/presets/demo HTTP/1.1\r\nHost: 127.0.0.1:8867\r\n\r\n"},
    };
    var buffer: [max_header_bytes + max_body_bytes]u8 = undefined;
    const empty_head = try readHead(&empty_reader, &buffer);
    const empty_body = try readBodyInto(&empty_reader, &buffer, empty_head, 0);
    try std.testing.expectEqual(@as(usize, 0), empty_body.len);

    try std.testing.expectError(
        error.RequestTooLarge,
        readBodyInto(&empty_reader, &buffer, empty_head, max_body_bytes + 1),
    );
    try std.testing.expectError(
        error.RequestTooLarge,
        readBodyAlloc(std.testing.allocator, &empty_reader, "", max_body_bytes + 1),
    );

    var truncated_reader = ChunkedReader{
        .chunks = &.{ "PUT /api/web/config/playback HTTP/1.1\r\n\r\n{", "\"a\":1" },
    };
    const truncated_head = try readHead(&truncated_reader, &buffer);
    try std.testing.expectError(
        error.TruncatedRequest,
        readBodyInto(&truncated_reader, &buffer, truncated_head, 12),
    );
}

fn parseTestHead(raw: []const u8, buffer: []u8) !Head {
    var reader = ChunkedReader{ .chunks = &.{raw} };
    return readHead(&reader, buffer);
}

test "validateLoopbackHeaders accepts valid loopback headers and captures auth/content headers" {
    var buffer: [max_header_bytes]u8 = undefined;
    const head = try parseTestHead(
        "POST /api/web/config/playback HTTP/1.1\r\n" ++
            "Host: 127.0.0.1:8867\r\n" ++
            "Origin: http://127.0.0.1:8867\r\n" ++
            "Sec-Fetch-Site: same-origin\r\n" ++
            "Authorization: Bearer secret-token\r\n" ++
            "X-NSP-Token: web-token\r\n" ++
            "Content-Type: application/json\r\n" ++
            "Content-Length: 42\r\n\r\n",
        &buffer,
    );
    const validated = try validateLoopbackHeaders(head, 8867);
    try std.testing.expect(validated.host_ok);
    try std.testing.expect(validated.origin_ok);
    try std.testing.expect(validated.isLoopbackAllowed());
    try std.testing.expect(validated.has_origin);
    try std.testing.expectEqual(@as(usize, 42), validated.content_length);
    try std.testing.expectEqualStrings("Bearer secret-token", validated.authorization.?);
    try std.testing.expectEqualStrings("web-token", validated.nsp_token.?);
    try std.testing.expectEqualStrings("application/json", validated.content_type.?);
}

test "validateLoopbackHeaders rejects missing, mismatched, and duplicate Host headers" {
    var buffer: [max_header_bytes]u8 = undefined;

    const missing_host = try parseTestHead(
        "GET /api/backend/status HTTP/1.1\r\nConnection: close\r\n\r\n",
        &buffer,
    );
    const missing_result = try validateLoopbackHeaders(missing_host, 8865);
    try std.testing.expect(!missing_result.host_ok);
    try std.testing.expect(!missing_result.isLoopbackAllowed());
    try std.testing.expect(!missing_result.has_origin);

    const mismatched_host = try parseTestHead(
        "GET /api/backend/status HTTP/1.1\r\nHost: rebind.example:8865\r\n\r\n",
        &buffer,
    );
    const mismatched_result = try validateLoopbackHeaders(mismatched_host, 8865);
    try std.testing.expect(!mismatched_result.host_ok);
    try std.testing.expect(!mismatched_result.isLoopbackAllowed());

    const wrong_port = try parseTestHead(
        "GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:9999\r\n\r\n",
        &buffer,
    );
    const wrong_port_result = try validateLoopbackHeaders(wrong_port, 8865);
    try std.testing.expect(!wrong_port_result.host_ok);
    try std.testing.expect(!wrong_port_result.isLoopbackAllowed());

    const duplicate_host = try parseTestHead(
        "GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:8865\r\nHost: 127.0.0.1:8865\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(duplicate_host, 8865));
}

test "validateLoopbackHeaders rejects invalid Origin, mixed-case Sec-Fetch-Site, and invalid path" {
    var buffer: [max_header_bytes]u8 = undefined;

    const bad_origin = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nOrigin: https://evil.example\r\n\r\n",
        &buffer,
    );
    const bad_origin_result = try validateLoopbackHeaders(bad_origin, 8867);
    try std.testing.expect(bad_origin_result.host_ok);
    try std.testing.expect(!bad_origin_result.origin_ok);
    try std.testing.expect(!bad_origin_result.isLoopbackAllowed());
    try std.testing.expect(bad_origin_result.has_origin);

    const mixed_cross_site = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nSec-Fetch-Site: Cross-Site\r\n\r\n",
        &buffer,
    );
    const mixed_result = try validateLoopbackHeaders(mixed_cross_site, 8867);
    try std.testing.expect(mixed_result.host_ok);
    try std.testing.expect(!mixed_result.origin_ok);
    try std.testing.expect(!mixed_result.isLoopbackAllowed());

    const lower_cross_site = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nSec-Fetch-Site: cross-site\r\n\r\n",
        &buffer,
    );
    const lower_result = try validateLoopbackHeaders(lower_cross_site, 8867);
    try std.testing.expect(!lower_result.origin_ok);
    try std.testing.expect(!lower_result.isLoopbackAllowed());

    const bad_path = try parseTestHead(
        "GET http://127.0.0.1:8867/api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(bad_path, 8867));
}

test "validateLoopbackHeaders rejects Transfer-Encoding, duplicate Content-Length, and non-numeric Content-Length" {
    var buffer: [max_header_bytes]u8 = undefined;

    const transfer_encoding = try parseTestHead(
        "POST /api/backend/start HTTP/1.1\r\nHost: 127.0.0.1:8865\r\nTransfer-Encoding: chunked\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(transfer_encoding, 8865));

    const duplicate_length = try parseTestHead(
        "POST /api/backend/start HTTP/1.1\r\nHost: 127.0.0.1:8865\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(duplicate_length, 8865));

    const non_numeric_length = try parseTestHead(
        "POST /api/backend/start HTTP/1.1\r\nHost: 127.0.0.1:8865\r\nContent-Length: nope\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(non_numeric_length, 8865));

    const plus_length = try parseTestHead(
        "POST /api/backend/start HTTP/1.1\r\nHost: 127.0.0.1:8865\r\nContent-Length: +1\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(plus_length, 8865));

    const underscore_length = try parseTestHead(
        "POST /api/backend/start HTTP/1.1\r\nHost: 127.0.0.1:8865\r\nContent-Length: 1_0\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(underscore_length, 8865));

    const empty_length = try parseTestHead(
        "POST /api/backend/start HTTP/1.1\r\nHost: 127.0.0.1:8865\r\nContent-Length: \r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(empty_length, 8865));

    const overflow_length = try parseTestHead(
        "POST /api/backend/start HTTP/1.1\r\nHost: 127.0.0.1:8865\r\nContent-Length: 999999999999999999999999999999\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(overflow_length, 8865));
}

test "validateLoopbackHeaders rejects duplicate security and content headers and same-site Sec-Fetch-Site" {
    var buffer: [max_header_bytes]u8 = undefined;

    const dup_auth = try parseTestHead(
        "POST /api/backend/start HTTP/1.1\r\nHost: 127.0.0.1:8865\r\nAuthorization: Bearer a\r\nAuthorization: Bearer b\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(dup_auth, 8865));

    const dup_nsp_token = try parseTestHead(
        "POST /api/web/dsp/apply HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nX-NSP-Token: a\r\nX-NSP-Token: b\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(dup_nsp_token, 8867));

    const dup_content_type = try parseTestHead(
        "POST /api/web/dsp/apply HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nContent-Type: text/plain\r\nContent-Type: application/json\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(dup_content_type, 8867));

    const dup_origin = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nOrigin: http://127.0.0.1:8867\r\nOrigin: http://127.0.0.1:8867\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(dup_origin, 8867));

    const dup_sec_fetch = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nSec-Fetch-Site: same-origin\r\nSec-Fetch-Site: same-origin\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(dup_sec_fetch, 8867));

    const same_site = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nSec-Fetch-Site: same-site\r\n\r\n",
        &buffer,
    );
    const same_site_result = try validateLoopbackHeaders(same_site, 8867);
    try std.testing.expect(same_site_result.host_ok);
    try std.testing.expect(!same_site_result.origin_ok);
    try std.testing.expect(!same_site_result.isLoopbackAllowed());

    const mixed_same_site = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nSec-Fetch-Site: Same-Site\r\n\r\n",
        &buffer,
    );
    const mixed_same_site_result = try validateLoopbackHeaders(mixed_same_site, 8867);
    try std.testing.expect(!mixed_same_site_result.origin_ok);
    try std.testing.expect(!mixed_same_site_result.isLoopbackAllowed());

    const fetch_none = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nSec-Fetch-Site: none\r\n\r\n",
        &buffer,
    );
    const fetch_none_result = try validateLoopbackHeaders(fetch_none, 8867);
    try std.testing.expect(fetch_none_result.isLoopbackAllowed());
}

test "HeaderIterator and validateLoopbackHeaders reject obs-fold, missing colon, and bare CR/LF" {
    var buffer: [max_header_bytes]u8 = undefined;

    const obs_fold_sp = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\n continued\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(obs_fold_sp, 8867));

    const obs_fold_tab = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\n\tcontinued: value\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(obs_fold_tab, 8867));

    const missing_colon = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nMalformedLineWithoutColon\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(missing_colon, 8867));

    const empty_name = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\r\n: value\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(empty_name, 8867));

    const space_before_colon = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost : 127.0.0.1:8867\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(space_before_colon, 8867));

    const bare_lf = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\nX-Injected: 1\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(bare_lf, 8867));

    const bare_cr = try parseTestHead(
        "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:8867\rX-Injected: 1\r\n\r\n",
        &buffer,
    );
    try std.testing.expectError(error.BadRequest, validateLoopbackHeaders(bare_cr, 8867));

    try std.testing.expectError(
        error.BadRequest,
        parseTestHead("GET /api/web/status\nHTTP/1.1\r\nHost: 127.0.0.1:8867\r\n\r\n", &buffer),
    );
}
