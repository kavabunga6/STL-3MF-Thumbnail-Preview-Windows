//! Prefer the slicer's preview, then resolve the 3MF build and all its components. All paths refer to parts of this ZIP.
use crate::mesh::{Face, MAX_FACES};
mod preview;
mod reader;
use crate::Document;
use reader::Part;
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read, Seek},
};
use zip::ZipArchive;

pub(super) const MAX_FILE: usize = 512 * 1024 * 1024;
pub(super) const MAX_GEOMETRY_FILE: usize = 64 * 1024 * 1024;
const MAX_XML: usize = 64 * 1024 * 1024;
const MAX_INSTANCES: usize = 100_000;
const MAX_PARTS: usize = 4096;
const PRODUCTION: &str = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06";
type Result<T> = std::result::Result<T, &'static str>;
type Key = (usize, u32); // Object IDs are local to a model part.
type Point = [f64; 3];
type Archive<R> = ZipArchive<R>;

// 3MF stores the first three columns of a row-vector affine matrix.
#[derive(Clone, Copy, PartialEq)]
struct Transform([Point; 4]);

impl Transform {
    const ID: Self = Self([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.], [0.; 3]]);

    fn parse(value: Option<&str>) -> Result<Self> {
        let Some(value) = value else {
            return Ok(Self::ID);
        };
        let mut words = value.split_ascii_whitespace();
        let mut matrix = Self::ID;
        for n in matrix.0.iter_mut().flatten() {
            *n = number(words.next().ok_or("Incomplete 3MF transform")?)?;
        }
        if words.next().is_some() {
            return Err("Invalid 3MF transform");
        }
        Ok(matrix)
    }

    fn apply(self, [x, y, z]: Point, translate: bool) -> Point {
        std::array::from_fn(|i| {
            let [a, b, c, t] = &self.0;
            x * a[i] + y * b[i] + z * c[i] + if translate { t[i] } else { 0. }
        })
    }

    fn compose(self, local: Self) -> Self {
        Self(std::array::from_fn(|i| self.apply(local.0[i], i == 3)))
    }
}

struct Instance {
    key: Key,
    transform: Transform,
}

enum Object {
    Mesh(Vec<Point>, Vec<[u32; 3]>),
    Components(Vec<Instance>),
}

fn number(s: &str) -> Result<f64> {
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or("Invalid 3MF coordinate")
}

fn part_name(path: &str) -> Result<String> {
    let path = path.strip_prefix('/').unwrap_or(path);
    if path.len() > 1024
        || path.contains(['\\', ':', '?', '#'])
        || path.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err("Invalid 3MF package path");
    }
    Ok(path.to_ascii_lowercase())
}

#[derive(Default)]
struct Scene {
    thumbnails: Vec<String>,
    parts: HashMap<String, usize>,
    units: HashMap<usize, f64>,
    objects: HashMap<Key, Object>,
    build: Vec<Instance>,
    referenced: HashSet<usize>,
}

impl Scene {
    fn resolve(&self, path: &str) -> Result<usize> {
        self.parts
            .get(&part_name(path)?)
            .copied()
            .ok_or("Missing 3MF model part")
    }

    fn root(&mut self, archive: &mut Archive<impl Read + Seek>) -> Result<usize> {
        let mut first = None;
        let mut relationships = None;
        for (i, name) in archive.file_names().enumerate() {
            if name
                .trim_start_matches('/')
                .eq_ignore_ascii_case("_rels/.rels")
            {
                relationships = Some(i);
            } else if name.to_ascii_lowercase().ends_with(".model") {
                first.get_or_insert(i);
                if self.parts.insert(part_name(name)?, i).is_some() {
                    return Err("Ambiguous 3MF model name");
                }
            }
        }
        if let Some(i) = relationships
            && let Some(target) =
                reader::read(self, archive, i, Part::Relationships, &mut (256 * 1024))?
        {
            return Ok(target);
        }
        self.parts
            .get("3d/3dmodel.model")
            .copied()
            .or(first)
            .ok_or("Missing 3MF model")
    }

    // Some exporters omit build. Instantiate top-level resources once, in file order.
    fn build_unreferenced(&mut self, local: Vec<Key>) {
        let mut nested = HashSet::new();
        for object in self.objects.values() {
            if let Object::Components(group) = object {
                nested.extend(group.iter().map(|i| i.key));
            }
        }
        self.build.extend(
            local
                .into_iter()
                .filter(|k| !nested.contains(k))
                .map(|key| Instance {
                    key,
                    transform: Transform::ID,
                }),
        );
    }
}

#[derive(Default)]
struct Output {
    stack: Vec<Key>,
    visits: usize,
    faces: Vec<Face>,
}

impl Output {
    fn emit(
        &mut self,
        scene: &Scene,
        item: &Instance,
        parent: Transform,
        part: usize,
    ) -> Result<()> {
        self.visits += 1;
        if self.stack.len() >= 32 || self.visits > MAX_INSTANCES || self.stack.contains(&item.key) {
            return Err("Cyclic or excessive 3MF components");
        }
        let mut local = item.transform;
        if item.key.0 != part {
            // The component's translation is expressed in the parent part's
            // units. Only its three basis vectors scale the child geometry.
            let units = |id| scene.units.get(&id).copied().ok_or("Missing 3MF units");
            let scale = units(item.key.0)? / units(part)?;
            for v in local.0[..3].iter_mut().flatten() {
                *v *= scale;
            }
        }
        let transform = parent.compose(local);
        match scene.objects.get(&item.key).ok_or("Missing 3MF object")? {
            Object::Mesh(points, indices) => {
                if indices.len() > MAX_FACES - self.faces.len() {
                    return Err("Excessive 3MF geometry");
                }
                self.faces
                    .try_reserve(indices.len())
                    .map_err(|_| "Insufficient memory for 3MF faces")?;
                let identity = transform == Transform::ID;
                for face in indices {
                    let vertices = face.map(|i| {
                        let p = points[i as usize];
                        (if identity {
                            p
                        } else {
                            transform.apply(p, true)
                        })
                        .map(|v| v as f32)
                    });
                    self.faces.push(Face::from_vertices(vertices)?);
                }
            }
            Object::Components(children) => {
                self.stack.push(item.key);
                for child in children {
                    self.emit(scene, child, transform, item.key.0)?;
                }
                self.stack.pop();
            }
        }
        Ok(())
    }
}

// ZipArchive reserves its file index from the directory count before len()
// becomes available. Reject oversized directories before that allocation.
fn check_directory(data: &[u8], base: usize) -> Result<()> {
    const BAD: &str = "Invalid or oversized 3MF directory";
    let start = data.len().saturating_sub(22 + u16::MAX as usize);
    let end = start + memchr::memmem::rfind(&data[start..], b"PK\x05\x06").ok_or(BAD)?;
    let footer = data[end..].first_chunk::<22>().ok_or(BAD)?;
    let field = |i| u16::from_le_bytes([footer[i], footer[i + 1]]) as usize;
    if end + 22 + field(20) != data.len() || field(8) != field(10) {
        return Err(BAD);
    }
    let (count, bytes) = if end >= 20 && data[end - 20..end].starts_with(b"PK\x06\x07") {
        let offset = u64::from_le_bytes(data[end - 12..end - 4].try_into().map_err(|_| BAD)?);
        let pos = usize::try_from(offset)
            .ok()
            .and_then(|pos| pos.checked_sub(base))
            .ok_or(BAD)?;
        let record = data[..end - 20]
            .get(pos..)
            .and_then(|d| d.first_chunk::<56>())
            .ok_or(BAD)?;
        if !record.starts_with(b"PK\x06\x06") || record[24..32] != record[32..40] {
            return Err(BAD);
        }
        let total = u64::from_le_bytes(record[32..40].try_into().map_err(|_| BAD)?);
        let bytes = u64::from_le_bytes(record[40..48].try_into().map_err(|_| BAD)?);
        (usize::try_from(total).map_err(|_| BAD)?, bytes)
    } else {
        let bytes = u32::from_le_bytes(footer[12..16].try_into().map_err(|_| BAD)?);
        (field(10), u64::from(bytes))
    };
    if !(1..=MAX_PARTS).contains(&count) || bytes > 8 * 1024 * 1024 {
        return Err(BAD);
    }
    Ok(())
}

fn archive<R: Read + Seek>(source: R, end: &[u8], base: usize) -> Result<Archive<R>> {
    check_directory(end, base)?;
    let archive = ZipArchive::new(source).map_err(|_| "Invalid 3MF archive")?;
    if archive.len() > MAX_PARTS {
        return Err("Too many 3MF parts");
    }
    Ok(archive)
}

// The Shell can seek directly to the directory, .rels and the image in a
// large archive. Keep decoded pixels out of the IO adapter and reuse the
// same candidate order and limits as the in-memory decoder.
#[cfg(windows)]
pub(super) fn streamed_picture<T>(
    mut source: impl Read + Seek,
    len: usize,
    decode: impl FnMut(&mut crate::picture::Decoder, &[u8]) -> Option<T>,
) -> Result<Option<T>> {
    // Includes the longest ZIP comment, EOCD, ZIP64 locator and record.
    let start = len.saturating_sub(65535 + 22 + 20 + 56);
    let mut end = vec![0; len - start];
    source
        .seek(std::io::SeekFrom::Start(start as u64))
        .and_then(|_| source.read_exact(&mut end))
        .map_err(|_| "Cannot read 3MF directory")?;
    let mut archive = archive(source, &end, start)?;
    let mut scene = Scene::default();
    let _ = scene.root(&mut archive);
    Ok(preview::find(&mut archive, &scene.thumbnails, decode))
}

pub(super) fn open(data: &[u8]) -> Result<Document> {
    if data.len() > MAX_FILE {
        return Err("3MF package exceeds 512 MiB");
    }
    let mut archive = archive(Cursor::new(data), data, 0)?;
    let mut scene = Scene::default();
    // A package can supply a good thumbnail even if its model is absent
    // or uses geometry we don't support. Open model XML only on a miss.
    let root = scene.root(&mut archive);
    if let Some(image) = preview::find(
        &mut archive,
        &scene.thumbnails,
        crate::picture::Decoder::decode,
    ) {
        return Ok(Document::Picture(image));
    }
    if data.len() > MAX_GEOMETRY_FILE {
        return Err("3MF without usable preview exceeds 64 MiB");
    }
    let root = root?;
    let mut remaining = MAX_XML;
    reader::read(&mut scene, &mut archive, root, Part::Root, &mut remaining)?;
    // A linked object may itself be composed of other parts. Each ZIP entry
    // consumes the shared XML budget at most once, even in a cyclic graph.
    while !scene.referenced.is_empty() {
        for part in std::mem::take(&mut scene.referenced) {
            if !scene.units.contains_key(&part) {
                reader::read(
                    &mut scene,
                    &mut archive,
                    part,
                    Part::Component,
                    &mut remaining,
                )?;
            }
        }
    }
    let mut output = Output::default();
    for item in &scene.build {
        output.emit(&scene, item, Transform::ID, root)?;
    }
    if output.faces.is_empty() {
        return Err("3MF contains no faces");
    }
    Ok(Document::Mesh(output.faces))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode as read;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    const TRI: &str = r#"<object id="1" type="model"><mesh><vertices>
        <vertex x="0" y="0" z="0"/><vertex x="2" y="0" z="0"/><vertex x="0" y="3" z="0"/>
        </vertices><triangles><triangle v1="0" v2="1" v3="2" pid="99"/></triangles></mesh></object>"#;

    fn package(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        for &(name, text) in parts {
            archive
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            archive.write_all(text.as_bytes()).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    fn model(resources: &str, build: &str) -> String {
        format!(
            r#"<model xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"
            xmlns:p="{PRODUCTION}"><resources>{resources}</resources><build>{build}</build></model>"#
        )
    }

    #[test]
    fn accepts_missing_build_and_prefers_standard_part() {
        let xml = format!("<model><resources>{TRI}</resources></model>");
        let bytes = package(&[("3D/Objects/part.model", "bad"), ("3D/3dmodel.MODEL", &xml)]);
        let faces = read(&bytes).unwrap();
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].normal, [0., 0., 1.]);
    }

    #[test]
    fn nested_instances_use_child_then_parent_transforms() {
        let objects = format!(
            r#"{TRI}
            <object id="2"><components>
                <component objectid="1" transform="1 0 0 0 1 0 0 0 1 2 0 0"/>
                <component objectid="1"/>
            </components></object>
            <object id="3"><components>
                <component objectid="2" transform="0 1 0 -1 0 0 0 0 1 0 0 0"/>
            </components></object>"#
        );
        let xml = model(
            &objects,
            r#"<item objectid="3" transform="2 0 0 0 3 0 0 0 1 10 -2 5"/><item objectid="1"/>"#,
        );
        let faces = read(&package(&[("main.model", &xml)])).unwrap();
        assert_eq!(faces.len(), 3);
        assert_eq!(
            faces[0].vertices,
            [[10., 4., 5.], [10., 10., 5.], [4., 4., 5.]]
        );
        assert_eq!(faces[1].vertices[0], [10., -2., 5.]);
        assert_eq!(faces[2].vertices[0], [0.; 3]);
    }

    #[test]
    fn follows_opc_start_part_and_production_components() {
        let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
            <Relationship Id="rel-1" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"
              Target="/3D/ROOT.model"/></Relationships>"#;
        let root = model(
            r#"<object id="1"><components><component objectid="1"
            p:path="/3D/Objects/widget.model" transform="1 0 0 0 1 0 0 0 1 1 2 3"/></components></object>"#,
            r#"<item objectid="1"/>"#,
        );
        let data = package(&[
            ("3D/3dmodel.model", "unrelated"),
            ("_rels/.rels", rels),
            ("3D/root.model", &root),
            ("3D/Objects/widget.model", &model(TRI, "")),
        ]);
        assert_eq!(crate::decode(&data).unwrap()[0].vertices[1], [3., 2., 3.]);
    }

    #[test]
    fn resolves_nested_parts_once_and_checks_cross_part_cycles() {
        let link = |part| {
            model(
                &format!(
                    r#"<object id="1"><components><component objectid="1" p:path="/3D/{part}.model"
            transform="1 0 0 0 1 0 0 0 1 3 0 0"/></components></object>"#
                ),
                r#"<item objectid="1"/>"#,
            )
        };
        let root = link("sub");
        let sub = link("leaf");
        let make = |leaf: &str| {
            package(&[
                ("3D/3dmodel.model", &root),
                ("3D/sub.model", &sub),
                ("3D/leaf.model", leaf),
            ])
        };
        let leaf = model(TRI, "").replacen("<model ", r#"<model unit="centimeter" "#, 1);
        let faces = read(&make(&leaf)).unwrap();
        assert_eq!(faces.len(), 1);
        assert_eq!(
            faces[0].vertices,
            [[6., 0., 0.], [26., 0., 0.], [6., 30., 0.]]
        );
        assert!(read(&make(&link("sub"))).is_err());
        assert!(read(&make(&link("../outside"))).is_err());
    }

    #[test]
    fn limits_zip_index_and_xml_before_building_the_scene() {
        let text = model(TRI, r#"<item objectid="1"/>"#);
        let mut bytes = package(&[("3D/main.model", &text)]);
        let end = bytes.len() - 22;
        assert!(check_directory(&bytes, 0).is_ok());
        bytes[end + 8..end + 12].fill(0xff);
        assert!(check_directory(&bytes, 0).is_err());
        assert!(check_directory(&bytes[..end + 8], 0).is_err());

        let deep = format!("{}{}", "<metadata>".repeat(80), "</metadata>".repeat(80));
        for doc in [
            text.replace("<resources>", &format!("{deep}<resources>")),
            text.replace("x=\"2\"", "x=\"2\" x=\"9\""),
            text.replace("</model>", ""),
            text.replace("</vertices>", "</mesh>"),
            format!("{text}{text}"),
        ] {
            assert!(read(&package(&[("3D/main.model", &doc)])).is_err());
        }
        let escaped = text.replace("x=\"2\"", "x=\"&#50;\"");
        let mesh = read(&package(&[("3D/main.model", &escaped)])).unwrap();
        assert_eq!(mesh[0].vertices[1], [2., 0., 0.]);
    }

    #[test]
    fn ordered_and_general_attributes_produce_the_same_geometry() {
        let regular = TRI.replace(" pid=\"99\"", "");
        let build = r#"<item objectid="1"/>"#;
        let parse = |s: &str| read(&package(&[("3D/main.model", &model(s, build))]));
        let expected = parse(&regular).unwrap();
        let other = TRI
            .replace("x=\"2\" y=\"0\" z=\"0\"", "z='0'   y=\"0\" x=\"&#50;\"")
            .replace("v1=\"0\" v2=\"1\" v3=\"2\"", "v3='2' v1='0' v2='1'");
        assert_eq!(parse(&other).unwrap(), expected);
        assert!(parse(&regular.replace("v3=\"2\"", "v3=\"2\" v1=\"1\"")).is_err());
    }

    #[test]
    fn rejects_corrupt_or_unbounded_geometry() {
        let item = r#"<item objectid="1"/>"#;
        for xml in [
            model(&TRI.replace("v3=\"2\"", "v3=\"5\""), item),
            model(&TRI.replace("x=\"0\"", "x=\"NaN\""), item),
            model(TRI, r#"<item objectid="2"/>"#),
            model(TRI, r#"<item objectid="1" transform="1 0 0"/>"#),
            model(
                TRI,
                r#"<item objectid="1" transform="1e38 0 0 0 1 0 0 0 1 1e39 0 0"/>"#,
            ),
            model(
                TRI,
                r#"<item objectid="1" p:path="https://invalid.example/other.model"/>"#,
            ),
            model(
                r#"<object id="1"><components><component objectid="1"/></components></object>"#,
                item,
            ),
            format!("<!DOCTYPE model [<!ENTITY x 'test'>]>{}", model(TRI, item)),
        ] {
            assert!(read(&package(&[("3D/model.model", &xml)])).is_err());
        }
        assert!(read(b"not a zip").is_err());
        let data = package(&[("small.xml", "too long")]);
        let mut archive = ZipArchive::new(Cursor::new(data.as_slice())).unwrap();
        assert!(reader::read(&mut Scene::default(), &mut archive, 0, Part::Root, &mut 4).is_err());
    }
}
