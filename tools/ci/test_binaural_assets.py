"""Offline checks for the one measured head embedded in the product."""

import hashlib
import json
from pathlib import Path
import unittest


ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "modules/binaural-renderer/data"
H7 = "7274886c6f5cd7f2d1dbc41e5f0aede8748af812038a82cf52e90326946b4b52"


class BinauralAssetTests(unittest.TestCase):
    def test_measured_profile_is_the_authorized_v22_original(self):
        # The repository manifest normalizes CRLF for all file types. Check
        # the original archive member independently, including every byte.
        source = DATA / "sadie-h7.sofa"
        raw = source.read_bytes()
        self.assertEqual(len(raw), 11_654_654)
        self.assertEqual(hashlib.sha256(raw).hexdigest(), H7)
        self.assertTrue(raw.startswith(b"\x89HDF\r\n\x1a\n"))
        self.assertIn(b"University of York", raw)
        self.assertIn(b"Apache License, Version 2.0", raw)
        notice = (DATA / "NOTICE-SADIE.md").read_text(encoding="utf-8")
        self.assertIn(H7, notice)
        self.assertIn("10.5281/zenodo.12092466", notice)

    def test_measured_data_is_separate_from_local_validation_inputs(self):
        manifest = json.loads(
            (ROOT / "docs/core-source-manifest.json").read_text(encoding="utf-8")
        )
        assets = {
            row["path"]
            for row in manifest["files"]
            if row["path"].lower().endswith(".sofa")
            and not row["path"].startswith("modules/binaural-renderer/tests/data/")
        }
        self.assertEqual(assets, {"modules/binaural-renderer/data/sadie-h7.sofa"})
        self.assertIn("*.sofa binary", (ROOT / ".gitattributes").read_text("utf-8"))


if __name__ == "__main__":
    unittest.main()
