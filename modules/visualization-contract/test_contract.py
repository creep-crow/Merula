# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import copy
import json
import math
import unittest

from contract import (
    ALL_CHANNELS,
    BED_TYPES,
    INPUT_BED_TYPES,
    SCHEMA,
    build_compact_meter,
    build_compact_spatial,
    build_coverage,
    build_layout_channels,
    build_meter,
    build_spatial,
    validate,
    validate_stream,
    check_meter,
    check_position,
    load,
    loads,
)
from fixtures import (
    DEST,
    compact_meter,
    compact_object_item,
    compact_snapshot,
    compact_spatial,
    examples,
    snapshot,
    meter,
    history,
    spatial,
    object_item,
)


class ContractTests(unittest.TestCase):
    def reject(self, message):
        with self.assertRaises(ValueError):
            validate(message)

    def _assert_export_equal(self, actual, expected, path="root"):
        if isinstance(actual, bool) or isinstance(expected, bool):
            self.assertIs(type(actual), type(expected), path)
            self.assertEqual(actual, expected, path)
        elif isinstance(actual, dict) and isinstance(expected, dict):
            self.assertEqual(set(actual), set(expected), path)
            for key in expected:
                self._assert_export_equal(actual[key], expected[key], f"{path}.{key}")
        elif isinstance(actual, list) and isinstance(expected, list):
            self.assertEqual(len(actual), len(expected), path)
            for index, (a_item, e_item) in enumerate(zip(actual, expected)):
                self._assert_export_equal(a_item, e_item, f"{path}[{index}]")
        elif isinstance(actual, (int, float)) and isinstance(expected, (int, float)):
            if isinstance(actual, float) or isinstance(expected, float):
                self.assertTrue(
                    math.isclose(actual, expected, rel_tol=1e-12, abs_tol=1e-12),
                    f"{path}: {actual!r} != {expected!r}",
                )
            else:
                self.assertEqual(actual, expected, path)
        else:
            self.assertEqual(actual, expected, path)

    def test_export_matches_source(self):
        self.assertEqual(load(DEST / "schema.json"), SCHEMA)
        self.assertEqual(
            set(p.stem for p in (DEST / "fixtures").glob("*.json")), set(examples())
        )
        for name, expected in examples().items():
            with self.subTest(name=name):
                actual = load(DEST / "fixtures" / (name + ".json"))
                self._assert_export_equal(actual, expected, name)
                validate(actual)

    def test_binaspect_versions_pose_states_and_hoa(self):
        def envelope(version, flags, valid, stale, peak=None, hoa=None):
            message = dict(
                schemaVersion="0.3.0",
                messageType="binaspect",
                dataOrigin="measured",
                routeId="fixture-route",
                sequence=1,
                framesAnalyzed=4800,
                droppedBlocks=0,
                mode=0,
                tapPoint=0,
                flags=flags,
                validRatioQ16=65535,
                directPose=dict(
                    quat=[0, 0, 0, 1],
                    position=[0, 0, 0],
                    ageUs=100,
                    valid=valid,
                    stale=stale,
                ),
                itdHist=[0] * 400,
                ilrHist=[0] * 400,
                itdSpectDiffQ8=[0] * 400,
                peakWidthUs=peak,
            )
            if version is not None:
                message["version"] = version
            if version == 2:
                message.update(
                    bandIcLowQ15=1200,
                    bandIcHighQ15=-800,
                    spectralEntropyQ16=50000,
                    zeroLagIcQ15=3000,
                )
            if hoa is not None:
                message["hoaInput"] = hoa
            return message

        validate(
            envelope(
                1,
                0,
                False,
                False,
                None,
                {
                    "state": "unavailable",
                    "order": None,
                    "channelCount": 0,
                    "channels": [],
                },
            )
        )
        validate(envelope(1, 0, True, False, 4.4))
        validate(envelope(1, 0, False, True))
        validate(
            envelope(
                2,
                0x20,
                True,
                False,
                8.8,
                {
                    "state": "live",
                    "order": 1,
                    "channelCount": 4,
                    "channels": ["W", "Y", "Z", "X"],
                },
            )
        )
        invalid = envelope(2, 0, True, False)
        self.reject(invalid)
        invalid = envelope(
            2,
            0x20,
            True,
            False,
            hoa={
                "state": "live",
                "order": 1,
                "channelCount": 3,
                "channels": ["W", "Y", "Z"],
            },
        )
        self.reject(invalid)

    def test_rms_reference_and_weighted_gain(self):
        m = meter([math.sin(2 * math.pi * 1000 * i / 48000) for i in range(480)])
        check_meter(m)
        self.assertAlmostEqual(m["rmsDbfs"], -3.01029995664)
        m = meter([0.25] * 480 + [0.5] * 1920)
        self.assertAlmostEqual(m["meanSquare"], 0.2125)
        check_meter(m)

    def test_missing_silence_and_overrange(self):
        for samples in ([], [0] * 480, [2] * 480):
            check_meter(meter(samples))
        self.assertFalse(meter([])["silent"])
        self.assertTrue(meter([0] * 480)["silent"])
        self.assertGreater(meter([2] * 480)["peakDbfs"], 0)

    def test_reject_bad_measurements(self):
        for field, value in [
            ("rmsDbfs", 0),
            ("meanSquare", 1),
            ("samplePeak", 0),
            ("silent", True),
            ("overFullScale", True),
            ("sampleCount", 0),
        ]:
            m = snapshot()
            m["taps"]["render-ready"]["channels"][0]["meter"][field] = value
            with self.subTest(field=field):
                self.reject(m)

    def test_gap_and_independent_taps(self):
        m = snapshot("gap", 1)
        good = snapshot()
        for name in ("taps", "coverage", "droppedBlocks"):
            m[name]["decoded-input"] = good[name]["decoded-input"]
        validate(m)
        m["taps"]["render-ready"]["snapshotComplete"] = True
        self.reject(m)
        m = snapshot("gap", 1)
        m["coverage"]["render-ready"]["ratio"] = 1
        self.reject(m)

    def test_reject_payload_and_unsafe_numbers(self):
        for field, value in [
            ("pcm", [0]),
            ("pointer", "0x1234"),
            ("telemetrySeq", 2**53),
            ("telemetrySeq", True),
            ("streamEpoch", -1),
            ("schemaVersion", "1.0.0"),
        ]:
            m = snapshot()
            m[field] = value
            self.reject(m)
        for value in (float("nan"), float("inf")):
            m = snapshot()
            m["taps"]["render-ready"]["channels"][0]["meter"]["sumSquares"] = value
            self.reject(m)

    def test_ranges_and_channels(self):
        for mutate in [
            lambda m: m["audioSampleRange"].update(endExclusive=2401),
            lambda m: m.update(publishedTimeUs=0),
            lambda m: m["taps"]["render-ready"]["channels"].pop(),
            lambda m: m["taps"]["render-ready"]["channels"][1].update(channelId="FL"),
            lambda m: m["taps"]["render-ready"].update(gainMode="applied"),
        ]:
            m = snapshot()
            mutate(m)
            self.reject(m)

    def test_identity_and_spatial(self):
        for raw in ([2, 0, 0], [0, 0, -2], [0, 0, 0], None):
            check_position(spatial(raw))
        p = spatial([0, 0, -2])
        self.assertEqual(p["rendererPosition"], [0, 1, 0])
        m = snapshot()
        o = object_item(raw=[0, 0, -2])
        m["taps"]["decoded-input"]["objects"] = [o]
        validate(m)
        o["spatial"]["rendererPosition"] = [0, 0, -2]
        self.reject(m)
        o["spatial"] = spatial(None)
        o["objectKey"]["streamEpoch"] = 1
        self.reject(m)

    def test_short_events_and_bounds(self):
        m = examples()["short-lifecycle"]
        self.assertFalse(m["taps"]["decoded-input"]["objects"])
        validate(m)
        m["events"][1]["eventId"] = m["events"][0]["eventId"]
        self.reject(m)
        m = examples()["short-lifecycle"]
        m["events"][0]["expiresTimeUs"] = 0
        self.reject(m)
        m = snapshot()
        event = examples()["short-lifecycle"]["events"][0]
        m["events"] = [dict(event, eventId=str(i)) for i in range(256)]
        m["eventOverflow"] = 10
        validate(m)
        m["events"].append(dict(event, eventId="257"))
        self.reject(m)

    def test_layout_and_history(self):
        m = examples()["layout"]
        m["channels"][3]["direction"] = [0, 0, -1]
        self.reject(m)
        for window in (600, 3600):
            for seconds in (0, 2, window):
                validate(history(window, seconds))
                validate(history(window, seconds, True))
        m = history()
        m["channels"][0]["contribution"] = 0.5
        self.reject(m)
        m = history()
        m["channels"][0]["energyIntegral"] *= 2
        self.reject(m)
        m = history()
        m["actualRangeUs"]["endExclusive"] = 1000000
        self.reject(m)

    def test_strict_json(self):
        for text in ('{"a":1,"a":2}', '{"a":NaN}', '{"a":Infinity}'):
            with self.assertRaises(ValueError):
                loads(text)

    def test_epoch_and_generation_sequences(self):
        first = snapshot()
        first["taps"]["decoded-input"]["objects"] = [object_item()]
        second = copy.deepcopy(first)
        second.update(
            telemetrySeq=1,
            sourceTimeUs=100000,
            publishedTimeUs=101000,
            sourceSequenceRange=dict(start=5, endExclusive=10),
            audioSampleRange=dict(start=2400, endExclusive=4800),
        )
        second["taps"]["decoded-input"]["objects"][0]["objectKey"]["generation"] = 2
        validate_stream([first, second])
        with self.assertRaises(ValueError):
            validate_stream([first, first])
        second["taps"]["decoded-input"]["objects"][0]["objectKey"]["generation"] = 1
        second["taps"]["decoded-input"]["objects"][0]["sourceIdent"] = 43
        with self.assertRaises(ValueError):
            validate_stream([first, second])
        restart = snapshot()
        restart["streamEpoch"] = 1
        validate_stream([first, restart])
        with self.assertRaises(ValueError):
            validate_stream([first, restart, first])

    def test_capacity(self):
        m = snapshot()
        m["taps"]["decoded-input"]["objects"] = [object_item(i) for i in range(160)]
        validate(m)
        m["taps"]["decoded-input"]["objects"].append(object_item(0))
        self.reject(m)

    def test_compact_v03_validation_and_rejection(self):
        m = compact_snapshot()
        m["taps"]["decoded-input"]["objects"] = [
            compact_object_item(0, 1, [0, 0, -1]),
            dict(
                objectKey=dict(slot=1, generation=1),
                sourceIdent=43,
                kind="static",
                staticType=8192,
                spatial=compact_spatial(None),
                meter=compact_meter([0.5] * 2400),
            ),
            dict(
                objectKey=dict(slot=2, generation=1),
                sourceIdent=44,
                kind="static",
                staticType=0x4D500005,
                spatial=compact_spatial(None),
                meter=compact_meter([0.5] * 2400),
            ),
        ]
        m["events"] = [
            dict(
                eventId="v03-onset",
                objectKey=dict(slot=0, generation=1),
                kind="onset",
                sourceTimeUs=10000,
                expiresTimeUs=510000,
                spatial=compact_spatial([0, 0, -1]),
                strength=0.5,
                risePerSecond=None,
                endReason=None,
                exactEosSample=None,
            )
        ]
        validate(m)
        validate_stream([m])

        # Reject legacy/constant/derived fields reappearing on v0.3.0 wire payloads.
        mutations = [
            lambda x: x["taps"]["decoded-input"]["objects"][0]["spatial"].update(
                rendererPosition=[0, 1, 0]
            ),
            lambda x: x["taps"]["decoded-input"]["objects"][0]["spatial"].update(
                coordinateSystem="listener-relative-x-right-y-up-z-back"
            ),
            lambda x: x["taps"]["decoded-input"]["objects"][0]["objectKey"].update(
                sessionId="fixture-session"
            ),
            lambda x: x["taps"]["decoded-input"]["objects"][0]["objectKey"].update(
                streamEpoch=0
            ),
            lambda x: x["taps"]["decoded-input"]["objects"][0].update(
                activeDurationUs=0
            ),
            lambda x: x["taps"]["decoded-input"]["objects"][0]["meter"].update(
                meanSquare=0.0
            ),
            lambda x: x["taps"]["render-ready"]["channels"][0]["meter"].update(
                rmsDbfs=-3.0
            ),
            lambda x: x["events"][0]["spatial"].update(provenance="raw"),
            lambda x: x["events"][0]["objectKey"].update(sessionId="fixture-session"),
            # Reject invalid compact linear meter invariants.
            lambda x: x["taps"]["decoded-input"]["objects"][0]["meter"].update(
                sampleCount=0, sumSquares=1.0, samplePeak=None
            ),
            lambda x: x["taps"]["decoded-input"]["objects"][0]["meter"].update(
                sampleCount=480, sumSquares=0.0, samplePeak=0.1
            ),
            lambda x: x["taps"]["decoded-input"]["objects"][0]["meter"].update(
                sampleCount=480, sumSquares=0.01, samplePeak=1.0
            ),
        ]
        for mutate in mutations:
            bad = copy.deepcopy(m)
            mutate(bad)
            self.reject(bad)

        # Capabilities accept native authority on both 0.2.0 and 0.3.0.
        caps = copy.deepcopy(examples()["capabilities"])
        caps["routes"][0]["authority"] = "native"
        for version in ("0.2.0", "0.3.0"):
            caps["schemaVersion"] = version
            validate(caps)

    def test_compact_v03_wire_budget_regression_guard(self):
        forbidden_spatial = {
            "coordinateSystem",
            "provenance",
            "units",
            "rendererTransform",
            "rendererPosition",
        }
        forbidden_meter = {
            "meanSquare",
            "rmsDbfs",
            "peakDbfs",
            "silent",
            "overFullScale",
        }
        for count in (140, 160):
            m = compact_snapshot()
            m["taps"]["decoded-input"]["objects"] = [
                compact_object_item(i, raw=[0, 0, -1]) for i in range(count)
            ]
            validate(m)
            raw = json.dumps(m, separators=(",", ":"), allow_nan=False).encode("utf-8")
            self.assertLess(len(raw), 65536, f"{count}-object v0.3.0 exceeds 64 KiB")
            for obj in m["taps"]["decoded-input"]["objects"]:
                self.assertEqual(set(obj["objectKey"]), {"slot", "generation"})
                self.assertTrue(forbidden_spatial.isdisjoint(obj["spatial"]))
                self.assertTrue(forbidden_meter.isdisjoint(obj["meter"]))
                self.assertNotIn("activeDurationUs", obj)
                self.assertNotIn("staticType", obj)
                self.assertNotIn("applicationName", obj)
                self.assertNotIn("sourceCategory", obj)

    def test_shared_payload_builders(self):
        full_empty = build_meter()
        full_signal = build_meter(480, 480 * 0.25, 0.5)
        check_meter(full_empty)
        check_meter(full_signal)

        compact_empty = build_compact_meter()
        compact_signal = build_compact_meter(480, 480 * 0.25, 0.5)
        self.assertEqual(
            compact_empty,
            dict(sampleCount=0, sumSquares=0.0, samplePeak=None),
        )
        self.assertEqual(
            compact_signal,
            dict(sampleCount=480, sumSquares=480 * 0.25, samplePeak=0.5),
        )
        self.assertEqual(
            set(compact_signal), {"sampleCount", "sumSquares", "samplePeak"}
        )
        for derived in ("meanSquare", "rmsDbfs", "peakDbfs", "silent", "overFullScale"):
            self.assertNotIn(derived, compact_empty)
            self.assertNotIn(derived, compact_signal)
            self.assertIn(derived, full_signal)

        self.assertEqual(build_coverage(0, 0)["ratio"], 0)
        self.assertEqual(build_coverage(240, 480)["ratio"], 0.5)
        check_position(build_spatial(None))
        check_position(build_spatial([0, 0, -2]))
        self.assertEqual(
            build_compact_spatial(None), dict(position=None, positionValid=False)
        )
        self.assertEqual(
            build_compact_spatial([0, 0, -2]),
            dict(position=[0, 0, -2], positionValid=True),
        )

        extended = build_layout_channels(ALL_CHANNELS)
        by_id = {row["channelId"]: row for row in extended}
        self.assertIsNone(by_id["LFE"]["direction"])
        for ch in ("FWL", "FWR", "TML", "TMR"):
            self.assertIsNone(by_id[ch]["staticType"])
        assigned_types = {
            row["staticType"] for row in extended if row["staticType"] is not None
        }
        self.assertEqual(assigned_types, set(BED_TYPES))
        self.assertTrue(assigned_types < set(INPUT_BED_TYPES))
        self.assertAlmostEqual(
            by_id["FWL"]["direction"][0], -math.sin(math.radians(60))
        )
        self.assertAlmostEqual(by_id["TML"]["direction"][1], math.sin(math.radians(45)))

        surround_51 = {
            row["channelId"]: row
            for row in build_layout_channels(
                ["FL", "FR", "C", "LFE", "SL", "SR"], "5.1"
            )
        }
        self.assertAlmostEqual(
            surround_51["SL"]["direction"][0], math.sin(math.radians(-110))
        )
        self.assertAlmostEqual(
            surround_51["SR"]["direction"][2], -math.cos(math.radians(110))
        )


if __name__ == "__main__":
    unittest.main()
