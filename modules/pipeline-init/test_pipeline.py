# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import unittest
import struct
import subprocess
import sys
from model import (
    GROUPS,
    HEADER,
    MAGIC,
    MAP_SIZE,
    decode_tag,
    eligible,
    mask_for,
    selected_formats,
)
from edid import patch_audio


def cta(audio=b"\x09\x07\x07", space=True):
    b = bytearray(128)
    b[:4] = bytes([2, 3, 5 + len(audio), 64])
    b[4] = 32 | len(audio)
    b[5 : 5 + len(audio)] = audio
    # Preserve an actual timing-like opaque payload in the DTD area.
    b[b[2] : b[2] + 18] = bytes(range(1, 19))
    if not space:
        b[126] = 1
    b[127] = (-sum(b[:127])) & 255
    return bytes(b)


class PipelineTests(unittest.TestCase):
    def test_dead_owner_with_retained_process_handle_is_not_live(self):
        from windows import creation

        p = subprocess.Popen(
            [sys.executable, "-c", "import time;time.sleep(30)"],
            creationflags=0x08000000,
        )
        try:
            self.assertIsNotNone(creation(p.pid))
            p.terminate()
            p.wait(timeout=5)
            self.assertIsNone(creation(p.pid))
        finally:
            if p.poll() is None:
                p.kill()
                p.wait(timeout=5)

    def test_tag_rejects_stale_wrong_endpoint_pid_and_nonpersistent(self):
        t = {
            "state": 2,
            "flags": 3,
            "created": 123,
            "endpoint": "device",
            "heartbeat": 1000,
        }
        self.assertTrue(eligible(t, "DEVICE", 2000, 123, True))
        self.assertFalse(eligible(t, "other", 2000, 123))
        self.assertFalse(eligible(t, "device", 5001, 123))
        self.assertFalse(eligible(t, "device", 900, 123))
        self.assertFalse(eligible(t, "device", 2000, 124))
        self.assertFalse(eligible({**t, "flags": 1}, "device", 2000, 123, True))
        self.assertFalse(eligible({**t, "state": 1}, "device", 2000, 123))

    def test_torn_or_wrong_version_tag_is_not_live(self):
        b = bytearray(MAP_SIZE)
        HEADER.pack_into(
            b, 0, 2, MAGIC, 1, 2, 5, 3, 1000, 123, 6, mask_for(["DTSXUltra"])
        )
        b[48:60] = "device".encode("utf-16-le")
        self.assertEqual(decode_tag(b)["endpoint"], "device")
        struct.pack_into("<I", b, 0, 3)
        self.assertIsNone(decode_tag(b))
        struct.pack_into("<I", b, 0, 4)
        struct.pack_into("<I", b, 8, 9)
        self.assertIsNone(decode_tag(b))

    def test_edid_preserves_non_audio_payload_and_checksum(self):
        original = cta()
        after = patch_audio(original)
        self.assertEqual(sum(after) % 256, 0)
        self.assertEqual(
            after[after[2] : after[2] + 18], original[original[2] : original[2] + 18]
        )
        self.assertIn(bytes.fromhex("5f7e03"), after)
        self.assertIn(bytes.fromhex("3d1fc0"), after)
        self.assertIn(bytes.fromhex("677f03"), after)
        self.assertEqual(patch_audio(after), after)

    def test_edid_profiles_are_scoped(self):
        dts = patch_audio(cta(), "dtsx")
        atmos = patch_audio(cta(), "atmos")
        self.assertIn(bytes.fromhex("5f7e03"), dts)
        self.assertNotIn(bytes.fromhex("677f03"), dts)
        self.assertIn(bytes.fromhex("677f03"), atmos)
        self.assertNotIn(bytes.fromhex("5f7e03"), atmos)

    def test_edid_refuses_overflow_bad_checksum_and_unknown_layout(self):
        with self.assertRaises(ValueError):
            patch_audio(cta(space=False))
        b = bytearray(cta())
        b[127] ^= 1
        with self.assertRaises(ValueError):
            patch_audio(b)
        b = bytearray(cta())
        b[0] = 0x70
        with self.assertRaises(ValueError):
            patch_audio(b)

    def test_requested_groups_do_not_include_other_modes(self):
        hp = selected_formats(["headphones"])
        self.assertEqual(set(hp), {"DolbyAtmosForHeadphones", "DTSHeadphoneX"})
        self.assertFalse(mask_for(hp) & mask_for(GROUPS["speakers"]))

    def test_prepare_batches_query_and_select_into_single_powershell_call(self):
        import json
        from pathlib import Path
        from unittest.mock import patch
        import pipeline
        from model import FORMATS

        endpoint = "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}"
        ps_calls = []

        def fake_ps(script, *args, timeout=15):
            ps_calls.append((Path(script).name, args))
            return json.dumps(
                {
                    "format": "WindowsSonic",
                    "supported": True,
                    "before": "",
                    "result": "Succeeded",
                    "active": "{" + FORMATS["WindowsSonic"].upper() + "}",
                    "selected": "{" + FORMATS["WindowsSonic"].upper() + "}",
                }
            )

        with (
            patch.object(pipeline, "default_endpoint", return_value=endpoint),
            patch.object(pipeline, "ps", side_effect=fake_ps),
            patch("manager.status", return_value={"live": False}),
        ):
            result = pipeline.prepare(endpoint, "WindowsSonic", False, [])

        self.assertTrue(result["prepared"])
        self.assertEqual(len(ps_calls), 1)
        self.assertEqual(ps_calls[0][0], "Spatial-Format.ps1")
        self.assertEqual(ps_calls[0][1][0:2], ("-Action", "prepare"))
        self.assertNotIn("-AllowHookBypass", ps_calls[0][1])

    def test_prepare_rejects_unsupported_format_without_live_hook_in_single_call(self):
        import json
        from pathlib import Path
        from unittest.mock import patch
        import pipeline

        endpoint = "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}"
        ps_calls = []

        def fake_ps(script, *args, timeout=15):
            ps_calls.append((Path(script).name, args))
            return json.dumps(
                {
                    "format": "DolbyAtmosForHomeTheater",
                    "supported": False,
                    "before": "",
                    "active": "",
                    "selected": "",
                    "rejected": True,
                }
            )

        with (
            patch.object(pipeline, "default_endpoint", return_value=endpoint),
            patch.object(pipeline, "ps", side_effect=fake_ps),
            patch("manager.status", return_value={"live": False}),
        ):
            with self.assertRaisesRegex(
                ValueError,
                "Unsupported format without a live matching enumeration hook",
            ):
                pipeline.prepare(endpoint, "DolbyAtmosForHomeTheater", False, [])

        self.assertEqual(len(ps_calls), 1)
        self.assertEqual(ps_calls[0][0], "Spatial-Format.ps1")
        self.assertNotIn("-AllowHookBypass", ps_calls[0][1])

    def test_prepare_allows_hook_bypass_only_when_live_hook_matches(self):
        import json
        from pathlib import Path
        from unittest.mock import patch
        import pipeline
        from model import FORMATS

        endpoint = "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}"
        ps_calls = []

        def fake_ps(script, *args, timeout=15):
            ps_calls.append((Path(script).name, args))
            return json.dumps(
                {
                    "format": "DolbyAtmosForHeadphones",
                    "supported": False,
                    "before": "",
                    "result": "Succeeded",
                    "active": "{" + FORMATS["DolbyAtmosForHeadphones"] + "}",
                    "selected": "{" + FORMATS["DolbyAtmosForHeadphones"] + "}",
                }
            )

        live_state = {
            "live": True,
            "endpoint": endpoint.upper(),
            "formats": ["DolbyAtmosForHeadphones"],
        }
        with (
            patch.object(pipeline, "default_endpoint", return_value=endpoint),
            patch.object(pipeline, "ps", side_effect=fake_ps),
            patch("manager.status", return_value=live_state),
        ):
            result = pipeline.prepare(endpoint, "DolbyAtmosForHeadphones", False, [])

        self.assertTrue(result["prepared"])
        self.assertEqual(len(ps_calls), 1)
        self.assertIn("-AllowHookBypass", ps_calls[0][1])

    def test_prepare_verifies_default_endpoint_before_spawning_powershell(self):
        from unittest.mock import patch
        import pipeline

        ps_calls = []
        with (
            patch.object(
                pipeline,
                "default_endpoint",
                return_value="{0.0.0.00000000}.{aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa}",
            ),
            patch.object(
                pipeline, "ps", side_effect=lambda *a, **kw: ps_calls.append(a)
            ),
        ):
            with self.assertRaisesRegex(ValueError, "Preferred endpoint changed"):
                pipeline.prepare(
                    "{0.0.0.00000000}.{bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb}",
                    "WindowsSonic",
                    False,
                    [],
                )
        self.assertEqual(ps_calls, [])

    def test_inspect_batches_all_format_queries_into_single_powershell_call(self):
        import json
        from pathlib import Path
        from unittest.mock import patch
        import pipeline

        endpoint = "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}"
        ps_calls = []

        def fake_ps(script, *args, timeout=15):
            ps_calls.append((Path(script).name, args))
            return json.dumps(
                {
                    "endpoint": endpoint,
                    "supported": {
                        "WindowsSonic": True,
                        "DTSXForHomeTheater": False,
                        "DolbyAtmosForHomeTheater": False,
                    },
                    "active": "",
                    "selected": "",
                }
            )

        fake_probe = json.dumps(
            {"endpoints": [{"id": endpoint, "name": "NVIDIA High Definition Audio"}]}
        )
        with (
            patch.object(Path, "is_file", return_value=True),
            patch.object(pipeline, "run", return_value=fake_probe),
            patch.object(pipeline, "ps", side_effect=fake_ps),
            patch(
                "edid_probe.display_snapshot",
                return_value=[{"id": "mon1", "active_in_desktop": True}],
            ),
        ):
            result = pipeline.inspect_endpoint(endpoint)

        self.assertEqual(len(ps_calls), 1)
        self.assertEqual(ps_calls[0][0], "Spatial-Format.ps1")
        self.assertEqual(
            ps_calls[0][1],
            (
                "-Action",
                "query-batch",
                "-Endpoint",
                endpoint,
                "-Formats",
                "WindowsSonic,DTSXForHomeTheater,DolbyAtmosForHomeTheater",
            ),
        )
        self.assertTrue(result["gpuOutput"])
        self.assertTrue(result["recommendEdidInitialization"])
        self.assertEqual(
            result["nativeSupport"],
            {
                "WindowsSonic": True,
                "DTSXForHomeTheater": False,
                "DolbyAtmosForHomeTheater": False,
            },
        )


if __name__ == "__main__":
    unittest.main()
