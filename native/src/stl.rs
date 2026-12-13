//! Bounded binary and ASCII STL decoding for thumbnails.

use crate::mesh::{Face, MAX_FACES, face_normal};

pub(crate) const MAX_BYTES: usize = 512 * 1024 * 1024;
pub(crate) const ASCII_MAX_BYTES: usize = 128 * 1024 * 1024;
// Larger binary meshes never fit the scene cache. Stream every face instead.
#[cfg(not(feature = "reference"))]
pub(crate) const RESIDENT_LIMIT: usize = crate::mesh::MAX_MODEL_BYTES / size_of::<Face>();
pub(crate) const HEADER: usize = 84;
pub(crate) const RECORD: usize = 50;

pub(crate) fn binary_count(header: &[u8], bytes: usize) -> Option<usize> {
    let count = u32::from_le_bytes(header.get(80..84)?.try_into().ok()?) as usize;
    (count.checked_mul(RECORD)?.checked_add(HEADER)? == bytes).then_some(count)
}

#[inline]
pub(crate) fn record(r: &[u8; RECORD]) -> ([[f32; 3]; 3], [f32; 3]) {
    let float = |i: usize| f32::from_le_bytes([r[i], r[i + 1], r[i + 2], r[i + 3]]);
    let vector = |i| [float(i), float(i + 4), float(i + 8)];
    ([vector(12), vector(24), vector(36)], vector(0))
}

pub fn read(data: &[u8]) -> Result<Vec<Face>, &'static str> {
    if data.len() > MAX_BYTES {
        return Err("STL exceeds 512 MiB");
    }

    if let Some(count) = binary_count(data, data.len()) {
        let mut output = Mesh::binary(count)?;
        output.push_records(&data[HEADER..])?;
        return output.finish();
    }
    if data.len() > ASCII_MAX_BYTES {
        return Err("ASCII STL exceeds 128 MiB");
    }
    let mut output = Mesh::default();
    read_ascii(data, &mut output)?;
    output.finish()
}

fn read_ascii(data: &[u8], output: &mut Mesh) -> Result<(), &'static str> {
    let text = std::str::from_utf8(data).map_err(|_| "Invalid STL encoding or length")?;
    let mut lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim_ascii)
        .filter(|line| !line.is_empty());
    // Names on solid/endsolid lines may contain spaces. Inside a solid, any
    // whitespace between tokens is accepted, including line breaks.
    while let Some(header) = lines.next() {
        let mut start = header.split_ascii_whitespace();
        expect(&mut start, "solid")?;
        let mut ended = false;
        let mut words = lines
            .by_ref()
            .take_while(|line| {
                ended = line
                    .split_ascii_whitespace()
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("endsolid"));
                !ended
            })
            .flat_map(str::split_ascii_whitespace);
        while let Some(keyword) = words.next() {
            if !keyword.eq_ignore_ascii_case("facet") {
                return Err("Expected STL facet");
            }
            expect(&mut words, "normal")?;
            let normal = vector(&mut words)?;
            expect(&mut words, "outer")?;
            expect(&mut words, "loop")?;
            let mut vertices = [[0.0; 3]; 3];
            for vertex in &mut vertices {
                expect(&mut words, "vertex")?;
                *vertex = vector(&mut words)?;
            }
            expect(&mut words, "endloop")?;
            expect(&mut words, "endfacet")?;
            output.push(vertices, normal)?;
        }
        if !ended {
            return Err("Unterminated ASCII STL");
        }
    }
    Ok(())
}

fn expect<'a>(words: &mut impl Iterator<Item = &'a str>, token: &str) -> Result<(), &'static str> {
    if words.next().is_some_and(|s| s.eq_ignore_ascii_case(token)) {
        Ok(())
    } else {
        Err("Invalid ASCII STL structure")
    }
}

fn vector<'a>(words: &mut impl Iterator<Item = &'a str>) -> Result<[f32; 3], &'static str> {
    let mut result = [0.0; 3];
    for value in &mut result {
        *value = words
            .next()
            .ok_or("Incomplete STL vector")?
            .parse()
            .map_err(|_| "Invalid STL number")?;
    }
    Ok(result)
}

#[derive(Default)]
pub(crate) struct Mesh {
    faces: Vec<Face>,
}

impl Mesh {
    pub(crate) fn binary(count: usize) -> Result<Self, &'static str> {
        if count == 0 || count > MAX_FACES {
            return Err("Invalid resident STL face count");
        }
        let mut mesh = Self::default();
        mesh.reserve(count)?;
        Ok(mesh)
    }

    pub(crate) fn push_records(&mut self, data: &[u8]) -> Result<(), &'static str> {
        let (records, trailing) = data.as_chunks::<RECORD>();
        if !trailing.is_empty() {
            return Err("Incomplete STL record");
        }
        for r in records {
            let (vertices, normal) = record(r);
            self.push(vertices, normal)?;
        }
        Ok(())
    }

    fn reserve(&mut self, additional: usize) -> Result<(), &'static str> {
        self.faces
            .try_reserve_exact(additional)
            .map_err(|_| "Insufficient memory for STL")
    }

    fn push(&mut self, vertices: [[f32; 3]; 3], normal: [f32; 3]) -> Result<(), &'static str> {
        if !vertices.iter().flatten().all(|v| v.is_finite()) {
            return Err("Non-finite STL vertex");
        }
        let len = self.faces.len();
        if len >= MAX_FACES {
            return Err("Too many resident STL faces");
        }
        if len == self.faces.capacity() {
            self.reserve(len.max(64).min(MAX_FACES - len))?;
        }
        self.faces.push(Face {
            vertices,
            normal: face_normal(vertices, normal),
        });
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<Vec<Face>, &'static str> {
        if self.faces.is_empty() {
            Err("STL contains no faces")
        } else {
            Ok(self.faces)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASCII: &str = "solid a b\nFaCeT normal 0 0 0\n outer loop\n vertex 0 0 0\n\
                        vertex 0 2e-6 0\nVERTEX 0 0 3E-6\nendloop endfacet\nendsolid a b\n";

    fn binary(count: u32) -> Vec<u8> {
        let mut data = vec![0; 80];
        data[..5].copy_from_slice(b"solid");
        data.extend(count.to_le_bytes());
        for i in 0..count {
            for point in [[0., 0., 0.], [i as f32, 0., 0.], [0., 1., 0.], [0., 0., 1.]] {
                for n in point {
                    data.extend(n.to_le_bytes());
                }
            }
            data.extend([1, 2]);
        }
        data
    }

    #[test]
    fn binary_header_and_normals() {
        let mut data = binary(2);
        data[HEADER..HEADER + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        data[HEADER + RECORD + 4..HEADER + RECORD + 8].copy_from_slice(&7.0_f32.to_le_bytes());
        let faces = read(&data).unwrap();
        assert_eq!(faces.len(), 2);
        assert_eq!(faces[0].normal, [1., 0., 0.]);
        assert_eq!(faces[1].normal, [0., 1., 0.]);
        assert_eq!(faces[1].vertices[0], [1., 0., 0.]);
    }

    #[test]
    fn rejects_binary_truncation_overflow_empty_and_invalid_coordinates() {
        let mut data = binary(2);
        for end in 0..data.len() {
            assert!(read(&data[..end]).is_err());
        }
        data[HEADER + RECORD + 12..HEADER + RECORD + 16]
            .copy_from_slice(&f32::INFINITY.to_le_bytes());
        assert!(read(&data).is_err());
        data[80..84].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(&data).is_err());
        assert!(read(&binary(0)).is_err());
    }

    #[test]
    fn accepts_multiple_solids_bom_and_crlf() {
        let data = format!("\u{feff}{ASCII}\n{ASCII}").replace('\n', "\r\n");
        let faces = read(data.as_bytes()).unwrap();
        assert_eq!(faces.len(), 2);
        assert_eq!(faces[0].normal, [1., 0., 0.]);
        assert_eq!(faces[1].vertices[1], [0., 2e-6, 0.]);
    }

    #[test]
    fn rejects_corrupt_or_unfinished_ascii() {
        for damaged in [
            ASCII.replace("2e-6", "NaN"),
            ASCII.replace("2e-6", "1e90"),
            ASCII.replace("2e-6", "bad"),
            ASCII.replace("vertex 0 0 0", ""),
            ASCII.replace("endloop", "vertex 0 0 0 endloop"),
            ASCII.replace("endfacet", ""),
            ASCII.replace("endsolid a b", ""),
        ] {
            assert!(read(damaged.as_bytes()).is_err());
        }
    }

    #[test]
    fn resident_mesh_preserves_every_record_in_order_or_fails() {
        let faces = read(&binary(200)).unwrap();
        assert_eq!(faces.len(), 200);
        for (i, face) in faces.iter().enumerate() {
            assert_eq!(face.vertices[0][0], i as f32);
        }
        assert!(Mesh::binary(MAX_FACES + 1).is_err());
        assert!(Mesh::binary(0).is_err());
    }
}
