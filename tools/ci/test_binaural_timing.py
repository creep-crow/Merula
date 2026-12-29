"""Offline trace checks. No renderer, device or scheduler access."""

from importlib.util import module_from_spec, spec_from_file_location
import io
from pathlib import Path
import unittest
from unittest import mock


spec = spec_from_file_location(
    "timing", Path(__file__).with_name("Measure-BinauralTiming.py")
)
timing = module_from_spec(spec)
spec.loader.exec_module(timing)


def row(i, time, changes=0, late=0):
    return {
        "block": str(i),
        "elapsed_ns": str(time),
        "thread_cycles": str(100 + i),
        "route_changes": str(changes),
        "late_start_ns": str(late),
    }


class TimingTests(unittest.TestCase):
    def test_trace_requires_the_exact_clock_columns(self):
        header = "block,elapsed_ns,thread_cycles,route_changes"
        data = "0,1200000,3210040,0"

        def read(h, row, paced=False):
            return timing.read_trace(
                io.StringIO(f"{h}\n{row}\n"), blocks=1, moving=False, paced=paced
            )

        self.assertEqual(read(header, data)["max_ns"], 1_200_000)
        paced_header = header + ",late_start_ns"
        self.assertEqual(
            read(paced_header, data + ",25", True)["max_late_start_ns"], 25
        )
        for h, values, paced in [
            (header, data, True),
            (paced_header, data + ",0", False),
            (paced_header, data, True),
            (header, data + ",0", False),
            (header + ",elapsed_ns", data + ",5", False),
        ]:
            with self.subTest(header=h, row=values), self.assertRaises(ValueError):
                read(h, values, paced)

    def test_gate_includes_exact_limit_and_keeps_outlier(self):
        rows = [row(0, 10_000_000, 2), row(1, 1_999_999), row(2, 2_000_000)]
        report = timing.summarize(rows, blocks=3, moving=True, paced=False)
        self.assertEqual(report["migrations"], 2)
        self.assertEqual(report["ge_2ms"], 2)
        self.assertEqual(report["ge_10ms"], 1)
        self.assertEqual(report["p50_ns"], 2_000_000)
        self.assertEqual(report["p999_ns"], 10_000_000)
        self.assertEqual(report["worst_block"], 0)
        self.assertEqual(report["worst_block_cycles"], 100)
        self.assertEqual(report["max_cycles"], 102)
        self.assertNotIn("missed_periods", report)
        self.assertEqual(timing.exit_status([report]), 1)

    def test_render_time_and_late_wakeup_are_distinct(self):
        rows = [row(0, 1_000_000, late=9_000_000), row(1, 1_500_000, late=1)]
        report = timing.summarize(rows, blocks=2, moving=False, paced=True)
        self.assertEqual(report["ge_2ms"], 0)
        self.assertEqual(report["ge_10ms"], 0)
        self.assertEqual(report["missed_periods"], 1)
        self.assertEqual(report["max_late_start_ns"], 9_000_000)
        self.assertEqual(timing.exit_status([report]), 1)

    def test_deadline_and_render_budget_are_independent(self):
        def trace(elapsed, late):
            return timing.summarize(
                [row(0, elapsed, late=late)], blocks=1, moving=False, paced=True
            )

        within = trace(1_999_999, 8_000_000)
        self.assertEqual(timing.exit_status([within]), 0)
        self.assertEqual(timing.exit_status([within, trace(2_000_000, 0)]), 1)
        self.assertEqual(timing.exit_status([trace(1_999_999, 8_000_001), within]), 1)

    def test_mid_run_wall_clock_step_is_throttled(self):
        rows = [
            row(index, 1_000_000 if index < 50 else 1_500_000) for index in range(100)
        ]
        report = timing.summarize(rows, blocks=100, moving=False, paced=False)
        self.assertTrue(report["throttled"])
        self.assertEqual(report["status"], "THROTTLED/INVALID")
        self.assertEqual(report["throttle_window_blocks"], 20)
        self.assertGreaterEqual(report["throttle_split_block"], 40)
        self.assertLessEqual(report["throttle_split_block"], 50)
        self.assertAlmostEqual(report["throttle_ratio"], 1.5)
        self.assertEqual(timing.exit_status([report]), 1)

    def test_single_wall_clock_outlier_does_not_trigger_regime(self):
        values = [1_000_000] * 100
        values[50] = 50_000_000
        report = timing.summarize(
            [row(index, value) for index, value in enumerate(values)],
            blocks=100,
            moving=False,
            paced=False,
        )
        self.assertFalse(report["throttled"])
        self.assertEqual(report["status"], "VALID")

    def test_power_scheme_failure_is_recorded_as_unknown(self):
        with mock.patch.object(
            timing.subprocess,
            "run",
            side_effect=FileNotFoundError,
        ):
            self.assertIsNone(timing.active_power_scheme())

    def test_rejects_missing_invalid_or_inconsistent_rows(self):
        for rows, moving in [
            ([row(0, 1)], False),
            ([row(0, 1), row(0, 2)], False),
            ([row(1, 1), row(0, 2)], False),
            ([row(0, 0), row(1, 2)], False),
            ([row(0, 1), row(1, 2, late=-1)], False),
            ([row(0, 1), row(1, 2, changes=33)], True),
            ([row(0, 1), row(1, 2, changes=2)], False),
            ([row(0, 1), row(1, 2)], True),
            ([{**row(0, 5), "thread_cycles": "0"}, row(1, 2)], False),
        ]:
            with self.subTest(rows=rows, moving=moving), self.assertRaises(ValueError):
                timing.summarize(rows, blocks=2, moving=moving, paced=True)
