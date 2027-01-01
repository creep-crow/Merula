"""CI checks for Markdown link integrity, heading anchors, bilingual parity, and CI doc parity."""

from __future__ import annotations

import json
import re
import unittest
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[2]
DOC_FILES = [
    ROOT / "README.md",
    ROOT / "README.zh-CN.md",
    ROOT / "AGENTS.md",
    *sorted((ROOT / "docs").glob("*.md")),
    ROOT / "modules" / "binaural-renderer" / "README.md",
    ROOT / "modules" / "binaural-renderer" / "README.zh-CN.md",
]
BILINGUAL_PAIRS = [
    (ROOT / "README.md", ROOT / "README.zh-CN.md"),
    (ROOT / "docs" / "user-guide.md", ROOT / "docs" / "user-guide.zh-CN.md"),
    (
        ROOT / "modules" / "binaural-renderer" / "README.md",
        ROOT / "modules" / "binaural-renderer" / "README.zh-CN.md",
    ),
]

HEADING_RE = re.compile(r"^(#{1,6})\s+(.+?)\s*#*\s*$")
LINK_RE = re.compile(r"(?<!!)\[[^\]]*\]\(([^)]+)\)")
CODE_FENCE_RE = re.compile(r"^\s*```")
INLINE_CODE_RE = re.compile(r"`[^`]*`")
SKIP_SCHEMES = ("http://", "https://", "mailto:", "tel:")
GITHUB_THEME_FRAGMENTS = {"gh-light-mode-only", "gh-dark-mode-only"}


def iter_non_code_lines(text: str) -> list[str]:
    lines: list[str] = []
    in_fence = False
    for line in text.splitlines():
        if CODE_FENCE_RE.match(line):
            in_fence = not in_fence
            continue
        if not in_fence:
            lines.append(line)
    return lines


def github_slug(heading: str) -> str:
    """Compute a GitHub-compatible Markdown heading anchor slug."""
    cleaned = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", heading)
    cleaned = cleaned.replace("`", "").strip().lower()
    out: list[str] = []
    for ch in cleaned:
        if ch.isalnum() or ch in ("-", "_", " "):
            out.append("-" if ch == " " else ch)
    return "".join(out)


def extract_headings(path: Path) -> list[tuple[int, str, str]]:
    """Return list of (level, raw_text, unique_slug) for a Markdown file."""
    text = path.read_text(encoding="utf-8")
    seen: dict[str, int] = {}
    headings: list[tuple[int, str, str]] = []
    for line in iter_non_code_lines(text):
        match = HEADING_RE.match(line)
        if not match:
            continue
        level = len(match.group(1))
        raw = match.group(2).strip()
        base = github_slug(raw)
        count = seen.get(base, 0)
        seen[base] = count + 1
        slug = base if count == 0 else f"{base}-{count}"
        headings.append((level, raw, slug))
    return headings


def extract_relative_links(path: Path) -> list[str]:
    text = path.read_text(encoding="utf-8")
    links: list[str] = []
    for line in iter_non_code_lines(text):
        stripped = INLINE_CODE_RE.sub("", line)
        for match in LINK_RE.finditer(stripped):
            raw = match.group(1).strip()
            if raw.startswith("<") and raw.endswith(">"):
                raw = raw[1:-1].strip()
            else:
                raw = raw.split()[0]
            if not raw or raw.startswith(SKIP_SCHEMES):
                continue
            links.append(raw)
    return links


def normalize_powershell_continuations(text: str) -> str:
    """Join PowerShell backtick line continuations for whitespace-tolerant parsing."""
    return re.sub(r"`\r?\n\s*", " ", text)


def extract_ps_suite_blocks(script_text: str, suite_name: str) -> list[str]:
    """Return all brace-balanced `if (Test-ShouldRun '<suite_name>') { ... }` bodies."""
    pattern = re.compile(
        rf"if\s*\(\s*Test-ShouldRun\s+['\"]{re.escape(suite_name)}['\"]\s*\)\s*\{{"
    )
    blocks: list[str] = []
    for match in pattern.finditer(script_text):
        start = match.end()
        depth = 1
        idx = start
        while idx < len(script_text) and depth > 0:
            ch = script_text[idx]
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
            idx += 1
        if depth == 0:
            blocks.append(script_text[start : idx - 1])
    return blocks


def extract_browser_identity_tests(text: str) -> list[str]:
    """Return unique `modules/browser-identity/*.test.mjs` paths referenced in text."""
    return sorted(set(re.findall(r"modules/browser-identity/[\w.-]+\.test\.mjs", text)))


def extract_browser_identity_node_commands(text: str) -> list[str]:
    """Return `node --test ...` invocations targeting modules/browser-identity."""
    return re.findall(
        r"node\s+--test\s+[^\n`'\")]*modules/browser-identity/[^\n`'\")]+",
        text,
    )


def extract_core_script_entrypoints(candidate_text: str) -> list[str]:
    """Extract invoked PowerShell and Python script entry points from Core blocks."""
    normalized = normalize_powershell_continuations(candidate_text)
    core_body = "\n".join(extract_ps_suite_blocks(normalized, "Core"))
    ps_scripts = re.findall(
        r"-File\s+(?:\(Join-Path\s+\$root\s+['\"])?((?:tools|modules)/[\w./-]+\.ps1)",
        core_body,
    )
    py_scripts = re.findall(
        r"&\s+\$Python\s+(?:\(Join-Path\s+\$root\s+['\"])?((?:tools|modules)/[\w./-]+\.py)",
        core_body,
    )
    return sorted(set(ps_scripts + py_scripts))


def _decode_js_single_quoted(raw: str) -> str:
    """Decode common JS single-quoted string escapes including \\uXXXX."""
    decoded = re.sub(
        r"\\u([0-9a-fA-F]{4})",
        lambda match: chr(int(match.group(1), 16)),
        raw,
    )
    return (
        decoded.replace(r"\'", "'")
        .replace(r"\"", '"')
        .replace(r"\n", "\n")
        .replace(r"\t", "\t")
        .replace(r"\\", "\\")
    )


def extract_i18n_messages(i18n_text: str) -> tuple[dict[str, str], dict[str, str]]:
    """Extract EN and ZH message dictionaries from modules/visualization-frontend/i18n-messages.js."""
    en_match = re.search(
        r"const\s+en\s*=\s*Object\.freeze\(\{(.*?)\n\}\);",
        i18n_text,
        re.DOTALL,
    )
    zh_match = re.search(
        r"const\s+zh\s*=\s*Object\.freeze\(\{(.*?)\n\}\);",
        i18n_text,
        re.DOTALL,
    )
    if en_match is None or zh_match is None:
        raise ValueError("Could not locate en/zh message tables in i18n-messages.js")

    entry_re = re.compile(r"^\s*'([^']+)'\s*:\s*'((?:\\.|[^'\\])*)'\s*,?\s*$")

    def parse_block(block: str) -> dict[str, str]:
        result: dict[str, str] = {}
        for line in block.splitlines():
            match = entry_re.match(line)
            if match:
                result[match.group(1)] = _decode_js_single_quoted(match.group(2))
        return result

    return parse_block(en_match.group(1)), parse_block(zh_match.group(1))


def extract_workflow_job_ids(workflow_text: str) -> list[str]:
    """Return top-level job IDs declared under `jobs:` in a GitHub Actions workflow."""
    job_ids: list[str] = []
    in_jobs = False
    job_indent: int | None = None

    for line in workflow_text.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue

        indent = len(line) - len(line.lstrip(" "))
        if not in_jobs:
            if indent == 0 and re.match(r"^jobs\s*:\s*(?:#.*)?$", stripped):
                in_jobs = True
            continue

        if indent == 0:
            break

        if job_indent is None:
            job_indent = indent

        if indent == job_indent:
            match = re.match(r"^([A-Za-z0-9_-]+)\s*:\s*(?:#.*)?$", stripped)
            if match:
                job_ids.append(match.group(1))

    return job_ids


class DocsConsistencyTests(unittest.TestCase):
    def test_relative_links_and_heading_anchors_resolve(self) -> None:
        heading_cache: dict[Path, set[str]] = {}
        failures: list[str] = []

        for doc in DOC_FILES:
            for target in extract_relative_links(doc):
                file_part, _, fragment = target.partition("#")
                fragment = unquote(fragment)
                resolved = (
                    (doc.parent / unquote(file_part)).resolve()
                    if file_part
                    else doc.resolve()
                )

                if not resolved.exists():
                    failures.append(f"{doc.relative_to(ROOT)}: broken link '{target}'")
                    continue

                if (
                    fragment
                    and fragment not in GITHUB_THEME_FRAGMENTS
                    and resolved.suffix.lower() == ".md"
                ):
                    if resolved not in heading_cache:
                        heading_cache[resolved] = {
                            slug for _, _, slug in extract_headings(resolved)
                        }
                    if fragment.lower() not in heading_cache[resolved]:
                        failures.append(
                            f"{doc.relative_to(ROOT)}: broken anchor '{target}' "
                            f"(missing '#{fragment}' in {resolved.relative_to(ROOT)})"
                        )

        self.assertEqual(failures, [], "\n".join(failures))

    def test_bilingual_section_heading_parity(self) -> None:
        for en_path, zh_path in BILINGUAL_PAIRS:
            en_levels = [level for level, _, _ in extract_headings(en_path)]
            zh_levels = [level for level, _, _ in extract_headings(zh_path)]
            self.assertEqual(
                en_levels,
                zh_levels,
                f"Heading hierarchy mismatch between {en_path.relative_to(ROOT)} and {zh_path.relative_to(ROOT)}",
            )

    def test_runtime_behavior_docs_alignment(self) -> None:
        readme_en = (ROOT / "README.md").read_text(encoding="utf-8")
        readme_zh = (ROOT / "README.zh-CN.md").read_text(encoding="utf-8")
        guide_en = (ROOT / "docs" / "user-guide.md").read_text(encoding="utf-8")
        guide_zh = (ROOT / "docs" / "user-guide.zh-CN.md").read_text(encoding="utf-8")

        self.assertIn("Binaural WASAPI", readme_en)
        self.assertIn("LSAC", readme_en)
        self.assertIn("双耳 WASAPI", readme_zh)
        self.assertIn("LSAC", readme_zh)

        self.assertIn("First-run setup", guide_en)
        self.assertIn("Save output", guide_en)
        self.assertIn("首次使用设置", guide_zh)
        self.assertIn("保存输出", guide_zh)

        self.assertIn(
            "Settings that require a restart take effect on the next session start",
            guide_en,
        )
        self.assertIn("resident AoIP", guide_en)
        self.assertIn("需要重启会话的设置在下次启动播放会话时生效", guide_zh)
        self.assertIn("仅驻留 AoIP", guide_zh)

    def test_ci_commands_and_docs_parity(self) -> None:
        lint_yml = (ROOT / ".github" / "workflows" / "lint.yml").read_text(
            encoding="utf-8"
        )
        candidate_ps1 = (ROOT / "tools" / "ci" / "Test-Candidate.ps1").read_text(
            encoding="utf-8"
        )
        agents_md = (ROOT / "AGENTS.md").read_text(encoding="utf-8")
        ci_md = (ROOT / "docs" / "ci.md").read_text(encoding="utf-8")

        # 1. Browser-identity Node test files in lint.yml and Test-Candidate.ps1
        lint_browser_tests = extract_browser_identity_tests(lint_yml)
        candidate_browser_tests = extract_browser_identity_tests(
            normalize_powershell_continuations(candidate_ps1)
        )
        self.assertTrue(
            lint_browser_tests,
            "Expected browser-identity Node tests in .github/workflows/lint.yml",
        )
        self.assertEqual(
            lint_browser_tests,
            candidate_browser_tests,
            "Browser-identity Node test lists differ between lint.yml and Test-Candidate.ps1",
        )

        for doc_name, doc_text in (("AGENTS.md", agents_md), ("docs/ci.md", ci_md)):
            commands = extract_browser_identity_node_commands(doc_text)
            self.assertTrue(
                commands,
                f"Expected at least one `node --test` browser-identity command in {doc_name}",
            )
            for cmd in commands:
                for test_file in lint_browser_tests:
                    self.assertIn(
                        test_file,
                        cmd,
                        f"{doc_name} browser-identity command is missing '{test_file}': {cmd}",
                    )
            for test_file in lint_browser_tests:
                self.assertIn(
                    Path(test_file).name,
                    doc_text,
                    f"{doc_name} does not mention '{test_file}'",
                )

        # 2. Wasapi C++20 test binaries in Test-Candidate.ps1
        wasapi_body = "\n".join(
            extract_ps_suite_blocks(
                normalize_powershell_continuations(candidate_ps1), "Wasapi"
            )
        )
        wasapi_exes = sorted(set(re.findall(r"[\w-]+_tests\.exe", wasapi_body)))
        self.assertTrue(
            wasapi_exes,
            "Expected Wasapi *_tests.exe targets in tools/ci/Test-Candidate.ps1",
        )
        for exe_name in wasapi_exes:
            self.assertIn(
                exe_name,
                agents_md,
                f"AGENTS.md is missing Wasapi test binary '{exe_name}'",
            )
            self.assertIn(
                exe_name,
                ci_md,
                f"docs/ci.md is missing Wasapi test binary '{exe_name}'",
            )

        # 3. Core suite script entry points in Test-Candidate.ps1
        core_scripts = extract_core_script_entrypoints(candidate_ps1)
        self.assertTrue(
            core_scripts,
            "Expected Core script entry points in tools/ci/Test-Candidate.ps1",
        )
        shared_ps_test_helpers = {"tools/Test-Helpers.ps1"}
        disk_tools_ps_tests = sorted(
            p.relative_to(ROOT).as_posix()
            for p in (ROOT / "tools").glob("Test-*.ps1")
            if p.relative_to(ROOT).as_posix() not in shared_ps_test_helpers
        )
        self.assertTrue(
            disk_tools_ps_tests,
            "Expected at least one tools/Test-*.ps1 regression suite on disk",
        )
        for script_path in disk_tools_ps_tests:
            self.assertIn(
                script_path,
                core_scripts,
                f"tools/ci/Test-Candidate.ps1 Core suite is missing '{script_path}'",
            )
        self.assertIn(
            "tools/Test-DownloadSofaCatalog.ps1",
            core_scripts,
            "tools/ci/Test-Candidate.ps1 Core suite is missing 'tools/Test-DownloadSofaCatalog.ps1'",
        )
        for script_path in core_scripts:
            self.assertIn(
                script_path,
                agents_md,
                f"AGENTS.md is missing Core CI script '{script_path}'",
            )
        for required_ci_doc_script in (
            "tools/Test-ResolveLlvmBin.ps1",
            "tools/Test-DownloadSofaCatalog.ps1",
            "Test-PrepareWindows.ps1",
            "tools/ci/Test-InstallLayoutStage.ps1",
            "modules/croksor/Test-GainReuse.py",
            "modules/croksor/Test-ZeroGain.py",
            "tools/endpoint-probe/Test-NativeSend.py",
            "tools/endpoint-probe/Test-NativeReceiver.py",
            "tools/endpoint-probe/Test-Telemetry.py",
        ):
            self.assertIn(
                required_ci_doc_script,
                ci_md,
                f"docs/ci.md is missing Core CI script '{required_ci_doc_script}'",
            )

        # 3b. Cross-platform capture-profile PE helper suite parity
        pe_helpers_discover_re = re.compile(
            r"-m\s+unittest\s+discover\s+-s\s+tools/capture-profile\s+-p\s+['\"]?test_pe_helpers\.py['\"]?"
        )
        self.assertRegex(
            lint_yml,
            pe_helpers_discover_re,
            ".github/workflows/lint.yml is missing tools/capture-profile/test_pe_helpers.py",
        )
        self.assertRegex(
            normalize_powershell_continuations(candidate_ps1),
            pe_helpers_discover_re,
            "tools/ci/Test-Candidate.ps1 is missing tools/capture-profile/test_pe_helpers.py",
        )
        self.assertRegex(
            agents_md,
            pe_helpers_discover_re,
            "AGENTS.md is missing the tools/capture-profile/test_pe_helpers.py unittest command",
        )
        for doc_name, doc_text in (("AGENTS.md", agents_md), ("docs/ci.md", ci_md)):
            self.assertIn(
                "tools/capture-profile/test_pe_helpers.py",
                doc_text,
                f"{doc_name} does not mention 'tools/capture-profile/test_pe_helpers.py'",
            )

        # 4. NSP_RENDER_BRIDGE_TEST_DLL must be set before modules/zig-scheduler/Build.ps1
        dll_env_match = re.search(
            r"^\s*\$env:NSP_RENDER_BRIDGE_TEST_DLL\s*=",
            agents_md,
            re.MULTILINE,
        )
        zig_build_match = re.search(
            r"^\s*\./modules/zig-scheduler/Build\.ps1\b",
            agents_md,
            re.MULTILINE,
        )
        self.assertIsNotNone(
            dll_env_match,
            "AGENTS.md must set $env:NSP_RENDER_BRIDGE_TEST_DLL for Zig scheduler tests",
        )
        self.assertIsNotNone(
            zig_build_match,
            "AGENTS.md must invoke ./modules/zig-scheduler/Build.ps1",
        )
        assert dll_env_match is not None and zig_build_match is not None
        self.assertLess(
            dll_env_match.start(),
            zig_build_match.start(),
            "AGENTS.md must set $env:NSP_RENDER_BRIDGE_TEST_DLL before running ./modules/zig-scheduler/Build.ps1",
        )

        # 5. Windows workflow job IDs in .github/workflows/windows-build.yml
        windows_build_yml = (
            ROOT / ".github" / "workflows" / "windows-build.yml"
        ).read_text(encoding="utf-8")
        windows_job_ids = extract_workflow_job_ids(windows_build_yml)
        self.assertTrue(
            windows_job_ids,
            "Expected top-level jobs in .github/workflows/windows-build.yml",
        )
        for doc_name, doc_text in (("AGENTS.md", agents_md), ("docs/ci.md", ci_md)):
            for job_id in windows_job_ids:
                self.assertIn(
                    f"`{job_id}`",
                    doc_text,
                    f"{doc_name} is missing Windows workflow job ID '{job_id}'",
                )
            self.assertNotIn(
                "test-shards",
                doc_text,
                f"{doc_name} still references removed Windows workflow job 'test-shards'",
            )

    def test_extract_workflow_job_ids(self) -> None:
        sample = """
name: Sample
on: [push]

jobs:
  # Leading comment
  changes:
    runs-on: ubuntu-latest
    outputs:
      run_build: true
  build-and-lint:
    needs: changes
    steps:
      - name: Run
        run: |
          echo "nested: value"
  source-and-contracts: # inline comment
    needs: [changes, build-and-lint]
trailing-top-level:
  ignored-key:
    value: 1
"""
        self.assertEqual(
            extract_workflow_job_ids(sample),
            ["changes", "build-and-lint", "source-and-contracts"],
        )

    def test_binaural_sample_rates_runtime_and_docs_parity(self) -> None:
        schema = json.loads(
            (ROOT / "modules" / "zig-scheduler" / "playback.schema.json").read_text(
                encoding="utf-8"
            )
        )
        schema_rates: list[int] | None = None
        for rule in schema.get("allOf", []):
            cond_renderer = (
                rule.get("if", {})
                .get("properties", {})
                .get("renderer", {})
                .get("const")
            )
            enum_rates = (
                rule.get("then", {})
                .get("properties", {})
                .get("sampleRate", {})
                .get("enum")
            )
            if cond_renderer == "binaural" and isinstance(enum_rates, list):
                schema_rates = sorted(int(r) for r in enum_rates)
                break
        self.assertEqual(
            schema_rates,
            [44100, 48000, 88200, 96000, 176400, 192000],
            "Expected six binaural sample rates in playback.schema.json",
        )
        assert schema_rates is not None

        def extract_ints(pattern: str, rel_path: str) -> list[int]:
            text = (ROOT / rel_path).read_text(encoding="utf-8")
            match = re.search(pattern, text, re.DOTALL)
            self.assertIsNotNone(
                match, f"Could not locate binaural sample-rate guard in {rel_path}"
            )
            assert match is not None
            return sorted(
                set(int(v) for v in re.findall(r"\b\d{5,6}\b", match.group(0)))
            )

        runtime_guards = {
            "modules/zig-scheduler/desktop_playback.zig": extract_ints(
                r"if\s*\([^;]*?\)\s*return\s+error\.InvalidBinauralSampleRate;",
                "modules/zig-scheduler/desktop_playback.zig",
            ),
            "modules/zig-scheduler/wasapi_control.zig": extract_ints(
                r"if\s*\([^;]*?\)\s*return\s+error\.WasapiSampleRateUnsupported;",
                "modules/zig-scheduler/wasapi_control.zig",
            ),
            "modules/zig-scheduler/asio_control.zig": extract_ints(
                r"if\s*\([^;]*?\)\s*return\s+error\.InvalidBinauralSampleRate;",
                "modules/zig-scheduler/asio_control.zig",
            ),
            "modules/audio-backends/src/wasapi_pool.cpp": extract_ints(
                r"supportedDeviceRate\s*\([^)]*\)\s*noexcept\s*\{[^}]*\}",
                "modules/audio-backends/src/wasapi_pool.cpp",
            ),
            "modules/audio-backends/src/asio_device_config.h": extract_ints(
                r"IsBinauralAsioRate\s*\([^)]*\)\s*noexcept\s*\{[^}]*\}",
                "modules/audio-backends/src/asio_device_config.h",
            ),
            "modules/visualization-frontend/configuration-model.js": extract_ints(
                r"BINAURAL_DEVICE_RATES\s*=\s*Object\.freeze\(\[[^\]]+\]\)",
                "modules/visualization-frontend/configuration-model.js",
            ),
        }
        for rel_path, actual_rates in runtime_guards.items():
            self.assertEqual(
                actual_rates,
                schema_rates,
                f"Binaural sample rates in {rel_path} do not match playback.schema.json",
            )

        khz_tokens = [
            f"{rate // 1000}" if rate % 1000 == 0 else f"{rate / 1000:.1f}"
            for rate in schema_rates
        ]

        i18n_text = (
            ROOT / "modules" / "visualization-frontend" / "i18n-messages.js"
        ).read_text(encoding="utf-8")
        shared_rate_lines = re.findall(
            r"'config\.binaural\.sharedRate':\s*'([^']+)'", i18n_text
        )
        self.assertEqual(
            len(shared_rate_lines),
            2,
            "Expected EN and ZH config.binaural.sharedRate entries in i18n-messages.js",
        )
        for line in shared_rate_lines:
            for token in khz_tokens:
                self.assertIn(
                    token,
                    line,
                    f"config.binaural.sharedRate copy is missing {token} kHz: {line}",
                )

        doc_checks = [
            (
                "docs/user-guide.md",
                r"### Device sample rate\n+(.*?)(?:\n### |\Z)",
                khz_tokens,
            ),
            (
                "docs/user-guide.zh-CN.md",
                r"### 设备采样率\n+(.*?)(?:\n### |\Z)",
                khz_tokens,
            ),
            (
                "modules/binaural-renderer/README.md",
                r"\|\s*Device sample rate\s*\|([^\n]+)\|",
                khz_tokens,
            ),
            (
                "modules/binaural-renderer/README.zh-CN.md",
                r"\|\s*设备采样率\s*\|([^\n]+)\|",
                khz_tokens,
            ),
            (
                "modules/audio-backends/README.md",
                r"\|\s*Binaural WASAPI\s*\|([^\n]+)\|",
                khz_tokens,
            ),
            (
                "modules/audio-backends/README.md",
                r"\|\s*Binaural ASIO\s*\|([^\n]+)\|",
                khz_tokens,
            ),
            (
                "modules/zig-scheduler/README.md",
                r"## Rendering and device clocks\n+(.*?)(?:\n## |\Z)",
                [str(r) for r in schema_rates],
            ),
            (
                "docs/wasapi-diagnostics.md",
                r"## Source and device clocks\n+(.*?)(?:\n## |\Z)",
                [f"{r:,}" for r in schema_rates],
            ),
        ]
        for rel_path, pattern, tokens in doc_checks:
            text = (ROOT / rel_path).read_text(encoding="utf-8")
            match = re.search(pattern, text, re.DOTALL)
            self.assertIsNotNone(
                match, f"Could not find binaural sample-rate section in {rel_path}"
            )
            assert match is not None
            section = match.group(1)
            for token in tokens:
                self.assertIn(
                    token,
                    section,
                    f"{rel_path} binaural sample-rate documentation is missing '{token}'",
                )

    def test_bilingual_entry_point_language_links(self) -> None:
        readme_en_links = extract_relative_links(ROOT / "README.md")
        readme_zh_links = extract_relative_links(ROOT / "README.zh-CN.md")
        guide_en_links = extract_relative_links(ROOT / "docs" / "user-guide.md")
        guide_zh_links = extract_relative_links(ROOT / "docs" / "user-guide.zh-CN.md")
        renderer_en_path = ROOT / "modules" / "binaural-renderer" / "README.md"
        renderer_zh_path = ROOT / "modules" / "binaural-renderer" / "README.zh-CN.md"
        renderer_en_links = extract_relative_links(renderer_en_path)
        renderer_zh_links = extract_relative_links(renderer_zh_path)

        self.assertIn("modules/binaural-renderer/README.md", readme_en_links)
        self.assertNotIn("modules/binaural-renderer/README.zh-CN.md", readme_en_links)
        self.assertIn("modules/binaural-renderer/README.zh-CN.md", readme_zh_links)
        self.assertNotIn("modules/binaural-renderer/README.md", readme_zh_links)

        self.assertIn("../modules/binaural-renderer/README.md", guide_en_links)
        self.assertNotIn("../modules/binaural-renderer/README.zh-CN.md", guide_en_links)
        self.assertIn("../modules/binaural-renderer/README.zh-CN.md", guide_zh_links)
        self.assertNotIn("../modules/binaural-renderer/README.md", guide_zh_links)

        self.assertIn("README.zh-CN.md", renderer_en_links)
        self.assertIn(
            "../../docs/user-guide.md#head-tracking-and-windows-spatial-sound",
            renderer_en_links,
        )
        self.assertIn("README.md", renderer_zh_links)
        self.assertIn(
            "../../docs/user-guide.zh-CN.md#头部追踪与重复空间化",
            renderer_zh_links,
        )

        for _, heading_text, _ in extract_headings(renderer_en_path):
            self.assertNotRegex(
                heading_text,
                r"[\u4e00-\u9fff]",
                f"English renderer README heading contains CJK characters: {heading_text}",
            )

    def test_binaural_ui_labels_and_storage_docs_parity(self) -> None:
        i18n_text = (
            ROOT / "modules" / "visualization-frontend" / "i18n-messages.js"
        ).read_text(encoding="utf-8")
        en_msgs, zh_msgs = extract_i18n_messages(i18n_text)
        guide_en = (ROOT / "docs" / "user-guide.md").read_text(encoding="utf-8")
        guide_zh = (ROOT / "docs" / "user-guide.zh-CN.md").read_text(encoding="utf-8")

        required_i18n_keys = (
            "config.sofaLibrary.startWizard",
            "config.l1.title",
            "config.l1.left",
            "config.l1.right",
            "config.l1.sensitivityLabel",
            "config.l1.sensitivity.conservative",
            "config.l1.sensitivity.nominal",
            "config.l1.sensitivity.sensitive",
            "config.l1.compile",
            "app.binaspect.tap.binauralOutput",
            "app.binaspect.tap.postHptf",
            "app.binaspect.tap.preBinaural",
            "app.binaspect.tap.postBinaural",
            "app.binaspect.tap.preHptf",
            "app.binaspect.tap.postOutputProcessing",
            "app.binaspect.tap.renderReady",
            "app.binaspect.tap.deviceOutput",
            "app.binaspect.tap.analysisOutput",
        )
        for key in required_i18n_keys:
            self.assertIn(key, en_msgs, f"Missing EN i18n key: {key}")
            self.assertIn(key, zh_msgs, f"Missing ZH i18n key: {key}")
            self.assertIn(
                en_msgs[key],
                guide_en,
                f"docs/user-guide.md is missing EN UI label for '{key}': {en_msgs[key]}",
            )
            self.assertIn(
                zh_msgs[key],
                guide_zh,
                f"docs/user-guide.zh-CN.md is missing ZH UI label for '{key}': {zh_msgs[key]}",
            )

        for rel_path, text in (
            ("docs/user-guide.md", guide_en),
            ("docs/user-guide.zh-CN.md", guide_zh),
        ):
            self.assertIn(
                r"%LOCALAPPDATA%\Merula\sofa-libraries.json",
                text,
                f"{rel_path} must document sofa-libraries.json persistence",
            )
            self.assertNotIn(
                "binaural.sofaLibrary",
                text,
                f"{rel_path} still references stale binaural.sofaLibrary persistence",
            )
            self.assertNotIn(
                "#signalPathRecenter",
                text,
                f"{rel_path} exposes raw DOM ID #signalPathRecenter",
            )
            self.assertNotIn(
                "#binaspectPanel",
                text,
                f"{rel_path} exposes raw DOM ID #binaspectPanel",
            )
            self.assertIsNone(
                re.search(r"`#[a-z][A-Za-z0-9]*[A-Z][A-Za-z0-9]*`", text),
                f"{rel_path} exposes a raw camelCase DOM ID selector",
            )

        raw_tap_enums = (
            "binaural-output",
            "post-binaural-pre-hptf",
            "post-hptf",
            "pre-binaural",
            "post-binaural",
            "pre-hptf",
            "post-output-processing",
            "render-ready",
            "device-output",
            "analysis-output",
        )
        for rel_path, heading, text in (
            ("docs/user-guide.md", r"### Observatory Binaspect panel", guide_en),
            (
                "docs/user-guide.zh-CN.md",
                r"### 声航 Binaspect 双耳分析面板",
                guide_zh,
            ),
        ):
            match = re.search(rf"{heading}\n+(.*?)(?:\n## |\n### |\Z)", text, re.DOTALL)
            self.assertIsNotNone(
                match, f"Could not locate Binaspect section in {rel_path}"
            )
            assert match is not None
            section = match.group(1)
            for raw_enum in raw_tap_enums:
                self.assertNotIn(
                    raw_enum,
                    section,
                    f"{rel_path} Binaspect section exposes raw tap-point enum '{raw_enum}'",
                )

    def test_no_legacy_nsp_runtime_references_in_user_docs(self) -> None:
        legacy_path_re = re.compile(r"(?i)C:[/\\]+NSP\b")
        wasapi_example = (
            ROOT / "modules" / "zig-scheduler" / "playback.wasapi.example.json"
        ).read_text(encoding="utf-8")
        self.assertIsNone(
            legacy_path_re.search(wasapi_example),
            "modules/zig-scheduler/playback.wasapi.example.json still contains a legacy C:\\NSP path",
        )

        user_docs = (
            "README.md",
            "README.zh-CN.md",
            "docs/user-guide.md",
            "docs/user-guide.zh-CN.md",
            "docs/capture-compatibility.md",
            "docs/runtime-details.md",
            "modules/binaural-renderer/README.md",
            "modules/binaural-renderer/README.zh-CN.md",
        )
        historical_attribution_re = re.compile(
            r"(?i)\blegacy\s+NSP\b|旧版\s*NSP|NativeSpatialPipe"
        )
        for rel_path in user_docs:
            text = (ROOT / rel_path).read_text(encoding="utf-8")
            self.assertIsNone(
                legacy_path_re.search(text),
                f"{rel_path} still contains a legacy C:\\NSP path",
            )
            for line_no, line in enumerate(iter_non_code_lines(text), start=1):
                prose = INLINE_CODE_RE.sub("", line)
                if re.search(
                    r"\bNSP\b", prose
                ) and not historical_attribution_re.search(prose):
                    self.fail(
                        f"{rel_path} contains an active legacy NSP runtime reference "
                        f"(non-code line {line_no}): {line.strip()}"
                    )


if __name__ == "__main__":
    unittest.main()
