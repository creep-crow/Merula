"""Run the silent P1 release measurements and keep all logs, even on failure.

The Rust examples own acoustic thresholds. This runner checks coverage and
input identity so a missing case cannot silently turn into a smaller run.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import math
from pathlib import Path
import re
import subprocess
import sys
import time

SUITES = {
    "all": "all",
    "lf-h7": "lf-grid",
    "lf-pp2": "lf-grid",
    "risk": "handoff-risk",
    "interpolated": "handoff-grid",
    "grid-25": "handoff-grid",
    "g3-all": "g3-all",
    "grid-5": "handoff-grid",
}


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def cases(examples, hutubs):
    suffix = ".exe" if sys.platform == "win32" else ""
    motion = examples / ("measure_motion" + suffix)
    diffuse = examples / ("measure_diffuse" + suffix)
    yield "diffuse", [diffuse, "--hutubs", hutubs]
    for test, suite in SUITES.items():
        for order in ("3", "4"):
            for decoder in ("BiMagLs", "MagLsPc"):
                cmd = [motion, "--order", order, "--dense", "--suite", suite]
                if decoder == "MagLsPc":
                    cmd.append("--magls-pc")
                if test == "lf-pp2":
                    cmd.extend(["--sofa", hutubs])
                if test == "risk":
                    cmd.append("--raw")
                if test in ("grid-5", "interpolated"):
                    cmd.append("--five-hz")
                if test == "interpolated":
                    cmd.append("--interpolated")
                yield f"{decoder}-{order}-{test}", cmd


# Output precision is finite. Use the printed maxima for checks and
# retain the Rust program's exit code as the unrounded decision.
TONES = (31.5, 40, 50, 63, 100, 125, 250, 500, 750, 1000, 1250, 1500)
SWEEP = {*range(2000, 16001, 500), 3150, 6300}
RAW_HEADER = (
    "az_deg,el_deg,hz,ear,A_dB,B_dB,phase_AB_deg,static_A_to_B_dB,"
    "static_B_to_A_dB,static_AB_loss_dB,static_ABC_loss_dB,"
    "AB_loss_dB,AB_start,BA_loss_dB,BA_start,AB_pred_dB,BA_pred_dB"
)


def number(value):
    result = float(value)
    if not math.isfinite(result):
        raise ValueError(f"non-finite result {value}")
    return result


def one(text, prefix, pattern):
    rows = [
        line.removeprefix(prefix)
        for line in text.splitlines()
        if line.startswith(prefix)
    ]
    match = re.fullmatch(pattern, rows[0]) if len(rows) == 1 else None
    if not match:
        raise ValueError(f"missing, duplicate or malformed {prefix.strip()}")
    return match.groups()


def metric(text, name, limit, count, *, frequencies=None, diagnostic=False):
    status = "DIAG" if diagnostic else "PASS"
    maximum, recorded, detail = one(
        text, f"{status} {name} ", rf"max=(\S+) limit=(\S+) n={count} (.+)"
    )
    maximum = number(maximum)
    if number(recorded) != limit or (not diagnostic and maximum >= limit):
        raise ValueError(f"inconsistent {name} threshold")
    if frequencies is not None:
        match = re.search(r" (?:centre_)?hz=(\S+)", detail)
        if not match or number(match[1]) not in frequencies:
            raise ValueError(f"incorrect {name} frequency")
    return maximum, detail


def erb_bands():
    # Endpoints included. The Rust log prints centres and widths to 6 decimals.
    low, high = (21.4 * math.log10(1 + 0.00437 * f) for f in (2000, 16000))
    for i in range(38):
        rate = low + (high - low) * i / 37
        centre = (10 ** (rate / 21.4) - 1) / 0.00437
        yield centre, 24.7 * (1 + 0.00437 * centre)


# Segment counts follow Sweep::positions at 48 kHz. Handoff uses
# the 82 dense poses plus one odd-block control.
MOVING = {
    ("Horizontal", 480): 240,
    ("Median", 480): 90,
    ("HeadTurn", 480): 34,
    ("HeadTurn", 127): 126,
}
HANDOFF = {("Handoff", 480): 8, ("Handoff", 127): 31}


def check_window(detail, windows):
    match = re.fullmatch(
        r"centre_Hz=(\S+) width_Hz=(\S+) ear=[01] start=(\d+) (.+)", detail
    )
    if not match or int(match[3]) >= windows:
        raise ValueError("invalid ERB witness")
    centre, width = number(match[1]), number(match[2])
    if not any(
        abs(centre - f) <= 5.1e-7 and abs(width - w) <= 5.1e-7 for f, w in erb_bands()
    ):
        raise ValueError("incorrect ERB centre or width")
    return int(match[3]), match[4]


def check_erb_motion(path, start, detail, maximum):
    match = re.fullmatch(
        r"(Horizontal|Median|HeadTurn|Handoff\(.+\)) block_frames=(\d+)"
        r" steps=(\d+)\.\.(\d+) reference_power=(\S+) moving_power=(\S+)",
        detail,
    )
    if not match:
        raise ValueError(f"incomplete {path} ERB motion witness")
    blocks = HANDOFF if "->" in path else MOVING
    size, first, last = map(int, match.group(2, 3, 4))
    key = (match[1].partition("(")[0], size)
    if (
        key not in blocks
        or last >= blocks[key]
        or (first, last) != (start // size, (start + 47) // size)
    ):
        raise ValueError(f"invalid {path} ERB window placement")
    reference, moving = map(number, match.group(5, 6))
    if (
        min(reference, moving) <= 0
        or abs(10 * (math.log10(reference) - math.log10(moving)) - maximum) > 5.6e-8
    ):
        raise ValueError(f"inconsistent {path} ERB power ratio")


def check_erb(text, label, windows, step, *, positions=None):
    """Require both ears at every centre and full 48-frame window."""
    one(
        text,
        f"G4 {label} ERB ",
        f"bands=38 window_frames=48 windows_per_band_ear={windows} step_Hz={step}",
    )
    count = 2 * 38 * windows
    if positions is None:
        maximum, detail = metric(text, f"G4 {label} ERB_loss_dB", 1.5, count)
        start, point = check_window(detail, windows)
        check_erb_motion(label, start, point, maximum)
        return {label: maximum}
    count *= positions
    peaks = {}
    for path in (f"{label} A->B", f"{label} B->A"):
        loss, detail = metric(text, f"G4 {path} ERB_loss_dB", 1.5, count)
        rise, top = one(
            text, f"DIAG G4 {path} ERB_rise_dB ", rf"max=(\S+) n={count} (.+)"
        )
        for witness, is_loss, reported in (
            (detail, True, loss),
            (top, False, number(rise)),
        ):
            _, point = check_window(witness, windows)
            levels = re.fullmatch(
                r"Direction \{ .+ \} A_dB=(\S+) B_dB=(\S+) fade_dB=(\S+)", point
            )
            if not levels:
                raise ValueError(f"missing {path} ERB endpoints")
            a, b, fade = map(number, levels.groups())
            expected = min(a, b) - fade if is_loss else fade - max(a, b)
            # Each level was rounded to 5 decimals, the result to 7.
            if abs(reported - expected) > 1.01e-5:
                raise ValueError(f"inconsistent {path} ERB endpoints")
        peaks[path] = loss
    return peaks


def location(detail, frequencies, *, window=False):
    match = re.search(r"\bhz=(\S+) ear=([01])(?: start=(\d+))?(?: |$)", detail)
    if not match or number(match[1]) not in frequencies:
        raise ValueError(f"incorrect frequency or ear in {detail}")
    if window and (not match[3] or int(match[3]) > 3840 - 48):
        raise ValueError(f"invalid 48-frame window in {detail}")


class RiskRows:
    """Validate ordered ear pairs as they arrive. Store only the directions."""

    def __init__(self, tag, frequencies):
        self.tag = tag
        self.hz = frequencies
        self.header = False
        self.positions = set()
        self.replayed = set()
        self.rows = self.static = self.dynamic = self.pairs = 0
        self.discrepancy = 0.0
        self.exceeded = [0, 0]

    def read(self, line):
        if not self.header:
            if line != f"{self.tag},{RAW_HEADER}":
                raise ValueError(f"missing {self.tag} raw header")
            self.header = True
            return
        fields = line.split(",")
        if len(fields) != 18:
            raise ValueError(f"invalid {self.tag} row width")
        az, el, hz, ear = map(number, fields[1:5])
        if not (-180 <= az <= 180 and -90 <= el <= 90):
            raise ValueError(f"invalid {self.tag} direction")
        position = (az, el)
        slot = self.rows % (2 * len(self.hz))
        if slot == 0:
            if position in self.positions:
                raise ValueError(f"repeated {self.tag} direction {position}")
            self.positions.add(position)
            self.position = position
        if position != self.position or hz != self.hz[slot // 2] or ear != slot % 2:
            raise ValueError(f"misplaced {self.tag} raw row {self.rows + 1}")
        self.rows += 1
        # Columns 8/9 contain the two corrected stationary segments.
        # Column 10 is the uncorrected control and never drives selection.
        _, _, _, ab, ba, _, peak = map(number, fields[5:12])
        if abs(max(ab, ba) - peak) > 5.1e-9:
            raise ValueError(f"inconsistent {self.tag} stationary estimate")
        static = max(ab, ba)
        dynamic = max(map(number, fields[16:18]))
        replay = any(fields[12:16])
        if replay:
            for route, i in enumerate((12, 14)):
                observed = number(fields[i])
                predicted = number(fields[16 + route])
                self.exceeded[route] += observed >= 1.5
                self.discrepancy = max(self.discrepancy, abs(predicted - observed))
                if not 0 <= int(fields[i + 1]) <= 3840 - 48:
                    raise ValueError(f"invalid {self.tag} replay at {position} {hz} Hz")
        if ear == 0:
            self.first = static, dynamic, replay
            return
        s, d, other = self.first
        stationary = max(static, s) >= 1
        moving = max(dynamic, d) >= 1
        if other != replay or replay != (stationary or moving):
            raise ValueError(
                f"incomplete {self.tag} trigger union at {position} {hz} Hz"
            )
        self.static += stationary
        self.dynamic += moving
        self.pairs += replay
        if replay:
            self.replayed.add(position)

    def verify(self, positions, seen, static, dynamic, pairs, exceeded):
        if self.exceeded != exceeded or (
            self.rows,
            len(self.positions),
            len(self.replayed),
            self.static,
            self.dynamic,
            self.pairs,
        ) != (2 * positions * len(self.hz), positions, seen, static, dynamic, pairs):
            raise ValueError(f"inconsistent {self.tag} raw coverage")


def check_replays(text, tag, positions, frequencies, intervals, *, raw=None):
    """Reconcile the mandatory gain replays and adaptive loss replays."""
    bins = len(frequencies)
    step = frequencies[1] - frequencies[0]
    total = positions * bins
    prefix = f"G4 {tag} "
    omit = "true" if tag == "H7fine" else "false"
    one(
        text,
        prefix + "step_Hz=",
        f"{step} exclude_500_multiples={omit} above_4000_Hz_step={step}",
    )
    one(text, prefix + "intervals=", f"{intervals} weights=quintic frames=2880")
    counts = one(
        text,
        prefix + "positions_replayed=",
        rf"(\d+)/{positions} frequencies_per_position={bins}"
        rf" static_trigger_pairs=(\d+)/{total} dynamic_trigger_pairs=(\d+)/{total}"
        rf" replayed_pairs=(\d+)/{total} ears_per_route=(\d+)/{2 * total}"
        r" AB_ge_1\.5dB=(\d+)/(\d+) BA_ge_1\.5dB=(\d+)/(\d+)",
    )
    seen, static, dynamic, pairs, ears, over_ab, ab, over_ba, ba = map(int, counts)
    exceeded = [over_ab, over_ba]
    if not (
        seen <= min(positions, pairs)
        and pairs <= seen * bins
        and max(static, dynamic) <= pairs <= min(static + dynamic, total)
        and ears == ab == ba == 2 * pairs
    ):
        raise ValueError(f"incomplete {tag} replay")
    if raw is not None:
        raw.verify(positions, seen, static, dynamic, pairs, exceeded)

    routes = ("A->B", "B->A")
    static_fails = []
    peaks = []
    for route in routes:
        rise, observed, detail = one(
            text,
            prefix + route + " predicted_max_rise_dB=",
            r"(\S+) observed_rise_dB=(\S+) (.+)",
        )
        number(rise)
        location(detail, frequencies, window=True)
        levels = re.search(r" A_dB=(\S+) B_dB=(\S+) fade_dB=(\S+)$", detail)
        if not levels:
            raise ValueError(f"missing {tag} {route} replay levels")
        a, b, fade = map(number, levels.groups())
        # Each printed endpoint and the measured level has four decimals.
        if abs(fade - max(a, b) - number(observed)) > 0.000101:
            raise ValueError(f"inconsistent {tag} {route} gain replay")
        peak, failures, detail = one(
            text,
            prefix + route + " static_segment_loss_dB ",
            rf"max=(\S+) ge_1\.5dB=(\d+)/{2 * total} (.+)",
        )
        location(detail, frequencies)
        peaks.append(number(peak))
        static_fails.append(int(failures))
        if (number(peak) >= 1.5) != bool(int(failures)):
            raise ValueError(f"inconsistent {tag} {route} stationary overrun count")
    discrepancy, detail = one(
        text, prefix + "maximum prediction discrepancy dB=", rf"(\S+) n={2 * ears}(.*)"
    )
    # The CSV contains eight decimal places, the summary seven.
    if raw is not None and abs(raw.discrepancy - number(discrepancy)) > 6.1e-8:
        raise ValueError(f"inconsistent {tag} raw prediction discrepancy")
    if pairs:
        location(detail, frequencies)
        if not re.search(r" path=[01] start=\d+ predicted=\S+ observed=\S+$", detail):
            raise ValueError(f"missing {tag} discrepancy witness")
    elif number(discrepancy) or detail.strip():
        raise ValueError(f"unexpected {tag} prediction comparison")
    # Zero adaptive replays are legitimate when neither screen triggered.
    if (
        number(discrepancy) < 0
        or (max(peaks) > 1 and static == 0)
        or (max(peaks) < 1 and static)
    ):
        raise ValueError(f"inconsistent {tag} stationary triggers or discrepancy")

    scanned = replayed = dynamic_only = predicted = 0
    reported = [0, 0]
    for group in ("endpoint_ge_-40dB", "endpoint_lt_-40dB"):
        values = one(
            text,
            prefix + group + " ",
            r"static_ge_1\.5dB=(\d+)/(\d+) replayed_ears=(\d+)/(\d+) dynamic_only=(\d+) trigger_dB=1",
        )
        hits, samples, n, denominator, extra = map(int, values)
        if denominator != samples or not hits + extra <= n <= samples:
            raise ValueError(f"inconsistent {tag} {group} counts")
        scanned += samples
        replayed += n
        dynamic_only += extra
        predicted += hits
        for i, route in enumerate(routes):
            label = f"G4 {tag} {group} risk {route}"
            if n:
                (count,) = one(
                    text, f"DIAG {label} ge_1.5dB=", rf"(\d+)/{n} excess_loss_dB .+"
                )
                peak, detail = metric(
                    text,
                    f"{label} ge_1.5dB={count}/{n} excess_loss_dB",
                    1.5,
                    n,
                    diagnostic=True,
                )
                location(detail, frequencies, window=True)
                if int(count) > n or (peak >= 1.5) != bool(int(count)):
                    raise ValueError(f"inconsistent {label} single-tone count")
                reported[i] += int(count)
            elif f"DIAG {label} " in text:
                raise ValueError(f"unexpected {label}")
    if reported != exceeded:
        raise ValueError(f"inconsistent {tag} diagnostic totals")
    if (scanned, replayed, dynamic_only) != (
        2 * total,
        ears,
        2 * (pairs - static),
    ) or not max(static_fails) <= predicted <= sum(static_fails):
        raise ValueError(f"inconsistent {tag} endpoint totals")
    result = {
        "scanned_pairs": total,
        "replayed_pairs": pairs,
        "single_tone_ge_1_5_db": dict(zip(routes, exceeded, strict=True)),
    }
    if tag in ("H7grid", "H7interpolated"):
        result["erb_max_db"] = check_erb(
            text, tag, 3840 - 48 + 1, step, positions=positions
        )
    return result


G5_RANGES = (
    (0, 1995),
    (2000, 4000),
    (4005, 8000),
    (8005, 16000),
    (16005, 20000),
    (20005, 22050),
    (22055, 24000),
)


def diffuse_bands():
    low, high = (21.4 * math.log10(1 + 0.00437 * f) for f in (2000, 4000))
    for i in range(13):
        rate = low + (high - low) * i / 12
        centre = (10 ** (rate / 21.4) - 1) / 0.00437
        yield centre, 24.7 * (1 + 0.00437 * centre)


class DiffuseRows:
    """Consume the ordered G5 evidence so a capture cannot stand in for another."""

    def __init__(self, text):
        self.rows = iter(text.splitlines())

    def read(self, prefix, pattern=""):
        line = next(self.rows, "")
        if line.startswith(prefix):
            match = re.fullmatch(pattern, line[len(prefix) :])
            if match:
                return match.groups()
        raise ValueError(f"missing or malformed G5 row {prefix}")

    def raw_bound(self, prefix, lo, hi):
        sampled, error, bound = self.read(
            prefix,
            r"sampled_abs_db=(\S+) between_bin_power_error_bound=(\S+) finite_capture_abs_db_bound=(\S+)",
        )
        sampled, error = number(sampled), number(error)
        if sampled != max(abs(lo), abs(hi)) or error < 0:
            raise ValueError(f"inconsistent G5 sample or interpolation error {prefix}")
        # Neither the unsmoothed peak nor a loose upper bound is a gate.
        # Compare in linear power so a near-zero lower bound is well behaved.
        try:
            lower, upper = 10 ** (lo / 10) - error, 10 ** (hi / 10) + error
            tolerance = 1e-9 * max(1, upper)
            if bound == "unbounded":
                if lower > tolerance:
                    raise ValueError(f"spurious unbounded G5 result {prefix}")
                return sampled, None
            bound = number(bound)
            a, b = 10 ** (-bound / 10), 10 ** (bound / 10)
        except OverflowError as exc:
            raise ValueError("invalid G5 power") from exc
        if (
            bound < sampled
            or not math.isfinite(upper)
            or lower < a - tolerance
            or upper > b + tolerance
            or min(abs(lower - a), abs(upper - b)) > tolerance
        ):
            raise ValueError(f"inconsistent G5 interpolation bound {prefix}")
        return sampled, bound

    def spectrum(self, label, *, raw=False, rate=48000):
        for start, end in G5_RANGES:
            if end > rate // 2:
                continue
            prefix = f"DIAG {label} hz={start}..{end} "
            *levels, hz = self.read(
                prefix,
                r"sum_db=(\S+)\.\.(\S+) left_db=(\S+)\.\.(\S+) right_db=(\S+)\.\.(\S+) worst_sum_hz=(\d+)",
            )
            lo, hi, ll, lh, rl, rh = map(number, levels)
            if (
                int(hz) not in range(start, end + 1, 5)
                or lo > hi
                or ll > lh
                or rl > rh
                or lo < min(ll, rl) - 1e-9
                or hi > max(lh, rh) + 1e-9
            ):
                raise ValueError(f"inconsistent G5 ear or frequency coverage {prefix}")
            if start == 2000:
                sampled, bound = self.raw_bound(prefix, lo, hi)
        peak = 0.0
        tag = "DIAG" if raw else "G5"
        for i, (centre, width) in enumerate(diffuse_bands(), 1):
            fields = self.read(
                f"{tag} {label} erb={i} ",
                r"centre_hz=(\S+) width_hz=(\S+) left_power=(\S+) right_power=(\S+)"
                r" sum_db=(\S+) left_db=(\S+) right_db=(\S+)",
            )
            f, w, left, right, total, ldb, rdb = map(number, fields)
            if (
                abs(centre - f) > 5.1e-7
                or abs(width - w) > 5.1e-7
                or min(left, right) <= 0
                or abs(10 * math.log10(left + right) - total) > 5.1e-10
                or abs(10 * math.log10(2 * left) - ldb) > 5.1e-10
                or abs(10 * math.log10(2 * right) - rdb) > 5.1e-10
            ):
                raise ValueError(f"inconsistent G5 band {i} for {label}")
            peak = max(peak, abs(total))
        if not raw and peak > 1.5:
            raise ValueError(f"G5 full ERB exceeds 1.5 dB for {label}")
        return peak, sampled, bound

    def comparison(self, label):
        for lo, hi in G5_RANGES:
            fields = self.read(
                f"DIAG {label} hz={lo}..{hi} ",
                r"peak_sum_delta_db=(\S+) covariance_relative_frobenius=(\S+)"
                r" mean_sum_delta_db=(\S+) mean_left_delta_db=(\S+) mean_right_delta_db=(\S+)",
            )
            peak, error, total, left, right = map(number, fields)
            if (
                min(peak, error) < 0
                or abs(total) > peak + 1e-6
                or not min(left, right) - 1e-6 <= total <= max(left, right) + 1e-6
            ):
                raise ValueError(f"inconsistent G5 power comparison for {label}")


def check_diffuse(text):
    log = DiffuseRows(text)
    peaks, samples, bounds = {}, {}, {}
    for head, size, rate in (
        ("analytic", 0, 48000),
        ("sadie_h7", 2818, 48000),
        ("hutubs", 440, 44100),
    ):
        if size:
            radius, area, difference = map(
                number,
                log.read(
                    "input=",
                    rf".+ rate_hz={rate} measurements={size} support_points={size}"
                    r" reference_radius_m=(\S+) solid_angle_sr=(\S+) renderer_area_l1_sr=(\S+)",
                ),
            )
            if radius <= 0 or abs(area - 4 * math.pi) > 1e-8 or difference < 0:
                raise ValueError(f"invalid G5 measurement grid {head}")
        log.read(
            f"head={head} step_hz=5 capture_frames=960 output_hz=48000 off_grid_points=3200"
        )
        if size:
            log.spectrum(f"head={head} grid=measured raw_hrir", raw=True, rate=rate)
        peaks[head] = samples[head] = bounds[head] = 0.0
        grids = ("measured", "independent") if size else ("independent",)
        for decoder in ("BiMagLs", "MagLsPc"):
            for radius in (87.5, 70, 78.75, 98.75, 110):
                maximum = 0.0
                for order in (3, 4):
                    for path in "AB":
                        label = f"head={head} decoder={decoder} order={order} path={path} radius_mm={radius}"
                        for grid in grids:
                            count = size if grid == "measured" else 3200
                            (tail,) = log.read(
                                f"points={count} second_block_peak=", r"(\S+)"
                            )
                            if number(tail) < 0:
                                raise ValueError("invalid G5 capture peak")
                            peak, sampled, bound = log.spectrum(f"{label} grid={grid}")
                            maximum = max(peak, maximum)
                            samples[head] = max(samples[head], sampled)
                            if bounds[head] is not None:
                                bounds[head] = (
                                    None if bound is None else max(bounds[head], bound)
                                )
                            if grid == "measured":
                                rms, flat = log.read(
                                    f"{label} hz=2000..4000 directional_magnitude_rms=",
                                    r"(\S+) flat_rms=(\S+)",
                                )
                                if not 0 <= number(rms) < number(flat):
                                    raise ValueError(
                                        f"lost G5 directional cues {label}"
                                    )
                        if size:
                            log.comparison(f"{label} grid=measured_vs_independent")
                        if path == "B":
                            for grid in grids:
                                log.comparison(f"{label} grid={grid} A_vs_B")
                (reported,) = log.read(
                    f"head={head} decoder={decoder} radius_mm={radius} worst_erb_abs_db=",
                    r"(\S+)",
                )
                if number(reported) != maximum:
                    raise ValueError(f"inconsistent G5 radius maximum {head}")
                peaks[head] = max(peaks[head], maximum)
        (reported,) = log.read(
            f"head={head} g5_erb_abs_db=", r"(\S+) bands=13 limit_db=1\.5"
        )
        if number(reported) != peaks[head]:
            raise ValueError(f"inconsistent G5 maximum {head}")
    if next(log.rows, None) is not None:
        raise ValueError("unexpected G5 data after final head")
    return {"erb_max_db": peaks, "sampled_abs_db": samples, "bounds_db": bounds}


def check_lf(text, size):
    one(
        text,
        "lf-grid profile=",
        rf".+ radius_mm=87\.500 measured_rows={size} selected={size} row_index=floor\(i\*measured/selected\) sphere=512_fibonacci",
    )
    one(text, "lf-grid Hz=", r"30:5:1500\+31\.5 nadir=.+ step=0\.05")
    one(text, "lf-grid ring el=", r"-75 az=-179\.75:0\.25:180")
    frequencies = {31.5, *range(30, 1501, 5)}
    counts = {"measured": size, "sphere": 512, "nadir": 2233, "ring": 1440}
    for name, n in counts.items():
        prefix = f"lf-grid {name} "
        one(text, prefix + "phase_ge_", rf"0\.05=0/{296 * n}")
        for route in ("A", "B"):
            metric(text, prefix + route + "_origin_samples", 0.05, n)
            metric(
                text,
                prefix + route + "_ITD_error_us",
                20,
                296 * n,
                frequencies=frequencies,
            )
        metric(text, prefix + "DC_difference_samples", 0.05, n)
        metric(
            text,
            prefix + "LF_phase_difference_samples",
            0.05,
            296 * n,
            frequencies=frequencies,
        )
    return {"phase_checks": 296 * sum(counts.values())}


def check_transport(text):
    one(
        text,
        "G4 angular_positions=",
        "2818 reference=H7_DTF_reference origin=48 frames HF_step_Hz=500 frequencies=29",
    )
    for route in ("A", "B"):
        metric(
            text,
            f"G3 {route}_impulse_ITD_error_us",
            20,
            2818 * len(TONES),
            frequencies=TONES,
        )
        metric(text, f"G4 H7_DTF_reference {route}_origin_error_samples", 0.05, 2818)
    metric(text, "G4 actual_common_DC_difference_samples", 0.05, 2818)
    metric(
        text,
        "G4 actual_common_LF_phase_delay_difference_samples",
        0.05,
        2818 * len(TONES),
        frequencies=TONES,
    )


def check_motion(text, decoder, intervals):
    one(
        text, "G4 alignment ", f"intervals={intervals} decoder={decoder} analytic=false"
    )
    # Each of the 82 directions has two routes, 15 held-out offsets
    # and an additional midpoint for each interpolation interval.
    probes = 82 * 2 * (15 + intervals)
    for key, limit, n in (
        ("G4 isolated_vs_packed_knot_abs", 1e-6, 2 * (intervals + 1)),
        ("G4 migration_extra_delay_samples", 0.05, probes),
        ("G4 migration_waveform_residual_dB", -90, probes),
        ("G4 glide_knot_LF_leakage_dB", -90, 82 * 2 * (intervals - 1) * 2 * 73),
        ("G4 migration_LF_leakage_dB", -90, probes * 26),
        ("G4 glide_tail_residual_abs", 1e-6, probes * 960),
        ("G4 glide_unmodelled_residual_abs", 1e-6, 166),
        ("G4 glide_heldout_LF_phase_samples", 0.05, probes * 12),
        ("G3 glide_heldout_ITD_us", 20, probes * 12),
        ("G4 block_split_residual_dB", -90, 36),
        ("G4 block_split_drift_samples", 0.05, 36),
    ):
        metric(text, key, limit, n)
    peaks = {}
    for path in ("A", "B", "A->B", "B->A"):
        # (blocks, frames per block, repetitions). Each sweep has its own
        # warm-up and loses only its first 47 frames from the ERB window count.
        sweeps = [
            (b, n, 82 if n == 480 and kind == "Handoff" else 1)
            for (kind, n), b in (HANDOFF if "->" in path else MOVING).items()
        ]
        blocks = sum(b * r for b, n, r in sweeps)
        frames = sum(b * n * r for b, n, r in sweeps)
        runs = sum(r for _, _, r in sweeps)
        loss = 2 * len(SWEEP) * (2 * blocks - runs)
        edge = 4 * blocks
        inside = 2 * frames - edge
        thd = 2 * runs
        prefix = f"G4 {path} "
        _, detail = metric(text, prefix + "excess_loss_dB", 1.5, loss, diagnostic=True)
        location(detail, SWEEP)
        peaks.update(check_erb(text, path, frames - 47 * runs, 25))
        metric(text, prefix + "block_edge_residual", 0.005, edge)
        metric(text, prefix + "in_block_residual", 0.005, inside)
        metric(text, prefix + "static_THD_dB", -90, thd)
    return peaks


def inspect(name, log):
    lines = []
    raw = {
        "H7": RiskRows("H7", range(2000, 16001, 500)),
        "H7fine": RiskRows("H7fine", [f for f in range(2000, 16001, 50) if f % 500]),
    }
    with log.open(encoding="utf-8") as stream:
        for line in stream:
            if line.startswith(("H7,", "H7fine,")):
                if not name.endswith("-risk"):
                    raise ValueError("unexpected raw data")
                raw[line.partition(",")[0]].read(line.rstrip("\n"))
            elif " excess_loss_dB " in line and not line.startswith("DIAG G4 "):
                raise ValueError("unlabelled single-tone result")
            elif line.lstrip().startswith("FAIL") or re.search(
                r"(?:^|[= ,])[-+]?(?:NaN|Inf(?:inity)?)(?=[ ,\n.]|$)", line, re.I
            ):
                raise ValueError(line.strip())
            else:
                lines.append(line)
    text = "".join(lines)
    if name == "diffuse":
        return check_diffuse(text)
    decoder, order, test = name.split("-", 2)
    expected = (
        f"P1 48000 Hz dry K=1/0 decoder={decoder} order={order} "
        f"analytic=false dense=true suite={SUITES[test]}"
    )
    if not lines or expected != lines[0].strip() or text.count("P1 48000 Hz dry ") != 1:
        raise ValueError("unexpected decoder, order or stimulus")
    intervals = 16 if decoder == "BiMagLs" else 48
    if test in ("all", "risk"):
        check_transport(text)
    if test == "risk":
        return {
            tag: check_replays(text, tag, n, raw[tag].hz, intervals, raw=raw[tag])
            for tag, n in (("H7", 2818), ("H7fine", 82))
        }
    if test in ("grid-5", "grid-25", "interpolated"):
        tag, positions = (
            ("H7interpolated", 832) if test == "interpolated" else ("H7grid", 2900)
        )
        step = 25 if test == "grid-25" else 5
        return check_replays(text, tag, positions, range(2000, 16001, step), intervals)
    if test in ("lf-h7", "lf-pp2"):
        return check_lf(text, 2818 if test == "lf-h7" else 440)
    positions = 2818 if test == "g3-all" else 82
    one(text, "G3 analytic=", f"false order={order} angular_positions={positions}")
    result = {"positions": positions}
    if test == "all":
        result["erb_max_db"] = check_motion(text, decoder, intervals)
    for path in ("A", "B", "A->B", "B->A"):
        # The first half of the initial A period warms up the renderer.
        metric(
            text,
            f"G3 {path} tone_itd_error_us",
            20,
            positions * len(TONES) * (1920 if path == "A" else 3840),
            frequencies=TONES,
        )
        metric(
            text,
            f"G3 {path} octave_pink_itd_error_us",
            20,
            positions * len(TONES),
            frequencies=TONES,
        )
    return result


def run_case(item, out, identities):
    name, cmd = item
    log = out / (name + ".log")
    record = {"case": name, "argv": list(map(str, cmd))}
    start = time.monotonic()
    print("Starting", name, flush=True)
    try:
        if digest(cmd[0]) != identities[cmd[0]]:
            raise ValueError("executable changed before run")
        with log.open("xb") as stream:
            result = subprocess.run(cmd, stdout=stream, stderr=subprocess.STDOUT)
        record["exit_code"] = result.returncode
        record["log_sha256"] = digest(log)
        if result.returncode:
            raise ValueError(f"exit code {result.returncode}")
        record["coverage"] = inspect(name, log)
    except (OSError, ValueError) as exc:
        record["error"] = str(exc)
    record["seconds"] = round(time.monotonic() - start, 3)
    print(name, record.get("error", "passed"), flush=True)
    return record


def verify_saved(out, tasks, identities):
    """Recheck a completed run without executing commands or writing files."""
    inputs = json.loads((out / "inputs.json").read_text(encoding="utf-8"))
    report = json.loads((out / "summary.json").read_text(encoding="utf-8"))
    expected = [name for name, _ in tasks]
    hashes = {str(path): value for path, value in identities.items()}
    for data in (inputs, report):
        if (
            not isinstance(data, dict)
            or data.get("expected") != expected
            or data.get("inputs") != hashes
        ):
            raise ValueError("measurement inputs or case list changed")
    rows = report.get("results")
    if (
        report.get("failures") != []
        or report.get("changed_inputs") != []
        or not isinstance(rows, list)
        or len(rows) != len(tasks)
    ):
        raise ValueError("incomplete or failed measurement run")
    # Paths and commands come from the current case definitions, never the log.
    for (name, cmd), row in zip(tasks, rows, strict=True):
        log = out / (name + ".log")
        if (
            not isinstance(row, dict)
            or row.get("case") != name
            or row.get("argv") != list(map(str, cmd))
            or row.get("exit_code") != 0
            or "error" in row
            or row.get("log_sha256") != digest(log)
            or row.get("coverage") != inspect(name, log)
        ):
            raise ValueError(f"inconsistent measurement evidence for {name}")
    if any(digest(path) != value for path, value in identities.items()):
        raise ValueError("input changed during verification")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--examples", type=Path, required=True)
    parser.add_argument(
        "--hutubs", type=Path, required=True, help="HUTUBS pp2 HRIR file"
    )
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--jobs", type=int, default=1)
    parser.add_argument(
        "--verify-only",
        action="store_true",
        help="recheck an existing --output directory with the original inputs, without rendering",
    )
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    hutubs = args.hutubs.resolve(strict=True)
    tasks = list(cases(args.examples.resolve(strict=True), hutubs))
    h7 = (
        Path(__file__).resolve().parents[2]
        / "modules/binaural-renderer/data/sadie-h7.sofa"
    )
    inputs = {h7, hutubs, *(cmd[0] for _, cmd in tasks)}
    identities = {path: digest(path) for path in sorted(inputs)}
    out = args.output.resolve()
    if args.verify_only:
        try:
            verify_saved(out, tasks, identities)
        except (OSError, ValueError) as exc:
            print(f"Verification failed: {exc}", file=sys.stderr)
            return 1
        print(f"Verified {len(tasks)} saved acoustic cases. No new measurements.")
        return 0
    out.mkdir(parents=True, exist_ok=False)
    report = {
        "inputs": {str(k): v for k, v in identities.items()},
        "jobs": args.jobs,
        "expected": [name for name, _ in tasks],
    }
    (out / "inputs.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        results = list(pool.map(lambda task: run_case(task, out, identities), tasks))
    changed = [
        str(p) for p, sha in identities.items() if not p.is_file() or digest(p) != sha
    ]
    failures = [row["case"] for row in results if "error" in row]
    report.update(results=results, changed_inputs=changed, failures=failures)
    (out / "summary.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )
    if changed or failures:
        print("Changed inputs", changed, "Failed cases", failures, file=sys.stderr)
        return 1
    print(f"All {len(results)} acoustic measurement cases passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
