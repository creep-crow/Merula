"""Run the silent P1 matrix on one Windows CPU. Keep all trace rows, including misses."""

import argparse
from contextlib import contextmanager
import csv
import ctypes
import hashlib
import json
from pathlib import Path
import platform
import re
import subprocess
import sys


PERIOD_NS = 10_000_000
LIMIT_NS = 2_000_000
# A thermal/power change is considered actionable only when the wall-clock
# cost remains at least 35% higher across two adjacent, robust windows.  The
# window is deliberately bounded so a long matrix can still identify a
# change in the middle of the run rather than only comparing its endpoints.
THROTTLE_RATIO = 1.35
THROTTLE_MIN_WINDOW = 20
THROTTLE_MAX_WINDOW = 200
SCENES = {
    "steady": ["--static", "--fixed-head"],
    "turn": ["--static"],
    "motion": ["--fixed-head"],
    "moving": [],
}
MODES = [("BiMagLs", 3), ("MagLsPc", 4), ("BiMagLs", 4), ("MagLsPc", 3)]


def active_power_scheme():
    """Return the active Windows power-scheme line when available."""
    try:
        completed = subprocess.run(
            ["powercfg", "/getactivescheme"],
            check=False,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=5,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    line = completed.stdout.strip().splitlines()
    return line[-1] if completed.returncode == 0 and line else None


def median(values):
    ordered = sorted(values)
    return (
        ordered[len(ordered) // 2]
        if len(ordered) % 2
        else (ordered[len(ordered) // 2 - 1] + ordered[len(ordered) // 2]) / 2
    )


def detect_wall_clock_regime(ns):
    """Find a sustained upward wall-clock step in a timing trace.

    ``thread_cycles`` comes from ``QueryThreadCycleTime`` and is commonly
    backed by invariant TSC on current Intel hybrid systems.  It therefore
    cannot by itself reveal a frequency reduction.  This detector uses the
    elapsed wall-clock samples and compares adjacent robust (median) windows
    at every possible split, including the middle of a run.  A single outlier
    cannot satisfy the windowed threshold.
    """
    count = len(ns)
    if count < 2 * THROTTLE_MIN_WINDOW:
        return {
            "window_blocks": 0,
            "split_block": None,
            "before_median_ns": None,
            "after_median_ns": None,
            "ratio": 1.0,
            "throttled": False,
        }
    window = max(THROTTLE_MIN_WINDOW, min(THROTTLE_MAX_WINDOW, count // 10))
    best = None
    # Adjacent windows intentionally overlap neither side.  This makes the
    # split block useful evidence in reports and avoids hiding a mid-run step
    # behind the first/last sample aggregates.
    for split in range(window, count - window + 1):
        before = median(ns[split - window : split])
        after = median(ns[split : split + window])
        if before <= 0:
            continue
        ratio = after / before
        candidate = (ratio, split, before, after)
        if best is None or candidate[0] > best[0]:
            best = candidate
    if best is None:
        return {
            "window_blocks": window,
            "split_block": None,
            "before_median_ns": None,
            "after_median_ns": None,
            "ratio": 1.0,
            "throttled": False,
        }
    ratio, split, before, after = best
    return {
        "window_blocks": window,
        "split_block": split,
        "before_median_ns": before,
        "after_median_ns": after,
        "ratio": ratio,
        "throttled": ratio >= THROTTLE_RATIO,
    }


@contextmanager
def pinned(cpu):
    """Change this runner's mask only. Its benchmark children inherit it."""
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    handle = ctypes.c_void_p
    mask = ctypes.c_size_t
    k.GetCurrentProcess.restype = handle
    k.SetProcessAffinityMask.argtypes = [handle, mask]
    k.GetProcessAffinityMask.argtypes = [
        handle,
        ctypes.POINTER(mask),
        ctypes.POINTER(mask),
    ]
    process = k.GetCurrentProcess()

    def current():
        active, system = mask(), mask()
        if not k.GetProcessAffinityMask(
            process, ctypes.byref(active), ctypes.byref(system)
        ):
            raise ctypes.WinError(ctypes.get_last_error())
        return active.value

    def set_mask(value):
        if not k.SetProcessAffinityMask(process, value):
            raise ctypes.WinError(ctypes.get_last_error())

    initial = current()
    if not 0 <= cpu < 8 * ctypes.sizeof(mask) or not initial & (1 << cpu):
        raise ValueError(f"CPU {cpu} unavailable in current mask {initial:#x}")
    set_mask(1 << cpu)
    try:
        if current() != 1 << cpu:
            raise RuntimeError("could not verify single-CPU affinity")
        yield
    finally:
        set_mask(initial)


def summarize(rows, *, blocks, moving, paced):
    """Derive all timing statistics from the raw trace, independent of the binary."""
    if len(rows) != blocks or not rows:
        raise ValueError("incomplete trace")
    ns, cycles, late = [], [], []
    changes = 0
    for index, row in enumerate(rows):
        if int(row["block"]) != index:
            raise ValueError("missing, repeated or reordered block")
        ns.append(int(row["elapsed_ns"]))
        cycles.append(int(row["thread_cycles"]))
        late.append(int(row["late_start_ns"]) if paced else 0)
        changed = int(row["route_changes"])
        if min(ns[-1], cycles[-1]) <= 0 or late[-1] < 0 or not 0 <= changed <= 32:
            raise ValueError(f"invalid trace at block {index}")
        changes += changed
    if moving != (changes > 0):
        raise ValueError("unexpected routing activity")
    order = sorted(ns)
    regime = detect_wall_clock_regime(ns)
    report_window = max(10, blocks // 10)
    early_median = median(ns[:report_window])
    late_median = median(ns[-report_window:])
    result = {
        "blocks": blocks,
        "migrations": changes,
        "mean_ns": sum(ns) / blocks,
        "max_ns": max(ns),
        "worst_block": ns.index(max(ns)),
        "worst_block_cycles": cycles[ns.index(max(ns))],
        "max_cycles": max(cycles),
        "mean_cycles": sum(cycles) / blocks,
        "ge_2ms": sum(t >= LIMIT_NS for t in ns),
        "ge_10ms": sum(t >= PERIOD_NS for t in ns),
        "early_median_ns": early_median,
        "late_median_ns": late_median,
        "throttle_ratio": regime["ratio"],
        "throttle_window_blocks": regime["window_blocks"],
        "throttle_split_block": regime["split_block"],
        "throttle_before_median_ns": regime["before_median_ns"],
        "throttle_after_median_ns": regime["after_median_ns"],
        "throttled": regime["throttled"],
        "status": "THROTTLED/INVALID" if regime["throttled"] else "VALID",
    }
    for name, p in (("p50", 500), ("p95", 950), ("p99", 990), ("p999", 999)):
        result[f"{name}_ns"] = order[(p * blocks + 999) // 1000 - 1]
    if paced:
        result["max_late_start_ns"] = max(late)
        result["missed_periods"] = sum(
            t + wait >= PERIOD_NS for t, wait in zip(ns, late, strict=True)
        )
    return result


def read_trace(stream, *, blocks, moving, paced):
    reader = csv.DictReader(stream, strict=True)
    fields = ["block", "elapsed_ns", "thread_cycles", "route_changes"]
    if paced:
        fields.append("late_start_ns")
    if reader.fieldnames != fields:
        raise ValueError("unexpected trace header or pacing mode")
    rows = list(reader)
    if any(None in row or None in row.values() for row in rows):
        raise ValueError("incomplete or extra trace columns")
    return summarize(rows, blocks=blocks, moving=moving, paced=paced)


def run_case(exe, args, scene, decoder, order):
    name = f"{decoder}-{order}-{scene}"
    trace = args.output / (name + ".csv")
    cmd = [
        str(exe),
        "--order",
        str(order),
        "--direct",
        "16",
        "--blocks",
        str(args.blocks),
        "--trace-csv",
        str(trace),
        *SCENES[scene],
    ]
    if decoder == "MagLsPc":
        cmd.append("--magls-pc")
    if args.paced:
        cmd.append("--paced")
    if args.mmcss:
        cmd.append("--mmcss")
    process = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    (args.output / (name + ".log")).write_bytes(process.stdout)
    process.check_returncode()
    fields = re.findall(r"(\w+)=([^\s]+)", process.stdout.decode("utf-8"))
    info = dict(fields)
    if len(info) != len(fields):
        raise ValueError(f"{name} duplicate benchmark result")
    if not args.paced and any(k in info for k in ("paced", "mmcss", "missed_periods")):
        raise ValueError(f"{name} unexpected pacing information")
    moving = "--static" not in SCENES[scene]
    with trace.open(encoding="utf-8", newline="") as stream:
        result = read_trace(
            stream,
            blocks=args.blocks,
            moving=moving,
            paced=args.paced,
        )
    expected = {
        "rate_hz": 48000,
        "frames": 480,
        "warmup": 256,
        "order": order,
        "decoder": decoder,
        "profile": "SADIE-H7",
        "direct": 16,
        "moving": str(moving).lower(),
        "rotate": str("--fixed-head" not in SCENES[scene]).lower(),
        "objects": 160,
        "beds": 17,
        "room": "false",
        "dtf_taps": 128,
        "dvf": "true",
        "radius_mm": "87.50",
        "seed": "0x5eedcafe",
    }
    if args.paced:
        expected.update(paced="true", mmcss=str(args.mmcss).lower())
    for key in (
        "blocks",
        "migrations",
        "ge_2ms",
        "ge_10ms",
        "missed_periods",
        "max_late_start_ns",
    ):
        if key in result:
            expected[key] = result[key]
    for key, value in expected.items():
        if info.get(key) != str(value):
            raise ValueError(f"{name} expected {key}={value}, got {info.get(key)}")
    for metric in ("mean", "p50", "p95", "p99", "p999", "max"):
        measured = float(info[metric + "_ms"]) * 1e6
        if not abs(measured - result[metric + "_ns"]) <= 1.0:
            raise ValueError(f"{name} inconsistent {metric}")
    rms = float(info["rms"])
    if not 0 < rms < float("inf"):
        raise ValueError("invalid output level")
    print(name, result["ge_2ms"], "blocks at or above 2 ms", flush=True)
    return {
        "case": name,
        "rms": rms,
        **result,
        "trace_sha256": hashlib.sha256(trace.read_bytes()).hexdigest(),
        "log_sha256": hashlib.sha256(process.stdout).hexdigest(),
    }


def exit_status(results):
    """A late wakeup can miss the period even when rendering finishes in budget."""
    return int(
        any(
            r["ge_2ms"] or r.get("missed_periods", 0) or r.get("throttled", False)
            for r in results
        )
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--blocks", type=int, default=2000)
    parser.add_argument("--paced", action="store_true")
    parser.add_argument("--mmcss", action="store_true")
    args = parser.parse_args()
    if sys.platform != "win32":
        parser.error("this runner requires Windows affinity and thread cycle counters")
    if args.mmcss and not args.paced:
        parser.error("--mmcss requires --paced")
    if args.blocks < 100:
        parser.error("at least 100 measured blocks are required")
    exe = args.exe.resolve(strict=True)
    if exe.name.lower() != "measure_spatial.exe":
        parser.error("point --exe at the release build of measure_spatial.exe")
    args.output.mkdir(parents=True, exist_ok=False)
    digest = hashlib.sha256(exe.read_bytes()).hexdigest()
    power_scheme_start = active_power_scheme()
    metadata = {
        "sha256": digest,
        "cpu": args.cpu,
        "processor": platform.processor(),
        "os": platform.platform(),
        "paced": args.paced,
        "mmcss": args.mmcss,
        "warmup": 256,
        "blocks": args.blocks,
        "limit_ns": LIMIT_NS,
        # Keep the single-value key for consumers of older evidence files.
        "active_power_scheme": power_scheme_start,
        "active_power_scheme_start": power_scheme_start,
        "thread_cycle_clock": (
            "QueryThreadCycleTime may use invariant TSC on Intel hybrid CPUs; "
            "thermal detection uses elapsed wall-clock samples"
        ),
        "wall_clock_regime_detector": {
            "ratio_threshold": THROTTLE_RATIO,
            "minimum_window_blocks": THROTTLE_MIN_WINDOW,
            "maximum_window_blocks": THROTTLE_MAX_WINDOW,
        },
    }
    (args.output / "run.json").write_text(
        json.dumps(metadata, indent=2), encoding="utf-8"
    )
    results = []
    with pinned(args.cpu):
        for i, scene in enumerate(SCENES):
            for decoder, order in MODES[i:] + MODES[:i]:
                if hashlib.sha256(exe.read_bytes()).hexdigest() != digest:
                    raise ValueError("executable changed during the matrix")
                results.append(run_case(exe, args, scene, decoder, order))
    if hashlib.sha256(exe.read_bytes()).hexdigest() != digest:
        raise ValueError("executable changed during the last case")
    for result in results:
        for suffix, key in ((".csv", "trace_sha256"), (".log", "log_sha256")):
            path = args.output / (result["case"] + suffix)
            if hashlib.sha256(path.read_bytes()).hexdigest() != result[key]:
                raise ValueError(
                    f"benchmark evidence changed during the matrix: {path}"
                )
    with (args.output / "summary.csv").open(
        "x", encoding="utf-8", newline=""
    ) as output:
        writer = csv.DictWriter(output, fieldnames=list(results[0]))
        writer.writeheader()
        writer.writerows(results)
    metadata["active_power_scheme_end"] = active_power_scheme()
    metadata["power_scheme_changed"] = (
        metadata["active_power_scheme_start"] != metadata["active_power_scheme_end"]
    )
    (args.output / "run.json").write_text(
        json.dumps(metadata, indent=2), encoding="utf-8"
    )
    misses = sum(row["ge_2ms"] for row in results)
    throttled = sum(row["throttled"] for row in results)
    print(f"{misses} of {len(results) * args.blocks} blocks at or above 2 ms")
    if throttled:
        print(
            "THROTTLED/INVALID: "
            f"{throttled} cases showed a sustained wall-clock regime step"
        )
    if args.paced:
        missed = sum(row["missed_periods"] for row in results)
        print(f"{missed} blocks missed their 10 ms period including start delay")
    return exit_status(results)


if __name__ == "__main__":
    sys.exit(main())
