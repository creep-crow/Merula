//! Spherical Delaunay interpolation in SOFA [front, left, up] coordinates.
//!
//! A plane supporting the 3D convex hull of the unit directions cuts out an
//! empty spherical cap. Its normal is a Voronoi vertex. Keep that dual for
//! integration and use the primal triangles for projective interpolation.
//! All geometry and the cube-map index are prepared off the render thread.

use crate::BinauralError;
use std::{
    collections::{BTreeMap, HashMap},
    f64::consts::TAU,
    hash::{BuildHasherDefault, Hasher},
    ops::Range,
};

type Point = [f64; 3];
type Weights = [(usize, f32); 3];
const SPHERE: f64 = 2.0 * TAU;
const COINCIDENT: f64 = 1e-6;
const MAX_ROWS: usize = 16_384;
const VISIBLE_EPS: f64 = 1e-14;
const NONE: usize = usize::MAX;
// Slightly wider than COINCIDENT so floating-point rounding at cell boundaries
// never pushes two points within COINCIDENT more than 1 cell apart.
const INV_CELL: f64 = 1.0 / (COINCIDENT * (1.0 + 1e-6));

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

#[derive(Default)]
struct CellHasher(u64);

impl Hasher for CellHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.0 = (self.0.rotate_left(5) ^ (i as u32 as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

struct SpatialHash {
    heads: HashMap<[i32; 3], usize, BuildHasherDefault<CellHasher>>,
    next: Vec<usize>,
    #[cfg(test)]
    dedup_checks: usize,
}

impl SpatialHash {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            heads: HashMap::with_capacity_and_hasher(capacity, BuildHasherDefault::default()),
            next: Vec::with_capacity(capacity),
            #[cfg(test)]
            dedup_checks: 0,
        }
    }

    #[inline]
    fn cell(p: Point) -> [i32; 3] {
        [
            (p[0] * INV_CELL).floor() as i32,
            (p[1] * INV_CELL).floor() as i32,
            (p[2] * INV_CELL).floor() as i32,
        ]
    }

    /// Probe the 27 neighboring cells and return the lowest matching site index
    /// within COINCIDENT chord distance, matching sequential first-row order.
    fn find_duplicate(&mut self, p: Point, sites: &[Point]) -> Option<usize> {
        let [cx, cy, cz] = Self::cell(p);
        let limit2 = COINCIDENT * COINCIDENT;
        let mut best: Option<usize> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(&head) = self.heads.get(&[cx + dx, cy + dy, cz + dz]) {
                        let mut idx = head;
                        while idx != NONE {
                            if best.is_none_or(|b| idx < b) {
                                #[cfg(test)]
                                {
                                    self.dedup_checks += 1;
                                }
                                if norm2(sub(sites[idx], p)) <= limit2 {
                                    best = Some(idx);
                                }
                            }
                            idx = self.next[idx];
                        }
                    }
                }
            }
        }
        best
    }

    fn insert(&mut self, p: Point, site_idx: usize) {
        let prev = self.heads.insert(Self::cell(p), site_idx).unwrap_or(NONE);
        debug_assert_eq!(self.next.len(), site_idx);
        self.next.push(prev);
    }
}

pub(crate) struct MeshBuilder {
    total_rows: usize,
    sites: Vec<Point>,
    labels: Vec<usize>,
    copies: Vec<u32>,
    duplicates: Vec<(usize, usize)>,
    spatial: SpatialHash,
    hull: Option<Hull>,
}

impl MeshBuilder {
    fn new(directions: &[[f32; 3]]) -> Result<Self, BinauralError> {
        if !(1..=MAX_ROWS).contains(&directions.len()) {
            return Err(invalid("direction count outside mesh budget"));
        }
        let mut builder = Self {
            total_rows: 0,
            sites: Vec::with_capacity(directions.len()),
            labels: Vec::with_capacity(directions.len()),
            copies: Vec::with_capacity(directions.len()),
            duplicates: Vec::new(),
            spatial: SpatialHash::with_capacity(directions.len()),
            hull: None,
        };
        builder.ingest(directions)?;
        Ok(builder)
    }

    fn ingest(&mut self, directions: &[[f32; 3]]) -> Result<usize, BinauralError> {
        let first_new_site = self.sites.len();
        // Several azimuths may name the same pole. The first row owns the
        // vertex, but repeats share its integration area without extra gain.
        for &dir in directions {
            let row = self.total_rows;
            self.total_rows += 1;
            self.copies.push(1);
            let p = unit(dir.map(f64::from))?;
            if let Some(i) = self.spatial.find_duplicate(p, &self.sites) {
                self.copies[self.labels[i]] += 1;
                self.duplicates.push((self.labels[i], row));
            } else {
                let site_idx = self.sites.len();
                self.sites.push(p);
                self.labels.push(row);
                self.spatial.insert(p, site_idx);
            }
        }
        Ok(first_new_site)
    }

    fn build_geometry(&mut self) -> Result<(Geometry, f64, Vec<f64>), BinauralError> {
        let mut cells = vec![0.; self.sites.len()];
        let (geometry, cos_radius) = if self.sites.len() <= 2 {
            self.hull = None;
            cells.fill(SPHERE / self.sites.len() as f64);
            let last = self.sites.len() - 1;
            let d = sub(self.sites[last], self.sites[0]);
            let scale = norm2(d).max(COINCIDENT.powi(2));
            let axis = d.map(|v| v / scale);
            let radius = -(1.0 - norm2(d) * 0.25).max(0.).sqrt();
            (
                Geometry::Pair {
                    origin: self.sites[0],
                    axis,
                    labels: [0, self.labels[last]],
                },
                radius,
            )
        } else {
            let start = seed(&self.sites)?;
            // Scale the coplanarity tolerance with the chord span. A small
            // spherical cap can have measurable curvature far below 1e-6.
            let span = norm2(sub(self.sites[start.face.ids[1]], self.sites[0]))
                .sqrt()
                .min(1.);
            if start.height < COINCIDENT * span {
                self.hull = None;
                Ring::build(&self.sites, &self.labels, &mut cells, start.face.normal)?
            } else {
                let h = Hull::build(&self.sites, start)?;
                let faces = h.faces();
                let res = Surface::build(&self.sites, &self.labels, &mut cells, &faces)?;
                self.hull = Some(h);
                res
            }
        };
        Ok((geometry, cos_radius, cells))
    }

    fn finalize(
        &self,
        geometry: Geometry,
        cos_radius: f64,
        cells: Vec<f64>,
    ) -> Result<Mesh, BinauralError> {
        let area = cells.iter().sum::<f64>();
        if (area - SPHERE).abs() > 1e-5 || cells.iter().any(|&a| !a.is_finite() || a <= 0.) {
            return Err(invalid("degenerate spherical Voronoi cells"));
        }
        let mut areas = vec![0.; self.total_rows];
        for (&row, cell) in self.labels.iter().zip(cells) {
            areas[row] = (cell * SPHERE / (area * f64::from(self.copies[row]))) as f32;
        }
        for &(first, repeat) in &self.duplicates {
            areas[repeat] = areas[first];
        }
        Ok(Mesh {
            areas,
            duplicates: self.duplicates.clone(),
            radius: cos_radius.clamp(-1., 1.).acos() as f32,
            geometry,
        })
    }

    /// Incrementally insert additional directions into the retained hull
    /// without rebuilding the measured hull from scratch.
    pub(crate) fn extend(&mut self, extra: &[[f32; 3]]) -> Result<Mesh, BinauralError> {
        if self.total_rows + extra.len() > MAX_ROWS {
            return Err(invalid("direction count outside mesh budget"));
        }
        let first_new_site = self.ingest(extra)?;
        if let Some(h) = &mut self.hull {
            if self.sites.len() > first_new_site {
                h.insert_sites(&self.sites, first_new_site..self.sites.len())?;
            }
            let faces = h.faces();
            let mut cells = vec![0.; self.sites.len()];
            let (geometry, cos_radius) =
                Surface::build(&self.sites, &self.labels, &mut cells, &faces)?;
            self.finalize(geometry, cos_radius, cells)
        } else {
            let (geometry, cos_radius, cells) = self.build_geometry()?;
            self.finalize(geometry, cos_radius, cells)
        }
    }
}

impl Mesh {
    pub(crate) fn build(directions: &[[f32; 3]]) -> Result<Self, BinauralError> {
        Self::build_with_builder(directions).map(|(mesh, _)| mesh)
    }

    pub(crate) fn build_with_builder(
        directions: &[[f32; 3]],
    ) -> Result<(Self, MeshBuilder), BinauralError> {
        let mut builder = MeshBuilder::new(directions)?;
        let (geometry, cos_radius, cells) = builder.build_geometry()?;
        let mesh = builder.finalize(geometry, cos_radius, cells)?;
        Ok((mesh, builder))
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

#[derive(Clone, Copy)]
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

struct HullFace {
    face: Face,
    neighbors: [usize; 3],
    alive: bool,
    outside: Vec<usize>,
}

#[derive(Clone, Copy)]
struct HorizonEdge {
    u: usize,
    v: usize,
    nb_face: usize,
    nb_edge: usize,
}

struct Hull {
    faces: Vec<HullFace>,
    free_list: Vec<usize>,
    live_faces: usize,
    interior: Point,
    worklist: Vec<usize>,
    visible_mark: Vec<u32>,
    vertex_mark: Vec<u32>,
    stamp: u32,
    visible_list: Vec<usize>,
    horizon: Vec<HorizonEdge>,
    orphans: Vec<usize>,
    new_face_ids: Vec<usize>,
    #[cfg(test)]
    visibility_checks: usize,
}

impl Hull {
    fn build(sites: &[Point], start: Seed) -> Result<Self, BinauralError> {
        let [a, b, c] = start.face.ids;
        let d = start.fourth;
        let cap = (2 * sites.len()).saturating_sub(4).max(4);
        let mut faces = Vec::with_capacity(cap);
        for ([i, j, k], other) in [
            ([a, b, c], d),
            ([a, b, d], c),
            ([a, c, d], b),
            ([b, c, d], a),
        ] {
            let mut face = Face::new([i, j, k], sites)?;
            if dot(face.normal, sites[other]) > face.offset {
                face = Face::new([j, i, k], sites)?;
            }
            faces.push(HullFace {
                face,
                neighbors: [NONE; 3],
                alive: true,
                outside: Vec::new(),
            });
        }
        // Wire mutual neighbor pointers for the 4 seed tetrahedron faces.
        for fi in 0..4 {
            let edges = faces[fi].face.edges();
            for (ei, (u, v)) in edges.into_iter().enumerate() {
                let mut found = NONE;
                for (fj, other) in faces.iter().enumerate() {
                    if fj != fi && other.face.edges().contains(&(v, u)) {
                        found = fj;
                        break;
                    }
                }
                if found == NONE {
                    return Err(invalid("non-manifold spherical hull"));
                }
                faces[fi].neighbors[ei] = found;
            }
        }
        let interior = [
            0.25 * (sites[a][0] + sites[b][0] + sites[c][0] + sites[d][0]),
            0.25 * (sites[a][1] + sites[b][1] + sites[c][1] + sites[d][1]),
            0.25 * (sites[a][2] + sites[b][2] + sites[c][2] + sites[d][2]),
        ];
        let mut hull = Self {
            faces,
            free_list: Vec::new(),
            live_faces: 4,
            interior,
            worklist: Vec::with_capacity(64),
            visible_mark: vec![0; 4],
            vertex_mark: vec![0; sites.len()],
            stamp: 0,
            visible_list: Vec::with_capacity(32),
            horizon: Vec::with_capacity(32),
            orphans: Vec::with_capacity(64),
            new_face_ids: Vec::with_capacity(32),
            #[cfg(test)]
            visibility_checks: 0,
        };
        // Partition all remaining sites into the 4 seed faces' outside sets.
        for (i, &p) in sites.iter().enumerate() {
            if [a, b, c, d].contains(&i) {
                continue;
            }
            let mut best_f = NONE;
            let mut best_dist = VISIBLE_EPS;
            for (fi, hf) in hull.faces.iter().enumerate() {
                #[cfg(test)]
                {
                    hull.visibility_checks += 1;
                }
                let f = &hf.face;
                let dist = dot(p, f.normal) - f.offset;
                if dist > best_dist {
                    best_dist = dist;
                    best_f = fi;
                }
            }
            if best_f != NONE {
                hull.faces[best_f].outside.push(i);
            }
        }
        for fi in 0..4 {
            if !hull.faces[fi].outside.is_empty() {
                hull.worklist.push(fi);
            }
        }
        hull.expand(sites)?;
        if hull.live_faces != 2 * sites.len() - 4 {
            return Err(invalid("unresolved spherical vertices"));
        }
        Ok(hull)
    }

    fn insert_sites(
        &mut self,
        sites: &[Point],
        new_sites: Range<usize>,
    ) -> Result<(), BinauralError> {
        if self.vertex_mark.len() < sites.len() {
            self.vertex_mark.resize(sites.len(), 0);
        }
        let mut last_face = self
            .any_alive_face()
            .ok_or_else(|| invalid("incomplete spherical hull"))?;
        for site_idx in new_sites {
            let p = sites[site_idx];
            if let Some(fi) = self.locate_visible_face(sites, p, last_face) {
                last_face = fi;
                let was_empty = self.faces[fi].outside.is_empty();
                self.faces[fi].outside.push(site_idx);
                if was_empty {
                    self.worklist.push(fi);
                }
            }
        }
        self.expand(sites)?;
        if self.live_faces != 2 * sites.len() - 4 {
            return Err(invalid("unresolved spherical vertices"));
        }
        Ok(())
    }

    fn faces(&self) -> Vec<Face> {
        let mut out = Vec::with_capacity(self.live_faces);
        for hf in &self.faces {
            if hf.alive {
                out.push(hf.face);
            }
        }
        out
    }

    fn any_alive_face(&self) -> Option<usize> {
        self.faces.iter().position(|f| f.alive)
    }

    fn next_stamp(&mut self) -> u32 {
        if self.stamp == u32::MAX {
            self.visible_mark.fill(0);
            self.vertex_mark.fill(0);
            self.stamp = 1;
        } else {
            self.stamp += 1;
        }
        self.stamp
    }

    fn find_edge(face: &Face, u: usize, v: usize) -> Result<usize, BinauralError> {
        let [a, b, c] = face.ids;
        if a == u && b == v {
            Ok(0)
        } else if b == u && c == v {
            Ok(1)
        } else if c == u && a == v {
            Ok(2)
        } else {
            Err(invalid("non-manifold spherical hull"))
        }
    }

    fn find_neighbor_edge(hf: &HullFace, neighbor: usize) -> Result<usize, BinauralError> {
        if hf.neighbors[0] == neighbor {
            Ok(0)
        } else if hf.neighbors[1] == neighbor {
            Ok(1)
        } else if hf.neighbors[2] == neighbor {
            Ok(2)
        } else {
            Err(invalid("non-manifold spherical hull"))
        }
    }

    /// Locate an alive face strictly visible from `p` using a star-shaped
    /// ray-piercing walk from `self.interior`, with a safe fallback scan.
    fn locate_visible_face(&mut self, sites: &[Point], p: Point, start: usize) -> Option<usize> {
        let mut curr = if start < self.faces.len() && self.faces[start].alive {
            start
        } else {
            self.any_alive_face()?
        };
        let r = sub(p, self.interior);
        let mut prev = NONE;
        let max_steps = self.live_faces;
        for _ in 0..max_steps {
            #[cfg(test)]
            {
                self.visibility_checks += 1;
            }
            let f = &self.faces[curr].face;
            if dot(p, f.normal) > f.offset + VISIBLE_EPS {
                return Some(curr);
            }
            let [i0, i1, i2] = f.ids;
            let a = sub(sites[i0], self.interior);
            let b = sub(sites[i1], self.interior);
            let c = sub(sites[i2], self.interior);
            let s = [
                dot(r, cross(a, b)),
                dot(r, cross(b, c)),
                dot(r, cross(c, a)),
            ];
            let mut best_e = 0;
            if s[1] < s[best_e] {
                best_e = 1;
            }
            if s[2] < s[best_e] {
                best_e = 2;
            }
            if s[best_e] < 0.0 {
                let next = self.faces[curr].neighbors[best_e];
                if next == prev || !self.faces[next].alive {
                    break;
                }
                prev = curr;
                curr = next;
            } else {
                // Ray pierces `curr`; check its immediate neighbors before fallback.
                for &nb in &self.faces[curr].neighbors {
                    if self.faces[nb].alive {
                        #[cfg(test)]
                        {
                            self.visibility_checks += 1;
                        }
                        let nf = &self.faces[nb].face;
                        if dot(p, nf.normal) > nf.offset + VISIBLE_EPS {
                            return Some(nb);
                        }
                    }
                }
                break;
            }
        }
        // Fallback scan if numerical roundoff prevented walk convergence.
        let mut best_f = NONE;
        let mut best_dist = VISIBLE_EPS;
        for (fi, hf) in self.faces.iter().enumerate() {
            if !hf.alive {
                continue;
            }
            #[cfg(test)]
            {
                self.visibility_checks += 1;
            }
            let dist = dot(p, hf.face.normal) - hf.face.offset;
            if dist > best_dist {
                best_dist = dist;
                best_f = fi;
            }
        }
        (best_f != NONE).then_some(best_f)
    }

    /// Walk the boundary of `self.visible_list` in O(|visible|) via face
    /// adjacency to produce the oriented horizon cycle, checking that it is a
    /// single simple cycle.
    fn extract_horizon(&mut self, vis_stamp: u32, apex_pt: Point) -> Result<(), BinauralError> {
        loop {
            let mut start = None;
            let mut total_horizon = 0_usize;
            for &vf in &self.visible_list {
                for (ei, &nb) in self.faces[vf].neighbors.iter().enumerate() {
                    if self.visible_mark[nb] != vis_stamp {
                        if start.is_none() {
                            start = Some((vf, ei));
                        }
                        total_horizon += 1;
                    }
                }
            }
            let Some((start_f, start_e)) = start else {
                return Err(invalid("non-manifold spherical hull"));
            };
            self.horizon.clear();
            let v_stamp = self.next_stamp();
            let mut curr_f = start_f;
            let mut curr_e = start_e;
            let mut pinched_vertex = None;
            loop {
                let nb = self.faces[curr_f].neighbors[curr_e];
                let u = self.faces[curr_f].face.ids[curr_e];
                let v = self.faces[curr_f].face.ids[(curr_e + 1) % 3];
                if self.vertex_mark[u] == v_stamp {
                    pinched_vertex = Some(u);
                    break;
                }
                self.vertex_mark[u] = v_stamp;
                let nb_edge = Self::find_edge(&self.faces[nb].face, v, u)?;
                self.horizon.push(HorizonEdge {
                    u,
                    v,
                    nb_face: nb,
                    nb_edge,
                });
                // Fan around vertex `v` through visible faces to the next horizon edge.
                let mut next_f = curr_f;
                let mut next_e = (curr_e + 1) % 3;
                while self.visible_mark[self.faces[next_f].neighbors[next_e]] == vis_stamp {
                    let adj = self.faces[next_f].neighbors[next_e];
                    let back_e = Self::find_neighbor_edge(&self.faces[adj], next_f)?;
                    next_f = adj;
                    next_e = (back_e + 1) % 3;
                }
                curr_f = next_f;
                curr_e = next_e;
                if curr_f == start_f && curr_e == start_e {
                    break;
                }
                if self.horizon.len() > total_horizon {
                    return Err(invalid("non-manifold spherical hull"));
                }
            }
            if pinched_vertex.is_none() && self.horizon.len() == total_horizon {
                return Ok(());
            }
            // Rare coplanar roundoff created a hole or pinched horizon vertex.
            // Absorb a non-visible face whose 3 neighbors are all visible (a hole),
            // or the best nearly-coplanar face adjacent to the pinched vertex.
            let mut hole_face = NONE;
            let mut best_candidate = NONE;
            let mut best_dist = -1e-11_f64;
            for &vf in &self.visible_list {
                for &nb in &self.faces[vf].neighbors {
                    if !self.faces[nb].alive || self.visible_mark[nb] == vis_stamp {
                        continue;
                    }
                    let all_vis = self.faces[nb]
                        .neighbors
                        .iter()
                        .all(|&n2| self.visible_mark[n2] == vis_stamp);
                    if all_vis {
                        hole_face = nb;
                        break;
                    }
                    if let Some(pv) = pinched_vertex
                        && self.faces[nb].face.ids.contains(&pv)
                    {
                        let dist =
                            dot(apex_pt, self.faces[nb].face.normal) - self.faces[nb].face.offset;
                        if dist > best_dist {
                            best_dist = dist;
                            best_candidate = nb;
                        }
                    }
                }
                if hole_face != NONE {
                    break;
                }
            }
            let absorb = if hole_face != NONE {
                hole_face
            } else if best_candidate != NONE {
                best_candidate
            } else {
                return Err(invalid("non-manifold spherical hull"));
            };
            self.visible_mark[absorb] = vis_stamp;
            self.visible_list.push(absorb);
        }
    }

    fn expand(&mut self, sites: &[Point]) -> Result<(), BinauralError> {
        if self.vertex_mark.len() < sites.len() {
            self.vertex_mark.resize(sites.len(), 0);
        }
        while let Some(f_idx) = self.worklist.pop() {
            if !self.faces[f_idx].alive || self.faces[f_idx].outside.is_empty() {
                continue;
            }
            let normal = self.faces[f_idx].face.normal;
            let offset = self.faces[f_idx].face.offset;
            let mut apex = self.faces[f_idx].outside[0];
            let mut max_dot = dot(sites[apex], normal);
            for &idx in &self.faces[f_idx].outside[1..] {
                let d = dot(sites[idx], normal);
                if d > max_dot {
                    max_dot = d;
                    apex = idx;
                }
            }
            if max_dot <= offset + VISIBLE_EPS {
                self.faces[f_idx].outside.clear();
                continue;
            }
            let apex_pt = sites[apex];

            // BFS over face adjacency to collect all faces visible from `apex`.
            let vis_stamp = self.next_stamp();
            self.visible_list.clear();
            self.visible_mark[f_idx] = vis_stamp;
            self.visible_list.push(f_idx);
            let mut head = 0;
            while head < self.visible_list.len() {
                let vf = self.visible_list[head];
                head += 1;
                let neighbors = self.faces[vf].neighbors;
                for nb in neighbors {
                    if self.faces[nb].alive && self.visible_mark[nb] != vis_stamp {
                        #[cfg(test)]
                        {
                            self.visibility_checks += 1;
                        }
                        let nf = &self.faces[nb].face;
                        if dot(apex_pt, nf.normal) > nf.offset + VISIBLE_EPS {
                            self.visible_mark[nb] = vis_stamp;
                            self.visible_list.push(nb);
                        }
                    }
                }
            }

            // Walk the boundary of visible faces to build the oriented horizon cycle.
            self.extract_horizon(vis_stamp, apex_pt)?;

            // Remove visible faces and gather their orphaned outside points.
            self.orphans.clear();
            for &vf in &self.visible_list {
                let hf = &mut self.faces[vf];
                hf.alive = false;
                self.live_faces -= 1;
                for p_idx in hf.outside.drain(..) {
                    if p_idx != apex {
                        self.orphans.push(p_idx);
                    }
                }
                self.free_list.push(vf);
            }

            // Allocate slots for the `k` new cone faces and wire adjacency in O(k).
            let k = self.horizon.len();
            self.new_face_ids.clear();
            for _ in 0..k {
                let fid = if let Some(slot) = self.free_list.pop() {
                    slot
                } else {
                    let slot = self.faces.len();
                    self.faces.push(HullFace {
                        face: Face {
                            ids: [0; 3],
                            normal: [0.; 3],
                            offset: 0.,
                        },
                        neighbors: [NONE; 3],
                        alive: false,
                        outside: Vec::new(),
                    });
                    self.visible_mark.push(0);
                    slot
                };
                self.new_face_ids.push(fid);
            }
            for m in 0..k {
                let fid = self.new_face_ids[m];
                let h = self.horizon[m];
                let face = Face::new([h.u, h.v, apex], sites)?;
                let next_id = self.new_face_ids[(m + 1) % k];
                let prev_id = self.new_face_ids[(m + k - 1) % k];
                let hf = &mut self.faces[fid];
                hf.face = face;
                hf.neighbors = [h.nb_face, next_id, prev_id];
                hf.alive = true;
                self.faces[h.nb_face].neighbors[h.nb_edge] = fid;
                self.live_faces += 1;
            }
            if self.live_faces > 2 * sites.len() - 4 {
                return Err(invalid("non-manifold spherical hull"));
            }

            // Reassign orphaned outside points to the new cone faces.
            let walk_seed = self.horizon[0].nb_face;
            for idx in 0..self.orphans.len() {
                let p_idx = self.orphans[idx];
                let p = sites[p_idx];
                let mut best_f = NONE;
                let mut best_dist = VISIBLE_EPS;
                for &nf in &self.new_face_ids {
                    #[cfg(test)]
                    {
                        self.visibility_checks += 1;
                    }
                    let f = &self.faces[nf].face;
                    let dist = dot(p, f.normal) - f.offset;
                    if dist > best_dist {
                        best_dist = dist;
                        best_f = nf;
                    }
                }
                if best_f != NONE {
                    self.faces[best_f].outside.push(p_idx);
                } else if let Some(wf) = self.locate_visible_face(sites, p, walk_seed) {
                    // Rare 3D spherical-cap overlap: point is behind the new cone
                    // faces but still strictly outside an adjacent kept face.
                    let was_empty = self.faces[wf].outside.is_empty();
                    self.faces[wf].outside.push(p_idx);
                    if was_empty {
                        self.worklist.push(wf);
                    }
                }
            }

            for &nf in &self.new_face_ids {
                if !self.faces[nf].outside.is_empty() {
                    self.worklist.push(nf);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
fn hull(sites: &[Point], start: Seed) -> Result<Vec<Face>, BinauralError> {
    Hull::build(sites, start).map(|h| h.faces())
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

    fn fibonacci_sphere(count: usize) -> Vec<[f32; 3]> {
        let golden_angle = TAU * (3.0 - 5.0_f64.sqrt()) / 2.0;
        (0..count)
            .map(|i| {
                let z = 1.0 - 2.0 * (i as f64 + 0.5) / count as f64;
                let r = (1.0 - z * z).max(0.0).sqrt();
                let (s, c) = (i as f64 * golden_angle).sin_cos();
                [(c * r) as f32, (s * r) as f32, z as f32]
            })
            .collect()
    }

    #[test]
    fn mesh_build_scaling_benchmark() {
        use std::time::Instant;

        let fib_1550 = fibonacci_sphere(1_550);
        let sadie = crate::sofa::raw_hrir(include_bytes!("../data/sadie-h7.sofa").to_vec())
            .unwrap()
            .directions;
        let fib_max = fibonacci_sphere(MAX_ROWS);

        let mut checks_1550 = 0_usize;
        let mut checks_max = 0_usize;

        for (label, dirs) in [
            ("fibonacci-1550", &fib_1550),
            ("sadie-h7-2818", &sadie),
            ("fibonacci-16384", &fib_max),
        ] {
            let start = Instant::now();
            let (mesh, builder) = Mesh::build_with_builder(dirs).unwrap();
            let elapsed = start.elapsed();
            let Geometry::Surface(s) = &mesh.geometry else {
                panic!("expected 3D surface for {label}");
            };
            assert_eq!(s.triangles.len(), 2 * dirs.len() - 4);
            let dedup_checks = builder.spatial.dedup_checks;
            let vis_checks = builder.hull.as_ref().unwrap().visibility_checks;
            eprintln!(
                "[mesh_build_scaling_benchmark] {label}: {} dirs -> {:.2} ms (dedup_checks={dedup_checks}, visibility_checks={vis_checks})",
                dirs.len(),
                elapsed.as_secs_f64() * 1e3
            );
            // O(M) spatial-hash deduplication must never regress to O(M^2) scanning.
            assert!(
                dedup_checks <= 10 * dirs.len(),
                "{label}: dedup_checks={dedup_checks} exceeded linear budget for {} dirs",
                dirs.len()
            );
            // O(M log M) Quickhull must stay far below O(M^2) = (M - 4) * (M - 1).
            assert!(
                vis_checks <= 500 * dirs.len(),
                "{label}: visibility_checks={vis_checks} exceeded O(M log M) budget for {} dirs",
                dirs.len()
            );
            if dirs.len() == 1_550 {
                checks_1550 = vis_checks;
            } else if dirs.len() == MAX_ROWS {
                checks_max = vis_checks;
            }
        }
        // Quadratic scaling from 1,550 to 16,384 would be ~111.7x; O(M log M) is ~14x.
        let ratio = checks_max as f64 / checks_1550 as f64;
        assert!(
            ratio < 35.0,
            "hull visibility check scaling ratio 16384/1550 was {ratio:.2}x (expected O(M log M), not O(M^2))"
        );
    }

    #[test]
    fn spatial_hash_preserves_first_row_duplicate_order_across_cell_boundaries() {
        // Two distinct sites separated by ~1.4e-6 (just above COINCIDENT = 1e-6),
        // straddling a 1e-6 quantization boundary, with a third point equidistant
        // (~0.7e-6) from both. First-row order must match site 0, not site 1.
        let s0 = [1.0_f32, 0.999_4e-6, 0.0];
        let s1 = [1.0_f32, 2.399_4e-6, 0.0];
        let mid = [1.0_f32, 1.699_4e-6, 0.0];
        let mut dirs = vec![s0, s1, mid];
        dirs.extend_from_slice(&AXES[1..]);
        let mesh = Mesh::build(&dirs).unwrap();
        assert_eq!(mesh.duplicates(), &[(0, 2)]);
        assert!((mesh.areas()[0] - mesh.areas()[2]).abs() < 1e-7);
    }

    #[test]
    fn incremental_extend_matches_full_build_without_rebuilding_measured_hull() {
        let measured = fibonacci_sphere(256);
        let extra: Vec<[f32; 3]> = fibonacci_sphere(768).into_iter().skip(256).collect();
        let mut all = measured.clone();
        all.extend_from_slice(&extra);

        let (initial_mesh, mut builder) = Mesh::build_with_builder(&measured).unwrap();
        check_anchors(&initial_mesh, &measured);
        let checks_before = builder.hull.as_ref().unwrap().visibility_checks;
        let incremental_mesh = builder.extend(&extra).unwrap();
        let checks_delta = builder.hull.as_ref().unwrap().visibility_checks - checks_before;

        let (full_mesh, full_builder) = Mesh::build_with_builder(&all).unwrap();
        let full_checks = full_builder.hull.as_ref().unwrap().visibility_checks;

        assert_eq!(incremental_mesh.duplicates(), full_mesh.duplicates());
        assert!((incremental_mesh.cover_radius_rad() - full_mesh.cover_radius_rad()).abs() < 1e-5);
        for (&a, &b) in incremental_mesh.areas().iter().zip(full_mesh.areas()) {
            assert!((a - b).abs() < 1e-6, "area mismatch: {a} vs {b}");
        }
        check_anchors(&incremental_mesh, &all);
        for &p in &AXES {
            check_ray(&incremental_mesh, &all, p);
        }
        // Incremental extension should only process the newly inserted points.
        assert!(
            checks_delta < full_checks,
            "incremental checks ({checks_delta}) should be fewer than full rebuild ({full_checks})"
        );

        // Also verify extending from a planar ring to a 3D surface and handling duplicates.
        let ring = [0., 90., 180., 270.].map(|az| direction(az, 0.));
        let (ring_mesh, mut ring_builder) = Mesh::build_with_builder(&ring).unwrap();
        assert!(ring_mesh.is_planar());
        let extended = ring_builder.extend(&[AXES[4], AXES[5], ring[0]]).unwrap();
        assert!(!extended.is_planar());
        assert_eq!(extended.duplicates(), &[(0, 6)]);
    }
}
