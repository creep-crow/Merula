# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Separate service process: raw UDP ingress, metering, read-only HTTP/WebSocket."""

import base64
from collections import OrderedDict, deque
import hashlib
import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import select
import socket
import struct
import threading
import time
from urllib.parse import urlparse, parse_qs
import zlib
from engine import VERSION, contract
from layout_presets import LAYOUTS
from soundscape import SoundscapeEngine
from transport import Reassembler

PERMESSAGE_DEFLATE_HEADER = (
    "permessage-deflate; server_no_context_takeover; client_no_context_takeover"
)
_DEFLATE_TRAILER = b"\x00\x00\xff\xff"
_VALID_WINDOW_BITS = frozenset(str(bits) for bits in range(8, 16))
HTTP_CONNECTION_SLOTS = 32
WEBSOCKET_CONNECTION_SLOTS = 16
BUSY_CLOSE_MAX_PENDING = 64
BUSY_CLOSE_TIMEOUT_S = 0.05


def encode(value):
    return json.dumps(value, separators=(",", ":"), allow_nan=False).encode()


_BUSY_BODY = encode({"error": "server-busy"})
_BUSY_RESPONSE = (
    "HTTP/1.1 503 Service Unavailable\r\n"
    "Content-Type: application/json; charset=utf-8\r\n"
    f"Content-Length: {len(_BUSY_BODY)}\r\n"
    "Connection: close\r\n"
    "Cache-Control: no-store\r\n"
    "Retry-After: 1\r\n"
    "\r\n"
).encode("ascii") + _BUSY_BODY


def _close_quietly(sock):
    try:
        sock.close()
    except OSError:
        pass


class _BusyCloser:
    """Non-blocking 503 responder and bounded background socket drainer."""

    def __init__(
        self,
        max_pending=BUSY_CLOSE_MAX_PENDING,
        drain_timeout=BUSY_CLOSE_TIMEOUT_S,
    ):
        self._max_pending = max_pending
        self._drain_timeout = drain_timeout
        self._cond = threading.Condition()
        self._pending = {}
        self._to_close = []
        self._closed = False
        self._thread = threading.Thread(
            target=self._run, name="telemetry-busy-closer", daemon=True
        )
        self._thread.start()

    def reject(self, request):
        try:
            request.setblocking(False)
            try:
                sent = request.send(_BUSY_RESPONSE)
            except BlockingIOError:
                sent = 0
            if sent >= len(_BUSY_RESPONSE):
                remaining = None
                try:
                    request.shutdown(socket.SHUT_WR)
                except OSError:
                    pass
            else:
                remaining = memoryview(_BUSY_RESPONSE)[sent:]
        except OSError:
            _close_quietly(request)
            return

        close_now = False
        with self._cond:
            if self._closed:
                close_now = True
            else:
                if len(self._pending) >= self._max_pending:
                    evicted = next(iter(self._pending))
                    del self._pending[evicted]
                    self._to_close.append(evicted)
                self._pending[request] = [
                    remaining,
                    time.monotonic() + self._drain_timeout,
                ]
                self._cond.notify()
        if close_now:
            _close_quietly(request)

    def close(self):
        with self._cond:
            self._closed = True
            self._cond.notify_all()
        if self._thread.is_alive():
            self._thread.join(timeout=1.0)
        with self._cond:
            sockets = list(self._pending) + list(self._to_close)
            self._pending.clear()
            self._to_close.clear()
        for sock in sockets:
            _close_quietly(sock)

    def _run(self):
        while True:
            with self._cond:
                while not self._closed and not self._pending and not self._to_close:
                    self._cond.wait()
                if self._closed:
                    return
                expired = list(self._to_close)
                self._to_close.clear()
                now = time.monotonic()
                for sock, (_, deadline) in list(self._pending.items()):
                    if deadline <= now:
                        del self._pending[sock]
                        expired.append(sock)
                if not self._pending:
                    items = None
                else:
                    rlist = []
                    wlist = []
                    next_deadline = None
                    for sock, (remaining, deadline) in self._pending.items():
                        if remaining is not None:
                            wlist.append(sock)
                        else:
                            rlist.append(sock)
                        if next_deadline is None or deadline < next_deadline:
                            next_deadline = deadline
                    items = (rlist, wlist, max(0.0, min(0.01, next_deadline - now)))
            for sock in expired:
                _close_quietly(sock)
            if items is None:
                continue
            rlist, wlist, timeout = items
            try:
                readable, writable, _ = select.select(rlist, wlist, [], timeout)
            except (OSError, ValueError):
                bad = []
                with self._cond:
                    for sock in list(self._pending):
                        if sock.fileno() < 0:
                            del self._pending[sock]
                            bad.append(sock)
                for sock in bad:
                    _close_quietly(sock)
                continue

            to_close = []
            for sock in writable:
                with self._cond:
                    entry = self._pending.get(sock)
                    if entry is None or entry[0] is None:
                        continue
                    remaining = entry[0]
                try:
                    sent = sock.send(remaining)
                except BlockingIOError:
                    continue
                except OSError:
                    with self._cond:
                        if sock in self._pending:
                            del self._pending[sock]
                            to_close.append(sock)
                    continue
                if sent <= 0:
                    with self._cond:
                        if sock in self._pending:
                            del self._pending[sock]
                            to_close.append(sock)
                    continue
                if sent >= len(remaining):
                    try:
                        sock.shutdown(socket.SHUT_WR)
                    except OSError:
                        pass
                    with self._cond:
                        entry = self._pending.get(sock)
                        if entry is not None:
                            entry[0] = None
                else:
                    with self._cond:
                        entry = self._pending.get(sock)
                        if entry is not None:
                            entry[0] = remaining[sent:]

            for sock in readable:
                done = False
                try:
                    for _ in range(16):
                        chunk = sock.recv(4096)
                        if not chunk:
                            done = True
                            break
                except BlockingIOError:
                    pass
                except OSError:
                    done = True
                if done:
                    with self._cond:
                        if sock in self._pending:
                            del self._pending[sock]
                            to_close.append(sock)

            for sock in to_close:
                _close_quietly(sock)


def deflate_payload(data):
    compressor = zlib.compressobj(level=1, wbits=-15)
    compressed = compressor.compress(data) + compressor.flush(zlib.Z_SYNC_FLUSH)
    if compressed.endswith(_DEFLATE_TRAILER):
        compressed = compressed[:-4]
    return compressed


def inflate_payload(data, max_size=4096):
    decompressor = zlib.decompressobj(wbits=-15)
    try:
        out = decompressor.decompress(data + _DEFLATE_TRAILER, max_size + 1)
        if len(out) > max_size or decompressor.unconsumed_tail:
            raise ValueError("oversized compressed frame")
        tail = decompressor.flush()
    except zlib.error as exc:
        raise ValueError("invalid compressed frame") from exc
    if len(out) + len(tail) > max_size:
        raise ValueError("oversized compressed frame")
    return out + tail


def negotiate_permessage_deflate(header_values):
    for header in header_values:
        for offer in header.split(","):
            parts = [part.strip() for part in offer.split(";")]
            if not parts or parts[0].lower() != "permessage-deflate":
                continue
            seen = set()
            valid = True
            for raw_param in parts[1:]:
                if not raw_param:
                    valid = False
                    break
                if "=" in raw_param:
                    name, value = raw_param.split("=", 1)
                    name = name.strip().lower()
                    value = value.strip()
                    if len(value) >= 2 and value[0] == '"' and value[-1] == '"':
                        value = value[1:-1]
                else:
                    name = raw_param.lower()
                    value = None
                if name in seen:
                    valid = False
                    break
                seen.add(name)
                if name in ("server_no_context_takeover", "client_no_context_takeover"):
                    if value is not None:
                        valid = False
                        break
                elif name == "server_max_window_bits":
                    if value != "15":
                        valid = False
                        break
                elif name == "client_max_window_bits":
                    if value is not None and value not in _VALID_WINDOW_BITS:
                        valid = False
                        break
                else:
                    valid = False
                    break
            if valid:
                return True
    return False


def _new_lock():
    return threading.Lock()


_LEVEL = struct.Struct("<4sIQQff")
_BINASPECT_SIZE = 2492
_BINASPECT_V2_SIZE = 2500
_BINASPECT_FLAG_POSE_VALID = 0x01
_BINASPECT_FLAG_POSE_STALE = 0x02


def _decode_binaspect(payload):
    """Decode authenticated NSPB v1/v2 snapshots without retaining raw bytes."""
    if (
        len(payload) not in (_BINASPECT_SIZE, _BINASPECT_V2_SIZE)
        or payload[:4] != b"NSPB"
    ):
        return None
    version = struct.unpack_from("<I", payload, 4)[0]
    expected = 1 if len(payload) == _BINASPECT_SIZE else 2
    if version != expected:
        return None
    if version == 2 and not (struct.unpack_from("<I", payload, 40)[0] & 0x20):
        return None
    sequence, frames, dropped = struct.unpack_from("<QQQ", payload, 8)
    mode, tap_point, flags, valid_ratio = struct.unpack_from("<IIII", payload, 32)
    pose_age = struct.unpack_from("<Q", payload, 48)[0]
    pose = struct.unpack_from("<7f", payload, 56)
    trailer_offset = 2484
    if (
        not 0 < sequence < 2**53
        or not 0 <= frames < 2**53
        or not 0 <= dropped < 2**53
        or not 0 <= pose_age < 2**53
        or struct.unpack_from("<Q", payload, trailer_offset)[0] != 0
        or mode > 2
        or tap_point > 8
        or valid_ratio > 65_535
    ):
        return None
    pose_valid = bool(flags & _BINASPECT_FLAG_POSE_VALID)
    if pose_valid:
        if not all(math.isfinite(value) for value in pose) or any(
            abs(value) > 1e6 for value in pose[4:]
        ):
            return None
        quat_norm = sum(value * value for value in pose[:4])
        if not 0.5 <= quat_norm <= 1.5:
            return None
    else:
        invalid_pose = (
            not all(math.isfinite(value) for value in pose)
            or not 0.5 <= sum(value * value for value in pose[:4]) <= 1.5
            or any(abs(value) > 1e6 for value in pose[4:])
        )
        if invalid_pose and version == 1:
            return None
        if invalid_pose:
            pose = (0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0)
    offset = 84
    itd = struct.unpack_from("<400H", payload, offset)
    offset += 800
    ild = struct.unpack_from("<400H", payload, offset)
    offset += 800
    spect = struct.unpack_from("<400h", payload, offset)
    sample = dict(
        version=version,
        sequence=sequence,
        framesAnalyzed=frames,
        droppedBlocks=dropped,
        mode=mode,
        tapPoint=tap_point,
        flags=flags,
        validRatioQ16=valid_ratio,
        poseAgeUs=pose_age,
        poseValid=pose_valid,
        poseStale=bool(flags & _BINASPECT_FLAG_POSE_STALE),
        directPoseQuat=list(pose[:4]),
        directPosePos=list(pose[4:]),
        itdHist=list(itd),
        ilrHist=list(ild),
        itdSpectDiffQ8=list(spect),
        hoaInput={
            "state": "unavailable",
            "order": None,
            "channelCount": 0,
            "channels": [],
        },
        iamfIngress={"state": "not-implemented"},
    )
    sample["directPose"] = {
        "quat": list(pose[:4]),
        "position": list(pose[4:]),
        "ageUs": pose_age,
        "stale": sample["poseStale"],
        "valid": sample["poseValid"],
    }
    if version == 2:
        low, high, entropy, zero_lag = struct.unpack_from("<hhHh", payload, 2492)
        sample.update(
            bandIcLowQ15=low,
            bandIcHighQ15=high,
            spectralEntropyQ16=entropy,
            zeroLagIcQ15=zero_lag,
            peakWidthUs=_peak_width_us(sample["itdHist"], valid_ratio),
        )
    return sample


def _peak_width_us(hist, valid_ratio_q16):
    if not hist or valid_ratio_q16 == 0:
        return None
    peak = max(hist)
    if peak <= 0:
        return None
    center = hist.index(peak)
    threshold = peak / 2.0
    left = center
    right = center
    while left > 0 and hist[left - 1] >= threshold:
        left -= 1
    while right + 1 < len(hist) and hist[right + 1] >= threshold:
        right += 1
    return float((right - left + 1) * 4.4)


_ROUTE_FIELDS = frozenset(
    "version sequence rendererLayout deviceLayout adapter outputBackend rendererInstances "
    "unifiedSlotProfile unifiedPrimaryPolicy binauralSettings binauralMetrics unifiedInput".split()
)
_TRACKING_COUNTS = frozenset("received rejected published dropped".split())
_TRACKING_FIELDS = _TRACKING_COUNTS | {"source", "fresh", "fault", "ageUs"}
_TRACKING_FAULT_DETAILS = frozenset(
    (
        "udpPortInUse",
        "udpBindFailed",
        "udpSocketFailed",
        "serialInvalidPort",
        "serialOpenFailed",
        "serialConfigureFailed",
        "serialReadFailed",
        "midiInvalidDevice",
        "midiAmbiguousDevice",
        "midiDeviceUnavailable",
        "midiDeviceRemoved",
        "midiOpenFailed",
        "midiLibraryUnavailable",
        "midiBusy",
        "midiIoFailed",
    )
)
_INPUT_COUNTS = frozenset(
    "pcmBlocks upmixedPcmBlocks upmixedWithSpatialBlocks pcmUpmixFallbackBlocks "
    "discardedBlocks queueRejected".split()
)
_BINAURAL_COUNTS = frozenset("mode direct overflow beds fading age_us".split())
_ROUTE_CHOICES = {
    "adapter": (None, "Binaural", "LSAC"),
    "outputBackend": (None, "wasapi", "asio", "aoip"),
    "unifiedSlotProfile": (None, "standard", "dtsxHtCompact"),
    "unifiedPrimaryPolicy": (None, "legacy", "objectCount"),
}
_SPATIAL_FORMATS = (
    "WindowsSonic",
    "DolbyAtmosForHeadphones",
    "DTSHeadphoneX",
    "DolbyAtmosForSpeakers",
    "DolbyAtmosForHomeTheater",
    "DTSXUltra",
    "DTSXForHomeTheater",
)
_BINASPECT_TAP_LABELS = {
    0: "binaural-output / post-binaural-pre-hptf",
    1: "post-hptf",
    2: "pre-binaural",
    3: "post-binaural",
    4: "pre-hptf",
    5: "post-output-processing",
    6: "render-ready",
    7: "device-output",
    8: "analysis-output",
}
_CALIBRATION_SOURCES = ("bypass", "model-5128", "personal")
_CALIBRATION_POLICIES = ("auto", "bypass-on-brir", "force-apply")


def _counter(value, limit=2**53):
    return type(value) is int and 0 <= value < limit


def _finite(value):
    return type(value) in (int, float) and -(2**53) < value < 2**53


def _unique_keys(items):
    result = dict(items)
    if len(result) != len(items):
        raise ValueError("duplicate key")
    return result


def _head_tracking(route):
    """Accept the public tracker.Report projection on disk and on the wire."""
    raw = route.get("headTracking")
    if (
        route.get("adapter") != "Binaural"
        or not isinstance(raw, dict)
        or raw.keys() - {"faultDetail"} != _TRACKING_FIELDS
        or raw["source"] not in ("opentrack", "osc", "usb-imu", "midi")
        or raw["fault"] not in (None, "noData", "socket", "device", "publish", "stale")
        or raw["fresh"] is not (raw["fault"] is None)
        or not all(_counter(raw[key]) for key in _TRACKING_COUNTS)
        or raw["received"] != raw["rejected"] + raw["published"] + raw["dropped"]
    ):
        return None
    if "faultDetail" in raw:
        detail = raw["faultDetail"]
        if (
            not isinstance(detail, str)
            or raw["fresh"]
            or raw["fault"] not in ("socket", "device")
            or detail not in _TRACKING_FAULT_DETAILS
        ):
            return None
    age = raw["ageUs"]
    # The producer compares nanoseconds before truncating to microseconds.
    # At exactly 100000 us both a fresh sample and a stale one are possible.
    if (
        (age is None) != (raw["published"] == 0)
        or (age is not None and not _counter(age))
        or (raw["fresh"] and (age is None or age > 100_000))
        or (raw["fault"] == "stale" and (age is None or age < 100_000))
        or (raw["fault"] == "noData" and age is not None)
    ):
        return None
    return dict(raw)


def _headphone_calibration(value):
    """Return the public calibration fields, or None for invalid input."""
    if not isinstance(value, dict):
        return None
    if set(value) - {"source", "compensationPolicy", "active"}:
        return None
    if value.get("source") not in _CALIBRATION_SOURCES:
        return None
    if value.get("compensationPolicy") not in _CALIBRATION_POLICIES:
        return None
    if "active" in value and type(value["active"]) is not bool:
        return None
    result = {
        "source": value["source"],
        "compensationPolicy": value["compensationPolicy"],
    }
    if "active" in value:
        result["active"] = value["active"]
    return result


def _wire_route(data):
    """Validate the complete NSPR v1 projection, including all nested keys."""
    try:
        route = json.loads(data.decode("utf-8"), object_pairs_hook=_unique_keys)
    except (ValueError, RecursionError):
        return None
    if (
        not isinstance(route, dict)
        or route.keys() - {"headTracking"} != _ROUTE_FIELDS
        or type(route["version"]) is not int
        or route["version"] != 1
        or not _counter(route["sequence"])
        or not route["sequence"]
        or type(route["rendererInstances"]) is not int
        or route["rendererInstances"] not in (1, 4)
        or any(
            not isinstance(route[key], str) or route[key] not in LAYOUTS
            for key in ("rendererLayout", "deviceLayout")
        )
        or any(route[key] not in allowed for key, allowed in _ROUTE_CHOICES.items())
    ):
        return None
    if route.get("headTracking") is not None and _head_tracking(route) is None:
        return None
    settings = route["binauralSettings"]
    if settings is not None and (
        not isinstance(settings, dict)
        or settings.keys()
        - {"decoder", "nearFieldDvf", "profile", "headphoneCalibration"}
        or not {"decoder", "nearFieldDvf", "profile"} <= settings.keys()
        or route["adapter"] != "Binaural"
        or settings["decoder"] not in ("bimagls", "magls-pc")
        or type(settings["nearFieldDvf"]) is not bool
        or settings["profile"] not in ("sadie-h7", "user-sofa")
        or (
            "headphoneCalibration" in settings
            and _headphone_calibration(settings["headphoneCalibration"]) is None
        )
    ):
        return None
    metrics = route["binauralMetrics"]
    if metrics is not None and (
        not isinstance(metrics, dict)
        or metrics.keys() != _BINAURAL_COUNTS | {"ild_db", "ic"}
        or route["adapter"] != "Binaural"
        or not all(_counter(metrics[key]) for key in _BINAURAL_COUNTS)
        or metrics["mode"] not in (0, 1, 2)
        or not _finite(metrics["ild_db"])
        or not _finite(metrics["ic"])
        or abs(metrics["ic"]) > 1
    ):
        return None
    ingress = route["unifiedInput"]
    if ingress is not None and (
        not isinstance(ingress, dict)
        or ingress.keys() != _INPUT_COUNTS | {"spatialBlocks", "pcmUpmixLoaded"}
        or route["rendererInstances"] != 1
        or type(ingress["pcmUpmixLoaded"]) is not bool
        or not all(_counter(ingress[key]) for key in _INPUT_COUNTS)
        or not isinstance(ingress["spatialBlocks"], list)
        or len(ingress["spatialBlocks"]) != 8
        or not all(_counter(v) for v in ingress["spatialBlocks"])
    ):
        return None
    return route


class _SignalReports:
    """Session-local observations. Only accept direct, authenticated datagrams."""

    def __init__(self, clock=time.monotonic):
        self.clock = clock
        self._lock = threading.Lock()
        self._readers = threading.Lock()
        self._pending = deque(maxlen=8)
        self._level = self._route = None
        self._level_at = self._route_at = 0
        self._binaspect = None
        self._binaspect_key = None
        self._binaspect_at = 0

    def accept(self, payload):
        if payload[:4] == b"NSPB":
            sample = _decode_binaspect(payload)
            if sample is None:
                return
            pose_state = (
                sample.get("poseValid", False),
                sample.get("poseStale", False),
            )
            bkey = (
                (sample["sequence"], pose_state[0], pose_state[1])
                if sample.get("version") == 2
                else (sample["sequence"],)
            )
            with self._lock:
                previous = self._binaspect
                previous_state = (
                    (previous.get("poseValid", False), previous.get("poseStale", False))
                    if previous
                    else None
                )
                if (
                    previous is None
                    or sample["sequence"] > previous["sequence"]
                    or (
                        sample["sequence"] == previous["sequence"]
                        and sample.get("version") == 2
                        and pose_state != previous_state
                    )
                ):
                    self._binaspect = sample
                    self._binaspect_key = bkey
                    self._binaspect_at = self.clock()
            return
        if payload[:4] == b"NSPR" and 4 < len(payload) <= 8192:
            with self._lock:
                self._pending.append((self.clock(), payload[4:]))
            return
        if len(payload) != _LEVEL.size:
            return
        tag, version, frames, over, peak, maximum = _LEVEL.unpack(payload)
        if (
            tag != b"NSPL"
            or version != 1
            or not 0 < frames < 2**53
            or over > frames
            or not 0 <= peak <= maximum
            or not math.isfinite(maximum)
            or (maximum > 1) != (over > 0)
        ):
            return
        with self._lock:
            # Preserve the high-water marks after expiry. Replays must not
            # revive an idle meter or reset the cumulative over-range count.
            previous = self._level or {}
            delta = frames - previous.get("frames", 0)
            new_over = over - previous.get("overFrames", 0)
            old_max = previous.get("maxPeak", 0)
            if (
                delta <= 0
                or not 0 <= new_over <= delta
                or maximum < old_max
                or (new_over == 0 and (peak > 1 or maximum > max(1, old_max)))
                or (new_over == delta and peak <= 1)
            ):
                return
            self._level = dict(
                frames=frames, overFrames=over, peak=peak, maxPeak=maximum
            )
            self._level_at = self.clock()

    def snapshot(self):
        # Only HTTP threads decode JSON. The ingress loop never waits on
        # parsing, disk access, or the telemetry engine's publication lock.
        with self._readers:
            with self._lock:
                pending = tuple(self._pending)
                self._pending.clear()
            for at, data in pending:
                route = _wire_route(data)
                if route and (
                    not self._route or route["sequence"] > self._route["sequence"]
                ):
                    self._route, self._route_at = route, at
            with self._lock:
                now = self.clock()
                return (
                    self._route if 0 <= now - self._route_at < 2.5 else None,
                    self._level if 0 <= now - self._level_at < 1 else None,
                )

    def binaspect_snapshot(self):
        with self._lock:
            now = self.clock()
            if self._binaspect is None or not 0 <= now - self._binaspect_at < 2.5:
                return None, None
            return self._binaspect_key, self._binaspect

    def binaspect(self):
        with self._lock:
            now = self.clock()
            if self._binaspect is None or not 0 <= now - self._binaspect_at < 2.5:
                return None
            return self._binaspect


class _BinaspectCache:
    """Share encoded and lazily deflated binaspect envelopes per version key."""

    def __init__(self, route_id, *, debug=False):
        self._route_id = route_id
        self._debug = debug
        self._cond = threading.Condition()
        self._key = None
        self._raw = None
        self._deflated = None
        self._encoding_key = None
        self._deflating_key = None

    def get(self, bkey, sample, *, compressed=False):
        while True:
            with self._cond:
                if self._key == bkey and self._raw is not None:
                    raw = self._raw
                    if not compressed:
                        return raw
                    if self._deflated is not None:
                        return self._deflated
                    if self._deflating_key == bkey:
                        self._cond.wait()
                        continue
                    self._deflating_key = bkey
                    need_encode = False
                elif self._encoding_key == bkey:
                    self._cond.wait()
                    continue
                else:
                    self._encoding_key = bkey
                    need_encode = True
                    raw = None

            if need_encode:
                try:
                    envelope = {
                        "schemaVersion": "0.3.0",
                        "messageType": "binaspect",
                        "dataOrigin": "measured",
                        "routeId": self._route_id,
                        **sample,
                    }
                    if self._debug:
                        contract.validate(envelope)
                    raw = encode(envelope)
                except BaseException:
                    with self._cond:
                        if self._encoding_key == bkey:
                            self._encoding_key = None
                        self._cond.notify_all()
                    raise
                superseded = False
                with self._cond:
                    if self._encoding_key == bkey:
                        self._encoding_key = None
                        self._key = bkey
                        self._raw = raw
                        self._deflated = None
                        self._deflating_key = bkey if compressed else None
                    else:
                        superseded = True
                    self._cond.notify_all()
                if not compressed:
                    return raw
                if superseded:
                    return deflate_payload(raw)

            try:
                deflated = deflate_payload(raw)
            except BaseException:
                with self._cond:
                    if self._deflating_key == bkey:
                        self._deflating_key = None
                    self._cond.notify_all()
                raise
            with self._cond:
                if self._deflating_key == bkey:
                    self._deflating_key = None
                if self._key == bkey and self._deflated is None:
                    self._deflated = deflated
                self._cond.notify_all()
            return deflated


class _HistoryCache:
    """Bounded version-keyed cache for encoded HTTP history payloads."""

    def __init__(self, max_entries=8):
        self._lock = threading.Lock()
        self._entries = OrderedDict()
        self._max_entries = max_entries

    def get(self, key):
        with self._lock:
            body = self._entries.get(key)
            if body is not None:
                self._entries.move_to_end(key)
            return body

    def put(self, key, body):
        with self._lock:
            self._entries[key] = body
            self._entries.move_to_end(key)
            while len(self._entries) > self._max_entries:
                self._entries.popitem(last=False)


def _device_status(report, backend, *, binaural=False):
    """Keep device clocks and source counters separate, including during a reset."""

    def rate(key, values=report):
        value = values.get(key)
        return (
            value if type(value) in (float, int) and 8000 <= value <= 384000 else None
        )

    def counter(key, limit=2**53):
        value = report.get(key)
        return value if type(value) is int and 0 <= value < limit else None

    def duration(key):
        value = report.get(key)
        return value if type(value) in (float, int) and 0 <= value < 2**53 else None

    state = report.get("state")
    if state not in (
        "running",
        "waiting",
        "playing",
        "rebuffering",
        "draining",
        "recovering",
        "faulted",
        "done",
        "failed",
        "stopped",
    ):
        state = None
    valid = (
        backend == "wasapi"
        and state == "running"
        or backend == "asio"
        and state in ("waiting", "playing", "rebuffering", "draining")
    )
    policy = report.get("deviceRatePolicy")
    if policy not in ("exact", "system-mix"):
        policy = None
    source = 48000 if rate("sourceSampleRate") == 48000 else None
    configured = rate("configuredDeviceSampleRate")
    requested = rate("requestedDeviceSampleRate") if policy == "exact" else None
    valid = valid and report.get("failure") is None
    actual = rate("deviceSampleRate") if valid and source == 48000 else None
    stats = report.get("stats") if backend == "wasapi" else None
    if (
        valid
        and "deviceSampleRate" not in report
        and "sourceSampleRate" not in report
        and isinstance(stats, dict)
    ):
        actual = rate("endpointSampleRate", stats)
    # The device buffer uses the observed endpoint rate. Both algorithmic
    # delays use the 48 kHz source clock, including after a driver reset.
    # Match the host's u32 frame fields. Zero is a valid delay reading.
    frames = (counter("deviceBufferFrames", 2**32) or None) if actual else None
    renderer = lookahead = None
    if valid and source is not None:
        renderer = counter("rendererDelayFrames", 2**32)
        if actual is not None:
            lookahead = counter("resamplerLookaheadSourceFrames", 2**32)
    return dict(
        sourceSampleRate=source,
        configuredDeviceSampleRate=configured,
        requestedDeviceSampleRate=requested,
        deviceRatePolicy=policy,
        deviceSampleRate=actual,
        deviceRateMismatch=actual != requested
        if actual is not None and requested is not None
        else None,
        deviceBufferFrames=frames,
        deviceBufferMs=1000 * frames / actual if frames else None,
        rendererDelayFrames=renderer,
        rendererDelayMs=1000 * renderer / source if renderer is not None else None,
        resamplerLookaheadSourceFrames=lookahead,
        resamplerLookaheadMs=1000 * lookahead / source
        if lookahead is not None
        else None,
        output=dict(
            state=state,
            receivedFrames=counter("receivedFrames"),
            sourceFrames=counter("sourceFrames"),
            sourceSeconds=duration("sourceSeconds"),
            writtenFrames=counter("writtenFrames"),
            # Totals may span multiple rates following a driver reset.
            writtenSeconds=duration("writtenSeconds"),
            stats=_measurements(
                stats,
                "mode state sourceSampleRate requestedDeviceSampleRate deviceSampleRate "
                "endpointSampleRate deviceBits validBits deviceFloat deviceBufferFrames "
                "devicePeriodMs reportedStreamLatencyMs receivedFrames writtenFrames "
                "writtenSeconds releasedBlocks blocks continuityGaps resamplerLookaheadSourceFrames "
                "silenceFrames overflow queueHighWater nativeCopiesBeforeWasapi recoveries "
                "clockPpm clockPhaseMs clockResets unityBypassFrames sincResampledFrames phase stallPhase hr",
                labels={
                    "mode": ("shared", "exclusive"),
                    "state": ("running", "recovering", "faulted"),
                },
            ),
            loudness=_measurements(
                report.get("loudness"),
                "hardwareAttenuationDb referenceSplDb estimatedSplDb",
            )
            if backend == "wasapi"
            else None,
            spatialAudio=_spatial_audio(report)
            if binaural and backend == "wasapi" and valid
            else None,
        ),
    )


def _spatial_audio(report):
    """Verify the WASAPI mode and format without exposing the endpoint ID."""
    mode = report.get("mode")
    raw = report.get("spatialAudio")
    if (
        report.get("outputBackend") != "wasapi"
        or mode not in ("shared", "exclusive")
        or not isinstance(raw, dict)
        or raw.keys()
        != {"format", "maxDynamicObjects", "countMismatch", "doubleSpatialization"}
        or raw["format"] not in (*_SPATIAL_FORMATS, "unknown", "off", "unavailable")
        or type(raw["countMismatch"]) is not bool
    ):
        return None
    maximum = raw["maxDynamicObjects"]
    if maximum is not None and not _counter(maximum, 2**32):
        return None
    conflict = mode == "shared" and raw["format"] in _SPATIAL_FORMATS
    if raw["doubleSpatialization"] is not conflict:
        return None
    return dict(raw)


def _measurements(record, fields, *, arrays="", labels=None):
    """Pick named scalar measurements, not files, process identities or error text."""
    if not isinstance(record, dict):
        return None
    result = {}
    for key in fields.split():
        if key not in record:
            continue
        value = record[key]
        if labels and key in labels:
            result[key] = value if value in labels[key] else None
        elif value is None or type(value) is bool or _finite(value):
            result[key] = value
    for key in arrays.split():
        values = record.get(key)
        if isinstance(values, list) and len(values) <= 8 and all(map(_finite, values)):
            result[key] = values
    return result or None


def _disk_input(raw):
    if not isinstance(raw, dict):
        return None
    result = (
        _measurements(
            raw,
            "objectTapTruncatedRecords objectTapTruncatedBlocks expansionDrops objectBudgetDrops "
            "preparedSpatialSlots preparedPcmSlots pcmBlocks spatialIncompleteBatches spatialLateBlocks "
            "spatialDuplicateBlocks spatialUntimedBlocks spatialOver500WithLateInput outputPoolAcquireMaxNs "
            "mixedBlocks discardedBlocks queueRejected backpressureDrops rendererFailed pcmUpmixLoaded "
            "upmixedPcmBlocks upmixedWithSpatialBlocks pcmUpmixFallbackBlocks",
            arrays="spatialBlocks pcmBlocksByLane spatialSealBucketsUs200300400500Over "
            "spatialWindowClosuresUs200300400500 primarySameByLane primaryPreviousByLane primaryDroppedByLane",
        )
        or {}
    )
    for key, value in (
        (
            "limiter",
            _measurements(
                raw.get("limiter"),
                "gainDb appliedGainDb masterDb ceilingDbfs lookaheadMs prePeakDbfs postPeakDbfs "
                "peakHoldDbfs reductionDb maxReductionDb limitedPercent frames detector",
                arrays="loudnessGainDb",
                labels={"detector": ("linked-true-peak-4x", "linked-sample-peak")},
            ),
        ),
        (
            "pcmUpmixWorker",
            _measurements(
                raw.get("pcmUpmixWorker"),
                "configuredBackend inferenceBackend cpuStandbyReady cpuFailover candidateAvailable "
                "latencyFrames latencyMs upmixDelayMs srcFilterDelayFrames modelHops meanInferenceUs "
                "maxInferenceUs availableBlocks fallbackBlocks warmupBlocks inputDrops errors resets "
                "postDrops queueHighWater handoffPcmCopiedBytes experimentalDirect48 mmcssRegistered "
                "postMmcssRegistered inferenceMmcssRegistered inferenceEfficientCorePreferred "
                "postEfficientCorePreferred nonfiniteVocalHops lastFallbackAgeUs",
                labels={
                    "configuredBackend": ("cpu", "npu"),
                    "inferenceBackend": (
                        "CPU-ORT",
                        "DirectML/CPU-ORT",
                        "GPU-OpenVINO",
                        "CPU-OpenVINO",
                        "NPU-OpenVINO-shared-fixed",
                        "NPU-OpenVINO",
                    ),
                },
            ),
        ),
        (
            "renderWake",
            _measurements(
                raw.get("renderWake"),
                "timerMode highResolutionCreateError standardCreateError timedWaits eventWakes timerWakes "
                "fallbackWaits fallbackTimeouts timerArmAttempts timerArmFailures waitFailures notifyFailures "
                "lastTimerArmError lastWaitError lastWaitResult lastNotifyError deadlineWakes deadlineOverrunNsTotal deadlineOverrunNsMax",
                labels={
                    "timerMode": ("highResolution", "standard", "millisecondFallback")
                },
            ),
        ),
    ):
        if value:
            result[key] = value
    return result or None


def _binaural_settings(route):
    settings = route.get("binauralSettings")
    if route.get("adapter") != "Binaural" or not isinstance(settings, dict):
        return None
    # Expose profile IDs, never user file names or absolute paths.
    decoder = settings.get("decoder")
    dvf = settings.get("nearFieldDvf")
    profile = settings.get("profile")
    result = dict(
        decoder=decoder if decoder in ("bimagls", "magls-pc") else None,
        nearFieldDvf=dvf if type(dvf) is bool else None,
        profile=profile if profile in ("sadie-h7", "user-sofa") else None,
    )
    calibration = _headphone_calibration(
        settings.get("headphoneCalibration", route.get("headphoneCalibration"))
    )
    if calibration is not None:
        result["headphoneCalibration"] = calibration
    return result


def _http_binaspect(sample, route):
    """Add route context to the HTTP projection without touching the WS sample."""
    if not isinstance(sample, dict):
        return sample
    result = dict(sample)
    tap_point = result.get("tapPoint")
    if type(tap_point) is int and tap_point in _BINASPECT_TAP_LABELS:
        result["tapName"] = _BINASPECT_TAP_LABELS[tap_point]
    settings = route.get("binauralSettings") if isinstance(route, dict) else None
    calibration = route.get("headphoneCalibration") if isinstance(route, dict) else None
    if calibration is None and isinstance(settings, dict):
        calibration = settings.get("headphoneCalibration")
    calibration = _headphone_calibration(calibration)
    if calibration is not None:
        result["headphoneCalibration"] = calibration
        result["calibrationSource"] = calibration["source"]
    elif (
        isinstance(route, dict)
        and route.get("calibrationSource") in _CALIBRATION_SOURCES
    ):
        result["calibrationSource"] = route["calibrationSource"]
    return result


def signal_path(directory, reports=None):
    # A bad measurement must not break strict JSON encoding of the whole route.
    def finite_value(raw):
        value = float(raw)
        return value if math.isfinite(value) else None

    def read(name, max_age=3, *, root=directory):
        if root is None:
            return None
        try:
            with (root / name).open("rb") as stream:
                stat = os.fstat(stream.fileno())
                age = time.time_ns() - stat.st_mtime_ns
                if not 0 <= age <= max_age * 1_000_000_000:
                    return None
                data = stream.read(32769)
            if len(data) <= 32768:
                value = json.loads(
                    data,
                    parse_float=finite_value,
                    parse_constant=finite_value,
                    object_pairs_hook=_unique_keys,
                )
                if isinstance(value, dict):
                    return value
        except (OSError, ValueError, RecursionError):
            return None
        return None

    route = read("telemetry-routing.json") or {}
    # A full same-session host report contains additional counters. The
    # authenticated projection works when the runtime ACL hides that report.
    wire, level = reports.snapshot() if reports else (None, None)
    binaspect = reports.binaspect() if reports else None
    if wire and not all(
        route.get(key) == wire[key]
        for key in (
            "rendererLayout",
            "deviceLayout",
            "adapter",
            "outputBackend",
            "rendererInstances",
        )
    ):
        route = wire
    binaspect = _http_binaspect(binaspect, route)
    ingress = _disk_input(route.get("unifiedInput"))
    if wire and not ingress:
        ingress = wire["unifiedInput"]
    # Both ASIO and WASAPI can be stereo. A previous WASAPI status file can
    # still be fresh during a backend switch. Prefer the active route, even
    # when it explicitly reports no device, over the legacy file.
    report = {}
    backend = route.get("outputBackend")
    if backend == "asio":
        report = read("asio-output.json", 1.5) or {}
    elif backend == "wasapi" or "outputBackend" not in route:
        report = read("wasapi-output.json", 1.5) or {}
    if not report.keys() & {
        "state",
        "stats",
        "sourceSampleRate",
        "receivedFrames",
        "writtenFrames",
    }:
        report = {}
    if report and backend is None:
        backend = "wasapi"
    if report.get("outputBackend", backend) != backend:
        report = {}
    metrics = (
        _measurements(
            route.get("binauralMetrics"),
            "mode direct overflow beds fading age_us ild_db ic",
        )
        if route.get("adapter") == "Binaural"
        else None
    )
    pcm = read("pcm-capture.json")
    capture = pcm.get("capture") if pcm else None
    if not isinstance(capture, dict):
        capture = {}
    sources = capture.get("sources")
    active_pcm = (
        sum(
            source.get("active") is True
            for source in sources
            if isinstance(source, dict)
        )
        if isinstance(sources, list) and len(sources) <= 8
        else None
    )
    browser = read("browser-identity.json")
    # The launcher owns <home>/sessions/<nonce>/observed. A per-user MFT
    # file from another installation must not make this session look live.
    mft = None
    if (
        directory
        and directory.name.lower() == "observed"
        and directory.parent.parent.name.lower() == "sessions"
    ):
        mft = _measurements(
            read("mft-status.json", 45, root=directory.parent.parent.parent),
            "enabled state exitCode",
            labels={
                "state": (
                    "disabled",
                    "watch-ready",
                    "invalid-config",
                    "untrusted-controller",
                    "unavailable",
                    "error",
                )
            },
        )
    profile = route.get("unifiedSlotProfile")

    def layout(value):
        return value if isinstance(value, str) and value in LAYOUTS else None

    def choice(name):
        value = route.get(name)
        return value if value in _ROUTE_CHOICES[name] else None

    result = dict(
        rendererInstances=route.get("rendererInstances")
        if type(route.get("rendererInstances")) is int
        and route["rendererInstances"] in (1, 4)
        else None,
        rendererLayout=layout(route.get("rendererLayout")),
        deviceLayout=layout(route.get("deviceLayout")),
        adapter=choice("adapter"),
        outputBackend=backend if backend in _ROUTE_CHOICES["outputBackend"] else None,
        binauralMetrics=metrics,
        binauralSettings=_binaural_settings(route),
        headTracking=_head_tracking(route),
        input=ingress,
        unifiedSlotProfile=profile
        if isinstance(profile, str)
        and len(profile) <= 32
        and profile.isascii()
        and profile.isalnum()
        else None,
        unifiedPrimaryPolicy=choice("unifiedPrimaryPolicy"),
        receiverRoutes=_measurements(
            route.get("receiverRoutes"),
            "capacityDrops recycledRoutes staleSourceDrops backpressureDrops discontinuities resyncCount registeredSlots slotLimit",
            arrays="leases",
        ),
        pcm=dict(
            state="unavailable" if pcm.get("state") == "unavailable" else None,
            browserIdentity=pcm.get("browserIdentity")
            if type(pcm.get("browserIdentity")) is bool
            else None,
            activeSources=active_pcm,
            attachedSources=pcm.get("attachedSources")
            if _counter(pcm.get("attachedSources"))
            else None,
            slotLimit=capture.get("slotLimit")
            if _counter(capture.get("slotLimit"))
            else None,
            capacityMisses=capture.get("capacityMisses")
            if _counter(capture.get("capacityMisses"))
            else None,
        )
        if pcm
        else None,
        browserIdentity=_measurements(
            browser,
            "state bindCount",
            labels={
                "state": (
                    "starting",
                    "awaiting-browser-connection",
                    "backend-error",
                    "recovering-diagnostic-page",
                    "awaiting-physical-stream",
                    "bound",
                    "unbound",
                    "stopped",
                )
            },
        ),
        mediaFoundation=mft,
        postDsp=level,
        binaspect=binaspect,
        hoaInput={
            "state": "unavailable",
            "order": None,
            "channelCount": 0,
            "channels": [],
        },
        iamfIngress={"state": "not-implemented"},
        **_device_status(report, backend, binaural=route.get("adapter") == "Binaural"),
    )
    # A private or unrecognised file alone cannot establish a live route.
    if not any(
        value is not None
        for key, value in result.items()
        if key
        not in (
            "output",
            "pcm",
            "mediaFoundation",
            "browserIdentity",
            "iamfIngress",
            "hoaInput",
        )
    ) and not any(
        value is not None
        for key in ("output", "pcm", "mediaFoundation")
        for value in (result[key] or {}).values()
    ):
        return None
    return result


def run(
    connection,
    secret,
    allowed_origins,
    debug=False,
    http_port=8866,
    output_layout="7.1.4",
    observed_dir=None,
):
    engine = SoundscapeEngine(output_layout=output_layout)
    reassembler = Reassembler()
    reports = _SignalReports()
    lock = _new_lock()
    http_slots = threading.BoundedSemaphore(HTTP_CONNECTION_SLOTS)
    ws_slots = threading.BoundedSemaphore(WEBSOCKET_CONNECTION_SLOTS)
    slot_state = threading.local()
    busy_closer = _BusyCloser()
    origins = set(allowed_origins)
    encoded_key = encoded_body = compressed_body = None
    binaspect_cache = _BinaspectCache(engine.route, debug=debug)
    history_cache = _HistoryCache()

    def snapshot_key(snapshot):
        return (
            snapshot["sessionId"],
            snapshot["streamEpoch"],
            snapshot["telemetrySeq"],
        )

    def snapshot_bytes(snapshot):
        # Called under lock. Published snapshots are immutable: flush pre-encodes
        # and publishes cached bytes atomically with engine.latest.
        nonlocal encoded_key, encoded_body, compressed_body
        key = snapshot_key(snapshot)
        if key != encoded_key:
            encoded_body = encode(snapshot)
            encoded_key = key
            compressed_body = None
        return encoded_body

    ingress = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    ingress.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 * 1024 * 1024)
    ingress.bind(("127.0.0.1", 0))
    ingress.setblocking(False)

    class Server(ThreadingHTTPServer):
        daemon_threads = True
        allow_reuse_address = False
        request_queue_size = 64

        def service_actions(self):
            # Keep the sequence watermark current even with no browser open.
            reports.snapshot()

        def server_bind(self):
            if hasattr(socket, "SO_EXCLUSIVEADDRUSE"):
                self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
            super().server_bind()

        def process_request(self, request, address):
            if not http_slots.acquire(False):
                busy_closer.reject(request)
                return
            try:
                super().process_request(request, address)
            except Exception:
                http_slots.release()
                raise

        def process_request_thread(self, request, address):
            slot_state.holds_http = True
            try:
                super().process_request_thread(request, address)
            finally:
                if getattr(slot_state, "holds_http", False):
                    slot_state.holds_http = False
                    http_slots.release()

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def handle(self):
            try:
                super().handle()
            except OSError:
                self.close_connection = True

        def finish(self):
            try:
                super().finish()
            except OSError:
                pass

        def setup(self):
            super().setup()
            self.connection.settimeout(2)

        def log_message(self, *args):
            pass

        def reply_bytes(self, body, code=200, extra_headers=()):
            self.close_connection = True
            self.send_response(code)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Connection", "close")
            self.send_header("Cache-Control", "no-store")
            for name, value in extra_headers:
                self.send_header(name, value)
            if self.headers.get("Origin") in origins:
                self.send_header("Access-Control-Allow-Origin", self.headers["Origin"])
                self.send_header("Vary", "Origin")
            self.end_headers()
            self.wfile.write(body)

        def reply(self, value, code=200, extra_headers=()):
            self.reply_bytes(encode(value), code, extra_headers=extra_headers)

        def do_GET(self):
            port = self.server.server_port
            allowed_hosts = {
                f"127.0.0.1:{port}",
                f"localhost:{port}",
                f"[::1]:{port}",
            }
            hosts = self.headers.get_all("Host") or []
            if len(hosts) != 1 or hosts[0].strip().lower() not in allowed_hosts:
                self.reply({"error": "host-denied"}, 403)
                return
            origin_headers = self.headers.get_all("Origin") or []
            if len(origin_headers) > 1:
                self.reply({"error": "origin-denied"}, 403)
                return
            origin = origin_headers[0] if origin_headers else None
            if origin is not None and origin not in origins:
                self.reply({"error": "origin-denied"}, 403)
                return
            if (
                any(
                    value.strip().lower() == "cross-site"
                    for value in (self.headers.get_all("Sec-Fetch-Site") or [])
                )
                and origin not in origins
            ):
                self.reply({"error": "origin-denied"}, 403)
                return
            path = urlparse(self.path)
            if (
                path.path == "/v1/telemetry"
                and self.headers.get("Upgrade", "").lower() == "websocket"
            ):
                if origin not in origins:
                    self.reply({"error": "websocket-origin-required"}, 403)
                    return
                self.websocket()
                return
            if path.path == "/v1/routes/native-route/signal-path":
                value = signal_path(
                    Path(observed_dir) if observed_dir else None, reports
                )
                if value is None:
                    self.reply({"error": "not-found-or-not-ready"}, 404)
                else:
                    self.reply(value)
                return
            if path.path == "/v1/routes/native-route/binaspect":
                bkey, value = reports.binaspect_snapshot()
                if value is None:
                    self.reply({"error": "not-found-or-not-ready"}, 404)
                else:
                    self.reply_bytes(binaspect_cache.get(bkey, value, compressed=False))
                return
            try:
                raw_body = None
                value = None
                if path.path == "/v1/routes/native-route/history":
                    args = parse_qs(path.query)
                    if set(args) - {"window", "band"} or any(
                        len(v) != 1 for v in args.values()
                    ):
                        raise ValueError()
                    window = int(args.get("window", ["600"])[0])
                    band = args.get("band", ["all"])[0]
                    history_snapshot = None
                    with lock:
                        if (
                            type(window) is int
                            and window in (600, 3600)
                            and band == "all"
                        ):
                            raw_body = history_cache.get(
                                engine.history_cache_key(window, band)
                            )
                        if raw_body is None:
                            history_snapshot = engine.snapshot_history(window, band)
                    if raw_body is None:
                        value = engine.build_history(history_snapshot)
                        if debug:
                            contract.validate(value)
                        raw_body = encode(value)
                        history_cache.put(
                            (
                                history_snapshot["epoch"],
                                history_snapshot["origin"],
                                history_snapshot["base"],
                                history_snapshot["last_end"],
                                history_snapshot["window"],
                                history_snapshot["band"],
                                history_snapshot["start"],
                                history_snapshot["request_end"],
                            ),
                            raw_body,
                        )
                else:
                    with lock:
                        if path.path == "/v1/capabilities":
                            value = engine.capabilities()
                        elif path.path == "/v1/status":
                            status = engine.status()
                            value = status if status["status"] == "live" else None
                        elif path.path == "/v1/routes/native-route/layout":
                            value = engine.layout()
                        elif path.path == "/v1/routes/native-route/snapshot":
                            latest = (
                                engine.latest
                                if engine.status()["status"] == "live"
                                else None
                            )
                            if latest is not None:
                                raw_body = snapshot_bytes(latest)
                        elif path.path == "/internal/status" and debug:
                            value = engine.status()
                if raw_body is not None:
                    self.reply_bytes(raw_body)
                elif value is None:
                    self.reply({"error": "not-found-or-not-ready"}, 404)
                else:
                    self.reply(value)
            except (ValueError, OverflowError):
                self.reply({"error": "unsupported-query"}, 400)

        def read_frame(self, buffer, allow_deflate=False):
            def exact(n):
                while len(buffer) < n:
                    chunk = self.connection.recv(max(4096, n - len(buffer)))
                    if not chunk:
                        raise ValueError("closed")
                    buffer.extend(chunk)
                data = bytes(buffer[:n])
                del buffer[:n]
                return data

            a, b = exact(2)
            opcode = a & 15
            compressed = bool(a & 0x40)
            if a & 0x30 or not a & 0x80 or not b & 0x80:
                raise ValueError("invalid frame")
            if compressed and (not allow_deflate or opcode not in (1, 2)):
                raise ValueError("invalid frame")
            n = b & 127
            if n == 126:
                n = struct.unpack("!H", exact(2))[0]
            elif n == 127:
                n = struct.unpack("!Q", exact(8))[0]
            if n > 4096 or opcode >= 8 and n > 125:
                raise ValueError("oversized frame")
            mask = exact(4)
            data = exact(n)
            payload = bytes(v ^ mask[i % 4] for i, v in enumerate(data))
            if compressed:
                payload = inflate_payload(payload, 4096)
            return opcode, payload

        def send_frame(self, opcode, body, compressed=False):
            rsv1 = 0x40 if compressed and opcode < 8 else 0
            head = bytes([0x80 | rsv1 | opcode])
            head += (
                bytes([len(body)])
                if len(body) < 126
                else b"\x7e" + struct.pack("!H", len(body))
                if len(body) < 65536
                else b"\x7f" + struct.pack("!Q", len(body))
            )
            self.connection.sendall(head + body)

        def websocket(self):
            nonlocal compressed_body
            key = self.headers.get("Sec-WebSocket-Key", "")
            try:
                if (
                    self.headers.get("Sec-WebSocket-Version") != "13"
                    or len(base64.b64decode(key, validate=True)) != 16
                ):
                    raise ValueError()
            except Exception:
                self.reply({"error": "bad-websocket"}, 400)
                return
            use_deflate = negotiate_permessage_deflate(
                self.headers.get_all("Sec-WebSocket-Extensions") or []
            )
            if not ws_slots.acquire(False):
                self.reply(
                    {"error": "server-busy"},
                    503,
                    extra_headers=(("Retry-After", "1"),),
                )
                return
            try:
                if getattr(slot_state, "holds_http", False):
                    slot_state.holds_http = False
                    http_slots.release()
                self.send_response(101)
                self.send_header("Upgrade", "websocket")
                self.send_header("Connection", "Upgrade")
                self.send_header(
                    "Sec-WebSocket-Accept",
                    base64.b64encode(
                        hashlib.sha1(
                            (key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()
                        ).digest()
                    ).decode(),
                )
                if use_deflate:
                    self.send_header(
                        "Sec-WebSocket-Extensions", PERMESSAGE_DEFLATE_HEADER
                    )
                self.end_headers()
                self.close_connection = True
                ws_buffer = bytearray()
                prev_timeout = self.connection.gettimeout()
                self.connection.settimeout(0.0)
                try:
                    chunk = self.rfile.read1(65536)
                    if chunk:
                        ws_buffer.extend(chunk)
                except BlockingIOError:
                    pass
                finally:
                    self.connection.settimeout(prev_timeout)
                try:
                    opcode, body = self.read_frame(ws_buffer, allow_deflate=use_deflate)
                    if opcode != 1:
                        raise ValueError("subscribe required")
                    request = contract.loads(body.decode())
                    contract.validate(request)
                    if (
                        request["schemaVersion"],
                        request["messageType"],
                        request["routeId"],
                        request["mode"],
                        request["publishRateHz"],
                        request["bands"],
                    ) not in [
                        (VERSION, "subscribe", engine.route, mode, rate, ["all"])
                        for rate in (1, 10)
                        for mode in ("sound-spectrum", "sound-navigation", "both")
                    ]:
                        raise ValueError("unsupported subscription")
                    response = dict(request, messageType="negotiated")
                    self.send_frame(1, encode(response))
                    self.connection.settimeout(0.2)
                    last = None
                    last_binaspect = None
                    deadline = 0
                    while True:
                        if time.monotonic() >= deadline:
                            with lock:
                                live = engine.status()["status"] == "live"
                                latest = engine.latest if live else None
                                body = None
                                raw_for_deflate = None
                                snap_key = None
                                if latest is not None:
                                    ident = (
                                        latest["streamEpoch"],
                                        latest["telemetrySeq"],
                                    )
                                    if ident != last:
                                        raw = snapshot_bytes(latest)
                                        if use_deflate:
                                            if compressed_body is not None:
                                                body = compressed_body
                                            else:
                                                snap_key = encoded_key
                                                raw_for_deflate = raw
                                        else:
                                            body = raw
                            if raw_for_deflate is not None:
                                body = deflate_payload(raw_for_deflate)
                                with lock:
                                    if (
                                        encoded_key == snap_key
                                        and compressed_body is None
                                    ):
                                        compressed_body = body
                            if body is not None:
                                self.send_frame(1, body, compressed=use_deflate)
                                last = ident
                            if request.get("binaspect"):
                                bkey, sample = reports.binaspect_snapshot()
                                if sample is not None and bkey != last_binaspect:
                                    body = binaspect_cache.get(
                                        bkey, sample, compressed=use_deflate
                                    )
                                    self.send_frame(1, body, compressed=use_deflate)
                                    last_binaspect = bkey
                            deadline = time.monotonic() + 1 / request["publishRateHz"]
                        if not ws_buffer:
                            if not select.select([self.connection], [], [], 0.02)[0]:
                                continue
                            chunk = self.connection.recv(4096)
                            if not chunk:
                                break
                            ws_buffer.extend(chunk)
                        closed = False
                        while ws_buffer:
                            opcode, body = self.read_frame(
                                ws_buffer, allow_deflate=use_deflate
                            )
                            if opcode == 8:
                                self.send_frame(8, body)
                                closed = True
                                break
                            if opcode == 9:
                                self.send_frame(10, body)
                            elif opcode != 10:
                                raise ValueError("unexpected message")
                        if closed:
                            break
                except (ValueError, UnicodeError, KeyError, TypeError):
                    try:
                        self.send_frame(
                            8, struct.pack("!H", 1008) + b"unsupported message"
                        )
                    except OSError:
                        pass
                except OSError:
                    pass
            finally:
                ws_slots.release()

    try:
        server = Server(("127.0.0.1", http_port), Handler)
    except OSError as exc:
        busy_closer.close()
        ingress.close()
        connection.send(
            {"error": f"Telemetry cannot listen on 127.0.0.1:{http_port}: {exc}"}
        )
        connection.close()
        return
    origins.add(f"http://127.0.0.1:{server.server_port}")
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    connection.send(
        dict(
            pid=os.getpid(),
            udp=ingress.getsockname(),
            url=f"http://127.0.0.1:{server.server_port}",
            meterBackend=engine.metering.name,
        )
    )
    try:
        running = True
        while running:
            if connection.poll():
                command = connection.recv()
                history_snapshot = None
                with lock:
                    if command == "stop":
                        running = False
                        value = True
                    elif command == "status":
                        value = dict(engine.status(), pid=os.getpid())
                    elif command == "snapshot":
                        value = engine.latest
                    elif command in ("history600", "history3600"):
                        history_snapshot = engine.snapshot_history(int(command[7:]))
                    else:
                        value = {"error": "unsupported command"}
                if history_snapshot is not None:
                    value = engine.build_history(history_snapshot)
                    if debug:
                        contract.validate(value)
                connection.send(value)
            if select.select([ingress], [], [], 0.01)[0]:
                for _ in range(32):
                    try:
                        # Avoid WSAEMSGSIZE before authentication when a bad
                        # datagram is larger than any supported audio block.
                        data = ingress.recv(65535)
                    except BlockingIOError:
                        break
                    if len(data) >= 36 and hmac.compare_digest(data[:32], secret):
                        payload = data[32:]
                        if payload[:4] in (b"NSPL", b"NSPR", b"NSPB"):
                            reports.accept(payload)
                            continue
                        if payload[:4] == b"NSPF":
                            payload = reassembler.add(payload)
                        if payload:
                            tag = payload[:4]
                            if tag == b"NSPO":
                                prepared = engine.prepare_objects(payload)
                                with lock:
                                    engine.commit_objects(prepared)
                            elif tag == b"NSPT":
                                prepared = engine.prepare_ingest(payload)
                                with lock:
                                    engine.commit_ingest(prepared)
            reassembler.expire()
            with lock:
                pending = engine.claim_flush()
            if pending is not None:
                message = engine.build_snapshot(pending)
                if debug:
                    contract.validate(message)
                body = encode(message)
                key = snapshot_key(message)
                with lock:
                    previous_latest = engine.latest
                    if engine.publish_snapshot(pending, message):
                        encoded_key = key
                        encoded_body = body
                        compressed_body = None
                del previous_latest, pending, message
    except (EOFError, BrokenPipeError):
        pass
    finally:
        server.shutdown()
        server.server_close()
        busy_closer.close()
        ingress.close()
        connection.close()
