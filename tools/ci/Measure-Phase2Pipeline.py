"""Record the release DLL's timed input, pose and memory-output stream.

Run separately from other workloads on Windows. The optional strict deadline
includes Python scheduling and callback delivery. The DLL's own queue and
render durations are kept separately. No physical device is opened.
"""

import argparse
import bisect
import csv
import ctypes as C
import hashlib
import json
import math
import os
from pathlib import Path
import random
import runpy
import struct
import sys
import threading
import time
from time import perf_counter_ns as qpc

ROOT = Path(__file__).resolve().parents[2]
N = 480
PERIOD = 10_000_000
STEP = PERIOD // 4
DLL = ROOT / "build/nsp-product/runtime/release/nsp_croksor.dll"
# The age is measured from the native render timestamp to the metrics query.
# Keep a p95 guard below one 10 ms packet and a hard ceiling below the 15 ms
# tracking budget.  These are deliberately independent of timestamp matching:
# a pose can be inside the query interval while still being unacceptably stale.
POSE_AGE_P95_MAX_US = 12_000
POSE_AGE_MAX_US = 15_000


class Head(C.Structure):
    _fields_ = [
        ("quat", C.c_float * 4),
        ("pos", C.c_float * 3),
        ("stamp", C.c_uint64),
        ("flags", C.c_uint32),
    ]


def sha(file):
    with file.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def dump(path, data):
    path.write_text(json.dumps(data, indent=2, allow_nan=False) + "\n", encoding="utf8")


def require(cond, message):
    if not cond:
        raise RuntimeError(message)


def csv_dump(path, names, rows):
    with path.open("x", encoding="utf8", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(names.split())
        writer.writerows(rows)


def stats(times):
    a = sorted(times)
    require(a and a[0] >= 0, "Missing samples or clock reversal")
    return {
        "n": len(a),
        "min_ms": a[0] / 1e6,
        "mean_ms": sum(a) / len(a) / 1e6,
        "p999_ms": a[math.ceil(len(a) * 0.999) - 1] / 1e6,
        "max_ms": a[-1] / 1e6,
        "ge_10ms": sum(t >= PERIOD for t in a),
    }


def matched_pose(stamps, start, end, age):
    """Index range for a microsecond age read between two QPC calls."""
    # The ABI clamps floor(age_ns / 1000) to at least one when a pose exists.
    # The lower bound is open. At age 1 the upper bound includes zero delay.
    first = bisect.bisect_right(stamps, start - (age + 1) * 1000)
    limit = bisect.bisect_right(stamps, end - (age * 1000 if age > 1 else 0))
    return range(first, limit)


def pose_age_summary(ages):
    """Return deterministic p95/max age values and enforce the latency budget."""
    values = sorted(int(age) for age in ages)
    require(values and all(age > 0 for age in values), "missing or invalid pose ages")
    p95 = values[math.ceil(len(values) * 0.95) - 1]
    summary = {
        "count": len(values),
        "p50_us": values[(len(values) * 50 - 1) // 100],
        "p95_us": p95,
        "max_us": values[-1],
    }
    require(
        p95 <= POSE_AGE_P95_MAX_US,
        f"pose age p95 {p95} us exceeds {POSE_AGE_P95_MAX_US} us",
    )
    require(
        values[-1] <= POSE_AGE_MAX_US,
        f"pose age max {values[-1]} us exceeds {POSE_AGE_MAX_US} us",
    )
    return summary


def observed_change(metrics, block, mode):
    # Never use a steady observation from before the fade as evidence that
    # the transition completed, in particular for a BRIR-to-BRIR edit.
    seen = False
    for row in metrics:
        submitted, _, _, _, rc, active, fading = row[:7]
        if not (block < submitted <= block + 7 and rc == 0 and active == mode):
            continue
        if fading:
            seen = True
        elif seen:
            return True, True
    return seen, False


def measure_renderer_tail_peak(callbacks, total_frames, lookahead):
    """Return peak energy after input and the DSP lookahead have ended."""
    start = total_frames + lookahead
    peak = 0.0
    for _, first, frames, _, data in callbacks:
        end = first + frames
        if end <= start:
            continue
        offset = max(0, start - first)
        samples = memoryview(data).cast("f")[2 * offset :]
        if samples:
            peak = max(peak, max(map(abs, samples)))
    return peak


def scene(objects):
    rng = random.Random(0xAB1065)
    # One ordinary capture packet permits at most 160 mono records total.
    kinds = [1] * objects + [2 << i for i in range(17)]

    def headers(block):
        h = []
        for k, kind in enumerate(kinds):
            az = math.tau * k / objects + 0.035 * math.sin(block * math.pi / 8)
            xyz = (
                (math.sin(az), 0.05 * ((k % 7) - 3), -math.cos(az))
                if kind == 1
                else (0, 0, 0)
            )
            h.append(
                struct.pack("<4I4f", k + 1, N, kind, 5 if block == 0 else 4, *xyz, 1.0)
            )
        return b"".join(h)

    # Prebuild the source. Keep all planes active, including the 17th bed.
    return [
        headers(i)
        + b"".join(
            struct.pack("<480f", *(rng.uniform(-0.002, 0.002) for _ in range(N)))
            for _ in kinds
        )
        for i in range(17)
    ]


def run(args, out, result):
    sys.path.insert(0, str(ROOT / "modules/croksor"))
    import test_binaural_output as abi

    require(C.sizeof(Head) == 48 and Head.stamp.offset == 32, "Unexpected pose ABI")
    os.environ["NSP_RENDER_MMCSS"] = "1"
    os.environ.pop("NSP_TELEMETRY", None)
    abi.CROKSOR_DLL = DLL
    abi.HeadphoneOutputTests.setUpClass()
    lib = abi.HeadphoneOutputTests.dll
    lib.nsp_pipeline_set_head_pose.argtypes = [C.c_void_p, C.POINTER(Head)]
    lib.nsp_pipeline_set_head_pose.restype = C.c_int
    fixture = runpy.run_path(str(ROOT / "tools/ci/Measure-Phase2Loudness.py"))[
        "room_fixture"
    ]
    rooms = (out / "matrix4.wav", out / "impulcifer16.wav")
    for room, multichannel in zip(rooms, [False, True]):
        fixture(room, multichannel)
    source = scene(args.objects)
    count = args.objects + 17
    total = args.warmup + args.blocks
    # Start playing the four-channel matrix. Prepare outside capture, then
    # commit while it is active. Later changes are scalar mode switches.
    change = {
        args.warmup + i * args.blocks // 6: m for i, m in enumerate((2, 1, 0, 1, 2), 1)
    }
    result.update(
        source_sha256=hashlib.sha256(b"".join(source)).hexdigest(),
        room_sha256=[sha(r) for r in rooms],
        change_blocks=change,
        capabilities=lib.nsp_pipeline_binaural_capabilities(),
    )

    def cfg(version, mode):
        c = abi.headphone_config(version, mode)
        c.match_loudness = 1
        c.externalization = 0.65
        return c

    initial = cfg(3, 2)
    initial.prediction_us = 2500
    initial.brir = str(rooms[0]).encode()
    dsp = abi.output_config(lookahead=48)
    replacement = cfg(3, 2)
    replacement.flags = 2
    replacement.brir = str(rooms[1]).encode()
    swap = abi.ReloadV4(
        C.sizeof(abi.ReloadV4), 4, C.addressof(dsp), C.addressof(replacement)
    )
    prepared = C.c_void_p()
    scalar = {mode: cfg(2, mode) for mode in range(3)}
    callbacks, callback_errors, submissions, poses, metrics = [], [], [], [], []
    last_input = threading.Event()

    @abi.PUBLISH
    def sink(_ctx, first, data, frames, channels, tail, token, release):
        now = qpc()
        try:
            require(
                channels == 2 and 0 < frames <= N and data and tail in (0, 1),
                "bad callback layout",
            )
            callbacks.append((now, first, frames, tail, C.string_at(data, frames * 8)))
        except BaseException as exc:
            callback_errors.append(str(exc))
        finally:
            release(token)
            if len(callbacks) >= total:
                last_input.set()
        # The lease was already returned; the Rust caller must not destroy it twice.
        return 0

    pipe = lib.nsp_pipeline_create_binaural_live(
        8, b"", 0, C.byref(initial), 0, 0, None
    )
    require(pipe, "create_binaural_live failed")

    def read_metrics(submitted):
        m = abi.HeadphoneMetrics()
        start = qpc()
        rc = lib.nsp_pipeline_binaural_metrics(pipe, C.byref(m))
        end = qpc()
        metrics.append(
            (
                submitted,
                len(callbacks),
                start,
                end,
                rc,
                m.mode,
                m.fading,
                m.direct,
                m.overflow,
                m.beds,
                m.age_us,
            )
        )

    def finish():
        length = lib.nsp_pipeline_finish(pipe, None, 0)
        require(0 < length < 16_777_216, "invalid native report length")
        buf = C.create_string_buffer(length)
        require(lib.nsp_pipeline_finish(pipe, buf, length) == length, "short finish")
        return json.loads(buf.value)

    try:
        require(
            lib.nsp_pipeline_set_native_pool_output(pipe, C.byref(dsp), sink, None)
            == 0,
            "bind native memory pool failed",
        )
        rc = lib.nsp_pipeline_prepare_output_reload(
            pipe, C.byref(swap), None, C.byref(prepared)
        )
        require(rc == 0 and prepared, f"BRIR preparation failed {rc}")
        # Submit on a fixed schedule. No callback wait inside the loop.
        epoch = qpc() + PERIOD
        for tick in range(total * 4):
            block, sub = divmod(tick, 4)
            due = epoch + tick * STEP
            gap = due - qpc()
            if gap > 0:
                time.sleep(gap / 1e9)
            # One poll every target 2.5 ms. A delayed producer can submit
            # two blocks between 10 ms polls and miss a one-block fade.
            if tick:
                read_metrics(block + int(sub != 0))
            yaw = 0.60 * math.sin(tick * math.tau / 640)
            pose = Head(
                (0.0, 0.0, math.sin(yaw / 2), math.cos(yaw / 2)), (0.0, 0.0, 0.0), 0, 1
            )
            pose.stamp = qpc()
            rc = lib.nsp_pipeline_set_head_pose(pipe, C.byref(pose))
            poses.append((tick, due, pose.stamp, qpc(), rc, yaw))
            require(rc == 0, f"pose {tick} rejected {rc}")
            if sub:
                continue
            if block == min(change):
                rc = lib.nsp_pipeline_commit_output_reload(prepared)
                prepared = C.c_void_p()  # consumed even on rejection
                require(rc == 0, f"BRIR commit failed {rc}")
            elif block in change:
                rc = lib.nsp_pipeline_update_binaural_config(
                    pipe, C.byref(scalar[change[block]])
                )
                require(rc == 0, f"mode update failed {rc}")
            payload = source[0 if not block else 1 + (block - 1) % 16]
            pending = block - len(callbacks)
            start = qpc()
            rc = lib.nsp_pipeline_submit_timed(
                pipe, block, count, payload, len(payload), start
            )
            submissions.append((block, due, start, qpc(), rc, pending))
            require(rc == 0, f"audio block {block} rejected {rc}")
        require(last_input.wait(5), "missing callback before drain")
        read_metrics(total)
    finally:
        try:
            if prepared:
                lib.nsp_pipeline_discard_output_reload(prepared)
            native = finish()
            dump(out / "native.json", native)
        finally:
            lib.nsp_pipeline_destroy(pipe)
            csv_dump(
                out / "poses.csv",
                "target_tick due_ns qpc_ns returned_ns rc yaw_rad",
                poses,
            )
            csv_dump(
                out / "submit.csv",
                "sequence due_ns submit_ns returned_ns rc pending_before",
                submissions,
            )
            csv_dump(
                out / "metrics.csv",
                "submitted callbacks query_start_ns query_end_ns rc mode fading direct overflow directional_beds age_us",
                metrics,
            )
            csv_dump(
                out / "callback.csv",
                "arrival_ns first_frame frames dsp_tail",
                (x[:4] for x in callbacks),
            )

    require(not callback_errors, f"Output callback failed: {callback_errors[:3]}")
    analyze(
        args,
        result,
        native,
        callbacks,
        poses,
        submissions,
        metrics,
        dsp.lookahead_frames,
    )


def analyze(args, result, native, callbacks, poses, submissions, metrics, lookahead):
    """Check the captured timeline after releasing all native resources."""
    total = args.warmup + args.blocks
    require(len(submissions) == total and len(poses) == 4 * total, "Incomplete input")
    require(len(callbacks) >= total, "Insufficient audio callbacks")
    errors = result["errors"]

    def check(condition, detail):
        if not condition:
            errors.append(detail)

    check(
        native["passed"] and native["threadStopped"] and not native["error"],
        "worker failed",
    )
    check(native["enqueued"] == native["consumed"] == total, "input count mismatch")
    for key in ("queueDropped", "backpressureDrops", "discontinuities", "resyncCount"):
        check(native[key] == 0, f"{key}={native[key]}")
    for key in ("rendererScheduling", "outputHandoffScheduling"):
        check(
            all(
                native[key][f]
                for f in ("requested", "registered", "prioritySet", "reverted")
            ),
            key,
        )
    check(
        native["mapping"]["maxDynamic"] == args.objects
        and native["mapping"]["maxStatic"] == 17,
        "incomplete input mapping",
    )
    check(
        all(
            t["count"] == total
            for t in (
                native["queueWaitMs"],
                native["renderStartToReadyMs"],
                native["fullTiming"]["writerQueueMs"],
            )
        ),
        "missing native queue evidence",
    )
    raw_hash = hashlib.sha256()
    silent, discontinuities = [], []
    cursor, dsp_tail, active_peak, renderer_tail_peak = 0, 0, 0, 0
    for idx, (_, first, frames, tail, data) in enumerate(callbacks):
        if (
            first != cursor
            or (idx < total and (frames != N or tail))
            or (dsp_tail and not tail)
        ):
            discontinuities.append(idx)
        cursor += frames
        dsp_tail += frames * tail
        raw_hash.update(data)
        samples = memoryview(data).cast("f")
        require(all(map(math.isfinite, samples)), f"invalid PCM in callback {idx}")
        peak = max(map(abs, samples))
        if idx < total:
            active_peak = max(active_peak, peak)
            if any(max(map(abs, samples[ear::2])) < 1e-8 for ear in range(2)):
                silent.append(idx)
    renderer_tail_peak = measure_renderer_tail_peak(callbacks, total * N, lookahead)
    check(
        not silent and not discontinuities,
        f"silent={silent[:5]} gaps={discontinuities[:5]}",
    )
    check(
        native["processedFrames"] == total * N
        and native["rendererTailFrames"] > 0
        and native["outputFrames"]
        == total * N + native["rendererTailFrames"]
        == cursor - dsp_tail,
        "unaccounted renderer frames",
    )
    check(
        renderer_tail_peak > 1e-8 and dsp_tail == lookahead,
        "tail energy/length",
    )
    check(
        native["written"] == sum(not row[3] for row in callbacks),
        "wrong callback count",
    )
    stamps = [row[2] for row in poses]
    valid, matched, unique = 0, 0, set()
    observed_ages = []
    for _, _, start, end, rc, *_, age in metrics:
        if rc or not age:
            continue
        valid += 1
        observed_ages.append(age)
        matches = matched_pose(stamps, start, end, age)
        if matches:
            matched += 1
        if len(matches) == 1:
            unique.add(matches.start)
    check(
        valid > len(metrics) // 2 and valid == matched and len(unique) > total // 2,
        f"pose/age evidence inconclusive {valid}/{matched}/{len(unique)}",
    )
    try:
        pose_age = pose_age_summary(observed_ages)
    except RuntimeError as exc:
        check(False, str(exc))
        pose_age = {"count": len(observed_ages), "p95_us": None, "max_us": None}
    fades = []
    for b, mode in result["change_blocks"].items():
        seen, settled = observed_change(metrics, b, mode)
        fades.append(dict(block=b, mode=mode, saw_fade=seen, settled=settled))
        check(seen and settled, f"no observable fade and settle at {b}")
    check(
        any(
            r[4] == 0
            and r[5] == 1
            and not r[6]
            and r[7] + r[8] == args.objects
            and r[9] == 16
            for r in metrics
        ),
        "hybrid scene not observed",
    )
    active = range(args.warmup, total)
    schedule = stats([callbacks[i][0] - submissions[i][1] for i in active])
    result.update(
        native_passed=native["passed"],
        renderer_scheduling=native["rendererScheduling"],
        output_scheduling=native["outputHandoffScheduling"],
        enqueued=native["enqueued"],
        consumed=native["consumed"],
        queue_dropped=native["queueDropped"],
        backpressure_drops=native["backpressureDrops"],
        native_queue_capacity=native["queueCapacity"],
        queue_wait=native["queueWaitMs"],
        writer_queue=native["fullTiming"]["writerQueueMs"],
        native_render=native["renderStartToReadyMs"],
        mapping=native["mapping"],
        max_submitted_without_callback_before_submit=max(row[5] for row in submissions),
        active_peak=active_peak,
        renderer_tail_peak=renderer_tail_peak,
        callback_count=len(callbacks),
        silent_blocks=len(silent),
        gaps=len(discontinuities),
        total_frames=cursor,
        renderer_tail_frames=native["rendererTailFrames"],
        dsp_tail_frames=dsp_tail,
        pcm_sha256=raw_hash.hexdigest(),
        changes=fades,
        poses_accepted=len(poses),
        pose_observed_hz=(len(stamps) - 1) * 1e9 / (stamps[-1] - stamps[0]),
        pose_interval=stats([b - a for a, b in zip(stamps, stamps[1:])]),
        pose_late_ge_2500us=sum(t[2] - t[1] >= STEP for t in poses),
        metric_polls=len(metrics),
        valid_pose_ages=valid,
        matched_pose_ages=matched,
        distinct_unambiguous_poses=len(unique),
        pose_age_us=pose_age,
        start_delay=stats([submissions[i][2] - submissions[i][1] for i in active]),
        submit_to_callback=stats([callbacks[i][0] - submissions[i][2] for i in active]),
        target_start_to_callback=schedule,
        all_observed_periods_met=schedule["ge_10ms"] == 0,
    )
    check(sha(DLL) == result["dll_sha256"], "DLL changed during run")
    if args.strict_period:
        check(
            result["all_observed_periods_met"],
            "host+bridge+Python missed a 10 ms period",
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output", type=Path, required=True, help="New evidence directory"
    )
    parser.add_argument("--blocks", type=int, default=1152)
    parser.add_argument("--warmup", type=int, default=64)
    parser.add_argument(
        "--objects",
        type=int,
        default=143,
        help="Dynamic sources in addition to 17 beds",
    )
    parser.add_argument(
        "--strict-period",
        action="store_true",
        help="Require every measured input to reach the Python sink before its 10 ms deadline",
    )
    args = parser.parse_args()
    if not (
        48 <= args.blocks <= 8192
        and 0 <= args.warmup <= 512
        and 1 <= args.objects <= 143
    ):
        parser.error("expected 48..8192 blocks, 0..512 warmup and 1..143 objects")
    if sys.platform != "win32" or not DLL.is_file():
        parser.error("requires Windows and the unstripped Croksor product DLL")
    out = args.output.resolve()
    if out.exists():
        parser.error("use a new output directory")
    out.mkdir(parents=True)
    report = dict(
        errors=[],
        python=sys.version,
        blocks=args.blocks,
        warmup=args.warmup,
        objects=args.objects,
        strict_period=args.strict_period,
        dll_sha256=sha(DLL),
        script_sha256=sha(Path(__file__)),
        manifest_sha256=sha(ROOT / "docs/core-source-manifest.json"),
        scope=(
            "48 kHz, 480 frames per packet, one input and a memory sink. "
            "Synthetic poses target 400 Hz. Age reflects the latest completed block. "
            "The host deadline includes Python scheduling and GIL acquisition. "
            "Native counters include warmup. Host deadline statistics exclude warmup. "
            "This probe cannot measure physical latency or per-slice consumption."
        ),
    )
    try:
        run(args, out, report)
    except (
        ValueError,
        RuntimeError,
        KeyError,
        OSError,
        TypeError,
        AttributeError,
        C.ArgumentError,
    ) as exc:
        report["errors"].append(f"{type(exc).__name__}: {exc}")
    report["passed"] = not report["errors"]
    dump(out / "summary.json", report)
    print(out / "summary.json")
    print(
        {
            key: report.get(key)
            for key in (
                "passed",
                "enqueued",
                "consumed",
                "target_start_to_callback",
                "errors",
            )
        }
    )
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
