"""Portable negative controls for the Windows release stack gate."""

import contextlib
import importlib.util
import io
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


def fixture(*, inline=False, stage_size=40, inline_decode=False, convolve_calls=None):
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
        (stack.ENGINE + "update", []),
        (stack.ENGINE + "process_block", [8, "*0x28(%r9)", 11, 12]),
        (stack.ENGINE + "route", []),
        (stack.MATRIX + "process", [10]),
        (
            stack.CONVOLVE,
            convolve_calls if convolve_calls is not None else ["*%rdi", "*%r10"],
        ),
        (stack.MIX, []),
        (stack.COMMIT, [13]),
        (stack.VOICE, []),
        ("<nsp_croksor::compact_storage::CompactStorage>::reconcile_objects", []),
        ("<nsp_croksor::packet::UnifiedTapIds>::assign", []),
        ("<nsp_croksor::packet::scene_ingest::SceneIngest>::block", []),
    ]
    assembly = []
    unwind = ["Format: COFF-x86-64"]
    for i, (name, callees) in enumerate(methods):
        start = pc = 0x180001000 + 256 * i
        assembly.append(f"{start:016x} <{name}>:")
        size = stage_size if name == stack.STAGE else 40
        immediate = size.to_bytes(4, "little").hex(" ")
        instructions = [(f"48 81 ec {immediate}", "subq", f"${size:#x}, %rsp")]
        for callee in callees:
            if isinstance(callee, int):
                target = 0x180001000 + 256 * callee
                instructions.append(("e8 00 00 00 00", "callq", hex(target)))
            else:
                instructions.append(("ff d7", "callq", callee))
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
    return stack.disassembly(assembly), stack.unwind_records("\n".join(unwind))


class BinauralStackTests(unittest.TestCase):
    def run_gate(self, symbols, records):
        with contextlib.redirect_stdout(io.StringIO()):
            return stack.check(symbols, records)

    def test_counts_nested_calls_and_callback_without_summing_sibling_frames(self):
        for inline in (False, True):
            with self.subTest(inline=inline):
                self.assertEqual(self.run_gate(*fixture(inline=inline)), 8 * 48)

    def test_strict_combined_limit_counts_return_addresses(self):
        size = 16384 - 7 * 48 - 8
        self.assertEqual(self.run_gate(*fixture(stage_size=size - 16)), 16368)
        with self.assertRaisesRegex(ValueError, "combined"):
            self.run_gate(*fixture(stage_size=size))
        with self.assertRaisesRegex(ValueError, "frame is"):
            self.run_gate(*fixture(stage_size=16384))

    def test_inline_decode_requires_compact_telemetry_and_sample_evidence(self):
        symbols, records = fixture(inline_decode=True)
        self.assertEqual(self.run_gate(symbols, records), 7 * 48)
        for i in (14, 15, 16):
            with self.subTest(helper=i):
                symbols, records = fixture(inline_decode=True)
                symbols[0x180001000 + 256 * i].name = "unrelated"
                with self.assertRaisesRegex(ValueError, "SceneIngest"):
                    self.run_gate(symbols, records)

    def test_missing_or_disconnected_markers_are_not_zero_frames(self):
        symbols, records = fixture()
        del symbols[0x180001700]
        with self.assertRaisesRegex(ValueError, "process_block"):
            self.run_gate(symbols, records)
        symbols, records = fixture()
        method = symbols[0x180001200]
        method.lines[1] = method.lines[1].replace("0x180001400", "0x180001600")
        with self.assertRaisesRegex(ValueError, "missing required call"):
            self.run_gate(symbols, records)

    def test_unknown_callback_and_cycles_fail_closed(self):
        symbols, records = fixture()
        renderer = symbols[0x180001700]
        renderer.lines[2] = renderer.lines[2].replace("*0x28(%r9)", "*%r9")
        with self.assertRaisesRegex(ValueError, "indirect branch"):
            self.run_gate(symbols, records)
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
                    self.run_gate(*fixture(convolve_calls=accepted)), 8 * 48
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

    def test_disconnected_routing_and_gain_anchors_are_rejected(self):
        for index, label in [(11, "Mixer"), (12, "Routes"), (13, "Voice")]:
            with self.subTest(symbol=label):
                symbols, records = fixture()
                symbols[0x180001000 + 256 * index].name = "unrelated"
                with self.assertRaisesRegex(ValueError, label):
                    self.run_gate(symbols, records)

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
        symbols, records = fixture()
        del records[0x180001400]
        with self.assertRaisesRegex(ValueError, "dynamic stack"):
            self.run_gate(symbols, records)
        symbols, records = fixture()
        del symbols[0x180001400].lines[1]
        with self.assertRaisesRegex(ValueError, "gap"):
            self.run_gate(symbols, records)
        with self.assertRaisesRegex(ValueError, "Windows x64"):
            stack.unwind_records("Format: ELF")
        self.assertEqual(
            stack.inspect_frame(
                0x1000, stack.Function("leaf", ["1000: c3\tretq"]), None
            ),
            (8, []),
        )
