//! The virtual speakers lie on the measured sphere. Projective barycentric
//! weights give vector-base amplitude panning in 3D. A coplanar speaker ring
//! uses the existing mesh's periodic angular interpolation instead.
use super::{SLEW, invalid};
use crate::{
    BedChannel, BinauralError, HeadPose,
    brir_profile::{IMPULCIFER_BEDS, PreparedBrir},
    mesh::Mesh,
    nupols::MAX_CHANNELS,
};
use std::cmp::Ordering;

type Point = [f64; 3];
type Fir = [Vec<f32>; 2];
const FRONT: Point = [0., 0., -1.];
const UP: Point = [0., 1., 0.];

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Pan {
    // A high ray over a speaker ring can need two azimuth neighbours
    // and two different speakers bracketing the forward pole reference.
    pub(super) weights: [(usize, f32); 4],
    pub(super) len: usize,
}

impl Pan {
    fn new(raw: [(usize, f32); 4]) -> Self {
        let mut weights = [(0, 0.); 4];
        let mut len = 0;
        // At the rim of a partial mesh, two vertices may refer to the
        // same real speaker. Merge them before calculating its power.
        for (row, w) in raw {
            if w > 0. {
                if let Some((_, sum)) = weights[..len].iter_mut().find(|(i, _)| *i == row) {
                    *sum += w;
                } else {
                    weights[len] = (row, w);
                    len += 1;
                }
            }
        }
        let norm = weights[..len]
            .iter()
            .map(|(_, w)| w * w)
            .sum::<f32>()
            .sqrt();
        for (_, w) in &mut weights[..len] {
            *w /= norm;
        }
        Self { weights, len }
    }

    pub(super) fn similarity(&self, other: &Self) -> f32 {
        let mut dot = 0.;
        for &(a, x) in &self.weights[..self.len] {
            for &(b, y) in &other.weights[..other.len] {
                if a == b {
                    dot += x * y;
                }
            }
        }
        dot.clamp(0., 1.)
    }
}

#[derive(Clone, Copy)]
struct Site {
    ray: Point,
    front: Point,
    up: Point,
}

impl Site {
    fn new(profile: &PreparedBrir, measurement: usize, ray: Point) -> Result<Self, BinauralError> {
        let (front, up) = if profile.measurements.is_empty() {
            (FRONT, UP)
        } else {
            let listener = profile
                .measurements
                .get(measurement)
                .ok_or_else(|| invalid("Missing BRIR listener pose"))?
                .listener;
            // SOFA uses world front/left/up, tracking uses Windows rays here.
            let windows = |[f, l, u]: [f32; 3]| [-l, u, -f].map(f64::from);
            (windows(listener.view), windows(listener.up))
        };
        if !front.into_iter().chain(up).all(f64::is_finite) {
            return Err(invalid("Non-finite BRIR listener orientation"));
        }
        Ok(Self { ray, front, up })
    }

    fn heading_distance(&self, front: Point, up: Point) -> f64 {
        0.5 * (distance(self.front, front) + distance(self.up, up))
    }

    // Resolve angular ties and degenerate hull diagonals by geometry rather
    // than byte order. For repeated rays prefer the head facing forward.
    fn order(&self, other: &Self) -> Ordering {
        let cmp = |a: Point, b: Point| {
            a[2].total_cmp(&b[2])
                .then_with(|| a[0].total_cmp(&b[0]))
                .then_with(|| a[1].total_cmp(&b[1]))
        };
        cmp(self.ray, other.ray)
            .then_with(|| {
                self.heading_distance(FRONT, UP)
                    .total_cmp(&other.heading_distance(FRONT, UP))
            })
            .then_with(|| cmp(self.front, other.front))
            .then_with(|| cmp(self.up, other.up))
    }
}

/// A single incoming ray can have different room tails when measured
/// with the listener facing different walls. Preserve all selected
/// measurements of that ray as separate FIR columns.
struct View {
    channel: usize,
    front: Point,
    up: Point,
    previous: Option<f32>,
    weight: f64,
}

impl View {
    fn distance(&self, pose: &HeadPose) -> f64 {
        let [x, y, z] = pose.relative_direction(self.front);
        let [a, b, c] = pose.relative_direction(self.up);
        x * x + y * y + (z + 1.).powi(2) + a * a + (b - 1.).powi(2) + c * c
    }

    fn distribute(&mut self, source: &[f32], destination: &mut [f32], total: f64) {
        let w = (self.weight / total) as f32;
        let last = self.previous.replace(w).unwrap_or(w);
        let n = source.len().min(SLEW) as f32;
        for (i, (y, x)) in destination.iter_mut().zip(source).enumerate() {
            let t = ((i + 1) as f32 / n).min(1.);
            *y = *x * ((1. - t) * last + t * w);
        }
    }
}

pub(super) struct Projection {
    pub(super) rows: Vec<(usize, usize)>,
    pub(super) last_onset: usize,
    mesh: Mesh,
    mesh_rows: Vec<usize>,
    pole: Option<[(usize, f32); 2]>,
    beds: Vec<Point>,
    repeats: Vec<Vec<View>>,
    shared: Vec<f32>,
}

impl Projection {
    pub(super) fn prepare(mut profile: PreparedBrir) -> Result<(Self, Vec<Fir>), BinauralError> {
        let mut beds = vec![[0.; 3]; u32::BITS as usize];
        for bed in BedChannel::ALL {
            beds[(bed as u32).trailing_zeros() as usize] = bed.direction();
        }
        let mut sites = Vec::with_capacity(profile.emitters.len());
        for e in &profile.emitters {
            let [x, y, z] = e.direction;
            let norm = x.hypot(y).hypot(z);
            if !norm.is_finite() || norm < 1e-7 {
                return Err(invalid("Invalid BRIR speaker direction"));
            }
            let p = e.direction.map(|x| x / norm);
            if profile.wav_layout {
                // In particular, Impulcifer BL/BR may be at +/-150
                // degrees. A named bed directly excites the named speaker
                // at neutral pose. Objects retain their geometric direction.
                let &bed = IMPULCIFER_BEDS
                    .get(e.emitter)
                    .ok_or_else(|| invalid("Invalid Impulcifer speaker"))?;
                beds[(bed as u32).trailing_zeros() as usize] = p;
            }
            sites.push(Site::new(&profile, e.measurement, p)?);
        }

        let selected = select_speakers(&sites);
        let mut mesh_rows: Vec<_> = (0..selected.len()).collect();
        mesh_rows.sort_by(|&a, &b| sites[selected[a]].order(&sites[selected[b]]));
        let directions: Vec<_> = mesh_rows
            .iter()
            .map(|&i| sites[selected[i]].ray.map(|x| x as f32))
            .collect();
        let mesh =
            Mesh::build(&directions).map_err(|_| invalid("Degenerate BRIR speaker layout"))?;
        // A point above or below a planar layout has no azimuth. At the
        // pole use front centre, or a phantom centre from the neighbouring
        // speakers when FC is missing. If forward itself lies in the polar
        // cap of a tilted ring, the orthogonal up ray lies outside that cap.
        let pole = mesh.is_planar().then(|| {
            let mut centre = mesh.weights(FRONT.map(|x| x as f32));
            if centre[2].1 > 0. {
                centre = mesh.weights(UP.map(|x| x as f32));
            }
            [centre[0], centre[1]]
        });
        let mut ir = Vec::with_capacity(selected.len());
        let mut rows = Vec::with_capacity(selected.len());
        let mut last_onset = 0;
        for &i in &selected {
            let onset = profile
                .column_onset(i)
                .ok_or_else(|| invalid("Silent BRIR column"))?;
            last_onset = last_onset.max(onset);
            let entry = &mut profile.emitters[i];
            rows.push((entry.measurement, entry.emitter));
            ir.push(std::mem::take(&mut entry.ir));
        }

        let view = |channel: usize| {
            let Site { front, up, .. } = sites[selected[channel]];
            View {
                channel,
                front,
                up,
                previous: None,
                weight: 0.,
            }
        };
        let mut repeats: Vec<Vec<View>> = Vec::new();
        for &(a, b) in mesh.duplicates() {
            let (first, other) = (mesh_rows[a], mesh_rows[b]);
            if let Some(group) = repeats.iter_mut().find(|g| g[0].channel == first) {
                group.push(view(other));
            } else {
                repeats.push(vec![view(first), view(other)]);
            }
        }
        let shared = if repeats.is_empty() {
            Vec::new()
        } else {
            vec![0.; 4096]
        };
        Ok((
            Self {
                rows,
                last_onset,
                mesh,
                mesh_rows,
                pole,
                beds,
                repeats,
                shared,
            },
            ir,
        ))
    }

    pub(super) fn reset(&mut self) {
        for view in self.repeats.iter_mut().flatten() {
            view.previous = None;
        }
    }

    pub(super) fn pan(&self, pose: &HeadPose, world: Point) -> Pan {
        // As in paths A/B, a coincident point first takes world front, then
        // rotates with the pose. Scale before conversion to f32 even at the
        // near-zero and far coordinate limits.
        let m = world.iter().map(|x| x.abs()).fold(0., f64::max);
        let ray = if m == 0. { FRONT } else { world.map(|x| x / m) };
        let p = pose.relative_direction(ray).map(|x| x as f32);
        let [a, b, c] = self.mesh.weights(p);
        let raw = if let Some([l, r]) = self.pole {
            // Ring::lookup reserves its third coefficient for a single
            // polar anchor. Split only that mass, keeping its continuous
            // fade and both azimuth weights. Pairs always have c.1 == 0.
            [a, b, (l.0, l.1 * c.1), (r.0, r.1 * c.1)]
        } else {
            [a, b, c, (0, 0.)]
        };
        Pan::new(raw.map(|(i, w)| (self.mesh_rows[i], w)))
    }

    pub(super) fn bed(&self, bed: BedChannel) -> Point {
        self.beds[(bed as u32).trailing_zeros() as usize]
    }

    pub(super) fn distribute(&mut self, pose: &HeadPose, planes: &mut [Vec<f32>], frames: usize) {
        for group in &mut self.repeats {
            let mut total = 0.;
            for view in group.iter_mut() {
                // Unit-sum interpolation of responses for a *single*
                // speaker. Identical duplicate IRs cannot double its gain.
                view.weight = 1. / (1e-14 + view.distance(pose));
                total += view.weight;
            }
            let shared = &mut self.shared[..frames];
            shared.copy_from_slice(&planes[group[0].channel][..frames]);
            for view in group {
                view.distribute(shared, &mut planes[view.channel], total);
            }
        }
    }
}

fn distance(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

/// Preserve all rows for ordinary rooms. For a dense measured orbit, seed
/// the bank with the best available match to each bed, then cover the
/// largest gaps in direction and listener orientation. A repeated ray
/// facing a different wall must still be a candidate for the spare slots.
fn select_speakers(sites: &[Site]) -> Vec<usize> {
    if sites.len() <= MAX_CHANNELS {
        return (0..sites.len()).collect();
    }
    let mut chosen = Vec::with_capacity(MAX_CHANNELS);
    let mut gap = vec![f64::INFINITY; sites.len()];
    let select = |index: usize, chosen: &mut Vec<usize>, gap: &mut [f64]| {
        chosen.push(index);
        let s = sites[index];
        for (d, p) in gap.iter_mut().zip(sites) {
            *d = d.min(distance(p.ray, s.ray) + p.heading_distance(s.front, s.up));
        }
        gap[index] = -1.;
    };
    for bed in BedChannel::ALL {
        if bed == BedChannel::LowFrequency {
            continue;
        }
        let p = bed.direction();
        let best = sites
            .iter()
            .enumerate()
            .min_by(|a, b| {
                distance(a.1.ray, p)
                    .total_cmp(&distance(b.1.ray, p))
                    .then_with(|| a.1.order(b.1))
            })
            .map_or(0, |(i, _)| i);
        if gap[best] > 1e-12 {
            select(best, &mut chosen, &mut gap);
        }
    }
    while chosen.len() < MAX_CHANNELS {
        let best = gap
            .iter()
            .enumerate()
            .max_by(|a, b| {
                a.1.total_cmp(b.1)
                    .then_with(|| sites[a.0].order(&sites[b.0]))
            })
            .unwrap()
            .0;
        select(best, &mut chosen, &mut gap);
    }
    chosen.sort_unstable();
    chosen
}
