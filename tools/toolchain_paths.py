"""Shared LLVM and Zig toolchain resolution and subprocess environment helpers."""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
import contextlib
import os
from pathlib import Path
import subprocess

REPO_ROOT = Path(__file__).resolve().parents[1]

DEFAULT_LLVM_CANDIDATES: tuple[str, ...] = (
    "work/rust-bootstrap/llvm-fast/llvm-mingw-20261006-ucrt-x86_64/bin",
    "work/lsac-toolchain/llvm-mingw-20261006-ucrt-x86_64/bin",
)
DEFAULT_ZIG_RELATIVE = "work/zig-bootstrap/zig-windows-x86_64-0.13.0/zig.exe"


def _resolve_candidate_path(candidate: str | Path, root: Path) -> Path:
    path = Path(candidate)
    if path.is_absolute():
        return path
    return root / path


def _missing_tools(directory: Path, tools: Sequence[str]) -> list[str]:
    return [name for name in tools if not (directory / name).is_file()]


def resolve_llvm_bin(
    root: Path = REPO_ROOT,
    *,
    explicit: str | Path | None = None,
    tools: Sequence[str] = (),
    env: Mapping[str, str] | None = None,
    strict: bool = False,
) -> Path:
    """Resolve the LLVM bin directory using Resolve-LlvmBin.ps1 candidate order.

    Order:
    1. Explicit path argument (if provided and non-empty).
    2. ``NSP_LLVM_BIN`` environment variable (if set and non-empty).
    3. ``work/rust-bootstrap/llvm-fast/llvm-mingw-20261006-ucrt-x86_64/bin``
    4. ``work/lsac-toolchain/llvm-mingw-20261006-ucrt-x86_64/bin``
    """
    resolved_root = Path(root).resolve()
    required_tools = tuple(
        dict.fromkeys(name.strip() for name in tools if name and name.strip())
    )

    if explicit is not None:
        explicit_text = str(explicit).strip()
        if explicit_text:
            explicit_dir = _resolve_candidate_path(explicit_text, resolved_root)
            if required_tools:
                missing = _missing_tools(explicit_dir, required_tools)
                if missing:
                    missing_list = ", ".join(missing)
                    raise FileNotFoundError(
                        f"LLVM toolchain directory '{explicit_dir}' is missing required tool(s): {missing_list}"
                    )
                return explicit_dir.resolve()
            if strict and not explicit_dir.is_dir():
                raise FileNotFoundError(
                    f"LLVM toolchain directory not found: {explicit_dir}"
                )
            return explicit_dir.resolve() if explicit_dir.is_dir() else explicit_dir

    environ = os.environ if env is None else env
    candidates: list[Path] = []
    env_llvm = environ.get("NSP_LLVM_BIN", "").strip()
    if env_llvm:
        candidates.append(_resolve_candidate_path(env_llvm, resolved_root))
    for relative in DEFAULT_LLVM_CANDIDATES:
        candidates.append(resolved_root / relative)

    for candidate in candidates:
        if required_tools:
            if not _missing_tools(candidate, required_tools):
                return candidate.resolve()
        elif candidate.is_dir():
            return candidate.resolve()

    if strict:
        searched = ", ".join(str(candidate) for candidate in candidates)
        if required_tools:
            required_list = ", ".join(required_tools)
            raise FileNotFoundError(
                f"LLVM toolchain directory containing required tool(s) ({required_list}) not found. "
                f"Checked: {searched}. Set NSP_LLVM_BIN or run tools/ci/Prepare-Windows.ps1."
            )
        raise FileNotFoundError(
            f"LLVM toolchain directory not found. Checked: {searched}. "
            "Set NSP_LLVM_BIN or run tools/ci/Prepare-Windows.ps1."
        )

    return candidates[0]


def resolve_clangxx(
    root: Path = REPO_ROOT,
    *,
    explicit: str | Path | None = None,
    env: Mapping[str, str] | None = None,
    strict: bool = False,
) -> Path:
    """Resolve ``clang++.exe``, honoring an explicit CLI path over ``NSP_LLVM_BIN``."""
    if explicit is not None:
        explicit_text = str(explicit).strip()
        if explicit_text:
            return Path(explicit_text).resolve(strict=strict)

    llvm_bin = resolve_llvm_bin(
        root=root,
        tools=("clang++.exe",),
        env=env,
        strict=strict,
    )
    compiler = llvm_bin / "clang++.exe"
    if strict:
        return compiler.resolve(strict=True)
    return compiler


def resolve_zig(
    root: Path = REPO_ROOT,
    *,
    explicit: str | Path | None = None,
    env: Mapping[str, str] | None = None,
    strict: bool = False,
) -> Path:
    """Resolve ``zig.exe`` using ``NSP_ZIG`` and the default bootstrap fallback."""
    resolved_root = Path(root).resolve()

    if explicit is not None:
        explicit_text = str(explicit).strip()
        if explicit_text:
            explicit_path = _resolve_candidate_path(explicit_text, resolved_root)
            if strict and not explicit_path.is_file():
                raise FileNotFoundError(f"Zig binary not found: {explicit_path}")
            return explicit_path.resolve() if explicit_path.is_file() else explicit_path

    environ = os.environ if env is None else env
    candidates: list[Path] = []
    env_zig = environ.get("NSP_ZIG", "").strip()
    if env_zig:
        candidates.append(_resolve_candidate_path(env_zig, resolved_root))
    candidates.append(resolved_root / DEFAULT_ZIG_RELATIVE)

    for candidate in candidates:
        if candidate.is_file():
            return candidate.resolve()

    if strict:
        searched = ", ".join(str(candidate) for candidate in candidates)
        raise FileNotFoundError(
            f"Zig binary not found. Checked: {searched}. "
            "Set NSP_ZIG or run tools/ci/Prepare-Windows.ps1."
        )

    return candidates[0]


def add_llvm_dll_directory(
    llvm_bin: str | Path | None = None,
    *,
    root: Path = REPO_ROOT,
    env: Mapping[str, str] | None = None,
):
    """Register the LLVM bin directory with ``os.add_dll_directory`` on Windows."""
    directory = (
        Path(llvm_bin) if llvm_bin is not None else resolve_llvm_bin(root=root, env=env)
    )
    add_dir = getattr(os, "add_dll_directory", None)
    if add_dir is None:
        return contextlib.nullcontext()
    return add_dir(str(directory))


def prepend_llvm_to_path(
    llvm_bin: str | Path | None = None,
    *,
    env: Mapping[str, str] | None = None,
    root: Path = REPO_ROOT,
) -> dict[str, str]:
    """Return a copy of ``env`` with the resolved LLVM bin directory prepended to ``PATH``."""
    base = dict(os.environ if env is None else env)
    directory = (
        Path(llvm_bin)
        if llvm_bin is not None
        else resolve_llvm_bin(root=root, env=base)
    )
    existing = base.get("PATH", "")
    base["PATH"] = f"{directory}{os.pathsep}{existing}" if existing else str(directory)
    return base


def build_zig_env(
    global_cache_dir: str | Path,
    local_cache_dir: str | Path,
    *,
    llvm_bin: str | Path | None = None,
    base_env: Mapping[str, str] | None = None,
    root: Path = REPO_ROOT,
) -> dict[str, str]:
    """Build an environment dict with Zig cache directories and optional LLVM ``PATH``."""
    env = dict(os.environ if base_env is None else base_env)
    if llvm_bin is not None:
        env = prepend_llvm_to_path(llvm_bin, env=env, root=root)
    env["ZIG_GLOBAL_CACHE_DIR"] = str(global_cache_dir)
    env["ZIG_LOCAL_CACHE_DIR"] = str(local_cache_dir)
    return env


def croksor_build_command(
    target_directory: str | Path,
    *,
    root: Path = REPO_ROOT,
) -> list[str]:
    """Return the PowerShell command to invoke ``modules/croksor/Build.ps1``."""
    return [
        "powershell",
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        str(Path(root) / "modules/croksor/Build.ps1"),
        "-TargetDirectory",
        str(target_directory),
    ]


def build_croksor(
    target_directory: str | Path,
    *,
    root: Path = REPO_ROOT,
    timeout: int = 120,
    env: Mapping[str, str] | None = None,
    runner: Callable[[list[str]], object] | None = None,
):
    """Invoke ``modules/croksor/Build.ps1`` via ``runner`` or ``subprocess.run``."""
    command = croksor_build_command(target_directory, root=root)
    if runner is not None:
        return runner(command)
    return subprocess.run(
        command,
        cwd=root,
        env=None if env is None else dict(env),
        check=True,
        timeout=timeout,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
