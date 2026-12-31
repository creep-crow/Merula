# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Owned-process contract tests. Python callback is a test spy, never production."""

import ctypes as C
import threading
import types
import unittest
import sys

import probe_harness

MMCSS = "--mmcss" in sys.argv
if MMCSS:
    sys.argv.remove("--mmcss")
DLL = None
if "--receiver-dll" in sys.argv:
    i = sys.argv.index("--receiver-dll")
    DLL = sys.argv.pop(i + 1)
    sys.argv.pop(i)
module = probe_harness.load_sibling("receiver", "Native-Receiver.py")
Submit = C.CFUNCTYPE(
    C.c_int, C.c_void_p, C.c_uint64, C.c_uint32, C.c_void_p, C.c_size_t
)


class Tests(unittest.TestCase):
    def setUp(self):
        self.actual = []
        self.enter = threading.Event()
        self.release = threading.Event()
        self.release.set()

        def submit(p, seq, count, data, size):
            self.enter.set()
            self.release.wait(2)
            self.actual.append((seq, count, C.string_at(data, size)))
            return 0

        self.spy = Submit(submit)
        pipeline = types.SimpleNamespace(
            handle=1,
            frames=480,
            lib=types.SimpleNamespace(
                dll=types.SimpleNamespace(nsp_pipeline_submit=self.spy)
            ),
        )
        self.rx = module.Receiver(pipeline, mmcss=MMCSS, receiver_dll_path=DLL)

        def cleanup_receiver():
            self.release.set()
            if self.rx.handle:
                self.rx.finish()
            else:
                self.rx.transport.finish()

        self.addCleanup(cleanup_receiver)
        self.rx.start()
        self.writer = probe_harness.RingWriter(self.rx.transport.lib, self.rx.config)
        self.addCleanup(self.writer.close)

    def tearDown(self):
        self.release.set()
        self.writer.close()
        self.rx.finish()

    def send(self, seq, **change):
        header = probe_harness.build_ring_header(seq, **change)
        data = bytes([seq % 251]) * 1952
        return self.writer.send(header, data)

    def until(self, predicate):
        self.assertTrue(probe_harness.wait_until(predicate))

    def test_slot_held_until_submit_returns(self):
        self.release.clear()
        self.assertEqual(self.send(0), 0)
        self.assertTrue(self.enter.wait(2))
        for seq in range(1, 16):
            self.assertEqual(self.send(seq), 0)
        self.assertEqual(self.send(16), -2)
        self.release.set()
        self.until(lambda: self.rx.received == 16)
        for seq in range(16, 48):
            self.assertEqual(self.send(seq), 0)
            self.until(lambda: self.rx.received == seq + 1)
        self.assertEqual(self.actual, [(s, 1, bytes([s]) * 1952) for s in range(48)])

    def test_bad_length_fails_closed(self):
        self.assertEqual(self.send(0, count=2), 0)
        self.until(lambda: bool(self.rx.errors))
        self.assertEqual(self.actual, [])
        self.assertFalse(self.rx.finish()["passed"])

    def test_duplicate_sequence_recovers_as_discontinuity(self):
        self.assertEqual(self.send(0), 0)
        self.until(lambda: self.rx.received == 1)
        self.assertEqual(self.send(0), 0)
        self.until(lambda: self.rx.received == 2)
        self.assertEqual(self.send(1), 0)
        self.until(lambda: self.rx.received == 3)
        self.assertEqual(self.rx.errors, [])
        self.assertEqual([seq for seq, _, _ in self.actual], [0, 0, 1])
        result = self.rx.finish()
        self.assertTrue(result["passed"], result["errors"])
        self.assertEqual(result["errors"], [])
        self.assertEqual(result["discontinuities"], 1)
        self.assertEqual(result["resyncCount"], 1)
        self.assertEqual(result["received"], 3)

    def test_second_stream_fails_closed(self):
        self.assertEqual(self.send(0), 0)
        self.until(lambda: self.rx.received == 1)
        self.assertEqual(self.send(1, block="0x456"), 0)
        self.until(lambda: bool(self.rx.errors))
        self.assertEqual(len(self.actual), 1)

    def test_idle_stop_and_idempotent_finish(self):
        result = self.rx.finish()
        self.assertTrue(result["passed"], result["errors"])
        self.assertTrue(result["threadStopped"])
        self.assertEqual(result["received"], 0)
        self.assertEqual(self.rx.finish(), result)


class StartupTests(unittest.TestCase):
    def setUp(self):
        self.spy = Submit(lambda *args: 0)
        self.pipeline = types.SimpleNamespace(
            handle=1,
            frames=480,
            lib=types.SimpleNamespace(
                dll=types.SimpleNamespace(nsp_pipeline_submit=self.spy)
            ),
        )
        self.rx = module.Receiver(self.pipeline, mmcss=MMCSS, receiver_dll_path=DLL)
        self.addCleanup(self.cleanup)
        if self.rx.start_error is None:
            self.skipTest("Legacy DLL has no startup diagnostic export")

    def cleanup(self):
        if self.rx.handle:
            self.rx.finish()
        else:
            self.rx.transport.finish()

    def test_invalid_arguments_and_success_reset(self):
        self.pipeline.frames = 0
        with self.assertRaisesRegex(RuntimeError, "arguments .*stage=1, Win32=0"):
            self.rx.start()
        self.pipeline.frames = 480
        self.rx.start()
        self.assertEqual(self.rx.start_error(), 0)
        self.assertTrue(self.rx.finish()["passed"])

    def test_missing_mapping(self):
        self.rx.config["name"] += "-missing"
        with self.assertRaisesRegex(
            RuntimeError, "OpenFileMappingW .*stage=2, Win32=2"
        ):
            self.rx.start()

    def test_invalid_ring_header(self):
        import mmap
        import uuid

        name = "Local\\Merula-test-" + uuid.uuid4().hex
        with mmap.mmap(-1, 42156240, tagname=name) as mapping:
            mapping[:16] = bytes(16)
            self.rx.config["name"] = name
            with self.assertRaisesRegex(RuntimeError, "ring header .*stage=5, Win32=0"):
                self.rx.start()

    def test_view_too_small(self):
        import mmap
        import uuid

        name = "Local\\Merula-test-" + uuid.uuid4().hex
        with mmap.mmap(-1, 4096, tagname=name):
            self.rx.config["name"] = name
            with self.assertRaisesRegex(
                RuntimeError, "MapViewOfFile .*stage=4, Win32=[1-9]"
            ):
                self.rx.start()

    def test_missing_event_and_thread_local_error(self):
        self.rx.config["event"] += "-missing"
        with self.assertRaisesRegex(RuntimeError, "OpenEventW .*stage=3, Win32=2"):
            self.rx.start()
        other = []

        def check():
            other.append(self.rx.start_error())

        thread = threading.Thread(target=check)
        thread.start()
        thread.join()
        self.assertEqual(other, [0])
        self.assertEqual(self.rx.start_error(), (3 << 32) | 2)


if __name__ == "__main__":
    unittest.main(verbosity=2)
