# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Compare unmodified and patched 1.2.1 gain kernels, then 140-slot bridge outputs."""

import argparse
import ctypes as C
import hashlib
import json
from pathlib import Path

from _olr_test_support import (
    CANDIDATE,
    PRODUCT,
    REFERENCE,
    ROOT,
    baseline_source,
    kernel_probe,
    packets as make_packets,
    rust_path,
    validate_pair,
)
from _test_harness import add_llvm_dll_directory, load_croksor_library

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument(
    "--kernel-only",
    action="store_true",
    help="Run the actual kernel checks without loading bridge DLLs",
)
parser.add_argument("--source-root", type=Path, default=PRODUCT)
parser.add_argument("--candidate", type=Path, default=CANDIDATE)
parser.add_argument("--reference", type=Path, default=REFERENCE)
parser.add_argument("--output", type=Path, default=ROOT / "build/ci-test/olr-zero")
args = parser.parse_args()
OUT = args.output.resolve()
OUT.mkdir(parents=True, exist_ok=True)
relative = "src/renderer/olr/processing_block.rs"
original = OUT / "original.rs"
original.write_bytes(baseline_source(args.source_root, relative))
patched = args.source_root / relative
harness = (
    f"""
#[path={rust_path(original)}] mod original;
#[path={rust_path(patched)}] mod patched;
"""
    + r"""
use common::definitions::{OarError, PlanarBufferMut, Samples};
fn same(a: &[f32], b: &[f32]) {
    for (i, (&x, &y)) in a.iter().zip(b).enumerate() {
        // Accumulators seeded with -0 can retain their sign after a skipped add.
        assert!(
            x.to_bits() == y.to_bits() || (x == 0. && y == 0.),
            "sample {i}: {x:?} != {y:?}"
        );
    }
}
fn compare(
    mut before: original::ProcessingBlockVariant,
    mut after: patched::ProcessingBlockVariant,
    offset: u64,
    input: &[f32],
    channels: usize,
    seed: f32,
) {
    let len = input.len();
    let n = Samples::new(len as u32).unwrap();
    let mut flat = vec![seed; channels * len];
    let mut a: Vec<_> = flat.chunks_exact_mut(len).collect();
    let mut split = vec![vec![123.; len + 2]; channels];
    let mut b: Vec<_> = split
        .iter_mut()
        .map(|v| {
            v[1..=len].fill(seed);
            &mut v[1..=len]
        })
        .collect();
    let mut y = PlanarBufferMut::new(&mut a, channels, n).unwrap();
    let mut z = PlanarBufferMut::new(&mut b, channels, n).unwrap();
    before.process(offset, input, len, &mut y).unwrap();
    after.process(offset, input, len, &mut z).unwrap();
    for (chunk, plane) in flat.chunks_exact(len).zip(&split) {
        same(chunk, &plane[1..=len]);
        assert_eq!((plane[0], plane[len + 1]), (123., 123.));
    }
}
fn invalid() {
    for (count, size) in [(1, 8), (2, 4)] {
        let n = Samples::new(size).unwrap();
        let mut storage = vec![0.; count * size as usize];
        let mut planes: Vec<_> = storage.chunks_exact_mut(size as usize).collect();
        let mut y = PlanarBufferMut::new(&mut planes, count, n).unwrap();
        let mut original = [
            original::ProcessingBlockVariant::Fixed(original::FixedGainsBlock::new(
                0,
                8,
                &[0., 0.],
            )),
            original::ProcessingBlockVariant::Interp(original::InterpGainsBlock::new(
                0,
                8,
                Some(&[0., 0.]),
                None,
                2,
            )),
        ];
        let mut patched = [
            patched::ProcessingBlockVariant::Fixed(patched::FixedGainsBlock::new(0, 8, &[0., 0.])),
            patched::ProcessingBlockVariant::Interp(patched::InterpGainsBlock::new(
                0,
                8,
                Some(&[0., 0.]),
                None,
                2,
            )),
        ];
        for (a, b) in original.iter_mut().zip(&mut patched) {
            for sample in [0., 1.] {
                let expected = a.process(0, &[sample; 8], 8, &mut y);
                assert_eq!(expected, Err(OarError::InvalidParameter));
                assert_eq!(b.process(0, &[sample; 8], 8, &mut y), expected);
            }
        }
    }
}
fn main() {
    invalid();
    let mut comparisons = 0usize;
    for n in [1usize, 7, 32, 480, 512, 960] {
        // 1.2.1 consumes one planar object at a time. Vary source stride and phase.
        for stride in [1usize, 2, 3] {
            for silent in [false, true] {
                let input: Vec<f32> = (0..n)
                    .map(|i| {
                        if silent {
                            return if i % 2 == 0 { -0. } else { 0. };
                        }
                        let sample = i * stride + stride - 1;
                        match sample % 9 {
                            0 => 0.,
                            1 => -0.,
                            2 => f32::from_bits(1),
                            3 => -f32::MIN_POSITIVE,
                            _ => ((sample % 31) as f32 - 15.) * 0.03125,
                        }
                    })
                    .collect();
                for channels in [1usize, 4, 12, 16] {
                    let gains: Vec<f32> = (0..channels)
                        .map(|i| match i % 6 {
                            0 => 0.,
                            1 => -0.,
                            2 => f32::from_bits(1),
                            3 => -0.25,
                            4 => 1.,
                            _ => 0.125,
                        })
                        .collect();
                    let target: Vec<_> = gains.iter().rev().copied().collect();
                    for start in [0u64, 3, 17] {
                        for duration in [0u64, 1, 8, 480, 1024] {
                            let end = start + duration;
                            for offset in [0u64, 4, 32, 1200] {
                                for seed in [0f32, -0., 0.125, -0.125] {
                                    compare(
                                        original::ProcessingBlockVariant::Fixed(
                                            original::FixedGainsBlock::new(start, end, &gains),
                                        ),
                                        patched::ProcessingBlockVariant::Fixed(
                                            patched::FixedGainsBlock::new(start, end, &gains),
                                        ),
                                        offset,
                                        &input,
                                        channels,
                                        seed,
                                    );
                                    comparisons += 1;
                                    for from in [None, Some(&gains[..])] {
                                        for to in [None, Some(&target[..])] {
                                            compare(
                                                original::ProcessingBlockVariant::Interp(
                                                    original::InterpGainsBlock::new(
                                                        start, end, from, to, channels,
                                                    ),
                                                ),
                                                patched::ProcessingBlockVariant::Interp(
                                                    patched::InterpGainsBlock::new(
                                                        start, end, from, to, channels,
                                                    ),
                                                ),
                                                offset,
                                                &input,
                                                channels,
                                                seed,
                                            );
                                            comparisons += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(comparisons, 172800);
    println!("Passed {comparisons} gain-block comparisons with disjoint output guard samples");
}
"""
)
kernel_probe(args.source_root, OUT, "blocks", harness)
if args.kernel_only:
    print(
        json.dumps(
            dict(
                gainBlockKernelPassed=True,
                sourceRoot=str(args.source_root),
                fullBridgeTested=False,
            )
        )
    )
    raise SystemExit(0)
validate_pair(args.reference, args.candidate)
packets, source = make_packets()
search = add_llvm_dll_directory(root=ROOT)

paths = [args.reference, args.candidate]
libs = [
    load_croksor_library(path, bind_pipeline=False, require_packet=True)
    for path in paths
]
checks = []
for scaled in [0, 1]:
    handles = [lib.nsp_packet_create(480, 48000, 0, 0, scaled, 1.0) for lib in libs]
    output = [(C.c_float * (480 * 12))() for _ in libs]
    digest = hashlib.sha256()
    try:
        assert all(handles)
        for seq, packet in enumerate(packets):
            for lib, h, out in zip(libs, handles, output):
                assert (
                    lib.nsp_packet_render(
                        h, seq, 140, packet, len(packet), out, 480 * 12
                    )
                    == 0
                )
            assert bytes(output[0]) == bytes(output[1]), (scaled, seq)
            digest.update(bytes(output[1]))
    finally:
        for lib, h in zip(libs, handles):
            if h:
                lib.nsp_packet_destroy(h)
    checks.append(
        dict(
            scaled=scaled,
            packets=len(packets),
            byteIdentical=True,
            outputSha256=digest.hexdigest(),
        )
    )
report = dict(
    passed=True,
    source=source,
    blockTests="172800 kernels, signed zero, subnormal values, overlap, shape errors, missing endpoints and disjoint planar guards",
    note="Block comparisons permit +/-0 equality for arbitrary pre-seeded accumulators; actual full NSP outputs must match bitwise. Nonfinite PCM is rejected by NSP before this kernel.",
    dlls={str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in paths},
    checks=checks,
)
(OUT / "verification.json").write_text(
    json.dumps(report, indent=2) + "\n", encoding="utf-8"
)
print(json.dumps(report, indent=2))
