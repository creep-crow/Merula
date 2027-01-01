"""Portable negative controls for the Windows release stack gate."""

import contextlib
import importlib.util
import io
import struct
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "binaural_stack", Path(__file__).with_name("Check-BinauralStack.py")
)
stack = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stack)


def record(start, length, size, codes=None):
    op = "ALLOC_SMALL" if size <= 128 else "ALLOC_LARGE"
    n = 1 if size <= 128 else 2
    return f"""  RuntimeFunction {{
    StartAddress: ({start:#x})
    EndAddress: ({start + length:#x})
    UnwindInfo {{
      Version: 1
      PrologSize: 7
      UnwindCodeCount: {n}
      UnwindCodes [
        {codes or f"0x07: {op} size={size}"}
      ]
    }}
  }}"""


def fixture(
    *,
    inline=False,
    inline_rotation=False,
    stage_size=40,
    frame_sizes=None,
    inline_decode=False,
    transforms=None,
    copy_size=None,
    convolve_calls=None,
    outlined_brir=False,
    brir_helpers=None,
    brir_decoy=False,
    handoff_forward=None,
    handoff_inverse=None,
    outlined_reject=False,
    outlined_winding=False,
    outlined_turn=False,
    outlined_endpoints=False,
    phase2=False,
    outlined_room=False,
    outlined_poll=False,
    inline_tiers=False,
    inline_early_read=False,
    tier_hops=(64, 512, 4096),
    validated_brir=False,
    precomputed_update=False,
):
    # A tiny Windows x64 call graph with two mutually exclusive dispatches.
    # No Windows binaries or build tools are needed by Linux CI.
    worker = stack.PIPELINE + "{closure#3}"
    args = f"<{worker}, nsp_croksor::packet::Stats>"
    methods = [
        (f"<spawn_unchecked{args}>::call_once::{{shim:vtable#0}}", [1]),
        (
            f"std::sys::backtrace::__rust_begin_short_backtrace::{args}",
            [2, 4 if inline else 3],
        ),
        (stack.BACKEND + "process_into", [4]),
        ("unrelated" if inline else stack.BACKEND + "process_unified", [4]),
        (stack.STAGE, [7, 6, 14, 15, 16] if inline_decode else [5, 6]),
        (
            "unused"
            if inline_decode
            else stack.DECODE + f"<{stack.STAGE}::{{closure#0}}>",
            [7],
        ),
        (
            stack.ENGINE + ("update_precomputed" if precomputed_update else "update"),
            [10] if brir_decoy else [],
        ),
        (stack.ENGINE + "process_block", [8, "*0x28(%r9)", 11, 12, 17, 22, 48]),
        (stack.ENGINE + "route", [23]),
        (stack.MATRIX + "process", [10]),
        (
            stack.CONVOLVE,
            convolve_calls if convolve_calls is not None else ["*%rdi", "*%r10"],
        ),
        (stack.MIX, []),
        (stack.COMMIT, [31]),
        (stack.VOICE, []),
        ("<nsp_croksor::compact_storage::CompactStorage>::reconcile_objects", []),
        ("<nsp_croksor::packet::UnifiedTapIds>::assign", []),
        ("<nsp_croksor::packet::scene_ingest::SceneIngest>::block", []),
        (
            stack.HOA + "finish_add",
            [18, 28, 41, 42] if inline_rotation else [18, 28, 25],
        ),
        (
            stack.FIR,
            [43, 49, (64, 33), (33, 64), (33, 64)]
            if transforms is None
            else [43, 49, *transforms],
        ),
        (stack.HOA + "add::<nsp_binaural::hoa_bus::Cues>", [27, 28, 45]),
        (stack.FORWARD, ["*0x40(%r11)"]),
        (stack.INVERSE, ["*0x40(%rdi)"]),
        (stack.HOA + "begin", []),
        ("<nsp_binaural::routing::Routes>::render", [13, 19, 24, 26, 29, 31]),
        ("<nsp_binaural::dvf::Dvf>::process", []),
        ("<nsp_binaural::rotation::Rotation>::process", [41, 42]),
        ("<nsp_binaural::sofa::Profile>::kernel_into", [32, 33]),
        ("<nsp_binaural::correction::Correction>::interpolate", []),
        ("<nsp_binaural::hoa_bus::HoaBus>::flush", [44]),
        ("<nsp_binaural::glide::Glide>::render", [34, 35, 40]),
        ("<nsp_binaural::glide::Glide>::drain (.llvm.12345)", []),
        ("<nsp_binaural::routing::Foreground>::retire", [30]),
        ("<nsp_binaural::sofa::Profile>::residual", []),
        ("<nsp_binaural::mesh::Mesh>::weights (.llvm.56789)", []),
        ("<nsp_binaural::glide::Glide>::rebuild", [27, 32, 33, 36, 46, 24]),
        ("<nsp_binaural::glide::Ear>::knot", [74, 62, 75, 85, 62, 86, 88, 87]),
        ("<nsp_binaural::glide::Ear>::start", [37, 37, 37, 51, 61, 79, 81, 83, 83]),
        (
            "<nsp_binaural::glide::design::Design>::forward",
            [(768, 385)] if handoff_forward is None else handoff_forward,
        ),
        (
            "<nsp_binaural::glide::design::Design>::inverse",
            [(385, 768)] if handoff_inverse is None else handoff_inverse,
        ),
        ("<nsp_binaural::glide::design::Design>::project", [55, 56, 57, 58, 59]),
        ("<nsp_binaural::glide::Glide>::fft_run", [37, 38]),
        ("nsp_binaural::rotation::prepare", []),
        ("nsp_binaural::rotation::multiply", []),
        ("nsp_binaural::hoa_fir::add_bilateral", []),
        ("<nsp_binaural::hoa_bus::Motion<25>>::mix_bilateral", []),
        (stack.SHARED + "interpolate_pair", [47, 66]),
        (stack.SHARED + "interpolate", [47, 65]),
        (stack.SHARED + "correct_shadow", []),
        (stack.HOA + "add_native", []),
        ("nsp_binaural::hoa_fir::add_shared", []),
        ("<nsp_binaural::glide::Ear>::prototype", [38, 39]),
        ("<nsp_binaural::glide::guard::Guard>::start", [53]),
        ("<nsp_binaural::glide::guard::Guard>::lift", [53, 54, 63, 77, 78, 54]),
        ("<nsp_binaural::glide::guard::Wave>::pressure", []),
        ("<nsp_binaural::glide::design::Design>::reject", [57, 58, 59]),
        ("<nsp_binaural::glide::design::Basis>::apply_diagonal", [57, 58, 59]),
        ("<nsp_binaural::glide::design::Boundary>::solve", [60]),
        ("<nsp_binaural::glide::design::Basis>::analyze", []),
        ("<nsp_binaural::glide::design::Basis>::accumulate", []),
        ("<nsp_binaural::glide::design::Basis>::polish", []),
        ("<nsp_binaural::glide::design::Boundary>::dot", []),
        ("nsp_binaural::glide::winding::resolve (.llvm.7522904777962960629)", []),
        ("nsp_binaural::glide::terminal::match_slope", [54, 84]),
        ("<nsp_binaural::glide::design::Design>::limit_guard", [64, 59]),
        ("<nsp_binaural::glide::design::GuardBand>::apply", [57, 58]),
        (stack.SHARED + "mix_phase::<1>", []),
        (stack.SHARED + "mix_phase::<2>", []),
    ]
    # Emulate six direct Win64 AVX2 specializations. The helper name
    # carries the closure owner. Compilation may change a closure number.
    methods[13][1].append(len(methods))
    methods.append((stack.DIRECT_KERNEL, []))
    for parent, owner in [
        (67, stack.DIRECT_KERNEL),
        (29, stack.GLIDE + "add"),
        (44, stack.BILATERAL_MIX),
        (28, "<nsp_binaural::hoa_bus::Motion<15>>::mix"),
        (28, "<nsp_binaural::hoa_bus::Motion<25>>::mix"),
        (28, "<nsp_binaural::hoa_bus::Motion<32>>::mix"),
    ]:
        methods[parent][1].append(len(methods))
        methods.append((stack.VECTOR + owner + "::{closure#2}> (.llvm.789)", []))
    methods.extend(
        [
            (stack.EAR + "shape", [50, 52]),
            (stack.SETTLE + "settle", [74, 76, 54, 82, 84]),
            (stack.SETTLE + "fit", []),
            (stack.GUARD + "refine", [53]),
            (stack.GUARD + "settle_endpoint", [53]),
            (stack.DIRECT + "detect", [82]),
            (stack.DIRECT + "outer", []),  # Obsolete single-point detector.
            (stack.TERMINAL_PATH + "identify", [82]),
            (stack.SETTLE + "refine_direction (.llvm.123456)", []),
            (stack.TERMINAL_PATH + "remember_bus_minimum", []),
            (stack.TERMINAL_PATH + "strongest", []),
            (stack.SETTLE + "depart", [82, 76, 54]),
            (stack.SETTLE + "bus", [74, 76, 54]),
            (stack.BALANCE, []),
            (stack.CROSSOVER + "settle", [74, 74, 54, 89, 54]),
            (stack.CROSSOVER + "solve", []),
        ]
    )

    def outline(wrapper, child, *parents):
        for parent in parents:
            calls = methods[parent][1]
            calls[calls.index(child)] = len(methods)
        methods.append((wrapper, [child]))

    winding_parent = 36
    if outlined_turn:
        winding_parent = len(methods)
        outline(stack.TURN, 61, 36)
        methods[36][1].append(winding_parent)
    if outlined_winding:
        outline(stack.WINDING + "extra_turns", 61, winding_parent)
    if outlined_reject:
        outline(stack.DESIGN + "reject_low", 54, 52, 52, 62, 75, 85, 86, 88, 88)
    if outlined_endpoints:
        outline(stack.SETTLE + "refine", 82, 75, 85)
        outline(stack.SETTLE + "outside", 82, 79)
        outline(stack.TERMINAL_PATH + "last_arrivals", 84, 75)
        outline(stack.TERMINAL_PATH + "bilateral_minimum", 83, 36)
    if outlined_brir:
        methods[9] = (stack.MATRIX + "process", [len(methods)])
        methods.append((stack.CONVOLVER + "process_stereo", [10]))
    if brir_helpers is not None:
        start = len(methods)
        methods[10] = (stack.CONVOLVE, [start, start + 1, start, start + 1])
        for op, calls in zip(
            ("forward", "inverse_second_half"), brir_helpers, strict=True
        ):
            methods.append((f"<nsp_croksor::convolution::RealFft512>::{op}", calls))
    if phase2:

        def add(name, *calls):
            methods.append((name, list(calls)))
            return len(methods) - 1

        def vector(owner):
            return add(stack.VECTOR + owner + "::{closure#1}>")

        # Both 480-frame and 120-frame entries share the original renderer.
        # Keep all P1 edges, including the legacy matrix callback.
        body = add(stack.RENDER_AT + " (.llvm.56789)", *methods[7][1])
        methods[7] = (stack.BLOCK, [body])
        timed = add(stack.TIMED, body)
        frame = add(stack.RENDER_FRAME, 7, timed)
        transition = add(stack.TRANSITION, frame, frame)
        retain = add(stack.RETAIN)
        poll = add(stack.POLL, retain)
        if outlined_poll:
            methods[5][1].append(poll)
        else:
            methods[4][1].append(poll if outlined_room else retain)
        caller = methods[4 if inline_decode else 5][1]
        caller[caller.index(7)] = transition
        emit = add(stack.EARLY + "emit", vector(stack.EARLY + "emit"))
        if outlined_room:
            emit = add(stack.ROOM + "reflect", emit)
        methods[8][1].append(emit)
        if inline_early_read:
            room_add = add(stack.ROOM + "add")
        else:
            read = add(stack.EARLY + "read")
            if outlined_room:
                read = add("<nsp_binaural::room::Bank>::sample", read)
            room_add = add(stack.ROOM + "add", read)
        methods[body][1].extend([add(stack.POSE_SAMPLE), room_add])

        # Model the three overlap-save tiers and the direct FIR closure.
        # Keep the shapes independent of the checked tool's layout table.
        owner = stack.SLICE_VECTOR if inline_tiers else stack.PLANAR_VECTOR
        calls = [vector(owner)]
        for hop in tier_hops:
            tier = f"<nsp_binaural::nupols::Tier<{hop}>>::"
            forward = add(tier + "forward", (2 * hop, hop + 1))
            inverse = add(tier + "inverse", (hop + 1, 2 * hop))
            step = add(
                tier + ("add" if inline_tiers else "execute"),
                forward,
                vector(tier + "execute"),
                inverse,
            )
            if outlined_room and not inline_tiers:
                step = add(tier + "add", step)
            calls.append(step)
        render = add(
            (stack.NUPOLS_PLANAR_FUSED if validated_brir else stack.NUPOLS_PLANAR)
            if inline_tiers
            else stack.NUPOLS_RENDER,
            *calls,
        )
        if outlined_room and not inline_tiers:
            render = add(
                stack.NUPOLS_PLANAR_FUSED if validated_brir else stack.NUPOLS_PLANAR,
                render,
            )
        methods[body][1].append(
            add(
                stack.BRIR_VALIDATED_RENDER if validated_brir else stack.BRIR_RENDER,
                render,
            )
        )
    if copy_size is not None:
        methods.append((stack.INVERSE, ["*0x40(%rcx)"]))
    assembly = []
    unwind = ["Format: COFF-x86-64"]
    section = 0x180009000
    data = bytearray(16 + (200 if inline_rotation else 0))
    for i, (name, callees) in enumerate(methods):
        start = pc = 0x180001000 + 256 * i
        assembly.append(f"{start:016x} <{name}>:")
        size = stage_size if name == stack.STAGE else 40
        if frame_sizes:
            size = frame_sizes.get(name, size)
        if copy_size is not None and i == len(methods) - 1:
            size = copy_size
        immediate = size.to_bytes(4, "little").hex(" ")
        instructions = [(f"48 81 ec {immediate}", "subq", f"${size:#x}, %rsp")]
        for callee in callees:
            if isinstance(callee, int):
                target = 0x180001000 + 256 * callee
                instructions.append(("e8 00 00 00 00", "callq", hex(target)))
            elif isinstance(callee, tuple):
                n, bins = callee
                instructions.extend(
                    [
                        (
                            f"48 c7 44 24 28 {bins.to_bytes(4, 'little').hex(' ')}",
                            "movq",
                            f"${bins:#x}, 0x28(%rsp)",
                        ),
                        (
                            f"41 b9 {n.to_bytes(4, 'little').hex(' ')}",
                            "movl",
                            f"${n:#x}, %r9d",
                        ),
                        ("41 ff 52 20", "callq", "*0x20(%r10)"),
                    ]
                )
            else:
                if name in stack.CONVOLVE_FFT_OWNERS:
                    if callee.startswith("*%"):
                        instructions.append(
                            ("48 8b 78 38", "movq", f"0x38(%rax), {callee[1:]}")
                        )
                    instructions.append(("41 b8 00 01 00 00", "movl", "$0x100, %r8d"))
                instructions.append(("ff d7", "callq", callee))
        if i == 44 or (i == 17 and inline_rotation):
            # A separate 4-entry batch switch and, when inlined, the
            # 50-entry rotation table both live in read-only memory.
            batch = i == 44
            count = 4 if batch else 50
            offset = 0 if batch else 16
            if batch:
                instructions.append(("48 ff c8", "decq", "%rax"))
            address = start + sum(len(bytes.fromhex(raw)) for raw, *_ in instructions)
            table = section + offset
            displacement = table - (address + 4 + 2 + 7)
            for j in range(count):
                target = address + 22 + (j if batch else 0)
                struct.pack_into("<i", data, offset + 4 * j, target - table)
            instructions.extend(
                [
                    (f"48 83 f8 {count - 1:02x}", "cmpq", f"${count - 1:#x}, %rax"),
                    ("77 14", "ja", hex(address + 26)),
                    (
                        f"48 8d 0d {displacement.to_bytes(4, 'little').hex(' ')}",
                        "leaq",
                        f"{displacement:#x}(%rip), %rcx",
                    ),
                    ("48 63 04 81", "movslq", "(%rcx,%rax,4), %rax"),
                    ("48 01 c8", "addq", "%rcx, %rax"),
                    ("ff e0", "jmpq", "*%rax"),
                    *[("90", "nop", "")] * 4,
                ]
            )
        instructions.extend(
            [
                (f"48 81 c4 {immediate}", "addq", f"${size:#x}, %rsp"),
                ("c3", "retq", ""),
            ]
        )
        for raw, op, arg in instructions:
            assembly.append(f"{pc:x}: {raw}\t{op}\t{arg}")
            pc += len(bytes.fromhex(raw))
        unwind.append(record(start, pc - start, size))
    args = stack.disassembly(assembly), stack.unwind_records("\n".join(unwind))
    return (*args, (section, bytes(data)))


class BinauralStackTests(unittest.TestCase):
    def run_gate(self, symbols, records, rdata=None):
        with contextlib.redirect_stdout(io.StringIO()):
            return stack.check(symbols, records, rdata)

    @staticmethod
    def add_writer_chain(
        symbols, records, *, writer_size=32, processor_size=32, banned_name=None
    ):
        """Add a synthetic output-pool writer graph to a fixture."""
        start = 0x180020000

        def add_function(address, name, size, target=None):
            if size <= 0x7F:
                sub = f"48 83 ec {size:02x}"
                sub_len = 4
            else:
                raw = size.to_bytes(4, "little").hex(" ")
                sub = f"48 81 ec {raw}"
                sub_len = 7
            lines = [f"{address:x}: {sub}\tsubq\t$0x{size:x}, %rsp"]
            cursor = address + sub_len
            if target is not None:
                lines.append(f"{cursor:x}: e8 00 00 00 00\tcallq\t{target:#x}")
                cursor += 5
            lines.extend(
                [
                    f"{cursor:x}: 48 83 c4 {size:02x}\taddq\t$0x{size:x}, %rsp",
                    f"{cursor + 4:x}: c3\tretq\t",
                ]
            )
            end = cursor + 5
            symbols[address] = stack.Function(name, lines)
            records[address] = record(address, end - address, size)

        processor = start + 0x100
        add_function(
            processor,
            "<nsp_croksor::dsp::output_processing::Processor>::process",
            processor_size,
        )
        add_function(
            start,
            "<nsp_croksor::packet::output_pool::Sink>::process",
            writer_size,
            processor,
        )
        if banned_name is not None:
            banned = start + 0x200
            add_function(banned, f"kernel32::{banned_name}", 32)
            symbols[start].lines[1] = (
                symbols[start].lines[1].replace(f"{processor:#x}", f"{banned:#x}")
            )
        return symbols, records

    def test_counts_nested_calls_and_callback_without_summing_sibling_frames(self):
        for inline in (False, True):
            with self.subTest(inline=inline):
                # Shim, worker, backend, stage, decode, process, route, router,
                # Glide render, knot, settle, shape, prototype, project,
                # boundary solve, dot.
                self.assertEqual(self.run_gate(*fixture(inline=inline)), 16 * 48)

    def test_old_dll_cannot_supply_phase2_evidence(self):
        with self.assertRaisesRegex(ValueError, "missing Phase 2"):
            stack.check(*fixture(), require_phase2=True)
        # One remaining marker in a partially linked DLL must not make
        # automatic detection fall back to the legacy graph either.
        symbols, records, rdata = fixture()
        symbols[0x18000FF00] = stack.Function(stack.TIMED)
        with self.assertRaisesRegex(ValueError, "missing SceneIngest"):
            self.run_gate(symbols, records, rdata)

    def test_two_profile_renders_are_siblings_and_include_both_timed_entries(self):
        for inline in (False, True):
            for outlined in (False, True):
                with self.subTest(inline=inline, outlined=outlined):
                    # Transition, per-engine dispatch and the common
                    # renderer add three frames to the P1 graph.
                    self.assertEqual(
                        self.run_gate(
                            *fixture(
                                phase2=True,
                                inline_decode=inline,
                                outlined_room=outlined,
                            )
                        ),
                        (19 - int(inline)) * 48,
                    )

    def test_outlined_decode_retain_edge_cannot_be_borrowed_by_decoy(self):
        symbols, records, rdata = fixture(
            phase2=True,
            inline_decode=False,
            outlined_poll=True,
        )
        self.assertEqual(self.run_gate(symbols, records, rdata), 19 * 48)

        symbols, records, rdata = fixture(
            phase2=True,
            inline_decode=False,
            outlined_poll=True,
            brir_decoy=True,
        )
        by_name = {stack.logical_name(fn.name): i for i, fn in symbols.items()}
        decode = symbols[by_name[stack.DECODE + f"<{stack.STAGE}::{{closure#0}}>"]]
        poll = by_name[stack.POLL]
        update = by_name[stack.ENGINE + "update"]
        matrix = by_name[stack.MATRIX + "process"]
        poll_edge = hex(poll)
        update_edge = hex(update)
        matrix_edge = hex(matrix)
        decode.lines = [line.replace(poll_edge, update_edge) for line in decode.lines]
        decoy = symbols[update]
        decoy.lines = [line.replace(matrix_edge, poll_edge) for line in decoy.lines]
        with self.assertRaisesRegex(ValueError, "missing call from .*retain_active"):
            self.run_gate(symbols, records, rdata)

    def test_process_with_handoff_decode_and_outlined_closure_symbols(self):
        symbols, records, rdata = fixture(
            phase2=True,
            inline_decode=False,
            outlined_poll=True,
        )
        by_name = {stack.logical_name(fn.name): i for i, fn in symbols.items()}
        decode_addr = by_name[stack.DECODE + f"<{stack.STAGE}::{{closure#0}}>"]
        no_handoff_closure = (
            f"{stack.STAGE_PROCESS_HANDOFF}<{stack.STAGE_NO_HANDOFF}>::{{closure#0}}"
        )
        symbols[decode_addr].name = f"{stack.DECODE}<{no_handoff_closure}>"

        def add_synthetic(addr, name, callees, size=40):
            immediate = size.to_bytes(4, "little").hex(" ")
            insns = [(f"48 81 ec {immediate}", "subq", f"${size:#x}, %rsp")]
            for target in callees:
                insns.append(("e8 00 00 00 00", "callq", hex(target)))
            insns.extend(
                [
                    (f"48 81 c4 {immediate}", "addq", f"${size:#x}, %rsp"),
                    ("c3", "retq", ""),
                ]
            )
            asm = [f"{addr:016x} <{name}>:"]
            pc = addr
            for raw, op, arg in insns:
                asm.append(f"{pc:x}: {raw}\t{op}\t{arg}")
                pc += len(bytes.fromhex(raw))
            parsed_symbols = stack.disassembly(asm)
            parsed_records = stack.unwind_records(
                "Format: COFF-x86-64\n" + record(addr, pc - addr, size)
            )
            symbols.update(parsed_symbols)
            records.update(parsed_records)

        # Add an unreachable sibling decode_sources for render_jit_subblocks's
        # FnSubblockHandoff specialization; Stage::process must not treat it as
        # a missing Stage::process ingest path.
        jit_addr = max(symbols) + 0x100
        add_synthetic(
            jit_addr,
            (
                f"{stack.DECODE}<{stack.STAGE_PROCESS_HANDOFF}"
                "<nsp_croksor::packet::binaural::FnSubblockHandoff<"
                "nsp_croksor::packet::render_binaural_jit_block::{closure#0}"
                ">>::{closure#0}>"
            ),
            [],
        )
        self.assertEqual(self.run_gate(symbols, records, rdata), 19 * 48)

        # Outlining the process_with_handoff<NoSubblockHandoff> render closure
        # under decode_sources must also be accepted and counted in the stack.
        transition_addr = by_name[stack.TRANSITION]
        poll_addr = by_name[stack.POLL]
        closure_addr = jit_addr + 0x100
        add_synthetic(
            closure_addr,
            f"{stack.STAGE_PROCESS_HANDOFF}::<{stack.STAGE_NO_HANDOFF}>::{{closure#0}}",
            [poll_addr, transition_addr],
        )
        add_synthetic(
            decode_addr,
            symbols[decode_addr].name,
            [closure_addr],
        )
        self.assertEqual(self.run_gate(symbols, records, rdata), 20 * 48)

        # A FnSubblockHandoff closure cannot satisfy Stage::process's edge.
        symbols[closure_addr].name = (
            f"{stack.STAGE_PROCESS_HANDOFF}::"
            "<nsp_croksor::packet::binaural::FnSubblockHandoff<()>>::{closure#0}"
        )
        with self.assertRaisesRegex(
            ValueError, "missing SceneIngest -> Transition::render edge"
        ):
            self.run_gate(symbols, records, rdata)

    def test_phase2_timing_room_and_all_tiers_obey_the_same_combined_limit(self):
        for name, depth in (
            (stack.RETAIN, 5),
            (stack.TRANSITION, 19),
            (stack.TIMED, 19),
            (stack.POSE_SAMPLE, 10),
            (stack.EARLY + "emit", 12),
            (stack.BRIR_RENDER, 14),
            *(
                (tier + op, 14)
                for tier in stack.TIERS.values()
                for op in ("forward", "inverse")
            ),
        ):
            with self.subTest(name=name):
                size = 16384 - (depth - 1) * 48 - 8
                self.assertEqual(
                    self.run_gate(*fixture(phase2=True, frame_sizes={name: size - 16})),
                    16368,
                )
                with self.assertRaisesRegex(ValueError, "combined"):
                    self.run_gate(*fixture(phase2=True, frame_sizes={name: size}))

    def test_profile_handoff_pose_and_room_cannot_use_decoy_edges(self):
        for caller, callee in (
            (stack.STAGE, stack.RETAIN),
            (stack.TRANSITION, stack.RENDER_FRAME),
            (stack.RENDER_FRAME, stack.BLOCK),
            (stack.RENDER_FRAME, stack.TIMED),
            (stack.TIMED, stack.RENDER_AT),
            (stack.BLOCK, stack.RENDER_AT),
            (stack.RENDER_AT, stack.POSE_SAMPLE),
            (stack.RENDER_AT, stack.BRIR_RENDER),
            (stack.RENDER_AT, stack.ROOM + "add"),
            (stack.ENGINE + "route", stack.EARLY + "emit"),
            (stack.ROOM + "add", stack.EARLY + "read"),
            (stack.BRIR_RENDER, stack.NUPOLS_RENDER),
            *((stack.NUPOLS_RENDER, tier + "execute") for tier in stack.TIERS.values()),
            *(
                (tier + "execute", tier + op)
                for tier in stack.TIERS.values()
                for op in ("forward", "inverse")
            ),
        ):
            with self.subTest(caller=caller, callee=callee):
                symbols, records, rdata = fixture(phase2=True)
                by_name = {stack.logical_name(fn.name): i for i, fn in symbols.items()}
                source = symbols[by_name[caller]]
                edge = hex(by_name[callee])
                # Preserve the original symbol and the other call from
                # Transition::render. Remove only this individual call.
                location = next(
                    i for i, line in enumerate(source.lines) if edge in line
                )
                source.lines[location] = source.lines[location].replace(
                    edge, "0x180001d00"
                )
                with self.assertRaisesRegex(
                    ValueError, "missing call|missing hot path"
                ):
                    self.run_gate(symbols, records, rdata)

    def test_phase2_cannot_borrow_a_vector_or_fft_dispatch_from_another_tier(self):
        for tier in stack.TIERS.values():
            for op in ("forward", "inverse", "execute"):
                with self.subTest(tier=tier, op=op):
                    symbols, records, rdata = fixture(phase2=True)
                    if op == "execute":
                        owner = stack.VECTOR + tier + "execute::{closure#1}>"
                        node = next(fn for fn in symbols.values() if fn.name == owner)
                        node.name = owner.replace(tier, stack.EARLY)
                        expected = "unexpected vector caller"
                    else:
                        node = next(
                            fn for fn in symbols.values() if fn.name == tier + op
                        )
                        node.lines = [
                            line.replace("*0x20(%r10)", "*0x28(%r10)")
                            for line in node.lines
                        ]
                        expected = "indirect branch"
                    with self.assertRaisesRegex(ValueError, expected):
                        self.run_gate(symbols, records, rdata)

    def test_inlined_tiers_must_reach_their_own_transforms(self):
        symbols, records, rdata = fixture(phase2=True, inline_tiers=True)
        self.assertEqual(self.run_gate(symbols, records, rdata), 19 * 48)
        by_name = {fn.name: i for i, fn in symbols.items()}
        # Preserve both helper names and all call counts. Swap only the
        # forward transform targets of two different inlined tiers.
        for hop, other in ((64, 4096), (4096, 64)):
            tier = stack.TIERS[hop]
            fn = symbols[by_name[tier + "add"]]
            before = hex(by_name[tier + "forward"])
            after = hex(by_name[stack.TIERS[other] + "forward"])
            fn.lines = [line.replace(before, after) for line in fn.lines]
        with self.assertRaisesRegex(ValueError, "missing call .*forward"):
            self.run_gate(symbols, records, rdata)

    def test_outlined_winding_closure_keeps_both_directions_and_solver(self):
        for wrapper in (True, False):
            with self.subTest(wrapper=wrapper):
                symbols, records, rdata = fixture(
                    phase2=True, outlined_turn=True, outlined_winding=wrapper
                )
                self.assertEqual(self.run_gate(symbols, records, rdata), 19 * 48)
                turn = next(i for i, fn in symbols.items() if fn.name == stack.TURN)
                caller = symbols[0x180001000 + 36 * 256]
                for i, line in enumerate(caller.lines):
                    if hex(turn) in line:
                        caller.lines[i] = line.replace(hex(turn), "0x180001d00")
                        with self.assertRaisesRegex(
                            ValueError, "unwrap both directions"
                        ):
                            self.run_gate(symbols, records, rdata)
                        caller.lines[i] = line
                closure = symbols[turn]
                closure.lines[1] = (
                    closure.lines[1].partition("callq")[0] + "callq\t0x180001d00"
                )
                with self.assertRaisesRegex(ValueError, "missing call .*resolve"):
                    self.run_gate(symbols, records, rdata)

    def test_no_unwind_vector_thunk_checks_branch_bytes_and_the_real_closure(self):
        for owner in (stack.EARLY + "emit", stack.TIERS[512] + "execute"):
            with self.subTest(owner=owner):
                symbols, records, rdata = fixture(phase2=True, inline_tiers=True)
                closure = owner + "::{closure#1}"
                source = next(
                    i
                    for i, fn in symbols.items()
                    if fn.name == stack.VECTOR + closure + ">"
                )
                del records[source]
                target = 0x18000F000
                rel32 = struct.pack("<i", target - source - 5).hex(" ")
                jump = f"{source:x}: e9 {rel32}\tjmp\t{target:#x}"
                padding = f"{source + 5:x}: cc\tint3"
                fn = symbols[source]
                fn.lines = [jump, padding]
                symbols[target] = stack.Function(closure, [f"{target:x}: c3\tretq"])
                self.assertEqual(self.run_gate(symbols, records, rdata), 19 * 48)
                for changed in (
                    [jump.replace("e9 ", "e8 "), padding],
                    [jump.replace(rel32, "00 00 00 00"), padding],
                    [f"{source:x}: e9 fb ff ff ff\tjmp\t{source:#x}", padding],
                    [f"{source:x}: e9 00 00 00 00\tjmp\t{source + 5:#x}", padding],
                    [jump, padding.replace("cc\tint3", "50\tpushq\t%rax")],
                ):
                    fn.lines = changed
                    with self.assertRaisesRegex(ValueError, "vector jump"):
                        self.run_gate(symbols, records, rdata)
                fn.lines = [jump, padding]
                symbols[target].name = closure.replace("#1", "#2")
                with self.assertRaisesRegex(ValueError, "vector closure jump"):
                    self.run_gate(symbols, records, rdata)
                symbols[target].name = closure
                # Even a 5-byte jump must carry the measured destination's
                # full stack cost. An oversized nested closure must fail.
                symbols[target].lines = [
                    f"{target:x}: 48 81 ec 00 3f 00 00\tsubq\t$0x3f00, %rsp",
                    f"{target + 7:x}: c3\tretq",
                ]
                records[target] = record(target, 8, 0x3F00)
                with self.assertRaisesRegex(ValueError, "combined"):
                    self.run_gate(symbols, records, rdata)

    def test_strict_combined_limit_counts_return_addresses(self):
        size = 16384 - 15 * 48 - 8
        self.assertEqual(self.run_gate(*fixture(stage_size=size - 16)), 16368)
        with self.assertRaisesRegex(ValueError, "combined"):
            self.run_gate(*fixture(stage_size=size))

    def test_fma_convolve_static8_accepts_voice_and_same_closure_adapter(self):
        closure = "nsp_binaural::direct_path::convolve_static<8>::{closure#0}"
        fma = stack.VECTOR_PREFIXES[1] + closure + ">"
        avx2 = stack.VECTOR_PREFIXES[0] + closure + ">"
        direct_owner = stack.DIRECT_KERNEL
        names = {
            0: stack.VOICE,
            1: fma,
            2: direct_owner,
            3: stack.VECTOR + direct_owner + "::{closure#0}>",
            4: stack.GLIDE + "add",
            5: stack.VECTOR + stack.GLIDE + "add::{closure#0}>",
            6: stack.BILATERAL_MIX,
            7: stack.VECTOR + stack.BILATERAL_MIX + "::{closure#0}>",
        }
        graph = {0: {1}, 2: {3}, 4: {5}, 6: {7}}
        names[8] = "<nsp_binaural::direct_path::Voice>::add"
        names[9] = fma
        graph[8] = {9}
        for width in (15, 25, 32):
            owner = f"<nsp_binaural::hoa_bus::Motion<{width}>>::mix"
            caller = 10 + width
            target = caller + 1
            names[caller] = owner
            names[target] = stack.VECTOR + owner + "::{closure#0}>"
            graph[caller] = {target}
        stack.check_vector_paths(graph, names)
        self.assertTrue(stack.same_vector_closure(fma, closure))
        self.assertTrue(stack.same_vector_closure(fma, avx2))
        with self.assertRaisesRegex(ValueError, "frame is"):
            self.run_gate(*fixture(stage_size=16384))

    def test_same_vector_closure_normalizes_icf_folded_nupols_slice(self):
        caller = (
            stack.VECTOR_PREFIXES[1] + stack.NUPOLS + "render<&[f32]>::{closure#1}>"
        )
        target = stack.NUPOLS_RENDER + "::{closure#1}"
        self.assertTrue(stack.same_vector_closure(caller, target))
        self.assertFalse(
            stack.same_vector_closure(caller, stack.NUPOLS_RENDER + "::{closure#0}")
        )
        self.assertFalse(
            stack.same_vector_closure(
                caller, "<nsp_binaural::other::Owner>::render::{closure#1}"
            )
        )

    def test_outlined_profile_weights_require_mesh_lookup(self):
        wrappers = {}
        expected = {stack.WEIGHTS, stack.RESIDUAL}
        edges = {stack.PROFILE_WEIGHTS, stack.RESIDUAL}
        self.assertEqual(
            stack.expected_path_missing(stack.KERNEL, expected, edges, wrappers),
            set(),
        )
        self.assertEqual(
            stack.expected_path_missing(
                stack.GLIDE + "rebuild", expected, edges, wrappers
            ),
            set(),
        )
        names = {1: stack.PROFILE_WEIGHTS, 2: stack.RING_LOOKUP}
        stack.verify_profile_weights(1, names[1], {1: {2}}, names)
        names[2] = "unrelated"
        with self.assertRaisesRegex(ValueError, "missing mesh weights lookup"):
            stack.verify_profile_weights(1, names[1], {1: {2}}, names)

    def test_dual_schedule_summary_uses_partition_labels(self):
        self.assertEqual(
            stack.verified_schedule_label(True, True), "60/480/3840, 64/512/4096"
        )
        self.assertNotIn("480/3840/30720", stack.verified_schedule_label(True, True))

    def test_a_deep_notch_can_set_the_combined_stack_limit_on_either_route(self):
        # Force each formerly shorter path to be the longest one. Calls to
        # siblings (or to the same child twice) must not stack up together.
        for name, depth in (
            (stack.DIRECT + "detect", 13),
            (stack.TERMINAL_PATH + "identify", 13),
            (stack.SETTLE + "depart", 13),
            (stack.SETTLE + "bus", 16),
            (stack.CROSSOVER + "settle", 16),
            (stack.CROSSOVER + "solve", 12),
        ):
            with self.subTest(name=name):
                size = 16384 - (depth - 1) * 48 - 8
                self.assertEqual(
                    self.run_gate(*fixture(frame_sizes={name: size - 16})), 16368
                )
                with self.assertRaisesRegex(ValueError, "combined"):
                    self.run_gate(*fixture(frame_sizes={name: size}))

    def test_inline_decode_requires_compact_telemetry_and_sample_evidence(self):
        symbols, records, rdata = fixture(inline_decode=True)
        self.assertEqual(self.run_gate(symbols, records, rdata), 15 * 48)
        for i in (14, 15, 16):
            with self.subTest(helper=i):
                symbols, records, rdata = fixture(inline_decode=True)
                symbols[0x180001000 + 256 * i].name = "unrelated"
                with self.assertRaisesRegex(ValueError, "SceneIngest"):
                    self.run_gate(symbols, records, rdata)

    def test_missing_or_disconnected_markers_are_not_zero_frames(self):
        symbols, records, rdata = fixture()
        del symbols[0x180001700]
        with self.assertRaisesRegex(ValueError, "process_block"):
            self.run_gate(symbols, records, rdata)
        symbols, records, rdata = fixture()
        method = symbols[0x180001200]
        method.lines[1] = method.lines[1].replace("0x180001400", "0x180001600")
        with self.assertRaisesRegex(ValueError, "missing required call"):
            self.run_gate(symbols, records, rdata)

    def test_unknown_callback_and_cycles_fail_closed(self):
        symbols, records, rdata = fixture()
        renderer = symbols[0x180001700]
        renderer.lines[2] = renderer.lines[2].replace("*0x28(%r9)", "*%r9")
        with self.assertRaisesRegex(ValueError, "indirect branch"):
            self.run_gate(symbols, records, rdata)
        with self.assertRaisesRegex(ValueError, "recursive"):
            stack.longest_path({1: {2}, 2: {1}}, {1: 8, 2: 8}, 1)

    def test_convolver_fft_vtable_dispatch_and_unrelated_indirect_calls(self):
        for accepted in (
            ["*0x38(%r10)", "*0x38(%r9)"],
            ["*0x38(%r10)", "*%r10"],
            ["*0x38(%r10)", "*0x38(%r9)", "*0x38(%rax)", "*%rdi"],
        ):
            with self.subTest(accepted=accepted):
                self.assertEqual(
                    self.run_gate(*fixture(convolve_calls=accepted)), 16 * 48
                )
        for bad in ("*0x30(%r10)", "*0x40(%r10)", "*(%r10)", "*0x38(%r10,%rax,8)"):
            with self.subTest(rejected=bad):
                with self.assertRaisesRegex(ValueError, "indirect branch"):
                    self.run_gate(*fixture(convolve_calls=[bad, "*0x38(%r10)"]))
        for wrong_count in (
            ["*0x38(%r10)"],
            ["*0x38(%r10)", "*0x38(%r9)", "*0x38(%rax)"],
            ["*0x38(%r10)", "*0x38(%r9)", "*0x38(%rax)", "*0x38(%rcx)", "*0x38(%rdx)"],
        ):
            with self.subTest(wrong_count=len(wrong_count)):
                with self.assertRaisesRegex(
                    ValueError, "expected two or four external RustFFT"
                ):
                    self.run_gate(*fixture(convolve_calls=wrong_count))

    def test_brir_fft_rejects_foreign_register_slot_and_stale_size(self):
        for old, bad in [
            ("0x38(%rax), %rdi", "0x30(%rax), %rdi"),
            ("0x38(%rax), %rdi", "0x38(%rax), %r11"),
            ("$0x100, %r8d", "$0x80, %r8d"),
            ("$0x100, %r8d", "$0x100, %r9d"),
        ]:
            with self.subTest(replacement=bad):
                symbols, records, rdata = fixture()
                fn = symbols[0x180001000 + 10 * 256]
                fn.lines = [line.replace(old, bad) for line in fn.lines]
                with self.assertRaisesRegex(ValueError, "indirect branch"):
                    self.run_gate(symbols, records, rdata)

    def test_mimo_requires_the_shared_fft_block_on_the_measured_room_path(self):
        for outlined in (False, True):
            with self.subTest(outlined=outlined):
                symbols, records, rdata = fixture(
                    outlined_brir=outlined, brir_decoy=True
                )
                self.assertEqual(self.run_gate(symbols, records, rdata), 16 * 48)
                # A decoy call from another reachable function must not mask
                # a missing edge from the measured room into the shared block.
                caller = next(
                    fn
                    for fn in symbols.values()
                    if fn.name
                    == (
                        stack.CONVOLVER + "process_stereo"
                        if outlined
                        else stack.MATRIX + "process"
                    )
                )
                caller.lines[1] = caller.lines[1].replace("0x180001a00", "0x180001600")
                with self.assertRaisesRegex(
                    ValueError, "missing call .*advance_fft_block"
                ):
                    self.run_gate(symbols, records, rdata)
        symbols, records, rdata = fixture()
        symbols[
            0x180001A00
        ].name = "<nsp_croksor::convolution::ConvolverBank>::process_sample"
        with self.assertRaisesRegex(ValueError, "unresolved indirect branch"):
            self.run_gate(symbols, records, rdata)

    def test_mimo_wrappers_must_each_prove_one_256_point_rustfft_dispatch(self):
        valid = (["*0x38(%r10)"], ["*%rdi"])
        for outlined in (False, True):
            with self.subTest(outlined=outlined):
                self.assertEqual(
                    self.run_gate(*fixture(outlined_brir=outlined, brir_helpers=valid)),
                    16 * 48,
                )
        for bad in [
            ([], valid[1] * 2),
            (valid[0] * 2, []),
            (valid[0] * 2, valid[1] * 2),
            (["*0x40(%r10)"], valid[1]),
        ]:
            with self.subTest(bad=bad):
                with self.assertRaisesRegex(
                    ValueError, "unverified BRIR|indirect branch"
                ):
                    self.run_gate(*fixture(brir_helpers=bad))
        symbols, records, rdata = fixture(brir_helpers=valid)
        helper = next(
            fn for fn in symbols.values() if fn.name.endswith(">::inverse_second_half")
        )
        helper.lines = [
            line.replace("$0x100, %r8d", "$0x200, %r8d") for line in helper.lines
        ]
        with self.assertRaisesRegex(
            ValueError, "indirect branch .*inverse_second_half"
        ):
            self.run_gate(symbols, records, rdata)

    def test_loaded_brir_fft_must_survive_until_call(self):
        for target, alias in [("%rdi", "%edi"), ("%rax", "%ah"), ("%r10", "%r10d")]:
            with self.subTest(target=target, alias=alias):
                load = ("movq", f"0x38(%r9), {target}", 4)
                length = ("movl", "$0x100, %r8d", 12)
                call = f"*{target}"
                stack.verify_brir_fft(stack.Branch("callq", call, (load, length)))
                for op in [("incb", alias, 8), ("jmp", "0xa", 8)]:
                    with self.assertRaisesRegex(ValueError, "indirect branch"):
                        stack.verify_brir_fft(
                            stack.Branch("callq", call, (load, op, length))
                        )

    def test_realfft_requires_both_shapes_and_exact_call_counts(self):
        for transforms in [
            [],
            [(64, 33), (33, 64)],
            [(64, 33), (64, 33), (33, 64)],
            [(64, 33), (33, 64), (33, 64), (33, 64)],
            [(64, 32), (33, 64), (33, 64)],
        ]:
            with self.subTest(transforms=transforms):
                with self.assertRaisesRegex(ValueError, "realfft"):
                    self.run_gate(*fixture(transforms=transforms))

    def test_nupols_tiers_require_their_fixed_realfft_shapes(self):
        def transform(n, m):
            return stack.Branch(
                "callq",
                "*0x20(%r11)",
                (("movq", f"${m:#x}, 0x28(%rsp)", 1), ("movl", f"${n:#x}, %r9d", 2)),
            )

        for width in (64, 512, 4096):
            with self.subTest(width=width):
                tier = f"<nsp_binaural::nupols::Tier<{width}>>::"
                forward = transform(2 * width, width + 1)
                inverse = transform(width + 1, 2 * width)
                self.assertEqual(
                    stack.realfft_target(forward, tier + "forward"), stack.FORWARD
                )
                self.assertEqual(
                    stack.realfft_target(inverse, tier + "inverse"), stack.INVERSE
                )
                for wrong, owner in (
                    (forward, tier + "inverse"),
                    (inverse, tier + "forward"),
                    (transform(2 * width, width), tier + "forward"),
                    (transform(256, 129), "<nsp_binaural::nupols::Tier<128>>::forward"),
                ):
                    with self.assertRaisesRegex(ValueError, "realfft"):
                        stack.realfft_target(wrong, owner)

    def test_realfft_codegen_copies_use_the_largest_measured_frame(self):
        self.assertEqual(self.run_gate(*fixture(copy_size=200)), 14 * 48 + 208)
        with self.assertRaisesRegex(ValueError, "combined"):
            self.run_gate(*fixture(copy_size=16384 - 14 * 48 - 8))

    def test_realfft_slice_length_must_still_be_live_at_dispatch(self):
        setup = (("movl", "$0x40, %r9d", 8), ("movq", "$0x21, 0x28(%rsp)", 17))
        for write in (
            ("movq", "%rax, %r9", 20),
            ("movw", "%ax, %r9w", 20),
            ("decq", "%r9", 20),
            ("movb", "$0x4, 0x2a(%rsp)", 20),
            ("movups", "%xmm0, 0x20(%rsp)", 20),
            ("movq", "%rcx, 0x24(%rsp)", 20),
            ("movl", "$0x21, 0x28(%rsp)", 20),
            ("jmp", "0x40", 20),
        ):
            with self.subTest(write=write):
                transfer = stack.Branch("callq", "*0x20(%r11)", (*setup, write))
                with self.assertRaisesRegex(ValueError, "realfft"):
                    stack.realfft_target(transfer, stack.FIR)

    def test_feature_dispatch_must_be_reachable_from_the_right_kernel(self):
        for index in range(68, 74):
            with self.subTest(index=index):
                symbols, records, rdata = fixture()
                node = symbols[0x180001000 + 256 * index]
                self.assertTrue(node.lines)
                node.name = "missing"
                with self.assertRaisesRegex(
                    ValueError, "missing call to vector kernels"
                ):
                    self.run_gate(symbols, records, rdata)
        symbols, records, rdata = fixture()
        d = symbols[0x180001000 + 256 * 68]
        h = symbols[0x180001000 + 256 * 70]
        d.name, h.name = h.name, d.name
        with self.assertRaisesRegex(ValueError, "unexpected vector caller"):
            self.run_gate(symbols, records, rdata)
        d.name = "<nsp_vector::Dispatch as core::default::Default>::default"
        with self.assertRaisesRegex(ValueError, "unexpected vector"):
            self.run_gate(symbols, records, rdata)

    def test_hoa_call_path_cannot_be_replaced_by_an_unrelated_symbol(self):
        for i in (17, 18, 19, 22, 23, 24, 25, 26, 27, 28, 43, 44, 45, 46, 47, 48):
            with self.subTest(symbol=i):
                symbols, records, rdata = fixture()
                symbols[0x180001000 + i * 256].name = "unused"
                with self.assertRaisesRegex(ValueError, "missing call"):
                    self.run_gate(symbols, records, rdata)

    def test_inlined_rotation_needs_checked_table_and_both_helpers(self):
        self.assertEqual(self.run_gate(*fixture(inline_rotation=True)), 16 * 48)
        for i in (41, 42):
            for inline in (False, True):
                with self.subTest(helper=i, inline=inline):
                    symbols, records, *data = fixture(inline_rotation=inline)
                    symbols[0x180001000 + i * 256].name = "unused"
                    with self.assertRaisesRegex(ValueError, "missing"):
                        self.run_gate(symbols, records, *data)
        symbols, records, (base, table) = fixture(inline_rotation=True)
        for bad in (None, (base, table[:-4]), (base, table[:-4] + bytes(4))):
            with self.subTest(data=bad is not None):
                with self.assertRaisesRegex(ValueError, "unverified switch"):
                    self.run_gate(symbols, records, bad)
        finish = symbols[0x180001000 + 17 * 256]
        finish.lines = [
            line.replace("$0x31, %rax", "$0x3, %rax") for line in finish.lines
        ]
        with self.assertRaisesRegex(ValueError, "unverified switch"):
            self.run_gate(symbols, records, (base, table))

    def test_handoff_requires_render_and_retirement_paths(self):
        for source, target in [
            (12, 31),
            (23, 29),
            (23, 31),
            (29, 34),
            (29, 35),
            (29, 40),
            (31, 30),
            (34, 27),
            (34, 32),
            (34, 33),
            (34, 36),
            (35, 74),
            (35, 75),
            (74, 50),
            (75, 74),
            (75, 76),
            (50, 38),
            (50, 39),
            (36, 37),
            (40, 37),
            (40, 38),
            (45, 66),
            (46, 65),
        ]:
            with self.subTest(source=source, target=target):
                symbols, records, rdata = fixture()
                caller = symbols[0x180001000 + source * 256]
                edge = hex(0x180001000 + target * 256)
                caller.lines = [
                    line.replace(edge, "0x180001d00") for line in caller.lines
                ]
                with self.assertRaisesRegex(ValueError, "missing call"):
                    self.run_gate(symbols, records, rdata)

    def test_guard_requires_the_weak_band_and_both_projection_paths(self):
        # Preserve the functions themselves and any calls by sibling
        # branches. Only remove the one edge whose evidence is in question.
        for source, target in [
            (18, 49),
            (74, 52),
            (75, 54),
            (35, 62),
            (36, 51),
            (36, 61),
            (51, 53),
            (52, 53),
            (52, 54),
            (52, 63),
            (52, 77),
            (52, 78),
            (77, 53),
            (78, 53),
            (62, 54),
            (63, 59),
            (63, 64),
            (64, 57),
            (64, 58),
            (39, 55),
            (39, 56),
            (56, 60),
            *((s, t) for s in (39, 54, 55) for t in (57, 58, 59)),
        ]:
            with self.subTest(source=source, target=target):
                symbols, records, rdata = fixture()
                caller = symbols[0x180001000 + source * 256]
                edge = hex(0x180001000 + target * 256)
                self.assertTrue(any(edge in line for line in caller.lines))
                caller.lines = [
                    line.replace(edge, "0x180001d00") for line in caller.lines
                ]
                with self.assertRaisesRegex(ValueError, "missing call"):
                    self.run_gate(symbols, records, rdata)

    def test_outlined_handoff_helpers_must_reach_the_compiled_projection_and_phase_lift(
        self,
    ):
        for wrapper in (
            stack.DESIGN + "reject_low",
            stack.WINDING + "extra_turns",
            stack.SETTLE + "refine",
            stack.SETTLE + "outside",
            stack.TERMINAL_PATH + "last_arrivals",
            stack.TERMINAL_PATH + "bilateral_minimum",
        ):
            with self.subTest(wrapper=wrapper):
                symbols, records, rdata = fixture(
                    outlined_reject=True, outlined_winding=True, outlined_endpoints=True
                )
                self.assertEqual(self.run_gate(symbols, records, rdata), 16 * 48)
                caller = next(fn for fn in symbols.values() if fn.name == wrapper)
                caller.lines[1] = (
                    caller.lines[1].split("callq")[0] + "callq\t0x180001d00"
                )
                with self.assertRaisesRegex(ValueError, "missing call"):
                    self.run_gate(symbols, records, rdata)

    def test_each_endpoint_requires_its_own_detector_fit_and_projection(self):
        # Keep the other callers of shape, fit, refine_direction, strongest
        # and reject intact. They cannot cover a bypass in another direction.
        for source, target in [
            (36, 79),
            (36, 81),
            (36, 83),
            (79, 82),
            (81, 82),
            (35, 85),
            (35, 86),
            (35, 87),
            (35, 88),
            (88, 89),
            (62, 84),
            (75, 84),
            (75, 82),
            (85, 82),
            (86, 74),
            *((s, t) for s in (85, 86) for t in (76, 54)),
        ]:
            with self.subTest(source=source, target=target):
                symbols, records, rdata = fixture()
                caller = symbols[0x180001000 + source * 256]
                edge = hex(0x180001000 + target * 256)
                self.assertTrue(any(edge in line for line in caller.lines))
                caller.lines = [
                    line.replace(edge, "0x180001d00") for line in caller.lines
                ]
                with self.assertRaisesRegex(ValueError, "missing call"):
                    self.run_gate(symbols, records, rdata)

    def test_direct_detector_rejects_stale_or_wrong_directional_search(self):
        symbols, records, rdata = fixture(outlined_endpoints=True)
        by_name = {fn.name: i for i, fn in symbols.items()}
        caller = symbols[by_name[stack.DIRECT + "detect"]]
        # refine() calls the same solver but drops its directional result.
        for decoy in (stack.DIRECT + "outer", stack.SETTLE + "refine"):
            with self.subTest(decoy=decoy):
                caller.lines[1] = (
                    caller.lines[1].split("callq")[0] + f"callq\t{by_name[decoy]:#x}"
                )
                with self.assertRaisesRegex(
                    ValueError, "missing call .*detect.*refine_direction"
                ):
                    self.run_gate(symbols, records, rdata)

    def test_each_endpoint_retains_distinct_call_sites_even_for_shared_helpers(self):
        for source, target in (
            (36, 37),
            (36, 83),
            (35, 62),
            (52, 54),
            (88, 74),
            (88, 54),
        ):
            with self.subTest(source=source, target=target):
                symbols, records, rdata = fixture()
                caller = symbols[0x180001000 + source * 256]
                edge = hex(0x180001000 + target * 256)
                calls = [i for i, line in enumerate(caller.lines) if edge in line]
                self.assertGreaterEqual(len(calls), 2)
                for i in calls:
                    line = caller.lines[i]
                    caller.lines[i] = line.replace(edge, "0x180001d00")
                    with self.assertRaisesRegex(ValueError, "missing call"):
                        self.run_gate(symbols, records, rdata)
                    caller.lines[i] = line

    def test_bilateral_batch_switch_requires_four_distinct_local_targets(self):
        symbols, records, (base, table) = fixture()
        for bad in (
            None,
            (base, table[:-1]),
            (base, table[:12] + table[:4]),
            (base, table[:12] + bytes(4)),
        ):
            with self.subTest(bad=bad):
                with self.assertRaisesRegex(ValueError, "unverified switch"):
                    self.run_gate(symbols, records, bad)
        for old, new in [
            ("decq", "incq"),
            ("$0x3, %rax", "$0x4, %rax"),
            ("jmpq", "callq"),
            ("jmpq\t*%rax", "jmp\t0x180003c20"),
        ]:
            with self.subTest(old=old, new=new):
                symbols, records, rdata = fixture()
                caller = symbols[0x180001000 + 44 * 256]
                self.assertTrue(any(old in line for line in caller.lines))
                caller.lines = [line.replace(old, new) for line in caller.lines]
                with self.assertRaisesRegex(ValueError, "switch|indirect branch"):
                    self.run_gate(symbols, records, rdata)

    def test_single_and_radius_phase_accumulation_cannot_be_exchanged(self):
        symbols, records, rdata = fixture()
        a, b = (symbols[0x180001000 + i * 256] for i in (65, 66))
        a.name, b.name = b.name, a.name
        with self.assertRaisesRegex(ValueError, "missing call .*mix_phase"):
            self.run_gate(symbols, records, rdata)

    def test_bilateral_out_of_range_batch_cannot_jump_into_dispatch(self):
        symbols, records, (base, table) = fixture()
        caller = symbols[0x180001000 + 44 * 256]
        original = caller.lines.copy()
        guard = next(i for i, line in enumerate(original) if "\tja\t" in line)
        jump = next(i for i, line in enumerate(original) if "\tjmpq\t" in line)
        for i in range(guard, jump + 1):
            address = int(original[i].partition(":")[0], 16)
            with self.subTest(landing=hex(address)):
                caller.lines[guard] = (
                    original[guard].partition("\tja\t")[0] + f"\tja\t{address:#x}"
                )
                with self.assertRaisesRegex(ValueError, "unverified switch"):
                    self.run_gate(symbols, records, (base, table))
                caller.lines[guard] = original[guard]
                bad = struct.pack("<i", address - base) + table[4:]
                with self.assertRaisesRegex(ValueError, "unverified switch"):
                    self.run_gate(symbols, records, (base, bad))

    def test_pressure_guard_must_not_fall_back_to_growing_the_band_cache(self):
        for method in ("grow_one", "grow_amortized"):
            with self.subTest(method=method):
                symbols, records, rdata = fixture()
                symbols[
                    0x180001000 + 53 * 256
                ].name = f"<alloc::raw_vec::RawVec<nsp_binaural::glide::guard::Band>>::{method}"
                with self.assertRaisesRegex(ValueError, "dynamic band storage"):
                    self.run_gate(symbols, records, rdata)

    def test_handoff_and_hoa_transforms_cannot_be_exchanged_or_skipped(self):
        for wrong in [
            {"handoff_forward": []},
            {"handoff_inverse": [(385, 768)] * 2},
            {"handoff_forward": [(64, 33)]},
            {"handoff_inverse": [(33, 64)]},
            {"handoff_inverse": [(768, 385)]},
            {"handoff_forward": [(385, 768)]},
            {"handoff_forward": [(768, 384)]},
            {"transforms": [(768, 385), (33, 64), (33, 64)]},
        ]:
            with self.subTest(wrong=wrong):
                with self.assertRaisesRegex(ValueError, "realfft"):
                    self.run_gate(*fixture(**wrong))

    def test_unknown_fft_slots_and_indirect_jumps_are_rejected(self):
        for index, old, bad in [
            (7, "*0x28(%r9)", "*0x20(%r9)"),
            (18, "*0x20(%r10)", "*0x28(%r10)"),
            (18, "*0x20(%r10)", "*%r10"),
            (18, "callq", "jmpq"),
            (20, "*0x40(%r11)", "*0x48(%r11)"),
            (21, "callq", "jmpq"),
            (10, "callq", "jmpq"),
            (37, "*0x20(%r10)", "*0x38(%r10)"),
            (38, "*0x20(%r10)", "*%rax"),
        ]:
            with self.subTest(symbol=index, replacement=bad):
                symbols, records, rdata = fixture()
                fn = symbols[0x180001000 + 256 * index]
                fn.lines = [line.replace(old, bad) for line in fn.lines]
                with self.assertRaisesRegex(ValueError, "indirect branch"):
                    self.run_gate(symbols, records, rdata)

    def test_jump_table_requires_readonly_data_and_local_instruction_boundaries(self):
        # A PE section at RVA 0x2000 with four signed rel32 switch entries.
        image = bytearray(0x400)
        image[:2] = b"MZ"
        struct.pack_into("<I", image, 0x3C, 0x80)
        struct.pack_into("<4sHH", image, 0x80, b"PE\0\0", 0x8664, 1)
        struct.pack_into("<HH", image, 0x94, 0xF0, 0x2022)
        struct.pack_into("<H", image, 0x98, 0x20B)
        struct.pack_into("<Q", image, 0xB0, 0x180000000)
        struct.pack_into(
            "<8s4xIII12xI", image, 0x188, b".rdata", 0x2000, 0x200, 0x200, 0x40000040
        )
        struct.pack_into("<4i", image, 0x200, -4089, -4082, -4075, -4089)
        start = 0x180001000
        fn = stack.Function(
            stack.HOA + "flush", [f"{start + n:x}: c3\tretq" for n in (0, 7, 14, 21)]
        )
        metadata = record(start, 22, 0x288)
        prefix = (
            ("cmpq", "$0x3, %rcx", start + 0xF0),
            ("ja", "0x180001007", start + 0xF2),
            ("leaq", "0xf00(%rip), %rdx", start + 0x100),
            ("movslq", "(%rdx,%rcx,4), %rcx", start + 0x104),
            ("addq", "%rdx, %rcx", start + 0x107),
        )
        jump = stack.Branch("jmpq", "*%rcx", prefix)
        stack.verify_switch(jump, fn, metadata, stack.read_rdata(image))
        # LLVM can keep the checked index in rcx and jump via rax.
        split = (
            *prefix[:3],
            ("movslq", "(%rdx,%rcx,4), %rax", start + 0x104),
            ("addq", "%rdx, %rax", start + 0x107),
        )
        stack.verify_switch(
            stack.Branch("jmpq", "*%rax", split), fn, metadata, stack.read_rdata(image)
        )
        # The shared-order path can spill a register after resolving the
        # switch target but before entering the selected case.
        spill = (
            *split,
            ("movq", "%rbp, 0x160(%rsp)", start + 0x10C),
            ("movq", "%r10, 0x98(%rsp)", start + 0x10D),
        )
        stack.verify_switch(
            stack.Branch("jmpq", "*%rax", spill), fn, metadata, stack.read_rdata(image)
        )
        for args in ("%rbp, 0x281(%rsp)", "0x20(%rsp), %rax", "%rbp, 0x20(%rdx)"):
            with self.subTest(invalid_spill=args):
                with self.assertRaisesRegex(ValueError, "unverified switch"):
                    stack.verify_switch(
                        stack.Branch(
                            "jmpq", "*%rax", (*split, ("movq", args, start + 0x10C))
                        ),
                        fn,
                        metadata,
                        stack.read_rdata(image),
                    )
        with self.assertRaisesRegex(ValueError, "unverified switch"):
            stack.verify_switch(
                stack.Branch(
                    "jmpq",
                    "*%rax",
                    (
                        *split,
                        ("movq", "%rbp, 0x160(%rsp)", start + 0x10C),
                        ("movq", "%r10, 0x288(%rsp)", start + 0x10D),
                    ),
                ),
                fn,
                metadata,
                stack.read_rdata(image),
            )
        clobber = (*split[:2], ("movq", "%rax, %rcx", start + 0xF8), *split[2:])
        with self.assertRaisesRegex(ValueError, "unverified switch"):
            stack.verify_switch(
                stack.Branch("jmpq", "*%rax", clobber),
                fn,
                metadata,
                stack.read_rdata(image),
            )
        with self.assertRaisesRegex(ValueError, "unverified switch"):
            stack.verify_switch(
                stack.Branch("jmpq", "*%rcx", prefix[1:]),
                fn,
                metadata,
                stack.read_rdata(image),
            )
        with self.assertRaisesRegex(ValueError, "unverified switch"):
            stack.verify_switch(jump, fn, metadata, None)
        for delta in (-4096, -4095, -4100, 0):
            struct.pack_into("<i", image, 0x204, delta)
            with self.assertRaisesRegex(ValueError, "nonlocal target"):
                stack.verify_switch(jump, fn, metadata, stack.read_rdata(image))
        struct.pack_into("<I", image, 0x188 + 36, 0xC0000040)
        with self.assertRaisesRegex(ValueError, "read-only"):
            stack.read_rdata(image)

    def test_disconnected_routing_and_gain_anchors_are_rejected(self):
        for index, label in [(11, "Mixer"), (12, "Routes"), (13, "Voice")]:
            with self.subTest(symbol=label):
                symbols, records, rdata = fixture()
                symbols[0x180001000 + 256 * index].name = "unrelated"
                with self.assertRaisesRegex(ValueError, label):
                    self.run_gate(symbols, records, rdata)

    def test_stack_probe_matches_unwind_and_does_not_double_count_spills(self):
        text = record(
            0x1000,
            15,
            8192,
            """0x0E: SAVE_XMM128 reg=XMM6, offset=0x20
        0x0E: ALLOC_LARGE size=8192
        0x01: PUSH_NONVOL reg=RBX""",
        )
        text = text.replace("PrologSize: 7", "PrologSize: 14").replace(
            "UnwindCodeCount: 2", "UnwindCodeCount: 5"
        )
        fn = stack.Function(
            "tested",
            [
                "1000: 53\tpushq\t%rbx",
                "1001: b8 00 20 00 00\tmovl\t$0x2000, %eax",
                "1006: e8 00 00 00 00\tcallq\t0x1200 <___chkstk_ms>",
                "100b: 48 29 c4\tsubq\t%rax, %rsp",
                "100e: c3\tretq",
            ],
        )
        self.assertEqual(stack.inspect_frame(0x1000, fn, text)[0], 8192 + 8 + 8)
        with self.assertRaisesRegex(ValueError, "unwind says"):
            stack.inspect_frame(0x1000, fn, text.replace("8192", "4096"))
        with self.assertRaisesRegex(ValueError, "incomplete unwind"):
            stack.inspect_frame(
                0x1000, fn, text.replace("UnwindCodeCount: 5", "UnwindCodeCount: 4")
            )

    def test_missing_unwind_and_truncated_disassembly_fail_closed(self):
        symbols, records, rdata = fixture()
        del records[0x180001400]
        with self.assertRaisesRegex(ValueError, "dynamic stack"):
            self.run_gate(symbols, records, rdata)
        symbols, records, rdata = fixture()
        del symbols[0x180001400].lines[1]
        with self.assertRaisesRegex(ValueError, "gap"):
            self.run_gate(symbols, records, rdata)
        with self.assertRaisesRegex(ValueError, "Windows x64"):
            stack.unwind_records("Format: ELF")
        self.assertEqual(
            stack.inspect_frame(
                0x1000, stack.Function("leaf", ["1000: c3\tretq"]), None
            ),
            (8, []),
        )

    def test_imported_memset_iat_thunk_is_a_terminal_crt_leaf(self):
        function = stack.Function(
            "memset",
            ["180955aa0: ff 25 00 00 00 00\tjmpq\t*__imp_memset(%rip)"],
        )
        self.assertEqual(stack.inspect_frame(0x180955AA0, function, None), (8, []))

    def test_output_writer_chain_is_bounded_and_reaches_processor(self):
        symbols, records, rdata = fixture()
        self.add_writer_chain(symbols, records)
        self.assertEqual(self.run_gate(symbols, records, rdata), 16 * 48)

    def test_output_writer_chain_rejects_over_budget_frame_and_banned_sync(self):
        symbols, records, rdata = fixture()
        self.add_writer_chain(symbols, records, writer_size=16384)
        with self.assertRaisesRegex(ValueError, "output writer frame"):
            self.run_gate(symbols, records, rdata)

        symbols, records, rdata = fixture()
        self.add_writer_chain(symbols, records, banned_name="WaitOnAddress")
        with self.assertRaisesRegex(ValueError, "banned blocking sync"):
            self.run_gate(symbols, records, rdata)

    def test_room_dsp_admission_has_two_kib_headroom(self):
        symbols, records, rdata = fixture(
            phase2=True,
            outlined_room=True,
            frame_sizes={stack.ROOM + "add": stack.ROOM_DSP_LIMIT - 16},
        )
        with self.assertRaisesRegex(ValueError, "room-DSP admission chain"):
            self.run_gate(symbols, records, rdata)

        symbols, records, rdata = fixture(
            phase2=True,
            outlined_room=True,
            frame_sizes={stack.ROOM + "add": stack.ROOM_DSP_LIMIT - 256},
        )
        self.assertLessEqual(self.run_gate(symbols, records, rdata), stack.LIMIT)

    def test_realfft_symbols_are_traversed_as_first_party_leaves(self):
        self.assertTrue(stack.first_party("realfft::RealToComplex::process"))
        self.assertTrue(stack.first_party("rustfft::Fft::process"))

    def test_canonical_nupols_tiers_are_checked_and_decoys_fail(self):
        self.assertEqual(tuple(stack.CANONICAL_TIERS), (60, 480, 3840))
        self.assertEqual(tuple(stack.TIERS), (64, 512, 4096))
        symbols, records, rdata = fixture(phase2=True, tier_hops=(60, 480, 3840))
        self.assertLess(self.run_gate(symbols, records, rdata), stack.LIMIT)
        symbols, records, rdata = fixture(phase2=True, tier_hops=(60, 480, 4096))
        with self.assertRaisesRegex(ValueError, "missing call|tier|realfft"):
            self.run_gate(symbols, records, rdata)

    def test_both_nupols_schedules_are_checked_when_reachable(self):
        symbols, records, rdata = fixture(
            phase2=True,
            tier_hops=(60, 480, 3840, 64, 512, 4096),
        )
        self.assertLess(self.run_gate(symbols, records, rdata), stack.LIMIT)

    def test_inlined_early_read_keeps_room_add_anchored_and_bounded(self):
        symbols, records, rdata = fixture(
            phase2=True,
            inline_early_read=True,
            frame_sizes={stack.ROOM + "add": stack.ROOM_DSP_LIMIT - 256},
        )
        self.assertLess(self.run_gate(symbols, records, rdata), stack.LIMIT)

        symbols, records, rdata = fixture(
            phase2=True,
            inline_early_read=True,
            frame_sizes={stack.ROOM + "add": stack.ROOM_DSP_LIMIT + 16},
        )
        with self.assertRaisesRegex(ValueError, "room-DSP admission chain"):
            self.run_gate(symbols, records, rdata)

    def test_validated_brir_and_fused_nupols_paths_are_checked(self):
        for outlined_room, inline_tiers in (
            (False, False),
            (True, False),
            (False, True),
        ):
            symbols, records, rdata = fixture(
                phase2=True,
                outlined_room=outlined_room,
                inline_tiers=inline_tiers,
                tier_hops=(60, 480, 3840),
                validated_brir=True,
            )
            self.assertLess(self.run_gate(symbols, records, rdata), stack.LIMIT)

    def test_precomputed_update_hot_path_is_accepted_and_bounded(self):
        symbols, records, rdata = fixture(phase2=True, precomputed_update=True)
        self.assertLess(self.run_gate(symbols, records, rdata), stack.LIMIT)

        symbols, records, rdata = fixture(
            phase2=True,
            precomputed_update=True,
            frame_sizes={stack.ENGINE + "update_precomputed": stack.LIMIT - 16},
        )
        with self.assertRaisesRegex(ValueError, "combined"):
            self.run_gate(symbols, records, rdata)
