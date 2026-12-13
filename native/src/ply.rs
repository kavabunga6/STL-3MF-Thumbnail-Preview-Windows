//! Schema-driven PLY decoding in declaration order. Unknown properties are
//! consumed according to their declared types, including counted lists.
use crate::{
    mesh::{Face, MAX_FACES},
    polygon::{MAX_BYTES, MAX_CORNERS, MAX_VERTICES, Mesh},
};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Ascii,
    Little,
    Big,
}

#[derive(Clone, Copy)]
enum Number {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Number {
    fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "char" | "int8" => Self::I8,
            "uchar" | "uint8" => Self::U8,
            "short" | "int16" => Self::I16,
            "ushort" | "uint16" => Self::U16,
            "int" | "int32" => Self::I32,
            "uint" | "uint32" => Self::U32,
            "float" | "float32" => Self::F32,
            "double" | "float64" => Self::F64,
            _ => return Err("Unknown PLY scalar type"),
        })
    }

    fn integer(self) -> bool {
        !matches!(self, Self::F32 | Self::F64)
    }
}

#[derive(Clone, Copy)]
struct Property<'a> {
    name: &'a str,
    count: Option<Number>,
    value: Number,
}

struct Element<'a> {
    name: &'a str,
    rows: usize,
    properties: Vec<Property<'a>>,
}

pub(super) fn read(data: &[u8]) -> Result<Vec<Face>> {
    if data.len() > MAX_BYTES {
        return Err("PLY exceeds 64 MiB");
    }
    let mut body = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let (format, elements) = header(&mut body)?;
    let mut mesh = Mesh::new();
    let mut deferred = None;
    for element in &elements {
        // A face element may precede the vertices. Remember its slice and
        // revisit only those rows, avoiding a second allocation for indices.
        let skip = element.name == "face" && mesh.vertex_count() == 0;
        if skip {
            deferred = Some((element, body));
        }
        element.decode(&mut body, format, &mut mesh, skip)?;
    }
    if !body.trim_ascii().is_empty() {
        return Err("Trailing PLY data");
    }
    if let Some((element, mut faces)) = deferred {
        element.decode(&mut faces, format, &mut mesh, false)?;
    }
    mesh.finish()
}

fn header<'a>(input: &mut &'a [u8]) -> Result<(Format, Vec<Element<'a>>)> {
    let source = *input;
    let mut header = &source[..source.len().min(1024 * 1024)];
    let mut format = None;
    let mut elements: Vec<Element<'a>> = Vec::new();
    let mut rows_left = MAX_VERTICES + MAX_FACES + 1_000_000;
    let mut first = true;
    loop {
        let end = header
            .iter()
            .position(|&b| b == b'\n')
            .ok_or("Missing PLY end_header")?;
        let line = header[..end].trim_ascii();
        header = &header[end + 1..];
        if first {
            if line != b"ply" {
                return Err("Invalid PLY signature");
            }
            first = false;
            continue;
        }
        if line.is_empty() || line.starts_with(b"comment ") || line.starts_with(b"obj_info ") {
            continue;
        }
        let text = std::str::from_utf8(line).map_err(|_| "Invalid PLY header encoding")?;
        let fields: Vec<_> = text.split_ascii_whitespace().take(6).collect();
        match fields.as_slice() {
            ["comment" | "obj_info", ..] => {}
            ["format", kind, "1.0"] if format.is_none() && elements.is_empty() => {
                format = Some(match *kind {
                    "ascii" => Format::Ascii,
                    "binary_little_endian" => Format::Little,
                    "binary_big_endian" => Format::Big,
                    _ => return Err("Unknown PLY encoding"),
                });
            }
            ["element", name, count] if format.is_some() => {
                let rows = count
                    .parse::<usize>()
                    .map_err(|_| "Invalid PLY element count")?;
                rows_left = rows_left.checked_sub(rows).ok_or("Too many PLY rows")?;
                if elements.len() >= 128
                    || elements.iter().any(|e| e.name == *name)
                    || (*name == "vertex" && !(3..=MAX_VERTICES).contains(&rows))
                    || (*name == "face" && !(1..=MAX_FACES).contains(&rows))
                {
                    return Err("Duplicate or excessive PLY elements");
                }
                elements.push(Element {
                    name,
                    rows,
                    properties: Vec::new(),
                });
            }
            ["property", declaration @ ..] => {
                let owner = elements.last_mut().ok_or("Missing PLY element")?;
                let (count, value, name) = match declaration {
                    [kind, name] => (None, Number::parse(kind)?, *name),
                    ["list", length, kind, name] => {
                        (Some(Number::parse(length)?), Number::parse(kind)?, *name)
                    }
                    _ => return Err("Invalid PLY property"),
                };
                if count.is_some_and(|t| !t.integer())
                    || owner.properties.len() >= 128
                    || owner.properties.iter().any(|p| p.name == name)
                {
                    return Err("Invalid or duplicate PLY property");
                }
                owner.properties.push(Property { name, count, value });
            }
            ["end_header"] => break,
            _ => return Err("Malformed PLY header"),
        }
    }
    let vertices = elements
        .iter()
        .find(|e| e.name == "vertex")
        .ok_or("Missing PLY vertex element")?;
    let faces = elements
        .iter()
        .find(|e| e.name == "face")
        .ok_or("Missing PLY face element")?;
    if elements
        .iter()
        .any(|e| e.rows != 0 && e.properties.is_empty())
        || ["x", "y", "z"].iter().any(|axis| {
            !vertices
                .properties
                .iter()
                .any(|p| p.name == *axis && p.count.is_none())
        })
    {
        return Err("Missing PLY vertex coordinates or properties");
    }
    let mut indices = faces.properties.iter().filter(|p| is_indices(p.name));
    let list = indices.next().ok_or("Missing PLY face indices")?;
    if indices.next().is_some() || list.count.is_none() || !list.value.integer() {
        return Err("Invalid PLY face indices");
    }
    *input = &source[source.len().min(1024 * 1024) - header.len()..];
    Ok((format.ok_or("Missing PLY format")?, elements))
}

fn is_indices(name: &str) -> bool {
    matches!(name, "vertex_indices" | "vertex_index")
}

impl Element<'_> {
    fn decode_packed(&self, input: &mut &[u8], mesh: &mut Mesh) -> Result<bool> {
        match (self.name, self.properties.as_slice()) {
            ("vertex", [x, y, z]) if [x.name, y.name, z.name] == ["x", "y", "z"] => {
                // The header has already verified that x, y and z are scalars.
                macro_rules! points {
                    ($t:ty) => {{
                        const WIDTH: usize = 3 * size_of::<$t>();
                        let rows = input
                            .split_off(..self.rows * WIDTH)
                            .ok_or("Truncated PLY vertices")?;
                        for row in rows.as_chunks::<WIDTH>().0 {
                            let xyz = row.as_chunks::<{ size_of::<$t>() }>().0;
                            mesh.add_vertex(std::array::from_fn(|i| {
                                <$t>::from_le_bytes(xyz[i]) as f32
                            }))?;
                        }
                    }};
                }
                match (x.value, y.value, z.value) {
                    (Number::F32, Number::F32, Number::F32) => points!(f32),
                    (Number::F64, Number::F64, Number::F64) => points!(f64),
                    _ => return Ok(false),
                }
            }
            (
                "face",
                [
                    Property {
                        count: Some(Number::U8),
                        value: Number::I32 | Number::U32,
                        ..
                    },
                ],
            ) => {
                // A sole face property must be the index list. Signed
                // negatives become out-of-range indices, caught by Mesh.
                let mut ids = [0; u8::MAX as usize];
                for _ in 0..self.rows {
                    let n = usize::from(*input.split_off_first().ok_or("Truncated PLY count")?);
                    let bytes = input.split_off(..n * 4).ok_or("Truncated PLY indices")?;
                    for (dst, src) in ids[..n].iter_mut().zip(bytes.as_chunks::<4>().0) {
                        *dst = u32::from_le_bytes(*src) as usize;
                    }
                    mesh.add_polygon(&ids[..n])?;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn decode(
        &self,
        input: &mut &[u8],
        format: Format,
        mesh: &mut Mesh,
        skip_faces: bool,
    ) -> Result<()> {
        // Most CAD exports store contiguous xyz triples followed by
        // uchar-sized lists of 32-bit indices. Decode these layouts without
        // walking the property schema for every coordinate and corner.
        if format == Format::Little && !skip_faces && self.decode_packed(input, mesh)? {
            return Ok(());
        }
        let mut polygon = Vec::new();
        for _ in 0..self.rows {
            let mut row = if format == Format::Ascii {
                let bytes = input.trim_ascii_start();
                let end = bytes
                    .iter()
                    .position(|&v| v == b'\n')
                    .unwrap_or(bytes.len());
                *input = &bytes[end..];
                Row {
                    remaining: &bytes[..end],
                    format,
                }
            } else {
                Row {
                    remaining: input,
                    format,
                }
            };
            let mut point = [0.; 3];
            polygon.clear();
            for prop in &self.properties {
                if let Some(length) = prop.count {
                    let n = row.integer(length)?;
                    let indices = self.name == "face" && is_indices(prop.name);
                    if n > 1_000_000 || (indices && !(3..=MAX_CORNERS).contains(&n)) {
                        return Err("Invalid PLY list length");
                    }
                    for _ in 0..n {
                        if indices {
                            polygon.push(row.integer(prop.value)?);
                        } else {
                            row.number(prop.value)?;
                        }
                    }
                } else {
                    let v = row.number(prop.value)? as f32;
                    if self.name == "vertex" {
                        match prop.name {
                            "x" => point[0] = v,
                            "y" => point[1] = v,
                            "z" => point[2] = v,
                            _ => (),
                        }
                    }
                }
            }
            if format == Format::Ascii {
                if !row.remaining.trim_ascii().is_empty() {
                    return Err("Excess PLY columns");
                }
            } else {
                *input = row.remaining;
            }
            match self.name {
                "vertex" => mesh.add_vertex(point)?,
                "face" if !skip_faces => mesh.add_polygon(&polygon)?,
                _ => (),
            }
        }
        Ok(())
    }
}

struct Row<'a> {
    remaining: &'a [u8],
    format: Format,
}

impl Row<'_> {
    // Count and index types are restricted to <=32-bit integers by the header.
    // Every such value is exact in f64.
    fn integer(&mut self, ty: Number) -> Result<usize> {
        let value = self.number(ty)?;
        if value < 0. {
            return Err("Negative PLY length or index");
        }
        Ok(value as usize)
    }

    fn number(&mut self, ty: Number) -> Result<f64> {
        macro_rules! scalar {
            ($t:ty) => {{
                let value = if self.format == Format::Ascii {
                    let data = self.remaining.trim_ascii_start();
                    let n = data
                        .iter()
                        .position(u8::is_ascii_whitespace)
                        .unwrap_or(data.len());
                    self.remaining = &data[n..];
                    std::str::from_utf8(&data[..n])
                        .map_err(|_| "Malformed PLY token")?
                        .parse::<$t>()
                        .map_err(|_| "Invalid PLY number")?
                } else {
                    let (value, rest) = self
                        .remaining
                        .split_first_chunk::<{ size_of::<$t>() }>()
                        .ok_or("Truncated binary PLY")?;
                    self.remaining = rest;
                    if self.format == Format::Big {
                        <$t>::from_be_bytes(*value)
                    } else {
                        <$t>::from_le_bytes(*value)
                    }
                };
                f64::from(value)
            }};
        }
        let value = match ty {
            Number::U8 => scalar!(u8),
            Number::I8 => scalar!(i8),
            Number::U16 => scalar!(u16),
            Number::I16 => scalar!(i16),
            Number::U32 => scalar!(u32),
            Number::I32 => scalar!(i32),
            Number::F32 => scalar!(f32),
            Number::F64 => scalar!(f64),
        };
        if !value.is_finite() {
            return Err("Non-finite PLY value");
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const HEADER: &str = "ply\nformat ascii 1.0\ncomment model\nelement vertex 4\nproperty uchar red\n\
        property double z\nproperty float x\nproperty list uint8 int16 tags\nproperty float32 y\n\
        element edge 1\nproperty int32 a\nproperty uint32 b\n\
        element face 1\nproperty list char float texcoord\nproperty list ushort int vertex_indices\n\
        property int8 extra\nend_header\n";
    const BODY: &str = "255 0 0 1 -2 0\n255 0 1 1 -2 0\n255 0 1 1 -2 1\n255 0 0 1 -2 1\n\
        0 1\n2 0.1 0.2 4 0 1 2 3 -8\n";
    #[test]
    fn all_encodings_match_with_arbitrary_properties() {
        let text = format!("{HEADER}{BODY}").replace('\n', "\r\n");
        let expected = read(text.as_bytes()).unwrap();
        assert_eq!(expected.len(), 2);
        for big in [true, false] {
            let fmt = if big {
                "binary_big_endian"
            } else {
                "binary_little_endian"
            };
            let mut bytes = HEADER.replace("ascii", fmt).into_bytes();
            macro_rules! append {
                ($($value:expr),*) => { $(bytes.extend(if big{($value).to_be_bytes()}else{($value).to_le_bytes()});)* };
            }
            for [x, y] in [[0f32, 0f32], [1., 0.], [1., 1.], [0., 1.]] {
                append!(255u8, 0f64, x, 1u8, -2i16, y);
            }
            append!(
                0i32, 1u32, 2i8, 0.1f32, 0.2f32, 4u16, 0i32, 1i32, 2i32, 3i32, -8i8
            );
            assert_eq!(read(&bytes).unwrap(), expected);
            for end in bytes.len() - 22..bytes.len() {
                assert!(read(&bytes[..end]).is_err());
            }
        }
    }

    #[test]
    fn faces_before_vertices_and_singular_list_name() {
        let text =
            b"ply\nformat ascii 1.0\nelement face 1\nproperty list uchar uint vertex_index\n\
            element vertex 3\nproperty float x\nproperty float y\nproperty float z\nend_header\n\
            3 0 1 2\n0 0 0\n1 0 0\n0 1 0";
        assert_eq!(read(text).unwrap()[0].normal, [0., 0., 1.]);
    }

    #[test]
    fn packed_xyz_and_polygons_check_every_record() {
        for kind in ["float", "double"] {
            let mut bytes = format!(
                "ply\nformat binary_little_endian 1.0\nelement vertex 4\n\
                property {kind} x\nproperty {kind} y\nproperty {kind} z\nelement face 1\n\
                property list uchar int vertex_indices\nend_header\n"
            )
            .into_bytes();
            let header = bytes.len();
            for point in [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]] {
                for n in point {
                    if kind == "float" {
                        bytes.extend((n as f32).to_le_bytes());
                    } else {
                        bytes.extend(f64::to_le_bytes(n));
                    }
                }
            }
            bytes.push(4);
            for i in 0..4i32 {
                bytes.extend(i.to_le_bytes());
            }
            assert_eq!(read(&bytes).unwrap().len(), 2);
            for end in header..bytes.len() {
                assert!(read(&bytes[..end]).is_err());
            }
            let end = bytes.len();
            bytes[end - 4..].copy_from_slice(&(-1i32).to_le_bytes());
            assert!(read(&bytes).is_err());
        }
    }

    #[test]
    fn rejects_damaged_schemas_and_rows() {
        let data = format!("{HEADER}{BODY}");
        for (old, new) in [
            ("vertex 4", "vertex 4000000000"),
            ("float x", "float y"),
            ("float32 y", "float32 other"),
            ("end_header", ""),
            ("list ushort int", "list float int"),
            ("list ushort int", "list ushort float"),
            ("4 0 1 2 3", "4 0 1 2 4"),
            ("4 0 1 2 3", "4097 0 1 2 3"),
            ("4 0 1 2 3", "4 0 -1 2 3"),
            ("255 0 0", "256 0 0"),
            ("255 0 0", "255 NaN 0"),
            ("255 0 0", "255 0"),
            ("255 0 0", "255 0 0 0"),
            ("list uint8 int16", "list uint8 unknown"),
        ] {
            assert!(read(data.replace(old, new).as_bytes()).is_err(), "{new}");
        }
    }
}
