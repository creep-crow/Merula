"""Exercise the installed ABI shapes against the release DLL with an in-memory sink."""

import ctypes as c
import math
import os
import struct
import sys
import threading
import unittest

from test_pcm_ingress_unified import CROKSOR_DLL, NativeBinauralConfig

U32, F32, F64, PTR = c.c_uint32, c.c_float, c.c_double, c.c_void_p
RELEASE = c.CFUNCTYPE(None, PTR)
PUBLISH = c.CFUNCTYPE(
    c.c_int, PTR, c.c_uint64, c.POINTER(F32), U32, U32, U32, PTR, RELEASE
)
CEILING = 10 ** (-1 / 20)
FRAMES = 480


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
        config = c.POINTER(NativeBinauralConfig)
        dsp = c.POINTER(OutputV3)
        for name, args, result in [
            (
                "create_binaural_live",
                [U32, c.c_char_p, U32, config, U32, U32, PTR],
                PTR,
            ),
            ("set_native_pool_output", [PTR, dsp, PUBLISH, PTR], c.c_int),
            ("submit", [PTR, c.c_uint64, U32, c.c_char_p, c.c_size_t], c.c_int),
            ("update_output_dsp", [PTR, dsp], c.c_int),
            ("destroy", [PTR], None),
        ]:
            fn = getattr(cls.dll, "nsp_pipeline_" + name)
            fn.argtypes, fn.restype = args, result

    def capture(self, new_delay, release_ms, start):
        config = NativeBinauralConfig(
            size=c.sizeof(NativeBinauralConfig),
            version=1,
            mode=0,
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
        dsp = OutputV3(
            size=c.sizeof(OutputV3),
            version=3,
            channels=2,
            sample_rate=48000,
            limiter=1,
            lookahead_frames=480,
            master=1,
            ceiling=CEILING,
            release_ms=release_ms,
            trim=(F64 * 32)(*([1.0] * 32)),
        )
        self.assertEqual((config.size, dsp.size), (88, 17488))
        handle = self.dll.nsp_pipeline_create_binaural_live(
            8, b"", 0, c.byref(config), 0, 0, None
        )
        self.assertTrue(handle)
        ready = threading.Event()
        lengths, output = [], []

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
            self.assertEqual(
                self.dll.nsp_pipeline_set_native_pool_output(
                    handle, c.byref(dsp), collect, None
                ),
                0,
            )
            for seq in range(4):
                if seq == 1 + int(start != 0):
                    dsp.lookahead_frames = new_delay
                    self.assertEqual(
                        self.dll.nsp_pipeline_update_output_dsp(handle, c.byref(dsp)), 0
                    )
                packet = burst_packet(seq, start)
                ready.clear()
                self.assertEqual(
                    self.dll.nsp_pipeline_submit(handle, seq, 2, packet, len(packet)), 0
                )
                self.assertTrue(ready.wait(5), f"No callback for block {seq}")
        finally:
            self.dll.nsp_pipeline_destroy(handle)
        self.assertEqual(sum(n for n, _ in lengths), 4 * FRAMES + new_delay)
        self.assertTrue(all(0 < n <= FRAMES and c == 2 for n, c in lengths))
        self.assertTrue(all(map(math.isfinite, output)))
        self.assertEqual(output[::2], output[1::2])
        return output[::2]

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
