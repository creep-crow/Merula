"""Unit tests for tools/ci/Package-Release.py."""

from __future__ import annotations

import hashlib
import importlib.util
import json
from pathlib import Path
import runpy
import shutil
import struct
import subprocess
import tempfile
import unittest
from unittest import mock
import zipfile

SCRIPT_PATH = Path(__file__).resolve().parent / "Package-Release.py"
SPEC = importlib.util.spec_from_file_location("package_release", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
PKG = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PKG)


def create_synthetic_workspace(
    base: Path, *, real_inputs: tuple[str, ...] = ()
) -> tuple[Path, Path, Path]:
    repo = base / "repo"
    repo.mkdir()
    subprocess.check_call(["git", "init", "-q"], cwd=repo)
    subprocess.check_call(["git", "config", "user.email", "ci@example.com"], cwd=repo)
    subprocess.check_call(["git", "config", "user.name", "CI"], cwd=repo)

    # Tracked source & license files
    tracked_files = {
        "LICENSE": "Apache-2.0\n",
        "LICENSING.md": "# Licensing\n",
        "NOTICE": "Notice\n",
        "PATENTS": "Patents\n",
        "THIRD_PARTY_NOTICES.md": "# Notices\n",
        "licenses/MinHook-LICENSE.txt": "MinHook BSD\n",
        "licenses/ROAR-LICENSE": "ROAR BSD\n",
        "licenses/ROAR-PATENTS": "ROAR Patents\n",
        "modules/audio-backends/LICENSING.md": "GPL-3.0-only\n",
        "modules/audio-backends/third_party/asio/LICENSE.txt": "ASIO GPL\n",
        "modules/inferno-windows/test/dockerized_trx/LICENSE": "Test-only license\n",
        "src/main.c": "int main(void) { return 0; }\n",
    }
    for item in (*PKG.REQUIRED_NOTICES, *PKG.RUNTIME_FILES):
        tracked_files.setdefault(item, f"Fixture for {item}\n")
    for rel, content in tracked_files.items():
        target = repo / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")
    for rel in real_inputs:
        target = repo / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(SCRIPT_PATH.parents[2] / rel, target)

    subprocess.check_call(["git", "add", "."], cwd=repo)
    subprocess.check_call(["git", "commit", "-q", "-m", "init"], cwd=repo)

    # Expected compiled binaries
    for rel in PKG.EXPECTED_BINARIES:
        target = repo / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(f"binary:{rel}".encode("utf-8"))

    # Forbidden compiler intermediates & test fixtures that must be excluded
    excluded_files = (
        "build/nsp-product/receiver/release/deps/foo.rlib",
        "build/nsp-product/receiver/release/incremental/cache.bin",
        "build/nsp-product/receiver/release/.fingerprint/meta",
        "build/nsp-product/runtime/release/nsp_croksor.pdb",
        "build/freesurround-mature480/fft.o",
        "build/fsa-integration/bin/fsa-resource.o",
        "build/fsa-integration/bin/resolver-test.exe",
        "build/nsp-product/control-tests.exe",
        "build/pcm-capture-v1/test_multi_capture.exe",
        "build/pcm-capture-v1/profile-select-test.exe",
        "build/native-hook-managed-v2/nsp_fixture_host.exe",
        "build/capture-fixture/nsp_fixture.dll",
        "build/capture-fixture-delay/nsp_fixture.dll",
        "build/capture-fixture-abi/nsp_fixture.dll",
        "build/ci-logs/product-build.txt",
    )
    for rel in excluded_files:
        target = repo / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(b"excluded")

    # Web assets & web test scripts
    for rel, content in (
        ("build/nsp-product/web/index.html", "<html></html>\n"),
        ("build/nsp-product/web/app.js", 'console.log("ok");\n'),
        ("build/nsp-product/web/assets/model.json", "{}\n"),
        ("build/nsp-product/web/assets/merula.svg", "<svg/>\n"),
        ("build/nsp-product/web/assets/fonts/dm-sans-latin.woff2", "wOF2"),
        ("build/nsp-product/web/assets/fonts/dm-sans-OFL.txt", "SIL OFL\n"),
        ("build/nsp-product/web/assets/fonts/merula-han-ui.woff2", "wOF2"),
        ("build/nsp-product/web/assets/fonts/merula-han-ui-OFL.txt", "SIL OFL\n"),
        ("build/nsp-product/web/test-data.js", "assert(true);\n"),
    ):
        target = repo / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")

    # Profiles
    profile = repo / "build/nsp-product/profiles/capture-profiles.json"
    profile.parent.mkdir(parents=True, exist_ok=True)
    profile.write_text('{"profiles": []}\n', encoding="utf-8")

    # Model upgrades with both the old product and pristine upstream present.
    for dep in ("minhook", "roar-product-1.1", "roar-1.2.1", "roar-product-1.2.1"):
        dep_dir = repo / "work" / dep
        (dep_dir / ".git").mkdir(parents=True)
        (dep_dir / ".git" / "HEAD").write_text(
            "ref: refs/heads/main\n", encoding="utf-8"
        )
        (dep_dir / "src").mkdir(parents=True)
        (dep_dir / "src" / "lib.c").write_text(f"// {dep}\n", encoding="utf-8")
    product = repo / "work/roar-product-1.2.1"
    (product / "Cargo.toml").write_text(
        '[package]\nname = "aom-roar"\nversion = "1.2.1"\n'
        "[features]\nnsp-olr-batch-experiment = []\n",
        encoding="utf-8",
    )
    (product / "src/lib.rs").write_text("// patched library\n", encoding="utf-8")
    (product / "PATENTS").write_text("AOM Patent License 1.0\n", encoding="utf-8")
    (product / "LICENSE").write_text("BSD-3-Clause-Clear\n", encoding="utf-8")

    # Fake Cargo registry
    cargo_home = base / "cargo"
    crate_dir = cargo_home / "registry/src/index.crates.io-test/serde-1.0.0"
    (crate_dir / "src").mkdir(parents=True)
    (crate_dir / "src" / "lib.rs").write_text("// serde\n", encoding="utf-8")
    (crate_dir / "LICENSE-APACHE").write_text("Apache-2.0\n", encoding="utf-8")
    (crate_dir / "LICENSE-MIT").write_text("MIT\n", encoding="utf-8")

    # Fake LLVM-MinGW
    llvm_root = base / "llvm-mingw"
    llvm_bin = llvm_root / "bin"
    llvm_bin.mkdir(parents=True)
    (llvm_root / "LICENSE.TXT").write_text(
        "LLVM Apache-2.0 with Exception\n", encoding="utf-8"
    )
    (llvm_root / "COPYING.MinGW-w64-runtime.txt").write_text(
        "MinGW-w64 runtime\n", encoding="utf-8"
    )

    return repo, cargo_home, llvm_bin


class PackageReleaseTests(unittest.TestCase):
    def test_binaural_inspect_is_a_canonical_product_binary(self) -> None:
        self.assertIn(
            "build/nsp-product/merula-binaural-inspect.exe",
            PKG.EXPECTED_BINARIES,
        )
        self.assertIn("build/nsp-product/libunwind.dll", PKG.EXPECTED_BINARIES)

    def test_bundled_downmix_preserves_channel_order_and_headroom(self) -> None:
        source = SCRIPT_PATH.parents[2] / "modules/lsac-adapter/build_stereo_filter.py"
        preset = runpy.run_path(str(source))
        rel = "build/nsp-product/profiles/" + preset["FILENAME"]
        self.assertIn(rel, PKG.EXPECTED_BINARIES)
        data = preset["stereo_filter"]()
        self.assertEqual(
            struct.unpack_from("<8s4I", data), (b"NSPNBF01", 48000, 12, 32, 0)
        )
        rows = list(struct.iter_unpack("<32f", data[24:]))
        self.assertEqual(len(rows), 24)
        self.assertTrue(all(not any(kernel[1:]) for kernel in rows))
        left, right = ([row[0] for row in group] for group in (rows[:12], rows[12:]))
        self.assertEqual([i for i, x in enumerate(left) if x], [0, 2, 3, 4, 6, 8, 10])
        self.assertEqual([i for i, x in enumerate(right) if x], [1, 2, 3, 5, 7, 9, 11])
        self.assertEqual(
            [left[i] for i in (1, 0, 2, 3, 5, 4, 7, 6, 9, 8, 11, 10)], right
        )
        self.assertAlmostEqual(left[2] / left[0], 2**-0.5)
        self.assertEqual(left[3] / left[0], 0.25)
        self.assertLess(sum(map(abs, left)), 0.58)

    def assert_manifest_matches(self, archive: zipfile.ZipFile) -> None:
        manifest = json.loads(archive.read("RELEASE-MANIFEST.json"))
        self.assertEqual(
            manifest["files"],
            {
                name: hashlib.sha256(archive.read(name)).hexdigest()
                for name in archive.namelist()
                if name != "RELEASE-MANIFEST.json"
            },
        )

    def test_deterministic_packaging_and_exclusions(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo, cargo_home, llvm_bin = create_synthetic_workspace(base)
            commit = (
                subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo)
                .decode()
                .strip()
            )

            out1 = base / "out1"
            out2 = base / "out2"
            summary1 = PKG.package_release(
                repo, out1, "v0.1.0", commit, "12345", cargo_home, llvm_bin
            )
            summary2 = PKG.package_release(
                repo, out2, "v0.1.0", commit, "12345", cargo_home, llvm_bin
            )

            self.assertEqual(summary1["sha256"], summary2["sha256"])
            self.assertEqual(
                (out1 / "SHA256SUMS").read_bytes(), (out2 / "SHA256SUMS").read_bytes()
            )

            bin_zip = out1 / "Merula-v0.1.0-windows-x64.zip"
            src_zip = out1 / "Merula-v0.1.0-corresponding-source.zip"
            self.assertEqual(bin_zip.read_bytes(), (out2 / bin_zip.name).read_bytes())
            self.assertEqual(src_zip.read_bytes(), (out2 / src_zip.name).read_bytes())

            with zipfile.ZipFile(bin_zip) as zf:
                self.assert_manifest_matches(zf)
                names = zf.namelist()
                self.assertEqual(names, sorted(names))
                for info in zf.infolist():
                    self.assertEqual(info.date_time, PKG.FIXED_ZIP_TIMESTAMP)
                for expected in PKG.EXPECTED_BINARIES:
                    self.assertIn(expected, names)
                self.assertIn("build/nsp-product/web/index.html", names)
                self.assertIn("build/nsp-product/web/app.js", names)
                self.assertIn("build/nsp-product/web/assets/merula.svg", names)
                fonts = "build/nsp-product/web/assets/fonts/"
                self.assertEqual(zf.read(fonts + "dm-sans-latin.woff2"), b"wOF2")
                self.assertIn(fonts + "dm-sans-OFL.txt", names)
                self.assertEqual(zf.read(fonts + "merula-han-ui.woff2"), b"wOF2")
                self.assertIn(fonts + "merula-han-ui-OFL.txt", names)
                self.assertIn("build/nsp-product/profiles/capture-profiles.json", names)
                self.assertIn("RELEASE-MANIFEST.json", names)
                self.assertIn("notices/llvm-mingw/LICENSE.TXT", names)
                self.assertIn("notices/llvm-mingw/COPYING.MinGW-w64-runtime.txt", names)
                self.assertIn(
                    "notices/cargo/index.crates.io-test/serde-1.0.0/LICENSE-APACHE",
                    names,
                )
                self.assertIn("notices/cargo-dependencies.json", names)
                self.assertIn("modules/audio-backends/LICENSING.md", names)
                self.assertIn("build/fsa-integration/bin/Merula.exe", names)
                self.assertIn("modules/audio-backends/UPSTREAM-NOTICE", names)
                self.assertIn("modules/telemetry/standalone.py", names)
                self.assertNotIn("build/fsa-integration/merula.ini", names)
                for item in (*PKG.REQUIRED_NOTICES, *PKG.RUNTIME_FILES):
                    self.assertEqual(zf.read(item), (repo / item).read_bytes())
                self.assertNotIn(
                    "modules/inferno-windows/test/dockerized_trx/LICENSE", names
                )
                self.assertNotIn("build/nsp-product/web/test-data.js", names)
                for name in names:
                    self.assertFalse(
                        PKG.is_forbidden_binary_archive_path(name),
                        f"Forbidden entry: {name}",
                    )
                manifest = json.loads(zf.read("RELEASE-MANIFEST.json").decode("utf-8"))
                self.assertEqual(manifest["version"], "v0.1.0")
                self.assertEqual(manifest["commit"], commit)
                self.assertEqual(manifest["archiveType"], "windows-x64")
                self.assertEqual(manifest["product"], "Merula")
                self.assertEqual(manifest["correspondingSource"], src_zip.name)

            with zipfile.ZipFile(src_zip) as zf:
                self.assert_manifest_matches(zf)
                names = zf.namelist()
                self.assertEqual(names, sorted(names))
                self.assertIn("src/main.c", names)
                for item in PKG.REQUIRED_NOTICES:
                    self.assertEqual(zf.read(item), (repo / item).read_bytes())
                self.assertIn("work/minhook/src/lib.c", names)
                self.assertEqual(
                    [n for n in names if n.startswith("work/roar")],
                    [
                        "work/roar-product-1.2.1/Cargo.toml",
                        "work/roar-product-1.2.1/LICENSE",
                        "work/roar-product-1.2.1/PATENTS",
                        "work/roar-product-1.2.1/src/lib.c",
                        "work/roar-product-1.2.1/src/lib.rs",
                    ],
                )
                self.assertIn("licenses/ROAR-PATENTS", names)
                self.assertIn("work/roar-product-1.2.1/PATENTS", names)
                self.assertEqual(
                    zf.read("work/roar-product-1.2.1/PATENTS"),
                    (repo / "work/roar-product-1.2.1/PATENTS").read_bytes(),
                )
                self.assertEqual(
                    zf.read("work/roar-product-1.2.1/src/lib.c"),
                    (repo / "work/roar-product-1.2.1/src/lib.c").read_bytes(),
                )
                self.assertIn(
                    "dependency-sources/cargo/index.crates.io-test/serde-1.0.0/src/lib.rs",
                    names,
                )
                self.assertIn(
                    "dependency-sources/llvm-runtime-notices/LICENSE.TXT", names
                )
                self.assertIn("RELEASE-MANIFEST.json", names)
                self.assertFalse(any(".git" in Path(n).parts for n in names))

            if shutil.which("sha256sum"):
                subprocess.check_call(["sha256sum", "-c", "SHA256SUMS"], cwd=out1)

    def test_windows_zip_contains_runtime_entry_points_and_viewer_data(self) -> None:
        # Keep these consumer paths independent of RUNTIME_FILES. A tracked
        # helper in the source ZIP alone cannot be used after installation.
        required = (
            "modules/zig-scheduler/Run-GameTelemetry.ps1",
            "tools/Merula-PathGuard.ps1",
            "tools/zig-scheduler/Confirm-EndpointRestore.ps1",
            "modules/pipeline-init/pipeline.py",
            "modules/pipeline-init/Spatial-Format.ps1",
            "modules/telemetry/standalone.py",
            "tools/capture-profile/resolve.py",
            "modules/browser-identity/agent.mjs",
            "modules/browser-identity/Inspect-Browser.ps1",
            "contracts/visualization/v0/schema.json",
            "contracts/visualization/v0/fixtures/layout.json",
            "contracts/visualization/v0/fixtures/silence.json",
            "contracts/visualization/v0/fixtures/history-partial-600.json",
            "contracts/visualization/v0/fixtures/history-silent-3600.json",
        )
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo, cargo_home, llvm_bin = create_synthetic_workspace(
                base, real_inputs=required
            )
            out = base / "out"
            PKG.package_release(repo, out, "v1", "HEAD", "1", cargo_home, llvm_bin)
            with zipfile.ZipFile(out / "Merula-v1-windows-x64.zip") as archive:
                self.assert_manifest_matches(archive)
                for rel in required:
                    with self.subTest(path=rel):
                        self.assertIn(rel, archive.namelist())
                        self.assertEqual(
                            archive.read(rel),
                            (SCRIPT_PATH.parents[2] / rel).read_bytes(),
                        )

    def test_changed_input_after_hashing_prevents_publication(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo, cargo_home, llvm_bin = create_synthetic_workspace(base)
            out = base / "out"
            digest = PKG.sha256_file
            for changed in (
                repo / "modules/binaural-renderer/data/NOTICE-SADIE.md",
                repo / "work/roar-product-1.2.1/src/lib.rs",
            ):

                def edit_after_hash(path):
                    before = digest(path)
                    if path == changed:
                        # The replacement has the same byte count.
                        path.write_bytes(path.read_bytes().swapcase())
                    return before

                with (
                    self.subTest(changed=changed),
                    mock.patch.object(PKG, "sha256_file", edit_after_hash),
                    self.assertRaisesRegex(
                        ValueError, "changed while packaging: .*" + changed.name
                    ),
                ):
                    PKG.package_release(
                        repo, out, "v1", "HEAD", "1", cargo_home, llvm_bin
                    )
                self.assertEqual(list(out.iterdir()), [])

    def test_changed_shared_notice_preserves_previous_release(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo, cargo_home, llvm_bin = create_synthetic_workspace(base)
            out = base / "out"
            PKG.package_release(repo, out, "v1", "HEAD", "1", cargo_home, llvm_bin)
            previous = {p.name: PKG.sha256_file(p) for p in out.iterdir()}
            write_zip = PKG.write_deterministic_zip
            for changed in (
                repo / "modules/binaural-renderer/data/LICENSE-SAF-DVF.txt",
                llvm_bin.parent / "LICENSE.TXT",
            ):

                def edit_between_archives(path, files, extra, meta):
                    result = write_zip(path, files, extra, meta)
                    if meta["archiveType"] == "windows-x64":
                        changed.write_bytes(changed.read_bytes().swapcase())
                    return result

                with (
                    self.subTest(changed=changed),
                    mock.patch.object(
                        PKG, "write_deterministic_zip", edit_between_archives
                    ),
                    self.assertRaisesRegex(
                        ValueError, "changed between archives: .*" + changed.name
                    ),
                ):
                    PKG.package_release(
                        repo, out, "v1", "HEAD", "2", cargo_home, llvm_bin
                    )
                self.assertEqual(
                    {p.name: PKG.sha256_file(p) for p in out.iterdir()}, previous
                )

    def test_publication_failure_rolls_back_existing_and_new_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            out = base / "out"
            out.mkdir()
            (out / "old.zip").write_bytes(b"old")
            (out / "SHA256SUMS").write_bytes(b"old digests")
            files = [base / name for name in ("old.zip", "new.zip", "SHA256SUMS")]
            for path in files:
                path.write_bytes(b"new")
            replace = Path.replace

            def fail_last_replace(source, dest):
                if source == files[-1]:
                    raise PermissionError("locked checksum file")
                return replace(source, dest)

            with (
                mock.patch.object(Path, "replace", fail_last_replace),
                self.assertRaisesRegex(PermissionError, "locked checksum file"),
            ):
                PKG._publish_release(files, out)
            self.assertEqual(
                {p.name: p.read_bytes() for p in out.iterdir()},
                {"old.zip": b"old", "SHA256SUMS": b"old digests"},
            )

    def test_no_fallback_to_pristine_or_obsolete_roar(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo, cargo_home, llvm_bin = create_synthetic_workspace(base)
            product = repo / "work/roar-product-1.2.1"
            (product / "src/lib.rs").unlink()
            out = base / "out"
            with self.assertRaisesRegex(FileNotFoundError, r"roar-product-1\.2\.1"):
                PKG.package_release(
                    repo, out, "v0.1.0", "HEAD", "1", cargo_home, llvm_bin
                )
            self.assertEqual(list(out.glob("*.zip")), [])

    def test_missing_roar_root_patents_blocks_packaging(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo, cargo_home, llvm_bin = create_synthetic_workspace(base)
            (repo / "work/roar-product-1.2.1/PATENTS").unlink()
            with self.assertRaisesRegex(FileNotFoundError, r"PATENTS"):
                PKG.package_release(
                    repo, base / "out", "v0.1.0", "HEAD", "1", cargo_home, llvm_bin
                )
            self.assertEqual(list((base / "out").glob("*.zip")), [])

    def test_wrong_crate_in_product_cache_blocks_packaging(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo, cargo_home, llvm_bin = create_synthetic_workspace(base)
            manifest = repo / "work/roar-product-1.2.1/Cargo.toml"
            patched = manifest.read_text(encoding="utf-8")
            for invalid in (
                patched.replace("aom-roar", "other-crate"),
                patched.replace("1.2.1", "1.1.0"),
                patched.partition("[features]")[0],
            ):
                manifest.write_text(invalid, encoding="utf-8")
                with (
                    self.subTest(invalid=invalid),
                    self.assertRaisesRegex(ValueError, "Expected patched ROAR"),
                ):
                    PKG.package_release(
                        repo, base / "out", "v0.1.0", "HEAD", "1", cargo_home, llvm_bin
                    )
            self.assertEqual(list((base / "out").glob("*.zip")), [])

    def test_missing_expected_binary_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo, cargo_home, llvm_bin = create_synthetic_workspace(base)
            commit = (
                subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo)
                .decode()
                .strip()
            )
            (repo / "build/nsp-product/merula-scheduler.exe").unlink()
            with self.assertRaises(FileNotFoundError) as ctx:
                PKG.package_release(
                    repo, base / "out", "v0.1.0", commit, "1", cargo_home, llvm_bin
                )
            self.assertIn("build/nsp-product/merula-scheduler.exe", str(ctx.exception))

    def test_missing_attribution_blocks_packaging(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo, cargo_home, llvm_bin = create_synthetic_workspace(base)
            (repo / "modules/audio-backends/UPSTREAM-NOTICE").unlink()
            with self.assertRaisesRegex(FileNotFoundError, "UPSTREAM-NOTICE"):
                PKG.package_release(
                    repo, base / "out", "v0.1.0", "HEAD", "1", cargo_home, llvm_bin
                )

    def test_repository_contains_notice_and_runtime_inputs(self) -> None:
        root = SCRIPT_PATH.parents[2]
        tracked = PKG.list_tracked_files(root)
        collected = PKG.collect_module_notices(root, tracked)
        for rel in PKG.REQUIRED_NOTICES:
            self.assertIn(rel, collected)
        for rel in PKG.RUNTIME_FILES:
            self.assertIn(rel, tracked)
        self.assertTrue(
            (root / "modules/visualization-frontend/licenses.html").is_file()
        )

    def test_invalid_version_rejected(self) -> None:
        with self.assertRaises(ValueError):
            PKG.validate_version("../evil")
        with self.assertRaises(ValueError):
            PKG.validate_version("v1.0.0; rm -rf /")


if __name__ == "__main__":
    unittest.main()
