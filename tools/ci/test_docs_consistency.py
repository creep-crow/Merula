"""CI checks for Markdown link integrity, heading anchors, and bilingual doc parity."""

from __future__ import annotations

import re
import unittest
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[2]
DOC_FILES = [
    ROOT / "README.md",
    ROOT / "README.zh-CN.md",
    *sorted((ROOT / "docs").glob("*.md")),
]
BILINGUAL_PAIRS = [
    (ROOT / "README.md", ROOT / "README.zh-CN.md"),
    (ROOT / "docs" / "user-guide.md", ROOT / "docs" / "user-guide.zh-CN.md"),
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


if __name__ == "__main__":
    unittest.main()
