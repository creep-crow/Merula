# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Native libsurvive isolation: callbacks -> bounded queue -> spool writer.

Parent supervises only this child; native startup/close cannot hang the audio
process indefinitely. The spool retains raw arrival timestamps before LSL.
"""

import json
import os
from pathlib import Path
import sys

from ._survive_runtime import (
    EventTail,
    atomic_json,
    register_dll_directories,
    run_supervised_worker,
    run_worker,
)


def worker(
    folder, dll, serials, diagnostic, receiver_serials=None, reviewed_sha256=None
):
    import pylsl
    from .tracking import Tracker

    folder = Path(folder).resolve()
    os.chdir(folder)
    _directory_handles = register_dll_directories(dll) if reviewed_sha256 else []
    dropped = [0]

    def on_overflow():
        dropped[0] += 1

    def run_tracker(submit, stop):
        Tracker(
            dll,
            "./libsurvive-config.json",
            serials,
            submit,
            pylsl.local_clock,
            diagnostic=diagnostic,
            receiver_serials=receiver_serials,
            reviewed_sha256=reviewed_sha256,
        ).run(stop)

    run_worker(
        folder,
        run_tracker,
        spool_name="tracker-events.jsonl",
        queue_size=4096,
        writer_name="tracker-spool",
        writer_join_timeout=3,
        watch_interval=0.02,
        seconds=None,
        on_overflow=on_overflow,
        on_close=lambda: atomic_json(
            folder / "worker-result.json", dict(dropped=dropped[0])
        ),
    )


def supervised(
    folder,
    dll,
    serials,
    diagnostic,
    stop,
    submit,
    seconds,
    receiver_serials=None,
    reviewed_sha256=None,
):
    folder = Path(folder).resolve()
    folder.mkdir(parents=True, exist_ok=False)
    settings = folder / "worker-config.json"
    settings.write_text(
        json.dumps(
            dict(
                folder=str(folder),
                dll=str(Path(dll).resolve()),
                serials=serials,
                diagnostic=diagnostic,
                receiver_serials=receiver_serials,
                reviewed_sha256=reviewed_sha256,
            )
        ),
        encoding="utf-8",
    )
    tail = EventTail(folder / "tracker-events.jsonl")
    result = {}

    def drain():
        for event in tail.read():
            submit(event, None)

    def on_finish(exit_info):
        result.update(
            child_pid=exit_info["worker_pid"],
            exit_code=exit_info["exit_code"],
            forced_termination=exit_info["forced_termination"],
            pairing_enabled=False,
            diagnostic=diagnostic,
        )
        atomic_json(folder / "supervisor-result.json", result)

    run_supervised_worker(
        folder,
        [sys.executable, "-m", "lsac_capture.tracker_worker", str(settings)],
        seconds,
        grace_seconds=3,
        poll_interval=0.02,
        stop_event=stop,
        stop_text="stop only this session worker",
        on_poll=drain,
        on_finish=on_finish,
    )
    if result["forced_termination"] or result["exit_code"]:
        raise RuntimeError(
            "libsurvive worker incomplete; native logs/raw spool retained: "
            + str(folder)
        )
    return result


if __name__ == "__main__":
    settings = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    worker(**settings)
