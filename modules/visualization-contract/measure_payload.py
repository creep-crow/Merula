# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Wire-size screening only. Does not measure realtime, CPU, IPC or GPU budgets."""

import json
import zlib
from fixtures import compact_snapshot, compact_object_item
from contract import validate

_DEFLATE_TRAILER = b"\x00\x00\xff\xff"


def deflate_bytes(raw):
    compressor = zlib.compressobj(level=1, wbits=-15)
    compressed = compressor.compress(raw) + compressor.flush(zlib.Z_SYNC_FLUSH)
    if compressed.endswith(_DEFLATE_TRAILER):
        compressed = compressed[:-4]
    return compressed


def measure():
    rows = []
    for count in (0, 140, 160):
        m = compact_snapshot()
        m["taps"]["decoded-input"]["objects"] = [
            compact_object_item(i, raw=[0, 0, -1]) for i in range(count)
        ]
        validate(m)
        raw = json.dumps(m, separators=(",", ":"), allow_nan=False).encode("utf-8")
        size = len(raw)
        deflated = len(deflate_bytes(raw))
        rows.append(
            dict(
                objects=count,
                events=0,
                bands="all",
                compactJsonBytes=size,
                bytesPerSecondAt20Hz=size * 20,
                bytesPerSecondAt10Hz=size * 10,
                within64KiB=size <= 65536,
                within500kBpsAt20Hz=size * 20 <= 500000,
                deflateLevel1Bytes=deflated,
                deflateBytesPerSecondAt20Hz=deflated * 20,
                deflateBytesPerSecondAt10Hz=deflated * 10,
                deflateWithin500kBpsAt20Hz=deflated * 20 <= 500000,
            )
        )
    return dict(
        dataOrigin="simulated",
        scope="Full-band uncompressed JSON and RFC 7692 level-1 permessage-deflate sizing; no audio or performance test",
        status="screening-only",
        cases=rows,
    )


if __name__ == "__main__":
    print(json.dumps(measure(), indent=2))
