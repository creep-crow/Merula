"""Shared internal runtime helpers for isolated libsurvive workers and supervisors."""

import json
import os
from pathlib import Path
import queue
import subprocess
import threading
import time
import uuid

ROOT = Path(__file__).resolve().parents[3]
TOOLCHAIN_BIN = ROOT / "work/lsac-toolchain/llvm-mingw-20261006-ucrt-x86_64/bin"


def register_dll_directories(dll_path):
    """Register the libsurvive DLL directory and pinned MinGW runtime directory."""
    return [
        os.add_dll_directory(str(Path(dll_path).parent)),
        os.add_dll_directory(str(TOOLCHAIN_BIN)),
    ]


def atomic_json(path, data):
    path = Path(path)
    temp = path.with_name(path.name + "." + uuid.uuid4().hex + ".tmp")
    temp.write_text(json.dumps(data, indent=2, allow_nan=False), encoding="utf-8")
    # Windows readers/antivirus can briefly deny replacement of an open file.
    # Keep acquisition independent of that short telemetry contention.
    deadline = time.monotonic() + 1
    while True:
        try:
            temp.replace(path)
            return
        except PermissionError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.01)


class EventTail:
    """Binary cursor preserves UTF-8 and partial JSON lines across writes."""

    def __init__(self, path, at_end=False):
        self.path = Path(path)
        self.offset = self.path.stat().st_size if at_end and self.path.exists() else 0
        self.partial = b""

    def read(self):
        if not self.path.exists():
            return []
        with self.path.open("rb") as source:
            source.seek(self.offset)
            data = source.read()
            self.offset = source.tell()
        lines = (self.partial + data).split(b"\n")
        self.partial = lines.pop()
        return [json.loads(line) for line in lines if line.strip()]


def run_worker(
    folder,
    run_tracker,
    *,
    spool_name="events.jsonl",
    queue_size=8192,
    writer_name=None,
    writer_join_timeout=3,
    watch_interval=0.1,
    seconds=None,
    on_overflow=None,
    on_event=None,
    after_event=None,
    on_writer_error=None,
    on_watch_tick=None,
    on_before_run=None,
    on_run_error=None,
    on_close=None,
):
    """Run one isolated libsurvive worker with bounded spooling and STOP watching."""
    folder = Path(folder)
    stop = threading.Event()
    pending = queue.Queue(queue_size)
    start = time.monotonic()

    def submit(event, raw=None):
        try:
            pending.put_nowait(event)
            return True
        except queue.Full:
            if on_overflow is not None:
                on_overflow()
            stop.set()
            return False

    def write():
        try:
            with (folder / spool_name).open(
                "x", encoding="utf-8", buffering=1
            ) as target:
                while True:
                    event = pending.get()
                    if event is None:
                        break
                    should_write = True
                    if on_event is not None:
                        result = on_event(event, stop)
                        if result is False:
                            should_write = False
                    if should_write:
                        target.write(json.dumps(event, allow_nan=False) + "\n")
                    if after_event is not None:
                        after_event(event, stop)
        except BaseException as exc:
            if on_writer_error is not None:
                on_writer_error(exc)
            stop.set()

    writer = threading.Thread(target=write, name=writer_name)
    writer.start()

    def watch():
        while not stop.is_set():
            if (folder / "STOP").exists() or (
                seconds is not None and time.monotonic() - start >= seconds
            ):
                stop.set()
                break
            if on_watch_tick is not None:
                on_watch_tick(submit, stop)
                if stop.is_set():
                    break
            stop.wait(watch_interval)

    threading.Thread(target=watch, daemon=True).start()
    if on_before_run is not None:
        on_before_run()
    try:
        run_tracker(submit, stop)
    except BaseException as exc:
        if on_run_error is not None:
            on_run_error(exc)
        raise
    finally:
        stop.set()
        if writer.is_alive():
            try:
                pending.put(None, timeout=2)
            except queue.Full:
                pass
        writer.join(timeout=writer_join_timeout)
        if on_close is not None:
            on_close()


def run_supervised_worker(
    folder,
    command,
    seconds,
    *,
    grace_seconds,
    poll_interval=0.1,
    stop_event=None,
    stop_text=None,
    on_start=None,
    on_poll=None,
    on_finish=None,
):
    """Supervise a child worker process with STOP signaling and grace-window termination."""
    folder = Path(folder)
    stop_file = folder / "STOP"
    forced_termination = False
    started_unix = time.time()
    with (folder / "native.log").open("w", encoding="utf-8") as log:
        child = subprocess.Popen(
            command,
            stdout=log,
            stderr=subprocess.STDOUT,
            creationflags=0x08000000,
        )
        if on_start is not None:
            on_start(child.pid, started_unix)
        start = time.monotonic()
        stop_at = None
        try:
            while child.poll() is None:
                if on_poll is not None:
                    on_poll()
                now = time.monotonic()
                should_stop = (
                    stop_file.exists()
                    or (stop_event is not None and stop_event.is_set())
                    or now - start >= seconds
                )
                if should_stop:
                    if stop_at is None:
                        if stop_text is not None:
                            stop_file.write_text(stop_text, encoding="utf-8")
                        else:
                            stop_file.touch()
                        stop_at = now
                    elif now - stop_at > grace_seconds:
                        child.terminate()
                        child.wait(timeout=5)
                        forced_termination = True
                        break
                time.sleep(poll_interval)
            if on_poll is not None:
                on_poll()
        finally:
            if child.poll() is None:
                child.terminate()
                child.wait(timeout=5)
                forced_termination = True
            exit_info = dict(
                worker_pid=child.pid,
                exit_code=child.returncode,
                forced_termination=forced_termination,
                started_unix=started_unix,
                ended_unix=time.time(),
            )
            if on_finish is not None:
                on_finish(exit_info)
    return exit_info
