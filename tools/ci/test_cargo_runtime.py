"""Exercise Cargo's Windows hard-link layout without loading any DLL."""

from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest


STAGE = Path(__file__).resolve().parents[1] / "Stage-CargoRuntime.ps1"


@unittest.skipUnless(sys.platform == "win32", "Windows DLL staging")
class CargoRuntimeTests(unittest.TestCase):
    def test_staging_leaves_cached_module_and_other_links_untouched(self):
        for shell in ("powershell.exe", "pwsh.exe"):
            executable = shutil.which(shell)
            if executable is None:
                continue
            with self.subTest(shell=shell), TemporaryDirectory() as directory:
                release = Path(directory) / "release with spaces"
                deps = release / "deps"
                deps.mkdir(parents=True)
                runtime = release / "nsp_croksor.dll"
                cache = deps / runtime.name
                data = b"test module\x00\r\n"
                cache.write_bytes(data)
                runtime.hardlink_to(cache)
                self.assertTrue(cache.samefile(runtime))
                # A second build can begin with an already separate output.
                for _ in range(2):
                    subprocess.run(
                        [
                            executable,
                            "-NoProfile",
                            "-ExecutionPolicy",
                            "Bypass",
                            "-File",
                            str(STAGE),
                            "-Path",
                            str(runtime),
                        ],
                        check=True,
                        timeout=30,
                    )
                    self.assertFalse(runtime.samefile(cache))
                    self.assertEqual(runtime.stat().st_nlink, 1)
                    self.assertEqual(runtime.read_bytes(), data)
                    self.assertEqual(cache.read_bytes(), data)
                    self.assertEqual(set(release.iterdir()), {deps, runtime})


if __name__ == "__main__":
    unittest.main()
