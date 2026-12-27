# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""N05 only: fake driver DLL + actual Zig owner-thread adapter; no real ASIO."""

import json

from _asio_harness import (
    REPO_ROOT as ROOT,
    build_asio_clang_command,
    build_zig_env,
    copy_llvm_runtime_dlls,
    resolve_llvm_bin,
    resolve_zig,
    run_logged,
)

OUT = ROOT / "build/dev16-n05-control"
LLVM = resolve_llvm_bin(ROOT, tools=("clang++.exe",))
ZIG = resolve_zig(ROOT)
OUT.mkdir(parents=True, exist_ok=True)
(OUT / "checks.json").unlink(missing_ok=True)
(OUT / "test.log").write_text("", encoding="utf-8")
env = build_zig_env(OUT / "global", OUT / "cache", llvm_bin=LLVM)
fixture = OUT / "fake-driver.cpp"
fixture.write_text('#include "asio_test_driver.h"\n', encoding="utf-8")
dll = OUT / "NSP.AsioOutput.Fake.dll"


def run(args):
    return run_logged(args, cwd=ROOT, env=env, log_file=OUT / "test.log")


run(
    build_asio_clang_command(
        LLVM / "clang++.exe",
        version="n05-control-test",
        output=dll,
        sources=[fixture],
        include_c_api=True,
        testing=True,
        shared=True,
        include_tests=True,
        root=ROOT,
    )
)
copy_llvm_runtime_dlls(LLVM, OUT)
env["NSP_ASIO_CONTROL_TEST_DLL"] = str(dll)
run(
    [
        ZIG,
        "test",
        ROOT / "modules/zig-scheduler/output_control_tests.zig",
        "-target",
        "x86_64-windows-gnu",
        "-O",
        "ReleaseSafe",
        "-lc",
        "-I",
        ROOT / "modules/audio-backends/src",
        "-femit-bin=" + str(OUT / "control-tests.exe"),
    ]
)
(OUT / "checks.json").write_text(
    json.dumps(
        dict(
            passed=True,
            tests=7,
            scope="Owned mock backend and fake ASIO DLL only; no capture, endpoint, FSA or real driver",
            implemented="Dedicated lifecycle worker and actual C ABI adapter; PCM/service scheduling remains N07",
        ),
        indent=2,
    ),
    encoding="utf-8",
)
