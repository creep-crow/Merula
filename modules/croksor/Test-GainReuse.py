# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Exercise the real ROAR cache, metadata clock and planar gain blocks offline."""

import argparse
from pathlib import Path

from _olr_test_support import PRODUCT, ROOT, kernel_probe, rust_path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--source-root", type=Path, default=PRODUCT)
parser.add_argument("--output", type=Path, default=ROOT / "build/ci-test/olr-reuse")
args = parser.parse_args()
out = args.output.resolve()
out.mkdir(parents=True, exist_ok=True)
olr = args.source_root / "src/renderer/olr"

# Keep the private assertions in a local copy. The release tree, ABI and
# upstream implementation are untouched, and cfg(test) stays disabled.
focused = out / "interpret_object_metadata.rs"
harness = r"""
mod focused {
    use super::*;
    use crate::common::definitions::{Degrees, Distance, PlanarBufferMut};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct Fake {
        calls: AtomicUsize,
        safe: bool,
        offset: f32,
    }
    impl GainCalculator for Fake {
        fn calculate_gains(
            &self,
            az: Degrees,
            el: Degrees,
            d: Distance,
            gains: &mut [f32],
        ) -> Result<(), OarError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if d.value() == 42.0 {
                return Err(OarError::InvalidParameter);
            }
            for (i, g) in gains.iter_mut().enumerate() {
                *g = self.offset
                    + az.value() * 0.01
                    + el.value() * 0.02
                    + d.value() * 0.03
                    + i as f32 * 0.125;
            }
            Ok(())
        }
        fn gains_count(&self) -> usize {
            4
        }
        fn is_convex_hull(&self) -> bool {
            true
        }
        fn reuse_safe(&self) -> bool {
            self.safe
        }
    }

    fn render(safe: bool, coords: &[[f32; 3]]) -> (Vec<u32>, usize) {
        let calc = Arc::new(Fake {
            calls: AtomicUsize::new(0),
            safe,
            offset: 0.,
        });
        let mut interpreter = InterpretObjectMetadata::new(calc.clone());
        let mut bits = Vec::new();
        let rate = SampleRate::new(48000).unwrap();
        let n = Samples::new(32).unwrap();
        for (i, c) in coords.iter().enumerate() {
            let point = PolarCoordinate::new_from_floats(c[0], c[1], c[2]).unwrap();
            let start = (i * 32) as u64;
            let mut block = interpreter
                .process(rate, &point, start, n)
                .unwrap()
                .unwrap();
            let input: [f32; 32] = std::array::from_fn(|j| {
                if i % 13 < 4 {
                    0.
                } else {
                    (j as f32 - 16.) * 0.03125
                }
            });
            let mut pcm = [[0.; 32]; 4];
            let mut planes = pcm.each_mut().map(|v| &mut v[..]);
            let mut y = PlanarBufferMut::new(&mut planes, 4, n).unwrap();
            block.process(start, &input, 32, &mut y).unwrap();
            bits.extend(pcm.into_iter().flatten().map(f32::to_bits));
            assert_eq!(interpreter.reuse.is_some(), safe);
            if let Some(pool) = &interpreter.reuse {
                assert!(pool.slots.iter().flatten().count() <= 4);
                assert!(pool.requests < 64 && pool.hits <= pool.requests);
            }
        }
        (bits, calc.calls.load(Ordering::Relaxed))
    }

    pub fn run() {
        for mode in 0..6 {
            let coords: Vec<[f32; 3]> = (0..1024)
                .map(|i| match mode {
                    0 => [1., 2., 3.],
                    1 => [(i % 4) as f32, 2., 3.],
                    2 => [i as f32 * 0.03125, 2., 3.],
                    3 => [if i % 2 == 0 { 1. } else { 1f32.next_up() }, -0., 3.],
                    4 => [1., if i % 2 == 0 { 1. } else { 1f32.next_up() }, 3.],
                    _ => [1., 2., if i % 2 == 0 { 1. } else { 1f32.next_up() }],
                })
                .collect();
            let (a, uncached) = render(false, &coords);
            let (b, cached) = render(true, &coords);
            assert_eq!(a, b);
            // ROAR 1.2.1 already caches the immediately previous coordinate.
            assert_eq!(uncached, if mode == 0 { 1 } else { 1024 });
            assert_eq!(cached, [1, 4, 1024, 2, 2, 2][mode]);
        }
        assert_eq!((REUSE_CAPACITY, REUSE_WINDOW), (4, 64));
        let mut pool = GainReusePool::default();
        for i in 0..4 {
            pool.remember([i, 0, 0], GainsBuffer::new(4));
        }
        for i in 0..64 {
            assert!(pool.lookup([1000 + i, 0, 0]).is_none());
        }
        assert_eq!(pool.slots.iter().flatten().count(), 3);
        assert_eq!((pool.requests, pool.hits), (0, 0));
        for i in 0..4096 {
            let key = [10000 + i, 0, 0];
            assert!(pool.lookup(key).is_none());
            pool.remember(key, GainsBuffer::new(4));
            assert!(pool.slots.iter().flatten().count() <= 4);
        }
        let calc = Arc::new(Fake {
            calls: AtomicUsize::new(0),
            safe: true,
            offset: 0.,
        });
        let mut it = InterpretObjectMetadata::new(calc.clone());
        let rate = SampleRate::new(48000).unwrap();
        let n = Samples::new(32).unwrap();
        let p = PolarCoordinate::new_from_floats(0., 0., 42.).unwrap();
        for i in 0..2 {
            assert!(it.process(rate, &p, i * 32, n).is_err());
        }
        assert_eq!(calc.calls.load(Ordering::Relaxed), 2);
        assert!(it.reuse.as_ref().unwrap().slots.iter().all(Option::is_none));
        it.process(rate, &PolarCoordinate::FRONT, 0, n).unwrap();
        it.reset();
        assert!(it.last_block.is_none());
        assert!(it.reuse.as_ref().unwrap().slots.iter().all(Option::is_none));
        it.process(rate, &PolarCoordinate::FRONT, 0, n).unwrap();
        assert_eq!(calc.calls.load(Ordering::Relaxed), 4);
        let fresh = InterpretObjectMetadata::new(Arc::new(Fake {
            calls: AtomicUsize::new(0),
            safe: true,
            offset: 1.,
        }));
        assert!(fresh.reuse.unwrap().slots.iter().all(Option::is_none));
        println!(
            "Gain reuse passed. Pool bytes={} capacity={} window={}",
            std::mem::size_of::<GainReusePool>(),
            REUSE_CAPACITY,
            REUSE_WINDOW
        );
    }
}
pub fn run() {
    focused::run();
}
"""
focused.write_text(
    (olr / focused.name).read_text(encoding="utf-8") + harness,
    encoding="utf-8",
)
kernel_probe(
    args.source_root,
    out,
    "reuse",
    f"""
mod renderer {{ pub mod olr {{
    #[path={rust_path(olr / "processing_block.rs")}] pub mod processing_block;
    #[path={rust_path(olr / "gain_calculator.rs")}] pub mod gain_calculator;
    #[path={rust_path(focused)}] pub mod interpret_object_metadata;
}} }}
fn main() {{ renderer::olr::interpret_object_metadata::run(); }}
""",
)
