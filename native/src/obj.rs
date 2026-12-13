//! Geometry-only Wavefront OBJ reader. Materials, textures and includes never open files.
use crate::{
    mesh::Face,
    polygon::{MAX_BYTES, MAX_CORNERS, MAX_VERTICES, Mesh},
};

pub(super) fn read(data: &[u8]) -> Result<Vec<Face>, &'static str> {
    if data.len() > MAX_BYTES {
        return Err("OBJ exceeds 64 MiB");
    }
    let mut mesh = Mesh::new();
    let mut polygon = Vec::new();
    let mut texture_count = 0;
    let mut normal_count = 0;
    let mut continuation = Vec::new();
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let mut start = 0;
    for end in memchr::memchr_iter(b'\n', data).chain(std::iter::once(data.len())) {
        let line = &data[start..end];
        start = end + 1;
        let line = line[..memchr::memchr(b'#', line).unwrap_or(line.len())].trim_ascii();
        if line.is_empty() {
            continue;
        }
        if line.len() + continuation.len() > 1024 * 1024 {
            return Err("OBJ line too long");
        }
        if let Some(part) = line.strip_suffix(b"\\") {
            continuation.extend_from_slice(part);
            continuation.push(b' ');
            continue;
        }
        let line = if continuation.is_empty() {
            line
        } else {
            continuation.extend_from_slice(line);
            &continuation
        };
        // Ignore names and comments in legacy encodings. Interpret only geometry.
        if matches!(line.first(), Some(b'v' | b'f')) {
            let text = std::str::from_utf8(line).map_err(|_| "Invalid OBJ geometry encoding")?;
            let mut fields = text.split_ascii_whitespace();
            match fields.next() {
                Some("v") => {
                    let mut point = [0.; 3];
                    for v in &mut point {
                        *v = number(fields.next().ok_or("Incomplete OBJ vertex")?)?;
                    }
                    // Optional weight and per-vertex colours have no effect on a flat preview.
                    for part in fields {
                        number(part)?;
                    }
                    mesh.add_vertex(point)?;
                }
                Some(kind @ ("vt" | "vn")) => {
                    let (counter, min) = if kind == "vt" {
                        (&mut texture_count, 1)
                    } else {
                        (&mut normal_count, 3)
                    };
                    let mut components = 0;
                    for part in fields {
                        number(part)?;
                        components += 1;
                    }
                    if !(min..=3).contains(&components) || *counter >= MAX_VERTICES {
                        return Err("Invalid OBJ texture coordinate or normal");
                    }
                    *counter += 1;
                }
                Some("f") => {
                    polygon.clear();
                    for token in fields {
                        if polygon.len() >= MAX_CORNERS {
                            return Err("OBJ polygon is too large");
                        }
                        polygon.push(corner(
                            token,
                            mesh.vertex_count(),
                            texture_count,
                            normal_count,
                        )?);
                    }
                    mesh.add_polygon(&polygon)?;
                }
                _ => {}
            }
        }
        continuation.clear();
    }
    if !continuation.is_empty() {
        return Err("Incomplete OBJ continuation");
    }
    mesh.finish()
}

fn number(word: &str) -> Result<f32, &'static str> {
    let value = word.parse::<f32>().map_err(|_| "Invalid OBJ number")?;
    if !value.is_finite() {
        return Err("Non-finite OBJ number");
    }
    Ok(value)
}

fn index(word: &str, count: usize) -> Result<usize, &'static str> {
    let n = word.parse::<i32>().map_err(|_| "Invalid OBJ index")?;
    let i = if n < 0 {
        count as i64 + i64::from(n)
    } else {
        i64::from(n) - 1
    };
    if !(0..count as i64).contains(&i) {
        return Err("OBJ index out of bounds");
    }
    Ok(i as usize)
}

fn corner(
    token: &str,
    vertices: usize,
    textures: usize,
    normals: usize,
) -> Result<usize, &'static str> {
    let Some((v, rest)) = token.split_once('/') else {
        return index(token, vertices);
    };
    let vertex = index(v, vertices)?;
    if let Some((texture, normal)) = rest.split_once('/') {
        if !texture.is_empty() {
            index(texture, textures)?;
        }
        index(normal, normals)?;
    } else {
        index(rest, textures)?;
    }
    Ok(vertex)
}

#[cfg(test)]
mod tests {
    use super::*;
    const QUAD: &str = "v 0 0 0\nv 1 0 0 1\nv 1 1 0 1 0 1\nv 0 1 0\n";
    #[test]
    fn relative_references_materials_and_continuations() {
        let text = format!(
            "\u{feff}# example\nmtllib nonexistent.mtl\n{QUAD}vt 0 0\nvn 0 0 1\n\
            usemtl red\nf -4/1/1 -3//-1 \\\n   -2/-1 -1 # quad\nv 9 9 9\n"
        );
        let faces = read(text.replace('\n', "\r\n").as_bytes()).unwrap();
        assert_eq!(faces.len(), 2);
        assert!(faces.iter().all(|face| face.normal == [0., 0., 1.]));
    }
    #[test]
    fn rejects_damaged_geometry_and_incomplete_references() {
        for bad in [
            "v 1 2",
            "v 1 2 NaN",
            "f 1 2",
            "f 1 2 0",
            "f 1 2 -5",
            "f 1 2 5",
            "f 1 2 3/",
            "f 1 2 3//",
            "f 1 2 3/0",
            "f 1 2 3/1/1/1",
            "f 1 2 3 \\",
        ] {
            let text = format!("{QUAD}f 1 2 3\n{bad}");
            assert!(read(text.as_bytes()).is_err(), "{bad}");
        }
        assert!(read(QUAD.as_bytes()).is_err());
    }
}
