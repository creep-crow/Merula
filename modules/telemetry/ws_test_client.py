"""Shared RFC 6455 WebSocket client helpers for telemetry tests and benchmarks."""

import base64
import json
import os
import struct


def build_upgrade_request(
    port,
    *,
    path="/v1/telemetry",
    origin="http://127.0.0.1:8865",
    host=None,
    key=None,
    extensions=None,
):
    if host is None:
        host = f"127.0.0.1:{port}"
    if key is None:
        key = base64.b64encode(os.urandom(16)).decode("ascii")
    extra = (
        f"Sec-WebSocket-Extensions: {extensions}\r\n" if extensions is not None else ""
    )
    return (
        f"GET {path} HTTP/1.1\r\n"
        f"Host: {host}\r\n"
        f"Origin: {origin}\r\n"
        f"Upgrade: websocket\r\n"
        f"Connection: Upgrade\r\n"
        f"Sec-WebSocket-Version: 13\r\n"
        f"Sec-WebSocket-Key: {key}\r\n"
        f"{extra}\r\n"
    ).encode("ascii")


def read_upgrade_response(sock, *, error_cls=AssertionError):
    response = bytearray()
    while not response.endswith(b"\r\n\r\n"):
        chunk = sock.recv(1)
        if not chunk:
            raise error_cls("Upgrade closed")
        response.extend(chunk)
    raw = bytes(response)
    if not raw.startswith(b"HTTP/1.1 101 "):
        raise error_cls(raw)
    return raw


def mask_frame(opcode, body, mask=b"abcd", *, rsv=0):
    if len(mask) != 4:
        raise ValueError("WebSocket mask must be 4 bytes")
    head = bytes([0x80 | (rsv & 0x70) | (opcode & 0x0F)])
    length = len(body)
    if length < 126:
        head += bytes([0x80 | length])
    elif length < 65536:
        head += b"\xfe" + struct.pack("!H", length)
    else:
        head += b"\xff" + struct.pack("!Q", length)
    masked = bytes(value ^ mask[i % 4] for i, value in enumerate(body))
    return head + mask + masked


def recv_exact(sock, size, *, error_cls=AssertionError):
    data = bytearray()
    while len(data) < size:
        chunk = sock.recv(size - len(data))
        if not chunk:
            raise error_cls("WebSocket closed")
        data.extend(chunk)
    return bytes(data)


def read_raw_frame(sock, *, error_cls=AssertionError):
    first, second = recv_exact(sock, 2, error_cls=error_cls)
    size = second & 0x7F
    if size == 126:
        size = struct.unpack("!H", recv_exact(sock, 2, error_cls=error_cls))[0]
    elif size == 127:
        size = struct.unpack("!Q", recv_exact(sock, 8, error_cls=error_cls))[0]
    if second & 0x80:
        mask = recv_exact(sock, 4, error_cls=error_cls)
        payload = recv_exact(sock, size, error_cls=error_cls)
        payload = bytes(value ^ mask[i % 4] for i, value in enumerate(payload))
    else:
        payload = recv_exact(sock, size, error_cls=error_cls)
    return first, payload


def read_frame(sock, *, error_cls=AssertionError):
    first, payload = read_raw_frame(sock, error_cls=error_cls)
    return first & 0x0F, payload


def read_json_frame(sock, *, error_cls=AssertionError):
    opcode, payload = read_frame(sock, error_cls=error_cls)
    if opcode != 1:
        raise error_cls(f"Unexpected opcode: {opcode}")
    return json.loads(payload)
