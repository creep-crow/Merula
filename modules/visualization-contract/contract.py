# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""V0 offline contract. No audio, network, or third-party runtime dependencies.

SCHEMA is the source of truth; export_schema.py writes its portable JSON Schema.
validate_shape implements only the keywords emitted here, not general JSON Schema.
"""

import json
import math
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MAX_INT = 2**53 - 1
CHANNELS = ["FL", "FR", "C", "LFE", "SL", "SR", "BL", "BR", "TFL", "TFR", "TBL", "TBR"]
UPMIX_CHANNELS = CHANNELS[:8]
BED_TYPES = [2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096]
# NSPO input objects can carry the full Windows 8.1.4.4 bed, stereo
# aliases and Merula's five PCM-only identities. Output layout channels
# retain the legacy mapping above, independently of the input bed.
INPUT_BED_TYPES = [
    *BED_TYPES,
    *(1 << bit for bit in range(13, 20)),
    *range(0x4D50_0001, 0x4D50_0006),
]
_CATALOG = json.loads(
    (ROOT / "contracts/output-layouts.json").read_text(encoding="utf-8")
)
_ALIASES = dict(
    L="FL",
    R="FR",
    C="C",
    LFE="LFE",
    Ls="SL",
    Rs="SR",
    Lrs="BL",
    Rrs="BR",
    Lw="FWL",
    Rw="FWR",
    Ltf="TFL",
    Rtf="TFR",
    Ltm="TML",
    Rtm="TMR",
    Ltr="TBL",
    Rtr="TBR",
)
OUTPUT_LAYOUTS = _CATALOG["layouts"] + _CATALOG["deviceLayouts"]
OUTPUT_CHANNELS = {
    ("ideal" + p["id"].replace(".", "") + "-v1"): [_ALIASES[c] for c in p["channels"]]
    for p in OUTPUT_LAYOUTS
}
ALL_CHANNELS = list(dict.fromkeys(CHANNELS + ["FWL", "FWR", "TML", "TMR"]))
# Presentation choices, not measured speaker locations or claimed ROAR angles.
IDEAL_SPEAKER_ANGLES = {
    "FL": (-30, 0),
    "FR": (30, 0),
    "C": (0, 0),
    "LFE": None,
    "SL": (-90, 0),
    "SR": (90, 0),
    "BL": (-150, 0),
    "BR": (150, 0),
    "TFL": (-30, 45),
    "TFR": (30, 45),
    "TBL": (-150, 45),
    "TBR": (150, 45),
    "FWL": (-60, 0),
    "FWR": (60, 0),
    "TML": (-90, 45),
    "TMR": (90, 45),
}
# Output layout channels map only to the legacy 12-channel BED_TYPES,
# separate from the extended INPUT_BED_TYPES carried by NSPO objects.
_OUTPUT_BED_TYPE_BY_CHANNEL = dict(zip(CHANNELS, BED_TYPES))


def output_channels(message):
    return OUTPUT_CHANNELS.get(message["layoutRevision"], CHANNELS)


def build_meter(n=0, energy=0.0, peak=None):
    return dict(
        sampleCount=n,
        sumSquares=energy,
        meanSquare=energy / n if n else None,
        samplePeak=peak,
        rmsDbfs=10 * math.log10(energy / n) if energy else None,
        peakDbfs=20 * math.log10(peak) if peak else None,
        silent=bool(n and energy == 0),
        overFullScale=bool(peak and peak > 1),
    )


def build_compact_meter(n=0, energy=0.0, peak=None):
    return dict(
        sampleCount=n,
        sumSquares=energy,
        samplePeak=peak,
    )


def build_coverage(valid, expected):
    return dict(
        expectedSamples=expected,
        validSamples=valid,
        ratio=valid / expected if expected else 0,
    )


def build_spatial(raw):
    radius = math.sqrt(sum(x * x for x in raw)) if raw is not None else 0
    scale = 1 / radius if radius else 1
    return dict(
        position=raw,
        positionValid=raw is not None,
        coordinateSystem="listener-relative-x-right-y-up-z-back",
        provenance="raw",
        units="source-unverified",
        rendererTransform="normalize-x-negz-y",
        rendererPosition=[raw[0] * scale, -raw[2] * scale, raw[1] * scale]
        if raw is not None
        else None,
    )


def build_compact_spatial(raw):
    return dict(
        position=raw,
        positionValid=raw is not None,
    )


def build_layout_channels(channels=CHANNELS, output_layout="7.1.4"):
    angles = dict(IDEAL_SPEAKER_ANGLES)
    if output_layout.startswith("5."):
        angles.update(SL=(-110, 0), SR=(110, 0))
    rows = []
    for name in channels:
        angle = angles[name]
        direction = None
        if angle is not None:
            az, el = map(math.radians, angle)
            direction = [
                math.sin(az) * math.cos(el),
                math.sin(el),
                -math.cos(az) * math.cos(el),
            ]
        rows.append(
            dict(
                channelId=name,
                staticType=_OUTPUT_BED_TYPE_BY_CHANNEL.get(name),
                direction=direction,
            )
        )
    return rows


BANDS = [
    "all",
    "20-120",
    "120-500",
    "500-2000",
    "2000-6000",
    "6000-12000",
    "12000-20000",
]


def obj(**properties):
    return dict(
        type="object",
        properties=properties,
        required=list(properties),
        additionalProperties=False,
    )


def enum(*values):
    return dict(enum=list(values))


def array(items, maximum, minimum=0):
    return dict(type="array", items=items, minItems=minimum, maxItems=maximum)


def nullable(value):
    return dict(anyOf=[value, dict(type="null")])


def optional(schema, *names):
    """Mark selected properties optional while retaining strict object keys."""
    schema["required"] = [
        name for name in schema.get("required", ()) if name not in names
    ]
    return schema


def ref(name):
    return {"$ref": "#/$defs/" + name}


UINT = dict(type="integer", minimum=0, maximum=MAX_INT)
NUMBER = dict(type="number")
POSITIVE = dict(type="number", minimum=0)
BOOL = dict(type="boolean")
ID = dict(type="string", minLength=1, maxLength=128)
VECTOR = array(NUMBER, 3, 3)
RANGE = obj(start=UINT, endExclusive=UINT)
TAPS = ["decoded-input", "render-ready"]
QUALITY = enum("live", "stale", "gap", "warmup", "disconnected")
COVERAGE = obj(
    expectedSamples=UINT,
    validSamples=UINT,
    ratio=dict(type="number", minimum=0, maximum=1),
)
METER = obj(
    sampleCount=UINT,
    sumSquares=POSITIVE,
    meanSquare=nullable(POSITIVE),
    samplePeak=nullable(POSITIVE),
    rmsDbfs=nullable(NUMBER),
    peakDbfs=nullable(NUMBER),
    silent=BOOL,
    overFullScale=BOOL,
)
METER_V03 = obj(
    sampleCount=UINT,
    sumSquares=POSITIVE,
    samplePeak=nullable(POSITIVE),
)
POSITION = obj(
    position=nullable(VECTOR),
    positionValid=BOOL,
    coordinateSystem=enum("listener-relative-x-right-y-up-z-back"),
    provenance=enum("raw"),
    units=enum("source-unverified"),
    rendererPosition=nullable(VECTOR),
    rendererTransform=enum("normalize-x-negz-y"),
)
POSITION_V03 = obj(
    position=nullable(VECTOR),
    positionValid=BOOL,
)
IDENTITY = obj(
    sessionId=ID,
    streamEpoch=UINT,
    slot=dict(type="integer", minimum=0, maximum=159),
    generation=dict(type="integer", minimum=1, maximum=MAX_INT),
)
IDENTITY_V03 = obj(
    slot=dict(type="integer", minimum=0, maximum=159),
    generation=dict(type="integer", minimum=1, maximum=MAX_INT),
)
OBJECT = obj(
    objectKey=ref("identity"),
    sourceIdent=dict(type="integer", minimum=0, maximum=2**32 - 1),
    kind=enum("dynamic", "static"),
    staticType=nullable(enum(*INPUT_BED_TYPES)),
    spatial=ref("position"),
    meter=ref("meter"),
    activeDurationUs=UINT,
    applicationName=nullable(ID),
    sourceCategory=nullable(ID),
)
OBJECT_V03 = obj(
    objectKey=ref("identityV03"),
    sourceIdent=dict(type="integer", minimum=0, maximum=2**32 - 1),
    kind=enum("dynamic", "static"),
    spatial=ref("positionV03"),
    meter=ref("meterV03"),
)
OBJECT_V03["properties"]["staticType"] = nullable(enum(*INPUT_BED_TYPES))
OBJECT_V03["properties"]["applicationName"] = nullable(ID)
OBJECT_V03["properties"]["sourceCategory"] = nullable(ID)
EVENT = obj(
    eventId=ID,
    objectKey=ref("identity"),
    kind=enum("onset", "ended", "invalidated"),
    sourceTimeUs=UINT,
    expiresTimeUs=UINT,
    spatial=ref("position"),
    strength=POSITIVE,
    risePerSecond=nullable(NUMBER),
    endReason=nullable(
        enum("source-flag", "replaced", "complete-snapshot", "epoch-change")
    ),
    exactEosSample=enum(None),
)
EVENT_V03 = obj(
    eventId=ID,
    objectKey=ref("identityV03"),
    kind=enum("onset", "ended", "invalidated"),
    sourceTimeUs=UINT,
    expiresTimeUs=UINT,
    spatial=ref("positionV03"),
    strength=POSITIVE,
    risePerSecond=nullable(NUMBER),
    endReason=nullable(
        enum("source-flag", "replaced", "complete-snapshot", "epoch-change")
    ),
    exactEosSample=enum(None),
)
CHANNEL = obj(
    channelId=enum(*ALL_CHANNELS),
    band=enum("all"),
    meter=ref("meter"),
    validDurationUs=UINT,
)
CHANNEL_V03 = obj(
    channelId=enum(*ALL_CHANNELS),
    band=enum("all"),
    meter=ref("meterV03"),
    validDurationUs=UINT,
)
TAP = obj(
    quality=QUALITY,
    coverage=ref("coverage"),
    droppedBlocks=UINT,
    snapshotComplete=BOOL,
    gainMode=enum("applied", "ignored", "not-applicable", "mixed"),
    objects=array(ref("object"), 160),
    channels=array(ref("channel"), 84),
)
TAP_V03 = obj(
    quality=QUALITY,
    coverage=ref("coverage"),
    droppedBlocks=UINT,
    snapshotComplete=BOOL,
    gainMode=enum("applied", "ignored", "not-applicable", "mixed"),
    objects=array(ref("objectV03"), 160),
    channels=array(ref("channelV03"), 84),
)
VERSIONS = enum("0.1.0", "0.2.0", "0.3.0")
ENVELOPE = dict(
    schemaVersion=VERSIONS,
    dataOrigin=enum("simulated", "measured"),
    routeId=ID,
    sessionId=ID,
    streamEpoch=UINT,
    telemetrySeq=UINT,
    sourceSequenceRange=RANGE,
    audioSampleRange=RANGE,
    sampleIndexProvenance=enum("derived"),
    framesPerBlock=enum(480),
    sampleRate=enum(48000),
    layoutRevision=ID,
    meterRevision=ID,
    sourceTimeUs=UINT,
    publishedTimeUs=UINT,
    coverage=obj(**{tap: ref("coverage") for tap in TAPS}),
    droppedBlocks=obj(**{tap: UINT for tap in TAPS}),
    eventOverflow=UINT,
)
SNAPSHOT = obj(
    **{**ENVELOPE, "schemaVersion": enum("0.1.0", "0.2.0")},
    messageType=enum("snapshot"),
    taps=obj(**{tap: ref("tap") for tap in TAPS}),
    events=array(ref("event"), 256),
)
SNAPSHOT["properties"]["pcmUpmixedBed"] = array(ref("channel"), 8, 8)
SNAPSHOT["properties"]["hoaInput"] = ref("hoaInput")
SNAPSHOT["properties"]["lastBlockFrames"] = dict(
    type="integer", minimum=1, maximum=4096
)
SNAPSHOT_V03 = obj(
    **{**ENVELOPE, "schemaVersion": enum("0.3.0")},
    messageType=enum("snapshot"),
    taps=obj(**{tap: ref("tapV03") for tap in TAPS}),
    events=array(ref("eventV03"), 256),
)
SNAPSHOT_V03["properties"]["pcmUpmixedBed"] = array(ref("channelV03"), 8, 8)
SNAPSHOT_V03["properties"]["hoaInput"] = ref("hoaInput")
SNAPSHOT_V03["properties"]["lastBlockFrames"] = dict(
    type="integer", minimum=1, maximum=4096
)
LAYOUT = obj(
    schemaVersion=VERSIONS,
    messageType=enum("layout"),
    dataOrigin=enum("simulated", "measured"),
    routeId=ID,
    layoutRevision=ID,
    layoutId=enum(
        "roar-layout714",
        *[
            "nsp-layout" + p["id"].replace(".", "")
            for p in OUTPUT_LAYOUTS
            if p["id"] != "7.1.4"
        ],
    ),
    coordinateSystem=enum("listener-relative-x-right-y-up-z-back"),
    positionSource=enum("idealized"),
    channels=array(
        obj(
            channelId=enum(*ALL_CHANNELS),
            staticType=nullable(enum(*BED_TYPES)),
            direction=nullable(VECTOR),
        ),
        16,
        2,
    ),
)
CAPABILITIES = obj(
    schemaVersion=VERSIONS,
    messageType=enum("capabilities"),
    dataOrigin=enum("simulated", "measured"),
    routes=array(
        obj(
            routeId=ID,
            authority=enum("fsa", "fixture", "native"),
            soundNavigation=BOOL,
            soundSpectrum=BOOL,
            decodedInput=BOOL,
            renderReady=BOOL,
            frequencyBands=enum(False),
            history=BOOL,
            lufs=enum(False),
            truePeak=enum(False),
            devicePlayback=enum(False),
            control=enum(False),
            maxObjects=enum(160),
            maxChannels=enum(*sorted({len(p["channels"]) for p in OUTPUT_LAYOUTS})),
            binaspect=BOOL,
        ),
        16,
    ),
    publishRatesHz=array(enum(1, 10, 20), 3, 1),
    historyWindowsSeconds=array(enum(600, 3600), 2, 1),
)
for _route in (CAPABILITIES["properties"]["routes"]["items"],):
    optional(_route, "binaspect")
SUBSCRIPTION = obj(
    schemaVersion=VERSIONS,
    messageType=enum("subscribe", "negotiated"),
    routeId=ID,
    mode=enum("sound-navigation", "sound-spectrum", "both"),
    publishRateHz=enum(1, 10, 20),
    bands=array(enum("all"), 1, 1),
    binaspect=BOOL,
)
optional(SUBSCRIPTION, "binaspect")
HISTORY = obj(
    schemaVersion=VERSIONS,
    messageType=enum("history"),
    dataOrigin=enum("simulated", "measured"),
    routeId=ID,
    sessionId=ID,
    streamEpoch=UINT,
    layoutRevision=ID,
    meterRevision=ID,
    tap=enum("render-ready"),
    sampleRate=enum(48000),
    band=enum("all"),
    requestedWindowSeconds=enum(600, 3600),
    requestedRangeUs=RANGE,
    actualRangeUs=nullable(RANGE),
    bucketWidthUs=enum(1000000),
    boundaryErrorUs=enum(1000000),
    coverage=ref("coverage"),
    channels=array(
        obj(
            channelId=enum(*ALL_CHANNELS),
            sumSquares=POSITIVE,
            validSamples=UINT,
            samplePeak=nullable(POSITIVE),
            meanSquare=nullable(POSITIVE),
            energyIntegral=POSITIVE,
            contribution=dict(type="number", minimum=0, maximum=1),
        ),
        16,
        2,
    ),
)
BINASPECT = obj(
    schemaVersion=enum("0.3.0"),
    messageType=enum("binaspect"),
    dataOrigin=enum("simulated", "measured"),
    routeId=ID,
    version=enum(1, 2),
    sequence=UINT,
    framesAnalyzed=UINT,
    droppedBlocks=UINT,
    mode=enum(0, 1, 2),
    tapPoint=enum(0, 1, 2, 3, 4, 5, 6, 7, 8),
    flags=UINT,
    validRatioQ16=dict(type="integer", minimum=0, maximum=65535),
    poseAgeUs=UINT,
    poseValid=BOOL,
    poseStale=BOOL,
    directPoseQuat=array(dict(type="number"), 4, 4),
    directPosePos=array(dict(type="number"), 3, 3),
    itdHist=array(dict(type="integer", minimum=0, maximum=65535), 400, 400),
    ilrHist=array(dict(type="integer", minimum=0, maximum=65535), 400, 400),
    itdSpectDiffQ8=array(dict(type="integer", minimum=-32768, maximum=32767), 400, 400),
    bandIcLowQ15=dict(type="integer", minimum=-32768, maximum=32767),
    bandIcHighQ15=dict(type="integer", minimum=-32768, maximum=32767),
    spectralEntropyQ16=dict(type="integer", minimum=0, maximum=65535),
    zeroLagIcQ15=dict(type="integer", minimum=-32768, maximum=32767),
    peakWidthUs=nullable(dict(type="number", minimum=0)),
    directPose=dict(
        type="object",
        properties={
            "quat": array(dict(type="number"), 4, 4),
            "position": array(dict(type="number"), 3, 3),
            "ageUs": UINT,
            "stale": BOOL,
            "valid": BOOL,
        },
        required=["quat", "position", "stale", "valid"],
        additionalProperties=False,
    ),
    hoaInput=ref("hoaInput"),
    iamfIngress=dict(
        type="object",
        properties={"state": enum("not-implemented")},
        required=["state"],
        additionalProperties=False,
    ),
)
HOA_INPUT = obj(
    state=enum("live", "unavailable", "not-implemented"),
    order=nullable(dict(type="integer", minimum=0, maximum=4)),
    channelCount=dict(type="integer", minimum=0, maximum=25),
    channels=array(ID, 25),
)
optional(
    BINASPECT,
    "version",
    "poseAgeUs",
    "poseValid",
    "poseStale",
    "directPoseQuat",
    "directPosePos",
    "bandIcLowQ15",
    "bandIcHighQ15",
    "spectralEntropyQ16",
    "zeroLagIcQ15",
    "peakWidthUs",
    "hoaInput",
    "iamfIngress",
)

SCHEMA = {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "title": "Merula visualization V0.1 (offline contract, modified by Merula on 2026-12-27)",
    "$defs": dict(
        coverage=COVERAGE,
        meter=METER,
        meterV03=METER_V03,
        identity=IDENTITY,
        identityV03=IDENTITY_V03,
        position=POSITION,
        positionV03=POSITION_V03,
        object=OBJECT,
        objectV03=OBJECT_V03,
        event=EVENT,
        eventV03=EVENT_V03,
        channel=CHANNEL,
        channelV03=CHANNEL_V03,
        tap=TAP,
        tapV03=TAP_V03,
        hoaInput=HOA_INPUT,
    ),
    "oneOf": [
        SNAPSHOT,
        SNAPSHOT_V03,
        LAYOUT,
        CAPABILITIES,
        SUBSCRIPTION,
        HISTORY,
        BINASPECT,
    ],
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def close(a, b):
    return math.isclose(a, b, rel_tol=1e-8, abs_tol=1e-10)


SUPPORTED_SCHEMA_KEYWORDS = frozenset(
    {
        "$ref",
        "$schema",
        "$defs",
        "title",
        "oneOf",
        "anyOf",
        "type",
        "enum",
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
        "items",
        "minItems",
        "maxItems",
        "properties",
        "required",
        "additionalProperties",
    }
)
V03_WIRE_BUDGET_BYTES = 65536
V03_FORBIDDEN_SPATIAL_KEYS = frozenset(
    {
        "coordinateSystem",
        "provenance",
        "units",
        "rendererTransform",
        "rendererPosition",
    }
)
V03_FORBIDDEN_METER_KEYS = frozenset(
    {
        "meanSquare",
        "rmsDbfs",
        "peakDbfs",
        "silent",
        "overFullScale",
    }
)
V03_FORBIDDEN_OBJECT_KEYS = frozenset(
    {
        "activeDurationUs",
        "staticType",
        "applicationName",
        "sourceCategory",
    }
)


def _validate_shape_interpreted(value, schema, path="$"):
    """Strict validator for this module's schema vocabulary only; fail on unknown keywords."""
    require(
        not set(schema) - SUPPORTED_SCHEMA_KEYWORDS,
        f"{path}: unsupported schema keyword",
    )
    if "$ref" in schema:
        return _validate_shape_interpreted(
            value, SCHEMA["$defs"][schema["$ref"].split("/")[-1]], path
        )
    for key in ("oneOf", "anyOf"):
        if key in schema:
            successes = 0
            for option in schema[key]:
                try:
                    _validate_shape_interpreted(value, option, path)
                    successes += 1
                except ValueError:
                    pass
            require(
                successes == 1 if key == "oneOf" else successes > 0,
                f"{path}: no unique valid {key} variant",
            )
            return
    if "enum" in schema:
        require(
            any(type(value) is type(v) and value == v for v in schema["enum"]),
            f"{path}: invalid enum",
        )
    kind = schema.get("type")
    checks = {
        "object": lambda: type(value) is dict,
        "array": lambda: type(value) is list,
        "integer": lambda: type(value) is int,
        "number": lambda: type(value) in (int, float) and math.isfinite(value),
        "string": lambda: type(value) is str,
        "boolean": lambda: type(value) is bool,
        "null": lambda: value is None,
    }
    if kind:
        require(checks[kind](), f"{path}: expected {kind}")
    for key, compare in [
        ("minimum", lambda a, b: a >= b),
        ("maximum", lambda a, b: a <= b),
    ]:
        if key in schema:
            require(compare(value, schema[key]), f"{path}: {key}")
    for key, compare in [
        ("minItems", lambda a, b: a >= b),
        ("maxItems", lambda a, b: a <= b),
        ("minLength", lambda a, b: a >= b),
        ("maxLength", lambda a, b: a <= b),
    ]:
        if key in schema:
            require(compare(len(value), schema[key]), f"{path}: {key}")
    if kind == "object":
        require(set(schema["required"]) <= set(value), f"{path}: missing fields")
        require(
            set(value) <= set(schema["properties"]),
            f"{path}: unknown fields (PCM/addresses forbidden)",
        )
        for key, item in value.items():
            _validate_shape_interpreted(
                item, schema["properties"][key], path + "." + key
            )
    if kind == "array":
        for i, item in enumerate(value):
            _validate_shape_interpreted(item, schema["items"], f"{path}[{i}]")


def _compile_shape(root):
    """Prebind the immutable built-in schema; retain every shape constraint.

    Avoid constructing keyword sets, lambdas, and error-path strings for every
    scalar in every live snapshot. Invalid input uses the interpreter below to
    preserve the original detailed diagnostics.
    """
    cache = {}

    def compile_node(schema):
        if id(schema) in cache:
            return cache[id(schema)]
        require(
            not set(schema) - SUPPORTED_SCHEMA_KEYWORDS,
            "unsupported schema keyword",
        )
        if "$ref" in schema:
            return compile_node(root["$defs"][schema["$ref"].split("/")[-1]])
        union = "oneOf" if "oneOf" in schema else "anyOf" if "anyOf" in schema else None
        if union:
            raw_options = schema[union]
            if union == "anyOf" and len(raw_options) == 2:
                null_idx = next(
                    (
                        i
                        for i, opt in enumerate(raw_options)
                        if set(opt) == {"type"} and opt["type"] == "null"
                    ),
                    None,
                )
                if null_idx is not None:
                    inner = compile_node(raw_options[1 - null_idx])

                    def check_nullable(value):
                        return value is None or inner(value)

                    cache[id(schema)] = check_nullable
                    return check_nullable
            if union == "oneOf" and raw_options:
                dispatch = {}
                can_dispatch = True
                for opt in raw_options:
                    props = opt.get("properties")
                    mt = props.get("messageType") if isinstance(props, dict) else None
                    enum_list = mt.get("enum") if isinstance(mt, dict) else None
                    if (
                        opt.get("type") != "object"
                        or "messageType" not in opt.get("required", ())
                        or not enum_list
                        or not all(type(v) is str for v in enum_list)
                        or any(v in dispatch for v in enum_list)
                    ):
                        can_dispatch = False
                        break
                    compiled_opt = compile_node(opt)
                    for v in enum_list:
                        dispatch[v] = compiled_opt
                if can_dispatch:

                    def check_dispatch(value):
                        if type(value) is not dict:
                            return False
                        msg_type = value.get("messageType")
                        if type(msg_type) is not str:
                            return False
                        checker = dispatch.get(msg_type)
                        return checker is not None and checker(value)

                    cache[id(schema)] = check_dispatch
                    return check_dispatch
            options = tuple(compile_node(option) for option in raw_options)
            if union == "anyOf":

                def check_any_of(value):
                    for option in options:
                        if option(value):
                            return True
                    return False

                cache[id(schema)] = check_any_of
                return check_any_of

            def check_one_of(value):
                successes = 0
                for option in options:
                    if option(value):
                        successes += 1
                        if successes > 1:
                            return False
                return successes == 1

            cache[id(schema)] = check_one_of
            return check_one_of
        kind = schema.get("type")
        enum_values = (
            tuple((type(v), v) for v in schema["enum"]) if "enum" in schema else None
        )
        enum_single = enum_values[0] if enum_values and len(enum_values) == 1 else None
        enum_homog_type = None
        enum_homog_set = None
        if enum_values and len(enum_values) > 1:
            first_type = enum_values[0][0]
            if first_type in (str, int) and all(
                t is first_type for t, _ in enum_values
            ):
                enum_homog_type = first_type
                enum_homog_set = frozenset(v for _, v in enum_values)
        minimum = schema.get("minimum")
        maximum = schema.get("maximum")
        min_length = schema.get("minItems", schema.get("minLength"))
        max_length = schema.get("maxItems", schema.get("maxLength"))
        properties = {
            key: compile_node(item)
            for key, item in schema.get("properties", {}).items()
        }
        required = frozenset(schema.get("required", ()))
        allowed = frozenset(properties)
        exact_keys = required == allowed
        items = compile_node(schema["items"]) if "items" in schema else None

        def check(value):
            typ = type(value)
            if enum_single is not None:
                if typ is not enum_single[0] or value != enum_single[1]:
                    return False
            elif enum_homog_set is not None:
                if typ is not enum_homog_type or value not in enum_homog_set:
                    return False
            elif enum_values is not None:
                if not any(
                    typ is expected and value == candidate
                    for expected, candidate in enum_values
                ):
                    return False
            if kind == "object":
                if typ is not dict:
                    return False
                if exact_keys:
                    if value.keys() != required:
                        return False
                elif not required <= value.keys() or not value.keys() <= allowed:
                    return False
                for key, item in value.items():
                    if not properties[key](item):
                        return False
                return True
            if kind == "array":
                if typ is not list:
                    return False
                n = len(value)
                if min_length is not None and n < min_length:
                    return False
                if max_length is not None and n > max_length:
                    return False
                for item in value:
                    if not items(item):
                        return False
                return True
            if kind == "number":
                if (typ is not float and typ is not int) or not math.isfinite(value):
                    return False
                if minimum is not None and value < minimum:
                    return False
                if maximum is not None and value > maximum:
                    return False
                return True
            if kind == "integer":
                if typ is not int:
                    return False
                if minimum is not None and value < minimum:
                    return False
                if maximum is not None and value > maximum:
                    return False
                return True
            if kind == "string":
                if typ is not str:
                    return False
                n = len(value)
                if min_length is not None and n < min_length:
                    return False
                if max_length is not None and n > max_length:
                    return False
                return True
            if kind == "boolean":
                return typ is bool
            if kind == "null":
                return value is None
            if kind:
                return False
            if minimum is not None and value < minimum:
                return False
            if maximum is not None and value > maximum:
                return False
            if min_length is not None and len(value) < min_length:
                return False
            if max_length is not None and len(value) > max_length:
                return False
            return True

        cache[id(schema)] = check
        return check

    root_check = compile_node(root)

    def check_root(value):
        if not root_check(value):
            raise ValueError("shape")

    return check_root


_compiled_shape = None


def validate_shape(value, schema, path="$"):
    global _compiled_shape
    if schema is not SCHEMA:
        return _validate_shape_interpreted(value, schema, path)
    if _compiled_shape is None:
        _compiled_shape = _compile_shape(SCHEMA)
    try:
        _compiled_shape(value)
    except (ValueError, TypeError, KeyError, OverflowError):
        return _validate_shape_interpreted(value, schema, path)


def check_v03_wire_budget(snapshot, max_bytes=V03_WIRE_BUDGET_BYTES):
    raw = json.dumps(snapshot, separators=(",", ":"), allow_nan=False).encode("utf-8")
    require(
        len(raw) < max_bytes,
        f"v0.3.0 wire payload {len(raw)} bytes meets or exceeds {max_bytes}-byte budget",
    )
    for item in snapshot["taps"]["decoded-input"]["objects"]:
        require(
            set(item["objectKey"]) == {"slot", "generation"},
            "v0.3.0 objectKey must contain only slot and generation",
        )
        require(
            V03_FORBIDDEN_SPATIAL_KEYS.isdisjoint(item["spatial"]),
            "v0.3.0 spatial contains forbidden legacy keys",
        )
        require(
            V03_FORBIDDEN_METER_KEYS.isdisjoint(item["meter"]),
            "v0.3.0 meter contains forbidden derived keys",
        )
        require(
            V03_FORBIDDEN_OBJECT_KEYS.isdisjoint(item),
            "v0.3.0 object contains forbidden legacy or omitted keys",
        )
    return len(raw)


def check_coverage(c):
    require(
        c["validSamples"] <= c["expectedSamples"], "coverage: valid exceeds expected"
    )
    ratio = c["validSamples"] / c["expectedSamples"] if c["expectedSamples"] else 0
    require(close(c["ratio"], ratio), "coverage: wrong ratio")


def check_meter(m, compact=None):
    if compact is None:
        compact = "meanSquare" not in m
    n, energy, peak = m["sampleCount"], m["sumSquares"], m["samplePeak"]
    if compact:
        if n == 0:
            require(
                energy == 0 and peak is None,
                "missing samples must have null measurements",
            )
            return
        require(peak is not None, "observed meter needs linear values")
        require(
            peak * peak <= energy + 1e-8 and energy <= n * peak * peak + 1e-8,
            "peak/energy inconsistency",
        )
        require((energy == 0) == (peak == 0), "silence inconsistency")
        return
    if n == 0:
        require(
            energy == 0
            and all(
                m[k] is None
                for k in ("meanSquare", "samplePeak", "rmsDbfs", "peakDbfs")
            ),
            "missing samples must have null measurements",
        )
        require(not m["silent"] and not m["overFullScale"], "missing is not silence")
        return
    require(
        peak is not None and m["meanSquare"] is not None,
        "observed meter needs linear values",
    )
    require(close(m["meanSquare"], energy / n), "meanSquare is sample-weighted")
    require(
        peak * peak <= energy + 1e-8 and energy <= n * peak * peak + 1e-8,
        "peak/energy inconsistency",
    )
    require((energy == 0) == (peak == 0) == m["silent"], "silence inconsistency")
    require(m["overFullScale"] == (peak > 1), "over-full-scale must not be clipped")
    for field, linear, factor in [("rmsDbfs", energy / n, 10), ("peakDbfs", peak, 20)]:
        require(
            m[field] is None
            if linear == 0
            else m[field] is not None and close(m[field], factor * math.log10(linear)),
            field + ": wrong dBFS reference",
        )


def check_position(p, compact=None):
    if compact is None:
        compact = "rendererPosition" not in p
    raw = p["position"]
    require(p["positionValid"] == (raw is not None), "position validity mismatch")
    if compact:
        return
    rendered = p["rendererPosition"]
    if raw is None:
        require(rendered is None, "unknown position cannot have renderer position")
    else:
        radius = math.sqrt(sum(v * v for v in raw))
        scale = 1 / radius if radius > 0 else 1
        expected = [raw[0] * scale, -raw[2] * scale, raw[1] * scale]
        require(
            rendered is not None
            and all(close(a, b) for a, b in zip(rendered, expected)),
            "renderer transform mismatch",
        )


def validate(message):
    validate_shape(message, SCHEMA)
    kind = message["messageType"]
    if kind in ("subscribe", "negotiated"):
        require(len(set(message["bands"])) == len(message["bands"]), "duplicate band")
    elif kind == "capabilities":
        ids = [r["routeId"] for r in message["routes"]]
        require(len(ids) == len(set(ids)), "duplicate route")
        for route in message["routes"]:
            require(
                route["authority"] != "native"
                or message["schemaVersion"] in ("0.2.0", "0.3.0"),
                "native authority requires 0.2.0 or 0.3.0",
            )
            require(
                not route["soundNavigation"] or route["decodedInput"],
                "navigation needs input tap",
            )
            require(
                not route["soundSpectrum"] or route["renderReady"],
                "spectrum needs output tap",
            )
    elif kind == "layout":
        require(
            [c["channelId"] for c in message["channels"]] == output_channels(message),
            "output channel order mismatch",
        )
        require(
            [c["staticType"] for c in message["channels"]]
            == [
                dict(zip(CHANNELS, BED_TYPES)).get(c) for c in output_channels(message)
            ],
            "static type mapping mismatch",
        )
        for c in message["channels"]:
            d = c["direction"]
            require(
                d is None
                if c["channelId"] == "LFE"
                else d is not None and close(sum(v * v for v in d), 1),
                "LFE has no direction; other idealized directions must be unit vectors",
            )
    elif kind == "snapshot":
        check_snapshot(message)
    elif kind == "binaspect":
        require(message["sequence"] >= 1, "binaspect sequence must advance")
        pose = message["directPose"]
        pose_valid = message.get("poseValid", pose["valid"])
        pose_stale = message.get("poseStale", pose["stale"])
        require(pose["valid"] == pose_valid, "direct pose validity mismatch")
        require(pose["stale"] == pose_stale, "direct pose stale mismatch")
        if pose_valid:
            require(
                abs(sum(x * x for x in pose["quat"]) - 1.0) <= 1e-3,
                "measured pose quaternion must be unit length",
            )
        if message.get("version") == 2:
            require(
                message["flags"] & 0x20 != 0, "v2 binaspect requires extended metrics"
            )
            require(
                all(
                    key in message
                    for key in (
                        "bandIcLowQ15",
                        "bandIcHighQ15",
                        "spectralEntropyQ16",
                        "zeroLagIcQ15",
                    )
                ),
                "v2 metrics missing",
            )
        if "hoaInput" in message:
            check_hoa_input(message["hoaInput"])
    elif kind == "history":
        check_history(message)
    return message


def check_hoa_input(value):
    state = value["state"]
    if state == "live":
        order = value["order"]
        require(
            order is not None and value["channelCount"] == (order + 1) ** 2,
            "live HOA order/channel count mismatch",
        )
        require(
            len(value["channels"]) == value["channelCount"],
            "live HOA channel list mismatch",
        )
    else:
        require(
            value["order"] is None
            and value["channelCount"] == 0
            and value["channels"] == [],
            "unavailable HOA must be empty",
        )


def check_snapshot(m):
    compact = m["schemaVersion"] == "0.3.0"
    if "hoaInput" in m:
        check_hoa_input(m["hoaInput"])
    if "pcmUpmixedBed" in m:
        bed = m["pcmUpmixedBed"]
        require(
            [c["channelId"] for c in bed] == UPMIX_CHANNELS,
            "invalid PCM upmix channel order",
        )
        samples = bed[0]["meter"]["sampleCount"]
        span = m["audioSampleRange"]["endExclusive"] - m["audioSampleRange"]["start"]
        require(
            0 < samples <= span and samples % 480 == 0, "invalid PCM upmix coverage"
        )
        for channel in bed:
            check_meter(channel["meter"], compact=compact)
            require(
                channel["meter"]["sampleCount"] == samples
                and channel["validDurationUs"] * 48000 == samples * 1000000,
                "invalid PCM upmix duration",
            )
    seq, samples = m["sourceSequenceRange"], m["audioSampleRange"]
    require(seq["start"] < seq["endExclusive"], "empty/reversed source range")
    require(
        samples == {k: v * 480 for k, v in seq.items()}, "derived sample range mismatch"
    )
    require(m["sourceTimeUs"] <= m["publishedTimeUs"], "publication precedes source")
    expected = samples["endExclusive"] - samples["start"]
    for name, tap in m["taps"].items():
        c = tap["coverage"]
        check_coverage(c)
        require(c["expectedSamples"] == expected, "tap expected sample range mismatch")
        require(c["validSamples"] % 480 == 0, "V0 observes complete blocks")
        require(
            tap["droppedBlocks"] * 480 == expected - c["validSamples"],
            "tap drop count mismatch",
        )
        require(
            c == m["coverage"][name]
            and tap["droppedBlocks"] == m["droppedBlocks"][name],
            "envelope tap mismatch",
        )
        if tap["quality"] == "live":
            require(c["ratio"] == 1, "live requires complete coverage")
        if tap["snapshotComplete"]:
            require(
                tap["quality"] == "live" and c["ratio"] == 1,
                "gap/stale cannot imply object EOS",
            )
        require(
            tap["gainMode"] == "not-applicable"
            if name == "render-ready"
            else tap["gainMode"] in ("applied", "ignored", "mixed"),
            "gain mode/tap mismatch",
        )
        require(
            not tap["objects"] if name == "render-ready" else not tap["channels"],
            "wrong tap payload",
        )
        seen = set()
        for item in tap["objects"]:
            identity = item["objectKey"]
            if not compact:
                require(
                    identity["sessionId"] == m["sessionId"]
                    and identity["streamEpoch"] == m["streamEpoch"],
                    "object session/epoch mismatch",
                )
            require(identity["slot"] not in seen, "duplicate active slot")
            seen.add(identity["slot"])
            require(
                (item["kind"] == "dynamic") == (item.get("staticType") is None),
                "static type/kind mismatch",
            )
            check_position(item["spatial"], compact=compact)
            check_meter(item["meter"], compact=compact)
            require(
                item["meter"]["sampleCount"] <= c["validSamples"],
                "object exceeds observed samples",
            )
        seen = set()
        for item in tap["channels"]:
            key = (item["channelId"], item["band"])
            require(key not in seen, "duplicate channel/band")
            seen.add(key)
            require(
                item["band"] == "all", "V0 executable metering supports full-band only"
            )
            check_meter(item["meter"], compact=compact)
            require(
                item["meter"]["sampleCount"] == c["validSamples"],
                "channel sample count mismatch",
            )
            require(
                item["validDurationUs"] * 48000 == c["validSamples"] * 1000000,
                "valid duration mismatch",
            )
        if name == "render-ready":
            require(
                {c["channelId"] for c in tap["channels"]} == set(output_channels(m)),
                "output must explicitly include all channels, including unknown meters",
            )
    event_ids = set()
    for event in m["events"]:
        require(event["eventId"] not in event_ids, "duplicate event ID")
        event_ids.add(event["eventId"])
        require(event["sourceTimeUs"] < event["expiresTimeUs"], "invalid event TTL")
        require(event["sourceTimeUs"] <= m["sourceTimeUs"], "future event")
        if not compact:
            require(
                event["objectKey"]["sessionId"] == m["sessionId"]
                and event["objectKey"]["streamEpoch"] == m["streamEpoch"],
                "event session/epoch mismatch",
            )
        require(
            event["endReason"] is None
            if event["kind"] == "onset"
            else event["endReason"] is not None,
            "event end reason mismatch",
        )
        check_position(event["spatial"], compact=compact)


def check_history(m):
    check_coverage(m["coverage"])
    r = m["requestedRangeUs"]
    require(
        r["endExclusive"] - r["start"] == m["requestedWindowSeconds"] * 1000000,
        "history window mismatch",
    )
    require(
        m["coverage"]["expectedSamples"] == m["requestedWindowSeconds"] * 48000,
        "history expected samples mismatch",
    )
    a = m["actualRangeUs"]
    require(
        a is not None or m["coverage"]["validSamples"] == 0,
        "history coverage without actual range",
    )
    if a:
        require(
            r["start"] <= a["start"] < a["endExclusive"] <= r["endExclusive"],
            "history range outside request",
        )
        require(
            m["coverage"]["validSamples"]
            <= (a["endExclusive"] - a["start"]) * 48000 / 1000000,
            "history samples exceed actual range",
        )
    require(
        [c["channelId"] for c in m["channels"]] == output_channels(m),
        "history channel order mismatch",
    )
    total = sum(c["sumSquares"] for c in m["channels"])
    for c in m["channels"]:
        n, energy = c["validSamples"], c["sumSquares"]
        require(n == m["coverage"]["validSamples"], "history coverage mismatch")
        require(
            c["meanSquare"] is None
            if not n
            else c["meanSquare"] is not None and close(c["meanSquare"], energy / n),
            "history mean square mismatch",
        )
        require(close(c["energyIntegral"], energy / 48000), "history integral mismatch")
        require(
            close(c["contribution"], energy / total if total else 0),
            "history contribution mismatch",
        )
        if not n:
            require(
                energy == 0 and c["samplePeak"] is None,
                "missing history is not silence",
            )
        else:
            p = c["samplePeak"]
            require(
                p is not None and p * p <= energy + 1e-8 and energy <= n * p * p + 1e-8,
                "history peak mismatch",
            )


def loads(text):
    def pairs(items):
        result = {}
        for key, value in items:
            require(key not in result, "duplicate JSON key: " + key)
            result[key] = value
        return result

    def bad_constant(value):
        raise ValueError("nonfinite JSON: " + value)

    return json.loads(text, object_pairs_hook=pairs, parse_constant=bad_constant)


def load(path):
    return loads(Path(path).read_text(encoding="utf-8"))


def validate_stream(messages):
    """Validate one route's ordered snapshots; never infer EOS across a gap."""
    previous = None
    retired_scopes = set()
    generations = {}
    for m in messages:
        validate(m)
        require(m["messageType"] == "snapshot", "stream requires snapshots")
        scope = (m["sessionId"], m["streamEpoch"])
        if previous is not None:
            require(m["routeId"] == previous["routeId"], "stream route changed")
            if m["sessionId"] == previous["sessionId"]:
                require(
                    m["sourceTimeUs"] >= previous["sourceTimeUs"],
                    "session source time rewound",
                )
                require(
                    m["publishedTimeUs"] >= previous["publishedTimeUs"],
                    "session publication time rewound",
                )
            old_scope = (previous["sessionId"], previous["streamEpoch"])
            if scope != old_scope:
                retired_scopes.add(old_scope)
                require(scope not in retired_scopes, "retired epoch replay")
                generations.clear()
            else:
                require(
                    m["telemetrySeq"] > previous["telemetrySeq"],
                    "telemetry sequence must increase",
                )
                require(
                    m["sourceSequenceRange"]["start"]
                    >= previous["sourceSequenceRange"]["endExclusive"],
                    "source windows overlap or rewind",
                )
                require(
                    m["sourceTimeUs"] >= previous["sourceTimeUs"], "source time rewound"
                )
                require(
                    m["publishedTimeUs"] >= previous["publishedTimeUs"],
                    "publication time rewound",
                )
        for o in m["taps"]["decoded-input"]["objects"]:
            key = o["objectKey"]
            slot, gen = key["slot"], key["generation"]
            static_type = o.get("staticType")
            if slot in generations:
                old_gen, ident, typ = generations[slot]
                require(gen >= old_gen, "slot generation rewound")
                require(
                    gen != old_gen or (ident, typ) == (o["sourceIdent"], static_type),
                    "identity changed without new generation",
                )
            generations[slot] = (gen, o["sourceIdent"], static_type)
        previous = m


if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser(
        description="Validate V0 shape and measurement semantics offline"
    )
    parser.add_argument("files", nargs="+", type=Path)
    args = parser.parse_args()
    for path in args.files:
        validate(load(path))
        print("PASS", path)
