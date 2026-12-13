//! CPU thumbnail provider. File and Shell stream inputs share the same decoders.
mod gcode;
mod mesh;
mod obj;
mod picture;
mod ply;
mod polygon;
#[cfg(not(feature = "reference"))]
mod raster;
#[cfg(feature = "reference")]
mod reference;
#[cfg(windows)]
mod shell;
mod step;
mod stl;
mod three_mf;

use cad_values::Vec3;
use mesh::{Face, Prepared};
use solidcraft_viewport::{Camera, Rgb};

const MATERIAL: Rgb = Rgb(49, 157, 213);
const BACKGROUND: (Rgb, Rgb) = (Rgb(248, 251, 254), Rgb(220, 230, 239));

fn vector([x, y, z]: [f32; 3]) -> Vec3 {
    Vec3::new(x.into(), y.into(), z.into())
}

// A scene is prepared once. A different Shell icon size only needs new pixels.
enum Preview<M = Prepared> {
    Mesh(M),
    Picture(picture::Picture),
    Toolpath(gcode::Toolpath),
}

type Document = Preview<Vec<Face>>;

impl Document {
    fn prepare(self) -> Result<Preview, &'static str> {
        Ok(match self {
            Self::Mesh(faces) => Preview::Mesh(Prepared::new(faces)?),
            Self::Picture(image) => Preview::Picture(image),
            Self::Toolpath(path) => Preview::Toolpath(path),
        })
    }
}

impl Preview {
    #[cfg(windows)]
    fn bytes(&self) -> usize {
        match self {
            Self::Mesh(model) => model.faces.capacity() * size_of::<Face>(),
            Self::Picture(image) => image.bytes(),
            Self::Toolpath(path) => path.bytes(),
        }
    }

    fn render(&self, size: usize) -> Result<Vec<u8>, &'static str> {
        match self {
            Self::Mesh(model) => model.render(size),
            Self::Picture(image) => image.render(size),
            Self::Toolpath(path) => Ok(path.render(size)),
        }
    }
}

fn background(y: usize, size: usize) -> [u8; 4] {
    let (Rgb(r, g, b), Rgb(rr, gg, bb)) = BACKGROUND;
    let mix = |start: u8, end: u8| {
        let span = size - 1;
        ((usize::from(start) * (span - y) + usize::from(end) * y + span / 2) / span) as u8
    };
    [mix(b, bb), mix(g, gg), mix(r, rr), 255]
}

/// Render a mesh, CAD document, slicer image or print path to top-down, opaque BGRA.
pub fn render(data: &[u8], size: u32) -> Result<Vec<u8>, &'static str> {
    if !(32..=1024).contains(&size) {
        return Err("Invalid thumbnail size");
    }
    if stl::binary_count(data, data.len()).is_some() {
        return render_stl(data, size);
    }
    document(data)?.prepare()?.render(size as usize)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    BinaryStl(usize),
    AsciiStl,
    ThreeMf,
    Gcode,
    Step,
    Ply,
    Obj,
}

fn text_start(bytes: &[u8]) -> &[u8] {
    bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .trim_ascii_start()
}

impl Format {
    // IInitializeWithStream supplies no path. Check for an exact binary
    // length before testing for the ambiguous "solid" text header.
    fn detect(prefix: &[u8], len: usize) -> Self {
        if let Some(count) = stl::binary_count(prefix, len) {
            return Self::BinaryStl(count);
        }
        if prefix.starts_with(b"PK\x03\x04") {
            return Self::ThreeMf;
        }
        let first = text_start(prefix)
            .split(|c| c.is_ascii_whitespace() || *c == b';')
            .next()
            .unwrap_or_default();
        if first.eq_ignore_ascii_case(b"solid") {
            Self::AsciiStl
        } else if first.eq_ignore_ascii_case(b"ply") {
            Self::Ply
        } else if first.eq_ignore_ascii_case(b"ISO-10303-21") {
            Self::Step
        } else if gcode::detect(text_start(prefix)) {
            Self::Gcode
        } else {
            Self::Obj
        }
    }

    fn limit(self) -> usize {
        match self {
            Self::BinaryStl(_) => stl::MAX_BYTES,
            Self::AsciiStl => stl::ASCII_MAX_BYTES,
            Self::Step => step::MAX_BYTES,
            Self::ThreeMf => three_mf::MAX_FILE,
            Self::Gcode => gcode::MAX_BYTES,
            Self::Obj | Self::Ply => polygon::MAX_BYTES,
        }
    }
}

fn document(data: &[u8]) -> Result<Document, &'static str> {
    let format = Format::detect(data, data.len());
    if data.len() > format.limit() {
        return Err("Input exceeds the size limit for this format");
    }
    let text = || text_start(data);
    match format {
        Format::BinaryStl(_) => stl::read(data),
        Format::AsciiStl => stl::read(text()),
        Format::ThreeMf => return three_mf::open(data),
        Format::Gcode => return gcode::open(data),
        Format::Step => step::read(text()),
        Format::Ply => ply::read(text()),
        Format::Obj => obj::read(text()),
    }
    .map(Document::Mesh)
}

#[cfg(test)]
fn decode(data: &[u8]) -> Result<Vec<Face>, &'static str> {
    match document(data)? {
        Document::Mesh(faces) => Ok(faces),
        _ => Err("Expected mesh geometry"),
    }
}

pub fn render_stl(data: &[u8], size: u32) -> Result<Vec<u8>, &'static str> {
    if !(32..=1024).contains(&size) {
        return Err("Invalid thumbnail size");
    }
    #[cfg(not(feature = "reference"))]
    if data.len() <= stl::MAX_BYTES
        && stl::binary_count(data, data.len()).is_some_and(|n| n > stl::RESIDENT_LIMIT)
    {
        return raster::large::render(data, size as usize);
    }
    render_faces(stl::read(data)?, size)
}

fn camera() -> Camera {
    Camera {
        yaw: -0.75,
        pitch: 0.75,
        ..Camera::default()
    }
}

fn render_faces(faces: Vec<Face>, size: u32) -> Result<Vec<u8>, &'static str> {
    Prepared::new(faces)?.render(size as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    const WEDGE: &[u8] = b"solid test\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 2 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid test\n";

    #[test]
    fn bgra_is_opaque_and_model_fits_frame() {
        for size in [32, 127, 256, 1024] {
            let bgra = render_stl(WEDGE, size as u32).unwrap();
            assert_eq!(bgra.len(), size * size * 4);
            let mut count = 0;
            for (i, p) in bgra.as_chunks::<4>().0.iter().enumerate() {
                assert_eq!(p[3], 255);
                if p[0].saturating_sub(p[2]) > 40 {
                    count += 1;
                    assert!((1..size - 1).contains(&(i % size)));
                    assert!((1..size - 1).contains(&(i / size)));
                }
            }
            assert!(count > size * size / 40);
        }
    }

    #[test]
    fn refuses_bad_inputs() {
        assert!(render_stl(&[], 256).is_err());
        assert!(render_stl(WEDGE, 0).is_err());
        assert!(render_stl(WEDGE, u32::MAX).is_err());
    }
}
