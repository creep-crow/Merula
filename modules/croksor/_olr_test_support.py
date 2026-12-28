# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Offline ROAR tests use the pinned product's real types and a public PCM fixture."""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
import struct
import subprocess
import tomllib

from _test_harness import REPO_ROOT as ROOT, prepend_llvm_to_path, resolve_llvm_bin

# Several contracts assert the return value of the render call itself. Never
# produce a passing report when Python would have elided those calls.
if not __debug__:
    raise RuntimeError("Run the OLR contracts with Python assertions enabled")

MODULE = Path(__file__).resolve().parent
PRODUCT = (
    MODULE
    / tomllib.loads((MODULE / "Cargo.toml").read_text(encoding="utf-8"))[
        "dependencies"
    ]["aom-roar"]["path"]
).resolve()
PIN = "9db9db327af0e578e0098fa4176cdb98f34b90bb"
RUST = (
    ROOT / "work/rust/rustup/toolchains/1.97.1-x86_64-pc-windows-gnullvm/bin/rustc.exe"
)
CANDIDATE = ROOT / "build/nsp-product/runtime/release/nsp_croksor.dll"
REFERENCE = ROOT / "build/ci-test/olr-reference/release/nsp_croksor.dll"


def rust_path(path: Path) -> str:
    return json.dumps(path.resolve(strict=True).as_posix(), ensure_ascii=False)


def compile_probe(source: Path, exe: Path, *options: str) -> dict[str, str]:
    llvm = resolve_llvm_bin(ROOT, tools=("clang.exe", "libunwind.dll"), strict=True)
    env = prepend_llvm_to_path(llvm)
    subprocess.run(
        [
            str(RUST),
            "--edition=2024",
            "-O",
            "-C",
            f"linker={llvm / 'clang.exe'}",
            str(source),
            *options,
            "-o",
            str(exe),
        ],
        env=env,
        check=True,
    )
    return env


def kernel_probe(source_root: Path, out: Path, name: str, body: str) -> None:
    """Compile as a standalone executable so no upstream test-only crates are needed."""
    out.mkdir(parents=True, exist_ok=True)
    source, exe = out / f"{name}.rs", out / f"{name}.exe"
    src = source_root / "src"
    prefix = (
        "#![allow(dead_code,unused_imports)]\n"
        f"#[path={rust_path(src / 'common/mod.rs')}] mod common;\n"
        f"#[path={rust_path(src / 'utility/mod.rs')}] mod utility;\n"
    )
    source.write_text(prefix + body, encoding="utf-8")
    env = compile_probe(source, exe)
    subprocess.run([str(exe)], env=env, check=True)


def baseline_source(checkout: Path, relative_path: str) -> bytes:
    """Read the original release blob even when checkout contains local patches."""
    if (
        subprocess.check_output(
            ["git", "-C", checkout, "rev-parse", "HEAD"], text=True
        ).strip()
        != PIN
    ):
        raise ValueError(f"Expected the validated ROAR 1.2.1 pin in {checkout}")
    return subprocess.check_output(
        ["git", "-C", checkout, "show", f"{PIN}:{relative_path}"]
    )


def validate_pair(reference: Path, candidate: Path) -> None:
    if not reference.is_file() or not candidate.is_file():
        raise FileNotFoundError(
            f"Supply independent reference and candidate artifacts: {reference}, {candidate}"
        )
    if (
        reference.samefile(candidate)
        or hashlib.sha256(reference.read_bytes()).digest()
        == hashlib.sha256(candidate.read_bytes()).digest()
    ):
        raise ValueError("Comparison requires two distinct artifacts")


def packets(count: int = 800) -> tuple[list[bytes], dict[str, object]]:
    """Deterministic 128 moving objects and a 7.1.4 bed at 48 kHz, no user capture."""
    if count < 1:
        raise ValueError("At least one packet is required")
    silence = struct.pack("<480f", *([0.0, -0.0] * 240))
    planes = [
        struct.pack(
            "<480f", *((((j * 17 + k * 7) % 257) - 128) / 65536 for j in range(480))
        )
        for k in range(64)
    ]
    result = []
    digest = hashlib.sha256()
    for seq in range(count):
        properties = bytearray(140 * 32)
        audio = []
        for slot in range(140):
            typ = 1 if slot < 128 else 2 << (slot - 128)
            frame = seq if slot % 3 == 0 else seq % 4 if slot % 3 == 1 else 0
            x = ((slot * 17 + frame * 11) % 61 - 30) / 32
            y = ((slot * 7 + frame * 13) % 43 - 21) / 32
            z = ((slot * 3 + frame * 5) % 67 - 33) / 32
            struct.pack_into(
                "<4I4f",
                properties,
                32 * slot,
                slot + 1,
                480,
                typ,
                5 if seq == 0 else 4,
                x,
                y,
                z,
                1.0,
            )
            quiet = seq % 41 in (8, 9) or (seq + slot) % 7 == 0
            audio.append(silence if quiet else planes[(slot + seq * 3) % len(planes)])
        packet = bytes(properties) + b"".join(audio)
        digest.update(packet)
        result.append(packet)
    return result, {
        "kind": "synthetic-olr-128-objects-12-bed-v1",
        "packets": count,
        "frames": 480,
        "sampleRate": 48000,
        "sha256": digest.hexdigest(),
    }


def cargo_release(manifest: Path, target: Path) -> None:
    """Build a disposable offline fixture with the same compiler as Build.ps1."""
    import os

    cargo_home = ROOT / "work/rust/cargo"
    env = prepend_llvm_to_path(
        env=dict(
            os.environ,
            CARGO_HOME=str(cargo_home),
            RUSTUP_HOME=str(ROOT / "work/rust/rustup"),
        )
    )
    subprocess.run(
        [
            str(cargo_home / "bin/cargo.exe"),
            "+1.97.1-x86_64-pc-windows-gnullvm",
            "--config",
            str(ROOT / "tools/aoip/cargo-official-index.toml"),
            "build",
            "--release",
            "--locked",
            "--offline",
            "--manifest-path",
            str(manifest),
            "--target-dir",
            str(target),
        ],
        env=env,
        check=True,
        cwd=manifest.parent,
    )
