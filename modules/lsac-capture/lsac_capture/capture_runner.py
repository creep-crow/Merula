# Modified by the Merula project, 2026-12-31. See MODIFICATIONS.md.
"""Shared H3-VR hardware defaults and capture session lifecycle orchestration."""

import json
from pathlib import Path
import threading
import time

from .rig_session import ROOT, atomic_json

LAB = (
    ROOT
    / "work/lsac-binaries/LabRecorder-1.18.0/LabRecorder-1.18.0-Win_amd64/LabRecorderCLI.exe"
)
DEFAULT_AUDIO = dict(
    endpoint_id="{0.0.1.00000000}.{324d001e-318b-4f8c-b208-5cc6a9324821}",
    rate=48000,
    channels=4,
    container_bits=24,
    valid_bits=24,
    format="PCM",
    mode="exclusive",
    channel_order_verified=False,
    normalization="unverified",
    mic_position="unchanged_not_read",
)
TAP_POLICY_PATH = Path(__file__).resolve().parents[1] / "tap-policy.json"


def load_tap_policy(default=None, policy_path=None):
    """Load tap-policy.json, falling back to a copy of default when absent."""
    path = Path(policy_path) if policy_path is not None else TAP_POLICY_PATH
    if path.exists():
        return json.loads(path.read_text(encoding="utf-8"))
    if default is not None:
        return dict(default)
    return json.loads(path.read_text(encoding="utf-8"))


def start_guarded_thread(fn, stop_event, failures):
    """Run fn on a thread, recording any exception and signaling stop_event."""

    def target():
        try:
            fn()
        except BaseException as exc:
            failures.append(repr(exc))
            stop_event.set()

    thread = threading.Thread(target=target)
    thread.start()
    return thread


class CaptureContext:
    """Mutable session context shared between capture_runner and runner hooks."""

    def __init__(self, out, session, ready, failures):
        self.out = Path(out)
        self.session = session
        self.ready = ready
        self.failures = failures
        self.playback_thread = None

    def guard(self, fn):
        return start_guarded_thread(fn, self.session.stop, self.failures)


def run_capture_session(
    out,
    config,
    seconds,
    *,
    start_producers,
    is_ready,
    readiness_failure_message,
    ready_marker,
    build_live_status,
    get_closed_counts,
    poll_interval=0.2,
    readiness_timeout=15.0,
    readiness_poll_interval=0.05,
    audio_join_timeout=8,
    tracker_join_timeout=8,
    playback_join_timeout=8,
    producer_not_stopped_message="producer_not_stopped",
    on_ready=None,
    on_poll_tick=None,
    on_shutdown=None,
    finalize_result=None,
    labrecorder=None,
):
    """Run the shared Session lifecycle, readiness check, polling, shutdown, and replay."""
    from .session import Session, replay_check

    out = Path(out)
    session = Session(out, config, LAB if labrecorder is None else labrecorder)
    ready = threading.Event()
    failures = []
    ctx = CaptureContext(out, session, ready, failures)
    audio = None
    tracker = None
    started = None
    try:
        audio, tracker = start_producers(ctx)
        deadline = time.monotonic() + readiness_timeout
        while not session.stop.is_set() and time.monotonic() < deadline:
            if ready.is_set() and is_ready(session):
                break
            time.sleep(readiness_poll_interval)
        else:
            raise RuntimeError(readiness_failure_message(failures))
        started = time.time()
        deadline = time.monotonic() + seconds
        if on_ready is not None:
            on_ready(ctx, started)
        print(ready_marker, flush=True)
        while (
            not session.stop.is_set()
            and time.monotonic() < deadline
            and not (out / "STOP").exists()
        ):
            atomic_json(out / "live-status.json", build_live_status(ctx, started))
            if on_poll_tick is not None and on_poll_tick(ctx):
                break
            time.sleep(poll_interval)
    except BaseException as exc:
        failures.append(repr(exc))
        raise
    finally:
        if on_shutdown is not None:
            on_shutdown()
        session.stop.set()
        if audio is not None:
            audio.join(timeout=audio_join_timeout)
        if tracker is not None:
            tracker.join(timeout=tracker_join_timeout)
        if ctx.playback_thread is not None:
            ctx.playback_thread.join(timeout=playback_join_timeout)
        if (audio is not None and audio.is_alive()) or (
            tracker is not None and tracker.is_alive()
        ):
            failures.append(producer_not_stopped_message)
        if ctx.playback_thread is not None and ctx.playback_thread.is_alive():
            failures.append("playback_not_stopped")
        result = session.close()
        result.update(capture_failures=failures, ready_unix=started)
        if finalize_result is not None:
            finalize_result(result, failures)
        if failures:
            result["status"] = "incomplete"
        atomic_json(out / "result.json", result)
        atomic_json(
            out / "live-status.json",
            dict(phase="closed", counts=dict(get_closed_counts()), failures=failures),
        )
    result["replay"] = replay_check(out)
    if result["replay"]["errors"]:
        result["status"] = "incomplete"
    atomic_json(out / "result.json", result)
    return result
