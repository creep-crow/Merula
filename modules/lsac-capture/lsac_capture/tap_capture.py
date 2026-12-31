# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Short simultaneous H3-VR PCM24 + receiver-B raw IMU timestamp recording.

No excitation playback, pairing, receiver A or HMD initialization. User taps
only after READY. Raw native spool and unsmoothed device timestamps retained.
"""

import json
from pathlib import Path
import sys
import time

from .capture_runner import (
    DEFAULT_AUDIO,
    LAB,
    load_tap_policy,
    run_capture_session,
)
from .receiver_session import DLL, DLL_SHA
from .rig_session import RECEIVERS, TRACKERS, atomic_json
from .tracker_worker import supervised
from .windows import capture

RECEIVER_B = RECEIVERS[1]
TRACKER = TRACKERS["B"]


def run(out, seconds=150):
    out = Path(out)
    policy = load_tap_policy(default=dict(start_count=3, end_count=5))
    config = dict(
        schema=1,
        capture_purpose="audio_raw_imu_time_alignment",
        tracking=dict(serials=[TRACKER], receiver_serial=RECEIVER_B, pairing=False),
        audio=dict(DEFAULT_AUDIO),
        tapping_plan=dict(
            start_count=policy["start_count"],
            end_count=policy["end_count"],
            minimum_group_separation_seconds=20,
            policy=policy,
        ),
        note="Raw channel order retained; no pose-timing/absolute acoustic calibration asserted",
    )
    counters = {"audio_block": 0, "raw_imu": 0}
    phase = "READY_FOR_USER_TAPS"

    def start_producers(ctx):
        def submit(event, raw=None):
            kind = event["kind"]
            if kind in counters:
                counters[kind] += 1
            return ctx.session.submit(event, raw)

        audio = ctx.guard(
            lambda: capture(config["audio"], ctx.session.stop, submit, ctx.ready)
        )
        tracker = ctx.guard(
            lambda: supervised(
                out / "tracking",
                DLL,
                [TRACKER],
                True,
                ctx.session.stop,
                submit,
                seconds + 20,
                receiver_serials=[RECEIVER_B],
                reviewed_sha256=DLL_SHA,
            )
        )
        return audio, tracker

    def on_ready(ctx, started):
        atomic_json(
            out / "live-status.json",
            dict(
                phase=phase,
                ready_unix=started,
                counts=dict(counters),
                target_tracker=TRACKER,
                receiver=RECEIVER_B,
                duration_seconds=seconds,
            ),
        )

    def build_live_status(ctx, started):
        return dict(
            phase=phase,
            ready_unix=started,
            counts=dict(counters),
            elapsed_seconds=time.time() - started,
            target_tracker=TRACKER,
            receiver=RECEIVER_B,
        )

    result = run_capture_session(
        out,
        config,
        seconds,
        start_producers=start_producers,
        is_ready=lambda session: (
            counters["audio_block"] >= 10 and counters["raw_imu"] >= 25
        ),
        readiness_failure_message=lambda failures: (
            "Both live streams not ready: " + str(counters) + str(failures)
        ),
        ready_marker="READY_FOR_USER_TAPS",
        build_live_status=build_live_status,
        get_closed_counts=lambda: counters,
        poll_interval=0.25,
        audio_join_timeout=8,
        tracker_join_timeout=10,
        producer_not_stopped_message="Producer did not stop",
        on_ready=on_ready,
        labrecorder=LAB,
    )
    print(json.dumps(result, indent=2), flush=True)
    return result


if __name__ == "__main__":
    run(sys.argv[1], float(sys.argv[2]) if len(sys.argv) > 2 else 150)
