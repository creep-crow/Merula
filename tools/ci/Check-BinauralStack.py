"""Check the Windows x64 release DLL's render-worker stack budget.

Count simultaneous frames from the Rust thread trampoline through both
binaural Backend dispatches and their first-party callees. Include the BRIR
trait callbacks, RustFFT/realfft wrappers, and the explicitly listed CRT
leaves (``sincos`` and ``memset``) for HOA, A/B handoff and all NUPOLS tiers.
The scope ends at external runtime and OS calls after those leaves.
This is a static bound on the selected compiled frames. It excludes ingress
polling and thread startup above the trampoline. The output-pool writer chain
is checked separately, including the live DSP configuration handoff. Room DSP
is admitted at 14,336 B, leaving 2,048 B of headroom below the 16,384 B
worker ceiling.
"""

import argparse
import hashlib
import os
import re
import struct
import subprocess
import sys
from collections import Counter, deque
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "build/ci-test/stack"
PIN = "+1.97.1-x86_64-pc-windows-gnullvm"
LIMIT = 16 * 1024
# Room DSP has a stricter admission budget.  Keeping this separate from the
# worker limit makes the headroom contractual even when the surrounding
# packet/dispatch frames change.
ROOM_DSP_LIMIT = 14_336
PIPELINE = "<nsp_croksor::packet::Pipeline>::with_ingress::"
BACKEND = "<nsp_croksor::packet::backend::Backend>::"
STAGE = "<nsp_croksor::packet::binaural::Stage>::process"
STAGE_PROCESS_HANDOFF = "<nsp_croksor::packet::binaural::Stage>::process_with_handoff"
STAGE_NO_HANDOFF = "nsp_croksor::packet::binaural::NoSubblockHandoff"
DECODE = "<nsp_croksor::packet::scene_ingest::SceneIngest>::decode_sources::"
DECODE_HELPERS = {
    "<nsp_croksor::compact_storage::CompactStorage>::reconcile_objects",
    "<nsp_croksor::packet::UnifiedTapIds>::assign",
    "<nsp_croksor::packet::scene_ingest::SceneIngest>::block",
}
ENGINE = "<nsp_binaural::BinauralEngine>::"
BLOCK = ENGINE + "process_block"
TIMED = ENGINE + "process_block_timed"
RENDER_AT = ENGINE + "render_scene_at"
EXCHANGE = "nsp_croksor::packet::binaural::profile_exchange::"
RENDER_FRAME = EXCHANGE + "render_frame"
TRANSITION = "<" + EXCHANGE + "Transition>::render"
POLL = "<" + EXCHANGE + "Transition>::poll"
RETAIN = ENGINE + "retain_active"
POSE_SAMPLE = "<nsp_binaural::pose::timeline::PoseTimeline>::sample"
EARLY = "<nsp_binaural::room::early::Early>::"
ROOM = "<nsp_binaural::room::Room>::"
BRIR_RENDER = "<nsp_binaural::brir::BrirRoom>::process_scene"
BRIR_VALIDATED_RENDER = "<nsp_binaural::brir::BrirRoom>::process_validated_scene"
NUPOLS = "<nsp_binaural::nupols::Nupols>::"
NUPOLS_RENDER = NUPOLS + "render::<alloc::vec::Vec<f32>>"
NUPOLS_PLANAR = NUPOLS + "process_planar"
NUPOLS_PLANAR_FUSED = NUPOLS + "process_planar_fused"
PLANAR_VECTOR = NUPOLS + "render<alloc::vec::Vec<f32>>"
SLICE_VECTOR = NUPOLS + "render<&[f32]>"
TIERS = {hop: f"<nsp_binaural::nupols::Tier<{hop}>>::" for hop in (64, 512, 4096)}
# NUPOLS uses the 5-smooth schedule for 60-aligned blocks. Keep the legacy
# powers-of-two map for older release DLLs and select the map from the symbols
# actually present in the image. Both schedules remain fully checked.
CANONICAL_TIERS = {
    hop: f"<nsp_binaural::nupols::Tier<{hop}>>::" for hop in (60, 480, 3840)
}
ALL_TIERS = {**TIERS, **CANONICAL_TIERS}
P2_ANCHORS = {
    TIMED,
    RENDER_AT,
    RENDER_FRAME,
    TRANSITION,
    RETAIN,
    POSE_SAMPLE,
    EARLY + "emit",
    EARLY + "read",
    BRIR_RENDER,
    BRIR_VALIDATED_RENDER,
    NUPOLS_RENDER,
    NUPOLS_PLANAR,
    NUPOLS_PLANAR_FUSED,
    *(
        tier + op
        for tier in ALL_TIERS.values()
        for op in ("execute", "forward", "inverse")
    ),
}
MATRIX = "<nsp_croksor::packet::binaural::Matrix as nsp_binaural::room::MeasuredRoom>::"
CONVOLVER = "<nsp_croksor::convolution::StereoMatrixConvolver>::"
CONVOLVE = CONVOLVER + "advance_fft_block"
CONVOLVE_FFT_HELPERS = {
    "<nsp_croksor::convolution::RealFft512>::forward",
    "<nsp_croksor::convolution::RealFft512>::inverse_second_half",
}
CONVOLVE_FFT_OWNERS = {CONVOLVE, *CONVOLVE_FFT_HELPERS}
MIX = "<nsp_binaural::mixer::Mixer>::mix"
COMMIT = "<nsp_binaural::routing::Routes>::commit"
VOICE = "<nsp_binaural::direct_path::Voice>::render_with_scratch"
HOA = "<nsp_binaural::hoa_bus::HoaBus>::"
HOA_ADD = HOA + "add::<nsp_binaural::hoa_bus::Cues>"
BILATERAL_MIX = "<nsp_binaural::hoa_bus::Motion<25>>::mix_bilateral"
SHARED = "<nsp_binaural::shared_correction::MagCorrection>::"
CORRECTION = "<nsp_binaural::correction::Correction>::interpolate"
ROUTER = "<nsp_binaural::routing::Routes>::render"
RETIRE = "<nsp_binaural::routing::Foreground>::retire"
GLIDE = "<nsp_binaural::glide::Glide>::"
EAR = "<nsp_binaural::glide::Ear>::"
TURN = EAR + "start::{closure#0}"
DESIGN = "<nsp_binaural::glide::design::Design>::"
GUARD = "<nsp_binaural::glide::guard::Guard>::"
PRESSURE = "<nsp_binaural::glide::guard::Wave>::pressure"
TERMINAL_PATH = "nsp_binaural::glide::terminal::"
TERMINAL = TERMINAL_PATH + "match_slope"
STRONGEST = TERMINAL_PATH + "strongest"
BUS_MINIMUM = TERMINAL_PATH + "remember_bus_minimum"
BILATERAL_MINIMUM = TERMINAL_PATH + "bilateral_minimum"
DIRECT = "<nsp_binaural::glide::terminal::Direct>::"
BALANCE = "nsp_binaural::glide::balance_moments"
SETTLE = "nsp_binaural::glide::settle::"
CROSSOVER = "nsp_binaural::glide::crossover::"
GUARD_APPLY = "<nsp_binaural::glide::design::GuardBand>::apply"
BASIS = "<nsp_binaural::glide::design::Basis>::"
BASIS_OPS = {BASIS + op for op in ("analyze", "accumulate", "polish")}
BOUNDARY = "<nsp_binaural::glide::design::Boundary>::"
WINDING = "nsp_binaural::glide::winding::"
WEIGHTS = "<nsp_binaural::mesh::Mesh>::weights"
PROFILE_WEIGHTS = "<nsp_binaural::sofa::Profile>::weights"
RING_LOOKUP = "<nsp_binaural::mesh::Ring>::lookup"
RESIDUAL = "<nsp_binaural::sofa::Profile>::residual"
DVF = "<nsp_binaural::dvf::Dvf>::process"
ROTATION = "<nsp_binaural::rotation::Rotation>::process"
ROTATION_OPS = {"nsp_binaural::rotation::prepare", "nsp_binaural::rotation::multiply"}
# The 1..50 ACN layout dispatch may be inlined into its sole caller.
# The four-way HOA source batch always has a different bound.
SWITCH_LIMITS = {
    ROTATION: 50,
    HOA + "finish_add": 50,
    HOA + "flush": 4,
    BILATERAL_MIX: 4,
}
KERNEL = "<nsp_binaural::sofa::Profile>::kernel_into"
FIR = "<nsp_binaural::hoa_fir::StereoFir>::process_add"
BILATERAL_FIR = "nsp_binaural::hoa_fir::add_bilateral"
SHARED_FIR = "nsp_binaural::hoa_fir::add_shared"
FORWARD = "<realfft::RealToComplexEven<f32> as realfft::RealToComplex<f32>>::process_with_scratch"
INVERSE = "<realfft::ComplexToRealEven<f32> as realfft::ComplexToReal<f32>>::process_with_scratch"
WRITER = "output_pool::Sink>::process"
OUTPUT_PROCESSOR = "output_processing::Processor>::process"
BANNED_SYNC = ("AcquireSRWLock", "WaitOnAddress", "SwitchToThread", "Sleep")
# These CRT leaves are allowed at the bottom of a measured path.  Keep them
# explicit so a new release cannot silently hide a call behind the generic
# external-runtime exclusion.
KNOWN_LEAF_SYMBOLS = frozenset({"sincos", "memset"})
# Static call sites, not loop trip counts. The two handoff helpers are
# shared by both ears. Keep the HOA and handoff slice contracts separate.
REALFFT_LAYOUTS = {
    FIR: ((64, 33), (33, 64), (33, 64)),
    DESIGN + "forward": ((768, 385),),
    DESIGN + "inverse": ((385, 768),),
}
# Each overlap-save tier transforms two hops and keeps exactly B + 1
# frequency bins. Require each direction on its own monomorphized helper.
for hop, tier in ALL_TIERS.items():
    REALFFT_LAYOUTS[tier + "forward"] = ((2 * hop, hop + 1),)
    REALFFT_LAYOUTS[tier + "inverse"] = ((hop + 1, 2 * hop),)
REGISTER = r"%r(?:[89]|1[0-5]|ax|bx|cx|dx|si|di|bp)"
UPDATE_METHODS = (ENGINE + "update", ENGINE + "update_precomputed")
ROOM_SLOTS = {
    ENGINE + "reset": ("0x18",),
    ENGINE + "retire_inactive": ("0x18",),
    ENGINE + "update": ("0x18",),
    ENGINE + "update_precomputed": ("0x18",),
    ENGINE + "update_scalars_with_plans": ("0x18",),
    ENGINE + "tail_frames": ("0x20",),
    BLOCK: ("0x18", "0x28"),
    RENDER_AT: ("0x18", "0x28"),
}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def unwind_records(text):
    require("Format: COFF-x86-64" in text, "expected a Windows x64 DLL")
    records = {}
    for block in re.findall(r"  RuntimeFunction \{\n(.*?)\n  \}", text, re.S):
        start = re.search(r"StartAddress: .*?\((0x[\da-fA-F]+)\)", block)
        require(start, "missing runtime function address")
        address = int(start[1], 16)
        require(address not in records, f"duplicate unwind record at {address:#x}")
        records[address] = block
    require(records, "no x64 PE unwind records")
    return records


def unwind_frame(record):
    """Return the exclusive end address, prologue size and RSP decrement."""
    end = re.search(r"EndAddress: .*?\((0x[\da-fA-F]+)\)", record)
    prologue = re.search(r"PrologSize: (\d+)", record)
    count = re.search(r"UnwindCodeCount: (\d+)", record)
    codes = re.search(r"UnwindCodes \[(.*?)\]", record, re.S)
    require(
        end
        and prologue
        and count
        and codes
        and "Version: 1\n" in record
        and "ChainInfo" not in record
        and "Chained" not in record,
        "missing or unsupported unwind data",
    )
    slots = size = 0
    for row in codes[1].strip().splitlines():
        hit = re.fullmatch(r"\s*0x[\da-fA-F]+: (\w+)(.*)", row)
        require(hit, f"malformed unwind code {row}")
        op, args = hit.groups()
        slots += 1
        if op == "PUSH_NONVOL":
            size += 8
        elif op in ("ALLOC_SMALL", "ALLOC_LARGE"):
            allocation = re.fullmatch(r" size=(\d+)", args)
            require(allocation, f"malformed stack allocation {row}")
            n = int(allocation[1])
            size += n
            if op == "ALLOC_LARGE":
                slots += 1 if n <= 524280 else 2
        elif op in ("SAVE_NONVOL", "SAVE_XMM128"):
            # Spills use the space already covered by ALLOC.
            slots += 1
        elif op != "SET_FPREG":
            raise ValueError(f"unsupported unwind operation {op}")
    require(slots == int(count[1]), "incomplete unwind code list")
    return int(end[1], 16), int(prologue[1]), size


@dataclass
class Function:
    name: str
    lines: list[str] = field(default_factory=list)


@dataclass(frozen=True)
class Branch:
    op: str
    operand: str
    preceding: tuple[tuple[str, str, int], ...] = ()

    @property
    def target(self):
        if self.operand.startswith("0x"):
            return int(self.operand.split()[0], 16)
        return None


VECTOR_PREFIXES = (
    "<nsp_vector::Dispatch>::avx2::<",
    "<nsp_vector::Dispatch>::avx2_fma_call::<",
)
# Keep the portable test fixture's historical spelling while accepting both
# target-feature adapters in production images.
VECTOR = VECTOR_PREFIXES[0]
OPTIONAL_VECTOR_CALLERS = {
    "nsp_binaural::direct_path::convolve_static": {
        "nsp_binaural::direct_path::convolve_static",
        VOICE,
        "<nsp_binaural::direct_path::Voice>::add",
    },
    "nsp_binaural::direct_path::convolve_static<8>": {
        "nsp_binaural::direct_path::convolve_static<8>",
        VOICE,
        "<nsp_binaural::direct_path::Voice>::add",
    },
    "<nsp_binaural::hoa_fir::Spectrum>::add_product_dispatch": {
        "<nsp_binaural::hoa_fir::Spectrum>::add_product_dispatch",
        FIR,
        BILATERAL_FIR,
        SHARED_FIR,
    },
    FIR: {FIR},
    BILATERAL_FIR: {BILATERAL_FIR, FIR},
    SHARED_FIR: {SHARED_FIR, FIR},
}


def vector_prefix(name):
    return next((prefix for prefix in VECTOR_PREFIXES if name.startswith(prefix)), None)


def canonical_vector_closure(name):
    return (
        name.replace(NUPOLS_RENDER, PLANAR_VECTOR)
        .replace(NUPOLS + "render::<&[f32]>", PLANAR_VECTOR)
        .replace(SLICE_VECTOR, PLANAR_VECTOR)
    )


DIRECT_KERNEL = "nsp_binaural::direct_path::convolve_moving"


def check_vector_paths(graph, names, tiers=None):
    # The tiny target-feature adapter is first-party Rust. Each call is
    # specialized statically. A symbol outside the reachable graph does
    # not prove that its stack frame was counted on the audio thread.
    paths = {
        DIRECT_KERNEL: {DIRECT_KERNEL},
        GLIDE + "add": {GLIDE + "add", GLIDE + "render"},
        BILATERAL_MIX: {BILATERAL_MIX},
    }
    tiers = TIERS if tiers is None else tiers
    if RENDER_AT in names.values():
        # LLVM writes type arguments without the turbofish separator
        # inside the demangled closure owner.
        paths[PLANAR_VECTOR] = {NUPOLS_RENDER, NUPOLS_PLANAR, NUPOLS_PLANAR_FUSED}
        paths[EARLY + "emit"] = {EARLY + "emit"}
        for tier in tiers.values():
            owner = tier + "execute"
            paths[owner] = {owner, tier + "add"}
    for width in (15, 25, 32):
        owner = f"<nsp_binaural::hoa_bus::Motion<{width}>>::mix"
        callers = {owner, HOA + "flush"}
        if width == 32:
            callers.add("<nsp_binaural::hoa_bus::SharedOrder>::flush")
        paths[owner] = callers
    found = set()
    for caller, edges in graph.items():
        for target in edges:
            name = names[target]
            if not name.lstrip("<").startswith("nsp_vector::"):
                continue
            vector_prefix = next(
                (prefix for prefix in VECTOR_PREFIXES if name.startswith(prefix)),
                None,
            )
            require(vector_prefix is not None, f"unexpected vector call {name}")
            match = re.fullmatch(r"(.+)::\{closure#\d+\}>", name[len(vector_prefix) :])
            require(match is not None, f"unknown vector kernel {name}")
            owner = match[1]
            # The direct FIR closure reads the prepared planes, never the
            # caller's generic slice. LLVM can fold its Vec and slice bodies
            # to one address and print either name. The caller must still
            # be the planar path, and the actual target frame is measured.
            if owner == SLICE_VECTOR:
                owner = PLANAR_VECTOR
            allowed = paths.get(owner) or OPTIONAL_VECTOR_CALLERS.get(owner)
            require(
                names[caller] in (allowed or ()),
                f"unexpected vector caller {names[caller]} for {owner}",
            )
            found.add(owner)
    missing = paths.keys() - found
    require(not missing, f"missing call to vector kernels {sorted(missing)}")


def first_party(name):
    stripped = name.lstrip("<")
    return (
        stripped in KNOWN_LEAF_SYMBOLS
        or stripped.startswith(
            (
                "nsp_binaural::",
                "nsp_croksor::",
                "nsp_vector::",
                "rustfft::",
                "realfft::",
            )
        )
        or (
            "nsp_binaural::" in name
            and ("::try_map::" in name or name.startswith("<hashbrown::"))
        )
    )


def disassembly(lines):
    symbols = {}
    current = None
    for line in lines:
        if line.startswith("0") and (
            hit := re.fullmatch(r"([\da-f]+) <(.+)>:\s*", line)
        ):
            address, name = int(hit[1], 16), hit[2]
            require(address not in symbols, f"ambiguous symbol at {address:#x}")
            symbols[address] = Function(name)
            current = (
                symbols[address]
                if first_party(name) or PIPELINE in name or name in (FORWARD, INVERSE)
                else None
            )
        elif current is not None and line.strip() and not line.lstrip().startswith("#"):
            current.lines.append(line.rstrip())
    require(symbols, "no demangled COFF symbols, use the unstripped release DLL")
    return symbols


def inspect_frame(address, function, record):
    """Cross-check PE frame size against contiguous, byte-counted x64 code."""
    # Imported CRT leaves such as ``sincos`` and ``memset`` may appear without
    # local code or as a single IAT ``jmpq`` thunk without .pdata unwind data.
    # Always charge the Win64 return address and stop at the listed leaf.
    if function.name.lstrip("<") in KNOWN_LEAF_SYMBOLS:
        return 8, []
    end, prologue, size = unwind_frame(record) if record else (None, 0, 0)
    cursor = address
    allocated = 0
    branches = []
    prior = deque(maxlen=16)
    returned = False
    vector_thunk = False
    for line in function.lines:
        if cursor == end:
            break
        parts = line.split("\t")
        require(len(parts) >= 2 and ":" in parts[0], f"malformed instruction {line}")
        pc, raw = parts[0].split(":", 1)
        require(int(pc, 16) == cursor, f"disassembly gap at {cursor:#x}")
        code = bytes.fromhex(raw)
        length = len(code)
        require(0 < length <= 15, f"invalid instruction length at {cursor:#x}")
        cursor += length
        op = parts[1].strip()
        arg = parts[2].split("#")[0].strip() if len(parts) >= 3 else ""
        require(op != "<unknown>", f"undecodable instruction at {pc}")
        if vector_thunk:
            require(
                op == "int3" and code == b"\xcc",
                f"non-padding after vector jump at {pc}",
            )
            continue
        if (
            not record
            and cursor - length == address
            and op == "jmp"
            and vector_prefix(function.name) is not None
        ):
            # Some AVX2 adapters consist of a single near jump to their
            # outlined closure. Verify its rel32 bytes, then verify the
            # exact closure symbol during graph traversal. Conservatively
            # charge an extra return address even for this tail call.
            vector_thunk = True
            require(
                length == 5
                and code[0] == 0xE9
                and Branch(op, arg).target
                == cursor + struct.unpack_from("<i", code, 1)[0],
                f"invalid vector jump at {pc}",
            )
        if op.startswith("push") or (op == "subq" and arg.endswith(", %rsp")):
            require(cursor <= address + prologue, f"dynamic stack allocation at {pc}")
            if op == "pushq":
                allocated += 8
            else:
                if arg == "%rax, %rsp" and len(prior) >= 2:
                    require("chkstk" in prior[-1][1], f"unknown stack probe at {pc}")
                    arg = prior[-2][1]
                amount = re.fullmatch(r"\$(0x[\da-f]+|\d+), %(?:rsp|eax|rax)", arg)
                require(amount, f"nonconstant stack adjustment at {pc}")
                allocated += int(amount[1], 0)
        elif arg.endswith((", %rsp", ", %esp")):
            require(
                op == "addq" and arg.startswith("$0x"), f"unbounded RSP write at {pc}"
            )
        if op.startswith(("call", "j")):
            require(
                record or not op.startswith("call"), f"call without unwind data at {pc}"
            )
            branches.append(
                Branch(op, arg, tuple(prior) if arg.startswith("*") else ())
            )
        returned |= op.startswith("ret")
        prior.append((op, arg, cursor))
    require(
        cursor > address and (cursor == end if record else returned or vector_thunk),
        "incomplete function disassembly",
    )
    if vector_thunk:
        require(
            not address <= branches[0].target < cursor,
            "vector jump into the thunk or its padding",
        )
    require(
        allocated == size, f"unwind says {size} bytes, instructions reserve {allocated}"
    )
    # Win64 shadow space is already in the caller's allocation. Include the
    # return address once per live frame, even on a verified frameless leaf.
    return size + 8, [
        branch
        for branch in branches
        if not (
            branch.op.startswith("j")
            and branch.target is not None
            and address <= branch.target < cursor
        )
    ]


def longest_path(graph, frames, root):
    active = set()
    cache = {}

    def visit(node):
        require(node not in active, f"unbounded recursive path at {node:#x}")
        if node not in cache:
            active.add(node)
            total, path = max((visit(child) for child in graph[node]), default=(0, []))
            cache[node] = frames[node] + total, [node, *path]
            active.remove(node)
        return cache[node]

    return visit(root)


def read_rdata(image):
    """Return the linked address and bytes of the read-only PE section."""
    try:
        nt = struct.unpack_from("<I", image, 0x3C)[0]
        magic, machine, sections = struct.unpack_from("<4sHH", image, nt)
        optional = nt + 24
        require(
            image[:2] == b"MZ"
            and magic == b"PE\0\0"
            and machine == 0x8664
            and struct.unpack_from("<H", image, optional)[0] == 0x20B,
            "expected PE32+ x64 image",
        )
        base = struct.unpack_from("<Q", image, optional + 24)[0]
        first = optional + struct.unpack_from("<H", image, nt + 20)[0]
        for i in range(sections):
            name, rva, size, start, flags = struct.unpack_from(
                "<8s4xIII12xI", image, first + 40 * i
            )
            if name.rstrip(b"\0") == b".rdata":
                require(
                    flags & 0xC0000000 == 0x40000000 and start + size <= len(image),
                    "invalid read-only section",
                )
                return base + rva, memoryview(image)[start : start + size]
    except struct.error as exc:
        raise ValueError("truncated PE image") from exc
    raise ValueError("missing .rdata section")


def verify_switch(branch, function, record, rdata):
    """Prove that LLVM's bounded jump table stays within this measured frame."""
    error = f"unverified switch in {function.name}"
    require(rdata and record and len(branch.preceding) >= 5, error)
    require(branch.op == "jmpq" and branch.operand.startswith("*"), error)
    target = branch.operand[1:]
    require(re.fullmatch(REGISTER, target), error)
    end, prologue, size = unwind_frame(record)
    prefix = list(branch.preceding)
    # A scheduled spill may follow the table-address addition. Only allow
    # a plain register store *inside* the already measured stack frame. It
    # cannot write the target register or the read-only table.
    while prefix:
        op, arg, _ = prefix[-1]
        spill = re.fullmatch(rf"{REGISTER}, (0x[\da-f]+)\(%rsp\)", arg)
        if op != "movq" or spill is None:
            break
        require(int(spill[1], 16) + 8 <= size, error)
        prefix.pop()
    require(len(prefix) >= 5, error)
    *prefix, lea, load, add = prefix
    location = re.fullmatch(rf"(-?0x[\da-f]+)\(%rip\), ({REGISTER})", lea[1])
    require(lea[0] == "leaq" and location, error)
    base = location[2]
    lookup = re.fullmatch(rf"\({base},({REGISTER}),4\), {target}", load[1])
    require(load[0] == "movslq" and lookup and base != target, error)
    require(add[:2] == ("addq", f"{base}, {target}"), error)
    idx = lookup[1]
    require(base != idx, error)
    name = logical_name(function.name)
    count = SWITCH_LIMITS.get(name)
    require(count, error)
    while prefix and prefix[-1][0] in ("movq", "imulq", "leaq"):
        require(idx not in prefix.pop()[1], error)
    require(
        len(prefix) >= 2
        and prefix[-1][0] == "ja"
        and prefix[-2][:2] == ("cmpq", f"${count - 1:#x}, {idx}"),
        error,
    )
    table = lea[2] + int(location[1], 16)
    section, data = rdata
    offset = table - section
    require(0 <= offset and offset + count * 4 <= len(data), error)
    targets = struct.unpack_from(f"<{count}i", data, offset)
    if name == BILATERAL_MIX:
        # The one-through-four source batch is indexed by count - 1.
        # Each specialization has a separate body within this frame.
        require(
            len(prefix) >= 3
            and prefix[-3][:2] == ("decq", idx)
            and len(set(targets)) == 4,
            error,
        )
    instructions = {int(line.partition(":")[0], 16) for line in function.lines}
    first_body_pc = min(instructions) + prologue
    # An out-of-range index must bypass the dispatch entirely. A local
    # target alone could still land on the table load or on the jump.
    guard = re.fullmatch(r"(0x[\da-f]+)(?: .*)?", prefix[-1][1])
    require(guard, error)
    for pc in (int(guard[1], 16), *(table + relative for relative in targets)):
        require(
            first_body_pc <= pc < end and pc in instructions,
            f"{error}, nonlocal target {pc:#x}",
        )
        require(not prefix[-2][2] <= pc <= branch.preceding[-1][2], error)


def realfft_target(branch, caller):
    """Identify the pinned realfft 3.5.1 x64 process_with_scratch ABI."""
    # Both traits use the second method slot. The hidden Result pointer on
    # Win64 makes r9 and [rsp+40] the two slice lengths. Verify the actual
    # stores in this basic block, including the full width of the stack slot.
    require(
        branch.op == "callq" and re.fullmatch(rf"\*0x20\({REGISTER}\)", branch.operand),
        f"unresolved indirect branch {branch.operand} in {caller}",
    )
    sizes = {}
    for op, args, _ in reversed(branch.preceding):
        if len(sizes) == 2 or op.startswith(("call", "j", "ret")):
            break
        src, _, dest = args.rpartition(", ")
        if dest in ("%r9", "%r9d", "%r9w", "%r9b") and "input" not in sizes:
            key = "input"
            valid = op == "movl" and dest == "%r9d"
        elif "output" not in sizes and (
            slot := re.fullmatch(r"(0x[\da-f]+)\(%rsp\)", dest)
        ):
            # A later vector or unaligned store can clobber the length
            # without starting at its address. Account for the whole write.
            offset = int(slot[1], 16)
            width = next(
                (
                    n
                    for reg, n in (("%xmm", 16), ("%ymm", 32), ("%zmm", 64))
                    if reg in src
                ),
                8,
            )
            if offset >= 0x30 or offset + width <= 0x28:
                continue
            key = "output"
            valid = op == "movq" and dest == "0x28(%rsp)"
        else:
            continue
        require(
            valid and re.fullmatch(r"\$0x[\da-f]+", src),
            f"nonconstant or clobbered realfft length in {caller}",
        )
        sizes[key] = int(src[1:], 16)
    pair = sizes.get("input"), sizes.get("output")
    require(
        pair in REALFFT_LAYOUTS.get(caller, ()),
        f"unverified realfft slice lengths {pair} in {caller}",
    )
    return FORWARD if pair[0] > pair[1] else INVERSE


def verify_brir_fft(branch, caller=CONVOLVE):
    """Match a 256-point complex FFT in the 512-point real convolver."""
    error = f"unresolved indirect branch {branch.operand} in {caller}"
    # RustFFT process_with_scratch is slot 0x38. LLVM may load the method
    # pointer first. A bare register call alone is not evidence of that slot.
    direct = re.fullmatch(rf"\*0x38\({REGISTER}\)", branch.operand)
    loaded = re.fullmatch(rf"\*({REGISTER})", branch.operand)
    require(branch.op == "callq" and (direct or loaded), error)
    target = loaded[1] if loaded else None
    if target:
        # A write to a subregister also invalidates a prior method pointer.
        if target[2:].isdigit():
            aliases = {target, target + "d", target + "w", target + "b"}
        else:
            word = target[2:]
            aliases = {target, "%e" + word, "%" + word}
            if word.endswith("x"):
                aliases.update(("%" + word[0] + "l", "%" + word[0] + "h"))
            else:
                aliases.add("%" + word + "l")
    length = False
    for op, args, _ in reversed(branch.preceding):
        if (not target and length) or op.startswith(("call", "j", "ret")):
            break
        src, _, dest = args.rpartition(", ")
        if not length and dest in ("%r8", "%r8d", "%r8w", "%r8b"):
            require(op == "movl" and args == "$0x100, %r8d", error)
            length = True
        if target and dest in aliases:
            require(
                op == "movq"
                and dest == target
                and re.fullmatch(rf"0x38\({REGISTER}\)", src),
                error,
            )
            target = None
    require(length and not target, error)


def logical_name(name):
    """Strip only the numeric codegen-unit suffix, never merge addresses."""
    return re.sub(r" \(\.llvm\.\d+\)$", "", name)


def same_vector_closure(caller, target_name):
    caller_prefix = vector_prefix(caller)
    if caller_prefix is None:
        return False
    closure_name = canonical_vector_closure(caller[len(caller_prefix) : -1])
    target_prefix = vector_prefix(target_name)
    target_logical = logical_name(target_name)
    target_closure = (
        target_logical[len(target_prefix) : -1]
        if target_prefix is not None
        else target_logical
    )
    return canonical_vector_closure(target_closure) == closure_name


def expected_path_missing(parent, expected, edges, wrappers):
    missing = {
        child
        for child in expected - edges
        if wrappers.get((parent, child)) not in edges
    }
    if (
        parent in (KERNEL, GLIDE + "rebuild")
        and WEIGHTS in missing
        and PROFILE_WEIGHTS in edges
    ):
        missing.discard(WEIGHTS)
    return missing


def verify_profile_weights(addr, name, graph, names):
    if name == PROFILE_WEIGHTS:
        callees = {names[i] for i in graph[addr]}
        require(
            WEIGHTS in callees or RING_LOOKUP in callees,
            f"missing mesh weights lookup from {PROFILE_WEIGHTS}",
        )


def verified_schedule_label(canonical_present, power_present):
    return (
        ", ".join(
            label
            for present, label in (
                (canonical_present, "60/480/3840"),
                (power_present, "64/512/4096"),
            )
            if present
        )
        or "64/512/4096"
    )


def check_endpoint_sites(caller, branches, symbols):
    """Count separate static sites before the call graph merges equal edges."""
    if caller not in (
        TRANSITION,
        EAR + "start",
        EAR + "knot",
        GUARD + "lift",
        CROSSOVER + "settle",
    ):
        return
    sites = Counter(
        logical_name(symbols[b.target].name)
        for b in branches
        if b.op == "callq" and b.target is not None
    )
    if caller == TRANSITION:
        # Current and fading engines run in sequence, calling the same
        # render helper. The two frames must not be summed together.
        require(sites[RENDER_FRAME] == 2, "missing call to render both profile banks")
    elif caller == EAR + "start":
        # Direct, bus and radially weighted direct spectra.
        require(sites[DESIGN + "forward"] >= 3, f"missing call to forward in {caller}")
        if sites[TURN]:
            require(sites[TURN] == 2, "missing call to unwrap both directions")
        # The shared path records its own minimum. The bilateral path
        # either outlines its test or records the second minimum directly.
        direct = sites[BUS_MINIMUM]
        require(
            direct and direct + sites[BILATERAL_MINIMUM] >= 2,
            f"missing call to record both bus minima in {caller}",
        )
    elif caller == EAR + "knot":
        require(
            sites[TERMINAL] >= 2,
            f"missing call to match_slope at both ends in {caller}",
        )
    else:
        # Guard has separate band and endpoint projections. Crossover
        # projects the basis responses as well as the final fitted residual.
        require(
            sites[DESIGN + "reject"] + sites[DESIGN + "reject_low"] >= 2,
            f"missing call to project both corrections in {caller}",
        )
        if caller == CROSSOVER + "settle":
            require(
                sites[EAR + "shape"] >= 2,
                f"missing call to shape both adjacent knots in {caller}",
            )


def check(symbols, records, rdata=None, *, require_phase2=False):
    def unique(label, predicate):
        hits = [addr for addr, fn in symbols.items() if predicate(fn.name)]
        require(len(hits) == 1, f"expected one {label} symbol, found {len(hits)}")
        return hits[0]

    def named(name):
        return unique(name, lambda s: s == name)

    def worker(s):
        return PIPELINE in s and "nsp_croksor::packet::Stats" in s

    shim = unique(
        "render thread entry", lambda s: worker(s) and "::call_once::{shim:vtable" in s
    )
    body = unique(
        "render worker",
        lambda s: worker(s) and "__rust_begin_short_backtrace::<" + PIPELINE in s,
    )
    # The compiler can inline the worker into the backtrace wrapper, and
    # one of the two dispatch methods into the worker. Demand real call edges
    # for both routes either way, with no synthetic zero-sized frame.
    closure = re.search(re.escape(PIPELINE) + r"\{closure#\d+\}", symbols[body].name)
    require(closure, "cannot identify worker closure")
    prefix = [shim, body]
    if any(f.name == closure[0] for f in symbols.values()):
        prefix.append(named(closure[0]))
    stage, render = named(STAGE), named(BLOCK)
    # Older release DLLs have only process_block. The presence of *any*
    # new anchor commits the entire DLL to checking the full P2 graph.
    phase2 = any(logical_name(fn.name) in P2_ANCHORS for fn in symbols.values())
    require(phase2 or not require_phase2, "missing Phase 2 renderer in supplied DLL")
    dispatch = {}
    for op in ("process_into", "process_unified"):
        name = BACKEND + op
        dispatch[op] = (
            named(name) if any(f.name == name for f in symbols.values()) else stage
        )
    require(len(set(dispatch.values())) == 2, "missing both Backend dispatch symbols")
    graph = {a: {b} for a, b in zip(prefix, prefix[1:])}
    graph[prefix[-1]] = set(dispatch.values())
    graph.update({d: {stage} for d in dispatch.values() if d != stage})
    frames = {}
    fft = Counter()
    realfft = Counter()
    switches = Counter()
    pending = [*graph, stage]
    while pending:
        addr = pending.pop()
        if addr in frames:
            continue
        fn = symbols[addr]
        caller = logical_name(fn.name)
        try:
            frames[addr], branches = inspect_frame(addr, fn, records.get(addr))
        except ValueError as exc:
            raise ValueError(f"{fn.name} at {addr:#x}: {exc}") from exc
        require(
            frames[addr] < LIMIT,
            f"{fn.name} frame is {frames[addr]} bytes (limit < {LIMIT})",
        )
        direct = {b.target for b in branches if b.target is not None}
        caller_vector_prefix = vector_prefix(caller)
        if caller_vector_prefix is not None and addr not in records and branches:
            target = branches[0].target
            require(
                len(branches) == 1
                and branches[0].op == "jmp"
                and target in symbols
                and same_vector_closure(caller, symbols[target].name)
                and first_party(symbols[target].name),
                f"unverified vector closure jump in {fn.name}",
            )
        if addr in graph:
            # Restrict multi-backend dispatch to the actual binaural branch.
            require(graph[addr] <= direct, f"missing required call from {fn.name}")
            continue
        children = set()
        for target in direct:
            require(target in symbols, f"unresolved branch {target:#x} in {fn.name}")
            name = symbols[target].name
            if any(token in name for token in BANNED_SYNC):
                raise ValueError(
                    f"banned blocking sync symbol reachable from render entry: {name}"
                )
            require("sort_unstable" not in name, f"unbounded sort in {fn.name}")
            if caller == GUARD + "start":
                require(
                    "grow_one" not in name and "grow_amortized" not in name,
                    f"unexpected dynamic band storage in {fn.name}",
                )
            if first_party(name) or name in (FORWARD, INVERSE):
                children.add(target)
        check_endpoint_sites(caller, branches, symbols)
        for branch in branches:
            if branch.target is not None:
                continue
            operand = branch.operand
            slot = re.fullmatch(rf"\*(0x18|0x20|0x28)\({REGISTER}\)", operand)
            if caller in SWITCH_LIMITS and branch.op == "jmpq":
                verify_switch(branch, fn, records.get(addr), rdata)
                switches[addr] += 1
            elif (
                slot and branch.op == "callq" and slot[1] in ROOM_SLOTS.get(caller, ())
            ):
                # The only production MeasuredRoom is Croksor's four-way Matrix.
                method = {"0x18": "reset", "0x20": "tail_frames", "0x28": "process"}[
                    slot[1]
                ]
                children.add(named(MATRIX + method))
            elif caller in REALFFT_LAYOUTS:
                wrapper = realfft_target(branch, caller)
                realfft[addr, wrapper] += 1
                # Different codegen units may retain distinct copies. Check
                # every matching implementation, including the larger one.
                matches = {i for i, f in symbols.items() if f.name == wrapper}
                require(matches, f"missing realfft wrapper {wrapper}")
                children.update(matches)
            elif caller in CONVOLVE_FFT_OWNERS:
                verify_brir_fft(branch, caller)
                fft[addr] += 1
            elif (
                branch.op == "callq"
                and fn.name in (FORWARD, INVERSE)
                and re.fullmatch(rf"\*0x40\({REGISTER}\)", operand)
            ):
                # One RustFFT process_outofplace_with_scratch per realfft wrapper.
                fft[addr] += 1
            else:
                raise ValueError(f"unresolved indirect branch {operand} in {fn.name}")
        graph[addr] = children
        pending.extend(children)

    # LLVM gives cross-unit helpers a numeric suffix. Compare their logical
    # names here only, keeping each address and its own frame in the graph.
    names = {i: logical_name(symbols[i].name) for i in frames}
    # Tier symbols carry a method suffix (`add`, `execute`, `forward`, ...),
    # so compare the stable type prefix instead of looking for an exact
    # symbol-name match.  This keeps schedule selection deterministic for
    # both outlined and inlined codegen.
    present_tiers = {
        hop: tier
        for hop, tier in ALL_TIERS.items()
        if any(name.startswith(tier) for name in names.values())
    }
    canonical_present = any(hop in present_tiers for hop in CANONICAL_TIERS)
    power_present = any(hop in present_tiers for hop in TIERS)
    if canonical_present:
        require(
            all(hop in present_tiers for hop in CANONICAL_TIERS),
            "missing call or tier in incomplete five-smooth NUPOLS schedule",
        )
    if power_present:
        require(
            all(hop in present_tiers for hop in TIERS),
            "missing call or tier in incomplete power-of-two NUPOLS schedule",
        )
    tier_sets = present_tiers or TIERS

    def is_stage_process_ingest(name):
        if not name.startswith(DECODE):
            return False
        return (STAGE + "::" in name) or (
            STAGE_PROCESS_HANDOFF in name and STAGE_NO_HANDOFF in name
        )

    def is_stage_process_closure(name):
        if name.startswith(STAGE + "::{closure#"):
            return True
        if name.startswith(STAGE_PROCESS_HANDOFF + "::{closure#"):
            return True
        return (
            name.startswith(STAGE_PROCESS_HANDOFF)
            and STAGE_NO_HANDOFF in name
            and "::{closure#" in name
        )

    ingests = [i for i in symbols if is_stage_process_ingest(symbols[i].name)]
    if not ingests:
        # The product's aoip-output build can inline the whole decoder into
        # Stage. Require its compact, telemetry and sample-access call sites
        # plus the actual render edge, through the transition on P2.
        helpers = {names[i] for i in graph[stage]}
        require(
            DECODE_HELPERS <= helpers and (phase2 or render in graph[stage]),
            "missing binaural SceneIngest path",
        )
        print("SceneIngest::decode_sources inlined into Stage::process")
    for i in ingests or [stage]:
        require(i in frames, "missing binaural SceneIngest path")
        if phase2:
            # The decoder's render closure may be outlined. Never let a
            # sibling (e.g. an update or drain) stand in for this call.
            hosts = {i} | {n for n in graph[i] if is_stage_process_closure(names[n])}
            require(
                any(names[c] == TRANSITION for h in hosts for c in graph[h]),
                "missing SceneIngest -> Transition::render edge",
            )
            retain_hosts = {stage} | hosts
            require(
                any(names[c] in (RETAIN, POLL) for h in retain_hosts for c in graph[h]),
                f"missing call from {STAGE} to {[RETAIN]}",
            )
        else:
            require(
                render in graph[i] or any(render in graph[n] for n in graph[i]),
                "missing SceneIngest -> process_block edge",
            )
    # A symbol used only in setup, cleanup or by a sibling renderer proves
    # nothing about the active signal path. Require compiled call edges.
    # LLVM may fold one wrapper into its parent. An outlined wrapper must
    # carry the same required edge in each reachable copy of its own frame.
    # Key by both endpoints. The return path can outline several helpers,
    # and a call from one endpoint cannot stand in for a different one.
    wrappers = {
        (EAR + "start", WINDING + "resolve"): WINDING + "extra_turns",
        (MATRIX + "process", CONVOLVE): CONVOLVER + "process_stereo",
        (SETTLE + "settle", STRONGEST): TERMINAL_PATH + "last_arrivals",
        (EAR + "start", BUS_MINIMUM): BILATERAL_MINIMUM,
        (DIRECT + "detect", SETTLE + "refine_direction"): SETTLE + "outside",
        (SETTLE + "settle", SETTLE + "refine_direction"): SETTLE + "refine",
        (SETTLE + "depart", SETTLE + "refine_direction"): SETTLE + "refine",
    }
    for parent in (
        GUARD + "lift",
        TERMINAL,
        SETTLE + "settle",
        SETTLE + "depart",
        SETTLE + "bus",
        CROSSOVER + "settle",
    ):
        wrappers[parent, DESIGN + "reject"] = DESIGN + "reject_low"
    early_read_present = any(
        logical_name(fn.name) == EARLY + "read" for fn in symbols.values()
    )
    if phase2:
        wrappers[STAGE, RETAIN] = POLL
        wrappers[ENGINE + "route", EARLY + "emit"] = ROOM + "reflect"
        if early_read_present:
            wrappers[ROOM + "add", EARLY + "read"] = (
                "<nsp_binaural::room::Bank>::sample"
            )
        # The generic render loop can be inlined into process_planar(_fused).
        # Similarly, each tier can inline execute into its own add method.
        # In both cases check the inner calls on the actual owning frame.
        brir_render = (
            BRIR_VALIDATED_RENDER
            if BRIR_VALIDATED_RENDER in names.values()
            else BRIR_RENDER
        )
        planar_wrapper = (
            NUPOLS_PLANAR_FUSED
            if NUPOLS_PLANAR_FUSED in names.values()
            else NUPOLS_PLANAR
        )
        planar = NUPOLS_RENDER if NUPOLS_RENDER in names.values() else planar_wrapper
        if planar == NUPOLS_RENDER:
            wrappers[brir_render, planar] = planar_wrapper
        tier_owners = {}
        for tier in tier_sets.values():
            if tier + "execute" in names.values():
                tier_owners[tier] = tier + "execute"
                wrappers[planar, tier + "execute"] = tier + "add"
            else:
                tier_owners[tier] = tier + "add"
    for (_, child), wrapper in wrappers.items():
        for i, name in names.items():
            if name == wrapper:
                require(
                    child in {names[j] for j in graph[i]},
                    f"missing call from {name} to {child}",
                )
    expected_paths = {
        RENDER_AT if phase2 else BLOCK: {
            ENGINE + "route",
            MIX,
            COMMIT,
            MATRIX + "process",
            HOA + "begin",
            HOA + "add_native",
            HOA + "finish_add",
        },
        ENGINE + "route": {ROUTER},
        COMMIT: {RETIRE},
        ROUTER: {VOICE, DVF, KERNEL, HOA_ADD, RETIRE, GLIDE + "render"},
        KERNEL: {WEIGHTS, RESIDUAL},
        GLIDE + "render": {GLIDE + "rebuild", EAR + "knot", GLIDE + "fft_run"},
        GLIDE + "fft_run": {DESIGN + "forward", DESIGN + "inverse"},
        GLIDE + "rebuild": {
            WEIGHTS,
            RESIDUAL,
            CORRECTION,
            SHARED + "interpolate",
            DVF,
            EAR + "start",
        },
        EAR + "start": {
            DESIGN + "forward",
            GUARD + "start",
            WINDING + "resolve",
            DIRECT + "detect",
            TERMINAL_PATH + "identify",
            BUS_MINIMUM,
        },
        DIRECT + "detect": {SETTLE + "refine_direction"},
        TERMINAL_PATH + "identify": {SETTLE + "refine_direction"},
        GUARD + "start": {PRESSURE},
        EAR + "knot": {
            EAR + "shape",
            TERMINAL,
            SETTLE + "settle",
            SETTLE + "depart",
            SETTLE + "bus",
            CROSSOVER + "settle",
            BALANCE,
        },
        EAR + "shape": {EAR + "prototype", GUARD + "lift"},
        SETTLE + "settle": {
            STRONGEST,
            EAR + "shape",
            SETTLE + "refine_direction",
            SETTLE + "fit",
            DESIGN + "reject",
        },
        SETTLE + "depart": {
            SETTLE + "refine_direction",
            SETTLE + "fit",
            DESIGN + "reject",
        },
        SETTLE + "bus": {EAR + "shape", SETTLE + "fit", DESIGN + "reject"},
        CROSSOVER + "settle": {EAR + "shape", CROSSOVER + "solve", DESIGN + "reject"},
        EAR + "prototype": {DESIGN + "inverse", DESIGN + "project"},
        TERMINAL: {STRONGEST, DESIGN + "reject"},
        GUARD + "lift": {
            PRESSURE,
            DESIGN + "reject",
            DESIGN + "limit_guard",
            GUARD + "refine",
            GUARD + "settle_endpoint",
        },
        GUARD + "refine": {PRESSURE},
        GUARD + "settle_endpoint": {PRESSURE},
        DESIGN + "limit_guard": {GUARD_APPLY, BASIS + "polish"},
        GUARD_APPLY: {BASIS + "analyze", BASIS + "accumulate"},
        DESIGN + "reject": BASIS_OPS,
        DESIGN + "project": {*BASIS_OPS, BASIS + "apply_diagonal", BOUNDARY + "solve"},
        BASIS + "apply_diagonal": BASIS_OPS,
        BOUNDARY + "solve": {BOUNDARY + "dot"},
        RETIRE: {GLIDE + "drain"},
        HOA_ADD: {CORRECTION, SHARED + "interpolate_pair", HOA + "flush"},
        SHARED + "interpolate_pair": {
            SHARED + "correct_shadow",
            SHARED + "mix_phase::<2>",
        },
        SHARED + "interpolate": {SHARED + "correct_shadow", SHARED + "mix_phase::<1>"},
        HOA + "flush": {BILATERAL_MIX},
        HOA + "finish_add": {HOA + "flush", FIR},
        FIR: {BILATERAL_FIR, SHARED_FIR},
        MATRIX + "process": {CONVOLVE},
    }
    if phase2:
        if TURN in names.values():
            # LLVM can outline the signed winding step shared by both
            # directions. It must still reach the measured solver.
            expected_paths[EAR + "start"].remove(WINDING + "resolve")
            expected_paths[EAR + "start"].add(TURN)
            expected_paths[TURN] = {WINDING + "resolve"}
            wrappers[TURN, WINDING + "resolve"] = WINDING + "extra_turns"
        expected_paths[TRANSITION] = {RENDER_FRAME}
        expected_paths[RENDER_FRAME] = {BLOCK, TIMED}
        expected_paths[BLOCK] = {RENDER_AT}
        expected_paths[TIMED] = {RENDER_AT}
        expected_paths[RENDER_AT].update({brir_render, ROOM + "add", POSE_SAMPLE})
        expected_paths[ENGINE + "route"].add(EARLY + "emit")
        if early_read_present:
            expected_paths[ROOM + "add"] = {EARLY + "read"}
        expected_paths[brir_render] = {planar}
        expected_paths[planar] = set(tier_owners.values())
        for tier, owner in tier_owners.items():
            expected_paths[owner] = {tier + "forward", tier + "inverse"}
    for parent, expected in expected_paths.items():
        callers = [i for i in frames if names[i] == parent]
        require(callers, f"missing hot path to {parent}")
        for caller in callers:
            edges = {names[i] for i in graph[caller]}
            missing = expected_path_missing(parent, expected, edges, wrappers)
            if parent == HOA + "finish_add" and ROTATION not in edges:
                # Inlining must retain the actual SH preparation and multiply
                # calls and the checked local layout switch in this frame.
                missing.update(ROTATION_OPS - edges)
                if switches[caller] != 1:
                    missing.add(ROTATION)
            require(not missing, f"missing call from {parent} to {sorted(missing)}")
    for addr, name in names.items():
        verify_profile_weights(addr, name, graph, names)
        if name == BILATERAL_MIX:
            require(switches[addr] == 1, "missing four-way bilateral mix switch")
        if name == ROTATION:
            require(
                ROTATION_OPS <= {names[i] for i in graph[addr]},
                "missing SH rotation operations",
            )
    require(
        any(logical_name(symbols[i].name) in UPDATE_METHODS for i in frames),
        "missing hot path to BinauralEngine::update",
    )
    # The MIMO block transforms both inputs and both ears. Count static
    # calls, not loop trips. LLVM can inline the work, or keep one site
    # in each of the two real-transform helpers shared by L and R.
    brir = {i: n for i, n in fft.items() if names[i] in CONVOLVE_FFT_OWNERS}
    brir_count = sum(brir.values())
    require(
        brir_count in (2, 4),
        f"expected two or four external RustFFT calls in BRIR, found {brir_count}",
    )
    for addr, name in names.items():
        if name != CONVOLVE:
            continue
        helpers = {i for i in graph[addr] if names[i] in CONVOLVE_FFT_HELPERS}
        if helpers:
            require(
                {names[i] for i in helpers} == CONVOLVE_FFT_HELPERS
                and set(brir) == helpers
                and all(brir[i] == 1 for i in helpers),
                "unverified BRIR forward and inverse FFT helpers",
            )
        else:
            require(set(brir) == {addr}, "unverified inlined BRIR FFT calls")
    expected = Counter(
        (i, FORWARD if n > m else INVERSE)
        for i, name in names.items()
        for n, m in REALFFT_LAYOUTS.get(name, ())
    )
    require(
        realfft == expected,
        f"unexpected realfft call sites {realfft}, expected {expected}",
    )
    require(
        fft == {**brir, **{i: 1 for i in frames if names[i] in (FORWARD, INVERSE)}},
        f"unexpected external RustFFT call sites {fft}",
    )
    check_vector_paths(graph, names, tier_sets)
    total, path = longest_path(graph, frames, shim)
    print(
        f"Measured {len(frames)} compiled functions. Frames include return addresses."
    )
    for i in sorted(frames):
        print(f"  {frames[i]:5} B  {i:#x}  {symbols[i].name}")
    print(
        "Verified HOA realfft (1 forward, 2 inverse), handoff realfft "
        "(1 forward, 1 inverse), both Glide::fft_run paths and "
        f"{brir_count} BRIR RustFFT call sites."
    )
    render_total, _ = longest_path(graph, frames, render)
    print(f"process_block with callees {render_total} B")
    p2_paths = ()
    if phase2:
        verified_schedules = verified_schedule_label(canonical_present, power_present)
        print(
            "Verified timed and fixed render entries and NUPOLS realfft "
            f"({verified_schedules} frames, one forward and inverse per tier)."
        )
        p2_paths = (
            RETAIN,
            TRANSITION,
            RENDER_FRAME,
            TIMED,
            RENDER_AT,
            POSE_SAMPLE,
            EARLY + "emit",
            ROOM + "add",
            *((EARLY + "read",) if early_read_present else ()),
            brir_render,
            planar,
            *tier_owners.values(),
        )
    for name in (
        *p2_paths,
        ENGINE + "route",
        VOICE,
        GLIDE + "render",
        GLIDE + "rebuild",
        GLIDE + "fft_run",
        EAR + "start",
        DIRECT + "detect",
        TERMINAL_PATH + "identify",
        EAR + "knot",
        EAR + "shape",
        EAR + "prototype",
        BALANCE,
        TERMINAL,
        SETTLE + "settle",
        SETTLE + "depart",
        SETTLE + "bus",
        SETTLE + "refine_direction",
        SETTLE + "fit",
        CROSSOVER + "settle",
        CROSSOVER + "solve",
        GUARD + "start",
        GUARD + "lift",
        GUARD + "refine",
        GUARD + "settle_endpoint",
        DESIGN + "limit_guard",
        GUARD_APPLY,
        DESIGN + "project",
        DESIGN + "reject",
        RETIRE,
        HOA_ADD,
        BILATERAL_MIX,
        SHARED + "interpolate_pair",
        SHARED + "mix_phase::<1>",
        SHARED + "mix_phase::<2>",
        HOA + "finish_add",
        FIR,
        SHARED_FIR,
        BILATERAL_FIR,
    ):
        high = max(
            longest_path(graph, frames, i)[0] for i in frames if names[i] == name
        )
        print(f"{name} with callees {high} B")
    for op, d in dispatch.items():
        subtotal, _ = longest_path(graph, frames, d)
        label = op + (" (inlined into worker)" if d == stage else "")
        print(
            f"{label} {subtotal} B, including worker {subtotal + sum(frames[i] for i in prefix)} B"
        )
    print(
        "Largest chain " + " -> ".join(f"{symbols[i].name} ({frames[i]})" for i in path)
    )
    print(
        f"Combined {total} B, required < {LIMIT} B. Excludes ingress polling, "
        "external runtime and OS frames. Includes realfft and RustFFT frames."
    )
    require(total < LIMIT, "combined render-worker stack exceeds the budget")

    # The room path is admitted independently of the packet shell.  This is
    # intentionally computed from the same resolved graph and unwind frames,
    # so every first-party leaf (including realfft/rustfft wrappers) remains
    # part of the proof when a release build outlines a helper.
    def check_reachable_entry(root, label):
        local_graph = {root: set()}
        local_frames = {}
        pending = [root]
        while pending:
            addr = pending.pop()
            if addr in local_frames:
                continue
            function = symbols[addr]
            local_frames[addr], branches = inspect_frame(
                addr, function, records.get(addr)
            )
            require(
                local_frames[addr] < LIMIT,
                f"{label} frame {function.name} is {local_frames[addr]} bytes",
            )
            children = set()
            for branch in branches:
                if branch.target is None:
                    continue
                require(
                    branch.target in symbols,
                    f"unresolved {label} branch {branch.target:#x}",
                )
                child_name = symbols[branch.target].name
                if any(token in child_name for token in BANNED_SYNC):
                    raise ValueError(
                        f"banned blocking sync symbol reachable from {label}: {child_name}"
                    )
                if first_party(child_name) or child_name in (FORWARD, INVERSE):
                    children.add(branch.target)
            local_graph[addr] = children
            pending.extend(children)
        subtotal, local_path = longest_path(local_graph, local_frames, root)
        print(f"{label} hot chain {subtotal} B")
        print(
            "Largest "
            + label
            + " chain "
            + " -> ".join(f"{symbols[i].name} ({local_frames[i]})" for i in local_path)
        )
        require(subtotal < LIMIT, f"{label} hot chain exceeds the budget")
        return subtotal

    writer_hits = [
        addr for addr, fn in symbols.items() if WRITER in logical_name(fn.name)
    ]
    if writer_hits:
        require(
            len(writer_hits) == 1,
            f"expected one output writer entry, found {len(writer_hits)}",
        )
        check_reachable_entry(writer_hits[0], "output writer")
        processor_hits = [
            addr
            for addr, fn in symbols.items()
            if OUTPUT_PROCESSOR in logical_name(fn.name)
        ]
        require(processor_hits, "output writer does not expose Processor::process")
        print(f"output_processing::Processor::process symbols {len(processor_hits)}")
    elif require_phase2:
        raise ValueError("missing output writer hot entry")

    # ``names`` is populated above after the render graph has been walked. A
    # room entry is present only on Phase 2 builds. Reuse the resolved graph
    # rather than rebuilding a second disassembly traversal.
    room_roots = [i for i, n in names.items() if n == ROOM + "add"]
    for root in room_roots:
        room_total, room_path = longest_path(graph, frames, root)
        print(f"room-DSP admission chain {room_total} B")
        print(
            "Largest room-DSP chain "
            + " -> ".join(f"{symbols[i].name} ({frames[i]})" for i in room_path)
        )
        require(
            room_total <= ROOM_DSP_LIMIT,
            f"room-DSP admission chain exceeds {ROOM_DSP_LIMIT} B combined stack budget",
        )
    return total


def build(llvm):
    env = os.environ.copy()
    env.setdefault("CARGO_HOME", str(ROOT / "work/rust/cargo"))
    env.setdefault("RUSTUP_HOME", str(ROOT / "work/rust/rustup"))
    cargo = Path(env["CARGO_HOME"]) / "bin/cargo.exe"
    env["PATH"] = os.pathsep.join((str(cargo.parent), str(llvm), env["PATH"]))
    subprocess.run(
        [
            cargo,
            PIN,
            "--config",
            "tools/aoip/cargo-official-index.toml",
            "build",
            "--jobs",
            "1",
            "--release",
            "--locked",
            "--offline",
            "--features",
            "aoip-output",
            "--manifest-path",
            "modules/croksor/Cargo.toml",
            "--target-dir",
            TARGET,
        ],
        cwd=ROOT,
        env=env,
        check=True,
    )
    return TARGET / "release/nsp_croksor.dll"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--dll", type=Path, help="inspect the supplied release DLL instead of building"
    )
    parser.add_argument("--llvm-bin", type=Path)
    parser.add_argument(
        "--require-phase2",
        action="store_true",
        help="reject a legacy DLL when collecting Phase 2 measurements",
    )
    args = parser.parse_args()
    llvm = args.llvm_bin or Path(
        subprocess.check_output(
            [
                "powershell.exe",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                "& ./tools/Resolve-LlvmBin.ps1 -Tool 'clang.exe','llvm-readobj.exe','llvm-objdump.exe'",
            ],
            text=True,
            cwd=ROOT,
        ).strip()
    )
    dll = args.dll or build(llvm)
    image = dll.read_bytes()
    digest = hashlib.sha256(image).hexdigest()
    print(f"Analysing {dll} SHA-256 {digest}")
    records = unwind_records(
        subprocess.check_output(
            [llvm / "llvm-readobj.exe", "--unwind", dll], text=True, encoding="utf-8"
        )
    )
    with subprocess.Popen(
        [llvm / "llvm-objdump.exe", "-d", "-C", dll],
        stdout=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    ) as proc:
        symbols = disassembly(proc.stdout)
        require(proc.wait() == 0, "llvm-objdump failed")
    with dll.open("rb") as f:
        require(
            hashlib.file_digest(f, "sha256").hexdigest() == digest,
            "DLL changed while LLVM was collecting stack evidence",
        )
    check(symbols, records, read_rdata(image), require_phase2=args.require_phase2)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"Binaural stack check failed: {error}")
