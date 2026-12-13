//! Incremental ASCII parser. No line strings, token vectors or file-sized
//! allocations. XYZ and extrusion have separate offsets and positioning modes.
mod arc;
mod trace;

use super::{Result, Toolpath};
use trace::Trace;

const MAX_LINE: usize = 64 * 1024;
type Position = [f64; 3];

#[derive(Default)]
pub(crate) struct Parser {
    state: State,
    trace: Trace,
    partial: Vec<u8>,
    too_long: bool,
}

impl Parser {
    pub(crate) fn extend(&mut self, mut data: &[u8]) -> Result<()> {
        while let Some(end) = memchr::memchr2(b'\n', b'\r', data) {
            let line = &data[..end];
            if !self.too_long && self.partial.len() + line.len() <= MAX_LINE {
                if self.partial.is_empty() {
                    self.state.line(line, &mut self.trace)?;
                } else {
                    self.partial.extend_from_slice(line);
                    self.state.line(&self.partial, &mut self.trace)?;
                }
            }
            self.partial.clear();
            self.too_long = false;
            data = &data[end + 1..];
        }
        self.too_long |= self.partial.len() + data.len() > MAX_LINE;
        if !self.too_long {
            self.partial.extend_from_slice(data);
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<Toolpath> {
        if !self.too_long {
            self.state.line(&self.partial, &mut self.trace)?;
        }
        Toolpath::new(self.trace.finish())
    }
}

#[derive(Default)]
struct State {
    xyz: Position,
    offset: Position,
    e: f64,
    relative: bool,
    relative_e: Option<bool>,
    inches: bool,
    hidden: bool,
    not_xy: bool,
}

#[derive(Default)]
struct Words {
    xyz: [Option<f64>; 3],
    e: Option<f64>,
    i: Option<f64>,
    j: Option<f64>,
    r: Option<f64>,
}

// G-code numbers are decimals. In "G1X10E2" the E starts an extrusion,
// never an exponent. A malformed coordinate invalidates the whole move.
fn word(text: &mut &[u8]) -> Option<(u8, f64)> {
    let (&letter, rest) = text.split_first()?;
    if !letter.is_ascii_alphabetic() {
        return None;
    }
    let rest = rest.trim_ascii_start();
    let sign = usize::from(matches!(rest.first(), Some(b'+' | b'-')));
    let mut end = sign;
    let mut digits = 0u64;
    let mut divisor = 1u64;
    while let Some(&v @ b'0'..=b'9') = rest.get(end) {
        digits = digits.wrapping_mul(10).wrapping_add(u64::from(v - b'0'));
        end += 1;
    }
    let dot = rest.get(end) == Some(&b'.');
    if dot {
        end += 1;
        while let Some(&v @ b'0'..=b'9') = rest.get(end) {
            digits = digits.wrapping_mul(10).wrapping_add(u64::from(v - b'0'));
            divisor = divisor.wrapping_mul(10);
            end += 1;
        }
    }
    let count = end - sign - usize::from(dot);
    if count == 0 || end > 32 {
        return None;
    }
    // Ordinary slicer decimals fit exactly in the mantissa. Only unusually
    // long fields need the general-purpose floating point parser.
    let n = if count <= 15 {
        let abs = digits as f64 / divisor as f64;
        if rest[0] == b'-' { -abs } else { abs }
    } else {
        std::str::from_utf8(&rest[..end])
            .ok()?
            .parse::<f64>()
            .ok()?
    };
    if !n.is_finite() || n.abs() > 1e12 {
        return None;
    }
    *text = rest[end..].trim_ascii_start();
    Some((letter.to_ascii_uppercase(), n))
}

fn words(mut text: &[u8], unit: f64) -> Option<Words> {
    let mut args = Words::default();
    while let Some(&first) = text.first() {
        match first {
            b';' | b'*' => break,
            b'(' => {
                text = text[memchr::memchr(b')', text)? + 1..].trim_ascii_start();
                continue;
            }
            _ => (),
        }
        let (key, n) = word(&mut text)?;
        let value = Some(n * unit);
        match key {
            b'X' => args.xyz[0] = value,
            b'Y' => args.xyz[1] = value,
            b'Z' => args.xyz[2] = value,
            b'E' => args.e = value,
            b'I' => args.i = value,
            b'J' => args.j = value,
            b'R' => args.r = value,
            _ => (),
        }
    }
    Some(args)
}

impl State {
    fn feature(&mut self, comment: &[u8], trace: &mut Trace) {
        let comment = comment.trim_ascii_start();
        let Some(colon) = memchr::memchr(b':', comment) else {
            return;
        };
        let key = comment[..colon].trim_ascii_end();
        if !key.eq_ignore_ascii_case(b"TYPE") && !key.eq_ignore_ascii_case(b"FEATURE") {
            return;
        }
        let label = comment[colon + 1..].trim_ascii();
        self.hidden = [
            b"skirt".as_slice(),
            b"prime tower",
            b"prime_tower",
            b"wipe tower",
            b"wipe_tower",
            b"purge",
            b"prime line",
            b"prime pillar",
        ]
        .iter()
        .any(|name| {
            label
                .get(..name.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
        });
        if !self.hidden
            && !label.is_empty()
            && !label.eq_ignore_ascii_case(b"custom")
            && !label.eq_ignore_ascii_case(b"unknown")
        {
            trace.start_model();
        }
    }

    fn line(&mut self, line: &[u8], trace: &mut Trace) -> Result<()> {
        let mut text = crate::text_start(line);
        if let Some(comment) = text.strip_prefix(b";") {
            self.feature(comment, trace);
            return Ok(());
        }
        while text.starts_with(b"(") {
            let Some(end) = memchr::memchr(b')', text) else {
                return Ok(());
            };
            text = text[end + 1..].trim_ascii_start();
        }
        if matches!(text.first(), Some(b'N' | b'n')) && word(&mut text).is_none() {
            return Ok(());
        }
        let Some((letter, code)) = word(&mut text) else {
            return Ok(());
        };
        let code = match (letter, code) {
            (b'G', 90.) => {
                self.relative = false;
                return Ok(());
            }
            (b'G', 91.) => {
                self.relative = true;
                return Ok(());
            }
            (b'M', 82.) => {
                self.relative_e = Some(false);
                return Ok(());
            }
            (b'M', 83.) => {
                self.relative_e = Some(true);
                return Ok(());
            }
            (b'G', 20. | 21.) => {
                self.inches = code == 20.;
                return Ok(());
            }
            (b'G', 17. | 18. | 19.) => {
                self.not_xy = code != 17.;
                return Ok(());
            }
            (b'G', 0. | 1. | 2. | 3. | 92.) => code as u8,
            _ => return Ok(()),
        };
        let Some(args) = words(text, if self.inches { 25.4 } else { 1. }) else {
            return Ok(());
        };
        if code == 92 {
            // Re-label the current position. Never draw a line to the new origin.
            for (axis, coordinate) in args.xyz.into_iter().enumerate() {
                if let Some(value) = coordinate {
                    self.offset[axis] = self.xyz[axis] - value;
                }
            }
            if let Some(e) = args.e {
                self.e = e;
            }
            return Ok(());
        }
        let from = self.xyz;
        let to: Position = std::array::from_fn(|i| match args.xyz[i] {
            None => from[i],
            Some(v) if self.relative => from[i] + v,
            Some(v) => self.offset[i] + v,
        });
        if to.iter().any(|v| !v.is_finite() || v.abs() > 1_000_000.) {
            return Ok(());
        }
        self.xyz = to;
        let Some(e) = args.e else { return Ok(()) };
        let delta = if self.relative_e.unwrap_or(self.relative) {
            self.e += e;
            e
        } else {
            e - std::mem::replace(&mut self.e, e)
        };
        // Update hidden moves too: subsequent absolute extrusions depend on them.
        if self.hidden || delta <= 0. {
            return Ok(());
        }
        if code < 2 {
            trace.push(from, to)
        } else if !self.not_xy {
            arc::append(trace, from, to, &args, code == 2)
        } else {
            Ok(())
        }
    }
}
