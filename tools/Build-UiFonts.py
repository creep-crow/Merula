# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
# /// script
# requires-python = ">=3.12"
# dependencies = ["fonttools==4.69.1", "brotli==1.2.1"]
# ///
"""Rebuild the two OFL-licensed Chinese UI subsets from local files.

Use Python 3.12+, fonttools==4.69.1 and brotli==1.2.1 for an offline build.
Supply the following four files in the directory given by --source.

Noto Sans SC 2.004
  notosanssc.ttf
    https://raw.githubusercontent.com/google/fonts/main/ofl/notosanssc/NotoSansSC%5Bwght%5D.ttf
  notosanssc-OFL.txt
    https://raw.githubusercontent.com/google/fonts/main/ofl/notosanssc/OFL.txt

Smiley Sans 2.0.1
  smileysans.ttf (SmileySans-Oblique.ttf from the release archive)
    https://github.com/atelier-anchor/smiley-sans/releases/download/v2.0.1/smiley-sans-v2.0.1.zip
  smileysans-OFL.txt
    https://raw.githubusercontent.com/atelier-anchor/smiley-sans/main/LICENSE
"""

import argparse
from dataclasses import dataclass
from hashlib import sha256
from io import BytesIO
from pathlib import Path
import re

FRONTEND = Path(__file__).resolve().parents[1] / "modules/visualization-frontend"
# Leave Latin text, digits, units and math symbols to their dedicated faces.
HAN = re.compile(r"[\u3000-\u303f\u3400-\u9fff\uff01-\uff60]")


@dataclass(frozen=True)
class Face:
    source: str
    family: str
    style: str
    version: str
    font_sha256: str
    license_sha256: str


FACES = (
    Face(
        "notosanssc",
        "Merula Han UI",
        "Thin",
        "2.004",
        "a3041811a78c361b1de50f953c805e0244951c21c5bd412f7232ef0d899af0da",
        "1c05c68c34f9708415aada51f17e1b0092d2cea709bf4a94cd38114f9e73d7d9",
    ),
    Face(
        "smileysans",
        "Merula Han Motion",
        "Oblique",
        "2.0.1",
        "b447d7e781f08bc95c4c9f23ba71ed2b8ebb639aa7184485c71c4ca5afcd25c4",
        "9401f4050f1b66c26b6ccdc8b0e14a3c1cc37aac122eda84386f25854a9bec72",
    ),
)


def repertoire():
    chars = set()
    for path in FRONTEND.iterdir():
        if path.name.startswith("test-") or path.suffix not in {
            ".css",
            ".html",
            ".js",
            ".json",
            ".py",
        }:
            continue
        chars.update(HAN.findall(path.read_text(encoding="utf-8")))
    if not chars:
        raise ValueError(f"No Chinese text found in {FRONTEND}")
    return "".join(sorted(chars))


def checked(path, expected):
    data = path.read_bytes()
    if path.suffix == ".txt":
        data = data.replace(b"\r\n", b"\n")
    if sha256(data).hexdigest() != expected:
        raise ValueError(f"Unexpected SHA-256 for {path}")
    return data


def notices(font):
    return {
        (n.nameID, n.platformID, n.langID, n.toUnicode())
        for n in font["name"].names
        if n.nameID in {0, 13, 14}
    }


def build(face, source, chars):
    # Keep --help available before the optional font tools are installed.
    from fontTools import subset
    from fontTools.ttLib import TTFont, woff2

    if not woff2.haveBrotli:
        raise ValueError("WOFF2 compression requires brotli==1.2.1")
    raw = checked(source / f"{face.source}.ttf", face.font_sha256)
    license_text = checked(source / f"{face.source}-OFL.txt", face.license_sha256)
    # Strip upstream trailing spaces after checking the original OFL text.
    license_text = b"".join(line.rstrip() + b"\n" for line in license_text.splitlines())
    font = TTFont(BytesIO(raw), recalcTimestamp=False)
    original_notices = notices(font)
    missing = set(map(ord, chars)) - font.getBestCmap().keys()
    if missing:
        raise ValueError(f"{face.source} lacks {''.join(map(chr, sorted(missing)))}")

    options = subset.Options()
    options.name_IDs = ["*"]
    options.name_languages = ["*"]
    options.name_legacy = True
    subsetter = subset.Subsetter(options=options)
    subsetter.populate(text=chars)
    subsetter.subset(font)

    # Rename all locales, including legacy and variable-family names. Preserve
    # original copyright, license and attribution records verbatim.
    prefix = face.family.replace(" ", "")
    postscript = f"{prefix}-{face.style}"
    names = {
        1: face.family,
        3: f"{face.version};MRLA;{postscript}",
        4: f"{face.family} {face.style}",
        6: postscript,
        16: face.family,
        18: face.family,
        21: face.family,
        25: prefix,
    }
    for entry in font["name"].names:
        if entry.nameID in names:
            entry.string = names[entry.nameID].encode(entry.getEncoding())

    buffer = BytesIO()
    font.flavor = "woff2"
    font.save(buffer)
    result = TTFont(buffer)
    if notices(result) != original_notices or not original_notices:
        raise ValueError(f"{face.family} lost copyright or license records")
    if result["name"].getBestFamilyName() != face.family or any(
        n.toUnicode() != names[n.nameID]
        for n in result["name"].names
        if n.nameID in names
    ):
        raise ValueError(f"{face.family} failed OFL family renaming")
    if set(result.getBestCmap()) != set(map(ord, chars)):
        raise ValueError(f"{face.family} has an unexpected repertoire")
    if face.source == "notosanssc":
        axes = [(a.axisTag, a.minValue, a.maxValue) for a in result["fvar"].axes]
        if axes != [("wght", 100, 900)]:
            raise ValueError(f"{face.family} lost its weight axis")

    stem = face.family.lower().replace(" ", "-")
    return {f"{stem}.woff2": buffer.getvalue(), f"{stem}-OFL.txt": license_text}


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--source", type=Path, required=True, help="Local input directory"
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=FRONTEND / "assets/fonts",
        help="Output directory (default: modules/visualization-frontend/assets/fonts)",
    )
    args = parser.parse_args()
    try:
        chars = repertoire()
        files = {}
        for face in FACES:
            files.update(build(face, args.source, chars))
    except ImportError:
        parser.error("Install fonttools==4.69.1 and brotli==1.2.1 to build UI fonts")
    except (OSError, ValueError) as exc:
        parser.error(str(exc))

    # Validate both fonts before replacing any existing assets.
    args.output.mkdir(exist_ok=True, parents=True)
    print(f"{len(chars)} Chinese characters and punctuation marks")
    for name, data in files.items():
        path = args.output / name
        path.write_bytes(data)
        print(f"{sha256(data).hexdigest()}  {path}")


if __name__ == "__main__":
    main()
