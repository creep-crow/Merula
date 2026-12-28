"""Suite-local ASIO C++20 build flags, runtime DLL copy, and logged runner helpers."""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from pathlib import Path
import shutil
import subprocess
import sys

REPO_ROOT = Path(__file__).resolve().parents[2]
_TOOLS_DIR = str(REPO_ROOT / "tools")
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)

from toolchain_paths import (  # noqa: E402
    add_llvm_dll_directory,
    build_croksor,
    build_zig_env,
    prepend_llvm_to_path,
    resolve_clangxx,
    resolve_llvm_bin,
    resolve_zig,
)

NATIVE_WARNING_FLAGS: tuple[str, ...] = (
    "-Wall",
    "-Wextra",
    "-Werror",
)
ASIO_COMMON_FLAGS: tuple[str, ...] = (
    "-std=c++20",
    "-O2",
    *NATIVE_WARNING_FLAGS,
    "-DUNICODE",
    "-D_UNICODE",
    "-DNOMINMAX",
)
ASIO_DEVICE_SOURCES: tuple[str, ...] = (
    "modules/audio-backends/src/asio_backend.cpp",
    "modules/audio-backends/src/asio_format.cpp",
    "modules/audio-backends/src/diagnostics.cpp",
    "modules/audio-backends/src/sinc_resampler.cpp",
)
ASIO_C_API_SOURCE = "modules/audio-backends/src/asio_output_c.cpp"
ASIO_LIBRARIES: tuple[str, ...] = (
    "-lole32",
    "-ladvapi32",
    "-luser32",
    "-luuid",
    "-lavrt",
    "-lwinmm",
)
ASIO_PROBE_LIBRARIES: tuple[str, ...] = (
    "-lole32",
    "-ladvapi32",
    "-luser32",
    "-luuid",
)
ASIO_RUNTIME_DLLS: tuple[str, ...] = ("libc++.dll", "libunwind.dll")
ZIG_SCHEDULER_COMMON_FLAGS: tuple[str, ...] = (
    "-target",
    "x86_64-windows-gnu",
    "-O",
    "ReleaseSafe",
)
ZIG_SCHEDULER_LINK_FLAGS: tuple[str, ...] = (
    "-lc",
    "-lws2_32",
    "-ladvapi32",
)
ZIG_SCHEDULER_INCLUDE_DIRS: tuple[str, ...] = (
    "modules/audio-backends/src",
    "modules/native-capture",
)


def asio_compile_flags(
    version: str,
    *,
    testing: bool = False,
    shared: bool = False,
    include_tests: bool = False,
    extra_flags: Sequence[str] = (),
) -> list[str]:
    """Return canonical C++20 clang++ flags for ``asio_backend`` targets."""
    flags = list(ASIO_COMMON_FLAGS)
    if testing:
        flags.append("-DSPATIAL_AUDIO_ASIO_TESTING")
    flags.append(f'-DSPATIALASIO_VERSION="{version}"')
    if shared:
        flags.extend(["-DNSP_ASIO_BUILD", "-shared"])
    flags.extend(extra_flags)
    flags.append("-Imodules/audio-backends/src")
    if include_tests:
        flags.append("-Imodules/audio-backends/tests")
    flags.extend(["-isystem", "modules/audio-backends/third_party/asio/common"])
    return flags


def asio_backend_sources(
    *,
    include_c_api: bool = False,
    root: Path | None = None,
) -> list[str | Path]:
    """Return ``asio_backend`` C++ sources, optionally prefixed with ``root``."""
    relative = (
        (ASIO_C_API_SOURCE, *ASIO_DEVICE_SOURCES)
        if include_c_api
        else ASIO_DEVICE_SOURCES
    )
    if root is None:
        return list(relative)
    return [Path(root) / path for path in relative]


def build_asio_clang_command(
    compiler: str | Path,
    *,
    version: str,
    output: str | Path,
    sources: Sequence[str | Path] = (),
    post_sources: Sequence[str | Path] = (),
    include_c_api: bool = False,
    testing: bool = False,
    shared: bool = False,
    include_tests: bool = False,
    extra_flags: Sequence[str] = (),
    libraries: Sequence[str] = ASIO_LIBRARIES,
    root: Path | None = None,
) -> list[str]:
    """Construct a complete C++20 ``clang++.exe`` command line for ASIO builds."""
    command: list[str | Path] = [
        compiler,
        *asio_compile_flags(
            version,
            testing=testing,
            shared=shared,
            include_tests=include_tests,
            extra_flags=extra_flags,
        ),
        *sources,
        *asio_backend_sources(include_c_api=include_c_api, root=root),
        *post_sources,
        *libraries,
        "-o",
        output,
    ]
    return [str(arg) for arg in command]


def copy_llvm_runtime_dlls(
    llvm_bin: str | Path,
    output_dir: str | Path,
    *,
    preserve_metadata: bool = False,
) -> list[Path]:
    """Copy ``libc++.dll`` and ``libunwind.dll`` next to built ASIO artifacts."""
    src_dir = Path(llvm_bin)
    dst_dir = Path(output_dir)
    copy_fn = shutil.copy2 if preserve_metadata else shutil.copyfile
    copied: list[Path] = []
    for runtime in ASIO_RUNTIME_DLLS:
        dst = dst_dir / runtime
        copy_fn(src_dir / runtime, dst)
        copied.append(dst)
    return copied


def run_logged(
    command: Sequence[str | Path],
    *,
    cwd: Path = REPO_ROOT,
    env: Mapping[str, str] | None = None,
    timeout: int = 90,
    log_file: Path | None = None,
    stdout_file: Path | None = None,
    stderr_file: Path | None = None,
    encoding: str | None = None,
    errors: str | None = None,
) -> subprocess.CompletedProcess[str]:
    """Run a command with ``CREATE_NO_WINDOW``, stream output, and capture logs."""
    kwargs: dict[str, object] = {
        "cwd": cwd,
        "env": None if env is None else dict(env),
        "capture_output": True,
        "text": True,
        "timeout": timeout,
        "creationflags": getattr(subprocess, "CREATE_NO_WINDOW", 0),
    }
    if encoding is not None:
        kwargs["encoding"] = encoding
    if errors is not None:
        kwargs["errors"] = errors

    result = subprocess.run([str(arg) for arg in command], **kwargs)
    if stdout_file is not None:
        stdout_file.write_text(result.stdout, encoding="utf-8")
    if stderr_file is not None:
        stderr_file.write_text(result.stderr, encoding="utf-8")
    combined = result.stdout + result.stderr
    print(combined, end="", flush=True)
    if log_file is not None:
        with log_file.open("a", encoding="utf-8") as log:
            log.write(combined)
    result.check_returncode()
    return result


def zig_scheduler_build_commands(
    zig: str | Path,
    output_dir: str | Path,
    *,
    root: Path = REPO_ROOT,
) -> list[list[str]]:
    """Return canonical Zig build commands for scheduler test and playback binaries."""
    root_path = Path(root)
    out_dir = Path(output_dir)
    include_flags: list[str] = []
    for include_dir in ZIG_SCHEDULER_INCLUDE_DIRS:
        include_flags.extend(["-I", str(root_path / include_dir)])
    exe_flags = [
        *ZIG_SCHEDULER_COMMON_FLAGS,
        *ZIG_SCHEDULER_LINK_FLAGS,
        *include_flags,
    ]
    return [
        [
            str(zig),
            "test",
            str(root_path / "modules/zig-scheduler/output_stream_tests.zig"),
            *ZIG_SCHEDULER_COMMON_FLAGS,
            f"-femit-bin={out_dir / 'stream-tests.exe'}",
        ],
        [
            str(zig),
            "build-exe",
            str(root_path / "modules/zig-scheduler/playback_probe.zig"),
            *exe_flags,
            f"-femit-bin={out_dir / 'playback-probe.exe'}",
        ],
        [
            str(zig),
            "build-exe",
            str(root_path / "modules/zig-scheduler/main.zig"),
            *exe_flags,
            f"-femit-bin={out_dir / 'merula-scheduler.exe'}",
        ],
    ]


def build_zig_scheduler_targets(
    zig: str | Path,
    output_dir: str | Path,
    *,
    root: Path = REPO_ROOT,
    env: Mapping[str, str] | None = None,
    timeout: int = 180,
    log_file: Path | None = None,
    runner: Callable[[list[str]], object] | None = None,
) -> dict[str, Path]:
    """Build ``stream-tests.exe``, ``playback-probe.exe``, and ``merula-scheduler.exe``."""
    root_path = Path(root)
    out_dir = Path(output_dir)
    for command in zig_scheduler_build_commands(zig, out_dir, root=root_path):
        if runner is not None:
            runner(command)
        else:
            run_logged(
                command,
                cwd=root_path,
                env=env,
                timeout=timeout,
                log_file=log_file,
            )
    return {
        "stream_tests": out_dir / "stream-tests.exe",
        "playback_probe": out_dir / "playback-probe.exe",
        "scheduler": out_dir / "merula-scheduler.exe",
    }


__all__ = [
    "ASIO_COMMON_FLAGS",
    "ASIO_C_API_SOURCE",
    "ASIO_DEVICE_SOURCES",
    "ASIO_LIBRARIES",
    "ASIO_PROBE_LIBRARIES",
    "ASIO_RUNTIME_DLLS",
    "NATIVE_WARNING_FLAGS",
    "REPO_ROOT",
    "ZIG_SCHEDULER_COMMON_FLAGS",
    "ZIG_SCHEDULER_INCLUDE_DIRS",
    "ZIG_SCHEDULER_LINK_FLAGS",
    "add_llvm_dll_directory",
    "asio_backend_sources",
    "asio_compile_flags",
    "build_asio_clang_command",
    "build_croksor",
    "build_zig_env",
    "build_zig_scheduler_targets",
    "copy_llvm_runtime_dlls",
    "prepend_llvm_to_path",
    "resolve_clangxx",
    "resolve_llvm_bin",
    "resolve_zig",
    "run_logged",
    "zig_scheduler_build_commands",
]
