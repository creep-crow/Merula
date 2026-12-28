// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#![allow(
    clippy::missing_safety_doc,
    clippy::too_many_arguments,
    clippy::large_enum_variant
)]
#[path = "input/capture_input.rs"]
mod capture_input;
#[path = "input/compact_storage.rs"]
mod compact_storage;
#[path = "dsp/convolution.rs"]
mod convolution;
#[path = "dsp/joint.rs"]
mod joint;
#[path = "render/layouts.rs"]
mod layouts;
#[path = "dsp/limiter_control.rs"]
mod limiter_control;
#[path = "render/olr_input.rs"]
mod olr_input;
#[path = "output/output_pool.rs"]
mod output_pool;
#[path = "dsp/output_processing.rs"]
mod output_processing;
mod packet;
#[cfg(test)]
#[path = "input/pcm_sources.rs"]
mod pcm_sources;
#[path = "observability/raw_tap.rs"]
mod raw_tap;
#[path = "observability/recording.rs"]
mod recording;
#[path = "input/render_wake.rs"]
mod render_wake;
mod ring_queue;
#[cfg(test)]
mod rt_alloc;
mod simd;
#[path = "render/spatial_input.rs"]
mod spatial_input;
#[path = "input/unified_input.rs"]
mod unified_input;

pub(crate) use simd::has_avx2_fma;
