"""Classify changed paths into Windows CI validation shards for workflow_dispatch."""

from __future__ import annotations

import argparse
from collections.abc import Iterable
from dataclasses import dataclass
import sys

FULL_CI_EXACT_PATHS = frozenset(
    {
        ".github/workflows/windows-build.yml",
        "tools/Build-Product.ps1",
        "tools/Get-NativeWarningFlags.ps1",
        "tools/Resolve-LlvmBin.ps1",
        "tools/ci/Lint-Windows.ps1",
        "tools/ci/Prepare-Windows.ps1",
        "tools/ci/Test-Candidate.ps1",
    }
)

ROOT_NOTICE_FILES = frozenset(
    {
        "COPYING",
        "LICENSE",
        "LICENSING.md",
        "MODIFICATIONS.md",
        "NOTICE",
        "PATENTS",
        "THIRD_PARTY_NOTICES.md",
    }
)

DOCS_ONLY_EXACT_PATHS = frozenset(
    {
        ".editorconfig",
        ".gitignore",
    }
)

CORE_ONLY_PREFIXES = (
    "contracts/",
    "modules/browser-identity/",
    "modules/croksor/",
    "modules/fsa-integration/",
    "modules/inferno-windows/",
    "modules/native-receiver/",
    "modules/pcm-capture/",
    "modules/pipeline-init/",
    "modules/telemetry/",
    "modules/visualization-frontend/",
)

CORE_AND_RUST_PREFIXES = (
    "modules/binaural-renderer/Cargo.",
    "modules/binaural-renderer/data/",
    "modules/binaural-renderer/profile-windows/",
    "modules/binaural-renderer/src/",
    "modules/binaural-renderer/vector/",
    "modules/media-foundation/",
)

CORE_AND_NATIVE_PREFIXES = (
    "modules/audio-backends/",
    "modules/freesurround/",
    "modules/native-capture/",
    "modules/zig-scheduler/",
)


@dataclass(frozen=True)
class ShardPlan:
    """Boolean shard flags emitted to GitHub Actions outputs."""

    run_build: bool
    run_core: bool
    run_rust_offline: bool
    run_native_cpp: bool

    @classmethod
    def all_true(cls) -> ShardPlan:
        return cls(
            run_build=True,
            run_core=True,
            run_rust_offline=True,
            run_native_cpp=True,
        )

    def to_dict(self) -> dict[str, bool]:
        return {
            "run_build": self.run_build,
            "run_core": self.run_core,
            "run_rust_offline": self.run_rust_offline,
            "run_native_cpp": self.run_native_cpp,
        }

    def format_github_outputs(self) -> str:
        lines = [
            f"{key}={'true' if value else 'false'}"
            for key, value in self.to_dict().items()
        ]
        return "\n".join(lines) + "\n"


def _normalize_path(raw: str) -> str:
    path = raw.replace("\\", "/")
    while path.startswith("./"):
        path = path[2:]
    return path


def _is_ci_unit_test(path: str) -> bool:
    if not path.startswith("tools/ci/test_"):
        return False
    return "/" not in path[len("tools/ci/") :]


def _is_build_lint_extension(path: str) -> bool:
    basename = path.rsplit("/", 1)[-1]
    return basename in {"Cargo.toml", "Cargo.lock"} or path.endswith(
        (".rs", ".zig", ".ps1")
    )


def classify_paths(paths: Iterable[str]) -> ShardPlan:
    """Map changed repository paths to the required Windows validation shards.

    Empty inputs, workflow files, non-test ``tools/ci/*`` scripts, and any
    unrecognized paths fail safe by enabling all four shards.
    """
    normalized = [p for raw in paths if (p := _normalize_path(raw))]
    if not normalized:
        return ShardPlan.all_true()

    run_build = False
    run_core = False
    run_rust = False
    run_native = False

    for path in normalized:
        if path in FULL_CI_EXACT_PATHS:
            return ShardPlan.all_true()

        if path.startswith("tools/ci/"):
            if _is_ci_unit_test(path):
                run_native = True
                continue
            return ShardPlan.all_true()

        if path in ROOT_NOTICE_FILES or path.startswith("licenses/"):
            run_native = True
            continue

        if (
            path.startswith("docs/")
            or path in DOCS_ONLY_EXACT_PATHS
            or ("/" not in path and path.endswith(".md"))
        ):
            continue

        if _is_build_lint_extension(path):
            run_build = True

        if path.startswith("modules/lsac-adapter/"):
            run_build = True
            run_core = True
            run_rust = True
            run_native = True
        elif path.startswith(CORE_AND_NATIVE_PREFIXES):
            run_build = True
            run_core = True
            run_native = True
        elif path.startswith(CORE_AND_RUST_PREFIXES):
            run_build = True
            run_core = True
            run_rust = True
        elif path.startswith("modules/binaural-renderer/tests/"):
            run_build = True
            run_rust = True
        elif path.startswith(CORE_ONLY_PREFIXES):
            run_build = True
            run_core = True
        elif path.startswith("tools/asio-output/"):
            run_native = True
        else:
            return ShardPlan.all_true()

    if run_core:
        run_build = True

    return ShardPlan(
        run_build=run_build,
        run_core=run_core,
        run_rust_offline=run_rust,
        run_native_cpp=run_native,
    )


def _read_paths_from_stdin(null_delimited: bool) -> list[str]:
    if null_delimited:
        raw = sys.stdin.read()
        return [entry for entry in raw.split("\0") if entry]
    return [line.rstrip("\r\n") for line in sys.stdin if line.rstrip("\r\n")]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Classify changed repository paths into GitHub Actions shard "
            "outputs for .github/workflows/windows-build.yml."
        )
    )
    parser.add_argument(
        "-z",
        "--null",
        action="store_true",
        help="Read NUL-delimited paths from stdin (e.g. git diff --name-only -z).",
    )
    parser.add_argument(
        "paths",
        nargs="*",
        help="Changed repository paths (reads stdin when omitted).",
    )
    args = parser.parse_args(argv)

    if args.paths:
        paths = args.paths
    else:
        paths = _read_paths_from_stdin(null_delimited=args.null)

    plan = classify_paths(paths)
    sys.stdout.write(plan.format_github_outputs())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
