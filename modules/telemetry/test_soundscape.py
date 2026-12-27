# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import json
import struct
import unittest
from unittest import mock
from engine import HEADER, contract
from soundscape import SoundscapeEngine, ROW, STRIDE
from transport import Reassembler, fragments
from test_engine import block


def objects(seq=0, epoch=1, count=1, gen=1, flags=4, value=0.25, ident=17, valid=1):
    header = HEADER.pack(b"NSPO", 1, count, 480, 48000, epoch, seq)
    return header + b"".join(
        ROW.pack(
            slot, ident + slot, 1, flags, gen, 2.0 + slot, 3.0, -4.0, valid, 0.5, 1
        )
        + struct.pack("<480f", *([value] * 480))
        for slot in range(count)
    )


class Tests(unittest.TestCase):
    def setUp(self):
        self.e = SoundscapeEngine(clock=lambda: 0.0)

    def feed(self, seq=0, **kwargs):
        self.e.ingest(block(seq, epoch=kwargs.get("epoch", 1)))
        self.e.ingest_objects(objects(seq, **kwargs))

    def test_extended_nspo_bed_survives_stereo_output_and_contract(self):
        engine = SoundscapeEngine(output_layout="2.0")
        # One moving source, 17 Windows positions, two stereo aliases, and
        # the PCM front-of-centre pair and three upper centre positions.
        types = [1 << bit for bit in range(20)] + list(range(0x4D500001, 0x4D500006))
        raw = bytearray(objects(count=len(types)))
        for slot, kind in enumerate(types):
            struct.pack_into("<I", raw, HEADER.size + slot * STRIDE + 8, kind)
        self.assertTrue(engine.ingest_objects(raw))
        self.assertTrue(
            engine.ingest(
                HEADER.pack(b"NSPT", 1, 2, 480, 48000, 1, 0) + bytes(2 * 480 * 4)
            )
        )
        engine.flush(True)
        taps = contract.validate(engine.latest)["taps"]
        self.assertEqual(taps["decoded-input"]["quality"], "live")
        rows = taps["decoded-input"]["objects"]
        self.assertEqual([row.get("staticType") for row in rows], [None, *types[1:]])
        self.assertTrue(all(row["meter"]["samplePeak"] == 0.25 for row in rows))
        self.assertEqual(
            [c["channelId"] for c in taps["render-ready"]["channels"]], ["FL", "FR"]
        )
        for unknown in [3, 1 << 20, 0x4D500006]:
            packet = bytearray(objects(seq=1, gen=2))
            struct.pack_into("<I", packet, HEADER.size + 8, unknown)
            self.assertFalse(engine.ingest_objects(packet))

    def test_measured_positions_meter_gain_and_capability(self):
        self.feed()
        self.e.flush(True)
        s = contract.validate(self.e.latest)
        tap = s["taps"]["decoded-input"]
        row = tap["objects"][0]
        self.assertEqual(s["schemaVersion"], "0.3.0")
        self.assertTrue(tap["snapshotComplete"])
        self.assertEqual(tap["gainMode"], "applied")
        self.assertEqual(row["meter"]["samplePeak"], 0.25)
        self.assertEqual(
            row["spatial"], {"position": [2.0, 3.0, -4.0], "positionValid": True}
        )
        self.assertEqual(row["objectKey"], {"slot": 0, "generation": 1})
        self.assertNotIn("activeDurationUs", row)
        self.assertNotIn("staticType", row)
        self.assertNotIn("applicationName", row)
        self.assertNotIn("sourceCategory", row)
        self.assertEqual(self.e.capabilities()["schemaVersion"], "0.3.0")
        self.assertTrue(self.e.capabilities()["routes"][0]["soundNavigation"])

    def test_eos_reuse_and_gap_do_not_join_lifecycles(self):
        self.feed(flags=12)
        self.e.flush(True)
        first = self.e.latest
        self.assertEqual(first["taps"]["decoded-input"]["objects"], [])
        self.assertEqual({e["kind"] for e in first["events"]}, {"onset", "ended"})
        self.feed(1, gen=2, ident=19)
        self.e.flush(True)
        second = self.e.latest
        contract.validate_stream([first, second])
        self.assertEqual(
            second["taps"]["decoded-input"]["objects"][0]["objectKey"]["generation"], 2
        )
        self.e.ingest(block(2))
        self.e.ingest(block(3))
        self.e.ingest_objects(objects(3, gen=2, ident=19))
        self.e.flush(True)
        self.assertEqual(self.e.latest["taps"]["decoded-input"]["quality"], "gap")
        self.assertFalse(self.e.latest["taps"]["decoded-input"]["snapshotComplete"])
        gap_obj = self.e.latest["taps"]["decoded-input"]["objects"][0]
        self.assertNotIn("activeDurationUs", gap_obj)
        self.assertEqual(gap_obj["meter"]["sampleCount"], 480)

    def test_full_capacity_fragmentation_and_memory_bounds(self):
        raw = objects(count=160)
        parts = list(fragments(raw, 1))
        self.assertEqual(len(parts), 7)
        r = Reassembler()
        result = None
        for part in reversed(parts):
            result = r.add(part) or result
        self.assertEqual(result, raw)
        self.e.ingest(block())
        self.assertTrue(self.e.ingest_objects(result))
        self.e.flush(True)
        self.assertEqual(len(self.e.latest["taps"]["decoded-input"]["objects"]), 160)
        for seq in range(1, 50):
            self.e.ingest_objects(objects(seq))
        self.assertEqual(len(self.e.object_frames), 32)
        for ident in range(30):
            r.add(list(fragments(raw, ident + 10))[0])
        self.assertEqual(len(r.frames), 16)

    def test_invalid_identity_unknown_position_and_expiry(self):
        self.feed(valid=0)
        self.e.flush(True)
        self.assertIsNone(
            self.e.latest["taps"]["decoded-input"]["objects"][0]["spatial"]["position"]
        )
        self.assertFalse(self.e.ingest_objects(objects(1, ident=99)))
        self.assertFalse(self.e.ingest_objects(objects(1, value=float("nan"))))
        now = [0.0]
        r = Reassembler(clock=lambda: now[0])
        raw = objects(count=160)
        r.add(next(fragments(raw, 1)))
        now[0] = 0.3
        r.expire()
        self.assertEqual(len(r.frames), 0)

    def test_short_event_capacity_reports_overflow(self):
        self.e.ingest(block())
        self.e.ingest_objects(objects(count=160, flags=12))
        self.e.flush(True)
        message = contract.validate(self.e.latest)
        self.assertEqual(len(message["events"]), 256)
        self.assertEqual(message["eventOverflow"], 64)
        self.assertEqual(message["taps"]["decoded-input"]["objects"], [])

    def test_flush_validates_snapshot_once_per_publish(self):
        self.feed(seq=0, count=128)
        with mock.patch.object(
            contract, "validate", wraps=contract.validate
        ) as validate_spy:
            self.e.flush(True)
        self.assertEqual(validate_spy.call_count, 1)
        self.assertIsNotNone(self.e.latest)
        self.assertEqual(len(self.e.latest["taps"]["decoded-input"]["objects"]), 128)

    def test_split_flush_discards_stale_epoch_and_rejects_invalid_publish(self):
        self.feed(seq=0, epoch=1, count=4)
        pending = self.e.claim_flush(force=True)
        self.assertIsNotNone(pending)
        message = self.e.build_snapshot(pending)
        contract.validate(message)
        # Epoch reset occurs before publication: stale snapshot must be discarded.
        self.feed(seq=0, epoch=3, count=2)
        self.assertFalse(self.e.publish_snapshot(pending, message))
        self.assertIsNone(self.e.latest)
        self.assertEqual(self.e.telemetry_seq, 0)
        # Validating and publishing the new epoch succeeds normally.
        self.e.flush(True)
        self.assertEqual(self.e.latest["streamEpoch"], 3)
        self.assertEqual(self.e.latest["telemetrySeq"], 0)
        self.assertEqual(self.e.telemetry_seq, 1)

        # If validation fails, engine.latest must remain untouched.
        previous_latest = self.e.latest
        self.feed(seq=1, epoch=3, count=2)
        with mock.patch.object(contract, "validate", side_effect=ValueError("forced")):
            with self.assertRaises(ValueError):
                self.e.flush(True)
        self.assertIs(self.e.latest, previous_latest)
        self.assertEqual(self.e.telemetry_seq, 1)

    def test_v03_steady_state_wire_budget_for_140_and_160_objects(self):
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
        for count, limit in ((140, 45000), (160, 52000)):
            engine = SoundscapeEngine(clock=lambda: 0.0, meter_backend="python")
            engine.ingest(block(0, epoch=1))
            engine.ingest_objects(objects(0, epoch=1, count=count))
            engine.flush(True)
            engine.ingest(block(1, epoch=1))
            engine.ingest_objects(objects(1, epoch=1, count=count))
            pending = engine.claim_flush(force=True)
            snap = contract.validate(engine.build_snapshot(pending))
            raw = json.dumps(snap, separators=(",", ":")).encode("utf-8")
            self.assertLessEqual(len(raw), limit)
            self.assertLess(len(raw), 65536)
            for obj in snap["taps"]["decoded-input"]["objects"]:
                self.assertEqual(set(obj["objectKey"]), {"slot", "generation"})
                self.assertTrue(forbidden_spatial.isdisjoint(obj["spatial"]))
                self.assertTrue(forbidden_meter.isdisjoint(obj["meter"]))
                self.assertNotIn("activeDurationUs", obj)
                self.assertNotIn("staticType", obj)
                self.assertNotIn("applicationName", obj)
                self.assertNotIn("sourceCategory", obj)


if __name__ == "__main__":
    unittest.main()
