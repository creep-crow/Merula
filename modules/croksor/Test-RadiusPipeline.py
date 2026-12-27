# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""N09 reliable threaded sink/file output must match the synchronous OLR engine."""

import ctypes as C
import hashlib
import json
import math
import os
import struct
import subprocess
import sys
import time

from _test_harness import (
    CALLBACK,
    REPO_ROOT as ROOT,
    add_llvm_dll_directory,
    build_croksor,
    build_zig_env,
    load_croksor_library,
    prepend_llvm_to_path,
    resolve_llvm_bin,
    resolve_zig,
)

sys.path.insert(0, str(ROOT / "work/consumer-deps"))
import numpy as np  # noqa: E402

OUT = ROOT / "build/dev16-n09-radius"
RUN = OUT / "pipeline-runs" / str(time.time_ns())
RUN.mkdir(parents=True)
build_croksor("build/dev16-n09-radius", root=ROOT, timeout=120)
LLVM = resolve_llvm_bin(ROOT)
search = add_llvm_dll_directory(LLVM)
os.environ["NSP_RENDER_MMCSS"] = "1"
lib = load_croksor_library(OUT / "release/nsp_croksor.dll", require_packet=True)
results = []


def run(name, positions, scaled, reference=1.0, legacy=False):
    path = RUN / (name + ".f32")
    copies = []
    errors = []

    @CALLBACK
    def sink(context, first, pcm, frames, channels):
        if first != len(copies) * 480 or frames != 480 or channels != 12:
            errors.append("sink format/continuity")
            return -22
        copies.append(C.string_at(pcm, frames * channels * 4))
        return 0

    pipe = (
        lib.nsp_pipeline_create(480, 64, 0, 0, str(path).encode())
        if legacy
        else lib.nsp_pipeline_create_with_position_mapping(
            480, 64, 0, 0, int(scaled), reference, str(path).encode()
        )
    )
    engine = lib.nsp_packet_create(480, 48000, 0, 0, int(scaled), reference)
    assert pipe and engine, name
    expected = []
    try:
        assert lib.nsp_pipeline_set_output_sink(pipe, sink, None) == 0
        for seq, xyz in enumerate(positions):
            pcm = np.array(
                [0.01 * math.sin((seq * 480 + i) * 0.03) for i in range(480)],
                dtype="<f4",
            )
            packet = (
                struct.pack("<4I4f", 1, 480, 1, 5 if seq == 0 else 4, *xyz, 0.25)
                + pcm.tobytes()
            )
            buf = (C.c_float * (480 * 12))()
            assert (
                lib.nsp_packet_render(
                    engine, seq, 1, packet, len(packet), buf, len(buf)
                )
                == 0
            )
            expected.append(
                np.ctypeslib.as_array(buf).reshape(12, 480).T.copy().tobytes()
            )
            assert lib.nsp_pipeline_submit(pipe, seq, 1, packet, len(packet)) == 0, name
        size = lib.nsp_pipeline_finish(pipe, None, 0)
        assert 0 < size < 1024 * 1024
        report = C.create_string_buffer(size)
        assert lib.nsp_pipeline_finish(pipe, report, size) == size
        summary = json.loads(report.value)
        (RUN / (name + ".json")).write_text(
            json.dumps(summary, indent=2), encoding="utf-8"
        )
        assert summary["passed"] and not errors, (name, summary)
        mapping = summary["positionMapping"]
        assert (
            mapping["mode"] == ("scaled" if scaled else "direction")
            and mapping["reference"] == reference
        )
        assert (
            summary["rendererScheduling"]["registered"]
            and summary["rendererScheduling"]["reverted"]
        )
        assert (
            summary["outputHandoffScheduling"]["registered"]
            and summary["outputHandoffScheduling"]["reverted"]
        )
        data = b"".join(expected)
        assert b"".join(copies) == data and path.read_bytes() == data, name
        results.append(
            dict(
                name=name,
                frames=len(positions) * 480,
                byteExact=True,
                sha256=hashlib.sha256(data).hexdigest(),
                positionMapping=mapping,
            )
        )
        return data
    finally:
        lib.nsp_packet_destroy(engine)
        lib.nsp_pipeline_destroy(pipe)


radial = [(0.6 * r, 0, -0.8 * r) for r in [0.125, 0.25, 0.5, 0.9, 1, 4] * 4]
old = run("legacy-direction", radial, False, legacy=True)
assert old == run("explicit-direction", radial, False)
assert old != run("raw-radius", radial, True)
run("reference10", radial, True, 10.0)
run("negative-height", [(0.6, -0.5, -0.8)] * 24, True)
run("large-radius", [(76.8, 0, -102.4)] * 24, True)
run("origin", [(0, 0, 0)] * 24, True)
for index, value in enumerate([0.0, -1.0, float("nan"), float("inf")]):
    path = RUN / f"invalid-{index}.f32"
    assert not lib.nsp_pipeline_create_with_position_mapping(
        480, 64, 0, 0, 1, value, str(path).encode()
    )
    assert not path.exists(), "invalid config created output file"
for name, mode, reference in [("bad-mode", 2, 1.0), ("ignored-reference", 0, 10.0)]:
    path = RUN / (name + ".f32")
    assert not lib.nsp_pipeline_create_with_position_mapping(
        480, 64, 0, 0, mode, reference, str(path).encode()
    )
    assert not path.exists()
zig = resolve_zig(ROOT)
probe = OUT / "radius-host-probe.exe"
env = build_zig_env(OUT / "zig-global", OUT / "zig-cache")
compiled = subprocess.run(
    [
        str(zig),
        "build-exe",
        str(ROOT / "modules/zig-scheduler/radius_host_probe.zig"),
        "-target",
        "x86_64-windows-gnu",
        "-O",
        "ReleaseSafe",
        "-lc",
        "-lws2_32",
        "-ladvapi32",
        "-I",
        str(ROOT / "modules/audio-backends/src"),
        "-I",
        str(ROOT / "modules/native-capture"),
        "-femit-bin=" + str(probe),
    ],
    cwd=ROOT,
    env=env,
    capture_output=True,
    text=True,
    encoding="utf-8",
    errors="replace",
    timeout=120,
    creationflags=subprocess.CREATE_NO_WINDOW,
)
(RUN / "zig-build.log").write_text(compiled.stdout + compiled.stderr, encoding="utf-8")
print(compiled.stdout + compiled.stderr, end="", flush=True)
compiled.check_returncode()
env = prepend_llvm_to_path(LLVM, env=env)
for mode, reference in [("direction", 1), ("scaled", 1), ("scaled", 10)]:
    checked = subprocess.run(
        [
            str(probe),
            str(OUT / "release/nsp_croksor.dll"),
            str(RUN / f"zig-{mode}-{reference}.f32"),
            mode,
            str(reference),
        ],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=30,
        creationflags=subprocess.CREATE_NO_WINDOW,
    )
    (RUN / f"zig-{mode}-{reference}.log").write_text(
        checked.stdout + checked.stderr, encoding="utf-8"
    )
    print(checked.stdout + checked.stderr, end="", flush=True)
    checked.check_returncode()
report = dict(
    passed=True,
    scope="Actual threaded pipeline -> reliable borrowed sink/file, byte-exact synchronous reference; no device",
    cases=results,
    zigHostCases=3,
    invalidReferencesRejected=4,
    invalidPoliciesRejected=2,
    legacyCreateKeepsDirection=True,
    hostDefault="scaled/reference=1, software unit-preserving mapping",
)
(RUN / "checks.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
print(json.dumps(dict(passed=True, cases=len(results), evidence=str(RUN)), indent=2))
