"""Run silent Phase 2 checks and keep the phase decision separate from test exits."""

import argparse
import csv
from datetime import datetime, timezone
import hashlib
import json
import math
from pathlib import Path
import re
import shutil
import subprocess
import sys
from typing import NamedTuple

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
from toolchain_paths import prepend_llvm_to_path, resolve_llvm_bin, resolve_zig  # noqa: E402

TARGET = "x86_64-pc-windows-gnullvm"
PIN = f"+1.97.1-{TARGET}"
MANIFEST = ROOT / "docs/core-source-manifest.json"
DLL = ROOT / "build/nsp-product/runtime/release/nsp_croksor.dll"
STAGES = tuple(f"P2.{n}" for n in range(1, 9))
FOCUSED = {
    "P2.1": ("reference",),
    "P2.2": ("early",),
    "P2.3": ("late",),
    "P2.4": ("brir_profile", "brir_scene"),
    "P2.5": ("nupols",),
    "P2.6": ("pose", "integration"),
    "P2.8": ("loudness", "realtime"),
}
PASS, MISSING, BLOCKED = "PASS", "NOT READY", "BLOCKED"


class Check(NamedTuple):
    stage: str
    name: str
    command: list
    needs: tuple = ()
    settings: tuple = ()


def environment():
    llvm = resolve_llvm_bin(tools=("clang.exe", "clang++.exe", "libunwind.dll"))
    env = prepend_llvm_to_path(llvm)
    for var, directory in (("CARGO_HOME", "cargo"), ("RUSTUP_HOME", "rustup")):
        env[var] = str(ROOT / (env.get(var) or f"work/rust/{directory}"))
    env["NSP_LLVM_BIN"] = str(llvm)
    env["NSP_ZIG"] = str(resolve_zig())
    env["CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER"] = str(llvm / "clang.exe")
    env["NPM_CONFIG_UPDATE_NOTIFIER"] = "false"
    return env


def checks(stages, output, env, timing, cpu=None):
    llvm = Path(env["NSP_LLVM_BIN"])
    clang = llvm / "clang.exe"
    cargo = Path(env["CARGO_HOME"]) / "bin/cargo.exe"
    shell = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]
    verify = [sys.executable, "tools/ci/Verify-Candidate.py"]
    yield Check("source", "manifest-before", verify)

    def rust(crate):
        args = [cargo, PIN, "test", "--locked", "--offline", "--target", TARGET]
        args += ["--manifest-path", f"modules/{crate}/Cargo.toml"]
        args += ["--target-dir", f"build/ci-test/{crate}"]
        if crate == "croksor":
            args += ["--config", "tools/aoip/cargo-official-index.toml"]
            args += ["--features", "aoip-output"]
        return args

    for stage in stages:
        for case in FOCUSED.get(stage, ()):
            test = f"phase2_{case}"
            command = rust("binaural-renderer") + ["--test", test, "--", "--nocapture"]
            source = ROOT / f"modules/binaural-renderer/tests/{test}.rs"
            needs = (clang, source)
            if case in ("early", "brir_profile", "brir_scene") and env.get(
                "MERULA_TEST_SRIR_SOFA"
            ):
                needs += (Path(env["MERULA_TEST_SRIR_SOFA"]),)
                command.append("--include-ignored")
            yield Check(stage, test, command, needs)
        if stage == "P2.3":
            # This includes the smooth two-branch timing reference, which
            # needs access to the actual internal FDN and delay state.
            command = rust("binaural-renderer") + [
                "--lib",
                "room::late",
                "--",
                "--nocapture",
            ]
            yield Check(stage, "phase2_handoff", command, (clang,))
        if stage == "P2.4" and env.get("MERULA_TEST_SRIR_SOFA"):
            command = [
                sys.executable,
                "-m",
                "unittest",
                "discover",
                "-s",
                "modules/croksor",
                "-p",
                "test_binaural_output.py",
                "-k",
                "phase2",
                "-v",
            ]
            yield Check(
                stage,
                "measured-dll",
                command,
                (DLL, Path(env["MERULA_TEST_SRIR_SOFA"])),
            )
        if stage == "P2.5":
            command = rust("croksor") + [
                "--lib",
                "phase2_profiles",
                "--",
                "--nocapture",
            ]
            yield Check(stage, "phase2_profiles", command, (clang,))
        if stage == "P2.5" and timing:
            command = rust("binaural-renderer") + [
                "--release",
                "--test",
                "phase2_nupols",
                "--",
            ]
            command += [
                "--ignored",
                "--nocapture",
                "--test-threads=1",
                "realtime_deadline",
            ]
            yield Check(
                stage,
                "deadlines",
                command,
                (clang,),
                (
                    ("MERULA_NUPOLS_SCHEDULE", "mmcss"),
                    ("MERULA_NUPOLS_TRACE", str(output / "deadlines.csv")),
                ),
            )
        if stage == "P2.6":
            command = shell + ["modules/zig-scheduler/Build.ps1", "-TestOnly"]
            command += [
                "-Zig",
                env["NSP_ZIG"],
                "-TargetDirectory",
                "build/ci-test/phase2-scheduler",
            ]
            yield Check(
                stage,
                "scheduler",
                command,
                (Path(env["NSP_ZIG"]), DLL),
                (("NSP_RENDER_BRIDGE_TEST_DLL", str(DLL)),),
            )
        if stage == "P2.7":
            candidate = shell + [
                "tools/ci/Test-Candidate.ps1",
                "-Python",
                sys.executable,
            ]
            for suite in ("Wasapi", "Asio"):
                command = candidate + ["-Suite", suite]
                yield Check(stage, suite, command, (llvm / "clang++.exe",))
            npm = ["npm.cmd", "--prefix", "modules/visualization-frontend"]
            yield Check(stage, "frontend", npm + ["run", "test:offline"])
        if stage == "P2.8":
            command = rust("croksor") + [
                "--lib",
                "phase2_realtime",
                "--",
                "--nocapture",
            ]
            yield Check(stage, "product-stress", command, (clang,))
            native = ["--dll", DLL, "--llvm-bin", llvm]
            stack = [
                sys.executable,
                "tools/ci/Check-BinauralStack.py",
                "--require-phase2",
            ] + native
            programs = (DLL, llvm / "llvm-readobj.exe", llvm / "llvm-objdump.exe")
            yield Check(stage, "stack", stack, programs)
            meter = ROOT / "tools/ci/Measure-Phase2Loudness.py"
            for name in ("loudness-compat", "loudness"):
                command = [sys.executable, meter, *native, "--output", output / name]
                if name == "loudness":
                    command.append("--multichannel")
                yield Check(stage, name, command, (DLL, meter, llvm / "clang++.exe"))
            if timing and cpu is not None:
                extra = ("--ignored", "--nocapture", "--test-threads=1")
                command = rust("binaural-renderer") + [
                    "--release",
                    "--test",
                    "phase2_realtime",
                    "g8_hybrid_diagnostic",
                    "--",
                    *extra,
                ]
                yield Check(
                    stage,
                    "timed-motion",
                    command,
                    (clang,),
                    (
                        ("MERULA_G8_CPU", str(cpu)),
                        ("MERULA_G8_MOVING", "1"),
                        ("MERULA_G8_PACED_CSV", str(output / "timed-motion.csv")),
                    ),
                )
                command = rust("croksor") + [
                    "--release",
                    "--lib",
                    "g8_timed_k_edit_comparison",
                    "--",
                    *extra,
                ]
                yield Check(
                    stage,
                    "timed-edits",
                    command,
                    (clang,),
                    (
                        ("MERULA_G8_CPU", str(cpu)),
                        ("MERULA_G8_K_CSV", str(output / "timed-edits.csv")),
                    ),
                )
    yield Check("source", "manifest-after", verify)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def revision():
    try:
        return subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True
        ).strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def timing_result(name, output):
    path = output / f"{name}.csv"
    with path.open(encoding="utf-8", newline="") as stream:
        rows = list(csv.DictReader(stream))
    expected = {"deadlines": 4096, "timed-motion": 2048, "timed-edits": 1152}[name]
    if len(rows) != expected * (2 if name == "timed-edits" else 1):
        raise ValueError("incomplete timing record")
    result = {"sha256": digest(path)}
    for offset in range(0, len(rows), expected):
        reference = name == "timed-edits" and offset == 0
        elapsed, total = [], []
        for i, row in enumerate(rows[offset : offset + expected]):
            if int(row["block"]) != i:
                raise ValueError("missing or repeated transport block")
            if name == "deadlines":
                if int(row["phase"]) != i % 128:
                    raise ValueError("incomplete partition coverage")
                cost, late = float(row["elapsed_ms"]), float(row["start_delay_ms"])
            else:
                cost, late = (
                    int(row["elapsed_ns"]) / 1e6,
                    int(row["late_start_ns"]) / 1e6,
                )
                if int(row["missed_period"]) != int(
                    int(row["elapsed_ns"]) + int(row["late_start_ns"]) >= 10_000_000
                ):
                    raise ValueError("timing flag contradicts samples")
                if name == "timed-edits":
                    target = (0, 16, 64)[i // 48 % 3]
                    if (
                        row["batched"] != str(not reference).lower()
                        or int(row["target_k"]) != target
                    ):
                        raise ValueError("unexpected K comparison trace")
                    if (reference or i % 48 == 47) and int(
                        row["active_direct"]
                    ) != target:
                        raise ValueError("direct route did not reach its target")
            if not (
                math.isfinite(cost) and math.isfinite(late) and cost > 0 and late >= 0
            ):
                raise ValueError("invalid timing sample")
            elapsed.append(cost)
            total.append(cost + late)
        elapsed.sort()
        p999 = elapsed[math.ceil(0.999 * expected) - 1]
        mean = sum(elapsed) / expected
        misses = sum(t >= 10 for t in total)
        if misses and not reference:
            raise ValueError(f"{misses} missed 10 ms deadlines")
        result["immediate_reference" if reference else "measured"] = {
            "blocks": expected,
            "mean_ms": mean,
            "p999_ms": p999,
            "ratio": p999 / mean,
            "max_ms": elapsed[-1],
            "max_with_lateness_ms": max(total),
            "missed_periods": misses,
        }
    return result


def check_results(name, log, output):
    """Guard against a successful command with no tests, no readings or stale output."""
    if name.startswith("manifest-"):
        report = json.loads(log)
        if report["problems"] != [] or report["files"] <= 0:
            raise ValueError("source manifest verification failed")
        return report
    if name == "measured-dll":
        if (
            "test_phase2_wdr_in_memory" not in log
            or "skipped" in log
            or "Ran 2 tests" not in log
            or not log.rstrip().endswith("OK")
        ):
            raise ValueError("measured room or release ABI was not exercised")
        return {"passed": 2}
    if name in ("loudness", "loudness-compat"):
        path = output / name / "summary.json"
        report = json.loads(path.read_bytes())
        peak = report["worst_dbtp"]
        spread = report["spread_lu"]
        modes = ("crossfeed", "hybrid", "brir")
        cases = (*modes, "limited", "unlimited", "stepped_sine", "broadband")
        attack_modes = tuple(
            f"{attack}_{mode}"
            for attack in ("stepped_sine", "broadband")
            for mode in modes
        )
        present = set(report["cases"])
        # New evidence records every attack in every routing mode.  Accept
        # legacy summaries with only the mode-0 aliases so old reports remain
        # readable, but reject a partially upgraded six-case report.
        if present.intersection(attack_modes) and not set(attack_modes).issubset(
            present
        ):
            raise ValueError("G7 attack coverage is incomplete")
        validated_cases = (
            *cases,
            *(attack_modes if set(attack_modes).issubset(present) else ()),
        )
        if (
            report["passed"] is not True
            or report["errors"] != []
            or report["room_channels"] != (16 if name == "loudness" else 4)
            or not set(cases).issubset(report["cases"])
            or set(spread) != {"44100", "48000", "96000"}
            or not all(math.isfinite(v) and 0 <= v <= 0.5 for v in spread.values())
            or not math.isfinite(peak)
            or peak > -1.0
            or report.get("room_warmup_frames") != (62 if name == "loudness" else 48)
            or not 0 <= report.get("lfe_max_error", math.inf) <= 1e-6
        ):
            raise ValueError("G7 incomplete or out of bounds")
        peaks = []
        for rate, measured in spread.items():
            levels = []
            for case in validated_cases:
                row = report["cases"][case]["rates"][rate]
                if row["reconstruction_hz"] < 192000 or not math.isfinite(row["dbtp"]):
                    raise ValueError("invalid G7 rate or peak")
                if case in modes:
                    levels.append(row["integrated_lufs"])
                if case != "unlimited":
                    peaks.append(row["dbtp"])
            if (
                not all(map(math.isfinite, levels))
                or max(levels) - min(levels) != measured
            ):
                raise ValueError("G7 loudness mismatch")
        if max(peaks) != peak:
            raise ValueError("G7 peak mismatch")
        return {
            "sha256": digest(path),
            "worst_dbtp": peak,
            "spread_lu": spread,
            "room_channels": report["room_channels"],
            "lfe_max_error": report["lfe_max_error"],
            "room_warmup_frames": report["room_warmup_frames"],
        }
    if name.startswith("phase2_") or name in (
        "product-stress",
        "deadlines",
        "timed-motion",
        "timed-edits",
    ):
        passed = sum(
            map(int, re.findall(r"test result: ok\. (\d+) passed; 0 failed;", log))
        )
        if not passed:
            raise ValueError("no Rust tests executed")
        if name in ("deadlines", "timed-motion", "timed-edits"):
            return timing_result(name, output)
        if name in ("phase2_realtime", "product-stress"):
            records = re.findall(r"G8_JSON (\{.*\})", log)
            if len(records) != 1:
                raise ValueError("expected one G8 report")
            measurement = json.loads(records[0])
            path = (
                "croksor-stage-4x120"
                if name == "product-stress"
                else "binaural-engine-4x120"
            )
            if (
                measurement.get("path") != path
                or measurement.get("frames") != 480
                or measurement.get("objects") != 160
                or measurement.get("beds") != 17
                or not 1000
                <= measurement.get("full_blocks", 0)
                < measurement.get("blocks", 0)
                or measurement.get("mode_switches", 0) <= 0
                or (
                    name == "product-stress"
                    and measurement.get("resource_replacements", 0) <= 0
                )
            ):
                raise ValueError("incomplete G8 scene coverage")
            for field in ("blocks", "allocations", "deallocations", "lock_waits"):
                value = measurement[field]
                if field == "lock_waits" and value is None:
                    continue
                if type(value) is not int or (
                    value < 1_000 if field == "blocks" else value != 0
                ):
                    raise ValueError(f"G8 {field}={value}")
            if measurement.get("lock_scope") != "windows_dispatch_wait_blocks":
                raise ValueError("G8 lock scope is unavailable or ambiguous")
            for field in ("wait_reason_bitmap", "blocks_with_dispatch"):
                value = measurement.get(field)
                if type(value) is not int or value < 0:
                    raise ValueError(f"G8 {field}={value}")
            warmup = measurement.get("warmup")
            if type(warmup) is not int or warmup <= 0:
                raise ValueError(f"G8 warmup={warmup}")
            return measurement
        return {"passed": passed}
    return {}


def run(check, output, env):
    command = list(map(str, check.command))
    record = {"name": check.name, "stage": check.stage, "command": command}
    if check.settings:
        record["settings"] = dict(check.settings)
        env = env | record["settings"]
    missing = [str(p) for p in check.needs if not p.is_file()]
    if not shutil.which(command[0], path=env["PATH"]):
        missing.append(command[0])
    if missing:
        return dict(record, status=MISSING, missing=missing)
    path = output / (check.name + ".log")
    try:
        with path.open("xb") as stream:
            proc = subprocess.run(
                command, cwd=ROOT, env=env, stdout=stream, stderr=subprocess.STDOUT
            )
        record.update(exit_code=proc.returncode, log=path.name, sha256=digest(path))
        if proc.returncode:
            return dict(record, status=BLOCKED, error=f"exit {proc.returncode}")
        data = check_results(
            check.name, path.read_text("utf-8", errors="replace"), output
        )
        if data:
            json.dumps(data, allow_nan=False)
            record["result"] = data
        if "lock_waits" in data and data["lock_waits"] is None:
            return dict(record, status=MISSING, error="lock waits were not measured")
        return dict(record, status=PASS)
    except (OSError, KeyError, TypeError, ValueError) as error:
        return dict(record, status=BLOCKED, error=str(error))


def verdict(records):
    statuses = [r["status"] for r in records]
    if BLOCKED in statuses:
        return BLOCKED
    if not statuses or any(s != PASS for s in statuses):
        return MISSING
    return PASS


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stage", nargs="+", choices=("All", *STAGES), default=["All"])
    parser.add_argument("--output", type=Path)
    parser.add_argument(
        "--timing",
        action="store_true",
        help="run separate MMCSS timing on an idle host",
    )
    parser.add_argument(
        "--cpu",
        type=int,
        help="also measure P2.8 motion and K edits on this logical CPU",
    )
    parser.add_argument(
        "--plan", action="store_true", help="print the command list only"
    )
    args = parser.parse_args()
    stages = [s for s in STAGES if "All" in args.stage or s in args.stage]
    if args.cpu is not None and (
        not args.timing or not 0 <= args.cpu < 64 or "P2.8" not in stages
    ):
        parser.error("--cpu requires --timing and P2.8 with a logical CPU in 0..63")
    if args.timing and "P2.5" not in stages and args.cpu is None:
        parser.error("--timing requires P2.5 or P2.8 with --cpu")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    output = (args.output or ROOT / "build/ci-logs/phase2" / stamp).resolve()
    env = environment()
    plan = list(checks(stages, output, env, args.timing, args.cpu))
    if args.plan:
        for item in plan:
            for key, value in item.settings:
                print(f"{key}={value}")
            print(item.stage, item.name, subprocess.list2cmdline(item.command))
        return 0
    try:
        output.mkdir(parents=True, exist_ok=False)
    except OSError as error:
        parser.error(f"need a fresh output directory: {error}")
    print(f"Phase 2 silent checks: {output}", flush=True)
    inputs = [MANIFEST] + ([DLL] if any(DLL in item.needs for item in plan) else [])
    if {"P2.2", "P2.4"}.intersection(stages) and env.get("MERULA_TEST_SRIR_SOFA"):
        inputs.append(Path(env["MERULA_TEST_SRIR_SOFA"]))
    before = {p: digest(p) if p.is_file() else None for p in inputs}
    head = revision()
    records = []
    for item in plan:
        result = run(item, output, env)
        records.append(result)
        print(
            item.stage,
            item.name,
            result["status"],
            result.get("error", result.get("missing", "")),
            flush=True,
        )
    for path, value in before.items():
        if (digest(path) if path.is_file() else None) != value:
            records.append(
                {
                    "stage": "source",
                    "name": path.name,
                    "status": BLOCKED,
                    "error": "changed during run",
                }
            )
    if not head or revision() != head:
        records.append(
            {
                "stage": "source",
                "name": "HEAD",
                "status": BLOCKED,
                "error": "revision unavailable or changed during run",
            }
        )
    focused = verdict(records)
    external = [
        "Windows 11 Off/Sonic/Atmos/DTS and endpoint changes",
        "400 Hz IMU motion to output below 15 ms for WASAPI Exclusive 128 and ASIO",
    ]
    if not any(
        item.get("name") == "measured-dll" and item["status"] == PASS
        for item in records
    ):
        external.append("WDR room responses through the release DLL")
    summary = {
        "started_utc": stamp,
        "git_head": head,
        "stages": stages,
        "inputs": {p.name: v for p, v in before.items()},
        "checks": records,
        "stage_checks": {
            s: verdict(r for r in records if r["stage"] == s)
            for s in ["source", *stages]
        },
        "focused": focused,
        "phase2": BLOCKED if focused == BLOCKED else MISSING,
        "external_evidence_required": external,
        "full_product_regression": "Run Test-Candidate.ps1 -Suite All separately",
        "release_listening": MISSING,
    }
    (output / "summary.json").write_text(
        json.dumps(summary, indent=2, allow_nan=False) + "\n", encoding="utf-8"
    )
    print(f"Focused checks {focused}, Phase 2 {summary['phase2']}")
    return {PASS: 0, BLOCKED: 1, MISSING: 2}[focused]


if __name__ == "__main__":
    raise SystemExit(main())
