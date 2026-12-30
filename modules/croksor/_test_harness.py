"""Suite-local ctypes bindings and toolchain helpers for modules/croksor/ harnesses."""

from __future__ import annotations

import ctypes as C
import json
from pathlib import Path
import sys

REPO_ROOT = Path(__file__).resolve().parents[2]
_TOOLS_DIR = str(REPO_ROOT / "tools")
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)

from toolchain_paths import (  # noqa: E402
    add_llvm_dll_directory,
    build_croksor,
    build_zig_env,
    croksor_build_command,
    prepend_llvm_to_path,
    resolve_llvm_bin,
    resolve_zig,
)

CALLBACK = C.CFUNCTYPE(
    C.c_int,
    C.c_void_p,
    C.c_uint64,
    C.POINTER(C.c_float),
    C.c_uint32,
    C.c_uint32,
)
Process = C.CFUNCTYPE(
    C.c_int,
    C.c_void_p,
    C.c_uint32,
    C.POINTER(C.c_float),
    C.c_uint32,
    C.c_uint32,
    C.POINTER(C.c_uint32),
)
Release = C.CFUNCTYPE(None, C.c_void_p)
Publish = C.CFUNCTYPE(
    C.c_int,
    C.c_void_p,
    C.c_uint64,
    C.POINTER(C.c_float),
    C.c_uint32,
    C.c_uint32,
    C.c_uint32,
    C.c_void_p,
    Release,
)

PACKET_SIGNATURES: dict[str, tuple[list[object], object]] = {
    "nsp_packet_create": ([C.c_uint32] * 5 + [C.c_double], C.c_void_p),
    "nsp_packet_render": (
        [
            C.c_void_p,
            C.c_uint64,
            C.c_uint32,
            C.c_char_p,
            C.c_size_t,
            C.POINTER(C.c_float),
            C.c_size_t,
        ],
        C.c_int,
    ),
    "nsp_packet_destroy": ([C.c_void_p], None),
}

PIPELINE_SIGNATURES: dict[str, tuple[list[object], object]] = {
    "nsp_pipeline_create": ([C.c_uint32] * 4 + [C.c_char_p], C.c_void_p),
    "nsp_pipeline_create_with_position_mapping": (
        [C.c_uint32] * 5 + [C.c_double, C.c_char_p],
        C.c_void_p,
    ),
    "nsp_pipeline_create_spatial": (
        [C.c_uint32, C.c_uint32, C.c_char_p, C.c_char_p],
        C.c_void_p,
    ),
    "nsp_pipeline_create_layout": (
        [C.c_uint32] * 4 + [C.c_double, C.c_char_p, C.c_char_p],
        C.c_void_p,
    ),
    "nsp_pipeline_create_live": (
        [C.c_uint32] * 4 + [C.c_double, C.c_char_p, C.c_char_p, C.c_uint32],
        C.c_void_p,
    ),
    "nsp_pipeline_create_unified_v3": (
        [
            C.c_uint32,
            C.c_uint32,
            C.c_double,
            C.c_char_p,
            C.c_char_p,
            C.c_uint32,
            C.c_uint32,
            C.c_double,
            C.c_double,
            C.c_uint32,
            C.c_void_p,
            C.c_uint32,
        ],
        C.c_void_p,
    ),
    "nsp_pipeline_input": ([C.c_void_p, C.c_uint32], C.c_void_p),
    "nsp_pipeline_unified_stats": ([C.c_void_p, C.c_char_p, C.c_size_t], C.c_size_t),
    "nsp_pipeline_submit": (
        [C.c_void_p, C.c_uint64, C.c_uint32, C.c_char_p, C.c_size_t],
        C.c_int,
    ),
    "nsp_pipeline_progress": ([C.c_void_p], C.c_uint64),
    "nsp_pipeline_finish": ([C.c_void_p, C.c_void_p, C.c_size_t], C.c_size_t),
    "nsp_pipeline_destroy": ([C.c_void_p], None),
    "nsp_pipeline_telemetry_enable": ([C.c_void_p, C.c_uint32], C.c_int),
    "nsp_pipeline_tap_read": ([C.c_void_p, C.c_void_p, C.c_size_t], C.c_size_t),
    "nsp_pipeline_set_output_sink": ([C.c_void_p, CALLBACK, C.c_void_p], C.c_int),
    "nsp_pipeline_set_pool_output": (
        [C.c_void_p, Process, Publish, C.c_void_p],
        C.c_int,
    ),
}


def _apply_signatures(
    lib,
    signatures: dict[str, tuple[list[object], object]],
    *,
    required: bool = False,
):
    for name, (argtypes, restype) in signatures.items():
        fn = getattr(lib, name, None)
        if fn is None:
            if required:
                raise AttributeError(f"Library is missing required symbol: {name}")
            continue
        fn.argtypes = list(argtypes)
        if restype is not None:
            fn.restype = restype
    return lib


def bind_packet_api(lib, *, required: bool = True):
    """Bind canonical ``nsp_packet_*`` ctypes signatures onto ``lib``."""
    return _apply_signatures(lib, PACKET_SIGNATURES, required=required)


def bind_pipeline_api(lib, *, required: bool = False):
    """Bind canonical ``nsp_pipeline_*`` ctypes signatures onto ``lib``."""
    return _apply_signatures(lib, PIPELINE_SIGNATURES, required=required)


def load_croksor_library(
    path: str | Path,
    *,
    bind_packet: bool = True,
    bind_pipeline: bool = True,
    require_packet: bool = False,
) -> C.CDLL:
    """Load a croksor DLL and bind its packet and/or pipeline C ABI exports."""
    lib = C.CDLL(str(path))
    if bind_packet:
        bind_packet_api(lib, required=require_packet)
    if bind_pipeline:
        bind_pipeline_api(lib, required=False)
    return lib


def finish_pipeline_report(
    lib,
    handle,
    *,
    max_bytes: int = 1024 * 1024,
) -> dict:
    """Finish a croksor pipeline handle and decode its JSON summary report."""
    size = lib.nsp_pipeline_finish(handle, None, 0)
    assert 0 < size < max_bytes, (
        f"Unexpected nsp_pipeline_finish report size: {size} "
        f"(expected 0 < size < {max_bytes})"
    )
    buf = C.create_string_buffer(size)
    written = lib.nsp_pipeline_finish(handle, buf, size)
    assert written == size, (
        f"nsp_pipeline_finish length mismatch: got {written}, expected {size}"
    )
    return json.loads(buf.value)


__all__ = [
    "CALLBACK",
    "PACKET_SIGNATURES",
    "PIPELINE_SIGNATURES",
    "Process",
    "Publish",
    "REPO_ROOT",
    "Release",
    "add_llvm_dll_directory",
    "bind_packet_api",
    "bind_pipeline_api",
    "build_croksor",
    "build_zig_env",
    "croksor_build_command",
    "finish_pipeline_report",
    "load_croksor_library",
    "prepend_llvm_to_path",
    "resolve_llvm_bin",
    "resolve_zig",
]
