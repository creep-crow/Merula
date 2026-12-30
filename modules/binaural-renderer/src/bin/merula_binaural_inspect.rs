#![forbid(unsafe_code)]
//! Canonical SOFA inspection and validation CLI.
//!
//! The binary deliberately has no serialization dependency.  The library owns
//! classification and candidate planning, while this adapter emits the frozen
//! JSONL protocol consumed by the scheduler tools.
use std::env;
use std::fs;
use std::path::PathBuf;

use nsp_binaural::sofa_library;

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
    let max = arg_usize(args, "--max-candidates", 8);
    let current = arg_value(args, "--current");
    match fs::read_to_string(&manifest)
        .map_err(|error| error.to_string())
        .and_then(|contents| {
            sofa_library::build_candidates_json(&contents, max, current.as_deref())
        }) {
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
    let mut index = 0;
    while index < args.len() {
        let value = match args[index].as_str() {
            "--request-file" => &mut request_file,
            "--output-dir" => &mut output_dir,
            _ => {
                bad_args("usage: compile-hptf-fr --request-file <path> --output-dir <dir>");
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
    match nsp_binaural::hptf::compile_hptf_fr(&request, &output_dir) {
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
        Some("build-candidates") => build_candidates(&args[2..]),
        Some("validate-binaural") => validate_binaural(&args[2..]),
        Some("compile-hptf-fr") => compile_hptf_fr(&args[2..]),
        _ => {
            emit_error(
                "usage: merula-binaural-inspect <inspect-sofa|build-candidates|validate-binaural|compile-hptf-fr> ...",
            );
            2
        }
    };
    std::process::exit(code);
}
