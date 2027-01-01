# Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
"""Isolated Zig migration tests: never use the user's audiodg or live ports."""

import contextlib
import ctypes
import json
import importlib.util
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from _scheduler_test_support import (
    FLAGS,
    is_windows_elevated,
    managed_serve_host,
    run_icacls,
    stage_trusted_install_subtree as _stage_trusted_install_subtree,
    wait_for,
)

ROOT = Path(__file__).resolve().parents[2]
INSTALL_ROOT = Path(os.environ.get("NSP_SCHEDULER_TEST_ROOT", ROOT))
EXE = Path(
    os.environ.get(
        "NSP_SCHEDULER_TEST_EXE", ROOT / "build/zig-scheduler/merula-scheduler.exe"
    )
)
BRIDGE = Path(
    os.environ.get(
        "NSP_RENDER_BRIDGE_TEST_DLL",
        ROOT / "build/telemetry-objects/release/nsp_croksor.dll",
    )
)


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


_PREPARED_ELEVATED_HOMES = set()


def _reset_child_acl(child_path):
    args = [str(child_path.resolve()), "/reset"]
    if child_path.is_dir():
        args.append("/T")
    args.append("/Q")
    run_icacls(*args)


def prepare_elevated_runtime_home(home):
    """Provision an Admin-only protected directory for isolated --home tests when elevated."""
    if not is_windows_elevated():
        return
    path = Path(home)
    key = str(path.resolve()) if path.exists() else str(path)
    if key in _PREPARED_ELEVATED_HOMES and path.exists():
        return
    path.mkdir(parents=True, exist_ok=True)
    resolved = str(path.resolve())
    run_icacls(resolved, "/setowner", "*S-1-5-32-544", "/T", "/Q")
    # Apply the protected Admin/SYSTEM-only DACL to the directory itself (no /T):
    # passing /T with (OI)(CI) onto existing files strips inherited ACEs via
    # /inheritance:r without granting file access, causing AccessDenied /
    # PermissionError on pre-created session.json / runtime.json / endpoint.json.
    run_icacls(
        resolved,
        "/inheritance:r",
        "/grant:r",
        "*S-1-5-18:(OI)(CI)F",
        "*S-1-5-32-544:(OI)(CI)F",
        "/Q",
    )
    for child in path.iterdir():
        if child.name.lower() == "sessions" and child.is_dir():
            continue
        _reset_child_acl(child)
    sessions = path / "sessions"
    if sessions.is_dir():
        run_icacls(
            str(sessions.resolve()),
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-544:(OI)(CI)F",
            "/Q",
        )
        for child in sessions.iterdir():
            _reset_child_acl(child)
    _PREPARED_ELEVATED_HOMES.add(resolved)


def cli(home, *args, **kwargs):
    prepare_elevated_runtime_home(home)
    kwargs.setdefault("timeout", 15)
    return subprocess.run(
        [str(EXE), *args, "--root", str(ROOT), "--home", str(home)],
        capture_output=True,
        text=True,
        **FLAGS,
        **kwargs,
    )


def stage_trusted_install_subtree(path):
    """Match Invoke-InstallLayoutStage.ps1 owner and ACL inheritance on staged subtrees."""
    _stage_trusted_install_subtree(path, INSTALL_ROOT)


class SchedulerTests(unittest.TestCase):
    def test_lsac_filter_preflight_checks_only_active_data_before_launch(self):
        with tempfile.TemporaryDirectory(
            dir=INSTALL_ROOT / "build", prefix="lsac-"
        ) as tmp:
            base = Path(tmp).resolve()
            # The elevated runner's checkout and Python's private temporary
            # directory need not be readable by the restricted preflight token.
            # Inherit the disposable install's read ACL before creating data.
            # cli() separately provisions home as Admin/SYSTEM-only.
            stage_trusted_install_subtree(base)
            home = base / "home"
            profile = base / "playback.json"
            selected = base / "private-measurement.dat"
            sink = {
                "outputBackend": "wasapi",
                "wasapi": {
                    "endpointId": "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}"
                },
            }
            active = {**sink, "lsac": {"enabled": True, "filterFile": str(selected)}}
            legacy = {
                **sink,
                "outputLayout": "2.0",
                "notebookFilterFile": str(selected),
            }
            dormant = {
                "outputBackend": "asio",
                "driver": "asio:test",
                "lsac": {"enabled": False, "filterFile": str(selected)},
            }

            def check(config, error=None):
                profile.write_text(json.dumps(config), encoding="utf-8")
                result = cli(
                    home,
                    "validate-playback",
                    "--check-lsac-filter",
                    "--playback-config",
                    str(profile),
                )
                self.assertNotIn(selected.name, result.stdout + result.stderr)
                self.assertNotIn("PRIVATE-WAVE-DATA", result.stdout + result.stderr)
                if error:
                    self.assertEqual(result.returncode, 20)
                    self.assertIn(error, result.stderr)
                    return
                self.assertEqual(result.returncode, 0, result.stderr)
                report = json.loads(result.stdout)
                self.assertIs(report["lsacFilterChecked"], config is not dormant)
                self.assertIs(report["audioDevicesOpened"], False)

            check(dormant)
            for config in (active, legacy):
                check(config, "LsacFilterUnavailable")
            selected.write_bytes(b"RIFF\x00\x00\x00\x00WAVE" + b"PRIVATE-WAVE-DATA")
            check(dormant)
            for config in (active, legacy):
                check(config, "LsacFilterInvalid")
            # Ordinary shape validation does not touch even an invalid payload.
            ordinary = cli(home, "validate-playback", "--playback-config", str(profile))
            self.assertEqual(ordinary.returncode, 0, ordinary.stderr)
            if not is_windows_elevated():
                # No launch scripts or device dependencies in this isolated root.
                for action in ("preflight", "start"):
                    result = subprocess.run(
                        [
                            str(EXE),
                            action,
                            "--root",
                            str(base),
                            "--home",
                            str(home),
                            "--port",
                            "0",
                            "--owner-pid",
                            str(os.getpid()),
                            "--endpoint",
                            "fixture",
                            "--playback-config",
                            str(profile),
                        ],
                        capture_output=True,
                        text=True,
                        timeout=15,
                        **FLAGS,
                    )
                    self.assertEqual(result.returncode, 20, result.stderr)
                    fault = json.loads(result.stdout)["fault"]
                    self.assertEqual(fault["code"], "LsacFilterInvalid")
                    self.assertEqual(fault["category"], "config_invalid")
                    self.assertIn("NSPNBF01", fault["detail"])
                    self.assertNotIn(selected.name, result.stdout + result.stderr)
                    for name in ("session.json", "runtime.json", "sessions"):
                        self.assertFalse((home / name).exists())
            for taps in (32, 4096):
                header = struct.pack("<8s4I", b"NSPNBF01", 48000, 12, taps, 0)
                selected.write_bytes(header + bytes(24 * taps * 4))
                for config in (active, legacy):
                    check(config)
            if is_windows_elevated():
                # Identical valid bytes must remain inaccessible in private
                # runtime storage. Do not fall back to the administrator token.
                private = home / selected.name
                private.write_bytes(selected.read_bytes())
                check(
                    {**sink, "lsac": {"enabled": True, "filterFile": str(private)}},
                    "LsacFilterUnavailable",
                )
            with selected.open("ab") as stream:
                stream.write(b"x")
            check(active, "LsacFilterInvalid")

    def test_binaural_playback_schema_and_cli(self):
        """Run the same profiles through Draft 2020-12 and the real Zig CLI."""
        from jsonschema import Draft202012Validator

        schema = json.loads(
            Path(__file__).with_name("playback.schema.json").read_text(encoding="utf-8")
        )
        Draft202012Validator.check_schema(schema)
        validator = Draft202012Validator(schema)
        asio = {"renderer": "binaural", "outputBackend": "asio", "driver": "asio:test"}
        sink = {
            "outputBackend": "wasapi",
            "wasapi": {
                "endpointId": "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}"
            },
        }
        wasapi = {**sink, "renderer": "binaural"}
        lsac = {
            **sink,
            "lsac": {"enabled": True, "filterFile": "C:/fixture/filter.nbf"},
        }
        legacy = {
            **sink,
            "outputLayout": "2.0",
            "notebookFilterFile": "C:/fixture/filter.nbf",
        }
        loudness = {
            "referenceSplDb": 75,
            "levels": [
                {"splDb": 25, "lowDb": 4, "highDb": 1},
                {"splDb": 75, "lowDb": 0, "highDb": 0},
            ],
        }
        calibration = {
            "trim": [1, 0.5],
            "delayFrames": [0, 5],
            "mute": [False, True],
            "invert": [True, False],
        }
        routes = {
            "channelOrder": "custom",
            "routing": {"sourceChannelIndices": [1, 0], "physicalChannels": [3, 2]},
        }
        headphone_calibration = {
            "source": "model-5128",
            "firFile": "C:/fixture/model.wav",
            "digest": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "reference": "fixture",
            "compensationPolicy": "auto",
        }
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="headphone-playback-"
        ) as tmp:
            fixture = Path(tmp)
            path = fixture / "playback.json"

            def check(config, error=None):
                failures = [e.message for e in validator.iter_errors(config)]
                self.assertEqual(bool(failures), error is not None, (config, failures))
                path.write_text(json.dumps(config), encoding="utf-8")
                result = cli(
                    fixture / "home",
                    "validate-playback",
                    "--playback-config",
                    str(path),
                    encoding="utf-8",
                )
                if error:
                    self.assertNotEqual(result.returncode, 0, config)
                    self.assertIn(error, result.stderr, config)
                    return None
                self.assertEqual(result.returncode, 0, (config, result.stderr))
                return json.loads(result.stdout)

            positive_calibration = {
                **asio,
                "outputProcessing": {"headphoneCalibration": headphone_calibration},
            }
            check(positive_calibration)
            check(
                {
                    **asio,
                    "outputProcessing": {
                        "headphoneCalibration": {
                            "source": "model-5128",
                            "firFile": None,
                        }
                    },
                },
                "InvalidBinauralConfig",
            )
            check(
                {
                    **asio,
                    "outputProcessing": {
                        "headphoneCalibration": {
                            "source": "personal",
                            "firFile": None,
                        }
                    },
                },
                "InvalidBinauralConfig",
            )
            check(
                {
                    **asio,
                    "outputProcessing": {
                        "headphoneCalibration": {
                            "source": "personal",
                            "firFile": "C:/fixture/model.wav",
                        }
                    },
                }
            )
            check({**asio, "outputProcessing": {"headphoneCalibration": None}})
            check({**asio, "outputProcessing": {"headphoneCalibration": {}}})
            for policy in ("bypass-on-brir", "force-apply"):
                check(
                    {
                        **asio,
                        "outputProcessing": {
                            "headphoneCalibration": {
                                "source": "bypass",
                                "compensationPolicy": policy,
                            }
                        },
                    }
                )
            check(
                {**asio, "outputProcessing": {"headphoneCalibration": {"source": 0}}},
                "InvalidBinauralConfig",
            )
            check(
                {**asio, "outputProcessing": {"headphoneCalibration": {"source": "0"}}},
                "InvalidBinauralConfig",
            )
            for field, value in (
                ("source", 0),
                ("compensationPolicy", 1),
                ("compensationPolicy", "1"),
            ):
                check(
                    {
                        **asio,
                        "outputProcessing": {"headphoneCalibration": {field: value}},
                    },
                    "InvalidBinauralConfig",
                )
            check(
                {
                    **asio,
                    "outputProcessing": {
                        "headphoneCalibration": {
                            "source": "bypass",
                            "firFile": r"C:\fixture\.wav",
                        }
                    },
                },
                "InvalidDesktopPlaybackPath",
            )
            check(
                {
                    **asio,
                    "binaural": {
                        "enabled": True,
                        "lowLatencyMode": "jit",
                        "headTracking": {"enabled": True, "source": "opentrack"},
                        "sofaLibrary": [
                            {"path": "C:/fixture/ears.sofa", "role": "listener"}
                        ],
                    },
                }
            )
            check(
                {
                    **asio,
                    "binaural": {"enabled": True, "lowLatencyMode": "jit"},
                },
                "InvalidBinauralConfig",
            )
            parity_fixtures = json.loads(
                Path(__file__)
                .with_name("binaural_validation_parity_fixtures.json")
                .read_text(encoding="utf-8")
            )["cases"]
            for fixture_case in parity_fixtures:
                schema_failures = [
                    e.message for e in validator.iter_errors(fixture_case["config"])
                ]
                self.assertEqual(
                    bool(schema_failures),
                    not fixture_case["valid"],
                    (fixture_case["name"], schema_failures),
                )
            for sample_rate in (44100, 48000, 88200, 96000, 176400, 192000):
                check({**asio, "sampleRate": sample_rate})
            check(
                {
                    **asio,
                    "binaural": {
                        "enabled": True,
                        "sofaLibrary": [{"path": None, "role": "listener"}],
                    },
                },
                "InvalidBinauralConfig",
            )
            check(
                {
                    **asio,
                    "binaural": {
                        "enabled": True,
                        "sofaLibrary": [
                            {"path": "C:/fixture/ears.sofa", "role": "bad"}
                        ],
                    },
                },
                "InvalidBinauralConfig",
            )
            check(
                {
                    **asio,
                    "binaural": {
                        "enabled": True,
                        "sofaLibrary": [
                            {"path": "C:/fixture/ears.sofa", "role": "listener"}
                        ]
                        * 257,
                    },
                },
                "InvalidBinauralConfig",
            )
            non_binaural = {
                "renderer": "roar",
                "outputBackend": "asio",
                "driver": "asio:test",
                "outputProcessing": {
                    "headphoneCalibration": {
                        "source": "model-5128",
                        "firFile": "C:/fixture/model.wav",
                    }
                },
            }
            check(non_binaural, "InvalidBinauralConfig")
            check(
                {
                    **non_binaural,
                    "outputProcessing": {"headphoneCalibration": {"source": "bypass"}},
                }
            )

            pcm = {**asio, "sourcePolicy": "unified", "master": 0.375}
            legacy_pcm = check({**pcm, "pcmCapture": {"enabled": True}})
            self.assertEqual(legacy_pcm["playback"]["pcmCapture"]["stereoGainDb"], 0)
            self.assertIs(
                legacy_pcm["playback"]["pcmCapture"]["allowPaddedStereo"], True
            )
            for flag in (False, True, "true", None, 1):
                result = check(
                    {**pcm, "pcmCapture": {"enabled": True, "allowPaddedStereo": flag}},
                    None if isinstance(flag, bool) else "InvalidPaddedStereo",
                )
                if isinstance(flag, bool):
                    self.assertIs(
                        result["playback"]["pcmCapture"]["allowPaddedStereo"], flag
                    )
            for db in (-60, -7.75, 0, 0.1, -61, None, True, "-6"):
                valid_gain = type(db) in (int, float) and -60 <= db <= 0
                result = check(
                    {**pcm, "pcmCapture": {"enabled": True, "stereoGainDb": db}},
                    None if valid_gain else "InvalidStereoGainDb",
                )
                if valid_gain:
                    self.assertEqual(
                        result["playback"]["pcmCapture"]["stereoGainDb"], db
                    )
                    self.assertEqual(
                        result["effectiveOutputProcessing"]["master"], 0.375
                    )
            exclusive = {**wasapi, "wasapi": {**sink["wasapi"], "mode": "exclusive"}}
            for base in (asio, wasapi, exclusive):
                for rate in (44100, 48000, 88200, 96000, 176400, 192000):
                    for decoder in ("magls-pc", "bimagls"):
                        profile = {"decoder": decoder, "nearFieldDvf": rate != 44100}
                        result = check(
                            {**base, "sampleRate": rate, "binaural": profile}
                        )
                        settings = result["playback"]["binaural"]
                        self.assertEqual(settings["decoder"], decoder)
                        self.assertIs(settings["nearFieldDvf"], profile["nearFieldDvf"])
                        follows = base is wasapi and rate == 48000
                        self.assertEqual(result["sourceSampleRate"], 48000)
                        self.assertEqual(result["configuredDeviceSampleRate"], rate)
                        self.assertEqual(
                            result["requestedDeviceSampleRate"],
                            None if follows else rate,
                        )
                        self.assertEqual(
                            result["deviceRatePolicy"],
                            "system-mix" if follows else "exact",
                        )
                        for unknown in (
                            "deviceSampleRate",
                            "deviceRateMismatch",
                            "deviceBufferFrames",
                            "deviceBufferMs",
                        ):
                            self.assertIsNone(result[unknown])
                for bad in (0, 32000, 44100.5, 8000, 384000, "48000", None):
                    check({**base, "sampleRate": bad}, "InvalidBinauralSampleRate")
            for base in (asio, wasapi):
                check({**base, "binaural": {"sofaFile": None, "brirFile": None}})
                for radius in (69, 70, 110, 111):
                    check(
                        {**base, "binaural": {"headRadiusMm": radius}},
                        None if 70 <= radius <= 110 else "InvalidBinauralConfig",
                    )
                for dims in ([4.2, 5, 2.8], [2.5, 4, 3], [10, 5, 5]):
                    check({**base, "binaural": {"roomDimsM": dims}})
                for bad_axis in ([2.49, 5, 2.8], [12.01, 5, 2.8]):
                    check(
                        {**base, "binaural": {"roomDimsM": bad_axis}},
                        "InvalidBinauralConfig",
                    )
                # Draft 2020-12 enforces structural per-axis bounds (2.5-12 m) only;
                # total volume (30-250 m^3) is enforced semantically by Settings.validationIssue().
                for bad_volume in ([3, 3, 3], [10, 10, 3]):
                    volume_config = {**base, "binaural": {"roomDimsM": bad_volume}}
                    self.assertEqual(
                        [e.message for e in validator.iter_errors(volume_config)],
                        [],
                        volume_config,
                    )
                    path.write_text(json.dumps(volume_config), encoding="utf-8")
                    volume_result = cli(
                        fixture / "home",
                        "validate-playback",
                        "--playback-config",
                        str(path),
                        encoding="utf-8",
                    )
                    self.assertNotEqual(volume_result.returncode, 0, volume_config)
                    self.assertIn(
                        "InvalidBinauralConfig", volume_result.stderr, volume_config
                    )
                room = {"mode": "brir", "brirFile": "D:/听音室/Studio.sOfA"}
                measured = check({**base, "binaural": room})["playback"]["binaural"]
                self.assertEqual(measured["brirFile"], room["brirFile"])
                self.assertIsNone(measured["decayTrimS"])
                for trim in (None, 0, 0.25):
                    config = {**base, "binaural": {**room, "decayTrimS": trim}}
                    effective = check(config)["playback"]["binaural"]
                    self.assertEqual(effective["decayTrimS"], trim)
                for trim in (-1, -1e-60, 1e60, "0.25", False):
                    check(
                        {**base, "binaural": {**room, "decayTrimS": trim}},
                        "InvalidBinauralConfig",
                    )
                check(
                    {**base, "binaural": {"decayTrimS": 0.25}},
                    "InvalidBinauralConfig",
                )
                self.assertFalse(measured["headTracking"]["enabled"])
                self.assertEqual(measured["headTracking"]["source"], "none")
                for tracking in (
                    {"enabled": False, "source": "opentrack", "port": 9000},
                    {"enabled": True, "source": "opentrack", "invertAxes": 7},
                    {
                        "enabled": True,
                        "source": "osc",
                        "port": 8000,
                        "oscPath": "/q",
                        "invertAxes": 1,
                    },
                    {
                        "enabled": True,
                        "source": "usb-imu",
                        "serialPort": 4096,
                        "invertAxes": 3,
                    },
                    {
                        "enabled": True,
                        "source": "midi",
                        "midiDevice": r"\\?\usb#实例",
                        "invertAxes": 5,
                    },
                ):
                    result = check({**base, "binaural": {"headTracking": tracking}})
                    effective = result["playback"]["binaural"]["headTracking"]
                    for key, value in tracking.items():
                        self.assertEqual(effective[key], value)
                    self.assertEqual(effective["port"], tracking.get("port", 4242))
                for dsp in (None, calibration, {"limiter": {"enabled": True}}):
                    result = check({**base, "outputProcessing": dsp})
                    self.assertEqual(
                        result["playback"]["binaural"]["decoder"], "bimagls"
                    )
                    self.assertIs(result["playback"]["binaural"]["nearFieldDvf"], True)
                    self.assertEqual(result["sourceChannels"], 2)
                    self.assertEqual(result["outputLayout"], "7.1.4")
                    self.assertEqual(result["deviceOutputLayout"], "2.0")
                    self.assertEqual(result["outputChannelLabels"], ["L", "R"])
                    limiter = result["effectiveOutputProcessing"]["limiter"]
                    self.assertTrue(limiter["enabled"])
                    self.assertAlmostEqual(limiter["ceiling"], 10 ** (-1 / 20))
                    self.assertEqual(limiter["configuredLookaheadFrames"], 48)
                routed = check(
                    {
                        **base,
                        **routes,
                        "sourcePolicy": "unified",
                        "pcmCapture": {"enabled": True},
                        "wasapiUpmix": {"enabled": True},
                        "binaural": {
                            "mode": "brir",
                            "sofaFile": "D:/耳模/Studio.SOFA",
                            "brirFile": r"C:\Studio\Test.WaV",
                        },
                        "outputProcessing": {
                            **calibration,
                            "limiter": {"ceiling": 0.99},
                            "eq": {"channelBands": {"L": [], "R": []}},
                            "convolution": {"channelFiles": {"R": "D:/right.wav"}},
                        },
                    }
                )
                self.assertEqual(
                    routed["physicalChannelIndices"],
                    [3, 2] if base is asio else [0, 1],
                )
                self.assertEqual(
                    routed["effectiveOutputProcessing"]["limiter"]["ceiling"], 0.99
                )
                for field in calibration:
                    check(
                        {**base, "outputProcessing": {field: calibration[field] * 2}},
                        "InvalidCalibrationChannelCount",
                    )
                for changes, error in (
                    ({"outputLayout": "5.1.2"}, "BinauralRequiresStereo"),
                    ({"channelOrder": "dvs-speakers"}, "BinauralRequiresStereo"),
                    ({"sourcePolicy": "active"}, "InvalidSourcePolicy"),
                    ({"outputBackend": "aoip"}, "BinauralRequiresStereo"),
                    ({"lsac": lsac["lsac"]}, "BinauralConflictsWithLsac"),
                    ({"binaural": {"mode": "brir"}}, "BinauralBrirRequired"),
                    ({"binaural": {"enabled": False}}, "InvalidBinauralConfig"),
                    ({"binaural": {"hoaOrder": 5}}, "InvalidBinauralConfig"),
                    ({"binaural": {"hoaOrder": "4"}}, "InvalidBinauralConfig"),
                    ({"binaural": {"mode": 1}}, "InvalidBinauralConfig"),
                    ({"binaural": {"decoder": "magls"}}, "InvalidBinauralConfig"),
                    ({"binaural": {"decoder": 1}}, "InvalidBinauralConfig"),
                    ({"binaural": {"decoder": "0"}}, "InvalidBinauralConfig"),
                    ({"binaural": {"nearFieldDvf": 1}}, "InvalidBinauralConfig"),
                    ({"binaural": {"nearFieldDvf": "false"}}, "InvalidBinauralConfig"),
                    (
                        {"binaural": {"headTracking": {"source": 0}}},
                        "InvalidBinauralConfig",
                    ),
                    (
                        {"binaural": {"sofaFile": list(b"C:/abc.sofa")}},
                        "InvalidBinauralConfig",
                    ),
                    ({"binaural": {"reference": True}}, "UnknownField"),
                    (
                        {"binaural": {"headTracking": {"enabled": True}}},
                        "ExternalTrackerUnavailable",
                    ),
                    (
                        {"outputProcessing": {"eq": {"channelBands": {"C": []}}}},
                        "BinauralRequiresStereoDsp",
                    ),
                    (
                        {
                            "outputProcessing": {
                                "convolution": {"channelFiles": {"LFE": "D:/sub.wav"}}
                            }
                        },
                        "BinauralRequiresStereoDsp",
                    ),
                    (
                        {
                            "channelOrder": "custom",
                            "routing": {"sourceChannelIndices": [0, 2]},
                        },
                        "InvalidSourceChannel",
                    ),
                ):
                    check({**base, **changes}, error)

            for tracking in (
                {"enabled": "true"},
                {"source": "1"},
                {"enabled": True, "source": "opentrack", "port": 9000},
                {"enabled": True, "source": "usb-imu"},
                {"enabled": True, "source": "usb-imu", "serialPort": None},
                {"enabled": True, "source": "midi"},
                {"midiDevice": 3},
                {"midiDevice": "2"},
                {"midiDevice": "\\\\?\\test\x00"},
                {"midiDevice": "\\\\?\\test\n"},
                {"midiDevice": "\\\\?\\test\x85"},
                {"serialPort": 0},
                {"serialPort": 4097},
                {"port": "4242"},
                {"port": 0},
                {"port": 65536},
                {"invertAxes": 8},
                {"invertAxes": -1},
                {"invertAxes": 0.1},
                {"invertAxes": "1"},
                {"oscPath": "/"},
                {"oscPath": "/q/"},
                {"oscPath": "/a//b"},
                {"oscPath": "/*"},
                {"oscPath": "/q\n"},
                {"oscPath": "/中文"},
                {"oscPath": "/" + "a" * 128},
            ):
                check(
                    {**asio, "binaural": {"headTracking": tracking}},
                    "InvalidBinauralConfig",
                )
            check(
                {**asio, "binaural": {"headTracking": {"host": "192.0.2.1"}}},
                "UnknownField",
            )
            for field, bad in (
                ("sofaFile", "C:/ears.wav"),
                ("sofaFile", r"\\server\profiles\one.sofa"),
                ("sofaFile", "C:/head/../escape.sofa"),
                ("sofaFile", "C:/a.sofa:other.sofa"),
                ("sofaFile", "C:/con.sofa"),
                ("sofaFile", "C:/ . /other.sofa"),
                ("sofaFile", "C:/a\x00.sofa"),
                ("sofaFile", "C:/.sofa"),
                ("sofaFile", "C:/..sofa"),
                ("brirFile", "room.wav"),
                ("brirFile", "C:/ .wav"),
                ("brirFile", "C:/.sofa"),
                ("brirFile", "C:/room.sofa:stream.sofa"),
                ("brirFile", "C:/room.sofa.backup"),
                ("brirFile", "C:/room.wav.backup"),
            ):
                check({**asio, "binaural": {field: bad}}, "InvalidDesktopPlaybackPath")
            check(
                {**asio, "outputProcessing": {"loudness": loudness}},
                "LoudnessRequiresWasapi",
            )
            for base in (wasapi, legacy):
                check(
                    {**base, "outputProcessing": {**calibration, "loudness": loudness}}
                )
            check(
                {**lsac, "outputProcessing": {"loudness": loudness}},
                "ConflictingLsacConfig",
            )
            check({**lsac, "lsac": {**lsac["lsac"], "loudness": loudness}})
            check(sink, "WasapiRequiresLsac48000")
            for base in (lsac, legacy):
                check({**base, "sampleRate": 96000}, "WasapiRequiresLsac48000")
                result = check({**base, "outputProcessing": calibration})
                for key, value in calibration.items():
                    self.assertEqual(result["effectiveOutputProcessing"][key], value)
                check(
                    {**base, "outputProcessing": {"trim": [1] * 3}},
                    "InvalidCalibrationChannelCount",
                )
            for layout, count in (
                ("5.1.2", 8),
                ("5.1.4", 10),
                ("7.1.2", 10),
                ("7.1.4", 12),
                ("9.1.4", 14),
                ("7.1.6", 14),
                ("9.1.6", 16),
            ):
                saved = {**lsac, "preservedOutputLayout": layout}
                check({**saved, "outputProcessing": {"trim": [1] * count}})
                mismatch = 12 if count != 12 else 8
                check(
                    {**saved, "outputProcessing": {"trim": [1] * mismatch}},
                    "InvalidCalibrationChannelCount",
                )

            # A retained speaker map can have channels 12..15. Only the two
            # LSAC channels are ever used by the WASAPI device.
            speakers = {
                "channelOrder": "custom",
                "routing": {"sourceChannelIndices": list(range(16))},
                "outputProcessing": {"trim": [1] * 16},
            }
            preserved = check({**lsac, **speakers, "preservedOutputLayout": "9.1.6"})
            self.assertEqual(preserved["sourceChannels"], 2)
            restored = check(
                {**speakers, "driver": "asio:test", "outputLayout": "9.1.6"}
            )
            self.assertEqual(restored["sourceChannelIndices"], list(range(16)))

    def test_orchestrator_provisions_private_output_before_endpoint_access(self):
        """Run the real script up to its mandatory endpoint check, with no device."""
        with tempfile.TemporaryDirectory(
            dir=INSTALL_ROOT / "build", prefix="zig launch "
        ) as temp:
            home = Path(temp)
            output = home / "sessions" / "session with spaces"
            output.parent.mkdir()
            prepare_elevated_runtime_home(home)
            command = [
                "powershell.exe",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                str(INSTALL_ROOT / "modules/zig-scheduler/Run-GameTelemetry.ps1"),
                "-OutputDirectory",
                str(output),
                "-Managed",
                "-OwnerPid",
                str(os.getpid()),
                "-SchedulerExecutable",
                str(EXE),
                "-TelemetryPython",
                sys.executable,
                # No -Endpoint. This stops before WinRT, format changes or host launch.
            ]
            for message in (
                b"Pass an explicitly verified -Endpoint",
                b"Use a new output directory",
            ):
                result = subprocess.run(
                    command, capture_output=True, timeout=45, **FLAGS
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertTrue((output / "orchestrator.log").is_file())
                self.assertFalse((output / "endpoint-before.json").exists())
                self.assertFalse((output / "observed").exists())

    def test_endpoint_reconfirmation_requires_same_native_baseline(self):
        helper = INSTALL_ROOT / "tools/zig-scheduler/Confirm-EndpointRestore.ps1"
        for case in ("missing", "replaced", "mismatch", "verified"):
            with (
                self.subTest(case=case),
                tempfile.TemporaryDirectory(
                    dir=ROOT / "build", prefix="endpoint-proof-"
                ) as temp,
            ):
                root = Path(temp)
                observed = root / "observed"
                observed.mkdir()
                session = root / "session.json"
                session.write_text(
                    json.dumps(
                        dict(
                            outputDirectory=str(root),
                            endpoint="fixture",
                            orchestratorPid=2147483600,
                        )
                    ),
                    encoding="utf-8",
                )
                (observed / "hook-session.json").write_text(
                    json.dumps(dict(pid=2147483601, created=11)), encoding="utf-8"
                )
                report = root / "endpoint.json"
                original = json.dumps(
                    dict(
                        hostPid=2147483602,
                        hookCompleted=True,
                        hookExitCode=0,
                        spatialFormat="WindowsSonic",
                        beforeSelected="original",
                        beforeActive="original",
                        restored=False,
                    )
                ).encode()
                report.write_bytes(original)
                scheduler = root / "scheduler.ps1"
                first = dict(pid=41, created=77, baselineVerified=case != "missing")
                second = dict(first, created=78 if case == "replaced" else 77)
                scheduler.write_text(
                    r"if($args[0] -ne 'verify-hook-baseline'){throw 'Unexpected scheduler command'}"
                    + "\n"
                    "if(Test-Path (Join-Path $PSScriptRoot 'readback')){'"
                    + json.dumps(second)
                    + "'}else{'"
                    + json.dumps(first)
                    + "'}\n$global:LASTEXITCODE=0\n",
                    encoding="utf-8",
                )
                query = root / "modules/pipeline-init/Spatial-Format.ps1"
                query.parent.mkdir(parents=True)
                actual = "different" if case == "mismatch" else "original"
                query.write_text(
                    "param($Action,$Endpoint,$Format)\n"
                    "New-Item -ItemType File (Join-Path ($PSScriptRoot + '/../..') 'readback') | Out-Null\n"
                    + "'"
                    + json.dumps(dict(selected=actual, active=actual))
                    + "'\n",
                    encoding="utf-8",
                )
                result = subprocess.run(
                    [
                        "powershell.exe",
                        "-NoProfile",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                        str(helper),
                        "-SessionFile",
                        str(session),
                        "-Scheduler",
                        str(scheduler),
                        "-Root",
                        str(root),
                    ],
                    capture_output=True,
                    timeout=45,
                    **FLAGS,
                )
                backups = list(root.glob("endpoint.json.before-reconfirmation-*.json"))
                if case == "verified":
                    self.assertEqual(result.returncode, 0, result.stderr)
                    proof = json.loads(report.read_text())["restoreReconfirmation"]
                    self.assertEqual(
                        (proof["currentTargetPid"], proof["currentTargetCreated"]),
                        (41, 77),
                    )
                    self.assertEqual(len(backups), 1)
                    self.assertEqual(backups[0].read_bytes(), original)
                else:
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    reason = {
                        "missing": b"Missing native baseline evidence",
                        "replaced": b"Audio host changed during endpoint query",
                        "mismatch": b"Current endpoint still differs",
                    }[case]
                    self.assertIn(reason, result.stderr)
                    self.assertEqual(report.read_bytes(), original)
                    self.assertFalse(backups)

    def test_absent_endpoint_retires_the_session_without_claiming_restore(self):
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="endpoint-absent-"
        ) as temp:
            home = Path(temp)
            output = home / "sessions/fault"
            observed = output / "observed"
            observed.mkdir(parents=True)
            exited = subprocess.Popen([sys.executable, "-c", "pass"], **FLAGS)
            exited.wait(timeout=5)
            endpoint = "{0.0.0.00000000}.{B24B42E2-76EA-5E36-8196-F970431E5245}"
            (home / "session.json").write_text(
                json.dumps(
                    dict(
                        id="fault",
                        outputDirectory=str(output),
                        endpoint=endpoint,
                        state="faulted",
                        ownerPid=os.getpid(),
                        orchestratorPid=exited.pid,
                    )
                )
            )
            (observed / "hook-session.json").write_text(
                json.dumps(dict(hookGeneration=2, pid=exited.pid, created=1))
            )
            report = output / "endpoint.json"
            original = json.dumps(
                dict(
                    hostPid=exited.pid,
                    hookCompleted=True,
                    hookExitCode=0,
                    restored=False,
                    restoreStatus="LicenseNotValidForAudioEndpoint",
                )
            )
            report.write_text(original)
            with managed_serve_host(
                EXE,
                ROOT,
                home,
                prepare_home=prepare_elevated_runtime_home,
                teardown="terminate",
            ):
                self.assertEqual(cli(home, "status").returncode, 20)
                absence = output / "endpoint-absence.json"
                self.assertTrue(absence.is_file())
                self.assertFalse((output / "endpoint-retirement.json").is_file())
                clock = ctypes.windll.kernel32.GetTickCount64
                clock.restype = ctypes.c_uint64
                now = clock()
                absence.write_text(
                    json.dumps(dict(first=max(0, now - 8_000), last=now))
                )
                result = cli(home, "status")
                self.assertEqual(result.returncode, 10, result.stdout + result.stderr)
                proof = json.loads((output / "endpoint-retirement.json").read_text())
                self.assertEqual(proof["endpoint"], endpoint)
                self.assertIs(proof["endpointSnapshotRestored"], False)
                self.assertEqual(
                    json.loads((home / "session.json").read_text())["state"], "stopped"
                )
                self.assertEqual(report.read_text(), original)

    def test_backend_waits_for_session_ready_event(self):
        with tempfile.TemporaryDirectory(
            dir=INSTALL_ROOT / "build", prefix="zig-ready-event-"
        ) as temp:
            base = Path(temp)
            home = base / "home"
            (home / "sessions").mkdir(parents=True)
            script = base / "modules/zig-scheduler/Run-GameTelemetry.ps1"
            script.parent.mkdir(parents=True)
            script.write_text(
                r"""
param([string]$OutputDirectory,[string]$ReadyEvent)
$ErrorActionPreference='Stop'
$observed=Join-Path $OutputDirectory 'observed'
New-Item -ItemType Directory -Path $observed -Force | Out-Null
Set-Content -LiteralPath "$observed/ready.txt" -Value 'stale file must be ignored'
$event=[Threading.EventWaitHandle]::OpenExisting($ReadyEvent)
try {
    while(-not(Test-Path -LiteralPath "$OutputDirectory.stop")){
        if(Test-Path -LiteralPath "$observed/signal"){
            if(-not $event.Set()){throw 'Ready event failed'}
        }
        Start-Sleep -Milliseconds 25
    }
} finally {$event.Dispose()}
@{restored=$true;hookCompleted=$true;hookExitCode=0} | ConvertTo-Json | Set-Content -LiteralPath "$OutputDirectory/endpoint.json"
""",
                encoding="utf-8",
            )
            stage_trusted_install_subtree(base)
            backend_stderr = home / "backend.stderr.log"
            with (
                backend_stderr.open("wb") as stderr_file,
                managed_serve_host(
                    EXE,
                    base,
                    home,
                    telemetry_port=free_port(),
                    stderr=stderr_file,
                    prepare_home=prepare_elevated_runtime_home,
                    pre_exit=lambda: cli(home, "request", "--action", "stop-session"),
                    timeout_fallback="kill",
                ) as (backend, runtime),
            ):
                request = Request(
                    runtime["url"] + "/api/backend/start-session",
                    data=json.dumps(
                        dict(ownerPid=os.getpid(), endpoint="fixture")
                    ).encode(),
                    headers={"Authorization": "Bearer " + runtime["token"]},
                )
                try:
                    with urlopen(request, timeout=10) as response:
                        started = json.load(response)
                except HTTPError as error:
                    with error:
                        self.fail(error.read().decode())
                output = Path(started["session"]["outputDirectory"]) / "observed"
                wait_for(lambda: (output / "ready.txt").exists(), backend)

                def state():
                    return json.loads((home / "session.json").read_text())["state"]

                def read_text_or_missing(path):
                    try:
                        return path.read_bytes().decode(errors="replace")
                    except OSError as exc:
                        return f"<unreadable: {exc}>"

                def failure_diagnostics():
                    session_text = read_text_or_missing(home / "session.json")
                    try:
                        session_state = json.loads(session_text).get("state")
                    except ValueError:
                        session_state = "<invalid-json>"
                    log = read_text_or_missing(output.parent.with_suffix(".log"))
                    err = read_text_or_missing(backend_stderr)
                    return (
                        f"state={session_state}; session={session_text}; "
                        f"orchestrator={log}; backend_stderr={err}"
                    )

                self.assertEqual(state(), "starting")
                (output / "signal").touch()
                try:
                    wait_for(lambda: state() == "running", backend)
                except AssertionError as error:
                    self.fail(f"{error}; {failure_diagnostics()}")
                self.assertEqual(
                    cli(home, "request", "--action", "stop-session").returncode, 0
                )
                try:
                    wait_for(lambda: state() == "stopped", backend)
                except AssertionError as error:
                    self.fail(f"{error}; {failure_diagnostics()}")

    def test_explicit_start_recovers_retired_fault_only_after_live_stop_proof(self):
        target = subprocess.Popen([sys.executable, "-c", "pass"], **FLAGS)
        target.wait(timeout=5)
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-restart-fault-"
        ) as temp:
            home = Path(temp)
            output = home / "sessions/old"
            (output / "observed").mkdir(parents=True)
            (home / "session.json").write_text(
                json.dumps(
                    dict(
                        id="old",
                        outputDirectory=str(output),
                        state="faulted",
                        ownerPid=123,
                        endpoint="fixture",
                        orchestratorPid=target.pid,
                    )
                )
            )
            (output / "observed/hook-session.json").write_text(
                json.dumps(dict(hookGeneration=2, pid=target.pid, created=1))
            )

            def recover_before_exit():
                (output / "endpoint.json").write_text(
                    json.dumps(dict(restored=True, hookCompleted=True, hookExitCode=0))
                )
                cli(home, "request", "--action", "recover")

            with managed_serve_host(
                EXE,
                ROOT,
                home,
                prepare_home=prepare_elevated_runtime_home,
                pre_exit=recover_before_exit,
            ):
                # Owner zero intentionally rejects the new start before any
                # audio work. The previous-session transition is still real.
                result = cli(home, "start", "--owner-pid", "0", "--endpoint", "fixture")
                self.assertEqual(result.returncode, 20)
                self.assertEqual(
                    json.loads(cli(home, "request").stdout)["sessionState"],
                    "recovery-required",
                )
                (output / "endpoint.json").write_text(
                    json.dumps(dict(restored=True, hookCompleted=True, hookExitCode=20))
                )
                result = cli(home, "start", "--owner-pid", "0", "--endpoint", "fixture")
                self.assertEqual(result.returncode, 20)
                self.assertEqual(
                    json.loads(cli(home, "request").stdout)["sessionState"], "stopped"
                )

    def test_shutdown_idle_manager_exits_through_native_control_adapter(self):
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-idle-exit-"
        ) as temp:
            home = Path(temp)
            with managed_serve_host(
                EXE,
                ROOT,
                home,
                prepare_home=prepare_elevated_runtime_home,
            ) as (host, _):
                result = cli(home, "shutdown")
                self.assertEqual(result.returncode, 10, result.stdout + result.stderr)
                self.assertEqual(host.wait(timeout=5), 0)
                self.assertFalse((home / "runtime.json").exists())

    def test_shutdown_fault_is_separate_from_live_hook_and_requires_teardown(self):
        # An owned process which has really exited supplies the target identity.
        # inspect returns targetExited without opening or loading any Hook DLL.
        target = subprocess.Popen([sys.executable, "-c", "pass"], **FLAGS)
        target.wait(timeout=5)
        for reachable in (False, True):
            with (
                self.subTest(backendReachable=reachable),
                tempfile.TemporaryDirectory(
                    dir=ROOT / "build", prefix="zig-shutdown-"
                ) as temp,
            ):
                home = Path(temp)
                output = home / "sessions/fault"
                (output / "observed").mkdir(parents=True)
                owner = subprocess.Popen(
                    [sys.executable, "-c", "import time; time.sleep(30)"], **FLAGS
                )
                session = dict(
                    id="fault",
                    outputDirectory=str(output),
                    state="faulted",
                    ownerPid=123,
                    endpoint="fixture",
                    orchestratorPid=owner.pid,
                )
                (home / "session.json").write_text(json.dumps(session))
                (output / "observed/hook-session.json").write_text(
                    json.dumps(dict(hookGeneration=2, pid=target.pid, created=1))
                )
                (output / "endpoint.json").write_text(
                    json.dumps(
                        dict(
                            restored=True,
                            hookCompleted=True,
                            hookExitCode=20,
                            error="Writer queue failed",
                        )
                    )
                )

                def stop_owner():
                    if owner.poll() is None:
                        owner.terminate()
                        owner.wait(timeout=5)

                host_cm = (
                    managed_serve_host(
                        EXE,
                        ROOT,
                        home,
                        prepare_home=prepare_elevated_runtime_home,
                        pre_exit=lambda: cli(home, "request", "--action", "recover"),
                        timeout_fallback="terminate",
                    )
                    if reachable
                    else contextlib.nullcontext((None, None))
                )
                try:
                    with host_cm as (host, _):
                        try:
                            # A live owner must not be mistaken for completed teardown.
                            self.assertEqual(cli(home, "shutdown").returncode, 20)
                            owner.terminate()
                            owner.wait(timeout=5)
                            (output / "endpoint.json").write_text(
                                json.dumps(
                                    dict(
                                        restored=False,
                                        hookCompleted=True,
                                        hookExitCode=20,
                                    )
                                )
                            )
                            self.assertEqual(cli(home, "shutdown").returncode, 20)
                            (output / "endpoint.json").write_text(
                                json.dumps(
                                    dict(
                                        restored=True,
                                        hookCompleted=True,
                                        hookExitCode=20,
                                        error="Writer queue failed",
                                    )
                                )
                            )
                            result = cli(home, "shutdown")
                            self.assertEqual(
                                result.returncode, 10, result.stdout + result.stderr
                            )
                            if host:
                                self.assertEqual(host.wait(timeout=5), 0)
                        finally:
                            stop_owner()
                finally:
                    stop_owner()

    def test_repeated_stop_after_fault_stays_responsive_without_false_recovery(self):
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-fault-stop-"
        ) as temp:
            home = Path(temp)
            output = home / "sessions/failed"
            output.mkdir(parents=True)
            (home / "session.json").write_text(
                json.dumps(
                    dict(
                        id="failed",
                        outputDirectory=str(output),
                        state="faulted",
                        ownerPid=123,
                        endpoint="test",
                    )
                )
            )
            with managed_serve_host(
                EXE,
                ROOT,
                home,
                prepare_home=prepare_elevated_runtime_home,
            ):
                for _ in range(3):
                    for action in ("stop", "emergency-stop"):
                        result = cli(home, action)
                        self.assertEqual(result.returncode, 20)
                    result = cli(home, "request")
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(
                        json.loads(result.stdout)["sessionState"], "recovery-required"
                    )
                # Unproven stop must not be reported as successful merely to exit.
                self.assertNotEqual(
                    cli(home, "request", "--action", "exit").returncode, 0
                )
                (output / "endpoint.json").write_text(
                    json.dumps(dict(restored=True, hookCompleted=True, hookExitCode=0))
                )
                self.assertEqual(
                    cli(home, "request", "--action", "recover").returncode, 0
                )

    def test_idle_and_partial_http_connections_have_a_total_deadline(self):
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-http-timeout-"
        ) as temp:
            home = Path(temp)
            with managed_serve_host(
                EXE,
                ROOT,
                home,
                prepare_home=prepare_elevated_runtime_home,
            ) as (_, runtime):
                cases = [
                    b"",
                    b"GET / HTTP/1.1\r\nHost: localhost\r\n",
                    (
                        f"POST /api/backend/configure HTTP/1.1\r\nHost: 127.0.0.1:{runtime['port']}\r\nAuthorization: Bearer "
                        + runtime["token"]
                        + "\r\nContent-Length: 100\r\n\r\n{"
                    ).encode(),
                ]
                for payload in cases:
                    with socket.create_connection(
                        ("127.0.0.1", runtime["port"]), timeout=2
                    ) as idle:
                        if payload:
                            idle.sendall(payload)
                        time.sleep(0.1)
                        started = time.monotonic()
                        with urlopen(
                            runtime["url"] + "/api/backend/status", timeout=4
                        ) as reply:
                            self.assertEqual(json.load(reply)["sessionState"], "idle")
                        self.assertLess(time.monotonic() - started, 3.5)
                        for asset in (
                            "/",
                            "/configuration.html",
                            "/contracts/visualization/v0/schema.json",
                        ):
                            with self.assertRaises(HTTPError) as error:
                                urlopen(runtime["url"] + asset, timeout=2)
                            self.assertEqual(error.exception.code, 404)

    def test_concurrent_backend_requests_and_stalled_telemetry_do_not_block(self):
        with tempfile.TemporaryDirectory(
            dir=INSTALL_ROOT / "build", prefix="zig-backend-concurrency-"
        ) as temp:
            base = Path(temp)
            home = base / "home"
            (home / "sessions").mkdir(parents=True)
            script = base / "modules/zig-scheduler/Run-GameTelemetry.ps1"
            script.parent.mkdir(parents=True)
            script.write_text(
                r"""
param([string]$OutputDirectory,[string]$ReadyEvent)
$ErrorActionPreference='Stop'
$observed=Join-Path $OutputDirectory 'observed'
New-Item -ItemType Directory -Path $observed -Force | Out-Null
$event=[Threading.EventWaitHandle]::OpenExisting($ReadyEvent)
try {
    if(-not $event.Set()){throw 'Ready event failed'}
    while(-not(Test-Path -LiteralPath "$OutputDirectory.stop")){
        Start-Sleep -Milliseconds 25
    }
} finally {$event.Dispose()}
@{restored=$true;hookCompleted=$true;hookExitCode=0} | ConvertTo-Json | Set-Content -LiteralPath "$OutputDirectory/endpoint.json"
""",
                encoding="utf-8",
            )
            stage_trusted_install_subtree(base)
            probe_in_flight = threading.Event()
            release_probe = threading.Event()
            stop_mock = threading.Event()
            probe_requests = []
            with socket.socket() as stalled_telemetry:
                stalled_telemetry.bind(("127.0.0.1", 0))
                stalled_telemetry.listen(4)
                stalled_telemetry.settimeout(0.1)
                stalled_port = stalled_telemetry.getsockname()[1]

                def mock_telemetry():
                    while not stop_mock.is_set():
                        try:
                            conn, _ = stalled_telemetry.accept()
                        except socket.timeout:
                            continue
                        except OSError:
                            break
                        with conn:
                            conn.settimeout(1.0)
                            chunks = []
                            while b"\r\n\r\n" not in b"".join(chunks):
                                try:
                                    chunk = conn.recv(1024)
                                except OSError:
                                    break
                                if not chunk:
                                    break
                                chunks.append(chunk)
                            probe_requests.append(b"".join(chunks))
                            probe_in_flight.set()
                            release_probe.wait(timeout=2.0)

                mock_thread = threading.Thread(target=mock_telemetry, daemon=True)
                mock_thread.start()
                try:
                    with managed_serve_host(
                        EXE,
                        base,
                        home,
                        telemetry_port=stalled_port,
                        prepare_home=prepare_elevated_runtime_home,
                        pre_exit=lambda: cli(
                            home, "request", "--action", "stop-session"
                        ),
                        timeout_fallback="kill",
                    ) as (host, runtime):
                        try:
                            # 1. Idle controller with a deliberately incomplete held HTTP connection.
                            with socket.create_connection(
                                ("127.0.0.1", runtime["port"]), timeout=2
                            ) as held:
                                held.sendall(
                                    b"GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1\r\n"
                                )
                                time.sleep(0.05)
                                for _ in range(5):
                                    started = time.monotonic()
                                    with urlopen(
                                        runtime["url"] + "/api/backend/status",
                                        timeout=2,
                                    ) as reply:
                                        payload = json.load(reply)
                                    elapsed = time.monotonic() - started
                                    self.assertEqual(payload["sessionState"], "idle")
                                    self.assertEqual(
                                        payload["dataState"], "disconnected"
                                    )
                                    self.assertLess(
                                        elapsed,
                                        0.1,
                                        f"GET /api/backend/status took {elapsed * 1000:.1f} ms while another connection was held",
                                    )

                            # 2. Running controller with a telemetry probe actively stalled in flight.
                            start_req = Request(
                                runtime["url"] + "/api/backend/start-session",
                                data=json.dumps(
                                    dict(ownerPid=os.getpid(), endpoint="fixture")
                                ).encode(),
                                headers={"Authorization": "Bearer " + runtime["token"]},
                            )
                            with urlopen(start_req, timeout=10) as response:
                                json.load(response)

                            def session_state():
                                with urlopen(
                                    runtime["url"] + "/api/backend/status", timeout=2
                                ) as reply:
                                    return json.load(reply)["sessionState"]

                            wait_for(lambda: session_state() == "running", host)
                            self.assertTrue(
                                probe_in_flight.wait(timeout=5.0),
                                "TelemetryProbe did not send a probe while controller was running",
                            )
                            self.assertTrue(probe_requests)
                            expected_prefix = (
                                f"GET /v1/status HTTP/1.1\r\nHost: 127.0.0.1:{stalled_port}\r\n"
                            ).encode("ascii")
                            self.assertTrue(
                                probe_requests[0].startswith(expected_prefix),
                                probe_requests[0],
                            )
                            with socket.create_connection(
                                ("127.0.0.1", runtime["port"]), timeout=2
                            ) as held:
                                held.sendall(
                                    b"GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1\r\n"
                                )
                                time.sleep(0.02)
                                for _ in range(5):
                                    started = time.monotonic()
                                    with urlopen(
                                        runtime["url"] + "/api/backend/status",
                                        timeout=2,
                                    ) as reply:
                                        payload = json.load(reply)
                                    elapsed = time.monotonic() - started
                                    self.assertEqual(payload["sessionState"], "running")
                                    self.assertEqual(
                                        payload["dataState"], "waiting-or-stale"
                                    )
                                    self.assertLess(
                                        elapsed,
                                        0.1,
                                        f"GET /api/backend/status took {elapsed * 1000:.1f} ms while telemetry probe was stalled in flight",
                                    )
                            release_probe.set()
                            stop_mock.set()
                            stop_result = cli(
                                home, "request", "--action", "stop-session"
                            )
                            self.assertEqual(
                                stop_result.returncode, 0, stop_result.stderr
                            )
                            wait_for(lambda: session_state() == "stopped", host)
                            exit_result = cli(home, "request", "--action", "exit")
                            self.assertEqual(
                                exit_result.returncode, 0, exit_result.stderr
                            )
                            self.assertEqual(host.wait(timeout=5), 0)
                        finally:
                            release_probe.set()
                            stop_mock.set()
                finally:
                    release_probe.set()
                    stop_mock.set()
                    mock_thread.join(timeout=3.0)

    def test_backend_status_enforces_loopback_host_and_fetch_headers(self):
        def send_raw(port, raw_request):
            with socket.create_connection(("127.0.0.1", port), timeout=2) as sock:
                sock.sendall(raw_request.encode("ascii"))
                chunks = []
                while True:
                    chunk = sock.recv(4096)
                    if not chunk:
                        break
                    chunks.append(chunk)
            status_line = b"".join(chunks).split(b"\r\n", 1)[0].decode("iso-8859-1")
            return int(status_line.split(" ", 2)[1])

        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-http-host-"
        ) as temp:
            home = Path(temp)
            with managed_serve_host(
                EXE,
                ROOT,
                home,
                prepare_home=prepare_elevated_runtime_home,
            ) as (_, runtime):
                port = runtime["port"]
                self.assertEqual(
                    send_raw(
                        port,
                        f"GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
                    ),
                    200,
                )
                for bad_req in (
                    f"GET /api/backend/status HTTP/1.1\r\nHost: rebind.example:{port}\r\nConnection: close\r\n\r\n",
                    "GET /api/backend/status HTTP/1.1\r\nConnection: close\r\n\r\n",
                    f"GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nConnection: close\r\n\r\n",
                    f"GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nSec-Fetch-Site: cross-site\r\nConnection: close\r\n\r\n",
                ):
                    self.assertEqual(send_raw(port, bad_req), 403)
                self.assertEqual(
                    send_raw(
                        port,
                        f"GET /api/backend/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
                    ),
                    400,
                )

    def test_control_client_times_out_when_server_never_replies(self):
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-client-timeout-"
        ) as temp:
            with socket.socket() as listener:
                listener.bind(("127.0.0.1", 0))
                listener.listen(1)
                home = Path(temp)
                (home / "runtime.json").write_text(
                    json.dumps(
                        dict(
                            scheduler="zig",
                            port=listener.getsockname()[1],
                            token="test",
                        )
                    )
                )
                started = time.monotonic()
                reply = cli(home, "request", timeout=5)
                self.assertEqual(reply.returncode, 20)
                self.assertIn("SocketTimeout", reply.stderr)
                self.assertLess(time.monotonic() - started, 3.5)

    def test_default_configuration_migration_preserves_rules_and_snapshots(self):
        import configparser

        with tempfile.TemporaryDirectory(
            dir=INSTALL_ROOT / "build", prefix="zig-default-"
        ) as temp:
            fixture = Path(temp)
            ini = fixture / "fsa.ini"
            configure = fixture / "modules/fsa-integration/Configure-Scheduler.ps1"
            configure.parent.mkdir(parents=True)
            configure.write_bytes(
                (ROOT / "modules/fsa-integration/Configure-Scheduler.ps1").read_bytes()
            )
            path_guard = fixture / "tools/Merula-PathGuard.ps1"
            path_guard.parent.mkdir(parents=True)
            path_guard.write_bytes((ROOT / "tools/Merula-PathGuard.ps1").read_bytes())
            default_executable = fixture / "build/nsp-product/merula-scheduler.exe"
            default_executable.parent.mkdir(parents=True)
            default_executable.touch()
            stage_trusted_install_subtree(fixture)
            original = (
                "[Manager]\nLanguage=zh\n[Rule:Keep]\nEnabled=1\nProfile=7.1\n[NSP]\nPython="
                + sys.executable
                + "\nControlScript=legacy.py\n[Snapshot:Keep]\nData=untouched\n"
            )
            ini.write_text(original, encoding="utf-16")
            command = [
                "powershell.exe",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                str(configure),
                "-Configuration",
                str(ini),
            ]
            for mode in ("Zig", "Zig"):
                result = subprocess.run(
                    command + ["-Scheduler", mode],
                    capture_output=True,
                    timeout=15,
                    **FLAGS,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                config = configparser.ConfigParser(interpolation=None)
                config.read(ini, encoding="utf-16")
                self.assertEqual(config["NSP"]["Scheduler"], mode)
                self.assertEqual(
                    Path(config["NSP"]["ControlExecutable"]), default_executable
                )
                self.assertEqual(config["NSP"]["Python"], sys.executable)
                self.assertNotIn("ControlScript", config["NSP"])
                self.assertEqual(config["Rule:Keep"]["Enabled"], "1")
                self.assertEqual(config["Manager"]["Language"], "zh")
                self.assertEqual(config["Snapshot:Keep"]["Data"], "untouched")
            # The fixture scheduler is empty. Configuration must not execute it.
            playback = fixture / "headphone [3OA].json"
            profile = {
                "renderer": "binaural",
                "outputBackend": "wasapi",
                "wasapi": {
                    "mode": "shared",
                    "endpointId": "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}",
                },
                "binaural": {"mode": "hybrid", "decoder": "bimagls", "hoaOrder": 3},
            }
            playback.write_text(json.dumps(profile), encoding="utf-8-sig")
            saved = subprocess.run(
                command + ["-PlaybackConfig", str(playback)],
                capture_output=True,
                timeout=15,
                **FLAGS,
            )
            self.assertEqual(saved.returncode, 0, saved.stderr)
            config.read(ini, encoding="utf-16")
            self.assertEqual(Path(config["NSP"]["PlaybackConfig"]), playback)
            self.assertEqual(config["Snapshot:Keep"]["Data"], "untouched")
            preserved = ini.read_bytes()
            invalid = fixture / "invalid.json"
            invalid.write_text(json.dumps(dict(profile, mode="olr")), encoding="utf-8")
            rejected = subprocess.run(
                command + ["-PlaybackConfig", str(invalid)],
                capture_output=True,
                timeout=15,
                **FLAGS,
            )
            self.assertNotEqual(rejected.returncode, 0)
            self.assertIn(b"Invalid playback renderer mode", rejected.stderr)
            self.assertEqual(ini.read_bytes(), preserved)
            unchanged = ini.read_bytes()
            for bad_exe in (
                r"\\attacker\share\merula-scheduler.exe",
                r"C:\Program Files\Merula\..\evil\merula-scheduler.exe",
                r"merula-scheduler.exe",
            ):
                rejected_exe = subprocess.run(
                    command + ["-ControlExecutable", bad_exe],
                    capture_output=True,
                    timeout=15,
                    **FLAGS,
                )
                self.assertNotEqual(rejected_exe.returncode, 0)
                self.assertEqual(ini.read_bytes(), unchanged)
            retired = subprocess.run(
                command + ["-Scheduler", "Python"],
                capture_output=True,
                timeout=15,
                **FLAGS,
            )
            self.assertNotEqual(retired.returncode, 0)
            self.assertEqual(ini.read_bytes(), unchanged)
            output = Path(temp) / "must-not-start"
            result = subprocess.run(
                [
                    "powershell.exe",
                    "-NoProfile",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                    str(ROOT / "modules/zig-scheduler/Run-GameTelemetry.ps1"),
                    "-OutputDirectory",
                    str(output),
                    "-SchedulerExecutable",
                    str(Path(temp) / "missing.exe"),
                ],
                capture_output=True,
                timeout=15,
                **FLAGS,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"Python fallback is disabled", result.stderr)
            self.assertFalse(output.exists())

    def test_recovery_requires_clean_endpoint_report(self):
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-recovery-"
        ) as temp:
            home = Path(temp)
            output = home / "sessions/old"
            output.mkdir(parents=True)
            (home / "session.json").write_text(
                json.dumps(
                    dict(
                        id="old",
                        outputDirectory=str(output),
                        state="running",
                        ownerPid=123,
                        endpoint="test",
                    )
                )
            )
            with managed_serve_host(
                EXE,
                ROOT,
                home,
                prepare_home=prepare_elevated_runtime_home,
            ):
                result = cli(home, "request")
                self.assertEqual(
                    json.loads(result.stdout)["sessionState"], "recovery-required"
                )
                result = cli(home, "request", "--action", "recover")
                self.assertNotEqual(result.returncode, 0)
                result = cli(
                    home,
                    "request",
                    "--action",
                    "start-session",
                    "--json",
                    '{"ownerPid":123,"endpoint":"test"}',
                )
                self.assertNotEqual(result.returncode, 0)
                (output / "endpoint.json").write_text(
                    json.dumps(dict(restored=True, hookCompleted=True, hookExitCode=0))
                )
                result = cli(home, "request", "--action", "recover")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(result.stdout)["sessionState"], "stopped")

    def test_fsa_native_adapter_and_correlated_marker(self):
        adapter = Path(
            os.environ.get(
                "NSP_FSA_TEST_EXE", ROOT / "build/fsa-integration/bin/nsp-ui-test.exe"
            )
        )
        self.assertTrue(adapter.exists(), "Build FSA UI test first")
        with tempfile.TemporaryDirectory(dir=ROOT / "build", prefix="zig-fsa-") as temp:
            ini = Path(temp) / "fsa.ini"
            ini.write_text(
                "[NSP]\nControlExecutable=" + str(EXE) + "\n", encoding="utf-16"
            )
            env = dict(os.environ, LOCALAPPDATA=temp, PROGRAMDATA=temp)
            result = subprocess.run(
                [str(adapter), str(ini)],
                env=env,
                capture_output=True,
                text=True,
                timeout=15,
                **FLAGS,
            )
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            if is_windows_elevated():
                marker = Path(temp) / "Merula/Runtime/hook-status.json"
                self.assertEqual(json.loads(marker.read_text())["scheduler"], "zig")
                self.assertFalse((Path(temp) / "Merula/hook-status.json").exists())
            else:
                marker = Path(temp) / "Merula/hook-status.json"
                self.assertEqual(json.loads(marker.read_text())["scheduler"], "zig")
                self.assertFalse(
                    (Path(temp) / "Merula/Runtime/hook-status.json").exists()
                )

    def test_control_http_persistence_auth_and_single_owner(self):
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-control-"
        ) as temp:
            home = Path(temp)
            with managed_serve_host(
                EXE,
                ROOT,
                home,
                prepare_home=prepare_elevated_runtime_home,
            ) as (host, runtime):
                url = runtime["url"]
                # The dedicated web host owns the frontend. The control port
                # serves status and authenticated commands.
                with self.assertRaises(HTTPError) as missing:
                    urlopen(url + "/")
                with missing.exception as response:
                    self.assertEqual(response.code, 404)
                with urlopen(url + "/api/backend/status") as response:
                    self.assertEqual(json.load(response)["pid"], host.pid)
                result = cli(home, "request")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(result.stdout)["sessionState"], "idle")
                duplicate = cli(home, "serve", "--port", "0")
                self.assertNotEqual(duplicate.returncode, 0)
                self.assertEqual(
                    json.loads((home / "runtime.json").read_text())["pid"], host.pid
                )
                for action in ("status", "stop", "emergency-stop"):
                    result = cli(home, action, "--request-id", "isolated-test")
                    self.assertEqual(result.returncode, 10, result.stderr)
                    self.assertIn(
                        "RequestId=isolated-test",
                        (home / "hook-status.ini").read_text(),
                    )
                for headers in (
                    {},
                    {
                        "Authorization": "Bearer " + runtime["token"],
                        "Origin": "http://evil.invalid",
                    },
                ):
                    with self.assertRaises(HTTPError) as error:
                        urlopen(
                            Request(
                                url + "/api/backend/exit", data=b"{}", headers=headers
                            )
                        )
                    self.assertEqual(error.exception.code, 403)
                result = cli(
                    home,
                    "request",
                    "--action",
                    "configure",
                    "--json",
                    '{"fullTiming":true}',
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                result = cli(home, "request", "--action", "exit")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(host.wait(timeout=5), 0)
                self.assertFalse((home / "runtime.json").exists())
                self.assertTrue(
                    json.loads((home / "config.json").read_text())["fullTiming"]
                )

    def test_client_control_contract_without_dotnet(self):
        with tempfile.TemporaryDirectory(
            dir=INSTALL_ROOT / "build", prefix="zig-client-control-"
        ) as temp:
            root = Path(temp)
            home = root / "home"
            script = root / "modules/zig-scheduler/Run-GameTelemetry.ps1"
            script.parent.mkdir(parents=True)
            script.write_text(
                r"""
param([string]$OutputDirectory,[string]$SpatialFormat,[string]$PlaybackConfig,[string]$ReadyEvent)
$ErrorActionPreference='Stop'
New-Item -ItemType Directory -Path "$OutputDirectory/observed" -Force | Out-Null
if($PlaybackConfig){Copy-Item -LiteralPath $PlaybackConfig "$OutputDirectory/forwarded.json"}
$SpatialFormat | Set-Content -LiteralPath "$OutputDirectory/frontend.txt" -Encoding ascii
$event=[Threading.EventWaitHandle]::OpenExisting($ReadyEvent)
try {if(-not $event.Set()){throw 'Ready event failed'}} finally {$event.Dispose()}
$fault=Join-Path $PSScriptRoot '../../fault.txt'
$restored=$true
if(Test-Path -LiteralPath $fault){
    $restored=(Get-Content -Raw -LiteralPath $fault).Trim() -eq 'clean'
}else{
    $deadline=[DateTime]::UtcNow.AddSeconds(40)
    while(!(Test-Path -LiteralPath "$OutputDirectory.stop")){
        if([DateTime]::UtcNow -gt $deadline){throw 'Fixture stop timeout'}
        Start-Sleep -Milliseconds 30
    }
}
$evidence=@{restored=$restored;hookCompleted=$true;hookExitCode=0}
if(Test-Path -LiteralPath $fault){$evidence.error='owned fixture failure'}
$evidence | ConvertTo-Json -Compress | Set-Content -LiteralPath "$OutputDirectory/endpoint.json"
if(Test-Path -LiteralPath $fault){exit 2}
""",
                encoding="utf-8",
            )
            stage_trusted_install_subtree(root)

            def cleanup_before_exit():
                cli(home, "request", "--action", "stop-session")
                cli(home, "request", "--action", "recover")

            with managed_serve_host(
                EXE,
                root,
                home,
                telemetry_port=free_port(),
                prepare_home=prepare_elevated_runtime_home,
                pre_exit=cleanup_before_exit,
                timeout_fallback="kill",
            ) as (backend, runtime):

                def request(action, body=None):
                    headers = (
                        {}
                        if body is None
                        else {"Authorization": "Bearer " + runtime["token"]}
                    )
                    data = None if body is None else json.dumps(body).encode()
                    with urlopen(
                        Request(
                            runtime["url"] + "/api/backend/" + action,
                            data=data,
                            headers=headers,
                        ),
                        timeout=8,
                    ) as response:
                        return json.load(response)

                def expect_state(state):
                    result = request("status")
                    return result if result["sessionState"] == state else None

                def conflict(action, body, reason):
                    with self.assertRaises(HTTPError) as err:
                        request(action, body)
                    with err.exception as response:
                        self.assertEqual(response.code, 409)
                        self.assertIn(reason.encode(), response.read())

                def assert_session(result, owner, session_id):
                    self.assertIsNotNone(result)
                    self.assertEqual(result["pid"], backend.pid)
                    self.assertEqual(
                        (result["session"]["ownerPid"], result["session"]["id"]),
                        (owner, session_id),
                    )

                owner = os.getpid()
                observed = request("status")
                self.assertEqual(runtime["scheduler"], "zig")
                self.assertEqual(runtime["pid"], backend.pid)
                self.assertEqual(observed["pid"], backend.pid)
                self.assertEqual(Path(observed["root"]).resolve(), root.resolve())
                self.assertTrue(observed["capabilities"]["desktopPlayback"])
                self.assertTrue(observed["capabilities"]["guardedStop"])
                original = dict(
                    bridgeDll=str(root / "bridge.dll"),
                    rendererDll=str(root / "lira.dll"),
                    asioDll=str(root / "asio.dll"),
                    driver="asio:test",
                    sourceStream=2,
                    channelOrder="dvs-speakers",
                    sampleRate=48000,
                    bufferFrames=128,
                    master=0.25,
                    outputProcessing=dict(
                        bypass=True,
                        trim=[0.5] + [1.0] * 11,
                        delayFrames=[0, 7] + [0] * 10,
                        limiter=dict(
                            enabled=True, ceiling=0.8, releaseMs=25, lookaheadFrames=13
                        ),
                    ),
                    routing=dict(physicalChannels=list(range(11, -1, -1))),
                    clockSync=False,
                    prebufferFrames=960,
                    startupTimeoutMs=8000,
                    rebufferTimeoutMs=1500,
                    maxRebuffers=2,
                    drainTimeoutMs=6000,
                )

                def missing_script_leaves_session_unchanged(expected_state, start):
                    record = home / "session.json"
                    prior = record.read_bytes() if record.exists() else None
                    staged = sorted((home / "sessions").glob("*"))
                    held = script.with_suffix(".unavailable")
                    script.rename(held)
                    try:
                        for _ in range(2):
                            conflict("start-session", start, "SessionScriptUnavailable")
                            current = expect_state(expected_state)
                            self.assertIsNotNone(current)
                            self.assertIsNone(current["fault"])
                            self.assertEqual(
                                record.read_bytes() if record.exists() else None, prior
                            )
                            self.assertEqual(
                                sorted((home / "sessions").glob("*")), staged
                            )
                    finally:
                        held.rename(script)

                # Simulate an incomplete release, then repair it without restarting
                # the controller. No launch intent or pending profile may survive.
                missing_script_leaves_session_unchanged(
                    "idle",
                    dict(
                        ownerPid=owner, endpoint="fixture-endpoint", playback=original
                    ),
                )
                for frontend, renderer in (
                    ("DolbyAtmosForHomeTheater", "roar"),
                    ("DTSXForHomeTheater", "lira"),
                    ("WindowsSonic", "binaural"),
                ):
                    with self.subTest(frontend=frontend):
                        profile = dict(original, renderer=renderer)
                        if renderer == "roar":
                            profile.update(
                                mode="olr",
                                positionMapping=dict(mode="scaled", reference=2),
                            )
                        elif renderer == "binaural":
                            profile.update(
                                sampleRate=96000,
                                channelOrder="olr",
                                routing={"physicalChannels": [3, 4]},
                                outputProcessing={"trim": [0.5, 1.0]},
                                binaural={"decoder": "magls-pc", "nearFieldDvf": False},
                            )
                        start = dict(
                            ownerPid=owner,
                            endpoint="fixture-endpoint",
                            spatialFormat=frontend,
                            playback=profile,
                        )
                        session = request("start-session", start)["session"]
                        identity = dict(ownerPid=owner, sessionId=session["id"])
                        running = wait_for(lambda: expect_state("running"), backend)
                        assert_session(running, owner, session["id"])
                        output = Path(session["outputDirectory"])
                        forwarded_path = output / "forwarded.json"
                        original_forwarded = forwarded_path.read_bytes()
                        forwarded = json.loads(original_forwarded.decode("utf-8-sig"))
                        for config in (running["session"]["playback"], forwarded):
                            for field, expected in profile.items():
                                if field in ("outputProcessing", "routing", "binaural"):
                                    for key, value in expected.items():
                                        self.assertEqual(config[field][key], value, key)
                                else:
                                    self.assertEqual(config[field], expected, field)
                            self.assertEqual(config.get("mode"), profile.get("mode"))
                        if renderer == "binaural":
                            self.assertEqual(
                                running["session"]["sourceSampleRate"], 48000
                            )
                            self.assertEqual(
                                running["session"]["requestedDeviceSampleRate"], 96000
                            )
                            self.assertIsNone(running["session"]["deviceSampleRate"])
                            # The fixture never opens a device. Simulate the report
                            # after the driver reopens at a different supported rate.
                            report = output / "observed" / "asio-output.json"
                            report.write_text(
                                json.dumps(
                                    dict(
                                        outputBackend="asio",
                                        state="playing",
                                        configuredDeviceSampleRate=96000.0,
                                        sourceSampleRate=48000,
                                        deviceSampleRate=44100.0,
                                        deviceBufferFrames=441,
                                        rendererDelayFrames=48,
                                        resamplerLookaheadSourceFrames=144,
                                        # Never trust durations calculated against
                                        # a previous device clock.
                                        rendererDelayMs=0.5,
                                        resamplerLookaheadMs=1.5,
                                    )
                                ),
                                encoding="utf-8",
                            )
                            refreshed = request("status")["session"]
                            self.assertEqual(refreshed["deviceSampleRate"], 44100)
                            self.assertIs(refreshed["deviceRateMismatch"], True)
                            self.assertEqual(refreshed["deviceBufferMs"], 10)
                            self.assertEqual(refreshed["rendererDelayFrames"], 48)
                            self.assertEqual(refreshed["rendererDelayMs"], 1)
                            self.assertEqual(
                                refreshed["resamplerLookaheadSourceFrames"], 144
                            )
                            self.assertEqual(refreshed["resamplerLookaheadMs"], 3)
                            self.assertEqual(refreshed["playback"]["sampleRate"], 96000)
                            old = time.time() - 10
                            os.utime(report, (old, old))
                            stale = request("status")["session"]
                            for key in (
                                "deviceSampleRate",
                                "rendererDelayFrames",
                                "rendererDelayMs",
                                "resamplerLookaheadSourceFrames",
                                "resamplerLookaheadMs",
                            ):
                                self.assertIsNone(stale[key], key)
                        self.assertEqual(
                            (output / "frontend.txt").read_text().strip(), frontend
                        )
                        assert_session(
                            request("start-session", start), owner, session["id"]
                        )
                        conflict(
                            "start-session",
                            dict(start, ownerPid=backend.pid),
                            "OwnerConflict",
                        )
                        conflict(
                            "start-session",
                            dict(start, playback=dict(profile, master=0.5)),
                            "ActivePlaybackConfiguration",
                        )
                        conflict(
                            "stop-session",
                            dict(identity, ownerPid=backend.pid),
                            "OwnerConflict",
                        )
                        conflict(
                            "stop-session",
                            dict(identity, sessionId="stale"),
                            "OwnerConflict",
                        )
                        assert_session(expect_state("running"), owner, session["id"])
                        self.assertFalse(Path(str(output) + ".stop").exists())
                        self.assertEqual(
                            forwarded_path.read_bytes(), original_forwarded
                        )
                        self.assertEqual(
                            request("status")["session"]["playback"],
                            running["session"]["playback"],
                        )
                        request("stop-session", identity)
                        assert_session(
                            wait_for(lambda: expect_state("stopped"), backend),
                            owner,
                            session["id"],
                        )

                fault = root / "fault.txt"
                for evidence in ("unproven", "clean"):
                    with self.subTest(evidence=evidence):
                        fault.write_text(evidence, encoding="ascii")
                        session = request(
                            "start-session",
                            dict(ownerPid=owner, endpoint="fixture-endpoint"),
                        )["session"]
                        failed = wait_for(lambda: expect_state("faulted"), backend)
                        identity = dict(ownerPid=owner, sessionId=session["id"])
                        assert_session(failed, owner, session["id"])
                        conflict(
                            "recover",
                            dict(identity, ownerPid=backend.pid),
                            "OwnerConflict",
                        )
                        conflict(
                            "recover",
                            dict(identity, sessionId="stale"),
                            "OwnerConflict",
                        )
                        assert_session(expect_state("faulted"), owner, session["id"])
                        if evidence == "unproven":
                            conflict("recover", identity, "StopEvidenceRequired")
                            assert_session(
                                expect_state("faulted"), owner, session["id"]
                            )
                            (
                                Path(session["outputDirectory"]) / "endpoint.json"
                            ).write_text(
                                json.dumps(
                                    dict(
                                        restored=True,
                                        hookCompleted=True,
                                        hookExitCode=0,
                                    )
                                )
                            )
                        assert_session(
                            request("recover", identity), owner, session["id"]
                        )
                        assert_session(expect_state("stopped"), owner, session["id"])
                fault.unlink()

                legacy = request(
                    "start-session",
                    dict(
                        ownerPid=owner,
                        endpoint="fixture-endpoint",
                        spatialFormat="DolbyAtmosForHomeTheater",
                    ),
                )["session"]
                self.assertIsNone(legacy["playback"])
                assert_session(
                    wait_for(lambda: expect_state("running"), backend),
                    owner,
                    legacy["id"],
                )
                request("stop-session", {})
                assert_session(
                    wait_for(lambda: expect_state("stopped"), backend),
                    owner,
                    legacy["id"],
                )
                missing_script_leaves_session_unchanged(
                    "stopped", dict(ownerPid=owner, endpoint="fixture-endpoint")
                )
                for body in (
                    dict(spatialFormat="unsupported"),
                    dict(playback=dict(original, renderer="unknown")),
                ):
                    with self.assertRaises(HTTPError) as error:
                        request(
                            "start-session",
                            dict(ownerPid=owner, endpoint="fixture-endpoint", **body),
                        )
                    error.exception.close()
                    assert_session(expect_state("stopped"), owner, legacy["id"])
                request("exit", {})
                self.assertEqual(backend.wait(timeout=8), 0)

    def test_native_fixture_audio_telemetry_and_clean_stop(self):
        self.fixture(False)

    def test_live_telemetry_with_no_recording_files(self):
        self.fixture(False, False, False)

    def test_telemetry_archival_without_pcm_recording(self):
        self.fixture(False, False, True)

    def test_pcm_recording_without_telemetry_archival(self):
        self.fixture(False, True, False)

    def test_full_timing_native_fixture(self):
        self.fixture(True)

    def write_missing_live_export_bridge(self, target_dir):
        # Keep the missing-export negative case independent of stale build
        # directories: telemetry-objects may legitimately hold today's DLL.
        # Change only this copied fixture's export name; it is never invoked.
        export = b"nsp_pipeline_create_live\0"
        bridge_bytes = bytearray(BRIDGE.read_bytes())
        pe = struct.unpack_from("<I", bridge_bytes, 0x3C)[0]
        self.assertEqual(bridge_bytes[pe : pe + 4], b"PE\0\0")
        section_count = struct.unpack_from("<H", bridge_bytes, pe + 6)[0]
        optional_size = struct.unpack_from("<H", bridge_bytes, pe + 20)[0]
        optional = pe + 24
        self.assertEqual(struct.unpack_from("<H", bridge_bytes, optional)[0], 0x20B)
        sections = optional + optional_size

        def file_offset(rva):
            for index in range(section_count):
                size, address, raw_size, raw_offset = struct.unpack_from(
                    "<IIII", bridge_bytes, sections + index * 40 + 8
                )
                if address <= rva < address + max(size, raw_size):
                    return raw_offset + rva - address
            self.fail(f"Unmapped PE RVA {rva}")

        table = file_offset(struct.unpack_from("<I", bridge_bytes, optional + 112)[0])
        name_count = struct.unpack_from("<I", bridge_bytes, table + 24)[0]
        names = file_offset(struct.unpack_from("<I", bridge_bytes, table + 32)[0])
        matches = []
        for index in range(name_count):
            offset = file_offset(
                struct.unpack_from("<I", bridge_bytes, names + index * 4)[0]
            )
            if bridge_bytes[offset : offset + len(export)] == export:
                matches.append(offset)
        self.assertEqual(len(matches), 1, "Expected one PE export name")
        # Preserve the PE export table's lexical order for other lookups.
        bridge_bytes[matches[0] + len(export) - 2] = ord("f")
        legacy_bridge = target_dir / "missing-live-export.dll"
        legacy_bridge.write_bytes(bridge_bytes)
        for dependency in BRIDGE.parent.glob("*.dll"):
            if dependency != BRIDGE:
                shutil.copy2(dependency, target_dir / dependency.name)
        return legacy_bridge

    def test_default_live_bridge_reaches_telemetry_and_missing_export_is_reported(self):
        # Native fixture target only. Occupy telemetry so a compatible default
        # must pass bridge creation but cannot activate Hook/capture.
        with tempfile.TemporaryDirectory(
            dir=INSTALL_ROOT / "build", prefix="zig-default-bridge-"
        ) as temp:
            base = Path(temp)
            sample = base / "sample.bin"
            sample.write_bytes(bytes(140 * (32 + 1920)))
            legacy_bridge = self.write_missing_live_export_bridge(base)
            # Python 3.13+ TemporaryDirectory passes mode 0o700 on Windows, which
            # creates a protected DACL granting full access to OWNER RIGHTS/user SID
            # instead of inheriting INSTALL_ROOT's install-layout ACL. Align the
            # staged fixture subtree with the same owner + inheritance reset used by
            # Invoke-InstallLayoutStage.ps1 for the normal bridge library.
            stage_trusted_install_subtree(base)
            source = subprocess.Popen(
                [
                    str(ROOT / "build/native-hook-managed-v2/nsp_fixture_host.exe"),
                    str(ROOT / "build/capture-fixture/nsp_fixture.dll"),
                    str(sample),
                    "1",
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                **FLAGS,
            )
            try:
                self.assertEqual(source.stdout.readline().strip(), "ready")
                with socket.socket() as occupied:
                    occupied.bind(("127.0.0.1", 0))
                    occupied.listen()
                    for old in (False, True):
                        output = base / ("old" if old else "default")
                        args = [
                            str(EXE),
                            "host",
                            "--root",
                            str(INSTALL_ROOT),
                            "--out",
                            str(output),
                            "--pid",
                            str(source.pid),
                            "--owner-pid",
                            str(os.getpid()),
                            "--stop-file",
                            str(base / "stop"),
                            "--fixture",
                            "--python",
                            sys.executable,
                            "--telemetry-port",
                            str(occupied.getsockname()[1]),
                        ]
                        if old:
                            args += ["--render-bridge-dll", str(legacy_bridge)]
                        result = subprocess.run(
                            args, capture_output=True, text=True, timeout=20, **FLAGS
                        )
                        self.assertEqual(result.returncode, 20, result.stderr)
                        if old:
                            self.assertIn("nsp_pipeline_create_live", result.stderr)
                            self.assertIn("missing-live-export.dll", result.stderr)
                            self.assertNotIn("UntrustedModuleAcl", result.stderr)
                        else:
                            self.assertIn("TelemetryStart", result.stderr)
                            self.assertNotIn("MissingNativeExport", result.stderr)
                            self.assertNotIn("UntrustedModuleAcl", result.stderr)
                        self.assertFalse((output / "hook-session.json").exists())
                        self.assertFalse((output / "ready.txt").exists())
            finally:
                source.stdin.write("quit\n")
                source.stdin.flush()
                source.wait(timeout=5)
                source.stdin.close()
                source.stdout.close()
                source.stderr.close()

    def test_untrusted_bridge_directory_acl_rejected_before_load(self):
        if not is_windows_elevated():
            self.skipTest("Elevated Windows token required to enforce module ACL guard")
        with tempfile.TemporaryDirectory(
            dir=INSTALL_ROOT / "build", prefix="zig-untrusted-bridge-"
        ) as temp:
            base = Path(temp)
            sample = base / "sample.bin"
            sample.write_bytes(bytes(140 * (32 + 1920)))
            legacy_bridge = self.write_missing_live_export_bridge(base)
            # Start from an admin-owned subtree and explicitly add a non-admin write
            # ACE (BUILTIN\Users Modify) so the rejection is guaranteed to be
            # UntrustedModuleAcl before LoadLibraryExW / export lookup.
            stage_trusted_install_subtree(base)
            run_icacls(str(base), "/grant", "*S-1-5-32-545:(OI)(CI)M", "/Q")
            source = subprocess.Popen(
                [
                    str(ROOT / "build/native-hook-managed-v2/nsp_fixture_host.exe"),
                    str(ROOT / "build/capture-fixture/nsp_fixture.dll"),
                    str(sample),
                    "1",
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                **FLAGS,
            )
            try:
                self.assertEqual(source.stdout.readline().strip(), "ready")
                with socket.socket() as occupied:
                    occupied.bind(("127.0.0.1", 0))
                    occupied.listen()
                    output = base / "rejected"
                    result = subprocess.run(
                        [
                            str(EXE),
                            "host",
                            "--root",
                            str(INSTALL_ROOT),
                            "--out",
                            str(output),
                            "--pid",
                            str(source.pid),
                            "--owner-pid",
                            str(os.getpid()),
                            "--stop-file",
                            str(base / "stop"),
                            "--fixture",
                            "--python",
                            sys.executable,
                            "--telemetry-port",
                            str(occupied.getsockname()[1]),
                            "--render-bridge-dll",
                            str(legacy_bridge),
                        ],
                        capture_output=True,
                        text=True,
                        timeout=20,
                        **FLAGS,
                    )
                    self.assertEqual(result.returncode, 20, result.stderr)
                    self.assertIn("UntrustedModuleAcl", result.stderr)
                    self.assertNotIn("nsp_pipeline_create_live", result.stderr)
                    self.assertNotIn("MissingNativeExport", result.stderr)
                    self.assertNotIn("TelemetryStart", result.stderr)
                    self.assertFalse((output / "hook-session.json").exists())
                    self.assertFalse((output / "ready.txt").exists())
            finally:
                source.stdin.write("quit\n")
                source.stdin.flush()
                source.wait(timeout=5)
                source.stdin.close()
                source.stdout.close()
                source.stderr.close()

    def test_unmarked_failed_start_cannot_release_live_host_or_unrestored_endpoint(
        self,
    ):
        dead = subprocess.Popen([sys.executable, "-c", "pass"], **FLAGS)
        dead.wait(timeout=5)
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-unmarked-stop-"
        ) as temp:
            home = Path(temp)
            output = home / "sessions/fault"
            output.mkdir(parents=True)
            (home / "session.json").write_text(
                json.dumps(
                    dict(
                        id="fault",
                        outputDirectory=str(output),
                        state="faulted",
                        ownerPid=123,
                        endpoint="fixture",
                        orchestratorPid=dead.pid,
                    )
                )
            )
            for restored, host_pid in [(False, dead.pid), (True, os.getpid())]:
                (output / "endpoint.json").write_text(
                    json.dumps(
                        dict(
                            restored=restored,
                            hostPid=host_pid,
                            hookCompleted=True,
                            hookExitCode=20,
                        )
                    )
                )
                self.assertEqual(cli(home, "status").returncode, 20)
                self.assertEqual(cli(home, "emergency-stop").returncode, 20)
                self.assertFalse((output / "startup-recovery.json").exists())

    def test_telemetry_start_failure_prevents_hook_activation(self):
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-start-failure-"
        ) as temp:
            base = Path(temp)
            sample = base / "sample.bin"
            sample.write_bytes(bytes(140 * (32 + 1920)))
            source = subprocess.Popen(
                [
                    str(ROOT / "build/native-hook-managed-v2/nsp_fixture_host.exe"),
                    str(ROOT / "build/capture-fixture/nsp_fixture.dll"),
                    str(sample),
                    "1",
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                **FLAGS,
            )
            try:
                self.assertEqual(source.stdout.readline().strip(), "ready")
                with socket.socket() as occupied:
                    occupied.bind(("127.0.0.1", 0))
                    occupied.listen()
                    output = base / "observed"
                    result = subprocess.run(
                        [
                            str(EXE),
                            "host",
                            "--root",
                            str(INSTALL_ROOT),
                            "--out",
                            str(output),
                            "--pid",
                            str(source.pid),
                            "--owner-pid",
                            str(os.getpid()),
                            "--stop-file",
                            str(base / "stop"),
                            "--fixture",
                            "--python",
                            sys.executable,
                            "--telemetry-port",
                            str(occupied.getsockname()[1]),
                            "--render-bridge-dll",
                            str(BRIDGE),
                            "--position-mode",
                            "direction",
                        ],
                        capture_output=True,
                        text=True,
                        timeout=15,
                        **FLAGS,
                    )
                self.assertEqual(result.returncode, 20)
                self.assertIn("TelemetryStart", result.stderr)
                self.assertFalse((output / "hook-session.json").exists())
                self.assertFalse((output / "ready.txt").exists())
            finally:
                source.stdin.write("quit\n")
                source.stdin.flush()
                source.wait(timeout=5)
                source.stdin.close()
                source.stdout.close()
                source.stderr.close()

    def fixture(self, full_timing, record_pcm=True, archive_telemetry=True):
        # This DLL and executable are our owned synthetic target, not audiodg.
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-fixture-"
        ) as temp:
            base = Path(temp)
            sample = base / "sample.bin"
            props = b"".join(
                struct.pack(
                    "<4I4f",
                    i + 1,
                    480,
                    1 if i < 128 else 2 << (i - 128),
                    4,
                    1.0 + i * 0.01,
                    0.0,
                    -1.0,
                    1.0,
                )
                for i in range(140)
            )
            sample.write_bytes(props + struct.pack("<67200f", *([0.001] * 67200)))
            source = subprocess.Popen(
                [
                    str(ROOT / "build/native-hook-managed-v2/nsp_fixture_host.exe"),
                    str(ROOT / "build/capture-fixture/nsp_fixture.dll"),
                    str(sample),
                    "250",
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                **FLAGS,
            )
            host = None
            try:
                self.assertEqual(source.stdout.readline().strip(), "ready")
                output = base / "observed"
                stop = base / "session.stop"
                port = free_port()
                log = (base / "host.log").open("wb")
                command = [
                    str(EXE),
                    "host",
                    "--root",
                    str(INSTALL_ROOT),
                    "--out",
                    str(output),
                    "--pid",
                    str(source.pid),
                    "--owner-pid",
                    str(os.getpid()),
                    "--stop-file",
                    str(stop),
                    "--fixture",
                    "--python",
                    sys.executable,
                    "--telemetry-port",
                    str(port),
                    "--render-bridge-dll",
                    str(BRIDGE),
                    "--position-mode",
                    "direction",
                ]
                if full_timing:
                    command.append("--full-timing")
                if record_pcm:
                    command.append("--record-pcm")
                if archive_telemetry:
                    command.append("--archive-telemetry")
                host = subprocess.Popen(command, stdout=log, stderr=log, **FLAGS)
                try:
                    try:
                        wait_for(lambda: (output / "ready.txt").exists(), host)
                    except AssertionError as exc:
                        self.fail(f"{exc}: {(base / 'host.log').read_text()}")
                    source.stdin.write("go\n")
                    source.stdin.flush()
                    url = f"http://127.0.0.1:{port}/v1/routes/native-route/snapshot"

                    def snapshot():
                        with urlopen(url, timeout=1) as response:
                            value = json.load(response)
                        return (
                            value
                            if value["taps"]["decoded-input"]["quality"] == "live"
                            else None
                        )

                    value = wait_for(snapshot, host)
                    objects = value["taps"]["decoded-input"]["objects"]
                    self.assertEqual(len(objects), 140)
                    self.assertEqual(sum(o["kind"] == "dynamic" for o in objects), 128)
                    self.assertEqual(len(value["taps"]["render-ready"]["channels"]), 12)
                    self.assertEqual(
                        json.loads((output / "telemetry-routing.json").read_text())[
                            "selectedPipeline"
                        ],
                        0,
                    )
                    source.stdout.readline()  # All 250 source blocks completed.
                    stop.write_text("stop")
                    self.assertEqual(
                        host.wait(timeout=20), 0, (base / "host.log").read_text()
                    )
                    report = json.loads((output / "observer.json").read_text())
                    self.assertTrue(report["finalStats"]["hookBytesRestored"])
                    self.assertTrue(report["finalStats"]["captureLibraryReleased"])
                    self.assertTrue(report["finalStats"]["transportLibraryReleased"])
                    self.assertEqual(report["finalStats"]["copies"], 250)
                    self.assertEqual(report["nativeTransport"]["received"], 250)
                    self.assertTrue(report["streamSummary"]["passed"])
                    self.assertIsNone(report["telemetryBridgeError"])
                    self.assertIsNone(report["telemetryRecordError"])
                    self.assertEqual(report["bridgeSendErrors"], 0)
                    if archive_telemetry:
                        self.assertGreater(
                            (output / "telemetry-snapshots.jsonl").stat().st_size, 0
                        )
                    else:
                        self.assertFalse(
                            (output / "telemetry-snapshots.jsonl").exists()
                        )
                    self.assertEqual(
                        json.loads((output / "telemetry-routing.json").read_text())[
                            "progressSource"
                        ],
                        "renderer-memory-counter",
                    )
                    # Compare actual PCM with the old Python control shim using
                    # the same native renderer and identical packet bytes.
                    reference_dir = base / "reference"
                    reference_dir.mkdir()
                    spec = importlib.util.spec_from_file_location(
                        "zig_reference", ROOT / "tools/endpoint-probe/Native-Roar.py"
                    )
                    native = importlib.util.module_from_spec(spec)
                    spec.loader.exec_module(native)
                    reference = native.NativePipeline(reference_dir, BRIDGE)
                    for seq in range(8):
                        reference.submit(
                            dict(
                                block="reference",
                                sequence=seq,
                                count=140,
                                frames=[480] * 140,
                            ),
                            sample.read_bytes(),
                        )
                    self.assertTrue(reference.finish()["passed"])
                    expected = (reference_dir / "roar-714.f32").read_bytes()
                    if record_pcm:
                        with (output / "stream-0/roar-714.f32").open("rb") as actual:
                            self.assertEqual(actual.read(len(expected)), expected)
                    else:
                        self.assertEqual(list(output.rglob("*.f32")), [])
                    evidence = dict(
                        passed=True,
                        fullTiming=full_timing,
                        inputObjects=140,
                        dynamicObjects=128,
                        outputChannels=12,
                        packets=250,
                        pcmReferenceBlocks=8 if record_pcm else 0,
                        pcmByteIdentical=True if record_pcm else None,
                        pcmRecording=record_pcm,
                        telemetryArchival=archive_telemetry,
                        scope="Owned fixture; explicit historical direction mapping, same bridge as Python reference; no game, audiodg or endpoint changes",
                        observer=report,
                    )
                    evidence_path = (
                        ROOT
                        / "build/zig-scheduler"
                        / (
                            f"recording-{int(record_pcm)}-archive-{int(archive_telemetry)}-timing-{int(full_timing)}.json"
                        )
                    )
                    evidence_path.write_text(
                        json.dumps(evidence, indent=2), encoding="utf-8"
                    )
                finally:
                    if host.poll() is None:
                        stop.write_text("stop")
                        host.wait(timeout=30)
                    log.close()
            finally:
                # Only terminate the owned fixture after scheduler shutdown.
                if source.poll() is None:
                    source.stdin.write("quit\n")
                    source.stdin.flush()
                    source.wait(timeout=5)
                source.stdin.close()
                source.stdout.close()
                source.stderr.close()

    def test_validate_playback_resolves_minimal_asio_defaults_and_rejects_untrusted_paths(
        self,
    ):
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="validate-playback-"
        ) as temp:
            base = Path(temp)
            home = base / "home"
            minimal = base / "minimal-asio.json"
            minimal.write_text(
                json.dumps(dict(outputBackend="asio", driver="asio:test", master=0.5)),
                encoding="utf-8",
            )
            for expected_root, cmd in (
                (
                    ROOT,
                    [
                        str(EXE),
                        "validate-playback",
                        "--root",
                        str(ROOT),
                        "--playback-config",
                        str(minimal),
                    ],
                ),
                (
                    INSTALL_ROOT,
                    [
                        str(EXE),
                        "validate-playback",
                        "--playback-config",
                        str(minimal),
                    ],
                ),
            ):
                expected_bridge = (
                    expected_root / "build/nsp-product/runtime/release/nsp_croksor.dll"
                )
                expected_asio = (
                    expected_root
                    / "build/backend-relocation-20261022/asio/NSP.AsioOutput.dll"
                )
                result = subprocess.run(
                    cmd, capture_output=True, text=True, timeout=15, **FLAGS
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                payload = json.loads(result.stdout)
                self.assertTrue(payload["valid"])
                self.assertEqual(
                    Path(payload["playback"]["bridgeDll"]).resolve(),
                    expected_bridge.resolve(),
                )
                self.assertEqual(
                    Path(payload["playback"]["asioDll"]).resolve(),
                    expected_asio.resolve(),
                )
            untrusted = base / "untrusted.json"
            untrusted.write_text(
                json.dumps(
                    dict(
                        outputBackend="asio",
                        bridgeDll="C:/fixture/evil.dll",
                        driver="asio:test",
                    )
                ),
                encoding="utf-8",
            )
            rejected = cli(
                home, "validate-playback", "--playback-config", str(untrusted)
            )
            self.assertNotEqual(rejected.returncode, 0)
            self.assertIn("UntrustedModulePath", rejected.stderr)

    def test_split_web_token_scope_and_elevated_programdata_isolation(self):
        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-split-auth-"
        ) as temp:
            home = Path(temp)
            with managed_serve_host(
                EXE,
                ROOT,
                home,
                prepare_home=prepare_elevated_runtime_home,
            ) as (host, runtime):
                web_runtime = wait_for(
                    lambda: json.loads((home / "web-runtime.json").read_text()), host
                )
                self.assertEqual(web_runtime["port"], runtime["port"])
                self.assertNotEqual(web_runtime["token"], runtime["token"])
                url = runtime["url"]
                web_headers = {
                    "Authorization": "Bearer " + web_runtime["token"],
                    "Content-Type": "application/json",
                }
                for allowed in ("status", "test-signal-status"):
                    with urlopen(
                        Request(
                            f"{url}/api/backend/{allowed}",
                            data=b"{}",
                            headers=web_headers,
                        )
                    ) as resp:
                        self.assertEqual(resp.status, 200)
                for forbidden in (
                    "start-session",
                    "stop-session",
                    "recover",
                    "configure",
                    "select-output",
                    "exit",
                ):
                    with self.assertRaises(HTTPError) as err:
                        urlopen(
                            Request(
                                f"{url}/api/backend/{forbidden}",
                                data=b"{}",
                                headers=web_headers,
                            )
                        )
                    with err.exception as resp:
                        self.assertEqual(resp.code, 403, forbidden)

        if not is_windows_elevated():
            return

        with tempfile.TemporaryDirectory(
            dir=ROOT / "build", prefix="zig-elevated-pd-"
        ) as temp:
            base = Path(temp)
            fake_local = base / "local"
            fake_pd = base / "programdata"
            fake_local.mkdir()
            fake_pd.mkdir()
            unverified_home = fake_local / "Merula"
            unverified_home.mkdir()
            env = dict(
                os.environ, LOCALAPPDATA=str(fake_local), PROGRAMDATA=str(fake_pd)
            )
            # Passing an unverified --home when elevated must fail closed and never
            # silently redirect to production %ProgramData%\Merula\Runtime.
            rejected_home = subprocess.run(
                [
                    str(EXE),
                    "serve",
                    "--root",
                    str(ROOT),
                    "--home",
                    str(unverified_home),
                    "--port",
                    "0",
                    "--python",
                    sys.executable,
                ],
                env=env,
                capture_output=True,
                text=True,
                timeout=15,
                **FLAGS,
            )
            self.assertNotEqual(rejected_home.returncode, 0)
            self.assertEqual(list(unverified_home.iterdir()), [])
            self.assertFalse((fake_pd / "Merula" / "Runtime").exists())

            # Default elevated launch without --home provisions %ProgramData%\Merula\Runtime
            # and %ProgramData%\Merula\WebRuntime without writing to %LOCALAPPDATA%.
            pd_runtime = fake_pd / "Merula" / "Runtime"
            pd_web = fake_pd / "Merula" / "WebRuntime"
            with managed_serve_host(
                EXE,
                ROOT,
                None,
                env=env,
                runtime_path=pd_runtime / "runtime.json",
            ) as (host, runtime):
                web_runtime = wait_for(
                    lambda: json.loads((pd_web / "web-runtime.json").read_text()), host
                )
                self.assertEqual(web_runtime["port"], runtime["port"])
                self.assertNotEqual(web_runtime["token"], runtime["token"])
                self.assertEqual(list(unverified_home.iterdir()), [])

            # Placing an NTFS junction at %ProgramData%\Merula\Runtime must fail closed.
            junction_base = base / "junction-test"
            target_dir = junction_base / "victim"
            target_dir.mkdir(parents=True)
            pd_junction_root = junction_base / "pd"
            (pd_junction_root / "Merula").mkdir(parents=True)
            junction_runtime = pd_junction_root / "Merula" / "Runtime"
            subprocess.run(
                [
                    "cmd.exe",
                    "/c",
                    "mklink",
                    "/J",
                    str(junction_runtime),
                    str(target_dir),
                ],
                check=True,
                capture_output=True,
                **FLAGS,
            )
            junction_env = dict(
                os.environ,
                LOCALAPPDATA=str(fake_local),
                PROGRAMDATA=str(pd_junction_root),
            )
            rejected = subprocess.run(
                [
                    str(EXE),
                    "serve",
                    "--root",
                    str(ROOT),
                    "--port",
                    "0",
                    "--python",
                    sys.executable,
                ],
                env=junction_env,
                capture_output=True,
                text=True,
                timeout=15,
                **FLAGS,
            )
            self.assertNotEqual(rejected.returncode, 0)
            self.assertEqual(list(target_dir.iterdir()), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
