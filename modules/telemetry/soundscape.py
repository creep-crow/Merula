# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Object-based soundscape visualization / 基于对象的声景可视化.

All sample analysis and lifecycle/event aggregation live in the service process.
"""

from collections import OrderedDict
import math
import struct
from engine import Engine, HEADER, UPMIX_METERS, meter, cov, contract

ROW = struct.Struct("<IIIIQ3fIfI")
STRIDE = ROW.size + 480 * 4
OBJECT_TYPES = frozenset((1, *contract.INPUT_BED_TYPES))


def spatial(raw):
    if raw is None:
        return dict(
            position=None,
            positionValid=False,
            coordinateSystem="listener-relative-x-right-y-up-z-back",
            provenance="raw",
            units="source-unverified",
            rendererPosition=None,
            rendererTransform="normalize-x-negz-y",
        )
    x, y, z = raw
    r = math.sqrt(x * x + y * y + z * z)
    s = 1 / r if r else 1
    return dict(
        position=[x, y, z],
        positionValid=True,
        coordinateSystem="listener-relative-x-right-y-up-z-back",
        provenance="raw",
        units="source-unverified",
        rendererPosition=[x * s, -z * s, y * s],
        rendererTransform="normalize-x-negz-y",
    )


class SoundscapeEngine(Engine):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.object_epoch = None
        self.object_frames = OrderedDict()
        self.object_track = {}
        self.object_received = 0
        self.object_invalid = 0
        self.object_last = -1
        self.last_input = None
        self.object_meta = {}
        self.in_ingest = False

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
        return self.commit_ingest(self.prepare_ingest(raw))

    def capabilities(self):
        caps = super().capabilities()
        caps["routes"][0].update(soundNavigation=True, decodedInput=True)
        return caps

    def prepare_objects(self, raw):
        if len(raw) < 32:
            return None
        magic, version, count, frames, rate, epoch, seq = HEADER.unpack_from(raw)
        max_int = contract.MAX_INT
        if (
            (magic, version, frames, rate) != (b"NSPO", 1, 480, 48000)
            or not 1 <= count <= 160
            or len(raw) != 32 + count * STRIDE
            or epoch % 2 != 1
            or epoch > max_int
            or seq >= max_int // 10000
        ):
            return None
        measured = self.metering.rows(raw, 32 + ROW.size, STRIDE, count)
        if measured is None:
            return None
        rows = []
        next_meta = {}
        mode = None
        unpack_row = ROW.unpack_from
        isfinite = math.isfinite
        valid_types = OBJECT_TYPES
        for i in range(count):
            at = 32 + i * STRIDE
            slot, ident, typ, flags, gen, x, y, z, valid, gain, applied = unpack_row(
                raw, at
            )
            if (
                slot in next_meta
                or slot >= 160
                or typ not in valid_types
                or not 1 <= gen <= max_int
                or valid not in (0, 1)
                or applied not in (0, 1)
                or not (isfinite(x) and isfinite(y) and isfinite(z) and isfinite(gain))
                or mode is not None
                and mode != applied
            ):
                return None
            next_meta[slot] = (gen, ident, typ)
            mode = applied
            energy, peak = measured[i]
            rows.append((slot, ident, typ, flags, gen, x, y, z, valid, energy, peak))
        return epoch, seq, mode, rows, next_meta

    def commit_objects(self, prepared):
        if prepared is None:
            self.object_invalid += 1
            return False
        epoch, seq, mode, rows, next_meta = prepared
        if self.object_epoch is not None and (
            epoch < self.object_epoch
            or epoch == self.object_epoch
            and seq <= self.object_last
        ):
            self.object_invalid += 1
            return False
        if epoch == self.object_epoch:
            prev_meta = self.object_meta
            for slot, (gen, ident, typ) in next_meta.items():
                previous = prev_meta.get(slot)
                if previous is not None and (
                    gen < previous[0]
                    or gen == previous[0]
                    and (ident, typ) != previous[1:]
                ):
                    self.object_invalid += 1
                    return False
        else:
            self.object_epoch = epoch
            self.object_frames.clear()
            self.object_track.clear()
            self.last_input = None
            self.object_meta.clear()
        self.object_meta = next_meta
        self.object_last = seq
        self.object_received += 1
        self.object_frames[seq] = (rows, mode)
        while len(self.object_frames) > 32:
            self.object_frames.popitem(last=False)
        return True

    def ingest_objects(self, raw):
        return self.commit_objects(self.prepare_objects(raw))

    def claim_flush(self, force=False):
        if self.batch is None or self.in_ingest:
            return None
        # Give independently transported input a short bounded chance to catch up.
        if not force:
            if self.clock() < self.batch["deadline"]:
                return None
            caught_up = (
                self.object_epoch == self.epoch
                and self.batch["end"] - 1 in self.object_frames
            )
            if not caught_up and self.clock() < self.batch["deadline"] + 0.02:
                return None
        pending = super().claim_flush(force=True)
        if pending is None:
            return None
        start = pending["batch"]["start"]
        end = pending["batch"]["end"]
        pending["frames"] = (
            [
                (seq, frame)
                for seq, frame in self.object_frames.items()
                if start <= seq < end
            ]
            if self.object_epoch == pending["epoch"]
            else []
        )
        pending["object_track"] = dict(self.object_track)
        pending["last_input"] = self.last_input
        return pending

    def build_snapshot(self, pending):
        message = super().build_snapshot(pending)
        start = message["sourceSequenceRange"]["start"]
        end = message["sourceSequenceRange"]["endExclusive"]
        frames = pending["frames"]
        object_track = pending["object_track"]
        last_input = pending["last_input"]
        epoch = pending["epoch"]
        base = pending["base"]
        origin = pending["origin"]
        totals = {}
        events = []
        overflow = 0
        mode = "ignored"
        for seq, (frame_rows, frame_mode) in frames:
            continuous = last_input is None or seq == last_input + 1
            if not continuous:
                object_track.clear()
            current = {}
            mode = "applied" if frame_mode else "ignored"
            for row in frame_rows:
                slot, ident, typ, flags, gen, x, y, z, valid, energy, peak = row
                key = (slot, gen)
                previous = object_track.get(slot)
                same = previous is not None and previous[0] == gen
                created = previous[1] if same else seq
                aggregate = totals.get(key)
                if aggregate is None:
                    totals[key] = [480, energy, peak]
                else:
                    aggregate[0] += 480
                    aggregate[1] += energy
                    if peak > aggregate[2]:
                        aggregate[2] = peak
                onset = (bool(flags & 1) or continuous and not same) and peak > 0.02
                ended = bool(flags & 8)
                if onset or ended:
                    identity = dict(
                        sessionId=self.session,
                        streamEpoch=epoch,
                        slot=slot,
                        generation=gen,
                    )
                    position = spatial((x, y, z) if valid else None)
                    source = base + (seq + 1 - origin) * 10000
                    for kind in (
                        ("onset", "ended")
                        if onset and ended
                        else ("onset",)
                        if onset
                        else ("ended",)
                    ):
                        if len(events) < 256:
                            events.append(
                                dict(
                                    eventId=f"{seq}:{slot}:{gen}:{kind}",
                                    objectKey=identity,
                                    kind=kind,
                                    sourceTimeUs=source,
                                    expiresTimeUs=source + 500000,
                                    spatial=position,
                                    strength=peak,
                                    risePerSecond=None,
                                    endReason="source-flag"
                                    if kind == "ended"
                                    else None,
                                    exactEosSample=None,
                                )
                            )
                        else:
                            overflow += 1
                if not ended:
                    current[slot] = (gen, created, row)
            object_track = current
            last_input = seq
        pending["next_object_track"] = object_track
        pending["next_last_input"] = last_input
        n = len(frames) * 480
        expected = (end - start) * 480
        complete = n == expected
        objects = []
        if frames:
            last_seq = frames[-1][0]
            for gen, created, row in object_track.values():
                slot, ident, typ, _flags, _gen, x, y, z, valid, _energy, _peak = row
                t_n, t_energy, t_peak = totals[(slot, gen)]
                identity = dict(
                    sessionId=self.session,
                    streamEpoch=epoch,
                    slot=slot,
                    generation=gen,
                )
                objects.append(
                    dict(
                        objectKey=identity,
                        sourceIdent=ident,
                        kind="dynamic" if typ == 1 else "static",
                        staticType=None if typ == 1 else typ,
                        spatial=spatial((x, y, z) if valid else None),
                        meter=meter(t_n, t_energy, t_peak),
                        activeDurationUs=(last_seq - created + 1) * 10000,
                        applicationName=None,
                        sourceCategory=None,
                    )
                )
        tap = dict(
            quality="live" if complete else "gap" if frames else "disconnected",
            coverage=cov(n, expected),
            droppedBlocks=(expected - n) // 480,
            snapshotComplete=complete,
            gainMode=mode,
            objects=objects,
            channels=[],
        )
        message["taps"]["decoded-input"] = tap
        message["coverage"]["decoded-input"] = dict(tap["coverage"])
        message["droppedBlocks"]["decoded-input"] = tap["droppedBlocks"]
        message["events"] = events
        message["eventOverflow"] = overflow
        message["meterRevision"] = "linear-v2-object-and-output"
        return message

    def publish_snapshot(self, pending, message):
        if not super().publish_snapshot(pending, message):
            return False
        self.object_track = pending["next_object_track"]
        self.last_input = pending["next_last_input"]
        end = pending["batch"]["end"]
        for seq in list(self.object_frames):
            if seq < end:
                del self.object_frames[seq]
        return True

    def history(self, *args, **kwargs):
        history = super().history(*args, **kwargs)
        history["meterRevision"] = "linear-v2-object-and-output"
        return history

    def status(self):
        return dict(
            super().status(),
            objectBlocks=self.object_received,
            invalidObjectBlocks=self.object_invalid,
            pendingObjectFrames=len(self.object_frames),
        )
