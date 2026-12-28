# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Offline pre-upgrade Croksor comparison with a two-layer ROAR 1.2.1 baseline."""

import argparse
import ctypes as C
import hashlib
import io
import itertools
import json
import math
import os
from pathlib import Path
import struct
import subprocess
import tarfile
from tempfile import TemporaryDirectory

from _olr_test_support import (
    CANDIDATE,
    MODULE,
    PIN,
    PRODUCT,
    REFERENCE,
    ROOT,
    cargo_release,
    compile_probe,
    validate_pair,
)
from _test_harness import add_llvm_dll_directory, load_croksor_library

# Compare the pre-upgrade Merula adapter and its locked dependencies.
BEFORE = "a407be9aa59eb3f19af5211e4f3de439c4289dd3"
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--reference", type=Path, help="Independent prebuilt reference DLL")
parser.add_argument("--candidate", type=Path, default=CANDIDATE)
parser.add_argument("--source-root", type=Path, default=PRODUCT)
parser.add_argument("--output", type=Path, default=ROOT / "build/ci-test/olr-input")
parser.add_argument("--reference-target", type=Path, default=REFERENCE.parents[1])
args = parser.parse_args()
if not args.candidate.is_file():
    parser.error("Build the Croksor product DLL first or supply --candidate")
OUT = args.output.resolve()
OUT.mkdir(parents=True, exist_ok=True)


def archive(checkout, revision, dest, *paths):
    data = subprocess.check_output(
        ["git", "-C", checkout, "archive", "--format=tar", revision, *paths]
    )
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        tar.extractall(dest, filter="data")


def build_reference():
    target = args.reference_target.resolve()
    if (target / "release/nsp_croksor.dll").resolve() == args.candidate.resolve():
        parser.error("The reference build must not overwrite the candidate DLL")
    if subprocess.run(
        ["git", "-C", ROOT, "cat-file", "-e", f"{BEFORE}^{{commit}}"],
        stderr=subprocess.DEVNULL,
    ).returncode:
        parser.error(
            f"Reference revision {BEFORE} is unavailable. Supply --reference or use a clone containing that revision."
        )
    with TemporaryDirectory(dir=OUT) as tmp:
        base = Path(tmp)
        archive(
            ROOT,
            BEFORE,
            base,
            "modules/croksor/src",
            "modules/croksor/Cargo.toml",
            "modules/croksor/Cargo.lock",
            "modules/binaural-renderer",
            "modules/lsac-adapter",
        )
        # Keep the product algorithms out of the baseline. Both bridges use
        # the same 1.2.1 public math and only the baseline omits the five optimizations.
        roar = base / "roar"
        archive(args.source_root, PIN, roar, "Cargo.toml", "src", "LICENSE", "PATENTS")
        # An archive nested in the working repository must not inherit its
        # prefix. Otherwise git apply can return success after skipping files.
        patch_env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(base))
        for key in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
            patch_env.pop(key, None)
        for layer in ("host", "recovery"):
            patch = MODULE / f"patches/roar-1.2.1-{layer}.patch"
            subprocess.run(
                [
                    "git",
                    "-C",
                    roar,
                    "-c",
                    "core.autocrlf=false",
                    "apply",
                    "--no-index",
                    "--whitespace=error",
                    patch,
                ],
                check=True,
                env=patch_env,
            )
        if "prepare_olr_geometry(" not in (
            roar / "src/renderer/roar_renderer.rs"
        ).read_text(encoding="utf-8") or "fn queue_next(" not in (
            roar / "src/renderer/olr/block_processing_channel.rs"
        ).read_text(encoding="utf-8"):
            raise RuntimeError("ROAR reference layers were skipped")
        manifest = base / "modules/croksor/Cargo.toml"
        # Inferno is an optional dependency. Cargo still verifies its path.
        text = (
            manifest.read_text(encoding="utf-8")
            .replace("../../work/roar-product-1.1", "../../roar")
            .replace(
                "../inferno-windows/",
                (ROOT / "modules/inferno-windows").as_posix() + "/",
            )
        )
        manifest.write_text(text, encoding="utf-8")
        lock = manifest.with_name("Cargo.lock")
        text = lock.read_text(encoding="utf-8").replace(
            'name = "aom-roar"\nversion = "1.1.0"',
            'name = "aom-roar"\nversion = "1.2.1"',
        )
        lock.write_text(text, encoding="utf-8")
        cargo_release(manifest, target)
    return target / "release/nsp_croksor.dll"


test_root = OUT / "input-tests.rs"
inputs = {"capture_input": "input/capture_input.rs", "olr_input": "render/olr_input.rs"}
test_root.write_text(
    "".join(
        f'#[path = "{(MODULE / "src" / path).as_posix()}"]\nmod {name};\n'
        for name, path in inputs.items()
    ),
    encoding="utf-8",
)
test_exe = OUT / "input-tests.exe"
env = compile_probe(test_root, test_exe, "--test")
subprocess.run([str(test_exe)], check=True, env=env)
directories = [add_llvm_dll_directory(root=ROOT)]
paths = [args.reference or build_reference(), args.candidate]
validate_pair(*paths)

libs = [
    load_croksor_library(path, bind_pipeline=False, require_packet=True)
    for path in paths
]
bed = [2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096]


def packet(seq, count=14, flags=None, silent=False):
    types = [1] * (count - 12) + bed if count >= 12 else [1] * count
    flag = flags if flags is not None else (5 if seq == 0 else 4 if seq % 3 == 0 else 0)
    props = b"".join(
        struct.pack("<4I4f", i + 1, 480, t, flag, 3 + seq * 0.01, -4.0, 12.0, 0.25)
        for i, t in enumerate(types)
    )
    pcm = b"".join(
        struct.pack(
            "<480f",
            *[0.0 if silent else math.sin(j * 0.03 + i) * 0.001 for j in range(480)],
        )
        for i in range(count)
    )
    return props + pcm


checks = []


def compare(name, packets, mode=0, gain=0, scaled=0, expect_error=False):
    handles = [
        lib.nsp_packet_create(480, 48000, mode, gain, scaled, 2.0) for lib in libs
    ]
    digest = hashlib.sha256()
    last = 0
    results = []
    try:
        assert all(handles)
        for seq, count, data in packets:
            outputs = [(C.c_float * (12 * 480))() for _ in libs]
            codes = [
                lib.nsp_packet_render(h, seq, count, data, len(data), out, len(out))
                for lib, h, out in zip(libs, handles, outputs)
            ]
            assert codes[0] == codes[1], (name, codes)
            last = codes[0]
            if last:
                assert expect_error and last == -22, (name, last)
                break
            assert bytes(outputs[0]) == bytes(outputs[1]), name
            results.append(bytes(outputs[0]))
            digest.update(results[-1])
        assert bool(last) == expect_error, name
        checks.append(
            dict(
                name=name,
                byteIdentical=True if results else None,
                comparedBlocks=len(results),
                status=last,
                sha256=digest.hexdigest() if results else None,
            )
        )
    finally:
        for lib, h in zip(libs, handles):
            if h:
                lib.nsp_packet_destroy(h)
    return results


for mode, gain, scaled in itertools.product((0, 1), repeat=3):
    compare(
        f"policy-{mode}-{gain}-{scaled}",
        [(i, 14, packet(i)) for i in range(12)],
        mode,
        gain,
        scaled,
    )
compare("160-slots", [(0, 160, packet(0, 160))])
silent = compare("unknown-silent", [(0, 1, packet(0, 1, flags=0, silent=True))])
assert silent[0] == bytes(12 * 480 * 4)
compare("unknown-audible", [(0, 1, packet(0, 1, flags=0))], expect_error=True)
# A gap now resynchronizes and applies an exact 64-sample fade per output plane.
continued = compare("continuous", [(0, 14, packet(0)), (1, 14, packet(2))])[-1]
recovered = compare("sequence-gap", [(0, 14, packet(0)), (2, 14, packet(2))])[-1]
expected = bytearray(continued)
for channel in range(12):
    for i in range(64):
        start = (channel * 480 + i) * 4
        value = struct.unpack_from("<f", continued, start)[0]
        struct.pack_into("<f", expected, start, value * i / 64)
assert recovered == expected and recovered != continued
compare(
    "retire-and-recreate",
    [(i, 14, packet(i, flags=12 if i == 3 else 5 if i == 4 else 4)) for i in range(8)],
)
changed = packet(1, 1, flags=0)
changed = struct.pack("<I", 99) + changed[4:]
compare(
    "identity-reset-unknown", [(0, 1, packet(0, 1)), (1, 1, changed)], expect_error=True
)
data = packet(0, 1)
for name, bad in [
    ("length", data[:-1]),
    ("pcm-nan", data[:32] + struct.pack("<f", float("nan")) + data[36:]),
    ("property-nan", data[:16] + struct.pack("<f", float("nan")) + data[20:]),
]:
    compare(name, [(0, 1, bad)], expect_error=True)
# Future channel types are ignored without poisoning subsequent input.
unknown = data[:8] + struct.pack("<I", 0x80000000) + data[12:]
ignored, live = compare("unsupported-type", [(0, 1, unknown), (1, 1, data)])
assert ignored == bytes(12 * 480 * 4)
assert any(abs(v) > 1e-7 for (v,) in struct.iter_unpack("<f", live))
report = dict(
    passed=True,
    baseline=str(args.reference) if args.reference else BEFORE,
    baselineRoar=None if args.reference else dict(pin=PIN, layers=["host", "recovery"]),
    baselineDllSha256=hashlib.sha256(paths[0].read_bytes()).hexdigest(),
    workingDllSha256=hashlib.sha256(paths[1].read_bytes()).hexdigest(),
    checks=checks,
    scope="Offline raw decoder tests and OLR comparison. No ASIO or capture.",
)
(OUT / "input-checks.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
print(
    f"Passed {len(checks)} OLR before/after comparisons; evidence: {OUT / 'input-checks.json'}"
)
