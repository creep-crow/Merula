# Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
"""Shared Windows ACL staging and host lifecycle helpers for Zig scheduler tests."""

from contextlib import contextmanager
import http.client
import json
from pathlib import Path
import socket
import subprocess
import sys
import time

_TOOLS_DIR = str(Path(__file__).resolve().parents[2] / "tools")
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)

from windows_acl_staging import (  # noqa: E402
    ICACLS_SUBPROCESS_FLAGS,
    is_windows_elevated,
    run_icacls,
    stage_trusted_install_subtree,
)

FLAGS = ICACLS_SUBPROCESS_FLAGS

__all__ = (
    "FLAGS",
    "WebHostClient",
    "is_windows_elevated",
    "managed_fixture_host",
    "managed_serve_host",
    "managed_web_host",
    "reserve_loopback_port",
    "run_icacls",
    "stage_trusted_install_subtree",
    "wait_for",
)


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


def reserve_loopback_port():
    """Allocate an ephemeral TCP port on 127.0.0.1."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


class WebHostClient:
    """Lightweight HTTP client handle for a managed ``web-host`` process."""

    def __init__(self, process, port, ready_payload, *, timeout=5):
        self.process = process
        self.port = port
        self.ready_payload = ready_payload
        self.timeout = timeout

    def request(self, method, path, body=None, headers=None, *, timeout=None):
        connection = http.client.HTTPConnection(
            "127.0.0.1",
            self.port,
            timeout=self.timeout if timeout is None else timeout,
        )
        try:
            connection.request(method, path, body=body, headers=headers or {})
            response = connection.getresponse()
            payload = response.read()
            return response.status, payload, dict(response.getheaders())
        finally:
            connection.close()

    def get_json(self, path, headers=None, *, timeout=None):
        code, body, _ = self.request("GET", path, headers=headers, timeout=timeout)
        assert code == 200, (code, body)
        return json.loads(body)


def _read_stderr_text(process):
    if process.stderr is None or process.stderr.closed:
        return ""
    return process.stderr.read().decode(errors="replace").strip()


@contextmanager
def managed_web_host(
    exe,
    root,
    fsa_config,
    *,
    home=None,
    port=None,
    extra_args=None,
    env=None,
    ready_path="/api/web/bootstrap",
    ready_timeout=10,
    request_timeout=5,
    poll_interval=0.05,
    exit_timeout=5,
):
    """Launch an isolated ``web-host``, wait for readiness JSON, and tear it down."""
    bound_port = reserve_loopback_port() if port is None else int(port)
    command = [
        str(exe),
        "web-host",
        "--root",
        str(root),
    ]
    if home is not None:
        command.extend(["--home", str(home)])
    command.extend(
        [
            "--fsa-config",
            str(fsa_config),
            "--port",
            str(bound_port),
        ]
    )
    if extra_args:
        command.extend(str(arg) for arg in extra_args)

    popen_kwargs = dict(FLAGS)
    popen_kwargs["stdout"] = subprocess.DEVNULL
    popen_kwargs["stderr"] = subprocess.PIPE
    if env is not None:
        popen_kwargs["env"] = env

    process = subprocess.Popen(command, **popen_kwargs)
    client = WebHostClient(process, bound_port, None, timeout=request_timeout)
    try:
        deadline = time.monotonic() + ready_timeout
        ready_payload = None
        last_status = None
        while True:
            if process.poll() is not None:
                stderr_text = _read_stderr_text(process)
                detail = f": {stderr_text}" if stderr_text else ""
                raise RuntimeError(
                    f"web-host exited early with code {process.returncode}{detail}"
                )
            remaining = deadline - time.monotonic()
            poll_request_timeout = min(request_timeout, max(remaining, 0.05))
            try:
                code, payload, _ = client.request(
                    "GET", ready_path, timeout=poll_request_timeout
                )
                if code == 200:
                    ready_payload = json.loads(payload)
                    break
                last_status = code
            except (OSError, http.client.HTTPException):
                pass
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                if process.poll() is not None:
                    stderr_text = _read_stderr_text(process)
                    detail = f": {stderr_text}" if stderr_text else ""
                    raise RuntimeError(
                        f"web-host exited early with code {process.returncode}{detail}"
                    )
                status_note = (
                    f" (last HTTP status {last_status})"
                    if last_status is not None
                    else ""
                )
                raise RuntimeError(
                    f"web-host did not become ready on {ready_path} "
                    f"within {ready_timeout}s{status_note}"
                )
            time.sleep(min(poll_interval, remaining))
        client.ready_payload = ready_payload
        yield client
    finally:
        try:
            _reap_host(process, exit_timeout)
        finally:
            if process.stderr is not None and not process.stderr.closed:
                process.stderr.close()


@contextmanager
def managed_fixture_host(
    root,
    sample_path,
    packet_count,
    *,
    exit_timeout=5,
):
    """Launch ``nsp_fixture_host.exe``, verify its ``ready`` handshake, and tear it down."""
    root_path = Path(root)
    source = subprocess.Popen(
        [
            str(root_path / "build/native-hook-managed-v2/nsp_fixture_host.exe"),
            str(root_path / "build/capture-fixture/nsp_fixture.dll"),
            str(sample_path),
            str(packet_count),
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        **FLAGS,
    )
    try:
        ready = source.stdout.readline().strip()
        if ready != "ready":
            stderr_text = ""
            if (
                source.poll() is not None
                and source.stderr is not None
                and not source.stderr.closed
            ):
                stderr_text = source.stderr.read().strip()
            detail = f"; stderr={stderr_text!r}" if stderr_text else ""
            raise AssertionError(
                f"Expected fixture host 'ready' handshake, got {ready!r}{detail}"
            )
        yield source
    finally:
        try:
            if source.poll() is None:
                source.stdin.write("quit\n")
                source.stdin.flush()
                try:
                    source.wait(timeout=exit_timeout)
                except subprocess.TimeoutExpired:
                    _reap_host(source, exit_timeout)
                    raise
        finally:
            for stream in (source.stdin, source.stdout, source.stderr):
                if stream is not None and not stream.closed:
                    try:
                        stream.close()
                    except OSError:
                        pass
