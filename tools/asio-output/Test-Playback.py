# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""N07: actual OLR -> public output -> owner worker -> fake callback recording."""

import argparse
import json
from pathlib import Path
import time

from _asio_harness import (
    REPO_ROOT as ROOT,
    build_asio_clang_command,
    build_croksor,
    build_zig_env,
    copy_llvm_runtime_dlls,
    resolve_llvm_bin,
    resolve_zig,
    run_logged,
)

parser = argparse.ArgumentParser()
parser.add_argument(
    "--bridge",
    type=Path,
    help="Reuse an already built ROAR bridge; no renderer rebuild",
)
parser.add_argument("--output", type=Path, default=ROOT / "build/dev16-n07-playback")
args = parser.parse_args()
OUT = args.output.resolve()
LLVM = resolve_llvm_bin(ROOT, tools=("clang++.exe",))
ZIG = resolve_zig(ROOT)
OUT.mkdir(parents=True, exist_ok=True)
(OUT / "checks.json").unlink(missing_ok=True)
env = build_zig_env(OUT / "global", OUT / "cache", llvm_bin=LLVM)


def run(args):
    run_logged(args, cwd=ROOT, env=env, log_file=OUT / "test.log")


bridge = (
    args.bridge.resolve()
    if args.bridge
    else ROOT / "build/dev16-n07-roar/release/nsp_croksor.dll"
)
if not args.bridge:
    build_croksor("build/dev16-n07-roar", root=ROOT, runner=run)
if not bridge.is_file():
    raise FileNotFoundError(bridge)
dll = OUT / "NSP.AsioOutput.Fake.dll"
run(
    build_asio_clang_command(
        LLVM / "clang++.exe",
        version="n07-playback-test",
        output=dll,
        sources=[ROOT / "modules/audio-backends/tests/asio_playback_fixture.cpp"],
        include_c_api=True,
        testing=True,
        shared=True,
        include_tests=True,
        root=ROOT,
    )
)
copy_llvm_runtime_dlls(LLVM, OUT)
flags = [
    "-target",
    "x86_64-windows-gnu",
    "-O",
    "ReleaseSafe",
    "-lc",
    "-lws2_32",
    "-ladvapi32",
    "-I",
    ROOT / "modules/audio-backends/src",
    "-I",
    ROOT / "modules/native-capture",
]
run(
    [
        ZIG,
        "test",
        ROOT / "modules/zig-scheduler/output_stream_tests.zig",
        "-target",
        "x86_64-windows-gnu",
        "-O",
        "ReleaseSafe",
        "-femit-bin=" + str(OUT / "stream-tests.exe"),
    ]
)
probe = OUT / "playback-probe.exe"
run(
    [
        ZIG,
        "build-exe",
        ROOT / "modules/zig-scheduler/playback_probe.zig",
        *flags,
        "-femit-bin=" + str(probe),
    ]
)
run(
    [
        ZIG,
        "build-exe",
        ROOT / "modules/zig-scheduler/main.zig",
        *flags,
        "-femit-bin=" + str(OUT / "merula-scheduler.exe"),
    ]
)
results = []
for case in [
    "normal",
    "tail",
    "rebuffer",
    "repeat",
    "idle-gap",
    "idle-start",
    "device-fault",
    "clock-sync",
    "rebuffer-sync",
    "idle-start-sync",
    "idle-gap-sync",
    "idle-stop",
    "drain-stall",
]:
    directory = OUT / "runs" / str(time.time_ns()) / case
    run([probe, bridge, dll, directory, case])
    results.append(json.loads((directory / "playback.json").read_text()))
(OUT / "checks.json").write_text(
    json.dumps(
        dict(
            passed=True,
            scope="Owned software fixtures only; no DVS or physical driver",
            cases=results,
        ),
        indent=2,
    ),
    encoding="utf-8",
)
print(
    f"N07: {len(results)} complete software playback cases passed; evidence: {OUT / 'checks.json'}"
)
