"""Synthetic marker arithmetic only. These cases do not measure hardware."""

from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path
import unittest

SPEC = spec_from_file_location(
    "phase2_motion", Path(__file__).with_name("Check-Phase2Motion.py")
)
assert SPEC and SPEC.loader
motion = module_from_spec(SPEC)
SPEC.loader.exec_module(motion)


class Phase2MotionTests(unittest.TestCase):
    wasapi = "1,wasapi-exclusive,400,48000,128,96000,1000,2439"
    asio = "1,asio,400,44100,64,48000,500,980"

    def report(self, *lines):
        header = ",".join(motion.FIELDS)
        return motion.analyze(
            ("\ufeff" + "\r\n".join([header, *lines]) + "\r\n").encode()
        )

    def test_common_capture_clock_and_strict_limit(self):
        report = self.report(self.wasapi, self.asio)
        self.assertEqual(report["timing"], "WITHIN BUDGET")
        self.assertEqual(report["trials"][1]["latency_ms"], 10)
        report = self.report(self.wasapi.replace("2439", "2440"), self.asio)
        self.assertEqual(report["timing"], "BLOCKED")
        self.assertEqual(report["late_target_trials"], 1)
        self.assertEqual(report["trials"][0]["latency_ms"], 15)

    def test_missing_markers_and_other_device_setups_remain_visible(self):
        self.assertEqual(self.report()["timing"], "NOT READY")
        for other in (
            self.wasapi.replace(",128,", ",256,"),
            self.wasapi.replace(",400,", ",200,"),
        ):
            report = self.report(other, self.asio)
            self.assertFalse(report["trials"][0]["target"])
            self.assertEqual(report["missing_target_backends"], ["wasapi-exclusive"])
        report = self.report(self.wasapi, self.asio, "2,asio,400,44100,64,48000,10,")
        self.assertEqual(report["timing"], "NOT READY")
        self.assertEqual(report["incomplete_target_trials"], 1)
        self.assertEqual(len(report["trials"]), 3)

    def test_reject_malformed_duplicate_and_backwards_markers(self):
        for line in (
            self.asio,
            self.wasapi.replace("2439", "999"),
            self.wasapi.replace("1000", "NaN"),
            self.wasapi + ",extra",
        ):
            with self.subTest(line=line), self.assertRaises(ValueError):
                self.report(self.asio, line)

    def test_one_late_take_survives_averaging_and_missing_data(self):
        lines = [f"{n},asio,400,48000,64,48000,0,480" for n in range(99)]
        report = self.report(*lines, "99,asio,400,48000,64,48000,0,960")
        self.assertEqual(report["timing"], "BLOCKED")
        self.assertEqual(report["groups"][0]["p99_ms"], 10)
        self.assertEqual(report["groups"][0]["max_ms"], 20)
        self.assertEqual(report["missing_target_backends"], ["wasapi-exclusive"])
