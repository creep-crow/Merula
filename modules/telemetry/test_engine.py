# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import copy
import math
import struct
import unittest
from engine import Engine, HEADER, UPMIX_METERS, contract


def block(seq=0, epoch=1, value=0.5):
    return HEADER.pack(b"NSPT", 1, 12, 480, 48000, epoch, seq) + struct.pack(
        "<5760f", *([value] * 5760)
    )


class Tests(unittest.TestCase):
    def setUp(self):
        self.now = 0.0
        self.e = Engine(clock=lambda: self.now)

    def test_silence_unknown_input_and_default_history(self):
        history = self.e.history()
        self.assertIsNone(history["actualRangeUs"])
        self.assertIsNone(history["channels"][0]["samplePeak"])
        self.e.ingest(block(value=0.0))
        self.now = 0.11
        self.e.flush()
        s = contract.validate(self.e.latest)
        self.assertEqual(s["schemaVersion"], "0.3.0")
        self.assertEqual(s["taps"]["decoded-input"]["quality"], "disconnected")
        self.assertEqual(s["taps"]["decoded-input"]["coverage"]["validSamples"], 0)
        ch0_meter = s["taps"]["render-ready"]["channels"][0]["meter"]
        self.assertEqual(ch0_meter["sampleCount"], 480)
        self.assertEqual(ch0_meter["sumSquares"], 0.0)
        self.assertEqual(ch0_meter["samplePeak"], 0.0)
        self.assertNotIn("silent", ch0_meter)
        self.assertEqual(self.e.history()["coverage"]["validSamples"], 480)
        self.assertAlmostEqual(self.e.history()["coverage"]["ratio"], 0.01 / 600)

    def test_sine_and_overload(self):
        samples = [math.sin(i * math.tau / 48) for i in range(480)] * 12
        raw = HEADER.pack(b"NSPT", 1, 12, 480, 48000, 1, 0) + struct.pack(
            "<5760f", *samples
        )
        self.e.ingest(raw)
        self.e.flush(True)
        meter = self.e.latest["taps"]["render-ready"]["channels"][0]["meter"]
        self.assertAlmostEqual(
            10 * math.log10(meter["sumSquares"] / meter["sampleCount"]),
            -3.0103,
            places=4,
        )
        self.assertNotIn("rmsDbfs", meter)
        self.e.ingest(block(1, value=2.0))
        self.e.flush(True)
        overload_meter = self.e.latest["taps"]["render-ready"]["channels"][0]["meter"]
        self.assertGreater(overload_meter["samplePeak"], 1.0)
        self.assertNotIn("overFullScale", overload_meter)

    def test_upmix_only_counts_blocks_that_reached_the_renderer(self):
        for seq, scale in enumerate((0.25, 0.5)):
            trailer = UPMIX_METERS.pack(480 * scale**2, scale, *([0.0] * 14))
            raw = (
                HEADER.pack(b"NSPT", 2, 12, 480, 48000, 1, seq)
                + block(seq)[32:]
                + trailer
            )
            self.assertTrue(self.e.ingest(raw))
        self.e.ingest(block(2))
        self.e.flush(True)
        snapshot = self.e.latest
        bed = snapshot["pcmUpmixedBed"]
        self.assertEqual([c["channelId"] for c in bed], contract.UPMIX_CHANNELS)
        self.assertEqual(bed[0]["meter"]["sampleCount"], 960)
        self.assertAlmostEqual(
            bed[0]["meter"]["sumSquares"] / bed[0]["meter"]["sampleCount"],
            (0.25**2 + 0.5**2) / 2,
        )
        self.assertEqual(bed[0]["meter"]["samplePeak"], 0.5)
        self.assertEqual(bed[3]["meter"]["sumSquares"], 0.0)
        self.assertEqual(bed[3]["meter"]["samplePeak"], 0.0)
        self.assertEqual(
            snapshot["taps"]["render-ready"]["coverage"]["validSamples"], 1440
        )
        self.e.ingest(block(3))
        self.e.flush(True)
        self.assertNotIn("pcmUpmixedBed", self.e.latest)

    def test_gap_nonfinite_reorder_and_no_double_count(self):
        self.e.ingest(block())
        self.e.ingest(block(2, value=float("nan")))
        self.e.ingest(block(3))
        self.assertFalse(self.e.ingest(block(3)))
        self.e.flush(True)
        s = self.e.latest
        self.assertEqual(s["taps"]["render-ready"]["coverage"]["validSamples"], 960)
        self.assertEqual(s["taps"]["render-ready"]["droppedBlocks"], 2)
        self.assertEqual(s["taps"]["render-ready"]["quality"], "gap")
        first = self.e.history()
        self.assertEqual(first, self.e.history())
        self.assertEqual(first["coverage"]["validSamples"], 960)
        self.assertEqual(self.e.invalid, 1)

    def test_epoch_segmentation_and_monotonic_stream(self):
        self.e.ingest(block(100))
        self.e.flush(True)
        first = copy.deepcopy(self.e.latest)
        self.now = 1.0
        self.e.ingest(block(0, 3, value=1.0))
        self.e.flush(True)
        contract.validate_stream([first, self.e.latest])
        self.assertEqual(self.e.history()["coverage"]["validSamples"], 480)
        self.assertEqual(self.e.history()["channels"][0]["sumSquares"], 480)
        self.assertFalse(self.e.ingest(block(102, 1)))

    def test_history_capacity_boundary_and_linear_energy(self):
        for second in range(3601):
            self.e.ingest(block(second * 100))
        self.assertEqual(len(self.e.buckets), 3600)
        h = self.e.history(3600)
        self.assertEqual(h["coverage"]["validSamples"], 3600 * 480)
        self.assertAlmostEqual(h["channels"][0]["meanSquare"], 0.25)
        self.assertAlmostEqual(h["channels"][0]["contribution"], 1 / 12)
        self.assertLessEqual(
            self.e.history(600)["coverage"]["validSamples"], 600 * 48000
        )

    def test_stale_invalid_queries_and_versions(self):
        self.e.ingest(block())
        self.now = 0.3
        self.assertEqual(self.e.status()["status"], "stale")
        for window in (1, True, 601):
            with self.assertRaises(ValueError):
                self.e.history(window)
        with self.assertRaises(ValueError):
            self.e.history(band="20-120")
        contract.validate(self.e.capabilities())
        contract.validate(self.e.layout())
        bad = self.e.capabilities()
        bad["schemaVersion"] = "0.1.0"
        with self.assertRaises(ValueError):
            contract.validate(bad)
        self.assertFalse(self.e.ingest(b"bad"))

    def test_snapshot_history_and_build_history_equivalence_and_isolation(self):
        def reference_history(engine, window=600, band="all"):
            end = (
                max(
                    (engine.last_end - engine.origin) * 10000, engine.us() - engine.base
                )
                if engine.epoch is not None
                else 0
            )
            start = max(0, end - window * 1000000)
            request_end = start + window * 1000000
            selected = [
                b
                for tag, b in engine.buckets.items()
                if tag * 1000000 >= start
                and (b["end"] - engine.origin) * 10000 <= request_end
            ]
            n = sum(b["n"] for b in selected)
            energy = [
                math.fsum(b["energy"][c] for b in selected)
                for c in range(engine.channel_count)
            ]
            total = math.fsum(energy)
            actual = None
            if selected:
                actual = dict(
                    start=engine.base
                    + (min(b["first"] for b in selected) - engine.origin) * 10000,
                    endExclusive=engine.base
                    + (max(b["end"] for b in selected) - engine.origin) * 10000,
                )
            return contract.validate(
                dict(
                    schemaVersion="0.3.0",
                    messageType="history",
                    dataOrigin="measured",
                    routeId=engine.route,
                    sessionId=engine.session,
                    streamEpoch=engine.epoch or 0,
                    layoutRevision=engine.layout_revision,
                    meterRevision="render-ready-linear-v1",
                    tap="render-ready",
                    sampleRate=48000,
                    band=band,
                    requestedWindowSeconds=window,
                    requestedRangeUs=dict(
                        start=engine.base + start,
                        endExclusive=engine.base + request_end,
                    ),
                    actualRangeUs=actual,
                    bucketWidthUs=1000000,
                    boundaryErrorUs=1000000,
                    coverage=contract.build_coverage(n, window * 48000),
                    channels=[
                        dict(
                            channelId=name,
                            sumSquares=energy[c],
                            validSamples=n,
                            samplePeak=max(
                                (b["peak"][c] for b in selected), default=None
                            ),
                            meanSquare=energy[c] / n if n else None,
                            energyIntegral=energy[c] / 48000,
                            contribution=energy[c] / total if total else 0,
                        )
                        for c, name in enumerate(engine.channels)
                    ],
                )
            )

        # 1. Empty history
        for window in (600, 3600):
            snap = self.e.snapshot_history(window)
            built = self.e.build_history(snap)
            self.assertEqual(built, reference_history(self.e, window))
            self.assertEqual(built, self.e.history(window))

        # 2. Partial history + active bucket mutation isolation
        self.e.ingest(block(0, value=0.25))
        self.e.ingest(block(1, value=0.5))
        partial_snap = self.e.snapshot_history(600)
        expected_partial = reference_history(self.e, 600)
        # Mutate the same newest bucket (tag 0) after taking the snapshot.
        self.e.ingest(block(2, value=0.9))
        self.assertEqual(self.e.build_history(partial_snap), expected_partial)
        self.assertEqual(self.e.history(600), reference_history(self.e, 600))

        # 3. Full 600s and 3600s histories across 3,601 seconds
        for second in range(1, 3601):
            self.e.ingest(block(second * 100, value=0.25 + (second % 5) * 0.05))
        self.now = 3601.0
        for window in (600, 3600):
            snap = self.e.snapshot_history(window)
            built = self.e.build_history(snap)
            self.assertEqual(built, reference_history(self.e, window))
            self.assertEqual(built, self.e.history(window))

        # 4. Epoch reset history
        self.now = 3602.0
        self.e.ingest(block(0, epoch=3, value=0.75))
        for window in (600, 3600):
            snap = self.e.snapshot_history(window)
            built = self.e.build_history(snap)
            self.assertEqual(built, reference_history(self.e, window))
            self.assertEqual(built, self.e.history(window))

        # 5. Invalid arguments raise ValueError in snapshot_history
        for window in (1, True, 601):
            with self.assertRaises(ValueError):
                self.e.snapshot_history(window)
        with self.assertRaises(ValueError):
            self.e.snapshot_history(band="20-120")

    def test_split_ingest_matches_direct_ingest_across_packet_cases(self):
        now_a = [0.0]
        now_b = [0.0]
        direct = Engine(clock=lambda: now_a[0], meter_backend="python")
        split = Engine(clock=lambda: now_b[0], meter_backend="python")
        split.session = direct.session

        def feed(raw, t):
            now_a[0] = now_b[0] = t
            direct_ok = direct.ingest(raw)
            prepared = split.prepare_ingest(raw)
            split_ok = split.commit_ingest(prepared)
            if split_ok:
                split.flush()
            self.assertEqual(split_ok, direct_ok)
            return direct_ok

        # 1. Valid silent block preserves float 0.0 peak values.
        self.assertTrue(feed(block(seq=0, epoch=1, value=0.0), 0.0))
        self.assertIs(type(direct.batch["peak"][0]), float)
        self.assertEqual(direct.batch["peak"][0], 0.0)
        self.assertIs(type(split.batch["peak"][0]), float)
        self.assertEqual(split.batch["peak"][0], 0.0)
        self.assertIs(type(split.buckets[0]["peak"][0]), float)
        self.assertEqual(split.buckets[0]["peak"][0], 0.0)

        # 2. Invalid short / malformed header packets.
        self.assertFalse(feed(b"bad", 0.01))
        self.assertFalse(feed(block(seq=1, epoch=2), 0.02))

        # 3. Valid v2 packet with UPMIX_METERS and invalid v2 UPMIX_METERS packet.
        valid_v2 = (
            HEADER.pack(b"NSPT", 2, 12, 480, 48000, 1, 1)
            + block(1, value=0.5)[32:]
            + UPMIX_METERS.pack(480 * 0.25**2, 0.25, *([0.0] * 14))
        )
        self.assertTrue(feed(valid_v2, 0.03))
        bad_upmix_v2 = (
            HEADER.pack(b"NSPT", 2, 12, 480, 48000, 1, 2)
            + block(2, value=0.25)[32:]
            + UPMIX_METERS.pack(float("nan"), 0.25, *([0.0] * 14))
        )
        self.assertTrue(feed(bad_upmix_v2, 0.04))

        # 4. Reordered same-epoch packet and non-finite sample packet.
        self.assertFalse(feed(block(seq=2, epoch=1, value=0.5), 0.05))
        self.assertTrue(feed(block(seq=4, epoch=1, value=float("nan")), 0.06))
        self.assertTrue(feed(block(seq=5, epoch=1, value=0.75), 0.12))

        self.assertEqual(split.latest, direct.latest)
        self.assertEqual(split.status(), direct.status())
        self.assertEqual(split.history(), direct.history())

        # 5. Epoch rollover resets state and rejects stale epoch packets.
        self.assertTrue(feed(block(seq=0, epoch=3, value=0.5), 0.20))
        self.assertFalse(feed(block(seq=10, epoch=1, value=0.5), 0.21))
        direct.flush(True)
        split.flush(True)
        self.assertEqual(split.latest, direct.latest)
        self.assertEqual(split.status(), direct.status())
        self.assertEqual(split.history(), direct.history())
        self.assertEqual(split.invalid, 4)
        self.assertEqual(split.reordered, 2)
        self.assertEqual(split.epoch, 3)

    def test_snapshot_history_bounds_bucket_copy_and_handles_stale_windows(self):
        now = [0.0]
        e = Engine(clock=lambda: now[0], output_layout="9.1.6")
        ch = e.channel_count
        self.assertEqual(ch, 16)

        def pack_916(seq, epoch=1, scale=0.25):
            samples = [scale + (c % 4) * 0.05 for c in range(ch) for _ in range(480)]
            return HEADER.pack(b"NSPT", 1, ch, 480, 48000, epoch, seq) + struct.pack(
                f"<{ch * 480}f", *samples
            )

        # Populate 3,600 retained buckets (tags 0..3599) directly via engine state,
        # then ingest a real block into the newest active bucket.
        e.epoch = 1
        e.origin = 0
        e.base = 0
        for sec in range(3600):
            seq = sec * 100
            e.buckets[sec] = dict(
                first=seq,
                end=seq + 1,
                n=480,
                energy=[480.0 * (0.2 + ((sec + c) % 5) * 0.05) ** 2 for c in range(ch)],
                peak=[0.2 + ((sec + c) % 5) * 0.05 for c in range(ch)],
            )
        e.next_seq = 3599 * 100 + 1
        e.last_end = e.next_seq
        now[0] = 3599.01
        self.assertEqual(len(e.buckets), 3600)

        snap600 = e.snapshot_history(600)
        self.assertLessEqual(len(snap600["buckets"]), 601)
        self.assertGreaterEqual(len(snap600["buckets"]), 599)
        before_mutation = e.build_history(snap600)

        # Mutate the active newest bucket (tag 3599) after taking snap600.
        self.assertTrue(e.ingest(pack_916(3599 * 100 + 1, scale=0.9)))
        self.assertEqual(e.build_history(snap600), before_mutation)

        # Full 3600s snapshot and legacy snapshot dict compatibility (no start/request_end).
        snap3600 = e.snapshot_history(3600)
        self.assertEqual(len(snap3600["buckets"]), 3600)
        legacy_snap = {
            k: snap3600[k]
            for k in (
                "epoch",
                "origin",
                "base",
                "last_end",
                "now_us",
                "window",
                "band",
                "buckets",
            )
        }
        self.assertEqual(e.build_history(snap3600), e.build_history(legacy_snap))

        # Stale stream: advance clock past all retained buckets so window is empty.
        now[0] = 5000.1
        stale_snap = e.snapshot_history(600)
        self.assertEqual(stale_snap["buckets"], [])
        stale_history = e.build_history(stale_snap)
        contract.validate(stale_history)
        self.assertIsNone(stale_history["actualRangeUs"])
        self.assertEqual(stale_history["coverage"]["validSamples"], 0)
        for channel in stale_history["channels"]:
            self.assertEqual(channel["sumSquares"], 0.0)
            self.assertIsNone(channel["samplePeak"])
            self.assertIsNone(channel["meanSquare"])

        # Cache key stays quantized by min_tag across sub-second clock ticks in a stale window
        # and only advances when crossing the next 1-second bucket boundary.
        stale_key = e.history_cache_key(600, "all")
        self.assertEqual(stale_key, Engine.history_cache_key_for_snapshot(stale_snap))
        now[0] = 5000.100001
        self.assertEqual(e.history_cache_key(600, "all"), stale_key)
        now[0] = 5000.999999
        self.assertEqual(e.history_cache_key(600, "all"), stale_key)
        now[0] = 5001.000001
        self.assertNotEqual(e.history_cache_key(600, "all"), stale_key)


if __name__ == "__main__":
    unittest.main()
