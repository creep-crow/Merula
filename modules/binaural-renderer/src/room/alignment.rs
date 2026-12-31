//! Optional room-divergence alignment. Analyse trusted, time-aligned
//! binaural room responses on the control thread. A BRIR constrains the
//! overall reflection envelope, not the identity of individual surfaces.
use super::{Correction, early, last_wall_frame, late};
use crate::{
    BinauralConfig, BinauralEngine, BinauralError, HeadPose, HybridSpatialConfig, SAMPLE_RATE_HZ,
    SPATIAL_SCALE, brir_profile::PreparedBrir, direct_path::REFERENCE_DELAY, sofa::RoomProfile,
};

const FS: usize = SAMPLE_RATE_HZ as usize;
const EDGES: [usize; 5] = [FS / 400, FS / 100, FS / 50, 35 * FS / 1000, FS / 20];
const WINDOWS: usize = EDGES.len() - 1;
type Envelope = [f64; WINDOWS];
type Result<T> = std::result::Result<T, BinauralError>;

/// Version of the early/late topology used by prepared fits. A fit made
/// against an older topology must never be silently reused after the room
/// bus changes.
pub(crate) const ROOM_TOPOLOGY_VERSION: u32 = 2;

fn invalid(reason: &str) -> BinauralError {
    BinauralError::InvalidConfig(format!("Room alignment: {reason}"))
}

/// Supplied wall energy absorption at DC and Nyquist. A passive one-pole
/// shelf requires 0 <= low <= high <= 1. Fully absorbed walls are silent.
#[derive(Debug, Clone, Copy)]
pub struct WallAbsorption {
    pub low: f32,
    pub high: f32,
}

/// A specified listening geometry, never deduced from BRIR timing alone.
/// Coordinates are in metres from the room centre in Windows right/up/back
/// order. The dimensions are width/depth/height like HybridSpatialConfig.
#[derive(Debug, Clone, Copy)]
pub struct RoomReference {
    pub dimensions_m: [f32; 3],
    pub source_xyz_m: [f64; 3],
    pub listener_xyz_m: [f32; 3],
    /// Right, left, ceiling, floor, back, front. Without explicit
    /// coefficients the fit uses a single finish for the whole room.
    pub walls: Option<[WallAbsorption; 6]>,
    /// Ask the fitter to look for a measured transition to dense echoes.
    /// The original propagation schedule is the default and fallback.
    pub fit_mixing_time: bool,
}

impl RoomReference {
    /// An isotropic centred source for a nominal head, without a
    /// source-distance assumption about any particular recorded emitter.
    pub fn centered(dimensions_m: [f32; 3]) -> Self {
        Self {
            dimensions_m,
            source_xyz_m: [0.; 3],
            listener_xyz_m: [0.; 3],
            walls: None,
            fit_mixing_time: false,
        }
    }

    fn validate(&self) -> Result<()> {
        let [w, d, h] = self.dimensions_m;
        let size = [w, h, d];
        for (i, width) in size.into_iter().enumerate() {
            let inside = f64::from(width) / 2. - 0.2;
            if !(2.5..=12.).contains(&width)
                || !self.source_xyz_m[i].is_finite()
                || self.source_xyz_m[i].abs() > inside
                || !self.listener_xyz_m[i].is_finite()
                || f64::from(self.listener_xyz_m[i].abs()) > inside
            {
                return Err(invalid(
                    "source and listener must be inside the room with 0.2 m clearance",
                ));
            }
        }
        let volume = self.dimensions_m.iter().product::<f32>();
        if !(30.0..=250.0).contains(&volume) {
            return Err(invalid("room volume is outside the Mode 2 domain"));
        }
        if let Some(walls) = self.walls
            && walls
                .iter()
                .any(|w| !(0.0..=1.).contains(&w.low) || !(w.low..=1.).contains(&w.high))
        {
            return Err(invalid("invalid low or high wall absorption"));
        }
        Ok(())
    }
}

/// Only Measured changes the propagation schedule. The other choices
/// retain the nominal end of the transition for the supplied geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixingDecision {
    GeometryOnly,
    NoConsensus,
    OutsideBounds,
    NoImprovement,
    Measured,
}

/// Measurements and residuals of the constrained, shared fit. The four
/// energy ratios are relative to the direct pulse in the intervals
/// 2.5–10, 10–20, 20–35 and 35–50 ms. Zero means no usable energy in a bin.
#[derive(Debug, Clone, Copy)]
pub struct AlignmentReport {
    pub columns: usize,
    pub accepted: usize,
    pub rt60_s: f32,
    pub target: [f64; 4],
    pub predicted_before: [f64; 4],
    pub predicted_after: [f64; 4],
    pub early_trim_db: f32,
    pub trim_at_limit: bool,
    pub pole_at_limit: bool,
    pub supplied_walls: bool,
    pub mixing_decision: MixingDecision,
    /// All three frame indices include the 48-frame head-centre origin.
    /// They mark the end of a 320-frame transition at the scene rate.
    pub geometric_mixing_frame: usize,
    pub measured_mixing_frame: Option<usize>,
    pub selected_mixing_frame: usize,
    /// Number of credible columns within three milliseconds of the median.
    pub mixing_support: usize,
}

/// An immutable, prepared correction. Fitting never activates a profile,
/// modifies the BRIR or changes the listener's room dimensions.
#[derive(Debug, Clone, Copy)]
pub struct RoomAlignment {
    correction: Correction,
    report: AlignmentReport,
}

struct Observation {
    rt60_s: f64,
    early: Envelope,
    tilt: f64,
    mixing: Option<usize>,
}

// Abel–Huang normalized echo density on 5 ms windows, advancing 1 ms.
// Remove the measured exponential decay before counting excursions. A
// stationary Gaussian exceeds one RMS in 31.73% of samples. The additional
// moment and level checks keep tones and the recording floor from looking
// diffuse. These are conservative fit guards, not perceptual thresholds.
#[derive(Clone, Copy)]
struct Window {
    db: f64,
    density: f64,
    kurtosis: f64,
}

fn mixing_observation(ears: [&[f32]; 2], rt: f64, noise: f64) -> Option<usize> {
    const STEP: usize = FS / 1000;
    const WINDOW: usize = 5 * STEP;
    const FRAMES: usize = 70 * STEP;
    if !(0.1..=0.8).contains(&rt) || ears.iter().any(|e| e.len() < FRAMES) {
        return None;
    }
    let ratio = 10_f64.powf(6. / (FS as f64 * rt));
    let two = ears.map(|ear| {
        let mut weight = 1.;
        let power: Vec<_> = ear[..FRAMES]
            .iter()
            .map(|&x| {
                let p = f64::from(x).powi(2) * weight;
                weight *= ratio;
                p
            })
            .collect();
        let mut bins: Vec<_> = power
            .windows(WINDOW)
            .step_by(STEP)
            .enumerate()
            .map(|(i, w)| {
                let mean = w.iter().sum::<f64>() / WINDOW as f64;
                let floor = noise * ratio.powi(((i + 5) * STEP) as i32);
                if !mean.is_finite() || mean <= 10. * floor {
                    return Window {
                        db: f64::NEG_INFINITY,
                        density: 0.,
                        kurtosis: 0.,
                    };
                }
                Window {
                    db: 10. * mean.log10(),
                    density: w.iter().filter(|&&v| v > mean).count() as f64
                        / (WINDOW as f64 * 0.317_310_508),
                    kurtosis: w.iter().map(|v| v * v).sum::<f64>() / (WINDOW as f64 * mean * mean),
                }
            })
            .collect();
        // Four disjoint reference windows beyond the nominal 50 ms split.
        let mut levels = [50, 55, 60, 65].map(|index| bins[index].db);
        levels.sort_unstable_by(f64::total_cmp);
        let baseline = (levels[1] + levels[2]) * 0.5;
        for window in &mut bins {
            window.db = if baseline.is_finite() {
                window.db - baseline
            } else {
                f64::NEG_INFINITY
            };
        }
        bins
    });
    let sparse = |w: &Window| w.density < 0.85 && w.kurtosis > 4.5 && w.db > 1.5;
    let diffuse = |w: Window| {
        (0.8..=1.2).contains(&w.density) && (2.0..=4.5).contains(&w.kurtosis) && w.db.abs() < 3.
    };
    // A discrete reflection must precede the candidate. Require the next
    // three disjoint 5 ms windows to have settled in *both* ears. Skipping
    // the first 3 ms prevents a strong direct pulse from qualifying.
    (10_usize..=50)
        .find(|&i| {
            two.iter()
                .any(|ear| ear[i.saturating_sub(12).max(3)..=i - 5].iter().any(sparse))
                && two
                    .iter()
                    .all(|ear| [i, i + 5, i + 10].into_iter().all(|j| diffuse(ear[j])))
        })
        .map(|i| REFERENCE_DELAY + i * STEP)
}

fn observe(profile: &PreparedBrir, index: usize, timing: bool) -> Option<Observation> {
    let fit = profile.decay.get(index).copied().flatten()?;
    let [l, r] = &profile.emitters.get(index)?.ir;
    let onset = profile.column_onset(index)?;
    let noise = fit.noise_power * f64::from(profile.gain).powi(2);
    if !fit.rt60_s.is_finite()
        || fit.rt60_s <= 0.
        || !fit.intersection.is_finite()
        || !noise.is_finite()
        || noise < 0.
    {
        return None;
    }
    let end = l.len().min(r.len()).min(fit.intersection.floor() as usize);
    if end.saturating_sub(onset) < FS / 10 {
        return None;
    }
    let energy = |i: usize| f64::from(l[i]).powi(2) + f64::from(r[i]).powi(2);
    let peak = (onset..onset + EDGES[0]).max_by(|&a, &b| energy(a).total_cmp(&energy(b)))?;
    // Use a common window for the ears, including a possible lead-in to
    // the peak. Do not realign either channel or search the whole IR for
    // the loudest echo and relabel it as a direct arrival.
    let head = peak.saturating_sub(EDGES[0]);
    let edges = EDGES.map(|offset| peak + offset);
    let span = |a: usize, b: usize| {
        let total: f64 = (a..b).map(energy).sum();
        (total - (b - a) as f64 * noise).max(0.)
    };
    let direct = span(head, edges[0]);
    let early = std::array::from_fn(|i| span(edges[i], edges[i + 1]) / direct);
    let reflected = span(edges[0], edges[WINDOWS]);
    let late = span(edges[WINDOWS], end);
    if direct <= 100. * noise * (edges[0] - head) as f64
        || reflected <= 10. * noise * (edges[WINDOWS] - edges[0]) as f64
        || late <= 10. * noise * (end - edges[WINDOWS]) as f64
        || !direct.is_finite()
        || !reflected.is_finite()
        || !late.is_finite()
        || (edges[0]..edges[WINDOWS]).any(|i| energy(i) > 16. * energy(peak))
    {
        return None;
    }
    // Independent reverse integration on the *prepared* samples. A stale
    // pre-trim Lundeby estimate cannot make a muted tail trustworthy.
    let mut sum = 0.;
    let mut lower = None;
    let mut upper = None;
    for i in (edges[WINDOWS]..end).rev() {
        sum += energy(i) - noise;
        if sum >= late * 10_f64.powf(-2.5) {
            lower.get_or_insert(i);
        }
        if sum >= late * 10_f64.powf(-0.5) {
            upper = Some(i);
            break;
        }
    }
    let t20 = 3. * (lower? - upper?) as f64 / FS as f64;
    if !(0.7..=1.3).contains(&(t20 / fit.rt60_s)) {
        return None;
    }
    let edge_power = |a: usize, b: usize| {
        [l, r]
            .iter()
            .map(|ear| {
                ear[a..b]
                    .windows(2)
                    .map(|pair| (f64::from(pair[1]) - f64::from(pair[0])).powi(2))
                    .sum::<f64>()
            })
            .sum::<f64>()
    };
    let ratio =
        (edge_power(edges[0], edges[WINDOWS]) / reflected) / (edge_power(head, edges[0]) / direct);
    if !ratio.is_finite() || ratio <= 0. {
        return None;
    }
    Some(Observation {
        rt60_s: fit.rt60_s,
        early,
        tilt: ratio,
        mixing: if timing {
            mixing_observation([&l[peak..end], &r[peak..end]], fit.rt60_s, noise)
        } else {
            None
        },
    })
}

fn median(rows: &[Observation], value: impl Fn(&Observation) -> f64) -> f64 {
    let mut values: Vec<_> = rows.iter().map(value).collect();
    values.sort_unstable_by(f64::total_cmp);
    (values[(values.len() - 1) / 2] + values[values.len() / 2]) * 0.5
}

fn finishes(room: RoomReference, decay: f32, tilt: f64) -> ([early::Finish; 6], bool) {
    // For a one-pole filter driven by a white pulse train, the normalized
    // first-difference power scales as 1-p. This is an aggregate spectral
    // proxy, not evidence of the material on any one wall. The pole cap
    // preserves the causal headroom of both ears at the largest radius.
    const LIMIT: f32 = 1. / 3.;
    if let Some(walls) = room.walls {
        let mut limited = false;
        let filters = walls.map(|wall| {
            let pressure = (1. - wall.low).sqrt();
            let high = (1. - wall.high).sqrt();
            let p = if pressure == 0. {
                0.
            } else {
                (pressure - high) / (pressure + high)
            };
            limited |= p > LIMIT;
            early::Finish {
                pressure,
                pole: p.min(LIMIT),
            }
        });
        return (filters, limited);
    }
    let [x, y, z] = room.dimensions_m.map(f64::from);
    let area = 2. * (x * y + x * z + y * z);
    let exponent = 0.161 * x * y * z / (area * f64::from(decay));
    let p = (1. - tilt) as f32;
    let finish = early::Finish {
        pressure: (-0.5 * exponent).exp() as f32,
        pole: p.clamp(0., LIMIT),
    };
    ([finish; 6], !(0.0..=LIMIT).contains(&p))
}

#[derive(Default)]
struct Response {
    walls: Envelope,
    cross: Envelope,
    scatter: Envelope,
    diffuse_power: f64,
}

impl Response {
    fn at(&self, gain: f64) -> Envelope {
        std::array::from_fn(|i| {
            ((self.walls[i] * gain + self.cross[i]) * gain + self.scatter[i]).max(0.)
        })
    }

    // Search the same bounded pressure trim for *each* timing choice.
    // Compare the best achievable four-window residuals, not the levels
    // before fitting. A different gain must not masquerade as timing.
    fn fit(&self, target: Envelope) -> (i32, f64) {
        let error = |db: i32| {
            let candidate = self.at(10_f64.powf(db as f64 / 400.));
            candidate
                .iter()
                .zip(target)
                .map(|(x, y)| (x.sqrt() - y.sqrt()).powi(2))
                .sum::<f64>()
        };
        let mut best = 0;
        let mut distance = error(best);
        for db in -120..=120 {
            let value = error(db);
            if value < distance {
                best = db;
                distance = value;
            }
        }
        (best, distance)
    }
}

// Probe the same running early and diffuse paths as the renderer. Their
// signed cross term matters when a first-order image lands in the bridge.
// All analysis, planning and allocation here is control-thread work.
fn reference(
    room: RoomReference,
    config: &HybridSpatialConfig,
    finishes: [early::Finish; 6],
    read: &late::Readout,
) -> Response {
    let shape = early::Shape::new(config);
    let mut field = early::Early::new(config.head_radius_m);
    let mut walls = early::Walls::new(shape, config.rt60_mid_s, &early::Materials::new());
    walls.apply(finishes);
    let mut network = late::Late::new();
    let [right, up, back] = room.listener_xyz_m;
    let pose = HeadPose {
        pos_xyz_m: [right, -back, up],
        flags: 3,
        ..Default::default()
    };
    let [x, y, z] = room.source_xyz_m;
    let range = x.hypot(y).hypot(z);
    let direction = if range == 0. {
        [1., 1., 0., 0.]
    } else {
        [
            1.,
            (-z / range) as f32,
            (-x / range) as f32,
            (y / range) as f32,
        ]
    };
    let slice = early::SlicePose::new(shape, &pose, field.radius);
    field.emit(slice, (0, 0), room.source_xyz_m, &[SPATIAL_SCALE], [1., 0.]);
    let edges = EDGES.map(|e| e + REFERENCE_DELAY);
    let mut out = Response::default();
    let mut offset = 0;
    while offset < edges[WINDOWS] {
        let end = (offset + early::MAX_ROOM_CHUNK).min(edges[WINDOWS]);
        field.collect(end - offset);
        if offset == 0 {
            field.begin(&mut walls, slice.right());
        }
        for i in offset..end {
            network.push(if i == 0 { direction } else { [0.; 4] });
            let a = field.read(&mut walls, 1.);
            let b = network.sample(read);
            field.advance();
            if i < edges[0] {
                continue;
            }
            let window = edges.partition_point(|&edge| i >= edge) - 1;
            for (x, y) in a.into_iter().zip(b) {
                out.walls[window] += f64::from(x).powi(2);
                out.cross[window] += 2. * f64::from(x) * f64::from(y);
                out.scatter[window] += f64::from(y).powi(2);
            }
        }
        offset = end;
    }
    if read.mixing_frame() < edges[WINDOWS] {
        // Advancing the transition shortens the scattering interval.
        // Calibrate its power on the same incident ray and include the
        // complete diffuse decay. Never servo this from programme audio.
        out.diffuse_power = out.scatter.iter().sum();
        for _ in edges[WINDOWS]..=read.tail() {
            network.push([0.; 4]);
            for y in network.sample(read) {
                out.diffuse_power += f64::from(y).powi(2);
            }
        }
    } else {
        out.diffuse_power = f64::from(late::POWER);
    }
    out
}

impl RoomAlignment {
    /// Fit one shared early trim and a robust RT60 from an unshortened
    /// recording. This is an opt-in control-thread operation. It does not
    /// assign a direction, a material or a distance to a measured echo.
    pub fn from_brir(profile: &PreparedBrir, room: RoomReference) -> Result<Self> {
        room.validate()?;
        let columns = profile.emitters.len();
        if columns == 0
            || columns != profile.decay.len()
            || !profile.gain.is_finite()
            || profile.gain <= 0.
        {
            return Err(invalid("invalid room measurements"));
        }
        let rows: Vec<_> = (0..columns)
            .filter_map(|i| observe(profile, i, room.fit_mixing_time))
            .collect();
        if rows.len() <= columns / 2 {
            return Err(invalid(
                "no reliable majority of early and decay measurements",
            ));
        }
        let rt = median(&rows, |row| row.rt60_s);
        if !(0.1..=0.8).contains(&rt) || median(&rows, |row| (row.rt60_s - rt).abs()) > 0.2 * rt {
            return Err(invalid("inconsistent or unsupported measured RT60"));
        }
        let rt60_s = rt as f32;
        let target: Envelope = std::array::from_fn(|i| median(&rows, |row| row.early[i]));
        let (walls, pole_at_limit) = finishes(room, rt60_s, median(&rows, |row| row.tilt));
        let mut config = BinauralConfig::reference().hybrid;
        config.room_dims_m = room.dimensions_m;
        config.rt60_mid_s = rt60_s;
        let mut read = late::Readout::new(rt60_s, last_wall_frame(&config));
        let geometric_mixing_frame = read.mixing_frame();
        let mut model = reference(room, &config, walls, &read);
        if model.walls.iter().sum::<f64>() < 1e-10 || target.iter().sum::<f64>() < 1e-10 {
            return Err(invalid(
                "no observable early reflections in the selected geometry",
            ));
        }
        let (mut best, distance) = model.fit(target);
        let mut times: Vec<_> = rows.iter().filter_map(|row| row.mixing).collect();
        times.sort_unstable();
        let measured_mixing_frame = times.get(times.len() / 2).copied();
        let mut mixing_support = 0;
        let mut selected_mixing_frame = geometric_mixing_frame;
        let mixing_decision = if let Some(frame) = measured_mixing_frame {
            mixing_support = times
                .iter()
                .filter(|&&t| t.abs_diff(frame) <= 3 * FS / 1000)
                .count();
            if 3 * mixing_support < 2 * rows.len() {
                MixingDecision::NoConsensus
            } else if !read.set_mixing_frame(frame) {
                MixingDecision::OutsideBounds
            } else {
                let candidate = reference(room, &config, walls, &read);
                let (gain, error) = candidate.fit(target);
                // Demand at least a one-percent reduction in the norm to
                // avoid switching the schedule on tiny numerical changes.
                if error < 0.99 * 0.99 * distance {
                    selected_mixing_frame = frame;
                    best = gain;
                    model = candidate;
                    MixingDecision::Measured
                } else {
                    MixingDecision::NoImprovement
                }
            }
        } else if room.fit_mixing_time {
            MixingDecision::NoConsensus
        } else {
            MixingDecision::GeometryOnly
        };
        let level = 10_f64.powf(best as f64 / 400.) as f32;
        let [w, d, h] = room.dimensions_m;
        let power = walls.iter().zip([w, w, h, h, d, d]).fold(
            model.diffuse_power as f32,
            |total, (finish, range)| {
                let pressure = level * finish.pressure * early::WALL_LEVEL as f32 / range;
                total + 2. * pressure.powi(2) * (1. - finish.pole) / (1. + finish.pole)
            },
        );
        Ok(Self {
            correction: Correction {
                topology: ROOM_TOPOLOGY_VERSION,
                dims: room.dimensions_m,
                rt60: rt60_s,
                walls,
                level,
                power,
                mixing_frame: selected_mixing_frame,
            },
            report: AlignmentReport {
                columns,
                accepted: rows.len(),
                rt60_s,
                target,
                predicted_before: model.at(1.),
                predicted_after: model.at(f64::from(level)),
                early_trim_db: best as f32 / 20.,
                trim_at_limit: best.abs() == 120,
                pole_at_limit,
                supplied_walls: room.walls.is_some(),
                mixing_decision,
                geometric_mixing_frame,
                measured_mixing_frame,
                selected_mixing_frame,
                mixing_support,
            },
        })
    }

    /// Prepare the original SOFA responses once, retaining each Data.Delay.
    pub fn from_room(profile: &RoomProfile, room: RoomReference) -> Result<Self> {
        Self::from_brir(&PreparedBrir::from_room(profile, None)?, room)
    }

    pub fn report(&self) -> AlignmentReport {
        self.report
    }

    /// Explicitly copy the fit's dimensions and decay into a configuration.
    /// This does not enable the correction on any engine.
    pub fn configure(&self, c: &mut HybridSpatialConfig) {
        c.room_dims_m = self.correction.dims;
        c.rt60_mid_s = self.correction.rt60;
    }
}

impl BinauralEngine {
    /// Select a prepared wall fit between blocks. The host must explicitly
    /// set matching dimensions and RT60 first. Clear with None to restore
    /// the default material model and permit edits to those two settings.
    /// No IR data, fitting, file access or heap ownership is transferred.
    pub fn set_room_alignment(&mut self, alignment: Option<&RoomAlignment>) -> bool {
        let next = alignment.map(|a| a.correction);
        if next.is_some_and(|fit| !fit.matches(&self.config.hybrid)) {
            return false;
        }
        if next != self.room.correction {
            self.room.correction = next;
            self.room.configure_precomputed(
                &self.config.hybrid,
                super::prepare_room(&self.config.hybrid),
            );
            let power = next.map_or_else(
                || crate::mixer::RoomPowerSource::Reference(super::reference_power()),
                |a| crate::mixer::RoomPowerSource::Aligned(a.power),
            );
            self.mixer
                .set_room_power(&self.config, power, self.room.active);
        }
        true
    }
}
