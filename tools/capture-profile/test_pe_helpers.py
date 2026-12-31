#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Offline unit tests for shared PE section parsing and RVA mapping helpers."""

import inspect
import os
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import layout
import pdb_symbols
import resolve
import resolve_pcm


def build_pe(
    *,
    magic=0x20B,
    e_lfanew=0x80,
    sections=None,
    dbg_rva=0,
    rsds=None,
):
    """Build a minimal synthetic PE32 or PE32+ image in memory."""
    opt_size = 240 if magic == 0x20B else 224
    if sections is None:
        sections = [(b".text", 0x1000, 0x200, 0x200, 0x200, b"\x90" * 0x200)]

    sec_table_end = e_lfanew + 24 + opt_size + len(sections) * 40
    total_size = max(
        [sec_table_end]
        + [
            rawptr + max(rawsize, len(payload))
            for *_, rawsize, rawptr, payload in sections
        ]
    )
    if rsds is not None:
        rsds_raw, rsds_blob = rsds
        total_size = max(total_size, rsds_raw + len(rsds_blob))

    buf = bytearray(total_size)
    buf[0:2] = b"MZ"
    struct.pack_into("<I", buf, 0x3C, e_lfanew)
    buf[e_lfanew : e_lfanew + 4] = b"PE\0\0"
    struct.pack_into("<H", buf, e_lfanew + 6, len(sections))
    struct.pack_into("<H", buf, e_lfanew + 20, opt_size)

    opt = e_lfanew + 24
    struct.pack_into("<H", buf, opt, magic)
    dirs = opt + (112 if magic == 0x20B else 96)
    struct.pack_into("<I", buf, dirs + 6 * 8, dbg_rva)

    sec_base = opt + opt_size
    for idx, (name, vaddr, vsize, rawsize, rawptr, payload) in enumerate(sections):
        off = sec_base + idx * 40
        buf[off : off + 8] = name[:8].ljust(8, b"\0")
        struct.pack_into("<IIII", buf, off + 8, vsize, vaddr, rawsize, rawptr)
        if payload:
            buf[rawptr : rawptr + len(payload)] = payload

    if rsds is not None:
        rsds_raw, rsds_blob = rsds
        buf[rsds_raw : rsds_raw + len(rsds_blob)] = rsds_blob

    return bytes(buf)


def build_rsds_blob(guid_bytes, age, pdb_name):
    return (
        b"RSDS" + guid_bytes + struct.pack("<I", age) + pdb_name.encode("ascii") + b"\0"
    )


class PeHelperTests(unittest.TestCase):
    def test_pe_sections_and_rva_to_offset_pe32_and_pe32plus(self):
        for magic in (0x10B, 0x20B):
            with self.subTest(magic=hex(magic)):
                pe = build_pe(
                    magic=magic,
                    sections=[
                        (b".text", 0x1000, 0x150, 0x200, 0x400, b"\x48" * 0x200),
                        (b".rdata", 0x2000, 0x300, 0x100, 0x600, b"\x55" * 0x100),
                    ],
                )
                sections = pdb_symbols.pe_sections(pe)
                self.assertEqual(
                    sections,
                    [
                        (".text", 0x1000, 0x200, 0x400),
                        (".rdata", 0x2000, 0x300, 0x600),
                    ],
                )
                self.assertEqual(pdb_symbols.rva_to_offset(pe, 0x1000), 0x400)
                self.assertEqual(pdb_symbols.rva_to_offset(pe, 0x11FF), 0x5FF)
                self.assertEqual(
                    pdb_symbols.rva_to_offset(pe, 0x2250, sections=sections), 0x850
                )
                self.assertIsNone(pdb_symbols.rva_to_offset(pe, 0x0FFF))
                self.assertIsNone(pdb_symbols.rva_to_offset(pe, 0x1200))
                self.assertIsNone(
                    pdb_symbols.rva_to_offset(pe, 0x2300, sections=sections)
                )
                self.assertIsNone(pdb_symbols.rva_to_offset(pe, 0x1000, sections=[]))

    def test_malformed_pe_raises_profile_error(self):
        valid = bytearray(build_pe())

        bad_mz = bytearray(valid)
        bad_mz[0:2] = b"ZM"

        bad_pe_sig = bytearray(valid)
        bad_pe_sig[0x80:0x84] = b"NE\0\0"

        oob_lfanew = bytearray(valid)
        struct.pack_into("<I", oob_lfanew, 0x3C, len(oob_lfanew) + 0x100)

        truncated_coff = bytes(valid[: 0x80 + 10])

        bad_magic = bytearray(valid)
        struct.pack_into("<H", bad_magic, 0x80 + 24, 0x999)

        truncated_sec_table = bytes(valid[: 0x80 + 24 + 240 + 20])

        bad_opt_size = bytearray(valid)
        struct.pack_into("<H", bad_opt_size, 0x80 + 20, 0)

        cases = [
            ("empty", b""),
            ("too_short", b"MZ" + b"\0" * 0x20),
            ("bad_mz", bytes(bad_mz)),
            ("bad_pe_sig", bytes(bad_pe_sig)),
            ("oob_lfanew", bytes(oob_lfanew)),
            ("truncated_coff", truncated_coff),
            ("bad_opt_magic", bytes(bad_magic)),
            ("truncated_section_table", truncated_sec_table),
            ("zero_opt_size", bytes(bad_opt_size)),
        ]
        for label, blob in cases:
            with self.subTest(case=label):
                with self.assertRaises(pdb_symbols.ProfileError):
                    pdb_symbols.pe_sections(blob)
                with self.assertRaises(pdb_symbols.ProfileError):
                    pdb_symbols.rva_to_offset(blob, 0x1000)

    def test_read_rsds_valid_and_malformed(self):
        guid_bytes = struct.pack("<IHH", 0x12345678, 0x9ABC, 0xDEF0) + bytes.fromhex(
            "0102030405060708"
        )
        rsds_blob = build_rsds_blob(guid_bytes, 3, "AudioDG.pdb")
        dbg_entry = bytearray(28)
        struct.pack_into("<I", dbg_entry, 16, len(rsds_blob))
        struct.pack_into("<I", dbg_entry, 24, 0x600)

        pe = build_pe(
            sections=[
                (b".rdata", 0x2000, 0x100, 0x100, 0x400, bytes(dbg_entry)),
            ],
            dbg_rva=0x2000,
            rsds=(0x600, rsds_blob),
        )
        with tempfile.TemporaryDirectory() as work:
            good_path = os.path.join(work, "good.exe")
            with open(good_path, "wb") as fh:
                fh.write(pe)
            guid_hex, age, name, raw_pe = pdb_symbols.read_rsds(good_path)
            self.assertEqual(guid_hex, "123456789ABCDEF00102030405060708")
            self.assertEqual(age, 3)
            self.assertEqual(name, "AudioDG.pdb")
            self.assertEqual(raw_pe, pe)

            bad_path = os.path.join(work, "bad.exe")
            with open(bad_path, "wb") as fh:
                fh.write(b"MZ" + b"\0" * 16)
            with self.assertRaises(pdb_symbols.ProfileError):
                pdb_symbols.read_rsds(bad_path)

    def test_prologue_of_and_base_disp_valid_and_layout_error(self):
        prologue = bytes.fromhex("48895c240848896c2410488974241857")
        # lea rax, [rcx - 0x1E0] -> 48 8D 81 20 FE FF FF
        lea_insn = b"\x48\x8d\x81" + struct.pack("<i", -0x1E0)
        code = prologue + b"\x90" * 16 + lea_insn + b"\x90" * 64
        pe = build_pe(
            sections=[(b".text", 0x1000, 0x200, 0x200, 0x400, code)],
        )

        self.assertEqual(resolve.prologue_of(pe, 0x1000, 16), prologue.hex())
        self.assertEqual(resolve_pcm.base_disp(pe, 0x1000), -0x1E0)

        # Out-of-section RVA raises layout.LayoutError
        with self.assertRaises(layout.LayoutError):
            resolve.prologue_of(pe, 0x9000)
        with self.assertRaises(layout.LayoutError):
            resolve_pcm.base_disp(pe, 0x9000)

        # Malformed PE raises layout.LayoutError (never struct.error or ProfileError)
        for bad in (b"", b"MZ\0\0", b"NOPE" + b"\0" * 0x80):
            with self.assertRaises(layout.LayoutError):
                resolve.prologue_of(bad, 0x1000)
            with self.assertRaises(layout.LayoutError):
                resolve_pcm.base_disp(bad, 0x1000)

    def test_fingerprint_candidates_reuses_sections_and_handles_malformed_pe(self):
        prologue = bytes.fromhex("48895c240848896c2410488974241857")
        pe = build_pe(
            sections=[(b".text", 0x1000, 0x200, 0x200, 0x400, prologue + b"\x90" * 64)],
        )
        table = {
            "layouts": {
                "L_MATCH": {
                    "capture": {"entryRva": 0x1000, "prologue": prologue.hex()}
                },
                "L_MISS": {"capture": {"entryRva": 0x1000, "prologue": "00" * 16}},
                "L_OOB": {"capture": {"entryRva": 0x9000, "prologue": prologue.hex()}},
            }
        }
        with patch.object(
            pdb_symbols, "pe_sections", wraps=pdb_symbols.pe_sections
        ) as spy:
            self.assertEqual(resolve.fingerprint_candidates(table, pe), ["L_MATCH"])
            self.assertEqual(spy.call_count, 1)

        self.assertEqual(resolve.fingerprint_candidates(table, b"not-a-pe"), [])

    def test_pcm_section_reuses_sections_and_translates_errors(self):
        prologue = bytes(range(32))
        lea_insn = b"\x48\x8d\x81" + struct.pack("<i", -0x1E0)
        code = prologue + lea_insn + b"\x90" * 64
        pe = build_pe(
            sections=[(b".text", 0x1000, 0x200, 0x200, 0x400, code)],
        )
        pdb_secs = [0x1000]
        publics = [
            (1, 0x0, resolve_pcm.ENTRY),
            (1, 0x100, resolve_pcm.VTABLE),
        ]

        with patch.object(
            pdb_symbols, "pe_sections", wraps=pdb_symbols.pe_sections
        ) as spy:
            section = resolve_pcm.pcm_section(publics, pdb_secs, pe)
            self.assertEqual(spy.call_count, 1)

        self.assertEqual(section["level"], "anchor")
        self.assertEqual(section["baseOffset"], -0x1E0)
        self.assertEqual(section["prologue"], prologue.hex())

        with self.assertRaises(layout.LayoutError):
            resolve_pcm.pcm_section(publics, pdb_secs, b"MZ" + b"\0" * 10)

    def test_public_signatures_preserved(self):
        self.assertEqual(
            list(inspect.signature(pdb_symbols.read_rsds).parameters), ["image_path"]
        )
        self.assertEqual(
            list(inspect.signature(resolve.prologue_of).parameters),
            ["pe", "entry_rva", "size"],
        )
        self.assertEqual(
            list(inspect.signature(resolve_pcm.base_disp).parameters),
            ["pe", "entry_rva"],
        )
        self.assertEqual(
            list(inspect.signature(resolve_pcm.pcm_section).parameters),
            ["publics", "sections", "pe"],
        )


if __name__ == "__main__":
    unittest.main()
