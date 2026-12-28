"""Unit tests enforcing commit-SHA pinning and version comments for GitHub Actions."""

from __future__ import annotations

from pathlib import Path
import re
import unittest

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS_DIR = REPO_ROOT / ".github/workflows"

_BLOCK_SCALAR_RE = re.compile(
    r"^(?P<indent>\s*)(?:-\s+)?[A-Za-z0-9_.-]+:\s*[|>](?:[+-]|\d+)?\s*(?:#.*)?$"
)
_USES_LINE_RE = re.compile(r"^\s*(?:-\s+)?uses:\s*(?P<rest>.+?)\s*$")
_REMOTE_REF_RE = re.compile(
    r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+(?:/[^\s@#]+)?@(?P<ref>[^\s#]+)$"
)
_FULL_SHA_RE = re.compile(r"^[0-9a-f]{40}$")
_VERSION_COMMENT_RE = re.compile(r"^#\s+v\d+\.\d+\.\d+\s*$")


def _split_target_and_comment(rest: str) -> tuple[str, str]:
    """Split a YAML `uses:` value into (unquoted_target, trailing_comment)."""
    if rest.startswith(("'", '"')):
        quote = rest[0]
        end = rest.find(quote, 1)
        if end != -1:
            target = rest[1:end].strip()
            trailing = rest[end + 1 :].strip()
            return target, trailing
    parts = re.split(r"\s+(?=#)", rest, maxsplit=1)
    if len(parts) == 2:
        return parts[0].strip(), parts[1].strip()
    return rest.strip(), ""


def extract_uses_entries(workflow_text: str) -> list[tuple[int, str, str]]:
    """Extract (1-based line_no, target, trailing_comment) for each YAML `uses:` entry."""
    entries: list[tuple[int, str, str]] = []
    block_indent: int | None = None

    for idx, raw in enumerate(workflow_text.splitlines(), start=1):
        stripped = raw.strip()
        if not stripped:
            continue

        indent = len(raw) - len(raw.lstrip(" "))
        if block_indent is not None:
            if indent > block_indent:
                continue
            block_indent = None

        if stripped.startswith("#"):
            continue

        block_match = _BLOCK_SCALAR_RE.match(raw)
        if block_match:
            block_indent = len(block_match.group("indent"))
            continue

        uses_match = _USES_LINE_RE.match(raw)
        if uses_match:
            target, comment = _split_target_and_comment(uses_match.group("rest"))
            entries.append((idx, target, comment))

    return entries


def find_action_pin_violations(
    workflow_text: str,
    workflow_name: str,
) -> tuple[int, int, list[str]]:
    """Return (remote_count, local_count, violations) for a workflow YAML document."""
    entries = extract_uses_entries(workflow_text)
    remote_count = 0
    local_count = 0
    violations: list[str] = []

    for line_no, target, comment in entries:
        if target.startswith("./"):
            local_count += 1
            continue

        remote_count += 1
        ref_match = _REMOTE_REF_RE.match(target)
        if not ref_match:
            violations.append(
                f"{workflow_name}:{line_no}: remote action must use owner/repo@<40-char-sha>: {target}"
            )
            continue

        ref = ref_match.group("ref")
        if not _FULL_SHA_RE.match(ref):
            violations.append(
                f"{workflow_name}:{line_no}: remote action must pin a full 40-character lowercase SHA (got '{ref}'): {target}"
            )

        if not _VERSION_COMMENT_RE.match(comment):
            violations.append(
                f"{workflow_name}:{line_no}: remote action must include a trailing '# vX.Y.Z' version comment: {target}"
            )

    return remote_count, local_count, violations


class WorkflowActionPinGuardrailTests(unittest.TestCase):
    def test_all_workflows_pin_remote_actions_to_full_sha_with_version_comment(
        self,
    ) -> None:
        workflow_files = sorted(WORKFLOWS_DIR.glob("*.yml"))
        self.assertTrue(workflow_files, "No GitHub Actions workflow files found")

        total_remote = 0
        total_local = 0
        all_violations: list[str] = []
        for wf in workflow_files:
            remote_count, local_count, violations = find_action_pin_violations(
                wf.read_text(encoding="utf-8"),
                wf.name,
            )
            total_remote += remote_count
            total_local += local_count
            all_violations.extend(violations)

        self.assertGreaterEqual(
            total_remote,
            25,
            "Expected at least 25 remote action uses across .github/workflows/*.yml",
        )
        self.assertGreaterEqual(
            total_local,
            1,
            "Expected at least 1 local reusable workflow call across .github/workflows/*.yml",
        )
        self.assertEqual(
            all_violations,
            [],
            "Unpinned or uncommented GitHub Actions found:\n"
            + "\n".join(all_violations),
        )

    def test_checker_allows_local_reusable_workflows_and_pinned_remote_actions(
        self,
    ) -> None:
        good_workflow = """
jobs:
  static-lint:
    uses: ./.github/workflows/lint.yml
  build:
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - name: Subpath action
        uses: github/codeql-action/upload-sarif@0123456789abcdef0123456789abcdef01234567 # v3.28.0
      - name: Local step action
        uses: ./.github/actions/custom-step
"""
        remote_count, local_count, violations = find_action_pin_violations(
            good_workflow, "good.yml"
        )
        self.assertEqual(remote_count, 2)
        self.assertEqual(local_count, 2)
        self.assertEqual(violations, [])

    def test_checker_rejects_mutable_tags_short_shas_and_missing_comments(
        self,
    ) -> None:
        bad_workflow = """
jobs:
  test:
    steps:
      - name: Mutable major tag
        uses: actions/checkout@v7
      - name: Mutable semver tag with comment
        uses: actions/setup-node@v7.2.0 # v7.2.0
      - name: Short SHA
        uses: actions/upload-artifact@cf430e030ddbb5b # v7.0.2
      - name: Uppercase SHA
        uses: actions/download-artifact@9000827CCBA6BDAB643E8B6FD33AC0654AEF8333 # v8.0.2
      - name: Missing version comment
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
      - name: Non-semver comment
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7
"""
        remote_count, local_count, violations = find_action_pin_violations(
            bad_workflow, "bad.yml"
        )
        self.assertEqual(remote_count, 6)
        self.assertEqual(local_count, 0)
        self.assertTrue(any("got 'v7'" in v for v in violations))
        self.assertTrue(any("got 'v7.2.0'" in v for v in violations))
        self.assertTrue(any("got 'cf430e030ddbb5b'" in v for v in violations))
        self.assertTrue(
            any("9000827CCBA6BDAB643E8B6FD33AC0654AEF8333" in v for v in violations)
        )
        self.assertTrue(
            any("bad.yml:14:" in v and "trailing '# vX.Y.Z'" in v for v in violations)
        )
        self.assertTrue(
            any("bad.yml:16:" in v and "trailing '# vX.Y.Z'" in v for v in violations)
        )

    def test_checker_ignores_comments_and_run_block_scalars(self) -> None:
        workflow_with_script = """
jobs:
  test:
    steps:
      # uses: actions/checkout@v7
      - name: Print example
        run: |
          echo "uses: actions/checkout@v7"
          uses: actions/setup-node@v7
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
"""
        remote_count, local_count, violations = find_action_pin_violations(
            workflow_with_script, "script.yml"
        )
        self.assertEqual(remote_count, 1)
        self.assertEqual(local_count, 0)
        self.assertEqual(violations, [])


if __name__ == "__main__":
    unittest.main()
