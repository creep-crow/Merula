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

    def wasapi_trials(
        self, count, *, capture_hz=96000, motion_frame=1000, response_frame=2439
    ):
        return [
            f"{n},wasapi-exclusive,400,48000,128,{capture_hz},{motion_frame},{response_frame}"
            for n in range(1, count + 1)
        ]

    def asio_trials(
        self, count, *, capture_hz=48000, motion_frame=500, response_frame=980
    ):
        return [
            f"{n},asio,400,44100,64,{capture_hz},{motion_frame},{response_frame}"
            for n in range(1, count + 1)
        ]

    def test_common_capture_clock_and_strict_limit(self):
        report = self.report(
            *self.wasapi_trials(motion.MIN_TARGET_TRIALS),
            *self.asio_trials(motion.MIN_TARGET_TRIALS),
        )
        self.assertEqual(report["timing"], "WITHIN BUDGET")
        self.assertEqual(report["min_capture_hz"], motion.MIN_CAPTURE_HZ)
        self.assertEqual(report["min_target_trials"], motion.MIN_TARGET_TRIALS)
        self.assertEqual(report["missing_target_backends"], [])
        self.assertEqual(report["insufficient_target_backends"], [])
        self.assertEqual(report["trials"][motion.MIN_TARGET_TRIALS]["latency_ms"], 10)
        report = self.report(self.wasapi.replace("2439", "2440"), self.asio)
        self.assertEqual(report["timing"], "BLOCKED")
        self.assertEqual(report["late_target_trials"], 1)
        self.assertEqual(report["trials"][0]["latency_ms"], 15)

    def test_capture_rate_minimum_and_boundary(self):
        for low_hz in (1, 67, 100, 999):
            for line in (
                f"1,wasapi-exclusive,400,48000,128,{low_hz},0,1",
                f"1,asio,400,48000,64,{low_hz},0,1",
            ):
                with (
                    self.subTest(capture_hz=low_hz, line=line),
                    self.assertRaises(ValueError),
                ):
                    self.report(line)
        report = self.report(
            *self.wasapi_trials(
                motion.MIN_TARGET_TRIALS,
                capture_hz=motion.MIN_CAPTURE_HZ,
                motion_frame=10,
                response_frame=24,
            ),
            *self.asio_trials(
                motion.MIN_TARGET_TRIALS,
                capture_hz=motion.MIN_CAPTURE_HZ,
                motion_frame=10,
                response_frame=20,
            ),
        )
        self.assertEqual(report["timing"], "WITHIN BUDGET")
        self.assertEqual(report["trials"][0]["latency_ms"], 14)
        self.assertEqual(report["trials"][motion.MIN_TARGET_TRIALS]["latency_ms"], 10)

    def test_low_rate_non_target_diagnostic_rows_are_retained(self):
        low_rate_wasapi_diag = "diag-1,wasapi-exclusive,400,48000,256,500,10,16"
        low_rate_imu_diag = "diag-2,asio,200,48000,64,500,10,15"
        report = self.report(
            *self.wasapi_trials(motion.MIN_TARGET_TRIALS),
            *self.asio_trials(motion.MIN_TARGET_TRIALS),
            low_rate_wasapi_diag,
            low_rate_imu_diag,
        )
        self.assertEqual(report["timing"], "WITHIN BUDGET")
        diag_trials = [trial for trial in report["trials"] if not trial["target"]]
        self.assertEqual(len(diag_trials), 2)
        self.assertEqual(diag_trials[0]["latency_ms"], 12)
        self.assertEqual(diag_trials[1]["latency_ms"], 10)
        diag_groups = [
            group for group in report["groups"] if group["capture_hz"] == 500
        ]
        self.assertEqual(len(diag_groups), 2)
        with self.assertRaises(ValueError):
            self.report("diag-zero,wasapi-exclusive,400,48000,256,0,10,16")

    def test_insufficient_target_trials_and_incomplete_rows(self):
        report = self.report(
            *self.wasapi_trials(motion.MIN_TARGET_TRIALS - 1),
            *self.asio_trials(motion.MIN_TARGET_TRIALS),
        )
        self.assertEqual(report["timing"], "NOT READY")
        self.assertEqual(report["missing_target_backends"], [])
        self.assertEqual(report["insufficient_target_backends"], ["wasapi-exclusive"])

        report = self.report(self.wasapi, self.asio)
        self.assertEqual(report["timing"], "NOT READY")
        self.assertEqual(report["missing_target_backends"], [])
        self.assertEqual(
            report["insufficient_target_backends"], ["asio", "wasapi-exclusive"]
        )

        incomplete_wasapi = "20,wasapi-exclusive,400,48000,128,96000,1000,"
        report = self.report(
            *self.wasapi_trials(motion.MIN_TARGET_TRIALS - 1),
            incomplete_wasapi,
            *self.asio_trials(motion.MIN_TARGET_TRIALS),
        )
        self.assertEqual(report["timing"], "NOT READY")
        self.assertEqual(report["incomplete_target_trials"], 1)
        self.assertEqual(report["insufficient_target_backends"], ["wasapi-exclusive"])

    def test_late_trial_blocks_even_when_trials_are_insufficient(self):
        report = self.report(
            "1,wasapi-exclusive,400,48000,128,96000,1000,2440",
            self.asio,
        )
        self.assertEqual(report["timing"], "BLOCKED")
        self.assertEqual(report["late_target_trials"], 1)
        self.assertEqual(
            report["insufficient_target_backends"], ["asio", "wasapi-exclusive"]
        )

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
