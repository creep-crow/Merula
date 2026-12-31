//! Direct frequency-response to calibration FIR compilation.
//!
//! This module owns the single forgiving FR parser for `hptf` (AutoEq,
//! Squiglink, Oratory1990, and REW imports), backing `parse_fr_text`,
//! `parse_fr_curve`, `parse_autoeq_csv`, and `parse_rew_txt`.

use super::{
    CalibrationCurve, CalibrationError, CalibrationOptions, CompensationState, FrequencyResponse,
    Hptf5128Import, Hptf5128Input, Rig, RigConversionTable, T7Report, apply_l0_guardrails,
    calibrate_5128, verify_t7_fir,
};
use crate::profile_file::{
    ProfileKind, canonicalize_allowed_root, read_local_file, read_local_file_confined,
};
use crate::sofa_library::sha256_hex;
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MIN_HZ: f32 = 20.0;
const MAX_HZ: f32 = 20_000.0;
const ANCHOR_HZ: f32 = 1_000.0;
const MAX_INLINE_BYTES: usize = 512 * 1024;
const MAX_REQUEST_JSON_BYTES: usize = 1024 * 1024;
const JSON_MAX_DEPTH: usize = 32;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const SAMPLE_RATE_HZ: u32 = 48_000;
const DEFAULT_TAPS: usize = 2_048;
const CANONICAL_BASE_POINTS: usize = 960;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The request object accepted by compile-hptf-fr.
#[derive(Clone, Debug, PartialEq)]
pub struct CompileRequest {
    pub format: String,
    pub curve_mode: String,
    pub left_text: Option<String>,
    pub left_path: Option<String>,
    pub left_filename: Option<String>,
    pub right_text: Option<String>,
    pub right_path: Option<String>,
    pub right_filename: Option<String>,
    pub target_text: Option<String>,
    pub target_path: Option<String>,
    pub target_filename: Option<String>,
    pub target_is_inverse: bool,
    pub shelf_preset: String,
    pub bass_shelf_db: Option<f32>,
    pub bass_shelf_hz: Option<f32>,
    pub treble_shelf_db: Option<f32>,
    pub treble_shelf_hz: Option<f32>,
    pub shelf_q: Option<f32>,
    pub taps: usize,
    pub max_boost_db: f32,
    pub name: Option<String>,
}

impl Default for CompileRequest {
    fn default() -> Self {
        Self {
            format: "auto".into(),
            curve_mode: "raw-5128".into(),
            left_text: None,
            left_path: None,
            left_filename: None,
            right_text: None,
            right_path: None,
            right_filename: None,
            target_text: None,
            target_path: None,
            target_filename: None,
            target_is_inverse: false,
            shelf_preset: "flat".into(),
            bass_shelf_db: None,
            bass_shelf_hz: None,
            treble_shelf_db: None,
            treble_shelf_hz: None,
            shelf_q: None,
            taps: DEFAULT_TAPS,
            max_boost_db: 6.0,
            name: None,
        }
    }
}

/// A resolved shelf configuration used by the compiler and output JSON.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShelfParameters {
    pub bass_shelf_db: f32,
    pub bass_shelf_hz: f32,
    pub treble_shelf_db: f32,
    pub treble_shelf_hz: f32,
    pub shelf_q: f32,
}

/// A serializable summary of the output T7 gate.
pub type T7Summary = T7Report;

/// The result returned after an FIR has been written atomically.
#[derive(Clone, Debug, PartialEq)]
pub struct CompileResult {
    pub fir_file: String,
    pub digest: String,
    pub source: String,
    pub reference: String,
    pub compensation_policy: String,
    pub channels: usize,
    pub sample_rate_hz: u32,
    pub taps: usize,
    pub preamp_db: f32,
    pub detected_format: String,
    pub detected_rig: String,
    pub curve_mode: String,
    pub shelf_preset: String,
    pub shelf: ShelfParameters,
    pub warnings: Vec<String>,
    pub t7: T7Summary,
}

/// A stable error code and human-readable detail for the CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrCompileError {
    pub code: String,
    pub detail: String,
}

impl FrCompileError {
    fn new(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for FrCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for FrCompileError {}

fn calibration_error(error: CalibrationError) -> FrCompileError {
    let code = match error {
        CalibrationError::MismatchedGrid => "MismatchedGrid",
        CalibrationError::NonFinite => "NonFinite",
        CalibrationError::NonMonotonicGrid => "NonMonotonicGrid",
        CalibrationError::MissingAnchor => "MissingAnchor",
        CalibrationError::InsufficientBand => "InsufficientBand",
        CalibrationError::MissingSofaDirections => "MissingSofaDirections",
        CalibrationError::InvalidSofaWeight => "InvalidSofaWeight",
        CalibrationError::InvalidOptions => "InvalidOptions",
        CalibrationError::NoCommonBand => "NoCommonBand",
        CalibrationError::IncompatibleRig => "IncompatibleRig",
        CalibrationError::DoubleCompensation => "DoubleCompensation",
        CalibrationError::AmbiguousCompensation => "AmbiguousCompensation",
        CalibrationError::UnknownUnits => "UnknownUnits",
    };
    FrCompileError::new(code, error.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputFormat {
    Csv,
    Txt,
}

impl InputFormat {
    fn label(self) -> &'static str {
        match self {
            Self::Csv => "AutoEq CSV",
            Self::Txt => "REW TXT",
        }
    }
}

#[derive(Clone, Debug)]
struct ParsedInput {
    import: Hptf5128Import,
    detected_format: String,
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn extension_format(filename: Option<&str>) -> Option<InputFormat> {
    let extension = filename?
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())?;
    match extension.as_str() {
        "csv" => Some(InputFormat::Csv),
        "txt" => Some(InputFormat::Txt),
        _ => None,
    }
}

fn detect_format(
    text: &str,
    filename: Option<&str>,
    requested: &str,
) -> Result<InputFormat, FrCompileError> {
    match requested {
        "csv" => Ok(InputFormat::Csv),
        "txt" => Ok(InputFormat::Txt),
        "auto" => {
            if let Some(format) = extension_format(filename) {
                return Ok(format);
            }
            if text.lines().any(|line| {
                let line = line.trim_start();
                line.starts_with('*') || line.starts_with("Freq(")
            }) {
                return Ok(InputFormat::Txt);
            }
            let first = strip_bom(text)
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && !line.starts_with(['#', '*', ';']));
            if first
                .is_some_and(|line| line.contains(',') || line.contains(';') || line.contains('\t'))
            {
                Ok(InputFormat::Csv)
            } else {
                Ok(InputFormat::Txt)
            }
        }
        _ => Err(FrCompileError::new(
            "InvalidOptions",
            "format must be auto, csv, or txt",
        )),
    }
}

fn normalized_header(field: &str) -> String {
    field
        .trim()
        .to_ascii_lowercase()
        .replace(['_', '-', '(', ')', '[', ']', ':'], " ")
}

fn header_is_unknown_units(header: &str) -> bool {
    let lower = header.to_ascii_lowercase();
    ["magnitude", "amplitude", "pa", "volts"]
        .iter()
        .any(|token| {
            lower
                .split(|character: char| !character.is_ascii_alphabetic())
                .any(|part| part == *token)
        })
        || ((lower.contains("gain") || lower.contains("level")) && !lower.contains("db"))
}

fn unquote_field(field: &str) -> &str {
    let trimmed = field.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1].trim()
    } else {
        trimmed
    }
}

fn split_fields(line: &str, _format: InputFormat) -> Vec<&str> {
    let candidates = [
        (',', line.matches(',').count()),
        (';', line.matches(';').count()),
        ('\t', line.matches('\t').count()),
    ];
    let (delimiter, count) = candidates
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .unwrap_or((',', 0));
    if count > 0 {
        line.split(delimiter).map(unquote_field).collect()
    } else {
        line.split_whitespace().map(unquote_field).collect()
    }
}

fn likely_header(fields: &[&str]) -> bool {
    fields.iter().any(|field| {
        let lower = normalized_header(field);
        lower.contains("freq")
            || lower.contains("spl")
            || lower.contains("raw")
            || lower.contains("phase")
    })
}

fn choose_columns(fields: &[&str]) -> Result<(usize, usize), FrCompileError> {
    if fields.iter().any(|field| header_is_unknown_units(field)) {
        return Err(FrCompileError::new(
            "UnknownUnits",
            "frequency response values must be expressed in dB",
        ));
    }
    let frequency = fields
        .iter()
        .position(|field| normalized_header(field).contains("freq"))
        .unwrap_or(0);
    let value = fields
        .iter()
        .enumerate()
        .find_map(|(index, field)| {
            if index == frequency {
                return None;
            }
            let lower = normalized_header(field);
            ((lower.contains("raw") || lower.contains("spl")) && !lower.contains("phase"))
                .then_some(index)
        })
        .or_else(|| {
            fields.iter().enumerate().find_map(|(index, field)| {
                if index == frequency {
                    return None;
                }
                let lower = normalized_header(field);
                (lower.contains("db") && !lower.contains("phase")).then_some(index)
            })
        })
        .or_else(|| {
            fields.iter().enumerate().find_map(|(index, field)| {
                if index == frequency {
                    return None;
                }
                let lower = normalized_header(field);
                ((lower.contains("gain") || lower.contains("level")) && lower.contains("db"))
                    .then_some(index)
            })
        })
        .or_else(|| {
            fields.iter().enumerate().find_map(|(index, field)| {
                (index != frequency && normalized_header(field) == "error").then_some(index)
            })
        })
        .or_else(|| (0..fields.len()).find(|&index| index != frequency))
        .ok_or_else(|| {
            FrCompileError::new(
                "MismatchedGrid",
                "frequency response header does not contain two usable columns",
            )
        })?;
    if frequency >= fields.len() || value >= fields.len() || frequency == value {
        return Err(FrCompileError::new(
            "MismatchedGrid",
            "frequency response header does not contain two usable columns",
        ));
    }
    Ok((frequency, value))
}

fn contains_token(lower: &str, token: &str) -> bool {
    lower
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|part| part == token)
}

fn classify_rig(lower: &str) -> Rig {
    if lower.contains("711")
        || lower.contains("gras")
        || lower.contains("43ag")
        || lower.contains("45ca")
        || lower.contains("kemar")
        || lower.contains("iec60318")
    {
        Rig::Gras711
    } else if lower.contains("5128") || lower.contains("b&k") || contains_token(lower, "bk") {
        Rig::Bk5128
    } else {
        Rig::Unknown
    }
}

fn parse_metadata_robust(
    text: &str,
    filename: Option<&str>,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Rig,
    CompensationState,
) {
    let mut model = None;
    let mut pad = None;
    let mut anc_mode = None;
    let mut side = "mono".to_owned();
    let mut rig = Rig::Unknown;
    let mut compensation = CompensationState::None;
    let mut saw_numeric_row = false;
    for raw in strip_bom(text).lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_comment = trimmed.starts_with(['#', '*', ';']);
        if !is_comment {
            let first = split_fields(trimmed, InputFormat::Txt)
                .first()
                .copied()
                .unwrap_or("");
            if first.parse::<f32>().is_ok() {
                saw_numeric_row = true;
                continue;
            }
            if saw_numeric_row {
                continue;
            }
        }
        let line = trimmed.trim_start_matches(['#', '*', ';']).trim();
        let Some((key, value)) = line.split_once([':', '=']) else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        let lower = value.to_ascii_lowercase();
        match key.as_str() {
            "model" | "headphone" | "headphone model" => model = Some(value.to_owned()),
            "pad" | "tip" => pad = Some(value.to_owned()),
            "anc" | "anc mode" | "anc_mode" => anc_mode = Some(value.to_owned()),
            "side" | "channel" => side = value.to_owned(),
            "rig" | "coupler" | "measurement rig" => {
                rig = classify_rig(&lower);
            }
            "compensation" | "eq" | "equalization" => {
                compensation = if contains_token(&lower, "none")
                    || contains_token(&lower, "raw")
                    || contains_token(&lower, "off")
                    || lower.contains("uncompensated")
                    || lower.contains("unequalized")
                    || lower.contains("not compensated")
                    || lower.contains("not equalized")
                    || lower.contains("no eq")
                {
                    CompensationState::None
                } else if lower.contains("already")
                    || lower.contains("equaliz")
                    || lower.contains("compensated")
                    || contains_token(&lower, "eq")
                {
                    CompensationState::AlreadyEqualized
                } else if lower.contains("diffuse") || contains_token(&lower, "df") {
                    CompensationState::DiffuseField
                } else if lower.contains("free") || contains_token(&lower, "ff") {
                    CompensationState::FreeField
                } else {
                    CompensationState::Unknown
                };
            }
            "target" => {
                compensation = if contains_token(&lower, "none")
                    || contains_token(&lower, "raw")
                    || lower.contains("uncompensated")
                    || lower.contains("diffuse")
                    || contains_token(&lower, "df")
                {
                    CompensationState::None
                } else if lower.contains("already")
                    || lower.contains("equaliz")
                    || lower.contains("compensated")
                {
                    CompensationState::AlreadyEqualized
                } else if lower.contains("free") || contains_token(&lower, "ff") {
                    CompensationState::FreeField
                } else {
                    CompensationState::Unknown
                };
            }
            _ => {}
        }
    }
    if rig == Rig::Unknown
        && let Some(filename) = filename
    {
        rig = classify_rig(&filename.to_ascii_lowercase());
    }
    (model, pad, anc_mode, side, rig, compensation)
}

fn is_trailing_metadata_line(line: &str, fields: &[&str]) -> bool {
    let Some((key, _)) = line.split_once([':', '=']) else {
        return false;
    };
    let key = key.trim();
    !key.is_empty()
        && key.parse::<f32>().is_err()
        && fields
            .first()
            .is_none_or(|field| field.parse::<f32>().is_err())
}

fn parse_fr_input_internal(
    text: &str,
    requested: &str,
    filename: Option<&str>,
) -> Result<ParsedInput, FrCompileError> {
    let text = strip_bom(text);
    let format = detect_format(text, filename, requested)?;
    let mut frequencies = Vec::new();
    let mut values = Vec::new();
    let mut columns = (0usize, 1usize);
    let mut have_columns = false;
    let mut saw_data = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let comment = trimmed.starts_with(['#', '*', ';']);
        let candidate = trimmed.trim_start_matches(['#', '*', ';']).trim();
        let fields = split_fields(candidate, format);
        if comment {
            if !saw_data && fields.len() >= 2 && likely_header(&fields) {
                columns = choose_columns(&fields)?;
                have_columns = true;
            }
            continue;
        }
        if saw_data && is_trailing_metadata_line(candidate, &fields) {
            continue;
        }
        if fields.len() < 2 {
            if saw_data {
                return Err(FrCompileError::new(
                    "MismatchedGrid",
                    format!("cannot parse data row {:?}", trimmed),
                ));
            }
            continue;
        }
        let first_number = fields.first().and_then(|field| field.parse::<f32>().ok());
        if first_number.is_none() {
            if likely_header(&fields) {
                columns = choose_columns(&fields)?;
                have_columns = true;
            } else if saw_data {
                return Err(FrCompileError::new(
                    "MismatchedGrid",
                    format!("cannot parse data row {:?}", trimmed),
                ));
            } else if header_is_unknown_units(candidate) {
                return Err(FrCompileError::new(
                    "UnknownUnits",
                    "frequency response values must be expressed in dB",
                ));
            }
            continue;
        }
        if !have_columns {
            columns = (0, 1);
        }
        if columns.0 >= fields.len() || columns.1 >= fields.len() {
            return Err(FrCompileError::new(
                "MismatchedGrid",
                "data row has fewer columns than its header",
            ));
        }
        let frequency = fields[columns.0]
            .parse::<f32>()
            .map_err(|_| FrCompileError::new("MismatchedGrid", "frequency is not numeric"))?;
        let value = fields[columns.1]
            .parse::<f32>()
            .map_err(|_| FrCompileError::new("MismatchedGrid", "response value is not numeric"))?;
        if !frequency.is_finite() || !value.is_finite() {
            return Err(FrCompileError::new(
                "NonFinite",
                "frequency response contains a non-finite value",
            ));
        }
        frequencies.push(frequency);
        values.push(value);
        saw_data = true;
    }
    let response = FrequencyResponse::new(frequencies, values).map_err(calibration_error)?;
    let (model, pad, anc_mode, side, rig, compensation) = parse_metadata_robust(text, filename);
    Ok(ParsedInput {
        import: Hptf5128Import {
            response,
            source: format.label().into(),
            side,
            model,
            pad,
            anc_mode,
            units: "dB".into(),
            rig,
            compensation,
        },
        detected_format: format.label().into(),
    })
}

/// Parse a real-world FR export using the compiler's forgiving parser.
pub fn parse_fr_text(
    text: &str,
    format: &str,
    filename: Option<&str>,
) -> Result<Hptf5128Import, FrCompileError> {
    parse_fr_input_internal(text, format, filename).map(|parsed| parsed.import)
}

/// Alias with an explicit input-oriented name.
pub fn parse_fr_curve(
    text: &str,
    format: &str,
    filename: Option<&str>,
) -> Result<Hptf5128Import, FrCompileError> {
    parse_fr_text(text, format, filename)
}

fn canonical_grid() -> Vec<f32> {
    let mut grid = (0..CANONICAL_BASE_POINTS)
        .map(|index| {
            let ratio = index as f64 / (CANONICAL_BASE_POINTS - 1) as f64;
            (MIN_HZ as f64 * (MAX_HZ as f64 / MIN_HZ as f64).powf(ratio)) as f32
        })
        .collect::<Vec<_>>();
    grid.push(ANCHOR_HZ);
    grid.sort_by(f32::total_cmp);
    grid.dedup_by(|left, right| left.to_bits() == right.to_bits());
    grid[0] = MIN_HZ;
    *grid.last_mut().unwrap() = MAX_HZ;
    grid
}

/// Return the compiler's canonical log-frequency grid. It has exact anchor
/// and band endpoints for the legacy calibration contract.
pub fn canonical_log_grid() -> Vec<f32> {
    canonical_grid()
}

fn validate_compilation_band(response: &FrequencyResponse) -> Result<(), FrCompileError> {
    let first = response.frequencies_hz.first().copied().unwrap_or(0.0);
    let last = response.frequencies_hz.last().copied().unwrap_or(0.0);
    if first > 25.0 || last < 19_000.0 {
        return Err(FrCompileError::new(
            "InsufficientBand",
            "frequency response must reach at most 25 Hz and at least 19 kHz",
        ));
    }
    let anchor_ok = response.frequencies_hz.iter().any(|frequency| {
        let relative = (*frequency / ANCHOR_HZ).ln().abs();
        (*frequency - ANCHOR_HZ).abs() <= 25.0 || relative <= (1.0 / 24.0) * 2.0_f32.ln()
    });
    if !anchor_ok {
        return Err(FrCompileError::new(
            "MissingAnchor",
            "frequency response needs a sample within 25 Hz or 1/24 octave of 1 kHz",
        ));
    }
    Ok(())
}

fn sample_log(response: &FrequencyResponse, frequency: f32) -> f32 {
    if frequency <= response.frequencies_hz[0] {
        return response.db[0];
    }
    if frequency >= *response.frequencies_hz.last().unwrap() {
        return *response.db.last().unwrap();
    }
    let hi = response
        .frequencies_hz
        .partition_point(|value| *value < frequency);
    let lo = hi - 1;
    let t = (frequency.ln() - response.frequencies_hz[lo].ln())
        / (response.frequencies_hz[hi].ln() - response.frequencies_hz[lo].ln());
    response.db[lo] + (response.db[hi] - response.db[lo]) * t
}

fn resample_to_canonical(
    response: &FrequencyResponse,
) -> Result<FrequencyResponse, FrCompileError> {
    validate_compilation_band(response)?;
    let grid = canonical_grid();
    let values = grid
        .iter()
        .map(|frequency| sample_log(response, *frequency))
        .collect();
    FrequencyResponse::new(grid, values).map_err(calibration_error)
}

fn add_curves(
    left: &FrequencyResponse,
    right: &FrequencyResponse,
) -> Result<FrequencyResponse, FrCompileError> {
    if left.frequencies_hz != right.frequencies_hz || left.db.len() != right.db.len() {
        return Err(FrCompileError::new(
            "MismatchedGrid",
            "internal reference curves do not share a grid",
        ));
    }
    FrequencyResponse::new(
        left.frequencies_hz.clone(),
        left.db
            .iter()
            .zip(&right.db)
            .map(|(left, right)| left + right)
            .collect(),
    )
    .map_err(calibration_error)
}

fn subtract_curves(
    left: &FrequencyResponse,
    right: &FrequencyResponse,
) -> Result<FrequencyResponse, FrCompileError> {
    if left.frequencies_hz != right.frequencies_hz || left.db.len() != right.db.len() {
        return Err(FrCompileError::new(
            "MismatchedGrid",
            "internal reference curves do not share a grid",
        ));
    }
    FrequencyResponse::new(
        left.frequencies_hz.clone(),
        left.db
            .iter()
            .zip(&right.db)
            .map(|(left, right)| left - right)
            .collect(),
    )
    .map_err(calibration_error)
}

fn embedded_target(path: &str, filename: &str) -> Result<FrequencyResponse, FrCompileError> {
    let parsed = parse_fr_input_internal(path, "csv", Some(filename))?;
    resample_to_canonical(&parsed.import.response)
}

/// Build the explicit 711-to-5128 reference-plane conversion from the two
/// embedded diffuse-field targets.
pub fn embedded_rig_conversion_table() -> Result<RigConversionTable, FrCompileError> {
    let bk = embedded_target(
        include_str!("../../data/diffuse-field-5128.csv"),
        "diffuse-field-5128.csv",
    )?;
    let gras = embedded_target(
        include_str!("../../data/diffuse-field-gras-kemar.csv"),
        "diffuse-field-gras-kemar.csv",
    )?;
    let offset = subtract_curves(&bk, &gras)?;
    Ok(RigConversionTable {
        source: Rig::Gras711,
        frequencies_hz: offset.frequencies_hz,
        offset_db: offset.db,
    })
}

fn apply_conversion(
    response: &FrequencyResponse,
    table: &RigConversionTable,
) -> Result<FrequencyResponse, FrCompileError> {
    if response.frequencies_hz != table.frequencies_hz || response.db.len() != table.offset_db.len()
    {
        return Err(FrCompileError::new(
            "MismatchedGrid",
            "711 conversion table does not share the response grid",
        ));
    }
    FrequencyResponse::new(
        response.frequencies_hz.clone(),
        response
            .db
            .iter()
            .zip(&table.offset_db)
            .map(|(left, right)| left + right)
            .collect(),
    )
    .map_err(calibration_error)
}

fn input_compensation_check(input: &Hptf5128Import) -> Result<(), FrCompileError> {
    match input.compensation {
        CompensationState::AlreadyEqualized => Err(FrCompileError::new(
            "DoubleCompensation",
            "the input declares existing equalization or compensation, so raw mode would apply it twice",
        )),
        CompensationState::DiffuseField => Err(FrCompileError::new(
            "DoubleCompensation",
            "the input is already diffuse-field compensated; choose curveMode relative-error or direct-eq instead of a raw mode",
        )),
        CompensationState::Unknown | CompensationState::FreeField => Err(FrCompileError::new(
            "AmbiguousCompensation",
            "raw mode requires explicit raw/none compensation metadata",
        )),
        CompensationState::None => Ok(()),
    }
}

fn resolve_shelf(
    request: &CompileRequest,
) -> Result<(ShelfParameters, String, Vec<String>), FrCompileError> {
    let preset = request.shelf_preset.as_str();
    let mut warnings = Vec::new();
    let canonical = match preset {
        "flat" => ShelfParameters {
            bass_shelf_db: 0.0,
            bass_shelf_hz: 125.0,
            treble_shelf_db: 0.0,
            treble_shelf_hz: 2_500.0,
            shelf_q: std::f32::consts::FRAC_1_SQRT_2,
        },
        "studio-nearfield" => ShelfParameters {
            bass_shelf_db: 3.5,
            bass_shelf_hz: 160.0,
            treble_shelf_db: -1.5,
            treble_shelf_hz: 3_000.0,
            shelf_q: 0.55,
        },
        "living-room-speaker" => ShelfParameters {
            bass_shelf_db: 5.5,
            bass_shelf_hz: 140.0,
            treble_shelf_db: -2.2,
            treble_shelf_hz: 2_800.0,
            shelf_q: 0.55,
        },
        "cinema-atmos" => ShelfParameters {
            bass_shelf_db: 6.5,
            bass_shelf_hz: 110.0,
            treble_shelf_db: -2.5,
            treble_shelf_hz: 2_500.0,
            shelf_q: 0.60,
        },
        "dfmod" => ShelfParameters {
            bass_shelf_db: 6.4,
            bass_shelf_hz: 125.0,
            treble_shelf_db: -1.4,
            treble_shelf_hz: 2_500.0,
            shelf_q: std::f32::consts::FRAC_1_SQRT_2,
        },
        "harman-oe-2018" => ShelfParameters {
            bass_shelf_db: 5.5,
            bass_shelf_hz: 105.0,
            treble_shelf_db: -1.5,
            treble_shelf_hz: 2_500.0,
            shelf_q: std::f32::consts::FRAC_1_SQRT_2,
        },
        "harman-ie-2019" => ShelfParameters {
            bass_shelf_db: 9.5,
            bass_shelf_hz: 105.0,
            treble_shelf_db: -1.0,
            treble_shelf_hz: 2_500.0,
            shelf_q: std::f32::consts::FRAC_1_SQRT_2,
        },
        "custom" => {
            let result = ShelfParameters {
                bass_shelf_db: request
                    .bass_shelf_db
                    .ok_or_else(|| missing_shelf("bassShelfDb"))?,
                bass_shelf_hz: request
                    .bass_shelf_hz
                    .ok_or_else(|| missing_shelf("bassShelfHz"))?,
                treble_shelf_db: request
                    .treble_shelf_db
                    .ok_or_else(|| missing_shelf("trebleShelfDb"))?,
                treble_shelf_hz: request
                    .treble_shelf_hz
                    .ok_or_else(|| missing_shelf("trebleShelfHz"))?,
                shelf_q: request.shelf_q.ok_or_else(|| missing_shelf("shelfQ"))?,
            };
            validate_shelf(result)?;
            return Ok((result, preset.to_owned(), warnings));
        }
        _ => {
            return Err(FrCompileError::new(
                "InvalidOptions",
                "shelfPreset must be flat, studio-nearfield, living-room-speaker, cinema-atmos, or custom",
            ));
        }
    };
    for (name, value) in [
        ("bassShelfDb", request.bass_shelf_db),
        ("bassShelfHz", request.bass_shelf_hz),
        ("trebleShelfDb", request.treble_shelf_db),
        ("trebleShelfHz", request.treble_shelf_hz),
        ("shelfQ", request.shelf_q),
    ] {
        if let Some(value) = value {
            validate_optional_shelf_value(name, value)?;
        }
    }
    if matches!(preset, "dfmod" | "harman-oe-2018" | "harman-ie-2019") {
        warnings.push(format!(
            "shelfPreset '{preset}' is deprecated. Migrate to a speaker target preset such as flat, studio-nearfield, living-room-speaker, or cinema-atmos"
        ));
    }
    Ok((canonical, preset.to_owned(), warnings))
}

fn validate_optional_shelf_value(name: &str, value: f32) -> Result<(), FrCompileError> {
    let valid = match name {
        "bassShelfDb" => value.is_finite() && (-12.0..=12.0).contains(&value),
        "bassShelfHz" => value.is_finite() && (30.0..=500.0).contains(&value),
        "trebleShelfDb" => value.is_finite() && (-12.0..=12.0).contains(&value),
        "trebleShelfHz" => value.is_finite() && (1_000.0..=12_000.0).contains(&value),
        "shelfQ" => value.is_finite() && (0.3..=1.5).contains(&value),
        _ => false,
    };
    if !valid {
        return Err(FrCompileError::new(
            "InvalidOptions",
            format!("{name} is outside its allowed range"),
        ));
    }
    Ok(())
}

fn missing_shelf(name: &str) -> FrCompileError {
    FrCompileError::new("InvalidOptions", format!("custom shelf requires {name}"))
}

fn validate_shelf(shelf: ShelfParameters) -> Result<(), FrCompileError> {
    let finite = [
        shelf.bass_shelf_db,
        shelf.bass_shelf_hz,
        shelf.treble_shelf_db,
        shelf.treble_shelf_hz,
        shelf.shelf_q,
    ]
    .into_iter()
    .all(f32::is_finite);
    if !finite
        || !(-12.0..=12.0).contains(&shelf.bass_shelf_db)
        || !(30.0..=500.0).contains(&shelf.bass_shelf_hz)
        || !(-12.0..=12.0).contains(&shelf.treble_shelf_db)
        || !(1_000.0..=12_000.0).contains(&shelf.treble_shelf_hz)
        || !(0.3..=1.5).contains(&shelf.shelf_q)
    {
        return Err(FrCompileError::new(
            "InvalidOptions",
            "shelf values are outside their allowed ranges",
        ));
    }
    Ok(())
}

fn shelf_magnitude_db(gain_db: f32, frequency_hz: f32, corner_hz: f32, q: f32, low: bool) -> f32 {
    if gain_db == 0.0 {
        return 0.0;
    }
    let a = 10f64.powf(f64::from(gain_db) / 40.0);
    let u = f64::from(frequency_hz) / f64::from(corner_hz);
    let q = f64::from(q);
    let term = u * a.sqrt() / q;
    let (numerator, denominator) = if low {
        (
            (a - u * u).powi(2) + term * term,
            (1.0 - a * u * u).powi(2) + term * term,
        )
    } else {
        (
            (1.0 - a * u * u).powi(2) + term * term,
            (a - u * u).powi(2) + term * term,
        )
    };
    let magnitude = a * (numerator / denominator).sqrt();
    (20.0 * magnitude.max(1e-30).log10()) as f32
}

/// Exact continuous-frequency analog low-shelf magnitude in dB.
pub fn low_shelf_db(frequency_hz: f32, gain_db: f32, corner_hz: f32, q: f32) -> f32 {
    shelf_magnitude_db(gain_db, frequency_hz, corner_hz, q, true)
}

/// Exact continuous-frequency analog high-shelf magnitude in dB.
pub fn high_shelf_db(frequency_hz: f32, gain_db: f32, corner_hz: f32, q: f32) -> f32 {
    shelf_magnitude_db(gain_db, frequency_hz, corner_hz, q, false)
}

fn anchored_shelf_db(frequency_hz: f32, shelf: ShelfParameters) -> f32 {
    let raw = low_shelf_db(
        frequency_hz,
        shelf.bass_shelf_db,
        shelf.bass_shelf_hz,
        shelf.shelf_q,
    ) + high_shelf_db(
        frequency_hz,
        shelf.treble_shelf_db,
        shelf.treble_shelf_hz,
        shelf.shelf_q,
    );
    if frequency_hz == ANCHOR_HZ {
        0.0
    } else {
        let anchor = low_shelf_db(
            ANCHOR_HZ,
            shelf.bass_shelf_db,
            shelf.bass_shelf_hz,
            shelf.shelf_q,
        ) + high_shelf_db(
            ANCHOR_HZ,
            shelf.treble_shelf_db,
            shelf.treble_shelf_hz,
            shelf.shelf_q,
        );
        raw - anchor
    }
}

fn normalize_at_anchor(values: &mut [f32], grid: &[f32]) -> Result<(), FrCompileError> {
    let index = grid
        .iter()
        .position(|frequency| *frequency == ANCHOR_HZ)
        .ok_or_else(|| {
            FrCompileError::new("MissingAnchor", "canonical grid has no exact 1 kHz point")
        })?;
    let anchor = values[index];
    if !anchor.is_finite() {
        return Err(FrCompileError::new(
            "NonFinite",
            "correction curve has a non-finite anchor",
        ));
    }
    for value in &mut *values {
        *value -= anchor;
    }
    values[index] = 0.0;
    Ok(())
}

fn options(max_boost_db: f32) -> Result<CalibrationOptions, FrCompileError> {
    if !max_boost_db.is_finite() || !(0.0..=18.0).contains(&max_boost_db) {
        return Err(FrCompileError::new(
            "InvalidOptions",
            "maxBoostDb must be finite and between 0 and 18 dB",
        ));
    }
    Ok(CalibrationOptions {
        max_boost_db,
        ..CalibrationOptions::default()
    })
}

fn curve_for_input(
    input: &Hptf5128Import,
    target: Option<&Hptf5128Import>,
    target_is_inverse: bool,
    mode: &str,
    max_boost_db: f32,
) -> Result<(CalibrationCurve, String, String, Vec<String>), FrCompileError> {
    let options = options(max_boost_db)?;
    let headphone = resample_to_canonical(&input.response)?;
    let mut warnings = Vec::new();
    let (mut curve, source, reference) = match mode {
        "raw-5128" => {
            input_compensation_check(input)?;
            if input.rig == Rig::Gras711 {
                return Err(FrCompileError::new(
                    "IncompatibleRig",
                    "the input declares a GRAS/711 rig. Choose curveMode raw-gras-711 or raw-custom-target",
                ));
            }
            let diffuse = embedded_target(
                include_str!("../../data/diffuse-field-5128.csv"),
                "diffuse-field-5128.csv",
            )?;
            let curve = calibrate_5128(
                &Hptf5128Input {
                    headphone,
                    diffuse_field: diffuse,
                    sofa: None,
                    diffuse_field_is_inverse_compensation: false,
                },
                &options,
            )
            .map_err(calibration_error)?;
            (curve, "model-5128".into(), "5128 DF".into())
        }
        "raw-gras-711" => {
            input_compensation_check(input)?;
            if input.rig == Rig::Bk5128 {
                return Err(FrCompileError::new(
                    "IncompatibleRig",
                    "the input declares a B&K 5128 rig. Choose curveMode raw-5128 or raw-custom-target",
                ));
            }
            let conversion = embedded_rig_conversion_table()?;
            let diffuse_gras = embedded_target(
                include_str!("../../data/diffuse-field-gras-kemar.csv"),
                "diffuse-field-gras-kemar.csv",
            )?;
            let diffuse_5128 = embedded_target(
                include_str!("../../data/diffuse-field-5128.csv"),
                "diffuse-field-5128.csv",
            )?;
            let converted_headphone = apply_conversion(&headphone, &conversion)?;
            let converted_gras = apply_conversion(&diffuse_gras, &conversion)?;
            let converted_target = add_curves(
                &diffuse_5128,
                &subtract_curves(&converted_gras, &diffuse_5128)?,
            )?;
            let curve = calibrate_5128(
                &Hptf5128Input {
                    headphone: converted_headphone,
                    diffuse_field: converted_target,
                    sofa: None,
                    diffuse_field_is_inverse_compensation: false,
                },
                &options,
            )
            .map_err(calibration_error)?;
            warnings.push(
                "GRAS/711 high-frequency ear-canal impedance above 8 kHz differs from B&K 5128. Prefer a 5128 measurement or a custom target when available.".into(),
            );
            (curve, "personal".into(), "GRAS KEMAR DF".into())
        }
        "raw-custom-target" => {
            input_compensation_check(input)?;
            let target = target.ok_or_else(|| {
                FrCompileError::new(
                    "InvalidOptions",
                    "raw-custom-target requires targetText or targetPath",
                )
            })?;
            let diffuse = resample_to_canonical(&target.response)?;
            let curve = calibrate_5128(
                &Hptf5128Input {
                    headphone,
                    diffuse_field: diffuse,
                    sofa: None,
                    diffuse_field_is_inverse_compensation: target_is_inverse,
                },
                &options,
            )
            .map_err(calibration_error)?;
            (curve, "personal".into(), "custom target".into())
        }
        "relative-error" | "direct-eq" => {
            let anchor = sample_log(&headphone, ANCHOR_HZ);
            let mut values = headphone
                .db
                .iter()
                .map(|value| {
                    if mode == "relative-error" {
                        -(value - anchor)
                    } else {
                        value - anchor
                    }
                })
                .collect::<Vec<_>>();
            normalize_at_anchor(&mut values, &headphone.frequencies_hz)?;
            let values = apply_l0_guardrails(&headphone.frequencies_hz, &values, &options);
            let curve = CalibrationCurve {
                frequencies_hz: headphone.frequencies_hz,
                gain_db: values,
                reference_residual_db: None,
            };
            let reference = if mode == "relative-error" {
                "relative-error"
            } else {
                "direct-eq"
            };
            (curve, "personal".into(), reference.into())
        }
        _ => {
            return Err(FrCompileError::new(
                "InvalidOptions",
                "curveMode must be raw-5128, raw-gras-711, raw-custom-target, relative-error, or direct-eq",
            ));
        }
    };
    // Re-anchor at 1 kHz after L0 smoothing and slope limiting so the downstream
    // T7 1 kHz anchor gate matches preamp_db even on curves with steep midband steps.
    normalize_at_anchor(&mut curve.gain_db, &curve.frequencies_hz)?;
    Ok((curve, source, reference, warnings))
}

fn read_input_path(path: &str, allowed_root: Option<&Path>) -> Result<String, FrCompileError> {
    let bytes = match allowed_root {
        Some(root) => read_local_file_confined(path, root, MAX_FILE_BYTES, &["csv", "txt"]),
        None => read_local_file(path, MAX_FILE_BYTES, &["csv", "txt"]),
    }
    .map_err(|error| {
        FrCompileError::new(
            "InvalidOptions",
            format!("cannot read local .csv/.txt input path: {error}"),
        )
    })?;
    String::from_utf8(bytes)
        .map_err(|_| FrCompileError::new("InvalidOptions", "input file must be UTF-8 text"))
}

fn text_or_path(
    text: &Option<String>,
    path: &Option<String>,
    filename: Option<&str>,
    role: &str,
    allowed_root: Option<&Path>,
) -> Result<(String, Option<String>), FrCompileError> {
    match (text, path) {
        (Some(text), None) => {
            if text.len() > MAX_INLINE_BYTES {
                return Err(FrCompileError::new(
                    "InvalidOptions",
                    format!("{role} inline text exceeds 512 KiB"),
                ));
            }
            Ok((text.clone(), filename.map(str::to_owned)))
        }
        (None, Some(path)) => Ok((
            read_input_path(path, allowed_root)?,
            filename.map(str::to_owned).or_else(|| Some(path.clone())),
        )),
        (Some(_), Some(_)) => Err(FrCompileError::new(
            "InvalidOptions",
            format!("{role} may specify either text or path, not both"),
        )),
        (None, None) => Err(FrCompileError::new(
            "InvalidOptions",
            format!("{role} requires text or path"),
        )),
    }
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn output_dir_path(raw: &Path) -> Result<PathBuf, FrCompileError> {
    let text = raw.to_string_lossy();
    #[cfg(windows)]
    let normalized_text = crate::profile_file::normalize_windows_verbatim_drive(text.as_ref());
    #[cfg(not(windows))]
    let normalized_text = text.as_ref();
    if normalized_text.trim().is_empty()
        || normalized_text.starts_with("\\\\")
        || normalized_text.starts_with("//")
        || normalized_text.bytes().any(|byte| byte < 0x20)
    {
        return Err(FrCompileError::new(
            "InvalidOptions",
            "output-dir must be a non-empty local path and may not be a UNC path",
        ));
    }
    let check_path = Path::new(normalized_text);
    if check_path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(FrCompileError::new(
            "InvalidOptions",
            "output-dir may not contain parent traversal segments",
        ));
    }
    fs::create_dir_all(check_path).map_err(|error| {
        FrCompileError::new(
            "InvalidOptions",
            format!("cannot create output-dir: {error}"),
        )
    })?;
    let symlink_meta = fs::symlink_metadata(check_path).map_err(|error| {
        FrCompileError::new(
            "InvalidOptions",
            format!("cannot inspect output-dir: {error}"),
        )
    })?;
    if !symlink_meta.is_dir() || is_reparse_point(&symlink_meta) {
        return Err(FrCompileError::new(
            "InvalidOptions",
            "output-dir must be a local directory and may not be a link",
        ));
    }
    let canonical = fs::canonicalize(check_path).map_err(|error| {
        FrCompileError::new(
            "InvalidOptions",
            format!("cannot resolve output-dir: {error}"),
        )
    })?;
    let normalized = strip_verbatim_prefix(&canonical)?;
    Ok(PathBuf::from(normalized))
}

fn sanitize_stem(value: &str) -> String {
    let mut stem = String::new();
    for character in value.chars().flat_map(|character| character.to_lowercase()) {
        if character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || character == '_'
            || character == '-'
        {
            stem.push(character);
        } else if !stem.ends_with('-') {
            stem.push('-');
        }
        if stem.len() >= 32 {
            break;
        }
    }
    let stem = stem.trim_matches('-').to_owned();
    let lower = stem.to_ascii_lowercase();
    let reserved = lower == "con"
        || lower == "prn"
        || lower == "aux"
        || lower == "nul"
        || (lower.len() == 4
            && (lower.starts_with("com") || lower.starts_with("lpt"))
            && lower.as_bytes()[3].is_ascii_digit());
    if stem.is_empty() || reserved {
        "headphone-fr".into()
    } else {
        stem
    }
}

fn strip_verbatim_prefix(path: &Path) -> Result<String, FrCompileError> {
    let value = path.to_string_lossy().into_owned();
    if let Some(rest) = value.strip_prefix(r"\\?\") {
        if matches!(rest.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()) {
            return Ok(rest.to_owned());
        }
        return Err(FrCompileError::new(
            "InvalidOptions",
            "output-dir may not resolve to a UNC or device path",
        ));
    }
    if value.starts_with("\\\\") || value.starts_with("//") {
        return Err(FrCompileError::new(
            "InvalidOptions",
            "output-dir may not resolve to a UNC or device path",
        ));
    }
    Ok(value)
}

fn clean_reference(value: &str) -> String {
    let mut out = value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    out = out.trim().to_owned();
    if out.is_empty() {
        out = "headphone-fr".into();
    }
    let mut end = out.len().min(128);
    while !out.is_char_boundary(end) {
        end -= 1;
    }
    out.truncate(end);
    out
}

fn signed_db(value: f32) -> String {
    format!("{value:+.1}")
}

fn make_reference(
    request: &CompileRequest,
    input: &Hptf5128Import,
    mode: &str,
    shelf: ShelfParameters,
) -> String {
    let name = request
        .name
        .as_deref()
        .or(input.model.as_deref())
        .unwrap_or("headphone-fr");
    let descriptor = match mode {
        "raw-5128" => "5128 DF".to_owned(),
        "raw-gras-711" => "GRAS KEMAR DF".to_owned(),
        "raw-custom-target" => "custom target".to_owned(),
        "relative-error" => "relative error".to_owned(),
        "direct-eq" => "direct EQ".to_owned(),
        _ => "FR".to_owned(),
    };
    let shelf_descriptor = if shelf.bass_shelf_db == 0.0 && shelf.treble_shelf_db == 0.0 {
        String::new()
    } else {
        format!(
            " {}/{} dB shelf",
            signed_db(shelf.bass_shelf_db),
            signed_db(shelf.treble_shelf_db)
        )
    };
    clean_reference(&format!("{} ({}{})", name, descriptor, shelf_descriptor))
}

fn wav_bytes(channels: &[Vec<f32>]) -> Result<Vec<u8>, FrCompileError> {
    if channels.is_empty()
        || channels.len() > 2
        || channels.iter().any(|channel| channel.is_empty())
    {
        return Err(FrCompileError::new(
            "InvalidOptions",
            "WAV requires one or two non-empty channels",
        ));
    }
    let taps = channels[0].len();
    if channels
        .iter()
        .any(|channel| channel.len() != taps || channel.iter().any(|value| !value.is_finite()))
    {
        return Err(FrCompileError::new(
            "NonFinite",
            "FIR contains a non-finite sample or mismatched channel length",
        ));
    }
    let channels_count = channels.len();
    let data_bytes = taps
        .checked_mul(channels_count)
        .and_then(|value| value.checked_mul(4))
        .ok_or_else(|| FrCompileError::new("InvalidOptions", "FIR is too large for a WAV file"))?;
    let riff_size = 36usize
        .checked_add(data_bytes)
        .ok_or_else(|| FrCompileError::new("InvalidOptions", "WAV size overflow"))?;
    let mut bytes = Vec::with_capacity(44 + data_bytes);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(
        &u32::try_from(riff_size)
            .map_err(|_| FrCompileError::new("InvalidOptions", "WAV is too large"))?
            .to_le_bytes(),
    );
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&(channels_count as u16).to_le_bytes());
    bytes.extend_from_slice(&SAMPLE_RATE_HZ.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE_HZ * channels_count as u32 * 4).to_le_bytes());
    bytes.extend_from_slice(&((channels_count * 4) as u16).to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(
        &u32::try_from(data_bytes)
            .map_err(|_| FrCompileError::new("InvalidOptions", "WAV is too large"))?
            .to_le_bytes(),
    );
    for index in 0..taps {
        for channel in channels {
            bytes.extend_from_slice(&channel[index].to_le_bytes());
        }
    }
    Ok(bytes)
}

fn atomic_write(
    output_dir: &Path,
    destination: &Path,
    bytes: &[u8],
    digest: &str,
) -> Result<(), FrCompileError> {
    if let Ok(meta) = fs::symlink_metadata(destination) {
        if is_reparse_point(&meta) || !meta.file_type().is_file() {
            return Err(FrCompileError::new(
                "OutputWriteFailed",
                "destination FIR path is not a regular file",
            ));
        }
        if let Ok(existing) = fs::read(destination)
            && sha256_hex(&existing) == digest
        {
            return Ok(());
        }
    }
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = output_dir.join(format!(
        ".{}.{}.{}.tmp",
        destination
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("fir"),
        std::process::id(),
        counter
    ));
    fs::write(&temp, bytes).map_err(|error| {
        FrCompileError::new(
            "OutputWriteFailed",
            format!("cannot write temporary FIR: {error}"),
        )
    })?;
    match fs::rename(&temp, destination) {
        Ok(()) => Ok(()),
        Err(first) => {
            if let Ok(meta) = fs::symlink_metadata(destination) {
                if is_reparse_point(&meta) || !meta.file_type().is_file() {
                    let _ = fs::remove_file(&temp);
                    return Err(FrCompileError::new(
                        "OutputWriteFailed",
                        "destination FIR path is not a regular file",
                    ));
                }
                if let Ok(existing) = fs::read(destination)
                    && sha256_hex(&existing) == digest
                {
                    let _ = fs::remove_file(&temp);
                    return Ok(());
                }
                fs::remove_file(destination).map_err(|error| {
                    let _ = fs::remove_file(&temp);
                    FrCompileError::new(
                        "OutputWriteFailed",
                        format!("cannot replace existing FIR: {error}"),
                    )
                })?;
                fs::rename(&temp, destination).map_err(|error| {
                    let _ = fs::remove_file(&temp);
                    FrCompileError::new(
                        "OutputWriteFailed",
                        format!("cannot finalize FIR: {error}"),
                    )
                })
            } else {
                let _ = fs::remove_file(&temp);
                Err(FrCompileError::new(
                    "OutputWriteFailed",
                    format!("cannot finalize FIR: {first}"),
                ))
            }
        }
    }
}

fn t7_summary(reports: &[T7Report], preamp_db: f32) -> T7Summary {
    let gain_1khz_db = reports
        .iter()
        .max_by(|left, right| {
            (left.gain_1khz_db - preamp_db)
                .abs()
                .total_cmp(&(right.gain_1khz_db - preamp_db).abs())
        })
        .map(|report| report.gain_1khz_db)
        .unwrap_or(0.0);
    T7Summary {
        pre_onset_db: reports
            .iter()
            .map(|report| report.pre_onset_db)
            .fold(f32::NEG_INFINITY, f32::max),
        max_gain_db: reports
            .iter()
            .map(|report| report.max_gain_db)
            .fold(f32::NEG_INFINITY, f32::max),
        gain_1khz_db,
        min_phase: reports.iter().all(|report| report.min_phase),
        passed: reports.iter().all(|report| report.passed),
    }
}

/// Compile one or two FR curves into a shared-preamp, minimum-phase FIR WAV.
pub fn compile_hptf_fr(
    request: &CompileRequest,
    output_dir: &Path,
) -> Result<CompileResult, FrCompileError> {
    compile_hptf_fr_with_allowed_root(request, output_dir, None)
}

/// Compile one or two FR curves into a shared-preamp, minimum-phase FIR WAV,
/// optionally confining any filesystem FR input paths strictly inside `allowed_root`.
pub fn compile_hptf_fr_with_allowed_root(
    request: &CompileRequest,
    output_dir: &Path,
    allowed_root: Option<&Path>,
) -> Result<CompileResult, FrCompileError> {
    if request.taps < 2 || request.taps > 65_536 {
        return Err(FrCompileError::new(
            "InvalidOptions",
            "taps must be between 2 and 65536",
        ));
    }
    let validated_allowed_root = match allowed_root {
        Some(root) => Some(canonicalize_allowed_root(root).map_err(|error| {
            FrCompileError::new("InvalidOptions", format!("invalid allowed-root: {error}"))
        })?),
        None => None,
    };
    let output_dir = output_dir_path(output_dir)?;
    let (left_text, left_filename) = text_or_path(
        &request.left_text,
        &request.left_path,
        request.left_filename.as_deref(),
        "left input",
        validated_allowed_root.as_deref(),
    )?;
    let left = parse_fr_input_internal(&left_text, &request.format, left_filename.as_deref())?;
    let right = match (&request.right_text, &request.right_path) {
        (None, None) => None,
        _ => {
            let (text, filename) = text_or_path(
                &request.right_text,
                &request.right_path,
                request.right_filename.as_deref(),
                "right input",
                validated_allowed_root.as_deref(),
            )?;
            Some(parse_fr_input_internal(
                &text,
                &request.format,
                filename.as_deref(),
            )?)
        }
    };
    let target = if request.curve_mode == "raw-custom-target" {
        let (text, filename) = match (&request.target_text, &request.target_path) {
            (Some(text), None) => {
                if text.len() > MAX_INLINE_BYTES {
                    return Err(FrCompileError::new(
                        "InvalidOptions",
                        "target inline text exceeds 512 KiB",
                    ));
                }
                (text.clone(), request.target_filename.clone())
            }
            (None, Some(path)) => (
                read_input_path(path, validated_allowed_root.as_deref())?,
                request
                    .target_filename
                    .clone()
                    .or_else(|| Some(path.clone())),
            ),
            (Some(_), Some(_)) => {
                return Err(FrCompileError::new(
                    "InvalidOptions",
                    "target may specify either text or path, not both",
                ));
            }
            (None, None) => {
                return Err(FrCompileError::new(
                    "InvalidOptions",
                    "raw-custom-target requires targetText or targetPath",
                ));
            }
        };
        Some(parse_fr_input_internal(&text, &request.format, filename.as_deref())?.import)
    } else {
        None
    };
    let (shelf, shelf_preset, shelf_warnings) = resolve_shelf(request)?;
    let (left_curve, source, _, mut warnings) = curve_for_input(
        &left.import,
        target.as_ref(),
        request.target_is_inverse,
        &request.curve_mode,
        request.max_boost_db,
    )?;
    for warning in shelf_warnings {
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }
    let right_curve = if let Some(right) = &right {
        let (curve, _, _, right_warnings) = curve_for_input(
            &right.import,
            target.as_ref(),
            request.target_is_inverse,
            &request.curve_mode,
            request.max_boost_db,
        )?;
        for warning in right_warnings {
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }
        Some(curve)
    } else {
        None
    };
    let shelf_values = left_curve
        .frequencies_hz
        .iter()
        .map(|frequency| anchored_shelf_db(*frequency, shelf))
        .collect::<Vec<_>>();
    let combined_left = left_curve
        .gain_db
        .iter()
        .zip(&shelf_values)
        .map(|(base, shelf)| base + shelf)
        .collect::<Vec<_>>();
    let combined_right = right_curve.as_ref().map(|curve| {
        curve
            .gain_db
            .iter()
            .zip(&shelf_values)
            .map(|(base, shelf)| base + shelf)
            .collect::<Vec<_>>()
    });
    if combined_left
        .iter()
        .chain(combined_right.as_ref().into_iter().flatten())
        .any(|value| !value.is_finite())
    {
        return Err(FrCompileError::new(
            "NonFinite",
            "combined correction curve contains a non-finite value",
        ));
    }
    let peak_db = combined_left
        .iter()
        .chain(combined_right.as_ref().into_iter().flatten())
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    let mut preamp_db = if peak_db > 0.0 { -(peak_db + 0.2) } else { 0.0 };
    let final_left = combined_left
        .iter()
        .map(|value| value + preamp_db)
        .collect::<Vec<_>>();
    let final_right = combined_right.as_ref().map(|values| {
        values
            .iter()
            .map(|value| value + preamp_db)
            .collect::<Vec<_>>()
    });
    let make_fir = |curve: &CalibrationCurve, values: Vec<f32>, target_1khz_db: f32| {
        let curve = CalibrationCurve {
            frequencies_hz: curve.frequencies_hz.clone(),
            gain_db: values,
            reference_residual_db: None,
        };
        let fir = curve.minimum_phase_fir(request.taps).ok_or_else(|| {
            FrCompileError::new(
                "InvalidOptions",
                "minimum-phase FIR synthesis rejected the curve",
            )
        })?;
        let report = verify_t7_fir(&fir, target_1khz_db);
        Ok::<_, FrCompileError>((fir, report))
    };
    let (left_fir, left_report) = make_fir(&left_curve, final_left, preamp_db)?;
    let (mut channels, mut reports) =
        if let (Some(curve), Some(values)) = (&right_curve, final_right) {
            let (right_fir, right_report) = make_fir(curve, values, preamp_db)?;
            (vec![left_fir, right_fir], vec![left_report, right_report])
        } else {
            (vec![left_fir], vec![left_report])
        };
    // Guard against minor windowing overshoot (> 0 dB) on cut-only or near-unity
    // curves by trimming all channels with the same linear scalar so stereo L/R
    // balance, minimum-phase onset, and 1 kHz anchor alignment stay exact.
    let realized_peak_db = reports
        .iter()
        .map(|report| report.max_gain_db)
        .fold(f32::NEG_INFINITY, f32::max);
    if realized_peak_db > 0.0 && realized_peak_db.is_finite() {
        let trim_db = realized_peak_db + 0.05;
        let scale = 10f32.powf(-trim_db / 20.0);
        preamp_db -= trim_db;
        for channel in &mut channels {
            for sample in channel {
                *sample *= scale;
            }
        }
        reports = channels
            .iter()
            .map(|fir| verify_t7_fir(fir, preamp_db))
            .collect();
    }
    if reports.iter().any(|report| !report.passed) {
        return Err(FrCompileError::new(
            "T7GateFailed",
            "minimum-phase FIR failed the T7 pre-onset, gain, anchor, or phase gate",
        ));
    }
    let bytes = wav_bytes(&channels)?;
    let digest = sha256_hex(&bytes);
    let model_stem = request
        .name
        .as_deref()
        .or(left.import.model.as_deref())
        .or(left_filename
            .as_deref()
            .and_then(|value| Path::new(value).file_stem().and_then(|stem| stem.to_str())))
        .unwrap_or("headphone-fr");
    let stem = sanitize_stem(model_stem);
    let filename = format!("{}-{}-{}.wav", stem, shelf_preset, &digest[..8]);
    let destination = output_dir.join(filename);
    let fir_file = strip_verbatim_prefix(&destination)?;
    ProfileKind::HptfFir.validate(&fir_file).map_err(|error| {
        FrCompileError::new(
            "InvalidOptions",
            format!("compiled FIR output path is invalid: {error}"),
        )
    })?;
    atomic_write(&output_dir, &destination, &bytes, &digest)?;
    let reference = make_reference(request, &left.import, &request.curve_mode, shelf);
    let detected_rig = match left.import.rig {
        Rig::Bk5128 => "5128",
        Rig::Gras711 => "711",
        Rig::Unknown => "unknown",
    };
    Ok(CompileResult {
        fir_file,
        digest,
        source,
        reference,
        compensation_policy: "auto".into(),
        channels: channels.len(),
        sample_rate_hz: SAMPLE_RATE_HZ,
        taps: request.taps,
        preamp_db,
        detected_format: left.detected_format,
        detected_rig: detected_rig.into(),
        curve_mode: request.curve_mode.clone(),
        shelf_preset,
        shelf,
        warnings,
        t7: t7_summary(&reports, preamp_db),
    })
}

fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character.is_control() => {
                out.push_str(&format!("\\u{:04x}", character as u32))
            }
            character => out.push(character),
        }
    }
    out
}

fn json_quote(value: &str) -> String {
    format!("\"{}\"", json_escape(value))
}

fn json_f32(value: f32) -> String {
    if !value.is_finite() {
        return "null".into();
    }
    let normalized = if value == 0.0 { 0.0 } else { value };
    format!("{normalized}")
}

/// Serialize the frozen success response without a JSON dependency.
pub fn compile_result_json(result: &CompileResult) -> String {
    let warnings = result
        .warnings
        .iter()
        .map(|warning| json_quote(warning))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"ok\":true,\"firFile\":{},\"digest\":{},\"source\":{},\"reference\":{},\"compensationPolicy\":{},\"channels\":{},\"sampleRateHz\":{},\"taps\":{},\"preampDb\":{},\"detectedFormat\":{},\"detectedRig\":{},\"curveMode\":{},\"shelfPreset\":{},\"shelf\":{{\"bassShelfDb\":{},\"bassShelfHz\":{},\"trebleShelfDb\":{},\"trebleShelfHz\":{},\"shelfQ\":{}}},\"warnings\":[{}],\"t7\":{{\"preOnsetDb\":{},\"maxGainDb\":{},\"gain1khzDb\":{},\"minPhase\":{},\"passed\":{}}}}}",
        json_quote(&result.fir_file),
        json_quote(&result.digest),
        json_quote(&result.source),
        json_quote(&result.reference),
        json_quote(&result.compensation_policy),
        result.channels,
        result.sample_rate_hz,
        result.taps,
        json_f32(result.preamp_db),
        json_quote(&result.detected_format),
        json_quote(&result.detected_rig),
        json_quote(&result.curve_mode),
        json_quote(&result.shelf_preset),
        json_f32(result.shelf.bass_shelf_db),
        json_f32(result.shelf.bass_shelf_hz),
        json_f32(result.shelf.treble_shelf_db),
        json_f32(result.shelf.treble_shelf_hz),
        json_f32(result.shelf.shelf_q),
        warnings,
        json_f32(result.t7.pre_onset_db),
        json_f32(result.t7.max_gain_db),
        json_f32(result.t7.gain_1khz_db),
        result.t7.min_phase,
        result.t7.passed,
    )
}

/// Serialize a validation/domain error using the frozen CLI shape.
pub fn compile_error_json(error: &FrCompileError) -> String {
    format!(
        "{{\"ok\":false,\"error\":{},\"detail\":{}}}",
        json_quote(&error.code),
        json_quote(&error.detail)
    )
}

#[derive(Clone, Debug, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Object(BTreeMap<String, JsonValue>),
    Array(Vec<JsonValue>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            position: 0,
        }
    }

    fn parse(mut self) -> Result<JsonValue, FrCompileError> {
        let value = self.value(0)?;
        self.whitespace();
        if self.position != self.bytes.len() {
            return Err(FrCompileError::new(
                "InvalidJson",
                "trailing bytes after JSON value",
            ));
        }
        Ok(value)
    }

    fn whitespace(&mut self) {
        while self
            .bytes
            .get(self.position)
            .is_some_and(|byte| matches!(byte, b' ' | b'\n' | b'\r' | b'\t'))
        {
            self.position += 1;
        }
    }

    fn take(&mut self, expected: u8) -> Result<(), FrCompileError> {
        if self.bytes.get(self.position) == Some(&expected) {
            self.position += 1;
            Ok(())
        } else {
            Err(FrCompileError::new(
                "InvalidJson",
                "unexpected JSON character",
            ))
        }
    }

    fn value(&mut self, depth: usize) -> Result<JsonValue, FrCompileError> {
        if depth >= JSON_MAX_DEPTH {
            return Err(FrCompileError::new(
                "InvalidJson",
                "JSON nesting depth exceeded",
            ));
        }
        self.whitespace();
        match self.bytes.get(self.position).copied() {
            Some(b'n') => {
                self.literal(b"null")?;
                Ok(JsonValue::Null)
            }
            Some(b't') => {
                self.literal(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') => {
                self.literal(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            Some(b'"') => Ok(JsonValue::String(self.string()?)),
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(byte) if byte == b'-' || byte.is_ascii_digit() => {
                Ok(JsonValue::Number(self.number()?))
            }
            _ => Err(FrCompileError::new("InvalidJson", "expected a JSON value")),
        }
    }

    fn literal(&mut self, literal: &[u8]) -> Result<(), FrCompileError> {
        if self.bytes.get(self.position..self.position + literal.len()) == Some(literal) {
            self.position += literal.len();
            Ok(())
        } else {
            Err(FrCompileError::new("InvalidJson", "invalid JSON literal"))
        }
    }

    fn object(&mut self, depth: usize) -> Result<JsonValue, FrCompileError> {
        self.take(b'{')?;
        let mut object = BTreeMap::new();
        self.whitespace();
        if self.bytes.get(self.position) == Some(&b'}') {
            self.position += 1;
            return Ok(JsonValue::Object(object));
        }
        loop {
            self.whitespace();
            let key = self.string()?;
            self.whitespace();
            self.take(b':')?;
            let value = self.value(depth)?;
            object.insert(key, value);
            self.whitespace();
            match self.bytes.get(self.position).copied() {
                Some(b',') => self.position += 1,
                Some(b'}') => {
                    self.position += 1;
                    break;
                }
                _ => {
                    return Err(FrCompileError::new(
                        "InvalidJson",
                        "object needs comma or closing brace",
                    ));
                }
            }
        }
        Ok(JsonValue::Object(object))
    }

    fn array(&mut self, depth: usize) -> Result<JsonValue, FrCompileError> {
        self.take(b'[')?;
        let mut array = Vec::new();
        self.whitespace();
        if self.bytes.get(self.position) == Some(&b']') {
            self.position += 1;
            return Ok(JsonValue::Array(array));
        }
        loop {
            array.push(self.value(depth)?);
            self.whitespace();
            match self.bytes.get(self.position).copied() {
                Some(b',') => self.position += 1,
                Some(b']') => {
                    self.position += 1;
                    break;
                }
                _ => {
                    return Err(FrCompileError::new(
                        "InvalidJson",
                        "array needs comma or closing bracket",
                    ));
                }
            }
        }
        Ok(JsonValue::Array(array))
    }

    fn string(&mut self) -> Result<String, FrCompileError> {
        self.take(b'"')?;
        let mut result = String::new();
        while let Some(byte) = self.bytes.get(self.position).copied() {
            self.position += 1;
            match byte {
                b'"' => return Ok(result),
                b'\\' => {
                    let escaped = self.bytes.get(self.position).copied().ok_or_else(|| {
                        FrCompileError::new("InvalidJson", "unfinished string escape")
                    })?;
                    self.position += 1;
                    match escaped {
                        b'"' => result.push('"'),
                        b'\\' => result.push('\\'),
                        b'/' => result.push('/'),
                        b'b' => result.push('\u{0008}'),
                        b'f' => result.push('\u{000c}'),
                        b'n' => result.push('\n'),
                        b'r' => result.push('\r'),
                        b't' => result.push('\t'),
                        b'u' => result.push(parse_unicode_escape(self)?),
                        _ => {
                            return Err(FrCompileError::new(
                                "InvalidJson",
                                "unknown string escape",
                            ));
                        }
                    }
                }
                byte if byte < 0x20 => {
                    return Err(FrCompileError::new(
                        "InvalidJson",
                        "control byte in JSON string",
                    ));
                }
                byte if byte < 0x80 => result.push(byte as char),
                _ => {
                    let start = self.position - 1;
                    while self.position < self.bytes.len()
                        && (self.bytes[self.position] & 0xc0) == 0x80
                    {
                        self.position += 1;
                    }
                    let slice = &self.bytes[start..self.position];
                    let string = std::str::from_utf8(slice).map_err(|_| {
                        FrCompileError::new("InvalidJson", "invalid UTF-8 in JSON string")
                    })?;
                    result.push_str(string);
                }
            }
        }
        Err(FrCompileError::new(
            "InvalidJson",
            "unterminated JSON string",
        ))
    }

    fn number(&mut self) -> Result<f64, FrCompileError> {
        let start = self.position;
        if self.bytes.get(self.position) == Some(&b'-') {
            self.position += 1;
        }
        match self.bytes.get(self.position) {
            Some(b'0') => self.position += 1,
            Some(byte) if byte.is_ascii_digit() => {
                while self
                    .bytes
                    .get(self.position)
                    .is_some_and(|byte| byte.is_ascii_digit())
                {
                    self.position += 1;
                }
            }
            _ => return Err(FrCompileError::new("InvalidJson", "invalid JSON number")),
        }
        if self.bytes.get(self.position) == Some(&b'.') {
            self.position += 1;
            let fraction_start = self.position;
            while self
                .bytes
                .get(self.position)
                .is_some_and(|byte| byte.is_ascii_digit())
            {
                self.position += 1;
            }
            if self.position == fraction_start {
                return Err(FrCompileError::new("InvalidJson", "invalid JSON fraction"));
            }
        }
        if self
            .bytes
            .get(self.position)
            .is_some_and(|byte| *byte == b'e' || *byte == b'E')
        {
            self.position += 1;
            if self
                .bytes
                .get(self.position)
                .is_some_and(|byte| *byte == b'+' || *byte == b'-')
            {
                self.position += 1;
            }
            let exponent_start = self.position;
            while self
                .bytes
                .get(self.position)
                .is_some_and(|byte| byte.is_ascii_digit())
            {
                self.position += 1;
            }
            if self.position == exponent_start {
                return Err(FrCompileError::new("InvalidJson", "invalid JSON exponent"));
            }
        }
        let string = std::str::from_utf8(&self.bytes[start..self.position]).unwrap();
        let value = string
            .parse::<f64>()
            .map_err(|_| FrCompileError::new("InvalidJson", "invalid JSON number"))?;
        if !value.is_finite() {
            return Err(FrCompileError::new(
                "InvalidJson",
                "JSON number is not finite",
            ));
        }
        Ok(value)
    }
}

fn hex_digit(byte: u8) -> Result<u32, FrCompileError> {
    match byte {
        b'0'..=b'9' => Ok(u32::from(byte - b'0')),
        b'a'..=b'f' => Ok(u32::from(byte - b'a' + 10)),
        b'A'..=b'F' => Ok(u32::from(byte - b'A' + 10)),
        _ => Err(FrCompileError::new("InvalidJson", "invalid Unicode escape")),
    }
}

fn parse_unicode_unit(parser: &mut JsonParser<'_>) -> Result<u16, FrCompileError> {
    let mut value = 0u16;
    for _ in 0..4 {
        let byte = parser
            .bytes
            .get(parser.position)
            .copied()
            .ok_or_else(|| FrCompileError::new("InvalidJson", "short Unicode escape"))?;
        parser.position += 1;
        value = value * 16 + u16::try_from(hex_digit(byte)?).unwrap();
    }
    Ok(value)
}

fn parse_unicode_escape(parser: &mut JsonParser<'_>) -> Result<char, FrCompileError> {
    let unit = parse_unicode_unit(parser)?;
    if (0xd800..=0xdbff).contains(&unit) {
        if parser.bytes.get(parser.position..parser.position + 2) != Some(b"\\u") {
            return Err(FrCompileError::new(
                "InvalidJson",
                "high surrogate lacks a low surrogate",
            ));
        }
        parser.position += 2;
        let low = parse_unicode_unit(parser)?;
        if !(0xdc00..=0xdfff).contains(&low) {
            return Err(FrCompileError::new("InvalidJson", "invalid low surrogate"));
        }
        let codepoint = 0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(low) - 0xdc00);
        char::from_u32(codepoint)
            .ok_or_else(|| FrCompileError::new("InvalidJson", "invalid Unicode codepoint"))
    } else if (0xdc00..=0xdfff).contains(&unit) {
        Err(FrCompileError::new("InvalidJson", "unpaired low surrogate"))
    } else {
        char::from_u32(u32::from(unit))
            .ok_or_else(|| FrCompileError::new("InvalidJson", "invalid Unicode codepoint"))
    }
}

fn value_string(
    object: &BTreeMap<String, JsonValue>,
    key: &str,
) -> Result<Option<String>, FrCompileError> {
    match object.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(FrCompileError::new(
            "InvalidOptions",
            format!("{key} must be a string or null"),
        )),
    }
}

fn value_bool(
    object: &BTreeMap<String, JsonValue>,
    key: &str,
    default: bool,
) -> Result<bool, FrCompileError> {
    match object.get(key) {
        None | Some(JsonValue::Null) => Ok(default),
        Some(JsonValue::Bool(value)) => Ok(*value),
        Some(_) => Err(FrCompileError::new(
            "InvalidOptions",
            format!("{key} must be boolean"),
        )),
    }
}

fn value_f32(
    object: &BTreeMap<String, JsonValue>,
    key: &str,
) -> Result<Option<f32>, FrCompileError> {
    match object.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Number(value))
            if value.is_finite() && *value >= f32::MIN as f64 && *value <= f32::MAX as f64 =>
        {
            Ok(Some(*value as f32))
        }
        Some(_) => Err(FrCompileError::new(
            "InvalidOptions",
            format!("{key} must be a finite number or null"),
        )),
    }
}

fn value_usize(
    object: &BTreeMap<String, JsonValue>,
    key: &str,
    default: usize,
) -> Result<usize, FrCompileError> {
    match object.get(key) {
        None | Some(JsonValue::Null) => Ok(default),
        Some(JsonValue::Number(value))
            if value.is_finite()
                && *value >= 0.0
                && value.fract() == 0.0
                && *value <= usize::MAX as f64 =>
        {
            Ok(*value as usize)
        }
        Some(_) => Err(FrCompileError::new(
            "InvalidOptions",
            format!("{key} must be a non-negative integer"),
        )),
    }
}

/// Parse a compile request using a strict, dependency-free JSON parser.
pub fn parse_compile_request_json(text: &str) -> Result<CompileRequest, FrCompileError> {
    if text.len() > MAX_REQUEST_JSON_BYTES {
        return Err(FrCompileError::new(
            "InvalidOptions",
            "request JSON exceeds 1 MiB",
        ));
    }
    let value = JsonParser::new(text).parse()?;
    let JsonValue::Object(object) = value else {
        return Err(FrCompileError::new(
            "InvalidOptions",
            "request JSON must be an object",
        ));
    };
    let mut request = CompileRequest::default();
    if let Some(value) = value_string(&object, "format")? {
        request.format = value;
    }
    if let Some(value) = value_string(&object, "curveMode")? {
        request.curve_mode = value;
    }
    request.left_text = value_string(&object, "leftText")?;
    request.left_path = value_string(&object, "leftPath")?;
    request.left_filename = value_string(&object, "leftFilename")?;
    request.right_text = value_string(&object, "rightText")?;
    request.right_path = value_string(&object, "rightPath")?;
    request.right_filename = value_string(&object, "rightFilename")?;
    request.target_text = value_string(&object, "targetText")?;
    request.target_path = value_string(&object, "targetPath")?;
    request.target_filename = value_string(&object, "targetFilename")?;
    request.target_is_inverse = value_bool(&object, "targetIsInverse", false)?;
    if let Some(value) = value_string(&object, "shelfPreset")? {
        request.shelf_preset = value;
    }
    request.bass_shelf_db = value_f32(&object, "bassShelfDb")?;
    request.bass_shelf_hz = value_f32(&object, "bassShelfHz")?;
    request.treble_shelf_db = value_f32(&object, "trebleShelfDb")?;
    request.treble_shelf_hz = value_f32(&object, "trebleShelfHz")?;
    request.shelf_q = value_f32(&object, "shelfQ")?;
    request.taps = value_usize(&object, "taps", DEFAULT_TAPS)?;
    request.max_boost_db = value_f32(&object, "maxBoostDb")?.unwrap_or(6.0);
    request.name = value_string(&object, "name")?;
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FR: &str = "\u{feff}# Model: HD600\n# Rig: 5128\n# Compensation: raw\nfrequency,raw,target,error\n20.00,-3,0,0\n998.46,-1,0,0\n19955.54,2,0,0\n";

    #[test]
    fn robust_parser_handles_bom_log_grid_and_metadata() {
        let parsed = parse_fr_text(FR, "auto", Some("Diffuse field 5128.csv")).unwrap();
        assert_eq!(parsed.model.as_deref(), Some("HD600"));
        assert_eq!(parsed.rig, Rig::Bk5128);
        assert_eq!(parsed.response.frequencies_hz[1], 998.46);
        assert_eq!(parsed.response.db, vec![-3.0, -1.0, 2.0]);
    }

    #[test]
    fn rew_parser_selects_spl_and_ignores_phase() {
        let text = "* Model: fixture\n* Rig: GRAS 43AG\n* Freq(Hz) SPL(dB) Phase(degrees)\n20 1 -90\n1.000e+03 0 0\n20000 -1 90\n";
        let parsed = parse_fr_text(text, "txt", None).unwrap();
        assert_eq!(parsed.response.db, vec![1.0, 0.0, -1.0]);
        assert_eq!(parsed.rig, Rig::Gras711);
    }

    #[test]
    fn shelf_limits_have_the_expected_asymptotes_and_anchor() {
        let gain = 6.4;
        let low = low_shelf_db(0.0001, gain, 125.0, std::f32::consts::FRAC_1_SQRT_2);
        let low_high = low_shelf_db(10_000_000.0, gain, 125.0, std::f32::consts::FRAC_1_SQRT_2);
        assert!((low - gain).abs() < 1e-3);
        assert!(low_high.abs() < 1e-3);
        assert!(
            (low_shelf_db(125.0, gain, 125.0, std::f32::consts::FRAC_1_SQRT_2,) - gain / 2.0).abs()
                < 1e-4
        );
        let shelf = ShelfParameters {
            bass_shelf_db: 6.4,
            bass_shelf_hz: 125.0,
            treble_shelf_db: -1.4,
            treble_shelf_hz: 2_500.0,
            shelf_q: std::f32::consts::FRAC_1_SQRT_2,
        };
        assert_eq!(anchored_shelf_db(1000.0, shelf), 0.0);
    }

    #[test]
    fn json_parser_decodes_surrogate_pairs_and_ignores_unknown_fields() {
        let request = parse_compile_request_json(
            r#"{"name":"HD \uD83C\uDFA7","unknown":[1,true,null],"taps":256}"#,
        )
        .unwrap();
        assert_eq!(request.name.as_deref(), Some("HD 🎧"));
        assert_eq!(request.taps, 256);
    }

    #[test]
    fn allowed_root_confines_left_right_and_target_paths_and_allows_inline() {
        let base =
            std::env::temp_dir().join(format!("merula-fr-compile-confined-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let base_canon = fs::canonicalize(&base).unwrap();
        let home = base_canon.join("home");
        let outside = base_canon.join("outside");
        let out_dir = home.join("headphone-calibrations");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let inside_left = home.join("left-5128.csv");
        let inside_right = home.join("right-5128.csv");
        let inside_target = home.join("target-5128.csv");
        let outside_file = outside.join("escape-5128.csv");
        fs::write(&inside_left, FR).unwrap();
        fs::write(&inside_right, FR).unwrap();
        fs::write(&inside_target, FR).unwrap();
        fs::write(&outside_file, FR).unwrap();

        // Valid in-root left, right, and target paths succeed.
        let ok_req = CompileRequest {
            curve_mode: "raw-custom-target".into(),
            left_path: Some(inside_left.to_str().unwrap().into()),
            right_path: Some(inside_right.to_str().unwrap().into()),
            target_path: Some(inside_target.to_str().unwrap().into()),
            taps: 256,
            ..CompileRequest::default()
        };
        let compiled = compile_hptf_fr_with_allowed_root(&ok_req, &out_dir, Some(&home)).unwrap();
        assert_eq!(compiled.channels, 2);

        // Inline FR text still works with allowed_root set.
        let inline_req = CompileRequest {
            left_text: Some(FR.into()),
            left_filename: Some("inline-5128.csv".into()),
            taps: 256,
            ..CompileRequest::default()
        };
        assert!(compile_hptf_fr_with_allowed_root(&inline_req, &out_dir, Some(&home)).is_ok());

        // Outside-root leftPath, rightPath, and targetPath are all rejected.
        let bad_left = CompileRequest {
            left_path: Some(outside_file.to_str().unwrap().into()),
            taps: 256,
            ..CompileRequest::default()
        };
        assert_eq!(
            compile_hptf_fr_with_allowed_root(&bad_left, &out_dir, Some(&home))
                .unwrap_err()
                .code,
            "InvalidOptions"
        );

        let bad_right = CompileRequest {
            left_path: Some(inside_left.to_str().unwrap().into()),
            right_path: Some(outside_file.to_str().unwrap().into()),
            taps: 256,
            ..CompileRequest::default()
        };
        assert_eq!(
            compile_hptf_fr_with_allowed_root(&bad_right, &out_dir, Some(&home))
                .unwrap_err()
                .code,
            "InvalidOptions"
        );

        let bad_target = CompileRequest {
            curve_mode: "raw-custom-target".into(),
            left_path: Some(inside_left.to_str().unwrap().into()),
            target_path: Some(outside_file.to_str().unwrap().into()),
            taps: 256,
            ..CompileRequest::default()
        };
        assert_eq!(
            compile_hptf_fr_with_allowed_root(&bad_target, &out_dir, Some(&home))
                .unwrap_err()
                .code,
            "InvalidOptions"
        );

        // Linked directory escape inside allowed_root is rejected.
        let linked = home.join("linked");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let home_str = home.to_str().unwrap();
            let home_cmd = home_str.strip_prefix(r"\\?\").unwrap_or(home_str);
            let outside_str = outside.to_str().unwrap();
            let outside_cmd = outside_str.strip_prefix(r"\\?\").unwrap_or(outside_str);
            let status = std::process::Command::new("cmd.exe")
                .current_dir(home_cmd)
                .args(["/d", "/c", "mklink", "/J", "linked", outside_cmd])
                .creation_flags(0x0800_0000)
                .output()
                .unwrap();
            assert!(status.status.success(), "{status:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &linked).unwrap();

        let bad_link = CompileRequest {
            left_path: Some(linked.join("escape-5128.csv").to_str().unwrap().into()),
            taps: 256,
            ..CompileRequest::default()
        };
        assert_eq!(
            compile_hptf_fr_with_allowed_root(&bad_link, &out_dir, Some(&home))
                .unwrap_err()
                .code,
            "InvalidOptions"
        );

        // Without allowed_root, standalone CLI remains backward-compatible for local files.
        assert!(compile_hptf_fr(&bad_left, &out_dir).is_ok());

        #[cfg(windows)]
        let _ = fs::remove_dir(&linked);
        #[cfg(unix)]
        let _ = fs::remove_file(&linked);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn strip_verbatim_prefix_allows_local_drives_and_rejects_unc_and_device_paths() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\merula\calibrations")).unwrap(),
            r"C:\Users\merula\calibrations"
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\d:\calibrations")).unwrap(),
            r"d:\calibrations"
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Users\merula\calibrations")).unwrap(),
            r"C:\Users\merula\calibrations"
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new("/tmp/merula/calibrations")).unwrap(),
            "/tmp/merula/calibrations"
        );
        // Non-ASCII UTF-8 POSIX paths where byte offset 8 falls mid-character
        // (`/tmp/` = 5 bytes, `é` = 2 bytes -> byte 8 is inside the second `é`).
        assert_eq!(
            strip_verbatim_prefix(Path::new("/tmp/éé")).unwrap(),
            "/tmp/éé"
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new("/tmp/校准/output")).unwrap(),
            "/tmp/校准/output"
        );

        let non_ascii_dir =
            std::env::temp_dir().join(format!("merula-fr-utf8-éé-校准-{}", std::process::id()));
        let _ = fs::remove_dir_all(&non_ascii_dir);
        fs::create_dir_all(&non_ascii_dir).expect("create non-ASCII output dir");
        let resolved = output_dir_path(&non_ascii_dir).expect("resolve non-ASCII output_dir");
        assert!(resolved.ends_with(non_ascii_dir.file_name().unwrap()));
        let _ = fs::remove_dir_all(&non_ascii_dir);

        for rejected in [
            r"\\?\UNC\server\share\calibrations",
            r"\\?\unc\server\share\calibrations",
            r"\\?\Volume{12345678-1234-1234-1234-1234567890ab}\calibrations",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\calibrations",
            r"\\?\pipe\merula",
            r"\\?\C:relative\calibrations",
            r"\\?\C:/forward/calibrations",
            r"\\.\C:\Users\merula\calibrations",
            r"\\.\PhysicalDrive0",
            r"\\server\share\calibrations",
            "//server/share/calibrations",
        ] {
            let err = strip_verbatim_prefix(Path::new(rejected))
                .expect_err(&format!("expected rejection for {rejected}"));
            assert_eq!(err.code, "InvalidOptions", "unexpected code for {rejected}");
        }
    }
}
