use super::{Position, Result};
use crate::gcode::Line;

// 24 MiB resident geometry. A deterministic reservoir avoids dropping the
// same side of each layer when the number of segments repeats periodically.
const RESIDENT: usize = 1 << 20;
const LEADING: usize = 256;
const MAX_EXPANDED: usize = 32_000_000;

#[derive(Default)]
pub(super) struct Trace {
    lines: Vec<Line>,
    count: usize,
    model: Option<usize>,
}

impl Trace {
    pub(super) fn start_model(&mut self) {
        self.model.get_or_insert(self.lines.len());
    }

    pub(super) fn push(&mut self, from: Position, to: Position) -> Result<()> {
        let line = [from, to].map(|p| p.map(|x| x as f32));
        if line[0][..2] == line[1][..2] {
            return Ok(());
        }
        self.count += 1;
        if self.count > MAX_EXPANDED {
            return Err("Excessive G-code arc expansion");
        }
        if self.count <= RESIDENT {
            self.lines
                .try_reserve(1)
                .map_err(|_| "Insufficient memory for toolpath")?;
            self.lines.push(line);
        } else {
            // SplitMix64, fixed seed. The source order isn't needed by the depth buffer.
            let mut h = (self.count as u64).wrapping_add(0x9e3779b97f4a7c15);
            h = (h ^ (h >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            h = (h ^ (h >> 27)).wrapping_mul(0x94d049bb133111eb);
            // The priming stroke needs its original adjacency for filtering.
            let slot = (h ^ (h >> 31)) % (self.count - LEADING) as u64;
            if let Some(sample) = self.lines.get_mut(LEADING + slot as usize) {
                *sample = line;
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Vec<Line> {
        let discard = purge_prefix(&self.lines, self.model.unwrap_or(self.count));
        self.lines.drain(..discard);
        self.lines
    }
}

// Without feature comments, consider only a narrow, open priming stroke
// before the first part. Include adjacent passes and their short connectors.
// Test separation with endpoints of the WHOLE stroke, never segment midpoints.
fn purge_prefix(lines: &[Line], unlabelled: usize) -> usize {
    if lines.len() < 5 || unlabelled == 0 {
        return 0;
    }
    let mut lo = lines[0][0];
    let mut hi = lo;
    let mut previous = lo;
    let mut count = 0;
    for &[a, b] in lines.iter().take(unlabelled.min(LEADING)) {
        if (0..2).any(|axis| (a[axis] - previous[axis]).abs() > 2.)
            || (a[2] - previous[2]).abs() > 0.05
        {
            break;
        }
        for axis in 0..3 {
            lo[axis] = lo[axis].min(a[axis]).min(b[axis]);
            hi[axis] = hi[axis].max(a[axis]).max(b[axis]);
        }
        previous = b;
        count += 1;
    }
    let (dx, dy) = (hi[0] - lo[0], hi[1] - lo[1]);
    if count == 0
        || count == LEADING
        || count + 4 > lines.len()
        || dx.min(dy) > 1.5
        || dx.max(dy) < 15.
        || hi[2] > 1.
        || hi[2] - lo[2] > 0.1
        || (0..2).all(|axis| (previous[axis] - lines[0][0][axis]).abs() < 0.01)
    {
        return 0;
    }

    let rest = &lines[count..];
    let mut min = rest[0][0];
    let mut max = min;
    for p in rest.iter().flatten() {
        for axis in 0..3 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    if (0..2).any(|axis| hi[axis] + 2. < min[axis] || lo[axis] > max[axis] + 2.)
        && (max[2] - min[2] > 0.5 || rest.len() >= 16)
    {
        count
    } else {
        0
    }
}
