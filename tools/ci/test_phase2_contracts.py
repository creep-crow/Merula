"""Contract tests for the silent Phase 2 runner."""

from __future__ import annotations

from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import sys
import struct
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
SPEC = spec_from_file_location("phase2_evidence", ROOT / "tools/ci/phase2_evidence.py")
assert SPEC and SPEC.loader
phase2 = module_from_spec(SPEC)
SPEC.loader.exec_module(phase2)
METER = spec_from_file_location(
    "phase2_meter", ROOT / "tools/ci/Measure-Phase2Loudness.py"
)
assert METER and METER.loader
meter = module_from_spec(METER)
METER.loader.exec_module(meter)
PIPELINE = spec_from_file_location(
    "phase2_pipeline", ROOT / "tools/ci/Measure-Phase2Pipeline.py"
)
assert PIPELINE and PIPELINE.loader
pipeline = module_from_spec(PIPELINE)
PIPELINE.loader.exec_module(pipeline)


class Phase2PipelineTests(unittest.TestCase):
    def test_renderer_tail_excludes_dsp_lookahead(self):
        block = struct.pack("<960f", *([0.1] * 960))
        lookahead_only = struct.pack("<96f", *([0.1] * 96))
        callbacks = [
            (0, 0, 480, 0, block),
            (0, 480, 48, 0, lookahead_only),
        ]
        self.assertEqual(pipeline.measure_renderer_tail_peak(callbacks, 480, 48), 0.0)
        callbacks.append((0, 528, 48, 0, lookahead_only))
        self.assertGreater(pipeline.measure_renderer_tail_peak(callbacks, 480, 48), 0.0)

    def test_age_bounds_retain_ambiguous_and_submicrosecond_observations(self):
        stamps = [7000, 7001, 8000, 8001, 10_000]
        # floor(age_ns / 1000) == 2 admits 7001..8000, excluding 7000.
        matches = pipeline.matched_pose(stamps, 10_000, 10_000, 2)
        self.assertEqual(list(matches), [1, 2])
        # An observed age of one also includes a freshly published pose.
        matches = pipeline.matched_pose(stamps, 10_000, 10_000, 1)
        self.assertEqual(list(matches), [3, 4])
        self.assertEqual(
            list(pipeline.matched_pose(stamps, 10_000, 10_001, 2)), [1, 2, 3]
        )
        self.assertFalse(pipeline.matched_pose(stamps, 20_000, 20_010, 2))

    def test_replacement_must_settle_after_the_observed_fade(self):
        old_bank = (11, 10, 0, 0, 0, 2, 0)
        fading = (12, 11, 0, 0, 0, 2, 1)
        failed_read = (13, 12, 0, 0, -1, 2, 0)
        wrong_mode = (13, 12, 0, 0, 0, 1, 0)
        next_edit = (18, 17, 0, 0, 0, 2, 0)
        rows = [old_bank, fading, failed_read, wrong_mode]
        self.assertEqual(
            pipeline.observed_change(rows + [next_edit], 10, 2), (True, False)
        )
        rows.append((14, 13, 0, 0, 0, 2, 0))
        self.assertEqual(pipeline.observed_change(rows, 10, 2), (True, True))

    def test_deadline_includes_exact_boundary_and_rejects_clock_reversal(self):
        sample = pipeline.stats([9_999_999, 10_000_000, 10_000_001])
        self.assertEqual(sample["ge_10ms"], 2)
        self.assertEqual(sample["p999_ms"], sample["max_ms"])
        with self.assertRaises(RuntimeError):
            pipeline.stats([-1])

    def test_pose_age_summary_has_deterministic_p95_and_max_guards(self):
        ages = list(range(1_001, 1_101))
        summary = pipeline.pose_age_summary(ages)
        self.assertEqual(summary["count"], 100)
        self.assertEqual(summary["p95_us"], 1_095)
        self.assertEqual(summary["max_us"], 1_100)
        with self.assertRaises(RuntimeError):
            # Six high observations place the deterministic ceil(p95) sample
            # above the limit instead of leaving it at index 94 in the low
            # bucket.
            pipeline.pose_age_summary(
                [1_000] * 94 + [pipeline.POSE_AGE_P95_MAX_US + 1] * 6
            )
        with self.assertRaises(RuntimeError):
            pipeline.pose_age_summary([1_000, pipeline.POSE_AGE_MAX_US + 1])

    def test_backend_buffering_summary_reports_low_latency_tracked_floors_and_gates_15ms(
        self,
    ):
        summary = pipeline.backend_buffering_summary(
            120,
            48,
            low_latency_tracked=True,
            configured_backend="wasapi_exclusive_128f",
            enforce_budget=True,
        )
        self.assertTrue(summary["within_budget"])
        self.assertEqual(summary["measurement_kind"], "nominal_estimate")
        self.assertFalse(summary["measured"])
        self.assertIn("not a hardware-measured P2.8c gate", summary["note"])
        self.assertEqual(summary["configured_max_frames"], 600)
        self.assertEqual(summary["configured_max_ms"], 12.5)

        wasapi = summary["backends"]["wasapi_exclusive_128f"]
        self.assertEqual(wasapi["ring_target_frames"], 128)
        self.assertEqual(wasapi["resampler_lookahead_frames"], 0)
        self.assertEqual(wasapi["max_total_frames"], 600)
        self.assertTrue(wasapi["within_budget"])

        asio128 = summary["backends"]["asio_128f"]
        self.assertEqual(asio128["software_periods"], 2)
        self.assertEqual(asio128["resampler_lookahead_frames"], 0)
        self.assertEqual(asio128["software_min_frames"], 256)
        self.assertEqual(asio128["primed_frames"], 360)
        self.assertEqual(asio128["min_total_frames"], 584)
        self.assertEqual(asio128["max_total_frames"], 712)
        self.assertTrue(asio128["within_budget"])

        asio64 = summary["backends"]["asio_64f"]
        self.assertEqual(asio64["software_periods"], 2)
        self.assertEqual(asio64["resampler_lookahead_frames"], 0)
        self.assertEqual(asio64["software_min_frames"], 128)
        self.assertEqual(asio64["primed_frames"], 240)
        self.assertEqual(asio64["min_total_frames"], 400)
        self.assertEqual(asio64["max_total_frames"], 464)
        self.assertTrue(asio64["within_budget"])

        # Each low-latency tracked backend passes the 15.0 ms gate.
        for backend in ("wasapi_exclusive_128f", "asio_128f", "asio_64f"):
            checked = pipeline.backend_buffering_summary(
                120,
                48,
                low_latency_tracked=True,
                configured_backend=backend,
                enforce_budget=True,
            )
            self.assertTrue(checked["within_budget"])

        # Standard 480-frame / non-low-latency configuration exceeds 15.0 ms and fails when enforced.
        standard = pipeline.backend_buffering_summary(
            480,
            48,
            low_latency_tracked=False,
            configured_backend="wasapi_exclusive_128f",
            enforce_budget=False,
        )
        self.assertFalse(standard["within_budget"])
        self.assertGreater(standard["configured_max_ms"], 15.0)
        with self.assertRaises(RuntimeError):
            pipeline.backend_buffering_summary(
                480,
                48,
                low_latency_tracked=False,
                configured_backend="wasapi_exclusive_128f",
                enforce_budget=True,
            )
        # Even in low-latency mode, an oversized limiter lookahead exceeding 15 ms fails.
        with self.assertRaises(RuntimeError):
            pipeline.backend_buffering_summary(
                120,
                192,
                low_latency_tracked=True,
                configured_backend="wasapi_exclusive_128f",
                enforce_budget=True,
            )

    def test_backend_buffering_summary_reads_runtime_backend_stats(self):
        wasapi_report = {
            "mode": "exclusive",
            "deviceSampleRate": 48_000,
            "requestedDeviceSampleRate": 48_000,
            "deviceBufferFrames": 128,
            "stats": {
                "mode": "exclusive",
                "endpointSampleRate": 48_000,
                "deviceSampleRate": 48_000,
                "requestedDeviceSampleRate": 48_000,
                "renderRingTargetFrames": 128,
                "resamplerLookaheadSourceFrames": 0,
                "deviceBufferFrames": 128,
            },
        }
        summary = pipeline.backend_buffering_summary(
            120,
            48,
            low_latency_tracked=True,
            configured_backend="wasapi_exclusive_128f",
            enforce_budget=True,
            backend_stats=wasapi_report,
        )
        self.assertEqual(summary["measurement_kind"], "runtime_stats")
        self.assertTrue(summary["measured"])
        self.assertEqual(summary["configured_max_frames"], 600)
        self.assertEqual(summary["configured_max_ms"], 12.5)
        self.assertTrue(summary["within_budget"])

        # Runtime WASAPI stats showing a 1024-frame ring floor must fail the 15 ms gate.
        fallback_report = {
            "mode": "exclusive",
            "stats": {
                "mode": "exclusive",
                "endpointSampleRate": 48_000,
                "renderRingTargetFrames": 1024,
                "resamplerLookaheadSourceFrames": 0,
                "deviceBufferFrames": 128,
            },
        }
        with self.assertRaisesRegex(RuntimeError, "exceeds 15.00 ms budget"):
            pipeline.backend_buffering_summary(
                120,
                48,
                low_latency_tracked=True,
                configured_backend="wasapi_exclusive_128f",
                enforce_budget=True,
                backend_stats=fallback_report,
            )

        # Shared mode, missing/mismatched mode, missing/null/non-48 kHz sample rates
        # must be rejected before accepting runtime_stats.
        invalid_reports = [
            (
                "shared mode in stats",
                {
                    "mode": "shared",
                    "stats": {
                        "mode": "shared",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 128,
                    },
                },
                "mode='exclusive'",
            ),
            (
                "missing mode",
                {
                    "stats": {
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 128,
                    }
                },
                "mode='exclusive'",
            ),
            (
                "mismatched top-level and nested mode",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "shared",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 128,
                    },
                },
                "mode mismatch",
            ),
            (
                "non-48 kHz endpointSampleRate",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": 96_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 128,
                    },
                },
                "must be 48000 Hz",
            ),
            (
                "non-48 kHz deviceSampleRate",
                {
                    "mode": "exclusive",
                    "deviceSampleRate": 44_100,
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 128,
                    },
                },
                "must be 48000 Hz",
            ),
            (
                "non-48 kHz requestedDeviceSampleRate",
                {
                    "mode": "exclusive",
                    "requestedDeviceSampleRate": 96_000,
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 128,
                    },
                },
                "must be 48000 Hz",
            ),
            (
                "missing endpoint/device sample rate",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "exclusive",
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 128,
                    },
                },
                "missing endpointSampleRate/deviceSampleRate",
            ),
            (
                "null endpointSampleRate during recovery",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": None,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 128,
                    },
                },
                "must be 48000 Hz",
            ),
            (
                "fractional deviceBufferFrames",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 0.5,
                    },
                },
                "missing valid deviceBufferFrames",
            ),
            (
                "fractional renderRingTargetFrames",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128.5,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 128,
                    },
                },
                "missing valid renderRingTargetFrames",
            ),
            (
                "fractional resamplerLookaheadSourceFrames",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0.5,
                        "deviceBufferFrames": 128,
                    },
                },
                "missing valid resamplerLookaheadSourceFrames",
            ),
            (
                "infinite deviceBufferFrames",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": float("inf"),
                    },
                },
                "missing valid deviceBufferFrames",
            ),
            (
                "nan renderRingTargetFrames",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": float("nan"),
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": 128,
                    },
                },
                "missing valid renderRingTargetFrames",
            ),
            (
                "infinite resamplerLookaheadSourceFrames",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": float("inf"),
                        "deviceBufferFrames": 128,
                    },
                },
                "missing valid resamplerLookaheadSourceFrames",
            ),
            (
                "boolean deviceBufferFrames",
                {
                    "mode": "exclusive",
                    "stats": {
                        "mode": "exclusive",
                        "endpointSampleRate": 48_000,
                        "renderRingTargetFrames": 128,
                        "resamplerLookaheadSourceFrames": 0,
                        "deviceBufferFrames": True,
                    },
                },
                "missing valid deviceBufferFrames",
            ),
        ]
        for label, bad_report, pattern in invalid_reports:
            with (
                self.subTest(label=label),
                self.assertRaisesRegex(RuntimeError, pattern),
            ):
                pipeline.backend_buffering_summary(
                    120,
                    48,
                    low_latency_tracked=True,
                    configured_backend="wasapi_exclusive_128f",
                    enforce_budget=False,
                    backend_stats=bad_report,
                )

        # Finite integral floats remain accepted and convert cleanly to ints.
        integral_float_report = {
            "mode": "exclusive",
            "stats": {
                "mode": "exclusive",
                "endpointSampleRate": 48_000.0,
                "renderRingTargetFrames": 128.0,
                "resamplerLookaheadSourceFrames": 0.0,
                "deviceBufferFrames": 128.0,
            },
        }
        integral_summary = pipeline.backend_buffering_summary(
            120,
            48,
            low_latency_tracked=True,
            configured_backend="wasapi_exclusive_128f",
            enforce_budget=True,
            backend_stats=integral_float_report,
        )
        self.assertEqual(integral_summary["measurement_kind"], "runtime_stats")
        self.assertEqual(integral_summary["configured_max_frames"], 600)

        with self.assertRaisesRegex(RuntimeError, "require 48000 Hz"):
            pipeline.backend_buffering_summary(
                120,
                48,
                low_latency_tracked=True,
                configured_backend="wasapi_exclusive_128f",
                sample_rate_hz=96_000,
                enforce_budget=False,
                backend_stats=wasapi_report,
            )

        # ASIO reports/ABI do not expose configured ring reserve or driver
        # outputLatencyFrames, so runtime backend_stats is restricted to WASAPI
        # and ASIO stays explicitly nominal.
        for asio_backend in ("asio_128f", "asio_64f"):
            with self.assertRaisesRegex(RuntimeError, "only for wasapi_exclusive_128f"):
                pipeline.backend_buffering_summary(
                    120,
                    48,
                    low_latency_tracked=True,
                    configured_backend=asio_backend,
                    enforce_budget=True,
                    backend_stats={"deviceBufferFrames": 128},
                )
            asio_nominal = pipeline.backend_buffering_summary(
                120,
                48,
                low_latency_tracked=True,
                configured_backend=asio_backend,
                enforce_budget=True,
            )
            self.assertEqual(asio_nominal["measurement_kind"], "nominal_estimate")
            self.assertFalse(asio_nominal["measured"])
            self.assertTrue(asio_nominal["within_budget"])


class Phase2EvidenceTests(unittest.TestCase):
    G8 = {
        "path": "croksor-stage-4x120",
        "blocks": 1152,
        "frames": 480,
        "objects": 160,
        "beds": 17,
        "full_blocks": 1084,
        "mode_switches": 22,
        "resource_replacements": 8,
        "allocations": 0,
        "deallocations": 0,
        "lock_waits": 0,
        "lock_scope": "windows_dispatch_wait_blocks",
        "wait_reason_bitmap": 0,
        "blocks_with_dispatch": 0,
        "warmup": 64,
    }

    def test_plan_covers_each_stage_without_unrequested_timing(self):
        env = phase2.environment()
        checks = list(phase2.checks(phase2.STAGES, ROOT, env, False))
        names = [check.name for check in checks]
        self.assertEqual(
            {item.stage for item in checks},
            {"source", *(f"P2.{i}" for i in range(1, 9))},
        )
        self.assertEqual(len(names), len(set(names)))
        self.assertEqual((names[0], names[-1]), ("manifest-before", "manifest-after"))
        self.assertNotIn("deadlines", names)
        for item in checks:
            if "test" in item.command:
                self.assertIn("--locked", item.command)
                self.assertIn("--offline", item.command)
            if item.name.startswith("loudness"):
                self.assertEqual(
                    "--multichannel" in item.command, item.name == "loudness"
                )
        timed = list(phase2.checks(["P2.5"], ROOT, env, True))
        self.assertEqual(
            [item.name for item in timed],
            [
                "manifest-before",
                "phase2_nupols",
                "phase2_profiles",
                "deadlines",
                "manifest-after",
            ],
        )
        deadlines = next(item for item in timed if item.name == "deadlines")
        self.assertIn("--release", deadlines.command)

    def test_verdict_never_upgrades_missing_or_blocked(self):
        self.assertEqual(phase2.verdict([]), phase2.MISSING)
        self.assertEqual(
            phase2.verdict([{"status": phase2.PASS}, {"status": phase2.MISSING}]),
            phase2.MISSING,
        )
        self.assertEqual(
            phase2.verdict([{"status": phase2.PASS}, {"status": phase2.BLOCKED}]),
            phase2.BLOCKED,
        )
        self.assertEqual(phase2.verdict([{"status": phase2.PASS}]), phase2.PASS)

    def test_g8_null_lock_measurement_is_not_a_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            log = (
                "test result: ok. 1 passed; 0 failed;\n"
                "G8_JSON "
                + json.dumps(
                    self.G8 | {"path": "binaural-engine-4x120", "lock_waits": None}
                )
                + "\n"
            )
            check = phase2.Check(
                "P2.8", "phase2_realtime", [sys.executable, "-c", f"print({log!r})"]
            )
            record = phase2.run(check, Path(tmp), phase2.environment())
            self.assertEqual(record["status"], phase2.MISSING)
            self.assertIsNone(record["result"]["lock_waits"])
            self.assertEqual(record["sha256"], phase2.digest(Path(tmp) / record["log"]))

    def test_missing_test_and_bad_rt_evidence_do_not_count(self):
        log = "test result: ok. 1 passed; 0 failed;\n"
        valid = self.G8
        self.assertEqual(
            phase2.check_results(
                "product-stress", log + "G8_JSON " + json.dumps(valid), ROOT
            ),
            valid,
        )
        for changes in (
            {"blocks": 999},
            {"full_blocks": 999},
            {"resource_replacements": 0},
            {"mode_switches": 0},
            {"path": "binaural-engine-4x120"},
            {"allocations": 1},
            {"deallocations": 1},
            {"lock_waits": 1},
            {"blocks": True},
            {"lock_scope": "unavailable"},
            {"wait_reason_bitmap": None},
            {"blocks_with_dispatch": None},
            {"warmup": 0},
        ):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                phase2.check_results(
                    "product-stress",
                    log + "G8_JSON " + json.dumps(valid | changes),
                    ROOT,
                )
        for data in ("", "test result: ok. 0 passed; 0 failed;", log):
            with self.subTest(data=data), self.assertRaises(ValueError):
                phase2.check_results("phase2_realtime", data, ROOT)

    def test_clocked_measurements_are_opt_in_and_rechecked(self):
        plan = list(phase2.checks(["P2.8"], ROOT, phase2.environment(), True, 2))
        timed = [item for item in plan if item.name.startswith("timed-")]
        self.assertEqual([item.name for item in timed], ["timed-motion", "timed-edits"])
        for item in timed:
            self.assertEqual(dict(item.settings)["MERULA_G8_CPU"], "2")
            self.assertIn("--release", item.command)
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp)
            path = output / "timed-motion.csv"
            header = "block,elapsed_ns,late_start_ns,missed_period\n"
            rows = [f"{i},2500000,500000,0\n" for i in range(2048)]
            path.write_text(header + "".join(rows), encoding="utf-8")
            self.assertEqual(
                phase2.timing_result("timed-motion", output)["measured"][
                    "max_with_lateness_ms"
                ],
                3.0,
            )
            for last in (
                "",
                "2046,2500000,500000,0\n",
                "2047,9500000,500000,0\n",
                "2047,9500000,500000,1\n",
            ):
                path.write_text(header + "".join(rows[:-1]) + last, encoding="utf-8")
                with self.assertRaises(ValueError):
                    phase2.timing_result("timed-motion", output)

    def test_g7_can_distinguish_room_warmup_from_a_longer_fade(self):
        with tempfile.TemporaryDirectory() as tmp:
            for multi, expected in [(True, 62), (False, 48)]:
                warmup = meter.room_fixture(Path(tmp) / "test.wav", multi)
                self.assertEqual(warmup, expected)
                # One cold selection. The first 480-frame block cannot finish
                # a 960-frame fade. The third block must be fully settled.
                trace = [[0, 2, 1], [1, 2, int(multi)], [2, 2, 0]]
                meter.validate_switches(trace, {0: 2}, warmup)
                for index in range(3):
                    wrong = [row.copy() for row in trace]
                    wrong[index][2] ^= 1
                    with self.assertRaises(ValueError):
                        meter.validate_switches(wrong, {0: 2}, warmup)

    def test_g7_requires_all_evidence_fields(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            path = out / "loudness/summary.json"
            path.parent.mkdir()
            spread = dict.fromkeys(("44100", "48000", "96000"), 0.5)
            cases = {}
            for case in (
                "crossfeed",
                "hybrid",
                "brir",
                "limited",
                "unlimited",
                "stepped_sine",
                "broadband",
            ):
                row = {
                    "reconstruction_hz": 192000,
                    "dbtp": -1.0,
                    "integrated_lufs": -23.5 if case == "hybrid" else -23.0,
                }
                cases[case] = {"rates": dict.fromkeys(spread, row)}
            valid = {
                "passed": True,
                "errors": [],
                "room_channels": 16,
                "room_warmup_frames": 62,
                "lfe_max_error": 0.0,
                "cases": cases,
                "spread_lu": spread,
                "worst_dbtp": -1.0,
            }
            path.write_text(json.dumps(valid), encoding="utf-8")
            result = phase2.check_results("loudness", "", out)
            self.assertEqual(result["worst_dbtp"], -1.0)
            for changes in (
                {"cases": {}},
                {"room_channels": 4},
                {"room_warmup_frames": 48},
                {"lfe_max_error": 0.01},
                {"spread_lu": {}},
                {"spread_lu": spread | {"44100": 0.5001}},
                {"spread_lu": spread | {"48000": 0.49}},
                {"worst_dbtp": -1.01},
                {"worst_dbtp": -0.99},
                {"worst_dbtp": float("nan")},
                {"errors": ["missing rate"]},
            ):
                path.write_text(json.dumps(valid | changes), encoding="utf-8")
                with self.subTest(changes=changes), self.assertRaises(ValueError):
                    phase2.check_results("loudness", "", out)

    def test_g7_attack_programmes_cover_all_routing_modes(self):
        self.assertEqual(
            meter.attack_case_names(),
            (
                "stepped_sine_crossfeed",
                "stepped_sine_hybrid",
                "stepped_sine_brir",
                "broadband_crossfeed",
                "broadband_hybrid",
                "broadband_brir",
            ),
        )

    def test_focused_success_cannot_certify_hardware_or_overwrite_previous_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / "new run"
            args = ["phase2", "--stage", "P2.1", "--output", str(output)]
            with (
                patch.object(sys, "argv", args),
                patch.object(phase2, "revision", return_value="a" * 40),
                patch.object(
                    phase2,
                    "run",
                    side_effect=lambda check, *_: {
                        "stage": check.stage,
                        "status": phase2.PASS,
                    },
                ),
                patch("builtins.print"),
            ):
                self.assertEqual(phase2.main(), 0)
                report = json.loads((output / "summary.json").read_bytes())
                self.assertEqual(report["focused"], phase2.PASS)
                self.assertEqual(
                    report["stage_checks"], {"P2.1": phase2.PASS, "source": phase2.PASS}
                )
                self.assertEqual(report["phase2"], phase2.MISSING)
                with self.assertRaises(SystemExit), patch("sys.stderr"):
                    phase2.main()

    def test_changed_revision_is_blocked_even_when_checks_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / "changed"
            args = ["phase2", "--stage", "P2.1", "--output", str(output)]
            with (
                patch.object(sys, "argv", args),
                patch.object(phase2, "revision", side_effect=["a" * 40, "b" * 40]),
                patch.object(
                    phase2,
                    "run",
                    side_effect=lambda check, *_: {
                        "stage": check.stage,
                        "status": phase2.PASS,
                    },
                ),
                patch("builtins.print"),
            ):
                self.assertEqual(phase2.main(), 1)
            report = json.loads((output / "summary.json").read_bytes())
            self.assertEqual(report["phase2"], phase2.BLOCKED)
            self.assertEqual(report["stage_checks"]["source"], phase2.BLOCKED)


if __name__ == "__main__":
    unittest.main()
