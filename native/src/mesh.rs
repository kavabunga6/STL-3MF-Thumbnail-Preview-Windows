//! Shared geometry and size-independent preparation for thumbnail rendering.
use crate::camera;

#[cfg(not(feature = "reference"))]
pub(crate) const MAX_FACES: usize = 2_000_000;
// The full benchmark viewport duplicates positions and normals on upload.
#[cfg(feature = "reference")]
pub(crate) const MAX_FACES: usize = 800_000;
#[cfg(any(windows, not(feature = "reference")))]
pub(crate) const MAX_MODEL_BYTES: usize = 12 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub vertices: [[f32; 3]; 3],
    pub normal: [f32; 3],
}

impl Face {
    pub(crate) fn from_vertices(vertices: [[f32; 3]; 3]) -> Result<Self, &'static str> {
        if !vertices.iter().flatten().all(|v| v.is_finite()) {
            return Err("Non-finite mesh vertex");
        }
        Ok(Self {
            vertices,
            normal: face_normal(vertices, [0.0; 3]),
        })
    }
}

pub(crate) fn face_normal([a, b, c]: [[f32; 3]; 3], normal: [f32; 3]) -> [f32; 3] {
    // Evaluate in f64 so even very small and very large f32 coordinates
    // survive the cross product and normalization.
    fn unit([x, y, z]: [f64; 3]) -> Option<[f32; 3]> {
        let length2 = x * x + y * y + z * z;
        if !length2.is_finite() || length2 == 0.0 {
            return None;
        }
        let scale = length2.sqrt().recip();
        Some([(x * scale) as f32, (y * scale) as f32, (z * scale) as f32])
    }

    if let Some(n) = unit(normal.map(f64::from)) {
        return n;
    }
    let edge = |v: [f32; 3]| std::array::from_fn(|i| f64::from(v[i]) - f64::from(a[i]));
    let [x, y, z] = edge(b);
    let [u, v, w] = edge(c);
    unit([y * w - z * v, z * u - x * w, x * v - y * u]).unwrap_or([0.0, 0.0, 1.0])
}

// Both the resident and the streaming paths use this exact projection.
// A common origin keeps offsets small for parts exported in assembly space.
#[derive(Clone, Copy)]
pub(crate) struct Projection {
    origin: [f64; 3],
    axes: (cad_values::Vec3, cad_values::Vec3, cad_values::Vec3),
}

impl Projection {
    pub fn new(origin: [f32; 3]) -> Self {
        Self {
            origin: origin.map(f64::from),
            axes: camera().basis(),
        }
    }

    #[inline]
    pub fn point(&self, p: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = std::array::from_fn(|i| f64::from(p[i]) - self.origin[i]);
        let dot = |axis: cad_values::Vec3| (axis.x * x + axis.y * y + axis.z * z) as f32;
        let (right, up, back) = self.axes;
        [dot(right), -dot(up), dot(back)]
    }
}

pub(crate) struct Prepared {
    pub faces: Vec<Face>,
    #[cfg(not(feature = "reference"))]
    pub lo: [f32; 3],
    #[cfg(not(feature = "reference"))]
    pub hi: [f32; 3],
}
impl Prepared {
    pub fn new(faces: Vec<Face>) -> Result<Self, &'static str> {
        if faces.is_empty() {
            return Err("Missing geometry");
        }
        #[cfg(feature = "reference")]
        return Ok(Self { faces });
        #[cfg(not(feature = "reference"))]
        {
            let mut faces = faces;
            let projection = Projection::new(faces[0].vertices[0]);
            let project = |part: &mut [Face]| {
                let mut lo = [f32::INFINITY; 3];
                let mut hi = [f32::NEG_INFINITY; 3];
                for face in part {
                    for p in &mut face.vertices {
                        *p = projection.point(*p);
                        for i in 0..3 {
                            lo[i] = lo[i].min(p[i]);
                            hi[i] = hi[i].max(p[i]);
                        }
                    }
                }
                (lo, hi)
            };
            let (lo, hi) = if faces.len() < 100_000 {
                project(&mut faces)
            } else {
                let middle = faces.len() / 2;
                let (left, right) = faces.split_at_mut(middle);
                std::thread::scope(|scope| {
                    let worker = std::thread::Builder::new()
                        .spawn_scoped(scope, || project(left))
                        .map_err(|_| "Cannot start projection worker")?;
                    let (lo, hi) = project(right);
                    let (other_lo, other_hi) = worker.join().map_err(|_| "Projection failed")?;
                    Ok::<_, &'static str>((
                        std::array::from_fn(|i| lo[i].min(other_lo[i])),
                        std::array::from_fn(|i| hi[i].max(other_hi[i])),
                    ))
                })?
            };
            Ok(Self { faces, lo, hi })
        }
    }

    pub fn render(&self, size: usize) -> Result<Vec<u8>, &'static str> {
        #[cfg(feature = "reference")]
        return crate::reference::render(&self.faces, camera(), size);
        #[cfg(not(feature = "reference"))]
        crate::raster::render(self, camera().back(), size)
    }
}
