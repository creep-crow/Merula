# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import base64
from contextlib import ExitStack
import copy
import importlib.util
import json
import os
from pathlib import Path
import socket
import struct
import tempfile
import time
import unittest
from urllib.request import Request, urlopen
from urllib.error import HTTPError
import multiprocessing
import threading
from unittest import mock
import zlib
from client import TelemetryService as _TelemetryService
from engine import contract
import service as telemetry_service
from test_engine import block
from test_soundscape import objects
from transport import fragments
from service import signal_path
from ws_test_client import (
    build_upgrade_request,
    mask_frame,
    read_frame,
    read_json_frame,
    read_upgrade_response,
)

ROOT = Path(__file__).resolve().parents[2]


def _level(frames=4800, over=0, peak=0.5, maximum=0.75, version=1):
    return struct.pack("<4sIQQff", b"NSPL", version, frames, over, peak, maximum)


def _binaspect(
    sequence=1,
    *,
    version=1,
    tap_point=0,
    frames=4800,
    dropped=0,
    pose_age=0,
    reserved=0,
    flags=1,
    pose=(0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0),
    metrics=(123, -45, 3210, 678),
):
    packet = bytearray(
        telemetry_service._BINASPECT_V2_SIZE
        if version == 2
        else telemetry_service._BINASPECT_SIZE
    )
    struct.pack_into("<4sIQQQ", packet, 0, b"NSPB", version, sequence, frames, dropped)
    struct.pack_into("<IIIIQ", packet, 32, 1, tap_point, flags, 65535, pose_age)
    struct.pack_into("<7f", packet, 56, *pose)
    struct.pack_into("<400H", packet, 84, *([1] + [0] * 399))
    struct.pack_into("<Q", packet, 2484, reserved)
    if version == 2:
        struct.pack_into("<hhHh", packet, 2492, *metrics)
    return bytes(packet)


def _tracking(**changes):
    return (
        dict(
            source="midi",
            fresh=True,
            fault=None,
            received=12,
            rejected=1,
            published=10,
            dropped=1,
            ageUs=25_000,
        )
        | changes
    )


def _route(sequence=1, **changes):
    route = dict(
        version=1,
        sequence=sequence,
        rendererLayout="7.1.4",
        deviceLayout="2.0",
        adapter="Binaural",
        outputBackend="wasapi",
        rendererInstances=1,
        unifiedSlotProfile="standard",
        unifiedPrimaryPolicy="objectCount",
        binauralSettings=dict(decoder="bimagls", nearFieldDvf=True, profile="sadie-h7"),
        binauralMetrics=dict(
            mode=1,
            direct=2,
            overflow=0,
            beds=12,
            fading=0,
            age_us=0,
            ild_db=-2.5,
            ic=0.25,
        ),
        unifiedInput=dict(
            spatialBlocks=[3, 0, 0, 0, 0, 0, 0, 0],
            pcmBlocks=42,
            pcmUpmixLoaded=False,
            upmixedPcmBlocks=0,
            upmixedWithSpatialBlocks=0,
            pcmUpmixFallbackBlocks=0,
            discardedBlocks=0,
            queueRejected=0,
        ),
    )
    return b"NSPR" + json.dumps(route | changes).encode()


class SignalReportTests(unittest.TestCase):
    def test_signal_path_enriches_http_binaspect_without_mutating_ws_sample(self):
        reports = telemetry_service._SignalReports(lambda: 10.0)
        calibration = dict(
            source="model-5128", compensationPolicy="bypass-on-brir", active=True
        )
        reports.accept(
            _route(
                binauralSettings=dict(
                    decoder="bimagls",
                    nearFieldDvf=True,
                    profile="sadie-h7",
                    headphoneCalibration=calibration,
                )
            )
        )
        reports.accept(_binaspect(tap_point=1))
        ws_sample = reports.binaspect()
        status = signal_path(None, reports)
        self.assertNotIn("tapName", ws_sample)
        self.assertEqual(status["binaspect"]["tapName"], "post-hptf")
        self.assertEqual(status["binaspect"]["calibrationSource"], "model-5128")
        self.assertEqual(status["binaspect"]["headphoneCalibration"], calibration)

    def test_wire_route_accepts_optional_headphone_calibration_and_rejects_bad_values(
        self,
    ):
        valid = telemetry_service._wire_route(
            _route(
                binauralSettings=dict(
                    decoder="bimagls",
                    nearFieldDvf=True,
                    profile="sadie-h7",
                    headphoneCalibration=dict(
                        source="personal",
                        compensationPolicy="force-apply",
                        active=False,
                    ),
                )
            )[4:]
        )
        self.assertEqual(
            valid["binauralSettings"]["headphoneCalibration"]["source"], "personal"
        )
        for calibration in (
            dict(source="unknown", compensationPolicy="auto"),
            dict(source="bypass", compensationPolicy="unknown"),
            dict(source="bypass", compensationPolicy="auto", active=1),
            dict(source="bypass", compensationPolicy="auto", private=True),
        ):
            with self.subTest(calibration=calibration):
                self.assertIsNone(
                    telemetry_service._wire_route(
                        _route(
                            binauralSettings=dict(
                                decoder="bimagls",
                                nearFieldDvf=True,
                                profile="sadie-h7",
                                headphoneCalibration=calibration,
                            )
                        )[4:]
                    )
                )

    def test_binaspect_accepts_newer_sequence_and_rejects_bad_pose_or_length(self):
        reports = telemetry_service._SignalReports(lambda: 10.0)
        reports.accept(_binaspect())
        self.assertEqual(reports.binaspect()["sequence"], 1)
        reports.accept(_binaspect(1))
        self.assertEqual(reports.binaspect()["sequence"], 1)
        reports.accept(_binaspect(2, pose=(float("nan"), 0, 0, 1, 0, 0, 0)))
        self.assertEqual(reports.binaspect()["sequence"], 1)
        reports.accept(_binaspect(3)[:-1])
        self.assertEqual(reports.binaspect()["sequence"], 1)

    def test_binaspect_rejects_bounds_and_reserved_trailer(self):
        for packet in (
            _binaspect(0),
            _binaspect(2**53),
            _binaspect(1, frames=2**53),
            _binaspect(1, dropped=2**53),
            _binaspect(1, pose_age=2**53),
            _binaspect(2, reserved=1),
        ):
            reports = telemetry_service._SignalReports(lambda: 10.0)
            reports.accept(packet)
            self.assertIsNone(reports.binaspect())

    def test_binaspect_expires_after_two_point_five_seconds(self):
        now = [10.0]
        reports = telemetry_service._SignalReports(lambda: now[0])
        reports.accept(_binaspect())
        self.assertEqual(reports.binaspect()["sequence"], 1)
        now[0] = 12.49
        self.assertIsNotNone(reports.binaspect())
        now[0] = 12.5
        self.assertIsNone(reports.binaspect())

    def test_binaspect_v2_metrics_peak_width_and_same_sequence_pose_flip(self):
        reports = telemetry_service._SignalReports(lambda: 10.0)
        reports.accept(_binaspect(1, version=2, flags=0x21))
        sample = reports.binaspect()
        self.assertEqual(sample["version"], 2)
        self.assertEqual(sample["bandIcLowQ15"], 123)
        self.assertEqual(sample["peakWidthUs"], 4.4)
        self.assertEqual(sample["directPose"]["valid"], True)
        reports.accept(_binaspect(1, version=2, flags=0x22, pose=(float("nan"),) * 7))
        sample = reports.binaspect()
        self.assertEqual(sample["directPose"]["stale"], True)
        self.assertEqual(sample["directPose"]["quat"], [0.0, 0.0, 0.0, 1.0])
        reports.accept(_binaspect(1, version=2, flags=0x22, pose=(float("nan"),) * 7))
        self.assertEqual(reports.binaspect()["sequence"], 1)

    def test_binaspect_v2_gated_peak_width_is_nullable(self):
        reports = telemetry_service._SignalReports(lambda: 10.0)
        packet = bytearray(_binaspect(2, version=2, flags=0x20))
        struct.pack_into("<I", packet, 44, 0)
        reports.accept(bytes(packet))
        self.assertIsNone(reports.binaspect()["peakWidthUs"])

    def test_binaspect_returns_shared_immutable_reference_without_deepcopy(self):
        now = [10.0]
        reports = telemetry_service._SignalReports(lambda: now[0])
        reports.accept(_binaspect(1, version=1))
        with mock.patch.object(
            copy,
            "deepcopy",
            side_effect=AssertionError("copy.deepcopy must not run on binaspect reads"),
        ):
            first = reports.binaspect()
            second = reports.binaspect()
            bkey, snapped = reports.binaspect_snapshot()
        self.assertIs(first, second)
        self.assertIs(first, snapped)
        self.assertEqual(bkey, (1,))

        # Snapshot original state and verify signal_path enriches HTTP projection
        # without deepcopying or mutating the shared immutable WS snapshot.
        expected = json.dumps(first, sort_keys=True)
        with mock.patch.object(
            copy,
            "deepcopy",
            side_effect=AssertionError("copy.deepcopy must not run on signal_path"),
        ):
            path_payload = signal_path(None, reports)
        self.assertIsNot(path_payload["binaspect"], first)
        self.assertIn("tapName", path_payload["binaspect"])
        self.assertNotIn("tapName", first)
        self.assertEqual(json.dumps(first, sort_keys=True), expected)

        # v2 key includes pose state and updates on same-sequence pose transition.
        reports.accept(_binaspect(2, version=2, flags=0x21))
        bkey_v2, sample_v2 = reports.binaspect_snapshot()
        self.assertEqual(bkey_v2, (2, True, False))
        reports.accept(_binaspect(2, version=2, flags=0x22, pose=(float("nan"),) * 7))
        bkey_flip, sample_flip = reports.binaspect_snapshot()
        self.assertEqual(bkey_flip, (2, False, True))
        self.assertIsNot(sample_flip, sample_v2)

        # Expiry clears both binaspect() and binaspect_snapshot().
        now[0] = 12.5
        self.assertIsNone(reports.binaspect())
        self.assertEqual(reports.binaspect_snapshot(), (None, None))

    def test_binaspect_cache_single_flight_across_16_concurrent_subscribers(self):
        reports = telemetry_service._SignalReports(lambda: 10.0)
        reports.accept(_binaspect(7, version=2, flags=0x21))
        bkey, sample = reports.binaspect_snapshot()
        expected_sample_json = json.dumps(sample, sort_keys=True)

        encode_calls = []
        deflate_calls = []
        validate_calls = []
        real_encode = telemetry_service.encode
        real_deflate = telemetry_service.deflate_payload
        real_validate = contract.validate

        def spy_encode(value):
            encode_calls.append(value["sequence"])
            time.sleep(0.01)
            return real_encode(value)

        def spy_deflate(data):
            deflate_calls.append(len(data))
            time.sleep(0.01)
            return real_deflate(data)

        def spy_validate(value):
            validate_calls.append(value["messageType"])
            return real_validate(value)

        cache = telemetry_service._BinaspectCache("native-route", debug=True)
        barrier = threading.Barrier(16)
        results = [None] * 16
        errors = []

        def worker(idx):
            try:
                barrier.wait(timeout=5)
                results[idx] = cache.get(bkey, sample, compressed=True)
            except BaseException as exc:
                errors.append(exc)

        with (
            mock.patch.object(telemetry_service, "encode", side_effect=spy_encode),
            mock.patch.object(
                telemetry_service, "deflate_payload", side_effect=spy_deflate
            ),
            mock.patch.object(contract, "validate", side_effect=spy_validate),
        ):
            threads = [
                threading.Thread(target=worker, args=(i,), daemon=True)
                for i in range(16)
            ]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join(timeout=5)

        self.assertEqual(errors, [])
        self.assertEqual(len(encode_calls), 1)
        self.assertEqual(len(deflate_calls), 1)
        self.assertEqual(len(validate_calls), 1)
        self.assertTrue(all(item == results[0] for item in results))
        raw = cache.get(bkey, sample, compressed=False)
        self.assertEqual(
            telemetry_service.inflate_payload(results[0], 65536),
            raw,
        )
        self.assertEqual(json.dumps(sample, sort_keys=True), expected_sample_json)

    def test_direct_udp_auth_fallback_without_disk_or_audio_and_snapshot_isolation(
        self,
    ):
        with (
            tempfile.TemporaryDirectory() as directory,
            TelemetryService(observed_dir=directory, output_layout="2.0") as svc,
        ):
            url = svc.info["url"] + "/v1/routes/native-route/signal-path"

            def missing(endpoint):
                with self.assertRaises(HTTPError) as caught:
                    urlopen(endpoint, timeout=2)
                self.assertEqual(caught.exception.code, 404)
                caught.exception.close()

            missing(url)
            fake_secret = bytes([svc.secret[0] ^ 1]) + svc.secret[1:]
            svc.socket.sendto(fake_secret + b"NSPR" + b" " * 61000, svc.info["udp"])
            for payload in (_route(99, outputBackend="asio"), _level(9999)):
                svc.socket.sendto(fake_secret + payload, svc.info["udp"])
                for piece in fragments(payload, 1):
                    svc.socket.sendto(svc.secret + piece, svc.info["udp"])
            svc.socket.sendto(
                svc.secret + _route(2, headTracking=_tracking()), svc.info["udp"]
            )
            svc.socket.sendto(svc.secret + _level(), svc.info["udp"])
            svc.socket.sendto(svc.secret + _binaspect(1), svc.info["udp"])
            deadline = time.monotonic() + 2
            while True:
                try:
                    with urlopen(url, timeout=2) as reply:
                        result = json.load(reply)
                    if result["postDsp"] and result["input"] and result["binaspect"]:
                        break
                except HTTPError as exc:
                    exc.close()
                    self.assertEqual(exc.code, 404)
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.01)
            self.assertEqual(
                result["postDsp"],
                dict(frames=4800, overFrames=0, peak=0.5, maxPeak=0.75),
            )
            self.assertEqual(result["input"], json.loads(_route()[4:])["unifiedInput"])
            self.assertEqual(result["binauralSettings"]["profile"], "sadie-h7")
            self.assertEqual(result["binauralMetrics"]["ild_db"], -2.5)
            self.assertEqual(result["headTracking"], _tracking())
            self.assertEqual(result["outputBackend"], "wasapi")
            self.assertEqual(result["binaspect"]["sequence"], 1)
            self.assertNotIn("sequence", result)
            self.assertNotIn("version", result)
            self.assertNotIn(directory, json.dumps(result))
            missing(svc.info["url"] + "/v1/status")
            missing(svc.info["url"] + "/v1/routes/native-route/snapshot")
            self.assertEqual(svc.query("status")["receivedBlocks"], 0)

    def test_replay_and_out_of_order_never_extend_either_deadline(self):
        now = 0.0
        reports = telemetry_service._SignalReports(lambda: now)
        reports.accept(_route(8))
        reports.accept(_level(20, 1, 1.5, 1.5))
        now = 0.75
        for packet in (
            _level(19, 1, 0.5, 1.5),
            _level(20, 2, 1.25, 1.5),
            _level(22, 0, 0.5, 0.75),
            _level(22, 4, 1.25, 1.75),
            _level(22, 1, 1.25, 1.5),
            _level(22, 2, 1.25, 1.25),
        ):
            reports.accept(packet)
        reports.accept(_route(7, outputBackend="asio"))
        reports.accept(_route(8, outputBackend="asio"))
        current = signal_path(None, reports)
        self.assertEqual(current["postDsp"]["frames"], 20)
        self.assertEqual(current["outputBackend"], "wasapi")
        self.assertIsNone(
            signal_path(None, telemetry_service._SignalReports(lambda: now))
        )
        now = 1.0
        self.assertIsNone(signal_path(None, reports)["postDsp"])
        now = 2.5
        reports.accept(_route(8))
        reports.accept(_level(20, 1, 1.5, 1.5))
        self.assertIsNone(signal_path(None, reports))
        reports.accept(_level(25, 1, 0.0, 1.5))
        self.assertEqual(signal_path(None, reports)["postDsp"]["peak"], 0.0)
        reports.accept(
            _route(
                9,
                rendererInstances=4,
                unifiedInput=None,
                unifiedSlotProfile=None,
                unifiedPrimaryPolicy=None,
            )
        )
        self.assertEqual(signal_path(None, reports)["rendererInstances"], 4)
        self.assertIsNone(signal_path(None, reports)["input"])

    def test_bad_measurements_and_untrusted_route_fields_cannot_poison_cache(self):
        reports = telemetry_service._SignalReports()
        ingress = json.loads(_route()[4:])["unifiedInput"]
        invalid = [
            _level() + b"x",
            _level()[:-1],
            _level(version=2),
            _level(0),
            _level(2**53),
            _level(4, 5, 2, 2),
            _level(4, 0, -1),
            _level(4, 0, 1.2, 2),
            _level(4, 1, 0.5, 1),
            _level(4, 0, 1, 0.25),
            _level(4, 0, float("nan")),
            _level(4, 1, 2.0, float("inf")),
            _route() + b" " * 8192,
            b"NSPR\xff",
            b"NSPR" + b"[" * 1200 + b"]" * 1200,
            _route().replace(b'{"version": 1', b'{"version": 2, "version": 1'),
            _route(sequence=True),
            _route(sequence=0),
            _route(sequence=2**53),
            _route(version=1.0),
            _route(outputBackend="D:/private"),
            _route(adapter=[]),
            _route(rendererLayout={}),
            _route(deviceLayout="custom"),
            _route(rendererInstances=True),
            _route(id="private"),
            _route(unifiedPrimaryPolicy="private"),
            _route(unifiedSlotProfile="private"),
            _route(binauralSettings=dict(sofaFile="private")),
            _route(binauralMetrics=dict(age_us="private")),
            _route(unifiedInput=ingress | dict(spatialBlocks=[0] * 9)),
            _route(unifiedInput=ingress | dict(pcmBlocks=False)),
            _route(unifiedInput=ingress | dict(pcmUpmixLoaded=1)),
            _route(unifiedInput=ingress | dict(errorName="private")),
        ]
        for payload in invalid:
            with self.subTest(payload=payload[:80]):
                reports.accept(payload)
                self.assertIsNone(signal_path(None, reports))
        with mock.patch.object(
            telemetry_service, "_wire_route", side_effect=AssertionError
        ):
            reports.accept(_route())
        self.assertEqual(signal_path(None, reports)["input"]["pcmBlocks"], 42)

    def test_tracking_sources_faults_recovery_and_legacy_routes(self):
        reports = telemetry_service._SignalReports()
        reports.accept(_route())
        self.assertIsNone(signal_path(None, reports)["headTracking"])
        for sequence, sample in enumerate(
            (
                _tracking(
                    fresh=False, fault="noData", ageUs=None, published=0, dropped=11
                ),
                _tracking(source="opentrack", fresh=False, fault="socket"),
                _tracking(
                    source="opentrack",
                    fresh=False,
                    fault="socket",
                    faultDetail="udpPortInUse",
                ),
                _tracking(source="usb-imu", fresh=False, fault="device"),
                _tracking(
                    source="midi",
                    fresh=False,
                    fault="device",
                    faultDetail="midiDeviceUnavailable",
                ),
                _tracking(source="osc", fresh=False, fault="publish"),
                _tracking(fresh=False, fault="device"),
                _tracking(ageUs=100_000),
                _tracking(ageUs=100_000, fresh=False, fault="stale"),
                _tracking(ageUs=0),
                None,
            ),
            start=2,
        ):
            with self.subTest(sample=sample):
                reports.accept(_route(sequence, headTracking=sample))
                self.assertEqual(signal_path(None, reports)["headTracking"], sample)

    def test_bad_tracking_cannot_expose_device_details_or_displace_valid_routes(self):
        reports = telemetry_service._SignalReports()
        reports.accept(_route(headTracking=_tracking()))
        self.assertEqual(signal_path(None, reports)["headTracking"], _tracking())
        for bad in (
            _tracking(fresh=1),
            _tracking(fresh=False),
            _tracking(fresh=False, fault="stale"),
            _tracking(fresh=False, fault="private"),
            _tracking(faultDetail="udpPortInUse"),
            _tracking(faultDetail=None),
            _tracking(
                fresh=False, fault="stale", ageUs=100_000, faultDetail="udpPortInUse"
            ),
            _tracking(fresh=False, fault="socket", faultDetail="private"),
            _tracking(fresh=False, fault="socket", faultDetail=None),
            _tracking(fresh=False, fault="socket", faultDetail=[]),
            _tracking(fresh=False, fault="socket", faultDetail={}),
            _tracking(fresh=False, fault="socket", faultDetail=123),
            _tracking(fresh=False, fault="socket", faultDetail=True),
            _tracking(ageUs=True),
            _tracking(ageUs=-1),
            _tracking(ageUs=None),
            _tracking(ageUs=100_001),
            _tracking(source="private"),
            _tracking(source=[]),
            _tracking(received=True),
            _tracking(published=11),
            _tracking(dropped=-1),
            _tracking(rejected=2**53),
            _tracking(midiDeviceId=17),
            _tracking(serialPort="private"),
            {},
            [],
        ):
            with self.subTest(bad=bad):
                reports.accept(_route(3, headTracking=bad))
                self.assertEqual(
                    signal_path(None, reports)["headTracking"], _tracking()
                )
        reports.accept(
            _route(
                3,
                adapter="LSAC",
                binauralSettings=None,
                binauralMetrics=None,
                headTracking=_tracking(),
            )
        )
        reports.accept(_route(2, headTracking=_tracking(source="osc")))
        self.assertEqual(signal_path(None, reports)["headTracking"]["source"], "osc")

    def test_tracking_disk_projection_excludes_private_and_stale_reports(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            route = root / "telemetry-routing.json"
            for sample, adapter in (
                (_tracking(), "Binaural"),
                (_tracking(source="midi", midiDeviceId="private"), "Binaural"),
                (_tracking(), "LSAC"),
            ):
                route.write_text(json.dumps(dict(adapter=adapter, headTracking=sample)))
                result = signal_path(root)
                expected = (
                    _tracking()
                    if sample == _tracking() and adapter == "Binaural"
                    else None
                )
                self.assertEqual(result["headTracking"], expected)
                self.assertNotIn("private", json.dumps(result))
            os.utime(route, (1, 1))
            self.assertIsNone(signal_path(root))

    def test_spatial_audio_probe_is_scoped_to_fresh_running_wasapi(self):
        probe = dict(
            format="WindowsSonic",
            maxDynamicObjects=8,
            countMismatch=False,
            doubleSpatialization=True,
        )
        report = dict(
            outputBackend="wasapi",
            state="running",
            mode="shared",
            endpointId="private",
            spatialAudio=probe,
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            route = root / "telemetry-routing.json"
            status = root / "wasapi-output.json"

            def observe(adapter="Binaural", backend="wasapi", **changes):
                route.write_text(
                    json.dumps(dict(adapter=adapter, outputBackend=backend))
                )
                status.write_text(json.dumps(report | changes))
                result = signal_path(root)
                self.assertNotIn("private", json.dumps(result))
                return result["output"]["spatialAudio"]

            for fmt in (
                "WindowsSonic",
                "DolbyAtmosForHeadphones",
                "DTSHeadphoneX",
                "DolbyAtmosForSpeakers",
                "DolbyAtmosForHomeTheater",
                "DTSXUltra",
                "DTSXForHomeTheater",
            ):
                for mode in ("shared", "exclusive"):
                    with self.subTest(fmt=fmt, mode=mode):
                        active = probe | dict(
                            format=fmt, doubleSpatialization=mode == "shared"
                        )
                        self.assertEqual(
                            observe(mode=mode, spatialAudio=active), active
                        )
                        self.assertIsNone(
                            observe(adapter="LSAC", mode=mode, spatialAudio=active)
                        )
                        inconsistent = active | dict(
                            doubleSpatialization=mode != "shared"
                        )
                        self.assertIsNone(observe(mode=mode, spatialAudio=inconsistent))
            for fmt in ("unknown", "off", "unavailable"):
                inactive = probe | dict(
                    format=fmt, maxDynamicObjects=None, doubleSpatialization=False
                )
                self.assertEqual(observe(spatialAudio=inactive), inactive)
            for bad in (
                dict(backend="asio"),
                dict(outputBackend="asio"),
                dict(state="recovering"),
                dict(failure="driver"),
                dict(spatialAudio=probe | {"format": "private"}),
                dict(spatialAudio=probe | {"format": "DTS:X Ultra"}),
                dict(spatialAudio=probe | {"format": 8}),
                dict(spatialAudio=probe | {"doubleSpatialization": 1}),
                dict(spatialAudio=probe | {"maxDynamicObjects": True}),
                dict(spatialAudio=probe | {"maxDynamicObjects": 2**32}),
                dict(spatialAudio=probe | {"endpointId": "private"}),
            ):
                with self.subTest(bad=bad):
                    self.assertIsNone(observe(**bad))
            self.assertEqual(observe(), probe)
            os.utime(status, (1, 1))
            self.assertIsNone(signal_path(root)["output"]["spatialAudio"])

    def test_session_home_only_and_richer_file_counters_without_private_fields(self):
        with (
            tempfile.TemporaryDirectory() as directory,
            mock.patch.dict(os.environ, {"LOCALAPPDATA": directory}),
        ):
            root = Path(directory)
            foreign = root / "Merula"
            foreign.mkdir()
            (foreign / "mft-status.json").write_text(
                '{"enabled":true,"state":"watch-ready"}'
            )
            home = root / "ProgramData" / "Merula" / "Runtime"
            observed = home / "sessions" / ("a" * 32) / "observed"
            observed.mkdir(parents=True)
            reports = telemetry_service._SignalReports()
            self.assertIsNone(signal_path(observed, reports))
            (observed / "telemetry-routing.json").write_text('{"error":"private"}')
            (observed / "wasapi-output.json").write_text('{"endpointId":"private"}')
            self.assertIsNone(signal_path(observed, reports))
            reports.accept(_route())
            reports.accept(_level())
            route = json.loads(_route()[4:])
            route["unifiedInput"].update(
                limiter=dict(postPeakDbfs=-4.25, handle="private"),
                pcmUpmixWorker=dict(nonfiniteVocalHops=4, lastError="private"),
                processId=100,
            )
            route["binauralMetrics"]["profilePath"] = "private"
            (observed / "telemetry-routing.json").write_text(json.dumps(route))
            (observed / "wasapi-output.json").write_text(
                '{"state":"running","stats":{"writtenFrames":888,"deviceId":"private"}}'
            )
            (home / "mft-status.json").write_text(
                '{"enabled":true,"state":"error","exitCode":24,"errorName":"private"}'
            )
            status = signal_path(observed, reports)
            self.assertEqual(status["input"]["limiter"]["postPeakDbfs"], -4.25)
            self.assertEqual(status["input"]["pcmUpmixWorker"]["nonfiniteVocalHops"], 4)
            self.assertEqual(status["output"]["stats"]["writtenFrames"], 888)
            self.assertEqual(status["postDsp"]["frames"], 4800)
            self.assertEqual(status["mediaFoundation"]["exitCode"], 24)
            self.assertNotIn("private", json.dumps(status))
            self.assertNotIn("processId", status["input"])
            with mock.patch.object(Path, "open", side_effect=PermissionError):
                hidden = signal_path(observed, reports)
            self.assertEqual(hidden["input"]["pcmBlocks"], 42)
            self.assertIsNone(hidden["mediaFoundation"])
            self.assertIsNone(hidden["output"]["stats"])


class SignalPathTests(unittest.TestCase):
    def test_stereo_signal_path_http_uses_active_backend_and_metrics(self):
        with (
            tempfile.TemporaryDirectory() as directory,
            TelemetryService(output_layout="2.0", observed_dir=directory) as svc,
        ):
            root = Path(directory)
            route_file = root / "telemetry-routing.json"
            metrics = dict(
                mode=1,
                direct=15,
                overflow=4,
                beds=16,
                fading=1,
                age_us=1200,
                ild_db=-2.25,
                ic=0.75,
            )
            route = dict(
                rendererLayout="7.1.4",
                deviceLayout="2.0",
                adapter="Binaural",
                binauralMetrics=metrics,
                binauralSettings=dict(
                    decoder="bimagls", nearFieldDvf=True, profile="sadie-h7"
                ),
                outputBackend="wasapi",
            )
            url = svc.info["url"] + "/v1/routes/native-route/"
            with urlopen(url + "layout", timeout=2) as reply:
                layout = contract.validate(json.load(reply))
                self.assertEqual(
                    [c["channelId"] for c in layout["channels"]], ["FL", "FR"]
                )

            def status():
                route_file.write_text(json.dumps(route))
                with urlopen(url + "signal-path", timeout=2) as reply:
                    return json.load(reply)

            first = status()
            self.assertEqual(first["outputBackend"], "wasapi")
            self.assertIsNone(first["output"]["stats"])
            self.assertIsNone(first["deviceSampleRate"])
            self.assertIsNone(first["rendererDelayFrames"])
            self.assertIsNone(first["resamplerLookaheadMs"])
            (root / "wasapi-output.json").write_text(
                json.dumps(
                    dict(
                        outputBackend="wasapi",
                        state="running",
                        sourceSampleRate=48000,
                        configuredDeviceSampleRate=48000,
                        requestedDeviceSampleRate=None,
                        deviceRatePolicy="system-mix",
                        deviceSampleRate=44100,
                        deviceBufferFrames=441,
                        rendererDelayFrames=48,
                        resamplerLookaheadSourceFrames=144,
                        resamplerLookaheadMs=3,
                        stats=dict(writtenFrames=480),
                        loudness=dict(hardwareAttenuationDb=-4),
                    )
                )
            )
            shared = status()
            self.assertEqual(shared["output"]["stats"]["writtenFrames"], 480)
            self.assertEqual(shared["deviceSampleRate"], 44100)
            self.assertEqual(shared["deviceBufferMs"], 10)
            self.assertEqual(shared["rendererDelayFrames"], 48)
            self.assertEqual(shared["rendererDelayMs"], 1)
            self.assertEqual(shared["resamplerLookaheadSourceFrames"], 144)
            self.assertEqual(shared["resamplerLookaheadMs"], 3)
            self.assertIsNone(shared["requestedDeviceSampleRate"])
            self.assertIsNone(shared["deviceRateMismatch"])
            # The WASAPI report is still fresh after the backend changes.
            route["outputBackend"] = "asio"
            asio = status()
            for key, value in route.items():
                self.assertEqual(asio[key], value)
            self.assertIsNone(asio["output"]["stats"])
            self.assertIsNone(asio["output"]["loudness"])
            self.assertIsNone(asio["deviceSampleRate"])
            self.assertIsNone(asio["rendererDelayMs"])
            self.assertIsNone(asio["resamplerLookaheadSourceFrames"])
            (root / "asio-output.json").write_text(
                json.dumps(
                    dict(
                        outputBackend="asio",
                        state="playing",
                        sourceSampleRate=48000,
                        configuredDeviceSampleRate=96000,
                        requestedDeviceSampleRate=96000,
                        deviceRatePolicy="exact",
                        deviceSampleRate=44100,
                        deviceBufferFrames=441,
                        rendererDelayFrames=48,
                        resamplerLookaheadSourceFrames=0,
                        resamplerLookaheadMs=0,
                        receivedFrames=840,
                        sourceFrames=960,
                        sourceSeconds=0.02,
                        writtenFrames=1401,
                        writtenSeconds=0.02,
                        driver="private",
                    )
                )
            )
            reset = status()
            self.assertEqual(reset["deviceSampleRate"], 44100)
            self.assertEqual(reset["requestedDeviceSampleRate"], 96000)
            self.assertTrue(reset["deviceRateMismatch"])
            self.assertEqual(reset["rendererDelayMs"], 1)
            self.assertEqual(reset["resamplerLookaheadSourceFrames"], 0)
            self.assertEqual(reset["resamplerLookaheadMs"], 0)
            self.assertEqual(reset["output"]["receivedFrames"], 840)
            self.assertEqual(reset["output"]["sourceFrames"], 960)
            self.assertEqual(reset["output"]["writtenFrames"], 1401)
            self.assertEqual(reset["output"]["writtenSeconds"], 0.02)
            self.assertNotIn("private", json.dumps(reset))
            route["outputBackend"] = None
            self.assertIsNone(status()["outputBackend"])
            route["adapter"] = "LSAC"
            del route["outputBackend"]
            legacy = status()
            self.assertEqual(legacy["outputBackend"], "wasapi")
            self.assertIsNone(legacy["binauralMetrics"])
            self.assertIsNone(legacy["binauralSettings"])

    def test_device_clocks_across_binaural_modes_and_rates(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            route = root / "telemetry-routing.json"
            for backend, mode in [
                ("wasapi", "shared"),
                ("wasapi", "exclusive"),
                ("asio", None),
            ]:
                route.write_text(
                    json.dumps(
                        dict(
                            adapter="Binaural",
                            outputBackend=backend,
                            binauralSettings=dict(
                                decoder="magls-pc",
                                nearFieldDvf=False,
                                profile="user-sofa",
                                sofaFile="D:/private/user.sofa",
                            ),
                        )
                    )
                )
                for sample_rate in [44100, 48000, 96000]:
                    with self.subTest(
                        backend=backend, mode=mode, sample_rate=sample_rate
                    ):
                        follow = mode == "shared" and sample_rate == 48000
                        device_rate = 96000 if follow else sample_rate
                        requested = None if follow else sample_rate
                        report = dict(
                            outputBackend=backend,
                            mode=mode,
                            state="running" if backend == "wasapi" else "waiting",
                            sourceSampleRate=48000,
                            configuredDeviceSampleRate=float(sample_rate),
                            requestedDeviceSampleRate=requested,
                            deviceRatePolicy="system-mix" if follow else "exact",
                            deviceSampleRate=float(device_rate),
                            deviceBufferFrames=device_rate // 100,
                            rendererDelayFrames=48,
                            resamplerLookaheadSourceFrames=144,
                            sourceFrames=480,
                            writtenFrames=device_rate // 100,
                        )
                        (root / f"{backend}-output.json").write_text(json.dumps(report))
                        status = signal_path(root)
                        self.assertEqual(status["sourceSampleRate"], 48000)
                        self.assertEqual(
                            status["configuredDeviceSampleRate"], sample_rate
                        )
                        self.assertEqual(status["requestedDeviceSampleRate"], requested)
                        self.assertEqual(status["deviceSampleRate"], device_rate)
                        self.assertEqual(status["deviceBufferMs"], 10)
                        self.assertEqual(status["rendererDelayMs"], 1)
                        self.assertEqual(status["resamplerLookaheadMs"], 3)
                        self.assertIs(
                            status["deviceRateMismatch"], None if follow else False
                        )
                        self.assertEqual(status["output"]["sourceFrames"], 480)
                        self.assertEqual(
                            status["output"]["writtenFrames"], device_rate // 100
                        )
                        self.assertEqual(
                            status["binauralSettings"],
                            dict(
                                decoder="magls-pc",
                                nearFieldDvf=False,
                                profile="user-sofa",
                            ),
                        )
                        self.assertNotIn("private", json.dumps(status))

    def test_output_delays_require_source_frames_and_an_active_report(self):
        report = dict(
            outputBackend="asio",
            state="playing",
            sourceSampleRate=48000,
            deviceSampleRate=96000,
            deviceBufferFrames=192,
            rendererDelayFrames=512,
            resamplerLookaheadSourceFrames=144,
            # A stale millisecond conversion or a limiter setting cannot
            # replace the current SRC frame count.
            resamplerLookaheadMs=1.5,
            lookaheadFrames=48,
        )

        def status(**overrides):
            return telemetry_service._device_status(report | overrides, "asio")

        self.assertAlmostEqual(status()["rendererDelayMs"], 512 / 48)
        self.assertEqual(status()["resamplerLookaheadMs"], 3)
        self.assertEqual(status()["deviceBufferMs"], 2)
        self.assertEqual(status(rendererDelayFrames=0)["rendererDelayMs"], 0)
        waiting = status(state="waiting", deviceSampleRate=None)
        self.assertEqual(waiting["rendererDelayFrames"], 512)
        self.assertIsNone(waiting["resamplerLookaheadSourceFrames"])
        self.assertIsNone(waiting["resamplerLookaheadMs"])
        for changes in [
            dict(state="done"),
            dict(state="faulted"),
            dict(failure="driver"),
            dict(sourceSampleRate=96000),
            dict(sourceSampleRate=None),
        ]:
            with self.subTest(changes=changes):
                data = status(**changes)
                for key in (
                    "rendererDelayFrames",
                    "rendererDelayMs",
                    "resamplerLookaheadSourceFrames",
                    "resamplerLookaheadMs",
                ):
                    self.assertIsNone(data[key])
        for frames in (None, -1, 1.5, True, "144", 2**32, float("nan"), float("inf")):
            with self.subTest(frames=frames):
                data = status(
                    rendererDelayFrames=frames,
                    resamplerLookaheadSourceFrames=frames,
                    deviceBufferFrames=frames,
                )
                for key in (
                    "rendererDelayFrames",
                    "rendererDelayMs",
                    "resamplerLookaheadSourceFrames",
                    "resamplerLookaheadMs",
                    "deviceBufferFrames",
                    "deviceBufferMs",
                ):
                    self.assertIsNone(data[key])
                telemetry_service.encode(data)
        self.assertEqual(
            status(rendererDelayFrames=2**32 - 1)["rendererDelayFrames"], 2**32 - 1
        )

    def test_device_report_age_includes_deadline_but_rejects_future_timestamps(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            route = root / "telemetry-routing.json"
            route.write_text(json.dumps(dict(outputBackend="asio")))
            path = root / "asio-output.json"
            path.write_text(
                json.dumps(
                    dict(
                        outputBackend="asio",
                        state="playing",
                        sourceSampleRate=48000,
                        deviceSampleRate=44100,
                        rendererDelayFrames=48,
                        resamplerLookaheadSourceFrames=144,
                    )
                )
            )
            stamp = path.stat().st_mtime_ns
            with mock.patch.object(telemetry_service.time, "time_ns") as clock:
                for age in (-1, 0, 1_500_000_000, 1_500_000_001):
                    with self.subTest(age=age):
                        clock.return_value = stamp + age
                        result = signal_path(root) or {}
                        active = 0 <= age <= 1_500_000_000
                        self.assertEqual(
                            result.get("deviceSampleRate"), 44100 if active else None
                        )
                        self.assertEqual(
                            result.get("rendererDelayMs"), 1 if active else None
                        )
                        self.assertEqual(
                            result.get("resamplerLookaheadMs"), 3 if active else None
                        )

    def test_no_device_rate_from_stale_or_inconsistent_reports(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "telemetry-routing.json").write_text(
                json.dumps(
                    dict(
                        outputBackend="wasapi",
                        adapter="Binaural",
                        binauralSettings=dict(
                            decoder="other", nearFieldDvf=1, profile="D:/private.sofa"
                        ),
                    )
                )
            )
            path = root / "wasapi-output.json"
            report = dict(
                outputBackend="wasapi",
                state="running",
                sourceSampleRate=48000,
                deviceSampleRate=44100,
                configuredDeviceSampleRate=44100,
                requestedDeviceSampleRate=44100,
                deviceRatePolicy="exact",
                deviceBufferFrames=441,
                writtenFrames=0,
                writtenSeconds=0,
                stats=dict(endpointSampleRate=96000),
            )
            for overrides in [
                dict(deviceSampleRate=0),
                dict(deviceSampleRate=None),
                dict(deviceSampleRate=True),
                dict(state="recovering"),
                dict(state="faulted"),
                dict(failure="driver"),
                dict(outputBackend="asio"),
                dict(sourceSampleRate=96000),
            ]:
                with self.subTest(overrides=overrides):
                    path.write_text(json.dumps(report | overrides))
                    status = signal_path(root)
                    self.assertIsNone(status["deviceSampleRate"])
                    self.assertIsNone(status["deviceBufferFrames"])
                    self.assertIsNone(status["deviceBufferMs"])
                    self.assertIsNone(status["deviceRateMismatch"])
                    self.assertEqual(
                        status["binauralSettings"],
                        dict(decoder=None, nearFieldDvf=None, profile=None),
                    )
            path.write_text(json.dumps(report))
            status = signal_path(root)
            self.assertEqual(status["output"]["writtenFrames"], 0)
            self.assertEqual(status["output"]["writtenSeconds"], 0)
            os.utime(path, (1, 1))
            self.assertIsNone(signal_path(root)["deviceSampleRate"])
            path.write_text(
                json.dumps(dict(state="running", stats=dict(endpointSampleRate=96000)))
            )
            legacy = signal_path(root)
            self.assertEqual(legacy["deviceSampleRate"], 96000)
            self.assertIsNone(legacy["rendererDelayFrames"])
            self.assertIsNone(legacy["resamplerLookaheadSourceFrames"])

    def test_missing_invalid_and_stale_metrics_are_not_reported_as_zero(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = root / "telemetry-routing.json"
            for metrics in (None, [], False):
                path.write_text(
                    json.dumps(
                        dict(
                            adapter="Binaural",
                            deviceLayout="2.0",
                            binauralMetrics=metrics,
                        )
                    )
                )
                status = signal_path(root)
                self.assertIsNone(status["binauralMetrics"])
                self.assertIsNone(status["outputBackend"])
            path.write_text(
                '{"adapter":"Binaural","binauralMetrics":{"mode":0,"direct":0,'
                '"ild_db":1e400,"ic":NaN}}'
            )
            clean = json.loads(telemetry_service.encode(signal_path(root)))
            self.assertEqual(
                clean["binauralMetrics"], dict(mode=0, direct=0, ild_db=None, ic=None)
            )
            os.utime(path, (1, 1))
            with mock.patch.dict(os.environ, {"LOCALAPPDATA": directory}):
                self.assertIsNone(signal_path(root))

    def test_live_route_and_tap_loss_diagnostics_survive_control_plane(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            receiver = dict(
                capacityDrops=3,
                recycledRoutes=2,
                staleSourceDrops=1,
                registeredSlots=8,
                slotLimit=8,
                leases=[3, 1, 1, 1, 1, 1, 1, 1],
            )
            ingress = dict(
                objectTapTruncatedRecords=64,
                objectTapTruncatedBlocks=1,
                expansionDrops=2,
                discardedBlocks=0,
                queueRejected=0,
            )
            (root / "telemetry-routing.json").write_text(
                json.dumps(
                    dict(
                        receiverRoutes=receiver,
                        unifiedInput=ingress,
                        unifiedSlotProfile="dtsxHtCompact",
                        unifiedPrimaryPolicy="objectCount",
                    )
                )
            )
            status = signal_path(root)
            self.assertEqual(status["receiverRoutes"], receiver)
            self.assertEqual(status["input"], ingress)
            self.assertEqual(status["unifiedSlotProfile"], "dtsxHtCompact")


def TelemetryService(**kwargs):
    # Test services must never take over the live frontend's telemetry port.
    kwargs.setdefault("http_port", 0)
    return _TelemetryService(**kwargs)


spec = importlib.util.spec_from_file_location(
    "native_control", ROOT / "tools/endpoint-probe/Native-Roar.py"
)
native = importlib.util.module_from_spec(spec)
spec.loader.exec_module(native)
DLL = ROOT / "build/nsp-product/runtime/release/nsp_croksor.dll"


def audio_packet(seq):
    props = b"".join(
        struct.pack("<4I4f", i + 1, 480, 2 << i, 4, 0.0, 0.0, -1.0, 1.0)
        for i in range(12)
    )
    return dict(
        block="test", sequence=seq, count=12, frames=[480] * 12
    ), props + struct.pack("<5760f", *([0.5] * 5760))


def websocket(svc, subscribe=True, receive_buffer=None):
    port = int(svc.info["url"].rsplit(":", 1)[1])
    sock = socket.create_connection(("127.0.0.1", port), timeout=2)
    try:
        if receive_buffer:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, receive_buffer)
        sock.sendall(build_upgrade_request(port))
        read_upgrade_response(sock, error_cls=AssertionError)
        if subscribe:
            body = json.dumps(
                dict(
                    schemaVersion="0.3.0",
                    messageType="subscribe",
                    routeId="native-route",
                    mode="both",
                    publishRateHz=10,
                    bands=["all"],
                )
            ).encode()
            sock.sendall(mask_frame(1, body))
            if ws_message(sock)["messageType"] != "negotiated":
                raise AssertionError("Negotiation failed")
        return sock
    except BaseException:
        sock.close()
        raise


def ws_message(sock):
    return read_json_frame(sock, error_cls=AssertionError)


class ServiceTests(unittest.TestCase):
    def test_abandoned_frontend_handshakes_release_all_connection_slots(self):
        # Browser preconnect, incomplete headers and upgrade-without-subscribe.
        # Fill the real eight-slot server, retain sockets, and verify timeout
        # reclamation rather than making recovery depend on browser cleanup.
        with TelemetryService() as svc:
            port = int(svc.info["url"].rsplit(":", 1)[1])
            for kind in ("preconnect", "headers", "subscribe"):
                with self.subTest(kind=kind), ExitStack() as stack:
                    for _ in range(8):
                        sock = (
                            websocket(svc, False)
                            if kind == "subscribe"
                            else socket.create_connection(
                                ("127.0.0.1", port), timeout=2
                            )
                        )
                        stack.enter_context(sock)
                        if kind == "headers":
                            sock.sendall(b"GET /v1/capabilities HTTP/1.1\r\n")
                    svc.socket.sendto(
                        svc.secret
                        + block(
                            seq={"preconnect": 0, "headers": 1, "subscribe": 2}[kind]
                        ),
                        svc.info["udp"],
                    )
                    deadline = time.monotonic() + 1
                    before = {"preconnect": 1, "headers": 2, "subscribe": 3}[kind]
                    while (
                        svc.query("status")["receivedBlocks"] < before
                        and time.monotonic() < deadline
                    ):
                        time.sleep(0.01)
                    self.assertEqual(svc.query("status")["receivedBlocks"], before)
                    time.sleep(2.2)
                    with urlopen(
                        svc.info["url"] + "/v1/capabilities", timeout=2
                    ) as reply:
                        contract.validate(json.load(reply))
                    # A new subscription must negotiate even after every slot
                    # was occupied; stale audio need not publish a snapshot.
                    with websocket(svc):
                        pass

    def test_frontend_slow_reader_refresh_and_reconnect_preserve_native_output(self):
        with (
            tempfile.TemporaryDirectory(dir=ROOT / "build") as temp,
            TelemetryService() as svc,
            ExitStack() as stack,
        ):
            offdir = Path(temp) / "off"
            offdir.mkdir()
            off = native.NativePipeline(offdir, DLL)
            on = native.NativePipeline(Path(temp), DLL)
            off.prepare(480)
            on.prepare(480)
            try:
                svc.attach(on)
                # One viewer never reads again, another leaves a partial frame.
                stack.enter_context(websocket(svc, receive_buffer=1024))
                partial = stack.enter_context(websocket(svc))
                partial.sendall(b"\x89\x85a")
                healthy = stack.enter_context(websocket(svc))
                latest = -1
                for seq in range(80):
                    off.submit(*audio_packet(seq))
                    on.submit(*audio_packet(seq))
                    time.sleep(0.01)
                    svc.pump(on)
                    if seq % 8 == 7:
                        # Actual HTTP fetches and abrupt WebSocket page reloads.
                        with urlopen(
                            svc.info["url"] + "/v1/routes/native-route/layout",
                            timeout=2,
                        ) as reply:
                            contract.validate(json.load(reply))
                        with websocket(svc):
                            pass
                        snapshot = ws_message(healthy)
                        contract.validate(snapshot)
                        self.assertGreater(snapshot["telemetrySeq"], latest)
                        latest = snapshot["telemetrySeq"]
                        self.assertGreater(svc.query("status")["receivedBlocks"], 0)
                deadline = time.monotonic() + 2
                while (
                    svc.query("status")["receivedBlocks"] < 80
                    and time.monotonic() < deadline
                ):
                    svc.pump(on)
                    time.sleep(0.01)
                self.assertEqual(svc.query("status")["receivedBlocks"], 80)
                self.assertEqual(svc.query("status")["objectBlocks"], 80)
                self.assertTrue(off.finish()["passed"])
                self.assertTrue(on.finish(tap_drain=svc.pump)["passed"])
                self.assertEqual(
                    (offdir / "roar-714.f32").read_bytes(),
                    (Path(temp) / "roar-714.f32").read_bytes(),
                )
            finally:
                off.finish()
                on.finish()

    def test_fixed_port_and_conflict(self):
        with TelemetryService() as svc:
            port = int(svc.info["url"].rsplit(":", 1)[1])
            self.assertGreater(port, 0)
            with self.assertRaisesRegex(RuntimeError, f"127.0.0.1:{port}"):
                TelemetryService(http_port=port)
            self.assertIn("status", svc.query("status"))

    def test_finish_drains_after_renderer_join_before_handle_destroy(self):
        with tempfile.TemporaryDirectory(dir=ROOT / "build") as temp:
            p = native.NativePipeline(Path(temp), DLL)
            p.prepare(480)
            with TelemetryService() as svc:
                svc.attach(p)
                for seq in range(5):
                    p.submit(*audio_packet(seq))
                result = p.finish(tap_drain=svc.pump)
                self.assertTrue(result["passed"])
                self.assertEqual(result["telemetryFinalDrain"], 5)
                deadline = time.monotonic() + 2
                while (
                    svc.query("status")["objectBlocks"] < 5
                    and time.monotonic() < deadline
                ):
                    time.sleep(0.01)
                self.assertEqual(svc.query("status")["objectBlocks"], 5)

    def test_object_soundscape_actual_dll_140_slots(self):
        with tempfile.TemporaryDirectory(dir=ROOT / "build") as temp:
            p = native.NativePipeline(Path(temp), DLL, gain="apply")
            p.prepare(480)
            offdir = Path(temp) / "off"
            offdir.mkdir()
            off = native.NativePipeline(offdir, DLL, gain="apply")
            off.prepare(480)
            try:
                with TelemetryService() as svc:
                    svc.attach(p)
                    for seq in range(20):
                        types = [1] * 128 + [2 << i for i in range(12)]
                        props = b"".join(
                            struct.pack(
                                "<4I4f",
                                i + 1,
                                480,
                                typ,
                                4,
                                2.0 + i * 0.1 + seq * 0.01,
                                3.0,
                                -4.0,
                                0.5,
                            )
                            for i, typ in enumerate(types)
                        )
                        record = dict(
                            block="objects", sequence=seq, count=140, frames=[480] * 140
                        )
                        data = props + struct.pack(
                            "<" + str(140 * 480) + "f", *([0.5] * (140 * 480))
                        )
                        p.submit(record, data)
                        off.submit(record, data)
                        time.sleep(0.008)
                        svc.pump(p)
                    deadline = time.monotonic() + 3
                    while (
                        svc.query("status")["objectBlocks"] < 20
                        and time.monotonic() < deadline
                    ):
                        svc.pump(p)
                        time.sleep(0.01)
                    self.assertEqual(svc.query("status")["objectBlocks"], 20)
                    time.sleep(0.15)
                    snapshot = svc.query("snapshot")
                    contract.validate(snapshot)
                    tap = snapshot["taps"]["decoded-input"]
                    self.assertEqual(tap["quality"], "live")
                    self.assertEqual(len(tap["objects"]), 140)
                    self.assertEqual(tap["gainMode"], "applied")
                    dynamic = tap["objects"][0]
                    self.assertEqual(dynamic["meter"]["samplePeak"], 0.25)
                    self.assertAlmostEqual(
                        dynamic["spatial"]["position"][0], 2.19, places=5
                    )
                    self.assertEqual(
                        sum(o["kind"] == "dynamic" for o in tap["objects"]), 128
                    )
            finally:
                self.assertTrue(p.finish()["passed"])
                self.assertTrue(off.finish()["passed"])
            self.assertEqual(
                (Path(temp) / "roar-714.f32").read_bytes(),
                (offdir / "roar-714.f32").read_bytes(),
            )

    def test_native_eos_is_copied_before_cleanup_and_generation_changes(self):
        with tempfile.TemporaryDirectory(dir=ROOT / "build") as temp:
            p = native.NativePipeline(Path(temp), DLL, gain="apply")
            p.prepare(480)
            try:
                with TelemetryService() as svc:
                    svc.attach(p)
                    for seq, flags in enumerate((4, 8, 5)):
                        position = (
                            (999.0, 999.0, 999.0) if seq == 1 else (2.0, 3.0, -4.0)
                        )
                        data = struct.pack(
                            "<4I4f", 99, 480, 1, flags, *position, 0.5
                        ) + struct.pack("<480f", *([0.5] * 480))
                        p.submit(
                            dict(block="eos", sequence=seq, count=1, frames=[480]), data
                        )
                        time.sleep(0.01)
                        svc.pump(p)
                    deadline = time.monotonic() + 2
                    while (
                        svc.query("status")["objectBlocks"] < 3
                        and time.monotonic() < deadline
                    ):
                        svc.pump(p)
                        time.sleep(0.01)
                    time.sleep(0.15)
                    snapshot = svc.query("snapshot")
                    contract.validate(snapshot)
                    self.assertEqual(
                        snapshot["taps"]["decoded-input"]["objects"][0]["objectKey"][
                            "generation"
                        ],
                        2,
                    )
                    ended = [e for e in snapshot["events"] if e["kind"] == "ended"]
                    self.assertEqual(ended[0]["objectKey"]["generation"], 1)
                    self.assertEqual(ended[0]["spatial"]["position"], [2.0, 3.0, -4.0])
            finally:
                self.assertTrue(p.finish()["passed"])

    def test_process_http_origin_debug_and_udp_auth(self):
        with TelemetryService() as svc:
            self.assertNotEqual(svc.info["pid"], os.getpid())
            caps = json.load(urlopen(svc.info["url"] + "/v1/capabilities", timeout=2))
            contract.validate(caps)
            self.assertTrue(caps["routes"][0]["decodedInput"])
            for path in ("/internal/status", "/v1/routes/wrong/layout"):
                with self.assertRaises(HTTPError) as caught:
                    urlopen(svc.info["url"] + path, timeout=2)
                self.assertEqual(caught.exception.code, 404)
                caught.exception.close()
            with self.assertRaises(HTTPError) as caught:
                urlopen(
                    Request(
                        svc.info["url"] + "/v1/capabilities",
                        headers={"Origin": "https://untrusted.invalid"},
                    ),
                    timeout=2,
                )
            self.assertEqual(caught.exception.code, 403)
            caught.exception.close()
            svc.socket.sendto(b"x" * 32 + block(), svc.info["udp"])
            time.sleep(0.05)
            self.assertEqual(svc.query("status")["receivedBlocks"], 0)
            svc.socket.sendto(svc.secret + block(), svc.info["udp"])
            time.sleep(0.15)
            s = svc.query("snapshot")
            contract.validate(s)
            self.assertEqual(
                s["taps"]["render-ready"]["channels"][0]["meter"]["samplePeak"], 0.5
            )
            contract.validate(
                json.load(
                    urlopen(
                        svc.info["url"]
                        + "/v1/routes/native-route/history?window=600&band=all",
                        timeout=2,
                    )
                )
            )

    def test_websocket_negotiation_and_measured_snapshot(self):
        with TelemetryService() as svc:
            port = int(svc.info["url"].rsplit(":", 1)[1])
            sock = socket.create_connection(("127.0.0.1", port), timeout=2)
            self.addCleanup(sock.close)
            sock.sendall(build_upgrade_request(port))
            response = read_upgrade_response(sock, error_cls=AssertionError)
            self.assertIn(b"101", response)
            body = json.dumps(
                dict(
                    schemaVersion="0.3.0",
                    messageType="subscribe",
                    routeId="native-route",
                    mode="both",
                    publishRateHz=10,
                    bands=["all"],
                )
            ).encode()
            sock.sendall(mask_frame(1, body))
            self.assertEqual(ws_message(sock)["messageType"], "negotiated")
            svc.socket.sendto(svc.secret + block(), svc.info["udp"])
            for part in fragments(objects(count=140), 1):
                svc.socket.sendto(svc.secret + part, svc.info["udp"])
            snapshot = ws_message(sock)
            contract.validate(snapshot)
            self.assertEqual(len(snapshot["taps"]["decoded-input"]["objects"]), 140)
            self.assertEqual(snapshot["dataOrigin"], "measured")

    def test_real_dll_bridge_equivalence_and_service_crash_isolation(self):
        with tempfile.TemporaryDirectory(dir=ROOT / "build") as temp:
            offdir = Path(temp) / "off"
            ondir = Path(temp) / "on"
            offdir.mkdir()
            ondir.mkdir()
            off = native.NativePipeline(offdir, DLL)
            on = native.NativePipeline(ondir, DLL)
            off.prepare(480)
            on.prepare(480)
            svc = TelemetryService()
            try:
                self.assertFalse(off.telemetry()["poolAllocated"])
                svc.attach(on)
                for seq in range(30):
                    off.submit(*audio_packet(seq))
                    on.submit(*audio_packet(seq))
                    time.sleep(0.004)
                    svc.pump(on)
                deadline = time.monotonic() + 3
                while (
                    svc.query("status")["receivedBlocks"] < 30
                    and time.monotonic() < deadline
                ):
                    svc.pump(on)
                    time.sleep(0.01)
                self.assertEqual(svc.query("status")["receivedBlocks"], 30)
                time.sleep(0.12)
                h = svc.query("history600")
                self.assertEqual(h["coverage"]["validSamples"], 30 * 480)
                self.assertEqual(h["channels"][0]["meanSquare"], 0.25)
                svc.process.terminate()
                svc.process.join(2)
                for seq in range(30, 70):
                    off.submit(*audio_packet(seq))
                    on.submit(*audio_packet(seq))
                    time.sleep(0.002)
                self.assertEqual(svc.pump(on), 0)
                self.assertGreater(on.telemetry()["poolDroppedBlocks"], 0)
                with TelemetryService() as replacement:
                    replacement.attach(on)
                    for seq in range(70, 75):
                        off.submit(*audio_packet(seq))
                        on.submit(*audio_packet(seq))
                        time.sleep(0.004)
                        replacement.pump(on)
                    deadline = time.monotonic() + 2
                    while (
                        replacement.query("status")["receivedBlocks"] < 5
                        and time.monotonic() < deadline
                    ):
                        replacement.pump(on)
                        time.sleep(0.01)
                    h = replacement.query("history600")
                    self.assertEqual(h["streamEpoch"], 3)
                    self.assertEqual(h["coverage"]["validSamples"], 5 * 480)
                self.assertTrue(off.finish()["passed"])
                report = on.finish()
                self.assertTrue(report["passed"])
                self.assertGreater(report["telemetry"]["poolDroppedBlocks"], 0)
                self.assertEqual(
                    (offdir / "roar-714.f32").read_bytes(),
                    (ondir / "roar-714.f32").read_bytes(),
                )
            finally:
                svc.close()
                off.finish()
                on.finish()

    def test_slow_http_clients_do_not_block_ingress(self):
        with TelemetryService(debug=True) as svc:
            port = int(svc.info["url"].rsplit(":", 1)[1])
            clients = []
            try:
                for _ in range(8):
                    sock = socket.create_connection(("127.0.0.1", port), timeout=2)
                    sock.sendall(b"GET /v1/capabilities HTTP/1.1\r\n")
                    clients.append(sock)
                svc.socket.sendto(svc.secret + block(), svc.info["udp"])
                deadline = time.monotonic() + 1
                while (
                    svc.query("status")["receivedBlocks"] < 1
                    and time.monotonic() < deadline
                ):
                    time.sleep(0.01)
                self.assertEqual(svc.query("status")["receivedBlocks"], 1)
            finally:
                for sock in clients:
                    sock.close()

    def test_v1_status_liveness_probe_is_lightweight_and_tracks_live_state(self):
        with TelemetryService() as svc:
            url = svc.info["url"] + "/v1/status"
            with self.assertRaises(HTTPError) as caught:
                urlopen(url, timeout=2)
            self.assertEqual(caught.exception.code, 404)
            self.assertEqual(caught.exception.headers.get("Cache-Control"), "no-store")
            self.assertLess(len(caught.exception.read()), 512)
            caught.exception.close()

            with self.assertRaises(HTTPError) as caught:
                urlopen(
                    Request(url, headers={"Origin": "https://untrusted.invalid"}),
                    timeout=2,
                )
            self.assertEqual(caught.exception.code, 403)
            caught.exception.close()

            svc.socket.sendto(svc.secret + block(), svc.info["udp"])
            deadline = time.monotonic() + 1.0
            body = None
            headers = None
            while time.monotonic() < deadline:
                try:
                    with urlopen(
                        Request(url, headers={"Origin": "http://127.0.0.1:8865"}),
                        timeout=2,
                    ) as reply:
                        self.assertEqual(reply.status, 200)
                        body = reply.read()
                        headers = reply.headers
                        break
                except HTTPError as exc:
                    exc.close()
                    time.sleep(0.01)
            self.assertIsNotNone(body, "/v1/status did not become live")
            self.assertLess(len(body), 512)
            self.assertEqual(headers.get("Cache-Control"), "no-store")
            self.assertEqual(
                headers.get("Access-Control-Allow-Origin"), "http://127.0.0.1:8865"
            )
            self.assertEqual(headers.get("Vary"), "Origin")
            payload = json.loads(body)
            self.assertEqual(payload["status"], "live")

            time.sleep(0.35)
            with self.assertRaises(HTTPError) as caught:
                urlopen(url, timeout=2)
            self.assertEqual(caught.exception.code, 404)
            caught.exception.close()

    def test_http_snapshot_caches_bytes_and_status_probe_never_encodes_snapshot(self):
        parent, child = multiprocessing.Pipe()
        secret = b"S" * 32
        encoded_messages = []
        real_encode = telemetry_service.encode
        # Hold freshness constant across the HTTP requests even when the CI
        # worker is descheduled longer than the live window. Exercise expiry
        # explicitly after checking byte reuse.
        now = 0.0
        engine = telemetry_service.SoundscapeEngine(clock=lambda: now)

        def spy_encode(value):
            if isinstance(value, dict):
                encoded_messages.append(value.get("messageType"))
            return real_encode(value)

        with (
            mock.patch.object(telemetry_service, "encode", side_effect=spy_encode),
            mock.patch.object(
                telemetry_service, "SoundscapeEngine", return_value=engine
            ),
        ):
            worker = threading.Thread(
                target=telemetry_service.run,
                args=(child, secret, ("http://127.0.0.1:8865",), False, 0),
                daemon=True,
            )
            worker.start()
            udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                self.assertTrue(parent.poll(5), "Telemetry thread startup timeout")
                info = parent.recv()
                self.assertNotIn("error", info)

                udp.sendto(secret + block(seq=0), info["udp"])
                for part in fragments(objects(count=140), 1):
                    udp.sendto(secret + part, info["udp"])
                deadline = time.monotonic() + 2.0
                while time.monotonic() < deadline:
                    parent.send("status")
                    self.assertTrue(parent.poll(2))
                    counts = parent.recv()
                    if counts["receivedBlocks"] == counts["objectBlocks"] == 1:
                        break
                    time.sleep(0.01)
                else:
                    self.fail("Did not receive both tap blocks")
                now = 0.11
                deadline = time.monotonic() + 2.0
                snapshot = None
                while time.monotonic() < deadline:
                    parent.send("snapshot")
                    self.assertTrue(parent.poll(2))
                    snapshot = parent.recv()
                    if snapshot is not None:
                        break
                    time.sleep(0.01)
                self.assertIsNotNone(snapshot, "Snapshot was not flushed")
                # Flush pre-encodes the snapshot once outside the lock before publishing.
                self.assertEqual(encoded_messages.count("snapshot"), 1)

                encoded_messages.clear()

                # /v1/status must return 200 with <512 bytes and never encode engine.latest
                with urlopen(info["url"] + "/v1/status", timeout=2) as reply:
                    self.assertEqual(reply.status, 200)
                    status_body = reply.read()
                    self.assertEqual(reply.headers.get("Cache-Control"), "no-store")
                self.assertLess(len(status_body), 512)
                self.assertEqual(json.loads(status_body)["status"], "live")
                self.assertNotIn("snapshot", encoded_messages)

                # Two consecutive GET /v1/routes/native-route/snapshot calls must return
                # identical pre-encoded bytes without calling encode() under the lock.
                snap_url = info["url"] + "/v1/routes/native-route/snapshot"
                with urlopen(
                    Request(snap_url, headers={"Origin": "http://127.0.0.1:8865"}),
                    timeout=2,
                ) as first:
                    self.assertEqual(first.status, 200)
                    first_bytes = first.read()
                    self.assertEqual(first.headers.get("Cache-Control"), "no-store")
                    self.assertEqual(
                        first.headers.get("Access-Control-Allow-Origin"),
                        "http://127.0.0.1:8865",
                    )
                with urlopen(snap_url, timeout=2) as second:
                    self.assertEqual(second.status, 200)
                    second_bytes = second.read()
                    self.assertEqual(second.headers.get("Cache-Control"), "no-store")
                self.assertEqual(first_bytes, second_bytes)
                decoded = contract.validate(json.loads(first_bytes))
                self.assertEqual(len(decoded["taps"]["decoded-input"]["objects"]), 140)
                self.assertEqual(encoded_messages.count("snapshot"), 0)
                now = 0.251
                with self.assertRaises(HTTPError) as stale:
                    urlopen(snap_url, timeout=2)
                with stale.exception as error:
                    self.assertEqual(error.code, 404)
            finally:
                udp.close()
                try:
                    parent.send("stop")
                    if parent.poll(2):
                        parent.recv()
                except OSError:
                    pass
                parent.close()
                child.close()
                worker.join(timeout=5)

    def test_flush_validates_and_encodes_snapshot_outside_global_lock(self):
        parent, child = multiprocessing.Pipe()
        secret = b"L" * 32
        service_lock = threading.Lock()
        validate_lock_states = []
        encode_lock_states = []
        real_validate = contract.validate
        real_encode = telemetry_service.encode

        def spy_validate(message):
            if isinstance(message, dict) and message.get("messageType") == "snapshot":
                validate_lock_states.append(service_lock.locked())
            return real_validate(message)

        def spy_encode(value):
            if isinstance(value, dict) and value.get("messageType") == "snapshot":
                encode_lock_states.append(service_lock.locked())
            return real_encode(value)

        with (
            mock.patch.object(
                telemetry_service, "_new_lock", return_value=service_lock
            ) as lock_factory,
            mock.patch.object(contract, "validate", side_effect=spy_validate),
            mock.patch.object(telemetry_service, "encode", side_effect=spy_encode),
        ):
            worker = threading.Thread(
                target=telemetry_service.run,
                args=(child, secret, ("http://127.0.0.1:8865",), True, 0),
                daemon=True,
            )
            worker.start()
            udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                self.assertTrue(parent.poll(5), "Telemetry thread startup timeout")
                info = parent.recv()
                self.assertNotIn("error", info)

                udp.sendto(secret + block(seq=0), info["udp"])
                for part in fragments(objects(count=128), 1):
                    udp.sendto(secret + part, info["udp"])
                deadline = time.monotonic() + 2.0
                snapshot = None
                while time.monotonic() < deadline:
                    parent.send("snapshot")
                    self.assertTrue(parent.poll(2))
                    snapshot = parent.recv()
                    if snapshot is not None:
                        break
                    time.sleep(0.01)
                self.assertIsNotNone(snapshot, "Snapshot was not flushed")
                lock_factory.assert_called_once_with()
                self.assertEqual(validate_lock_states, [False])
                self.assertEqual(encode_lock_states, [False])
            finally:
                udp.close()
                try:
                    parent.send("stop")
                    if parent.poll(2):
                        parent.recv()
                except OSError:
                    pass
                parent.close()
                child.close()
                worker.join(timeout=5)

    def test_snapshot_validation_is_gated_by_debug_and_metering_runs_unlocked(self):
        for debug in (False, True):
            with self.subTest(debug=debug):
                parent, child = multiprocessing.Pipe()
                secret = b"D" * 32
                service_lock = threading.Lock()
                validate_calls = []
                meter_lock_states = []
                real_validate = contract.validate
                from metering import Metering

                real_rows = Metering.rows

                def spy_validate(message):
                    if (
                        isinstance(message, dict)
                        and message.get("messageType") == "snapshot"
                    ):
                        validate_calls.append(service_lock.locked())
                    return real_validate(message)

                def spy_rows(meter_self, raw, first, stride, count):
                    meter_lock_states.append(service_lock.locked())
                    return real_rows(meter_self, raw, first, stride, count)

                with (
                    mock.patch.object(
                        telemetry_service, "_new_lock", return_value=service_lock
                    ),
                    mock.patch.object(contract, "validate", side_effect=spy_validate),
                    mock.patch.object(
                        Metering, "rows", autospec=True, side_effect=spy_rows
                    ),
                ):
                    worker = threading.Thread(
                        target=telemetry_service.run,
                        args=(child, secret, ("http://127.0.0.1:8865",), debug, 0),
                        daemon=True,
                    )
                    worker.start()
                    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                    try:
                        self.assertTrue(
                            parent.poll(5), "Telemetry thread startup timeout"
                        )
                        info = parent.recv()
                        self.assertNotIn("error", info)

                        udp.sendto(secret + block(seq=0), info["udp"])
                        for part in fragments(objects(count=4), 1):
                            udp.sendto(secret + part, info["udp"])
                        deadline = time.monotonic() + 2.0
                        snapshot = None
                        while time.monotonic() < deadline:
                            parent.send("snapshot")
                            self.assertTrue(parent.poll(2))
                            snapshot = parent.recv()
                            if snapshot is not None:
                                break
                            time.sleep(0.01)
                        self.assertIsNotNone(snapshot, "Snapshot was not flushed")
                        real_validate(snapshot)
                        if debug:
                            self.assertEqual(validate_calls, [False])
                        else:
                            self.assertEqual(validate_calls, [])
                        self.assertGreaterEqual(len(meter_lock_states), 2)
                        self.assertTrue(
                            all(locked is False for locked in meter_lock_states)
                        )
                    finally:
                        udp.close()
                        try:
                            parent.send("stop")
                            if parent.poll(2):
                                parent.recv()
                        except OSError:
                            pass
                        parent.close()
                        child.close()
                        worker.join(timeout=5)

    def test_history_builds_and_validates_outside_global_lock_and_is_debug_gated(self):
        from soundscape import SoundscapeEngine

        for debug in (False, True):
            with self.subTest(debug=debug):
                parent, child = multiprocessing.Pipe()
                secret = b"H" * 32
                service_lock = threading.Lock()
                snapshot_lock_states = []
                build_lock_states = []
                validate_lock_states = []
                real_snapshot_history = SoundscapeEngine.snapshot_history
                real_build_history = SoundscapeEngine.build_history
                real_validate = contract.validate

                def spy_snapshot_history(engine_self, window=600, band="all"):
                    snapshot_lock_states.append(service_lock.locked())
                    return real_snapshot_history(engine_self, window=window, band=band)

                def spy_build_history(engine_self, snapshot):
                    build_lock_states.append(service_lock.locked())
                    return real_build_history(engine_self, snapshot)

                def spy_validate(message):
                    if (
                        isinstance(message, dict)
                        and message.get("messageType") == "history"
                    ):
                        validate_lock_states.append(service_lock.locked())
                    return real_validate(message)

                with (
                    mock.patch.object(
                        telemetry_service, "_new_lock", return_value=service_lock
                    ),
                    mock.patch.object(
                        SoundscapeEngine,
                        "snapshot_history",
                        autospec=True,
                        side_effect=spy_snapshot_history,
                    ),
                    mock.patch.object(
                        SoundscapeEngine,
                        "build_history",
                        autospec=True,
                        side_effect=spy_build_history,
                    ),
                    mock.patch.object(contract, "validate", side_effect=spy_validate),
                ):
                    worker = threading.Thread(
                        target=telemetry_service.run,
                        args=(child, secret, ("http://127.0.0.1:8865",), debug, 0),
                        daemon=True,
                    )
                    worker.start()
                    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                    try:
                        self.assertTrue(
                            parent.poll(5), "Telemetry thread startup timeout"
                        )
                        info = parent.recv()
                        self.assertNotIn("error", info)

                        udp.sendto(secret + block(seq=0), info["udp"])
                        deadline = time.monotonic() + 2.0
                        while time.monotonic() < deadline:
                            parent.send("status")
                            self.assertTrue(parent.poll(2))
                            if parent.recv()["receivedBlocks"] >= 1:
                                break
                            time.sleep(0.01)

                        # HTTP /v1/routes/native-route/history?window=3600&band=all
                        history_url = (
                            info["url"]
                            + "/v1/routes/native-route/history?window=3600&band=all"
                        )
                        with urlopen(history_url, timeout=2) as response:
                            self.assertEqual(response.status, 200)
                            http_history = json.load(response)
                        real_validate(http_history)
                        self.assertEqual(
                            http_history["meterRevision"],
                            "linear-v2-object-and-output",
                        )
                        self.assertEqual(http_history["coverage"]["validSamples"], 480)

                        # IPC history3600
                        parent.send("history3600")
                        self.assertTrue(parent.poll(2))
                        ipc_history = parent.recv()
                        real_validate(ipc_history)
                        self.assertEqual(
                            ipc_history["meterRevision"],
                            "linear-v2-object-and-output",
                        )
                        self.assertEqual(ipc_history["coverage"]["validSamples"], 480)

                        # Invalid query parameters still return HTTP 400
                        with self.assertRaises(HTTPError) as bad_query:
                            urlopen(
                                info["url"]
                                + "/v1/routes/native-route/history?window=601&band=all",
                                timeout=2,
                            )
                        with bad_query.exception as error:
                            self.assertEqual(error.code, 400)

                        # snapshot_history ran under lock (2 valid + 1 invalid HTTP),
                        # build_history ran unlocked for both valid queries.
                        self.assertEqual(snapshot_lock_states, [True, True, True])
                        self.assertEqual(build_lock_states, [False, False])
                        if debug:
                            self.assertEqual(validate_lock_states, [False, False])
                        else:
                            self.assertEqual(validate_lock_states, [])
                    finally:
                        udp.close()
                        try:
                            parent.send("stop")
                            if parent.poll(2):
                                parent.recv()
                        except OSError:
                            pass
                        parent.close()
                        child.close()
                        worker.join(timeout=5)

    def test_http_history_cache_hits_and_invalidates_on_state_or_clock_changes(self):
        from soundscape import SoundscapeEngine

        parent, child = multiprocessing.Pipe()
        secret = b"C" * 32
        fixed_since_base_us = [None]
        snapshot_calls = []
        build_calls = []
        real_snapshot_history = SoundscapeEngine.snapshot_history
        real_build_history = SoundscapeEngine.build_history
        real_us = SoundscapeEngine.us

        def spy_snapshot_history(engine_self, window=600, band="all"):
            snapshot_calls.append((window, band))
            return real_snapshot_history(engine_self, window=window, band=band)

        def spy_build_history(engine_self, snapshot):
            build_calls.append((snapshot["window"], snapshot["band"]))
            return real_build_history(engine_self, snapshot)

        def controlled_us(engine_self):
            if fixed_since_base_us[0] is not None:
                return engine_self.base + fixed_since_base_us[0]
            return real_us(engine_self)

        with (
            mock.patch.object(
                SoundscapeEngine,
                "snapshot_history",
                autospec=True,
                side_effect=spy_snapshot_history,
            ),
            mock.patch.object(
                SoundscapeEngine,
                "build_history",
                autospec=True,
                side_effect=spy_build_history,
            ),
            mock.patch.object(
                SoundscapeEngine,
                "us",
                autospec=True,
                side_effect=controlled_us,
            ),
        ):
            worker = threading.Thread(
                target=telemetry_service.run,
                args=(child, secret, ("http://127.0.0.1:8865",), False, 0),
                daemon=True,
            )
            worker.start()
            udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                self.assertTrue(parent.poll(5), "Telemetry thread startup timeout")
                info = parent.recv()
                self.assertNotIn("error", info)

                def wait_received(expected):
                    deadline = time.monotonic() + 2.0
                    while time.monotonic() < deadline:
                        parent.send("status")
                        self.assertTrue(parent.poll(2))
                        if parent.recv()["receivedBlocks"] >= expected:
                            return
                        time.sleep(0.01)
                    self.fail(f"Timed out waiting for {expected} received blocks")

                def fetch_raw(query):
                    url = info["url"] + "/v1/routes/native-route/history?" + query
                    with urlopen(url, timeout=2) as response:
                        self.assertEqual(response.status, 200)
                        return response.read()

                # 1. Ingest block 0; two identical window=600 queries hit cache on 2nd.
                udp.sendto(secret + block(seq=0, epoch=1), info["udp"])
                wait_received(1)

                body_600_a = fetch_raw("window=600&band=all")
                body_600_b = fetch_raw("window=600&band=all")
                self.assertEqual(body_600_a, body_600_b)
                self.assertEqual(len(snapshot_calls), 1)
                self.assertEqual(len(build_calls), 1)
                self.assertEqual(
                    json.loads(body_600_a)["coverage"]["validSamples"], 480
                )

                # 2. Distinct window=3600 misses once, then hits cache.
                body_3600_a = fetch_raw("window=3600&band=all")
                body_3600_b = fetch_raw("window=3600&band=all")
                self.assertEqual(body_3600_a, body_3600_b)
                self.assertEqual(len(snapshot_calls), 2)
                self.assertEqual(len(build_calls), 2)

                # 3. New block in same epoch invalidates cache immediately.
                udp.sendto(secret + block(seq=1, epoch=1), info["udp"])
                wait_received(2)

                body_600_c = fetch_raw("window=600&band=all")
                self.assertEqual(len(snapshot_calls), 3)
                self.assertEqual(len(build_calls), 3)
                self.assertEqual(
                    json.loads(body_600_c)["coverage"]["validSamples"], 960
                )

                # 4. Epoch rollover invalidates cache immediately.
                udp.sendto(secret + block(seq=0, epoch=3), info["udp"])
                wait_received(3)

                body_600_d = fetch_raw("window=600&band=all")
                parsed_d = json.loads(body_600_d)
                self.assertEqual(len(snapshot_calls), 4)
                self.assertEqual(len(build_calls), 4)
                self.assertEqual(parsed_d["streamEpoch"], 3)
                self.assertEqual(parsed_d["coverage"]["validSamples"], 480)

                # 5. Clock-driven window shift past all retained buckets invalidates cache,
                #    and consecutive stale-window requests within the same 1s min_tag bucket
                #    build only once even as engine.us() advances microsecond-by-microsecond.
                fixed_since_base_us[0] = 1_200_100_000
                body_600_stale_a = fetch_raw("window=600&band=all")
                parsed_stale = json.loads(body_600_stale_a)
                self.assertEqual(len(snapshot_calls), 5)
                self.assertEqual(len(build_calls), 5)
                self.assertIsNone(parsed_stale["actualRangeUs"])
                self.assertEqual(parsed_stale["coverage"]["validSamples"], 0)

                fixed_since_base_us[0] = 1_200_100_001
                body_600_stale_b = fetch_raw("window=600&band=all")
                fixed_since_base_us[0] = 1_200_999_999
                body_600_stale_c = fetch_raw("window=600&band=all")
                self.assertEqual(body_600_stale_b, body_600_stale_a)
                self.assertEqual(body_600_stale_c, body_600_stale_a)
                self.assertEqual(len(snapshot_calls), 5)
                self.assertEqual(len(build_calls), 5)

                # Crossing the next 1s min_tag boundary rebuilds once, then hits cache again.
                fixed_since_base_us[0] = 1_201_000_001
                body_600_stale_next_a = fetch_raw("window=600&band=all")
                self.assertEqual(len(snapshot_calls), 6)
                self.assertEqual(len(build_calls), 6)
                self.assertNotEqual(body_600_stale_next_a, body_600_stale_a)

                fixed_since_base_us[0] = 1_201_500_000
                body_600_stale_next_b = fetch_raw("window=600&band=all")
                self.assertEqual(body_600_stale_next_b, body_600_stale_next_a)
                self.assertEqual(len(snapshot_calls), 6)
                self.assertEqual(len(build_calls), 6)
            finally:
                udp.close()
                try:
                    parent.send("stop")
                    if parent.poll(2):
                        parent.recv()
                except OSError:
                    pass
                parent.close()
                child.close()
                worker.join(timeout=5)

    def test_coalesced_subscribe_and_ping_replies_promptly(self):
        subscribe_body = json.dumps(
            dict(
                schemaVersion="0.3.0",
                messageType="subscribe",
                routeId="native-route",
                mode="both",
                publishRateHz=10,
                bands=["all"],
            )
        ).encode()

        with TelemetryService() as svc:
            port = int(svc.info["url"].rsplit(":", 1)[1])

            # Case 1: coalesced subscribe + Ping after upgrade
            with websocket(svc, subscribe=False) as sock:
                sock.settimeout(1.0)
                started = time.monotonic()
                sock.sendall(
                    mask_frame(1, subscribe_body) + mask_frame(9, b"ping-coalesced")
                )
                op1, body1 = read_frame(sock)
                op2, body2 = read_frame(sock)
                elapsed = time.monotonic() - started
                self.assertEqual(op1, 1)
                self.assertEqual(json.loads(body1)["messageType"], "negotiated")
                self.assertEqual(op2, 10)
                self.assertEqual(body2, b"ping-coalesced")
                self.assertLess(elapsed, 0.5)

            # Case 2: HTTP upgrade + subscribe + Ping + Close all pipelined together
            with socket.create_connection(("127.0.0.1", port), timeout=1.0) as sock:
                upgrade = build_upgrade_request(port)
                started = time.monotonic()
                sock.sendall(
                    upgrade
                    + mask_frame(1, subscribe_body)
                    + mask_frame(9, b"pipelined")
                    + mask_frame(8, struct.pack("!H", 1000))
                )
                response = read_upgrade_response(sock, error_cls=AssertionError)
                self.assertTrue(response.startswith(b"HTTP/1.1 101 "))
                op1, body1 = read_frame(sock)
                op2, body2 = read_frame(sock)
                op3, body3 = read_frame(sock)
                elapsed = time.monotonic() - started
                self.assertEqual(op1, 1)
                self.assertEqual(json.loads(body1)["messageType"], "negotiated")
                self.assertEqual(op2, 10)
                self.assertEqual(body2, b"pipelined")
                self.assertEqual(op3, 8)
                self.assertEqual(body3, struct.pack("!H", 1000))
                self.assertLess(elapsed, 0.5)

    def test_coalesced_subscribe_and_close_releases_slots_across_many_clients(self):
        subscribe_body = json.dumps(
            dict(
                schemaVersion="0.3.0",
                messageType="subscribe",
                routeId="native-route",
                mode="both",
                publishRateHz=10,
                bands=["all"],
            )
        ).encode()
        coalesced_close = mask_frame(1, subscribe_body) + mask_frame(
            8, struct.pack("!H", 1000)
        )

        with TelemetryService() as svc:
            # 10 sequential clients keep sockets open after Close handshake to prove
            # BoundedSemaphore(8) slots are released immediately by the Close frame.
            with ExitStack() as stack:
                for _ in range(10):
                    sock = stack.enter_context(websocket(svc, subscribe=False))
                    sock.settimeout(1.0)
                    sock.sendall(coalesced_close)
                    op1, body1 = read_frame(sock)
                    op2, body2 = read_frame(sock)
                    self.assertEqual(op1, 1)
                    self.assertEqual(json.loads(body1)["messageType"], "negotiated")
                    self.assertEqual(op2, 8)
                    self.assertEqual(body2, struct.pack("!H", 1000))
                with urlopen(svc.info["url"] + "/v1/capabilities", timeout=2) as reply:
                    self.assertEqual(reply.status, 200)
                    contract.validate(json.load(reply))

            # Concurrent batches exceeding the 8-slot cap must also release cleanly.
            errors = []

            def run_client():
                try:
                    with websocket(svc, subscribe=False) as sock:
                        sock.settimeout(2.0)
                        sock.sendall(coalesced_close)
                        op1, body1 = read_frame(sock)
                        op2, _ = read_frame(sock)
                        if op1 != 1 or json.loads(body1)["messageType"] != "negotiated":
                            raise AssertionError("Negotiation failed")
                        if op2 != 8:
                            raise AssertionError(f"Expected close frame, got {op2}")
                except BaseException as exc:
                    errors.append(exc)

            for _ in range(2):
                threads = [threading.Thread(target=run_client) for _ in range(6)]
                for thread in threads:
                    thread.start()
                for thread in threads:
                    thread.join(timeout=5)
                self.assertEqual(errors, [])

            # Protocol error frames across >8 clients must also release slots promptly.
            coalesced_bad = mask_frame(1, subscribe_body) + mask_frame(2, b"bad")
            for _ in range(10):
                with websocket(svc, subscribe=False) as sock:
                    sock.settimeout(1.0)
                    sock.sendall(coalesced_bad)
                    op1, _ = read_frame(sock)
                    op2, body2 = read_frame(sock)
                    self.assertEqual(op1, 1)
                    self.assertEqual(op2, 8)
                    self.assertEqual(struct.unpack("!H", body2[:2])[0], 1008)

            with urlopen(svc.info["url"] + "/v1/capabilities", timeout=2) as reply:
                self.assertEqual(reply.status, 200)
                contract.validate(json.load(reply))

    def test_websocket_rejects_unsupported_schema_version(self):
        with TelemetryService() as svc:
            with urlopen(svc.info["url"] + "/v1/capabilities", timeout=2) as reply:
                caps = contract.validate(json.load(reply))
                self.assertEqual(caps["schemaVersion"], "0.3.0")
            with websocket(svc, subscribe=False) as sock:
                sock.settimeout(1.0)
                body = json.dumps(
                    dict(
                        schemaVersion="0.2.0",
                        messageType="subscribe",
                        routeId="native-route",
                        mode="both",
                        publishRateHz=10,
                        bands=["all"],
                    )
                ).encode()
                sock.sendall(mask_frame(1, body))
                opcode, payload = read_frame(sock)
                self.assertEqual(opcode, 8)
                self.assertEqual(struct.unpack("!H", payload[:2])[0], 1008)

    def test_host_and_sec_fetch_site_validation(self):
        def send_raw(port, raw_request):
            with socket.create_connection(("127.0.0.1", port), timeout=2) as sock:
                sock.sendall(raw_request.encode("ascii"))
                raw = bytearray()
                while b"\r\n\r\n" not in raw:
                    chunk = sock.recv(4096)
                    if not chunk:
                        break
                    raw.extend(chunk)
                head_end = raw.find(b"\r\n\r\n")
                head = bytes(raw[:head_end]) if head_end != -1 else bytes(raw)
                body = bytearray(raw[head_end + 4 :]) if head_end != -1 else bytearray()
                lines = head.decode("iso-8859-1").split("\r\n")
                status = int(lines[0].split(" ", 2)[1])
                headers = {}
                for line in lines[1:]:
                    if ":" in line:
                        k, v = line.split(":", 1)
                        headers[k.strip().lower()] = v.strip()
                content_length = (
                    int(headers["content-length"])
                    if "content-length" in headers
                    else None
                )
                while content_length is None or len(body) < content_length:
                    chunk = sock.recv(4096)
                    if not chunk:
                        break
                    body.extend(chunk)
            return status, headers, json.loads(bytes(body))

        with tempfile.TemporaryDirectory() as observed:
            (Path(observed) / "telemetry-routing.json").write_text(
                json.dumps({"unifiedSlotProfile": "testProfile"}),
                encoding="utf-8",
            )
            parent, child = multiprocessing.Pipe()
            secret = b"H" * 32
            worker = threading.Thread(
                target=telemetry_service.run,
                args=(
                    child,
                    secret,
                    ("http://127.0.0.1:8767", "http://127.0.0.1:8865"),
                    False,
                    0,
                    "7.1.4",
                    observed,
                ),
                daemon=True,
            )
            worker.start()
            try:
                self.assertTrue(parent.poll(5), "Telemetry thread startup timeout")
                info = parent.recv()
                self.assertNotIn("error", info)
                port = int(info["url"].rsplit(":", 1)[1])

                for path in (
                    "/v1/capabilities",
                    "/v1/routes/native-route/signal-path",
                ):
                    status, _, body = send_raw(
                        port,
                        f"GET {path} HTTP/1.1\r\n"
                        f"Host: rebind.example:{port}\r\n"
                        f"Connection: close\r\n\r\n",
                    )
                    self.assertEqual(status, 403)
                    self.assertEqual(body, {"error": "host-denied"})

                # Missing, bare, wrong-port, and duplicate Host headers are denied.
                bad_host_requests = [
                    "GET /v1/capabilities HTTP/1.1\r\nConnection: close\r\n\r\n",
                    "GET /v1/capabilities HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
                    f"GET /v1/capabilities HTTP/1.1\r\nHost: 127.0.0.1:{port + 1}\r\nConnection: close\r\n\r\n",
                    f"GET /v1/capabilities HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
                ]
                for raw_req in bad_host_requests:
                    status, _, body = send_raw(port, raw_req)
                    self.assertEqual(status, 403)
                    self.assertEqual(body, {"error": "host-denied"})

                # WebSocket upgrade with non-loopback Host is denied before upgrade.
                key = base64.b64encode(os.urandom(16)).decode()
                status, _, body = send_raw(
                    port,
                    f"GET /v1/telemetry HTTP/1.1\r\n"
                    f"Host: rebind.example:{port}\r\n"
                    f"Origin: http://127.0.0.1:8767\r\n"
                    f"Upgrade: websocket\r\n"
                    f"Connection: Upgrade\r\n"
                    f"Sec-WebSocket-Version: 13\r\n"
                    f"Sec-WebSocket-Key: {key}\r\n\r\n",
                )
                self.assertEqual(status, 403)
                self.assertEqual(body, {"error": "host-denied"})

                # Valid loopback Host values succeed (case-insensitive).
                for valid_host in (
                    f"127.0.0.1:{port}",
                    f"localhost:{port}",
                    f"LOCALHOST:{port}",
                    f"[::1]:{port}",
                ):
                    status, _, body = send_raw(
                        port,
                        f"GET /v1/capabilities HTTP/1.1\r\n"
                        f"Host: {valid_host}\r\n"
                        f"Connection: close\r\n\r\n",
                    )
                    self.assertEqual(status, 200)
                    contract.validate(body)

                status, _, body = send_raw(
                    port,
                    f"GET /v1/routes/native-route/signal-path HTTP/1.1\r\n"
                    f"Host: 127.0.0.1:{port}\r\n"
                    f"Connection: close\r\n\r\n",
                )
                self.assertEqual(status, 200)
                self.assertEqual(body["unifiedSlotProfile"], "testProfile")

                # Sec-Fetch-Site: cross-site is denied unless Origin is allowed.
                status, _, body = send_raw(
                    port,
                    f"GET /v1/capabilities HTTP/1.1\r\n"
                    f"Host: 127.0.0.1:{port}\r\n"
                    f"Sec-Fetch-Site: cross-site\r\n"
                    f"Connection: close\r\n\r\n",
                )
                self.assertEqual(status, 403)
                self.assertEqual(body, {"error": "origin-denied"})

                status, _, body = send_raw(
                    port,
                    f"GET /v1/capabilities HTTP/1.1\r\n"
                    f"Host: 127.0.0.1:{port}\r\n"
                    f"Origin: https://evil.example\r\n"
                    f"Sec-Fetch-Site: cross-site\r\n"
                    f"Connection: close\r\n\r\n",
                )
                self.assertEqual(status, 403)
                self.assertEqual(body, {"error": "origin-denied"})

                # Allowed Origin with Sec-Fetch-Site: cross-site succeeds with CORS.
                status, headers, body = send_raw(
                    port,
                    f"GET /v1/capabilities HTTP/1.1\r\n"
                    f"Host: 127.0.0.1:{port}\r\n"
                    f"Origin: http://127.0.0.1:8767\r\n"
                    f"Sec-Fetch-Site: cross-site\r\n"
                    f"Connection: close\r\n\r\n",
                )
                self.assertEqual(status, 200)
                self.assertEqual(
                    headers.get("access-control-allow-origin"),
                    "http://127.0.0.1:8767",
                )
                self.assertEqual(headers.get("vary"), "Origin")
                contract.validate(body)
            finally:
                try:
                    parent.send("stop")
                    if parent.poll(2):
                        parent.recv()
                except OSError:
                    pass
                parent.close()
                child.close()
                worker.join(timeout=5)

    def test_permessage_deflate_negotiation_wire_budget_and_guardrails(self):
        def mask_frame(opcode, body, rsv=0, mask=b"abcd"):
            head = bytes([0x80 | rsv | opcode])
            if len(body) < 126:
                head += bytes([0x80 | len(body)])
            else:
                head += b"\xfe" + struct.pack("!H", len(body))
            return head + mask + bytes(v ^ mask[i % 4] for i, v in enumerate(body))

        def read_raw_frame(sock):
            def exact(n):
                data = b""
                while len(data) < n:
                    chunk = sock.recv(n - len(data))
                    if not chunk:
                        raise AssertionError("WebSocket closed")
                    data += chunk
                return data

            a, b = exact(2)
            size = b & 127
            if size == 126:
                size = struct.unpack("!H", exact(2))[0]
            elif size == 127:
                size = struct.unpack("!Q", exact(8))[0]
            return a, exact(size)

        def connect_ws(port, extensions=None):
            sock = socket.create_connection(("127.0.0.1", port), timeout=2)
            key = base64.b64encode(os.urandom(16)).decode()
            extra = (
                f"Sec-WebSocket-Extensions: {extensions}\r\n"
                if extensions is not None
                else ""
            )
            sock.sendall(
                (
                    f"GET /v1/telemetry HTTP/1.1\r\n"
                    f"Host: 127.0.0.1:{port}\r\n"
                    f"Origin: http://127.0.0.1:8865\r\n"
                    f"Upgrade: websocket\r\n"
                    f"Connection: Upgrade\r\n"
                    f"Sec-WebSocket-Version: 13\r\n"
                    f"Sec-WebSocket-Key: {key}\r\n"
                    f"{extra}\r\n"
                ).encode()
            )
            raw = b""
            while not raw.endswith(b"\r\n\r\n"):
                chunk = sock.recv(1)
                if not chunk:
                    sock.close()
                    raise AssertionError("Upgrade closed")
                raw += chunk
            lines = raw.decode("iso-8859-1").split("\r\n")
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    k, v = line.split(":", 1)
                    headers[k.strip().lower()] = v.strip()
            return sock, lines[0], headers

        subscribe_bytes = json.dumps(
            dict(
                schemaVersion="0.3.0",
                messageType="subscribe",
                routeId="native-route",
                mode="both",
                publishRateHz=10,
                bands=["all"],
            )
        ).encode()

        # Direct helper checks for RFC 7692 negotiation and 4,096-byte cap.
        self.assertTrue(
            telemetry_service.negotiate_permessage_deflate(
                ["permessage-deflate; client_max_window_bits"]
            )
        )
        self.assertTrue(
            telemetry_service.negotiate_permessage_deflate(
                [
                    "permessage-deflate; server_max_window_bits=9, "
                    "permessage-deflate; server_no_context_takeover"
                ]
            )
        )
        self.assertFalse(
            telemetry_service.negotiate_permessage_deflate(
                ["permessage-deflate; server_max_window_bits=12"]
            )
        )
        self.assertFalse(
            telemetry_service.negotiate_permessage_deflate(
                ["permessage-deflate; unknown_param=1"]
            )
        )
        exact_4k = b"a" * 4096
        self.assertEqual(
            telemetry_service.inflate_payload(
                telemetry_service.deflate_payload(exact_4k), 4096
            ),
            exact_4k,
        )
        over_4k = telemetry_service.deflate_payload(b"a" * 4097)
        with self.assertRaises(ValueError):
            telemetry_service.inflate_payload(over_4k, 4096)
        with self.assertRaises(ValueError):
            telemetry_service.inflate_payload(b"\xff\xff\xff", 4096)

        with TelemetryService() as svc:
            port = int(svc.info["url"].rsplit(":", 1)[1])

            # 1. Handshake negotiation, compressed client subscribe, Ping/Pong/Close
            # control frames uncompressed, and 140-object + 160-object wire budget.
            with ExitStack() as stack:
                sock, status_line, headers = connect_ws(
                    port, "permessage-deflate; client_max_window_bits"
                )
                stack.enter_context(sock)
                self.assertIn(" 101 ", status_line)
                self.assertEqual(
                    headers.get("sec-websocket-extensions"),
                    "permessage-deflate; server_no_context_takeover; client_no_context_takeover",
                )
                compressed_sub = telemetry_service.deflate_payload(subscribe_bytes)
                sock.sendall(mask_frame(1, compressed_sub, rsv=0x40))
                first_byte, neg_payload = read_raw_frame(sock)
                self.assertEqual(first_byte, 0x81)
                self.assertEqual(json.loads(neg_payload)["messageType"], "negotiated")

                # Control frame replies must never set RSV1.
                sock.sendall(mask_frame(9, b"pong-check"))
                pong_byte, pong_payload = read_raw_frame(sock)
                self.assertEqual(pong_byte, 0x8A)
                self.assertEqual(pong_payload, b"pong-check")

                for seq, count in enumerate((140, 160), start=1):
                    svc.socket.sendto(svc.secret + block(seq=seq), svc.info["udp"])
                    for part in fragments(objects(seq=seq, count=count), seq):
                        svc.socket.sendto(svc.secret + part, svc.info["udp"])
                    frame_byte, wire_payload = read_raw_frame(sock)
                    self.assertEqual(frame_byte, 0xC1)
                    self.assertLessEqual(
                        len(wire_payload),
                        25000,
                        f"{count}-object compressed frame exceeded 25,000 B (500 KB/s at 20 Hz)",
                    )
                    inflated = zlib.decompressobj(wbits=-15).decompress(
                        wire_payload + b"\x00\x00\xff\xff"
                    )
                    snapshot = json.loads(inflated)
                    contract.validate(snapshot)
                    self.assertEqual(
                        len(snapshot["taps"]["decoded-input"]["objects"]), count
                    )
                    self.assertEqual(snapshot["schemaVersion"], "0.3.0")

                sock.sendall(mask_frame(8, struct.pack("!H", 1000)))
                close_byte, close_payload = read_raw_frame(sock)
                self.assertEqual(close_byte, 0x88)
                self.assertEqual(close_payload, struct.pack("!H", 1000))

            # 2. Unsupported offer falls back to uncompressed handshake.
            with ExitStack() as stack:
                sock, status_line, headers = connect_ws(
                    port, "permessage-deflate; server_max_window_bits=12"
                )
                stack.enter_context(sock)
                self.assertIn(" 101 ", status_line)
                self.assertNotIn("sec-websocket-extensions", headers)
                sock.sendall(mask_frame(1, subscribe_bytes))
                first_byte, neg_payload = read_raw_frame(sock)
                self.assertEqual(first_byte, 0x81)
                self.assertEqual(json.loads(neg_payload)["messageType"], "negotiated")

            # 3. Regression guards: RSV1 on control frame, RSV2/RSV3 on any frame,
            # RSV1 without negotiation, and >4,096-byte zip-bomb client frame.
            zip_bomb = telemetry_service.deflate_payload(b"A" * 8192)
            self.assertLess(len(zip_bomb), 256)
            reject_cases = [
                (
                    "rsv1-on-control",
                    "permessage-deflate",
                    mask_frame(9, b"x", rsv=0x40),
                    True,
                ),
                (
                    "rsv2-on-text",
                    "permessage-deflate",
                    mask_frame(1, subscribe_bytes, rsv=0x20),
                    False,
                ),
                (
                    "rsv3-on-text",
                    "permessage-deflate",
                    mask_frame(1, subscribe_bytes, rsv=0x10),
                    False,
                ),
                (
                    "rsv1-without-extension",
                    None,
                    mask_frame(1, compressed_sub, rsv=0x40),
                    False,
                ),
                (
                    "oversized-decompressed",
                    "permessage-deflate",
                    mask_frame(1, zip_bomb, rsv=0x40),
                    False,
                ),
            ]
            for name, ext, bad_frame, after_subscribe in reject_cases:
                with self.subTest(case=name):
                    sock, status_line, _ = connect_ws(port, ext)
                    try:
                        self.assertIn(" 101 ", status_line)
                        if after_subscribe:
                            sock.sendall(mask_frame(1, subscribe_bytes))
                            fb, _ = read_raw_frame(sock)
                            self.assertEqual(fb, 0x81)
                        sock.sendall(bad_frame)
                        close_byte, close_payload = read_raw_frame(sock)
                        if after_subscribe and close_byte == 0xC1:
                            close_byte, close_payload = read_raw_frame(sock)
                        self.assertEqual(close_byte, 0x88)
                        self.assertEqual(
                            struct.unpack("!H", close_payload[:2])[0], 1008
                        )
                    finally:
                        sock.close()

    def test_permessage_deflate_caches_single_compressed_snapshot_across_subscribers(
        self,
    ):
        parent, child = multiprocessing.Pipe()
        secret = b"Z" * 32
        now = 0.0
        engine = telemetry_service.SoundscapeEngine(clock=lambda: now)
        deflate_calls = []
        real_deflate = telemetry_service.deflate_payload

        def spy_deflate(data):
            deflate_calls.append(len(data))
            return real_deflate(data)

        def read_raw_frame(sock):
            def exact(n):
                data = b""
                while len(data) < n:
                    chunk = sock.recv(n - len(data))
                    if not chunk:
                        raise AssertionError("WebSocket closed")
                    data += chunk
                return data

            a, b = exact(2)
            size = b & 127
            if size == 126:
                size = struct.unpack("!H", exact(2))[0]
            elif size == 127:
                size = struct.unpack("!Q", exact(8))[0]
            return a, exact(size)

        def open_subscriber(port, deflate):
            sock = socket.create_connection(("127.0.0.1", port), timeout=2)
            key = base64.b64encode(os.urandom(16)).decode()
            ext = "Sec-WebSocket-Extensions: permessage-deflate\r\n" if deflate else ""
            sock.sendall(
                (
                    f"GET /v1/telemetry HTTP/1.1\r\n"
                    f"Host: 127.0.0.1:{port}\r\n"
                    f"Origin: http://127.0.0.1:8865\r\n"
                    f"Upgrade: websocket\r\n"
                    f"Connection: Upgrade\r\n"
                    f"Sec-WebSocket-Version: 13\r\n"
                    f"Sec-WebSocket-Key: {key}\r\n"
                    f"{ext}\r\n"
                ).encode()
            )
            raw = b""
            while not raw.endswith(b"\r\n\r\n"):
                raw += sock.recv(1)
            self.assertIn(b" 101 ", raw)
            body = json.dumps(
                dict(
                    schemaVersion="0.3.0",
                    messageType="subscribe",
                    routeId="native-route",
                    mode="both",
                    publishRateHz=10,
                    bands=["all"],
                )
            ).encode()
            mask = b"abcd"
            sock.sendall(
                b"\x81\xfe"
                + struct.pack("!H", len(body))
                + mask
                + bytes(v ^ mask[i % 4] for i, v in enumerate(body))
            )
            fb, neg = read_raw_frame(sock)
            self.assertEqual(fb, 0x81)
            self.assertEqual(json.loads(neg)["messageType"], "negotiated")
            return sock

        with (
            mock.patch.object(
                telemetry_service, "deflate_payload", side_effect=spy_deflate
            ),
            mock.patch.object(
                telemetry_service, "SoundscapeEngine", return_value=engine
            ),
        ):
            worker = threading.Thread(
                target=telemetry_service.run,
                args=(child, secret, ("http://127.0.0.1:8865",), False, 0),
                daemon=True,
            )
            worker.start()
            udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                self.assertTrue(parent.poll(5), "Telemetry thread startup timeout")
                info = parent.recv()
                self.assertNotIn("error", info)
                port = int(info["url"].rsplit(":", 1)[1])

                udp.sendto(secret + block(seq=0), info["udp"])
                for part in fragments(objects(count=140), 1):
                    udp.sendto(secret + part, info["udp"])
                deadline = time.monotonic() + 2.0
                while time.monotonic() < deadline:
                    parent.send("status")
                    self.assertTrue(parent.poll(2))
                    counts = parent.recv()
                    if counts["receivedBlocks"] == counts["objectBlocks"] == 1:
                        break
                    time.sleep(0.01)
                now = 0.11
                deadline = time.monotonic() + 2.0
                while time.monotonic() < deadline:
                    parent.send("snapshot")
                    self.assertTrue(parent.poll(2))
                    if parent.recv() is not None:
                        break
                    time.sleep(0.01)

                # Uncompressed subscriber does not trigger deflation.
                with open_subscriber(port, deflate=False) as plain:
                    fb, raw_payload = read_raw_frame(plain)
                    self.assertEqual(fb, 0x81)
                    self.assertEqual(len(deflate_calls), 0)
                    contract.validate(json.loads(raw_payload))

                # First compressed subscriber deflates once; second reuses cache.
                with (
                    open_subscriber(port, deflate=True) as first,
                ):
                    fb1, comp1 = read_raw_frame(first)
                    self.assertEqual(fb1, 0xC1)
                    self.assertEqual(len(deflate_calls), 1)
                    with open_subscriber(port, deflate=True) as second:
                        fb2, comp2 = read_raw_frame(second)
                        self.assertEqual(fb2, 0xC1)
                        self.assertEqual(comp1, comp2)
                        self.assertEqual(len(deflate_calls), 1)
            finally:
                udp.close()
                try:
                    parent.send("stop")
                    if parent.poll(2):
                        parent.recv()
                except OSError:
                    pass
                parent.close()
                child.close()
                worker.join(timeout=5)

    def test_binaspect_http_and_websocket_parity_v1_v2_pose_transitions_and_expiry(
        self,
    ):
        parent, child = multiprocessing.Pipe()
        secret = b"B" * 32
        now = [10.0]
        reports = telemetry_service._SignalReports(lambda: now[0])

        def read_raw_frame(sock):
            def exact(n):
                data = b""
                while len(data) < n:
                    chunk = sock.recv(n - len(data))
                    if not chunk:
                        raise AssertionError("WebSocket closed")
                    data += chunk
                return data

            a, b = exact(2)
            size = b & 127
            if size == 126:
                size = struct.unpack("!H", exact(2))[0]
            elif size == 127:
                size = struct.unpack("!Q", exact(8))[0]
            return a, exact(size)

        def open_binaspect_subscriber(port, deflate):
            sock = socket.create_connection(("127.0.0.1", port), timeout=2)
            sock.settimeout(3.0)
            key = base64.b64encode(os.urandom(16)).decode()
            ext = "Sec-WebSocket-Extensions: permessage-deflate\r\n" if deflate else ""
            sock.sendall(
                (
                    f"GET /v1/telemetry HTTP/1.1\r\n"
                    f"Host: 127.0.0.1:{port}\r\n"
                    f"Origin: http://127.0.0.1:8865\r\n"
                    f"Upgrade: websocket\r\n"
                    f"Connection: Upgrade\r\n"
                    f"Sec-WebSocket-Version: 13\r\n"
                    f"Sec-WebSocket-Key: {key}\r\n"
                    f"{ext}\r\n"
                ).encode()
            )
            raw = b""
            while not raw.endswith(b"\r\n\r\n"):
                raw += sock.recv(1)
            self.assertIn(b" 101 ", raw)
            body = json.dumps(
                dict(
                    schemaVersion="0.3.0",
                    messageType="subscribe",
                    routeId="native-route",
                    mode="both",
                    publishRateHz=10,
                    bands=["all"],
                    binaspect=True,
                )
            ).encode()
            sock.sendall(mask_frame(1, body))
            fb, neg = read_raw_frame(sock)
            self.assertEqual(fb, 0x81)
            self.assertEqual(json.loads(neg)["messageType"], "negotiated")
            return sock

        with mock.patch.object(
            telemetry_service, "_SignalReports", return_value=reports
        ):
            worker = threading.Thread(
                target=telemetry_service.run,
                args=(child, secret, ("http://127.0.0.1:8865",), True, 0),
                daemon=True,
            )
            worker.start()
            udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                self.assertTrue(parent.poll(10), "Telemetry thread startup timeout")
                info = parent.recv()
                self.assertNotIn("error", info)
                port = int(info["url"].rsplit(":", 1)[1])
                http_url = f"{info['url']}/v1/routes/native-route/binaspect"

                def fetch_http():
                    with urlopen(http_url, timeout=5) as reply:
                        return reply.read()

                with (
                    open_binaspect_subscriber(port, deflate=False) as plain,
                    open_binaspect_subscriber(port, deflate=True) as compressed,
                ):
                    for packet, expected_seq, expected_version, expected_pose in (
                        (_binaspect(1, version=1), 1, 1, (True, False)),
                        (_binaspect(2, version=2, flags=0x21), 2, 2, (True, False)),
                        (
                            _binaspect(
                                2, version=2, flags=0x22, pose=(float("nan"),) * 7
                            ),
                            2,
                            2,
                            (False, True),
                        ),
                    ):
                        udp.sendto(secret + packet, info["udp"])
                        fb_plain, raw_plain = read_raw_frame(plain)
                        fb_comp, raw_comp = read_raw_frame(compressed)
                        self.assertEqual(fb_plain, 0x81)
                        self.assertEqual(fb_comp, 0xC1)
                        inflated = telemetry_service.inflate_payload(raw_comp, 65536)
                        self.assertEqual(inflated, raw_plain)
                        http_bytes = fetch_http()
                        self.assertEqual(http_bytes, raw_plain)
                        msg = json.loads(raw_plain)
                        contract.validate(msg)
                        self.assertEqual(msg["sequence"], expected_seq)
                        self.assertEqual(msg["version"], expected_version)
                        self.assertEqual(
                            (msg["poseValid"], msg["poseStale"]), expected_pose
                        )

                # Expiry after 2.5 seconds returns HTTP 404.
                now[0] = 12.5
                with self.assertRaises(HTTPError) as caught:
                    urlopen(http_url, timeout=5)
                self.assertEqual(caught.exception.code, 404)
                caught.exception.close()
            finally:
                udp.close()
                try:
                    parent.send("stop")
                    if parent.poll(2):
                        parent.recv()
                except OSError:
                    pass
                parent.close()
                child.close()
                worker.join(timeout=5)

    def test_binaspect_websocket_caches_encode_and_deflate_across_subscribers(self):
        parent, child = multiprocessing.Pipe()
        secret = b"C" * 32
        reports = telemetry_service._SignalReports(lambda: 10.0)
        binaspect_encode_calls = []
        deflate_calls = []
        real_encode = telemetry_service.encode
        real_deflate = telemetry_service.deflate_payload

        def spy_encode(value):
            if isinstance(value, dict) and value.get("messageType") == "binaspect":
                binaspect_encode_calls.append(value["sequence"])
            return real_encode(value)

        def spy_deflate(data):
            deflate_calls.append(len(data))
            return real_deflate(data)

        def read_raw_frame(sock):
            def exact(n):
                data = b""
                while len(data) < n:
                    chunk = sock.recv(n - len(data))
                    if not chunk:
                        raise AssertionError("WebSocket closed")
                    data += chunk
                return data

            a, b = exact(2)
            size = b & 127
            if size == 126:
                size = struct.unpack("!H", exact(2))[0]
            elif size == 127:
                size = struct.unpack("!Q", exact(8))[0]
            return a, exact(size)

        def open_binaspect_subscriber(port, deflate):
            sock = socket.create_connection(("127.0.0.1", port), timeout=2)
            sock.settimeout(3.0)
            key = base64.b64encode(os.urandom(16)).decode()
            ext = "Sec-WebSocket-Extensions: permessage-deflate\r\n" if deflate else ""
            sock.sendall(
                (
                    f"GET /v1/telemetry HTTP/1.1\r\n"
                    f"Host: 127.0.0.1:{port}\r\n"
                    f"Origin: http://127.0.0.1:8865\r\n"
                    f"Upgrade: websocket\r\n"
                    f"Connection: Upgrade\r\n"
                    f"Sec-WebSocket-Version: 13\r\n"
                    f"Sec-WebSocket-Key: {key}\r\n"
                    f"{ext}\r\n"
                ).encode()
            )
            raw = b""
            while not raw.endswith(b"\r\n\r\n"):
                raw += sock.recv(1)
            self.assertIn(b" 101 ", raw)
            body = json.dumps(
                dict(
                    schemaVersion="0.3.0",
                    messageType="subscribe",
                    routeId="native-route",
                    mode="both",
                    publishRateHz=10,
                    bands=["all"],
                    binaspect=True,
                )
            ).encode()
            sock.sendall(mask_frame(1, body))
            fb, neg = read_raw_frame(sock)
            self.assertEqual(fb, 0x81)
            self.assertEqual(json.loads(neg)["messageType"], "negotiated")
            return sock

        with (
            mock.patch.object(
                telemetry_service, "_SignalReports", return_value=reports
            ),
            mock.patch.object(telemetry_service, "encode", side_effect=spy_encode),
            mock.patch.object(
                telemetry_service, "deflate_payload", side_effect=spy_deflate
            ),
            mock.patch.object(
                copy,
                "deepcopy",
                side_effect=AssertionError("copy.deepcopy must not run"),
            ),
        ):
            worker = threading.Thread(
                target=telemetry_service.run,
                args=(child, secret, ("http://127.0.0.1:8865",), False, 0),
                daemon=True,
            )
            worker.start()
            udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                self.assertTrue(parent.poll(10), "Telemetry thread startup timeout")
                info = parent.recv()
                self.assertNotIn("error", info)
                port = int(info["url"].rsplit(":", 1)[1])

                udp.sendto(secret + _binaspect(5, version=2, flags=0x21), info["udp"])
                deadline = time.monotonic() + 5.0
                while reports.binaspect() is None:
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.01)

                # Uncompressed subscriber encodes once and does not deflate.
                with open_binaspect_subscriber(port, deflate=False) as plain:
                    fb_plain, raw_plain = read_raw_frame(plain)
                    self.assertEqual(fb_plain, 0x81)
                    self.assertEqual(len(binaspect_encode_calls), 1)
                    self.assertEqual(len(deflate_calls), 0)

                    # HTTP endpoint reuses the cached raw envelope bytes.
                    with urlopen(
                        f"{info['url']}/v1/routes/native-route/binaspect", timeout=5
                    ) as reply:
                        self.assertEqual(reply.read(), raw_plain)
                    self.assertEqual(len(binaspect_encode_calls), 1)
                    self.assertEqual(len(deflate_calls), 0)

                    # First compressed subscriber deflates once; second reuses both caches.
                    with open_binaspect_subscriber(port, deflate=True) as first:
                        fb1, comp1 = read_raw_frame(first)
                        self.assertEqual(fb1, 0xC1)
                        self.assertEqual(len(binaspect_encode_calls), 1)
                        self.assertEqual(len(deflate_calls), 1)
                        self.assertEqual(
                            telemetry_service.inflate_payload(comp1, 65536), raw_plain
                        )
                        with open_binaspect_subscriber(port, deflate=True) as second:
                            fb2, comp2 = read_raw_frame(second)
                            self.assertEqual(fb2, 0xC1)
                            self.assertEqual(comp1, comp2)
                            self.assertEqual(len(binaspect_encode_calls), 1)
                            self.assertEqual(len(deflate_calls), 1)

                            # Unchanged publish ticks skip encoding and deflation.
                            time.sleep(0.25)
                            self.assertEqual(len(binaspect_encode_calls), 1)
                            self.assertEqual(len(deflate_calls), 1)
            finally:
                udp.close()
                try:
                    parent.send("stop")
                    if parent.poll(2):
                        parent.recv()
                except OSError:
                    pass
                parent.close()
                child.close()
                worker.join(timeout=5)

    def test_http_responses_send_connection_close_and_release_socket_promptly(self):
        with TelemetryService() as svc:
            port = int(svc.info["url"].rsplit(":", 1)[1])
            with socket.create_connection(("127.0.0.1", port), timeout=2) as sock:
                sock.settimeout(1.5)
                sock.sendall(
                    (
                        f"GET /v1/capabilities HTTP/1.1\r\n"
                        f"Host: 127.0.0.1:{port}\r\n"
                        f"Connection: keep-alive\r\n"
                        f"\r\n"
                    ).encode()
                )
                started = time.monotonic()
                chunks = []
                while True:
                    chunk = sock.recv(4096)
                    if not chunk:
                        break
                    chunks.append(chunk)
                elapsed = time.monotonic() - started
                raw = b"".join(chunks)
                head, body = raw.split(b"\r\n\r\n", 1)
                headers = {
                    line.split(":", 1)[0].strip().lower(): line.split(":", 1)[1].strip()
                    for line in head.decode("ascii").split("\r\n")[1:]
                    if ":" in line
                }
                self.assertTrue(head.startswith(b"HTTP/1.1 200 "))
                self.assertEqual(headers.get("connection", "").lower(), "close")
                self.assertEqual(headers.get("cache-control", "").lower(), "no-store")
                contract.validate(json.loads(body))
                # Must close promptly instead of holding the slot for the 2s timeout.
                self.assertLess(elapsed, 1.0)

    def test_http_probes_stay_responsive_under_concurrent_websockets_and_http_sockets(
        self,
    ):
        def wait_live(svc):
            deadline = time.monotonic() + 2.0
            while time.monotonic() < deadline:
                if svc.query("status")["status"] == "live":
                    return
                time.sleep(0.01)
            self.fail("Telemetry service did not reach live state")

        def assert_probes_succeed(url, count=5):
            for _ in range(count):
                with urlopen(url + "/v1/status", timeout=2) as reply:
                    self.assertEqual(reply.status, 200)
                    self.assertEqual(
                        reply.headers.get("Connection", "").lower(), "close"
                    )
                    self.assertEqual(json.load(reply)["status"], "live")
                with urlopen(url + "/v1/capabilities", timeout=2) as reply:
                    self.assertEqual(reply.status, 200)
                    self.assertEqual(
                        reply.headers.get("Connection", "").lower(), "close"
                    )
                    contract.validate(json.load(reply))

        with TelemetryService() as svc:
            stop_feed = threading.Event()

            def feed_live():
                seq = 0
                while not stop_feed.is_set():
                    try:
                        svc.socket.sendto(svc.secret + block(seq=seq), svc.info["udp"])
                    except OSError:
                        break
                    seq += 1
                    stop_feed.wait(0.025)

            feeder = threading.Thread(target=feed_live, daemon=True)
            feeder.start()
            try:
                wait_live(svc)
                port = int(svc.info["url"].rsplit(":", 1)[1])

                # Scenario A: 4 active WebSocket subscribers + 4 concurrent idle HTTP/1.1 sockets.
                with ExitStack() as stack:
                    for _ in range(4):
                        stack.enter_context(websocket(svc))
                    for _ in range(4):
                        idle = stack.enter_context(
                            socket.create_connection(("127.0.0.1", port), timeout=2)
                        )
                        idle.sendall(b"GET /v1/capabilities HTTP/1.1\r\n")
                    assert_probes_succeed(svc.info["url"], count=6)

                # Scenario B: 8 active WebSocket subscribers, then full WebSocket pool cap.
                with ExitStack() as stack:
                    for _ in range(8):
                        stack.enter_context(websocket(svc))
                    assert_probes_succeed(svc.info["url"], count=6)

                    remaining = telemetry_service.WEBSOCKET_CONNECTION_SLOTS - 8
                    for _ in range(remaining):
                        stack.enter_context(websocket(svc))
                    assert_probes_succeed(svc.info["url"], count=6)
            finally:
                stop_feed.set()
                feeder.join(timeout=2.0)

    def test_pool_saturation_returns_http_503_with_server_busy_and_recovers(self):
        def read_http_response(sock):
            sock.settimeout(2.0)
            chunks = []
            while True:
                chunk = sock.recv(4096)
                if not chunk:
                    break
                chunks.append(chunk)
            raw = b"".join(chunks)
            head, body = raw.split(b"\r\n\r\n", 1)
            lines = head.decode("ascii").split("\r\n")
            headers = {
                line.split(":", 1)[0].strip().lower(): line.split(":", 1)[1].strip()
                for line in lines[1:]
                if ":" in line
            }
            return lines[0], headers, json.loads(body)

        with TelemetryService() as svc:
            port = int(svc.info["url"].rsplit(":", 1)[1])

            # 1. Saturate the WebSocket pool and verify the next upgrade gets HTTP 503.
            with ExitStack() as stack:
                ws_sockets = [
                    stack.enter_context(websocket(svc))
                    for _ in range(telemetry_service.WEBSOCKET_CONNECTION_SLOTS)
                ]
                with socket.create_connection(
                    ("127.0.0.1", port), timeout=2
                ) as overflow:
                    overflow.sendall(build_upgrade_request(port))
                    status_line, headers, payload = read_http_response(overflow)
                self.assertTrue(status_line.startswith("HTTP/1.1 503 "))
                self.assertEqual(headers.get("connection", "").lower(), "close")
                self.assertEqual(headers.get("cache-control", "").lower(), "no-store")
                self.assertEqual(headers.get("retry-after"), "1")
                self.assertEqual(payload, {"error": "server-busy"})

                # HTTP pool remains available while WebSocket pool is full.
                with urlopen(svc.info["url"] + "/v1/capabilities", timeout=2) as reply:
                    self.assertEqual(reply.status, 200)
                    contract.validate(json.load(reply))

                # Closing one WebSocket frees a slot for a new subscriber.
                ws_sockets[0].close()
                deadline = time.monotonic() + 2.0
                reconnected = False
                while time.monotonic() < deadline:
                    try:
                        with websocket(svc):
                            reconnected = True
                            break
                    except AssertionError:
                        time.sleep(0.02)
                self.assertTrue(reconnected)

            # 2. Saturate the HTTP pool and verify the next HTTP request gets HTTP 503.
            with ExitStack() as stack:
                for _ in range(telemetry_service.HTTP_CONNECTION_SLOTS):
                    idle = stack.enter_context(
                        socket.create_connection(("127.0.0.1", port), timeout=2)
                    )
                    idle.sendall(b"GET /v1/capabilities HTTP/1.1\r\n")
                # Wait briefly so the accept loop processes all idle sockets.
                time.sleep(0.1)
                started = time.monotonic()
                with socket.create_connection(
                    ("127.0.0.1", port), timeout=2
                ) as overflow:
                    overflow.sendall(
                        (
                            f"GET /v1/capabilities HTTP/1.1\r\n"
                            f"Host: 127.0.0.1:{port}\r\n"
                            f"Connection: close\r\n"
                            f"\r\n"
                        ).encode()
                    )
                    status_line, headers, payload = read_http_response(overflow)
                elapsed = time.monotonic() - started
                self.assertTrue(status_line.startswith("HTTP/1.1 503 "))
                self.assertEqual(headers.get("connection", "").lower(), "close")
                self.assertEqual(headers.get("cache-control", "").lower(), "no-store")
                self.assertEqual(headers.get("retry-after"), "1")
                self.assertEqual(payload, {"error": "server-busy"})
                self.assertLess(elapsed, 1.0)

                # Delayed client send after connect must also read 503 cleanly (no RST).
                with socket.create_connection(
                    ("127.0.0.1", port), timeout=2
                ) as delayed:
                    time.sleep(0.01)
                    delayed.sendall(
                        (
                            f"GET /v1/status HTTP/1.1\r\n"
                            f"Host: 127.0.0.1:{port}\r\n"
                            f"Connection: close\r\n"
                            f"\r\n"
                        ).encode()
                    )
                    status_line, headers, payload = read_http_response(delayed)
                self.assertTrue(status_line.startswith("HTTP/1.1 503 "))
                self.assertEqual(headers.get("connection", "").lower(), "close")
                self.assertEqual(headers.get("cache-control", "").lower(), "no-store")
                self.assertEqual(headers.get("retry-after"), "1")
                self.assertEqual(payload, {"error": "server-busy"})

            # After the idle HTTP sockets close, HTTP probes recover cleanly.
            deadline = time.monotonic() + 2.5
            recovered = False
            while time.monotonic() < deadline:
                try:
                    with urlopen(
                        svc.info["url"] + "/v1/capabilities", timeout=2
                    ) as reply:
                        if reply.status == 200:
                            contract.validate(json.load(reply))
                            recovered = True
                            break
                except HTTPError as exc:
                    if exc.code != 503:
                        raise
                    time.sleep(0.02)
            self.assertTrue(recovered)

    def test_busy_closer_rejects_without_blocking_accept_loop(self):
        # Unit test: _BusyCloser.reject must return immediately even when peers
        # never send FIN and drain_timeout is long, while still delivering 503.
        closer = telemetry_service._BusyCloser(max_pending=8, drain_timeout=0.4)
        listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        listener.bind(("127.0.0.1", 0))
        listener.listen(16)
        port = listener.getsockname()[1]
        clients = []
        try:
            started = time.monotonic()
            for _ in range(10):
                client = socket.create_connection(("127.0.0.1", port), timeout=2)
                client.settimeout(2.0)
                server_side, _ = listener.accept()
                clients.append(client)
                closer.reject(server_side)
            reject_elapsed = time.monotonic() - started
            # 10 synchronous 0.4s drains would take >= 4.0s.
            self.assertLess(reject_elapsed, 0.35)

            for client in clients:
                chunks = []
                while True:
                    chunk = client.recv(4096)
                    if not chunk:
                        break
                    chunks.append(chunk)
                raw = b"".join(chunks)
                head, body = raw.split(b"\r\n\r\n", 1)
                self.assertTrue(head.startswith(b"HTTP/1.1 503 "))
                self.assertEqual(json.loads(body), {"error": "server-busy"})
        finally:
            for client in clients:
                try:
                    client.close()
                except OSError:
                    pass
            listener.close()
            closer.close()

        # Integration test: under HTTP saturation, 16 clients that keep their
        # write half open (no FIN) must still receive 503 without stalling the
        # accept loop behind 16 * 50ms = 800ms of synchronous drains.
        with TelemetryService() as svc:
            svc_port = int(svc.info["url"].rsplit(":", 1)[1])
            with ExitStack() as stack:
                for _ in range(telemetry_service.HTTP_CONNECTION_SLOTS):
                    idle = stack.enter_context(
                        socket.create_connection(("127.0.0.1", svc_port), timeout=2)
                    )
                    idle.sendall(b"GET /v1/capabilities HTTP/1.1\r\n")
                time.sleep(0.1)

                started = time.monotonic()
                rejected = []
                for _ in range(16):
                    sock = stack.enter_context(
                        socket.create_connection(("127.0.0.1", svc_port), timeout=2)
                    )
                    sock.settimeout(2.0)
                    rejected.append(sock)
                for sock in rejected:
                    chunks = []
                    while True:
                        chunk = sock.recv(4096)
                        if not chunk:
                            break
                        chunks.append(chunk)
                    raw = b"".join(chunks)
                    head, body = raw.split(b"\r\n\r\n", 1)
                    self.assertTrue(head.startswith(b"HTTP/1.1 503 "))
                    self.assertEqual(json.loads(body), {"error": "server-busy"})
                elapsed = time.monotonic() - started
                self.assertLess(elapsed, 0.65)


class EpochTests(unittest.TestCase):
    def test_switch_between_independent_native_pipelines_accepts_sequence_restart(self):
        # Isolated renderers and random-port service; no Hook or audio device.
        with tempfile.TemporaryDirectory(dir=ROOT / "build") as tmp:
            a = Path(tmp) / "a"
            b = Path(tmp) / "b"
            a.mkdir()
            b.mkdir()
            pipelines = [native.NativePipeline(a, DLL), native.NativePipeline(b, DLL)]
            for p in pipelines:
                p.prepare(480)
            try:
                with TelemetryService() as svc:
                    previous = None
                    for step, (p, start) in enumerate(
                        ((pipelines[0], 0), (pipelines[1], 0), (pipelines[0], 12))
                    ):
                        if previous is not None:
                            previous.set_telemetry(False)
                        svc.attach(p)
                        for seq in range(start, start + 12):
                            p.submit(*audio_packet(seq))
                            time.sleep(0.004)
                            svc.pump(p)
                        deadline = time.monotonic() + 3
                        while (
                            svc.query("status")["receivedBlocks"] < (step + 1) * 12
                            and time.monotonic() < deadline
                        ):
                            svc.pump(p)
                            time.sleep(0.01)
                        self.assertEqual(
                            svc.query("status")["receivedBlocks"], (step + 1) * 12
                        )
                        time.sleep(0.15)
                        snapshot = svc.query("snapshot")
                        self.assertEqual(snapshot["streamEpoch"], step * 2 + 1)
                        self.assertGreaterEqual(
                            snapshot["sourceSequenceRange"]["start"], start
                        )
                        previous = p
                    self.assertEqual(svc.query("status")["reorderedBlocks"], 0)
                    self.assertEqual(svc.query("status")["invalidBlocks"], 0)
            finally:
                for p in pipelines:
                    self.assertTrue(p.finish()["passed"])


if __name__ == "__main__":
    unittest.main()
