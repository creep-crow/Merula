"""Exercise the installed ABI shapes against the release DLL with an in-memory sink."""

from contextlib import contextmanager
import ctypes as c
import math
import os
from pathlib import Path
import random
import struct
import subprocess
import sys
import threading
import time
import unittest

from test_pcm_ingress_unified import CROKSOR_DLL, NativeBinauralConfig

U32, F32, F64, PTR = c.c_uint32, c.c_float, c.c_double, c.c_void_p
RELEASE = c.CFUNCTYPE(None, PTR)
PUBLISH = c.CFUNCTYPE(
    c.c_int, PTR, c.c_uint64, c.POINTER(F32), U32, U32, U32, PTR, RELEASE
)
CEILING = 10 ** (-1 / 20)
FRAMES = 480


class HeadphoneV2(NativeBinauralConfig):
    _fields_ = [("decoder", U32), ("near_field_dvf", U32)]


class HeadphoneV3(HeadphoneV2):
    _fields_ = [("flags", U32), ("prediction_us", U32)]


class HeadphoneV4(HeadphoneV3):
    _fields_ = [("decay_trim_s", F32), ("reserved", U32)]


class HeadphoneMetrics(c.Structure):
    _fields_ = [
        ("direct", U32),
        ("overflow", U32),
        ("beds", U32),
        ("fading", U32),
        ("age_us", c.c_uint64),
        ("ild_db", F32),
        ("ic", F32),
        ("mode", U32),
    ]


class PostDspLevels(c.Structure):
    _fields_ = [
        ("frames", c.c_uint64),
        ("over_frames", c.c_uint64),
        ("peak", F32),
        ("max_peak", F32),
    ]


class ReloadV4(c.Structure):
    _fields_ = [("size", U32), ("version", U32), ("dsp", PTR), ("binaural", PTR)]


class OutputV3(c.Structure):
    _fields_ = [
        ("size", U32),
        ("version", U32),
        ("channels", U32),
        ("sample_rate", U32),
        ("bypass", U32),
        ("limiter", U32),
        ("lookahead_frames", U32),
        ("reserved", U32),
        ("master", F64),
        ("ceiling", F64),
        ("release_ms", F64),
        ("trim", F64 * 32),
        ("delay_frames", U32 * 32),
        ("eq_enabled", U32),
        ("eq_global_count", U32),
        ("eq_preamp_db", F64),
        ("eq_global_bands", c.c_ubyte * (16 * 32)),
        ("eq_channel_counts", U32 * 32),
        ("eq_channel_bands", c.c_ubyte * (16 * 32 * 32)),
        ("mute_mask", U32),
        ("invert_mask", U32),
    ]


def headphone_config(version=1, mode=0):
    layout = {1: NativeBinauralConfig, 2: HeadphoneV2, 3: HeadphoneV3, 4: HeadphoneV4}[
        version
    ]
    settings = layout(
        size=c.sizeof(layout),
        version=version,
        mode=mode,
        max_direct=16,
        order=3,
        radius_mm=87.5,
        rt60=0.28,
        dimensions=(4.2, 5, 2.8),
        front_db=3,
        angle=30,
        feed=-4.5,
        cutoff=700,
        delay_us=220,
    )
    if version >= 2:
        settings.decoder = 1
        settings.near_field_dvf = 1
    if version == 3:
        settings.flags = 1
    return settings


def output_config(release_ms=50, lookahead=480):
    return OutputV3(
        size=c.sizeof(OutputV3),
        version=3,
        channels=2,
        sample_rate=48000,
        limiter=1,
        lookahead_frames=lookahead,
        master=1,
        ceiling=CEILING,
        release_ms=release_ms,
        trim=(F64 * 32)(*([1.0] * 32)),
    )


def burst_packet(block: int, start: int) -> bytes:
    # Identical L/R bypass the side filter. The old delay tap will see
    # this 12 kHz burst after it has disappeared from the shorter queue.
    samples = [
        (0.84 if i % 4 < 2 else -0.84) if start <= i < start + 180 else 0.0
        for i in range(block * FRAMES, (block + 1) * FRAMES)
    ]
    header = b"".join(
        struct.pack("<4I4f", ch + 1, FRAMES, 2 << ch, 5, 0, 0, 0, 1) for ch in range(2)
    )
    return header + 2 * struct.pack("<480f", *samples)


def moving_packets(count, blocks=48):
    """Deterministic, independent probes. Rotate the loudest slots every 120 ms."""
    rng = random.Random(33058)
    for block in range(blocks):
        headers, planes = [], []
        for slot in range(count):
            az = math.tau * slot / count + block * 0.072
            el = math.radians(55 * math.sin(0.42 * slot + block * 0.045))
            radius = 0.65 + 0.5 * (math.cos(slot * 0.8) + 1)
            x = math.sin(az) * math.cos(el) * radius
            y = math.sin(el) * radius
            z = -math.cos(az) * math.cos(el) * radius
            level = 0.013 if (slot + 8 * (block // 12)) % count < 16 else 0.0005
            headers.append(struct.pack("<4I4f", slot + 1, FRAMES, 1, 5, x, y, z, 1))
            samples = (level * rng.uniform(-1, 1) for _ in range(FRAMES))
            planes.append(struct.pack(f"<{FRAMES}f", *samples))
        yield b"".join(headers + planes)


def annex_peak(pcm: list[float]) -> float:
    # BS.1770 Annex 2 in time order. Include both boundaries and the
    # reconstruction filter's tail. This meter never reads the DSP detector.
    half = (
        14,
        -239,
        -155,
        -68,
        90,
        240,
        271,
        122,
        -161,
        -424,
        -477,
        -218,
        272,
        730,
        832,
        390,
        -487,
        -1364,
        -1641,
        -838,
        1125,
        3810,
        6388,
        7964,
    )
    taps = half + half[::-1]
    out = [0.0] * (4 * len(pcm) + len(taps))
    for i, sample in enumerate(pcm):
        if sample:
            for j, tap in enumerate(taps):
                out[4 * i + j] += sample * (tap / 8192)
    return max(map(abs, out))


@unittest.skipUnless(
    sys.platform == "win32" and CROKSOR_DLL.is_file(),
    "Requires the Windows release DLL",
)
class HeadphoneOutputTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with os.add_dll_directory(str(CROKSOR_DLL.parent)):
            cls.dll = c.CDLL(str(CROKSOR_DLL))
        dsp = c.POINTER(OutputV3)
        for name, args, result in [
            ("binaural_capabilities", [], U32),
            (
                "create_binaural_live",
                [U32, c.c_char_p, U32, PTR, U32, U32, PTR],
                PTR,
            ),
            ("update_binaural_config", [PTR, PTR], c.c_int),
            ("binaural_metrics", [PTR, c.POINTER(HeadphoneMetrics)], c.c_int),
            ("post_dsp_levels_v1", [PTR, c.POINTER(PostDspLevels)], c.c_int),
            ("finish", [PTR, PTR, c.c_size_t], c.c_size_t),
            ("set_native_pool_output", [PTR, dsp, PUBLISH, PTR], c.c_int),
            ("submit", [PTR, c.c_uint64, U32, c.c_char_p, c.c_size_t], c.c_int),
            (
                "submit_timed",
                [PTR, c.c_uint64, U32, c.c_char_p, c.c_size_t, c.c_uint64],
                c.c_int,
            ),
            ("input", [PTR, U32], PTR),
            (
                "submit_input_leased",
                [PTR, c.c_uint64, U32, c.c_char_p, c.c_size_t, c.c_uint64, c.c_uint64],
                c.c_int,
            ),
            ("update_output_dsp", [PTR, dsp], c.c_int),
            ("prepare_output_reload", [PTR, PTR, PTR, c.POINTER(PTR)], c.c_int),
            ("commit_output_reload", [PTR], c.c_int),
            ("discard_output_reload", [PTR], None),
            ("destroy", [PTR], None),
        ]:
            fn = getattr(cls.dll, "nsp_pipeline_" + name)
            fn.argtypes, fn.restype = args, result

    def test_release_embeds_one_copy_of_the_measured_head(self):
        root = Path(__file__).resolve().parents[1]
        h7 = (root / "binaural-renderer/data/sadie-h7.sofa").read_bytes()
        self.assertEqual(CROKSOR_DLL.read_bytes().count(h7), 1)

    def test_runtime_dll_is_not_hardlinked_to_cargo_cache(self):
        self.assertEqual(CROKSOR_DLL.stat().st_nlink, 1)

    @contextmanager
    def session(self, config, dsp, *, lane=None, compact=False):
        self.assertEqual(config.size, {1: 88, 2: 96, 3: 104, 4: 112}[config.version])
        self.assertEqual(dsp.size, 17488)
        handle = self.dll.nsp_pipeline_create_binaural_live(
            8, b"", 0, c.byref(config), lane is not None, compact, None
        )
        self.assertTrue(handle)
        ready = threading.Event()
        lengths, output = [], []
        seq = 0

        def submit(packet, count, *, reject=False, timed=False, lease=1):
            nonlocal seq
            ready.clear()
            args = (seq, count, packet, len(packet))
            if lane is not None:
                stamp = 0 if lane >= 8 else first_ns + seq * 10_000_000
                rc = self.dll.nsp_pipeline_submit_input_leased(
                    target, *args, stamp, lease
                )
            elif timed:
                rc = self.dll.nsp_pipeline_submit_timed(
                    handle, *args, first_ns + seq * 10_000_000
                )
            else:
                rc = self.dll.nsp_pipeline_submit(handle, *args)
            self.assertEqual(rc, -1 if reject else 0)
            if reject:
                return
            self.assertTrue(ready.wait(5), f"No callback for block {seq}")
            seq += 1

        @PUBLISH
        def collect(context, first, data, frames, channels, tail, token, release):
            try:
                lengths.append((frames, channels))
                if channels == 2 and frames <= FRAMES and data:
                    output.extend(data[: frames * 2])
            finally:
                release(token)
                ready.set()
            return 0

        try:
            if lane is not None:
                target = self.dll.nsp_pipeline_input(handle, lane)
                self.assertTrue(target)
            # Windows perf_counter_ns and the bridge both use QPC. Keep
            # contiguous capture periods even if the test runner is delayed.
            first_ns = time.perf_counter_ns() - 1_000_000_000
            self.assertEqual(
                self.dll.nsp_pipeline_set_native_pool_output(
                    handle, c.byref(dsp), collect, None
                ),
                0,
            )
            yield handle, submit, output
        finally:
            self.dll.nsp_pipeline_destroy(handle)
        self.assertTrue(all(0 < n <= FRAMES and c == 2 for n, c in lengths))
        self.assertEqual(sum(n for n, _ in lengths) * 2, len(output))
        self.assertTrue(all(map(math.isfinite, output)))

    def test_phase2_headers_reject_wrong_sizes_flags_and_missing_assets(self):
        self.assertEqual(self.dll.nsp_pipeline_binaural_capabilities() & 0x7F, 0x7F)
        self.assertEqual(
            (HeadphoneV3.flags.offset, HeadphoneV3.prediction_us.offset), (96, 100)
        )
        self.assertEqual(
            (HeadphoneV4.decay_trim_s.offset, HeadphoneV4.reserved.offset), (104, 108)
        )
        params = headphone_config(3)
        params.prediction_us = 4000
        with self.session(params, output_config(lookahead=48)) as (handle, submit, pcm):
            for version, size, flags in [
                (3, 96, 1),
                (3, 112, 1),
                (4, 104, 2),
                (4, 112, 2),
                (3, 104, 3),
            ]:
                invalid = headphone_config(4)
                invalid.version, invalid.size, invalid.flags = version, size, flags
                self.assertEqual(
                    self.dll.nsp_pipeline_update_binaural_config(
                        handle, c.byref(invalid)
                    ),
                    -1,
                )
            submit(burst_packet(0, 0), 2)
            self.assertTrue(any(abs(x) > 0.01 for x in pcm))

    @unittest.skipUnless(
        os.environ.get("MERULA_TEST_SRIR_SOFA"), "external measured room"
    )
    def test_phase2_wdr_in_memory_preserves_direction_and_drain_across_transport_hops(
        self,
    ):
        # The two sources have the same legacy stereo pan. Their responses
        # in the measured room differ despite that identical downmix.
        path = Path(os.environ["MERULA_TEST_SRIR_SOFA"]).resolve(strict=True)
        samples = struct.pack("<f", 0.25) + bytes(4 * (FRAMES - 1))

        def render(kind, version):
            params = headphone_config(version, mode=2)
            params.brir = str(path).encode("utf-8")
            dsp = output_config(lookahead=48)
            dsp.limiter = 0
            data = struct.pack("<4I4f", 1, FRAMES, kind, 5, 0, 0, 0, 1) + samples
            with self.session(params, dsp) as (handle, submit, output):
                submit(data, 1)
                self.assertGreater(self.dll.nsp_pipeline_finish(handle, None, 0), 0)
            self.assertGreater(len(output), 2 * 16_000)
            self.assertGreater(max(map(abs, output)), 1e-4)
            self.assertGreater(sum(x * x for x in output[2 * 2448 :]), 1e-10)
            return output

        front = render(8, 2)
        back = render(131072, 2)
        self.assertGreater(
            max(abs(a - b) for a, b in zip(front, back, strict=True)), 1e-4
        )
        for kind, expected in [(8, front), (131072, back)]:
            timed = render(kind, 3)
            self.assertEqual(len(timed), len(expected))
            self.assertLess(
                max(abs(a - b) for a, b in zip(timed, expected, strict=True)), 1e-6
            )

    def test_post_dsp_levels_are_per_pipeline_and_include_bypass_and_tails(self):
        self.assertEqual(c.sizeof(PostDspLevels), 24)
        self.assertEqual(c.alignment(PostDspLevels), 8)
        read = self.dll.nsp_pipeline_post_dsp_levels_v1
        sentinel = PostDspLevels(101, 102, 103, 104)

        def unavailable(handle):
            out = PostDspLevels.from_buffer_copy(sentinel)
            self.assertNotEqual(read(handle, c.byref(out)), 0)
            self.assertEqual(bytes(out), bytes(sentinel))

        def compare(handle, pcm, *, final=False):
            frames = len(pcm) // 2
            if not final:
                frames -= frames % 4800
            if not frames:
                unavailable(handle)
                return
            start = (frames - 1) // 4800 * 4800
            view = pcm[: frames * 2]
            out = PostDspLevels()
            self.assertEqual(read(handle, c.byref(out)), 0)
            self.assertEqual(out.frames, frames)
            self.assertEqual(out.peak, max(map(abs, view[2 * start :])))
            self.assertEqual(out.max_peak, max(map(abs, view)))
            self.assertEqual(
                out.over_frames,
                sum(
                    max(abs(left), abs(right)) > 1
                    for left, right in zip(view[::2], view[1::2])
                ),
            )

        unavailable(None)
        cfg = headphone_config(2, mode=1)
        cfg.match_loudness = 1
        cfg.externalization = 0.65
        limited = output_config(lookahead=48)
        bypassed = output_config(lookahead=48)
        bypassed.bypass = 1
        bypassed.master = 10 ** (-10 / 20)
        # Both pipelines see the same coherent stereo input. The native
        # pool delivers different samples after the two processing paths.
        wave = struct.pack(
            "<480f", *(0.95 * math.sin(math.tau * i / 12) for i in range(FRAMES))
        )
        with (
            self.session(cfg, limited, lane=8) as a,
            self.session(cfg, bypassed, lane=8, compact=True) as b,
        ):
            for handle, _, _ in (a, b):
                unavailable(handle)
                self.assertNotEqual(read(handle, None), 0)
            for seq in range(21):
                header = b"".join(
                    struct.pack(
                        "<4I4f", i + 1, FRAMES, 2 << i, 5 if seq == 0 else 0, 0, 0, 0, 1
                    )
                    for i in range(2)
                )
                for handle, submit, pcm in (a, b):
                    submit(header + wave * 2, 2)
                    if seq in (8, 9, 19, 20):
                        compare(handle, pcm)
            self.assertLessEqual(max(map(abs, a[2])), CEILING + 1e-6)
            self.assertGreater(max(map(abs, b[2])), 1.0)
            for handle, _, pcm in (a, b):
                self.assertGreater(self.dll.nsp_pipeline_finish(handle, None, 0), 0)
                self.assertGreater(len(pcm), 21 * FRAMES * 2)
                compare(handle, pcm, final=True)
            self.assertEqual(len(a[2]) - len(b[2]), 2 * limited.lookahead_frames)

    def test_rejected_packets_leave_binaural_history_and_leases_untouched(self):
        def row(kind, *, x=-0.4, flags=5, last=0.25, frames=FRAMES):
            return (
                struct.pack("<4I4f", 1, frames, kind, flags, x, 0, -1, 0),
                bytes(4 * (FRAMES - 1)) + struct.pack("<f", last),
            )

        def pack(*rows):
            return b"".join(header for header, _ in rows) + b"".join(
                pcm for _, pcm in rows
            )

        def run(lane, compact, corrupt):
            cfg = headphone_config(2, mode=1)
            kind = 2 if lane == 8 else 1
            with self.session(
                cfg, output_config(lookahead=48), lane=lane, compact=compact
            ) as (_, submit, pcm):
                # Treat the unknown record as opaque. Its PCM still occupies
                # one plane before the active object or front-left speaker.
                unknown = row(1 << 31, x=math.nan, frames=0, last=math.nan)
                submit(pack(unknown, row(kind)), 2)
                if corrupt:
                    invalid = [
                        (row(kind, last=math.nan),),
                        (row(kind, last=1.1e10),),
                        (row(kind, frames=FRAMES - 1),),
                        (row(2), row(2)),
                        (row(2, last=8e9), row(262_144, last=8e9)),
                        (row(kind), row(8, last=math.inf)),
                    ]
                    if kind == 1:
                        invalid.append((row(1, x=-1_000_001),))
                    if lane is None:
                        invalid.append((row(1, flags=1),))
                    for i, rows in enumerate(invalid):
                        # A failed packet must not advance the clock, consume
                        # a newer lease or erase the old object's coordinates.
                        submit(
                            pack(*rows),
                            len(rows),
                            reject=True,
                            timed=i % 2 == 1,
                            lease=(1 << 63) | 2,
                        )
                # Reuse the previous position and compare with an explicit
                # refresh. A finite unused coordinate is not an update.
                repeat = row(kind, x=1e20, flags=0) if corrupt else row(kind, flags=4)
                submit(pack(unknown, repeat), 2)
                submit(pack(row(2), row(262_144)), 2)
            self.assertGreater(max(map(abs, pcm[2 * FRAMES : 4 * FRAMES])), 1e-4)
            return pcm

        for lane, compact in (
            (None, False),
            (0, False),
            (0, True),
            (8, False),
            (8, True),
        ):
            with self.subTest(lane=lane, compact=compact):
                self.assertEqual(run(lane, compact, True), run(lane, compact, False))

    def capture(self, new_delay, release_ms, start):
        dsp = output_config(release_ms)
        with self.session(headphone_config(), dsp) as (handle, submit, output):
            for seq in range(4):
                if seq == 1 + int(start != 0):
                    dsp.lookahead_frames = new_delay
                    self.assertEqual(
                        self.dll.nsp_pipeline_update_output_dsp(handle, c.byref(dsp)), 0
                    )
                submit(burst_packet(seq, start), 2)
        self.assertEqual(len(output) // 2, 4 * FRAMES + new_delay)
        self.assertEqual(output[::2], output[1::2])
        return output[::2]

    def test_v1_and_v2_use_the_same_measured_head(self):
        self.assertEqual(self.dll.nsp_pipeline_binaural_capabilities() & 7, 7)
        self.assertEqual(
            (HeadphoneV2.decoder.offset, HeadphoneV2.near_field_dvf.offset), (88, 92)
        )
        self.assertEqual(c.sizeof(HeadphoneMetrics), 40)
        # A frontal impulse preserves the measured subject's interaural differences.
        header = struct.pack("<4I4f", 1, FRAMES, 1, 5, 0, 0, -1, 1)
        packet = header + struct.pack("<f", 0.25) + bytes(4 * (FRAMES - 1))
        outputs = []
        for version in (1, 2):
            config = headphone_config(version, mode=1)
            with self.session(config, output_config(lookahead=48)) as (
                handle,
                submit,
                pcm,
            ):
                metrics = HeadphoneMetrics(direct=999)
                self.assertEqual(
                    self.dll.nsp_pipeline_binaural_metrics(handle, c.byref(metrics)), -1
                )
                self.assertEqual(metrics.direct, 999)
                submit(packet, 1)
                self.assertEqual(
                    self.dll.nsp_pipeline_binaural_metrics(handle, c.byref(metrics)), 0
                )
                self.assertEqual(
                    (metrics.mode, metrics.direct, metrics.age_us), (1, 1, 0)
                )
            self.assertGreater(
                max(abs(left - right) for left, right in zip(pcm[::2], pcm[1::2])), 1e-5
            )
            outputs.append(pcm)
        self.assertEqual(outputs[0], outputs[1])

    def test_v2_decoder_and_order_affect_the_bus_but_leave_direct_objects_alone(self):
        count = 24
        # Allow 12 blocks for the W1-1 rate-limited 24 -> 0 K ramp plus 6 blocks
        # for the 60 ms A/B migration fade so the HOA bus clip is fully settled.
        packets = list(moving_packets(count, blocks=60))
        changes = {12: (0, 1), 34: (8, 1), 42: (16, 1), 48: (16, 0), 54: (16, 1)}
        direct, bus = [], []
        modes = ((1, 3), (1, 4), (0, 3), (0, 4))
        for decoder, order in modes:
            config = headphone_config(2, mode=1)
            config.max_direct, config.decoder, config.order = count, decoder, order
            with self.session(config, output_config(lookahead=48)) as (
                handle,
                submit,
                pcm,
            ):
                metrics = HeadphoneMetrics()
                for block, packet in enumerate(packets):
                    if block in changes:
                        config.max_direct, config.mode = changes[block]
                        self.assertEqual(
                            self.dll.nsp_pipeline_update_binaural_config(
                                handle, c.byref(config)
                            ),
                            0,
                        )
                    submit(packet, count)
                    self.assertEqual(
                        self.dll.nsp_pipeline_binaural_metrics(
                            handle, c.byref(metrics)
                        ),
                        0,
                    )
                    self.assertEqual(metrics.mode, config.mode)
                    if block in (10, 31, 39, 47, 58):
                        k = config.max_direct
                        self.assertEqual(
                            (metrics.direct, metrics.overflow), (k, count - k)
                        )
                    # The ABI flag describes mode fades, not individual migrations.
                    if block in (48, 50, 54, 58):
                        self.assertEqual(metrics.fading, int(block in (48, 54)))
                self.assertEqual(len(pcm), len(packets) * 2 * FRAMES)
            # Exclude startup, the K-ramp + 60 ms migration and the shutdown drain.
            direct.append(pcm[4 * 2 * FRAMES : 11 * 2 * FRAMES])
            bus.append(pcm[30 * 2 * FRAMES : 33 * 2 * FRAMES])

        # Use G2's numerical residual to distinguish a connected selector from
        # roundoff. Perceptual quality is measured in the renderer tests.
        for clips, identical in ((direct, True), (bus, False)):
            for i, reference in enumerate(clips):
                energy = sum(x * x for x in reference)
                self.assertGreater(energy, 0)
                for j, other in enumerate(clips[:i]):
                    diff = sum(
                        (x - y) ** 2 for x, y in zip(reference, other, strict=True)
                    )
                    self.assertEqual(
                        diff < energy * 10 ** (-110 / 10),
                        identical,
                        f"direct={identical}, decoder/order {modes[i]} vs {modes[j]}",
                    )

    def test_v2_coordinated_reload_preserves_mode_and_gain_on_rejection(self):
        self.assertEqual(self.dll.nsp_pipeline_binaural_capabilities() & 6, 6)
        self.assertEqual(c.sizeof(ReloadV4), 24)
        # LFE bypasses both decoders. Its steady level isolates the DSP master.
        packet = (
            struct.pack("<4I4f", 1, FRAMES, 16, 5, 0, 0, 0, 1)
            + struct.pack("<f", 0.125) * FRAMES
        )
        initial = headphone_config(2)
        initial.decoder = 0  # MagLS-PC, distinct from the implicit v1 decoder.
        with self.session(initial, output_config(lookahead=48)) as (
            handle,
            submit,
            pcm,
        ):
            next_dsp = output_config(lookahead=48)
            next_dsp.master = 0.5
            next_head = headphone_config(2, mode=1)
            next_head.near_field_dvf = 0
            next_head.order = 4
            next_head.radius_mm = 95

            def prepare(expected):
                request = ReloadV4(24, 4, c.addressof(next_dsp), c.addressof(next_head))
                prepared = PTR(1)
                rc = self.dll.nsp_pipeline_prepare_output_reload(
                    handle, c.byref(request), None, c.byref(prepared)
                )
                self.assertEqual(rc, expected)
                self.assertEqual(bool(prepared), expected == 0)
                return prepared

            def check(mode, level):
                for _ in range(8):
                    submit(packet, 1)
                metrics = HeadphoneMetrics()
                self.assertEqual(
                    self.dll.nsp_pipeline_binaural_metrics(handle, c.byref(metrics)), 0
                )
                self.assertEqual(metrics.mode, mode)
                self.assertGreaterEqual(len(pcm), 2 * FRAMES)
                for sample in pcm[-2:]:
                    self.assertAlmostEqual(sample, level, delta=1e-5)

            check(0, 0.125)
            for changed_decoder in (headphone_config(1), next_head):
                self.assertEqual(
                    self.dll.nsp_pipeline_update_binaural_config(
                        handle, c.byref(changed_decoder)
                    ),
                    -1,
                )
            prepare(-109)
            check(0, 0.125)
            next_head.decoder = initial.decoder
            # Device-rate options must never change the 48 kHz source DSP.
            for rate in (44100, 96000):
                next_dsp.sample_rate = rate
                prepare(-22)
                check(0, 0.125)
            next_dsp.sample_rate = 48000
            self.dll.nsp_pipeline_discard_output_reload(prepare(0))
            check(0, 0.125)
            prepared = prepare(0)
            # Prepared settings are owned by the bridge after prepare returns.
            next_dsp.master, next_head.mode = 1, 0
            self.assertEqual(self.dll.nsp_pipeline_commit_output_reload(prepared), 0)
            check(1, 0.0625)

    def test_burst_on_both_sides_of_a_live_lookahead_change(self):
        for release_ms in (0, 1, 50):
            for delay in (48, 96, 240, 480):
                # At 432 the shared 48-frame render delay places the first
                # old-tap sample precisely at the next change boundary.
                for start in (0, FRAMES - 48):
                    with self.subTest(release_ms=release_ms, delay=delay, start=start):
                        pcm = self.capture(delay, release_ms, start)
                        first = start + 48 + FRAMES
                        self.assertEqual(pcm[:first], [0.0] * first)
                        self.assertGreater(abs(pcm[first]), 0.3)
                        self.assertLessEqual(annex_peak(pcm), CEILING)

    def test_dll_unload_after_pipeline_pool_cycle_does_not_crash(self):
        script = """
import ctypes as c
import os
from pathlib import Path
import struct
import sys
import threading
import time

dll_path = Path(sys.argv[1])
U32, F32, F64, PTR = c.c_uint32, c.c_float, c.c_double, c.c_void_p
RELEASE = c.CFUNCTYPE(None, PTR)
PUBLISH = c.CFUNCTYPE(
    c.c_int, PTR, c.c_uint64, c.POINTER(F32), U32, U32, U32, PTR, RELEASE
)

class NativeBinauralConfig(c.Structure):
    _fields_ = [
        ("size", U32),
        ("version", U32),
        ("mode", U32),
        ("max_direct", U32),
        ("order", U32),
        ("radius_mm", F32),
        ("rt60", F32),
        ("dimensions", F32 * 3),
        ("front_db", F32),
        ("angle", F32),
        ("feed", F32),
        ("cutoff", F32),
        ("delay_us", F32),
        ("sofa", c.c_char_p),
        ("brir", c.c_char_p),
        ("hptf", c.c_char_p),
        ("hptf_compensation_db", F32),
        ("equal_loudness_match", U32),
    ]

class OutputV3(c.Structure):
    _fields_ = [
        ("size", U32),
        ("version", U32),
        ("channels", U32),
        ("sample_rate", U32),
        ("bypass", U32),
        ("limiter", U32),
        ("lookahead_frames", U32),
        ("reserved", U32),
        ("master", F64),
        ("ceiling", F64),
        ("release_ms", F64),
        ("trim", F64 * 32),
        ("delay_frames", U32 * 32),
        ("eq_enabled", U32),
        ("eq_global_count", U32),
        ("eq_preamp_db", F64),
        ("eq_global_bands", c.c_ubyte * (16 * 32)),
        ("eq_channel_counts", U32 * 32),
        ("eq_channel_bands", c.c_ubyte * (16 * 32 * 32)),
        ("mute_mask", U32),
        ("invert_mask", U32),
    ]

kernel32 = c.WinDLL("kernel32", use_last_error=True)
kernel32.FreeLibrary.argtypes = [PTR]
kernel32.FreeLibrary.restype = c.c_int
kernel32.GetModuleHandleW.argtypes = [c.c_wchar_p]
kernel32.GetModuleHandleW.restype = PTR

packet = (
    struct.pack("<4I4f", 1, 480, 16, 5, 0, 0, 0, 1)
    + struct.pack("<f", 0.125) * 480
)

for cycle in range(2):
    with os.add_dll_directory(str(dll_path.parent)):
        dll = c.CDLL(str(dll_path))
    dll.nsp_pipeline_create_binaural_live.argtypes = [
        U32, c.c_char_p, U32, PTR, U32, U32, PTR
    ]
    dll.nsp_pipeline_create_binaural_live.restype = PTR
    dll.nsp_pipeline_set_native_pool_output.argtypes = [
        PTR, c.POINTER(OutputV3), PUBLISH, PTR
    ]
    dll.nsp_pipeline_set_native_pool_output.restype = c.c_int
    dll.nsp_pipeline_submit.argtypes = [
        PTR, c.c_uint64, U32, c.c_char_p, c.c_size_t
    ]
    dll.nsp_pipeline_submit.restype = c.c_int
    dll.nsp_pipeline_finish.argtypes = [PTR, PTR, c.c_size_t]
    dll.nsp_pipeline_finish.restype = c.c_size_t
    dll.nsp_pipeline_destroy.argtypes = [PTR]
    dll.nsp_pipeline_destroy.restype = None

    cfg = NativeBinauralConfig(
        size=c.sizeof(NativeBinauralConfig),
        version=1,
        mode=0,
        max_direct=16,
        order=3,
        radius_mm=87.5,
        rt60=0.28,
        dimensions=(4.2, 5.0, 2.8),
        front_db=3.0,
        angle=30.0,
        feed=-4.5,
        cutoff=700.0,
        delay_us=220.0,
    )
    dsp = OutputV3(
        size=c.sizeof(OutputV3),
        version=3,
        channels=2,
        sample_rate=48000,
        limiter=1,
        lookahead_frames=48,
        master=1.0,
        ceiling=0.89,
        release_ms=50.0,
        trim=(F64 * 32)(*([1.0] * 32)),
    )
    ready = threading.Event()
    @PUBLISH
    def on_publish(_ctx, _first, _pcm, frames, channels, tail, token, release):
        if tail == 0 and frames > 0 and channels == 2:
            ready.set()
        release(token)
        return 0

    pipe = dll.nsp_pipeline_create_binaural_live(
        8, b"", 0, c.byref(cfg), 0, 0, None
    )
    assert pipe, f"cycle {cycle}: failed to create pipeline"
    assert (
        dll.nsp_pipeline_set_native_pool_output(pipe, c.byref(dsp), on_publish, None)
        == 0
    )
    for seq in range(4):
        assert dll.nsp_pipeline_submit(pipe, seq, 1, packet, len(packet)) == 0
    assert ready.wait(5.0), f"cycle {cycle}: timed out waiting for published PCM"
    assert dll.nsp_pipeline_finish(pipe, None, 0) > 0
    dll.nsp_pipeline_destroy(pipe)

    handle = dll._handle
    del dll
    assert kernel32.FreeLibrary(handle) != 0, f"cycle {cycle}: FreeLibrary failed"
    assert (
        kernel32.GetModuleHandleW(str(dll_path)) is None
    ), f"cycle {cycle}: nsp_croksor.dll remained mapped after FreeLibrary"
    time.sleep(0.25)
"""
        result = subprocess.run(
            [sys.executable, "-c", script, str(CROKSOR_DLL)],
            check=False,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(
            result.returncode,
            0,
            f"DLL unload cycle crashed/failed (rc={result.returncode}):\n"
            f"stdout:\n{result.stdout}\nstderr:\n{result.stderr}",
        )
