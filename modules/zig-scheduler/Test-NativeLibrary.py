# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Load the real ASIO module without inheriting the compiler's PATH; no device open."""

import argparse
import ctypes
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

FLAGS = (
    {"creationflags": subprocess.CREATE_NO_WINDOW}
    if hasattr(subprocess, "CREATE_NO_WINDOW")
    else {}
)


def is_windows_elevated():
    if os.name != "nt":
        return False
    try:
        return bool(ctypes.windll.shell32.IsUserAnAdmin())
    except (AttributeError, OSError):
        return False


def run_icacls(*icacls_args):
    result = subprocess.run(
        ["icacls.exe", *icacls_args],
        capture_output=True,
        text=True,
        timeout=15,
        **FLAGS,
    )
    if result.returncode != 0:
        raise AssertionError(
            f"icacls.exe {' '.join(icacls_args)} failed ({result.returncode}): "
            f"{result.stderr or result.stdout}"
        )


def stage_trusted_install_subtree(path, install_root):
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


parser = argparse.ArgumentParser()
parser.add_argument("--probe", required=True, type=Path)
parser.add_argument("--module", required=True, type=Path)
parser.add_argument("--runtime-dir", required=True, type=Path)
parser.add_argument("--report", required=True, type=Path)
parser.add_argument("--work-dir", type=Path, default=None)
args = parser.parse_args()
probe_path = args.probe.resolve()
install_root = probe_path.parents[2]
work_dir = (args.work_dir or args.report.resolve().parent).resolve()
work_dir.mkdir(parents=True, exist_ok=True)
env = dict(os.environ)
env = {key: value for key, value in env.items() if key.upper() != "PATH"}
env["PATH"] = str(Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32")
with tempfile.TemporaryDirectory(prefix="nsp-loader-", dir=work_dir) as temp:
    directory = Path(temp)
    module = directory / "NSP.AsioOutput.dll"
    shutil.copy2(args.module, module)
    stage_trusted_install_subtree(directory, install_root)

    def probe(mode):
        return subprocess.run(
            [str(probe_path), mode, str(module.resolve())],
            env=env,
            cwd=work_dir,
            capture_output=True,
            text=True,
            timeout=10,
        )

    missing = probe("safe")
    assert missing.returncode != 0 and "Win32=126" in missing.stderr, missing
    for name in ("libc++.dll", "libunwind.dll"):
        shutil.copy2(args.runtime_dir / name, directory / name)
    stage_trusted_install_subtree(directory, install_root)
    legacy = probe("legacy")
    safe = probe("safe")
    assert legacy.returncode != 0, legacy
    assert safe.returncode == 0 and "ABI verified" in safe.stdout, safe
result = {
    "passed": True,
    "missingRuntimeRejected": True,
    "legacyLookupFailedWithAdjacentRuntimes": True,
    "safeLookupVerifiedAbi": True,
    "compilerPathRemoved": True,
    "audioDevicesOpened": False,
}
args.report.parent.mkdir(parents=True, exist_ok=True)
args.report.write_text(json.dumps(result, indent=2), encoding="utf-8")
print(json.dumps(result))
