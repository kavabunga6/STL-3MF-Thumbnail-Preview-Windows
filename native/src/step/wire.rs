//! Unattached polygon loops and edge-only STEP drawings. A POLY_LOOP
//! denotes a polygon. Give open wire curves a small screen-facing width.
use super::{Exchange, Face, Param, Result};
use crate::polygon::{MAX_CORNERS, Mesh};
use solidcore_ops::{curve::closest_point, eval_curve::ExactCurve};
use solidcore_step::{
    assembly::spline_curve,
    geom::{BSplineCurve, Curve, P3},
    read::Reader,
};

const MAX_SEGMENTS: usize = 100_000;

fn polygons(ex: &Exchange) -> Result<Vec<Face>> {
    let reader = Reader::new(ex, Default::default());
    let mut mesh = Mesh::new();
    let mut ids = Vec::new();
    for polygon in ex.entities.values().filter(|e| e.has("POLY_LOOP")) {
        let points = polygon
            .params()
            .get(1)
            .and_then(Param::as_list)
            .filter(|v| (3..=MAX_CORNERS).contains(&v.len()))
            .ok_or("Invalid polygon loop")?;
        ids.clear();
        let first = points[0].as_ref_id();
        let base = mesh.vertex_count();
        for (i, p) in points.iter().enumerate() {
            let id = p.as_ref_id().ok_or("Bad polygon vertex")?;
            if i + 1 == points.len() && Some(id) == first {
                ids.push(base);
                continue;
            }
            let point = reader.point(id).map_err(|_| "Missing polygon vertex")?;
            ids.push(mesh.vertex_count());
            mesh.add_vertex(point.map(|n| n as f32))?;
        }
        mesh.add_polygon(&ids)?;
    }
    mesh.finish()
}

fn spline(
    s: &BSplineCurve,
    a: P3,
    b: P3,
    forward: bool,
    mut line: impl FnMut(P3, P3) -> Result<()>,
) -> Result<()> {
    // The STEP reader has checked knot multiplicities and rational weights.
    // Use the very same curve evaluator as for the trimmed solid boundaries.
    let knots: Vec<_> = s
        .knots
        .iter()
        .zip(&s.multiplicities)
        .flat_map(|(&k, &n)| std::iter::repeat_n(k, n))
        .collect();
    let (lo, hi) = (knots[s.degree], knots[s.points.len()]);
    let curve = spline_curve(s.degree, knots, &s.points, s.weights.as_deref())
        .map_err(|_| "Invalid STEP spline")?;
    let evaluator = ExactCurve::read(&curve).map_err(|_| "Invalid STEP spline geometry")?;
    let (a, b) = if forward { (a, b) } else { (b, a) };
    let parameter = |p: P3, end| -> Result<f64> {
        if evaluator
            .point(end)
            .is_some_and(|q| <[f64; 3]>::from(q) == p)
        {
            return Ok(end);
        }
        closest_point(&curve, p, 1e-7)
            .ok()
            .flatten()
            .map(|q| q.parameter)
            .ok_or("Cannot locate spline endpoint")
    };
    let (start, end) = (parameter(a, lo)?, parameter(b, hi)?);
    let period = hi - lo;
    let width = if end > start {
        end - start
    } else {
        end - start + period
    };
    if !(period > 0. && width > 0. && width.is_finite()) {
        return Err("Invalid spline interval");
    }
    let samples = (s.points.len() * 8).clamp(64, 1024);
    let mut previous = a;
    for i in 1..samples {
        let t = start + width * i as f64 / samples as f64;
        let point = evaluator
            .point(if t > hi { t - period } else { t })
            .ok_or("Invalid spline point")?;
        let current = [point.x, point.y, point.z];
        line(previous, current)?;
        previous = current;
    }
    line(previous, b)
}

pub(super) fn read(ex: &Exchange) -> Result<Vec<Face>> {
    if ex.entities.values().any(|e| e.has("POLY_LOOP")) {
        return polygons(ex);
    }
    let mut reader = Reader::new(ex, Default::default());
    let mut controls_left = MAX_SEGMENTS;
    let mut segments: Vec<(P3, P3)> = Vec::new();
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut line = |a: P3, b: P3| -> Result<()> {
        if segments.len() >= MAX_SEGMENTS {
            return Err("STEP drawing too complex");
        }
        for p in [a, b] {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        segments.push((a, b));
        Ok(())
    };
    for edge in ex.entities.values().filter(|e| e.has("EDGE_CURVE")) {
        let p = edge.params();
        let vertex = |i: usize| {
            let id = p.get(i)?.as_ref_id()?;
            let point = ex.get(id)?.params().get(1)?.as_ref_id()?;
            reader.point(point).ok()
        };
        let (Some(a), Some(b)) = (vertex(1), vertex(2)) else {
            continue;
        };
        let Some(id) = p.get(3).and_then(Param::as_ref_id) else {
            continue;
        };
        let Ok(curve) = reader.curve(id) else {
            continue;
        };
        let mut geometry = curve.as_ref();
        while let Curve::SurfaceCurve { curve_3d, .. } = geometry {
            geometry = curve_3d.as_ref();
        }
        match geometry {
            Curve::Line { .. } => line(a, b)?,
            Curve::BSpline(s) => {
                controls_left = controls_left
                    .checked_sub(s.points.len())
                    .ok_or("Too many spline controls")?;
                let forward = p.get(4).and_then(Param::as_bool) != Some(false);
                spline(s, a, b, forward, &mut line)?;
            }
            Curve::Polyline(points) => {
                for pair in points.windows(2) {
                    line(pair[0], pair[1])?;
                }
            }
            Curve::Circle { position, radius }
            | Curve::Ellipse {
                position,
                semi_axis_1: radius,
                ..
            } => {
                let ry = match geometry {
                    Curve::Ellipse { semi_axis_2, .. } => *semi_axis_2,
                    _ => *radius,
                };
                if *radius <= 0.0 || ry <= 0.0 {
                    continue;
                }
                let angle = |v: P3| {
                    let dot = |dir: P3| {
                        (0..3)
                            .map(|k| (v[k] - position.origin[k]) * dir[k])
                            .sum::<f64>()
                    };
                    (dot(position.y()) / ry).atan2(dot(position.ref_direction) / radius)
                };
                let start = angle(a);
                let mut arc = angle(b) - start;
                if p.get(4).and_then(Param::as_bool) == Some(false) {
                    if arc >= 0.0 {
                        arc -= std::f64::consts::TAU;
                    }
                } else if arc <= 0.0 {
                    arc += std::f64::consts::TAU;
                }
                let n = (arc.abs() * 20.0).ceil().max(1.0) as usize;
                let mut prev = a;
                for i in 1..=n {
                    let t = start + arc * i as f64 / n as f64;
                    let next = if i == n {
                        b
                    } else {
                        position.at(radius * t.cos(), ry * t.sin(), 0.)
                    };
                    line(prev, next)?;
                    prev = next;
                }
            }
            _ => {}
        }
    }
    let thickness = (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f64::max) * 0.003;
    let eye = crate::camera().back();
    let mut out = Vec::with_capacity(2 * segments.len());
    for (a, b) in segments {
        let [x, y, z] = std::array::from_fn(|i| b[i] - a[i]);
        let offset = [
            eye.y * z - eye.z * y,
            eye.z * x - eye.x * z,
            eye.x * y - eye.y * x,
        ];
        let length = offset[0].hypot(offset[1]).hypot(offset[2]);
        if length <= 0.0 {
            continue;
        }
        let shift = |p: P3, sign: f64| {
            std::array::from_fn(|i| (p[i] + sign * offset[i] * thickness / length) as f32)
        };
        let (l, r, s, t) = (shift(a, -1.), shift(a, 1.), shift(b, -1.), shift(b, 1.));
        out.push(Face::from_vertices([l, r, s])?);
        out.push(Face::from_vertices([s, r, t])?);
    }
    if out.is_empty() {
        return Err("No displayable geometry in STEP");
    }
    Ok(out)
}
