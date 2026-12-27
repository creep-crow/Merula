// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Exercise the production Block and native source without loading a renderer,
//! ASIO DLL, network device, Python callback or foreign pool implementation.
#![allow(dead_code)]
#[path = "../src/dsp/convolution.rs"]
mod convolution;
#[path = "../src/dsp/limiter_control.rs"]
mod limiter_control;
#[path = "../src/output/output_pool.rs"]
mod output_pool;
#[path = "../src/dsp/output_processing.rs"]
mod output_processing;
#[path = "../src/simd.rs"]
mod simd;
pub(crate) use simd::has_avx2_fma;
