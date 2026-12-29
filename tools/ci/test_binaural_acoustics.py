"""Negative coverage cases use synthetic text and no audio devices."""

from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path
from itertools import product
import json
import tempfile
import unittest


spec = spec_from_file_location(
    "acoustics", Path(__file__).with_name("Measure-BinauralAcoustics.py")
)
acoustics = module_from_spec(spec)
spec.loader.exec_module(acoustics)


class AcousticCoverage(unittest.TestCase):
    def test_matrix(self):
        pp2 = Path("personal", "head.sofa")
        matrix = dict(acoustics.cases(Path("examples"), pp2))
        self.assertEqual(len(matrix), 33)
        self.assertEqual(matrix["diffuse"][-1], pp2)
        for name, cmd in matrix.items():
            if name == "diffuse":
                continue
            self.assertIn("--dense", cmd)
            self.assertEqual("--magls-pc" in cmd, name.startswith("MagLsPc-"))
            self.assertEqual(cmd[cmd.index("--order") + 1], name.split("-")[1])
            self.assertEqual(
                "--five-hz" in cmd, name.endswith(("-grid-5", "-interpolated"))
            )
            self.assertEqual("--interpolated" in cmd, name.endswith("-interpolated"))
            self.assertEqual("--raw" in cmd, name.endswith("-risk"))
            self.assertEqual(pp2 in cmd, name.endswith("-lf-pp2"))

    @staticmethod
    def grid(triggered=True, *, interpolated=False):
        positions, bins, step = (832, 2801, 5) if interpolated else (3, 10, 25)
        total = positions * bins
        static, dynamic, pairs, seen = (4, 3, 6, 2) if triggered else (0, 0, 0, 0)
        ears = 2 * pairs
        prefix = "G4 H7interpolated" if interpolated else "G4 H7grid"
        position = "Direction { az: 10.0, el: 0.0, yaw: 0.0 }"
        where = f"{position} hz=2025 ear=1"
        rows = [
            f"{prefix} ERB bands=38 window_frames=48 windows_per_band_ear=3793 step_Hz={step}",
            f"{prefix} step_Hz={step} exclude_500_multiples=false above_4000_Hz_step={step}",
            f"{prefix} intervals=16 weights=quintic frames=2880",
            f"{prefix} positions_replayed={seen}/{positions} frequencies_per_position={bins}"
            f" static_trigger_pairs={static}/{total} dynamic_trigger_pairs={dynamic}/{total}"
            f" replayed_pairs={pairs}/{total} ears_per_route={ears}/{2 * total}"
            f" AB_ge_1.5dB=0/{ears} BA_ge_1.5dB=0/{ears}",
            f"{prefix} maximum prediction discrepancy dB=0 n={2 * ears}"
            + (
                f" {where} path=1 start=21 predicted=1.2 observed=1.2"
                if triggered
                else ""
            ),
        ]
        for path in ("A->B", "B->A"):
            rows.extend(
                [
                    f"PASS {prefix} {path} ERB_loss_dB max=1.25 limit=1.5 n={2 * 38 * 3793 * positions} centre_Hz=2000.000000 width_Hz=240.578000 ear=0 start=3792 {position} A_dB=-23 B_dB=-28 fade_dB=-29.25",
                    f"PASS {prefix} {path} ERB_rise_dB max=1.75 limit=2.0 n={2 * 38 * 3793 * positions} centre_Hz=16000.000000 width_Hz=1751.724000 ear=1 start=0 {position} A_dB=-20 B_dB=-45 fade_dB=-18.25",
                    f"{prefix} {path} predicted_max_rise_dB=3 observed_rise_dB=3 {where} start=3792 A_dB=-22 B_dB=-25 fade_dB=-19",
                    f"{prefix} {path} static_segment_loss_dB max={1.25 if triggered else 0.75} ge_1.5dB=0/{2 * total} {where}",
                ]
            )
        for label, n, count in (("ge", 2 * total - 14, 10), ("lt", 14, 2)):
            group = f"{prefix} endpoint_{label}_-40dB"
            count = count if triggered else 0
            rows.append(
                f"{group} static_ge_1.5dB=0/{n} replayed_ears={count}/{n} dynamic_only={min(count, 2)} trigger_dB=1"
            )
            if count:
                level = -30 if label == "ge" else -50
                for path in ("A->B", "B->A"):
                    rows.append(
                        f"DIAG {group} risk {path} ge_1.5dB=0/{count} excess_loss_dB max=1.2 limit=1.5 n={count} {where} start=21 A_dB={level} B_dB={level} fade_dB={level - 1.2}"
                    )
        return "\n".join(rows) + "\n"

    def test_both_screens_and_both_ears(self):
        def check(text):
            return acoustics.check_replays(text, "H7grid", 3, range(2000, 2250, 25), 16)

        valid = self.grid()
        self.assertEqual(check(valid)["scanned_pairs"], 30)
        self.assertEqual(check(self.grid(False))["replayed_pairs"], 0)
        for before, after in (
            ("static_trigger_pairs=4", "static_trigger_pairs=8"),
            ("dynamic_trigger_pairs=3", "dynamic_trigger_pairs=1"),
            ("BA_ge_1.5dB=0/12", "BA_ge_1.5dB=0/11"),
            ("AB_ge_1.5dB=0", "AB_ge_1.5dB=1"),
            ("ears_per_route=12", "ears_per_route=6"),
            ("positions_replayed=2/3", "positions_replayed=2/2"),
            ("above_4000_Hz_step=25", "above_4000_Hz_step=50"),
            ("intervals=16", "intervals=48"),
            ("hz=2025", "hz=2020"),
            ("ear=1", "ear=2"),
            ("start=3792", "start=3793"),
            ("A->B predicted", "B->A predicted"),
            ("observed_rise_dB=3", "observed_rise_dB=NaN"),
            ("n=24", "n=12"),
            ("replayed_ears=10", "replayed_ears=8"),
            ("dynamic_only=2", "dynamic_only=1"),
            ("risk A->B", "risk B->A"),
            ("max=1.2 limit=1.5", "max=1.6 limit=1.5"),
        ):
            self.assertIn(before, valid)
            with self.subTest(before=before), self.assertRaises(ValueError):
                check(valid.replace(before, after, 1))
        with self.assertRaises(ValueError):
            check(self.grid(False).replace("max=0.75", "max=1.3"))

    def test_erb_alone_gates_excess_loss_and_requires_both_ears_and_routes(self):
        def check(data):
            return acoustics.check_replays(data, "H7grid", 3, range(2000, 2250, 25), 16)

        data = self.grid()
        # The two diagnostic totals and reported maxima must agree. A high
        # narrowband peak is allowed when the ERB gate holds.
        high = (
            data.replace("AB_ge_1.5dB=0/", "AB_ge_1.5dB=1/", 1)
            .replace(
                "risk A->B ge_1.5dB=0/10 excess_loss_dB max=1.2",
                "risk A->B ge_1.5dB=1/10 excess_loss_dB max=12.2",
            )
            .replace("fade_dB=-31.2", "fade_dB=-42.2", 1)
        )
        self.assertEqual(check(high)["single_tone_ge_1_5_db"], {"A->B": 1, "B->A": 0})
        for before, after in (
            ("bands=38", "bands=37"),
            ("window_frames=48", "window_frames=47"),
            ("windows_per_band_ear=3793", "windows_per_band_ear=3792"),
            ("3793 step_Hz=25", "3793 step_Hz=5"),
            ("width_Hz=240.578000", "width_Hz=24.7"),
            ("centre_Hz=2000.000000", "centre_Hz=2000.001000"),
            ("A->B ERB_loss_dB", "B->A ERB_loss_dB"),
            ("ERB_loss_dB max=1.25", "ERB_loss_dB max=1.5"),
            ("ERB_loss_dB max=1.25", "ERB_loss_dB max=NaN"),
            ("n=864804", "n=432402"),
            ("fade_dB=-29.25", "fade_dB=-24.25"),
            ("ERB_rise_dB max=1.75", "ERB_rise_dB max=2.1"),
            ("width_Hz=1751.724000", "width_Hz=240.578000"),
            ("ear=0 start=3792", "ear=2 start=3792"),
            ("ear=0 start=3792", "ear=0 start=3793"),
            ("PASS G4 H7grid A->B ERB_rise_dB", "DIAG G4 H7grid A->B ERB_rise_dB"),
            ("ge_1.5dB=1/10", "ge_1.5dB=2/10"),
            ("excess_loss_dB max=12.2", "excess_loss_dB max=NaN"),
        ):
            self.assertIn(before, high)
            with self.subTest(before=before), self.assertRaises(ValueError):
                check(high.replace(before, after, 1))

    def test_erb_motion_centre_uses_the_rate_scale_and_full_window_count(self):
        for path, windows, count in (
            ("A", 190534, 14480584),
            ("B->A", 314916, 23933616),
        ):
            sweep = (
                "Handoff(Direction { az: 30.0, el: 15.0, yaw: 0.0 })"
                if "->" in path
                else "HeadTurn"
            )
            text = (
                f"G4 {path} ERB bands=38 window_frames=48 windows_per_band_ear={windows} step_Hz=25\n"
                f"PASS G4 {path} ERB_loss_dB max=1.25 limit=1.5 n={count} "
                f"centre_Hz=5626.221273 width_Hz=631.988698 ear=1 start=475 {sweep} block_frames=480 steps=0..1 reference_power=1.333521432 moving_power=1\n"
            )
            self.assertEqual(acoustics.check_erb(text, path, windows, 25), {path: 1.25})
            for value in (
                text.replace("631.988698", "631.988697"),
                text.replace(str(count), str(count - 1)),
                text.replace("max=1.25", "max=1.51"),
                text.replace("moving_power=1", "moving_power=0.8"),
                text.replace("steps=0..1", "steps=0..0"),
            ):
                with self.assertRaises(ValueError):
                    acoustics.check_erb(value, path, windows, 25)

    def test_interpolated_grid_can_have_zero_loss_replays_but_must_replay_gains(self):
        prefix = "P1 48000 Hz dry K=1/0 decoder=BiMagLs order=3 analytic=false dense=true suite=handoff-grid\n"
        data = prefix + self.grid(False, interpolated=True)
        case = "BiMagLs-3-interpolated"
        result = self.inspect(case, data)
        self.assertEqual(
            (result["scanned_pairs"], result["replayed_pairs"]), (2330432, 0)
        )
        self.assertEqual(
            result["erb_max_db"],
            {"H7interpolated A->B": 1.25, "H7interpolated B->A": 1.25},
        )
        for a, b in (
            ("H7interpolated", "H7grid"),
            ("step_Hz=5", "step_Hz=25"),
            ("A->B predicted", "A->B unknown"),
            ("hz=2025", "hz=2022"),
        ):
            with self.assertRaises(ValueError):
                self.inspect(case, data.replace(a, b, 1))

    def test_raw_risk_recomputes_the_trigger_union(self):
        # Only the right ear triggers the stationary screen and only the
        # left ear triggers the dynamic screen. Both pairs require both ears.
        raw = [
            "H7," + acoustics.RAW_HEADER,
            "H7,10,0,2000,0,-20,-23,0,0,0,5,0,0.2,1,0.3,2,0,0",
            "H7,10,0,2000,1,-20,-23,0,1.1,0,5,1.1,0.2,1,0.3,2,0,0",
            "H7,10,0,2500,0,-20,-23,0,0,0,5,0,0.2,1,0.3,2,0,1.2",
            "H7,10,0,2500,1,-20,-23,0,0,0,5,0,0.2,1,0.3,2,0,0",
            "H7,30,0,2000,0,-20,-23,0,0,0,5,0,,,,,0,0",
            "H7,30,0,2000,1,-20,-23,0,0,0,5,0,,,,,0,0",
            "H7,30,0,2500,0,-20,-23,0,0,0,5,0,,,,,0,0",
            "H7,30,0,2500,1,-20,-23,0,0,0,5,0,,,,,0,0",
        ]

        def parse(rows, over_ab=0):
            check = acoustics.RiskRows("H7", (2000, 2500))
            for line in rows:
                check.read(line)
            check.verify(2, 1, 1, 1, 2, [over_ab, 0])

        parse(raw)
        high = raw.copy()
        high[1] = high[1].replace("0.2,1", "20.2,1", 1)
        parse(high, over_ab=1)
        with self.assertRaises(ValueError):
            parse(high)
        for idx, before, after in (
            (0, "ear", "unknown"),
            (1, "2000", "2005"),
            (2, "2000,1", "2000,0"),
            (3, "10,0", "30,0"),
            (4, "-20", "NaN"),
            (4, "0.3,2", ","),
            (2, "0.2,1", "1.5,1"),
            (3, "0.2,1", "0.2,3800"),
            (1, "0.2,1,0.3,2", ",,,"),
        ):
            rows = raw.copy()
            rows[idx] = rows[idx].replace(before, after, 1)
            with self.subTest(before=before), self.assertRaises(ValueError):
                parse(rows)
        with self.assertRaises(ValueError):
            parse(raw[:5] + raw[1:5])
        with self.assertRaises(ValueError):
            parse([s.replace("0.2,1,0.3,2", ",,,") for s in raw])

    def inspect(self, name, data):
        with tempfile.TemporaryDirectory() as root:
            log = Path(root, "run.log")
            log.write_text(data, encoding="utf-8")
            return acoustics.inspect(name, log)

    @staticmethod
    def g3_log():
        prefix = "P1 48000 Hz dry K=1/0 decoder=BiMagLs order=3 analytic=false dense=true suite="
        text = prefix + "g3-all\nG3 analytic=false order=3 angular_positions=2818\n"
        for path in ("A", "B", "A->B", "B->A"):
            count = 64926720 if path == "A" else 129853440
            text += f"PASS G3 {path} tone_itd_error_us max=1 limit=20 n={count} sample=90 hz=500\n"
            text += f"PASS G3 {path} octave_pink_itd_error_us max=1 limit=20 n=33816 bins=4 centre_hz=31.5\n"
        return text

    def test_partial_or_failed_data_is_rejected(self):
        prefix = "P1 48000 Hz dry K=1/0 decoder=BiMagLs order=3 analytic=false dense=true suite="
        for test, suite in acoustics.SUITES.items():
            with self.subTest(test=test), self.assertRaises(ValueError):
                self.inspect("BiMagLs-3-" + test, prefix + suite + "\n")
        text = self.g3_log()
        case = "BiMagLs-3-g3-all"
        self.assertEqual(self.inspect(case, text)["positions"], 2818)
        for value in ("NaN", "Inf", "1e9999", "20", "21"):
            with self.assertRaises(ValueError):
                self.inspect(case, text.replace("max=1", f"max={value}", 1))
        for before, after in (
            ("hz=500", "hz=501"),
            ("n=33816", "n=0"),
            ("A->B", "B->A"),
            ("limit=20", "limit=30"),
        ):
            with self.assertRaises(ValueError):
                self.inspect(case, text.replace(before, after, 1))

    def test_lf_grid_needs_both_paths_at_the_measured_frequencies(self):
        data = [
            "P1 48000 Hz dry K=1/0 decoder=BiMagLs order=3 analytic=false dense=true suite=lf-grid",
            "lf-grid profile=pp2 radius_mm=87.500 measured_rows=440 selected=440 row_index=floor(i*measured/selected) sphere=512_fibonacci",
            "lf-grid Hz=30:5:1500+31.5 nadir=pole step=0.05",
            "lf-grid ring el=-75 az=-179.75:0.25:180",
        ]
        for group, count in [
            ("measured", 440),
            ("sphere", 512),
            ("nadir", 2233),
            ("ring", 1440),
        ]:
            data.append(f"lf-grid {group} phase_ge_0.05=0/{296 * count}")
            for key in (
                "A_origin_samples",
                "B_origin_samples",
                "DC_difference_samples",
            ):
                data.append(
                    f"PASS lf-grid {group} {key} max=0.01 limit=0.05 n={count} direction"
                )
            for key, limit in (
                ("A_ITD_error_us", 20),
                ("B_ITD_error_us", 20),
                ("LF_phase_difference_samples", 0.05),
            ):
                data.append(
                    f"PASS lf-grid {group} {key} max=0.02 limit={limit} n={296 * count} direction hz=31.5"
                )
        text = "\n".join(data) + "\n"
        case = "BiMagLs-3-lf-pp2"
        self.assertEqual(self.inspect(case, text)["phase_checks"], 1369000)
        for before, after in (
            ("B_ITD", "A_ITD"),
            ("hz=31.5", "hz=31.6"),
            ("n=440", "n=400"),
            ("phase_ge_0.05=0", "phase_ge_0.05=1"),
        ):
            with self.assertRaises(ValueError):
                self.inspect(case, text.replace(before, after, 1))

    @staticmethod
    def diffuse_spectrum(label, *, rate=48000, raw=False, level=0.0):
        # The pointwise peak is deliberately over the ERB limit.
        for lo, hi in acoustics.G5_RANGES:
            if hi > rate // 2:
                continue
            prefix = f"DIAG {label} hz={lo}..{hi}"
            yield f"{prefix} sum_db=-2..2 left_db=-3..3 right_db=-3..3 worst_sum_hz={lo}"
            if lo == 2000:
                yield f"{prefix} sampled_abs_db=2 between_bin_power_error_bound=0 finite_capture_abs_db_bound=2"
        tag = "DIAG" if raw else "G5"
        power = 0.5 * 10 ** (level / 10)
        for i, (centre, width) in enumerate(acoustics.diffuse_bands(), 1):
            yield (
                f"{tag} {label} erb={i} centre_hz={centre:.6f} width_hz={width:.6f}"
                f" left_power={power} right_power={power} sum_db={level} left_db={level} right_db={level}"
            )

    def test_g5_gate_is_symmetric_and_includes_both_limits(self):
        for level in (-1.5, 1.5, -1.5001, 1.5001):
            data = "\n".join(self.diffuse_spectrum("test", level=level))
            log = acoustics.DiffuseRows(data)
            if abs(level) > 1.5:
                with self.assertRaises(ValueError):
                    log.spectrum("test")
            else:
                self.assertEqual(log.spectrum("test"), (1.5, 2, 2))
            # An over-conservative bound can fail to establish a positive
            # lower power without invalidating the analytic band integral.
            loose = data.replace(
                "error_bound=0 finite_capture_abs_db_bound=2",
                "error_bound=1 finite_capture_abs_db_bound=unbounded",
            )
            if abs(level) <= 1.5:
                self.assertEqual(
                    acoustics.DiffuseRows(loose).spectrum("test"), (1.5, 2, None)
                )

    def test_g5_requires_complete_spectra_diagnostics_and_directional_controls(self):
        def compare(label):
            for lo, hi in acoustics.G5_RANGES:
                yield (
                    f"DIAG {label} hz={lo}..{hi} peak_sum_delta_db=0.3"
                    " covariance_relative_frobenius=0.1 mean_sum_delta_db=0"
                    " mean_left_delta_db=0.1 mean_right_delta_db=-0.2"
                )

        rows = []
        for head, size, rate in (
            ("analytic", 0, 48000),
            ("sadie_h7", 2818, 48000),
            ("hutubs", 440, 44100),
        ):
            if size:
                rows.append(
                    f"input={head} rate_hz={rate} measurements={size} support_points={size}"
                    " reference_radius_m=0.09 solid_angle_sr=12.566370614 renderer_area_l1_sr=0"
                )
            rows.append(
                f"head={head} step_hz=5 capture_frames=960 output_hz=48000 off_grid_points=3200"
            )
            if size:
                rows.extend(
                    self.diffuse_spectrum(
                        f"head={head} grid=measured raw_hrir",
                        rate=rate,
                        raw=True,
                        level=2.0,
                    )
                )
            grids = ("measured", "independent") if size else ("independent",)
            for mode, radius in product(
                ("BiMagLs", "MagLsPc"), (87.5, 70, 78.75, 98.75, 110)
            ):
                for order, path in product((3, 4), "AB"):
                    label = f"head={head} decoder={mode} order={order} path={path} radius_mm={radius}"
                    for grid in grids:
                        rows.append(
                            f"points={size if grid == 'measured' else 3200} second_block_peak=0"
                        )
                        rows.extend(self.diffuse_spectrum(f"{label} grid={grid}"))
                        if grid == "measured":
                            rows.append(
                                f"{label} hz=2000..4000 directional_magnitude_rms=0.1 flat_rms=0.5"
                            )
                    if size:
                        rows.extend(compare(f"{label} grid=measured_vs_independent"))
                    if path == "B":
                        for grid in grids:
                            rows.extend(compare(f"{label} grid={grid} A_vs_B"))
                rows.append(
                    f"head={head} decoder={mode} radius_mm={radius} worst_erb_abs_db=0"
                )
            rows.append(f"head={head} g5_erb_abs_db=0 bands=13 limit_db=1.5")
        data = "\n".join(rows) + "\n"
        result = self.inspect("diffuse", data)
        self.assertEqual(result["erb_max_db"]["hutubs"], 0)
        self.assertEqual(result["bounds_db"]["analytic"], 2)
        self.assertEqual(result["sampled_abs_db"]["sadie_h7"], 2)
        for before, after in (
            ("points=440", "points=3200"),
            ("path=B", "path=A"),
            ("step_hz=5", "step_hz=25"),
            ("left_db=", "other_db="),
            ("worst_sum_hz=2000", "worst_sum_hz=2001"),
            ("sampled_abs_db=2", "sampled_abs_db=NaN"),
            ("sampled_abs_db=2", "sampled_abs_db=1.9"),
            ("finite_capture_abs_db_bound=2", "finite_capture_abs_db_bound=3"),
            ("finite_capture_abs_db_bound=2", "finite_capture_abs_db_bound=unbounded"),
            ("erb=13", "erb=12"),
            ("centre_hz=2122.185859", "centre_hz=2122.185860"),
            ("width_hz=456.456000", "width_hz=228.228000"),
            ("right_power=0.5", "right_power=0"),
            ("left_power=0.5", "left_power=1e9999"),
            ("right_power=0.5", "left_power=0.5"),
            ("left_power=0.5", "left_power=0.4"),
            ("sum_db=0.0", "sum_db=0.1"),
            ("right_db=0.0", "right_db=-1"),
            ("G5 head=", "DIAG head="),
            ("mean_left_delta_db=0.1", "mean_left_delta_db=-0.1"),
            ("hz=8005..16000", "hz=16005..20000"),
            ("A_vs_B", "A_vs_A"),
            ("worst_erb_abs_db=0", "worst_erb_abs_db=0.1"),
            ("g5_erb_abs_db=0", "g5_erb_abs_db=1.6"),
            ("raw_hrir", "overwritten"),
            ("directional_magnitude_rms=0.1", "directional_magnitude_rms=0.5"),
            ("rate_hz=44100", "rate_hz=48000"),
        ):
            self.assertIn(before, data)
            with self.subTest(before=before), self.assertRaises(ValueError):
                acoustics.check_diffuse(data.replace(before, after, 1))
        with self.assertRaises(ValueError):
            acoustics.check_diffuse(data + rows[-1])
        with self.assertRaises(ValueError):
            acoustics.check_diffuse(data.replace(rows[12] + "\n", "", 1))

    def test_mid_run_binary_change_is_a_failure(self):
        with tempfile.TemporaryDirectory() as root:
            exe = Path(root, "measure_motion.exe")
            exe.write_bytes(b"changed")
            result = acoustics.run_case(("test", [exe]), Path(root), {exe: "old"})
            self.assertIn("changed", result["error"])
            self.assertNotIn("coverage", result)

    def test_saved_run_checks_identity_commands_and_raw_coverage_without_writes(self):
        with tempfile.TemporaryDirectory() as root:
            out = Path(root)
            case = "BiMagLs-3-g3-all"
            cmd = dict(acoustics.cases(out, out / "pp2.sofa"))[case]
            cmd[0].write_bytes(b"fixture")
            log = out / (case + ".log")
            log.write_text(self.g3_log(), encoding="utf-8")
            identities = {cmd[0]: acoustics.digest(cmd[0])}
            header = {"inputs": {str(cmd[0]): identities[cmd[0]]}, "expected": [case]}
            (out / "inputs.json").write_text(json.dumps(header), encoding="utf-8")
            row = {
                "case": case,
                "argv": list(map(str, cmd)),
                "exit_code": 0,
                "log_sha256": acoustics.digest(log),
                "coverage": {"positions": 2818},
            }
            report = dict(header, results=[row], failures=[], changed_inputs=[])

            def check(**changes):
                (out / "summary.json").write_text(
                    json.dumps(report | changes), encoding="utf-8"
                )
                before = {p: p.read_bytes() for p in out.iterdir()}
                acoustics.verify_saved(out, [(case, cmd)], identities)
                self.assertEqual(before, {p: p.read_bytes() for p in out.iterdir()})

            check()
            for changes in (
                {"results": []},
                {"results": [row, row]},
                {"results": [row | {"argv": row["argv"][:-1]}]},
                {"results": [row | {"exit_code": 1}]},
                {"results": [row | {"coverage": {}}]},
                {"inputs": {}},
                {"expected": []},
                {"failures": [case]},
                {"changed_inputs": [str(cmd[0])]},
            ):
                with self.subTest(changes=changes), self.assertRaises(ValueError):
                    check(**changes)
            log.write_text(self.g3_log().replace("n=33816", "n=0"), encoding="utf-8")
            with self.assertRaises(ValueError):
                check()
            # Re-hashing an incomplete log must not bypass the current parser.
            with self.assertRaises(ValueError):
                check(results=[row | {"log_sha256": acoustics.digest(log)}])
            log.write_text(self.g3_log(), encoding="utf-8")
            cmd[0].write_bytes(b"changed")
            with self.assertRaises(ValueError):
                check()
