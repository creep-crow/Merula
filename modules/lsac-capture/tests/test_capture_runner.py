# Modified by the Merula project, 2026-12-31. See MODIFICATIONS.md.
import ast
import contextlib
import io
import json
from pathlib import Path
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

from lsac_capture import capture_runner, rig_capture, tap_capture
from lsac_capture.rig_session import RECEIVERS, TRACKERS


class FakeLSL:
    def __init__(self, now=100.0):
        self.now = now

    def local_clock(self):
        return self.now


class FakeSession:
    def __init__(self, out, config, labrecorder):
        self.out = Path(out)
        self.out.mkdir(parents=True, exist_ok=True)
        self.config = config
        self.labrecorder = labrecorder
        self.stop = threading.Event()
        self.lsl = FakeLSL()
        self.submitted = []
        self.closed = False

    def submit(self, event, raw=None):
        if self.stop.is_set():
            return False
        self.submitted.append((event, raw))
        return True

    def close(self):
        self.closed = True
        return {"status": "completed", "config": self.config}


class CaptureRunnerTests(unittest.TestCase):
    def test_shared_constants_and_runner_exports(self):
        self.assertIs(rig_capture.LAB, capture_runner.LAB)
        self.assertIs(rig_capture.DEFAULT_AUDIO, capture_runner.DEFAULT_AUDIO)
        self.assertIs(tap_capture.LAB, capture_runner.LAB)
        self.assertEqual(tap_capture.RECEIVER_B, RECEIVERS[1])
        self.assertEqual(tap_capture.TRACKER, TRACKERS["B"])
        self.assertEqual(
            set(capture_runner.DEFAULT_AUDIO.keys()),
            {
                "endpoint_id",
                "rate",
                "channels",
                "container_bits",
                "valid_bits",
                "format",
                "mode",
                "channel_order_verified",
                "normalization",
                "mic_position",
            },
        )
        for name in (
            "LAB",
            "DEFAULT_AUDIO",
            "live_state",
            "streams_ready",
            "playback_outcome",
            "run",
            "main",
        ):
            self.assertTrue(hasattr(rig_capture, name), name)
        for name in ("RECEIVER_B", "TRACKER", "LAB", "run"):
            self.assertTrue(hasattr(tap_capture, name), name)

    def test_rig_capture_keeps_lazy_imports_out_of_module_top_level(self):
        source = Path(rig_capture.__file__).read_text(encoding="utf-8")
        tree = ast.parse(source)
        top_level_names = set()
        for node in tree.body:
            if isinstance(node, ast.ImportFrom):
                for alias in node.names:
                    top_level_names.add(alias.name)
            elif isinstance(node, ast.Import):
                for alias in node.names:
                    top_level_names.add(alias.name)
        for forbidden in ("Session", "capture", "prepare_playback_reference", "play"):
            self.assertNotIn(forbidden, top_level_names)

    def test_load_tap_policy_reads_file_and_handles_missing_default(self):
        policy = capture_runner.load_tap_policy()
        self.assertEqual(policy["schema"], 1)
        self.assertEqual(policy["start_count"], 3)
        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "missing-tap-policy.json"
            fallback = dict(start_count=3, end_count=5)
            loaded = capture_runner.load_tap_policy(
                default=fallback, policy_path=missing
            )
            self.assertEqual(loaded, fallback)
            self.assertIsNot(loaded, fallback)
            with self.assertRaises(FileNotFoundError):
                capture_runner.load_tap_policy(policy_path=missing)

    def test_run_capture_session_readiness_failure_writes_atomic_closed_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out"
            atomic_targets = []
            real_atomic = capture_runner.atomic_json

            def spy_atomic(path, data):
                atomic_targets.append((Path(path).name, dict(data)))
                return real_atomic(path, data)

            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch("lsac_capture.session.replay_check") as replay,
                patch(
                    "lsac_capture.capture_runner.atomic_json", side_effect=spy_atomic
                ),
            ):
                with self.assertRaisesRegex(RuntimeError, "custom readiness timeout"):
                    capture_runner.run_capture_session(
                        out,
                        {"schema": 1},
                        5,
                        start_producers=lambda ctx: (
                            ctx.guard(lambda: ctx.session.stop.wait(5)),
                            ctx.guard(lambda: ctx.session.stop.wait(5)),
                        ),
                        is_ready=lambda session: False,
                        readiness_failure_message=lambda failures: (
                            "custom readiness timeout: " + repr(failures)
                        ),
                        ready_marker="READY_TEST",
                        build_live_status=lambda ctx, started: {"phase": "ready"},
                        get_closed_counts=lambda: {"audio_block": 0},
                        readiness_timeout=0.05,
                        readiness_poll_interval=0.01,
                    )
                replay.assert_not_called()

            result = json.loads((out / "result.json").read_text(encoding="utf-8"))
            status = json.loads((out / "live-status.json").read_text(encoding="utf-8"))
            self.assertEqual(result["status"], "incomplete")
            self.assertIsNone(result["ready_unix"])
            self.assertTrue(
                any("custom readiness timeout" in f for f in result["capture_failures"])
            )
            self.assertEqual(status["phase"], "closed")
            self.assertEqual(
                [name for name, _ in atomic_targets],
                ["result.json", "live-status.json"],
            )

    def test_run_capture_session_producer_failure_stops_session_and_marks_incomplete(
        self,
    ):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out"

            def boom():
                raise ValueError("audio device lost")

            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch("lsac_capture.session.replay_check") as replay,
            ):
                with self.assertRaisesRegex(RuntimeError, "audio device lost"):
                    capture_runner.run_capture_session(
                        out,
                        {"schema": 1},
                        5,
                        start_producers=lambda ctx: (
                            ctx.guard(boom),
                            ctx.guard(lambda: ctx.session.stop.wait(5)),
                        ),
                        is_ready=lambda session: False,
                        readiness_failure_message=lambda failures: (
                            "failed: " + repr(failures)
                        ),
                        ready_marker="READY_TEST",
                        build_live_status=lambda ctx, started: {"phase": "ready"},
                        get_closed_counts=lambda: {"audio_block": 0},
                        readiness_timeout=1.0,
                        readiness_poll_interval=0.01,
                    )
                replay.assert_not_called()

            result = json.loads((out / "result.json").read_text(encoding="utf-8"))
            self.assertEqual(result["status"], "incomplete")
            self.assertTrue(
                any("audio device lost" in f for f in result["capture_failures"])
            )

    def test_run_capture_session_stop_file_and_replay_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out"
            stdout = io.StringIO()
            tick_count = 0

            def start_producers(ctx):
                def audio():
                    ctx.ready.set()
                    ctx.session.stop.wait(5)

                def tracker():
                    ctx.session.stop.wait(5)

                return ctx.guard(audio), ctx.guard(tracker)

            def on_poll_tick(ctx):
                nonlocal tick_count
                tick_count += 1
                (out / "STOP").write_text("stop", encoding="utf-8")
                return False

            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch(
                    "lsac_capture.session.replay_check",
                    return_value={"errors": ["xdf_checksum_mismatch"]},
                ) as replay,
                contextlib.redirect_stdout(stdout),
            ):
                result = capture_runner.run_capture_session(
                    out,
                    {"schema": 1},
                    10,
                    start_producers=start_producers,
                    is_ready=lambda session: True,
                    readiness_failure_message=lambda failures: "not ready",
                    ready_marker="READY_MARKER_OK",
                    build_live_status=lambda ctx, started: {
                        "phase": "ready",
                        "ready_unix": started,
                    },
                    get_closed_counts=lambda: {"audio_block": 10},
                    poll_interval=0.01,
                    readiness_poll_interval=0.01,
                    on_poll_tick=on_poll_tick,
                )

            replay.assert_called_once_with(out)
            self.assertIn("READY_MARKER_OK", stdout.getvalue())
            self.assertEqual(tick_count, 1)
            self.assertEqual(result["status"], "incomplete")
            self.assertEqual(result["replay"], {"errors": ["xdf_checksum_mismatch"]})
            disk_result = json.loads((out / "result.json").read_text(encoding="utf-8"))
            self.assertEqual(disk_result["status"], "incomplete")
            self.assertEqual(
                disk_result["replay"], {"errors": ["xdf_checksum_mismatch"]}
            )
            disk_status = json.loads(
                (out / "live-status.json").read_text(encoding="utf-8")
            )
            self.assertEqual(disk_status["phase"], "closed")

    def test_run_capture_session_joins_playback_and_reports_stuck_threads(self):
        class StuckThread:
            def __init__(self):
                self.join_timeouts = []

            def join(self, timeout=None):
                self.join_timeouts.append(timeout)

            def is_alive(self):
                return True

        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out"
            stuck_audio = StuckThread()
            stuck_tracker = StuckThread()
            stuck_playback = StuckThread()

            def start_producers(ctx):
                ctx.ready.set()
                return stuck_audio, stuck_tracker

            def on_ready(ctx, started):
                ctx.playback_thread = stuck_playback
                (out / "STOP").write_text("stop", encoding="utf-8")

            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch("lsac_capture.session.replay_check", return_value={"errors": []}),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                result = capture_runner.run_capture_session(
                    out,
                    {"schema": 1},
                    5,
                    start_producers=start_producers,
                    is_ready=lambda session: True,
                    readiness_failure_message=lambda failures: "not ready",
                    ready_marker="READY",
                    build_live_status=lambda ctx, started: {"phase": "ready"},
                    get_closed_counts=lambda: {},
                    audio_join_timeout=3,
                    tracker_join_timeout=4,
                    playback_join_timeout=5,
                    producer_not_stopped_message="producer_stuck",
                    on_ready=on_ready,
                )

            self.assertEqual(stuck_audio.join_timeouts, [3])
            self.assertEqual(stuck_tracker.join_timeouts, [4])
            self.assertEqual(stuck_playback.join_timeouts, [5])
            self.assertEqual(result["status"], "incomplete")
            self.assertIn("producer_stuck", result["capture_failures"])
            self.assertIn("playback_not_stopped", result["capture_failures"])

    def test_run_capture_session_starts_deadline_after_on_ready_and_ready_marker(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out"
            clock = [100.0]
            tick_times = []
            ready_printed = False

            def fake_monotonic():
                return clock[0]

            def fake_sleep(dt):
                clock[0] += dt

            def start_producers(ctx):
                ctx.ready.set()
                return (
                    ctx.guard(lambda: ctx.session.stop.wait(5)),
                    ctx.guard(lambda: ctx.session.stop.wait(5)),
                )

            def on_ready(ctx, started):
                # Simulate slow atomic_json / file-lock retry exceeding capture seconds.
                clock[0] += 10.0

            class DelayedStdout(io.StringIO):
                def write(self, s):
                    nonlocal ready_printed
                    if "READY_DELAY_TEST" in s:
                        ready_printed = True
                        clock[0] += 2.0
                    return super().write(s)

            def on_poll_tick(ctx):
                self.assertTrue(ready_printed)
                tick_times.append(clock[0])
                return False

            stdout = DelayedStdout()
            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch("lsac_capture.session.replay_check", return_value={"errors": []}),
                patch(
                    "lsac_capture.capture_runner.time.monotonic",
                    side_effect=fake_monotonic,
                ),
                patch(
                    "lsac_capture.capture_runner.time.sleep",
                    side_effect=fake_sleep,
                ),
                contextlib.redirect_stdout(stdout),
            ):
                result = capture_runner.run_capture_session(
                    out,
                    {"schema": 1},
                    5.0,
                    start_producers=start_producers,
                    is_ready=lambda session: True,
                    readiness_failure_message=lambda failures: "not ready",
                    ready_marker="READY_DELAY_TEST",
                    build_live_status=lambda ctx, started: {"phase": "ready"},
                    get_closed_counts=lambda: {"audio_block": 10},
                    poll_interval=1.0,
                    on_ready=on_ready,
                    on_poll_tick=on_poll_tick,
                )

            self.assertEqual(result["status"], "completed")
            self.assertIn("READY_DELAY_TEST", stdout.getvalue())
            # 100.0 + 10.0 (on_ready) + 2.0 (ready_marker) = 112.0 start, 5.0s window -> 117.0.
            self.assertEqual(tick_times, [112.0, 113.0, 114.0, 115.0, 116.0])
            self.assertEqual(clock[0], 117.0)

    def test_run_capture_session_on_ready_failure_skips_marker_and_marks_incomplete(
        self,
    ):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out"
            stdout = io.StringIO()
            poll_called = False

            def start_producers(ctx):
                ctx.ready.set()
                return (
                    ctx.guard(lambda: ctx.session.stop.wait(5)),
                    ctx.guard(lambda: ctx.session.stop.wait(5)),
                )

            def failing_on_ready(ctx, started):
                raise PermissionError("live-status.json locked")

            def on_poll_tick(ctx):
                nonlocal poll_called
                poll_called = True
                return False

            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch("lsac_capture.session.replay_check") as replay,
                contextlib.redirect_stdout(stdout),
            ):
                with self.assertRaisesRegex(PermissionError, "live-status.json locked"):
                    capture_runner.run_capture_session(
                        out,
                        {"schema": 1},
                        5.0,
                        start_producers=start_producers,
                        is_ready=lambda session: True,
                        readiness_failure_message=lambda failures: "not ready",
                        ready_marker="READY_SHOULD_NOT_PRINT",
                        build_live_status=lambda ctx, started: {"phase": "ready"},
                        get_closed_counts=lambda: {"audio_block": 0},
                        on_ready=failing_on_ready,
                        on_poll_tick=on_poll_tick,
                    )
                replay.assert_not_called()

            self.assertNotIn("READY_SHOULD_NOT_PRINT", stdout.getvalue())
            self.assertFalse(poll_called)
            result = json.loads((out / "result.json").read_text(encoding="utf-8"))
            status = json.loads((out / "live-status.json").read_text(encoding="utf-8"))
            self.assertEqual(result["status"], "incomplete")
            self.assertTrue(
                any("live-status.json locked" in f for f in result["capture_failures"])
            )
            self.assertEqual(status["phase"], "closed")


class TapCaptureLifecycleTests(unittest.TestCase):
    def _make_ready_producers(self, out, stop_after_ready=True):
        def fake_capture(audio_cfg, stop, submit, ready):
            for i in range(10):
                submit({"kind": "audio_block", "index": i})
            ready.set()
            stop.wait(5)

        def fake_supervised(
            tracking_dir,
            dll,
            serials,
            diagnostic,
            stop,
            submit,
            timeout,
            receiver_serials=None,
            reviewed_sha256=None,
        ):
            for i in range(25):
                submit({"kind": "raw_imu", "index": i})
            if stop_after_ready:
                deadline = time.monotonic() + 2
                while (
                    not (out / "live-status.json").exists()
                    and time.monotonic() < deadline
                ):
                    time.sleep(0.01)
                (out / "STOP").write_text("stop", encoding="utf-8")
            stop.wait(5)

        return fake_capture, fake_supervised

    def test_tap_capture_stop_file_uses_atomic_json_exclusively(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "tap-out"
            fake_capture, fake_supervised = self._make_ready_producers(out)
            direct_write_targets = []
            real_write_text = Path.write_text

            def spy_write_text(self, *args, **kwargs):
                direct_write_targets.append(self.name)
                return real_write_text(self, *args, **kwargs)

            stdout = io.StringIO()
            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch(
                    "lsac_capture.session.replay_check",
                    return_value={"errors": [], "checked": True},
                ) as replay,
                patch("lsac_capture.tap_capture.capture", side_effect=fake_capture),
                patch(
                    "lsac_capture.tap_capture.supervised", side_effect=fake_supervised
                ),
                patch.object(Path, "write_text", spy_write_text),
                contextlib.redirect_stdout(stdout),
            ):
                result = tap_capture.run(out, seconds=5)

            replay.assert_called_once_with(out)
            self.assertIn("READY_FOR_USER_TAPS", stdout.getvalue())
            self.assertEqual(result["status"], "completed")
            self.assertEqual(result["replay"], {"errors": [], "checked": True})
            self.assertNotIn("live-status.json", direct_write_targets)
            self.assertNotIn("result.json", direct_write_targets)
            self.assertTrue(
                any(
                    name.startswith("live-status.json.") and name.endswith(".tmp")
                    for name in direct_write_targets
                )
            )
            self.assertTrue(
                any(
                    name.startswith("result.json.") and name.endswith(".tmp")
                    for name in direct_write_targets
                )
            )
            status = json.loads((out / "live-status.json").read_text(encoding="utf-8"))
            self.assertEqual(status["phase"], "closed")
            self.assertEqual(status["counts"], {"audio_block": 10, "raw_imu": 25})

    def test_tap_capture_readiness_failure_marks_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "tap-timeout"
            clock = iter([0.0, 0.0, 16.0])

            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch("lsac_capture.session.replay_check") as replay,
                patch(
                    "lsac_capture.tap_capture.capture",
                    side_effect=lambda cfg, stop, submit, ready: stop.wait(5),
                ),
                patch(
                    "lsac_capture.tap_capture.supervised",
                    side_effect=lambda *a, **k: a[4].wait(5),
                ),
                patch(
                    "lsac_capture.capture_runner.time.monotonic",
                    side_effect=lambda: next(clock, 20.0),
                ),
            ):
                with self.assertRaisesRegex(
                    RuntimeError, "Both live streams not ready"
                ):
                    tap_capture.run(out, seconds=5)
                replay.assert_not_called()

            result = json.loads((out / "result.json").read_text(encoding="utf-8"))
            status = json.loads((out / "live-status.json").read_text(encoding="utf-8"))
            self.assertEqual(result["status"], "incomplete")
            self.assertEqual(status["phase"], "closed")

    def test_tap_capture_producer_failure_stops_and_records_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "tap-fail"

            def failing_capture(cfg, stop, submit, ready):
                raise OSError("WASAPI endpoint disconnected")

            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch("lsac_capture.session.replay_check") as replay,
                patch("lsac_capture.tap_capture.capture", side_effect=failing_capture),
                patch(
                    "lsac_capture.tap_capture.supervised",
                    side_effect=lambda *a, **k: a[4].wait(5),
                ),
            ):
                with self.assertRaisesRegex(
                    RuntimeError, "WASAPI endpoint disconnected"
                ):
                    tap_capture.run(out, seconds=5)
                replay.assert_not_called()

            result = json.loads((out / "result.json").read_text(encoding="utf-8"))
            self.assertEqual(result["status"], "incomplete")
            self.assertTrue(
                any(
                    "WASAPI endpoint disconnected" in f
                    for f in result["capture_failures"]
                )
            )

    def test_tap_capture_replay_error_marks_incomplete_and_persists(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "tap-replay-err"
            fake_capture, fake_supervised = self._make_ready_producers(out)

            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch(
                    "lsac_capture.session.replay_check",
                    return_value={"errors": ["audio_frame_gap"]},
                ),
                patch("lsac_capture.tap_capture.capture", side_effect=fake_capture),
                patch(
                    "lsac_capture.tap_capture.supervised", side_effect=fake_supervised
                ),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                result = tap_capture.run(out, seconds=5)

            self.assertEqual(result["status"], "incomplete")
            self.assertEqual(result["replay"]["errors"], ["audio_frame_gap"])
            disk = json.loads((out / "result.json").read_text(encoding="utf-8"))
            self.assertEqual(disk["status"], "incomplete")
            self.assertEqual(disk["replay"]["errors"], ["audio_frame_gap"])

    def test_tap_capture_on_ready_atomic_json_delay_does_not_shorten_window(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "tap-slow-ready"
            fake_capture, fake_supervised = self._make_ready_producers(
                out, stop_after_ready=False
            )
            clock = [50.0]
            ready_written = False
            poll_writes = []
            real_sleep = time.sleep
            real_atomic = capture_runner.atomic_json

            def fake_monotonic():
                return clock[0]

            def fake_sleep(dt):
                if not ready_written:
                    real_sleep(0.005)
                    return
                clock[0] += dt

            def slow_tap_atomic(path, data):
                nonlocal ready_written
                ready_written = True
                # Exceed requested seconds=1.0 during READY live-status.json write.
                clock[0] += 3.5
                return real_atomic(path, data)

            def spy_runner_atomic(path, data):
                if (
                    Path(path).name == "live-status.json"
                    and data.get("phase") != "closed"
                ):
                    poll_writes.append(clock[0])
                return real_atomic(path, data)

            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch(
                    "lsac_capture.session.replay_check",
                    return_value={"errors": []},
                ),
                patch("lsac_capture.tap_capture.capture", side_effect=fake_capture),
                patch(
                    "lsac_capture.tap_capture.supervised", side_effect=fake_supervised
                ),
                patch(
                    "lsac_capture.tap_capture.atomic_json",
                    side_effect=slow_tap_atomic,
                ),
                patch(
                    "lsac_capture.capture_runner.atomic_json",
                    side_effect=spy_runner_atomic,
                ),
                patch(
                    "lsac_capture.capture_runner.time.monotonic",
                    side_effect=fake_monotonic,
                ),
                patch(
                    "lsac_capture.capture_runner.time.sleep",
                    side_effect=fake_sleep,
                ),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                result = tap_capture.run(out, seconds=1.0)

            self.assertEqual(result["status"], "completed")
            # 50.0 + 3.5 (on_ready) = 53.5 start; 1.0s capture at 0.25s poll -> 4 ticks.
            self.assertEqual(poll_writes, [53.5, 53.75, 54.0, 54.25])
            self.assertEqual(clock[0], 54.5)


class RigCaptureLifecycleTests(unittest.TestCase):
    def test_rig_capture_delegates_lifecycle_and_handles_stop_and_replay_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            rig_dir = Path(tmp) / "rig"
            rig_dir.mkdir()
            out = Path(tmp) / "capture-out"
            b_serial = TRACKERS["B"]
            (rig_dir / "rig.json").write_text(
                json.dumps(
                    {
                        "world_id": "world-123",
                        "receiver_serials": RECEIVERS,
                    }
                ),
                encoding="utf-8",
            )
            (rig_dir / "status.json").write_text(
                json.dumps(
                    {
                        "phase": "both_pose_streaming_unvalidated",
                        "world_id": "world-123",
                        "updated_unix": time.time(),
                        "updated_lsl": 100.0,
                        "trackers": {
                            b_serial: {
                                "last_pose": {"valid": True, "arrival_lsl": 99.9}
                            }
                        },
                    }
                ),
                encoding="utf-8",
            )
            events_path = rig_dir / "events.jsonl"
            events_path.write_text("", encoding="utf-8")

            def fake_capture(audio_cfg, stop, submit, ready):
                for i in range(10):
                    submit({"kind": "audio_block", "index": i})
                # Append fresh B events to rig spool after EventTail starts at end.
                lines = [
                    json.dumps(
                        {
                            "kind": "raw_imu",
                            "serial": b_serial,
                            "arrival_lsl": 99.95,
                        }
                    )
                    for _ in range(20)
                ] + [
                    json.dumps(
                        {
                            "kind": "pose",
                            "serial": b_serial,
                            "valid": True,
                            "arrival_lsl": 99.95,
                        }
                    )
                    for _ in range(10)
                ]
                with events_path.open("a", encoding="utf-8") as handle:
                    handle.write("\n".join(lines) + "\n")
                ready.set()
                deadline = time.monotonic() + 2
                while (
                    not (out / "live-status.json").exists()
                    and time.monotonic() < deadline
                ):
                    time.sleep(0.01)
                (out / "STOP").write_text("stop", encoding="utf-8")
                stop.wait(5)

            stdout = io.StringIO()
            with (
                patch("lsac_capture.session.Session", FakeSession),
                patch(
                    "lsac_capture.session.replay_check",
                    return_value={"errors": ["stale_index"]},
                ),
                patch("lsac_capture.windows.capture", side_effect=fake_capture),
                contextlib.redirect_stdout(stdout),
            ):
                result = rig_capture.run(rig_dir, out, seconds=5)

            self.assertIn("READY_FOR_USER_ACTION", stdout.getvalue())
            self.assertEqual(result["world_id"], "world-123")
            self.assertEqual(result["status"], "incomplete")
            self.assertEqual(result["replay"], {"errors": ["stale_index"]})
            disk = json.loads((out / "result.json").read_text(encoding="utf-8"))
            self.assertEqual(disk["status"], "incomplete")
            status = json.loads((out / "live-status.json").read_text(encoding="utf-8"))
            self.assertEqual(status["phase"], "closed")


if __name__ == "__main__":
    unittest.main()
