//! Slicer image first. Otherwise preview only deposited material, in Z-up
//! coordinates, with the same camera as the mesh renderer.
mod embedded;
mod paint;
mod parser;
#[cfg(test)]
pub(crate) mod tests;

use crate::{Document, mesh::Projection, picture::Picture};
pub(super) use parser::Parser;
pub(super) const MAX_BYTES: usize = 512 * 1024 * 1024;
pub(super) const HEAD: usize = 2 * 1024 * 1024;
pub(super) const TAIL: usize = 1024 * 1024;

type Point = [f32; 3];
type Line = [Point; 2];
type Result<T> = std::result::Result<T, &'static str>;

pub(super) fn detect(text: &[u8]) -> bool {
    let text = &text[..text.len().min(4096)];
    let text = if text.starts_with(b"#") {
        text.split(|c| matches!(c, b'\r' | b'\n'))
            .map(<[u8]>::trim_ascii_start)
            .find(|l| !l.is_empty() && !l.starts_with(b"#"))
            .unwrap_or_default()
    } else {
        text
    };
    match text {
        [b';' | b'%' | b'(', ..] => true,
        [c, b'0'..=b'9', ..] => matches!(c.to_ascii_uppercase(), b'G' | b'M' | b'N' | b'T'),
        _ => text
            .split(u8::is_ascii_whitespace)
            .next()
            .is_some_and(|word| {
                word.eq_ignore_ascii_case(b"START_PRINT")
                    || word.eq_ignore_ascii_case(b"PRINT_START")
            }),
    }
}

// For a long document these slices are disjoint. Only inspect complete lines
// in each range, never join an incomplete base64 block across a skipped region.
pub(super) fn picture(head: &[u8], tail: &[u8]) -> Option<Picture> {
    let (beginning, end) = if tail.is_empty() {
        (head, tail)
    } else {
        let complete = memchr::memrchr2(b'\n', b'\r', head).map_or(0, |i| i + 1);
        let start = memchr::memchr2(b'\n', b'\r', tail).map_or(tail.len(), |i| i + 1);
        (&head[..complete], &tail[start..])
    };
    embedded::best(crate::text_start(beginning), end)
}

pub(super) fn open(data: &[u8]) -> Result<Document> {
    let (head, tail) = if data.len() > HEAD + TAIL {
        (&data[..HEAD], &data[data.len() - TAIL..])
    } else {
        (data, &[][..])
    };
    if let Some(image) = picture(head, tail) {
        return Ok(Document::Picture(image));
    }
    let mut parser = Parser::default();
    parser.extend(data)?;
    parser.finish().map(Document::Toolpath)
}

pub(crate) struct Toolpath {
    lines: Vec<Line>,
    lo: Point,
    hi: Point,
}

impl Toolpath {
    fn new(mut lines: Vec<Line>) -> Result<Self> {
        let origin = lines.first().ok_or("G-code has no printable extrusions")?[0];
        let projection = Projection::new(origin);
        let mut lo = [0f32; 3];
        let mut hi = lo;
        for point in lines.iter_mut().flatten() {
            *point = projection.point(*point);
            for axis in 0..3 {
                lo[axis] = lo[axis].min(point[axis]);
                hi[axis] = hi[axis].max(point[axis]);
            }
        }
        if hi[0] == lo[0] && hi[1] == lo[1] {
            return Err("G-code has no visible extent");
        }
        Ok(Self { lines, lo, hi })
    }

    #[cfg(windows)]
    pub(crate) fn bytes(&self) -> usize {
        self.lines.capacity() * size_of::<Line>()
    }
}
