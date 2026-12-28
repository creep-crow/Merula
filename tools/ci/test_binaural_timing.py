"""Offline trace checks. No renderer, device or scheduler access."""

from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path
import unittest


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

    def test_render_time_and_late_wakeup_are_distinct(self):
        rows = [row(0, 1_000_000, late=9_000_000), row(1, 1_500_000, late=1)]
        report = timing.summarize(rows, blocks=2, moving=False, paced=True)
        self.assertEqual(report["ge_2ms"], 0)
        self.assertEqual(report["ge_10ms"], 0)
        self.assertEqual(report["missed_periods"], 1)
        self.assertEqual(report["max_late_start_ns"], 9_000_000)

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
