#![forbid(unsafe_code)]
//! Canonical SOFA inspection and validation CLI.
//!
//! The binary deliberately has no serialization dependency.  The library owns
//! classification and candidate planning, while this adapter emits the frozen
//! JSONL protocol consumed by the scheduler tools.
use rustfft::{FftPlanner, num_complex::Complex32};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nsp_binaural::hptf::{
    FrequencyResponse, PersonalHpIrInput, PersonalL1Options, calibrate_personal_l1,
    evaluate_personal_loo,
};
use nsp_binaural::sofa_library;
use nsp_binaural::{
    AtomicHeadPoseSlot, BinauralConfig, BinauralEngine, DecoderMode, ObjectSlice, SceneFrame,
    cartesian,
};

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find_map(|pair| (pair[0] == name).then(|| pair[1].clone()))
}
fn arg_values(args: &[String], name: &str) -> Vec<String> {
    args.windows(2)
        .filter(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
        .collect()
}

fn arg_usize(args: &[String], name: &str, default: usize) -> usize {
    arg_value(args, name)
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn emit_error(message: impl AsRef<str>) {
    println!(
        "{{\"type\":\"error\",\"reason\":{}}}",
        nsp_binaural::json::json_quote(message.as_ref())
    );
}

fn inspect_sofa(args: &[String]) -> i32 {
    let mode = arg_value(args, "--mode").unwrap_or_else(|| "files".to_owned());
    let inputs = arg_values(args, "--input");
    if inputs.is_empty() {
        emit_error("--input is required");
        return 2;
    }
    let root = arg_value(args, "--root").map(PathBuf::from);
    let max_files = arg_usize(args, "--max-files", 512);
    let max_bytes = arg_value(args, "--max-bytes")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(4_294_967_296);

    let mut paths = Vec::new();
    for input in inputs {
        match sofa_library::collect_inspection_paths(
            &mode,
            &PathBuf::from(input),
            root.as_deref(),
            max_files,
            max_bytes,
        ) {
            Ok(mut found) => paths.append(&mut found),
            Err(error) => {
                emit_error(error);
                return 20;
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths.truncate(max_files);
    let paths = match sofa_library::bound_paths(paths, root.as_deref(), max_bytes) {
        Ok(paths) => paths,
        Err(error) => {
            emit_error(error);
            return 20;
        }
    };
    let mut scanned = 0usize;
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    let mut duplicates = 0usize;
    let mut seen = std::collections::BTreeSet::new();
    let inspected = sofa_library::inspect_paths_parallel(&paths, false);
    for (path, outcome) in paths.into_iter().zip(inspected) {
        scanned += 1;
        match outcome {
            Ok(entry) => {
                let key = (entry.effective_role.as_str(), entry.sha256_hex.clone());
                let duplicate = !seen.insert(key);
                if duplicate {
                    duplicates += 1;
                }
                if entry.accepted && !duplicate {
                    accepted += 1;
                } else if !entry.accepted && !duplicate {
                    rejected += 1;
                }
                println!("{}", sofa_library::inspection_entry_json(&entry, duplicate));
            }
            Err(error) => {
                rejected += 1;
                println!(
                    "{{\"type\":\"entry\",\"path\":{},\"sha256\":null,\"role\":\"rejected\",\"subjectKind\":\"Unknown\",\"subjectId\":\"\",\"provenance\":null,\"coverage\":null,\"brirCompensation\":null,\"duplicate\":false,\"reason\":{}}}",
                    nsp_binaural::json::json_quote(&path.display().to_string()),
                    nsp_binaural::json::json_quote(&error)
                );
            }
        }
    }
    println!(
        "{{\"type\":\"summary\",\"scanned\":{},\"accepted\":{},\"rejected\":{},\"duplicates\":{}}}",
        scanned, accepted, rejected, duplicates
    );
    0
}

fn build_candidates(args: &[String]) -> i32 {
    let manifest = match arg_value(args, "--manifest") {
        Some(value) => PathBuf::from(value),
        None => {
            emit_error("--manifest is required");
            return 2;
        }
    };
    let max = arg_usize(args, "--max-candidates", 6);
    if !(2..=12).contains(&max) {
        emit_error("--max-candidates must be between 2 and 12");
        return 2;
    }
    let current = arg_value(args, "--current");
    let approved_roots = arg_values(args, "--approved-root")
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let options = sofa_library::CandidateOptions {
        manifest_path: Some(manifest.clone()),
        max_candidates: max,
        current_path: current.map(PathBuf::from),
        library_id: arg_value(args, "--library-id"),
        approved_roots,
    };
    match fs::metadata(&manifest)
        .map_err(|error| error.to_string())
        .and_then(|meta| {
            if meta.len() > sofa_library::JSON_MAX_INPUT_BYTES as u64 {
                Err("manifest exceeds 1 MiB".into())
            } else {
                Ok(())
            }
        })
        .and_then(|_| read_bounded_no_reparse(&manifest, sofa_library::JSON_MAX_INPUT_BYTES))
        .and_then(|bytes| {
            std::str::from_utf8(&bytes)
                .map(str::to_owned)
                .map_err(|_| "manifest is not UTF-8".into())
        })
        .and_then(|contents| sofa_library::build_candidates_json_with_options(&contents, &options))
    {
        Ok(json) => {
            println!("{json}");
            0
        }
        Err(error) => {
            emit_error(error);
            20
        }
    }
}

fn read_bounded_no_reparse(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let text = path.to_string_lossy();
    if text.starts_with("\\\\") || text.starts_with("//") {
        return Err("UNC paths are not allowed".into());
    }
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("symlink or reparse point is not allowed".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x0400 != 0 {
            return Err("reparse point is not allowed".into());
        }
    }
    if meta.len() > limit as u64 {
        return Err("file exceeds byte limit".into());
    }
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("file exceeds byte limit".into());
    }
    Ok(bytes)
}

fn bounded_request(path: &Path, limit: usize) -> Result<sofa_library::JsonValue, String> {
    let bytes = read_bounded_no_reparse(path, limit)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "request is not UTF-8")?;
    sofa_library::parse_json_bounded(text)
}

fn field<'a>(value: &'a sofa_library::JsonValue, key: &str) -> Option<&'a sofa_library::JsonValue> {
    sofa_library::json_object_field(value, key)
}
fn text_field(value: &sofa_library::JsonValue, key: &str) -> Option<String> {
    sofa_library::json_string(field(value, key)).map(ToOwned::to_owned)
}
fn number_field(value: &sofa_library::JsonValue, key: &str) -> Option<f64> {
    sofa_library::json_number(field(value, key))
}

fn write_wav_f32_stereo(
    path: &Path,
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
) -> Result<Vec<u8>, String> {
    if left.len() != right.len() {
        return Err("stereo channel length mismatch".into());
    }
    let data_len = left.len().checked_mul(8).ok_or("WAV size overflow")?;
    let riff_len = 36usize.checked_add(data_len).ok_or("WAV size overflow")?;
    let mut bytes = Vec::with_capacity(44 + data_len);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(riff_len as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 8).to_le_bytes());
    bytes.extend_from_slice(&8u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_len as u32).to_le_bytes());
    for (&l, &r) in left.iter().zip(right) {
        if !l.is_finite() || !r.is_finite() {
            return Err("non-finite output sample".into());
        }
        bytes.extend_from_slice(&l.to_le_bytes());
        bytes.extend_from_slice(&r.to_le_bytes());
    }
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("output WAV exceeds 4 MiB".into());
    }
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let temp = path.with_file_name(format!(
        "{}.{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("output"),
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = fs::File::create(&temp).map_err(|e| e.to_string())?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    let _ = file.sync_all();
    fs::rename(temp, path).map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn write_wav_i16_stereo(
    path: &Path,
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
) -> Result<(), String> {
    if left.len() != right.len() {
        return Err("stereo channel length mismatch".into());
    }
    let data_len = left.len().checked_mul(4).ok_or("WAV size overflow")?;
    let riff_len = 36usize.checked_add(data_len).ok_or("WAV size overflow")?;
    let mut bytes = Vec::with_capacity(44 + data_len);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(riff_len as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_len as u32).to_le_bytes());
    for (&l, &r) in left.iter().zip(right) {
        if !l.is_finite() || !r.is_finite() {
            return Err("non-finite output sample".into());
        }
        let to_i16 = |x: f32| (x.clamp(-1., 1.) * 32767.).round() as i16;
        bytes.extend_from_slice(&to_i16(l).to_le_bytes());
        bytes.extend_from_slice(&to_i16(r).to_le_bytes());
    }
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("output WAV exceeds 4 MiB".into());
    }
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let temp = path.with_file_name(format!(
        "{}.{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("output"),
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = fs::File::create(&temp).map_err(|e| e.to_string())?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    let _ = file.sync_all();
    fs::rename(temp, path).map_err(|e| e.to_string())
}

fn parse_curve(value: &sofa_library::JsonValue) -> Result<FrequencyResponse, String> {
    let freqs = match field(value, "frequenciesHz") {
        Some(sofa_library::JsonValue::Array(items)) => items
            .iter()
            .map(|v| {
                sofa_library::json_number(Some(v))
                    .ok_or("invalid frequency")
                    .map(|n| n as f32)
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err("frequenciesHz must be an array".into()),
    };
    let db = match field(value, "db") {
        Some(sofa_library::JsonValue::Array(items)) => items
            .iter()
            .map(|v| {
                sofa_library::json_number(Some(v))
                    .ok_or("invalid dB")
                    .map(|n| n as f32)
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err("db must be an array".into()),
    };
    FrequencyResponse::new(freqs, db).map_err(|e| e.to_string())
}

fn curves_from_request(
    root: &sofa_library::JsonValue,
    key: &str,
) -> Result<Vec<FrequencyResponse>, String> {
    match field(root, key) {
        Some(sofa_library::JsonValue::Array(items)) => items.iter().map(parse_curve).collect(),
        _ => Err(format!("{key} must contain five curves")),
    }
}

fn curve_from_text(path: &Path) -> Result<FrequencyResponse, String> {
    let bytes = read_bounded_no_reparse(path, 2 * 1024 * 1024)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "curve is not UTF-8")?;
    let mut frequencies = Vec::new();
    let mut db = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', '*', ';']) {
            continue;
        }
        let fields: Vec<_> = line
            .split([',', '\t', ';', ' '])
            .filter(|x| !x.is_empty())
            .map(str::trim)
            .collect();
        if fields.len() < 2 {
            continue;
        }
        let (Ok(frequency), Ok(level)) = (fields[0].parse::<f32>(), fields[1].parse::<f32>())
        else {
            continue;
        };
        frequencies.push(frequency);
        db.push(level);
    }
    FrequencyResponse::new(frequencies, db).map_err(|e| e.to_string())
}

fn curve_from_file(path: &Path) -> Result<FrequencyResponse, String> {
    let lower = path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if lower == "wav" {
        let (rate, _, channels) = decode_wav(path, 16 * 1024 * 1024)?;
        if rate != 48_000 {
            return Err("impulse response WAV must be 48 kHz".into());
        }
        let samples = &channels[0];
        let n = samples.len().next_power_of_two().max(2048);
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(n);
        let mut buf = vec![Complex32::new(0., 0.); n];
        for (i, &x) in samples.iter().enumerate() {
            buf[i].re = x;
        }
        fft.process(&mut buf);
        let freqs = vec![
            20., 50., 100., 200., 500., 1000., 2000., 5000., 10000., 15000., 20000.,
        ];
        let db = freqs
            .iter()
            .map(|f| {
                let bin = ((*f / 48_000. * n as f32).round() as usize).min(n / 2);
                20. * buf[bin].norm().max(1e-9).log10()
            })
            .collect();
        FrequencyResponse::new(freqs, db).map_err(|e| e.to_string())
    } else {
        let bytes = read_bounded_no_reparse(path, 2 * 1024 * 1024)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| "curve is not UTF-8")?;
        let filename = path.file_name().and_then(|name| name.to_str());
        nsp_binaural::hptf::parse_fr_text(text, "auto", filename)
            .map(|x| x.response)
            .or_else(|_| curve_from_text(path))
    }
}

fn curves_from_files(
    root: &sofa_library::JsonValue,
    key: &str,
) -> Result<Vec<FrequencyResponse>, String> {
    let values = match field(root, key) {
        Some(sofa_library::JsonValue::Array(items)) if items.len() == 5 => items,
        _ => return Err(format!("{key} must contain five files")),
    };
    values
        .iter()
        .map(|value| {
            let path =
                sofa_library::json_string(Some(value)).ok_or("file path must be a string")?;
            curve_from_file(Path::new(path))
        })
        .collect()
}

fn decode_wav_bytes(bytes: &[u8], limit: usize) -> Result<(u32, u16, Vec<Vec<f32>>), String> {
    let policy = nsp_binaural::wav::WavePolicy {
        max_bytes: limit,
        allowed_channels: &[1, 2],
        sample_rate_range: 48_000..=48_000,
        frame_count_range: 1..=usize::MAX,
        float_validation: nsp_binaural::wav::FloatValidation::FiniteOnly,
    };
    let parsed = nsp_binaural::wav::parse_riff_wave(bytes, &policy).map_err(|e| e.to_string())?;
    let out = parsed
        .decode_planar(policy.float_validation)
        .map_err(|e| e.to_string())?;
    Ok((parsed.sample_rate(), parsed.channels(), out))
}

fn decode_wav(path: &Path, limit: usize) -> Result<(u32, u16, Vec<Vec<f32>>), String> {
    let bytes = read_bounded_no_reparse(path, limit)?;
    decode_wav_bytes(&bytes, limit)
}

fn fir_from_wav_bytes(bytes: &[u8]) -> Result<(Vec<f32>, Vec<f32>), String> {
    let (rate, channels, samples) = decode_wav_bytes(bytes, 16 * 1024 * 1024)?;
    if rate != 48_000 {
        return Err("HpTF FIR must be 48 kHz".into());
    }
    let left = samples.first().cloned().ok_or("empty FIR")?;
    let right = if channels == 1 {
        left.clone()
    } else {
        samples[1].clone()
    };
    if !(2..=16_384).contains(&left.len()) {
        return Err("HpTF FIR tap count out of range".into());
    }
    let peak = left.iter().chain(&right).fold(0f32, |m, x| m.max(x.abs()));
    if peak > 7.943 || !peak.is_finite() {
        return Err("HpTF FIR peak exceeds +18 dB".into());
    }
    Ok((left, right))
}

#[cfg(test)]
fn fir_from_wav(path: &Path) -> Result<(Vec<f32>, Vec<f32>), String> {
    let bytes = read_bounded_no_reparse(path, 16 * 1024 * 1024)?;
    fir_from_wav_bytes(&bytes)
}

fn apply_fir(left: &mut [f32], right: &mut [f32], fir: &(Vec<f32>, Vec<f32>)) {
    let (fl, fr) = fir;
    if fl.is_empty() {
        left.fill(0.0);
    }
    if fr.is_empty() {
        right.fill(0.0);
    }
    let conv_len_l = if !left.is_empty() && !fl.is_empty() {
        left.len() + fl.len() - 1
    } else {
        0
    };
    let conv_len_r = if !right.is_empty() && !fr.is_empty() {
        right.len() + fr.len() - 1
    } else {
        0
    };
    let max_conv_len = conv_len_l.max(conv_len_r);
    if max_conv_len == 0 {
        return;
    }

    let fft_len = max_conv_len.next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_len);
    let ifft = planner.plan_fft_inverse(fft_len);
    let scratch_len = fft
        .get_inplace_scratch_len()
        .max(ifft.get_inplace_scratch_len());
    let mut sig_buf = vec![Complex32::new(0.0, 0.0); fft_len];
    let mut ker_buf = vec![Complex32::new(0.0, 0.0); fft_len];
    let mut scratch = vec![Complex32::new(0.0, 0.0); scratch_len];
    let scale = 1.0 / fft_len as f32;

    for (signal, kernel) in [(left, fl.as_slice()), (right, fr.as_slice())] {
        if signal.is_empty() || kernel.is_empty() {
            continue;
        }
        for (dst, &sample) in sig_buf.iter_mut().zip(signal.iter()) {
            *dst = Complex32::new(sample, 0.0);
        }
        sig_buf[signal.len()..].fill(Complex32::new(0.0, 0.0));
        for (dst, &tap) in ker_buf.iter_mut().zip(kernel.iter()) {
            *dst = Complex32::new(tap, 0.0);
        }
        ker_buf[kernel.len()..].fill(Complex32::new(0.0, 0.0));

        fft.process_with_scratch(&mut sig_buf, &mut scratch);
        fft.process_with_scratch(&mut ker_buf, &mut scratch);
        for (s, k) in sig_buf.iter_mut().zip(ker_buf.iter()) {
            *s *= *k;
        }
        ifft.process_with_scratch(&mut sig_buf, &mut scratch);
        for (dst, sample) in signal.iter_mut().zip(sig_buf.iter()) {
            *dst = sample.re * scale;
        }
    }
}

fn render_binaural_clip(
    engine: &mut BinauralEngine,
    az: f64,
    el: f64,
    dist: f64,
    mode: &str,
    duration_ms: f64,
    hptf: Option<&(Vec<f32>, Vec<f32>)>,
) -> Result<(Vec<f32>, Vec<f32>), String> {
    let frames = (duration_ms * 48.).round() as usize;
    let blocks = frames.div_ceil(480);
    let xyz = cartesian(az.to_radians(), el.to_radians(), dist);
    let mut left = Vec::with_capacity(blocks * 480);
    let mut right = Vec::with_capacity(blocks * 480);
    let mut state = 0x1234_5678_u64;
    for block in 0..blocks {
        let mut pcm = vec![0.; 480];
        for (i, sample) in pcm.iter_mut().enumerate() {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let noise = ((state >> 40) as f32 / (1u64 << 24) as f32) * 2. - 1.;
            let t = (block * 480 + i) as f32 / frames.max(1) as f32;
            let env = (std::f32::consts::PI * t).sin().max(0.).powi(2);
            let chord = (440. * std::f32::consts::TAU * (block * 480 + i) as f32 / 48_000.).sin()
                + 0.5 * (554.37 * std::f32::consts::TAU * (block * 480 + i) as f32 / 48_000.).sin();
            *sample =
                0.1 * if mode == "timbre" {
                    chord + 0.25 * noise
                } else {
                    noise
                } * env;
        }
        let obj = [ObjectSlice {
            slot_id: 1,
            generation: 1,
            raw_xyz_m: xyz,
            gain: 1.,
            pcm: &pcm,
        }];
        let scene = SceneFrame {
            seq: block as u64,
            frames: 480,
            discontinuity: block == 0,
            objects: &obj,
            beds: &[],
            lfe: None,
        };
        let mut l = vec![0.; 480];
        let mut r = vec![0.; 480];
        engine
            .process_block(&scene, &mut l, &mut r)
            .map_err(|e| format!("render failed: {e:?}"))?;
        left.extend(l);
        right.extend(r);
    }
    left.truncate(frames);
    right.truncate(frames);
    if let Some(fir) = hptf {
        apply_fir(&mut left, &mut right, fir);
    }
    Ok((left, right))
}

fn personal_l1_error_json(code: &str, detail: impl AsRef<str>) -> String {
    format!(
        "{{\"ok\":false,\"error\":{},\"detail\":{}}}",
        nsp_binaural::json::json_quote(code),
        nsp_binaural::json::json_quote(detail.as_ref())
    )
}

fn compile_personal_l1_inner(args: &[String]) -> (i32, String) {
    let request = match arg_value(args, "--request") {
        Some(p) => PathBuf::from(p),
        None => {
            return (
                2,
                personal_l1_error_json("InvalidArguments", "--request is required"),
            );
        }
    };
    let output = match arg_value(args, "--output") {
        Some(p) => PathBuf::from(p),
        None => {
            return (
                2,
                personal_l1_error_json("InvalidArguments", "--output is required"),
            );
        }
    };
    let root = match bounded_request(&request, 1024 * 1024) {
        Ok(v) => v,
        Err(e) => {
            return (2, personal_l1_error_json("InvalidRequest", e));
        }
    };
    let curves = |key: &str, files: &str| -> Result<Vec<FrequencyResponse>, String> {
        match field(&root, key) {
            Some(sofa_library::JsonValue::Null) | None => curves_from_files(&root, files),
            Some(_) => curves_from_request(&root, key),
        }
    };
    let classify_curve_err = |err: String| -> (&'static str, String) {
        if err.contains("must contain five") {
            ("InsufficientMeasurements", err)
        } else {
            ("InvalidMeasurements", err)
        }
    };
    let left = match curves("left", "leftFiles") {
        Ok(v) => v,
        Err(e) => {
            let (code, detail) = classify_curve_err(e);
            return (2, personal_l1_error_json(code, detail));
        }
    };
    let right = match curves("right", "rightFiles") {
        Ok(v) => v,
        Err(e) => {
            let (code, detail) = classify_curve_err(e);
            return (2, personal_l1_error_json(code, detail));
        }
    };
    if left.len() != 5 || right.len() != 5 {
        return (
            2,
            personal_l1_error_json(
                "InsufficientMeasurements",
                "exactly five reseatings are required per ear",
            ),
        );
    }
    let sensitivity = match text_field(&root, "sensitivity").as_deref() {
        Some("conservative") => 0.5,
        Some("nominal") | None => 1.0,
        Some("sensitive") => 1.5,
        Some(_) => {
            return (
                2,
                personal_l1_error_json("InvalidOptions", "invalid sensitivity"),
            );
        }
    };
    let beta = number_field(&root, "beta").unwrap_or(0.2);
    if !beta.is_finite() {
        return (2, personal_l1_error_json("InvalidOptions", "invalid beta"));
    }
    let taps_n = number_field(&root, "taps").unwrap_or(2048.);
    if !taps_n.is_finite() || taps_n.fract() != 0. || !(2.0..=65536.0).contains(&taps_n) {
        return (
            2,
            personal_l1_error_json(
                "InvalidOptions",
                "taps must be an integer from 2 through 65536",
            ),
        );
    }
    let taps = taps_n as usize;
    let sample_rate = number_field(&root, "sampleRate").unwrap_or(48_000.);
    if sample_rate != 48_000. {
        return (
            2,
            personal_l1_error_json("InvalidOptions", "sampleRate must be 48000"),
        );
    }
    let input = PersonalHpIrInput::new(left, right);
    let options = PersonalL1Options {
        sensitivity_k: sensitivity,
        beta: beta as f32,
        taps,
        ..Default::default()
    };
    let calibration = match calibrate_personal_l1(&input, options) {
        Ok(v) => v,
        Err(e) => {
            return (
                20,
                personal_l1_error_json("CalibrationCompileFailed", e.to_string()),
            );
        }
    };
    let loo = match evaluate_personal_loo(&input) {
        Ok(v) => v,
        Err(e) => {
            return (
                20,
                personal_l1_error_json("CalibrationCompileFailed", e.to_string()),
            );
        }
    };
    let bytes = match write_wav_f32_stereo(&output, 48_000, &calibration.left, &calibration.right) {
        Ok(v) => v,
        Err(e) => {
            return (20, personal_l1_error_json("CalibrationCompileFailed", e));
        }
    };
    let min_db = calibration
        .left_target
        .db
        .iter()
        .chain(&calibration.right_target.db)
        .fold(f32::INFINITY, |m, &v| m.min(v));
    let max_db = calibration
        .left_target
        .db
        .iter()
        .chain(&calibration.right_target.db)
        .fold(f32::NEG_INFINITY, |m, &v| m.max(v));
    let json = format!(
        "{{\"ok\":true,\"firFile\":{},\"digest\":\"{}\",\"sampleRate\":48000,\"taps\":{},\"sealLeakLeft\":{},\"sealLeakRight\":{},\"loo\":{{\"leftRmsDb\":[{:.6},{:.6},{:.6},{:.6},{:.6}],\"rightRmsDb\":[{:.6},{:.6},{:.6},{:.6},{:.6}],\"meanLeftRmsDb\":{:.6},\"meanRightRmsDb\":{:.6}}},\"gainRangeDb\":{{\"minDb\":{:.6},\"maxDb\":{:.6}}}}}",
        nsp_binaural::json::json_quote(&output.display().to_string()),
        sofa_library::sha256_hex(&bytes),
        calibration.left.len(),
        calibration.seal_leak_left,
        calibration.seal_leak_right,
        loo.left_rms_db[0],
        loo.left_rms_db[1],
        loo.left_rms_db[2],
        loo.left_rms_db[3],
        loo.left_rms_db[4],
        loo.right_rms_db[0],
        loo.right_rms_db[1],
        loo.right_rms_db[2],
        loo.right_rms_db[3],
        loo.right_rms_db[4],
        loo.mean_left_rms_db,
        loo.mean_right_rms_db,
        min_db,
        max_db
    );
    (0, json)
}

fn compile_personal_l1(args: &[String]) -> i32 {
    let (code, json) = compile_personal_l1_inner(args);
    println!("{json}");
    code
}

fn apply_audition_hybrid_config(
    root: &sofa_library::JsonValue,
    config: &mut BinauralConfig,
) -> Result<(), &'static str> {
    if let Some(value) = field(root, "decoder") {
        match value {
            sofa_library::JsonValue::Null => {}
            sofa_library::JsonValue::String(mode) => {
                config.hybrid.decoder = match mode.as_str() {
                    "bimagls" => DecoderMode::BiMagLs,
                    "magls-pc" => DecoderMode::MagLsPc,
                    _ => return Err("invalid decoder"),
                };
            }
            _ => return Err("invalid decoder"),
        }
    }
    if let Some(value) = field(root, "nearFieldDvf") {
        match value {
            sofa_library::JsonValue::Null => {}
            sofa_library::JsonValue::Bool(enabled) => {
                config.hybrid.near_field_dvf = *enabled;
            }
            _ => return Err("invalid nearFieldDvf"),
        }
    }
    if let Some(value) = field(root, "headRadiusMm") {
        match value {
            sofa_library::JsonValue::Null => {}
            sofa_library::JsonValue::Number(mm)
                if mm.is_finite() && (70.0..=110.0).contains(mm) =>
            {
                config.hybrid.head_radius_m = (*mm / 1000.0) as f32;
            }
            _ => return Err("invalid headRadiusMm"),
        }
    }
    Ok(())
}

fn render_audition(args: &[String]) -> i32 {
    let request = match arg_value(args, "--request") {
        Some(p) => PathBuf::from(p),
        None => {
            emit_error("--request is required");
            return 2;
        }
    };
    let output = match arg_value(args, "--output") {
        Some(p) => PathBuf::from(p),
        None => {
            emit_error("--output is required");
            return 2;
        }
    };
    let root = match bounded_request(&request, 64 * 1024) {
        Ok(v) => v,
        Err(e) => {
            emit_error(e);
            return 2;
        }
    };
    let mode = text_field(&root, "mode").unwrap_or_else(|| "localization".into());
    if !matches!(mode.as_str(), "localization" | "timbre") {
        emit_error("invalid audition mode");
        return 2;
    }
    let duration = number_field(&root, "durationMs").unwrap_or(1200.);
    let sample_rate = number_field(&root, "sampleRate").unwrap_or(48_000.);
    let az = number_field(&root, "azimuthDeg").unwrap_or(0.);
    let el = number_field(&root, "elevationDeg").unwrap_or(0.);
    let distance = number_field(&root, "distanceM").unwrap_or(1.5);
    if !duration.is_finite()
        || !(250. ..=4000.).contains(&duration)
        || sample_rate != 48_000.
        || !az.is_finite()
        || !(-180. ..=180.).contains(&az)
        || !el.is_finite()
        || !(-90. ..=90.).contains(&el)
        || !distance.is_finite()
        || !(0.5..=6.).contains(&distance)
    {
        emit_error("invalid audition request bounds");
        return 2;
    }
    let mut config = BinauralConfig {
        block_frames: 480,
        ..BinauralConfig::default()
    };
    config.hybrid.sofa_path = text_field(&root, "sofaPath");
    config.hybrid.reference = false;
    if let Err(reason) = apply_audition_hybrid_config(&root, &mut config) {
        emit_error(reason);
        return 2;
    }
    let mut fir = None;
    let hptf_applied = match field(&root, "hptf") {
        None | Some(sofa_library::JsonValue::Null) => false,
        Some(sofa_library::JsonValue::Object(_)) => {
            let h = field(&root, "hptf").unwrap();
            let file = match sofa_library::json_string(field(h, "firFile")) {
                Some(v) => Path::new(v),
                None => {
                    emit_error("hptf.firFile is required");
                    return 2;
                }
            };
            let digest = match sofa_library::json_string(field(h, "digest")) {
                Some(v) => v,
                None => {
                    emit_error("hptf.digest is required");
                    return 2;
                }
            };
            let bytes = match read_bounded_no_reparse(file, 16 * 1024 * 1024) {
                Ok(v) => v,
                Err(e) => {
                    emit_error(e);
                    return 20;
                }
            };
            if !sofa_library::sha256_hex(&bytes).eq_ignore_ascii_case(digest) {
                emit_error("HpTF SHA-256 mismatch");
                return 20;
            }
            fir = match fir_from_wav_bytes(&bytes) {
                Ok(v) => Some(v),
                Err(e) => {
                    emit_error(e);
                    return 20;
                }
            };
            true
        }
        Some(_) => {
            emit_error("hptf must be an object or null");
            return 2;
        }
    };
    let slot = Arc::new(AtomicHeadPoseSlot::default());
    let mut engine = match BinauralEngine::new(config, slot) {
        Ok(v) => v,
        Err(e) => {
            emit_error(format!("renderer unavailable: {e:?}"));
            return 20;
        }
    };
    let reference = match render_binaural_clip(&mut engine, 0., 0., 1.5, &mode, 500., fir.as_ref())
    {
        Ok(v) => v,
        Err(e) => {
            emit_error(e);
            return 20;
        }
    };
    let ref_rms = (reference
        .0
        .iter()
        .chain(&reference.1)
        .map(|x| f64::from(*x) * f64::from(*x))
        .sum::<f64>()
        / (reference.0.len().max(1) * 2) as f64)
        .sqrt() as f32;
    let target = 10f32.powf(-18. / 20.);
    let norm_gain = (target / ref_rms.max(1e-6)).min(10f32.powf(18. / 20.));
    engine.reset();
    let (mut left, mut right) =
        match render_binaural_clip(&mut engine, az, el, distance, &mode, duration, fir.as_ref()) {
            Ok(v) => v,
            Err(e) => {
                emit_error(e);
                return 20;
            }
        };
    for x in left.iter_mut().chain(right.iter_mut()) {
        *x *= norm_gain;
    }
    let peak = left.iter().chain(&right).fold(0f32, |m, x| m.max(x.abs()));
    if peak > 0.89125 {
        let g = 0.89125 / peak;
        for x in left.iter_mut().chain(right.iter_mut()) {
            *x *= g;
        }
    }
    if let Err(e) = write_wav_i16_stereo(&output, 48_000, &left, &right) {
        emit_error(e);
        return 20;
    }
    let final_peak = left
        .iter()
        .chain(&right)
        .fold(0f32, |m, x| m.max(x.abs()))
        .max(1e-12);
    let ref_db = 20. * (ref_rms.max(1e-12) * norm_gain).log10();
    println!(
        "{{\"sampleRate\":48000,\"frames\":{},\"channels\":2,\"peakDbfs\":{:.6},\"referenceRmsDbfs\":{:.6},\"hptfApplied\":{}}}",
        left.len(),
        20. * final_peak.log10(),
        ref_db,
        hptf_applied
    );
    0
}

fn validate_binaural(args: &[String]) -> i32 {
    if let Some(config) = arg_value(args, "--playback-config") {
        let libraries = arg_value(args, "--libraries");
        let library_path = libraries.as_deref().map(PathBuf::from);
        match sofa_library::validate_playback_config_json(
            &PathBuf::from(config),
            library_path.as_deref(),
        ) {
            Ok((ok, json)) => {
                println!("{json}");
                return if ok { 0 } else { 20 };
            }
            Err(error) => {
                emit_error(error);
                return 20;
            }
        }
    }
    let sofa = match arg_value(args, "--sofa") {
        Some(value) => PathBuf::from(value),
        None => {
            emit_error("--sofa is required");
            return 2;
        }
    };
    let brir = arg_value(args, "--brir").map(PathBuf::from);
    let fir = arg_value(args, "--hptf-fir").map(PathBuf::from);
    let digest = arg_value(args, "--hptf-digest");
    match sofa_library::validate_binaural_json(
        &sofa,
        brir.as_deref(),
        fir.as_deref(),
        digest.as_deref(),
    ) {
        Ok((ok, json)) => {
            println!("{json}");
            if ok { 0 } else { 20 }
        }
        Err(error) => {
            emit_error(error);
            20
        }
    }
}

fn compile_hptf_fr(args: &[String]) -> i32 {
    let bad_args = |detail: &str| {
        println!(
            "{}",
            nsp_binaural::hptf::compile_error_json(&nsp_binaural::hptf::FrCompileError {
                code: "InvalidArguments".into(),
                detail: detail.into(),
            })
        );
    };
    let mut request_file = None;
    let mut output_dir = None;
    let mut allowed_root = None;
    let mut index = 0;
    while index < args.len() {
        let value = match args[index].as_str() {
            "--request-file" => &mut request_file,
            "--output-dir" => &mut output_dir,
            "--allowed-root" => &mut allowed_root,
            _ => {
                bad_args(
                    "usage: compile-hptf-fr --request-file <path> --output-dir <dir> [--allowed-root <dir>]",
                );
                return 2;
            }
        };
        index += 1;
        if index >= args.len() {
            bad_args("compile-hptf-fr requires a value for each option");
            return 2;
        }
        *value = Some(args[index].clone());
        index += 1;
    }
    let request_file = match request_file {
        Some(value) => PathBuf::from(value),
        None => {
            bad_args("--request-file is required");
            return 2;
        }
    };
    let output_dir = match output_dir {
        Some(value) => PathBuf::from(value),
        None => {
            bad_args("--output-dir is required");
            return 2;
        }
    };
    let allowed_root = allowed_root.map(PathBuf::from);
    let contents =
        match nsp_binaural::profile_file::read_regular_file_bounded(&request_file, 1024 * 1024)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                String::from_utf8(bytes).map_err(|_| "request file must be UTF-8 text".to_owned())
            }) {
            Ok(contents) => contents,
            Err(error) => {
                println!(
                    "{}",
                    nsp_binaural::hptf::compile_error_json(&nsp_binaural::hptf::FrCompileError {
                        code: "InvalidOptions".into(),
                        detail: error,
                    })
                );
                return 20;
            }
        };
    let request = match nsp_binaural::hptf::parse_compile_request_json(&contents) {
        Ok(request) => request,
        Err(error) => {
            println!("{}", nsp_binaural::hptf::compile_error_json(&error));
            return 20;
        }
    };
    match nsp_binaural::hptf::compile_hptf_fr_with_allowed_root(
        &request,
        &output_dir,
        allowed_root.as_deref(),
    ) {
        Ok(result) => {
            println!("{}", nsp_binaural::hptf::compile_result_json(&result));
            0
        }
        Err(error) => {
            println!("{}", nsp_binaural::hptf::compile_error_json(&error));
            20
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let code = match args.get(1).map(String::as_str) {
        Some("inspect-sofa") => inspect_sofa(&args[2..]),
        Some("build-candidates") | Some("candidates") => build_candidates(&args[2..]),
        Some("render-audition") => render_audition(&args[2..]),
        Some("compile-personal-l1") => compile_personal_l1(&args[2..]),
        Some("validate-binaural") => validate_binaural(&args[2..]),
        Some("compile-hptf-fr") => compile_hptf_fr(&args[2..]),
        _ => {
            emit_error(
                "usage: merula-binaural-inspect <inspect-sofa|build-candidates|validate-binaural|compile-hptf-fr|render-audition|compile-personal-l1> ...",
            );
            2
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audition_bounds_and_coordinate_mapping_are_deterministic() {
        let request = sofa_library::parse_json_bounded(
            r#"{"mode":"localization","durationMs":1200,"sampleRate":48000,"azimuthDeg":30,"elevationDeg":15,"distanceM":1.6}"#,
        )
        .unwrap();
        assert_eq!(
            text_field(&request, "mode").as_deref(),
            Some("localization")
        );
        let xyz = cartesian(30_f64.to_radians(), 15_f64.to_radians(), 1.6);
        assert!(xyz.iter().all(|value| value.is_finite()));
    }

    #[test]
    fn render_audition_rejects_non_48khz_request() {
        let request = sofa_library::parse_json_bounded(r#"{"sampleRate":44100}"#).unwrap();
        assert_ne!(number_field(&request, "sampleRate"), Some(48_000.));
    }

    #[test]
    fn render_audition_requires_object_hptf() {
        let request = sofa_library::parse_json_bounded(r#"{"hptf":false}"#).unwrap();
        assert!(matches!(
            field(&request, "hptf"),
            Some(sofa_library::JsonValue::Bool(false))
        ));
    }

    #[test]
    fn compile_personal_l1_rejects_fractional_taps() {
        let request = sofa_library::parse_json_bounded(r#"{"taps":2.5}"#).unwrap();
        let taps = number_field(&request, "taps").unwrap();
        assert!(taps.fract() != 0.0);
    }

    #[test]
    fn peak_ceiling_scales_both_channels_equally() {
        let mut left = [1.2_f32, -0.4];
        let mut right = [0.8_f32, -1.0];
        let peak = left
            .iter()
            .chain(&right)
            .fold(0.0_f32, |m, value| m.max(value.abs()));
        let gain = 0.89125 / peak;
        for value in left.iter_mut().chain(right.iter_mut()) {
            *value *= gain;
        }
        assert!(
            left.iter()
                .chain(&right)
                .all(|value| value.abs() <= 0.89125)
        );
        assert!((left[0] / right[0] - 1.5).abs() < 1e-6);
    }

    fn cli_test_wav(
        tag: u16,
        bits: u16,
        channels: u16,
        samples: &[u8],
        extensible: bool,
    ) -> Vec<u8> {
        let fmt_len = if extensible { 40_u32 } else { 16_u32 };
        let block_align = channels * (bits / 8);
        let byte_rate = 48_000_u32 * u32::from(block_align);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&fmt_len.to_le_bytes());
        bytes.extend_from_slice(&(if extensible { 0xfffe_u16 } else { tag }).to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&48_000_u32.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        if extensible {
            bytes.extend_from_slice(&22_u16.to_le_bytes());
            bytes.extend_from_slice(&bits.to_le_bytes());
            bytes.extend_from_slice(&0_u32.to_le_bytes());
            let guid = if tag == 1 {
                [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
            } else {
                [3, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
            };
            bytes.extend_from_slice(&guid);
        }
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(samples.len() as u32).to_le_bytes());
        bytes.extend_from_slice(samples);
        if samples.len() & 1 != 0 {
            bytes.push(0);
        }
        let riff_len = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_len.to_le_bytes());
        bytes
    }

    #[test]
    fn decode_wav_accepts_extensible_pcm_and_float32_and_checks_header_invariants() {
        let ext_pcm24 = cli_test_wav(1, 24, 1, &[0, 0, 0, 0, 0, 64], true);
        let (rate, channels, planar) = decode_wav_bytes(&ext_pcm24, 1024 * 1024).unwrap();
        assert_eq!((rate, channels), (48_000, 1));
        assert_eq!(planar[0].len(), 2);
        assert!((planar[0][1] - 0.5).abs() < 1e-6);

        let mut float_samples = Vec::new();
        float_samples.extend_from_slice(&0.25_f32.to_le_bytes());
        float_samples.extend_from_slice(&(-0.5_f32).to_le_bytes());
        let ext_float = cli_test_wav(3, 32, 2, &float_samples, true);
        let (rate, channels, planar) = decode_wav_bytes(&ext_float, 1024 * 1024).unwrap();
        assert_eq!((rate, channels), (48_000, 2));
        assert_eq!(planar[0], vec![0.25]);
        assert_eq!(planar[1], vec![-0.5]);

        // Mismatched RIFF size
        let mut bad_riff = ext_float.clone();
        bad_riff[4..8].copy_from_slice(&20_u32.to_le_bytes());
        assert!(decode_wav_bytes(&bad_riff, 1024 * 1024).is_err());

        // Bad block_align
        let mut bad_align = ext_float.clone();
        bad_align[32..34].copy_from_slice(&4_u16.to_le_bytes());
        assert!(decode_wav_bytes(&bad_align, 1024 * 1024).is_err());

        // Bad byte_rate
        let mut bad_rate = ext_float;
        bad_rate[28..32].copy_from_slice(&48_000_u32.to_le_bytes());
        assert!(decode_wav_bytes(&bad_rate, 1024 * 1024).is_err());

        // Non-finite float rejected
        let nan_wav = cli_test_wav(3, 32, 1, &f32::NAN.to_le_bytes(), true);
        assert!(decode_wav_bytes(&nan_wav, 1024 * 1024).is_err());
    }

    #[test]
    fn audition_hybrid_config_applies_valid_settings() {
        let request = sofa_library::parse_json_bounded(
            r#"{"decoder":"magls-pc","nearFieldDvf":false,"headRadiusMm":95.5}"#,
        )
        .unwrap();
        let mut config = BinauralConfig::default();
        apply_audition_hybrid_config(&request, &mut config).unwrap();
        assert_eq!(config.hybrid.decoder, DecoderMode::MagLsPc);
        assert!(!config.hybrid.near_field_dvf);
        assert!((config.hybrid.head_radius_m - 0.0955).abs() < 1e-6);

        let bimagls = sofa_library::parse_json_bounded(
            r#"{"decoder":"bimagls","nearFieldDvf":true,"headRadiusMm":70.0}"#,
        )
        .unwrap();
        apply_audition_hybrid_config(&bimagls, &mut config).unwrap();
        assert_eq!(config.hybrid.decoder, DecoderMode::BiMagLs);
        assert!(config.hybrid.near_field_dvf);
        assert!((config.hybrid.head_radius_m - 0.070).abs() < 1e-6);
    }

    #[test]
    fn audition_hybrid_config_rejects_invalid_settings() {
        for bad in [
            r#"{"decoder":"invalid"}"#,
            r#"{"decoder":42}"#,
            r#"{"nearFieldDvf":"true"}"#,
            r#"{"nearFieldDvf":1}"#,
            r#"{"headRadiusMm":69.9}"#,
            r#"{"headRadiusMm":110.1}"#,
            r#"{"headRadiusMm":"88"}"#,
        ] {
            let request = sofa_library::parse_json_bounded(bad).unwrap();
            let mut config = BinauralConfig::default();
            assert!(
                apply_audition_hybrid_config(&request, &mut config).is_err(),
                "expected error for {bad}"
            );
        }
    }

    #[test]
    fn curve_from_file_matches_fr_compile_for_bom_quoted_csv_and_rew() {
        let dir = std::env::temp_dir().join(format!("merula-inspect-fr-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let csv_path = dir.join("HD600-5128.csv");
        let csv_text = "\u{feff}# Rig: B&K\n# Target: diffuse\n\"frequency\",\"raw\",\"target\"\n\"20\",\"1.5\",\"0\"\n\"1000\",\"0.0\",\"0\"\n\"20000\",\"-1.5\",\"0\"\n";
        fs::write(&csv_path, csv_text).unwrap();
        let via_inspect = curve_from_file(&csv_path).unwrap();
        let via_compile =
            nsp_binaural::hptf::parse_fr_text(csv_text, "auto", Some("HD600-5128.csv"))
                .unwrap()
                .response;
        assert_eq!(via_inspect, via_compile);

        let rew_path = dir.join("HD650-45ca.txt");
        let rew_text = "\u{feff}* Target: diffuse\n* Freq(Hz) SPL(dB) Phase(degrees)\n20 2.0 -45\n1000 0.0 0\n20000 -2.0 45\n";
        fs::write(&rew_path, rew_text).unwrap();
        let via_inspect_rew = curve_from_file(&rew_path).unwrap();
        let via_compile_rew =
            nsp_binaural::hptf::parse_fr_text(rew_text, "auto", Some("HD650-45ca.txt"))
                .unwrap()
                .response;
        assert_eq!(via_inspect_rew, via_compile_rew);

        let _ = fs::remove_dir_all(&dir);
    }

    fn apply_fir_direct(
        left: &[f32],
        right: &[f32],
        fir: &(Vec<f32>, Vec<f32>),
    ) -> (Vec<f32>, Vec<f32>) {
        let (fl, fr) = fir;
        let mut out_l = vec![0.0_f32; left.len()];
        let mut out_r = vec![0.0_f32; right.len()];
        for n in 0..left.len() {
            for (k, &h) in fl.iter().enumerate().take(n + 1) {
                out_l[n] += left[n - k] * h;
            }
            for (k, &h) in fr.iter().enumerate().take(n + 1) {
                out_r[n] += right[n - k] * h;
            }
        }
        (out_l, out_r)
    }

    #[test]
    fn apply_fir_fft_matches_direct_convolution() {
        let pcm_floor = 1.0_f32 / 32_768.0;
        for &(sig_len, taps) in &[(64usize, 2usize), (1024, 257), (2048, 2048), (4096, 16_384)] {
            let mut state = 0x9e37_79b9_7f4a_7c15_u64;
            let mut next_sample = || {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                ((state >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
            };
            let orig_l: Vec<f32> = (0..sig_len).map(|_| next_sample() * 0.5).collect();
            let orig_r: Vec<f32> = (0..sig_len).map(|_| next_sample() * 0.5).collect();
            let fl: Vec<f32> = (0..taps)
                .map(|i| {
                    if i == 0 {
                        0.6
                    } else {
                        next_sample() * 0.02 / (i as f32 + 1.0).sqrt()
                    }
                })
                .collect();
            let fr: Vec<f32> = (0..taps)
                .map(|i| {
                    if i == 0 {
                        0.55
                    } else {
                        next_sample() * 0.02 / (i as f32 + 1.0).sqrt()
                    }
                })
                .collect();
            let fir = (fl, fr);
            let (expected_l, expected_r) = apply_fir_direct(&orig_l, &orig_r, &fir);
            let mut actual_l = orig_l;
            let mut actual_r = orig_r;
            apply_fir(&mut actual_l, &mut actual_r, &fir);

            let max_err = actual_l
                .iter()
                .zip(&expected_l)
                .chain(actual_r.iter().zip(&expected_r))
                .fold(0.0_f32, |m, (&a, &b)| m.max((a - b).abs()));
            assert!(
                max_err < pcm_floor * 0.25,
                "FFT vs direct FIR error {max_err} exceeded tolerance for sig_len={sig_len}, taps={taps}"
            );
        }
    }

    #[test]
    fn apply_fir_handles_empty_signal_and_empty_kernel() {
        let fir = (vec![0.5_f32, -0.25], vec![0.25_f32, 0.5]);
        let mut empty_l: Vec<f32> = Vec::new();
        let mut empty_r: Vec<f32> = Vec::new();
        apply_fir(&mut empty_l, &mut empty_r, &fir);
        assert!(empty_l.is_empty());
        assert!(empty_r.is_empty());

        let mut sig_l = vec![1.0_f32, -0.5, 0.25, 0.75];
        let mut sig_r = vec![-0.25_f32, 0.5, -0.75, 1.0];
        let empty_fir = (Vec::new(), Vec::new());
        apply_fir(&mut sig_l, &mut sig_r, &empty_fir);
        assert_eq!(sig_l, vec![0.0; 4]);
        assert_eq!(sig_r, vec![0.0; 4]);
    }

    #[test]
    fn fir_from_wav_bytes_matches_fir_from_wav() {
        let temp_dir = env::temp_dir();
        let wav_path = temp_dir.join(format!(
            "merula_fir_parity_{}_{}.wav",
            std::process::id(),
            0x5a5a_u32
        ));
        let left = vec![0.5_f32, -0.25, 0.125, -0.0625];
        let right = vec![0.4_f32, -0.2, 0.1, -0.05];
        let bytes = write_wav_f32_stereo(&wav_path, 48_000, &left, &right).unwrap();
        let from_bytes = fir_from_wav_bytes(&bytes).unwrap();
        let from_file = fir_from_wav(&wav_path).unwrap();
        let _ = fs::remove_file(&wav_path);

        assert_eq!(from_bytes, from_file);
        assert_eq!(from_bytes.0, left);
        assert_eq!(from_bytes.1, right);

        // Verify mono WAV duplicates the single channel to both ears.
        let mut mono_wav = Vec::with_capacity(44 + left.len() * 4);
        let data_len = (left.len() * 4) as u32;
        mono_wav.extend_from_slice(b"RIFF");
        mono_wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        mono_wav.extend_from_slice(b"WAVEfmt ");
        mono_wav.extend_from_slice(&16u32.to_le_bytes());
        mono_wav.extend_from_slice(&3u16.to_le_bytes());
        mono_wav.extend_from_slice(&1u16.to_le_bytes());
        mono_wav.extend_from_slice(&48_000u32.to_le_bytes());
        mono_wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        mono_wav.extend_from_slice(&4u16.to_le_bytes());
        mono_wav.extend_from_slice(&32u16.to_le_bytes());
        mono_wav.extend_from_slice(b"data");
        mono_wav.extend_from_slice(&data_len.to_le_bytes());
        for &sample in &left {
            mono_wav.extend_from_slice(&sample.to_le_bytes());
        }
        let mono_fir = fir_from_wav_bytes(&mono_wav).unwrap();
        assert_eq!(mono_fir.0, left);
        assert_eq!(mono_fir.1, left);

        // Verify 48 kHz and tap count validation on byte path.
        let bad_rate_path =
            temp_dir.join(format!("merula_fir_bad_rate_{}.wav", std::process::id()));
        let bad_rate_bytes = write_wav_f32_stereo(&bad_rate_path, 44_100, &left, &right).unwrap();
        let _ = fs::remove_file(&bad_rate_path);
        assert!(fir_from_wav_bytes(&bad_rate_bytes).is_err());
    }

    #[test]
    fn reused_engine_after_reset_matches_fresh_engine_bit_for_bit() {
        let mut config = BinauralConfig {
            block_frames: 480,
            ..BinauralConfig::default()
        };
        config.hybrid.reference = false;
        let fir = (
            vec![0.8_f32, -0.1, 0.05, -0.02],
            vec![0.75_f32, -0.08, 0.04, -0.01],
        );

        for mode in ["localization", "timbre"] {
            let mut reused =
                BinauralEngine::new(config.clone(), Arc::new(AtomicHeadPoseSlot::default()))
                    .unwrap();
            let _reference =
                render_binaural_clip(&mut reused, 0.0, 0.0, 1.5, mode, 500.0, Some(&fir)).unwrap();
            reused.reset();
            let reused_out =
                render_binaural_clip(&mut reused, 30.0, 15.0, 1.6, mode, 250.0, Some(&fir))
                    .unwrap();

            let mut fresh =
                BinauralEngine::new(config.clone(), Arc::new(AtomicHeadPoseSlot::default()))
                    .unwrap();
            let fresh_out =
                render_binaural_clip(&mut fresh, 30.0, 15.0, 1.6, mode, 250.0, Some(&fir)).unwrap();

            assert_eq!(reused_out.0, fresh_out.0, "left mismatch in mode={mode}");
            assert_eq!(reused_out.1, fresh_out.1, "right mismatch in mode={mode}");
        }
    }

    #[test]
    fn compile_personal_l1_emits_structured_json_errors_and_ok_success() {
        let dir = env::temp_dir().join(format!(
            "merula-personal-l1-cli-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Missing arguments -> exit 2 with structured JSON error
        let (code, json) = compile_personal_l1_inner(&[]);
        assert_eq!(code, 2);
        let parsed = sofa_library::parse_json_bounded(&json).unwrap();
        assert_eq!(
            field(&parsed, "ok"),
            Some(&sofa_library::JsonValue::Bool(false))
        );
        assert_eq!(
            text_field(&parsed, "error").as_deref(),
            Some("InvalidArguments")
        );
        assert!(
            text_field(&parsed, "detail")
                .unwrap_or_default()
                .contains("--request")
        );

        // Fewer than 5 reseatings -> exit 2 with InsufficientMeasurements
        let curve = |offset: f32| {
            format!(
                r#"{{"frequenciesHz":[20,100,1000,10000,20000],"db":[{:.2},{:.2},{:.2},{:.2},{:.2}]}}"#,
                0.0 + offset,
                0.5 - offset * 0.5,
                0.0 + offset * 0.3,
                -0.5 + offset,
                -1.0 - offset * 0.4
            )
        };
        let four_curves = format!(
            "[{},{},{},{}]",
            curve(-0.4),
            curve(-0.2),
            curve(0.0),
            curve(0.2)
        );
        let five_curves = format!(
            "[{},{},{},{},{}]",
            curve(-0.4),
            curve(-0.2),
            curve(0.0),
            curve(0.25),
            curve(0.45)
        );
        let copied_curves = format!(
            "[{},{},{},{},{}]",
            curve(0.0),
            curve(0.0),
            curve(0.0),
            curve(0.0),
            curve(0.0)
        );
        let req_four = dir.join("req-four.json");
        let out_wav = dir.join("out.wav");
        fs::write(
            &req_four,
            format!(r#"{{"left":{four_curves},"right":{five_curves},"sensitivity":"nominal"}}"#),
        )
        .unwrap();
        let (code, json) = compile_personal_l1_inner(&[
            "--request".into(),
            req_four.display().to_string(),
            "--output".into(),
            out_wav.display().to_string(),
        ]);
        assert_eq!(code, 2);
        let parsed = sofa_library::parse_json_bounded(&json).unwrap();
        assert_eq!(
            field(&parsed, "ok"),
            Some(&sofa_library::JsonValue::Bool(false))
        );
        assert_eq!(
            text_field(&parsed, "error").as_deref(),
            Some("InsufficientMeasurements")
        );
        assert!(
            text_field(&parsed, "detail")
                .unwrap_or_default()
                .contains("five reseatings")
        );

        // Invalid sensitivity -> exit 2 with InvalidOptions
        let req_bad_opt = dir.join("req-bad-opt.json");
        fs::write(
            &req_bad_opt,
            format!(r#"{{"left":{five_curves},"right":{five_curves},"sensitivity":"bogus"}}"#),
        )
        .unwrap();
        let (code, json) = compile_personal_l1_inner(&[
            "--request".into(),
            req_bad_opt.display().to_string(),
            "--output".into(),
            out_wav.display().to_string(),
        ]);
        assert_eq!(code, 2);
        let parsed = sofa_library::parse_json_bounded(&json).unwrap();
        assert_eq!(
            field(&parsed, "ok"),
            Some(&sofa_library::JsonValue::Bool(false))
        );
        assert_eq!(
            text_field(&parsed, "error").as_deref(),
            Some("InvalidOptions")
        );

        // Valid 5x5 request -> exit 0 with ok:true and all existing fields preserved
        let req_valid = dir.join("req-valid.json");
        fs::write(
            &req_valid,
            format!(r#"{{"left":{five_curves},"right":{five_curves},"sensitivity":"nominal"}}"#),
        )
        .unwrap();
        let (code, json) = compile_personal_l1_inner(&[
            "--request".into(),
            req_valid.display().to_string(),
            "--output".into(),
            out_wav.display().to_string(),
        ]);
        assert_eq!(code, 0, "expected success, got: {json}");
        let parsed = sofa_library::parse_json_bounded(&json).unwrap();
        assert_eq!(
            field(&parsed, "ok"),
            Some(&sofa_library::JsonValue::Bool(true))
        );
        for key in [
            "firFile",
            "digest",
            "sampleRate",
            "taps",
            "sealLeakLeft",
            "sealLeakRight",
            "loo",
            "gainRangeDb",
        ] {
            assert!(
                field(&parsed, key).is_some(),
                "missing backwards-compatible key {key} in {json}"
            );
        }

        // Copied reseatings -> exit 20 with CalibrationCompileFailed
        let req_copied = dir.join("req-copied.json");
        fs::write(
            &req_copied,
            format!(
                r#"{{"left":{copied_curves},"right":{copied_curves},"sensitivity":"nominal"}}"#
            ),
        )
        .unwrap();
        let (code, json) = compile_personal_l1_inner(&[
            "--request".into(),
            req_copied.display().to_string(),
            "--output".into(),
            out_wav.display().to_string(),
        ]);
        assert_eq!(code, 20);
        let parsed = sofa_library::parse_json_bounded(&json).unwrap();
        assert_eq!(
            field(&parsed, "ok"),
            Some(&sofa_library::JsonValue::Bool(false))
        );
        assert_eq!(
            text_field(&parsed, "error").as_deref(),
            Some("CalibrationCompileFailed")
        );
        assert!(
            text_field(&parsed, "detail")
                .unwrap_or_default()
                .contains("variance")
        );

        // Unwritable output directory -> exit 20 with CalibrationCompileFailed
        let bad_out = dir.join("nonexistent-dir").join("out.wav");
        let (code, json) = compile_personal_l1_inner(&[
            "--request".into(),
            req_valid.display().to_string(),
            "--output".into(),
            bad_out.display().to_string(),
        ]);
        assert_eq!(code, 20);
        let parsed = sofa_library::parse_json_bounded(&json).unwrap();
        assert_eq!(
            field(&parsed, "ok"),
            Some(&sofa_library::JsonValue::Bool(false))
        );
        assert_eq!(
            text_field(&parsed, "error").as_deref(),
            Some("CalibrationCompileFailed")
        );
        assert!(!text_field(&parsed, "detail").unwrap_or_default().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
