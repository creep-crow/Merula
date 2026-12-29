import json
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest
from unittest.mock import Mock, patch

from lsac_capture import _survive_runtime as runtime
from lsac_capture import rig_session, tracker_worker


class SurviveRuntimeTests(unittest.TestCase):
    def test_rig_session_reexports_atomic_json_and_event_tail(self):
        self.assertIs(rig_session.atomic_json, runtime.atomic_json)
        self.assertIs(rig_session.EventTail, runtime.EventTail)

    def test_register_dll_directories_registers_dll_parent_and_toolchain(self):
        handles = [object(), object()]
        with patch.object(
            runtime.os, "add_dll_directory", side_effect=handles, create=True
        ) as add_dir:
            returned = runtime.register_dll_directories(
                Path("/tmp/custom/libsurvive.dll")
            )
        self.assertEqual(returned, handles)
        self.assertEqual(
            [call.args[0] for call in add_dir.call_args_list],
            [str(Path("/tmp/custom")), str(runtime.TOOLCHAIN_BIN)],
        )

    def test_run_worker_guarded_teardown_on_writer_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            # Pre-create spool so exclusive "x" open fails immediately in writer.
            (folder / "events.jsonl").write_text("", encoding="utf-8")
            writer_errors = []
            closed = []
            overflowed = []

            def run_tracker(submit, stop):
                self.assertTrue(stop.wait(timeout=2))
                # Fill the bounded queue after the writer thread has already exited.
                self.assertTrue(submit(dict(kind="a")))
                self.assertFalse(submit(dict(kind="b")))

            runtime.run_worker(
                folder,
                run_tracker,
                queue_size=1,
                watch_interval=0.01,
                on_overflow=lambda: overflowed.append(True),
                on_writer_error=writer_errors.append,
                on_close=lambda: closed.append(True),
            )

            self.assertEqual(len(writer_errors), 1)
            self.assertIsInstance(writer_errors[0], FileExistsError)
            self.assertEqual(overflowed, [True])
            self.assertEqual(closed, [True])

    def test_run_worker_filters_events_and_runs_hooks(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            seen = []
            after_seen = []
            tracker_submitted = threading.Event()

            def on_event(event, stop):
                seen.append(event["kind"])
                return event["kind"] != "skip"

            def after_event(event, stop):
                after_seen.append(event["kind"])

            def on_watch_tick(submit, stop):
                if tracker_submitted.is_set():
                    submit(dict(kind="from_watch"))
                    stop.set()

            def run_tracker(submit, stop):
                submit(dict(kind="keep"))
                submit(dict(kind="skip"))
                tracker_submitted.set()
                self.assertTrue(stop.wait(timeout=2))

            runtime.run_worker(
                folder,
                run_tracker,
                watch_interval=0.01,
                on_event=on_event,
                after_event=after_event,
                on_watch_tick=on_watch_tick,
            )

            lines = [
                json.loads(line)
                for line in (folder / "events.jsonl")
                .read_text(encoding="utf-8")
                .splitlines()
            ]
            self.assertEqual([item["kind"] for item in lines], ["keep", "from_watch"])
            self.assertEqual(seen, ["keep", "skip", "from_watch"])
            self.assertEqual(after_seen, ["keep", "skip", "from_watch"])

    def test_run_supervised_worker_enforces_grace_window_and_terminates(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            child = Mock()
            child.pid = 4321
            child.returncode = None
            terminated = [False]

            def poll():
                return -15 if terminated[0] else None

            def terminate():
                terminated[0] = True
                child.returncode = -15

            child.poll.side_effect = poll
            child.terminate.side_effect = terminate
            child.wait.return_value = -15

            started = []
            finished = []
            # start=0.0, loop1=1.0 (triggers STOP at 1.0), loop2=3.5 (within 3s grace),
            # loop3=4.5 (exceeds 3s grace -> terminate).
            monotonic_values = iter([0.0, 1.0, 3.5, 4.5, 4.6])

            with (
                patch.object(runtime.subprocess, "Popen", return_value=child) as popen,
                patch.object(runtime.time, "monotonic", side_effect=monotonic_values),
                patch.object(runtime.time, "sleep"),
            ):
                exit_info = runtime.run_supervised_worker(
                    folder,
                    ["python", "-m", "dummy"],
                    seconds=1.0,
                    grace_seconds=3.0,
                    poll_interval=0.05,
                    stop_text="stop test",
                    on_start=lambda pid, ts: started.append((pid, ts)),
                    on_finish=finished.append,
                )

            self.assertEqual(popen.call_args.kwargs["creationflags"], 0x08000000)
            self.assertEqual(popen.call_args.kwargs["stderr"], subprocess.STDOUT)
            self.assertEqual((folder / "STOP").read_text(encoding="utf-8"), "stop test")
            child.terminate.assert_called_once()
            child.wait.assert_called_once_with(timeout=5)
            self.assertTrue(exit_info["forced_termination"])
            self.assertEqual(exit_info["exit_code"], -15)
            self.assertEqual(exit_info["worker_pid"], 4321)
            self.assertEqual(len(started), 1)
            self.assertEqual(started[0][0], 4321)
            self.assertEqual(finished, [exit_info])

    def test_tracker_worker_supervised_drains_binary_utf8_spool(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "session"
            spool = folder / "tracker-events.jsonl"
            payload = (
                json.dumps(
                    dict(kind="marker", label="屏幕校准"), ensure_ascii=False
                ).encode("utf-8")
                + b"\n"
            )
            split_at = len(payload) - 5  # splits inside a multi-byte UTF-8 sequence
            poll_step = [0]
            child = Mock()
            child.pid = 9876
            child.returncode = None

            def poll():
                poll_step[0] += 1
                if poll_step[0] == 1:
                    spool.write_bytes(payload[:split_at])
                    return None
                if poll_step[0] == 2:
                    with spool.open("ab") as target:
                        target.write(payload[split_at:])
                    return None
                child.returncode = 0
                return 0

            child.poll.side_effect = poll
            received = []
            stop = threading.Event()

            with (
                patch.object(runtime.subprocess, "Popen", return_value=child),
                patch.object(runtime.time, "sleep"),
            ):
                result = tracker_worker.supervised(
                    folder,
                    Path(tmp) / "libsurvive.dll",
                    ["LHR-1"],
                    diagnostic=True,
                    stop=stop,
                    submit=lambda event, raw: received.append((event, raw)),
                    seconds=10.0,
                )

            self.assertEqual(received, [(dict(kind="marker", label="屏幕校准"), None)])
            self.assertEqual(result["exit_code"], 0)
            self.assertFalse(result["forced_termination"])
            saved = json.loads(
                (folder / "supervisor-result.json").read_text(encoding="utf-8")
            )
            self.assertEqual(saved, result)

    def test_tracker_worker_supervised_raises_on_nonzero_exit(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "session-fail"
            child = Mock()
            child.pid = 5555
            child.returncode = 2
            child.poll.return_value = 2
            stop = threading.Event()

            with (
                patch.object(runtime.subprocess, "Popen", return_value=child),
                patch.object(runtime.time, "sleep"),
            ):
                with self.assertRaisesRegex(
                    RuntimeError, "libsurvive worker incomplete"
                ):
                    tracker_worker.supervised(
                        folder,
                        Path(tmp) / "libsurvive.dll",
                        ["LHR-1"],
                        diagnostic=False,
                        stop=stop,
                        submit=lambda event, raw: None,
                        seconds=5.0,
                    )

            saved = json.loads(
                (folder / "supervisor-result.json").read_text(encoding="utf-8")
            )
            self.assertEqual(saved["exit_code"], 2)
            self.assertFalse(saved["forced_termination"])


if __name__ == "__main__":
    unittest.main()
