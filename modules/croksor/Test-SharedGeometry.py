# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Verify private speaker geometry lifetime and PCM against an independent DLL."""

import argparse
import ctypes as C
import hashlib
import json
from pathlib import Path
import shutil
import struct
from tempfile import TemporaryDirectory
import tomllib

from _olr_test_support import (
    MODULE,
    PRODUCT,
    REFERENCE,
    ROOT,
    cargo_release,
    packets as make_packets,
    validate_pair,
)
from _test_harness import add_llvm_dll_directory, load_croksor_library

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--source-root", type=Path, default=PRODUCT)
parser.add_argument("--reference", type=Path, default=REFERENCE)
parser.add_argument(
    "--diagnostic", type=Path, help="Previously built private diagnostic DLL"
)
parser.add_argument("--output", type=Path, default=ROOT / "build/ci-test/olr-geometry")
args = parser.parse_args()
if not args.reference.is_file():
    parser.error(
        "Run Test-InputBoundary.py first or supply an independent DLL with --reference"
    )
OUT = args.output.resolve()
OUT.mkdir(parents=True, exist_ok=True)


def build_diagnostic():
    # Inject counters only into two disposable source copies. No diagnostic
    # exports or object addresses are added to either production library.
    target = OUT / "target"
    with TemporaryDirectory(dir=OUT) as scratch:
        base = Path(scratch)
        for src, dst in [(MODULE, base / "bridge"), (args.source_root, base / "roar")]:
            shutil.copytree(src / "src", dst / "src")
            shutil.copyfile(src / "Cargo.toml", dst / "Cargo.toml")
        shutil.copyfile(MODULE / "Cargo.lock", base / "bridge/Cargo.lock")
        manifest = base / "bridge/Cargo.toml"
        text = manifest.read_text(encoding="utf-8")
        product = tomllib.loads(text)["dependencies"]["aom-roar"]["path"]
        text = text.replace(product, "../roar").replace(
            "[lib]", '[lib]\nname = "olr_geometry_probe"'
        )
        for dep in ("binaural-renderer", "lsac-adapter", "inferno-windows"):
            text = text.replace(f"../{dep}", (ROOT / "modules" / dep).as_posix())
        manifest.write_text(text, encoding="utf-8")
        olr = base / "roar/src/renderer"
        calc = olr / "olr/custom_gain_calculator.rs"
        method = "pub fn new(layout_enum: crate::common::definitions::OutputLayout) -> Result<Self, OarError> {"
        source = calc.read_text(encoding="utf-8")
        if source.count(method) != 1:
            raise RuntimeError("Review the new ROAR gain calculator constructor")
        source = source.replace(
            method,
            method
            + "\n        crate::BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);",
        )
        calc.write_text(source, encoding="utf-8")
        with (base / "roar/src/lib.rs").open("a", encoding="utf-8") as f:
            f.write(
                "\nstatic BUILDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n"
            )
        with (olr / "roar_renderer.rs").open("a", encoding="utf-8") as f:
            f.write(r"""
impl RoarRenderer {
    pub fn geometry_probe(&self) -> [u64; 3] {
        let Some((_, geom)) = &self.olr_geometry else { return [0;3] };
        [Arc::as_ptr(geom) as *const () as usize as u64, Arc::strong_count(geom) as u64,
         crate::BUILDS.load(std::sync::atomic::Ordering::Relaxed)]
    }
}
""")
        with (base / "bridge/src/packet.rs").open("a", encoding="utf-8") as f:
            f.write(r"""
#[unsafe(no_mangle)]
pub unsafe extern "C" fn merula_test_olr_geometry(p: *const Engine, out: *mut [u64; 3]) -> i32 {
    if p.is_null() || out.is_null() { return -22; }
    unsafe { *out = (*p).olr.rdr.geometry_probe(); }
    0
}
""")
        cargo_release(manifest, target)
    return target / "release/olr_geometry_probe.dll"


diag_path = args.diagnostic or build_diagnostic()
validate_pair(args.reference, diag_path)
packets, source = make_packets(5)
search = add_llvm_dll_directory(root=ROOT)
diag, reference = [
    load_croksor_library(path, bind_pipeline=False, require_packet=True)
    for path in (diag_path, args.reference)
]
diag.merula_test_olr_geometry.argtypes = [C.c_void_p, C.POINTER(C.c_uint64)]
diag.merula_test_olr_geometry.restype = C.c_int


def geometry(h):
    info = (C.c_uint64 * 3)()
    assert diag.merula_test_olr_geometry(h, info) == 0
    return tuple(info)


handles = []
refs = []
pointers = []
checks = []
try:
    for block in range(4):
        h = diag.nsp_packet_create(480, 48000, 0, 0, 1, 1.0)
        r = reference.nsp_packet_create(480, 48000, 0, 0, 1, 1.0)
        handles.append(h)
        refs.append(r)
        assert h and r
        ptr, count, builds = geometry(h)
        assert ptr and count == 1
        assert builds == block + 1
        pointers.append(ptr)
    assert len(set(pointers)) == 4
    for seq in range(5):
        for block, (h, r) in enumerate(zip(handles, refs)):
            if not h:
                continue
            packet = bytearray(packets[seq])
            dynamics = [
                i
                for i in range(140)
                if struct.unpack_from("<I", packet, i * 32 + 8)[0] == 1
            ]
            if seq == 1:
                for i in dynamics:
                    flags = struct.unpack_from("<I", packet, i * 32 + 12)[0]
                    struct.pack_into("<I", packet, i * 32 + 12, flags | 4)
                    struct.pack_into(
                        "<3f", packet, i * 32 + 16, 0.1 * (block + 1), 0.2, -0.8
                    )
            if seq == 2:
                i = dynamics[0]
                flags = struct.unpack_from("<I", packet, i * 32 + 12)[0]
                struct.pack_into("<I", packet, i * 32 + 12, flags | 5)
            output = [(C.c_float * (480 * 12))() for _ in range(2)]
            for lib, engine, out in zip([diag, reference], [h, r], output):
                assert (
                    lib.nsp_packet_render(
                        engine, seq, 140, bytes(packet), len(packet), out, 480 * 12
                    )
                    == 0
                )
            assert bytes(output[0]) == bytes(output[1]), (seq, block)
            ptr, count, builds = geometry(h)
            assert ptr == pointers[block] and count == 257, (seq, block, count)
            assert builds == 4
            checks.append(
                dict(
                    block=block,
                    sequence=seq,
                    geometryReferences=count,
                    geometryBuilds=0,
                    pcmSha256=hashlib.sha256(bytes(output[0])).hexdigest(),
                )
            )
        if seq == 2:
            diag.nsp_packet_destroy(handles[0])
            reference.nsp_packet_destroy(refs[0])
            handles[0] = refs[0] = None
    assert len(checks) == 18
finally:
    for lib, values in [(diag, handles), (reference, refs)]:
        for h in values:
            if h:
                lib.nsp_packet_destroy(h)
result = dict(
    passed=True,
    source=source,
    dllSha256={
        str(p): hashlib.sha256(p.read_bytes()).hexdigest()
        for p in (diag_path, args.reference)
    },
    contexts=4,
    initialGeometryBuilds=4,
    checks=checks,
    note="Diagnostic-only geometry introspection; 257 refs = context +128 object renderers +128 channel interpreters. Object replacement reuses geometry; closing one context leaves other three rendering bit-identically. No new production diagnostics ABI.",
)
(OUT / "four-contexts.json").write_text(
    json.dumps(result, indent=2) + "\n", encoding="utf-8"
)
print(
    "Four contexts / four builds; 18 PCM/lifetime checks passed; no per-packet or replacement geometry rebuilds"
)
