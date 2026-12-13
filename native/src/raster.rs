//! Orthographic triangles for small opaque thumbnails. No indexed scene, sorting,
//! or per-triangle driver calls. Both sides are visible even on open STL meshes.
use crate::{BACKGROUND, MATERIAL, Vec3, mesh::Prepared, vector};
use solidcraft_viewport::shade;

pub(crate) mod large;

#[derive(Clone, Copy)]
struct View {
    size: usize,
    width: usize,
    scale: f32,
    dx: f32,
    dy: f32,
}
impl View {
    fn new(lo: [f32; 3], hi: [f32; 3], size: usize) -> Result<Self, &'static str> {
        let extent = (hi[0] - lo[0]).max(hi[1] - lo[1]);
        let width = if size <= 512 { 2 * size } else { size };
        let scale = 0.88 * width as f32 / extent;
        if !(scale > 0.0 && scale.is_finite() && (hi[2] - lo[2]).is_finite()) {
            return Err("Invalid projected bounds");
        }
        let offset = |i: usize| (width as f32 - 1.0) * 0.5 - (lo[i] + hi[i]) * 0.5 * scale;
        let (dx, dy) = (offset(0), offset(1));
        Ok(Self {
            size,
            width,
            scale,
            dx,
            dy,
        })
    }
    fn budget(self) -> usize {
        24_000_000 + 32 * self.width * self.width
    }
    fn buffer(self) -> Buffer {
        let len = self.width * self.width;
        Buffer {
            width: self.width,
            depth: vec![f32::NEG_INFINITY; len],
            pixels: vec![0; len],
            budget: self.budget(),
        }
    }
    #[inline]
    fn screen(&self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        [x * self.scale + self.dx, y * self.scale + self.dy, z]
    }
    fn finish(self, buffer: Buffer) -> Result<Vec<u8>, &'static str> {
        if self.width == self.size {
            buffer.resolve::<1>(self.size, self.scale)
        } else {
            buffer.resolve::<2>(self.size, self.scale)
        }
    }
}

#[inline]
fn color(normal: [f32; 3], back: Vec3) -> u32 {
    let [r, g, b] = shade(vector(normal), back, MATERIAL.f());
    pack([b, g, r].map(|x| (255.0 * x + 0.5) as u32))
}

pub(super) fn render(model: &Prepared, back: Vec3, size: usize) -> Result<Vec<u8>, &'static str> {
    let view = View::new(model.lo, model.hi, size)?;
    let paint = |faces: &[crate::Face]| -> Result<Buffer, &'static str> {
        let mut buffer = view.buffer();
        for face in faces {
            let v = face.vertices.map(|p| view.screen(p));
            buffer.draw(v, || color(face.normal, back))?;
        }
        Ok(buffer)
    };
    // A second depth buffer pays for itself on dense meshes only. Split
    // contiguous ranges, preserving input order for equal-depth fragments.
    let buffer = if model.faces.len() >= 128_000 {
        let (first, last) = model.faces.split_at(model.faces.len() / 2);
        std::thread::scope(|scope| {
            let worker = std::thread::Builder::new()
                .spawn_scoped(scope, || paint(first))
                .map_err(|_| "Cannot start render worker")?;
            let later = paint(last)?;
            let mut earlier = worker.join().map_err(|_| "Render worker failed")??;
            earlier.combine(later, view.budget())?;
            Ok::<_, &'static str>(earlier)
        })?
    } else {
        paint(&model.faces)?
    };
    view.finish(buffer)
}

// Three 10-bit lanes fit in one word. The two spare bits in each lane
// allow four samples to be summed without carrying into another channel.
const LANES: u32 = 255 | (255 << 10) | (255 << 20);
fn pack([b, g, r]: [u32; 3]) -> u32 {
    b | (g << 10) | (r << 20)
}

fn bgra(c: u32) -> [u8; 4] {
    [c as u8, (c >> 10) as u8, (c >> 20) as u8, 255]
}

// Restrict long, narrow triangles to a scanline span. Keep the same
// barycentric tests at both ends, including samples exactly on an edge.
struct Span {
    top: [f32; 3],
    mid: [f32; 3],
    long: f32,
    upper: f32,
    lower: f32,
}

impl Span {
    fn new(mut a: [f32; 3], mut b: [f32; 3], mut c: [f32; 3]) -> Self {
        if a[1] > b[1] {
            std::mem::swap(&mut a, &mut b);
        }
        if b[1] > c[1] {
            std::mem::swap(&mut b, &mut c);
        }
        if a[1] > b[1] {
            std::mem::swap(&mut a, &mut b);
        }
        let slope = |p: [f32; 3], q: [f32; 3]| {
            if p[1] == q[1] {
                0.0
            } else {
                (q[0] - p[0]) / (q[1] - p[1])
            }
        };
        Self {
            top: a,
            mid: b,
            long: slope(a, c),
            upper: slope(a, b),
            lower: slope(b, c),
        }
    }

    fn bounds(&self, y: f32, x0: usize, x1: usize) -> (usize, usize) {
        let x = self.top[0] + (y - self.top[1]) * self.long;
        let other = if y < self.mid[1] {
            self.top[0] + (y - self.top[1]) * self.upper
        } else {
            self.mid[0] + (y - self.mid[1]) * self.lower
        };
        // Include one extra pixel at either end for floating-point roundoff.
        (
            x0.max((x.min(other) - 1.) as usize),
            x1.min((x.max(other) + 1.) as usize),
        )
    }
}

struct Buffer {
    width: usize,
    depth: Vec<f32>,
    pixels: Vec<u32>,
    budget: usize,
}

impl Buffer {
    fn combine(&mut self, other: Self, budget: usize) -> Result<(), &'static str> {
        self.budget = self
            .budget
            .checked_sub(budget - other.budget)
            .ok_or("Raster work limit exceeded")?;
        for ((z, pixel), (z2, pixel2)) in self
            .depth
            .iter_mut()
            .zip(&mut self.pixels)
            .zip(other.depth.iter().zip(&other.pixels))
        {
            let closer = *z2 > *z;
            *z = if closer { *z2 } else { *z };
            *pixel = if closer { *pixel2 } else { *pixel };
        }
        Ok(())
    }

    fn draw(
        &mut self,
        [a, b, c]: [[f32; 3]; 3],
        shade_face: impl Fn() -> u32,
    ) -> Result<(), &'static str> {
        let bounds = |i: usize| {
            // Screen coordinates are nonnegative and at most 1024. Use the
            // integer pixel grid directly, avoiding four ceil/floor calls.
            let min = a[i].min(b[i]).min(c[i]);
            let floor = min as u16;
            let low = usize::from(floor) + usize::from(min > f32::from(floor));
            let high = usize::from(a[i].max(b[i]).max(c[i]) as u16).min(self.width - 1);
            (low, high)
        };
        let (x0, x1) = bounds(0);
        let (y0, y1) = bounds(1);
        if x1 < x0 || y1 < y0 {
            return Ok(());
        }
        let (bx, by) = (b[0] - a[0], b[1] - a[1]);
        let (cx, cy) = (c[0] - a[0], c[1] - a[1]);
        let area = bx * cy - by * cx;
        if area.abs() < 1e-10 {
            return Ok(());
        }
        let inverse = area.recip();
        let span = (x1 - x0 >= 16 && y1 - y0 >= 2).then(|| Span::new(a, b, c));
        let mut color = 0;
        for y in y0..=y1 {
            let (x0, x1) = span
                .as_ref()
                .map_or((x0, x1), |s| s.bounds(y as f32, x0, x1));
            self.budget = self
                .budget
                .checked_sub((x1 + 1).saturating_sub(x0).max(1))
                .ok_or("Raster work limit exceeded")?;
            let dy = y as f32 - a[1];
            let row = y * self.width;
            let fragment = |x: i32| {
                let dx = x as f32 - a[0];
                let u = (dx * cy - dy * cx) * inverse;
                let v = (dy * bx - dx * by) * inverse;
                let z = a[2] + u * (b[2] - a[2]) + v * (c[2] - a[2]);
                if (u >= -1e-6) & (v >= -1e-6) & (u + v <= 1.000001) {
                    z
                } else {
                    f32::NEG_INFINITY
                }
            };
            // Long spans: disjoint slices let LLVM combine neighbouring
            // depth tests and pixel updates into vector operations.
            if x1.saturating_sub(x0) >= 8 {
                if color == 0 {
                    color = shade_face();
                }
                let span = row + x0..row + x1 + 1;
                let depth = &mut self.depth[span.clone()];
                let pixels = &mut self.pixels[span];
                for i in 0..depth.len() {
                    let z = fragment(x0 as i32 + i as i32);
                    let closer = z > depth[i];
                    depth[i] = if closer { z } else { depth[i] };
                    pixels[i] = if closer { color } else { pixels[i] };
                }
                continue;
            }
            for x in x0..x1 + 1 {
                let z = fragment(x as i32);
                let idx = row + x;
                if z > self.depth[idx] {
                    self.depth[idx] = z;
                    // Shaded material is never black. Compute once, and only
                    // for a face that actually writes at least one sample.
                    if color == 0 {
                        color = shade_face();
                    }
                    self.pixels[idx] = color;
                }
            }
        }
        Ok(())
    }

    #[inline]
    fn sample(&self, idx: usize, bg: u32, edge_depth: f32) -> u32 {
        let z = self.depth[idx];
        if !z.is_finite() {
            return bg;
        }
        let color = self.pixels[idx];
        // A 6% framing margin leaves at least one clear sample on each side.
        // Fall back to the unshaded pixel on the outer rows for extreme inputs.
        if idx >= self.width
            && idx < self.depth.len() - self.width
            && ((z - self.depth[idx - 1] > edge_depth)
                | (z - self.depth[idx + 1] > edge_depth)
                | (z - self.depth[idx - self.width] > edge_depth)
                | (z - self.depth[idx + self.width] > edge_depth))
        {
            ((color * 3) >> 2) & LANES
        } else {
            color
        }
    }

    fn resolve<const SS: usize>(self, size: usize, scale: f32) -> Result<Vec<u8>, &'static str> {
        let mut out = vec![0; size * size * 4];
        let mut visible = false;
        let edge_depth = 5.0 / scale;
        let top = BACKGROUND.0.f();
        let bottom = BACKGROUND.1.f();
        for (y, row) in out.chunks_exact_mut(size * 4).enumerate() {
            let t = y as f64 / (size - 1) as f64;
            let bg = pack(std::array::from_fn(|i| {
                (255.0 * (top[2 - i] * (1.0 - t) + bottom[2 - i] * t) + 0.5) as u32
            }));
            let sample = |i| self.sample(i, bg, edge_depth);
            for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let idx = (y * self.width + x) * SS;
                let color = if SS == 1 {
                    sample(idx)
                } else {
                    let below = idx + self.width;
                    (sample(idx) + sample(idx + 1) + sample(below) + sample(below + 1)) >> 2 & LANES
                };
                // The blue material cannot match the pale gradient.
                visible |= color != bg;
                *pixel = bgra(color);
            }
        }
        if !visible {
            return Err("No visible triangles");
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank(width: usize, budget: usize) -> Buffer {
        Buffer {
            width,
            depth: vec![f32::NEG_INFINITY; width * width],
            pixels: vec![0; width * width],
            budget,
        }
    }

    #[test]
    fn parallel_depth_merge_preserves_draw_order_and_budget() {
        let a = [[0., 0., 1.], [40., 0., 1.], [0., 40., 1.]];
        let b = [[0., 0., 1.], [40., 0., 3.], [0., 40., 1.]];
        let mut serial = blank(41, 4096);
        let mut first = blank(41, 4096);
        let mut last = blank(41, 4096);
        serial.draw(a, || 1).unwrap();
        serial.draw(b, || 2).unwrap();
        first.draw(a, || 1).unwrap();
        last.draw(b, || 2).unwrap();
        first.combine(last, 4096).unwrap();
        assert_eq!(first.pixels[0], 1);
        assert_eq!(first.pixels[1], 2);
        assert_eq!(first.pixels, serial.pixels);
        assert_eq!(first.depth, serial.depth);
        assert_eq!(first.budget, serial.budget);
        assert!(first.combine(blank(41, 0), 4096).is_err());
    }

    #[test]
    fn scanline_spans_match_full_barycentric_coverage() {
        // Include exactly horizontal edges and tie pixels on shared edges.
        const W: usize = 64;
        let mut seed = 41_u32;
        let mut coord = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 16) % (4 * (W as u32 - 1))) as f32 / 4.
        };
        for i in 0..512 {
            let a = [coord(), coord(), 0.];
            let b = [coord(), if i % 7 == 0 { a[1] } else { coord() }, 0.];
            let c = [coord(), if i % 11 == 0 { b[1] } else { coord() }, 0.];
            let mut buffer = blank(W, W * W);
            buffer.draw([a, b, c], || 42).unwrap();
            let (bx, by, cx, cy) = (b[0] - a[0], b[1] - a[1], c[0] - a[0], c[1] - a[1]);
            let area = bx * cy - by * cx;
            if area == 0. {
                continue;
            }
            for y in 0..W {
                for x in 0..W {
                    let (dx, dy) = (x as f32 - a[0], y as f32 - a[1]);
                    let u = (dx * cy - dy * cx) * area.recip();
                    let v = (dy * bx - dx * by) * area.recip();
                    assert_eq!(
                        buffer.pixels[y * W + x] == 42,
                        u >= -1e-6 && v >= -1e-6 && u + v <= 1.000001,
                        "pixel {x},{y} for {a:?}, {b:?}, {c:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn intersecting_triangles_are_order_and_winding_independent() {
        let triangle = [[0., 0., 1.], [7., 0., -1.], [0., 7., 1.]];
        let flat = triangle.map(|[x, y, _]| [x, y, 0.]);
        let mut b = blank(8, 256);
        b.draw(triangle, || 1).unwrap();
        b.draw(flat, || 2).unwrap();
        assert_eq!(b.pixels[9], 1);
        assert_eq!(b.pixels[13], 2);
        let first = b.pixels.clone();
        b.depth.fill(f32::NEG_INFINITY);
        b.pixels.fill(0);
        b.draw(flat, || 2).unwrap();
        b.draw([triangle[0], triangle[2], triangle[1]], || 1)
            .unwrap();
        assert_eq!(first, b.pixels);
        assert!(b.draw(flat, || 0).is_err());
    }
}
