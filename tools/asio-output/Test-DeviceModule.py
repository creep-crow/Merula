# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Build and run the extracted device with a fake driver; never open real ASIO."""

import argparse
import ctypes
import os
from pathlib import Path
import subprocess

from _asio_harness import (
    ASIO_C_API_SOURCE,
    ASIO_DEVICE_SOURCES,
    ASIO_LIBRARIES,
    NATIVE_WARNING_FLAGS,
    REPO_ROOT as ROOT,
    add_llvm_dll_directory,
    asio_compile_flags,
    build_zig_env,
    copy_llvm_runtime_dlls,
    prepend_llvm_to_path,
    resolve_clangxx,
    resolve_zig,
)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--compiler",
        type=Path,
        default=None,
        help="Path to clang++.exe (defaults to NSP_LLVM_BIN or bundled LLVM)",
    )
    parser.add_argument(
        "--output", type=Path, default=ROOT / "build/dev16-asio-device-step1"
    )
    parser.add_argument(
        "--host-abi",
        action="store_true",
        help="Also compile/run the Zig 0.13 offline C ABI consumer",
    )
    return parser


def resolve_compiler_arg(
    compiler_arg: Path | None,
    *,
    root: Path = ROOT,
    env=None,
    strict: bool = True,
) -> Path:
    return resolve_clangxx(root=root, explicit=compiler_arg, env=env, strict=strict)


def main():
    parser = build_parser()
    args = parser.parse_args()
    compiler = resolve_compiler_arg(args.compiler, root=ROOT, strict=True)
    output = args.output.resolve()
    temporary = output / "temp"
    temporary.mkdir(parents=True, exist_ok=True)
    env = prepend_llvm_to_path(
        compiler.parent,
        env=dict(os.environ, TEMP=str(temporary), TMP=str(temporary)),
    )
    flags = asio_compile_flags("dev16-module-test", testing=True)
    device = list(ASIO_DEVICE_SOURCES)
    libraries = list(ASIO_LIBRARIES)
    # asio-runtime executes ~10.2M HighQualitySinc frames across its 24-cell
    # starvation matrix, stall-reset, spectral, and clock-gating tests (~42s
    # pure compute on fast x86_64, longer on 2-vCPU CI runners); its internal
    # concurrency waits enforce 5s deadlines so deadlocks fail fast.
    for name, source, run_timeout in (
        ("asio-device", "modules/audio-backends/tests/asio_device_tests.cpp", 30),
        ("asio-runtime", "modules/audio-backends/tests/asio_runtime_tests.cpp", 180),
    ):
        executable = output / (name + ".exe")
        subprocess.run(
            [
                str(compiler),
                *flags,
                source,
                *device,
                *libraries,
                "-o",
                str(executable),
            ],
            cwd=ROOT,
            env=env,
            check=True,
        )
        subprocess.run(
            [str(executable)], cwd=ROOT, env=env, check=True, timeout=run_timeout
        )
    # Check extracted real-driver/ABI compatibility without linking or starting
    # a capture host, renderer or device.
    production = asio_compile_flags("dev16-module-test", testing=False)
    subprocess.run(
        [
            str(compiler),
            *production,
            "-DNSP_ASIO_STATIC",
            "-fsyntax-only",
            "modules/audio-backends/src/asio_backend.cpp",
            ASIO_C_API_SOURCE,
        ],
        cwd=ROOT,
        env=env,
        check=True,
    )
    c_object = output / "asio-c-header.o"
    subprocess.run(
        [
            str(compiler),
            "-x",
            "c",
            "-std=c11",
            *NATIVE_WARNING_FLAGS,
            "-DNSP_ASIO_STATIC",
            "-Imodules/audio-backends/src",
            "-c",
            "modules/audio-backends/tests/asio_c_header_test.c",
            "-o",
            str(c_object),
        ],
        cwd=ROOT,
        env=env,
        check=True,
    )
    executable = output / "asio-c-api.exe"
    subprocess.run(
        [
            str(compiler),
            *flags,
            "-DNSP_ASIO_STATIC",
            "modules/audio-backends/tests/asio_c_api_tests.cpp",
            str(c_object),
            ASIO_C_API_SOURCE,
            *device,
            *libraries,
            "-o",
            str(executable),
        ],
        cwd=ROOT,
        env=env,
        check=True,
    )
    # asio-c-api executes ~9.6M HighQualitySinc frames across its 24-cell
    # clock-sync starvation matrix and stall-during-reset recovery (~35s pure
    # compute on x86_64, longer on 2-vCPU CI runners); its internal concurrent
    # handoff waits enforce 5s deadlines so deadlocks fail fast.
    subprocess.run([str(executable)], cwd=ROOT, env=env, check=True, timeout=180)
    dll = output / "NSP.AsioOutput.dll"
    subprocess.run(
        [
            str(compiler),
            *production,
            "-DNSP_ASIO_BUILD",
            "-shared",
            ASIO_C_API_SOURCE,
            *device,
            *libraries,
            "-o",
            str(dll),
        ],
        cwd=ROOT,
        env=env,
        check=True,
    )
    # The module may be moved out of this build directory. Keep its runtime
    # dependencies together instead of depending on the test compiler PATH.
    copy_llvm_runtime_dlls(compiler.parent, output, preserve_metadata=True)
    # Real-driver DLL export smoke only. Invalid config returns before COM or
    # driver creation; this deliberately does NOT open/enumerate any device.
    with add_llvm_dll_directory(compiler.parent):
        library = ctypes.CDLL(str(dll))
        library.nsp_asio_abi_version.restype = ctypes.c_uint32
        assert library.nsp_asio_abi_version() == 1
        for name in (
            "start",
            "submit",
            "prime",
            "service",
            "service_wait",
            "signal_wake",
            "finish_input",
            "hold",
            "get_stats",
            "get_device_frames",
            "stop",
            "close",
            "last_error",
        ):
            getattr(library, "nsp_asio_" + name)
        header = (ctypes.c_uint32 * 2)(8, 1)
        handle = ctypes.c_void_p()
        library.nsp_asio_open.argtypes = [
            ctypes.c_void_p,
            ctypes.POINTER(ctypes.c_void_p),
        ]
        library.nsp_asio_open.restype = ctypes.c_int32
        assert (
            library.nsp_asio_open(header, ctypes.byref(handle)) == -22
            and not handle.value
        )
        print(
            "Production DLL: C exports/version/invalid-config smoke passed; no driver opened."
        )
    if args.host_abi:
        zig = resolve_zig(ROOT)
        host = output / "asio-host-abi.exe"
        zig_env = build_zig_env(
            output / "zig-global",
            output / "zig-cache",
            base_env=env,
        )
        subprocess.run(
            [
                str(zig),
                "build-exe",
                str(ROOT / "tools/asio-output/Test-HostAbi.zig"),
                "-target",
                "x86_64-windows-gnu",
                "-O",
                "ReleaseSafe",
                "-lc",
                "-I",
                str(ROOT / "modules/audio-backends/src"),
                "-femit-bin=" + str(host),
            ],
            cwd=ROOT,
            env=zig_env,
            check=True,
        )
        subprocess.run([str(host), str(dll)], cwd=ROOT, env=env, check=True, timeout=15)


if __name__ == "__main__":
    main()
