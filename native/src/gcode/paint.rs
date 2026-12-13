//! Round filament strokes in a shared depth buffer. Clip each scan line
//! before rasterization, even for near-vertical, tiny or overlapping paths.
use super::{Line, Point, Toolpath};
use crate::background;

impl Toolpath {
    pub(crate) fn render(&self, size: usize) -> Vec<u8> {
        let samples = if size <= 512 { 2 } else { 1 };
        let width = size * samples;
        let extent = (self.hi[0] - self.lo[0]).max(self.hi[1] - self.lo[1]);
        let scale = 0.88 * width as f32 / extent;
        let mid = width as f32 * 0.5 - 0.5;
        let shift: Point = std::array::from_fn(|i| (self.lo[i] + self.hi[i]) * 0.5);
        let project = |p: Point| {
            [
                (p[0] - shift[0]) * scale + mid,
                (p[1] - shift[1]) * scale + mid,
                (p[2] - shift[2]) * scale,
            ]
        };
        // Clamp AFTER scaling. A 0.1 mm part must not produce a brush with
        // millions of offsets. Leave padding even at the smallest icon size.
        let radius = (scale * 0.215).clamp(
            0.75 * samples as f32,
            (width as f32 * 0.035).min(12. * samples as f32),
        );
        let mut depth = vec![f32::NEG_INFINITY; width * width];
        let mut rows = vec![width..0; width];

        // Bound both row traversal and samples for massive overlapping fills.
        // Use the entire sequence to select representative strokes.
        let span = 2. * radius + 3.;
        let cost = |[a, b]: &Line| -> usize {
            let length = ((a[0] - b[0]).abs() + (a[1] - b[1]).abs()) * scale;
            (span * (span + length)).ceil() as usize
        };
        let estimated: usize = self.lines.iter().map(cost).sum();
        let budget = 12_000_000 + 32 * width * width;
        let step = estimated.div_ceil(budget).max(1);
        let draw = |depth: &mut [f32], rows: &mut [std::ops::Range<usize>], y0: usize| {
            let mut spent = 0;
            // Top layers generally occlude earlier ones. Max-depth is order independent.
            for (index, group) in self.lines.chunks(step).enumerate().rev() {
                let slot = if group.len() == 1 {
                    0
                } else {
                    // Don't sample the identical wall on every repeated layer.
                    (index.wrapping_mul(2654435761) >> 12) % group.len()
                };
                let line = &group[slot];
                if estimated > budget {
                    let work = cost(line);
                    if spent + work > budget {
                        continue;
                    }
                    spent += work;
                }
                stroke(depth, rows, width, y0, line.map(project), radius);
            }
        };
        // At most one extra renderer thread per host, and no wait if
        // another Shell request already owns it. Disjoint rows share no locks.
        static WORKER: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let parallel = if estimated >= 1_500_000
            && let Ok(_slot) = WORKER.try_lock()
        {
            let split = width / 2;
            let (top, bottom) = depth.split_at_mut(split * width);
            let (upper, lower) = rows.split_at_mut(split);
            std::thread::scope(|scope| {
                let Ok(worker) =
                    std::thread::Builder::new().spawn_scoped(scope, || draw(top, upper, 0))
                else {
                    return false;
                };
                draw(bottom, lower, split);
                worker.join().is_ok()
            })
        } else {
            false
        };
        if !parallel {
            draw(&mut depth, &mut rows, 0);
        }
        if samples == 2 {
            shade::<2>(&depth, &rows, size)
        } else {
            shade::<1>(&depth, &rows, size)
        }
    }
}

fn stroke(
    depth: &mut [f32],
    rows: &mut [std::ops::Range<usize>],
    width: usize,
    y0: usize,
    [[x, y, z], [ex, ey, ez]]: Line,
    r: f32,
) {
    let (dx, dy, dz) = (ex - x, ey - y, ez - z);
    let len2 = dx * dx + dy * dy;
    let inv = if len2 > 1e-10 { len2.recip() } else { 0. };
    let (tx, ty) = (dx * inv, dy * inv);
    let r2 = r * r;
    let start = ((y.min(ey) - r).ceil() as usize).saturating_sub(y0);
    let end = ((y.max(ey) + r).floor() as usize + 1).saturating_sub(y0);
    if end == 0 || start >= rows.len() {
        return;
    }
    let front = z.max(ez) + r;
    for (row, bounds) in rows.iter_mut().enumerate().take(end).skip(start) {
        let py = (row + y0) as f32 - y;
        // Intersect the centreline with the strip [row-r,row+r]; add only
        // the brush radius horizontally. Diagonals stay linear in length.
        let (a, b) = if dy.abs() > 1e-5 {
            (
                x + dx * ((py - r) / dy).clamp(0., 1.),
                x + dx * ((py + r) / dy).clamp(0., 1.),
            )
        } else {
            (x, ex)
        };
        let left = (a.min(b) - r).ceil() as usize;
        let right = ((a.max(b) + r).floor() as usize + 1).min(width);
        bounds.start = bounds.start.min(left);
        bounds.end = bounds.end.max(right);
        let offset = row * width;
        for (i, pixel) in depth[offset + left..offset + right].iter_mut().enumerate() {
            if *pixel > front {
                continue;
            }
            let px = (i + left) as f32 - x;
            let t = if inv == 0. {
                f32::from(dz > 0.)
            } else {
                (px * tx + py * ty).clamp(0., 1.)
            };
            let (u, v) = (px - dx * t, py - dy * t);
            let d = r2 - u * u - v * v;
            if d >= 0. {
                *pixel = pixel.max(z + t * dz + d.sqrt());
            }
        }
    }
}

fn shade<const SAMPLES: usize>(
    depth: &[f32],
    rows: &[std::ops::Range<usize>],
    size: usize,
) -> Vec<u8> {
    let width = size * SAMPLES;
    let mut image = vec![0u8; size * size * 4];
    for (y, row) in image.chunks_exact_mut(size * 4).enumerate() {
        let bg = background(y, size);
        let [b, g, r, _] = bg;
        let row = row.as_chunks_mut::<4>().0;
        // A thin part may touch only a few pixels in a row. Skip all
        // lighting and supersampling outside the affected horizontal span.
        let mut first = size;
        let mut last = 0;
        for span in &rows[y * SAMPLES..(y + 1) * SAMPLES] {
            first = first.min(span.start / SAMPLES);
            last = last.max(span.end.div_ceil(SAMPLES));
        }
        if first >= last {
            row.fill(bg);
            continue;
        }
        row[..first].fill(bg);
        row[last..].fill(bg);
        for (x, pixel) in row.iter_mut().enumerate().take(last).skip(first) {
            let mut color = [0u32; 3];
            for dy in 0..SAMPLES {
                for dx in 0..SAMPLES {
                    let i = (y * SAMPLES + dy) * width + x * SAMPLES + dx;
                    let z = depth[i];
                    let sample = if z.is_finite() {
                        // Padding guaranteed by the fit and brush clamp.
                        // Estimate a normal from visible neighbours. Bound
                        // discontinuities at the silhouette and hidden walls.
                        let slope = |j: usize| (depth[j] - z).clamp(-2., 2.);
                        let nx = 0.5 * (slope(i - 1) - slope(i + 1));
                        let ny = 0.5 * (slope(i - width) - slope(i + width));
                        let dot = (0.67 - nx * 0.46 - ny * 0.58) / (1. + nx * nx + ny * ny).sqrt();
                        let light = (0.59 + 0.58 * dot).clamp(0.32, 1.15);
                        [
                            (219. * light) as u8,
                            (156. * light) as u8,
                            (44. * light) as u8,
                        ]
                    } else {
                        [b, g, r]
                    };
                    for c in 0..3 {
                        color[c] += u32::from(sample[c]);
                    }
                }
            }
            let n = (SAMPLES * SAMPLES) as u32;
            for c in 0..3 {
                pixel[c] = ((color[c] + n / 2) / n) as u8;
            }
            pixel[3] = 255;
        }
    }
    image
}
