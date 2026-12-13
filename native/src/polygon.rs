//! Shared indexed-mesh limits and winding-preserving triangulation.
use crate::mesh::{Face, MAX_FACES};

pub(super) const MAX_BYTES: usize = 64 * 1024 * 1024;
pub(super) const MAX_VERTICES: usize = 2_000_000;
pub(super) const MAX_CORNERS: usize = 4096;
const MAX_WORK: usize = 64_000_000;

type Point = [f32; 3];
type Flat = [f64; 2];

pub(super) struct Mesh {
    vertices: Vec<Point>,
    faces: Vec<Face>,
    // Reuse scratch between faces and cap the total work spent on complex polygons.
    ring: Vec<(usize, Flat)>,
    work: usize,
}

impl Mesh {
    pub(super) fn new() -> Self {
        Self {
            vertices: Vec::new(),
            faces: Vec::new(),
            ring: Vec::new(),
            work: MAX_WORK,
        }
    }

    pub(super) fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    pub(super) fn add_vertex(&mut self, vertex: Point) -> Result<(), &'static str> {
        if self.vertex_count() >= MAX_VERTICES || !vertex.iter().all(|v| v.is_finite()) {
            return Err("Invalid or excessive mesh vertices");
        }
        self.vertices
            .try_reserve(1)
            .map_err(|_| "Insufficient mesh memory")?;
        self.vertices.push(vertex);
        Ok(())
    }

    pub(super) fn add_polygon(&mut self, mut ids: &[usize]) -> Result<(), &'static str> {
        if ids.len() > 3 && ids.first() == ids.last() {
            ids = &ids[..ids.len() - 1];
        }
        let n = ids.len();
        if !(3..=MAX_CORNERS).contains(&n)
            || n - 2 > MAX_FACES - self.faces.len()
            || ids.iter().any(|&i| i >= self.vertex_count())
        {
            return Err("Invalid mesh face or triangle limit exceeded");
        }
        self.faces
            .try_reserve(n - 2)
            .map_err(|_| "Insufficient mesh memory")?;
        if let &[a, b, c] = ids {
            if a == b || b == c || c == a {
                return Err("Repeated triangle index");
            }
            return self.triangle([a, b, c]);
        }

        // Project onto the principal plane with largest signed area. Measure
        // relative to the first vertex to retain precision for offset objects.
        let origin = self.vertices[ids[0]].map(f64::from);
        let point = |id: usize| {
            let v = self.vertices[id];
            [
                f64::from(v[0]) - origin[0],
                f64::from(v[1]) - origin[1],
                f64::from(v[2]) - origin[2],
            ]
        };
        let mut area = [0.0_f64; 3];
        for pair in ids.windows(2) {
            let [x, y, z] = point(pair[0]);
            let [u, v, w] = point(pair[1]);
            area[0] += y * w - z * v;
            area[1] += z * u - x * w;
            area[2] += x * v - y * u;
        }
        let mut axis = 0;
        for i in [1, 2] {
            if area[i].abs() > area[axis].abs() {
                axis = i;
            }
        }
        if area[axis] == 0.0 {
            return Err("Zero-area polygon");
        }
        let winding = area[axis].signum();
        self.ring.clear();
        self.ring
            .try_reserve(n)
            .map_err(|_| "Insufficient polygon memory")?;
        for &id in ids {
            let p = point(id);
            self.ring.push((id, [p[(axis + 1) % 3], p[(axis + 2) % 3]]));
        }

        self.charge(n * (n - 3) / 2)?;
        for i in 0..n {
            let a = self.ring[i].1;
            let b = self.ring[(i + 1) % n].1;
            if a == b {
                return Err("Zero-length edge");
            }
            for j in i + 2..n {
                if i == 0 && j == n - 1 {
                    continue;
                }
                if intersects(a, b, self.ring[j].1, self.ring[(j + 1) % n].1) {
                    return Err("Self-intersecting polygon");
                }
            }
        }

        // Clip ears in source order. Points on the candidate diagonal also
        // block an ear, so a concave notch is never filled accidentally.
        let mut i = 0;
        let mut misses = 0;
        while self.ring.len() > 3 {
            let len = self.ring.len();
            self.charge(len)?;
            let previous = (i + len - 1) % len;
            let next = (i + 1) % len;
            let [(ia, a), (ib, b), (ic, c)] = [self.ring[previous], self.ring[i], self.ring[next]];
            let turn = orient(a, b, c) * winding;
            if turn == 0.0 && between(a, b, c) {
                self.ring.remove(i);
            } else if turn > 0.0
                && !self.ring.iter().enumerate().any(|(j, &(_, p))| {
                    j != previous
                        && j != i
                        && j != next
                        && orient(a, b, p) * winding >= 0.0
                        && orient(b, c, p) * winding >= 0.0
                        && orient(c, a, p) * winding >= 0.0
                })
            {
                self.triangle([ia, ib, ic])?;
                self.ring.remove(i);
            } else {
                misses += 1;
                if misses == len {
                    return Err("Could not triangulate polygon");
                }
                i = next;
                continue;
            }
            i %= self.ring.len();
            misses = 0;
        }
        let [a, b, c] = [self.ring[0], self.ring[1], self.ring[2]];
        if orient(a.1, b.1, c.1) * winding <= 0.0 {
            return Err("Invalid polygon winding");
        }
        self.triangle([a.0, b.0, c.0])
    }

    fn charge(&mut self, count: usize) -> Result<(), &'static str> {
        self.work = self
            .work
            .checked_sub(count)
            .ok_or("Polygon work limit exceeded")?;
        Ok(())
    }

    fn triangle(&mut self, ids: [usize; 3]) -> Result<(), &'static str> {
        self.faces
            .push(Face::from_vertices(ids.map(|i| self.vertices[i]))?);
        Ok(())
    }

    pub(super) fn finish(self) -> Result<Vec<Face>, &'static str> {
        if self.faces.is_empty() {
            Err("Mesh contains no faces")
        } else {
            Ok(self.faces)
        }
    }
}

fn orient(a: Flat, b: Flat, c: Flat) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn between(a: Flat, b: Flat, c: Flat) -> bool {
    (0..2).all(|i| a[i].min(c[i]) <= b[i] && b[i] <= a[i].max(c[i]))
}

fn intersects(a: Flat, b: Flat, c: Flat, d: Flat) -> bool {
    let (u, v) = (orient(a, b, c), orient(a, b, d));
    let (s, t) = (orient(c, d, a), orient(c, d, b));
    (u * v < 0. && s * t < 0.)
        || (u == 0. && between(a, c, b))
        || (v == 0. && between(a, d, b))
        || (s == 0. && between(c, a, d))
        || (t == 0. && between(c, b, d))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concave_notch_in_vertical_plane_preserves_area_and_winding() {
        for reverse in [false, true] {
            let mut mesh = Mesh::new();
            for [y, z] in [
                [0., 0.],
                [3., 0.],
                [3., 3.],
                [2., 3.],
                [2., 1.],
                [1., 1.],
                [1., 3.],
                [0., 3.],
            ] {
                mesh.add_vertex([10., y, z]).unwrap();
            }
            let mut ids = [0, 1, 2, 3, 4, 5, 6, 7, 0];
            if reverse {
                ids.reverse();
            }
            mesh.add_polygon(&ids).unwrap();
            let faces = mesh.finish().unwrap();
            assert_eq!(faces.len(), 6);
            let mut area = 0.0;
            for face in faces {
                assert_eq!(face.normal[0], if reverse { -1.0 } else { 1.0 });
                let [a, b, c] = face.vertices.map(|[_, y, z]| [f64::from(y), f64::from(z)]);
                area += orient(a, b, c).abs() / 2.;
            }
            assert_eq!(area, 7.0);
        }
    }

    #[test]
    fn invalid_polygons_and_exhausted_budget_are_rejected() {
        let mut mesh = Mesh::new();
        for [x, y] in [[0., 0.], [3., 0.], [3., 2.], [0., 1.]] {
            mesh.add_vertex([x, y, 0.]).unwrap();
        }
        for face in [&[0, 2, 1, 3][..], &[0, 2, 4], &[0, 0, 1], &[1, 2]] {
            assert!(mesh.add_polygon(face).is_err());
        }
        mesh.work = 0;
        assert!(mesh.add_polygon(&[0, 1, 2, 3]).is_err());
    }
}
