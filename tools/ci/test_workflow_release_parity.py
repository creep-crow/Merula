"""Unit tests enforcing parity between windows-release.yml and windows-build.yml."""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
import re
import unittest

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS_DIR = REPO_ROOT / ".github/workflows"
RELEASE_WORKFLOW = WORKFLOWS_DIR / "windows-release.yml"
BUILD_WORKFLOW = WORKFLOWS_DIR / "windows-build.yml"

_JOB_HEADER_RE = re.compile(r"^  (?P<name>[A-Za-z0-9_-]+):\s*(?:#.*)?$")
_KV_RE = re.compile(r"^(?P<key>[A-Za-z0-9_.-]+):\s*(?P<value>.*)$")
_BLOCK_SCALAR_RE = re.compile(r"^[|>](?:[+-]|\d+)?\s*(?:#.*)?$")


@dataclass
class WorkflowStep:
    name: str = ""
    uses: str = ""
    run: str = ""
    with_fields: dict[str, str] = field(default_factory=dict)


@dataclass
class WorkflowJob:
    name: str
    uses: str = ""
    needs: list[str] = field(default_factory=list)
    steps: list[WorkflowStep] = field(default_factory=list)


def _strip_comment_and_quotes(value: str) -> str:
    value = value.strip()
    if value.startswith(("'", '"')):
        quote = value[0]
        end = value.find(quote, 1)
        if end != -1:
            return value[1:end].strip()
    parts = re.split(r"\s+(?=#)", value, maxsplit=1)
    return parts[0].strip()


def _parse_needs_inline(value: str) -> list[str]:
    cleaned = _strip_comment_and_quotes(value)
    if not cleaned:
        return []
    if cleaned.startswith("[") and cleaned.endswith("]"):
        inner = cleaned[1:-1]
        return [
            _strip_comment_and_quotes(item) for item in inner.split(",") if item.strip()
        ]
    return [cleaned]


def _consume_block(
    lines: list[str], start_idx: int, parent_indent: int
) -> tuple[str, int]:
    collected: list[str] = []
    idx = start_idx
    while idx < len(lines):
        raw = lines[idx]
        if not raw.strip():
            collected.append("")
            idx += 1
            continue
        indent = len(raw) - len(raw.lstrip(" "))
        if indent <= parent_indent:
            break
        collected.append(raw.strip())
        idx += 1
    while collected and not collected[-1]:
        collected.pop()
    return "\n".join(collected), idx


def parse_workflow_jobs(workflow_text: str) -> dict[str, WorkflowJob]:
    """Parse top-level GitHub Actions jobs and steps using only the Python standard library."""
    lines = workflow_text.splitlines()
    jobs: dict[str, WorkflowJob] = {}
    in_jobs = False
    current_job: WorkflowJob | None = None
    in_steps = False
    current_step: WorkflowStep | None = None
    in_with = False
    in_needs_list = False
    step_indent = 0
    with_indent = 0

    idx = 0
    while idx < len(lines):
        raw = lines[idx]
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            idx += 1
            continue

        indent = len(raw) - len(raw.lstrip(" "))

        if indent == 0:
            in_jobs = stripped == "jobs:"
            current_job = None
            in_steps = False
            current_step = None
            in_with = False
            in_needs_list = False
            idx += 1
            continue

        if not in_jobs:
            idx += 1
            continue

        job_match = _JOB_HEADER_RE.match(raw)
        if job_match:
            job_name = job_match.group("name")
            current_job = WorkflowJob(name=job_name)
            jobs[job_name] = current_job
            in_steps = False
            current_step = None
            in_with = False
            in_needs_list = False
            idx += 1
            continue

        if current_job is None:
            idx += 1
            continue

        if indent == 4:
            in_steps = False
            current_step = None
            in_with = False
            in_needs_list = False
            kv = _KV_RE.match(stripped)
            if kv:
                key = kv.group("key")
                val = kv.group("value").strip()
                if key == "uses":
                    current_job.uses = _strip_comment_and_quotes(val)
                elif key == "needs":
                    if val:
                        current_job.needs.extend(_parse_needs_inline(val))
                    else:
                        in_needs_list = True
                elif key == "steps":
                    in_steps = True
            idx += 1
            continue

        if in_needs_list and indent > 4:
            if stripped.startswith("- "):
                current_job.needs.append(_strip_comment_and_quotes(stripped[2:]))
            idx += 1
            continue

        if not in_steps:
            idx += 1
            continue

        if stripped.startswith("- ") and (
            current_step is None or indent <= step_indent
        ):
            step_indent = indent
            current_step = WorkflowStep()
            current_job.steps.append(current_step)
            in_with = False
            rest = stripped[2:].strip()
            kv = _KV_RE.match(rest)
            if kv:
                key = kv.group("key")
                val = kv.group("value").strip()
                if _BLOCK_SCALAR_RE.match(val):
                    block, next_idx = _consume_block(lines, idx + 1, indent)
                    if key == "run":
                        current_step.run = block
                    idx = next_idx
                    continue
                if key == "name":
                    current_step.name = _strip_comment_and_quotes(val)
                elif key == "uses":
                    current_step.uses = _strip_comment_and_quotes(val)
                elif key == "run":
                    current_step.run = _strip_comment_and_quotes(val)
                elif key == "with":
                    in_with = True
                    with_indent = indent + 2
            idx += 1
            continue

        if current_step is None:
            idx += 1
            continue

        if in_with and indent <= with_indent:
            in_with = False

        if in_with:
            kv = _KV_RE.match(stripped)
            if kv:
                key = kv.group("key")
                val = kv.group("value").strip()
                if _BLOCK_SCALAR_RE.match(val):
                    block, next_idx = _consume_block(lines, idx + 1, indent)
                    current_step.with_fields[key] = block
                    idx = next_idx
                    continue
                current_step.with_fields[key] = _strip_comment_and_quotes(val)
            idx += 1
            continue

        if indent == step_indent + 2:
            kv = _KV_RE.match(stripped)
            if kv:
                key = kv.group("key")
                val = kv.group("value").strip()
                if key == "with":
                    in_with = True
                    with_indent = indent
                    idx += 1
                    continue
                if _BLOCK_SCALAR_RE.match(val):
                    block, next_idx = _consume_block(lines, idx + 1, indent)
                    if key == "run":
                        current_step.run = block
                    idx = next_idx
                    continue
                if key == "name":
                    current_step.name = _strip_comment_and_quotes(val)
                elif key == "uses":
                    current_step.uses = _strip_comment_and_quotes(val)
                elif key == "run":
                    current_step.run = _strip_comment_and_quotes(val)
            idx += 1
            continue

        idx += 1

    return jobs


def _split_lines(value: str) -> list[str]:
    return [line.strip() for line in value.splitlines() if line.strip()]


def _is_cache_step(step: WorkflowStep) -> bool:
    return step.uses.startswith("actions/cache@")


def _extract_cache_by_key_prefix(
    steps: list[WorkflowStep], prefix: str
) -> WorkflowStep | None:
    for step in steps:
        if _is_cache_step(step) and step.with_fields.get("key", "").startswith(prefix):
            return step
    return None


def _extract_hash_calls(text: str) -> list[str]:
    return re.findall(r"hashFiles\([^)]*\)", text)


def find_release_parity_violations(
    release_text: str,
    build_text: str,
) -> list[str]:
    """Return parity violations between windows-release.yml and windows-build.yml."""
    violations: list[str] = []
    release_jobs = parse_workflow_jobs(release_text)
    build_jobs = parse_workflow_jobs(build_text)

    # 1. static-lint prerequisite
    static_lint = release_jobs.get("static-lint")
    if static_lint is None:
        violations.append("windows-release.yml is missing required 'static-lint' job")
    elif static_lint.uses != "./.github/workflows/lint.yml":
        violations.append(
            "windows-release.yml 'static-lint' job must call './.github/workflows/lint.yml' "
            f"(got '{static_lint.uses}')"
        )

    release_build = release_jobs.get("build-and-package")
    if release_build is None:
        violations.append(
            "windows-release.yml is missing required 'build-and-package' job"
        )
        return violations

    if "static-lint" not in release_build.needs:
        violations.append(
            "windows-release.yml 'build-and-package' must list 'static-lint' in needs"
        )

    # 2. Omit actions/setup-node across windows-release.yml
    for job in release_jobs.values():
        for step in job.steps:
            if step.uses.startswith("actions/setup-node@"):
                violations.append(
                    f"windows-release.yml job '{job.name}' must omit unused actions/setup-node step ('{step.name}')"
                )

    # 3. Build-Product.ps1 passes -SkipCroksorTests
    build_product_lines = [
        line.strip()
        for step in release_build.steps
        for line in step.run.splitlines()
        if "tools/Build-Product.ps1" in line
    ]
    if not build_product_lines:
        violations.append(
            "windows-release.yml 'build-and-package' does not invoke tools/Build-Product.ps1"
        )
    elif not any(
        re.search(r"(?:^|\s)-SkipCroksorTests(?:\s|$)", line)
        for line in build_product_lines
    ):
        violations.append(
            "windows-release.yml 'build-and-package' must pass -SkipCroksorTests to tools/Build-Product.ps1"
        )

    # 4. Test-Candidate.ps1 passes -SkipCrossPlatform and -ReuseBuiltScheduler
    test_candidate_lines = [
        line.strip()
        for step in release_build.steps
        for line in step.run.splitlines()
        if "tools/ci/Test-Candidate.ps1" in line
    ]
    if not test_candidate_lines:
        violations.append(
            "windows-release.yml 'build-and-package' does not invoke tools/ci/Test-Candidate.ps1"
        )
    else:
        for flag in ("-SkipCrossPlatform", "-ReuseBuiltScheduler"):
            if not any(
                re.search(rf"(?:^|\s){re.escape(flag)}(?:\s|$)", line)
                for line in test_candidate_lines
            ):
                violations.append(
                    f"windows-release.yml 'build-and-package' must pass {flag} to tools/ci/Test-Candidate.ps1"
                )

    # 5. Incremental Rust cache parity with windows-build.yml
    build_and_lint = build_jobs.get("build-and-lint")
    test_shards = build_jobs.get("test-shards")
    if build_and_lint is None or test_shards is None:
        violations.append(
            "windows-build.yml must define 'build-and-lint' and 'test-shards' jobs"
        )
        return violations

    expected_rust_caches = [
        ("rust-target-build-", build_and_lint.steps),
        ("rust-target-core-", test_shards.steps),
        ("rust-target-rust-offline-", test_shards.steps),
    ]
    for prefix, source_steps in expected_rust_caches:
        expected_step = _extract_cache_by_key_prefix(source_steps, prefix)
        if expected_step is None:
            violations.append(
                f"windows-build.yml is missing expected incremental Rust cache '{prefix}*'"
            )
            continue
        actual_step = _extract_cache_by_key_prefix(release_build.steps, prefix)
        if actual_step is None:
            violations.append(
                f"windows-release.yml 'build-and-package' is missing incremental Rust cache '{prefix}*'"
            )
            continue

        expected_paths = _split_lines(expected_step.with_fields.get("path", ""))
        actual_paths = _split_lines(actual_step.with_fields.get("path", ""))
        if actual_paths != expected_paths:
            violations.append(
                f"windows-release.yml cache '{prefix}*' paths drifted from windows-build.yml: "
                f"expected {expected_paths}, got {actual_paths}"
            )

        expected_key = expected_step.with_fields.get("key", "")
        actual_key = actual_step.with_fields.get("key", "")
        if actual_key != expected_key:
            violations.append(
                f"windows-release.yml cache '{prefix}*' key drifted from windows-build.yml"
            )

        expected_restore = _split_lines(
            expected_step.with_fields.get("restore-keys", "")
        )
        actual_restore = _split_lines(actual_step.with_fields.get("restore-keys", ""))
        if actual_restore != expected_restore:
            violations.append(
                f"windows-release.yml cache '{prefix}*' restore-keys drifted from windows-build.yml"
            )

    # 6. Incremental Zig cache parity with windows-build.yml
    build_zig_cache = _extract_cache_by_key_prefix(
        build_and_lint.steps, "zig-cache-build-"
    )
    shard_zig_cache = _extract_cache_by_key_prefix(
        test_shards.steps, "zig-cache-${{ matrix.shard }}-"
    )
    release_zig_cache = _extract_cache_by_key_prefix(release_build.steps, "zig-cache-")

    if build_zig_cache is None or shard_zig_cache is None:
        violations.append(
            "windows-build.yml is missing expected incremental Zig cache steps"
        )
    elif release_zig_cache is None:
        violations.append(
            "windows-release.yml 'build-and-package' is missing incremental Zig cache step"
        )
    else:
        expected_zig_paths = _split_lines(shard_zig_cache.with_fields.get("path", ""))
        actual_zig_paths = _split_lines(release_zig_cache.with_fields.get("path", ""))
        if actual_zig_paths != expected_zig_paths:
            violations.append(
                "windows-release.yml Zig cache paths drifted from windows-build.yml: "
                f"expected {expected_zig_paths}, got {actual_zig_paths}"
            )

        expected_zig_hashes = _extract_hash_calls(
            shard_zig_cache.with_fields.get("key", "")
        )
        actual_zig_hashes = _extract_hash_calls(
            release_zig_cache.with_fields.get("key", "")
        )
        if actual_zig_hashes != expected_zig_hashes:
            violations.append(
                "windows-release.yml Zig cache key hashFiles() drifted from windows-build.yml: "
                f"expected {expected_zig_hashes}, got {actual_zig_hashes}"
            )

        build_zig_restore = _split_lines(
            build_zig_cache.with_fields.get("restore-keys", "")
        )
        actual_zig_restore = _split_lines(
            release_zig_cache.with_fields.get("restore-keys", "")
        )
        for fallback in build_zig_restore:
            if fallback not in actual_zig_restore:
                violations.append(
                    "windows-release.yml Zig cache restore-keys must include "
                    f"windows-build.yml fallback '{fallback}'"
                )

    return violations


class WorkflowReleaseParityTests(unittest.TestCase):
    def test_windows_release_matches_windows_build_flags_and_caches(self) -> None:
        release_text = RELEASE_WORKFLOW.read_text(encoding="utf-8")
        build_text = BUILD_WORKFLOW.read_text(encoding="utf-8")
        violations = find_release_parity_violations(release_text, build_text)
        self.assertEqual(
            violations,
            [],
            "Windows release workflow drifted from windows-build.yml:\n"
            + "\n".join(violations),
        )

    def test_checker_rejects_missing_flags_and_reintroduced_setup_node(self) -> None:
        release_text = RELEASE_WORKFLOW.read_text(encoding="utf-8")
        build_text = BUILD_WORKFLOW.read_text(encoding="utf-8")

        mutated = (
            release_text.replace(" -SkipCroksorTests", "")
            .replace(" -SkipCrossPlatform", "")
            .replace(" -ReuseBuiltScheduler", "")
            .replace(
                "      - name: Verify public source and documentation\n",
                "      - name: Set up Node\n"
                "        uses: actions/setup-node@8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce # v7.2.0\n"
                "      - name: Verify public source and documentation\n",
            )
        )
        violations = find_release_parity_violations(mutated, build_text)
        self.assertTrue(any("-SkipCroksorTests" in v for v in violations))
        self.assertTrue(any("-SkipCrossPlatform" in v for v in violations))
        self.assertTrue(any("-ReuseBuiltScheduler" in v for v in violations))
        self.assertTrue(any("actions/setup-node" in v for v in violations))

    def test_checker_rejects_missing_static_lint_gate_and_cache_drift(self) -> None:
        release_text = RELEASE_WORKFLOW.read_text(encoding="utf-8")
        build_text = BUILD_WORKFLOW.read_text(encoding="utf-8")

        mutated = (
            release_text.replace("    needs: static-lint\n", "")
            .replace("            build/ci-lint\n", "")
            .replace(", 'tools/asio-output/Test-HostAbi.zig'", "")
        )
        violations = find_release_parity_violations(mutated, build_text)
        self.assertTrue(any("static-lint" in v for v in violations))
        self.assertTrue(any("rust-target-build-" in v for v in violations))
        self.assertTrue(any("Zig cache key" in v for v in violations))


if __name__ == "__main__":
    unittest.main()
