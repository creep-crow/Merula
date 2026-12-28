# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Bounded offline before/after comparison, same 140-slot packets, MMCSS."""

import argparse
import ctypes as C
import hashlib
from pathlib import Path
import json
import statistics
import time

from _olr_test_support import (
    CANDIDATE,
    REFERENCE,
    packets as make_packets,
    validate_pair,
)
from _test_harness import (
    REPO_ROOT as ROOT,
    add_llvm_dll_directory,
    load_croksor_library,
)

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--reference", type=Path, default=REFERENCE)
parser.add_argument("--candidate", type=Path, default=CANDIDATE)
parser.add_argument("--output", type=Path, default=ROOT / "build/ci-test/olr-direct")
args = parser.parse_args()
OUT = args.output.resolve()
OUT.mkdir(parents=True, exist_ok=True)
validate_pair(args.reference, args.candidate)
packets, source = make_packets()
search = add_llvm_dll_directory(root=ROOT)
libs = {}
hashes = {}
for name, p in [("reference", args.reference), ("candidate", args.candidate)]:
    lib = load_croksor_library(p, bind_pipeline=False, require_packet=True)
    libs[name] = lib
    hashes[name] = hashlib.sha256(p.read_bytes()).hexdigest()
avrt = C.WinDLL("avrt")
avrt.AvSetMmThreadCharacteristicsW.argtypes = [C.c_wchar_p, C.POINTER(C.c_uint32)]
avrt.AvSetMmThreadCharacteristicsW.restype = C.c_void_p
avrt.AvSetMmThreadPriority.argtypes = [C.c_void_p, C.c_int]
avrt.AvRevertMmThreadCharacteristics.argtypes = [C.c_void_p]
i = C.c_uint32()
task = avrt.AvSetMmThreadCharacteristicsW("Pro Audio", C.byref(i))
assert task
rows = []
pcmhash = None
try:
    assert avrt.AvSetMmThreadPriority(task, 0)
    for run in range(3):
        for name in (
            ["reference", "candidate"] if run % 2 == 0 else ["candidate", "reference"]
        ):
            lib = libs[name]
            h = lib.nsp_packet_create(480, 48000, 0, 0, 1, 1.0)
            assert h
            out = (C.c_float * (480 * 12))()
            times = []
            digest = hashlib.sha256()
            try:
                for seq, p in enumerate(packets):
                    start = time.perf_counter_ns()
                    assert (
                        lib.nsp_packet_render(h, seq, 140, p, len(p), out, 480 * 12)
                        == 0
                    )
                    times.append((time.perf_counter_ns() - start) / 1e6)
                    digest.update(bytes(out))
            finally:
                lib.nsp_packet_destroy(h)
            d = digest.hexdigest()
            assert pcmhash is None or pcmhash == d
            pcmhash = d
            hot = sorted(times[8:])
            row = dict(
                round=run + 1,
                variant=name,
                firstCallMs=times[0],
                steadyMedianMs=statistics.median(hot),
                steadyP99Ms=hot[int((len(hot) - 1) * 0.99)],
                steadyMaxMs=max(hot),
                callMs=times,
            )
            rows.append(row)
finally:
    assert avrt.AvRevertMmThreadCharacteristics(task)
result = dict(
    passed=True,
    mmcss=True,
    source=source,
    dllSha256=hashes,
    pcmSha256=pcmhash,
    rows=rows,
    scope="3 alternating offline rounds, 800 same-source packets each, 140 slots/128 dynamic. Whole packet API latency, not live capture-to-DSP or ASIO latency. First 8 calls excluded from steady stats. Deterministic synthetic audio. Cold process effects and other system load are not isolated.",
)
(OUT / "comparison.json").write_text(
    json.dumps(result, indent=2) + "\n", encoding="utf-8"
)
print(
    json.dumps([{k: v for k, v in r.items() if k != "callMs"} for r in rows], indent=2)
)
