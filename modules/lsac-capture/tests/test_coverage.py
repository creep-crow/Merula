# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import contextlib
import io
import json
import math
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from lsac_capture.calibration import B_SERIAL
from lsac_capture.coverage import Coverage, Observer, serve, validate_plan


def calibration():
    return dict(
        world_id="test-world",
        screen_world_pose=dict(position_m=[0, 0.2, 0], quaternion_wxyz=[1, 0, 0, 0]),
        reference_world_pose=dict(
            position_m=[0, 0, 0],
            quaternion_wxyz=[math.sqrt(0.5), -math.sqrt(0.5), 0, 0],
        ),
        probe=dict(known_offset_tracker_m=[0, 0, 0.10673]),
    )


def pose(t, position=None, valid=True):
    return dict(
        kind="pose",
        serial=B_SERIAL,
        position_m=position or [0, 0.3, 0.34327],
        quaternion_wxyz=[1, 0, 0, 0],
        arrival_lsl=t,
        valid=valid,
        source_world_id="test-world",
    )


def audio(t, start=0, **kwargs):
    return dict(
        kind="audio_block",
        arrival_lsl=t,
        sample_start_i64=start,
        frames=480,
        rate=48000,
        channels=4,
        epoch=0,
        **kwargs,
    )


class CoverageTests(unittest.TestCase):
    def test_capsule_screen_distance_and_boundary_ownership(self):
        c = Coverage(calibration())
        xyz = c.position(pose(1))
        self.assertAlmostEqual(xyz[1], 0.1)
        self.assertAlmostEqual(xyz[2], 0.45)
        self.assertEqual(c.locate([0, 0, 0.55])[0], 1)
        self.assertEqual(c.locate([0, 0, 0.75])[0], 2)
        self.assertIsNone(c.locate([0, 0, 0.95]))
        self.assertIsNone(c.locate([0, -0.01, 0.45]))

    def test_stationary_dwell_does_not_increase_coverage_area(self):
        c = Coverage(calibration(), dict(recording_target_seconds=0.01))
        c.set_stage(500, "L", 0, "test")
        for i in range(100):
            t = 1 + i * 0.01
            c.feed_pose(pose(t))
            c.feed_audio(audio(t, i * 480))
        g = next(
            g
            for g in c.snapshot()["groups"]
            if g["hz"] == 500 and g["route"] == "L" and g["layer"] == 0
        )
        self.assertEqual(g["recorded_cells"], 1)
        self.assertEqual(g["target_met_cells"], 1)
        self.assertAlmostEqual(g["recording_seconds"], 1)
        self.assertFalse(g["progress_target_met"])
        self.assertEqual(g["acoustic_snr_status"], "not_assessed")

    def test_clipping_stale_and_duplicate_packets_cannot_earn_time(self):
        c = Coverage(calibration())
        c.set_stage(500, "LR", 0, "test")
        c.feed_pose(pose(1))
        c.feed_audio(audio(1), clipped=True)
        c.feed_audio(audio(1, 480))
        c.feed_audio(audio(1, 480))
        c.feed_audio(audio(2, 960))
        self.assertAlmostEqual(sum(x["seconds"] for x in c.cells.values()), 0.01)
        self.assertEqual(c.diagnostics["duplicate_audio"], 1)
        self.assertEqual(c.diagnostics["no_fresh_pose"], 1)

    def test_groups_switches_and_invalid_pose_are_isolated(self):
        c = Coverage(calibration())
        c.set_stage(500, "L", 1, "test")
        c.feed_pose(pose(1.01))
        c.feed_audio(audio(1.01))
        self.assertEqual(c.diagnostics["switch_guard"], 1)
        c.feed_pose(pose(2))
        c.feed_audio(audio(2, 480))
        c.set_stage(1000, "R", 2.1, "test")
        c.feed_pose(pose(3))
        c.feed_audio(audio(3, 960))
        c.feed_pose(pose(3.01, valid=False))
        c.feed_audio(audio(3.01, 1440))
        self.assertEqual(len(c.cells), 2)
        self.assertAlmostEqual(sum(x["seconds"] for x in c.cells.values()), 0.02)

    def test_world_mismatch_invalidates_pose(self):
        c = Coverage(calibration())
        c.set_stage(500, "L", 0, "test")
        e = pose(1)
        e["source_world_id"] = "other"
        c.feed_pose(e)
        c.feed_audio(audio(1))
        self.assertIsNone(c.pose)
        self.assertEqual(c.diagnostics["world_mismatch"], 1)
        self.assertFalse(c.cells)

    def test_plan_validation(self):
        with self.assertRaises(ValueError):
            validate_plan(dict(layer_edges_m=[0.35, 0.55, 0.55, 0.95]))
        with self.assertRaises(ValueError):
            validate_plan(dict(target_radii_m=[0.1, 0.65, 0.85]))
        with self.assertRaises(ValueError):
            validate_plan(dict(recording_target_seconds=0))

    def test_full_rate_pose_path_and_recorded_interval_are_kept(self):
        c = Coverage(calibration())
        c.set_stage(500, "L", 0, "test")
        for i in range(20):
            t = 1 + i / 180
            c.feed_pose(pose(t, [i * 0.002, 0.3, 0.34327]))
            if i % 2 == 1:
                c.feed_audio(audio(t, (i // 2) * 480))
        snap = c.snapshot()["trajectory"]
        self.assertEqual(snap["pose_segments"], 19)
        self.assertAlmostEqual(snap["max_pose_segment_spacing_m"], 0.002)
        self.assertGreater(snap["groups"][0]["recorded_path_length_m"], 0)
        self.assertIsNone(snap["coverage_fraction"])

    def test_head_height_uses_palm_plane_not_tilted_screen_plane(self):
        c = Coverage(
            calibration(),
            dict(head_centre_palm_m=[0, 0.4, 0.5], head_half_height_m=0.1),
        )
        # Test calibration screen centre is 0.2 m above palm: head ROI is
        # [0.3,0.5] m above palm, or [0.1,0.3] m above screen centre.
        self.assertAlmostEqual(c.trajectory.region_bounds[1][0], 0.1)
        self.assertAlmostEqual(c.trajectory.region_bounds[1][1], 0.3)
        self.assertIsNone(c.locate([0, 0, 0.45]))
        self.assertIsNotNone(c.locate([0, 0.2, 0.45]))

    def test_http_host_allowlist_and_origin_checks(self):
        with tempfile.TemporaryDirectory() as tmp:
            capture = Path(tmp) / "capture"
            capture.mkdir()
            (capture / "session.json").write_text(
                json.dumps(dict(config=dict(world_id="test-world"))),
                encoding="utf-8",
            )
            (capture / "live-status.json").write_text(
                json.dumps(dict(phase="ready")),
                encoding="utf-8",
            )
            (capture / "events.jsonl").write_text("", encoding="utf-8")
            (capture / "audio.pcm").write_bytes(b"")
            observer = Observer(capture, calibration())

            bound_port = 45123
            captured = {}

            def fake_server(address, handler):
                server = SimpleNamespace(
                    server_port=bound_port,
                    RequestHandlerClass=handler,
                    serve_forever=lambda: None,
                    server_close=lambda: None,
                    shutdown=lambda: None,
                )
                captured["server"] = server
                return server

            with (
                patch(
                    "lsac_capture.coverage.ThreadingHTTPServer",
                    side_effect=fake_server,
                ),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                serve(observer, port=0)

            server = captured["server"]

            class Transport:
                def __init__(self, payload):
                    self.input = io.BytesIO(payload)
                    self.output = bytearray()

                def makefile(self, *args):
                    return self.input

                def sendall(self, data):
                    self.output.extend(data)

            def request(method, path, host=None, origin=None):
                headers = [f"{method} {path} HTTP/1.0"]
                if host is not None:
                    host_values = host if isinstance(host, (list, tuple)) else (host,)
                    for value in host_values:
                        headers.append(f"Host: {value}")
                if origin is not None:
                    origin_values = (
                        origin if isinstance(origin, (list, tuple)) else (origin,)
                    )
                    for value in origin_values:
                        headers.append(f"Origin: {value}")
                headers.append("Content-Length: 0")
                transport = Transport(("\r\n".join(headers) + "\r\n\r\n").encode())
                server.RequestHandlerClass(transport, ("127.0.0.1", 12345), server)
                raw = bytes(transport.output)
                status = int(raw.split(b" ", 2)[1])
                head = raw.split(b"\r\n\r\n", 1)[0].decode("latin-1")
                return status, head

            valid_host = f"127.0.0.1:{bound_port}"
            valid_origin = f"http://{valid_host}"
            rebind_host = f"rebind.invalid:{bound_port}"
            for path in ("/state.json", "/", "/index.html"):
                self.assertEqual(request("GET", path, rebind_host)[0], 403)
                self.assertEqual(request("GET", path, None)[0], 403)
                self.assertEqual(
                    request("GET", path, f"127.0.0.1:{bound_port + 1}")[0], 403
                )
                self.assertEqual(request("GET", path, "127.0.0.1:0")[0], 403)
                self.assertEqual(request("GET", path, [valid_host, valid_host])[0], 403)
                self.assertEqual(
                    request("GET", path, [valid_host, rebind_host])[0], 403
                )

            self.assertEqual(
                request("POST", "/scan/stop", rebind_host, f"http://{rebind_host}")[0],
                403,
            )
            self.assertEqual(request("POST", "/scan/stop", rebind_host)[0], 403)
            self.assertEqual(
                request(
                    "POST",
                    "/scan/stop",
                    valid_host,
                    "https://remote.invalid",
                )[0],
                403,
            )
            self.assertEqual(request("POST", "/scan/stop", valid_host)[0], 403)
            self.assertEqual(
                request("POST", "/scan/stop", [valid_host, valid_host], valid_origin)[
                    0
                ],
                403,
            )
            self.assertEqual(
                request("POST", "/scan/stop", [valid_host, rebind_host], valid_origin)[
                    0
                ],
                403,
            )
            self.assertEqual(
                request("POST", "/scan/stop", valid_host, [valid_origin, valid_origin])[
                    0
                ],
                403,
            )
            self.assertEqual(
                request(
                    "POST",
                    "/scan/stop",
                    valid_host,
                    [valid_origin, "https://remote.invalid"],
                )[0],
                403,
            )
            self.assertFalse((capture / "FINISH.json").exists())

            for host in (f"127.0.0.1:{bound_port}", f"localhost:{bound_port}"):
                status, head = request("GET", "/state.json", host)
                self.assertEqual(status, 200)
                self.assertIn("Cache-Control: no-store", head)
                self.assertIn("X-Content-Type-Options: nosniff", head)

                status, head = request("GET", "/", host)
                self.assertEqual(status, 200)
                self.assertIn("Cache-Control: no-store", head)
                self.assertIn("X-Content-Type-Options: nosniff", head)

                finish_path = capture / "FINISH.json"
                if finish_path.exists():
                    finish_path.unlink()
                status, head = request("POST", "/scan/stop", host, f"http://{host}")
                self.assertEqual(status, 200)
                self.assertIn("Cache-Control: no-store", head)
                self.assertIn("X-Content-Type-Options: nosniff", head)
                self.assertTrue(finish_path.exists())


if __name__ == "__main__":
    unittest.main()
