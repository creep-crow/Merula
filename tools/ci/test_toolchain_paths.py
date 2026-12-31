"""Unit tests for tools/toolchain_paths.py, tools/windows_acl_staging.py, and tools/asio-output/_asio_harness.py."""

from __future__ import annotations

from importlib.util import module_from_spec, spec_from_file_location
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

REPO_ROOT = Path(__file__).resolve().parents[2]
TOOLS_DIR = str(REPO_ROOT / "tools")
if TOOLS_DIR not in sys.path:
    sys.path.insert(0, TOOLS_DIR)

import toolchain_paths  # noqa: E402
import windows_acl_staging  # noqa: E402


def _load_module(name: str, path: Path):
    spec = spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _make_fake_dir(path: Path, files: tuple[str, ...] = ()) -> Path:
    path.mkdir(parents=True, exist_ok=True)
    for name in files:
        (path / name).write_bytes(b"fake")
    return path


class ToolchainPathsTests(unittest.TestCase):
    def test_resolve_llvm_bin_prefers_env_override_then_default_candidates(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            default_primary = _make_fake_dir(
                root / toolchain_paths.DEFAULT_LLVM_CANDIDATES[0],
                ("clang.exe", "clang++.exe"),
            )
            default_secondary = _make_fake_dir(
                root / toolchain_paths.DEFAULT_LLVM_CANDIDATES[1],
                ("clang.exe", "clang++.exe"),
            )
            custom_env = _make_fake_dir(
                root / "custom-llvm/bin",
                ("clang.exe", "clang++.exe"),
            )

            # 1. NSP_LLVM_BIN overrides defaults.
            self.assertEqual(
                toolchain_paths.resolve_llvm_bin(
                    root=root,
                    tools=("clang++.exe",),
                    env={"NSP_LLVM_BIN": str(custom_env)},
                    strict=True,
                ),
                custom_env.resolve(),
            )

            # 2. Relative NSP_LLVM_BIN resolves against root.
            self.assertEqual(
                toolchain_paths.resolve_llvm_bin(
                    root=root,
                    tools=("clang++.exe",),
                    env={"NSP_LLVM_BIN": "custom-llvm/bin"},
                    strict=True,
                ),
                custom_env.resolve(),
            )

            # 3. Without NSP_LLVM_BIN, primary rust-bootstrap fallback wins over lsac-toolchain.
            self.assertEqual(
                toolchain_paths.resolve_llvm_bin(
                    root=root,
                    tools=("clang++.exe",),
                    env={},
                    strict=True,
                ),
                default_primary.resolve(),
            )

            # 4. If primary is missing required tools, falls back to lsac-toolchain.
            (default_primary / "clang++.exe").unlink()
            self.assertEqual(
                toolchain_paths.resolve_llvm_bin(
                    root=root,
                    tools=("clang++.exe",),
                    env={},
                    strict=True,
                ),
                default_secondary.resolve(),
            )

    def test_resolve_llvm_bin_skips_incomplete_env_dir_when_tools_required(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            primary = _make_fake_dir(
                root / toolchain_paths.DEFAULT_LLVM_CANDIDATES[0],
                ("clang.exe", "clang++.exe"),
            )
            clang_only = _make_fake_dir(root / "env-clang-only", ("clang.exe",))

            self.assertEqual(
                toolchain_paths.resolve_llvm_bin(
                    root=root,
                    tools=("clang.exe",),
                    env={"NSP_LLVM_BIN": str(clang_only)},
                    strict=True,
                ),
                clang_only.resolve(),
            )
            self.assertEqual(
                toolchain_paths.resolve_llvm_bin(
                    root=root,
                    tools=("clang++.exe",),
                    env={"NSP_LLVM_BIN": str(clang_only)},
                    strict=True,
                ),
                primary.resolve(),
            )

    def test_resolve_llvm_bin_non_strict_default_and_strict_error(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            expected_default = (
                root.resolve() / toolchain_paths.DEFAULT_LLVM_CANDIDATES[0]
            )
            self.assertEqual(
                toolchain_paths.resolve_llvm_bin(root=root, env={}, strict=False),
                expected_default,
            )
            self.assertEqual(
                toolchain_paths.resolve_llvm_bin(
                    root=root,
                    env={"NSP_LLVM_BIN": "missing-custom/bin"},
                    strict=False,
                ),
                root.resolve() / "missing-custom/bin",
            )
            with self.assertRaises(FileNotFoundError):
                toolchain_paths.resolve_llvm_bin(
                    root=root,
                    tools=("clang++.exe",),
                    env={},
                    strict=True,
                )

    def test_resolve_clangxx_explicit_cli_overrides_env(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env_dir = _make_fake_dir(root / "env-llvm/bin", ("clang++.exe",))
            cli_dir = _make_fake_dir(root / "cli-llvm/bin", ("clang++.exe",))
            cli_compiler = cli_dir / "clang++.exe"

            resolved = toolchain_paths.resolve_clangxx(
                root=root,
                explicit=cli_compiler,
                env={"NSP_LLVM_BIN": str(env_dir)},
                strict=True,
            )
            self.assertEqual(resolved, cli_compiler.resolve())

            from_env = toolchain_paths.resolve_clangxx(
                root=root,
                explicit=None,
                env={"NSP_LLVM_BIN": str(env_dir)},
                strict=True,
            )
            self.assertEqual(from_env, (env_dir / "clang++.exe").resolve())

    def test_resolve_zig_env_override_and_default_fallback(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            default_zig = root / toolchain_paths.DEFAULT_ZIG_RELATIVE
            default_zig.parent.mkdir(parents=True, exist_ok=True)
            default_zig.write_bytes(b"zig")

            custom_zig = root / "custom-zig/zig.exe"
            custom_zig.parent.mkdir(parents=True, exist_ok=True)
            custom_zig.write_bytes(b"zig")

            self.assertEqual(
                toolchain_paths.resolve_zig(
                    root=root, env={"NSP_ZIG": str(custom_zig)}, strict=True
                ),
                custom_zig.resolve(),
            )
            self.assertEqual(
                toolchain_paths.resolve_zig(
                    root=root, env={"NSP_ZIG": "custom-zig/zig.exe"}, strict=True
                ),
                custom_zig.resolve(),
            )
            self.assertEqual(
                toolchain_paths.resolve_zig(root=root, env={}, strict=True),
                default_zig.resolve(),
            )

            default_zig.unlink()
            self.assertEqual(
                toolchain_paths.resolve_zig(root=root, env={}, strict=False),
                root.resolve() / toolchain_paths.DEFAULT_ZIG_RELATIVE,
            )
            with self.assertRaises(FileNotFoundError):
                toolchain_paths.resolve_zig(root=root, env={}, strict=True)

    def test_env_and_croksor_build_helpers(self) -> None:
        llvm_dir = Path("/fake/llvm/bin")
        env = toolchain_paths.prepend_llvm_to_path(llvm_dir, env={"PATH": "/usr/bin"})
        self.assertEqual(env["PATH"], f"{llvm_dir}{os.pathsep}/usr/bin")

        zig_env = toolchain_paths.build_zig_env(
            Path("/tmp/zglobal"),
            Path("/tmp/zlocal"),
            llvm_bin=llvm_dir,
            base_env={"PATH": "/usr/bin", "KEEP": "1"},
        )
        self.assertEqual(zig_env["ZIG_GLOBAL_CACHE_DIR"], str(Path("/tmp/zglobal")))
        self.assertEqual(zig_env["ZIG_LOCAL_CACHE_DIR"], str(Path("/tmp/zlocal")))
        self.assertEqual(zig_env["KEEP"], "1")
        self.assertTrue(zig_env["PATH"].startswith(str(llvm_dir) + os.pathsep))

        recorded: list[list[str]] = []
        toolchain_paths.build_croksor(
            "build/test-target",
            root=Path("/repo"),
            runner=recorded.append,
        )
        self.assertEqual(
            recorded,
            [
                [
                    "powershell",
                    "-NoProfile",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                    str(Path("/repo/modules/croksor/Build.ps1")),
                    "-TargetDirectory",
                    "build/test-target",
                ]
            ],
        )


class AsioHarnessTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        asio_dir = str(REPO_ROOT / "tools/asio-output")
        if asio_dir not in sys.path:
            sys.path.insert(0, asio_dir)
        cls.asio_harness = _load_module(
            "asio_harness_under_test",
            REPO_ROOT / "tools/asio-output/_asio_harness.py",
        )
        cls.device_module = _load_module(
            "test_device_module_under_test",
            REPO_ROOT / "tools/asio-output/Test-DeviceModule.py",
        )

    def test_device_module_cli_compiler_overrides_nsp_llvm_bin(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env_llvm = _make_fake_dir(root / "env-llvm/bin", ("clang++.exe",))
            cli_llvm = _make_fake_dir(root / "cli-llvm/bin", ("clang++.exe",))
            cli_compiler = cli_llvm / "clang++.exe"

            parser = self.device_module.build_parser()
            args_default = parser.parse_args([])
            self.assertIsNone(args_default.compiler)
            self.assertEqual(
                self.device_module.resolve_compiler_arg(
                    args_default.compiler,
                    root=root,
                    env={"NSP_LLVM_BIN": str(env_llvm)},
                    strict=True,
                ),
                (env_llvm / "clang++.exe").resolve(),
            )

            args_cli = parser.parse_args(
                [
                    "--compiler",
                    str(cli_compiler),
                    "--output",
                    str(root / "out"),
                    "--host-abi",
                ]
            )
            self.assertTrue(args_cli.host_abi)
            self.assertEqual(
                self.device_module.resolve_compiler_arg(
                    args_cli.compiler,
                    root=root,
                    env={"NSP_LLVM_BIN": str(env_llvm)},
                    strict=True,
                ),
                cli_compiler.resolve(),
            )

    def test_asio_clang_command_and_runtime_dll_copy(self) -> None:
        cmd = self.asio_harness.build_asio_clang_command(
            Path("/llvm/clang++.exe"),
            version="unit-test",
            output=Path("/out/test.dll"),
            sources=[Path("/out/fixture.cpp")],
            include_c_api=True,
            testing=True,
            shared=True,
            include_tests=True,
        )
        self.assertEqual(
            self.asio_harness.NATIVE_WARNING_FLAGS,
            ("-Wall", "-Wextra", "-Werror"),
        )
        self.assertEqual(cmd[0], str(Path("/llvm/clang++.exe")))
        self.assertIn("-std=c++20", cmd)
        for flag in self.asio_harness.NATIVE_WARNING_FLAGS:
            self.assertIn(flag, cmd)
        self.assertIn("-DSPATIAL_AUDIO_ASIO_TESTING", cmd)
        self.assertIn('-DSPATIALASIO_VERSION="unit-test"', cmd)
        self.assertIn("-DNSP_ASIO_BUILD", cmd)
        self.assertIn("-shared", cmd)
        self.assertIn("-Imodules/audio-backends/tests", cmd)
        isystem_idx = cmd.index("-isystem")
        self.assertEqual(
            cmd[isystem_idx + 1],
            "modules/audio-backends/third_party/asio/common",
        )
        self.assertNotIn("-Imodules/audio-backends/third_party/asio/common", cmd)
        self.assertIn("modules/audio-backends/src/asio_output_c.cpp", cmd)
        self.assertIn("modules/audio-backends/src/asio_backend.cpp", cmd)
        self.assertEqual(cmd[-2:], ["-o", str(Path("/out/test.dll"))])

        with tempfile.TemporaryDirectory() as tmp:
            src_dir = _make_fake_dir(
                Path(tmp) / "llvm", ("libc++.dll", "libunwind.dll")
            )
            out_dir = Path(tmp) / "out"
            out_dir.mkdir()
            copied = self.asio_harness.copy_llvm_runtime_dlls(src_dir, out_dir)
            self.assertEqual(len(copied), 2)
            for name in ("libc++.dll", "libunwind.dll"):
                self.assertEqual((out_dir / name).read_bytes(), b"fake")

    def test_run_logged_captures_output_and_writes_logs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            log_file = out_dir / "test.log"
            stdout_file = out_dir / "step.stdout.txt"
            stderr_file = out_dir / "step.stderr.txt"
            result = self.asio_harness.run_logged(
                [
                    sys.executable,
                    "-c",
                    "import sys; print('out'); print('err', file=sys.stderr)",
                ],
                cwd=out_dir,
                log_file=log_file,
                stdout_file=stdout_file,
                stderr_file=stderr_file,
            )
            self.assertEqual(result.stdout.strip(), "out")
            self.assertEqual(result.stderr.strip(), "err")
            self.assertEqual(stdout_file.read_text(encoding="utf-8").strip(), "out")
            self.assertEqual(stderr_file.read_text(encoding="utf-8").strip(), "err")
            combined_log = log_file.read_text(encoding="utf-8")
            self.assertIn("out", combined_log)
            self.assertIn("err", combined_log)

    def test_zig_scheduler_build_commands_and_targets(self) -> None:
        root = Path("/repo")
        out_dir = Path("/out")
        zig = Path("/zig/zig.exe")

        commands = self.asio_harness.zig_scheduler_build_commands(
            zig, out_dir, root=root
        )
        self.assertEqual(len(commands), 3)

        expected_exe_flags = [
            "-target",
            "x86_64-windows-gnu",
            "-O",
            "ReleaseSafe",
            "-lc",
            "-lws2_32",
            "-ladvapi32",
            "-I",
            str(root / "modules/audio-backends/src"),
            "-I",
            str(root / "modules/native-capture"),
        ]
        self.assertEqual(
            commands[0],
            [
                str(zig),
                "test",
                str(root / "modules/zig-scheduler/output_stream_tests.zig"),
                "-target",
                "x86_64-windows-gnu",
                "-O",
                "ReleaseSafe",
                f"-femit-bin={out_dir / 'stream-tests.exe'}",
            ],
        )
        self.assertEqual(
            commands[1],
            [
                str(zig),
                "build-exe",
                str(root / "modules/zig-scheduler/playback_probe.zig"),
                *expected_exe_flags,
                f"-femit-bin={out_dir / 'playback-probe.exe'}",
            ],
        )
        self.assertEqual(
            commands[2],
            [
                str(zig),
                "build-exe",
                str(root / "modules/zig-scheduler/main.zig"),
                *expected_exe_flags,
                f"-femit-bin={out_dir / 'merula-scheduler.exe'}",
            ],
        )

        recorded: list[list[str]] = []
        targets = self.asio_harness.build_zig_scheduler_targets(
            zig, out_dir, root=root, runner=recorded.append
        )
        self.assertEqual(recorded, commands)
        self.assertEqual(
            targets,
            {
                "stream_tests": out_dir / "stream-tests.exe",
                "playback_probe": out_dir / "playback-probe.exe",
                "scheduler": out_dir / "merula-scheduler.exe",
            },
        )
        self.assertIn("build_zig_scheduler_targets", self.asio_harness.__all__)
        self.assertIn("zig_scheduler_build_commands", self.asio_harness.__all__)

        logged_calls: list[tuple[list[str], dict[str, object]]] = []
        original_run_logged = self.asio_harness.run_logged

        def fake_run_logged(cmd, **kwargs):
            logged_calls.append((cmd, kwargs))

        self.asio_harness.run_logged = fake_run_logged
        try:
            log_path = out_dir / "zig.log"
            custom_env = {"ZIG_GLOBAL_CACHE_DIR": "/cache"}
            self.asio_harness.build_zig_scheduler_targets(
                zig,
                out_dir,
                root=root,
                env=custom_env,
                timeout=120,
                log_file=log_path,
            )
        finally:
            self.asio_harness.run_logged = original_run_logged

        self.assertEqual([cmd for cmd, _ in logged_calls], commands)
        for _, kwargs in logged_calls:
            self.assertEqual(
                kwargs,
                {
                    "cwd": root,
                    "env": custom_env,
                    "timeout": 120,
                    "log_file": log_path,
                },
            )


class ControlWorkerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        asio_dir = str(REPO_ROOT / "tools/asio-output")
        if asio_dir not in sys.path:
            sys.path.insert(0, asio_dir)
        cls.control_worker = _load_module(
            "test_control_worker_module",
            REPO_ROOT / "tools/asio-output/Test-ControlWorker.py",
        )

    def test_harnesses_reexport_shared_windows_acl_staging_helpers(self) -> None:
        scheduler = _load_module(
            "test_scheduler_support",
            REPO_ROOT / "modules/zig-scheduler/_scheduler_test_support.py",
        )
        self.assertIs(
            self.control_worker._ICACLS_FLAGS,
            windows_acl_staging.ICACLS_SUBPROCESS_FLAGS,
        )
        self.assertIs(
            scheduler.FLAGS,
            windows_acl_staging.ICACLS_SUBPROCESS_FLAGS,
        )
        for harness in (self.control_worker, scheduler):
            with self.subTest(harness=harness.__name__):
                self.assertIs(
                    harness.is_windows_elevated,
                    windows_acl_staging.is_windows_elevated,
                )
                self.assertIs(harness.run_icacls, windows_acl_staging.run_icacls)
                self.assertIs(
                    harness.stage_trusted_install_subtree,
                    windows_acl_staging.stage_trusted_install_subtree,
                )

    def test_icacls_localized_output_preserves_exit_status_and_diagnostics(self):
        run = windows_acl_staging.subprocess.run

        def localized(command, **kwargs):
            self.assertEqual(command[0], "icacls.exe")
            # Exercise real pipe readers with non-UTF-8 OEM bytes, without
            # changing the host ACLs or requiring a specific system locale.
            script = (
                r"import sys; sys.stdout.buffer.write(b'\xd2\xd1'); "
                r"sys.stderr.buffer.write(b'\xd2\xd1 fixture error'); "
                f"sys.exit({int(command[1])})"
            )
            return run([sys.executable, "-c", script], **kwargs)

        with patch.object(windows_acl_staging.subprocess, "run", localized):
            windows_acl_staging.run_icacls("0")
            with self.assertRaisesRegex(AssertionError, r"failed \(5\).*fixture error"):
                windows_acl_staging.run_icacls("5")

    def test_parse_zig_test_count_derives_passed_count_and_rejects_skips_or_failures(
        self,
    ) -> None:
        parse = self.control_worker.parse_zig_test_count
        self.assertEqual(
            parse(
                "1/27 output_control_tests.test.a...OK\n"
                "27/27 output_control_tests.test.z...OK\n"
                "All 27 tests passed.\n"
            ),
            27,
        )
        self.assertEqual(parse("27 passed; 0 skipped; 0 failed.\n"), 27)
        with self.assertRaises(RuntimeError):
            parse("26 passed; 1 skipped; 0 failed.\n")
        with self.assertRaises(RuntimeError):
            parse("26 passed; 0 skipped; 1 failed.\n")
        with self.assertRaises(RuntimeError):
            parse("All 0 tests passed.\n")
        with self.assertRaises(RuntimeError):
            parse("no summary line here\n")

    def test_stage_trusted_install_subtree_enforces_root_confinement_and_icacls(
        self,
    ) -> None:
        calls: list[tuple[str, ...]] = []
        with (
            patch.object(windows_acl_staging, "is_windows_elevated", lambda: True),
            patch.object(
                windows_acl_staging, "run_icacls", lambda *args: calls.append(args)
            ),
            tempfile.TemporaryDirectory() as tmp,
        ):
            root = Path(tmp).resolve()
            inside = root / "build" / "nsp-control-1"
            inside.mkdir(parents=True)
            windows_acl_staging.stage_trusted_install_subtree(inside, root)
            self.assertEqual(
                calls,
                [
                    (str(inside), "/setowner", "*S-1-5-32-544", "/T", "/Q"),
                    (str(inside), "/reset", "/T", "/Q"),
                ],
            )
            with self.assertRaises(AssertionError):
                windows_acl_staging.stage_trusted_install_subtree(root, root)
            with self.assertRaises(AssertionError):
                windows_acl_staging.stage_trusted_install_subtree(root.parent, root)

    def test_stage_and_run_control_tests_stages_three_level_install_layout(
        self,
    ) -> None:
        mod = self.control_worker
        icacls_calls: list[tuple[str, ...]] = []
        observed: dict[str, object] = {}
        with (
            patch.object(windows_acl_staging, "is_windows_elevated", lambda: True),
            patch.object(
                windows_acl_staging,
                "run_icacls",
                lambda *args: icacls_calls.append(args),
            ),
            tempfile.TemporaryDirectory() as tmp,
        ):
            base = Path(tmp).resolve()
            out_dir = _make_fake_dir(
                base / "out",
                (
                    "control-tests.exe",
                    "NSP.AsioOutput.Fake.dll",
                    "libc++.dll",
                    "libunwind.dll",
                ),
            )
            stage_root = base / "stage-root"
            stage_root.mkdir()
            log_file = out_dir / "test.log"

            def fake_runner(cmd, *, cwd, env, log_file):
                exe_path = Path(cmd[0]).resolve()
                dll_path = Path(env["NSP_ASIO_CONTROL_TEST_DLL"]).resolve()
                observed["exe_parent_depth_root"] = exe_path.parents[2]
                observed["same_dir"] = exe_path.parent == dll_path.parent
                observed["files"] = sorted(p.name for p in exe_path.parent.iterdir())
                observed["cwd"] = cwd
                observed["log_file"] = log_file
                return type(
                    "Result",
                    (),
                    {"stdout": "", "stderr": "All 27 tests passed.\n"},
                )()

            result = mod.stage_and_run_control_tests(
                test_exe=out_dir / "control-tests.exe",
                dll=out_dir / "NSP.AsioOutput.Fake.dll",
                runtime_dir=out_dir,
                env={"PATH": "C:\\Windows\\System32"},
                log_file=log_file,
                stage_root=stage_root,
                runner=fake_runner,
            )
            self.assertEqual(
                mod.parse_zig_test_count(result.stdout + result.stderr), 27
            )
            self.assertEqual(observed["exe_parent_depth_root"], stage_root)
            self.assertTrue(observed["same_dir"])
            self.assertEqual(
                observed["files"],
                [
                    "NSP.AsioOutput.Fake.dll",
                    "control-tests.exe",
                    "libc++.dll",
                    "libunwind.dll",
                ],
            )
            self.assertEqual(len(icacls_calls), 2)
            self.assertEqual(
                icacls_calls[0][1:], ("/setowner", "*S-1-5-32-544", "/T", "/Q")
            )
            self.assertEqual(icacls_calls[1][1:], ("/reset", "/T", "/Q"))


class ManagedWebHostTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.support = _load_module(
            "test_scheduler_web_host_support",
            REPO_ROOT / "modules/zig-scheduler/_scheduler_test_support.py",
        )

    def test_exports_managed_web_host_and_preserves_existing_symbols(self) -> None:
        expected_exports = {
            "FLAGS",
            "WebHostClient",
            "is_windows_elevated",
            "managed_serve_host",
            "managed_web_host",
            "reserve_loopback_port",
            "run_icacls",
            "stage_trusted_install_subtree",
            "wait_for",
        }
        self.assertTrue(expected_exports.issubset(set(self.support.__all__)))
        for name in expected_exports:
            self.assertTrue(hasattr(self.support, name), name)
        port = self.support.reserve_loopback_port()
        self.assertIsInstance(port, int)
        self.assertGreater(port, 0)
        self.assertLessEqual(port, 65535)

    def test_managed_web_host_startup_optional_home_extra_args_and_client(
        self,
    ) -> None:
        stub_code = """
import http.server
import json
import os
import sys

args = sys.argv[1:]
port = int(args[args.index("--port") + 1])
marker = os.environ.get("MERULA_TEST_MARKER", "")

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *fmt_args):
        return

    def do_GET(self):
        payload = json.dumps({
            "path": self.path,
            "argv": args,
            "marker": marker,
        }).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length).decode("utf-8")
        payload = json.dumps({"echo": body, "token": self.headers.get("X-Token")}).encode("utf-8")
        self.send_response(201)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
"""
        real_popen = self.support.subprocess.Popen
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            stub = base / "fake_web_host.py"
            stub.write_text(stub_code, encoding="utf-8")
            root = base / "root"
            ini = base / "fsa.ini"
            home = base / "home"
            observed_commands: list[list[str]] = []

            def fake_popen(command, **kwargs):
                observed_commands.append(list(command))
                return real_popen(
                    [sys.executable, str(stub), *command[1:]],
                    **kwargs,
                )

            custom_env = dict(os.environ, MERULA_TEST_MARKER="custom-env-value")
            with patch.object(self.support.subprocess, "Popen", fake_popen):
                # With --home and extra_args
                with self.support.managed_web_host(
                    base / "merula-scheduler.exe",
                    root,
                    ini,
                    home=home,
                    extra_args=["--owner-pid", "42", "--isolated-preview"],
                    env=custom_env,
                    ready_path="/api/web/bootstrap",
                    ready_timeout=5,
                ) as client:
                    self.assertIsInstance(client, self.support.WebHostClient)
                    self.assertEqual(client.ready_payload["path"], "/api/web/bootstrap")
                    self.assertEqual(client.ready_payload["marker"], "custom-env-value")
                    self.assertIn("--home", client.ready_payload["argv"])
                    self.assertIn(str(home), client.ready_payload["argv"])
                    self.assertEqual(
                        client.ready_payload["argv"][-3:],
                        ["--owner-pid", "42", "--isolated-preview"],
                    )
                    status, body, headers = client.request(
                        "POST",
                        "/api/echo",
                        body="hello",
                        headers={"X-Token": "abc"},
                    )
                    self.assertEqual(status, 201)
                    self.assertEqual(
                        json.loads(body), {"echo": "hello", "token": "abc"}
                    )
                    self.assertIn("Content-Type", headers)
                    fetched = client.get_json("/api/web/config/playback")
                    self.assertEqual(fetched["path"], "/api/web/config/playback")
                    proc_with_home = client.process
                self.assertIsNotNone(proc_with_home.poll())
                self.assertTrue(proc_with_home.stderr.closed)

                # Without --home, polling /api/web/status
                with self.support.managed_web_host(
                    base / "merula-scheduler.exe",
                    root,
                    ini,
                    env=custom_env,
                    ready_path="/api/web/status",
                    ready_timeout=5,
                    request_timeout=2,
                ) as client:
                    self.assertEqual(client.ready_payload["path"], "/api/web/status")
                    self.assertNotIn("--home", client.ready_payload["argv"])
                    proc_no_home = client.process
                self.assertIsNotNone(proc_no_home.poll())
                self.assertTrue(proc_no_home.stderr.closed)

            self.assertEqual(len(observed_commands), 2)
            self.assertEqual(observed_commands[0][1], "web-host")
            self.assertIn("--home", observed_commands[0])
            self.assertNotIn("--home", observed_commands[1])

    def test_managed_web_host_reports_early_exit_stderr_and_closes_pipe(self) -> None:
        real_popen = self.support.subprocess.Popen
        spawned: list[subprocess.Popen[bytes]] = []

        def fake_popen(command, **kwargs):
            script = (
                r"import sys; "
                r"sys.stderr.buffer.write(b'\xff early boot failure\n'); "
                r"sys.exit(3)"
            )
            proc = real_popen([sys.executable, "-c", script], **kwargs)
            spawned.append(proc)
            return proc

        with patch.object(self.support.subprocess, "Popen", fake_popen):
            with self.assertRaisesRegex(
                RuntimeError, r"exited early with code 3.*early boot failure"
            ):
                with self.support.managed_web_host(
                    "fake-host.exe",
                    "/tmp/root",
                    "/tmp/fsa.ini",
                    ready_timeout=5,
                ):
                    self.fail("managed_web_host should not yield after early exit")
        self.assertEqual(len(spawned), 1)
        self.assertTrue(spawned[0].stderr.closed)

    def test_managed_web_host_readiness_timeout_reaps_process(self) -> None:
        real_popen = self.support.subprocess.Popen
        spawned: list[subprocess.Popen[bytes]] = []

        def fake_popen(command, **kwargs):
            proc = real_popen(
                [sys.executable, "-c", "import time; time.sleep(30)"], **kwargs
            )
            spawned.append(proc)
            return proc

        with patch.object(self.support.subprocess, "Popen", fake_popen):
            with self.assertRaisesRegex(
                RuntimeError,
                r"did not become ready on /api/web/status within 0\.15s",
            ):
                with self.support.managed_web_host(
                    "fake-host.exe",
                    "/tmp/root",
                    "/tmp/fsa.ini",
                    ready_path="/api/web/status",
                    ready_timeout=0.15,
                    poll_interval=0.02,
                ):
                    self.fail("managed_web_host should not yield on readiness timeout")
        self.assertEqual(len(spawned), 1)
        self.assertIsNotNone(spawned[0].poll())
        self.assertTrue(spawned[0].stderr.closed)

    def test_managed_web_host_forced_teardown_falls_back_to_kill(self) -> None:
        events: list[str] = []

        class StubProcess:
            def __init__(self) -> None:
                self.returncode: int | None = None
                self.stderr = io.BytesIO(b"")

            def poll(self) -> int | None:
                return self.returncode

            def terminate(self) -> None:
                events.append("terminate")

            def kill(self) -> None:
                events.append("kill")
                self.returncode = -9

            def wait(self, timeout: float | None = None) -> int:
                events.append(f"wait:{timeout}")
                if self.returncode is None:
                    raise subprocess.TimeoutExpired(cmd="fake", timeout=timeout or 0)
                return self.returncode

        stub = StubProcess()
        with (
            patch.object(self.support.subprocess, "Popen", return_value=stub),
            patch.object(
                self.support.WebHostClient,
                "request",
                return_value=(200, b'{"token":"ok"}', {}),
            ),
        ):
            with self.support.managed_web_host(
                "fake-host.exe",
                "/tmp/root",
                "/tmp/fsa.ini",
                exit_timeout=1.5,
            ) as client:
                self.assertEqual(client.ready_payload, {"token": "ok"})

        self.assertEqual(events, ["terminate", "wait:1.5", "kill", "wait:1.5"])
        self.assertTrue(stub.stderr.closed)


if __name__ == "__main__":
    unittest.main()
