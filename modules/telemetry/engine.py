# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Output metering/history: run exclusively in the telemetry service process."""

from collections import OrderedDict
import copy
import importlib.util
import math
from pathlib import Path
import struct
import time
import uuid
from metering import Metering
from layout_presets import LAYOUTS

spec = importlib.util.spec_from_file_location(
    "output_contract",
    Path(__file__).resolve().parents[1] / "visualization-contract/contract.py",
)
contract = importlib.util.module_from_spec(spec)
spec.loader.exec_module(contract)
HEADER = struct.Struct("<4sHHIIQQ")
BLOCK_BYTES = 32 + 12 * 480 * 4
UPMIX_CHANNELS = contract.UPMIX_CHANNELS
UPMIX_METERS = struct.Struct("<" + "dd" * len(UPMIX_CHANNELS))
VERSION = "0.3.0"


class Engine:
    def __init__(
        self,
        route="native-route",
        clock=time.monotonic,
        meter_backend=None,
        output_layout="7.1.4",
    ):
        self.channels = LAYOUTS[output_layout]
        self.channel_count = len(self.channels)
        self.output_layout = output_layout
        self.layout_revision = "ideal" + output_layout.replace(".", "") + "-v1"
        self.layout_id = (
            "roar-layout" if output_layout == "7.1.4" else "nsp-layout"
        ) + output_layout.replace(".", "")
        self.block_bytes = 32 + self.channel_count * 480 * 4
        self.metering = Metering(meter_backend)
        self.route = route
        self.session = str(uuid.uuid4())
        self.clock = clock
        self.started = clock()
        self.epoch = None
        self.origin = self.base = self.last_source = 0
        self.next_seq = None
        self.batch = None
        self.latest = None
        self.buckets = OrderedDict()
        self.telemetry_seq = 0
        self.received = self.invalid = self.reordered = self.source_gaps = 0
        self.last_received = None
        self.last_end = 0

    def us(self):
        return max(0, int((self.clock() - self.started) * 1000000))

    def layout(self):
        return dict(
            schemaVersion=VERSION,
            messageType="layout",
            dataOrigin="measured",
            routeId=self.route,
            layoutRevision=self.layout_revision,
            layoutId=self.layout_id,
            coordinateSystem="listener-relative-x-right-y-up-z-back",
            positionSource="idealized",
            channels=contract.build_layout_channels(self.channels, self.output_layout),
        )

    def capabilities(self):
        return dict(
            schemaVersion=VERSION,
            messageType="capabilities",
            dataOrigin="measured",
            routes=[
                dict(
                    routeId=self.route,
                    authority="native",
                    soundNavigation=False,
                    soundSpectrum=True,
                    decodedInput=False,
                    renderReady=True,
                    frequencyBands=False,
                    history=True,
                    lufs=False,
                    truePeak=False,
                    devicePlayback=False,
                    control=False,
                    binaspect=True,
                    maxObjects=160,
                    maxChannels=self.channel_count,
                )
            ],
            publishRatesHz=[1, 10],
            historyWindowsSeconds=[600, 3600],
        )

    def prepare_ingest(self, raw):
        if len(raw) < HEADER.size:
            return None
        magic, version, channels, frames, rate, epoch, seq = HEADER.unpack_from(raw)
        size = {1: self.block_bytes, 2: self.block_bytes + UPMIX_METERS.size}.get(
            version
        )
        if (
            (magic, channels, frames, rate) != (b"NSPT", self.channel_count, 480, 48000)
            or len(raw) != size
            or epoch % 2 != 1
            or seq >= contract.MAX_INT // 10000
            or epoch > contract.MAX_INT
        ):
            return None
        upmix = None
        upmix_invalid = False
        if version == 2:
            values = UPMIX_METERS.unpack_from(raw, self.block_bytes)
            rows = list(zip(values[::2], values[1::2]))
            if not all(
                math.isfinite(energy)
                and 0 <= peak <= 3.403e38
                and peak * peak <= energy <= (480 * (1 + 1e-12)) * peak * peak
                for energy, peak in rows
            ):
                upmix_invalid = True
            else:
                upmix = rows
        measured = self.metering.rows(raw, HEADER.size, 480 * 4, self.channel_count)
        return epoch, seq, upmix, upmix_invalid, measured

    def commit_ingest(self, prepared):
        if prepared is None:
            self.invalid += 1
            return False
        epoch, seq, upmix, upmix_invalid, measured = prepared
        if upmix_invalid:
            self.invalid += 1
        if self.epoch is not None and (
            epoch < self.epoch or epoch == self.epoch and seq < self.next_seq
        ):
            self.reordered += 1
            return False
        if epoch != self.epoch:
            self.base = max(self.last_source, self.us())
            self.epoch, self.origin, self.next_seq = epoch, seq, seq
            self.batch = self.latest = None
            self.buckets.clear()
            self.telemetry_seq = 0
        start = self.next_seq
        self.source_gaps += seq - start
        self.next_seq = seq + 1
        self.last_end = seq + 1
        self.last_received = self.clock()
        self.received += 1
        finite = measured is not None
        if not finite:
            self.invalid += 1
        if self.batch is None:
            self.batch = dict(
                start=start,
                end=seq + 1,
                n=0,
                energy=[0.0] * self.channel_count,
                peak=[None] * self.channel_count,
                deadline=self.clock() + 0.1,
            )
        batch = self.batch
        batch["end"] = seq + 1
        if upmix is not None:
            if "upmix" not in batch:
                batch["upmix"] = dict(
                    n=0, energy=[0.0] * len(upmix), peak=[0.0] * len(upmix)
                )
            bed = batch["upmix"]
            bed["n"] += 480
            for c, (energy, peak) in enumerate(upmix):
                bed["energy"][c] += energy
                if peak > bed["peak"][c]:
                    bed["peak"][c] = peak
        if finite:
            batch["n"] += 480
            tag = (seq - self.origin) // 100
            bucket = self.buckets.get(tag)
            if bucket is None:
                bucket = self.buckets[tag] = dict(
                    first=seq,
                    end=seq + 1,
                    n=0,
                    energy=[0.0] * self.channel_count,
                    peak=[None] * self.channel_count,
                )
            bucket["end"] = seq + 1
            bucket["n"] += 480
            b_energy = batch["energy"]
            b_peak = batch["peak"]
            k_energy = bucket["energy"]
            k_peak = bucket["peak"]
            for c, (energy, peak) in enumerate(measured):
                b_energy[c] += energy
                cur = b_peak[c]
                b_peak[c] = peak if cur is None or peak > cur else cur
                k_energy[c] += energy
                cur = k_peak[c]
                k_peak[c] = peak if cur is None or peak > cur else cur
        tag = (seq - self.origin) // 100
        while self.buckets and next(iter(self.buckets)) < tag - 3599:
            self.buckets.popitem(last=False)
        self.last_source = self.base + (seq + 1 - self.origin) * 10000
        return True

    def ingest(self, raw):
        if not self.commit_ingest(self.prepare_ingest(raw)):
            return False
        self.flush()
        return True

    def claim_flush(self, force=False):
        b = self.batch
        if b is None or not force and self.clock() < b["deadline"]:
            return None
        self.batch = None
        return dict(
            batch=b,
            epoch=self.epoch,
            origin=self.origin,
            base=self.base,
            telemetry_seq=self.telemetry_seq,
        )

    def build_snapshot(self, pending):
        b = pending["batch"]
        expected = (b["end"] - b["start"]) * 480
        output = dict(
            quality="live" if b["n"] == expected else "gap",
            coverage=contract.build_coverage(b["n"], expected),
            droppedBlocks=(expected - b["n"]) // 480,
            snapshotComplete=b["n"] == expected,
            gainMode="not-applicable",
            objects=[],
            channels=[
                dict(
                    channelId=name,
                    band="all",
                    meter=contract.build_compact_meter(
                        b["n"], b["energy"][c], b["peak"][c]
                    ),
                    validDurationUs=b["n"] * 1000000 // 48000,
                )
                for c, name in enumerate(self.channels)
            ],
        )
        missing = dict(
            quality="disconnected",
            coverage=contract.build_coverage(0, expected),
            droppedBlocks=expected // 480,
            snapshotComplete=False,
            gainMode="ignored",
            objects=[],
            channels=[],
        )
        source = pending["base"] + (b["end"] - pending["origin"]) * 10000
        message = dict(
            schemaVersion=VERSION,
            messageType="snapshot",
            dataOrigin="measured",
            routeId=self.route,
            sessionId=self.session,
            streamEpoch=pending["epoch"],
            telemetrySeq=pending["telemetry_seq"],
            sourceSequenceRange=dict(start=b["start"], endExclusive=b["end"]),
            audioSampleRange=dict(start=b["start"] * 480, endExclusive=b["end"] * 480),
            sampleIndexProvenance="derived",
            framesPerBlock=480,
            sampleRate=48000,
            layoutRevision=self.layout_revision,
            meterRevision="render-ready-linear-v1",
            sourceTimeUs=source,
            publishedTimeUs=max(source, self.us()),
            coverage={
                "decoded-input": copy.deepcopy(missing["coverage"]),
                "render-ready": copy.deepcopy(output["coverage"]),
            },
            droppedBlocks={
                "decoded-input": missing["droppedBlocks"],
                "render-ready": output["droppedBlocks"],
            },
            eventOverflow=0,
            taps={"decoded-input": missing, "render-ready": output},
            events=[],
        )
        if "upmix" in b:
            bed = b["upmix"]
            message["pcmUpmixedBed"] = [
                dict(
                    channelId=name,
                    band="all",
                    meter=contract.build_compact_meter(
                        bed["n"], bed["energy"][c], bed["peak"][c]
                    ),
                    validDurationUs=bed["n"] * 1000000 // 48000,
                )
                for c, name in enumerate(UPMIX_CHANNELS)
            ]
        return message

    def publish_snapshot(self, pending, message):
        if self.epoch != pending["epoch"]:
            return False
        self.latest = message
        self.telemetry_seq = pending["telemetry_seq"] + 1
        return True

    def flush(self, force=False):
        pending = self.claim_flush(force=force)
        if pending is None:
            return
        message = self.build_snapshot(pending)
        contract.validate(message)
        self.publish_snapshot(pending, message)

    def _history_window(self, window=600, band="all"):
        if type(window) is not int or window not in (600, 3600) or band != "all":
            raise ValueError("Unsupported history query")
        now_us = self.us()
        epoch = self.epoch
        origin = self.origin
        base = self.base
        last_end = self.last_end
        end = (
            max((last_end - origin) * 10000, now_us - base) if epoch is not None else 0
        )
        start = max(0, end - window * 1000000)
        request_end = start + window * 1000000
        min_tag = (start + 999999) // 1000000
        return epoch, origin, base, last_end, now_us, start, request_end, min_tag

    @staticmethod
    def history_cache_key_for_snapshot(snapshot):
        return (
            snapshot["epoch"],
            snapshot["origin"],
            snapshot["base"],
            snapshot["last_end"],
            snapshot["window"],
            snapshot["band"],
            snapshot["min_tag"],
        )

    def history_cache_key(self, window=600, band="all"):
        epoch, origin, base, last_end, _, _, _, min_tag = self._history_window(
            window, band
        )
        return (epoch, origin, base, last_end, window, band, min_tag)

    def snapshot_history(self, window=600, band="all"):
        epoch, origin, base, last_end, now_us, start, request_end, min_tag = (
            self._history_window(window, band)
        )
        max_end_seq = origin + request_end // 10000

        if not self.buckets:
            buckets = []
        else:
            oldest_tag = next(iter(self.buckets))
            _, newest_bucket = next(reversed(self.buckets.items()))
            if (
                len(self.buckets) <= window
                and oldest_tag >= min_tag
                and newest_bucket["end"] <= max_end_seq
            ):
                buckets = list(self.buckets.values())
            else:
                buckets = []
                for tag, bucket in reversed(self.buckets.items()):
                    if tag < min_tag:
                        break
                    if bucket["end"] <= max_end_seq:
                        buckets.append(bucket)
                buckets.reverse()
            if buckets and buckets[-1] is newest_bucket:
                buckets[-1] = dict(
                    first=newest_bucket["first"],
                    end=newest_bucket["end"],
                    n=newest_bucket["n"],
                    energy=list(newest_bucket["energy"]),
                    peak=list(newest_bucket["peak"]),
                )
        return dict(
            epoch=epoch,
            origin=origin,
            base=base,
            last_end=last_end,
            now_us=now_us,
            window=window,
            band=band,
            start=start,
            request_end=request_end,
            min_tag=min_tag,
            max_end_seq=max_end_seq,
            buckets=buckets,
        )

    def build_history(self, snapshot):
        epoch = snapshot["epoch"]
        origin = snapshot["origin"]
        base = snapshot["base"]
        last_end = snapshot["last_end"]
        now_us = snapshot["now_us"]
        window = snapshot["window"]
        band = snapshot["band"]
        buckets = snapshot["buckets"]

        if "start" in snapshot and "request_end" in snapshot:
            start = snapshot["start"]
            request_end = snapshot["request_end"]
            min_tag = snapshot.get("min_tag", (start + 999999) // 1000000)
            max_end_seq = snapshot.get("max_end_seq", origin + request_end // 10000)
        else:
            end = (
                max((last_end - origin) * 10000, now_us - base)
                if epoch is not None
                else 0
            )
            start = max(0, end - window * 1000000)
            request_end = start + window * 1000000
            min_tag = (start + 999999) // 1000000
            max_end_seq = origin + request_end // 10000

        channel_count = self.channel_count
        min_first_seq = origin + min_tag * 100
        n = 0
        min_first = None
        max_end = None
        energies = []
        peak_rows = []
        energies_append = energies.append
        peak_rows_append = peak_rows.append

        for b in buckets:
            b_first = b["first"]
            if b_first < min_first_seq:
                continue
            b_end = b["end"]
            if b_end > max_end_seq:
                continue
            n += b["n"]
            if min_first is None:
                min_first = b_first
                max_end = b_end
            else:
                if b_first < min_first:
                    min_first = b_first
                if b_end > max_end:
                    max_end = b_end
            energies_append(b["energy"])
            peak_rows_append(b["peak"])

        if min_first is not None:
            energy = list(map(math.fsum, zip(*energies)))
            peaks = list(map(max, zip(*peak_rows)))
            actual = dict(
                start=base + (min_first - origin) * 10000,
                endExclusive=base + (max_end - origin) * 10000,
            )
        else:
            energy = [0.0] * channel_count
            peaks = [None] * channel_count
            actual = None
        total = math.fsum(energy)

        return dict(
            schemaVersion=VERSION,
            messageType="history",
            dataOrigin="measured",
            routeId=self.route,
            sessionId=self.session,
            streamEpoch=epoch or 0,
            layoutRevision=self.layout_revision,
            meterRevision="render-ready-linear-v1",
            tap="render-ready",
            sampleRate=48000,
            band=band,
            requestedWindowSeconds=window,
            requestedRangeUs=dict(start=base + start, endExclusive=base + request_end),
            actualRangeUs=actual,
            bucketWidthUs=1000000,
            boundaryErrorUs=1000000,
            coverage=contract.build_coverage(n, window * 48000),
            channels=[
                dict(
                    channelId=name,
                    sumSquares=energy[c],
                    validSamples=n,
                    samplePeak=peaks[c],
                    meanSquare=energy[c] / n if n else None,
                    energyIntegral=energy[c] / 48000,
                    contribution=energy[c] / total if total else 0,
                )
                for c, name in enumerate(self.channels)
            ],
        )

    def history(self, window=600, band="all", validate=True):
        snapshot = self.snapshot_history(window=window, band=band)
        message = self.build_history(snapshot)
        return contract.validate(message) if validate else message

    def status(self):
        age = (
            self.clock() - self.last_received
            if self.last_received is not None
            else None
        )
        return dict(
            status="warmup" if age is None else "stale" if age > 0.25 else "live",
            meterBackend=self.metering.name,
            receivedBlocks=self.received,
            invalidBlocks=self.invalid,
            reorderedBlocks=self.reordered,
            unobservedBlocks=self.source_gaps,
            historyBuckets=len(self.buckets),
        )
