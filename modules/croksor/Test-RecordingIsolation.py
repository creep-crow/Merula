# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Actual live ABI: recording cannot change post-DSP output or lease ownership."""

import argparse
import ctypes as C
import json
import math
from pathlib import Path
import struct
import tempfile

from _test_harness import Process, Publish, load_croksor_library

parser = argparse.ArgumentParser()
parser.add_argument("--bridge", required=True, type=Path)
parser.add_argument("--lira", required=True, type=Path)
parser.add_argument("--report", required=True, type=Path)
args = parser.parse_args()
dll = load_croksor_library(args.bridge.resolve(), bind_packet=False)
checks = []
with tempfile.TemporaryDirectory(
    prefix="recording-", dir=args.report.resolve().parent
) as temp:
    for renderer in ("roar", "lira"):
        for code, count in ((714, 12), (916, 16)):
            baseline = None
            for mode in ("off", "on", "file-conflict"):
                path = Path(temp) / (f"{renderer}-{code}-{mode}.f32")
                if mode == "file-conflict":
                    path.write_bytes(b"preserve-existing-data")
                handle = dll.nsp_pipeline_create_live(
                    480,
                    32,
                    code,
                    int(renderer == "roar"),
                    1.0,
                    str(args.lira.resolve()).encode() if renderer == "lira" else None,
                    str(path).encode(),
                    int(mode != "off"),
                )
                assert handle
                raw = []
                played = []
                returned = []
                first = []

                @Process
                def process(_, op, pcm, capacity, channels, written):
                    assert channels == count
                    if op == 0:
                        raw.append(C.string_at(pcm, capacity * channels * 4))
                        for i in range(capacity * channels):
                            pcm[i] *= 0.5
                        written[0] = capacity
                    else:
                        written[0] = 0
                    return 0

                @Publish
                def publish(_, frame, pcm, frames, channels, tail, token, release):
                    assert channels == count
                    first.append(frame)
                    played.append(C.string_at(pcm, frames * channels * 4))
                    release(token)
                    returned.append(1)
                    return 0

                try:
                    assert (
                        dll.nsp_pipeline_set_pool_output(handle, process, publish, None)
                        == 0
                    )
                    assert dll.nsp_pipeline_telemetry_enable(handle, 1) == 0
                    for seq in range(8):
                        pcm = [
                            0.02 * math.sin((seq * 480 + i) * 0.03) for i in range(480)
                        ]
                        packet = struct.pack(
                            "<4I4f", 1, 480, 1, 7, 0.3, 0.6, -0.8, 1.0
                        ) + struct.pack("<480f", *pcm)
                        assert (
                            dll.nsp_pipeline_submit(handle, seq, 1, packet, len(packet))
                            == 0
                        )
                    size = dll.nsp_pipeline_finish(handle, None, 0)
                    assert size
                    report = C.create_string_buffer(size)
                    dll.nsp_pipeline_finish(handle, report, size)
                    result = json.loads(report.value)
                    assert result["passed"], result
                    assert dll.nsp_pipeline_progress(handle) == 8 * 480 * count * 4
                    tap = C.create_string_buffer(32 + 16 * 480 * 4)
                    assert (
                        dll.nsp_pipeline_tap_read(handle, tap, len(tap))
                        == 32 + count * 480 * 4
                    )
                    assert len(returned) == len(played) and first[0] == 0
                    if baseline is None:
                        baseline = b"".join(played)
                    else:
                        assert baseline == b"".join(played), (
                            "Recording changed playback"
                        )
                    rec = result["pcmRecording"]
                    if mode == "off":
                        assert (
                            not path.exists()
                            and not rec["enabled"]
                            and rec["capacityBlocks"] == 0
                        )
                    elif mode == "on":
                        assert path.read_bytes() == b"".join(raw), (
                            "Recording must remain pre-DSP"
                        )
                        assert rec["droppedBlocks"] == 0 and rec["error"] is None
                    else:
                        assert (
                            path.read_bytes() == b"preserve-existing-data"
                            and rec["error"]
                            and rec["droppedBlocks"] > 0
                        )
                    checks.append(
                        dict(
                            renderer=renderer,
                            layout=code,
                            mode=mode,
                            playbackFrames=len(baseline) // (count * 4),
                            recording=rec,
                        )
                    )
                finally:
                    dll.nsp_pipeline_destroy(handle)
result = dict(passed=True, count=len(checks), checks=checks, audioDevicesOpened=False)
args.report.write_text(json.dumps(result, indent=2), encoding="utf-8")
print(json.dumps(dict(passed=True, count=len(checks))))
