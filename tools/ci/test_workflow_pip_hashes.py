"""Unit tests enforcing hash-locked pip installs in GitHub Actions workflows."""

from __future__ import annotations

import json
from pathlib import Path
import re
import shlex
import unittest

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS_DIR = REPO_ROOT / ".github/workflows"
LSAC_LOCKFILE = REPO_ROOT / "tools/ci/requirements-lsac-tests.txt"
LSAC_UPSTREAMS_LOCK = REPO_ROOT / "modules/lsac-capture/upstreams.lock.json"

_PIP_INSTALL_RE = re.compile(
    r"(?:^|[;&|]\s*)(?:python(?:3(?:\.\d+)?)?\s+-m\s+pip|pip(?:3(?:\.\d+)?)?)\s+install\b"
)
_SHA256_HASH_RE = re.compile(r"--hash=sha256:[0-9a-f]{64}\b")
_PINNED_PKG_RE = re.compile(r"^([A-Za-z0-9_.-]+)==([^\s\\;#]+)")


def extract_pip_install_commands(workflow_text: str) -> list[tuple[int, str]]:
    """Extract logical pip install commands with their starting 1-based line numbers."""
    lines = workflow_text.splitlines()
    commands: list[tuple[int, str]] = []
    idx = 0
    while idx < len(lines):
        raw = lines[idx]
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            idx += 1
            continue

        # Strip leading YAML `run:` prefix when present on a single-line step.
        candidate = re.sub(r"^(?:-\s+)?run:\s*", "", stripped)
        start_line = idx + 1
        combined = candidate
        while combined.endswith("\\") and idx + 1 < len(lines):
            idx += 1
            combined = combined[:-1].rstrip() + " " + lines[idx].strip()

        # Split chained shell commands (&&, ||, ;) so each segment is checked independently.
        for segment in re.split(r"&&|\|\||;", combined):
            segment = segment.strip()
            if _PIP_INSTALL_RE.search(segment):
                commands.append((start_line, segment))
        idx += 1
    return commands


def _extract_requirement_files(tokens: list[str]) -> list[str]:
    req_files: list[str] = []
    i = 0
    while i < len(tokens):
        tok = tokens[i]
        if tok in ("-r", "--requirement") and i + 1 < len(tokens):
            req_files.append(tokens[i + 1])
            i += 2
            continue
        if tok.startswith("--requirement="):
            req_files.append(tok.split("=", 1)[1])
        elif tok.startswith("-r") and len(tok) > 2:
            req_files.append(tok[2:])
        i += 1
    return req_files


def _has_only_binary_all(tokens: list[str]) -> bool:
    for i, tok in enumerate(tokens):
        if tok == "--only-binary=:all:":
            return True
        if tok == "--only-binary" and i + 1 < len(tokens) and tokens[i + 1] == ":all:":
            return True
    return False


def find_pip_install_violations(
    workflow_text: str,
    workflow_name: str,
    repo_root: Path | None = None,
) -> tuple[int, list[str]]:
    """Return (command_count, list_of_violations) for a workflow YAML document."""
    commands = extract_pip_install_commands(workflow_text)
    violations: list[str] = []
    for line_no, cmd in commands:
        try:
            tokens = shlex.split(cmd, comments=True)
        except ValueError as exc:
            violations.append(
                f"{workflow_name}:{line_no}: failed to parse pip install command: {exc}"
            )
            continue

        if "--require-hashes" not in tokens:
            violations.append(
                f"{workflow_name}:{line_no}: pip install missing --require-hashes: {cmd}"
            )
        if not _has_only_binary_all(tokens):
            violations.append(
                f"{workflow_name}:{line_no}: pip install missing --only-binary=:all:: {cmd}"
            )
        if "--no-deps" not in tokens:
            violations.append(
                f"{workflow_name}:{line_no}: pip install missing --no-deps: {cmd}"
            )

        req_files = _extract_requirement_files(tokens)
        if not req_files:
            violations.append(
                f"{workflow_name}:{line_no}: pip install missing -r <lockfile>: {cmd}"
            )
        elif repo_root is not None:
            for req_rel in req_files:
                req_path = repo_root / req_rel
                if not req_path.is_file():
                    violations.append(
                        f"{workflow_name}:{line_no}: lockfile not found: {req_rel}"
                    )
                    continue
                pinned = parse_locked_requirements(req_path.read_text(encoding="utf-8"))
                if not pinned:
                    violations.append(
                        f"{workflow_name}:{line_no}: lockfile has no pinned packages: {req_rel}"
                    )
                for pkg, (_ver, hashes) in pinned.items():
                    if not hashes:
                        violations.append(
                            f"{workflow_name}:{line_no}: package '{pkg}' in {req_rel} has no --hash=sha256 entries"
                        )
    return len(commands), violations


def parse_locked_requirements(text: str) -> dict[str, tuple[str, list[str]]]:
    """Parse a hash-locked requirements file into {normalized_name: (version, [hashes])}."""
    packages: dict[str, tuple[str, list[str]]] = {}
    logical_lines: list[str] = []
    current = ""
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            if current:
                logical_lines.append(current)
                current = ""
            continue
        if line.endswith("\\"):
            current = f"{current} {line[:-1].strip()}".strip()
        else:
            current = f"{current} {line}".strip()
            logical_lines.append(current)
            current = ""
    if current:
        logical_lines.append(current)

    for entry in logical_lines:
        match = _PINNED_PKG_RE.match(entry)
        if not match:
            continue
        name = match.group(1).lower().replace("_", "-")
        version = match.group(2)
        hashes = _SHA256_HASH_RE.findall(entry)
        packages[name] = (version, hashes)
    return packages


class WorkflowPipHashGuardrailTests(unittest.TestCase):
    def test_all_workflows_enforce_hash_locked_wheel_only_pip_installs(self) -> None:
        workflow_files = sorted(WORKFLOWS_DIR.glob("*.yml"))
        self.assertTrue(workflow_files, "No GitHub Actions workflow files found")

        total_commands = 0
        all_violations: list[str] = []
        for wf in workflow_files:
            count, violations = find_pip_install_violations(
                wf.read_text(encoding="utf-8"),
                wf.name,
                repo_root=REPO_ROOT,
            )
            total_commands += count
            all_violations.extend(violations)

        self.assertGreaterEqual(
            total_commands,
            4,
            "Expected at least 4 pip install steps across .github/workflows/*.yml",
        )
        self.assertEqual(
            all_violations,
            [],
            "Unhashed or unsafe pip install commands found:\n"
            + "\n".join(all_violations),
        )

    def test_lsac_requirements_numpy_matches_upstreams_lock(self) -> None:
        upstreams = json.loads(LSAC_UPSTREAMS_LOCK.read_text(encoding="utf-8"))
        expected_numpy = upstreams["runtime"]["numpy"]

        locked = parse_locked_requirements(LSAC_LOCKFILE.read_text(encoding="utf-8"))
        self.assertIn("numpy", locked, "numpy missing from requirements-lsac-tests.txt")
        actual_numpy, hashes = locked["numpy"]
        self.assertEqual(
            actual_numpy,
            expected_numpy,
            f"tools/ci/requirements-lsac-tests.txt pins numpy=={actual_numpy}, "
            f"expected numpy=={expected_numpy} from modules/lsac-capture/upstreams.lock.json",
        )
        self.assertTrue(
            hashes, "numpy entry in requirements-lsac-tests.txt has no sha256 hashes"
        )

    def test_checker_rejects_unhashed_or_sdist_pip_install(self) -> None:
        bad_workflow = """
jobs:
  test:
    steps:
      - name: Unhashed install
        run: python -m pip install pre-commit==4.7.0
      - name: Missing only-binary
        run: python -m pip install --require-hashes --no-deps -r tools/ci/requirements-lint.txt
      - name: Missing no-deps
        run: python -m pip install --require-hashes --only-binary=:all: -r tools/ci/requirements-lint.txt
"""
        count, violations = find_pip_install_violations(
            bad_workflow, "synthetic.yml", repo_root=REPO_ROOT
        )
        self.assertEqual(count, 3)
        self.assertTrue(any("--require-hashes" in v for v in violations))
        self.assertTrue(any("--only-binary=:all:" in v for v in violations))
        self.assertTrue(any("--no-deps" in v for v in violations))
        self.assertTrue(any("-r <lockfile>" in v for v in violations))


if __name__ == "__main__":
    unittest.main()
