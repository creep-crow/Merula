//! Spherical Delaunay interpolation in SOFA [front, left, up] coordinates.
//!
//! A plane supporting the 3D convex hull of the unit directions cuts out an
//! empty spherical cap. Its normal is a Voronoi vertex. Keep that dual for
//! integration and use the primal triangles for projective interpolation.
//! All geometry and the cube-map index are prepared off the render thread.

use crate::BinauralError;
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::TAU,
};

type Point = [f64; 3];
type Weights = [(usize, f32); 3];
const SPHERE: f64 = 2.0 * TAU;
const COINCIDENT: f64 = 1e-6;
const MAX_ROWS: usize = 16_384;

fn invalid(reason: &str) -> BinauralError {
    BinauralError::SofaLoadFailed(format!("SourcePosition: {reason}"))
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm2(p: Point) -> f64 {
    dot(p, p)
}

fn unit(p: Point) -> Result<Point, BinauralError> {
    let norm = norm2(p).sqrt();
    if norm > 0.0 && norm.is_finite() {
        Ok(p.map(|v| v / norm))
    } else {
        Err(invalid("zero or non-finite direction"))
    }
}

pub(crate) struct Mesh {
    areas: Vec<f32>,
    duplicates: Vec<(usize, usize)>,
    radius: f32,
    geometry: Geometry,
}

enum Geometry {
    // This covers one direction too, with a zero axis.
    Pair {
        origin: Point,
        axis: Point,
        labels: [usize; 2],
    },
    Ring(Ring),
    Surface(Surface),
}

impl Mesh {
    pub(crate) fn build(directions: &[[f32; 3]]) -> Result<Self, BinauralError> {
        if !(1..=MAX_ROWS).contains(&directions.len()) {
            return Err(invalid("direction count outside mesh budget"));
        }
        // Several azimuths may name the same pole. The first row owns the
        // vertex, but repeats share its integration area without extra gain.
        let mut sites = Vec::with_capacity(directions.len());
        let mut labels = Vec::with_capacity(directions.len());
        let mut copies = vec![1_u32; directions.len()];
        let mut duplicates = Vec::new();
        for (row, &dir) in directions.iter().enumerate() {
            let p = unit(dir.map(f64::from))?;
            if let Some(i) = sites
                .iter()
                .position(|&s| norm2(sub(s, p)) <= COINCIDENT.powi(2))
            {
                copies[labels[i]] += 1;
                duplicates.push((labels[i], row));
            } else {
                sites.push(p);
                labels.push(row);
            }
        }

        let mut cells = vec![0.; sites.len()];
        let (geometry, cos_radius) = if sites.len() <= 2 {
            cells.fill(SPHERE / sites.len() as f64);
            let last = sites.len() - 1;
            let d = sub(sites[last], sites[0]);
            let scale = norm2(d).max(COINCIDENT.powi(2));
            let axis = d.map(|v| v / scale);
            let radius = -(1.0 - norm2(d) * 0.25).max(0.).sqrt();
            (
                Geometry::Pair {
                    origin: sites[0],
                    axis,
                    labels: [0, labels[last]],
                },
                radius,
            )
        } else {
            let start = seed(&sites)?;
            // Scale the coplanarity tolerance with the chord span. A small
            // spherical cap can have measurable curvature far below 1e-6.
            let span = norm2(sub(sites[start.face.ids[1]], sites[0]))
                .sqrt()
                .min(1.);
            if start.height < COINCIDENT * span {
                Ring::build(&sites, &labels, &mut cells, start.face.normal)?
            } else {
                let hull = hull(&sites, start)?;
                Surface::build(&sites, &labels, &mut cells, &hull)?
            }
        };
        let area = cells.iter().sum::<f64>();
        if (area - SPHERE).abs() > 1e-5 || cells.iter().any(|&a| !a.is_finite() || a <= 0.) {
            return Err(invalid("degenerate spherical Voronoi cells"));
        }
        let mut areas = vec![0.; directions.len()];
        for (row, cell) in labels.into_iter().zip(cells) {
            areas[row] = (cell * SPHERE / (area * f64::from(copies[row]))) as f32;
        }
        for &(first, repeat) in &duplicates {
            areas[repeat] = areas[first];
        }
        Ok(Self {
            areas,
            duplicates,
            radius: cos_radius.clamp(-1., 1.).acos() as f32,
            geometry,
        })
    }

    /// Steradians in original SOFA measurement order, including repeats.
    pub(crate) fn areas(&self) -> &[f32] {
        &self.areas
    }

    /// (first row, repeated row), for the loader to check shell ambiguity.
    pub(crate) fn duplicates(&self) -> &[(usize, usize)] {
        &self.duplicates
    }

    pub(crate) fn is_planar(&self) -> bool {
        !matches!(self.geometry, Geometry::Surface(_))
    }

    /// Angular radius of the largest empty spherical cap before refinement.
    pub(crate) fn cover_radius_rad(&self) -> f32 {
        self.radius
    }

    #[inline]
    pub(crate) fn weights(&self, p: [f32; 3]) -> Weights {
        let p = p.map(f64::from);
        let r2 = norm2(p);
        if r2 == 0. || !r2.is_finite() {
            return [(0, 1.), (0, 0.), (0, 0.)];
        }
        match &self.geometry {
            Geometry::Surface(s) => s.lookup(p),
            Geometry::Ring(r) => r.lookup(p, r2),
            Geometry::Pair {
                origin,
                axis,
                labels,
            } => {
                // Subtract the first endpoint before projecting. Subtracting
                // after the dot product loses precision for very short chords.
                let r = r2.sqrt();
                let v = sub(p.map(|x| x / r), *origin);
                let t = dot(v, *axis).clamp(0., 1.) as f32;
                [(labels[0], 1. - t), (labels[1], t), (0, 0.)]
            }
        }
    }
}

// Coplanar measurements have no 3D hull. Their Voronoi cells are lunes
// between the two angular bisectors, also for a non-equatorial ring.
struct Ring {
    u: Point,
    v: Point,
    radius: f64,
    arc: Vec<(f64, usize)>,
}

impl Ring {
    fn build(
        sites: &[Point],
        labels: &[usize],
        cells: &mut [f64],
        n: Point,
    ) -> Result<(Geometry, f64), BinauralError> {
        let offset = dot(n, sites[0]);
        let radial = sub(sites[0], n.map(|v| offset * v));
        let radius = norm2(radial).sqrt();
        let u = unit(radial)?;
        let v = cross(n, u);
        let mut arc: Vec<_> = sites
            .iter()
            .enumerate()
            .map(|(i, &s)| (dot(s, v).atan2(dot(s, u)), i))
            .collect();
        arc.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut widest = 0.0_f64;
        for i in 0..arc.len() {
            let (a, first) = arc[i];
            let (b, last) = arc[(i + 1) % arc.len()];
            let gap = (b - a).rem_euclid(TAU);
            if gap <= 1e-12 {
                return Err(invalid("coincident angles on a degenerate ring"));
            }
            widest = widest.max(gap);
            cells[first] += gap;
            cells[last] += gap;
        }
        // A missing arc wider than a semicircle puts the closest point of
        // the convex polygon on a chord, away from the ring centre.
        let cos_radius = -offset.hypot(radius * (widest * 0.5).cos().min(0.));
        for (_, i) in &mut arc {
            *i = labels[*i];
        }
        // A nearly flat grid has a small spread in projected radii.
        // Do not fade any measured direction towards the polar anchor.
        let radius = sites
            .iter()
            .map(|&p| dot(p, u).hypot(dot(p, v)))
            .fold(radius, f64::min);
        if radius <= 1e-14 {
            return Err(invalid("pole projected to ring axis"));
        }
        Ok((Geometry::Ring(Self { u, v, radius, arc }), cos_radius))
    }

    fn lookup(&self, p: Point, r2: f64) -> Weights {
        let x = dot(p, self.u);
        let y = dot(p, self.v);
        let a = y.atan2(x);
        // At most 15 bisections even at the profile size limit.
        let i = self.arc.partition_point(|&(angle, _)| angle <= a);
        let (lo, l) = self.arc[(i + self.arc.len() - 1) % self.arc.len()];
        let (hi, h) = self.arc[i % self.arc.len()];
        let t = ((a - lo).rem_euclid(TAU) / (hi - lo).rem_euclid(TAU)).clamp(0., 1.);
        // The missing poles have no meaningful azimuth. Converge to a
        // single measured anchor there, continuously from every meridian.
        let w = (2. * ((x * x + y * y) / r2).sqrt() / self.radius).min(1.);
        [
            (l, ((1. - t) * w) as f32),
            (h, (t * w) as f32),
            (0, (1. - w) as f32),
        ]
    }
}

struct Face {
    ids: [usize; 3],
    normal: Point,
    offset: f64,
}

impl Face {
    fn new(ids: [usize; 3], sites: &[Point]) -> Result<Self, BinauralError> {
        let [a, b, c] = ids.map(|i| sites[i]);
        let normal = unit(cross(sub(b, a), sub(c, a)))?;
        Ok(Self {
            ids,
            normal,
            offset: dot(a, normal),
        })
    }

    fn edges(&self) -> [(usize, usize); 3] {
        let [a, b, c] = self.ids;
        [(a, b), (b, c), (c, a)]
    }
}

struct Seed {
    face: Face,
    fourth: usize,
    height: f64,
}

// Spread the seed over the data before deciding whether the grid is flat.
fn seed(sites: &[Point]) -> Result<Seed, BinauralError> {
    let farthest = |distance: &dyn Fn(Point) -> f64| {
        sites
            .iter()
            .enumerate()
            .map(|(i, &p)| (i, distance(p)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
            .0
    };
    let a = sites[0];
    let b = farthest(&|p| norm2(sub(p, a)));
    let ab = sub(sites[b], a);
    let c = farthest(&|p| norm2(cross(ab, sub(p, a))));
    let face = Face::new([0, b, c], sites)?;
    let height = |p| dot(sub(p, a), face.normal).abs();
    let fourth = farthest(&height);
    let height = height(sites[fourth]);
    Ok(Seed {
        face,
        fourth,
        height,
    })
}

// Insert one unit direction at a time. Cancelling opposite edges of visible
// faces leaves the oriented horizon. Coplanar ties keep the earlier diagonal.
fn hull(sites: &[Point], start: Seed) -> Result<Vec<Face>, BinauralError> {
    let [a, b, c] = start.face.ids;
    let d = start.fourth;
    let mut faces = Vec::with_capacity(2 * sites.len() - 4);
    for ([i, j, k], other) in [
        ([a, b, c], d),
        ([a, b, d], c),
        ([a, c, d], b),
        ([b, c, d], a),
    ] {
        let mut f = Face::new([i, j, k], sites)?;
        if dot(f.normal, sites[other]) > f.offset {
            f = Face::new([j, i, k], sites)?;
        }
        faces.push(f);
    }
    let mut horizon = BTreeSet::new();
    for (i, &p) in sites.iter().enumerate() {
        if [a, b, c, d].contains(&i) {
            continue;
        }
        faces.retain(|f| {
            if dot(p, f.normal) <= f.offset + 1e-14 {
                return true;
            }
            for (u, v) in f.edges() {
                if !horizon.remove(&(v, u)) {
                    horizon.insert((u, v));
                }
            }
            false
        });
        for &(u, v) in &horizon {
            faces.push(Face::new([u, v, i], sites)?);
        }
        horizon.clear();
        if faces.len() > 2 * sites.len() - 4 {
            return Err(invalid("non-manifold spherical hull"));
        }
    }
    if faces.len() != 2 * sites.len() - 4 {
        return Err(invalid("unresolved spherical vertices"));
    }
    Ok(faces)
}

fn cover(sites: &[Point], hull: &[Face]) -> f64 {
    let offset = hull.iter().map(|f| f.offset).fold(1., f64::min);
    if offset >= 0. {
        return offset;
    }
    // Outside the hull, the closest point to the origin is the foot of
    // a face (its circumcentre if acute) or the midpoint of an edge.
    let mut distance = 1.0_f64;
    for f in hull {
        let [a, b, c] = f.ids.map(|i| sites[i]);
        let ab = sub(b, a);
        let ac = sub(c, a);
        let bc = sub(c, b);
        if dot(ab, ac) >= 0. && dot(ab, bc) <= 0. && dot(ac, bc) >= 0. {
            distance = distance.min(f.offset.abs());
        }
        for e in [ab, ac, bc] {
            distance = distance.min((1. - 0.25 * norm2(e)).max(0.).sqrt());
        }
    }
    -distance
}

struct Surface {
    triangles: Vec<Triangle>,
    offsets: Vec<usize>,
    ids: Vec<u16>,
}

struct Triangle {
    labels: [usize; 3],
    rows: [Point; 3],
}

impl Triangle {
    fn new([a, b, c]: [Point; 3], labels: [usize; 3]) -> Result<Self, BinauralError> {
        // Cofactors of [a b c]. The determinant is common to all three
        // coefficients and cancels when we project onto the face.
        let rows = [
            cross(b, sub(c, b)),
            cross(c, sub(a, c)),
            cross(a, sub(b, a)),
        ];
        if dot(a, rows[0]) <= 0. {
            return Err(invalid("degenerate interpolation triangle"));
        }
        Ok(Self { labels, rows })
    }

    #[inline]
    fn normalize(&self, weights: Point) -> Weights {
        let w = weights.map(|x| x.max(0.));
        let sum = w[0] + w[1] + w[2];
        if sum == 0. {
            return [
                (self.labels[0], 1.),
                (self.labels[1], 0.),
                (self.labels[2], 0.),
            ];
        }
        std::array::from_fn(|i| (self.labels[i], (w[i] / sum) as f32))
    }
}

// The cube has no azimuth seam or polar singularity. Each cell keeps all
// intersecting triangles. Refuse pathological local density at preparation
// time, never turn a lookup into a linear search of the complete profile.
const SIDE: usize = 32;
const MAX_CANDIDATES: usize = 512;

impl Surface {
    fn build(
        sites: &[Point],
        labels: &[usize],
        cells: &mut [f64],
        hull: &[Face],
    ) -> Result<(Geometry, f64), BinauralError> {
        let mut triangles = Vec::with_capacity(hull.len());
        let mut buckets = vec![Vec::new(); 6 * SIDE * SIDE];
        let mut add = |vertices: [Point; 3], labels| -> Result<(), BinauralError> {
            let triangle = Triangle::new(vertices, labels)?;
            let id =
                u16::try_from(triangles.len()).map_err(|_| invalid("triangle budget exceeded"))?;
            for (face, bins) in buckets.chunks_exact_mut(SIDE * SIDE).enumerate() {
                let axis = face / 2;
                let sign = if face % 2 == 0 { 1. } else { -1. };
                let project = |n: Point| [sign * n[axis], n[(axis + 1) % 3], n[(axis + 2) % 3]];
                let projection = Projection {
                    planes: triangle.rows.map(project),
                    points: vertices.map(project),
                };
                projection.rasterize(bins, id, 0, 0, SIDE)?;
            }
            triangles.push(triangle);
            Ok(())
        };
        let mut edges = BTreeMap::new();
        let mut rim = Vec::new();
        cells.fill(TAU);
        for face in hull {
            // The Voronoi cell is the outward normal cone of this hull
            // vertex. Its solid angle is the angle defect 2*pi - sum(theta)
            // of all incident planar corners. This also handles coplanar
            // face diagonals and cells reaching the far side of the sphere.
            let [a, b, c] = face.ids;
            for (i, j, k) in [(a, b, c), (b, c, a), (c, a, b)] {
                let u = sub(sites[j], sites[i]);
                let v = sub(sites[k], sites[i]);
                cells[i] -= norm2(cross(u, v)).sqrt().atan2(dot(u, v));
            }
            let front = face.offset > 1e-10;
            if front {
                add(face.ids.map(|i| sites[i]), face.ids.map(|i| labels[i]))?;
            }
            for (u, v) in face.edges() {
                if let Some(was_front) = edges.remove(&(v, u)) {
                    if front != was_front {
                        rim.push(if front { (v, u) } else { (u, v) });
                    }
                } else if edges.insert((u, v), front).is_some() {
                    return Err(invalid("inconsistent hull winding"));
                }
            }
        }
        if !edges.is_empty() {
            return Err(invalid("incomplete spherical hull"));
        }
        if !rim.is_empty() {
            // Less than a hemisphere. Preserve the measured front surface,
            // close only its true boundary, and keep extrapolation continuous
            // by reusing a central measurement at the antipodal apex. This
            // extra vertex never contributes to the measured Voronoi areas.
            let mut sum = [0.; 3];
            for &s in sites {
                for (v, x) in sum.iter_mut().zip(s) {
                    *v += x;
                }
            }
            let apex = unit(sum.map(|v| -v))?;
            let (center, _) = sites
                .iter()
                .enumerate()
                .min_by(|a, b| dot(*a.1, apex).total_cmp(&dot(*b.1, apex)))
                .unwrap();
            for (i, j) in rim {
                add(
                    [sites[i], sites[j], apex],
                    [labels[i], labels[j], labels[center]],
                )?;
            }
        }
        let mut offsets = Vec::with_capacity(buckets.len() + 1);
        let mut ids = Vec::new();
        offsets.push(0);
        for bin in buckets {
            if bin.is_empty() {
                return Err(invalid("incomplete direction index"));
            }
            ids.extend_from_slice(&bin);
            offsets.push(ids.len());
        }
        Ok((
            Geometry::Surface(Self {
                triangles,
                offsets,
                ids,
            }),
            cover(sites, hull),
        ))
    }

    #[inline]
    fn lookup(&self, p: Point) -> Weights {
        let a = p.map(f64::abs);
        let mut axis = usize::from(a[1] > a[0]);
        if a[2] > a[axis] {
            axis = 2;
        }
        let q = p.map(|v| v / a[axis]);
        let bin = |x| (((x + 1.) * (SIDE / 2) as f64) as usize).min(SIDE - 1);
        let face = axis * 2 + usize::from(q[axis] < 0.);
        let index = (face * SIDE + bin(q[(axis + 2) % 3])) * SIDE + bin(q[(axis + 1) % 3]);
        let ids = &self.ids[self.offsets[index]..self.offsets[index + 1]];
        // At a shared edge roundoff can put a ray infinitesimally
        // outside both faces. Keep the least violated local face and
        // project its tiny negative coefficient to zero in that case.
        let mut margin = f64::NEG_INFINITY;
        let mut best = (ids[0], [0.; 3]);
        for &id in ids {
            let t = &self.triangles[id as usize];
            let w = t.rows.map(|n| dot(q, n));
            let m = w[0].min(w[1]).min(w[2]);
            if m >= 0. {
                return t.normalize(w);
            }
            if m > margin {
                margin = m;
                best = (id, w);
            }
        }
        self.triangles[best.0 as usize].normalize(best.1)
    }
}

// On each cube side the three half-space tests are affine in (x,y). A
// square can be discarded only if an entire half-space excludes it.
// Conservative ties index both sides of boundaries, including cube corners.
struct Projection {
    planes: [Point; 3],
    points: [Point; 3],
}

impl Projection {
    fn rasterize(
        &self,
        bins: &mut [Vec<u16>],
        id: u16,
        x: usize,
        y: usize,
        width: usize,
    ) -> Result<(), BinauralError> {
        let mid_x = (2 * x + width) as f64 / SIDE as f64 - 1.;
        let mid_y = (2 * y + width) as f64 / SIDE as f64 - 1.;
        let half = width as f64 / SIDE as f64;
        if self
            .planes
            .iter()
            .any(|&[c, u, v]| c + u * mid_x + v * mid_y + half * (u.abs() + v.abs()) < -1e-14)
        {
            return Ok(());
        }
        // Reject the converse separating axes too. Without these four
        // square edges, skinny triangles near dense rings pollute many cells.
        for axis in [1, 2] {
            let mid = if axis == 1 { mid_x } else { mid_y };
            if self
                .points
                .iter()
                .all(|p| p[axis] < (mid - half) * p[0] - 1e-14)
                || self
                    .points
                    .iter()
                    .all(|p| p[axis] > (mid + half) * p[0] + 1e-14)
            {
                return Ok(());
            }
        }
        if width == 1 {
            let bin = &mut bins[y * SIDE + x];
            if bin.len() >= MAX_CANDIDATES {
                return Err(invalid(
                    "local direction density exceeds real-time lookup budget",
                ));
            }
            bin.push(id);
        } else {
            let h = width / 2;
            for dx in [0, h] {
                for dy in [0, h] {
                    self.rasterize(bins, id, x + dx, y + dy, h)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const AXES: [[f32; 3]; 6] = [
        [1., 0., 0.],
        [0., 1., 0.],
        [-1., 0., 0.],
        [0., -1., 0.],
        [0., 0., 1.],
        [0., 0., -1.],
    ];

    fn direction(az: f64, el: f64) -> [f32; 3] {
        let (y, x) = az.to_radians().sin_cos();
        let (z, r) = el.to_radians().sin_cos();
        [x * r, y * r, z].map(|v| v as f32)
    }

    fn at(weights: Weights, row: usize) -> f32 {
        weights
            .into_iter()
            .filter(|&(i, _)| i == row)
            .map(|(_, v)| v)
            .sum()
    }

    fn check_weights(weights: Weights, count: usize) {
        assert!(
            weights
                .iter()
                .all(|&(i, w)| i < count && (0.0..=1.).contains(&w))
        );
        assert!((weights.iter().map(|&(_, w)| w).sum::<f32>() - 1.).abs() < 2e-7);
    }

    fn check_anchors(mesh: &Mesh, dirs: &[[f32; 3]]) {
        let area = mesh.areas().iter().map(|&x| f64::from(x)).sum::<f64>();
        assert!((area - SPHERE).abs() < 1e-6);
        for (row, &d) in dirs.iter().enumerate() {
            let w = mesh.weights(d);
            check_weights(w, dirs.len());
            assert!((at(w, row) - 1.).abs() < 1e-6, "{row} {d:?} {w:?}");
        }
    }

    fn check_ray(mesh: &Mesh, dirs: &[[f32; 3]], p: [f32; 3]) {
        let w = mesh.weights(p);
        check_weights(w, dirs.len());
        let mut mixed = [0.; 3];
        for (i, v) in w {
            for (x, y) in mixed.iter_mut().zip(dirs[i]) {
                *x += f64::from(v) * f64::from(y);
            }
        }
        let error = sub(unit(mixed).unwrap(), unit(p.map(f64::from)).unwrap());
        assert!(norm2(error).sqrt() < 2e-7, "{p:?} {w:?} {error:?}");
    }

    #[test]
    fn measured_sadie_h7_keeps_all_rows_and_covers_cube_edges() {
        let data = crate::sofa::raw_hrir(include_bytes!("../data/sadie-h7.sofa").to_vec()).unwrap();
        let dirs = data.directions;
        let mesh = Mesh::build(&dirs).unwrap();
        assert_eq!(dirs.len(), 2818);
        assert!(mesh.duplicates().is_empty());
        check_anchors(&mesh, &dirs);
        // Independent scipy.spatial.SphericalVoronoi on normalized H7 XYZ.
        let (mut min, mut max) = (f32::INFINITY, 0.0_f32);
        for &a in mesh.areas() {
            min = min.min(a);
            max = max.max(a);
        }
        assert!((min - 0.000_164_168_4).abs() < 1e-7, "{min}");
        assert!((max - 0.053_776_71).abs() < 1e-7, "{max}");
        assert!((mesh.cover_radius_rad().to_degrees() - 7.896_741).abs() < 1e-4);
        let Geometry::Surface(s) = &mesh.geometry else {
            panic!("expected a 3D hull")
        };
        assert_eq!(s.triangles.len(), 2 * dirs.len() - 4);
        assert!(
            s.offsets
                .windows(2)
                .all(|p| (1..=128).contains(&(p[1] - p[0])))
        );
        for i in -64..=64 {
            for j in -64..=64 {
                for mut p in [
                    [1., i as f32 / 64., j as f32 / 64.],
                    [-1., i as f32 / 64., j as f32 / 64.],
                ] {
                    for _ in 0..3 {
                        check_ray(&mesh, &dirs, p);
                        p.rotate_left(1);
                    }
                }
            }
        }
    }

    #[test]
    fn irregular_voronoi_cells_match_independent_reference_in_row_order() {
        let mut directions = AXES.to_vec();
        directions.push([1., 2., 3.]);
        let mesh = Mesh::build(&directions).unwrap();
        check_anchors(&mesh, &directions);
        // scipy.spatial.SphericalVoronoi on these seven normalized sites.
        let expected = [
            1.944824701,
            1.759848262,
            2.093244812,
            2.094395102,
            1.519659175,
            2.094395102,
            1.060003459,
        ];
        for (&value, reference) in mesh.areas().iter().zip(expected) {
            assert!((f64::from(value) - reference).abs() < 2e-7);
        }
        let sites: Vec<_> = directions
            .iter()
            .map(|p| unit(p.map(f64::from)).unwrap())
            .collect();
        for f in hull(&sites, seed(&sites).unwrap()).unwrap() {
            assert!(sites.iter().all(|&p| dot(p, f.normal) <= f.offset + 1e-12));
        }
    }

    #[test]
    fn convex_interpolation_has_no_jump_at_rear_poles_or_shared_edges() {
        let mesh = Mesh::build(&AXES).unwrap();
        let w = mesh.weights([2., 1., 2.]);
        assert_eq!([at(w, 0), at(w, 1), at(w, 4)], [0.4, 0.2, 0.4]);
        for (a, b) in [
            (direction(179.99999, 3.), direction(-179.99999, 3.)),
            (direction(-90., 89.99999), direction(90., 89.99999)),
            (direction(0., -89.99999), direction(180., -89.99999)),
            (direction(-0.00001, 45.), direction(0.00001, 45.)),
        ] {
            let l = mesh.weights(a);
            let r = mesh.weights(b);
            for i in 0..6 {
                assert!((at(l, i) - at(r, i)).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn missing_hemisphere_retains_rim_and_separates_measured_quadrature() {
        for elevation in [0., 30.] {
            let mut dirs: Vec<_> = (0..8)
                .map(|i| direction(45. * i as f64, elevation))
                .collect();
            dirs.push(AXES[4]);
            let mesh = Mesh::build(&dirs).unwrap();
            check_anchors(&mesh, &dirs);
            assert!(!mesh.is_planar());
            assert!(
                (f64::from(mesh.cover_radius_rad().to_degrees()) - (90. + elevation)).abs() < 1e-4
            );
            for az in -180..=180 {
                let w = mesh.weights(direction(az as f64, -89.99999));
                check_weights(w, dirs.len());
                assert!((at(w, 8) - 1.).abs() < 1e-6);
                let lo = mesh.weights(direction(az as f64, elevation - 0.00001));
                let hi = mesh.weights(direction(az as f64, elevation + 0.00001));
                for row in 0..dirs.len() {
                    assert!((at(lo, row) - at(hi, row)).abs() < 2e-6);
                }
            }
        }
    }

    #[test]
    fn coplanar_lunes_wrap_with_sparse_and_repeated_positions() {
        for elevation in [0., 25.] {
            let dirs = [0., 60., 180., 270.].map(|az| direction(az, elevation));
            let mesh = Mesh::build(&dirs).unwrap();
            assert!(mesh.is_planar());
            check_anchors(&mesh, &dirs);
            for (&a, lune) in mesh.areas().iter().zip([150_f32, 180., 210., 180.]) {
                assert!((a - lune.to_radians()).abs() < 1e-6);
            }
            let w = mesh.weights(direction(-45., elevation));
            assert!((at(w, 0) - 0.5).abs() < 1e-6 && (at(w, 3) - 0.5).abs() < 1e-6);
        }
        let single = Mesh::build(&AXES[..1]).unwrap();
        assert_eq!(at(single.weights(AXES[2]), 0), 1.);
        let pair = Mesh::build(&[AXES[0], AXES[2]]).unwrap();
        assert_eq!(at(pair.weights(AXES[4]), 0), 0.5);
        let close = [AXES[0], [1., 1.1e-6, 0.]];
        check_anchors(&Mesh::build(&close).unwrap(), &close);
        let mut dirs = AXES.to_vec();
        dirs.insert(1, [2., 0., 0.]);
        dirs.push([0., 1e-7, 1.]);
        let mesh = Mesh::build(&dirs).unwrap();
        assert_eq!(mesh.duplicates(), &[(0, 1), (5, 7)]);
        for (i, &dir) in dirs.iter().enumerate() {
            let label = match i {
                1 => 0,
                7 => 5,
                _ => i,
            };
            assert!((at(mesh.weights(dir), label) - 1.).abs() < 2e-7);
            let expected = if matches!(label, 0 | 5) {
                SPHERE / 12.
            } else {
                SPHERE / 6.
            };
            assert!((f64::from(mesh.areas()[i]) - expected).abs() < 1e-7);
        }
    }

    #[test]
    fn tiny_cap_distinguishes_a_central_measurement_from_the_rim() {
        // Height above the rim plane is only 1e-8, well below a fixed
        // absolute f32 tolerance. The directions are still well separated.
        let r = 1e-4;
        let dirs = [[r, r, 1.], [-r, r, 1.], [-r, -r, 1.], [r, -r, 1.], AXES[4]];
        let mesh = Mesh::build(&dirs).unwrap();
        assert!(!mesh.is_planar());
        check_anchors(&mesh, &dirs);
        assert!((1e-9..1e-7).contains(&mesh.areas()[4]));
        for a in &mesh.areas()[..4] {
            assert!((a - std::f32::consts::PI).abs() < 1e-6);
        }
    }

    #[test]
    fn near_antipodal_rim_resolves_a_small_third_weight() {
        // With almost no lower-hemisphere coverage, reconstructing and
        // normalizing a ray from the f32 weights is ill-conditioned. Solve
        // the two component ratios independently and check the weights.
        for h in [2e-6_f32, 1e-5, 1e-4] {
            let dirs = [
                [1., 0., h],
                [0., 1., -h],
                [-1., 0., h],
                [0., -1., -h],
                AXES[4],
            ];
            let mesh = Mesh::build(&dirs).unwrap();
            check_anchors(&mesh, &dirs);
            let w = mesh.weights([0.25, 0.5, -1.]);
            check_weights(w, 5);
            let h = f64::from(h);
            let front = h / (4. + 2. * h);
            let side = 2. * front;
            assert!((f64::from(at(w, 0)) - front).abs() < 1e-11);
            for (row, target) in [(1, (1. - front + side) / 2.), (3, (1. - front - side) / 2.)] {
                assert!((f64::from(at(w, row)) - target).abs() < 3e-8);
            }
        }
    }

    #[test]
    fn reject_bad_geometry_before_installing_a_mesh() {
        assert!(Mesh::build(&[]).is_err());
        for p in [[0.; 3], [f32::NAN, 1., 0.], [1., 0., f32::INFINITY]] {
            assert!(matches!(
                Mesh::build(&[AXES[0], p]),
                Err(BinauralError::SofaLoadFailed(_))
            ));
        }
        assert!(Mesh::build(&vec![AXES[0]; MAX_ROWS + 1]).is_err());
    }
}
