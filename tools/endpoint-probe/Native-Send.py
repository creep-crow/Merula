# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Owned bounded native shared-memory receiver; Frida only carries control messages."""

import ctypes as C
import json
import pathlib
import struct
import threading
import time
import uuid

ROOT = pathlib.Path(__file__).resolve().parents[2]
HEADER = 8192
PAYLOAD = 160 * (32 + 4096 * 4)
BINARY_HEADER_MAGIC = 0x4250534E
BINARY_HEADER_VERSION = 1
BINARY_HEADER_FLAG_NON_UNIFORM = 0x0001
BINARY_HEADER_STRUCT = struct.Struct("<IHHIIQQQQQQ")
BINARY_HEADER_MAX_OBJECTS = 160


def decode_packet_header(raw: bytes) -> dict:
    """Decode an NSP v1 packet header (binary NSPB format or legacy JSON)."""
    if not raw:
        raise ValueError("Empty packet header")
    if raw[0] == ord("{"):
        return json.loads(raw)
    if len(raw) < BINARY_HEADER_STRUCT.size:
        raise ValueError(f"Truncated binary packet header: {len(raw)} bytes")
    (
        magic,
        version,
        flags,
        count,
        frames_uniform,
        block,
        sequence,
        ordinal,
        capture_qpc_ns,
        copy_done_qpc_ns,
        send_qpc_ns,
    ) = BINARY_HEADER_STRUCT.unpack_from(raw, 0)
    if magic != BINARY_HEADER_MAGIC:
        raise ValueError(f"Invalid binary packet header magic: 0x{magic:08x}")
    if version != BINARY_HEADER_VERSION:
        raise ValueError(f"Unsupported binary packet header version: {version}")
    if flags & ~BINARY_HEADER_FLAG_NON_UNIFORM:
        raise ValueError(f"Invalid binary packet header flags: 0x{flags:04x}")
    record = {
        "block": hex(block),
        "sequence": sequence,
        "ordinal": ordinal,
        "count": count,
        "captureQpcNs": capture_qpc_ns,
        "copyDoneQpcNs": copy_done_qpc_ns,
        "sendQpcNs": send_qpc_ns,
    }
    if flags & BINARY_HEADER_FLAG_NON_UNIFORM:
        if frames_uniform != 0:
            raise ValueError("Ambiguous non-uniform binary header: frames_uniform != 0")
        if not 1 <= count <= BINARY_HEADER_MAX_OBJECTS:
            raise ValueError(f"Invalid non-uniform object count: {count}")
        expected = BINARY_HEADER_STRUCT.size + count * 4
        if len(raw) != expected:
            raise ValueError(
                f"Invalid non-uniform binary header length: {len(raw)} != {expected}"
            )
        record["frames"] = list(
            struct.unpack_from(f"<{count}I", raw, BINARY_HEADER_STRUCT.size)
        )
    else:
        if len(raw) != BINARY_HEADER_STRUCT.size:
            raise ValueError(
                f"Invalid uniform binary header length: {len(raw)} != {BINARY_HEADER_STRUCT.size}"
            )
        record["framesUniform"] = frames_uniform
    return record


class Receiver:
    def __init__(self, target_pid=None, dll_path=None):
        self.dll_path = (
            pathlib.Path(dll_path).resolve(strict=True)
            if dll_path
            else ROOT / "build/native-send/nsp_native_send.dll"
        )
        self.lib = C.CDLL(str(self.dll_path))
        signatures = {
            "nsp_link_open": ([C.c_wchar_p, C.c_wchar_p, C.c_int], C.c_void_p),
            "nsp_link_close": ([C.c_void_p], None),
            "nsp_link_read": (
                [
                    C.c_void_p,
                    C.c_void_p,
                    C.c_uint32,
                    C.c_void_p,
                    C.c_uint32,
                    C.c_void_p,
                ],
                C.c_int,
            ),
            "nsp_link_wait": ([C.c_void_p, C.c_uint32], C.c_int),
            "nsp_link_wake": ([C.c_void_p], C.c_int),
        }
        for n, (args, r) in signatures.items():
            f = getattr(self.lib, n)
            f.argtypes = args
            f.restype = r
        prefix = "Local\\"
        if target_pid is not None:
            import os

            k = C.WinDLL("kernel32", use_last_error=True)
            k.ProcessIdToSessionId.argtypes = [C.c_uint32, C.POINTER(C.c_uint32)]
            k.ProcessIdToSessionId.restype = C.c_int
            sessions = []
            for pid in (os.getpid(), target_pid):
                sid = C.c_uint32()
                if not k.ProcessIdToSessionId(pid, C.byref(sid)):
                    raise C.WinError(C.get_last_error())
                sessions.append(sid.value)
            if sessions[0] != sessions[1]:
                prefix = "Global\\"
        token = uuid.uuid4().hex
        self.config = {
            "dll": str(self.dll_path),
            "name": prefix + "NSP-" + token,
            "event": prefix + "NSP-event-" + token,
        }
        self.handle = self.lib.nsp_link_open(
            self.config["name"], self.config["event"], 1
        )
        if not self.handle:
            raise OSError(
                "Native receiver create failed: Win32 "
                + str(self.lib.nsp_link_open_error())
                + "; cross-session Global mapping requires elevated creation"
            )
        self.stop = threading.Event()
        self.thread = None
        self.received = 0
        self.errors = []
        self.summary = None
        self.thread_id = None

    def start(self, callback):
        if self.thread:
            raise RuntimeError("Receiver already started")

        def loop():
            self.thread_id = threading.get_native_id()
            header = C.create_string_buffer(HEADER)
            data = C.create_string_buffer(PAYLOAD)
            sizes = (C.c_uint32 * 2)()
            try:
                while True:
                    result = self.lib.nsp_link_read(
                        self.handle, header, HEADER, data, PAYLOAD, sizes
                    )
                    if result < 0:
                        raise RuntimeError("Native read: " + str(result))
                    if result:
                        received_at = time.perf_counter_ns()
                        record = decode_packet_header(C.string_at(header, sizes[0]))
                        record["receiverReadQpcNs"] = received_at
                        raw = C.string_at(data, sizes[1])
                        callback(
                            {
                                "type": "send",
                                "payload": {"kind": "snapshot", "record": record},
                            },
                            raw,
                        )
                        self.received += 1
                    elif self.stop.is_set():
                        break
                    elif self.lib.nsp_link_wait(self.handle, 100) < 0:
                        raise RuntimeError("Native wait failed")
            except Exception as exc:
                self.errors.append(repr(exc))

        self.thread = threading.Thread(
            target=loop, name="native-send-receiver", daemon=True
        )
        self.thread.start()

    def finish(self):
        if self.summary is not None:
            return self.summary
        self.stop.set()
        self.lib.nsp_link_wake(self.handle)
        if self.thread:
            self.thread.join(5)
        if self.thread and self.thread.is_alive():
            raise RuntimeError("Receiver did not stop; mapping retained")
        self.lib.nsp_link_close(self.handle)
        self.handle = None
        self.summary = {
            "received": self.received,
            "errors": self.errors,
            "threadId": self.thread_id,
            "threadStopped": True,
            "passed": not self.errors,
        }
        return self.summary
