# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Focused hierarchy correction check; existing N09/N10 development artifacts only.
No endpoint, driver, or production deployment. Build the bridge first.
"""

import ctypes as C
import hashlib
import json
import math
import struct
import time

from _test_harness import (
    REPO_ROOT as ROOT,
    add_llvm_dll_directory,
    load_croksor_library,
)

OUT = ROOT / "build/dev16-renderer-boundary"
RUN = OUT / str(time.time_ns())
RUN.mkdir(parents=True)
old_path = ROOT / "build/dev16-n09-radius/release/nsp_croksor.dll"
new_path = ROOT / "build/dev16-n10-renderer/release/nsp_croksor.dll"
lira_path = ROOT / "build/dev16-n10-renderer/standalone/NSP.SpatialRenderer.dll"
search = add_llvm_dll_directory(root=ROOT)

old = load_croksor_library(old_path, bind_packet=False)
new = load_croksor_library(new_path, bind_packet=False)


def packet(seq, xyz):
    return struct.pack("<4I4f", 1, 480, 1, 7, *xyz, 0.5) + b"".join(
        struct.pack("<f", 0.01 * math.sin((seq * 480 + f) * 0.03)) for f in range(480)
    )


packets = [
    packet(i, xyz)
    for i, xyz in enumerate(
        [(0.3, 0.6, -0.8), (2, 1, -4), (0.3, -1, -0.8), (0, 0, 0)] * 6
    )
]


def render(lib, name, scaled=1, lira=False):
    path = RUN / (name + ".f32")
    handle = (
        lib.nsp_pipeline_create_spatial(
            480, 64, str(lira_path).encode(), str(path).encode()
        )
        if lira
        else lib.nsp_pipeline_create_with_position_mapping(
            480, 64, 0, 0, scaled, 1.0, str(path).encode()
        )
    )
    assert handle, name
    try:
        for seq, raw in enumerate(packets):
            assert lib.nsp_pipeline_submit(handle, seq, 1, raw, len(raw)) == 0
        size = lib.nsp_pipeline_finish(handle, None, 0)
        assert size > 0
        buf = C.create_string_buffer(size)
        lib.nsp_pipeline_finish(handle, buf, size)
        report = json.loads(buf.value)
        assert report["passed"], report
        if lib is new:
            assert (report["renderer"], report["rendererMode"]) == (
                ("lira", None) if lira else ("roar", "olr")
            )
        (RUN / (name + ".json")).write_text(
            json.dumps(report, indent=2), encoding="utf-8"
        )
        return path.read_bytes()
    finally:
        lib.nsp_pipeline_destroy(handle)


cases = []
for scaled in [0, 1]:
    before = render(old, "old-roar-olr-" + str(scaled), scaled)
    after = render(new, "roar-olr-" + str(scaled), scaled)
    assert before == after
    cases.append(
        dict(
            backend="roar",
            mode="olr",
            scaled=scaled,
            byteExact=True,
            sha256=hashlib.sha256(after).hexdigest(),
        )
    )
after = render(new, "lira", lira=True)
baseline = (
    ROOT / "build/dev16-n10-renderer/runs/1792585873929348200/motion-and-room.f32"
)
assert after == baseline.read_bytes()
cases.append(
    dict(
        backend="lira",
        mode=None,
        byteExact=True,
        sha256=hashlib.sha256(after).hexdigest(),
    )
)
(RUN / "checks.json").write_text(
    json.dumps(
        dict(
            passed=True,
            cases=cases,
            scope="Hierarchy and unchanged PCM; no hardware",
            bridgeSha256=hashlib.sha256(new_path.read_bytes()).hexdigest(),
        ),
        indent=2,
    ),
    encoding="utf-8",
)
print(RUN / "checks.json")
