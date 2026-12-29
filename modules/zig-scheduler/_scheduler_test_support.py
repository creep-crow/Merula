# Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
"""Shared Windows ACL staging and serve-host lifecycle helpers for Zig scheduler tests."""

from contextlib import contextmanager
import ctypes
import json
import os
from pathlib import Path
import subprocess
import sys
import time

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
        # Redirected icacls output uses the OEM code page even in Python UTF-8 mode.
        encoding="oem" if os.name == "nt" else "utf-8",
        errors="backslashreplace",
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


def wait_for(predicate, process=None, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if process is not None and process.poll() is not None:
            raise AssertionError(f"Process exited early: {process.returncode}")
        try:
            value = predicate()
            if value:
                return value
        except (OSError, ValueError):
            pass
        time.sleep(0.03)
    raise AssertionError("Timed out")


def _reap_host(host, timeout, *, force_kill=False):
    if host.poll() is not None:
        return
    if force_kill:
        host.kill()
        host.wait(timeout=timeout)
        return
    host.terminate()
    try:
        host.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        host.kill()
        host.wait(timeout=timeout)


@contextmanager
def managed_serve_host(
    exe,
    root,
    home=None,
    *,
    telemetry_port=None,
    stderr=None,
    env=None,
    prepare_home=None,
    runtime_path=None,
    ready_timeout=15,
    teardown="exit",
    pre_exit=None,
    exit_timeout=5,
    timeout_fallback=None,
    python_executable=None,
):
    """Launch an isolated ``serve`` host, wait for ``runtime.json``, and tear it down."""
    if teardown not in ("exit", "terminate"):
        raise ValueError(f"Unsupported teardown mode: {teardown!r}")
    if timeout_fallback not in (None, "terminate", "kill"):
        raise ValueError(f"Unsupported timeout fallback: {timeout_fallback!r}")

    if home is not None and prepare_home is not None:
        prepare_home(home)

    command = [str(exe), "serve", "--root", str(root)]
    if home is not None:
        command.extend(["--home", str(home)])
    command.extend(["--port", "0"])
    if telemetry_port is not None:
        command.extend(["--telemetry-port", str(telemetry_port)])
    command.extend(["--python", str(python_executable or sys.executable)])

    popen_kwargs = dict(FLAGS)
    if stderr is not None:
        popen_kwargs["stderr"] = stderr
    if env is not None:
        popen_kwargs["env"] = env

    host = subprocess.Popen(command, **popen_kwargs)
    resolved_runtime = (
        Path(runtime_path)
        if runtime_path is not None
        else (Path(home) / "runtime.json" if home is not None else None)
    )
    try:
        runtime = (
            wait_for(
                lambda: json.loads(resolved_runtime.read_text(encoding="utf-8")),
                host,
                timeout=ready_timeout,
            )
            if resolved_runtime is not None
            else None
        )
        yield host, runtime
    finally:
        if host.poll() is None:
            try:
                if teardown == "terminate":
                    host.terminate()
                    host.wait(timeout=exit_timeout)
                else:
                    exit_cmd = [
                        str(exe),
                        "request",
                        "--action",
                        "exit",
                        "--root",
                        str(root),
                    ]
                    if home is not None:
                        exit_cmd.extend(["--home", str(home)])
                    run_kwargs = dict(FLAGS)
                    if env is not None:
                        run_kwargs["env"] = env
                    try:
                        if pre_exit is not None:
                            pre_exit()
                    finally:
                        subprocess.run(
                            exit_cmd,
                            capture_output=True,
                            text=True,
                            timeout=15,
                            **run_kwargs,
                        )
                        try:
                            host.wait(timeout=exit_timeout)
                        except subprocess.TimeoutExpired:
                            if timeout_fallback == "kill":
                                host.kill()
                                host.wait(timeout=exit_timeout)
                            elif timeout_fallback == "terminate":
                                host.terminate()
                                host.wait(timeout=exit_timeout)
                            else:
                                raise
            finally:
                _reap_host(
                    host,
                    exit_timeout,
                    force_kill=(teardown == "terminate" or timeout_fallback == "kill"),
                )
