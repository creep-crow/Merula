"""Unit tests for modules/croksor/_test_harness.py."""

from __future__ import annotations

import ctypes as C
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest

_MODULE_DIR = str(Path(__file__).resolve().parent)
if _MODULE_DIR not in sys.path:
    sys.path.insert(0, _MODULE_DIR)

import _test_harness  # noqa: E402


class _FakeFunc:
    def __init__(self) -> None:
        self.argtypes = None
        self.restype = None


def _make_fake_dll(names) -> SimpleNamespace:
    return SimpleNamespace(**{name: _FakeFunc() for name in names})


class CroksorHarnessTests(unittest.TestCase):
    def test_bind_packet_api_sets_canonical_signatures(self) -> None:
        dll = _make_fake_dll(_test_harness.PACKET_SIGNATURES.keys())
        _test_harness.bind_packet_api(dll, required=True)

        self.assertEqual(
            dll.nsp_packet_create.argtypes,
            [C.c_uint32] * 5 + [C.c_double],
        )
        self.assertIs(dll.nsp_packet_create.restype, C.c_void_p)
        self.assertEqual(
            dll.nsp_packet_render.argtypes,
            [
                C.c_void_p,
                C.c_uint64,
                C.c_uint32,
                C.c_char_p,
                C.c_size_t,
                C.POINTER(C.c_float),
                C.c_size_t,
            ],
        )
        self.assertIs(dll.nsp_packet_render.restype, C.c_int)
        self.assertEqual(dll.nsp_packet_destroy.argtypes, [C.c_void_p])

    def test_bind_pipeline_api_handles_full_and_partial_legacy_dlls(self) -> None:
        full = _make_fake_dll(_test_harness.PIPELINE_SIGNATURES.keys())
        _test_harness.bind_pipeline_api(full, required=True)

        self.assertEqual(
            full.nsp_pipeline_finish.argtypes,
            [C.c_void_p, C.c_void_p, C.c_size_t],
        )
        self.assertIs(full.nsp_pipeline_finish.restype, C.c_size_t)
        self.assertEqual(
            full.nsp_pipeline_set_output_sink.argtypes,
            [C.c_void_p, _test_harness.CALLBACK, C.c_void_p],
        )
        self.assertEqual(
            full.nsp_pipeline_set_pool_output.argtypes,
            [C.c_void_p, _test_harness.Process, _test_harness.Publish, C.c_void_p],
        )

        # Legacy reference DLLs may omit newer exports such as nsp_pipeline_create_spatial
        # or nsp_pipeline_create_unified_v3; binding with required=False must succeed.
        legacy = _make_fake_dll(
            [
                "nsp_pipeline_create_with_position_mapping",
                "nsp_pipeline_submit",
                "nsp_pipeline_finish",
                "nsp_pipeline_destroy",
            ]
        )
        _test_harness.bind_pipeline_api(legacy, required=False)
        self.assertIs(
            legacy.nsp_pipeline_create_with_position_mapping.restype, C.c_void_p
        )
        self.assertEqual(
            legacy.nsp_pipeline_finish.argtypes,
            [C.c_void_p, C.c_void_p, C.c_size_t],
        )

    def test_reconciled_ctypes_signatures_accept_all_caller_buffers(self) -> None:
        # Verify C.POINTER(C.c_float) accepts (C.c_float * N)() used by all packet callers.
        render_cb_type = C.CFUNCTYPE(
            C.c_int, *_test_harness.PACKET_SIGNATURES["nsp_packet_render"][0]
        )
        seen: list[int] = []

        @render_cb_type
        def fake_render(_h, _seq, _count, _data, _size, out_ptr, out_len):
            seen.append(out_len)
            out_ptr[0] = 1.5
            return 0

        float_buf = (C.c_float * 4)()
        self.assertEqual(fake_render(None, 0, 1, b"pkt", 3, float_buf, 4), 0)
        self.assertEqual(seen, [4])
        self.assertAlmostEqual(float_buf[0], 1.5)

        # Verify nsp_pipeline_finish C.c_void_p accepts both None and create_string_buffer.
        finish_cb_type = C.CFUNCTYPE(
            _test_harness.PIPELINE_SIGNATURES["nsp_pipeline_finish"][1],
            *_test_harness.PIPELINE_SIGNATURES["nsp_pipeline_finish"][0],
        )
        finish_calls: list[tuple[bool, int]] = []

        @finish_cb_type
        def fake_finish(_h, buf_ptr, buf_size):
            finish_calls.append((buf_ptr is None, buf_size))
            return 16

        self.assertEqual(fake_finish(None, None, 0), 16)
        str_buf = C.create_string_buffer(16)
        self.assertEqual(fake_finish(None, str_buf, len(str_buf)), 16)
        self.assertEqual(finish_calls, [(True, 0), (False, 16)])

    def test_callback_types_are_valid_cfunctypes(self) -> None:
        @_test_harness.CALLBACK
        def sink(_ctx, _first, _pcm, _frames, _ch):
            return 0

        @_test_harness.Release
        def release(_token):
            return None

        @_test_harness.Process
        def process(_ctx, _op, _pcm, _cap, _ch, _written):
            return 0

        @_test_harness.Publish
        def publish(_ctx, _first, _pcm, _frames, _ch, _tail, _token, _rel):
            return 0

        self.assertTrue(callable(sink))
        self.assertTrue(callable(release))
        self.assertTrue(callable(process))
        self.assertTrue(callable(publish))


if __name__ == "__main__":
    unittest.main()
