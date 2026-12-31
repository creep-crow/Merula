# Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Isolated HTTP contract tests; never starts a capture/renderer/ASIO session."""

import argparse
import hashlib
import http.client
import http.server
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time

PLAYBACK_APPLY_BASE_KEYS = {
    "id",
    "path",
    "exists",
    "revision",
    "config",
    "validationError",
    "validationErrorDetail",
    "formDefaults",
    "apply",
    "appliedLive",
    "pendingLive",
    "activeConfigurationRevision",
    "pendingConfigurationRevision",
    "dspReloadError",
}
DSP_APPLY_RESPONSE_KEYS = PLAYBACK_APPLY_BASE_KEYS | {"soloActive"}
TRANSIENT_DSP_APPLY_RESPONSE_KEYS = DSP_APPLY_RESPONSE_KEYS | {"transient"}
PRESET_ACTIVATION_RESPONSE_KEYS = PLAYBACK_APPLY_BASE_KEYS | {
    "preset",
    "requiresRestart",
    "liveCompatible",
}


def check_headphone_errors(request, headers, revision, saved_path):
    """Saving or applying invalid settings must identify the same field and never write."""
    sink = {
        "outputBackend": "wasapi",
        "wasapi": {
            "endpointId": "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}"
        },
    }
    headphones = {**sink, "renderer": "binaural"}
    lsac = {"enabled": True, "filterFile": "C:/studio/filter.nbf"}
    loudness = {
        "referenceSplDb": 80,
        "levels": [
            {"splDb": 30, "lowDb": 4, "highDb": 1},
            {"splDb": 80, "lowDb": 0, "highDb": 0},
        ],
    }
    original = saved_path.read_bytes()

    def reject(changes, error, field, *, solo=None, expect_expected=True):
        payload = {"revision": revision, "config": {**headphones, **changes}}
        if solo is not None:
            payload["solo"] = solo
        for method, endpoint in (
            ("PUT", "/api/web/config/playback"),
            ("POST", "/api/web/dsp/apply"),
        ):
            if solo is not None and method == "PUT":
                continue
            status, body, _ = request(method, endpoint, json.dumps(payload), headers)
            detail = json.loads(body)
            assert status == 400 and detail["error"] == error, (changes, status, detail)
            assert detail["field"] == field, (changes, detail)
            if expect_expected:
                assert detail["expected"], (changes, detail)
            else:
                assert detail["expected"] is None, (changes, detail)
            assert saved_path.read_bytes() == original

    for field, value in (
        ("enabled", False),
        ("hoaOrder", 5),
        ("hoaOrder", "4"),
        ("headRadiusMm", 123),
        ("maxDirectObjects", 65),
        ("externalization", 1.01),
        ("rt60MidS", 0),
        ("drrFrontProtectDb", 25),
        ("drrFrComp", 1.01),
        ("drrFrComp", -0.01),
        ("preferenceTiltDbPerOct", -1.25),
        ("preferenceTiltDbPerOct", 0.65),
        ("lfeGainDb", 12),
        ("mode", 2),
        ("decoder", "MagLsPc"),
        ("decoder", 1),
        ("decoder", "0"),
        ("nearFieldDvf", 1),
        ("nearFieldDvf", "false"),
        ("sofaFile", list(b"C:/head.sofa")),
    ):
        reject(
            {"binaural": {field: value}}, "InvalidBinauralConfig", f"binaural.{field}"
        )
    reject(
        {"binaural": {"crossfeed": {"itdUs": 460}}},
        "InvalidBinauralConfig",
        "binaural.crossfeed.itdUs",
    )
    reject(
        {"binaural": {"roomDimsM": [3, 0, 5]}},
        "InvalidBinauralConfig",
        "binaural.roomDimsM.1",
    )
    reject(
        {"binaural": {"roomDimsM": [1, 5, 2.8]}},
        "InvalidBinauralConfig",
        "binaural.roomDimsM.0",
    )
    reject(
        {"binaural": {"roomDimsM": [3, 3, 3]}},
        "InvalidBinauralConfig",
        "binaural.roomDimsM",
    )
    reject(
        {"binaural": {"roomDimsM": [10, 10, 3]}},
        "InvalidBinauralConfig",
        "binaural.roomDimsM",
    )
    reject({"binaural": {"mode": "brir"}}, "BinauralBrirRequired", "binaural.brirFile")
    reject(
        {"binaural": {"headTracking": {"enabled": True}}},
        "ExternalTrackerUnavailable",
        "binaural.headTracking.enabled",
    )
    reject(
        {"binaural": {"headTracking": {"source": 0}}},
        "InvalidBinauralConfig",
        "binaural.headTracking.source",
    )
    for settings, field in (
        ({"enabled": 1}, "enabled"),
        ({"source": "0"}, "source"),
        ({"enabled": True, "source": "opentrack", "port": 9000}, "port"),
        ({"port": 65536}, "port"),
        ({"invertAxes": 8}, "invertAxes"),
        ({"enabled": True, "source": "usb-imu"}, "serialPort"),
        ({"enabled": True, "source": "midi"}, "midiDevice"),
        ({"midiDevice": 5}, "midiDevice"),
        ({"midiDevice": r"\\?\usb#" + "测" * 341}, "midiDevice"),
        ({"serialPort": "2"}, "serialPort"),
        ({"serialPort": 0}, "serialPort"),
        ({"oscPath": "/bad//path"}, "oscPath"),
        ({"oscPath": "/q/*"}, "oscPath"),
        ({"oscPath": "/q\n"}, "oscPath"),
        ({"oscPath": list(b"/q")}, "oscPath"),
    ):
        reject(
            {"binaural": {"headTracking": settings}},
            "InvalidBinauralConfig",
            f"binaural.headTracking.{field}",
        )
    reject(
        {"lsac": lsac},
        "BinauralConflictsWithLsac",
        "lsac.enabled",
        expect_expected=False,
    )
    reject(
        {"notebookFilterFile": "C:/studio/old.nbf"},
        "BinauralConflictsWithLsac",
        "notebookFilterFile",
        expect_expected=False,
    )
    reject(
        {"notebookVirtualBass": {}},
        "BinauralConflictsWithLsac",
        "notebookVirtualBass",
        expect_expected=False,
    )
    for rate in (32000, 47999.9, "96000", None):
        reject({"sampleRate": rate}, "InvalidBinauralSampleRate", "sampleRate")
    for db in (0.125, -60.1, "-6", True, None):
        reject(
            {
                "sourcePolicy": "unified",
                "pcmCapture": {"enabled": True, "stereoGainDb": db},
            },
            "InvalidStereoGainDb",
            "pcmCapture.stereoGainDb",
        )
    reject(
        {
            "sourcePolicy": "unified",
            "pcmCapture": {"enabled": True, "allowPaddedStereo": 1},
        },
        "InvalidPaddedStereo",
        "pcmCapture.allowPaddedStereo",
    )
    for field, value in (
        ("outputBackend", "aoip"),
        ("outputLayout", "5.1.4"),
        ("channelOrder", "dvs-speakers"),
    ):
        reject({field: value}, "BinauralRequiresStereo", field, expect_expected=False)
    for field, path in (
        ("sofaFile", r"\\server\profiles\a.sofa"),
        ("sofaFile", "D:/studio/wrong.wav"),
        ("brirFile", "D:/studio/room.wav:stream.wav"),
        ("brirFile", "relative.wav"),
        ("brirFile", "D:/studio/room.sofa:stream.sofa"),
        ("brirFile", "D:/studio/../room.sofa"),
    ):
        reject(
            {"binaural": {field: path}},
            "InvalidDesktopPlaybackPath",
            f"binaural.{field}",
        )
    for key, values in (
        ("trim", [1]),
        ("delayFrames", [0]),
        ("mute", [True]),
        ("invert", [False]),
    ):
        reject(
            {"outputProcessing": {key: values}},
            "InvalidCalibrationChannelCount",
            f"outputProcessing.{key}.0",
        )
        reject(
            {"renderer": "roar", "lsac": {**lsac, key: values}},
            "InvalidCalibrationChannelCount",
            f"lsac.{key}.0",
        )
    reject({}, "InvalidCalibrationChannelCount", "solo.0", solo=[True])
    reject(
        {"renderer": "roar"},
        "WasapiRequiresLsac48000",
        "renderer",
        expect_expected=False,
    )
    reject(
        {"renderer": "roar", "lsac": lsac, "sampleRate": 96000},
        "WasapiRequiresLsac48000",
        "sampleRate",
    )
    reject(
        {
            "outputBackend": "asio",
            "driver": "asio:test",
            "outputProcessing": {"loudness": loudness},
        },
        "LoudnessRequiresWasapi",
        "outputProcessing.loudness",
        expect_expected=False,
    )
    reject(
        {"outputProcessing": {"loudness": {**loudness, "referenceSplDb": 81}}},
        "InvalidLoudnessProfile",
        "outputProcessing.loudness",
        expect_expected=False,
    )
    reject(
        {"outputProcessing": {"eq": {"channelBands": {"Ls": []}}}},
        "BinauralRequiresStereoDsp",
        "outputProcessing.eq.channelBands.Ls",
        expect_expected=False,
    )
    reject(
        {"outputProcessing": {"convolution": {"globalFile": "relative.wav"}}},
        "InvalidDesktopPlaybackPath",
        "outputProcessing.convolution.globalFile",
    )
    reject(
        {"outputProcessing": {"convolution": {"channelFiles": {"R": "relative.wav"}}}},
        "InvalidDesktopPlaybackPath",
        "outputProcessing.convolution.channelFiles.R",
    )
    reject(
        {
            "outputProcessing": {
                "convolution": {"channelFiles": {"C": "C:/cal/center.wav"}}
            }
        },
        "BinauralRequiresStereoDsp",
        "outputProcessing.convolution.channelFiles.C",
        expect_expected=False,
    )


def check_pcm_stereo_gain(request, headers, saved_path, mock_state, root):
    initial = {
        "outputBackend": "asio",
        "driver": "asio:test",
        "sourcePolicy": "unified",
        "master": 0.375,
        "pcmCapture": {"enabled": True},
    }
    saved_path.write_text(json.dumps(initial), encoding="utf-8")
    revision = hashlib.sha256(saved_path.read_bytes()).hexdigest()
    mock_state.update(
        session_state="running",
        mode="apply",
        active_rev=revision,
        pending_rev=None,
        dsp_error=None,
        playback={
            **initial,
            "bridgeDll": str(
                root / "build/nsp-product/runtime/release/nsp_croksor.dll"
            ),
            "asioDll": str(
                root / "build/backend-relocation-20261022/asio/NSP.AsioOutput.dll"
            ),
            "pcmCapture": {
                "enabled": True,
                "captureDll": str(root / "build/pcm-capture-v1/NSP.PcmCapture.dll"),
                "ingressDll": str(root / "build/pcm-capture-v1/NSP.PcmIngress.dll"),
                "inputEndpointId": "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}",
            },
        },
    )
    config = {**initial, "pcmCapture": {"enabled": True, "stereoGainDb": -7.75}}
    status, body, _ = request(
        "POST",
        "/api/web/dsp/apply",
        json.dumps({"revision": revision, "config": config}),
        headers,
    )
    assert status == 200, body
    result = json.loads(body)
    assert result["appliedLive"] and result["config"] == config
    saved = saved_path.read_bytes()
    assert json.loads(saved) == config
    assert result["revision"] == hashlib.sha256(saved).hexdigest()
    structural = {
        **config,
        "pcmCapture": {**config["pcmCapture"], "allowPaddedStereo": False},
    }
    status, body, _ = request(
        "POST",
        "/api/web/dsp/apply",
        json.dumps({"revision": result["revision"], "config": structural}),
        headers,
    )
    assert (
        status == 409
        and json.loads(body)["error"] == "RestartRequiredForStructuralChange"
    )
    assert saved_path.read_bytes() == saved
    for solo in (True, False):
        status, body, _ = request(
            "POST",
            "/api/web/dsp/apply",
            json.dumps(
                {
                    "revision": result["revision"],
                    "config": {
                        **initial,
                        "pcmCapture": {"enabled": True, "stereoGainDb": -50},
                    },
                    "persist": False,
                    "solo": [solo] + [False] * 11,
                }
            ),
            headers,
        )
        assert status == 200 and json.loads(body)["transient"], body
        sent = mock_state["reloads"][-1]["playback"]
        assert sent["master"] == 0.375 and sent["pcmCapture"]["stereoGainDb"] == -7.75
        assert saved_path.read_bytes() == saved


def check_headphone_reload(request, headers, saved_path, mock_state, root):
    """Profiles switch live. Tracker transport, decoder and device rate require restart."""
    initial = {
        "outputBackend": "asio",
        "driver": "asio:test",
        "renderer": "binaural",
        "sampleRate": 96000,
        "binaural": {
            "mode": "hybrid",
            "sofaFile": "D:/studio/current.sofa",
            "decoder": "magls-pc",
        },
    }
    saved_path.write_text(json.dumps(initial), encoding="utf-8")
    revision = hashlib.sha256(saved_path.read_bytes()).hexdigest()
    mock_state.update(
        session_state="running",
        mode="apply",
        active_rev=revision,
        pending_rev=None,
        dsp_error=None,
        playback={
            **initial,
            "bridgeDll": str(
                root / "build/nsp-product/runtime/release/nsp_croksor.dll"
            ),
            "asioDll": str(
                root / "build/backend-relocation-20261022/asio/NSP.AsioOutput.dll"
            ),
        },
    )
    settings = {
        **initial["binaural"],
        "mode": "crossfeed",
        "maxDirectObjects": 32,
        "nearFieldDvf": False,
        "hoaOrder": 4,
        "headRadiusMm": 92,
    }
    config = {
        **initial,
        "binaural": settings,
        "outputProcessing": {
            "trim": [0.9, 0.75],
            "convolution": {
                "enabled": True,
                "channelFiles": {"L": "D:/studio/left.wav"},
            },
        },
    }

    def apply(rev, candidate):
        status, body, _ = request(
            "POST",
            "/api/web/dsp/apply",
            json.dumps({"revision": rev, "config": candidate}),
            headers,
        )
        return status, json.loads(body)

    prior = len(mock_state["reloads"])
    status, result = apply(revision, config)
    assert status == 200 and result["appliedLive"], (status, result)
    assert result["activeConfigurationRevision"] == result["revision"]
    sent = mock_state["reloads"][-1]["playback"]
    assert sent["sampleRate"] == 96000
    assert sent["binaural"]["decoder"] == "magls-pc"
    assert sent["binaural"]["nearFieldDvf"] is False
    assert sent["binaural"]["hoaOrder"] == 4 and sent["binaural"]["headRadiusMm"] == 92
    assert (
        sent["binaural"]["mode"] == "crossfeed"
        and sent["binaural"]["maxDirectObjects"] == 32
    )
    assert sent["outputProcessing"]["trim"] == [0.9, 0.75]
    assert (
        sent["outputProcessing"]["convolution"]["channelFiles"]["L"]
        == "D:/studio/left.wav"
    )
    snapshot = saved_path.read_bytes()
    for change in (
        {"sampleRate": 44100},
        {"binaural": {**settings, "decoder": "bimagls"}},
        {
            "binaural": {
                **settings,
                "headTracking": {"enabled": True, "source": "opentrack"},
            }
        },
    ):
        status, detail = apply(result["revision"], {**config, **change})
        assert (
            status == 409 and detail["error"] == "RestartRequiredForStructuralChange"
        ), detail
        assert saved_path.read_bytes() == snapshot
    assert len(mock_state["reloads"]) == prior + 1
    for files in (
        {"sofaFile": "D:/studio/new.sofa"},
        {"sofaFile": "D:/studio/new.sofa", "brirFile": "C:/studio/new.wav"},
        {"mode": "brir", "brirFile": "C:/studio/mimo.sofa"},
        {"sofaFile": None, "brirFile": None},
    ):
        next_config = {**config, "binaural": {**settings, **files}}
        status, result = apply(result["revision"], next_config)
        assert status == 200 and result["appliedLive"], result
        for key in ("sofaFile", "brirFile"):
            assert mock_state["playback"]["binaural"].get(key) == next_config[
                "binaural"
            ].get(key)
        assert json.loads(saved_path.read_bytes()) == next_config

    # An unsaved room in the editor cannot be pulled in by a transient Solo.
    draft = {
        **next_config,
        "binaural": {**settings, "mode": "brir", "brirFile": "C:/draft.sofa"},
    }
    confirmed = saved_path.read_bytes()
    confirmed_revision = result["revision"]
    status, body, _ = request(
        "POST",
        "/api/web/dsp/apply",
        json.dumps(
            {
                "revision": confirmed_revision,
                "config": draft,
                "persist": False,
                "solo": [True, False],
            }
        ),
        headers,
    )
    assert status == 200 and json.loads(body)["transient"], body
    assert mock_state["reloads"][-1]["playback"]["binaural"]["brirFile"] is None
    assert saved_path.read_bytes() == confirmed

    # Synchronous rejection restores the exact document under the edit lock.
    mock_state["mode"] = "fail"
    status, failed = apply(confirmed_revision, draft)
    assert (
        status == 409
        and failed["error"] == "BinauralProfileReloadFailed"
        and failed["dspReloadError"] == "NoDspPipelineAvailable"
    ), failed
    assert saved_path.read_bytes() == confirmed
    preset = "/api/web/presets/BadRoom"
    assert request("PUT", preset, json.dumps({"config": draft}), headers)[0] == 200
    status, body, _ = request(
        "POST",
        preset + "/activate",
        json.dumps({"revision": confirmed_revision}),
        headers,
    )
    failed_preset = json.loads(body)
    assert (
        status == 409
        and failed_preset["error"] == "BinauralProfileReloadFailed"
        and failed_preset["dspReloadError"] == "NoDspPipelineAvailable"
    ), failed_preset
    assert saved_path.read_bytes() == confirmed
    assert request("DELETE", preset, "", headers)[0] == 200

    # The actual controller can acknowledge after the Web response, even
    # with the browser closed. Exercise two pending writes and reject both.
    mock_state.update(mode="pending", dsp_error=None)
    status, pending = apply(confirmed_revision, draft)
    assert status == 200 and pending["pendingLive"], pending
    next_draft = {
        **draft,
        "binaural": {**draft["binaural"], "brirFile": "C:/other.sofa"},
    }
    # A full native queue cannot cancel an in-flight request. Only the newest
    # publication should be rolled back and the previous digest kept pending.
    mock_state["mode"] = "busy"
    status, busy = apply(pending["revision"], next_draft)
    assert status == 409 and busy["error"] == "DspReloadBusy", busy
    assert json.loads(saved_path.read_bytes()) == draft
    mock_state["mode"] = "pending"
    status, later = apply(pending["revision"], next_draft)
    assert status == 200 and later["pendingLive"], later
    assert json.loads(saved_path.read_bytes()) == next_draft
    mock_state.update(dsp_error="InvalidBinauralConfig", pending_rev=None)
    for _ in range(80):
        if saved_path.read_bytes() == confirmed:
            break
        time.sleep(0.05)
    assert saved_path.read_bytes() == confirmed

    # If only the second request fails, retain the successful intermediate.
    mock_state.update(mode="pending", dsp_error=None)
    status, pending = apply(confirmed_revision, draft)
    assert status == 200 and pending["pendingLive"], pending
    first_bytes = saved_path.read_bytes()
    status, later = apply(pending["revision"], next_draft)
    assert status == 200 and later["pendingLive"], later
    mock_state.update(
        active_rev=pending["revision"],
        pending_rev=None,
        dsp_error="InvalidBinauralConfig",
    )
    for _ in range(80):
        if saved_path.read_bytes() == first_bytes:
            break
        time.sleep(0.05)
    assert saved_path.read_bytes() == first_bytes
    status, body, _ = request("GET", "/api/web/status")
    assert status == 200
    assert json.loads(body)["profileRollback"] == {
        "failed": later["revision"],
        "restored": pending["revision"],
    }
    mock_state.update(mode="drop-reply", dsp_error=None)
    before_retry = len(mock_state["reloads"])
    status, recovered = apply(pending["revision"], next_draft)
    assert status == 200 and recovered["appliedLive"], recovered
    assert len(mock_state["reloads"]) == before_retry + 1
    assert json.loads(saved_path.read_bytes()) == next_draft
    mock_state.update(mode="apply", dsp_error=None)

    # Holding a 500 ms delay inside reload-dsp IPC must not block concurrent
    # transient solo toggles or persisted PUT config saves with ConfigurationBusy.
    entered = threading.Event()
    cur_rev = recovered["revision"]
    cur_cfg = next_draft
    slow_cfg = {**cur_cfg, "master": 0.85}
    concurrent_put_cfg = {**cur_cfg, "master": 0.82}

    def slow_reload_hook(payload_obj):
        if not payload_obj.get("preserveConvolution"):
            entered.set()
            time.sleep(0.5)

    mock_state["on_reload"] = slow_reload_hook
    slow_outcome = {}
    try:

        def run_slow_apply():
            slow_outcome["res"] = apply(cur_rev, slow_cfg)

        worker = threading.Thread(target=run_slow_apply)
        worker.start()
        assert entered.wait(timeout=5.0), "reload-dsp hook did not fire"

        staged_bytes = saved_path.read_bytes()
        staged_rev = hashlib.sha256(staged_bytes).hexdigest()

        solo_status, solo_body, _ = request(
            "POST",
            "/api/web/dsp/apply",
            json.dumps(
                {
                    "revision": staged_rev,
                    "config": slow_cfg,
                    "persist": False,
                    "solo": [True, False],
                }
            ),
            headers,
        )
        assert solo_status == 200 and json.loads(solo_body)["transient"], (
            solo_status,
            solo_body,
        )

        put_status, put_body, _ = request(
            "PUT",
            "/api/web/config/playback",
            json.dumps({"revision": staged_rev, "config": concurrent_put_cfg}),
            headers,
        )
        assert put_status == 200, (put_status, put_body)
        put_result = json.loads(put_body)
        worker.join(timeout=10.0)
        assert not worker.is_alive()
        assert slow_outcome["res"][0] == 200, slow_outcome
    finally:
        mock_state["on_reload"] = None

    # A failed binaural profile reload must skip rollback if a newer persisted
    # revision replaced playback.json while reload-dsp IPC was in flight.
    intervening_cfg = {**concurrent_put_cfg, "master": 0.77}
    intervening_result = {}
    bad_brir_cfg = {
        **concurrent_put_cfg,
        "binaural": {
            **concurrent_put_cfg["binaural"],
            "mode": "brir",
            "brirFile": "C:/intervened-fail.sofa",
        },
    }

    def intervening_put_hook(payload_obj):
        if not payload_obj.get("preserveConvolution"):
            staged_rev_local = hashlib.sha256(saved_path.read_bytes()).hexdigest()
            intervening_result["res"] = request(
                "PUT",
                "/api/web/config/playback",
                json.dumps({"revision": staged_rev_local, "config": intervening_cfg}),
                headers,
            )

    mock_state.update(mode="fail", dsp_error=None, on_reload=intervening_put_hook)
    try:
        fail_status, fail_detail = apply(put_result["revision"], bad_brir_cfg)
        assert (
            fail_status == 409 and fail_detail["error"] == "BinauralProfileReloadFailed"
        ), (fail_status, fail_detail)
        assert intervening_result["res"][0] == 200, intervening_result
        assert json.loads(saved_path.read_bytes()) == intervening_cfg
    finally:
        mock_state.update(mode="apply", dsp_error=None, on_reload=None)


def test_binaural_library_routes(host_executable, root):
    """Exercise guarded SOFA routes against a host and a JSONL CLI stub."""
    with tempfile.TemporaryDirectory(
        prefix="binaural-web-", dir=root / "build"
    ) as directory:
        fixture = Path(directory)
        home = fixture / "backend"
        ini = fixture / "fsa.ini"
        ini.write_text("[NSP]\nScheduler=Zig\n", encoding="utf-8")
        inspector_script = fixture / "fake_inspect.py"
        inspector_script.write_text(
            "import json\n"
            "import os\n"
            "from pathlib import Path\n"
            "import sys\n"
            "\n"
            "args = sys.argv[1:]\n"
            "if args[:1] == ['inspect-sofa']:\n"
            "    print(json.dumps({'type': 'entry', 'id': 'room', 'hash': 'abc'}))\n"
            "    print(json.dumps({'type': 'summary', 'count': 1}))\n"
            "    raise SystemExit(0)\n"
            "if args[:1] == ['build-candidates']:\n"
            "    print(json.dumps({'plan': 'stub', 'candidates': []}))\n"
            "    raise SystemExit(0)\n"
            "if args[:1] == ['compile-hptf-fr']:\n"
            "    expected_args = [\n"
            "        'compile-hptf-fr',\n"
            "        '--request-file',\n"
            "        args[2],\n"
            "        '--output-dir',\n"
            "        args[4],\n"
            "    ]\n"
            "    request_path = Path(args[2])\n"
            "    output_dir = Path(args[4])\n"
            "    expected = Path(os.environ['MERULA_COMPILE_EXPECTED']).read_bytes()\n"
            "    record = {\n"
            "        'argv': args,\n"
            "        'expected_args': expected_args,\n"
            "        'request_file': str(request_path),\n"
            "        'output_dir': str(output_dir),\n"
            "        'body_matches': request_path.read_bytes() == expected,\n"
            "        'request_exists_during_compile': request_path.is_file(),\n"
            "    }\n"
            "    Path(os.environ['MERULA_COMPILE_OBSERVED']).write_text(\n"
            "        json.dumps(record), encoding='utf-8'\n"
            "    )\n"
            "    if args != expected_args or not record['body_matches']:\n"
            "        print(json.dumps({'ok': False, 'error': 'StubArgumentMismatch'}))\n"
            "        raise SystemExit(20)\n"
            "    if json.loads(request_path.read_text(encoding='utf-8')).get('format') == 'autoeq':\n"
            "        print(json.dumps({'ok': False, 'error': 'InvalidFR', 'detail': 'stub rejection'}))\n"
            "        raise SystemExit(20)\n"
            "    print(json.dumps({\n"
            "        'ok': True,\n"
            "        'firFile': str(output_dir / 'stub-fir.wav'),\n"
            "        'digest': 'a' * 64,\n"
            "        'source': 'model-5128',\n"
            "        'reference': 'B&K 5128',\n"
            "        'compensationPolicy': 'auto',\n"
            "        'channels': 1,\n"
            "        'sampleRateHz': 48000,\n"
            "        'taps': 2048,\n"
            "        'preampDb': -3.25,\n"
            "        'detectedFormat': 'AutoEq CSV',\n"
            "        'detectedRig': '5128',\n"
            "        'curveMode': 'raw-5128',\n"
            "        'shelfPreset': 'flat',\n"
            "        'warnings': [],\n"
            "        't7': {'preOnsetDb': -240.0, 'maxGainDb': -0.2, 'gain1khzDb': -3.25, 'minPhase': True, 'passed': True},\n"
            "    }))\n"
            "    raise SystemExit(0)\n"
            "raise SystemExit(2)\n",
            encoding="utf-8",
        )
        inspector = fixture / "fake-inspect.cmd"
        inspector.write_text(
            "@echo off\r\n"
            '"%MERULA_TEST_PYTHON%" "%~dp0fake_inspect.py" %*\r\n'
            "exit /b %ERRORLEVEL%\r\n",
            encoding="utf-8",
            newline="",
        )
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        env = os.environ.copy()
        env["MERULA_BINAURAL_INSPECT"] = str(inspector)
        env["MERULA_TEST_PYTHON"] = sys.executable
        expected_body_path = fixture / "compile-expected.json"
        observed_path = fixture / "compile-observed.json"
        env["MERULA_COMPILE_EXPECTED"] = str(expected_body_path)
        env["MERULA_COMPILE_OBSERVED"] = str(observed_path)
        command = [
            str(Path(host_executable).resolve()),
            "web-host",
            "--root",
            str(root),
            "--home",
            str(home),
            "--fsa-config",
            str(ini),
            "--port",
            str(port),
        ]

        def request(method, path, body=None, headers=None):
            connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            connection.request(method, path, body=body, headers=headers or {})
            response = connection.getresponse()
            payload = response.read()
            result = response.status, payload, dict(response.getheaders())
            connection.close()
            return result

        with subprocess.Popen(
            command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE
        ) as host:
            try:
                bootstrap = None
                for _ in range(100):
                    if host.poll() is not None:
                        raise RuntimeError(host.stderr.read().decode(errors="replace"))
                    try:
                        code, payload, _ = request("GET", "/api/web/bootstrap")
                        if code == 200:
                            bootstrap = json.loads(payload)
                            break
                    except OSError:
                        time.sleep(0.05)
                assert bootstrap is not None, "SOFA test host did not start"
                token = bootstrap["token"]
                headers = {
                    "Content-Type": "application/json",
                    "Origin": f"http://127.0.0.1:{port}",
                    "X-NSP-Token": token,
                }
                code, _, _ = request("GET", "/api/web/binaural/libraries")
                assert code == 403, code
                compile_path = "/api/web/binaural/calibration/compile-fr"
                code, _, _ = request("POST", compile_path, "{}", headers={})
                assert code == 403, code
                code, _, _ = request(
                    "POST",
                    compile_path,
                    "{}",
                    {**headers, "Content-Type": "text/plain"},
                )
                assert code == 415, code
                code, payload, _ = request(
                    "POST", compile_path, "{bad", headers=headers
                )
                invalid = json.loads(payload)
                assert (
                    code == 400
                    and invalid["ok"] is False
                    and invalid["error"] == "InvalidRequest"
                ), (code, invalid)

                fr_curve = "0.0,-20.0\n" * 7500
                compile_body = json.dumps(
                    {"format": "rew", "curve": fr_curve},
                    separators=(",", ":"),
                )
                assert len(compile_body.encode("utf-8")) > 65536
                expected_body_path.write_bytes(compile_body.encode("utf-8"))
                code, payload, _ = request(
                    "POST",
                    compile_path,
                    compile_body,
                    headers={
                        **headers,
                        "Content-Type": "application/json; charset=utf-8",
                    },
                )
                compiled = json.loads(payload)
                assert code == 200 and compiled["ok"] is True, (code, compiled)
                assert (
                    compiled["firFile"].endswith(".wav")
                    and len(compiled["digest"]) == 64
                )
                assert (
                    compiled["source"] == "model-5128"
                    and compiled["t7"]["passed"] is True
                )
                observed = json.loads(observed_path.read_text(encoding="utf-8"))
                assert observed["argv"] == observed["expected_args"], observed
                assert observed["body_matches"], observed
                assert observed["request_exists_during_compile"], observed
                assert observed["output_dir"] == str(
                    (home / "headphone-calibrations").resolve()
                ), observed
                assert not Path(observed["request_file"]).exists(), observed

                code, _, _ = request(
                    "POST",
                    "/api/web/binaural/libraries/scan",
                    compile_body,
                    headers=headers,
                )
                assert code == 413, code
                oversized = json.dumps({"curve": "x" * (1024 * 1024)})
                code, _, _ = request("POST", compile_path, oversized, headers=headers)
                assert code == 413, code

                rejected_body = json.dumps(
                    {"format": "autoeq", "curve": fr_curve},
                    separators=(",", ":"),
                )
                expected_body_path.write_bytes(rejected_body.encode("utf-8"))
                code, payload, _ = request(
                    "POST", compile_path, rejected_body, headers=headers
                )
                rejected = json.loads(payload)
                assert (
                    code == 400
                    and rejected["ok"] is False
                    and rejected["error"] == "InvalidFR"
                ), (code, rejected)
                observed = json.loads(observed_path.read_text(encoding="utf-8"))
                assert observed["argv"] == observed["expected_args"], observed
                assert observed["body_matches"], observed
                assert not Path(observed["request_file"]).exists(), observed
                code, payload, _ = request(
                    "GET", "/api/web/binaural/libraries", headers=headers
                )
                assert code == 200, payload
                scan_body = json.dumps({"mode": "files", "inputs": ["room.sofa"]})
                code, payload, _ = request(
                    "POST",
                    "/api/web/binaural/libraries/scan",
                    scan_body,
                    headers,
                )
                assert code == 200, payload
                scan = json.loads(payload)
                assert scan["status"] == "complete", scan
                assert (
                    isinstance(scan.get("revision"), int) and scan["revision"] >= 1
                ), scan
                code, payload, _ = request(
                    "GET",
                    f"/api/web/binaural/libraries/scan/{scan['scanId']}",
                    headers=headers,
                )
                assert code == 200 and json.loads(payload)["scanId"] == scan["scanId"]
                libraries = json.loads(
                    request("GET", "/api/web/binaural/libraries", headers=headers)[1]
                )
                library_id = libraries["libraries"][0]["id"]
                code, payload, _ = request(
                    "GET", f"/api/web/binaural/libraries/{library_id}", headers=headers
                )
                assert code == 200 and json.loads(payload)["id"] == library_id
                code, _, _ = request(
                    "GET", "/api/web/binaural/libraries/missing-id", headers=headers
                )
                assert code == 404
                prior_revision = libraries["revision"]
                code, payload, _ = request(
                    "POST",
                    f"/api/web/binaural/libraries/{library_id}/rescan",
                    "{}",
                    headers,
                )
                assert code == 200, payload
                rescan_body = json.loads(payload)
                rescanned = rescan_body["library"]
                assert (
                    rescanned["id"] == library_id
                    and rescanned["revision"] > prior_revision
                    and rescan_body.get("revision") == rescanned["revision"]
                )
                stale_patch = json.dumps({"expectedRevision": 0, "name": "stale"})
                code, _, _ = request(
                    "PATCH",
                    f"/api/web/binaural/libraries/{library_id}",
                    stale_patch,
                    headers,
                )
                assert code == 409, code
                code, payload, _ = request(
                    "PATCH",
                    f"/api/web/binaural/libraries/{library_id}",
                    json.dumps({"revision": rescan_body["revision"], "enabled": False}),
                    headers,
                )
                assert code == 200, payload
                disabled_patch = json.loads(payload)
                assert disabled_patch["revision"] == rescan_body["revision"] + 1
                assert (
                    disabled_patch["library"]["revision"] == disabled_patch["revision"]
                )
                code, payload, _ = request(
                    "PATCH",
                    f"/api/web/binaural/libraries/{library_id}",
                    json.dumps(
                        {"revision": disabled_patch["revision"], "enabled": True}
                    ),
                    headers,
                )
                assert code == 200, payload
                reenabled_patch = json.loads(payload)
                assert reenabled_patch["revision"] == disabled_patch["revision"] + 1
                code, _, _ = request(
                    "POST",
                    "/api/web/binaural/selection/summary",
                    json.dumps({"path": "private.sofa", "choice": "room"}),
                    headers,
                )
                assert code == 400, code
                for payload in (
                    {"rounds": [{"sofaPath": "C:\\private\\x.sofa"}]},
                    {"rounds": [{"value": "/home/private/x.wav"}]},
                ):
                    code, response_body, _ = request(
                        "POST",
                        "/api/web/binaural/selection/summary",
                        json.dumps(payload),
                        headers,
                    )
                    assert code == 400, code
                    assert json.loads(response_body)["error"] == "PiiNotAllowed"
                code, _, _ = request(
                    "POST", "/api/web/binaural/selection/summary", "{bad", headers
                )
                assert code == 400, code
                code, _, _ = request(
                    "POST",
                    "/api/web/binaural/selection/summary",
                    json.dumps({"choice": "room", "rounds": 4}),
                    headers,
                )
                assert code == 200, code
                code, _, _ = request(
                    "POST",
                    "/api/web/binaural/libraries/candidates",
                    "{bad",
                    headers,
                )
                assert code == 400, code
                selection_code, selection_body, _ = request(
                    "POST",
                    "/api/web/binaural/selection/candidates",
                    "{bad",
                    headers,
                )
                assert selection_code == code, (selection_code, code)
                assert json.loads(selection_body)["error"] == "InvalidRequest", (
                    selection_body
                )
                code, _, _ = request(
                    "DELETE",
                    f"/api/web/binaural/libraries/{library_id}",
                    json.dumps({"revision": 0}),
                    headers,
                )
                assert code == 409, code
                code, _, _ = request(
                    "DELETE",
                    f"/api/web/binaural/libraries/{library_id}",
                    headers=headers,
                )
                assert code == 200, code
            finally:
                if host.poll() is None:
                    host.terminate()
                    host.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", required=True)
    parser.add_argument("--report", required=True)
    parser.add_argument("--language")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    checks = []
    with tempfile.TemporaryDirectory(prefix="web-", dir=root / "build") as directory:
        fixture = Path(directory)
        home = fixture / "backend"
        ini = fixture / "fsa.ini"
        ini.write_text("[NSP]\nScheduler=Zig\n", encoding="utf-8")
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        command = [
            str(Path(args.host).resolve()),
            "web-host",
            "--root",
            str(root),
            "--home",
            str(home),
            "--fsa-config",
            str(ini),
            "--port",
            str(port),
        ]
        if args.language is not None:
            command.extend(["--ui-language", args.language])

        def request(method, path, body=None, headers=None):
            connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            connection.request(method, path, body=body, headers=headers or {})
            response = connection.getresponse()
            data = response.read()
            result = (response.status, data, dict(response.getheaders()))
            connection.close()
            return result

        def get(path):
            code, body, _ = request("GET", path)
            assert code == 200, (code, body)
            return json.loads(body)

        with subprocess.Popen(
            command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE
        ) as host:
            try:
                for _ in range(100):
                    if host.poll() is not None:
                        raise RuntimeError(host.stderr.read().decode(errors="replace"))
                    try:
                        bootstrap = get("/api/web/bootstrap")
                        break
                    except OSError:
                        time.sleep(0.05)
                else:
                    raise RuntimeError("Web host did not start")
                token = bootstrap["token"]
                assert bootstrap["control"] is False
                expected = "zh" if args.language == "zh" else "en"
                assert bootstrap["language"] == expected
                code, script, _ = request("GET", "/ui-language.js")
                assert (
                    code == 200
                    and ('"zh-CN"' if expected == "zh" else '"en"').encode() in script
                )
                checks.append("startup-language-and-parser-bootstrap")
                headers = {
                    "Content-Type": "application/json",
                    "X-NSP-Token": token,
                    "Origin": f"http://127.0.0.1:{port}",
                }
                status = get("/api/web/status")
                assert status["backend"] is None and status["control"] is False
                # Device interface IDs are returned only to a token-bearing
                # request. Exercise the refusal without querying physical MIDI.
                code, body, _ = request("GET", "/api/web/head-tracking/midi-inputs")
                assert (
                    code == 403
                    and json.loads(body)["error"] == "WriteAuthorizationRequired"
                )
                empty_presets = get("/api/web/presets")
                assert empty_presets["presets"] == []
                assert empty_presets["sessionRunning"] is False
                assert not home.exists(), "State reads must not start/create backend"
                checks.append("status-read-does-not-start-backend")
                page_code, page, _ = request("GET", "/")
                assert page_code == 200 and b"configuration.html" in page
                assert request("GET", "/configuration.html")[0] == 200
                web = root / "modules/visualization-frontend"
                assets = {
                    "fonts.css": "text/css",
                    "assets/merula.svg": "image/svg+xml",
                    "assets/merula-micro.svg": "image/svg+xml",
                }
                fonts = {
                    "dm-sans": ("-latin", "-extra"),
                    "geist-mono": ("-latin", "-extra"),
                    "sora": ("-latin",),
                    "merula-han-ui": ("",),
                    "merula-han-motion": ("",),
                }
                for family, subsets in fonts.items():
                    assets[f"assets/fonts/{family}-OFL.txt"] = "text/plain"
                    for suffix in subsets:
                        assets[f"assets/fonts/{family}{suffix}.woff2"] = "font/woff2"
                for asset, mime in assets.items():
                    original = (web / asset).read_bytes()
                    for method in ("HEAD", "GET"):
                        code, data, info = request(method, f"/{asset}")
                        assert code == 200, (method, asset, code)
                        assert info["Content-Type"].split(";")[0] == mime, asset
                        assert int(info["Content-Length"]) == len(original), asset
                        assert data == (original if method == "GET" else b""), asset
                for notice in (
                    "COPYING",
                    "LICENSE",
                    "NOTICE",
                    "LICENSING.md",
                    "THIRD_PARTY_NOTICES.md",
                    "MODIFICATIONS.md",
                ):
                    original = (root / notice).read_bytes()
                    for method in ("HEAD", "GET"):
                        code, data, info = request(method, f"/notices/{notice}")
                        assert code == 200, (method, notice, code)
                        assert info["Content-Type"] == "text/plain; charset=utf-8", (
                            notice,
                            info,
                        )
                        assert int(info["Content-Length"]) == len(original), notice
                        assert data == (original if method == "GET" else b""), notice
                checks.append("offline-brand-fonts-and-notices")
                for suffix in [
                    "?navigation=off",
                    "?navigation=legacy",
                    "?replay=wwise-minute",
                ]:
                    assert request("GET", "/" + suffix)[:2] == (200, page), suffix
                for path in [
                    "/../fsa.ini?navigation=off",
                    "//index.html",
                    "/../fsa.ini",
                    "/%2e%2e/fsa.ini",
                    "/notices/README.md",
                    "/notices/PATENTS",
                    "/notices/../fsa.ini",
                    "/notices/%2e%2e/fsa.ini",
                    "/notices/sub/LICENSE",
                    "/api/backend/status",
                    "/api/web/config/anything",
                    "/api/web/config/playback?path=x",
                ]:
                    assert request("GET", path)[0] >= 400, path
                checks.append("static-page-and-path-allowlist")
                for path in [
                    "/api/backend/start-session",
                    "/api/backend/stop-session",
                    "/api/web/start",
                    "/api/web/configure",
                    "/api/web/edid",
                ]:
                    assert request("POST", path, "{}", headers)[0] == 405, path
                checks.append("runtime-control-is-not-exposed")
                assert (
                    request(
                        "GET", "/api/web/bootstrap", headers={"Host": "evil.example"}
                    )[0]
                    == 403
                )
                assert (
                    request(
                        "GET",
                        "/api/web/bootstrap",
                        headers={"Origin": "https://evil.example"},
                    )[0]
                    == 403
                )
                assert (
                    request(
                        "GET",
                        "/api/web/bootstrap",
                        headers={"Sec-Fetch-Site": "cross-site"},
                    )[0]
                    == 403
                )
                checks.append("host-origin-and-cross-site-protection")
                initial = get("/api/web/config/playback")
                paths = initial["formDefaults"]
                stereo = root / "build/nsp-product/profiles/Merula-Stereo-48k.nbf"
                supplied = paths["stereoDownmixFilter"]
                assert (Path(supplied) if supplied else None) == (
                    stereo.resolve() if stereo.is_file() else None
                )
                assert "stereoDownmixFilter" not in initial["config"]
                pcm_dir = root / "build/pcm-capture-v1"
                for key, name in [
                    ("captureDll", "NSP.PcmCapture.dll"),
                    ("ingressDll", "NSP.PcmIngress.dll"),
                ]:
                    expected = pcm_dir / name
                    supplied = paths["pcmCapture"][key]
                    assert (Path(supplied) if supplied else None) == (
                        expected if expected.is_file() else None
                    )
                for key, relative in [
                    ("dllPath", "build/semantic-joint480-cpu/NSP.Joint480.dll"),
                    ("modelPath", "work/stemgen-vocal/vocals.onnx"),
                    (
                        "freeSurroundDll",
                        "build/freesurround-mature480/NSP.FreeSurround.dll",
                    ),
                ]:
                    expected = root / relative
                    supplied = paths["wasapiUpmix"][key]
                    assert (Path(supplied) if supplied else None) == (
                        expected if expected.is_file() else None
                    )
                assert paths["wasapiUpmix"]["cpuFallbackDll"] is None
                assert not initial["exists"] and not (home / "playback.json").exists()
                config = initial["config"]
                assert (
                    "aoip" not in config
                    and "wasapi" not in config
                    and "binaural" not in config
                )
                config["driver"] = "asio:{00000000-0000-0000-0000-000000000000}"
                payload = json.dumps(
                    {"revision": initial["revision"], "config": config}
                )
                assert (
                    request(
                        "PUT",
                        "/api/web/config/playback",
                        payload,
                        {"Content-Type": "application/json"},
                    )[0]
                    == 403
                )
                assert (
                    request(
                        "PUT",
                        "/api/web/config/playback",
                        payload,
                        {**headers, "Origin": "null"},
                    )[0]
                    == 403
                )
                assert not (home / "playback.json").exists()
                checks.append("writes-require-nonce-and-same-origin")
                code, body, _ = request(
                    "PUT", "/api/web/config/playback", payload, headers
                )
                assert code == 200, (code, body)
                saved = json.loads(body)
                saved_path = Path(saved["path"])
                assert saved_path == home / "playback.json" and saved_path.is_file()
                backup_path = home / "playback.json.bak"
                assert not backup_path.exists(), (
                    "First-time save must not create a backup file"
                )
                assert "PlaybackConfig=" not in ini.read_text(encoding="utf-8")
                assert (
                    saved["revision"]
                    == hashlib.sha256(saved_path.read_bytes()).hexdigest()
                )
                assert not (home / "runtime.json").exists(), (
                    "Config save must not start backend"
                )
                checks.append(
                    "atomic-user-playback-save-without-installation-ini-write-or-start"
                )
                assert (
                    request("PUT", "/api/web/config/playback", payload, headers)[0]
                    == 409
                )
                assert json.loads(saved_path.read_text()) == config
                checks.append("stale-revision-cannot-overwrite")
                before = saved_path.read_bytes()
                for change in [
                    {"bufferFrames": -1},
                    {"extraUnknown": True},
                    {"outputProcessing": {"trim": [1]}},
                    {
                        "renderer": "lira",
                        "positionMapping": {"mode": "scaled", "reference": 1},
                    },
                    {"recording": {"pcm": "true"}},
                    {"recording": {"unknown": True}},
                ]:
                    invalid = {**config, **change}
                    body = json.dumps(
                        {"revision": saved["revision"], "config": invalid}
                    )
                    assert (
                        request("PUT", "/api/web/config/playback", body, headers)[0]
                        == 400
                    ), change
                    assert saved_path.read_bytes() == before
                assert (
                    request("PUT", "/api/web/config/playback", "{bad", headers)[0]
                    == 400
                )
                assert (
                    request("PUT", "/api/web/config/playback", "x" * 65537, headers)[0]
                    == 413
                )
                checks.append("shared-validation-and-bounded-body-preserve-file")
                check_headphone_errors(request, headers, saved["revision"], saved_path)
                checks.append(
                    "binaural-validation-field-attribution-and-write-isolation"
                )
                config["outputProcessing"] = {
                    "bypass": True,
                    "limiter": {"enabled": True, "lookaheadFrames": 96},
                }
                config["channelOrder"] = "dvs-speakers"
                config["routing"] = {"physicalChannels": list(range(12))}
                body = json.dumps({"revision": saved["revision"], "config": config})
                code, body, _ = request(
                    "PUT", "/api/web/config/playback", body, headers
                )
                assert code == 200, body
                assert json.loads(body)["config"]["outputProcessing"]["bypass"] is True
                assert backup_path.is_file() and backup_path.read_bytes() == before
                checks.append("existing-dsp-routing-contract-roundtrip")
                current = get("/api/web/config/playback")
                asio_trims = [round(0.75 + i * 0.02, 2) for i in range(12)]
                asio_delays = [i * 3 + 1 for i in range(12)]
                reversed_channels = list(reversed(range(12)))
                asio_calibrated = {
                    **config,
                    "outputBackend": "asio",
                    "outputLayout": "7.1.4",
                    "channelOrder": "dvs-speakers",
                    "outputProcessing": {
                        "bypass": False,
                        "trim": asio_trims,
                        "delayFrames": asio_delays,
                    },
                    "routing": {"physicalChannels": reversed_channels},
                }
                code, body, _ = request(
                    "PUT",
                    "/api/web/config/playback",
                    json.dumps(
                        {"revision": current["revision"], "config": asio_calibrated}
                    ),
                    headers,
                )
                assert code == 200, body
                pre_wasapi_bytes = saved_path.read_bytes()
                current = get("/api/web/config/playback")
                wasapi_dll = (
                    root
                    / "build/audio-backends/wasapi-exclusive-v1/NSP.WasapiOutput.dll"
                )
                untrusted_wasapi = {
                    **asio_calibrated,
                    "outputBackend": "wasapi",
                    "sampleRate": 48000,
                    "wasapi": {
                        "dllPath": "C:/fixture/NSP.WasapiOutput.dll",
                        "endpointId": "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}",
                        "mode": "shared",
                        "periodFrames": 480,
                    },
                    "lsac": {
                        "enabled": True,
                        "filterFile": "C:/fixture/filters.nbf",
                        "trim": [0.85, 0.9],
                        "delayFrames": [2, 5],
                    },
                }
                code, body, _ = request(
                    "PUT",
                    "/api/web/config/playback",
                    json.dumps(
                        {"revision": current["revision"], "config": untrusted_wasapi}
                    ),
                    headers,
                )
                assert code == 400, body
                assert json.loads(body)["error"] == "UntrustedModulePath", body
                assert saved_path.read_bytes() == pre_wasapi_bytes
                checks.append("wasapi-external-dll-path-rejected")
                wasapi_switched = {
                    **untrusted_wasapi,
                    "wasapi": {
                        **untrusted_wasapi["wasapi"],
                        "dllPath": str(wasapi_dll),
                    },
                }
                code, body, _ = request(
                    "PUT",
                    "/api/web/config/playback",
                    json.dumps(
                        {"revision": current["revision"], "config": wasapi_switched}
                    ),
                    headers,
                )
                assert code == 200, body
                assert backup_path.read_bytes() == pre_wasapi_bytes
                for bad_period in (127, 1921):
                    current = get("/api/web/config/playback")
                    invalid_period = {
                        **current["config"],
                        "wasapi": {
                            **current["config"]["wasapi"],
                            "mode": "exclusive",
                            "periodFrames": bad_period,
                        },
                    }
                    code, body, _ = request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps(
                            {
                                "revision": current["revision"],
                                "config": invalid_period,
                            }
                        ),
                        headers,
                    )
                    assert code == 400, (bad_period, body)
                    detail = json.loads(body)
                    assert detail["error"] == "InvalidWasapiPeriod", detail
                    assert detail["field"] == "wasapi.periodFrames", detail
                    assert detail["expected"] == "128..1920", detail
                for good_period in (128, 143, 1920):
                    current = get("/api/web/config/playback")
                    valid_period = {
                        **current["config"],
                        "wasapi": {
                            **current["config"]["wasapi"],
                            "mode": "exclusive",
                            "periodFrames": good_period,
                        },
                    }
                    code, body, _ = request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps(
                            {
                                "revision": current["revision"],
                                "config": valid_period,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (good_period, body)
                    assert (
                        json.loads(body)["config"]["wasapi"]["periodFrames"]
                        == good_period
                    )
                checks.append("wasapi-period-frames-boundary-validation")
                current = get("/api/web/config/playback")
                asio_restored = {
                    **current["config"],
                    "outputBackend": "asio",
                    "lsac": {**current["config"]["lsac"], "enabled": False},
                }
                code, body, _ = request(
                    "PUT",
                    "/api/web/config/playback",
                    json.dumps(
                        {"revision": current["revision"], "config": asio_restored}
                    ),
                    headers,
                )
                assert code == 200, body
                readback = get("/api/web/config/playback")["config"]
                assert readback["outputProcessing"]["trim"] == asio_trims
                assert readback["outputProcessing"]["delayFrames"] == asio_delays
                assert readback["routing"]["physicalChannels"] == reversed_channels
                checks.append("pre-save-backup-and-wasapi-asio-calibration-roundtrip")

                def run_validate_playback(config_path):
                    proc = subprocess.run(
                        [
                            str(Path(args.host).resolve()),
                            "validate-playback",
                            "--root",
                            str(root),
                            "--playback-config",
                            str(config_path),
                        ],
                        capture_output=True,
                        text=True,
                        timeout=15,
                    )
                    assert proc.returncode == 0, (proc.returncode, proc.stderr)
                    validated = json.loads(proc.stdout)
                    assert validated["valid"] is True, validated
                    return validated

                for layout_id, count, edited_index in (
                    ("5.1.2", 8, 7),
                    ("9.1.6", 16, 14),
                ):
                    layout_trims = [round(0.72 + i * 0.015, 3) for i in range(count)]
                    layout_trims[edited_index] = 0.68
                    layout_delays = [i * 2 + 3 for i in range(count)]
                    layout_routing = list(reversed(range(count)))
                    current = get("/api/web/config/playback")
                    asio_layout = {
                        **config,
                        "outputBackend": "asio",
                        "outputLayout": layout_id,
                        "channelOrder": "olr",
                        "outputProcessing": {
                            "bypass": False,
                            "trim": layout_trims,
                            "delayFrames": layout_delays,
                        },
                        "routing": {"physicalChannels": layout_routing},
                    }
                    code, body, _ = request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps(
                            {"revision": current["revision"], "config": asio_layout}
                        ),
                        headers,
                    )
                    assert code == 200, (layout_id, body)
                    pre_switch_bytes = saved_path.read_bytes()
                    current = get("/api/web/config/playback")
                    wasapi_layout = {
                        **asio_layout,
                        "outputBackend": "wasapi",
                        "outputLayout": "7.1.4",
                        "preservedOutputLayout": layout_id,
                        "sampleRate": 48000,
                        "wasapi": {
                            "endpointId": "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}",
                            "mode": "shared",
                            "periodFrames": 480,
                        },
                        "lsac": {
                            "enabled": True,
                            "filterFile": "C:/fixture/filters.nbf",
                            "trim": [0.77, 1.0],
                            "delayFrames": [0, 6],
                        },
                    }
                    code, body, _ = request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps(
                            {"revision": current["revision"], "config": wasapi_layout}
                        ),
                        headers,
                    )
                    assert code == 200, (layout_id, body)
                    assert backup_path.read_bytes() == pre_switch_bytes
                    wasapi_valid = run_validate_playback(saved_path)
                    assert (
                        Path(wasapi_valid["playback"]["wasapi"]["dllPath"]).resolve()
                        == (
                            root
                            / "build/audio-backends/wasapi-exclusive-v1/NSP.WasapiOutput.dll"
                        ).resolve()
                    ), wasapi_valid["playback"]["wasapi"]
                    assert wasapi_valid["outputLayout"] == "7.1.4"
                    assert wasapi_valid["deviceOutputLayout"] == "2.0"
                    assert wasapi_valid["sourceChannels"] == 2
                    reloaded = get("/api/web/config/playback")
                    assert reloaded["validationError"] is None, reloaded
                    assert "dllPath" not in reloaded["config"]["wasapi"], reloaded[
                        "config"
                    ]["wasapi"]
                    assert reloaded["config"]["preservedOutputLayout"] == layout_id
                    restored_cfg = {
                        **reloaded["config"],
                        "outputBackend": "asio",
                        "outputLayout": reloaded["config"]["preservedOutputLayout"],
                        "lsac": {**reloaded["config"]["lsac"], "enabled": False},
                    }
                    restored_cfg.pop("preservedOutputLayout", None)
                    code, body, _ = request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps(
                            {"revision": reloaded["revision"], "config": restored_cfg}
                        ),
                        headers,
                    )
                    assert code == 200, (layout_id, body)
                    asio_valid = run_validate_playback(saved_path)
                    assert asio_valid["outputLayout"] == layout_id
                    assert asio_valid["deviceOutputLayout"] == layout_id
                    assert asio_valid["sourceChannels"] == count
                    assert (
                        asio_valid["effectiveOutputProcessing"]["trim"] == layout_trims
                    )
                    assert (
                        asio_valid["effectiveOutputProcessing"]["delayFrames"]
                        == layout_delays
                    )
                    assert asio_valid["physicalChannelIndices"] == layout_routing
                checks.append(
                    "non-714-layout-wasapi-asio-roundtrip-and-validate-playback"
                )
                for record_pcm, archive in (
                    (False, False),
                    (True, False),
                    (False, True),
                    (True, True),
                ):
                    current = get("/api/web/config/playback")
                    config["recording"] = {
                        "pcm": record_pcm,
                        "telemetrySnapshots": archive,
                    }
                    code, body, _ = request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps({"revision": current["revision"], "config": config}),
                        headers,
                    )
                    assert code == 200, body
                    assert (
                        get("/api/web/config/playback")["config"]["recording"]
                        == config["recording"]
                    )
                    assert not (home / "runtime.json").exists()
                checks.append("independent-recording-flags-save-without-audio-start")
                current = get("/api/web/config/playback")
                unified = {
                    **config,
                    "sourcePolicy": "unified",
                    "sourceStream": 0,
                    "unifiedSlotProfile": "dtsxHtCompact",
                    "unifiedPrimaryPolicy": "objectCount",
                }
                for rejected in (
                    {**unified, "sourcePolicy": "fixed"},
                    {**unified, "unifiedSlotProfile": "invalid"},
                ):
                    assert (
                        request(
                            "PUT",
                            "/api/web/config/playback",
                            json.dumps(
                                {"revision": current["revision"], "config": rejected}
                            ),
                            headers,
                        )[0]
                        == 400
                    )
                code, body, _ = request(
                    "PUT",
                    "/api/web/config/playback",
                    json.dumps({"revision": current["revision"], "config": unified}),
                    headers,
                )
                assert code == 200, body
                assert get("/api/web/config/playback")["config"] == unified
                assert not (home / "runtime.json").exists()
                checks.append("unified-slot-profile-and-primary-policy-roundtrip")
                current = get("/api/web/config/playback")
                unified_pcm = {
                    **unified,
                    "pcmCapture": {
                        "enabled": True,
                        "captureDll": str(pcm_dir / "NSP.PcmCapture.dll"),
                        "ingressDll": str(pcm_dir / "NSP.PcmIngress.dll"),
                    },
                }
                code, body, _ = request(
                    "PUT",
                    "/api/web/config/playback",
                    json.dumps(
                        {"revision": current["revision"], "config": unified_pcm}
                    ),
                    headers,
                )
                assert code == 200, body
                current = get("/api/web/config/playback")
                assert current["config"] == unified_pcm
                assert "inputEndpointId" not in current["config"]["pcmCapture"]
                independent = {**unified_pcm, "sourcePolicy": "fixed"}
                independent.pop("unifiedSlotProfile")
                independent.pop("unifiedPrimaryPolicy")
                assert (
                    request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps(
                            {"revision": current["revision"], "config": independent}
                        ),
                        headers,
                    )[0]
                    == 400
                )
                assert not (home / "runtime.json").exists()
                checks.append(
                    "unified-pcm-follow-endpoint-save-and-independent-required-endpoint"
                )
                for preset in json.loads(
                    (root / "contracts/output-layouts.json").read_text()
                )["layouts"]:
                    count = len(preset["channels"])
                    selected = {
                        **config,
                        "outputLayout": preset["id"],
                        "channelOrder": "olr",
                        "outputProcessing": {
                            "trim": [1] * count,
                            "delayFrames": [0] * count,
                        },
                        "routing": {"physicalChannels": list(range(count))},
                    }
                    current = get("/api/web/config/playback")
                    code, body, _ = request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps(
                            {"revision": current["revision"], "config": selected}
                        ),
                        headers,
                    )
                    assert code == 200, (preset["id"], body)
                    assert json.loads(body)["config"]["outputLayout"] == preset["id"]
                current = get("/api/web/config/playback")
                selected["outputLayout"] = "roar-custom-6dof"
                assert (
                    request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps(
                            {"revision": current["revision"], "config": selected}
                        ),
                        headers,
                    )[0]
                    == 400
                )
                checks.append(
                    "seven-output-layouts-roundtrip-and-reserved-6dof-rejection"
                )

                # Compare the persisted editor document with native validation.
                # Dormant backend drafts and disabled module drafts survive unrelated saves.
                def roundtrip(candidate, expect=200):
                    url = "/api/web/config/playback"
                    prior = get(url)
                    payload = json.dumps(
                        {"revision": prior["revision"], "config": candidate}
                    )
                    code, data, _ = request("PUT", url, payload, headers)
                    assert code == expect, (candidate, code, data)
                    if expect != 200:
                        assert get(url)["revision"] == prior["revision"]
                        return None
                    body_json = json.loads(data)
                    assert body_json["config"] == candidate
                    assert body_json["raw"] == saved_path.read_bytes().decode("utf-8")
                    assert (
                        json.loads(saved_path.read_text(encoding="utf-8")) == candidate
                    )
                    validated = subprocess.run(
                        [
                            str(Path(args.host).resolve()),
                            "validate-playback",
                            "--root",
                            str(root),
                            "--playback-config",
                            str(saved_path),
                        ],
                        check=True,
                        capture_output=True,
                        timeout=5,
                    )
                    return json.loads(validated.stdout)["playback"]

                asio_draft = {
                    **config,
                    "outputBackend": "asio",
                    "aoip": {"mac": "unfinished", "future": True},
                    "wasapi": {
                        "endpointId": "draft",
                        "dllPath": "C:/untrusted/wasapi.dll",
                    },
                    "lsac": {"enabled": False, "gain": "draft"},
                    "binaural": {
                        "enabled": False,
                        "mode": "brir",
                        "headRadiusMm": "draft",
                    },
                }
                active = roundtrip(asio_draft)
                assert active.get("aoip") is None and active.get("wasapi") is None
                roundtrip({**asio_draft, "outputBackend": "aoip"}, 400)
                roundtrip({**asio_draft, "outputBackend": "wasapi"}, 400)
                checks.append(
                    "inactive-output-drafts-preserved-and-active-output-validated"
                )

                # Expose exact raw text for lossless browser checks and reject duplicate keys
                # (including Unicode escapes) even inside an inactive draft.
                precise = json.dumps(
                    {
                        **config,
                        "outputBackend": "asio",
                        "aoip": {"future": 9007199254740993},
                    },
                    indent=2,
                )
                saved_path.write_bytes(precise.encode("utf-8"))
                precise_read = get("/api/web/config/playback")
                assert (
                    precise_read["raw"] == precise
                    and precise_read["validationError"] is None
                ), precise_read
                assert precise_read["config"]["aoip"]["future"] == 9007199254740993
                duplicate = r'{"outputBackend":"asio","driver":"asio:old","aoip":{"port":0,"p\u006frt":5004}}'
                envelope = (
                    '{"revision":'
                    + json.dumps(precise_read["revision"])
                    + ',"config":'
                    + duplicate
                    + "}"
                )
                code, dup_body, _ = request(
                    "PUT", "/api/web/config/playback", envelope, headers
                )
                assert (
                    code == 400 and json.loads(dup_body)["error"] == "DuplicateField"
                ), (code, dup_body)
                assert saved_path.read_bytes().decode("utf-8") == precise
                saved_path.write_text(duplicate, encoding="utf-8")
                dup_read = get("/api/web/config/playback")
                assert (
                    dup_read["config"] is None
                    and dup_read["raw"] == duplicate
                    and dup_read["validationError"] == "DuplicateField"
                ), dup_read
                saved_path.write_text(json.dumps(config), encoding="utf-8")
                checks.append(
                    "lossless-raw-exposure-and-duplicate-key-rejection-in-opaque-drafts"
                )

                backend_config = get("/api/web/config/backend")
                for invalid in (
                    {},
                    {"version": 1, "fullTiming": True},
                    {
                        "version": 1,
                        "fullTiming": "true",
                        "spatialFormat": "WindowsSonic",
                    },
                ):
                    body = json.dumps(
                        {"revision": backend_config["revision"], "config": invalid}
                    )
                    assert (
                        request("PUT", "/api/web/config/backend", body, headers)[0]
                        == 400
                    ), invalid
                    assert (
                        get("/api/web/config/backend")["revision"]
                        == backend_config["revision"]
                    )
                checks.append("backend-rejects-incomplete-or-wrongly-typed-config")
                body = json.dumps(
                    {
                        "revision": backend_config["revision"],
                        "config": {
                            "version": 1,
                            "spatialFormat": "DTSXForHomeTheater",
                            "fullTiming": True,
                        },
                    }
                )
                code, body, _ = request("PUT", "/api/web/config/backend", body, headers)
                assert code == 200 and json.loads(body)["apply"] == "backend-restart", (
                    body
                )
                assert not (home / "runtime.json").exists()
                checks.append("backend-default-save-without-controller")
                listing = get("/api/web/drivers")
                assert isinstance(listing["drivers"], list)
                checks.append("registry-only-driver-enumeration")
                ep_started = time.monotonic()
                endpoint_listing = get("/api/web/endpoints")
                ep_elapsed_ms = (time.monotonic() - ep_started) * 1000.0
                assert isinstance(endpoint_listing["endpoints"], list), endpoint_listing
                for item in endpoint_listing["endpoints"]:
                    assert isinstance(item["id"], str) and item["id"].startswith(
                        "{0.0.0.00000000}."
                    ), item
                    assert isinstance(item["name"], str) and len(item["name"]) > 0, item
                    assert isinstance(item["isDefault"], bool), item
                assert ep_elapsed_ms < 2000.0, f"endpoints took {ep_elapsed_ms:.1f} ms"
                assert not (home / "runtime.json").exists(), (
                    "Endpoint enumeration must not start backend"
                )
                checks.append("read-only-wasapi-endpoint-enumeration")
                minimal_asio = {
                    "outputBackend": "asio",
                    "driver": "asio:test",
                    "master": 0.5,
                }
                saved_path.write_text(json.dumps(minimal_asio), encoding="utf-8")
                minimal_read = get("/api/web/config/playback")
                assert minimal_read["validationError"] is None, minimal_read
                assert minimal_read["config"] == minimal_asio
                updated_minimal = {**minimal_asio, "master": 0.75}
                code, body, _ = request(
                    "PUT",
                    "/api/web/config/playback",
                    json.dumps(
                        {
                            "revision": minimal_read["revision"],
                            "config": updated_minimal,
                        }
                    ),
                    headers,
                )
                assert code == 200, (code, body)
                saved_minimal = json.loads(body)
                assert saved_minimal["validationError"] is None, saved_minimal
                assert saved_minimal["config"] == updated_minimal
                reread_minimal = get("/api/web/config/playback")
                assert reread_minimal["validationError"] is None, reread_minimal
                assert reread_minimal["config"] == updated_minimal
                assert "bridgeDll" not in reread_minimal["config"]
                assert "asioDll" not in reread_minimal["config"]
                before_untrusted = saved_path.read_bytes()
                assert (
                    request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps(
                            {
                                "revision": reread_minimal["revision"],
                                "config": {
                                    **updated_minimal,
                                    "bridgeDll": "C:/fixture/evil.dll",
                                },
                            }
                        ),
                        headers,
                    )[0]
                    == 400
                )
                assert saved_path.read_bytes() == before_untrusted
                checks.append(
                    "minimal-asio-read-save-reread-and-untrusted-path-rejection"
                )
                saved_path.write_text("{broken", encoding="utf-8")
                broken = get("/api/web/config/playback")
                assert broken["raw"] == "{broken" and broken["config"] is None
                assert saved_path.read_text() == "{broken"
                checks.append("invalid-existing-json-is-readable-for-repair")

                # Live DSP apply endpoint: auth, revision conflict, offline fallback,
                # structural-change rejection, and activeConfigurationRevision reporting.
                saved_path.write_text(json.dumps(config), encoding="utf-8")
                current = get("/api/web/config/playback")
                dsp_payload = json.dumps(
                    {
                        "revision": current["revision"],
                        "config": {**config, "master": 0.8},
                    }
                )
                assert (
                    request(
                        "POST",
                        "/api/web/dsp/apply",
                        dsp_payload,
                        {"Content-Type": "application/json"},
                    )[0]
                    == 403
                )
                assert (
                    request(
                        "POST",
                        "/api/web/dsp/apply",
                        dsp_payload,
                        {**headers, "Origin": "https://evil.example"},
                    )[0]
                    == 403
                )
                assert (
                    request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": "0" * 64,
                                "config": {**config, "master": 0.8},
                            }
                        ),
                        headers,
                    )[0]
                    == 409
                )
                code, body, _ = request(
                    "POST", "/api/web/dsp/apply", dsp_payload, headers
                )
                assert code == 200, (code, body)
                offline_apply = json.loads(body)
                assert set(offline_apply.keys()) == DSP_APPLY_RESPONSE_KEYS, sorted(
                    offline_apply.keys()
                )
                assert (
                    offline_apply["appliedLive"] is False
                    and offline_apply["activeConfigurationRevision"] is None
                    and offline_apply["pendingConfigurationRevision"] is None
                    and offline_apply["dspReloadError"] is None
                    and offline_apply["validationError"] is None
                    and offline_apply["validationErrorDetail"] is None
                    and offline_apply["soloActive"] is False
                    and offline_apply["config"]["master"] == 0.8
                )
                assert not (home / "runtime.json").exists()
                before_offline_transient = saved_path.read_bytes()
                code, body, _ = request(
                    "POST",
                    "/api/web/dsp/apply",
                    json.dumps(
                        {
                            "revision": offline_apply["revision"],
                            "config": {**offline_apply["config"], "master": 0.72},
                            "solo": [True] + [False] * 11,
                            "persist": False,
                        }
                    ),
                    headers,
                )
                assert code == 200, (code, body)
                offline_transient = json.loads(body)
                assert (
                    set(offline_transient.keys()) == TRANSIENT_DSP_APPLY_RESPONSE_KEYS
                ), sorted(offline_transient.keys())
                assert (
                    offline_transient["transient"] is True
                    and offline_transient["soloActive"] is True
                    and offline_transient["exists"] is True
                    and offline_transient["revision"] == offline_apply["revision"]
                    and offline_transient["apply"] == "next-session"
                    and offline_transient["appliedLive"] is False
                    and offline_transient["pendingLive"] is False
                    and offline_transient["activeConfigurationRevision"] is None
                    and offline_transient["pendingConfigurationRevision"] is None
                    and offline_transient["dspReloadError"] is None
                    and offline_transient["validationError"] is None
                    and offline_transient["validationErrorDetail"] is None
                )
                assert saved_path.read_bytes() == before_offline_transient
                checks.append("dsp-apply-auth-conflict-and-offline-fallback")

                # Mock running backend to verify pending, failed, consecutive, and
                # confirmed live DSP reload + activeConfigurationRevision tracking.
                mock_state = {
                    "session_state": "running",
                    "active_rev": offline_apply["revision"],
                    "pending_rev": None,
                    "dsp_error": None,
                    "playback": offline_apply["config"],
                    "reloads": [],
                    "starts": [],
                    "mode": "pending",
                }
                mock_token = "mock-backend-token"
                health = {
                    "mediaFoundation": {
                        "enabled": True,
                        "state": "error",
                        "exitCode": 24,
                    },
                    "pcmCapture": {
                        "enabled": True,
                        "state": "waiting",
                        "sourceCount": 0,
                    },
                    "output": {
                        "state": "running",
                        "receivedFrames": 0,
                        "writtenFrames": 480,
                    },
                }

                class MockBackendHandler(http.server.BaseHTTPRequestHandler):
                    protocol_version = "HTTP/1.1"

                    def log_message(self, format, *args):
                        return

                    def do_POST(self):
                        self.close_connection = True
                        auth = self.headers.get("Authorization")
                        if auth != f"Bearer {mock_token}":
                            self.send_response(403)
                            self.send_header("Content-Length", "0")
                            self.send_header("Connection", "close")
                            self.end_headers()
                            return
                        length = int(self.headers.get("Content-Length", "0"))
                        raw = self.rfile.read(length) if length else b"{}"
                        payload_obj = json.loads(raw.decode("utf-8"))
                        if self.path == "/api/backend/status":
                            reply = {
                                "backend": "ready",
                                "scheduler": "zig",
                                "sessionState": mock_state["session_state"],
                                "inputHealth": health,
                                "dataState": "waiting-or-stale",
                                "session": {
                                    "id": "mock-session",
                                    "playback": mock_state["playback"],
                                    "spatialAudio": mock_state.get("spatial_audio"),
                                    "activeConfigurationRevision": mock_state[
                                        "active_rev"
                                    ],
                                    "pendingConfigurationRevision": mock_state[
                                        "pending_rev"
                                    ],
                                    "dspReloadError": mock_state["dsp_error"],
                                },
                            }
                        elif self.path == "/api/backend/start-session":
                            mock_state["starts"].append(payload_obj)
                            mock_state["session_state"] = "starting"
                            mock_state["playback"] = payload_obj.get("playback")
                            mock_state["active_rev"] = payload_obj.get(
                                "playbackRevision"
                            )
                            mock_state["pending_rev"] = None
                            mock_state["dsp_error"] = None
                            reply = {
                                "backend": "ready",
                                "scheduler": "zig",
                                "sessionState": mock_state["session_state"],
                                "session": {
                                    "id": "mock-session",
                                    "playback": mock_state["playback"],
                                    "activeConfigurationRevision": mock_state[
                                        "active_rev"
                                    ],
                                    "pendingConfigurationRevision": mock_state[
                                        "pending_rev"
                                    ],
                                    "dspReloadError": mock_state["dsp_error"],
                                },
                            }
                        elif self.path == "/api/backend/reload-dsp":
                            mock_state["reloads"].append(payload_obj)
                            on_reload = mock_state.get("on_reload")
                            if on_reload is not None:
                                on_reload(payload_obj)
                            if mock_state["mode"] == "busy":
                                self.send_response(409)
                                self.send_header("Content-Length", "0")
                                self.end_headers()
                                return
                            if mock_state["mode"] == "pending":
                                mock_state["pending_rev"] = payload_obj["revision"]
                                mock_state["dsp_error"] = None
                            elif mock_state["mode"] == "fail":
                                mock_state["pending_rev"] = None
                                mock_state["dsp_error"] = "NoDspPipelineAvailable"
                            else:
                                mock_state["playback"] = payload_obj["playback"]
                                mock_state["active_rev"] = payload_obj["revision"]
                                mock_state["pending_rev"] = None
                                mock_state["dsp_error"] = None
                                if mock_state["mode"] == "drop-reply":
                                    return
                            reply = {
                                "backend": "ready",
                                "scheduler": "zig",
                                "sessionState": "running",
                                "session": {
                                    "id": "mock-session",
                                    "playback": mock_state["playback"],
                                    "activeConfigurationRevision": mock_state[
                                        "active_rev"
                                    ],
                                    "pendingConfigurationRevision": mock_state[
                                        "pending_rev"
                                    ],
                                    "dspReloadError": mock_state["dsp_error"],
                                },
                            }
                        elif self.path == "/api/backend/head-recenter":
                            mock_state["recenter"] = payload_obj
                            reply = {"queued": True, "revisionUs": 7_654_321}
                        elif self.path == "/api/backend/test-signal-start":
                            mock_state["test_signal"] = {
                                "active": True,
                                "running": True,
                                "channelCount": 12,
                                "waveform": payload_obj.get("waveform", "pink"),
                                "channel": payload_obj.get("channel", 0),
                                "frequencyHz": payload_obj.get("frequencyHz", 1000.0),
                                "levelDbfs": payload_obj.get("levelDbfs", -20.0),
                                "remainingSeconds": 60,
                                "leaseSeconds": 60,
                                "error": None,
                            }
                            reply = mock_state["test_signal"]
                        elif self.path == "/api/backend/test-signal-stop":
                            if mock_state.get("fail_test_signal_stop"):
                                self.send_response(500)
                                self.send_header("Content-Length", "0")
                                self.send_header("Connection", "close")
                                self.end_headers()
                                return
                            mock_state["test_signal"] = {
                                "active": False,
                                "running": True,
                                "channelCount": 12,
                                "waveform": "pink",
                                "channel": 0,
                                "frequencyHz": 1000.0,
                                "levelDbfs": -20.0,
                                "remainingSeconds": 0,
                                "leaseSeconds": 60,
                                "error": None,
                            }
                            reply = mock_state["test_signal"]
                        elif self.path == "/api/backend/test-signal-status":
                            if mock_state.get("fail_test_signal_status"):
                                self.send_response(500)
                                self.send_header("Content-Length", "0")
                                self.send_header("Connection", "close")
                                self.end_headers()
                                return
                            reply = mock_state.get(
                                "test_signal",
                                {
                                    "active": False,
                                    "running": True,
                                    "channelCount": 12,
                                    "waveform": "pink",
                                    "channel": 0,
                                    "frequencyHz": 1000.0,
                                    "levelDbfs": -20.0,
                                    "remainingSeconds": 0,
                                    "leaseSeconds": 60,
                                    "error": None,
                                },
                            )
                        else:
                            self.send_response(404)
                            self.send_header("Content-Length", "0")
                            self.send_header("Connection", "close")
                            self.end_headers()
                            return
                        encoded_reply = json.dumps(reply).encode("utf-8")
                        self.send_response(200)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Content-Length", str(len(encoded_reply)))
                        self.send_header("Connection", "close")
                        self.end_headers()
                        self.wfile.write(encoded_reply)

                mock_server = http.server.ThreadingHTTPServer(
                    ("127.0.0.1", 0), MockBackendHandler
                )
                mock_thread = threading.Thread(
                    target=mock_server.serve_forever, daemon=True
                )
                mock_thread.start()
                try:
                    (home / "runtime.json").write_text(
                        json.dumps(
                            {
                                "pid": 1,
                                "scheduler": "zig",
                                "port": mock_server.server_address[1],
                                "token": mock_token,
                            }
                        ),
                        encoding="utf-8",
                    )
                    live_status = get("/api/web/status")
                    assert live_status["backend"]["inputHealth"] == health
                    assert live_status["backend"]["dataState"] == "waiting-or-stale"
                    checks.append("input-health-without-live-render-telemetry")
                    # Forward the actual output probe while the frontend's
                    # independently configured capture format stays untouched.
                    original_playback = mock_state["playback"]
                    mock_state["playback"] = {
                        "renderer": "binaural",
                        "outputBackend": "wasapi",
                        "wasapi": {"endpointId": "mock-output", "mode": "shared"},
                    }
                    for fmt in (
                        "WindowsSonic",
                        "DolbyAtmosForHeadphones",
                        "DTSHeadphoneX",
                        "DolbyAtmosForSpeakers",
                        "DolbyAtmosForHomeTheater",
                        "DTSXUltra",
                        "DTSXForHomeTheater",
                        "off",
                        "unknown",
                        "unavailable",
                        None,
                    ):
                        probe = (
                            {
                                "format": fmt,
                                "maxDynamicObjects": None,
                                "countMismatch": False,
                                "doubleSpatialization": fmt
                                not in ("off", "unknown", "unavailable"),
                            }
                            if fmt
                            else None
                        )
                        mock_state["spatial_audio"] = probe
                        snapshot = get("/api/web/status")
                        assert snapshot["backend"]["session"]["spatialAudio"] == probe
                        assert snapshot["fault"] is None and not snapshot["control"]
                    mock_state["playback"] = original_playback
                    assert not mock_state["reloads"] and not mock_state["starts"]
                    checks.append("wasapi-output-spatial-warning-and-recovery")
                    assert (
                        live_status["activeConfigurationRevision"]
                        == offline_apply["revision"]
                    )
                    assert live_status["pendingConfigurationRevision"] is None
                    assert live_status["dspReloadError"] is None

                    # Structural edit must be rejected by live apply with 409.
                    structural_cfg = {
                        **offline_apply["config"],
                        "driver": "asio:{11111111-1111-1111-1111-111111111111}",
                    }
                    code, body, _ = request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": offline_apply["revision"],
                                "config": structural_cfg,
                            }
                        ),
                        headers,
                    )
                    assert code == 409, (code, body)
                    assert json.loads(body)["error"] == (
                        "RestartRequiredForStructuralChange"
                    )
                    assert len(mock_state["reloads"]) == 0

                    # Live-safe DSP edit before host confirmation returns live-pending
                    # and keeps activeConfigurationRevision on prior revision.
                    live_cfg = {
                        **offline_apply["config"],
                        "master": 0.65,
                        "outputProcessing": {
                            "bypass": False,
                            "limiter": {
                                "enabled": True,
                                "ceiling": 0.9,
                                "releaseMs": 40,
                                "lookaheadFrames": 120,
                            },
                        },
                    }
                    code, body, _ = request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": offline_apply["revision"],
                                "config": live_cfg,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    pending = json.loads(body)
                    assert set(pending.keys()) == DSP_APPLY_RESPONSE_KEYS, sorted(
                        pending.keys()
                    )
                    assert pending["apply"] == "live-pending"
                    assert pending["appliedLive"] is False
                    assert pending["pendingLive"] is True
                    assert (
                        pending["activeConfigurationRevision"]
                        == offline_apply["revision"]
                    )
                    assert (
                        pending["pendingConfigurationRevision"] == pending["revision"]
                    )
                    assert pending["dspReloadError"] is None
                    assert len(mock_state["reloads"]) == 1
                    assert mock_state["reloads"][-1]["preserveConvolution"] is False
                    pending_status = get("/api/web/status")
                    assert (
                        pending_status["activeConfigurationRevision"]
                        == offline_apply["revision"]
                    )
                    assert (
                        pending_status["pendingConfigurationRevision"]
                        == pending["revision"]
                    )

                    # Consecutive second live save while first is pending, then host confirms second.
                    mock_state["mode"] = "apply"
                    live_cfg_v2 = {**live_cfg, "master": 0.55}
                    code, body, _ = request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": pending["revision"],
                                "config": live_cfg_v2,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    applied = json.loads(body)
                    assert set(applied.keys()) == DSP_APPLY_RESPONSE_KEYS, sorted(
                        applied.keys()
                    )
                    assert applied["apply"] == "live-applied"
                    assert applied["appliedLive"] is True
                    assert applied["pendingLive"] is False
                    assert applied["activeConfigurationRevision"] == applied["revision"]
                    assert applied["pendingConfigurationRevision"] is None
                    assert applied["soloActive"] is False
                    assert len(mock_state["reloads"]) == 2
                    assert mock_state["reloads"][-1]["preserveConvolution"] is False
                    assert (
                        get("/api/web/status")["activeConfigurationRevision"]
                        == applied["revision"]
                    )

                    # Ephemeral Solo (persist: false) must preserve playback.json and report
                    # exact transient response keys across pending, applied, cleared, and failed reloads.
                    before_transient_bytes = saved_path.read_bytes()
                    reloads_before_transient = len(mock_state["reloads"])
                    mock_state["mode"] = "pending"
                    code, body, _ = request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": applied["revision"],
                                "config": live_cfg_v2,
                                "solo": [True] + [False] * 11,
                                "persist": False,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    transient_pending = json.loads(body)
                    assert (
                        set(transient_pending.keys())
                        == TRANSIENT_DSP_APPLY_RESPONSE_KEYS
                    ), sorted(transient_pending.keys())
                    assert transient_pending["transient"] is True
                    assert transient_pending["soloActive"] is True
                    assert transient_pending["exists"] is True
                    assert transient_pending["revision"] == applied["revision"]
                    assert transient_pending["apply"] == "live-pending"
                    assert transient_pending["appliedLive"] is False
                    assert transient_pending["pendingLive"] is True
                    assert (
                        transient_pending["activeConfigurationRevision"]
                        == applied["revision"]
                    )
                    assert (
                        transient_pending["pendingConfigurationRevision"]
                        == applied["revision"]
                    )
                    assert transient_pending["dspReloadError"] is None
                    assert transient_pending["validationError"] is None
                    assert transient_pending["validationErrorDetail"] is None
                    assert saved_path.read_bytes() == before_transient_bytes
                    assert len(mock_state["reloads"]) == reloads_before_transient + 1
                    assert (
                        mock_state["reloads"][-1]["playback"]["outputProcessing"][
                            "mute"
                        ]
                        == [False] + [True] * 11
                    )
                    assert mock_state["reloads"][-1]["preserveConvolution"] is True

                    mock_state["mode"] = "apply"
                    code, body, _ = request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": applied["revision"],
                                "config": live_cfg_v2,
                                "solo": [True] + [False] * 11,
                                "persist": False,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    transient_applied = json.loads(body)
                    assert (
                        set(transient_applied.keys())
                        == TRANSIENT_DSP_APPLY_RESPONSE_KEYS
                    ), sorted(transient_applied.keys())
                    assert transient_applied["transient"] is True
                    assert transient_applied["soloActive"] is True
                    assert transient_applied["apply"] == "live-applied"
                    assert transient_applied["appliedLive"] is True
                    assert transient_applied["pendingLive"] is False
                    assert (
                        transient_applied["activeConfigurationRevision"]
                        == applied["revision"]
                    )
                    assert transient_applied["pendingConfigurationRevision"] is None
                    assert transient_applied["dspReloadError"] is None
                    assert saved_path.read_bytes() == before_transient_bytes
                    assert mock_state["reloads"][-1]["preserveConvolution"] is True

                    code, body, _ = request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": applied["revision"],
                                "config": live_cfg_v2,
                                "solo": [False] * 12,
                                "persist": False,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    transient_cleared = json.loads(body)
                    assert (
                        set(transient_cleared.keys())
                        == TRANSIENT_DSP_APPLY_RESPONSE_KEYS
                    ), sorted(transient_cleared.keys())
                    assert transient_cleared["transient"] is True
                    assert transient_cleared["soloActive"] is False
                    assert transient_cleared["apply"] == "live-applied"
                    assert transient_cleared["appliedLive"] is True
                    assert transient_cleared["pendingLive"] is False
                    assert saved_path.read_bytes() == before_transient_bytes
                    assert mock_state["reloads"][-1]["preserveConvolution"] is True

                    mock_state["mode"] = "fail"
                    code, body, _ = request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": applied["revision"],
                                "config": live_cfg_v2,
                                "solo": [False, True] + [False] * 10,
                                "persist": False,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    transient_failed = json.loads(body)
                    assert (
                        set(transient_failed.keys())
                        == TRANSIENT_DSP_APPLY_RESPONSE_KEYS
                    ), sorted(transient_failed.keys())
                    assert transient_failed["transient"] is True
                    assert transient_failed["soloActive"] is True
                    assert transient_failed["exists"] is True
                    assert transient_failed["revision"] == applied["revision"]
                    assert transient_failed["apply"] == "live-failed"
                    assert transient_failed["appliedLive"] is False
                    assert transient_failed["pendingLive"] is False
                    assert (
                        transient_failed["activeConfigurationRevision"]
                        == applied["revision"]
                    )
                    assert transient_failed["pendingConfigurationRevision"] is None
                    assert (
                        transient_failed["dspReloadError"] == "NoDspPipelineAvailable"
                    )
                    assert transient_failed["validationError"] is None
                    assert transient_failed["validationErrorDetail"] is None
                    assert saved_path.read_bytes() == before_transient_bytes
                    assert mock_state["reloads"][-1]["preserveConvolution"] is True

                    # Failed live apply preserves prior activeConfigurationRevision and reports error.
                    mock_state["mode"] = "fail"
                    failed_cfg = {**live_cfg_v2, "master": 0.45}
                    code, body, _ = request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": applied["revision"],
                                "config": failed_cfg,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    failed_apply = json.loads(body)
                    assert set(failed_apply.keys()) == DSP_APPLY_RESPONSE_KEYS, sorted(
                        failed_apply.keys()
                    )
                    assert failed_apply["apply"] == "live-failed"
                    assert failed_apply["appliedLive"] is False
                    assert failed_apply["pendingLive"] is False
                    assert (
                        failed_apply["activeConfigurationRevision"]
                        == applied["revision"]
                    )
                    assert failed_apply["dspReloadError"] == "NoDspPipelineAvailable"
                    assert mock_state["reloads"][-1]["preserveConvolution"] is False
                    failed_status = get("/api/web/status")
                    assert (
                        failed_status["activeConfigurationRevision"]
                        == applied["revision"]
                    )
                    assert failed_status["dspReloadError"] == "NoDspPipelineAvailable"

                    # Save-only structural edit keeps activeConfigurationRevision on prior rev.
                    code, body, _ = request(
                        "PUT",
                        "/api/web/config/playback",
                        json.dumps(
                            {
                                "revision": failed_apply["revision"],
                                "config": structural_cfg,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    drifted = json.loads(body)
                    assert drifted["revision"] != applied["revision"]
                    assert (
                        get("/api/web/status")["activeConfigurationRevision"]
                        == applied["revision"]
                    )
                    checks.append("live-dsp-apply-and-active-revision-tracking")

                    # Live WASAPI calibration edits (lsac.trim and lsac.delayFrames) must apply live
                    # with HTTP 200 while structural WASAPI edits still return HTTP 409.
                    wasapi_live_base = {
                        "outputBackend": "wasapi",
                        "outputLayout": "7.1.4",
                        "sampleRate": 48000,
                        "renderer": "roar",
                        "mode": "olr",
                        "wasapi": {
                            "endpointId": "{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}",
                            "mode": "shared",
                            "periodFrames": 480,
                        },
                        "lsac": {
                            "enabled": True,
                            "filterFile": "C:/fixture/filters.nbf",
                            "trim": [1.0, 1.0],
                            "delayFrames": [0, 0],
                        },
                    }
                    saved_path.write_text(
                        json.dumps(wasapi_live_base), encoding="utf-8"
                    )
                    wasapi_web = get("/api/web/config/playback")
                    assert wasapi_web["validationError"] is None, wasapi_web
                    mock_state["session_state"] = "running"
                    mock_state["mode"] = "apply"
                    mock_state["active_rev"] = wasapi_web["revision"]
                    mock_state["pending_rev"] = None
                    mock_state["dsp_error"] = None
                    mock_state["playback"] = {
                        **wasapi_live_base,
                        "bridgeDll": str(
                            root / "build/nsp-product/runtime/release/nsp_croksor.dll"
                        ),
                        "wasapi": {
                            **wasapi_live_base["wasapi"],
                            "dllPath": str(wasapi_dll),
                        },
                    }
                    reloads_before_wasapi = len(mock_state["reloads"])
                    wasapi_calibrated = {
                        **wasapi_live_base,
                        "lsac": {
                            **wasapi_live_base["lsac"],
                            "trim": [0.95, 1.0],
                            "delayFrames": [4, 2],
                        },
                    }
                    code, body, _ = request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": wasapi_web["revision"],
                                "config": wasapi_calibrated,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    wasapi_applied = json.loads(body)
                    assert wasapi_applied["apply"] == "live-applied", wasapi_applied
                    assert wasapi_applied["appliedLive"] is True, wasapi_applied
                    assert (
                        wasapi_applied["activeConfigurationRevision"]
                        == wasapi_applied["revision"]
                    )
                    assert len(mock_state["reloads"]) == reloads_before_wasapi + 1
                    assert mock_state["reloads"][-1]["playback"]["lsac"]["trim"] == [
                        0.95,
                        1.0,
                    ]
                    assert mock_state["reloads"][-1]["playback"]["lsac"][
                        "delayFrames"
                    ] == [4, 2]
                    for structural_delta in (
                        {
                            "wasapi": {
                                **wasapi_calibrated["wasapi"],
                                "endpointId": "{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}",
                            }
                        },
                        {
                            "wasapi": {
                                **wasapi_calibrated["wasapi"],
                                "mode": "exclusive",
                            }
                        },
                        {
                            "wasapi": {
                                **wasapi_calibrated["wasapi"],
                                "periodFrames": 240,
                            }
                        },
                        {
                            "lsac": {
                                **wasapi_calibrated["lsac"],
                                "filterFile": "C:/fixture/other.nbf",
                            }
                        },
                    ):
                        code, body, _ = request(
                            "POST",
                            "/api/web/dsp/apply",
                            json.dumps(
                                {
                                    "revision": wasapi_applied["revision"],
                                    "config": {**wasapi_calibrated, **structural_delta},
                                }
                            ),
                            headers,
                        )
                        assert code == 409, (structural_delta, code, body)
                        assert (
                            json.loads(body)["error"]
                            == "RestartRequiredForStructuralChange"
                        ), (structural_delta, body)
                    checks.append(
                        "wasapi-live-calibration-apply-and-structural-rejection"
                    )
                    check_headphone_reload(
                        request, headers, saved_path, mock_state, root
                    )
                    checks.append("binaural-live-profiles-and-tracker-restart-boundary")
                    check_pcm_stereo_gain(
                        request, headers, saved_path, mock_state, root
                    )
                    checks.append("stereo-pcm-live-gain-and-transient-solo-isolation")

                    # Minimal config omitting module paths starts cleanly via control.zig
                    # and reports its first activeConfigurationRevision equal to Web's raw file revision.
                    minimal_raw = (
                        '{\n  "outputBackend": "asio",\n'
                        '  "driver": "asio:test",\n'
                        '  "master": 0.5\n}\n'
                    )
                    saved_path.write_text(minimal_raw, encoding="utf-8")
                    minimal_web = get("/api/web/config/playback")
                    assert minimal_web["validationError"] is None, minimal_web
                    minimal_web_rev = minimal_web["revision"]
                    assert (
                        minimal_web_rev
                        == hashlib.sha256(saved_path.read_bytes()).hexdigest()
                    )
                    mock_state["session_state"] = "idle"
                    mock_state["active_rev"] = None
                    mock_state["pending_rev"] = None
                    mock_state["dsp_error"] = None
                    mock_state["playback"] = None
                    inferred_root = Path(args.host).resolve().parents[2]
                    start_res = subprocess.run(
                        [
                            str(Path(args.host).resolve()),
                            "start",
                            "--owner-pid",
                            str(os.getpid()),
                            "--endpoint",
                            "fixture",
                            "--playback-config",
                            str(saved_path),
                            "--root",
                            str(inferred_root),
                            "--home",
                            str(home),
                        ],
                        capture_output=True,
                        text=True,
                        timeout=15,
                    )
                    assert start_res.returncode == 11, (
                        start_res.returncode,
                        start_res.stdout,
                        start_res.stderr,
                    )
                    assert len(mock_state["starts"]) == 1
                    started_payload = mock_state["starts"][0]
                    assert started_payload["playbackRevision"] == minimal_web_rev
                    assert (
                        Path(started_payload["playback"]["bridgeDll"]).resolve()
                        == (
                            inferred_root
                            / "build/nsp-product/runtime/release/nsp_croksor.dll"
                        ).resolve()
                    )
                    assert (
                        Path(started_payload["playback"]["asioDll"]).resolve()
                        == (
                            inferred_root
                            / "build/backend-relocation-20261022/asio/NSP.AsioOutput.dll"
                        ).resolve()
                    )
                    first_status = get("/api/web/status")
                    assert (
                        first_status["activeConfigurationRevision"] == minimal_web_rev
                    )

                    # Live DSP apply also supports omitted module paths and rejects untrusted paths.
                    mock_state["session_state"] = "running"
                    mock_state["mode"] = "apply"
                    mock_state["playback"] = {
                        **started_payload["playback"],
                        "bridgeDll": str(
                            root / "build/nsp-product/runtime/release/nsp_croksor.dll"
                        ),
                        "asioDll": str(
                            root
                            / "build/backend-relocation-20261022/asio/NSP.AsioOutput.dll"
                        ),
                    }
                    code, body, _ = request(
                        "POST",
                        "/api/web/dsp/apply",
                        json.dumps(
                            {
                                "revision": minimal_web_rev,
                                "config": {
                                    "outputBackend": "asio",
                                    "driver": "asio:test",
                                    "master": 0.65,
                                },
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    applied_minimal = json.loads(body)
                    assert applied_minimal["apply"] == "live-applied"
                    assert (
                        applied_minimal["activeConfigurationRevision"]
                        == applied_minimal["revision"]
                    )
                    assert (
                        request(
                            "POST",
                            "/api/web/dsp/apply",
                            json.dumps(
                                {
                                    "revision": applied_minimal["revision"],
                                    "config": {
                                        "outputBackend": "asio",
                                        "bridgeDll": "C:/fixture/evil.dll",
                                        "driver": "asio:test",
                                        "master": 0.6,
                                    },
                                }
                            ),
                            headers,
                        )[0]
                        == 400
                    )
                    checks.append(
                        "minimal-config-start-revision-parity-and-live-dsp-confinement"
                    )

                    # Named DSP presets: auth, path traversal/reserved name/untrusted DLL rejection,
                    # CRUD, live-compatible activation via reload-dsp, and structural restart-required activation.
                    daytime_cfg = {
                        "outputBackend": "asio",
                        "driver": "asio:test",
                        "master": 0.9,
                        "outputProcessing": {
                            "bypass": False,
                            "limiter": {
                                "enabled": True,
                                "ceiling": 0.99,
                                "releaseMs": 50,
                                "lookaheadFrames": 0,
                            },
                        },
                    }
                    late_night_cfg = {
                        "outputBackend": "asio",
                        "driver": "asio:test",
                        "master": 0.55,
                        "outputProcessing": {
                            "bypass": False,
                            "limiter": {
                                "enabled": True,
                                "ceiling": 0.85,
                                "releaseMs": 120,
                                "lookaheadFrames": 48,
                            },
                        },
                    }
                    structural_preset_cfg = {
                        "outputBackend": "asio",
                        "driver": "asio:{22222222-2222-2222-2222-222222222222}",
                        "master": 0.7,
                    }
                    # Auth & Origin enforcement on PUT / POST / DELETE preset routes.
                    assert (
                        request(
                            "PUT",
                            "/api/web/presets/Daytime",
                            json.dumps({"config": daytime_cfg}),
                            {"Content-Type": "application/json"},
                        )[0]
                        == 403
                    )
                    assert (
                        request(
                            "PUT",
                            "/api/web/presets/Daytime",
                            json.dumps({"config": daytime_cfg}),
                            {**headers, "Origin": "https://evil.example"},
                        )[0]
                        == 403
                    )
                    assert (
                        request(
                            "DELETE",
                            "/api/web/presets/Daytime",
                            "",
                            {"Content-Type": "application/json"},
                        )[0]
                        == 403
                    )
                    assert (
                        request(
                            "POST",
                            "/api/web/presets/Daytime/activate",
                            "{}",
                            {"Content-Type": "application/json"},
                        )[0]
                        == 403
                    )
                    # Reject path traversal, control chars, reserved Windows names, and untrusted DLL paths.
                    for bad_name in (
                        "..",
                        "../escape",
                        "%2e%2e",
                        "foo%2fbar",
                        "foo%5cbar",
                        "bad%0aname",
                        "CON",
                        "nul.json",
                        "COM1",
                    ):
                        code, body, _ = request(
                            "PUT",
                            f"/api/web/presets/{bad_name}",
                            json.dumps({"config": daytime_cfg}),
                            headers,
                        )
                        assert code == 400, (bad_name, code, body)
                        assert json.loads(body)["error"] == "InvalidPresetName", (
                            bad_name,
                            body,
                        )
                    code, body, _ = request(
                        "PUT",
                        "/api/web/presets/Untrusted",
                        json.dumps(
                            {
                                "config": {
                                    **daytime_cfg,
                                    "bridgeDll": "C:/fixture/evil.dll",
                                }
                            }
                        ),
                        headers,
                    )
                    assert code == 400, (code, body)
                    assert json.loads(body)["error"] == "UntrustedModulePath", body
                    assert not (home / "presets" / "Untrusted.json").exists()

                    # Save three presets: Daytime, Late-Night Limiter, and Structural.
                    for pname, pcfg in (
                        ("Daytime", daytime_cfg),
                        ("Late-Night%20Limiter", late_night_cfg),
                        ("Structural", structural_preset_cfg),
                    ):
                        code, body, _ = request(
                            "PUT",
                            f"/api/web/presets/{pname}",
                            json.dumps({"config": pcfg}),
                            headers,
                        )
                        assert code == 200, (pname, code, body)

                    # Create-only semantics: duplicate and case-only collisions return 409 without modifying existing file.
                    daytime_path = home / "presets" / "Daytime.json"
                    daytime_before = daytime_path.read_bytes()
                    for dup_name in ("Daytime", "daytime", "DAYTIME"):
                        code, body, _ = request(
                            "PUT",
                            f"/api/web/presets/{dup_name}",
                            json.dumps({"config": {**daytime_cfg, "master": 0.42}}),
                            headers,
                        )
                        assert code == 409, (dup_name, code, body)
                        assert json.loads(body)["error"] == "PresetAlreadyExists", (
                            dup_name,
                            body,
                        )
                        assert daytime_path.read_bytes() == daytime_before
                    # Explicit overwrite=true updates the existing preset.
                    code, body, _ = request(
                        "PUT",
                        "/api/web/presets/Daytime",
                        json.dumps(
                            {
                                "config": {**daytime_cfg, "master": 0.92},
                                "overwrite": True,
                            }
                        ),
                        headers,
                    )
                    assert code == 200, (code, body)
                    assert json.loads(daytime_path.read_text())["master"] == 0.92
                    # Restore Daytime master back to 0.9 with explicit overwrite.
                    code, body, _ = request(
                        "PUT",
                        "/api/web/presets/Daytime",
                        json.dumps({"config": daytime_cfg, "overwrite": True}),
                        headers,
                    )
                    assert code == 200, (code, body)

                    fetched = get("/api/web/presets/Late-Night%20Limiter")
                    assert fetched["name"] == "Late-Night Limiter"
                    assert fetched["config"]["master"] == 0.55
                    assert fetched["validationError"] is None

                    listed = get("/api/web/presets")
                    assert listed["sessionRunning"] is True
                    by_name = {item["name"]: item for item in listed["presets"]}
                    assert set(by_name.keys()) == {
                        "Daytime",
                        "Late-Night Limiter",
                        "Structural",
                    }
                    assert by_name["Daytime"]["liveCompatible"] is True
                    assert by_name["Late-Night Limiter"]["liveCompatible"] is True
                    assert by_name["Structural"]["liveCompatible"] is False

                    # Stale revision activation is rejected with 409 before modifying playback.json or playback.json.bak.
                    reloads_before_stale = len(mock_state["reloads"])
                    playback_before_stale = saved_path.read_bytes()
                    backup_before_stale = (
                        backup_path.read_bytes() if backup_path.exists() else None
                    )
                    code, body, _ = request(
                        "POST",
                        "/api/web/presets/Late-Night%20Limiter/activate",
                        json.dumps({"revision": "0" * 64}),
                        headers,
                    )
                    assert code == 409, (code, body)
                    assert json.loads(body)["error"] == "RevisionConflict", body
                    assert saved_path.read_bytes() == playback_before_stale
                    assert (
                        backup_path.read_bytes() if backup_path.exists() else None
                    ) == backup_before_stale
                    assert len(mock_state["reloads"]) == reloads_before_stale

                    # Missing revision body is rejected with 400 before modifying either file.
                    code, body, _ = request(
                        "POST",
                        "/api/web/presets/Late-Night%20Limiter/activate",
                        "{}",
                        headers,
                    )
                    assert code == 400, (code, body)
                    assert saved_path.read_bytes() == playback_before_stale
                    assert (
                        backup_path.read_bytes() if backup_path.exists() else None
                    ) == backup_before_stale
                    assert len(mock_state["reloads"]) == reloads_before_stale

                    # Activate live-compatible preset -> backs up playback.json, writes preset, calls reload-dsp.
                    current_playback = get("/api/web/config/playback")
                    reloads_before = len(mock_state["reloads"])
                    before_activate_bytes = saved_path.read_bytes()
                    code, body, _ = request(
                        "POST",
                        "/api/web/presets/Late-Night%20Limiter/activate",
                        json.dumps({"revision": current_playback["revision"]}),
                        headers,
                    )
                    assert code == 200, (code, body)
                    activated = json.loads(body)
                    assert set(activated.keys()) == PRESET_ACTIVATION_RESPONSE_KEYS, (
                        sorted(activated.keys())
                    )
                    assert activated["apply"] == "live-applied"
                    assert activated["appliedLive"] is True
                    assert activated["requiresRestart"] is False
                    assert activated["liveCompatible"] is True
                    assert activated["preset"] == "Late-Night Limiter"
                    assert (
                        activated["activeConfigurationRevision"]
                        == activated["revision"]
                    )
                    assert activated["pendingConfigurationRevision"] is None
                    assert activated["dspReloadError"] is None
                    assert activated["validationError"] is None
                    assert activated["validationErrorDetail"] is None
                    assert len(mock_state["reloads"]) == reloads_before + 1
                    assert mock_state["reloads"][-1]["preserveConvolution"] is False
                    assert backup_path.read_bytes() == before_activate_bytes
                    assert json.loads(saved_path.read_text())["master"] == 0.55

                    # Active flag reflects the newly active preset.
                    listed_after = get("/api/web/presets")
                    by_name_after = {
                        item["name"]: item for item in listed_after["presets"]
                    }
                    assert by_name_after["Late-Night Limiter"]["active"] is True
                    assert by_name_after["Daytime"]["active"] is False

                    # Activate structurally different preset -> writes playback.json, does NOT call reload-dsp.
                    reloads_before_struct = len(mock_state["reloads"])
                    code, body, _ = request(
                        "POST",
                        "/api/web/presets/Structural/activate",
                        json.dumps({"revision": activated["revision"]}),
                        headers,
                    )
                    assert code == 200, (code, body)
                    struct_res = json.loads(body)
                    assert set(struct_res.keys()) == PRESET_ACTIVATION_RESPONSE_KEYS, (
                        sorted(struct_res.keys())
                    )
                    assert struct_res["apply"] == "restart-required"
                    assert struct_res["appliedLive"] is False
                    assert struct_res["requiresRestart"] is True
                    assert struct_res["liveCompatible"] is False
                    assert struct_res["pendingConfigurationRevision"] is None
                    assert struct_res["dspReloadError"] is None
                    assert struct_res["validationError"] is None
                    assert struct_res["validationErrorDetail"] is None
                    assert len(mock_state["reloads"]) == reloads_before_struct
                    assert (
                        json.loads(saved_path.read_text())["driver"]
                        == "asio:{22222222-2222-2222-2222-222222222222}"
                    )

                    # Delete preset and verify 404 thereafter.
                    code, body, _ = request(
                        "DELETE", "/api/web/presets/Structural", "", headers
                    )
                    assert code == 200 and json.loads(body)["deleted"] is True
                    assert request("GET", "/api/web/presets/Structural")[0] == 404
                    assert (
                        request("DELETE", "/api/web/presets/Structural", "", headers)[0]
                        == 404
                    )
                    checks.append("named-dsp-presets-crud-live-reload-and-guardrails")

                    # Recenter acts only on the current session, without posting a
                    # pose, rewriting playback settings or reloading the DSP.
                    recenter = "/api/web/head-tracking/recenter"
                    target = {"sessionId": "mock-session"}
                    previous = saved_path.read_bytes()
                    reload_count = len(mock_state["reloads"])
                    assert request("POST", recenter, "{}", {})[0] == 403
                    assert (
                        request(
                            "POST",
                            recenter,
                            json.dumps(target),
                            {**headers, "Origin": "https://example.invalid"},
                        )[0]
                        == 403
                    )
                    for invalid in ({}, {"sessionId": ""}, {**target, "pose": [1]}):
                        assert (
                            request("POST", recenter, json.dumps(invalid), headers)[0]
                            == 400
                        )
                    assert "recenter" not in mock_state
                    code, body, _ = request(
                        "POST", recenter, json.dumps(target), headers
                    )
                    assert code == 200 and json.loads(body) == {
                        "queued": True,
                        "revisionUs": 7_654_321,
                    }
                    assert mock_state["recenter"] == target
                    assert len(mock_state["reloads"]) == reload_count
                    assert previous == saved_path.read_bytes()
                    checks.append("head-recenter-session-auth-and-transient-isolation")

                    # Test-signal routes: auth + origin enforcement, start/status/stop, ceiling validation, zero playback.json writes.
                    saved_before_test = saved_path.read_text(encoding="utf-8")
                    assert request("GET", "/api/web/test-signal/status")[0] == 403
                    assert (
                        request(
                            "POST",
                            "/api/web/test-signal/start",
                            json.dumps(
                                {
                                    "waveform": "pink",
                                    "channel": 2,
                                    "levelDbfs": -20.0,
                                }
                            ),
                            {"Content-Type": "application/json"},
                        )[0]
                        == 403
                    )
                    assert (
                        request(
                            "POST",
                            "/api/web/test-signal/stop",
                            "{}",
                            {"Content-Type": "application/json"},
                        )[0]
                        == 403
                    )
                    assert (
                        request(
                            "GET",
                            "/api/web/test-signal/status",
                            "",
                            {**headers, "Origin": "https://evil.example"},
                        )[0]
                        == 403
                    )
                    assert (
                        request(
                            "POST",
                            "/api/web/test-signal/start",
                            json.dumps(
                                {
                                    "waveform": "pink",
                                    "channel": 2,
                                    "levelDbfs": -5.0,
                                }
                            ),
                            headers,
                        )[0]
                        == 400
                    )
                    code, body, _ = request(
                        "POST",
                        "/api/web/test-signal/start",
                        json.dumps(
                            {
                                "waveform": "pink",
                                "channel": 2,
                                "frequencyHz": 1000.0,
                                "levelDbfs": -20.0,
                            }
                        ),
                        headers,
                    )
                    assert code == 200
                    started_sig = json.loads(body)
                    assert started_sig["active"] is True
                    assert started_sig["channel"] == 2
                    code, body, _ = request(
                        "GET", "/api/web/test-signal/status", "", headers
                    )
                    assert code == 200 and json.loads(body)["active"] is True
                    # Stop IPC failure while session is running must return 503 (never 200 active=false).
                    mock_state["fail_test_signal_stop"] = True
                    code, body, _ = request(
                        "POST", "/api/web/test-signal/stop", "{}", headers
                    )
                    assert code == 503
                    assert json.loads(body)["error"] == "TestSignalStopFailed"
                    code, body, _ = request(
                        "GET", "/api/web/test-signal/status", "", headers
                    )
                    assert code == 200 and json.loads(body)["active"] is True
                    # Status IPC failure must also return 503 instead of fabricating active=false.
                    mock_state["fail_test_signal_status"] = True
                    code, body, _ = request(
                        "GET", "/api/web/test-signal/status", "", headers
                    )
                    assert code == 503
                    assert json.loads(body)["error"] == "TestSignalUnavailable"
                    # Retry Stop after backend IPC recovers -> confirmed 200 active=false.
                    mock_state["fail_test_signal_stop"] = False
                    mock_state["fail_test_signal_status"] = False
                    code, body, _ = request(
                        "POST", "/api/web/test-signal/stop", "{}", headers
                    )
                    assert code == 200 and json.loads(body)["active"] is False
                    # Global DSP bypass blocks starting a test signal with HTTP 409 TestSignalBlockedByBypass.
                    prev_bypass = (
                        mock_state["playback"]
                        .setdefault("outputProcessing", {})
                        .get("bypass", False)
                    )
                    mock_state["playback"]["outputProcessing"]["bypass"] = True
                    code, body, _ = request(
                        "POST",
                        "/api/web/test-signal/start",
                        json.dumps(
                            {
                                "waveform": "sine",
                                "channel": 2,
                                "frequencyHz": 1000,
                                "levelDbfs": -20.0,
                            }
                        ),
                        headers,
                    )
                    mock_state["playback"]["outputProcessing"]["bypass"] = prev_bypass
                    assert code == 409
                    assert json.loads(body)["error"] == "TestSignalBlockedByBypass"
                    assert saved_path.read_text(encoding="utf-8") == saved_before_test
                    checks.append("test-signal-routes-auth-and-transient-isolation")
                finally:
                    mock_server.shutdown()
                    mock_server.server_close()
                    mock_thread.join(timeout=2)
                    (home / "runtime.json").unlink(missing_ok=True)
                # Absent backend/session (no runtime.json) confirms silence with HTTP 200 active=false.
                code, body, _ = request(
                    "POST", "/api/web/test-signal/stop", "{}", headers
                )
                assert code == 200
                absent_stop = json.loads(body)
                assert (
                    absent_stop["active"] is False and absent_stop["running"] is False
                )
                checks.append("test-signal-stop-failure-retry-and-absent-session")

                # Concurrent worker pool regression: a held partial TCP socket and a slow
                # GET /api/web/status must not block GET /api/web/bootstrap beyond 100 ms.
                slow_started = threading.Event()
                slow_release = threading.Event()

                class SlowBackendHandler(http.server.BaseHTTPRequestHandler):
                    def log_message(self, format, *args):
                        return

                    def do_POST(self):
                        length = int(self.headers.get("Content-Length", "0"))
                        if length:
                            self.rfile.read(length)
                        slow_started.set()
                        slow_release.wait(timeout=1.0)
                        payload = json.dumps(
                            {
                                "backend": "ready",
                                "scheduler": "zig",
                                "sessionState": "idle",
                                "dataState": "disconnected",
                            }
                        ).encode("utf-8")
                        self.send_response(200)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Content-Length", str(len(payload)))
                        self.end_headers()
                        self.wfile.write(payload)

                slow_backend = http.server.ThreadingHTTPServer(
                    ("127.0.0.1", 0), SlowBackendHandler
                )
                slow_thread = threading.Thread(
                    target=slow_backend.serve_forever, daemon=True
                )
                slow_thread.start()
                home.mkdir(parents=True, exist_ok=True)
                (home / "runtime.json").write_text(
                    json.dumps(
                        {
                            "scheduler": "zig",
                            "port": slow_backend.server_address[1],
                            "token": "slow-mock-token",
                        }
                    ),
                    encoding="utf-8",
                )
                slow_status_result = {}

                def run_slow_status():
                    slow_status_result["reply"] = request("GET", "/api/web/status")

                status_thread = threading.Thread(target=run_slow_status, daemon=True)
                held = socket.create_connection(("127.0.0.1", port), timeout=2)
                try:
                    held.sendall(b"GET /api/web/bootstrap HTTP/1.1\r\n")
                    status_thread.start()
                    assert slow_started.wait(timeout=2.0), (
                        "Slow status request did not reach mock backend"
                    )
                    started = time.monotonic()
                    code, body, _ = request("GET", "/api/web/bootstrap")
                    elapsed = time.monotonic() - started
                    assert code == 200, (code, body)
                    assert elapsed < 0.1, (
                        f"GET /api/web/bootstrap took {elapsed * 1000:.1f} ms under concurrent load"
                    )
                finally:
                    slow_release.set()
                    held.close()
                    status_thread.join(timeout=3.0)
                    slow_backend.shutdown()
                    slow_backend.server_close()
                    slow_thread.join(timeout=2.0)
                    (home / "runtime.json").unlink(missing_ok=True)
                assert slow_status_result.get("reply", (0,))[0] == 200
                checks.append(
                    "concurrent-requests-do-not-block-on-held-socket-or-slow-status"
                )
                # Verify web_host prefers web-runtime.json over admin runtime.json when both exist.
                seen_tokens = []

                class TokenCaptureHandler(http.server.BaseHTTPRequestHandler):
                    protocol_version = "HTTP/1.1"

                    def log_message(self, format, *args):
                        return

                    def do_POST(self):
                        self.close_connection = True
                        length = int(self.headers.get("Content-Length", "0"))
                        if length:
                            self.rfile.read(length)
                        seen_tokens.append(self.headers.get("Authorization", ""))
                        payload = json.dumps(
                            {
                                "scheduler": "zig",
                                "sessionState": "idle",
                                "activePlayback": None,
                                "activeConfigurationRevision": None,
                            }
                        ).encode("utf-8")
                        self.send_response(200)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Content-Length", str(len(payload)))
                        self.send_header("Connection", "close")
                        self.end_headers()
                        self.wfile.write(payload)

                token_backend = http.server.ThreadingHTTPServer(
                    ("127.0.0.1", 0), TokenCaptureHandler
                )
                token_thread = threading.Thread(
                    target=token_backend.serve_forever, daemon=True
                )
                token_thread.start()
                try:
                    (home / "runtime.json").write_text(
                        json.dumps(
                            {
                                "scheduler": "zig",
                                "port": token_backend.server_address[1],
                                "token": "admin-secret-token",
                            }
                        ),
                        encoding="utf-8",
                    )
                    (home / "web-runtime.json").write_text(
                        json.dumps(
                            {
                                "scheduler": "zig",
                                "port": token_backend.server_address[1],
                                "token": "web-scoped-token",
                            }
                        ),
                        encoding="utf-8",
                    )
                    code, body, _ = request("GET", "/api/web/status")
                    assert code == 200, (code, body)
                    token_status = json.loads(body.decode("utf-8")).get("backend")
                    assert (
                        isinstance(token_status, dict)
                        and token_status.get("scheduler") == "zig"
                        and token_status.get("sessionState") == "idle"
                    ), body
                    assert seen_tokens == ["Bearer web-scoped-token"], seen_tokens
                finally:
                    token_backend.shutdown()
                    token_backend.server_close()
                    token_thread.join(timeout=2.0)
                    (home / "web-runtime.json").unlink(missing_ok=True)
                    (home / "runtime.json").unlink(missing_ok=True)
                checks.append("web-host-prefers-least-privilege-web-runtime-token")
            finally:
                host.terminate()
                host.wait(timeout=5)
        # Non-elevated web-host without --home must fall back to %LOCALAPPDATA%\Merula\web-runtime.json
        # when %ProgramData%\Merula\WebRuntime\web-runtime.json is absent.
        with tempfile.TemporaryDirectory(
            prefix="web-no-home-", dir=root / "build"
        ) as no_home_tmp:
            no_home_base = Path(no_home_tmp).resolve()
            fake_local = no_home_base / "local"
            fake_pd = no_home_base / "pd"
            (fake_local / "Merula").mkdir(parents=True)
            fake_pd.mkdir(parents=True)
            no_home_tokens = []

            class FallbackTokenHandler(http.server.BaseHTTPRequestHandler):
                protocol_version = "HTTP/1.1"

                def log_message(self, format, *args):
                    return

                def do_POST(self):
                    self.close_connection = True
                    length = int(self.headers.get("Content-Length", "0"))
                    if length:
                        self.rfile.read(length)
                    no_home_tokens.append(self.headers.get("Authorization", ""))
                    payload = json.dumps(
                        {
                            "scheduler": "zig",
                            "sessionState": "idle",
                            "activePlayback": None,
                            "activeConfigurationRevision": None,
                        }
                    ).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)

            fb_backend = http.server.ThreadingHTTPServer(
                ("127.0.0.1", 0), FallbackTokenHandler
            )
            fb_thread = threading.Thread(target=fb_backend.serve_forever, daemon=True)
            fb_thread.start()
            with socket.socket() as no_home_sock:
                no_home_sock.bind(("127.0.0.1", 0))
                no_home_port = no_home_sock.getsockname()[1]
            no_home_env = dict(
                os.environ, LOCALAPPDATA=str(fake_local), PROGRAMDATA=str(fake_pd)
            )
            try:
                (fake_local / "Merula" / "web-runtime.json").write_text(
                    json.dumps(
                        {
                            "scheduler": "zig",
                            "port": fb_backend.server_address[1],
                            "token": "non-elevated-web-token",
                        }
                    ),
                    encoding="utf-8",
                )
                with subprocess.Popen(
                    [
                        str(Path(args.host).resolve()),
                        "web-host",
                        "--root",
                        str(root),
                        "--fsa-config",
                        str(ini),
                        "--port",
                        str(no_home_port),
                    ],
                    env=no_home_env,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.PIPE,
                ) as no_home_host:
                    try:
                        status_body = None
                        for _ in range(60):
                            if no_home_host.poll() is not None:
                                raise RuntimeError(
                                    no_home_host.stderr.read().decode(errors="replace")
                                )
                            try:
                                conn = http.client.HTTPConnection(
                                    "127.0.0.1", no_home_port, timeout=2
                                )
                                conn.request("GET", "/api/web/status")
                                resp = conn.getresponse()
                                body = resp.read()
                                conn.close()
                                assert resp.status == 200, (resp.status, body)
                                status_body = body
                                break
                            except OSError:
                                time.sleep(0.05)
                        assert status_body is not None, (
                            "web-host without --home did not respond to /api/web/status"
                        )
                        status_payload = json.loads(status_body.decode("utf-8"))
                        backend_status = status_payload.get("backend")
                        assert (
                            isinstance(backend_status, dict)
                            and backend_status.get("scheduler") == "zig"
                            and backend_status.get("sessionState") == "idle"
                        ), status_payload
                        assert no_home_tokens == ["Bearer non-elevated-web-token"], (
                            no_home_tokens,
                            status_payload,
                        )
                        checks.append("web-host-no-home-discovers-user-web-runtime")
                    finally:
                        no_home_host.terminate()
                        no_home_host.wait(timeout=5)
            finally:
                fb_backend.shutdown()
                fb_backend.server_close()
                fb_thread.join(timeout=2.0)
        # No persistent orphan when its FSA owner exits (uses a harmless child).
        owner = subprocess.Popen(["python", "-c", "import time; time.sleep(30)"])
        try:
            with subprocess.Popen(
                command + ["--owner-pid", str(owner.pid), "--isolated-preview"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
            ) as host:
                try:
                    for _ in range(60):
                        try:
                            preview = get("/api/web/bootstrap")
                            break
                        except OSError:
                            time.sleep(0.05)
                    code, body, _ = request(
                        "GET",
                        "/api/web/head-tracking/midi-inputs",
                        headers={"X-NSP-Token": preview["token"]},
                    )
                    assert code == 200 and json.loads(body) == {
                        "devices": [],
                        "inputsOpened": False,
                    }
                    checks.append("midi-list-auth-and-isolated-preview")
                    owner.terminate()
                    owner.wait(timeout=5)
                    assert host.wait(timeout=5) == 0, host.stderr.read()
                    checks.append("host-exits-with-owner")
                finally:
                    if host.poll() is None:
                        host.terminate()
                        host.wait(timeout=5)
        finally:
            if owner.poll() is None:
                owner.terminate()
                owner.wait(timeout=5)
    test_binaural_library_routes(args.host, root)
    checks.append("binaural-library-routes")
    result = {
        "passed": True,
        "count": len(checks),
        "checks": checks,
        "audioDevicesOpened": False,
    }
    Path(args.report).write_text(json.dumps(result, indent=2), encoding="utf-8")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
