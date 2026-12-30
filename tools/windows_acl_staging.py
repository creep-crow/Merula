"""Shared Windows elevation, icacls.exe, and trusted install-root staging helpers."""

from __future__ import annotations

import ctypes
import os
from pathlib import Path
import subprocess

ICACLS_SUBPROCESS_FLAGS: dict[str, int] = (
    {"creationflags": subprocess.CREATE_NO_WINDOW}
    if hasattr(subprocess, "CREATE_NO_WINDOW")
    else {}
)

__all__ = (
    "ICACLS_SUBPROCESS_FLAGS",
    "is_windows_elevated",
    "run_icacls",
    "stage_trusted_install_subtree",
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
        **ICACLS_SUBPROCESS_FLAGS,
    )
    if result.returncode != 0:
        raise AssertionError(
            f"icacls.exe {' '.join(icacls_args)} failed ({result.returncode}): "
            f"{result.stderr or result.stdout}"
        )


def stage_trusted_install_subtree(path: str | Path, install_root: str | Path) -> None:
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
