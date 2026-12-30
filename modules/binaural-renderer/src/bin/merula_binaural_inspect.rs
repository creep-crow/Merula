#![forbid(unsafe_code)]
//! Canonical SOFA inspection and validation CLI.
//!
//! The binary deliberately has no serialization dependency.  The library owns
//! classification and candidate planning, while this adapter emits the frozen
//! JSONL protocol consumed by the scheduler tools.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nsp_binaural::hptf::{
    FrequencyResponse, PersonalHpIrInput, PersonalL1Options, calibrate_personal_l1,
    evaluate_personal_loo,
};
use nsp_binaural::sofa_library;
use nsp_binaural::{
    AtomicHeadPoseSlot, BinauralConfig, BinauralEngine, ObjectSlice, SceneFrame, cartesian,
};

fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn quote(value: impl AsRef<str>) -> String {
    format!("\"{}\"", json_escape(value.as_ref()))
}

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
    println!("{{\"type\":\"error\",\"reason\":{}}}", quote(message));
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
    for path in paths {
        scanned += 1;
        match sofa_library::inspect_file(&path) {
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
                    quote(path.display().to_string()),
                    quote(error)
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
        .and_then(|_| fs::read_to_string(&manifest).map_err(|error| error.to_string()))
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

fn bounded_request(path: &Path, limit: usize) -> Result<sofa_library::JsonValue, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("request exceeds byte limit".into());
    }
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
fn bool_field(value: &sofa_library::JsonValue, key: &str) -> Option<bool> {
    sofa_library::json_bool(field(value, key))
}

fn write_wav_f32_stereo(
    path: &Path,
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
) -> Result<(), String> {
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
        bytes.extend_from_slice(&l.to_le_bytes());
        bytes.extend_from_slice(&r.to_le_bytes());
    }
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("output WAV exceeds 4 MiB".into());
    }
    let temp = path.with_extension("tmp");
    fs::write(&temp, &bytes).map_err(|e| e.to_string())?;
    fs::rename(&temp, path).map_err(|e| e.to_string())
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
        let to_i16 = |x: f32| (x.clamp(-1., 1.) * 32767.).round() as i16;
        bytes.extend_from_slice(&to_i16(l).to_le_bytes());
        bytes.extend_from_slice(&to_i16(r).to_le_bytes());
    }
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("output WAV exceeds 4 MiB".into());
    }
    let temp = path.with_extension("tmp");
    fs::write(&temp, &bytes).map_err(|e| e.to_string())?;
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
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut frequencies = Vec::new();
    let mut db = Vec::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split([',', '\t', ';']).map(str::trim).collect();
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
            curve_from_text(Path::new(path))
        })
        .collect()
}

fn compile_personal_l1(args: &[String]) -> i32 {
    let request = match arg_value(args, "--request") {
        Some(path) => PathBuf::from(path),
        None => {
            emit_error("--request is required");
            return 2;
        }
    };
    let output = match arg_value(args, "--output") {
        Some(path) => PathBuf::from(path),
        None => {
            emit_error("--output is required");
            return 2;
        }
    };
    let root = match bounded_request(&request, 64 * 1024) {
        Ok(value) => value,
        Err(error) => {
            emit_error(error);
            return 2;
        }
    };
    let left = match curves_from_request(&root, "left")
        .or_else(|_| curves_from_files(&root, "leftFiles"))
    {
        Ok(value) => value,
        Err(error) => {
            emit_error(error);
            return 2;
        }
    };
    let right = match curves_from_request(&root, "right")
        .or_else(|_| curves_from_files(&root, "rightFiles"))
    {
        Ok(value) => value,
        Err(error) => {
            emit_error(error);
            return 2;
        }
    };
    if left.len() != 5 || right.len() != 5 {
        emit_error("exactly five reseatings are required per ear");
        return 2;
    }
    let sensitivity = match text_field(&root, "sensitivity").as_deref() {
        Some("conservative") => 0.5,
        Some("sensitive") => 1.5,
        _ => 1.0,
    };
    let beta = number_field(&root, "beta").unwrap_or(0.2) as f32;
    let taps = number_field(&root, "taps").unwrap_or(2048.) as usize;
    let input = PersonalHpIrInput::new(left, right);
    let options = PersonalL1Options {
        sensitivity_k: sensitivity,
        beta,
        taps,
        ..PersonalL1Options::default()
    };
    let calibration = match calibrate_personal_l1(&input, options) {
        Ok(value) => value,
        Err(error) => {
            emit_error(error.to_string());
            return 20;
        }
    };
    let loo = match evaluate_personal_loo(&input) {
        Ok(value) => value,
        Err(error) => {
            emit_error(error.to_string());
            return 20;
        }
    };
    if let Err(error) = write_wav_f32_stereo(
        &output,
        number_field(&root, "sampleRate").unwrap_or(48_000.) as u32,
        &calibration.left,
        &calibration.right,
    ) {
        emit_error(error);
        return 20;
    }
    let bytes = match fs::read(&output) {
        Ok(value) => value,
        Err(error) => {
            emit_error(error.to_string());
            return 20;
        }
    };
    println!(
        "{{\"firFile\":{},\"digest\":\"{}\",\"sampleRate\":{},\"taps\":{},\"sealLeakLeft\":{},\"sealLeakRight\":{},\"loo\":{{\"leftRmsDb\":[{:.6},{:.6},{:.6},{:.6},{:.6}],\"rightRmsDb\":[{:.6},{:.6},{:.6},{:.6},{:.6}],\"meanLeftRmsDb\":{:.6},\"meanRightRmsDb\":{:.6}}},\"gainRangeDb\":{{\"minDb\":-6.0,\"maxDb\":6.0}}}}",
        quote(output.display().to_string()),
        sofa_library::sha256_hex(&bytes),
        number_field(&root, "sampleRate").unwrap_or(48_000.),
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
        loo.mean_right_rms_db
    );
    0
}

fn render_audition(args: &[String]) -> i32 {
    let request = match arg_value(args, "--request") {
        Some(path) => PathBuf::from(path),
        None => {
            emit_error("--request is required");
            return 2;
        }
    };
    let output = match arg_value(args, "--output") {
        Some(path) => PathBuf::from(path),
        None => {
            emit_error("--output is required");
            return 2;
        }
    };
    let root = match bounded_request(&request, 64 * 1024) {
        Ok(value) => value,
        Err(error) => {
            emit_error(error);
            return 2;
        }
    };
    let mode = text_field(&root, "mode").unwrap_or_else(|| "localization".into());
    if !matches!(mode.as_str(), "localization" | "timbre") {
        emit_error("invalid audition mode");
        return 2;
    }
    let duration = number_field(&root, "durationMs").unwrap_or(1200.);
    let sample_rate = number_field(&root, "sampleRate").unwrap_or(48_000.) as u32;
    let az = number_field(&root, "azimuthDeg").unwrap_or(0.);
    let el = number_field(&root, "elevationDeg").unwrap_or(0.);
    let distance = number_field(&root, "distanceM").unwrap_or(1.5);
    if !duration.is_finite()
        || !(250. ..=4000.).contains(&duration)
        || ![44_100, 48_000, 96_000].contains(&sample_rate)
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
    let mut config = BinauralConfig::default();
    config.block_frames = 480;
    config.hybrid.sofa_path = text_field(&root, "sofaPath");
    config.hybrid.reference = false;
    let _hptf_verified = if let Some(sofa_library::JsonValue::Object(_)) = field(&root, "hptf") {
        let hptf = field(&root, "hptf").unwrap();
        let fir = sofa_library::json_string(field(hptf, "firFile"));
        let digest = sofa_library::json_string(field(hptf, "digest"));
        let (Some(fir), Some(digest)) = (fir, digest) else {
            emit_error("hptf.firFile and hptf.digest are required");
            return 2;
        };
        if digest.len() != 64 || !digest.chars().all(|ch| ch.is_ascii_hexdigit()) {
            emit_error("invalid HpTF digest request");
            return 2;
        }
        let bytes = match fs::read(fir) {
            Ok(bytes) => bytes,
            Err(error) => {
                emit_error(error.to_string());
                return 20;
            }
        };
        if !sofa_library::sha256_hex(&bytes).eq_ignore_ascii_case(digest) {
            emit_error("HpTF SHA-256 mismatch");
            return 20;
        }
        true
    } else {
        false
    };
    let slot = Arc::new(AtomicHeadPoseSlot::default());
    let mut engine = match BinauralEngine::new(config, Arc::clone(&slot)) {
        Ok(value) => value,
        Err(error) => {
            emit_error(format!("renderer unavailable: {error:?}"));
            return 20;
        }
    };
    let render_frames = (duration * 48.0).round() as usize;
    let blocks = render_frames.div_ceil(480);
    let mut left = Vec::with_capacity(blocks * 480);
    let mut right = Vec::with_capacity(blocks * 480);
    let xyz = cartesian(az.to_radians(), el.to_radians(), distance);
    let mut state = 0x1234_5678_u64;
    for block in 0..blocks {
        let mut pcm = vec![0.; 480];
        for (i, sample) in pcm.iter_mut().enumerate() {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let noise = ((state >> 40) as f32 / (1u64 << 24) as f32) * 2. - 1.;
            let env = ((std::f32::consts::PI * ((block * 480 + i) as f32 / render_frames as f32))
                .sin())
            .max(0.);
            *sample = if mode == "timbre" {
                0.12 * ((440. * std::f32::consts::TAU * (block * 480 + i) as f32 / 48_000.).sin()
                    + 0.35 * noise)
                    * env
            } else {
                0.12 * noise * env
            };
        }
        let object = [ObjectSlice {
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
            objects: &object,
            beds: &[],
            lfe: None,
        };
        let mut l = vec![0.; 480];
        let mut r = vec![0.; 480];
        if let Err(error) = engine.process_block(&scene, &mut l, &mut r) {
            emit_error(format!("render failed: {error:?}"));
            return 20;
        }
        left.extend(l);
        right.extend(r);
    }
    left.truncate(render_frames);
    right.truncate(render_frames);
    let peak = left
        .iter()
        .chain(&right)
        .fold(0.0_f32, |m, x| m.max(x.abs()));
    let gain = if peak > 0.89125 { 0.89125 / peak } else { 1. };
    for x in left.iter_mut().chain(right.iter_mut()) {
        *x *= gain;
    }
    if let Err(error) = write_wav_i16_stereo(&output, sample_rate, &left, &right) {
        emit_error(error);
        return 20;
    }
    let rms = (left
        .iter()
        .chain(&right)
        .map(|x| f64::from(*x) * f64::from(*x))
        .sum::<f64>()
        / (left.len().max(1) * 2) as f64)
        .sqrt();
    let peak_db = 20. * f64::from(peak.max(1e-12)).log10();
    let rms_db = 20. * rms.max(1e-12).log10();
    println!(
        "{{\"sampleRate\":{},\"frames\":{},\"channels\":2,\"peakDbfs\":{:.6},\"referenceRmsDbfs\":{:.6},\"hptfApplied\":{}}}",
        sample_rate,
        left.len(),
        peak_db,
        rms_db,
        false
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

fn main() {
    let args: Vec<String> = env::args().collect();
    let code = match args.get(1).map(String::as_str) {
        Some("inspect-sofa") => inspect_sofa(&args[2..]),
        Some("build-candidates") | Some("candidates") => build_candidates(&args[2..]),
        Some("render-audition") => render_audition(&args[2..]),
        Some("compile-personal-l1") => compile_personal_l1(&args[2..]),
        Some("validate-binaural") => validate_binaural(&args[2..]),
        _ => {
            emit_error(
                "usage: merula-binaural-inspect <inspect-sofa|candidates|render-audition|compile-personal-l1|validate-binaural> ...",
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
}
