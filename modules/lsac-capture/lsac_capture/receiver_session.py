# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Maintain one reviewed receiver session; pairing is hard-disabled."""

from collections import Counter
import hashlib
import json
import math
import os
from pathlib import Path
import sys
import time

from ._survive_runtime import (
    atomic_json,
    register_dll_directories,
    run_supervised_worker,
    run_worker,
)

ROOT = Path(__file__).resolve().parents[3]
DLL = ROOT / "build/lsac/libsurvive-current/libsurvive.dll"
DLL_SHA = "4ef938ada8d5ad86f172d0b9b86fdf4cf06fb41935a0fba2cc5b1f8da5721317"
RECEIVER = os.environ.get("LSAC_RECEIVER_SERIAL", "4E482CC871-2YX")
if RECEIVER not in ("4E482CC871-2YX", "C0531DBB07-2YX"):
    raise ValueError("Receiver serial is outside the two reviewed devices")


def validate_session(seconds, mode):
    if mode not in ("diagnostic", "pose"):
        raise ValueError("Unknown receiver mode")
    if not math.isfinite(seconds) or not 0 < seconds <= (
        120 if mode == "pose" else 86400
    ):
        raise ValueError("Invalid session duration")


def worker(folder, seconds, mode="diagnostic"):
    validate_session(seconds, mode)
    import pylsl
    from .tracking import Tracker

    folder = Path(folder).resolve()
    os.chdir(folder)
    _directory_handles = register_dll_directories(DLL)
    counts = Counter()
    serials = {}
    failures = []
    last_save = 0.0
    status = dict(
        receiver=RECEIVER,
        pairing_enabled=False,
        hmd_excluded=True,
        mode=mode,
        calibration_enabled=mode == "pose",
        phase="starting",
        worker_pid=os.getpid(),
        counts={},
        tracker_serials={},
    )

    def save():
        status.update(
            counts=dict(counts), tracker_serials=serials, updated_unix=time.time()
        )
        atomic_json(folder / "status.json", status)

    def on_event(e, stop):
        counts[e["kind"]] += 1
        if e["kind"] == "tracker_phase":
            status["phase"] = e["phase"]
        serial = e.get("serial")
        if serial:
            device = serials.setdefault(serial, dict(raw_imu=0, pose=0, optical=0))
            if e["kind"] in device:
                device[e["kind"]] += 1
            device["last_event_unix"] = time.time()
            if device["raw_imu"] >= 20 and not device["pose"]:
                status.update(
                    phase="tracker_imu_streaming",
                    wireless_data_verified=True,
                )
            if e["kind"] == "pose":
                device["last_pose"] = e
                device["valid_pose_count"] = device.get("valid_pose_count", 0) + int(
                    e["valid"]
                )
                status["phase"] = "pose_observed_unvalidated"
        if e["kind"] == "lighthouse_pose":
            status.setdefault("lighthouse_poses", {})[str(e["lighthouse_index"])] = e
        if e["kind"] == "ootx_received":
            status.setdefault("ootx_received", {})[str(e["lighthouse_index"])] = e
        if e["kind"] == "tracker_ready":
            status["tracker_ready"] = e
        # Connection keep-alive is not a full measurement recording.
        # Retain bounded diagnostic samples; continuous raw recording
        # belongs to an explicitly started acquisition session.
        return (
            mode == "pose"
            or counts[e["kind"]] <= 1000
            or e["kind"]
            in (
                "tracker_phase",
                "tracker_disconnect",
                "tracker_callback_error",
            )
        )

    def after_event(e, stop):
        nonlocal last_save
        now = time.monotonic()
        if now - last_save >= 1 or e["kind"] == "tracker_phase":
            save()
            last_save = now

    def run_tracker(submit, stop):
        Tracker(
            DLL,
            "./libsurvive-config.json",
            None,
            submit,
            pylsl.local_clock,
            diagnostic=mode == "diagnostic",
            receiver_serials=[RECEIVER],
            reviewed_sha256=DLL_SHA,
            verbosity=10 if mode == "pose" else 0,
        ).run(stop)

    def on_close():
        status.update(phase="closed", failures=failures)
        save()

    run_worker(
        folder,
        run_tracker,
        spool_name="events.jsonl",
        queue_size=8192,
        writer_join_timeout=3,
        watch_interval=0.1,
        seconds=seconds,
        on_overflow=lambda: failures.append("callback_queue_full"),
        on_event=on_event,
        after_event=after_event,
        on_writer_error=lambda exc: failures.append(repr(exc)),
        on_before_run=save,
        on_run_error=lambda exc: failures.append(repr(exc)),
        on_close=on_close,
    )


def supervise(folder, seconds=600, mode="diagnostic", seed_config=None):
    validate_session(seconds, mode)
    seed = Path(seed_config).resolve() if seed_config is not None else None
    seed_bytes = seed.read_bytes() if seed else None
    folder = Path(folder).resolve()
    folder.mkdir(parents=True, exist_ok=False)
    if seed_bytes is not None:
        (folder / "libsurvive-config.json").write_bytes(seed_bytes)
        (folder / "seed-config.json").write_text(
            json.dumps(
                dict(source=str(seed), sha256=hashlib.sha256(seed_bytes).hexdigest()),
                indent=2,
            ),
            encoding="utf-8",
        )
    metadata = {}

    def on_start(worker_pid, started_unix):
        metadata.update(
            receiver=RECEIVER,
            supervisor_pid=os.getpid(),
            worker_pid=worker_pid,
            pairing_enabled=False,
            mode=mode,
            started_unix=started_unix,
        )
        atomic_json(folder / "process.json", metadata)

    def on_finish(exit_info):
        if exit_info["forced_termination"]:
            metadata["forced_termination"] = True
        metadata.update(
            exit_code=exit_info["exit_code"],
            ended_unix=exit_info["ended_unix"],
        )
        atomic_json(folder / "process.json", metadata)

    run_supervised_worker(
        folder,
        [
            sys.executable,
            "-u",
            "-m",
            "lsac_capture.receiver_session",
            "worker",
            str(folder),
            str(seconds),
            mode,
        ],
        seconds,
        grace_seconds=5,
        poll_interval=0.1,
        on_start=on_start,
        on_finish=on_finish,
    )
    return metadata


if __name__ == "__main__":
    if sys.argv[1] == "worker":
        worker(
            sys.argv[2],
            float(sys.argv[3]),
            sys.argv[4] if len(sys.argv) > 4 else "diagnostic",
        )
    elif sys.argv[1] == "supervise":
        print(
            json.dumps(
                supervise(
                    sys.argv[2],
                    float(sys.argv[3]),
                    sys.argv[4] if len(sys.argv) > 4 else "diagnostic",
                    sys.argv[5] if len(sys.argv) > 5 else None,
                ),
                indent=2,
            )
        )
    else:
        raise SystemExit("worker or supervise required")
