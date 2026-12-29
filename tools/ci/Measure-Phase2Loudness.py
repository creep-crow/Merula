"""Measure G7 silently through the release DLL, native pool and device-rate SRC.

Use --multichannel for the 16-channel Impulcifer fixture. Without that flag
the four-channel compatibility path is tested separately. The source clock
is ideal. Neither the fixture nor the measurements exercise physical devices.
"""

import argparse
from array import array
import csv
import ctypes
import hashlib
import json
import math
import os
from pathlib import Path
import random
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "modules/audio-backends/src"
RATE = 48_000
FRAMES = 480
RECONSTRUCTION = {"44100": 352800, "48000": 192000, "96000": 192000}
MODES = ("crossfeed", "hybrid", "brir")
ATTACKS = ("stepped_sine", "broadband")
CEILING = 10 ** (-1 / 20)
SEED = 0x531A_0AC2
MODE_EDITS = {9: 1, 19: 2, 20: 0, 32: 2, 42: 1, 53: 0}


def attack_case_names():
    """Stable evidence names for each attack programme and routing mode."""
    return tuple(f"{attack}_{mode}" for attack in ATTACKS for mode in MODES)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def require(condition, detail):
    if not condition:
        raise ValueError(detail)


def compile_meter(llvm, output):
    meter = output / "phase2_meter.exe"
    command = [
        llvm / "clang++.exe",
        "-std=c++20",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-DNOMINMAX",
        "-I",
        SOURCE,
        Path(__file__).with_name("phase2_meter.cpp").resolve(),
        SOURCE / "sinc_resampler.cpp",
        "-o",
        meter,
    ]
    subprocess.run(command, check=True)
    return meter


def room_fixture(path, multichannel):
    """Deterministic 250 ms BRIR with crossed early and diffuse late returns."""
    channels = 16 if multichannel else 4
    n = 12000
    data = array("f", [0.0]) * (n * channels)
    rng = random.Random(SEED + 1)
    # Positive pan points left. In the Impulcifer file, the LFE pair is
    # silent. Each directional emitter contributes to both ear responses.
    layout = [0.5, -0.5, 0.0, None, 0.5, -0.5, 1.0, -1.0] if multichannel else [1, -1]
    for speaker, pan in enumerate(layout):
        if pan is None:
            continue
        for ear, sign in enumerate((1, -1)):
            column = 2 * speaker + ear
            delay = round(14 * (1 - sign * pan)) if multichannel else 0
            data[delay * channels + column] = (
                0.7 * math.sqrt((1 + sign * 0.8 * pan) / 2)
                if multichannel
                else (0.7 if sign == pan else 0)
            )
            data[(607 + speaker * 31 + ear * 9) * channels + column] = 0.08 * sign
            for i in range(1440 + 3 * ear, n, 23):
                data[i * channels + column] = (
                    0.022 * rng.uniform(-1, 1) * math.exp(-i / 2400)
                )
    header = struct.pack(
        "<4sI8sIHHIIHH4sI",
        b"RIFF",
        36 + 4 * len(data),
        b"WAVEfmt ",
        16,
        3,
        channels,
        RATE,
        RATE * 4 * channels,
        4 * channels,
        32,
        b"data",
        4 * len(data),
    )
    path.write_bytes(header + data.tobytes())
    # A cold room must have received the first direct sound from *each*
    # non-silent speaker before the 960-frame fade. Derive those arrivals
    # independently from the written fixture, with the common 48-frame pad.
    starts = [
        next(
            i
            for i in range(n)
            if any(data[i * channels + 2 * k : i * channels + 2 * k + 2])
        )
        for k, pan in enumerate(layout)
        if pan is not None
    ]
    return max(starts) + max(0, 48 - min(starts))


def packet(block, planes):
    """Fixed-ABI packet. The first block creates all leases, later ones retain them."""
    headers = []
    samples = []
    for i, (kind, point, plane) in enumerate(planes):
        headers.append(
            struct.pack("<4I4f", i + 1, FRAMES, kind, 5 if block == 0 else 4, *point, 1)
        )
        samples.append(struct.pack("<480f", *plane))
    return len(headers), b"".join(headers + samples)


def programme():
    # Independent Voss streams at the eleven directional 7.1.4 positions
    # and four off-grid objects. Leave the discrete LFE out of calibration.
    sources = [(2 << i, (0, 0, 0)) for i in range(12) if i != 3]
    for az, el in [(25, -12), (-42, 2), (154, 16), (-108, 30)]:
        a, e = math.radians(az), math.radians(el)
        sources.append(
            (1, (-math.sin(a) * math.cos(e), math.sin(e), -math.cos(a) * math.cos(e)))
        )
    rng = random.Random(SEED)
    rows = [[0.0] * 10 for _ in sources]
    for b in range(205):
        planes = []
        for j, (kind, xyz) in enumerate(sources):
            plane = []
            for k in range(b * FRAMES + 1, (b + 1) * FRAMES + 1):
                index = (k & -k).bit_length() - 1
                if index < 10:
                    rows[j][index] = rng.uniform(-1, 1)
                x = (sum(rows[j]) + rng.uniform(-1, 1)) * 0.006
                plane.append(0.0 if 78 <= b < 108 or b >= 195 else x)
            planes.append((kind, xyz, plane))
        yield packet(b, planes)


def switching(*, hot, lfe):
    # A coherent 12 kHz burst has a higher true peak than its sample peak.
    # Start across a block boundary and keep it active through the reversal.
    for b in range(62):
        stereo, bass = [], []
        for i in range(b * FRAMES, (b + 1) * FRAMES):
            active = any(-220 <= i - change * FRAMES < 1240 for change in MODE_EDITS)
            x = (0.84 if hot else 0.04) * (1 if i % 4 < 2 else -1) if active else 0
            stereo.append(x)
            bass.append(0.08 * math.cos(math.tau * i / 600) if lfe else 0)
        yield packet(
            b, [(2, (0, 0, 0), stereo), (4, (0, 0, 0), stereo), (16, (0, 0, 0), bass)]
        )


def attacks(name):
    # At 44.1 kHz, cutting the top band can remove cancellations between
    # harmonics. This can create an overload *after* the 48 kHz limiter.
    # Coherent L/R inputs keep the side filter out of this particular test.
    frequencies = (
        1000,
        2500,
        4500,
        5500,
        7300,
        8900,
        11700,
        13800,
        14300,
        15900,
        16500,
        17500,
        18000,
        18900,
        19100,
        19800,
        19950,
        20000,
        20000,
    )
    rng = random.Random(1730)
    for b in range(92):
        samples = []
        for i in range(b * FRAMES, (b + 1) * FRAMES):
            section, j = divmod(i, 2400)
            if name == "stepped_sine":
                x = (
                    1.27 * math.sin(math.tau * frequencies[section] * j / RATE)
                    if j > 500
                    else 0.0
                )
            else:
                x = rng.uniform(-2.5, 2.5) if j < 810 else 0.1 * rng.uniform(-1, 1)
            samples.append(x)
        yield packet(b, [(2, (0, 0, 0), samples), (4, (0, 0, 0), samples)])


def validate_switches(trace, changes, warmup):
    # MODE_EDITS always enters BRIR cold. A reverse selection starts its
    # own fade from the current weights, cancelling any previous countdown.
    remaining = 0
    for index, mode, fading in trace:
        if index in changes:
            remaining = RATE // 50
            if mode == 2 and warmup > 48:
                remaining += warmup
        remaining = max(0, remaining - FRAMES)
        require(
            fading == int(remaining > 0),
            f"20 ms fade state at block {index}: {fading}, expected {remaining} frames pending",
        )


def render(abi, room, packets, mode, *, changes=None, limiter=True, warmup=0):
    # Reuse the release ABI harness. Every callback copies PCM into memory
    # and releases its pool slot. Calling finish includes the real DSP drain.
    test = abi.HeadphoneOutputTests()
    config = abi.headphone_config(2, mode=mode)
    config.match_loudness = 1
    config.externalization = 0.65
    config.brir = str(room).encode()
    dsp = abi.output_config(lookahead=48)
    dsp.limiter = int(limiter)
    trace = []
    with test.session(config, dsp) as (handle, submit, pcm):
        config.brir = None  # Per-block updates keep the prepared room.
        for b, (count, payload) in enumerate(packets):
            if changes and b in changes:
                config.mode = changes[b]
                rc = test.dll.nsp_pipeline_update_binaural_config(
                    handle, ctypes.byref(config)
                )
                require(rc == 0, f"mode change at block {b} returned {rc}")
            submit(payload, count)
            m = abi.HeadphoneMetrics()
            rc = test.dll.nsp_pipeline_binaural_metrics(handle, ctypes.byref(m))
            require(rc == 0 and m.mode == config.mode, f"wrong mode at block {b}")
            if changes:
                trace.append([b, m.mode, m.fading])
        require(test.dll.nsp_pipeline_finish(handle, None, 0) > 0, "finish failed")
    require(len(pcm) >= len(packets) * FRAMES * 2, "missing pool frames")
    if changes:
        validate_switches(trace, changes, warmup)
    return pcm, trace


def measure(meter, name, pcm, result):
    path = meter.parent / (name + ".f32")
    path.write_bytes(array("f", pcm).tobytes())
    raw = subprocess.check_output([meter, path.name], cwd=meter.parent)
    rates = json.loads(raw)
    require(rates.keys() == RECONSTRUCTION.keys(), "missing rate")
    for rate, values in rates.items():
        require(
            values["reconstruction_hz"] == RECONSTRUCTION[rate],
            "incorrect true-peak rate",
        )
        frames = (len(pcm) // 2 * int(rate) + RATE - 1) // RATE
        require(values["frames"] == frames, "incomplete device-rate sample count")
        require(
            len(values["window_powers"]) == max(0, frames // (int(rate) // 10) - 3),
            "missing loudness windows",
        )
        peak = max(values["true_peak"])
        require(math.isfinite(peak) and peak > 0, f"silent or invalid {name} at {rate}")
        values["dbtp"] = 20 * math.log10(peak)
        require(math.isfinite(values["integrated_lufs"]), f"ungated {name} at {rate}")
    result["cases"][name] = {"sha256": digest(path), "rates": rates}
    return rates


def controls(meter, result):
    # Absolute loudness, channel weighting, a gain error and a hidden overload.
    left = [0.1 * math.sin(math.tau * i / 48) for i in range(RATE)]

    def mono(gain):
        return [v for sample in left for v in (sample * gain, 0.0)]

    nominal = measure(meter, "control_mono", mono(1), result)
    shifted = measure(meter, "control_gain", mono(10 ** (1 / 20)), result)
    # Each segment is one second. Twenty of 27 overlapping windows meet
    # the absolute gate, but only the ten containing the loud tone survive
    # the relative gate. Keeping quiet windows would bias this by ~3 LU.
    gated = measure(meter, "control_gates", mono(1) + mono(0.01) + mono(0), result)
    hot = measure(
        meter,
        "control_overload",
        [0.8, 0, 0.8, 0, -0.8, 0, -0.8, 0] * (RATE // 4),
        result,
    )
    for rate, row in nominal.items():
        require(abs(row["integrated_lufs"] + 23) < 0.05, "incorrect mono loudness")
        require(
            row["true_peak"][1] == 0 and row["accepted_windows"] == 7,
            "incorrect mono gate",
        )
        diff = shifted[rate]["integrated_lufs"] - row["integrated_lufs"]
        require(abs(diff - 1) < 1e-4, f"missed injected 1 LU gain error at {rate}")
        require(
            gated[rate]["absolute_windows"] == 20
            and gated[rate]["accepted_windows"] == 10
            and abs(gated[rate]["integrated_lufs"] + 23.71) < 0.05,
            f"incorrect absolute or relative gate at {rate}",
        )
        require(hot[rate]["dbtp"] > 0, "intersample overload undetected")
    require(max(hot["48000"]["sample_peak"]) < CEILING, "invalid overload control")


def run(args, result):
    require(sys.byteorder == "little" and array("f").itemsize == 4, "f32le required")
    sys.path.insert(0, str(ROOT / "modules/croksor"))
    import test_binaural_output as abi

    dll = args.dll.resolve(strict=True)
    llvm = args.llvm_bin.resolve(strict=True)
    result["dll_sha256"] = digest(dll)
    abi.CROKSOR_DLL = dll
    abi.HeadphoneOutputTests.setUpClass()
    os.environ["PATH"] = str(llvm) + os.pathsep + os.environ["PATH"]
    meter = compile_meter(llvm, args.output)
    result["meter_sha256"] = digest(meter)
    room = args.output / "room.wav"
    warmup = room_fixture(room, args.multichannel)
    result["room_warmup_frames"] = warmup
    result["room_sha256"] = digest(room)
    controls(meter, result)
    packets = list(programme())
    result["programme_sha256"] = hashlib.sha256(
        b"".join(p for _, p in packets)
    ).hexdigest()
    outputs = []
    for i, name in enumerate(MODES):
        try:
            outputs.append(render(abi, room, packets, i)[0])
        except AssertionError as exc:
            raise ValueError(
                f"{name} release render failed with {result['room_channels']}-channel BRIR: {exc}"
            ) from exc
    # Equalise lengths only by extending shorter drains with exact silence.
    length = max(map(len, outputs))
    for name, pcm in zip(MODES, outputs, strict=True):
        result.setdefault("drain_frames", {})[name] = (
            len(pcm) // 2 - len(packets) * FRAMES
        )
        # The driving signal is silent at 780..1080 ms. A mid-pause window
        # distinguishes an active room from a dry stereo fallback even when
        # their loudness readings happen to agree.
        energy = sum(x * x for x in pcm[2 * 88 * FRAMES : 2 * 93 * FRAMES])
        result.setdefault("pause_energy", {})[name] = energy
        if (energy > 1e-8) != (name != "crossfeed"):
            result["errors"].append(f"{name} pause energy {energy}")
        pcm.extend([0.0] * (length - len(pcm)))
        measure(meter, name, pcm, result)
    for rate in RECONSTRUCTION:
        levels = [
            result["cases"][name]["rates"][rate]["integrated_lufs"] for name in MODES
        ]
        spread = max(levels) - min(levels)
        result["spread_lu"][rate] = spread
        if spread > 0.5:
            result["errors"].append(f"mode spread {spread:.6f} LU at {rate} Hz")
    # Keep the limiter idle to isolate the bypass. A post-fade LFE should
    # first appear after the output lookahead only, with identical L/R gain.
    quiet = []
    for lfe in [False, True]:
        data, trace = render(
            abi,
            room,
            list(switching(hot=False, lfe=lfe)),
            0,
            changes=MODE_EDITS,
            warmup=warmup,
        )
        quiet.append(data)
        result["mode_trace"] = trace
    require(len(quiet[0]) == len(quiet[1]), "LFE changed the drain")
    residual = 0
    for j, (off, on) in enumerate(zip(*quiet, strict=True)):
        i = j // 2 - 48
        expected = (
            0.08 * math.cos(math.tau * i / 600) if 0 <= i < len(trace) * FRAMES else 0.0
        )
        residual = max(residual, abs(on - off - expected))
    result["lfe_max_error"] = residual
    if residual > 1e-6:
        result["errors"].append(f"LFE bypass residual {residual}")
    dynamic = list(switching(hot=True, lfe=True))
    result["switching_sha256"] = hashlib.sha256(
        b"".join(p for _, p in dynamic)
    ).hexdigest()
    for name, limiter in [("unlimited", False), ("limited", True)]:
        pcm, _ = render(
            abi, room, dynamic, 0, changes=MODE_EDITS, limiter=limiter, warmup=warmup
        )
        measure(meter, name, pcm, result)
    for rate in RECONSTRUCTION:
        require(
            result["cases"]["unlimited"]["rates"][rate]["dbtp"] > -1,
            "limiter not exercised",
        )
    # Exercise both limiter attack programmes through every routing mode.  The
    # old probe only rendered mode 0, so a mode-specific peak regression could
    # pass while the compatibility and BRIR paths remained untested.  Keep the
    # historical mode-0 aliases below for consumers of older evidence files.
    attack_cases = []
    for attack in ATTACKS:
        for mode, mode_name in enumerate(MODES):
            case = f"{attack}_{mode_name}"
            pcm, _ = render(abi, room, list(attacks(attack)), mode)
            measure(meter, case, pcm, result)
            attack_cases.append(case)
        for mode_name in MODES[:1]:
            result["cases"][attack] = result["cases"][f"{attack}_{mode_name}"]
    result["worst_dbtp"] = max(
        result["cases"][name]["rates"][rate]["dbtp"]
        for name in (*MODES, "limited", *ATTACKS, *attack_cases)
        for rate in RECONSTRUCTION
    )
    if result["worst_dbtp"] > -1:
        result["errors"].append(f"true peak {result['worst_dbtp']:.6f} dBTP")
    for path, key in (
        (dll, "dll_sha256"),
        (meter, "meter_sha256"),
        (room, "room_sha256"),
    ):
        require(digest(path) == result[key], f"{path.name} changed during measurement")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--llvm-bin", type=Path, required=True)
    parser.add_argument("--dll", type=Path, required=True)
    parser.add_argument(
        "--output", type=Path, required=True, help="New evidence directory"
    )
    parser.add_argument(
        "--multichannel",
        action="store_true",
        help="Use the 16-channel Impulcifer layout",
    )
    args = parser.parse_args()
    args.output = args.output.resolve()
    args.output.mkdir(parents=True)
    result = dict(
        standard="ITU-R BS.1770-5",
        scope="silent native output, production SRC at zero drift, synthetic BRIR",
        true_peak_filter="96 taps per phase, Blackman-windowed sinc",
        room_channels=16 if args.multichannel else 4,
        seed=SEED,
        settings=dict(
            decoder="BiMagLS",
            order=3,
            head="SADIE II H7",
            lookahead_frames=48,
            room_depth=0.65,
            mode_edits=MODE_EDITS,
            programme_frames=FRAMES * 205,
            standard_rate_hz=RATE,
        ),
        cases={},
        errors=[],
        spread_lu={},
        worst_dbtp=None,
    )
    try:
        run(args, result)
    except (
        AssertionError,
        OSError,
        ValueError,
        KeyError,
        TypeError,
        subprocess.SubprocessError,
    ) as exc:
        result["errors"].append(f"{type(exc).__name__}: {exc}")
    result["passed"] = not result["errors"]
    with (args.output / "rates.csv").open("w", newline="", encoding="utf-8") as stream:
        writer = csv.writer(stream)
        writer.writerow(
            [
                "case",
                "rate_hz",
                "frames",
                "integrated_lufs",
                "dbtp",
                "reconstruction_hz",
            ]
        )
        for name, case in result["cases"].items():
            for rate, data in case["rates"].items():
                writer.writerow(
                    [
                        name,
                        rate,
                        data["frames"],
                        data["integrated_lufs"],
                        data["dbtp"],
                        data["reconstruction_hz"],
                    ]
                )
    summary = args.output / "summary.json"
    summary.write_text(
        json.dumps(result, indent=2, allow_nan=False) + "\n", encoding="utf-8"
    )
    print(summary)
    print({k: result[k] for k in ["passed", "spread_lu", "worst_dbtp", "errors"]})
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
