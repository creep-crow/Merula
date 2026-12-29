"""Unit tests for modules/croksor/Check-AbiExports.py."""

from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
import re
import shutil
import unittest

MODULE_DIR = Path(__file__).resolve().parent
SPEC = spec_from_file_location("check_abi_exports", MODULE_DIR / "Check-AbiExports.py")
MOD = module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(MOD)

BINAURAL_EXPORTS = (
    "nsp_pipeline_binaural_capabilities",
    "nsp_pipeline_create_binaural_live",
    "nsp_pipeline_set_head_pose",
    "nsp_pipeline_update_binaural_config",
    "nsp_pipeline_binaural_metrics",
)


def _format_coff(names: list[str]) -> str:
    blocks = []
    for idx, name in enumerate(names, start=1):
        blocks.append(
            f"  Export {{\n    Ordinal: {idx}\n    Name: {name}\n    RVA: 0x{idx:04X}\n  }}"
        )
    return "\n".join(blocks)


class AbiExportsContractTests(unittest.TestCase):
    def test_scheduler_pipeline_lookups_have_a_matching_export(self) -> None:
        scheduler_dir = MODULE_DIR.parent / "zig-scheduler"
        pattern = re.compile(
            r'"(nsp_(?:pipeline|aoip|output_dsp|convolution|packet)_\w+)"'
        )
        lookups: set[str] = set()
        for zig_file in sorted(scheduler_dir.glob("*.zig")):
            lookups.update(pattern.findall(zig_file.read_text("utf-8")))
        self.assertLessEqual(
            set(BINAURAL_EXPORTS) - {"nsp_pipeline_update_binaural_config"},
            lookups,
        )
        self.assertLessEqual(
            {
                "nsp_aoip_standby_levels_v1",
                "nsp_aoip_standby_first_error_v1",
                "nsp_aoip_standby_slow_flows_v1",
            },
            lookups,
        )
        self.assertLessEqual(
            {
                "nsp_pipeline_post_dsp_levels_v1",
                "nsp_pipeline_request_primary_lane",
            },
            lookups,
        )
        manifest = MOD.load_manifest(MODULE_DIR)
        expected = MOD.expected_exports(manifest, ["aoip-output"])
        self.assertLessEqual(lookups, expected)

    def test_core_build_rejects_aoip_routes_even_when_supported_by_other_builds(
        self,
    ) -> None:
        manifest = MOD.load_manifest(MODULE_DIR)
        names = sorted(MOD.expected_exports(manifest, []))
        route = "nsp_pipeline_set_aoip_route"
        problems = MOD.verify_coff_exports(_format_coff(names + [route]), manifest, [])
        self.assertEqual(problems, [f"Undeclared nsp_* DLL exports: {route}"])

    def test_feature_omission_cannot_hide_source_exports(self) -> None:
        manifest = MOD.load_manifest(MODULE_DIR)
        del manifest["featureExports"]["aoip-output"]
        with patch.object(MOD, "load_manifest", return_value=manifest):
            problems = MOD.verify_source(MODULE_DIR)["problems"]
        self.assertTrue(any("nsp_pipeline_set_aoip_route" in p for p in problems))

    def test_duplicate_core_declaration_cannot_be_hidden_by_set_conversion(
        self,
    ) -> None:
        manifest = MOD.load_manifest(MODULE_DIR)
        name = "nsp_pipeline_update_binaural_config"
        manifest["coreExports"].append(name)
        with patch.object(MOD, "load_manifest", return_value=manifest):
            problems = MOD.verify_source(MODULE_DIR)["problems"]
        self.assertIn(f"Duplicate ABI declarations: {name}", problems)

    def test_abi_check_requires_the_locked_crate_version(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("Cargo.toml", "abi-exports.json"):
                shutil.copyfile(MODULE_DIR / name, root / name)
            with patch.object(
                MOD,
                "scan_source_exports",
                return_value=MOD.scan_source_exports(MODULE_DIR / "src"),
            ):
                self.assertEqual(
                    MOD.verify_source(root)["problems"],
                    ["Missing Cargo.lock for the public ABI build"],
                )
                (root / "Cargo.lock").write_text(
                    '[[package]]\nname = "nsp-croksor"\nversion = "0.1.0"\n',
                    encoding="utf-8",
                )
                problems = MOD.verify_source(root)["problems"]
                self.assertTrue(
                    any("Cargo.lock version mismatch" in p for p in problems)
                )

    def test_source_and_manifest_match(self) -> None:
        result = MOD.verify_source(MODULE_DIR)
        self.assertEqual(result["problems"], [])
        self.assertEqual(result["crateVersion"], "0.2.0")
        self.assertEqual(result["abiVersion"], 2)
        self.assertEqual(result["coreExports"], 48)
        self.assertEqual(result["featureExports"].get("aoip-output"), 13)
        self.assertEqual(result["removedExports"], 12)
        manifest = MOD.load_manifest(MODULE_DIR)
        core_exports = set(manifest["coreExports"])
        aoip_exports = set(manifest["featureExports"]["aoip-output"])
        for symbol in BINAURAL_EXPORTS:
            self.assertIn(symbol, core_exports)
        self.assertIn("nsp_pipeline_update_output_dsp", core_exports)
        self.assertIn("nsp_pipeline_post_dsp_levels_v1", core_exports)
        self.assertIn("nsp_pipeline_set_output_convolution", core_exports)
        self.assertIn("nsp_output_dsp_set_convolution", core_exports)
        self.assertIn("nsp_convolution_validate", core_exports)
        self.assertIn("nsp_convolution_snapshot_create", core_exports)
        self.assertIn("nsp_convolution_snapshot_destroy", core_exports)
        self.assertIn("nsp_pipeline_prepare_output_reload", core_exports)
        self.assertIn("nsp_pipeline_commit_output_reload", core_exports)
        self.assertIn("nsp_pipeline_discard_output_reload", core_exports)
        self.assertIn("nsp_pipeline_set_test_signal", core_exports)
        self.assertIn("nsp_aoip_standby_status", aoip_exports)
        self.assertIn("nsp_aoip_standby_status_v2", aoip_exports)
        self.assertIn("nsp_aoip_standby_levels_v1", aoip_exports)
        self.assertIn("nsp_aoip_standby_first_error_v1", aoip_exports)
        self.assertIn("nsp_aoip_standby_slow_flows_v1", aoip_exports)
        expected = MOD.expected_exports(manifest, ["aoip-output"])
        self.assertEqual(len(expected), 61)
        readme = (MODULE_DIR / "README.md").read_text(encoding="utf-8")
        supported = readme.partition("### Supported exports")[2].partition("\n### ")[0]
        self.assertCountEqual(re.findall(r"`(nsp_\w+)`", supported), expected)

    def test_coff_export_table_exact_match_passes(self) -> None:
        manifest = MOD.load_manifest(MODULE_DIR)
        for features, count in [([], 48), (["aoip-output"], 61)]:
            with self.subTest(features=features):
                expected = sorted(MOD.expected_exports(manifest, features))
                self.assertEqual(len(expected), count)
                # Only nsp_* exports are policed strictly.
                coff_text = _format_coff(expected + ["rust_eh_personality"])
                self.assertEqual(
                    MOD.verify_coff_exports(coff_text, manifest, features), []
                )

    def test_coff_export_table_rejects_missing_symbol(self) -> None:
        manifest = MOD.load_manifest(MODULE_DIR)
        expected = MOD.expected_exports(manifest, ["aoip-output"])
        for symbol in (
            "nsp_pipeline_create_unified_v3",
            "nsp_pipeline_post_dsp_levels_v1",
            *BINAURAL_EXPORTS,
        ):
            with self.subTest(symbol=symbol):
                problems = MOD.verify_coff_exports(
                    _format_coff(sorted(expected - {symbol})), manifest, ["aoip-output"]
                )
                self.assertTrue(
                    any("Missing DLL exports" in p and symbol in p for p in problems)
                )

    def test_coff_export_table_rejects_removed_legacy_symbol(self) -> None:
        manifest = MOD.load_manifest(MODULE_DIR)
        expected = sorted(MOD.expected_exports(manifest, ["aoip-output"]))
        problems = MOD.verify_coff_exports(
            _format_coff(expected + ["nsp_create"]), manifest, ["aoip-output"]
        )
        self.assertTrue(
            any("Removed legacy exports" in p and "nsp_create" in p for p in problems)
        )

    def test_coff_export_table_rejects_undeclared_nsp_symbol(self) -> None:
        manifest = MOD.load_manifest(MODULE_DIR)
        expected = sorted(MOD.expected_exports(manifest, ["aoip-output"]))
        problems = MOD.verify_coff_exports(
            _format_coff(expected + ["nsp_unexpected_symbol"]),
            manifest,
            ["aoip-output"],
        )
        self.assertTrue(
            any(
                "Undeclared nsp_* DLL exports" in p and "nsp_unexpected_symbol" in p
                for p in problems
            )
        )


if __name__ == "__main__":
    unittest.main()
