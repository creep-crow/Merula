//! SOFA poses are world coordinates. ReceiverPosition and EmitterPosition
//! are local to the listener and the source respectively, even when moving.
use super::{
    Measurement, Metadata, Pose, Result,
    container::{Field, Reader},
    invalid,
};
use std::f64::consts::{FRAC_PI_2, PI};

type Point = [f64; 3];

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

fn unit(v: Point, name: &str) -> Result<Point> {
    let length = dot(v, v).sqrt();
    if length < 1e-7 {
        return Err(invalid(format!("Degenerate {name}")));
    }
    Ok(v.map(|x| x / length))
}

fn metres(s: &str) -> bool {
    matches!(s, "metre" | "meter" | "metres" | "meters" | "m")
}

fn radians_per_unit(unit: &str) -> Option<f64> {
    match unit {
        "degree" | "degrees" | "deg" => Some(PI / 180.),
        "radian" | "radians" | "rad" => Some(1.),
        _ => None,
    }
}

struct Coordinates<'a> {
    field: Field<'a>,
    angle: Option<[f64; 2]>,
}

impl<'a> Coordinates<'a> {
    fn read(reader: &'a Reader, name: &str, shapes: &[&'static str]) -> Result<Self> {
        Self::parse(reader.field(name, shapes)?, None)
    }

    fn parse(field: Field<'a>, view: Option<&Self>) -> Result<Self> {
        let name = field.var.name();
        let kind = field.attribute("Type")?;
        let spherical = match kind.as_deref() {
            Some(k) if k.eq_ignore_ascii_case("cartesian") => false,
            Some(k) if k.eq_ignore_ascii_case("spherical") => true,
            Some(_) => return Err(invalid(format!("Unsupported {name}:Type"))),
            None => view
                .ok_or_else(|| invalid(format!("Missing {name}:Type")))?
                .angle
                .is_some(),
        };
        let angle = if let Some(units) = field.attribute("Units")? {
            let units = units.to_ascii_lowercase();
            let fields: Vec<_> = units.split(',').map(str::trim).collect();
            match (spherical, fields.as_slice()) {
                (false, [u]) if metres(u) => None,
                (false, [a, b, c]) if metres(a) && metres(b) && metres(c) => None,
                (true, [a, b, c]) if metres(c) => {
                    let scale = |s| {
                        radians_per_unit(s)
                            .ok_or_else(|| invalid(format!("Unsupported {name}:Units")))
                    };
                    Some([scale(a)?, scale(b)?])
                }
                _ => return Err(invalid(format!("Unsupported {name}:Type or Units"))),
            }
        } else {
            // AES69, listener and source metadata: View describes both
            // orientation vectors. A Cartesian Up override needs no angles.
            let parent = view.ok_or_else(|| invalid(format!("Missing {name}:Units")))?;
            if spherical {
                Some(
                    parent
                        .angle
                        .ok_or_else(|| invalid(format!("Missing spherical {name}:Units")))?,
                )
            } else {
                None
            }
        };
        Ok(Self { field, angle })
    }

    fn up(file: &'a Reader, name: &str, view: &Self) -> Result<Self> {
        let field = file.field(name, &["IC", "MC"])?;
        // The WDR MIMO export pairs a rotating spherical View (zero
        // heading radius) with the old default Cartesian IC Up=[0,0,1].
        // Apply this exception to the whole orbit only when the inherited
        // interpretation would be degenerate. Never change it row by row.
        if name == "ListenerUp"
            && field.axes == "IC"
            && field.values == [0., 0., 1.]
            && field.attribute("Type")?.is_none()
            && field.attribute("Units")?.is_none()
            && view.angle.is_some()
            && view.field.axes == "MC"
            && file.m > 1
            && view.field.values.chunks_exact(3).any(|p| p[2] == 0.)
        {
            for m in 0..file.m {
                let [_, y, z] = view.point(m, 0)?;
                if y.hypot(z) < 1e-7 {
                    return Ok(Self { field, angle: None });
                }
            }
        }
        Self::parse(field, Some(view))
    }

    fn point(&self, m: usize, index: usize) -> Result<Point> {
        let (first, stride) = match self.field.axes {
            "IC" | "ICI" => (0, 1),
            "MC" => (3 * m, 1),
            "ECI" | "RCI" => (3 * index, 1),
            "ECM" | "RCM" => {
                let stride = self.field.var.dimensions()[2].size as usize;
                (3 * index * stride + m, stride)
            }
            _ => unreachable!("coordinate axes validated during loading"),
        };
        let p: Point = std::array::from_fn(|i| self.field.values[first + i * stride]);
        let Some(scale) = self.angle else {
            return Ok(p);
        };
        let name = self.field.var.name();
        let [az, el, radius] = p;
        let elevation = el * scale[1];
        if elevation.abs() > FRAC_PI_2 + 1e-6 || radius < 0. {
            return Err(invalid(format!(
                "Invalid spherical {name} elevation or radius"
            )));
        }
        // Some converted SRIRs store spherical View radius 0: a heading
        // still has valid angles. A position at radius 0 remains the origin.
        let radius = if name.ends_with("Position") {
            radius
        } else {
            1.
        };
        let (sin_az, cos_az) = (az * scale[0]).sin_cos();
        let (sin_el, cos_el) = elevation.clamp(-FRAC_PI_2, FRAC_PI_2).sin_cos();
        Ok([
            radius * cos_az * cos_el,
            radius * sin_az * cos_el,
            radius * sin_el,
        ])
    }
}

struct Poses<'a> {
    position: Coordinates<'a>,
    orientation: Option<(Coordinates<'a>, Coordinates<'a>)>,
}

impl<'a> Poses<'a> {
    fn read(file: &'a Reader, name: &str, required: bool) -> Result<Self> {
        let view = format!("{name}View");
        let up = format!("{name}Up");
        let shapes = &["IC", "MC"];
        let position = Coordinates::read(file, &format!("{name}Position"), shapes)?;
        let orientation = if required || file.has(&view)? || file.has(&up)? {
            let view_coords = Coordinates::read(file, &view, shapes)?;
            let up_coords = Coordinates::up(file, &up, &view_coords)?;
            Some((view_coords, up_coords))
        } else {
            None
        };
        Ok(Self {
            position,
            orientation,
        })
    }

    fn at(&self, m: usize) -> Result<Frame> {
        let basis = if let Some((view, up)) = &self.orientation {
            let front = unit(view.point(m, 0)?, view.field.var.name())?;
            let vertical = unit(up.point(m, 0)?, up.field.var.name())?;
            let left = unit(cross(vertical, front), up.field.var.name())?;
            [front, left, cross(front, left)]
        } else {
            [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]
        };
        Ok(Frame {
            position: self.position.point(m, 0)?,
            basis,
        })
    }
}

struct Frame {
    position: Point,
    basis: [Point; 3],
}

impl Frame {
    fn pose(&self) -> Pose {
        Pose {
            position_m: self.position.map(|x| x as f32),
            view: self.basis[0].map(|x| x as f32),
            up: self.basis[2].map(|x| x as f32),
        }
    }

    fn relative(&self, source: &Frame, offset: Point) -> Point {
        let delta = std::array::from_fn(|axis| {
            source.position[axis] - self.position[axis]
                + dot(offset, source.basis.map(|direction| direction[axis]))
        });
        self.basis.map(|direction| dot(direction, delta))
    }
}

pub(super) fn read(
    file: &Reader,
    rates: &[u32],
    frames: &[usize],
    metadata: &Metadata,
) -> Result<(Vec<Measurement>, Vec<[f32; 3]>)> {
    let listeners = Poses::read(file, "Listener", true)?;
    let sources = Poses::read(file, "Source", metadata.convention == "SingleRoomMIMOSRIR")?;
    let receivers = Coordinates::read(file, "ReceiverPosition", &["RCI", "RCM"])?;
    // Some ARI SOFA API releases exported reversed Cartesian labels for
    // an otherwise ordinary static, left-first HRIR. Correct the labels
    // only when that geometry and the legacy writer signature both match.
    // In particular HUTUBS pp2 uses 1.0.3 with correct labels.
    let corrected_ari_positions =
        metadata.ir_axes == "MRN" && receivers.angle.is_none() && file.legacy_ari() && {
            let [l, r] = [receivers.point(0, 0)?, receivers.point(0, 1)?];
            l[1] < 0.
                && r[1] > 0.
                && (l[1] + r[1]).abs() < 0.02
                && [l[0], l[2], r[0], r[2]].iter().all(|x| x.abs() < 0.02)
                && (receivers.field.axes == "RCI"
                    || receivers
                        .field
                        .values
                        .chunks_exact(file.m)
                        .all(|row| row.iter().all(|v| *v == row[0])))
        };
    let emitters = Coordinates::read(file, "EmitterPosition", &["IC", "ICI", "ECI", "ECM"])?;
    let mut measurements = Vec::with_capacity(file.m);
    let mut relative_m = Vec::with_capacity(file.m * file.e);
    for m in 0..file.m {
        let listener = listeners.at(m)?;
        let source = sources.at(m)?;
        let mut ears = [receivers.point(m, 0)?, receivers.point(m, 1)?];
        if ears
            .iter()
            .all(|ear| ear.iter().all(|value| value.abs() <= 1e-6))
            || (ears[0][1].abs() <= 1e-6 && ears[1][1].abs() <= 1e-6)
        {
            return Err(invalid(format!(
                "Degenerate [0,0,0] / zero-separation ReceiverPosition ear coordinates at M={m}; ear positions must separate left +y and right -y"
            )));
        }
        let right_first = ears[0][1] < ears[1][1];
        if right_first {
            ears.swap(0, 1);
        }
        if ears[0][1] <= 1e-6 || ears[1][1] >= -1e-6 {
            return Err(invalid(format!(
                "Ambiguous ReceiverPosition ear order at M={m}"
            )));
        }
        for e in 0..file.e {
            let relative = listener.relative(&source, emitters.point(m, e)?);
            if metadata.ir_axes == "MRN" && dot(relative, relative) <= 1e-14 {
                return Err(invalid("SourcePosition coincides with ListenerPosition"));
            }
            relative_m.push(relative.map(|x| x as f32));
        }
        measurements.push(Measurement {
            listener: listener.pose(),
            source: source.pose(),
            receiver_positions_m: ears.map(|p| p.map(|x| x as f32)),
            reversed_ears: right_first && !corrected_ari_positions,
            corrected_ari_positions,
            sample_rate_hz: rates[m],
            frames: frames[m],
        });
    }
    Ok((measurements, relative_m))
}
