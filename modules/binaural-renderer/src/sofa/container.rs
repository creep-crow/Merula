//! NetCDF-4 variable and dimension validation. Never infer axes from lengths.
use super::{
    Measurement, Metadata, Provenance, Result, geometry, invalid,
    resample::{Converter, MAX_RATE, MIN_RATE, delay_samples, hrir_guard, output_frames},
};
use crate::profile_file::MAX_PROFILE_BYTES;
use netcdf_reader::{
    NcAttribute, NcFile, NcOpenOptions, NcSliceInfo, NcSliceInfoElem, NcType, NcVariable,
};

const MAX_INPUT_VALUES: usize = 1 << 24;
const MAX_OUTPUT_VALUES: usize = 1 << 25;

pub(super) struct Asset {
    pub metadata: Metadata,
    pub measurements: Vec<Measurement>,
    /// Head-relative [front, left, up] vectors, M × E.
    pub relative_m: Vec<[f32; 3]>,
    /// Canonical M × R × E × N. Variable-rate rows are zero padded at the end.
    pub ir: Vec<f32>,
    pub delays: Vec<f64>,
    pub taps: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Hrir,
    Room,
}

pub(super) struct Reader {
    file: NcFile,
    pub m: usize,
    pub e: usize,
    n: usize,
}

pub(super) struct Field<'a> {
    pub axes: &'static str,
    pub values: Vec<f64>,
    pub var: &'a NcVariable,
}

fn text(attr: &NcAttribute) -> Result<String> {
    attr.value
        .as_string()
        .map(|s| s.trim_end_matches('\0').trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid(format!("{} must be nonempty text", attr.name)))
}

impl Field<'_> {
    pub fn attribute(&self, name: &str) -> Result<Option<String>> {
        self.var.attribute(name).map(text).transpose()
    }
}

fn validate_samples(var: &NcVariable, values: &[f64]) -> Result<()> {
    let fill = var.attribute("_FillValue").and_then(|v| v.value.as_f64());
    let missing = var
        .attribute("missing_value")
        .and_then(|v| v.value.as_f64());
    // A ten-second offset at 192 kHz is 1,920,000 input samples.
    // delay_samples applies the stricter row-specific duration limit.
    let delay = var.name() == "Data.Delay";
    if values.iter().any(|&x| {
        !x.is_finite() || (!delay && x.abs() >= 1e6) || Some(x) == fill || Some(x) == missing
    }) {
        return Err(invalid(format!("Invalid or missing {} value", var.name())));
    }
    Ok(())
}

impl Reader {
    fn open(bytes: Vec<u8>, kind: Kind) -> Result<Self> {
        if bytes.len() as u64 > MAX_PROFILE_BYTES || !bytes.starts_with(b"\x89HDF\r\n\x1a\n") {
            return Err(invalid("Expected a bounded NetCDF-4 SOFA file"));
        }
        // Keep the verified file in memory. In particular, do not enable HDF5
        // external raw files or links, which would escape the checked handle.
        let file = NcFile::from_owner(
            bytes,
            NcOpenOptions {
                // The WDR room uses four interleaved 12,240,000-byte chunks
                // per half orbit. Keep one row group for sequential slices.
                chunk_cache_bytes: if kind == Kind::Room {
                    48 << 20
                } else {
                    16 << 20
                },
                max_chunk_bytes: 32 << 20,
                max_read_bytes: MAX_INPUT_VALUES * size_of::<f64>(),
                max_object_header_bytes: 4 << 20,
                ..Default::default()
            },
        )
        .map_err(invalid)?;
        let dimension = |name: &str, limit: u64| -> Result<usize> {
            let len = file.dimension(name).map_err(invalid)?.size;
            if !(1..=limit).contains(&len) {
                return Err(invalid(format!("SOFA dimension {name} is out of range")));
            }
            Ok(len as usize)
        };
        if dimension("R", 2)? != 2 || dimension("C", 3)? != 3 || dimension("I", 1)? != 1 {
            return Err(invalid("Expected a binaural SOFA with R=2, C=3 and I=1"));
        }
        let m = dimension("M", 8192)?;
        let e = dimension("E", if kind == Kind::Hrir { 1 } else { 64 })?;
        let n = dimension("N", if kind == Kind::Hrir { 8192 } else { 1 << 20 })?;
        // These products fit usize on the target, but bound the total separately:
        // a compressed file can have plausible dimensions and still expand hugely.
        if m * 2 * e > 65_536 || n > MAX_INPUT_VALUES / (m * 2 * e) {
            return Err(invalid("Data.IR exceeds the decoded SOFA size limit"));
        }
        Ok(Self { file, m, e, n })
    }

    fn global(&self, name: &str) -> Result<String> {
        text(self.file.global_attribute(name).map_err(invalid)?)
    }

    fn optional_text(value: Option<String>) -> Option<String> {
        value
            .map(|value| value.trim_end_matches('\0').trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    fn optional_global(&self, name: &str) -> Option<String> {
        Self::optional_text(
            self.file
                .global_attribute(name)
                .ok()
                .and_then(|attribute| attribute.value.as_string()),
        )
    }

    fn optional_var_attr(&self, variable: &str, name: &str) -> Option<String> {
        Self::optional_text(
            self.file
                .variable(variable)
                .ok()
                .and_then(|var| var.attribute(name))
                .and_then(|attribute| attribute.value.as_string()),
        )
    }

    pub fn legacy_ari(&self) -> bool {
        self.global("APIName")
            .is_ok_and(|name| name == "ARI SOFA API for Matlab/Octave")
            && self
                .global("APIVersion")
                .is_ok_and(|v| legacy_ari_version(&v))
    }

    pub fn has(&self, name: &str) -> Result<bool> {
        Ok(self
            .file
            .variables()
            .map_err(invalid)?
            .iter()
            .any(|v| v.name() == name))
    }

    fn variable(
        &self,
        name: &str,
        allowed: &[&'static str],
    ) -> Result<(&NcVariable, &'static str)> {
        let var = self.file.variable(name).map_err(invalid)?;
        if !matches!(var.dtype(), NcType::Double | NcType::Float)
            || var.attribute("scale_factor").is_some()
            || var.attribute("add_offset").is_some()
        {
            return Err(invalid(format!(
                "{name} must be unpacked floating-point data"
            )));
        }
        let axes = allowed
            .iter()
            .copied()
            .find(|axes| {
                axes.len() == var.ndim()
                    && var.dimensions().iter().zip(axes.bytes()).all(|(dim, id)| {
                        let n = match id {
                            b'M' => self.m,
                            b'R' => 2,
                            b'E' => self.e,
                            b'N' => self.n,
                            b'C' => 3,
                            b'I' => 1,
                            _ => return false,
                        };
                        dim.name.as_bytes() == [id] && dim.size == n as u64
                    })
            })
            .ok_or_else(|| {
                invalid(format!(
                    "Unexpected {name} axes, expected {}",
                    allowed.join("/")
                ))
            })?;
        Ok((var, axes))
    }

    pub fn field(&self, name: &str, allowed: &[&'static str]) -> Result<Field<'_>> {
        let (var, axes) = self.variable(name, allowed)?;
        let data = self.file.read_variable_as_f64(name).map_err(invalid)?;
        if data.len() as u64 != var.num_elements().map_err(invalid)? {
            return Err(invalid(format!("Truncated {name}")));
        }
        let values = data
            .as_slice()
            .ok_or_else(|| invalid("Invalid SOFA field layout"))?;
        validate_samples(var, values)?;
        Ok(Field {
            axes,
            values: values.to_vec(),
            var,
        })
    }

    fn metadata(&self, kind: Kind) -> Result<Metadata> {
        let convention = self.global("SOFAConventions")?;
        let version = self.global("Version")?;
        let convention_version = self.global("SOFAConventionsVersion")?;
        let data_type = self.global("DataType")?;
        let room_type = self.global("RoomType")?;
        if self.global("Conventions")? != "SOFA"
            || !matches!(version.as_str(), "1.0" | "2.0" | "2.1" | "2.2")
        {
            return Err(invalid("Unsupported SOFA Conventions or Version"));
        }
        let (layouts, delay_shapes): (&[&str], &[&str]) = match (
            kind,
            convention.as_str(),
            convention_version.as_str(),
            data_type.as_str(),
        ) {
            (Kind::Hrir, "SimpleFreeFieldHRIR", "1.0" | "1.1" | "1.2", "FIR")
                if room_type.eq_ignore_ascii_case("free field") =>
            {
                (&["MRN"], &["IR", "MR", "II", "MI"])
            }
            // The published 1.0 convention uses MRNE. Generic FIR-E files
            // also use MREN. Named axes disambiguate even when N == E.
            (Kind::Room, "SingleRoomMIMOSRIR", "1.0" | "1.1", "FIR-E")
                if matches!(version.as_str(), "2.1" | "2.2")
                    && matches!(room_type.as_str(), "shoebox" | "dae") =>
            {
                (&["MRNE", "MREN"], &["IRI", "MRI", "IRE", "MRE"])
            }
            (Kind::Room, "MultiSpeakerBRIR", "0.3", "FIRE")
                if version == "1.0" && room_type == "reverberant" =>
            {
                (&["MREN"], &["IRE", "MRE"])
            }
            _ => {
                return Err(invalid(format!(
                    "Unsupported SOFAConventions, version, room or DataType for {}: {convention} {convention_version}, {room_type}, {data_type}",
                    if kind == Kind::Hrir { "HRIR" } else { "room" }
                )));
            }
        };
        let (_, ir_axes) = self.variable("Data.IR", layouts)?;
        let (_, delay_axes) = self.variable("Data.Delay", delay_shapes)?;
        Ok(Metadata {
            convention,
            version,
            convention_version,
            room_type,
            ir_axes,
            delay_axes,
            emitters: self.e,
            input_frames: self.n,
            delay_origin_shift_samples: 0.,
            provenance: Provenance {
                title: self.optional_global("Title"),
                database_name: self.optional_global("DatabaseName"),
                listener_short_name: self.optional_global("ListenerShortName"),
                listener_description: self.optional_global("ListenerDescription"),
                receiver_description: self.optional_global("ReceiverDescription"),
                room_description: self.optional_global("RoomDescription"),
                license: self.optional_global("License"),
                origin: self.optional_global("Origin"),
                author_contact: self.optional_global("AuthorContact"),
                comment: self.optional_global("Comment"),
                data_ir_units: self.optional_var_attr("Data.IR", "Units"),
            },
        })
    }

    fn rates(&self) -> Result<Vec<u32>> {
        let field = self.field("Data.SamplingRate", &["I", "M"])?;
        if !field
            .attribute("Units")?
            .is_some_and(|u| u.eq_ignore_ascii_case("hertz") || u.eq_ignore_ascii_case("Hz"))
        {
            return Err(invalid("Data.SamplingRate:Units must be hertz"));
        }
        (0..self.m)
            .map(|i| {
                let value = field.values[if field.axes == "I" { 0 } else { i }];
                if (f64::from(MIN_RATE)..=f64::from(MAX_RATE)).contains(&value)
                    && value.fract() == 0.
                {
                    Ok(value as u32)
                } else {
                    Err(invalid(
                        "Data.SamplingRate must be an integer between 8000 and 192000 Hz",
                    ))
                }
            })
            .collect()
    }

    fn delays(&self, metadata: &mut Metadata, measurements: &[Measurement]) -> Result<Vec<f64>> {
        let delay = self.field("Data.Delay", &[metadata.delay_axes])?;
        if let Some(units) = delay.attribute("Units")?
            && !matches!(units.to_ascii_lowercase().as_str(), "sample" | "samples")
        {
            return Err(invalid("Data.Delay:Units must be samples"));
        }
        // First convert all rows to a single sample clock. Two measurements
        // can be recorded at different rates even with one shared delay row.
        let mut delays = Vec::with_capacity(self.m * 2 * self.e);
        for (m, measurement) in measurements.iter().enumerate() {
            for ear in 0..2 {
                let r = ear ^ usize::from(measurement.reversed_ears);
                for e in 0..self.e {
                    let index = delay_index(metadata.delay_axes, m, r, e, self.e);
                    delays.push(delay_samples(
                        delay.values[index],
                        measurement.sample_rate_hz,
                    )?);
                }
            }
        }
        // A single origin preserves interaural, inter-emitter and inter-pose
        // timing. An all-positive recording keeps its measured pre-delay.
        let shift = delays.iter().copied().fold(0., f64::min).abs();
        for d in &mut delays {
            *d += shift;
            if *d > 10. * f64::from(crate::SAMPLE_RATE_HZ) {
                return Err(invalid("Data.Delay exceeds ten seconds after causal shift"));
            }
        }
        metadata.delay_origin_shift_samples = shift;
        Ok(delays)
    }

    fn hrir_leading_energy(&self, rates: &[u32]) -> Result<Vec<bool>> {
        let mut leading = vec![false; self.m];
        if !rates
            .iter()
            .any(|&rate| rate >= 44_100 && rate != crate::SAMPLE_RATE_HZ)
        {
            return Ok(leading);
        }
        let var = self.file.variable("Data.IR").map_err(invalid)?;
        let row_len = 2 * self.e * self.n;
        let head = self.n.min(32);
        let rows = ((1 << 20) / row_len).max(1);
        for start in (0..self.m).step_by(rows) {
            let end = (start + rows).min(self.m);
            if !rates[start..end]
                .iter()
                .any(|&rate| rate >= 44_100 && rate != crate::SAMPLE_RATE_HZ)
            {
                continue;
            }
            let mut slice = NcSliceInfo::all(var.ndim());
            slice.selections[0] = NcSliceInfoElem::Slice {
                start: start as u64,
                end: end as u64,
                step: 1,
            };
            let block = self
                .file
                .read_variable_slice_as_f64("Data.IR", &slice)
                .map_err(invalid)?;
            let values = block
                .as_slice()
                .ok_or_else(|| invalid("Invalid Data.IR layout"))?;
            if values.len() != (end - start) * row_len {
                return Err(invalid("Truncated Data.IR"));
            }
            validate_samples(var, values)?;
            for (offset, row) in values.chunks_exact(row_len).enumerate() {
                let m = start + offset;
                if rates[m] < 44_100 || rates[m] == crate::SAMPLE_RATE_HZ {
                    continue;
                }
                leading[m] = row
                    .chunks_exact(self.n)
                    .take(2)
                    .any(|receiver| receiver[..head].iter().any(|x| x.abs() >= 1e-12));
            }
        }
        Ok(leading)
    }

    fn responses(
        &self,
        metadata: &Metadata,
        measurements: &[Measurement],
        guards: &[usize],
        taps: usize,
    ) -> Result<Vec<f32>> {
        let mut ir = vec![0.; self.m * 2 * self.e * taps];
        let mut converter = Converter::default();
        let mut input = vec![0f32; self.n + 2 * guards.iter().copied().max().unwrap_or(0)];
        let var = self.file.variable("Data.IR").map_err(invalid)?;
        let row_len = 2 * self.e * self.n;
        // Cap the usual temporary f64 slab at 8 MiB. A single longer row
        // remains bounded separately by MAX_INPUT_VALUES.
        let rows = ((1 << 20) / row_len).max(1);
        for start in (0..self.m).step_by(rows) {
            let end = (start + rows).min(self.m);
            let mut slice = NcSliceInfo::all(var.ndim());
            slice.selections[0] = NcSliceInfoElem::Slice {
                start: start as u64,
                end: end as u64,
                step: 1,
            };
            let block = self
                .file
                .read_variable_slice_as_f64("Data.IR", &slice)
                .map_err(invalid)?;
            let values = block
                .as_slice()
                .ok_or_else(|| invalid("Invalid Data.IR layout"))?;
            if values.len() != (end - start) * row_len {
                return Err(invalid("Truncated Data.IR"));
            }
            validate_samples(var, values)?;
            for (offset, row) in values.chunks_exact(row_len).enumerate() {
                let m = start + offset;
                let measurement = &measurements[m];
                let rate = measurement.sample_rate_hz;
                let pad = guards[m];
                let channel = &mut input[..self.n + 2 * pad];
                // A change of rate can put a previous row inside a guard.
                channel[..pad].fill(0.);
                channel[pad + self.n..].fill(0.);
                let frames = output_frames(channel.len(), rate);
                for ear in 0..2 {
                    let r = ear ^ usize::from(measurement.reversed_ears);
                    let receiver = &row[r * self.e * self.n..(r + 1) * self.e * self.n];
                    for e in 0..self.e {
                        let (first, stride) = if metadata.ir_axes == "MRNE" {
                            (e, self.e)
                        } else {
                            (e * self.n, 1)
                        };
                        for (dst, &x) in channel[pad..pad + self.n]
                            .iter_mut()
                            .zip(receiver[first..].iter().step_by(stride))
                        {
                            *dst = x as f32;
                        }
                        let slot = ((m * 2 + ear) * self.e + e) * taps;
                        let out = &mut ir[slot..slot + frames];
                        converter.convert(channel, rate, out)?;
                        if !out.iter().all(|x| x.is_finite())
                            || !out.iter().any(|x| x.abs() >= 1e-12)
                        {
                            return Err(invalid(format!(
                                "Silent or invalid Data.IR at M={m} R={r} E={e}"
                            )));
                        }
                    }
                }
            }
        }
        Ok(ir)
    }
}

pub(super) fn legacy_ari_version(version: &str) -> bool {
    let mut parts = version.split('.');
    let mut numbers = [0_u32; 3];
    for n in &mut numbers {
        let Some(part) = parts.next() else {
            return false;
        };
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let Ok(value) = part.parse::<u32>() else {
            return false;
        };
        *n = value;
    }
    parts.next().is_none() && numbers <= [1, 1, 0]
}

/// The singleton II and MI shapes are a compatibility extension to FIR.
/// Distinguish (M,I) from (I,R) even when the number of measurements is two.
fn delay_index(axes: &str, m: usize, r: usize, e: usize, emitters: usize) -> usize {
    match axes {
        "II" => 0,
        "MI" => m,
        "IR" | "IRI" => r,
        "MR" | "MRI" => m * 2 + r,
        "IRE" => r * emitters + e,
        "MRE" => (m * 2 + r) * emitters + e,
        _ => unreachable!("delay axes validated before indexing"),
    }
}

pub(super) fn read(bytes: Vec<u8>, kind: Kind) -> Result<Asset> {
    let file = Reader::open(bytes, kind)?;
    let mut metadata = file.metadata(kind)?;
    let rates = file.rates()?;
    let frames: Vec<_> = rates
        .iter()
        .map(|&rate| output_frames(file.n, rate))
        .collect();
    let limit = MAX_OUTPUT_VALUES / (file.m * 2 * file.e);
    let capacity = if kind == Kind::Hrir {
        limit.min(4096)
    } else {
        limit
    };
    if frames.iter().any(|&n| n > capacity) {
        return Err(invalid("Data.IR exceeds the resampled SOFA size limit"));
    }
    // Keep Measurement::frames equal to the actual recording duration.
    // Room responses preserve the exact file origin, without padding.
    // Low-rate HRIRs always keep their symmetric pre-ringing guard; 44.1/96 kHz
    // HRIRs add the same uncropped guard when an arrival begins near tap zero,
    // while pre-padded recordings keep their exact measured elapsed length.
    let leading = if kind == Kind::Hrir {
        file.hrir_leading_energy(&rates)?
    } else {
        Vec::new()
    };
    let guards: Vec<_> = rates
        .iter()
        .enumerate()
        .map(|(m, &rate)| {
            if kind == Kind::Hrir && (rate < 44_100 || leading[m]) {
                hrir_guard(file.n, rate, capacity)
            } else {
                0
            }
        })
        .collect();
    let taps = rates
        .iter()
        .zip(&guards)
        .map(|(&rate, &guard)| output_frames(file.n + 2 * guard, rate))
        .max()
        .unwrap_or_default();
    let (measurements, relative_m) = geometry::read(&file, &rates, &frames, &metadata)?;
    let delays = file.delays(&mut metadata, &measurements)?;
    let ir = file.responses(&metadata, &measurements, &guards, taps)?;
    Ok(Asset {
        metadata,
        measurements,
        relative_m,
        ir,
        delays,
        taps,
    })
}
