# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""N05 only: fake driver DLL + actual Zig owner-thread adapter; no real ASIO."""

import argparse
import ctypes
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from _asio_harness import (
    ASIO_RUNTIME_DLLS,
    REPO_ROOT as ROOT,
    build_asio_clang_command,
    build_zig_env,
    copy_llvm_runtime_dlls,
    resolve_llvm_bin,
    resolve_zig,
    run_logged,
)

_ALL_PASSED_RE = re.compile(r"^All (\d+) tests passed\.$", re.MULTILINE)
_SUMMARY_COUNTS_RE = re.compile(
    r"^(\d+) passed; (\d+) skipped; (\d+) failed\.$", re.MULTILINE
)
_ICACLS_FLAGS = (
    {"creationflags": subprocess.CREATE_NO_WINDOW}
    if hasattr(subprocess, "CREATE_NO_WINDOW")
    else {}
)


def is_windows_elevated() -> bool:
    if os.name != "nt":
        return False
    try:
        return bool(ctypes.windll.shell32.IsUserAnAdmin())
    except (AttributeError, OSError):
        return False


def run_icacls(*icacls_args: str) -> None:
    result = subprocess.run(
        ["icacls.exe", *icacls_args],
        capture_output=True,
        # Redirected icacls output uses the OEM code page even in Python UTF-8 mode.
        encoding="oem" if os.name == "nt" else "utf-8",
        errors="backslashreplace",
        timeout=15,
        **_ICACLS_FLAGS,
    )
    if result.returncode != 0:
        raise AssertionError(
            f"icacls.exe {' '.join(icacls_args)} failed ({result.returncode}): "
            f"{result.stderr or result.stdout}"
        )


def stage_trusted_install_subtree(path: Path, install_root: Path) -> None:
    """Match Invoke-InstallLayoutStage.ps1 owner and ACL inheritance on staged subtrees.

    Python 3.13+ TemporaryDirectory passes mode 0o700 on Windows, which creates a
    protected DACL granting full access to the current user SID instead of inheriting
    install_root's admin-owned ACL. Reset inheritance and owner on the disposable
    fixture directory so module_guard.zig evaluates the real staged install ACL.
    """
    if not is_windows_elevated():
        return
    resolved = Path(path).resolve()
    resolved_root = Path(install_root).resolve()
    if not resolved.is_relative_to(resolved_root) or resolved == resolved_root:
        raise AssertionError(
            f"Refusing to alter ACL outside staged install root: {resolved}"
        )
    run_icacls(str(resolved), "/setowner", "*S-1-5-32-544", "/T", "/Q")
    run_icacls(str(resolved), "/reset", "/T", "/Q")


def lock_disposable_stage_root(stage_root: Path) -> None:
    """Apply the admin-owned install-layout ACL to a standalone disposable stage root."""
    if not is_windows_elevated():
        return
    resolved = Path(stage_root).resolve()
    if resolved == ROOT.resolve() or resolved.is_relative_to(ROOT.resolve()):
        raise AssertionError(
            f"Refusing to alter ACL inside repository root: {resolved}"
        )
    run_icacls(str(resolved), "/setowner", "*S-1-5-32-544", "/Q")
    run_icacls(
        str(resolved),
        "/inheritance:r",
        "/grant:r",
        "*S-1-5-18:(OI)(CI)F",
        "*S-1-5-32-544:(OI)(CI)F",
        "*S-1-5-32-545:(OI)(CI)RX",
        "/Q",
    )


def parse_zig_test_count(output: str) -> int:
    """Derive the executed test count from Zig's standalone test runner output."""
    match = _ALL_PASSED_RE.search(output)
    if match:
        count = int(match.group(1))
        if count <= 0:
            raise RuntimeError(f"Expected at least one Zig test, got {count}")
        return count
    summary = _SUMMARY_COUNTS_RE.search(output)
    if summary:
        passed, skipped, failed = (int(group) for group in summary.groups())
        if failed != 0 or skipped != 0 or passed <= 0:
            raise RuntimeError(
                f"Unexpected Zig test summary: {passed} passed, "
                f"{skipped} skipped, {failed} failed"
            )
        return passed
    raise RuntimeError("Unable to derive Zig test count from test runner output")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output",
        type=Path,
        default=ROOT / "build/dev16-n05-control",
        help="Build and report output directory (defaults to build/dev16-n05-control)",
    )
    parser.add_argument(
        "--stage-root",
        type=Path,
        default=None,
        help=(
            "Optional admin-owned install-layout stage root (e.g. from "
            "Invoke-InstallLayoutStage.ps1) for elevated module_guard checks"
        ),
    )
    return parser


def _run_in_stage_root(
    stage_root: Path,
    *,
    test_exe: Path,
    dll: Path,
    runtime_dir: Path,
    env: dict[str, str],
    log_file: Path,
    runner=run_logged,
) -> subprocess.CompletedProcess[str]:
    resolved_root = stage_root.resolve()
    stage_build = resolved_root / "build"
    stage_build.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="nsp-control-", dir=stage_build) as temp:
        staged_dir = Path(temp).resolve()
        staged_exe = staged_dir / test_exe.name
        staged_dll = staged_dir / dll.name
        shutil.copy2(test_exe, staged_exe)
        shutil.copy2(dll, staged_dll)
        for runtime in ASIO_RUNTIME_DLLS:
            shutil.copy2(runtime_dir / runtime, staged_dir / runtime)
        stage_trusted_install_subtree(staged_dir, resolved_root)
        run_env = dict(env)
        run_env["NSP_ASIO_CONTROL_TEST_DLL"] = str(staged_dll)
        return runner([staged_exe], cwd=ROOT, env=run_env, log_file=log_file)


def stage_and_run_control_tests(
    *,
    test_exe: Path,
    dll: Path,
    runtime_dir: Path,
    env: dict[str, str],
    log_file: Path,
    stage_root: Path | None = None,
    runner=run_logged,
) -> subprocess.CompletedProcess[str]:
    """Run control-tests.exe in a trusted install layout when staged or elevated."""
    if stage_root is not None:
        return _run_in_stage_root(
            stage_root,
            test_exe=test_exe,
            dll=dll,
            runtime_dir=runtime_dir,
            env=env,
            log_file=log_file,
            runner=runner,
        )
    if is_windows_elevated():
        with tempfile.TemporaryDirectory(prefix="nsp-control-stage-") as temp_root:
            disposable_root = Path(temp_root).resolve()
            lock_disposable_stage_root(disposable_root)
            return _run_in_stage_root(
                disposable_root,
                test_exe=test_exe,
                dll=dll,
                runtime_dir=runtime_dir,
                env=env,
                log_file=log_file,
                runner=runner,
            )
    run_env = dict(env)
    run_env["NSP_ASIO_CONTROL_TEST_DLL"] = str(dll)
    return runner([test_exe], cwd=ROOT, env=run_env, log_file=log_file)


def main() -> None:
    args = build_parser().parse_args()
    out_dir = args.output.resolve()
    llvm = resolve_llvm_bin(ROOT, tools=("clang++.exe",))
    zig = resolve_zig(ROOT)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "checks.json").unlink(missing_ok=True)
    log_file = out_dir / "test.log"
    log_file.write_text("", encoding="utf-8")
    env = build_zig_env(out_dir / "global", out_dir / "cache", llvm_bin=llvm)
    fixture = out_dir / "fake-driver.cpp"
    fixture.write_text('#include "asio_test_driver.h"\n', encoding="utf-8")
    dll = out_dir / "NSP.AsioOutput.Fake.dll"
    test_exe = out_dir / "control-tests.exe"

    run_logged(
        build_asio_clang_command(
            llvm / "clang++.exe",
            version="n05-control-test",
            output=dll,
            sources=[fixture],
            include_c_api=True,
            testing=True,
            shared=True,
            include_tests=True,
            root=ROOT,
        ),
        cwd=ROOT,
        env=env,
        log_file=log_file,
    )
    copy_llvm_runtime_dlls(llvm, out_dir, preserve_metadata=True)
    run_logged(
        [
            zig,
            "test",
            ROOT / "modules/zig-scheduler/output_control_tests.zig",
            "-target",
            "x86_64-windows-gnu",
            "-O",
            "ReleaseSafe",
            "-lc",
            "-I",
            ROOT / "modules/audio-backends/src",
            "--test-no-exec",
            "-femit-bin=" + str(test_exe),
        ],
        cwd=ROOT,
        env=env,
        log_file=log_file,
    )
    test_result = stage_and_run_control_tests(
        test_exe=test_exe,
        dll=dll,
        runtime_dir=out_dir,
        env=env,
        log_file=log_file,
        stage_root=args.stage_root,
    )
    test_count = parse_zig_test_count(test_result.stdout + test_result.stderr)
    (out_dir / "checks.json").write_text(
        json.dumps(
            dict(
                passed=True,
                tests=test_count,
                scope="Owned mock backend and fake ASIO DLL only; no capture, endpoint, FSA or real driver",
                implemented="Dedicated lifecycle worker and actual C ABI adapter; PCM/service scheduling remains N07",
            ),
            indent=2,
        ),
        encoding="utf-8",
    )


if __name__ == "__main__":
    main()
