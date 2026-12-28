"""Offline checks for the Merula distribution boundary."""

import base64
import hashlib
import json
from pathlib import Path
import re
import unittest
from uuid import UUID


ROOT = Path(__file__).resolve().parents[2]
NATIVE = ROOT / "modules/fsa-integration/native"
WEB = ROOT / "modules/visualization-frontend"
ZIG = ROOT / "modules/zig-scheduler"


class MerulaIdentity(unittest.TestCase):
    def test_desktop_and_scheduler_are_isolated(self):
        tray = (NATIVE / "final_spatial_audio.c").read_text(encoding="utf-8")
        for key in (
            'L"MerulaWindow"',
            'L"Local\\\\Merula"',
            'L"creep-crow.Merula"',
            'L"Merula"',
            "merula.ini",
            "merula.log",
        ):
            self.assertIn(key, tray)
        for path in (
            NATIVE / "final_spatial_audio.c",
            NATIVE / "nsp_playback.h",
            NATIVE / "nsp_control.h",
            ZIG / "main.zig",
            ZIG / "profile_refresh.zig",
            ROOT / "modules/telemetry/service.py",
            ROOT / "modules/pipeline-init/windows.py",
            ROOT / "modules/pcm-capture/queue_probe.h",
        ):
            text = path.read_text(encoding="utf-8")
            self.assertIn("Merula", text, path)
            self.assertNotRegex(text, r"NativeSpatialPipe|FinalSpatialAudio", path)

    def test_local_routes_and_storage(self):
        for path, ports in (
            (NATIVE / "web_host.h", [8867]),
            (ZIG / "web_host.zig", [8867]),
            (ZIG / "backend.zig", [8865, 8866]),
            (WEB / "index.html", [8866]),
            (WEB / "serve.py", [8870]),
            (ROOT / "modules/telemetry/standalone.py", [8865, 8866, 8867]),
        ):
            text = path.read_text(encoding="utf-8")
            for port in ports:
                self.assertIn(str(port), text, path)
                self.assertNotRegex(text, rf"(?<!\d){port - 100}(?!\d)", path)
        for name in ("app.js", "configuration.js", "diagnostics.js"):
            self.assertIn("merula.", (WEB / name).read_text(encoding="utf-8"))
        for path in (NATIVE / "web_contract.h", ZIG / "web_host.zig"):
            self.assertIn("Merula-FSA-Web-v1", path.read_text(encoding="utf-8"))

    def test_extension_id_matches_public_key(self):
        base = ROOT / "modules/browser-identity"
        manifest = json.loads(
            (base / "extension/manifest.json").read_text(encoding="utf-8")
        )
        digest = hashlib.sha256(
            base64.b64decode(manifest["key"], validate=True)
        ).hexdigest()
        expected = "".join(chr(97 + int(digit, 16)) for digit in digest[:32])
        self.assertNotEqual(expected, "ibfnbbmgdcmmfhmgcpfgaeceampjmong")
        self.assertEqual(expected, (base / "extension-id.txt").read_text().strip())
        for path in (
            base / "extension/worker.js",
            base / "agent.mjs",
            base / "Deploy.ps1",
            ZIG / "desktop_playback.zig",
        ):
            self.assertIn("8884", path.read_text(encoding="utf-8"))

    def test_mft_class_and_registry_match(self):
        base = ROOT / "modules/media-foundation/src"
        header = (base / "decoder.h").read_text(encoding="utf-8")
        initializer = header.split("CLSID Class =", 1)[1].split(";", 1)[0]
        clsid = str(
            UUID(hex="".join(re.findall(r"0x([0-9a-f]+)", initializer)))
        ).upper()
        self.assertNotEqual(clsid, "7C860C4B-817C-481F-AC76-6D4CC2B5549D")
        self.assertIn("{" + clsid + "}", header)
        routes = (base / "films_tv_persistent.h").read_text(encoding="utf-8")
        self.assertEqual(routes.count("{" + clsid + "}"), 2)
        self.assertIn("Merula-Mft", routes)

    def test_no_original_icon_payload(self):
        for name in ("FSA", "ATMOS", "DTSX", "2_0", "5_1", "7_1"):
            self.assertFalse((NATIVE / "assets" / (name + ".ico")).exists())
        self.assertIn(
            'name="Merula"',
            (NATIVE / "final_spatial_audio.manifest").read_text(encoding="utf-8"),
        )
        self.assertIn(
            "Merula.exe",
            (NATIVE / "final_spatial_audio.rc").read_text(encoding="utf-8"),
        )
        self.assertIn("BestGreed", (ROOT / "NOTICE").read_text(encoding="utf-8"))
        self.assertIn(
            "GNU GENERAL PUBLIC LICENSE", (ROOT / "COPYING").read_text(encoding="utf-8")
        )
