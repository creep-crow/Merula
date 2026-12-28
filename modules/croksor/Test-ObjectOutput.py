# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Require bit-identical ROAR 1.2.1 PCM with and without OLR optimizations."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess

from _olr_test_support import (
    CANDIDATE,
    PRODUCT,
    REFERENCE,
    ROOT,
    compile_probe,
    validate_pair,
)

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--reference-deps", type=Path, default=REFERENCE.parent / "deps")
parser.add_argument("--candidate-deps", type=Path, default=CANDIDATE.parent / "deps")
parser.add_argument("--output", type=Path, default=ROOT / "build/ci-test/olr-objects")
args = parser.parse_args()
OUT = args.output.resolve()
OUT.mkdir(parents=True, exist_ok=True)


def artifact(target: Path, *, product: bool = False) -> Path:
    if target.suffix == ".rlib":
        return target.resolve(strict=True)
    libs = list(target.glob("libaom_roar-*.rlib"))
    # Restored build caches can contain old ROAR versions. Cargo's dep-info
    # identifies the product checkout even when their timestamps are tied.
    if product and len(libs) > 1:
        expected = (PRODUCT / "src/lib.rs").as_posix().casefold()
        matches = []
        for lib in libs:
            dep = lib.with_name(lib.stem.removeprefix("lib") + ".d")
            if dep.exists():
                paths = (
                    dep.read_text(encoding="utf-8")
                    .replace("\\ ", " ")
                    .replace("\\", "/")
                )
                if expected in paths.casefold():
                    matches.append(lib)
        libs = matches
    if len(libs) != 1:
        raise ValueError(
            f"Expected one ROAR library in {target}, found {len(libs)}. Pass the specific .rlib path instead."
        )
    return libs[0].resolve(strict=True)


libraries = {
    "reference": artifact(args.reference_deps),
    "candidate": artifact(args.candidate_deps, product=True),
}
validate_pair(*libraries.values())
source = r"""
use aom_roar::*;
use std::io::Write;
fn main() {
    let mut file = std::fs::File::create(std::env::args().nth(1).unwrap()).unwrap();
    for n in [32usize, 480, 960] {
        for count in [1usize, 2, 3, 128] {
            for separate in [false, true] {
                if separate && count != 2 {
                    continue;
                }
                let rate = SampleRate::new(48000).unwrap();
                let size = Samples::new(n as u32).unwrap();
                let begin = std::time::Instant::now();
                let mut rdr = RoarRenderer::create(
                    &Config::new(OutputLayout::Layout714, size, rate).unwrap(),
                )
                .unwrap();
                rdr.set_object_position_metadata_unit_to_process(
                    Samples::new((n / 4) as u32).unwrap(),
                )
                .unwrap();
                rdr.prepare_olr_geometry().unwrap();
                let group = rdr.add_audio_group().unwrap();
                let cfg = |objects| {
                    AudioElementConfig::ObjectBased(
                        ObjectBasedConfig::new_nsp_olr_batch(objects).unwrap(),
                    )
                };
                rdr.add_element(group, 1, &cfg(if separate { 1 } else { count }))
                    .unwrap();
                if separate {
                    rdr.add_element(group, 2, &cfg(1)).unwrap();
                }
                let create_ns = begin.elapsed().as_nanos();
                let mut render_ns = 0;
                for block in 0..12 {
                    // Multiple metadata blocks inside one render exercise isolated object sums.
                    for part in 0..3 {
                        let duration = if part < 2 { n / 4 } else { n - 2 * (n / 4) };
                        let positions: Vec<_> = (0..count)
                            .map(|i| {
                                CartesianCoordinate::new(
                                    ((block * 7 + i * 13 + part * 11) % 30) as f32 * 0.05 - 0.75,
                                    0.25 + part as f32 * 0.25,
                                    (i % 4) as f32 * 0.15 - 0.15,
                                )
                                .unwrap()
                            })
                            .collect();
                        if separate {
                            rdr.update_element_positions(
                                1,
                                &ObjectPosition::Cartesian(vec![positions[0]]),
                                Samples::new(duration as u32).unwrap(),
                            )
                            .unwrap();
                            rdr.update_element_positions(
                                2,
                                &ObjectPosition::Cartesian(vec![positions[1]]),
                                Samples::new(duration as u32).unwrap(),
                            )
                            .unwrap();
                        } else {
                            rdr.update_element_positions(
                                1,
                                &ObjectPosition::Cartesian(positions),
                                Samples::new(duration as u32).unwrap(),
                            )
                            .unwrap();
                        }
                    }
                    let pcm: Vec<Vec<f32>> = (0..count)
                        .map(|c| {
                            (0..n)
                                .map(|j| {
                                    if (3..6).contains(&block) {
                                        0.
                                    } else {
                                        match (j + c) % 11 {
                                            0 => -0.,
                                            1 => f32::from_bits(1),
                                            _ => {
                                                (((j * 3 + c * 7 + block) % 31) as f32 - 15.)
                                                    * 0.03125
                                            }
                                        }
                                    }
                                })
                                .collect()
                        })
                        .collect();
                    let input: Vec<&[f32]> = pcm.iter().map(Vec::as_slice).collect();
                    // Independent output allocations prove the planar path does not assume contiguity.
                    let mut output = vec![vec![123.0f32; n]; 12];
                    let mut slices: Vec<_> = output.iter_mut().map(Vec::as_mut_slice).collect();
                    let inputs = if separate {
                        vec![
                            (1, PlanarBufferRef::new(&input[..1], 1, size).unwrap()),
                            (2, PlanarBufferRef::new(&input[1..], 1, size).unwrap()),
                        ]
                    } else {
                        vec![(1, PlanarBufferRef::new(&input, count, size).unwrap())]
                    };
                    let mut out = PlanarBufferMut::new(&mut slices, 12, size).unwrap();
                    let begin = std::time::Instant::now();
                    rdr.render(&inputs, &mut out).unwrap();
                    render_ns += begin.elapsed().as_nanos();
                    assert!(output.iter().flatten().all(|s| s.is_finite()));
                    assert_eq!(
                        output.iter().flatten().all(|s| *s == 0.),
                        (3..6).contains(&block)
                    );
                    for c in &output {
                        for value in c {
                            file.write_all(&(*value).to_le_bytes()).unwrap();
                        }
                    }
                }
                println!(
                    "{{\"frames\":{n},\"objects\":{count},\"separateElements\":{separate},\"createNs\":{create_ns},\"renderNs\":{render_ns}}}"
                );
            }
        }
    }
}
"""
(OUT / "object-probe.rs").write_text(source, encoding="utf-8")
records = {}
hashes = {}
library_hashes = {}
for name, lib in libraries.items():
    library_hashes[name] = hashlib.sha256(lib.read_bytes()).hexdigest()
    exe = OUT / (name + ".exe")
    pcm = OUT / (name + ".f32")
    env = compile_probe(
        OUT / "object-probe.rs",
        exe,
        "--extern",
        "aom_roar=" + str(lib),
        "-L",
        "dependency=" + str(lib.parent),
    )
    p = subprocess.run(
        [str(exe), str(pcm)],
        env=env,
        cwd=ROOT,
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    )
    records[name] = [json.loads(line) for line in p.stdout.splitlines()]
    assert len(records[name]) == 15
    assert pcm.stat().st_size == (32 + 480 + 960) * 5 * 12 * 12 * 4
    hashes[name] = hashlib.sha256(pcm.read_bytes()).hexdigest()
if hashes["reference"] != hashes["candidate"]:
    raise AssertionError(
        f"ObjectRenderer PCM differs: {hashes}. Use the two-layer ROAR 1.2.1 "
        "reference built by Test-InputBoundary.py."
    )
result = dict(
    passed=True,
    librarySha256=library_hashes,
    harnessSha256=hashlib.sha256(source.encode("utf-8")).hexdigest(),
    cases=15,
    blocksPerCase=12,
    pcmSha256=hashes,
    byteIdentical=True,
    records=records,
    scope="Public ROAR 1.2.1 ObjectRenderer, 1/2 focus plus 3/128 fallback. One element and two separate elements, disjoint outputs, 3 queued metadata intervals per block, silence and recovery. Timings are diagnostic only.",
)
(OUT / "verification.json").write_text(
    json.dumps(result, indent=2) + "\n", encoding="utf-8"
)
print("15 ROAR 1.2.1 object cases / 180 blocks passed with byte-identical PCM")
