//! Fit only the missing parametric boundaries of trimmed STEP surfaces.
use solidcore_ops::{
    eval_curve::ExactCurve,
    eval_surface::ExactSurface,
    pcurve::{TrimFace, Trims},
};
use solidcore_record::brep::Curve2;

#[derive(Default)]
pub(super) struct ProjectTrims {
    fitted: std::cell::Cell<usize>,
    reduced: std::cell::Cell<bool>,
    full: bool,
}

impl ProjectTrims {
    pub(super) fn reduced(&self) -> bool {
        self.reduced.get()
    }
    pub(super) fn full() -> Self {
        Self {
            full: true,
            ..Self::default()
        }
    }
}

impl Trims for ProjectTrims {
    fn trims(&self, face: &TrimFace<'_>) -> std::result::Result<Vec<Vec<Curve2>>, String> {
        let surface =
            ExactSurface::new(face.nurbs.unwrap_or(face.surface)).map_err(|e| e.to_string())?;
        let mut contours = Vec::with_capacity(face.loops.len());
        for contour in &face.loops {
            let mut curves = Vec::with_capacity(contour.len());
            for usage in contour {
                if let Some(given) = &usage.pcurve {
                    curves.push(given.clone());
                    continue;
                }
                let edge = face
                    .edges
                    .get(usage.edge as usize)
                    .ok_or("Unknown trim edge")?;
                if self.fitted.get() >= 1024 {
                    return Err("Too many missing STEP trims".into());
                }
                self.fitted.set(self.fitted.get() + 1);
                let curve = ExactCurve::read(edge.nurbs.unwrap_or(edge.curve))
                    .map_err(|e| e.to_string())?;
                // Some exports round the 3D curve and the surface independently.
                // Permit a 20 µm gap for display, or four times the model tolerance.
                // SolidCore still performs its topology checks on the returned trims.
                let tolerance = (4.0 * face.tolerance.max(edge.tolerance)).max(0.02);
                curves.push(self.fit_curve(&surface, &curve, edge.interval, tolerance)?);
            }
            contours.push(curves);
        }
        Ok(contours)
    }
}

impl ProjectTrims {
    fn fit_curve(
        &self,
        s: &ExactSurface,
        c: &ExactCurve,
        [a, b]: [f64; 2],
        tolerance: f64,
    ) -> std::result::Result<Curve2, String> {
        // Walk in the edge's own parameter direction. Seeding the next
        // projection from the previous point keeps it on the same UV branch.
        const N: usize = 128;
        let mut uv = Vec::with_capacity(N + 1);
        let at = |i: usize| {
            if i == N {
                b
            } else {
                a + (b - a) * i as f64 / N as f64
            }
        };
        for i in 0..=N {
            let p = c.point(at(i)).ok_or("Bad trim point")?;
            let q = s
                .project(p, uv.last().copied(), tolerance)
                .ok_or("Trim projection failed")?;
            uv.push(q);
        }
        // A dense knot vector is expensive for SolidCore to verify. Keep the
        // original projection samples, then try shorter Hermite fits. At each
        // omitted sample compare the two points in 3D, not in UV units.
        if !self.full {
            for stride in [4, 2] {
                let fit = hermite(&uv, stride, at);
                if agrees(s, &uv, stride, &fit) {
                    self.reduced.set(true);
                    return Ok(fit);
                }
            }
        }
        Ok(hermite(&uv, 1, at))
    }
}

fn agrees(surface: &ExactSurface, uv: &[[f64; 2]], stride: usize, fit: &Curve2) -> bool {
    let Curve2::Spline { points, .. } = fit else {
        return false;
    };
    for (i, segment) in uv.windows(stride + 1).step_by(stride).enumerate() {
        let control = &points[3 * i..3 * i + 4];
        let (Some(a), Some(b)) = (surface.point(segment[0]), surface.point(segment[stride])) else {
            return false;
        };
        let chord = b - a;
        // At most a micrometre, and under 1/256 of the local chord for
        // small parts. The dense fit remains available if a check fails.
        let length2 = chord.x * chord.x + chord.y * chord.y + chord.z * chord.z;
        let error2 = (length2 / 65536.).clamp(1e-12, 1e-6);
        for (j, &exact) in segment.iter().enumerate().take(stride).skip(1) {
            let t = j as f64 / stride as f64;
            let v = 1. - t;
            let approx = std::array::from_fn(|k| {
                v * v * v * control[0][k]
                    + 3. * v * v * t * control[1][k]
                    + 3. * v * t * t * control[2][k]
                    + t * t * t * control[3][k]
            });
            let (Some(p), Some(q)) = (surface.point(exact), surface.point(approx)) else {
                return false;
            };
            let delta = p - q;
            let distance2 = delta.x * delta.x + delta.y * delta.y + delta.z * delta.z;
            if !distance2.is_finite() || distance2 > error2 {
                return false;
            }
        }
    }
    true
}

fn hermite(uv: &[[f64; 2]], stride: usize, at: impl Fn(usize) -> f64) -> Curve2 {
    // Cubic Hermite segments with finite-difference tangents. Use three
    // copies of each interior knot and clamp both ends to the input interval.
    let last = uv.len() - 1;
    let slope = |i: usize, axis: usize| {
        let left = i.saturating_sub(stride);
        let right = (i + stride).min(last);
        (uv[right][axis] - uv[left][axis]) * stride as f64 / (right - left) as f64
    };
    let mut points = Vec::with_capacity(3 * last / stride + 1);
    points.push(uv[0]);
    let mut knots = vec![at(0); 4];
    for i in (0..last).step_by(stride) {
        let j = i + stride;
        points.push(std::array::from_fn(|k| uv[i][k] + slope(i, k) / 3.));
        points.push(std::array::from_fn(|k| uv[j][k] - slope(j, k) / 3.));
        points.push(uv[j]);
        knots.extend([at(j); 3]);
    }
    knots.push(at(last));
    Curve2::Spline { points, knots }
}
