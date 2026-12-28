"""Build Merula's optional, uncalibrated stereo fold-down for the LSAC stage."""

import math
from pathlib import Path
import struct

FILENAME = "Merula-Stereo-48k.nbf"
TAPS = 32  # Minimum NSPNBF01 length. Only the direct coefficient is nonzero.


def stereo_filter() -> bytes:
    # Same planar order as the renderer. Output-major: all inputs for L, then R.
    #             L  R      C         LFE   Ls   Rs  Lrs  Rrs  Ltf  Rtf  Ltr  Rtr
    h = math.sqrt(0.125)
    left = (1, 0, math.sqrt(0.5), 0.25, 0.5, 0, 0.5, 0, h, 0, h, 0)
    mirror = (1, 0, 2, 3, 5, 4, 7, 6, 9, 8, 11, 10)
    right = tuple(left[i] for i in mirror)
    # Conservative trim for a diagnostic downmix. Coherent full scale on
    # all twelve inputs sums to 0.573 per output before downstream DSP.
    gain = 5 / 32
    header = struct.pack("<8s4I", b"NSPNBF01", 48000, 12, TAPS, 0)
    silent_tail = bytes((TAPS - 1) * 4)
    return header + b"".join(
        struct.pack("<f", gain * weight) + silent_tail for weight in left + right
    )


if __name__ == "__main__":
    profiles = Path(__file__).resolve().parents[2] / "build/nsp-product/profiles"
    profiles.mkdir(parents=True, exist_ok=True)
    (profiles / FILENAME).write_bytes(stereo_filter())
