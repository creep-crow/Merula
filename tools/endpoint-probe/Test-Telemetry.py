# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Standard-library-only DLL integration tests; never installs Hook or touches audio devices."""

import argparse
import ctypes as C
import importlib.util
import json
import math
import os
from pathlib import Path
import struct
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
TAP_SCHEMA = "nsp-output-tap/0.2"
TAP_CAPACITY = 16
TAP_CHANNELS = 12
TAP_FRAMES = 480
TAP_SAMPLE_RATE = 48000
TAP_HEADER_FORMAT = "<4sHHIIQQ"
TAP_HEADER_BYTES = struct.calcsize(TAP_HEADER_FORMAT)
TAP_UPMIX_METER_BYTES = 8 * 16
TAP_WIRE_BYTES = TAP_HEADER_BYTES + TAP_CHANNELS * TAP_FRAMES * 4
TAP_BLOCK_BYTES = TAP_WIRE_BYTES + TAP_UPMIX_METER_BYTES

parser = argparse.ArgumentParser()
parser.add_argument(
    "--dll",
    type=Path,
    default=ROOT / "build/nsp-product/runtime/release/nsp_croksor.dll",
)
parser.add_argument(
    "--report", type=Path, help="Save the measured on/off equivalence report (no PCM)"
)
args, remaining = parser.parse_known_args()


def bind_dll(dll):
    for name, types, result in (
        ("nsp_pipeline_create", [C.c_uint32] * 4 + [C.c_char_p], C.c_void_p),
        (
            "nsp_pipeline_submit",
            [C.c_void_p, C.c_uint64, C.c_uint32, C.c_void_p, C.c_size_t],
            C.c_int32,
        ),
        ("nsp_pipeline_finish", [C.c_void_p, C.c_void_p, C.c_size_t], C.c_size_t),
        ("nsp_pipeline_telemetry_enable", [C.c_void_p, C.c_uint32], C.c_int32),
        (
            "nsp_pipeline_telemetry_read",
            [C.c_void_p, C.c_void_p, C.c_size_t],
            C.c_size_t,
        ),
        ("nsp_pipeline_tap_read", [C.c_void_p, C.c_void_p, C.c_size_t], C.c_size_t),
        ("nsp_pipeline_destroy", [C.c_void_p], None),
    ):
        fn = getattr(dll, name)
        fn.argtypes, fn.restype = types, result
    return dll


DLL = None


def get_dll():
    global DLL
    if DLL is None:
        DLL = bind_dll(C.CDLL(str(args.dll.resolve())))
    return DLL


def read_json(fn, handle):
    # A live status payload can grow between sizing and copying. Retry boundedly;
    # undersized reads return the new requirement and leave the buffer untouched.
    size = fn(handle, None, 0)
    for _ in range(8):
        if not 0 < size < 1024 * 1024:
            raise AssertionError(f"invalid native payload size {size}")
        buf = C.create_string_buffer(size)
        needed = fn(handle, buf, size)
        if needed <= size:
            return json.loads(buf.value)
        size = needed
    raise AssertionError("unstable native payload")


def packet(frames, amplitude):
    types = [2 << c for c in range(TAP_CHANNELS)]
    props = b"".join(
        struct.pack("<4I4f", c + 1, frames, typ, 4, 0.0, 0.0, -1.0, 1.0)
        for c, typ in enumerate(types)
    )
    pcm = b"".join(
        struct.pack(
            "<f", amplitude * (c + 1) / TAP_CHANNELS * math.sin(i * math.tau / 48)
        )
        for c in range(TAP_CHANNELS)
        for i in range(frames)
    )
    return props + pcm


def interleaved_block_to_planar_bytes(interleaved_bytes, seq):
    block_bytes = TAP_FRAMES * TAP_CHANNELS * 4
    base = seq * block_bytes
    return b"".join(
        interleaved_bytes[
            base + (frame * TAP_CHANNELS + channel) * 4 : base
            + (frame * TAP_CHANNELS + channel + 1) * 4
        ]
        for channel in range(TAP_CHANNELS)
        for frame in range(TAP_FRAMES)
    )


class TelemetryTests(unittest.TestCase):
    def setUp(self):
        self.dll = get_dll()
        self.temp = tempfile.TemporaryDirectory()
        self.handles = []
        self.previous = os.environ.pop("NSP_TELEMETRY", None)

    def tearDown(self):
        for handle in self.handles:
            self.dll.nsp_pipeline_destroy(handle)
        self.temp.cleanup()
        if self.previous is not None:
            os.environ["NSP_TELEMETRY"] = self.previous

    def create(self, name, frames=TAP_FRAMES):
        path = Path(self.temp.name) / f"{name}.f32"
        handle = self.dll.nsp_pipeline_create(frames, 64, 0, 1, str(path).encode())
        self.assertTrue(handle)
        self.handles.append(handle)
        return handle, path

    def submit(self, handle, seq, amplitude=1.0, frames=TAP_FRAMES):
        data = packet(frames, amplitude)
        self.assertEqual(
            self.dll.nsp_pipeline_submit(handle, seq, TAP_CHANNELS, data, len(data)), 0
        )

    def assert_tap_contract(
        self,
        tap,
        *,
        status,
        pool_allocated,
        published,
        dropped,
        consumed,
        block_bytes=TAP_BLOCK_BYTES,
    ):
        self.assertEqual(tap["schemaVersion"], TAP_SCHEMA)
        self.assertEqual(tap["status"], status)
        self.assertIs(tap["poolAllocated"], pool_allocated)
        self.assertEqual(tap["capacity"], TAP_CAPACITY)
        self.assertEqual(tap["blockBytes"], block_bytes)
        self.assertEqual(tap["publishedBlocks"], published)
        self.assertEqual(tap["poolDroppedBlocks"], dropped)
        self.assertEqual(tap["consumedBlocks"], consumed)

    def read_tap_block(self, handle):
        buf = C.create_string_buffer(TAP_WIRE_BYTES)
        length = self.dll.nsp_pipeline_tap_read(handle, buf, len(buf))
        if length == 0:
            return None
        self.assertEqual(length, TAP_WIRE_BYTES)
        raw = buf.raw[:length]
        header = struct.unpack_from(TAP_HEADER_FORMAT, raw, 0)
        return header, raw[TAP_HEADER_BYTES:]

    def test_raw_tap_and_audio_byte_equivalence(self):
        off, off_path = self.create("off")
        on, on_path = self.create("on")
        self.assert_tap_contract(
            read_json(self.dll.nsp_pipeline_telemetry_read, on),
            status="disabled",
            pool_allocated=False,
            published=0,
            dropped=0,
            consumed=0,
        )
        self.assertEqual(self.dll.nsp_pipeline_telemetry_enable(on, 1), 0)
        self.assert_tap_contract(
            read_json(self.dll.nsp_pipeline_telemetry_read, on),
            status="enabled",
            pool_allocated=True,
            published=0,
            dropped=0,
            consumed=0,
        )
        for seq in range(TAP_CAPACITY):
            self.submit(off, seq)
            self.submit(on, seq)
        off_report = read_json(self.dll.nsp_pipeline_finish, off)
        on_report = read_json(self.dll.nsp_pipeline_finish, on)
        self.assertTrue(off_report["passed"])
        self.assertTrue(on_report["passed"])
        off_bytes = off_path.read_bytes()
        on_bytes = on_path.read_bytes()
        self.assertEqual(off_bytes, on_bytes)
        self.assert_tap_contract(
            off_report["telemetry"],
            status="stopped",
            pool_allocated=False,
            published=0,
            dropped=0,
            consumed=0,
        )
        self.assert_tap_contract(
            on_report["telemetry"],
            status="stopped",
            pool_allocated=True,
            published=TAP_CAPACITY,
            dropped=0,
            consumed=0,
        )
        self.assertEqual(on_report["telemetryPublishMs"]["count"], TAP_CAPACITY)
        self.assertEqual(off_report["telemetryPublishMs"]["count"], 0)
        # Undersized tap_read queries return the required size without consuming or mutating.
        self.assertEqual(self.dll.nsp_pipeline_tap_read(on, None, 0), TAP_WIRE_BYTES)
        small = C.create_string_buffer(b"keep")
        self.assertEqual(
            self.dll.nsp_pipeline_tap_read(on, small, len(small)), TAP_WIRE_BYTES
        )
        self.assertEqual(small.value, b"keep")
        self.assert_tap_contract(
            read_json(self.dll.nsp_pipeline_telemetry_read, on),
            status="stopped",
            pool_allocated=True,
            published=TAP_CAPACITY,
            dropped=0,
            consumed=0,
        )
        for seq in range(TAP_CAPACITY):
            block = self.read_tap_block(on)
            self.assertIsNotNone(block)
            header, planar_pcm = block
            self.assertEqual(
                header,
                (b"NSPT", 1, TAP_CHANNELS, TAP_FRAMES, TAP_SAMPLE_RATE, 1, seq),
            )
            self.assertEqual(
                planar_pcm, interleaved_block_to_planar_bytes(on_bytes, seq)
            )
        self.assertIsNone(self.read_tap_block(on))
        self.assert_tap_contract(
            read_json(self.dll.nsp_pipeline_telemetry_read, on),
            status="stopped",
            pool_allocated=True,
            published=TAP_CAPACITY,
            dropped=0,
            consumed=TAP_CAPACITY,
        )
        if args.report:
            args.report.parent.mkdir(parents=True, exist_ok=True)
            args.report.write_text(
                json.dumps(
                    {
                        "scope": "Synthetic 12-static-object input through real ROAR; 16 blocks; no Hook/device or performance acceptance",
                        "dll": str(args.dll.resolve()),
                        "audioByteEquivalent": True,
                        "allTapBlocksMatchRenderedPcm": True,
                        "off": off_report,
                        "on": on_report,
                    },
                    indent=2,
                ),
                encoding="utf-8",
            )

    def test_runtime_toggle_pool_drop_and_read_buffer_contract(self):
        handle, _ = self.create("toggle")
        self.assertEqual(self.dll.nsp_pipeline_telemetry_enable(handle, 2), -1)
        self.assertEqual(self.dll.nsp_pipeline_telemetry_enable(handle, 1), 0)
        self.assertEqual(self.dll.nsp_pipeline_telemetry_enable(handle, 1), 0)
        self.assert_tap_contract(
            read_json(self.dll.nsp_pipeline_telemetry_read, handle),
            status="enabled",
            pool_allocated=True,
            published=0,
            dropped=0,
            consumed=0,
        )
        buf = C.create_string_buffer(b"keep")
        self.assertGreater(
            self.dll.nsp_pipeline_telemetry_read(handle, buf, len(buf)), len(buf)
        )
        self.assertEqual(buf.value, b"keep")
        self.assertEqual(self.dll.nsp_pipeline_telemetry_enable(handle, 0), 0)
        self.assert_tap_contract(
            read_json(self.dll.nsp_pipeline_telemetry_read, handle),
            status="disabled",
            pool_allocated=True,
            published=0,
            dropped=0,
            consumed=0,
        )
        self.assertEqual(self.dll.nsp_pipeline_tap_read(handle, None, 0), 0)
        self.assertEqual(self.dll.nsp_pipeline_telemetry_enable(handle, 1), 0)
        total_submitted = TAP_CAPACITY + 2
        for seq in range(total_submitted):
            self.submit(handle, seq, amplitude=0.0)
        report = read_json(self.dll.nsp_pipeline_finish, handle)
        self.assertTrue(report["passed"])
        self.assert_tap_contract(
            report["telemetry"],
            status="stopped",
            pool_allocated=True,
            published=TAP_CAPACITY,
            dropped=2,
            consumed=0,
        )
        self.assertEqual(report["telemetryPublishMs"]["count"], total_submitted)
        sample_format = f"<{TAP_CHANNELS * TAP_FRAMES}f"
        for seq in range(TAP_CAPACITY):
            block = self.read_tap_block(handle)
            self.assertIsNotNone(block)
            header, planar_pcm = block
            self.assertEqual(
                header,
                (b"NSPT", 1, TAP_CHANNELS, TAP_FRAMES, TAP_SAMPLE_RATE, 3, seq),
            )
            self.assertTrue(
                all(
                    sample == 0.0 for sample in struct.unpack(sample_format, planar_pcm)
                )
            )
        self.assertIsNone(self.read_tap_block(handle))
        self.assert_tap_contract(
            read_json(self.dll.nsp_pipeline_telemetry_read, handle),
            status="stopped",
            pool_allocated=True,
            published=TAP_CAPACITY,
            dropped=2,
            consumed=TAP_CAPACITY,
        )
        self.assertEqual(self.dll.nsp_pipeline_telemetry_enable(handle, 1), -1)

    def test_unsupported_frames_do_not_fail_audio(self):
        handle, _ = self.create("unsupported", frames=240)
        self.assert_tap_contract(
            read_json(self.dll.nsp_pipeline_telemetry_read, handle),
            status="unsupported",
            pool_allocated=False,
            published=0,
            dropped=0,
            consumed=0,
        )
        self.assertEqual(self.dll.nsp_pipeline_telemetry_enable(handle, 1), -1)
        self.submit(handle, 0, frames=240)
        report = read_json(self.dll.nsp_pipeline_finish, handle)
        self.assertTrue(report["passed"])
        self.assert_tap_contract(
            report["telemetry"],
            status="unsupported",
            pool_allocated=False,
            published=0,
            dropped=0,
            consumed=0,
        )
        self.assertEqual(self.dll.nsp_pipeline_tap_read(handle, None, 0), 0)

    def test_over_full_scale_remains_unclipped(self):
        handle, _ = self.create("over")
        self.assertEqual(self.dll.nsp_pipeline_telemetry_enable(handle, 1), 0)
        self.submit(handle, 0, amplitude=2.0)
        report = read_json(self.dll.nsp_pipeline_finish, handle)
        self.assertTrue(report["passed"])
        block = self.read_tap_block(handle)
        self.assertIsNotNone(block)
        header, planar_pcm = block
        self.assertEqual(
            header, (b"NSPT", 1, TAP_CHANNELS, TAP_FRAMES, TAP_SAMPLE_RATE, 1, 0)
        )
        channel_offset = (TAP_CHANNELS - 1) * TAP_FRAMES * 4
        ch11 = struct.unpack_from(f"<{TAP_FRAMES}f", planar_pcm, channel_offset)
        self.assertEqual(max(map(abs, ch11)), 2.0)

    def test_python_control_wrapper(self):
        spec = importlib.util.spec_from_file_location(
            "telemetry_control", ROOT / "tools/endpoint-probe/Native-Roar.py"
        )
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        pipeline = module.NativePipeline(Path(self.temp.name), args.dll.resolve())
        pipeline.prepare(TAP_FRAMES)
        try:
            with self.assertRaises(TypeError):
                pipeline.set_telemetry(1)
            pipeline.set_telemetry(True)
            self.assert_tap_contract(
                pipeline.telemetry(),
                status="enabled",
                pool_allocated=True,
                published=0,
                dropped=0,
                consumed=0,
            )
            record = {
                "block": "telemetry-test",
                "sequence": 0,
                "count": TAP_CHANNELS,
                "frames": [TAP_FRAMES] * TAP_CHANNELS,
            }
            pipeline.submit(record, packet(TAP_FRAMES, 1.0))
            pipeline.set_telemetry(False)
            self.assertEqual(pipeline.telemetry()["status"], "disabled")
        finally:
            result = pipeline.finish()
            self.assertTrue(result["passed"])
            self.assertEqual(result["telemetry"]["status"], "stopped")


if __name__ == "__main__":
    get_dll()
    unittest.main(argv=[__file__, *remaining])
