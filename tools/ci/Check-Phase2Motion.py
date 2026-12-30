"""Check marked physical trigger and headphone response pairs on a common clock.

Each CSV row describes one trial. The two frame indices refer to the same
recording, not to the source audio clock or the IMU packet arrival time.
No device is opened and no prediction interval is subtracted.
"""

import argparse
import csv
from fractions import Fraction
import hashlib
import io
import json
from pathlib import Path
import sys

FIELDS = (
    "trial",
    "backend",
    "imu_hz",
    "device_hz",
    "buffer_frames",
    "capture_hz",
    "motion_frame",
    "response_frame",
)
BACKENDS = ("wasapi-exclusive", "asio")
LIMIT_MS = 15
MIN_CAPTURE_HZ = 1000
MIN_TARGET_TRIALS = 20


def integer(row, key, *, minimum=1):
    value = row[key]
    if not value.isascii() or not value.isdecimal() or int(value) < minimum:
        raise ValueError(f"invalid {key} in trial {row['trial']!r}")
    return int(value)


def distribution(values):
    ordered = sorted(values)
    count = len(values)
    if not count:
        return {"observed": 0}
    return {
        "observed": count,
        "mean_ms": float(sum(ordered) / count),
        "p50_ms": float(ordered[(count * 50 - 1) // 100]),
        "p95_ms": float(ordered[(count * 95 - 1) // 100]),
        "p99_ms": float(ordered[(count * 99 - 1) // 100]),
        "max_ms": float(ordered[-1]),
        "at_or_above_limit": sum(t >= LIMIT_MS for t in ordered),
    }


def analyze(raw):
    reader = csv.DictReader(
        io.StringIO(raw.decode("utf-8-sig"), newline=""), strict=True
    )
    if not reader.fieldnames or sorted(reader.fieldnames) != sorted(FIELDS):
        raise ValueError("expected the CSV header " + ",".join(FIELDS))
    seen = set()
    trials = []
    groups = {}
    target_counts = {backend: 0 for backend in BACKENDS}
    missing = 0
    exceeded = 0
    for row in reader:
        if None in row or any(value is None for value in row.values()):
            raise ValueError(f"malformed row ending on line {reader.line_num}")
        trial = row["trial"].strip()
        backend = row["backend"]
        if not trial or (backend, trial) in seen or backend not in BACKENDS:
            raise ValueError(f"invalid or repeated trial on line {reader.line_num}")
        seen.add((backend, trial))
        imu = integer(row, "imu_hz")
        rate = integer(row, "device_hz")
        period = integer(row, "buffer_frames")
        capture = integer(row, "capture_hz")
        # Retain other clock/buffer setups as diagnostics, separate from the
        # two configurations specified for the Phase 2 latency gate.
        target = (
            imu == 400
            and rate in (44100, 48000, 96000)
            and (backend == "asio" or period == 128)
        )
        if target and capture < MIN_CAPTURE_HZ:
            raise ValueError(f"invalid capture_hz in trial {row['trial']!r}")
        setup = (backend, imu, rate, period, capture)
        values = groups.setdefault(setup, [])
        result = dict(row, target=target, latency_ms=None)
        trials.append(result)
        for key in ("motion_frame", "response_frame"):
            if row[key]:
                integer(row, key, minimum=0)
        if not row["motion_frame"] or not row["response_frame"]:
            missing += int(target)
            continue
        delta = int(row["response_frame"]) - int(row["motion_frame"])
        if delta <= 0:
            raise ValueError(f"nonpositive or unresolved interval in trial {trial!r}")
        elapsed = Fraction(delta * 1000, capture)
        values.append(elapsed)
        result["latency_ms"] = float(elapsed)
        if target:
            target_counts[backend] += 1
            exceeded += int(elapsed >= LIMIT_MS)
    absent = sorted(backend for backend, count in target_counts.items() if count == 0)
    insufficient = sorted(
        backend
        for backend, count in target_counts.items()
        if 0 < count < MIN_TARGET_TRIALS
    )
    verdict = (
        "BLOCKED"
        if exceeded
        else "NOT READY"
        if missing or absent or insufficient
        else "WITHIN BUDGET"
    )
    return {
        "scope": "marked intervals only; physical setup and event selection require independent verification",
        "csv_sha256": hashlib.sha256(raw).hexdigest(),
        "limit_ms_exclusive": LIMIT_MS,
        "min_capture_hz": MIN_CAPTURE_HZ,
        "min_target_trials": MIN_TARGET_TRIALS,
        "timing": verdict,
        "missing_target_backends": absent,
        "insufficient_target_backends": insufficient,
        "incomplete_target_trials": missing,
        "late_target_trials": exceeded,
        "groups": [
            {
                "backend": name,
                "imu_hz": imu,
                "device_hz": device,
                "buffer_frames": period,
                "capture_hz": capture,
                **distribution(data),
            }
            for (name, imu, device, period, capture), data in sorted(groups.items())
        ],
        "trials": trials,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csv", type=Path, nargs="?", help="UTF-8 trial markers")
    parser.add_argument(
        "--template", action="store_true", help="print only the CSV header"
    )
    parser.add_argument("--output", type=Path, help="new JSON file, defaults to stdout")
    args = parser.parse_args(argv)
    if args.template and not args.csv and not args.output:
        print(",".join(FIELDS))
        return 0
    if args.template or not args.csv:
        parser.error("supply a CSV file or use --template alone")
    try:
        result = analyze(args.csv.read_bytes())
        text = json.dumps(result, indent=2, allow_nan=False)
        if args.output:
            with args.output.open("x", encoding="utf-8") as report:
                print(text, file=report)
        else:
            print(text)
    except (OSError, csv.Error, ValueError, OverflowError) as exc:
        print(f"Motion markers: {exc}", file=sys.stderr)
        return 2
    return {"WITHIN BUDGET": 0, "BLOCKED": 1, "NOT READY": 2}[result["timing"]]


if __name__ == "__main__":
    raise SystemExit(main())
