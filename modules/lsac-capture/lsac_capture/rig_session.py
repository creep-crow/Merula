# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""One native context owns A/B; clients consume its spool, never reopen HID."""

import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import sys
import time
import uuid

from ._survive_runtime import (
    EventTail as EventTail,
    atomic_json as atomic_json,
    register_dll_directories,
    run_supervised_worker,
    run_worker,
)
from .receiver_session import DLL, DLL_SHA, ROOT as ROOT

RECEIVERS = ["4E482CC871-2YX", "C0531DBB07-2YX"]
TRACKERS = {"A": "LHR-C9F2A107", "B": "LHR-7712DB4C"}


def worker(folder, seconds):
    import pylsl
    from .tracking import Tracker

    folder = Path(folder).resolve()
    os.chdir(folder)
    rig = json.loads((folder / "rig.json").read_text(encoding="utf-8"))
    _handles = register_dll_directories(DLL)
    counts = Counter()
    errors = []
    last = 0.0
    state = dict(
        world_id=rig["world_id"],
        worker_pid=os.getpid(),
        phase="starting",
        pairing_enabled=False,
        receiver_serials=RECEIVERS,
        trackers={
            s: dict(role=r, counts={}, last_pose=None) for r, s in TRACKERS.items()
        },
    )

    def on_event(e, stop):
        counts[e["kind"]] += 1
        serial = e.get("serial")
        if serial in state["trackers"]:
            device = state["trackers"][serial]
            device["counts"][e["kind"]] = device["counts"].get(e["kind"], 0) + 1
            if e["kind"] == "pose":
                device["last_pose"] = e
            if e["kind"] == "tracker_ready":
                device["config_ready"] = e
        if e["kind"] == "tracker_callback_error":
            errors.append(e.get("error", "callback_error"))
            stop.set()
        return True

    def after_event(e, stop):
        nonlocal last
        now = time.monotonic()
        if now - last > 0.5:
            live = pylsl.local_clock()
            state.update(
                updated_unix=time.time(),
                updated_lsl=live,
                counts=dict(counts),
                errors=list(errors),
            )
            fresh = [
                d["last_pose"]
                and d["last_pose"].get("valid")
                and 0 <= live - d["last_pose"]["arrival_lsl"] < 0.5
                for d in state["trackers"].values()
            ]
            state["phase"] = (
                "both_pose_streaming_unvalidated"
                if all(fresh)
                else "waiting_for_both_poses"
            )
            atomic_json(folder / "status.json", state)
            last = now

    def on_watch_tick(submit, stop):
        for path in sorted((folder / "commands").glob("*.json")):
            try:
                command = json.loads(path.read_text(encoding="utf-8"))
                if command.get("kind") != "operator_marker" or not isinstance(
                    command.get("label"), str
                ):
                    raise ValueError("Only operator_marker commands supported")
                event = dict(
                    kind="operator_marker",
                    label=command["label"],
                    request_id=path.stem,
                    arrival_lsl=pylsl.local_clock(),
                    request_unix=command.get("request_unix"),
                    world_id=rig["world_id"],
                )
                submit(event)
                path.rename(folder / "handled" / path.name)
            except BaseException as exc:
                errors.append("command: " + repr(exc))
                stop.set()
                break

    def run_tracker(submit, stop):
        Tracker(
            DLL,
            "./libsurvive-config.json",
            list(TRACKERS.values()),
            submit,
            pylsl.local_clock,
            diagnostic=True,
            receiver_serials=RECEIVERS,
            reviewed_sha256=DLL_SHA,
        ).run(stop)

    def on_close():
        state.update(
            phase="closed", errors=errors, counts=dict(counts), updated_unix=time.time()
        )
        atomic_json(folder / "status.json", state)

    run_worker(
        folder,
        run_tracker,
        spool_name="events.jsonl",
        queue_size=16384,
        writer_name="rig-spool",
        writer_join_timeout=5,
        watch_interval=0.05,
        seconds=seconds,
        on_overflow=lambda: errors.append("callback_queue_overflow"),
        on_event=on_event,
        after_event=after_event,
        on_writer_error=lambda exc: errors.append(repr(exc)),
        on_watch_tick=on_watch_tick,
        on_before_run=lambda: atomic_json(folder / "status.json", state),
        on_run_error=lambda exc: errors.append(repr(exc)),
        on_close=on_close,
    )


def supervise(folder, seed_config, seconds=7200, resume_rig=None):
    if not 0 < seconds <= 86400:
        raise ValueError("Duration must be 0..86400 seconds")
    seed = Path(seed_config).resolve()
    data = seed.read_bytes()
    previous = None
    if resume_rig is not None:
        previous_folder = Path(resume_rig).resolve()
        if seed != (previous_folder / "libsurvive-config.json").resolve():
            raise ValueError("Resume must use exact prior final config")
        prior_status = json.loads(
            (previous_folder / "status.json").read_text(encoding="utf-8")
        )
        prior_process = json.loads(
            (previous_folder / "process.json").read_text(encoding="utf-8")
        )
        if prior_status["phase"] != "closed" or prior_process.get("exit_code") != 0:
            raise ValueError(
                "Prior rig must be confirmed normally closed before resume"
            )
        previous = json.loads(
            (previous_folder / "rig.json").read_text(encoding="utf-8")
        )
    folder = Path(folder).resolve()
    folder.mkdir(parents=True, exist_ok=False)
    (folder / "commands").mkdir()
    (folder / "handled").mkdir()
    (folder / "libsurvive-config.json").write_bytes(data)
    rig = dict(
        schema=1,
        world_id=previous["world_id"] if previous else "lsac-rig-" + uuid.uuid4().hex,
        receiver_serials=RECEIVERS,
        trackers=TRACKERS,
        seed_config=str(seed),
        seed_sha256=hashlib.sha256(data).hexdigest(),
        pairing_enabled=False,
        calibration_enabled=False,
        duration_seconds=seconds,
        note="Full spool; pose physical accuracy/timing unvalidated",
    )
    if previous:
        rig.update(
            resumed_from=str(previous_folder),
            world_continuity_basis="exact_prior_saved_base_station_config; no physical base/laptop movement assumed",
        )
    atomic_json(folder / "rig.json", rig)
    meta = {}

    def on_start(worker_pid, started_unix):
        meta.update(
            supervisor_pid=os.getpid(),
            worker_pid=worker_pid,
            receiver_serials=RECEIVERS,
            pairing_enabled=False,
            started_unix=started_unix,
        )
        atomic_json(folder / "process.json", meta)

    def on_finish(exit_info):
        if exit_info["forced_termination"]:
            meta["forced_termination"] = True
        meta.update(
            exit_code=exit_info["exit_code"],
            ended_unix=exit_info["ended_unix"],
        )
        atomic_json(folder / "process.json", meta)

    run_supervised_worker(
        folder,
        [
            sys.executable,
            "-u",
            "-m",
            "lsac_capture.rig_session",
            "worker",
            str(folder),
            "--seconds",
            str(seconds),
        ],
        seconds,
        grace_seconds=6,
        poll_interval=0.1,
        on_start=on_start,
        on_finish=on_finish,
    )
    return meta


def mark(folder, label):
    folder = Path(folder).resolve()
    state = json.loads((folder / "status.json").read_text(encoding="utf-8"))
    if state["phase"] == "closed" or time.time() - state.get("updated_unix", 0) > 3:
        raise ValueError("Rig status is stale/closed")
    token = uuid.uuid4().hex
    path = folder / "commands" / (token + ".json")
    temp = path.with_suffix(".pending")
    temp.write_text(
        json.dumps(dict(kind="operator_marker", label=label, request_unix=time.time())),
        encoding="utf-8",
    )
    temp.rename(path)
    return dict(request_id=token, label=label, world_id=state["world_id"])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest="cmd", required=True)
    for name in ("supervise", "worker"):
        a = sub.add_parser(name)
        a.add_argument("folder")
        a.add_argument("--seconds", type=float, default=7200)
        if name == "supervise":
            a.add_argument("--seed-config", required=True)
            a.add_argument("--resume-rig")
    a = sub.add_parser("mark")
    a.add_argument("folder")
    a.add_argument("label")
    args = p.parse_args()
    if args.cmd == "supervise":
        result = supervise(args.folder, args.seed_config, args.seconds, args.resume_rig)
    elif args.cmd == "worker":
        worker(args.folder, args.seconds)
        return
    else:
        result = mark(args.folder, args.label)
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
