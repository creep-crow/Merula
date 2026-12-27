# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""N08 opt-in real ASIO probe/playback. Never edits endpoint or Dante routing."""

import argparse
import json
import os
import time

from _asio_harness import (
    ASIO_PROBE_LIBRARIES,
    REPO_ROOT as ROOT,
    build_asio_clang_command,
    build_zig_env,
    copy_llvm_runtime_dlls,
    resolve_llvm_bin,
    resolve_zig,
    run_logged,
)

OUT = ROOT / "build/dev16-n08-device"
LLVM = resolve_llvm_bin(ROOT, tools=("clang++.exe",))
ZIG = resolve_zig(ROOT)
parser = argparse.ArgumentParser()
parser.add_argument("--driver", required=True)
parser.add_argument("--play-silence", action="store_true")
parser.add_argument("--build-only", action="store_true")
parser.add_argument(
    "--seconds", type=int, default=3, choices=range(3, 121), metavar="3..120"
)
parser.add_argument("--case", choices=["both", "normal", "rebuffer"], default="both")
parser.add_argument(
    "--network-return",
    action="store_true",
    help="Test-only duplex capture, outputs 1..12 to inputs 25..36; low-level tones",
)
parser.add_argument("--output-order", choices=["olr", "dvs-speakers"], default=None)
args = parser.parse_args()
OUT.mkdir(parents=True, exist_ok=True)
copy_llvm_runtime_dlls(LLVM, OUT)
run_dir = OUT / "runs" / str(time.time_ns())
run_dir.mkdir(parents=True)
env = build_zig_env(OUT / "global", OUT / "cache", llvm_bin=LLVM)


def run(command, name, timeout=90):
    return run_logged(
        command,
        cwd=ROOT,
        env=env,
        timeout=timeout,
        stdout_file=run_dir / (name + ".stdout.txt"),
        stderr_file=run_dir / (name + ".stderr.txt"),
        encoding="utf-8",
        errors="replace",
    ).stdout


probe = OUT / "probe-driver.exe"
run(
    build_asio_clang_command(
        LLVM / "clang++.exe",
        version="n08-probe",
        output=probe,
        sources=[ROOT / "tools/asio-output/Probe-Driver.cpp"],
        libraries=(*ASIO_PROBE_LIBRARIES, "-municode"),
        root=ROOT,
    ),
    "build-probe",
)
dll = OUT / (
    "NSP.AsioOutput.NetworkTest.dll" if args.network_return else "NSP.AsioOutput.dll"
)
player = OUT / "real-device-probe.exe"
if args.play_silence or args.network_return or args.build_only:
    run(
        build_asio_clang_command(
            LLVM / "clang++.exe",
            version="n08-device",
            output=dll,
            include_c_api=True,
            shared=True,
            extra_flags=(
                ["-DNSP_ASIO_NETWORK_RETURN_TEST"] if args.network_return else []
            ),
            post_sources=(
                [ROOT / "modules/audio-backends/tests/asio_network_return.cpp"]
                if args.network_return
                else []
            ),
            root=ROOT,
        ),
        "build-device",
    )
    run(
        [
            ZIG,
            "build-exe",
            ROOT / "modules/zig-scheduler/real_device_probe.zig",
            "-target",
            "x86_64-windows-gnu",
            "-O",
            "ReleaseSafe",
            "-lc",
            "-lws2_32",
            "-ladvapi32",
            "-lavrt",
            "-I",
            ROOT / "modules/audio-backends/src",
            "-I",
            ROOT / "modules/native-capture",
            "-femit-bin=" + str(player),
        ],
        "build-player",
    )
if not args.build_only:
    try:
        capabilities = json.loads(run([probe, args.driver], "capabilities"))
        (run_dir / "capabilities.json").write_text(
            json.dumps(capabilities, indent=2), encoding="utf-8"
        )
        if args.play_silence or args.network_return:
            if capabilities["outputChannels"] < 12:
                raise RuntimeError("Selected driver has fewer than 12 outputs")
            if args.network_return and (
                capabilities["inputChannels"] < 36
                or capabilities["sampleRate"] != 48000
            ):
                raise RuntimeError(
                    "Network test needs inputs 25..36 and current rate 48000; configuration is not changed"
                )
            for case in (
                ["network-return"]
                if args.network_return
                else ["normal", "rebuffer"]
                if args.case == "both"
                else [args.case]
            ):
                directory = run_dir / case
                directory.mkdir()
                run(
                    [
                        player,
                        ROOT / "build/dev16-n07-roar/release/nsp_croksor.dll",
                        dll,
                        args.driver,
                        directory,
                        str(capabilities["sampleRate"]),
                        case,
                        str(9 if args.network_return else args.seconds),
                        args.output_order
                        or ("dvs-speakers" if args.network_return else "olr"),
                    ],
                    case,
                    timeout=args.seconds + 45,
                )
                if args.network_return:
                    run(
                        [
                            os.sys.executable,
                            ROOT / "tools/asio-output/Analyze-NetworkReturn.py",
                            directory,
                        ],
                        "analysis",
                    )
        (run_dir / "result.json").write_text(
            json.dumps(
                dict(
                    passed=True,
                    scope="Real network return"
                    if args.network_return
                    else "Real silent playback"
                    if args.play_silence
                    else "Capabilities only",
                    driver=args.driver,
                ),
                indent=2,
            ),
            encoding="utf-8",
        )
    except Exception as error:
        (run_dir / "result.json").write_text(
            json.dumps(
                dict(passed=False, driver=args.driver, error=str(error)), indent=2
            ),
            encoding="utf-8",
        )
        print("Evidence: " + str(run_dir), flush=True)
        raise
print("Evidence: " + str(run_dir), flush=True)
