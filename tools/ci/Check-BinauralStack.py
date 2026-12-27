"""Check the Windows x64 release DLL's render-worker stack budget.

Count simultaneous frames from the Rust thread trampoline through both
binaural Backend dispatches and their first-party callees. Include the BRIR
trait callbacks. The scope ends at external runtime, OS and FFT calls.
This is a static bound on the selected compiled frames. It excludes ingress
polling, thread startup above the trampoline and the separate writer thread.
"""

import argparse
import hashlib
import os
import re
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "build/ci-test/stack"
PIN = "+1.97.1-x86_64-pc-windows-gnullvm"
LIMIT = 16 * 1024
PIPELINE = "<nsp_croksor::packet::Pipeline>::with_ingress::"
BACKEND = "<nsp_croksor::packet::backend::Backend>::"
STAGE = "<nsp_croksor::packet::binaural::Stage>::process"
DECODE = "<nsp_croksor::packet::scene_ingest::SceneIngest>::decode_sources::"
DECODE_HELPERS = {
    "<nsp_croksor::compact_storage::CompactStorage>::reconcile_objects",
    "<nsp_croksor::packet::UnifiedTapIds>::assign",
    "<nsp_croksor::packet::scene_ingest::SceneIngest>::block",
}
ENGINE = "<nsp_binaural::BinauralEngine>::"
MATRIX = "<nsp_croksor::packet::binaural::Matrix as nsp_binaural::room::MeasuredRoom>::"
CONVOLVE = "<nsp_croksor::convolution::StereoMatrixConvolver>::advance_fft_block"
CONVOLVE_FFT_OWNERS = {
    CONVOLVE,
    "<nsp_croksor::convolution::RealFft512>::forward",
    "<nsp_croksor::convolution::RealFft512>::inverse_second_half",
}
MIX = "<nsp_binaural::mixer::Mixer>::mix"
COMMIT = "<nsp_binaural::routing::Routes>::commit"
VOICE = "<nsp_binaural::direct_path::Voice>::render"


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


def first_party(name):
    return name.lstrip("<").startswith(("nsp_binaural::", "nsp_croksor::")) or (
        "nsp_binaural::" in name
        and ("::try_map::" in name or name.startswith("<hashbrown::"))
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
                symbols[address] if first_party(name) or PIPELINE in name else None
            )
        elif current is not None and line.strip() and not line.lstrip().startswith("#"):
            current.lines.append(line.rstrip())
    require(symbols, "no demangled COFF symbols, use the unstripped release DLL")
    return symbols


def inspect_frame(address, function, record):
    """Cross-check PE frame size against contiguous, byte-counted x64 code."""
    end, prologue, size = unwind_frame(record) if record else (None, 0, 0)
    cursor = address
    allocated = 0
    branches = []
    prior = []
    returned = False
    for line in function.lines:
        if cursor == end:
            break
        parts = line.split("\t")
        require(len(parts) >= 2 and ":" in parts[0], f"malformed instruction {line}")
        pc, raw = parts[0].split(":", 1)
        require(int(pc, 16) == cursor, f"disassembly gap at {cursor:#x}")
        length = len(bytes.fromhex(raw))
        require(0 < length <= 15, f"invalid instruction length at {cursor:#x}")
        cursor += length
        op = parts[1].strip()
        arg = parts[2].split("#")[0].strip() if len(parts) >= 3 else ""
        require(op != "<unknown>", f"undecodable instruction at {pc}")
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
            branches.append((op, arg))
        returned |= op.startswith("ret")
        prior = [*prior[-1:], (op, arg)]
    require(
        cursor > address and (cursor == end if record else returned),
        "incomplete function disassembly",
    )
    require(
        allocated == size, f"unwind says {size} bytes, instructions reserve {allocated}"
    )
    # Win64 shadow space is already in the caller's allocation. Include the
    # return address once per live frame, even on a verified frameless leaf.
    return size + 8, [
        arg
        for op, arg in branches
        if not (
            op.startswith("j")
            and arg.startswith("0x")
            and address <= int(arg.split()[0], 16) < cursor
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


def check(symbols, records):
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
    stage, render = named(STAGE), named(ENGINE + "process_block")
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
    fft = 0
    pending = [*graph, stage]
    while pending:
        addr = pending.pop()
        if addr in frames:
            continue
        fn = symbols[addr]
        try:
            frames[addr], branches = inspect_frame(addr, fn, records.get(addr))
        except ValueError as exc:
            raise ValueError(f"{fn.name} at {addr:#x}: {exc}") from exc
        require(
            frames[addr] < LIMIT,
            f"{fn.name} frame is {frames[addr]} bytes (limit < {LIMIT})",
        )
        direct = {int(b.split()[0], 16) for b in branches if b.startswith("0x")}
        if addr in graph:
            # Restrict multi-backend dispatch to the actual binaural branch.
            require(graph[addr] <= direct, f"missing required call from {fn.name}")
            continue
        children = set()
        for target in direct:
            require(target in symbols, f"unresolved branch {target:#x} in {fn.name}")
            name = symbols[target].name
            require("sort_unstable" not in name, f"unbounded sort in {fn.name}")
            if first_party(name):
                children.add(target)
        for operand in branches:
            if operand.startswith("0x"):
                continue
            # The only production MeasuredRoom is Croksor's four-way Matrix.
            slot = re.fullmatch(r"\*(0x18|0x20|0x28)\(%\w+\)", operand)
            # RealFft512 dispatches dyn rustfft::Fft<f32>::process_with_scratch
            # (vtable offset 0x38) directly or via a loaded register.
            fft_call = re.fullmatch(r"\*(?:0x38\(%\w+\)|%\w+)", operand)
            if fn.name.startswith(ENGINE) and slot:
                method = {"0x18": "reset", "0x20": "tail_frames", "0x28": "process"}[
                    slot[1]
                ]
                children.add(named(MATRIX + method))
            elif fn.name in CONVOLVE_FFT_OWNERS and fft_call:
                fft += 1
            else:
                raise ValueError(f"unresolved indirect branch {operand} in {fn.name}")
        graph[addr] = children
        pending.extend(children)

    ingests = [
        i
        for i in symbols
        if symbols[i].name.startswith(DECODE) and STAGE in symbols[i].name
    ]
    if not ingests:
        # The product's aoip-output build can inline the whole decoder into
        # Stage. Require its compact, telemetry and sample-access call sites
        # plus a direct renderer edge in that same measured frame.
        helpers = {symbols[i].name for i in graph[stage]}
        require(
            DECODE_HELPERS <= helpers and render in graph[stage],
            "missing binaural SceneIngest path",
        )
        print("SceneIngest::decode_sources inlined into Stage::process")
    for i in ingests:
        require(
            i in frames
            and (render in graph[i] or any(render in graph[n] for n in graph[i])),
            "missing SceneIngest -> process_block edge",
        )
    for key in (
        ENGINE + "update",
        ENGINE + "route",
        MIX,
        COMMIT,
        VOICE,
        MATRIX + "process",
        CONVOLVE,
    ):
        require(
            any(symbols[i].name == key for i in frames), f"missing hot path to {key}"
        )
    require(
        fft in (2, 4),
        f"expected two or four external RustFFT calls, found {fft}",
    )
    total, path = longest_path(graph, frames, shim)
    print(
        f"Measured {len(frames)} compiled functions. Frames include return addresses."
    )
    for i in sorted(frames):
        print(f"  {frames[i]:5} B  {symbols[i].name}")
    render_total, _ = longest_path(graph, frames, render)
    print(f"process_block with callees {render_total} B")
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
        "writer, external runtime, OS and FFT frames."
    )
    require(total < LIMIT, "combined render-worker stack exceeds the budget")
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
    print(f"Analysing {dll} SHA-256 {hashlib.sha256(dll.read_bytes()).hexdigest()}")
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
    check(symbols, records)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"Binaural stack check failed: {error}")
