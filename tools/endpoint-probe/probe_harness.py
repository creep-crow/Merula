"""Shared sibling loader, native ring writer, header builder, and polling helpers."""

import ctypes as C
import importlib.util
import json
import pathlib
import time

PROBE_DIR = pathlib.Path(__file__).resolve().parent
_WRITER_SIGNATURES = {
    "nsp_link_open": ([C.c_wchar_p, C.c_wchar_p, C.c_int], C.c_void_p),
    "nsp_link_close": ([C.c_void_p], None),
    "nsp_link_send": (
        [C.c_void_p, C.c_void_p, C.c_uint32, C.c_void_p, C.c_uint32],
        C.c_int,
    ),
}


def load_sibling(module_name, filename):
    spec = importlib.util.spec_from_file_location(module_name, PROBE_DIR / filename)
    if spec is None or spec.loader is None:
        raise ImportError(f"Cannot load sibling module {filename!r}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class RingWriter:
    def __init__(self, lib, config):
        self.lib = lib
        for name, (args, restype) in _WRITER_SIGNATURES.items():
            fn = getattr(lib, name)
            fn.argtypes, fn.restype = args, restype
        self.handle = lib.nsp_link_open(config["name"], config["event"], 0)
        if not self.handle:
            err = (
                lib.nsp_link_open_error() if hasattr(lib, "nsp_link_open_error") else 0
            )
            raise OSError(f"nsp_link_open failed: Win32 {err}")

    def send(self, header, data, header_len=None, data_len=None):
        if self.handle is None:
            raise RuntimeError("RingWriter is closed")
        nh = len(header) if header_len is None else header_len
        nd = len(data) if data_len is None else data_len
        return self.lib.nsp_link_send(self.handle, header, nh, data, nd)

    def close(self):
        if self.handle is not None:
            handle, self.handle = self.handle, None
            self.lib.nsp_link_close(handle)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()
        return False


def build_ring_header(
    sequence, *, block="0x123", count=1, frames_uniform=480, qpc_ns=None, **overrides
):
    now = time.perf_counter_ns() if qpc_ns is None else qpc_ns
    record = dict(
        block=block,
        sequence=sequence,
        count=count,
        framesUniform=frames_uniform,
        captureQpcNs=now,
        copyDoneQpcNs=now,
        sendQpcNs=now,
    )
    record.update(overrides)
    return json.dumps(record).encode()


def wait_until(predicate, timeout_s=3.0, interval_s=0.001):
    deadline = time.monotonic() + timeout_s
    while not predicate():
        if time.monotonic() >= deadline:
            return False
        time.sleep(interval_s)
    return True
