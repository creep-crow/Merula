"""Unit tests for the Windows workflow_dispatch shard classifier."""

from __future__ import annotations

from pathlib import Path
import subprocess
import sys
import unittest

TOOLS_CI_DIR = Path(__file__).resolve().parent
REPO_ROOT = TOOLS_CI_DIR.parents[1]
if str(TOOLS_CI_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_CI_DIR))

from classify_windows_dispatch import ShardPlan, classify_paths  # noqa: E402

ALL_TRUE = ShardPlan(
    run_build=True,
    run_core=True,
    run_rust_offline=True,
    run_native_cpp=True,
)
ALL_FALSE = ShardPlan(
    run_build=False,
    run_core=False,
    run_rust_offline=False,
    run_native_cpp=False,
)


class WindowsDispatchClassifierTests(unittest.TestCase):
    def test_lsac_adapter_enables_all_four_shards(self) -> None:
        for path in (
            "modules/lsac-adapter/src/lib.rs",
            "modules/lsac-adapter/Cargo.toml",
            "modules/lsac-adapter/build_stereo_filter.py",
        ):
            with self.subTest(path=path):
                self.assertEqual(classify_paths([path]), ALL_TRUE)

    def test_audio_backends_all_paths_enable_build_core_and_native_cpp(self) -> None:
        expected = ShardPlan(
            run_build=True,
            run_core=True,
            run_rust_offline=False,
            run_native_cpp=True,
        )
        for path in (
            "modules/audio-backends/Build.ps1",
            "modules/audio-backends/Build-Wasapi.ps1",
            "modules/audio-backends/src/wasapi_pool.cpp",
            "modules/audio-backends/tests/wasapi_pool_tests.cpp",
            "modules/audio-backends/third_party/asio/common/asio.cpp",
            "modules/audio-backends/LICENSING.md",
        ):
            with self.subTest(path=path):
                self.assertEqual(classify_paths([path]), expected)

    def test_module_markdown_notices_follow_module_rules(self) -> None:
        self.assertEqual(
            classify_paths(["modules/binaural-renderer/data/NOTICE-SADIE.md"]),
            ShardPlan(
                run_build=True,
                run_core=True,
                run_rust_offline=True,
                run_native_cpp=False,
            ),
        )
        self.assertEqual(
            classify_paths(["modules/freesurround/vendor/LICENSE.md"]),
            ShardPlan(
                run_build=True,
                run_core=True,
                run_rust_offline=False,
                run_native_cpp=True,
            ),
        )
        self.assertEqual(
            classify_paths(["modules/media-foundation/LICENSING.md"]),
            ShardPlan(
                run_build=True,
                run_core=True,
                run_rust_offline=True,
                run_native_cpp=False,
            ),
        )
        self.assertEqual(
            classify_paths(["modules/inferno-windows/NSP-INTEGRATION.md"]),
            ShardPlan(
                run_build=True,
                run_core=True,
                run_rust_offline=False,
                run_native_cpp=False,
            ),
        )

    def test_docs_and_root_markdown_skip_windows_shards(self) -> None:
        for path in (
            "docs/ci.md",
            "docs/user-guide.md",
            "docs/nested/notes.md",
            "docs/core-source-manifest.json",
            "README.md",
            "README.zh-CN.md",
            "AGENTS.md",
            "CONTRIBUTING.md",
            ".editorconfig",
            ".gitignore",
        ):
            with self.subTest(path=path):
                self.assertEqual(classify_paths([path]), ALL_FALSE)

    def test_root_notice_license_and_ci_unit_test_files_enable_native_cpp_only(
        self,
    ) -> None:
        expected = ShardPlan(
            run_build=False,
            run_core=False,
            run_rust_offline=False,
            run_native_cpp=True,
        )
        for path in (
            "LICENSING.md",
            "MODIFICATIONS.md",
            "THIRD_PARTY_NOTICES.md",
            "LICENSE",
            "COPYING",
            "NOTICE",
            "PATENTS",
            "licenses/ROAR-LICENSE",
            "tools/ci/test_windows_dispatch.py",
            "tools/ci/test_docs_consistency.py",
        ):
            with self.subTest(path=path):
                self.assertEqual(classify_paths([path]), expected)

    def test_fail_safe_all_shards_for_empty_unknown_workflows_and_non_test_ci(
        self,
    ) -> None:
        self.assertEqual(classify_paths([]), ALL_TRUE)
        for path in (
            ".github/workflows/windows-build.yml",
            ".github/workflows/lint.yml",
            "tools/Build-Product.ps1",
            "tools/Resolve-LlvmBin.ps1",
            "tools/Get-NativeWarningFlags.ps1",
            "tools/ci/Prepare-Windows.ps1",
            "tools/ci/Test-Candidate.ps1",
            "tools/ci/Lint-Windows.ps1",
            "tools/ci/classify_windows_dispatch.py",
            "tools/ci/Package-Release.py",
            "tools/ci/posix-win32-shim/shim.h",
            "unknown-top-level.txt",
            "modules/unrecognized/file.py",
        ):
            with self.subTest(path=path):
                self.assertEqual(classify_paths([path]), ALL_TRUE)

    def test_binaural_tests_and_asio_output_rules(self) -> None:
        self.assertEqual(
            classify_paths(["modules/binaural-renderer/tests/offline.rs"]),
            ShardPlan(
                run_build=True,
                run_core=False,
                run_rust_offline=True,
                run_native_cpp=False,
            ),
        )
        self.assertEqual(
            classify_paths(["tools/asio-output/Test-ControlWorker.py"]),
            ShardPlan(
                run_build=False,
                run_core=False,
                run_rust_offline=False,
                run_native_cpp=True,
            ),
        )
        self.assertEqual(
            classify_paths(["tools/asio-output/Test-HostAbi.zig"]),
            ShardPlan(
                run_build=True,
                run_core=False,
                run_rust_offline=False,
                run_native_cpp=True,
            ),
        )

    def test_multiple_paths_union_and_unknown_fallback(self) -> None:
        self.assertEqual(
            classify_paths(["docs/ci.md", "modules/croksor/src/lib.rs"]),
            ShardPlan(
                run_build=True,
                run_core=True,
                run_rust_offline=False,
                run_native_cpp=False,
            ),
        )
        self.assertEqual(
            classify_paths(["docs/ci.md", "unrecognized/file.txt"]),
            ALL_TRUE,
        )

    def test_paths_with_spaces_and_windows_separators(self) -> None:
        self.assertEqual(
            classify_paths(["docs/my guide.md"]),
            ALL_FALSE,
        )
        self.assertEqual(
            classify_paths([r".\modules\audio-backends\my file.cpp"]),
            ShardPlan(
                run_build=True,
                run_core=True,
                run_rust_offline=False,
                run_native_cpp=True,
            ),
        )

    def test_cli_null_delimited_handles_spaces_and_empty_stdin(self) -> None:
        script = TOOLS_CI_DIR / "classify_windows_dispatch.py"

        spaced = subprocess.run(
            [sys.executable, str(script), "--null"],
            input="docs/my guide.md\0modules/audio-backends/Build.ps1\0",
            text=True,
            capture_output=True,
            check=True,
        )
        self.assertEqual(
            spaced.stdout,
            "run_build=true\nrun_core=true\nrun_rust_offline=false\nrun_native_cpp=true\n",
        )

        empty = subprocess.run(
            [sys.executable, str(script), "--null"],
            input="",
            text=True,
            capture_output=True,
            check=True,
        )
        self.assertEqual(
            empty.stdout,
            "run_build=true\nrun_core=true\nrun_rust_offline=true\nrun_native_cpp=true\n",
        )

    def test_windows_build_workflow_wires_classifier_and_linux_ci_unit_tests(
        self,
    ) -> None:
        workflow = (REPO_ROOT / ".github/workflows/windows-build.yml").read_text(
            encoding="utf-8"
        )
        self.assertIn(
            'git diff --name-only -z "${base_sha}..HEAD" | python3 tools/ci/classify_windows_dispatch.py --null >> "$GITHUB_OUTPUT"',
            workflow,
        )
        self.assertIn("steps.detect.outputs.run_native_cpp == 'false'", workflow)
        self.assertIn(
            "python3 -m unittest discover -s tools/ci -p 'test_*.py' -v",
            workflow,
        )


if __name__ == "__main__":
    unittest.main()
